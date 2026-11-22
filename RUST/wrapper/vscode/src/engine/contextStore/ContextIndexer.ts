/**
 * 색인 — Plan 170 §6 · §6.0 · §6.1. 원천(아티팩트 · 원장 메시지 · 폴더 파일)을 청크로 나눠 `content_chunks`(+ FTS 두 벌)에 넣는다.
 *
 * 진실은 원천 표의 `index_state` · `indexed_at` 이다(§6.0). 이 모듈의 큐는 그 위의 작업 목록 캐시일 뿐이다:
 * - 저장소를 처음 쓸 때 `index_state='pending'` 인 원천을 최근 것부터 다시 큐에 넣는다(최대 1,000개). CLI 가 끝난 뒤 남은 일도 이 조회로
 *   이어진다.
 * - **세대 교체**(§6.0 0~3): 같은 원천의 미완 세대(`published=0`)를 지우고 → 새 세대 번호 → 청크를 `published=0` 으로 넣고(128 KiB
 *   배치 트랜잭션, 사이에 양보) → 마지막 트랜잭션에서 게시 · 이전 세대 삭제 · 원천 행 `indexed`. ≤64 KiB 원천은 0~3 을 트랜잭션 하나로.
 *   게시 전까지 이전 세대가 계속 검색되고, 도중에 죽으면 다음 실행의 0 이 미완 세대를 지운다(청크 중복 0). 큰 FTS 배치·정리는 전용 worker에서 실행한다.
 * - 같은 원천은 큐에서 하나만 돈다(원천 키로 중복 제거 — 단일 writer, Plan 166 D-07).
 * - 큐 상한 1,000 — 넘으면 가장 오래된 작업을 빼고 그 원천을 `skipped` 로(무한 큐 금지).
 * - 백그라운드 처리는 `unref` 타이머로 한 배치씩 — 프로세스를 붙잡지 않는다. CLI 는 종료 직전에 `drain(3000)` 으로 최대 3초 비운다.
 *
 * 민감(`restricted`) 원천은 색인하지 않는다. 저장본(redacted)만 색인한다(아티팩트 blob · 원장 저장본이 이미 그렇다).
 *
 * 원장 sync 의 ② 배치 트랜잭션이 아티팩트 브랜치 좌표를 채울 때 같은 자리에서 `updateChunkBranchCoordinates` 가 청크 좌표를 채운다(§4,
 * Plan 169 §15.6). 백그라운드 게시 트랜잭션은 원천 행의 현재 좌표를 새 세대 청크에 다시 복사한다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 진행은 `progressOf` · `pendingCount` 로 조회되고(검색 영수증 · `context_status` · doctor 가
 * 보인다), 실패는 원천을 `pending` 으로 남기는 것으로 드러난다(다음 실행이 다시 한다 — 이 프로세스에서는 같은 원천을 다시 시도하지
 * 않는다: 무한 재시도 금지). 본문 · 경로 · 원문 오류는 어디에도 싣지 않는다.
 */
import { createHash } from "node:crypto";
import { readFile, realpath, stat } from "node:fs/promises";
import * as path from "node:path";
import { chunkText, contentTypeForClassification, contentTypeForPath, lineTable, type ChunkContentType, type ChunkRecord } from "./Chunker.js";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, withStoreRetry, type SqliteHandle } from "./SqliteDriver.js";
import { ContextStoreError } from "./types.js";
import { eventSummary, isSessionEventType } from "./eventSchemas.js";
import { factStrings, parseStoredFacts } from "./SummaryQualityGate.js";
import { REDACTED, redactKeyBodyRuns, redactSecretValues, redactSecretValuesYielding, redactUnverifiedKeyLines } from "../runtime/LogRedaction.js";
import { recordContextMetric } from "./ContextMetrics.js";

/**
 * 게시된 청크인가 — 별칭 `c` 의 `content_chunks` 행이 그 원천의 게시 세대(`chunk_publications`)인가(Plan 170 리뷰 M-3). 검색 · 복원 · 수 세기가
 * `c.published = 1` 대신 이 고정 조건을 쓴다(게시 직후 `published` 표시는 배치로 따라온다).
 */
export const PUBLISHED_CHUNK_CONDITION = "EXISTS (SELECT 1 FROM chunk_publications AS pub WHERE pub.project_id = c.project_id AND pub.source_type = c.source_type AND pub.source_id = c.source_id AND pub.generation = c.generation)";

/** 게시한 행 수가 청크 수와 다르다 — 트랜잭션을 되돌리는 표지(리뷰 M-1). */
class PublishCountMismatch extends Error {
  constructor() {
    super("publish-count-mismatch");
    this.name = "PublishCountMismatch";
  }
}

/** 원천 종류 → 원천 표 · ID 열(고정 목록 — 입력이 아니다). */
function sourceTable(sourceType: IndexSourceType): { table: string; idColumn: string } {
  if (sourceType === "artifact") return { table: "artifacts", idColumn: "artifact_id" };
  if (sourceType === "event") return { table: "session_events", idColumn: "event_id" };
  if (sourceType === "block") return { table: "compression_blocks", idColumn: "block_id" };
  return { table: "messages", idColumn: "message_id" };
}

/** 그 자리에서 동기 색인하는 원천 상한(§6). */
export const SYNC_INDEX_MAX_BYTES = 64 * 1024;
/** Plan 168의 트랜잭션 상한. 큰 FTS 배치는 worker에서 실행해 호스트 루프를 막지 않는다. */
export const INDEX_BATCH_BODY_BYTES = 128 * 1024;
/** 큐 상한(§6). */
export const INDEX_QUEUE_MAX = 1_000;
/** 원천 하나에서 색인하는 글의 상한 — 넘으면 `skipped`(trigram 색인이 원천의 몇 배가 된다). */
export const INDEX_SOURCE_MAX_BYTES = 32 * 1024 * 1024;
/** 큰 원천을 청킹할 때 한 번에 다루는 조각(줄 경계) — 청킹 자체가 이벤트 루프를 오래 막지 않게. */
const CHUNKING_SLICE_CHARS = 512 * 1024;

interface ChunkMaterial {
  text: string;
  contentType: ChunkContentType;
  language?: string;
  heading: string;
  firstLine: number;
  classification?: string;
}

/** 조각 청킹의 시작 자리(이어 쓰기) — 글자 위치 · 그 자리의 줄 번호 · 바이트 · 첫 청크 순번. */
interface SliceStart {
  from: number;
  line: number;
  byte: number;
  ordinal: number;
}

/** 조각으로 나눠 청킹하는 원천인가(글이 한 조각보다 큰 log · text · html · code). */
function isSliceable(material: ChunkMaterial): boolean {
  const kind = material.contentType;
  return (kind === "log" || kind === "text" || kind === "html" || kind === "code") && material.text.length > CHUNKING_SLICE_CHARS;
}

/** `from` 에서 시작하는 조각의 끝(글자 위치) — 한 조각 크기 뒤의 다음 줄 끝. 청킹과 이어 쓰기가 같은 경계를 쓴다. */
function sliceEnd(text: string, from: number): number {
  let to = Math.min(text.length, from + CHUNKING_SLICE_CHARS);
  if (to < text.length) {
    const newline = text.indexOf("\n", to);
    to = newline < 0 ? text.length : newline + 1;
  }
  return to;
}
/** 폴더 색인의 파일당 상한(§6.1). */
export const FOLDER_FILE_MAX_BYTES = 2 * 1024 * 1024;
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;

export interface IndexerConfig {
  /** `contextStore.index.readFiles` — read_file 로 읽은 구간을 색인한다. */
  readFiles: boolean;
  /** `contextStore.index.messages` — 원장 user · assistant 메시지를 색인한다. */
  messages: boolean;
  /** 장수 프로세스(데스크톱 · VSIX)면 유휴 시점에 큐를 계속 비운다. CLI 는 종료 직전 `drain` 만. */
  background: boolean;
}

/** 원천 종류 — Plan 171 이 `event`(세션 이벤트, v4 `session_events`)를, Plan 172 가 `block`(압축 블록, v5 `compression_blocks`)을 더했다. */
export type IndexSourceType = "artifact" | "message" | "event" | "block";

interface Job {
  sourceType: IndexSourceType;
  sourceId: string;
  /** 동기 경로가 이미 가진 글(재시작 뒤 재큐잉은 원천에서 다시 읽는다). */
  text?: string;
  firstLine?: number;
  evidence?: readonly string[];
}

export interface IndexOutcome {
  state: "indexed" | "skipped" | "restricted" | "deferred" | "unchanged" | "failed";
  chunks: number;
}

function jobKey(sourceType: IndexSourceType, sourceId: string): string {
  return `${sourceType}:${sourceId}`;
}

function sha256(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

function yieldTurn(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

function bodyBytes(chunk: ChunkRecord): number {
  return Buffer.byteLength(chunk.body, "utf8") + Buffer.byteLength(chunk.heading, "utf8");
}

/** 원천 행(색인에 필요한 것만). */
interface SourceRow {
  sourceType: IndexSourceType;
  sourceId: string;
  sessionId: string | null;
  branchId: string | null;
  sourceSeq: number | null;
  createdAt: string;
  indexState: string;
  restricted: boolean;
  representation: string;
  /** 아티팩트 */
  blobSha256?: string;
  sourceKind?: string;
  sourceLocator?: string;
  classification?: string;
  fileSha256?: string;
  readLineStart?: number;
  readLineEnd?: number;
  byteLength?: number;
  /** 메시지 */
  role?: string;
  /** 이벤트(Plan 171) */
  eventType?: string;
  dataJson?: string;
  /** 블록(Plan 172) */
  blockStatus?: string;
  blockTier?: number;
  summaryText?: string;
  factsJson?: string;
  /** 색인할 글이 이미 가린 표현이고 가린 곳이 있다(재검토 N-1 — 청크 행의 `redacted`). */
  contentRedacted?: boolean;
}

/** 실패한 원천의 재시도 — 프로세스당 최대 횟수 · 첫 대기(이후 4배씩, 리뷰 L-6). 무한 재시도 금지. */
const FAILED_RETRY_MAX = 3;
const FAILED_RETRY_BASE_MS = 5_000;
/** 미완 · 퇴역 세대를 지우는 한 트랜잭션의 행 수(리뷰 M-3 — FTS 두 벌 delete 트리거가 행마다 돈다). */
const PURGE_BATCH_ROWS = 64;
/** These updates do not fire the FTS body triggers, so retain the wider metadata batch. */
const METADATA_BATCH_ROWS = 64;
const CHUNK_INSERT_SQL = "INSERT INTO content_chunks(project_id, source_type, source_id, session_id, branch_id, source_seq, generation, published, representation, heading, body, "
  + "content_type, language, line_start, line_end, byte_start, byte_end, ordinal, continuation, chunk_sha256, evidence, created_at, redacted) "
  + "VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)";
/** 저장소를 열 때 남은 청크 정리(재검토 L-b · L-c)에 쓰는 시간 상한 — 넘으면 다음에 연 실행이 이어 한다. */
export const LEFTOVER_CLEANUP_BUDGET_MS = 500;

/**
 * doctor 용 남은 청크 수(재검토 L-c) — 퇴역 세대(게시 세대보다 작은 번호) · 표시가 따라오지 않은 게시 세대 · 원천 행이 없는 청크 · 게시된 적
 * 없고 색인 중도 아닌 원천의 청크. 표 전체를 훑는다(doctor 만 부른다). 저장소를 열 때 `cleanupLeftovers` 가 정리한다.
 */
export function chunkLeftovers(db: SqliteHandle, projectId: string): { retired: number; unsettled: number; sourceless: number; staleUnpublished: number } {
  const count = (sql: string): number => Number(db.prepare(sql).get(projectId)?.n ?? 0);
  const joined = "FROM content_chunks c JOIN chunk_publications p ON p.project_id = c.project_id AND p.source_type = c.source_type AND p.source_id = c.source_id WHERE c.project_id = ?";
  let sourceless = 0;
  let staleUnpublished = 0;
  for (const sourceType of ["artifact", "message", "event", "block"] as const) {
    const { table, idColumn } = sourceTable(sourceType);
    const sourceRow = `SELECT 1 FROM ${table} s WHERE s.project_id = c.project_id AND s.${idColumn} = c.source_id`;
    const unpublished = "NOT EXISTS (SELECT 1 FROM chunk_publications p WHERE p.project_id = c.project_id AND p.source_type = c.source_type AND p.source_id = c.source_id)";
    sourceless += count(`SELECT COUNT(*) AS n FROM content_chunks c WHERE c.project_id = ? AND c.source_type = '${sourceType}' AND NOT EXISTS (${sourceRow})`);
    staleUnpublished += count(`SELECT COUNT(*) AS n FROM content_chunks c WHERE c.project_id = ? AND c.source_type = '${sourceType}' AND ${unpublished} AND EXISTS (${sourceRow} AND s.index_state <> 'pending')`);
  }
  return {
    retired: count(`SELECT COUNT(*) AS n ${joined} AND c.generation < p.generation`),
    unsettled: count(`SELECT COUNT(*) AS n ${joined} AND c.generation = p.generation AND c.published = 0`),
    sourceless,
    staleUnpublished,
  };
}

export class ContextIndexer {
  private readonly queue = new Map<string, Job>();
  private readonly progress = new Map<string, number>();
  /** 이 프로세스에서 실패한 원천 — 상한 있는 백오프로만 다시 시도한다(리뷰 L-6). */
  private readonly failed = new Map<string, { count: number; retryAt: number; job: Job }>();
  /** 원천별 프로세스 내 잠금(리뷰 M-1) — 큐 · 동기 경로 · 재색인이 같은 원천을 동시에 만지지 않는다. */
  private readonly sourceLocks = new Map<string, Promise<void>>();
  /** 진행 중인 큰 색인을 다음 배치에서 멈추게 한다(강제 재색인이 기다리는 동안). */
  private readonly superseded = new Set<string>();
  private retryTimer: NodeJS.Timeout | undefined;
  private requeued = false;
  private running: Promise<void> | undefined;
  private backgroundTimer: NodeJS.Timeout | undefined;
  private config: IndexerConfig;

  constructor(private readonly store: ContextStore, private readonly scope: ProjectScope, config: IndexerConfig) {
    store.assertScope(scope);
    this.config = { ...config };
  }

  /** 손잡이가 바뀐 설정으로 다시 얻을 때. */
  configure(config: IndexerConfig): void {
    this.config = { ...config };
  }

  get settings(): Readonly<IndexerConfig> {
    return this.config;
  }

  private get projectId(): string {
    return this.scope.projectId;
  }

  private db(): SqliteHandle {
    return this.store.handle();
  }

  /** 진행 중인 원천의 진척(0~100) — 검색 결과의 `indexing:{artifactId, pct}`. */
  progressOf(sourceType: IndexSourceType, sourceId: string): number | undefined {
    return this.progress.get(jobKey(sourceType, sourceId));
  }

  /** 큐에 있거나 진행 중인 아티팩트(검색 노트용) — 최대 `limit` 개. */
  inProgress(limit = 5): Array<{ sourceType: IndexSourceType; sourceId: string; pct: number }> {
    const out: Array<{ sourceType: IndexSourceType; sourceId: string; pct: number }> = [];
    for (const [key, pct] of this.progress) {
      if (out.length >= limit) break;
      const at = key.indexOf(":");
      out.push({ sourceType: key.slice(0, at) as IndexSourceType, sourceId: key.slice(at + 1), pct });
    }
    return out;
  }

  get queuedCount(): number {
    return this.queue.size;
  }

  // ── 원천 읽기 ────────────────────────────────────────────────────────────

  private readSource(sourceType: IndexSourceType, sourceId: string): SourceRow | undefined {
    const db = this.db();
    if (sourceType === "artifact") {
      const row = db.prepare(
        "SELECT artifact_id, session_id, branch_id, anchor_message_seq, created_at, index_state, sensitivity, representation, blob_sha256, source_kind, "
        + "source_locator, classification, file_sha256, read_line_start, read_line_end, byte_length FROM artifacts WHERE project_id = ? AND artifact_id = ?",
      ).get(this.projectId, sourceId);
      if (!row) return undefined;
      return {
        sourceType,
        sourceId,
        sessionId: typeof row.session_id === "string" ? row.session_id : null,
        branchId: typeof row.branch_id === "string" ? row.branch_id : null,
        sourceSeq: row.anchor_message_seq === null || row.anchor_message_seq === undefined ? null : Number(row.anchor_message_seq),
        createdAt: String(row.created_at),
        indexState: String(row.index_state),
        restricted: String(row.sensitivity) === "restricted",
        representation: String(row.representation),
        ...(typeof row.blob_sha256 === "string" ? { blobSha256: row.blob_sha256 } : {}),
        sourceKind: String(row.source_kind),
        sourceLocator: String(row.source_locator),
        classification: String(row.classification),
        ...(typeof row.file_sha256 === "string" ? { fileSha256: row.file_sha256 } : {}),
        ...(row.read_line_start !== null && row.read_line_start !== undefined ? { readLineStart: Number(row.read_line_start) } : {}),
        ...(row.read_line_end !== null && row.read_line_end !== undefined ? { readLineEnd: Number(row.read_line_end) } : {}),
        byteLength: Number(row.byte_length) || 0,
      };
    }
    if (sourceType === "event") {
      const event = db.prepare(
        "SELECT event_id, session_id, branch_id, seq, created_at, index_state, event_type, data_json FROM session_events WHERE project_id = ? AND event_id = ?",
      ).get(this.projectId, sourceId);
      if (!event) return undefined;
      return {
        sourceType,
        sourceId,
        sessionId: String(event.session_id),
        branchId: String(event.branch_id),
        sourceSeq: Number(event.seq),
        createdAt: String(event.created_at),
        indexState: String(event.index_state),
        restricted: String(event.index_state) === "restricted",
        representation: "decoded-utf8",
        eventType: String(event.event_type),
        dataJson: String(event.data_json),
      };
    }
    if (sourceType === "block") {
      const block = db.prepare(
        "SELECT block_id, session_id, branch_id, range_end, created_at, index_state, status, tier, summary_text, facts_json FROM compression_blocks WHERE project_id = ? AND block_id = ?",
      ).get(this.projectId, sourceId);
      if (!block) return undefined;
      return {
        sourceType,
        sourceId,
        sessionId: String(block.session_id),
        branchId: String(block.branch_id),
        sourceSeq: Number(block.range_end),
        createdAt: String(block.created_at),
        indexState: String(block.index_state),
        restricted: String(block.index_state) === "restricted",
        representation: "decoded-utf8",
        blockStatus: String(block.status),
        blockTier: Number(block.tier),
        summaryText: String(block.summary_text),
        factsJson: String(block.facts_json),
      };
    }
    const row = db.prepare(
      "SELECT message_id, session_id, branch_id, seq, created_at, index_state, sensitivity, role FROM messages WHERE project_id = ? AND message_id = ?",
    ).get(this.projectId, sourceId);
    if (!row) return undefined;
    return {
      sourceType,
      sourceId,
      sessionId: String(row.session_id),
      branchId: String(row.branch_id),
      sourceSeq: Number(row.seq),
      createdAt: String(row.created_at),
      indexState: String(row.index_state),
      restricted: String(row.sensitivity) === "restricted",
      representation: "decoded-utf8",
      role: String(row.role),
    };
  }

  /** 색인할 글 · 종류. `undefined` 면 색인할 수 없다(`skipped`). */
  private async textOf(source: SourceRow, job: Job): Promise<{ text: string; contentType: ChunkContentType; language?: string; heading: string; firstLine: number; classification?: string; redacted?: boolean; representation?: string } | undefined> {
    if (source.sourceType === "event") {
      // Plan 171 §5: P1 · P2 이벤트의 사람이 읽는 요약 한 줄(타입별 고정 모양 — 원문 data 를 그대로 싣지 않는다).
      if (!source.eventType || !isSessionEventType(source.eventType)) return undefined;
      let data: Record<string, unknown>;
      try {
        const parsed = JSON.parse(source.dataJson ?? "{}") as unknown;
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined;
        data = parsed as Record<string, unknown>;
      } catch {
        return undefined;
      }
      return { text: eventSummary({ eventType: source.eventType, data }), contentType: "text", heading: `event · ${source.eventType}`, firstLine: 1 };
    }
    if (source.sourceType === "block") {
      // Plan 172 §4.2: 활성 블록의 요약 · 사실 문자열(저장본 — 저장 전 `redactSecretValues` 를 지났다). 미완 · 거절 · 고아 블록은 색인하지 않는다.
      if (source.blockStatus !== "active") return undefined;
      const facts = parseStoredFacts(source.factsJson ?? "");
      if (!facts) return undefined;
      const text = [source.summaryText ?? "", ...factStrings(facts)].filter((line) => line.trim().length > 0).join("\n");
      return { text, contentType: "text", heading: `block · T${source.blockTier ?? 1}`, firstLine: 1 };
    }
    if (source.sourceType === "message") {
      if (source.role !== "user" && source.role !== "assistant") return undefined;
      const message = await this.store.ledgerFor(this.scope).get(this.scope, source.sourceId);
      if ("error" in message) return undefined;
      if (message.sensitivity === "restricted") return undefined;
      return { text: message.content, contentType: "message", heading: `${message.role} · ${message.createdAt}`, firstLine: 1 };
    }
    const locator = source.sourceLocator ?? "";
    if (source.sourceKind === "file") {
      // Plan 170 재검토 N-1: 파일 원천(read_file · 폴더 색인 · 재색인 · 재시작 뒤 다시 읽기)은 나누기 **전에** 글 전체를 가린다 — 청크마다 가리면
      // 청크 경계에 걸친 PEM 키가 원문으로 남았다. 파일을 다시 읽을 수 있고 그 구간이 이 글과 같으면 파일 전체 문맥으로(복원과 같은 표현).
      const typed = contentTypeForPath(locator);
      const file = await this.readVerifiedFile(source);
      const range = (text: string): string => (source.readLineStart !== undefined ? sliceLines(text, source.readLineStart, source.readLineEnd ?? source.readLineStart) : text);
      const plain = job.text ?? (file && source.readLineStart !== undefined ? range(file.decoded) : undefined);
      if (plain === undefined) return undefined;
      const fromFile = file ? range(file.decoded) : undefined;
      // read_file 의 본문은 마지막 줄의 줄 끝이 없다 — 그 차이만 있으면 같은 구간이다(가린 표현도 같은 줄 끝을 떼어 맞춘다).
      const trailing = fromFile !== undefined && fromFile !== plain && fromFile.startsWith(plain) && /^(\r\n|\n|\r)$/.test(fromFile.slice(plain.length)) ? fromFile.length - plain.length : 0;
      let text: string;
      if (file && (fromFile === plain || trailing > 0)) {
        const whole = await fileSourceText(file.decoded, file.byteLength, source.readLineStart, source.readLineEnd);
        text = trailing > 0 ? whole.slice(0, whole.length - trailing) : whole;
      } else if (source.readLineStart !== undefined) {
        // 갭 보고서 #5(Plan 170 (a) 잔여): 검증할 수 없는 부분 읽기(게이트가 해시를 재지 않은 16 MiB 초과 파일 · 그 뒤 바뀐 파일)는 앞뒤 문맥에서
        // BEGIN/END 를 찾을 수 없다 — 4줄 덩어리 규칙만으로는 1~3줄 읽기의 키 본문이 색인 · 검색에 남았다. 그래서 키 본문 모양의 줄을 1줄부터 가린다.
        // 색인에서 빼는 것보다 이쪽을 택한 이유: 큰 로그 · 데이터 파일의 부분 읽기를 계속 찾을 수 있고, 과잉 가림(48자 이상 base64 글자만인 줄 —
        // 예: 64자 hex 해시 한 줄)은 그 줄만 `[REDACTED]` + 청크 `redacted` 표시로 끝난다(손실을 숨기지 않는다). 대상은 이 경로뿐이다.
        text = await redactFileText(plain, { partial: true, keyBodyMinLines: 1 });
      } else {
        text = await redactFileText(plain, { partial: true });
      }
      return { text, ...typed, heading: locator, firstLine: job.firstLine ?? source.readLineStart ?? 1, redacted: text !== plain, representation: FILE_SOURCE_REPRESENTATION };
    }
    if (!source.blobSha256) return undefined;
    let text = job.text;
    if (text === undefined) {
      if ((source.byteLength ?? 0) > INDEX_SOURCE_MAX_BYTES) return undefined;
      try {
        text = new TextDecoder("utf-8").decode(await this.store.blobs.getVerified(source.blobSha256));
      } catch {
        return undefined;
      }
    }
    const contentType = contentTypeForClassification(source.classification ?? "plain", source.sourceKind ?? "tool-result", locator);
    return { text, contentType, heading: locator.slice(0, 160), firstLine: 1, ...(source.classification ? { classification: source.classification } : {}) };
  }

  /**
   * 파일 기반 원천의 파일 — 다시 읽어 기록한 해시와 같을 때만(그 뒤 바뀌었으면 과거 원본을 지금 파일로 바꿔 넣지 않는다, §8.5). 재시작 뒤의
   * 색인(그때 읽은 줄 구간)과 파일 전체 문맥의 가리기(재검토 N-1)가 쓴다. 경로는 작업공간 안(realpath)이어야 한다.
   */
  private async readVerifiedFile(source: SourceRow): Promise<{ decoded: string; byteLength: number } | undefined> {
    if (!source.fileSha256) return undefined;
    const absolute = await resolveInsideWorkspace(this.scope.root.canonicalRoot, source.sourceLocator ?? "");
    if (!absolute) return undefined;
    try {
      const info = await stat(absolute);
      if (!info.isFile() || info.size > INDEX_SOURCE_MAX_BYTES) return undefined;
      const data = await readFile(absolute);
      if (createHash("sha256").update(data).digest("hex") !== source.fileSha256) return undefined;
      return { decoded: new TextDecoder("utf-8").decode(data), byteLength: data.byteLength };
    } catch {
      return undefined;
    }
  }

  // ── 진입점 ──────────────────────────────────────────────────────────────

  /**
   * 게이트가 원본을 보관한 직후(§6 표 첫 줄). ≤64 KiB 는 그 자리에서 트랜잭션 하나로, 크면 큐로. 던지지 않는다.
   * `text` 는 저장본(redacted) 글 — 게이트가 방금 blob 으로 넣은 그것이다. `evidence` 는 게이트가 고른 증거 줄(청크의 `evidence` 표시).
   */
  async afterArtifactStored(artifactId: string, text: string | undefined, options: { evidence?: readonly string[]; firstLine?: number } = {}): Promise<IndexOutcome> {
    const job: Job = { sourceType: "artifact", sourceId: artifactId, ...(text !== undefined ? { text } : {}), ...options };
    try {
      if (text !== undefined && Buffer.byteLength(text, "utf8") <= SYNC_INDEX_MAX_BYTES) {
        this.queue.delete(jobKey("artifact", artifactId));
        return await this.indexNow(job, { singleTransaction: true });
      }
      this.enqueue(job);
      this.kick();
      return { state: "deferred", chunks: 0 };
    } catch {
      return { state: "failed", chunks: 0 };
    }
  }

  /** 원장 sync 직후(§6 표) — 이 세션의 `pending` user · assistant 메시지를 큐에. 설정이 끄면 아무것도 하지 않는다. */
  afterLedgerSync(sessionId: string): void {
    if (!this.config.messages) return;
    try {
      const rows = this.db().prepare(
        "SELECT message_id FROM messages WHERE project_id = ? AND session_id = ? AND index_state = 'pending' AND role IN ('user','assistant') ORDER BY seq LIMIT ?",
      ).all(this.projectId, sessionId, INDEX_QUEUE_MAX);
      for (const row of rows) this.enqueue({ sourceType: "message", sourceId: String(row.message_id) });
      this.kick();
    } catch {
      // 저장소를 쓸 수 없다 — 원천은 pending 으로 남고 다음 실행이 다시 큐에 넣는다.
    }
  }

  /** Plan 171: 저널 배치가 기록한 `pending` 이벤트를 큐에(작은 요약이라 큐가 곧 처리한다). */
  afterEventsRecorded(eventIds: readonly string[]): void {
    for (const id of eventIds.slice(0, INDEX_QUEUE_MAX)) this.enqueue({ sourceType: "event", sourceId: id });
    this.kick();
  }

  /** Plan 172 §4.2: 단계 C 가 `active` 로 바꾼 블록(색인 대상 `pending`)을 큐에. */
  afterBlocksActivated(blockIds: readonly string[]): void {
    for (const id of blockIds.slice(0, INDEX_QUEUE_MAX)) this.enqueue({ sourceType: "block", sourceId: id });
    this.kick();
  }

  /** 저장소를 처음 쓸 때 한 번(§6.0) — `pending` 원천을 최근 것부터. */
  requeuePending(): void {
    if (this.requeued) return;
    this.requeued = true;
    try {
      const db = this.db();
      const artifacts = db.prepare(
        "SELECT artifact_id FROM artifacts WHERE project_id = ? AND index_state = 'pending' ORDER BY created_at DESC, artifact_id DESC LIMIT ?",
      ).all(this.projectId, INDEX_QUEUE_MAX);
      for (const row of artifacts) this.enqueue({ sourceType: "artifact", sourceId: String(row.artifact_id) }, false);
      if (this.config.messages) {
        const messages = db.prepare(
          "SELECT message_id FROM messages WHERE project_id = ? AND index_state = 'pending' AND role IN ('user','assistant') ORDER BY created_at DESC, seq DESC LIMIT ?",
        ).all(this.projectId, INDEX_QUEUE_MAX);
        for (const row of messages) this.enqueue({ sourceType: "message", sourceId: String(row.message_id) }, false);
      }
      // Plan 171: 세션 이벤트(v4). CLI 가 끝난 뒤 남은 이벤트 색인도 이 조회로 이어진다(Plan 170 §6.0).
      const events = db.prepare(
        "SELECT event_id FROM session_events WHERE project_id = ? AND index_state = 'pending' ORDER BY created_at DESC, seq DESC LIMIT ?",
      ).all(this.projectId, INDEX_QUEUE_MAX);
      for (const row of events) this.enqueue({ sourceType: "event", sourceId: String(row.event_id) }, false);
      // Plan 172 §4.2: 활성 블록(원천 행의 `index_state` 가 재큐잉의 정본 — 메모리 큐는 캐시일 뿐).
      const blocks = db.prepare(
        "SELECT block_id FROM compression_blocks WHERE project_id = ? AND index_state = 'pending' AND status = 'active' ORDER BY created_at DESC LIMIT ?",
      ).all(this.projectId, INDEX_QUEUE_MAX);
      for (const row of blocks) this.enqueue({ sourceType: "block", sourceId: String(row.block_id) }, false);
      this.kick();
      // 재검토 L-b · L-c: 지난 실행이 남긴 정리(시간 상한 · `unref` 양보 — CLI 프로세스를 붙잡지 않는다).
      void this.cleanupLeftovers().catch(() => undefined);
    } catch {
      this.requeued = false;
    }
  }

  private enqueue(job: Job, markOverflow = true): void {
    const key = jobKey(job.sourceType, job.sourceId);
    const failure = this.failed.get(key);
    // 리뷰 L-6: 실패한 원천은 상한(3회) 안에서 백오프가 지난 뒤에만 다시 받는다.
    if (failure && (failure.count >= FAILED_RETRY_MAX || Date.now() < failure.retryAt)) return;
    const existing = this.queue.get(key);
    if (existing) {
      if (job.text !== undefined && existing.text === undefined) this.queue.set(key, { ...existing, ...job });
      return;
    }
    if (this.queue.size >= INDEX_QUEUE_MAX) {
      if (!markOverflow) return;
      // 가장 오래된 작업을 빼고 그 원천을 "색인 생략" 으로(§6 — 무한 큐 금지). doctor 가 수를 보인다.
      const [oldestKey, oldest] = this.queue.entries().next().value as [string, Job];
      this.queue.delete(oldestKey);
      this.markSkipped(oldest.sourceType, oldest.sourceId);
    }
    this.queue.set(key, job);
  }

  /** 실패 기록(리뷰 L-6) — 다음 시도 시각을 정하고, 장수 프로세스는 그때 다시 큐에 넣는다(`unref` 타이머). */
  private noteFailure(key: string, job: Job): void {
    const previous = this.failed.get(key);
    const count = (previous?.count ?? 0) + 1;
    const retryAt = Date.now() + FAILED_RETRY_BASE_MS * 4 ** (count - 1);
    this.failed.set(key, { count, retryAt, job });
    if (!this.config.background || count >= FAILED_RETRY_MAX || this.retryTimer) return;
    this.retryTimer = setTimeout(() => {
      this.retryTimer = undefined;
      for (const [failedKey, entry] of this.failed) {
        if (entry.count < FAILED_RETRY_MAX && Date.now() >= entry.retryAt) this.enqueue({ ...entry.job }, false);
        void failedKey;
      }
      this.kick();
    }, Math.max(0, retryAt - Date.now()));
    this.retryTimer.unref?.();
  }

  private markSkipped(sourceType: IndexSourceType, sourceId: string): void {
    try {
      const { table, idColumn } = sourceTable(sourceType);
      withImmediateTransaction(this.db(), () => {
        this.db().prepare(`UPDATE ${table} SET index_state = 'skipped', indexed_at = ? WHERE project_id = ? AND ${idColumn} = ? AND index_state = 'pending'`)
          .run(this.store.now(), this.projectId, sourceId);
      }, SHORT_BEGIN_WAIT);
    } catch {
      // 표시하지 못하면 pending 으로 남는다 — 다음 실행이 다시 큐에 넣는다.
    }
  }

  /** 백그라운드 처리 예약 — 장수 프로세스만. `unref` 라 프로세스를 붙잡지 않는다. */
  private kick(): void {
    if (!this.config.background || this.backgroundTimer || this.queue.size === 0) return;
    this.backgroundTimer = setTimeout(() => {
      this.backgroundTimer = undefined;
      void this.drain(Number.POSITIVE_INFINITY, undefined, { background: true }).catch(() => undefined);
    }, 0);
    this.backgroundTimer.unref?.();
  }

  /**
   * 큐를 비운다 — `deadlineMs` 가 지나거나 `signal` 이 취소되면 다음 배치 전에 멈춘다. 멈춘 원천은 pending 으로 남고, 넣은 미완 세대는 지우지
   * 않는다 — 다음 drain(같은 프로세스든 다음 CLI 실행이든)이 그 세대의 마지막 순번 다음부터 이어 쓴다(리뷰 H-3). 남은 작업 수를 돌려준다.
   * 동시에 두 번 돌지 않는다.
   */
  async drain(deadlineMs: number, signal?: AbortSignal, options: { background?: boolean } = {}): Promise<number> {
    if (this.running) {
      await this.running.catch(() => undefined);
      if (options.background) return this.queue.size;
    }
    const startedAt = Date.now();
    const expired = (): boolean => signal?.aborted === true || Date.now() - startedAt >= deadlineMs;
    let indexedSources = 0;
    let indexedChunks = 0;
    const run = (async () => {
      while (this.queue.size > 0 && !expired()) {
        const [key, job] = this.queue.entries().next().value as [string, Job];
        this.queue.delete(key);
        const outcome = await this.indexNow(job, { singleTransaction: false, expired, ...(options.background ? { background: true } : {}) }).catch(() => ({ state: "failed" as const, chunks: 0 }));
        if (outcome.state === "indexed") {
          indexedSources += 1;
          indexedChunks += outcome.chunks;
        }
        if (outcome.state === "deferred") {
          // 마감에 걸려 멈췄다 — 원천은 pending 그대로, 이 작업을 큐 **맨 앞**에 다시 둔다(리뷰 L-8 — 예전 주석과 달리 맨 뒤에 붙었다).
          const rest = [...this.queue.entries()];
          this.queue.clear();
          this.queue.set(key, job);
          for (const [restKey, restJob] of rest) this.queue.set(restKey, restJob);
          break;
        }
        if (outcome.state === "failed") this.noteFailure(key, job);
        else this.failed.delete(key);
      }
    })();
    this.running = run;
    try {
      await run;
    } finally {
      if (this.running === run) this.running = undefined;
    }
    // Plan 173 §4.1: 색인 지표 — 비우기 한 번에 한 행(원천 수 · 청크 수 · 소요 · 남은 큐 길이). 본문 · 경로는 싣지 않는다.
    if (indexedSources > 0) {
      recordContextMetric(this.store, this.scope, {
        operation: "index", durationMs: Date.now() - startedAt, success: true,
        detail: { sources: indexedSources, chunks: indexedChunks, queued: this.queue.size, background: options.background === true },
      });
    }
    if (options.background && this.queue.size > 0) this.kick();
    return this.queue.size;
  }

  /** 원천별 잠금(리뷰 M-1) — 같은 원천의 색인 · 재색인은 차례로 돈다. */
  private async withSourceLock<T>(key: string, fn: () => Promise<T>): Promise<T> {
    const previous = this.sourceLocks.get(key) ?? Promise.resolve();
    let release!: () => void;
    const mine = new Promise<void>((resolve) => { release = resolve; });
    const chained = previous.then(() => mine);
    this.sourceLocks.set(key, chained);
    await previous.catch(() => undefined);
    try {
      return await fn();
    } finally {
      release();
      if (this.sourceLocks.get(key) === chained) this.sourceLocks.delete(key);
    }
  }

  /**
   * 원천 하나의 세대 교체(§6.0 0~3). `singleTransaction` 이면 1~3 이 트랜잭션 하나(≤64 KiB 동기 경로).
   * 저장소 오류는 던지지 않고 `failed` 로(원천은 pending 그대로).
   *
   * 리뷰 수정(Plan 170 §16.7):
   * - H-1 청크 본문 · 제목은 넣기 직전에 `redactSecretValues` — 좌표는 원문 기준, `chunk_sha256` 은 가린 본문 기준, `redacted` 표시.
   * - H-3 강제가 아닌 큰 색인은 남아 있는 미완 세대(게시된 세대보다 큰 번호, 순번이 0 부터 빈틈없음)를 이어 쓴다 — 청킹은 결정적이다.
   * - M-1 원천별 잠금 · 세대 번호는 미완 행을 포함한 최댓값 + 1(재사용 금지) · 게시 행 수가 청크 수와 다르면 게시하지 않는다.
   * - M-3 게시는 원천마다 게시 세대를 가리키는 `chunk_publications` 한 행의 UPSERT 다(원자적 · 쌈). 청크 행의 `published` 표시 · 브랜치
   *   좌표 맞추기와 옛 세대 지우기는 게시 뒤 작은 배치 + 양보로 한다 — 큰 원천의 게시가 행 페이지 전부를 한 트랜잭션에서 다시 쓰지 않게.
   */
  async indexNow(job: Job, options: { singleTransaction: boolean; expired?: () => boolean; background?: boolean; force?: boolean }): Promise<IndexOutcome> {
    const key = jobKey(job.sourceType, job.sourceId);
    if (options.force && this.sourceLocks.has(key)) this.superseded.add(key);
    return this.withSourceLock(key, () => this.indexLocked(key, job, options));
  }

  private async indexLocked(key: string, job: Job, options: { singleTransaction: boolean; expired?: () => boolean; background?: boolean; force?: boolean }): Promise<IndexOutcome> {
    if (options.force) this.superseded.delete(key);
    let source: SourceRow | undefined;
    try {
      source = this.readSource(job.sourceType, job.sourceId);
    } catch {
      return { state: "failed", chunks: 0 };
    }
    if (!source) return { state: "skipped", chunks: 0 };
    if (source.restricted || source.indexState === "restricted") return { state: "restricted", chunks: 0 };
    if (!options.force && source.indexState !== "pending") return { state: "unchanged", chunks: 0 };
    // 완료 기준 검증 1: 설정이 끄면 원천을 `skipped` 로 남긴다 — pending 으로 두면 영수증이 "아직 색인 중" 이라 말하고 열 때마다 다시 큐에 들어간다.
    if (source.sourceType === "artifact" && source.sourceKind === "file" && source.sessionId !== null && !this.config.readFiles) {
      this.setSourceState(source, "skipped");
      return { state: "skipped", chunks: 0 };
    }
    if (source.sourceType === "message" && !this.config.messages) return { state: "skipped", chunks: 0 };
    const material = await this.textOf(source, job);
    if (!material || material.text.length === 0) {
      this.setSourceState(source, "skipped");
      return { state: "skipped", chunks: 0 };
    }
    // 재검토 N-1: 파일 원천의 청크는 가린 표현의 것이다(표현 · 가림 표시를 청크 행에).
    if (material.representation) source = { ...source, representation: material.representation, ...(material.redacted ? { contentRedacted: true } : {}) };
    if (Buffer.byteLength(material.text, "utf8") > INDEX_SOURCE_MAX_BYTES) {
      this.setSourceState(source, "skipped");
      return { state: "skipped", chunks: 0 };
    }
    this.progress.set(key, 0);
    try {
      // 재검토 Low 2: 마감이 이미 지났으면 청킹(큰 원천은 수백 ms)도 하지 않는다.
      if (!options.singleTransaction && (options.expired?.() ?? false)) return { state: "deferred", chunks: 0 };
      // 이어 쓰기면 마지막 행이 든 조각부터만 청킹한다(아니면 전체).
      const partial = options.force || options.singleTransaction ? undefined : await this.resumeChunks(source, material);
      const chunks = partial?.chunks ?? await this.chunkAll(material, options.singleTransaction);
      const totalChunks = partial?.total ?? chunks.length;
      markEvidence(chunks, job.evidence);
      const resume = partial?.resume ?? (options.force || options.singleTransaction ? undefined : this.resumableGeneration(source, chunks));
      if (!resume) await this.purgeChunks(source, "unpublished");
      if (options.singleTransaction) {
        await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
          const generation = this.nextGeneration(source!);
          this.insertChunks(source!, generation, chunks);
          this.publish(source!, generation, chunks.length, true);
        }, SHORT_BEGIN_WAIT));
        this.store.noteWrites(chunks.length + 2);
        await this.purgeChunks(source, "retired");
        return { state: "indexed", chunks: chunks.length };
      }
      // 큰 원천 — 세대 번호(또는 이어 쓸 미완 세대), 짧은 FTS 배치마다 넣기, 마지막에 게시.
      const generation = resume?.generation ?? await withStoreRetry(() => withImmediateTransaction(this.db(), () => this.nextGeneration(source!), SHORT_BEGIN_WAIT));
      const startOrdinal = resume ? resume.nextOrdinal : 0;
      let batch: ChunkRecord[] = [];
      let batchBytes = 0;
      let written = startOrdinal;
      const halted = (): boolean => (options.expired?.() ?? false) || this.superseded.has(key);
      const flush = async (): Promise<boolean> => {
        if (batch.length === 0) return true;
        const rows = batch;
        batch = [];
        batchBytes = 0;
        await withStoreRetry(() => this.store.writeIndexBatch(CHUNK_INSERT_SQL, this.chunkParameters(source!, generation, rows), rows.length));
        written += rows.length;
        this.progress.set(key, Math.min(99, Math.floor((written / Math.max(1, totalChunks)) * 100)));
        await (options.background ? backgroundYield() : yieldTurn());
        return !halted();
      };
      // 재검토 L-d: 같은 원천의 재색인이 이 작업을 대체했으면(`superseded`) 마감이 아니다 — `unchanged` 로 끝내 비우기 루프가 멈추거나 낡은 작업을
      // 큐 맨 앞에 다시 넣지 않게 한다(재색인이 잠금을 받아 이어 한다).
      const haltedOutcome = (): IndexOutcome => (this.superseded.has(key) ? { state: "unchanged", chunks: written } : { state: "deferred", chunks: written });
      for (const chunk of chunks) {
        if (chunk.ordinal < startOrdinal) continue;
        const bytes = bodyBytes(chunk);
        if (batch.length > 0 && batchBytes + bytes > INDEX_BATCH_BODY_BYTES) {
          if (!(await flush())) return haltedOutcome();
        }
        batch.push(chunk);
        batchBytes += bytes;
      }
      if (!(await flush())) return haltedOutcome();
      const published = await withStoreRetry(() => withImmediateTransaction(this.db(), () => this.publish(source!, generation, totalChunks, false), SHORT_BEGIN_WAIT)).catch((error: unknown) => {
        if (error instanceof PublishCountMismatch) return false;
        throw error;
      });
      this.store.noteWrites(2);
      if (!published) {
        // 새 세대의 행 수가 청크 수와 다르다(다른 프로세스가 0 단계로 지웠거나 섞였다) — 게시하지 않고 미완 행을 치운다. 원천은 pending.
        await this.purgeChunks(source, "unpublished");
        return { state: "failed", chunks: 0 };
      }
      // 재검토 L-b: 게시 뒤 정리도 마감을 지킨다 — 멈추면 남은 표시 · 퇴역 행은 다음 실행이 연 뒤 `cleanupLeftovers` 가 한다(게시는 이미 끝났다).
      await this.settlePublication(source, generation, options.background === true, halted);
      await this.purgeChunks(source, "retired", options.background, halted);
      return { state: "indexed", chunks: totalChunks };
    } catch (error) {
      if (error instanceof ContextStoreError) this.store.noteFailure(error);
      return { state: "failed", chunks: 0 };
    } finally {
      this.progress.delete(key);
    }
  }

  /** 청킹 — 큰 원천(log · text · html · code)은 줄 경계 조각마다 나눠 하고 사이에 양보한다. `start` 를 주면 그 조각부터(이어 쓰기 — 재검토 Low 2). */
  private async chunkAll(material: ChunkMaterial, small: boolean, start?: SliceStart): Promise<ChunkRecord[]> {
    if (small || !isSliceable(material)) {
      return chunkText({ text: material.text, contentType: material.contentType, headingPrefix: material.heading, firstLine: material.firstLine, ...(material.language ? { language: material.language } : {}), ...(material.classification ? { classification: material.classification } : {}) });
    }
    const out: ChunkRecord[] = [];
    let from = start?.from ?? 0;
    let line = start?.line ?? material.firstLine;
    let byte = start?.byte ?? 0;
    const ordinalOffset = start?.ordinal ?? 0;
    while (from < material.text.length) {
      const to = sliceEnd(material.text, from);
      const slice = material.text.slice(from, to);
      const chunks = chunkText({ text: slice, contentType: material.contentType, headingPrefix: material.heading, firstLine: line, firstByte: byte, ...(material.language ? { language: material.language } : {}), ...(material.classification ? { classification: material.classification } : {}) });
      for (const chunk of chunks) out.push({ ...chunk, ordinal: ordinalOffset + out.length });
      line += lineTable(slice).length;
      byte += Buffer.byteLength(slice, "utf8");
      from = to;
      await yieldTurn();
    }
    return out;
  }

  /**
   * 재검토 Low 2(Plan 170 §16.7.1 후속): 이어 쓰기는 원천 전체를 다시 청킹하지 않는다 — 미완 세대의 마지막 행이 든 조각(512K 줄 경계 — 청킹은
   * 조각마다 결정적)부터만 청킹한다. 조각 경계는 글자 위치로 다시 계산하고(청킹 없이 `indexOf` 만), 그 조각의 첫 청크 순번은 미완 세대에 이미 있는
   * 행(`byte_start` = 조각 시작 바이트)에서 읽는다. 마지막 행이 이번 청킹의 같은 순번과 같지 않으면(L-e) `undefined` — 호출자가 처음부터 한다.
   */
  private async resumeChunks(source: SourceRow, material: ChunkMaterial): Promise<{ chunks: ChunkRecord[]; total: number; resume: { generation: number; nextOrdinal: number } } | undefined> {
    if (!isSliceable(material)) return undefined;
    let candidate: { generation: number; count: number; lastByteEnd: number; lastSha: string } | undefined;
    try {
      const db = this.db();
      const publishedGeneration = this.publishedGeneration(source) ?? 0;
      const row = db.prepare(
        "SELECT generation AS g, COUNT(*) AS n, MIN(ordinal) AS lo, MAX(ordinal) AS hi FROM content_chunks "
        + "WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation > ? GROUP BY generation ORDER BY generation DESC LIMIT 1",
      ).get(...this.bind(source), publishedGeneration);
      if (!row || Number(row.n) === 0 || Number(row.lo) !== 0 || Number(row.hi) !== Number(row.n) - 1) return undefined;
      const others = db.prepare("SELECT COUNT(*) AS n FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation > ? AND generation <> ?").get(...this.bind(source), publishedGeneration, Number(row.g));
      if (Number(others?.n) > 0) return undefined;
      if (!this.sameRepresentation(source, Number(row.g))) return undefined;
      const last = db.prepare("SELECT byte_end, chunk_sha256 FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND ordinal = ?")
        .get(...this.bind(source), Number(row.g), Number(row.n) - 1);
      if (!last) return undefined;
      candidate = { generation: Number(row.g), count: Number(row.n), lastByteEnd: Number(last.byte_end), lastSha: String(last.chunk_sha256) };
    } catch {
      return undefined;
    }
    // 마지막 행이 끝나는 조각을 찾는다(청킹 없이).
    let from = 0;
    let line = material.firstLine;
    let byte = 0;
    for (;;) {
      if (from >= material.text.length) return undefined;
      const to = sliceEnd(material.text, from);
      const slice = material.text.slice(from, to);
      const bytes = Buffer.byteLength(slice, "utf8");
      if (candidate.lastByteEnd > byte && candidate.lastByteEnd <= byte + bytes) break;
      line += lineTable(slice).length;
      byte += bytes;
      from = to;
    }
    const first = this.db().prepare("SELECT ordinal FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND byte_start = ? ORDER BY ordinal LIMIT 1")
      .get(...this.bind(source), candidate.generation, byte);
    if (!first) return undefined;
    const ordinal = Number(first.ordinal);
    const chunks = await this.chunkAll(material, false, { from, line, byte, ordinal });
    const total = ordinal + chunks.length;
    const lastChunk = chunks.find((chunk) => chunk.ordinal === candidate!.count - 1);
    if (!lastChunk || candidate.count > total || lastChunk.byteEnd !== candidate.lastByteEnd || chunkRowOf(source, lastChunk).sha256 !== candidate.lastSha) return undefined;
    return { chunks, total, resume: { generation: candidate.generation, nextOrdinal: candidate.count } };
  }

  /** 원천 바인딩(모든 문장이 `project_id` · `source_type` · `source_id` 를 묶는다). */
  private bind(source: SourceRow): readonly [string, string, string] {
    return [this.projectId, source.sourceType, source.sourceId] as const;
  }

  /** 새 세대 번호 — 미완 행을 포함한 최댓값 + 1(리뷰 M-1: 지운 미완 세대의 번호를 다시 쓰지 않는다). */
  private nextGeneration(source: SourceRow): number {
    const row = this.db().prepare("SELECT COALESCE(MAX(generation), 0) AS g FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ?").get(...this.bind(source));
    const fromChunks = Number(row?.g) || 0;
    const floor = this.generationFloor.get(jobKey(source.sourceType, source.sourceId)) ?? 0;
    const next = Math.max(fromChunks, floor) + 1;
    this.generationFloor.set(jobKey(source.sourceType, source.sourceId), next);
    return next;
  }

  /** 이 프로세스에서 원천마다 마지막으로 쓴 세대 번호 — 미완 행을 지운 뒤에도 같은 번호를 다시 내지 않는다(리뷰 M-1). */
  private readonly generationFloor = new Map<string, number>();

  /**
   * 이어 쓸 수 있는 미완 세대(리뷰 H-3): 게시된 세대보다 큰 번호이고 순번이 0 부터 빈틈없으며 이번 청크 수보다 적다. 아니면 `undefined`.
   */
  private resumableGeneration(source: SourceRow, chunks: readonly ChunkRecord[]): { generation: number; nextOrdinal: number } | undefined {
    const totalChunks = chunks.length;
    try {
      const db = this.db();
      const publishedGeneration = this.publishedGeneration(source) ?? 0;
      const row = db.prepare(
        "SELECT generation AS g, COUNT(*) AS n, MIN(ordinal) AS lo, MAX(ordinal) AS hi FROM content_chunks "
        + "WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation > ? GROUP BY generation ORDER BY generation DESC LIMIT 1",
      ).get(...this.bind(source), publishedGeneration);
      if (!row) return undefined;
      const count = Number(row.n);
      // 다 넣었는데 게시 전에 마감에 걸린 세대(count === totalChunks)도 이어 쓴다 — 넣을 것 없이 게시만 한다.
      if (Number(row.lo) !== 0 || Number(row.hi) !== count - 1 || count > totalChunks) return undefined;
      // 재검토 L-e: 순번 수만이 아니라 마지막으로 넣은 행이 이번 청킹의 같은 순번과 같아야 이어 쓴다(원천 · 청킹 규칙이 바뀌었으면 처음부터).
      if (count > 0) {
        const last = db.prepare("SELECT byte_end, chunk_sha256 FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND ordinal = ?")
          .get(...this.bind(source), Number(row.g), count - 1);
        const expected = chunks[count - 1]!;
        if (!last || Number(last.byte_end) !== expected.byteEnd || String(last.chunk_sha256) !== chunkRowOf(source, expected).sha256) return undefined;
      }
      // 미완 세대가 여럿이면 가장 큰 것만 이어 쓴다 — 나머지는 아래 지우기가 치운다.
      const others = db.prepare("SELECT COUNT(*) AS n FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation > ? AND generation <> ?").get(...this.bind(source), publishedGeneration, Number(row.g));
      if (Number(others?.n) > 0) return undefined;
      if (!this.sameRepresentation(source, Number(row.g))) return undefined;
      return { generation: Number(row.g), nextOrdinal: count };
    } catch {
      return undefined;
    }
  }

  /**
   * 갭 보고서 3.4 (c): 이어 쓸 세대의 행이 모두 이번 표현(`representation`)인가. 내용이 같아도 v6 전의 `decoded-utf8` 세대(청크 단위 가림)를
   * 다시 게시하지 않는다 — 표현이 다르면 처음부터 새 세대로.
   */
  private sameRepresentation(source: SourceRow, generation: number): boolean {
    const row = this.db().prepare("SELECT COUNT(*) AS n FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND representation <> ?")
      .get(...this.bind(source), generation, source.representation);
    return Number(row?.n) === 0;
  }

  /** 이 원천의 게시 세대(`chunk_publications`, 리뷰 M-3) — 없으면 `undefined`. */
  private publishedGeneration(source: SourceRow): number | undefined {
    const row = this.db().prepare("SELECT generation FROM chunk_publications WHERE project_id = ? AND source_type = ? AND source_id = ?").get(...this.bind(source));
    return row ? Number(row.generation) : undefined;
  }

  /**
   * 작은 배치 + 양보로 같은 문장을 바뀌는 행이 없을 때까지(리뷰 M-3). 실패는 삼킨다 — 다음 색인이 다시 한다. 재검토 L-b: `stop` 이 참이면(CLI 종료
   * 비우기의 마감 · 대체된 작업) 다음 배치 전에 멈춘다 — 남은 정리는 다음 실행이 저장소를 열 때 한다(`cleanupLeftovers`). 다 했으면 true.
   */
  private async inBatches(sql: string, params: ReadonlyArray<string | number | null>, background: boolean, stop?: () => boolean, batchRows = PURGE_BATCH_ROWS): Promise<boolean> {
    try {
      for (let round = 0; round < 1_000_000; round += 1) {
        if (stop?.()) return false;
        const changes = await withStoreRetry(() => this.store.writeIndexBatch(sql, [params], 1));
        if (changes < batchRows) return true;
        await (background ? backgroundYield() : yieldTurn());
      }
    } catch {
      // 다음 색인이 다시 한다.
    }
    return false;
  }

  /**
   * 게시 뒤 남은 정리(재검토 L-b · L-c) — 저장소를 처음 쓸 때 한 번, 시간 상한 안에서. 지난 실행이 마감으로 멈췄거나(L-b) 죽어서 남긴 행:
   * 게시 세대보다 작은 세대(퇴역), 원천 행이 없는 청크, 색인 대상이 아닌 원천(skipped · restricted)의 미게시 세대를 지우고, 게시 세대인데
   * `published` 표시 · 아티팩트 좌표가 따라오지 않은 행을 맞춘다. `pending` 원천의 미완 세대는 그대로(다음 색인이 이어 쓴다 — 리뷰 H-3).
   * `indexed` 원천의 미게시 세대도 지우지 않는다(같은 원천의 재색인이 지금 쓰는 중일 수 있다) — doctor 가 수만 보인다. 실패는 삼킨다.
   */
  async cleanupLeftovers(budgetMs = LEFTOVER_CLEANUP_BUDGET_MS): Promise<{ sources: number; complete: boolean }> {
    const startedAt = Date.now();
    const stop = (): boolean => Date.now() - startedAt >= budgetMs;
    let cleaned = 0;
    try {
      // 원천 단위로 색인 순서대로 훑는다(UNIQUE 색인의 앞부분 — 표 전체를 한 번에 훑지 않는다). 쪽마다 양보.
      const page = this.db().prepare(
        "SELECT source_type, source_id FROM content_chunks WHERE project_id = ? AND (source_type > ? OR (source_type = ? AND source_id > ?)) "
        + "GROUP BY source_type, source_id ORDER BY source_type, source_id LIMIT 200",
      );
      let afterType = "";
      let afterId = "";
      for (let round = 0; round < 100_000; round += 1) {
        if (stop()) return { sources: cleaned, complete: false };
        const rows = page.all(this.projectId, afterType, afterType, afterId);
        if (rows.length === 0) return { sources: cleaned, complete: true };
        for (const row of rows) {
          if (stop()) return { sources: cleaned, complete: false };
          const sourceType = String(row.source_type) as IndexSourceType;
          const sourceId = String(row.source_id);
          if (await this.withSourceLock(jobKey(sourceType, sourceId), () => this.cleanupSource(sourceType, sourceId, stop))) cleaned += 1;
        }
        const last = rows[rows.length - 1]!;
        afterType = String(last.source_type);
        afterId = String(last.source_id);
        await backgroundYield();
      }
    } catch {
      // 다음에 연 실행이 다시 한다.
    }
    return { sources: cleaned, complete: false };
  }

  /** 원천 하나의 남은 정리(`cleanupLeftovers`) — 원천 잠금 안에서. 무엇을 했으면 true. */
  private async cleanupSource(sourceType: IndexSourceType, sourceId: string, stop: () => boolean): Promise<boolean> {
    const db = this.db();
    const { table, idColumn } = sourceTable(sourceType);
    const stateRow = db.prepare(`SELECT index_state FROM ${table} WHERE project_id = ? AND ${idColumn} = ?`).get(this.projectId, sourceId);
    const state = stateRow ? String(stateRow.index_state) : undefined;
    const pub = db.prepare("SELECT generation FROM chunk_publications WHERE project_id = ? AND source_type = ? AND source_id = ?").get(this.projectId, sourceType, sourceId);
    const published = pub ? Number(pub.generation) : undefined;
    const bind = [this.projectId, sourceType, sourceId] as const;
    const deleteWhere = async (condition: string, params: ReadonlyArray<string | number>): Promise<boolean> => {
      const present = db.prepare(`SELECT 1 AS present FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND ${condition} LIMIT 1`).get(...bind, ...params);
      if (!present) return false;
      await this.inBatches(`DELETE FROM content_chunks WHERE chunk_id IN (SELECT chunk_id FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND ${condition} LIMIT ${PURGE_BATCH_ROWS})`, [...bind, ...params], true, stop);
      return true;
    };
    // 원천 행이 없거나 민감 원천이 됐다 — 청크 · 게시 행 모두(민감 원천은 검색되면 안 된다).
    if (state === undefined || state === "restricted") {
      const removed = await deleteWhere("1 = 1", []);
      if (published !== undefined && !stop()) {
        await withStoreRetry(() => withImmediateTransaction(db, () => db.prepare("DELETE FROM chunk_publications WHERE project_id = ? AND source_type = ? AND source_id = ?").run(...bind), SHORT_BEGIN_WAIT));
        return true;
      }
      return removed;
    }
    if (published === undefined) {
      // 게시된 적이 없는데 색인 중이 아니다 — 죽은 실행이 남긴 미완 세대.
      return state !== "pending" ? deleteWhere("1 = 1", []) : false;
    }
    let did = await deleteWhere("generation < ?", [published]);
    // 색인 대상에서 빠진 원천(skipped)의 미게시 세대. `indexed` 의 미게시 세대는 재색인이 쓰는 중일 수 있어 두고, `pending` 은 이어 쓴다.
    if (state === "skipped") did = (await deleteWhere("generation > ?", [published])) || did;
    const unsettled = db.prepare("SELECT 1 AS present FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND published = 0 LIMIT 1").get(...bind, published);
    if (unsettled && !stop()) {
      const coordinates = sourceType === "artifact"
        ? db.prepare("SELECT branch_id, anchor_message_seq FROM artifacts WHERE project_id = ? AND artifact_id = ?").get(this.projectId, sourceId)
        : undefined;
      const set = coordinates ? "published = 1, branch_id = ?, source_seq = ?" : "published = 1";
      const setParams = coordinates
        ? [typeof coordinates.branch_id === "string" ? coordinates.branch_id : null, coordinates.anchor_message_seq === null || coordinates.anchor_message_seq === undefined ? null : Number(coordinates.anchor_message_seq)]
        : [];
      await this.inBatches(
        `UPDATE content_chunks SET ${set} WHERE chunk_id IN (SELECT chunk_id FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND published = 0 LIMIT ${METADATA_BATCH_ROWS})`,
        [...setParams, ...bind, published],
        true,
        stop,
        METADATA_BATCH_ROWS,
      );
      did = true;
    }
    return did;
  }

  /**
   * 행 지우기(리뷰 M-3) — FTS 두 벌 delete 트리거가 행마다 돌므로 작은 배치마다 트랜잭션 · 양보. `unpublished` = 게시 세대가 아닌 모든 행(미완 ·
   * 퇴역), `retired` = 게시 세대보다 작은 번호의 행(게시가 바꾼 옛 세대).
   */
  private async purgeChunks(source: SourceRow, which: "unpublished" | "retired", background = false, stop?: () => boolean): Promise<void> {
    const pointer = "(SELECT p.generation FROM chunk_publications p WHERE p.project_id = ? AND p.source_type = ? AND p.source_id = ?)";
    const where = which === "unpublished"
      ? `project_id = ? AND source_type = ? AND source_id = ? AND generation IS NOT ${pointer}`
      : `project_id = ? AND source_type = ? AND source_id = ? AND generation < COALESCE(${pointer}, 0)`;
    if (!this.db().prepare(`SELECT 1 AS present FROM content_chunks WHERE ${where} LIMIT 1`).get(...this.bind(source), ...this.bind(source))) return;
    await this.inBatches(`DELETE FROM content_chunks WHERE chunk_id IN (SELECT chunk_id FROM content_chunks WHERE ${where} LIMIT ${PURGE_BATCH_ROWS})`, [...this.bind(source), ...this.bind(source)], background, stop);
  }

  /** 게시 뒤 — 새 세대 행의 `published` 표시와 브랜치 좌표를 작은 배치로 맞춘다(검색의 판정은 이미 `chunk_publications` 로 바뀌었다). */
  private async settlePublication(source: SourceRow, generation: number, background: boolean, stop?: () => boolean): Promise<void> {
    const coordinates = this.currentCoordinates(source);
    const set = coordinates ? "published = 1, branch_id = ?, source_seq = ?" : "published = 1";
    const setParams = coordinates ? [coordinates.branchId, coordinates.sourceSeq] : [];
    const stale = coordinates ? "(published = 0 OR branch_id IS NOT ? OR source_seq IS NOT ?)" : "published = 0";
    const staleParams = coordinates ? [coordinates.branchId, coordinates.sourceSeq] : [];
    await this.inBatches(
      `UPDATE content_chunks SET ${set} WHERE chunk_id IN (SELECT chunk_id FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ? AND ${stale} LIMIT ${METADATA_BATCH_ROWS})`,
      [...setParams, ...this.bind(source), generation, ...staleParams],
      background,
      stop,
      METADATA_BATCH_ROWS,
    );
  }

  /**
   * §6.0 2 — 새 세대 청크를 `published=0` 으로. 좌표는 원천 행에서 복사한다. 리뷰 H-1: 본문 · 제목은 넣기 직전에 비밀 값을 가린다(좌표는
   * 원문 기준이라 그대로), 해시는 가린 본문의 것.
   */
  private insertChunks(source: SourceRow, generation: number, chunks: readonly ChunkRecord[]): void {
    const statement = this.db().prepare(CHUNK_INSERT_SQL);
    for (const params of this.chunkParameters(source, generation, chunks)) statement.run(...params);
  }

  /** Identical row normalization for the synchronous small path and the worker batch. */
  private chunkParameters(source: SourceRow, generation: number, chunks: readonly ChunkRecord[]): Array<Array<string | number | null>> {
    return chunks.map((chunk) => {
      const row = chunkRowOf(source, chunk);
      return [
        this.projectId, source.sourceType, source.sourceId, source.sessionId, source.branchId, source.sourceSeq, generation, source.representation,
        row.heading, row.body, chunk.contentType, chunk.language ?? null, chunk.lineStart, chunk.lineEnd, chunk.byteStart, chunk.byteEnd,
        chunk.ordinal, chunk.continuation ? 1 : 0, row.sha256, chunk.evidence ? 1 : 0, source.createdAt, row.redacted ? 1 : 0,
      ];
    });
  }

  /**
   * §6.0 3 — 게시 · 옛 세대 내리기 · 원천 행 `indexed`. 배치 사이에 원장 sync 가 원천 좌표를 채웠을 수 있으므로 원천 행의 **지금** 좌표를
   * 새 세대에 다시 복사한다(§4). 게시한 행 수가 청크 수와 다르면 `PublishCountMismatch` 를 던져 트랜잭션을 되돌린다(리뷰 M-1).
   * 옛 세대는 지우지 않고 `published=0` 으로 내린다(FTS 트리거가 없다 — 리뷰 M-3). 지우기는 호출자가 배치로.
   */
  private publish(source: SourceRow, generation: number, expectedRows: number, settleInline: boolean): boolean {
    const db = this.db();
    const bind = this.bind(source);
    const count = Number(db.prepare("SELECT COUNT(*) AS n FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ?").get(...bind, generation)?.n ?? 0);
    if (count !== expectedRows) throw new PublishCountMismatch();
    db.prepare(
      "INSERT INTO chunk_publications(project_id, source_type, source_id, generation) VALUES (?, ?, ?, ?) "
      + "ON CONFLICT(project_id, source_type, source_id) DO UPDATE SET generation = excluded.generation",
    ).run(...bind, generation);
    if (settleInline) {
      // 작은 원천(동기 경로) — 표시 · 좌표도 같은 트랜잭션에서(행이 적다).
      const coordinates = this.currentCoordinates(source);
      if (coordinates) {
        db.prepare("UPDATE content_chunks SET published = 1, branch_id = ?, source_seq = ? WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ?")
          .run(coordinates.branchId, coordinates.sourceSeq, ...bind, generation);
      } else {
        db.prepare("UPDATE content_chunks SET published = 1 WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation = ?").run(...bind, generation);
      }
      db.prepare("UPDATE content_chunks SET published = 0 WHERE project_id = ? AND source_type = ? AND source_id = ? AND generation < ? AND published = 1").run(...bind, generation);
    }
    this.writeSourceState(db, source, "indexed");
    return true;
  }

  /** 원천 행의 지금 브랜치 좌표(아티팩트 · 이벤트). 메시지는 처음부터 좌표를 가진다. */
  private currentCoordinates(source: SourceRow): { branchId: string | null; sourceSeq: number | null } | undefined {
    if (source.sourceType !== "artifact") return undefined;
    const row = this.db().prepare("SELECT branch_id, anchor_message_seq FROM artifacts WHERE project_id = ? AND artifact_id = ?").get(this.projectId, source.sourceId);
    if (!row) return undefined;
    return {
      branchId: typeof row.branch_id === "string" ? row.branch_id : null,
      sourceSeq: row.anchor_message_seq === null || row.anchor_message_seq === undefined ? null : Number(row.anchor_message_seq),
    };
  }

  private writeSourceState(db: SqliteHandle, source: SourceRow, state: "indexed" | "skipped"): void {
    const { table, idColumn } = sourceTable(source.sourceType);
    db.prepare(`UPDATE ${table} SET index_state = ?, indexed_at = ? WHERE project_id = ? AND ${idColumn} = ? AND index_state <> 'restricted'`)
      .run(state, this.store.now(), this.projectId, source.sourceId);
  }

  private setSourceState(source: SourceRow, state: "skipped"): void {
    try {
      withImmediateTransaction(this.db(), () => this.writeSourceState(this.db(), source, state), SHORT_BEGIN_WAIT);
    } catch {
      // 표시하지 못하면 pending 으로 남는다.
    }
  }

  /**
   * 파일 기반 원천의 재색인(§7.4 `stalePolicy:'reindex'` · 폴더 재색인) — 지금 파일의 같은 줄 구간으로 새 세대를 만들고 행의 파일 해시 · 수정
   * 시각을 갱신한다. 게시 전까지 이전 세대가 검색된다. 같은 원천의 진행 중 색인은 다음 배치에서 멈추고(리뷰 M-1) 이 재색인이 잠금을 받는다.
   * 실패하면 false(이전 세대 그대로).
   */
  async reindexFileArtifact(artifactId: string, current: { text: string; fileSha256: string; fileMtime: string }): Promise<boolean> {
    const source = this.readSource("artifact", artifactId);
    if (!source || source.sourceKind !== "file" || source.restricted) return false;
    try {
      await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
        this.db().prepare("UPDATE artifacts SET file_sha256 = ?, file_mtime = ?, byte_length = ? WHERE project_id = ? AND artifact_id = ?")
          .run(current.fileSha256, current.fileMtime, Buffer.byteLength(current.text, "utf8"), this.projectId, artifactId);
      }, SHORT_BEGIN_WAIT));
      this.queue.delete(jobKey("artifact", artifactId));
      const outcome = await this.indexNow({ sourceType: "artifact", sourceId: artifactId, text: current.text, firstLine: source.readLineStart ?? 1 }, { singleTransaction: Buffer.byteLength(current.text, "utf8") <= SYNC_INDEX_MAX_BYTES, force: true });
      return outcome.state === "indexed";
    } catch {
      return false;
    }
  }

  // ── 상태 ────────────────────────────────────────────────────────────────

  /** 범위의 원천 상태 수 — doctor · `context_status` · 검색 영수증. role=tool · system 원장 행은 세지 않는다(§8.1). */
  counts(sessionId?: string): { chunks: number; pending: number; restricted: number; skipped: number; queued: number } {
    return { ...indexCountsOf(this.db(), this.projectId, sessionId, this.config.messages), queued: this.queue.size };
  }

  /** 시험 · 진단 — 백그라운드 예약을 멈춘다. */
  stop(): void {
    if (this.backgroundTimer) clearTimeout(this.backgroundTimer);
    this.backgroundTimer = undefined;
  }
}

/**
 * 색인 상태 수(읽기만) — 색인기의 `counts` 와 읽기 전용 연결(MCP 사이드카, Plan 173 §2.4 — 색인기가 없다)이 같은 계산을 쓴다.
 * `messagesIndexed` 가 거짓이면(설정이 메시지 색인을 끔) 메시지의 pending 은 세지 않는다.
 */
export function indexCountsOf(db: SqliteHandle, projectId: string, sessionId: string | undefined, messagesIndexed = true): { chunks: number; pending: number; restricted: number; skipped: number } {
  {
    const sessionFilter = sessionId ? " AND (session_id = ? OR session_id IS NULL)" : "";
    const params = sessionId ? [projectId, sessionId] : [projectId];
    const artifactStates = db.prepare(`SELECT index_state AS s, COUNT(*) AS n FROM artifacts WHERE project_id = ?${sessionFilter} GROUP BY index_state`).all(...params);
    const messageFilter = sessionId ? " AND session_id = ?" : "";
    const messageStates = db.prepare(`SELECT index_state AS s, COUNT(*) AS n FROM messages WHERE project_id = ?${messageFilter} AND role IN ('user','assistant') GROUP BY index_state`).all(...params);
    const tally = { pending: 0, restricted: 0, skipped: 0 };
    for (const row of [...artifactStates, ...messageStates]) {
      const state = String(row.s);
      if (state === "pending" || state === "restricted" || state === "skipped") tally[state] += Number(row.n) || 0;
    }
    if (!messagesIndexed) tally.pending -= messageStates.filter((row) => String(row.s) === "pending").reduce((sum, row) => sum + (Number(row.n) || 0), 0);
    // Plan 171: 세션 이벤트 — pending · restricted 만 센다(P3 의 `skipped` 는 설계상 색인 대상이 아니라 "생략" 으로 세지 않는다).
    const eventFilter = sessionId ? " AND session_id = ?" : "";
    for (const row of db.prepare(`SELECT index_state AS s, COUNT(*) AS n FROM session_events WHERE project_id = ?${eventFilter} AND index_state IN ('pending','restricted') GROUP BY index_state`).all(...params)) {
      const state = String(row.s);
      if (state === "pending" || state === "restricted") tally[state] += Number(row.n) || 0;
    }
    const chunkFilter = sessionId ? " AND (session_id = ? OR session_id IS NULL)" : "";
    const chunks = Number(db.prepare(`SELECT COUNT(*) AS n FROM content_chunks AS c WHERE c.project_id = ? AND ${PUBLISHED_CHUNK_CONDITION}${chunkFilter.replace(/session_id/g, "c.session_id")}`).get(...params)?.n ?? 0);
    return { chunks, ...tally, pending: Math.max(0, tally.pending) };
  }
}

/** 백그라운드 배치 사이의 양보 — `unref` 타이머(프로세스를 붙잡지 않는다). */
function backgroundYield(): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, 0);
    timer.unref?.();
  });
}

/**
 * 청크 행으로 넣을 본문 · 제목 · 해시 · 가림 표시(리뷰 H-1 · 재검토 N-1). 본문 · 제목은 넣기 직전에 한 번 더 가리고(파일 원천은 이미 가린 표현이라
 * 그대로다), 해시는 넣는 본문의 것. 넣기와 이어 쓰기 확인(재검토 L-e)이 같은 값을 본다.
 */
function chunkRowOf(source: SourceRow, chunk: ChunkRecord): { body: string; heading: string; sha256: string; redacted: boolean } {
  const body = redactSecretValues(chunk.body);
  const heading = redactSecretValues(chunk.heading);
  return { body, heading, sha256: body !== chunk.body ? sha256(body) : chunk.sha256, redacted: source.contentRedacted === true || body !== chunk.body || heading !== chunk.heading };
}

/** 게이트 증거 줄을 담은 청크에 표시(§4 `evidence`). 증거가 없으면 그대로. */
function markEvidence(chunks: ChunkRecord[], evidence: readonly string[] | undefined): void {
  if (!evidence || evidence.length === 0) return;
  const needles = evidence.map((line) => line.trim()).filter((line) => line.length >= 6).slice(0, 80);
  if (needles.length === 0) return;
  for (const chunk of chunks) {
    if (needles.some((needle) => chunk.body.includes(needle))) chunk.evidence = true;
  }
}

/** 글의 줄 [from, to](1부터, 끝 포함) — 줄 끝 문자 그대로. */
export function sliceLines(text: string, from: number, to: number): string {
  const lines = lineTable(text);
  const a = Math.max(1, Math.floor(from));
  const b = Math.min(lines.length, Math.floor(to));
  if (a > b || lines.length === 0) return "";
  return text.slice(lines[a - 1]!.start, lines[b - 1]!.next);
}

/**
 * 파일 원천의 저장 표현(Plan 170 재검토 N-1 · N-2) — 비밀 값을 가린 UTF-8. 청크 좌표(바이트 · 줄)는 이 표현의 것이고, 복원도 같은 함수로 같은
 * 표현을 만든 뒤 자른다. 줄 수는 원문과 같다(가린 여러 줄은 빈 줄로 남는다) — 줄 번호는 파일 줄 번호 그대로다.
 */
export const FILE_SOURCE_REPRESENTATION = "redacted-utf8";
/** 이 크기까지의 파일은 파일 전체 문맥으로 가린 뒤 읽은 구간을 자른다(구간 경계 · 구간 밖에서 시작한 키) — 넘으면 구간만 가린다. */
export const FILE_WHOLE_REDACTION_MAX_BYTES = 4 * 1024 * 1024;
const PEM_BLOCK = /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----/g;
const PEM_BEGIN = /-----BEGIN [A-Z ]*PRIVATE KEY-----/;
const PEM_END = /-----END [A-Z ]*PRIVATE KEY-----/g;
const LINE_BREAKS = /\r\n|\n|\r/g;

function lineBreakCount(text: string): number {
  let count = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code === 10 || (code === 13 && text.charCodeAt(i + 1) !== 10)) count += 1;
  }
  return count;
}

/** 가린 구간을 `[REDACTED]` 하나와 원래의 줄 끝 문자들로 — 줄 수가 그대로다. */
function blankKeepingLines(segment: string): string {
  return REDACTED + (segment.match(LINE_BREAKS) ?? []).join("");
}

/**
 * 파일 글의 비밀 값을 가린다(줄 수 보존 · 결정적). PEM 개인키 블록은 줄 끝을 남기고 지운다. `partial` 이면(파일의 한 구간일 때) 짝 없는 표식도
 * 가린다 — END 만 있으면 처음부터 그 END 까지(구간이 키 중간에서 시작), BEGIN 만 있으면 그 BEGIN 부터 끝까지(키 중간에서 끝남). 나머지 규칙은
 * `redactSecretValuesYielding` — 그 결과가 줄 수를 바꾸면(이름 규칙이 줄을 넘었다) 줄마다 가린다. `keyBodyMinLines` 는 키 본문 덩어리 규칙의
 * 최소 줄 수를 낮춘다(검증할 파일 문맥이 없는 부분 읽기 전용 — 아래 `textOf` 참고).
 */
export async function redactFileText(text: string, options: { partial?: boolean; keyBodyMinLines?: number } = {}): Promise<string> {
  let out = text.replace(PEM_BLOCK, blankKeepingLines);
  if (options.partial) {
    let lastEnd: RegExpExecArray | null = null;
    PEM_END.lastIndex = 0;
    for (let match = PEM_END.exec(out); match; match = PEM_END.exec(out)) lastEnd = match;
    if (lastEnd) {
      const stop = lastEnd.index + lastEnd[0].length;
      out = blankKeepingLines(out.slice(0, stop)) + out.slice(stop);
    }
    const begin = PEM_BEGIN.exec(out);
    if (begin) out = out.slice(0, begin.index) + blankKeepingLines(out.slice(begin.index));
  }
  if (options.keyBodyMinLines !== undefined) out = redactUnverifiedKeyLines(redactKeyBodyRuns(out, options.keyBodyMinLines));
  const redacted = await redactSecretValuesYielding(out);
  if (lineBreakCount(redacted) === lineBreakCount(out)) return redacted;
  const parts = out.split(/(\r\n|\n|\r)/);
  for (let i = 0; i < parts.length; i += 2) {
    parts[i] = redactSecretValues(parts[i]!);
    if (i % 4_096 === 0) await yieldTurn();
  }
  return parts.join("");
}

/**
 * 파일(검증된 바이트의 글)에서 읽은 구간의 저장 표현 — 색인과 복원이 같은 입력으로 같은 글을 만든다. 파일이 `FILE_WHOLE_REDACTION_MAX_BYTES`
 * 이하면 파일 전체를 가린 뒤 구간을 자르고(구간 경계에 걸친 키도 가린다), 넘으면 구간만 가린다(짝 없는 표식 포함).
 */
export async function fileSourceText(decoded: string, byteLength: number, readLineStart?: number, readLineEnd?: number): Promise<string> {
  const range = (text: string): string => (readLineStart !== undefined ? sliceLines(text, readLineStart, readLineEnd ?? readLineStart) : text);
  if (byteLength <= FILE_WHOLE_REDACTION_MAX_BYTES) return range(await redactFileText(decoded));
  if (readLineStart === undefined) return redactFileText(decoded);
  // 재검토 1(Plan 170 §16.7.1 후속): 큰 파일의 부분 읽기는 구간 **앞뒤 문맥**(각 `PARTIAL_CONTEXT_LINES` 줄)까지 가린 뒤 구간을 자른다 — 구간이
  // 키 본문 한가운데면 문맥의 BEGIN/END 로 짝을 찾는다. 문맥에도 표식이 없으면 키 본문 덩어리 규칙(`redactKeyBodyRuns`, 저장본 규칙
  // secret-values/2)이 그물이다. 줄 수가 보존되므로 문맥 안의 같은 줄 번호로 자른다.
  const end = readLineEnd ?? readLineStart;
  const contextStart = Math.max(1, readLineStart - PARTIAL_CONTEXT_LINES);
  const context = sliceLines(decoded, contextStart, end + PARTIAL_CONTEXT_LINES);
  const redacted = await redactFileText(context, { partial: true });
  return sliceLines(redacted, readLineStart - contextStart + 1, end - contextStart + 1);
}

/** 큰 파일 부분 읽기의 가림 문맥(앞뒤 각각, 줄) — 4096비트 RSA PEM 본문은 약 50줄이다. */
const PARTIAL_CONTEXT_LINES = 256;

/** 작업공간 상대 경로 → 절대 경로(realpath 가 작업공간 안일 때만). 밖이면 `undefined`. */
export async function resolveInsideWorkspace(workspaceRoot: string, relative: string): Promise<string | undefined> {
  if (!relative || path.isAbsolute(relative) || /(^|[\\/])\.\.([\\/]|$)/.test(relative)) return undefined;
  try {
    const rootReal = await realpath(workspaceRoot);
    const target = path.resolve(rootReal, relative);
    const real = await realpath(target);
    const rel = path.relative(rootReal, real);
    if (rel === "" || rel.startsWith("..") || path.isAbsolute(rel)) return undefined;
    return real;
  } catch {
    return undefined;
  }
}

/**
 * 원장 sync 의 ② 배치 트랜잭션 안에서(Plan 169 `fillArtifactBranchCoordinates` 바로 뒤) — 이 세션의 아티팩트 원천 청크 중 브랜치 좌표가
 * 비어 있고 원천 아티팩트 행에는 채워진 것을 그 값으로(§4, 3차 수정). 모든 세대(미완 포함)가 대상이다. FTS 는 건드리지 않는다(트리거는
 * `heading` · `body` 갱신에만). 멱등.
 *
 * 리뷰 M-5: `artifactIds` 를 주면(원장 sync 가 이번 배치에서 좌표를 채운 아티팩트) 그 원천만 상수 좌표로 갱신한다 — 예전에는 세션의 NULL
 * 좌표 청크 전부를 상관 부분질의로 훑어 5,010 청크에 266 ms 쓰기 잠금이었다. 빈 목록이면 아무것도 하지 않는다. 없으면 예전 전체 갱신.
 */
export function updateChunkBranchCoordinates(db: SqliteHandle, projectId: string, sessionId: string, artifactIds?: readonly string[]): number {
  if (artifactIds) {
    if (artifactIds.length === 0) return 0;
    const read = db.prepare("SELECT branch_id, anchor_message_seq FROM artifacts WHERE project_id = ? AND artifact_id = ? AND branch_id IS NOT NULL");
    const write = db.prepare("UPDATE content_chunks SET branch_id = ?, source_seq = ? WHERE project_id = ? AND source_type = 'artifact' AND source_id = ? AND session_id = ? AND branch_id IS NULL");
    let changed = 0;
    for (const artifactId of new Set(artifactIds)) {
      const row = read.get(projectId, artifactId);
      if (!row) continue;
      changed += Number(write.run(String(row.branch_id), row.anchor_message_seq === null || row.anchor_message_seq === undefined ? null : Number(row.anchor_message_seq), projectId, artifactId, sessionId).changes) || 0;
    }
    return changed;
  }
  const result = db.prepare(
    "UPDATE content_chunks SET "
    + "branch_id = (SELECT a.branch_id FROM artifacts a WHERE a.project_id = content_chunks.project_id AND a.artifact_id = content_chunks.source_id), "
    + "source_seq = (SELECT a.anchor_message_seq FROM artifacts a WHERE a.project_id = content_chunks.project_id AND a.artifact_id = content_chunks.source_id) "
    + "WHERE project_id = ? AND session_id = ? AND source_type = 'artifact' AND branch_id IS NULL "
    + "AND EXISTS (SELECT 1 FROM artifacts a WHERE a.project_id = content_chunks.project_id AND a.artifact_id = content_chunks.source_id AND a.branch_id IS NOT NULL)",
  ).run(projectId, sessionId);
  return Number(result.changes) || 0;
}

/** 시험 전용 — 청크 해시(본문 UTF-8 SHA-256). */
export function chunkSha256(body: string): string {
  return sha256(body);
}

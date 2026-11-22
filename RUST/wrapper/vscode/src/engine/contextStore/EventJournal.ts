/**
 * 세션 이벤트 저널(저장 · 읽기 · 체크포인트 · 소비 · 클라이언트 run) — Plan 171 §5 · §6.3 · §6.4 · §7.
 *
 * 작업공간(프로젝트 범위)당 하나다 — `ContextStore.journalFor(scope)` 로만 얻는다(저장소 핸들과 수명이 같다). run 마다의 사건 → 이벤트 변환은
 * `EventJournalRecorder`(RunJournal)가 하고, 여기는 버퍼 · 배치 기록 · 읽기만 한다.
 *
 * - **버퍼(§7)**: `enqueue` 는 동기다 — 가드(§4.5)를 지나지 못하면 저장하지 않고 `event_invalid` 만 센다. 저장본 data 는 문자열 잎마다
 *   `redactSecretValues`(경로 축약 없는 비밀 규칙, Plan 168 §8.1.1 — `redactSecrets` 를 쓰면 경로가 줄어 서명이 깨진다). 50개마다 · 1초마다
 *   (`unref` 타이머) · run 경계(호출자가 `flush`)에 트랜잭션 하나로 기록한다. 버퍼 상한 1,000 — 넘으면 P3 부터 버리고, P1 · P2 를 잃으면
 *   `lostEvents` 를 세어 스냅샷이 완전하다고 말하지 않게 한다(§6.4-6).
 * - **seq(§7, 정본)**: 기록 트랜잭션 안에서만 `COALESCE(MAX(seq), <그 브랜치의 fork_after_event_seq>, 0) + 1`.
 * - **dedupe(§4.2 · §4.6)**: `sha256(projectId + sessionId + branchId + occurrenceId + eventType + payloadHash)` — `UNIQUE(project_id,
 *   session_id, dedupe_key)` 와 `ON CONFLICT DO NOTHING`. 같은 occurrence 의 재전달은 1건, 다른 메시지 · 다른 run · 다른 브랜치는 별개.
 * - **세션 · 브랜치 행 보장(§7, 3차 수정)**: 기록 트랜잭션 첫머리에서 `INSERT … ON CONFLICT DO NOTHING`. 브랜치는 `sessions.head_branch`
 *   (원장 sync 가 마지막으로 정한 head, 행이 없으면 `b0`).
 * - **부모 이벤트 컷오프(§5 `fork_after_event_seq`)**: 그 브랜치에 첫 이벤트를 쓰기 전 · 처음 읽을 때 계산해 기록한다(원장은 저널을 모르므로
 *   지연 계산 경로만 쓴다 — 구현 기록). 분기 run 의 접두부 사용자 사실(P1 user 이벤트)은 자식에 새 seq 로 복사(`data.inheritedFrom`).
 * - **기록 실패(§7)**: 저장소 오류면 버퍼를 보존하고 다음 배치에 다시(배치당 최대 3회), 그래도 실패면 버리고 `event_persist_failed` 를 세고
 *   `degraded` 를 세운다. 실패한 저장소에 실패를 기록하지 않는다(AGENTS.md §8.3.6). run 은 멈추지 않는다.
 * - **체크포인트(§6.3)**: flush 뒤 한 트랜잭션에서 계보 이벤트 → reducer → 상태 해시(`content_sha256`, 커서 제외) · 렌더 글 해시 · 바이트. run-end ·
 *   session-end 는 직전과 상태가 같으면 만들지 않는다. `checkpoint_created`(P3)는 커서 다음 seq 로 남아 다음 체크포인트의 상태를 바꾸지 않는다.
 * - **소비(§6.4-4)**: 넣으면 `offered`, provider 가 첫 응답 사건을 돌려준 뒤 `sent`(그때 같은 세션 · 클라이언트의 다른 `offered` 를 지운다).
 *   1회 판정은 `(세션, 클라이언트, 체크포인트)` 에 `sent` 가 있는가 — digest 와 무관.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 진단은 `diagnostics()`(수 · 사유 코드)로 조회되고 run 기록기가 상태 사건 1회로 알린다. 원문 data ·
 * 경로 · 원문 오류를 진단에 싣지 않는다. 실패는 무해하다(저장소를 쓸 수 없으면 기록하지 않고 대화는 계속된다).
 */
import { createHash } from "node:crypto";
import { redactSecretValues } from "../runtime/LogRedaction.js";
import { stableStringify } from "../runtime/StableStringify.js";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { priorityOf, validateEventShape, type EventActor, type SessionEvent, type SessionEventType } from "./eventSchemas.js";
import { renderResumeSnapshot, type ResumeRenderResult } from "./ResumeSnapshotText.js";
import { checkResumePlan, type ResumePlanCheck } from "./ResumePlanCheck.js";
import { applySessionEvent, parseSessionState, reduceSessionEvents, stateContentJson, canonicalStateJson, type SessionState } from "./SessionStateReducer.js";
import { createSortableId, isSortableId } from "./SortableId.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, withStoreRetry, type SqliteHandle } from "./SqliteDriver.js";
import { ContextStoreError } from "./types.js";

/** 버퍼 상한(§7). */
export const JOURNAL_BUFFER_MAX = 1_000;
/** 이만큼 쌓이면 바로 기록한다(§7). */
export const JOURNAL_FLUSH_EVERY = 50;
/** 이만큼 지나면 기록한다(§7, `unref`). */
export const JOURNAL_FLUSH_INTERVAL_MS = 1_000;
/** 한 배치의 재시도 상한(§7). */
export const JOURNAL_BATCH_ATTEMPTS = 3;
/** 보존 상한(리뷰 L-7): 브랜치당 남기는 체크포인트 수 · 프로젝트당 남기는 클라이언트 run 행 수. */
export const CHECKPOINTS_KEPT = 50;
export const CLIENT_RUNS_KEPT = 200;
/**
 * 보존 상한(갭 보고서 3.5 — Plan 171 의 남은 항목): 브랜치당 이벤트 행 수. 넘으면 체크포인트 때 **P3**(생명주기 · 감사 — 상태의 근거인 P1 · P2 가
 * 아니다)의 가장 오래된 것부터 지운다(한 번에 `SESSION_EVENTS_PRUNE_BATCH` 까지, 범위는 `pruneEvents`). 유효한 체크포인트가 없으면 지우지 않는다
 * (이벤트가 유일한 상태 원천이다). P3 는 색인하지 않으므로(`index_state='skipped'`) 청크 정리가 없다.
 */
export const SESSION_EVENTS_KEPT = 20_000;
export const SESSION_EVENTS_PRUNE_BATCH = 5_000;
/** 재개 사건 3(§6.3): 이 세션의 마지막 기록자가 다른 클라이언트이고 그 뒤 이만큼 지났다. */
export const RESUME_OTHER_CLIENT_GAP_MS = 30 * 60 * 1000;
/** 한 번에 읽는 계보 이벤트 상한(10만 — V-08 의 1만을 넉넉히 넘는다). 넘으면 **오래된 쪽**을 버리고 그 수를 센다(`truncatedEvents` — 리뷰 M-3). */
const LINEAGE_READ_MAX = 100_000;
const MAX_ANCESTOR_DEPTH = 32;
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;
const CLIENT_INSTANCE_PATTERN = /^[a-z0-9]+:[A-Za-z0-9_-]{1,64}$/;

export type CheckpointTrigger = "pre-compact" | "run-end" | "session-end" | "manual" | "resume";

/** 기록할 이벤트(버퍼 입력). `occurrenceId` 는 메시지 ID · UI 동작 ID · run+도구 occurrence(§4.6). */
export interface EventCandidate {
  sessionId: string;
  eventType: SessionEventType;
  actor: EventActor;
  data: Record<string, unknown>;
  sourceMessageIds?: string[];
  sourceArtifactIds?: string[];
  runId?: string;
  toolCallId?: string;
  occurrenceId: string;
  restricted?: boolean;
}

interface Buffered extends EventCandidate {
  id: string;
  createdAt: string;
  attempts: number;
}

export interface JournalDiagnostics {
  /** 가드를 지나지 못해 저장하지 않은 수(`event_invalid`). */
  invalid: number;
  /** 버퍼 상한으로 버린 P3. */
  droppedP3: number;
  /** 잃은 P1 · P2(버퍼 상한 · 기록 실패). 0 이 아니면 스냅샷이 "불완전" 을 말한다. */
  lostEvents: number;
  /** 재시도 끝에 버린 이벤트 수(`event_persist_failed`). */
  persistFailed: number;
  degraded: boolean;
  /** 마지막 저장소 오류 코드(원문 아님). */
  lastErrorCode?: string;
  buffered: number;
}

/** 렌더 메타(§5 `model_id` · `context_window` · `budget_bytes`)와 도구 가시성. */
export interface SnapshotRenderMeta {
  currentPlanId?: string;
  planCheck?: ResumePlanCheck;
  budgetBytes: number;
  searchVisible: boolean;
  restoreVisible: boolean;
  modelId?: string;
  contextWindow?: number;
}

export interface CheckpointRecord {
  checkpointId: string;
  sessionId: string;
  branchId: string;
  cursor: number;
  trigger: CheckpointTrigger;
  contentSha256: string;
  state: SessionState;
  createdAt: string;
}

export interface PreparedSnapshot {
  checkpointId: string;
  text: string;
  digest: string;
  bytes: number;
  overBudgetBytes: number;
  counts: ResumeRenderResult["counts"];
  /** 어떻게 골랐나 — pre-compact · manual 의 대기(offered) 또는 재개 사건. */
  reason: "pending" | "explicit" | "other-session" | "other-client";
}

function sha256(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

/** data 의 문자열 잎마다 비밀 값을 가린다(키는 고정 이름이라 그대로). 깊이 상한 8. */
export function redactEventData(value: unknown, depth = 0): unknown {
  if (typeof value === "string") return redactSecretValues(value);
  if (depth > 8 || !value || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map((item) => redactEventData(item, depth + 1));
  const out: Record<string, unknown> = {};
  for (const [key, item] of Object.entries(value as Record<string, unknown>)) out[key] = redactEventData(item, depth + 1);
  return out;
}

/** `--client-instance` 값 검증(§6.3 — 외부 입력). 어긋나면 `undefined`. */
export function validClientInstanceId(value: unknown): string | undefined {
  return typeof value === "string" && CLIENT_INSTANCE_PATTERN.test(value) ? value : undefined;
}

function parseJsonArray(text: unknown): string[] {
  if (typeof text !== "string") return [];
  try {
    const value = JSON.parse(text) as unknown;
    return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
  } catch {
    return [];
  }
}

export class EventJournal {
  private buffer: Buffered[] = [];
  private flushing: Promise<boolean> | undefined;
  private timer: NodeJS.Timeout | undefined;
  private readonly stats = { invalid: 0, droppedP3: 0, lostEvents: 0, persistFailed: 0, degraded: false, lastErrorCode: undefined as string | undefined };
  /** 세션별 잃은 P1 · P2 수와 저하(리뷰 L-3). */
  private readonly sessionLoss = new Map<string, { lost: number; degraded: boolean }>();
  /** 계보 상한으로 읽지 않은 오래된 이벤트 수 — 세션별(리뷰 M-3). */
  private readonly truncatedLineage = new Map<string, number>();
  /** 세션별 상태 캐시(기록기의 blocker 해소 판정용) — head 브랜치가 바뀌면 다시 계산한다. */
  private readonly live = new Map<string, { branchId: string; state: SessionState }>();
  /** 이 프로세스에서 기록 직후 알림을 받을 색인 콜백(`ContextStore` 가 단다). */
  onRecorded?: (eventIds: string[]) => void;

  constructor(private readonly store: ContextStore, readonly scope: ProjectScope) {}

  private get projectId(): string {
    return this.scope.projectId;
  }

  private db(): SqliteHandle {
    return this.store.handle();
  }

  /**
   * 진단. `sessionId` 를 주면 잃은 수 · 저하는 **그 세션** 것이다(리뷰 L-3 — 한 세션의 손실이 다른 세션의 스냅샷을 "불완전" 으로 만들지 않게).
   * 나머지 수(invalid · persistFailed · buffered)는 저장소 범위 전체다.
   */
  diagnostics(sessionId?: string): JournalDiagnostics {
    const scoped = sessionId === undefined ? undefined : this.sessionLoss.get(sessionId) ?? { lost: 0, degraded: false };
    return {
      ...this.stats,
      ...(scoped ? { lostEvents: scoped.lost, degraded: scoped.degraded } : {}),
      buffered: this.buffer.length,
      ...(this.stats.lastErrorCode ? { lastErrorCode: this.stats.lastErrorCode } : {}),
    };
  }

  /** 세션 범위의 손실 기록(리뷰 L-3). 버린 이벤트의 상태 캐시는 다시 계산하게 지운다(리뷰 L-5 — 확정되지 않은 반영을 되돌린다). */
  private noteLoss(entries: readonly Buffered[], degraded: boolean): void {
    for (const entry of entries) {
      const current = this.sessionLoss.get(entry.sessionId) ?? { lost: 0, degraded: false };
      if (priorityOf(entry.eventType) <= 2) current.lost += 1;
      if (degraded) current.degraded = true;
      this.sessionLoss.set(entry.sessionId, current);
      this.live.delete(entry.sessionId);
    }
  }

  /** CLI 기본 클라이언트 식별자 `cli:<store_id>`(§6.3). */
  defaultClientInstanceId(): string {
    try {
      const row = this.db().prepare("SELECT value FROM store_meta WHERE key = 'store_id'").get();
      const id = typeof row?.value === "string" ? row.value.replace(/[^A-Za-z0-9_-]/g, "").slice(0, 64) : "";
      return id ? `cli:${id}` : "cli:unknown";
    } catch {
      return "cli:unknown";
    }
  }

  // ── 버퍼 ────────────────────────────────────────────────────────────────

  /**
   * 버퍼에 넣는다(동기 · 던지지 않는다). 가드를 지나지 못하면 `false`(저장하지 않음 — `event_invalid`). 상태 캐시에도 바로 반영한다.
   */
  enqueue(candidate: EventCandidate): boolean {
    try {
      const data = redactEventData(candidate.data) as Record<string, unknown>;
      const sourceMessageIds = candidate.sourceMessageIds ?? [];
      const sourceArtifactIds = candidate.sourceArtifactIds ?? [];
      const invalid = validateEventShape({ eventType: candidate.eventType, actor: candidate.actor, data, sourceMessageIds, sourceArtifactIds, sessionId: candidate.sessionId });
      if (invalid || typeof candidate.occurrenceId !== "string" || candidate.occurrenceId.length === 0 || candidate.occurrenceId.length > 512) {
        this.stats.invalid += 1;
        return false;
      }
      const entry: Buffered = { ...candidate, data, sourceMessageIds, sourceArtifactIds, id: createSortableId("evt"), createdAt: this.store.now(), attempts: 0 };
      if (this.buffer.length >= JOURNAL_BUFFER_MAX) this.makeRoom(entry);
      if (this.buffer.length >= JOURNAL_BUFFER_MAX) return false;
      this.buffer.push(entry);
      const cached = this.live.get(candidate.sessionId);
      if (cached) applySessionEvent(cached.state, this.asEvent(entry, cached.branchId, 0));
      if (this.buffer.length >= JOURNAL_FLUSH_EVERY) this.scheduleFlush(0);
      else this.scheduleFlush(JOURNAL_FLUSH_INTERVAL_MS);
      return true;
    } catch {
      this.stats.invalid += 1;
      return false;
    }
  }

  /** 버퍼 상한 — P3 부터 버리고, 없으면 가장 오래된 P2 · P1 을 버리고 잃은 수를 센다(§7 · §6.4-6). */
  private makeRoom(incoming: Buffered): void {
    const p3 = this.buffer.findIndex((entry) => priorityOf(entry.eventType) === 3);
    if (p3 >= 0) {
      const [dropped] = this.buffer.splice(p3, 1);
      this.stats.droppedP3 += 1;
      if (dropped) this.live.delete(dropped.sessionId);
      return;
    }
    if (priorityOf(incoming.eventType) === 3) {
      this.stats.droppedP3 += 1;
      // 들어오는 P3 를 버린다 — 버퍼는 그대로(호출자가 넣지 않는다).
      this.buffer.length = Math.min(this.buffer.length, JOURNAL_BUFFER_MAX);
      return;
    }
    const p2 = this.buffer.findIndex((entry) => priorityOf(entry.eventType) === 2);
    const dropped = this.buffer.splice(p2 >= 0 ? p2 : 0, 1);
    this.stats.lostEvents += 1;
    this.noteLoss(dropped, false);
  }

  /** 기록했거나 버린 배치 항목을 버퍼에서 뺀다 — 위치가 아니라 ID 로(리뷰 L-2: 기록하는 동안 `makeRoom` 이 앞쪽을 지웠을 수 있다). */
  private removeFromBuffer(batch: readonly Buffered[]): void {
    const ids = new Set(batch.map((entry) => entry.id));
    this.buffer = this.buffer.filter((entry) => !ids.has(entry.id));
  }

  private scheduleFlush(delayMs: number): void {
    if (this.timer && delayMs > 0) return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.flush().catch(() => undefined);
    }, delayMs);
    this.timer.unref?.();
  }

  /** 버퍼를 트랜잭션 하나로 기록한다. 동시에 두 번 돌지 않는다. 모두 기록했으면 true. */
  async flush(): Promise<boolean> {
    if (this.flushing) await this.flushing.catch(() => false);
    if (this.buffer.length === 0) return true;
    const run = this.flushNow();
    this.flushing = run;
    try {
      return await run;
    } finally {
      if (this.flushing === run) this.flushing = undefined;
    }
  }

  private async flushNow(): Promise<boolean> {
    const batch = this.buffer.slice(0, JOURNAL_BUFFER_MAX);
    if (batch.length === 0) return true;
    try {
      const recorded = await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
        const ids: string[] = [];
        for (const entry of batch) {
          const inserted = this.insertNow(entry);
          if (inserted?.pending) ids.push(inserted.id);
        }
        return ids;
      }, SHORT_BEGIN_WAIT));
      this.removeFromBuffer(batch);
      this.store.noteWrites(batch.length + 1);
      if (recorded.length > 0) this.onRecorded?.(recorded);
      return true;
    } catch (error) {
      const code = error instanceof ContextStoreError ? error.detailCode ?? error.code : "UNKNOWN";
      this.stats.lastErrorCode = code;
      if (error instanceof ContextStoreError) this.store.noteFailure(error);
      for (const entry of batch) entry.attempts += 1;
      if (batch.some((entry) => entry.attempts >= JOURNAL_BATCH_ATTEMPTS)) {
        // 재시도 상한 — 버리고 알린다(무한 재시도 금지). P1 · P2 는 잃은 수로도 센다.
        this.removeFromBuffer(batch);
        this.stats.persistFailed += batch.length;
        this.stats.lostEvents += batch.filter((entry) => priorityOf(entry.eventType) <= 2).length;
        this.stats.degraded = true;
        this.noteLoss(batch, true);
      } else {
        this.scheduleFlush(JOURNAL_FLUSH_INTERVAL_MS);
      }
      return false;
    }
  }

  /**
   * 다른 모듈이 **자기 트랜잭션 안에서** 이벤트를 남길 때(Plan 172 단계 C 등, §7) — 호출자는 먼저 `flush()` 하고 `BEGIN IMMEDIATE` 안에서
   * 부른다. 가드 · seq · dedupe 를 여기서만 정한다(직접 INSERT 금지). 기록한 이벤트 ID, 중복이면 `undefined`.
   */
  appendInTransaction(candidate: EventCandidate): string | undefined {
    const data = redactEventData(candidate.data) as Record<string, unknown>;
    const sourceMessageIds = candidate.sourceMessageIds ?? [];
    const sourceArtifactIds = candidate.sourceArtifactIds ?? [];
    if (validateEventShape({ eventType: candidate.eventType, actor: candidate.actor, data, sourceMessageIds, sourceArtifactIds, sessionId: candidate.sessionId })) {
      this.stats.invalid += 1;
      return undefined;
    }
    const inserted = this.insertNow({ ...candidate, data, sourceMessageIds, sourceArtifactIds, id: createSortableId("evt"), createdAt: this.store.now(), attempts: 0 });
    if (inserted?.pending) this.onRecorded?.([inserted.id]);
    return inserted?.id;
  }

  /** 열린 트랜잭션 안에서 이벤트 하나 — 행 보장 · 컷오프 · seq · dedupe. 넣었으면 ID 와 색인 대기 여부. */
  private insertNow(entry: Buffered): { id: string; pending: boolean } | undefined {
    const db = this.db();
    const branchId = this.ensureSessionRows(entry.sessionId);
    this.ensureForkCutoff(entry.sessionId, branchId);
    const seq = this.nextSeq(entry.sessionId, branchId);
    const payloadHash = sha256(stableStringify(entry.data));
    const dedupeKey = sha256(`${this.projectId}\u0000${entry.sessionId}\u0000${branchId}\u0000${entry.occurrenceId}\u0000${entry.eventType}\u0000${payloadHash}`);
    const priority = priorityOf(entry.eventType);
    const indexState = entry.restricted ? "restricted" : priority <= 2 ? "pending" : "skipped";
    const result = db.prepare(
      "INSERT INTO session_events(project_id, event_id, session_id, branch_id, seq, event_type, priority, actor, data_json, source_messages, source_artifacts, "
      + "run_id, tool_call_id, dedupe_key, index_state, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
    ).run(
      this.projectId, entry.id, entry.sessionId, branchId, seq, entry.eventType, priority, entry.actor, JSON.stringify(entry.data),
      JSON.stringify(entry.sourceMessageIds ?? []), JSON.stringify(entry.sourceArtifactIds ?? []), entry.runId ?? null, entry.toolCallId ?? null,
      dedupeKey, indexState, entry.createdAt,
    );
    if (Number(result.changes) !== 1) return undefined;
    return { id: entry.id, pending: indexState === "pending" };
  }

  /** 세션 · 브랜치 행 보장(§7, 3차 수정) — 지금 head 브랜치를 돌려준다. */
  private ensureSessionRows(sessionId: string): string {
    const db = this.db();
    const now = this.store.now();
    db.prepare("INSERT INTO sessions(project_id, session_id, created_at, updated_at) VALUES (?, ?, ?, ?) ON CONFLICT(project_id, session_id) DO NOTHING")
      .run(this.projectId, sessionId, now, now);
    const head = String(db.prepare("SELECT head_branch FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId)?.head_branch ?? "b0");
    if (head === "b0") {
      db.prepare("INSERT INTO branches(project_id, session_id, branch_id, parent_branch_id, fork_after_seq, reason, created_at) VALUES (?, ?, 'b0', NULL, NULL, 'root', ?) ON CONFLICT DO NOTHING")
        .run(this.projectId, sessionId, now);
    }
    return head;
  }

  private nextSeq(sessionId: string, branchId: string): number {
    const row = this.db().prepare(
      "SELECT COALESCE((SELECT MAX(seq) FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ?), "
      + "(SELECT fork_after_event_seq FROM branches WHERE project_id = ? AND session_id = ? AND branch_id = ?), 0) + 1 AS next",
    ).get(this.projectId, sessionId, branchId, this.projectId, sessionId, branchId);
    return Number(row?.next) || 1;
  }

  // ── 브랜치 컷오프(§5 · §6.4-2) ─────────────────────────────────────────────

  private branchRows(sessionId: string): Map<string, { parent?: string; forkAfterSeq?: number; forkAfterEventSeq?: number }> {
    const out = new Map<string, { parent?: string; forkAfterSeq?: number; forkAfterEventSeq?: number }>();
    for (const row of this.db().prepare("SELECT branch_id, parent_branch_id, fork_after_seq, fork_after_event_seq FROM branches WHERE project_id = ? AND session_id = ?").all(this.projectId, sessionId)) {
      out.set(String(row.branch_id), {
        ...(typeof row.parent_branch_id === "string" ? { parent: row.parent_branch_id } : {}),
        ...(row.fork_after_seq !== null && row.fork_after_seq !== undefined ? { forkAfterSeq: Number(row.fork_after_seq) } : {}),
        ...(row.fork_after_event_seq !== null && row.fork_after_event_seq !== undefined ? { forkAfterEventSeq: Number(row.fork_after_event_seq) } : {}),
      });
    }
    return out;
  }

  /**
   * 이 브랜치와 조상의 `fork_after_event_seq` 가 비어 있으면 계산해 기록한다(위에서부터). 쓰기 트랜잭션 안에서 부른다.
   * 규칙(§5): 부모에서 메시지 seq 가 `fork_after_seq` 보다 큰 메시지를 가진 run 중 가장 이른 run R — cutoff = R 의 가장 작은 이벤트 seq − 1.
   * R 이 없거나 R 의 이벤트가 없으면 부모의 MAX(seq)(부모 자신의 상속 컷오프 포함). R 안의 접두부(`fork_after_seq` 이하 메시지만 근거) P1 사용자
   * 이벤트는 자식에 새 seq 로 복사한다.
   */
  ensureForkCutoff(sessionId: string, branchId: string): void {
    const branches = this.branchRows(sessionId);
    const chain: string[] = [];
    let current: string | undefined = branchId;
    const seen = new Set<string>();
    while (current && !seen.has(current) && chain.length < MAX_ANCESTOR_DEPTH) {
      seen.add(current);
      chain.push(current);
      current = branches.get(current)?.parent;
    }
    // 위(뿌리 쪽)부터 — 자식의 계산이 부모의 컷오프를 쓴다.
    for (const child of chain.reverse()) {
      const info = branches.get(child);
      if (!info?.parent || info.forkAfterEventSeq !== undefined) continue;
      const cutoff = this.computeCutoff(sessionId, info.parent, info.forkAfterSeq ?? 0, branches.get(info.parent)?.forkAfterEventSeq);
      this.db().prepare("UPDATE branches SET fork_after_event_seq = ? WHERE project_id = ? AND session_id = ? AND branch_id = ? AND fork_after_event_seq IS NULL")
        .run(cutoff.cutoff, this.projectId, sessionId, child);
      info.forkAfterEventSeq = cutoff.cutoff;
      if (cutoff.runId) this.copyPrefixUserEvents(sessionId, info.parent, child, cutoff.runId, cutoff.cutoff, info.forkAfterSeq ?? 0);
    }
  }

  private computeCutoff(sessionId: string, parent: string, forkAfterSeq: number, parentInherited: number | undefined): { cutoff: number; runId?: string } {
    const db = this.db();
    const run = db.prepare("SELECT run_id FROM messages WHERE project_id = ? AND session_id = ? AND branch_id = ? AND seq > ? AND run_id IS NOT NULL ORDER BY seq LIMIT 1")
      .get(this.projectId, sessionId, parent, forkAfterSeq);
    const runId = typeof run?.run_id === "string" ? run.run_id : undefined;
    if (runId) {
      const min = db.prepare("SELECT MIN(seq) AS s FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ? AND run_id = ?").get(this.projectId, sessionId, parent, runId);
      if (min?.s !== null && min?.s !== undefined) return { cutoff: Math.max(0, Number(min.s) - 1), runId };
    }
    const max = db.prepare("SELECT MAX(seq) AS s FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ?").get(this.projectId, sessionId, parent);
    const cutoff = max?.s !== null && max?.s !== undefined ? Number(max.s) : (parentInherited ?? 0);
    return { cutoff };
  }

  private copyPrefixUserEvents(sessionId: string, parent: string, child: string, runId: string, cutoff: number, forkAfterSeq: number): void {
    const db = this.db();
    const rows = db.prepare(
      "SELECT * FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ? AND run_id = ? AND seq > ? "
      + "AND event_type IN ('user_prompt','rule_set','user_decision') ORDER BY seq",
    ).all(this.projectId, sessionId, parent, runId, cutoff);
    const messageSeq = db.prepare("SELECT seq FROM messages WHERE project_id = ? AND session_id = ? AND branch_id = ? AND message_id = ?");
    for (const row of rows) {
      const sources = parseJsonArray(row.source_messages);
      if (sources.length === 0) continue;
      const inPrefix = sources.every((id) => {
        const found = messageSeq.get(this.projectId, sessionId, parent, id);
        return found !== undefined && Number(found.seq) <= forkAfterSeq;
      });
      if (!inPrefix) continue;
      let data: Record<string, unknown>;
      try {
        data = JSON.parse(String(row.data_json)) as Record<string, unknown>;
      } catch {
        continue;
      }
      const seq = Number(db.prepare("SELECT COALESCE(MAX(seq), ?, 0) + 1 AS next FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ?").get(cutoff, this.projectId, sessionId, child)?.next) || cutoff + 1;
      const copied = { ...data, inheritedFrom: String(row.event_id) };
      const dedupeKey = sha256(`${this.projectId}\u0000${sessionId}\u0000${child}\u0000inherit:${String(row.event_id)}\u0000${String(row.event_type)}\u0000${sha256(stableStringify(copied))}`);
      db.prepare(
        "INSERT INTO session_events(project_id, event_id, session_id, branch_id, seq, event_type, priority, actor, data_json, source_messages, source_artifacts, "
        + "run_id, tool_call_id, dedupe_key, index_state, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
      ).run(
        this.projectId, createSortableId("evt"), sessionId, child, seq, String(row.event_type), Number(row.priority), String(row.actor), JSON.stringify(copied),
        String(row.source_messages), String(row.source_artifacts), runId, typeof row.tool_call_id === "string" ? row.tool_call_id : null, dedupeKey,
        // 복사본은 자식 브랜치의 이벤트로 다시 색인한다(원본은 부모의 컷오프 뒤라 자식 검색에 보이지 않는다). 다음 열기의 재큐잉이 집는다.
        String(row.index_state) === "restricted" ? "restricted" : "pending", String(row.created_at),
      );
    }
  }

  // ── 읽기 ────────────────────────────────────────────────────────────────

  /** 이 세션의 head 브랜치(`sessions.head_branch`, 행이 없으면 `b0`). */
  headBranch(sessionId: string): string {
    const row = this.db().prepare("SELECT head_branch FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId);
    return row ? String(row.head_branch) : "b0";
  }

  private rowToEvent(row: Record<string, unknown>): SessionEvent | undefined {
    let data: Record<string, unknown>;
    try {
      const parsed = JSON.parse(String(row.data_json)) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined;
      data = parsed as Record<string, unknown>;
    } catch {
      return undefined;
    }
    const type = String(row.event_type) as SessionEventType;
    // 외부 입력 검증(§14 — 재개 시 DB 행은 비신뢰): 가드를 지나지 못하는 행은 상태에 넣지 않는다.
    if (validateEventShape({ eventType: type, actor: row.actor, data, sourceMessageIds: parseJsonArray(row.source_messages), sourceArtifactIds: parseJsonArray(row.source_artifacts), sessionId: row.session_id })) return undefined;
    return {
      id: String(row.event_id),
      projectId: String(row.project_id),
      sessionId: String(row.session_id),
      branchId: String(row.branch_id),
      seq: Number(row.seq),
      eventType: type,
      priority: Number(row.priority) as 1 | 2 | 3,
      actor: String(row.actor) as EventActor,
      data,
      sourceMessageIds: parseJsonArray(row.source_messages),
      sourceArtifactIds: parseJsonArray(row.source_artifacts),
      ...(typeof row.run_id === "string" ? { runId: row.run_id } : {}),
      ...(typeof row.tool_call_id === "string" ? { toolCallId: row.tool_call_id } : {}),
      createdAt: String(row.created_at),
      dedupeKey: String(row.dedupe_key),
      ...(String(row.index_state) === "restricted" ? { restricted: true } : {}),
    };
  }

  /**
   * 계보 이벤트(§6.1 입력) — 조상 브랜치의 컷오프 이하 + 현재 브랜치 전부, seq 오름차순. 컷오프가 비어 있으면 여기서 계산해 기록한다(쓰기
   * 트랜잭션 안에서만 — 읽기 전용 호출은 `compute:false`).
   */
  lineageEvents(sessionId: string, branchId = this.headBranch(sessionId), options: { compute?: boolean; afterSeq?: number } = {}): SessionEvent[] {
    if (options.compute) this.ensureForkCutoff(sessionId, branchId);
    const branches = this.branchRows(sessionId);
    const links: Array<{ branchId: string; cutoff: number | null }> = [{ branchId, cutoff: null }];
    let current = branches.get(branchId);
    let cutoff: number | null = Number.MAX_SAFE_INTEGER;
    const seen = new Set([branchId]);
    for (let depth = 0; depth < MAX_ANCESTOR_DEPTH && current?.parent && !seen.has(current.parent); depth += 1) {
      cutoff = current.forkAfterEventSeq === undefined || cutoff === null ? null : Math.min(cutoff, current.forkAfterEventSeq);
      // 컷오프를 모르는 조상(저널이 꺼져 있을 때 갈라졌고 아직 계산하지 않았다)의 이벤트는 넣지 않는다 — 섞이는 쪽을 피한다.
      if (cutoff !== null) links.push({ branchId: current.parent, cutoff });
      seen.add(current.parent);
      current = branches.get(current.parent);
    }
    const out: SessionEvent[] = [];
    // 리뷰 M-3: 상한은 **가장 최근** 이벤트를 남긴다 — 예전에는 오름차순 LIMIT 이라 긴 세션에서 새 규칙 · 요청이 상태에서 빠졌다. 버린 수는 따로 센다.
    const after = options.afterSeq ?? -1;
    const statement = this.db().prepare("SELECT * FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ? AND seq <= ? AND seq > ? ORDER BY seq DESC LIMIT ?");
    const counter = this.db().prepare("SELECT COUNT(*) AS n FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ? AND seq <= ? AND seq > ?");
    let total = 0;
    for (const link of links) {
      const cutoff = link.cutoff ?? Number.MAX_SAFE_INTEGER;
      total += Number(counter.get(this.projectId, sessionId, link.branchId, cutoff, after)?.n ?? 0);
      for (const row of statement.all(this.projectId, sessionId, link.branchId, cutoff, after, LINEAGE_READ_MAX)) {
        const event = this.rowToEvent(row);
        if (event) out.push(event);
      }
    }
    out.sort((a, b) => a.seq - b.seq || (a.id < b.id ? -1 : 1));
    const kept = out.length > LINEAGE_READ_MAX ? out.slice(out.length - LINEAGE_READ_MAX) : out;
    const dropped = Math.max(0, total - LINEAGE_READ_MAX);
    if (options.afterSeq === undefined) {
      if (dropped > 0) this.truncatedLineage.set(sessionId, dropped);
      else this.truncatedLineage.delete(sessionId);
    }
    return kept;
  }

  /**
   * 이 세션에 그 작업의 `task_completed` 가 이미 있는가(버퍼 포함 — Plan 171 재검토 N-1). 검증된 완료 뒤 같은 goal 의 상태 메아리(상수가 아닌 완료
   * 문구)가 그 작업을 `claimed-complete` 로 되살리지 않게 기록기가 묻는다. 읽기 실패는 "없음"(기록은 실행을 멈추지 않는다).
   */
  taskCompleted(sessionId: string, taskId: string): boolean {
    if (this.buffer.some((entry) => entry.sessionId === sessionId && entry.eventType === "task_completed" && entry.data.taskId === taskId)) return true;
    try {
      return this.db().prepare("SELECT 1 AS present FROM session_events WHERE project_id = ? AND session_id = ? AND event_type = 'task_completed' AND json_extract(data_json, '$.taskId') = ? LIMIT 1")
        .get(this.projectId, sessionId, taskId) !== undefined;
    } catch {
      return false;
    }
  }

  /** 계보 상한(10만)으로 읽지 않은 오래된 이벤트 수(리뷰 M-3) — 스냅샷이 "불완전" 을 말한다. */
  truncatedEvents(sessionId: string): number {
    return this.truncatedLineage.get(sessionId) ?? 0;
  }

  /** 상태(§6.1) — 기록된 계보 + 아직 버퍼에 있는 이 세션의 이벤트. 기록기의 blocker 해소 판정 · `/context-store state`. */
  liveState(sessionId: string): SessionState {
    const head = this.headBranch(sessionId);
    const cached = this.live.get(sessionId);
    if (cached && cached.branchId === head) return cached.state;
    // 리뷰 M-5: 차가운 계산도 직전의 온전한 체크포인트에서 이어 줄인다(계보 전체를 매번 다시 줄이지 않는다).
    const state = this.stateFrom(sessionId, head, this.latestCheckpoint(sessionId, head)).state;
    for (const entry of this.buffer) if (entry.sessionId === sessionId) applySessionEvent(state, this.asEvent(entry, head, 0));
    // 조상의 컷오프를 아직 모르면(분기 직후, 그 브랜치의 첫 기록 전) 상속분이 빠진 상태다 — 기억하지 않는다(다음 기록이 컷오프를 계산한다).
    if (!this.lineageKnown(sessionId, head)) return state;
    this.live.set(sessionId, { branchId: head, state });
    if (this.live.size > 64) this.live.delete(this.live.keys().next().value as string);
    return state;
  }

  /** 이 브랜치의 모든 조상 링크에 컷오프가 정해졌나(`fork_after_event_seq`). */
  private lineageKnown(sessionId: string, branchId: string): boolean {
    const branches = this.branchRows(sessionId);
    let current = branches.get(branchId);
    const seen = new Set([branchId]);
    for (let depth = 0; depth < MAX_ANCESTOR_DEPTH && current?.parent && !seen.has(current.parent); depth += 1) {
      if (current.forkAfterEventSeq === undefined) return false;
      seen.add(current.parent);
      current = branches.get(current.parent);
    }
    return true;
  }

  private asEvent(entry: Buffered, branchId: string, seq: number): SessionEvent {
    return {
      id: entry.id, projectId: this.projectId, sessionId: entry.sessionId, branchId, seq, eventType: entry.eventType, priority: priorityOf(entry.eventType),
      actor: entry.actor, data: entry.data, sourceMessageIds: entry.sourceMessageIds ?? [], sourceArtifactIds: entry.sourceArtifactIds ?? [],
      ...(entry.runId ? { runId: entry.runId } : {}), ...(entry.toolCallId ? { toolCallId: entry.toolCallId } : {}),
      createdAt: entry.createdAt, dedupeKey: "", ...(entry.restricted ? { restricted: true } : {}),
    };
  }

  /** 참조가 지금 DB 에 실재하는가(§6.2) — 메시지 · 아티팩트 · 이벤트 · 블록(Plan 172 — 활성이거나 승격으로 덮인 것만) ID. */
  private refExists(): (ref: string) => boolean {
    const db = this.db();
    const message = db.prepare("SELECT 1 AS present FROM messages WHERE project_id = ? AND message_id = ?");
    const artifact = db.prepare("SELECT 1 AS present FROM artifacts WHERE project_id = ? AND artifact_id = ?");
    const event = db.prepare("SELECT 1 AS present FROM session_events WHERE project_id = ? AND event_id = ?");
    const block = db.prepare("SELECT 1 AS present FROM compression_blocks WHERE project_id = ? AND block_id = ? AND status IN ('active','superseded')");
    const memo = new Map<string, boolean>();
    return (ref: string): boolean => {
      if (memo.has(ref)) return memo.get(ref)!;
      let found = false;
      if (ref.startsWith("art_")) found = artifact.get(this.projectId, ref) !== undefined;
      else if (ref.startsWith("evt_")) found = event.get(this.projectId, ref) !== undefined;
      else if (ref.startsWith("blk_")) found = block.get(this.projectId, ref) !== undefined;
      else found = message.get(this.projectId, ref) !== undefined;
      memo.set(ref, found);
      return found;
    };
  }

  // ── 체크포인트(§6.3) ──────────────────────────────────────────────────────

  /**
   * 이 브랜치의 가장 최근 **온전한** 체크포인트. 리뷰 L-8: 최신 행이 손상됐으면(해시 불일치 · 모양 틀림) 그 이전 것을 쓴다(최근 5개까지) — 그래도 없으면
   * `undefined`(호출자가 이벤트로 다시 만든다).
   */
  latestCheckpoint(sessionId: string, branchId = this.headBranch(sessionId)): CheckpointRecord | undefined {
    const rows = this.db().prepare(
      "SELECT * FROM checkpoints WHERE project_id = ? AND session_id = ? AND branch_id = ? ORDER BY event_cursor DESC, created_at DESC, checkpoint_id DESC LIMIT 5",
    ).all(this.projectId, sessionId, branchId);
    for (const row of rows) {
      const record = this.rowToCheckpoint(row);
      if (record) return record;
    }
    return undefined;
  }

  /**
   * 상태 계산(리뷰 M-5) — 온전한 체크포인트가 있으면 그 상태에서 그 뒤 이벤트만 이어 줄이고(reducer 는 순수 접기라 결과가 같다), 없으면 계보 전체.
   * `events` 는 이번에 읽은 이벤트 수(체크포인트도 이벤트도 없으면 0).
   */
  private stateFrom(sessionId: string, branchId: string, base: CheckpointRecord | undefined): { state: SessionState; events: number } {
    if (base) {
      const state = parseSessionState(canonicalStateJson(base.state)) ?? reduceSessionEvents([]);
      const tail = this.lineageEvents(sessionId, branchId, { afterSeq: base.cursor });
      for (const event of tail) applySessionEvent(state, event);
      return { state, events: tail.length + 1 };
    }
    const events = this.lineageEvents(sessionId, branchId);
    const state = reduceSessionEvents(events);
    // 재검토 N-2: 계보 상한으로 버린 수를 상태에 남긴다 — 이 상태로 만든 체크포인트에서 이어 줄여도 사라지지 않게.
    const truncated = this.truncatedEvents(sessionId);
    if (truncated > 0) state.truncatedEvents = truncated;
    return { state, events: events.length };
  }

  private checkpointById(checkpointId: string): CheckpointRecord | undefined {
    const row = this.db().prepare("SELECT * FROM checkpoints WHERE project_id = ? AND checkpoint_id = ?").get(this.projectId, checkpointId);
    return row ? this.rowToCheckpoint(row) : undefined;
  }

  /** 체크포인트 행 → 기록. 해시가 맞지 않거나(손상 · 잘림) 상태 JSON 모양이 틀리면 `undefined`(§6.4-3 유효성). */
  private rowToCheckpoint(row: Record<string, unknown>): CheckpointRecord | undefined {
    const state = parseSessionState(String(row.snapshot_json));
    if (!state) return undefined;
    const contentSha256 = String(row.content_sha256);
    if (sha256(stateContentJson(state)) !== contentSha256) return undefined;
    if (!isSortableId(row.checkpoint_id)) return undefined;
    return {
      checkpointId: String(row.checkpoint_id),
      sessionId: String(row.session_id),
      branchId: String(row.branch_id),
      cursor: Number(row.event_cursor),
      trigger: String(row.trigger) as CheckpointTrigger,
      contentSha256,
      state,
      createdAt: String(row.created_at),
    };
  }

  /**
   * 체크포인트를 만든다(§6.3 · §6.4-1). 버퍼를 먼저 기록하고, 확정된 커서까지 한 트랜잭션에서 읽는다. flush 가 실패하면 그래도 마지막 확정
   * 커서로 만들고 `degraded` 를 남긴다. run-end · session-end 는 직전과 상태가 같으면 `undefined`, resume 은 같으면 직전 것을 다시 쓴다.
   * `pendingInjection` 이면 같은 트랜잭션에서 그 클라이언트의 `offered` 행을 넣는다(digest 는 그 렌더 글).
   */
  async checkpoint(sessionId: string, trigger: CheckpointTrigger, options: { render: SnapshotRenderMeta; clientInstanceId?: string; pendingInjection?: boolean }): Promise<{ record: CheckpointRecord; created: boolean; snapshot: PreparedSnapshot } | undefined> {
    const flushed = await this.flush();
    if (!flushed) this.markDegraded(sessionId);
    try {
      // 리뷰 M-5: 쓰기 잠금 안에서 계보 전체를 다시 줄이지 않는다 — ① 짧은 트랜잭션에서 행 · 컷오프만 보장하고 ② 잠금 밖에서 직전 체크포인트부터 이어
      // 줄인 뒤 ③ 짧은 트랜잭션에서 그 사이 늘어난 이벤트만 마저 반영하고 기록한다.
      const branchId = await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
        const head = this.ensureSessionRows(sessionId);
        this.ensureForkCutoff(sessionId, head);
        return head;
      }, SHORT_BEGIN_WAIT));
      const outside = this.stateFrom(sessionId, branchId, this.latestCheckpoint(sessionId, branchId));
      const planCheck = await checkResumePlan(this.scope.root.canonicalRoot, outside.state, options.render.currentPlanId);
      const render = planCheck ? { ...options.render, planCheck } : options.render;
      return await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
        if (this.headBranch(sessionId) !== branchId) return undefined;
        const state = parseSessionState(canonicalStateJson(outside.state)) ?? outside.state;
        const late = this.lineageEvents(sessionId, branchId, { afterSeq: state.cursor });
        for (const event of late) applySessionEvent(state, event);
        if (planCheck) state.planRevision = planCheck.revision ?? "unavailable";
        if (outside.events + late.length === 0) return undefined;
        const contentSha256 = sha256(stateContentJson(state));
        const latest = this.latestCheckpoint(sessionId, branchId);
        if (latest && latest.contentSha256 === contentSha256 && (trigger === "run-end" || trigger === "session-end" || trigger === "resume")) {
          if (trigger !== "resume") return undefined;
          return { record: latest, created: false, snapshot: this.renderFor(latest, render, "explicit") };
        }
        const record: CheckpointRecord = { checkpointId: createSortableId("ckp"), sessionId, branchId, cursor: state.cursor, trigger, contentSha256, state, createdAt: this.store.now() };
        const snapshot = this.renderFor(record, render, "pending");
        this.db().prepare(
          "INSERT INTO checkpoints(project_id, checkpoint_id, session_id, branch_id, event_cursor, trigger, snapshot_json, content_sha256, snapshot_sha256, byte_length, "
          + "model_id, context_window, budget_bytes, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        ).run(
          this.projectId, record.checkpointId, sessionId, branchId, record.cursor, trigger, canonicalStateJson(state), contentSha256, snapshot.digest, snapshot.bytes,
          options.render.modelId ?? null, options.render.contextWindow ?? null, options.render.budgetBytes, record.createdAt,
        );
        // checkpoint_created(P3) — 커서 다음 seq 라 이 체크포인트의 상태에 들어가지 않는다(재귀 없음).
        this.insertNow({
          sessionId, eventType: "checkpoint_created", actor: "system", data: { checkpointId: record.checkpointId, trigger },
          sourceMessageIds: [], sourceArtifactIds: [], occurrenceId: `checkpoint:${record.checkpointId}`, id: createSortableId("evt"), createdAt: record.createdAt, attempts: 0,
        });
        const client = options.clientInstanceId ? validClientInstanceId(options.clientInstanceId) : undefined;
        if (options.pendingInjection && client) this.offerNow(sessionId, client, record.checkpointId, snapshot.digest);
        this.pruneCheckpoints(sessionId, branchId);
        this.pruneEvents(sessionId, branchId);
        return { record, created: true, snapshot };
      }, SHORT_BEGIN_WAIT));
    } catch (error) {
      if (error instanceof ContextStoreError) {
        this.stats.lastErrorCode = error.detailCode ?? error.code;
        this.store.noteFailure(error);
      }
      this.markDegraded(sessionId);
      return undefined;
    }
  }

  /**
   * 보존 상한(리뷰 L-7) — 이 브랜치의 체크포인트는 최근 `CHECKPOINTS_KEPT` 개만 남긴다(그보다 오래된 것의 소비 기록과 함께). 열린 쓰기 트랜잭션 안에서
   * 부른다 — 한 번에 지우는 행은 넘친 몇 개뿐이다.
   */
  private pruneCheckpoints(sessionId: string, branchId: string): void {
    const db = this.db();
    const stale = db.prepare(
      "SELECT checkpoint_id FROM checkpoints WHERE project_id = ? AND session_id = ? AND branch_id = ? ORDER BY event_cursor DESC, created_at DESC, checkpoint_id DESC LIMIT -1 OFFSET ?",
    ).all(this.projectId, sessionId, branchId, CHECKPOINTS_KEPT).map((row) => String(row.checkpoint_id));
    for (const id of stale.slice(0, 200)) {
      db.prepare("DELETE FROM snapshot_consumptions WHERE project_id = ? AND checkpoint_id = ?").run(this.projectId, id);
      db.prepare("DELETE FROM checkpoints WHERE project_id = ? AND checkpoint_id = ?").run(this.projectId, id);
    }
  }

  /**
   * 이벤트 보존 상한(`SESSION_EVENTS_KEPT`, 브랜치 기준) — 열린 쓰기 트랜잭션 안에서(체크포인트 직후). 지우는 것은 이 브랜치의 P3 중 다음을 모두 만족하는
   * 가장 오래된 것뿐이다(리뷰 L5):
   *
   * - **유효한** 최근 체크포인트(`latestCheckpoint` 가 손상 시 물러나는 범위 — 최근 5개 중 해시가 맞는 것)들의 가장 작은 커서보다 앞선다 — 어느 것에서
   *   이어 줄여도 필요 없는 행이다. 유효한 것이 없으면 지우지 않는다(이벤트가 유일한 상태 원천이다).
   * - 이 브랜치에서 갈라진 **후손 브랜치**(리뷰 R5) 중 자기 체크포인트가 없는 것의 사슬 컷오프보다 뒤다 — 그 후손은 컷오프 이하의 조상
   *   이벤트를 계보로 다시 줄이므로(`lineageEvents`) 그 범위는 남긴다. 컷오프를 아직 모르는 자식이 있으면 지우지 않는다.
   *
   * 콜드 재계산(체크포인트가 모두 손상)에서는 지운 P3 에서 온 상태(최근 도구 · 파일)만 줄어든다 — P1 · P2(규칙 · 결정 · 작업 · blocker · 승인)는 그대로다.
   */
  private pruneEvents(sessionId: string, branchId: string): void {
    const db = this.db();
    const total = Number(db.prepare("SELECT COUNT(*) AS n FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ?").get(this.projectId, sessionId, branchId)?.n ?? 0);
    if (total <= SESSION_EVENTS_KEPT) return;
    const valid = db.prepare(
      "SELECT * FROM checkpoints WHERE project_id = ? AND session_id = ? AND branch_id = ? ORDER BY event_cursor DESC, created_at DESC, checkpoint_id DESC LIMIT 5",
    ).all(this.projectId, sessionId, branchId).map((row) => this.rowToCheckpoint(row)).filter((record): record is CheckpointRecord => record !== undefined);
    if (valid.length === 0) return;
    const floor = Math.min(...valid.map((record) => record.cursor));
    // 리뷰 R5: 직계 자식만이 아니라 **모든 후손** — 체크포인트 없는 후손은 계보(`lineageEvents`)로 이 브랜치의 이벤트를 사슬 컷오프(사슬의
    // `fork_after_event_seq` 최솟값 — `lineageEvents` 와 같은 계산) 이하까지 다시 줄인다.
    const branches = this.branchRows(sessionId);
    let keepUpTo = 0;
    for (const [descendantId] of branches) {
      if (descendantId === branchId) continue;
      let cutoff = Number.MAX_SAFE_INTEGER;
      let current = descendantId;
      let reaches = false;
      for (let depth = 0; depth < MAX_ANCESTOR_DEPTH; depth += 1) {
        const row = branches.get(current);
        if (!row?.parent) break;
        if (row.forkAfterEventSeq === undefined) {
          cutoff = -1;
        } else if (cutoff >= 0) {
          cutoff = Math.min(cutoff, row.forkAfterEventSeq);
        }
        if (row.parent === branchId) {
          reaches = true;
          break;
        }
        current = row.parent;
      }
      if (!reaches) continue;
      if (cutoff < 0) return; // 사슬에 컷오프를 모르는 링크 — 지우지 않는다.
      if (!this.latestCheckpoint(sessionId, descendantId)) keepUpTo = Math.max(keepUpTo, cutoff);
    }
    if (floor <= keepUpTo + 1) return;
    const excess = Math.min(SESSION_EVENTS_PRUNE_BATCH, total - SESSION_EVENTS_KEPT);
    db.prepare(
      "DELETE FROM session_events WHERE project_id = ? AND event_id IN (SELECT event_id FROM session_events WHERE project_id = ? AND session_id = ? AND branch_id = ? AND priority = 3 AND seq < ? AND seq > ? ORDER BY seq LIMIT ?)",
    ).run(this.projectId, this.projectId, sessionId, branchId, floor, keepUpTo, excess);
  }

  private markDegraded(sessionId: string): void {
    this.stats.degraded = true;
    const current = this.sessionLoss.get(sessionId) ?? { lost: 0, degraded: false };
    current.degraded = true;
    this.sessionLoss.set(sessionId, current);
  }

  /** 체크포인트의 상태를 지금 렌더 메타로 글로 만든다(§6.4-3 — 모델 · 창 · 예산이 바뀌면 새 digest). */
  renderFor(record: CheckpointRecord, meta: SnapshotRenderMeta, reason: PreparedSnapshot["reason"]): PreparedSnapshot {
    const rendered = renderResumeSnapshot(record.state, {
      checkpointId: record.checkpointId,
      budgetBytes: meta.budgetBytes,
      searchVisible: meta.searchVisible,
      restoreVisible: meta.restoreVisible,
      refExists: this.refExists(),
      ...(meta.planCheck ? { planCheck: meta.planCheck } : {}),
      // 리뷰 L-3: 이 세션이 잃은 이벤트만. 리뷰 M-3: 계보 상한으로 읽지 못한 오래된 이벤트도 "불완전" 으로 말한다.
      lostEvents: this.sessionLoss.get(record.sessionId)?.lost ?? 0,
      truncatedEvents: Math.max(record.state.truncatedEvents ?? 0, this.truncatedEvents(record.sessionId)),
    });
    return { checkpointId: record.checkpointId, text: rendered.text, digest: sha256(rendered.text), bytes: rendered.bytes, overBudgetBytes: rendered.overBudgetBytes, counts: rendered.counts, reason };
  }

  // ── 소비(§6.4-4) ──────────────────────────────────────────────────────────

  private offerNow(sessionId: string, client: string, checkpointId: string, digest: string): void {
    this.db().prepare(
      "INSERT INTO snapshot_consumptions(project_id, session_id, client_instance_id, checkpoint_id, payload_digest, state, consumed_at) VALUES (?, ?, ?, ?, ?, 'offered', ?) "
      + "ON CONFLICT DO NOTHING",
    ).run(this.projectId, sessionId, client, checkpointId, digest, this.store.now());
  }

  /** 이 클라이언트가 이 체크포인트를 이미 받았나(digest 무관 — §6.3 1회 판정). */
  isSent(sessionId: string, client: string, checkpointId: string): boolean {
    return this.db().prepare("SELECT 1 AS present FROM snapshot_consumptions WHERE project_id = ? AND session_id = ? AND client_instance_id = ? AND checkpoint_id = ? AND state = 'sent'")
      .get(this.projectId, sessionId, client, checkpointId) !== undefined;
  }

  /** 넣었다 — `offered`(송신 전). 실패해도 던지지 않는다. */
  async offer(sessionId: string, client: string, checkpointId: string, digest: string): Promise<void> {
    try {
      await withStoreRetry(() => withImmediateTransaction(this.db(), () => this.offerNow(sessionId, client, checkpointId, digest), SHORT_BEGIN_WAIT));
    } catch {
      // 기록하지 못하면 다음 요청에 다시 제공된다(거짓 소비보다 중복이 낫다 — §6.4-5).
    }
  }

  /** provider 가 그 요청에 첫 응답 사건을 돌려준 뒤 — `sent`. 같은 (세션, 클라이언트)의 다른 `offered` 를 지운다. */
  async markSent(sessionId: string, client: string, checkpointId: string, digest: string): Promise<void> {
    try {
      await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
        const now = this.store.now();
        this.db().prepare(
          "INSERT INTO snapshot_consumptions(project_id, session_id, client_instance_id, checkpoint_id, payload_digest, state, consumed_at) VALUES (?, ?, ?, ?, ?, 'sent', ?) "
          + "ON CONFLICT(project_id, session_id, client_instance_id, checkpoint_id, payload_digest) DO UPDATE SET state = 'sent', consumed_at = excluded.consumed_at",
        ).run(this.projectId, sessionId, client, checkpointId, digest, now);
        this.db().prepare("DELETE FROM snapshot_consumptions WHERE project_id = ? AND session_id = ? AND client_instance_id = ? AND state = 'offered'")
          .run(this.projectId, sessionId, client);
      }, SHORT_BEGIN_WAIT));
    } catch {
      // 기록하지 못하면 다음 요청에 같은 체크포인트를 다시 넣을 수 있다(§6.4-5 — exactly-once 는 보장하지 않는다).
    }
  }

  /** 이 클라이언트에게 대기 중인(offered, 아직 sent 아님) 가장 최신 체크포인트. */
  pendingOffer(sessionId: string, client: string): CheckpointRecord | undefined {
    const rows = this.db().prepare(
      "SELECT DISTINCT o.checkpoint_id FROM snapshot_consumptions o WHERE o.project_id = ? AND o.session_id = ? AND o.client_instance_id = ? AND o.state = 'offered' "
      + "AND NOT EXISTS (SELECT 1 FROM snapshot_consumptions s WHERE s.project_id = o.project_id AND s.session_id = o.session_id AND s.client_instance_id = o.client_instance_id "
      + "AND s.checkpoint_id = o.checkpoint_id AND s.state = 'sent') ORDER BY o.checkpoint_id DESC LIMIT 1",
    ).all(this.projectId, sessionId, client);
    const id = rows[0] ? String(rows[0].checkpoint_id) : undefined;
    return id ? this.checkpointById(id) : undefined;
  }

  // ── 클라이언트 run(§5 · §6.3) ─────────────────────────────────────────────

  /** run 종료마다(실패 run 포함 — 호출자가 `finally`) 이 클라이언트의 마지막 세션을 기록한다. */
  async recordClientRun(client: string, sessionId: string, sessionFile?: string): Promise<void> {
    const valid = validClientInstanceId(client);
    if (!valid) return;
    try {
      await withStoreRetry(() => withImmediateTransaction(this.db(), () => {
        this.db().prepare(
          "INSERT INTO client_runs(project_id, client_instance_id, last_session_id, last_session_file, last_run_ended_at) VALUES (?, ?, ?, ?, ?) "
          + "ON CONFLICT(project_id, client_instance_id) DO UPDATE SET last_session_id = excluded.last_session_id, last_session_file = excluded.last_session_file, last_run_ended_at = excluded.last_run_ended_at",
        ).run(this.projectId, valid, sessionId, sessionFile ?? null, this.store.now());
        // 보존 상한(리뷰 L-7) — 가장 오래 쓰이지 않은 클라이언트 행부터.
        this.db().prepare(
          "DELETE FROM client_runs WHERE project_id = ? AND client_instance_id IN (SELECT client_instance_id FROM client_runs WHERE project_id = ? ORDER BY last_run_ended_at DESC, client_instance_id DESC LIMIT -1 OFFSET ?)",
        ).run(this.projectId, this.projectId, CLIENT_RUNS_KEPT);
      }, SHORT_BEGIN_WAIT));
    } catch {
      // 다음 run 이 재개를 판정하지 못할 뿐이다.
    }
  }

  /**
   * 재개 사건(§6.3) — 셋 중 하나: (1) 호스트가 `resume:true` (2) 이 클라이언트의 마지막 세션이 이번 세션과 다르다(행이 없으면 다르다)
   * (3) 이 세션의 마지막 기록자가 다른 클라이언트이고 그 뒤 30분 이상. 프로세스 시작 자체는 재개가 아니다.
   */
  resumeTrigger(client: string, sessionId: string, explicit: boolean): PreparedSnapshot["reason"] | undefined {
    if (explicit) return "explicit";
    const valid = validClientInstanceId(client);
    if (!valid) return undefined;
    const db = this.db();
    const mine = db.prepare("SELECT last_session_id FROM client_runs WHERE project_id = ? AND client_instance_id = ?").get(this.projectId, valid);
    if (!mine || String(mine.last_session_id) !== sessionId) return "other-session";
    const lastWriter = db.prepare("SELECT client_instance_id, last_run_ended_at FROM client_runs WHERE project_id = ? AND last_session_id = ? ORDER BY last_run_ended_at DESC LIMIT 1").get(this.projectId, sessionId);
    if (lastWriter && String(lastWriter.client_instance_id) !== valid) {
      const endedAt = Date.parse(String(lastWriter.last_run_ended_at));
      const now = Date.parse(this.store.now());
      if (Number.isFinite(endedAt) && Number.isFinite(now) && now - endedAt >= RESUME_OTHER_CLIENT_GAP_MS) return "other-client";
    }
    return undefined;
  }

  /**
   * 이번 run 시작 · 압축 직후에 넣을 스냅샷(§6.3 · §6.4). 후보: 이 클라이언트에게 대기 중인 체크포인트(pre-compact · manual) — 없으면 재개
   * 사건이면 `resume` 체크포인트(상태가 같으면 직전 것). 이미 이 클라이언트에 `sent` 면 없다. 지금 렌더 메타로 다시 렌더하고 `offered` 를 남긴다.
   */
  async prepareInjection(sessionId: string, client: string, options: { explicitResume: boolean; render: SnapshotRenderMeta; pendingOnly?: boolean }): Promise<PreparedSnapshot | undefined> {
    const valid = validClientInstanceId(client);
    if (!valid) return undefined;
    try {
      let record = this.pendingOffer(sessionId, valid);
      let reason: PreparedSnapshot["reason"] = "pending";
      if (!record && !options.pendingOnly) {
        const trigger = this.resumeTrigger(valid, sessionId, options.explicitResume);
        if (!trigger) return undefined;
        // §6.3 재개 사건 2: "이 세션에 체크포인트가 없으면 넣을 것이 없다" — 처음 쓰는 세션(이전 run 의 체크포인트 없음)은 재개가 아니다.
        if (!this.latestCheckpoint(sessionId)) return undefined;
        const made = await this.checkpoint(sessionId, "resume", { render: options.render });
        if (!made) return undefined;
        record = made.record;
        reason = trigger;
      }
      if (!record) return undefined;
      // 세션 · 브랜치 일치 확인(§6.3 처리 순서) — 다른 세션의 행이면 쓰지 않는다.
      if (record.sessionId !== sessionId) return undefined;
      if (this.isSent(sessionId, valid, record.checkpointId)) return undefined;
      const planCheck = await checkResumePlan(this.scope.root.canonicalRoot, record.state, options.render.currentPlanId);
      const snapshot = this.renderFor(record, planCheck ? { ...options.render, planCheck } : options.render, reason);
      // 리뷰 L-9: 머리 · 꼬리뿐인 빈 스냅샷은 넣지 않는다(모델에게 줄 것이 없다 — 바이트만 쓴다).
      if (snapshot.text.split("\n").length <= 2) return undefined;
      await this.offer(sessionId, valid, record.checkpointId, snapshot.digest);
      return snapshot;
    } catch {
      return undefined;
    }
  }

  // ── 규칙(§4.6 · §9) ──────────────────────────────────────────────────────

  /** 이 세션(지금 브랜치)의 규칙 — `/context-store rule list`. */
  ruleList(sessionId: string): Array<{ eventId: string; text: string; turn: number; pinned: boolean; restricted: boolean }> {
    return this.liveState(sessionId).rules.map((rule) => ({ eventId: rule.eventId, text: rule.text, turn: rule.turn, pinned: rule.pinned, restricted: rule.restricted === true }));
  }

  /** 사용자가 규칙 ID 를 지목해 고정 · 해제(§4.6 `rule_changed`). 대상이 이 세션의 `rule_set` 이 아니면 `false`. */
  async changeRule(sessionId: string, targetEventId: string, action: "pin" | "unpin" | "revoke", actionId: string): Promise<boolean> {
    if (!isSortableId(targetEventId) || !targetEventId.startsWith("evt_")) return false;
    const exists = this.liveState(sessionId).rules.some((rule) => rule.eventId === targetEventId);
    if (!exists) return false;
    const ok = this.enqueue({ sessionId, eventType: "rule_changed", actor: "user", data: { targetEventId, action }, occurrenceId: `ui:${actionId}` });
    if (!ok) return false;
    return this.flush();
  }

  /** 시험 · 종료 — 대기 타이머를 멈춘다. */
  stop(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
  }
}

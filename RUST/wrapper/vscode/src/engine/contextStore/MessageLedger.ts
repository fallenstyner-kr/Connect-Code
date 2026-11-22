/**
 * 메시지 원장 — Plan 168 §8.3(동기화 계약, 2차 개정) · §8.4(조회) · §10(단일 writer).
 *
 * 입력은 `session.messages` 가 아니라 **그 시점에 모델로 보낼 작업 배열(view)** 이다 — run 중의 `session.messages` 는 run 시작 전
 * 기록이라 이번 run 의 메시지를 보지 못한다. sync 는 view 원소에 `id` · `hash` 를 **제자리에서** 채워, 뒤따르는 복사(압축 후보,
 * run 종료의 교체)가 id 를 물려받게 한다.
 *
 * 제외(원본이 아닌 것): 압축 요약(capsule · 옛 요약) · 압축 앵커 · 훅 문맥 · 적용 스킬 문맥. system 메시지는 `origin:'runtime'` 으로
 * 같은 세션에 내용이 같은 행이 있으면 다시 쓰지 않고, 분기 판정에서 뺀다(매 run 앞에서 걷고 다시 넣기 때문이다).
 *
 * 규칙 표(view 의 원본 후보 각각):
 * | 경우 | 처리 |
 * |---|---|
 * | id 없음 | id 부여 후 append |
 * | 같은 id · 같은 해시 | 무시 |
 * | 같은 id · 다른 해시 · `derivedFrom` 있음 | 무시(원장은 원문 유지) |
 * | 같은 id · 다른 해시(그 밖) | `edit` 분기, 편집본에 새 id |
 * | id 있음 · 이 프로젝트 원장에 없음 | 같은 id 로 append, `adopted=1` |
 * | id 가 이 프로젝트의 다른 세션(또는 이 세션의 버려진 브랜치)에 있음 | 새 id 로 append, `adopted=1` |
 *
 * 분기: view 의 원본 순서가 원장 head 계보와 다르거나(되돌아간 꼬리 · 끼워 넣기 · 편집) live 꼬리가 view 에서 사라졌으면 공통 접두부
 * 끝에서 새 브랜치를 만든다. view 앞쪽에서 빠진 live 행(압축 커밋 sync 를 놓친 경우의 따라잡기)은 분기가 아니라 `compacted-out` 이다.
 *
 * 비동기 · 부분 반영(세 단계): ① 인라인 상한을 넘는 본문을 트랜잭션 밖에서 blob 으로 → ② 128 KiB 트랜잭션마다
 * `INSERT … ON CONFLICT DO NOTHING`(버전 불변, 멱등, 사이에 `setImmediate` 양보) → ③ head 전환 · `view_state` · 진척 열 · 버전 CAS.
 * ③ 이 성공해야 `complete:true` 다. 버전 충돌이면 다시 읽고 1회 재시도한다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 결과는 `SyncResult`(건너뛰기 사유는 열거형)로 돌려주고, 호출자(`ConversationRuntime` ·
 * `ContextPreflight`)가 상태 사건으로 알린다. 압축 직전 sync 실패의 영구 누락은 `metrics` 의 `operation='ledger-gap'` 행(누락 수 ·
 * 사유 코드만)으로 남는다. 요약 시도는 request 지표에 수치/opaque ID만 남긴다. 원문 · 경로는 어디에도 싣지 않는다. 계측 실패는 run 을 멈추지 않는다.
 */
import { createHash } from "node:crypto";
import { recordContextMetric } from "./ContextMetrics.js";
import { summaryMetricDetail, type SummaryRequestAttempt } from "../runtime/SummaryRequestMetrics.js";
import type { ChatMessage, ToolUseBlock } from "../../providers/types.js";
import { isAppliedSkillContextMessage } from "../runtime/AppliedSkillContext.js";
import { ANCHOR_FALLBACK_TEXT } from "../runtime/AutoCompact.js";
import { isCompactionAnchor } from "../runtime/CompactionAnchor.js";
import { isCompactionSummarySystemMessage } from "../runtime/ContextCompactor.js";
import { isGoalIterationPrompt } from "../runtime/GoalPrompt.js";
import { isHookContextMessage } from "../runtime/HookContextMarker.js";
import { isPlanPhasePrompt } from "../runtime/PlanPrompt.js";
import { isRealUserTurn } from "../runtime/SyntheticTurn.js";
import { canonicalize, contentHash, decodeCanonical, encodeCanonical } from "./CanonicalMessage.js";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { fillArtifactBranchCoordinates } from "./ArtifactRepository.js";
import { updateChunkBranchCoordinates } from "./ContextIndexer.js";
import { ORPHAN_TOOL_RESULT_RULES_VERSION, storedRepresentation } from "./LedgerRedaction.js";
import { createSortableId } from "./SortableId.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, withStoreRetry } from "./SqliteDriver.js";
import {
  ContextStoreError,
  type ArtifactError, type BranchInfo, type BranchReason, type IndexState, type LedgerMessage, type LedgerStats, type MessageOrigin,
  type MessageSensitivity, type MessageViewState, type SyncReason, type SyncSkipReason,
} from "./types.js";

export type { SyncReason } from "./types.js";

export interface LedgerSyncInput {
  sessionId: string;
  /** 호스트가 되돌리기 · 되감기 직후임을 알 때만. 아니면 분기 사유는 `divergence`. */
  branchHint?: "undo" | "rewind";
  /** 모델로 보낼 run 지역 배열 — `session.messages` 가 아니다. */
  view: ChatMessage[];
  reason: SyncReason;
  /** 입력 id − 후보 id. 압축 결과가 `compacted` 로 커밋된 뒤에만. */
  removedByCompaction?: string[];
  runId?: string;
}

export interface SyncResult {
  /** view 의 원본 후보 전부가 원장에 있음을 ③ 이 확정했다. */
  complete: boolean;
  /** ③ 뒤의 `sessions.version`(변경이 없었으면 현재 값). */
  version: number;
  appended: number;
  adopted: number;
  branchedTo?: string;
  skipped?: SyncSkipReason;
  /** view 원본 후보 수 − 원장 확인 수. */
  lag: number;
}

/** `ContextPreflightOptions.ledger` · `SessionCompactDeps.ledger` 가 받는 좁은 포트. `ContextStore.ledgerFor(scope)` 로만 얻는다. */
export interface MessageLedgerPort {
  /** Numeric per-summary attempt accounting, shared by every compaction entry point. */
  recordSummaryAttempt?(input: { sessionId: string; runId?: string; attempt: SummaryRequestAttempt }): void;
  sync(input: LedgerSyncInput): Promise<SyncResult>;
  /** 압축 직전 sync 실패의 영구 누락 기록(§8.3 — `metrics` 의 `ledger-gap`). 최선의 노력 — 실패해도 던지지 않는다. */
  recordLedgerGap?(input: { sessionId: string; missing: number; reason: string }): Promise<void>;
  /** run 종료의 진척 감시(§8.3) — 버전을 올리지 않는 작은 트랜잭션. 기록하지 못하면 `undefined`. */
  recordRunLag?(input: { sessionId: string; lag: number }): Promise<{ lag: number; lagRuns: number } | undefined>;
}

/**
 * 저장소가 켜져 있으나 열 수 없을 때(Node 판 · 경로 · 손상 …)의 포트 — 언제나 `store-unavailable` 로 건너뛴다. 압축 강등이 사유를
 * "배선 누락" 이 아니라 "저장소 없음" 으로 남기게 한다. 쓰지 않는다.
 */
export const UNAVAILABLE_LEDGER: MessageLedgerPort = Object.freeze({
  async sync(input: LedgerSyncInput): Promise<SyncResult> {
    return { complete: false, version: 0, appended: 0, adopted: 0, skipped: "store-unavailable" as const, lag: ledgerCandidates(input.view).length };
  },
});

/** 원장에 쓸 후보 하나. */
export interface LedgerCandidate {
  message: ChatMessage;
  kind: "content" | "runtime";
  origin: MessageOrigin;
}

/** 원본이 아닌 것 — view 에서 먼저 뺀다(§8.3 제외 규칙). */
export function isLedgerExcluded(message: ChatMessage): boolean {
  return isCompactionSummarySystemMessage(message)
    || isCompactionAnchor(message)
    || isHookContextMessage(message)
    || isAppliedSkillContextMessage(message);
}

/** user 턴의 출처 — 실제 사람 턴만 `client`, 계획 · goal 실행기 프롬프트는 `plan`, 엔진이 지은 턴은 `synthetic`(§8.3). */
export function originOf(message: ChatMessage): MessageOrigin {
  if (message.role === "tool") return "tool";
  if (message.role === "system") return "runtime";
  if (message.role === "assistant") return "client";
  if (isPlanPhasePrompt(message) || isGoalIterationPrompt(message)) return "plan";
  if (isRealUserTurn(message) && message.content !== ANCHOR_FALLBACK_TEXT) return "client";
  return "synthetic";
}

/** 원장이 받는 역할 — 스키마의 CHECK 와 같다. 그 밖(옛 세션 · 가져온 기록의 `function` 등)은 원장에 넣지 않는다(§8.5). */
const LEDGER_ROLES: ReadonlySet<string> = new Set(["system", "user", "assistant", "tool"]);

export function ledgerCandidates(view: readonly ChatMessage[]): LedgerCandidate[] {
  const out: LedgerCandidate[] = [];
  for (const message of view) {
    // 지원하지 않는 역할 · 문자열이 아닌 content 는 넣지 않는다 — 넣으면 CHECK 위반(CONSTRAINT)으로 sync 전체가 실패한다(§8.5).
    if (!message || typeof message.content !== "string" || !LEDGER_ROLES.has(message.role) || isLedgerExcluded(message)) continue;
    out.push({ message, kind: message.role === "system" ? "runtime" : "content", origin: originOf(message) });
  }
  return out;
}

/** `messages.index_state` 초기값(§6.1 — 3차 수정): restricted 가 먼저, user · assistant 는 pending, tool · system 은 skipped. */
export function initialIndexState(role: ChatMessage["role"], sensitivity: MessageSensitivity): IndexState {
  if (sensitivity === "restricted") return "restricted";
  return role === "user" || role === "assistant" ? "pending" : "skipped";
}

/**
 * 원장 쓰기의 `BEGIN IMMEDIATE` 는 동기 busy 대기를 짧게 하고(Windows 실측: busy_timeout 100 이 최대 185ms 를 막았다) 긴 대기는
 * `withStoreRetry` 가 트랜잭션 밖에서 await 로 맡는다 — 재시도 중 이벤트 루프 정지를 V-07 의 150ms 안에 둔다.
 */
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;

/** 트랜잭션 하나에 넣는 본문 상한(§5.3). */
export const TRANSACTION_BODY_BYTES = 128 * 1024;
/** 한 번에 IN (…) 으로 묻는 id 수. */
const ID_QUERY_CHUNK = 200;
/** 행 하나의 고정 비용 어림(쿼터 예약). */
const ROW_OVERHEAD_BYTES = 512;

interface LineageRow {
  id: string;
  seq: number;
  branchId: string;
  hash: string;
  origin: MessageOrigin;
  viewState: MessageViewState;
}

interface BranchRow {
  parent?: string;
  forkAfterSeq?: number;
}

interface SessionState {
  exists: boolean;
  head: string;
  version: number;
  viewDigest?: string;
  branches: Map<string, BranchRow>;
}

interface InsertRow {
  candidate: LedgerCandidate;
  messageId: string;
  branchId: string;
  seq: number;
  originalHash: string;
  adopted: boolean;
  storedJson: string;
  contentSha256: string;
  sensitivity: MessageSensitivity;
  redacted: boolean;
  rules: string[];
  byteLength: number;
  blobSha256?: string;
}

interface SyncPlan {
  state: SessionState;
  inserts: InsertRow[];
  /** 끝에 view 원소에 채울 id(후보 순서). `currentHash` 는 지금 내용의 해시(진척 지문용). */
  assign: Array<{ candidate: LedgerCandidate; id: string; hash: string; keepHash: boolean; currentHash: string }>;
  toCompactedOut: string[];
  toLive: string[];
  newBranch?: { id: string; parent: string; forkAfterSeq: number; reason: BranchReason };
  ensureRoot: boolean;
  confirmed: number;
  total: number;
  digest: string;
  adopted: number;
}

function digestOf(entries: Array<{ id: string; hash: string }>): string {
  const hash = createHash("sha256");
  for (const entry of entries) hash.update(`${entry.id}:${entry.hash}\n`, "utf8");
  return hash.digest("hex");
}

function yieldTurn(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

function chunks<T>(items: readonly T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += size) out.push(items.slice(i, i + size));
  return out;
}

export class MessageLedger implements MessageLedgerPort {
  private readonly chains = new Map<string, Promise<unknown>>();

  constructor(private readonly store: ContextStore, readonly scope: ProjectScope) {}

  recordSummaryAttempt(input: { sessionId: string; runId?: string; attempt: SummaryRequestAttempt }): void {
    if (!input.sessionId || input.sessionId.length > 256) return;
    const attempt = input.attempt;
    recordContextMetric(this.store, this.scope, {
      operation: "request", sessionId: input.sessionId, success: attempt.status === "completed",
      providerInputTokens: attempt.inputTokens, providerCachedTokens: attempt.cachedTokens,
      durationMs: attempt.durationMs, detail: summaryMetricDetail(attempt, input.runId),
    });
  }

  private get projectId(): string {
    return this.scope.projectId;
  }

  /** 이 원장의 범위가 아니면 거절한다(INV-07 — V-17). */
  private assertScope(scope: ProjectScope): void {
    this.store.assertScope(scope);
    if (scope.projectId !== this.scope.projectId) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE");
  }

  /** 같은 세션의 sync 는 이 프로세스 안에서 차례로 돈다(트랜잭션 밖 await 사이에 섞이지 않게). */
  private serialize<T>(sessionId: string, op: () => Promise<T>): Promise<T> {
    const previous = this.chains.get(sessionId) ?? Promise.resolve();
    const next = previous.then(op, op);
    const settled = next.then(() => undefined, () => undefined);
    this.chains.set(sessionId, settled);
    void settled.then(() => {
      if (this.chains.get(sessionId) === settled) this.chains.delete(sessionId);
    }).catch(() => undefined);
    return next;
  }

  sync(input: LedgerSyncInput): Promise<SyncResult> {
    return this.serialize(input.sessionId, () => this.syncNow(input));
  }

  private async syncNow(input: LedgerSyncInput): Promise<SyncResult> {
    const candidates = ledgerCandidates(input.view);
    const total = candidates.length;
    const skip = (skipped: SyncSkipReason): SyncResult => ({ complete: false, version: 0, appended: 0, adopted: 0, skipped, lag: total });
    if (typeof input.sessionId !== "string" || input.sessionId.length === 0 || input.sessionId.length > 256) return skip("store-unavailable");
    const availability = this.store.availability();
    if (availability.state !== "available") return skip(availability.reason === "disk-full" ? "disk-full" : "store-unavailable");
    for (let attempt = 0; attempt < 2; attempt += 1) {
      try {
        return await this.syncAttempt(input, candidates);
      } catch (error) {
        const classified = error instanceof ContextStoreError ? error : undefined;
        if (!classified) throw error;
        if (classified.code === "SESSION_VERSION_CONFLICT") {
          if (attempt === 0) continue;
          return skip("version-conflict");
        }
        if (classified.code === "CONSTRAINT") throw classified;
        this.store.noteFailure(classified);
        if (classified.code === "STORE_BUSY") return skip("store-busy");
        if (classified.code === "DISK_FULL") return skip("disk-full");
        if (classified.code === "QUOTA_EXCEEDED") return skip("quota-exceeded");
        return skip("store-unavailable");
      }
    }
    return skip("version-conflict");
  }

  private async syncAttempt(input: LedgerSyncInput, candidates: LedgerCandidate[]): Promise<SyncResult> {
    const hashes = candidates.map((candidate) => contentHash(encodeCanonical(canonicalize(candidate.message))));
    const state = await withStoreRetry(() => this.readSessionState(input.sessionId));
    // 빠른 길: view 의 (id, 해시) 목록이 마지막 완료 sync 와 같고 빠진 것이 없으면 쓸 것이 없다.
    const allHaveIds = candidates.every((candidate) => typeof candidate.message.id === "string" && candidate.message.id.length > 0);
    if (state.exists && allHaveIds && !input.removedByCompaction?.length) {
      const digest = digestOf(candidates.map((candidate, index) => ({ id: candidate.message.id!, hash: hashes[index]! })));
      if (digest === state.viewDigest) {
        return { complete: true, version: state.version, appended: 0, adopted: 0, lag: 0 };
      }
    }
    const plan = await withStoreRetry(() => this.plan(input, candidates, hashes, state));
    // blob 을 쓰는 sync 는 이 프로세스의 정리(GC)와 줄을 선다 — put 부터 행 등록까지 정리가 끼어들지 않게(리뷰 High).
    const usesBlobs = plan.inserts.some((row) => row.byteLength > this.store.inlineMaxBytes);
    const result = usesBlobs ? await this.store.blobs.exclusive(() => this.write(input, plan, state)) : await this.write(input, plan, state);
    // Plan 170 §6: 원장 sync 직후 — 새 user · assistant 메시지를 색인 큐에(색인기를 쓰는 손잡이가 있을 때만, 실패해도 sync 결과는 그대로).
    if (result.complete && result.appended > 0) this.store.existingIndexer(this.projectId)?.afterLedgerSync(input.sessionId);
    return result;
  }

  /** ① blob · ② 행 배치 · ③ 확정. */
  private async write(input: LedgerSyncInput, plan: SyncPlan, state: SessionState): Promise<SyncResult> {
    // ① blob — 트랜잭션 밖. 쿼터를 먼저 예약한다.
    const reserveBytes = plan.inserts.reduce((sum, row) => sum + row.byteLength + ROW_OVERHEAD_BYTES, 0);
    let reserved = 0;
    if (reserveBytes > 0) {
      if (!(await this.store.reserve(reserveBytes))) {
        return { complete: false, version: state.version, appended: 0, adopted: 0, skipped: "quota-exceeded", lag: plan.total - plan.confirmed };
      }
      reserved = reserveBytes;
    }
    let written = 0;
    try {
      for (const row of plan.inserts) {
        if (row.byteLength <= this.store.inlineMaxBytes) continue;
        const put = await this.store.blobs.put(row.storedJson);
        row.blobSha256 = put.sha256;
        if (put.created) written += put.byteLength;
      }

      // ② 행 — 128 KiB 트랜잭션마다, 버전 불변 · 멱등.
      const batches: InsertRow[][] = [];
      let current: InsertRow[] = [];
      let currentBytes = 0;
      for (const row of plan.inserts) {
        const inlineBytes = row.blobSha256 ? 0 : row.byteLength;
        if (current.length > 0 && currentBytes + inlineBytes > TRANSACTION_BODY_BYTES) {
          batches.push(current);
          current = [];
          currentBytes = 0;
        }
        current.push(row);
        currentBytes += inlineBytes;
      }
      if (current.length > 0 || batches.length === 0) batches.push(current);

      // 행이 이미 있는 원소(기존 · runtime 재사용 · 절단 사본)는 지금 채운다.
      const inserted = new Set(plan.inserts.map((row) => row.candidate));
      for (const entry of plan.assign) {
        if (inserted.has(entry.candidate)) continue;
        entry.candidate.message.id = entry.id;
        if (!entry.keepHash || entry.candidate.message.hash === undefined) entry.candidate.message.hash = entry.hash;
      }

      // ② 행 배치 + ③ 확정. ③(head 전환 · view_state · 진척 열 · 버전 CAS)은 **마지막** 트랜잭션에서 한다 — 작은 sync 는 트랜잭션
      // (= fsync) 하나다. 앞 배치가 커밋되면 그 행의 id 를 view 원소에 채운다(뒤에서 실패해도 다음 sync 가 같은 id 로 `DO NOTHING`).
      const changed = plan.inserts.length > 0 || plan.toCompactedOut.length > 0 || plan.toLive.length > 0 || plan.newBranch !== undefined;
      let version = plan.state.version;
      for (let index = 0; index < batches.length; index += 1) {
        const batch = batches[index]!;
        const last = index === batches.length - 1;
        const committed = await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
          if (index === 0) this.ensureRows(input.sessionId, plan);
          for (const row of batch) this.insertRow(input.sessionId, row, input.runId);
          // Plan 169 §7: 이 배치가 넣었거나 이미 있던 tool 메시지의 (branch_id, seq) 로 같은 tool id 의 아티팩트 좌표를 채운다(멱등).
          const filledArtifacts: string[] = [];
          fillArtifactBranchCoordinates(this.store.handle(), this.projectId, input.sessionId, plan.newBranch?.id ?? plan.state.head, filledArtifacts);
          // Plan 170 §4: 같은 자리 · 같은 트랜잭션에서 그 아티팩트 원천 청크의 브랜치 좌표도(모든 세대 · FTS 무관 · 멱등). 리뷰 M-5: 이번 배치가
          // 좌표를 채운 아티팩트의 청크만(이미 채워진 아티팩트의 청크는 색인 때 원천 행에서 좌표를 복사한다).
          updateChunkBranchCoordinates(this.store.handle(), this.projectId, input.sessionId, filledArtifacts);
          return last ? this.commit(input.sessionId, plan, changed) : undefined;
        }, SHORT_BEGIN_WAIT));
        this.store.noteWrites(batch.length + (index === 0 ? 1 : 0) + (last ? 1 : 0));
        written += batch.reduce((sum, row) => sum + (row.blobSha256 ? 0 : row.byteLength) + ROW_OVERHEAD_BYTES, 0);
        for (const row of batch) {
          row.candidate.message.id = row.messageId;
          row.candidate.message.hash = row.originalHash;
        }
        if (last) version = committed ?? version;
        else await yieldTurn();
      }
      return {
        complete: true,
        version,
        appended: plan.inserts.length,
        adopted: plan.adopted,
        ...(plan.newBranch ? { branchedTo: plan.newBranch.id } : {}),
        lag: 0,
      };
    } finally {
      if (reserved > 0) this.store.settleReservation(reserved, written);
    }
  }


  private readSessionState(sessionId: string): SessionState {
    const db = this.store.handle();
    const row = db.prepare("SELECT head_branch, version, view_digest FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId);
    const branches = new Map<string, BranchRow>();
    for (const branch of db.prepare("SELECT branch_id, parent_branch_id, fork_after_seq FROM branches WHERE project_id = ? AND session_id = ?").all(this.projectId, sessionId)) {
      branches.set(String(branch.branch_id), {
        ...(typeof branch.parent_branch_id === "string" ? { parent: branch.parent_branch_id } : {}),
        ...(branch.fork_after_seq !== null && branch.fork_after_seq !== undefined ? { forkAfterSeq: Number(branch.fork_after_seq) } : {}),
      });
    }
    if (!row) return { exists: false, head: "b0", version: 0, branches };
    return {
      exists: true,
      head: String(row.head_branch),
      version: Number(row.version) || 0,
      ...(typeof row.view_digest === "string" ? { viewDigest: row.view_digest } : {}),
      branches,
    };
  }

  /** head 계보 — head 에서 뿌리까지, 조상은 자식의 분기점까지. seq 오름차순. */
  private readLineage(sessionId: string, state: SessionState): LineageRow[] {
    const db = this.store.handle();
    const chain: Array<{ branchId: string; cutoff: number }> = [];
    let branchId: string | undefined = state.head;
    let cutoff = Number.MAX_SAFE_INTEGER;
    const seen = new Set<string>();
    while (branchId && !seen.has(branchId)) {
      seen.add(branchId);
      chain.push({ branchId, cutoff });
      const info = state.branches.get(branchId);
      if (!info?.parent) break;
      cutoff = Math.min(cutoff, info.forkAfterSeq ?? 0);
      branchId = info.parent;
    }
    const rows: LineageRow[] = [];
    const statement = db.prepare(
      "SELECT message_id, seq, original_sha256, origin, view_state FROM messages WHERE project_id = ? AND session_id = ? AND branch_id = ? AND seq <= ? ORDER BY seq",
    );
    for (const link of chain) {
      for (const row of statement.all(this.projectId, sessionId, link.branchId, link.cutoff)) {
        rows.push({
          id: String(row.message_id),
          seq: Number(row.seq),
          branchId: link.branchId,
          hash: String(row.original_sha256),
          origin: String(row.origin) as MessageOrigin,
          viewState: String(row.view_state) as MessageViewState,
        });
      }
    }
    rows.sort((a, b) => a.seq - b.seq);
    return rows;
  }

  private lookupIds(ids: readonly string[]): Map<string, { sessionId: string; branchId: string; hash: string }> {
    const db = this.store.handle();
    const found = new Map<string, { sessionId: string; branchId: string; hash: string }>();
    for (const group of chunks([...new Set(ids)], ID_QUERY_CHUNK)) {
      const placeholders = group.map(() => "?").join(",");
      for (const row of db.prepare(`SELECT message_id, session_id, branch_id, original_sha256 FROM messages WHERE project_id = ? AND message_id IN (${placeholders})`).all(this.projectId, ...group)) {
        found.set(String(row.message_id), { sessionId: String(row.session_id), branchId: String(row.branch_id), hash: String(row.original_sha256) });
      }
    }
    return found;
  }

  private runtimeRowsByHash(sessionId: string): Map<string, string> {
    const map = new Map<string, string>();
    for (const row of this.store.handle().prepare("SELECT message_id, original_sha256 FROM messages WHERE project_id = ? AND session_id = ? AND origin = 'runtime' ORDER BY seq").all(this.projectId, sessionId)) {
      const hash = String(row.original_sha256);
      if (!map.has(hash)) map.set(hash, String(row.message_id));
    }
    return map;
  }

  private plan(input: LedgerSyncInput, candidates: LedgerCandidate[], hashes: string[], state: SessionState): SyncPlan {
    const lineage = state.exists ? this.readLineage(input.sessionId, state) : [];
    const lineageById = new Map(lineage.map((row) => [row.id, row]));
    const unknownIds = candidates
      .map((candidate) => candidate.message.id)
      .filter((id): id is string => typeof id === "string" && id.length > 0 && !lineageById.has(id));
    const elsewhere = unknownIds.length > 0 ? this.lookupIds(unknownIds) : new Map<string, { sessionId: string; branchId: string; hash: string }>();
    const runtimeByHash = state.exists ? this.runtimeRowsByHash(input.sessionId) : new Map<string, string>();
    const toolCalls = new Map<string, ToolUseBlock>();
    for (const message of input.view) {
      if (message?.role === "assistant" && Array.isArray(message.toolCalls)) for (const call of message.toolCalls) if (call && typeof call.id === "string") toolCalls.set(call.id, call);
    }

    type Resolved =
      | { kind: "existing"; candidate: LedgerCandidate; id: string; hash: string; row?: LineageRow; keepHash: boolean; currentHash?: string }
      | { kind: "insert"; candidate: LedgerCandidate; id: string; hash: string; adopted: boolean; edit: boolean };
    const resolved: Resolved[] = [];
    const seenIds = new Set<string>();
    let adopted = 0;
    for (let index = 0; index < candidates.length; index += 1) {
      const candidate = candidates[index]!;
      const hash = hashes[index]!;
      const id = typeof candidate.message.id === "string" && candidate.message.id.length > 0 && candidate.message.id.length <= 128 ? candidate.message.id : undefined;
      const duplicate = id !== undefined && seenIds.has(id);
      if (id) seenIds.add(id);
      if (candidate.kind === "runtime") {
        const row = id && !duplicate ? lineageById.get(id) ?? undefined : undefined;
        const elsewhereRow = id && !duplicate && !row ? elsewhere.get(id) : undefined;
        if (row && row.hash === hash) { resolved.push({ kind: "existing", candidate, id: row.id, hash, row, keepHash: false }); continue; }
        if (elsewhereRow && elsewhereRow.sessionId === input.sessionId && elsewhereRow.hash === hash) { resolved.push({ kind: "existing", candidate, id: id!, hash, keepHash: false }); continue; }
        const same = runtimeByHash.get(hash);
        if (same) { resolved.push({ kind: "existing", candidate, id: same, hash, keepHash: false }); continue; }
        resolved.push({ kind: "insert", candidate, id: createSortableId("m"), hash, adopted: false, edit: false });
        continue;
      }
      if (!id) { resolved.push({ kind: "insert", candidate, id: createSortableId("m"), hash, adopted: false, edit: false }); continue; }
      if (duplicate) { adopted += 1; resolved.push({ kind: "insert", candidate, id: createSortableId("m"), hash, adopted: true, edit: false }); continue; }
      const row = lineageById.get(id);
      if (row && row.origin !== "runtime") {
        if (row.hash === hash) { resolved.push({ kind: "existing", candidate, id, hash, row, keepHash: false }); continue; }
        if (candidate.message.derivedFrom) { resolved.push({ kind: "existing", candidate, id, hash: row.hash, row, keepHash: true, currentHash: hash }); continue; }
        // 런타임 표시(`interrupted`)만 바뀐 같은 답은 편집이 아니다(리뷰 권장 8) — 원장은 처음 기록한 원문을 그대로 둔다.
        if (candidate.message.interrupted && contentHash(encodeCanonical(canonicalize({ ...candidate.message, interrupted: undefined }))) === row.hash) {
          resolved.push({ kind: "existing", candidate, id, hash: row.hash, row, keepHash: true, currentHash: hash });
          continue;
        }
        resolved.push({ kind: "insert", candidate, id: createSortableId("m"), hash, adopted: false, edit: true });
        continue;
      }
      const other = elsewhere.get(id);
      if (other || row) {
        // 이 프로젝트의 다른 세션 · 이 세션의 버려진 브랜치 — PK 충돌로 조용히 버려지지 않게 새 id(§8.3 표 밖의 경우).
        adopted += 1;
        resolved.push({ kind: "insert", candidate, id: createSortableId("m"), hash, adopted: true, edit: false });
        continue;
      }
      adopted += 1;
      resolved.push({ kind: "insert", candidate, id, hash, adopted: true, edit: false });
    }

    // 분기 판정 — runtime 행 제외, head 계보의 순서와 비교한다.
    const content = resolved.filter((entry) => entry.candidate.kind === "content");
    let prefix = 0;
    let lastSeq = Number.NEGATIVE_INFINITY;
    while (prefix < content.length) {
      const entry = content[prefix]!;
      if (entry.kind !== "existing" || !entry.row || entry.row.seq <= lastSeq) break;
      lastSeq = entry.row.seq;
      prefix += 1;
    }
    const prefixIds = new Set(content.slice(0, prefix).map((entry) => entry.id));
    const tailHasExisting = content.slice(prefix).some((entry) => entry.kind === "existing");
    const anyEdit = content.some((entry) => entry.kind === "insert" && entry.edit);
    const liveContent = lineage.filter((row) => row.origin !== "runtime" && row.viewState === "live");
    const disappearedTail = liveContent.filter((row) => row.seq > lastSeq && !prefixIds.has(row.id));
    const divergence = tailHasExisting || anyEdit || disappearedTail.length > 0;

    const maxLineageSeq = lineage.reduce((max, row) => Math.max(max, row.seq), state.branches.get(state.head)?.forkAfterSeq ?? 0);
    let newBranch: SyncPlan["newBranch"];
    let targetBranch = state.head;
    let nextSeq = maxLineageSeq + 1;
    let forkAfterSeq = Number.POSITIVE_INFINITY;
    if (divergence) {
      forkAfterSeq = prefix > 0 ? lastSeq : (liveContent.length > 0 ? Math.max(0, liveContent[0]!.seq - 1) : maxLineageSeq);
      let maxIndex = 0;
      for (const branchId of state.branches.keys()) {
        const match = /^b(\d+)$/.exec(branchId);
        if (match) maxIndex = Math.max(maxIndex, Number(match[1]));
      }
      const reason: BranchReason = anyEdit ? "edit" : input.branchHint ?? "divergence";
      newBranch = { id: `b${maxIndex + 1}`, parent: state.head, forkAfterSeq, reason };
      targetBranch = newBranch.id;
      nextSeq = forkAfterSeq + 1;
    }

    // 무엇을 넣고 무엇을 채우는가.
    const inserts: InsertRow[] = [];
    const assign: SyncPlan["assign"] = [];
    let contentIndex = 0;
    for (const entry of resolved) {
      const isContent = entry.candidate.kind === "content";
      const position = isContent ? contentIndex++ : -1;
      if (entry.kind === "existing" && (!divergence || !isContent || position < prefix)) {
        assign.push({ candidate: entry.candidate, id: entry.id, hash: entry.hash, keepHash: entry.keepHash, currentHash: entry.currentHash ?? entry.hash });
        continue;
      }
      // 분기 뒤의 기존 원소는 새 브랜치에 같은 id 로 둘 수 없다(PK) — 새 id + adopted.
      let id = entry.id;
      let isAdopted = entry.kind === "insert" ? entry.adopted : false;
      if (entry.kind === "existing") {
        id = createSortableId("m");
        isAdopted = true;
        adopted += 1;
      }
      const hash = entry.hash;
      const message = entry.candidate.message;
      const canonical = canonicalize(message);
      const storage = storedRepresentation(message, canonical, hash, {
        workspaceRoot: this.scope.root.canonicalRoot,
        platform: this.store.platform,
        toolCallFor: (toolCallId) => toolCalls.get(toolCallId),
      });
      const storedJson = encodeCanonical(storage.stored);
      inserts.push({
        candidate: entry.candidate,
        messageId: id,
        branchId: targetBranch,
        seq: nextSeq++,
        originalHash: hash,
        adopted: isAdopted,
        storedJson,
        contentSha256: contentHash(storedJson),
        sensitivity: storage.sensitivity,
        redacted: storage.redacted,
        rules: storage.rules,
        byteLength: Buffer.byteLength(storedJson, "utf8"),
      });
      assign.push({ candidate: entry.candidate, id, hash, keepHash: false, currentHash: hash });
    }

    // view_state — 앞쪽에서 빠진 live 행(압축 커밋 따라잡기)과 명시 제거는 compacted-out, view 에 돌아온 행은 live.
    const removed = new Set(input.removedByCompaction ?? []);
    const toCompactedOut: string[] = [];
    const toLive: string[] = [];
    const frontLimit = divergence ? forkAfterSeq : lastSeq;
    for (const row of lineage) {
      if (row.origin === "runtime") continue;
      if (prefixIds.has(row.id)) {
        if (row.viewState === "compacted-out") toLive.push(row.id);
        continue;
      }
      if (row.viewState === "live" && (removed.has(row.id) || row.seq < frontLimit)) toCompactedOut.push(row.id);
    }

    const finalEntries = assign.map((entry) => ({ id: entry.id, hash: entry.currentHash }));
    return {
      state,
      inserts,
      assign,
      toCompactedOut,
      toLive,
      ...(newBranch ? { newBranch } : {}),
      ensureRoot: !state.branches.has("b0"),
      confirmed: assign.length - inserts.length,
      total: candidates.length,
      digest: digestOf(finalEntries),
      adopted,
    };
  }

  /** ② 첫 배치 첫머리 — 프로젝트 · 세션 · 뿌리 브랜치 · 새 브랜치 행을 `ON CONFLICT DO NOTHING` 으로 보장(버전 불변). */
  private ensureRows(sessionId: string, plan: SyncPlan): void {
    const db = this.store.handle();
    const now = this.store.now();
    db.prepare("INSERT INTO projects(project_id, canonical_root, display_name, created_at) VALUES (?, ?, ?, ?) ON CONFLICT(project_id) DO NOTHING")
      .run(this.projectId, this.scope.root.canonicalRoot, this.scope.displayName, now);
    db.prepare("INSERT INTO sessions(project_id, session_id, created_at, updated_at) VALUES (?, ?, ?, ?) ON CONFLICT(project_id, session_id) DO NOTHING")
      .run(this.projectId, sessionId, now, now);
    db.prepare("INSERT INTO branches(project_id, session_id, branch_id, parent_branch_id, fork_after_seq, reason, created_at) VALUES (?, ?, 'b0', NULL, NULL, 'root', ?) ON CONFLICT DO NOTHING")
      .run(this.projectId, sessionId, now);
    if (plan.newBranch) {
      db.prepare("INSERT INTO branches(project_id, session_id, branch_id, parent_branch_id, fork_after_seq, reason, created_at) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING")
        .run(this.projectId, sessionId, plan.newBranch.id, plan.newBranch.parent, plan.newBranch.forkAfterSeq, plan.newBranch.reason, now);
    }
  }

  private insertRow(sessionId: string, row: InsertRow, runId: string | undefined): void {
    const db = this.store.handle();
    const now = this.store.now();
    if (row.blobSha256) this.store.blobs.registerBlobRow(row.blobSha256, row.byteLength);
    const message = row.candidate.message;
    db.prepare(
      "INSERT INTO messages(project_id, message_id, session_id, branch_id, seq, role, origin, canonical_json, blob_sha256, content_sha256, original_sha256, "
      + "redacted, redaction_rules, sensitivity, byte_length, tool_call_id, run_id, view_state, adopted, index_state, created_at) "
      + "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'live', ?, ?, ?) ON CONFLICT(project_id, message_id) DO NOTHING",
    ).run(
      this.projectId, row.messageId, sessionId, row.branchId, row.seq, message.role, row.candidate.origin,
      row.blobSha256 ? null : row.storedJson, row.blobSha256 ?? null, row.contentSha256, row.originalHash,
      row.redacted ? 1 : 0, row.rules.length > 0 ? row.rules.join(",") : null, row.sensitivity, row.byteLength,
      typeof message.toolCallId === "string" ? message.toolCallId : null, runId ?? null, row.adopted ? 1 : 0,
      initialIndexState(message.role, row.sensitivity), now,
    );
  }

  /** ③ — CAS 로 버전을 올린다(바뀐 것이 없으면 그대로). 돌려주는 값은 그 뒤의 버전. */
  private commit(sessionId: string, plan: SyncPlan, changed: boolean): number {
    const db = this.store.handle();
    const current = db.prepare("SELECT version FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId);
    const expected = plan.state.exists ? plan.state.version : 0;
    const actual = current ? Number(current.version) || 0 : 0;
    if (!current || actual !== expected) throw new ContextStoreError("SESSION_VERSION_CONFLICT");
    for (const group of chunks(plan.toCompactedOut, ID_QUERY_CHUNK)) {
      db.prepare(`UPDATE messages SET view_state = 'compacted-out' WHERE project_id = ? AND session_id = ? AND message_id IN (${group.map(() => "?").join(",")})`)
        .run(this.projectId, sessionId, ...group);
    }
    for (const group of chunks(plan.toLive, ID_QUERY_CHUNK)) {
      db.prepare(`UPDATE messages SET view_state = 'live' WHERE project_id = ? AND session_id = ? AND message_id IN (${group.map(() => "?").join(",")})`)
        .run(this.projectId, sessionId, ...group);
    }
    const head = plan.newBranch?.id ?? plan.state.head;
    const result = db.prepare(
      `UPDATE sessions SET head_branch = ?, ledger_synced_through = ?, view_digest = ?, updated_at = ?${changed ? ", version = version + 1" : ""} `
      + "WHERE project_id = ? AND session_id = ? AND version = ?",
    ).run(head, plan.total, plan.digest, this.store.now(), this.projectId, sessionId, expected);
    if (Number(result.changes) !== 1) throw new ContextStoreError("SESSION_VERSION_CONFLICT");
    return changed ? expected + 1 : expected;
  }

  async recordLedgerGap(input: { sessionId: string; missing: number; reason: string }): Promise<void> {
    try {
      const missing = Math.max(0, Math.floor(input.missing));
      const reason = /^[a-z-]{1,40}$/.test(input.reason) ? input.reason : "unknown";
      await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
        this.store.handle().prepare(
          "INSERT INTO metrics(project_id, session_id, operation, success, detail_json, created_at) VALUES (?, ?, 'ledger-gap', 0, ?, ?)",
        ).run(this.projectId, input.sessionId, JSON.stringify({ missing, reason }), this.store.now());
      }, SHORT_BEGIN_WAIT));
    } catch {
      // 최선의 노력 — 기록 실패를 실패로 보고하지 않는다(상태 사건은 호출자가 이미 냈다).
    }
  }

  async recordRunLag(input: { sessionId: string; lag: number }): Promise<{ lag: number; lagRuns: number } | undefined> {
    try {
      const lag = Math.max(0, Math.floor(input.lag));
      return await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
        const db = this.store.handle();
        const row = db.prepare("SELECT ledger_lag, ledger_lag_runs FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, input.sessionId);
        if (!row) return undefined;
        const previous = Number(row.ledger_lag) || 0;
        const previousRuns = Number(row.ledger_lag_runs) || 0;
        const lagRuns = lag > 0 && lag >= previous ? previousRuns + 1 : 0;
        db.prepare("UPDATE sessions SET ledger_lag = ?, ledger_lag_runs = ? WHERE project_id = ? AND session_id = ?").run(lag, lagRuns, this.projectId, input.sessionId);
        return { lag, lagRuns };
      }, SHORT_BEGIN_WAIT));
    } catch {
      return undefined;
    }
  }

  // ── 조회(§8.4) ──────────────────────────────────────────────────────────

  /** 한 메시지 — 해시 검증 포함. 이전 세대를 가리키는 포인터면 `STORE_GENERATION_CHANGED`. */
  async get(scope: ProjectScope, messageId: string, options: { pointerGeneration?: number } = {}): Promise<LedgerMessage | ArtifactError> {
    this.assertScope(scope);
    if (options.pointerGeneration !== undefined && options.pointerGeneration < this.store.generation) {
      const quarantined = this.store.quarantinedFiles[this.store.quarantinedFiles.length - 1];
      return { error: "STORE_GENERATION_CHANGED", messageId, detail: `kept in a quarantined earlier store (cannot be restored)${quarantined ? ` — ${quarantined}` : ""}` };
    }
    if (typeof messageId !== "string" || messageId.length === 0 || messageId.length > 128) return { error: "ARTIFACT_NOT_FOUND", messageId: String(messageId) };
    const row = await withStoreRetry(() => this.store.handle().prepare("SELECT * FROM messages WHERE project_id = ? AND message_id = ?").get(scope.projectId, messageId));
    if (!row) return { error: "ARTIFACT_NOT_FOUND", messageId };
    return this.toLedgerMessage(row);
  }

  private async toLedgerMessage(row: Record<string, unknown>): Promise<LedgerMessage | ArtifactError> {
    const messageId = String(row.message_id);
    let encoded: string;
    if (typeof row.canonical_json === "string") {
      encoded = row.canonical_json;
    } else {
      try {
        encoded = new TextDecoder().decode(await this.store.blobs.getVerified(String(row.blob_sha256)));
      } catch (error) {
        return { error: error instanceof ContextStoreError && error.code === "ARTIFACT_HASH_MISMATCH" ? "ARTIFACT_HASH_MISMATCH" : "ARTIFACT_NOT_FOUND", messageId };
      }
    }
    if (contentHash(encoded) !== String(row.content_sha256)) return { error: "ARTIFACT_HASH_MISMATCH", messageId };
    const decoded = decodeCanonical(encoded);
    if (!decoded) return { error: "ARTIFACT_HASH_MISMATCH", messageId };
    const sensitivity = String(row.sensitivity) as MessageSensitivity;
    const redacted = Number(row.redacted) === 1;
    const rulesText = typeof row.redaction_rules === "string" ? row.redaction_rules : "";
    const unavailableReason: LedgerMessage["unavailableReason"] = rulesText.split(",").includes(ORPHAN_TOOL_RESULT_RULES_VERSION)
      ? "read-only-archive"
      : sensitivity === "restricted"
        ? "sensitive-placeholder"
        : redacted ? "redacted" : decoded.images?.length ? "image-bytes-not-kept" : undefined;
    return {
      messageId,
      sessionId: String(row.session_id),
      branchId: String(row.branch_id),
      seq: Number(row.seq),
      role: decoded.role,
      origin: String(row.origin) as MessageOrigin,
      content: decoded.content,
      ...(decoded.toolCallId !== undefined ? { toolCallId: decoded.toolCallId } : {}),
      ...(decoded.toolCalls ? { toolCalls: decoded.toolCalls } : {}),
      ...(decoded.images ? { images: decoded.images } : {}),
      ...(decoded.interrupted ? { interrupted: true as const } : {}),
      contentSha256: String(row.content_sha256),
      originalSha256: String(row.original_sha256),
      redacted,
      ...(typeof row.redaction_rules === "string" ? { redactionRules: row.redaction_rules } : {}),
      sensitivity,
      byteLength: Number(row.byte_length),
      viewState: String(row.view_state) as MessageViewState,
      adopted: Number(row.adopted) === 1,
      createdAt: String(row.created_at),
      restoreCapable: unavailableReason === undefined,
      ...(unavailableReason ? { unavailableReason } : {}),
    };
  }

  /** 한 브랜치의 seq 범위(그 브랜치에 기록된 행만). 검증하지 못한 행은 빠진다. */
  async range(scope: ProjectScope, sessionId: string, branchId: string, fromSeq: number, toSeq: number): Promise<LedgerMessage[]> {
    this.assertScope(scope);
    const rows = await withStoreRetry(() => this.store.handle().prepare(
      "SELECT * FROM messages WHERE project_id = ? AND session_id = ? AND branch_id = ? AND seq >= ? AND seq <= ? ORDER BY seq LIMIT 1000",
    ).all(scope.projectId, sessionId, branchId, Math.floor(fromSeq), Math.floor(toSeq)));
    const out: LedgerMessage[] = [];
    for (const row of rows) {
      const message = await this.toLedgerMessage(row);
      if (!("error" in message)) out.push(message);
    }
    return out;
  }

  /** 세션의 브랜치들(부모 · 분기점 · 사유 · head 여부). */
  async lineage(scope: ProjectScope, sessionId: string): Promise<BranchInfo[]> {
    this.assertScope(scope);
    return withStoreRetry(() => {
      const db = this.store.handle();
      const session = db.prepare("SELECT head_branch FROM sessions WHERE project_id = ? AND session_id = ?").get(scope.projectId, sessionId);
      const head = session ? String(session.head_branch) : undefined;
      return db.prepare(
        "SELECT b.branch_id, b.parent_branch_id, b.fork_after_seq, b.reason, b.created_at, "
        + "(SELECT COUNT(*) FROM messages m WHERE m.project_id = b.project_id AND m.session_id = b.session_id AND m.branch_id = b.branch_id) AS n "
        + "FROM branches b WHERE b.project_id = ? AND b.session_id = ? ORDER BY b.created_at, b.branch_id",
      ).all(scope.projectId, sessionId).map((row) => ({
        branchId: String(row.branch_id),
        ...(typeof row.parent_branch_id === "string" ? { parentBranchId: row.parent_branch_id } : {}),
        ...(row.fork_after_seq !== null && row.fork_after_seq !== undefined ? { forkAfterSeq: Number(row.fork_after_seq) } : {}),
        reason: String(row.reason) as BranchReason,
        createdAt: String(row.created_at),
        head: String(row.branch_id) === head,
        messages: Number(row.n) || 0,
      }));
    });
  }

  async stats(scope: ProjectScope, sessionId?: string): Promise<LedgerStats> {
    this.assertScope(scope);
    return withStoreRetry(() => {
      const db = this.store.handle();
      const where = sessionId ? "project_id = ? AND session_id = ?" : "project_id = ?";
      const params = sessionId ? [scope.projectId, sessionId] : [scope.projectId];
      const messages = db.prepare(`SELECT COUNT(*) AS n, COALESCE(SUM(byte_length), 0) AS bytes FROM messages WHERE ${where}`).get(...params);
      const branches = db.prepare(`SELECT COUNT(*) AS n FROM branches WHERE ${where}`).get(...params);
      const lag = db.prepare(`SELECT COALESCE(SUM(ledger_lag), 0) AS lag FROM sessions WHERE ${where}`).get(...params);
      return {
        messages: Number(messages?.n) || 0,
        bytes: Number(messages?.bytes) || 0,
        branches: Number(branches?.n) || 0,
        lag: Number(lag?.lag) || 0,
      };
    });
  }

  /** 이 프로젝트에서 두 run 이상 줄지 않은 원장 지연(doctor · §8.3). */
  async laggingSessions(scope: ProjectScope): Promise<Array<{ sessionId: string; lag: number; runs: number }>> {
    this.assertScope(scope);
    return withStoreRetry(() => this.store.handle().prepare(
      "SELECT session_id, ledger_lag, ledger_lag_runs FROM sessions WHERE project_id = ? AND ledger_lag_runs >= 2 ORDER BY updated_at DESC LIMIT 20",
    ).all(scope.projectId).map((row) => ({ sessionId: String(row.session_id), lag: Number(row.ledger_lag) || 0, runs: Number(row.ledger_lag_runs) || 0 })));
  }
}

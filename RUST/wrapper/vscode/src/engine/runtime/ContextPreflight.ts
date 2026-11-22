/*
 * 압축 사전 점검 — 공유 압축기(`compactMessages`)를 부르고 성공한 후보를 세션에 커밋한다.
 *
 * 로그 계약: 결과(`ContextPreflightResult.warning` · `result`)는 호출자가 상태 사건 · 게이지로 알린다. 요약 시도 수치만 원장 포트의 request 지표로 기록하며 실패는 무해하다. preCompact 훅은
 * 넘겨받은 `auxiliaryContextLoader` 를 압축기가 진행할 때만 부른다(Plan 167 리뷰 L-5).
 * Plan 168 §8.3: 컨텍스트 저장소가 켜져 있으면 압축 전(`pre-compaction`)과 커밋 뒤(`compaction-commit`) 원장 sync 를 한다. 압축 전 sync
 * 가 cold 구간 전부를 기록하지 못한 채 압축이 커밋되면 그 사실을 숨기지 않는다 — 요약 항목의 `ledgerComplete:false`, 호출자의
 * 상태 문구(`onLedgerStatus`) 1회, 저장소 `metrics` 의 `ledger-gap` 행(누락 수 · 사유 코드만). 저장소가 꺼져 있으면(기본) 이 갈래는
 * 아무것도 하지 않는다.
 */
import type { ContextWindowSettings, ServerProfile } from "../../config/schema.js";
import type { ChatMessage, ILLMProvider } from "../../providers/types.js";
import { DEFAULT_SCHEMA_TOKENS, estimateTextWeight, withoutRawArguments } from "./ContextBudgetPlanner.js";
import { compactMessages, type CompactionResult } from "./ContextCompactor.js";
import { isCapsuleSystemMessage, type ContinuityCapsuleV2, type ExtractiveAnchors } from "./ContinuityCapsule.js";
import type { CalibrationState } from "./TokenCalibration.js";
import type { SessionRecord, SessionSummary } from "./Session.js";
import { createId } from "./AtomicFile.js";
import type { SummaryRequestObserver } from "./SummaryRequestMetrics.js";
import { forgetWriteFreshness } from "../tools/WriteFreshnessMemory.js";
import { ledgerCandidates, type MessageLedgerPort, type SyncResult } from "../contextStore/MessageLedger.js";
import { ledgerGapMessage } from "../contextStore/ContextStoreHost.js";
import { FoldStageError, noteBlockInFlight, type FoldCommitInput, type FoldOutcome } from "../contextStore/CompressionLedger.js";
import { blockNotCommittedMessage, isBlockFoldPlan, planBlockCompaction, planCapsuleFallbackBlock, rememberBlockFailure, type BlockCompactionPort, type BlockFoldPlan } from "./BlockCompactor.js";

export interface ContextPreflightResult {
  tokenEstimate: number;
  compacted: boolean;
  warning?: string;
  /**
   * When compaction happens during a run, the local messages array used by the runtime
   * must be re-synchronized to match the new (smaller) session.messages. Callers should
   * replace their working array with this value when `compacted` is true.
   */
  messages: ChatMessage[];
  /** Full compaction outcome (Plan 120) for event/telemetry building. */
  result: CompactionResult;
  /**
   * Plan 172 §8.2: 수동 `/compact` 의 블록 커밋 — 단계 A 와 지역 반영(B 의 메모리 쪽)은 끝났고, 세션 파일 커밋(`commitSessionPatch`) 결과로 단계 C 를
   * 정한다(`Session.compact`). 자동 경로 · 블록 모드가 아니면 없다.
   */
  blockCommit?: BlockCommitHandle;
}

/** Plan 172: 수동 경로의 단계 C 손잡이. `finalize` 는 던지지 않는다 — 실패면 false(블록은 `pending` 으로 남아 다음 적재 때 조정된다). */
export interface BlockCommitHandle {
  pendingBlockIds: string[];
  finalize(outcome: FoldOutcome): Promise<boolean>;
  /** 단계 C 를 하지 못한 채 끝낼 때(맹목 저장마저 실패) — 블록은 `pending` 으로 남고 다음 적재의 조정이 세션 파일 기준으로 정한다. */
  release(): void;
}

// M-03: Incremental cache — maps message array reference length to the cumulative weight of
// the first N messages, so each call only scores newly-appended messages, not the full history.
// Messages are append-only within a run, so the cache stays valid as long as existing entries
// are not mutated. Keyed by the array reference so independent runs have independent caches.
const estimateCache = new WeakMap<ChatMessage[], { coveredLength: number; weightSoFar: number }>();

/**
 * M-03: incrementally cached message weight (no schema overhead) — each call on a growing array only
 * scores the newly-appended delta instead of rescanning the whole history. Shared by `estimateTokens`
 * (adds the schema overhead placeholder) and `runContextPreflight`'s precomputed weight, so the
 * compactor's hot per-prompt path benefits from the same cache the gauge display uses instead of
 * paying a second full O(n) scan.
 */
function cachedMessageWeight(messages: ChatMessage[]): number {
  const cached = estimateCache.get(messages);
  const startIdx = cached?.coveredLength ?? 0;
  let weight = cached?.weightSoFar ?? 0;
  for (let i = startIdx; i < messages.length; i++) {
    weight += estimateTextWeight(messages[i].content);
    if (messages[i].toolCalls && messages[i].toolCalls!.length > 0) weight += estimateTextWeight(JSON.stringify(withoutRawArguments(messages[i].toolCalls!)));
  }
  estimateCache.set(messages, { coveredLength: messages.length, weightSoFar: weight });
  return Math.ceil(weight);
}

/**
 * Estimate token count across all provider-visible content, including message.content and
 * message.toolCalls[].input, plus a flat tool-schema overhead placeholder. M-03: incrementally
 * cached so repeated calls on a growing array only score the delta.
 */
export function estimateTokens(messages: ChatMessage[]): number {
  return cachedMessageWeight(messages) + DEFAULT_SCHEMA_TOKENS;
}

/** Clear the estimate cache for a given messages array (call after compaction replaces the array). */
export function clearEstimateCache(messages: ChatMessage[]): void {
  estimateCache.delete(messages);
}

function sessionAnchors(session: SessionRecord | undefined): ExtractiveAnchors {
  return {
    goalId: session?.currentGoalId,
    planId: session?.currentPlanId,
    multiEditId: session?.currentMultiEditId,
    stopReason: session?.lastStopReason,
    mutationRevision: session?.mutationRevision,
  };
}

function latestCapsule(session: SessionRecord | undefined): ContinuityCapsuleV2 | undefined {
  if (!session) return undefined;
  for (let i = session.summaries.length - 1; i >= 0; i--) {
    const capsule = session.summaries[i].capsule;
    if (capsule) return capsule;
  }
  return undefined;
}

/** Append the v2 summary + advance session bookkeeping for a successfully validated compaction. Pure
 * mutation of the passed session object; callers are responsible for persisting it (invariant 5:
 * this is only called after CompactionResult validation already succeeded). */
export function recordCompactionSummary(session: SessionRecord, result: Extract<CompactionResult, { outcome: "compacted" }>, reason: string, extra: { ledgerComplete?: false; blockIds?: string[] } = {}): SessionSummary {
  const candidate = result.candidate;
  const summary: SessionSummary = {
    // Plan 168 §8.3: 원장 없이 진행한 압축(강등)만 표시한다 — 저장소가 꺼져 있으면 이 필드는 없다.
    ...(extra.ledgerComplete === false ? { ledgerComplete: false } : {}),
    // Plan 172 §11.3: 블록 모드 압축의 렌더 블록 ID — 블록 모드가 아니면 없다.
    ...(extra.blockIds && extra.blockIds.length > 0 ? { blockIds: [...extra.blockIds] } : {}),
    id: createId("summary"),
    createdAt: new Date().toISOString(),
    reason,
    text: `Context compaction (${candidate.strategy}): ${candidate.beforeTokens} -> ${candidate.afterTokens} tokens (target ${candidate.targetTokens}, window ${candidate.windowTokens}).`,
    schemaVersion: 2,
    strategy: candidate.strategy,
    beforeTokens: candidate.beforeTokens,
    afterTokens: candidate.afterTokens,
    targetTokens: candidate.targetTokens,
    sourceMessageCount: candidate.sourceMessageCount,
    retainedMessageCount: candidate.retainedMessageCount,
    windowSource: candidate.windowSource,
    tokenCountSource: candidate.tokenCountSource,
    tokenCountConfidence: candidate.tokenCountConfidence,
    capsule: candidate.capsule,
  };
  session.summaries.push(summary);
  const MAX_SUMMARIES = 20;
  if (session.summaries.length > MAX_SUMMARIES) session.summaries.splice(0, session.summaries.length - MAX_SUMMARIES);
  if (!session.compactedFrom?.includes(summary.id)) session.compactedFrom = [...(session.compactedFrom ?? []), summary.id];
  return summary;
}

export interface ContextPreflightOptions {
  /** Observes actual work, independently of commit success. Exceptions are harmless. */
  observeSummaryAttempt?: SummaryRequestObserver;
  reason?: string;
  lastInputTokens?: number;
  forceCompact?: boolean;
  profile: ServerProfile;
  effectiveModel?: string;
  maxOutputTokens: number;
  provider?: ILLMProvider;
  abortSignal?: AbortSignal;
  auxiliaryContext?: string[];
  /**
   * Plan 167 리뷰 L-5: preCompact hooks run lazily, only when the compaction actually proceeds (forwarded to compactMessages).
   * Prefer this over computing `auxiliaryContext` up front — a compaction that turns out not to be needed or is deferred by the
   * F-02 start conditions then runs no hooks.
   */
  auxiliaryContextLoader?: () => Promise<string[]>;
  /** Plan 121 §3.5: adaptive window bound learned from a context_overflow error (forwarded to compactMessages). */
  learnedMaxTokens?: number;
  /** Plan 167 F-05: window the server reported (`ServerCapabilityProbe`), forwarded to compactMessages. */
  serverWindowTokens?: number;
  /** Plan 167 F-04: learned token calibration for this model + tool schema, forwarded to compactMessages (F-02 start conditions). */
  calibration?: CalibrationState;
  /**
   * Plan 167 F-02: size right after the last compaction (estimate units). Absent → taken from the session's latest summary when
   * the working view still carries its capsule (a rewound view without the capsule counts as never compacted).
   */
  lastCompactionAfterTokens?: number;
  /**
   * Plan 168 §8.3: 원장 포트 — `compactMessages` 전에 `pre-compaction` sync(view 원소에 id 를 채워 후보가 물려받게), 커밋 뒤
   * `compaction-commit` sync(`removedByCompaction` 포함). 세션이 없는 호출은 원장 대상이 아니다.
   */
  ledger?: MessageLedgerPort;
  /**
   * 컨텍스트 저장소가 켜져 있다. `ledger` 가 없거나(배선 누락) 압축 전 sync 가 완전하지 않으면 그 압축은 원장 없이 진행한 강등으로
   * 기록한다 — 배선 누락을 조용히 통과시키지 않는다.
   */
  ledgerRequired?: boolean;
  /** 강등 문구를 내는 곳 — 호출자가 `context-store` 상태 사건으로 낸다(압축 1회당 1회). */
  onLedgerStatus?: (message: string) => void;
  /** 원장 행의 `run_id`. */
  runId?: string;
  /**
   * Plan 171 §6.3 · §7: 세션 이벤트 저널 포트 — 압축 커밋 **직전**(세션 반영 전) `pre-compact` 체크포인트(대기 주입)를 만들고, 커밋 뒤 capsule
   * 압축의 `compression_committed` 를 기록한다(블록 모드가 아닐 때 — 172). 일곱 진입점이 모두 넘긴다. 체크포인트 실패는 압축을 막지 않는다.
   */
  journal?: CompactionJournalPort;
  /** 저널이 켜져 있다 — `journal` 이 없으면(배선 누락 · 저장소 없음) 그 압축의 체크포인트 강등을 상태 문구로 남긴다. */
  journalRequired?: boolean;
  /**
   * Plan 172 §13: 블록 모드 포트 — `contextWindow.compaction.blocks=auto` 이고 저장소가 켜져 있을 때만 호스트가 넘긴다. 없으면 이 함수는 수정 전과
   * 같다(D-14). 있어도 활성 조건(저널 · 호스트 · 원장 완전 · 세션 파일)을 못 채우면 기존 capsule 경로로 강등한다.
   */
  blocks?: BlockCompactionPort;
  /** Plan 172 §8.2: 수동 `/compact` — 단계 C 를 `Session.compact` 가 세션 파일 커밋 결과로 정한다. */
  manual?: boolean;
}

/** `ContextPreflightOptions.journal` 이 받는 좁은 포트(Plan 171). */
export interface CompactionJournalPort {
  /** 압축 커밋 직전 — `pre-compact` 체크포인트(대기 주입). 던져도 압축은 계속된다. */
  checkpointBeforeCompaction(): Promise<void>;
  /** capsule 압축 커밋 뒤 — `compression_committed{method:'capsule', summaryId}`. */
  compressionCommitted(summaryId: string): void;
}

/** 저널이 켜져 있는데 포트가 없을 때의 문구(영어 원문, 한국어는 `runtimeMessages`). */
export const JOURNAL_NOT_WIRED_MESSAGE = "session journal: no checkpoint for this compaction (journal-not-wired)";

/**
 * 압축 전 원장 sync — 완전하지 않으면 누락 수와 사유 코드(`gap`)를 돌려준다(Plan 168 §8.3). 완전하면 그 sync 가 확정한 원장 버전(`version` — Plan 172
 * 블록 모드의 `expectedVersion`, Plan 168 §21.6 계약).
 */
async function syncBeforeCompaction(session: SessionRecord, messages: ChatMessage[], options: ContextPreflightOptions): Promise<{ gap?: { missing: number; reason: string }; version?: number }> {
  if (!options.ledger) return { gap: { missing: ledgerCandidates(messages).length, reason: "ledger-not-wired" } };
  let result: SyncResult | undefined;
  try {
    result = await options.ledger.sync({ sessionId: session.id, view: messages, reason: "pre-compaction", ...(options.runId ? { runId: options.runId } : {}) });
  } catch {
    result = undefined;
  }
  if (result?.complete) return { version: result.version };
  return { gap: { missing: result ? result.lag : ledgerCandidates(messages).length, reason: result?.skipped ?? "sync-failed" } };
}

/**
 * 커밋 뒤 원장 기록(Plan 168 §8.3). 압축 전 sync 가 완전했으면 후보 배열로 한 번 더 sync 하고 빠진 id 를 `compacted-out` 으로 넘긴다.
 * 완전하지 않았으면 강등이다 — cold 메시지가 작업 뷰에서 사라졌으므로 따라잡기가 불가능하다(영구 누락). 상태 문구 1회와
 * `ledger-gap` 지표를 남긴다. 어느 쪽도 실패를 던지지 않는다.
 */
async function recordLedgerAfterCommit(
  session: SessionRecord,
  candidate: ChatMessage[],
  inputIds: ReadonlySet<string>,
  gap: { missing: number; reason: string } | undefined,
  options: ContextPreflightOptions,
): Promise<void> {
  if (gap) {
    options.onLedgerStatus?.(ledgerGapMessage(gap.missing, gap.reason));
    await options.ledger?.recordLedgerGap?.({ sessionId: session.id, missing: gap.missing, reason: gap.reason }).catch(() => undefined);
    return;
  }
  if (!options.ledger) return;
  const kept = new Set(candidate.map((message) => message.id).filter((id): id is string => typeof id === "string"));
  const removedByCompaction = [...inputIds].filter((id) => !kept.has(id));
  try {
    await options.ledger.sync({ sessionId: session.id, view: candidate, reason: "compaction-commit", removedByCompaction, ...(options.runId ? { runId: options.runId } : {}) });
  } catch {
    // 커밋 뒤 sync 실패는 지연일 뿐이다 — 다음 sync 가 앞쪽에서 빠진 live 행을 compacted-out 으로 따라잡는다.
  }
}

function lastCompactionAfter(session: SessionRecord | undefined, messages: ChatMessage[]): number | undefined {
  const latest = session?.summaries[session.summaries.length - 1];
  if (latest?.afterTokens === undefined || !messages.some(isCapsuleSystemMessage)) return undefined;
  return latest.afterTokens;
}

/**
 * Plan 120: run the shared semantic compactor (prepare → validate) and, on a successful candidate,
 * commit it to `session` (single-process mutation — cross-process CAS is out of core scope; see Plan
 * 120 status note). Returns the working messages array the caller should adopt.
 */
export async function runContextPreflight(session: SessionRecord | undefined, messages: ChatMessage[], settings: ContextWindowSettings, options: ContextPreflightOptions): Promise<ContextPreflightResult> {
  // Plan 168 §8.3: 압축 전 sync — 압축이 **실제로 진행될 때만**(리뷰 Medium: 예전에는 반복마다 sync 했다). 압축기가 진행을 정한 자리에서
  // 부르고, 채운 id 를 작업 사본으로 옮긴다(`beforeProceed`).
  const ledgerActive = Boolean(session && (options.ledgerRequired || options.ledger));
  // 클로저 안에서 채운다 — 좁히기(undefined 로 고정)를 피하려고 단언으로 선언한다.
  // 기본은 **gap** 이다(재검토 R2): 훅이 던지거나(압축기가 삼킨다) 불리지 않은 채 커밋되면 원장이 완전하다는 증거가 없다 — 그 압축은
  // `ledgerComplete:false` + `ledger-gap` 으로 남긴다. sync 가 완전하다고 확인한 경우에만 undefined 로 바뀐다.
  let ledgerGap = (ledgerActive ? { missing: ledgerCandidates(messages).length, reason: "sync-failed" } : undefined) as { missing: number; reason: string } | undefined;
  let inputIds = undefined as Set<string> | undefined;
  let syncVersion = undefined as number | undefined;
  const beforeProceed = ledgerActive && session ? async () => {
    const synced = await syncBeforeCompaction(session, messages, options);
    ledgerGap = synced.gap;
    syncVersion = synced.version;
    inputIds = new Set(messages.map((message) => message.id).filter((id): id is string => typeof id === "string"));
  } : undefined;
  // Plan 172: 블록 모드 전략 — 포트가 있을 때만(blocks=auto · 저장소 켜짐). 없으면 압축기 요청이 수정 전과 같다(D-14).
  const blocksPort = session && options.blocks && ledgerActive ? options.blocks : undefined;
  const blockInput = blocksPort && session ? {
    port: blocksPort,
    sessionId: session.id,
    anchors: sessionAnchors(session),
    ...(options.provider && settings.compaction.mode === "semantic" ? { provider: options.provider } : {}),
    ...(options.effectiveModel ? { effectiveModel: options.effectiveModel } : {}),
    mode: settings.compaction.mode,
    timeoutMs: settings.compaction.timeoutMs,
    protectLastMessages: settings.compaction.protectLastMessages ?? 4,
    manual: options.manual === true,
    ...(options.runId ? { runId: options.runId } : {}),
    ledgerComplete: () => ledgerGap === undefined,
    syncVersion: () => syncVersion,
    ...(options.onLedgerStatus ? { onStatus: options.onLedgerStatus } : {}),
  } : undefined;
  const blockStrategy = blockInput ? (context: Parameters<typeof planBlockCompaction>[1]) => planBlockCompaction(blockInput, context) : undefined;
  // Plan 172 INV-02(G-11): 강등한 압축(capsule)의 원문을 블록으로 기록한다 — 블록 전략과 함께만(D-14).
  const blockFallback = blockInput
    ? (context: Parameters<typeof planBlockCompaction>[1], capsule: Parameters<typeof planCapsuleFallbackBlock>[2]) => planCapsuleFallbackBlock(blockInput, context, capsule)
    : undefined;
  const precomputedWeight = cachedMessageWeight(messages);
  let result = await compactMessages({
    messages,
    profile: options.profile,
    effectiveModel: options.effectiveModel,
    contextWindowSettings: settings,
    compactionSettings: settings.compaction,
    maxOutputTokens: options.maxOutputTokens,
    lastInputTokens: options.lastInputTokens,
    forceCompact: options.forceCompact,
    reason: options.reason ?? "context-preflight",
    anchors: sessionAnchors(session),
    previousCapsule: latestCapsule(session),
    auxiliaryContext: options.auxiliaryContext,
    auxiliaryContextLoader: options.auxiliaryContextLoader,
    ...(options.observeSummaryAttempt || options.ledger?.recordSummaryAttempt ? {
      observeSummaryAttempt: ((attempt) => {
        try { options.observeSummaryAttempt?.(attempt); } catch { /* Optional accounting. */ }
        if (session) { try { options.ledger?.recordSummaryAttempt?.({ sessionId: session.id, runId: options.runId, attempt }); } catch { /* Best effort. */ } }
      }) satisfies SummaryRequestObserver,
    } : {}),
    ...(beforeProceed ? { beforeProceed } : {}),
    ...(blockStrategy ? { blockStrategy } : {}),
    ...(blockFallback ? { blockFallback } : {}),
    provider: settings.compaction.mode === "semantic" ? options.provider : undefined,
    abortSignal: options.abortSignal,
    learnedMaxTokens: options.learnedMaxTokens,
    serverWindowTokens: options.serverWindowTokens,
    precomputedMessageWeight: precomputedWeight,
    calibration: options.calibration,
    lastCompactionAfterTokens: options.lastCompactionAfterTokens ?? lastCompactionAfter(session, messages),
  });

  if (result.outcome !== "compacted") {
    const warning =
      result.outcome === "blocked" && result.reason === "block-summary-rejected" ? "Context summary was rejected; the original working messages were kept. Continue without compacting or retry with a responding model." :
      // 어림이면 그렇다고 말한다 (BUG-104) — 글자 수 어림은 한국어를 넉넉하게 세서, 잰 값처럼 말하면 성공할 요청에 "실패할 수 있다" 가 단정처럼 읽힌다.
      result.outcome === "blocked" && result.tokenCountEstimated ? `Context compaction blocked (${result.reason}): ~${result.beforeTokens} tokens (estimated), target ${result.targetTokens}, window ${result.windowTokens}.` :
      result.outcome === "blocked" ? `Context compaction blocked (${result.reason}): ${result.beforeTokens} tokens, target ${result.targetTokens}, window ${result.windowTokens}.` :
      undefined;
    return { tokenEstimate: result.outcome === "cancelled" ? 0 : result.beforeTokens, compacted: false, warning, messages, result };
  }

  // Plan 172 §8.2: 블록 후보 — 단계 A(DB CAS · pending) 가 성공한 뒤에만 작업 뷰를 바꾼다.
  if (session && isBlockFoldPlan(result.candidate.block)) {
    const plan = result.candidate.block;
    const committed = await commitBlockFold(session, messages, result, plan, options);
    // G-11: 강등 압축을 블록으로 기록하지 못했으면(단계 A 거절) 그 capsule 압축은 그대로 적용한다(F2 — blocked 대신 진행). 원문은 미귀속으로 남아
    // 다음 블록 압축이 거둔다.
    if (committed.compacted || !plan.capsuleFallback) return committed;
    result = plan.capsuleFallback;
  }

  if (session) {
    // Plan 171 §6.3(F-17): 체크포인트는 훅이 아니라 여기서 — 압축이 확정된 뒤 · 세션 반영 전. 일곱 진입점 공통. 실패는 압축을 막지 않는다.
    if (options.journal) await options.journal.checkpointBeforeCompaction().catch(() => undefined);
    else if (options.journalRequired) options.onLedgerStatus?.(JOURNAL_NOT_WIRED_MESSAGE);
    session.messages.splice(0, session.messages.length, ...result.candidate.messages);
    const summary = recordCompactionSummary(session, result, options.reason ?? "context-preflight", ledgerGap ? { ledgerComplete: false } : {});
    try {
      options.journal?.compressionCommitted(summary.id);
    } catch {
      // 기록은 압축을 바꾸지 않는다.
    }
    // 압축으로 앞의 read_file 결과가 모델의 맥락에서 사라졌다 — 쓰기 신선도 가드의 "본 것" 도 잊는다 (종합 QA 2026-10-17, 검토 MEDIUM-1).
    // 모든 압축(실행 시작 · 실행 중 · 무응답 · 넘침 · 단계 경계 · /compact)이 이 함수를 지난다.
    // 이 대화가 **만든** 파일만 남긴다(`keepCreated`) — 통째로 잊자 압축 직후 자기가 만든 파일 넷이 차례로 막혀 단계가 멈췄다
    // (1.6.48 회귀, qa-b · qa-a 3/3). 이미 있던 파일은 고쳤어도 잊는다 — 일부만 본 사용자 파일의 통째 덮어쓰기가 통과하면 안 된다
    // (독립 검토 HIGH). 남긴 기억도 지문으로 비교하므로 그 사이 다른 손이 바꾼 파일은 여전히 막힌다.
    forgetWriteFreshness(session.id, { keepCreated: true });
    if (ledgerActive) await recordLedgerAfterCommit(session, result.candidate.messages, inputIds ?? new Set<string>(), ledgerGap, options);
  }
  clearEstimateCache(result.candidate.messages);
  return {
    tokenEstimate: result.candidate.beforeTokens,
    compacted: true,
    warning: `Auto-compacted context (${result.candidate.strategy}): ${result.candidate.beforeTokens} -> ${result.candidate.afterTokens} tokens.`,
    messages: result.candidate.messages,
    result,
  };
}

/**
 * Plan 172 §8.2 — 블록 후보의 세 단계. 단계 A(각 블록의 DB 버전 CAS · `pending` 기록)가 하나라도 성공해야 작업 뷰를 바꾼다(B). 자동 · 단계 경계는 여기서
 * 단계 C(`active · memory` + 사실 이벤트)까지 하고, 수동 `/compact` 는 `blockCommit` 을 돌려 `Session.compact` 가 세션 파일 커밋 결과로 C 를 정한다.
 * C 가 실패하면 지역 뷰를 `messages · summaries · compactedFrom` 만 되돌리고(쓰기 신선도는 C 가 끝난 뒤에만 잊으므로 되돌릴 것이 없다), 이미 활성이 된
 * 블록은 고아로 돌려 자식을 되살린다 — 미확정 렌더를 다음 요청에 쓰지 않는다(§8.5).
 */
async function commitBlockFold(
  session: SessionRecord,
  messages: ChatMessage[],
  result: Extract<CompactionResult, { outcome: "compacted" }>,
  plan: BlockFoldPlan,
  options: ContextPreflightOptions,
): Promise<ContextPreflightResult> {
  const candidate = result.candidate;
  const notCommitted = (code: string): ContextPreflightResult => ({
    tokenEstimate: candidate.beforeTokens,
    compacted: false,
    warning: blockNotCommittedMessage(code),
    messages,
    result: { outcome: "blocked", reason: `block-${code}`, beforeTokens: candidate.beforeTokens, windowTokens: candidate.windowTokens, targetTokens: candidate.targetTokens },
  });
  // 단계 A — 순서대로(T1 → 승격). 첫 블록이 실패하면 아무것도 바꾸지 않는다. 승격만 실패하면 T1 까지의 뷰를 쓴다.
  const staged: FoldCommitInput[] = [];
  let version = plan.folds[0]!.expectedVersion;
  for (const fold of plan.folds) {
    try {
      const done = plan.ledger.stageFold({ ...fold, expectedVersion: version });
      staged.push({ ...fold, expectedVersion: version, block: { ...fold.block, sessionFile: done.sessionFile } });
      version = done.version;
      noteBlockInFlight(fold.block.id, true);
    } catch (error) {
      if (staged.length === 0) {
        const code = error instanceof FoldStageError ? error.code : "store-error";
        // 독립 리뷰 F7: 같은 run 에서 같은 범위로 요약 모델을 다시 부르지 않게 사유를 기억한다(다음 압축은 모델 호출 없이 capsule 경로로).
        rememberBlockFailure(fold.block.ownerRunId ?? session.id, fold.block.sourceDigest, code);
        return notCommitted(code);
      }
      break;
    }
  }
  const index = staged.length - 1;
  const view = plan.views[index]!;
  const adopted: Extract<CompactionResult, { outcome: "compacted" }> = {
    outcome: "compacted",
    candidate: { ...candidate, messages: view, capsule: plan.capsules[index]!, afterTokens: plan.afterTokens[index]!, retainedMessageCount: view.length },
  };
  // Plan 171 §6.3: pre-compact 체크포인트 — 압축이 확정된 뒤 · 세션 반영 전(위치 불변).
  if (options.journal) await options.journal.checkpointBeforeCompaction().catch(() => undefined);
  else if (options.journalRequired) options.onLedgerStatus?.(JOURNAL_NOT_WIRED_MESSAGE);
  // 단계 B — 지역 뷰(되돌릴 사본을 쥔다).
  const saved = { messages: [...session.messages], summaries: [...session.summaries], compactedFrom: session.compactedFrom ? [...session.compactedFrom] : undefined };
  const rollback = (): void => {
    session.messages.splice(0, session.messages.length, ...saved.messages);
    session.summaries.splice(0, session.summaries.length, ...saved.summaries);
    if (saved.compactedFrom) session.compactedFrom = saved.compactedFrom;
    else delete session.compactedFrom;
  };
  session.messages.splice(0, session.messages.length, ...view);
  recordCompactionSummary(session, adopted, options.reason ?? "context-preflight", { blockIds: plan.renderIds[index]! });
  const blockIds = staged.map((fold) => fold.block.id);
  const finalize = async (outcome: FoldOutcome): Promise<boolean> => {
    try {
      for (const fold of staged) await plan.ledger.finalizeFold(fold, outcome, plan.journal);
      // §8.4: 쓰기 신선도는 단계 C 가 active 로 끝난 뒤에만 잊는다(잊기는 안전한 쪽이라 되돌리지 않는다).
      if (outcome.kind === "applied") forgetWriteFreshness(session.id, { keepCreated: true });
      return true;
    } catch {
      // 자동 경로: 지역 뷰를 되돌리므로 블록도 버린다. 수동 경로: 세션 파일이 이미 바뀌었다 — `pending` 으로 두고 다음 열기의 조정이 완료한다(§8.5).
      if (!options.manual) await plan.ledger.abandon(session.id, blockIds, plan.journal, "finalize-failed").catch(() => undefined);
      return false;
    } finally {
      for (const id of blockIds) noteBlockInFlight(id, false);
    }
  };
  const warning = `Auto-compacted context (${adopted.candidate.strategy}): ${adopted.candidate.beforeTokens} -> ${adopted.candidate.afterTokens} tokens.`;
  if (options.manual) {
    clearEstimateCache(view);
    const release = (): void => {
      for (const id of blockIds) noteBlockInFlight(id, false);
    };
    return { tokenEstimate: candidate.beforeTokens, compacted: true, warning, messages: view, result: adopted, blockCommit: { pendingBlockIds: blockIds, finalize, release } };
  }
  // 단계 C — 자동 · 단계 경계: `active · memory`(run 종료 저장이 성공하면 호스트가 `durable` 로 결합한다, §8.5).
  if (!(await finalize({ kind: "applied", durability: "memory" }))) {
    rollback();
    return notCommitted("finalize-failed");
  }
  clearEstimateCache(view);
  return { tokenEstimate: candidate.beforeTokens, compacted: true, warning, messages: view, result: adopted };
}

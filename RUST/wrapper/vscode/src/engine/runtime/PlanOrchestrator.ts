import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import * as path from "node:path";
import { classifyAndTokenizeShellFreeCommand } from "../tools/impls/Bash/ShellFreeCommand.js";
import { currentPlatform, holdsLiveChildHandle, killProcessTree, killWindowsDescendants, resolveShellCommand, resolveTokenizedCommand, shellExecExtraOptions, moduleNotFoundHint } from "../tools/impls/Bash/PlatformCommandRunner.js";
import type { RoundCounters, RuntimeEvent } from "./MessageTypes.js";
import { acceptRuntimeContinuation } from "./RuntimeContinuation.js";
import { PlanGraph } from "./PlanGraph.js";
import { NON_IMPLEMENTATION_TOOLS } from "./ImplementationTools.js";
import type { PlanGraphBackendStatus } from "./PlanGraphBackend.js";
import { PlanGraphCheckpointer } from "./PlanGraphCheckpointer.js";
import { validatePlanGraph } from "./PlanGraphNodes.js";
import { budgetContinuationLines, buildPlanPrompt } from "./PlanPrompt.js";
import { DEFAULT_PLAN_STEP_BUDGET, buildPlanRuntimeEvent, pushPlanEvent, type PhaseRecord, type PlanRecord, type PlanStore } from "./PlanStore.js";
import { failureFingerprint, recordPhaseRecoveryAttempt } from "./RecoveryLedger.js";
import { leaseLostFromSignal, leaseLostPauseMessage } from "./RunAdmissionCoordinator.js";
import { planPhaseRecoveryActions, planRecoveryCommandText, retryPhaseNeedsConfirmation } from "./PendingGate.js";
import { recordDriveRun, type DriveRecoveryLedger } from "./DriveRecoveryLedger.js";
import { evaluateVerifierOutput } from "./SemanticVerifier.js";
import type { ConversationRuntime } from "./ConversationRuntime.js";
import type { SessionRecord } from "./Session.js";
import { RUN_INTERRUPTION_MARKER_PREFIX } from "../../providers/MessageAdapter.js";
import { unansweredIfExpired, type UserQuestionHandler } from "../tools/UserQuestion.js";
import type { CompletionVerificationSettings, ContextWindowSettings, ServerProfile } from "../../config/schema.js";
import { captureCompletionBaseline, runConfiguredCompletionVerifier } from "./CompletionVerifier.js";
import { computePhaseBoundaryTelemetry, formatPhaseBoundaryTelemetry } from "./PhaseBoundaryTelemetry.js";
import { runContextPreflight } from "./ContextPreflight.js";
import { lookupKnownWindowBounds } from "./KnownWindowBounds.js";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import type { MutationCheckpointEvent } from "./ExecutionJournal.js";

/** Re-exported under the historical name; DEFAULT_PLAN_STEP_BUDGET (PlanStore) is the single source. */
export const MAX_PLAN_STEPS = DEFAULT_PLAN_STEP_BUDGET;
// Plan 108 (follow-up): grace window after the verifier's own timeout before the promise forcibly
// resolves even if the process tree has not fully exited — mirrors the bash tool's hard deadline.
const VERIFIER_HARD_DEADLINE_GRACE_MS = 10_000;
// L-01: Safety default for maxConsecutivePhasePauses when the plan record has no explicit cap.
export const DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES = 5;
/**
 * 진척 중에 반복 예산을 다 쓴 단계를 같은 단계 안에서 이어 가는 최대 횟수 (종합 QA 2026-10-17, 단계마다 멈춤).
 *
 * 설정 키로 만들지 않았다 — `plan.phaseMaxIterations` 가 이미 한 런의 크기를 정하고, 이 값은 "무한히 이어 가지 않는다" 는
 * 안전 상한일 뿐이다. 다 쓰면 지금처럼 멈추고 재개를 기다린다. 연장은 `consecutivePhasePauses` 를 쓰지 않는다(멈춤이 아니다).
 */
export const PHASE_BUDGET_MAX_EXTENSIONS = 3;

/**
 * 런타임이 도구별 호출 상한(`runtime.max*CallsPerRun`)으로 멈출 때 내는 문장 — `ConversationRuntime` 의 그 `error` 이벤트.
 * 라운드에서 센 것("in this phase")과 라운드 밖("in one run") 둘 다 (2026-10-21, D6).
 */
const TOOL_CALL_LIMIT_STOP = /^Tool "[^"]+" called \d+ times in (?:this phase|one run) \(limit \d+\); stopping to prevent a loop\./;
/**
 * 런타임이 test/build 실패 상한(명령별 5 · 진전 이후 15 · 단계 절대 60)으로 멈출 때 내는 문장 (2026-10-30, 사용자 보고).
 * 호출 상한과 달리 **진짜 실패**다 — 이어 가기 표시를 세우지 않고 변경 뒤 실패의 검토 게이트를 그대로 둔다. 문구만 원인을 말한다.
 */
const TEST_BUILD_LIMIT_STOP = /^Test\/build failures reached the limit: /;
/**
 * 진척 없이(파일 변경 없이) 반복 상한에 닿은 멈춤의 문장 머리 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015 · D-BUG-005).
 * 연속 멈춤 상한으로 계획이 끝날 때 그 원인을 다시 말하려고 계획 기록에서 이 머리를 찾는다 — 문장과 판독이 이 파일 안에 함께 있다.
 */
const NO_PROGRESS_ITERATION_PAUSE = /^Phase paused: the phase reached its iteration limit \(\d+ iterations, ([\w.]+)\) without changing any file/;

/**
 * 멈춘 단계에서 받는 회복 명령들을 한 줄로 — 문장 끝의 "Next: …" (2026-10-22 QA 후속). 명령은 `planPhaseRecoveryActions` 의 표를
 * 따른다 — 안내가 권한 명령을 엔진이 거절하는 일이 없게 한다(예전 CLI status 는 resume 을 권했는데 그 단계는 approve 만 받았다).
 */
function nextCommandsLine(phase: PhaseRecord | undefined): string {
  if (!phase) return "Next: /plan-execute resume";
  const actions = planPhaseRecoveryActions(phase);
  // 이미 변경한 단계의 retry-phase 는 확인(또는 force)이 필요하다고 함께 말한다 — 비대화형에서는 그대로 치면 거절된다 (review19 L-1).
  const confirm = retryPhaseNeedsConfirmation(phase);
  return `Next: ${actions.length > 0 ? actions.map((action) => planRecoveryCommandText(action, phase.id, confirm)).join(" | ") : "/plan-execute resume"}`;
}
/** Plan 101 (F-2): tools whose SUCCESS observes or coordinates but changes nothing — excluded from a
 * phase's "real work" evidence (toolSuccessCount). Mutating tools (write_file/edit_file/patch_file/
 * bash/lsp_rename/ast_grep_replace) and delegation tools (delegate_task/multi_agent/worker_task) stay
 * counted, as do unknown names (MCP/plugin tools) so third-party write tools are never mis-paused.
 * Includes Plan 99's ask_user_question (+ its provider alias spelling). */
/*
 * Plan 153 (§4-H): 이 목록은 여기 있었다. 목표 루프도 같은 답이 필요해져서
 * `ImplementationTools.ts` 로 옮겼다 — 복사하면 두 곳이 갈리고, 갈린 쪽은 조용히 틀린다.
 * `goal_progress` 가 공유 목록에 추가됐지만 그 도구는 goal-iteration 런에만 등록되므로
 * (`extraTools.ts:1105` — "goal_progress is goal-only") 계획 쪽 동작은 바뀌지 않는다.
 */
const DISABLED_COMPLETION_VERIFICATION: CompletionVerificationSettings = {
  enabled: false,
  command: undefined,
  scope: "full",
  mode: "no-regression",
  maxVerificationRetries: 2,
  timeoutMs: 180000,
};

/**
 * F-7 (Plan 104): classifies WHY a step() call left the plan paused, so a driving loop can tell a
 * transient hiccup worth auto-retrying apart from a stop that genuinely needs a human.
 * - "recoverable": empty/incomplete LLM turn, narration-only, decision restated its objective,
 *   identical text repeated across phases, verifier/completion-gate failure, or a thrown LLM-turn
 *   error. Retrying has a real chance of succeeding; maxConsecutivePhasePauses already bounds it.
 * - "user-gate": decisionPolicy="always"/"ask" (rejected or no handler), requireUserReviewBeforeNextPhase,
 *   no verifier configured (manual confirmation), or no ready phase available (dependency deadlock).
 *   These need a human decision or an explicit /plan-execute retry-phase — auto-resume must NOT retry.
 * - "budget": token budget exhausted.
 */
export type PlanPauseKind = "recoverable" | "user-gate" | "budget";

/**
 * Plan 119 (F-05): refines "recoverable" with whether an IMMEDIATE same-drive retry is actually worth
 * attempting, separate from whether a human needs to decide (that's still pauseKind).
 * - "retry-now": worth an immediate auto-retry (runPlanLoop's existing recoverable behavior).
 * - "retry-later": a provider-availability failure (e.g. first-token timeout) where an immediate
 *   resend would likely hit the same unavailable/overloaded backend again — pause instead and require
 *   an explicit resume (a deliberate action, not a blind loop) to open a new retry window.
 * - "user-gate" / "budget" / "none": mirror the pauseKind of the same name; "none" specifically means
 *   a user abort, which must not consume the pause cap.
 */
export type PlanRetryDisposition = "retry-now" | "retry-later" | "user-gate" | "budget" | "none";

export interface PlanStepResult {
  plan: PlanRecord;
  phase?: PhaseRecord;
  message: string;
  /** Set only when plan.status === "paused" this call. Absent for running/completed/failed. */
  pauseKind?: PlanPauseKind;
  /** Plan 119 (F-05): set alongside pauseKind for the LLM-turn pause branch; absent (defaults to
   * retry-now semantics) for older pause branches this plan did not change. */
  retryDisposition?: PlanRetryDisposition;
}

export interface PlanRuntimeFactoryContext {
  runId: string;
  mutationCheckpoint: (event: MutationCheckpointEvent) => Promise<void>;
  /** 이 런타임이 실행할 단계 (종합 QA 2026-10-17, P3-13) — 호스트가 단계마다 변경을 따로 담을 때 쓴다. */
  phaseId?: string;
  phaseTitle?: string;
}
export type PlanRuntimeFactory = (context?: PlanRuntimeFactoryContext) => Promise<{ runtime: ConversationRuntime; session: SessionRecord }>;

export interface PlanStepOptions {
  workspaceRoot?: string;
  emit?: (event: RuntimeEvent) => void;
  graphCheckpointPath?: string;
  graphBackend?: PlanGraphBackendStatus;
  /**
   * If false (default), a phase without a verifier command is paused for manual review
   * rather than being auto-completed. Set true only for legacy callers that intentionally
   * use plans as status trackers without execution semantics.
   */
  allowUnverifiedAutoComplete?: boolean;
  /**
   * Optional runtime factory. When provided, each phase runs an LLM turn with the plan
   * prompt before the verifier (or before manual review when no verifier is configured).
   */
  runtimeFactory?: PlanRuntimeFactory;
  /** Durable journal used to detect a process stop after a mutating tool succeeded. */
  executionJournal?: import("./ExecutionJournal.js").ExecutionJournal;
  /** Explicit `/plan-execute approve`; review checkpoints are never re-run by resume. */
  approveReview?: boolean;
  /** Abort signal forwarded from the host controller for slash-driven phase runs. */
  abortSignal?: AbortSignal;
  /** If true, pause the plan after each completed phase so the user can review before resuming. */
  requireUserReviewBeforeNextPhase?: boolean;
  /**
   * Governs how phases are completed.
   * - "auto" (default): accept when confidence >= decisionScoreThreshold.
   * - "ask": ask the user to confirm after the verifier passes.
   * - "always": pause before each phase completion, requiring explicit user review (most conservative).
   */
  decisionPolicy?: "auto" | "ask" | "always";
  /** Minimum confidence required for a semantic verifier pass (0–1). Default 0.65. */
  decisionScoreThreshold?: number;
  /** Optional question handler used when decisionPolicy="ask". */
  questionHandler?: UserQuestionHandler;
  /** Plan 99: allow phase runs to resolve genuinely ambiguous objectives via ask_user_question
   * (deep-interview during auto-run). Only set when a LIVE question handler exists — with the
   * auto-answer fallback handler the question would just echo its default back. */
  allowClarifyingQuestions?: boolean;
  /**
   * Model override forwarded to each phase LLM turn. Sourced from settings.plan.phaseModel
   * (or the deprecated plan.decompositionModel alias). Plan decomposition itself uses
   * a static template when llmDecomposition=false, so this only affects phase execution.
   */
  model?: string;
  /** When true, emit graph topology as a plan event after each phase completes. */
  graphTraceEvents?: boolean;
  /** Prefer this ready phase on the first step of an explicit phase-targeted resume. */
  preferredPhaseId?: string;
  /**
   * Plan 71 (I-1): when true, force tool calling on each program-phase run (and on the escalated
   * no-op retries) so narration-only models are pushed to act.
   */
  forceToolChoice?: boolean;
  /**
   * Plan 71 (I-2): number of escalated re-runs of a program phase that made zero tool calls, before
   * pausing it as a no-op. 0 keeps the legacy "pause immediately" behavior.
   */
  noToolRetryAttempts?: number;
  /** Optional project-wide completion gate that runs the canonical verifier before accepting phase completion. */
  completionVerification?: CompletionVerificationSettings;
  /**
   * Plan 121 §3.9: window inputs for phase-boundary compaction TELEMETRY (measurement only — no
   * compaction is triggered). When all three are present, a telemetry line is recorded at each
   * completed phase's boundary describing phase token usage, transcript growth, and the size a
   * phase-boundary compaction would target. Absent = telemetry skipped (backward compatible).
   */
  contextWindow?: ContextWindowSettings;
  activeProfile?: ServerProfile;
  maxOutputTokens?: number;
  /**
   * Plan 167 리뷰 M-10: 단계 경계 압축이 서버가 알린 창(계측 캐시)을 조회할 때 쓰는 키 저장소 — 캐시 키의 인증 지문만 계산한다.
   * 없으면 `anon` 키로 조회한다(키 없는 로컬 서버는 그대로 맞는다).
   */
  secrets?: ApiKeyStore;
  /**
   * Plan 123 F-05: the parent drive's shadow recovery ledger. When present, each genuine phase
   * re-drive (an escalated no-tool retry, a same-drive continuation, or a router failover surfaced in
   * the phase run's diagnostic) is counted here so the drive breakdown attributes plan-phase recovery
   * to the right bucket. §6.4 shadow — counting only, never blocks a retry.
   */
  driveLedger?: DriveRecoveryLedger;
}

export class PlanOrchestrator {
  // NA-2 (Plan 68): cross-phase identical-narration guard. A model that returns the SAME final text
  // for consecutive phases (without doing per-phase work) is looping; tracked across step() calls
  // within one drive (the orchestrator instance persists for the whole runPlanLoop).
  private lastPhaseFinalText: string | undefined;
  private repeatedPhaseTextCount = 0;
  /*
   * 품질 멈춤의 자동 재시도 상한 (QA1029 T1 후속).
   *
   * 런은 성공했지만 결과가 단계 요건을 못 채운 멈춤(서술만 · 검증 단계 전부 실패 · 도구 규약 비준수 · 결정 복창)은 retryDisposition
   * 이 비어 있어 runPlanLoop 가 연속 멈춤 상한(99)까지 즉시 다시 돌렸다 — REQUIRED_TOOL_NOT_USED(스텁 204 요청)와 같은 곱셈이다.
   * 같은 모델 · 같은 요청은 대개 같은 답을 낸다. 단계 · 갈래마다 한 번만 자동으로 다시 시도하고 두 번째부터 사람을 기다린다.
   * 드라이브(이 인스턴스) 안에서만 센다 — 사람이 재개하면 새 runPlanLoop = 새 인스턴스라 다시 한 번의 기회가 생긴다.
   */
  private readonly qualityPauseCounts = new Map<string, number>();

  private boundQualityPause(phaseId: string, shape: string): { retryDisposition?: PlanRetryDisposition; note: string } {
    const key = `${phaseId}\u0000${shape}`;
    const count = (this.qualityPauseCounts.get(key) ?? 0) + 1;
    this.qualityPauseCounts.set(key, count);
    return count <= 1
      ? { note: " Retrying once automatically." }
      : { retryDisposition: "retry-later", note: ` Not retrying automatically (same result ${count} times in this run) — resume with /plan-execute resume ${phaseId} after changing the model or the phase.` };
  }

  constructor(
    private readonly store: PlanStore,
    private readonly options: PlanStepOptions = {},
  ) {}

  async step(plan: PlanRecord): Promise<PlanStepResult> {
    this.warnGraphBackendFallback(plan);
    if (plan.status !== "running") {
      return { plan, message: `Plan is ${plan.status}.` };
    }
    const validation = validatePlanGraph(plan);
    if (!validation.ok) {
      plan.status = "failed";
      const reason = `Plan graph invalid: ${validation.issues.join("; ")}`;
      pushPlanEvent(plan, reason);
      this.emit(plan, undefined, "failed", reason);
      await this.store.save(plan);
      return { plan, message: reason };
    }
    plan.stepCount = (plan.stepCount ?? 0) + 1;
    const stepBudget = plan.stepBudget ?? MAX_PLAN_STEPS;
    if (plan.stepCount > stepBudget) {
      plan.status = "failed";
      pushPlanEvent(plan, `Plan exceeded step budget (${stepBudget}).`);
      this.emit(plan, undefined, "failed", "Plan exceeded step budget.");
      await this.store.save(plan);
      return { plan, message: "Plan exceeded step budget." };
    }
    // Token budget enforcement (informational when 0/undefined).
    if (plan.tokenBudget && plan.tokenBudget > 0 && (plan.tokensUsed ?? 0) >= plan.tokenBudget) {
      plan.status = "paused";
      pushPlanEvent(plan, `Plan paused: token budget exhausted (${plan.tokensUsed}/${plan.tokenBudget}).`);
      // 설정 키 · 다음 행동을 말한다 — 데스크톱의 마지막 답이 "Plan paused: token budget exhausted." 한 줄이었다 (2026-10-22 QA 후속, D-BUG-005).
      const budgetMessage = `Plan paused: token budget exhausted (${plan.tokensUsed ?? 0}/${plan.tokenBudget} tokens, plan.planTokenBudget) — an explicit resume extends the budget, or raise plan.planTokenBudget. Next: /plan-execute resume`;
      this.emit(plan, undefined, "paused", budgetMessage);
      await this.store.save(plan);
      return { plan, message: budgetMessage, pauseKind: "budget" };
    }
    // L-01: Consecutive phase pause cap — prevent endless pause loops when phases keep failing.
    // Apply the default cap when the plan record has no explicit limit so external step() loops
    // are always bounded even without explicit configuration.
    const effectivePauseCap = plan.maxConsecutivePhasePauses ?? DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES;
    if ((plan.consecutivePhasePauses ?? 0) >= effectivePauseCap) {
      plan.status = "failed";
      /*
       * 104회차: 이 자리만 다음 행동을 말하지 않았다. 다른 멈춤들은 명령을 정확히 찍어 준다
       * ("Use /plan-execute approve P2 …"). 그런데 상한 실패는 사용자가 가장 막막한 자리이고,
       * 실측으로 `/plan-execute resume` 이 이 상태를 되살린다는 것을 확인했다 — 그 사실이
       * 화면에 없어서 회복 방법이 없다고 읽혔다. 버튼이 닿지 않는 경로(CLI·로그·지원 번들)
       * 에서도 남아야 하므로 메시지 자체에 적는다.
       */
      /*
       * 멈춘 단계 · 원인 · 그 단계가 받는 명령을 말한다 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015). 예전 문장은 어느 단계가 왜 거듭
       * 멈췄는지 말하지 않았고 `retry-phase <phaseId>` 를 자리표시자로 남겼다. 단계를 모르면(기록이 없는 옛 계획) 예전 문장 그대로다.
       */
      const stuck = plan.phases.find((item) => item.id === plan.currentPhaseId && (item.status === "paused" || item.status === "failed"))
        ?? plan.phases.find((item) => item.status === "paused" || item.status === "failed");
      /*
       * 원인은 **가장 최근의 멈춤 흔적**에서만 읽는다 (rv20-3). 원인 문장은 `namesCause` 인 멈춤만 기록되므로 "Phase paused" 만 찾으면,
       * 이번 연속 구간의 멈춤이 기록되지 않는 종류(provider · tool 오류 등)일 때 지난 사이클의 반복 상한 문장을 원인으로 썼다.
       * 모든 ① 갈래 멈춤은 진단 줄("… empty/incomplete turn diagnostic")을, 다른 멈춤 갈래는 "Phase <id> paused…" 를 남긴다.
       */
      const lastPause = [...plan.events].reverse()
        .find((event) => /^Phase (?:paused\b|\S+ paused\b|\S+ empty\/incomplete turn diagnostic)/.test(event.message))?.message;
      const noProgressKey = lastPause?.match(NO_PROGRESS_ITERATION_PAUSE)?.[1];
      const capCounts = `(${plan.consecutivePhasePauses ?? 0}/${effectivePauseCap})`;
      const capMessage = !stuck
        ? "Plan failed: consecutive phase pauses cap reached. Use /plan-execute resume to continue, or /plan-execute retry-phase <phaseId> to redo one phase."
        : noProgressKey
          ? `Plan failed: consecutive phase pauses cap reached ${capCounts} at phase ${stuck.id} — it kept reaching its iteration limit (${noProgressKey}) without changing any file. Raise ${noProgressKey} or split the phase, then resume. ${nextCommandsLine(stuck)}`
          : `Plan failed: consecutive phase pauses cap reached ${capCounts} at phase ${stuck.id}. ${nextCommandsLine(stuck)}`;
      pushPlanEvent(plan, `Plan failed: consecutive phase pauses cap reached (${plan.consecutivePhasePauses}/${plan.maxConsecutivePhasePauses}).`);
      this.emit(plan, undefined, "failed", capMessage);
      await this.store.save(plan);
      return { plan, message: capMessage };
    }
    const graph = new PlanGraph(plan);
    const phase =
      (this.options.preferredPhaseId
        ? graph.readyPhases().find((candidate) => candidate.id === this.options.preferredPhaseId)
        : undefined) ??
      (this.options.graphBackend?.active === "langgraph" ? graph.criticalPathPhase() : graph.nextReadyPhase());
    if (!phase) {
      const incomplete = plan.phases.find((item) => item.status !== "completed" && item.status !== "skipped");
      plan.status = incomplete ? "paused" : "completed";
      if (!incomplete) plan.currentPhaseId = undefined;
      const message = incomplete ? "Plan paused; no ready phase is available." : "Plan completed.";
      pushPlanEvent(plan, message);
      this.emit(plan, undefined, plan.status, message);
      await this.store.save(plan);
      // No ready phase while phases remain is a dependency deadlock (e.g. blocked by a `failed` phase)
      // — retrying step() would hit the exact same state, so this is "user-gate" (needs /plan-execute
      // retry-phase), never auto-retried as "recoverable".
      return { plan, message: incomplete ? "No ready phase is available." : "Plan completed.", pauseKind: incomplete ? "user-gate" : undefined };
    }

    // Plan 106 (R-2): a phase paused via decisionPolicy="always" already finished its LLM turn
    // successfully — the pause is a pure review checkpoint (see the "always" branch below), not a
    // failure to retry. Since pauseKind="user-gate" is never auto-retried by runPlanLoop (only
    // "recoverable" is), the only way step() reaches this phase again is an explicit human resume —
    // which IS the review approval. Complete it directly instead of redoing (and re-pausing on) the
    // same work forever.
    if (phase.status === "paused" && phase.pendingReviewApproval && this.options.approveReview && (!this.options.preferredPhaseId || phase.id === this.options.preferredPhaseId)) {
      phase.status = "completed";
      phase.pendingReviewApproval = false;
      /*
       * Plan 153 §4-G: 승인을 **결정으로 남긴다.** 지금까지는 플래그를 내리고 한 문장을 적을
       * 뿐이라, 나중에 "무엇을 승인한 것이었나" 를 물으면 답할 수 없었다 — 30개 파일을 바꾼
       * phase 와 한 문단을 서술한 phase 가 똑같이 "review approved" 로 남는다.
       * 승인 시점에 **이미 있던** 증거를 그 자리에 함께 붙인다(새로 수집하지 않는다).
       */
      phase.approval = {
        decision: "approved",
        decidedAt: new Date().toISOString(),
        mutationCount: phase.workEvidence?.mutationCount,
        files: phase.workEvidence?.files?.slice(0, 5),
        passes: phase.passes,
      };
      plan.consecutivePhasePauses = 0;
      const approvedWhat = phase.workEvidence?.mutationCount
        ? ` (${phase.workEvidence.mutationCount} change(s)${phase.workEvidence.files?.length ? `: ${phase.workEvidence.files.slice(0, 3).join(", ")}` : ""})`
        : " (no recorded changes)";
      pushPlanEvent(plan, `Phase ${phase.id} completed: user review approved via /plan-execute approve${approvedWhat}.`);
      this.emit(plan, phase, "completed", "Phase completed: review approved.");
      await this.store.save(plan);
      return { plan, phase, message: "Phase completed: review approved." };
    }
    if (phase.status === "paused" && phase.pendingReviewApproval) {
      // Review is a terminal gate for the work that already ran. A bare resume must never clear the
      // marker and re-enter the LLM turn: that creates a review -> resume -> review fixed point and
      // can duplicate workspace edits. `/plan-execute approve` is the only command that completes
      // this checkpoint; `/plan-execute retry-phase` remains the explicit redo path.
      plan.status = "paused";
      const msg = `Phase ${phase.id} is waiting for review approval. Use /plan-execute approve ${phase.id} to accept it, or /plan-execute retry-phase ${phase.id} to redo it.`;
      pushPlanEvent(plan, msg);
      this.emit(plan, phase, "paused", msg);
      await this.store.save(plan);
      return { plan, phase, message: msg, pauseKind: "user-gate" };
    }
    // Plan 124 (R-04/V-04): a phase that mutated the workspace and THEN failed must not be blind-re-run
    // on resume (re-running would re-apply the same edit — the V-04 symptom). Route it to a review
    // checkpoint instead: surface the recorded work evidence and mark it approvable so the user verifies
    // the already-applied change and `/plan-execute approve`s it (the branch above then completes it),
    // or `retry-phase`s it to redo. Runs at most once — the failureAfterWork flag is cleared here, and
    // it never fires on a phase's first run (no workEvidence yet), so normal execution is unchanged.
    if (phase.workEvidence?.failureAfterWork) {
      phase.workEvidence = { ...phase.workEvidence, failureAfterWork: false };
      phase.pendingReviewApproval = true;
      phase.status = "paused";
      plan.status = "paused";
      const files = phase.workEvidence.files?.length ? ` (${phase.workEvidence.files.join(", ")})` : "";
      const msg = `Phase ${phase.id} already applied ${phase.workEvidence.mutationCount} change(s)${files} before the run failed — review the result then /plan-execute approve to accept it, or /plan-execute retry-phase ${phase.id} to redo it.`;
      pushPlanEvent(plan, msg);
      this.emit(plan, phase, "paused", msg);
      await this.store.save(plan);
      return { plan, phase, message: msg, pauseKind: "user-gate" };
    }
    // Transition paused phases back to running (they were paused by a prior failed LLM turn
    // or missing verifier; readyPhases() now includes them so they get a retry here).
    phase.status = "running";
    pushPlanEvent(plan, `Started phase ${phase.id}: ${phase.title}`);
    this.emit(plan, phase, "running", `Phase ${phase.title} started.`);
    const completionVerification = this.options.completionVerification ?? DISABLED_COMPLETION_VERIFICATION;
    if (completionVerification.enabled && completionVerification.mode === "no-regression" && !plan.completionVerificationBaseline) {
      const baseline = await captureCompletionBaseline(completionVerification, this.options.workspaceRoot ?? process.cwd());
      if (baseline) {
        plan.completionVerificationBaseline = baseline;
        pushPlanEvent(plan, `Completion verification baseline captured: ${baseline.command} (failed=${baseline.failed ?? "unknown"}, passed=${baseline.passed ?? "unknown"}).`);
        await this.store.save(plan);
      }
    }

    // Plan 121 §3.9: phase-boundary telemetry accumulators (measurement only). Provider-measured
    // input tokens of the phase's first/last LLM run proxy the transcript size at each boundary;
    // phaseLlmTokens is this phase's total input+output. Undefined when no LLM run happened.
    let phaseFirstInputTokens: number | undefined;
    let phaseLastInputTokens: number | undefined;
    let phaseLlmTokens = 0;
    // Plan 121 §3.9: the run's session, hoisted so an opt-in phase-boundary compaction can bound the
    // accumulated transcript at phase completion.
    let phaseSession: SessionRecord | undefined;
    // Plan 168 §8.3: 단계 런타임의 원장(저장소가 켜졌을 때만) — 아래 단계 경계 압축(다섯 번째 진입점)에 넘긴다.
    let phaseLedger: ReturnType<ConversationRuntime["contextLedger"]> = { required: false };

    // If a runtime factory is provided, run an LLM phase prompt before verifying.
    // This connects buildPlanPrompt() to real execution; without a factory the
    // orchestrator stays in legacy verifier-only mode.
    if (this.options.runtimeFactory) {
      const acceptanceSummary = phase.acceptance.length ? `\n  Acceptance: ${phase.acceptance.join(" / ")}` : "";
      const verifierSummary = phase.verifierCommand ? `\n  Verifier: ${phase.verifierCommand}` : "";
      this.emit(plan, phase, "running", `Task: ${phase.objective}${acceptanceSummary}${verifierSummary}`);
      let journalId: string | undefined;
      try {
        const runId = `plan:${plan.id}:${phase.id}:${Date.now()}`;
        journalId = this.options.executionJournal
          ? await this.options.executionJournal.begin({ scope: "plan", targetId: plan.id, sessionId: plan.sessionId, phaseId: phase.id })
          : undefined;
        const { runtime, session } = await this.options.runtimeFactory({
          runId,
          mutationCheckpoint: (event) => journalId ? this.options.executionJournal!.recordMutation(journalId, event) : Promise.resolve(),
          phaseId: phase.id,
          phaseTitle: phase.title,
        });
        phaseSession = session;
        phaseLedger = typeof runtime.contextLedger === "function" ? runtime.contextLedger() : { required: false };
        const basePhasePrompt = buildPlanPrompt(plan, phase, { includeEvents: true, allowClarifyingQuestions: this.options.allowClarifyingQuestions, workspaceRoot: this.options.workspaceRoot });
        // 재개 안내(`budgetExhausted`)는 위 프롬프트에 한 번 실렸다 — 지운다 (종합 QA 2026-10-17).
        // 연장 횟수(`budgetExtensions`)는 지우지 않는다 — 같은 드라이브에서 단계에 다시 들어와도 이어 세야 상한이 단계 단위로 선다
        // (검토 M-3). 새로 세는 것은 명시적 재개(`extendBudgetsForExplicitResume`) · retry-phase 뿐이다.
        phase.budgetExhausted = undefined;
        // Plan 71 (I-1/I-2): force tool calling on program phases, and re-run a narration-only program
        // phase with an escalated prompt before pausing it as a no-op.
        const forceProgramTool = (this.options.forceToolChoice ?? false) && phase.kind === "program";
        const maxNoToolRetries = phase.kind === "program" ? Math.max(0, this.options.noToolRetryAttempts ?? 0) : 0;
        // NA-1 (Plan 68): count tool activity during the phase run. A `program` phase that completes
        // its LLM turn with zero tool calls only described the work (narration) without doing it —
        // marking it complete is the "구현 안 됨 + 거짓 COMPLETE" bug. We gate completion on this below.
        // R-2 (Plan 74): completion is gated on toolSuccessCount (tools that SUCCEEDED), not toolCallCount
        // (tools that were merely attempted). A `tool-call` event fires BEFORE the tool runs, so a failed
        // edit_file (e.g. target file missing) still increments toolCallCount — counting that as "real
        // work" would falsely complete a phase that did nothing. Only `tool-result` (success) counts.
        let toolCallCount = 0;
        let toolSuccessCount = 0;
        // Plan 127 (D-01): failed tool calls, counted so a `verification` phase can tell "concluded by
        // reasoning" (nothing was run) apart from "every check I ran failed" (see the guard below).
        let toolErrorCount = 0;
        // QA1029 1.7.4 재검증 DESKTOP-R-004: 명령 결과의 종료 코드 — 실제로 0 을 본 수와 "모름"(`exitCodeUnknown`)인 수.
        let commandPassCount = 0;
        let commandExitUnknownCount = 0;
        // Plan 124 (R-04/V-03): the LAST explicit phase terminal signal the model reported this turn (via
        // the plan-phase-only phase_status tool), if any. Read after the run to route an already-satisfied
        // no-mutation phase to review instead of the "narrated but did nothing" failure pause.
        let phaseSignal: "already_satisfied" | "blocked" | undefined;
        // Plan 126 (S-04): the LAST tool failure this turn. A `tool_error` stop means the runtime spent a
        // tool's retry budget, not that the provider was unreachable — the pause message used to blame
        // "provider unavailable" and sent users to check their model configuration. Remember what
        // actually failed so the pause can name it.
        let lastToolFailure: { name: string; message: string } | undefined;
        let lastPermissionRefusal: { tool: string; reason: string } | undefined;
        // 이 시도에서 거부된 도구 수 — 거부가 있었던 런은 반복 예산 연장을 하지 않는다(사용자의 결정이다) (종합 QA 2026-10-17).
        let permissionRefusalCount = 0;
        /*
         * 이 라운드(step() 한 번)의 run() 호출이 **모두** 함께 세는 수 (2026-10-21, 사용자 요청 — "라운드당 반복 · 도구 호출 회수").
         * 첫 시도 · no-tool 재시도 · 이어 쓰기 · 반복 예산 연장 런이 같은 객체를 받는다. 예전에는 run() 마다 0 부터 세어 도구별 상한
         * (`runtime.max*CallsPerRun`) · 실패 예산이 연장 횟수만큼 커졌다(실측: glob 상한 5 에 한 단계 20회). 새 step() 은 새 라운드다 —
         * 다음 단계도, retry-now(같은 단계 즉시 재시도)도 새로 센다(결정 D3: 이어받으면 상한에 걸린 단계가 재시도 첫 호출에서 다시 멈춘다.
         * 무한 재시도는 consecutivePhasePauses · hardBound · phase.recovery 가 막는다). 반복 상한 자체는 run() 지역이다.
         */
        const roundCounters: RoundCounters = {
          toolCallCountByName: new Map(),
          toolFailureCountByName: new Map(),
          testBuildFailureTotal: 0,
          testBuildFailureAbsolute: 0,
          consecutiveToolFailures: 0,
          iterationsBefore: 0,
        };
        // 도구별 호출 상한으로 멈춘 run() 과 그 문장 — 상한 초과는 `tool-error` 가 아니라 `error` 이벤트라 lastToolFailure 가 비어,
        // 멈춤 문구가 "a tool kept failing" 으로 원인을 틀리게 말했다(D6). 그 run() 의 결과일 때만 쓴다(runId 로 묶는다).
        let lastCallLimitStop: { runId: string; message: string } | undefined;
        // test/build 실패 상한으로 멈춘 run() 과 그 문장 — 같은 이유로 runId 로 묶는다 (2026-10-30).
        let lastTestBuildLimitStop: { runId: string; message: string } | undefined;
        const forwardRuntimeEvent = (event: RuntimeEvent): void => {
          this.options.emit?.(event);
          if (event.type === "status") pushPlanEvent(plan, `[runtime] ${event.message}`);
          else if (event.type === "tool-call") { toolCallCount += 1; pushPlanEvent(plan, `[tool] ${event.name}`); }
          // Plan 101 (F-2), generalizing Plan 99's ask_user_question exclusion: only tools that can
          // CHANGE something count as implementation evidence. Read-only/meta successes (glob a few
          // files, read a file, update the todo list) used to satisfy the no-op guard below, so a
          // phase that only observed and then NARRATED "구현했습니다" auto-completed with zero file
          // changes — the "reported executed but nothing ran" field symptom. Unknown tool names
          // (MCP, plugins) still count, so real work through them is never mis-paused.
          else if (event.type === "tool-result") {
            if (!NON_IMPLEMENTATION_TOOLS.has(event.name)) toolSuccessCount += 1;
            const exit = commandExitOf(event.result);
            if (exit === "unknown") commandExitUnknownCount += 1;
            else if (exit === "pass") commandPassCount += 1;
            // Plan 124 (R-04/V-03): capture the explicit phase terminal signal (phase_status is registered
            // only for plan-phase runs, so this never fires for any other tool).
            if (event.name === "phase_status" && event.result && typeof event.result === "object") {
              const s = (event.result as { state?: unknown }).state;
              if (s === "already_satisfied" || s === "blocked") phaseSignal = s;
            }
          }
          // 예산 밖의 쓰기 신선도 거절은 실패가 아니다 — 세지도, "마지막 도구 실패" 로 인용하지도 않는다(다른 이유의 멈춤이 그 안내를
          // 원인처럼 말하게 된다). 계획 이벤트에는 남긴다 (종합 QA 2026-10-17, 1.6.48 회귀 · 검토 LOW-2).
          else if (event.type === "tool-error" && event.softBlock) pushPlanEvent(plan, `[tool-error] ${event.name}: ${event.message}`);
          else if (event.type === "tool-error") {
            toolErrorCount += 1;
            lastToolFailure = { name: event.name, message: event.message };
            pushPlanEvent(plan, `[tool-error] ${event.name}: ${event.message}`);
          }
          /*
           * QA v62: 거부를 따로 기억한다. 거부는 `tool_error` 로 멈추는데, 그 stopReason 의
           * 일시정지 문구가 "도구가 계속 실패했고 재시도 예산이 소진됐다" 였다 — 사용자를
           * 고장난 도구를 찾으러 보낸다. 실제로는 **분류기가 그 명령을 거절한 것**이고,
           * 고칠 것은 명령이나 권한 모드다. 런타임 자신도 같은 말을 한다: "A refusal is a
           * decision, not a tool failure — retrying will not change it."
           */
          else if (event.type === "permission-result" && !event.approved) {
            lastPermissionRefusal = { tool: event.tool, reason: event.reason };
            permissionRefusalCount += 1;
          }
          else if (event.type === "error") {
            pushPlanEvent(plan, `[error] ${event.message}`);
            if (TOOL_CALL_LIMIT_STOP.test(event.message)) lastCallLimitStop = { runId: event.runId, message: event.message };
            if (TEST_BUILD_LIMIT_STOP.test(event.message)) lastTestBuildLimitStop = { runId: event.runId, message: event.message };
          }
          // Plan 113 (F-3): promote runtime recovery attempts (idle-abort resend/compact) to plan
          // events so the VSIX plan card and CLI plan line show WHY the phase is waiting instead of
          // appearing frozen. Recovery events are rare (bounded per attempt), so no card spam.
          else if (event.type === "recovery") {
            pushPlanEvent(plan, `[recovery] ${event.errorSummary ?? "runtime recovery"}`);
            // F-09 (Plan 119): same builder as this.emit() so a recovery card carries the same
            // planId/phaseIndex/phaseCount/phases snapshot as every other event for this plan/phase —
            // a stable correlation key, not a differently-shaped card that could read as another plan.
            this.options.emit?.(buildPlanRuntimeEvent(plan, phase, "running", `Phase recovery: ${event.errorSummary ?? "runtime recovery"}`));
          }
        };
        let runResult!: Awaited<ReturnType<typeof runtime.run>>;
        let totalTurnTokens = 0;
        // F-5 (Plan 104): survives past the for-loop (its own `attempt` is loop-scoped) so the
        // empty/incomplete diagnostic below can report which retry attempt the pause happened on.
        let lastAttemptIndex = 0;
        // F-04 (Plan 119): accumulate this step() call's own provider/continuation attempts for the
        // phase's shared recovery ledger (see below), so the ledger reflects the true request count a
        // hardBound-counted "one step" can hide.
        let stepProviderAttempts = 0;
        let stepContinuationAttempts = 0;
        /*
         * 런 하나가 끝난 뒤 런타임이 청한 이어 쓰기(빈 응답 · 잘린 응답)를 받아들인다. 단계의 첫 런과 반복 예산 연장 런이 같은
         * 규칙을 쓴다 (종합 QA 2026-10-17, 검토 L-1 — 예전에는 첫 런에만 있었다). `successBaseline` 은 이 런이 시작할 때의
         * `toolSuccessCount` 다 — "도구를 성공시킨 뒤 조용히 끝남" 은 **이 런의** 도구 성공으로만 판정한다(검토 HIGH-1).
         */
        const acceptContinuations = async (successBaseline: number): Promise<void> => {
          const seenContinuationAttempts = new Map<string, number>();
          // F-04 (Plan 119): plan-phase continuation is capped tighter than the recovery hook's own
          // general-purpose 3-attempt budget (interactive chat auto-continue) — a clean empty/incomplete
          // response gets exactly one same-drive continuation here; a repeat beyond that is the shared
          // ledger's/runPlanLoop's job to pause on, not this loop's.
          const maxPhaseContinuationAttempts = 1;
          let phaseContinuationAttempts = 0;
          while (
            !runResult.success &&
            !this.options.abortSignal?.aborted &&
            // Plan 124 (F-06/RC-05): a run that already executed a tool SUCCESSFULLY and then returned
            // an empty response is a completion (Plan 75's tool-then-silent), not a turn needing a
            // summary continuation. Running one anyway risks the continuation failing (e.g. an oMLX
            // memory-guard 400) and OVERWRITING runResult, which would discard the real work as a
            // provider_error. Skip the continuation so the completion check below preserves the work.
            !(toolSuccessCount > successBaseline && runResult.stopReason === "empty_response") &&
            phaseContinuationAttempts < maxPhaseContinuationAttempts &&
            acceptRuntimeContinuation(runResult.continuation, seenContinuationAttempts)
          ) {
            phaseContinuationAttempts += 1;
            stepContinuationAttempts += 1;
            this.options.driveLedger?.record("phaseRetries"); // Plan 123 F-05: a same-drive phase continuation re-drive.
            const continuation = runResult.continuation!;
            pushPlanEvent(
              plan,
              `Phase ${phase.id} runtime continuation: ${continuation.kind} ${continuation.attempt}/${continuation.maxAttempts}`,
            );
            markInterruptedReplyBeforeRerun(session);
            runResult = await runtime.run(
              {
                prompt: continuation.prompt,
                sessionId: session.id,
                abortSignal: this.options.abortSignal,
                model: this.options.model,
                continuation,
                toolChoice: forceProgramTool ? "required" : undefined,
                roundCounters,
              },
              forwardRuntimeEvent,
            );
            stepProviderAttempts += runResult.diagnostic?.providerAttempts ?? 0;
            // Plan 123 (review fix): fold the whole continuation-run diagnostic too (see above).
            if (this.options.driveLedger) recordDriveRun(this.options.driveLedger, runResult);
            totalTurnTokens += (runResult.usage?.inputTokens ?? 0) + (runResult.usage?.outputTokens ?? 0);
            // Plan 121 §3.9 fix: use the END-OF-RUN input-token SNAPSHOT (RuntimeSummary.lastInputTokens),
            // NOT usage.inputTokens which is now the cumulative sum across iterations (it would grossly
            // inflate transcript size for a multi-iteration phase). Skip runs with no usage data so a
            // missing first turn does not pin the baseline to 0.
            if (phaseFirstInputTokens === undefined && runResult.lastInputTokens !== undefined) phaseFirstInputTokens = runResult.lastInputTokens;
            phaseLastInputTokens = runResult.lastInputTokens ?? phaseLastInputTokens;
          }
        };
        for (let attempt = 0; attempt <= maxNoToolRetries; attempt += 1) {
          lastAttemptIndex = attempt;
          if (this.options.abortSignal?.aborted) break;
          toolCallCount = 0;
          toolSuccessCount = 0; // per-attempt: did THIS attempt do real work (a tool that SUCCEEDED)?
          permissionRefusalCount = 0;
          const prompt = attempt === 0 ? basePhasePrompt : buildNoToolRetryPrompt(basePhasePrompt, attempt, maxNoToolRetries);
          if (attempt > 0) {
            pushPlanEvent(plan, `Phase ${phase.id} no-tool retry ${attempt}/${maxNoToolRetries}: re-prompting with a forced tool call.`);
            this.options.driveLedger?.record("phaseRetries"); // Plan 123 F-05: an escalated phase re-drive.
          }
          markInterruptedReplyBeforeRerun(session);
          runResult = await runtime.run(
            { prompt, sessionId: session.id, abortSignal: this.options.abortSignal, model: this.options.model, toolChoice: forceProgramTool ? "required" : undefined, roundCounters },
            forwardRuntimeEvent,
          );
          stepProviderAttempts += runResult.diagnostic?.providerAttempts ?? 0;
          // Plan 123 (review fix): fold the WHOLE phase-run diagnostic (providerRequests, idle/network
          // aborts, no-tool retries, tool-protocol repairs, router failovers) into the drive ledger —
          // not only routerCandidates. Previously plan-phase internal runs contributed nothing but
          // phaseRetries/routerCandidates, leaving the shadow data incomplete for §6.4 enforcement.
          if (this.options.driveLedger) recordDriveRun(this.options.driveLedger, runResult);
          totalTurnTokens += (runResult.usage?.inputTokens ?? 0) + (runResult.usage?.outputTokens ?? 0);
          // Plan 121 §3.9 fix: use the END-OF-RUN input-token SNAPSHOT (RuntimeSummary.lastInputTokens),
          // NOT usage.inputTokens which is now the cumulative sum across iterations (it would grossly
          // inflate transcript size for a multi-iteration phase). Skip runs with no usage data so a
          // missing first turn does not pin the baseline to 0.
          if (phaseFirstInputTokens === undefined && runResult.lastInputTokens !== undefined) phaseFirstInputTokens = runResult.lastInputTokens;
          phaseLastInputTokens = runResult.lastInputTokens ?? phaseLastInputTokens;
          // 시도마다 `toolSuccessCount` 를 0 부터 세므로 기준선은 0 이다.
          await acceptContinuations(0);
          pushPlanEvent(plan, `Phase ${phase.id} LLM turn: stopReason=${runResult.stopReason}${attempt > 0 ? ` (retry ${attempt})` : ""}`);
          // Retry conditions for the I-2 escalated-prompt loop:
          //   narrationOnly: model responded with text but called no tool (describes work without doing it).
          //   emptyNoTool:   model returned success=true but empty text AND no tool call — transient blank
          //                  response (context pressure, streaming hiccup) that is worth retrying.
          // A non-success run or a run that DID call a tool exits the loop immediately.
          const narrationOnly = runResult.success && runResult.text.trim().length > 0 && toolSuccessCount === 0;
          const emptyNoTool = runResult.success && runResult.text.trim().length === 0 && toolSuccessCount === 0;
          // Plan 124 (R-04/V-03): an explicit phase_status signal (already_satisfied/blocked) is a
          // DELIBERATE terminal state — do not burn no-tool retries re-prompting it to force a spurious
          // edit (a no-tool turn WITH the signal is not the narration-only failure the loop guards against).
          if (phaseSignal) break;
          if (!((narrationOnly || emptyNoTool) && attempt < maxNoToolRetries)) break;
        }
        /*
         * 진척 중에 반복 예산을 다 쓴 단계는 멈추지 않고 이어 간다 (종합 QA 2026-10-17, 사용자 보고 — 단계마다 멈춤).
         *
         * 실측: 문서 단계 하나가 도구 턴 13개 이상을 썼고(읽기 · 쓰기 · 검증 스크립트 · 쓰기 가드 재시도) 단계 상한은 12 였다.
         * 상한에 닿은 런은 아래에서 `failureAfterWork` → `retry-later` 가 되어 `runPlanLoop` 가 잇지 않으므로, 일을 하고 있던 단계가
         * 실패와 똑같이 멈췄다. 그 런이 **진척**(구현 도구 성공 — `NON_IMPLEMENTATION_TOOLS` 밖)을 냈고 거부가 없었으면, 같은
         * 런타임 · 같은 세션(모델이 앞 작업을 본다)으로 새 예산의 런을 하나 더 돌린다. 이미 바꾼 파일과 "다시 하지 말라" 를
         * 프롬프트에 싣는다. 사용자 중단 · tool_error · provider 오류 · 거부는 stopReason 이 다르거나 위 조건에서 빠진다.
         * 상한(`PHASE_BUDGET_MAX_EXTENSIONS`)을 다 쓰면 지금처럼 멈추되 원인을 말한다(아래 `budgetExhausted`). 무진척 반복은
         * 연장 조건(진척)에서 빠지므로 같은 실패 지문의 무한 반복이 되지 않는다.
         * 런타임을 새로 만들지 않으므로 데스크톱의 단계별 되돌리기 구간(`phaseMutationTracker` → `startPhase`)도 그대로다.
         *
         * 독립 검토 후속:
         * - M-2 진척은 "도구가 성공했다" 가 아니라 **변경이 확인됐다** 다 — 이 런이 단계의 변경 목록에 없던 경로를 바꿨거나,
         *   이미 바꾼 파일의 내용(해시)이 달라졌다. 읽기 전용 bash · MCP · 캐시된 반복 재생 · 같은 내용 덮어쓰기는 진척이 아니다.
         *   경로 없는 변경(bash 의 쓰기)은 확인할 수 없으므로 진척으로 세지 않는다 — 그런 단계는 예전처럼 멈춘다(결정).
         * - M-3 횟수는 `phase.budgetExtensions` 에 남아 같은 드라이브에서 다시 들어와도 이어 센다.
         * - HIGH-2 계획 토큰 예산에 닿으면 더 잇지 않는다. 단계 시작에서만 보던 검사를 연장 앞에서도 본다.
         * - L-1 `phase_status`(blocked · already_satisfied)를 낸 런은 잇지 않는다 — 그 신호를 처리하는 갈래로 간다.
         */
        let budgetExtensions = phase.budgetExtensions ?? 0;
        let phaseMutationCount = runResult.successfulMutationCount ?? 0;
        const phaseMutatedFiles = new Set(runResult.mutatedFiles ?? []);
        // 마지막 런이 연장 런이면 그 런이 시작할 때의 `toolSuccessCount` — 그 런 자신의 도구 성공만 보려고 둔다(HIGH-1).
        let extensionSuccessBaseline: number | undefined;
        // 첫 런: 단계의 변경 목록이 비어 있었으므로 바꾼 경로가 하나라도 있으면 새 경로다.
        let lastRunProgressed = permissionRefusalCount === 0 && phaseMutatedFiles.size > 0;
        let tokenBudgetReached = false;
        /*
         * 연장의 총량 상한 — 사용자의 runtime.maxIterations (종합 QA 2026-10-17, 1.6.48 회귀 측정 qa-b).
         *
         * 런 하나의 상한은 `min(runtime.maxIterations, plan.phaseMaxIterations)` 이고(`createRuntimeEnvironment`), 연장은 그 런을
         * 되풀이한다. 사용자 설정 999 · 500 에서 1.6.47 은 단계가 500 반복에서 멈췄는데 1.6.48 은 한 단계 안에서 최대 4×500 을
         * 쉬지 않고 돌았다 — "프롬프트당 최대 반복" 으로 정한 값을 단계 하나가 몇 배로 넘는 셈이다. 이제 처음 런 + 연장 런 반복
         * 합이 그 값을 넘지 않을 때만 잇는다(부분 예산은 런타임에 줄 수 없으므로 런 단위로 판단한다). 기본값(198 · 40)은
         * 40 × 4 = 160 이라 종전과 같다. 런타임이 값을 모르면(시험의 가짜 · 다른 조립) 횟수 상한만 본다.
         */
        const iterationCeiling = runtime.phaseIterationCeiling;
        let phaseIterationsUsed = runResult.iterations ?? 0;
        let iterationCeilingReached = false;
        while (
          runResult.stopReason === "max_iterations" &&
          lastRunProgressed &&
          phaseSignal === undefined &&
          budgetExtensions < PHASE_BUDGET_MAX_EXTENSIONS &&
          !this.options.abortSignal?.aborted
        ) {
          if (plan.tokenBudget && plan.tokenBudget > 0 && (plan.tokensUsed ?? 0) + totalTurnTokens >= plan.tokenBudget) {
            tokenBudgetReached = true;
            break;
          }
          if (iterationCeiling !== undefined && phaseIterationsUsed + (runResult.iterations ?? 0) > iterationCeiling) {
            iterationCeilingReached = true;
            break;
          }
          budgetExtensions += 1;
          phase.budgetExtensions = budgetExtensions;
          const budget = runResult.iterations ?? 0;
          const notice = `Phase ${phase.id}: iteration budget ${budget} reached with progress — continuing (extension ${budgetExtensions}/${PHASE_BUDGET_MAX_EXTENSIONS}).`;
          pushPlanEvent(plan, notice);
          this.emit(plan, phase, "running", notice);
          this.options.driveLedger?.record("phaseRetries"); // 검토 L-5: 연장도 같은 단계의 재구동이다.
          await this.store.save(plan);
          const digestRoot = this.options.workspaceRoot ?? process.cwd();
          // 이미 바꾼 파일(절대 경로)과 그 지문. 지문 상한을 넘은 파일은 "알던 경로" 이지만 비교 기준이 없다 (재검토 L-b).
          const knownBefore = new Set([...phaseMutatedFiles].map((file) => path.resolve(digestRoot, file)));
          const digestsBefore = await digestFiles(digestRoot, [...phaseMutatedFiles]);
          extensionSuccessBaseline = toolSuccessCount;
          const refusalsBefore = permissionRefusalCount;
          markInterruptedReplyBeforeRerun(session);
          runResult = await runtime.run(
            {
              prompt: buildBudgetExtensionPrompt(phase, budget, budgetExtensions, [...phaseMutatedFiles]),
              sessionId: session.id,
              abortSignal: this.options.abortSignal,
              model: this.options.model,
              toolChoice: forceProgramTool ? "required" : undefined,
              roundCounters,
            },
            forwardRuntimeEvent,
          );
          stepProviderAttempts += runResult.diagnostic?.providerAttempts ?? 0;
          if (this.options.driveLedger) recordDriveRun(this.options.driveLedger, runResult);
          totalTurnTokens += (runResult.usage?.inputTokens ?? 0) + (runResult.usage?.outputTokens ?? 0);
          if (phaseFirstInputTokens === undefined && runResult.lastInputTokens !== undefined) phaseFirstInputTokens = runResult.lastInputTokens;
          phaseLastInputTokens = runResult.lastInputTokens ?? phaseLastInputTokens;
          await acceptContinuations(extensionSuccessBaseline);
          phaseIterationsUsed += runResult.iterations ?? 0;
          const runFiles = runResult.mutatedFiles ?? [];
          const digestsAfter = await digestFiles(digestRoot, runFiles.filter((file) => digestsBefore.has(path.resolve(digestRoot, file))));
          // 진척: 처음 보는 경로이거나, 비교 기준이 있는 파일의 지문이 달라졌다. 기준이 없는(상한을 넘은) 알던 파일은 "모름" — 진척이 아니다.
          const changed = runFiles.some((file) => {
            const absolute = path.resolve(digestRoot, file);
            if (!knownBefore.has(absolute)) return true;
            if (!digestsBefore.has(absolute)) return false;
            return digestsAfter.get(absolute) !== digestsBefore.get(absolute);
          });
          phaseMutationCount += runResult.successfulMutationCount ?? 0;
          for (const file of runFiles) phaseMutatedFiles.add(file);
          lastRunProgressed = changed && permissionRefusalCount === refusalsBefore;
          pushPlanEvent(plan, `Phase ${phase.id} LLM turn: stopReason=${runResult.stopReason} (extension ${budgetExtensions})`);
        }
        // 이어 간 런들의 변경을 합친다 — 마지막 런만 보면 앞 런의 쓰기가 증거에서 빠져 재개가 같은 일을 다시 한다.
        if (budgetExtensions > 0) {
          runResult = {
            ...runResult,
            successfulMutationCount: phaseMutationCount,
            mutatedFiles: phaseMutatedFiles.size > 0 ? [...phaseMutatedFiles] : undefined,
            failureAfterWork: phaseMutationCount > 0 && runResult.stopReason !== "final_answer",
          };
        }
        // 진척 중에 예산(연장 횟수 또는 계획 토큰)을 다 썼다 — 멈추되 원인과 다음 행동을 말하고, 재개는 검토 게이트가 아니라 이어 가기다.
        const stoppedWhileProgressing =
          runResult.stopReason === "max_iterations" &&
          lastRunProgressed &&
          phaseSignal === undefined &&
          !this.options.abortSignal?.aborted;
        const tokenBudgetStop = stoppedWhileProgressing && tokenBudgetReached;
        const iterationCeilingStop = stoppedWhileProgressing && !tokenBudgetStop && iterationCeilingReached;
        const budgetExhausted = stoppedWhileProgressing && (tokenBudgetStop || iterationCeilingStop || budgetExtensions >= PHASE_BUDGET_MAX_EXTENSIONS);
        // 마지막 런 자신의 구현 도구 성공 수 — 연장 런이면 앞 런들의 성공을 빼고 센다(검토 HIGH-1).
        const lastRunToolSuccess = extensionSuccessBaseline === undefined ? toolSuccessCount : toolSuccessCount - extensionSuccessBaseline;
        plan.tokensUsed = (plan.tokensUsed ?? 0) + totalTurnTokens;
        phaseLlmTokens = totalTurnTokens;
        if (plan.tokenBudget && plan.tokenBudget > 0) {
          pushPlanEvent(plan, `Token usage: ${plan.tokensUsed}/${plan.tokenBudget}`);
        }
        // Only allow phase progression when the LLM run actually completed with a final response.
        // Any non-success stop reason — aborted, awaiting_*, provider_error, incomplete,
        // max_iterations, tool_error — pauses the phase to prevent verifier false positives
        // on existing repo state when no real work was performed.
        // E-1 (Plan 72) + R-2 (Plan 74): when the model ran a tool that SUCCEEDED (real work was done),
        // an empty final summary text is acceptable — the model completed the task but skipped the
        // summary. Only pause for empty text when toolSuccessCount===0 (no successful tool ⇒ no evidence
        // of real work in this attempt; a failed tool does not count).
        // Plan 75: a local model commonly calls a tool successfully and then ends the turn with NO final
        // text. The runtime classifies that blank turn as stopReason="empty_response" with success=FALSE
        // (ConversationRuntime: success = stopReason === "final_answer"). The earlier E-1 guard checked
        // `!runResult.success` FIRST, so success=false short-circuited the toolSuccessCount rescue and the
        // phase paused even though write_file had written the file. Treat "successful tool then silent
        // empty_response" as completion. Genuine failures (provider_error / max_iterations / aborted /
        // tool_error) carry a different stopReason and still pause below.
        const emptyFinalResponse = runResult.text.trim().length === 0;
        // 연장 런이 아무 도구 없이 빈 답으로 끝났는데 앞 런의 도구 성공으로 "완료" 가 되던 것을 막는다 — 이 런 자신의 성공만 본다
        // (종합 QA 2026-10-17, 검토 HIGH-1). 연장이 없으면 `lastRunToolSuccess === toolSuccessCount` 라 종전과 같다.
        const completedViaToolThenSilent = lastRunToolSuccess > 0 && runResult.stopReason === "empty_response";
        // Plan 127 (D-02): the same "acted, then went silent" shape as Plan 75 above, for a phase whose act
        // was the DELIBERATE terminal signal rather than a mutation. phase_status is excluded from
        // toolSuccessCount on purpose (it is a control signal, not work — see NON_IMPLEMENTATION_TOOLS), so
        // completedViaToolThenSilent never covers it, and this pause returns BEFORE the phaseSignal branches
        // below: the signal was captured and then discarded, the review checkpoint it should have opened
        // never happened, and the phase was re-run from scratch. A signal can only be produced by calling
        // the plan-phase-only tool (a model cannot fake it in prose), and honoring it here routes to those
        // branches — which pause for review or defer to a verifier, never auto-complete unverified work.
        // Scoped to empty_response so genuine failures (provider_error / aborted / tool_error /
        // max_iterations) still pause below; a signal must not launder a real failure.
        const signalledThenSilent = phaseSignal !== undefined && runResult.stopReason === "empty_response";
        if (!completedViaToolThenSilent && !signalledThenSilent && (!runResult.success || (emptyFinalResponse && lastRunToolSuccess === 0))) {
          // Plan 130 §12 (C-02): only SYNTHESIZE empty_response when the runtime actually reported a
          // successful final_answer turn whose text happened to be empty. A non-success stop
          // (provider_error — including request_incompatible — tool_error, aborted, max_iterations) must
          // keep its real reason so the retry disposition below can pause retry-later instead of relabeling
          // a deterministic provider failure as a blank turn (which would drive a retry-now loop).
          const stopReason = (runResult.success && emptyFinalResponse && lastRunToolSuccess === 0) ? "empty_response" : runResult.stopReason;
          // F-5 (Plan 104): structured diagnostic for an empty/incomplete phase turn — stopReason alone
          // could not tell context pressure apart from a provider hiccup or a model that made no tool
          // calls. Additive only: the recovery/pause logic here and the bounded auto-resume in runPlanLoop
          // (F-7) are unchanged by this.
          const diagnostic = `stopReason=${stopReason} model=${this.options.model ?? "default"} inputTokens=${runResult.usage?.inputTokens ?? 0} outputTokens=${runResult.usage?.outputTokens ?? 0} noToolRetryAttempt=${lastAttemptIndex}/${maxNoToolRetries} priorToolActivity=${toolCallCount > 0} priorToolSuccess=${toolSuccessCount > 0}`;
          pushPlanEvent(plan, `Phase ${phase.id} empty/incomplete turn diagnostic: ${diagnostic}`);
          // 진단 원문(stopReason=… model=… priorToolSuccess=…)은 위 계획 기록에만 남긴다 — 상태 이벤트는 호스트가 카드 제목으로 그린다
          // (2026-10-22 QA 후속, V-BUG-015). 원인과 다음 명령은 바로 아래 멈춤 문장이 말한다.
          this.options.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: `plan-${plan.id}`, message: `Phase ${phase.id} paused (${stopReason}).` });
          phase.status = "paused";
          plan.status = "paused";
          // Plan 124 (R-04/V-04): persist durable work evidence when this run mutated the workspace, so a
          // later resume can verify/review the already-applied edits instead of blind-re-running them.
          // 예산을 다 쓰고 멈춘 단계의 변경은 "실패 뒤 변경" 이 아니다 — 재개가 검토 게이트로 빠지지 않고 이어 가게
          // `failureAfterWork` 를 세우지 않는다. 같은 일을 다시 하지 않는 것은 재개 프롬프트의 파일 목록이 맡는다 (종합 QA 2026-10-17).
          /*
           * 도구별 호출 상한(`runtime.max*CallsPerRun`)으로 멈춘 것도 같다 (2026-10-21, 독립 검토 HIGH-1 · D6). 실패가 아니라 한도다.
           * 라운드 카운터 뒤로 기본 설정(단계 40 × 4 런 · read_file 100)의 긴 단계가 반복 예산보다 먼저 이 상한에 닿는데, 변경이 있어
           * `failureAfterWork` 가 서면 다음 재개가 런 0 번으로 검토 게이트에 빠졌다 — 길은 "40% 한 단계를 승인" 이나 "처음부터" 뿐이었다
           * (검토 프로브 실측). 이제 반복 예산 소진과 같은 이어 가기 표시를 세운다. 즉시 재시도는 여전히 하지 않는다(retryDisposition 은
           * runResult.failureAfterWork 로 retry-later). 재개는 새 step() = 새 라운드라 상한도 새로 센다. 실패 예산(이름별 3 · 연속 20 ·
           * test/build 15)으로 멈춘 것은 진짜 실패라 지금처럼 검토 게이트로 간다.
           */
          const callLimitStop = stopReason === "tool_error" && lastCallLimitStop !== undefined && lastCallLimitStop.runId === runResult.runId
            ? lastCallLimitStop.message
            : undefined;
          const failureAfterWork = runResult.failureAfterWork === true && !budgetExhausted && callLimitStop === undefined;
          if ((runResult.successfulMutationCount ?? 0) > 0) {
            phase.workEvidence = {
              mutationCount: runResult.successfulMutationCount!,
              files: runResult.mutatedFiles,
              failureAfterWork,
              lastSuccessAt: new Date().toISOString(),
            };
            pushPlanEvent(plan, `Phase ${phase.id} recorded work evidence: ${runResult.successfulMutationCount} mutation(s)${failureAfterWork ? " before the run failed (will not blind-retry)" : ""}.`);
          }
          if (budgetExhausted) phase.budgetExhausted = true;
          // F-04 (Plan 119): update the phase's shared recovery ledger with THIS drive's provider/
          // continuation attempts and failure fingerprint before deciding how to pause.
          const fingerprint = failureFingerprint(runResult.diagnostic);
          // Code-review fix: only carry the previous no-progress count forward when it belongs to the
          // SAME fingerprint. Without this, a phase retry that happens to land on a different
          // provider/model (e.g. SmartRoutingProvider selecting a different candidate on a fresh
          // per-drive runtime environment) would inherit an unrelated fingerprint's stale count and
          // wrongly skip its own first-occurrence retry-now.
          const previousNoProgressCount = phase.recovery?.lastFailureFingerprint === fingerprint ? (phase.recovery?.identicalNoProgressCount ?? 0) : 0;
          phase.recovery = recordPhaseRecoveryAttempt(phase.recovery, {
            providerAttempts: stepProviderAttempts,
            continuationAttempts: stepContinuationAttempts,
            madeProgress: toolSuccessCount > 0 || toolCallCount > 0,
            fingerprint,
          });
          // F-05 (Plan 119): separate WHETHER an immediate same-drive retry is worth attempting from
          // pauseKind (which still governs whether a human decision is needed). A genuine user abort
          // must not consume the pause cap or be auto-retried; a first-token timeout (provider never
          // sent a single event) gets no immediate retry — a single-slot local server would only queue
          // worse — and pauses for an explicit resume instead; a mid-stream timeout with no output/tool
          // gets at most one immediate retry across this phase's whole lifetime before doing the same.
          const isUserAbort = runResult.stopReason === "aborted";
          const leaseLost = isUserAbort ? leaseLostFromSignal(this.options.abortSignal) : undefined;
          const isProviderTimeout = runResult.stopReason === "provider_error" && runResult.diagnostic?.failureKind === "timeout";
          const isFirstTokenTimeout = isProviderTimeout && runResult.diagnostic?.deadlineStage === "first-token";
          const isMidStreamTimeoutNoProgress = isProviderTimeout && runResult.diagnostic?.deadlineStage === "mid-stream" && toolCallCount === 0 && toolSuccessCount === 0;
          // Plan 124 (R-05/V-07): a context_overflow provider_error means the runtime already spent its
          // bounded force-compact budget and the prompt is still too large. An immediate same-drive
          // retry would resend the identical oversized prompt and hit the same 400 — pause for an
          // explicit resume (retry-later) so the user can shrink scope/context instead of looping.
          // Plan 167 F-03: 송신 전 게이트가 보내지 않은 단계(`context_budget_exceeded`)도 같은 일시정지다 — 같은 본문을 곧바로 다시
          // 보내면 같은 판정이 난다. 사용자가 범위 · 맥락을 줄인 뒤 재개한다.
          const isContextOverflow = (runResult.stopReason === "provider_error" && runResult.diagnostic?.failureKind === "context_overflow")
            || runResult.stopReason === "context_budget_exceeded";
          // Plan 130 §12 (C-02): a request_incompatible provider_error (e.g. the server rejected a forced
          // tool_choice in thinking mode, and the adapter's one-time downgrade also failed) is
          // deterministic — an immediate same-drive retry would resend the identical rejected request.
          // Pause retry-later so the user can switch model/provider or disable server thinking mode.
          const isRequestIncompatible = runResult.stopReason === "provider_error" && runResult.diagnostic?.failureKind === "request_incompatible";
          // Plan 124 (R-04/V-04): the run applied a successful mutation and THEN failed (e.g. a write
          // succeeded, then a summary-continuation/provider error overwrote the outcome). An immediate
          // blind retry would re-apply the same edit — pause for an explicit resume; the persisted
          // workEvidence above lets that resume verify rather than redo it.
          const isFailureAfterWork = runResult.failureAfterWork === true;
          /*
           * 모델이 필수 도구를 끝내 부르지 않았다 (QA1029 CLI-BUG-003 · DESKTOP-BUG-001).
           *
           * 이것은 도구 실패가 아니다 — 도구는 한 번도 불리지 않았다. 그런데 런타임이 `tool_error` 로 끝내 "a tool kept failing" 으로
           * 적혔고, retry-now 라 runPlanLoop 가 연속 멈춤 상한(99)까지 즉시 다시 돌렸다. 한 번의 단계 런 안에도 무도구 복구가 있어
           * 요청이 곱해진다: 스텁 실측 204 회/54 초(`--phase-max-iterations 2` 에서 런이 짧아 오히려 더 많이 돌았다). 같은 모델에 같은
           * 요청을 다시 보내면 같은 답이 온다 — 같은 지문으로 두 번째면 즉시 재시도를 멈추고 사람에게 넘긴다(단계당 런 2 회).
           */
          const isRequiredToolNotUsed = runResult.requiredToolNotUsed === true;
          // 독립 검토 질문 후속: 상한을 실패 지문(`phase.recovery`)에 걸면, 지문이 없거나(failureKind 미분류) 바뀌면 세지 못한다.
          // 품질 멈춤과 같은 단계 · 갈래 계수기로 센다 — 지문과 무관하게 두 번째면 멈춘다.
          const requiredToolBound = isRequiredToolNotUsed ? this.boundQualityPause(phase.id, "required-tool-not-used") : undefined;
          const retryDisposition: PlanRetryDisposition = isUserAbort
            ? "none"
            : requiredToolBound?.retryDisposition === "retry-later"
              ? "retry-later"
            // 연장까지 다 쓴 단계를 즉시 다시 돌리면 같은 상한에 또 닿는다 — 사람이 재개하거나 상한을 올린다.
            : budgetExhausted
              ? "retry-later"
            : isFirstTokenTimeout
              ? "retry-later"
              : isContextOverflow
                ? "retry-later"
                : isRequestIncompatible
                  ? "retry-later"
                  : isFailureAfterWork
                    ? "retry-later"
                    : isMidStreamTimeoutNoProgress && previousNoProgressCount >= 1
                      ? "retry-later"
                      : "retry-now";
          /*
           * 상한 멈춤의 이어 가기 표시는 **사람을 기다릴 때만** 세운다 (2026-10-21, 최종 VS Code QA D1). 파일을 바꾸지 않은 상한 멈춤은
           * retry-now 라 엔진이 곧바로 새 step() = 새 라운드로 다시 도는데, 표시를 세우면 멈춤 이벤트 스냅숏을 본 웹뷰가
           * [이 단계 이어서]/[승인] 을 그렸고 그 버튼이 계획이 끝난 뒤에도 살아 있었다(실행 중 [승인] → 나중에 "Slash command" 실패).
           * 문구도 "재개하라" 가 아니라 자동 재시도를 말한다(아래). 변경 뒤의 멈춤(retry-later)은 검토 HIGH-1 그대로 — 표시 · 재개 문구.
           */
          const callLimitWaitsForResume = callLimitStop !== undefined && retryDisposition === "retry-later";
          if (callLimitWaitsForResume) phase.budgetExhausted = true;
          // Plan 119 invariant 8: user abort does not consume the pause cap.
          if (!isUserAbort) plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          // Plan 126 (S-04): `tool_error` is a TOOL problem — the runtime stopped because a tool's retry
          // budget ran out — so blaming the provider sent users to check their model/endpoint while the
          // real cause (a command that kept failing) sat in the plan events. Name it, and quote the tool.
          const isToolError = stopReason === "tool_error";
          const toolFailureDetail = lastToolFailure
            ? ` Last tool failure: ${lastToolFailure.name} — ${lastToolFailure.message.slice(0, 200)}`
            : "";
          // QA v62: 마지막으로 막은 것이 **거부**였다면 그렇게 말한다. 재시도 예산 이야기는
          // 여기서 틀린 안내다 — 같은 명령을 다시 보내도 같은 거부가 온다.
          const stoppedByRefusal = isToolError
            && lastPermissionRefusal !== undefined
            && (lastToolFailure === undefined || lastToolFailure.name === lastPermissionRefusal.tool);
          // test/build 실패 상한 멈춤 (2026-10-30) — 이 결과를 낸 run() 의 문장일 때만. 처분(검토 게이트 · retry-later)은 일반 tool_error 그대로다.
          const testBuildLimitStop = isToolError && lastTestBuildLimitStop !== undefined && lastTestBuildLimitStop.runId === runResult.runId
            ? lastTestBuildLimitStop.message
            : undefined;
          /*
           * 연장을 다 쓰고 멈췄다면 그것이 원인이다 (종합 QA 2026-10-17). 예전 문구("LLM turn ended with max_iterations after this
           * phase already applied changes")는 일을 하던 단계를 실패처럼 말했고, 무엇을 바꾸면 되는지 말하지 않았다.
           */
          const runsUsed = budgetExtensions + 1;
          /*
           * 반복 상한 멈춤의 나머지 두 갈래도 원인 · 설정 키 · 다음 명령을 말한다 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015 · D-BUG-005).
           * - 진척 없음: 예전 문장 "LLM turn ended with max_iterations (no complete final response)." 은 상한이라는 것도, 어느 키인지도,
           *   엔진이 곧 자동으로 다시 돈다는 것도 말하지 않았다. 런 하나의 상한은 min(runtime.maxIterations, plan.phaseMaxIterations) 라
           *   다 쓴 반복이 runtime.maxIterations 에 닿았으면 그 키를 말한다.
           * - 변경 뒤: "pausing for an explicit resume" 은 resume 을 권했지만 그 resume 은 검토 게이트를 열 뿐이다 — 받는 명령을 말한다.
           */
          const iterationsUsed = runResult.iterations ?? 0;
          const iterationLimitKey = iterationCeiling !== undefined && iterationsUsed >= iterationCeiling ? "runtime.maxIterations" : "plan.phaseMaxIterations";
          const maxIterationsStop = stopReason === "max_iterations" && !budgetExhausted && !isUserAbort;
          const noProgressIterationStop = maxIterationsStop && !isFailureAfterWork;
          const pauseCap = plan.maxConsecutivePhasePauses ?? DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES;
          const pausesUsed = plan.consecutivePhasePauses ?? 0;
          const failureAfterWorkStop = !budgetExhausted && !isUserAbort && callLimitStop === undefined && !isToolError
            && retryDisposition === "retry-later" && !isContextOverflow && !isRequestIncompatible && !isProviderTimeout && isFailureAfterWork;
          // 토큰 예산에 닿아 멈췄다면 그 예산을 이름으로 말한다 — 반복 예산 문구로는 무엇을 올려야 하는지 틀리게 안내한다 (검토 HIGH-2).
          const pauseMessage = tokenBudgetStop
            ? `Phase paused: the plan token budget (${plan.tokensUsed ?? 0}/${plan.tokenBudget ?? 0} tokens, plan.planTokenBudget) was reached while the phase was still making progress — resume to continue (/plan-execute resume ${phase.id}; an explicit resume extends the token budget), or raise plan.planTokenBudget.`
            // 연장 총량이 runtime.maxIterations 를 넘게 되어 멈췄다면 그 키를 말한다 — plan.phaseMaxIterations 를 올리라는 안내는 여기서
            // 틀린다. 대개 아직 닿지 않았고 "다음 런이 넘는다" 가 사실이다 · 런 수의 단복수 (검토 LOW-1).
            : iterationCeilingStop
            ? `Phase paused while still making progress: the phase used ${phaseIterationsUsed} iterations in ${runsUsed} ${runsUsed === 1 ? "run" : "runs"}, and another run of up to ${runResult.iterations ?? 0} iterations would exceed runtime.maxIterations (${iterationCeiling}) — resume to continue with a fresh budget (/plan-execute resume ${phase.id}), or raise runtime.maxIterations / split the phase.`
            : budgetExhausted
            ? `Phase paused: the phase used its iteration budget (${runResult.iterations ?? 0} × ${runsUsed} runs, plan.phaseMaxIterations) while still making progress — resume to continue with a fresh budget (/plan-execute resume ${phase.id}), or raise plan.phaseMaxIterations / split the phase.`
            : isUserAbort
            // QA1029 CLI-BUG-012: lease 를 잃어 끊긴 런은 사용자가 멈춘 것이 아니다 — 참 사유와 할 일을 말한다.
            ? (leaseLost ? leaseLostPauseMessage("Phase", leaseLost) : "Phase paused: run stopped by user (user_cancelled).")
            : isRequiredToolNotUsed
            ? `Phase paused: the model answered in text without calling a tool, even after being required to (REQUIRED_TOOL_NOT_USED) — no tool ran or failed, and this is not a provider problem. ${retryDisposition === "retry-now"
              ? "Retrying once automatically."
              : `Not retrying automatically (the same request got the same answer twice). Use a model that supports tool calls, or rephrase the phase, then resume. ${nextCommandsLine(phase)}`}`
            : noProgressIterationStop
            ? `Phase paused: the phase reached its iteration limit (${iterationsUsed} iterations, ${iterationLimitKey}) without changing any file — ${retryDisposition === "retry-now" && pausesUsed < pauseCap
              ? `retrying automatically (pause ${pausesUsed}/${pauseCap}). If it keeps stopping, raise ${iterationLimitKey} or split the phase.`
              : `no automatic retry (pause ${pausesUsed}/${pauseCap}). Raise ${iterationLimitKey} or split the phase, then resume. ${nextCommandsLine(phase)}`}`
            : maxIterationsStop && failureAfterWorkStop
            ? `Phase paused: the phase reached its iteration limit (${iterationsUsed} iterations, ${iterationLimitKey}) after it had already applied changes — review them, then accept or redo the phase; raise ${iterationLimitKey} if it needs more iterations. ${nextCommandsLine(phase)}`
            // D6 (2026-10-21): 이 결과를 낸 run() 이 도구별 호출 상한으로 멈췄다 — 실패가 아니라 한도다. 상한 문장(설정 키를 담는다)과
            // 재개 명령을 싣는다(재개는 위 `phase.budgetExhausted` 로 이어 가기다 — 검토 HIGH-1).
            : callLimitStop
              ? `Phase paused: LLM turn ended with ${stopReason} (a tool reached its call limit — no tool failed and this is not a provider problem). ${callLimitStop} ${callLimitWaitsForResume
                ? `Resume to continue with a fresh count (/plan-execute resume ${phase.id}).`
                : "No files were changed, so the phase is retried automatically with a fresh count."}`
            : testBuildLimitStop
              // 받는 명령(Next: …)은 사람을 기다릴 때(retry-later)만 — 파일을 바꾸지 않은 멈춤은 엔진이 곧바로 다시 돈다(호출 상한의 D1 관례, 검토 S3).
              ? `Phase paused: test/build commands kept failing and reached the test/build failure limit — this is not a provider problem. ${testBuildLimitStop}${toolFailureDetail} ${retryDisposition === "retry-later"
                ? nextCommandsLine(phase)
                : "No files were changed, so the phase is retried automatically."}`
            : stoppedByRefusal
              ? `Phase paused: the action was refused, not broken — ${lastPermissionRefusal!.tool}: ${lastPermissionRefusal!.reason.slice(0, 200)} Retrying the same command will be refused again; change the command, or the permission mode, then resume.`
              : isToolError
                ? `Phase paused: LLM turn ended with ${stopReason} (a tool kept failing and its retry budget was exhausted — this is not a provider problem).${toolFailureDetail}`
              : retryDisposition === "retry-later"
                ? isContextOverflow
                  // Plan 124 (R-05/V-07): name the real cause — an immediate retry would resend the same
                  // oversized prompt, so the actionable next step is to reduce scope/context, not wait.
                  ? `Phase paused: LLM turn ended with ${stopReason} (context too large after compaction) — pausing for an explicit resume; reduce scope or context before retrying.`
                  : isRequestIncompatible
                    // Plan 130 §12 (C-02): name the real cause — the server rejected this request's forced
                    // tool_choice (typically thinking/reasoning mode). An immediate retry would resend the
                    // same rejected request, so the actionable step is to change model/provider or disable
                    // the server's thinking mode, not wait.
                    ? `Phase paused: LLM turn ended with ${stopReason} (the server rejected this request's forced tool_choice — likely thinking/reasoning mode). Use a model/provider that supports forced tool calls, or disable the server's thinking mode, then resume.`
                    : isProviderTimeout
                      // The provider never answered (first-token) or went silent mid-stream: this is
                      // the ONE retry-later case where "provider unavailable" is the measured fact.
                      ? `Phase paused: LLM turn ended with ${stopReason} (provider unavailable) — pausing for an explicit resume instead of an immediate retry.`
                      : isFailureAfterWork
                        // Same lesson as Plan 126 (S-04) above, one branch over: a run that applied
                        // changes and THEN stopped was reported as "provider unavailable", which sent
                        // users to check an endpoint that had just answered four requests (measured
                        // 2026-08-23 with stopReason=max_iterations). Name the stop and the state.
                        // 2026-10-22 QA 후속: "explicit resume" 이 아니라 받는 명령(approve · retry-phase)을 말한다.
                        ? `Phase paused: LLM turn ended with ${stopReason} after this phase already applied changes — review them, then accept or redo the phase. ${nextCommandsLine(phase)}`
                        : `Phase paused: LLM turn ended with ${stopReason} — pausing for an explicit resume instead of an immediate retry.`
                : `Phase paused: LLM turn ended with ${stopReason} (no complete final response).`;
          // 연장을 다 쓴 멈춤은 계획 기록에도 남긴다 — `/plan-execute status` 의 "last:" 가 원인을 말한다.
          // 호출 상한 멈춤도 같다 — 무엇을 올리면 되는지(설정 키)가 기록과 마지막 답에 남아야 한다 (D6, 2026-10-21).
          // 반복 상한 · 변경 뒤 멈춤도 같다 — 기록의 "last:" 와 마지막 답이 원인과 명령을 말한다 (2026-10-22 QA 후속).
          const namesCause = budgetExhausted || callLimitStop !== undefined || testBuildLimitStop !== undefined || noProgressIterationStop || failureAfterWorkStop
            || leaseLost !== undefined || isRequiredToolNotUsed;
          if (namesCause) pushPlanEvent(plan, pauseMessage);
          this.emit(plan, phase, "paused", pauseMessage);
          await this.store.save(plan);
          // 연장을 다 쓴 멈춤은 명령의 마지막 답(데스크톱의 답 줄 · CLI 결과)도 원인을 말한다.
          return {
            plan,
            phase,
            message: namesCause ? pauseMessage : `Phase paused: LLM turn ${stopReason}.`,
            // 토큰 예산 멈춤은 단계 시작의 토큰 검사와 같은 부류다 — 자동 재시도 없이 사람의 재개를 기다린다.
            pauseKind: tokenBudgetStop ? "budget" : "recoverable",
            retryDisposition,
          };
        }
        // NA-1 (Plan 68) + R-3 (Plan 74): an implementation (`program`) OR `documentation` phase that
        // finished with a non-empty final response but ZERO SUCCESSFUL tool calls did nothing — the
        // model narrated (e.g. "기록했습니다") instead of writing files. Pause (do NOT complete) BEFORE
        // the allowUnverifiedAutoComplete bypass so the no-op is surfaced as a real failure instead of a
        // false COMPLETE. `documentation` is included because its deliverable is a written file — a
        // documentation phase that calls no successful write tool produced no document. `verification`
        // and `decision` can legitimately conclude with reasoning only, so they are exempt here (decision
        // restatement is handled separately below).
        // Plan 124 (R-04/V-03): honor an EXPLICIT phase terminal signal BEFORE the no-op guard so a phase
        // whose acceptance is already met is not forced to make a spurious/damaging edit.
        const hasVerifier = !!phase.verifierCommand || completionVerification.enabled;
        if (phaseSignal === "blocked") {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const msg = `Phase ${phase.id} reported it is blocked and needs user input before it can proceed. Plan paused; provide guidance then /plan-execute resume.`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: model reported blocked (phase_status).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "user-gate" };
        }
        // "already_satisfied" with NO mutation and NO verifier: do NOT auto-complete unverified work —
        // route to a review checkpoint so the user confirms the claim (approve) or redoes it (retry-phase).
        // With a verifier configured it instead falls through to verification below (the verifier must
        // actually pass). With mutations (toolSuccessCount>0) it also falls through to normal completion.
        if (phaseSignal === "already_satisfied" && toolSuccessCount === 0 && !hasVerifier) {
          phase.status = "paused";
          plan.status = "paused";
          phase.pendingReviewApproval = true;
          const msg = `Phase ${phase.id} reported its acceptance is already satisfied (no new changes needed) — review then /plan-execute approve to accept, or /plan-execute retry-phase ${phase.id} to redo.`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: reported already-satisfied (review to accept).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "user-gate" };
        }
        // NA-1 (Plan 68) + R-3 (Plan 74): the narration-only no-op failure pause. Plan 124 (R-04/V-03)
        // excludes an already_satisfied-signaled phase — that legitimate case is handled above (review
        // gate) or falls through to verification, instead of being mislabeled "narrated but did nothing".
        if ((phase.kind === "program" || phase.kind === "documentation") && toolSuccessCount === 0 && phaseSignal !== "already_satisfied") {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const retryNote = maxNoToolRetries > 0 ? ` (after ${maxNoToolRetries} forced-tool retr${maxNoToolRetries === 1 ? "y" : "ies"})` : "";
          const bound = this.boundQualityPause(phase.id, "narration-only");
          const msg = `Phase produced no successful tool activity${retryNote} — the model described the work but never successfully called write_file/edit_file/bash, so nothing was implemented. Use a more capable model (one that calls tools) or rerun.${bound.note}`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: no successful tool activity (narration only).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "recoverable", retryDisposition: bound.retryDisposition };
        }
        // Plan 127 (D-01): `verification` is exempt from the no-op guard above because it can legitimately
        // conclude with reasoning only. That exemption never asked whether the reasoning CONTRADICTS what
        // the phase observed. bash reports a non-zero exit as `tool-error` (baseTools `ok: !error`), so a
        // run whose every check failed (tsc exit 2, npm test exit 1) leaves toolSuccessCount at 0 and was
        // indistinguishable from "ran nothing, reasoned it through" — it completed as verified. Nothing
        // succeeded AND something failed is not a reasoning-only conclusion, it is a failed check.
        // A configured verifier stays authoritative (it, not the narration, decides), and a run that
        // recovered (any success, e.g. fix-then-retest in one phase) keeps the exemption.
        if (phase.kind === "verification" && toolSuccessCount === 0 && toolErrorCount > 0 && !hasVerifier) {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const failureNote = lastToolFailure ? ` Last failure: ${lastToolFailure.name}: ${lastToolFailure.message}` : "";
          const bound = this.boundQualityPause(phase.id, "verification-all-failed");
          const msg = `Verification phase reported a verdict but not one check succeeded — ${toolErrorCount} tool call(s) failed and none passed, so the verdict is unsupported. Fix the failing checks (or rerun) before accepting this phase.${failureNote}${bound.note}`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: verification observed only tool failures (${toolErrorCount}).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "recoverable", retryDisposition: bound.retryDisposition };
        }
        /*
         * 종료 코드를 하나도 확인하지 못한 검증은 검증이 아니다 (QA1029 1.7.4 재검증 DESKTOP-R-004 · S2).
         *
         * `Select-Object -First` 처럼 출력을 끊는 파이프는 종료 코드를 모르게 만든다 — 그 결과는 실패가 아니라 `exitCodeUnknown`
         * (ok)로 돌아와 위 D-01 의 "도구 성공 0" 에 걸리지 않았다. 실측(스텁 PLANLANE 2/2): 모든 검증 명령이 "종료 코드 모름" 이고
         * 모델이 "실패가 남아 있다" 고 말했는데도 단계와 계획이 completed 로 기록됐다 — 증명하지 못한 검증을 통과로 남긴 조용한 오답.
         * 실제 0 을 본 명령이 하나라도 있으면 지금처럼 간다. 설정된 검증기가 있으면 그것이 판정한다. 같은 명령을 곧바로 다시 돌려도
         * 같은 "모름" 이 나오므로 사람의 재개를 기다린다. 시험 명령이 두 번 실패해도 멈추지 않는다는 사용자 요구(실행 중 실패 예산)는
         * 건드리지 않는다 — 이것은 런이 끝난 뒤 단계를 "검증됨" 으로 적을지의 판정이다.
         */
        if (phase.kind === "verification" && !hasVerifier && commandPassCount === 0 && commandExitUnknownCount > 0) {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const msg = `Phase paused: verification result could not be confirmed — ${commandExitUnknownCount} check command(s) ended with an unknown exit code (output cut by a pipe such as \`Select-Object -First\`) and none proved success, so this phase is not recorded as verified. Rerun the checks without cutting their output (e.g. \`Select-Object -Last\`, or write the full output to a file and read it), then resume. ${nextCommandsLine(phase)}`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: verification unconfirmed (exit code unknown for every check).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "recoverable", retryDisposition: "retry-later" };
        }
        // Plan 127 (D-03): the no-op guard above asks whether the phase EVER acted, never how the run
        // ENDED. A run that wrote one file and then answered in prose for the rest of the turn — after the
        // runtime had already re-prompted it with tool_choice=required — satisfied `toolSuccessCount > 0`
        // and completed, even though the model had stopped following the protocol. The runtime now
        // diagnoses that ending as failureKind="no-tool" (Plan 127 D-03 in ConversationRuntime); treat it
        // as non-compliance rather than a conclusion. Scoped to the kinds whose deliverable is a file or an
        // action (prose is never the deliverable), and skipped when the model gave a deliberate terminal
        // signal or a verifier is configured — in both cases something better than narration decides.
        if ((phase.kind === "program" || phase.kind === "documentation")
          && runResult.diagnostic?.failureKind === "no-tool"
          && phaseSignal === undefined
          && !hasVerifier) {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const bound = this.boundQualityPause(phase.id, "no-tool");
          const msg = `Phase stopped complying with the tool protocol — after being re-prompted to act it kept answering in prose, so its final response is narration, not a completed phase. Any work it did before that point is preserved; rerun (or use a model with reliable tool calling) to finish the phase.${bound.note}`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: run ended non-compliant after the forced-tool retry (failureKind=no-tool).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "recoverable", retryDisposition: bound.retryDisposition };
        }
        // R-3 (Plan 74): a `decision` phase that merely restates its objective made no actual decision —
        // the model parroted the task back (observed: objective "…파악" → answer "…파악하여 …확정합니다").
        // Pause instead of falsely completing. Other reasoning is allowed; only near-verbatim restatement
        // of the objective is rejected.
        if (phase.kind === "decision" && looksLikeRestatedObjective(phase.objective, runResult.text)) {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const bound = this.boundQualityPause(phase.id, "decision-restated");
          const msg = `Decision phase only restated its objective without making a decision — the model parroted the task. Plan paused; use a more capable model or refine the phase.${bound.note}`;
          pushPlanEvent(plan, `Phase ${phase.id} paused: decision restates objective (no real decision).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          return { plan, phase, message: msg, pauseKind: "recoverable", retryDisposition: bound.retryDisposition };
        }
        // NA-2 (Plan 68): guard against a model that returns the SAME final text for consecutive
        // phases (looping narration). Normalized-identical, non-trivial text repeated across phases
        // means no per-phase work is happening — pause the plan with an actionable message.
        const normalizedFinal = runResult.text.trim().replace(/\s+/g, " ");
        if (normalizedFinal.length >= 40 && normalizedFinal === this.lastPhaseFinalText) {
          this.repeatedPhaseTextCount += 1;
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          const msg = "Phases are returning identical text without doing per-phase work — the model is looping. Plan paused; use a more capable model or revise the objective.";
          pushPlanEvent(plan, `Phase ${phase.id} paused: identical response repeated across phases (${this.repeatedPhaseTextCount + 1}x).`);
          this.emit(plan, phase, "paused", msg);
          await this.store.save(plan);
          /*
           * 반복을 알아챘으면 즉시 재시도하지 않는다 (QA1029 T1, CLI 스텁 재현).
           *
           * retryDisposition 이 비어 runPlanLoop 이 곧바로 되살렸고, 같은 모델은 같은 글을 다시 냈다 — 문구는 "Plan paused" 인데
           * 실제로는 연속 멈춤 상한(99)까지 돌았다(실측: 이 멈춤 88 회 · 요청 367 회 · 300 초에 하네스가 끊음). 이 감지기의 결론
           * 자체가 "모델이 반복 중" 이므로 사람의 재개를 기다린다.
           */
          return { plan, phase, message: msg, pauseKind: "recoverable", retryDisposition: "retry-later" };
        }
        // Reached only when this phase's text differs from the previous one (the identical case
        // returned above) — record it as the baseline for the next phase's comparison.
        this.repeatedPhaseTextCount = 0;
        this.lastPhaseFinalText = normalizedFinal;
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        // phase.status="failed" blocks dependent phases (correct — no work was done).
        // plan.status="paused" keeps the plan resumable for manual intervention.
        phase.status = "failed";
        plan.status = "paused";
        plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
        pushPlanEvent(plan, `Phase ${phase.id} LLM turn failed: ${message}`);
        this.emit(plan, phase, "paused", `Phase LLM turn failed: ${message}`);
        await this.store.save(plan);
        return { plan, phase, message: `Phase LLM turn failed: ${message}`, pauseKind: "recoverable" };
      } finally {
        if (journalId) await this.options.executionJournal?.complete(journalId).catch(() => undefined);
      }
    }

    const policy = this.options.decisionPolicy ?? "auto";
    if (policy === "always") {
      // Pause before marking the phase complete so the user can review each decision point.
      // This is the most conservative policy — the user must explicitly resume to proceed.
      // Plan 106 (R-2): pendingReviewApproval marks this as a review checkpoint (work already done)
      // so the next resume completes it directly instead of redoing the LLM turn — see the check at
      // the top of step().
      phase.status = "paused";
      phase.pendingReviewApproval = true;
      plan.status = "paused";
      plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
      pushPlanEvent(plan, `Phase ${phase.id} paused: decisionPolicy=always requires user review before completion.`);
      this.emit(plan, phase, "paused", `Phase paused: user review required (decisionPolicy=always).`);
      await this.store.save(plan);
      return { plan, phase, message: "Phase paused: user review required (decisionPolicy=always).", pauseKind: "user-gate" };
    } else if (phase.verifierCommand) {
      const threshold = this.options.decisionScoreThreshold ?? 0.65;
      const verdict = await runVerifier(phase.verifierCommand, this.options.workspaceRoot ?? process.cwd(), threshold);
      if (!verdict.ok) {
        // phase="failed" blocks dependent phases; plan="paused" keeps the plan resumable.
        /*
         * 되돌아가는 간선 — Plan 153 §4-A (사용자 요청: "각 graph task 안에서 loop goal 형태로").
         *
         * 검증기가 실패했다. 지금까지는 여기서 끝이었고 사람이 `retry-phase` 를 눌러야 다시
         * 돌았다. phase 가 `maxPasses` 를 **선언했다면** 그 횟수까지는 스스로 되돌아간다 —
         * `GoalRuntime` 이 목표 단위로 이미 하는 일을 phase 단위로 하는 것이다.
         *
         * 선언하지 않은 phase 는 **한 줄도 달라지지 않는다.** 기본값으로 켜면 기존 계획 전부가
         * 조용히 루프가 되어 실패하는 검증기를 몇 번이고 두드린다 — Plan 126 S-04 가 의도적으로
         * 막아 둔 행동이다. 루프는 계획이 명시적으로 요청할 때만 생긴다.
         *
         * 되돌아가는 것은 **멈춤이 아니므로** `consecutivePhasePauses` 를 올리지 않는다. 올리면
         * 루프 몇 바퀴에 멈춤 상한이 닳아 계획이 엉뚱한 이유로 죽는다.
         */
        const passes = (phase.passes ?? 0) + 1;
        phase.passes = passes;
        const maxPasses = phase.maxPasses ?? 1;
        if (passes < maxPasses) {
          phase.status = "pending";
          plan.status = "running";
          plan.currentPhaseId = phase.id;
          const msg = `Verifier failed for ${phase.id} (pass ${passes}/${maxPasses}) — looping back into the phase: ${verdict.output.slice(0, 160)}`;
          pushPlanEvent(plan, msg);
          this.emit(plan, phase, "running", msg);
          await this.store.save(plan);
          return { plan, phase, message: `Phase ${phase.id} re-entered (pass ${passes}/${maxPasses}).` };
        }

        phase.status = "failed";
        plan.status = "paused";
        // Count verifier failure as a consecutive pause so maxConsecutivePhasePauses applies
        // in verifier-only mode (no runtimeFactory) as well as LLM-run mode.
        plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
        // 루프를 선언한 phase 는 **몇 번 만에 포기했는지**를 말한다. 그 숫자가 없으면 사용자는
        // 한 번 만에 실패한 것과 스무 번을 시도한 것을 구분할 수 없다.
        const exhausted = maxPasses > 1 ? ` after ${passes}/${maxPasses} passes` : "";
        pushPlanEvent(plan, `Verifier failed for ${phase.id}${exhausted}: ${verdict.output}`);
        this.emit(plan, phase, "paused", `Verifier failed${exhausted}: ${verdict.output.slice(0, 200)}`);
        await this.store.save(plan);
        return { plan, phase, message: `Verifier failed${exhausted}.`, pauseKind: "recoverable" };
      }
      // decisionPolicy="ask": ask the user to confirm after verifier passes.
      if (policy === "ask" && this.options.questionHandler) {
        const answer = await this.options.questionHandler.askUserQuestion({
          questionId: `plan-phase-confirm-${phase.id}`,
          toolCallId: "plan-phase-confirm",
          question: `Verifier passed for phase "${phase.title}". Approve phase completion?`,
          choices: ["yes", "no"],
          defaultAnswer: "yes",
          input: { phaseId: phase.id },
        }).catch(unansweredIfExpired);
        if (!answer.answered || answer.answer?.toLowerCase() !== "yes") {
          phase.status = "paused";
          plan.status = "paused";
          plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
          pushPlanEvent(plan, `Phase ${phase.id} paused: user declined approval.`);
          this.emit(plan, phase, "paused", `Phase paused: user declined approval.`);
          await this.store.save(plan);
          return { plan, phase, message: "Phase paused: user declined approval.", pauseKind: "user-gate" };
        }
      } else if (policy === "ask") {
        // No questionHandler available — pause so the caller can supply one instead of silently auto-completing.
        phase.status = "paused";
        plan.status = "paused";
        plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
        pushPlanEvent(plan, `Phase ${phase.id} paused: decisionPolicy=ask but no question handler configured.`);
        this.emit(plan, phase, "paused", `Phase paused: user confirmation required (no question handler).`);
        await this.store.save(plan);
        return { plan, phase, message: "Phase paused: user confirmation required.", pauseKind: "user-gate" };
      }
      pushPlanEvent(plan, `Verifier passed for ${phase.id}: ${verdict.output}`);
    } else if (!this.options.allowUnverifiedAutoComplete) {
      // Without a verifier, we cannot automatically conclude the phase succeeded. Park the
      // plan in paused state so the user (or a higher-level orchestrator) can review and
      // explicitly resume. This prevents plan-execute from reporting pseudo-completion when
      // no actual work was performed.
      // Plan 124 (F-01/RC-01): reaching here means the phase run already passed the no-op /
      // narration-only guard above — it did real work (a successful tool, or a non-empty
      // decision/documentation answer). So this pause is a pure REVIEW checkpoint: mark it
      // pendingReviewApproval (exactly like decisionPolicy="always") so a `/plan-execute resume`
      // (`/plan-execute approve`) COMPLETES the phase via step()'s approval branch instead of
      // re-running the LLM turn and re-pausing at the same gate forever (the phase-1-loop bug).
      phase.status = "paused";
      phase.pendingReviewApproval = true;
      plan.status = "paused";
      plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
      pushPlanEvent(plan, `Phase ${phase.id} paused: no verifier configured; awaiting explicit review approval (approve completes it without re-running).`);
      this.emit(plan, phase, "paused", `Phase ${phase.title} requires review approval (no verifier configured). Use /plan-execute approve to complete it.`);
      await this.store.save(plan);
      return { plan, phase, message: "Phase paused: review approval required.", pauseKind: "user-gate" };
    }
    // Only gate on the canonical project-wide verifier when THIS phase completing would finish the
    // whole plan. Gating every intermediate phase runs the full test/build suite mid-plan, when
    // earlier phases have deliberately not finished implementing everything yet — a multi-phase plan
    // is normal to leave the codebase transiently "broken" between phases (e.g. phase 1 adds a
    // function signature phase 2's callers don't use yet). Gating each phase on that transient state
    // produces false failures and can never let a plan reach its final phase (Plan 80 review §11-G).
    const wouldCompletePlan = plan.phases.every((item) => item.id === phase.id || item.status === "completed" || item.status === "skipped");
    const completionGate = wouldCompletePlan ? await this.runCompletionGate(plan, phase) : undefined;
    if (completionGate) return completionGate;
    phase.status = "completed";
    // Reset the consecutive-pause counter whenever a phase completes successfully.
    plan.consecutivePhasePauses = 0;
    plan.currentPhaseId = graph.nextReadyPhase()?.id;
    const checkpoint = graph.checkpoint();
    plan.graphCheckpointId = checkpoint.id;
    await new PlanGraphCheckpointer(this.options.graphCheckpointPath).save(plan, checkpoint, graph.topology());
    pushPlanEvent(plan, `Completed phase ${phase.id}: ${phase.title}`);
    // Plan 121 §3.9: phase-boundary telemetry (measurement) and the opt-in compaction (mutation). The
    // outer gate is "window inputs configured AND this step actually ran an LLM turn" — the latter is
    // signalled by `phaseSession` (set when runtimeFactory ran), NOT by token usage being reported.
    if (this.options.contextWindow && this.options.activeProfile && this.options.maxOutputTokens !== undefined && phaseSession) {
      // Telemetry needs an end-of-phase transcript snapshot; skip it (only it) when the provider never
      // reported usage — but the compaction below must NOT be coupled to that.
      if (phaseLastInputTokens !== undefined) {
        const telemetry = computePhaseBoundaryTelemetry({
          phaseId: phase.id,
          phaseTokens: phaseLlmTokens,
          transcriptTokensAtStart: phaseFirstInputTokens ?? 0,
          transcriptTokensAtEnd: phaseLastInputTokens,
          profile: this.options.activeProfile,
          effectiveModel: this.options.model,
          settings: this.options.contextWindow,
          maxOutputTokens: this.options.maxOutputTokens,
        });
        const line = formatPhaseBoundaryTelemetry(telemetry);
        pushPlanEvent(plan, line);
        this.options.emit?.(buildPlanRuntimeEvent(plan, phase, "running", line));
      }

      // Plan 121 §3.9 (opt-in): with contextWindow.compaction.phaseBoundary=true, force-compact the
      // accumulated transcript into a capsule before the next phase — bounding raw phase-over-phase
      // growth even when it is below the normal trigger. Deterministic (extractive; no provider call).
      // Runs regardless of whether token usage was reported for the phase.
      if (this.options.contextWindow.compaction.phaseBoundary) {
        // Plan 167 리뷰 M-10: 런타임 입구와 같은 창 — 서버가 알린 창과 학습한 창을 조회해 넘긴다(탐침은 보내지 않는다).
        const knownWindow = await lookupKnownWindowBounds({
          workspaceRoot: this.options.workspaceRoot,
          profile: this.options.activeProfile,
          effectiveModel: this.options.model,
          settings: this.options.contextWindow,
          secrets: this.options.secrets,
        });
        const result = await runContextPreflight(phaseSession, phaseSession.messages, this.options.contextWindow, {
          reason: "phase-boundary",
          forceCompact: true,
          profile: this.options.activeProfile,
          effectiveModel: this.options.model,
          maxOutputTokens: this.options.maxOutputTokens,
          learnedMaxTokens: knownWindow.learnedMaxTokens,
          serverWindowTokens: knownWindow.serverWindowTokens,
          // Plan 168 §8.3: 저장소가 꺼져 있으면 둘 다 없다 — 옵션이 예전과 같다.
          ...(phaseLedger.required ? { ledgerRequired: true, ...(phaseLedger.ledger ? { ledger: phaseLedger.ledger } : {}), onLedgerStatus: (message: string) => pushPlanEvent(plan, message) } : {}),
          // Plan 171 §6.3: 저널이 켜져 있으면 pre-compact 체크포인트 — 꺼져 있으면 둘 다 없다.
          ...(phaseLedger.journal ? { journal: phaseLedger.journal } : phaseLedger.journalRequired ? { journalRequired: true } : {}),
          // Plan 172 §8.2 표(F-24): 블록 모드면 결정적 블록(provider 없음). blocks=off 면 없다.
          ...(phaseLedger.blocks ? { blocks: phaseLedger.blocks } : {}),
        });
        if (result.compacted) pushPlanEvent(plan, `Phase-boundary compaction: ${result.warning ?? "transcript compacted into a capsule"}`);
      }
    }
    if (this.options.graphTraceEvents) {
      pushPlanEvent(plan, `[graph] ${graph.topology()}`);
    }
    this.emit(plan, phase, "completed", `Completed phase: ${phase.title}`);
    const allDone = plan.phases.every((item) => item.status === "completed" || item.status === "skipped");
    if (allDone) {
      plan.status = "completed";
      plan.currentPhaseId = undefined;
      pushPlanEvent(plan, "All phases completed.");
      this.emit(plan, undefined, "completed", "Plan completed.");
    } else if (this.options.requireUserReviewBeforeNextPhase) {
      plan.status = "paused";
      pushPlanEvent(plan, `Phase ${phase.id} completed; plan paused for user review.`);
      this.emit(plan, phase, "paused", `Phase completed. Plan paused pending user review before next phase.`);
      await this.store.save(plan);
      return { plan, phase, message: "Phase completed; plan paused for user review.", pauseKind: "user-gate" };
    }
    await this.store.save(plan);
    return { plan, phase, message: `Completed phase: ${phase.title}` };
  }

  private emit(plan: PlanRecord, phase: PhaseRecord | undefined, status: string, message: string): void {
    this.options.emit?.(buildPlanRuntimeEvent(plan, phase, status, message));
  }

  private warnGraphBackendFallback(plan: PlanRecord): void {
    const backend = this.options.graphBackend;
    if (!backend?.degraded) return;
    if (plan.events.some((entry) => entry.message === backend.message)) return;
    pushPlanEvent(plan, backend.message);
    this.emit(plan, undefined, "degraded", backend.message);
  }

  private async runCompletionGate(plan: PlanRecord, phase: PhaseRecord): Promise<PlanStepResult | undefined> {
    const settings = this.options.completionVerification ?? DISABLED_COMPLETION_VERIFICATION;
    // The verifier command can run for up to settings.timeoutMs (default 180s) with no intermediate
    // output. Without this, the run looks silently stalled right after the last visible tool call.
    if (settings.enabled) this.emit(plan, phase, "running", "Running completion verification before finishing the plan...");
    const result = await runConfiguredCompletionVerifier(
      settings,
      this.options.workspaceRoot ?? process.cwd(),
      plan.completionVerificationBaseline,
      4000,
      this.options.abortSignal, // Plan 117 F-04: a Stop mid-plan must interrupt the verifier command.
    );
    if (!result.configured) return undefined;
    pushPlanEvent(plan, `Completion verification ${result.ok ? "passed" : "failed"} for ${phase.id}: ${result.command} (failed=${result.failed ?? "unknown"}, passed=${result.passed ?? "unknown"}).`);
    if (result.ok) return undefined;
    phase.status = "failed";
    plan.status = "paused";
    plan.consecutivePhasePauses = (plan.consecutivePhasePauses ?? 0) + 1;
    pushPlanEvent(plan, `Completion verification failed output: ${result.output}`);
    this.emit(plan, phase, "paused", `Completion verification failed: ${result.output.slice(0, 200)}`);
    await this.store.save(plan);
    return { plan, phase, message: "Completion verification failed.", pauseKind: "recoverable" };
  }
}

/**
 * Plan 71 (I-2): build the escalated prompt used when a program phase returned narration but called no
 * tool. It restates the phase prompt and demands an actual tool call this turn.
 */
/**
 * R-3 (Plan 74): true when a decision phase's answer merely restates its objective without adding a
 * real decision. Conservative on purpose (false positives would block legitimate short decisions):
 * the objective's leading ~80% "stem" (whitespace-stripped) must appear verbatim in the answer AND
 * the answer must be no more than ~2.5x the objective length (i.e. almost no new content). Korean
 * particles change word endings, so a stem/substring check is more robust than token matching.
 */
function looksLikeRestatedObjective(objective: string, response: string): boolean {
  const norm = (s: string): string => s.toLowerCase().replace(/\s+/g, "");
  const o = norm(objective);
  const r = norm(response);
  if (o.length < 12) return false; // too short to judge reliably
  const stem = o.slice(0, Math.floor(o.length * 0.8));
  if (!r.includes(stem)) return false;
  return r.length <= o.length * 2.5;
}

/**
 * 단계 실행을 다시 보내기 직전, 기록 끝의 멈춘 부분 답 뒤에 중단 표식을 둔다 (종합 QA 2026-10-17, 4차 검토 M-4).
 *
 * 데스크톱은 단계 런타임에도 `keepInterruptedReply` 를 넘겨, 모델 서버 오류로 멈춘 단계의 받은 글을 `interrupted: true` 로 남긴다.
 * 일반 실행은 그 뒤에 호스트가 표식을 넣지만, 계획의 즉시 재시도(`retry-now`)와 이어 쓰기는 같은 단계 프롬프트를 곧바로 다시 보내
 * 모델이 표식 없이 자기 잘린 답을 끝난 답처럼 읽었다. **보내기 직전**에 넣는 것은 표식 바로 뒤에 반드시 그 프롬프트(user)가 오게 하려는
 * 것이다 — 재시도하지 않고 멈춘 단계 뒤에 넣으면 호스트가 붙이는 답(assistant)이 뒤에 와서 어댑터가 표식을 맨 앞으로 끌어올린다.
 * 옵션이 없는 호스트(CLI · VS Code)에는 표시된 답이 없어 아무 일도 하지 않는다. 문구는 데스크톱 표식처럼 한국어다(모델이 읽는 기록).
 */
function markInterruptedReplyBeforeRerun(session: SessionRecord): void {
  const last = session.messages.at(-1);
  if (last?.role !== "assistant" || last.interrupted !== true) return;
  session.messages.push({
    role: "system",
    content: `${RUN_INTERRUPTION_MARKER_PREFIX}(계획 단계)이 끝나기 전에 멈췄습니다 — 바로 위 답은 불완전합니다. 실제로 수행되지 않은 작업을 완료된 것으로 보고하지 마십시오.`,
  });
}

/** 진척 판정에서 내용을 비교할 파일 수 · 크기 상한 — 넘는 것은 크기와 수정 시각으로만 본다. */
const DIGEST_FILE_LIMIT = 200;
const DIGEST_BYTES_LIMIT = 8 * 1024 * 1024;

/**
 * 단계가 바꾼 파일들의 내용 지문 (종합 QA 2026-10-17, 검토 M-2). 반복 예산 연장의 "진척" 은 경로가 새로 생겼거나 이 지문이
 * 달라진 것이다 — 같은 내용을 다시 쓴 런 · 결과만 재생한 런은 진척이 아니다. 읽지 못한 파일은 "missing" 으로 둔다
 * (지워진 것도 변화로 잡힌다). 지문은 비교에만 쓰고 어디에도 남기지 않는다.
 */
export async function digestFiles(workspaceRoot: string, files: readonly string[]): Promise<Map<string, string>> {
  // 열쇠는 절대 경로다 — `a.txt` 와 `./a.txt` 가 같은 파일이다 (재검토 L-b).
  const digests = new Map<string, string>();
  for (const file of files) {
    if (digests.size >= DIGEST_FILE_LIMIT) break;
    const absolute = path.resolve(workspaceRoot, file);
    if (digests.has(absolute)) continue;
    try {
      const info = await stat(absolute);
      // 일반 파일만 읽는다 — FIFO · 장치 파일은 읽기가 막힐 수 있다 (재검토 L-a). 내용 변화를 알 수 없으니 진척도 아니다.
      if (!info.isFile()) {
        digests.set(absolute, "nonfile");
        continue;
      }
      digests.set(absolute, info.size > DIGEST_BYTES_LIMIT
        ? `size:${info.size}:${info.mtimeMs}`
        : createHash("sha1").update(await readFile(absolute)).digest("hex"));
    } catch {
      digests.set(absolute, "missing");
    }
  }
  return digests;
}

/**
 * 진척 중에 반복 예산을 다 쓴 단계를 같은 세션에서 이어 가는 프롬프트 (종합 QA 2026-10-17, 단계마다 멈춤).
 * 대화 기록은 이어지므로 모델은 앞 런을 본다 — 여기서는 "새 예산으로 이어서, 다시 하지 말고" 와 이미 바꾼 파일만 준다.
 */
function buildBudgetExtensionPrompt(phase: PhaseRecord, budget: number, extension: number, files: string[]): string {
  return [
    `Continue phase: ${phase.id} - ${phase.title}`,
    `Your previous run in this phase reached its iteration budget (${budget}) while still making progress. This is extension ${extension}/${PHASE_BUDGET_MAX_EXTENSIONS} with a fresh budget; the conversation above shows what you already did.`,
    // 첫 줄("earlier run used up its budget")은 바로 위 문장과 같은 말이라 뺀다.
    ...budgetContinuationLines(files).slice(1),
  ].join("\n");
}

function buildNoToolRetryPrompt(basePrompt: string, attempt: number, maxAttempts: number): string {
  return [
    basePrompt,
    "",
    "IMPORTANT: Your previous response only DESCRIBED the work and called NO tool, so nothing was actually changed.",
    `This is retry ${attempt}/${maxAttempts}. You MUST call a tool now — use write_file or edit_file to create/modify the real files (or bash to run a command). Do not explain or summarize; make the change by calling a tool.`,
  ].join("\n");
}

async function runVerifier(command: string, workspaceRoot: string, threshold = 0.65): Promise<{ ok: boolean; output: string }> {
  const tokens = classifyAndTokenizeShellFreeCommand(command, workspaceRoot, { allowPipeAndRedirect: true, allowAndSequence: true });
  if (!tokens.ok) return { ok: false, output: `verifier refused: ${tokens.reason}` };
  if (!tokens.tokens.length) return { ok: false, output: "verifier command is empty" };
  // C-01: resolve for the host platform (Windows cmd.exe for shell/.cmd, sh on POSIX).
  const isShellWrapped = tokens.tokens[0] === "sh" && tokens.tokens[1] === "-c";
  const resolved = isShellWrapped ? resolveShellCommand(command) : resolveTokenizedCommand(tokens.tokens);
  const { file, args } = resolved;
  const timeoutMs = 120000;
  const platform = currentPlatform();
  return new Promise((resolvePromise) => {
    let settled = false;
    const finish = (result: { ok: boolean; output: string }): void => {
      if (settled) return;
      settled = true;
      clearTimeout(softTimeoutTimer);
      clearTimeout(hardDeadlineTimer);
      resolvePromise(result);
    };
    // Plan 108 (follow-up): this verifier drives repeated background plan-phase iterations — our own
    // timer + killProcessTree (whole process tree) replaces execFile's built-in `timeout` (direct
    // child only), which otherwise leaked an orphaned grandchild process on every timed-out iteration.
    // Plan 109/111 (Z-B/Z-F): captured before spawn for killWindowsDescendants' PID-reuse guard below.
    const spawnedAtMs = Date.now();
    const child = execFile(file, args, {
      cwd: workspaceRoot,
      shell: false,
      maxBuffer: 1024 * 512,
      ...(platform === "posix" ? { detached: true } : {}),
      ...shellExecExtraOptions(resolved),
    }, (error, stdout, stderr) => {
      const output = `${stdout}${stderr}`.trim().slice(0, 4000);
      const semantic = evaluateVerifierOutput({ exitOk: !error, output });
      // Apply the decisionScoreThreshold only when the output contains recognizable semantic
      // signals (success or failure keywords). A clean exit with no signal keywords is trusted
      // at face value — blocking "node --version" or similar clean probes would be too strict.
      const outputHasSignal = /\b(fail(?:ed|ure)?|error|exception|pass(?:ed)?|success|ok|completed|all tests passed)\b/i.test(output);
      const ok = semantic.ok && (!outputHasSignal || semantic.confidence >= threshold);
      // G-2 (Plan 78): when the verifier command failed, append a missing-module/venv hint so a phase
      // paused by an uninstalled tool (e.g. "pytest" not present) reports the actionable cause instead
      // of an opaque empty verdict. Only added on failure; never masks a passing verdict.
      const hint = !ok && error ? moduleNotFoundHint(command, stdout, stderr) : undefined;
      const finalOutput = `${output || semantic.reason}${hint ? `\n${hint}` : ""}`;
      finish({ ok, output: finalOutput });
    });
    const softTimeoutTimer = setTimeout(() => killProcessTree(child.pid), timeoutMs);
    (softTimeoutTimer as unknown as { unref?: () => void }).unref?.();
    const hardDeadlineTimer = setTimeout(() => {
      // Plan 109/111 (Z-B/Z-F): one more kill attempt on Windows before forcing a result — see
      // CompletionVerifier.ts's identical comment for why (Z-4: direct child died before the soft
      // timeout's taskkill /T ran, so a grandchild holding the pipes survived). Fire-and-forget.
      if (platform === "win32" && child.pid) {
        void killWindowsDescendants([{ pid: child.pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(child) }]); // J-G (종합 QA 2026-10-17)
      }
      finish({ ok: false, output: `verifier timed out after ${timeoutMs}ms and its process (tree) did not exit in time` });
    }, timeoutMs + VERIFIER_HARD_DEADLINE_GRACE_MS);
    (hardDeadlineTimer as unknown as { unref?: () => void }).unref?.();
  });
}

/**
 * 명령 도구 결과의 종료 코드 판정 (QA1029 1.7.4 재검증 DESKTOP-R-004). `exitCodeUnknown` 이면 "unknown", 실제 0 이면 "pass",
 * 그 밖(종료 코드가 없는 도구 · 실패)은 undefined. 결과는 `{ content }` 로 감싸 오기도 해 둘 다 본다.
 */
function commandExitOf(result: unknown): "pass" | "unknown" | undefined {
  if (!result || typeof result !== "object") return undefined;
  const wrapped = (result as { content?: unknown }).content;
  const body = (wrapped && typeof wrapped === "object" ? wrapped : result) as { exitCode?: unknown; exitCodeUnknown?: unknown };
  if (body.exitCodeUnknown === true) return "unknown";
  return body.exitCode === 0 ? "pass" : undefined;
}

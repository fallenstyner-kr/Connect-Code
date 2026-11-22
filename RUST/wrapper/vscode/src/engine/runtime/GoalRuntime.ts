import { execFile } from "node:child_process";
import { classifyAndTokenizeShellFreeCommand } from "../tools/impls/Bash/ShellFreeCommand.js";
import { currentPlatform, holdsLiveChildHandle, killProcessTree, killWindowsDescendants, resolveShellCommand, resolveTokenizedCommand, shellExecExtraOptions } from "../tools/impls/Bash/PlatformCommandRunner.js";
import { buildGoalPrompt, GOAL_COMPLETED_BY_COMPLETION_VERIFICATION, GOAL_COMPLETED_BY_VERIFIER } from "./GoalPrompt.js";
import { pushGoalEvent, type GoalRecord, type GoalStore } from "./GoalStore.js";
import type { RuntimeStopReason } from "./MessageTypes.js";
import type { RuntimeEvent } from "./MessageTypes.js";
import { evaluateVerifierOutput } from "./SemanticVerifier.js";
import type { ConversationRuntime } from "./ConversationRuntime.js";
import type { SessionRecord } from "./Session.js";
import type { CompletionVerificationSettings } from "../../config/schema.js";
import { captureCompletionBaseline, runConfiguredCompletionVerifier } from "./CompletionVerifier.js";
import type { MutationCheckpointEvent } from "./ExecutionJournal.js";
import type { ExecutionJournal } from "./ExecutionJournal.js";
import { keepDecision, parseEvaluatorResult, type IterationReverter } from "./EvaluatorContract.js";
import { countsAsImplementationWork } from "./ImplementationTools.js";
import { leaseLostFromSignal, leaseLostPauseMessage, type LeaseLostError } from "./RunAdmissionCoordinator.js";

/**
 * QA1029 T1 후속: lease 를 잃어 끊긴 goal 반복은 사용자가 멈춘 것이 아니다. `pauseReason`/`lastStopReason` 은 그대로 "aborted"
 * (재개할 수 있는 멈춤 · 실패 수에 넣지 않음)로 두고, 사건 문장만 참 사유(`lease_lost`)와 할 일을 말한다.
 */
export function goalLeaseLostMessage(error: LeaseLostError): string {
  return leaseLostPauseMessage("Goal", error);
}

export interface GoalRunResult {
  goal: GoalRecord;
  stopReason: RuntimeStopReason;
  message: string;
  /**
   * Plan 118 F-05: why the goal paused THIS iteration, so a drive loop (runGoalLoop / ralph) can
   * auto-retry a transient "recoverable" failure but STOP on a "user-gate" (needs a human) or "budget"
   * (needs a raised budget) pause. Absent unless the goal paused this call. Mirrors PlanPauseKind.
   */
  pauseKind?: "recoverable" | "user-gate" | "budget";
}

export interface GoalRuntimeFactoryContext {
  runId: string;
  mutationCheckpoint: (event: MutationCheckpointEvent) => Promise<void>;
}
export type GoalRuntimeFactory = (context?: GoalRuntimeFactoryContext) => Promise<{ runtime: ConversationRuntime; session: SessionRecord }>;

// Plan 108 (follow-up): grace window after the verifier's own timeout before the promise forcibly
// resolves even if the process tree has not fully exited — mirrors the bash tool's hard deadline.
const VERIFIER_HARD_DEADLINE_GRACE_MS = 10_000;

/** 2026-11-09 QA R3-005: 도구 결과 없이 글로만 끝난 회차가 연속 이만큼이면 목표 루프가 사람에게 넘긴다(검증기 없는 자동 완료 경로). 새 설정 키 없음. */
export const MAX_CONSECUTIVE_NO_TOOL_TURNS = 3;

const DISABLED_COMPLETION_VERIFICATION: CompletionVerificationSettings = {
  enabled: false,
  command: undefined,
  scope: "full",
  mode: "no-regression",
  maxVerificationRetries: 2,
  timeoutMs: 180000,
};

export class GoalRuntime {
  constructor(
    private readonly store: GoalStore,
    private readonly workspaceRoot = process.cwd(),
    private readonly runtimeFactory?: GoalRuntimeFactory,
    private readonly decisionScoreThreshold = 0.65,
    private readonly completionVerification: CompletionVerificationSettings = DISABLED_COMPLETION_VERIFICATION,
    private readonly executionJournal?: ExecutionJournal,
    /**
     * Plan 153 (§4-C): how a discarded iteration is rolled back. Optional on purpose — when no
     * reverter is wired the keep/discard JUDGEMENT still runs and still lands in the goal events,
     * it just says the rollback could not be performed. Silently keeping a discarded iteration
     * while the user believes the policy is filtering would be the worst of the three outcomes.
     */
    private readonly iterationReverter?: IterationReverter,
  ) {}

  async iterate(goal: GoalRecord, signal?: AbortSignal, onRuntimeEvent?: (event: RuntimeEvent) => void): Promise<GoalRunResult> {
    if (goal.status !== "running") {
      const stopReason: RuntimeStopReason =
        goal.status === "completed" ? "final_answer" :
        goal.status === "failed"    ? (goal.lastStopReason ?? "tool_error") :
        "paused";
      return { goal, stopReason, message: `Goal is ${goal.status}.` };
    }
    if (goal.iteration >= goal.maxIterations) {
      goal.status = "failed";
      goal.lastStopReason = "max_iterations";
      pushGoalEvent(goal, "Goal reached max iterations.");
      await this.store.save(goal);
      return { goal, stopReason: "max_iterations", message: "Goal reached max iterations." };
    }
    // Goal-scoped auto-continue cap. When set, pause the goal once it has been resumed
    // maxAutoContinues times so users can review long-running goals without burning more
    // iterations. Independent of maxIterations (which is a hard upper bound) and
    // settings.runtime.maxAutoContinues (which governs the parent runtime loop).
    if (goal.maxAutoContinues !== undefined && goal.iteration >= goal.maxAutoContinues) {
      goal.status = "paused";
      goal.lastStopReason = "paused";
      goal.pauseReason = "budget";
      pushGoalEvent(goal, `Goal paused: auto-continue cap reached (${goal.iteration}/${goal.maxAutoContinues}).`);
      await this.store.save(goal);
      return { goal, stopReason: "paused", message: "Goal paused: auto-continue cap reached.", pauseKind: "user-gate" };
    }
    // Token budget enforcement: pause the goal if cumulative usage already exceeds the budget.
    // The budget is informational when 0/undefined; otherwise we stop before spending more tokens.
    // Use "paused" as the stop reason (rather than "incomplete") so auto-continue does not
    // immediately re-trigger and burn through more tokens — a budget exhaustion needs an
    // explicit user decision (raise budget, or manually resume).
    if (goal.tokenBudget && goal.tokenBudget > 0 && (goal.tokensUsed ?? 0) >= goal.tokenBudget) {
      goal.status = "paused";
      goal.lastStopReason = "paused";
      goal.pauseReason = "budget";
      pushGoalEvent(goal, `Goal paused: token budget exhausted (${goal.tokensUsed}/${goal.tokenBudget}).`);
      await this.store.save(goal);
      return { goal, stopReason: "paused", message: "Goal paused: token budget exhausted.", pauseKind: "budget" };
    }

    // Plan 124 (R-07/V-09): check strict-verifier misconfiguration at the GoalRuntime ENTRY — before the
    // iteration increment and any LLM turn — so EVERY entry point (direct /goal, a workflow-linked
    // resume, startup recovery) fails fast identically with runtime-call=0. requireVerifierForComplete=
    // true with no verifier command can never complete (a verifier that must pass but does not exist),
    // so running an LLM turn only burns an iteration before the same dead-end pause. The slash layer's
    // F-02 create/resume guard still catches this earlier when it can; this makes the invariant hold for
    // callers that bypass it (e.g. linked-workflow resume), and it is not approvable via /goal approve.
    if (goal.requireVerifierForComplete && !goal.verifierCommand) {
      goal.status = "paused";
      goal.lastStopReason = "paused";
      goal.pauseReason = "strict-verifier-missing";
      goal.pendingReviewApproval = false;
      pushGoalEvent(goal, "Goal paused before any iteration: requireVerifierForComplete=true but no verifier command is configured — set a verifier command or disable the strict flag (runtime call skipped).");
      await this.store.save(goal);
      return { goal, stopReason: "paused", message: "Goal paused: verifier required but not configured (requireVerifierForComplete=true).", pauseKind: "user-gate" };
    }

    // Plan 124 (F-02): a genuine new work iteration clears any stale review-approval flag from a
    // prior pause, so /goal approve can never complete a goal on the strength of an old review token.
    goal.iteration += 1;
    goal.pauseReason = undefined;
    goal.pendingReviewApproval = false;
    pushGoalEvent(goal, `Iteration ${goal.iteration} started.`);
    // 첫 줄은 회차 표지(`GOAL_PROMPT_HEADER`, Plan 167 리뷰 M-2)라서 사건 기록에는 예전처럼 `Goal:` 줄을 남긴다.
    pushGoalEvent(goal, `Goal prompt prepared: ${buildGoalPrompt(goal).split("\n").find((line) => line.startsWith("Goal: ")) ?? ""}`);
    if (this.completionVerification.enabled && this.completionVerification.mode === "no-regression" && !goal.completionVerificationBaseline) {
      const baseline = await captureCompletionBaseline(this.completionVerification, this.workspaceRoot, goal.maxVerifierOutputBytes ?? 4000);
      if (baseline) {
        goal.completionVerificationBaseline = baseline;
        pushGoalEvent(goal, `Completion verification baseline captured: ${baseline.command} (failed=${baseline.failed ?? "unknown"}, passed=${baseline.passed ?? "unknown"}).`);
        await this.store.save(goal);
      }
    }

    // If a runtime factory is provided, run an actual LLM work turn before verifying.
    let successfulRuntimeTools = 0;
    /*
     * Plan 153 §4-H: `successfulRuntimeTools` 는 읽기 도구도 센다. "이번 회차에 **무언가가
     * 바뀌었는가**" 는 다른 질문이라 따로 센다 — 파일 몇 개 읽고 계속 돌기만 하는 회전이
     * 정확히 이 판정이 잡으려는 것이다.
     */
    let implementationWork = 0;
    // Plan 124 (F-03): the LAST goal_progress decision the model reported this turn (if any). It gates
    // whether the verifier/completion/review gate runs at all — see the branch after the turn below.
    let goalDecision: "continue" | "blocked" | "ready_to_verify" | undefined;
    if (this.runtimeFactory) {
      let journalId: string | undefined;
      try {
        const runId = `goal:${goal.id}:${goal.iteration}:${Date.now()}`;
        journalId = this.executionJournal
          ? await this.executionJournal.begin({ scope: "goal", targetId: goal.id, sessionId: goal.sessionId, iteration: goal.iteration })
          : undefined;
        const { runtime, session } = await this.runtimeFactory({
          runId,
          mutationCheckpoint: (event) => journalId ? this.executionJournal!.recordMutation(journalId, event) : Promise.resolve(),
        });
        const goalPrompt = buildGoalPrompt(goal);
        // Forward the abort signal so users can interrupt long-running LLM turns.
        // Record key events (tool calls/errors and recoveries) so /goal status shows real progress.
        const runResult = await runtime.run({ prompt: goalPrompt, sessionId: session.id, abortSignal: signal }, (event) => {
          onRuntimeEvent?.(event);
          if (event.type === "status") pushGoalEvent(goal, `[runtime] ${event.message}`);
          else if (event.type === "tool-call") pushGoalEvent(goal, `[tool] ${event.name}`);
          else if (event.type === "tool-result") {
            // Plan 124 (F-03): capture the reported progress decision (goal_progress tool is only
            // registered for goal-iteration runs, so this never fires for other tools).
            if (event.name === "goal_progress" && event.result && typeof event.result === "object") {
              // Plan 124 (R-06/V-08): goal_progress is a pure CONTROL signal, not work. Counting it as a
              // successful tool would let a turn that ONLY reported ready_to_verify (no real mutation)
              // pass the no-work guard below (successfulRuntimeTools===0) and falsely auto-complete a
              // verifier-less goal. Exclude it so only genuine tool activity counts as work evidence.
              const d = (event.result as { decision?: unknown }).decision;
              if (d === "continue" || d === "blocked" || d === "ready_to_verify") goalDecision = d;
            } else {
              successfulRuntimeTools += 1;
              if (countsAsImplementationWork(event.name)) implementationWork += 1;
            }
          }
          else if (event.type === "tool-error") pushGoalEvent(goal, `[tool-error] ${event.name}: ${event.message}`);
          else if (event.type === "error") pushGoalEvent(goal, `[error] ${event.message}`);
          else if (event.type === "recovery") pushGoalEvent(goal, `[recovery] ${event.tool ?? "runtime"}: ${event.errorSummary ?? ""}`);
        });
        pushGoalEvent(goal, `LLM turn completed: stopReason=${runResult.stopReason} iterations=${runResult.iterations}`);
        goal.lastStopReason = runResult.stopReason;
        // Reset consecutive failure counter after a successful LLM turn so that a subsequent
        // verifier failure is counted independently, not added on top of prior LLM failures.
        if (runResult.success) goal.consecutiveFailures = 0;
        const turnTokens = (runResult.usage?.inputTokens ?? 0) + (runResult.usage?.outputTokens ?? 0);
        goal.tokensUsed = (goal.tokensUsed ?? 0) + turnTokens;
        if (goal.tokenBudget && goal.tokenBudget > 0) {
          pushGoalEvent(goal, `Token usage: ${goal.tokensUsed}/${goal.tokenBudget}`);
          // Check immediately after the turn so an overshoot is caught in the same iteration
          // rather than only at the start of the next (which would allow one extra overshoot).
          if (goal.tokensUsed >= goal.tokenBudget) {
            goal.status = "paused";
            goal.lastStopReason = "paused";
            goal.pauseReason = "budget";
            pushGoalEvent(goal, `Goal paused: token budget exhausted (${goal.tokensUsed}/${goal.tokenBudget}).`);
            await this.store.save(goal);
            return { goal, stopReason: "paused", message: "Goal paused: token budget exhausted.", pauseKind: "budget" };
          }
        }
        // Skip the verifier whenever the LLM run did not naturally complete. A verifier passing
        // on existing repo state could otherwise false-positively complete a goal whose LLM work
        // never finished. Only `final_answer` (or explicitly successful) advances to the verifier.
        // This includes aborted, awaiting_permission, awaiting_input, provider_error, incomplete,
        // max_iterations, tool_error, and any future non-success stop reasons.
        // Plan 118 F-14②: a user Stop surfaces as an aborted LLM turn. Pause WITHOUT counting it as a
        // consecutive failure — otherwise repeated Stops push the goal to `failed` and a deliberate
        // cancellation becomes indistinguishable from a real runtime error.
        if (signal?.aborted || runResult.stopReason === "aborted") {
          goal.status = "paused";
          goal.lastStopReason = "aborted";
          goal.pauseReason = "aborted";
          const leaseLost = leaseLostFromSignal(signal);
          pushGoalEvent(goal, leaseLost ? goalLeaseLostMessage(leaseLost) : "Goal paused: run stopped by user (user_cancelled).");
          await this.store.save(goal);
          return { goal, stopReason: "aborted", message: leaseLost ? goalLeaseLostMessage(leaseLost) : "Goal paused: run stopped by user." };
        }
        if (!runResult.success) {
          goal.status = "paused";
          // Count LLM non-completion as a consecutive failure so maxConsecutiveFailures also
          // applies to repeated incomplete/tool_error LLM turns, not only verifier failures.
          goal.consecutiveFailures = (goal.consecutiveFailures ?? 0) + 1;
          const hitConsecutiveCap = goal.maxConsecutiveFailures !== undefined && goal.consecutiveFailures >= goal.maxConsecutiveFailures;
          if (hitConsecutiveCap) {
            goal.status = "failed";
            goal.lastStopReason = "tool_error";
            pushGoalEvent(goal, `Goal failed: consecutive failures cap reached (${goal.consecutiveFailures}/${goal.maxConsecutiveFailures}) after LLM turn ${runResult.stopReason}.`);
            await this.store.save(goal);
            return { goal, stopReason: "tool_error", message: `Goal failed: consecutive failures cap.` };
          }
          goal.pauseReason = "recoverable";
          pushGoalEvent(goal, `Verifier skipped because LLM turn ended with ${runResult.stopReason} (not final_answer).`);
          await this.store.save(goal);
          // Plan 118 F-05: a non-success LLM turn is transient — the next iteration gives the model
          // another attempt, so ralph/goal loops should auto-retry it (bounded by maxConsecutiveFailures).
          return { goal, stopReason: runResult.stopReason, message: `Goal paused: LLM turn ended with ${runResult.stopReason}.`, pauseKind: "recoverable" };
        }
      } catch (error) {
        // Plan 118 F-14②: a Stop that surfaces as a thrown AbortError is a user cancellation, not a
        // failure — pause without incrementing consecutiveFailures.
        if (signal?.aborted) {
          goal.status = "paused";
          goal.lastStopReason = "aborted";
          goal.pauseReason = "aborted";
          const leaseLost = leaseLostFromSignal(signal);
          pushGoalEvent(goal, leaseLost ? goalLeaseLostMessage(leaseLost) : "Goal paused: run stopped by user (user_cancelled).");
          await this.store.save(goal);
          return { goal, stopReason: "aborted", message: leaseLost ? goalLeaseLostMessage(leaseLost) : "Goal paused: run stopped by user." };
        }
        const message = error instanceof Error ? error.message : String(error);
        pushGoalEvent(goal, `LLM turn failed: ${message}`);
        goal.consecutiveFailures = (goal.consecutiveFailures ?? 0) + 1;
        const hitConsecutiveCap = goal.maxConsecutiveFailures !== undefined && goal.consecutiveFailures >= goal.maxConsecutiveFailures;
        goal.status = hitConsecutiveCap ? "failed" : "paused";
        goal.lastStopReason = "tool_error";
        if (!hitConsecutiveCap) goal.pauseReason = "recoverable";
        if (hitConsecutiveCap) {
          pushGoalEvent(goal, `Goal failed: consecutive failures cap reached (${goal.consecutiveFailures}/${goal.maxConsecutiveFailures}) after LLM throw.`);
        }
        await this.store.save(goal);
        return { goal, stopReason: "tool_error", message: `Goal LLM turn failed: ${message}`, pauseKind: "recoverable" };
      } finally {
        if (journalId) await this.executionJournal?.complete(journalId).catch(() => undefined);
      }
    }

    // Plan 124 (F-03): honor the model's reported progress decision BEFORE running any completion gate.
    // - "continue": the model made progress but has more work to do — advance to the next bounded
    //   iteration WITHOUT a user gate (pauseKind "recoverable" so runGoalLoop auto-continues; the
    //   iteration/consecutive-failure/token caps still bound it). This stops a mid-progress turn
    //   ("created an agent, will run it next") from pausing the goal for review every iteration.
    // - "blocked": the model cannot proceed without user input — pause as a user-gate.
    // Only "ready_to_verify" (or no signal at all) falls through to the verifier/completion/review gate
    // below, so a goal with no goal_progress call keeps its exact pre-F-03 behavior.
    // Plan 124 (R-06): a submitted signal (any of the three) clears the missing-signal streak.
    if (goalDecision !== undefined) goal.consecutiveProgressMissing = 0;
    // 2026-11-09 QA R3-005: 도구 결과가 하나라도 있었으면 "글로만 답한 연속 회차" 는 끊긴다.
    if (successfulRuntimeTools > 0) goal.consecutiveNoToolTurns = 0;
    /*
     * Plan 153 §4-H — 조용한 회차를 센다.
     *
     * 세는 것은 **끄지 않는다**(설정하지 않아도 카운터는 돈다) — 상태를 남겨 두면 `/goal status`
     * 에서 회전을 눈으로 볼 수 있고, 나중에 켜도 즉시 의미가 생긴다. 켜지 않은 목표에서
     * 달라지는 것은 아무것도 없다: `quietStop` 이 false 로 남아 아래 어느 분기도 타지 않는다.
     */
    if (this.runtimeFactory) {
      goal.consecutiveQuietWaves = implementationWork > 0 ? 0 : (goal.consecutiveQuietWaves ?? 0) + 1;
    }
    const quietStop =
      goal.quietWavesToStop !== undefined &&
      goal.quietWavesToStop > 0 &&
      (goal.consecutiveQuietWaves ?? 0) >= goal.quietWavesToStop;
    const quietMessage = `${goal.consecutiveQuietWaves ?? 0}회 연속으로 아무것도 바뀌지 않았습니다 (조용한 회차 상한 ${goal.quietWavesToStop}). 목표가 제자리를 돌고 있습니다 — 사람이 보고 방향을 정해야 합니다.`;

    /*
     * 상한에 닿았으면 모델의 "계속" 보고를 **믿지 않고** 검증기까지 내려간다. 말로는 계속이라
     * 하면서 아무것도 안 바뀌는 상태가 정확히 이 판정이 잡으려는 회전이다. 검증기가 통과하면
     * 아래에서 그대로 완료된다 — 멈춤이 완료를 가리지 않는다.
     */
    if (goalDecision === "continue" && !quietStop) {
      // Plan 124 (R-06): "continue" is a RUNNING-internal transition, NOT a user-visible pause. Keeping
      // the status "running" (instead of flickering to "paused" between iterations) means /goal status
      // and the emitted event show the goal as actively progressing, not stopped. runGoalLoop re-iterates
      // a "running" result directly (its `status === "running"` branch), and its post-loop safety demotes
      // a still-running goal to "paused" if the loop ever exits (hardBound/abort), so a crash mid-continue
      // is still reconciled correctly (reconcileStaleRunning also demotes an orphaned running goal at
      // startup). pauseKind stays "recoverable" for backward-compatible callers, but the running status
      // takes precedence in the loop.
      goal.status = "running";
      goal.lastStopReason = "incomplete";
      goal.pauseReason = "in-progress";
      pushGoalEvent(goal, "Goal in progress: model reported more work to do (goal_progress=continue) — continuing to the next iteration.");
      await this.store.save(goal);
      return { goal, stopReason: "incomplete", message: "Goal in progress; continuing to next iteration.", pauseKind: "recoverable" };
    }
    if (goalDecision === "blocked") {
      goal.status = "paused";
      goal.lastStopReason = "paused";
      goal.pauseReason = "blocked";
      pushGoalEvent(goal, "Goal blocked: model reported it needs user input (goal_progress=blocked).");
      await this.store.save(goal);
      return { goal, stopReason: "paused", message: "Goal blocked: needs user input.", pauseKind: "user-gate" };
    }

    // Plan 124 (R-06/V-08): the goal loop must NOT guess completion from work-presence. In the
    // no-verifier path (where completion would otherwise be inferred), a turn that did real work but did
    // NOT submit an explicit `ready_to_verify` signal is ambiguous — do not auto-complete or send it to a
    // (false) review. Instead advance as `progress-missing`: the first occurrence re-prompts on the next
    // bounded iteration (recoverable, auto-continued by runGoalLoop; the goal prompt already asks for
    // goal_progress); a second consecutive miss pauses for user attention (user-gate). A configured
    // verifier stays authoritative (skip this — the verifier, not the signal, decides), and a no-work
    // turn keeps its existing no-work pause below. An explicit `ready_to_verify` (or a verifier-only run
    // with no factory) is unaffected and reaches the completion/review gate as before.
    const hasVerifierForR06 = !!goal.verifierCommand?.trim();
    if (goalDecision === undefined && this.runtimeFactory && successfulRuntimeTools > 0 && !hasVerifierForR06) {
      goal.consecutiveProgressMissing = (goal.consecutiveProgressMissing ?? 0) + 1;
      goal.status = "paused";
      goal.lastStopReason = "paused";
      goal.pauseReason = "progress-missing";
      if (goal.consecutiveProgressMissing >= 2) {
        pushGoalEvent(goal, "Goal paused: the model did work but did not submit a goal_progress signal across consecutive iterations — user attention needed (resume to keep trying).");
        await this.store.save(goal);
        return { goal, stopReason: "paused", message: "Goal paused: progress signal still missing after a retry.", pauseKind: "user-gate" };
      }
      pushGoalEvent(goal, "Goal did work but did not report goal_progress — re-prompting on the next iteration instead of guessing completion (progress-missing).");
      await this.store.save(goal);
      return { goal, stopReason: "paused", message: "Goal progress signal missing; re-prompting on the next iteration.", pauseKind: "recoverable" };
    }

    const verifier = await runVerifier(
      goal.verifierCommand,
      this.workspaceRoot,
      goal.verifierTimeoutMs ?? 120000,
      goal.maxVerifierOutputBytes ?? 4000,
      this.decisionScoreThreshold,
    );
    if (verifier.configured) {
      pushGoalEvent(goal, `Verifier ${verifier.ok ? "passed" : "failed"}: ${verifier.output}`);
      /*
       * Plan 153 §4-C — 이 회차를 **남길지 버릴지** 정한다.
       *
       * 통과/실패와 별개의 판단이다. 검증기가 `pass:true` 를 주면서도 점수가 0.9 에서 0.6 으로
       * 떨어질 수 있고, 그때 지금까지의 동작은 그 악화된 상태를 다음 회차의 출발점으로 삼았다.
       *
       * 기본값(`pass_only`)에서는 아무것도 달라지지 않는다 — 되돌리기는 작업물을 지우는 일이라
       * 사용자가 `score_improvement` 를 고를 때만 일어난다.
       */
      await this.applyKeepPolicy(goal, verifier.output);
      if (verifier.ok) {
        const completionGate = await this.runCompletionGate(goal, signal);
        if (completionGate) return completionGate;
        goal.status = "completed";
        goal.lastStopReason = "final_answer";
        // Reset failure counters on success.
        goal.consecutiveFailures = 0;
        await this.store.save(goal);
        return { goal, stopReason: "final_answer", message: GOAL_COMPLETED_BY_VERIFIER };
      }
      // Track verifier failures and consecutive failures; fail the goal if either cap is hit.
      goal.verifierFailures = (goal.verifierFailures ?? 0) + 1;
      goal.consecutiveFailures = (goal.consecutiveFailures ?? 0) + 1;
      const hitVerifierCap = goal.maxVerifierFailures !== undefined && goal.verifierFailures >= goal.maxVerifierFailures;
      const hitConsecutiveCap = goal.maxConsecutiveFailures !== undefined && goal.consecutiveFailures >= goal.maxConsecutiveFailures;
      if (hitVerifierCap || hitConsecutiveCap) {
        goal.status = "failed";
        goal.lastStopReason = "tool_error";
        const reason = hitVerifierCap
          ? `verifier failures cap (${goal.verifierFailures}/${goal.maxVerifierFailures})`
          : `consecutive failures cap (${goal.consecutiveFailures}/${goal.maxConsecutiveFailures})`;
        pushGoalEvent(goal, `Goal failed: ${reason}.`);
        await this.store.save(goal);
        return { goal, stopReason: "tool_error", message: `Goal failed: ${reason}.` };
      }
      goal.lastStopReason = "paused";
      goal.status = "paused";
      /*
       * Plan 153 §4-H: 검증기가 실패하는 중이고 연속 N 회차 동안 아무것도 바뀌지 않았다면,
       * 다시 돌려도 같은 자리다. `recoverable` 로 두면 자동 재시도가 그 회전을 이어 간다 —
       * 남은 회차를 전부 태우는 바로 그 동작이다. 사람에게 넘긴다.
       */
      if (quietStop) {
        goal.pauseReason = "user-gate" as GoalRecord["pauseReason"];
        pushGoalEvent(goal, quietMessage);
        await this.store.save(goal);
        return { goal, stopReason: "paused", message: quietMessage, pauseKind: "user-gate" };
      }
      goal.pauseReason = "recoverable";
      await this.store.save(goal);
      // Plan 118 F-05: verifier failure (below the failure caps) is recoverable — the next iteration
      // re-runs the LLM to fix it, then re-verifies. maxVerifierFailures/maxConsecutiveFailures bound it.
      return { goal, stopReason: "paused", message: "Verifier failed; goal paused for review.", pauseKind: "recoverable" };
    }

    const completionGate = await this.runCompletionGate(goal, signal);
    if (completionGate) return completionGate;

    // No verifier configured. requireVerifierForComplete blocks auto-complete entirely.
    // Plan 124 (F-02): this is a dead-end (a verifier can never pass because none is configured), so
    // it is NOT approvable via /goal approve — the reason is typed distinctly so the command refuses.
    // The slash layer now rejects this combination before any iteration runs; this remains as a
    // defensive stop for goals created before that guard existed.
    if (goal.requireVerifierForComplete) {
      pushGoalEvent(goal, "No verifier configured; goal paused: requireVerifierForComplete=true requires a verifier command.");
      goal.lastStopReason = "paused";
      goal.status = "paused";
      goal.pauseReason = "strict-verifier-missing";
      await this.store.save(goal);
      return { goal, stopReason: "paused", message: "Goal paused: verifier required but not configured (requireVerifierForComplete=true).", pauseKind: "user-gate" };
    }
    // Auto-complete only when explicitly enabled AND the user review requirement is not set.
    // requireUserReviewOnNoVerifier takes precedence.
    if (goal.autoCompleteWithoutVerifier && !goal.requireUserReviewOnNoVerifier) {
      if (this.runtimeFactory && successfulRuntimeTools === 0) {
        /*
         * 도구 없이 글만 돌려주는 회차는 무한히 다시 돌지 않는다 (2026-11-09 QA R3-005).
         *
         * 이 회차는 `recoverable` 이라 `runGoalLoop` 가 곧바로 다음 회차를 돌렸고, 연속 실패 계수는 올리지 않았다(완료된 턴은 계수를 0 으로 되돌린다).
         * 그래서 도구를 부르지 않는 모델이면 `goal.maxIterations`(기본 999)까지 — 실측 40초에 135회 — 같은 요청을 되풀이했다.
         * 연속 N 회차 도구 결과가 없으면 사람에게 넘긴다. 넘길 때 계수를 0 으로 되돌려, `/goal resume` 은 새로 N 회를 준다.
         */
        goal.consecutiveNoToolTurns = (goal.consecutiveNoToolTurns ?? 0) + 1;
        goal.lastStopReason = "paused";
        goal.status = "paused";
        if (goal.consecutiveNoToolTurns >= MAX_CONSECUTIVE_NO_TOOL_TURNS) {
          const stuck = `${goal.consecutiveNoToolTurns}회 연속으로 도구를 한 번도 쓰지 못하고 글로만 답했습니다. 모델이 이 작업을 실제로 수행하지 않고 있습니다 — 모델이 도구 호출을 지원하는지 확인한 뒤 /goal resume 으로 다시 시도하세요.`;
          goal.consecutiveNoToolTurns = 0; // resume 은 새로 시도할 기회를 준다
          goal.pauseReason = "progress-missing";
          pushGoalEvent(goal, `Goal paused: ${stuck}`);
          await this.store.save(goal);
          return { goal, stopReason: "paused", message: `Goal paused: ${stuck}`, pauseKind: "user-gate" };
        }
        pushGoalEvent(goal, "No verifier configured; goal paused because the LLM turn completed without any successful tool result.");
        goal.pauseReason = "recoverable";
        await this.store.save(goal);
        return { goal, stopReason: "paused", message: "Goal paused: no successful tool result without verifier.", pauseKind: "recoverable" };
      }
      goal.status = "completed";
      goal.lastStopReason = "final_answer";
      // Reset consecutive failure counters on success — mirrors the verifier-pass path.
      goal.consecutiveFailures = 0;
      pushGoalEvent(goal, "No verifier configured; goal auto-completed via autoCompleteWithoutVerifier=true.");
      await this.store.save(goal);
      return { goal, stopReason: "final_answer", message: "Goal completed (no verifier configured)." };
    }
    // Plan 124 (F-02): a verifier-less iteration that DID real work is a pure review checkpoint —
    // mark it approvable so `/goal approve` completes it without spending another LLM iteration.
    pushGoalEvent(goal, "No verifier configured; goal paused for user review (approve to complete).");
    goal.lastStopReason = "paused";
    goal.status = "paused";
    goal.pauseReason = "review";
    goal.pendingReviewApproval = true;
    await this.store.save(goal);
    return { goal, stopReason: "paused", message: "Goal iteration recorded; user review required without verifier (approve to complete).", pauseKind: "user-gate" };
  }

  /**
   * Plan 153 §4-C: judge this iteration against the kept score and roll it back when it regressed.
   *
   * Never throws and never changes the goal's status — a keep/discard judgement must not become a
   * new way for the loop to die. Everything it decides is written into the goal's events, including
   * the cases where it could NOT act, because the failure mode this closes is precisely a user who
   * believes the policy is filtering while it silently is not.
   */
  private async applyKeepPolicy(goal: GoalRecord, verifierOutput: string): Promise<void> {
    const policy = goal.keepPolicy ?? "pass_only";
    if (policy === "pass_only") return;

    const outcome = keepDecision({ policy, keptScore: goal.keptScore, result: parseEvaluatorResult(verifierOutput) });
    goal.keptScore = outcome.keptScore;

    if (outcome.decision !== "discard") {
      pushGoalEvent(goal, `Keep policy (${policy}): ${outcome.decision} — ${outcome.reason}`);
      return;
    }

    if (!this.iterationReverter) {
      // 판정은 살아 있고 되돌리기만 없다. 그 사실을 그대로 적는다.
      pushGoalEvent(goal, `Keep policy (${policy}): discard — ${outcome.reason} BUT no rollback is wired for this host, so the iteration was KEPT. Enable undo checkpoints or set the policy to pass_only.`);
      return;
    }
    try {
      const reverted = await this.iterationReverter.revertIteration(goal.sessionId);
      pushGoalEvent(
        goal,
        reverted.reverted
          ? `Keep policy (${policy}): discard — ${outcome.reason} Rolled back: ${reverted.detail}`
          : `Keep policy (${policy}): discard — ${outcome.reason} Rollback did NOT happen (${reverted.detail}); the iteration was KEPT.`,
      );
    } catch (error) {
      pushGoalEvent(goal, `Keep policy (${policy}): discard — ${outcome.reason} Rollback threw (${(error as Error).message}); the iteration was KEPT.`);
    }
  }

  private async runCompletionGate(goal: GoalRecord, signal?: AbortSignal): Promise<GoalRunResult | undefined> {
    const result = await runConfiguredCompletionVerifier(
      this.completionVerification,
      this.workspaceRoot,
      goal.completionVerificationBaseline,
      goal.maxVerifierOutputBytes ?? 4000,
      signal, // Plan 117 F-04: a Stop mid-goal-loop must interrupt the verifier command immediately.
    );
    if (!result.configured) return undefined;
    pushGoalEvent(goal, `Completion verification ${result.ok ? "passed" : "failed"}: ${result.command} (failed=${result.failed ?? "unknown"}, passed=${result.passed ?? "unknown"}).`);
    if (result.ok) {
      goal.status = "completed";
      goal.lastStopReason = "final_answer";
      goal.consecutiveFailures = 0;
      await this.store.save(goal);
      return { goal, stopReason: "final_answer", message: GOAL_COMPLETED_BY_COMPLETION_VERIFICATION };
    }
    goal.verifierFailures = (goal.verifierFailures ?? 0) + 1;
    goal.consecutiveFailures = (goal.consecutiveFailures ?? 0) + 1;
    const hitVerifierCap = goal.maxVerifierFailures !== undefined && goal.verifierFailures >= goal.maxVerifierFailures;
    const hitConsecutiveCap = goal.maxConsecutiveFailures !== undefined && goal.consecutiveFailures >= goal.maxConsecutiveFailures;
    goal.status = hitVerifierCap || hitConsecutiveCap ? "failed" : "paused";
    goal.lastStopReason = goal.status === "failed" ? "tool_error" : "paused";
    if (goal.status === "paused") goal.pauseReason = "recoverable";
    pushGoalEvent(goal, `Completion verification failed output: ${result.output}`);
    await this.store.save(goal);
    return {
      goal,
      stopReason: goal.lastStopReason,
      message: goal.status === "failed" ? "Goal failed: completion verification failed." : "Goal paused: completion verification failed.",
      // Plan 118 F-05: a completion-gate failure that only paused (caps not yet hit) is recoverable.
      pauseKind: goal.status === "failed" ? undefined : "recoverable",
    };
  }
}

export async function runVerifier(
  command: string | undefined,
  workspaceRoot: string,
  timeoutMs: number,
  maxOutputBytes: number,
  scoreThreshold = 0.65,
): Promise<{ configured: boolean; ok: boolean; output: string }> {
  if (!command) return { configured: false, ok: false, output: "" };
  const tokens = classifyAndTokenizeShellFreeCommand(command, workspaceRoot, { allowPipeAndRedirect: true, allowAndSequence: true });
  if (!tokens.ok) return { configured: true, ok: false, output: `verifier refused: ${tokens.reason}` };
  if (!tokens.tokens.length) return { configured: true, ok: false, output: "verifier command is empty" };
  // C-01: a shell-wrapped command (["sh","-c",cmd] — a pipe/redirect or `&&` chain) must launch
  // through the host shell (cmd.exe on Windows), not execFile("sh") which does not exist there.
  const isShellWrapped = tokens.tokens[0] === "sh" && tokens.tokens[1] === "-c";
  const resolved = isShellWrapped ? resolveShellCommand(command) : resolveTokenizedCommand(tokens.tokens);
  const { file, args } = resolved;
  const safeTimeout = Math.max(1000, timeoutMs);
  // maxBuffer holds raw bytes; we still slice the captured output to maxOutputBytes for the agent.
  const bufferCap = Math.max(maxOutputBytes * 2, 64 * 1024);
  const platform = currentPlatform();
  return new Promise((resolve) => {
    let settled = false;
    const finish = (result: { configured: boolean; ok: boolean; output: string }): void => {
      if (settled) return;
      settled = true;
      clearTimeout(softTimeoutTimer);
      clearTimeout(hardDeadlineTimer);
      resolve(result);
    };
    // Plan 108 (follow-up): this verifier drives repeated background goal/ralph iterations — our own
    // timer + killProcessTree (whole process tree) replaces execFile's built-in `timeout` (direct
    // child only), which otherwise leaked an orphaned grandchild process on every timed-out iteration.
    // Plan 109/111 (Z-B/Z-F): captured before spawn for killWindowsDescendants' PID-reuse guard below.
    const spawnedAtMs = Date.now();
    const child = execFile(file, args, {
      cwd: workspaceRoot,
      shell: false,
      maxBuffer: bufferCap,
      ...(platform === "posix" ? { detached: true } : {}),
      ...shellExecExtraOptions(resolved),
    }, (error, stdout, stderr) => {
      // ENOENT means the executable itself was not found (e.g. a natural-language description was
      // passed instead of a runnable command). Surface that distinctly so the failure is actionable
      // rather than collapsing into a generic "exited with failure".
      if ((error as { code?: string } | null)?.code === "ENOENT") {
        finish({ configured: true, ok: false, output: `command not found: ${file} — verifier expects a runnable shell command (e.g. "npm test", "npm run typecheck"), not a description` });
        return;
      }
      const output = `${stdout}${stderr}`.trim().slice(0, maxOutputBytes);
      const semantic = evaluateVerifierOutput({ exitOk: !error, output });
      // Apply confidence threshold only when output contains semantic signal keywords.
      // Clean probe commands (e.g. `node --version`) have no signal → threshold is irrelevant.
      const outputHasSignal = /\b(fail(?:ed|ure)?|error|exception|pass(?:ed)?|success|ok|completed|all tests passed)\b/i.test(output);
      const ok = semantic.ok && (!outputHasSignal || semantic.confidence >= scoreThreshold);
      finish({ configured: true, ok, output: output || semantic.reason });
    });
    const softTimeoutTimer = setTimeout(() => killProcessTree(child.pid), safeTimeout);
    (softTimeoutTimer as unknown as { unref?: () => void }).unref?.();
    const hardDeadlineTimer = setTimeout(() => {
      // Plan 109/111 (Z-B/Z-F): one more kill attempt on Windows before forcing a result — see
      // CompletionVerifier.ts's identical comment for why (Z-4: direct child died before the soft
      // timeout's taskkill /T ran, so a grandchild holding the pipes survived). Fire-and-forget.
      if (platform === "win32" && child.pid) {
        void killWindowsDescendants([{ pid: child.pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(child) }]); // J-G (종합 QA 2026-10-17)
      }
      finish({ configured: true, ok: false, output: `verifier timed out after ${safeTimeout}ms and its process (tree) did not exit in time` });
    }, safeTimeout + VERIFIER_HARD_DEADLINE_GRACE_MS);
    (hardDeadlineTimer as unknown as { unref?: () => void }).unref?.();
  });
}

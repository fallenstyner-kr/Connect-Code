/**
 * Plan 124 (R-01/R-02): a typed "pending gate" describing WHY a plan/goal is paused and, therefore,
 * which explicit user command may act on it. Both PlanStore and GoalStore migrate legacy paused
 * records into one of these kinds so `approve`/`resume` can never silently complete or re-run work.
 *
 * The transition rules live in ONE pure reducer (`decideGateTransition`) shared by the plan and goal
 * slash handlers, so "what approve/resume is allowed to do" is defined once and unit-tested as a table
 * rather than re-implemented (and drifting) per host command.
 */

export type PendingGateKind =
  | "review" // work finished, awaiting the user's review approval — approvable, never re-run
  | "recoverable" // a transient failure — resume re-runs; approve is meaningless here
  | "budget" // token/auto-continue budget exhausted — needs a budget change, not an approval
  | "blocked" // needs user input to proceed — resume re-runs once the user has acted
  | "unknown-after-crash"
  | "legacy-ambiguous"; // migrated from a pre-schemaVersion paused record whose true reason is unknown

export interface PendingGate {
  kind: PendingGateKind;
  createdAt: string;
  /** Optional correlation token (e.g. the phase id a review approval targets). */
  token?: string;
}

export type GateCommand = "approve" | "resume";

export type GateDecision =
  | { action: "complete" } // finish the record WITHOUT another runtime turn
  | { action: "rerun" } // run another (bounded) runtime turn
  | { action: "reject"; reason: string }; // refuse: neither complete nor re-run

/**
 * 멈춘 계획 단계에서 **엔진이 실제로 받는** 회복 명령 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015 · D-BUG-005).
 *
 * 세 호스트가 손잡이를 따로 골랐다 — VS Code 웹뷰는 `pendingReviewApproval`/`budgetExhausted` 를 보고, 데스크톱
 * `planPhaseCommandsOf` 는 `budgetExhausted` 만 보고, CLI `/plan-execute status` 는 언제나 "resume (or approve…)" 라고 했다.
 * 그래서 진척 없이 반복 상한에 닿은 단계는 VS Code 에서 [Resume plan] 하나, 데스크톱에서는 손잡이가 없었고, 변경 뒤 멈춘
 * 단계(`failureAfterWork`)는 CLI 가 권한 resume 이 검토 게이트로 빠졌다. 이 표 하나를 엔진 · 호스트가 함께 쓴다
 * (`/plan-execute approve` 의 수락 판정 · `buildPlanRuntimeEvent().recovery` · status 의 next 줄).
 *
 *   승인 대기(pendingReviewApproval)   approve · retry-phase   (resume 은 거절된다)
 *   예산 소진(budgetExhausted)         resume · approve        (resume 은 새 예산의 이어 가기)
 *   변경 뒤 멈춤(failureAfterWork)     approve · retry-phase   (resume 은 검토 게이트를 여는 것뿐이다)
 *   그 밖의 멈춤(진척 없는 상한 등)    resume                  (approve 는 하지 않은 일을 완료로 만든다)
 *   실패(failed)                       retry-phase             (단계 지정 resume 은 "is failed" 로 거절된다)
 */
export type PlanRecoveryAction = "resume" | "approve" | "retry-phase";

export interface PlanRecoveryPhaseView {
  id?: string;
  status?: string;
  pendingReviewApproval?: boolean;
  budgetExhausted?: boolean;
  workEvidence?: { failureAfterWork?: boolean; mutationCount?: number };
  effect?: string;
}

/**
 * `retry-phase` 가 다시 하기 전에 **확인**을 받아야 하는 단계인가 — 이미 변경을 한(관측) 또는 변경한다고 선언한 단계 (Plan 153 §4-B).
 * 대화형이면 묻고, 비대화형(CLI · 자율)이면 `force` 없이 거절한다. 안내가 이것을 말하지 않으면 권한 명령이 거절된다 (review19 L-1).
 * `/plan-execute retry-phase` 의 판정과 안내가 이 함수 하나를 쓴다.
 */
export function retryPhaseNeedsConfirmation(phase: Pick<PlanRecoveryPhaseView, "workEvidence" | "effect">): boolean {
  if (phase.effect === "idempotent") return false;
  return phase.effect === "mutating" || (phase.workEvidence?.mutationCount ?? 0) > 0;
}

/** 안내 문장에 쓰는 명령 하나 — 확인이 필요한 retry-phase 는 그 사실과 `force` 를 함께 말한다 (review19 L-1). */
export function planRecoveryCommandText(action: PlanRecoveryAction, phaseId: string, needsConfirmation: boolean): string {
  const command = `/plan-execute ${action} ${phaseId}`;
  return action === "retry-phase" && needsConfirmation ? `${command} (already changed files — confirm, or add force)` : command;
}

export function planPhaseRecoveryActions(phase: PlanRecoveryPhaseView): PlanRecoveryAction[] {
  if (phase.status === "failed") return ["retry-phase"];
  if (phase.status !== "paused") return [];
  if (phase.pendingReviewApproval) return ["approve", "retry-phase"];
  if (phase.budgetExhausted) return ["resume", "approve"];
  if (phase.workEvidence?.failureAfterWork) return ["approve", "retry-phase"];
  return ["resume"];
}

/**
 * 멈춘(paused · failed) 계획에서 손잡이를 낼 단계 하나와 그 명령들. 승인 대기 단계가 먼저다 — 단계를 지정하지 않은 resume 도
 * 승인 대기를 먼저 거절한다. 그다음 현재 단계, 그다음 손잡이가 있는 첫 단계. 진행 중 · 완료 계획은 없다.
 */
export function planRecoveryOf(plan: {
  status?: string;
  currentPhaseId?: string;
  phases: ReadonlyArray<PlanRecoveryPhaseView>;
}): { phaseId: string; actions: PlanRecoveryAction[]; retryNeedsConfirmation?: true } | undefined {
  if (plan.status !== "paused" && plan.status !== "failed") return undefined;
  const named = plan.phases.filter((phase): phase is PlanRecoveryPhaseView & { id: string } => typeof phase.id === "string" && phase.id.length > 0);
  const review = named.find((phase) => phase.status === "paused" && phase.pendingReviewApproval);
  const current = named.find((phase) => phase.id === plan.currentPhaseId && planPhaseRecoveryActions(phase).length > 0);
  const target = review ?? current ?? named.find((phase) => planPhaseRecoveryActions(phase).length > 0);
  if (!target) return undefined;
  const actions = planPhaseRecoveryActions(target);
  // retry-phase 를 권하는데 그 단계가 확인을 받아야 하면 표시한다 — 호스트 버튼 · 안내 문장이 그 사실을 말한다 (review19 L-1).
  const confirm = actions.includes("retry-phase") && retryPhaseNeedsConfirmation(target);
  return { phaseId: target.id, actions, ...(confirm ? { retryNeedsConfirmation: true as const } : {}) };
}

/**
 * The single source of truth for approve/resume semantics.
 *
 * Invariants (the R-02 transition table):
 *  - approve completes ONLY a "review" gate; for legacy-ambiguous it completes ONLY as the user's
 *    explicit assertion that the work is done (there is no other way to close such a record as done).
 *  - approve is rejected for recoverable/budget/blocked — approving those would bypass a real failure,
 *    a budget limit, or a still-open input request.
 *  - resume re-runs recoverable/budget/blocked (a transient/needs-another-turn state), but NEVER a
 *    review gate (that is what approve is for) and NEVER a legacy-ambiguous gate as a *blind* resume —
 *    the caller must route legacy-ambiguous resume through an explicit, phase-targeted path instead.
 */
export function decideGateTransition(kind: PendingGateKind, command: GateCommand): GateDecision {
  if (command === "approve") {
    if (kind === "review") return { action: "complete" };
    if (kind === "legacy-ambiguous") return { action: "complete" }; // explicit user assertion only
    return {
      action: "reject",
      reason: `Cannot approve: paused for "${kind}", not a review checkpoint. Use resume to continue it.`,
    };
  }
  // command === "resume"
  switch (kind) {
    case "recoverable":
    case "budget":
    case "blocked":
    case "unknown-after-crash":
      return { action: "rerun" };
    case "review":
      return {
        action: "reject",
        reason: "This is a review checkpoint — use approve to complete it, not resume.",
      };
    case "legacy-ambiguous":
      return {
        action: "reject",
        reason:
          "This paused record predates the review-approval model, so its state is ambiguous. Use approve if the work was already done, or target a specific phase explicitly to re-run it.",
      };
  }
}

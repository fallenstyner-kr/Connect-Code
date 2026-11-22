import type { CoworkTaskPlan, CoworkTaskPlanStep, CoworkTaskPlanStepStatus } from "../contracts/project.js";

/**
 * Maps runtime events onto plan steps (GUI_Plan 39 §8.4, P1-06).
 *
 * The plan used to be a static list rendered next to a run that never touched
 * it, so progress was decorative. Two rules keep it from becoming *wrong*,
 * which is worse than decorative:
 *
 *   1. **A tool success does not complete a mutating step.** §8.4 is explicit:
 *      the proposal has to exist and validate first. A model that calls
 *      `create_proposal` and gets an ok back has not produced a reviewable
 *      change yet, and marking the step done there is how a task reports
 *      success with nothing to show for it.
 *   2. **Terminal states do not reopen.** A late event from a previous attempt
 *      would otherwise drag a finished step back to `running`; §8.5 requires
 *      stale attempts to be ignored, so the reducer refuses the transition
 *      instead of trusting arrival order.
 */

export type PlanProgressEvent =
  | { type: "route.selected"; stepId: string; capabilityId: string; at: string }
  | { type: "tool.started"; stepId: string; at: string }
  | { type: "tool.progress"; stepId: string; current: number; total: number; unit: string }
  | { type: "approval.requested"; stepId: string }
  | { type: "question.requested"; stepId: string }
  | { type: "tool.succeeded"; stepId: string; at: string; mutating: boolean }
  | { type: "proposal.ready"; stepId: string; at: string }
  | { type: "tool.failed"; stepId: string; at: string; errorCode: string; willRetry: boolean }
  | { type: "run.cancelled"; at: string };

/** States no event may leave. */
const TERMINAL: ReadonlySet<CoworkTaskPlanStepStatus> = new Set(["done", "skipped", "failed", "cancelled"]);

export interface PlanProgressContext {
  /** Rejects events from an earlier attempt of the same plan. */
  planId: string;
  attempt?: number;
  lastAppliedAttempt?: number;
}

export interface PlanProgressResult {
  plan: CoworkTaskPlan;
  changed: boolean;
  /** Set when the event was dropped, so the caller can log it rather than guess. */
  ignoredReason?: "unknown-step" | "terminal-step" | "stale-attempt" | "plan-mismatch";
}

export function applyPlanProgress(
  plan: CoworkTaskPlan,
  event: PlanProgressEvent,
  context: PlanProgressContext,
  now: string = new Date().toISOString(),
): PlanProgressResult {
  if (context.planId !== plan.planId) return { plan, changed: false, ignoredReason: "plan-mismatch" };
  if (context.attempt !== undefined && context.lastAppliedAttempt !== undefined && context.attempt < context.lastAppliedAttempt) {
    return { plan, changed: false, ignoredReason: "stale-attempt" };
  }

  if (event.type === "run.cancelled") {
    const steps = plan.steps.map((step) =>
      TERMINAL.has(step.status) ? step : { ...step, status: "cancelled" as const, finishedAt: event.at },
    );
    const changed = steps.some((step, index) => step !== plan.steps[index]);
    return { plan: changed ? { ...plan, steps, updatedAt: now } : plan, changed };
  }

  const index = plan.steps.findIndex((step) => step.stepId === event.stepId);
  if (index === -1) return { plan, changed: false, ignoredReason: "unknown-step" };
  const current = plan.steps[index];
  if (TERMINAL.has(current.status)) return { plan, changed: false, ignoredReason: "terminal-step" };

  const next = reduceStep(current, event);
  if (next === current) return { plan, changed: false };

  const steps = [...plan.steps];
  steps[index] = next;
  return { plan: { ...plan, steps, updatedAt: now }, changed: true };
}

function reduceStep(step: CoworkTaskPlanStep, event: PlanProgressEvent): CoworkTaskPlanStep {
  switch (event.type) {
    case "route.selected":
      return { ...step, status: "ready", selectedCapabilityId: event.capabilityId };
    case "tool.started":
      return { ...step, status: "running", startedAt: step.startedAt ?? event.at };
    case "tool.progress": {
      // A bad total would produce a NaN or an infinite bar; clamp instead of
      // trusting the adapter that reported it.
      const total = Math.max(1, Math.floor(event.total));
      const currentValue = Math.min(total, Math.max(0, Math.floor(event.current)));
      return { ...step, progress: { current: currentValue, total, unit: event.unit } };
    }
    case "approval.requested":
    case "question.requested":
      return { ...step, status: "waiting" };
    case "tool.succeeded":
      // A read step is finished by its result. A mutating step is not finished
      // until the proposal it was supposed to produce exists.
      return event.mutating
        ? { ...step, status: "waiting" }
        : { ...step, status: "done", finishedAt: event.at };
    case "proposal.ready":
      return { ...step, status: "done", finishedAt: event.at };
    case "tool.failed":
      return event.willRetry
        ? { ...step, status: "ready", errorCode: event.errorCode }
        : { ...step, status: "failed", errorCode: event.errorCode, finishedAt: event.at };
    default:
      return step;
  }
}

/**
 * Finds the step a capability's tool event belongs to.
 *
 * Association is by declared candidate, not by position. A positional guess —
 * "the tool that just ran belongs to the step we happen to be on" — marks the
 * wrong step as soon as the model does anything out of order, and a plan that
 * confidently shows the wrong step complete is worse than one showing nothing.
 *
 * Returns the first step that is not settled and lists the capability. A step
 * already `running` or `waiting` wins over a later `pending` one, so a second
 * call to the same tool updates the step in flight rather than starting the next.
 */
export function findStepForCapability(plan: CoworkTaskPlan, capabilityId: string): string | undefined {
  const eligible = plan.steps.filter(
    (step) => !TERMINAL.has(step.status) && (step.candidateCapabilityIds ?? []).includes(capabilityId),
  );
  const active = eligible.find((step) => step.status === "running" || step.status === "waiting");
  return (active ?? eligible[0])?.stepId;
}

/** The step waiting on a proposal, if one is. */
export function findWaitingStep(plan: CoworkTaskPlan): string | undefined {
  return plan.steps.find((step) => step.status === "waiting")?.stepId;
}

/**
 * Progress across a plan.
 *
 * `cancelled` counts as settled but not as achieved, so a cancelled task neither
 * sits at a misleading 40% forever nor claims to have finished.
 */
export function planCompletion(plan: CoworkTaskPlan): { done: number; settled: number; total: number } {
  const total = plan.steps.length;
  const done = plan.steps.filter((step) => step.status === "done" || step.status === "skipped").length;
  const settled = plan.steps.filter((step) => TERMINAL.has(step.status)).length;
  return { done, settled, total };
}

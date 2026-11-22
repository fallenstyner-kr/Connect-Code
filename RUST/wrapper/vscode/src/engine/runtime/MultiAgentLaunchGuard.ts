import type { MultiEditPlan, MultiEditStatus } from "./MultiEditStore.js";

export const MULTI_AGENT_LAUNCH_WINDOW_MS = 10 * 60 * 1000;
export const DEFAULT_MAX_MULTI_AGENT_LAUNCHES = 3;

export interface MultiAgentLaunchGuardInput {
  start: boolean;
  sessionId: string;
  objective: string;
  nowMs?: number;
  windowMs?: number;
  maxLaunches?: number;
  plans: readonly MultiEditPlan[];
}

export interface MultiAgentLaunchGuardDecision {
  blocked: boolean;
  launches: number;
  reason?: "same_objective" | "reused_plan" | "recent_flood";
}

const isActivePlan = (status: MultiEditStatus): boolean => status !== "completed" && status !== "failed";

/** Pure pre-mutation guard. A blocked drive must not leave orphan durable records. */
export function evaluateMultiAgentLaunchGuard(input: MultiAgentLaunchGuardInput): MultiAgentLaunchGuardDecision {
  if (!input.start) return { blocked: false, launches: 0 };
  const nowMs = input.nowMs ?? Date.now();
  const windowMs = input.windowMs ?? MULTI_AGENT_LAUNCH_WINDOW_MS;
  const maxLaunches = input.maxLaunches ?? DEFAULT_MAX_MULTI_AGENT_LAUNCHES;
  const sessionPlans = input.plans.filter((plan) => plan.sessionId === input.sessionId);
  const recentPlans = sessionPlans.filter((plan) => {
    const createdMs = Date.parse(plan.createdAt || "");
    return Number.isFinite(createdMs) && nowMs - createdMs < windowMs;
  });
  // MultiEditOrchestrator.getOrCreate() reuses ANY still-active plan of the session (it calls
  // MultiEditStore.active, which ignores the objective) and only creates a record when none exists.
  // The projection must mirror that: a reused launch adds NO plan record — it only bumps launchCount.
  // Counting +1 on the plan tallies for a reuse would trip both caps a full launch early.
  const reusable = sessionPlans.find((plan) => isActivePlan(plan.status));
  const sameObjectiveExisting = recentPlans.filter((plan) => plan.objective === input.objective).length;
  const sameObjective = reusable ? sameObjectiveExisting : sameObjectiveExisting + 1;
  const projectedReusableLaunches = reusable ? (reusable.launchCount ?? 0) + 1 : 1;
  const projectedRecentPlans = reusable ? recentPlans.length : recentPlans.length + 1;
  // Reported count matches the pre-Plan-131 payload: the largest of the three projected signals.
  const launches = Math.max(sameObjective, projectedReusableLaunches, projectedRecentPlans);
  if (sameObjective > maxLaunches) return { blocked: true, launches, reason: "same_objective" };
  if (projectedReusableLaunches > maxLaunches) return { blocked: true, launches, reason: "reused_plan" };
  if (projectedRecentPlans > maxLaunches * 3) return { blocked: true, launches, reason: "recent_flood" };
  return { blocked: false, launches };
}

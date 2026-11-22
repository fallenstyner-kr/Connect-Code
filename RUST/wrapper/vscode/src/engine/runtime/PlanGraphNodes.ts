import type { PhaseRecord, PlanRecord } from "./PlanStore.js";

export interface PlanGraphValidation {
  ok: boolean;
  issues: string[];
}

/**
 * Plan 153 (§4-A): the highest `maxPasses` a plan may declare.
 *
 * A back edge needs a bound, and the bound needs a bound — a single mistyped digit (`30` → `300`)
 * would otherwise be an effectively infinite loop that re-runs a failing verifier for hours. The
 * number is deliberately small: a phase that cannot satisfy its verifier in 20 tries is not going
 * to satisfy it in 200, and the useful answer at that point is a human looking at it.
 */
export const PHASE_MAX_PASSES_CEILING = 20;

export function validatePlanGraph(plan: PlanRecord): PlanGraphValidation {
  const issues: string[] = [];
  const ids = new Set(plan.phases.map((phase) => phase.id));
  for (const phase of plan.phases) {
    /*
     * 상한 없는 되돌아가는 간선은 **계획에 들어오지 못하게** 막는다. 실행 중에 세는 것보다
     * 이르고, 거부 이유를 사용자가 순환 의존과 같은 자리에서 본다.
     */
    const passes: unknown = phase.maxPasses;
    if (passes !== undefined) {
      if (typeof passes !== "number" || !Number.isInteger(passes) || passes < 1 || passes > PHASE_MAX_PASSES_CEILING) {
        issues.push(
          `Phase ${phase.id} has maxPasses=${JSON.stringify(passes)} — a loop bound must be an integer between 1 and ${PHASE_MAX_PASSES_CEILING}`,
        );
      }
    }
    for (const dep of phase.dependsOn) {
      if (!ids.has(dep)) issues.push(`Phase ${phase.id} depends on unknown phase ${dep}`);
      if (dep === phase.id) issues.push(`Phase ${phase.id} depends on itself`);
    }
  }
  const visited = new Map<string, "visiting" | "done">();
  const phaseById = new Map(plan.phases.map((phase) => [phase.id, phase] as const));
  const visit = (id: string, stack: string[]): void => {
    const state = visited.get(id);
    if (state === "done") return;
    if (state === "visiting") {
      const cycle = [...stack.slice(stack.indexOf(id)), id].join(" -> ");
      issues.push(`Cycle detected: ${cycle}`);
      return;
    }
    visited.set(id, "visiting");
    const phase = phaseById.get(id);
    if (phase) {
      for (const dep of phase.dependsOn) {
        if (phaseById.has(dep)) visit(dep, [...stack, id]);
      }
    }
    visited.set(id, "done");
  };
  for (const phase of plan.phases) visit(phase.id, []);
  return { ok: issues.length === 0, issues };
}

export function dependenciesSatisfied(plan: PlanRecord, phase: PhaseRecord): boolean {
  return phase.dependsOn.every((id) => plan.phases.find((candidate) => candidate.id === id)?.status === "completed");
}

export function readyPhases(plan: PlanRecord): PhaseRecord[] {
  // Include "paused" phases so that /plan-execute resume can re-run them without
  // requiring a manual JSON edit.  A paused phase has already satisfied its
  // dependencies (it ran at least once); re-running it is the natural retry path.
  return plan.phases.filter(
    (phase) => (phase.status === "pending" || phase.status === "paused") && dependenciesSatisfied(plan, phase),
  );
}

export function blockedPhases(plan: PlanRecord): PhaseRecord[] {
  return plan.phases.filter((phase) => phase.status === "pending" && !dependenciesSatisfied(plan, phase));
}

export function completedPhaseIds(plan: PlanRecord): string[] {
  return plan.phases.filter((phase) => phase.status === "completed").map((phase) => phase.id);
}

export function nextPlanStatus(plan: PlanRecord): PlanRecord["status"] {
  if (plan.phases.some((phase) => phase.status === "failed")) return "paused";
  if (plan.phases.every((phase) => phase.status === "completed" || phase.status === "skipped")) return "completed";
  if (readyPhases(plan).length > 0) return "running";
  return "paused";
}

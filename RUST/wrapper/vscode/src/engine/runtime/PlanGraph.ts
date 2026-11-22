import type { PhaseRecord, PlanRecord } from "./PlanStore.js";
import { blockedPhases, completedPhaseIds, nextPlanStatus, readyPhases } from "./PlanGraphNodes.js";

export interface PlanGraphCheckpoint {
  id: string;
  currentPhaseId?: string;
  completedPhaseIds: string[];
}

export class PlanGraph {
  constructor(private readonly plan: PlanRecord) {}

  nextReadyPhase(): PhaseRecord | undefined {
    return readyPhases(this.plan)[0];
  }

  readyPhases(): PhaseRecord[] {
    return readyPhases(this.plan);
  }

  blockedPhases(): PhaseRecord[] {
    return blockedPhases(this.plan);
  }

  advance(): PlanRecord["status"] {
    this.plan.status = nextPlanStatus(this.plan);
    this.plan.currentPhaseId = this.nextReadyPhase()?.id;
    return this.plan.status;
  }

  checkpoint(): PlanGraphCheckpoint {
    return {
      id: `checkpoint-${Date.now()}`,
      currentPhaseId: this.plan.currentPhaseId,
      completedPhaseIds: completedPhaseIds(this.plan),
    };
  }

  /**
   * LangGraph scheduling: among ready phases, pick the one on the critical path —
   * the phase whose completion unblocks the most downstream work (transitive dependents).
   * Ties fall back to document order (same as nextReadyPhase). For linear plans the
   * result is identical to nextReadyPhase; the benefit appears in branching DAGs.
   */
  criticalPathPhase(): PhaseRecord | undefined {
    const ready = this.readyPhases();
    if (ready.length <= 1) return ready[0];
    const downstream = new Map<string, number>();
    // Cycle guard: a caller that reaches criticalPathPhase() without first running
    // validatePlanGraph() would otherwise recurse forever on a cyclic dependsOn graph.
    // `visiting` breaks any cycle by treating a re-entered id as contributing 0 further.
    const visiting = new Set<string>();
    const countDownstream = (id: string): number => {
      if (downstream.has(id)) return downstream.get(id)!;
      if (visiting.has(id)) return 0;
      visiting.add(id);
      const direct = this.plan.phases.filter((p) => p.dependsOn.includes(id));
      const count = direct.length + direct.reduce((sum, p) => sum + countDownstream(p.id), 0);
      visiting.delete(id);
      downstream.set(id, count);
      return count;
    };
    for (const phase of this.plan.phases) countDownstream(phase.id);
    return ready.reduce((best, phase) => ((downstream.get(phase.id) ?? 0) > (downstream.get(best.id) ?? 0) ? phase : best));
  }

  topology(): string {
    if (this.plan.phases.length === 0) return "(empty plan: no phases)";
    return this.plan.phases.map((phase) => `${phase.id} [${phase.kind}:${phase.status}] ${phase.title} <- ${phase.dependsOn.join(",") || "start"}`).join("\n");
  }
}

import type { MultiEditSettings } from "../../config/schema.js";
import type { RuntimeEvent } from "./MessageTypes.js";
import { createId } from "./AtomicFile.js";
import { MultiEditStore, type MultiEditPlan, type MultiEditTask, type MultiEditTaskStatus, type SubAgentReport } from "./MultiEditStore.js";
import { MergeCoordinator } from "./MergeCoordinator.js";
import type { ParallelAgentTask } from "./ParallelAgentCoordinator.js";

/**
 * Plan 118 F-07: a task whose output a dependent may build on. Supervised "accepted" and parallel
 * "completed" are BOTH real successes; "staged" is NOT (only a worktree was staged — no worker ran),
 * so a dependent must not treat it as satisfied. This is the single source of truth shared by
 * launchableTasks, isAllTasksDone, and buildMergePlan so the "accepted vs completed" contract can
 * never drift between them again.
 */
export function isMultiEditTaskSuccessful(status: MultiEditTaskStatus): boolean {
  return status === "completed" || status === "accepted";
}

/** Plan 118 F-07: a task that will not change further without user/main-agent action. */
export function isMultiEditTaskTerminal(status: MultiEditTaskStatus): boolean {
  return isMultiEditTaskSuccessful(status) || status === "staged" || status === "cancelled" || status === "failed";
}

/**
 * Plan 118 F-07: normalize a task graph into a safe, acyclic dependency set before it is persisted.
 * Drops self-dependencies and dangling references (dep id not in the task set), then breaks any
 * remaining cycles by dropping the dependency edges of the nodes that never reach in-degree 0 (Kahn).
 * Mutates each task's `dependsOn` in place and returns human-readable notes for the plan event log.
 */
export function sanitizeMultiEditDependencies(tasks: Array<{ id: string; dependsOn: string[] }>): string[] {
  const notes: string[] = [];
  const ids = new Set(tasks.map((t) => t.id));
  for (const t of tasks) {
    const cleaned: string[] = [];
    for (const dep of t.dependsOn) {
      if (dep === t.id) { notes.push(`Dropped self-dependency on task ${t.id}.`); continue; }
      if (!ids.has(dep)) { notes.push(`Dropped dangling dependency "${dep}" on task ${t.id}.`); continue; }
      if (cleaned.includes(dep)) continue; // de-dup
      cleaned.push(dep);
    }
    t.dependsOn = cleaned;
  }
  // Kahn's algorithm: any node still carrying dependencies after a full topological drain is part of
  // (or downstream of) a cycle. Clearing those nodes' remaining edges guarantees an acyclic graph.
  const indegree = new Map<string, number>(tasks.map((t) => [t.id, t.dependsOn.length]));
  const queue = tasks.filter((t) => (indegree.get(t.id) ?? 0) === 0).map((t) => t.id);
  const dependents = new Map<string, string[]>();
  for (const t of tasks) for (const dep of t.dependsOn) (dependents.get(dep) ?? dependents.set(dep, []).get(dep)!).push(t.id);
  let processed = 0;
  while (queue.length > 0) {
    const id = queue.shift()!;
    processed += 1;
    for (const child of dependents.get(id) ?? []) {
      indegree.set(child, (indegree.get(child) ?? 0) - 1);
      if ((indegree.get(child) ?? 0) === 0) queue.push(child);
    }
  }
  if (processed < tasks.length) {
    for (const t of tasks) {
      if ((indegree.get(t.id) ?? 0) > 0 && t.dependsOn.length > 0) {
        notes.push(`Broke dependency cycle by dropping dependencies of task ${t.id}: ${t.dependsOn.join(", ")}.`);
        t.dependsOn = [];
      }
    }
  }
  return notes;
}

export interface MultiEditOrchestratorOptions {
  settings: MultiEditSettings;
  store: MultiEditStore;
  workspaceRoot: string;
  sessionId: string;
  emit?: (event: RuntimeEvent) => void;
}

export class MultiEditOrchestrator {
  private readonly settings: MultiEditSettings;
  private readonly store: MultiEditStore;
  private readonly sessionId: string;
  private readonly emit: (event: RuntimeEvent) => void;

  constructor(options: MultiEditOrchestratorOptions) {
    this.settings = options.settings;
    this.store = options.store;
    this.sessionId = options.sessionId;
    this.emit = options.emit ?? (() => undefined);
  }

  async getOrCreate(objective: string): Promise<MultiEditPlan> {
    const existing = await this.store.active(this.sessionId);
    if (existing) return existing;
    return this.store.create(this.sessionId, objective, this.settings.verifierCommand || undefined, this.settings.orchestrationMode);
  }

  /**
   * Mirror sub-agent tasks created by the multi_agent tool into the active plan so the
   * natural-language multi-edit flow (mode=multi-edit → LLM → multi_agent) populates the
   * same orchestration state used by /multi-edit status, UI cards, and autoResume. Tasks
   * are already scope-validated by the tool, so this ingestion does not re-validate.
   */
  async recordLaunch(
    objective: string,
    tasks: Array<{ id: string; title: string; objective: string; writeScope: string[]; dependsOn?: string[]; category?: string; agentId?: string }>,
  ): Promise<MultiEditPlan> {
    const plan = await this.getOrCreate(objective);
    for (const t of tasks) {
      if (plan.tasks.some((existing) => existing.id === t.id)) continue;
      plan.tasks.push({
        id: t.id,
        title: t.title,
        objective: t.objective,
        agentId: t.agentId,
        category: t.category ?? this.settings.defaultAgentCategory,
        writeScope: t.writeScope,
        dependsOn: t.dependsOn ?? [],
        status: "pending",
        consecutiveFailures: 0,
      });
    }
    // Plan 118 F-07: validate/normalize the dependency graph across the WHOLE plan (new + prior tasks)
    // so a dangling id, self-edge, or cycle can never leave a dependent unlaunchable forever.
    const depNotes = sanitizeMultiEditDependencies(plan.tasks);
    for (const note of depNotes) plan.events.push({ timestamp: new Date().toISOString(), message: note });
    plan.status = "running";
    // Count every launch (even when this is a reused paused plan) so the multi_agent loop guard can
    // detect re-launch loops that keep reusing the same plan.
    plan.launchCount = (plan.launchCount ?? 0) + 1;
    plan.events.push({ timestamp: new Date().toISOString(), message: `Launched ${tasks.length} sub-agent task(s).` });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, `Launched ${tasks.length} sub-agent task(s).`);
    return plan;
  }

  /**
   * Apply sub-agent execution results to the plan: update task statuses, build the merge
   * plan, and settle the plan into a terminal/paused state. Conflicts or failures pause for
   * user review; a clean run completes.
   */
  async recordResults(plan: MultiEditPlan, results: Array<{ id: string; status: ParallelAgentTask["status"] }>): Promise<MultiEditPlan> {
    // Plan 116 F-6/RC-6: "worktree_ready" means the lifecycle only staged a worktree — no AI worker
    // ran (no settings/secrets available at launch). Mapping that to "completed" told the plan/UI real
    // work happened when it did not; "staged" keeps that distinction visible end to end.
    let anyStaged = false;
    for (const r of results) {
      const task = plan.tasks.find((t) => t.id === r.id);
      if (!task) continue;
      if (r.status === "completed") task.status = "completed";
      else if (r.status === "worktree_ready") { task.status = "staged"; anyStaged = true; }
      else if (r.status === "cancelled") task.status = "cancelled";
      else task.status = "failed";
      if (task.status === "failed") task.consecutiveFailures += 1;
    }
    plan.mergePlan = this.buildMergePlan(plan);
    const hasConflicts = plan.mergePlan?.some((entry) => (entry.conflictsWith?.length ?? 0) > 0) ?? false;
    const anyFailed = plan.tasks.some((t) => t.status === "failed");
    if (hasConflicts) {
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Merge conflicts detected. Paused for user review." });
    } else if (anyFailed) {
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Some sub-agent tasks failed. Paused for retry." });
    } else if (anyStaged) {
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Some tasks only staged a worktree — no AI worker ran (missing settings/secrets). Nothing to merge for those tasks; paused for review." });
    } else {
      plan.status = "completed";
      plan.events.push({ timestamp: new Date().toISOString(), message: "All sub-agent tasks completed; merge plan ready." });
    }
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, plan.events[plan.events.length - 1].message);
    return plan;
  }

  /**
   * Apply SUPERVISED results: each task carries the main agent's accept/fail decision plus the
   * sub-agent's report and the number of review (fix) rounds it took. Accepted tasks feed the merge
   * plan; any failed task pauses the plan for the user. This is the supervised-orchestration
   * counterpart of recordResults.
   */
  async recordSupervisedResults(
    plan: MultiEditPlan,
    results: Array<{ id: string; status: "accepted" | "failed"; rounds: number; report?: SubAgentReport; reviewNotes?: string[] }>,
  ): Promise<MultiEditPlan> {
    for (const r of results) {
      const task = plan.tasks.find((t) => t.id === r.id);
      if (!task) continue;
      task.status = r.status === "accepted" ? "accepted" : "failed";
      task.reviewRounds = r.rounds;
      task.maxReviewRounds = this.settings.maxReviewRounds;
      if (r.reviewNotes && r.reviewNotes.length > 0) task.reviewNotes = r.reviewNotes;
      if (r.report) task.lastReport = r.report;
      if (r.status === "failed") task.consecutiveFailures += 1;
      plan.events.push({
        timestamp: new Date().toISOString(),
        message: `Task "${task.title}" ${r.status} after ${r.rounds} review round(s).`,
      });
    }
    plan.mergePlan = this.buildMergePlan(plan);
    const hasConflicts = plan.mergePlan?.some((entry) => (entry.conflictsWith?.length ?? 0) > 0) ?? false;
    const anyFailed = plan.tasks.some((t) => t.status === "failed");
    if (hasConflicts) {
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Merge conflicts detected. Paused for user review." });
    } else if (anyFailed) {
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Some tasks were not accepted within the review-round budget. Paused for the main agent to reassign or the user to review." });
    } else {
      // Supervised mode: the main agent explicitly decides which branches to integrate via the
      // apply_agent_merge tool — automatic merge is intentionally absent here. Parallel mode
      // (multi_agent non-supervised path) auto-merges conflict-free branches when applyMergeOnAccept=true.
      plan.status = "completed";
      plan.events.push({
        timestamp: new Date().toISOString(),
        message: "All tasks accepted; merge plan ready. Use apply_agent_merge to integrate the approved branches into the working tree.",
      });
    }
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, plan.events[plan.events.length - 1].message);
    return plan;
  }

  async addTask(plan: MultiEditPlan, task: Omit<MultiEditTask, "id" | "status" | "consecutiveFailures">): Promise<MultiEditTask> {
    if (this.settings.requireNonOverlappingScopes) {
      for (const existing of plan.tasks) {
        if (existing.status === "cancelled" || existing.status === "failed") continue;
        if (scopesOverlap(existing.writeScope, task.writeScope)) {
          throw new Error(`Write scope overlap between "${existing.title}" and "${task.title}": ${JSON.stringify(task.writeScope)}`);
        }
      }
    }
    if (plan.tasks.length >= this.settings.maxAgents) {
      throw new Error(`Maximum agent count (${this.settings.maxAgents}) reached.`);
    }
    const newTask: MultiEditTask = {
      ...task,
      id: createId("me-task"),
      status: "pending",
      consecutiveFailures: 0,
    };
    plan.tasks.push(newTask);
    plan.events.push({ timestamp: new Date().toISOString(), message: `Task added: ${newTask.title}` });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, `Task added: ${newTask.title}`);
    return newTask;
  }

  async updateTaskStatus(plan: MultiEditPlan, taskId: string, status: MultiEditTaskStatus, error?: string): Promise<void> {
    const task = plan.tasks.find((t) => t.id === taskId);
    if (!task) {
      console.warn(`[MultiEditOrchestrator] updateTaskStatus: task ${taskId} not found in plan ${plan.id}`);
      return;
    }
    task.status = status;
    if (status === "failed") {
      task.consecutiveFailures++;
      if (task.consecutiveFailures >= this.settings.maxConsecutiveAgentFailures) {
        plan.events.push({ timestamp: new Date().toISOString(), message: `Task "${task.title}" exceeded max failures (${this.settings.maxConsecutiveAgentFailures}). Pausing orchestration.` });
        plan.status = "paused";
      }
    }
    if (error) {
      plan.events.push({ timestamp: new Date().toISOString(), message: `Task "${task.title}" ${status}: ${error}` });
    }
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, `Task "${task.title}" → ${status}`);
  }

  async transitionToRunning(plan: MultiEditPlan): Promise<void> {
    plan.status = "running";
    plan.events.push({ timestamp: new Date().toISOString(), message: "Orchestration started." });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, "Orchestration started.");
  }

  async transitionToMerging(plan: MultiEditPlan): Promise<void> {
    plan.status = "merging";
    plan.events.push({ timestamp: new Date().toISOString(), message: "All tasks completed. Generating merge plan." });
    const mergePlan = this.buildMergePlan(plan);
    plan.mergePlan = mergePlan;
    const hasConflicts = mergePlan?.some((entry) => entry.conflictsWith && entry.conflictsWith.length > 0) ?? false;
    if (hasConflicts) {
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Merge conflicts detected. Paused for user review." });
    }
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, hasConflicts ? "Merge conflicts detected — paused." : "Merge plan generated.");
  }

  async transitionToVerifying(plan: MultiEditPlan): Promise<void> {
    plan.status = "verifying";
    plan.events.push({ timestamp: new Date().toISOString(), message: "Running verification." });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, "Running verification.");
  }

  async complete(plan: MultiEditPlan, message?: string): Promise<void> {
    plan.status = "completed";
    plan.events.push({ timestamp: new Date().toISOString(), message: message ?? "Multi-edit completed." });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, message ?? "Multi-edit completed.");
  }

  async fail(plan: MultiEditPlan, message: string): Promise<void> {
    plan.status = "failed";
    plan.events.push({ timestamp: new Date().toISOString(), message });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, message);
  }

  async pause(plan: MultiEditPlan, reason: string): Promise<void> {
    plan.status = "paused";
    plan.events.push({ timestamp: new Date().toISOString(), message: `Paused: ${reason}` });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, `Paused: ${reason}`);
  }

  async resume(plan: MultiEditPlan): Promise<void> {
    plan.status = "running";
    plan.events.push({ timestamp: new Date().toISOString(), message: "Resumed." });
    await this.store.save(plan);
    this.emitMultiEditEvent(plan, "Resumed.");
  }

  isAllTasksDone(plan: MultiEditPlan): boolean {
    // Plan 118 F-07: include supervised "accepted" as terminal (via isMultiEditTaskTerminal). Omitting
    // it kept a plan whose tasks were all accepted from ever being recognized as done.
    return plan.tasks.length > 0 && plan.tasks.every((t) => isMultiEditTaskTerminal(t.status));
  }

  pendingTasks(plan: MultiEditPlan): MultiEditTask[] {
    return plan.tasks.filter((t) => t.status === "pending");
  }

  launchableTasks(plan: MultiEditPlan): MultiEditTask[] {
    return this.pendingTasks(plan).filter((t) => {
      if (t.dependsOn.length === 0) return true;
      return t.dependsOn.every((depId) => {
        const dep = plan.tasks.find((d) => d.id === depId);
        // Plan 118 F-07: a satisfied prerequisite is a REAL success — "completed" OR supervised
        // "accepted" (isMultiEditTaskSuccessful). Previously only "completed" counted, so a dependent
        // of an accepted task never became launchable. A cancelled/failed/staged dep is NOT satisfied.
        return Boolean(dep && isMultiEditTaskSuccessful(dep.status));
      });
    });
  }

  private buildMergePlan(plan: MultiEditPlan): MultiEditPlan["mergePlan"] {
    // Both legacy "completed" and supervised "accepted" tasks are merge candidates (Plan 118 F-07:
    // shared isMultiEditTaskSuccessful predicate).
    const completedTasks = plan.tasks.filter((t) => isMultiEditTaskSuccessful(t.status));
    const asParallelTasks: ParallelAgentTask[] = completedTasks.map((t) => ({
      id: t.id,
      title: t.title,
      objective: t.objective,
      worktreePath: "",
      branchName: `connect-medit/${t.id}`,
      status: "completed",
      writeScope: t.writeScope,
      parentSessionId: plan.sessionId,
      dependsOn: t.dependsOn,
    }));
    const merge = new MergeCoordinator().plan(asParallelTasks);
    const entries = completedTasks.map((t) => {
      const conflicts = merge.conflicts.filter((c) => c.leftTaskId === t.id || c.rightTaskId === t.id);
      return {
        taskId: t.id,
        ready: merge.readyTaskIds.includes(t.id),
        conflictsWith: conflicts.length > 0 ? conflicts.map((c) => c.leftTaskId === t.id ? c.rightTaskId : c.leftTaskId) : undefined,
        conflictPaths: conflicts.length > 0 ? conflicts.map((c) => c.path) : undefined,
      };
    });
    // Order entries so the array itself expresses the deterministic apply sequence: ready tasks in
    // dependency-respecting mergeOrder first, then conflicting tasks grouped for sequential review.
    const rank = new Map<string, number>();
    [...merge.mergeOrder, ...merge.conflictGroups.flat()].forEach((id, i) => rank.set(id, i));
    return entries.sort((a, b) => (rank.get(a.taskId) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b.taskId) ?? Number.MAX_SAFE_INTEGER));
  }

  private emitMultiEditEvent(plan: MultiEditPlan, message: string): void {
    this.emit({
      type: "multi-edit",
      timestamp: new Date().toISOString(),
      runId: `medit-${plan.id}`,
      multiEditId: plan.id,
      status: plan.status,
      objective: plan.objective,
      tasks: plan.tasks.map((t) => ({
        id: t.id,
        title: t.title,
        agentId: t.agentId,
        category: String(t.category),
        writeScope: t.writeScope,
        status: t.status,
      })),
      message,
    });
  }
}

function scopesOverlap(a: string[], b: string[]): boolean {
  for (const sa of a.map(normalizeScope)) {
    for (const sb of b.map(normalizeScope)) {
      if (sa === sb || sa.startsWith(sb + "/") || sb.startsWith(sa + "/")) return true;
    }
  }
  return false;
}

function normalizeScope(scope: string): string {
  const cleaned = scope.trim().replace(/\\/g, "/").replace(/^\/+/, "").replace(/^\.\/+/, "");
  if (!cleaned) return ".";
  const parts: string[] = [];
  for (const part of cleaned.split("/")) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (parts.length === 0) return ".";
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  return parts.join("/") || ".";
}

/**
 * Cowork Business — Task Service
 *
 * Orchestrates the Cowork task lifecycle on top of the storage layer:
 * create, list, transition (with concurrency slot accounting), cancel,
 * pause/resume, run linkage, and summary projection.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/07 §4.1, §9, §10; GUI_Plan/21 §1; GUI_Plan/19 §4
 */

import type {
  CoworkTaskManifestV1,
  CoworkRunManifestV1,
  CoworkTaskEvent,
  CoworkTaskSummary,
  CoworkTaskStatus,
  CoworkTaskPlan,
  ArtifactKind,
} from "../contracts/project.js";
import {
  transitionTaskState,
  isTerminalStatus,
  estimateTaskProgress,
} from "../contracts/project.js";
import { CoworkTaskRepository, TaskTransitionError } from "../storage/CoworkTaskRepository.js";
import type { CreateCoworkTaskInput } from "../storage/CoworkTaskRepository.js";

/** Outcome of a slot-aware transition attempt. */
export interface SlotTransitionResult {
  ok: boolean;
  manifest?: CoworkTaskManifestV1;
  error?: "SLOT_FULL" | "ILLEGAL_TRANSITION" | "VERSION_CONFLICT";
  message?: string;
}

export interface CreateTaskResult {
  task: CoworkTaskManifestV1;
}

export interface ListTasksOptions {
  includeTerminal?: boolean;
  statusFilter?: CoworkTaskStatus[];
}

const DELETABLE_TASK_STATUSES: readonly CoworkTaskStatus[] = [
  "draft",
  "completed",
  "failed",
  "cancelled",
];

/**
 * Tracks how many tasks are actively consuming a concurrency slot.
 * A task occupies a slot while in `running` or `waiting` status.
 */
function occupiesSlot(status: CoworkTaskStatus): boolean {
  return status === "running" || status === "waiting";
}

export class CoworkTaskService {
  constructor(
    private readonly tasks: CoworkTaskRepository,
    private readonly maxConcurrentRuns: number,
  ) {}

  async create(input: CreateCoworkTaskInput): Promise<CreateTaskResult> {
    const task = await this.tasks.create(input);
    return { task };
  }

  async get(taskId: string): Promise<CoworkTaskManifestV1> {
    return this.tasks.get(taskId);
  }

  async list(options: ListTasksOptions = {}): Promise<CoworkTaskManifestV1[]> {
    const all = await this.tasks.list();
    return all.filter((t) => {
      if (!options.includeTerminal && isTerminalStatus(t.status)) return false;
      if (options.statusFilter && !options.statusFilter.includes(t.status)) return false;
      return true;
    });
  }

  /** Project a manifest into a lightweight sidebar summary (19 §4.1). */
  async summarize(taskId: string, pendingProposalCount = 0): Promise<CoworkTaskSummary> {
    const t = await this.tasks.get(taskId);
    return this.toSummary(t, pendingProposalCount);
  }

  private toSummary(t: CoworkTaskManifestV1, pendingProposalCount: number): CoworkTaskSummary {
    const artifactKinds: ArtifactKind[] = [];
    return {
      taskId: t.taskId,
      projectId: t.projectId,
      title: t.title,
      status: t.status,
      progress: estimateTaskProgress(t.plan),
      lastActivityAt: t.updatedAt,
      pendingProposalCount,
      runId: t.runIds[t.runIds.length - 1],
      artifactKinds,
    };
  }

  /** Count how many tasks currently occupy a concurrency slot. */
  async activeSlotCount(): Promise<number> {
    const all = await this.tasks.list();
    return all.filter((t) => occupiesSlot(t.status)).length;
  }

  /**
   * Apply a state-machine event with optimistic concurrency, enforcing the
   * project's concurrency slot limit for transitions INTO `running`.
   *
   * Returns a structured result instead of throwing so the caller (IPC layer)
   * can map to a serialized error without try/catch noise.
   */
  async transitionWithSlot(
    taskId: string,
    event: CoworkTaskEvent,
    expectedVersion: number,
    extra?: { blocker?: CoworkTaskManifestV1["blocker"]; plan?: CoworkTaskPlan },
  ): Promise<SlotTransitionResult> {
    // Pre-check the slot limit for any transition that would enter `running`.
    // We compute the would-be next status from the current manifest first.
    if (event.type === "slot_free" || event.type === "resume" || event.type === "retry" || event.type === "new_instruction") {
      const current = await this.tasks.get(taskId);
      const wouldBe = transitionTaskState(current.status, event);
      if (wouldBe === "running") {
        const active = await this.activeSlotCount();
        if (active >= this.maxConcurrentRuns) {
          return {
            ok: false,
            error: "SLOT_FULL",
            message: `Concurrency limit reached (${active}/${this.maxConcurrentRuns}). Task stays queued.`,
          };
        }
      }
    }

    try {
      const manifest = await this.tasks.transition({
        taskId,
        event,
        expectedVersion,
        blocker: extra?.blocker,
        plan: extra?.plan,
      });
      return { ok: true, manifest };
    } catch (err) {
      if (err instanceof TaskTransitionError) {
        if (err.code === "VERSION_CONFLICT") {
          return { ok: false, error: "VERSION_CONFLICT", message: err.message };
        }
        return { ok: false, error: "ILLEGAL_TRANSITION", message: err.message };
      }
      throw err;
    }
  }

  /** Convenience: cancel a task (idempotent for already-terminal tasks). */
  async cancel(taskId: string): Promise<CoworkTaskManifestV1> {
    const current = await this.tasks.get(taskId);
    if (isTerminalStatus(current.status)) return current;
    return this.tasks.transition({
      taskId,
      event: { type: "user_cancel" },
      expectedVersion: current.version,
    });
  }

  /** Convenience: pause a running/waiting task. */
  async pause(taskId: string): Promise<CoworkTaskManifestV1> {
    const current = await this.tasks.get(taskId);
    return this.tasks.transition({
      taskId,
      event: { type: "pause" },
      expectedVersion: current.version,
    });
  }

  /** Convenience: resume a paused task (slot-checked). */
  async resume(taskId: string): Promise<SlotTransitionResult> {
    const current = await this.tasks.get(taskId);
    return this.transitionWithSlot(taskId, { type: "resume" }, current.version);
  }

  /**
   * Explicitly retry a failed task. The existing state machine and slot
   * accounting remain the authority; this method merely makes that safe action
   * available to the desktop boundary.
   */
  async retry(taskId: string): Promise<SlotTransitionResult> {
    const current = await this.tasks.get(taskId);
    if (current.status !== "failed") {
      return {
        ok: false,
        error: "ILLEGAL_TRANSITION",
        message: `TASK_NOT_RETRYABLE: ${current.status}`,
      };
    }
    return this.transitionWithSlot(taskId, { type: "retry" }, current.version);
  }

  /**
   * Delete a task record only when it cannot own a concurrency slot or await a
   * user decision. Project artifacts remain intact; see repository.delete().
   */
  async delete(taskId: string): Promise<void> {
    const current = await this.tasks.get(taskId);
    if (!DELETABLE_TASK_STATUSES.includes(current.status)) {
      throw new TaskTransitionError(
        "TASK_ACTIVE",
        `TASK_NOT_DELETABLE: ${current.status}`,
      );
    }
    await this.tasks.delete(taskId);
  }

  /**
   * Record plan progress without a state transition (GUI_Plan 39 §8.4).
   *
   * Separate from `attachPlan`, which fires `plan_ready` and moves the task out
   * of planning. Marking a step as running is not a task state change, and
   * routing it through the state machine would force an invented transition.
   */
  async updatePlan(taskId: string, plan: CoworkTaskPlan, expectedVersion: number): Promise<CoworkTaskManifestV1> {
    return this.tasks.updatePlan(taskId, plan, expectedVersion);
  }

  /** Attach a plan to a task (planning → queued flow). */
  async attachPlan(taskId: string, plan: CoworkTaskPlan): Promise<CoworkTaskManifestV1> {
    const current = await this.tasks.get(taskId);
    return this.tasks.transition({
      taskId,
      event: { type: "plan_ready" },
      expectedVersion: current.version,
      plan,
    });
  }

  /**
   * Persist the task-to-artifact relation as soon as an artifact is created.
   * The relation is intentionally owned by the task repository so it survives
   * an agent restart and the renderer can restore the task's artifact hub.
   */
  async linkArtifact(taskId: string, artifactId: string): Promise<void> {
    await this.tasks.linkArtifact(taskId, artifactId);
  }

  /** Persist a run manifest and link it to the task before work starts. */
  async appendRun(taskId: string, run: CoworkRunManifestV1): Promise<void> {
    if (run.taskId !== taskId) throw new Error("TASK_RUN_SCOPE_VIOLATION");
    await this.tasks.appendRun(taskId, run);
  }

  async updateRun(
    taskId: string,
    runId: string,
    mutate: (current: CoworkRunManifestV1) => CoworkRunManifestV1,
  ): Promise<CoworkRunManifestV1> {
    return this.tasks.updateRun(taskId, runId, mutate);
  }
}

/**
 * Cowork Storage — Task Repository
 *
 * Task lifecycle with compare-and-swap (version) transitions and run linkage.
 * Atomic writes under a per-task lock. No vscode/electron/DOM imports.
 * Reference: GUI_Plan/07 §4.1, §9, §10; GUI_Plan/21 §1
 */

import { mkdir, readFile, rm } from "node:fs/promises";
import * as path from "node:path";
import { writeJsonAtomic, withFileLock, createId } from "../../engine/runtime/AtomicFile.js";
import type {
  CoworkTaskManifestV1,
  CoworkTaskEvent,
  CoworkTaskStatus,
  CoworkRunManifestV1,
} from "../contracts/project.js";
import { transitionTaskState } from "../contracts/project.js";
import { validateTaskManifest, validateRunManifest, ValidationError } from "./validators.js";
import { sanitizeCoworkId } from "./pathSafety.js";

export class TaskTransitionError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "TaskTransitionError";
  }
}

/** Raised when a task delete request reaches storage with an unsafe id. */
export class TaskDeletionError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "TaskDeletionError";
  }
}

export interface CreateCoworkTaskInput {
  projectId: string;
  title: string;
  goal: string;
}

export interface TransitionCoworkTaskInput {
  taskId: string;
  event: CoworkTaskEvent;
  /** Optimistic concurrency: must match the stored version. */
  expectedVersion: number;
  blocker?: CoworkTaskManifestV1["blocker"];
  plan?: CoworkTaskManifestV1["plan"];
}

export class CoworkTaskRepository {
  constructor(private readonly projectRoot: string) {}

  private taskDir(taskId: string): string {
    return path.join(this.projectRoot, "tasks", sanitizeCoworkId(taskId, "taskId"));
  }

  private taskPath(taskId: string): string {
    return path.join(this.taskDir(taskId), "task.json");
  }

  private runPath(taskId: string, runId: string): string {
    return path.join(this.taskDir(taskId), "runs", `${sanitizeCoworkId(runId, "runId")}.json`);
  }

  async create(input: CreateCoworkTaskInput): Promise<CoworkTaskManifestV1> {
    const taskId = createId("task");
    const now = new Date().toISOString();
    const manifest: CoworkTaskManifestV1 = {
      schemaVersion: 1,
      taskId,
      projectId: input.projectId,
      title: input.title,
      goal: input.goal,
      status: "draft",
      runIds: [],
      artifactIds: [],
      version: 1,
      createdAt: now,
      updatedAt: now,
    };
    const dir = this.taskDir(taskId);
    await mkdir(path.join(dir, "runs"), { recursive: true });
    const manifestPath = this.taskPath(taskId);
    await withFileLock(`${manifestPath}.lock`, async () => {
      await writeJsonAtomic(manifestPath, manifest);
    });
    await this.addToIndex(taskId, now);
    return manifest;
  }

  async get(taskId: string): Promise<CoworkTaskManifestV1> {
    return validateTaskManifest(await this.readJson(this.taskPath(taskId)));
  }

  async list(): Promise<CoworkTaskManifestV1[]> {
    const indexPath = path.join(this.projectRoot, "tasks", "index.json");
    let index: { taskIds?: string[] };
    try {
      index = (await this.readJson(indexPath)) as { taskIds?: string[] };
    } catch {
      return [];
    }
    const tasks: CoworkTaskManifestV1[] = [];
    for (const id of index.taskIds ?? []) {
      try {
        sanitizeCoworkId(id, "taskId");
        tasks.push(await this.get(id));
      } catch {
        // Skip damaged entries; recover() can rebuild the index.
      }
    }
    return tasks;
  }

  /**
   * Replace the plan without touching task status (GUI_Plan 39 §8.5).
   *
   * Progress updates arrive several times per run and must not go through
   * `transition`: every event there is a state-machine event, so recording that
   * a step started would have to invent a status change that did not happen.
   *
   * Still compare-and-swap on `version`, because a stale writer would otherwise
   * resurrect an old plan over a newer one. The caller is expected to treat a
   * `VERSION_CONFLICT` as "skip this update" — progress is advisory, and
   * retrying it in a loop during a busy run costs more than the update is worth.
   */
  async updatePlan(taskId: string, plan: NonNullable<CoworkTaskManifestV1["plan"]>, expectedVersion: number): Promise<CoworkTaskManifestV1> {
    const manifestPath = this.taskPath(taskId);
    let result!: CoworkTaskManifestV1;
    await withFileLock(`${manifestPath}.lock`, async () => {
      const current = validateTaskManifest(await this.readJson(manifestPath));
      if (current.version !== expectedVersion) {
        throw new TaskTransitionError("VERSION_CONFLICT", `Task version mismatch: expected ${expectedVersion}, got ${current.version}`);
      }
      const next: CoworkTaskManifestV1 = {
        ...current,
        plan,
        version: current.version + 1,
        updatedAt: new Date().toISOString(),
      };
      await writeJsonAtomic(manifestPath, next);
      result = next;
    });
    return result;
  }

  /**
   * Apply a state-machine event with compare-and-swap on `version`.
   * Throws TaskTransitionError on illegal transition or version mismatch.
   */
  async transition(input: TransitionCoworkTaskInput): Promise<CoworkTaskManifestV1> {
    const manifestPath = this.taskPath(input.taskId);
    let result!: CoworkTaskManifestV1;
    await withFileLock(`${manifestPath}.lock`, async () => {
      const current = validateTaskManifest(await this.readJson(manifestPath));
      if (current.version !== input.expectedVersion) {
        throw new TaskTransitionError(
          "VERSION_CONFLICT",
          `Task version mismatch: expected ${input.expectedVersion}, got ${current.version}`,
        );
      }
      const nextStatus: CoworkTaskStatus | null = transitionTaskState(current.status, input.event);
      if (nextStatus === null) {
        throw new TaskTransitionError(
          "ILLEGAL_TRANSITION",
          `Cannot apply '${input.event.type}' to task in status '${current.status}'`,
        );
      }
      const now = new Date().toISOString();
      const next: CoworkTaskManifestV1 = {
        ...current,
        status: nextStatus,
        version: current.version + 1,
        updatedAt: now,
        blocker: input.blocker ?? (nextStatus === "running" ? undefined : current.blocker),
        plan: input.plan ?? current.plan,
        completedAt:
          nextStatus === "completed" || nextStatus === "cancelled" ? now : current.completedAt,
        ...(input.event.type === "all_done"
          ? { lastRunChangedArtifact: input.event.artifactChanged !== false }
          : {}),
        ...(input.event.type === "retry"
          ? {
              retryCount: (typeof current.retryCount === "number" && Number.isInteger(current.retryCount)
                ? current.retryCount
                : 0) + 1,
              lastRetriedAt: now,
            }
          : {}),
      };
      await writeJsonAtomic(manifestPath, next);
      result = next;
    });
    return result;
  }

  /** Append a run manifest and link it to the task. */
  async appendRun(taskId: string, run: CoworkRunManifestV1): Promise<void> {
    sanitizeCoworkId(taskId, "taskId");
    sanitizeCoworkId(run.runId, "runId");
    validateRunManifest(run);
    const runFile = this.runPath(taskId, run.runId);
    await mkdir(path.dirname(runFile), { recursive: true });
    await writeJsonAtomic(runFile, run);
    const manifestPath = this.taskPath(taskId);
    await withFileLock(`${manifestPath}.lock`, async () => {
      const current = validateTaskManifest(await this.readJson(manifestPath));
      if (!current.runIds.includes(run.runId)) {
        current.runIds.push(run.runId);
        current.version += 1;
        current.updatedAt = new Date().toISOString();
        await writeJsonAtomic(manifestPath, current);
      }
    });
  }

  /** Link an artifact to the task result set. */
  async linkArtifact(taskId: string, artifactId: string): Promise<void> {
    sanitizeCoworkId(taskId, "taskId");
    sanitizeCoworkId(artifactId, "artifactId");
    const manifestPath = this.taskPath(taskId);
    await withFileLock(`${manifestPath}.lock`, async () => {
      const current = validateTaskManifest(await this.readJson(manifestPath));
      if (!current.artifactIds.includes(artifactId)) {
        current.artifactIds.push(artifactId);
        current.version += 1;
        current.updatedAt = new Date().toISOString();
        await writeJsonAtomic(manifestPath, current);
      }
    });
  }

  async getRun(taskId: string, runId: string): Promise<CoworkRunManifestV1> {
    return validateRunManifest(await this.readJson(this.runPath(taskId, runId)));
  }

  /**
   * Remove only one task's durable record and run history.
   *
   * Artifacts, assets, document revisions and exports intentionally live in
   * project-level stores and are not touched here: deleting a task must not
   * silently erase a user's document/image output. The caller owns lifecycle
   * state validation and active-run exclusion before invoking this method.
   */
  async delete(taskId: string): Promise<void> {
    try {
      sanitizeCoworkId(taskId, "taskId");
    } catch (error) {
      throw new TaskDeletionError(
        "TASK_ID_INVALID",
        error instanceof Error ? error.message : "Invalid task identifier",
      );
    }
    // Confirm the manifest exists before deleting the known-safe task directory
    // so a stale UI receives a normal not-found error instead of a false
    // successful delete.
    await this.get(taskId);
    await rm(this.taskDir(taskId), { recursive: true, force: false });
    await this.removeFromIndex(taskId);
  }

  /** Update a persisted run record without changing the task state machine. */
  async updateRun(
    taskId: string,
    runId: string,
    mutate: (current: CoworkRunManifestV1) => CoworkRunManifestV1,
  ): Promise<CoworkRunManifestV1> {
    const runFile = this.runPath(taskId, runId);
    let result!: CoworkRunManifestV1;
    await withFileLock(`${runFile}.lock`, async () => {
      const current = validateRunManifest(await this.readJson(runFile));
      const next = mutate(current);
      if (next.runId !== runId || next.taskId !== taskId) {
        throw new ValidationError("RUN_SCOPE", "Run identity cannot be changed", "runId");
      }
      validateRunManifest(next);
      await writeJsonAtomic(runFile, next);
      result = next;
    });
    return result;
  }

  private async addToIndex(taskId: string, now: string): Promise<void> {
    const indexPath = path.join(this.projectRoot, "tasks", "index.json");
    await withFileLock(`${indexPath}.lock`, async () => {
      let index: { schemaVersion: number; taskIds: string[]; updatedAt: string };
      try {
        index = (await this.readJson(indexPath)) as typeof index;
      } catch {
        index = { schemaVersion: 1, taskIds: [], updatedAt: now };
      }
      if (!index.taskIds.includes(taskId)) index.taskIds.push(taskId);
      index.updatedAt = now;
      await writeJsonAtomic(indexPath, index);
    });
  }

  private async removeFromIndex(taskId: string): Promise<void> {
    const indexPath = path.join(this.projectRoot, "tasks", "index.json");
    await withFileLock(`${indexPath}.lock`, async () => {
      let index: { schemaVersion: number; taskIds: string[]; updatedAt: string };
      try {
        index = (await this.readJson(indexPath)) as typeof index;
      } catch {
        // The task directory is already gone. There is no index to repair.
        return;
      }
      const nextIds = index.taskIds.filter((id) => id !== taskId);
      if (nextIds.length === index.taskIds.length) return;
      index.taskIds = nextIds;
      index.updatedAt = new Date().toISOString();
      await writeJsonAtomic(indexPath, index);
    });
  }

  private async readJson(filePath: string): Promise<unknown> {
    const text = await readFile(filePath, "utf8");
    try {
      return JSON.parse(text);
    } catch {
      throw new ValidationError("BAD_JSON", `Invalid JSON at ${filePath}`, filePath);
    }
  }
}

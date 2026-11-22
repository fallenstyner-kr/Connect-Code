import { existsSync } from "node:fs";
import { mkdir, readFile } from "node:fs/promises";
import * as path from "node:path";
import { createId, isPermissionError, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

export interface WorkerTaskOutput {
  timestamp: string;
  text: string;
}

export interface WorkerTaskRecord {
  id: string;
  title: string;
  prompt: string;
  // Plan 117 F-09: "staged" — the worktree was prepared but NO LLM worker actually ran (no
  // settings/secrets available, so the lifecycle fell back to worktree-only staging). Kept distinct
  // from "completed" at the worker layer so background_output never reports "done" for work that did
  // not happen. Mirrors MultiEditTaskStatus's "staged" (Plan 116 F-6).
  status: "pending" | "running" | "completed" | "staged" | "failed" | "stopped" | "cancelled";
  createdAt: string;
  updatedAt: string;
  completedAt?: string;
  staleAt?: string;
  result?: string;
  error?: string;
  outputs: WorkerTaskOutput[];
  agentId?: string;
  /**
   * Optional link to the ParallelAgentTaskStore record that backs this worker. Set when
   * the worker was created by delegate_task(background=true). Used by rehydration on host
   * restart to find the parallel agent task and re-enqueue the work.
   */
  agentTaskId?: string;
  /**
   * A-H02: rehydration lease. Set atomically by `tryClaimForRehydrate` so two concurrent hosts
   * (or overlapping restart windows) do not both re-enqueue the same in-flight worker. A claim is
   * honoured until `rehydrateLeaseUntil`; an expired lease may be re-claimed.
   */
  rehydrateLeaseUntil?: string;
}

export interface WorkerTaskCreateOptions {
  status?: WorkerTaskRecord["status"];
  staleTimeoutMs?: number;
  agentId?: string;
  initialOutput?: string;
  agentTaskId?: string;
}

export class WorkerTaskStore {
  constructor(private filePath = defaultWorkerPath()) {}

  async list(): Promise<WorkerTaskRecord[]> {
    if (!existsSync(this.filePath)) return [];
    const raw = await readFile(this.filePath, "utf8");
    try {
      return JSON.parse(raw) as WorkerTaskRecord[];
    } catch {
      throw new Error(`worker-tasks store at ${this.filePath} is corrupted and cannot be parsed.`);
    }
  }

  async create(title: string, prompt: string, options: WorkerTaskCreateOptions = {}): Promise<WorkerTaskRecord> {
    const now = new Date().toISOString();
    const staleTimeoutMs = options.staleTimeoutMs && options.staleTimeoutMs > 0 ? options.staleTimeoutMs : undefined;
    const task: WorkerTaskRecord = {
      id: createId("worker"),
      title,
      prompt,
      status: options.status ?? "pending",
      createdAt: now,
      updatedAt: now,
      staleAt: staleTimeoutMs ? new Date(Date.now() + staleTimeoutMs).toISOString() : undefined,
      outputs: options.initialOutput ? [{ timestamp: now, text: options.initialOutput }] : [],
      agentId: options.agentId,
      agentTaskId: options.agentTaskId,
    };
    await this.saveTask(task);
    return task;
  }

  async appendOutput(id: string, text: string): Promise<WorkerTaskRecord | undefined> {
    const task = await this.update(id, (record) => {
      record.outputs.push({ timestamp: new Date().toISOString(), text });
      if (record.status === "pending") record.status = "running";
    });
    return task;
  }

  async stop(id: string): Promise<WorkerTaskRecord | undefined> {
    return this.update(id, (record) => {
      record.status = "stopped";
    });
  }

  async cancel(id: string): Promise<WorkerTaskRecord | undefined> {
    return this.update(id, (record) => {
      record.status = "cancelled";
    });
  }

  /**
   * Resolve a record by its primary id (worker-...) or, as a fallback, by the linked
   * `agentTaskId` (agent-...). Returns the first match; useful for tools that accept either
   * identifier from a delegate_task(background=true) response.
   */
  async findByEitherId(id: string): Promise<WorkerTaskRecord | undefined> {
    const tasks = await this.list();
    return tasks.find((t) => t.id === id) ?? tasks.find((t) => t.agentTaskId === id);
  }

  async getById(id: string): Promise<WorkerTaskRecord | undefined> {
    const tasks = await this.list();
    return tasks.find((t) => t.id === id);
  }

  async update(id: string, mutate: (task: WorkerTaskRecord) => void): Promise<WorkerTaskRecord | undefined> {
    return withFileLock(`${this.filePath}.lock`, async () => {
      const tasks = await this.list();
      const task = tasks.find((item) => item.id === id);
      if (!task) return undefined;
      mutate(task);
      task.updatedAt = new Date().toISOString();
      await this.saveAll(tasks);
      return task;
    });
  }

  /**
   * A-H02: atomically claim a worker record for rehydration. Returns true only to the caller that
   * wins the claim; concurrent/duplicate rehydrate passes (another host, overlapping restart) see
   * an active lease and get false, so the same worker is never re-enqueued twice. An expired lease
   * is reclaimable. The compare-and-set runs under the file lock for cross-process safety.
   */
  async tryClaimForRehydrate(id: string, leaseMs: number, now: Date = new Date()): Promise<boolean> {
    return withFileLock(`${this.filePath}.lock`, async () => {
      const tasks = await this.list();
      const task = tasks.find((item) => item.id === id);
      if (!task) return false;
      const lease = Date.parse(task.rehydrateLeaseUntil ?? "");
      if (Number.isFinite(lease) && lease > now.getTime()) return false; // active claim held elsewhere
      task.rehydrateLeaseUntil = new Date(now.getTime() + Math.max(1000, leaseMs)).toISOString();
      task.updatedAt = now.toISOString();
      await this.saveAll(tasks);
      return true;
    });
  }

  /**
   * Walk all records and act on stale entries.
   * - In-flight (`running`/`pending`) records get flipped to `failed` with a reap reason
   *   so callers polling `background_output` see a definitive outcome.
   * - Already-terminal records (completed/failed/cancelled/stopped) are dropped because
   *   they no longer need to be tracked.
   *
   * Returns counts for both outcomes plus a `total` convenience field; before v31 this
   * returned a single `number` that only counted dropped records (in-flight reaps showed
   * as 0), which made the value useless for diagnostics.
   */
  async evictStale(now = new Date()): Promise<{ failed: number; dropped: number; total: number }> {
    return withFileLock(`${this.filePath}.lock`, async () => {
      const tasks = await this.list();
      const reapMessage = "Background task expired before completion (staleAt reached). Likely cause: host process exited or worker stalled past backgroundTasks.staleTimeoutMs.";
      let failed = 0;
      let dropped = 0;
      const retained: WorkerTaskRecord[] = [];
      for (const task of tasks) {
        const isStale = !!task.staleAt && Date.parse(task.staleAt) <= now.getTime();
        if (!isStale) {
          retained.push(task);
          continue;
        }
        if (task.status === "running" || task.status === "pending") {
          task.status = "failed";
          task.error = task.error ?? reapMessage;
          task.completedAt = task.completedAt ?? new Date(now).toISOString();
          task.updatedAt = new Date(now).toISOString();
          retained.push(task);
          failed += 1;
        } else {
          dropped += 1;
        }
      }
      if (failed > 0 || dropped > 0) await this.saveAll(retained);
      return { failed, dropped, total: failed + dropped };
    });
  }

  /**
   * Convert every `running`/`pending` record older than `maxAgeMs` (measured against
   * updatedAt) into `failed`. Designed for host-startup recovery: after a CLI/VSIX
   * restart, in-flight workers from the prior process are not running anymore, so the
   * persisted records would otherwise be stuck in `running` forever. Returns the count
   * of records that were reaped.
   *
   * When `agentStorePath` is provided, linked ParallelAgentTask records are also flipped
   * to `failed` so the agent list reflects the same outcome.
   */
  async recoverOrphanedRunning(maxAgeMs: number, now = new Date(), agentStorePath?: string): Promise<number> {
    const reaped = await withFileLock(`${this.filePath}.lock`, async () => {
      const tasks = await this.list();
      let count = 0;
      const cutoff = now.getTime() - maxAgeMs;
      const reaped: { agentTaskId?: string }[] = [];
      for (const task of tasks) {
        if (task.status !== "running" && task.status !== "pending") continue;
        const updated = Date.parse(task.updatedAt);
        if (!Number.isFinite(updated) || updated > cutoff) continue;
        task.status = "failed";
        task.error = task.error ?? "Background task abandoned (host process restarted before completion).";
        task.completedAt = new Date(now).toISOString();
        task.updatedAt = new Date(now).toISOString();
        count += 1;
        reaped.push({ agentTaskId: task.agentTaskId });
      }
      if (count > 0) await this.saveAll(tasks);
      return { count, agentTaskIds: reaped.map((r) => r.agentTaskId).filter((id): id is string => !!id) };
    });
    // Sync linked agent task records if a store path was provided.
    if (agentStorePath && reaped.agentTaskIds.length > 0) {
      const { ParallelAgentTaskStore } = await import("./ParallelAgentCoordinator.js");
      const agentStore = new ParallelAgentTaskStore(agentStorePath);
      for (const agentTaskId of reaped.agentTaskIds) {
        await agentStore.update(agentTaskId, { status: "failed" }).catch(() => undefined);
      }
    }
    return reaped.count;
  }

  async saveTask(task: WorkerTaskRecord): Promise<void> {
    await withFileLock(`${this.filePath}.lock`, async () => {
      const tasks = (await this.list()).filter((item) => item.id !== task.id);
      tasks.unshift(task);
      await this.saveAll(tasks.slice(0, 200));
    });
  }

  async saveAll(tasks: WorkerTaskRecord[]): Promise<void> {
    try {
      await mkdir(path.dirname(this.filePath), { recursive: true });
      await writeJsonAtomic(this.filePath, tasks);
    } catch (error) {
      if (!isPermissionError(error)) throw error;
      this.filePath = volatileFallbackOrThrow(this.filePath, error, "worker-tasks.json");
      await mkdir(path.dirname(this.filePath), { recursive: true });
      await writeJsonAtomic(this.filePath, tasks);
    }
  }
}

/**
 * 경로를 받지 못한 store 의 기본 — 프로세스 cwd 작업공간의 중앙 `worker-tasks.json` (1.8.0 S3a). `<cwd>/.connect-code/…` 가 있으면
 * 그것을 고르던 갈래(F3)는 없앴다. `prepareWorkspaceData` 가 아직 불리지 않았으면 기본 이름 `<slug>-<key>` 폴더다.
 */
function defaultWorkerPath(): string {
  return workspaceStatePaths(process.cwd()).workerTasks;
}

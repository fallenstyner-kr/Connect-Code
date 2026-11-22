import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { createId, lockedMutateJsonWithFallback, volatileFallbackFor } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import type { WorkerFailureReason, WorkerLivenessState } from "./WorkerHeartbeat.js";

export interface ParallelAgentTask {
  id: string;
  title: string;
  objective: string;
  worktreePath: string;
  branchName: string;
  status: "pending" | "running" | "completed" | "worktree_ready" | "failed" | "cancelled";
  writeScope: string[];
  /**
   * 이 작업이 **실제로** 바꾼 파일 (80회차). 워커의 결과를 분기에 커밋한 직후 채운다.
   *
   * `writeScope` 는 강제되지 않는다 — `subagentCliArgs` 에 범위를 묶는 인자가 없고, 워커에게는
   * 프롬프트 한 줄로 전달될 뿐이다. 그래서 선언과 실제가 갈린다. 실측(2026-09-05, 포장본):
   * 두 워커가 각각 `src/featureA.ts`·`src/featureB.ts` 를 선언하고 **둘 다** `src/index.ts` 의
   * 배럴 export 를 고쳤다 — 각자 자기 기능을 내보내려면 그래야 하므로 흔한 일이다.
   *
   * 그 결과 충돌 그래프가 "겹치지 않음" 으로 판정해 둘 다 `병합 준비됨` 으로 보였고, 충돌은
   * 사용자가 병합을 누른 **뒤에야** 드러났다. 예측의 근거를 선언에서 실제로 바꾸면 그 충돌을
   * 누르기 전에 보여 줄 수 있다.
   *
   * 비어 있거나 없으면(비-git 대체 경로, 커밋 실패) `writeScope` 로 되돌아간다 — 모르는 것으로
   * 판정을 바꾸지 않는다.
   */
  changedPaths?: string[];
  parentSessionId: string;
  dependsOn?: string[];
  /**
   * Plan 118 F-09: reverse link to the WorkerTaskRecord that backs this agent task (the forward link
   * is WorkerTaskRecord.agentTaskId). Set right after the worker is created so a half-written pair can
   * be reverse-repaired on rehydrate, and so navigation works in either direction.
   */
  workerTaskId?: string;
  /**
   * Plan 118 F-09: unmet dependency ids this task is WAITING on. When non-empty the task has NOT been
   * enqueued — the dependency scheduler (`releaseReadyBackgroundDependents`) enqueues it once every dep
   * completes, or fails it if a dep failed. Distinguishes a blocked task from a merely queued one so
   * stale/orphan reconciliation never mistakes it for a dead worker.
   */
  blockedOnDeps?: string[];
  /** ISO timestamps for staleness detection (write-scope contention recovery). Optional for
   * backward compatibility with records written before this field existed. */
  createdAt?: string;
  updatedAt?: string;
  /** Plan 116 (RC-4/RC-7/F-4): liveness fields, populated only while a CLI worker lifecycle is
   * driving this task. `updatedAt` above still marks generic record mutation; these are the specific
   * "is/was the worker actually alive and doing something" signals so staleness judgment does not
   * depend on `updatedAt` alone (which previously only changed at launch and at final settlement). */
  workerInstanceId?: string;
  pid?: number;
  startedAt?: string;
  lastProbeAt?: string;
  lastHeartbeatAt?: string;
  lastActivityAt?: string;
  livenessState?: WorkerLivenessState;
  failureReason?: WorkerFailureReason;
}

export class ParallelAgentTaskStore {
  constructor(private filePath = defaultAgentPath()) {}

  async list(): Promise<ParallelAgentTask[]> {
    if (!existsSync(this.filePath)) return [];
    const raw = await readFile(this.filePath, "utf8");
    try {
      return JSON.parse(raw) as ParallelAgentTask[];
    } catch {
      throw new Error(`agents store at ${this.filePath} is corrupted and cannot be parsed.`);
    }
  }

  /** Replace the entire task list (used for seeding/tests). Uses the same lock + fallback path. */
  async saveAll(tasks: ParallelAgentTask[]): Promise<void> {
    await this.withTasks((current) => { current.splice(0, current.length, ...tasks); });
  }

  /** A-H03: read-modify-write under file lock with lock-path fallback (read-only dir → volatile temp folder, never cwd — 1.8.0 S3a).
   * `mutate` receives the current task list, mutates it, and returns the result to surface; the list
   * itself is persisted. Mirrors the pattern used by Session/Undo/Worker/Trust stores (v34 M-04). */
  private async withTasks<T>(mutate: (tasks: ParallelAgentTask[]) => Promise<T> | T): Promise<T> {
    const state = { filePath: this.filePath };
    let result!: T;
    await lockedMutateJsonWithFallback(state, async () => {
      const tasks = await this.list();
      result = await mutate(tasks);
      return tasks;
    }, () => volatileFallbackFor(state.filePath, "agents.json"));
    this.filePath = state.filePath;
    return result;
  }

  async add(task: Omit<ParallelAgentTask, "id" | "status">): Promise<ParallelAgentTask> {
    return this.withTasks((tasks) => {
      const now = new Date().toISOString();
      const next: ParallelAgentTask = { ...task, id: createId("agent"), status: "pending", createdAt: now, updatedAt: now };
      // Overlap is allowed (resolved at merge); just append.
      tasks.push(next);
      return next;
    });
  }

  /**
   * Release write scopes held by abandoned agent records so the store reflects reality after a
   * crashed/closed host. Pending/running records not updated within staleTimeoutMs (or missing a
   * timestamp = legacy) are marked cancelled.
   *
   * Plan 116 (RC-4 fix): staleness is judged on the MOST RECENT of `updatedAt`, `lastHeartbeatAt`, and
   * `lastActivityAt` — not `updatedAt` alone. Before this, `updatedAt` only changed at launch and at
   * final settlement, so a worker running legitimately past staleTimeoutMs (30 min default) would be
   * cancelled here even while genuinely alive, while a worker that died within staleTimeoutMs still
   * read as fresh. extraTools now touches `lastHeartbeatAt`/`lastActivityAt` on every liveness probe
   * (throttled), so this now reflects real activity for tasks driven by the new monitor.
   */
  async recoverStaleAgents(staleTimeoutMs: number, now: Date = new Date()): Promise<number> {
    return this.withTasks((tasks) => {
      const cutoff = now.getTime() - Math.max(0, staleTimeoutMs);
      let count = 0;
      for (const task of tasks) {
        if (task.status !== "pending" && task.status !== "running") continue;
        // Plan 118 F-09: a task blocked on dependencies has never run (no heartbeat/activity) and may
        // legitimately wait far longer than staleTimeoutMs for its prerequisites — the scheduler owns its
        // lifecycle, so the timestamp-based staleness sweep must not cancel it.
        if (task.blockedOnDeps && task.blockedOnDeps.length > 0) continue;
        const candidates = [task.updatedAt, task.lastHeartbeatAt, task.lastActivityAt]
          .map((v) => Date.parse(v ?? ""))
          .filter((v) => Number.isFinite(v));
        const mostRecent = candidates.length > 0 ? Math.max(...candidates) : Number.NaN;
        if (Number.isFinite(mostRecent) && mostRecent > cutoff) continue;
        task.status = "cancelled";
        task.updatedAt = now.toISOString();
        count += 1;
      }
      return count;
    });
  }

  /**
   * Plan 116 F-8 — startup-only orphan reconciliation, mirroring PlanStore/GoalStore/MultiEditStore's
   * `reconcileStale*` pattern (Plan 107 F-4). A prior host process may have died mid-orchestration,
   * leaving pending/running records with no live monitor behind them. This is a 1st-version
   * best-effort pass: it does NOT attempt to re-attach to a still-live child process (out of scope per
   * Plan 116 F-8) — it only distinguishes "verifiably dead" (owned pid confirmed gone → fail it) from
   * "ownership unverifiable" (no pid recorded, or `process.kill(pid,0)` cannot confirm — leave the
   * record's status untouched so an unrelated process is never mistaken for this task's worker via a
   * reused pid; the plain staleness check in recoverStaleAgents still eventually reclaims it).
   */
  async reconcileOrphaned(now: Date = new Date()): Promise<number> {
    return this.withTasks((tasks) => {
      let count = 0;
      for (const task of tasks) {
        if (task.status !== "pending" && task.status !== "running") continue;
        if (task.pid === undefined) continue; // no pid recorded — ownership unverifiable, leave as-is.
        const alive = isPidAlive(task.pid);
        if (alive) continue; // process still exists — could be legitimately running (or pid reuse); leave for recoverStaleAgents' timestamp-based path.
        task.status = "failed";
        task.livenessState = "orphaned";
        task.failureReason = "worker_abandoned";
        task.updatedAt = now.toISOString();
        count += 1;
      }
      return count;
    });
  }

  async cancel(id: string): Promise<ParallelAgentTask | undefined> {
    return this.withTasks((tasks) => {
      const task = tasks.find((item) => item.id === id);
      if (!task) return undefined;
      task.status = "cancelled";
      return task;
    });
  }

  async update(id: string, patch: Partial<ParallelAgentTask>): Promise<ParallelAgentTask | undefined> {
    return this.withTasks((tasks) => {
      const task = tasks.find((item) => item.id === id);
      if (!task) return undefined;
      Object.assign(task, patch, { updatedAt: new Date().toISOString() });
      return task;
    });
  }

  /**
   * Plan 118 F-09: atomically clear `blockedOnDeps` and report whether THIS caller won the race. Under
   * the file lock, exactly one concurrent releaser sees the flag still set and returns true (then
   * enqueues the task); every other sees it already cleared and returns false. This is the
   * compare-and-swap that prevents a dependency-released task from being enqueued twice (which would run
   * two workers on the same worktree). Returns the (now unblocked) task on success.
   */
  async claimBlockedRelease(id: string): Promise<ParallelAgentTask | undefined> {
    return this.withTasks((tasks) => {
      const task = tasks.find((item) => item.id === id);
      if (!task || !task.blockedOnDeps || task.blockedOnDeps.length === 0) return undefined;
      task.blockedOnDeps = undefined;
      task.updatedAt = new Date().toISOString();
      return task;
    });
  }
}

/**
 * 경로를 받지 못한 store 의 기본 — 프로세스 cwd 작업공간의 중앙 `agents.json` (1.8.0 S3a). `<cwd>/.connect-code/agents.json` 이 있으면
 * 그것을 고르던 갈래(F3)는 없앴다. `prepareWorkspaceData` 가 아직 불리지 않았으면 기본 이름 `<slug>-<key>` 폴더다.
 */
function defaultAgentPath(): string {
  return workspaceStatePaths(process.cwd()).agents;
}

/** Cross-platform liveness probe via the null signal — never actually signals the process. EPERM
 * means a process with that pid exists but is owned by someone else (still "alive" for our purposes,
 * just not something we should claim credit/blame for); any other error (ESRCH etc.) means gone.
 * Exported (Plan 117 F-01) so background rehydration can skip re-spawning a worker whose prior
 * detached process is still alive. */
export function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as { code?: string }).code === "EPERM";
  }
}

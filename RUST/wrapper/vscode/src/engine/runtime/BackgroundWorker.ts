import type { ApiKeyStore } from "../../config/SecretStore.js";
import type { ConnectSettings } from "../../config/schema.js";
import { AgentCatalog } from "../agents/AgentCatalog.js";
import { backgroundCancellationRegistry } from "./BackgroundCancellationRegistry.js";
import { getBackgroundTaskQueue } from "./BackgroundTaskQueue.js";
import { ParallelAgentTaskStore, isPidAlive, type ParallelAgentTask } from "./ParallelAgentCoordinator.js";
import { SubagentRunner, cliWorkerLifecycle, worktreeBackedLifecycle } from "./SubagentRunner.js";
import type { WorkerLivenessSnapshot } from "./WorkerHeartbeat.js";
import { WorkerTaskStore, type WorkerTaskRecord } from "./WorkerTaskStore.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Translate a SubagentRunner outcome into the WorkerTaskRecord status union. Mirrors the
 * mapping used by `rehydrateBackgroundTasks` so initial enqueue and post-restart paths agree.
 *
 * Plan 117 F-09: `worktree_ready` now maps to `staged`, NOT `completed`. It means the worktree was
 * prepared but no LLM worker actually ran (no settings/secrets), so reporting it as `completed`
 * misrepresented a no-op as finished work. Exported for direct testing.
 */
export function mapWorkerStatus(agentStatus: ParallelAgentTask["status"]): WorkerTaskRecord["status"] {
  if (agentStatus === "completed") return "completed";
  if (agentStatus === "worktree_ready") return "staged";
  if (agentStatus === "cancelled") return "cancelled";
  return "failed";
}

export interface BackgroundWorkerOptions {
  secrets?: ApiKeyStore;
  cliPath?: string;
}

export interface BackgroundWorkerDescriptor {
  id: string;
  readonly: boolean;
}

/**
 * Schedule the actual SubagentRunner execution for a delegated background task and
 * mirror its outcome back into the parallel-agents and worker-tasks stores. Used by
 * both `delegate_task(background=true)` (initial enqueue) and `rehydrateBackgroundTasks`
 * (post-restart enqueue) so the runtime/store update logic stays in one place.
 */
export function enqueueBackgroundAgentWork(
  workspaceRoot: string,
  settings: ConnectSettings,
  workerTask: WorkerTaskRecord,
  agentTask: ParallelAgentTask,
  descriptor: BackgroundWorkerDescriptor,
  options: BackgroundWorkerOptions = {},
): void {
  const effectiveSettings = descriptor.readonly
    ? { ...settings, permissions: { ...settings.permissions, defaultMode: "readOnly" as const } }
    : settings;
  const allowNonGit = settings.parallelAgents.allowNonGit;
  const capacity = Math.max(1, settings.backgroundTasks.defaultConcurrency);
  const queue = getBackgroundTaskQueue(workspaceRoot, capacity);
  const agentStore = new ParallelAgentTaskStore(workspaceStatePaths(workspaceRoot).agents);
  // Plan 117 F-01: record the worker's pid/instance/heartbeat on the agent record as the run
  // progresses (throttled to only persist when values actually change). Rehydration after a host
  // restart uses the recorded pid to detect a still-live prior worker and avoid double-spawning it
  // onto the same worktree. Only meaningful for the real CLI-worker lifecycle.
  const lastPersisted = new Map<string, string>();
  const onProgress = (snapshot: WorkerLivenessSnapshot): void => {
    const key = `${snapshot.pid ?? ""}|${snapshot.lastHeartbeatAt ?? ""}|${snapshot.lastActivityAt ?? ""}|${snapshot.livenessState}`;
    if (lastPersisted.get(snapshot.taskId) === key) return;
    lastPersisted.set(snapshot.taskId, key);
    void agentStore.update(snapshot.taskId, {
      pid: snapshot.pid,
      workerInstanceId: snapshot.workerInstanceId,
      startedAt: snapshot.startedAt,
      lastProbeAt: snapshot.lastProbeAt,
      lastHeartbeatAt: snapshot.lastHeartbeatAt,
      lastActivityAt: snapshot.lastActivityAt,
      livenessState: snapshot.livenessState,
      failureReason: snapshot.failureReason,
    }).catch(() => undefined);
  };
  const lifecycle = options.secrets
    ? cliWorkerLifecycle(workspaceRoot, effectiveSettings, { secrets: options.secrets, cliPath: options.cliPath, allowNonGit, onProgress })
    : worktreeBackedLifecycle(workspaceRoot, undefined, { allowNonGit });
  const workerStore = new WorkerTaskStore(workspaceStatePaths(workspaceRoot).workerTasks);
  // Register a shared AbortController under both ids so background_cancel can interrupt
  // the SubagentRunner regardless of which identifier the caller supplied. The signal is
  // also used to short-circuit the queue work if cancellation arrives before the slot opens.
  const abortSignal = backgroundCancellationRegistry.registerPair(workerTask.id, agentTask.id);
  const effectiveAbort = new AbortController();
  const forwardAbort = (): void => effectiveAbort.abort(abortSignal.reason ?? queue.shutdownSignal.reason);
  if (abortSignal.aborted || queue.shutdownSignal.aborted) forwardAbort();
  else {
    abortSignal.addEventListener("abort", forwardAbort, { once: true });
    queue.shutdownSignal.addEventListener("abort", forwardAbort, { once: true });
  }
  const markQueueDrop = (): void => {
    abortSignal.removeEventListener("abort", forwardAbort);
    queue.shutdownSignal.removeEventListener("abort", forwardAbort);
    void agentStore.update(agentTask.id, { status: "failed" }).catch(() => undefined);
    void workerStore.update(workerTask.id, (record) => {
      record.status = "failed";
      record.completedAt = new Date().toISOString();
      record.error = "BACKGROUND_QUEUE_DISPOSED";
    }).catch(() => undefined);
    backgroundCancellationRegistry.clearPair(workerTask.id, agentTask.id);
    void releaseReadyBackgroundDependents(workspaceRoot, settings, options).catch(() => undefined);
  };

  const accepted = queue.enqueue(async () => {
    // If the user cancelled while we were still queued (capacity-bound wait), skip the
    // SubagentRunner entirely and reconcile the agent record.
    if (effectiveAbort.signal.aborted) {
      await agentStore.update(agentTask.id, { status: "cancelled" }).catch(() => undefined);
      backgroundCancellationRegistry.clearPair(workerTask.id, agentTask.id);
      return;
    }
    try {
      const outcome = await new SubagentRunner({ lifecycle }).run(agentTask, effectiveAbort.signal);
      // Cancellation race: background_cancel may flip workerTask to `cancelled` while
      // SubagentRunner was running. Re-read the persisted state and skip the outcome
      // write so the user-visible cancellation is not silently overwritten.
      const latest = await workerStore.getById(workerTask.id).catch(() => undefined);
      if (latest?.status === "cancelled" || effectiveAbort.signal.aborted) {
        await agentStore.update(agentTask.id, { status: "cancelled" }).catch(() => undefined);
        return;
      }
      await agentStore.update(agentTask.id, { status: outcome.task.status, worktreePath: outcome.task.worktreePath }).catch(() => undefined);
      await workerStore.update(workerTask.id, (record) => {
        record.status = mapWorkerStatus(outcome.task.status);
        record.completedAt = new Date().toISOString();
        /*
         * `result` 는 **답**이지 폴더가 아니다 (32회차 R32-1).
         *
         * 종전에는 worktree 경로를 넣었다. 그래서 `background_output` 이 완료된 작업에
         * 대해 돌려주는 것이 `"D:\…\worktrees\oracle-v1sdcz"` 였고, 모델은 맡긴 일의
         * 결과 대신 폴더 이름을 받았다. 답이 없을 때만 종전처럼 경로를 남긴다 — 그것도
         * 없는 것보다는 찾아갈 자리가 되기 때문이다.
         */
        record.result = outcome.output ?? outcome.task.worktreePath;
        if (outcome.error) record.error = outcome.error;
        record.outputs.push({ timestamp: new Date().toISOString(), text: outcome.output ?? outcome.message });
      }).catch(() => undefined);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const latest = await workerStore.getById(workerTask.id).catch(() => undefined);
      if (latest?.status === "cancelled" || effectiveAbort.signal.aborted) {
        await agentStore.update(agentTask.id, { status: "cancelled" }).catch(() => undefined);
        return;
      }
      await agentStore.update(agentTask.id, { status: "failed" }).catch(() => undefined);
      await workerStore.update(workerTask.id, (record) => {
        record.status = "failed";
        record.completedAt = new Date().toISOString();
        record.error = message;
      }).catch(() => undefined);
    } finally {
      backgroundCancellationRegistry.clearPair(workerTask.id, agentTask.id);
      abortSignal.removeEventListener("abort", forwardAbort);
      queue.shutdownSignal.removeEventListener("abort", forwardAbort);
      // Plan 118 F-09: a settled worker may satisfy (or, if it failed, permanently block) dependents —
      // release any whose dependencies are now resolved. Fire-and-forget so the queue slot frees now.
      void releaseReadyBackgroundDependents(workspaceRoot, settings, options).catch(() => undefined);
    }
  }, markQueueDrop);
  if (!accepted) {
    // markQueueDrop runs synchronously for a full/stopping queue.
  }
}

/** Plan 118 F-09: how a single dependency's current state affects a dependent that waits on it. */
type DepOutcome = "success" | "failed" | "pending";

function agentDepOutcome(status: ParallelAgentTask["status"]): DepOutcome {
  if (status === "completed") return "success";
  // "worktree_ready" (staged) means no real work ran — a dependent has nothing to build on, so it is
  // NOT a satisfied prerequisite; treat it (and failed/cancelled) as permanently unsatisfiable.
  if (status === "failed" || status === "cancelled" || status === "worktree_ready") return "failed";
  return "pending";
}

function workerDepOutcome(status: WorkerTaskRecord["status"]): DepOutcome {
  if (status === "completed") return "success";
  if (status === "failed" || status === "cancelled" || status === "stopped" || status === "staged") return "failed";
  return "pending";
}

function resolveDepOutcome(depId: string, agents: ParallelAgentTask[], workers: WorkerTaskRecord[]): DepOutcome {
  const agent = agents.find((t) => t.id === depId);
  if (agent) return agentDepOutcome(agent.status);
  const worker = workers.find((t) => t.id === depId);
  if (worker) return workerDepOutcome(worker.status);
  // A referenced id that no longer exists can never be satisfied — fail the dependent rather than hang.
  return "failed";
}

/**
 * Plan 118 F-09: the background dependency scheduler. Scans agent tasks parked with `blockedOnDeps` and,
 * for each, either (a) enqueues it once every dependency has completed, or (b) fails it with a clear
 * cause once any dependency became unsatisfiable (failed/cancelled/staged/missing) — never leaving a
 * dependent waiting forever. `claimBlockedRelease` makes the enqueue/fail decision exactly-once even
 * when several settling workers call this concurrently. Invoked after every worker settles and once at
 * rehydrate (dependencies may have completed while the host was down).
 */
export async function releaseReadyBackgroundDependents(
  workspaceRoot: string,
  settings: ConnectSettings,
  options: BackgroundWorkerOptions = {},
): Promise<{ released: number; failed: number }> {
  const agentStore = new ParallelAgentTaskStore(workspaceStatePaths(workspaceRoot).agents);
  const workerStore = new WorkerTaskStore(workspaceStatePaths(workspaceRoot).workerTasks);
  const catalog = new AgentCatalog();
  const agents = await agentStore.list().catch(() => [] as ParallelAgentTask[]);
  const workers = await workerStore.list().catch(() => [] as WorkerTaskRecord[]);
  // Only a still-pending task is a live blocked dependent. One already cancelled/failed (e.g. via
  // background_cancel while it waited) must NOT be resurrected — skip it even if its blockedOnDeps
  // flag lingers.
  const blocked = agents.filter((a) => a.status === "pending" && a.blockedOnDeps && a.blockedOnDeps.length > 0);
  let released = 0;
  let failed = 0;
  for (const agentTask of blocked) {
    const deps = agentTask.blockedOnDeps ?? [];
    const outcomes = deps.map((d) => resolveDepOutcome(d, agents, workers));
    const findWorker = (): WorkerTaskRecord | undefined =>
      (agentTask.workerTaskId ? workers.find((w) => w.id === agentTask.workerTaskId) : undefined)
      ?? workers.find((w) => w.agentTaskId === agentTask.id);

    if (outcomes.some((o) => o === "failed")) {
      // Claim first (exactly-once), then fail the dependent with the blocking dep ids.
      if (!(await agentStore.claimBlockedRelease(agentTask.id))) continue;
      const blockers = deps.filter((_d, i) => outcomes[i] === "failed");
      await agentStore.update(agentTask.id, { status: "failed" }).catch(() => undefined);
      const workerTask = findWorker();
      if (workerTask) {
        await workerStore.update(workerTask.id, (record) => {
          record.status = "failed";
          record.completedAt = new Date().toISOString();
          record.error = `Dependency not satisfiable: ${blockers.join(", ")} failed/cancelled/incomplete.`;
        }).catch(() => undefined);
      }
      failed += 1;
      continue;
    }

    if (outcomes.length > 0 && outcomes.every((o) => o === "success")) {
      if (!(await agentStore.claimBlockedRelease(agentTask.id))) continue; // lost the race to another releaser
      const workerTask = findWorker();
      if (!workerTask) { failed += 1; continue; }
      const descriptor = workerTask.agentId ? catalog.getById(workerTask.agentId, settings) : undefined;
      if (!descriptor) {
        await agentStore.update(agentTask.id, { status: "failed" }).catch(() => undefined);
        await workerStore.update(workerTask.id, (record) => {
          record.status = "failed";
          record.completedAt = new Date().toISOString();
          record.error = `Agent descriptor not found (${workerTask.agentId}); cannot release dependent.`;
        }).catch(() => undefined);
        failed += 1;
        continue;
      }
      await workerStore.update(workerTask.id, (record) => {
        record.status = "running";
        record.outputs.push({ timestamp: new Date().toISOString(), text: "Dependencies satisfied — enqueued by the dependency scheduler." });
      }).catch(() => undefined);
      const freshWorker = (await workerStore.getById(workerTask.id).catch(() => undefined)) ?? workerTask;
      enqueueBackgroundAgentWork(workspaceRoot, settings, freshWorker, { ...agentTask, blockedOnDeps: undefined }, { id: descriptor.id, readonly: descriptor.readonly }, options);
      released += 1;
    }
    // else: at least one dependency is still pending — leave the task blocked for a later pass.
  }
  return { released, failed };
}

export interface RehydrateResult {
  rehydrated: number;
  reaped: number;
  skipped: number;
}

/**
 * Walk persisted worker-task records and revive those left in flight by a prior host
 * process. Each record needs an `agentTaskId` + `agentId` so we can locate the
 * ParallelAgentTask and the AgentCatalog descriptor; missing links are marked `failed`
 * with a descriptive error.
 *
 * Designed for long-lived hosts (VSIX): re-enqueued workers run in the new process for
 * as long as it stays alive. Short-lived hosts (CLI one-shot) should keep using
 * `WorkerTaskStore.recoverOrphanedRunning` since they cannot sustain the worker.
 */
export async function rehydrateBackgroundTasks(
  workspaceRoot: string,
  settings: ConnectSettings,
  options: BackgroundWorkerOptions = {},
): Promise<RehydrateResult> {
  const workerStore = new WorkerTaskStore(workspaceStatePaths(workspaceRoot).workerTasks);
  const agentStore = new ParallelAgentTaskStore(workspaceStatePaths(workspaceRoot).agents);
  const catalog = new AgentCatalog();
  const workerTasks = await workerStore.list();
  let rehydrated = 0;
  let reaped = 0;
  let skipped = 0;

  const failWorkerTask = async (id: string, reason: string): Promise<void> => {
    await workerStore.update(id, (record) => {
      record.status = "failed";
      record.completedAt = new Date().toISOString();
      record.error = record.error ?? reason;
    }).catch(() => undefined);
  };

  for (const workerTask of workerTasks) {
    if (workerTask.status !== "running" && workerTask.status !== "pending") {
      skipped += 1;
      continue;
    }
    if (!workerTask.agentTaskId || !workerTask.agentId) {
      // Background workers created without rehydration metadata (e.g. older records or
      // raw worker_task entries) cannot be revived; mark them as failed so callers see
      // a definitive outcome instead of a stuck `running`.
      await failWorkerTask(workerTask.id, "Background task abandoned: no rehydration metadata (host restarted before completion).");
      reaped += 1;
      continue;
    }
    const agentTasks = await agentStore.list();
    // Plan 118 F-09: try the forward link (worker → agent) first, then a REVERSE repair (agent whose
    // workerTaskId points back at this worker) before giving up. A half-written link pair (worker saved
    // with an agentTaskId whose agent record's own back-link was written a beat later, or an id mismatch
    // from an interrupted create) is recoverable instead of being abandoned as "not found".
    let agentTask = agentTasks.find((t) => t.id === workerTask.agentTaskId);
    if (!agentTask) {
      const repaired = agentTasks.find((t) => t.workerTaskId === workerTask.id);
      if (repaired) {
        agentTask = repaired;
        await workerStore.update(workerTask.id, (record) => {
          record.agentTaskId = repaired.id;
          record.outputs.push({ timestamp: new Date().toISOString(), text: `Repaired broken agent link on restart: reverse-matched agent task ${repaired.id}.` });
        }).catch(() => undefined);
      }
    }
    if (!agentTask) {
      await failWorkerTask(workerTask.id, `Background task abandoned: parallel agent task ${workerTask.agentTaskId} not found (no reverse link either).`);
      reaped += 1;
      continue;
    }
    // Plan 118 F-09: a task still waiting on dependencies is owned by the dependency scheduler (invoked
    // after this loop), NOT by rehydration — do not enqueue it here or it would run ignoring its deps.
    if (agentTask.blockedOnDeps && agentTask.blockedOnDeps.length > 0) {
      skipped += 1;
      continue;
    }
    // Terminal agentTask: align worker status without rehydrating.
    if (agentTask.status === "completed" || agentTask.status === "failed" || agentTask.status === "cancelled" || agentTask.status === "worktree_ready") {
      await workerStore.update(workerTask.id, (record) => {
        record.status = mapWorkerStatus(agentTask.status);
        record.completedAt = record.completedAt ?? new Date().toISOString();
        record.outputs.push({ timestamp: new Date().toISOString(), text: `Agent task already in terminal state ${agentTask.status}; no rehydration needed.` });
      }).catch(() => undefined);
      reaped += 1;
      continue;
    }
    const descriptor = catalog.getById(workerTask.agentId, settings);
    if (!descriptor) {
      await failWorkerTask(workerTask.id, `Background task abandoned: agent descriptor not found (${workerTask.agentId}).`);
      reaped += 1;
      continue;
    }
    // Plan 117 F-01: if a prior host recorded this worker's pid (onProgress above) and that OS process
    // is STILL alive — a POSIX detached CLI worker survives its parent host's exit — re-enqueuing here
    // would run a SECOND worker against the same worktree (concurrent edits, duplicate API calls,
    // commit conflicts). Skip re-spawn: the surviving worker is still doing the work, and the record's
    // own staleness path (recoverStaleAgents / evictStale) reclaims it if that process later dies.
    if (agentTask.pid !== undefined && isPidAlive(agentTask.pid)) {
      await workerStore.update(workerTask.id, (record) => {
        record.outputs.push({ timestamp: new Date().toISOString(), text: `Prior worker process (pid ${agentTask.pid}) is still alive after host restart; not re-spawning to avoid a duplicate on the same worktree.` });
      }).catch(() => undefined);
      skipped += 1;
      continue;
    }
    // A-H02: atomically claim the record before re-enqueuing. If another host (or an overlapping
    // restart pass) already holds an unexpired claim, skip — this prevents the same worker from
    // being run twice against the same worktree. Lease ~= the stale timeout (or 30 min default).
    const leaseMs = settings.backgroundTasks.staleTimeoutMs ?? 1_800_000;
    const claimed = await workerStore.tryClaimForRehydrate(workerTask.id, leaseMs).catch(() => false);
    if (!claimed) {
      skipped += 1;
      continue;
    }
    await workerStore.update(workerTask.id, (record) => {
      record.outputs.push({ timestamp: new Date().toISOString(), text: "Rehydrated by host after restart." });
    }).catch(() => undefined);
    // Re-establish the parallel agent task as running so its status mirrors the worker's.
    await agentStore.update(agentTask.id, { status: "running" }).catch(() => undefined);
    enqueueBackgroundAgentWork(workspaceRoot, settings, workerTask, agentTask, descriptor, options);
    rehydrated += 1;
  }

  // Plan 118 F-09: dependencies may have completed while the host was down — release any now-ready
  // blocked dependents (and fail those whose prerequisites became unsatisfiable).
  await releaseReadyBackgroundDependents(workspaceRoot, settings, options).catch(() => undefined);

  return { rehydrated, reaped, skipped };
}

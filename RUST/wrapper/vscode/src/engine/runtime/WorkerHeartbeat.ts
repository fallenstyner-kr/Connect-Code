import { existsSync } from "node:fs";
import { mkdir, readdir, readFile, rename, stat, writeFile } from "node:fs/promises";
import * as path from "node:path";

/**
 * Plan 116 F-1 — explicit sub-agent worker heartbeat protocol.
 *
 * Root cause this addresses: before this module existed, the parent's only signal that a spawned
 * `node cli.js run ...` sub-agent worker was alive was OS process existence (unreliable across
 * platforms) and incidental execution-log writes (silent for long provider calls, or entirely absent
 * when `logging.execution.enabled=false`). A worker that hung or died silently looked identical to a
 * worker doing legitimate long-running work, so the parent just waited — forever if `killProcessTree`
 * also failed to terminate it (see SubagentRunner.ts settleOnce/beginAbandon).
 *
 * The heartbeat file is written by the CHILD process independent of execution logging, model output,
 * or stdout, so it is a signal the parent can trust regardless of those being disabled.
 */

export type WorkerHeartbeatState = "ready" | "running";

export interface WorkerHeartbeatFile {
  workerInstanceId: string;
  pid: number;
  parentPid?: number;
  state: WorkerHeartbeatState;
  sequence: number;
  timestamp: string;
}

const HEARTBEAT_FILE_NAME = "heartbeat.json";

export function heartbeatPathFor(logDir: string): string {
  return path.join(logDir, HEARTBEAT_FILE_NAME);
}

/** Atomic write (temp file + rename) so the parent never observes a half-written JSON payload. */
async function writeHeartbeatAtomic(filePath: string, payload: WorkerHeartbeatFile): Promise<void> {
  await mkdir(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${payload.sequence}.tmp`;
  await writeFile(tmp, JSON.stringify(payload), "utf8");
  await rename(tmp, filePath);
}

export interface WorkerHeartbeatHandle {
  stop: () => void;
}

/**
 * Child-side: call once near CLI startup. No-ops when the required env vars are absent, so normal
 * (non-sub-agent) CLI invocations are unaffected. `CONNECT_CODE_WORKER_INSTANCE_ID` and
 * `CONNECT_CODE_LOG_DIR` are set by the parent only when spawning a sub-agent worker
 * (see SubagentRunner.ts `cliWorkerLifecycle`).
 */
export function startWorkerHeartbeat(env: Record<string, string | undefined> = process.env): WorkerHeartbeatHandle {
  const instanceId = env.CONNECT_CODE_WORKER_INSTANCE_ID;
  const logDir = env.CONNECT_CODE_LOG_DIR;
  if (!instanceId || !logDir) return { stop: () => undefined };
  const intervalMs = Math.max(1000, Number.parseInt(env.CONNECT_CODE_HEARTBEAT_INTERVAL_MS ?? "", 10) || 20000);
  const parentPid = Number.parseInt(env.CONNECT_CODE_PARENT_PID ?? "", 10);
  const filePath = heartbeatPathFor(logDir);
  let sequence = 0;
  let stopped = false;
  let writeInFlight = false;

  const write = (state: WorkerHeartbeatState) => {
    if (stopped || writeInFlight) return;
    writeInFlight = true;
    sequence += 1;
    void writeHeartbeatAtomic(filePath, {
      workerInstanceId: instanceId,
      pid: process.pid,
      parentPid: Number.isFinite(parentPid) ? parentPid : undefined,
      state,
      sequence,
      timestamp: new Date().toISOString(),
    }).catch(() => undefined).finally(() => { writeInFlight = false; });
  };

  write("ready");
  const timer = setInterval(() => write("running"), intervalMs);
  (timer as unknown as { unref?: () => void }).unref?.();

  return {
    stop: () => {
      stopped = true;
      clearInterval(timer);
    },
  };
}

/** Parent-side: best-effort read. A missing/corrupt file is a normal transient state (child hasn't
 * written yet, or is mid atomic-rename) — never throws, reports undefined instead. */
export async function readWorkerHeartbeat(logDir: string): Promise<WorkerHeartbeatFile | undefined> {
  const filePath = heartbeatPathFor(logDir);
  if (!existsSync(filePath)) return undefined;
  try {
    const raw = await readFile(filePath, "utf8");
    const parsed = JSON.parse(raw) as Partial<WorkerHeartbeatFile>;
    if (!parsed || typeof parsed !== "object" || typeof parsed.workerInstanceId !== "string" || typeof parsed.sequence !== "number") {
      return undefined;
    }
    return parsed as WorkerHeartbeatFile;
  } catch {
    return undefined;
  }
}

// ─── Liveness state shared vocabulary (parent-side monitor + store + UI) ───────────────────────────

export type WorkerLivenessState =
  | "starting"
  | "running"
  | "alive-idle"
  | "suspected-hung"
  | "terminating"
  | "exited"
  | "orphaned"
  | "unknown";

export type WorkerFailureReason =
  | "worker_never_started"
  | "worker_heartbeat_lost"
  | "worker_idle_hung"
  | "worker_wall_timeout"
  | "worker_abandoned"
  | "supervised_budget_exhausted";

export interface WorkerLivenessSnapshot {
  taskId: string;
  livenessState: WorkerLivenessState;
  pid?: number;
  workerInstanceId: string;
  startedAt?: string;
  lastProbeAt: string;
  lastHeartbeatAt?: string;
  lastActivityAt?: string;
  elapsedMs: number;
  failureReason?: WorkerFailureReason;
  detail?: string;
}

export type WorkerProgressCallback = (snapshot: WorkerLivenessSnapshot) => void;

/** Thrown by runCliWorker's liveness monitor (SubagentRunner.ts) instead of a plain Error so callers
 * that need to react to the SPECIFIC deadline that fired (Plan 116 F-5: skip supervised retry rounds
 * for non-retryable reasons) can do so without string-matching the message. */
export class WorkerLivenessError extends Error {
  readonly reason: WorkerFailureReason;
  constructor(reason: WorkerFailureReason, message: string) {
    super(message);
    this.name = "WorkerLivenessError";
    this.reason = reason;
  }
}

export interface WorkerLivenessOptions {
  workerStartTimeoutMs: number;
  heartbeatIntervalMs: number;
  heartbeatTimeoutMs: number;
  workerIdleTimeoutMs: number;
  workerTimeoutMs: number;
  killGraceMs: number;
}

export const DEFAULT_WORKER_LIVENESS: WorkerLivenessOptions = {
  workerStartTimeoutMs: 30000,
  heartbeatIntervalMs: 20000,
  heartbeatTimeoutMs: 60000,
  workerIdleTimeoutMs: 600000,
  workerTimeoutMs: 1800000,
  killGraceMs: 15000,
};

/** Latest mtime across the task's execution-log JSONLs (excluding the heartbeat file itself, which is
 * a separate signal) and its worktree report — the cheapest available proxy for "did the worker make
 * progress" without a per-probe git diff. Scope choice: Plan 116 F-1 item 3 lists exec JSONL/report/
 * worktree changes as activity sources; broader worktree-wide mtime scanning is deferred (would add a
 * recursive fs walk per probe tick for marginal signal beyond report.json). */
export async function latestActivityMtime(logDir: string, worktreePath: string): Promise<number | undefined> {
  const candidates: string[] = [];
  try {
    const entries = await readdir(logDir);
    for (const name of entries) {
      if (name === HEARTBEAT_FILE_NAME) continue;
      if (name.startsWith("exec-") && name.endsWith(".jsonl")) candidates.push(path.join(logDir, name));
    }
  } catch {
    // Log dir not created yet — no activity to report.
  }
  if (worktreePath) candidates.push(path.join(worktreePath, ".connect-code", "report.json"));
  let latest: number | undefined;
  for (const file of candidates) {
    try {
      const info = await stat(file);
      if (!latest || info.mtimeMs > latest) latest = info.mtimeMs;
    } catch {
      // Not present yet.
    }
  }
  return latest;
}

function agoLabel(iso: string | undefined, nowMs: number): string {
  if (!iso) return "never";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "unknown";
  const seconds = Math.max(0, Math.round((nowMs - ms) / 1000));
  if (seconds < 60) return `${seconds}s ago`;
  return `${Math.round(seconds / 60)}m ago`;
}

/** Plan 116 F-4/F-7: human-readable one-line summary for live progress surfaces (CLI `[agent]` line,
 * `agentStatus` event `detail`) — e.g. "running · heartbeat 8s ago · activity 42s ago · elapsed 3m". */
export function formatLivenessSummary(snapshot: WorkerLivenessSnapshot): string {
  const now = Date.parse(snapshot.lastProbeAt) || Date.now();
  const elapsedSeconds = Math.round(snapshot.elapsedMs / 1000);
  const elapsedLabel = elapsedSeconds < 60 ? `${elapsedSeconds}s` : `${Math.round(elapsedSeconds / 60)}m`;
  const parts = [
    snapshot.livenessState,
    `heartbeat ${agoLabel(snapshot.lastHeartbeatAt, now)}`,
    `activity ${agoLabel(snapshot.lastActivityAt, now)}`,
    `elapsed ${elapsedLabel}`,
  ];
  if (snapshot.failureReason) parts.push(snapshot.failureReason);
  if (snapshot.detail) parts.push(snapshot.detail);
  return parts.join(" · ");
}

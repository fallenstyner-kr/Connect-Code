/** Log contract: existing worker lifecycle logging only; Ponytail forwards a mode enum, never instruction text or secrets. */
import { execFile, type ExecFileException } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { AgentCancellationRegistry } from "./AgentCancellationRegistry.js";
import { resolveLogsDir } from "./ExecutionLogStore.js";
import { InProcessTeammateTask, type TeammateExecuteFn, type TeammateLifecycle, type TeammateTaskResult, type TeammateWorkFn } from "./InProcessTeammateTask.js";
import { MergeCoordinator, type MergePlan } from "./MergeCoordinator.js";
import type { SubAgentReport } from "./MultiEditStore.js";
import type { ParallelAgentTask } from "./ParallelAgentCoordinator.js";
import { WorktreeManager, disabledHooksPath } from "./WorktreeManager.js";
import { killProcessTree } from "../tools/impls/Bash/PlatformCommandRunner.js";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import { defaultSecretRef } from "../../config/SecretStore.js";
import type { ConnectSettings } from "../../config/schema.js";
import { activeProfile, DEFAULT_RUNTIME_ITERATION_DELAY_MS, PROTECT_LAST_MESSAGES_DEFAULT } from "../../config/schema.js";
import { createId } from "./AtomicFile.js";
import {
  DEFAULT_WORKER_LIVENESS,
  WorkerLivenessError,
  latestActivityMtime,
  readWorkerHeartbeat,
  type WorkerFailureReason,
  type WorkerLivenessOptions,
  type WorkerLivenessSnapshot,
  type WorkerLivenessState,
  type WorkerProgressCallback,
} from "./WorkerHeartbeat.js";

export interface SubagentRunnerOptions {
  cancellations?: AgentCancellationRegistry;
  lifecycle?: TeammateLifecycle | ((task: ParallelAgentTask) => TeammateLifecycle);
  /**
   * Plan 55 §6: optional subagent lifecycle hook. Fired with "subagentStart" before a task runs and
   * "subagentStop" after it settles. Default absent → no behavior change. Callers wire this to
   * HookRegistry.runLifecycle; errors are swallowed so a hook never breaks the agent run.
   */
  onLifecycle?: (event: "subagentStart" | "subagentStop", task: ParallelAgentTask) => void | Promise<void>;
  /**
   * How many workers may run at once (감사 P1-2).
   *
   * `runMany` was `Promise.all(tasks.map(...))` with no limiter, and the only
   * count cap in the codebase (`extraTools`) applied solely when
   * `mode === "multi-edit"`. So in RUN or EDIT mode a `multi_agent` call with
   * 25 tasks launched 25 `cli.js` processes, 25 git worktrees, and 25 LLM
   * streams at once — and registered 25 `abort` listeners on one signal, which
   * is where `MaxListenersExceededWarning` came from.
   *
   * The intent already existed on the other path: background work goes through
   * the capacity-bounded `BackgroundTaskQueue`. This makes the foreground path
   * agree.
   *
   * **Queued, never rejected.** Every task still runs; only the number in
   * flight is bounded. Refusing the excess instead would push the model into
   * splitting the request and calling again, so a cap meant to reduce load
   * would increase the number of calls.
   */
  maxConcurrent?: number;
}

/**
 * Default in-flight worker limit when a caller supplies none.
 *
 * Matches `multiEdit.maxAgents`'s default so the two agree out of the box; a
 * caller that knows the user's setting passes it explicitly.
 */
export const DEFAULT_SUBAGENT_CONCURRENCY = 4;

/**
 * Run `items` through `worker`, at most `limit` at a time, preserving order.
 *
 * Deliberately not `Promise.all` in chunks: a chunked barrier idles every free
 * slot until the slowest member of the chunk finishes, and sub-agent runtimes
 * differ by an order of magnitude. Workers pull from a shared cursor instead,
 * so a slot is refilled the moment it frees.
 */
async function mapWithConcurrency<T, R>(
  items: readonly T[],
  limit: number,
  worker: (item: T) => Promise<R>,
): Promise<R[]> {
  const results = new Array<R>(items.length);
  const slots = Math.max(1, Math.min(limit, items.length));
  let cursor = 0;
  await Promise.all(
    Array.from({ length: slots }, async () => {
      while (true) {
        const index = cursor++;
        if (index >= items.length) return;
        results[index] = await worker(items[index]!);
      }
    }),
  );
  return results;
}

export interface ParallelRunResult {
  results: TeammateTaskResult[];
  merge: MergePlan;
}

export interface SupervisedOptions {
  /** Max main→sub-agent fix rounds before the main agent gives up on a task. */
  maxReviewRounds: number;
  workspaceRoot: string;
  /** Override report retrieval (tests). Default reads `<worktree>/.connect-code/report.json`. */
  readReport?: (task: ParallelAgentTask) => Promise<SubAgentReport | undefined>;
  /** Notified each time the main agent requests changes (a new fix round starts). */
  onReview?: (task: ParallelAgentTask, round: number, report: SubAgentReport | undefined, accepted: boolean) => void;
  /** Plan 116 F-5: total wall-clock cap across ALL review rounds for one task. When the round that just
   * finished pushed elapsed time past this cap, remaining rounds are skipped and the task fails
   * immediately rather than starting another round it has no time budget left to complete. Undefined =
   * no cap (legacy callers that do not pass `settings.parallelAgents.supervisedTotalTimeoutMs`). */
  supervisedTotalTimeoutMs?: number;
}

export interface SupervisedTaskResult {
  task: ParallelAgentTask;
  status: "accepted" | "failed";
  rounds: number;
  report?: SubAgentReport;
  /** Fix-request notes the main agent accumulated across review rounds (empty when accepted first try). */
  reviewNotes: string[];
  message: string;
}

export interface SupervisedRunResult {
  results: SupervisedTaskResult[];
  merge: MergePlan;
}

/** Instruction appended to a sub-agent's objective so it leaves a structured report for the main
 * agent to review. Kept here so worker briefs and the supervised loop agree on the report path. */
export function subAgentReportInstruction(): string {
  return [
    "",
    "When you finish, write a JSON report to `.connect-code/report.json` (relative to your working directory) so the main agent can review your work. Shape:",
    '{ "status": "completed|incomplete|failed", "summary": "...", "filesChanged": ["..."], "acceptanceResults": [{ "criterion": "...", "passed": true, "detail": "..." }], "selfCheck": "remaining issues/risks", "diagnostics": "errors if any" }',
    "Set status to \"completed\" only when every acceptance criterion passes. If the main agent requested changes, address them and update the report.",
  ].join("\n");
}

/** Accept when there is no contrary signal: a structured report (when present) must say completed
 * with all acceptance criteria passed. Absent report = worker finished without one → accept
 * best-effort (do not punish a competent worker that skipped the report). */
function reportAcceptable(report: SubAgentReport | undefined): boolean {
  if (!report) return true;
  if (report.status === "failed" || report.status === "incomplete") return false;
  if (Array.isArray(report.acceptanceResults) && report.acceptanceResults.some((r) => r && r.passed === false)) return false;
  return true;
}

/** Objective for the worker: base objective + report instruction + any accumulated fix requests. */
function buildSupervisedObjective(baseObjective: string, reviewNotes: string[]): string {
  const parts = [baseObjective, subAgentReportInstruction()];
  if (reviewNotes.length > 0) {
    parts.push("", "## Main-agent change requests (address ALL, then update the report):", ...reviewNotes.map((n, i) => `${i + 1}. ${n}`));
  }
  return parts.join("\n");
}

/** Build the change-request note the main agent sends back for a fix round. */
function buildFixNotes(report: SubAgentReport | undefined, lastError: string | undefined, round: number): string {
  const bits: string[] = [`[Review round ${round}]`];
  if (report) {
    const failed = (report.acceptanceResults ?? []).filter((r) => r && r.passed === false);
    if (failed.length > 0) bits.push(`Failing acceptance: ${failed.map((r) => `${r.criterion}${r.detail ? ` (${r.detail})` : ""}`).join("; ")}.`);
    if (report.status !== "completed") bits.push(`Reported status was "${report.status}".`);
    if (report.selfCheck) bits.push(`Self-check noted: ${report.selfCheck}.`);
    if (report.diagnostics) bits.push(`Diagnostics: ${report.diagnostics}.`);
  } else if (lastError) {
    bits.push(`Previous run errored before reporting: ${lastError.slice(0, 300)}. Complete the task and write .connect-code/report.json.`);
  } else {
    bits.push("No report was found from the previous run. Complete the task and write .connect-code/report.json with acceptance results.");
  }
  return bits.join(" ");
}

export class SubagentRunner {
  private readonly cancellations: AgentCancellationRegistry;
  private readonly lifecycleFor: (task: ParallelAgentTask) => TeammateLifecycle;
  private readonly onLifecycle?: SubagentRunnerOptions["onLifecycle"];
  private readonly maxConcurrent: number = DEFAULT_SUBAGENT_CONCURRENCY;

  constructor(options: SubagentRunnerOptions | AgentCancellationRegistry = {}) {
    if (options instanceof AgentCancellationRegistry) {
      this.cancellations = options;
      this.lifecycleFor = () => ({});
      return;
    }
    this.cancellations = options.cancellations ?? new AgentCancellationRegistry();
    const lifecycle = options.lifecycle ?? {};
    this.lifecycleFor = typeof lifecycle === "function" ? lifecycle : () => lifecycle;
    this.onLifecycle = options.onLifecycle;
    if (Number.isFinite(options.maxConcurrent) && (options.maxConcurrent ?? 0) > 0) {
      this.maxConcurrent = Math.floor(options.maxConcurrent!);
    }
  }

  private async fireLifecycle(event: "subagentStart" | "subagentStop", task: ParallelAgentTask): Promise<void> {
    if (!this.onLifecycle) return;
    try {
      await this.onLifecycle(event, task);
    } catch {
      // A lifecycle hook must never break the agent run.
    }
  }

  async run(task: ParallelAgentTask, externalSignal?: AbortSignal): Promise<TeammateTaskResult> {
    const signal = this.cancellations.create(task.id);
    const onExternalAbort = () => this.cancellations.cancel(task.id);
    externalSignal?.addEventListener("abort", onExternalAbort, { once: true });
    await this.fireLifecycle("subagentStart", task);
    try {
      return await new InProcessTeammateTask(task, this.lifecycleFor(task)).run(signal);
    } finally {
      externalSignal?.removeEventListener("abort", onExternalAbort);
      this.cancellations.clear(task.id);
      await this.fireLifecycle("subagentStop", task);
    }
  }

  async runMany(tasks: ParallelAgentTask[], externalSignal?: AbortSignal): Promise<ParallelRunResult> {
    const hasDeps = tasks.some((t) => t.dependsOn && t.dependsOn.length > 0);
    let results: TeammateTaskResult[];
    if (!hasDeps) {
      results = await mapWithConcurrency(tasks, this.maxConcurrent, (task) => this.run(task, externalSignal));
    } else {
      results = await this.runWithDependencies(tasks, externalSignal);
    }
    const merge = new MergeCoordinator().plan(results.map((result) => result.task));
    return { results, merge };
  }

  private async runWithDependencies(tasks: ParallelAgentTask[], externalSignal?: AbortSignal): Promise<TeammateTaskResult[]> {
    const completed = new Map<string, TeammateTaskResult>();
    const remaining = new Set(tasks.map((t) => t.id));
    const taskById = new Map(tasks.map((t) => [t.id, t]));

    while (remaining.size > 0) {
      const launchable = tasks.filter((t) =>
        remaining.has(t.id) && (t.dependsOn ?? []).every((dep) => {
          const depResult = completed.get(dep);
          return depResult && depResult.task.status !== "failed";
        }),
      );
      if (launchable.length === 0) {
        for (const id of remaining) {
          const task = taskById.get(id)!;
          task.status = "failed";
          completed.set(id, { task, message: "Dependency unmet.", error: "Unresolvable dependency cycle or prerequisite task failed." });
        }
        break;
      }
      // The wave is bounded too (감사 P1-2): a dependency graph whose first
      // layer is 25 independent tasks is the same fan-out as no graph at all.
      const batch = await mapWithConcurrency(launchable, this.maxConcurrent, (task) => this.run(task, externalSignal));
      for (const result of batch) {
        completed.set(result.task.id, result);
        remaining.delete(result.task.id);
      }
    }
    return tasks.map((t) => completed.get(t.id)!);
  }

  /**
   * Supervised orchestration: run each task, collect the sub-agent's report, and — when the report
   * shows the work is incomplete/failed or the worker errored — request changes and re-run the SAME
   * worktree (preserving prior work) with the review notes, up to maxReviewRounds. The main agent
   * decides per-task termination (accepted, or failed after the round budget). Respects dependsOn.
   */
  async runManySupervised(tasks: ParallelAgentTask[], opts: SupervisedOptions, externalSignal?: AbortSignal): Promise<SupervisedRunResult> {
    const results: SupervisedTaskResult[] = [];
    const byId = new Map<string, SupervisedTaskResult>();
    const remaining = new Set(tasks.map((t) => t.id));
    while (remaining.size > 0) {
      const launchable = tasks.filter((t) => remaining.has(t.id) && (t.dependsOn ?? []).every((dep) => {
        const r = byId.get(dep);
        // Use the same policy as runMany: a dep is "done" when it is not failed (accepted OR cancelled
        // are both terminal without blocking the dependent). Requiring "accepted" only would leave
        // dependents stuck if a preceding task was cancelled/aborted.
        return r && r.status !== "failed";
      }));
      if (launchable.length === 0) {
        for (const id of remaining) {
          const task = tasks.find((t) => t.id === id)!;
          task.status = "failed";
          const r: SupervisedTaskResult = { task, status: "failed", rounds: 0, reviewNotes: [], message: "Dependency unmet or prerequisite task was not accepted." };
          results.push(r); byId.set(id, r);
        }
        break;
      }
      const batch = await mapWithConcurrency(launchable, this.maxConcurrent, (task) => this.runSupervisedTask(task, opts, externalSignal));
      for (const r of batch) { results.push(r); byId.set(r.task.id, r); remaining.delete(r.task.id); }
    }
    const ordered = tasks.map((t) => byId.get(t.id)!).filter(Boolean);
    const merge = new MergeCoordinator().plan(ordered.filter((r) => r.status === "accepted").map((r) => r.task));
    return { results: ordered, merge };
  }

  /** Run one task under main-agent supervision: execute → report → review → (fix-request → re-run)*. */
  async runSupervisedTask(task: ParallelAgentTask, opts: SupervisedOptions, externalSignal?: AbortSignal): Promise<SupervisedTaskResult> {
    const lifecycle = this.lifecycleFor(task);
    const signal = this.cancellations.create(task.id);
    const onExternalAbort = () => this.cancellations.cancel(task.id);
    externalSignal?.addEventListener("abort", onExternalAbort, { once: true });
    const baseObjective = task.objective;
    const reviewNotes: string[] = [];
    const readReport = opts.readReport ?? ((t) => this.readWorktreeReport(t, opts.workspaceRoot));
    const taskStartedAt = Date.now();
    let round = 0;
    let report: SubAgentReport | undefined;
    let lastError: string | undefined;
    let lastFailureReason: WorkerFailureReason | undefined;
    try {
      // NOTE: task.status mutations here are reflected on the in-memory object only. Callers that
      // persist tasks (e.g. extraTools via ParallelAgentTaskStore) are responsible for calling
      // store.update() after runSupervisedTask returns — the runner does not own the store.
      if (signal.aborted) { task.status = "cancelled"; return { task, status: "failed", rounds: 0, reviewNotes: [...reviewNotes], message: "aborted" }; }
      if (lifecycle.prepare) {
        task.status = "running";
        await lifecycle.prepare(task, signal);
        if (signal.aborted) { task.status = "cancelled"; return { task, status: "failed", rounds: 0, reviewNotes: [...reviewNotes], message: "aborted" }; }
      }
      const execute = lifecycle.execute ?? (async () => undefined);
      const successOutcome = lifecycle.successOutcome ?? "completed";
      while (true) {
        task.objective = buildSupervisedObjective(baseObjective, reviewNotes);
        task.status = "running";
        let executeFailed = false;
        lastFailureReason = undefined;
        try {
          await execute(task, signal);
        } catch (error) {
          executeFailed = true;
          lastError = error instanceof Error ? error.message : String(error);
          lastFailureReason = error instanceof WorkerLivenessError ? error.reason : undefined;
        }
        if (signal.aborted) { task.status = "cancelled"; await this.runFinalize(lifecycle, task, "cancelled"); return { task, status: "failed", rounds: round, report, reviewNotes: [...reviewNotes], message: "aborted" }; }
        report = await readReport(task).catch(() => undefined);
        // Plan 116 F-6/RC-9: exit 0 with no report is no longer auto-accepted. Require either a
        // structured report OR real committed worktree evidence (the deterministic commit
        // commitWorktreeChanges makes when it finds actual changes) — a worker that ran and produced
        // NEITHER is treated as having no evidence of completed work, not silently accepted.
        const hasEvidence = report !== undefined || await this.hasCommittedWorktreeChanges(task).catch(() => false);
        const accepted = !executeFailed && successOutcome === "completed" && hasEvidence && reportAcceptable(report);
        opts.onReview?.(task, round, report, accepted);
        if (accepted) {
          task.status = "completed";
          await this.runFinalize(lifecycle, task, successOutcome);
          return { task, status: "accepted", rounds: round, report, reviewNotes: [...reviewNotes], message: `Accepted after ${round} fix round(s).` };
        }
        // Plan 116 F-5: a non-retryable worker-liveness failure (heartbeat lost, idle-hung, never
        // started, or abandoned) means the ENVIRONMENT was unresponsive, not that the task's content
        // needs a fix — re-running under the same conditions would just repeat the same silent stall
        // for another full round budget. Fail immediately instead of consuming review rounds.
        if (lastFailureReason && NON_RETRYABLE_WORKER_FAILURES.has(lastFailureReason)) {
          task.status = "failed";
          await this.runFinalize(lifecycle, task, "failed");
          return { task, status: "failed", rounds: round, report, reviewNotes: [...reviewNotes], message: `Sub-agent worker unresponsive (${lastFailureReason}) — not retried: ${lastError ?? "no detail"}` };
        }
        round += 1;
        const elapsed = Date.now() - taskStartedAt;
        if (opts.supervisedTotalTimeoutMs !== undefined && elapsed > opts.supervisedTotalTimeoutMs) {
          task.status = "failed";
          await this.runFinalize(lifecycle, task, "failed");
          return { task, status: "failed", rounds: round, report, reviewNotes: [...reviewNotes], message: `Supervised review budget exhausted (${Math.round(elapsed / 1000)}s elapsed, cap ${Math.round(opts.supervisedTotalTimeoutMs / 1000)}s) after ${round} round(s).` };
        }
        if (round > opts.maxReviewRounds) break;
        reviewNotes.push(buildFixNotes(report, lastError, round));
      }
      task.status = "failed";
      await this.runFinalize(lifecycle, task, "failed");
      return { task, status: "failed", rounds: round, report, reviewNotes: [...reviewNotes], message: `Not accepted after ${opts.maxReviewRounds} review round(s).` };
    } finally {
      task.objective = baseObjective;
      externalSignal?.removeEventListener("abort", onExternalAbort);
      this.cancellations.clear(task.id);
    }
  }

  /** Plan 116 F-6: fallback completion evidence when the worker did not write a structured report —
   * checks whether commitWorktreeChanges (cliWorkerLifecycle's execute, run before this is called)
   * actually found and committed real changes on the task's agent branch. */
  private async hasCommittedWorktreeChanges(task: ParallelAgentTask): Promise<boolean> {
    if (!task.worktreePath || !task.branchName) return false;
    try {
      const log = await runGitWorker(task.worktreePath, ["log", "-1", "--format=%s", task.branchName]);
      return log.stdout.includes(AGENT_RESULT_COMMIT_MARKER);
    } catch {
      return false;
    }
  }

  private async runFinalize(lifecycle: TeammateLifecycle, task: ParallelAgentTask, outcome: "completed" | "worktree_ready" | "failed" | "cancelled"): Promise<void> {
    if (!lifecycle.finalize) return;
    await lifecycle.finalize(task, outcome).catch(() => undefined);
  }

  private async readWorktreeReport(task: ParallelAgentTask, workspaceRoot: string): Promise<SubAgentReport | undefined> {
    const base = task.worktreePath ? path.resolve(workspaceRoot, task.worktreePath) : workspaceRoot;
    const reportPath = path.join(base, ".connect-code", "report.json");
    if (!existsSync(reportPath)) return undefined;
    const raw = await readFile(reportPath, "utf8").catch(() => undefined);
    if (raw === undefined) return undefined;
    try {
      const parsed = JSON.parse(raw) as SubAgentReport;
      return parsed && typeof parsed === "object" ? parsed : undefined;
    } catch {
      return undefined;
    }
  }

  cancel(taskId: string): boolean {
    return this.cancellations.cancel(taskId);
  }
}

export interface WorktreeLifecycleOptions {
  /** Pass-through to WorktreeManager: opt into non-git directory fallback when workspace lacks .git. */
  allowNonGit?: boolean;
}

export function worktreeBackedLifecycle(
  workspaceRoot: string,
  execute?: TeammateExecuteFn,
  options: WorktreeLifecycleOptions = {},
): TeammateLifecycle {
  const manager = new WorktreeManager(workspaceRoot, { allowNonGit: options.allowNonGit });
  // When no real execute is provided we only stage an OBJECTIVE.md inside the worktree;
  // no AI/CLI worker actually runs. Mark this as `worktree_ready` so callers do not
  // mistakenly believe the task ran to completion.
  const successOutcome = execute ? "completed" : "worktree_ready";
  return {
    prepare: async (task, signal) => {
      if (signal?.aborted) return;
      const created = await manager.create(task);
      task.worktreePath = created.path;
    },
    execute: execute ?? defaultWorktreeExecute,
    finalize: async (task, outcome) => {
      // 성공한 worktree 는 남긴다 — 산출물이 `apply_agent_merge` 로 병합될 때까지
      // 브랜치가 그것을 들고 있어야 한다.
      if (outcome === "completed" || outcome === "worktree_ready") return;
      /*
       * 실패·취소는 **남길 것이 없으므로 purge 한다** (32회차 R32-2).
       *
       * 종전에는 평범한 `remove` 였는데, `prepare`/`execute` 가 worktree 안에 써 둔
       * 발판(`OBJECTIVE.md` · `agent-output.txt` · `agents.json` · undo 블롭) 때문에
       * `git worktree remove` 가 "contains modified or untracked files" 로 거부했다.
       * 실측(2026-09-01): 실패한 위임 둘이 worktree 와 `connect-agent/*` 브랜치를 그대로
       * 남겼고, 앱을 닫아도 다시 켜도 남았다.
       *
       * 실패해도 결과를 덮지 않는다 — 정리 실패가 작업 실패보다 중요할 수 없다. `purge`
       * 가 종전의 유일한 실패 원인(미추적 발판 파일)을 없애므로, 남은 catch 는 잠긴 파일
       * 같은 드문 경우만 삼킨다. 그것을 알리려면 이 팩토리에 없는 채널을 새로 만들어야
       * 하는데, 얻는 것에 비해 비싸다.
       */
      await manager.remove(task, { purge: true }).catch(() => undefined);
    },
    successOutcome,
  };
}

const defaultWorktreeExecute: TeammateExecuteFn = async (task, signal) => {
  if (signal?.aborted) return;
  const briefDir = path.join(task.worktreePath, ".connect-code");
  await mkdir(briefDir, { recursive: true });
  if (signal?.aborted) return;
  const brief = [
    `# ${task.title}`,
    "",
    `Agent task: ${task.id}`,
    `Branch: ${task.branchName}`,
    `Parent session: ${task.parentSessionId}`,
    `Write scope: ${task.writeScope.join(", ") || "(unset)"}`,
    "",
    "## Objective",
    "",
    task.objective,
    "",
  ].join("\n");
  await writeFile(path.join(briefDir, "OBJECTIVE.md"), brief, "utf8");
};

// ─── CLI worker lifecycle ────────────────────────────────────────────────────

const DEFAULT_CLI_WORKER_TIMEOUT_MS = 30 * 60 * 1000;
const CLI_WORKER_MAX_BUFFER = 10 * 1024 * 1024;
/** Shared with commitWorktreeChanges' commit message and hasCommittedWorktreeChanges' evidence check
 * (Plan 116 F-6) so the two stay in sync by construction rather than by matching string literals. */
const AGENT_RESULT_COMMIT_MARKER = "connect-code agent result";
/** Plan 116 F-5: worker-liveness failures that mean the ENVIRONMENT was unresponsive rather than the
 * task's output being wrong — retrying under the same conditions would not help. */
const NON_RETRYABLE_WORKER_FAILURES: ReadonlySet<WorkerFailureReason> = new Set([
  "worker_never_started",
  "worker_heartbeat_lost",
  "worker_idle_hung",
  "worker_abandoned",
]);
const AGENT_DEPTH_ENV = "CONNECT_CODE_AGENT_DEPTH";
const MAX_AGENT_DEPTH = 1;
// Iteration budget for a delegated sub-agent. Much higher than the interactive default (8) because
// a worker must analyze, write multiple files, and self-verify in one non-interactive run; the
// CONNECT_CODE_SUBAGENT_MAX_ITERATIONS env var overrides it.
const SUBAGENT_MAX_ITERATIONS = (() => {
  const parsed = Number.parseInt(process.env.CONNECT_CODE_SUBAGENT_MAX_ITERATIONS ?? "", 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 30;
})();

/**
 * Plan 132: env a worker must be TOLD, not left to inherit.
 *
 * A sub-agent is a separate CLI process, so the parent's VS Code settings never reach it — without
 * this it would fall back to the CLI default and pace differently from the host that spawned it.
 * Spread AFTER `...process.env` in the worker env so an inherited shell value cannot override the
 * parent's effective setting. `?? DEFAULT` covers the partial `runtime` objects
 * `createDefaultSettings` lets through (TRAP-6).
 *
 * Extracted as a pure function so the parent→child parity test can assert the handoff without
 * spawning a real worker (Plan 131 CR-01: tests must not depend on live worker processes).
 */
export function subagentPacingEnv(settings: ConnectSettings): Record<string, string> {
  return {
    // Explicit off overrides a stale inherited shell value too.
    CONNECT_CODE_PONYTAIL_PARENT_MODE: settings.skills?.ponytail?.mode ?? "off",
    CONNECT_CODE_ITERATION_DELAY_MS: String(settings.runtime.iterationDelayMs ?? DEFAULT_RUNTIME_ITERATION_DELAY_MS),
    // Plan 167 F-05: 부모가 서버 계측을 껐으면 자식(CLI 작업자)도 끈다 — 기본(켬)일 때는 싣지 않아 종전과 같다.
    ...(settings.contextWindow?.serverProbe === false ? { CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE: "false" } : {}),
    // Plan 167 F-03: 부모가 송신 전 게이트를 warn 으로 물렸으면 자식도 — 기본(enforce)일 때는 싣지 않아 종전과 같다.
    ...(settings.contextWindow?.preSendGate === "warn" ? { CONNECT_CODE_CONTEXT_WINDOW_PRE_SEND_GATE: "warn" } : {}),
    // Plan 167 F-09 (리뷰 L-13(2)): 부모가 content 안 `<think>` 분리를 껐으면 자식도 — 기본(auto)·on 일 때는 싣지 않아 종전과 같다.
    ...(settings.generation?.splitInlineThink === "off" ? { CONNECT_CODE_GENERATION_SPLIT_INLINE_THINK: "off" } : {}),
    // Plan 167 F-07 · §5 (리뷰 M-14): 압축 꼬리 하한 — 기본(4)과 다를 때만 싣는다.
    ...(typeof settings.contextWindow?.compaction?.protectLastMessages === "number" && settings.contextWindow.compaction.protectLastMessages !== PROTECT_LAST_MESSAGES_DEFAULT
      ? { CONNECT_CODE_CONTEXT_WINDOW_PROTECT_LAST_MESSAGES: String(settings.contextWindow.compaction.protectLastMessages) }
      : {}),
    // Plan 169 · Plan 166 D-15: 도구 출력 게이트는 작업자에도 같은 프로파일로 — 저장소는 끄므로(`--context-store-disabled`) 분류 · 증거 ·
    // head/tail · 발췌만. 켬 · 끔을 **언제나 명시적으로** 싣는다(2026-10-28 갭 보고서 #7): 1.7.3 부터 자식 CLI 의 설치 기본값이 켬이라,
    // 부모가 껐을 때 아무것도 싣지 않으면 자식만 게이트가 켜졌다. 셸에서 물려받은 값보다 부모 설정이 이긴다(`...process.env` 뒤에 펼친다).
    CONNECT_CODE_TOOL_OUTPUT_GATE: settings.toolOutput?.gate.enabled === true ? "true" : "false",
    ...(settings.toolOutput?.gate.enabled === true ? { CONNECT_CODE_TOOL_OUTPUT_PROFILE: settings.toolOutput.profile } : {}),
  };
}

/**
 * 작업자가 물려받는 부모 환경 — 전역 키 `CONNECT_CODE_API_KEY` 만 뺀다 (2026-10-28 리뷰 M1).
 *
 * 전역 키의 수신자 판정(`EnvSecretStore`, 갭 보고서 S1)은 부모의 프로필 목록 전체를 보고 한다. 자식은 일회성 프로필 하나로 뜨므로
 * 같은 판정이 언제나 "수신자 하나" 가 되어, 부모가 거절한 키를 자식이 그대로 보냈다. 부모가 판정을 마친 키는 이미 `env[ref]` 로
 * 넘어가므로(아래 `cliWorkerLifecycle`) 전역 키를 물려줄 이유가 없다. 순수 함수로 뗀 것은 실제 작업자를 띄우지 않고 시험하기
 * 위해서다(`subagentPacingEnv` 와 같은 이유).
 */
export function workerInheritedEnv(parent: NodeJS.ProcessEnv): Record<string, string> {
  const env = { ...(parent as Record<string, string>) };
  // Windows 환경변수 이름은 대소문자를 가리지 않는다 — 펼친 사본은 가리므로 이름을 맞춰 지운다.
  for (const name of Object.keys(env)) if (name.toUpperCase() === "CONNECT_CODE_API_KEY") delete env[name];
  return env;
}

export interface CliWorkerLifecycleOptions {
  /** Optional secret store to materialize API keys into the sub-process env. */
  secrets?: ApiKeyStore;
  /** Override the per-task timeout. Falls back to `settings.parallelAgents.workerTimeoutMs`. */
  workerTimeoutMs?: number;
  /** Explicit path to cli.js. Overrides resolveCliPath() — required in VSIX environments. */
  cliPath?: string;
  /** Pass-through to WorktreeManager: opt into non-git directory fallback. */
  allowNonGit?: boolean;
  /** Plan 116 F-4/F-7: live per-probe liveness snapshots (heartbeat/activity/deadline state),
   * independent of the tool call's own await — callers thread this to `context.emit` and
   * `ParallelAgentTaskStore.update` so progress is visible before the worker settles. */
  onProgress?: WorkerProgressCallback;
}

/**
 * A lifecycle that prepares a git worktree, then runs `node <cli.js> run <objective>`
 * inside it using the active profile from settings. Output is saved to
 * `.connect-code/agent-output.txt` in the worktree for later inspection.
 *
 * Permission mode is inherited from the parent `settings.permissions.defaultMode`
 * so sub-agents do not gain elevated access. API keys from the secret store are
 * forwarded via `env[apiKeyRef]` when available. The current agent depth is
 * tracked through the `CONNECT_CODE_AGENT_DEPTH` env var to bound recursion.
 */
export function cliWorkerLifecycle(
  workspaceRoot: string,
  settings: ConnectSettings,
  options: CliWorkerLifecycleOptions = {},
): TeammateLifecycle {
  const profile = activeProfile(settings);
  const depth = Number.parseInt(process.env[AGENT_DEPTH_ENV] ?? "0", 10) || 0;
  const execute: TeammateExecuteFn = async (task, signal) => {
    if (signal?.aborted) return;
    if (depth >= MAX_AGENT_DEPTH) {
      throw new Error(`Refusing to spawn sub-agent: ${AGENT_DEPTH_ENV}=${depth} already at the maximum depth (${MAX_AGENT_DEPTH}).`);
    }
    const cliPath = options.cliPath ?? resolveCliPath();
    /*
     * Fail before staging anything when the worker entry point is not there.
     *
     * A host that does not pass `cliPath` and does not ship `cli.js` used to reach
     * spawn with a guessed path that never existed, and the failure surfaced as a
     * generic "Cannot find module" after the worktree had already been prepared.
     * The packaged desktop app is exactly that host, so say so plainly instead.
     * `resolveCliPath()` no longer guesses (D-BUG-001) — `undefined` means "none".
     * A directory is not an entry point either: `node <dir>` runs that folder's
     * package.json main / index.js, and a folder the user opened can sit in
     * argv[1] with a name ending in "cli" (독립 검토 review18-ui).
     */
    if (!cliPath || !isRegularFile(cliPath)) {
      throw new Error(
        `Sub-agent worker entry point not found${cliPath ? ` at "${cliPath}"` : ""}. `
        + "This host does not ship cli.js; set CONNECT_CODE_CLI_PATH to a checkout's out/cli.js to run CLI workers.",
      );
    }
    const briefDir = path.join(task.worktreePath, ".connect-code");
    await mkdir(briefDir, { recursive: true });
    await writeFile(
      path.join(briefDir, "OBJECTIVE.md"),
      [`# ${task.title}`, "", task.objective, ""].join("\n"),
      "utf8",
    );
    const outputFile = path.join(briefDir, "agent-output.txt");
    const apiKey = options.secrets ? await options.secrets.getApiKey(defaultSecretRef(profile)).catch(() => undefined) : undefined;
    const env: Record<string, string> = {
      ...workerInheritedEnv(process.env),
      [AGENT_DEPTH_ENV]: String(depth + 1),
      // The CLI's one-off profile must use THIS parent's reference, including
      // when no key exists. Otherwise it falls back to an unrelated global key.
      CONNECT_CODE_WORKER_API_KEY_REF: defaultSecretRef(profile),
      // Sub-agents execute a pre-scoped, already-approved objective. Plan First is an
      // orchestrator-level gate (it blocks multi_agent(start=true) before launch), so a
      // worktree worker must NOT re-run Plan First — otherwise it tries to author/approve a
      // plan inside its sandbox, which deadlocks (no interactive approver) or derails when the
      // plan path resolves outside the worktree. Force it off regardless of inherited env.
      CONNECT_CODE_PLAN_FIRST_ENABLED: "false",
      // Sub-agents run in EDIT mode and must not inherit the parent's multi-edit orchestration
      // mode. If the parent runs in multi-edit, the child would otherwise load multiEdit.enabled=true
      // (from default settings), which re-triggers autoDelegate and blocks write_file/bash directly.
      // Force it off so the child's PermissionPolicy does not apply the delegation gate.
      CONNECT_CODE_MULTI_EDIT_ENABLED: "false",
      // Plan 65 (RB-2): route the worker's execution log into the PARENT workspace's unified log tree
      // (`<LOGS_DIR_NAME>/agents/<taskId>/`) instead of nesting a fresh log root inside every
      // worktree. Derived from `resolveLogsDir` rather than re-assembled, so the 2026-08-09 move to
      // `LOG/` could not leave sub-agents writing to the old path — which would have split the tree
      // in two without any error to notice.
      CONNECT_CODE_LOG_DIR: path.join(resolveLogsDir(workspaceRoot), "agents", task.id),
      // Plan 65 (RA-4): give the worker a usable git identity so any `git commit` it runs (via its
      // bash tool) succeeds even when the user has no global git config — the autopilot logs showed
      // sub-agents dying on "Author identity unknown". The deterministic worktree commit
      // (commitWorktreeChanges) already passes -c overrides; these env vars cover the LLM's own git use.
      GIT_AUTHOR_NAME: process.env.GIT_AUTHOR_NAME ?? "CONNECT Code",
      GIT_AUTHOR_EMAIL: process.env.GIT_AUTHOR_EMAIL ?? "connect-code@local",
      GIT_COMMITTER_NAME: process.env.GIT_COMMITTER_NAME ?? "CONNECT Code",
      GIT_COMMITTER_EMAIL: process.env.GIT_COMMITTER_EMAIL ?? "connect-code@local",
      ...subagentPacingEnv(settings),
    };
    if (apiKey) env[defaultSecretRef(profile)] = apiKey;
    // Priority: explicit options.workerTimeoutMs (e.g. `/agents start`, tests) > legacy
    // CONNECT_CODE_AGENT_WORKER_TIMEOUT_MS env override (Plan 116: kept for CLI-compat) >
    // settings.parallelAgents.workerTimeoutMs (Plan 116 settings surface) > hardcoded fallback.
    const envTimeout = Number.parseInt(process.env.CONNECT_CODE_AGENT_WORKER_TIMEOUT_MS ?? "", 10);
    const timeoutMs = options.workerTimeoutMs
      ?? (Number.isFinite(envTimeout) && envTimeout > 0 ? envTimeout : undefined)
      ?? settings.parallelAgents?.workerTimeoutMs
      ?? DEFAULT_CLI_WORKER_TIMEOUT_MS;
    const liveness: WorkerLivenessOptions = { ...DEFAULT_WORKER_LIVENESS, ...settings.parallelAgents, workerTimeoutMs: timeoutMs };
    const worker = await runCliWorker(
      cliPath,
      profile,
      task,
      settings.permissions.defaultMode,
      env,
      liveness,
      signal,
      options.onProgress,
    );
    // Sub-agent memory is recorded inside the worktree so it does not pollute the parent's memory.md.
    await writeFile(outputFile, worker.combined, "utf8").catch(() => undefined);
    // H-05: commit the worker's worktree changes onto its agent branch so they become a transferable
    // diff (git diff HEAD..<branch>) the user can actually merge. Without this the branch HEAD stays
    // at the base commit and "ready to merge" delivers nothing. No-ops for non-git/no-change cases.
    // If there WERE changes but the commit fails, throw — the lifecycle marks the task failed rather
    // than reporting a green "ready to merge" against an empty branch.
    await commitWorktreeChanges(task);
    /*
     * 작업자가 낸 답을 돌려준다 (32회차 R32-1).
     *
     * 종전에는 `output` 을 파일로만 쓰고 버렸다. 그래서 위임 결과가
     * `{status:"completed", worktreePath}` 뿐이었고, 조언·조사·검토처럼 산출물이 글뿐인
     * 역할은 맡겨도 아무것도 돌려받지 못했다.
     *
     * CLI 가 붙이는 진행 줄(`[status]` · `[tool]` · `[done]` …)은 걷어낸다. **태그를
     * 열거하지 않는다** — 지금만 23종이고 새 태그가 생기면 그대로 답에 섞인다. 줄머리가
     * 대괄호 태그인 줄을 빼는 규칙이 앞으로도 맞다. 원문은 `agent-output.txt` 에 그대로
     * 남으므로 잃는 것은 없다.
     */
    return summarizeWorkerOutput(worker.stdout);
  };
  return worktreeBackedLifecycle(workspaceRoot, execute, { allowNonGit: options.allowNonGit });
}

/** 작업자 출력에서 CLI 진행 줄을 걷어낸 답. 남는 것이 없으면 `undefined` (32회차 R32-1). */
export function summarizeWorkerOutput(raw: string, limit = 4000): string | undefined {
  const NL = String.fromCharCode(10);
  const CR = String.fromCharCode(13);
  const tagLine = new RegExp('^[ \\t]*\\[[a-z-]+\\]', 'i');
  const body = raw
    .split(NL)
    .map((line) => (line.endsWith(CR) ? line.slice(0, -1) : line))
    .filter((line) => !tagLine.test(line))
    .join(NL)
    .trim();
  if (!body) return undefined;
  return body.length > limit ? body.slice(0, limit) + String.fromCharCode(8230) : body;
}

/** Commit any changes the worker made inside its worktree onto its agent branch. Inline git
 * identity/signing/hook overrides make it succeed regardless of the user's global git config. The
 * worktree is an isolated checkout on task.branchName, so `add -A` here only captures the delegated
 * task's output, never the user's main-workspace files.
 *
 * H-05: when there are changes to transfer, `git add`/`git commit` failures are NOT swallowed —
 * they throw so the caller fails the task instead of presenting an empty branch as complete. The
 * post-commit `git status` is re-checked to confirm the working tree is clean. */
async function commitWorktreeChanges(task: ParallelAgentTask): Promise<void> {
  const cwd = task.worktreePath;
  if (!cwd) return;
  const inside = await runGitWorker(cwd, ["rev-parse", "--is-inside-work-tree"]).catch(() => null);
  if (!inside || inside.stdout.trim() !== "true") return; // non-git fallback
  const status = await runGitWorker(cwd, ["status", "--porcelain"]).catch(() => null);
  // Plan 124 (R-09/V-11): only REAL work (changes outside CONNECT's own runtime dir) is worth a commit.
  // A worker always writes .connect-code/ artifacts (OBJECTIVE.md, report.json, agent-output.txt, its
  // session file) — those must NOT become the agent branch's payload, or merging the branch would drop
  // runtime session files into the user's workspace. hasNonConnectChanges mirrors the merge-gate semantics.
  if (!status || !hasNonConnectChanges(status.stdout)) return; // no real (non-.connect-code) changes to transfer
  // Stage everything EXCEPT CONNECT's own runtime dir. The rule is unchanged — the branch stays clean of
  // runtime artifacts even in a worktree whose base commit never gitignored .connect-code (acceptance:
  // "ignore 설정에만 의존하지 않는다") — only the mechanism changed.
  //
  // 75회차: 그 규칙을 `:(exclude).connect-code` pathspec 으로 적었는데, git 은 **ignore 된 경로를
  // pathspec 으로 명시하면 거부한다**:
  //
  //     The following paths are ignored by one of your .gitignore files: .connect-code
  //     hint: Use -f if you really want to add them.                          (exit 1)
  //
  // 그리고 `.connect-code/` 를 작업공간 `.gitignore` 에 써 넣는 것은 **앱 자신**이다. 즉 이 앱이
  // 관리하는 모든 git 작업공간이 그 조건이었다. 실측(2026-09-05, 포장본): `다중 편집` 으로 사소한
  // 편집을 시키자 위임이 7회 실패하고 11분 동안 아무것도 끝나지 않았다. 이 호출은 위쪽
  // `hasNonConnectChanges` 가드를 지난 자리이므로 — 하위 에이전트가 **실제 작업을 마친 뒤** —
  // 그 결과를 옮기지 못하고 잃는 자리다.
  //
  // 그래서 이름을 부르지 않는다: 평범하게 전부 담고, 런타임 디렉터리만 색인에서 뺀다. ignore
  // 되어 있으면 `add` 가 애초에 담지 않고, ignore 되어 있지 않으면 `reset` 이 뺀다 — 두 경우 모두
  // 분기 payload 에 `.connect-code` 가 들어가지 않는다는 원래 계약 그대로다.
  await runGitWorker(cwd, ["add", "-A", "--", "."]);
  await runGitWorker(cwd, ["reset", "--quiet", "--", ".connect-code"]);
  /*
   * 앱이 **스스로 만든** `.gitignore` 는 분기에 태우지 않는다 (77회차).
   *
   * `ensureRootGitignoreEntry` 는 저장소를 처음 볼 때마다 `.connect-code/`·`LOG/` 줄을 만든다 —
   * 작업공간 루트에도, 하위 에이전트의 **워크트리에도**. 워크트리 쪽은 바로 위 `add -A` 가
   * 담아 분기에 커밋되고, 작업공간 쪽은 **미추적**으로 남는다. 그러면 병합이 이렇게 죽는다:
   *
   *     error: The following untracked working tree files would be overwritten by merge:
   *             .gitignore
   *     Aborting
   *
   * 실측(2026-09-05, 포장본): 하위 에이전트 둘이 모두 accepted 되고 `병합 준비됨` 까지 떴는데
   * `apply_agent_merge` 가 `{"merged":[],"failed":[분기 둘]}` 로 돌아왔다. 사용자는 성공한
   * 작업을 눈앞에 두고 `병합 (2건)` 이 아무것도 하지 않는 것을 본다.
   *
   * `.connect-code` 와 같은 이유다 — 이것은 우리 살림살이지 사용자의 작업이 아니다.
   * 다만 **새로 만든 경우에만** 뺀다: 이미 추적되던 `.gitignore` 를 하위 에이전트가 일부러
   * 고쳤다면 그것은 진짜 작업이고, 조용히 버리면 고치는 것보다 나쁘다. 작업공간 쪽이
   * 미추적일 때는 HEAD 에 그 파일이 없으므로 분기 쪽도 반드시 `A`(추가)로 잡힌다 —
   * 즉 실패하던 경우는 정확히 이 갈래가 덮는다.
   */
  const stagedIgnore = await runGitWorker(cwd, ["diff", "--cached", "--name-status", "--", ".gitignore"]).catch(() => null);
  if (stagedIgnore && stagedIgnore.stdout.trim().startsWith("A")) {
    await runGitWorker(cwd, ["reset", "--quiet", "--", ".gitignore"]);
  }
  await runGitWorker(cwd, [
    "-c", "user.email=connect-code@local",
    "-c", "user.name=CONNECT Code",
    "-c", "commit.gpgsign=false",
    "-c", `core.hooksPath=${disabledHooksPath()}`,
    "commit", "-m", `chore: ${AGENT_RESULT_COMMIT_MARKER} (${task.title})`,
  ]);
  // Verify the commit captured the real work: no non-.connect-code changes should remain staged/dirty.
  // (Leftover .connect-code/ entries are expected — they were deliberately excluded above.)
  const after = await runGitWorker(cwd, ["status", "--porcelain"]).catch(() => null);
  if (after && hasNonConnectChanges(after.stdout)) {
    throw new Error(`Worktree still has uncommitted changes after commit in ${cwd}; the agent's work may be incomplete.`);
  }
  /*
   * 이 작업이 **실제로** 바꾼 파일을 적어 둔다 (80회차).
   *
   * 충돌 그래프는 지금까지 `writeScope` 로만 그려졌는데, 그것은 강제되지 않는 **선언**이다 —
   * 워커에게는 프롬프트 한 줄로 전달될 뿐이고 `subagentCliArgs` 에 범위를 묶는 인자가 없다.
   * 실측(2026-09-05, 포장본): 두 워커가 각각 `src/featureA.ts`·`src/featureB.ts` 를 선언하고
   * **둘 다** `src/index.ts` 의 배럴 export 를 고쳤다. 각자 자기 기능을 내보내려면 그래야 하니
   * 흔한 일이다. 그래서 예측은 "겹치지 않음" 이었고 둘 다 `병합 준비됨` 으로 보였는데, 충돌은
   * 사용자가 병합을 누른 **뒤에야** 드러났다.
   *
   * 여기서는 이미 커밋을 마쳤으므로 무엇이 바뀌었는지 알 수 있다. 예측의 근거를 선언에서
   * 실제로 옮기면 같은 충돌을 누르기 전에 보여 준다.
   *
   * `catch` 로 삼킨다: 이것은 **예측의 정확도를 높이는 정보**이지 전달의 조건이 아니다.
   * 읽지 못했다고 커밋된 작업을 실패로 만들면 고치는 것보다 나쁘다 — 그 경우 `MergeCoordinator`
   * 가 종전대로 `writeScope` 로 되돌아간다.
   */
  const changed = await runGitWorker(cwd, ["show", "--name-only", "--format=", "HEAD"]).catch(() => null);
  if (changed) {
    const paths = changed.stdout.split("\n").map((line) => line.trim()).filter((line) => line.length > 0);
    if (paths.length > 0) task.changedPaths = paths;
  }
}

export interface AgentMergeResult {
  /** Branches successfully merged into the workspace working tree. */
  merged: string[];
  /** Branches that could not be merged cleanly (merge aborted) — apply manually. */
  failed: string[];
  /** Branches that do not exist in this repository (e.g. the worktree used the non-git directory
   * fallback, so the agent branch was never created). Reported distinctly from `failed` so the
   * user is not told a non-existent branch "had merge conflicts". */
  missing?: string[];
  /** Set when no merge was attempted at all (non-git, or dirty working tree). */
  skipped?: string;
}

/**
 * Apply completed sub-agent work to the MAIN workspace by merging each agent branch into the
 * current working tree. Sub-agents commit their output to isolated branches (commitWorktreeChanges)
 * but nothing applies them to the working tree, so an orchestrator that verifies the workspace sees
 * nothing and re-launches forever. This delivers the work — SAFELY:
 *   - only when the workspace is a git work tree,
 *   - only when the working tree is CLEAN (no uncommitted changes) so a merge cannot clobber the
 *     user's in-progress edits — otherwise the whole operation is skipped (report-only),
 *   - per-branch: a failed/conflicting merge is aborted and reported for manual handling rather
 *     than left half-applied.
 * Callers should pass only branches for tasks that are non-conflicting (merge plan readyTaskIds).
 */
export async function applyAgentBranchMerges(workspaceRoot: string, branches: string[]): Promise<AgentMergeResult> {
  if (branches.length === 0) return { merged: [], failed: [] };
  const inside = await runGitWorker(workspaceRoot, ["rev-parse", "--is-inside-work-tree"]).catch(() => null);
  if (!inside || inside.stdout.trim() !== "true") return { merged: [], failed: [], skipped: "workspace is not a git repository; apply agent branches manually" };
  const status = await runGitWorker(workspaceRoot, ["status", "--porcelain"]).catch(() => null);
  if (status && hasNonConnectChanges(status.stdout)) {
    return { merged: [], failed: [...branches], skipped: "working tree has uncommitted changes; auto-merge skipped — commit/stash then merge the agent branches manually" };
  }
  const merged: string[] = [];
  const failed: string[] = [];
  const missing: string[] = [];
  for (const branch of branches) {
    // Branch may not exist in this repo: worktree creation can use the non-git directory fallback
    // (allowNonGit / git unavailable), in which case task.branchName is fictional. Merging it would
    // fail with git's opaque "not something we can merge" — verify the ref first and report clearly.
    const exists = await runGitWorker(workspaceRoot, ["rev-parse", "--verify", "--quiet", `refs/heads/${branch}`])
      .then((r) => r.stdout.trim().length > 0)
      .catch(() => false);
    if (!exists) {
      missing.push(branch);
      continue;
    }
    try {
      await runGitWorker(workspaceRoot, [
        "-c", "user.email=connect-code@local",
        "-c", "user.name=CONNECT Code",
        "-c", "commit.gpgsign=false",
        "-c", `core.hooksPath=${disabledHooksPath()}`,
        "merge", "--no-ff", "--no-edit", branch,
      ]);
      merged.push(branch);
    } catch {
      // Conflict or other failure — abort so the working tree is left clean, and report for manual merge.
      await runGitWorker(workspaceRoot, ["merge", "--abort"]).catch(() => undefined);
      failed.push(branch);
    }
  }
  return { merged, failed, ...(missing.length ? { missing } : {}) };
}

/** 위임 병합 카드에 실을 내용. */
export interface AgentMergePreview {
  /** 합치면 작업 폴더에서 바뀌는 파일 수(분기가 겹치면 한 번). */
  total: number;
  written: number;
  deleted: number;
  /** 카드에 보인 이름(상한까지). */
  names: string[];
  /** 파일 목록을 읽지 못한 분기. 그래도 묻는다. */
  unlisted: string[];
  summary: string;
}

const MERGE_NAMES_SHOWN = 20;
const MERGE_NAME_MAX_LENGTH = 80;
const MERGE_NAMES_MAX_TOTAL = 800;

/**
 * `applyAgentBranchMerges` 가 작업 폴더를 어떻게 바꿀지 미리 읽는다 (2026-11-06 사용자 결정 3). 아무것도 바꾸지 않는다.
 *
 * undefined 면 물을 것이 없다 — git 이 아니거나 트리가 더러워 어차피 합치지 않거나(`applyAgentBranchMerges` 가 이유를 말한다), 있는 분기가 없거나, 바뀔 파일이 없다.
 * 이름은 `-z` 로 읽어 `core.quotepath` 의 영향을 받지 않는다. 카드에는 개수와 길이를 묶어 싣고 나머지는 수로 말한다.
 */
export async function previewAgentBranchMerges(workspaceRoot: string, branches: string[], language: "ko" | "en" = "en"): Promise<AgentMergePreview | undefined> {
  if (branches.length === 0) return undefined;
  const inside = await runGitWorker(workspaceRoot, ["rev-parse", "--is-inside-work-tree"]).catch(() => null);
  if (!inside || inside.stdout.trim() !== "true") return undefined;
  const status = await runGitWorker(workspaceRoot, ["status", "--porcelain"]).catch(() => null);
  if (status && hasNonConnectChanges(status.stdout)) return undefined;
  const files = new Map<string, string>();
  const unlisted: string[] = [];
  for (const branch of branches) {
    const exists = await runGitWorker(workspaceRoot, ["rev-parse", "--verify", "--quiet", `refs/heads/${branch}`]).then((r) => r.stdout.trim().length > 0).catch(() => false);
    if (!exists) continue;
    try {
      const fields = (await runGitWorker(workspaceRoot, ["diff", "--name-status", "--no-renames", "-z", `HEAD...${branch}`])).stdout.split("\0");
      for (let index = 0; index + 1 < fields.length; index += 2) files.set(fields[index + 1]!, fields[index]!);
    } catch {
      unlisted.push(branch);
    }
  }
  if (files.size === 0 && unlisted.length === 0) return undefined;
  const deleted = [...files.values()].filter((op) => op === "D").length;
  const names: string[] = [];
  const labels: string[] = [];
  let length = 0;
  for (const [name, op] of files) {
    if (names.length >= MERGE_NAMES_SHOWN) break;
    const short = name.length > MERGE_NAME_MAX_LENGTH ? `…${name.slice(-MERGE_NAME_MAX_LENGTH)}` : name;
    const label = op === "D" ? `${short} (${language === "ko" ? "삭제" : "deleted"})` : short;
    if (length + label.length > MERGE_NAMES_MAX_TOTAL && names.length > 0) break;
    names.push(name);
    labels.push(label);
    length += label.length;
  }
  const rest = files.size - names.length;
  if (rest > 0) labels.push(language === "ko" ? `… 외 ${rest}개` : `… and ${rest} more`);
  const written = files.size - deleted;
  const missing = unlisted.slice(0, 3).join(", ");
  const summary = language === "ko"
    ? `위임 작업의 결과를 작업 폴더에 병합합니다 — 파일 ${files.size}개(쓰기 ${written} · 삭제 ${deleted}): ${labels.join(", ")}.${missing ? ` 파일 목록을 읽지 못한 분기: ${missing}.` : ""} 거절하면 작업 폴더는 그대로이고 결과는 분기에 남습니다.`
    : `Merge the delegated work into the working folder — ${files.size} file(s) (${written} written, ${deleted} deleted): ${labels.join(", ")}.${missing ? ` Could not list the files of: ${missing}.` : ""} If you deny, the folder stays as it is and the results stay on the agent branch.`;
  return { total: files.size, written, deleted, names, unlisted, summary };
}

/** True when `git status --porcelain` shows any change OUTSIDE CONNECT's own runtime dir (.connect-code/)
 * or its managed .gitignore entry. CONNECT writes orchestration state (agents.json, worktrees/,
 * multi-edit.json, reports) under .connect-code/, which would otherwise always make the tree look
 * "dirty" and block auto-merge in repos that do not gitignore it. Those files are never part of the
 * merged user work, so they are ignored for the clean-tree gate. `.gitignore` is exempted for the
 * same reason (Plan 93: `ensureRootGitignoreEntry` runs on every session bootstrap and creates/
 * appends a `.connect-code/` line the very first time it sees a repo) — this is CONNECT's own additive
 * housekeeping, not in-progress user work a merge could clobber; a genuinely conflicting `.gitignore`
 * change on the incoming branch would still be caught by git's own merge-conflict machinery. */
function hasNonConnectChanges(porcelain: string): boolean {
  for (const raw of porcelain.split("\n")) {
    const line = raw.replace(/\r$/, "");
    if (line.trim().length === 0) continue;
    // Porcelain v1: 2 status chars + space + path (rename shows "old -> new"). Take the final path.
    let pathPart = line.slice(3).trim();
    const arrow = pathPart.lastIndexOf(" -> ");
    if (arrow >= 0) pathPart = pathPart.slice(arrow + 4);
    pathPart = pathPart.replace(/^"|"$/g, "");
    if (pathPart === ".connect-code" || pathPart.startsWith(".connect-code/")) continue;
    if (pathPart === ".gitignore") continue;
    return true;
  }
  return false;
}

function runGitWorker(cwd: string, args: string[]): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    /*
     * core.longpaths: `WorktreeManager.runGit` 와 같은 이유다. 1.8.0 부터 워크트리는 중앙 데이터 폴더(`…/workspaces/<slug>-<key>/worktrees/<id>`)
     * 아래에 있고, 작업자는 그 안의 `.connect-code/undo/blobs/<sha256>` 에 쓴다. 경로가 Windows 의 약 260자를 넘으면 결과를 담는
     * `git add -A` 가 "Filename too long" 으로 실패해 작업자가 끝낸 일을 잃었다(포장본 E2E `worker-bundled-cli` 실측). 다른 OS 에서는 무시된다.
     */
    execFile("git", ["-c", "core.longpaths=true", ...args], { cwd, timeout: 120000, maxBuffer: 1024 * 1024, shell: false }, (error, stdout, stderr) => {
      if (error) reject(new Error(`${error.message}\n${stderr}`.trim(), { cause: error }));
      else resolve({ stdout, stderr });
    });
  });
}

/**
 * Locate cli.js. Resolution order:
 * 1. `CONNECT_CODE_CLI_PATH` env var — explicit override for custom installs and for the
 *    desktop app pointed at a checkout.
 * 2. `process.argv[1]` when it looks like the CLI entry point (CLI mode).
 *
 * Otherwise `undefined`: this host has no worker entry point. The VS Code extension does
 * not rely on this function — it passes `cliPath` (its own `out/cli.js`) explicitly.
 *
 * There used to be a third candidate, `<cwd>/out/cli.js`. It was a guess, not a finding,
 * and its input is untrusted: launching the packaged desktop app with a freshly cloned
 * repository as the working directory turned Multi-Edit "available" and then ran
 * `node <cwd>/out/cli.js run … --yes` without any approval (종합 QA 2026-10-22,
 * D-BUG-001). A worker entry point must come from the host itself or from an explicit
 * user choice, never from whatever folder the process happened to start in.
 */
/** A worker entry point must be a regular file; missing paths and stat errors are "no". */
function isRegularFile(candidate: string): boolean {
  try {
    return statSync(candidate).isFile();
  } catch {
    return false;
  }
}

/** Trusted host registration only; never populated from workspace configuration or cwd. */
let hostCliWorker: Readonly<{ cliPath: string; nodePath: string }> | undefined;

export function setHostCliWorker(paths: Readonly<{ cliPath: string; nodePath: string }> | undefined): void {
  hostCliWorker = paths ? { ...paths } : undefined;
}

export function resolveCliPath(): string | undefined {
  const envOverride = process.env.CONNECT_CODE_CLI_PATH;
  if (envOverride && envOverride.trim().length > 0) return envOverride.trim();
  if (hostCliWorker) return hostCliWorker.cliPath;
  const argv1 = process.argv[1] ?? "";
  if (argv1.endsWith("cli.js") || argv1.endsWith("cli")) return argv1;
  return undefined;
}

/**
 * Explain a worker process that never produced a result.
 *
 * Extracted and exported because the mapping this replaces was backwards, in a
 * way that reading the code did not reveal. `execFile(nodeExec, [cliPath, ...])`
 * reports `ENOENT` when **the interpreter** cannot be found; a missing `cliPath`
 * reaches a real interpreter and comes back as a non-zero exit with "Cannot find
 * module" on stderr. Measured rather than assumed (2026-08-10, Node 22/Windows):
 *
 *   execFile("definitely-not-node-xyz", ["a.js"])   -> code "ENOENT"
 *   execFile(process.execPath, ["Z:\\nope\\cli.js"]) -> code 1
 *
 * The previous hint read `ENOENT` as "cli.js not found" and advised setting
 * `CONNECT_CODE_CLI_PATH` — the one variable that cannot help when it is the
 * interpreter that is absent. That is not a cosmetic wording problem: the
 * machine most likely to hit it is a clean install with no Node on PATH, and the
 * message sent that user to configure a path that was already correct.
 */
export function describeWorkerSpawnFailure(
  // `null` is in the union because `ExecFileException.code` is typed that way —
  // narrowing it here would only push the mismatch to the call site.
  error: { code?: string | number | null } | null | undefined,
  nodeExec: string,
  cliPath: string,
): string {
  if (!error) return "";
  if (error.code === "ENOENT") {
    // The OS could not start the interpreter at all, so nothing about cliPath
    // has been evaluated yet — naming it here would be a guess.
    return ` ("${nodeExec}" was not found on PATH; sub-agent workers need a Node runtime installed)`;
  }
  // A real interpreter ran. If the script it was pointed at is not there, that is
  // the actionable fact, and CONNECT_CODE_CLI_PATH genuinely is the override.
  if (!existsSync(cliPath)) {
    return ` (cli.js not found at "${cliPath}"; set CONNECT_CODE_CLI_PATH env var to override)`;
  }
  return "";
}

/**
 * Build the CLI arguments for a sub-agent worker process. A sub-agent is a non-interactive,
 * worktree-isolated implementer, so it must:
 *  - inherit the parent's permission mode (never stronger),
 *  - run in EDIT mode (NOT the default "plan", which escalates write/bash to "ask" → denied
 *    non-interactively; and NOT "multi-edit", which would re-trigger autoDelegate and block edits),
 *  - auto-approve permissions (--yes) since there is no human to answer prompts and its edits are
 *    contained in the worktree until the parent reviews the merge.
 */
export function subagentCliArgs(profile: ReturnType<typeof activeProfile>, task: ParallelAgentTask, permissionMode: string, attemptId?: string): string[] {
  const args = [
    "run",
    task.objective,
    "--cwd", task.worktreePath,
    // Plan 124 (F-08/RC-07): give each worker its OWN session file inside its worktree. The CLI keys
    // the run-admission lease on the session-store path, so without an explicit --session every worker
    // fell back to the shared default path and collided with the parent foreground drive or a sibling
    // worker ("Another CONNECT-Code run is already active for this session" → dependent tasks failed).
    // The path lives under the worktree's own .connect-code and is unique per task id (+ per attempt when
    // attemptId is passed — see workerSessionPath / R-09).
    "--session", workerSessionPath(task, attemptId),
    "--engine", profile.engine,
    "--server", profile.baseUrl,
    "--permission-mode", permissionMode,
    "--mode", "edit",
    "--yes",
    // Auto-answer ask_user_question with its default/first choice: a non-interactive worker has no
    // human to prompt, so without this an ask_user_question call stalls as awaiting_input and fails.
    "--auto-answer-default",
    // A delegated implementation task (analyze, write several files, verify) needs many more steps
    // than the default 8-iteration budget. Hitting max_iterations marks the worker failed and makes
    // the orchestrator re-launch endlessly, so give sub-agents a substantially larger budget.
    "--max-iterations", String(SUBAGENT_MAX_ITERATIONS),
    "--memory-log-disabled",
    // Plan 168 §11 · Plan 166 D-15: 작업자는 컨텍스트 저장소를 끈다 — `--cwd <worktree>` 기준 저장소면 워크트리마다 DB 가 생기고
    // 워크트리 정리 때 함께 사라진다. 작업자 결과는 부모가 자기 기록으로 남긴다.
    "--context-store-disabled",
  ];
  if (profile.model) args.push("--model", profile.model);
  return args;
}

/**
 * Plan 124 (F-08): per-worker session file path, resolved inside the worker's own worktree so its
 * run-admission lease never collides with the parent or a sibling worker. The worker runs with
 * `--cwd task.worktreePath`, so a worktree-relative path is unique per worker; the task id in the
 * filename keeps it unique even if two tasks ever shared a worktree base.
 */
export function workerSessionPath(task: ParallelAgentTask, attemptId?: string): string {
  const safeId = (task.id || "worker").replace(/[^A-Za-z0-9._-]/g, "_");
  // Plan 124 (R-09/V-11): include a per-ATTEMPT id when provided so a crashed worker's stale admission
  // lease (the CLI keys it on the session-store path) never collides with an immediate retry of the
  // SAME task — the retry gets a fresh session file instead of the crashed attempt's still-locked one.
  const safeAttempt = attemptId ? `-${attemptId.replace(/[^A-Za-z0-9._-]/g, "_")}` : "";
  return path.join(task.worktreePath ?? ".", ".connect-code", `worker-${safeId}${safeAttempt}.session.json`);
}

/**
 * Plan 116 — spawn the sub-agent CLI worker and race it against a liveness monitor instead of a bare
 * wall-clock timeout. Root cause this replaces: the promise used to resolve/reject ONLY inside the
 * execFile callback, which fires only when the child process actually exits; if `killProcessTree`
 * failed to terminate it (kill errors were silently swallowed), the callback never came and this
 * promise — and therefore the awaiting `multi_agent` tool call — waited forever (RC-2). Every exit
 * path now funnels through `settleOnce`/`beginAbandon` so the promise is GUARANTEED to settle within
 * `liveness.killGraceMs` of any deadline firing, whether or not the kill actually succeeded.
 */
/** 작업자 출력 — 답(`stdout`)과 전체 기록(`combined`)을 나눠 갖는다 (32회차 R32-1). */
interface CliWorkerOutput {
  combined: string;
  stdout: string;
}

function runCliWorker(
  cliPath: string,
  profile: ReturnType<typeof activeProfile>,
  task: ParallelAgentTask,
  permissionMode: string,
  env: Record<string, string>,
  liveness: WorkerLivenessOptions,
  signal?: AbortSignal,
  onProgress?: WorkerProgressCallback,
): Promise<CliWorkerOutput> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) { reject(new Error("agent task aborted")); return; }

    // Plan 124 (R-09/V-11): the per-spawn instance id (already used below to match heartbeats) also
    // keys this attempt's session/lease path, so a crash+immediate-retry of the same task never reuses
    // the crashed attempt's still-locked session file.
    const workerInstanceId = createId("wk");
    const args = subagentCliArgs(profile, task, permissionMode, workerInstanceId);
    const logDir = env.CONNECT_CODE_LOG_DIR;
    const spawnEnv: Record<string, string> = {
      ...env,
      CONNECT_CODE_WORKER_INSTANCE_ID: workerInstanceId,
      CONNECT_CODE_HEARTBEAT_INTERVAL_MS: String(liveness.heartbeatIntervalMs),
      CONNECT_CODE_PARENT_PID: String(process.pid),
    };

    const spawnedAt = Date.now();
    let settled = false;
    let pidRef: number | undefined;
    let killProcess: (() => void) | undefined;
    let probeTimer: ReturnType<typeof setInterval> | undefined;
    let wallTimer: ReturnType<typeof setTimeout> | undefined;
    let probeInFlight = false;
    let graceTimer: ReturnType<typeof setTimeout> | undefined;
    // Without a log dir override there is no heartbeat/activity channel at all (should not happen for
    // cliWorkerLifecycle, which always sets CONNECT_CODE_LOG_DIR; guards direct test/API callers) — treat
    // the worker as already "started" so only the wall-clock deadline below applies.
    let sawReadyAt: number | undefined = logDir ? undefined : spawnedAt;
    let lastHeartbeatAt: number | undefined;
    let lastActivityAt: number | undefined;
    let heartbeatStaleSince: number | undefined;
    // Plan 117 F-02: track the last OBSERVED heartbeat sequence/timestamp so a probe only refreshes
    // `lastHeartbeatAt` when the child actually advanced its heartbeat (sequence up, or payload
    // timestamp moved forward). A frozen heartbeat file — child event loop hung/crashed but process
    // still alive — used to keep reading fresh (instance-id match alone refreshed lastHeartbeatAt),
    // hiding worker_heartbeat_lost behind the much longer idle/wall timeout.
    let lastHeartbeatSeq: number | undefined;
    let lastHeartbeatPayloadTs: number | undefined;
    let livenessState: WorkerLivenessState = "starting";
    let abandonReason: WorkerFailureReason | undefined;
    let abandonMessage: string | undefined;

    const buildSnapshot = (failureReason?: WorkerFailureReason, detail?: string): WorkerLivenessSnapshot => ({
      taskId: task.id,
      livenessState,
      pid: pidRef,
      workerInstanceId,
      startedAt: sawReadyAt ? new Date(sawReadyAt).toISOString() : undefined,
      lastProbeAt: new Date().toISOString(),
      lastHeartbeatAt: lastHeartbeatAt ? new Date(lastHeartbeatAt).toISOString() : undefined,
      lastActivityAt: lastActivityAt ? new Date(lastActivityAt).toISOString() : undefined,
      elapsedMs: Date.now() - spawnedAt,
      failureReason,
      detail,
    });

    const emit = (failureReason?: WorkerFailureReason, detail?: string) => {
      onProgress?.(buildSnapshot(failureReason, detail));
    };

    /** Plan 116 F-10: redacted diagnostic snapshot (IDs/pid/reason/timestamps/elapsed only — never
     * prompt/stdout/API keys) for post-mortem when a worker is abandoned. Best-effort, never throws. */
    const writeDiagnostic = (reason: WorkerFailureReason, detail: string, killResult: string) => {
      if (!logDir) return;
      const payload = { ...buildSnapshot(reason, detail), killResult };
      void mkdir(logDir, { recursive: true })
        .then(() => writeFile(path.join(logDir, "liveness-final.json"), JSON.stringify(payload, null, 2), "utf8"))
        .catch(() => undefined);
    };

    const cleanup = () => {
      if (probeTimer) clearInterval(probeTimer);
      if (wallTimer) clearTimeout(wallTimer);
      if (graceTimer) clearTimeout(graceTimer);
      signal?.removeEventListener("abort", onAbort);
    };

    /** Guarantees the promise settles exactly once and every timer/listener is released, regardless of
     * which of callback/timeout/abort/heartbeat-loss/idle fires first or whether a later one fires too. */
    const settleResolve = (value: CliWorkerOutput) => {
      if (settled) return;
      settled = true;
      livenessState = "exited";
      cleanup();
      resolve(value);
    };
    const settleReject = (error: Error) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(error);
    };

    /** Any deadline (start/heartbeat/idle/wall) or external abort routes here: attempt to kill the
     * process tree, then force-settle after killGraceMs regardless of whether the kill actually
     * succeeded — this is what makes the await bounded even when `killProcessTree` silently fails. */
    const beginAbandon = (reason: WorkerFailureReason, message: string) => {
      if (settled || graceTimer) return; // already settled, or an abandon is already in flight.
      abandonReason = reason;
      abandonMessage = message;
      livenessState = "terminating";
      emit(reason, message);
      writeDiagnostic(reason, message, "kill attempted; awaiting exit confirmation");
      killProcess?.();
      graceTimer = setTimeout(() => {
        livenessState = "orphaned";
        const finalMessage = `${message}${pidRef ? ` (orphaned pid ${pidRef}; kill callback not observed within ${liveness.killGraceMs}ms grace)` : ""}`;
        emit(reason, finalMessage);
        writeDiagnostic(reason, finalMessage, "kill callback not observed within grace period — process may be orphaned; scheduled for background cleanup");
        settleReject(new WorkerLivenessError(reason, finalMessage));
      }, liveness.killGraceMs);
      (graceTimer as unknown as { unref?: () => void }).unref?.();
    };

    const onAbort = () => beginAbandon("worker_abandoned", "Sub-agent task aborted by caller.");
    signal?.addEventListener("abort", onAbort, { once: true });

    // Desktop supplies its verified standalone Node. Other hosts retain PATH
    // resolution; process.execPath may be Electron with RunAsNode disabled.
    const nodeExec = hostCliWorker?.nodePath ?? "node";
    const proc = execFile(
      nodeExec,
      [cliPath, ...args],
      // M-05: detached makes the worker its own process-group leader (POSIX) so cancellation can
      // terminate the whole tree — servers, test runners, shell pipelines it spawned — not just the
      // direct child, which otherwise leaks processes holding ports/locks and stalls later runs.
      // G-1: deliberately omit execFile's built-in `timeout` — it only SIGTERMs the direct child,
      // leaking the detached grandchildren on a deadline hit. Deadlines are enforced by the liveness
      // monitor below via killProcessTree, which terminates the whole process group.
      {
        cwd: task.worktreePath,
        maxBuffer: CLI_WORKER_MAX_BUFFER,
        shell: false,
        env: spawnEnv,
        // Node's execFile overload omits `detached` even though it forwards
        // the child-process option at runtime. Keep the intentional POSIX
        // process-group isolation and make the callback's buffer contract
        // explicit for modern @types/node.
        detached: process.platform !== "win32",
      } as Parameters<typeof execFile>[2],
      (error: ExecFileException | null, stdout: string | Buffer, stderr: string | Buffer) => {
        if (settled) return; // already force-settled (abandon grace expired) — ignore the late callback.
        if (abandonReason) {
          // The child actually exited (or errored) while an abandon was in flight — prefer the
          // meaningful deadline reason over the raw kill-induced process error.
          settleReject(new WorkerLivenessError(abandonReason, abandonMessage ?? "Sub-agent worker was abandoned."));
          return;
        }
        const combined = `${stdout.toString()}${stderr.toString()}`.trim();
        if (error) {
          const hint = describeWorkerSpawnFailure(error, nodeExec, cliPath);
          settleReject(new Error(`CLI worker failed: ${error.message}${hint}\n${combined.slice(0, 800)}`));
          return;
        }
        /*
         * 답과 진행 스트림을 **스트림으로** 가른다 (32회차 R32-1).
         *
         * `ttyRenderer` 는 모델의 글만 `process.stdout` 으로 쓰고(line 127), `[status]` ·
         * `[tool]` · `[done]` 같은 진행 줄은 전부 `stderr` 로 쓴다. 그래서 답은 정확히
         * stdout 이다.
         *
         * 처음에는 줄머리 태그로 걸러 봤는데 새지 않는 것이 아니었다 — `[status]` 메시지
         * 자체가 여러 줄이면 이어지는 줄에 태그가 없어 답에 섞였다(실측: 프롬프트 일부가
         * 답 뒤에 붙어 나왔다). 텍스트를 더 쥐어짜는 대신 애초에 나뉘어 오는 것을 쓴다.
         *
         * `combined` 은 그대로 남긴다 — `agent-output.txt` 와 실패 메시지가 그것을 쓴다.
         */
        settleResolve({ combined, stdout: stdout.toString() });
      },
    );
    // This invocation is non-interactive (--yes / --auto-answer-default).
    // Windows keeps the opened stdin pipe alive even after main() resolves.
    // Deliver EOF instead of leaving completed workers waiting on their parent.
    proc.stdin?.end();
    // Wire up kill after proc is assigned. The callback above fires later,
    // so this assignment is always visible before any abort handler runs.
    pidRef = (proc as unknown as { pid?: number } | undefined)?.pid;
    killProcess = () => killProcessTree(pidRef);
    // This deadline must not depend on the filesystem-backed heartbeat probe:
    // if a read itself wedges, the worker still gets abandoned on schedule.
    wallTimer = setTimeout(() => {
      beginAbandon("worker_wall_timeout", `CLI worker timed out after ${liveness.workerTimeoutMs}ms`);
    }, liveness.workerTimeoutMs);
    (wallTimer as unknown as { unref?: () => void }).unref?.();

    if (!logDir) {
      probeTimer = setInterval(() => {
        if (settled) return;
        if (Date.now() - spawnedAt > liveness.workerTimeoutMs) {
          beginAbandon("worker_wall_timeout", `CLI worker timed out after ${liveness.workerTimeoutMs}ms`);
        }
      }, Math.min(liveness.heartbeatIntervalMs, 30000));
      (probeTimer as unknown as { unref?: () => void }).unref?.();
      return;
    }

    probeTimer = setInterval(() => {
      if (settled || probeInFlight) return;
      probeInFlight = true;
      void (async () => {
        try {
      const now = Date.now();
      const heartbeat = await readWorkerHeartbeat(logDir).catch(() => undefined);
      if (heartbeat && heartbeat.workerInstanceId === workerInstanceId) {
        // Plan 117 F-02: only treat the heartbeat as "fresh" when it actually PROGRESSED. Compare the
        // payload's own sequence and timestamp against the last one we observed. A backward/future
        // timestamp (clock skew, corrupted write) is not counted as progress — it is treated like a
        // stalled heartbeat so a broken clock cannot mask a hung child.
        const payloadTs = Date.parse(heartbeat.timestamp);
        const seqAdvanced = lastHeartbeatSeq === undefined || heartbeat.sequence > lastHeartbeatSeq;
        const tsAdvanced = Number.isFinite(payloadTs) && (lastHeartbeatPayloadTs === undefined || payloadTs > lastHeartbeatPayloadTs);
        const firstObservation = lastHeartbeatAt === undefined;
        if (seqAdvanced || tsAdvanced || firstObservation) {
          lastHeartbeatAt = now;
          heartbeatStaleSince = undefined;
          if (!sawReadyAt) sawReadyAt = now;
          if (livenessState === "starting" || livenessState === "suspected-hung") livenessState = "running";
        }
        if (heartbeat.sequence !== undefined && (lastHeartbeatSeq === undefined || heartbeat.sequence > lastHeartbeatSeq)) lastHeartbeatSeq = heartbeat.sequence;
        if (Number.isFinite(payloadTs) && (lastHeartbeatPayloadTs === undefined || payloadTs > lastHeartbeatPayloadTs)) lastHeartbeatPayloadTs = payloadTs;
      }
      const activityMs = await latestActivityMtime(logDir, task.worktreePath).catch(() => undefined);
      if (activityMs !== undefined && (!lastActivityAt || activityMs > lastActivityAt)) lastActivityAt = activityMs;
      if (settled) return; // may have settled (e.g. abort) while the reads above were in flight.

      if (!sawReadyAt && now - spawnedAt > liveness.workerStartTimeoutMs) {
        beginAbandon("worker_never_started", `Sub-agent worker never signaled ready within ${liveness.workerStartTimeoutMs}ms of spawn.`);
        return;
      }
      if (sawReadyAt && lastHeartbeatAt !== undefined && now - lastHeartbeatAt > liveness.heartbeatTimeoutMs) {
        if (heartbeatStaleSince === undefined) {
          // First detection — wait one more probe cycle to confirm before abandoning (avoids a false
          // positive from a single missed tick / transient fs race).
          heartbeatStaleSince = now;
          livenessState = "suspected-hung";
        } else if (now - heartbeatStaleSince >= liveness.heartbeatIntervalMs) {
          beginAbandon("worker_heartbeat_lost", `Sub-agent worker heartbeat stopped updating ${Math.round((now - lastHeartbeatAt) / 1000)}s ago.`);
          return;
        }
      }
      if (sawReadyAt && liveness.workerIdleTimeoutMs > 0) {
        // A worker that never produces EVEN ONE activity signal has no lastActivityAt to measure
        // "idle since" from — without this fallback, idleForMs would never be computable and such a
        // worker (heartbeating, but never doing anything observable) would only ever be caught by the
        // much longer wall-clock deadline, defeating the purpose of a separate idle timeout. Measure
        // from sawReadyAt in that case instead.
        const idleSince = lastActivityAt ?? sawReadyAt;
        const idleForMs = now - idleSince;
        if (idleForMs > liveness.workerIdleTimeoutMs) {
          const activityPhrase = lastActivityAt ? `for ${Math.round(idleForMs / 1000)}s` : `since starting ${Math.round(idleForMs / 1000)}s ago`;
          beginAbandon("worker_idle_hung", `Sub-agent worker has shown no tool/report/worktree activity ${activityPhrase} (idle timeout ${Math.round(liveness.workerIdleTimeoutMs / 1000)}s).`);
          return;
        }
        // Surface an early "alive but idle" signal at the halfway point so live progress reflects the
        // trend before the hard cutoff, and revert once activity resumes.
        if (idleForMs > liveness.workerIdleTimeoutMs / 2) {
          if (livenessState === "running") livenessState = "alive-idle";
        } else if (livenessState === "alive-idle") {
          livenessState = "running";
        }
      }
      if (now - spawnedAt > liveness.workerTimeoutMs) {
        beginAbandon("worker_wall_timeout", `CLI worker timed out after ${liveness.workerTimeoutMs}ms`);
        return;
      }
      emit();
        } finally {
          probeInFlight = false;
        }
      })().catch((error) => {
        // Do not leave a rejected async interval callback unobserved.  The
        // worker is no longer trustworthy if its liveness probe itself fails.
        beginAbandon("worker_heartbeat_lost", `Sub-agent liveness probe failed: ${error instanceof Error ? error.message : String(error)}`);
      });
    }, liveness.heartbeatIntervalMs);
    (probeTimer as unknown as { unref?: () => void }).unref?.();
  });
}

/** Exported for testing only — exposes runCliWorker (the liveness monitor at the heart of Plan 116)
 * without making it part of the public API. See test/worker-liveness.test.ts. */
export const runCliWorkerForTest = runCliWorker;

/** Exported for testing only — Plan 124 (R-09/V-11): lets a test assert the worktree commit excludes
 * CONNECT's own .connect-code/ runtime artifacts from the agent branch. */
export const commitWorktreeChangesForTest = commitWorktreeChanges;

import * as path from "node:path";
import { AgentCatalog } from "../../agents/AgentCatalog.js";
import type { AgentCategory } from "../../agents/types.js";
import { getBackgroundTaskQueue } from "../../runtime/BackgroundTaskQueue.js";
import { enqueueBackgroundAgentWork } from "../../runtime/BackgroundWorker.js";
import { ParallelAgentTaskStore } from "../../runtime/ParallelAgentCoordinator.js";
import { SubagentRunner, cliWorkerLifecycle, worktreeBackedLifecycle } from "../../runtime/SubagentRunner.js";
import { WorkerTaskStore, type WorkerTaskRecord } from "../../runtime/WorkerTaskStore.js";
import { workspaceStatePaths } from "../../runtime/WorkspaceDataPaths.js";
import { checkWorktreeSourcePreflight } from "../../runtime/WorktreeManager.js";
import type { ToolImplementation, ToolSpec } from "../specs.js";

const DELEGATE_TASK_SPEC: ToolSpec = {
  name: "delegate_task",
  description: "Delegate a task to a specialized agent from the catalog. Use category to auto-select the best agent, or specify agentId directly.",
  inputSchema: {
    type: "object",
    required: ["title", "prompt"],
    properties: {
      title: { type: "string", description: "Short title for the task." },
      prompt: { type: "string", description: "Full task description and context." },
      category: { type: "string", description: "Agent category: orchestrator, readonly-advisor, research, search, media, planner, reviewer, executor." },
      agent_id: { type: "string", description: "Specific agent ID (overrides category). One of: sisyphus, oracle, librarian, explore, multimodal-looker, prometheus, metis, momus, atlas." },
      background: { type: "boolean", description: "Run the task in the background and return its taskId immediately. The worker executes via SubagentRunner inside a queue bounded by settings.backgroundTasks.defaultConcurrency; inspect progress via background_output and stop via background_cancel." },
      write_scope: { type: "array", items: { type: "string" }, description: "Workspace-relative write scopes for non-readonly delegated tasks." },
      depends_on: { type: "array", items: { type: "string" }, description: "Task IDs that must complete before this task runs (multi-edit orchestration)." },
      acceptance: { type: "array", items: { type: "string" }, description: "Acceptance criteria commands or descriptions for the task." },
      verify_command: { type: "string", description: "Shell command to verify task output after completion." },
    },
  },
  permission: "write-light",
  hostSupport: { vsix: true, cli: true },
};

export function createDelegateTaskTool(catalog?: AgentCatalog): ToolImplementation {
  return {
    spec: DELEGATE_TASK_SPEC,
    async execute(input, context) {
      const args = (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
      const title = typeof args.title === "string" ? args.title : "";
      const prompt = typeof args.prompt === "string" ? args.prompt : "";
      const agentId = typeof args.agent_id === "string" ? args.agent_id : typeof args.agentId === "string" ? args.agentId : undefined;
      const category = typeof args.category === "string" ? args.category as AgentCategory : undefined;
      const background = args.background === true;
      const settings = context.settings;
      if (!catalog) catalog = new AgentCatalog();

      if (!title.trim()) return { ok: false, content: { error: "title is required" } };
      if (!prompt.trim()) return { ok: false, content: { error: "prompt is required" } };
      if (settings && !settings.agents.catalog.enabled) return { ok: false, content: { reason: "agent_catalog_disabled" } };
      if (settings && agentId && settings.agents.catalog.disabledAgentIds.includes(agentId)) {
        return { ok: false, content: { reason: "agent_disabled", agentId } };
      }

      const descriptor = agentId
        ? catalog.getById(agentId, settings)
        : category
          ? catalog.getByCategory(category, settings).find((agent) => agent.delegatable)
          : undefined;

      if (!descriptor) {
        const available = catalog.getAll(settings).filter((a) => a.delegatable).map((a) => `${a.id} (${a.category})`).join(", ");
        return {
          ok: false,
          content: {
            reason: agentId ? "agent_not_found" : "agent_not_found_for_category",
            error: agentId ? `Agent '${agentId}' not found or is disabled.` : `No delegatable agent for category '${category}'.`,
            availableAgents: available,
          },
        };
      }

      if (!descriptor.delegatable) {
        return { ok: false, content: { error: `Agent '${descriptor.id}' is not delegatable.` } };
      }

      // Plan 65 (RA-3): mirror multi_agent's preflight. Delegated agents run in git worktrees branched
      // from HEAD; if the workspace has no committed source (HEAD tracks 0 files while untracked source
      // exists), the worktree is empty and the sub-agent flails until it idle-times-out (the exact
      // "bootstrap git" loop in the autopilot logs). Block with an actionable message instead of
      // spawning a doomed worker. ok:true + blocked so the model reports rather than retrying.
      const preflight = await checkWorktreeSourcePreflight(context.workspaceRoot).catch(() => ({ ok: true as const }));
      if (!preflight.ok) {
        return { ok: true, content: { blocked: true, reason: preflight.reason, untrackedSample: preflight.untrackedSample, message: preflight.message } };
      }

      const dependsOn = stringListFromAny(args, ["depends_on", "dependsOn"], []);
      // Plan 118 F-09: validate depends_on BEFORE creating/enqueuing anything. An id matching no
      // existing agent task (this session) or worker task is a dangling dependency — the dependent
      // would wait on work that never runs. Reject with an actionable error instead of storing it blindly.
      if (dependsOn.length > 0) {
        const agentsForDeps = await new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents).list().catch(() => []);
        const workersForDeps = await new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks).list().catch(() => []);
        const depSessionId = context.sessionId ?? "default";
        const knownIds = new Set<string>([
          ...agentsForDeps.filter((a) => a.parentSessionId === depSessionId).map((a) => a.id),
          ...workersForDeps.map((w) => w.id),
        ]);
        const missing = dependsOn.filter((d) => !knownIds.has(d));
        if (missing.length > 0) {
          return { ok: false, content: { reason: "dangling_dependency", error: `depends_on references unknown task id(s): ${missing.join(", ")}. Delegate those tasks first, or reference the taskId/agentTaskId they returned.`, missing } };
        }
      }
      const acceptance = stringListFromAny(args, ["acceptance"], []);
      const verifyCommand = stringFromAny(args, ["verify_command", "verifyCommand"]);
      const objective = buildDelegateObjective(descriptor.displayName, descriptor.systemPromptHint, prompt, {
        dependsOn,
        acceptance,
        verifyCommand,
      });
      const writeScope = descriptor.readonly ? [] : stringListFromAny(args, ["write_scope", "writeScope"], ["src"]);
      const effectiveSettings = settings && descriptor.readonly
        ? { ...settings, permissions: { ...settings.permissions, defaultMode: "readOnly" as const } }
        : settings;
      const allowNonGit = settings?.parallelAgents.allowNonGit ?? false;
      const lifecycle = effectiveSettings && context.secrets
        ? cliWorkerLifecycle(context.workspaceRoot, effectiveSettings, { secrets: context.secrets, cliPath: context.cliPath, allowNonGit })
        : worktreeBackedLifecycle(context.workspaceRoot, undefined, { allowNonGit });

      if (background) {
        // Persist a ParallelAgentTask first so its id can be stored on the WorkerTaskRecord —
        // that link is what `rehydrateBackgroundTasks` uses to revive in-flight workers after
        // a host restart. The worker function itself is delegated to the shared helper so the
        // initial-enqueue and rehydrate paths share one source of truth.
        const agentStore = new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents);
        const bgBranch = uniqueSlug(`${descriptor.id}-${title}`);
        const agentTask = await agentStore.add({
          title,
          objective,
          writeScope,
          branchName: `connect-agent/${bgBranch}`,
          worktreePath: path.join(workspaceStatePaths(context.workspaceRoot).worktrees, bgBranch),
          parentSessionId: context.sessionId ?? "default",
          dependsOn: dependsOn.length > 0 ? dependsOn : undefined,
        });
        const workerStore = new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks);
        let workerTask: WorkerTaskRecord;
        try {
          workerTask = await workerStore.create(title, objective, {
            status: "running",
            agentId: descriptor.id,
            agentTaskId: agentTask.id,
            staleTimeoutMs: settings?.backgroundTasks.staleTimeoutMs ?? 1800000,
            initialOutput: `Delegated to ${descriptor.id}. Inspect status via background_output with the returned taskId (background_output also accepts the agentTaskId).`,
          });
        } catch (error) {
          // Plan 118 F-09: the agent record was already written; a failed worker create would orphan it.
          // Compensate by marking the agent task failed so no dangling agent record survives.
          await agentStore.update(agentTask.id, { status: "failed" }).catch(() => undefined);
          return { ok: false, content: { agentTaskId: agentTask.id, status: "failed", error: `Failed to create background worker: ${error instanceof Error ? error.message : String(error)}` } };
        }
        // Plan 118 F-09: write the reverse link (agent → worker) so rehydrate can reverse-repair a
        // broken forward link and background_output/cancel can navigate either direction.
        await agentStore.update(agentTask.id, { workerTaskId: workerTask.id }).catch(() => undefined);
        if (!settings) {
          // No settings means we cannot build a lifecycle (cliWorker needs activeProfile + secrets
          // for env wiring, worktreeBacked needs allowNonGit). Mark failure rather than enqueue
          // unrecoverable work.
          await workerStore.update(workerTask.id, (record) => {
            record.status = "failed";
            record.completedAt = new Date().toISOString();
            record.error = "Cannot delegate to background: tool context lacks settings.";
          }).catch(() => undefined);
          await agentStore.update(agentTask.id, { status: "failed" }).catch(() => undefined);
          return { ok: false, content: { taskId: workerTask.id, agentTaskId: agentTask.id, status: "failed", error: "missing_settings" } };
        }
        // Plan 118 F-09: hold enqueue until dependencies complete. Any depends_on id not yet in a
        // successful terminal state parks the task with `blockedOnDeps` (not enqueued) — the dependency
        // scheduler (`releaseReadyBackgroundDependents`, run after every worker settles and at rehydrate)
        // enqueues it once every prerequisite completes, or fails it if one becomes unsatisfiable.
        let unmetDeps: string[] = [];
        if (dependsOn.length > 0) {
          const curAgents = await agentStore.list().catch(() => []);
          const curWorkers = await workerStore.list().catch(() => []);
          unmetDeps = dependsOn.filter((depId) => {
            const a = curAgents.find((t) => t.id === depId);
            if (a) return a.status !== "completed";
            const w = curWorkers.find((t) => t.id === depId);
            if (w) return w.status !== "completed";
            return true; // referenced id vanished — treat as unmet (scheduler will surface it)
          });
        }
        if (unmetDeps.length > 0) {
          await agentStore.update(agentTask.id, { blockedOnDeps: unmetDeps }).catch(() => undefined);
          await workerStore.update(workerTask.id, (record) => {
            record.status = "pending";
            record.outputs.push({ timestamp: new Date().toISOString(), text: `Waiting on dependencies: ${unmetDeps.join(", ")}. Starts automatically once they complete.` });
          }).catch(() => undefined);
          return {
            ok: true,
            content: {
              taskId: workerTask.id,
              agentTaskId: agentTask.id,
              status: "pending",
              blockedOn: unmetDeps,
              agentId: descriptor.id,
              note: "Queued behind its dependencies; the scheduler starts it automatically when they complete.",
            },
          };
        }
        enqueueBackgroundAgentWork(
          context.workspaceRoot,
          settings,
          workerTask,
          agentTask,
          { id: descriptor.id, readonly: descriptor.readonly },
          { secrets: context.secrets, cliPath: context.cliPath },
        );
        const capacity = Math.max(1, settings.backgroundTasks.defaultConcurrency);
        const queue = getBackgroundTaskQueue(context.workspaceRoot, capacity);
        return {
          ok: true,
          content: {
            taskId: workerTask.id,
            agentTaskId: agentTask.id,
            status: workerTask.status,
            agentId: descriptor.id,
            staleAt: workerTask.staleAt,
            queue: { capacity, inFlight: queue.inFlight, pending: queue.pending },
          },
        };
      }

      const store = new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents);
      const branch = uniqueSlug(`${descriptor.id}-${title}`);
      const task = await store.add({
        title,
        objective,
        writeScope,
        branchName: `connect-agent/${branch}`,
        worktreePath: path.join(workspaceStatePaths(context.workspaceRoot).worktrees, branch),
        parentSessionId: context.sessionId ?? "default",
        dependsOn: dependsOn.length > 0 ? dependsOn : undefined,
      });
      const outcome = await new SubagentRunner({ lifecycle }).run(task, context.abortSignal);
      await store.update(task.id, { status: outcome.task.status, worktreePath: outcome.task.worktreePath }).catch(() => undefined);
      return {
        ok: outcome.task.status !== "failed" && outcome.task.status !== "cancelled",
        content: {
          agent: { id: descriptor.id, displayName: descriptor.displayName, category: descriptor.category, readonly: descriptor.readonly, preferredModel: descriptor.preferredModel },
          taskId: outcome.task.id,
          status: outcome.task.status,
          worktreePath: outcome.task.worktreePath,
          message: outcome.message,
          /*
           * 맡긴 일의 **답** (32회차 R32-1).
           *
           * 종전에는 이 자리가 없어 조언·조사·검토 역할에 위임하면 `status:"completed"`
           * 만 돌아왔다. 작업자는 답을 냈고 worktree 안 파일에 있었는데, 사용자도 모델도
           * 볼 수 없었다. 쓰기 역할은 `apply_agent_merge` 로 파일이 돌아오므로 성립했지만
           * 글이 산출물인 역할은 맡겨도 빈손이었다.
           *
           * 답이 없는 라이프사이클(worktree 준비만)에서는 `undefined` 라 실리지 않는다.
           */
          output: outcome.output,
          error: outcome.error,
        },
      };
    },
  };
}

function buildDelegateObjective(
  displayName: string,
  systemPromptHint: string,
  prompt: string,
  metadata: { dependsOn: string[]; acceptance: string[]; verifyCommand?: string },
): string {
  const lines = [`Agent persona: ${displayName}`, systemPromptHint, "", "Task:", prompt];
  const extra: string[] = [];
  if (metadata.dependsOn.length > 0) extra.push(`Depends on: ${metadata.dependsOn.join(", ")}`);
  if (metadata.acceptance.length > 0) extra.push(`Acceptance:\n${metadata.acceptance.map((item) => `- ${item}`).join("\n")}`);
  if (metadata.verifyCommand) extra.push(`Verify command: ${metadata.verifyCommand}`);
  return extra.length > 0 ? [...lines, "", "Delegation metadata:", ...extra].join("\n") : lines.join("\n");
}

function stringFromAny(record: Record<string, unknown>, keys: string[]): string | undefined {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.trim().length > 0) return value.trim();
  }
  return undefined;
}

function stringListFromAny(record: Record<string, unknown>, keys: string[], fallback: string[]): string[] {
  for (const key of keys) {
    const value = record[key];
    const list = Array.isArray(value) ? value.filter((item): item is string => typeof item === "string" && item.trim().length > 0).map((item) => item.trim()) : [];
    if (list.length > 0) return list;
  }
  return fallback;
}

function safeBranch(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9._-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 48) || "task";
}

/** Per-task unique branch/worktree slug. safeBranch alone collides for non-ASCII titles and for
 * repeated delegations to the same agent (both strip to the same value), making git worktree add
 * fail; the random suffix guarantees a distinct path/branch per delegated task. */
function uniqueSlug(value: string): string {
  return `${safeBranch(value)}-${Math.random().toString(36).slice(2, 8)}`;
}

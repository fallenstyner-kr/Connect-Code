import type { ConnectSettings } from "../../../config/schema.js";
import { backgroundCancellationRegistry } from "../../runtime/BackgroundCancellationRegistry.js";
import { ParallelAgentTaskStore } from "../../runtime/ParallelAgentCoordinator.js";
import { WorkerTaskStore } from "../../runtime/WorkerTaskStore.js";
import { workspaceStatePaths } from "../../runtime/WorkspaceDataPaths.js";
import type { ToolImplementation, ToolSpec } from "../specs.js";

const BACKGROUND_OUTPUT_SPEC: ToolSpec = {
  name: "background_output",
  description: "Get the current status and output of a background worker task by its task ID.",
  inputSchema: {
    type: "object",
    required: ["task_id"],
    properties: { task_id: { type: "string", description: "The worker task ID returned by worker_task or delegate_task." } },
  },
  permission: "read",
  hostSupport: { vsix: true, cli: true },
};

const BACKGROUND_CANCEL_SPEC: ToolSpec = {
  name: "background_cancel",
  description: "Cancel a running background worker task.",
  inputSchema: {
    type: "object",
    required: ["task_id"],
    properties: { task_id: { type: "string" } },
  },
  permission: "write-light",
  hostSupport: { vsix: true, cli: true },
};

function getArgs(input: unknown): Record<string, unknown> {
  return (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
}

export function createBackgroundDelegationTools(settings?: ConnectSettings): ToolImplementation[] {
  return [
    {
      spec: BACKGROUND_OUTPUT_SPEC,
      async execute(input, context) {
        const args = getArgs(input);
        const taskId = typeof args.task_id === "string" ? args.task_id : typeof args.taskId === "string" ? args.taskId : "";
        const store = new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks);
        await store.evictStale();
        // Accept either the worker task id (canonical) or the linked agent task id —
        // delegate_task's response advertises both, and the old initialOutput message
        // suggested the wrong one before v31. findByEitherId keeps both lookups working.
        const task = await store.findByEitherId(taskId);
        if (!task) return { ok: false, content: { reason: "task_not_found", taskId } };
        const outputText = task.outputs.map((o) => o.text).join("\n");
        const base = {
          taskId: task.id,
          title: task.title,
          status: task.status,
          createdAt: task.createdAt,
          updatedAt: task.updatedAt,
          staleAt: task.staleAt ?? null,
          agentId: task.agentId ?? null,
        };
        if (task.status === "completed") return { ok: true, content: { ...base, result: task.result ?? outputText, completedAt: task.completedAt ?? task.updatedAt } };
        // Plan 117 F-09: "staged" is terminal but is NOT completed work — the worktree was prepared
        // but no LLM worker ran (no settings/secrets). Report it distinctly so the caller does not
        // treat it as a finished task.
        if (task.status === "staged") return { ok: true, content: { ...base, result: task.result ?? null, note: "Only a worktree was staged — no AI worker ran (missing settings/secrets), so there is no completed work for this task.", completedAt: task.completedAt ?? task.updatedAt } };
        if (task.status === "failed") return { ok: true, content: { ...base, error: task.error ?? outputText } };
        if (task.status === "cancelled" || task.status === "stopped") return { ok: true, content: base };
        return {
          ok: true,
          content: {
            ...base,
            startedAt: task.createdAt,
            output: outputText || null,
          },
        };
      },
    },
    {
      spec: BACKGROUND_CANCEL_SPEC,
      async execute(input, context) {
        const args = getArgs(input);
        const taskId = typeof args.task_id === "string" ? args.task_id : typeof args.taskId === "string" ? args.taskId : "";
        const store = new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks);
        await store.evictStale();
        // Accept worker id or agent id; the registry was registered under both at enqueue.
        const existing = await store.findByEitherId(taskId);
        if (!existing) return { ok: false, content: { reason: "task_not_found", taskId } };
        if (existing.status === "completed" || existing.status === "staged") return { ok: false, content: { reason: "already_completed", taskId, status: existing.status } };
        if (existing.status === "failed") return { ok: false, content: { reason: "already_completed", taskId, status: "failed" } };
        // Mark the worker record cancelled AND abort any in-flight SubagentRunner via the
        // shared registry so the worker function honours the cancel instead of overwriting
        // the persisted status when it finishes. Also mirror the cancellation onto the
        // linked ParallelAgentTask record so /agents status reflects the user intent.
        const aborted = backgroundCancellationRegistry.cancel(taskId, "background_cancel");
        const task = await store.cancel(existing.id);
        if (existing.agentTaskId) {
          const agentStore = new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents);
          await agentStore.update(existing.agentTaskId, { status: "cancelled" }).catch(() => undefined);
        }
        return {
          ok: true,
          content: {
            taskId: task?.id ?? existing.id,
            status: task?.status ?? "cancelled",
            staleTimeoutMs: settings?.backgroundTasks.staleTimeoutMs,
            aborted,
            message: aborted ? "Task cancelled and in-flight worker aborted." : "Task cancelled (worker was not in flight).",
          },
        };
      },
    },
  ];
}

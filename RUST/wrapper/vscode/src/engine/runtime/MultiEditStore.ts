import { mkdir, readFile, rename } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { createId, isPermissionError, pruneTimestampedBackups, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import type { AgentCategory } from "../agents/types.js";
import type { OrchestrationMode } from "../../config/schema.js";

/**
 * Normalize a user/tool-supplied orchestration value to a known mode, or undefined when
 * unrecognized. Accepts friendly aliases ("focused"/"집중형" → "supervised", "완전병렬" →
 * "parallel") so the slash command and multi_agent tool param can be forgiving.
 */
export function normalizeOrchestrationMode(value: unknown): OrchestrationMode | undefined {
  if (typeof value !== "string") return undefined;
  const v = value.trim().toLowerCase().replace(/[\s_-]/g, "");
  if (v === "supervised" || v === "focused" || v === "focus" || v === "집중" || v === "집중형" || v === "집중형태") return "supervised";
  if (v === "parallel" || v === "fullparallel" || v === "fullyparallel" || v === "완전병렬" || v === "병렬" || v === "완전병렬형태") return "parallel";
  return undefined;
}

export type MultiEditStatus = "planning" | "running" | "merging" | "verifying" | "paused" | "completed" | "failed";
export type MultiEditTaskStatus =
  | "pending"
  | "assigned"
  | "running"
  | "reported"
  | "changes-requested"
  | "accepted"
  | "completed"
  /** Plan 116 F-6/RC-6: the sub-agent lifecycle only staged a worktree (OBJECTIVE.md) — no AI worker
   * actually ran (no settings/secrets available). Distinct from "completed" so the plan/UI never
   * implies real work happened when it did not. Not a merge candidate (buildMergePlan excludes it). */
  | "staged"
  | "failed"
  | "cancelled";

/** Structured report a sub-agent writes to its worktree on completion and the main agent reviews. */
export interface SubAgentReport {
  taskId?: string;
  status: "completed" | "incomplete" | "failed";
  summary: string;
  filesChanged: string[];
  acceptanceResults: Array<{ criterion: string; passed: boolean; detail?: string }>;
  selfCheck?: string;
  stopReason?: string;
  diagnostics?: string;
}

export interface MultiEditTask {
  id: string;
  title: string;
  objective: string;
  agentId?: string;
  category: AgentCategory | string;
  writeScope: string[];
  dependsOn: string[];
  status: MultiEditTaskStatus;
  acceptance?: string[];
  consecutiveFailures: number;
  /** Supervised-orchestration fields. */
  worktreePath?: string;
  reviewRounds?: number;
  maxReviewRounds?: number;
  reviewNotes?: string[];
  lastReport?: SubAgentReport;
}

export interface MultiEditEvent {
  timestamp: string;
  message: string;
}

export interface MergePlanEntry {
  taskId: string;
  ready: boolean;
  conflictsWith?: string[];
  conflictPaths?: string[];
}

export interface MultiEditPlan {
  id: string;
  sessionId: string;
  objective: string;
  status: MultiEditStatus;
  tasks: MultiEditTask[];
  mergePlan?: MergePlanEntry[];
  verifierCommand?: string;
  /** Orchestration form for this plan's sub-agent launches. Set at creation from the multiEdit
   * setting and overridable at runtime via `/multi-edit mode`. Undefined on legacy plans → callers
   * fall back to the setting. */
  orchestrationMode?: OrchestrationMode;
  /** How many times sub-agents have been launched against THIS plan. Increments on every
   * recordLaunch — including when a paused plan is reused — so the multi_agent loop guard can catch
   * re-launch loops that reuse the same plan (where the distinct-plan count would stay at 1). */
  launchCount?: number;
  /** Plan 107 (F-3): set right before /multi-edit start returns its orchestration prompt (kind:"run"),
   * consumed by the host after that turn completes to check whether it actually launched any tasks
   * (multi_agent/delegate_task succeeded) or only narrated. Scoped to THIS plan so it never fires
   * against an empty plan created solely as a `/multi-edit mode` preference carrier (which never sets
   * this flag) or against unrelated later turns (cleared on the first check regardless of outcome). */
  pendingStartCheck?: boolean;
  /** True once the no-op forced-tool retry (Plan 107 F-3) has been used for this plan's start turn —
   * caps the retry at one attempt so a persistently narration-only model still terminates (failed). */
  noOpRetryUsed?: boolean;
  events: MultiEditEvent[];
  createdAt: string;
  updatedAt: string;
}

/**
 * 경로를 받지 못한 store 의 기본 — 프로세스 cwd 작업공간의 중앙 `multi-edit.json` (1.8.0 S3a). 예전에는 `<cwd>/.connect-code/` 에
 * 바로 썼다. `prepareWorkspaceData` 가 아직 불리지 않았으면 기본 이름 `<slug>-<key>` 폴더다.
 */
function defaultMultiEditPath(): string {
  return workspaceStatePaths(process.cwd()).multiEdit;
}

export class MultiEditStore {
  constructor(private filePath = defaultMultiEditPath()) {}

  async list(): Promise<MultiEditPlan[]> {
    if (!existsSync(this.filePath)) return [];
    const raw = await readFile(this.filePath, "utf8");
    try {
      return JSON.parse(raw) as MultiEditPlan[];
    } catch (error) {
      // Plan 118 F-08: fail loud on corruption, mirroring PlanStore/GoalStore/WorkflowStore. Returning
      // [] silently masked state corruption as "No active multi-edit orchestration" / "Task not found",
      // and — worse — the next save() then overwrote the still-recoverable file with only the new plan.
      throw new Error(`Failed to parse multi-edit store at ${this.filePath}: ${(error as Error).message}`);
    }
  }

  /**
   * Plan 118 F-08: read the plan array for a WRITE. list() now throws on a corrupt file so READS fail
   * loud instead of masking corruption. A write must still make progress, but must NOT silently
   * overwrite recoverable state — so back the corrupt file up with a timestamp first, then start
   * fresh. The backup preserves the original for manual recovery.
   */
  private async listForWrite(): Promise<MultiEditPlan[]> {
    try {
      return await this.list();
    } catch {
      await rename(this.filePath, `${this.filePath}.corrupted.${Date.now()}`).catch(() => undefined);
      await pruneTimestampedBackups(this.filePath);
      return [];
    }
  }

  async active(sessionId: string): Promise<MultiEditPlan | undefined> {
    const plans = await this.list();
    return plans.find((p) => p.sessionId === sessionId && p.status !== "completed" && p.status !== "failed");
  }

  /**
   * Plan 118 F-07: look a plan up by id INCLUDING failed/completed ones (active() excludes those). Lets
   * `/multi-edit status|tasks|resume|retry|clear` reach a failed plan so it can be inspected/recovered
   * instead of being permanently unreachable. Session-scoped: never returns another session's plan.
   */
  async getById(sessionId: string, id: string): Promise<MultiEditPlan | undefined> {
    return (await this.list()).find((p) => p.id === id && p.sessionId === sessionId);
  }

  /**
   * Plan 107 (F-4): startup-only zombie reconciliation, mirroring WorkflowStore.reconcileStaleActive.
   * A plan left in an in-flight status ("planning" — awaiting the model's first multi_agent/
   * delegate_task call; "running"/"merging"/"verifying" — mid-orchestration) when a fresh process
   * loads it was orphaned by a process that died mid-drive; there is no live orchestration loop
   * behind it. Demote to "paused" (/multi-edit resume already handles paused plans) so status stops
   * reading as an active pipeline with nothing running behind it. Must run at startup ONLY.
   */
  async reconcileStaleInFlight(): Promise<string[]> {
    const plans = await this.list();
    const reconciled: string[] = [];
    for (const plan of plans) {
      if (plan.status !== "planning" && plan.status !== "running" && plan.status !== "merging" && plan.status !== "verifying") continue;
      plan.status = "paused";
      plan.events.push({ timestamp: new Date().toISOString(), message: "Multi-edit paused: no live process was driving it at startup (stale reconciliation). Resume with /multi-edit resume." });
      await this.save(plan);
      reconciled.push(plan.id);
    }
    return reconciled;
  }

  async create(sessionId: string, objective: string, verifierCommand?: string, orchestrationMode?: OrchestrationMode): Promise<MultiEditPlan> {
    return withFileLock(`${this.filePath}.lock`, async () => {
      const plans = await this.listForWrite();
      const plan: MultiEditPlan = {
        id: createId("medit"),
        sessionId,
        objective,
        status: "planning",
        tasks: [],
        verifierCommand,
        orchestrationMode,
        events: [{ timestamp: new Date().toISOString(), message: "Multi-edit plan created." }],
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      };
      plans.push(plan);
      await this.saveAll(plans);
      return plan;
    });
  }

  async save(plan: MultiEditPlan): Promise<void> {
    return withFileLock(`${this.filePath}.lock`, async () => {
      const plans = await this.listForWrite();
      const idx = plans.findIndex((p) => p.id === plan.id);
      plan.updatedAt = new Date().toISOString();
      if (idx >= 0) plans[idx] = plan;
      else plans.push(plan);
      await this.saveAll(plans);
    });
  }

  private async saveAll(plans: MultiEditPlan[]): Promise<void> {
    try {
      await mkdir(path.dirname(this.filePath), { recursive: true });
      await writeJsonAtomic(this.filePath, plans);
    } catch (error) {
      if (!isPermissionError(error)) throw error;
      this.filePath = volatileFallbackOrThrow(this.filePath, error, "multi-edit.json");
      await mkdir(path.dirname(this.filePath), { recursive: true });
      await writeJsonAtomic(this.filePath, plans);
    }
  }
}

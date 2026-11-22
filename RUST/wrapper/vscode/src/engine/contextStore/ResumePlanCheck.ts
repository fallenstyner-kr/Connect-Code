/** Compare journal tasks to the live PlanStore without promoting unverified completion.
 * Log contract: only check codes/counts/digest leave this reader; no titles, paths or raw errors.
 * Failure is advisory 'unavailable', never empty success and never a write to plans or the journal.
 *
 * 1.8.0 S5: plans.json lives in the central data folder, which the workspace guard (`resolveInsideWorkspace`) refuses by
 * design. So the store path is read directly — it comes from the resolver (`workspaceStatePaths`), not from any input — with
 * `readBoundedRegularFile` (lstat: a regular file, not a link; size cap). 1.8.0 S3a: the PlanStore now lives there, so the
 * legacy `<ws>/.connect-code/plans.json` fallback is gone — a plans.json committed to the repository must not steer this check.
 */
import { createHash } from "node:crypto";
import { lstat } from "node:fs/promises";
import { readBoundedRegularFile } from "../runtime/ContextWindowRegistry.js";
import { workspaceStatePaths } from "../runtime/WorkspaceDataPaths.js";
import type { SessionState } from "./SessionStateReducer.js";

const PLANS_MAX_BYTES = 2 * 1024 * 1024;

/** The live plans file — the central PlanStore file only (no workspace copy). */
async function readLivePlans(workspaceRoot: string): Promise<string | undefined> {
  let central: string | undefined;
  try {
    central = workspaceStatePaths(workspaceRoot).plans;
  } catch {
    central = undefined; // no home and no usable temp folder — nothing central to read
  }
  if (central) {
    const exists = await lstat(central).then(() => true, () => false);
    if (exists) return readBoundedRegularFile(central, PLANS_MAX_BYTES);
  }
  return undefined;
}

export interface ResumePlanCheck { state: "checked" | "mismatch" | "unavailable"; mismatches: number; revision?: string }
const STATUSES = new Set(["pending", "running", "paused", "completed", "failed", "skipped", "claimed-complete"]);

export async function checkResumePlan(workspaceRoot: string, state: SessionState, currentPlanId?: string): Promise<ResumePlanCheck | undefined> {
  const tasks = state.planTasks ?? state.activeTasks.filter(task => task.source === "plan");
  if (!tasks.length && !currentPlanId) return undefined;
  try {
    const text = await readLivePlans(workspaceRoot);
    if (!text) return { state: "unavailable", mismatches: 0 };
    const plans: unknown = JSON.parse(text);
    if (!Array.isArray(plans)) return { state: "unavailable", mismatches: 0 };
    const actual = new Map<string, string>();
    let currentFound = !currentPlanId;
    for (const item of plans) {
      if (!item || typeof item !== "object" || typeof item.id !== "string" || !Array.isArray(item.phases)) continue;
      if (item.id === currentPlanId) currentFound = true;
      for (let index = 0; index < item.phases.length; index += 1) {
        const phase = item.phases[index];
        if (phase && typeof phase === "object" && STATUSES.has(phase.status)) actual.set(`plan:${item.id}:${phase.id ?? index}`, phase.status);
      }
    }
    const known = new Set(tasks.map(task => task.id));
    const added = currentPlanId && !state.planTasksTruncated ? [...actual.keys()].filter(id => id.startsWith(`plan:${currentPlanId}:`) && !known.has(id)).length : 0;
    const mismatches = tasks.filter(task => !actual.has(task.id) || actual.get(task.id) !== task.status).length + (currentFound ? 0 : 1) + added;
    return { state: mismatches ? "mismatch" : state.planTasksTruncated ? "unavailable" : "checked", mismatches, revision: createHash("sha256").update(text).digest("hex") };
  } catch { return { state: "unavailable", mismatches: 0 }; }
}

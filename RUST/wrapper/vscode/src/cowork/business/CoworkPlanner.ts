import { generateId } from "../contracts/common.js";
import type { CoworkTaskPlan, CoworkTaskPlanStep } from "../contracts/project.js";

/**
 * Builds the execution plan for a Cowork task (GUI_Plan 39 P1-01, §8.3).
 *
 * The planner stays deterministic. §8.3(9) allows a model-generated plan with a
 * deterministic fallback, but the fallback is the part that decides whether a
 * task can start at all, and a keyword planner that always produces a valid,
 * dependency-ordered plan is worth more than a model call that sometimes does.
 * `validateCoworkPlan` is exported so a model-produced plan can be held to the
 * same rules when that path is added.
 *
 * What changed from the previous version: steps now carry dependencies and the
 * capabilities that could serve them, so the router and the progress reducer
 * have something to attach to. Before, the plan was a list of strings rendered
 * beside a run that never touched it.
 */

export const PLAN_STEP_LIMITS = { min: 3, max: 20 } as const;

export interface PlanBuildOptions {
  now?: string;
  /** Capability ids currently available; steps naming none of them are dropped (§8.3(1)). */
  availableCapabilityIds?: readonly string[];
  capabilitySnapshotRevision?: number;
}

interface StepDraft {
  title: string;
  candidates: string[];
  /** Index of the preceding drafts this step needs, resolved to ids after filtering. */
  dependsOnPrevious: boolean;
}

export function buildCoworkExecutionPlan(goal: string, nowOrOptions: string | PlanBuildOptions = {}): CoworkTaskPlan {
  const options: PlanBuildOptions = typeof nowOrOptions === "string" ? { now: nowOrOptions } : nowOrOptions;
  const now = options.now ?? new Date().toISOString();
  const normalized = goal.trim().toLowerCase();

  const drafts: StepDraft[] = [
    {
      title: "Understand the request and inspect the selected project/artifact context",
      candidates: ["cowork.document.read-outline", "cowork.image.read-canvas"],
      dependsOnPrevious: false,
    },
  ];

  if (/(import|file|folder|document|markdown|docx|pdf|read|load)/i.test(normalized)) {
    drafts.push({
      title: "Read only the required source material and validate its size, format and trust boundary",
      candidates: ["cowork.document.read-nodes", "cowork.document.search", "filesystem"],
      dependsOnPrevious: true,
    });
  }
  if (/(image|photo|picture|png|jpg|resize|crop|ocr|visual)/i.test(normalized)) {
    drafts.push({
      title: "Prepare an image proposal with bounded dimensions, metadata policy and reversible preview",
      candidates: ["cowork.image.read-asset", "cowork.image.edit", "imagesorcery"],
      dependsOnPrevious: true,
    });
  }
  if (/(spreadsheet|excel|workbook|presentation|powerpoint|slide|ppt)/i.test(normalized)) {
    drafts.push({
      title: "Prepare a structured Office artifact proposal without external links or telemetry",
      candidates: ["cowork.document.create-proposal"],
      dependsOnPrevious: true,
    });
  }

  drafts.push({
    title: "Create a reviewable proposal or candidate artifact and record provenance",
    candidates: ["cowork.document.create-proposal", "cowork.image.generate"],
    dependsOnPrevious: true,
  });
  drafts.push({
    title: "Validate the proposal against the document schema and target nodes",
    candidates: ["cowork.document.validate-proposal"],
    dependsOnPrevious: true,
  });
  // §8.3(7): review/apply is its own step. Folding it into the previous one is
  // how a task reports "done" at the moment a proposal was created — before the
  // user has seen anything.
  drafts.push({
    title: "Wait for explicit user review before canonical apply/export",
    candidates: [],
    dependsOnPrevious: true,
  });

  const available = options.availableCapabilityIds ? new Set(options.availableCapabilityIds) : undefined;
  const steps: CoworkTaskPlanStep[] = [];
  let previousId: string | undefined;

  for (const draft of drafts.slice(0, PLAN_STEP_LIMITS.max)) {
    // §8.3(1): never plan a step around a capability that is not available. A
    // step whose every candidate is gone is dropped rather than left to fail at
    // route time — the plan is what the user reads to know what will happen.
    const candidates = available ? draft.candidates.filter((id) => available.has(id)) : draft.candidates;
    if (draft.candidates.length > 0 && candidates.length === 0) continue;

    const stepId = generateId("step");
    steps.push({
      stepId,
      title: draft.title,
      status: "pending",
      dependsOn: draft.dependsOnPrevious && previousId ? [previousId] : [],
      candidateCapabilityIds: candidates,
    });
    previousId = stepId;
  }

  const plan: CoworkTaskPlan = {
    planId: generateId("plan"),
    createdAt: now,
    updatedAt: now,
    capabilitySnapshotRevision: options.capabilitySnapshotRevision,
    steps,
  };

  // A plan that came out below the floor is not shipped in a broken state: the
  // deterministic fallback is a plan the reducer and the UI can still drive.
  return steps.length >= PLAN_STEP_LIMITS.min ? plan : { ...plan, steps: fallbackSteps(now, previousId === undefined) };
}

function fallbackSteps(_now: string, _empty: boolean): CoworkTaskPlanStep[] {
  const inspect = generateId("step");
  const propose = generateId("step");
  const review = generateId("step");
  return [
    { stepId: inspect, title: "Inspect the selected project and artifact context", status: "pending", dependsOn: [], candidateCapabilityIds: [] },
    { stepId: propose, title: "Produce a reviewable proposal", status: "pending", dependsOn: [inspect], candidateCapabilityIds: [] },
    { stepId: review, title: "Wait for explicit user review before canonical apply/export", status: "pending", dependsOn: [propose], candidateCapabilityIds: [] },
  ];
}

export type PlanValidationError =
  | "PLAN_TOO_FEW_STEPS"
  | "PLAN_TOO_MANY_STEPS"
  | "PLAN_DUPLICATE_STEP_ID"
  | "PLAN_UNKNOWN_DEPENDENCY"
  | "PLAN_DEPENDENCY_CYCLE"
  | "PLAN_ORPHAN_STEP";

/**
 * Checks the structural rules from §8.3(5)(6).
 *
 * A cycle or a dangling dependency does not fail loudly at plan time — it fails
 * as a step that silently never becomes ready, which reads to the user as the
 * task having hung.
 */
export function validateCoworkPlan(plan: CoworkTaskPlan): PlanValidationError[] {
  const errors: PlanValidationError[] = [];
  const ids = new Set<string>();
  for (const step of plan.steps) {
    if (ids.has(step.stepId)) errors.push("PLAN_DUPLICATE_STEP_ID");
    ids.add(step.stepId);
  }
  if (plan.steps.length < PLAN_STEP_LIMITS.min) errors.push("PLAN_TOO_FEW_STEPS");
  if (plan.steps.length > PLAN_STEP_LIMITS.max) errors.push("PLAN_TOO_MANY_STEPS");

  for (const step of plan.steps) {
    for (const dependency of step.dependsOn ?? []) {
      if (!ids.has(dependency)) errors.push("PLAN_UNKNOWN_DEPENDENCY");
      if (dependency === step.stepId) errors.push("PLAN_DEPENDENCY_CYCLE");
    }
  }

  if (hasCycle(plan)) errors.push("PLAN_DEPENDENCY_CYCLE");

  // An orphan is a step after the first that nothing precedes and that depends
  // on nothing — it will run immediately and out of order.
  const reachable = plan.steps.filter((step, index) => index === 0 || (step.dependsOn?.length ?? 0) > 0);
  if (reachable.length !== plan.steps.length) errors.push("PLAN_ORPHAN_STEP");

  return [...new Set(errors)];
}

function hasCycle(plan: CoworkTaskPlan): boolean {
  const edges = new Map(plan.steps.map((step) => [step.stepId, step.dependsOn ?? []]));
  const state = new Map<string, "visiting" | "done">();
  const visit = (id: string): boolean => {
    const current = state.get(id);
    if (current === "visiting") return true;
    if (current === "done") return false;
    state.set(id, "visiting");
    for (const next of edges.get(id) ?? []) if (edges.has(next) && visit(next)) return true;
    state.set(id, "done");
    return false;
  };
  return plan.steps.some((step) => visit(step.stepId));
}

/** Steps whose dependencies are all settled, in plan order. */
export function readySteps(plan: CoworkTaskPlan): CoworkTaskPlanStep[] {
  const byId = new Map(plan.steps.map((step) => [step.stepId, step]));
  return plan.steps.filter((step) => {
    if (step.status !== "pending" && step.status !== "ready") return false;
    return (step.dependsOn ?? []).every((id) => {
      const dependency = byId.get(id);
      return dependency ? dependency.status === "done" || dependency.status === "skipped" : true;
    });
  });
}

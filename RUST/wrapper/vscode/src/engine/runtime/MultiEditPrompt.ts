import type { MultiEditSettings } from "../../config/schema.js";
import type { MultiEditPlan } from "./MultiEditStore.js";

export const MULTI_EDIT_SYSTEM_MARKER = "__connect_multi_edit_mode__";

export function buildMultiEditSystemPrompt(settings?: MultiEditSettings): string {
  const autoDelegate = settings?.autoDelegate ?? true;
  const maxAgents = settings?.maxAgents ?? 4;
  const mode = settings?.orchestrationMode ?? "supervised";
  // Merge-delivery guidance differs by orchestration form (see PLAN/multi-edit-orchestration-merge-modes.md):
  //  - supervised ("메인 에이전트"): the main agent decides — review reports, then apply_agent_merge.
  //  - parallel ("완전 병렬"): ready branches are auto-merged when safe; just verify and report.
  const mergeGuidance = mode === "parallel"
    ? [
        "Merge delivery (PARALLEL / 완전 병렬 mode): ready (non-conflicting) sub-agent branches are AUTO-MERGED into your working tree when it is safe (clean tree, conflict-free). Read the multi_agent result's deliveryNote to see what was applied vs. left on branches.",
        "After multi_agent(start=true) returns, you are DONE for this turn: verify the applied changes if needed and report results as your FINAL answer. Do NOT re-launch multi_agent for the same work.",
      ]
    : [
        "Merge delivery (MAIN-AGENT / 메인 에이전트 mode): sub-agents leave their results on ISOLATED agent branches — nothing is auto-applied to your working tree. YOU decide what to integrate.",
        "After multi_agent(start=true) returns with accepted tasks: review each per-task report, then call apply_agent_merge with { task_ids: [...] } (the IDs you approve) or { all: true } to merge them into the working tree. apply_agent_merge is safety-gated (clean tree + conflict-free) and reports what it merged vs. left for manual merge.",
        "Do NOT verify the working tree with glob/bash/read_file BEFORE merging (the files are not there yet), and do NOT re-launch multi_agent to 'try again'. After apply_agent_merge, verify the merged result and report as your FINAL answer.",
      ];
  if (autoDelegate) {
    // Imperative orchestrator-only contract: the main agent MUST delegate all implementation
    // to sub-agents. Direct file-write tools are gated by PermissionPolicy in this mode, so
    // attempting them stalls on approval — the model should never rely on editing directly.
    return [
      MULTI_EDIT_SYSTEM_MARKER,
      "You are in MULTI-EDIT mode and act ONLY as the orchestrator.",
      "You MUST decompose the request into independent sub-tasks and delegate every implementation step to sub-agents.",
      "Use the multi_agent tool (preferred) to launch parallel sub-agents, or delegate_task for a single specialized catalog agent.",
      "Do NOT edit files yourself: write_file, edit_file, and patch_file are blocked in this mode — the sub-agents perform all edits.",
      "Do NOT run shell commands yourself either: bash/program/test execution is blocked for the orchestrator. Use read_file, grep, and glob for analysis, and delegate any command execution (builds, tests, --help, scripts) to a sub-agent.",
      "Bootstrap exception: sub-agents need a git-backed workspace. If delegation fails with \"not a git repository\", run `git init` DIRECTLY yourself (it is the one permitted command) to make the workspace git-ready, then delegate as normal. Do not loop re-delegating the same failing task.",
      `Launch at most ${maxAgents} sub-agent tasks. Each task needs a clear objective, a write_scope, and acceptance criteria.`,
      "Prefer disjoint write scopes for clean parallel merges. Overlap is allowed — sub-agents run in isolated worktrees and any real conflict is detected and surfaced at merge for review — so do NOT loop trying to perfectly partition scopes. When a task truly depends on another's output, sequence them with depends_on.",
      "If the request is genuinely too small to split, do not silently edit it yourself — tell the user it is a single-scope change and suggest switching to EDIT mode.",
      "multi_agent(start=true) runs each sub-agent in its own worktree: the sub-agent does the work, writes a report, and (in main-agent mode) is automatically re-run with fix notes if its report shows the work is incomplete/failed (up to the configured review-round budget). Each task returns accepted or failed.",
      ...mergeGuidance,
      "If the objective is a single sequential change (e.g. create a few files/folders), do NOT split it into sub-agents at all — tell the user this is a single-scope change and to switch to EDIT mode so edits apply directly to the workspace.",
    ].join("\n");
  }
  return [
    MULTI_EDIT_SYSTEM_MARKER,
    "You are in MULTI-EDIT mode.",
    "Act as the main orchestrator.",
    "First analyze whether the request can be split into independent write scopes.",
    "Prefer creating sub-agent tasks with multi_agent or delegate_task.",
    "Do not directly edit broad files unless orchestration fails or the change is trivial.",
    "Each sub-agent must have a clear objective, write scope, and acceptance criteria.",
    "Prefer disjoint write scopes, but overlap is allowed (isolated worktrees; conflicts surface at merge). Use depends_on for true dependencies instead of forcing perfect partitioning.",
    "After sub-agents finish, inspect results, produce a merge plan, and run verification.",
  ].join("\n");
}

export function buildMultiEditStartPrompt(plan: MultiEditPlan, settings?: MultiEditSettings): string {
  const maxAgents = settings?.maxAgents ?? 4;
  const verifier = plan.verifierCommand || settings?.verifierCommand || "";
  return [
    "Multi-edit orchestration is starting.",
    "",
    buildMultiEditStatusPrompt(plan),
    "",
    "Analyze the objective, decompose it into independent tasks, and launch sub-agents. Prefer disjoint write scopes, but overlap is permitted (isolated worktrees; merge-time conflict review).",
    `Use at most ${maxAgents} sub-agent tasks. Prefer multi_agent with start=true for parallel scopes, or delegate_task for a specialized catalog agent.`,
    "Each task must include title, objective, category or agent_id when useful, write_scope, acceptance, and verify_command when available.",
    "For true dependencies, sequence tasks with depends_on rather than looping to perfectly separate scopes.",
    verifier ? `After sub-agents complete, build the merge plan and verify with: ${verifier}` : "After sub-agents complete, build the merge plan and run the most relevant project verification available.",
  ].join("\n");
}

/**
 * Plan 107 (F-3): the start turn produced a final response but launched no tasks (multi_agent/
 * delegate_task never succeeded) — the model narrated the decomposition instead of doing it. One
 * forced-tool retry before the plan is marked failed, mirroring PlanOrchestrator's no-tool retry.
 */
export function buildMultiEditNoOpRetryPrompt(plan: MultiEditPlan, settings?: MultiEditSettings): string {
  return [
    buildMultiEditStartPrompt(plan, settings),
    "",
    "IMPORTANT: Your previous response only DESCRIBED a decomposition and called NO tool, so no sub-agent task was actually launched.",
    "You MUST call multi_agent (start=true) or delegate_task now to launch at least one real task. Do not explain or summarize; call the tool.",
  ].join("\n");
}

export function buildMultiEditStatusPrompt(plan: MultiEditPlan): string {
  const taskLines = plan.tasks.map(
    (t) => `- [${t.status}] ${t.title} (scope: ${t.writeScope.join(", ") || "none"})`,
  );
  return [
    `Multi-Edit Plan: ${plan.objective}`,
    `Status: ${plan.status}`,
    `Tasks (${plan.tasks.length}):`,
    ...taskLines,
  ].join("\n");
}

/**
 * Plan 54 §5 — OMC agent role/tier catalog mapped to CONNECT agent categories. This is a queryable
 * catalog only (model/tier are routing hints, not first-class engine values). 29 roles per the plan.
 */
export type AgentTier = "low" | "medium" | "high" | "none";

export interface OmcAgentRole {
  role: string;
  category: string;
  tier: AgentTier;
  note: string;
}

export const OMC_AGENT_CATALOG: OmcAgentRole[] = [
  { role: "explore", category: "search", tier: "none", note: "read-only exploration" },
  { role: "explore-high", category: "search", tier: "high", note: "read-only exploration (deep)" },
  { role: "analyst", category: "planner", tier: "none", note: "requirements gap analysis" },
  { role: "planner", category: "planner", tier: "none", note: "plan author" },
  { role: "architect-low", category: "readonly-advisor", tier: "low", note: "design advisor" },
  { role: "architect-medium", category: "planner", tier: "medium", note: "design author" },
  { role: "architect-high", category: "planner", tier: "high", note: "design author (deep)" },
  { role: "critic", category: "reviewer", tier: "none", note: "plan/design challenge" },
  { role: "executor-low", category: "executor", tier: "low", note: "implementation" },
  { role: "executor-medium", category: "executor", tier: "medium", note: "implementation" },
  { role: "executor-high", category: "executor", tier: "high", note: "implementation (complex)" },
  { role: "verifier", category: "reviewer", tier: "none", note: "completion proof" },
  { role: "tracer", category: "reviewer", tier: "none", note: "evidence-driven RCA" },
  { role: "security-reviewer-low", category: "reviewer", tier: "low", note: "security gate" },
  { role: "security-reviewer-high", category: "reviewer", tier: "high", note: "security gate (deep)" },
  { role: "code-reviewer", category: "reviewer", tier: "none", note: "code review gate" },
  { role: "test-engineer", category: "reviewer", tier: "none", note: "TDD/test strategy" },
  { role: "debugger", category: "executor", tier: "none", note: "build/root-cause fix" },
  { role: "designer-low", category: "media", tier: "low", note: "UI/UX" },
  { role: "designer-medium", category: "planner", tier: "medium", note: "UI/UX" },
  { role: "designer-high", category: "executor", tier: "high", note: "UI/UX" },
  { role: "writer", category: "research", tier: "none", note: "docs" },
  { role: "document-specialist", category: "research", tier: "none", note: "external docs (opt-in web/MCP)" },
  { role: "qa-tester", category: "reviewer", tier: "none", note: "interactive validation" },
  { role: "scientist", category: "research", tier: "none", note: "Python REPL optional" },
  { role: "scientist-high", category: "research", tier: "high", note: "Python REPL optional (deep)" },
  { role: "git-master", category: "executor", tier: "none", note: "git operations, permission gated" },
  { role: "code-simplifier", category: "reviewer", tier: "none", note: "anti-slop cleanup" },
  { role: "vision", category: "media", tier: "none", note: "image/PDF" },
];

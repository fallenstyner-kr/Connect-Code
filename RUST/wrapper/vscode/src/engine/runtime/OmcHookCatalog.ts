/**
 * Plan 55 §6 — OMC-compatible hook lifecycle catalog. This is the queryable catalog of the 11 hook
 * events and their current CONNECT wiring status.
 *
 * Status definitions:
 *   active  — dispatched in the runtime hot-path AND at least one registered hook acts on it.
 *   partial — dispatched in the hot-path but registered side-effects are incomplete.
 *   planned — not yet dispatched in the runtime.
 */
export type HookStatus = "active" | "partial" | "planned";

export interface OmcHookEvent {
  event: string;
  status: HookStatus;
  note: string;
}

export const OMC_HOOK_CATALOG: OmcHookEvent[] = [
  { event: "UserPromptSubmit", status: "active", note: "keyword/skill injection + memory context injection on prompt" },
  { event: "SessionStart", status: "active", note: "dispatched via runSessionLifecycle at host entry points (CLI/VSIX)" },
  // QA v60: dispatched (ToolExecutor calls HookExecutor.runPreToolUse), but NO implementation in
  // `src/engine/hooks/impls/` registers for it, so nothing acts. By the definition above that is
  // `partial`, not `active` — and `/hooks fire PreToolUse` already answered "no local side-effect
  // registered", so the two surfaces of this one feature contradicted each other.
  { event: "PreToolUse", status: "partial", note: "dispatched by ToolExecutor before each tool call; no side-effect hooks registered by default" },
  { event: "PermissionRequest", status: "partial", note: "Plan 52 permission policy/audit; blocked events auto-recorded to notification log" },
  { event: "PostToolUse", status: "active", note: "memory update/result verifier + tool failure handling" },
  // QA v60: same correction. HookExecutor's own comment at the dispatch site says "there are no such
  // hooks by default" — the status line said the opposite.
  { event: "PostToolUseFailure", status: "partial", note: "dispatched by HookExecutor when ok=false (additive to PostToolUse); no side-effect hooks registered by default" },
  { event: "SubagentStart", status: "partial", note: "fired in SubagentRunner.fireLifecycle; no default side-effect hooks registered" },
  { event: "SubagentStop", status: "partial", note: "fired in SubagentRunner.fireLifecycle; no default side-effect hooks registered" },
  { event: "PreCompact", status: "active", note: "dispatched in ConversationRuntime mid-run compaction; memory snapshot injected" },
  { event: "Stop", status: "active", note: "persistent mode guard, context guard, continuation continuations" },
  { event: "SessionEnd", status: "active", note: "dispatched via runSessionLifecycle; session-end recorded to notification log" },
];

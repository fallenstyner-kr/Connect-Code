import type { ConnectSettings } from "../../config/schema.js";
import type { ChatMessage } from "../../providers/types.js";
import type { RuntimeContinuation, RuntimeEvent, RuntimeStopReason } from "../runtime/MessageTypes.js";
import type { ToolRunPurpose } from "../tools/specs.js";

export type HookEventType =
  | "userPromptSubmit"
  | "preToolUse"
  | "postToolUse"
  | "stop"
  // Plan 55 §6: extended OMC-compatible lifecycle events. Registry-level support; auto-dispatch from
  // the deep runtime execution path is wired incrementally.
  | "sessionStart"
  | "sessionEnd"
  | "postToolUseFailure"
  | "subagentStart"
  | "subagentStop"
  | "preCompact";

export interface HookContext {
  runId: string;
  settings: ConnectSettings;
}

export interface UserPromptSubmitContext extends HookContext {
  prompt: string;
  messages: ChatMessage[];
  /** Plan 69: what kind of run this is. Lets hooks (Second Brain) skip orchestration-internal runs
   * (plan-decomposition/plan-phase) so internal narration is neither injected nor captured. */
  runPurpose?: ToolRunPurpose;
  /** Plan 115: chat session id (not runId), mirroring StopContext.sessionId. Lets a recall hook
   * (RunHistoryContextHook) prefer "same session, most recent run" over an unrelated session's run. */
  sessionId?: string;
}

export interface PreToolUseContext extends HookContext {
  toolName: string;
  toolInput: unknown;
  /** Plan 171 §7 (optional): the tool call this hook runs for. */
  toolCallId?: string;
}

export interface PostToolUseContext extends HookContext {
  toolName: string;
  toolInput: unknown;
  result: unknown;
  ok: boolean;
  /** Plan 169 §5.8: the tool output gate already shaped this result to the profile budget — the output truncator skips it. */
  gateProcessed?: boolean;
  /** Plan 171 §7 (optional): the tool call this hook runs for. */
  toolCallId?: string;
  /**
   * Plan 171 §7 (optional): how the permission for this call was decided, when one was asked — `source` is who answered (`user` only
   * when a person actually did; a missing source reads as `auto-policy`). Absent when the policy allowed the call without asking.
   */
  permission?: { decision: "approved" | "denied"; source: "user" | "stored-rule" | "auto-policy" };
}

export interface StopContext extends HookContext {
  prompt: string;
  continuation?: RuntimeContinuation;
  stopReason: RuntimeStopReason;
  text: string;
  sessionMessages: ChatMessage[];
  /** Chat session id (not runId). Lets session-scoped post-run work (Second Brain raw capture) tag
   * entries so the wiki batch can process "other" sessions at session end. Absent for sessionless runs. */
  sessionId?: string;
  /** Optional best-effort LLM summarizer, supplied by the runtime (has provider access). Used by the
   * Second Brain capture hook to store an organized summary instead of the raw answer. Returns
   * undefined on failure/timeout so the caller falls back to the raw text. */
  summarize?: (input: { prompt: string; answer: string }) => Promise<string | undefined>;
  /** Optional sink for fire-and-forget post-run work, supplied by the runtime. When present, slow
   * best-effort hooks (e.g. Second Brain capture+summarize) should register their promise here and
   * return immediately so the run completes without waiting. Absent (e.g. direct test calls) → await inline. */
  registerBackgroundTask?: (task: Promise<unknown>) => void;
  /** Plan 69: run kind — lets the Second Brain capture hook skip orchestration-internal runs
   * (plan-decomposition/plan-phase) so internal narration never pollutes the vault. */
  runPurpose?: ToolRunPurpose;
  /** Plan 108 (P1-1): optional status emitter, supplied by the runtime, so a stop hook can surface
   * capture/skip/failure outcomes (e.g. Second Brain) instead of failing silently. Best-effort — hooks
   * must still work when absent (e.g. direct test calls). */
  emit?: (event: RuntimeEvent) => void;
}

/** Plan 55 §6: generic lifecycle event context (sessionStart, sessionEnd, subagent events, preCompact). */
export interface LifecycleHookContext extends HookContext {
  event: HookEventType;
  detail?: string;
  /** Plan 108 (P1-2): lets a sessionStart hook record a NotificationStore entry (e.g. Second Brain
   * legacy-note migration) so VSIX users, who never see stderr, can see that it happened. Absent for
   * workspace-less lifecycle dispatches. */
  workspaceRoot?: string;
  /** Plan 171 §6.3 (optional): the chat session a sessionStart/sessionEnd belongs to. */
  sessionId?: string;
  /** Plan 171 §7 (optional): for postToolUseFailure, the failed tool call and its permission answer (same as the postToolUse context). */
  toolCallId?: string;
  permission?: PostToolUseContext["permission"];
}

/**
 * 주입 항목의 종류 (Plan 167 F-03 규칙 4). 송신 전 예산 게이트가 넘칠 때 `retrieval` → `memory` 순으로 **항목 단위**로 하나씩 뺀다.
 * `other`(규칙 · 프로젝트 지시 · thinking 지시 등)와 `protected` 항목은 빼지 않는다.
 */
export type HookInjectKind = "retrieval" | "memory" | "other";

/** `userPromptSubmit` 훅 하나가 낸 주입 항목. 문자열만 내는 훅(종류를 말하지 않은 훅)은 `other` 다. */
export interface HookInjectItem {
  hookId: string;
  kind: HookInjectKind;
  text: string;
  protected?: boolean;
}

export interface HookResult {
  /** Additional context text to inject into the next message. */
  inject?: string;
  /** Plan 167 F-03: `userPromptSubmit` 주입의 종류. 없으면 `other`(송신 전 게이트가 줄이지 않는다). */
  injectKind?: HookInjectKind;
  /** Plan 167 F-03: 송신 전 게이트가 이 주입을 빼지 않는다. */
  injectProtected?: boolean;
  /** Structured retry state for bounded automatic continuations. */
  continuation?: RuntimeContinuation;
  /**
   * If set, replaces the tool result output (postToolUse only). A string, or a structured value — the output truncator keeps a JSON
   * result's shape (Plan 169 §5.8) instead of returning a broken JSON string.
   */
  replaceResult?: unknown;
}

export interface ConnectHook<T extends HookContext = HookContext> {
  readonly id: string;
  readonly event: HookEventType;
  run(context: T): Promise<HookResult | undefined>;
}

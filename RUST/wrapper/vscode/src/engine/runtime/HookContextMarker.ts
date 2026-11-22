import type { ChatMessage } from "../../providers/types.js";

/**
 * F-2 (Plan 105): marker prefixed to the per-run hook context block (Second Brain notes, notepad,
 * README injection) so it can be recognized and dropped: prior copies are removed from the working set
 * before the fresh block is spliced in, and the block is excluded from durable session history. Hook
 * context is regenerated every prompt — persisting each turn's copy only accumulated duplicates.
 *
 * Extracted to its own module (Plan 108 P0-2) so AutoCompact's buildUserAnchor can recognize and skip
 * these messages too, without ConversationRuntime importing AutoCompact (via ContextPreflight) while
 * AutoCompact imports back from ConversationRuntime — a circular import.
 */
export const HOOK_CONTEXT_MARKER = "__connect_hook_context__";

export function isHookContextMessage(message: Pick<ChatMessage, "role" | "content">): boolean {
  return message.role === "user" && message.content.startsWith(HOOK_CONTEXT_MARKER);
}

/**
 * Plan 171 §6.3: the resume snapshot is a hook-context message (first line `HOOK_CONTEXT_MARKER`) whose second line is this tag. It is
 * dropped from durable history and the compaction registry like any hook context (`isHookContextMessage`), but the run-start removal of
 * the previous hook block and the pre-send gate's inject trimming (Plan 167 F-03 rule 4) leave it alone — only this predicate removes it.
 */
export const RESUME_SNAPSHOT_TAG = "__connect_resume_snapshot__";
/** Plan 170 §8.7: the turn-boundary recall block — a hook-context message with this second line. */
export const CONTEXT_RECALL_TAG = "__connect_context_recall__";

export function isResumeSnapshotMessage(message: Pick<ChatMessage, "role" | "content">): boolean {
  return message.role === "user" && typeof message.content === "string" && message.content.startsWith(`${HOOK_CONTEXT_MARKER}\n${RESUME_SNAPSHOT_TAG}`);
}

export function isContextRecallMessage(message: Pick<ChatMessage, "role" | "content">): boolean {
  return message.role === "user" && typeof message.content === "string" && message.content.startsWith(`${HOOK_CONTEXT_MARKER}\n${CONTEXT_RECALL_TAG}`);
}

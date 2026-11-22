import type { RuntimeContinuation } from "./MessageTypes.js";

const MAX_HOST_CONTINUATION_ATTEMPTS = 20;

/**
 * Escalating recovery hints injected when auto-continue produces the SAME final answer as the previous
 * turn. Rather than hard-stopping on no-progress, the host injects a DIFFERENT hint on each repeat so
 * the agent has progressively stronger guidance to break out of the loop and recover its own state.
 * The number of entries is the recovery budget — after the last hint, if it STILL repeats, the host
 * stops to prevent a true infinite loop.
 */
export const NO_PROGRESS_RECOVERY_HINTS: readonly string[] = [
  "You repeated your previous answer verbatim, which means no progress was made. Do NOT repeat that answer again. Diagnose specifically what is blocking you, then try a DIFFERENT approach, tool, or decomposition this turn — change something concrete.",
  "You are STILL repeating the same answer. Stop retrying the same path entirely. Either (a) take a concretely different action you have not attempted yet, or (b) if you genuinely cannot proceed, output a final summary stating exactly what is blocking you and what input or decision you need — then stop.",
];

export const MAX_NO_PROGRESS_RECOVERIES = NO_PROGRESS_RECOVERY_HINTS.length;

/** The escalating hint for a given recovery attempt (0-based); clamps to the strongest final hint. */
export function noProgressRecoveryHint(attempt: number): string {
  const i = Math.max(0, Math.min(attempt, NO_PROGRESS_RECOVERY_HINTS.length - 1));
  return NO_PROGRESS_RECOVERY_HINTS[i];
}

/**
 * Accept only forward progress within a continuation's own retry budget.
 * The seen map is host-owned, so this guard still works when each retry creates a new runtime/runId.
 */
export function acceptRuntimeContinuation(
  continuation: RuntimeContinuation | undefined,
  seenAttempts: Map<string, number>,
): boolean {
  if (!continuation) return false;
  if (!continuation.kind.trim() || !continuation.prompt.trim()) return false;
  if (!Number.isInteger(continuation.attempt) || !Number.isInteger(continuation.maxAttempts)) return false;
  if (continuation.attempt < 1 || continuation.maxAttempts < 1) return false;
  if (continuation.maxAttempts > MAX_HOST_CONTINUATION_ATTEMPTS) return false;
  if (continuation.attempt > continuation.maxAttempts) return false;
  const seen = seenAttempts.get(continuation.kind) ?? 0;
  if (continuation.attempt <= seen) return false;
  seenAttempts.set(continuation.kind, continuation.attempt);
  return true;
}

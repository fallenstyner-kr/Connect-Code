import type { RuntimeAttemptDiagnostic } from "./MessageTypes.js";

/**
 * Plan 119 (F-04): recovery bookkeeping for ONE phase, shared across every retry layer that can drive
 * it (runtime continuation, PlanOrchestrator's no-tool retry, runPlanLoop's recoverable auto-retry) so
 * a fingerprinted failure cannot be blindly retried by multiple independent layers each unaware of
 * what the others already tried. Optional and backward-compatible: a PhaseRecord without one behaves
 * exactly as before.
 */
export interface PhaseRecoveryState {
  /** How many times this phase has been (re)driven across pause/resume cycles. */
  driveAttempt: number;
  /** Cumulative provider requests this phase has consumed across all drives. */
  providerAttempts: number;
  /** Cumulative runtime continuation attempts (empty/incomplete recovery) across all drives. */
  continuationAttempts: number;
  /** Consecutive drives that ended on the SAME failure fingerprint with no progress in between. */
  identicalNoProgressCount: number;
  lastFailureFingerprint?: string;
  firstFailureAt?: string;
  lastProgressAt?: string;
}

/**
 * Redacted fingerprint for a failed attempt: providerId + model + failureKind + deadlineStage. Never
 * includes endpoint/API key. Returns undefined when there is no failureKind to fingerprint (i.e. the
 * attempt was not a provider/runtime-classified failure).
 */
export function failureFingerprint(diagnostic: RuntimeAttemptDiagnostic | undefined): string | undefined {
  if (!diagnostic?.failureKind) return undefined;
  return `${diagnostic.providerId}:${diagnostic.effectiveModel ?? ""}:${diagnostic.failureKind}:${diagnostic.deadlineStage ?? ""}`;
}

/**
 * Update a phase's recovery ledger after one drive (one step() call's LLM turn, including whatever
 * continuations/no-tool retries happened inside it). `madeProgress` covers any of the invariant's
 * progress signals (non-empty text, tool activity, terminal success) — it resets the no-progress
 * streak; a fingerprint identical to the previous failure increments it instead of resetting.
 */
export function recordPhaseRecoveryAttempt(
  state: PhaseRecoveryState | undefined,
  input: { providerAttempts: number; continuationAttempts: number; madeProgress: boolean; fingerprint?: string },
): PhaseRecoveryState {
  const now = new Date().toISOString();
  const next: PhaseRecoveryState = {
    driveAttempt: (state?.driveAttempt ?? 0) + 1,
    providerAttempts: (state?.providerAttempts ?? 0) + Math.max(0, input.providerAttempts),
    continuationAttempts: (state?.continuationAttempts ?? 0) + Math.max(0, input.continuationAttempts),
    identicalNoProgressCount: state?.identicalNoProgressCount ?? 0,
    lastFailureFingerprint: state?.lastFailureFingerprint,
    firstFailureAt: state?.firstFailureAt,
    lastProgressAt: state?.lastProgressAt,
  };
  if (input.madeProgress) {
    next.identicalNoProgressCount = 0;
    next.lastProgressAt = now;
    next.lastFailureFingerprint = undefined;
  } else if (input.fingerprint) {
    next.identicalNoProgressCount = state?.lastFailureFingerprint === input.fingerprint ? next.identicalNoProgressCount + 1 : 1;
    next.lastFailureFingerprint = input.fingerprint;
    if (!next.firstFailureAt) next.firstFailureAt = now;
  }
  return next;
}

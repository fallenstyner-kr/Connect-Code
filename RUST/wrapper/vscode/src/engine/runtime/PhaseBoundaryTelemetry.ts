import type { ContextWindowSettings, ServerProfile } from "../../config/schema.js";
import { computeBudget, resolveWindow } from "./ContextBudgetPlanner.js";

/**
 * Plan 121 §3.9 (Plan 120 §10.3, Plan 119 F-06 후속): phase-boundary compaction TELEMETRY. Records,
 * at a completed plan phase's boundary, how many tokens the phase's LLM turns consumed, how much the
 * raw transcript grew across the phase, and how much a phase-boundary compaction WOULD shed — pure
 * measurement, never a mutation. This is the telemetry-only first stage: no automatic compaction
 * happens at the phase boundary; the numbers exist so the opt-in mutation can be justified later.
 *
 * `transcriptTokensAt{Start,End}` use the provider-measured input token count of the phase's first
 * and last LLM run (a real prompt-size signal), so the estimate does not depend on whether the
 * in-memory session's message array is refreshed after each run.
 */
export interface PhaseBoundaryTelemetry {
  phaseId: string;
  /** Input+output tokens consumed by this phase's LLM turns. */
  phaseTokens: number;
  transcriptTokensAtStart: number;
  transcriptTokensAtEnd: number;
  /** Raw transcript accumulation this phase added (end - start, clamped at 0). */
  transcriptGrowthTokens: number;
  /** Total provider-visible input tokens a phase-boundary compaction would target. */
  estimatedCompactedTokens: number;
  /** What a phase-boundary compaction could shed right now (end - target, clamped at 0). */
  estimatedSavingTokens: number;
  /** True when the end-of-phase transcript already sits at/over the shared compaction trigger. */
  wouldExceedTrigger: boolean;
}

export interface PhaseBoundaryTelemetryInput {
  phaseId: string;
  phaseTokens: number;
  transcriptTokensAtStart: number;
  transcriptTokensAtEnd: number;
  profile: ServerProfile;
  effectiveModel?: string;
  settings: ContextWindowSettings;
  maxOutputTokens: number;
}

/**
 * Compute the phase-boundary telemetry from provider-measured transcript sizes and the same shared
 * window/budget resolution the live compactor uses (`resolveWindow` + `computeBudget`), so the
 * "would-save" estimate matches what a real phase-boundary compaction would target.
 */
export function computePhaseBoundaryTelemetry(input: PhaseBoundaryTelemetryInput): PhaseBoundaryTelemetry {
  const resolved = resolveWindow(input.profile, input.effectiveModel, input.settings);
  const end = Math.max(0, Math.floor(input.transcriptTokensAtEnd));
  const start = Math.max(0, Math.floor(input.transcriptTokensAtStart));
  const budget = computeBudget(resolved, input.settings, input.settings.compaction, input.maxOutputTokens, end);
  return {
    phaseId: input.phaseId,
    phaseTokens: Math.max(0, Math.floor(input.phaseTokens)),
    transcriptTokensAtStart: start,
    transcriptTokensAtEnd: end,
    transcriptGrowthTokens: Math.max(0, end - start),
    estimatedCompactedTokens: budget.targetTotalPost,
    estimatedSavingTokens: Math.max(0, end - budget.targetTotalPost),
    wouldExceedTrigger: end >= budget.trigger,
  };
}

/** Single-line human-readable rendering shared by the plan event log and the status event. */
export function formatPhaseBoundaryTelemetry(t: PhaseBoundaryTelemetry): string {
  return (
    `phase-compact telemetry: phase ${t.phaseId} used ${t.phaseTokens} tok; transcript ` +
    `${t.transcriptTokensAtStart}→${t.transcriptTokensAtEnd} (+${t.transcriptGrowthTokens}); ` +
    `a phase-boundary compact would target ~${t.estimatedCompactedTokens} tok ` +
    `(est. saving ${t.estimatedSavingTokens})${t.wouldExceedTrigger ? " [over trigger]" : ""}`
  );
}

/** Per-summary-attempt observations, independent of whether a compaction is committed.
 * Log contract: numeric metadata and opaque IDs only; no text, credentials, paths or execution logs.
 * Observers are optional and their failures must never alter summary results or control flow.
 */
import { createHash } from "node:crypto";
import type { RequestMemorySnapshot } from "./RequestMemorySampler.js";

export interface SummaryRequestAttempt {
  requestId: string;
  attemptId: string;
  compactionId?: string;
  modelHash: string;
  status: "completed" | "cancelled" | "timeout" | "error";
  inputTokens?: number;
  outputTokens?: number;
  cachedTokens?: number;
  usageReceived: boolean;
  durationMs: number;
  ttftMs?: number;
  memory?: RequestMemorySnapshot;
  compactionOutcome?: string;
}

export type SummaryRequestObserver = (attempt: SummaryRequestAttempt) => void;

export function summaryModelHash(providerId: string, model: string): string {
  return createHash("sha256").update(`${providerId}\0${model}`).digest("hex");
}

/** Fixed metadata fields only; ContextMetrics supplies the final sanitisation boundary. */
export function summaryMetricDetail(attempt: SummaryRequestAttempt, runId?: string): Record<string, unknown> {
  return {
    requestId: attempt.requestId, attemptId: attempt.attemptId, compactionId: attempt.compactionId,
    ...(runId ? { runId } : {}), purpose: "summary", modelHash: attempt.modelHash,
    status: attempt.status, compactionOutcome: attempt.compactionOutcome,
    usageReceived: attempt.usageReceived, inputUsageKnown: attempt.inputTokens !== undefined,
    outputUsageKnown: attempt.outputTokens !== undefined, outputTokens: attempt.outputTokens ?? null,
    ttftMs: attempt.ttftMs ?? null, ...(attempt.memory ?? {}),
  };
}

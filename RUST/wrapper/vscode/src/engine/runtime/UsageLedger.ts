import type { RuntimeUsage } from "./MessageTypes.js";

/**
 * Plan 121 §3.2 (RC-22, invariant 13/19): a request-scoped, additive usage accumulator.
 *
 * A single `ConversationRuntime.run()` call can issue multiple provider requests — one per
 * tool-call iteration, retry, or auto-continue — and each one reports its OWN `usage` event
 * representing that request alone (providers yield exactly one `usage` event per stream, right
 * before `message-stop`). Before this ledger, `run()` kept a single mutable `usage` variable that
 * each new event overwrote, so only the LAST iteration's tokens ever reached `RuntimeSummary.usage`
 * — every consumer that sums `runResult.usage` across turns (PlanOrchestrator's `totalTurnTokens`,
 * GoalRuntime's `goal.tokensUsed`, MemoryRecorder's per-run log) silently undercounted any run with
 * more than one iteration.
 *
 * This ledger only replaces the FINAL `RuntimeSummary.usage` value. The live per-iteration `usage`
 * variable (used for `lastInputTokens`, prompt-cache stats, and the "current context size" gauge
 * event) keeps its existing latest-snapshot semantics — that is a different, deliberately
 * non-cumulative concept and must not be confused with this ledger's running total.
 */
export class UsageLedger {
  private inputTokens = 0;
  private outputTokens = 0;
  private cacheReadTokens = 0;
  private cacheWriteTokens = 0;

  record(usage: RuntimeUsage): void {
    this.inputTokens += usage.inputTokens ?? 0;
    this.outputTokens += usage.outputTokens ?? 0;
    this.cacheReadTokens += usage.cacheReadTokens ?? 0;
    this.cacheWriteTokens += usage.cacheWriteTokens ?? 0;
  }

  isEmpty(): boolean {
    return this.inputTokens === 0 && this.outputTokens === 0 && this.cacheReadTokens === 0 && this.cacheWriteTokens === 0;
  }

  snapshot(): RuntimeUsage {
    return {
      inputTokens: this.inputTokens,
      outputTokens: this.outputTokens,
      cacheReadTokens: this.cacheReadTokens,
      cacheWriteTokens: this.cacheWriteTokens,
    };
  }
}

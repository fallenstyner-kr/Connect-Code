import type { ConnectHook, StopContext, HookResult } from "../types.js";

const MAX_RECOVERY_RETRIES = 3;
const RECOVERY_PREFIX = "[Incomplete Response Recovery]";

/**
 * Plan 100 (F-3): a run that ends with stopReason="incomplete" means the PROVIDER cut the final
 * response short (length/token limit) — not that the model failed. The prior turn's truncated text
 * (and any tool calls it already made) stays in session history, so this hook just asks for a short
 * wrap-up instead of a full redo. Without this, PlanOrchestrator.step() sees `!runResult.success`
 * (stopReason !== "final_answer") and pauses the phase as "LLM turn incomplete" even when real tool
 * work already succeeded earlier in the same turn — mirrors createEmptyResponseRecoveryHook's bounded
 * retry pattern, keyed on a distinct continuation kind so the two hooks' budgets never interfere.
 */
export function createIncompleteResponseRecoveryHook(): ConnectHook<StopContext> {
  return {
    id: "incomplete-response-recovery",
    event: "stop",
    async run(ctx: StopContext): Promise<HookResult | undefined> {
      if (ctx.stopReason !== "incomplete") return undefined;
      if (!ctx.settings.hooks.sessionRecovery.incompleteResponseRecovery.enabled) return undefined;
      const previousAttempt = ctx.continuation?.kind === "incomplete_truncation"
        ? ctx.continuation.attempt
        : recoveryAttempt(ctx.prompt);
      if (previousAttempt >= MAX_RECOVERY_RETRIES) return undefined;
      const attempt = previousAttempt + 1;
      const prompt =
        `${RECOVERY_PREFIX} attempt ${attempt}/${MAX_RECOVERY_RETRIES}: Your previous response was cut off ` +
        "before finishing (a length/token limit truncated it, not a mistake). Do NOT repeat or regenerate " +
        "work already shown above (e.g. a long file listing). Provide a SHORT final wrap-up now to complete this turn.";
      return {
        inject: prompt,
        continuation: {
          kind: "incomplete_truncation",
          prompt,
          attempt,
          maxAttempts: MAX_RECOVERY_RETRIES,
        },
      };
    },
  };
}

/**
 * Plan 102 (F-4): mirrors EmptyResponseRecoveryHook's recoveryAttempt fallback. The structured
 * continuation is the primary source of truth, but a host (e.g. the CLI's no-progress recovery
 * loop) can drop it for one iteration in favor of its own recovery prompt — without this fallback
 * the attempt counter would silently reset to 0 and the hook's own 3-attempt budget would no longer
 * bound the retry (only the host's separate maxAutoContinues cap would). Parsing the attempt number
 * back out of the prior recovery prompt keeps the budget intact even when the continuation is lost.
 */
function recoveryAttempt(prompt: string): number {
  const match = prompt.trim().match(/^\[Incomplete Response Recovery\]\s+attempt\s+(\d+)\/\d+:/i);
  return match ? Number.parseInt(match[1], 10) || 0 : 0;
}

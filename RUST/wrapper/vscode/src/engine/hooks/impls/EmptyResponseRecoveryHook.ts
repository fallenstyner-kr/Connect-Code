import type { ConnectHook, StopContext, HookResult } from "../types.js";

const MAX_RECOVERY_RETRIES = 3;
const RECOVERY_PREFIX = "[Empty Response Recovery]";

export function createEmptyResponseRecoveryHook(): ConnectHook<StopContext> {
  return {
    id: "empty-response-recovery",
    event: "stop",
    async run(ctx: StopContext): Promise<HookResult | undefined> {
      if (ctx.stopReason !== "final_answer") return undefined;
      if (!ctx.settings.hooks.sessionRecovery.emptyResponseRecovery.enabled) return undefined;
      if (ctx.text.trim().length > 0) return undefined;
      const previousAttempt = ctx.continuation?.kind === "empty_response"
        ? ctx.continuation.attempt
        : recoveryAttempt(ctx.prompt);
      if (previousAttempt >= MAX_RECOVERY_RETRIES) return undefined;
      const attempt = previousAttempt + 1;
      const prompt =
        `${RECOVERY_PREFIX} attempt ${attempt}/${MAX_RECOVERY_RETRIES}: Your last response was empty. ` +
        "Continue once and provide a complete final response to finish the task.";
      return {
        inject: prompt,
        continuation: {
          kind: "empty_response",
          prompt,
          attempt,
          maxAttempts: MAX_RECOVERY_RETRIES,
        },
      };
    },
  };
}

function recoveryAttempt(prompt: string): number {
  const match = prompt.trim().match(/^\[Empty Response Recovery\]\s+attempt\s+(\d+)\/\d+:/i);
  if (match) return Number.parseInt(match[1], 10) || 0;
  // Treat the legacy unnumbered recovery prompt as the first attempt so sessions created by an
  // older version are still bounded after upgrade.
  return prompt.trim().startsWith(RECOVERY_PREFIX) ? 1 : 0;
}

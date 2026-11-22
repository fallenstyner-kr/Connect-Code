import type { ClassifiedFailure } from "./FailureKind.js";

export interface RecoveryRecipe {
  tool?: string;
  errorSummary: string;
}

export function recoveryRecipeForFailure(failure: ClassifiedFailure): RecoveryRecipe {
  switch (failure.kind) {
    case "timeout":
      return { errorSummary: "Provider request timed out. Retrying once may recover; if it repeats, lower max tokens or increase requestTimeout." };
    case "rate_limit":
      return { errorSummary: "Provider rate limit encountered. Retrying may recover after provider-side backoff." };
    case "network":
      return { errorSummary: "Transient network/provider transport failure. Check local server health if retries continue to fail." };
    case "provider":
      return { errorSummary: "Provider/backend failure detected. Retry attempted — if this repeats, check backend health." };
    case "permission":
      return { errorSummary: "Permission is required before continuing. Approve, deny, or adjust permission mode." };
    case "input":
      return { errorSummary: "User input is required before continuing. Answer the pending question to resume." };
    default:
      return { errorSummary: failure.message };
  }
}

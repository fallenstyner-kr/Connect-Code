/**
 * Plan 122 §5.7 — parent-drive recovery ledger. Plan 119's {@link PhaseRecoveryState} bounds ONE
 * phase; this accumulates every retry/recovery signal across a whole DRIVE (a CLI prompt loop or an
 * Autopilot pipeline: the initial run + auto-continues + verifier retries +, later, phase and router
 * retries) in one place so a single root cause cannot be independently re-driven by several loops each
 * unaware of the others' spend.
 *
 * §6.4 rollout: the ledger ships in SHADOW mode first — it only COUNTS, `exhausted()` always returns
 * false, and no existing recovery is blocked. Enforcement (`mode: "enforce"` + a budget) is opt-in and
 * turned on only after a release of shadow data has shown safe caps.
 */
import type { RuntimeSummary } from "./MessageTypes.js";

export type DriveRecoveryKind =
  | "providerRequests"
  | "idleAborts"
  | "networkRetries"
  | "toolProtocolRepairs"
  | "continuations"
  | "noToolRetries"
  | "phaseRetries"
  | "verificationRetries"
  | "routerCandidates";

export const DRIVE_RECOVERY_KINDS: readonly DriveRecoveryKind[] = [
  "providerRequests",
  "idleAborts",
  "networkRetries",
  "toolProtocolRepairs",
  "continuations",
  "noToolRetries",
  "phaseRetries",
  "verificationRetries",
  "routerCandidates",
];

export type DriveRecoveryBudget = Partial<Record<DriveRecoveryKind, number>>;
export type DriveRecoveryCounts = Record<DriveRecoveryKind, number>;

function zeroCounts(): DriveRecoveryCounts {
  return {
    providerRequests: 0,
    idleAborts: 0,
    networkRetries: 0,
    toolProtocolRepairs: 0,
    continuations: 0,
    noToolRetries: 0,
    phaseRetries: 0,
    verificationRetries: 0,
    routerCandidates: 0,
  };
}

export class DriveRecoveryLedger {
  private readonly counts: DriveRecoveryCounts = zeroCounts();

  constructor(
    private readonly mode: "shadow" | "enforce" = "shadow",
    private readonly budget: DriveRecoveryBudget = {},
  ) {}

  /** Add `n` (>= 0) to a counter. */
  record(kind: DriveRecoveryKind, n = 1): void {
    if (n <= 0) return;
    this.counts[kind] += n;
  }

  get(kind: DriveRecoveryKind): number {
    return this.counts[kind];
  }

  /** Remaining budget for a kind, or undefined when no cap is configured for it. Never negative. */
  remaining(kind: DriveRecoveryKind): number | undefined {
    const cap = this.budget[kind];
    if (cap === undefined) return undefined;
    return Math.max(0, cap - this.counts[kind]);
  }

  /**
   * Whether a kind's budget is already spent. In SHADOW mode this is always false (the ledger never
   * blocks an existing recovery — §6.4); in ENFORCE mode it is true once the count meets/exceeds the
   * cap. A kind with no cap is never exhausted.
   */
  exhausted(kind: DriveRecoveryKind): boolean {
    if (this.mode !== "enforce") return false;
    const cap = this.budget[kind];
    return cap !== undefined && this.counts[kind] >= cap;
  }

  /** True once ANY configured budget is exhausted (enforce mode only). */
  anyExhausted(): boolean {
    return DRIVE_RECOVERY_KINDS.some((kind) => this.exhausted(kind));
  }

  snapshot(): DriveRecoveryCounts {
    return { ...this.counts };
  }

  /**
   * §5.7: human-readable breakdown of the non-zero counters for the `paused(retry-budget)` message and
   * the drive-end execution-log line. Empty string when nothing was recorded, so callers can skip
   * logging a drive that needed no recovery at all.
   */
  breakdown(): string {
    return DRIVE_RECOVERY_KINDS.filter((kind) => this.counts[kind] > 0)
      .map((kind) => `${kind}=${this.counts[kind]}`)
      .join(" ");
  }
}

/**
 * §5.7 (shadow): fold one completed run's diagnostic into the drive ledger. Every run counts as at
 * least one provider request; a run that ended on a classified failure also adds the matching
 * retry-cause bucket so the drive breakdown shows WHY recovery happened, not only that it did. This is
 * approximate shadow accounting (the diagnostic reflects the run's LAST attempt), sufficient to
 * collect the §6.4 pre-enforcement data.
 */
export function recordDriveRun(ledger: DriveRecoveryLedger, summary: RuntimeSummary): void {
  ledger.record("providerRequests", Math.max(1, summary.diagnostic?.providerAttempts ?? 0));
  // Plan 123 F-05/F-06: real production count of malformed tool-call repairs this run injected
  // (ConversationRuntime's `tool-call-error` handling), not a placeholder — previously this bucket
  // had no production caller at all.
  ledger.record("toolProtocolRepairs", summary.diagnostic?.toolProtocolRepairs ?? 0);
  // Plan 123 F-05: real production count of Smart Router candidate failovers this run
  // (SmartRoutingProvider), likewise previously unwired.
  ledger.record("routerCandidates", summary.diagnostic?.routerCandidates ?? 0);
  switch (summary.diagnostic?.failureKind) {
    case "timeout":
      ledger.record("idleAborts");
      break;
    case "network":
      ledger.record("networkRetries");
      break;
    case "no-tool":
    case "empty":
      ledger.record("noToolRetries");
      break;
    default:
      break;
  }
}

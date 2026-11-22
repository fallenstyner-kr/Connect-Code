import { evaluateCapability } from "./AvailabilityEvaluator.js";
import { scoreCapability } from "./RouterScoring.js";
import type { CapabilityContext, ToolCapabilityManifestV1 } from "./types.js";

/**
 * Route lifecycle for one plan step (GUI_Plan 39 §10.3–10.6).
 *
 * `RouterScoring` answers "which candidate scores highest right now". That is
 * not enough to run a step, because the interesting cases are the ones where
 * the best candidate fails and something has to decide what happens next. Left
 * to a retry loop, "something" becomes "try the next most powerful tool", and a
 * permission the user just denied gets routed around by a tool with broader
 * reach. §10.5 is explicit that this must not happen, so the escalation rules
 * live here rather than at each call site.
 *
 * Everything is bounded: attempts per step, failures per capability, total
 * candidate switches. A router that can loop is a router that can bill a user
 * indefinitely for the same failing step.
 */

export type RouteExclusionReason =
  | "unavailable"
  | "remote-not-allowed"
  | "requires-cancellation"
  | "unsafe-retry"
  | "interactive-only"
  | "missing-required-capability"
  | "already-failed";

export interface RouteConstraints {
  /** The step will send data off the machine. */
  remoteData?: boolean;
  /** The caller must be able to cancel — a scheduled or long-running step. */
  cancellationRequired?: boolean;
  /** This is a retry, so a non-idempotent capability needs an idempotency key. */
  isRetry?: boolean;
  idempotencyKey?: string;
  /** No user is present to answer a question or an approval. */
  background?: boolean;
  family?: ToolCapabilityManifestV1["routing"]["family"];
}

export interface RouteCandidateView {
  capabilityId: string;
  score?: number;
  available: boolean;
  excludedReason?: RouteExclusionReason;
}

export interface RouteDecisionV1 {
  routeId: string;
  runId: string;
  planId: string;
  stepId: string;
  capabilitySnapshotRevision: number;
  selectedCapabilityId?: string;
  candidates: RouteCandidateView[];
  explanationCode: string;
  requiresApproval: boolean;
  requiresQuestion: boolean;
  fallbackCapabilityIds: string[];
  attempt: number;
  createdAt: string;
}

/** §10.6 budgets. Exceeding any of them ends the step rather than trying again. */
export const ROUTE_LIMITS = {
  maxAttemptsPerStep: 3,
  maxFailuresPerCapability: 2,
  maxCandidateSwitches: 4,
} as const;

export type RouteFailureKind =
  | "input-invalid"
  | "network-timeout"
  | "runtime-unhealthy"
  | "permission-denied"
  | "transfer-denied"
  | "mutation-uncertain"
  | "selector-failed";

export interface RouteFailure {
  capabilityId: string;
  kind: RouteFailureKind;
}

export class RouteBudgetExceeded extends Error {
  constructor(readonly code: "CAPABILITY_ROUTE_LOOP" | "CAPABILITY_ROUTE_UNAVAILABLE", readonly detail: string) {
    super(`${code}: ${detail}`);
    this.name = "RouteBudgetExceeded";
  }
}

export interface RouterSessionInput {
  runId: string;
  planId: string;
  stepId: string;
  manifests: readonly ToolCapabilityManifestV1[];
  context: CapabilityContext;
  constraints?: RouteConstraints;
  /** Injected so a decision is reproducible in tests. */
  now?: () => string;
  routeIdFactory?: (attempt: number) => string;
}

/**
 * One step's routing history.
 *
 * Stateful on purpose: the budgets in §10.6 are per step, and a stateless
 * function would have to be handed its own history by every caller — which is
 * exactly the bookkeeping a caller under time pressure gets wrong.
 */
export class CapabilityRouterSession {
  private attempt = 0;
  private switches = 0;
  private lastSelected?: string;
  private readonly failures = new Map<string, number>();
  private readonly terminallyDenied = new Set<string>();

  constructor(private readonly input: RouterSessionInput) {}

  /** Capabilities excluded for the rest of this step, with the reason. */
  get deniedCapabilityIds(): string[] {
    return [...this.terminallyDenied].sort();
  }

  next(): RouteDecisionV1 {
    if (this.attempt >= ROUTE_LIMITS.maxAttemptsPerStep) {
      throw new RouteBudgetExceeded("CAPABILITY_ROUTE_LOOP", `step exceeded ${ROUTE_LIMITS.maxAttemptsPerStep} route attempts`);
    }
    this.attempt += 1;

    const { manifests, context, constraints = {} } = this.input;
    const evaluated = manifests
      .filter((manifest) => !constraints.family || manifest.routing.family === constraints.family)
      .map((manifest) => this.evaluate(manifest, constraints));

    const viable = evaluated
      .filter((entry) => entry.view.excludedReason === undefined)
      .sort((a, b) => b.view.score! - a.view.score! || a.view.capabilityId.localeCompare(b.view.capabilityId));

    const selected = viable[0]?.manifest;
    if (selected && this.lastSelected && selected.id !== this.lastSelected) {
      this.switches += 1;
      if (this.switches > ROUTE_LIMITS.maxCandidateSwitches) {
        throw new RouteBudgetExceeded("CAPABILITY_ROUTE_LOOP", `step exceeded ${ROUTE_LIMITS.maxCandidateSwitches} candidate switches`);
      }
    }
    if (selected) this.lastSelected = selected.id;

    const now = this.input.now?.() ?? new Date().toISOString();
    return {
      routeId: this.input.routeIdFactory?.(this.attempt) ?? `route_${this.input.stepId}_${this.attempt}`,
      runId: this.input.runId,
      planId: this.input.planId,
      stepId: this.input.stepId,
      capabilitySnapshotRevision: context.snapshotRevision ?? 0,
      selectedCapabilityId: selected?.id,
      candidates: evaluated.map((entry) => entry.view),
      // A formal code, not free text and never the model's reasoning: §10.4
      // forbids storing chain-of-thought, and a code is what the audit log and
      // the UI can both key off.
      explanationCode: selected ? "ROUTE_SELECTED_BY_SAFETY_SCORE" : "CAPABILITY_ROUTE_UNAVAILABLE",
      requiresApproval: selected ? selected.approval.required === "always" || selected.approval.externalTransferApproval === "explicit" : false,
      requiresQuestion: !selected,
      fallbackCapabilityIds: viable.slice(1).map((entry) => entry.manifest.id),
      attempt: this.attempt,
      createdAt: now,
    };
  }

  /**
   * Records an outcome and says whether another route may be attempted.
   *
   * The refusals are the point:
   *
   * - `permission-denied` and `transfer-denied` end the step. Re-routing after
   *   a denial is escalation dressed up as a fallback — the user said no to the
   *   *action*, not to one implementation of it.
   * - `mutation-uncertain` ends the step because a second attempt could apply
   *   the same change twice. Reconciliation is a human decision.
   * - `selector-failed` (a browser DOM miss) does not open Computer Use; §13.3
   *   requires a fresh, separately approved route for that.
   */
  recordFailure(failure: RouteFailure): { canRetry: boolean; reason: string } {
    const count = (this.failures.get(failure.capabilityId) ?? 0) + 1;
    this.failures.set(failure.capabilityId, count);

    if (failure.kind === "permission-denied" || failure.kind === "transfer-denied") {
      this.terminallyDenied.add(failure.capabilityId);
      return { canRetry: false, reason: "denied-not-rerouted" };
    }
    if (failure.kind === "mutation-uncertain") {
      this.terminallyDenied.add(failure.capabilityId);
      return { canRetry: false, reason: "mutation-uncertain-needs-reconcile" };
    }
    if (failure.kind === "selector-failed") {
      this.terminallyDenied.add(failure.capabilityId);
      return { canRetry: false, reason: "no-automatic-computer-use-escalation" };
    }
    if (count >= ROUTE_LIMITS.maxFailuresPerCapability) {
      this.terminallyDenied.add(failure.capabilityId);
    }
    if (this.attempt >= ROUTE_LIMITS.maxAttemptsPerStep) return { canRetry: false, reason: "attempt-budget-exhausted" };
    return { canRetry: true, reason: count >= ROUTE_LIMITS.maxFailuresPerCapability ? "next-candidate" : "same-candidate" };
  }

  private evaluate(manifest: ToolCapabilityManifestV1, constraints: RouteConstraints): { manifest: ToolCapabilityManifestV1; view: RouteCandidateView } {
    const availability = evaluateCapability(manifest, this.input.context);
    const view: RouteCandidateView = { capabilityId: manifest.id, available: availability.available };

    const exclude = (reason: RouteExclusionReason) => ({ manifest, view: { ...view, excludedReason: reason } });

    if (this.terminallyDenied.has(manifest.id)) return exclude("already-failed");
    if (!availability.available) return exclude("unavailable");
    if (constraints.remoteData && !manifest.scope.remoteAllowed) return exclude("remote-not-allowed");
    if (constraints.cancellationRequired && !manifest.runtime.supportsCancellation) return exclude("requires-cancellation");
    // §10.3: a retry of a non-idempotent capability without a key could apply
    // the same remote mutation twice.
    if (constraints.isRetry && manifest.runtime.idempotency === "unsafe" && !constraints.idempotencyKey) return exclude("unsafe-retry");
    // A background run has nobody to answer an approval prompt, so a capability
    // that always needs one would stall rather than fail.
    if (constraints.background && manifest.approval.required === "always") return exclude("interactive-only");
    if (manifest.routing.requiresCapabilities?.some((id) => !this.isSatisfied(id))) return exclude("missing-required-capability");

    return { manifest, view: { ...view, score: scoreCapability(manifest) } };
  }

  private isSatisfied(capabilityId: string): boolean {
    const dependency = this.input.manifests.find((manifest) => manifest.id === capabilityId);
    return !!dependency && evaluateCapability(dependency, this.input.context).available;
  }
}

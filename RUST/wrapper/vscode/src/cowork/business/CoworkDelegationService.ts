/**
 * Scope and lifecycle rules for Cowork sub-agents (GUI_Plan 39 P1-02, §9.2–9.3).
 *
 * A delegated child is a second agent running against the same project, so the
 * only question that matters is what it is allowed to touch. The answer is
 * never "what the child asked for" — a child that could name its own
 * capabilities would be a way for a model to widen its own permissions by
 * spawning something. The child receives the *intersection* of what the parent
 * holds and what it requested, and the request can only ever narrow it.
 *
 * Lifecycle is here for the same reason: §9.3 requires a parent cancel to reach
 * every child, and a cancel that is reported as succeeding while a child keeps
 * running is worse than one that fails honestly.
 */

export type DelegateState =
  | "created"
  | "queued"
  | "running"
  | "waiting-approval"
  | "waiting-question"
  | "completed"
  | "failed"
  | "cancelled"
  | "timed-out";

export interface CoworkDelegateInputV1 {
  parentTaskId: string;
  parentPlanId: string;
  stepId: string;
  title: string;
  objective: string;
  readArtifactIds: string[];
  proposalArtifactIds: string[];
  allowedCapabilityIds: string[];
  dependsOn?: string[];
  timeoutMs: number;
}

export interface ParentScope {
  taskId: string;
  planId: string;
  capabilityIds: readonly string[];
  readArtifactIds: readonly string[];
  proposalArtifactIds: readonly string[];
  maxSubAgentsPerTask: number;
  /** Project-wide concurrency, which the child count must also respect. */
  remainingProjectSlots: number;
}

export type DelegateRejection =
  | "DELEGATE_SCOPE_VIOLATION"
  | "DELEGATE_PARENT_MISMATCH"
  | "DELEGATE_LIMIT_REACHED"
  | "DELEGATE_WRITE_CONFLICT"
  | "DELEGATE_TIMEOUT_INVALID"
  | "DELEGATE_NO_CAPABILITY";

export class DelegateScopeError extends Error {
  constructor(readonly code: DelegateRejection, readonly detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "DelegateScopeError";
  }
}

export interface ResolvedDelegateScope {
  childId: string;
  capabilityIds: string[];
  readArtifactIds: string[];
  proposalArtifactIds: string[];
  timeoutMs: number;
}

const MAX_DELEGATE_TIMEOUT_MS = 15 * 60 * 1000;

/**
 * Computes the child's effective scope, or refuses.
 *
 * Refuses rather than clamping when the child asks for something the parent
 * does not hold. Silently narrowing would let a model discover the boundary by
 * probing it, and would leave the child running a different job than the plan
 * says it is running.
 */
export function resolveDelegateScope(
  input: CoworkDelegateInputV1,
  parent: ParentScope,
  activeChildren: readonly { childId: string; proposalArtifactIds: readonly string[]; state: DelegateState }[],
  childIdFactory: () => string,
): ResolvedDelegateScope {
  if (input.parentTaskId !== parent.taskId || input.parentPlanId !== parent.planId) {
    throw new DelegateScopeError("DELEGATE_PARENT_MISMATCH");
  }
  if (!Number.isFinite(input.timeoutMs) || input.timeoutMs <= 0 || input.timeoutMs > MAX_DELEGATE_TIMEOUT_MS) {
    throw new DelegateScopeError("DELEGATE_TIMEOUT_INVALID");
  }

  const parentCapabilities = new Set(parent.capabilityIds);
  const escalated = input.allowedCapabilityIds.filter((id) => !parentCapabilities.has(id));
  if (escalated.length > 0) {
    // The ids are the app's own capability names, not user data, so naming them
    // is safe and makes the failure actionable.
    throw new DelegateScopeError("DELEGATE_SCOPE_VIOLATION", `capabilities outside parent scope: ${escalated.sort().join(", ")}`);
  }
  if (input.allowedCapabilityIds.length === 0) throw new DelegateScopeError("DELEGATE_NO_CAPABILITY");

  const parentReads = new Set(parent.readArtifactIds);
  const outOfScopeReads = input.readArtifactIds.filter((id) => !parentReads.has(id));
  if (outOfScopeReads.length > 0) throw new DelegateScopeError("DELEGATE_SCOPE_VIOLATION", "read artifacts outside parent scope");

  const parentProposals = new Set(parent.proposalArtifactIds);
  const outOfScopeWrites = input.proposalArtifactIds.filter((id) => !parentProposals.has(id));
  if (outOfScopeWrites.length > 0) throw new DelegateScopeError("DELEGATE_SCOPE_VIOLATION", "proposal artifacts outside parent scope");

  const live = activeChildren.filter((child) => OCCUPIES_SLOT.has(child.state));
  if (live.length >= parent.maxSubAgentsPerTask) throw new DelegateScopeError("DELEGATE_LIMIT_REACHED", "maxSubAgentsPerTask");
  if (parent.remainingProjectSlots <= 0) throw new DelegateScopeError("DELEGATE_LIMIT_REACHED", "project concurrency");

  // §9.2: two children proposing revisions to the same artifact in parallel
  // would race on the same optimistic version, and one of them would lose work
  // it had already spent tokens producing.
  const claimed = new Set(live.flatMap((child) => [...child.proposalArtifactIds]));
  const conflict = input.proposalArtifactIds.find((id) => claimed.has(id));
  if (conflict) throw new DelegateScopeError("DELEGATE_WRITE_CONFLICT", "another child already writes this artifact");

  return {
    childId: childIdFactory(),
    capabilityIds: [...input.allowedCapabilityIds].sort(),
    readArtifactIds: [...input.readArtifactIds].sort(),
    proposalArtifactIds: [...input.proposalArtifactIds].sort(),
    timeoutMs: input.timeoutMs,
  };
}

const OCCUPIES_SLOT: ReadonlySet<DelegateState> = new Set(["queued", "running", "waiting-approval", "waiting-question"]);
const TERMINAL: ReadonlySet<DelegateState> = new Set(["completed", "failed", "cancelled", "timed-out"]);

export function isDelegateTerminal(state: DelegateState): boolean {
  return TERMINAL.has(state);
}

export interface CancellationOutcome {
  childId: string;
  state: DelegateState;
  /** False when the child did not acknowledge; the parent gets a blocker, not a clean cancel. */
  acknowledged: boolean;
}

export interface FanOutResult {
  outcomes: CancellationOutcome[];
  /** Set when at least one child could not be recovered (§9.3). */
  blocker?: "cancellation-incomplete";
}

/**
 * Propagates a parent cancel to every child.
 *
 * A child that does not acknowledge is reported as `acknowledged: false` and
 * raises `cancellation-incomplete`. §0.2(8) forbids answering a cancel with
 * success while the work continues — that is how a user ends up paying for
 * tokens on a task they stopped.
 */
export function cancelChildren(
  children: readonly { childId: string; state: DelegateState }[],
  acknowledge: (childId: string) => boolean,
): FanOutResult {
  const outcomes: CancellationOutcome[] = [];
  for (const child of children) {
    if (isDelegateTerminal(child.state)) {
      outcomes.push({ childId: child.childId, state: child.state, acknowledged: true });
      continue;
    }
    const acknowledged = acknowledge(child.childId);
    outcomes.push({ childId: child.childId, state: acknowledged ? "cancelled" : child.state, acknowledged });
  }
  return outcomes.some((outcome) => !outcome.acknowledged)
    ? { outcomes, blocker: "cancellation-incomplete" }
    : { outcomes };
}

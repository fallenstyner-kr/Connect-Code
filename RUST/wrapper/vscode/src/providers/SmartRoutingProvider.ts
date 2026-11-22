/** 로그 계약: 추가한 reasoning scope/identity 조회는 계측·영속 쓰기 없음. 기존 라우터 진단 이벤트는 유지하며 캐시 본문·인증값을 추가하지 않는다. */
import type { ILLMProvider, ProviderStreamEvent, ProviderStreamRequest } from "./types.js";
import { classifyFailure } from "../engine/runtime/FailureKind.js";

/**
 * Plan 121 §3.4 (Plan 120 §6.1): stable per-candidate identity. `providerConfigDigest` is the same
 * digest {@link ../engine/runtime/ContextWindowRegistry} keys learned window bounds by, so a
 * `prepareForCandidate` recipient can look up / observe a per-candidate adaptive bound (§3.5) and
 * attribute per-candidate usage (§3.2) without the router itself depending on either subsystem.
 */
export interface CandidateDescriptor {
  profileId: string;
  engine: string;
  effectiveModel: string;
  providerConfigDigest: string;
}

/**
 * Plan 131 CR-04: request-shape capability identity. Engine + endpoint/model digest + the effective
 * model the router will actually send. NOTE the digest alone is computed from the profile's CONFIGURED
 * model, so two candidates can share a digest yet be sent different effective models — including
 * effectiveModel keeps "same key" meaning "same request shape". Absent for legacy descriptor-less
 * candidates, whose equivalence cannot be proven and which therefore stay terminal.
 */
function capabilityKeyOf(candidate: SmartRoutingCandidate): string | undefined {
  const d = candidate.descriptor;
  return d ? `${d.providerConfigDigest}|${d.engine}|${d.effectiveModel}` : undefined;
}

export interface SmartRoutingCandidate {
  profileId: string;
  label: string;
  create(): Promise<ILLMProvider>;
  /** Optional stable identity (§3.4). Absent for legacy callers; the router carries it through. */
  descriptor?: CandidateDescriptor;
}

/**
 * Plan 121 §3.4: context handed to `prepareForCandidate` exactly once per candidate whose provider
 * was created, BEFORE that provider streams. The recipient is a caller-owned closure, so §3.5
 * (adaptive window registry) and §3.2 (usage ledger) integration lives in the caller's scope rather
 * than being wired into the router.
 */
export interface PrepareCandidateContext {
  descriptor?: CandidateDescriptor;
  directProvider: ILLMProvider;
  /** 0-based position of this candidate among the attempts made in THIS stream() call. */
  attemptIndex: number;
  request: ProviderStreamRequest;
}

export interface SmartRoutingOptions {
  /** Invoked once per candidate whose provider was created, before it streams (§3.4). */
  prepareForCandidate?: (context: PrepareCandidateContext) => void;
  /**
   * Plan 122 §5.9: caller-supplied predicate (registry-backed) marking a candidate as having a
   * known-good learned window bound. Before any selection is committed, the router tries known-good
   * candidates first (stable within each group). The router stays registry-agnostic — the caller owns
   * the {@link ../engine/runtime/ContextWindowRegistry} lookup and passes only the verdict.
   */
  knownGood?: (descriptor: CandidateDescriptor) => boolean;
}

export interface SmartRoutingEvent {
  profileId: string;
  label: string;
  action: "selected" | "failed";
  message: string;
}

/**
 * Plan 123 F-05: a provider that can report how many times it had to fail over to an alternate
 * candidate. {@link SmartRoutingProvider} implements it; the runtime folds the count into
 * `RuntimeAttemptDiagnostic.routerCandidates` so `DriveRecoveryLedger` can finally attribute real
 * router-failover recovery signals (previously this counter had no production source at all).
 */
export interface RouterFailoverSource {
  /** Router-failover count accumulated since the last call, resetting it to 0. */
  consumeRouterFailovers(): number;
}

/** Plan 123 F-05: type guard for {@link RouterFailoverSource} (the top-level provider is a plain
 * direct/coordinated provider when Smart Router is disabled, so this is often false). */
export function isRouterFailoverSource(value: unknown): value is RouterFailoverSource {
  return typeof (value as RouterFailoverSource | undefined)?.consumeRouterFailovers === "function";
}

const MAX_DIAGNOSTIC_EVENTS = 100;

export class SmartRoutingProvider implements ILLMProvider, RouterFailoverSource {
  readonly id = "smart-router";
  readonly defaultModel: string;
  private selected?: ILLMProvider;
  private selectedProfileId?: string;
  private readonly events: SmartRoutingEvent[] = [];
  /** Plan 123 F-05: failovers (create/prepare/stream failures that moved to another candidate) since
   * the last {@link consumeRouterFailovers}. The runtime consumes this once per `run()`. */
  private failoverCount = 0;

  constructor(private readonly candidates: SmartRoutingCandidate[], private readonly options: SmartRoutingOptions = {}) {
    if (candidates.length === 0) throw new Error("Smart router requires at least one candidate profile.");
    this.defaultModel = candidates[0].label;
  }

  diagnostics(): SmartRoutingEvent[] {
    return [...this.events];
  }

  reasoningEchoScope(model?: string): string | undefined {
    return this.selected?.reasoningEchoScope?.(this.selected.defaultModel || model);
  }
  reasoningEchoIdentity(model?: string): string | undefined {
    return this.selected?.reasoningEchoIdentity?.(this.selected.defaultModel || model);
  }

  /** Plan 123 F-05: number of candidate failovers since the last call, then reset. */
  consumeRouterFailovers(): number {
    const count = this.failoverCount;
    this.failoverCount = 0;
    return count;
  }

  private recordEvent(event: SmartRoutingEvent): void {
    this.events.push(event);
    if (this.events.length > MAX_DIAGNOSTIC_EVENTS) {
      this.events.splice(0, this.events.length - MAX_DIAGNOSTIC_EVENTS);
    }
  }

  async listModels(): Promise<string[]> {
    const provider = await this.select("listModels");
    return provider.listModels();
  }

  async *stream(request: ProviderStreamRequest): AsyncIterable<ProviderStreamEvent> {
    let lastError: unknown;
    let attemptIndex = -1;
    let incompatibleCapabilityKey: string | undefined;
    let incompatibleFailoverUsed = false;
    let incompatibleTargetCapabilityKey: string | undefined;
    // Plan 131 CR-04: the ordered list is fixed once for the whole request. `orderedCandidates()`
    // invalidates its own cache on every failure, so re-deriving it mid-loop could hand the lookahead
    // below a different array than the one being iterated.
    const ordered = this.orderedCandidates();
    for (let position = 0; position < ordered.length; position += 1) {
      const candidate = ordered[position];
      const capabilityKey = capabilityKeyOf(candidate);
      if (incompatibleCapabilityKey && incompatibleTargetCapabilityKey) throw lastError ?? new Error("Smart router: incompatible capability retry exhausted.");
      if (incompatibleCapabilityKey && capabilityKey === incompatibleCapabilityKey) continue;
      if (incompatibleCapabilityKey && !capabilityKey) continue;
      if (incompatibleCapabilityKey && capabilityKey) incompatibleTargetCapabilityKey = capabilityKey;
      attemptIndex += 1;
      // F-10 (Plan 119): once the caller's own abort signal has fired, this request is over — never
      // spend it on another candidate. An abort is a terminal outcome for the request, not a
      // per-candidate failure to fail over from.
      if (request.abortSignal?.aborted) throw lastError ?? new Error("Smart router: request aborted.");
      let provider: ILLMProvider;
      try {
        provider = await candidate.create();
      } catch (error) {
        lastError = error;
        this.failoverCount += 1; // Plan 123 F-05: a candidate we could not even create is a failover.
        this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "failed", message: error instanceof Error ? error.message : String(error) });
        continue;
      }
      // Plan 121 §3.4: exactly one prepare per candidate whose provider was created, before it
      // streams. A create() failure above skips it (no directProvider). Guarded so a throwing
      // callback degrades to a failover to the next candidate, never a crash.
      try {
        this.options.prepareForCandidate?.({ descriptor: candidate.descriptor, directProvider: provider, attemptIndex, request });
      } catch (error) {
        lastError = error;
        this.failoverCount += 1; // Plan 123 F-05: prepare threw → we fail over to the next candidate.
        this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "failed", message: `prepareForCandidate threw: ${error instanceof Error ? error.message : String(error)}` });
        continue;
      }
      // Defer committing the selection until the first event yields successfully,
      // so a concurrent call does not observe a broken provider as the active selection.
      let committed = false;
      let yieldedAny = false;
      // When the caller supplied a model from the first profile, a failover candidate may have
      // a different configured model. Use that candidate model when its descriptor is available;
      // candidates without descriptors retain the existing request unchanged.
      const candidateRequest = request.model && candidate.descriptor?.effectiveModel
        ? { ...request, model: candidate.descriptor.effectiveModel }
        : request;
      try {
        for await (const event of provider.stream(candidateRequest)) {
          if (!committed) {
            this.selected = provider;
            this.selectedProfileId = candidate.profileId;
            this._orderedCacheKey = undefined;
            this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "selected", message: "Selected for stream." });
            committed = true;
          }
          yieldedAny = true;
          yield event;
        }
        if (!committed) {
          this.selected = provider;
          this.selectedProfileId = candidate.profileId;
          this._orderedCacheKey = undefined;
          this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "selected", message: "Selected for stream (empty response)." });
        }
        return;
      } catch (error) {
        lastError = error;
        // Reset selection so the next call does not prefer this broken provider.
        this.selected = undefined;
        this.selectedProfileId = undefined;
        this._orderedCacheKey = undefined;
        if (yieldedAny) throw error;
        // F-10 (Plan 119): an abort/timeout is a terminal outcome for THIS request, not a reason to
        // retry against another candidate — the runtime's own deadline/idle-abort recovery already
        // owns retrying (bounded), and blind failover here would multiply a single-slot local
        // server's queue pressure by the candidate count. Only genuine connect/creation-shaped
        // failures (network, provider 5xx, etc.) are worth trying the next candidate for.
        const kind = classifyFailure(error, "smart-router").kind;
        // Plan 130 §12 (C-04): request_incompatible is a DETERMINISTIC request-shape rejection (e.g. a
        // forced tool_choice rejected in thinking mode — the per-candidate adapter already retried its
        // one-time downgrade before this propagated). The same request body would be rejected the same
        // way by every equivalent candidate, so failing over just amplifies one bad request across the
        // list. Treat it as terminal for this request like abort/timeout, not a connect-shaped failure.
        if (kind === "aborted" || kind === "timeout") throw error;
        if (kind === "request_incompatible") {
          if (!capabilityKey || incompatibleFailoverUsed) throw error;
          // Only a candidate we have NOT tried yet can rescue this request. Scanning the whole list
          // (including candidates already behind us) could "find" a different capability the loop can
          // never reach — we would then swallow the typed request_incompatible error and end with a
          // generic "exhausted candidates", losing the retry-later disposition Plan 130 C-02 depends on.
          const hasReachableDifferentCapability = ordered.slice(position + 1).some((other) => {
            const otherKey = capabilityKeyOf(other);
            return !!otherKey && otherKey !== capabilityKey;
          });
          if (!hasReachableDifferentCapability) throw error;
          incompatibleCapabilityKey = capabilityKey;
          incompatibleFailoverUsed = true;
          // Counted here because a reachable different-capability candidate is now guaranteed, so this
          // IS a real failover (Plan 131 CR-04 rule 7: never count a failover that does not happen).
          this.failoverCount += 1;
          this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "failed", message: error instanceof Error ? error.message : String(error) });
          continue;
        }
        this.failoverCount += 1; // Plan 123 F-05: a genuine connect/provider failure that fails over.
        this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "failed", message: error instanceof Error ? error.message : String(error) });
      }
    }
    throw new Error(`Smart router exhausted candidates: ${lastError instanceof Error ? lastError.message : String(lastError)}`, { cause: lastError });
  }

  private _orderedCache?: SmartRoutingCandidate[];
  private _orderedCacheKey?: string | null;

  private orderedCandidates(): SmartRoutingCandidate[] {
    const key = this.selectedProfileId ?? null;
    if (this._orderedCacheKey === key && this._orderedCache) return this._orderedCache;
    if (!this.selectedProfileId) {
      const ordered = this.knownGoodFirst(this.candidates);
      this._orderedCache = ordered;
      this._orderedCacheKey = null;
      return ordered;
    }
    const index = this.candidates.findIndex((candidate) => candidate.profileId === this.selectedProfileId);
    const ordered = index < 0 ? this.candidates : [this.candidates[index], ...this.candidates.slice(0, index), ...this.candidates.slice(index + 1)];
    this._orderedCache = ordered;
    this._orderedCacheKey = key;
    return ordered;
  }

  /**
   * Plan 122 §5.9: stably reorder so candidates the caller marks known-good (a learned window bound
   * exists for their descriptor) are attempted first. Stable within each group and a no-op when the
   * predicate is absent or every/no candidate qualifies, so the configured order is otherwise honored.
   */
  private knownGoodFirst(candidates: SmartRoutingCandidate[]): SmartRoutingCandidate[] {
    const knownGood = this.options.knownGood;
    if (!knownGood) return candidates;
    const good: SmartRoutingCandidate[] = [];
    const rest: SmartRoutingCandidate[] = [];
    for (const candidate of candidates) {
      (candidate.descriptor && knownGood(candidate.descriptor) ? good : rest).push(candidate);
    }
    if (good.length === 0 || rest.length === 0) return candidates;
    return [...good, ...rest];
  }

  private async select(action: string): Promise<ILLMProvider> {
    if (this.selected) return this.selected;
    let lastError: unknown;
    for (const candidate of this.candidates) {
      try {
        const provider = await candidate.create();
        this.selected = provider;
        this.selectedProfileId = candidate.profileId;
        this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "selected", message: `Selected for ${action}.` });
        return provider;
      } catch (error) {
        lastError = error;
        this.recordEvent({ profileId: candidate.profileId, label: candidate.label, action: "failed", message: error instanceof Error ? error.message : String(error) });
      }
    }
    throw new Error(`Smart router could not create any provider: ${lastError instanceof Error ? lastError.message : String(lastError)}`);
  }
}

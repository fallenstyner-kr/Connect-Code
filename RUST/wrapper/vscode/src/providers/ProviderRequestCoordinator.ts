/** 로그 계약: 추가한 reasoning scope/identity 조회는 계측·영속 쓰기 없음. 기존 coordinator activity/상태 이벤트 계약은 유지하며 캐시 본문·인증값을 기록하지 않는다. */
import { isIP } from "node:net";
import type { ILLMProvider, ProviderStreamEvent, ProviderStreamRequest } from "./types.js";

/**
 * Plan 122 §5.4 / §6.4 — SHADOW-mode provider request coordinator. This measures client-side
 * concurrency (how many `stream()` calls are simultaneously in flight against the same endpoint) and
 * queue/drain timing WITHOUT serializing anything: `begin()` never blocks. It exists so the audit can
 * finally answer "did this process ever send overlapping requests to one local backend?" — the
 * question RC-06/RC-11 could not answer after the fact because Autopilot internals were unlogged.
 *
 * IMPORTANT (§6.3 gate 5): `maxObservedInFlight` is a CLIENT-coordinator count. It proves the client
 * sent N overlapping requests; it does NOT prove the backend ran N generations concurrently (a server
 * with no cancel-ack could keep a cancelled generation alive independently). Real backend concurrency
 * is only knowable from a server that exposes metrics/cancel-ack. Do not report this number as a
 * backend guarantee.
 */
export interface ProviderRequestStats {
  capacityKey: string;
  currentInFlight: number;
  maxObservedInFlight: number;
  totalRequests: number;
}

interface Waiter {
  resolve: () => void;
  /** Plan 123 F-02: reject the parked acquire (Stop, timeout, or a `reset()` that must not orphan it)
   * instead of leaving its promise pending forever. */
  reject: (error: Error) => void;
}

interface KeyState {
  currentInFlight: number;
  maxObservedInFlight: number;
  totalRequests: number;
  /** Plan 122 §5.4 (serialize mode): resolvers for requests parked because the key is at capacity.
   * On `release` the slot is handed directly to the next waiter (no decrement) so the in-flight count
   * can never momentarily exceed `maxInFlight` between a decrement and the woken request re-entering. */
  waiters: Waiter[];
  /** Plan 122 §5.4 (drain): epoch-ms until which a newly-acquired slot must idle before streaming,
   * imposed after an aborted stream so a cancel-ack-less local backend gets a beat to wind the
   * generation down before the next request overlaps it. 0 = no cooldown pending. */
  quarantineUntil: number;
}

/** Plan 123 F-01/F-02: thrown when a parked `acquire()` is aborted, times out, or is orphaned by a
 * `reset()` — callers can catch this specifically instead of hanging or string-matching a plain Error. */
export class ProviderLaneAbortError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ProviderLaneAbortError";
  }
}

export class ProviderRequestCoordinator {
  private states = new Map<string, KeyState>();

  private ensure(capacityKey: string): KeyState {
    let state = this.states.get(capacityKey);
    if (!state) {
      state = { currentInFlight: 0, maxObservedInFlight: 0, totalRequests: 0, waiters: [], quarantineUntil: 0 };
      this.states.set(capacityKey, state);
    }
    return state;
  }

  private occupySlot(state: KeyState): void {
    state.currentInFlight += 1;
    state.totalRequests += 1;
    if (state.currentInFlight > state.maxObservedInFlight) state.maxObservedInFlight = state.currentInFlight;
  }

  /** Record that a request against `capacityKey` has started. Shadow mode: never blocks/serializes. */
  begin(capacityKey: string): void {
    this.occupySlot(this.ensure(capacityKey));
  }

  /** Record that a request against `capacityKey` has settled (completed, errored, or aborted+drained). */
  end(capacityKey: string): void {
    const state = this.states.get(capacityKey);
    if (!state) return;
    // Never go negative even if end() is called more than begin() (defensive — a decorator finally
    // block should call each exactly once, but a caller bug must not corrupt the gauge).
    state.currentInFlight = Math.max(0, state.currentInFlight - 1);
  }

  /**
   * Plan 122 §5.4 (serialize mode): take a slot for `capacityKey`, blocking until fewer than
   * `maxInFlight` requests are in flight. `maxInFlight = Infinity` degenerates to the non-blocking
   * shadow behavior. Every acquire must be paired with exactly one {@link release} (a decorator does
   * this in `finally`). This is the single acquisition layer (§6.3 gate 4): the main runtime, the
   * compactor's summarizer, and every Smart Router candidate all reach it through the same wrapped
   * provider, so they share one lane and cannot each hold an independent lock (no self-deadlock).
   *
   * Plan 123 F-01: `opts.signal` and `opts.timeoutMs` bound the wait — without them a parked acquire
   * behind a stuck in-flight request never settles even after the caller's Stop/deadline fires. On
   * abort/timeout the waiter is atomically removed from the queue and the promise rejects with
   * {@link ProviderLaneAbortError} instead of being silently dropped (which would leak the slot count).
   */
  async acquire(capacityKey: string, maxInFlight: number, opts?: { signal?: AbortSignal; timeoutMs?: number }): Promise<void> {
    const state = this.ensure(capacityKey);
    const signal = opts?.signal;
    if (state.currentInFlight < maxInFlight) {
      // A slot is free right now — grant it regardless of `signal`, matching the pre-existing
      // contract that an already-in-flight/immediately-completing request still runs (and, if
      // aborted, still imposes its post-abort quarantine in the caller's `finally`). Only a request
      // that must actually WAIT behind capacity needs the abort/timeout guard (Plan 123 F-01) — an
      // acquire that never has to queue was never the hang this fixes.
      this.occupySlot(state);
    } else {
      if (signal?.aborted) throw new ProviderLaneAbortError("acquire aborted before it started waiting");
      // At capacity: park until release() hands us the slot directly (it does NOT decrement, so the
      // count stays pinned at maxInFlight across the hand-off — no transient over-subscription).
      await this.waitForSlot(state, signal, opts?.timeoutMs);
      state.totalRequests += 1;
    }
    // Hold the slot through any pending post-abort cooldown so the next real request cannot overlap a
    // generation the backend may still be winding down. The slot stays occupied during the wait, which
    // preserves serialization (a further waiter cannot enter meanwhile). If the signal fires during the
    // cooldown, the slot we already hold must be released back rather than leaked.
    const cooldown = state.quarantineUntil - Date.now();
    if (cooldown > 0) {
      try {
        await this.waitCooldown(cooldown, signal);
      } catch (error) {
        this.release(capacityKey);
        throw error;
      }
    }
  }

  /** Park on `state.waiters` until `release()` hands off a slot, `signal` aborts, or `timeoutMs`
   * elapses. Abort/timeout atomically splices this waiter out of the array so `release()` can never
   * later hand a slot to an already-rejected waiter. */
  private waitForSlot(state: KeyState, signal: AbortSignal | undefined, timeoutMs: number | undefined): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const waiter: Waiter = {
        resolve: () => { cleanup(); resolve(); },
        reject: (error) => { cleanup(); reject(error); },
      };
      const cleanup = (): void => {
        if (timer) clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
      };
      const removeSelf = (): boolean => {
        const idx = state.waiters.indexOf(waiter);
        if (idx === -1) return false;
        state.waiters.splice(idx, 1);
        return true;
      };
      const onAbort = (): void => {
        if (removeSelf()) waiter.reject(new ProviderLaneAbortError("acquire aborted while waiting for a slot"));
      };
      state.waiters.push(waiter);
      if (signal) signal.addEventListener("abort", onAbort);
      if (timeoutMs !== undefined && timeoutMs > 0) {
        timer = setTimeout(() => {
          if (removeSelf()) waiter.reject(new ProviderLaneAbortError(`acquire timed out after ${timeoutMs}ms waiting for a slot`));
        }, timeoutMs);
        (timer as unknown as { unref?: () => void }).unref?.();
      }
    });
  }

  /** Wait out a post-abort quarantine cooldown, but let `signal` interrupt it early. */
  private waitCooldown(ms: number, signal: AbortSignal | undefined): Promise<void> {
    if (signal?.aborted) return Promise.reject(new ProviderLaneAbortError("acquire aborted during post-abort cooldown"));
    return new Promise<void>((resolve, reject) => {
      const cleanup = (): void => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
      };
      const onAbort = (): void => { cleanup(); reject(new ProviderLaneAbortError("acquire aborted during post-abort cooldown")); };
      const timer = setTimeout(() => { cleanup(); resolve(); }, ms);
      (timer as unknown as { unref?: () => void }).unref?.();
      if (signal) signal.addEventListener("abort", onAbort);
    });
  }

  /** Plan 122 §5.4 (drain): after an aborted stream, hold the lane for `cooldownMs` before the next
   * request may actually stream. Client-side only — it does not prove the backend stopped (§6.3 gate 5),
   * it just avoids immediately piling a new generation onto a cancel-ack-less server. */
  quarantine(capacityKey: string, cooldownMs: number): void {
    if (cooldownMs <= 0) return;
    const state = this.ensure(capacityKey);
    state.quarantineUntil = Math.max(state.quarantineUntil, Date.now() + cooldownMs);
  }

  /** Release a slot taken by {@link acquire}. If a request is parked, the slot is handed to it
   * directly; otherwise the in-flight count drops. */
  release(capacityKey: string): void {
    const state = this.states.get(capacityKey);
    if (!state) return;
    const next = state.waiters.shift();
    if (next) {
      next.resolve(); // hand off the still-occupied slot; the woken acquire() counts its own totalRequests
      return;
    }
    state.currentInFlight = Math.max(0, state.currentInFlight - 1);
  }

  /** Highest simultaneous in-flight count observed for a key (or across all keys when key omitted). */
  maxObservedInFlight(capacityKey?: string): number {
    if (capacityKey !== undefined) return this.states.get(capacityKey)?.maxObservedInFlight ?? 0;
    let max = 0;
    for (const state of this.states.values()) if (state.maxObservedInFlight > max) max = state.maxObservedInFlight;
    return max;
  }

  snapshot(): ProviderRequestStats[] {
    return [...this.states.entries()].map(([capacityKey, s]) => ({
      capacityKey,
      currentInFlight: s.currentInFlight,
      maxObservedInFlight: s.maxObservedInFlight,
      totalRequests: s.totalRequests,
    }));
  }

  /**
   * Plan 122 §5.8: one-line shadow summary of any endpoint that saw OVERLAPPING client requests
   * (`maxObservedInFlight >= 2`), or undefined when the process never overlapped. Explicitly labels the
   * count as client-observed so it is never mistaken for a backend concurrency guarantee (§6.3 gate 5).
   */
  describeOverlap(): string | undefined {
    const overlapped = this.snapshot().filter((s) => s.maxObservedInFlight >= 2);
    if (overlapped.length === 0) return undefined;
    return overlapped
      .map((s) => `${s.capacityKey}: client-observed maxInFlight=${s.maxObservedInFlight} over ${s.totalRequests} requests`)
      .join("; ");
  }

  /** Test/isolation helper — clears all measured state. Plan 123 F-02: any acquire still parked on a
   * waiter is explicitly rejected first (not just dropped), so a `reset()` mid-run (CLI/VSIX call this
   * between drives) can never leave a caller awaiting a promise that will now never resolve. */
  reset(): void {
    const now = Date.now();
    for (const [key, state] of this.states) {
      const waiters = state.waiters.splice(0, state.waiters.length);
      for (const waiter of waiters) waiter.reject(new ProviderLaneAbortError("coordinator reset while acquire was still waiting for a slot"));
      // Do not erase a state that still owns an active slot. The stream's
      // eventual finally/release must be able to decrement that same state;
      // otherwise a reset during an active local run creates a fresh state and
      // allows the next drive to overlap the old generation.
      if (state.currentInFlight > 0 || state.quarantineUntil > now) {
        state.maxObservedInFlight = 0;
        state.totalRequests = 0;
        state.quarantineUntil = Math.max(state.quarantineUntil, now + 250);
      } else {
        this.states.delete(key);
      }
    }
  }
}

/**
 * Process-shared coordinator. Provider instances (main runtime, the compactor's summarizer, and every
 * Smart Router candidate) are all created through `ProviderFactory.createDirectFromProfile`, so wrapping
 * that single point with {@link ShadowCoordinatedProvider} bound to this shared instance measures the
 * true per-endpoint client concurrency of the whole process (§6.3 gate 4 single acquisition point).
 */
export const sharedProviderRequestCoordinator = new ProviderRequestCoordinator();

/** Normalized capacity key for a provider endpoint: engine + endpoint origin (no credentials). */
export function providerCapacityKey(engine: string, baseUrl: string | undefined): string {
  const endpoint = (baseUrl ?? "").trim().replace(/\/+$/, "").toLowerCase();
  return `${engine}|${endpoint}`;
}

/**
 * Plan 122 §5.4 — transparent decorator that reports each `stream()` call's lifecycle to a
 * {@link ProviderRequestCoordinator} for shadow measurement. It changes NO behavior: events pass
 * through untouched and concurrency is never limited. `end()` runs in a `finally` so an aborted or
 * throwing stream still decrements the in-flight gauge.
 */
export class ShadowCoordinatedProvider implements ILLMProvider {
  constructor(
    private readonly base: ILLMProvider,
    private readonly capacityKey: string,
    private readonly coordinator: ProviderRequestCoordinator = sharedProviderRequestCoordinator,
  ) {}

  get id(): string {
    return this.base.id;
  }

  get defaultModel(): string {
    return this.base.defaultModel;
  }

  listModels(): Promise<string[]> {
    return this.base.listModels();
  }

  reasoningEchoScope(model?: string): string | undefined { return this.base.reasoningEchoScope?.(model); }
  reasoningEchoIdentity(model?: string): string | undefined { return this.base.reasoningEchoIdentity?.(model); }

  async *stream(request: ProviderStreamRequest): AsyncIterable<ProviderStreamEvent> {
    this.coordinator.begin(this.capacityKey);
    try {
      yield* this.base.stream(request);
    } finally {
      this.coordinator.end(this.capacityKey);
    }
  }
}

/**
 * Plan 122 §5.4 / §6.4 — ENFORCING lane decorator (opt-in canary for local endpoints). Unlike
 * {@link ShadowCoordinatedProvider}, this serializes: `stream()` acquires a slot for `capacityKey`
 * (blocking while `maxInFlight` are already in flight) and releases it in `finally` when the stream
 * settles — completes, errors, or the consumer stops iterating after an abort. Because the acquire is
 * the single point every request funnels through (main runtime, compactor summarizer, Smart Router
 * candidates), the client-observed `maxObservedInFlight` for the key can never exceed `maxInFlight`.
 *
 * IMPORTANT (§6.3 gate 5 / §5.4): the release fires when the CLIENT stops consuming; a backend without
 * cancel-ack may keep a cancelled generation alive after that. This enforces client-side serialization
 * only and must not be reported as a backend concurrency guarantee.
 */
export class CoordinatedProvider implements ILLMProvider {
  constructor(
    private readonly base: ILLMProvider,
    private readonly capacityKey: string,
    private readonly maxInFlight: number,
    private readonly coordinator: ProviderRequestCoordinator = sharedProviderRequestCoordinator,
    /** Post-abort cooldown before the lane admits the next request (§5.4 drain). */
    private readonly abortCooldownMs: number = 250,
    /** Maximum time a request may wait behind another local generation. */
    private readonly laneWaitTimeoutMs: number = 120_000,
  ) {}

  get id(): string {
    return this.base.id;
  }

  get defaultModel(): string {
    return this.base.defaultModel;
  }

  listModels(): Promise<string[]> {
    return this.base.listModels();
  }

  reasoningEchoScope(model?: string): string | undefined { return this.base.reasoningEchoScope?.(model); }
  reasoningEchoIdentity(model?: string): string | undefined { return this.base.reasoningEchoIdentity?.(model); }

  async *stream(request: ProviderStreamRequest): AsyncIterable<ProviderStreamEvent> {
    // Plan 123 F-01: bind the wait to the request's own AbortSignal so a Stop fired while parked
    // behind a stuck in-flight request unblocks this acquire instead of waiting forever.
    await this.coordinator.acquire(this.capacityKey, this.maxInFlight, {
      signal: request.abortSignal,
      timeoutMs: this.laneWaitTimeoutMs,
    });
    try {
      yield* this.base.stream(request);
    } finally {
      // §5.4 drain: if this stream was aborted (runtime deadline / user Stop), impose a short cooldown
      // before the lane admits the next request — a cancel-ack-less local backend may still be winding
      // the generation down. Natural completion releases the lane immediately.
      if (request.abortSignal?.aborted) this.coordinator.quarantine(this.capacityKey, this.abortCooldownMs);
      this.coordinator.release(this.capacityKey);
    }
  }
}

/**
 * Plan 122 §5.4 — treat an endpoint as a private/local backend (single-slot by default under the
 * opt-in canary). A missing base URL means the default local OpenAI-compatible server. Loopback and
 * RFC1918/link-local hosts are local; anything else (public DNS, remote API) is not.
 *
 * Plan 167 review (security L-3): the range test applies to **IP literals only**. A host *name* that merely starts like a
 * private address (`10.evil.example.com`, `192.168.1.1.nip.io`) is a public DNS name, and `*.localhost` names are not
 * guaranteed to resolve to loopback by every resolver — only `localhost` itself (a trailing dot allowed) is a local name.
 * The WHATWG URL parser already canonicalises IPv4 spellings (`127.1`, `2130706433`, `0177.0.0.1` → dotted) and brackets
 * IPv6 literals (`[::ffff:7f00:1]`), so this sees one form. Callers: the token-count probe gate
 * (`ServerCapabilityProbe.mayProbeTokenCounter`) and the opt-in local lane (`ProviderFactory`).
 */
export function isLocalProviderEndpoint(baseUrl: string | undefined): boolean {
  const raw = (baseUrl ?? "").trim();
  if (raw === "") return true; // default openai-compat local server
  let host: string;
  try {
    host = new URL(raw).hostname.toLowerCase();
  } catch {
    return false;
  }
  const literal = host.replace(/^\[|\]$/g, "");
  const family = isIP(literal);
  if (family === 4) return isPrivateIpv4(literal);
  if (family === 6) return isPrivateIpv6(literal);
  return host.replace(/\.$/, "") === "localhost";
}

/** 127.0.0.0/8 · RFC1918(10/8 · 172.16/12 · 192.168/16) · link-local 169.254/16. Input is a valid dotted IPv4. */
function isPrivateIpv4(address: string): boolean {
  const [a, b] = address.split(".").map(Number) as [number, number];
  return a === 127 || a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254);
}

/** `::1` · unique-local fc00::/7 · link-local fe80::/10 · an IPv4-mapped (`::ffff:a.b.c.d`) private IPv4. Input is a valid IPv6. */
function isPrivateIpv6(address: string): boolean {
  const groups = ipv6Groups(address);
  if (!groups) return false;
  if (groups.slice(0, 7).every((group) => group === 0) && groups[7] === 1) return true;
  if ((groups[0]! & 0xfe00) === 0xfc00 || (groups[0]! & 0xffc0) === 0xfe80) return true;
  if (groups.slice(0, 5).every((group) => group === 0) && groups[5] === 0xffff) {
    return isPrivateIpv4([groups[6]! >> 8, groups[6]! & 0xff, groups[7]! >> 8, groups[7]! & 0xff].join("."));
  }
  return false;
}

/** Eight 16-bit groups of a valid IPv6 address (`::` expanded, a dotted IPv4 tail converted). */
function ipv6Groups(address: string): number[] | undefined {
  const withoutZone = address.split("%")[0]!;
  const [head = "", tail] = withoutZone.split("::");
  const parse = (part: string): number[] => part.split(":").filter((piece) => piece !== "").flatMap((piece) => {
    if (piece.includes(".")) {
      const [a, b, c, d] = piece.split(".").map(Number) as [number, number, number, number];
      return [(a << 8) | b, (c << 8) | d];
    }
    return [parseInt(piece, 16)];
  });
  const front = parse(head);
  const back = tail === undefined ? [] : parse(tail);
  const groups = tail === undefined ? front : [...front, ...new Array<number>(8 - front.length - back.length).fill(0), ...back];
  return groups.length === 8 && groups.every((group) => Number.isInteger(group) && group >= 0 && group <= 0xffff) ? groups : undefined;
}

import type { RetrySettings } from "../../config/schema.js";
import { isServerUnreachable, type ClassifiedFailure } from "./FailureKind.js";

/** QA1029 T2: 닿지 못한 서버의 총 시도 수(첫 시도 + 빠른 재시도 2회)와 그 재시도의 대기 상한. */
export const UNREACHABLE_MAX_ATTEMPTS = 3;
export const UNREACHABLE_MAX_DELAY_MS = 1000;
/** QA1029 T2: 시간 초과의 총 시도 수 — 런타임의 첫 토큰 · 유휴 중단 복구 상한(`MAX_IDLE_ABORT_RECOVERIES` 2회)과 같은 재시도 2회. */
export const TIMEOUT_MAX_ATTEMPTS = 3;

export interface RetryDecision {
  retry: boolean;
  nextAttempt: number;
  message: string;
  delayMs?: number;
  /** Set when the delay is a server-mandated rate-limit wait (not exponential backoff). */
  rateLimitMode?: RateLimitWaitMode;
  /** 재시도할 때의 분모 — `retry` 사건에 그대로 싣는다 (2026-10-22 QA 후속, G-5(c)). */
  maxAttempts?: number;
}

/** Plan 56 §6: a long rate-limit wait classification. */
export type RateLimitWaitMode = "short-retry" | "long-wait" | "exceeds-max";

export interface RateLimitWaitDecision {
  mode: RateLimitWaitMode;
  waitMs: number;
  message: string;
}

/** Default boundary above which a rate-limit wait is treated as a "long wait" rather than a quick retry. */
export const LONG_WAIT_THRESHOLD_MS = 30000;

/**
 * Plan 56 §6 — classify a rate-limit wait. Short waits fall to the normal retry/backoff path; long
 * waits (> {@link LONG_WAIT_THRESHOLD_MS}) become a tracked `waiting_rate_limit` state; waits beyond
 * `maxWaitMs` exceed the budget and should fail-fast rather than block.
 */
export function classifyRateLimitWait(retryAfterMs: number, maxWaitMs = 300000): RateLimitWaitDecision {
  const waitMs = Math.max(0, Math.floor(retryAfterMs));
  if (waitMs > maxWaitMs) {
    return { mode: "exceeds-max", waitMs, message: `Rate-limit wait ${Math.round(waitMs / 1000)}s exceeds max ${Math.round(maxWaitMs / 1000)}s — fail-fast (do not block).` };
  }
  if (waitMs > LONG_WAIT_THRESHOLD_MS) {
    return { mode: "long-wait", waitMs, message: `Long rate-limit wait ${Math.round(waitMs / 1000)}s — record waiting_rate_limit and resume within budget.` };
  }
  return { mode: "short-retry", waitMs, message: `Short rate-limit wait ${Math.round(waitMs / 1000)}s — handled by normal retry/backoff.` };
}

export class RetryPolicy {
  private readonly maxAttempts: number;
  private readonly enabledForLLM: boolean;
  private readonly baseDelayMs: number;
  private readonly budgetMs: number | undefined;

  constructor(settings: RetrySettings) {
    this.maxAttempts = Math.max(1, Math.floor(settings.maxAttempts || 1));
    this.enabledForLLM = settings.enabledForLLM;
    // 유한한 수가 아니면 값이 없을 때와 같이 500 이다 — NaN 이면 backoff 가 NaN 이 되어 대기가 사라진다 (2026-10-21, ToolExecutor 와 같은 규칙).
    this.baseDelayMs = Number.isFinite(settings.baseDelayMs) ? Math.max(0, settings.baseDelayMs) : 500;
    this.budgetMs = settings.budgetMs !== undefined && settings.budgetMs > 0 ? settings.budgetMs : undefined;
  }

  decide(failure: ClassifiedFailure, currentAttempt: number, hadOutput: boolean, elapsedMs = 0): RetryDecision {
    const nextAttempt = currentAttempt + 1;
    if (!this.enabledForLLM) {
      return { retry: false, nextAttempt, message: "Provider retry is disabled by settings." };
    }
    if (hadOutput) {
      return { retry: false, nextAttempt, message: "Not retrying after partial provider output to avoid duplicate assistant text or tool calls." };
    }
    if (!failure.retryable) {
      return { retry: false, nextAttempt, message: `Not retrying non-retryable ${failure.kind} failure.` };
    }
    /*
     * QA1029 T2: 실패 종류마다 다른 상한 — 화면이 말하는 분모가 실제 상한과 같도록 `maxAttempts` 에 이 값을 싣는다.
     *  · 닿지 못한 서버(연결 거부 · DNS): 빠른 재시도 2회, 대기 1초 이하. 종전 10회 · 155초(실측, CLI-BUG-001).
     *  · 시간 초과(요청 시간 · 클라이언트 대기 상한): 재시도 2회. 한 번이 사용자가 정한 제한 시간만큼 걸리므로 10회면 제한의 10배를
     *    기다렸다(`requestTimeout=15` 에 281~294초, DESKTOP-BUG-009). 런타임의 첫 토큰 · 유휴 중단 복구 상한(2회)과 같은 수다.
     *  · 5xx · 429 · 그 밖: 사용자의 `retry.maxAttempts` 그대로(지수 대기 최대 30초 · Retry-After 존중). HTTP 상태가 있으면 위 두 갈래가 아니다.
     */
    // HTTP 상태가 있는 실패(502 본문의 ECONNREFUSED · 504 Gateway Timeout)는 서버가 답한 것이다 — 두 상한 모두 적용하지 않는다(독립 검토 MEDIUM 2).
    const unreachable = failure.kind === "network" && isServerUnreachable(failure.message, failure.httpStatus);
    const cap = unreachable ? Math.min(this.maxAttempts, UNREACHABLE_MAX_ATTEMPTS)
      : failure.kind === "timeout" && failure.httpStatus === undefined ? Math.min(this.maxAttempts, TIMEOUT_MAX_ATTEMPTS)
      : this.maxAttempts;
    if (nextAttempt > cap) {
      return { retry: false, nextAttempt, message: `Retry budget exhausted after ${currentAttempt}/${cap} attempt(s).` };
    }
    const rateLimitMode = failure.retryAfterMs ? classifyRateLimitWait(failure.retryAfterMs).mode : undefined;
    // Plan 56 §6: a server-mandated rate-limit wait beyond the max budget is not worth blocking on —
    // fail fast instead of sleeping for an unbounded window.
    if (rateLimitMode === "exceeds-max") {
      return { retry: false, nextAttempt, message: `Not retrying: rate-limit wait ${Math.round(failure.retryAfterMs! / 1000)}s exceeds the max wait budget.` };
    }
    const backoffMs = Math.min(this.baseDelayMs * Math.pow(2, currentAttempt - 1), unreachable ? UNREACHABLE_MAX_DELAY_MS : 30000);
    // M-02: honour the server's Retry-After header — take the larger of our backoff and the
    // server-mandated delay. Without this, exponential backoff retries too early on rate-limit
    // windows, burning the retry budget on guaranteed-to-fail attempts.
    const delayMs = failure.retryAfterMs ? Math.max(backoffMs, failure.retryAfterMs) : backoffMs;
    // 2026-11-04 QA BUG-035: `--timeout 5` 에 500 이 128초였다 — 재시도 횟수는 그대로 두고, 시간 예산을 넘길 재시도만 하지 않는다.
    if (this.budgetMs !== undefined && elapsedMs + delayMs >= this.budgetMs) {
      return { retry: false, nextAttempt, message: `Not retrying: the --timeout budget (${Math.round(this.budgetMs / 1000)}s) would be exceeded.` };
    }
    return { retry: true, nextAttempt, message: `Retrying ${failure.kind} failure (${nextAttempt}/${cap}).`, delayMs, rateLimitMode, maxAttempts: cap };
  }
}

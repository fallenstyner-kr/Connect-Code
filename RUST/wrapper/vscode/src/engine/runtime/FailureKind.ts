// M-01: httpStatus is a first-class field so callers can map status codes directly without
// relying on pattern-matching message strings (which vary across providers and languages).
// Plan 130 §12 (C-02): `request_incompatible` is a deterministic, non-retryable request-shape rejection
// (e.g. an OpenAI-compatible server in thinking/reasoning mode rejecting a forced `tool_choice`). It is
// kept distinct from a generic `tool` execution failure and from a retryable `provider` hiccup so the
// plan loop preserves the real cause (retry-later) instead of relabeling it `empty_response`/retry-now.
// Plan 167 F-03: `context_budget_exceeded` — 송신 전 게이트가 하한으로도 창을 넘는 요청을 보내지 않았다. 재시도 불가(같은 본문은 같은 판정).
export type FailureKind = "aborted" | "timeout" | "rate_limit" | "network" | "context_overflow" | "context_budget_exceeded" | "provider" | "request_incompatible" | "tool" | "permission" | "input" | "unknown";

export interface ClassifiedFailure {
  kind: FailureKind;
  message: string;
  source?: string;
  retryable: boolean;
  createdAt: string;
  /** M-01/M-02: HTTP status code extracted from the error message when available. */
  httpStatus?: number;
  /** M-02: Retry-After delay in milliseconds extracted from the provider error, when present. */
  retryAfterMs?: number;
}

export function classifyFailure(error: unknown, source = "runtime"): ClassifiedFailure {
  const message = error instanceof Error ? error.message : String(error);
  const httpStatus = extractHttpStatus(message);
  const kind = failureKindFromMessage(message, httpStatus);
  return {
    kind,
    message,
    source,
    retryable: isRetryable(kind, message, httpStatus),
    httpStatus,
    // M-07: pick up a Retry-After value embedded in the provider error message (see
    // providerErrorMessage). RetryPolicy uses this to wait at least as long as the server asked.
    retryAfterMs: extractRetryAfterMs(message),
    createdAt: new Date().toISOString(),
  };
}

/** M-07: parse a `[retry-after=<seconds|http-date>]` tag embedded in a provider error message. */
export function extractRetryAfterMs(message: string): number | undefined {
  const m = /\[retry-after=([^\]]+)\]/i.exec(message);
  if (!m) return undefined;
  const raw = m[1].trim();
  const seconds = Number(raw);
  if (Number.isFinite(seconds) && seconds > 0) return Math.min(seconds * 1000, 120_000);
  const parsed = Date.parse(raw);
  if (!Number.isNaN(parsed)) {
    const delta = parsed - Date.now();
    if (delta > 0) return Math.min(delta, 120_000);
  }
  return undefined;
}

/**
 * 전송이 **중간에 끊긴** 것을 알아보는 단어들 — 39회차 QA BUG-M.
 *
 * ## 실측 (패키징된 1.6.7)
 *
 * 모델 서버가 답을 흘리다가 소켓을 끊게 했더니 화면이 이렇게 말했다.
 *
 *   응답이 OpenAI 호환 형식이 아니어서 읽지 못했습니다.      ← 형식은 멀쩡했다
 *   서버가 /v1/chat/completions 를 스트리밍으로 답하는지 확인하세요.  ← 스트리밍은 됐다
 *   같은 요청을 그대로 다시 보내면 같은 결과가 나옵니다.      ← 다시 보내면 됐을 일이다
 *
 * `원인 자세히` 에 있던 원문은 한 단어, `terminated` 였다. 분류기를 직접 태워 보니
 * 그 단어가 어디에도 걸리지 않아 `unknown` → 재시도 불가로 떨어졌고, 그래서 화면이
 * "확인하세요/소용없습니다" 쪽 문장을 골랐다.
 *
 *   terminated          -> unknown   retryable: false
 *   premature close     -> unknown   retryable: false
 *   other side closed   -> unknown   retryable: false
 *   ECONNRESET          -> network   retryable: true
 *   socket hang up      -> network   retryable: true
 *
 * `terminated` 는 undici(Node 18+ · Electron 의 fetch)가 스트림 중 소켓 파괴에 내는
 * **바로 그 문자열**이다. 가장 흔한 형태가 하필 빠져 있었다.
 *
 * ## 왜 상수로 빼는가
 *
 * 데스크톱의 `agentRunShared` 는 "서버에 닿기는 했는가" 를 판정하려고 같은 다섯 단어를
 * **자기 정규식으로 따로** 들고 있었다. 한쪽만 아는 목록이 이 결함의 원인이므로, 목록을
 * 하나로 두고 양쪽이 그것을 부른다.
 *
 * `terminated` 에는 단어 경계를 둔다 — 도구가 낸 "process terminated" 같은 문장까지
 * 네트워크로 읽지 않게, 그러면서 undici 의 한 단어짜리 메시지는 그대로 잡게.
 */
export const TRANSPORT_CUT_PATTERN = /\bterminated\b|econnreset|socket hang up|premature close|other side closed|unexpected end/i;

/** 전송이 중간에 끊긴 실패인가. 끊김은 **다시 시도할 수 있는** 실패다. */
export function isTransportCut(message: string | undefined): boolean {
  return TRANSPORT_CUT_PATTERN.test(message ?? "");
}

/**
 * 서버에 **닿지 못했다**(연결 거부 · 이름 해석 실패 · 경로 없음) — QA1029 T2, CLI-BUG-001.
 *
 * 응답이 하나도 오지 않은 실패라 다시 보내도 대개 같다. 종전에는 일반 network 실패와 같이 `retry.maxAttempts`(1.7.3 기본 10)번,
 * 지수 대기(최대 30초)로 약 125~155초를 보냈다(실측 155초, 연결 거부). `RetryPolicy` 가 이것을 빠른 재시도 2회로 줄인다 — 서버를
 * 막 띄우는 중인 경우를 위한 몫만 남긴다. 문장은 `ProviderFetch.describeTransportError` 가 만든다(원문 오류 코드도 받는다).
 */
export function isServerUnreachable(message: string | undefined, httpStatus?: number): boolean {
  const value = message ?? "";
  // `ProviderFetch` 가 만든 문장은 언제나 메시지 맨 앞이다 — origin 의 포트(`:500`)가 HTTP 상태로 읽혀도 이 갈래가 먼저다.
  if (/^Provider server not reachable at /.test(value)) return true;
  /*
   * HTTP 응답이 있었으면 서버(또는 그 앞 게이트웨이)에 **닿은** 것이다(독립 검토 MEDIUM 2). `502 Bad Gateway … connect ECONNREFUSED 127.0.0.1:8001`
   * 은 게이트웨이 뒤 모델 서버가 재시작 중인 모양이라 종전대로 `retry.maxAttempts` · 30초 대기를 쓴다. 400 overflow 본문의 낱말도 마찬가지.
   */
  if (httpStatus !== undefined || extractHttpStatus(value) !== undefined) return false;
  return /\b(?:ECONNREFUSED|ENOTFOUND|EAI_AGAIN|EHOSTUNREACH|ENETUNREACH)\b/i.test(value);
}

export function failureKindFromMessage(message: string | undefined, httpStatus?: number): FailureKind {
  const value = message ?? "";
  // Plan 167 F-03: 송신 전 게이트의 차단 문장(`formatBudgetExceeded`)을 **먼저** 본다. 그 숫자(예: 41300 의 "413")나 낱말이 아래
  // overflow 정규식에 걸리면 `context_overflow` 로 오분류되어 계획 루프가 재시도 대기에 들어간다. 이 코드는 provider 가 낸 적이 없다.
  if (/\bCONTEXT_BUDGET_EXCEEDED\b/.test(value)) return "context_budget_exceeded";
  // QA1029 T2: 닿지 못한 서버는 아래 어떤 정규식보다 먼저 network 다 — 문장의 origin 에 든 포트(예 `:41300` 의 "413")가 overflow 로 읽히지 않게.
  if (isServerUnreachable(value, httpStatus)) return "network";
  if (/timeout|timed out|deadline/i.test(value)) return "timeout";
  if (/abort|aborted|cancel/i.test(value)) return "aborted";
  // C-02: context-overflow errors (Anthropic 400 "prompt is too long", OpenAI 413, llama.cpp/vLLM
  // "This model's maximum context length is N tokens", etc.) must be classified explicitly so
  // ConversationRuntime can recover via forced compact rather than retrying the same oversized prompt.
  // Plan 65: the prior `maximum.{0,20}tokens` was too narrow — "maximum context length is 8192 tokens"
  // has 24 chars between the words, so it fell through to a generic `provider` error (no compaction,
  // terminal empty_response). Match the common phrasings explicitly and widen the gap to .{0,40}.
  // llama.cpp's exceed_context_size_error ("request (N tokens) exceeds the available context size
  // (M tokens), try increasing it") uses the wording "context size", which none of the above phrasings
  // matched — so it fell through to a `provider` error and was retried verbatim (same oversized prompt,
  // same 400) instead of triggering forced compaction. Match the "context size" phrasings too.
  // Plan 124 (F-07): oMLX/MLX local servers reject an oversized prompt with a prefill memory-guard
  // 400 ("prefill memory guard rejected this prompt … or reduce context length"). None of the phrasings
  // above matched it, so it fell through to a generic `provider` error and the same oversized prompt
  // was resent instead of triggering the bounded forced-compact recovery. Match the memory-guard and
  // "reduce context length" wordings too.
  if (/context.?length.?exceeded|maximum context length|context window|prompt is too long|reduce the length of the (?:input )?prompt|reduce (?:the )?context length|prefill memory guard|memory guard rejected|maximum.{0,40}tokens|too many tokens|request too large|413|exceed_context_size|exceeds?.{0,40}context size/i.test(value)) return "context_overflow";
  if (httpStatus === 429 || /429|rate.?limit|too many requests/i.test(value)) return "rate_limit";
  // 끊긴 전송은 네트워크 실패다 (39회차 BUG-M). `unknown` 으로 떨어지면 재시도 불가가 되고,
  // 화면은 "형식이 아니어서" 라는 **틀린 원인**을 고른다.
  if (isTransportCut(value)) return "network";
  if (/econn|enotfound|network|fetch failed|socket|dns|temporary|unavailable/i.test(value)) return "network";
  if (/permission|denied|not approved/i.test(value)) return "permission";
  if (/user input required|no answer provided/i.test(value)) return "input";
  // Plan 130 §12 (C-02): classify the exact "thinking mode rejects forced tool_choice" 400 BEFORE the
  // generic /tool/i rule — the error text contains "tool_choice", which would otherwise bucket it as a
  // generic (non-retryable but mis-attributed) `tool` failure and hide the real, fixable cause.
  if (isForcedToolChoiceThinkingIncompatibility(value)) return "request_incompatible";
  if (/tool/i.test(value)) return "tool";
  // M-01: 5xx status codes (including 529 Anthropic overloaded) are provider errors.
  if (httpStatus && httpStatus >= 500) return "provider";
  // \b around 5\d\d so a 5xx STATUS code matches but a token count like "55207" (→ "552") does not —
  // the latter previously mis-tagged a 400 context-overflow as a retryable provider error.
  if (/provider|model|api|\b5\d\d\b/i.test(value)) return "provider";
  return "unknown";
}

/**
 * Plan 130 §12 (C-01/C-02): exact signature of the OpenAI-compatible "thinking/reasoning mode rejects a
 * forced tool_choice" 400. A reasoning server rejects `tool_choice=required` or a named-object tool
 * choice with an invalid_parameter_error such as:
 *   "The tool_choice parameter does not support being set to required or object in thinking mode".
 * Matched narrowly (must mention tool_choice, a thinking/reasoning mode, AND required/object) so an
 * unrelated 400 is never misread as this recoverable incompatibility. Used by both the failure
 * classifier (to tag `request_incompatible`) and the provider adapter (to trigger a one-time downgrade).
 */
export function isForcedToolChoiceThinkingIncompatibility(message: string | undefined): boolean {
  const value = message ?? "";
  return /tool_choice/i.test(value)
    && /thinking mode|thinking is enabled|reasoning mode|reasoning is enabled/i.test(value)
    && /required|object/i.test(value);
}

/** M-01: Extract the HTTP status code from a provider error message string. */
export function extractHttpStatus(message: string): number | undefined {
  // Matches patterns like "failed: 429", "failed: 503 Service Unavailable", ": 400 "
  // 앞 글자는 전부 생략할 수 있어 잡는 값은 언제나 첫 세 자리 수다. 그 앞 글자를 지웠다 — `\s*:?\s*` 가 공백 16KB 응답 앞에서 12초를 넘겨 멈췄다 (2026-11-04 QA 묶음 A2, 재시험에서 발견).
  const match = /\b([45]\d\d)\b/.exec(message);
  if (match) {
    const code = Number(match[1]);
    return Number.isFinite(code) ? code : undefined;
  }
  return undefined;
}

export function isRetryable(kind: FailureKind, message = "", httpStatus?: number): boolean {
  if (kind === "timeout" || kind === "rate_limit" || kind === "network") return true;
  // M-01: context_overflow is not retryable — retry without compaction would hit the same error.
  if (kind === "context_overflow" || kind === "context_budget_exceeded") return false;
  if (kind === "provider") {
    // M-01: Any 5xx is retryable; also catch overloaded/unavailable keyword variants.
    if (httpStatus && httpStatus >= 500) return true;
    return /\b5\d\d\b|temporary|unavailable|overload|before \[DONE\]/i.test(message);
  }
  return false;
}

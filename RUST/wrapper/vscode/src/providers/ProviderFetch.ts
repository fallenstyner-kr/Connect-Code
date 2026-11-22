/*
 * 로그 계약: 계측 없음 — 로거를 받지 않고 아무것도 기록하지 않는다. 실패는 예외 메시지로만 낸다. `providerErrorMessage` 는 서버가
 * 준 사람이 읽는 글(500자까지)과 Retry-After 를 싣고, 맨 끝에 기계 판독 태그 `[n_prompt_tokens=… n_ctx=…]`(숫자 두 개뿐)를 붙인다 —
 * 서버 글 · 머리글은 그 태그 꼴을 만들 수 없게 고친다(Plan 167 리뷰 L-5).
 *
 * Plan 173 M1: 요청 · 응답 해석은 전역 fetch(호스트 내장 undici — GHSA-xjj6-f33q-929c 에 취약한 판일 수 있다)가 아니라
 * `providerResponseFetch(url)` 가 고른 fetch 가 한다 — loopback 끝점은 npm undici, VS Code 처럼 호스트가 전역 fetch 를 감싼 곳의 원격
 * 끝점은 그 호스트 fetch(프록시 · 사내 CA 유지 — 절충은 `providerResponseFetch` 주석), 그 밖은 npm undici. safeFetch 의 DNS 핀 ·
 * 사설망 차단은 싣지 않는다(provider 끝점은 127.0.0.1 · 사설 주소가 정상이다).
 */
import { providerResponseDispatcher, providerResponseFetch } from "../engine/net/SafeFetch.js";

/** 서버에 **닿지 못한** 전송 오류 — 응답이 오기 전 연결 단계에서 났다(QA1029 T2, CLI-BUG-001). */
const UNREACHABLE_CODES = new Set(["BAD_PORT", "ECONNREFUSED", "ENOTFOUND", "EAI_AGAIN", "EHOSTUNREACH", "ENETUNREACH", "EADDRNOTAVAIL", "UND_ERR_CONNECT_TIMEOUT"]);
/** HTTP 클라이언트(undici) 자체의 대기 상한이 끊었다 — 호스트 fetch 경로에서만 난다(npm undici 경로는 `providerResponseDispatcher` 가 끈다). */
const CLIENT_TIMEOUT_CODES = new Set(["UND_ERR_HEADERS_TIMEOUT", "UND_ERR_BODY_TIMEOUT"]);

function transportErrorCode(error: unknown): string | undefined {
  // undici 의 `fetch failed` 는 원인을 `cause` 에 싣는다. localhost 처럼 주소가 둘이면 AggregateError(`errors[]`)로 온다.
  let current: unknown = error;
  for (let depth = 0; depth < 4 && current && typeof current === "object"; depth += 1) {
    const value = current as { code?: unknown; cause?: unknown; errors?: unknown };
    if (typeof value.code === "string" && (UNREACHABLE_CODES.has(value.code) || CLIENT_TIMEOUT_CODES.has(value.code))) return value.code;
    // fetch 규격이 막는 포트(1 · 6000 등)는 연결을 시도하지도 않는다 — undici 는 코드 없이 `bad port` 만 준다(실측, 포트 1).
    if ((current as { message?: unknown }).message === "bad port") return "BAD_PORT";
    const nested = Array.isArray(value.errors) ? value.errors[0] : undefined;
    current = value.cause ?? nested;
  }
  return undefined;
}

/** 요청 URL 의 origin 만 — 경로 · 질의 · 자격증명은 싣지 않는다. */
function endpointOrigin(url: string): string {
  try { return new URL(url).origin; } catch { return "the configured endpoint"; }
}

/**
 * QA1029 T2(CLI-BUG-001): undici 의 한 단어 `fetch failed` 를 원인이 보이는 문장으로 바꾼다. 실측: 연결 거부에서 화면은 `fetch failed`
 * 만 받았고, 재시도 10회 · 155초 동안 "첫 응답을 보내지 않습니다… 600초" 를 말했다. 닿지 못한 실패는 `not reachable` 문장
 * (`FailureKind` 가 `unreachable` 로 보고 `RetryPolicy` 가 빠른 2회로 줄인다), 클라이언트 대기 상한은 `timed out` 문장이다.
 */
function describeTransportError(url: string, error: unknown): unknown {
  const code = transportErrorCode(error);
  if (!code) return error;
  if (UNREACHABLE_CODES.has(code)) return new Error(`Provider server not reachable at ${endpointOrigin(url)} (${code})`, { cause: error });
  return new Error(`Provider request timed out: the HTTP client stopped waiting for the server (${code})`, { cause: error });
}

/**
 * 고른 fetch 가 전역 fetch 가 아닐 때(npm undici) 본문을 그 fetch 가 알아보는 꼴로 바꾼다. npm undici 7.30.1 의 fetch 는 **전역
 * `FormData`(호스트 내장 undici 의 클래스)를 알아보지 못하고** `"[object FormData]"` 를 text/plain 으로 보낸다(실측 — 이미지 편집의
 * multipart 요청이 깨졌다). 그래서 FormData 는 전역 `Response` 로 미리 직렬화하고, 그때 정해진 content-type(boundary 포함)을 머리글에
 * 넣는다. 실측으로 string · Uint8Array · ArrayBuffer · Blob · URLSearchParams · ReadableStream 은 npm undici 가 그대로 처리한다.
 */
async function initForFetch(fetchFn: unknown, init: RequestInit): Promise<RequestInit> {
  const body = init.body as unknown;
  if (fetchFn === globalThis.fetch || body === null || body === undefined || Object.prototype.toString.call(body) !== "[object FormData]") return init;
  const encoded = new Response(body as FormData);
  const headers = new Headers(init.headers);
  const type = encoded.headers.get("content-type");
  if (type) headers.set("content-type", type);
  const plain: Record<string, string> = {};
  headers.forEach((value, key) => { plain[key] = value; });
  return { ...init, headers: plain, body: new Uint8Array(await encoded.arrayBuffer()) };
}

export interface ProviderFetchOptions {
  timeoutMs: number;
  signal?: AbortSignal;
}

export async function providerFetch(url: string, init: RequestInit, options: ProviderFetchOptions): Promise<Response> {
  const controller = new AbortController();
  const timeoutMs = Math.max(1, options.timeoutMs);
  // F-01 (Plan 119): distinguish this request's OWN timeout from an upstream abort (runtime deadline
  // or user Stop) with separate flags/messages. The previous single conflated message ("aborted or
  // timed out") always matched FailureKind's "timeout" pattern before its "aborted" pattern, so even a
  // genuine user Stop during the initial connect was misclassified (and treated as retryable).
  let timedOut = false;
  let upstreamAborted = false;
  const timer = setTimeout(() => { timedOut = true; controller.abort(); }, timeoutMs);
  const onAbort = () => { upstreamAborted = true; controller.abort(); };
  if (options.signal?.aborted) { upstreamAborted = true; controller.abort(); }
  else options.signal?.addEventListener("abort", onAbort, { once: true });
  try {
    // Never forward credentials across an unsolicited redirect. Providers are
    // configured endpoints, so a redirect is a configuration error rather
    // than a reason to send Authorization to a different origin.
    const fetchFn = await providerResponseFetch(url);
    const prepared = await initForFetch(fetchFn, init);
    // fetch 구현을 고르는 동안(첫 호출은 undici 를 불러온다) 이미 끊겼으면 요청을 내지 않는다.
    controller.signal.throwIfAborted();
    return await fetchFn(url, withDispatcher(fetchFn, { ...prepared, redirect: "error", signal: controller.signal }));
  } catch (error) {
    if (timedOut) throw new Error(`Provider request timed out after ${timeoutMs}ms`);
    if (upstreamAborted) throw new Error("Provider request aborted");
    throw describeTransportError(url, error);
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", onAbort);
  }
}

export interface ProviderStreamFetch {
  response: Response;
  /** Abort the underlying fetch connection immediately (the same controller the connection is bound to). */
  abort: () => void;
  /** Detach the upstream-signal binding; call once the body is fully consumed (in a `finally`). */
  dispose: () => void;
}

/**
 * Plan 122 §5.4 — like {@link providerFetch} but keeps the fetch's AbortController bound to the
 * upstream `options.signal` AFTER the headers arrive, so an upstream abort (runtime deadline / user
 * Stop) DURING body streaming aborts the real fetch connection — not only the body reader. The request
 * timeout still bounds connect+headers only (the timer is cleared once headers arrive, exactly as
 * {@link providerFetch} does), so a long healthy stream is never killed by the request timeout. The
 * caller MUST call `dispose()` when the body is fully consumed to remove the abort listener.
 */
export async function providerFetchStreaming(url: string, init: RequestInit, options: ProviderFetchOptions): Promise<ProviderStreamFetch> {
  const controller = new AbortController();
  const timeoutMs = Math.max(1, options.timeoutMs);
  let timedOut = false;
  let upstreamAborted = false;
  const timer = setTimeout(() => { timedOut = true; controller.abort(); }, timeoutMs);
  const onAbort = () => { upstreamAborted = true; controller.abort(); };
  if (options.signal?.aborted) { upstreamAborted = true; controller.abort(); }
  else options.signal?.addEventListener("abort", onAbort);
  try {
    const fetchFn = await providerResponseFetch(url);
    const prepared = await initForFetch(fetchFn, init);
    controller.signal.throwIfAborted();
    const response = await fetchFn(url, withDispatcher(fetchFn, { ...prepared, redirect: "error", signal: controller.signal }));
    // Headers received: stop bounding by the request timeout (body streaming is governed by the
    // provider's own idle timer + runtime deadline), but keep the upstream-abort binding alive so a
    // Stop mid-stream still tears down the connection. dispose() removes it when the body is done.
    clearTimeout(timer);
    return {
      response,
      abort: () => controller.abort(),
      dispose: () => { options.signal?.removeEventListener("abort", onAbort); },
    };
  } catch (error) {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", onAbort);
    if (timedOut) throw new Error(`Provider request timed out after ${timeoutMs}ms`);
    if (upstreamAborted) throw new Error("Provider request aborted");
    throw describeTransportError(url, error);
  }
}

/** npm undici 경로면 undici 자체 300초 상한을 끈 dispatcher 를 싣는다(`providerResponseDispatcher`). */
function withDispatcher(fetchFn: unknown, init: RequestInit): RequestInit {
  const dispatcher = providerResponseDispatcher(fetchFn);
  return dispatcher ? ({ ...init, dispatcher } as RequestInit) : init;
}

/**
 * Read the response body with a real timeout: drains response.body via the reader API and
 * cancels the reader (which closes the underlying connection) on timeout or upstream abort.
 * The previous implementation created an AbortController whose signal was never attached to
 * the body read, so the timer fired but text() kept hanging.
 */
export const MAX_PROVIDER_BODY_BYTES = 8 * 1024 * 1024;

export async function readBodyText(
  response: Response,
  timeoutMs: number,
  signal?: AbortSignal,
  maxBytes = MAX_PROVIDER_BODY_BYTES,
): Promise<string> {
  const body = response.body;
  if (!body) return "";
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let timedOut = false;
  let upstreamAborted = false;
  const timer = setTimeout(() => {
    timedOut = true;
    reader.cancel(new Error("body read timed out")).catch(() => undefined);
  }, Math.max(1, timeoutMs));
  const onAbort = () => {
    upstreamAborted = true;
    reader.cancel(new Error("body read aborted")).catch(() => undefined);
  };
  if (signal?.aborted) onAbort();
  else signal?.addEventListener("abort", onAbort, { once: true });
  let chunks = "";
  let totalBytes = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) {
        totalBytes += value.byteLength;
        if (totalBytes > maxBytes) {
          await reader.cancel(new Error("provider response too large")).catch(() => undefined);
          throw new Error(`Provider response exceeded ${maxBytes} bytes`);
        }
        chunks += decoder.decode(value, { stream: true });
      }
    }
    if (timedOut) throw new Error(`Provider body read timed out after ${timeoutMs}ms`);
    if (upstreamAborted) throw new Error("Provider body read aborted");
    chunks += decoder.decode();
    return chunks;
  } catch (error) {
    if (timedOut) throw new Error(`Provider body read timed out after ${timeoutMs}ms`);
    if (upstreamAborted) throw new Error("Provider body read aborted");
    throw error;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", onAbort);
  }
}

export async function readBodyJson<T = unknown>(response: Response, timeoutMs: number, signal?: AbortSignal): Promise<T> {
  const text = await readBodyText(response, timeoutMs, signal);
  return JSON.parse(text) as T;
}

export async function providerErrorMessage(provider: string, response: Response, timeoutMs = 10000, signal?: AbortSignal): Promise<string> {
  const detail = await readBodyText(response, timeoutMs, signal).catch(() => "");
  const statusText = response.statusText ? ` ${response.statusText}` : "";
  // Surface the provider's human-readable error (error.message) instead of the raw JSON envelope, so a
  // 400 like "exceeds the available context size" or "System message must be at the beginning" is visible
  // at a glance rather than buried in a JSON body (and the failure classifier sees the meaningful text).
  // Plan 167 review (security L-5): the server's own words must not be able to impersonate the machine-read tag below.
  const human = neutralizeCountTag(extractProviderErrorText(detail));
  const suffix = human ? `: ${human.slice(0, 500)}` : "";
  // M-07: embed Retry-After (if present) into the message so the failure classifier can honour the
  // server's backoff without threading the raw Response through the streaming layer. Brackets are dropped from the
  // header value so it cannot close this tag and open a forged one.
  const retryAfter = response.headers?.get?.("retry-after") ?? response.headers?.get?.("Retry-After");
  const retryValue = retryAfter?.replace(/[[\]]/g, "").trim();
  const retryTag = retryValue ? ` [retry-after=${retryValue}]` : "";
  return `${provider} failed: ${response.status}${statusText}${retryTag}${suffix}${overflowCountTag(detail)}`;
}

/**
 * Plan 167 F-04: llama.cpp `exceed_context_size_error` puts the prompt size and window in the error object's numeric fields,
 * not in `error.message`. Carry ONLY those two integers (never the body) so the runtime can record an exact calibration sample
 * and the server's window. Absent/non-integer fields → empty tag, so every other error message is unchanged.
 *
 * Contract for the reader (Plan 167 review L-5): this tag is always the **last** thing in the message, in exactly the form
 * ` [n_prompt_tokens=<int>]` or ` [n_prompt_tokens=<int> n_ctx=<int>]`, and nothing before it can produce that form —
 * `neutralizeCountTag` rewrites a `[n_prompt_tokens=` written by the server, and the Retry-After value loses its brackets.
 * A parser that wants machine numbers should anchor to `/ \[n_prompt_tokens=(\d+)(?: n_ctx=(\d+))?\]$/`.
 */
function overflowCountTag(detail: string): string {
  const trimmed = detail.trim();
  if (!trimmed.startsWith("{")) return "";
  try {
    const error = (JSON.parse(trimmed) as { error?: unknown }).error;
    if (!error || typeof error !== "object") return "";
    const { n_prompt_tokens: prompt, n_ctx: ctx } = error as { n_prompt_tokens?: unknown; n_ctx?: unknown };
    if (!Number.isSafeInteger(prompt) || (prompt as number) <= 0) return "";
    return ` [n_prompt_tokens=${prompt as number}${Number.isSafeInteger(ctx) && (ctx as number) > 0 ? ` n_ctx=${ctx as number}` : ""}]`;
  } catch {
    return "";
  }
}

/** A server-written `[n_prompt_tokens=` becomes `(n_prompt_tokens=` — still readable, never the machine tag (L-5). */
function neutralizeCountTag(text: string): string {
  return text.replace(/\[(\s*n_prompt_tokens\s*=)/gi, "($1");
}

/** Pull the human-readable message out of a provider JSON error envelope (OpenAI/llama.cpp shape:
 * `{ error: { message } }`, `{ error: "..." }`, or `{ message }`). Falls back to the raw body when it
 * is not JSON, so non-JSON error pages are still surfaced verbatim. */
export function extractProviderErrorText(detail: string): string {
  const trimmed = detail.trim();
  if (!trimmed || (trimmed[0] !== "{" && trimmed[0] !== "[")) return trimmed;
  try {
    const parsed = JSON.parse(trimmed) as { error?: { message?: unknown } | string; message?: unknown };
    const candidate =
      (parsed.error && typeof parsed.error === "object" && typeof parsed.error.message === "string" ? parsed.error.message : undefined) ??
      (typeof parsed.error === "string" ? parsed.error : undefined) ??
      (typeof parsed.message === "string" ? parsed.message : undefined);
    if (typeof candidate === "string" && candidate.trim()) return candidate.trim();
  } catch {
    // Not JSON — fall through to the raw body.
  }
  return trimmed;
}

import { lookup } from "node:dns/promises";
import { safeDiagnosticWrite } from "../runtime/StreamWriteDeadline.js";

export type SafeFetchLookup = (hostname: string) => Promise<string[]>;
export type SafeFetchImpl = (input: string, init?: RequestInit) => Promise<Response>;

export interface SafeFetchOptions {
  timeoutMs?: number;
  lookup?: SafeFetchLookup;
  fetchImpl?: SafeFetchImpl;
  /**
   * Permit a target that resolves to this machine (감사 P1-4).
   *
   * Off by default, and deliberately narrow: it exempts **loopback only**, not
   * the private ranges, not link-local, and not the cloud metadata address. The
   * rest of the guard — DNS resolved before connect, `redirect: "manual"`, IP
   * pinning against rebinding, the body cap — is unchanged.
   *
   * It exists because `McpHttpTransport` had no way to say "this address is the
   * point". A user configuring `http://localhost:3000/mcp` got
   * `blocked target 127.0.0.1`, an SSRF message describing nothing they had
   * done wrong, and every local HTTP MCP server was unreachable in a product
   * whose whole premise is local.
   *
   * **Do not set this because a request failed.** Set it only where the caller
   * can say why the target being local is expected, and only where the address
   * did not come from repository content — a `.claude/.mcp.json` pointing at
   * loopback is the repository choosing a target on someone else's machine.
   */
  allowLoopback?: boolean;
}

const DEFAULT_TIMEOUT_MS = 30000;

export async function safeFetch(rawUrl: string, init: RequestInit = {}, options: SafeFetchOptions = {}): Promise<Response> {
  const url = parseSafeFetchUrl(rawUrl);

  // Plan 117 F-06: the request deadline must cover DNS resolution too. Previously the timeout
  // controller was created AFTER `resolveHostAddresses` awaited, so a resolver that never settled
  // (unreachable DNS, hung custom lookup) hung the whole call with no timeout applied. Create the
  // controller + timer FIRST, then race DNS against it so the configured timeout is enforced from the
  // very start of the operation.
  const timeoutMs = Math.max(1, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  const upstreamSignal = init.signal;
  const onAbort = () => controller.abort();
  if (upstreamSignal?.aborted) controller.abort();
  else upstreamSignal?.addEventListener("abort", onAbort, { once: true });

  let pinnedDispatcher: unknown | undefined;
  try {
    const resolved = await raceAgainstSignal(
      resolveHostAddresses(url.hostname, options.lookup ?? dnsLookupAll),
      controller.signal,
      `safeFetch DNS resolution did not complete within ${timeoutMs}ms`,
    );
    for (const address of resolved) {
      if (options.allowLoopback && isLoopbackAddress(address)) continue;
      if (isBlockedNetworkAddress(address)) throw new Error(`blocked target ${address}`);
    }

    // DNS pinning: if undici Agent is available, pin the connection lookup to the IPs we
    // already validated above. This prevents DNS rebinding where a public IP passes validation
    // but a private IP is served at connect time. When unavailable (older Node), the redirect
    // guard and validation-time check remain in force.
    pinnedDispatcher = options.fetchImpl ? undefined : await tryCreatePinnedDispatcher(resolved);
    const fetchInit: RequestInit & { dispatcher?: unknown } = { ...init, redirect: "manual", signal: controller.signal };
    if (pinnedDispatcher) fetchInit.dispatcher = pinnedDispatcher;

    // GHSA-xjj6-f33q-929c (사용자 결정 2026-10-24): 응답을 해석(content-encoding 디코딩)하는 것은 fetch 구현이지 dispatcher 가
    // 아니다. 호스트 내장 fetch(Node 24.15 = undici 7.24.4)는 겹친 content-encoding + 본문 전 끊김에서 디코더 오류를 아무도 듣지
    // 않아 프로세스를 죽인다 — npm undici 를 불러올 수 있으면 그 판(패치된 판)의 fetch 로 요청한다. 같은 Agent · redirect manual ·
    // signal 을 그대로 넘긴다. 불러올 수 없으면 전역 fetch(상태 문구가 그 사실을 말한다).
    // 전역 fetch 가 이 모듈을 불러온 뒤 **바뀌었다면**(시험 대역 — 제품 코드는 전역 fetch 를 바꾸지 않는다) 그 선택을 따른다.
    const globalFetch = globalThis.fetch as UndiciFetch;
    const globalReplaced = globalFetch !== HOST_FETCH_AT_LOAD;
    const fetchFn = options.fetchImpl ?? (pinnedDispatcher && !globalReplaced ? undiciFetch : undefined) ?? globalFetch;
    return await fetchFn(url.toString(), fetchInit);
  } catch (error) {
    if (controller.signal.aborted) throw new Error(`safeFetch request aborted or timed out after ${timeoutMs}ms`);
    throw error;
  } finally {
    clearTimeout(timer);
    upstreamSignal?.removeEventListener("abort", onAbort);
    // Release the per-request pinned Agent so its sockets/keepalive connections do not accumulate
    // across repeated calls. undici close() is graceful: it waits for the in-flight request
    // (including Response body streaming) to finish before tearing down, so the returned Response
    // stays fully usable. Fire-and-forget; failures to close are non-fatal.
    if (pinnedDispatcher) void closeDispatcher(pinnedDispatcher);
  }
}

/** Plan 117 F-06: reject as soon as `signal` aborts (the request deadline fired) even if `promise`
 * itself has no way to be cancelled (e.g. node:dns/promises `lookup`). The underlying operation may
 * still run to completion in the background, but the caller is unblocked at the deadline. */
function raceAgainstSignal<T>(promise: Promise<T>, signal: AbortSignal, message: string): Promise<T> {
  if (signal.aborted) return Promise.reject(new Error(message));
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(new Error(message));
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(
      (value) => { signal.removeEventListener("abort", onAbort); resolve(value); },
      (error) => { signal.removeEventListener("abort", onAbort); reject(error); },
    );
  });
}

/** Gracefully close an undici dispatcher (Agent) if it exposes close(); falls back to destroy(). */
function closeDispatcher(dispatcher: unknown): void {
  const d = dispatcher as { close?: () => Promise<void>; destroy?: () => Promise<void> };
  const closer = typeof d.close === "function" ? d.close : d.destroy;
  if (typeof closer === "function") {
    Promise.resolve(closer.call(d)).catch(() => undefined);
  }
}

interface UndiciAgentCtor {
  new (options: {
    connect?: { lookup: (hostname: string, opts: unknown, callback: (err: Error | null, address: string, family: number) => void) => void };
    headersTimeout?: number;
    bodyTimeout?: number;
  }): unknown;
}

type UndiciFetch = (input: string, init?: RequestInit & { dispatcher?: unknown }) => Promise<Response>;

/** 이 모듈을 불러올 때의 전역 fetch — 나중에 바뀌었는지(시험 대역) 가르는 기준. */
const HOST_FETCH_AT_LOAD: UndiciFetch | undefined = typeof globalThis.fetch === "function" ? (globalThis.fetch as UndiciFetch) : undefined;

let undiciAgentCtorPromise: Promise<UndiciAgentCtor | undefined> | undefined;
let undiciLoadState: "uninitialized" | "active" | "unavailable" = "uninitialized";
/**
 * npm undici 의 `fetch` — 있으면 safeFetch 가 이것으로 요청한다(응답 해석을 패치된 판이 한다). 그 판의 `Response` 는 전역
 * `Response` 와 같은 WHATWG 표면(status · ok · headers.get · body.getReader · text · json)이고 호출부는 그 표면만 쓴다.
 */
let undiciFetch: UndiciFetch | undefined;
/** 불러온 npm undici 의 `Agent` — provider 전용 dispatcher(`providerResponseDispatcher`)를 동기로 만들 때 쓴다. */
let undiciAgentCtor: UndiciAgentCtor | undefined;

/**
 * 호스트가 전역 fetch 를 자기 것으로 감쌌는가 — VS Code 확장 호스트는 프록시 · 시스템 인증서(사내 CA) 지원을 위해 `globalThis.fetch` 를
 * 바꾸고 원본을 `globalThis.__vscodeOriginalFetch` 에 둔다(VS Code 1.143.1 `extensionHostProcess.js` 의 proxyResolver 에서 확인:
 * `globalThis.__vscodeOriginalFetch = s; … globalThis.fetch = async function(u, m) { … }`). 그 표지가 있고 지금 전역 fetch 가 원본이
 * 아니면 "감쌌다" 로 본다. CLI · 데스크톱 agent 에는 그 표지가 없다.
 */
export function hostPatchedGlobalFetch(): boolean {
  const original = (globalThis as { __vscodeOriginalFetch?: unknown }).__vscodeOriginalFetch;
  return typeof original === "function" && typeof globalThis.fetch === "function" && globalThis.fetch !== original;
}

/**
 * provider 끝점이 이 기계(loopback)인가 — `localhost`, 127.0.0.0/8, `::1`. 이름 해석은 하지 않는다(글자로만 판정). `*.localhost` 는
 * 인정하지 않는다 — 그 이름이 원격 DNS 로 풀리면 VS Code 프록시를 우회하게 된다.
 */
export function isLoopbackEndpoint(url: string): boolean {
  let hostname: string;
  try {
    hostname = new URL(url).hostname.toLowerCase();
  } catch {
    return false;
  }
  if (hostname === "localhost") return true;
  return isLoopbackAddress(hostname.replace(/^\[|\]$/g, ""));
}

/**
 * Plan 173 M1: 모델 서버(provider) 요청이 쓸 fetch — safeFetch 와 **응답 해석(fetch 구현 · content-encoding 디코더)만** 공유한다.
 * DNS 핀 · 사설망 차단 · `redirect: "manual"` 은 싣지 않는다: provider 는 사용자가 설정한 끝점이고 127.0.0.1 · 사설 주소가
 * 정상이다(redirect 정책은 `ProviderFetch` 가 `"error"` 로 따로 정한다). npm undici 를 불러올 수 없으면 전역 fetch 로 물러난다.
 *
 * 고르는 순서(조정자 결정 2026-10-28):
 * 1. 전역 fetch 가 이 모듈을 불러온 뒤 바뀌었다(시험 대역) → 그것.
 * 2. 끝점이 loopback → npm undici(기본 · 이 경로에는 프록시 · 사내 CA 가 끼지 않는다).
 * 3. 호스트가 전역 fetch 를 감쌌다(`hostPatchedGlobalFetch` — VS Code 확장 호스트) → 호스트 fetch 를 유지한다.
 * 4. 그 밖 → npm undici.
 *
 * **절충(3):** VS Code 안에서 원격 끝점으로 가는 요청은 호스트 fetch(그 안의 Electron/Node 내장 undici 디코더 — GHSA-xjj6-f33q-929c 에
 * 취약할 수 있다)로 응답을 해석한다. 대신 사용자의 프록시 설정과 시스템 인증서(사내 CA)가 유지된다 — npm undici 로 바꾸면 사내망에서
 * 원격 provider 연결이 끊긴다. 취약 디코더는 악성 서버가 겹친 content-encoding 을 보낼 때만 문제이고, 원격 provider 는 사용자가 고른
 * 끝점이다. 로컬 서버(가장 흔한 구성)는 2 로 항상 패치된 판을 쓴다.
 *
 * 판별 근거: VS Code 1.143.1 의 `__vscodeOriginalFetch` 표지. 표지가 없는 이전 판은 원격 끝점도 npm undici 를 쓴다(프록시 유실).
 */
export async function providerResponseFetch(url: string): Promise<UndiciFetch> {
  await loadUndiciAgentCtor();
  const globalFetch = globalThis.fetch as UndiciFetch;
  if (globalFetch !== HOST_FETCH_AT_LOAD) return globalFetch;
  if (isLoopbackEndpoint(url)) return undiciFetch ?? globalFetch;
  if (hostPatchedGlobalFetch()) return globalFetch;
  return undiciFetch ?? globalFetch;
}

let providerDispatcher: unknown;

/**
 * QA1029 T2(CLI-BUG-013 · VSCODE-BUG-005): provider 요청이 npm undici fetch 로 갈 때 쓸 dispatcher — undici 자체의 머리글 · 본문
 * 시간 제한(기본 **300초**, `undici/lib/dispatcher/client.js` 의 `300e3`)을 끈다. 그 값이 사용자 설정보다 먼저 발화했다: 응답 없는
 * 서버에서 `requestTimeout=900` · `firstTokenTimeoutMs=600000` 이어도 300초마다 `fetch failed`(원인 `UND_ERR_HEADERS_TIMEOUT`)로
 * 끊겨 network 실패로 재시도됐고, 화면은 "600초 후 중단" 을 말했다(실측 305초 간격). 시간 제한은 `ProviderFetch` 의 요청 시간 ·
 * provider 유휴 타이머 · 런타임 정지 감시 셋이 정한다 — 사용자가 고른 숫자만 남긴다. 호스트 fetch(VS Code 원격 끝점)에는 이
 * dispatcher 를 줄 수 없다(다른 undici 판) — 그 경로는 `ProviderFetch` 가 300초 끊김을 시간 초과로 정확히 이름 붙인다.
 */
export function providerResponseDispatcher(fetchFn: unknown): unknown {
  if (!undiciFetch || fetchFn !== undiciFetch || !undiciAgentCtor) return undefined;
  providerDispatcher ??= new undiciAgentCtor({ headersTimeout: 0, bodyTimeout: 0 });
  return providerDispatcher;
}

/** 응답을 누가 해석하는가 — `npm-undici`(설치된 패치 판) · `host-fetch`(호스트 내장, 판을 고를 수 없다) · `uninitialized`. */
export function safeFetchResponseDecoder(): "npm-undici" | "host-fetch" | "uninitialized" {
  if (undiciLoadState === "uninitialized") return "uninitialized";
  return undiciFetch ? "npm-undici" : "host-fetch";
}

async function loadUndiciAgentCtor(): Promise<UndiciAgentCtor | undefined> {
  if (!undiciAgentCtorPromise) {
    undiciAgentCtorPromise = (async () => {
      try {
        const mod = await (import("undici" as string) as Promise<{ Agent?: UndiciAgentCtor; fetch?: UndiciFetch }>);
        if (mod.Agent) {
          undiciLoadState = "active";
          undiciAgentCtor = mod.Agent;
          if (typeof mod.fetch === "function") undiciFetch = mod.fetch;
          return mod.Agent;
        }
        undiciLoadState = "unavailable";
        return undefined;
      } catch {
        undiciLoadState = "unavailable";
        const cause = runtimeBelowUndiciMinimum()
          ? `Node ${process.versions.node} is below undici's minimum ${UNDICI_MIN_NODE}`
          : "undici not found";
        // 웹 가져오기(safeFetch)와 모델 서버 요청(providerFetch)이 같은 적재를 공유한다 — 처음 부른 쪽과 무관하게 두 결과를 다 말한다.
        safeDiagnosticWrite(process.stderr, `npm undici unavailable — ${cause}; web fetch DNS pinning reduced to validation-time check, and web and model-server responses are decoded by the host's built-in fetch\n`);
        return undefined;
      }
    })();
  }
  return undiciAgentCtorPromise;
}

/**
 * Plan 131 (CR-07 option A): undici's own `engines.node`. DNS pinning is a security boundary, and the
 * only thing that silently switches it off is a runtime below this floor — so the floor has to be
 * stated somewhere the running program can compare against, not just in `package.json` (which a VSIX
 * cannot reliably read from disk at runtime).
 *
 * `scripts/verify-runtime-matrix.mjs` asserts this constant, `package.json.engines.node`, and the
 * installed undici's `engines.node` in the lockfile are the SAME value. That is what keeps the next
 * undici bump from silently invalidating the claim — the gate fails instead of the boundary going
 * quiet, which is the failure mode CR-07 was opened for.
 */
export const UNDICI_MIN_NODE = "20.18.1";

/** Numeric-triple compare. Enough for Node versions; deliberately not a semver dependency. Exported for test. */
export function meetsMinimum(actual: string, minimum: string): boolean {
  const parse = (value: string) => value.split(".").map((part) => Number.parseInt(part, 10) || 0);
  const [aMajor, aMinor, aPatch] = parse(actual);
  const [mMajor, mMinor, mPatch] = parse(minimum);
  if (aMajor !== mMajor) return aMajor > mMajor;
  if (aMinor !== mMinor) return aMinor > mMinor;
  return aPatch >= mPatch;
}

/** True when THIS runtime is below undici's minimum — i.e. the import is expected to fail here. */
export function runtimeBelowUndiciMinimum(): boolean {
  return !meetsMinimum(process.versions.node, UNDICI_MIN_NODE);
}

export interface SafeFetchDnsPinningStatus {
  state: "active" | "unavailable" | "uninitialized";
  message: string;
}

export async function safeFetchDnsPinningStatus(): Promise<SafeFetchDnsPinningStatus> {
  await loadUndiciAgentCtor();
  if (undiciLoadState === "active") {
    return {
      state: "active",
      message: undiciFetch
        ? "undici Agent loaded; connect-time DNS pinning enabled; responses decoded by the bundled undici fetch"
        : "undici Agent loaded; connect-time DNS pinning enabled; responses decoded by the host's built-in fetch (bundled undici has no fetch)",
    };
  }
  // Name the cause when it is knowable. "undici unavailable" told the user nothing actionable; a host
  // below the floor is the one cause they can actually fix (upgrade VS Code / Node), and stating it
  // is what stops a manifest floor that turns out to be too low from degrading in silence.
  if (runtimeBelowUndiciMinimum()) {
    return {
      state: "unavailable",
      message: `undici requires Node >= ${UNDICI_MIN_NODE} but this runtime is Node ${process.versions.node} — DNS pinning is OFF (validation-time check only) and responses are decoded by the host's built-in fetch. Upgrade the host to restore it.`,
    };
  }
  return { state: "unavailable", message: "undici unavailable; falling back to validation-time DNS check only; responses decoded by the host's built-in fetch" };
}

/**
 * Plan 131 (CR-07): the runtime that produced the DNS-pinning state, for the doctor surfaces.
 *
 * `unavailable` on its own is not actionable — undici's minimum Node is the prime suspect, and the
 * VS Code extension host runs the bundled Electron Node, NOT the CLI's. Without the version printed
 * next to the state, the "which Node does the minimum supported host actually have?" measurement
 * CR-07 is blocked on cannot be taken from a normal install. This only REPORTS the runtime; the
 * verdict against `UNDICI_MIN_NODE` lives in `safeFetchDnsPinningStatus()`, and that floor is kept
 * honest by `scripts/verify-runtime-matrix.mjs` rather than by a comment.
 */
export function safeFetchRuntimeDescriptor(): string {
  const electron = process.versions.electron;
  return `node ${process.versions.node}${electron ? ` / electron ${electron}` : ""} (${process.platform}-${process.arch})`;
}

async function tryCreatePinnedDispatcher(addresses: string[]): Promise<unknown | undefined> {
  if (addresses.length === 0) return undefined;
  const Agent = await loadUndiciAgentCtor();
  if (!Agent) return undefined;
  // Round-robin through all validated addresses so that a single unreachable IP
  // does not permanently block the connection when fallbacks are available.
  let addressIndex = 0;
  return new Agent({
    connect: {
      lookup: (_hostname, _opts, callback) => {
        const addr = addresses[addressIndex % addresses.length];
        addressIndex += 1;
        callback(null, addr, addr.includes(":") ? 6 : 4);
      },
    },
  });
}

/** Plan 117 F-06: default hard cap on how many BODY bytes are buffered in memory. A response with no
 * (or a huge) Content-Length previously accumulated the entire decoded string before the caller sliced
 * it, so a multi-GB or infinite stream could exhaust memory. Callers that already slice small outputs
 * (web_fetch → 20k chars) never reach this; it is a backstop against pathological/hostile responses. */
const DEFAULT_MAX_BODY_BYTES = 8 * 1024 * 1024;

export async function readBodyWithTimeout(
  response: Response,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  signal?: AbortSignal,
  maxBodyBytes = DEFAULT_MAX_BODY_BYTES,
): Promise<string> {
  const body = response.body;
  if (!body) return "";
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let timedOut = false;
  let upstreamAborted = false;
  let capExceeded = false;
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
  let byteCount = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) {
        // Plan 117 F-06: stop accumulating past the cap. Cancel the reader (releases the connection)
        // and return the bytes collected so far rather than buffering unbounded input. Truncate WITHIN
        // this chunk when it alone pushes past the cap (a whole body can arrive as one chunk), so the
        // cap is real. Returning the truncated prefix (not throwing) keeps web_fetch usable — it slices
        // to 20k chars anyway.
        if (maxBodyBytes > 0 && byteCount + value.length > maxBodyBytes) {
          capExceeded = true;
          const remaining = Math.max(0, maxBodyBytes - byteCount);
          if (remaining > 0) chunks += decoder.decode(value.subarray(0, remaining), { stream: true });
          byteCount = maxBodyBytes;
          reader.cancel(new Error("body read exceeded max bytes")).catch(() => undefined);
          break;
        }
        byteCount += value.length;
        chunks += decoder.decode(value, { stream: true });
      }
    }
    if (timedOut) throw new Error(`safeFetch body read timed out after ${timeoutMs}ms`);
    if (upstreamAborted) throw new Error("safeFetch body read aborted");
    chunks += decoder.decode();
    return chunks;
  } catch (error) {
    if (timedOut) throw new Error(`safeFetch body read timed out after ${timeoutMs}ms`);
    if (upstreamAborted) throw new Error("safeFetch body read aborted");
    // A cancel() we triggered for the byte cap surfaces here as a read error on the cancelled reader —
    // return the truncated content already collected instead of propagating that internal cancel.
    if (capExceeded) return chunks;
    throw error;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", onAbort);
  }
}

export function parseSafeFetchUrl(rawUrl: string): URL {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    throw new Error("invalid URL");
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") throw new Error("only http(s) URLs are allowed");
  if (!url.hostname) throw new Error("URL hostname is required");
  if (url.username || url.password) throw new Error("URL credentials are not allowed");
  return url;
}

export async function resolveHostAddresses(hostname: string, resolver: SafeFetchLookup = dnsLookupAll): Promise<string[]> {
  const host = normalizeAddress(hostname).toLowerCase();
  if (host === "localhost" || host.endsWith(".localhost")) return ["127.0.0.1"];
  if (isIpLiteral(host)) return [host];
  const addresses = await resolver(host);
  if (addresses.length === 0) throw new Error(`host resolved to no addresses: ${hostname}`);
  return addresses.map(normalizeAddress);
}

/**
 * Is this resolved address this machine?
 *
 * Only the loopback forms — `127.0.0.0/8`, `::1`, and their IPv4-mapped
 * spellings. Everything else `isBlockedNetworkAddress` refuses stays refused
 * under `allowLoopback`; a private LAN address is somebody else's machine.
 */
export function isLoopbackAddress(address: string): boolean {
  const normalized = normalizeAddress(address).toLowerCase();
  const ipv4 = parseIpv4(normalized);
  if (ipv4) return ipv4[0] === 127;
  if (normalized === "::1" || /^(?:0+:){7}0*1$/.test(normalized)) return true;
  const mappedDotted = normalized.match(/^::ffff:(\d{1,3}(?:\.\d{1,3}){3})$/i)?.[1];
  if (mappedDotted) return isLoopbackAddress(mappedDotted);
  const mappedHex = normalized.match(/^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/i);
  if (mappedHex) return parseInt(mappedHex[1]!, 16) >> 8 === 127;
  return false;
}

export function isBlockedNetworkAddress(address: string): boolean {
  const normalized = normalizeAddress(address).toLowerCase();
  const ipv4 = parseIpv4(normalized);
  if (ipv4) return isBlockedIpv4(ipv4);
  if (normalized.includes(":")) return isBlockedIpv6(normalized);
  return false;
}

interface DnsCacheEntry {
  addresses: string[];
  expiresAt: number;
}

const DNS_CACHE_TTL_MS = 30000;
const DNS_CACHE_MAX_ENTRIES = 256;
const dnsCache = new Map<string, DnsCacheEntry>();

async function dnsLookupAll(hostname: string): Promise<string[]> {
  const now = Date.now();
  const cached = dnsCache.get(hostname);
  if (cached && cached.expiresAt > now) return cached.addresses;
  const records = await lookup(hostname, { all: true, verbatim: true });
  const addresses = records.map((record) => record.address);
  if (dnsCache.size >= DNS_CACHE_MAX_ENTRIES) {
    const oldestKey = dnsCache.keys().next().value;
    if (oldestKey !== undefined) dnsCache.delete(oldestKey);
  }
  dnsCache.set(hostname, { addresses, expiresAt: now + DNS_CACHE_TTL_MS });
  return addresses;
}

function normalizeAddress(value: string): string {
  return value.replace(/^\[/, "").replace(/\]$/, "").replace(/%.*$/, "");
}

function isIpLiteral(value: string): boolean {
  return parseIpv4(value) !== undefined || value.includes(":");
}

function parseIpv4(value: string): [number, number, number, number] | undefined {
  const parts = value.split(".");
  if (parts.length !== 4) return undefined;
  const octets = parts.map((part) => (part.match(/^\d{1,3}$/) ? Number(part) : Number.NaN));
  if (octets.some((octet) => !Number.isInteger(octet) || octet < 0 || octet > 255)) return undefined;
  return octets as [number, number, number, number];
}

function isBlockedIpv4([a, b]: [number, number, number, number]): boolean {
  if (a === 0 || a === 10 || a === 127) return true;
  if (a === 169 && b === 254) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 192 && b === 168) return true;
  if (a === 100 && b >= 64 && b <= 127) return true;
  if (a === 192 && b === 0) return true;
  if (a === 198 && (b === 18 || b === 19)) return true;
  if (a >= 224) return true;
  return false;
}

function isBlockedIpv6(value: string): boolean {
  if (value === "::" || value === "::1") return true;
  if (/^(?:0+:){7}0*$/.test(value)) return true;
  if (/^(?:0+:){7}0*1$/.test(value)) return true;
  if (value.startsWith("fe80:")) return true;
  if (/^f[cd][0-9a-f]{2}:/i.test(value)) return true;
  // ::ffff:d.d.d.d — dotted-decimal IPv4-mapped form
  const mappedDotted = value.match(/^::ffff:(\d{1,3}(?:\.\d{1,3}){3})$/i)?.[1];
  if (mappedDotted) return isBlockedNetworkAddress(mappedDotted);
  // ::ffff:hhhh:hhhh — hex-word IPv4-mapped form (e.g. ::ffff:7f00:1 = 127.0.0.1)
  const mappedHex = value.match(/^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/i);
  if (mappedHex) {
    const hi = parseInt(mappedHex[1], 16);
    const lo = parseInt(mappedHex[2], 16);
    const dotted = `${(hi >> 8) & 0xff}.${hi & 0xff}.${(lo >> 8) & 0xff}.${lo & 0xff}`;
    return isBlockedNetworkAddress(dotted);
  }
  return false;
}

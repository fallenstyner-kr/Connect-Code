/*
 * 서버 계측 감지 (Plan 167 F-05 · Plan 166 D-08 "감지해서 있는 것만").
 *
 * 서버 종류를 가정하지 않는다. openai-compat 프로필의 서버에 계측 경로를 **시도**하고, 답한 것만 쓴다.
 *
 *   1. GET  {origin}/props                              llama.cpp — `default_generation_settings.n_ctx` → 서버 창
 *   2. GET  {origin}/health                             숫자 `max_context` → 서버 창(`service:"strata"` 면 그 형식 확인)
 *   3. GET  {base}/models                               해당 모델의 숫자 `max_model_len` → 서버 창. `meta.n_ctx_train` 은
 *                                                       학습 길이라 실행 창이 아니다 — 쓰지 않는다
 *   4. POST {base}/chat/completions/input_tokens        200 + 숫자 `input_tokens` → 토큰 계수 능력 `chat-input-tokens`
 *   5. POST {origin}/tokenize (4 가 실패할 때만)          200 + `tokens` 배열 → 능력 `tokenize`
 *
 * 실패는 전부 조용히 "모름"이다. 1~3 은 함께 보내고, 4·5 는 **origin 이 루프백·사설망이거나 1·2 에서 서버 형식이 확인된
 * 경우에만** 보낸다 — 모르는 경로를 생성 요청으로 라우팅해 과금하는 게이트웨이가 있을 수 있다(Plan 167 F-05 과금 위험).
 *
 * 안전 규칙:
 * - 요청은 설정된 baseUrl 과 **같은 origin** 에만 간다. `ProviderFetch` 의 `redirect:"error"` 를 그대로 쓰므로 리다이렉트를
 *   따라가 다른 origin 에 인증 헤더를 보내지 않는다(§4.1, V-45).
 * - origin 루트 경로(1·2·5 번)는 **origin 이 곧 LLM 서버일 때만** — baseUrl 경로가 비었거나 `/`·`/v1` 류이거나, 로컬·사설
 *   주소일 때(`mayProbeOriginRoot`). 원격 경로형 baseUrl(`https://host/api/llm/openai` 등 게이트웨이)은 3·4 번(baseUrl 하위)만
 *   보낸다 — 같은 origin 의 루트를 다른 백엔드가 처리하면 키가 그쪽으로 간다(리뷰 보안 M-2).
 * - 서버 응답은 신뢰하지 않는다 — 본문 1 MiB 상한, 타입 검사, 창은 정수이고 2,048(`MIN_ANSWER_TOKENS`×2) ~ 10,000,000
 *   범위일 때만. 그보다 작은 창은 답 공간도 못 두므로 서버 값이든 캐시 값이든 "모름"으로 본다.
 * - 요청 하나(머리글 + 본문)마다 3초 상한, run 의 AbortSignal 연결. run 은 이 탐침을 최대 1.5초만 기다린다(`capabilitiesFor`).
 *
 * 영속 캐시 `.connect-code/server-capabilities.json`: CLI 는 턴마다, VS2022 는 프롬프트마다 새 프로세스라 메모리 캐시로는 매
 * 턴 탐침한다. 키는 provider 설정 지문(`providerConfigDigest` — 엔진·주소·**실행 모델**의 해시) + 인증 지문(키 해시 앞 8자,
 * 자리표시 키는 `no-key`). 성공 TTL 10분 · 실패 TTL 5분. 쓰기는 `withFileLock` + `writeJsonAtomic`, 잠금 안에서 read-merge. 같은
 * 파일에 `stream_options` 거절 사실(F-06)과 `strict-reasoning-echo` 능력(F-15 — 키에 모델이 들어가므로 (origin, 모델) 단위, 성공
 * TTL)도 둔다. 둘 다 시각 하나뿐이고 거절 본문은 남기지 않는다. 롤백은 이 파일을 지우는 것이다(다음 400 에서 다시 판단).
 *
 * 이 파일은 작업공간 안이라 저장소가 심을 수 있다(리뷰 보안 M-1/M-7). 그래서 읽을 때 다시 검증한다: 일반 파일 · 256 KiB 이하만,
 * 레코드는 앞에서 64개 · 키 128자 이하, 만료 시각이 지금 + TTL(+1분 시계 오차)을 넘으면 그 기억은 없는 것, `updatedAt` 이
 * 미래면 레코드를 버린다. 같은 프로세스에서는 파일 지문(mtime · 크기 · inode)이 같으면 다시 읽지 않는다(요청마다 읽던 것, L-2).
 *
 * 로그 계약: 계측 없음 — 이 모듈은 로거를 받지 않고 아무것도 기록하지 않는다. 캐시 파일에는 키·주소 원문·응답 본문을
 * 쓰지 않는다(지문과 해석한 숫자·능력 이름만). 탐침·캐시 쓰기 실패는 "모름"으로 끝나고 실행에 무해하다 — 다음 run 이
 * 다시 탐침한다.
 */
import { createHash } from "node:crypto";
import { readFileSync, statSync } from "node:fs";
import { mkdir } from "node:fs/promises";
import * as path from "node:path";
import type { ServerProfile } from "../config/schema.js";
import { MIN_ANSWER_TOKENS } from "../engine/runtime/ContextBudgetPlanner.js";
import { providerConfigDigest } from "../engine/runtime/ContextWindowRegistry.js";
import { withFileLock, writeJsonAtomic } from "../engine/runtime/AtomicFile.js";
import { providerFetch, readBodyText } from "./ProviderFetch.js";
import { isLocalProviderEndpoint } from "./ProviderRequestCoordinator.js";
import { openAiCompatUrl } from "./url.js";
import { workspaceStatePaths } from "../engine/runtime/WorkspaceDataPaths.js";

/** 탐침 요청 하나의 상한(ms). 설정으로 노출하지 않는다(Plan 167 §5). */
export const PROBE_REQUEST_TIMEOUT_MS = 3_000;
/** 송신 전 정확 계수 요청 하나의 상한(ms, Plan 167 F-05 "타임아웃 2초") — 머리글과 본문을 합친 시간이다. 넘으면 추정으로 판정한다. */
export const COUNT_REQUEST_TIMEOUT_MS = 2_000;
/** run 시작이 탐침을 기다리는 상한(ms). 넘으면 "모름"으로 진행하고 탐침은 뒤에서 끝나 캐시에 남는다. */
export const PROBE_RUN_WAIT_MS = 1_500;
/** 탐침 전체(1~5 번)의 상한 = 요청 상한 × 이 값. 요청 상한이 3초면 6초. */
const PROBE_TOTAL_DEADLINE_FACTOR = 2;
const SUCCESS_TTL_MS = 10 * 60_000;
const FAILURE_TTL_MS = 5 * 60_000;
/** 읽은 시각이 기록 시각보다 이만큼 앞서 보여도 받아 준다(같은 기계의 프로세스끼리는 시계가 같다 — 여유분일 뿐). */
const CLOCK_SKEW_MS = 60_000;
const MAX_PROBE_BODY_BYTES = 1024 * 1024;
const MAX_RECORDS = 64;
/** 캐시 파일 상한. 64 레코드면 수십 KiB 다 — 넘으면 손으로 만든 파일이다(리뷰 보안 L-2). */
const MAX_CACHE_FILE_BYTES = 256 * 1024;
/** 키는 `providerConfigDigest`(짧은 해시) + `:` + 인증 지문이다. 이보다 길면 이 모듈이 쓴 키가 아니다. */
const MAX_KEY_LENGTH = 128;
/**
 * 창으로 받아들이는 띠. 하한은 송신 전 게이트의 최소 답 공간 두 배 — 그보다 작은 창은 답 공간도 못 두므로 해석 오류(또는 심은
 * 값)로 본다(리뷰 보안 M-1/M-7). 상한은 `ContextWindowRegistry` 의 학습 창과 같다.
 */
const MIN_WINDOW_TOKENS = Math.max(256, MIN_ANSWER_TOKENS * 2);
const MAX_WINDOW_TOKENS = 10_000_000;
/** 서버 계수의 절대 상한(리뷰 보안 L-6) — 창 상한과 같다. 넘는 수는 해석 오류다. */
const MAX_COUNTED_TOKENS = 10_000_000;

/** `overflow-error`(Plan 167 F-04): 초과 오류 본문이 밝힌 창(llama.cpp `n_ctx` 등) — 탐침이 아니라 그 서버의 거절이 말한 값. */
export type ServerWindowOrigin = "props" | "health" | "models" | "overflow-error";
export type ServerKind = "llama.cpp" | "strata";
export type TokenCounterCapability = "chat-input-tokens" | "tokenize";

/** 서버가 알려 준 것. 필드가 없으면 "모름"이다. */
export interface ServerCapabilities {
  /** 서버가 보고한 실행 창(토큰). `resolveWindow` 의 `server-reported` 출처가 된다. */
  windowTokens?: number;
  windowOrigin?: ServerWindowOrigin;
  /** 응답 형식으로 확인한 서버 종류. 4·5 번 탐침을 원격에도 허용하는 근거다. */
  serverKind?: ServerKind;
  /** 정확한 입력 토큰 계수 능력. `doctor` 가 보여 주고, `chat-input-tokens` 면 송신 전 게이트(F-03)가 `countInputTokens` 로 쓴다. */
  tokenCounter?: TokenCounterCapability;
}

// ── 순수 판정부 ──────────────────────────────────────────────────────────────

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : undefined;
}

function windowTokensFrom(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && value >= MIN_WINDOW_TOKENS && value <= MAX_WINDOW_TOKENS ? value : undefined;
}

/** `GET /props` (llama.cpp). `default_generation_settings` 객체가 있으면 llama.cpp 형식으로 본다. */
export function interpretPropsBody(body: unknown): { windowTokens?: number; llamaCpp: boolean } {
  const generation = asRecord(asRecord(body)?.default_generation_settings);
  if (!generation) return { llamaCpp: false };
  return { windowTokens: windowTokensFrom(generation.n_ctx), llamaCpp: true };
}

/** `GET /health`. 숫자 `max_context` 만 창으로 읽는다. `service:"strata"` 는 형식 확인이다. */
export function interpretHealthBody(body: unknown): { windowTokens?: number; strata: boolean } {
  const record = asRecord(body);
  return { windowTokens: windowTokensFrom(record?.max_context), strata: record?.service === "strata" };
}

/** `GET {base}/models`. 해당 모델 항목의 `max_model_len` 만 창이다 — `meta.n_ctx_train`(학습 길이)은 쓰지 않는다. */
export function interpretModelsBody(body: unknown, model: string): { windowTokens?: number } {
  const data = asRecord(body)?.data;
  if (!Array.isArray(data) || !model) return {};
  const entry = data.map(asRecord).find((item) => item?.id === model);
  return { windowTokens: windowTokensFrom(entry?.max_model_len) };
}

export function interpretInputTokensBody(body: unknown): boolean {
  const count = asRecord(body)?.input_tokens;
  return typeof count === "number" && Number.isInteger(count) && count >= 0;
}

export function interpretTokenizeBody(body: unknown): boolean {
  return Array.isArray(asRecord(body)?.tokens);
}

/** 4·5 번(토큰 계수) 탐침을 보내도 되는가 — 루프백·사설망이거나, 1·2 번에서 서버 형식이 확인됐을 때만. */
export function mayProbeTokenCounter(baseUrl: string, serverKind: ServerKind | undefined): boolean {
  return serverKind !== undefined || (baseUrl.trim() !== "" && isLocalProviderEndpoint(baseUrl));
}

/**
 * origin 루트 경로(`/props` · `/health` · `/tokenize`)를 탐침해도 되는가 (리뷰 보안 M-2). 인증 머리글을 싣는 요청이 baseUrl 의
 * 범위를 벗어나므로, origin 이 곧 LLM 서버일 때만 — baseUrl 경로가 비었거나 `/`·`/v1` 류이거나, 로컬·사설 주소일 때.
 * 원격 경로형(`https://host/api/llm/openai`, `https://host/api/v1`)은 같은 origin 의 루트를 다른 백엔드가 처리할 수 있다.
 */
export function mayProbeOriginRoot(baseUrl: string): boolean {
  let pathname: string;
  try {
    pathname = new URL(baseUrl).pathname.replace(/\/+$/, "");
  } catch {
    return false;
  }
  return pathname === "" || /^\/v\d+$/i.test(pathname) || isLocalProviderEndpoint(baseUrl);
}

/**
 * 서버 계수가 믿을 만한 띠 (리뷰 보안 L-6) — 송신 전 게이트(호출자)가 문자 계열 하한식과 추정치로 만들어
 * `countInputTokens` 의 `sanityRange` 로 넘긴다. 하한식의 절반보다 작거나 추정의 20배보다 크면 계수가 아니라 해석 오류다.
 */
export function serverCountSanityRange(scriptLower: number, estimate: number): { min: number; max: number } {
  return { min: Math.floor(Math.max(0, scriptLower) * 0.5), max: Math.ceil(Math.max(0, estimate) * 20) };
}

/**
 * 문서에 적힌 "키 없음" 자리표시 값들(vLLM `EMPTY`, llama.cpp `sk-no-key-required`, LM Studio `lm-studio`, Ollama `ollama` …).
 * 이 값들의 해시 앞 8자는 사전으로 바로 되찾을 수 있으므로 지문 대신 `no-key` 로 고정한다(리뷰 보안 L-4 최소 완화 — 실제 키의
 * 지문을 설치별 HMAC 으로 바꾸는 것은 후속).
 */
const PLACEHOLDER_API_KEYS = new Set(["empty", "none", "null", "dummy", "not-needed", "no-key", "sk-no-key-required", "lm-studio", "ollama"]);

/** 키 자체는 어디에도 남기지 않는다 — 해시 앞 8자. 키가 없으면 `anon`, 자리표시 키면 `no-key`. */
export function authFingerprint(apiKey: string | undefined): string {
  if (!apiKey) return "anon";
  if (PLACEHOLDER_API_KEYS.has(apiKey.trim().toLowerCase())) return "no-key";
  return createHash("sha256").update(apiKey, "utf8").digest("hex").slice(0, 8);
}

/**
 * 캐시 키 — provider 설정 지문 + 인증 지문. 키가 바뀌면(다른 계정·권한) 다른 항목이다. 모델은 **요청이 실제로 쓰는 모델**이어야
 * 한다 — 실행 모델이 프로필 모델과 다르면 `{ ...profile, model }` 를 넘긴다(리뷰 M-15, F-15 의 능력 키와 같은 규칙).
 */
export function serverCapabilityKey(profile: ServerProfile, apiKey: string | undefined): string {
  return `${providerConfigDigest(profile)}:${authFingerprint(apiKey)}`;
}

/** 실행 모델(`model`)이 있으면 그 모델로 바꾼 프로필 — 캐시 키와 탐침 대상이 같은 모델을 본다. */
function profileForModel(profile: ServerProfile, model: string | undefined): ServerProfile {
  const effective = model?.trim();
  return effective && effective !== profile.model ? { ...profile, model: effective } : profile;
}

function hasAnyCapability(capabilities: ServerCapabilities): boolean {
  return capabilities.windowTokens !== undefined || capabilities.serverKind !== undefined || capabilities.tokenCounter !== undefined;
}

/** 저장·조회 경계에서 쓰는 검증 — 파일도 외부 입력이다(손으로 고칠 수 있다). */
function sanitizeCapabilities(value: unknown): ServerCapabilities {
  const record = asRecord(value) ?? {};
  const out: ServerCapabilities = {};
  const windowTokens = windowTokensFrom(record.windowTokens);
  if (windowTokens !== undefined) {
    out.windowTokens = windowTokens;
    if (record.windowOrigin === "props" || record.windowOrigin === "health" || record.windowOrigin === "models" || record.windowOrigin === "overflow-error") out.windowOrigin = record.windowOrigin;
  }
  if (record.serverKind === "llama.cpp" || record.serverKind === "strata") out.serverKind = record.serverKind;
  if (record.tokenCounter === "chat-input-tokens" || record.tokenCounter === "tokenize") out.tokenCounter = record.tokenCounter;
  return out;
}

// ── HTTP 부 ──────────────────────────────────────────────────────────────────

/**
 * 요청 하나. `timeoutMs` 는 머리글과 본문을 **합친** 상한이다 — 마감 신호 하나를 연결 · 본문 읽기에 같이 건다(리뷰 L-11: 전에는
 * 머리글과 본문에 따로 걸려 2초 계수가 최대 4초였다). `AbortSignal.timeout` 의 타이머는 프로세스를 붙잡지 않는다.
 */
async function fetchJson(url: string, init: RequestInit, timeoutMs: number, signal: AbortSignal | undefined): Promise<unknown> {
  const deadline = AbortSignal.timeout(Math.max(1, timeoutMs));
  const bounded = signal ? AbortSignal.any([signal, deadline]) : deadline;
  try {
    const response = await providerFetch(url, init, { timeoutMs, signal: bounded });
    if (!response.ok) {
      await response.body?.cancel().catch(() => undefined);
      return undefined;
    }
    return JSON.parse(await readBodyText(response, timeoutMs, bounded, MAX_PROBE_BODY_BYTES));
  } catch {
    return undefined;
  }
}

export interface ProbeTarget {
  baseUrl: string;
  apiKey?: string;
  model: string;
}

/** 1~5 번을 시도한다. 던지지 않는다 — 실패는 그 필드가 없는 결과다. */
export async function probeServerCapabilities(target: ProbeTarget, options: { timeoutMs?: number; signal?: AbortSignal } = {}): Promise<ServerCapabilities> {
  let origin: string;
  try {
    const url = new URL(target.baseUrl);
    if (url.protocol !== "http:" && url.protocol !== "https:") return {};
    origin = url.origin;
  } catch {
    return {};
  }
  const timeoutMs = options.timeoutMs ?? PROBE_REQUEST_TIMEOUT_MS;
  // 전체 상한: 머리글 뒤 본문에서 멈추는 서버라도 탐침 전체가 이 안에서 끝난다 — run 이 끝난 CLI 프로세스를 오래 붙잡지 않게.
  // `AbortSignal.timeout` 의 타이머는 프로세스를 살려 두지 않는다.
  const deadline = AbortSignal.timeout(Math.max(1, timeoutMs) * PROBE_TOTAL_DEADLINE_FACTOR);
  const signal = options.signal ? AbortSignal.any([options.signal, deadline]) : deadline;
  const auth: Record<string, string> = target.apiKey ? { authorization: `Bearer ${target.apiKey}` } : {};
  const get = (url: string) => fetchJson(url, { method: "GET", headers: { ...auth, accept: "application/json" } }, timeoutMs, signal);
  const post = (url: string, body: unknown) =>
    fetchJson(url, { method: "POST", headers: { ...auth, accept: "application/json", "content-type": "application/json" }, body: JSON.stringify(body) }, timeoutMs, signal);

  // 리뷰 보안 M-2: origin 루트(1·2·5 번)는 origin 이 곧 LLM 서버일 때만. 원격 경로형 baseUrl 은 baseUrl 하위(3·4 번)만.
  const rootAllowed = mayProbeOriginRoot(target.baseUrl);
  const [props, health, models] = await Promise.all([
    rootAllowed ? get(`${origin}/props`) : undefined,
    rootAllowed ? get(`${origin}/health`) : undefined,
    get(openAiCompatUrl(target.baseUrl, "models")),
  ]);
  const fromProps = interpretPropsBody(props);
  const fromHealth = interpretHealthBody(health);
  const fromModels = interpretModelsBody(models, target.model);

  const capabilities: ServerCapabilities = {};
  if (fromProps.llamaCpp) capabilities.serverKind = "llama.cpp";
  else if (fromHealth.strata) capabilities.serverKind = "strata";
  // 순서가 우선순위다: 실행 중인 서버가 직접 말한 창(props·health)이 모델 목록의 선언보다 앞선다.
  const windows: Array<[number | undefined, ServerWindowOrigin]> = [[fromProps.windowTokens, "props"], [fromHealth.windowTokens, "health"], [fromModels.windowTokens, "models"]];
  const reported = windows.find(([tokens]) => tokens !== undefined);
  if (reported) {
    capabilities.windowTokens = reported[0];
    capabilities.windowOrigin = reported[1];
  }

  if (!signal.aborted && mayProbeTokenCounter(target.baseUrl, capabilities.serverKind)) {
    // `max_tokens: 1` — 이 경로를 모르고 대화 생성으로 넘기는 서버가 있어도 생성은 한 토큰에서 끝난다(계수 서버는 이 값을 무시한다).
    const counted = await post(openAiCompatUrl(target.baseUrl, "chat/completions/input_tokens"), { model: target.model, messages: [{ role: "user", content: "ping" }], max_tokens: 1 });
    if (interpretInputTokensBody(counted)) capabilities.tokenCounter = "chat-input-tokens";
    else if (!signal.aborted && rootAllowed && interpretTokenizeBody(await post(`${origin}/tokenize`, { content: "ping" }))) capabilities.tokenCounter = "tokenize";
  }
  return capabilities;
}

// ── 영속 캐시 ────────────────────────────────────────────────────────────────

interface CapabilityRecord {
  key: string;
  probe?: { capabilities: ServerCapabilities; expiresAt: string };
  /** F-06: 이 시각까지 `stream_options` 를 싣지 않는다. */
  streamOptionsRejectedUntil?: string;
  /** F-15: 이 시각까지 이 (origin, 모델)은 `strict-reasoning-echo` — 도구 호출 턴에 사고를 처음부터 싣는다. 플래그와 시각만 둔다. */
  reasoningEchoRequiredUntil?: string;
  updatedAt: string;
}

/** 기억할 것이 하나라도 남았나 — 없으면 그 항목을 지운다. */
function hasAnyMemory(record: CapabilityRecord): boolean {
  return Boolean(record.probe || record.streamOptionsRejectedUntil || record.reasoningEchoRequiredUntil);
}

interface CapabilityFile {
  version: 1;
  records: CapabilityRecord[];
}

/**
 * 살아 있는 기억인가 — 만료 전이고, 만료 시각이 지금 + 가장 긴 TTL(+시계 오차) 안이다. 이 모듈은 언제나 "지금 + TTL" 을 쓰므로
 * 그보다 먼 만료는 손으로(또는 저장소가) 심은 값이다 — 버린다(리뷰 보안 M-1/M-7: `expiresAt: 9999…` 가 영구 차단을 만들었다).
 */
function isLive(expiresAt: string | undefined, nowMs: number): boolean {
  if (!expiresAt) return false;
  const at = Date.parse(expiresAt);
  return Number.isFinite(at) && at > nowMs && at <= nowMs + SUCCESS_TTL_MS + CLOCK_SKEW_MS;
}

/**
 * 파일 원문을 레코드로. 앞에서부터 `MAX_RECORDS` 개만 본다(쓰기는 최근 갱신 순으로 그만큼만 남긴다). 키가 너무 길거나,
 * `updatedAt` 이 읽을 수 없거나 미래인 레코드는 버린다. 필드는 아래에 적은 것만 옮긴다.
 */
function parseRecords(raw: string, nowMs: number): Map<string, CapabilityRecord> {
  const records = new Map<string, CapabilityRecord>();
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return records;
  }
  const list = asRecord(parsed)?.records;
  if (!Array.isArray(list)) return records;
  for (const item of list.slice(0, MAX_RECORDS)) {
    const record = asRecord(item);
    if (!record || typeof record.key !== "string" || record.key.length > MAX_KEY_LENGTH || typeof record.updatedAt !== "string") continue;
    const updatedAt = Date.parse(record.updatedAt);
    if (!Number.isFinite(updatedAt) || updatedAt > nowMs + CLOCK_SKEW_MS) continue;
    const probe = asRecord(record.probe);
    records.set(record.key, {
      key: record.key,
      updatedAt: record.updatedAt,
      ...(probe && typeof probe.expiresAt === "string" ? { probe: { capabilities: sanitizeCapabilities(probe.capabilities), expiresAt: probe.expiresAt } } : {}),
      ...(typeof record.streamOptionsRejectedUntil === "string" ? { streamOptionsRejectedUntil: record.streamOptionsRejectedUntil } : {}),
      ...(typeof record.reasoningEchoRequiredUntil === "string" ? { reasoningEchoRequiredUntil: record.reasoningEchoRequiredUntil } : {}),
    });
  }
  return records;
}

/**
 * 캐시 파일의 지문(mtime · 크기 · inode) — 일반 파일이고 `MAX_CACHE_FILE_BYTES` 이하일 때만(리뷰 보안 L-2: 크기 · 종류 검사 없이
 * 동기로 읽었다). 없거나 그 밖이면 undefined — 없는 파일과 같다.
 */
function cacheFileStamp(file: string): string | undefined {
  try {
    const stats = statSync(file);
    return stats.isFile() && stats.size <= MAX_CACHE_FILE_BYTES ? `${stats.mtimeMs}:${stats.size}:${stats.ino}` : undefined;
  } catch {
    return undefined;
  }
}

/** 검사를 통과한 캐시 파일을 레코드로. 없거나 읽을 수 없으면 빈 것. */
function readCacheRecords(file: string, nowMs: number): Map<string, CapabilityRecord> {
  if (cacheFileStamp(file) === undefined) return new Map();
  try {
    return parseRecords(readFileSync(file, "utf8"), nowMs);
  } catch {
    return new Map();
  }
}

export class ServerCapabilityStore {
  /** 마지막으로 읽은 파일의 지문과 레코드(L-2). 지문이 같으면 다시 읽지 않는다 — 다른 프로세스가 쓰면 지문이 바뀐다. */
  private memo: { stamp: string; records: Map<string, CapabilityRecord> } | undefined;

  constructor(private readonly workspaceRoot: string) {}

  filePath(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더(`prepareWorkspaceData` 전이면 기본 이름 폴더). 작업공간에는 쓰지 않는다.
    return workspaceStatePaths(this.workspaceRoot).serverCapabilities;
  }

  /**
   * 동기 조회(run 시작 · 요청마다의 `stream_options` · 사고 재전송 기억). 파일 지문(stat)만 매번 보고, 바뀌었을 때만 다시 읽고
   * 파싱한다 — 다른 프로세스의 기록은 놓치지 않고, 요청마다 읽지는 않는다. 만료 판정(`isLive`)은 부를 때의 시각으로 매번 한다.
   * 돌려준 Map 은 읽기 전용으로 쓴다(memo 와 공유).
   */
  private readSync(nowMs: number): Map<string, CapabilityRecord> {
    const file = this.filePath();
    const stamp = cacheFileStamp(file);
    if (stamp === undefined) return new Map();
    if (this.memo?.stamp === stamp) return this.memo.records;
    let records: Map<string, CapabilityRecord>;
    try {
      records = parseRecords(readFileSync(file, "utf8"), nowMs);
    } catch {
      return new Map();
    }
    this.memo = { stamp, records };
    return records;
  }

  /** 살아 있는 탐침 결과. 실패 결과(아무것도 못 찾음)는 빈 객체 — "이미 물어봤고 모른다" 이므로 다시 묻지 않는다. */
  lookupProbe(key: string, now: Date = new Date()): ServerCapabilities | undefined {
    const probe = this.readSync(now.getTime()).get(key)?.probe;
    return probe && isLive(probe.expiresAt, now.getTime()) ? { ...probe.capabilities } : undefined;
  }

  streamOptionsRejected(key: string, now: Date = new Date()): boolean {
    return isLive(this.readSync(now.getTime()).get(key)?.streamOptionsRejectedUntil, now.getTime());
  }

  recordProbe(key: string, capabilities: ServerCapabilities, now: Date = new Date()): Promise<void> {
    const clean = sanitizeCapabilities(capabilities);
    const ttl = hasAnyCapability(clean) ? SUCCESS_TTL_MS : FAILURE_TTL_MS;
    return this.mutate(key, now, (record) => {
      record.probe = { capabilities: clean, expiresAt: new Date(now.getTime() + ttl).toISOString() };
    });
  }

  recordStreamOptionsRejected(key: string, now: Date = new Date()): Promise<void> {
    return this.mutate(key, now, (record) => {
      record.streamOptionsRejectedUntil = new Date(now.getTime() + SUCCESS_TTL_MS).toISOString();
    });
  }

  /** F-15: 이 키(설정 지문 — 엔진 · 주소 · **모델** — + 인증 지문)가 도구 호출 턴의 사고 재전송을 요구하는가. */
  reasoningEchoRequired(key: string, now: Date = new Date()): boolean {
    return isLive(this.readSync(now.getTime()).get(key)?.reasoningEchoRequiredUntil, now.getTime());
  }

  /**
   * F-15: 사고를 실은 재전송이 **성공한 뒤에만** 부른다(1회 재전송도 400 이면 부르지 않는다 — 오학습 방지). 성공 TTL 을 쓰고,
   * 만료되면 다음 400 에서 다시 판단한다. 400 본문 · 사고 글은 받지도 쓰지도 않는다 — 시각 하나만 남긴다.
   */
  recordReasoningEchoRequired(key: string, now: Date = new Date()): Promise<void> {
    return this.mutate(key, now, (record) => {
      record.reasoningEchoRequiredUntil = new Date(now.getTime() + SUCCESS_TTL_MS).toISOString();
    });
  }

  /**
   * 초과 오류가 밝힌 창으로 그 키의 창을 바꾼다(Plan 167 F-04). 탐침이 찾은 다른 능력(서버 종류·토큰 계수)은 남긴다.
   * 타당 범위 밖의 숫자는 쓰지 않는다. 성공 TTL 을 쓴다 — 서버 자신이 방금 말한 값이다.
   */
  recordReportedWindow(key: string, windowTokens: number, now: Date = new Date()): Promise<void> {
    const tokens = windowTokensFrom(windowTokens);
    if (tokens === undefined) return Promise.resolve();
    return this.mutate(key, now, (record) => {
      const live = record.probe && isLive(record.probe.expiresAt, now.getTime()) ? record.probe.capabilities : {};
      record.probe = { capabilities: { ...live, windowTokens: tokens, windowOrigin: "overflow-error" }, expiresAt: new Date(now.getTime() + SUCCESS_TTL_MS).toISOString() };
    });
  }

  /** overflow 를 받은 키의 창 항목을 지운다 — 다음 run 이 다시 탐침한다. `stream_options` 기억은 남긴다. */
  invalidateWindow(key: string, now: Date = new Date()): Promise<void> {
    return this.mutate(key, now, (record) => {
      delete record.probe;
    });
  }

  private async mutate(key: string, now: Date, change: (record: CapabilityRecord) => void): Promise<void> {
    const file = this.filePath();
    const nowMs = now.getTime();
    await mkdir(path.dirname(file), { recursive: true });
    await withFileLock(`${file}.lock`, async () => {
      // 읽기와 같은 검사(일반 파일 · 크기 · 레코드 수 · 미래 시각)를 거친다 — 심은 값은 여기서 걸러져 다시 쓰이지 않는다.
      const records = readCacheRecords(file, nowMs);
      for (const [recordKey, record] of records) {
        if (record.probe && !isLive(record.probe.expiresAt, nowMs)) delete record.probe;
        if (record.streamOptionsRejectedUntil && !isLive(record.streamOptionsRejectedUntil, nowMs)) delete record.streamOptionsRejectedUntil;
        if (record.reasoningEchoRequiredUntil && !isLive(record.reasoningEchoRequiredUntil, nowMs)) delete record.reasoningEchoRequiredUntil;
        if (!hasAnyMemory(record)) records.delete(recordKey);
      }
      const record = records.get(key) ?? { key, updatedAt: now.toISOString() };
      change(record);
      record.updatedAt = now.toISOString();
      if (hasAnyMemory(record)) records.set(key, record);
      else records.delete(key);
      const kept = [...records.values()].sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt)).slice(0, MAX_RECORDS);
      await writeJsonAtomic(file, { version: 1, records: kept } satisfies CapabilityFile);
      this.memo = undefined;
    });
  }
}

// ── 런타임 주입부 ────────────────────────────────────────────────────────────

export interface ServerCapabilityProbeOptions {
  store: ServerCapabilityStore;
  /** 프로필의 인증 키. 탐침 요청에 붙이고 캐시 키의 지문으로만 쓴다. */
  apiKeyFor: (profile: ServerProfile) => Promise<string | undefined>;
  waitMs?: number;
  timeoutMs?: number;
}

/**
 * run 이 쓰는 입구 (`createRuntimeEnvironment` 가 `contextWindow.serverProbe` 가 켜졌을 때만 만든다).
 *
 * 캐시에 있으면 즉시 답하고, 없으면 탐침을 시작해 최대 `waitMs` 만 기다린다. 기다림이 끝나도 탐침은 계속되어 결과를
 * 캐시에 남긴다(다음 run 이 쓴다). 같은 프로세스에서 같은 키의 탐침은 하나만 돈다.
 */
export class ServerCapabilityProbe {
  private readonly inflight = new Map<string, Promise<ServerCapabilities | undefined>>();

  constructor(private readonly options: ServerCapabilityProbeOptions) {}

  /**
   * `model` 은 이 run 이 실제로 쓰는 모델이다. 캐시 키와 `/models` 의 `max_model_len` 조회가 둘 다 이 모델을 본다(리뷰 M-15 —
   * 전에는 키만 프로필 모델이라 다중 모델 서버에서 모델 B 의 창이 모델 A 키로 10분간 쓰였다). `signal` 은 탐침 요청 전체를
   * 끊는다 — 끊긴 탐침은 "모름"을 기록하지 않는다.
   */
  async capabilitiesFor(profile: ServerProfile, model?: string, signal?: AbortSignal): Promise<ServerCapabilities | undefined> {
    if (profile.engine !== "openai-compat" || !profile.baseUrl.trim()) return undefined;
    const apiKey = await this.options.apiKeyFor(profile).catch(() => undefined);
    const target = profileForModel(profile, model);
    const key = serverCapabilityKey(target, apiKey);
    const cached = this.options.store.lookupProbe(key);
    if (cached) return cached;
    let pending = this.inflight.get(key);
    if (!pending) {
      pending = probeServerCapabilities({ baseUrl: target.baseUrl, apiKey, model: target.model }, { timeoutMs: this.options.timeoutMs, signal })
        .then(async (capabilities) => {
          // 사용자가 멈춘 run 의 탐침은 "모름"을 기록하지 않는다 — 그것은 서버의 사실이 아니다.
          if (!signal?.aborted) await this.options.store.recordProbe(key, capabilities).catch(() => undefined);
          return capabilities;
        })
        .catch(() => undefined)
        .finally(() => this.inflight.delete(key));
      this.inflight.set(key, pending);
    }
    return waitAtMost(pending, this.options.waitMs ?? PROBE_RUN_WAIT_MS);
  }

  /** overflow 를 받은 키의 창 항목을 지운다. `model` 은 `capabilitiesFor` 에 넘긴 실행 모델과 같아야 같은 항목을 지운다(M-15). */
  async invalidateWindow(profile: ServerProfile, model?: string): Promise<void> {
    if (profile.engine !== "openai-compat") return;
    const apiKey = await this.options.apiKeyFor(profile).catch(() => undefined);
    await this.options.store.invalidateWindow(serverCapabilityKey(profileForModel(profile, model), apiKey));
  }

  /**
   * Plan 167 F-03·F-05: 송신 전 게이트가 최종 송신 본문(메시지 + 도구)의 정확한 입력 토큰 수를 묻는다. 능력 `chat-input-tokens` 가
   * 확인된 서버(`capabilitiesFor` 의 결과 — 루프백 · 사설망이거나 형식이 확인된 서버만 그 능력을 얻는다)에만 호출자가 부른다.
   * 같은 origin(`openAiCompatUrl`), `redirect:"error"`(`providerFetch`), 머리글 + 본문 합계 2초 · 응답 본문 1 MiB. 실패는
   * undefined(추정으로 간다). 계수는 1 ~ 10,000,000 의 정수이고, 호출자가 `sanityRange`(`serverCountSanityRange`)를 주면 그 안일
   * 때만 쓴다(리뷰 보안 L-6 — 서버가 아무 수나 돌려줘도 게이트가 그 수로 막거나 열지 않게). 본문 · 키는 어디에도 남기지 않는다.
   */
  async countInputTokens(
    profile: ServerProfile,
    model: string | undefined,
    body: { messages: unknown[]; tools?: unknown[] },
    signal?: AbortSignal,
    sanityRange?: { min: number; max: number },
  ): Promise<number | undefined> {
    if (profile.engine !== "openai-compat" || !profile.baseUrl.trim()) return undefined;
    const apiKey = await this.options.apiKeyFor(profile).catch(() => undefined);
    const auth: Record<string, string> = apiKey ? { authorization: `Bearer ${apiKey}` } : {};
    const payload = { model: model?.trim() || profile.model, messages: body.messages, ...(body.tools && body.tools.length > 0 ? { tools: body.tools } : {}), max_tokens: 1 };
    const counted = asRecord(await fetchJson(
      openAiCompatUrl(profile.baseUrl, "chat/completions/input_tokens"),
      { method: "POST", headers: { ...auth, accept: "application/json", "content-type": "application/json" }, body: JSON.stringify(payload) },
      COUNT_REQUEST_TIMEOUT_MS,
      signal,
    ))?.input_tokens;
    if (typeof counted !== "number" || !Number.isInteger(counted) || counted <= 0 || counted > MAX_COUNTED_TOKENS) return undefined;
    if (sanityRange && (counted < sanityRange.min || counted > sanityRange.max)) return undefined;
    return counted;
  }

  /**
   * Plan 167 F-04: overflow 오류가 서버의 창을 숫자로 밝혔다 — 무효화 대신 그 값을 `server-reported` 창으로 둔다(다음 run 부터).
   * `model` 은 `capabilitiesFor` 에 넘긴 실행 모델(M-15).
   */
  async recordOverflowWindow(profile: ServerProfile, windowTokens: number, model?: string): Promise<void> {
    if (profile.engine !== "openai-compat") return;
    const apiKey = await this.options.apiKeyFor(profile).catch(() => undefined);
    await this.options.store.recordReportedWindow(serverCapabilityKey(profileForModel(profile, model), apiKey), windowTokens);
  }
}

function waitAtMost<T>(pending: Promise<T>, ms: number): Promise<T | undefined> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(undefined), Math.max(0, ms));
    const settle = (value: T | undefined) => {
      clearTimeout(timer);
      resolve(value);
    };
    pending.then(settle, () => settle(undefined));
  });
}

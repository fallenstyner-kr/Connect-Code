/*
 * 토큰 예산 계산 — 창 해석(`resolveWindow`), 압축 예산(`computeBudget`), 요청 출력 예약(`effectiveOutputCap`), 추정식.
 *
 * 로그 계약: 계측 없음 — 순수 계산만 둔다(IO 없음, 던지지 않음). 판정의 숫자는 호출자(`ConversationRuntime` 의 `pre-send-gate`
 * trace, 압축 결과 문장)가 남긴다.
 */
import type { ContextWindowSettings, ServerProfile } from "../../config/schema.js";
import type { ChatMessage } from "../../providers/types.js";

const CJK_PATTERN = /[぀-ヿ㐀-䶿一-鿿가-힯]/u;

/** CJK ≈ 2.5 tokens/char; ASCII ≈ 0.25 tokens/char (4 chars/token) — same heuristic used across the
 * codebase's estimator so every consumer (planner, chunker, legacy cached estimator) agrees. */
export function estimateTextWeight(text: string): number {
  let weight = 0;
  for (const char of text) {
    weight += CJK_PATTERN.test(char) ? 2.5 : 0.25;
  }
  return weight;
}

/** Sum of message content + tool-call payload weight, WITHOUT the tool-schema overhead constant
 * (that is added once per request, not per message — see {@link DEFAULT_SCHEMA_TOKENS}). Used both by
 * the legacy cached full-array estimator and by the compactor's chunk-sizing (arbitrary subsets). */
/**
 * 이미지 한 장의 대략적인 토큰 무게 (GUI_Plan 52 B-5).
 *
 * Anthropic 이 권하는 1,568px 긴 변 이미지의 근사치이고, OpenAI 의 high-detail 근사와도
 * 같은 자릿수다. **정확할 필요는 없고 0 이 아니기만 하면 된다** — 0 이면 그림을 여러 장
 * 붙인 대화가 예산상 가벼 보여 압축이 닿기 전에 provider 가 먼저 거절한다.
 */
export const IMAGE_TOKEN_WEIGHT = 1_600;

/**
 * 토큰 추정에 쓰는 도구 호출 — 원문(`rawArguments`, Plan 167 F-08)을 뺀다.
 *
 * 재전송은 원문과 `input` 재직렬화 중 **하나만** 보낸다. 둘 다 세면 도구 인자가 이중으로 잡혀 압축 시점이 당겨진다.
 * 원문이 없는 호출은 같은 키 순서(id·name·input)로 옮기므로 추정치가 수정 전과 같다.
 */
export function withoutRawArguments(toolCalls: NonNullable<ChatMessage["toolCalls"]>): Array<{ id: string; name: string; input: unknown }> {
  return toolCalls.map((call) => ({ id: call.id, name: call.name, input: call.input }));
}

export function estimateMessagesWeight(messages: ChatMessage[]): number {
  /*
   * 이미지는 **실제로 나가는 것만** 센다 (GUI_Plan 52 B-5·D-5).
   *
   * `hydrateImages` 는 그림이 달린 **마지막** 메시지만 수화하고 지난 턴의 참조는
   * 떨굴다. 그런데 참조는 세션에 그대로 남으므로, 전부를 세면 보내지도 않는 그림으로
   * 예산이 차고 압축이 필요 없는 때 돌게 된다 — 추정이 현실과 어긋나면 그 추정은
   * 도움이 아니라 방해다.
   */
  let lastWithImages = -1;
  for (let index = 0; index < messages.length; index += 1) {
    if (messages[index].images?.length) lastWithImages = index;
  }

  let weight = 0;
  for (const [index, message] of messages.entries()) {
    weight += estimateTextWeight(message.content);
    if (message.toolCalls && message.toolCalls.length > 0) weight += estimateTextWeight(JSON.stringify(withoutRawArguments(message.toolCalls)));
    if (index === lastWithImages && message.images) weight += message.images.length * IMAGE_TOKEN_WEIGHT;
  }
  return Math.ceil(weight);
}

/** Flat compat placeholder for serialized active tool spec JSON (Plan 120 §6.2 Rschema fallback). */
export const DEFAULT_SCHEMA_TOKENS = 500;

/**
 * Plan 120 §6: pure token-budget computation shared by every compaction entry point (run-start,
 * mid-run, idle recovery, overflow recovery, manual /compact). All values are derived from the
 * resolved provider window — never a fixed message count or a bare char count.
 */

export type TokenCountSource = "provider-counter" | "provider-usage" | "serialized-estimate";
export type TokenCountConfidence = "exact" | "conservative" | "approximate";

export interface TokenCount {
  value: number;
  source: TokenCountSource;
  confidence: TokenCountConfidence;
}

/**
 * Where the resolved window came from. Persisted as `SessionSummary.windowSource` — sessions written
 * before `server-reported` existed hold only the older values, which stay valid members of this union.
 *
 * `server-reported` (Plan 167 F-05): the running server said so (`ServerCapabilityProbe` —
 * `/props` n_ctx, `/health` max_context, `/models` max_model_len).
 */
export type WindowSource = "profile-declared" | "profile-model-declared" | "server-reported" | "configured-ceiling" | "adaptive-learned";

export interface ResolvedWindow {
  tokens: number;
  /**
   * `unknown` (Plan 167 F-05/F-12) ⇔ nothing told us the window: the source is `configured-ceiling`, the
   * user did not set `contextWindow.maxTokens` themselves (`maxTokensExplicit`), and there is no server
   * or learned value. `tokens` is still the configured ceiling so every existing consumer behaves as before.
   */
  state: "known" | "unknown";
  source: WindowSource;
}

function positiveTokens(value: number | undefined): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : undefined;
}

/**
 * A window that came from a workspace cache (learned from an overflow, or the server-capability cache) is used only when it
 * leaves room for at least two minimum answers — Plan 167 보안 리뷰 M-1 · M-7: both caches are files inside the workspace that a
 * repository can ship, and a planted 256-token window would otherwise stop every run with `CONTEXT_BUDGET_EXCEEDED`. Below this
 * the value is ignored as if absent (the window falls back to what the profile/settings say — usually `unknown`). A window the
 * user declared (profile, `contextWindow.maxTokens`) is not a cache and is not filtered.
 */
function cachedWindowTokens(value: number | undefined): number | undefined {
  const tokens = positiveTokens(value);
  return tokens !== undefined && tokens >= MIN_ANSWER_TOKENS * 2 ? tokens : undefined;
}

/**
 * Resolve the token window for a profile/model. Plan 121 §3.5/§3.4: when a `learnedMaxTokens` bound is
 * supplied (from `ContextWindowRegistry`, learned from a real context_overflow error) AND it is
 * SMALLER than the declared/ceiling window, it wins — the provider's observed hard limit is the
 * ground truth, so proactive compaction sizes to it instead of an over-optimistic declared window.
 *
 * Plan 167 F-05: `serverTokens` is the window the server reported (`ServerCapabilityProbe`). It takes
 * part as `min(declared ?? ∞, serverTokens)`; the learned bound still wins when smaller.
 * Both cache-origin values below `MIN_ANSWER_TOKENS × 2` are ignored (see `cachedWindowTokens`).
 */
export function resolveWindow(profile: ServerProfile, effectiveModel: string | undefined, settings: ContextWindowSettings, learnedMaxTokens?: number, serverTokens?: number): ResolvedWindow {
  const declared = resolveDeclaredWindow(profile, effectiveModel, settings, cachedWindowTokens(serverTokens));
  const learned = cachedWindowTokens(learnedMaxTokens);
  if (learned !== undefined && learned < declared.tokens) {
    return { tokens: learned, state: "known", source: "adaptive-learned" };
  }
  return declared;
}

function resolveDeclaredWindow(profile: ServerProfile, effectiveModel: string | undefined, settings: ContextWindowSettings, serverTokens: number | undefined): ResolvedWindow {
  const model = effectiveModel && effectiveModel.trim() ? effectiveModel.trim() : profile.model;
  const explicit = settings.maxTokensExplicit === true;
  const configuredCeiling = settings.maxTokens > 0 ? settings.maxTokens : 200000;
  const perModel = profile.contextTokensByModel?.[model];
  const modelMatchesProfileDefault = !effectiveModel || model === profile.model;
  const declared: { tokens: number; source: WindowSource } | undefined =
    typeof perModel === "number" && perModel > 0 ? { tokens: perModel, source: "profile-model-declared" }
    : modelMatchesProfileDefault && profile.contextTokens && profile.contextTokens > 0 ? { tokens: profile.contextTokens, source: "profile-declared" }
    : undefined;
  if (serverTokens !== undefined) {
    // 서버가 말한 창이 있으면 기본 200,000 으로 깎지 않는다 — 사용자가 직접 정한 상한만 그 값을 누른다(Plan 167 F-05).
    const candidate = declared && declared.tokens <= serverTokens ? declared : { tokens: serverTokens, source: "server-reported" as const };
    if (explicit && configuredCeiling < candidate.tokens) return { tokens: configuredCeiling, state: "known", source: "configured-ceiling" };
    return { ...candidate, state: "known" };
  }
  if (declared) return { tokens: Math.min(declared.tokens, configuredCeiling), state: "known", source: declared.source };
  return { tokens: configuredCeiling, state: explicit ? "known" : "unknown", source: "configured-ceiling" };
}

export interface CompactionSettings {
  targetRatio: number;
  summaryMaxTokens: number;
}

/*
 * Plan 167 F-02 — 압축 시작점과 시작 조건의 상수. 설정으로 노출하지 않는다(Plan 167 §5).
 *
 * 롤백(§12): 압축 빈도가 늘어 로컬 지연이 문제면 `ALIGN_TRIGGER_TO_INPUT_CEILING = false`(trigger 식의 입력 상한 항 제거),
 * 시작 조건이 압축을 늦춰 문제면 `COMPACTION_RECOVERY_FLOOR_TOKENS`·`COMPACTION_RECOVERY_FLOOR_RATIO` 를 0 으로(회수 하한 0 —
 * 이력 현상도 함께 꺼진다). 강제·overflow·송신 게이트 경로는 원래 이 조건을 받지 않는다.
 */
const ALIGN_TRIGGER_TO_INPUT_CEILING = true;
/** 압축 판단부터 송신까지 사이에 붙는 훅 주입·스키마 오차 흡수분: max(512, ⌊0.03W⌋). */
const TRIGGER_HEADROOM_MIN_TOKENS = 512;
const TRIGGER_HEADROOM_RATIO = 0.03;
/**
 * 회수 하한: min(max(5,000, ⌊0.01W⌋), ⌊0.1W⌋) — 보정 토큰(보정 전에는 추정 토큰, `ContextCompactor.compactionStartDeferral`).
 *
 * 계획은 max(5,000, ⌊0.01W⌋) 였다. 계획과 다르게 창에 비례하는 상한(⌊0.1W⌋)을 더했다(독립 리뷰 H-1, 2026-10-23): 고정 5,000 은
 * W ≤ 16K 에서 압축 시작점(8K 창: 4,813)보다 커 비강제 압축이 영원히 돌지 않았다. 64K 이상 창은 종전 값 그대로다(32K 창은 3,276).
 */
const COMPACTION_RECOVERY_FLOOR_TOKENS = 5_000;
const COMPACTION_RECOVERY_FLOOR_RATIO = 0.01;
const COMPACTION_RECOVERY_FLOOR_CAP_RATIO = 0.1;
/** 간격 하한: 직전 압축 이후 성장 ≥ targetMessagePost × 이 값. */
const COMPACTION_INTERVAL_RATIO = 0.2;

export interface CompactionBudget {
  window: number;
  windowSource: WindowSource;
  /**
   * Provider-visible input token level (incl. schema) that triggers compaction. Plan 167 F-02: never above
   * `totalInputCeiling − headroom`, so no request between the two goes out uncompacted.
   */
  trigger: number;
  /**
   * Plan 167 F-02: a non-forced compaction starts only when its expected recovery (calibrated tokens; estimate tokens before any
   * calibration — the same unit `trigger` is crossed in, review H-1) is at least this. min(max(5,000, ⌊0.01W⌋), ⌊0.1W⌋).
   */
  minRecoveryTokens: number;
  /** Plan 167 F-02: a non-forced compaction starts only after this much growth since the last compaction. */
  compactionIntervalTokens: number;
  schemaReserve: number;
  safetyReserve: number;
  outputGoal: number;
  totalInputCeiling: number;
  /** Target total provider-visible input tokens (incl. schema) after a successful compaction. */
  targetTotalPost: number;
  /** Budget available for system/hook/message content after compaction (excludes schema). */
  targetMessagePost: number;
  summaryMaxTokens: number;
}

/**
 * 답 몫의 최소 토큰 (Plan 167 F-01·F-03). thinking 강등이 남기는 "답 몫 1024" 와 같은 값이라 한 곳에 둔다 —
 * `AnthropicProvider` 의 답 몫과 송신 전 게이트(`PreSendBudgetGate`)가 이 상수를 함께 쓴다. 설정으로 노출하지 않는다(Plan 167 §5).
 */
export const MIN_ANSWER_TOKENS = 1024;
/** 보정 전 출력 예약의 바닥값 — 과대 추정된 입력(한국어 등)에서 응답이 지나치게 잘리지 않게 한다(Plan 167 F-01, 리뷰 M3). */
const UNCALIBRATED_OUTPUT_FLOOR = 8192;
/** 바닥값의 창 비례 상한: ⌊W/4⌋ (리뷰 M-1 — 아래 `effectiveOutputCap`). */
const UNCALIBRATED_OUTPUT_FLOOR_WINDOW_DIVISOR = 4;

/**
 * 창이 `known` 일 때의 요청 `max_tokens` (Plan 167 F-01). 송신 전 게이트(F-03)만 부른다 — 요청 조립 자리에서 따로 계산하지 않는다.
 *
 * `answerRoom = window − safetyReserve − promptBasis`(정책 용량 기준). `promptBasis` 는 보정 후(서버 계수 또는 표본 n≥3)면 상한,
 * 보정 전이면 하한이다.
 * - 보정 후: `min(configuredMax, max(minAnswer, answerRoom))`
 * - 보정 전: `max(min(configuredMax, answerRoom), min(configuredMax, 8192, ⌊W/4⌋))` — 바닥값이 우선하고, 그 때문에 창을 넘는 것은
 *   의도다(실제로 넘치면 서버 거절 뒤 기존 overflow 복구가 받는다).
 *   바닥값의 ⌊W/4⌋ 는 계획에 없던 항이다(독립 리뷰 M-1, 2026-10-23): 고정 8,192 는 W ≲ 9.1K 창에서 창 자체와 맞먹어 모든 요청이
 *   `프롬프트 + max_tokens > W` 가 됐고, overflow 복구가 같은 값을 다시 내 재시도를 헛썼다. 32K 이상 창에서는 8,192 그대로다.
 * `configuredMax` 는 `generation.maxOutputTokens>0 ? 그 값 : outputGoal` — 사용자 출력 상한을 넘지 않는다. 그래서
 * `generation.maxOutputTokens = 0`(무제한)이어도 창을 알면 응답은 `outputGoal`(= min(⌊W/4⌋, …))로 묶인다 — 계획대로이고 종전(창을
 * 몰랐던 때, `max_tokens` 생략)과 다른 행동이다(리뷰 L-7(3)). 창을 모르면(규칙 1) 지금도 생략한다.
 */
export function effectiveOutputCap(input: { window: number; safetyReserve: number; promptBasis: number; configuredMax: number; calibrated: boolean; minAnswerTokens?: number }): number {
  const minAnswer = input.minAnswerTokens ?? MIN_ANSWER_TOKENS;
  const answerRoom = Math.floor(input.window - input.safetyReserve - input.promptBasis);
  if (input.calibrated) return Math.min(input.configuredMax, Math.max(minAnswer, answerRoom));
  const floor = Math.min(input.configuredMax, UNCALIBRATED_OUTPUT_FLOOR, Math.floor(input.window / UNCALIBRATED_OUTPUT_FLOOR_WINDOW_DIVISOR));
  return Math.max(Math.min(input.configuredMax, answerRoom), floor);
}

/**
 * Plan 120 §6.2. `maxOutputTokens` is `settings.generation.maxOutputTokens` (0 = no cap).
 *
 * The fifth argument (the current, pre-compaction input total) is kept for the callers' signature but no longer read: it only sized
 * `requestOutputCap`, a field nothing consumed — the request's `max_tokens` is decided by `effectiveOutputCap` (Plan 167 F-01) —
 * so that field was removed (Plan 167 review: an unused value that looked authoritative).
 */
export function computeBudget(resolved: ResolvedWindow, settings: ContextWindowSettings, compaction: CompactionSettings, maxOutputTokens: number, _finalTotalInputTokens?: number): CompactionBudget {
  const W = resolved.tokens;
  const ratioThreshold = Math.floor(W * settings.warnThresholdRatio);
  const configuredTrigger = settings.compactAtTokens && settings.compactAtTokens > 0 ? Math.min(settings.compactAtTokens, ratioThreshold) : ratioThreshold;
  const schemaReserve = DEFAULT_SCHEMA_TOKENS;
  const safetyReserve = Math.max(256, Math.floor(W * 0.10));
  const outputDesired = maxOutputTokens > 0 ? maxOutputTokens : Math.floor(W * 0.25);
  const outputGoal = Math.min(outputDesired, Math.floor(W * 0.25));
  const totalInputCeiling = Math.max(0, W - safetyReserve - outputGoal);
  // Plan 167 F-02 (RC-02): 시작점이 입력 상한보다 높으면 그 사이의 요청은 압축 없이 나간다(32K 창: 21,300~27,852).
  const headroom = Math.max(TRIGGER_HEADROOM_MIN_TOKENS, Math.floor(W * TRIGGER_HEADROOM_RATIO));
  const trigger = ALIGN_TRIGGER_TO_INPUT_CEILING ? Math.max(0, Math.min(configuredTrigger, totalInputCeiling - headroom)) : configuredTrigger;
  const minRecoveryTokens = Math.min(Math.max(COMPACTION_RECOVERY_FLOOR_TOKENS, Math.floor(W * COMPACTION_RECOVERY_FLOOR_RATIO)), Math.floor(W * COMPACTION_RECOVERY_FLOOR_CAP_RATIO));
  // 이력 현상: 압축 직후 다시 시작점 근처에 서지 않게 목표를 `trigger − 회수 하한` 이하로. 창이 작아 그 값이 0 이하면 적용하지 않는다
  // (목표 0 은 강제 압축까지 꼬리를 최소로 줄이게 만든다).
  const hysteresisCap = trigger - minRecoveryTokens;
  const targetTotalPost = Math.max(0, Math.min(Math.floor(W * compaction.targetRatio), Math.floor(trigger * 0.75), totalInputCeiling, hysteresisCap > 0 ? hysteresisCap : Number.POSITIVE_INFINITY));
  const targetMessagePost = Math.max(0, targetTotalPost - schemaReserve);
  const summaryMaxTokens = Math.max(0, Math.min(compaction.summaryMaxTokens, Math.floor(targetMessagePost * 0.30)));
  return {
    window: W,
    windowSource: resolved.source,
    trigger,
    minRecoveryTokens,
    compactionIntervalTokens: Math.floor(targetMessagePost * COMPACTION_INTERVAL_RATIO),
    schemaReserve,
    safetyReserve,
    outputGoal,
    totalInputCeiling,
    targetTotalPost,
    targetMessagePost,
    summaryMaxTokens,
  };
}

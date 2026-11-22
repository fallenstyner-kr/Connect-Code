/*
 * 토큰 추정 보정 — 순수 판정부 (Plan 167 F-04, RC-04).
 *
 * 이 저장소의 기본 추정식(`estimateTextWeight` — CJK 2.5/글자, 그 밖 0.25/글자)은 바꾸지 않는다(Plan 167 §9 Q-167-1).
 * 대신 서버가 실제로 센 입력 토큰(`usage.prompt_tokens`)과 그 요청의 최종 송신 본문 추정치(`est`)의 비율 `r = actual / est`
 * 를 모델·도구 스키마별로 학습해, 추정치를 "보정 토큰" 으로 옮긴다. 학습이 없을 때는 OpenAI 토크나이저 샘플보다 낮게 잡은
 * 문자 계열별 하한식을 쓴다(Plan 166 §11.8 — 한국어 0.56~0.87/글자, 영어 약 0.18/글자 → 하한 0.4·0.1).
 *
 * | 상태                         | lower                                   | point     | upper        | basis           |
 * |------------------------------|-----------------------------------------|-----------|--------------|-----------------|
 * | 서버 계수(이번 요청)          | count                                   | count     | count        | `server-count`  |
 * | 보정 표본 n ≥ 3              | min(est×r×0.85, 하한식×1.4)              | est×r     | est×r×1.15   | `calibrated`    |
 * | 보정 표본 n 1~2              | min(est×r×0.6, 하한식×1.4)               | est×r     | est×r×1.4    | `partial`       |
 * | 보정 없음                     | 하한식                                   | est       | est×1.3      | `estimate-only` |
 *
 * `point` 는 계획에 없는 이름이다 — F-02 의 압축 시작 조건(회수량 · 성장 · 사용량)이 재는 "보정 토큰" 이 이것이다.
 *
 * 계획과 다르게 한 곳 둘 (독립 리뷰 H-1 · H-2, 2026-10-23 — 문서 작업자가 Plan 167 §14 에 반영한다):
 *   - **보정 전 `point` 는 하한식이 아니라 추정치(est)다.** 계획은 "보정 전에는 하한식으로 잰다" 였지만, 압축 시작점(trigger)은
 *     추정 단위로 넘는데 회수량을 하한식(ASCII 0.1/글자 — 추정 0.25 의 0.4배)으로 재면 32K 창 · 무보정 · ASCII 대화가 추정 약 30,000
 *     에서도 "회수량 부족" 으로 보류됐다(HEAD 는 27,852 에서 선제 압축). 두 판정이 같은 단위를 써야 한다. 하한식은 **차단 판정
 *     (lower)에만** 쓴다 — 과대 추정으로 정상 요청을 막지 않는 것(R-10)이 하한식의 목적이다.
 *   - **오학습 상한은 하한식×3 이 아니라 ×1.4 다.** ×3 은 한글 1.2/글자 · ASCII 0.3/글자라 실제(한글 0.56~0.87, 영문 0.18~0.25)보다
 *     높아 하한이 아니었다 — 코드 대화로 r=1.2 를 배운 키에서 한글 27,000자를 붙이면 하한 32,400 으로 차단됐다(실제 약 15~23K).
 *     1.4 는 계열별 최소 실측 비율(한글 0.56/0.4 = 1.4, 영문 0.18/0.1 = 1.8)을 넘지 않으므로 하한식×1.4 는 여전히 실측 아래다.
 *     서버 계수 행은 정확값이라 이 상한을 적용하지 않는다.
 *   - 계수는 **문자 계열별로** 배운다(`scriptFamily` — 추정치에서 CJK 몫이 절반 이상이면 `cjk`, 아니면 `other`). 키에 계열이 들어가
 *     (`TokenCalibrationStore.calibrationKeyDigest`) 한 계열에서 배운 r 을 다른 계열 요청에 쓰지 않는다 — 한글의 r(약 0.3)을 ASCII
 *     요청에 쓰면 상한이 실제의 1/3 이 되어 `max_tokens` 가 창을 넘는다(반대 방향).
 *
 * 로그 계약: 계측 없음 — 순수 함수만 둔다. 입력이 이상하면(음수·NaN) 표본을 버리거나 이전 상태를 그대로 돌려줄 뿐 던지지 않는다.
 * 초과 오류 본문 파싱(`parseOverflowTokenCounts`)은 숫자만 돌려주고 본문은 어디에도 남기지 않는다.
 */
import type { ChatMessage } from "../../providers/types.js";
import { withoutRawArguments } from "./ContextBudgetPlanner.js";

/** 같은 문자 집합을 `ContextBudgetPlanner.estimateTextWeight` 가 CJK 로 센다 — 두 식이 같은 글자를 같은 계열로 본다. */
const CJK_PATTERN = /[぀-ヿ㐀-䶿一-鿿가-힯]/u;
/**
 * 하한식의 계수(10 글자당 토큰 — CJK 0.4/글자, 그 밖 0.1/글자). V-12 측정 전 값 — 측정 뒤에는 "최소 관측 비율×0.8 이하"
 * 규칙으로 다시 정한다(Plan 167 H-08).
 */
const LOWER_CJK_PER_TEN_CHARS = 4;
const LOWER_OTHER_PER_TEN_CHARS = 1;
/**
 * 오학습 상한: 학습 계수로 만든 하한은 하한식의 이 배수를 넘지 않는다. 1.4 = 계열별 최소 실측 비율 중 작은 쪽(한글 0.56/0.4) —
 * 하한식×1.4 는 한글 0.56/글자 · 영문 0.14/글자로 어느 계열에서도 실측(한글 ≥ 0.56, 영문 ≥ 0.18)을 넘지 않는다(리뷰 H-2).
 */
const MISLEARN_LOWER_CAP_TENTHS = 14;
/** 표본 비율 클램프. */
const MIN_RATIO = 0.15;
const MAX_RATIO = 6;
/** 지수 이동 평균 가중치(새 표본 몫). 첫 표본은 그대로 둔다. */
const EMA_ALPHA = 0.3;
/** 이 표본 수부터 좁은 폭(±15%)을 쓴다. */
const CALIBRATED_MIN_SAMPLES = 3;
/** 초과 오류에서 읽은 숫자의 타당 범위 — `ContextWindowRegistry` 의 학습 창과 같은 띠(창), 프롬프트는 1 이상. */
const MIN_PLAUSIBLE_WINDOW = 256;
const MAX_PLAUSIBLE_TOKENS = 10_000_000;

export interface CalibrationState {
  /** 학습된 `actual / est`. [0.15, 6]. */
  ratio: number;
  /** 반영된 표본 수. */
  samples: number;
}

export type CalibrationBasis = "server-count" | "calibrated" | "partial" | "estimate-only";

export interface CalibratedEstimate {
  lower: number;
  /** "보정 토큰" — 학습이 있으면 est×r, 없으면 하한식. F-02 의 회수량·성장 판정이 쓴다. */
  point: number;
  upper: number;
  basis: CalibrationBasis;
}

/** 표본 수 상한 — 정상 기록은 요청마다 1 씩 는다. 파일에 심은 터무니없는 값(예: 1e12)을 받지 않는 경계로도 쓴다(보안 리뷰 M-1). */
export const MAX_CALIBRATION_SAMPLES = 1_000_000;

/** 문자 계열 — 추정치(`estimateTextWeight`: CJK 2.5/글자, 그 밖 0.25/글자)에서 CJK 몫이 절반 이상이면 `cjk`. */
export type ScriptFamily = "cjk" | "other";

export interface ScriptCounts {
  cjk: number;
  other: number;
}

/** 글자를 계열별로 센다(계수는 끝에서 한 번 곱한다 — 0.1 을 수만 번 더하면 부동소수 오차로 하한이 1 씩 어긋난다). */
function countScripts(text: string, into: ScriptCounts): void {
  for (const char of text) {
    if (CJK_PATTERN.test(char)) into.cjk += 1;
    else into.other += 1;
  }
}

/**
 * 최종 송신 본문의 글자를 계열별로 센다 — 메시지(본문 + 도구 호출, 원문 인자 제외 — `estimateMessagesWeight` 와 같은 범위),
 * 도구 스펙 직렬화, 그리고 본문에 함께 실릴 그 밖의 글(`extraTexts` — 서버가 요구해 재전송하는 사고, Plan 167 F-15 · 리뷰 M-6).
 * 이미지는 세지 않는다 — 서버마다 이미지 토큰이 크게 달라 하한으로 둘 값이 없고, 빼면 하한이 낮아질 뿐(보수적)이다.
 */
export function scriptCounts(messages: ChatMessage[], toolSpecsJson = "", extraTexts: readonly string[] = []): ScriptCounts {
  const counts: ScriptCounts = { cjk: 0, other: 0 };
  countScripts(toolSpecsJson, counts);
  for (const message of messages) {
    countScripts(message.content, counts);
    if (message.toolCalls && message.toolCalls.length > 0) countScripts(JSON.stringify(withoutRawArguments(message.toolCalls)), counts);
  }
  for (const text of extraTexts) countScripts(text, counts);
  return counts;
}

/** 문자 계열별 하한식: Σ(CJK 글자×0.4 + 그 밖 글자×0.1). = cjk×0.4 + other×0.1 를 정수 나눗셈 한 번으로(곱셈 반올림이 정수 경계 아래로 떨어지지 않게). */
export function lowerBoundFromCounts(counts: ScriptCounts): number {
  return Math.floor((counts.cjk * LOWER_CJK_PER_TEN_CHARS + counts.other * LOWER_OTHER_PER_TEN_CHARS) / 10);
}

/** 계열 — 추정치에서 CJK 몫(2.5×cjk)이 그 밖 몫(0.25×other) 이상이면 `cjk`(CJK 1글자 = 그 밖 10글자의 무게). */
export function familyFromCounts(counts: ScriptCounts): ScriptFamily {
  return counts.cjk * 10 >= counts.other && counts.cjk > 0 ? "cjk" : "other";
}

/** 문자 계열별 하한식: Σ(CJK 글자×0.4 + 그 밖 글자×0.1) + 도구 스펙 문자수×0.1. */
export function scriptLowerBound(messages: ChatMessage[], toolSpecsJson = ""): number {
  return lowerBoundFromCounts(scriptCounts(messages, toolSpecsJson));
}

/** 이 본문의 문자 계열(보정 계수 키의 일부 — `TokenCalibrationStore.calibrationKeyDigest`). */
export function scriptFamily(messages: ChatMessage[], toolSpecsJson = ""): ScriptFamily {
  return familyFromCounts(scriptCounts(messages, toolSpecsJson));
}

/**
 * 표본 하나를 반영한 다음 상태. `actual`·`est` 가 양수가 아니면 표본이 아니다 — 이전 상태를 그대로 돌려준다.
 *
 * - `exact` (초과 오류 본문의 정확 표본): EMA 없이 `r` 을 그대로 둔다(가중치 1, n+1).
 * - 첫 표본: `r` 그대로. n ≥ 2 부터 EMA(α=0.3).
 */
export function nextCalibration(previous: CalibrationState | undefined, actual: number, est: number, exact: boolean): CalibrationState | undefined {
  if (!(Number.isFinite(actual) && actual > 0 && Number.isFinite(est) && est > 0)) return previous;
  const r = Math.min(MAX_RATIO, Math.max(MIN_RATIO, actual / est));
  const samples = previous && previous.samples > 0 ? previous.samples : 0;
  const next = Math.min(MAX_CALIBRATION_SAMPLES, samples + 1);
  if (exact || samples === 0) return { ratio: r, samples: next };
  return { ratio: EMA_ALPHA * r + (1 - EMA_ALPHA) * previous!.ratio, samples: next };
}

/**
 * 추정치(`est`, 기본 추정식의 값)를 상·하한과 보정 토큰으로 옮긴다. 표는 이 파일 머리말.
 *
 * `serverCount` 는 이번 요청을 서버가 직접 센 값이다(F-05 의 토큰 계수 능력 — 송신 전 게이트 F-03 이 채운다). 있으면 그것이 이긴다.
 */
export function estimateWithCalibration(input: { est: number; scriptLower: number; calibration?: CalibrationState; serverCount?: number }): CalibratedEstimate {
  const { est, scriptLower, calibration, serverCount } = input;
  if (serverCount !== undefined && Number.isFinite(serverCount) && serverCount > 0) {
    return { lower: serverCount, point: serverCount, upper: serverCount, basis: "server-count" };
  }
  const safeEst = Number.isFinite(est) && est > 0 ? est : 0;
  const floorLower = Number.isFinite(scriptLower) && scriptLower > 0 ? scriptLower : 0;
  if (calibration && calibration.samples > 0 && Number.isFinite(calibration.ratio) && calibration.ratio > 0) {
    const r = Math.min(MAX_RATIO, Math.max(MIN_RATIO, calibration.ratio));
    const narrow = calibration.samples >= CALIBRATED_MIN_SAMPLES;
    const point = safeEst * r;
    const learnedLower = point * (narrow ? 0.85 : 0.6);
    return {
      // ×1.4 를 ×14/10 으로 — 10,800×1.4 가 15,119.999… 로 내려앉지 않게(하한식과 같은 이유).
      lower: Math.floor(Math.min(learnedLower, (floorLower * MISLEARN_LOWER_CAP_TENTHS) / 10)),
      point: Math.round(point),
      upper: Math.ceil(point * (narrow ? 1.15 : 1.4)),
      basis: narrow ? "calibrated" : "partial",
    };
  }
  // 보정 전 point 는 추정치 그대로 — 압축 시작점과 같은 단위(리뷰 H-1, 머리말). 하한식은 lower 에만.
  return { lower: Math.floor(floorLower), point: Math.ceil(safeEst), upper: Math.ceil(safeEst * 1.3), basis: "estimate-only" };
}

function plausibleCount(raw: string | undefined, min: number): number | undefined {
  if (!raw) return undefined;
  const value = Number.parseInt(raw.replace(/,/g, ""), 10);
  return Number.isFinite(value) && value >= min && value <= MAX_PLAUSIBLE_TOKENS ? value : undefined;
}

/*
 * 초과 오류가 밝힌 입력 토큰 수와 창. 숫자가 그 뜻의 낱말에 붙어 있는 형식만 읽는다(모호한 숫자를 표본으로 굳히지 않는다).
 *
 * - llama.cpp `exceed_context_size_error`: 오류 객체의 `n_prompt_tokens`·`n_ctx` 필드(`providerErrorMessage` 가 메시지 끝에
 *   `[n_prompt_tokens=… n_ctx=…]` 로 옮겨 싣는다 — 필드 이름이라 서버 문구의 언어와 무관하다), 또는 같은 서버의
 *   "request (N tokens) exceeds the available context size (M tokens)" 문구. 창(M)도 함께 돌려준다.
 * - OpenAI/vLLM 형식 — 입력 토큰만. 이 형식의 창은 학습 창 경로(`parseContextOverflowLimit`)가 읽는다.
 *   - "your messages resulted in N tokens (…)" — N 은 함수 스키마까지 **전체** 입력이라 먼저 본다(리뷰 L-6).
 *   - "(A in the messages, B in the functions, C in the completion)" — 입력 = A + B. 수정 전에는 A 만 읽어, 스키마를 포함한
 *     추정(est)과 짝지은 정확 표본의 r 이 과소였다. C(출력 예약)는 입력이 아니다 — `completionTokens` 로 따로 돌려준다.
 *   - vLLM "'max_tokens' … is too large: C. … your request has N input tokens" — 입력 N, 출력 예약 C(리뷰 M-1: 출력 예약이
 *     원인인 거절을 알아보고 압축 없이 `max_tokens` 만 낮춘다).
 *   맨 "requested N tokens" 는 **읽지 않는다** — 출력 예약(`max_tokens`)이 더해진 수라 입력 토큰이 아니다.
 */
const PROMPT_PATTERNS: RegExp[] = [
  /your messages resulted in (\d[\d,]*) tokens/i,
  /request \((\d[\d,]*) tokens\) exceeds the available context size/i,
  /your request has (\d[\d,]*) input tokens/i,
];
/**
 * llama.cpp 오류 객체의 `n_prompt_tokens` · `n_ctx` — `providerErrorMessage` 가 메시지 **맨 끝**에 붙이는 기계 판독 태그만 읽는다(보안 리뷰
 * L-5). provider 는 서버 글 안의 `[n_prompt_tokens=` 를 `(` 로 바꾸고 Retry-After 의 대괄호를 지워, 끝에 고정된 이 꼴은 provider 만 만들 수
 * 있다. 그래서 끝 고정이 깨지는 글(덧붙인 문장 · 중간의 태그)은 읽지 않는다 — 원문(오류 메시지 그대로)에서 파싱해야 한다.
 */
const MACHINE_COUNT_TAG = / \[n_prompt_tokens=(\d+)(?: n_ctx=(\d+))?\]$/;
/** "(A in the messages, B in the functions …)" — 위 형식이 없을 때 A + B. */
const MESSAGES_PART = /\b(\d[\d,]*) in the messages\b/i;
const FUNCTIONS_PART = /\b(\d[\d,]*) in the functions\b/i;
const COMPLETION_PATTERNS: RegExp[] = [
  /\b(\d[\d,]*) in the completion\b/i,
  /'max_tokens' or 'max_completion_tokens' is too large: (\d[\d,]*)/i,
];
/*
 * 창은 llama.cpp 형식(`n_ctx`)만 여기서 읽는다 — 서버 계측 캐시의 `server-reported` 로 간다. "maximum context length is N" 은
 * 지금처럼 `parseContextOverflowLimit` 이 읽어 학습 창(`ContextWindowRegistry`)으로 간다. 한 숫자가 두 저장소로 가지 않는다.
 */
const WINDOW_PATTERNS: RegExp[] = [
  /exceeds the available context size \((\d[\d,]*) tokens\)/i,
];

const firstCount = (message: string, patterns: RegExp[], min: number): number | undefined =>
  patterns.map((pattern) => plausibleCount(message.match(pattern)?.[1], min)).find((value) => value !== undefined);

/**
 * 초과 오류 메시지에서 입력 토큰 수(필수)와 창 · 출력 예약(있으면)을 읽는다. 입력 토큰 수가 없으면 undefined — 호출자는 무시한다.
 * `completionTokens` 는 서버가 밝힌 요청의 출력 예약이다(입력이 아니다 — 표본에 쓰지 않는다).
 */
export function parseOverflowTokenCounts(message: string): { promptTokens: number; windowTokens?: number; completionTokens?: number } | undefined {
  if (!message) return undefined;
  const tag = MACHINE_COUNT_TAG.exec(message);
  let promptTokens = plausibleCount(tag?.[1], 1) ?? firstCount(message, PROMPT_PATTERNS, 1);
  if (promptTokens === undefined) {
    const messagesPart = plausibleCount(message.match(MESSAGES_PART)?.[1], 1);
    if (messagesPart !== undefined) promptTokens = messagesPart + (plausibleCount(message.match(FUNCTIONS_PART)?.[1], 1) ?? 0);
  }
  if (promptTokens === undefined) return undefined;
  const windowTokens = plausibleCount(tag?.[2], MIN_PLAUSIBLE_WINDOW) ?? firstCount(message, WINDOW_PATTERNS, MIN_PLAUSIBLE_WINDOW);
  const completionTokens = firstCount(message, COMPLETION_PATTERNS, 1);
  return {
    promptTokens,
    ...(windowTokens !== undefined ? { windowTokens } : {}),
    ...(completionTokens !== undefined ? { completionTokens } : {}),
  };
}

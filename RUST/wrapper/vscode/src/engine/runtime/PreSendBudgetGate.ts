/*
 * 송신 전 예산 게이트 — 순수 판정부 (Plan 167 F-03, INV-09) · 출력 예약(F-01)은 이 판정이 내놓는 `maxTokens` 로만 정한다.
 *
 * 호출은 `ConversationRuntime` 의 한 자리뿐이다 — 반복마다 1회, `preStreamSteer` 처리 뒤 · `do {` 진입 전(정지 감시 · 절대 상한
 * 타이머가 시작되기 전). 추정 대상은 **최종 송신 본문**(메시지 + 실제 도구 스키마 직렬화 + 보낼 이미지)이고, 상 · 하한은 F-04
 * (`estimateWithCalibration`)가 만든다. 이 모듈은 입력 숫자만 보고 판정한다 — IO 없음, 입력을 바꾸지 않음, 같은 입력에 같은 판정.
 *
 * 두 경계를 쓴다: 압축 판단과 `max_tokens` 산정은 **정책 용량**(`capacity = W − safetyReserve`), 차단은 **물리 창 W**.
 *
 *   1. 창 unknown                                   → send, `maxTokens = configuredMax || undefined`(종전 그대로)
 *   2. answerRoom = capacity − promptBasis           (basis: 서버 계수 · 표본 n≥3 이면 상한, 아니면 하한)
 *   3. answerRoom ≥ minAnswer                        → send, `effectiveOutputCap`(F-01 — 보정 전 바닥값 포함)
 *   4. 선택적 주입 항목이 남음                         → trim-injects(호출자가 retrieval → memory 항목 하나를 빼고 다시 판정)
 *   5. 아직 강제 압축을 시도하지 않음                  → compact(호출자가 강제 압축 1회 뒤 다시 판정)
 *   6. promptLower + minAnswer > W                   → block (warn 모드면 경고 표시와 함께 규칙 7 로 send)
 *   7. 그 밖(정책 용량은 넘지만 물리 창엔 들어갈 수 있음) → send, `min(configuredMax, max(minAnswer, W − promptUpper))`
 *
 * 차단은 하한 · 물리 창 기준이다(과대 추정으로 정상 요청을 막지 않는다 — R-10). 그 대가로 보정 표본 3개 미만 · 서버 계수 없음이면
 * 송신 전 차단이 보장되지 않는다(서버 거절 뒤 반응형 복구). 차단 결과를 기억하지 않는다 — 다음 요청은 그때의 본문으로 처음부터 판정한다.
 *
 * 로그 계약: 이 모듈은 계측 없음(순수). 판정은 호출자(`ConversationRuntime`)가 `traceStep`(provider 범주 → `detail` 레벨에서 영속)으로
 * 판정 종류 · 사유 · 숫자만 남긴다 — 프롬프트 원문 · 경로 · 키는 싣지 않는다. 실패할 IO 가 없다.
 */
import { effectiveOutputCap, type WindowSource } from "./ContextBudgetPlanner.js";

/** 서버 계수 / 보정 표본 n≥3 / n 1~2 / 표본 0(문자 계열별 하한식). */
export type PreSendCalibration = "server-count" | "calibrated" | "partial" | "none";
export type PreSendBlockBasis = "server-count" | "calibrated" | "partial" | "estimate-only";

export type PreSendVerdict =
  /** `warning`: preSendGate=warn 에서 규칙 6 에 걸렸다(차단 대신 보낸다). */
  | { kind: "send"; maxTokens: number | undefined; warning?: "would-block" }
  /** 규칙 4: 훅 주입의 retrieval → memory 항목 하나를 빼고 다시 판정한다. */
  | { kind: "trim-injects" }
  | { kind: "compact"; reason: "over-capacity" | "no-answer-room" }
  | { kind: "block"; code: "CONTEXT_BUDGET_EXCEEDED"; promptLower: number; promptUpper: number; window: number; capacity: number; basis: PreSendBlockBasis };

export interface PreSendInput {
  /** `tokens` = 물리 창 W. */
  window: { tokens: number; state: "known" | "unknown" };
  /** F-04 보정 후 하한. */
  promptLower: number;
  /** F-04 보정 후 상한. */
  promptUpper: number;
  calibration: PreSendCalibration;
  safetyReserve: number;
  /** `generation.maxOutputTokens` (0 = 미설정). */
  configuredMaxTokens: number;
  outputGoal: number;
  minAnswerTokens: number;
  /** 규칙 4 로 뺄 retrieval · memory 항목이 남았나. */
  optionalInjectsRemaining: boolean;
  /** 이번 반복에서 강제 압축을 이미 시도했나. */
  compactionAttempted: boolean;
  /** `connectCode.contextWindow.preSendGate`. */
  mode: "enforce" | "warn";
}

function blockBasis(calibration: PreSendCalibration): PreSendBlockBasis {
  return calibration === "none" ? "estimate-only" : calibration;
}

export function decidePreSend(input: PreSendInput): PreSendVerdict {
  const W = input.window.tokens;
  // 1. 창을 모르면 지금 동작 그대로. 창 숫자가 쓸 수 없는 값이어도 같다(막을 근거가 없다).
  if (input.window.state !== "known" || !(Number.isFinite(W) && W > 0)) {
    return { kind: "send", maxTokens: input.configuredMaxTokens > 0 ? input.configuredMaxTokens : undefined };
  }
  const configuredMax = input.configuredMaxTokens > 0 ? input.configuredMaxTokens : input.outputGoal;
  const calibrated = input.calibration === "server-count" || input.calibration === "calibrated";
  // 2. 정책 용량과 답 공간. 보정 전에 상한을 쓰면 과대 추정되는 입력에서 응답이 크게 잘린다(리뷰 M3).
  const capacity = W - input.safetyReserve;
  const promptBasis = calibrated ? input.promptUpper : input.promptLower;
  const answerRoom = capacity - promptBasis;
  // 3.
  if (answerRoom >= input.minAnswerTokens) {
    return { kind: "send", maxTokens: effectiveOutputCap({ window: W, safetyReserve: input.safetyReserve, promptBasis, configuredMax, calibrated, minAnswerTokens: input.minAnswerTokens }) };
  }
  // 4.
  if (input.optionalInjectsRemaining) return { kind: "trim-injects" };
  // 5.
  if (!input.compactionAttempted) return { kind: "compact", reason: promptBasis > capacity ? "over-capacity" : "no-answer-room" };
  const physicalFit = Math.min(configuredMax, Math.max(input.minAnswerTokens, W - input.promptUpper));
  // 6. 하한으로도 확실히 넘친다(물리 창).
  if (input.promptLower + input.minAnswerTokens > W) {
    if (input.mode === "warn") return { kind: "send", maxTokens: physicalFit, warning: "would-block" };
    return { kind: "block", code: "CONTEXT_BUDGET_EXCEEDED", promptLower: input.promptLower, promptUpper: input.promptUpper, window: W, capacity, basis: blockBasis(input.calibration) };
  }
  // 7. 정책 여유만 넘는다 — 출력 예약은 정책이지 물리 제약이 아니다.
  return { kind: "send", maxTokens: physicalFit };
}

/**
 * 차단을 호스트에 알리는 문장 — 런타임이 치명 `error` 사건의 `message` 로 낸다(호스트가 그것을 원인(`cause`)으로 `describeRunStop`
 * 에 넘긴다). 앞머리의 코드와 괄호 안 `key=value` 는 기계가 읽는 계약이다(`parseBudgetExceeded`). "context window" 같은 overflow
 * 문구를 쓰지 않는다 — 숫자 안의 `413` 등은 `FailureKind` 가 이 코드를 먼저 보고 거른다.
 *
 * `windowSource` 는 창의 출처다(보안 리뷰 M-1 · M-7) — 학습 창(`adaptive-learned`)·서버 보고 창(`server-reported`)은 작업공간
 * 캐시 파일에서 올 수 있으므로, 사용자가 "그 창이 어디서 왔나" 를 보고 캐시를 의심할 수 있게 싣는다. 출처 없는 종전 문장도 읽는다.
 */
export function formatBudgetExceeded(block: Extract<PreSendVerdict, { kind: "block" }>, minAnswerTokens: number, windowSource?: WindowSource): string {
  return `${block.code}: the request does not fit the model's token window even at its lower-bound size, so it was not sent `
    + `(prompt_lower=${Math.round(block.promptLower)} prompt_upper=${Math.round(block.promptUpper)} answer_min=${minAnswerTokens} window=${block.window} capacity=${block.capacity} basis=${block.basis}`
    + `${windowSource ? ` source=${windowSource}` : ""})`;
}

export interface ParsedBudgetExceeded {
  promptLower: number;
  promptUpper: number;
  answerMin: number;
  window: number;
  basis: PreSendBlockBasis;
  /** 창의 출처 — 출처를 싣기 전 형식의 문장이면 없다. */
  windowSource?: WindowSource;
}

const BUDGET_EXCEEDED_RE = /\bCONTEXT_BUDGET_EXCEEDED\b[\s\S]*?prompt_lower=(\d+) prompt_upper=(\d+) answer_min=(\d+) window=(\d+) capacity=\d+ basis=(server-count|calibrated|partial|estimate-only)(?: source=(profile-declared|profile-model-declared|server-reported|configured-ceiling|adaptive-learned))?/;

/** `formatBudgetExceeded` 의 숫자를 다시 읽는다. 형식이 아니면 undefined(문장을 지어내지 않는다). */
export function parseBudgetExceeded(text: string | undefined): ParsedBudgetExceeded | undefined {
  const match = text ? BUDGET_EXCEEDED_RE.exec(text) : null;
  if (!match) return undefined;
  return {
    promptLower: Number(match[1]), promptUpper: Number(match[2]), answerMin: Number(match[3]), window: Number(match[4]), basis: match[5] as PreSendBlockBasis,
    ...(match[6] ? { windowSource: match[6] as WindowSource } : {}),
  };
}

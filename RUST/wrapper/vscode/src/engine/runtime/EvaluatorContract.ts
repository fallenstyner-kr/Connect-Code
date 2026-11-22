/**
 * 평가자 계약 — 나아지지 않은 회차를 **버린다** (Plan 153 §4-C).
 *
 * ## 무엇이 비어 있었나
 *
 * `GoalRuntime` 은 이미 검증기를 돌리고 기준선과 비교까지 한다(`completionVerificationBaseline`).
 * 그런데 결과가 나빠져도 **작업물은 그대로 남는다.** 판단이 "계속할까 멈출까" 이고
 * "이 회차를 남길까 버릴까" 가 아니었다.
 *
 * 긴 목표 루프에서 한 회차가 상황을 악화시키면, 지금은 그 악화된 상태 **위에서** 다음
 * 회차가 시작한다. `CLAUDE.md` 가 적어 둔 것과 반대다 — *"같은 실패가 반복되면 패치를
 * 누적하지 말고 가설과 설계를 다시 검토한다."*
 *
 * ## 이 파일이 하는 일과 하지 않는 일
 *
 * 여기 있는 것은 **판정뿐**이다. 파일을 되돌리는 것은 이미 있는 실행 취소 기구가 하고,
 * 이 모듈은 그것을 부를지 말지를 정한다. 순수 함수라 실제 명령이나 워크스페이스 없이
 * 전 분기를 잴 수 있다.
 */

/** 평가자가 돌려주기로 한 것. 둘 다 없으면 계약을 지키지 않은 출력이다. */
export interface EvaluatorResult {
  pass?: boolean;
  score?: number;
}

export type KeepPolicy = "pass_only" | "score_improvement";

export type KeepDecision =
  /** 비교할 앞선 점수가 없다 — 이번 점수가 기준이 된다. */
  | "baseline"
  /** 남긴다. */
  | "keep"
  /** 되돌린다 — 점수가 내려갔다. */
  | "discard"
  /**
   * 점수를 요구하는 정책인데 평가자가 숫자를 주지 않았다. `pass_only` 처럼 동작하되
   * **조용히 넘어가지 않는다** — 사용자는 점수로 거르고 있다고 믿고 있기 때문이다.
   */
  | "downgraded";

export interface KeepDecisionInput {
  policy: KeepPolicy;
  /** 지금까지 남긴 회차의 점수. 첫 회차에는 없다. */
  keptScore?: number;
  result?: EvaluatorResult;
}

export interface KeepDecisionOutcome {
  decision: KeepDecision;
  /** 이 판정 뒤에 남겨 둘 점수. `discard` 면 기존 값이 그대로다. */
  keptScore?: number;
  /** 목표 이벤트에 그대로 쓰는 한 문장. 왜 그렇게 판정했는지가 들어 있다. */
  reason: string;
}

/**
 * 평가자 출력에서 `{pass, score}` 를 꺼낸다.
 *
 * 관대하게 읽는다 — 로컬 모델이나 스크립트는 JSON 앞뒤에 로그를 붙이고 ```json 울타리를
 * 두르기도 한다. 다만 **아무 JSON 이나 받지는 않는다**: `pass` 나 `score` 중 하나가
 * 제 타입으로 있어야 평가자 결과로 인정한다. 그러지 않으면 테스트 러너가 찍은 엉뚱한
 * JSON 한 줄이 점수로 둔갑한다.
 */
export function parseEvaluatorResult(output: string): EvaluatorResult | undefined {
  for (const candidate of candidateJsonBlocks(output)) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(candidate);
    } catch {
      continue;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;
    const rec = parsed as Record<string, unknown>;
    const pass = typeof rec.pass === "boolean" ? rec.pass : undefined;
    const score = typeof rec.score === "number" && Number.isFinite(rec.score) ? rec.score : undefined;
    if (pass === undefined && score === undefined) continue;
    return { pass, score };
  }
  return undefined;
}

/** 균형 잡힌 중괄호 덩어리를 **뒤에서부터** 내놓는다 — 마지막 JSON 이 결과일 확률이 높다. */
function candidateJsonBlocks(text: string): string[] {
  const blocks: string[] = [];
  let depth = 0;
  let start = -1;
  let inString = false;
  let escaped = false;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (inString) {
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === '"') inString = false;
      continue;
    }
    if (ch === '"') inString = true;
    else if (ch === "{") {
      if (depth === 0) start = i;
      depth += 1;
    } else if (ch === "}") {
      depth -= 1;
      if (depth === 0 && start >= 0) {
        blocks.push(text.slice(start, i + 1));
        start = -1;
      } else if (depth < 0) {
        depth = 0;
        start = -1;
      }
    }
  }
  return blocks.reverse();
}

/**
 * 이 회차를 남길지 버릴지.
 *
 * `pass_only` 가 기본이고 **오늘의 동작 그대로**다(항상 남긴다). 점수로 거르는 것은
 * 사용자가 `score_improvement` 를 고를 때만 일어난다 — 되돌리기는 작업물을 지우는 일이라
 * 기본값이 되어서는 안 된다.
 */
export function keepDecision(input: KeepDecisionInput): KeepDecisionOutcome {
  const score = input.result?.score;

  if (input.policy !== "score_improvement") {
    return { decision: "keep", keptScore: score ?? input.keptScore, reason: "keep policy is pass_only — the iteration is kept regardless of score." };
  }

  if (score === undefined) {
    return {
      decision: "downgraded",
      keptScore: input.keptScore,
      reason:
        "keep policy is score_improvement but the evaluator returned no numeric \"score\" — this iteration was KEPT without a score comparison. Make the evaluator print {\"pass\":…,\"score\":…} or set the policy to pass_only.",
    };
  }

  if (input.keptScore === undefined) {
    return { decision: "baseline", keptScore: score, reason: `score baseline set to ${score}.` };
  }

  /*
   * 같은 점수는 **남긴다.** 되돌리기는 작업을 버리는 일이므로, 애매한 자리에서는 하지
   * 않는 쪽으로 기운다 — 점수가 그대로라는 것은 나빠졌다는 증거가 아니다.
   */
  if (score >= input.keptScore) {
    return { decision: "keep", keptScore: score, reason: `score ${score} >= kept ${input.keptScore} — iteration kept.` };
  }

  return { decision: "discard", keptScore: input.keptScore, reason: `score ${score} < kept ${input.keptScore} — iteration discarded.` };
}

/**
 * 한 회차를 되돌리는 통로. `GoalRuntime` 이 실행 취소 기구를 직접 알지 않게 하려고 둔
 * 이음매다 — 판정은 이 파일에서 다 끝나고, 실제 파일 복원은 이미 있는 기구가 한다.
 */
export interface IterationReverter {
  revertIteration(sessionId: string): Promise<{ reverted: boolean; detail: string }>;
}

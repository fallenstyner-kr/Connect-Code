import type { GoalRecord } from "./GoalStore.js";
import { hasClarificationBlock } from "./AmbiguityGate.js";

/*
 * 로그 계약: 계측 없음 — 프롬프트 문자열을 만들고 알아보기만 한다. 실패할 수 있는 동작이 없다.
 */

/**
 * `buildGoalPrompt` 의 첫 줄 — `/goal`·`ralph` 회차 프롬프트를 알아보는 표지다(Plan 167 리뷰 M-2). **저장 형식이다** —
 * 바꾸면 `isGoalIterationPrompt` 가 이미 저장된 회차 프롬프트를 놓친다. `PLAN_PROMPT_HEADER`(PlanPrompt.ts)와 같은 방식이다.
 */
export const GOAL_PROMPT_HEADER = "You are running an CONNECT Code goal iteration.";

/**
 * goal 이 **검증을 지나** 완료됐을 때의 결과 문구(`GoalRuntime`) — 세션 저널은 이것으로만 goal 완료를 증거 있는 완료로 본다(Plan 171 리뷰 M-4).
 * 검증기 없는 자동 완료 · 검토 승인은 다른 문구다. 바꾸면 저널의 완료 판정이 바뀐다.
 */
export const GOAL_COMPLETED_BY_VERIFIER = "Goal completed by verifier.";
export const GOAL_COMPLETED_BY_COMPLETION_VERIFICATION = "Goal completed by completion verification.";

/*
 * 머리말 이전(1.6.50 이하)에 저장된 회차 프롬프트의 모양 — `Goal: <objective>` 로 시작하고 `Iteration: n/m`·`Status:`·고정 지시
 * 줄이 이어진다. 사람이 이 네 줄을 그대로 칠 일은 없다. 목표 글이 여러 줄이어도 맞도록 첫 줄이 아니라 이어지는 줄을 본다.
 */
const LEGACY_GOAL_PROMPT_SHAPE = /\nIteration: \d+\/\d+\nStatus: [a-z_-]+\nContinue only with changes that directly advance the goal\./;

/**
 * 이 `user` 턴이 goal 실행기(`GoalRuntime`, `/goal`·`ralph`)가 회차마다 지어 넣은 프롬프트인가 (Plan 167 리뷰 M-2).
 *
 * 회차 프롬프트는 사용자 세션에 `user` 역할로 쌓이지만 사람이 친 글이 아니다. 사람 턴으로 세면 압축이 끼어든 사용자 지시 대신
 * 회차 프롬프트를 "최신 지시" 로 잡고(지시는 요약으로만 남는다), 데스크톱 다시 열기 · 되감기도 그것을 사람의 질문으로 본다.
 * 모델에게 가는 본문은 바꾸지 않는다 — 합성 표식(`markSyntheticTurn`)이 아니라 머리말로 알아본다(계획 단계 프롬프트와 같다).
 */
export function isGoalIterationPrompt(message: { role: string; content: unknown }): boolean {
  if (message.role !== "user" || typeof message.content !== "string") return false;
  return message.content.startsWith(GOAL_PROMPT_HEADER)
    || (message.content.startsWith("Goal: ") && LEGACY_GOAL_PROMPT_SHAPE.test(message.content));
}

export function buildGoalPrompt(goal: GoalRecord): string {
  return [
    GOAL_PROMPT_HEADER,
    `Goal: ${goal.objective}`,
    `Iteration: ${goal.iteration}/${goal.maxIterations}`,
    `Status: ${goal.status}`,
    "Continue only with changes that directly advance the goal.",
    "Use verifier results as the source of truth for completion.",
    // Plan 127 (D-04): same guard as the plan phase prompt — a goal objective carries the gate's settled
    // Q&A too, and the reported run reproduced the scoring JSON inside goal iterations as well.
    ...(hasClarificationBlock(goal.objective)
      ? ["The goal's clarification block records requirements that are ALREADY settled. Treat them as given: do not re-open them, do not score the goal's clarity, and never respond with clarification/scoring JSON (goal/constraints/criteria/weakestDimension/gap/nextQuestion)."]
      : []),
    // Plan 124 (F-03): let the model tell the loop whether it is still working, stuck, or done, so a
    // mid-progress turn is not treated as "ready to verify" and paused for review every iteration.
    "At the END of this turn call the goal_progress tool once: decision='continue' if you did useful work but have more to do, 'blocked' if you need user input to proceed, 'ready_to_verify' if the goal's work is complete.",
  ].join("\n");
}

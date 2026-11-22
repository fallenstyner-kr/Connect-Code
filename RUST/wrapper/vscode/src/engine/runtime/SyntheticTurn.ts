import type { ChatMessage } from "../../providers/types.js";
import { isHookContextMessage } from "./HookContextMarker.js";
import { isPlanPhasePrompt } from "./PlanPrompt.js";
import { isGoalIterationPrompt } from "./GoalPrompt.js";
import { isCompactionAnchor } from "./CompactionAnchor.js";

/**
 * 엔진이 스스로 지어 넣은 `user` 턴에 붙이는 표식 — 38회차 QA BUG-K.
 *
 * ## 왜 필요한가
 *
 * 대화 이력에서 `role: "user"` 는 두 가지를 뜻한다. 하나는 **사람이 친 글**이고, 다른
 * 하나는 **엔진이 모델을 다시 몰기 위해 지어 넣은 글**이다(도구 반복 회복, 도구 없는
 * 답 폐기 후 재시도, 유휴 중단, 응답 루프, 훅이 주입한 파일 내용). 프로토콜에는 둘을
 * 가르는 자리가 없어 저장본에서는 구분이 사라진다.
 *
 * 실측(패키징된 1.6.6): 앱을 껐다 켜고 대화를 다시 열었더니 이 두 줄이 **사용자
 * 말풍선**으로 그려져 있었다.
 *
 *   --- AGENTS.md (C:\Users\<계정명>\...\r38-ws\AGENTS.md) ---
 *   [Tool required] The previous assistant response did not call a tool, ...
 *
 * 하나는 사용자의 계정명이 든 절대 경로였고, 하나는 한국어 화면에 뜬 영어 내부
 * 프롬프트였다. 실행 중에는 둘 다 말풍선이 되지 않는다 — **복원 경로만의 문제**이고,
 * 원인은 저장본에 표식이 없어 복원이 가릴 수 없었다는 것이다.
 *
 * ## 왜 새 표식인가
 *
 * `HOOK_CONTEXT_MARKER`(Plan 105 F-2)가 같은 일을 하지만 붙는 자리가 **프롬프트 앞에
 * 끼우는 훅 컨텍스트 한 덩어리**뿐이다. 그 표식은 "다음 프롬프트에서 지우고 새로 만든다"
 * 는 수명 규칙까지 함께 지고 있어서, 수명이 다른 회복 힌트에 그대로 붙이면 의미가 겹친다.
 * 그래서 **인식만 하는** 표식을 따로 두고, 판정 함수 하나가 둘을 함께 본다.
 *
 * ## 무엇을 바꾸지 않았나
 *
 * - **저장은 그대로 한다.** 표식은 가리기 위한 것이지 지우기 위한 것이 아니다. 이력에서
 *   빼면 다음 세션의 모델이 보는 문맥이 달라지고, 그것은 이 결함과 다른 판단이다.
 * - **사용자가 실행 중에 보낸 조종 메시지(steering)에는 붙이지 않는다.** 그것은 사람이
 *   실제로 친 글이고, 가리면 자기가 한 말이 사라진다.
 *
 * ## 로그 계약
 *
 * 이 모듈은 아무것도 기록하지 않는다 — 순수 문자열 판정이다. 실패할 수 있는 동작이 없다.
 */
export const SYNTHETIC_TURN_MARKER = "__connect_synthetic_turn__";

/** 엔진이 지어 넣는 `user` 턴 본문에 표식을 붙인다. */
export function markSyntheticTurn(content: string): string {
  return content.startsWith(SYNTHETIC_TURN_MARKER) ? content : `${SYNTHETIC_TURN_MARKER}\n${content}`;
}

/**
 * 사람이 친 글이 아닌 `user` 턴인가.
 *
 * 표식이 붙기 전에 저장된 대화는 `false` 로 나온다 — 옛 기록을 소급해 가리지는 못한다.
 * 지어내는 것보다 낫다: 모르는 것을 안다고 하지 않는다.
 */
export function isSyntheticUserMessage(message: Pick<ChatMessage, "role" | "content">): boolean {
  if (message.role !== "user") return false;
  return message.content.startsWith(SYNTHETIC_TURN_MARKER) || isHookContextMessage(message);
}

/**
 * 사람이 실제로 친 `user` 턴인가 — Plan 167 F-07 의 정본 판정. 다른 계획(168 원장 `origin`, 171 `user_prompt`)과
 * 데스크톱 복원·되감기·기억 옮기기가 이 함수 하나를 쓴다.
 *
 * 아닌 것: 합성 턴 · 훅 문맥 · 계획 실행기가 단계마다 넣는 프롬프트(합성 표식이 없다) · goal 실행기(`/goal`·`ralph`)가 회차마다
 * 넣는 프롬프트(합성 표식이 없다 — 머리말 또는 옛 모양으로 알아본다, Plan 167 리뷰 M-2) · 압축 앵커(합성 표식이 없다).
 * 실행 중 끼어든 조종 메시지(steering)는 사람의 글이므로 참이다.
 *
 * `isSyntheticUserMessage` 가 이미 훅 문맥을 잡지만 정본 식(Plan 167 F-07)을 그대로 둔다 — 그 함수의 범위가 바뀌어도
 * 이 판정은 흔들리지 않는다. 빈 글인지는 보지 않는다(호출자가 정한다).
 */
export function isRealUserTurn(message: Pick<ChatMessage, "role" | "content">): boolean {
  return message.role === "user"
    && !isSyntheticUserMessage(message)
    && !isHookContextMessage(message)
    && !isPlanPhasePrompt(message)
    && !isGoalIterationPrompt(message)
    && !isCompactionAnchor(message);
}

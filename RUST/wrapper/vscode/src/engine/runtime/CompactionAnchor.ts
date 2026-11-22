import type { ChatMessage } from "../../providers/types.js";

/**
 * 압축 앵커의 머리말과 판정 — Plan 167 F-07.
 *
 * 압축은 cold 구간으로 밀린 사용자 요청을 작업 뷰에 `user` 턴으로 다시 넣는다. 둘이다.
 *
 * - **첫 앵커** — 작업 의도(첫 실제 사용자 턴). 머리말은 예전 그대로다.
 * - **마지막 앵커** — cold 로 밀린 최신 사람 지시(실행 중 끼어든 조종 메시지 포함). 원문 **전체**를 싣는다 —
 *   앞뒤만 남기는 절단은 중간의 금지·수정 지시를 없앤다.
 *
 * 앵커에는 합성 표식이 없다. 모델에게 가는 모양(user 역할, 머리말 + 원문)을 예전 첫 앵커와 같게 두려는 것이다.
 * 그래서 화면 복원·되감기·"실제 사용자 턴" 판정은 이 머리말로 앵커를 알아본다(`isCompactionAnchor`).
 *
 * 이 모듈이 따로 있는 이유: `AutoCompact` 가 `isRealUserTurn`(SyntheticTurn) 을 쓰고 `SyntheticTurn` 이 이 판정을 쓴다.
 * 둘을 서로 가져오면 순환 import 가 된다. `AutoCompact` 가 여기 것을 다시 내보낸다 — 데스크톱은 그쪽에서 가져온다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 문자열 판정이다. 실패할 수 있는 동작이 없다.
 */

/** 첫 앵커의 머리말. **저장 형식이다** — 바꾸면 이미 저장된 대화의 앵커를 알아보지 못한다. */
export const ANCHOR_PREFIX = "[Original request — earlier conversation was compacted]\n";

/** 마지막 앵커의 머리말. 저장 형식이다(위와 같은 이유). */
export const LATEST_ANCHOR_PREFIX = "[Latest request — preserved verbatim]\n";

/** 압축이 다시 넣은 앵커 `user` 턴인가 — 첫·마지막 둘 다. 사람이 친 글이 아니다. */
export function isCompactionAnchor(message: { role: string; content: unknown }): boolean {
  return message.role === "user"
    && typeof message.content === "string"
    && (message.content.startsWith(ANCHOR_PREFIX) || message.content.startsWith(LATEST_ANCHOR_PREFIX));
}

/** 앵커의 원문 — 머리말을 벗긴다. 앵커가 아니면 `undefined`. 재압축 때 머리말이 쌓이지 않게 쓴다. */
export function compactionAnchorOriginal(message: Pick<ChatMessage, "role" | "content">): string | undefined {
  if (!isCompactionAnchor(message)) return undefined;
  const prefix = message.content.startsWith(ANCHOR_PREFIX) ? ANCHOR_PREFIX : LATEST_ANCHOR_PREFIX;
  return message.content.slice(prefix.length);
}

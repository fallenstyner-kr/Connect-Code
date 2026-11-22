/**
 * 일반 텍스트 선택기 — Plan 169 §5.6 `plain`: `error|fail|exception|denied|not found` 줄(최대 20). 앞 · 뒤 줄은 envelope 의 head/tail 이
 * 이미 싣는다(같은 줄을 두 번 싣지 않는다).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { headTailWithOmission, PROBLEM_LINE, splitLines, type SelectorLimits } from "./common.js";

const MAX_PROBLEM_LINES = 20;

/** 문제 줄 — 상한을 넘으면 앞 절반 + 건너뛴 수 + 뒤 절반(169 재검토 Low-1: 끝의 진짜 원인을 버리지 않는다, 리뷰 후속: 건너뛴 수를 말한다). */
export function selectPlainEvidence(text: string, limits: SelectorLimits): string[] {
  const hits = splitLines(text).filter((line) => PROBLEM_LINE.test(line));
  return headTailWithOmission(hits, Math.min(MAX_PROBLEM_LINES, limits.maxLines));
}

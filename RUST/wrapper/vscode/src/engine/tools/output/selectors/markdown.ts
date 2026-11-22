/**
 * 마크다운 선택기 — Plan 169 §5.6 `markdown`: 헤딩 목차(최대 30), 첫 절 앞부분.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { clipLine, splitLines, type SelectorLimits } from "./common.js";

export function selectMarkdownEvidence(text: string, limits: SelectorLimits): string[] {
  const lines = splitLines(text);
  const headings: string[] = [];
  let inFence = false;
  for (const line of lines) {
    if (/^```/.test(line)) inFence = !inFence;
    if (!inFence && /^#{1,6} /.test(line) && headings.length < 30) headings.push(clipLine(line));
  }
  const firstBody = lines.filter((line) => line.trim() && !/^#{1,6} /.test(line)).slice(0, 3).map(clipLine);
  return [...headings, ...firstBody].slice(0, limits.maxLines);
}

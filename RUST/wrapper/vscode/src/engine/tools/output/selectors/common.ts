/**
 * 선택기 공용 — Plan 169 §5.6. 증거는 **원본 문자열의 발췌**만이다(요약 문장을 만들지 않는다 — 게이트는 LLM 을 쓰지 않는다).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */

/** 증거 한 줄의 최대 길이(글자). 넘으면 코드포인트 경계에서 자른다. */
export const EVIDENCE_LINE_MAX_CHARS = 300;

export interface SelectorLimits {
  /** 이 선택기가 낼 수 있는 최대 줄 수(프로파일의 증거 줄 상한). */
  maxLines: number;
  /** 작업공간 루트 — 스택 프레임의 "작업공간 안" 판정에 쓴다. */
  workspaceRoot?: string;
  /**
   * 분석 창의 조각 경계(169 재검토 Low-2) — 글을 `splitLines` 로 나눈 줄 번호(0부터) 중 새 조각이 시작하는 곳. 큰 출력은 앞 · 가운데 발췌 ·
   * 뒤가 이어 붙어 있어서, 한 실패의 뒤 줄을 모을 때 이 경계를 넘으면 원본에서 멀리 떨어진 줄이 섞인다. 없으면(작은 글) 경계 없음.
   */
  segmentStarts?: readonly number[];
}

/**
 * 같은 줄은 한 번만, 순서 유지, `max` 개까지 — 넘으면 **앞 절반 + 뒤 절반**(169 재검토 Low-1). 앞만 남기면 긴 실패 로그의 끝에 있는 진짜 원인
 * (마지막 문제 줄)이 사라졌다. 앞은 앞에서, 뒤는 뒤에서 모으고 겹치지 않는다.
 */
export function uniqueHeadTail(lines: readonly string[], max: number): string[] {
  const headMax = Math.ceil(Math.max(0, max) / 2);
  const tailMax = Math.max(0, max) - headMax;
  const seen = new Set<string>();
  const head: string[] = [];
  let i = 0;
  for (; i < lines.length && head.length < headMax; i += 1) {
    const clipped = clipLine(lines[i]!);
    if (!clipped || seen.has(clipped)) continue;
    seen.add(clipped);
    head.push(clipped);
  }
  const tail: string[] = [];
  for (let j = lines.length - 1; j >= i && tail.length < tailMax; j -= 1) {
    const clipped = clipLine(lines[j]!);
    if (!clipped || seen.has(clipped)) continue;
    seen.add(clipped);
    tail.push(clipped);
  }
  return [...head, ...tail.reverse()];
}

/** 건너뛴 문제 줄 수 표시(169 리뷰 후속 Low) — 모델이 "증거가 이것뿐" 으로 읽지 않게. 고정 문구다. */
export function omittedProblemLines(count: number): string {
  return `[… ${count} more matching lines omitted …]`;
}

/**
 * `uniqueHeadTail` 과 같되, 서로 다른 줄이 `max` 를 넘으면 한 칸을 가운데의 건너뛴 수 표시(`omittedProblemLines`)에 쓴다 — 결과는 언제나
 * `max` 이하다. 넘치지 않으면 `uniqueHeadTail` 과 같다(바이트 동일).
 */
export function headTailWithOmission(lines: readonly string[], max: number): string[] {
  const distinct = new Set<string>();
  for (const line of lines) {
    const clipped = clipLine(line);
    if (clipped) distinct.add(clipped);
  }
  if (distinct.size <= max) return uniqueHeadTail(lines, max);
  const picked = uniqueHeadTail(lines, Math.max(0, max - 1));
  const marker = omittedProblemLines(distinct.size - picked.length);
  const headCount = Math.ceil(picked.length / 2);
  return [...picked.slice(0, headCount), marker, ...picked.slice(headCount)];
}

/** 코드포인트 경계에서 앞 `max` 글자. */
export function headChars(text: string, max: number): string {
  if (text.length <= max) return text;
  let end = Math.max(0, max);
  const code = text.charCodeAt(end - 1);
  if (code >= 0xd800 && code <= 0xdbff) end -= 1;
  return text.slice(0, end);
}

/** 코드포인트 경계에서 뒤 `max` 글자. */
export function tailChars(text: string, max: number): string {
  if (text.length <= max) return text;
  let start = Math.max(0, text.length - max);
  const code = text.charCodeAt(start);
  if (code >= 0xdc00 && code <= 0xdfff) start += 1;
  return text.slice(start);
}

export function clipLine(line: string): string {
  // `trimEnd` — `/\s+$/` 는 줄 중간의 긴 공백 토막에서 2차 시간이다(100k 자 7초, DESKTOP-P1R3-004 독립 검토). 지우는 글자 집합은 같다.
  const trimmed = line.trimEnd();
  return trimmed.length > EVIDENCE_LINE_MAX_CHARS ? `${headChars(trimmed, EVIDENCE_LINE_MAX_CHARS)}…` : trimmed;
}

/**
 * 정규식에 넣는 한 줄의 상한(글자) — 압축된 번들 · 긴 로그 한 줄에서 선택기 정규식이 역추적으로 이차 시간이 되지 않게 모든 선택기가
 * 정규식 전에 줄을 이 길이로 자른다(리뷰 H-2: 256 KB 한 줄에 114.7초). 증거 줄은 어차피 `EVIDENCE_LINE_MAX_CHARS` 로 잘린다.
 */
export const REGEX_LINE_MAX_CHARS = 2_000;

/** 선택기용 줄 — CRLF · 단독 CR 을 줄 끝으로, 줄마다 앞 `REGEX_LINE_MAX_CHARS` 자만. */
export function splitLines(text: string): string[] {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  for (let i = 0; i < lines.length; i += 1) if (lines[i]!.length > REGEX_LINE_MAX_CHARS) lines[i] = lines[i]!.slice(0, REGEX_LINE_MAX_CHARS);
  return lines;
}

/** 같은 줄은 한 번만, 순서 유지, `max` 개까지. */
export function uniqueLimited(lines: readonly string[], max: number): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const line of lines) {
    if (out.length >= max) break;
    const clipped = clipLine(line);
    if (!clipped || seen.has(clipped)) continue;
    seen.add(clipped);
    out.push(clipped);
  }
  return out;
}

/** `error|fail|exception|denied|not found` 줄(§5.6 plain). */
export const PROBLEM_LINE = /error|fail|exception|denied|not found/i;

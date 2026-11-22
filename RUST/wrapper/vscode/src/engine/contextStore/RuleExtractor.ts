/**
 * 사용자 지시(규칙) 추출 — Plan 171 §4.3. LLM 없이 결정적 패턴만.
 *
 * - 입력은 **실제 사용자 턴**의 글뿐이다(호출자가 `isRealUserTurn` · 원장 `origin` 으로 거른다 — 계획 단계 프롬프트 · 압축 앵커 · 합성 턴은
 *   여기 오지 않는다, V-27).
 * - 문장 단위로 나누고 부정 · 금지 · 필수 지시 패턴이 있는 문장만 고른다. 문장은 **원문 그대로**(바꿔 쓰지 않고 자르지 않는다) — 긴 문장의
 *   뒤쪽 예외 · 조건을 버리지 않는다(청사진 §11.7). 원문 위치(span, UTF-16 오프셋)를 함께 돌려준다.
 * - 같은 메시지 안의 같은 문장(정규화 후 해시)은 한 번만. 다른 메시지의 같은 문장은 별개 사실이다(dedupe 키가 메시지 ID 를 포함한다).
 * - 오탐보다 누락이 낫다는 원칙(§3 비목표)이지만, 측정(V-05)은 명시 지시 recall ≥ 0.95 · precision ≥ 0.80 을 잠정 기준으로 둔다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { createHash } from "node:crypto";

/** §4.3 한국어 패턴. */
const KOREAN_PATTERNS: readonly RegExp[] = [
  /하지\s?마/,
  /하지\s?말/,
  /절대(?!값|경로|적|온도|평가|다수|음감|권력|군주|자)/,
  /금지/,
  /건드리지/,
  /바꾸지\s?마/,
  /반드시/,
  /(?:^|\s)꼭\s/,
  /만\s*(?:사용|써)/,
  /유지해/,
  /건너뛰지/,
];

/** §4.3 영어 패턴(대소문자 무시). */
const ENGLISH_PATTERNS: readonly RegExp[] = [
  /\bdo not\b/i,
  /\bdon['’]t\b/i,
  /\bnever\b/i,
  /\bmust(?: not)?\b/i,
  /\bonly use\b/i,
  /\bkeep\b[^.!?\n]*\bunchanged\b/i,
  /\bwithout\b/i,
];

export interface ExtractedRule {
  /** 원문 문장(앞뒤 공백만 걷는다). */
  text: string;
  /** 메시지 안 위치(UTF-16 오프셋, 끝 제외). */
  spanStart: number;
  spanEnd: number;
  /** 정규화(공백 접기 · 소문자) 뒤의 SHA-256 앞 16 hex — 같은 메시지 안의 중복 판정. */
  normalizedHash: string;
}

/** 이 문장이 규칙 후보인가. */
export function isRuleSentence(sentence: string): boolean {
  return KOREAN_PATTERNS.some((pattern) => pattern.test(sentence)) || ENGLISH_PATTERNS.some((pattern) => pattern.test(sentence));
}

/**
 * 문장 경계: 줄바꿈, 또는 `.` `!` `?` `。` 뒤의 공백. 소수점(`1.5`) · 파일 이름(`a.ts`) · 줄임표는 공백이 뒤따르지 않으면 끊지 않는다.
 * 코드 펜스(```) 안은 문장으로 보지 않는다 — 붙여 넣은 코드의 `// do not …` 주석은 사용자 지시가 아니다.
 */
export function splitSentences(text: string): Array<{ text: string; start: number; end: number }> {
  const out: Array<{ text: string; start: number; end: number }> = [];
  let inFence = false;
  let lineStart = 0;
  const pushRange = (start: number, end: number): void => {
    let a = start;
    let b = end;
    while (a < b && /\s/.test(text[a]!)) a += 1;
    while (b > a && /\s/.test(text[b - 1]!)) b -= 1;
    if (b > a) out.push({ text: text.slice(a, b), start: a, end: b });
  };
  // CommonMark 펜스(171 리뷰 H-1): 여는 펜스는 같은 문자 3개 이상, 닫는 펜스는 **같은 문자 · 여는 펜스 이상의 길이** · 정보 문자열 없음.
  // 예전에는 길이를 보지 않고 ``` 마다 토글해서, 4개짜리 펜스로 감싼 첨부 안의 ```text 가 펜스를 닫고 그 안의 글이 "사용자 지시" 가 됐다.
  let fence: { char: string; length: number } | undefined;
  while (lineStart <= text.length) {
    let lineEnd = text.indexOf("\n", lineStart);
    if (lineEnd < 0) lineEnd = text.length;
    const line = text.slice(lineStart, lineEnd).replace(/\r$/, "");
    const marker = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (inFence) {
      if (marker && fence && marker[1]![0] === fence.char && marker[1]!.length >= fence.length && marker[2]!.trim() === "") {
        inFence = false;
        fence = undefined;
      }
    } else if (marker && !(marker[1]![0] === "`" && marker[2]!.includes("`"))) {
      inFence = true;
      fence = { char: marker[1]![0]!, length: marker[1]!.length };
    } else {
      let sentenceStart = lineStart;
      for (let i = lineStart; i < lineEnd; i += 1) {
        const ch = text[i]!;
        if ((ch === "." || ch === "!" || ch === "?" || ch === "。") && (i + 1 >= lineEnd || /\s/.test(text[i + 1]!))) {
          pushRange(sentenceStart, i + 1);
          sentenceStart = i + 1;
        }
      }
      pushRange(sentenceStart, lineEnd);
    }
    if (lineEnd >= text.length) break;
    lineStart = lineEnd + 1;
  }
  return out;
}

export function normalizedRuleHash(sentence: string): string {
  return createHash("sha256").update(sentence.replace(/\s+/g, " ").trim().toLowerCase(), "utf8").digest("hex").slice(0, 16);
}

/**
 * 첨부 머리(171 리뷰 H-1) — VSIX · CLI(`withAttachedFiles`)는 친 글 뒤에 이 머리 이하로 첨부 본문을 붙이고, 데스크톱(`buildContextBlock`)은 이
 * 머리로 시작하는 첨부 블록을 친 글 **앞**에 둔다. 두 문자열은 그 조립부가 이 상수를 쓴다(바꾸면 모델 요청 본문이 바뀐다 — 그대로 둔다).
 */
export const ATTACHED_FILES_MARKER = "\n\nAttached files:\n";
/** 첨부만 있고 친 글이 없을 때 `withAttachedFiles`(VSIX · CLI)가 넣는 기본 문구 — 정의는 여기 하나(재검토 N-3: 친 글로 세지 않는다). */
export const ATTACHMENTS_DEFAULT_PROMPT = "Please inspect these files.";
export const DESKTOP_CONTEXT_HEADER = "아래는 사용자가 첨부한 컨텍스트입니다.\n\n";

/**
 * 사용자가 **친** 글의 범위(171 리뷰 H-1). 첨부 파일 본문은 사용자 발화가 아니다 — 그 안의 "must · never" 문장을 "user said" 규칙으로 만들면
 * 첨부 문서가 재개 스냅샷의 사용자 지시가 된다. 호스트가 범위(`typedSpan`)를 알려 주면 그것을, 없으면 결정적 폴백: VSIX · CLI 모양은 첨부 머리
 * 앞까지, 데스크톱 모양(첨부가 앞)은 경계를 글에서 믿을 수 없으므로 빈 범위(규칙 없음 — 오탐보다 누락이 낫다).
 */
export function userTypedSpan(content: string, typedSpan?: { start: number; end: number }): { start: number; end: number } {
  if (typedSpan && Number.isInteger(typedSpan.start) && Number.isInteger(typedSpan.end) && typedSpan.start >= 0 && typedSpan.end >= typedSpan.start && typedSpan.end <= content.length) {
    return { start: typedSpan.start, end: typedSpan.end };
  }
  if (content.startsWith(DESKTOP_CONTEXT_HEADER)) return { start: 0, end: 0 };
  const at = content.indexOf(ATTACHED_FILES_MARKER);
  // Plan 171 재검토 N-3: 첨부만 있고 친 글이 없으면 `withAttachedFiles` 가 기본 문구를 넣는다 — 사용자가 친 글이 아니다(빈 범위).
  if (at >= 0 && content.slice(0, at) === ATTACHMENTS_DEFAULT_PROMPT) return { start: 0, end: 0 };
  return { start: 0, end: at >= 0 ? at : content.length };
}

/** 사용자가 친 글에서만 규칙 문장을 고른다 — span 은 메시지 전체 기준으로 돌려준다. */
export function extractUserRules(content: string, typedSpan?: { start: number; end: number }, maxScanChars = 64 * 1024): ExtractedRule[] {
  const span = userTypedSpan(content, typedSpan);
  if (span.end <= span.start) return [];
  return extractRules(content.slice(span.start, span.end), maxScanChars).map((rule) => ({ ...rule, spanStart: rule.spanStart + span.start, spanEnd: rule.spanEnd + span.start }));
}

/** 사용자 턴 글에서 규칙 문장들(§4.3). 글이 너무 길면(64 KiB 초과) 앞 64 KiB 만 본다 — 붙여 넣은 큰 글 전체를 문장으로 나누지 않는다. */
export function extractRules(text: string, maxScanChars = 64 * 1024): ExtractedRule[] {
  const source = text.length > maxScanChars ? text.slice(0, maxScanChars) : text;
  const seen = new Set<string>();
  const out: ExtractedRule[] = [];
  for (const sentence of splitSentences(source)) {
    if (!isRuleSentence(sentence.text)) continue;
    const hash = normalizedRuleHash(sentence.text);
    if (seen.has(hash)) continue;
    seen.add(hash);
    out.push({ text: sentence.text, spanStart: sentence.start, spanEnd: sentence.end, normalizedHash: hash });
  }
  return out;
}

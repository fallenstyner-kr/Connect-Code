/**
 * 암묵 의도 발췌용 메모리 BM25 — Plan 169 §5.10.
 *
 * 게이트가 큰 출력을 줄이는 순간, 이번 run 의 마지막 실제 사용자 지시 + 이 호출의 명령 · 인자 요약과 맞는 구간을 **LLM · 저장소 없이
 * 결정적으로** 골라 함께 싣는다(포인터만으로는 증거가 모델에 닿지 않는다). 이 계획(게이트)만 쓴다 — Plan 170 의 FTS 토큰화와 공유하지
 * 않는다(166 §15.6 H-3).
 *
 * - 청크: 줄 경계, `LINES_PER_CHUNK` 줄 창. 한 줄이 `MAX_CHUNK_CHARS` 보다 크면 코드포인트 경계에서 나눈다.
 * - 토큰화: 유니코드 글자 · 숫자 연속 + 식별자 분해(camelCase · `_` · `.` · `/` · `-`) + 한글 연속의 2음절 조각, 소문자.
 * - 순위: BM25(k1 1.2, b 0.75). 동률은 청크 순번 오름차순. 같은 입력 → 같은 출력.
 * - 상한: 입력 `MAX_INPUT_CHARS`, 청크 `MAX_CHUNKS`, 질의 항 `MAX_QUERY_TERMS` — 선형 시간(측정은 V-30 · 구현 기록).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */

export const LINES_PER_CHUNK = 20;
export const MAX_CHUNK_CHARS = 4_000;
export const MAX_INPUT_CHARS = 16 * 1024 * 1024;
export const MAX_CHUNKS = 20_000;
export const MAX_QUERY_TERMS = 64;
export const MAX_DISTINCT_TERMS = 12;

export interface TextChunk {
  /** 1부터 세는 시작 줄. */
  lineStart: number;
  /** 끝 줄(포함). */
  lineEnd: number;
  text: string;
  /** 이 청크가 나온 원본 스트림(게이트가 단다 — `stdout` · `stderr` · `result` · `text` …). 줄 번호는 그 스트림 안의 것이다. */
  stream?: string;
}

export interface RankedChunk extends TextChunk {
  score: number;
  ordinal: number;
}

function sliceCodePoints(text: string, max: number): string[] {
  const parts: string[] = [];
  let start = 0;
  while (start < text.length) {
    let end = Math.min(text.length, start + max);
    if (end < text.length) {
      const code = text.charCodeAt(end - 1);
      if (code >= 0xd800 && code <= 0xdbff) end -= 1;
    }
    parts.push(text.slice(start, end));
    start = end;
  }
  return parts;
}

/**
 * 줄 경계 청크. 입력 · 청크 수 상한을 넘는 부분은 보지 않는다. 줄 끝은 LF 하나다 — CRLF 의 CR 만 떼고, 단독 CR(진행 표시)은 줄을 끊지
 * 않는다. 그래야 보관 아티팩트 · `countLines` · Plan 170 복원의 줄 번호와 같다(리뷰 M-8). `firstLine` 은 글이 원본의 몇째 줄부터인지(뒤쪽
 * 조각을 따로 청크할 때).
 */
export function chunkLines(text: string, linesPerChunk = LINES_PER_CHUNK, firstLine = 1): TextChunk[] {
  const source = text.length > MAX_INPUT_CHARS ? text.slice(0, MAX_INPUT_CHARS) : text;
  const lines = source.replace(/\r\n/g, "\n").split("\n");
  const chunks: TextChunk[] = [];
  let buffer: string[] = [];
  let bufferChars = 0;
  let bufferStart = 1;
  const flush = (endLine: number): void => {
    if (buffer.length === 0) return;
    chunks.push({ lineStart: bufferStart, lineEnd: endLine, text: buffer.join("\n") });
    buffer = [];
    bufferChars = 0;
  };
  for (let i = 0; i < lines.length && chunks.length < MAX_CHUNKS; i += 1) {
    const lineNo = i + firstLine;
    const line = lines[i]!;
    if (line.length > MAX_CHUNK_CHARS) {
      flush(lineNo - 1);
      for (const part of sliceCodePoints(line, MAX_CHUNK_CHARS)) {
        if (chunks.length >= MAX_CHUNKS) break;
        chunks.push({ lineStart: lineNo, lineEnd: lineNo, text: part });
      }
      bufferStart = lineNo + 1;
      continue;
    }
    if (buffer.length === 0) bufferStart = lineNo;
    if (buffer.length >= linesPerChunk || bufferChars + line.length > MAX_CHUNK_CHARS) {
      flush(lineNo - 1);
      bufferStart = lineNo;
    }
    buffer.push(line);
    bufferChars += line.length + 1;
  }
  if (chunks.length < MAX_CHUNKS) flush(Math.min(lines.length + firstLine - 1, bufferStart + buffer.length - 1));
  // 마지막 빈 줄 하나만 남은 청크는 의미가 없다.
  return chunks.filter((chunk) => chunk.text.trim().length > 0);
}

const WORD = /[\p{L}\p{N}_]+/gu;
const HANGUL_RUN = /[가-힣]+/g;

/** 식별자 분해가 필요한 낱말 — `_` 또는 camelCase 경계가 있다. */
const SPLITTABLE = /_|[a-z0-9][A-Z]|[A-Z][A-Z][a-z]/;

/** 토큰화(§5.10). 같은 입력 → 같은 출력. */
export function tokenize(text: string): string[] {
  const out: string[] = [];
  for (const match of text.matchAll(WORD)) {
    const raw = match[0];
    const lower = raw.toLowerCase();
    if (/[가-힣]/.test(raw)) {
      for (const run of raw.matchAll(HANGUL_RUN)) {
        const syllables = run[0];
        if (syllables.length === 1) out.push(syllables);
        for (let i = 0; i + 1 < syllables.length; i += 1) out.push(syllables.slice(i, i + 2));
      }
      const rest = raw.replace(HANGUL_RUN, " ").trim();
      for (const part of rest.split(/\s+/)) if (part) out.push(part.toLowerCase());
      continue;
    }
    out.push(lower);
    // 식별자 분해 — `_` 와 camelCase(점 · 슬래시 · 하이픈은 이미 WORD 가 끊는다). 경계가 없는 낱말(대부분)은 나누지 않는다(성능).
    if (!SPLITTABLE.test(raw)) continue;
    const pieces = raw.split("_").flatMap((piece) => piece.split(/(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])/));
    if (pieces.length > 1) for (const piece of pieces) if (piece) out.push(piece.toLowerCase());
  }
  return out;
}

/**
 * 질의에서 뺄 기능어 — 거의 모든 청크에 부분 문자열로 들어 있어 후보 거르기를 무력하게 만들고, BM25 에서도 변별력이 없다.
 */
const STOP_TERMS: ReadonlySet<string> = new Set([
  "the", "and", "for", "with", "why", "does", "did", "what", "how", "this", "that", "from", "are", "was", "were", "not", "but", "you",
  "your", "can", "have", "has", "its", "into", "when", "then", "than", "there", "which", "would", "should", "could", "please", "fix",
  "check", "see", "get", "let", "make", "use", "all", "any", "one", "out", "now", "just",
]);

/** 질의 항 — 토큰화 뒤 기능어 · 2글자 미만(한글 2음절 조각은 남는다)을 빼고 상한까지. */
export function queryTermsOf(query: string): string[] {
  return [...new Set(tokenize(query))]
    .filter((term) => !STOP_TERMS.has(term) && (term.length >= 3 || /[가-힣]/.test(term) || /\d/.test(term)))
    .slice(0, MAX_QUERY_TERMS);
}

/**
 * BM25 순위. 점수 0 인 청크는 내지 않는다.
 *
 * 성능: 질의 항이 **부분 문자열로라도** 들어 있는 청크만 토큰화한다 — 토큰은 부분 문자열이므로 나머지 청크는 그 항을 토큰으로 가질 수
 * 없고(df 는 정확하다), 점수가 0 이다. 문서 길이 정규화는 글자 수로 한다(모든 청크를 토큰화하지 않으려고 — 같은 입력이면 같은 결과).
 * 실측은 구현 기록(16 MiB 입력).
 */
export function rankChunksInMemory(chunks: readonly TextChunk[], query: string, limit = 3): RankedChunk[] {
  const queryTerms = queryTermsOf(query);
  if (queryTerms.length === 0 || chunks.length === 0) return [];
  const n = chunks.length;
  const avgLength = chunks.reduce((sum, chunk) => sum + chunk.text.length, 0) / Math.max(1, n);
  const candidates: Array<{ index: number; tf: Map<string, number> }> = [];
  const df = new Map<string, number>();
  chunks.forEach((chunk, index) => {
    const lower = chunk.text.toLowerCase();
    if (!queryTerms.some((term) => lower.includes(term))) return;
    const tf = new Map<string, number>();
    for (const term of tokenize(chunk.text)) if (queryTerms.includes(term)) tf.set(term, (tf.get(term) ?? 0) + 1);
    if (tf.size === 0) return;
    for (const term of tf.keys()) df.set(term, (df.get(term) ?? 0) + 1);
    candidates.push({ index, tf });
  });
  const k1 = 1.2;
  const b = 0.75;
  const ranked: RankedChunk[] = [];
  for (const { index, tf } of candidates) {
    const length = chunks[index]!.text.length;
    let score = 0;
    for (const term of queryTerms) {
      const frequency = tf.get(term);
      if (!frequency) continue;
      const docFrequency = df.get(term) ?? 0;
      const idf = Math.log(1 + (n - docFrequency + 0.5) / (docFrequency + 0.5));
      score += idf * ((frequency * (k1 + 1)) / (frequency + k1 * (1 - b + (b * length) / Math.max(1, avgLength))));
    }
    if (score > 0) ranked.push({ ...chunks[index]!, score, ordinal: index });
  }
  ranked.sort((a, b2) => b2.score - a.score || a.ordinal - b2.ordinal);
  return ranked.slice(0, Math.max(0, limit));
}

/** 오류 코드 · 상수 모양 식별자(`EPIPE` · `TS2353` · `E0425` · `ENOENT`). */
const CODE_LIKE_WHOLE = /^(?:E[A-Z]{3,}|[A-Z]{2,}\d{2,}|E\d{4}|[A-Z][A-Z0-9_]{3,})$/;
/** 같은 모양을 글 속에서 찾는 정규식(낱말 경계). */
const CODE_LIKE_SCAN = /(?<![\p{L}\p{N}_])(?:E[A-Z]{3,}|[A-Z]{2,}\d{2,}|E\d{4}|[A-Z][A-Z0-9_]{3,})(?![\p{L}\p{N}_])/gu;

/**
 * 구별어(§5.10) — 원본에서 드물고 질의와 겹치는 식별자 · 오류 코드, 최대 12개. 질의와 겹치는 항을 먼저, 그 안에서는 드문 순(청크
 * 빈도 오름차순), 같으면 처음 나온 순.
 */
export function distinctiveTerms(chunks: readonly TextChunk[], query: string, max = MAX_DISTINCT_TERMS): string[] {
  const queryTermList = queryTermsOf(query);
  const queryTerms = new Set(queryTermList);
  const surface = new Map<string, { word: string; first: number; df: number; inQuery: boolean; codeLike: boolean }>();
  chunks.forEach((chunk, index) => {
    const seenHere = new Set<string>();
    // 대문자 · 질의 항이 없는 청크는 낱말을 훑지 않는다(성능 — 후보 거르기와 같은 규칙).
    const lower = chunk.text.toLowerCase();
    const mayHaveQuery = queryTermList.some((term) => lower.includes(term));
    const words = mayHaveQuery ? chunk.text.matchAll(WORD) : chunk.text.matchAll(CODE_LIKE_SCAN);
    for (const match of words) {
      const word = match[0];
      if (word.length < 3 || /^\d+$/.test(word)) continue;
      const key = word.toLowerCase();
      const codeLike = CODE_LIKE_WHOLE.test(word);
      const inQuery = queryTerms.has(key);
      if (!inQuery && !codeLike) continue;
      const entry = surface.get(key);
      if (!entry) surface.set(key, { word, first: index, df: 1, inQuery, codeLike });
      else if (!seenHere.has(key)) entry.df += 1;
      seenHere.add(key);
    }
  });
  return [...surface.values()]
    .sort((a, b) => Number(b.inQuery) - Number(a.inQuery) || a.df - b.df || a.first - b.first || (a.word < b.word ? -1 : a.word > b.word ? 1 : 0))
    .slice(0, max)
    .map((entry) => entry.word);
}

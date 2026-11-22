/**
 * 안전한 FTS5 MATCH 빌더 — Plan 170 §7.1 · §8.5(자원 상한). 순수 함수(IO 없음).
 *
 * 사용자 · 모델 문자열을 SQL 로도, FTS 문법으로도 해석하지 않는다:
 * - 질의를 항(term)으로 나누고 분류한 뒤, **모든 항을 큰따옴표 phrase 로 감싼다**(`"` → `""`). `AND/OR/NOT/NEAR` · `*` · `:` · `^` · 괄호는
 *   phrase 안의 글자일 뿐이다. 우리가 붙이는 연산자는 항 사이의 `OR` 와 한글 2음절 prefix 의 `*` 뿐이다.
 * - 결과 MATCH 문자열은 호출자가 **바인딩 파라미터**로 넘긴다(SQL 문자열에 합성하지 않는다).
 * - LIKE 항(한글 1자 단독 질의)은 `%` · `_` · `\` 를 이스케이프한 패턴과 `ESCAPE '\'` 로 쓴다.
 *
 * 항 분해 · 분류는 이 모듈 안에 둔다 — Plan 169 의 메모리 BM25(`rankChunksInMemory`)와 공유하지 않는다(166 §15.6 H-3).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 계산이다. 상한 초과는 `QueryTooLargeError` 로 호출자에게 간다(호출자가 "질의를 해석하지 못함" 으로 답한다).
 */

/** 질의 하나의 상한(§8.5 — 초기 내부 상수). */
export const QUERY_MAX_BYTES = 2 * 1024;
export const QUERY_MAX_TERMS = 64;

export type TermKind = "path" | "symbol" | "error-code" | "hangul-3" | "hangul-2" | "hangul-1" | "word";

export interface QueryTerm {
  text: string;
  kind: TermKind;
}

export interface BuiltQuery {
  terms: QueryTerm[];
  /** unicode61 표에 줄 MATCH 식. 쓸 항이 없으면 없음. */
  unicodeMatch?: string;
  /** trigram 표에 줄 MATCH 식(3자 이상 항). */
  trigramMatch?: string;
  /** 한글 1자 단독 질의의 LIKE 패턴(`%…%`, `\` 이스케이프). */
  likePattern?: string;
  /** 정확 일치 가중치를 줄 항(경로 · 심볼 · 오류 서명). */
  exactTerms: string[];
}

export class QueryTooLargeError extends Error {
  readonly code = "QUERY_TOO_LARGE";
  constructor() {
    super("QUERY_TOO_LARGE");
  }
}

const HANGUL = /[가-힣]/u;
const HANGUL_ONLY = /^[가-힣]+$/u;
const STOPWORDS = new Set([
  "a", "an", "the", "and", "or", "not", "of", "to", "in", "on", "at", "is", "are", "was", "be", "it", "for", "by", "as", "with", "this", "that",
]);
const SPLIT = /[\s,;()[\]{}<>!?]+/u;

function utf8Bytes(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

function hangulCount(text: string): number {
  let count = 0;
  for (const char of text) if (HANGUL.test(char)) count += 1;
  return count;
}

/** 1. 항 나누기 — 공백 · 구두점 기준, 큰따옴표 안은 한 항. */
export function splitTerms(query: string): string[] {
  const out: string[] = [];
  const quoted = /"([^"]*)"/g;
  let last = 0;
  for (let match = quoted.exec(query); match; match = quoted.exec(query)) {
    out.push(...query.slice(last, match.index).split(SPLIT));
    out.push(match[1]!.trim());
    last = match.index + match[0].length;
  }
  out.push(...query.slice(last).split(SPLIT));
  return out.map((term) => term.trim()).filter((term) => term.length > 0);
}

/** `.확장자` 로 끝나면 파일명으로 보는 확장자 — `obj.method` 같은 심볼과 가르기 위해 목록으로 둔다. */
const FILE_EXTENSIONS = new Set([
  "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "json", "md", "py", "cs", "c", "h", "cc", "cpp", "hpp", "go", "rs", "java", "kt",
  "swift", "rb", "php", "sh", "ps1", "bat", "cmd", "yml", "yaml", "toml", "ini", "xml", "html", "htm", "css", "scss", "sql", "txt", "log",
  "csv", "tsv", "lock", "sln", "csproj", "props", "targets", "gradle", "vue", "svelte", "dart", "lua", "r", "m", "mm", "proto", "cfg", "env",
]);

/** 2. 분류(§7.1 표). */
export function classifyTerm(term: string): TermKind | undefined {
  const extension = /\.([A-Za-z0-9]{1,10})$/.exec(term)?.[1]?.toLowerCase();
  if (/[/\\]/.test(term) || (extension !== undefined && FILE_EXTENSIONS.has(extension) && /^[^\s]+\.[A-Za-z0-9]+$/.test(term) && term.length > extension.length + 1)) return "path";
  if (/^(TS\d{3,5}|E\d{4}|C\d{4}|CS\d{4}|LNK\d{4}|E[A-Z]{3,}|[A-Z]{2,}\d{2,}|[A-Z][A-Z0-9_]{3,})$/.test(term) && /[0-9]|^E[A-Z]{3,}$/.test(term)) return "error-code";
  if (HANGUL.test(term)) {
    if (!HANGUL_ONLY.test(term)) {
      // 한글과 다른 글자가 섞였다(예: "session.test.ts의") — 한글만 떼지 않고 전체를 3자 이상이면 trigram 으로.
      return hangulCount(term) >= 3 || term.length >= 3 ? "hangul-3" : "hangul-2";
    }
    const count = hangulCount(term);
    if (count >= 3) return "hangul-3";
    if (count === 2) return "hangul-2";
    return "hangul-1";
  }
  if (/^[A-Za-z_$][\w$]*([.:]{1,2}[A-Za-z_$][\w$]*)+$/.test(term) || /[a-z][A-Z]/.test(term) || /^[A-Za-z0-9]+(_[A-Za-z0-9]+)+$/.test(term)) return "symbol";
  if (term.length < 2) return undefined;
  if (STOPWORDS.has(term.toLowerCase())) return undefined;
  return "word";
}

/** 3. phrase — `"` 를 `""` 로 바꾸고 큰따옴표로 감싼다(FTS5 문법). */
export function phrase(text: string): string {
  return `"${text.replace(/"/g, "\"\"")}"`;
}

/** LIKE 패턴 — `%` · `_` · `\` 를 데이터로. 호출자는 `ESCAPE '\'` 를 붙인다. */
export function likeContains(text: string): string {
  return `%${text.replace(/[\\%_]/g, (ch) => `\\${ch}`)}%`;
}

/**
 * 질의 하나 → MATCH 식들. 상한(2 KiB · 64항)을 넘으면 `QueryTooLargeError`. 쓸 항이 없으면 MATCH 가 모두 없다.
 */
export function buildFtsQuery(query: string): BuiltQuery {
  if (typeof query !== "string") throw new QueryTooLargeError();
  if (utf8Bytes(query) > QUERY_MAX_BYTES) throw new QueryTooLargeError();
  const raw = splitTerms(query);
  if (raw.length > QUERY_MAX_TERMS) throw new QueryTooLargeError();
  const terms: QueryTerm[] = [];
  const seen = new Set<string>();
  for (const text of raw) {
    const kind = classifyTerm(text);
    if (!kind) continue;
    const key = `${kind}:${text}`;
    if (seen.has(key)) continue;
    seen.add(key);
    terms.push({ text, kind });
  }
  const unicode: string[] = [];
  const trigram: string[] = [];
  const exactTerms: string[] = [];
  let likePattern: string | undefined;
  const soleHangul1 = terms.length === 1 && terms[0]!.kind === "hangul-1";
  for (const term of terms) {
    switch (term.kind) {
      case "path":
        if ([...term.text].length >= 3) trigram.push(phrase(term.text));
        unicode.push(phrase(term.text));
        exactTerms.push(term.text);
        break;
      case "symbol":
        if ([...term.text].length >= 3) trigram.push(phrase(term.text));
        unicode.push(phrase(term.text));
        exactTerms.push(term.text);
        break;
      case "error-code":
        unicode.push(phrase(term.text));
        exactTerms.push(term.text);
        break;
      case "hangul-3":
        trigram.push(phrase(term.text));
        break;
      case "hangul-2":
        unicode.push(`${phrase(term.text)}*`);
        break;
      case "hangul-1":
        if (soleHangul1) likePattern = likeContains(term.text);
        break;
      case "word":
        unicode.push(phrase(term.text));
        if ([...term.text].length >= 3) trigram.push(phrase(term.text));
        break;
    }
  }
  return {
    terms,
    ...(unicode.length > 0 ? { unicodeMatch: unicode.join(" OR ") } : {}),
    ...(trigram.length > 0 ? { trigramMatch: trigram.join(" OR ") } : {}),
    ...(likePattern ? { likePattern } : {}),
    exactTerms,
  };
}

/**
 * 결과 0건일 때 한 번 하는 재작성(§7.3): 한글 항은 앞 2음절 prefix, 영문 항은 끝 `s` · `es` · `ed` · `ing` 를 떼고 prefix.
 * 바뀐 것이 없으면 `undefined`.
 */
export function rewriteForRecall(built: BuiltQuery): BuiltQuery | undefined {
  const unicode: string[] = [];
  let changed = false;
  for (const term of built.terms) {
    if (term.kind === "hangul-3") {
      const head = [...term.text].filter((char) => HANGUL.test(char)).slice(0, 2).join("");
      if (head.length === 2) {
        unicode.push(`${phrase(head)}*`);
        changed = true;
      }
      continue;
    }
    if (term.kind === "word" && /^[A-Za-z]+$/.test(term.text)) {
      const stem = term.text.replace(/(ing|ed|es|s)$/i, "");
      if (stem.length >= 3) {
        unicode.push(`${phrase(stem)}*`);
        changed = true;
        continue;
      }
    }
    if (term.kind === "hangul-2") unicode.push(`${phrase(term.text)}*`);
    else if (term.kind !== "hangul-1") unicode.push(phrase(term.text));
  }
  if (!changed || unicode.length === 0) return undefined;
  return { terms: built.terms, unicodeMatch: unicode.join(" OR "), exactTerms: built.exactTerms };
}

/** 스니펫 · 정확 일치 판정이 쓰는 소문자 항(phrase 원문). */
export function plainTerms(built: BuiltQuery): string[] {
  return built.terms.map((term) => term.text.toLowerCase()).filter((text) => text.length > 0);
}

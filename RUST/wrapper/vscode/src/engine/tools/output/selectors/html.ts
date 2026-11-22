/**
 * HTML 선택기 — Plan 169 §5.6 `html`: `<title>`, 헤딩, 표 수, 추출 텍스트 앞부분.
 *
 * 원시 HTML 에 정규식을 쓰지 않는다(리뷰 H-1 — 닫히지 않은 태그에서 lazy `[\s\S]*?` · 역참조가 이차 시간이었다: 200 KB 6.2초, 8 MB 수 시간).
 * - web_fetch: 도구가 parse5 로 이미 뽑은 제목 · 텍스트 · 표 수(`selectExtractedHtmlEvidence`)를 증거로 쓴다.
 * - 그 밖(내용 냄새로 html 이 된 출력): 앞 256 KiB 만 보고, 태그 찾기는 `indexOf` 로 한다 — 닫는 태그가 없으면 그 뒤로는 찾지 않는다(선형).
 * - parse5 입력은 앞 `HTML_PARSE_MAX_CHARS` 까지(리뷰 M-7 — 7.6 MB 에 2.1초). 원본은 sink 가 전부 보관한다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { parse, type DefaultTreeAdapterTypes } from "parse5";
import { clipLine, type SelectorLimits } from "./common.js";

type P5Node = DefaultTreeAdapterTypes.Node;

const SKIP_TAGS: ReadonlySet<string> = new Set(["script", "style", "noscript", "template", "svg", "head"]);
const BLOCK_TAGS: ReadonlySet<string> = new Set([
  "p", "div", "section", "article", "header", "footer", "main", "nav", "aside", "li", "ul", "ol", "table", "tr", "br", "hr",
  "h1", "h2", "h3", "h4", "h5", "h6", "pre", "blockquote", "dd", "dt", "figcaption", "form", "td", "th",
]);
/** 추출 텍스트 상한(글자) — 8 MB 본문에서도 메모리 · 시간이 선형이다. */
const MAX_EXTRACTED_CHARS = 4 * 1024 * 1024;
/** parse5 에 넣는 HTML 상한(글자, 리뷰 M-7). */
export const HTML_PARSE_MAX_CHARS = 1024 * 1024;
/** 증거 선택기가 보는 원시 HTML 상한(글자, 리뷰 H-1). */
export const HTML_SCAN_MAX_CHARS = 256 * 1024;

export interface ExtractedHtml {
  title: string;
  text: string;
  tables: number;
}

// ── 선형 태그 훑기 ──────────────────────────────────────────────────────────

/** `<tag` 다음이 이름의 끝(`>` · 공백 · `/`)인가. */
function isTagBoundary(lower: string, at: number): boolean {
  const ch = lower[at];
  return ch === undefined || ch === ">" || ch === "/" || ch === " " || ch === "\t" || ch === "\n" || ch === "\r";
}

/** 첫 `<tag …>…</tag>` 의 안쪽(원문). 없으면 `undefined`. 닫는 태그가 없으면 찾지 않는다. */
function firstTagContent(source: string, lower: string, tag: string): string | undefined {
  for (let open = lower.indexOf(`<${tag}`); open >= 0; open = lower.indexOf(`<${tag}`, open + 1)) {
    if (!isTagBoundary(lower, open + tag.length + 1)) continue;
    const gt = lower.indexOf(">", open);
    if (gt < 0) return undefined;
    const close = lower.indexOf(`</${tag}`, gt);
    if (close < 0) return undefined;
    return source.slice(gt + 1, close);
  }
  return undefined;
}

/** `<tag` 개수(이름 경계 확인). */
function countTags(lower: string, tag: string): number {
  let count = 0;
  for (let at = lower.indexOf(`<${tag}`); at >= 0; at = lower.indexOf(`<${tag}`, at + 1)) if (isTagBoundary(lower, at + tag.length + 1)) count += 1;
  return count;
}

/** 태그를 공백으로 — `<` 다음 `>` 를 `indexOf` 로(닫히지 않은 `<` 뒤는 버린다). 선형. */
function stripTagsLinear(html: string): string {
  const parts: string[] = [];
  let at = 0;
  while (at < html.length) {
    const lt = html.indexOf("<", at);
    if (lt < 0) {
      parts.push(html.slice(at));
      break;
    }
    parts.push(html.slice(at, lt), " ");
    const gt = html.indexOf(">", lt + 1);
    if (gt < 0) break;
    at = gt + 1;
  }
  return decodeEntities(parts.join("")).replace(/\s+/g, " ").trim();
}

/** `<script>`/`<style>` 블록을 빼고 이어 붙인다 — 닫는 태그가 없으면 그 뒤를 버린다. 선형. */
function withoutBlocks(source: string, lower: string): string {
  const parts: string[] = [];
  let at = 0;
  while (at < source.length) {
    const nextScript = lower.indexOf("<script", at);
    const nextStyle = lower.indexOf("<style", at);
    const candidates = [nextScript, nextStyle].filter((value) => value >= 0);
    if (candidates.length === 0) {
      parts.push(source.slice(at));
      break;
    }
    const open = Math.min(...candidates);
    const tag = open === nextScript ? "script" : "style";
    parts.push(source.slice(at, open), " ");
    const close = lower.indexOf(`</${tag}`, open);
    if (close < 0) break;
    const gt = lower.indexOf(">", close);
    if (gt < 0) break;
    at = gt + 1;
  }
  return parts.join("");
}

function decodeEntities(text: string): string {
  return text.replace(/&nbsp;/g, " ").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, "\"").replace(/&#39;/g, "'").replace(/&amp;/g, "&");
}

// ── parse5 추출(web_fetch) ──────────────────────────────────────────────────

/**
 * HTML 문서 → 제목 · 본문 텍스트 · 표 수(Plan 169 §5.4 web_fetch — 게이트가 켜졌을 때만). parse5(이미 의존성)로 앞 `HTML_PARSE_MAX_CHARS`
 * 를 파싱하고 script · style 등은 버린다. 블록 요소 경계는 줄바꿈이다. 파서가 던지면 선형 태그 걷어내기로 물러선다.
 */
export function extractHtmlDocument(html: string): ExtractedHtml {
  const source = html.length > HTML_PARSE_MAX_CHARS ? html.slice(0, HTML_PARSE_MAX_CHARS) : html;
  let title = "";
  let tables = 0;
  const parts: string[] = [];
  let length = 0;
  const push = (text: string): void => {
    if (length >= MAX_EXTRACTED_CHARS) return;
    parts.push(text);
    length += text.length;
  };
  try {
    const document = parse(source, { scriptingEnabled: false });
    const visit = (node: P5Node, depth: number): void => {
      if (depth > 200 || length >= MAX_EXTRACTED_CHARS) return;
      const name = (node as { nodeName?: string }).nodeName ?? "";
      if (name === "#text") {
        const value = (node as { value?: string }).value ?? "";
        if (value.trim()) push(value.replace(/\s+/g, " "));
        return;
      }
      if (name === "title" && !title) {
        title = ((node as { childNodes?: P5Node[] }).childNodes ?? []).map((child) => (child as { value?: string }).value ?? "").join("").trim();
      }
      if (name === "table") tables += 1;
      if (SKIP_TAGS.has(name) && name !== "head") return;
      if (name === "head") {
        // <head> 는 본문이 아니지만 제목은 거기 있다 — 자식 중 title 의 글만 읽는다(본문 텍스트에는 넣지 않는다).
        for (const child of (node as { childNodes?: P5Node[] }).childNodes ?? []) {
          if ((child as { nodeName?: string }).nodeName !== "title" || title) continue;
          title = ((child as { childNodes?: P5Node[] }).childNodes ?? []).map((grand) => (grand as { value?: string }).value ?? "").join("").trim();
        }
        return;
      }
      const block = BLOCK_TAGS.has(name);
      if (block) push("\n");
      for (const child of (node as { childNodes?: P5Node[] }).childNodes ?? []) visit(child, depth + 1);
      if (block) push("\n");
    };
    visit(document as unknown as P5Node, 0);
  } catch {
    const lower = source.toLowerCase();
    return {
      title: stripTagsLinear(firstTagContent(source, lower, "title") ?? ""),
      text: stripTagsLinear(withoutBlocks(source, lower)).slice(0, MAX_EXTRACTED_CHARS),
      tables: countTags(lower, "table"),
    };
  }
  const text = parts.join("").replace(/[ \t]+\n/g, "\n").replace(/\n[ \t]+/g, "\n").replace(/\n{3,}/g, "\n\n").trim();
  return { title: decodeEntities(title), text, tables };
}

// ── 증거 ────────────────────────────────────────────────────────────────────

/** web_fetch 의 parse5 추출 결과 → 증거(리뷰 H-1 — 원시 HTML 을 다시 훑지 않는다). */
export function selectExtractedHtmlEvidence(extracted: { title?: string; text?: string; tables?: number }, limits: SelectorLimits): string[] {
  const out: string[] = [];
  if (extracted.title) out.push(`title: ${clipLine(extracted.title)}`);
  if (typeof extracted.tables === "number" && extracted.tables > 0) out.push(`tables: ${extracted.tables}`);
  const text = (extracted.text ?? "").replace(/\s+/g, " ").trim();
  if (text) out.push(`text: ${clipLine(text)}`);
  return out.slice(0, limits.maxLines);
}

/** 내용 냄새로 html 이 된 출력 — 앞 256 KiB, `indexOf` 훑기(선형). */
export function selectHtmlEvidence(text: string, limits: SelectorLimits): string[] {
  const source = text.length > HTML_SCAN_MAX_CHARS ? text.slice(0, HTML_SCAN_MAX_CHARS) : text;
  const lower = source.toLowerCase();
  const out: string[] = [];
  const title = firstTagContent(source, lower, "title");
  if (title) out.push(`title: ${clipLine(stripTagsLinear(title))}`);
  const headingBudget = Math.max(1, limits.maxLines - 2);
  const unclosed = new Set<string>();
  for (let open = lower.indexOf("<h"); open >= 0 && out.length < headingBudget; open = lower.indexOf("<h", open + 2)) {
    const level = lower[open + 2];
    if (level !== "1" && level !== "2" && level !== "3") continue;
    if (!isTagBoundary(lower, open + 3) || unclosed.has(level)) continue;
    const gt = lower.indexOf(">", open);
    if (gt < 0) break;
    const close = lower.indexOf(`</h${level}`, gt);
    // 이 단계의 닫는 태그가 더 없다 — 뒤의 같은 단계 머리도 찾지 않는다(이차 시간 방지).
    if (close < 0) {
      unclosed.add(level);
      continue;
    }
    const heading = stripTagsLinear(source.slice(gt + 1, close));
    if (heading) out.push(`h${level}: ${clipLine(heading)}`);
    open = close;
  }
  const tables = countTags(lower, "table");
  if (tables > 0) out.push(`tables: ${tables}`);
  const bodyOpen = lower.indexOf("<body");
  const bodyGt = bodyOpen >= 0 ? lower.indexOf(">", bodyOpen) : -1;
  const bodyClose = lower.lastIndexOf("</body");
  const body = bodyGt >= 0 ? source.slice(bodyGt + 1, bodyClose > bodyGt ? bodyClose : source.length) : source;
  const plain = stripTagsLinear(withoutBlocks(body, body.toLowerCase()));
  if (plain) out.push(`text: ${clipLine(plain)}`);
  return out.slice(0, limits.maxLines);
}

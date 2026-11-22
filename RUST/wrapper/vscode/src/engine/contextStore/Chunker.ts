/**
 * 청커 — Plan 170 §5 · §5.1. 순수 함수(IO 없음, 던지지 않음).
 *
 * 공통 순서(§5): 구조 경계 → 고정 크기 대체 → 인접 겹침 → 줄 · 바이트 범위 → 해시. 색인(FTS 행 쓰기)은 호출자(`ContextIndexer`)가 한다.
 *
 * 좌표 규칙(§5.1 G-10):
 * - 줄은 1부터, 끝 포함. 줄 끝은 LF 이고 CRLF 의 CR 은 그 줄 끝에 붙는다. 단독 CR 은 줄을 끊지 않는다 — Plan 169 의 발췌(`gate.hits`)
 *   · `countLines` · read_file 과 같은 규칙이라 모델이 hit 의 줄 범위로 그대로 복원할 수 있다. 원본의 줄 끝 문자는 바꾸지 않는다.
 * - 바이트는 0부터, 끝 제외 — 입력 글(= 저장본)의 UTF-8 바이트 좌표다. `body` 는 언제나 그 바이트 구간을 디코딩한 글과 같다(html 은
 *   예외 — 아래). 그래서 `sha256(body)` 가 그 구간의 해시다.
 * - 청크 경계는 줄 경계다. **한 줄이 상한을 넘으면** 코드포인트 경계에서 잘라 `continuation=true`(같은 줄 범위 · 다른 바이트 범위) — 이
 *   규칙의 명시 예외다. 압축된 JSON 의 원소 경계도 이 예외로 다룬다.
 * - 청크 하나의 본문은 6 KiB(UTF-8) 이하다. 겹침을 넣은 뒤에도 다시 잰다.
 *
 * html: 저장본은 원시 HTML 이다(Plan 169 §15.6). 좌표는 원시 HTML 의 줄 · 바이트이고 `body` 는 그 구간에서 태그를 걷어낸 글이다 — 원시
 * HTML 줄을 추출본 줄로 오인시키지 않게 `contentType:'html'` 로 남긴다.
 *
 * 파서 자원 상한: JSON 구조 훑기 · CSV 레코드 나누기는 입력 상한(`STRUCTURE_SCAN_MAX_CHARS`)을 넘으면 안전한 텍스트 청크로 강등하고
 * `parseIncomplete` 를 단다. 분할한 JSON · 펜스 조각을 독립된 유효 문서라고 표시하지 않는다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 계산이다.
 */
import { createHash } from "node:crypto";

export type ChunkContentType = "code" | "markdown" | "log" | "json" | "csv" | "html" | "text" | "message";

/** 청크 본문 바이트 상한(§5 — 한국어 2,000자 남짓). */
export const CHUNK_MAX_BYTES = 6 * 1024;
/** markdown 의 작은 절을 묶는 목표 하한(§5 표). */
const MARKDOWN_TARGET_MIN_BYTES = 1_200;
const CODE_WINDOW_LINES = 80;
const CODE_OVERLAP_LINES = 10;
const LOG_WINDOW_LINES = 120;
const LOG_OVERLAP_LINES = 10;
const CSV_ROWS_PER_CHUNK = 200;
/** 구조 훑기(JSON · CSV)의 입력 상한 — 넘으면 텍스트 청크로 강등(`parseIncomplete`). */
export const STRUCTURE_SCAN_MAX_CHARS = 16 * 1024 * 1024;
const HEADING_MAX_CHARS = 200;

export interface ChunkInput {
  text: string;
  contentType: ChunkContentType;
  language?: string;
  /** 모든 청크 heading 앞에 붙는 글(상대 경로 · `role · 시각` 등). */
  headingPrefix?: string;
  /** 글의 첫 줄 번호(파일의 읽은 구간이면 그 시작 줄). 기본 1. */
  firstLine?: number;
  /** 글의 첫 바이트 위치(큰 원천을 조각으로 나눠 청킹할 때 그 조각의 시작). 기본 0. */
  firstByte?: number;
  /** Plan 169 분류(test · compile · stack …) — log 청킹의 경계 선택. */
  classification?: string;
}

export interface ChunkRecord {
  heading: string;
  body: string;
  contentType: ChunkContentType;
  language?: string;
  lineStart: number;
  lineEnd: number;
  byteStart: number;
  byteEnd: number;
  ordinal: number;
  continuation: boolean;
  sha256: string;
  parseIncomplete?: true;
  /** 게이트가 증거로 고른 줄을 담았다(색인기가 단다, §4 `evidence`). */
  evidence?: true;
}

interface LineInfo {
  /** 글 안의 시작 · 끝(줄 끝 문자 제외) · 다음 줄 시작(줄 끝 포함) 글자 위치. */
  start: number;
  end: number;
  next: number;
  byteStart: number;
  byteNext: number;
}

/** UTF-8 바이트 수 — 코드포인트 단위(외톨이 대리쌍은 3바이트, `Buffer` 와 같다). */
export function utf8Length(text: string, from = 0, to = text.length): number {
  let bytes = 0;
  for (let i = from; i < to; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff && i + 1 < to) {
      const low = text.charCodeAt(i + 1);
      if (low >= 0xdc00 && low <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else bytes += 3;
    } else bytes += 3;
  }
  return bytes;
}

/**
 * 줄 표 — 줄 끝은 LF 하나(CRLF 의 CR 은 줄 끝 문자로 그 줄에 붙는다). 단독 CR 은 줄을 끊지 않는다 — 저장본 · read_file · Plan 169 의
 * `countLines` · `chunkLines`(리뷰 M-8 수정 뒤)와 같은 규칙이라 hit 의 줄 번호로 그대로 복원할 수 있다. 마지막 줄 끝이 없으면 그 줄은
 * `next === text.length`. 빈 글은 빈 표.
 */
export function lineTable(text: string): LineInfo[] {
  const lines: LineInfo[] = [];
  let start = 0;
  let byte = 0;
  const n = text.length;
  let i = 0;
  while (i < n) {
    const code = text.charCodeAt(i);
    if (code === 10) {
      const end = i > start && text.charCodeAt(i - 1) === 13 ? i - 1 : i;
      const next = i + 1;
      const bytes = utf8Length(text, start, next);
      lines.push({ start, end, next, byteStart: byte, byteNext: byte + bytes });
      byte += bytes;
      start = next;
      i = next;
      continue;
    }
    i += 1;
  }
  if (start < n) {
    const bytes = utf8Length(text, start, n);
    lines.push({ start, end: n, next: n, byteStart: byte, byteNext: byte + bytes });
  }
  return lines;
}

function sha256(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

function lineText(text: string, line: LineInfo): string {
  return text.slice(line.start, line.end);
}

/** 한 덩어리(줄 범위 [a, b]) — 경계 단계의 단위. */
interface Segment {
  a: number;
  b: number;
  heading: string;
  /** 이 덩어리는 쪼개지 말아야 할 단위(펜스)인가 — 상한을 넘으면 줄 단위로 나누고 continuation. */
  atomic?: boolean;
}

/** 코드포인트 경계에서 `maxBytes` 이하가 되는 글자 수. */
function charsWithinBytes(text: string, from: number, to: number, maxBytes: number): number {
  let bytes = 0;
  let i = from;
  while (i < to) {
    const code = text.charCodeAt(i);
    let size: number;
    let width = 1;
    if (code < 0x80) size = 1;
    else if (code < 0x800) size = 2;
    else if (code >= 0xd800 && code <= 0xdbff && i + 1 < to && (text.charCodeAt(i + 1) & 0xfc00) === 0xdc00) {
      size = 4;
      width = 2;
    } else size = 3;
    if (bytes + size > maxBytes) break;
    bytes += size;
    i += width;
  }
  return i - from;
}

class ChunkBuilder {
  readonly out: ChunkRecord[] = [];
  constructor(
    private readonly text: string,
    private readonly lines: LineInfo[],
    private readonly input: ChunkInput,
    private readonly lineBase: number,
    private readonly byteBase: number = 0,
  ) {}

  private headingFor(heading: string): string {
    const joined = this.input.headingPrefix ? (heading ? `${this.input.headingPrefix} · ${heading}` : this.input.headingPrefix) : heading;
    return joined.length > HEADING_MAX_CHARS ? joined.slice(0, HEADING_MAX_CHARS) : joined;
  }

  /** 글자 구간 하나를 청크로(이미 상한 안). */
  pushRange(charStart: number, charEnd: number, heading: string, continuation: boolean, extra: { parseIncomplete?: boolean } = {}): void {
    if (charEnd <= charStart) return;
    const first = this.lineIndexAt(charStart);
    const last = this.lineIndexAt(Math.max(charStart, charEnd - 1));
    const firstLine = this.lines[first]!;
    const byteStart = this.byteBase + firstLine.byteStart + utf8Length(this.text, firstLine.start, charStart);
    const byteEnd = byteStart + utf8Length(this.text, charStart, charEnd);
    let body = this.text.slice(charStart, charEnd);
    if (this.input.contentType === "html") body = stripTags(body);
    this.out.push({
      heading: this.headingFor(heading),
      body,
      contentType: this.input.contentType,
      ...(this.input.language ? { language: this.input.language } : {}),
      lineStart: first + this.lineBase,
      lineEnd: last + this.lineBase,
      byteStart,
      byteEnd,
      ordinal: this.out.length,
      continuation,
      sha256: sha256(body),
      ...(extra.parseIncomplete ? { parseIncomplete: true as const } : {}),
    });
  }

  /** 줄 [a, b] 를 상한 안의 청크들로 — 줄 경계에서 나누고, 한 줄이 넘치면 코드포인트 경계에서(continuation). */
  pushLines(a: number, b: number, heading: string, firstContinuation = false, extra: { parseIncomplete?: boolean } = {}): void {
    let continuation = firstContinuation;
    let cursor = a;
    while (cursor <= b) {
      const line = this.lines[cursor]!;
      const lineBytes = line.byteNext - line.byteStart;
      if (lineBytes > CHUNK_MAX_BYTES) {
        // 한 줄이 상한을 넘는다 — 코드포인트 경계에서 조각내기(§5.1 명시 예외).
        let from = line.start;
        while (from < line.next) {
          const take = Math.max(1, charsWithinBytes(this.text, from, line.next, CHUNK_MAX_BYTES));
          this.pushRange(from, from + take, heading, continuation, extra);
          continuation = true;
          from += take;
        }
        cursor += 1;
        continue;
      }
      let end = cursor;
      let bytes = lineBytes;
      while (end + 1 <= b) {
        const nextLine = this.lines[end + 1]!;
        const add = nextLine.byteNext - nextLine.byteStart;
        if (bytes + add > CHUNK_MAX_BYTES) break;
        bytes += add;
        end += 1;
      }
      this.pushRange(line.start, this.lines[end]!.next, heading, continuation, extra);
      continuation = true;
      cursor = end + 1;
    }
  }

  private lineIndexAt(char: number): number {
    let lo = 0;
    let hi = this.lines.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.lines[mid]!.start <= char) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  }

  bytesOf(a: number, b: number): number {
    return this.lines[b]!.byteNext - this.lines[a]!.byteStart;
  }
}

function stripTags(html: string): string {
  return html
    .replace(/<script\b[\s\S]*?<\/script>/gi, " ")
    .replace(/<style\b[\s\S]*?<\/style>/gi, " ")
    .replace(/<[^>]*>/g, " ")
    .replace(/&nbsp;/g, " ")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, "\"")
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/[ \t]+/g, " ");
}

// ── 줄 창(고정 크기 대체 + 겹침) ─────────────────────────────────────────────

/** 덩어리 [a, b] 를 `window` 줄 창 · `overlap` 줄 겹침으로(바이트 상한은 `pushLines` 가 다시 본다). */
function pushWindows(builder: ChunkBuilder, a: number, b: number, heading: string, window: number, overlap: number): void {
  if (b - a + 1 <= window && builder.bytesOf(a, b) <= CHUNK_MAX_BYTES) {
    builder.pushLines(a, b, heading);
    return;
  }
  let start = a;
  let first = true;
  while (start <= b) {
    const end = Math.min(b, start + window - 1);
    builder.pushLines(start, end, heading, !first);
    first = false;
    if (end >= b) break;
    start = Math.max(start + 1, end + 1 - overlap);
  }
}

/** 경계가 정한 덩어리들을 `maxLines` · 바이트 상한 안에서 앞에서부터 묶는다 — 묶인 청크는 언제나 경계에서 시작한다. */
function packSegments(builder: ChunkBuilder, segments: Segment[], maxLines: number, overlap: number): void {
  let group: Segment | undefined;
  const flush = (): void => {
    if (!group) return;
    pushWindows(builder, group.a, group.b, group.heading, maxLines, overlap);
    group = undefined;
  };
  for (const segment of segments) {
    if (group && segment.b - group.a + 1 <= maxLines && builder.bytesOf(group.a, segment.b) <= CHUNK_MAX_BYTES) {
      group = { a: group.a, b: segment.b, heading: group.heading };
      continue;
    }
    flush();
    group = { ...segment };
  }
  flush();
}

/** 경계 줄 목록 → 덩어리(첫 줄부터 덮는다). */
function segmentsFromBoundaries(lineCount: number, boundaries: number[], headingAt: (line: number) => string): Segment[] {
  const starts = [...new Set([0, ...boundaries.filter((line) => line > 0 && line < lineCount)])].sort((x, y) => x - y);
  return starts.map((start, index) => ({ a: start, b: (starts[index + 1] ?? lineCount) - 1, heading: headingAt(start) }));
}

// ── 종류별 경계 ─────────────────────────────────────────────────────────────

const FENCE = /^\s{0,3}(`{3,}|~{3,})/;
const MD_HEADING = /^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/;

function chunkMarkdown(builder: ChunkBuilder, text: string, lines: LineInfo[]): void {
  // 1. 헤딩 경계(펜스 밖) + 펜스 범위.
  const boundaries: number[] = [];
  const headingPath: Array<{ level: number; title: string }> = [];
  const headingAtLine = new Map<number, string>();
  const fences: Array<{ a: number; b: number }> = [];
  let fenceOpen: { a: number; marker: string } | undefined;
  for (let i = 0; i < lines.length; i += 1) {
    const content = lineText(text, lines[i]!);
    const fence = FENCE.exec(content);
    if (fenceOpen) {
      if (fence && fence[1]![0] === fenceOpen.marker[0] && fence[1]!.length >= fenceOpen.marker.length && content.trim() === fence[1]) {
        fences.push({ a: fenceOpen.a, b: i });
        fenceOpen = undefined;
      }
      continue;
    }
    if (fence) {
      fenceOpen = { a: i, marker: fence[1]! };
      continue;
    }
    const heading = MD_HEADING.exec(content);
    if (heading) {
      const level = heading[1]!.length;
      while (headingPath.length > 0 && headingPath[headingPath.length - 1]!.level >= level) headingPath.pop();
      headingPath.push({ level, title: heading[2]! });
      boundaries.push(i);
      headingAtLine.set(i, headingPath.map((entry) => `${"#".repeat(entry.level)} ${entry.title}`).join(" > "));
    }
  }
  // 닫히지 않은 펜스는 끝까지 펜스다.
  if (fenceOpen) fences.push({ a: fenceOpen.a, b: lines.length - 1 });
  let lastHeading = "";
  const sections = segmentsFromBoundaries(lines.length, boundaries, (line) => {
    lastHeading = headingAtLine.get(line) ?? lastHeading;
    return lastHeading;
  });

  // 2. 작은 절은 목표 하한까지 묶고, 큰 절은 펜스를 단위로 나눈다.
  const fenceAt = new Map(fences.map((fence) => [fence.a, fence]));
  let pending: Segment | undefined;
  const flushPending = (): void => {
    if (!pending) return;
    emitSection(pending);
    pending = undefined;
  };
  const emitSection = (section: Segment): void => {
    if (builder.bytesOf(section.a, section.b) <= CHUNK_MAX_BYTES) {
      builder.pushLines(section.a, section.b, section.heading);
      return;
    }
    // 펜스 · 펜스 밖 줄 묶음을 단위로 묶는다(펜스는 한 청크 안에 시작 · 끝).
    const units: Segment[] = [];
    let cursor = section.a;
    while (cursor <= section.b) {
      const fence = fenceAt.get(cursor);
      if (fence && fence.b <= section.b) {
        units.push({ a: fence.a, b: fence.b, heading: section.heading, atomic: true });
        cursor = fence.b + 1;
        continue;
      }
      units.push({ a: cursor, b: cursor, heading: section.heading });
      cursor += 1;
    }
    let group: Segment | undefined;
    const flushGroup = (): void => {
      if (!group) return;
      builder.pushLines(group.a, group.b, group.heading);
      group = undefined;
    };
    for (const unit of units) {
      if (unit.atomic && builder.bytesOf(unit.a, unit.b) > CHUNK_MAX_BYTES) {
        // 너무 긴 펜스 — 줄 단위로 나누고 뒤 조각은 continuation.
        flushGroup();
        builder.pushLines(unit.a, unit.b, unit.heading);
        continue;
      }
      if (group && builder.bytesOf(group.a, unit.b) <= CHUNK_MAX_BYTES) {
        group = { a: group.a, b: unit.b, heading: group.heading };
        continue;
      }
      flushGroup();
      group = { a: unit.a, b: unit.b, heading: unit.heading };
    }
    flushGroup();
  };
  for (const section of sections) {
    if (pending && builder.bytesOf(pending.a, section.b) <= MARKDOWN_TARGET_MIN_BYTES) {
      pending = { a: pending.a, b: section.b, heading: pending.heading };
      continue;
    }
    flushPending();
    pending = { ...section };
  }
  flushPending();
}

const CODE_CONTROL = /^\s*(if|for|while|switch|catch|else|return|do|try|using|lock|foreach|elif|with)\b/;
const CODE_BOUNDARY: Record<string, RegExp[]> = {
  ts: [
    /^\s*(export\s+)?(default\s+)?(async\s+)?function\b/,
    /^\s*(export\s+)?(default\s+)?(abstract\s+)?class\b/,
    /^\s*(export\s+)?(const|let)\s+[\w$]+\s*(:\s*[^=]+)?=\s*(async\s*)?(\([^)]*\)|[\w$]+)\s*(:\s*[^=]+)?=>/,
    /^\s*(export\s+)?(interface|enum|type)\s+[\w$]+/,
    /^\s+(public\s+|private\s+|protected\s+|static\s+|readonly\s+|async\s+|override\s+|get\s+|set\s+)*[\w$]+\s*(<[^>]*>)?\([^;]*\)\s*(:\s*[^{;]+)?\{\s*$/,
  ],
  py: [/^\s*(async\s+)?def\s+\w+/, /^\s*class\s+\w+/],
  cs: [
    /^\s*((public|private|protected|internal|static|sealed|abstract|partial|readonly|unsafe|new)\s+)*(class|struct|interface|record|enum)\s+\w+/,
    /^\s*((public|private|protected|internal|static|virtual|override|async|abstract|sealed|extern|unsafe|new)\s+)+[\w<>[\],.?\s]+\s+\w+\s*(<[^>]*>)?\s*\([^;]*\)?\s*(where\b.*)?\{?\s*$/,
  ],
  cpp: [/^[A-Za-z_][\w:<>*&,\s]*\s[*&]*[A-Za-z_][\w:~]*\s*\([^;]*\)\s*(const\s*)?(noexcept\s*)?\{?\s*$/, /^\s*(class|struct|namespace)\s+\w+/],
  go: [/^func\s/, /^type\s+\w+\s+(struct|interface)\b/],
  rs: [/^\s*(pub(\([^)]*\))?\s+)?(async\s+)?(unsafe\s+)?fn\s+\w+/, /^\s*(pub\s+)?impl\b/, /^\s*(pub\s+)?(struct|enum|trait|mod)\s+\w+/],
};
CODE_BOUNDARY.js = CODE_BOUNDARY.ts!;
CODE_BOUNDARY.c = CODE_BOUNDARY.cpp!;

function chunkCode(builder: ChunkBuilder, text: string, lines: LineInfo[], language: string | undefined): void {
  const patterns = (language && CODE_BOUNDARY[language]) || [];
  const boundaries: number[] = [];
  if (patterns.length > 0) {
    for (let i = 0; i < lines.length; i += 1) {
      const content = lineText(text, lines[i]!);
      if (content.length > 400 || CODE_CONTROL.test(content)) continue;
      if (patterns.some((pattern) => pattern.test(content))) boundaries.push(i);
    }
  }
  if (boundaries.length === 0) {
    pushWindows(builder, 0, lines.length - 1, "", CODE_WINDOW_LINES, CODE_OVERLAP_LINES);
    return;
  }
  const segments = segmentsFromBoundaries(lines.length, boundaries, (line) => lineText(text, lines[line]!).trim().slice(0, 120));
  packSegments(builder, segments, CODE_WINDOW_LINES, CODE_OVERLAP_LINES);
}

const FAILURE_GROUP_START = [
  /^\s*(FAIL|PASS)\s+\S/, // jest 파일 머리
  /^\s*●\s/, // jest 실패 하나
  /^not ok\s+\d+/, // TAP
  /^\s*✖\s/, // node:test spec 실패
  /^--- FAIL:/, // go
  /^=+ (FAILURES|ERRORS) =+$/, // pytest
  /^_{3,} .* _{3,}$/, // pytest 실패 머리
  /^\S+\(\d+,\d+\): (error|warning)/, // tsc · MSVC
  /^\S+:\d+:\d+: (fatal )?(error|warning)/, // gcc · clang
  /^error(\[E\d{4}\])?:/, // rustc
  /^Traceback \(most recent call last\):/, // Python
];
const TIMESTAMP_START = /^\[?\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}/;

function chunkLog(builder: ChunkBuilder, text: string, lines: LineInfo[], classification: string | undefined): void {
  const failureMode = classification === "test" || classification === "compile" || classification === "stack";
  const boundaries: number[] = [];
  for (let i = 0; i < lines.length; i += 1) {
    const content = lineText(text, lines[i]!);
    if (failureMode) {
      if (FAILURE_GROUP_START.some((pattern) => pattern.test(content))) boundaries.push(i);
    } else if (content.trim() === "" ? i + 1 < lines.length : TIMESTAMP_START.test(content)) {
      boundaries.push(content.trim() === "" ? i + 1 : i);
    }
  }
  if (boundaries.length === 0) {
    pushWindows(builder, 0, lines.length - 1, "", LOG_WINDOW_LINES, LOG_OVERLAP_LINES);
    return;
  }
  const segments = segmentsFromBoundaries(lines.length, boundaries, (line) => (failureMode ? lineText(text, lines[line]!).trim().slice(0, 120) : ""));
  packSegments(builder, segments, LOG_WINDOW_LINES, LOG_OVERLAP_LINES);
}

/** 문단(빈 줄) 경계로 상한까지 묶는다 — message · text. */
function chunkParagraphs(builder: ChunkBuilder, text: string, lines: LineInfo[], heading: string): void {
  const boundaries: number[] = [];
  for (let i = 0; i + 1 < lines.length; i += 1) if (lineText(text, lines[i]!).trim() === "") boundaries.push(i + 1);
  const segments = segmentsFromBoundaries(lines.length, boundaries, () => heading);
  packSegments(builder, segments, LOG_WINDOW_LINES, LOG_OVERLAP_LINES);
}

// ── JSON ───────────────────────────────────────────────────────────────────

interface JsonUnit {
  start: number;
  end: number;
  pointer: string;
}

function escapePointer(key: string): string {
  return key.replace(/~/g, "~0").replace(/\//g, "~1");
}

/**
 * 컨테이너(`{`/`[` 위치) 한 단계의 원소(배열) · 키-값(객체) 범위를 훑는다. 문자열 · 이스케이프를 지나고, 깊이는 괄호 수로 센다.
 * 형식이 깨졌으면 `undefined`.
 */
function scanContainer(text: string, open: number): { units: Array<{ start: number; end: number; key?: string; valueStart: number }>; close: number } | undefined {
  const opener = text[open];
  const closer = opener === "{" ? "}" : "]";
  const units: Array<{ start: number; end: number; key?: string; valueStart: number }> = [];
  let i = open + 1;
  const skipWs = (): void => {
    while (i < text.length && /\s/.test(text[i]!)) i += 1;
  };
  const skipString = (): string | undefined => {
    const begin = i;
    i += 1;
    while (i < text.length) {
      const ch = text.charCodeAt(i);
      if (ch === 92) {
        i += 2;
        continue;
      }
      if (ch === 34) {
        i += 1;
        try {
          return JSON.parse(text.slice(begin, i)) as string;
        } catch {
          return "";
        }
      }
      i += 1;
    }
    return undefined;
  };
  const skipValue = (): boolean => {
    let depth = 0;
    while (i < text.length) {
      const ch = text[i]!;
      if (ch === "\"") {
        if (skipString() === undefined) return false;
        continue;
      }
      if (ch === "{" || ch === "[") depth += 1;
      else if (ch === "}" || ch === "]") {
        if (depth === 0) return true;
        depth -= 1;
        if (depth === 0) {
          i += 1;
          return true;
        }
      } else if (ch === "," && depth === 0) return true;
      i += 1;
    }
    return depth === 0;
  };
  skipWs();
  if (text[i] === closer) return { units, close: i };
  while (i < text.length) {
    skipWs();
    const start = i;
    let key: string | undefined;
    if (opener === "{") {
      if (text[i] !== "\"") return undefined;
      key = skipString();
      if (key === undefined) return undefined;
      skipWs();
      if (text[i] !== ":") return undefined;
      i += 1;
      skipWs();
    }
    const valueStart = i;
    if (!skipValue()) return undefined;
    units.push({ start, end: i, ...(key !== undefined ? { key } : {}), valueStart });
    skipWs();
    if (text[i] === ",") {
      i += 1;
      continue;
    }
    if (text[i] === closer) return { units, close: i };
    return undefined;
  }
  return undefined;
}

/** 최상위 배열은 원소, 객체는 키. 6 KiB 를 넘는 배열 값을 가진 키는 한 단계 더 내려가 원소로(`/items/13000`). */
function jsonUnits(text: string): JsonUnit[] | undefined {
  let open = 0;
  while (open < text.length && /\s/.test(text[open]!)) open += 1;
  if (text[open] !== "{" && text[open] !== "[") return undefined;
  const top = scanContainer(text, open);
  if (!top) return undefined;
  const out: JsonUnit[] = [];
  for (let index = 0; index < top.units.length; index += 1) {
    const unit = top.units[index]!;
    const pointer = unit.key !== undefined ? `/${escapePointer(unit.key)}` : `/${index}`;
    if (unit.key !== undefined && text[unit.valueStart] === "[" && utf8Length(text, unit.start, unit.end) > CHUNK_MAX_BYTES) {
      const inner = scanContainer(text, unit.valueStart);
      if (inner && inner.units.length > 0) {
        out.push({ start: unit.start, end: inner.units[0]!.start, pointer });
        inner.units.forEach((element, elementIndex) => out.push({ start: element.start, end: element.end, pointer: `${pointer}/${elementIndex}` }));
        continue;
      }
    }
    out.push({ start: unit.start, end: unit.end, pointer });
  }
  return out;
}

/** 경계 위치 뒤의 `,` · 공백을 넘기되 첫 줄바꿈 뒤에서 멈춘다 — 보기 좋게 쓴 JSON 이면 경계가 줄 경계에 떨어진다. */
function settleBoundary(text: string, at: number): number {
  let i = at;
  while (i < text.length) {
    const ch = text[i]!;
    if (ch === "\n") return i + 1;
    if (ch === "\r") return text[i + 1] === "\n" ? i + 2 : i + 1;
    if (ch === "," || ch === " " || ch === "\t") {
      i += 1;
      continue;
    }
    return i;
  }
  return i;
}

function chunkJson(builder: ChunkBuilder, text: string, lines: LineInfo[]): void {
  const units = text.length <= STRUCTURE_SCAN_MAX_CHARS ? jsonUnits(text) : undefined;
  if (!units || units.length === 0) {
    builder.pushLines(0, lines.length - 1, "", false, { parseIncomplete: units === undefined });
    return;
  }
  // 글 전체를 빈틈없이 나눈다: 청크 k = [앞 청크의 끝, 이 청크 마지막 원소의 끝 + 뒤 구분자).
  let chunkStart = 0;
  let groupFirst: JsonUnit | undefined;
  let groupLast: JsonUnit | undefined;
  const emit = (end: number, last: boolean): void => {
    const stop = last ? text.length : end;
    if (stop <= chunkStart) return;
    const heading = groupFirst ? (groupFirst === groupLast ? groupFirst.pointer : `${groupFirst.pointer} .. ${groupLast!.pointer}`) : "";
    if (utf8Length(text, chunkStart, stop) <= CHUNK_MAX_BYTES) {
      builder.pushRange(chunkStart, stop, heading, false);
    } else {
      // 원소 하나가 상한을 넘는다 — 코드포인트 경계에서(분할 조각은 독립 문서가 아니다: continuation).
      let from = chunkStart;
      let continuation = false;
      while (from < stop) {
        const take = Math.max(1, charsWithinBytes(text, from, stop, CHUNK_MAX_BYTES));
        builder.pushRange(from, from + take, heading, continuation);
        continuation = true;
        from += take;
      }
    }
    chunkStart = stop;
  };
  for (const unit of units) {
    const candidateEnd = settleBoundary(text, unit.end);
    if (groupFirst && utf8Length(text, chunkStart, candidateEnd) > CHUNK_MAX_BYTES) {
      emit(settleBoundary(text, groupLast!.end), false);
      groupFirst = undefined;
    }
    if (!groupFirst) groupFirst = unit;
    groupLast = unit;
  }
  emit(text.length, true);
}

// ── CSV ────────────────────────────────────────────────────────────────────

/** 레코드 끝(줄 끝 포함 다음 위치) 목록 — 인용 안의 줄바꿈 · 쉼표는 레코드를 끊지 않는다. */
function csvRecordEnds(text: string): number[] | undefined {
  if (text.length > STRUCTURE_SCAN_MAX_CHARS) return undefined;
  const ends: number[] = [];
  let quoted = false;
  let i = 0;
  while (i < text.length) {
    const ch = text.charCodeAt(i);
    if (ch === 34) {
      quoted = !quoted;
      i += 1;
      continue;
    }
    if (!quoted && (ch === 10 || ch === 13)) {
      let next = i + 1;
      if (ch === 13 && text.charCodeAt(next) === 10) next += 1;
      ends.push(next);
      i = next;
      continue;
    }
    i += 1;
  }
  if (quoted) return undefined;
  if (ends.length === 0 || ends[ends.length - 1]! < text.length) ends.push(text.length);
  return ends;
}

function chunkCsv(builder: ChunkBuilder, text: string, lines: LineInfo[]): void {
  const ends = csvRecordEnds(text);
  if (!ends || ends.length === 0) {
    builder.pushLines(0, lines.length - 1, "", false, { parseIncomplete: true });
    return;
  }
  const header = text.slice(0, ends[0]).replace(/\r?\n$|\r$/, "");
  const heading = header.slice(0, HEADING_MAX_CHARS);
  let start = 0;
  let rows = 0;
  let index = 0;
  while (index < ends.length) {
    rows += 1;
    const end = ends[index]!;
    const next = ends[index + 1];
    const overRows = rows >= CSV_ROWS_PER_CHUNK;
    const overBytes = next !== undefined && utf8Length(text, start, next) > CHUNK_MAX_BYTES;
    if (overRows || overBytes || next === undefined) {
      if (utf8Length(text, start, end) <= CHUNK_MAX_BYTES) builder.pushRange(start, end, heading, false);
      else {
        let from = start;
        let continuation = false;
        while (from < end) {
          const take = Math.max(1, charsWithinBytes(text, from, end, CHUNK_MAX_BYTES));
          builder.pushRange(from, from + take, heading, continuation);
          continuation = true;
          from += take;
        }
      }
      start = end;
      rows = 0;
    }
    index += 1;
  }
}

// ── 진입점 ─────────────────────────────────────────────────────────────────

/** 글 → 청크(§5). 빈 글은 청크 0. */
export function chunkText(input: ChunkInput): ChunkRecord[] {
  const text = input.text;
  if (!text) return [];
  const lines = lineTable(text);
  if (lines.length === 0) return [];
  const builder = new ChunkBuilder(text, lines, input, Math.max(1, Math.floor(input.firstLine ?? 1)), Math.max(0, Math.floor(input.firstByte ?? 0)));
  switch (input.contentType) {
    case "markdown":
      chunkMarkdown(builder, text, lines);
      break;
    case "code":
      chunkCode(builder, text, lines, input.language);
      break;
    case "log":
      chunkLog(builder, text, lines, input.classification);
      break;
    case "json":
      chunkJson(builder, text, lines);
      break;
    case "csv":
      chunkCsv(builder, text, lines);
      break;
    case "message":
      chunkParagraphs(builder, text, lines, "");
      break;
    case "html":
    case "text":
    default:
      chunkLog(builder, text, lines, undefined);
      break;
  }
  return builder.out;
}

const CODE_EXTENSIONS: Record<string, string> = {
  ts: "ts", tsx: "ts", mts: "ts", cts: "ts", js: "js", jsx: "js", mjs: "js", cjs: "js",
  py: "py", cs: "cs", c: "c", h: "c", cc: "cpp", cpp: "cpp", cxx: "cpp", hpp: "cpp", hh: "cpp", go: "go", rs: "rs",
  java: "cs", kt: "cs", swift: "cs", rb: "py", php: "ts", sh: "text", ps1: "text",
};

/** 파일 경로(상대) → 내용 종류 · 언어. */
export function contentTypeForPath(relativePath: string): { contentType: ChunkContentType; language?: string } {
  const lower = relativePath.toLowerCase();
  const ext = lower.includes(".") ? lower.slice(lower.lastIndexOf(".") + 1) : "";
  if (ext === "md" || ext === "markdown" || ext === "mdx") return { contentType: "markdown" };
  if (ext === "json" || ext === "jsonc") return { contentType: "json" };
  if (ext === "csv" || ext === "tsv") return { contentType: "csv" };
  if (ext === "log") return { contentType: "log" };
  if (ext === "html" || ext === "htm") return { contentType: "html" };
  const language = CODE_EXTENSIONS[ext];
  if (language && language !== "text") return { contentType: "code", language };
  return { contentType: "text" };
}

/** Plan 169 분류 · 원천 종류 → 내용 종류. */
export function contentTypeForClassification(classification: string, sourceKind: string, locator: string): ChunkContentType {
  if (sourceKind === "web") return "html";
  if (sourceKind === "file") return contentTypeForPath(locator).contentType;
  switch (classification) {
    case "test":
    case "compile":
    case "stack":
      return "log";
    case "json":
      return "json";
    case "csv":
      return "csv";
    case "markdown":
      return "markdown";
    case "html":
      return "html";
    default:
      return "log";
  }
}

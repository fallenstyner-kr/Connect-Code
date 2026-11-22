/**
 * 도구 출력 종류 판정 — Plan 169 §5.5.
 *
 * 순수 모듈이다. 게이트 본체와 분리해 둔 이유: 게이트가 꺼져 있고 저널(Plan 171)이 켜져 있으면 저널의 `test_run` 분류가 게이트 플래그와
 * 무관하게 이것을 직접 부른다(Plan 166 §7 규칙 13).
 *
 * 판정 순서(첫 일치): ① 도구명 → ② bash 명령 lane(`test_build` 이면 test · compile 을 먼저) → ③ 내용 냄새(앞 64 KiB, 줄 단위 정규식).
 * 분류가 틀려도 증거는 원본 발췌만 쓰므로 엉뚱한 요약이 생기지 않는다 — 판정하지 못하면 `plain` 이다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 문자열 판정이다.
 */

import { REGEX_LINE_MAX_CHARS } from "./selectors/common.js";

export type OutputClassification =
  | "test" | "compile" | "stack" | "json" | "csv" | "markdown" | "html" | "plain"
  | "mcp-text" | "file" | "match-list";

/** 내용 냄새를 보는 앞부분의 크기(§5.5-3). */
export const CLASSIFY_SNIFF_CHARS = 64 * 1024;

const TEST_PATTERNS: readonly RegExp[] = [
  /^\s*(PASS|FAIL)\s/m,                       // jest
  /Test Files .* (passed|failed)/,            // vitest
  /^=+ .*(passed|failed).* =+$/m,             // pytest
  /^# (pass|fail) \d+/m,                      // node:test (TAP)
  /^--- FAIL:/m,                              // go
  /^(?:ok|FAIL)\s+\S+\s+(?:[\d.]+s|\(cached\))/m, // go package lines(`ok  pkg  0.01s` — `ok  step:` 같은 빌드 줄이 아니다, 리뷰 M-5)
  /test result: (ok|FAILED)/,                 // cargo
  /Failed!\s+-\s+Failed:/,                    // dotnet
  /^ℹ (tests|pass|fail) \d+/m,                // node:test (spec reporter) 요약
  /^[✔✖] .+ \(\d+(?:\.\d+)?ms\)$/m,           // node:test (spec reporter) 한 줄 결과
];

const COMPILE_PATTERNS: readonly RegExp[] = [
  /^[^\s(][^(\n]*\(\d+,\d+\): error TS\d+/m,  // tsc
  /^\S[^:\n]*:\d+:\d+: (error|warning):/m,    // gcc / clang
  /error C\d{4}:/,                            // MSVC
  /fatal error C\d{4}/,                       // MSVC
  /error\[E\d{4}\]/,                          // rustc
  /error CS\d{4}/,                            // dotnet
  /^CMake Error/m,
];

const STACK_PATTERNS: readonly RegExp[] = [
  /^\s+at [^()\n]*\([^()\n]*:\d+:\d+\)/m,     // Node(괄호 안 · 밖이 겹치지 않게 — 긴 줄 역추적, 리뷰 H-2)
  /^Traceback \(most recent call last\):/m,   // Python
  /^\s+at [\w.$]+\(.+\.java:\d+\)/m,          // Java
  /^\s+at .+ in .+:line \d+/m,                // .NET
];

export interface ClassifyInput {
  toolName: string;
  text: string;
  /** bash 명령의 lane(`classifyBashCommand`). */
  bashLane?: string;
}

export function looksLikeHtml(text: string): boolean {
  return /<!doctype html/i.test(text) || /<html[\s>]/i.test(text);
}

function matchesAny(patterns: readonly RegExp[], text: string): boolean {
  return patterns.some((pattern) => pattern.test(text));
}

function looksLikeJson(text: string): boolean {
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return false;
  // 64 KiB 이하만 파싱해 본다 — 크면 첫 문자로 추정한다(§5.5).
  if (text.length > CLASSIFY_SNIFF_CHARS) return true;
  try {
    JSON.parse(text);
    return true;
  } catch {
    return false;
  }
}

function looksLikeCsv(sample: string): boolean {
  const lines = sample.split(/\r?\n/).filter((line) => line.length > 0).slice(0, 5);
  if (lines.length < 2) return false;
  for (const delimiter of [",", "\t"]) {
    const counts = lines.map((line) => line.split(delimiter).length - 1);
    if (counts[0]! >= 2 && counts.every((count) => count === counts[0])) return true;
  }
  return false;
}

function looksLikeMarkdown(sample: string): boolean {
  if (/^#{1,6} /m.test(sample)) return true;
  return (sample.match(/^```/gm) ?? []).length >= 2;
}

/**
 * 냄새를 맡는 표본 — 앞 64 KiB 와 **뒤 64 KiB**. 테스트 · 빌드 러너는 요약을 끝에 쓴다(계획 §5.5 는 앞 64 KiB 만 적었으나, 실제
 * `npm test` 로그 420 KB 에서 요약이 뒤에만 있어 `unclassified-failure` 로 떨어졌다 — 구현 기록 참조).
 */
export function sniffSample(text: string): string {
  const sample = text.length <= CLASSIFY_SNIFF_CHARS * 2 ? text : `${text.slice(0, CLASSIFY_SNIFF_CHARS)}\n${text.slice(text.length - CLASSIFY_SNIFF_CHARS)}`;
  return clipLongLines(sample);
}

/** 냄새 정규식이 긴 한 줄에서 역추적하지 않게 줄마다 앞 `REGEX_LINE_MAX_CHARS` 자만(리뷰 H-2). 짧은 줄뿐이면 그대로. */
function clipLongLines(text: string): string {
  for (let start = 0; start < text.length; ) {
    const end = text.indexOf("\n", start);
    const stop = end < 0 ? text.length : end;
    if (stop - start > REGEX_LINE_MAX_CHARS) {
      return text.split("\n").map((line) => (line.length > REGEX_LINE_MAX_CHARS ? line.slice(0, REGEX_LINE_MAX_CHARS) : line)).join("\n");
    }
    start = stop + 1;
  }
  return text;
}

/** 내용만으로 판정(③). */
export function classifyText(text: string): OutputClassification {
  const sample = sniffSample(text);
  if (matchesAny(TEST_PATTERNS, sample)) return "test";
  if (matchesAny(COMPILE_PATTERNS, sample)) return "compile";
  if (matchesAny(STACK_PATTERNS, sample)) return "stack";
  if (looksLikeJson(text)) return "json";
  if (looksLikeCsv(sample)) return "csv";
  if (looksLikeMarkdown(sample)) return "markdown";
  if (looksLikeHtml(sample)) return "html";
  return "plain";
}

/** 출력 종류(§5.5). */
export function classifyOutput(input: ClassifyInput): OutputClassification {
  const name = input.toolName;
  if (name === "web_fetch") return looksLikeHtml(input.text.slice(0, CLASSIFY_SNIFF_CHARS)) ? "html" : "plain";
  if (name.startsWith("mcp_")) return "mcp-text";
  if (name === "read_file") return "file";
  if (name === "grep") return "match-list";
  if (input.bashLane === "test_build") {
    const sample = sniffSample(input.text);
    if (matchesAny(TEST_PATTERNS, sample)) return "test";
    if (matchesAny(COMPILE_PATTERNS, sample)) return "compile";
  }
  return classifyText(input.text);
}

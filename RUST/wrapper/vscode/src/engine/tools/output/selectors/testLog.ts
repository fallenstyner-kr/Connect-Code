/**
 * 테스트 로그 선택기 — Plan 169 §5.6 `test`: 실패 테스트 이름 · 파일 · 줄(최대 20), 총 통과/실패/건너뜀(`parseStructuredTestSummary`
 * 재사용 · 확장), 첫 실패의 assertion 메시지 5줄. 모두 원문 줄의 발췌다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { parseStructuredTestSummary } from "../../../runtime/CompletionVerifier.js";
import { clipLine, headTailWithOmission, PROBLEM_LINE, splitLines, uniqueLimited, type SelectorLimits } from "./common.js";

const MAX_FAILED_TESTS = 20;
/** 통과한 테스트 파일 줄(jest · vitest) — 실패의 assertion 줄이 아니다(169 재검토 Low-2). */
const PASS_LINE = /^\s*PASS\s+\S/;

/** 실패 테스트를 알리는 줄(러너별). */
const FAILURE_LINE: readonly RegExp[] = [
  /^\s*FAIL\s+\S/,                     // jest · vitest 파일 줄
  /^\s*● .+/,                          // jest 실패 머리
  /^\s*(?:×|✗|✕)\s+.+/,                // vitest · mocha
  /^\s*✖ .+\(\d/,                      // node:test spec reporter (✖ name (12ms))
  /^not ok \d+ - .+/,                  // node:test TAP
  /^FAILED \S+/,                       // pytest short summary
  /^_{3,} .+ _{3,}$/,                  // pytest 실패 머리
  /^--- FAIL: \S+/,                    // go
  /^test \S+ \.\.\. FAILED/,           // cargo
  /^\s*Failed \S+ \[/,                 // dotnet
];

/** 요약 줄(러너별). */
const SUMMARY_LINE: readonly RegExp[] = [
  /^\s*Tests?:\s+.*\d/,                // jest
  /^\s*Test Files\s+.*\d/,             // vitest
  /^\s*Tests\s+\d.*(passed|failed)/,   // vitest
  /^=+ .*(passed|failed|error).* =+$/, // pytest
  /^# (tests|pass|fail|skipped|todo) \d+/, // node:test TAP
  /^ℹ (tests|pass|fail|skipped|todo) \d+/, // node:test spec
  /test result: (ok|FAILED)/,          // cargo
  /^(?:ok|FAIL)\s+\S+\s+(?:[\d.]+s|\(cached\))/, // go(리뷰 M-5 — `ok  step:` 같은 빌드 줄 제외)
  /Failed!\s+-\s+Failed:|Passed!\s+-\s+Failed:/, // dotnet
];

/**
 * 위치(파일:줄) — 확장자 + 줄 표기에서 시작해 경로 글자를 **뒤로** 모은다. 예전 정규식(`[\w./\\@-]+\.(ext)…`)은 확장자가 없는 긴 줄에서
 * 시작 위치마다 끝까지 훑어 이차 시간이었다(리뷰 H-2: 256 KB 한 줄 114.7초). 이 방식은 선형이다.
 */
const LOCATION_TAIL = /\.(?:tsx|ts|jsx|js|mjs|cjs|py|go|rs|cs|java|kt|cpp|cc|c|hpp|h|rb|php)(?::(\d+)(?::\d+)?|\((\d+),\d+\)|", line (\d+))/g;
const PATH_CHAR = /[\w./\\@-]/;

function findLocation(line: string): string | undefined {
  LOCATION_TAIL.lastIndex = 0;
  for (let match = LOCATION_TAIL.exec(line); match; match = LOCATION_TAIL.exec(line)) {
    let start = match.index;
    while (start > 0 && PATH_CHAR.test(line[start - 1]!)) start -= 1;
    if (start >= 2 && line[start - 1] === ":" && /[A-Za-z]/.test(line[start - 2]!) && (start < 3 || !PATH_CHAR.test(line[start - 3]!))) start -= 2;
    const extension = /^\.[a-z]+/.exec(match[0])![0];
    const file = line.slice(start, match.index) + extension;
    if (file.length > extension.length) return `${file}:${match[1] ?? match[2] ?? match[3]}`;
  }
  return undefined;
}

const ASSERTION = /AssertionError|assert|expect(ed)?\b|Error:|Received|toBe|toEqual|!==|===/;

function locationNear(lines: readonly string[], index: number): string | undefined {
  for (let i = index; i < Math.min(lines.length, index + 15); i += 1) {
    const location = findLocation(lines[i]!);
    if (location) return location;
  }
  return undefined;
}

/** 실패 줄에서 테스트 식별자를 뽑는 규칙(러너별) — `FAILURE_LINE` 과 같은 순서. 못 뽑으면 줄 자체(앞뒤 공백 제거). */
const FAILURE_ID: readonly RegExp[] = [
  /^\s*FAIL\s+(\S.*?)\s*(?:\(\d.*)?$/,
  /^\s*● (.+?)\s*$/,
  /^\s*(?:×|✗|✕)\s+(.+?)\s*(?:\d+\s*ms)?$/,
  /^\s*✖ (.+?)\s*\(\d/,
  /^not ok \d+ - (.+?)\s*$/,
  /^FAILED (\S+)/,
  /^_{3,} (.+?) _{3,}$/,
  /^--- FAIL: (\S+)/,
  /^test (\S+) \.\.\. FAILED/,
  /^\s*Failed (\S+) \[/,
];

/**
 * 실패한 테스트의 식별자들(Plan 171 §4.7 의 `test:<러너>:<식별자>` 서명 재료) — 원문 줄에서 뽑고, 같은 식별자는 한 번만. 최대 `max` 개.
 * 증거 선택과 같은 실패 줄 규칙(`FAILURE_LINE`)을 쓴다.
 */
export function failedTestIdentifiers(text: string, max = MAX_FAILED_TESTS): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const line of splitLines(text)) {
    if (out.length >= max) break;
    const index = FAILURE_LINE.findIndex((pattern) => pattern.test(line));
    if (index < 0) continue;
    const id = (FAILURE_ID[index]?.exec(line)?.[1] ?? line).trim().slice(0, 300);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    out.push(id);
  }
  return out;
}

/**
 * `exitCode` 가 0 이 아닌데 실패 항목을 하나도 못 찾았으면(리뷰 M-5 — 실패한 빌드가 test 로 분류됐다) 문제 줄을 덧붙이고 통과 · 실패 수
 * 요약은 내지 않는다("0 failed, 1 passed" 같은 거짓 안심을 주지 않는다).
 */
export function selectTestEvidence(text: string, limits: SelectorLimits, command = "", exitCode?: number): string[] {
  const lines = splitLines(text);
  // 실패 줄의 위치를 먼저 모으고(같은 실패는 처음 것만 — node:test spec 의 끝 목록, 리뷰 보강), 상한을 넘으면 앞 절반 + 뒤 절반(169 재검토
  // Low-1 — plain 과 같은 규칙: 끝쪽 실패를 버리지 않는다). 파일:줄은 고른 줄만 찾는다.
  const failureIndices: number[] = [];
  const seenFailures = new Set<string>();
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (!FAILURE_LINE.some((pattern) => pattern.test(line))) continue;
    const failureKey = clipLine(line.trim());
    if (seenFailures.has(failureKey)) continue;
    seenFailures.add(failureKey);
    failureIndices.push(i);
  }
  const firstFailureIndex = failureIndices[0] ?? -1;
  const chosen = failureIndices.length > MAX_FAILED_TESTS
    ? [...failureIndices.slice(0, Math.ceil(MAX_FAILED_TESTS / 2)), ...failureIndices.slice(failureIndices.length - Math.floor(MAX_FAILED_TESTS / 2))]
    : failureIndices;
  const failures = chosen.map((i) => {
    const line = lines[i]!;
    const location = locationNear(lines, i);
    return location && !line.includes(location) ? `${clipLine(line.trim())} (${location})` : clipLine(line.trim());
  });
  const summaries = lines.filter((line) => SUMMARY_LINE.some((pattern) => pattern.test(line)));
  if (failures.length === 0 && exitCode !== undefined && exitCode !== 0) {
    const problems = lines.filter((line) => PROBLEM_LINE.test(line));
    const tail = summaries.slice(-6);
    return uniqueLimited([...headTailWithOmission(problems, Math.max(1, limits.maxLines - tail.length)), ...tail], limits.maxLines);
  }
  // 요약 파서에도 줄마다 상한을 건 글을 준다(긴 한 줄 역추적 방지).
  const parsed = parseStructuredTestSummary(lines.join("\n"), command);
  const counted = parsed.failed !== undefined || parsed.passed !== undefined
    ? [`Tests (${parsed.runner}): ${parsed.failed ?? "?"} failed, ${parsed.passed ?? "?"} passed`]
    : [];
  const assertion: string[] = [];
  if (firstFailureIndex >= 0) {
    // 169 재검토 Low-2: 그 실패의 줄만 — 발췌 경계(다음 조각은 원본의 먼 곳이다)와 PASS · 요약 줄에서 멈춘다.
    const boundaries = new Set(limits.segmentStarts ?? []);
    for (let i = firstFailureIndex + 1; i < Math.min(lines.length, firstFailureIndex + 40) && assertion.length < 5; i += 1) {
      if (boundaries.has(i)) break;
      const line = lines[i]!;
      if (PASS_LINE.test(line) || SUMMARY_LINE.some((pattern) => pattern.test(line))) break;
      if (assertion.length > 0 || ASSERTION.test(line)) {
        if (line.trim()) assertion.push(line.trim());
      }
    }
  }
  return uniqueLimited([...failures, ...assertion, ...summaries.slice(-6), ...counted], limits.maxLines);
}

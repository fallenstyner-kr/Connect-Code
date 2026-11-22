/**
 * 워크스페이스의 변경 규모를 git 에서 읽는다 — Plan 153 §4-D 의 입력.
 *
 * 등급 판정 자체는 `VerificationTier.ts` 의 순수 함수가 한다. 여기서는 그 함수가 먹을
 * 숫자만 모은다 — 갈라 둔 이유는 판정을 git 없이 전부 시험할 수 있게 하기 위해서다.
 *
 * ## 실패하면 "모른다" 를 돌려준다
 *
 * git 이 없거나, 저장소가 아니거나, 명령이 느려서 시간 안에 못 끝내면 **0 이 아니라
 * `NaN`** 을 돌려준다. 0 은 "변경이 없다"(→ 가장 가벼운 검증)이고 `NaN` 은 "모른다"(→
 * 가장 무거운 검증)다. 측정 실패가 곧 검증 축소가 되면 가장 조용하고 가장 나쁘다.
 */

import { execFile } from "node:child_process";
import type { ChangeMetadata, TestCoverage } from "./VerificationTier.js";
import { classifyChangedPaths } from "./VerificationTier.js";

const GIT_TIMEOUT_MS = 10_000;

interface NumstatResult {
  files: number;
  lines: number;
  paths: string[];
}

function runGit(args: string[], cwd: string): Promise<string | undefined> {
  return new Promise((resolve) => {
    execFile("git", args, { cwd, timeout: GIT_TIMEOUT_MS, maxBuffer: 4 * 1024 * 1024 }, (error, stdout) => {
      resolve(error ? undefined : stdout);
    });
  });
}

/** `git diff --numstat` 한 덩어리를 센다. 바이너리(`-`)는 줄 수를 모르므로 줄에는 더하지 않는다. */
function parseNumstat(stdout: string): NumstatResult {
  let files = 0;
  let lines = 0;
  const paths: string[] = [];
  for (const raw of stdout.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    const parts = line.split("\t");
    if (parts.length < 3) continue;
    files += 1;
    paths.push(parts[2]);
    const added = Number.parseInt(parts[0], 10);
    const removed = Number.parseInt(parts[1], 10);
    if (Number.isFinite(added)) lines += added;
    if (Number.isFinite(removed)) lines += removed;
  }
  return { files, lines, paths };
}

/** 변경된 경로 중 시험 파일이 있는지로 커버리지를 **추정**한다. 판정이 아니라 추정이다. */
function estimateCoverage(paths: readonly string[]): TestCoverage {
  if (paths.length === 0) return "unknown";
  const isTest = (p: string) => /(^|\/)(test|tests|__tests__|spec)\//i.test(p) || /\.(test|spec)\.[jt]sx?$/i.test(p);
  const testFiles = paths.filter(isTest).length;
  if (testFiles === 0) return "none";
  return testFiles === paths.length ? "full" : "partial";
}

/**
 * 커밋되지 않은 변경(추적 중인 파일 기준)의 규모를 읽는다.
 *
 * `HEAD` 와 비교한다 — 스테이지 여부와 무관하게 "이 작업이 워크스페이스를 얼마나 바꿨는가"
 * 가 검증 등급이 물어야 할 것이기 때문이다.
 */
export async function collectChangeMetadata(workspaceRoot: string): Promise<ChangeMetadata> {
  const unknown: ChangeMetadata = {
    filesChanged: Number.NaN,
    linesChanged: Number.NaN,
    hasArchitecturalChanges: false,
    hasSecurityImplications: false,
    testCoverage: "unknown",
  };

  const stdout = await runGit(["diff", "--numstat", "HEAD"], workspaceRoot);
  if (stdout === undefined) return unknown;

  const { files, lines, paths } = parseNumstat(stdout);
  const classified = classifyChangedPaths(paths);
  return {
    filesChanged: files,
    linesChanged: lines,
    hasArchitecturalChanges: classified.hasArchitecturalChanges,
    hasSecurityImplications: classified.hasSecurityImplications,
    // 변경이 아예 없으면 커버리지를 물을 것도 없다 — 그때만 "full" 로 본다.
    testCoverage: files === 0 ? "full" : estimateCoverage(paths),
  };
}

export { parseNumstat as parseNumstatForTest, estimateCoverage as estimateCoverageForTest };

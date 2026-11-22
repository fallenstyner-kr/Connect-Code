/**
 * React hooks 린트 게이트 — 새 위반만 막는다 (감사 PR-3).
 *
 * `verify-production-imports.mjs`(오펀 baseline)와 `verify-doc-citations.mjs`
 * (낡은 인용 baseline)가 쓰는 것과 같은 형태다. 도입 시점의 위반을
 * `lint-baseline.json`에 기록하고, 그보다 늘어나면 실패한다.
 *
 * ## 왜 baseline인가
 *
 * 규칙을 켜자 23건이 나왔다. 전부 감사 P1-1과 같은 클래스(의존성 배열에서 빠진
 * 값 → 콜백이 이전 렌더의 값을 봄)이고 8개 파일에 흩어져 있다. 의존성 배열을
 * 바꾸면 effect의 실행 시점이 바뀌므로, 한꺼번에 고치는 것은 결함 수정이 아니라
 * 8개 파일에 걸친 리팩터링이다. 그 둘을 한 커밋에 섞지 않는다(AGENTS.md §2).
 *
 * ## 판정
 *
 * 파일+규칙 단위로 센다. 줄 번호는 세지 않는다 — 위아래 코드를 고치면 줄이
 * 밀리고, 그때마다 baseline을 갱신하게 만들면 baseline이 의미를 잃는다.
 *
 * 줄어드는 것은 언제나 통과다. 다 고쳤으면 `--update`로 baseline을 비우고,
 * 그때 `eslint.config.mjs`의 심각도를 `error`로 올린다.
 *
 * ## 로그 계약 (AGENTS.md §8.3.6)
 *
 * 계측 없음. stdout으로만 보고하는 빌드 스크립트다.
 */

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const baselinePath = path.join(here, "lint-baseline.json");
const update = process.argv.includes("--update");

function runEslint() {
  // ESLint exits non-zero when it reports problems; that is expected here
  // because the rules are warnings and this script — not the exit code — is
  // what decides pass or fail.
  try {
    // The JS entry point directly, not `npx`. `shell: true` would concatenate
    // instead of escaping the arguments (Node DEP0190), and Node 24 refuses to
    // spawn a `.cmd` without a shell at all (EINVAL). Calling the file with
    // this same interpreter sidesteps both and skips npx's resolution cost.
    // Mirrors how `package.json` invokes tsc (`node node_modules/typescript/bin/tsc`).
    return execFileSync(process.execPath, [path.join(repoRoot, "node_modules/eslint/bin/eslint.js"), ".", "--format", "json"], {
      cwd: repoRoot,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    });
  } catch (error) {
    const stdout = error?.stdout;
    if (typeof stdout === "string" && stdout.trim().startsWith("[")) return stdout;
    throw error;
  }
}

/** `{ "<repo-relative file>::<ruleId>": count }` — line numbers deliberately absent. */
function tally(results) {
  const counts = {};
  for (const result of results) {
    const file = path.relative(repoRoot, result.filePath).replace(/\\/g, "/");
    for (const message of result.messages) {
      if (!message.ruleId) continue;
      const key = `${file}::${message.ruleId}`;
      counts[key] = (counts[key] ?? 0) + 1;
    }
  }
  return counts;
}

const results = JSON.parse(runEslint());
const current = tally(results);
const total = Object.values(current).reduce((sum, n) => sum + n, 0);

if (update) {
  const sorted = Object.fromEntries(Object.entries(current).sort(([a], [b]) => a.localeCompare(b)));
  writeFileSync(baselinePath, `${JSON.stringify(sorted, null, 2)}\n`, "utf8");
  process.stdout.write(`lint baseline updated: ${total} violation(s) across ${Object.keys(sorted).length} file/rule pair(s)\n`);
  process.exit(0);
}

let baseline = {};
try {
  baseline = JSON.parse(readFileSync(baselinePath, "utf8"));
} catch {
  process.stderr.write(`lint: baseline missing at ${baselinePath} — run \`npm run lint:baseline\`\n`);
  process.exit(1);
}

const grown = [];
for (const [key, count] of Object.entries(current)) {
  const allowed = baseline[key] ?? 0;
  if (count > allowed) grown.push(`${key}  ${allowed} → ${count}`);
}

if (grown.length > 0) {
  process.stderr.write("lint: new react-hooks violations\n");
  for (const line of grown) process.stderr.write(`  ${line}\n`);
  process.stderr.write(
    "\n이 규칙이 잡는 것은 감사 P1-1과 같은 클래스다 — 의존성 배열에서 빠진 값 때문에\n" +
    "콜백이 이전 렌더의 값을 본다. 고치거나, 그 자리에 사유를 적은 eslint-disable을 둔다.\n",
  );
  process.exit(1);
}

const baselineTotal = Object.values(baseline).reduce((sum, n) => sum + n, 0);
if (total < baselineTotal) {
  process.stdout.write(`ok - react-hooks violations ${total} (baseline ${baselineTotal}) — 줄었다. \`npm run lint:baseline\`으로 고정할 것\n`);
} else {
  process.stdout.write(`ok - no new react-hooks violations (baseline ${baselineTotal})\n`);
}

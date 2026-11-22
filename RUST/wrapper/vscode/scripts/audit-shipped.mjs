#!/usr/bin/env node
/**
 * 배포되는 의존성의 보안 감사 게이트 (2026-09-25, 개선 점검 P1).
 *
 * ## 왜 `npm audit --omit=dev` 를 그대로 쓰지 않는가
 *
 * 그것이 종전 게이트였고, 매번 0건이었다. 전체 감사는 critical 1 · high 31 이었다.
 *
 * 데스크톱은 렌더러·main 이 쓰는 라이브러리를 Vite 로 **번들**한다. 설치본에는
 * `node_modules` 가 없으니 그 라이브러리들을 devDependencies 에 두었고, 그래서
 * `--omit=dev` 가 **배포되는 코드를 감사에서 뺐다.** 빌드된 렌더러 청크를 열어 보면
 * `fabric`·`tiptap`·`ProseMirror`·`linkify` 가 그대로 들어 있었다.
 *
 * 번들되는 9개를 `dependencies` 로 옮겨(react·zod 가 이미 그렇게 있다) 분류를 실제와
 * 맞췄다. 이 스크립트는 그 위에서 **예외를 정직하게** 다룬다.
 *
 * ## 판정
 *
 * `npm audit --omit=dev --omit=optional` 의 high·critical 권고 하나하나가
 *
 *   - `audit-waivers.json` 에 **같은 권고 ID** 로 적혀 있고,
 *   - 그 예외가 만료되지 않았고,
 *   - 그 예외의 `guard` 패턴이 코드에 나타나지 않으면
 *
 * 통과한다. 하나라도 어긋나면 실패한다. **예외가 더 이상 아무것에도 맞지 않아도
 * 실패한다** — 고쳐진 뒤 남은 예외는 다음 결함을 가리는 구멍이 된다.
 *
 * 패키지 이름이 아니라 권고 ID 로 거는 이유: 같은 패키지에 새 권고가 나오면 그것은
 * 새 판단이 필요한 새 사실이다. 이름으로 걸면 그것까지 조용히 통과한다.
 *
 * ## `--omit=optional` 의 근거
 *
 * 선택 의존성은 설치가 실패해도 앱이 돌아야 하는 것이고, 설치본은 `node_modules` 를
 * 싣지 않는다(forge 허용 목록, 항목 181). 그래서 선택 의존성이 배포되는 길은 번들뿐인데,
 * 실측한 경로(`fabric` → `canvas` → `@mapbox/node-pre-gyp` → `tar`)는 설치돼 있지도
 * 않고 어느 번들에도 없었다. 다만 **보이지 않게 두지는 않는다** — 선택 의존성으로만
 * 닿는 high·critical 은 개수를 따로 알린다.
 *
 * ## 로그 계약 (AGENTS.md §8.3.6)
 *
 * 계측 없음. stdout 으로만 보고하는 빌드 스크립트다.
 */

import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const GATE_SEVERITIES = new Set(["high", "critical"]);

/** 권고 URL 에서 GHSA ID 를 뽑는다. 없으면 npm 의 숫자 ID 를 쓴다. */
function advisoryId(via) {
  const match = /GHSA-[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4}/i.exec(String(via.url ?? ""));
  return match ? match[0] : `npm-${via.source}`;
}

/** 감사 보고서에서 게이트 수준의 권고를 (ID, 패키지) 단위로 모은다. */
export function collectAdvisories(report) {
  const found = new Map();
  for (const [name, entry] of Object.entries(report?.vulnerabilities ?? {})) {
    for (const via of entry.via ?? []) {
      // 문자열 via 는 "이 패키지를 거쳐 온다" 는 사슬이다. 권고 자체가 아니다.
      if (typeof via !== "object" || !GATE_SEVERITIES.has(via.severity)) continue;
      const id = advisoryId(via);
      found.set(`${id}\u0000${name}`, { id, package: name, severity: via.severity, title: via.title ?? "" });
    }
  }
  return [...found.values()];
}

/**
 * 순수 판정. 입출력이 없으므로 시험이 그대로 부른다.
 *
 * @param report     `npm audit --json` 보고서
 * @param waiverFile `audit-waivers.json` 의 내용
 * @param options.today     `YYYY-MM-DD`
 * @param options.guardHits 예외 ID → guard 패턴이 나타난 파일 목록
 */
export function evaluateAudit(report, waiverFile, { today, guardHits = {} }) {
  const waivers = waiverFile?.waivers ?? [];
  const advisories = collectAdvisories(report);
  const failures = [];
  const waived = [];

  for (const advisory of advisories) {
    const waiver = waivers.find((w) => w.id === advisory.id);
    const label = `${advisory.severity} ${advisory.package} ${advisory.id} — ${advisory.title}`;
    if (!waiver) {
      failures.push(`예외 없음: ${label}`);
      continue;
    }
    if (!/^\d{4}-\d{2}-\d{2}$/.test(String(waiver.until ?? "")) || waiver.until < today) {
      failures.push(`예외 만료(${waiver.until ?? "날짜 없음"}): ${label} — 이유를 다시 읽고 날짜를 고치거나, 수정판으로 올린다`);
      continue;
    }
    const hits = guardHits[waiver.id] ?? [];
    if (hits.length > 0) {
      failures.push(`예외 조건이 무너짐: ${label} — guard 패턴이 ${hits.slice(0, 3).join(", ")}${hits.length > 3 ? ` 외 ${hits.length - 3}` : ""} 에 나타났다`);
      continue;
    }
    waived.push(`${label} (~${waiver.until})`);
  }

  const present = new Set(advisories.map((a) => a.id));
  for (const waiver of waivers) {
    if (!present.has(waiver.id)) {
      failures.push(`쓰이지 않는 예외: ${waiver.id} (${waiver.package}) — 고쳐졌으면 audit-waivers.json 에서 지운다`);
    }
  }

  return { advisories, failures, waived };
}

function runAudit(extraArgs) {
  const args = ["audit", "--omit=dev", ...extraArgs, "--json"];
  // `npm run` 아래에서는 npm 의 실제 진입점을 안다. Windows 에서 `npm` 은 `.cmd` 라
  // execFile 이 직접 띄우지 못한다(실측: ENOENT / EINVAL) — 그래서 진입점을 쓰고,
  // 직접 실행됐을 때만 셸을 거친다.
  const npmCli = process.env.npm_execpath;
  const options = { cwd: repoRoot, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 };
  let stdout;
  try {
    stdout = npmCli && npmCli.endsWith(".js")
      ? execFileSync(process.execPath, [npmCli, ...args], options)
      // 셸을 거칠 때는 한 문자열로 넘긴다. 인자 배열 + `shell: true` 는 Node 가 경고한다
      // (DEP0190 — 인자를 이스케이프하지 않고 이어 붙이므로). 여기 인자는 전부 이 파일의
      // 상수라 사용자 입력이 섞일 자리가 없다.
      : execFileSync(`npm ${args.join(" ")}`, { ...options, shell: true });
  } catch (error) {
    // npm audit 는 취약점이 있으면 0 이 아닌 값으로 끝난다. 보고서는 stdout 에 있다.
    stdout = error.stdout;
    if (!stdout) throw error;
  }
  return JSON.parse(stdout);
}

function sourceFiles(dir, out = []) {
  let entries;
  try { entries = readdirSync(dir); } catch { return out; }
  for (const name of entries) {
    if (name === "node_modules" || name === "out" || name === "dist" || name === "test" || name.startsWith(".")) continue;
    const full = path.join(dir, name);
    let stat;
    try { stat = statSync(full); } catch { continue; }
    if (stat.isDirectory()) sourceFiles(full, out);
    else if (/\.(ts|tsx|js|mjs|cjs)$/.test(name) && !/\.test\./.test(name)) out.push(full);
  }
  return out;
}

function findGuardHits(waiverFile) {
  const hits = {};
  for (const waiver of waiverFile?.waivers ?? []) {
    if (!waiver.guard?.pattern) continue;
    const pattern = new RegExp(waiver.guard.pattern);
    const matched = [];
    for (const root of waiver.guard.paths ?? []) {
      for (const file of sourceFiles(path.join(repoRoot, root))) {
        if (pattern.test(readFileSync(file, "utf8"))) matched.push(path.relative(repoRoot, file).replaceAll("\\", "/"));
      }
    }
    hits[waiver.id] = matched;
  }
  return hits;
}

function main() {
  const waiverFile = JSON.parse(readFileSync(path.join(here, "audit-waivers.json"), "utf8"));
  const today = new Date().toISOString().slice(0, 10);

  const shipped = runAudit(["--omit=optional"]);
  const { advisories, failures, waived } = evaluateAudit(shipped, waiverFile, { today, guardHits: findGuardHits(waiverFile) });

  // 선택 의존성으로만 닿는 것 — 게이트는 막지 않지만 보이게 둔다.
  const withOptional = collectAdvisories(runAudit([]));
  const shippedKeys = new Set(advisories.map((a) => `${a.id}\u0000${a.package}`));
  const optionalOnly = withOptional.filter((a) => !shippedKeys.has(`${a.id}\u0000${a.package}`));

  for (const line of waived) console.log(`waived - ${line}`);
  if (optionalOnly.length > 0) {
    const packages = [...new Set(optionalOnly.map((a) => a.package))].join(", ");
    console.log(`note - 선택 의존성으로만 닿는 high/critical ${optionalOnly.length}건 (${packages}) — 설치본에 실리지 않아 게이트에서 제외`);
  }
  if (failures.length > 0) {
    for (const line of failures) console.error(`FAIL - ${line}`);
    console.error(`\n배포되는 의존성 감사 실패: ${failures.length}건`);
    process.exit(1);
  }
  console.log(`ok - 배포되는 의존성: 막는 high/critical 0건 (예외 ${waived.length}건)`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();

#!/usr/bin/env node
/**
 * build-vsix.mjs — Connect Code VSIX 자동 빌드 스크립트
 *
 * 사용법:
 *   node scripts/build-vsix.mjs              # 현재 버전으로 빌드
 *   node scripts/build-vsix.mjs --bump patch  # patch 버전 올리고 빌드
 *   node scripts/build-vsix.mjs --bump minor  # minor 버전 올리고 빌드
 *   node scripts/build-vsix.mjs --bump major  # major 버전 올리고 빌드
 *   node scripts/build-vsix.mjs --skip-check  # typecheck 건너뜀
 *   node scripts/build-vsix.mjs --clean       # 이전 .vsix 파일 정리 후 빌드
 */

import { execSync, spawnSync } from "node:child_process";
import { promises as fs } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { deliverVsix, cleanDelivered, VSIX_DELIVERY_DIR } from "./vsix-delivery.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

// ─── 유틸리티 ────────────────────────────────────────────────────────────────

const RESET = "\x1b[0m";
const BOLD = "\x1b[1m";
const GREEN = "\x1b[32m";
const YELLOW = "\x1b[33m";
const RED = "\x1b[31m";
const CYAN = "\x1b[36m";
const DIM = "\x1b[2m";

function log(msg) {
  process.stdout.write(`${msg}\n`);
}
function info(msg) {
  log(`${CYAN}ℹ${RESET}  ${msg}`);
}
function ok(msg) {
  log(`${GREEN}✔${RESET}  ${msg}`);
}
function warn(msg) {
  log(`${YELLOW}⚠${RESET}  ${msg}`);
}
function fail(msg) {
  log(`${RED}✖${RESET}  ${msg}`);
}
function step(msg) {
  log(`\n${BOLD}${msg}${RESET}`);
}
function dim(msg) {
  log(`${DIM}${msg}${RESET}`);
}

function run(cmd, label, opts = {}) {
  const start = Date.now();
  dim(`  $ ${cmd}`);
  const result = spawnSync(cmd, { shell: true, cwd: ROOT, stdio: "inherit", ...opts });
  const elapsed = ((Date.now() - start) / 1000).toFixed(1);
  if (result.status !== 0) {
    fail(`${label} 실패 (${elapsed}s, exit ${result.status})`);
    process.exit(1);
  }
  ok(`${label} 완료 (${elapsed}s)`);
  return result;
}

function parseArgs(argv) {
  const args = argv.slice(2);
  const opts = { bump: null, skipCheck: false, clean: false };
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--bump" && args[i + 1]) {
      opts.bump = args[++i];
    } else if (args[i] === "--skip-check") {
      opts.skipCheck = true;
    } else if (args[i] === "--clean") {
      opts.clean = true;
    }
  }
  return opts;
}

function bumpVersion(current, kind) {
  const parts = current.split(".").map(Number);
  if (parts.length !== 3) throw new Error(`버전 형식 오류: ${current}`);
  if (kind === "major") { parts[0]++; parts[1] = 0; parts[2] = 0; }
  else if (kind === "minor") { parts[1]++; parts[2] = 0; }
  else if (kind === "patch") { parts[2]++; }
  else throw new Error(`알 수 없는 bump 종류: ${kind} (major/minor/patch)`);
  return parts.join(".");
}

// ─── 메인 ────────────────────────────────────────────────────────────────────

async function main() {
  const opts = parseArgs(process.argv);

  log(`\n${BOLD}╔══════════════════════════════════════╗`);
  log(`║    Connect Code VSIX 자동 빌드        ║`);
  log(`╚══════════════════════════════════════╝${RESET}\n`);

  // 1. package.json 읽기
  const pkgPath = path.join(ROOT, "package.json");
  const pkgRaw = await fs.readFile(pkgPath, "utf8");
  const pkg = JSON.parse(pkgRaw);
  let version = pkg.version;

  // 2. 버전 범프
  if (opts.bump) {
    const newVersion = bumpVersion(version, opts.bump);
    info(`버전 범프: ${version} → ${newVersion} (${opts.bump})`);
    pkg.version = newVersion;
    version = newVersion;
    await fs.writeFile(pkgPath, JSON.stringify(pkg, null, 2) + "\n", "utf8");
    ok(`package.json 업데이트: v${version}`);
  } else {
    info(`현재 버전: v${version}`);
  }

  const vsixName = `connect-code-${version}.vsix`;
  const vsixPath = path.join(ROOT, vsixName);

  // 3. 이전 vsix 정리 (--clean 옵션)
  if (opts.clean) {
    step("이전 VSIX 파일 정리");
    const files = await fs.readdir(ROOT);
    const oldVsix = files.filter((f) => f.endsWith(".vsix"));
    if (oldVsix.length === 0) {
      info("정리할 VSIX 파일 없음");
    } else {
      for (const f of oldVsix) {
        const fp = path.join(ROOT, f);
        await fs.unlink(fp);
        dim(`  삭제: ${f}`);
      }
      ok(`${oldVsix.length}개 VSIX 파일 삭제`);
    }
    // 전달 폴더도 함께 비운다 — Plan 150. 루트만 지우면 "정리했는데 옛 파일이 남아 있다" 가
    // 되고, 그 남은 것이 바로 이 폴더가 존재하는 이유였던 낡은 사본이다.
    // Plan 153(실측): 자기 산출물만 치운다 — 예전에는 VS2022 VSIX 까지 함께 사라졌다.
    const delivered = await cleanDelivered(ROOT, "connect-code-");
    for (const f of delivered) dim(`  삭제: ${VSIX_DELIVERY_DIR}/${f}`);
    if (delivered.length > 0) ok(`${VSIX_DELIVERY_DIR}/ 에서 ${delivered.length}개 삭제`);
  }

  // 4. 현재 타겟 vsix 이미 존재하면 삭제
  try {
    await fs.access(vsixPath);
    await fs.unlink(vsixPath);
    warn(`기존 ${vsixName} 삭제 후 재빌드`);
  } catch {
    // 없으면 그냥 진행
  }

  // 5. 타입 검사
  if (!opts.skipCheck) {
    step("타입 검사 (typecheck)");
    run("npm run typecheck", "타입 검사");
  } else {
    warn("타입 검사 건너뜀 (--skip-check)");
  }

  // 6. 컴파일
  step("컴파일 (tsc + copy-webview)");
  run("npm run compile", "컴파일");

  // 7. VSIX 패키징
  step("VSIX 패키징");
  // Phase D (D-5): 스위치가 있으면 Rust 도구가 조립, 없으면 vsce 폴백 (원본 동작 그대로).
  const packTool = process.env.CONNECT_CODE_RUST_VSIXPACK;
  run(packTool ? `"${packTool}" --stage . --out ${vsixName}` : "npm run package", "VSIX 패키징");

  // 8. 결과 확인
  step("결과 확인");
  let stat;
  try {
    stat = await fs.stat(vsixPath);
  } catch {
    fail(`빌드된 VSIX 파일을 찾을 수 없습니다: ${vsixName}`);
    process.exit(1);
  }

  const sizeMB = (stat.size / 1024 / 1024).toFixed(2);
  const sizeKB = (stat.size / 1024).toFixed(0);
  const sizeDisplay = stat.size > 1024 * 1024 ? `${sizeMB} MB` : `${sizeKB} KB`;

  /*
   * 산출물을 vsix/ 로 **옮긴다** — Plan 150. 사본을 두면 다시 빌드할 때 원본만 새것이 되고
   * 이 폴더는 옛 파일을 든다. 루트에 남기지 않아야 "어느 것이 최신인가" 가 생기지 않는다.
   *
   * Plan 152 에서 여기를 배선했다. 그 전까지 이 배선은 `build-vsix-win.mjs` 에만 있었고,
   * VS Code VSIX 를 만드는 길이 둘인데 한쪽만 배달하니 `npm run build` 로 빌드한 날 vsix/ 는
   * 조용히 낡았다 — Plan 150 이 없애려던 바로 그 상태다.
   */
  const deliveredPath = await deliverVsix(vsixPath, ROOT);
  const deliveredRelative = path.relative(ROOT, deliveredPath).replace(/\\/g, "/");

  log(`\n${GREEN}${BOLD}┌─────────────────────────────────────────┐`);
  log(`│  빌드 성공!                              │`);
  log(`│  파일: ${vsixName.padEnd(33)}│`);
  log(`│  크기: ${sizeDisplay.padEnd(33)}│`);
  log(`│  버전: v${version.padEnd(32)}│`);
  log(`└─────────────────────────────────────────┘${RESET}\n`);

  info(`산출물 위치: ${deliveredRelative}`);
  info("설치 방법:");
  dim(`  code --install-extension ${deliveredRelative}`);
  dim(`  또는 VS Code에서 Extensions → ⋯ → Install from VSIX...`);
}

main().catch((err) => {
  fail(`빌드 중 오류 발생: ${err.message}`);
  if (process.env.DEBUG) console.error(err);
  process.exit(1);
});

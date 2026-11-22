#!/usr/bin/env node
/**
 * build-vsix-win.mjs — CONNECT Code VSIX 빌드 스크립트 (Windows 전용)
 *
 * 왜 별도 스크립트인가:
 *   build-vsix.mjs는 `npm run typecheck/compile/package`를 호출하고, 이 npm 스크립트들은
 *   bare `tsc` / `vsce`를 PATH(node_modules/.bin)에서 찾는다. node_modules가 macOS/Linux에서
 *   설치되면 Windows용 `.cmd` 셰임(tsc.cmd, vsce.cmd)이 생성되지 않으므로 cmd.exe가
 *   `tsc`/`vsce`를 실행하지 못하고 "'tsc' is not recognized..."로 실패한다.
 *
 *   이 스크립트는 각 도구를 셰임 대신 Node 엔트리 파일로 직접 실행한다
 *   (node node_modules/typescript/bin/tsc, node node_modules/@vscode/vsce/vsce).
 *   shell 없이 인자 배열로 spawn하므로 cmd.exe의 따옴표/`&&` 파싱 문제도 발생하지 않는다.
 *   따라서 node_modules를 재설치하지 않고도 Windows에서 그대로 빌드된다.
 *
 * 사용법:
 *   node scripts/build-vsix-win.mjs                 # 현재 버전으로 빌드
 *   node scripts/build-vsix-win.mjs --bump patch    # patch 버전 올리고 빌드
 *   node scripts/build-vsix-win.mjs --bump minor    # minor 버전 올리고 빌드
 *   node scripts/build-vsix-win.mjs --bump major    # major 버전 올리고 빌드
 *   node scripts/build-vsix-win.mjs --skip-check    # typecheck 건너뜀
 *   node scripts/build-vsix-win.mjs --skip-package  # VSIX 패키징 건너뜀(컴파일까지만)
 *   node scripts/build-vsix-win.mjs --clean         # 이전 .vsix 정리 후 빌드
 */

import { spawnSync } from "node:child_process";
import { promises as fs, existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { deliverVsix, cleanDelivered, VSIX_DELIVERY_DIR } from "./vsix-delivery.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

// ─── node_modules 도구 엔트리(셰임이 아닌 Node 스크립트 직접 실행) ──────────────
const TSC = path.join(ROOT, "node_modules", "typescript", "bin", "tsc");
const VSCE = path.join(ROOT, "node_modules", "@vscode", "vsce", "vsce");
const SYNC_VERSION = path.join(ROOT, "scripts", "sync-version.mjs");
const COPY_WEBVIEW = path.join(ROOT, "scripts", "copy-webview.mjs");
// Plan 173 §2.3: VSIX 에 담는 컨텍스트 저장소 MCP 사이드카가 낡았거나 없으면 만들지 않는다 — `npm run package` 의 `mcp:verify` 와 같은 점검.
const PREPARE_MCP = path.join(ROOT, "scripts", "prepare-builtin-mcp.mjs");

// package.json의 `package` 스크립트와 동일한 vsce 인자. `test/schema.test.ts`의
// "VSIX packaging needs no repository" 테스트가 두 목록이 갈라지지 않도록 잡는다.
//
// 예전에는 여기에 base-URL 인자 두 개가 있었고, 만들지 않기로 한 원격 저장소의 raw
// 호스트를 가리켰다. vsce는 README의 상대 링크를 그 값으로 다시 쓰므로 패키지에는
// 404 링크가 들어갔다. package.json 쪽에서 그것을 걷어낼 때 이 파일이 함께 갱신되지
// 않았고, 그래서 `repository` 필드가 사라진 뒤로 이 스크립트는 vsce의 대화형 확인에
// 걸려 비대화형에서 Aborted로 죽었다(`@vscode/vsce/out/package.js:384-388`).
//
// 그 인자 이름과 URL을 여기에 다시 적지 않는다 — 위 테스트가 이 파일 안에서 바로 그
// 문자열의 부재를 검사하므로, 설명하려고 인용하면 설명이 검사 대상이 된다.
const VSCE_PACKAGE_ARGS = ["package", "--allow-missing-repository"];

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

/**
 * Node 엔트리 스크립트를 현재 Node 실행 파일로 직접 실행한다(shell:false).
 * args[0] = 실행할 .js/.mjs 엔트리의 절대 경로, 나머지는 그 스크립트의 인자.
 */
function runNode(args, label) {
  const entry = args[0];
  if (!existsSync(entry)) {
    fail(`${label} 실패 — 실행 파일을 찾을 수 없습니다: ${path.relative(ROOT, entry)}`);
    fail("node_modules가 불완전할 수 있습니다. 먼저 'npm install'을 실행하세요.");
    process.exit(1);
  }
  const start = Date.now();
  const shown = args.map((a) => (path.isAbsolute(a) ? path.relative(ROOT, a) : a)).join(" ");
  dim(`  $ node ${shown}`);
  const result = spawnSync(process.execPath, args, { cwd: ROOT, stdio: "inherit", shell: false });
  const elapsed = ((Date.now() - start) / 1000).toFixed(1);
  if (result.error) {
    fail(`${label} 실행 실패 (${elapsed}s): ${result.error.message}`);
    process.exit(1);
  }
  if (result.status !== 0) {
    fail(`${label} 실패 (${elapsed}s, exit ${result.status})`);
    process.exit(1);
  }
  ok(`${label} 완료 (${elapsed}s)`);
  return result;
}

function parseArgs(argv) {
  const args = argv.slice(2);
  const opts = { bump: null, skipCheck: false, skipPackage: false, clean: false };
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--bump" && args[i + 1]) {
      opts.bump = args[++i];
    } else if (args[i] === "--skip-check") {
      opts.skipCheck = true;
    } else if (args[i] === "--skip-package") {
      opts.skipPackage = true;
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
  log(`║  CONNECT Code VSIX 빌드 (Windows)     ║`);
  log(`╚══════════════════════════════════════╝${RESET}\n`);

  if (process.platform !== "win32") {
    warn("이 스크립트는 Windows 전용입니다. macOS/Linux에서는 'node scripts/build-vsix.mjs'를 사용하세요.");
  }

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
        await fs.unlink(path.join(ROOT, f));
        dim(`  삭제: ${f}`);
      }
      ok(`${oldVsix.length}개 VSIX 파일 삭제`);
    }
    // 전달 폴더도 함께 비운다 — Plan 150. 여기를 두고 루트만 지우면 "정리했는데 옛 파일이
    // 남아 있다" 가 되고, 그 남은 것이 바로 이 폴더가 존재하는 이유였던 낡은 사본이다.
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

  // 5. 타입 검사 (node로 tsc 직접 실행 = npm run typecheck 대체)
  if (!opts.skipCheck) {
    step("타입 검사 (typecheck)");
    runNode([SYNC_VERSION], "버전 동기화");
    runNode([TSC, "-p", ".", "--noEmit"], "타입 검사");
  } else {
    warn("타입 검사 건너뜀 (--skip-check)");
  }

  // 6. 컴파일 (node로 tsc + copy-webview 직접 실행 = npm run compile 대체)
  step("컴파일 (tsc + copy-webview)");
  runNode([SYNC_VERSION], "버전 동기화");
  runNode([TSC, "-p", "."], "TypeScript 컴파일");
  runNode([COPY_WEBVIEW], "webview 복사");

  // 7. VSIX 패키징 (node로 vsce 직접 실행 = npm run package 대체)
  if (opts.skipPackage) {
    warn("VSIX 패키징 건너뜀 (--skip-package) — 컴파일까지만 완료");
    log(`\n${GREEN}${BOLD}컴파일 성공 (v${version}).${RESET} 패키징하려면 --skip-package 없이 다시 실행하세요.\n`);
    return;
  }
  step("VSIX 패키징");
  runNode([PREPARE_MCP, "--check"], "MCP 사이드카 점검 (mcp:verify)");
  runNode([VSCE, ...VSCE_PACKAGE_ARGS], "VSIX 패키징");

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
   * 전달 폴더로 **옮긴다** — Plan 150.
   *
   * `vsce` 는 cwd(저장소 루트)에 쓴다. 거기 두고 따로 사본을 만들면 그 사본이 다음 빌드에
   * 낡고, 이 폴더가 생긴 이유가 정확히 그 문제였다. 복사가 아니라 이동인 것은 루트에
   * "어느 것이 최신인가" 를 남기지 않기 위해서다.
   *
   * VS2022 쪽은 반대로 **복사**한다(csproj). 그쪽 `bin/Release` 는 MSBuild 가 소유하고 매
   * 빌드 다시 만드는 폴더라 비울 수 없다 — 갈리는 이유는 소유권이지 취향이 아니다.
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
  dim("  또는 VS Code에서 Extensions → ⋯ → Install from VSIX...");
}

main().catch((err) => {
  fail(`빌드 중 오류 발생: ${err.message}`);
  if (process.env.DEBUG) console.error(err);
  process.exit(1);
});

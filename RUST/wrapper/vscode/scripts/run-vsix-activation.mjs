/**
 * `npm run verify:vsix` — 확장을 진짜 VS Code Extension Host에서 열어 본다 (9회차 권장 7번).
 *
 * 로컬에 설치된 VS Code를 쓴다. 다운로드하지 않는다 — 이 저장소는 게이트가 네트워크를 타는
 * 것을 좋아하지 않고, 이 검사의 목적은 "이 사람의 VS Code에서 이 확장이 뜨는가"이다.
 *
 * ## 왜 기다려야 하는가
 *
 * `code` 런처는 창을 띄우고 **즉시 반환한다**. 처음 이 검사를 손으로 돌렸을 때 그것을 모르고
 * 곧바로 리포트를 읽어 "리포트 없음"을 세 번 봤다. 그래서 여기서는 리포트 파일이 새로 생길
 * 때까지 기다린다.
 *
 * 자동 게이트(`verify:fast`·`verify:all`·pre-commit)에는 넣지 않는다: VS Code 설치가 필요하고
 * 창을 하나 연다.
 */

import { spawn } from "node:child_process";
import { existsSync, rmSync, readFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const probe = path.join(here, "vsix-activation-probe.cjs");
const report = path.join(here, ".vsix-activation-report.txt");
const TIMEOUT_MS = 120_000;

if (existsSync(report)) rmSync(report);

const userDataDir = mkdtempSync(path.join(tmpdir(), "connect-vsix-data-"));
const extensionsDir = mkdtempSync(path.join(tmpdir(), "connect-vsix-ext-"));
const workspace = mkdtempSync(path.join(tmpdir(), "connect-vsix-ws-"));

const args = [
  `--extensionDevelopmentPath=${repoRoot}`,
  `--extensionTestsPath=${probe}`,
  `--user-data-dir=${userDataDir}`,
  `--extensions-dir=${extensionsDir}`,
  "--no-sandbox",
  "--disable-gpu",
  workspace,
];

/*
 * Windows에서 `code`는 `.cmd`라 인터프리터가 필요하다. `shell: true`로 넘기면 Node가 인자를
 * **이스케이프 없이 이어 붙이고**(DEP0190이 경고하는 그것), 그러면 공백이 든 경로 하나로
 * 명령이 깨진다 — `C:\Users\John Doe\…` 같은 저장소 위치는 흔하다. 그래서 인용은 직접 하고
 * `cmd.exe`를 명시적으로 띄운다.
 */
const child = process.platform === "win32"
  // 인자 배열 + `shell: true`가 DEP0190이 경고하는 조합이다 — Node가 이스케이프 없이 이어
  // 붙여서 공백이 든 경로 하나로 명령이 깨진다(`C:\Users\John Doe\…`는 흔하다). 명령 문자열
  // 하나로 넘기고 인용은 여기서 한다. `code`는 `.cmd`라 인터프리터가 필요하므로 shell을 쓴다.
  ? spawn(`code ${args.map((arg) => `"${arg}"`).join(" ")}`, { stdio: "inherit", shell: true })
  : spawn("code", args, { stdio: "inherit" });

child.on("error", (error) => {
  process.stderr.write(`code launcher not found (${error.message}). Install VS Code, or add it to PATH.\n`);
  process.exit(2);
});

const startedAt = Date.now();
const timer = setInterval(() => {
  if (existsSync(report)) {
    clearInterval(timer);
    process.stdout.write(`${readFileSync(report, "utf8")}\n`);
    process.stdout.write("ok - the extension activated and every declared command registered\n");
    cleanup();
    process.exit(0);
  }
  if (Date.now() - startedAt > TIMEOUT_MS) {
    clearInterval(timer);
    process.stderr.write(`the extension host produced no report within ${TIMEOUT_MS / 1000}s\n`);
    cleanup();
    process.exit(1);
  }
}, 1_000);

function cleanup() {
  for (const dir of [userDataDir, extensionsDir, workspace]) {
    try { rmSync(dir, { recursive: true, force: true }); } catch { /* a leftover temp dir is not a failure */ }
  }
}

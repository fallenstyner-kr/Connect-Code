/**
 * `npm test` 의 실행기 — 시험을 **격리된 홈과 데이터 루트**에서 돌린다 (1.8.0 S1, DESIGN.md §2 "시험용 재정의").
 *
 * 왜 필요한가. 시험 파일 500여 개 중 120개 가까이가 `.connect-code` 를 다루는데, 홈을 스스로 격리하는 파일은 20개
 * 남짓이다(DESIGN.md F8). 작업공간 데이터가 `~/.connect-code/workspaces/` 로 모이면 격리하지 않은 시험이 개발자의 실제
 * 데이터 폴더에 임시 작업공간 수천 개를 남긴다. 그래서 시험 프로세스 **전체**가 임시 폴더를 홈 · 데이터 루트로 보게 한다.
 *
 * 무엇을 하나
 * 1. 임시 폴더 하나를 만들고 `CONNECT_CODE_DATA_DIR`(엔진의 1순위 격리 수단) · HOME · USERPROFILE · HOMEDRIVE/HOMEPATH ·
 *    APPDATA · LOCALAPPDATA · TEMP/TMP/TMPDIR 를 그 아래로 정한다. 환경변수는 자식에게 상속되므로 `node --test` 가 띄우는
 *    파일별 프로세스와, 시험이 `{ ...process.env }` 로 띄우는 CLI 자식도 같은 값을 본다(시험이 env 를 통째로 새로 만들면
 *    그 자식은 예외 — 그 시험의 책임이다).
 * 2. `node --test --test-concurrency=8 out/test/*.test.js` 를 그대로 자식으로 띄운다(stdio 상속 — 출력 형식 · 종료 코드 그대로).
 * 3. 끝나면 임시 폴더를 지운다. 지우지 못하면(Windows 에서 남은 자식이 파일을 잡고 있는 경우 등) 경고만 하고 종료 코드는
 *    시험 결과를 따른다.
 *
 * 사용법
 *   npm test                                   # 전체
 *   node scripts/run-tests.mjs out/test/x.test.js [더 많은 파일]
 *   node scripts/run-tests.mjs --test-name-pattern=foo   # `-` 로 시작하는 인자는 node --test 에 그대로 넘긴다(`--flag=값` 꼴로)
 *
 * 파일을 하나도 주지 않으면 `out/test/*.test.js` 다(글롭은 node --test 가 푼다 — 셸을 거치지 않는다).
 */

import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const DEFAULT_FILES = ["out/test/*.test.js"];

const args = process.argv.slice(2);
const flags = args.filter((arg) => arg.startsWith("-"));
const files = args.filter((arg) => !arg.startsWith("-"));
const nodeArgs = [
  "--test",
  ...(flags.some((flag) => flag.startsWith("--test-concurrency")) ? [] : ["--test-concurrency=8"]),
  ...flags,
  ...(files.length > 0 ? files : DEFAULT_FILES),
];

const tempRoot = mkdtempSync(path.join(os.tmpdir(), "connect-test-run-"));
const home = path.join(tempRoot, "home");
const dirs = {
  data: path.join(tempRoot, "data"),
  home,
  appData: path.join(home, "AppData", "Roaming"),
  localAppData: path.join(home, "AppData", "Local"),
  tmp: path.join(tempRoot, "tmp"),
};
for (const dir of Object.values(dirs)) mkdirSync(dir, { recursive: true });

const env = {
  ...process.env,
  CONNECT_CODE_DATA_DIR: dirs.data,
  HOME: dirs.home,
  USERPROFILE: dirs.home,
  APPDATA: dirs.appData,
  LOCALAPPDATA: dirs.localAppData,
  TEMP: dirs.tmp,
  TMP: dirs.tmp,
  TMPDIR: dirs.tmp,
};
if (process.platform === "win32") {
  const parsed = path.parse(dirs.home);
  env.HOMEDRIVE = parsed.root.replace(/[\\/]+$/, "");
  env.HOMEPATH = dirs.home.slice(env.HOMEDRIVE.length);
}

function cleanup() {
  try {
    rmSync(tempRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 });
  } catch (error) {
    const code = error && typeof error === "object" && "code" in error ? error.code : "UNKNOWN";
    process.stderr.write(`run-tests: warning - could not remove the temporary test root (${code}): ${tempRoot}\n`);
  }
}

// Ctrl+C 는 콘솔이 자식에게도 보낸다. 부모는 자식이 끝나기를 기다렸다가 정리한다(정리 없이 먼저 죽지 않는다).
const forward = (signal) => () => {
  if (child.exitCode === null && child.signalCode === null) child.kill(signal);
};

const child = spawn(process.execPath, nodeArgs, { cwd: ROOT, env, stdio: "inherit", shell: false });
process.on("SIGINT", forward("SIGINT"));
process.on("SIGTERM", forward("SIGTERM"));
child.on("error", (error) => {
  process.stderr.write(`run-tests: node --test failed to start: ${error.message}\n`);
  cleanup();
  process.exit(1);
});
child.on("close", (status) => {
  cleanup();
  // 신호로 끝났으면 status 가 null 이다 — 실패로 보고한다.
  process.exit(typeof status === "number" ? status : 1);
});

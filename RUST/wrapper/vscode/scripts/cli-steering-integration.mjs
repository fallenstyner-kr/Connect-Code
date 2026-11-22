import { execFile } from "node:child_process";
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";

const rootPrefix = join(tmpdir(), "connect-code-cli-steering-");
const repoRoot = dirname(dirname(fileURLToPath(import.meta.url)));

await main().catch((error) => {
  process.stderr.write(`${error instanceof Error ? error.stack || error.message : String(error)}\n`);
  process.exitCode = 1;
});

async function main() {
  await verifyQueue();
  process.stdout.write("queue: ok\n");
  await verifyInject();
  process.stdout.write("inject: ok\n");
  await verifyAbortRedirect();
  process.stdout.write("abort-redirect: ok\n");
}

async function verifyQueue() {
  const fixture = await createFixture();
  const run = runCliWithControl(fixture, "initial prompt");
  setTimeout(() => void writeFile(fixture.controlFile, JSON.stringify({ prompts: [{ text: "queued prompt", mode: "queue" }] }), "utf8"), 100);
  const result = await run;
  const requests = await readRequests(fixture.logFile);
  assert(result.code === 0, result.stderr);
  assert(requests.length === 2, `expected 2 requests, got ${requests.length}`);
  assert(lastMessage(requests[0]) === "initial prompt", "initial prompt not sent");
  assert(lastMessage(requests[1]) === "queued prompt", "queued prompt not sent");
  assert(result.stdout.includes("\"action\":\"added\""), "queue added event missing");
  assert((await readFile(fixture.memoryFile, "utf8")).includes("queued(1) injected(0) aborted-redirect(0)"), "queue steering memory missing");
}

async function verifyInject() {
  const fixture = await createFixture();
  const run = runCliWithControl(fixture, "initial prompt");
  setTimeout(() => void writeFile(fixture.controlFile, JSON.stringify({ prompts: [{ text: "also inspect tests", mode: "inject" }] }), "utf8"), 100);
  const result = await run;
  const requests = await readRequests(fixture.logFile);
  assert(result.code === 0, result.stderr);
  assert(requests.length === 2, `expected 2 requests, got ${requests.length}`);
  assert(requests[1].messages.some((message) => message.role === "user" && message.content === "also inspect tests"), "injected user message missing");
  assert(result.stdout.includes("steering injected: also inspect tests"), "inject status event missing");
  assert((await readFile(fixture.memoryFile, "utf8")).includes("queued(0) injected(1) aborted-redirect(0)"), "inject steering memory missing");
}

async function verifyAbortRedirect() {
  const fixture = await createFixture();
  const run = runCliWithControl(fixture, "initial prompt", "abort-redirect", { abortFirst: true });
  /*
   * 첫 요청이 기록된 뒤에 방향 전환을 쓴다 (종합 QA 2026-10-17).
   *
   * 종전에는 프로세스를 띄운 지 100ms 뒤에 쓰고, 그 시각부터 두 번째 요청까지를 1초로 쟀다.
   * 그런데 CLI 가 뜨는 데만 한가할 때 1.2~1.5초, 부하에서 4~6초가 든다 — 이 상한이 재던 것은
   * 방향 전환의 반응이 아니라 **프로세스 시동**이었고, 그래서 부하에서만 실패했다.
   * 첫 요청이 로그에 남았다는 것은 CLI 가 떠서 첫 응답을 기다리는 중이라는 완료 신호다.
   * 그렇게 고쳐도 CPU 를 꽉 채운 부하에서는 폴링(250ms) + 중단 + 다음 요청이 2.2초 걸려 1초 상한이 깨졌다.
   * 그래서 시간 상한을 버리고 **결과**를 단언한다: 스텁의 첫 응답은 스스로 끝나지 않으므로
   * (ProviderFactory 의 abort 모드) 첫 실행의 요약이 `aborted` 로 끝나고 두 번째 요청이 나갔다는 것 자체가
   * 중단이 일어났다는 증거다.
   */
  let runDone = false;
  void run.then(() => { runDone = true; });
  const firstRequestDeadline = Date.now() + 60_000;
  while (!runDone && Date.now() < firstRequestDeadline && !(await firstRequestLogged(fixture.logFile))) await sleep(25);
  await writeFile(fixture.controlFile, JSON.stringify({ prompts: [{ text: "stop and do redirect", mode: "abort-redirect" }] }), "utf8");
  const result = await run;
  const requests = await readRequests(fixture.logFile);
  assert(result.code === 0, result.stderr);
  assert(requests.length >= 2, `expected redirected request, got ${requests.length}`);
  assert(lastMessage(requests[1]) === "stop and do redirect", "redirect prompt not sent");
  assert(result.stdout.includes("\"stopReason\":\"aborted\""), "the first turn was not aborted — it ran to completion");
  assert((await readFile(fixture.memoryFile, "utf8")).includes("queued(0) injected(0) aborted-redirect(1)"), "abort redirect steering memory missing");
}

async function createFixture() {
  const root = await mkdtemp(rootPrefix);
  return {
    root,
    controlFile: join(root, "control.json"),
    memoryFile: join(root, "memory.md"),
    logFile: join(root, "requests.jsonl"),
  };
}

/*
 * 자기 세션에서 돈다 (105회차).
 *
 * 종전에는 `--session` 없이 돌아 **공유 기본 세션**(`~/.connect-code/sessions/latest.json`)을
 * 잡으려 했다. 그런데 그 세션은 사용자가 앱을 켜 두면 VSIX 호스트가 실행 임차권을 쥐고
 * 30초마다 갱신한다. 그래서 개발자가 창을 열어 둔 동안 이 스크립트는 **항상**
 * "Another CONNECT-Code run is already active for this session" 으로 실패했다.
 *
 * 임차권 자체는 옳게 동작하고 있었다 — 두 호스트가 한 세션을 동시에 몰지 못하게 막는 것이
 * 그것의 일이다. 고칠 곳은 잠금이 아니라 **자기 세션을 쓰지 않던 이 스크립트**다.
 */
function runCliWithControl(fixture, prompt, interruptMode = "queue", options = {}) {
  const args = [
    // 시험용 provider 는 이 하네스만 설치한다 — 환경 변수만으로는 제품 CLI 가 바꾸지 않는다 (종합 QA 2026-10-17, 보안 LOW).
    join(repoRoot, "out", "test", "support", "steering-cli.js"),
    "run",
    prompt,
    "--engine",
    "openai-compat",
    "--base-url",
    "http://127.0.0.1:9",
    // QA v47 BUG-003: 스텁(`SteeringTestProvider`)이 실제로 내놓는 이름을 요청한다.
    // 예전에는 `stub-model` 로 보내도 통했지만, 그것은 요청한 모델과 답한 모델이 달라도
    // 조용히 넘어가던 시절의 이야기다. 지금은 실행 전에 목록과 대조해 막는다.
    "--model",
    "steering-test",
    "--output-format",
    "json",
    "--queue-control-file",
    fixture.controlFile,
    "--memory-log",
    fixture.memoryFile,
    "--interrupt-mode",
    interruptMode,
    "--timeout",
    "10",
    "--max-iterations",
    "4",
    // 105회차: 자기 세션에서 돈다 — 아래 주석 참조.
    "--session",
    join(fixture.root, "session.json"),
  ];
  return new Promise((resolve) => {
    execFile(process.execPath, args, {
      /*
       * 격리 (Plan 167 독립 검증 후속): 픽스처 폴더를 작업 폴더 · 홈으로 쓴다. 종전에는 저장소 루트에서 돌아 서버 계측 캐시
       * (주소 :9 의 "모름")와 토큰 보정 표본을 저장소 루트 `.connect-code` 에 남겼다. 계측도 끈다(하네스도 스스로 끈다).
       * 지키는 시험: `test/qa167-probe-test-isolation.test.ts`.
       */
      cwd: fixture.root,
      // 멈춤 방지용 마감이다 — 정상 실행은 자식이 스스로 끝나는 것(완료 신호)을 기다린다 (종합 QA 2026-10-17).
      // 한가할 때 한 번이 2.7초, CPU 를 꽉 채운 부하에서 20초 걸린다. 종전 10초는 부하에서 실행을 한창
      // 도는 중에 죽여 `requests.jsonl` 이 생기기도 전에 ENOENT 로 실패하게 했다. 세 번을 차례로 돌아도
      // 시험 쪽 바깥 마감(120초, workflows.test.ts runNode)에 걸리지 않도록 40초로 둔다.
      timeout: 40000,
      maxBuffer: 1024 * 1024,
      shell: false,
      env: {
        ...process.env,
        HOME: fixture.root,
        USERPROFILE: fixture.root,
        CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE: "false",
        CONNECT_CODE_TEST_PROVIDER_LOG: fixture.logFile,
        CONNECT_CODE_TEST_PROVIDER_ABORT: options.abortFirst ? "true" : "false",
      },
    }, (error, stdout, stderr) => {
      resolve({ code: error && typeof error.code === "number" ? error.code : 0, stdout, stderr });
    });
  });
}

async function readRequests(logFile) {
  const raw = await readFile(logFile, "utf8");
  return raw.trim().split(/\n+/).filter(Boolean).map((line) => JSON.parse(line));
}

async function firstRequestLogged(logFile) {
  const raw = await readFile(logFile, "utf8").catch(() => "");
  return raw.includes("\n");
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function lastMessage(request) {
  return request.messages.at(-1)?.content;
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

#!/usr/bin/env node
import { execFile } from "node:child_process";
import { mkdtemp, readFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { dirname } from "node:path";
import { tmpdir } from "node:os";

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const temp = await mkdtemp(join(tmpdir(), "connect-code-cli-provider-"));
const logFile = join(temp, "provider.jsonl");
/*
 * 격리 (Plan 167 독립 검증 후속): 이 스모크는 `--base-url` 없이 기본 프로필(127.0.0.1:8000)로 돈다. 종전에는 저장소 루트를
 * 작업 폴더로 썼고 서버 계측이 기본으로 켜져 있어, 실제 모델 서버에 계측 요청을 보내고 그 응답과 토큰 보정 표본을 저장소 루트
 * `.connect-code` 에 남겼다. 이제 임시 폴더를 작업 폴더 · 홈으로 쓰고 계측을 끈다(하네스도 스스로 끈다).
 * 지키는 시험: `test/qa167-probe-test-isolation.test.ts`.
 */
const env = {
  ...process.env,
  HOME: temp,
  USERPROFILE: temp,
  CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE: "false",
  CONNECT_CODE_TEST_PROVIDER_LOG: logFile,
  CONNECT_CODE_TEST_PROVIDER_ABORT: "false",
};

// 시험용 provider 는 이 하네스만 설치한다 — 환경 변수만으로는 제품 CLI 가 바꾸지 않는다 (종합 QA 2026-10-17, 보안 LOW).
const CLI = join(root, "out", "test", "support", "steering-cli.js");
const models = await run([CLI, "models"], env);
assert(models.stdout.trim() === "steering-test", `models output mismatch: ${models.stdout}`);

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
const smokeSession = join(temp, "session.json");
// QA v47 BUG-003: 이 스텁 서버는 `steering-test` 하나만 제공한다. 예전에는 기본 모델
// `llama3` 로 보내도 서버가 적재된 모델로 답해 실행이 성공했는데, 그 조용한 바꿔치기가
// 고쳐졌으므로 여기서도 **실제로 제공되는 이름**을 요청한다.
const chat = await run([CLI, "run", "provider smoke prompt", "--model", "steering-test", "--output-format", "json", "--memory-log-disabled", "--session", smokeSession], env);
assert(chat.stdout.includes("test provider first response"), "chat response missing test provider text");
assert(chat.stdout.includes("\"type\":\"summary\"") || chat.stdout.includes("\"type\": \"summary\""), "chat JSON summary missing");

const requests = (await readFile(logFile, "utf8")).trim().split("\n").map((line) => JSON.parse(line));
assert(requests.length === 1, `expected one provider request, saw ${requests.length}`);
const lastMessage = requests[0].messages.at(-1);
assert(lastMessage?.role === "user", "provider request did not end with user message");
assert(lastMessage?.content === "provider smoke prompt", "provider request prompt mismatch");

process.stdout.write("CONNECT Code CLI provider smoke\n");
process.stdout.write("models: ok\n");
process.stdout.write("chat: ok\n");
process.stdout.write("provider request log: ok\n");

function run(args, env) {
  return new Promise((resolve, reject) => {
    execFile(process.execPath, args, { cwd: temp, env, timeout: 120000, maxBuffer: 1024 * 1024, shell: false }, (error, stdout, stderr) => {
      if (error) {
        reject(new Error(`${error.message}\n${stdout}\n${stderr}`.trim()));
        return;
      }
      resolve({ stdout, stderr });
    });
  });
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

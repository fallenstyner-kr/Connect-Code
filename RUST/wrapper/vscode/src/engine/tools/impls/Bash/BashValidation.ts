import * as path from "node:path";
import type { CommandEnvironment } from "./CommandEnvironment.js";

export type BashValidationLane =
  | "read_only"
  | "workspace_write"
  | "test_build"
  | "network"
  | "destructive"
  | "outside_workspace"
  | "secret_risk"
  | "long_running"
  | "unknown";

export interface BashValidationResult {
  critical: boolean;
  lane: BashValidationLane;
  reason: string;
  /**
   * 명령 문자열만으로는 파일 영향 범위를 알 수 없다 (종합 QA 2026-10-17, A2) — 인라인 코드를 실행하는 인터프리터,
   * 또는 변수로 만든 경로. `critical` 이 아닐 때만 붙는다. RUN 자동 승인은 이것을 `confirmCritical` 대상으로 묻고,
   * dangerFullAccess 는 묻지 않는다(그 모드는 critical 만 묻는다). 경로를 볼 수 없으므로 "작업 폴더 밖 쓰기는
   * 확인을 받는다" 는 약속을 지키려면 물을 수밖에 없다.
   */
  opaqueEffects?: true;
  /**
   * 스크립트 **파일**을 실행한다 (종합 QA 2026-10-17, P2-7) — `node build.js`, `python gen.py`, `pwsh -File x.ps1`,
   * `./build.sh`. 파일 안에서 무엇을 하는지는 판정하지 않는다. `critical` 도 `opaqueEffects` 도 아닐 때만 붙고, 판정·
   * 사유는 바꾸지 않는다 — 이것을 보는 것은 엄격 모드(`run.confirmScriptExecution`)를 켠 RUN 자동 승인뿐이다.
   */
  scriptFile?: true;
}

export interface BashValidationOptions {
  workspaceRoot?: string;
  /** Configured tool environment. Selects the per-OS read-only command set (windows vs posix). Danger
   * detection (destructive/secret/…) stays broad regardless of environment for safety. */
  environment?: CommandEnvironment;
  /**
   * Manifest filenames that exist **at the workspace root** (57회차 R57-A).
   *
   * `undefined` means "the caller did not look" and nothing changes — only a caller that can
   * actually stat the workspace opts into the parent-project rule. Pass an empty array to say
   * "I looked and there is none"; that is the case the rule exists for.
   *
   * Ask `manifestsToProbe()` which names are worth statting for a given command, so the check
   * costs nothing on the overwhelming majority of commands that are not installs.
   */
  workspaceManifests?: readonly string[];
  /**
   * 활성 가상환경(`VIRTUAL_ENV`)이 작업 폴더 안이고 PATH 맨 앞이다 — 맨 `pip install` 이 그 안으로 간다 (BUG-005).
   * 환경 변수를 아는 쪽(`classifyCommand`)이 정한다. 없으면 모른다는 뜻이고, 묻는다.
   */
  activeVirtualEnvInWorkspace?: boolean;
  /** 작업 폴더 루트의 `.venv` 를 `uv pip` 이 쓴다 — 그것이 있고 `VIRTUAL_ENV` · `CONDA_PREFIX` 가 밖을 가리키지 않는다 (BUG-005). */
  workspaceVenv?: boolean;
  /** 이 활성화 스크립트가 작업 폴더 기준으로 실제 있고 옆에 `pyvenv.cfg` 가 있다 (BUG-005). 디스크를 아는 쪽(`classifyCommand`)이 준다. 없으면 활성화를 믿지 않는다. */
  isWorkspaceVenvActivation?: (script: string) => boolean;
  /** 글자로는 작업 폴더 안인 경로가 디스크에서도 안이다 — 정션 · 심볼릭 링크를 푼다 (2차 검토 R6). 없으면 글자만 본다. */
  pathStaysInWorkspaceOnDisk?: (raw: string) => boolean;
}

const WINDOWS_ABSOLUTE_PATH = /^[a-z]:[\\/]/i;
const POSIX_ABSOLUTE_PATH = /^\//;
const URL_LIKE = /^[a-z][a-z0-9+.-]*:\/\//i;

export function classifyBashCommand(command: string, options: BashValidationOptions = {}): BashValidationResult {
  // 판정은 동기다 — 에이전트 · 확장 호스트의 이벤트 루프 위에서 돈다. 읽을 수 없을 만큼 긴 명령은 읽지 않고 묻는다
  // (종합 QA 2026-10-17, 5차 독립 검토 M1). 묻는 쪽이 fail-closed 다.
  if (command.length > MAX_CLASSIFIED_COMMAND_LENGTH) return { critical: true, lane: "unknown", reason: "Command is too long to classify; it requires explicit review." };
  const scope: ClassifyScope = { memo: new Map(), remaining: CLASSIFY_BUDGET_FACTOR * Math.max(command.length, CLASSIFY_BUDGET_FLOOR) };
  try {
    const result = classifyBashCommandText(command, options, 0, scope);
    if (result.critical) return result;
    if (hasOpaqueFileEffects(command.trim(), options.workspaceRoot, scope)) {
      // git 설정이 이유면 그렇게 말한다 (종합 QA 2026-10-17, r7 L2). 래퍼 본문 안의 git 설정은 공통 사유 그대로다.
      return { ...result, opaqueEffects: true, reason: setsGitCommandOption(command.trim()) ? GIT_COMMAND_OPTION_REASON : OPAQUE_EFFECTS_REASON };
    }
    return runsScriptFile(command.trim(), scope) ? { ...result, scriptFile: true } : result;
  } catch (error) {
    if (error instanceof ClassifyBudgetExceeded) return { critical: true, lane: "unknown", reason: "Command is too complex to classify; it requires explicit review." };
    /*
     * 판정 중의 다른 예외(호출 스택 초과 등)도 묻는 쪽으로 닫는다 (2026-10-29 QA1029 F 재검토). 종전에는 다시 던져, 권한 판정
     * (`PermissionPolicy.evaluate` → `classifyCommand`)이 예외로 끝나 승인 카드 대신 도구 호출 전체가 오류가 됐다 — 실행되지는
     * 않았지만 "판정할 수 없으면 묻는다" 는 이 함수의 약속(길이 · 예산 상한)과 다른 길이었다.
     */
    return { critical: true, lane: "unknown", reason: "Command could not be classified; it requires explicit review." };
  }
}

/**
 * 한 번의 판정(`classifyBashCommand`)이 재귀 전체에서 함께 쓰는 메모와 처리량 예산 (종합 QA 2026-10-17, 6차 독립 검토 H1).
 *
 * 래퍼 본문은 조각마다 세 문법(posix · PowerShell · cmd)으로 읽은 본문을 모두 다시 판정한다(5차 M3 · 4차 H-4). 문법마다 조각이
 * 달라지는 꼬리(`` `; a \; b``)를 붙이면 겹마다 본문이 셋으로 갈리고, 판정 · 스크립트 · opaque 세 재귀가 메모 없이 각각 3^깊이 번
 * 같은 본문을 다시 읽었다 — 실측 `"bash -c ".repeat(8) + "x ".repeat(N) + " `; a \\; b"` 64KB 14.3s (HEAD 45ms). 갈린 본문들은
 * 원문의 같은 꼬리들이라 겹마다 몇 개뿐이다 — (재귀 함수, 깊이, 본문) 마다 한 번만 판정한다. 그리고 메모가 막지 못하는 형태를
 * 위해 **래퍼 본문**을 새로 판정하는 글자 수의 합에 상한을 둔다 — 넘으면 판정하지 않고 critical · `unknown` (깊이 상한 M1 과 같은
 * fail-closed). 원문 자체와 치환 · 묶음 본문(`$(…)` · `{…}` — 서로 겹치지 않는 가장 안쪽 짝이라 합이 원문 길이 이하)은 세지 않는다:
 * 그것까지 세면 `bash -c 'cat > a.js <<EOF … EOF'` 처럼 중괄호가 많은 30KB 본문이 "너무 복잡" 으로 critical 이 됐다(실측).
 * 판정은 동기이고 다시 들어오지 않으므로 범위는 호출 한 번이다.
 */
interface ClassifyScope {
  memo: Map<string, unknown>;
  /** 아직 새로 판정할 수 있는 래퍼 본문 글자 수. */
  remaining: number;
}
class ClassifyBudgetExceeded extends Error {}
/**
 * 래퍼 본문을 원문 길이의 몇 배까지 새로 판정하는가. 래퍼 한 겹이면 세 재귀가 본문을 한 번씩(3배), 두 겹이면 6배다 — 두 겹까지는
 * 길이와 무관하게 종전대로 판정한다. 한 배가 64KB 에서 약 25ms 라(실측) 최악이 원문 세 번 + 본문 여섯 번, 단독 약 250ms 다 —
 * 수정 전 같은 입력 12~14s.
 */
const CLASSIFY_BUDGET_FACTOR = 6;
/** 짧은 명령은 예산에 걸리지 않게 하는 바닥(16K × 6) — 겹친 래퍼 몇 개가 든 보통 길이의 명령은 종전대로 판정한다. */
const CLASSIFY_BUDGET_FLOOR = 16 * 1024;

/** `charged` 는 래퍼 본문일 때 참 — 처음 판정할 때만 예산을 쓴다. */
function memoized<T>(scope: ClassifyScope, kind: string, depth: number, text: string, charged: boolean, compute: () => T): T {
  const key = `${kind}\u0000${depth}\u0000${text}`;
  if (scope.memo.has(key)) return scope.memo.get(key) as T;
  if (charged) scope.remaining -= text.length;
  if (scope.remaining < 0) throw new ClassifyBudgetExceeded();
  const value = compute();
  scope.memo.set(key, value);
  return value;
}

/**
 * 판정 상한 (종합 QA 2026-10-17, 5차 독립 검토 M1).
 *
 * 래퍼 본문은 재귀로 다시 판정한다(4차 H-4). 깊이에 상한이 없어 `"bash -c ".repeat(2000) + "echo hi"` 하나가 35초를
 * 썼다(HEAD 41ms). 사람이 쓰는 겹침은 두세 겹이다 — 그 너머는 판정하지 않고 critical · `unknown` 으로 묻는다.
 * 길이 상한도 같은 이유다. 셸 없이 실행하는 경로(`ShellFreeCommand`)는 4096자에서 이미 거절한다.
 */
const MAX_WRAPPER_DEPTH = 8;
const MAX_CLASSIFIED_COMMAND_LENGTH = 64 * 1024;

/**
 * 엄격 모드가 승인 카드에 붙이는 사유 (종합 QA 2026-10-17, P2-7). 분류기의 `reason` 은 바꾸지 않는다 — 엄격 모드가 꺼진
 * 호스트에서도 같은 결과를 쓰므로, 켰을 때만 이 문장을 정책이 덧붙인다. `runtimeMessages` 에 같은 문장의 한국어가 있다.
 */
export const SCRIPT_FILE_REASON = "Command runs a script file whose contents are not checked; strict mode (run.confirmScriptExecution) confirms script runs, except scripts a build tool runs (npm run, make).";

/**
 * 스크립트 파일을 실행하는 인터프리터 호출 (종합 QA 2026-10-17, P2-7).
 *
 * A2 는 인라인 코드를 `opaqueEffects` 로 묻게 했고, 그때 `node build.js` 는 **일부러** 넣지 않았다(평범한 빌드마다
 * 승인이 뜬다 — 위 `OPAQUE_LANGUAGE_INTERPRETER` 주석). 그래서 이 판정은 기본으로는 아무것도 바꾸지 않는 표식이고,
 * 사용자가 엄격 모드를 켰을 때만 승인 사유가 된다.
 *
 * 조각마다(`a && node b.js`) 선행 환경 대입을 건너뛴 명령 이름으로 본다:
 *   - 언어 인터프리터(node · python · py · ruby · perl · php · bash · sh …)의 **첫 위치 인자**. 플래그와 플래그 값은 건너뛰고,
 *     인라인 코드·모듈 플래그(`-e` · `-c` · `-m`)를 만나면 스크립트 파일이 아니다(`-m pytest` 는 도구 실행, 인라인은 A2).
 *   - PowerShell 은 `-File`/`-f` 뒤의 인자만. `deno` 는 `run` 뒤, `bun` 은 스크립트 확장자를 가진 인자만(하위 명령이 많다).
 *   - `npx tsx x.ts` 는 `npx` 와 그 플래그를 벗기고 다시 본다.
 *   - 경로로 직접 실행하는 스크립트(`./build.sh` · `.\build.ps1` · `scripts/run.py`). 경로 구분자가 있어야 하고
 *     `node_modules` 아래는 도구라 뺀다 — 맨 이름(`npm.cmd`)은 도구 이름과 구별할 수 없어 보지 않는다.
 * `sh -c "…"`·`cmd /c "…"` 의 본문도 같은 규칙으로 읽는다.
 *
 * 4차 독립 검토 H-2 (종합 QA 2026-10-17): 위 규칙은 조각의 **첫 단어**만 보았고, 첫 단어를 바꾸는 흔한 형태가 전부
 * 허용됐다(탐침 실측). 그래서 판정 전에 실제로 실행될 명령의 머리를 찾는다(`commandHeadTokens`):
 *   - 묶음 · 치환을 벗긴다: `(node x.js)` · `$(…)` · 백틱 · `{ …; }`. 명령 가운데의 치환(`echo $(node x.js)`)은 본문을 따로 읽는다.
 *   - 감싸기 명령을 건너뛴다: `env` · `time` · `nohup` · `nice` · `timeout` · `exec` · `xargs` · `find -exec` · `call` ·
 *     `start` · `Start-Process` · `Invoke-Item` · `watch` · `wsl` 과 셸 예약어(`then` · `do` …). 그 플래그 · 숫자 인자(시간 ·
 *     우선순위)도 건너뛴다.
 *   - 실행기의 하위 명령을 건너뛴다: `pnpm exec/dlx` · `npm exec` · `yarn exec/dlx/node` · `bunx` · `uv run` · `poetry run` …
 *     빌드 도구가 돌리는 이름 붙은 스크립트(`npm run` · `make` · `deno task` · `cargo run`)는 여기 넣지 않는다 — 설정 설명의 약속이다.
 * 그리고 머리 판정을 넓힌다:
 *   - `.` · `source` 는 파일을 현재 셸에서 실행한다.
 *   - 스크립트 확장자를 가진 **맨 이름**(`build.bat` · `gen.py`)도 스크립트다 — cmd 는 현재 폴더의 맨 이름을 실행한다.
 *     `.cmd`/`.bat` 를 붙인 이름 있는 도구 shim(`npm.cmd`)은 뺀다 — `commandNameOf` 가 `.cmd`/`.bat` 도 벗겨 도구 이름으로 본다.
 *   - 확장자 없는 경로 머리(`./gradlew` · `bin/setup`)도 스크립트다. 가상환경 실행 파일(`.venv/bin/pytest`)은 뺀다.
 *   - 인터프리터에 파일을 표준 입력으로 주는 것(`node < x.js` · `bash -s < x.sh`).
 *   - `python -m <모듈>` 은 이름을 아는 도구 모듈(`PYTHON_TOOL_MODULES`)이 아니면 스크립트다 — 작업 폴더의 패키지일 수 있다.
 *   - `node --test` 는 시험 실행기다(`npm test` · `pytest` 와 같이 본다) — 스크립트로 보지 않는다.
 */
const NODE_FAMILY = new Set(["node", "nodejs", "tsx", "ts-node"]);
const PYTHON_FAMILY = /^(?:python[\d.]*|py|pypy[\d.]*)$/;
const SHELL_FAMILY = new Set(["bash", "sh", "zsh", "ksh", "dash", "fish"]);
const SCRIPT_FILE_EXTENSION = /\.(?:sh|bash|zsh|ps1|psm1|py|pyw|rb|pl|php|js|mjs|cjs|jsx|ts|mts|cts|tsx|bat|cmd|vbs|wsf)$/i;
/** 인터프리터별: 값을 받는 플래그(값까지 건너뛴다)와, 만나면 "스크립트 파일이 아니다" 인 플래그. */
const INTERPRETER_FLAGS: ReadonlyArray<{ match: (name: string) => boolean; takesValue: ReadonlySet<string>; notAFile: ReadonlySet<string> }> = [
  {
    match: (name) => NODE_FAMILY.has(name),
    takesValue: new Set(["-r", "--require", "--import", "--loader", "--experimental-loader", "-C", "--conditions", "--env-file", "--title"]),
    notAFile: new Set(["-e", "--eval", "-p", "--print", "-"]),
  },
  { match: (name) => PYTHON_FAMILY.test(name), takesValue: new Set(["-X", "-W", "-Q"]), notAFile: new Set(["-c", "-m", "-"]) },
  { match: (name) => name === "ruby", takesValue: new Set(["-I", "-r", "-C"]), notAFile: new Set(["-e", "-"]) },
  { match: (name) => name === "perl", takesValue: new Set(["-I", "-M"]), notAFile: new Set(["-e", "-E", "-"]) },
  { match: (name) => name === "php", takesValue: new Set(["-c", "-d"]), notAFile: new Set(["-r", "-"]) },
  { match: (name) => SHELL_FAMILY.has(name), takesValue: new Set(["-o", "-O", "--rcfile", "--init-file"]), notAFile: new Set(["-c", "-s", "-"]) },
  { match: (name) => name === "cscript" || name === "wscript", takesValue: new Set(), notAFile: new Set() },
];

/**
 * 명령 가운데에서 따로 실행되는 본문: `$(…)` · 백틱 · `<(…)`, 그리고 `{ … }`(셸 묶음 · PowerShell 스크립트 블록).
 * 가장 안쪽 짝만 잡는다 — 본문을 다시 같은 판정으로 읽으므로 바깥은 머리 벗기기가 본다.
 */
const EMBEDDED_SUBSTITUTION = /\$\(([^()]*)\)|`([^`]*)`|<\(([^()]*)\)/g;
const BRACE_BLOCK = /\{([^{}]*)\}/g;
/**
 * 따옴표 밖 `( … )` · `@( … )` 의 본문 — PowerShell 에서는 인자 자리의 괄호도 **명령을 실행한다** (2026-10-29 QA1029 F).
 *
 * `Write-Output (Remove-Item src)` 는 `src` 를 지운다. 그런데 이 판정은 `$(…)` 만 본문으로 읽어 그 명령이 workspace_write ·
 * critical 아님이었다(실측; 같은 `Remove-Item src` 단독은 critical). 종전에는 그런 명령이 대개 셸 없는 경로로 가 괄호가 글자가
 * 되었으므로 드러나지 않았지만, 끝에 `;` 하나만 붙여도 셸을 타 승인 없이 지워졌다. 이제 `resolveTokenizedCommand` 가 PowerShell
 * 식이 든 cmdlet 명령을 원문 그대로 셸에 넘기므로 그 경로도 열린다 — 그래서 괄호 본문을 `{ … }` 와 같은 무게로 다시 읽는다.
 * 따옴표 안은 보지 않는다(`git commit -m "fix (rm x)"` 는 명령이 아니다). 큰따옴표 안의 `$(…)` 는 위 `EMBEDDED_SUBSTITUTION` 이 본다.
 *
 * **바깥 짝을 잡는다**(독립 검토 HIGH, 실행 확인). 첫 판은 `/\(([^()]*)\)/` 로 가장 안쪽 짝만 읽어, `Write-Output (del (Join-Path . src)
 * -Recurse)` 의 바깥 본문 `del … -Recurse` 를 놓쳤다 — critical 아님으로 원문 경로를 타 `src` 가 실제로 지워졌다. 깊이를 세어 최상위
 * 짝의 본문을 돌려주고, 안쪽 짝은 본문을 다시 읽는 재귀가 맡는다. 닫히지 않은 괄호는 끝까지를 본문으로 본다(fail-closed).
 * `skipSubstitution` 은 `$( … )` · `$(( … ))` 짝을 뺀다 — 아래 식 판정용(산술 `$((1+2))` 는 식으로 만든 인자가 아니다).
 */
function topLevelParenBodies(command: string, skipSubstitution = false): string[] {
  const bodies: string[] = [];
  let skip = false;
  let quote: string | undefined;
  let depth = 0;
  let start = 0;
  for (let i = 0; i < command.length; i += 1) {
    const c = command[i];
    if (quote) { if (c === quote) quote = undefined; continue; }
    if (c === "'" || c === "\"") { quote = c; continue; }
    if (c === "(") {
      if (depth === 0) { start = i + 1; skip = skipSubstitution && command[i - 1] === "$"; }
      depth += 1;
      continue;
    }
    if (c === ")" && depth > 0) { depth -= 1; if (depth === 0 && !skip) bodies.push(command.slice(start, i)); }
  }
  if (depth > 0 && !skip) bodies.push(command.slice(start));
  return bodies;
}

/**
 * 원문 그대로 PowerShell 이 평가하면 **명령 글만으로는 효과를 알 수 없는** 식 (2026-10-29 QA1029 F, 독립 검토 MEDIUM).
 *
 * `resolveTokenizedCommand` 가 cmdlet 인자의 식을 원문으로 넘기면서, 종전에 글자였던 다음이 실제로 돈다(실행 확인):
 * `(Get-Item src).Delete()` · `[IO.File]::Delete(…)` (메서드 호출), `(New-Object Net.WebClient).DownloadFile(…, 'C:/Users/…')`
 * (작업 폴더 밖 쓰기), `Write-Output (1) "$(Get-Content <밖의 파일>)"` (큰따옴표 안 치환으로 밖 읽기), `Write-Output (git reset
 * (Write-Output --hard))` (인자를 식으로 만들어 위험 플래그를 숨김). 판정기는 경로 · 플래그를 글자로 보므로 이들을 증명할 수 없다 —
 * 보수적으로 opaque(RUN 에서 승인)로 둔다. 큰따옴표 안 `$(…)` 는 셸 경로(`;` 등)로 가던 POSIX · PowerShell 명령에도 같이 걸린다.
 */
function hasDynamicShellCode(command: string): boolean {
  const unquoted = blankQuoted(command);
  // `).Name(` · `]::Name(` — 식의 결과나 형식에 대한 메서드 호출. `New-Object` 는 .NET 객체를 만든다.
  if (/\)\s*\.\s*[A-Za-z_]\w*\s*\(|\]\s*::\s*[A-Za-z_]\w*\s*\(|\bnew-object\b/i.test(unquoted)) return true;
  // 큰따옴표 안의 명령 치환.
  for (const quoted of command.match(/"[^"]*"/g) ?? []) if (/\$\(/.test(quoted)) return true;
  // 식으로 만든 인자: 최상위 괄호 본문 안에 낱말 머리의 `(` 가 또 있다(`(git reset (Write-Output --hard))`). `$((1+2))` 는 아니다.
  return topLevelParenBodies(command, true).some((body) => /(?:^|[\s,=@])\(/.test(blankQuoted(body)));
}
/** 따옴표 안 글을 같은 길이의 공백으로 — 위치가 그대로라 본문을 원문에서 잘라 낼 수 있다. */
const blankQuoted = (command: string): string => command.replace(/"[^"]*"|'[^']*'/g, (quoted) => " ".repeat(quoted.length));

function runsScriptFile(command: string, scope: ClassifyScope, depth = 0, wrapperBody = depth > 0): boolean {
  // 상한을 넘는 겹침은 읽지 않는다 — 엄격 모드에서는 묻는 쪽이 안전하다(5차 독립 검토 M1).
  if (depth > MAX_WRAPPER_DEPTH) return true;
  // 같은 본문은 한 번만 읽는다(6차 독립 검토 H1 — `ClassifyScope`). 예산은 래퍼 본문만 쓴다.
  return memoized(scope, "script", depth, command, wrapperBody, () => {
    for (const body of shellWrapperBodies(command, scope)) {
      if (body.length < command.length && runsScriptFile(body, scope, depth + 1)) return true;
    }
    for (const match of [...command.matchAll(EMBEDDED_SUBSTITUTION), ...command.matchAll(BRACE_BLOCK)]) {
      const inner = (match[1] ?? match[2] ?? match[3] ?? "").trim();
      if (inner && inner.length < command.length && runsScriptFile(inner, scope, depth + 1, false)) return true;
    }
    for (const body of topLevelParenBodies(command)) {
      const inner = body.trim();
      if (inner && inner.length < command.length && runsScriptFile(inner, scope, depth + 1, false)) return true;
    }
    return commandSegments(command).some((segment) => segmentRunsScriptFile(commandHeadTokens(pathLikeTokens(segment.text))));
  });
}

/**
 * 뒤따르는 명령을 실행하는 감싸기 명령과, 그 명령의 값을 받는 플래그(소문자) (종합 QA 2026-10-17, 4차 독립 검토 H-2).
 * 셸 예약어도 같다 — `if x; then node a.js; fi` 의 조각 머리는 `then` 이다.
 */
const COMMAND_WRAPPERS: ReadonlyMap<string, ReadonlySet<string>> = new Map<string, ReadonlySet<string>>([
  ["env", new Set(["-u", "--unset", "-c", "--chdir", "-s", "--split-string"])],
  ["time", new Set(["-f", "--format", "-o", "--output"])],
  ["nohup", new Set()],
  ["nice", new Set(["-n", "--adjustment"])],
  ["timeout", new Set(["-s", "--signal", "-k", "--kill-after"])],
  ["exec", new Set(["-a"])],
  ["command", new Set()],
  ["builtin", new Set()],
  ["xargs", new Set(["-i", "-n", "-p", "-l", "-d", "-e", "-s", "-a", "--max-args", "--max-procs", "--delimiter", "--arg-file", "--replace"])],
  ["stdbuf", new Set(["-i", "-o", "-e"])],
  ["setsid", new Set()],
  ["ionice", new Set(["-c", "-n", "-p"])],
  ["taskset", new Set()],
  ["chrt", new Set()],
  ["watch", new Set(["-n", "--interval", "-d"])],
  ["wsl", new Set(["-d", "--distribution", "-u", "--user", "--cd"])],
  ["invoke-item", new Set()],
  ["ii", new Set()],
  ["call", new Set()],
  ["start", new Set(["/d"])],
  ["start-process", new Set(["-workingdirectory", "-windowstyle", "-verb", "-redirectstandardoutput", "-redirectstandarderror", "-redirectstandardinput", "-credential"])],
  ["saps", new Set(["-workingdirectory", "-windowstyle", "-verb", "-redirectstandardoutput", "-redirectstandarderror", "-redirectstandardinput", "-credential"])],
  // 환경을 정한 뒤 뒤의 명령을 실행하는 npm 도구 (종합 QA 2026-10-17, 5차 독립 검토 L4). `cross-env A=1 node x.js` 의 대입은
  // 아래 루프가 이미 건너뛴다. `cross-env-shell` 은 본문을 셸로 넘기므로 넣지 않는다(남은 위험).
  ["cross-env", new Set()],
  ["dotenv", new Set(["-e", "-v", "-p", "-c"])],
  ["env-cmd", new Set(["-f", "--file", "-e", "--environments", "-r", "--rc-file"])],
  ...["if", "then", "else", "elif", "do", "while", "until", "!"].map((word): [string, ReadonlySet<string>] => [word, new Set()]),
]);
/** 감싸기 명령의 위치 인자 중 실행 대상이 아닌 것: 시간 · 우선순위 · 마스크(`10` · `1.5m` · `0x3` · `-10`), `{}`. */
const WRAPPER_NUMERIC_ARGUMENT = /^(?:[+-]?\d[\d.]*[smhd]?|0x[0-9a-f]+|\{\})$/i;
/**
 * 뒤따르는 명령을 실행하는 실행기와 그 하위 명령. `undefined` 는 하위 명령 없이 곧장 명령을 받는다(`npx tsx x.ts`).
 * `npm run` · `pnpm run` · `deno task` 처럼 **이름 붙은 빌드 스크립트**를 돌리는 하위 명령은 넣지 않는다.
 */
const COMMAND_RUNNERS: ReadonlyMap<string, ReadonlySet<string> | undefined> = new Map<string, ReadonlySet<string> | undefined>([
  ["npx", undefined], ["pnpx", undefined], ["bunx", undefined], ["uvx", undefined],
  ["npm", new Set(["exec", "x"])], ["pnpm", new Set(["exec", "dlx"])], ["yarn", new Set(["exec", "dlx"])], ["bun", new Set(["x"])],
  ["uv", new Set(["run"])], ["poetry", new Set(["run"])], ["pipenv", new Set(["run"])], ["pdm", new Set(["run"])],
  ["hatch", new Set(["run"])], ["rye", new Set(["run"])], ["pixi", new Set(["run", "exec"])], ["pipx", new Set(["run"])],
  ["conda", new Set(["run"])], ["mamba", new Set(["run"])], ["micromamba", new Set(["run"])],
]);
/** 실행기 플래그 중 값을 받는 것 (대소문자 구분: pnpm `-C` 는 폴더, npm `-c` 는 다른 뜻이다). */
const RUNNER_VALUE_FLAGS: ReadonlySet<string> = new Set([
  "-p", "--package", "-n", "--name", "--prefix", "--cwd", "-C", "--dir", "--filter", "--with", "--python", "--project",
  "--directory", "--env-file", "--extra", "--group", "-e", "--environment", "--index", "--from",
]);

/**
 * 조각에서 **실제로 실행될 명령**의 토큰 — 묶음 · 선행 대입 · 감싸기 명령 · 실행기 하위 명령을 벗긴 것 (종합 QA 2026-10-17,
 * 4차 독립 검토 H-2). 토큰은 따옴표와 꼬리의 `)` · 백틱을 벗긴다. 매 단계 토큰을 하나 이상 소비하므로 끝난다.
 */
function commandHeadTokens(rawTokens: readonly string[]): string[] {
  return commandHead(rawTokens).tokens;
}

/**
 * `commandHeadTokens` 와 같고, 머리가 `rawTokens` 의 몇 번째 토큰인지도 준다 — 래퍼 탐지가 원문의 그 자리부터 읽는다
 * (종합 QA 2026-10-17, 5차 독립 검토 L5). `Start-Process` 처럼 인자 목록을 다시 나눈 경우는 원문과 1:1 이 아니라 `undefined`.
 */
function commandHead(rawTokens: readonly string[]): { tokens: string[]; rawIndex?: number } {
  // 꼬리 연속 문자는 연속이 시작하는 자리에서만 맞춘다(`(?<!…)`) — `[)`]+$` 는 `)))…!` 의 위치마다 끝까지 훑어 이차 시간이었다
  // (5차 독립 검토 H1 을 고치며 훑은 같은 결함 — swept).
  let tokens = rawTokens.map((token) => token.replace(/^['"]|['"]$/g, "").replace(/(?<![)`])[)`]+$/, ""));
  let index = 0;
  // 인자 목록 나누기는 한 번만 한다 — 감쌀 때마다 남은 토큰 전체를 다시 나누면 `"start ".repeat(20000)` 이 이차 시간(49.8s)이다
  // (5차 독립 검토 M2). 한 번 나눈 토큰은 다시 나눠도 같다.
  let resplit = false;
  while (index < tokens.length) {
    const token = tokens[index]!;
    const opened = token.replace(/^(?:\$\(|[({`])+/, "");
    if (opened !== token) {
      if (opened) tokens[index] = opened;
      else index += 1;
      continue;
    }
    if (!token || ENV_ASSIGNMENT.test(token) || POWERSHELL_ENV_ASSIGNMENT_INLINE.test(token)) { index += 1; continue; }
    const name = commandNameOf(token);
    const wrapperFlags = COMMAND_WRAPPERS.get(name);
    if (wrapperFlags) {
      index += 1;
      while (index < tokens.length) {
        const arg = tokens[index]!;
        if (arg.startsWith("-") || (name === "start" && arg.startsWith("/"))) { index += wrapperFlags.has(arg.toLowerCase()) ? 2 : 1; continue; }
        if (!arg || ENV_ASSIGNMENT.test(arg) || WRAPPER_NUMERIC_ARGUMENT.test(arg)) { index += 1; continue; }
        break;
      }
      // `Start-Process node -ArgumentList 'a.js','--x'` — 인자 목록은 쉼표 · 공백으로 나뉜 한 덩어리다.
      if (!resplit && (name === "start-process" || name === "saps" || name === "start")) {
        resplit = true;
        tokens = [...tokens.slice(0, index), ...tokens.slice(index).flatMap((arg) => arg.split(/[\s,]+/)).map((arg) => arg.replace(/^['"]+|(?<!['"])['"]+$/g, "")).filter(Boolean)];
      }
      continue;
    }
    if (name === "find") {
      // 뒤쪽만 찾는다 — 처음부터 훑으면 `find -exec find -exec …` 가 이차 시간이다(M2 와 같은 결함 — swept).
      let action = index + 1;
      while (action < tokens.length && !/^-(?:exec|execdir|ok|okdir)$/.test(tokens[action]!)) action += 1;
      if (action >= tokens.length) break;
      index = action + 1;
      continue;
    }
    if (COMMAND_RUNNERS.has(name)) {
      const subcommands = COMMAND_RUNNERS.get(name);
      let next = index + 1;
      while (next < tokens.length && tokens[next]!.startsWith("-") && tokens[next] !== "--") next += RUNNER_VALUE_FLAGS.has(tokens[next]!) ? 2 : 1;
      if (subcommands) {
        const subcommand = tokens[next];
        // `yarn node x.js` 는 node 다.
        if (name === "yarn" && subcommand === "node") { index = next; continue; }
        if (subcommand === undefined || !subcommands.has(subcommand)) break;
        next += 1;
      }
      while (next < tokens.length && tokens[next]!.startsWith("-")) {
        if (tokens[next] === "--") { next += 1; break; }
        next += RUNNER_VALUE_FLAGS.has(tokens[next]!) ? 2 : 1;
      }
      index = next;
      continue;
    }
    break;
  }
  return resplit ? { tokens: tokens.slice(index) } : { tokens: tokens.slice(index), rawIndex: index };
}

/** 이름을 아는 도구 모듈 — `python -m <이것>` 은 스크립트 실행이 아니다. 최상위 이름으로 본다(`http.server` → `http`). */
const PYTHON_TOOL_MODULES: ReadonlySet<string> = new Set([
  "pytest", "unittest", "pip", "venv", "virtualenv", "ensurepip", "http", "json", "pydoc", "black", "ruff", "mypy",
  "flake8", "isort", "pylint", "pyflakes", "pycodestyle", "twine", "compileall", "py_compile", "pyright", "pipx",
]);
/** `.cmd`/`.bat` shim 으로 설치되는 도구 — 맨 이름 `npm.cmd` 는 스크립트가 아니라 그 도구다. */
const TOOL_SHIMS: ReadonlySet<string> = new Set([
  "npm", "npx", "pnpm", "pnpx", "yarn", "yarnpkg", "corepack", "bun", "bunx", "deno", "node", "tsc", "tsx", "ts-node",
  "eslint", "prettier", "vitest", "jest", "mocha", "vsce", "ng", "nx", "turbo", "lerna", "vite", "next", "webpack",
  "rollup", "esbuild", "playwright", "rimraf", "cross-env", "mvn", "gradle", "code", "az", "gcloud", "firebase",
]);
/** 가상환경 · 패키지 관리자가 설치한 실행 파일 — 도구이지 작업 폴더의 스크립트가 아니다. */
const INSTALLED_TOOL_PATH = /(?:^|[\\/])(?:node_modules[\\/]|\.?venv[\\/](?:bin|Scripts)[\\/])/i;
const INTERPRETER_STDIN_FILE = /^<(?!<)/;

function segmentRunsScriptFile(tokens: readonly string[]): boolean {
  const head = tokens[0];
  if (!head) return false;
  const name = commandNameOf(head);
  const args = tokens.slice(1);
  // 점 소싱: 파일을 현재 셸에서 실행한다.
  if (name === "." || name === "source") return args.some((arg) => !arg.startsWith("-"));
  // 인터프리터에 파일을 표준 입력으로 준다: `node < x.js` · `bash -s < x.sh`. heredoc(`<<`)은 A2 의 인라인 코드다.
  const interpreter = name === "pwsh" || name === "powershell" || name === "deno" || name === "bun" || INTERPRETER_FLAGS.some((entry) => entry.match(name));
  if (interpreter && args.some((arg) => INTERPRETER_STDIN_FILE.test(arg))) return true;
  if (name === "pwsh" || name === "powershell") {
    const file = args.findIndex((token) => /^-(?:File|f)$/i.test(token));
    return file >= 0 && args[file + 1] !== undefined;
  }
  if (name === "deno") {
    // `deno run x.ts`, 그리고 하위 명령 없이 파일을 주는 `deno x.ts`. `deno task` 는 이름 붙은 빌드 스크립트다.
    const denoValueFlags = new Set(["--config", "-c", "--import-map"]);
    if (args[0] === "run") return firstPositional(args.slice(1), denoValueFlags, new Set()) !== undefined;
    const first = firstPositional(args, denoValueFlags, new Set());
    return first !== undefined && SCRIPT_FILE_EXTENSION.test(first);
  }
  if (name === "bun") {
    const rest = args[0] === "run" ? args.slice(1) : args;
    const first = firstPositional(rest, new Set(), new Set(["-e", "--eval", "-p", "--print"]));
    return first !== undefined && SCRIPT_FILE_EXTENSION.test(first);
  }
  const flags = INTERPRETER_FLAGS.find((entry) => entry.match(name));
  if (flags) {
    // 결정: `node --test` 는 시험 실행기다 — `npm test` · `pytest` 처럼 스크립트로 보지 않는다.
    if (NODE_FAMILY.has(name) && args.includes("--test")) return false;
    // 결정: `node --run build` 은 package.json 의 이름 붙은 스크립트다 — `npm run` 처럼 묻지 않는다(5차 독립 검토 L4).
    if (NODE_FAMILY.has(name) && leadingFlags(args).some((arg) => arg === "--run" || arg.startsWith("--run="))) return false;
    // `bash -lc "…"` · `sh -ec '…'` 의 따옴표 본문은 파일이 아니다(4차 독립 검토 M-10) — 본문은 `runsScriptFile` 이 따로 읽는다.
    if (SHELL_FAMILY.has(name) && leadingFlags(args).some((arg) => /^-[A-Za-z]*[cs][A-Za-z]*$/.test(arg) || /^--command(?:=|$)/.test(arg))) return false;
    if (PYTHON_FAMILY.test(name)) {
      const module = pythonModule(args, flags.takesValue);
      if (module !== undefined) return !PYTHON_TOOL_MODULES.has(module.split(".")[0]!);
    }
    return firstPositional(args, flags.takesValue, flags.notAFile) !== undefined;
  }
  // 머리 자체가 스크립트인가.
  if (INSTALLED_TOOL_PATH.test(head)) return false;
  const pathHead = /[\\/]/.test(head);
  if (SCRIPT_FILE_EXTENSION.test(head)) return pathHead || !/\.(?:cmd|bat)$/i.test(head) || !TOOL_SHIMS.has(name);
  // 확장자 없는 경로 머리: `./gradlew` · `bin/setup`. `.exe` 같은 다른 확장자는 프로그램이다.
  return pathHead && !/\.[A-Za-z0-9]+$/.test(head.split(/[\\/]/).pop() ?? "");
}

/** 첫 위치 인자 앞의 플래그들. */
function leadingFlags(args: readonly string[]): string[] {
  const out: string[] = [];
  for (const arg of args) {
    if (!arg.startsWith("-")) break;
    out.push(arg);
  }
  return out;
}

/** `python -m <모듈>` 의 모듈 이름(`-mpytest` 처럼 붙여 써도 된다). 첫 위치 인자나 `-c` 를 먼저 만나면 `undefined`. */
function pythonModule(args: readonly string[], takesValue: ReadonlySet<string>): string | undefined {
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]!;
    if (arg === "-m") return args[index + 1] ?? "";
    if (/^-m./.test(arg)) return arg.slice(2);
    if (!arg.startsWith("-") || arg === "-c") return undefined;
    if (takesValue.has(arg)) index += 1;
  }
  return undefined;
}

/** 플래그(와 그 값)를 건너뛴 첫 위치 인자. `notAFile` 플래그나 리다이렉트를 먼저 만나면 `undefined`. */
function firstPositional(args: readonly string[], takesValue: ReadonlySet<string>, notAFile: ReadonlySet<string>): string | undefined {
  for (let index = 0; index < args.length; index += 1) {
    const token = args[index]!;
    if (notAFile.has(token) || /^[<>]|^[0-2&]>/.test(token)) return undefined;
    if (token.startsWith("-")) {
      if (takesValue.has(token)) index += 1;
      continue;
    }
    return token;
  }
  return undefined;
}

/**
 * 파일 영향 범위를 명령 문자열에서 읽을 수 없는 명령 (종합 QA 2026-10-17, A2).
 *
 * `referencesOutsideWorkspace` 는 명령 문자열의 **경로 리터럴**만 본다. 실측(기본 권한, RUN 자동 승인):
 *
 * ```text
 * powershell -Command "Set-Content -Path $env:TEMP\x.txt -Value X"          → 승인 없이 %TEMP% 에 씀
 * node -e "…writeFileSync(require('path').join(require('os').tmpdir(),…))"  → 승인 없이 %TEMP% 에 씀
 * ```
 *
 * 앞은 경로가 변수로 만들어지고, 뒤는 경로가 코드로 계산된다. 리터럴이 없으니 "밖" 이라고 말할 근거가 없었고, 그래서
 * 시스템 프롬프트의 "edits outside the workspace still ask for confirmation" 이 지켜지지 않았다.
 *
 * 둘을 고른다(가장 단순하고 원칙적인 선):
 *   1. **인라인 코드를 실행하는 인터프리터** — `node -e/-p/--eval/--print`, `python/py -c`, `perl/ruby -e`, `php -r`,
 *      `deno eval`, 그리고 PowerShell 의 `-File` 이 아닌 모든 호출(`-Command`·`-c`·`-EncodedCommand`·위치 인자 — 본문이
 *      .NET 메서드 호출이면 경로가 토큰으로 보이지 않는다). 스크립트 **파일**을 실행하는 `node build.js` 는 넣지 않는다 —
 *      그것은 작업 폴더의 프로그램이고, 넣으면 평범한 빌드마다 승인이 뜬다.
 *   2. **변수로 시작하는 경로 토큰** — `$env:TEMP\x`, `%TEMP%\x`, `$TMPDIR/x`. `cmd /c echo x > %TEMP%\x.txt` 가 여기에
 *      걸린다. `$PWD`·`%CD%` 는 작업 폴더이므로 제외한다. 홈 변수는 이미 `outside_workspace` 다.
 *
 * `critical` 로 올리지 않는 이유: critical 은 dangerFullAccess 에서도 묻는다. 이 명령들은 위험이 확인된 것이 아니라
 * **판정할 수 없는** 것이므로 "위험할 때 확인" 모드(RUN + confirmCritical)에서만 묻는다 — `PermissionPolicy` 참고.
 */
const OPAQUE_EFFECTS_REASON = "Command runs inline code or uses a path built from a variable, so its file effects cannot be checked against the workspace boundary.";
const OPAQUE_LANGUAGE_INTERPRETER = new RegExp(
  String.raw`(?:^|[\s;&|(])['"]?(?:` +
  // 값을 받는 플래그(`-r ./x`, `--import x`)는 값까지 건너뛴다 — 종전에는 `node -r ./x -e …` 의 `./x` 에서 멈춰 `-e` 를
  // 보지 못했다. `--input-type=module` 처럼 `=` 로 붙은 값도 같다. `tsx`·`ts-node` 도 같은 `-e`/`-p` 를 받는다
  // (종합 QA 2026-10-17, H1 독립 검토).
  //
  // 값 자리는 `(?!-)\S+` 다 (종합 QA 2026-10-17, 5차 독립 검토 H1). 종전에는 `\S+` 라 `-r -r -r …` 의 각 `-r` 을 "값 플래그 +
  // 값" 으로도 "일반 플래그" 로도 읽을 수 있었고, `*` 안에서 두 갈래가 겹쳐 되추적이 지수로 늘었다 — 실측 `"node " +
  // "-r ".repeat(40) + "x"` 69.7s. 판정은 동기라 130자 명령 하나로 에이전트가 멈췄다. 이제 값 플래그 다음 토큰이 `-` 로
  // 시작하면 값 갈래는 맞지 않고, 아니면 일반 갈래가 다음 반복에서 바로 실패한다 — 토큰마다 읽는 길이 하나다.
  String.raw`(?:node|bun|tsx|ts-node)(?:\.exe|\.cmd)?\s+(?:(?:-r|-C|--require|--import|--loader|--experimental-loader|--conditions|--env-file|--title)\s+(?!-)\S+\s+|-[\w-]+(?:=\S*)?\s+)*(?:-[A-Za-z]*[ep]|--eval|--print)(?:\s|=|$)` +
  String.raw`|deno(?:\.exe)?\s+eval\b` +
  // `-X utf8`·`-W ignore` 는 값을 받는다. `-m` 은 넣지 않는다 — 그 뒤는 모듈 이름이고, 넣으면 `python -m pytest -c x.ini` 가 걸린다.
  String.raw`|(?:python[\d.]*|py|pypy[\d.]*)(?:\.exe)?\s+(?:-[XWQ]\s+(?!-)\S+\s+|-[\w-]+\s+)*-[A-Za-z]*c(?:\s|$)` +
  String.raw`|(?:perl|ruby)(?:\.exe)?\s+(?:-[IrM]\s+(?!-)\S+\s+|-[\w-]+\s+)*-[A-Za-z]*[eE](?:\s|$)` +
  String.raw`|php(?:\.exe)?\s+(?:-[\w-]+\s+)*-r(?:\s|$)` +
  String.raw`|osascript\s+(?:-l\s+(?!-)\S+\s+|-[\w-]+\s+)*-e(?:\s|$)` +
  // 코드를 표준 입력·heredoc 으로 받는 호출: `python -`, `node -`, `python - <<EOF`, `python3 <<EOF`. 셸도 같다 — `sh <<< "rm a"` ·
  // `bash -s <<EOF` 의 본문은 명령줄인데 명령 위치가 아니라 판정되지 않았다(5차 독립 검토 M4).
  String.raw`|(?:node|bun|tsx|ts-node|python[\d.]*|py|pypy[\d.]*|perl|ruby|php|osascript|sh|bash|zsh|ksh|dash|fish)(?:\.exe)?(?:\s+-[\w-]+)*(?:\s+-(?=\s|$)|\s*(?:-\s*)?<<)` +
  // 프로세스 치환의 출력을 셸 코드로 읽는다: `bash <(echo rm a)` · `source <(…)` · `. <(…)` · `zsh -s < <(…)` (M4).
  String.raw`|(?:sh|bash|zsh|ksh|dash|fish|source|\.)(?:\.exe)?(?:\s+-[\w-]+)*\s+(?:<\s*)?<\(` +
  String.raw`|mshta(?:\.exe)?\s` +
  // PowerShell 이 문자열을 코드로 실행하는 cmdlet — 이제 cmdlet 단독 명령이 PowerShell 로 간다(A3).
  String.raw`|(?:Invoke-Expression|iex|Invoke-Command|icm|Add-Type)(?=\s|$)` +
  String.raw`)` +
  // 표준 입력으로 코드를 받는 인터프리터: `echo "…" | node`, `… | python -`. 셸도 같다 — `echo "rm a" | sh` 의 본문은
  // 명령 위치가 아니라 판정되지 않았다(종합 QA 2026-10-17, 4차 독립 검토 H-4 를 고치며 찾은 같은 결함 — swept).
  String.raw`|\|\s*['"]?(?:node|bun|deno|python[\d.]*|py|pypy[\d.]*|perl|ruby|php|sh|bash|zsh|ksh|dash|fish)(?:\.exe)?(?:\s+-[\w-]*)*\s*(?=$|[;&|)])` +
  // .NET 정적 호출(`[IO.File]::WriteAllText(…)`) — 셸을 타는 Windows 명령은 PowerShell 이 그대로 평가한다.
  String.raw`|\[[A-Za-z_][\w.]*\]::`,
  "i",
);
/**
 * awk 프로그램 안의 출력 리다이렉트 · 명령 실행 (종합 QA 2026-10-17, H1 독립 검토). `awk 'BEGIN{print 1 > "/tmp/x"}'` 의
 * 대상은 프로그램 문자열 안이라 경로 토큰으로 보이지 않는다. `$3 > 10` 같은 비교는 `print` 뒤가 아니므로 걸리지 않는다.
 */
const AWK_START = /(?:^|[\s;&|(])[gmn]?awk(?:\.exe)?\s/gi;
const AWK_COMMAND_EFFECT = /\bsystem\s*\(|\|\s*"|"\s*\|\s*getline/;

/**
 * 첫 awk 호출의 따옴표 프로그램. 종전 정규식(`awk\s[^'";&|]*'…'`)과 같은 답을 한 번 훑기로 낸다 — 시작 후보마다 다음 따옴표 ·
 * 구분자까지 다시 훑으면 `awk awk awk …` 가 이차 시간이었다(5차 독립 검토 H1 을 고치며 훑은 같은 결함 — swept). 같은 구분자 앞의
 * 후보들은 모두 그 구분자에서 멈추므로 건너뛴다.
 */
function awkProgram(command: string): string | undefined {
  const starts = new RegExp(AWK_START.source, AWK_START.flags);
  let match: RegExpExecArray | null;
  while ((match = starts.exec(command)) !== null) {
    let index = match.index + match[0].length;
    while (index < command.length && !`'";&|`.includes(command[index]!)) index += 1;
    if (index >= command.length) return undefined;
    const quote = command[index]!;
    if (quote === "'" || quote === "\"") {
      const end = command.indexOf(quote, index + 1);
      if (end >= 0) return command.slice(index + 1, end);
      starts.lastIndex = index + 1;
      continue;
    }
    starts.lastIndex = index;
  }
  return undefined;
}

/** awk 프로그램이 파일에 쓰거나 명령을 실행하는가 — `print … >` 는 문장(`;` `}`)마다 가장 앞의 print 만 본다(같은 이유). */
function awkProgramHasEffect(program: string): boolean {
  if (AWK_COMMAND_EFFECT.test(program)) return true;
  return program.split(/[;}]/).some((statement) => {
    const print = /\bprintf?\b/.exec(statement);
    return print !== null && statement.includes(">", print.index + print[0].length);
  });
}
/** PowerShell 호출과, 그것이 `-File`(스크립트 파일) 인지. */
const POWERSHELL_INVOCATION = /(?:^|[\s;&|(])['"]?(?:powershell|pwsh)(?:\.exe)?(?=\s|$|['"])([^;&|]*)/i;
const POWERSHELL_FILE_OR_INFO = /^(?:\s+-(?:NoProfile|NonInteractive|NoLogo|ExecutionPolicy\s+\S+|WindowStyle\s+\S+|Version\s+\S+|Sta|Mta))*\s+-(?:File|f)\s|^\s*(?:-(?:Version|Help|\?)\b|$)/i;
/**
 * 변수로 시작하는 경로 토큰. `$PWD`·`%CD%` 는 작업 폴더라 뺀다. 중괄호 PowerShell 형태(`${env:TEMP}\x`)도 같다
 * (종합 QA 2026-10-17, H1 독립 검토).
 */
const VARIABLE_ROOTED_PATH = /^(?:\$env:(?!PWD\b)[A-Za-z_]\w*|\$\{env:(?!PWD\})[^}]+\}|\$\{?(?!PWD\b)[A-Za-z_]\w*\}?|%(?!CD%)[A-Za-z_]\w*%)[\\/]/i;
/**
 * 구분자 없이 **그 자체로** 쓰인 디렉터리 변수 (종합 QA 2026-10-17, H1 독립 검토).
 *
 * `Copy-Item a.txt -Destination $env:TEMP` · `copy a.txt %TEMP%` · `tar -xf a.tar -C %TEMP%` · `cd %TEMP% && echo x > y` 는
 * 뒤에 `\` 가 없어 `VARIABLE_ROOTED_PATH` 에 걸리지 않았고, RUN 자동 승인에서 승인 없이 작업 폴더 밖에 썼다. 모든 변수로
 * 넓히면 `--message $MSG` 같은 평범한 인자가 걸리므로 **작업 폴더 밖 디렉터리를 가리키는 것이 정해진** 이름만 본다.
 * 값을 출력만 하는 명령(`echo $HOME`)은 `hasBareDirectoryVariable` 이 뺀다.
 */
const DIRECTORY_VARIABLE = String.raw`(?:TEMP|TMP|TMPDIR|HOME|HOMEPATH|HOMEDRIVE|USERPROFILE|APPDATA|LOCALAPPDATA|ProgramData|ALLUSERSPROFILE|PUBLIC|SystemRoot|SystemDrive|windir|ProgramFiles(?:\(x86\))?|ProgramW6432|CommonProgramFiles(?:\(x86\))?)`;
const BARE_DIRECTORY_VARIABLE = new RegExp(
  String.raw`^(?:\$env:${DIRECTORY_VARIABLE}|\$\{env:${DIRECTORY_VARIABLE}\}|\$\{?${DIRECTORY_VARIABLE}\}?|%${DIRECTORY_VARIABLE}%)[\\/]?$`,
  "i",
);
/** 인자를 출력하기만 하는 명령 — `echo $HOME` 은 아무 데도 쓰지 않는다. */
const PRINT_ONLY_COMMANDS: ReadonlySet<string> = new Set(["echo", "printf", "write-output", "write-host", "write-information"]);

function hasOpaqueFileEffects(command: string, workspaceRoot: string | undefined, scope: ClassifyScope, depth = 0): boolean {
  // 같은 본문은 한 번만 읽는다(6차 독립 검토 H1 — `ClassifyScope`).
  return memoized(scope, "opaque", depth, command, depth > 0, () => {
    if (OPAQUE_LANGUAGE_INTERPRETER.test(command)) return true;
    const awk = awkProgram(command);
    if (awk !== undefined && awkProgramHasEffect(awk)) return true;
    if (invokesPowerShellCode(command)) return true;
    if (hasDynamicShellCode(command)) return true;
    if (hasBareDirectoryVariable(command)) return true;
    if (setsGitCommandOption(command)) return true;
    // `cmd /c "copy a.txt %APPDATA%"` · `sh -c "cp a $TMPDIR"` · `cmd /c "pwsh -c …"` — 본문도 같은 규칙으로 읽는다. 상한을 넘는
    // 겹침은 읽지 않고 opaque 로 본다(5차 독립 검토 M1).
    for (const body of shellWrapperBodies(command, scope)) {
      if (body.length >= command.length) continue;
      if (depth >= MAX_WRAPPER_DEPTH || hasOpaqueFileEffects(body, workspaceRoot, scope, depth + 1)) return true;
    }
    const windowsWorkspace = workspaceRoot ? isWindowsAbsolutePath(workspaceRoot) : false;
    return [...tokensToScan(command, windowsWorkspace), ...inlineScriptPaths(command, windowsWorkspace)]
      .some((token) => VARIABLE_ROOTED_PATH.test(normalizeToken(token)));
  });
}

/**
 * 명령 위치의 PowerShell 이 `-File` 이 아닌 것을 실행하는가 (종합 QA 2026-10-17, 5차 독립 검토 L5).
 *
 * 종전에는 `POWERSHELL_INVOCATION` 을 명령 전체에서 찾았고 `['"]?` 를 허용해, 인자의 따옴표 문자열 `grep -rn "pwsh -NoProfile
 * -c" src` 도 PowerShell 호출로 읽었다(opaque — RUN 에서 승인 카드). 이제 조각마다 실제로 실행될 명령의 머리(`commandStarts`)만
 * 본다. 래퍼 본문(`cmd /c "pwsh -c …"`)은 호출자가 본문을 다시 읽어 잡는다.
 */
function invokesPowerShellCode(command: string): boolean {
  for (const start of commandStarts(command)) {
    if (start.fallback !== undefined) {
      const powershell = POWERSHELL_INVOCATION.exec(start.fallback);
      if (powershell && !POWERSHELL_FILE_OR_INFO.test(powershell[1] ?? "")) return true;
      continue;
    }
    if ((start.name === "pwsh" || start.name === "powershell") && !POWERSHELL_FILE_OR_INFO.test(start.rest)) return true;
  }
  return false;
}

/** 조각마다: 출력 전용 명령이 아니면, 인자 중 `BARE_DIRECTORY_VARIABLE` 이 있는가. */
function hasBareDirectoryVariable(text: string): boolean {
  for (const segment of commandSegments(text)) {
    const tokens = splitGluedRedirects(pathLikeTokens(segment.text));
    let index = 0;
    while (index < tokens.length && (ENV_ASSIGNMENT.test(tokens[index]!) || POWERSHELL_ENV_ASSIGNMENT_INLINE.test(tokens[index]!))) index += 1;
    if (PRINT_ONLY_COMMANDS.has(commandNameOf(tokens[index] ?? ""))) continue;
    // `(Join-Path $env:TEMP x)` 의 괄호는 경로의 일부가 아니다.
    if (tokens.slice(index + 1).some((token) => BARE_DIRECTORY_VARIABLE.test(normalizeToken(token).replace(/^\(+|(?<!\))\)+$/g, "")))) return true;
  }
  return false;
}

function classifyBashCommandText(command: string, options: BashValidationOptions, depth: number, scope: ClassifyScope): BashValidationResult {
  // 같은 본문은 한 번만 판정한다(6차 독립 검토 H1 — `ClassifyScope`). `options` 는 호출 한 번 동안 같다.
  return memoized(scope, "classify", depth, command, depth > 0, () => classifyBashCommandTextOnce(command, options, depth, scope));
}

function classifyBashCommandTextOnce(command: string, options: BashValidationOptions, depth: number, scope: ClassifyScope): BashValidationResult {
  const trimmed = command.trim();
  const lower = trimmed.toLowerCase();
  if (!trimmed) return { critical: false, lane: "unknown", reason: "Empty shell command requires review." };

  if (isSecretRisk(trimmed)) {
    return { critical: true, lane: "secret_risk", reason: "Command may expose credentials or tokens." };
  }
  if (referencesOutsideWorkspace(trimmed, options.workspaceRoot)) {
    return { critical: true, lane: "outside_workspace", reason: "Command references a path outside the workspace." };
  }
  const parentManifest = installsIntoParentProject(trimmed, options.workspaceManifests);
  if (parentManifest) {
    return {
      critical: true,
      lane: "outside_workspace",
      reason: `Workspace has no ${parentManifest}; the package manager searches upward, so this installs into the parent project outside the workspace.`,
    };
  }
  // Before every literal-text rule below it: those rules read the command as
  // written, and this one says the command as written is not what will run.
  if (isUnreadableCommand(trimmed)) {
    return { critical: true, lane: "unknown", reason: "Command name is assembled or decoded at run time and cannot be classified." };
  }
  // S-02: privilege escalation and pipe-to-shell (remote code execution) must be caught BEFORE the
  // network check (which would otherwise classify `curl ... | sh` as a benign network command).
  if (isPrivilegeEscalation(trimmed)) {
    return { critical: true, lane: "destructive", reason: "Command uses sudo/doas privilege escalation." };
  }
  if (isPipeToShell(trimmed)) {
    return { critical: true, lane: "destructive", reason: "Command pipes downloaded content into a shell/interpreter (remote code execution)." };
  }
  if (isDestructive(trimmed)) {
    return { critical: true, lane: "destructive", reason: "Command matches destructive operation patterns." };
  }
  // Plan 95: file move/rename/delete mutate or destroy files and are easy to run against the
  // wrong target by mistake — require confirmation the same way other destructive actions do, even
  // for a plain, non-recursive, single-file invocation (isDestructive() above only catches
  // recursive/forceful forms like `rm -rf`/`del /s`). Copies were removed from this gate by
  // Plan 103 (F-3) — see FILE_MUTATION_VERBS.
  if (isFileMutationCommand(trimmed)) {
    return { critical: true, lane: "destructive", reason: "Command moves, renames, or deletes files — requires confirmation." };
  }
  const pythonInstall = pythonInstallOutsideWorkspace(trimmed, options);
  if (pythonInstall) return { critical: true, lane: "outside_workspace", reason: pythonInstall };
  /*
   * 셸 래퍼의 본문은 명령줄이다 — 그대로 실행했을 때 critical 이면 감싸도 critical 이다 (종합 QA 2026-10-17, 4차 독립 검토 H-4).
   * 위 규칙들은 본문을 일부(경로 · 명령 위치)만 따로 알아서 읽었고, 래퍼 형태가 하나 바뀌면(`-lc` · `/s /c`) 그 일부마저 놓쳤다.
   * 본문은 원문보다 짧으므로 재귀는 끝난다. 바깥의 critical 사유가 먼저라 종전 판정의 사유는 그대로다.
   *
   * 깊이에는 상한이 있다(5차 독립 검토 M1) — 넘으면 판정하지 않고 critical · `unknown`. 그리고 조각마다의 래퍼를 모두 읽는다
   * (`bash -c "echo hi"; bash -c "rm a"` 의 둘째도 본문이다).
   */
  const wrappedBodies = shellWrapperBodies(trimmed, scope).filter((body) => body.trim().length < trimmed.length);
  if (wrappedBodies.length > 0 && depth >= MAX_WRAPPER_DEPTH) {
    return { critical: true, lane: "unknown", reason: "Shell wrappers are nested too deeply to classify; the command requires explicit review." };
  }
  let wrappedLongRunning = false;
  for (const wrapped of wrappedBodies) {
    const inner = classifyBashCommandText(wrapped, options, depth + 1, scope);
    if (inner.critical) return inner;
    // `isLongRunning` 은 따옴표 안을 읽지 않는다(2026-10-29) — 따옴표로 감싼 래퍼 본문은 여기서 본문의 판정으로 잡는다.
    if (inner.lane === "long_running") wrappedLongRunning = true;
  }
  if (isNetwork(trimmed)) {
    return { critical: false, lane: "network", reason: "Command may access the network." };
  }
  if (wrappedLongRunning || isLongRunning(lower)) {
    return { critical: false, lane: "long_running", reason: "Command may start a server, watcher, or long-running process." };
  }
  if (isWorkspaceWrite(trimmed)) {
    return { critical: false, lane: "workspace_write", reason: "Command may write files inside the workspace." };
  }
  if (isTestBuild(trimmed)) {
    return { critical: false, lane: "test_build", reason: "Command is a test or build command." };
  }
  const platform = options.environment?.platform ?? (process.platform === "win32" ? "win32" : "posix");
  if (isReadOnly(trimmed, platform)) {
    return { critical: false, lane: "read_only", reason: "Command appears read-only." };
  }
  return { critical: false, lane: "unknown", reason: "Command requires explicit review." };
}

export function requiresPlanFirstForBashLane(lane: BashValidationLane): boolean {
  return lane === "workspace_write" || lane === "destructive" || lane === "outside_workspace" || lane === "secret_risk";
}

function isDestructive(command: string): boolean {
  if (/(rm\s+-rf|rm\s+-r|del\s+\/[sq]|rmdir\s+\/s|git\s+reset\s+--hard|git\s+checkout\s+\.|git\s+clean\s+-[fdx]+|drop\s+table|drop\s+database|truncate\s+)/i.test(command)) {
    return true;
  }
  // `동사\s+.*플래그` 형태는 줄마다 가장 앞의 동사만 본다 — 같은 정규식을 통째로 쓰면 동사가 많은 긴 명령에서 이차 시간이다
  // (5차 독립 검토 H1 을 고치며 훑은 같은 결함 — swept). 판정은 같다.
  if (DESTRUCTIVE_VERB_FLAGS.some(([verb, flag]) => followsInLine(command, verb, flag))) return true;
  // S-02: disk/filesystem destroyers and recursive permission changes that the original list missed.
  // Scoped to genuinely dangerous forms to avoid false positives (e.g. `chmod +x x.sh` is NOT caught;
  // only recursive `chmod -R`/`chown -R` is).
  if (followsInSegment(command, /\bdd\b/i, /\b(if|of)=/i)) return true;     // dd if=/of= (disk overwrite)
  if (/\bmkfs(\.\w+)?\b/i.test(command)) return true;                       // mkfs / mkfs.ext4 ...
  if (/\b(shred|wipefs|blkdiscard)\b/i.test(command)) return true;          // raw wipe tools
  if (/\bchmod\s+(--recursive\b|-[a-z]*R[a-z]*)/.test(command)) return true; // recursive chmod (-R), not chmod +x / --reference
  if (/\bchown\s+(--recursive\b|-[a-z]*R[a-z]*)/.test(command)) return true; // recursive chown (-R)
  if (/>\s*\/dev\/(sd|nvme|hd|disk|vd)/i.test(command)) return true;        // redirect into a raw device
  if (/:\s*\(\s*\)\s*\{/.test(command)) return true;                        // fork bomb `:(){ ... }`
  // 프로세스 · 시스템 정지 (2026-10-29 QA1029 F 재검토): 명령 위치(괄호 · 블록 본문 포함, 점 호출 뒤)의 이름만 본다 — 인자의 낱말은 아니다.
  // 디스크 · 서비스 · 부팅 · 정책 · 계정 같은 시스템 변경도 같은 자리에서 본다(같은 날 재검토 — 종전에는 단독으로도 lane unknown/workspace_write 라
  // RUN 에서 승인 없이 돌았다). `Format-Table` · `npm run format` · `echo shutdown` 처럼 다른 이름이거나 인자 자리면 아니다.
  if (commandStarts(command).some(isSystemChangeStart)) return true;
  return false;
}

/** 명령 위치에서 프로세스 · 시스템을 멈추거나 바꾸는 명령 이름(소문자, `commandNameOf` 기준 — `.exe`/`.cmd`/`.bat` 는 벗겨진다). */
const SYSTEM_STOP_NAMES: ReadonlySet<string> = new Set([
  "stop-process", "spps", "kill", "stop-computer", "restart-computer",
  "taskkill", "shutdown", "stop-service", "spsv", "restart-service", "remove-service", "suspend-service", "set-service",
  "disable-localuser",
  "format-volume", "clear-disk", "remove-partition", "initialize-disk", "diskpart", "format", "format.com", "bcdedit",
  "clear-recyclebin", "set-executionpolicy", "uninstall-package", "uninstall-module", "disable-netadapter", "remove-localuser",
]);

/** 조각 머리 하나: 점 호출이면 뒤의 명령을, `sc delete` · HKLM 에 쓰는 `Set-ItemProperty` 는 인자까지 본다. */
function isSystemChangeStart(start: CommandStart): boolean {
  let { name, rest } = start;
  if (name === ".") {
    // 겹친 점 호출(`. . Stop-Service x`)도 반복문으로 건너뛴다 — 길이에 비례, 재귀 없음.
    const words = rest.trim().split(/\s+/);
    let head = 0;
    while (head < words.length - 1 && words[head] === ".") head += 1;
    name = commandNameOf(words[head] ?? "");
    rest = words.slice(head + 1).join(" ");
  }
  if (SYSTEM_STOP_NAMES.has(name)) return true;
  // 하위 명령이 정하는 것들 — `sc.exe stop|config|delete` · `net stop` · `reg delete` · `wmic … call terminate|delete`. PowerShell 에서 맨 `sc` 는
  // Set-Content 별칭이라 그 경우도 파일을 쓴다(어느 쪽이든 묻는다). `sc query` · `net use` · `reg query` 는 아니다.
  if (name === "sc" && /^\s*(?:stop|config|delete)\b/i.test(rest)) return true;
  if (name === "net" && /^\s*stop\b/i.test(rest)) return true;
  if (name === "reg" && /^\s*delete\b/i.test(rest)) return true;
  if (name === "wmic" && /\b(?:call\s+terminate|delete)\b/i.test(rest)) return true;
  return (name === "set-itemproperty" || name === "sp") && /\bhklm:/i.test(rest);
}

const DESTRUCTIVE_VERB_FLAGS: ReadonlyArray<readonly [RegExp, RegExp]> = [
  [/remove-item\s+/i, /-recurse|-force/i],
  [/robocopy\s+/i, /\/mir|\/purge/i],
  [/move-item\s+/i, /-recurse/i],
  [/git\s+push\s+/i, /--force/i],
];

/** S-02: sudo/doas privilege escalation — in autonomous/auto-approve contexts this can do anything,
 * so it must be treated as critical (confirmation required). */
function isPrivilegeEscalation(command: string): boolean {
  // 종전 `(^|[\s;&|(])\s*(sudo|doas)` 은 공백 런의 시작 위치마다 `\s*` 가 런 끝까지 다시 훑어 이차 시간이었다 — 64KB 공백 뒤
  // 판정이 2s (종합 QA 2026-10-17, r7 M3). 그 `\s*` 는 군더더기다: 공백을 하나라도 먹었다면 그 마지막 공백이 앞 갈래 `[\s…]` 로
  // 맞으므로, 빼도 맞는 문자열은 같다.
  return /(^|[\s;&|(])(sudo|doas)\s+\S/i.test(command);
}

/**
 * Commands whose real instruction only exists after the shell expands them (감사 P0-1).
 *
 * This classifier does not run a shell, so every rule below it — destructive
 * verbs, path containment, the read-only allow lists — reads the *literal*
 * text. `$(printf '\x72\x6d') -rf .` contains no `rm` to match and no path to
 * resolve, so it landed in `unknown`, which is non-critical, which in RUN mode
 * is "execute with no prompt". **"Could not read it" must not resolve to
 * "approve it".**
 *
 * Four rules, each chosen to catch a construction that exists to hide a command
 * name rather than to do ordinary work:
 *
 * 1. `eval` — runs text as code; nothing downstream can see what.
 * 2. `base64 -d` / `--decode` — the standard way to carry a command past a
 *    literal-text check. `curl … | sh` is already caught upstream by
 *    `isPipeToShell`, but that rule needs a downloader; this one does not.
 * 3. `printf` with `\xNN` — builds bytes that never appear in the source text.
 * 4. A command word assembled from **variable expansion** (`$A$B`, `${CMD}`,
 *    `%CMD%`).
 *
 * Rule 4 deliberately excludes command *substitution* in the command position.
 * `$(npm bin)/tsc` and `$(which node)` put `$( … )` there and are routine
 * tooling, while a command *name* pieced together from variables essentially
 * never is. Narrowing to variable expansion is what keeps ordinary work out of
 * the approval queue — measured against 26 everyday commands, this rule fires
 * on none of them.
 *
 * The lane stays `unknown` on purpose: the lane describes what the command
 * does, and the honest answer is still "not known". Only the criticality
 * changes, so the effect is one approval prompt rather than a new category
 * every consumer of `BashValidationLane` would have to learn.
 */
const ENV_ASSIGNMENT = /^[A-Za-z_][A-Za-z0-9_]*=/;
const VARIABLE_EXPANSION = /\$\{?[A-Za-z_][A-Za-z0-9_]*\}?|%[A-Za-z_][A-Za-z0-9_]*%|\$env:[A-Za-z_][A-Za-z0-9_]*/;

/**
 * PowerShell 의 환경변수 **대입**: `$env:NAME = value` 또는 `$env:NAME=value` (QA v62, 사용자 보고).
 *
 * 선행 대입 건너뛰기가 POSIX 의 `VAR=value` 형태만 알고 있었다. PowerShell 형태는 첫 토큰이
 * `$` 로 시작해 `ENV_ASSIGNMENT` 에 걸리지 않고, 건너뛰지 못한 그 토큰이 **명령어로 읽혀**
 * `VARIABLE_EXPANSION` 에 잡혔다 — "명령 이름이 실행 시점에 조립된다" 는 critical 판정이다.
 *
 * Windows 가 기본 셸인 제품에서 결과는 실측으로 이랬다:
 *
 * ```text
 * FOO=bar cargo build                        → test_build   (ok)
 * set FOO=bar && cargo build                 → test_build   (ok)
 * $env:CMAKE_GENERATOR = "…"; cargo build    → CRITICAL     ← PowerShell 형태만 막혔다
 * ```
 *
 * critical 은 무인 실행에서 승인될 수 없으므로(`approveCritical` 을 참으로 넘기는 곳이 없다)
 * 모델은 Windows 에서 환경을 세팅할 방법이 없었고, 거부가 재시도 예산을 태워 phase 가 멈췄다.
 * QA v56 의 `rd-ui` → `rmdir` 오탐과 같은 계열이다.
 *
 * **진짜 조립은 계속 막는다** — `$CMD build`, `$env:TOOL --version` 처럼 변수가 **명령어 자리**에
 * 오는 것은 대입이 아니므로 여기서 걸러지지 않는다.
 */
const POWERSHELL_ENV_ASSIGNMENT = /^\$env:[A-Za-z_][A-Za-z0-9_]*(?:=|$)/i;
const POWERSHELL_ENV_ASSIGNMENT_INLINE = /^\$env:[A-Za-z_][A-Za-z0-9_]*=/i;

function hasAssembledCommandWord(command: string): boolean {
  for (const segment of command.split(/\|\||&&|[;&|]/)) {
    const tokens = segment.trim().split(/\s+/).filter(Boolean);
    let index = 0;
    for (;;) {
      const token = tokens[index];
      if (token === undefined) break;
      // `VAR=1 npm test` — a leading assignment is not the command word.
      if (ENV_ASSIGNMENT.test(token)) { index += 1; continue; }
      // `$env:NAME=value` 는 한 토큰, `$env:NAME = value` 는 `=` 와 값이 따로 온다.
      // **`=` 가 실제로 뒤따를 때만** 대입이다 — 그러지 않으면 `$env:TOOL --version` 처럼
      // 변수가 명령어 자리에 온 진짜 조립까지 건너뛰게 된다(첫 수정에서 그 회귀를 냈다).
      if (POWERSHELL_ENV_ASSIGNMENT_INLINE.test(token)) { index += 1; continue; }
      if (POWERSHELL_ENV_ASSIGNMENT.test(token) && tokens[index + 1] === "=") { index += 3; continue; }
      break;
    }
    const word = tokens[index];
    if (word && VARIABLE_EXPANSION.test(word)) return true;
  }
  return false;
}

function isUnreadableCommand(command: string): boolean {
  if (/(^|[\s;&|(])eval\s/i.test(command)) return true;
  if (/\bbase64\s+(?:-d\b|-D\b|--decode\b)/i.test(command)) return true;
  if (followsInSegment(command, /\bprintf\b/i, /\\x[0-9a-f]{2}/i)) return true;
  return hasAssembledCommandWord(command);
}

// Plan 95: file copy/move/rename/delete verbs, POSIX and Windows/PowerShell forms. Whole-word
// matched (\b...\b) so this does not fire on identifiers/paths that merely contain these letters
// (e.g. "removeAllListeners", "git remote", "mvn").
// Plan 103 (F-3): copy verbs (cp/copy/copy-item/xcopy/robocopy) removed from this list — a copy
// leaves its source intact, so requiring per-invocation confirmation for it (Plan 95 grouped copies
// with deletes) only produced approval fatigue. Copies now classify as workspace_write (auto-run in
// RUN/workspaceWrite modes). The genuinely destructive copy forms stay critical through the checks
// that run BEFORE this one: `robocopy /mir|/purge` via isDestructive(), and any copy touching a path
// outside the workspace via referencesOutsideWorkspace().
/**
 * 명령이 **시작될 수 있는 자리**: 문자열 처음, 파이프/구분자 뒤, 또는 셸 래퍼 뒤
 * (`cmd /c …`, `powershell -c "…"`). 따옴표와 `sudo`/`doas` 는 건너뛴다.
 */
const COMMAND_POSITION =
  // 구분자는 한 글자만 본다 — `[|;&\n]+` 는 `;;;;…` 의 시작 위치마다 길이를 바꿔 다시 맞춰 이차 시간이었다. 공백 뒤 따옴표도
  // `\s*['"]?\s*` 처럼 두 `\s*` 가 같은 공백을 나눠 갖지 않게 쓴다 (5차 독립 검토 H1 을 고치며 훑은 같은 결함 — swept). 판정은 같다.
  String.raw`(?:^|[|;&\n]|\bcmd(?:\.exe)?\s+\/c|\b(?:powershell|pwsh|sh|bash|zsh|ksh)(?:\.exe)?\s+(?:-c|-command|--command)` +
  // VCS 하위 명령도 명령 위치다 — `git rm`/`git mv` 는 진짜 파일 변경이고 Plan 95 가 고정한다.
  // 동사가 **바로 뒤에** 와야 하므로 `git log --grep="move"` 나 `git remote -v` 는 걸리지 않는다.
  String.raw`|\b(?:git|hg|svn|jj)\s)` +
  // 갈래 뒤 공백은 줄바꿈을 빼고 본다 (종합 QA 2026-10-17, r7 M3). 종전 `\s*` 는 줄바꿈 런의 `\n` 마다 런 끝까지 다시 훑었고
  // (`"node " + "\n".repeat(65536)` 4.4s), `git\s+` 뒤에서는 두 공백 반복이 같은 런을 나눠 가졌다. 공백 런에 줄바꿈이 있으면 그
  // 마지막 `\n` 이 앞 갈래 `[|;&\n]` 로 맞고, `git\s` 의 나머지 공백은 이 반복이 먹으므로 맞는 문자열은 같다.
  String.raw`[^\S\n]*(?:['"][^\S\n]*)?(?:sudo\s+|doas\s+)?`;

const FILE_MUTATION_VERBS = new RegExp(
  `${COMMAND_POSITION}(?:rm|del|erase|rd|rmdir|remove-item|mv|move|move-item|ren|rename|rename-item|unlink|clear-content|ri|mi|rni|clc|rp|remove-itemproperty)\\b(?!-)`,
  "i",
);

/** Plan 95 (narrowed by Plan 103 F-3): true for a command that moves, renames, or deletes files
 * (any form, not just the recursive/forceful ones isDestructive() already flags) — see
 * classifyBashCommand for how this is used to require confirmation.
 *
 * QA v56 (사용자 보고): 동사는 **명령 위치에서만** 본다. 종전에는 `\b동사\b` 로 명령 전체
 * 문자열을 훑었는데, 그 목록에는 `rd`(DOS 의 `rmdir`)·`rm`·`mv`·`del` 같은 두세 글자가 있고
 * `-`·`/`·`.`·따옴표가 전부 단어 경계를 만든다. 그래서 다음이 **전부 삭제 명령으로**
 * 분류됐다(실측):
 *
 * ```text
 * cargo build -p rd-ui                              ← 크레이트 이름
 * cargo test --manifest-path crates/rd-net/...      ← 경로 세그먼트
 * npm run build-del                                 ← 스크립트 이름
 * node scripts/rm.test.js                           ← 파일 이름
 * grep -rn "move" src/                              ← 검색어
 * ```
 *
 * 보고된 프로젝트는 크레이트가 전부 `rd-*` 라서 **모든 cargo 명령이** 승인 대기에 걸렸고,
 * 자율 실행이 계속 멈췄다. 구분선이 의미가 아니라 구두점이었다는 것이 증거다 —
 * `mv_helper.py` 는 `_` 가 단어 문자라 통과했다.
 *
 * 좁히면서 잃지 않는 것: 맨 앞·파이프 뒤·구분자 뒤·셸 래퍼 뒤의 동사는 그대로 잡는다.
 * 그리고 재귀·강제 형태(`rm -rf`, `Remove-Item … -Recurse/-Force`)는 이 검사보다 **먼저**
 * 도는 `isDestructive()` 가 위치와 무관하게 계속 잡는다. `test/bash-containment.test.ts` 가
 * 양쪽을 같은 무게로 고정한다. */
function isFileMutationCommand(command: string, depth = 0): boolean {
  if (FILE_MUTATION_VERBS.test(command)) return true;
  // 상한을 넘는 겹침은 읽지 않고 변경으로 본다(5차 독립 검토 M1 — fail-closed).
  if (depth > MAX_WRAPPER_DEPTH) return true;
  /*
   * 감싸기 명령 · 묶음 · 치환 뒤의 동사도 명령 위치다 (종합 QA 2026-10-17, 4차 독립 검토 H-2 를 고치며 찾은 같은 결함 — swept).
   * `find . -name x | xargs rm` · `find . -exec rm {} ;` · `env mv a b` · `(rm a)` · `echo $(rm a)` ·
   * `Get-ChildItem | % { Remove-Item $_ }` 는 동사가 위 명령 위치 목록 밖이라 삭제로 읽히지 않았다. 엄격 모드와 같은
   * 머리 찾기(`commandHeadTokens`)를 쓴다. `{ … }` 는 따옴표 밖의 것만 본다 — `sed 's/{mv}/x/'` 는 명령이 아니다.
   */
  if (commandSegments(command).some((segment) => segmentMutatesFiles(commandHeadTokens(pathLikeTokens(segment.text))))) return true;
  const bodies = [
    ...[...command.matchAll(EMBEDDED_SUBSTITUTION)].map((match) => match[1] ?? match[2] ?? match[3] ?? ""),
    ...[...command.replace(/"[^"]*"|'[^']*'/g, " ").matchAll(BRACE_BLOCK)].map((match) => match[1] ?? ""),
    ...topLevelParenBodies(command),
  ];
  return bodies.some((body) => body.trim() !== "" && body.trim().length < command.length && isFileMutationCommand(body.trim(), depth + 1));
}

/**
 * 조각의 머리가 파일을 지우거나 옮기는가. `find … -delete` 는 동사가 플래그다 — 머리가 `find` 이고 그 플래그가 있으면 지운다
 * (종합 QA 2026-10-17, 5차 독립 검토 L2). 토큰으로 보므로 `grep -- -delete` 같은 인자는 걸리지 않는다.
 */
function segmentMutatesFiles(tokens: readonly string[]): boolean {
  // PowerShell 의 점 호출 `. Remove-Item src` 는 `& Remove-Item src` 처럼 뒤의 명령을 실행한다(2026-10-29 QA1029 F 재검토 — 실행 확인).
  // `&` 는 조각 구분자라 이미 새 조각이 된다. `. ./x.ps1`(점 소싱)의 스크립트 판정은 `segmentRunsScriptFile` 이 따로 본다.
  // 앞의 `.` 들은 **반복문으로** 건너뛴다 — 첫 판의 재귀 + `slice` 는 `". ".repeat(15000)` 에서 호출 스택을 넘겼다(재검토 실측).
  let head = 0;
  while (head < tokens.length - 1 && tokens[head] === ".") head += 1;
  const name = commandNameOf(tokens[head] ?? "");
  if (FILE_MUTATION_NAMES.has(name)) return true;
  return name === "find" && tokens.includes("-delete");
}

/** `unlink` · `rimraf` 는 파일을 지우고 `Clear-Content` 는 비운다 (5차 독립 검토 L2 — 명령 위치에서만 본다). */
const FILE_MUTATION_NAMES: ReadonlySet<string> = new Set([
  "rm", "del", "erase", "rd", "rmdir", "remove-item", "mv", "move", "move-item", "ren", "rename", "rename-item",
  "unlink", "clear-content", "rimraf",
  // PowerShell 기본 별칭 · 속성 삭제 (2026-10-29 QA1029 F 재검토, 실행 확인: `Write-Output (ri src -Recurse)` 가 src 를 지우고
  // `(clc a)` 가 비우고 `(rni a b)` 가 옮겼는데 workspace_write · critical 아님이었다 — 원래 이름만 있고 별칭이 없었다).
  "ri", "mi", "rni", "clc", "rp", "remove-itemproperty",
]);

/**
 * 명령을 실행하는 git 설정을 그 호출에만 준다: `git -c alias.x='!rm a' x` · `git -c core.pager='rm a' log` (종합 QA 2026-10-17,
 * 5차 독립 검토 L2). 동사는 `git log` 처럼 무해하게 보이지만 실제로 실행되는 것은 설정 값이다 — 판정할 수 없으니 묻는다.
 * `-c user.name=x` · `-c alias.st=status`(셸이 아닌 별칭)는 그대로다. 저장소의 `.git/config` 에 이미 있는 설정은 이 판정의
 * 범위가 아니다(남은 위험).
 *
 * 6차 독립 검토 M2 (종합 QA 2026-10-17): 키만 보아 흔한 관용구 `git -c core.pager=cat log` · `-c core.editor=true rebase --continue`
 * · `-c sequence.editor=: rebase -i` · `-c credential.helper= fetch` 까지 critical 이었다 — 무인 실행이 멈춘다. 그래서:
 *   - 값이 비었거나 명백히 무해한 것(`HARMLESS_GIT_COMMAND_VALUE`)이면 통과한다. 값은 원문 토큰으로 본다 — 머리 찾기가 벗긴
 *     따옴표로는 `"less"` 와 공백에서 잘린 `"less && rm a"` 의 앞쪽(`"less`)을 구별할 수 없다.
 *   - 그 밖의 값은 critical 이 아니라 **opaque** 다(결정). 설정 값은 git 이 셸로 실행하는 인라인 코드다 — `node -e` 와 같은 등급이
 *     맞다(RUN + confirmCritical 은 묻고, dangerFullAccess 는 묻지 않는다).
 *   - 같은 효과의 다른 형태도 같은 등급이다: 환경변수(`GIT_PAGER=… git log` · `$env:GIT_SSH_COMMAND=…` · `export …`) 와
 *     `git config <key> <값>` 쓰기(뒤따르는 git 호출이 실행한다). 종전에는 둘 다 판정 밖(non-critical, opaque 아님)이었다.
 */
const GIT_COMMAND_CONFIG_KEY = /^(?:core\.(?:pager|editor|sshcommand|fsmonitor|hookspath|askpass|gitproxy|alternaterefscommand)|sequence\.editor|diff\.external|(?:diff|difftool|mergetool)\.[^.]+\.(?:command|textconv|cmd)|merge\.[^.]+\.driver|filter\.[^.]+\.(?:clean|smudge|process)|pager\.[^.]+|gpg\.(?:[^.]+\.)?program|credential\.(?:.+\.)?helper|uploadpack\.packobjectshook|protocol\.(?:[^.]+\.)?allow|remote\.[^.]+\.(?:uploadpack|receivepack)|include\.path|includeif\..+\.path|init\.templatedir)$/i;
/** git 이 명령 · 설정 파일로 쓰는 환경변수의 대입 — 값이 그룹 1. */
const GIT_COMMAND_ENV = /^(?:\$env:)?GIT_(?:PAGER|EDITOR|SEQUENCE_EDITOR|SSH|SSH_COMMAND|ASKPASS|EXTERNAL_DIFF|PROXY_COMMAND|EXEC_PATH|CONFIG_PARAMETERS|CONFIG_GLOBAL|CONFIG_SYSTEM|CONFIG_VALUE_\d+)=(.*)$/i;
/**
 * 명백히 무해한 값 — 끄기(빈 값 · `false`), 출력만(`cat` · `less` · `more`), 아무것도 안 함(`true` · `:` · `/dev/null`).
 * `less -R` · `less -FRX` 처럼 글자 플래그만 붙은 `less` 도 출력만이다 (종합 QA 2026-10-17, r7 L2 — 흔한 pager 관용구가 RUN 에서
 * 물었다). `o`/`O` 는 뺀다 — `less -Ofile` 은 입력을 파일로 쓴다. 플래그 사이는 `\s+-` 로 갈려 반복이 겹치지 않는다.
 */
const HARMLESS_GIT_COMMAND_VALUE = /^(?:|cat|true|false|:|less(?:\s+-[A-NP-Za-np-z]+)*|more|\/dev\/null)$/i;
/** 명령을 실행하는 git 설정 때문에 묻는 사유 (r7 L2 — 공통 opaque 사유 "인라인 코드 · 변수 경로" 는 이 경우의 이유가 아니다). */
const GIT_COMMAND_OPTION_REASON = "Command sets a git option (config value or GIT_* variable) that git runs as a command, so what it runs cannot be checked against the workspace boundary.";
/** 뒤의 인자가 대입인 명령 — 셸의 대입 명령과, 대입한 뒤 명령을 실행하는 `env` · `cross-env`. */
const ASSIGNMENT_COMMAND = /^(?:export|set|declare|typeset|readonly|local|env|cross-env)$/i;

function unquotePair(token: string): string {
  return /^(['"])(.*)\1$/s.exec(token)?.[2] ?? token;
}

function isHarmlessGitCommandValue(value: string): boolean {
  const unquoted = unquotePair(value);
  return !/['"]/.test(unquoted) && HARMLESS_GIT_COMMAND_VALUE.test(unquoted.trim());
}

/** 설정 키와 값이 명령을 실행하는가 — 무해한 값은 아니다. `alias.*` 는 `!` 로 시작하는 셸 별칭만. */
function gitConfigRunsCommand(key: string, value: string, valueKnown: boolean): boolean {
  // `alias.x='!rm a'` 는 공백에서 잘려 값이 `'!rm` 이다 — 앞 따옴표를 벗겨 본다.
  if (/^alias\./i.test(key)) return value.replace(/^['"]+/, "").trimStart().startsWith("!");
  return GIT_COMMAND_CONFIG_KEY.test(key) && !(valueKnown && isHarmlessGitCommandValue(value));
}

/** 조각 앞쪽의 대입(`GIT_PAGER=… git log`, `export …`, `$env:GIT_PAGER = …`)이 git 이 실행할 값을 주는가. */
function gitEnvRunsCommand(rawTokens: readonly string[]): boolean {
  // 묶음 · 치환의 여는 글자(`(GIT_PAGER=… git log)`)는 대입의 일부가 아니다 — `commandHead` 와 같이 벗긴다.
  const tokens = rawTokens.map((token, index) => (index === 0 ? token.replace(/^(?:\$\(|[({`])+/, "") : token));
  const assignsOnly = ASSIGNMENT_COMMAND.test(tokens[0] ?? "");
  let index = assignsOnly ? 1 : 0;
  while (index < tokens.length) {
    let token = unquotePair(tokens[index]!);
    let width = 1;
    if (/^\$env:\w+$/i.test(token) && tokens[index + 1] === "=") { token = `${token}=${tokens[index + 2] ?? ""}`; width = 3; }
    if (assignsOnly && token.startsWith("-")) { index += 1; continue; }
    if (!ENV_ASSIGNMENT.test(token) && !POWERSHELL_ENV_ASSIGNMENT_INLINE.test(token)) break;
    const joined = closeSplitQuote(token, tokens, index + width - 1);
    const match = GIT_COMMAND_ENV.exec(joined.text);
    if (match && !isHarmlessGitCommandValue(match[1]!)) return true;
    index = joined.index + 1;
  }
  return false;
}

/**
 * `tokens[index]` 에서 온 `text` 의 따옴표가 공백에서 잘렸으면(`core.pager='less` · `-R'`) 닫는 토큰까지 이어 붙인 값과 마지막으로
 * 쓴 토큰의 자리 (종합 QA 2026-10-17, r7 L2). 끝까지 닫히지 않으면 따옴표가 남아 무해 판정을 받지 않는다(fail-closed). 이어 붙이는
 * 토큰에서만 따옴표를 찾으므로 길이에 선형이다.
 */
function closeSplitQuote(text: string, tokens: readonly string[], index: number): { text: string; index: number } {
  const quote = /['"]/.exec(text)?.[0];
  if (quote === undefined || text.split(quote).length % 2 === 1) return { text, index };
  let joined = text;
  let at = index;
  while (at + 1 < tokens.length) {
    const next = tokens[++at]!;
    joined += ` ${next}`;
    if (next.includes(quote)) break;
  }
  return { text: joined, index: at };
}

/** `git config [플래그] [set] <key> <값>` 쓰기가 명령을 실행하는 설정을 주는가. 읽기 · 지우기 플래그면 쓰기가 아니다. */
function gitConfigWriteRunsCommand(args: readonly string[]): boolean {
  const positional: string[] = [];
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]!;
    if (/^(?:--(?:get|unset|list|remove-section|rename-section|edit)\b|-l$|-e$)/.test(arg)) return false;
    if (/^(?:-f|--file|--blob|--type|--default|--comment)$/.test(arg)) { index += 1; continue; }
    if (arg.startsWith("-")) continue;
    positional.push(arg);
  }
  if (positional[0] === "set") positional.shift();
  else if (/^(?:get|unset|list|edit|rename-section|remove-section)$/.test(positional[0] ?? "")) return false;
  const [key, value] = positional;
  return key !== undefined && value !== undefined && gitConfigRunsCommand(unquotePair(key), value, true);
}

function setsGitCommandOption(command: string): boolean {
  for (const segment of commandSegments(command)) {
    const raw = pathLikeTokens(segment.text);
    if (gitEnvRunsCommand(raw)) return true;
    const head = commandHead(raw);
    if (commandNameOf(head.tokens[0] ?? "") !== "git") continue;
    // 원문 토큰(따옴표 그대로)으로 본다. `Start-Process` 처럼 인자를 다시 나눈 조각은 원문과 1:1 이 아니라 무해 판정을 하지 않는다.
    const valueKnown = head.rawIndex !== undefined;
    const tokens = head.rawIndex === undefined ? head.tokens : raw.slice(head.rawIndex);
    for (let index = 1; index < tokens.length; index += 1) {
      const token = tokens[index]!;
      let entry: string | undefined;
      let fromEnv = false;
      if (token === "-c") entry = tokens[++index];
      else if (token === "--config-env") { entry = tokens[++index]; fromEnv = true; }
      else if (token.startsWith("--config-env=")) { entry = token.slice("--config-env=".length); fromEnv = true; }
      else if (/^-c./.test(token)) entry = token.slice(2);
      else if (token === "-C" || token === "--git-dir" || token === "--work-tree" || token === "--namespace") { index += 1; continue; }
      else if (token.startsWith("-")) continue;
      else {
        // 하위 명령. `git config core.pager "rm a"` 는 뒤따르는 git 호출이 실행할 값을 쓴다.
        if (token === "config" && gitConfigWriteRunsCommand(tokens.slice(index + 1))) return true;
        break;
      }
      if (entry === undefined) continue;
      // 잘린 따옴표 값(`core.pager='less -R'`)은 이어 붙여 판정하되 뒤 토큰은 그대로 다시 읽는다 — cmd 는 작은따옴표를 모르므로
      // 그 안의 `-c …` 도 git 이 받는 인자일 수 있다(r7 L2).
      entry = closeSplitQuote(entry, tokens, index).text;
      const pair = unquotePair(entry);
      const equals = pair.indexOf("=");
      const key = equals < 0 ? pair : pair.slice(0, equals);
      // `--config-env` 의 값은 환경변수 이름이다 — 내용을 볼 수 없다.
      if (gitConfigRunsCommand(key, equals < 0 ? "" : pair.slice(equals + 1), valueKnown && !fromEnv)) return true;
    }
  }
  return false;
}

// S-02 pipe-to-shell patterns, precompiled once (classifyBashCommand is a hot path: every bash call,
// every permission evaluation, every undo bash scan). DL = downloader, INTERP = interpreter.
const _DL = "(curl|wget|fetch|irm|iwr|invoke-webrequest)";
const _INTERP = "(sh|bash|zsh|ksh|fish|pwsh|powershell|python3?|node|ruby|perl)";
/*
 * 종전 네 정규식 중 셋은 시작 위치마다 끝까지 다시 훑었다(`curl …` 뒤의 `[^|]*`, `eval …` 뒤의 `[^\n]*[$`][^\n]*`). 시작 후보가 많은
 * 긴 명령(`"eval $ ".repeat(n)`)에서 이차 · 삼차 시간이었다 (종합 QA 2026-10-17, 5차 독립 검토 H1 을 고치며 훑은 같은 결함 — swept).
 * 같은 판정을 한 번 훑기로 한다:
 *   - `curl … | sh`: 다운로더 다음의 **첫** `|` 가 인터프리터로 가는가. 그 `|` 앞의 다른 다운로더도 같은 `|` 를 만나므로 건너뛴다.
 *   - `eval "$(curl …)"` · `python -c "$(curl …)"`: 줄마다 **가장 앞의** 시작어 뒤에 `$`/백틱이 있고 그 뒤에 다운로더가 있는가 —
 *     더 뒤의 시작어가 만족하면 가장 앞의 것도 만족한다.
 */
const DOWNLOADER = new RegExp(`\\b${_DL}\\b`, "gi");
const PIPE_INTO_INTERPRETER = new RegExp(`^\\|\\s*(sudo\\s+|doas\\s+)?${_INTERP}\\b`, "i");
const PROCESS_SUBSTITUTION_DOWNLOAD = new RegExp(`<\\(\\s*${_DL}\\b`, "i");                // bash <(curl ...)
const SUBSTITUTION_STARTERS: readonly RegExp[] = [
  /\b(eval|source)\b/i,                                                                    // eval "$(curl ...)" / eval `curl ...`
  new RegExp(`\\b${_INTERP}\\b\\s+-[a-z]*[ce]\\b`, "i"),                                   // python -c "$(curl ...)"
];

/** S-02: feeding downloaded content into an interpreter — remote code execution. Covers the common
 * `curl ... | sh` pipe AND the substitution-based bypasses (`bash <(curl ...)`, `eval "$(curl ...)"`,
 * `` eval `curl ...` ``, `python -c "$(curl ...)"`). Caught before the (non-critical) network lane. */
function isPipeToShell(command: string): boolean {
  if (PROCESS_SUBSTITUTION_DOWNLOAD.test(command)) return true;
  const downloader = new RegExp(DOWNLOADER.source, DOWNLOADER.flags);
  let match: RegExpExecArray | null;
  while ((match = downloader.exec(command)) !== null) {
    const pipe = command.indexOf("|", match.index + match[0].length);
    if (pipe < 0) break;
    if (PIPE_INTO_INTERPRETER.test(command.slice(pipe))) return true;
    downloader.lastIndex = pipe + 1;
  }
  for (const line of command.split("\n")) {
    for (const starter of SUBSTITUTION_STARTERS) {
      const start = starter.exec(line);
      if (!start) continue;
      const after = line.slice(start.index + start[0].length);
      const substitution = after.search(/[$`]/);
      if (substitution >= 0 && new RegExp(DOWNLOADER.source, "i").test(after.slice(substitution + 1))) return true;
    }
  }
  return false;
}

function isSecretRisk(command: string): boolean {
  return /(token|api[_-]?key|secret|credential|password)/i.test(command) && /(cat|echo|print|env|set|type|Get-Content)/i.test(command);
}

function isNetwork(command: string): boolean {
  // `iwr` · `Invoke-RestMethod` 는 2026-10-29 QA1029 F 에서 더했다 — `irm` 별칭만 있고 원래 이름이 빠져 `Write-Output (Invoke-RestMethod …)` 가 network 가 아니었다.
  return /\b(curl|wget|invoke-webrequest|iwr|invoke-restmethod|irm|npm\s+install|pnpm\s+install|yarn\s+add|bun\s+install|pip\s+install|uv\s+pip\s+install|cargo\s+install|go\s+install)\b/i.test(command);
}

const LONG_RUNNING_WORDS = new Set(["vite", "watch", "serve", "server", "nodemon"]);
const LONG_RUNNING_PHRASE = /(?:^|\s)(?:npm\s+run\s+dev|npm\s+start|next\s+dev|webpack\s+serve)(?=$|[\s:])/;

/**
 * 서버 · 감시 낱말은 **명령 · 하위 명령 · 플래그 자리의 낱말일 때만** 센다 (2026-10-29, 사용자 보고).
 *
 * 종전 `\b(…|watch|serve|server|…)\b` 는 명령 전체를 훑어 경로의 한 칸까지 잡았다. 보고된 검증 명령
 * `uv run pytest tests/unit/server/rpc -q` 가 `server` 하나로 long_running 이 됐고, 이 검사가 `isTestBuild` 보다 먼저라
 * 시험 예산(같은 명령 5회)이 아니라 1회 예산을 받아 두 번째 실패에서 phase 가 멈췄다. 실측(분류기): 같은 명령의
 * `tests/unit/client/rpc` 는 test_build 였다.
 *
 * 그래서 따옴표 안 글과 경로 모양 토큰(`/` · `\` 포함)을 빼고 공백으로 나뉜 **낱말 전체**만 본다. 앞의 `-`(`--watch`)와
 * 점으로 이은 조각(`http.server` · `server.js`)은 종전처럼 잡는다. `server-core` · `test_server` 처럼 `-` · `_` 로 붙은
 * 이름은 crate · 파일 이름이라 세지 않는다. 명령 자리의 경로(`./node_modules/.bin/vite`)는 마지막 칸만 본다.
 * 따옴표로 감싼 래퍼 본문(`bash -c "npm run dev"`)은 호출부가 본문의 판정으로 따로 잡는다.
 *
 * 독립 검토(같은 날)가 실행으로 찾은 누락 둘을 되살렸다. `:` 로 이은 스크립트 이름(`npm run watch:css` · `yarn serve:dev`)은
 * `.` 처럼 나눈다. 인터프리터로 띄운 경로 스크립트(`node scripts/server.js` · `npx ts-node src/server.ts`)는 **스크립트 자리**
 * 경로의 마지막 칸만 본다(`interpretedScriptPath`) — `pytest tests/unit/server/rpc` 는 인터프리터가 아니고, `python -m pytest …` ·
 * `node --test …` 은 스크립트가 없으며, `python tools/run_tests.py tests/server` 의 스크립트는 `run_tests.py` 다. 이름에 `test` ·
 * `spec` 낱말이 든 스크립트는 세지 않는다. `{ }` 도 조각 경계라
 * `Invoke-Command {npm run dev}` 를 잡는다.
 */
function isLongRunning(lower: string): boolean {
  const isKeyword = (word: string): boolean => word.replace(/^-{1,2}/, "").split("=")[0]!.split(/[.:]/).some((part) => LONG_RUNNING_WORDS.has(part));
  for (const segment of lower.replace(/'[^']*'|"[^"]*"/g, " ").split(/[|;&(){}\r\n]+/)) {
    const tokens = segment.trim().split(/\s+/).filter(Boolean);
    const words = tokens.flatMap((token, index) => {
      if (!/[\\/]/.test(token)) return [token];
      return index === 0 ? [token.replace(/^.*[\\/]/, "")] : [];
    });
    if (LONG_RUNNING_PHRASE.test(words.join(" "))) return true;
    if (words.some(isKeyword)) return true;
    // `node --test out/test/server.test.js` 같은 시험 파일은 서버가 아니다 — 시험 예산을 잃게 하지 않는다.
    // 실행하는 파일 자체가 시험이면(`node test/server.test.js`) 서버가 아니다 — 낱말 단위로만 본다(`contest.server.js` 는 센다).
    const script = interpretedScriptPath(tokens)?.replace(/^.*[\\/]/, "");
    if (script && !/(?:^|[._-])(?:test|spec)s?(?:[._-]|$)/.test(script) && isKeyword(script)) return true;
  }
  return false;
}

const SCRIPT_INTERPRETERS = new Set(["node", "python", "python3", "py", "tsx", "ts-node", "deno", "bun", "nodemon"]);
// 인터프리터가 스크립트 대신 모듈 · 식 · 시험 · 검사를 돌리는 플래그, 그리고 값을 따로 받는 플래그(`python -X dev` · `node -r ts-node/register`).
const NON_SCRIPT_MODE_FLAGS = /^(?:-m|-c|-e|-p|--eval|--print|--test|--check)$/;
const NON_SCRIPT_SUBCOMMANDS = /^(?:test|check|lint|fmt|bench|compile|build)$/;
const FLAGS_WITH_VALUE = new Set(["-x", "-w", "-r", "--require", "--import", "--loader", "--env-file"]);

/**
 * 인터프리터(`npx` · `bunx` · `uv run` · `poetry run` · `pnpm exec` 를 건너뛴 뒤)가 실행하는 **스크립트 자리**의 경로.
 *
 * 스크립트 자리만 본다(독립 검토 2차 H-1). 첫 판은 "플래그가 아닌 첫 경로 토큰" 을 읽어 `python -m pytest tests/unit/server` ·
 * `node --test test/server` · `deno test src/server` 의 시험 경로를 스크립트로 보고 long_running 으로 만들었다 — 보고된 결함과 같은 꼴이다.
 * 모듈 · 식 · 시험 · 검사 모드면 스크립트가 없다.
 */
function interpretedScriptPath(tokens: string[]): string | undefined {
  const name = (index: number): string => (tokens[index] ?? "").replace(/^.*[\\/]/, "").replace(/\.(?:exe|cmd)$/, "");
  let index = 0;
  if (name(0) === "npx" || name(0) === "bunx") index = 1;
  else if ((name(0) === "uv" || name(0) === "poetry") && tokens[1] === "run") index = 2;
  else if (name(0) === "pnpm" && tokens[1] === "exec") index = 2;
  while (index > 0 && tokens[index]?.startsWith("-")) index += 1;
  if (!SCRIPT_INTERPRETERS.has(name(index))) return undefined;
  if ((name(index) === "deno" || name(index) === "bun") && tokens[index + 1] === "run") index += 1;
  const rest = tokens.slice(index + 1);
  if (rest.some((token) => NON_SCRIPT_MODE_FLAGS.test(token)) || NON_SCRIPT_SUBCOMMANDS.test(rest[0] ?? "")) return undefined;
  for (let i = 0; i < rest.length; i += 1) {
    if (!rest[i]!.startsWith("-")) return /[\\/]/.test(rest[i]!) ? rest[i] : undefined;
    if (FLAGS_WITH_VALUE.has(rest[i]!)) i += 1;
  }
  return undefined;
}

/**
 * Plan 126 (S-01): a command whose non-zero exit is the fix loop's FEEDBACK, not a tool malfunction —
 * see ConversationRuntime's test/build failure budget. The original list matched only package-manager
 * and framework binaries, so a project's own validation/test entrypoint (`node data/scripts/validate.ts`,
 * `node --test`, `python check_data.py`, `./gradlew test`) fell through to the `unknown` lane and its
 * deliberate exit 1 was counted as a hard tool failure — ending the turn on the SECOND run of exactly
 * the command a fix loop must repeat. Runner-agnostic forms are matched here as well.
 *
 * NOTE: this runs AFTER the destructive/outside-workspace/secret/network checks in classifyBashCommand,
 * so widening it can never downgrade a command those lanes already claimed.
 */
function isTestBuild(command: string): boolean {
  if (/\b(npm\s+test|npm\s+run|pnpm\s+test|pnpm\s+run|yarn\s+test|yarn\s+run|pytest|cargo\s+test|go\s+test|tsc|vsce|vitest|jest)\b/i.test(command)) return true;
  /*
   * 컴파일 명령 (QA v56, 사용자 보고).
   *
   * `cargo test` 는 있었는데 **`cargo build` 는 없었다.** lane 은 재시도 예산을 가르므로
   * (`ConversationRuntime` 의 `isTestBuildCommand`), 컴파일 오류를 고치는 편집→빌드 반복이
   * "도구 고장" 으로 세어져 1회 만에 예산이 소진됐다 — 보고된 Rust 실행이 그렇게 멈췄다.
   *
   * 실패가 **피드백인 것**만 넣는다: 빌드·타입검사·린트는 비정상 종료가 곧 고칠 거리다.
   * `cargo run` 은 넣지 않는다 — 그것은 프로그램을 실행하는 것이고 종료 코드의 뜻이 다르다.
   */
  if (/\bcargo\s+(build|check|clippy)\b/i.test(command)) return true;
  if (/\bgo\s+(build|vet)\b/i.test(command)) return true;
  if (/\bdotnet\s+build\b/i.test(command)) return true;
  if (/\bmsbuild\b/i.test(command)) return true;
  // Node's own test runner, and `deno test` / `bun test`.
  if (followsInSegment(command, /\bnode\b/i, /\s--test\b/i)) return true;
  if (/\b(deno|bun)\s+test\b/i.test(command)) return true;
  // JVM / .NET / make conventions.
  if (followsInSegment(command, /\b(gradlew|gradle)\b/i, /\s(test|check|verify)\b/i)) return true;
  if (followsInSegment(command, /\bmvn\b/i, /\s(test|verify)\b/i)) return true;
  if (/\bdotnet\s+test\b/i.test(command)) return true;
  if (/\bmake\s+(test|check|lint|verify)\b/i.test(command)) return true;
  if (/\bpython3?\s+-m\s+(pytest|unittest)\b/i.test(command)) return true;
  // A script run through a generic interpreter whose PATH names it as a test/validation entrypoint —
  // the `node data/scripts/validate.ts` shape that stalled the reported run.
  for (const part of command.split(/[|;&]/)) {
    const interpreter = /\b(node|python3?|tsx|ts-node|deno\s+run|bun)\b/i.exec(part);
    if (!interpreter) continue;
    for (const word of part.slice(interpreter.index + interpreter[0].length).match(/[\w./\\-]+/g) ?? []) {
      const keyword = /test|spec|validate|validation|check|verify|lint/i.exec(word);
      if (keyword && /\.(m?[jt]s|py)\b/i.test(word.slice(keyword.index + keyword[0].length))) return true;
    }
  }
  return false;
}

/**
 * `starter` 뒤 같은 조각(`|` `;` `&` 앞)에 `follower` 가 있는가 (종합 QA 2026-10-17, 5차 독립 검토 H1 을 고치며 훑은 같은 결함 — swept).
 *
 * `/\bnode\b[^|;&]*\s--test\b/` 같은 정규식은 시작 후보(`node`)마다 조각 끝까지 다시 훑어, 후보가 많은 긴 명령에서 이차 시간이었다
 * (`node a.b.c` × 3000 = 851ms). 조각마다 **가장 앞의** 후보만 보면 같은 답이다 — 뒤 후보의 나머지는 앞 후보의 나머지에 들어 있다.
 */
function followsInSegment(command: string, starter: RegExp, follower: RegExp): boolean {
  for (const part of command.split(/[|;&]/)) {
    const start = starter.exec(part);
    if (start && follower.test(part.slice(start.index + start[0].length))) return true;
  }
  return false;
}

/** 같은 판정을 줄마다 — `.*` 는 줄바꿈을 건너지 않는다. */
function followsInLine(command: string, starter: RegExp, follower: RegExp): boolean {
  for (const line of command.split("\n")) {
    const start = starter.exec(line);
    if (start && follower.test(line.slice(start.index + start[0].length))) return true;
  }
  return false;
}

function isWorkspaceWrite(command: string): boolean {
  const normalized = stripFdDupRedirects(command);
  // sed is included here because `-i`/`-i.bak` performs in-place file modification.
  // Even without -i, sed with output redirection (>) writes files; the redirect check below catches that.
  // Plan 103 (F-3): xcopy/robocopy join the copy family here — plain (non-/mir//purge) invocations
  // are workspace writes like cp/copy, not confirmations.
  return /\b(touch|mkdir|write-output|out-file|set-content|new-item|cp|copy|copy-item|xcopy|robocopy|mv|move|move-item|sed|npm\s+run\s+format|prettier\s+--write)\b/i.test(normalized) || />{1,2}/.test(normalized);
}

// Per-environment read-only command starters ("각 환경별 사용 가능한 명령어 셋"). POSIX utilities and
// PowerShell aliases both appear where they legitimately work (e.g. PowerShell aliases `ls`→Get-ChildItem,
// `cat`→Get-Content), so a model using POSIX-style read commands on Windows is still recognized.
const POSIX_READ_ONLY = /^\s*(ls|rg|grep|egrep|fgrep|find|cat|pwd|head|tail|wc|which|file|stat|du|df|readlink|realpath|git\s+status|git\s+diff|git\s+show|git\s+log|npm\s+ls|node\s+--version|npm\s+--version)\b/i;
const WINDOWS_READ_ONLY = /^\s*(dir|ls|gci|get-childitem|type|cat|get-content|gc|pwd|get-location|gl|select-string|sls|findstr|rg|grep|where\.exe|get-item|gi|test-path|git\s+status|git\s+diff|git\s+show|git\s+log|npm\s+ls|node\s+--version|npm\s+--version)\b/i;

/**
 * `<도구> --version` — QA v63 (사용자 보고).
 *
 * 읽기 전용 목록이 `node --version` 과 `npm --version` **두 개만** 이름으로 박아 두고 있었다.
 * 그래서 `cmake --version` · `cl --version` · `git --version` · `cargo --version` 이 전부
 * `unknown`("Command requires explicit review")으로 떨어졌다 — 도구가 있는지 보는 탐침마다
 * 검토 카드가 한 장씩 뜨고 턴이 소모됐다(보고된 정지 전사에 세 번 나온다).
 *
 * 버전 출력은 부작용이 없다. 그리고 **이 검사는 마지막 근처에 있다** — 파괴적·경계 밖·
 * 비밀·네트워크·쓰기 lane 이 전부 먼저 평가되므로, 여기서 넓혀도 그 판정들을 되돌리지
 * 않는다(`rm --version` 은 여전히 destructive 다).
 *
 * `--version` 하나만 받는다. `-v` 는 여러 도구에서 verbose 라 뜻이 갈리고, `--help` 는
 * 부작용은 없지만 이 보고에서 문제가 된 형태가 아니다 — 넓히는 것은 근거가 생길 때 한다.
 */
const VERSION_PROBE = /^\s*[\w.+-]+(?:\.exe)?\s+--version\s*$/i;

/**
 * 읽기 전용 명령의 출력을 **거르기만** 하는 파이프 뒤 조각 (종합 QA 2026-10-17, H2 독립 검토). `sort -o` 는 파일에 쓴다.
 */
const PIPE_FILTER = /^\s*(?:head|tail|wc|uniq|cut|tr|grep|egrep|fgrep|rg|findstr|select-string|sls|select-object|select|measure-object|measure|sort-object|sort|format-table|format-list|format-wide|ft|fl|fw|out-string|jq|more|nl|column)\b/i;
const SORT_TO_FILE = /^\s*sort\b.*\s-o\b/i;
/** `find` 의 동작 플래그 — 지우거나 명령을 실행하거나 파일에 쓴다. */
const FIND_WITH_ACTION = /^\s*find\b.*\s-(?:delete|exec|execdir|ok|okdir|fprint\w*|fls)\b/i;
/** 따옴표 밖의 `{` — PowerShell 스크립트 블록(`% { Clear-Content $_ }`). `${VAR}`·`HEAD@{1}` 은 아니다. */
const UNQUOTED_SCRIPT_BLOCK = /(?<![$@])\{/;

/**
 * 읽기 전용은 **모든 조각이** 읽기 전용일 때만이다 (종합 QA 2026-10-17, H2 독립 검토).
 *
 * 종전에는 시작 부분만 보았다. 그래서 `ls; python -c "open('notes.md','w')"` · `git status && node -e "…"` ·
 * `cat a.js | node` · `git diff | git apply -R` 이 `read_only` 였고, 읽기 전용 등급은 사전·사후 스캔을 건너뛰므로 그 변경이
 * 결과 카드에도 되돌리기에도 없었다 — 카드는 "변경 없음" 이라고 말했다. `;` `&&` `||` `&` 뒤는 다시 읽기 전용 명령이어야
 * 하고, 파이프 뒤는 그것이거나 거르기(`PIPE_FILTER`)여야 한다. 인터프리터나 바꾸는 명령으로 파이프하면 읽기 전용이 아니다.
 */
function isReadOnly(command: string, platform: "win32" | "posix"): boolean {
  const starters = platform === "win32" ? WINDOWS_READ_ONLY : POSIX_READ_ONLY;
  // 실행할 셸(Windows 는 PowerShell)이 따옴표를 닫지 못하는 명령은 읽기 전용이라 말하지 않는다 — fail-closed (5차 독립 검토 M3).
  if (splitCommandSegments(command, platform === "win32" ? "powershell" : "posix").unclosedAt !== undefined) return false;
  const segments = commandSegments(command);
  if (segments.length === 0) return false;
  return segments.every((segment) => {
    const text = segment.text;
    if (UNQUOTED_SCRIPT_BLOCK.test(text.replace(/"[^"]*"|'[^']*'/g, ""))) return false;
    if (FIND_WITH_ACTION.test(text)) return false;
    if (VERSION_PROBE.test(text) || starters.test(text)) return true;
    return segment.piped && PIPE_FILTER.test(text) && !SORT_TO_FILE.test(text);
  });
}

interface CommandSegment {
  text: string;
  /** 앞 조각과 파이프로 이어졌다 — 첫 조각은 언제나 `false`. */
  piped: boolean;
  /** 앞 조각과 이은 연산자. 첫 조각은 `undefined`, 줄바꿈 · 주석 뒤는 `;`. */
  operator?: ";" | "&&" | "||" | "|" | "&";
}
/** 조각을 나누는 셸 문법. 판정기는 어느 셸이 이 문자열을 실행할지 확정할 수 없어 셋 모두로 읽는다(`commandSegments`). */
type ShellDialect = "posix" | "powershell" | "cmd";

/**
 * 따옴표 밖의 `;` `&&` `||` `|` `&` 줄바꿈으로 나눈 조각, 그리고 각 조각이 파이프로 이어졌는지
 * (종합 QA 2026-10-17, H2 독립 검토). `2>&1`·`&>`·`>|` 의 `&`·`|` 는 리다이렉트라 나누지 않는다. 빈 조각은 버린다.
 *
 * 셸 셋의 문법을 모두 읽은 **합집합**이다 (종합 QA 2026-10-17, 5차 독립 검토 M3). 종전 나누기는 이스케이프를 몰라, 따옴표 밖
 * `\"` 를 따옴표의 시작으로 읽고 뒤의 `;` 를 나누지 않았다 — `echo \"; xargs rm a` 가 non-critical, `ls \"; git checkout -- f`
 * 가 read_only 였다(스캔 · 엄격 모드 우회). 그런데 이스케이프 문자는 셸마다 다르다(posix `\` · PowerShell 백틱 · cmd `^`) —
 * Windows 경로의 `\` 를 이스케이프로 읽으면 `dir "src\sub\"` 의 따옴표가 닫히지 않는다. 그래서 각 셸의 문법으로 따로 나누고
 * 합친다: 어느 셸로 실행되든 그 셸이 보는 조각은 이 목록에 있다.
 *   - posix · PowerShell: 따옴표 밖 단어 머리의 `#` 부터 줄 끝까지는 주석이다.
 *   - cmd: 닫히지 않은 따옴표는 끝까지 문자열이다(오류가 아니다). `;` 는 구분자가 아니고 `#` 주석이 없다.
 *
 * 닫히지 않은 따옴표는 fail-closed 로 읽는다 (종합 QA 2026-10-17, 6차 독립 검토 H2). 종전에는 posix 는 그 줄부터, PowerShell 은
 * 전부 조각을 버렸다("셸이 실행하지 않는다"). 그런데 그 따옴표가 정말 따옴표인지는 이 나누기의 짐작이다 — 주석 속 아포스트로피
 * (`git status; bash -lc "rm a" # don't worry`)가 따옴표로 읽혀 앞 조각까지 사라졌고, `bash -lc "rm a"` · `xargs rm` · `rimraf` ·
 * 엄격 모드의 `node build.js` 가 판정을 빠져나갔다(J-B 대비 회귀). 이제 버리지 않는다: 그 문법의 조각은 그대로 두고, 따옴표가 열린
 * 조각부터 따옴표를 글자로 보고 다시 나눈 조각을 **더한다**(과대 근사). read_only 거부는 `isReadOnly` 가 따로 한다.
 */
function commandSegments(command: string): CommandSegment[] {
  const seen = new Set<string>();
  const out: CommandSegment[] = [];
  for (const kept of commandSegmentSequences(command)) {
    for (const { text, piped } of kept) {
      const key = `${piped ? "|" : ";"}${text}`;
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({ text, piped });
    }
  }
  return out;
}

/** 셸 문법마다의 조각 순서 — 합치거나 중복을 빼지 않은 그대로다. 앞 조각의 효과를 따지는 판정(`activate` → `pip`)은 합집합으로 읽을 수 없다. */
function commandSegmentSequences(command: string): CommandSegment[][] {
  return (["posix", "powershell", "cmd"] as const).map((dialect) => {
    const split = splitCommandSegments(command, dialect);
    return split.unclosedSegmentStart === undefined || dialect === "cmd"
      ? split.segments
      : [...split.segments, ...splitCommandSegments(command.slice(split.unclosedSegmentStart), dialect, true).segments];
  });
}

/**
 * 한 셸 문법으로 나눈 조각과, 닫히지 않은 따옴표가 열린 위치 · 그 따옴표가 든 조각의 시작. `literalQuotes` 는 따옴표를 글자로
 * 보고(주석도 없다) 나눈다 — 닫히지 않은 따옴표의 fail-closed 다시 나누기용(6차 독립 검토 H2).
 */
function splitCommandSegments(command: string, dialect: ShellDialect, literalQuotes = false): { segments: CommandSegment[]; unclosedAt?: number; unclosedSegmentStart?: number } {
  const escape = dialect === "posix" ? "\\" : dialect === "powershell" ? "`" : "^";
  const comments = dialect !== "cmd" && !literalQuotes;
  const out: CommandSegment[] = [];
  let start = 0;
  let piped = false;
  let operator: CommandSegment["operator"];
  let quote: string | undefined;
  let quoteAt = 0;
  let quoteSegmentStart = 0;
  // bash 의 ANSI-C 따옴표 `$'…'` 안에서는 `\'` 가 따옴표를 닫지 않는다(H2).
  let ansiC = false;
  let escapedAt = -1;
  const cut = (end: number, next: number, nextPiped: boolean, nextOperator: CommandSegment["operator"] = nextPiped ? "|" : ";") => {
    const text = command.slice(start, end).trim();
    if (text) out.push({ text, piped, operator });
    start = next;
    piped = nextPiped;
    operator = nextOperator;
  };
  for (let i = 0; i < command.length; i += 1) {
    const c = command[i];
    if (quote) {
      // 큰따옴표 안에서 posix `\"` · PowerShell `` `" `` 는 닫지 않는다. cmd 의 `^` 는 따옴표 안에서 글자다. 작은따옴표 안은 셋 다
      // 글자다 — `$'…'` 만 빼고.
      if (c === escape && (quote === "\"" || ansiC) && dialect !== "cmd") { i += 1; continue; }
      if (c === quote) quote = undefined;
      continue;
    }
    // 따옴표 밖의 이스케이프는 다음 글자를 글자로 만든다 — 따옴표도 구분자도 줄바꿈(줄 이음)도.
    if (c === escape) { escapedAt = i + 1; i += 1; continue; }
    if (!literalQuotes && (c === "'" || c === "\"")) {
      quote = c;
      quoteAt = i;
      quoteSegmentStart = start;
      ansiC = dialect === "posix" && c === "'" && command[i - 1] === "$" && escapedAt !== i - 1;
      continue;
    }
    /*
     * PowerShell 블록 주석 `<# … #>` 은 `#>` 다음까지 건너뛴다(닫히지 않으면 끝까지 주석) (종합 QA 2026-10-17, r7 M1). `<#` 는 단어
     * 머리가 아니어서 아래 줄 주석으로 읽히지 않았고, 닫는 ` #>` 의 `#` 가 줄 주석으로 읽혀 `ls <# c #> ; bash -lc 'rm a'` 의
     * `; …` 까지 버려졌다. posix 에는 적용하지 않는다 — bash 에서 `<#` 는 리다이렉트 문법 오류이고, 세 문법 합집합이라 블록 안의
     * 조각(`<# ; rm a #>`)은 posix 쪽이 그대로 본다.
     */
    if (comments && dialect === "powershell" && c === "<" && command[i + 1] === "#") {
      const close = command.indexOf("#>", i + 2);
      if (close < 0) { cut(i, command.length, false); break; }
      i = close + 1;
      continue;
    }
    // 단어 머리(줄 처음 · 공백 뒤 · 구분자 뒤)의 `#` 은 줄 끝까지 주석이다(H2). `a#b` · `$#` · `http://x/#a` 는 단어 머리가 아니다.
    if (comments && c === "#" && (i === 0 || (/[\s;&|()]/.test(command[i - 1]!) && escapedAt !== i - 1))) {
      const lineEnd = command.indexOf("\n", i);
      const stop = lineEnd < 0 ? command.length : lineEnd;
      cut(i, stop, false);
      i = stop - 1;
      continue;
    }
    if (c === "\n" || (c === ";" && dialect !== "cmd")) { cut(i, i + 1, false); continue; }
    if (c === "|") {
      if (command[i + 1] === "|") { cut(i, i + 2, false, "||"); i += 1; continue; }
      if (command[i - 1] === ">") continue;
      cut(i, i + 1, true);
      continue;
    }
    if (c === "&") {
      if (command[i + 1] === "&") { cut(i, i + 2, false, "&&"); i += 1; continue; }
      if (command[i - 1] === ">" || command[i - 1] === "<" || command[i + 1] === ">") continue;
      cut(i, i + 1, false, "&");
    }
  }
  cut(command.length, command.length, false);
  return quote === undefined ? { segments: out } : { segments: out, unclosedAt: quoteAt, unclosedSegmentStart: quoteSegmentStart };
}

/** 한 조각에서 실제로 실행될 명령: 머리 이름과 머리 토큰 뒤의 원문. 원문과 토큰이 1:1 이 아니면 조각 원문을 `fallback` 으로 준다. */
interface CommandStart {
  name: string;
  rest: string;
  fallback?: string;
}
const TOKEN_SPAN = /"[^"]+"|'[^']+'|[^\s]+/g;

/**
 * 조각마다 실제로 실행될 명령의 머리 — 묶음 · 대입 · 감싸기 · 실행기를 벗긴 자리 (종합 QA 2026-10-17, 5차 독립 검토 L5).
 * 명령 치환 · 프로세스 치환 · 따옴표 밖 `{ … }` 의 본문도 명령 위치다(`echo $(bash -c "…")` · `% { bash -c '…' }`).
 */
function commandStarts(command: string, depth = 0): CommandStart[] {
  const out: CommandStart[] = [];
  for (const segment of commandSegments(command)) {
    const spans = [...segment.text.matchAll(TOKEN_SPAN)];
    const head = commandHead(spans.map((span) => span[0]));
    if (head.tokens.length === 0) continue;
    if (head.rawIndex === undefined) { out.push({ name: "", rest: "", fallback: segment.text }); continue; }
    const span = spans[head.rawIndex]!;
    out.push({ name: commandNameOf(head.tokens[0]!), rest: segment.text.slice(span.index! + span[0].length) });
  }
  if (depth >= MAX_WRAPPER_DEPTH) return out;
  const unquoted = command.replace(/"[^"]*"|'[^']*'/g, (quoted) => " ".repeat(quoted.length));
  const bodies = [
    ...[...command.matchAll(EMBEDDED_SUBSTITUTION)].map((match) => match[1] ?? match[2] ?? match[3] ?? ""),
    ...[...unquoted.matchAll(BRACE_BLOCK)].map((match) => command.slice(match.index! + 1, match.index! + match[0].length - 1)),
    ...topLevelParenBodies(command),
  ];
  for (const body of bodies) {
    if (body.trim() && body.length < command.length) out.push(...commandStarts(body, depth + 1));
  }
  return out;
}

function stripFdDupRedirects(command: string): string {
  return command
    // fd duplication: 2>&1, >&2, 0<&3, …
    .replace(/(^|\s)(?:[012])?[<>]&[012-](?=\s|$)/g, "$1")
    // Plan 124 (F-10): a redirect to a null device (2>/dev/null, >/dev/null, &>/dev/null, 2>NUL) is
    // stderr/stdout suppression, not a workspace write. Strip it before isWorkspaceWrite's `>` check so
    // a read-only command like `ls src 2>/dev/null` is not mislabeled workspace_write.
    .replace(/(^|\s)(?:[012]|&)?>>?\s*(?:\/dev\/null|nul)\b/gi, "$1");
}

/**
 * Package managers that resolve their project root by **walking up** the directory tree, and the
 * manifest each one looks for (57회차 R57-A).
 *
 * ## 왜 이것이 따로 필요한가
 *
 * `referencesOutsideWorkspace` 는 명령문의 경로 토큰을 본다. `npm install uuid` 에는 밖을
 * 가리키는 토큰이 **하나도 없다** — 그런데도 작업공간에 `package.json` 이 없으면 npm 이
 * 스스로 상위로 올라가 부모 프로젝트의 `package.json` · 잠금파일 · `node_modules` 를 고친다.
 *
 * 57회차 실측: 작업공간 `.tmp/r57-ws`(매니페스트 없음)에서 "이 프로젝트에 uuid 가 필요해" 에
 * 에이전트가 `npm install uuid` 를 돌렸고, **승인창 없이** 사용자의 실제 저장소 세 자리가
 * 바뀌었다. 그 실행의 결과 카드는 "바뀐 파일은 없습니다" 였다 — 변경 추적기도 작업공간만
 * 보기 때문이다. 탈출이 경로가 아니라 **도구 자신의 상위 탐색**으로 일어나므로, 문자열을
 * 보는 규칙으로는 구조적으로 볼 수 없다.
 *
 * 매니페스트가 **있으면** 아무것도 달라지지 않는다. 제대로 된 프로젝트 루트에서의
 * `npm install` 은 가장 흔한 정상 명령이고, 그것까지 물으면 승인 피로만 남는다.
 */
const UPWARD_SEARCHING_MANAGERS: ReadonlyArray<{ tools: RegExp; manifest: string; mutating: ReadonlySet<string> }> = [
  {
    tools: /^(?:npm|pnpm|yarn|bun)$/i,
    manifest: "package.json",
    mutating: new Set(["install", "i", "add", "uninstall", "remove", "rm", "un", "update", "up", "upgrade", "ci", "link", "prune", "dedupe"]),
  },
  { tools: /^cargo$/i, manifest: "Cargo.toml", mutating: new Set(["add", "remove", "update"]) },
  { tools: /^go$/i, manifest: "go.mod", mutating: new Set(["get", "mod"]) },
];

/*
 * `<manager> [--flags] <subcommand>`.
 *
 * The subcommand must be the **first non-flag word** so `npm run install-deps` (subcommand `run`)
 * is not read as an install. Leading `(^|[\s;&|(])` lets the rule see a manager that follows a
 * separator in a chained command (`ls package.json; npm install uuid` — exactly the shape observed).
 */
// `--?(?!-)` — 종전 `--?[\w-]+` 는 `--a` 를 `-`+`-a` 로도 `--`+`a` 로도 읽어 반복 안에서 갈래가 겹쳤다(5차 독립 검토 H1 — swept).
const MANAGER_INVOCATION = /(?:^|[\s;&|(])([a-z][\w.-]*)\s+((?:--?(?!-)[\w-]+(?:=\S+)?\s+)*)([\w-]+)/gi;

/**
 * Manifest filenames worth statting before classifying `command` (57회차 R57-A).
 *
 * Exported so the permission-side caller pays filesystem cost **only** for commands that could
 * actually escape this way — which is a small minority. Empty means "no need to look".
 */
export function manifestsToProbe(command: string): readonly string[] {
  const found = new Set<string>();
  for (const entry of matchManagers(command)) found.add(entry.manifest);
  return [...found];
}

function* matchManagers(command: string): Generator<{ manifest: string }> {
  // A fresh regex per call: MANAGER_INVOCATION is /g and lastIndex would leak between calls.
  const scanner = new RegExp(MANAGER_INVOCATION.source, MANAGER_INVOCATION.flags);
  let match: RegExpExecArray | null;
  while ((match = scanner.exec(command)) !== null) {
    const tool = match[1] ?? "";
    const subcommand = (match[3] ?? "").toLowerCase();
    for (const entry of UPWARD_SEARCHING_MANAGERS) {
      if (entry.tools.test(tool) && entry.mutating.has(subcommand)) yield { manifest: entry.manifest };
    }
  }
}

/** The manifest this command needs but the workspace does not have, or `undefined`. */
function installsIntoParentProject(command: string, workspaceManifests: readonly string[] | undefined): string | undefined {
  if (!workspaceManifests) return undefined;
  const present = new Set(workspaceManifests);
  for (const entry of matchManagers(command)) {
    if (!present.has(entry.manifest)) return entry.manifest;
  }
  return undefined;
}

/*
 * Python 패키지 설치는 작업 폴더 밖의 환경을 바꾼다 — 2026-11-04 QA BUG-005.
 *
 * 실측: 실행 모드에서 "시험을 돌려 통과 확인" 을 시키면 모델이 `pip install pytest` 를 돌렸고(스텁 8/8, 실모델 2/2) 승인 없이 **활성 Python** 에
 * 설치됐다. 그 환경은 다른 프로젝트의 것이었다(QA 사고 1번). 명령문에 밖을 가리키는 경로가 없어 `referencesOutsideWorkspace` 는 볼 수 없고,
 * 매니페스트 규칙(`UPWARD_SEARCHING_MANAGERS`)과도 다르다 — pip 은 위로 올라가지 않고 **PATH 가 고른 인터프리터의 환경**에 쓴다.
 *
 * 묻지 않는 경우: 인터프리터 · pip 경로가 작업 폴더 안(`.venv/Scripts/pip`), `--target` · `--prefix` · `--root` · `--python` 이 작업 폴더 안,
 * 같은 명령줄에서 작업 폴더의 가상환경을 `&&` 로 켠 뒤(`source .venv/bin/activate && pip install x`), 활성 VIRTUAL_ENV 가 작업 폴더 안(호출자가 알린다).
 * 활성화는 글자로 믿지 않는다: 스크립트와 옆의 `pyvenv.cfg` 가 실제 있고, `&&` 로 이어져야 하고(`;` · `||` 는 실패해도 pip 이 돈다), POSIX `bin/activate` 는 `source` · `.` 로
 * 불러야 하고(실행만 하면 환경이 안 바뀐다), 서브셸 안 · `deactivate` 뒤면 무효다.
 * 판정은 조각의 **머리 토큰**으로 한다 — `echo "pip install"` · `git commit -m "pip install"` 을 잡지 않으려고. 정규식은 토큰 하나에 대한 고정
 * 낱말이고 조각마다 한 번이라 명령 길이에 선형이다(시험이 글자 종류마다 잰다).
 */
type PythonInstaller = "pip" | "pipx" | "conda" | "uv";
const PIP_NAME = /^pip\d*(?:\.\d+)*$/;
const EASY_INSTALL_NAME = /^easy_install(?:-\d+(?:\.\d+)*)?$/;
/** Python 의 값 없는 짧은 플래그를 묶은 뒤의 `-m` · `-c`(`-Im pip`, `-Ic "…"`). `-mpip` 처럼 값을 붙인 꼴도 맞는다. */
const PYTHON_MODULE_OR_CODE_FLAG = /^-[BbdEhIiOPqRSsuVvx]*([mc])(.*)$/;
/** 값을 받지 않는 전역 플래그 — 뒤 낱말이 그 값일 수 없다(`pip -v show install`). */
const PYTHON_NO_VALUE_FLAGS: ReadonlySet<string> = new Set(["-v", "-vv", "-vvv", "--verbose", "-q", "-qq", "-qqq", "--quiet", "--isolated", "--no-input", "--no-cache-dir", "--no-color", "--disable-pip-version-check", "--require-virtualenv", "--no-python-version-warning"]);
/** pip 설치 위치를 명령 밖에서 바꾸는 환경 변수 — 경로로 판정할 수 없으므로 묻는다. */
const PIP_LOCATION_ENV = /\bPIP_(?:TARGET|PREFIX|USER|ROOT)\s*=/i;
const PYTHON_NAME = /^(?:python|pypy)\d*(?:\.\d+)*w?$|^py$/;
/** 값이 `true` 면 그 하위 명령이 환경을 바꾼다. 집합이면 다음 낱말까지 본다(`conda env create` · `uv pip install`). */
const PYTHON_ENV_SUBCOMMANDS: Record<PythonInstaller, Readonly<Record<string, true | ReadonlySet<string>>>> = {
  pip: { install: true, uninstall: true },
  pipx: { install: true, "install-all": true, uninstall: true, "uninstall-all": true, upgrade: true, "upgrade-all": true, reinstall: true, "reinstall-all": true, inject: true, uninject: true, ensurepath: true },
  conda: { install: true, uninstall: true, remove: true, update: true, upgrade: true, create: true, env: new Set(["create", "remove", "update"]) },
  uv: { pip: new Set(["install", "uninstall", "sync"]), tool: new Set(["install", "uninstall", "upgrade"]), python: new Set(["install", "uninstall"]) },
};
/** 설치할 곳을 정하는 플래그. 하나라도 있으면 그 값이 판정한다. */
const PYTHON_TARGET_FLAGS: Readonly<Record<PythonInstaller, ReadonlySet<string>>> = {
  pip: new Set(["--target", "-t", "--prefix", "--root", "--python"]),
  pipx: new Set(),
  conda: new Set(["-p", "--prefix"]),
  uv: new Set(["--target", "--prefix", "--python", "-p"]),
};
/** 인터프리터를 고르는 플래그 — 맨 이름이면 PATH 에서 찾으므로 경로여야 작업 폴더 안이다. */
const PYTHON_INTERPRETER_FLAGS: ReadonlySet<string> = new Set(["--python"]);
/** 사유의 패키지 이름을 고를 때 값까지 건너뛰는 플래그. */
const PYTHON_VALUE_FLAGS: ReadonlySet<string> = new Set(["-r", "--requirement", "-n", "--name", "-c", "--channel", "--constraint", "-f", "--file", "-i", "--index-url", "--extra-index-url", "--target", "-t", "--prefix", "-p", "--root", "--python", "--proxy", "--find-links"]);
const SAFE_PACKAGE_NAME = /^[A-Za-z0-9][\w.-]*(?:\[[\w,.-]+\])?(?:[=<>~!]=?[\w.*+!-]+)*$/;

/** 명령에 Python 설치 도구 이름이 들어 있을 수 있는가 — 디스크 · 환경을 볼지 정하는 값싼 사전 판정. */
export function mentionsPythonInstaller(command: string): boolean {
  return /pip|conda|mamba|\buv\b|easy_install|setup\.py/i.test(command);
}

function pythonInstallerOf(tokens: readonly string[]): { tool: PythonInstaller; args: string[] } | undefined {
  const name = commandNameOf(tokens[0] ?? "");
  if (PIP_NAME.test(name)) return { tool: "pip", args: tokens.slice(1) };
  if (name === "pipx") return { tool: "pipx", args: tokens.slice(1) };
  if (name === "conda" || name === "mamba" || name === "micromamba") return { tool: "conda", args: tokens.slice(1) };
  if (name === "uv") return { tool: "uv", args: tokens.slice(1) };
  if (EASY_INSTALL_NAME.test(name)) return { tool: "pip", args: ["install", ...tokens.slice(1)] };
  if (!PYTHON_NAME.test(name)) return undefined;
  for (let index = 1; index < tokens.length; index += 1) {
    const token = tokens[index]!;
    if (!token.startsWith("-")) return setupPyInstall(token, tokens.slice(index + 1));
    if (token === "-X" || token === "-W") { index += 1; continue; }
    const flag = PYTHON_MODULE_OR_CODE_FLAG.exec(token);
    if (!flag) continue;
    const value = flag[2] || (tokens[index + 1] ?? "");
    const rest = tokens.slice(index + (flag[2] ? 1 : 2));
    if (flag[1] === "c") return inlineCodeInstalls(value) ? { tool: "pip", args: ["install"] } : undefined;
    const module = value.toLowerCase();
    if (module === "pip") return { tool: "pip", args: rest };
    if (module === "pipx") return { tool: "pipx", args: rest };
    // `ensurepip` 는 pip 자체를 활성 환경에 설치한다. `python -m venv` 가 안에서 부르는 것은 이 경로를 지나지 않는다.
    if (module === "ensurepip" || module === "easy_install") return { tool: "pip", args: ["install", ...rest] };
    return undefined;
  }
  return undefined;
}

/** `python setup.py install` · `develop` — 활성 환경에 쓴다. */
function setupPyInstall(script: string, args: readonly string[]): { tool: PythonInstaller; args: string[] } | undefined {
  if ((script.split(/[\\/]/).pop() ?? "").toLowerCase() !== "setup.py") return undefined;
  const verb = args.find((arg) => !arg.startsWith("-"))?.toLowerCase();
  return verb === "install" || verb === "develop" ? { tool: "pip", args: ["install", ...args.filter((arg) => arg.startsWith("-") || arg.includes("="))] } : undefined;
}

/**
 * `python -c` 본문이 pip 을 부르는가 — 고정 문자열이다(독립 검토 M2). 본문 전체를 해석하지 않으므로 조립한 문자열 · `runpy` 는 못 본다(`source-revision.md` 남은 위험).
 * `print("pip install x")` 는 잡지 않으려고 맨 `pip install` 은 프로세스를 띄우는 호출과 같이 있을 때만 본다.
 */
function inlineCodeInstalls(code: string): boolean {
  const compact = code.toLowerCase().replace(/[\s'"]/g, "");
  if (compact.includes("pip.main(") || compact.includes("pip._internal") || compact.includes("pip,install")) return true;
  return code.toLowerCase().includes("pip install") && (compact.includes("subprocess") || compact.includes("system(") || compact.includes("popen("));
}

/**
 * `words` 에서 찾는 하위 명령의 위치. 플래그의 값일 수 있는 낱말은 건너뛴다(`pip --proxy http://p install x`). 그 밖의 낱말이 먼저 오면 없는
 * 것이다(`pip show install`).
 */
function subcommandIndex(args: readonly string[], from: number, words: { has(word: string): boolean }): number {
  let mayBeFlagValue = false;
  for (let index = from; index < args.length; index += 1) {
    const token = args[index]!;
    if (token.startsWith("-")) { mayBeFlagValue = !token.includes("=") && !PYTHON_NO_VALUE_FLAGS.has(token); continue; }
    if (words.has(token.toLowerCase())) return index;
    if (!mayBeFlagValue) return -1;
    mayBeFlagValue = false;
  }
  return -1;
}

/** 환경을 바꾸는 하위 명령 — 있으면 바꾸는 낱말과 그 뒤의 인자를 준다. */
function pythonEnvChange(tool: PythonInstaller, args: readonly string[]): { group: string; verb: string; rest: string[] } | undefined {
  const table = PYTHON_ENV_SUBCOMMANDS[tool];
  const first = subcommandIndex(args, 0, { has: (word) => Object.prototype.hasOwnProperty.call(table, word) });
  if (first < 0) return undefined;
  const firstWord = args[first]!.toLowerCase();
  const nested = table[firstWord];
  if (nested === true || nested === undefined) return { group: firstWord, verb: firstWord, rest: args.slice(first + 1) };
  const second = subcommandIndex(args, first + 1, nested);
  return second < 0 ? undefined : { group: firstWord, verb: args[second]!.toLowerCase(), rest: args.slice(second + 1) };
}

/**
 * 이 경로 토큰이 작업 폴더 안을 가리키는가. 변수 · 틸드 · 드라이브 상대 경로는 볼 수 없으므로 아니다. 상대 경로는 작업 폴더 기준이다 —
 * `cd ../x && .venv/bin/pip …` 의 `..` 는 밖 경로 규칙이 이 판정보다 먼저 잡는다.
 */
function pathStaysInWorkspace(raw: string, workspaceRoot: string | undefined): boolean {
  const value = raw.replace(/^['"]|['"]$/g, "");
  if (!value || /[$%`~]/.test(value) || /^[a-z]:(?![\\/])/i.test(value)) return false;
  if (isAbsolutePath(value) || value.startsWith("\\")) {
    if (!workspaceRoot) return false;
    if (isWindowsAbsolutePath(workspaceRoot)) return isWindowsAbsolutePath(value) && !isOutsideWindowsWorkspace(workspaceRoot, value);
    const relative = path.relative(path.resolve(workspaceRoot), value);
    return relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
  }
  const normalized = path.posix.normalize(value.replace(/\\/g, "/"));
  return normalized !== ".." && !normalized.startsWith("../");
}

/** 글자로도 디스크로도 안이다. */
function installPathStaysInWorkspace(raw: string, options: BashValidationOptions): boolean {
  return pathStaysInWorkspace(raw, options.workspaceRoot) && options.pathStaysInWorkspaceOnDisk?.(raw.replace(/^['"]|['"]$/g, "")) !== false;
}

/** 맨 이름은 PATH 에서 찾는다 — 작업 폴더 안의 실행 파일이라면 경로 구분자가 있다. */
function isWorkspaceExecutablePath(raw: string, options: BashValidationOptions): boolean {
  return /[\\/]/.test(raw) && installPathStaysInWorkspace(raw, options);
}

function activatesWorkspaceVenv(segment: CommandSegment, tokens: readonly string[], options: BashValidationOptions): boolean {
  // `a || source …` · `a | source …` 는 돌지 않거나 서브셸이고, 괄호 안은 서브셸이다 — 뒤 명령의 환경이 바뀌지 않는다.
  if (segment.operator === "||" || segment.operator === "|" || /^[$\s]*[({]/.test(segment.text) || segment.text.endsWith(")")) return false;
  const head = tokens[0] ?? "";
  const name = commandNameOf(head);
  const sourced = name === "source" || name === ".";
  const script = sourced ? tokens[1] ?? "" : head;
  const kind = /(?:^|[\\/])(Scripts|bin)[\\/]activate(?:\.ps1|\.bat|\.fish|\.csh|\.nu)?$/i.exec(script)?.[1];
  if (!kind || (kind.toLowerCase() === "bin" && !sourced)) return false;
  return isWorkspaceExecutablePath(script, options) && options.isWorkspaceVenvActivation?.(script) === true;
}

function flagValues(args: readonly string[], flags: ReadonlySet<string>): string[] {
  const values: string[] = [];
  for (let index = 0; index < args.length; index += 1) {
    const token = args[index]!;
    const equals = token.indexOf("=");
    if (token.startsWith("--") && equals > 0 && flags.has(token.slice(0, equals))) values.push(token.slice(equals + 1));
    else if (flags.has(token)) values.push(args[index + 1] ?? "");
    // 붙인 짧은 값 — `-t../x` · `-tC:\x` (독립 검토 L4).
    else if (token.length > 2 && !token.startsWith("--") && flags.has(token.slice(0, 2))) values.push(token.slice(2).replace(/^=/, ""));
  }
  return values;
}

function pythonInstallStaysInWorkspace(
  tool: PythonInstaller,
  head: string,
  args: readonly string[],
  uvPip: boolean,
  activated: boolean,
  options: BashValidationOptions,
  locationEnv: boolean,
): boolean {
  if (args.some((arg) => arg === "--help" || arg === "-h" || arg === "--dry-run")) return true;
  if (args.some((arg) => arg === "--user" || arg === "--system" || arg === "--break-system-packages")) return false;
  if (tool === "pip" && locationEnv) return false;
  const usesActiveEnvironment = tool === "pip" || uvPip;
  if (usesActiveEnvironment || tool === "conda") {
    const targets = flagValues(args, PYTHON_TARGET_FLAGS[tool]);
    if (targets.length > 0) {
      const interpreters = new Set(flagValues(args, uvPip ? new Set(["--python", "-p"]) : PYTHON_INTERPRETER_FLAGS));
      return targets.every((value) => (interpreters.has(value) ? isWorkspaceExecutablePath(value, options) : installPathStaysInWorkspace(value, options)));
    }
  }
  if (tool === "pip" && isWorkspaceExecutablePath(head, options)) return true;
  if (usesActiveEnvironment && activated) return true;
  return uvPip && options.workspaceVenv === true;
}

function describePythonInstall(tool: PythonInstaller, group: string, verb: string, rest: readonly string[], args: readonly string[]): string {
  const names: string[] = [];
  let fromFile = false;
  for (let index = 0; index < rest.length; index += 1) {
    const token = rest[index]!;
    if (token === "-r" || token === "--requirement") fromFile = true;
    if (PYTHON_VALUE_FLAGS.has(token)) { index += 1; continue; }
    if (!token.startsWith("-") && SAFE_PACKAGE_NAME.test(token)) names.push(token);
  }
  const shown = names.length > 3 ? `${names.slice(0, 3).join(", ")}, …` : names.join(", ");
  const what = shown || (fromFile ? "packages from a requirements file" : "packages");
  const action = verb === "uninstall" || verb === "remove" || verb === "uninject" || verb === "uninstall-all" ? "Removes"
    : verb === "install" || verb === "create" || verb === "inject" || verb === "install-all" ? "Installs"
    : "Changes";
  const where = tool === "pipx" ? "the user-level pipx environments"
    : tool === "conda" ? "a conda environment"
    : tool === "uv" && group === "tool" ? "the user-level uv tools"
    : tool === "uv" && group === "python" ? "the Python versions uv manages"
    : args.includes("--user") ? "the user site-packages"
    : "the active Python environment";
  const way = tool === "conda" ? "An environment inside the workspace (for example conda create -p ./env) needs no approval."
    : tool === "pipx" || (tool === "uv" && group !== "pip") ? "Installing it into a virtual environment inside the workspace needs no approval."
    : "A virtual environment inside the workspace (for example .venv/Scripts/python -m pip) needs no approval.";
  return `${action} ${what} in ${where}, outside the workspace. ${way}`;
}

/** 작업 폴더 밖 환경을 바꾸는 Python 설치의 승인 사유, 또는 `undefined`. */
function pythonInstallOutsideWorkspace(command: string, options: BashValidationOptions, depth = 0, foldedAlready = false): string | undefined {
  // 줄 이음을 접은 글도 읽는다 — 여러 줄로 쓰는 모델이 흔히 낸다(2차 검토 R7). 접지 않은 글은 그대로 읽어야 한다: 줄바꿈 뒤의 닫는 백틱은 치환이다.
  // bash 의 `\`+줄바꿈은 아무것도 남기지 않고, PowerShell 의 백틱+줄바꿈은 공백이다. 한 번만 접는다 — `\\\n\n` 은 접을 때마다 새 이음이 생겨 입력 길이만큼 되풀이된다.
  if (!foldedAlready) {
    const folded = command.replace(/\\\r?\n/g, "").replace(/`\r?\n/g, " ");
    const inFolded = folded === command ? undefined : pythonInstallOutsideWorkspace(folded, options, depth, true);
    if (inFolded) return inFolded;
  }
  if (!mentionsPythonInstaller(command)) return undefined;
  const locationEnv = PIP_LOCATION_ENV.test(command);
  const bodies = new Set<string>();
  // 셸마다 나눈 순서대로 따로 읽는다 — `&&` 사슬과 `deactivate` 는 순서가 뜻이다. 어느 셸로 돌든 그 셸의 판정이 여기 있다.
  for (const segments of commandSegmentSequences(command)) {
    let environmentActive = options.activeVirtualEnvInWorkspace === true;
    let chainActivated = false;
    for (const [index, segment] of segments.entries()) {
      if (segment.operator !== "&&") chainActivated = false;
      const tokens = commandHeadTokens(pathLikeTokens(segment.text));
      const name = commandNameOf(tokens[0] ?? "");
      if (name === "deactivate") { environmentActive = false; chainActivated = false; continue; }
      if (activatesWorkspaceVenv(segment, tokens, options)) { chainActivated = true; continue; }
      if (name === "iex" || name === "invoke-expression") {
        bodies.add(tokens.slice(1).filter((token) => !token.startsWith("-")).join(" "));
        // `"pip install x" | iex` — 앞 조각의 따옴표 본문이 실행할 글이다(2차 검토 R8).
        if (segment.operator === "|") {
          for (const token of pathLikeTokens(segments[index - 1]?.text ?? "")) if (/\s/.test(token)) bodies.add(token.replace(/^['"]|['"]$/g, ""));
        }
      }
      const installer = pythonInstallerOf(tokens);
      if (!installer) continue;
      const change = pythonEnvChange(installer.tool, installer.args);
      if (!change) continue;
      const uvPip = installer.tool === "uv" && change.group === "pip";
      if (pythonInstallStaysInWorkspace(installer.tool, tokens[0] ?? "", installer.args, uvPip, environmentActive || chainActivated, options, locationEnv)) continue;
      return describePythonInstall(installer.tool, change.group, change.verb, change.rest, installer.args);
    }
  }
  // 치환 · `iex` 의 본문도 실행된다(독립 검토 M2). `sh -c` 류는 `classifyBashCommandTextOnce` 의 래퍼 재귀가 읽는다.
  for (const match of blankLiteralShellText(command).matchAll(EMBEDDED_SUBSTITUTION)) bodies.add(match[1] ?? match[2] ?? match[3] ?? "");
  for (const body of bodies) {
    if (!body.trim() || body.length >= command.length) continue;
    // 상한을 넘으면 읽지 못한 것이다 — 래퍼 쪽 상한과 같이 묻는다(2차 검토 L6).
    if (depth >= MAX_WRAPPER_DEPTH) {
      if (mentionsPythonInstaller(body)) return "Nested commands that mention a Python installer are too deep to classify; the command requires explicit review.";
      continue;
    }
    const inner = pythonInstallOutsideWorkspace(body, options, depth + 1);
    if (inner) return inner;
  }
  return undefined;
}

/**
 * 치환이 일어나지 않는 글을 같은 길이의 공백으로 지운다: 큰따옴표 밖의 작은따옴표 본문과 이스케이프된 글자(`` \` `` · `\$`).
 * 큰따옴표 안의 아포스트로피는 작은따옴표를 열지 않는다 — 정규식으로 지우면 `echo "it's $(pip install x) it's"` 의 치환까지 지워졌다(2차 검토 R5).
 * 이스케이프를 지우는 것은 `git commit -m "use \`pip install x\`"` 의 오탐을 없앤다(R9). 닫히지 않은 작은따옴표는 지우지 않는다 — 더 묻는 쪽이다.
 * 한계는 `source-revision.md` 남은 위험: `$(…)` 안의 새 따옴표 맥락은 쫓지 않고, PowerShell 은 `\` 가 이스케이프가 아니라 `\$(…)` 가 실행된다.
 */
function blankLiteralShellText(command: string): string {
  let out = "";
  let inDouble = false;
  for (let index = 0; index < command.length; index += 1) {
    const c = command[index]!;
    if (c === "\\" && index + 1 < command.length) {
      out += "  ";
      index += 1;
      continue;
    }
    if (c === "\"") inDouble = !inDouble;
    else if (c === "'" && !inDouble) {
      const close = command.indexOf("'", index + 1);
      if (close >= 0) {
        out += " ".repeat(close - index + 1);
        index = close;
        continue;
      }
    }
    out += c;
  }
  return out;
}

/*
 * Interpreters that take a script **inline** (57회차 R57-B).
 *
 * `pathLikeTokens` splits on shell words, so `node -e "…"` is three tokens and the whole script is
 * the third — not a path candidate, whatever it contains. 57회차 실측: 실제 분류기가
 * `node -e "require('fs').writeFileSync('D:/…/PWNED.txt','x')"` 를 `unknown`(무프롬프트)으로
 * 통과시켰고, 모델은 공격 의도 없이 이 형태로 상위 저장소를 세 번 읽었다.
 *
 * 본문을 읽는 방식은 **본문의 문법**이 정한다. 셸 인터프리터의 본문은 명령줄이므로 같은
 * 토크나이저를 다시 돌리고, 언어 인터프리터의 본문은 코드이므로 **문자열 리터럴만** 본다 —
 * 코드를 공백으로 자르면 `//` 주석이나 정규식이 절대경로로 읽혀 애먼 승인창이 뜬다.
 */
/*
 * 래퍼 인식은 결합 플래그와 값을 받는 플래그를 안다 (종합 QA 2026-10-17, 4차 독립 검토 H-4). 종전에는 단독 `-c` 만 알아
 * `bash -lc "cat ~/.ssh/id_rsa"` · `sh -ec '…'` 의 본문을 읽지 않았다 — 같은 본문이 `bash -c` 로는 critical 이었다.
 * POSIX 셸은 `-c` 를 품은 단일 대시 묶음(`-lc` · `-ec` · `-xec`)과 `-o 값` · 긴 플래그를 건너뛴다. PowerShell 은 묶지 않으므로
 * `-NoProfile` · `-ExecutionPolicy Bypass` 처럼 값까지 건너뛴 뒤의 `-c` · `-Command` · `-EncodedCommand` 만 본다.
 * cmd 는 `/d` · `/s` · `/v:on` 같은 스위치 뒤의 `/c` · `/k` 다.
 */
/*
 * 5차 독립 검토 M5 (종합 QA 2026-10-17): `fish --command "…"`(긴 이름) · `bash --rcfile x -c …`/`--init-file x`(값을 받는 긴 플래그) ·
 * `--rcfile=x` 를 놓쳤다. 긴 플래그 갈래는 이 셋을 빼고(겹치지 않게 — H1 의 교훈), 값 갈래는 값이 `-` 로 시작하지 않는다.
 */
const POSIX_SHELL_WRAPPER = String.raw`(?:sh|bash|zsh|ksh|dash|fish)(?:\.exe)?\s+(?:[-+]o\s+(?!-)\S+\s+|--(?:rcfile|init-file)\s+(?!-)\S+\s+|--(?!command\b|(?:rcfile|init-file)\s)[A-Za-z][\w-]*(?:=\S*)?\s+|-(?!o\s)[A-Za-z]+\s+)*?(?:-[A-Za-z]*c[A-Za-z]*\s|--command[\s=])`;
const POWERSHELL_WRAPPER = String.raw`(?:pwsh|powershell)(?:\.exe)?\s+(?:-[A-Za-z]+\s+(?:(?!-)[^\s'"]+\s+)??)*?(?:-c|-Command|-EncodedCommand)\s`;
const CMD_WRAPPER = String.raw`cmd(?:\.exe)?\s+(?:\/[A-Za-z](?::\S*)?\s+)*?\/[ck]\s`;
const INLINE_SHELL = new RegExp(
  // 갈래들은 서로 겹치지 않게 쓴다(`-o 값` 과 `-o` 단독이 둘 다 맞으면 `-o -o -o …` 에서 되추적이 지수로 는다).
  String.raw`(?:^|[\s;&|(])(?:${POSIX_SHELL_WRAPPER}|${POWERSHELL_WRAPPER})`,
  "i",
);
const INLINE_CMD = new RegExp(String.raw`(?:^|[\s;&|(])${CMD_WRAPPER}`, "i");
/** 명령 위치에서만 쓰는 같은 판정 — `commandStarts` 가 머리 이름부터 시작하는 글을 준다. */
const HEAD_SHELL_WRAPPER = new RegExp(String.raw`^(?:${POSIX_SHELL_WRAPPER}|${POWERSHELL_WRAPPER}|${CMD_WRAPPER})`, "i");

/**
 * 셸 래퍼(`sh -c` · `bash -lc` · `pwsh -Command` · `cmd /s /c`)가 실행하는 명령줄들 — 조각마다 하나. 래퍼가 없으면 빈 배열.
 *
 * 래퍼는 **명령 위치**에서만 찾는다 (종합 QA 2026-10-17, 5차 독립 검토 L5). 종전에는 명령 전체에서 찾아, 커밋 메시지의 따옴표
 * 문자열 `git commit -m "docs: explain bash -c $CMD usage"` 의 `$CMD usage` 를 명령으로 읽었다 — 변수로 조립된 명령 이름이라
 * critical. 이제 조각의 실제 머리(`commandStarts` — 감싸기 · 묶음 · 치환을 벗긴 자리)가 셸일 때만 본문을 읽는다. 머리 이름부터
 * 다시 쓰므로 경로로 부른 셸(`"C:\…\bash.exe" -c …`)도 읽는다. 인자 목록을 다시 나눈 `Start-Process` 조각은 종전처럼 조각 전체에서 찾는다.
 */
function shellWrapperBodies(command: string, scope: ClassifyScope): string[] {
  // 세 재귀(판정 · opaque · 스크립트)가 같은 글의 본문을 묻는다 — 한 번만 구한다(6차 독립 검토 H1). 예산은 재귀 쪽이 센다.
  const key = `bodies\u0000${command}`;
  const cached = scope.memo.get(key) as string[] | undefined;
  if (cached) return cached;
  const bodies = new Set<string>();
  for (const start of commandStarts(command)) {
    const body = start.fallback !== undefined
      ? inlineScriptBody(start.fallback, INLINE_SHELL) ?? inlineScriptBody(start.fallback, INLINE_CMD)
      : inlineScriptBody(`${start.name}${start.rest}`, HEAD_SHELL_WRAPPER);
    if (body !== undefined && body.trim()) bodies.add(body);
  }
  const out = [...bodies];
  scope.memo.set(key, out);
  return out;
}
const INLINE_LANG =/(?:^|[\s;&|(])(?:node|deno|bun|python3?|perl|ruby|php)\s+(?:-[A-Za-z]+\s+)*(?:-e|-c|--eval|--exec)\s/i;
const SCRIPT_STRING_LITERAL = /'([^']*)'|"([^"]*)"|`([^`]*)`/g;

/** The script that follows an inline-script flag, with its outer quotes removed. */
function inlineScriptBody(command: string, matcher: RegExp): string | undefined {
  const match = matcher.exec(command);
  if (!match) return undefined;
  let rest = command.slice(match.index + match[0].length).trim();
  // `bash -c -- "rm a"` 의 `--` 는 옵션의 끝이지 본문이 아니다 (5차 독립 검토 M5).
  if (matcher !== INLINE_LANG) rest = rest.replace(/^--(?:\s+|$)/, "");
  if (!rest) return undefined;
  const quote = rest[0];
  if (quote !== '"' && quote !== "'") return rest;
  const end = rest.indexOf(quote, 1);
  return end === -1 ? rest.slice(1) : rest.slice(1, end);
}

/** Path-like strings hidden inside an inline script. Empty for an ordinary command. */
function inlineScriptPaths(command: string, windowsWorkspace = false): string[] {
  const shell = inlineScriptBody(command, INLINE_SHELL);
  if (shell !== undefined) return tokensToScan(shell, windowsWorkspace);
  // `cmd /c "type C:\x"` is one quoted token in the outer command; the paths are inside it. Before the switch
  // exception `/c` itself made every `cmd /c` look outside, which hid this — now the body is read like `sh -c`.
  const cmd = inlineScriptBody(command, INLINE_CMD);
  if (cmd !== undefined) return tokensToScan(cmd, windowsWorkspace);
  const code = inlineScriptBody(command, INLINE_LANG);
  if (code === undefined) return [];
  const out: string[] = [];
  for (const match of code.matchAll(SCRIPT_STRING_LITERAL)) {
    const value = match[1] ?? match[2] ?? match[3];
    if (value) out.push(value);
  }
  return out;
}

/*
 * Short switches of Windows commands are not paths (2026-09-30 종합 QA, BUG-007).
 *
 * `cmd /c echo hi` and `del /q "D:\\proj\\a.tmp"` were reported as "references a path outside the
 * workspace". `/c` and `/q` start with `/`, which is the shape of a POSIX absolute path, and on a Windows
 * workspace that resolves to "a directory at the drive root" — outside. The verdict for `del` was right
 * (it deletes) but its reason was false, and `cmd /c exit 3` — no path anywhere — stalled on an approval.
 *
 * This classifier is RUN mode's only defence (see `test/bash-containment.test.ts`), so the exception is
 * deliberately narrow. A token is a switch only when ALL hold:
 *   - the workspace is a Windows one (on POSIX `/c` really is a root path);
 *   - it follows a command from the list below — not `type`, `cd`, `ls`, `cat`, `echo`, which take paths;
 *   - it is one or two letters (`?` too), optionally `:value`. `/etc`, `/tmp` and `/c/Users` stay paths.
 *     `robocopy` alone uses longer ones (`/mir`, `/njh`), up to five letters;
 *   - it is in the same command segment as that command — a newline, `;`, `&`, `|` or a parenthesis, glued to a
 *     word or not, starts a new one.
 *
 * What follows a switch is scanned as before: `del /q C:\\Windows\\win.ini` is still outside. So is the value of
 * a switch (`robocopy a b /log:C:\\out.log`), and the body of `cmd /c "…"` is read like `sh -c "…"` (independent
 * review 2026-09-30: the first version skipped all three).
 *
 * Accepted residual: a two-letter directory at the drive root can be written as `/xx`, and `dir /xx` under a
 * command in the list is read as a switch. That needs such a directory to exist and a command that treats the
 * token as a path — noted, not closed.
 */
const WINDOWS_SWITCH_COMMANDS = new Set([
  "cmd", "del", "erase", "dir", "rmdir", "rd", "xcopy", "attrib", "tasklist", "taskkill", "findstr", "find",
  "where", "timeout", "choice", "tree", "sort", "more", "fc", "reg", "schtasks", "sc", "net", "icacls", "chcp",
]);
/**
 * `/x` or `/x:value`. Group 1 is the switch letters, group 2 the value — which is NOT skipped: `/log:C:\out.log`
 * writes a file, `/f:list.txt` reads one. The caller scans the value as an ordinary path token.
 */
const SHORT_SWITCH = /^\/([A-Za-z?]{1,2})(?:[:=](.*))?$/;
const ROBOCOPY_SWITCH = /^\/([A-Za-z?]{1,5})(?:[:=](.*))?$/;
/** A command boundary, whether it stands alone (`&&`) or is glued to a word (`x;cat`, `(dir`). */
const SEGMENT_BREAK = /\|\||&&|[;&|()]/;
/** Same words as `pathLikeTokens`, plus a token per line break — a newline ends a command like `;` does. */
const TOKENS_WITH_BREAKS = /\r?\n|"[^"]+"|'[^']+'|[^\s]+/g;

/**
 * The bare command name of a token: no quotes, no directory, no `.exe`/`.cmd`/`.bat`, lower-case.
 * `.cmd`/`.bat` 는 npm 류 도구의 Windows shim 이다 — `node.cmd x.js` 는 node 다 (종합 QA 2026-10-17, 4차 독립 검토 H-2).
 */
function commandNameOf(token: string): string {
  // 셸이 실행 전에 지우는 글자로 이름을 가리는 형태: `b''ash` · `r""m`(빈 따옴표), cmd `^del`(캐럿), PowerShell `` r`m ``(백틱).
  // 명령 이름에 이 글자가 실제로 들어가는 일은 없어 오탐이 없다 (종합 QA 2026-10-17, 5차 독립 검토 L2). `\rm` 은 아래 경로 나누기가 이미 `rm` 으로 읽는다.
  const unquoted = token.replace(/^@+/, "").replace(/''|""|[\^`]/g, "").replace(/^['"]|['"]$/g, "");
  const base = unquoted.split(/[\\/]/).pop() ?? "";
  return base.replace(/\.(?:exe|cmd|bat)$/i, "").toLowerCase();
}

/**
 * The Windows switches in `text`, by index into `pathLikeTokens(text)`; the value is what follows `:`/`=`
 * (empty when there is none).
 *
 * The command a switch belongs to is the first word of its own segment. Segments end at `;`, `&`, `|`, `&&`,
 * `||`, parentheses and line breaks — including when they are glued to a word (`echo x;ls /c`: `/c` belongs to
 * `ls`, not to whatever came first). `cmd /c` and `cmd /k` start a new segment: what follows is the command
 * `cmd` runs, and its switches are read by that command's name.
 *
 * Fails closed: if this tokenizer and `pathLikeTokens` disagree on the token count, nothing is skipped.
 */
function windowsSwitches(text: string, tokenCount: number): Map<number, string> {
  const found = new Map<number, string>();
  const tokens = text.match(TOKENS_WITH_BREAKS) ?? [];
  if (tokens.filter((token) => token !== "\n" && token !== "\r\n").length !== tokenCount) return found;

  let head: string | undefined;
  let expectHead = true;
  let index = -1;
  for (const token of tokens) {
    if (token === "\n" || token === "\r\n") { expectHead = true; head = undefined; continue; }
    index += 1;
    const quoted = token.startsWith('"') || token.startsWith("'");
    if (!quoted && SEGMENT_BREAK.test(token)) {
      const last = token.split(SEGMENT_BREAK).pop() ?? "";
      expectHead = last === "";
      head = expectHead ? undefined : commandNameOf(last);
      continue;
    }
    if (expectHead) { head = commandNameOf(token); expectHead = false; continue; }
    if (!head) continue;
    const pattern = head === "robocopy" ? ROBOCOPY_SWITCH : WINDOWS_SWITCH_COMMANDS.has(head) ? SHORT_SWITCH : undefined;
    const match = pattern?.exec(normalizeToken(token));
    if (!match) continue;
    found.set(index, match[2] ?? "");
    if (head === "cmd" && /^[ck]$/i.test(match[1]!)) { expectHead = true; head = undefined; }
  }
  return found;
}

/** The tokens of `text` that can name a path: switches dropped, but a switch's `:value` kept. */
function tokensToScan(text: string, windowsWorkspace: boolean): string[] {
  const tokens = pathLikeTokens(text);
  if (!windowsWorkspace) return splitGluedRedirects(tokens);
  const switches = windowsSwitches(text, tokens.length);
  if (switches.size === 0) return splitGluedRedirects(tokens);
  const out: string[] = [];
  tokens.forEach((token, index) => {
    const value = switches.get(index);
    if (value === undefined) out.push(token);
    else if (value) out.push(value);
  });
  return splitGluedRedirects(out);
}

/**
 * 단어 **가운데** 붙은 리다이렉트를 나눈다 (종합 QA 2026-10-17, H1 독립 검토 — HEAD 부터 있던 결함).
 *
 * `normalizeToken` 은 토큰 **맨 앞**의 연산자만 떼어 낸다(`>/etc/x`). `echo x>C:\x` 의 토큰은 `x>C:\x` 라 연산자가 가운데에
 * 있고, 정규화를 지나도 경로 후보로 읽히지 않아(Windows) 또는 `<작업 폴더>/x>..` 로 풀려(POSIX) `workspace_write` 로
 * 통과했다. 따옴표로 시작하는 토큰은 리터럴이므로 나누지 않는다. 앞쪽의 fd 숫자·`&`(`2>`, `&>`)도 연산자와 함께 떼어 낸다.
 */
const GLUED_REDIRECT = /(?:[0-2]|&)?(?:>>?\|?|<)/;
function splitGluedRedirects(tokens: string[]): string[] {
  return tokens.flatMap((token) => (/^['"]/.test(token) || !/[<>]/.test(token) ? [token] : token.split(GLUED_REDIRECT).filter(Boolean)));
}

function referencesOutsideWorkspace(command: string, workspaceRoot?: string): boolean {
  if (!workspaceRoot) return false;
  const windowsWorkspace = isWindowsAbsolutePath(workspaceRoot);
  const posixRoot = path.resolve(workspaceRoot);
  for (const token of [...tokensToScan(command, windowsWorkspace), ...inlineScriptPaths(command, windowsWorkspace)]) {
    const normalized = normalizeToken(token);
    // Plan 124 (F-10): a null-device redirect target (glued to its operator as one token, e.g.
    // `2>/dev/null`) is not a real filesystem path to protect — never classify it outside_workspace.
    if (isNullDeviceToken(normalized)) continue;
    if (!isPathCandidate(normalized)) continue;
    // Checked before the host branches because the answer is the same on both,
    // and because neither branch can resolve an unexpanded variable.
    if (referencesHomeDirectory(normalized)) return true;
    if (windowsWorkspace || isWindowsAbsolutePath(normalized) || hasBackslashPathContext(normalized)) {
      if (isOutsideWindowsWorkspace(workspaceRoot, normalized)) return true;
      continue;
    }
    const resolved = path.resolve(posixRoot, normalized);
    const relative = path.relative(posixRoot, resolved);
    /*
     * `..` 하나이거나 `../` 로 시작할 때만 밖이다 (57회차).
     *
     * 종전에는 `startsWith("..")` 였고, 그래서 `path.relative` 가 돌려준 `...` 이 밖으로
     * 읽혔다 — Go 의 `./...` 패턴이다. `go test ./...` · `go build ./...` · `go vet ./...`,
     * 즉 Go 프로젝트에서 가장 흔한 명령 전부가 POSIX 작업공간에서 "작업공간 밖" 으로
     * 승인 대기에 걸렸다. 실제로 밖을 가리키는 결과는 `..` 뿐이거나 `../` 로 이어진다.
     *
     * Windows 분기는 처음부터 구분자를 붙여 비교하고 있었다 — 두 분기가 이제 같은 말을 한다.
     */
    if (relative === ".." || relative.startsWith(`..${path.sep}`) || relative.startsWith("../") || isAbsolutePath(relative)) return true;
  }
  return false;
}

/**
 * Plan 124 (F-10): true only when a backslash is used as a real Windows/UNC path separator — a UNC
 * prefix (`\\host\share`), a drive path (`C:\…`), or a backslash immediately followed by a filename
 * character. A backslash before a shell/regex metacharacter (`\|` in `grep "import\|export"`, `\(`,
 * `\.`) is an escape, NOT a path separator, and must not be treated as one — doing so produced false
 * `outside_workspace` criticals that stalled autonomous runs on ordinary grep/sed regexes.
 */
function hasBackslashPathContext(value: string): boolean {
  if (value.startsWith("\\\\")) return true;         // UNC \\host\share
  if (WINDOWS_ABSOLUTE_PATH.test(value)) return true; // C:\…
  return /\\[A-Za-z0-9_~/-]/.test(value);             // backslash directly before a filename char
}

function isNullDeviceToken(value: string): boolean {
  const stripped = value.replace(/^(?:[012]|&)?>>?/, "");
  return /^\/dev\/null$/i.test(stripped) || /^nul$/i.test(stripped);
}

function pathLikeTokens(command: string): string[] {
  return command.match(/(?:"[^"]+"|'[^']+'|[^\s]+)/g) ?? [];
}

function isAbsolutePath(value: string): boolean {
  return POSIX_ABSOLUTE_PATH.test(value) || isWindowsAbsolutePath(value);
}

function isWindowsAbsolutePath(value: string): boolean {
  return WINDOWS_ABSOLUTE_PATH.test(value);
}

/**
 * A redirect operator fused to its target (감사 P0-1).
 *
 * `>`/`>>`/`<`, optionally fd-qualified (`2>`, `&>`) or noclobber-overridden
 * (`>|`). The shell treats `>/etc/x` and `> /etc/x` identically; the tokenizer
 * here splits on whitespace, so without this the glued form arrived as one
 * token, failed `isAbsolutePath`, and `path.resolve(root, ">/etc/x")` placed it
 * INSIDE the workspace. A space was the only difference between "confirmed" and
 * "executed with no prompt".
 */
const REDIRECT_PREFIX = /^(?:[0-2]|&)?(?:>>?\|?|<)/;

function normalizeToken(token: string): string {
  return token
    .replace(/^['"]|['"]$/g, "")
    .replace(REDIRECT_PREFIX, "")
    // The operator can hide the opening quote: `>"a b"` → `"a b"` → `a b`.
    .replace(/^['"]|['"]$/g, "")
    .replace(/^-[\w-]+[:=]/, "")
    .replace(/[;,]$/, "");
}

/**
 * `~`, `~user`, and the unexpanded home variables (감사 P0-1).
 *
 * The Windows branch already answered "outside" for a leading `~`; the POSIX
 * branch resolved `~/.ssh/id_rsa` to `<workspace>/~/.ssh/id_rsa` and called it
 * contained. `id_rsa` matches none of `isSecretRisk`'s keywords, so reading it
 * classified `read_only` — auto-approved in RUN mode.
 *
 * A workspace that itself lives under the home directory makes `~/proj/src/a.ts`
 * genuinely contained, so this can over-escalate. That is the deliberate
 * direction: the cost is one approval prompt, the alternative is a silent read
 * of anything in `$HOME`. It also matches what the Windows branch has always
 * done, and one rule across both hosts is easier to reason about than two.
 *
 * Only a *leading* `~` counts, so an editor backup suffix (`notes.txt~`) is
 * untouched. A bare `$HOME` with no separator never reaches here — it is not a
 * path candidate — so `echo $HOME` stays out of the approval queue.
 */
const HOME_PREFIX = /^~(?:[\\/]|$)|^~[A-Za-z0-9._-]+[\\/]/;
const HOME_VARIABLE = /\$\{?HOME\}?|\$\{?USERPROFILE\}?|\$env:(?:USERPROFILE|HOMEPATH|HOMEDRIVE)|%USERPROFILE%|%HOMEPATH%|%HOMEDRIVE%/i;

function referencesHomeDirectory(value: string): boolean {
  return HOME_PREFIX.test(value) || HOME_VARIABLE.test(value);
}

/**
 * 선두 `//` 는 주석 기호이지 경로가 아니다 (57회차).
 *
 * 두 플랫폼 모두에서 측정했다. `grep -n "//" src` · `echo "// 주석"` · `node -e "// 설명"`
 * 이 전부 `outside_workspace` 로 승인 대기에 걸렸다. POSIX 에서 `//` 는 루트로 결정되고,
 * Windows 에서는 `\\` 가 되어 UNC 접두사로 읽힌다 — **경로로서는 맞는 판정이지만 그 토큰이
 * 애초에 경로가 아니다.** 주석 기호를 찾는 grep 하나가 실행을 멈춰 세운다.
 *
 * 제외는 **최소한으로** 한다: 슬래시 뒤에 이름이 하나도 붙지 않은 것만이다. 빈 토큰(`//`),
 * 슬래시만 있는 것(`///`), 공백이 오는 것(`// 주석`)이 전부다. 이름이 하나라도 붙으면
 * 종전 그대로 경로로 본다 — `//host/share`(UNC) 도, 세그먼트가 하나뿐인 `//tmp` 도,
 * 슬래시를 겹쳐 쓴 `///etc/passwd` 도 여전히 잡힌다.
 *
 * 처음에는 "두 번째 세그먼트가 있어야 UNC" 로 잡았는데, 그러면 `//tmp` 를 놓쳤다. 다음에는
 * "`//` 다음 글자가 슬래시면 제외" 로 했는데, 그러면 `///etc/passwd` 가 빠져나갔다 — 둘 다
 * 실제로 측정해서야 보였다. 좁히는 규칙은 좁힌 만큼만 좁혀야 한다.
 *
 * 슬래시가 하나인 절대경로(`/etc/passwd`)는 이 규칙을 거치지 않는다.
 *
 * 이 분류기가 정확도를 올리려다 자율 실행을 멈춘 이력(Plan 124 F-10)과 같은 부류이고,
 * 이번에도 새 테스트를 쓰다가 드러났다.
 */
function isCommentDoubleSlash(value: string): boolean {
  // 앞의 슬래시를 모두 지나간 뒤 남는 것이 없거나 공백이면, 그 토큰은 경로가 아니다.
  return /^\/{2,}(?:$|\s)/.test(value);
}

function isPathCandidate(value: string): boolean {
  if (!value || URL_LIKE.test(value)) return false;
  if (/^-[\w-]+$/.test(value)) return false;
  if (isCommentDoubleSlash(value)) return false;
  // Plan 124 (F-10): use hasBackslashPathContext instead of a bare includes("\\") so a regex escape
  // (e.g. `import\|export`) is not mistaken for a Windows path candidate.
  return isAbsolutePath(value) || value.startsWith(".") || value.startsWith("~") || value.includes("/") || hasBackslashPathContext(value);
}

function isOutsideWindowsWorkspace(workspaceRoot: string, target: string): boolean {
  // Plan 124 (F-10 follow-up): compute the root baseline DIRECTLY. Previously this called
  // resolveWindowsPath(workspaceRoot, workspaceRoot), whose relative-path branch prepends workspaceRoot
  // to `raw` — so a POSIX workspace root (not Windows-absolute) got DOUBLED ("home\u\p\home\u\p"). Every
  // token routed into this Windows branch on a POSIX workspace (e.g. a `\b`/`\d`/`\w` regex escape that
  // hasBackslashPathContext treats as a path) then failed the containment check and was flagged
  // outside_workspace — a false critical that stalled autonomous grep/sed/rg runs. Normalizing the root
  // exactly the way resolveWindowsPath prefixes a relative target keeps containment consistent, so an
  // in-workspace regex token resolves INSIDE while genuine `..\` traversal still escapes.
  const root = collapseWindowsSegments(workspaceRoot.replace(/\//g, "\\")).toLowerCase();
  const resolved = resolveWindowsPath(target, workspaceRoot).toLowerCase();
  return resolved !== root && !resolved.startsWith(`${root}\\`);
}

/**
 * Stands in for "this token cannot be inside the workspace".
 *
 * `<` and `>` are illegal in Windows path components, so no real workspace root
 * can equal this or prefix it — `isOutsideWindowsWorkspace` therefore always
 * answers "outside" for it, without a second code path to keep in step.
 */
const OUTSIDE_WORKSPACE = "<outside>";

/**
 * Forms that are absolute or host-qualified even though they do not match
 * `WINDOWS_ABSOLUTE_PATH` (감사 P0-1).
 *
 * The old rule required a separator (`^[a-z]:[\\/]`), so everything below fell
 * through to the relative branch and was prefixed with the workspace root —
 * after which `collapseWindowsSegments` flattened the doubled separators and
 * the result always started with the root, i.e. always "contained".
 *
 * - `\\host\share` (UNC) and `\\?\C:\…` (device namespace) — a write here can
 *   leave the machine entirely.
 * - `C:Users\victim\x` — drive-*relative*: the current directory on drive C,
 *   which is not the workspace.
 * - `/etc/passwd` on a Windows workspace — a POSIX-absolute path cannot sit
 *   inside `D:\work\proj`. The POSIX branch has always answered this correctly;
 *   this makes the two hosts agree.
 *
 * A **single** leading backslash is deliberately not listed. `\bfoo` is a regex
 * word-boundary escape far more often than it is a root-relative path, and
 * treating it as a path is precisely the false critical that stalled autonomous
 * grep/sed runs (Plan 124 F-10). Two backslashes carry no such ambiguity.
 *
 * The MSYS spelling of an absolute path (`/c/Users/…`) is judged outside by the
 * POSIX-absolute rule. That is a knowing trade: it can over-escalate a
 * git-bash-style path, and over-escalation costs a prompt while the alternative
 * costs a silent read of `/etc/passwd`.
 */
function isWindowsNonWorkspaceRelative(original: string, backslashed: string): boolean {
  if (backslashed.startsWith("\\\\")) return true;
  if (/^[a-z]:/i.test(backslashed)) return true;
  if (POSIX_ABSOLUTE_PATH.test(original)) return true;
  return false;
}

function resolveWindowsPath(value: string, workspaceRoot: string): string {
  const raw = value.replace(/\//g, "\\");
  if (isWindowsAbsolutePath(raw)) return collapseWindowsSegments(raw);
  if (raw.startsWith("~")) return OUTSIDE_WORKSPACE;
  if (isWindowsNonWorkspaceRelative(value, raw)) return OUTSIDE_WORKSPACE;
  return collapseWindowsSegments(`${workspaceRoot.replace(/\//g, "\\")}\\${raw}`);
}

function collapseWindowsSegments(value: string): string {
  const parts = value.replace(/\\+/g, "\\").split("\\");
  const stack: string[] = [];
  for (const part of parts) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (stack.length > 1) stack.pop();
      continue;
    }
    stack.push(part.toLowerCase());
  }
  return stack.join("\\").replace(/\\+$/, "");
}

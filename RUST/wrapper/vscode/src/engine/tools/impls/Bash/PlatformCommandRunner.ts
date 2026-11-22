/**
 * Platform-aware command resolution (C-01).
 *
 * The previous implementation hardcoded POSIX `sh -c` for pipe/redirect commands and ran tokenized
 * commands directly via execFile(shell:false). On Windows this fails: there is no `sh`, cmd.exe
 * builtins like `dir`/`type` are not executables, and npm/npx/tsc are `.cmd` shims that execFile
 * cannot launch without a shell. This module centralizes the decision so the Bash tool, Goal
 * verifier, Plan verifier, and any other command site share one correct mapping.
 *
 * The security boundary (lane classification + path checks) is enforced BEFORE calling here; this
 * module only decides HOW to launch an already-approved command.
 */

import { execFile, execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import * as nodePath from "node:path";
import { posix as posixPath, win32 as win32Path } from "node:path";
import { describeEnvironment, type CommandEnvironment, type ShellKind } from "./CommandEnvironment.js";
import { safeDiagnosticWrite } from "../../../runtime/StreamWriteDeadline.js";

export type RunnerPlatform = "win32" | "posix";

export interface ResolvedCommand {
  file: string;
  args: string[];
  /** Whether the command is launched through a shell (PowerShell / sh -c). */
  viaShell: boolean;
}

export function currentPlatform(): RunnerPlatform {
  return process.platform === "win32" ? "win32" : "posix";
}

/** Host-derived environment default (used when no configured environment is passed). windows→PowerShell. */
export function currentEnvironment(): CommandEnvironment {
  if (process.platform === "win32") return describeEnvironment("windows");
  if (process.platform === "darwin") return describeEnvironment("mac");
  return describeEnvironment("linux");
}

/**
 * Resolve how to launch a command that requires a shell (pipe/redirect/sequence). Windows environment
 * → Windows PowerShell (powershell.exe); mac/linux → sh. The command is passed to PowerShell via
 * `-EncodedCommand` (base64 UTF-16LE) so arbitrary quoting/metacharacters survive untouched, with
 * `&&`/`||` translated to PowerShell `if ($?)` chains (Windows PowerShell 5.1 has no `&&`/`||`) and
 * the native exit code propagated to powershell.exe's own exit code.
 */
export function resolveShellCommand(command: string, env: CommandEnvironment = currentEnvironment()): ResolvedCommand {
  if (env.shell === "powershell") {
    const exe = process.env.CONNECT_CODE_POWERSHELL_EXE || "powershell.exe";
    const encoded = encodePowerShellCommand(powershellScript(command));
    return { file: exe, args: ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", encoded], viaShell: true };
  }
  return { file: "sh", args: ["-c", command], viaShell: true };
}

/**
 * Wrap a command for powershell.exe: silence progress records (they serialize as CLIXML on the
 * redirected stderr — e.g. the "preparing modules for first use" noise on a cold session), translate
 * `&&`/`||`, then propagate the native exit code so a failing git/pytest/npm is not reported as success.
 *
 * Plan 102 (F-1): `$LASTEXITCODE` is ONLY set by a native executable. If the command never reaches
 * one — e.g. a failed `cd` short-circuits a translated `a && b` before `b` runs, or the whole command
 * is a cmdlet/alias (`Get-Content`, `Remove-Item`) that fails — `$LASTEXITCODE` stays PowerShell's
 * initial `$null`, and `exit $null` exits with code 0: a genuine failure is reported as SUCCESS. This
 * silently defeated every verifier that shells out through this path (PlanOrchestrator, GoalRuntime,
 * CompletionVerifier all call `resolveShellCommand`/`powershellScript` for their check commands) — a
 * phase/goal could be marked verified after its check command failed to even run. Fall back to `$?`
 * (the last statement's success flag, which DOES reflect a failed cmdlet/alias) when no native exe ran.
 */
function powershellScript(command: string): string {
  /*
   * QA v55: **`exit` 가 아직 그리지 않은 출력을 잘라 먹는다.**
   *
   * PowerShell 은 객체를 바로 글자로 만들지 않는다. 표의 칸 너비를 정하려고 잠깐 모아 두는데,
   * 그 사이에 `exit` 가 실행되면 **모아 둔 것이 그대로 사라진다.** 종료 코드는 0 이므로
   * 호출한 쪽은 "성공했고 출력이 없었다" 로 읽는다 — 조용한 실패다.
   *
   * 실측(v55): 똑같은 `& 'pwd'` 를
   *
   * ```text
   * exit 없음        → Path ---- D:\0.Mac_backup\Connect-Code_GUI
   * exit 즉시(종전)  → (빈 출력), 종료 코드 0
   * ```
   *
   * 같은 조건에서 `ls` · `cat` · `ps` 는 살아남았다. 출력이 많으면 버퍼가 먼저 차서 흘러
   * 나가기 때문이다. `pwd` 는 10회 중 10회 비었으므로 이 명령에 대해서는 **간헐이 아니라
   * 늘 그렇다** — 즉 "가끔 되는 것처럼 보이는" 종류가 아니라, 출력이 작은 명령이 통째로
   * 사라지는 것이다. 눈에 띄는 오류가 없으니 더 나쁘다.
   *
   * 그래서 명령을 스크립트블록에 넣고 `Out-String -Stream` 으로 **명시적으로 글자를 만들어**
   * 내보낸다. 파이프라인이 `exit` 보다 먼저 끝나므로 잘릴 것이 남지 않는다. 문자열은 그대로
   * 통과하고(실측: 300자 한 줄이 300자로 유지) 객체만 이 자리에서 그려진다.
   *
   * 두 종료 경로는 그대로 지킨다. `$?` 는 **파이프라인 앞에서** 잡는다 — `Out-String` 뒤에서
   * 읽으면 언제나 참이라, 실패한 cmdlet/별칭이 성공으로 보고된다(Plan 102 가 고쳤던 그 버그를
   * 되살리는 셈이다).
   */
  return [
    /*
     * **이름은 cmd.exe 것인데 셸은 PowerShell 이다** — QA v63 (사용자 보고).
     *
     * `WINDOWS_CMD_BUILTINS` 는 cmd.exe 내장 이름 목록인데, `resolveTokenizedCommand` 는
     * 그것들을 **PowerShell** 로 보낸다. 대부분은 별칭의 뜻이 같아 문제가 없다
     * (`dir`→`Get-ChildItem`, `del`→`Remove-Item` …). 그런데 셋은 뜻이 전혀 다르고,
     * 그중 둘은 **조용히 틀린 답**을 낸다(실측):
     *
     * ```text
     * where → Where-Object   `where cmake` → exit 0, 빈 출력   (cmake 는 PATH 에 있다)
     * set   → Set-Variable   `set FOO=bar && …` → exit 0, 환경변수는 설정되지 않음
     * fc    → Format-Custom  파일 비교 대신 객체 서식 → CLIXML 오류
     * ```
     *
     * 보고된 정지가 첫 줄에서 시작했다. 모델이 cmake 위치를 물었는데 빈 답을 받고
     * "없다" 로 읽어 vswhere 탐색으로 우회했고, 그 우회에서 낸 문법 실수들이 재시도 예산을
     * 태워 phase 가 멈췄다. 이 저장소는 같은 판단을 이미 적어 두었다 — `diff` 를 별칭
     * 목록에서 빼면서 *"조용히 틀린 답이라 실패보다 나쁘다"* 고 했다.
     *
     * 별칭 셋만 지운다. 그러면 PowerShell 이 같은 이름을 **진짜 실행 파일**로 해석한다
     * (`where.exe`·`fc.exe` 는 System32 에 실재한다 — 확인함). `set` 은 대응 exe 가 없어
     * "인식되지 않습니다" 로 **보이게** 실패하고, 아래 `cmdOnlySyntaxHint` 가 PowerShell
     * 문법을 알려 준다. 조용한 오답을 보이는 실패로 바꾸는 것이 이 세 줄의 목적이다.
     *
     * `-Force` 가 필요하다 — 기본 별칭들은 ReadOnly 라 그냥 지워지지 않는다(실측: `-Force`
     * 없이는 `where` 가 여전히 Alias 였다). 나머지 별칭(`dir`·`cat`·`ls`·`del`·`md` …)은
     * 건드리지 않는다.
     *
     * **순서 주의**: `$ProgressPreference` 를 먼저 끈다. `Remove-Item` 이 진행 레코드를
     * 하나 내는데, 리다이렉트된 stderr 에서는 그것이 CLIXML 덩어리로 나온다 — 첫 구현에서
     * 별칭 제거를 앞에 두었다가 `where cmake` 의 stderr 에 `#< CLIXML …` 가 붙는 것을
     * 실측했다. 바로 아래 주석이 이미 같은 현상을 기록해 두었다.
     */
    "$ProgressPreference = 'SilentlyContinue'",
    "Remove-Item Alias:where -Force -ErrorAction SilentlyContinue",
    "Remove-Item Alias:set -Force -ErrorAction SilentlyContinue",
    "Remove-Item Alias:fc -Force -ErrorAction SilentlyContinue",
    /*
     * **입출력 인코딩을 UTF-8 로** — 2026-10-29 QA1029 G (VSCODE-BUG-004 · CLI-BUG-011 · VSCODE-BUG-008).
     *
     * Windows PowerShell 5.1 은 한국어 Windows 에서 `[Console]::OutputEncoding` 이 CP949, `$OutputEncoding` 이 us-ascii,
     * `Get-Content` · `Set-Content` 기본이 ANSI(CP949), `Out-File`(= `>`)이 UTF-16LE 다. 실측(종전, 이 래퍼 그대로):
     *
     * ```text
     * Get-Contnt x (오류)            stderr CP949 바이트  → 엔진 디코더가 Intl 로캘로 코드페이지를 추측한다. VS Code 처럼
     *                                                        로캘이 en 인 호스트는 windows-1252 로 풀어 "¿ë¾î°¡ cmdlet…"
     * Get-Content emoji.txt (UTF-8) 3f 91 8b … → "hi ? ?…"  (BOM 없는 UTF-8 을 CP949 로 읽고, 이모지는 CP949 에 없어 ?)
     * Write-Output '한글 👋'          c7 d1 b1 db 20 3f 3f  (이모지 ??)
     * node -e "console.log('한글')"   3f 9c ea 3f            (UTF-8 바이트를 PowerShell 이 CP949 로 읽어 되돌릴 수 없게 깨짐)
     * echo x > f.txt                 ff fe 78 00 0d 00 0a 00 (UTF-16LE BOM — edit_file 이 거절하는 형식)
     * Set-Content f.txt '한글'        c7 d1 b1 db            (CP949 — 역시 edit_file 이 거절)
     * ```
     *
     * 그래서 이 세션에서만 UTF-8 로 맞춘다. `[Console]::OutputEncoding` 은 PowerShell 이 **내보내는** 글(stdout · CLIXML stderr)과
     * 파이프로 **받는** 외부 프로그램 출력의 해석을 함께 정한다. 바꾼 뒤 실측: 위 오류 문장 · 이모지 · node 출력이 UTF-8 로 온전하고,
     * `cmd /c exit 3` 의 종료 코드 · CLIXML 해석은 그대로다.
     *
     * 메시지 언어(1.7.4 재검증으로 바로잡음): 콘솔이 없는 호스트(VS Code · 데스크톱)에서는 PowerShell 오류가 **한국어 그대로** 나온다(재검증 실측).
     * 첫 판 주석은 "영어로 나온다" 고 적었는데, 그것은 시험 프로세스가 콘솔을 공유하던 환경의 관찰이었다 — 콘솔을 공유하면 이 설정이 그
     * 콘솔에 흔적을 남겨, 래퍼가 끝난 **뒤에도** 같은 콘솔의 `chcp` 메시지가 영어로 바뀌었다(새 콘솔에서 실측: `활성 코드 페이지: 949` →
     * `Active code page: 949`).
     *
     * **되돌리지 않는다**(2026-10-30 결정, 측정 근거). 한때 명령이 끝나면 원래 값으로 되돌렸는데(2차), 콘솔을 함께 쓰는 래퍼가 동시에 돌면(CLI 의
     * 병렬 도구 호출 · 병렬 시험) 한 래퍼의 복원이 다른 래퍼가 도는 도중 콘솔을 CP949 로 되돌려, 그 래퍼에서 PowerShell 파이프를 지나는 `cmd` 출력이
     * `占싼깍옙` 으로 깨졌다(같은 시험 파일 사본 4개 동시 실행에서 2/4 실패, 복원을 뺀 판은 2회 모두 통과). 또 `try { } finally { }` 로 복원하면 오류
     * 레코드가 복원 **뒤에** 직렬화되어 CP949 로 깨졌다(새 콘솔 실측). 모델이 읽는 출력이 맞는 것이 사용자 터미널의 `chcp` 메시지 언어보다 중요하므로
     * 복원을 뺐다 — 남은 위험: CLI 를 띄운 터미널에서 이후 콘솔 메시지가 영어로 바뀔 수 있다.
     *
     * 대가와 막은 것: python 은 파이프 출력에 ANSI(CP949)를 쓰므로 이것만 바꾸면 python 의 한국어가 깨졌다(실측 `ef bf bd …`).
     * `PYTHONIOENCODING` 이 비어 있을 때만 `utf-8` 로 준다 — 표준 입출력만 바꾸고 파일 열기 기본값(`PYTHONUTF8`)은 건드리지 않는다.
     * 같은 성질의 다른 프로그램(ANSI 로 쓰는 오래된 도구)은 남은 위험이다.
     *
     * 파일 기본 인코딩: 읽기(`Get-Content`)는 UTF-8 — BOM 이 있으면 BOM 이 이긴다. 대가로 BOM 없는 CP949 파일은 깨져 읽힌다(이
     * 저장소의 편집 도구도 UTF-8 만 고친다). 쓰기(`Out-File` = `>` · `>>`, `Set-Content`, `Add-Content`)는 `utf8` 이다. **5.1 의
     * `utf8` 은 BOM 을 붙인다**(실측 `ef bb bf 78 0d 0a`). BOM 없는 쓰기는 5.1 의 `-Encoding` 으로는 불가능하고, `>` 를 대신할
     * 함수를 덮어씌우는 것은 이 래퍼가 해서는 안 될 크기의 변경이라 하지 않았다. UTF-8 BOM 은 UTF-8 로 읽는 도구들이 받아들이고
     * `edit_file` 도 고칠 수 있다 — UTF-16LE 보다 낫다. (`pwsh` 를 `CONNECT_CODE_POWERSHELL_EXE` 로 지정하면 `utf8` 은 BOM 없음이다.)
     *
     * `try` 로 감싼다 — 콘솔 핸들이 없는 환경에서 setter 가 던져도 명령은 그대로 돌고, 그 오류가 stderr 에 새지 않게 한다.
     */
    "try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false } catch { }",
    "$OutputEncoding = New-Object System.Text.UTF8Encoding $false",
    "if (-not $env:PYTHONIOENCODING) { $env:PYTHONIOENCODING = 'utf-8' }",
    "$PSDefaultParameterValues['Get-Content:Encoding'] = 'UTF8'",
    "$PSDefaultParameterValues['Out-File:Encoding'] = 'utf8'",
    "$PSDefaultParameterValues['Set-Content:Encoding'] = 'utf8'",
    "$PSDefaultParameterValues['Add-Content:Encoding'] = 'utf8'",
    /*
     * 변수에 **담지 않고 파이프로 흘린다.** 담아 두면 출력 전체가 powershell.exe 의 메모리에
     * 쌓이므로, 폭주하는 명령에서 bash 도구의 10MB 경계가 파이프에 닿기 전에 프로세스가
     * 먼저 부푼다. 흘려보내도 목적은 그대로다 — `exit` 전에 파이프라인이 끝나기만 하면 된다.
     */
    "& {",
    translatePowerShellAndOr(command),
    /*
     * `$?` 는 **블록 안에서** 잡는다. 밖에서 읽으면 `& { }` 호출 자체의 성공 여부라, 안에서
     * 난 비종료 오류가 보이지 않는다 — 실측(v55): 없는 파일을 읽어도 종료 코드가 0 이었다.
     * Plan 102 가 고쳤던 그 버그를 되살리는 자리라 대조 시험으로 잡았다.
     */
    "$global:__connectOk = $?",
    "} | Out-String -Stream",
    "if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }",
    "if ($global:__connectOk) { exit 0 } else { exit 1 }",
  ].join("\n");
}

/** base64(UTF-16LE) for powershell.exe -EncodedCommand — sidesteps all shell-quoting concerns. */
function encodePowerShellCommand(script: string): string {
  return Buffer.from(script, "utf16le").toString("base64");
}

/**
 * Windows PowerShell 5.1 has no `&&`/`||` operators, so translate top-level `cmd1 && cmd2 [|| cmd3]`
 * into nested `if ($?) { ... }` / `if (-not $?) { ... }` blocks that preserve short-circuiting. Pure
 * `&&` and pure `||` chains translate exactly; mixed chains are right-associated (rare). Single `|`
 * (pipe), `2>&1`, and other metacharacters are left untouched for PowerShell to handle. Quote-aware.
 */
export function translatePowerShellAndOr(command: string): string {
  const { segments, operators } = splitTopLevelAndOr(command);
  if (operators.length === 0) return command;
  let result = segments[segments.length - 1].trim();
  for (let i = operators.length - 1; i >= 0; i -= 1) {
    const condition = operators[i] === "&&" ? "$?" : "-not $?";
    result = `${segments[i].trim()}\nif (${condition}) {\n${result}\n}`;
  }
  return result;
}

function splitTopLevelAndOr(command: string): { segments: string[]; operators: Array<"&&" | "||"> } {
  const segments: string[] = [];
  const operators: Array<"&&" | "||"> = [];
  let start = 0;
  let quote: string | undefined;
  for (let i = 0; i < command.length; i += 1) {
    const c = command[i];
    if (quote) { if (c === quote) quote = undefined; continue; }
    if (c === "'" || c === "\"") { quote = c; continue; }
    if ((c === "&" || c === "|") && command[i + 1] === c) {
      segments.push(command.slice(start, i));
      operators.push(c === "&" ? "&&" : "||");
      i += 1;
      start = i + 1;
    }
  }
  segments.push(command.slice(start));
  return { segments, operators };
}

/** Single-quote a token for PowerShell (literal, no expansion); embedded `'` is doubled. */
function quoteForPowerShell(token: string): string {
  return `'${token.replace(/'/g, "''")}'`;
}

/**
 * Build a PowerShell command line from already-tokenized args using the call operator `&` so the
 * first token is invoked as a command (external exe, `.cmd` shim, cmdlet, or alias) with the rest as
 * literal arguments. Used to launch Windows `.cmd`/`.bat` shims and cmdlet-style builtins that
 * execFile(shell:false) cannot run directly.
 */
export function buildPowerShellCommandLine(tokens: string[]): string {
  return `& ${tokens.map(quoteForPowerShell).join(" ")}`;
}

/**
 * Extra `execFile` options for launching a resolved command. On Windows, a shell-routed command
 * (cmd.exe /c "<cmd>") MUST pass `windowsVerbatimArguments: true`: otherwise Node re-quotes the args
 * and escapes embedded double-quotes as `\"`, so `git commit -m "initial commit"` reaches cmd.exe as
 * `git commit -m \"initial commit\"` — cmd.exe then splits it into `-m \"initial` + `commit\"` and git
 * reports `pathspec 'commit"' did not match`. Verbatim passes the already-built command string
 * through untouched so cmd.exe's own quote parsing groups `"initial commit"` correctly. No-op for
 * direct-exec commands (they need Node's normal per-arg quoting) and ignored by Node on POSIX.
 */
export function shellExecExtraOptions(resolved: ResolvedCommand, platform: RunnerPlatform = currentPlatform()): { windowsVerbatimArguments?: boolean } {
  return resolved.viaShell && platform === "win32" ? { windowsVerbatimArguments: true } : {};
}

/** Node Buffer as seen through the minimal shim: byte view + encoding-aware toString. */
export type ShellOutputBytes = Uint8Array & { toString(encoding?: string): string };

// Windows legacy codepage by OS language, for decoding cmd.exe builtin messages on localized
// Windows. Only languages whose default ANSI/OEM codepage is not latin-1-compatible need entries;
// everything else falls back to windows-1252.
const LEGACY_CODEPAGE_BY_LANG: Array<[RegExp, string]> = [
  [/^ko/i, "euc-kr"],
  [/^ja/i, "shift_jis"],
  [/^zh(-|_)?(tw|hant|hk|mo)/i, "big5"],
  [/^zh/i, "gbk"],
  [/^(ru|uk|bg|be|sr|mk)/i, "windows-1251"],
];

/**
 * Decode shell output bytes to readable text on localized Windows. cmd.exe emits its builtin error
 * messages (e.g. "지정된 경로를 찾을 수 없습니다") in the legacy OEM codepage — decoded as UTF-8 they
 * become mojibake ("������ ��θ�..."), so the model cannot read WHY a command failed and blindly
 * retries it (a real observed tool-call loop driver). A `chcp 65001` command prefix was tried first
 * and reverted: byte-level testing showed cmd's message encoding still follows the (hidden) console
 * session's state non-deterministically, while decode-side fallback is deterministic. Strategy:
 * decode as UTF-8; only if replacement characters appear on win32, re-decode with the OS-locale's
 * legacy codepage. UTF-8 output from well-behaved tools (git, node, python) is never touched.
 */
export function decodeShellOutput(data: ShellOutputBytes, platform: RunnerPlatform = currentPlatform(), locale?: string): string {
  return decodeShellOutputDetailed(data, platform, locale).text;
}

/**
 * `decodeShellOutput` 과 같은 판정이되 **실제로 쓴 디코더 라벨**도 돌려준다 — Plan 169 §5.4(아티팩트의 `raw_encoding`). 한국어 로캘의
 * 레거시 코드페이지는 `"euc-kr"`, 그 밖은 `"utf-8"`. `decodeShellOutput` 은 이것의 `text` 라 동작이 바뀌지 않는다(V-08b).
 */
export function decodeShellOutputDetailed(data: ShellOutputBytes, platform: RunnerPlatform = currentPlatform(), locale?: string): { text: string; encoding: string } {
  const utf8 = data.toString("utf8");
  if (platform !== "win32" || !utf8.includes("�")) return { text: decodePowerShellClixml(utf8), encoding: "utf-8" };
  /*
   * 레거시 코드페이지는 **Windows 의 실제 ANSI 코드페이지**를 먼저 쓴다 — 1.7.4 재검증 VSCODE-R-002. 종전에는 Intl 로캘로 추측했는데 VS Code 확장
   * 호스트는 표시 언어가 en 이면 Intl 도 en 이라, 한국어 Windows 의 CP949 출력을 windows-1252 로 풀어 `ÆÄÀÌ½ã ÇÑ±Û` 가 됐다. 호출자가 로캘을 주면
   * (시험 · 명시 지정) 종전처럼 그것을 따르고, 코드페이지를 읽지 못하면 Intl 추측으로 물러난다.
   */
  const ansi = locale === undefined ? windowsAnsiEncoding() : undefined;
  const lang = locale ?? resolvedSystemLocale();
  const encoding = ansi ?? LEGACY_CODEPAGE_BY_LANG.find(([re]) => re.test(lang))?.[1] ?? "windows-1252";
  try {
    return { text: decodePowerShellClixml(new TextDecoder(encoding).decode(data)), encoding };
  } catch {
    return { text: decodePowerShellClixml(utf8), encoding: "utf-8" }; // decoder unavailable (no ICU) — keep the utf8 best effort
  }
}

/**
 * PowerShell 이 stderr 로 흘리는 CLIXML 을 사람이 읽는 글로 되돌린다 — 35회차 QA BUG-009.
 *
 * stderr 가 리다이렉트되면 powershell.exe 는 **오류 레코드를 CLIXML 로 직렬화**한다. 실측:
 *
 *   #< CLIXML
 *   <Objs Version="1.1.0.1" xmlns="..."><S S="Error">Remove-Item : 매개 변수 이름 'rf'…</S>…
 *
 * 진행 레코드는 `$ProgressPreference = 'SilentlyContinue'` 로 이미 막고 있었는데(위
 * `powershellScript` 주석) **오류 레코드는 그대로 샜다.** 그래서 진짜 오류 문장이 직렬화
 * 마크업에 묻혔고, 그 글자 그대로 도구 카드와 모델에게 갔다.
 *
 * 명령을 바꾸지 않고 **읽는 쪽에서** 푼다. `2>&1` 같은 것을 script 에 더하면 스트림이 섞여
 * stdout/stderr 구분이 사라지고, 그 구분은 이 저장소의 다른 판정들이 쓰고 있다.
 *
 * CLIXML 이 아니면 원문을 그대로 돌려준다 — 알아보지 못하는 것을 건드리지 않는다.
 */
export function decodePowerShellClixml(text: string): string {
  if (!text.includes("#< CLIXML")) return text;
  const parts: string[] = [];
  // `<S S="Error">…</S>` 와 이름 없는 `<S>…</S>` 둘 다 모은다. 순서는 원문 그대로.
  for (const m of text.matchAll(/<S(?:\s+S="[^"]*")?>([\s\S]*?)<\/S>/g)) parts.push(m[1] ?? "");
  if (parts.length === 0) return text;
  const joined = parts.join("")
    // PowerShell 이 제어문자를 `_xHHHH_` 로 escape 한다.
    .replace(/_x([0-9A-Fa-f]{4})_/g, (_, hex: string) => String.fromCharCode(parseInt(hex, 16)))
    .replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'").replace(/&#39;/g, "'")
    // `&amp;` 는 **마지막에** 푼다 — 먼저 풀면 `&amp;lt;` 가 `<` 가 되어 원문이 바뀐다.
    .replace(/&amp;/g, "&");
  return joined.trim();
}

/** Windows ANSI 코드페이지 번호 → TextDecoder 라벨. 없는 번호는 Intl 추측으로 물러난다. */
const ANSI_CODEPAGE_LABELS: Record<number, string> = {
  874: "windows-874", 932: "shift_jis", 936: "gbk", 949: "euc-kr", 950: "big5",
  1250: "windows-1250", 1251: "windows-1251", 1252: "windows-1252", 1253: "windows-1253", 1254: "windows-1254",
  1255: "windows-1255", 1256: "windows-1256", 1257: "windows-1257", 1258: "windows-1258",
};
let ansiEncodingCache: string | null | undefined;

/**
 * 이 Windows 의 ANSI 코드페이지(`HKLM\…\Nls\CodePage\ACP`)에 맞는 디코더 라벨. 처음 한 번만 `reg query` 로 읽어 둔다(동기, 2초 상한 — UTF-8 로
 * 풀리지 않는 출력이 처음 나왔을 때만 불린다). 읽지 못하면 `undefined`. Windows 가 아니면 부르지 않는다.
 */
export function windowsAnsiEncoding(): string | undefined {
  if (ansiEncodingCache !== undefined) return ansiEncodingCache ?? undefined;
  ansiEncodingCache = null;
  try {
    // PATH 가 아니라 System32 의 reg.exe 를 직접 지목한다(재검토 LOW 4 — 작업 폴더 · PATH 의 같은 이름이 끼어들지 않게).
    const reg = nodePath.join(process.env.SystemRoot || "C:\\Windows", "System32", "reg.exe");
    const out = execFileSync(reg, ["query", "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage", "/v", "ACP"], {
      encoding: "utf8", timeout: 2000, windowsHide: true, stdio: ["ignore", "pipe", "ignore"],
    });
    const codepage = Number(/\bACP\s+REG_SZ\s+(\d+)/i.exec(String(out))?.[1]);
    ansiEncodingCache = ANSI_CODEPAGE_LABELS[codepage] ?? null;
  } catch { /* reg 가 없거나 막혔다 — Intl 추측으로 */ }
  return ansiEncodingCache ?? undefined;
}

function resolvedSystemLocale(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().locale ?? "";
  } catch {
    return "";
  }
}

/** POSIX-style absolute path (e.g. "/workspace", "/app/src") — never a real Windows absolute path
 * (those start with a drive letter, e.g. "C:\..."), so on win32 `path.resolve` would otherwise anchor
 * a leading "/" at the current drive's root instead of treating it as workspace-relative. */
const POSIX_ABSOLUTE_NO_DRIVE = /^\//;

/** Generic devcontainer/container-style segment names that conventionally denote "the workspace/project
 * root" itself (e.g. "cd /workspace", "cd /app"). Deliberately narrow: a real absolute path the model
 * references on purpose (e.g. "/etc", "/tmp") must NOT be reinterpreted as the workspace root — it
 * stays outside the workspace and is rejected by the normal boundary check the caller applies to the
 * result of this function. */
const WORKSPACE_ROOT_PLACEHOLDER_SEGMENTS = new Set(["workspace", "workspaces", "app", "project", "repo", "repository", "code"]);

/**
 * Resolve candidate directories for a `cd <dir> && ...` prefix, in preference order. Normally just
 * `path.resolve(workspaceRoot, dir)` (the literal interpretation) — this is kept as the first
 * candidate unconditionally: a leading "/" with no drive letter is legitimately "root of the current
 * drive" on Windows, and that's sometimes exactly where the target really is (e.g. `os.tmpdir()`-style
 * paths on some Windows Node builds resolve this way).
 *
 * On win32, when `dir` is ALSO POSIX-style absolute (no drive letter), two more candidates are tried:
 * models commonly write `cd /workspace && <cmd>` using a POSIX/container placeholder for the workspace
 * root even when actually running on Windows, which the literal interpretation above would anchor at
 * the current drive's root instead of landing inside workspaceRoot. So also try the path as a real
 * subfolder under the workspace, and — only when the leading segment is a known root-placeholder name
 * — the workspace root itself with that segment stripped (covers both bare "/workspace" and
 * "/workspace/src/utils"). The caller still verifies every candidate stays inside the workspace and
 * exists on disk before trusting it, so a non-placeholder POSIX path (e.g. "/etc") that doesn't resolve
 * to a real subfolder is correctly left rejected.
 */
export function resolveCdTargetCandidates(workspaceRoot: string, dir: string, platform: RunnerPlatform = currentPlatform()): string[] {
  // Use the platform-specific path namespace explicitly (not the ambient `path` module) so this
  // function is deterministic under an explicit `platform` override regardless of the host OS running
  // the test. At the real call site (default param), `platform` always matches the host, so this is
  // equivalent to the host's native `path.resolve`.
  const p = platform === "win32" ? win32Path : posixPath;
  const literal = p.resolve(workspaceRoot, dir);
  if (platform !== "win32" || !POSIX_ABSOLUTE_NO_DRIVE.test(dir)) {
    return [literal];
  }
  const candidates = [literal];
  const segments = dir.replace(/^\/+/, "").split("/").filter(Boolean);
  candidates.push(p.resolve(workspaceRoot, segments.join(p.sep)));
  if (segments.length > 0 && WORKSPACE_ROOT_PLACEHOLDER_SEGMENTS.has(segments[0].toLowerCase())) {
    candidates.push(p.resolve(workspaceRoot, segments.slice(1).join(p.sep)));
  }
  return candidates;
}

// cmd.exe builtins that are NOT standalone executables — they must run via the shell on Windows.
const WINDOWS_CMD_BUILTINS = new Set([
  "dir", "type", "echo", "cd", "copy", "move", "del", "erase", "ren", "rename",
  "md", "mkdir", "rd", "rmdir", "cls", "set", "ver", "vol", "path", "pushd", "popd",
  "where", "tree", "more", "find", "findstr", "fc", "comp", "title", "date", "time", "assoc", "ftype",
]);

/**
 * Windows 에서 **PowerShell 별칭으로만 존재하는** 명령들 — QA v55.
 *
 * 이들에는 `.exe` 가 없다. 별칭은 PowerShell **안에서만** 살아 있으므로,
 * `execFile(shell:false)` 로 띄우면 `ENOENT` 로 끝난다.
 *
 * 종전 주석은 이들을 `POSIX_ONLY_COMMANDS` 에서 일부러 빼면서 *"PowerShell 이 별칭으로
 * 내주니 동작한다"* 고 적었다. 별칭이 있다는 것은 맞지만 **그 별칭에 닿는 경로가 없었다** —
 * 아래 `resolveTokenizedCommand` 가 이들을 "평범한 실행 파일" 로 분류해 곧장 띄웠기 때문이다.
 * 그래서 힌트도 없이 `ENOENT` 만 났다.
 *
 * 실측(v55): Git Bash 가 PATH 에 없는 보통의 Windows 환경에서
 * `ls · cat · pwd · ps · clear` 가 전부 `ENOENT`. VS2022 도구 창에서 난
 * `spawn pwd ENOENT (no output captured)` 가 바로 이것이다. (Git Bash 가 PATH 에 있으면
 * `pwd.exe` 가 잡혀 **우연히** 동작하므로, 개발 기계에서는 잘 드러나지 않는다.)
 *
 * **여기에 넣지 않은 것들, 그리고 그 이유:**
 *
 * - `sort` — `sort.exe` 가 실제로 있다. 별칭(`Sort-Object`)으로 돌리면 텍스트가 아니라
 *   객체를 정렬하게 되어 의미가 바뀐다.
 * - `diff` — `Compare-Object` 는 **인자를 문자열로** 비교한다. 실측: `diff a.txt b.txt` 가
 *   파일 *이름* 두 개를 비교해 "둘이 다르다" 는 그럴듯한 답을 내고 내용은 보지도 않는다.
 *   조용히 틀린 답이라 실패보다 나쁘다 — 대신 `POSIX_ONLY_COMMANDS` 로 보내 힌트를 준다.
 * - `echo` · `dir` · `type` · `del` — 이미 `WINDOWS_CMD_BUILTINS` 로 셸을 탄다.
 */
const WINDOWS_POWERSHELL_ALIASES = new Set([
  "pwd", "ls", "cat", "clear", "ps", "rm", "cp", "mv", "kill", "sleep",
]);

/**
 * PowerShell cmdlet 이름 — 승인된 동사 + `-` + 명사 (종합 QA 2026-10-17, A3).
 *
 * `Get-ChildItem` · `Get-Content notes.md` · `Set-Content …` · `New-Item …` 처럼 cmdlet 하나로 된 명령이 전부
 * `spawn Get-ChildItem ENOENT` 였다. 셸 없이 띄울 수 있는 토큰이라 `execFile` 로 곧장 갔는데, cmdlet 은 실행 파일이
 * 아니다. 위 별칭 목록과 같은 결함을 이름 **형태**로 고친다 — cmdlet 은 수천 개라 목록으로는 끝이 없다.
 *
 * 좁히는 조건: 경로·확장자가 없는 이름이고(`Get-Thing.exe` 는 사용자가 실행 파일을 지목한 것), 동사가 PowerShell 의
 * 승인된 동사이며(`Foo-Bar` 같은 평범한 실행 파일 이름은 그대로 간다), PATH 에 같은 이름의 실행 파일이 없을 때.
 * 경계 판정(`classifyBashCommand`)은 이보다 먼저 같은 명령 문자열로 끝났다 — 여기는 띄우는 방법만 고른다.
 */
const POWERSHELL_APPROVED_VERBS = new Set([
  "add", "clear", "close", "copy", "enter", "exit", "find", "format", "get", "hide", "join", "lock", "move", "new", "open",
  "optimize", "pop", "push", "redo", "remove", "rename", "reset", "resize", "search", "select", "set", "show", "skip", "split",
  "step", "switch", "undo", "unlock", "watch", "backup", "checkpoint", "compare", "compress", "convert", "convertfrom",
  "convertto", "dismount", "edit", "expand", "export", "group", "import", "initialize", "limit", "merge", "mount", "out",
  "publish", "restore", "save", "sync", "unpublish", "update", "approve", "assert", "build", "complete", "confirm", "deny",
  "deploy", "disable", "enable", "install", "invoke", "register", "request", "restart", "resume", "start", "stop", "submit",
  "suspend", "uninstall", "unregister", "wait", "debug", "measure", "ping", "repair", "resolve", "test", "trace", "connect",
  "disconnect", "read", "receive", "send", "write", "block", "grant", "protect", "revoke", "unblock", "unprotect", "use",
  "foreach", "where", "sort", "tee",
]);
const CMDLET_NAME = /^([A-Za-z]+)-[A-Za-z][A-Za-z0-9]*$/;
/** 따옴표 없이 넘겨도 안전한 PowerShell 매개변수 이름 — 영숫자뿐이라 어떤 메타문자도 없다. */
const POWERSHELL_PARAMETER_NAME = /^-[A-Za-z][A-Za-z0-9]*$/;

function isPowerShellCmdletName(file: string): boolean {
  const match = CMDLET_NAME.exec(file);
  if (!match || !POWERSHELL_APPROVED_VERBS.has(match[1]!.toLowerCase())) return false;
  return !executableOnPath(file);
}

/** PATH 에 이 이름의 실행 파일이 있는가 — 있으면 사용자가 그것을 뜻한 것이다. */
function executableOnPath(name: string): boolean {
  const declared = (process.env.PATHEXT ?? ".COM;.EXE;.BAT;.CMD").split(";").filter(Boolean);
  const extensions = [...new Set(["", ...declared, ...declared.map((ext) => ext.toLowerCase())])];
  for (const dir of (process.env.PATH ?? "").split(nodePath.delimiter)) {
    if (!dir) continue;
    for (const ext of extensions) {
      try {
        if (existsSync(nodePath.join(dir, name + ext))) return true;
      } catch { /* 읽을 수 없는 PATH 항목은 건너뛴다 */ }
    }
  }
  return false;
}

// Command basenames that are commonly `.cmd`/`.bat` shims on Windows and so are not directly
// launchable by execFile(shell:false). These must run through cmd.exe.
const WINDOWS_SHIM_COMMANDS = new Set([
  "npm", "npx", "pnpm", "yarn", "bun", "tsc", "vsce", "vitest", "jest", "prettier",
  "eslint", "ng", "next", "vite", "nest", "cdk", "tsx", "ts-node", "nodemon", "webpack",
]);

/**
 * PowerShell 안에서 cmdlet · 함수로 풀리는 짧은 이름 — 인자를 PowerShell 문법으로 읽는다(`echo (1+2)` 는 `Write-Output (1+2)`).
 * `where` · `fc` · `set` 은 별칭을 지우므로(`powershellScript`), `find` · `findstr` · `tree` · `more` · `comp` 는 실행 파일이라 넣지 않는다.
 */
const POWERSHELL_EXPRESSION_HEADS = new Set([
  ...WINDOWS_POWERSHELL_ALIASES,
  "echo", "dir", "type", "copy", "move", "del", "erase", "ren", "md", "mkdir", "rd", "rmdir", "cd",
]);

/**
 * 첫 토큰 뒤 인자에 **따옴표 밖** PowerShell 문법이 있는가 — 낱말 머리의 `(` · `{` · `@(` · `@{` · `-이름:값`, 그리고 낱말 안의
 * 쉼표(배열). 낱말 가운데의 괄호(`foo(1).txt`)는 파일 이름일 수 있어 보지 않는다. 인자 자리의 `[math]::Pi` 는 PowerShell 에서도
 * 글자라(실측) 보지 않는다. 토크나이저를 통과한 원문만 오므로 `$` · `;` · `|` · 백틱은 따옴표 밖에 없다.
 */
function hasPowerShellArgumentSyntax(source: string): boolean {
  let quote: string | undefined;
  let tokenIndex = -1;
  let atTokenStart = true;
  for (let i = 0; i < source.length; i += 1) {
    const c = source[i]!;
    if (quote) {
      if (c === quote) quote = undefined;
      continue;
    }
    if (/\s/.test(c)) { atTokenStart = true; continue; }
    if (atTokenStart) {
      tokenIndex += 1;
      atTokenStart = false;
      if (tokenIndex > 0) {
        const next = source[i + 1] ?? "";
        if (c === "(" || c === "{" || (c === "@" && (next === "(" || next === "{"))) return true;
        if (c === "-" && /^-[A-Za-z][A-Za-z0-9]*:/.test(source.slice(i, i + 64))) return true;
      }
    }
    if (c === "'" || c === "\"") { quote = c; continue; }
    if (c === "," && tokenIndex > 0) return true;
  }
  return false;
}

/**
 * Resolve how to launch a tokenized (shell-free) command. The tokens are [executable, ...args].
 * On Windows, executables that are actually cmdlets/aliases or `.cmd`/`.bat` shims cannot be run by
 * execFile(shell:false), so they are re-wrapped through PowerShell via the call operator
 * (reconstructed from `tokens` with buildPowerShellCommandLine — never from the original source
 * string, so a single-quoted metachar stays inert). POSIX runs tokens directly.
 */
export function resolveTokenizedCommand(tokens: string[], env: CommandEnvironment = currentEnvironment(), source?: string): ResolvedCommand {
  const [file, ...args] = tokens;
  if (env.platform !== "win32") {
    return { file, args, viaShell: false };
  }
  const base = file.toLowerCase().replace(/\.(exe|cmd|bat|com)$/i, "").replace(/^.*[\\/]/, "");
  const needsShell = WINDOWS_CMD_BUILTINS.has(base)
    || WINDOWS_SHIM_COMMANDS.has(base)
    // 별칭은 PowerShell 안에서만 산다 — 직접 띄우면 ENOENT 다 (v55).
    || WINDOWS_POWERSHELL_ALIASES.has(base);
  /*
   * **PowerShell 식은 원문 그대로 PowerShell 에 넘긴다** — 2026-10-29 QA1029 F (CLI-BUG-005).
   *
   * 아래 두 갈래는 토큰을 하나씩 작은따옴표로 감싼다. 평범한 인자에는 맞지만, 인자 자체가 PowerShell 문법이면 그 문법이 글자가
   * 된다. 실측(종전, 종료 코드 0 — 조용한 오답):
   *
   * ```text
   * Write-Output (1+2)          → "(1+2)"            (기대 3)
   * Write-Output ("a" + "b")    → "(a" / "+" / "b)"  (토크나이저가 따옴표를 벗긴 뒤 세 인자가 됐다)
   * Get-ChildItem -Exclude a,b  → 패턴 'a,b' 하나    (배열이 아니라)
   * Get-Content -TotalCount:2 x → '-TotalCount:2' 가 위치 인자
   * ```
   *
   * `$x` · `;` · `|` 처럼 토크나이저가 거절하는 문법은 이미 원문 경로(`resolveShellCommand(command)`)로 갔다. 괄호 · `@( )` ·
   * `{ }` · 쉼표 · `-이름:값` 은 토크나이저가 통과시켜 이 자리에서 글자가 됐다. 그래서 cmdlet · PowerShell 별칭 머리에 그런
   * 인자가 있으면 원문을 넘긴다. 첫머리가 식인 명령(`(Get-Date).Year` · `[IO.File]::Delete(…)`)은 **넘기지 않는다** — 종전처럼
   * 실행 파일로 띄워 ENOENT 로 보이게 실패한다(조용한 오답이 아니고, 넘기면 메서드 호출이 판정 없이 돈다 — 독립 검토 MEDIUM).
   *
   * 보안 경계: 분류(`classifyBashCommand`)는 호출자가 **같은 원문**으로 이미 끝냈다 — 원문 경로는 토큰화가 실패한 모든 명령이
   * 이미 타는 길이다. 다만 이 경로가 새로 평가하게 된 식이 분류기의 빈틈에 닿았다(독립 검토, 실행 확인) — `BashValidation` 에서
   * 함께 막았다: 괄호 본문을 겹겹이 명령으로 다시 읽고(`topLevelParenBodies` — `Write-Output (del (Join-Path . src) -Recurse)` 가
   * critical), 판정할 수 없는 식(메서드 호출 · `New-Object` · 큰따옴표 안 `$(…)` · 식으로 만든 인자)은 opaque 로 묻는다(`hasDynamicShellCode`).
   *
   * 좁히는 조건: `.cmd` shim(npm · npx …)과 실행 파일 기반 cmd 이름(`where` · `findstr` …)은 넣지 않는다 — 그들의 인자는 POSIX 식
   * 글자다(`npx eslint --ext .ts,.js` · `npx prettier --write {a,b}.ts`). 원문으로 넘기면 PowerShell 이 쉼표를 배열로, 중괄호를
   * 스크립트 블록으로 바꾼다. 셸 없이 띄우는 평범한 실행 파일(git · node · python)은 이 함수가 원래 PowerShell 을 거치지 않는다.
   */
  if (source !== undefined && env.shell === "powershell"
    && (POWERSHELL_EXPRESSION_HEADS.has(base) || (!needsShell && isPowerShellCmdletName(file))) && hasPowerShellArgumentSyntax(source)) {
    return resolveShellCommand(source, env);
  }
  if (!needsShell && isPowerShellCmdletName(file)) {
    // cmdlet 의 `-Path` · `-ItemType` 은 **매개변수 이름**이다 — 따옴표로 감싸면 문자열 인자가 되어
    // "위치 매개 변수를 찾을 수 없습니다" 로 실패한다(실측). 이름 모양(`-` + 영숫자)만 그대로 두고 나머지는 종전처럼 감싼다.
    const line = `& ${quoteForPowerShell(file)} ${args.map((arg) => (POWERSHELL_PARAMETER_NAME.test(arg) ? arg : quoteForPowerShell(arg))).join(" ")}`.trimEnd();
    return resolveShellCommand(line, env);
  }
  if (needsShell) {
    // Windows environment → PowerShell: wrap via the call operator (`& 'cmd' 'arg'`) with PowerShell
    // quoting, rebuilt from tokens (never the raw source) so single-quoted metachars stay inert.
    return resolveShellCommand(buildPowerShellCommandLine(tokens), env);
  }
  // Plain executable (node, git, python, ...): execFile resolves .exe via PATHEXT.
  return { file, args, viaShell: false };
}

// Windows 에서 **그대로는 쓸 수 없는** POSIX 도구들 — 힌트가 없으면 오류가 불투명하다.
//
// 별칭이 있어 실제로 동작하는 것들(`ls` `cat` `pwd` `rm` `cp` `mv` `ps` `kill` `clear` `sleep`)은
// 여기 넣지 않는다 — 대신 `WINDOWS_POWERSHELL_ALIASES` 로 **셸을 타게** 해서 정말 동작하게
// 했다(v55). 종전에는 이 목록에서 빼기만 하고 셸로 보내지는 않아, "동작한다" 고 적힌 명령들이
// 힌트도 없이 `ENOENT` 로 끝났다.
//
// `sort` 는 `sort.exe` 가 있어 동작하므로 양쪽 어디에도 넣지 않는다.
// `diff` 는 **동작하는 척 틀린 답을 내므로** 여기에 있다 — 위 주석의 실측을 보라.
const POSIX_ONLY_COMMANDS = new Set([
  "touch", "grep", "sed", "awk", "which", "chmod", "chown", "ln",
  "head", "tail", "wc", "uniq", "cut", "tr", "df", "du", "tar",
  "gzip", "gunzip", "man", "less", "diff",
]);

/**
 * Plan 127 (D-06): PowerShell equivalents for the utilities a model reaches for most often when a
 * command fails and it wants to trim the output. A generic "use a cmdlet" line was not enough — the
 * reported run retried `| head -30` four times — so name the replacement for the actual command.
 *
 * Plan 127.1 (D-06 follow-up): every string here is EXECUTED by a regression test against a fixture
 * with known content, because a plausible-but-wrong suggestion is worse than none — the model retries
 * it instead of the failing command. The first version of this map said `wc` → `Measure-Object -Line`,
 * which is wrong twice over:
 *   1. Piping FILES into it (`Get-ChildItem *.ts | Measure-Object -Line`) counts OBJECTS, so it returns
 *      the file count (223) as if it were the line count (44638) — no error, just a wrong answer.
 *      Content has to go through Get-Content first.
 *   2. Even then it is not `wc -l`: Measure-Object skips blank lines (41680 vs 44638 on this repo).
 * Both facts are stated in the hint so the model does not have to rediscover them.
 */
export const POWERSHELL_EQUIVALENTS: Record<string, string> = {
  head: "Select-Object -First N for piped output (Get-Content <file> -TotalCount N for a file)",
  tail: "Select-Object -Last N for piped output (Get-Content <file> -Tail N for a file)",
  // Counting lines ACROSS files needs Get-Content in between; piping FileInfo objects straight into
  // Measure-Object silently counts files instead. Measure-Object also ignores blank lines, so it is not
  // a drop-in `wc -l` — say so rather than let the model trust a number that is quietly short.
  wc: "(Get-Content <file> | Measure-Object -Line).Lines, or `Get-ChildItem -Recurse -Filter *.ts | Get-Content | Measure-Object -Line` across files — note Get-Content must be in the pipe (piping files straight into Measure-Object counts FILES, not lines) and Measure-Object skips blank lines, so it undercounts vs `wc -l`",
  grep: "Select-String",
  touch: "New-Item (guard with Test-Path; New-Item -Force truncates an existing file)",
  which: "(Get-Command <name>).Source",
  sed: "-replace, e.g. (Get-Content <file>) -replace 'a','b'",
  uniq: "Sort-Object -Unique (Get-Unique only dedupes ALREADY-sorted input)",
  cut: "ForEach-Object { ($_ -split 'sep')[i] }",
  // Compare-Object 에 파일 경로를 그대로 넘기면 **이름 두 개를 문자열로** 비교한다. 실측:
  // `Compare-Object 'a.txt' 'b.txt'` 가 내용은 보지도 않고 "둘이 다르다" 를 낸다. 파일을
  // 비교하려면 Get-Content 가 반드시 사이에 있어야 하므로, 그 사실을 힌트에 적는다.
  diff: "Compare-Object (Get-Content <a>) (Get-Content <b>) — Get-Content must be in between; passing the PATHS compares the two filenames as strings and never reads the files",
};

/**
 * Plan 64 (RC-2): when a bash command fails on Windows, return a hint if the command invokes a
 * POSIX-only utility. `&&` and `;` short-circuit on failure, so a command name AFTER one of them is not
 * evidence of anything — it may never have run. Scanning every segment previously misdirected the model
 * toward a downstream POSIX command (e.g. `head` in `cd /workspace && git status | head`) when the real
 * failure was an earlier segment (the `cd`), causing it to "fix" the wrong thing.
 *
 * Plan 127 (D-06): that rationale is about SHORT-CIRCUITING, which pipes do not do — every stage of a
 * pipeline is spawned, so `head` in `npm run build | head -30` really did run and really did fail with
 * CommandNotFoundException. Restrict the short-circuit reasoning to `&&`/`||`/`;` (still only the first
 * statement is considered), then scan every PIPE stage within that statement. Plan 64's own example
 * still yields no hint, because `head` there sits in a later `&&` statement.
 */
/**
 * cmd.exe **문법**이라 PowerShell 로 그대로 옮겨지지 않는 것 — QA v63.
 *
 * `POSIX_ONLY_COMMANDS` 와 다르다. 저쪽은 "그 도구가 없다"(설치하면 된다)이고, 이쪽은
 * "이 셸에서는 문법이 다르다"(설치할 것이 없다)다. 두 사유를 같은 문장으로 말하면
 * 사용자가 없는 패키지를 찾아 나선다.
 */
const CMD_ONLY_SYNTAX: Record<string, string> = {
  set: "PowerShell uses `$env:NAME = 'value'` to set an environment variable and `$env:NAME` to read it; `set NAME=value` is cmd.exe syntax and does not carry over",
};

export function posixOnlyCommandHint(command: string, platform: RunnerPlatform = currentPlatform()): string | undefined {
  if (platform !== "win32") return undefined;
  // Only the first statement is guaranteed to have run; within it, every pipe stage is spawned.
  const [firstStatement] = command.split(/&&|\|\||;/);
  for (const stage of (firstStatement ?? "").split("|")) {
    const name = stage.trim().split(/\s+/)[0]?.toLowerCase().replace(/^.*[\\/]/, "");
    if (!name) continue;
    const syntax = CMD_ONLY_SYNTAX[name];
    if (syntax) return `'${name}' is cmd.exe syntax, not a program. ${syntax}.`;
    if (!POSIX_ONLY_COMMANDS.has(name)) continue;
    const equivalent = POWERSHELL_EQUIVALENTS[name];
    const replacement = equivalent
      ? `Use ${equivalent} instead`
      : "Use a PowerShell cmdlet instead — e.g. Select-String for 'grep', New-Item for 'touch', Get-Content for 'cat'";
    return `'${name}' is not available in Windows PowerShell (the default tool shell). ${replacement}, or install the tool. (If you are actually on macOS/Linux, set the connectCode.tools.shell.os setting to mac/linux.)`;
  }
  return undefined;
}

/**
 * `Select-Object -First N` · `-Index` 가 **앞 명령을 멈춘** PowerShell 파이프인가 (2026-10-29, 사용자 보고).
 *
 * 그 단계는 필요한 개수를 받으면 위쪽 파이프라인을 멈추고, PowerShell 은 돌던 네이티브 프로세스를 끊어 `$LASTEXITCODE`
 * 를 -1 로 둔다. 래퍼가 그 값을 그대로 내므로 프로그램이 성공했어도 종료 코드는 4294967295 였다. 실측(제품 래퍼,
 * 5,000줄 출력):
 *
 * ```text
 * exit 0 · 꼬리 없음                     → 0
 * exit 0 · | Select-Object -First 10     → 4294967295   (`select -f 10` · `-Index 3` · `-Skip 5 -First 3` 도 같다)
 * exit 1 · | Select-Object -First 10     → 4294967295   (실패도 지워진다)
 * exit 0/1 · | Select-Object -Last 10    → 0 / 1        (끝까지 읽으므로 보존)
 * 3줄 · | Select-Object -First 10        → 0            (끊긴 적이 없다)
 * ```
 *
 * 그래서 `git log | Select-Object -First 20` 이 실패한 도구 호출로 세어져 실패 예산을 태웠다. 이 경우를 **실패도 성공도
 * 아닌 "모름"** 으로 보고한다 — 실패로 두면 거짓이고, 0 으로 두면 증명할 수 없다. 출력은 진짜이므로 그대로 보인다.
 * 명령은 고치지 않는다: `-Wait` 를 붙이면 `Get-ChildItem -Recurse | Select -First 5` 가 전부를 걷고 끝없는 생산자는
 * 시간 초과까지 매달린다.
 *
 * PowerShell 은 매개변수 이름의 유일한 접두어를 받는다. `-f` 는 `-First` 뿐이고, `-i` · `-in` 은 `-InputObject` 와
 * 겹쳐 오류라 `-ind` 부터 센다.
 *
 * 진짜 -1 실패를 "모름" 으로 덮지 않도록 셋을 더 본다(독립 검토 M-2, 실측):
 *
 * ```text
 * 마지막 문장만        `… | Select -First 3; node -e "process.exit(-1)"` 의 -1 은 뒤 명령의 것이다
 * -Wait (-wai~)       위쪽을 멈추지 않는다 → 5,000줄 exit 0 이 0
 * (cmd) · $x 가 위쪽   먼저 끝까지 돈다 → exit 0 · 1 이 그대로, 1줄 exit -1 은 -1 그대로
 * 줄 수               끊겼다면 N 개를 받았다. 한 개는 한 줄 이상이다(빈 줄 5개 → 5줄, ErrorRecord 3개 → 9줄,
 *                     `-Index 0,1` → 2줄). 그래서 Select 가 마지막 단계인데 stdout 이 N 줄보다 짧으면 끊긴 적이 없다
 * ```
 */
const SELECT_STOPS_UPSTREAM = /^-(?:f(?:i(?:r(?:st?)?)?)?|ind(?:ex?)?)(?::|$)/i;
const SELECT_WAIT = /^-wai(?:t)?(?::|$)/i;

export const SELECT_FIRST_EXIT_NOTE =
  "Exit status unknown: `Select-Object -First N` stopped the upstream command early (PowerShell then reports -1). " +
  "The output above is real, but pass/fail is not known. To get a real exit status, limit output with the program's own options " +
  "(e.g. `pytest -q --tb=line --maxfail=5`) or use `Select-Object -Last N`, which keeps the exit code.";

/** 이 단계가 네이티브 프로그램 없이 PowerShell 안에서만 도는가 — 머리가 cmdlet 이름이거나 PowerShell 별칭이고 식 · 호출 문법이 없다. */
function isPowerShellOnlyStage(stage: string): boolean {
  const text = stage.trim();
  if (!text || /[({$&`]/.test(text)) return false;
  const head = text.split(/\s+/)[0]!;
  return POWERSHELL_EXPRESSION_HEADS.has(head.toLowerCase()) || isPowerShellCmdletName(head);
}

/** `stdout` 은 절단 전 전체 출력이다. 없으면 줄 수 조건을 보지 않는다. */
export function pipelineStoppedBySelectFirst(command: string, exitCode: unknown, shell: ShellKind, stdout?: string, stderr?: string): boolean {
  if (shell !== "powershell" || (exitCode !== -1 && exitCode !== 4294967295)) return false;
  // 따옴표 · 괄호 밖에서 문장(`||` · `&&` · `;` · 줄바꿈)과 단계(단일 `|`)로 나눈다.
  let statement: string[] = [];
  const statements: string[][] = [];
  // 이 문장 앞이 `&&` · `||` 였는가 — 조건부로 이어진 꼬리는 건너뛰지 않는다(아래).
  const afterLogic: boolean[] = [];
  let nextAfterLogic = false;
  let start = 0;
  let quote: string | undefined;
  let depth = 0;
  const cut = (end: number, endsStatement: boolean, skip: number, logic = false): void => {
    statement.push(command.slice(start, end));
    start = end + skip;
    if (!endsStatement) return;
    if (statement.some((stage) => stage.trim())) { statements.push(statement); afterLogic.push(nextAfterLogic); }
    nextAfterLogic = logic;
    statement = [];
  };
  for (let i = 0; i < command.length; i += 1) {
    const c = command[i]!;
    if (quote) { if (c === "`" && quote === "\"") i += 1; else if (c === quote) quote = undefined; continue; }
    if (c === "`") { i += 1; continue; }
    if (c === "'" || c === "\"") { quote = c; continue; }
    if (c === "(" || c === "{" || c === "[") { depth += 1; continue; }
    if (c === ")" || c === "}" || c === "]") { depth = Math.max(0, depth - 1); continue; }
    if (depth > 0) continue;
    const pair = c + (command[i + 1] ?? "");
    if (pair === "||" || pair === "&&") { cut(i, true, 2, true); i += 1; }
    else if (c === "|") cut(i, false, 1);
    else if (c === ";" || c === "\n" || c === "\r") cut(i, true, 1);
  }
  cut(command.length, true, 0);
  /*
   * **`$LASTEXITCODE` 를 마지막으로 정했을 수 있는 문장**을 본다 — 1.7.4 재검증 VSCODE-R-003. 종전에는 비지 않은 마지막 문장만 보아
   * `echo a; node … | Select-Object -First 2; echo b` 가 `Exit: 4294967295` 였다. `$LASTEXITCODE` 는 네이티브 프로그램만 바꾼다(실측, 제품 래퍼):
   *
   * ```text
   * A | Select -First 2; echo b                  → 4294967295  (echo 는 cmdlet — -1 이 남는다)
   * A | Select -First 2; node -e "exit 0"        → 0           (네이티브가 덮는다 — 이 함수까지 오지 않는다)
   * A | Select -First 2; node -e "exit(-1)"      → 4294967295  (뒤 명령의 진짜 -1)
   * A | Select -First 2; echo b; node … exit(-1) → 4294967295  (진짜)
   * ```
   *
   * 그래서 끝에서부터 **PowerShell 만으로 도는 문장**(모든 단계의 머리가 cmdlet 이름 · PowerShell 별칭이고 `(` · `{` · `$` · `&` 가 없는 것)을
   * 건너뛴 문장을 본다. 머리를 모르면 네이티브로 보고 멈춘다(진짜 -1 을 덮지 않는 쪽). `;` · 줄바꿈으로 이어진 꼬리만 건너뛴다 — `&&` · `||`
   * 뒤의 꼬리는 앞 문장의 성패로 실행 여부가 갈리므로(`A | Select -First 5 || echo failed` 의 echo 는 A 가 진짜로 실패했을 때 돈다) 종전처럼
   * 실패로 둔다(독립 검토 M-2). 래퍼에서 "위쪽이 멈췄다" 를 직접 기록하는 방법은 없다 — PowerShell 이 그 사실을 내부 예외로만 처리하고 남기는
   * 것은 같은 -1 뿐이라, 글로 판정한다.
   */
  let index = statements.length - 1;
  while (index > 0 && !afterLogic[index] && statements[index]!.every(isPowerShellOnlyStage)) index -= 1;
  /*
   * 건너뛴 꼬리가 **실패했을** 수 있다(재검토 MEDIUM, 실측): `… | Select -First 2; Get-Content missing.txt` · `Remove-Item 없는폴더` · `Copy-Item 없음 b` 는
   * cmdlet 실패라 `$LASTEXITCODE` 를 -1 로 남긴 채 오류만 stderr 에 낸다 — "모름"(ok)으로 두면 진짜 실패를 덮는다. 래퍼는 `$LASTEXITCODE` 가 있으면
   * 그것으로 끝내므로 cmdlet 의 `$?` 는 종료 코드에 닿지 않는다. 그래서 꼬리를 건너뛴 경우에는 stderr 가 비어 있을 때만 모름으로 본다(래퍼 의미는 바꾸지 않는다).
   */
  if (index < statements.length - 1 && stderr !== undefined && stderr.trim() !== "") return false;
  const last = statements[index] ?? [];
  // `(cmd)` · `$x` 가 위쪽이면 먼저 끝까지 돌았다 — 그 -1 은 진짜다.
  if (last.length < 2 || /^[($]/.test(last[0]!.trim())) return false;
  return last.some((stage, index) => {
    if (index === 0) return false;
    const [name, ...args] = stage.trim().split(/\s+/);
    const base = (name ?? "").toLowerCase().replace(/^.*\\/, "");
    if ((base !== "select-object" && base !== "select") || args.some((arg) => SELECT_WAIT.test(arg))) return false;
    const flag = args.findIndex((arg) => SELECT_STOPS_UPSTREAM.test(arg));
    if (flag < 0) return false;
    if (stdout === undefined || index !== last.length - 1) return true;
    const value = args[flag]!.includes(":") ? args[flag]!.slice(args[flag]!.indexOf(":") + 1) : args[flag + 1] ?? "";
    const needed = /^-f/i.test(args[flag]!)
      ? (/^\d+$/.test(value) ? Number(value) : undefined)
      : (/^\d+(?:,\d+)*$/.test(value) ? new Set(value.split(",")).size : undefined);
    if (needed === undefined) return true;
    const lines = stdout === "" ? 0 : stdout.replace(/\r?\n$/, "").split(/\r?\n/).length;
    return lines >= needed;
  });
}

/**
 * Plan 78 (G-1): when a `python -m <module>` (or `pytest`-style) command FAILS, surface the most
 * likely reason — the module/tool is not installed in this environment — with the concrete venv+pip
 * fix. Local-model runs repeatedly hit "python -m pytest → Exit: unknown (no output)" because pytest
 * was never installed; without this hint the model just re-runs the same failing command. Returns
 * undefined when the failure clearly isn't a missing module (so it never masks a real error message).
 */
export function moduleNotFoundHint(command: string, stdout: string, stderr: string): string | undefined {
  const combined = `${stdout}\n${stderr}`;
  // Explicit Python signal — extract the named module.
  const explicit = /(?:No module named|ModuleNotFoundError:[^'"\n]*)['"]?([\w.]+)['"]?/.exec(combined);
  if (explicit) {
    return moduleHintText(explicit[1]);
  }
  // `python -m <module>` (or bare `pytest`/`pip`) that failed with NO output is almost always a missing
  // module/executable in this environment (e.g. Windows where `python -m pytest` produces no result).
  if (stdout.trim() || stderr.trim()) return undefined;
  // Only the first `&&`/`;`/pipe segment is guaranteed to have run — a later segment naming
  // python/pytest is not evidence of anything if an earlier segment already failed.
  const [firstSegment] = command.split(/&&|\|\||\||;/);
  const dashM = /\bpython3?\s+-m\s+([\w.]+)/.exec(firstSegment ?? "");
  if (dashM) return moduleHintText(dashM[1]);
  const bareTool = /^\s*(pytest|pip|pip3|black|ruff|flake8|mypy|uvicorn)\b/.exec(firstSegment ?? "");
  if (bareTool) return moduleHintText(bareTool[1]);
  return undefined;
}

function moduleHintText(module: string): string {
  return (
    `The Python module/tool "${module}" produced no result and may not be installed in this environment. ` +
    `Create a virtual environment and install it, then run the command via that venv — for example: ` +
    `"python -m venv venv && venv\\Scripts\\pip install ${module}" on Windows, or ` +
    `"python3 -m venv venv && venv/bin/pip install ${module}" on macOS/Linux.`
  );
}

// Plan 108 (T-5): common package-manager/CLI forms that start a persistent process (dev server, file
// watcher) rather than run-to-completion. These never exit on their own, so bash's timeout is the ONLY
// thing that ends them — worth calling out explicitly so the model doesn't just retry the same command.
const WATCH_MODE_COMMAND_RE = /\b(?:npm|pnpm|yarn)\s+run\s+(?:dev|start|watch|serve)\b|\bnpm\s+start\b|\b(?:vite|webpack|next|nodemon)\s+dev\b|--watch\b|\bnodemon\b/i;

/**
 * Plan 108 (T-5): when a command TIMED OUT (not merely failed), flag if it looks like a persistent
 * process (dev server / file watcher) rather than a one-shot command that got stuck — a model that
 * doesn't know this will often just retry the identical command, hitting the same timeout again.
 * Only meaningful alongside a timeout, so callers should gate this on `timedOut`.
 */
export function watchModeCommandHint(command: string): string | undefined {
  return WATCH_MODE_COMMAND_RE.test(command)
    ? "This looks like a persistent process (dev server / file watcher) that does not exit on its own — bash's timeout is what ended it, not a failure. Do not just retry it; if you need to check its output, run it in the background (e.g. with a log-file redirect) or use a short-lived one-shot command instead (e.g. a build/typecheck command that actually exits)."
    : undefined;
}

/**
 * Kill a spawned command's ENTIRE process tree, not just the direct child — the shared primitive
 * behind Plan 108's bash tree-kill (T-1) and SubagentRunner's worker cleanup (M-02), now also used by
 * the Goal/Plan/Completion verifier runners. Without this, `execFile`'s own `timeout` option (or a
 * plain `childProc.kill()`) only ever terminates the direct child; on Windows that child is usually
 * `powershell.exe`, and any grandchild it started (npm scripts, dev servers, test workers) survives as
 * an orphan holding the inherited stdio pipes open — which is both a resource leak ("zombie" processes
 * accumulating in the background across repeated goal/plan iterations) and, separately, the reason the
 * ORIGINAL execFile callback can hang forever (fixed per-call by each caller's own hard deadline).
 *
 * On Windows, `taskkill /T` walks the live process tree by parent PID regardless of how the child was
 * spawned. On POSIX, `process.kill(-pid, …)` targets a whole process GROUP, which only works when the
 * child was spawned with `detached: true` (making it its own group leader); callers that don't set
 * `detached` fall back to killing just the direct pid (still better than nothing).
 */
export function killProcessTree(pid: number | undefined, graceMs = 5000): void {
  if (pid === undefined) return;
  if (process.platform === "win32") {
    try {
      execFile("taskkill", ["/PID", String(pid), "/T", "/F"], { timeout: 10000 }, () => undefined);
    } catch {
      try { process.kill(pid, "SIGTERM"); } catch { /* already gone */ }
    }
    return;
  }
  try {
    process.kill(-pid, "SIGTERM");
    setTimeout(() => { try { process.kill(-pid, "SIGKILL"); } catch { /* gone */ } }, graceMs);
    return;
  } catch { /* not a group leader (no `detached: true` at spawn) — fall back to the single process */ }
  try {
    process.kill(pid, "SIGTERM");
    setTimeout(() => { try { process.kill(pid, "SIGKILL"); } catch { /* gone */ } }, graceMs);
  } catch { /* already gone */ }
}

/** A bash/verifier root process this module should be able to find descendants of later, even after
 * the root itself has exited. `spawnedAtMs` is the JS-side `Date.now()` captured right before spawn. */
export interface WindowsProcessRoot {
  pid: number;
  spawnedAtMs: number;
  /**
   * 호출자가 이 뿌리의 ChildProcess 를 아직 쥐고 있고 Node 가 그 exit 를 보지 못했다 (종합 QA 2026-10-17, J-G).
   * `holdsLiveChildHandle()` 로 **부르는 바로 그 순간** 판정해 넘긴다. 끝난 뿌리 · 레지스트리 경로는 넘기지 않는다.
   */
  liveHandle?: boolean;
}

/**
 * Node 가 이 자식의 exit 를 아직 보지 못했는가 (종합 QA 2026-10-17, J-G).
 *
 * Node 는 exit 를 받기 전까지 자식의 프로세스 핸들을 열어 둔다(`exitCode`·`signalCode` 는 exit 처리에서 핸들을 닫을 때
 * 함께 정해진다). Windows 는 핸들이 하나라도 열려 있는 프로세스의 PID 를 재사용하지 않으므로, 이것이 참인 동안 그 PID 는
 * 확실히 우리 뿌리다 — 생성 시각으로 확인할 필요가 없다. 진짜 ChildProcess 가 아니면(`exitCode` 가 없으면) 거짓이다.
 */
export function holdsLiveChildHandle(child: { pid?: number; exitCode?: number | null; signalCode?: string | null } | undefined): boolean {
  return child !== undefined && child.exitCode === null && child.signalCode === null;
}

interface WindowsProcessSnapshotEntry {
  pid: number;
  ppid: number;
  /** Unix epoch ms the process was created, or 0 when unavailable (e.g. access denied). */
  creationMs: number;
}

// Plan 109/111 (Z-D): enumerate (pid, ppid, creationDate) for every live process in one PowerShell call
// via Get-CimInstance, formatted as "pid,ppid,filetime" lines (CSV, not JSON — avoids DateTime
// serialization ambiguity across PowerShell versions). ToFileTimeUtc() gives a FILETIME (100ns ticks
// since 1601-01-01 UTC) as a value too large for a JS `number` to hold exactly, so it is parsed with
// BigInt below. $ErrorActionPreference stops a single protected/exited process from aborting the whole
// enumeration; CreationDate can be $null for some system processes, guarded explicitly.
const WINDOWS_PROCESS_SNAPSHOT_SCRIPT =
  "$ErrorActionPreference = 'SilentlyContinue'\n" +
  "Get-CimInstance Win32_Process | ForEach-Object {\n" +
  "  if ($_.CreationDate) { $ft = $_.CreationDate.ToFileTimeUtc() } else { $ft = 0 }\n" +
  "  \"$($_.ProcessId),$($_.ParentProcessId),$ft\"\n" +
  "}\n";

// FILETIME (100ns intervals since 1601-01-01 UTC) minus this constant, divided by 10000, yields Unix
// epoch milliseconds. Kept as BigInt: the raw FILETIME value exceeds Number.MAX_SAFE_INTEGER.
const FILETIME_UNIX_EPOCH_DIFF_100NS = 116444736000000000n;

// Small backward grace on the root's own spawnedAtMs when filtering candidate descendants by creation
// time — guards against clock/measurement skew between Date.now() at spawn and the OS's own
// CreationDate, without weakening the PID-reuse defense (a process created seconds before the root
// cannot be its descendant either way).
const PROCESS_CREATION_CLOCK_SKEW_MS = 3000;

/**
 * 스냅숏 한 번의 마감. 주기적 청소가 쓰는 값이다 — 실행 중에 도는 일이라 짧게 끊는다.
 *
 * 종료 시점의 flush 는 더 긴 값을 넘긴다(`FLUSH_SNAPSHOT_TIMEOUT_MS`, baseTools). 이 값이
 * 모든 경로에 하나였을 때 부하에서 스냅숏이 이 마감을 넘기면 빈 목록이 돌아왔고, 호출자는
 * 그것을 "죽일 자손이 없다" 로 읽었다 — **보지 못한 것을 없다고 답한** 셈이다(2026-09-25).
 */
export const WINDOWS_SNAPSHOT_TIMEOUT_MS = 8000;

/**
 * 첫 시도가 마감을 넘겼을 때 한 번 더 시도하는 마감 (종합 QA 2026-10-17, BUG-055).
 *
 * 스냅숏 한 번은 한가할 때 2~4초, CPU 가 넘치게 바쁘면 7~40초다(PowerShell 기동이 대부분이라
 * `-Property` 로 줄여도 그대로다 — 실측 중앙값 1.8초 대 1.6초). 8초 마감에 걸린 호출은 종전에 **아무것도
 * 죽이지 않은 채 조용히 돌아왔다.** 타임아웃 · 중단 · 주기 청소가 모두 이 길이라 고아가 종료까지 남았다.
 * 이 값은 종료 시점 flush 의 첫 마감(`FLUSH_SNAPSHOT_TIMEOUT_MS`, baseTools)과 같다.
 */
export const WINDOWS_SNAPSHOT_RETRY_TIMEOUT_MS = 30_000;

/** 스냅숏을 못 얻었으면(마감 초과 · 실행 실패 · 빈 출력) `undefined`. 빈 목록은 정상 결과가 아니다 — 최소한 질의한 PowerShell 자신이 있다. */
type WindowsProcessSnapshotResult = Promise<WindowsProcessSnapshotEntry[] | undefined>;
type WindowsProcessSnapshotQuery = (timeoutMs: number, real: (timeoutMs: number) => WindowsProcessSnapshotResult) => WindowsProcessSnapshotResult;

let snapshotQueryOverride: WindowsProcessSnapshotQuery | undefined;

/** 시험 전용: 느리거나 실패하는 스냅숏을 흉내 낸다(`real` 로 진짜 질의에 넘길 수도 있다). `undefined` 를 넘기면 원래대로 돌아온다. */
export function setWindowsProcessSnapshotQueryForTests(query: WindowsProcessSnapshotQuery | undefined): void {
  snapshotQueryOverride = query;
}

/**
 * 진행 중인 스냅숏 — 마감별로 하나 (종합 QA 2026-10-17, M-11).
 *
 * 하드 데드라인 · 중단 · 검증기 · 주기 청소가 저마다 `void killWindowsDescendants(...)` 로 스냅숏을 띄웠다. 과부하일수록
 * 그런 호출이 겹치고, 각자 PowerShell 을 하나씩(실패하면 재시도로 둘씩) 띄워 부하를 더 키웠다. 이제 같은 마감의 질의가
 * 이미 돌고 있으면 그 결과를 함께 기다린다. 끝난 결과는 보관하지 않는다 — 다음 호출은 새 스냅숏을 뜬다.
 * 마감별로 나누는 것은 짧은 마감(8초)에 끼어 종료 시점 flush(30초)가 먼저 포기하지 않게 하려는 것이다 — 마감 값이
 * 셋뿐이라 동시에 도는 PowerShell 도 많아야 셋이다.
 */
const inflightSnapshots = new Map<number, WindowsProcessSnapshotResult>();

/** 스냅숏 실패를 이미 알렸는가 — 다음 성공까지 같은 줄을 반복하지 않는다 (종합 QA 2026-10-17, LOW). */
let snapshotFailureReported = false;

function queryWindowsProcessSnapshot(timeoutMs = WINDOWS_SNAPSHOT_TIMEOUT_MS): WindowsProcessSnapshotResult {
  const inflight = inflightSnapshots.get(timeoutMs);
  if (inflight) return inflight;
  const query = snapshotQueryOverride ? snapshotQueryOverride(timeoutMs, queryWindowsProcessSnapshotReal) : queryWindowsProcessSnapshotReal(timeoutMs);
  const shared = query.catch(() => undefined).finally(() => inflightSnapshots.delete(timeoutMs));
  inflightSnapshots.set(timeoutMs, shared);
  return shared;
}

function queryWindowsProcessSnapshotReal(timeoutMs: number): WindowsProcessSnapshotResult {
  return new Promise((resolve) => {
    const exe = process.env.CONNECT_CODE_POWERSHELL_EXE || "powershell.exe";
    execFile(
      exe,
      ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", encodePowerShellCommand(WINDOWS_PROCESS_SNAPSHOT_SCRIPT)],
      { timeout: timeoutMs, maxBuffer: 16 * 1024 * 1024 },
      (error, stdout) => {
        if (error || !stdout) { resolve(undefined); return; }
        const entries: WindowsProcessSnapshotEntry[] = [];
        for (const line of stdout.toString().split(/\r?\n/)) {
          const parts = line.trim().split(",");
          if (parts.length !== 3) continue;
          const pid = Number(parts[0]);
          const ppid = Number(parts[1]);
          if (!Number.isFinite(pid) || !Number.isFinite(ppid)) continue;
          let creationMs = 0;
          try {
            const fileTime = BigInt(parts[2]);
            if (fileTime > 0n) creationMs = Number((fileTime - FILETIME_UNIX_EPOCH_DIFF_100NS) / 10000n);
          } catch { /* malformed field — treat as unknown creation time */ }
          entries.push({ pid, ppid, creationMs });
        }
        resolve(entries);
      },
    );
  });
}

/**
 * Plan 109/111 (Z-D): kill every live descendant of the given root pids, even when a root itself has
 * already exited. `taskkill /PID <pid> /T /F` (killProcessTree above) walks the CURRENT parent-child
 * chain at call time — if the direct child already died (e.g. between soft-timeout and the hard
 * deadline, or a well-behaved success-path exit that left an orphaned grandchild), it fails with
 * "process not found" and any surviving grandchild is never found. Windows keeps each process's
 * ParentProcessId pointing at its original parent for that process's own lifetime regardless of
 * whether the parent is still alive, so a point-in-time CIM snapshot can still reconstruct the tree
 * rooted at a now-dead pid. `spawnedAtMs` guards against PID reuse: a live process is only treated as
 * a descendant if it was created at or after (within a small clock-skew grace of) the root's own spawn
 * time — an unrelated process that the OS later assigned the same pid predates the root and is skipped.
 * Batches multiple roots into a single snapshot call so the (relatively expensive) CIM enumeration cost
 * is paid once regardless of how many roots are being checked (see baseTools.ts's periodic janitor).
 *
 * 반환값 (종합 QA 2026-10-17, BUG-055): 스냅숏을 얻어 자손을 **찾아 보았으면** `true`, 못 얻었으면 `false`.
 * 종전에는 마감을 넘긴 호출이 빈 목록을 받아 "죽일 것이 없다" 와 똑같이 조용히 돌아왔다 — 보지 못한 것을
 * 없다고 답한 것이다. 할 일이 없는 경우(Windows 가 아니거나 root 가 비었음)는 `true`.
 * 첫 시도가 실패하면 `WINDOWS_SNAPSHOT_RETRY_TIMEOUT_MS` 로 **딱 한 번** 더 시도한다(`retry: false` 로 끈다;
 * 첫 마감이 이미 그 값 이상이면 재시도해도 같은 마감이라 하지 않는다). 그래도 못 얻으면 stderr 에 한 줄 남긴다.
 */
export async function killWindowsDescendants(
  roots: WindowsProcessRoot[],
  options: { snapshotTimeoutMs?: number; retry?: boolean } = {},
): Promise<boolean> {
  if (process.platform !== "win32" || roots.length === 0) return true;
  // 호출자가 `liveHandle` 을 판정한(그리고 아래에서 뿌리에 kill 을 보내는) 시각 — 스냅숏 대기 뒤 이보다 늦게 생긴 PID 주인은 우리 뿌리가
  // 아니다(r7 L1).
  const liveJudgedAtMs = Date.now();
  /*
   * 살아 있는 핸들의 뿌리는 생성 시각 없이 트리째 죽인다 (종합 QA 2026-10-17, J-G · 독립 검토 r5 LOW).
   *
   * 아래 뿌리 판정은 CIM 생성 시각에 기댄다. 그 값을 못 읽거나(creationMs = 0) 극부하 · AV 로 생성이 spawn 보다 3초 넘게 늦게
   * 찍히면 hung 뿌리도 그 직계 자식도 죽이지 않았다 — 하드 데드라인의 Windows 경로는 이것뿐이라(soft timeout 의 `taskkill /T` 는
   * 이미 실패했다) 뿌리가 남았다. 호출자가 아직 쥔 핸들이면 PID 재사용이 불가능하므로 확인 없이 한 번 보낸다. 판정 직후 같은
   * 동기 구간에서 띄워야 그 사이 exit 가 끼어들 틈이 가장 좁다 — 그래서 스냅숏을 기다리기 **전에** 보낸다.
   *
   * 뿌리만 죽인다 — `/T` 는 붙이지 않는다 (종합 QA 2026-10-17, r6 L1). `/T` 는 지금의 ParentProcessId 만 보고 트리를 걷는데, Windows 는
   * 부모가 죽어도 자식의 그 값을 바꾸지 않는다. 그래서 같은 PID 를 전에 쓴 프로세스가 남긴 고아까지 "자식" 으로 죽일 수 있었다.
   * 자손은 아래 스냅숏 경로가 생성 시각 가드(`creationMs < cutoff` 는 건너뜀)로 죽인다. 스냅숏을 못 얻으면 자손이 남을 수 있다.
   */
  const liveRootKills = roots.filter((root) => root.liveHandle === true).map((root) => new Promise<void>((resolve) => {
    execFile("taskkill", ["/PID", String(root.pid), "/F"], { timeout: 10000 }, () => resolve());
  }));
  const firstTimeoutMs = options.snapshotTimeoutMs ?? WINDOWS_SNAPSHOT_TIMEOUT_MS;
  let snapshot = await queryWindowsProcessSnapshot(firstTimeoutMs);
  if ((!snapshot || snapshot.length === 0) && options.retry !== false && firstTimeoutMs < WINDOWS_SNAPSHOT_RETRY_TIMEOUT_MS) {
    snapshot = await queryWindowsProcessSnapshot(WINDOWS_SNAPSHOT_RETRY_TIMEOUT_MS);
  }
  if (!snapshot || snapshot.length === 0) {
    // 종합 QA 2026-10-17 (LOW): 주기 청소가 5분마다 같은 원인으로 실패하면 같은 줄이 계속 쌓였다(한국어 고정이기도 했다).
    // 다른 `[tag]` 진단처럼 영어로, 실패가 이어지는 동안 한 번만 알린다. 스냅숏이 한 번 성공하면 다음 실패는 새로 알린다.
    if (!snapshotFailureReported) {
      snapshotFailureReported = true;
      safeDiagnosticWrite(process.stderr, `[bash] process snapshot unavailable; leftover descendant processes of ${roots.length} root(s) were not checked (further misses are not reported until a snapshot succeeds)\n`);
    }
    await Promise.all(liveRootKills);
    return false;
  }
  snapshotFailureReported = false;
  const byPpid = new Map<number, WindowsProcessSnapshotEntry[]>();
  const byPid = new Map<number, WindowsProcessSnapshotEntry>();
  for (const proc of snapshot) {
    byPid.set(proc.pid, proc);
    const list = byPpid.get(proc.ppid);
    if (list) list.push(proc); else byPpid.set(proc.ppid, [proc]);
  }
  const toKill = new Set<number>();
  for (const root of roots) {
    const cutoff = root.spawnedAtMs - PROCESS_CREATION_CLOCK_SKEW_MS;
    /*
     * 뿌리 PID 자체 (종합 QA 2026-10-17, H-3).
     *
     * 종전에는 뿌리를 검사 없이 죽였다(생성 시각 검사는 자식에만 있었다). 그런데 레지스트리는 끝난 뿌리를 10분 들고
     * 있으므로, 그 사이 OS 가 같은 PID 를 편집기 같은 무관한 프로세스에 주면 그 프로세스가 `taskkill /F` 를 맞았다.
     * 이제 스냅숏의 생성 시각이 spawn 시각과 시계 오차 범위 안일 때만 우리 뿌리로 보고 죽인다(생성 시각을 모르면
     * 죽이지 않는다 — 우리가 띄운 프로세스는 같은 사용자 소유라 생성 시각이 읽힌다).
     * 다른 프로세스가 그 PID 를 쥐고 있으면, 그 프로세스가 생기기 **전에** 만들어진 자식만 원래 뿌리의 자식이다 —
     * 뒤에 생긴 자식은 그 무관한 프로세스가 띄운 것이다.
     */
    const holder = byPid.get(root.pid);
    // 아직 쥔 핸들의 PID 는 재사용될 수 없다 — 그 PID 를 쥔 것은 생성 시각과 무관하게 우리 뿌리다. 그래야 `/T` 없이도 그 자식을
    // 이 걸음이 찾는다 (r6 L1). 생성 시각이 cutoff 보다 앞선 자식(옛 주인의 고아)은 아래 가드가 그대로 건너뛴다.
    // 단, 핸들은 판정 순간에만 쥔 것이다 (종합 QA 2026-10-17, r7 L1). 스냅숏을 기다리는 2–40초 사이에 뿌리가 끝나 Node 가 핸들을
    // 닫으면 그 PID 는 재사용될 수 있다 — 스냅숏의 주인이 판정 시각보다 **뒤에** 생겼다면 그것은 우리 뿌리일 수 없으므로 이 단축
    // 경로를 쓰지 않고 생성 시각 판정으로 돌아간다(거기서도 맞지 않으면 남으로 본다). 생성 시각을 모르면(0) 종전대로 핸들을 믿는다.
    const liveHandleHolds = root.liveHandle === true && !(holder !== undefined && holder.creationMs !== 0 && holder.creationMs > liveJudgedAtMs);
    const holderIsRoot = holder !== undefined && (liveHandleHolds || (holder.creationMs !== 0 && Math.abs(holder.creationMs - root.spawnedAtMs) <= PROCESS_CREATION_CLOCK_SKEW_MS));
    if (holderIsRoot) toKill.add(root.pid);
    // 뿌리 PID 를 쥔 남 (생성 시각을 모르는 경우 포함). 없으면 undefined — 뿌리가 이미 끝났고 PID 가 비어 있다.
    const stranger = holder !== undefined && !holderIsRoot ? holder : undefined;
    const frontier = [root.pid];
    const visited = new Set<number>([root.pid]);
    while (frontier.length > 0) {
      const pid = frontier.pop() as number;
      for (const child of byPpid.get(pid) ?? []) {
        if (visited.has(child.pid)) continue;
        if (child.creationMs !== 0 && child.creationMs < cutoff) continue; // predates the root — PID reuse guard
        // 남이 쥔 뿌리 PID 의 직계 자식은 그 남보다 먼저 생긴 것만 따라간다. 어느 한쪽의 생성 시각을 모르면 가릴 수 없으니 건너뛴다.
        if (pid === root.pid && stranger && !(child.creationMs !== 0 && stranger.creationMs !== 0 && child.creationMs < stranger.creationMs)) continue;
        visited.add(child.pid);
        toKill.add(child.pid);
        frontier.push(child.pid);
      }
    }
  }
  await Promise.all([...liveRootKills, ...[...toKill].map((pid) => new Promise<void>((resolve) => {
    execFile("taskkill", ["/PID", String(pid), "/F"], { timeout: 5000 }, () => resolve());
  }))]);
  return true;
}

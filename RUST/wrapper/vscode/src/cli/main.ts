import { statSync } from "node:fs";
import * as path from "node:path";
import { buildCliSettings, type CliOptions } from "./CliSettings.js";
import { OPERATION_MODES, type ConnectSettings } from "../config/schema.js";
import { CliArgumentError, parseCliArgs } from "./CliArgs.js";
import { readPromptFile, readPromptStream } from "./PromptFile.js";
import { subcommandHelp } from "./CliHelp.js";
import { CONNECT_CODE_VERSION } from "../version.js";
import { BROKEN_PIPE_EXIT_CODE, CliHarness, controlFileIgnoredNotice, isClosedPipeError } from "./CliHarness.js";
import { startWorkerHeartbeat } from "../engine/runtime/WorkerHeartbeat.js";
import { autoModeWarning } from "../ui/AutoModeWarning.js";
import { localizeRuntimeMessage, resolveLanguageSetting } from "../i18n/index.js";

/**
 * 설정을 읽기 **전** 단계의 문구를 사용자 언어로 — Plan 162 (QA v50 BUG-018).
 *
 * 인자 오류는 설정 파일을 열기도 전에 나므로 프로필의 언어를 알 수 없다. 프로세스 로캘로
 * 푼다 — 같은 파일의 "보낼 내용이 없습니다" 가 이미 한국어였으니, 언어를 알 수 없어서가
 * 아니라 그냥 빠져 있던 것이다.
 */
/**
 * 설정을 읽기 **전에** 나가는 문장을 그래도 사용자 언어로.
 *
 * QA v52: `src/cli.ts` 의 최상위 catch 도 이것을 쓴다. 거기로 떨어지는 오류는 드물지만,
 * 드문 만큼 사용자가 가장 당황하는 자리이기도 하다 — 마지막 방어선이 영어로만 말하면
 * 나머지를 다 번역한 보람이 없다.
 */
export function localizeEarly(message: string): string {
  return localizeRuntimeMessage(message, resolveLanguageSetting("auto", Intl.DateTimeFormat().resolvedOptions().locale));
}

export async function main(argv: string[]): Promise<void> {
  /*
   * `run` 밖(도움말 · 목록 · doctor)과 `run` 이 끝난 뒤의 끊긴 출력 (2026-11-04 QA BUG-029). 지금 실행이 듣고 있으면(`CliHarness`) 그쪽이 중단 · lease 해제를 맡고, 듣는 쪽이 이것뿐이면
   * 놓을 것이 없으니 조용히 끝낸다. 끝내는 것은 stdout 뿐이다 — stderr 만 닫히면 답을 받을 쪽은 살아 있다. 시작 단계의 설정 안내 · AUTO 경고가 stderr 라 그때 끝내면 모델을 부르지도 못한다(2차 검토 R4).
   * 곧바로 끝내지 않고 잠깐 둔다: 진행 중인 LOG 기록이 잠금을 쥔 채 죽으면 `LOG/*.jsonl.lock` 이 남아 다음 실행이 20초 기다린다(A3 재검증, 4/4).
   */
  let exitScheduled = false;
  for (const stream of [process.stdout, process.stderr]) {
    stream.on("error", (error: NodeJS.ErrnoException) => {
      if (!isClosedPipeError(error)) throw error;
      if (exitScheduled || stream !== process.stdout || stream.listenerCount("error") !== 1) return;
      exitScheduled = true;
      setTimeout(() => process.exit(BROKEN_PIPE_EXIT_CODE), 200);
    });
  }
  let parsed: ReturnType<typeof parseCliArgs>;
  try {
    parsed = parseCliArgs(argv);
  } catch (error) {
    if (error instanceof CliArgumentError) {
      process.stderr.write(`${localizeEarly(error.message)}\n`);
      process.exitCode = 2;
      return;
    }
    throw error;
  }
  const { command, positional, options } = parsed;
  /*
   * 버전 한 줄 — `--version` · `-v` · `-V` · `version` (4차 QA). 종전에는 "알 수 없는 명령" 과 도움말 전체가 나오고 exit 1 이었다.
   * 버전의 출처는 `CONNECT_CODE_VERSION`(슬래시 `/version` 과 같은 값)이다.
   */
  if (command === "--version" || command === "-v" || command === "-V" || command === "version") {
    process.stdout.write(`connect-code-cli ${CONNECT_CODE_VERSION}\n`);
    return;
  }
  /*
   * 서브커맨드 도움말 (4차 QA): `run --help` · `doctor -h` · `help sessions`. 종전에는 "알 수 없는 옵션" exit 2 였다.
   * `-h` 는 그 명령 뒤에 **그것 하나만** 올 때만 도움말이다 — `run "-h"` 같은 프롬프트 글과 구별되지 않으니 더 넓게 읽지 않는다.
   */
  const helpTarget = command === "help" ? positional[0] : command;
  const wantsSubcommandHelp = command === "help" ? positional.length > 0 : options.help === true || (argv.length === 2 && argv[1] === "-h");
  const subHelp = wantsSubcommandHelp ? subcommandHelp(helpTarget) : undefined;
  if (subHelp) {
    process.stdout.write(subHelp);
    return;
  }
  // 사용법을 따로 적지 않은 명령(호스트 전용 `ui-*` 등)에 `--help` 를 줘도 그 명령을 **실행하지 않는다** — 전체 도움말을 낸다.
  if (command !== "help" && options.help === true) {
    printHelp();
    return;
  }
  /*
   * `--help`와 `-h`도 도움말이다 (11회차 R11-5).
   *
   * 이전에는 `help`만 받았고 `--help`는 `Unknown command: --help`로 떨어졌다 — CLI에서 가장
   * 보편적인 관례가 사용법 대신 오류를 냈다. 인자 없이 실행하면 이미 도움말이 나오므로,
   * 두 형태를 같은 자리로 보내는 것으로 끝난다.
   */
  if (!command || command === "help" || command === "--help" || command === "-h") {
    printHelp();
    return;
  }
  /*
   * A mistyped --cwd used to be accepted in silence: the run created the directory, wrote its
   * `.connect-code` state there, and reported an empty workspace — so the user read "No undo
   * checkpoints" / "No sessions." as data loss rather than as a typo (measured 2026-08-23).
   *
   * Exit 2 matches the other argument errors (--mode/--permission-mode). The only internal caller
   * that passes --cwd is the sub-agent worker, whose worktree is created before the spawn and is
   * also the child's process cwd — it could not have run with a missing directory anyway.
   */
  if (options.cwd !== undefined) {
    const resolved = path.resolve(options.cwd);
    if (!statSync(resolved, { throwIfNoEntry: false })?.isDirectory()) {
      process.stderr.write(`${localizeEarly(`--cwd is not an existing directory: ${options.cwd}`)}\n`);
      process.exitCode = 2;
      return;
    }
  }
  let settings: ReturnType<typeof buildCliSettings>;
  try {
    settings = buildCliSettings(options);
  } catch (error) {
    // `--config` 가 연결을 정하지 못했으면 기본 서버로 키를 보내지 않고 멈춘다(1.7.4 재검증 CLI-R-001) — 다른 인자 오류와 같은 2.
    if (error instanceof CliArgumentError) {
      process.stderr.write(`${localizeEarly(error.message)}\n`);
      process.exitCode = 2;
      return;
    }
    throw error;
  }
  const harness = new CliHarness(settings, options);
  let code = 0;
  if (command === "run") {
    // 2026-11-04 QA BUG-010: 프롬프트가 파일로 오면 그 글이 곧 인자다. 이후 검사(빈 프롬프트 등)를 그대로 지난다.
    // 4차 QA: `run -` 는 표준 입력이 프롬프트다(같은 길 — 읽은 글을 인자로 넣고 이후 검사를 그대로 지난다).
    const fromStdin = positional[0] === "-";
    if (options.promptFile !== undefined || fromStdin) {
      try {
        if (fromStdin && positional.length > 1) throw new CliArgumentError("`run -` reads the whole prompt from standard input and cannot be combined with other prompt text.");
        if (fromStdin && options.promptFile !== undefined) throw new CliArgumentError("--prompt-file cannot be combined with a prompt argument.");
        if (!fromStdin && positional.length > 0) throw new CliArgumentError("--prompt-file cannot be combined with a prompt argument.");
        const text = fromStdin ? await readPromptStream(process.stdin) : await readPromptFile(options.promptFile!);
        positional.length = 0;
        positional.push(text);
      } catch (error) {
        if (!(error instanceof CliArgumentError)) throw error;
        process.stderr.write(`${localizeEarly(error.message)}\n`);
        process.exitCode = 2;
        return;
      }
    }
    /*
     * 빈 프롬프트로는 실행하지 않는다 — QA 보고서 v45 BUG-006.
     *
     * 실측: `run ""` 과 `run "   "` 둘 다 백엔드 왕복을 하고 정상 응답으로 끝났다(exit 0).
     * 물어본 것이 없는데 답이 온 셈이고, 실수로 누른 Enter 가 토큰과 시간을 쓴다.
     *
     * **데스크톱은 이미 막고 있었다** — `an empty message cannot be sent` 가 E2E 로
     * 지켜진다. 같은 런타임을 쓰는 두 호스트가 같은 입력에 다르게 반응하고 있었고, 그
     * 불일치 자체가 결함이다.
     *
     * **AUTO 경고보다 먼저** 둔다. 두 가지 이유가 있고 둘 다 실제로 걸렸다 —
     * 하지 않을 실행에 대해 "승인 없이 전부 실행합니다" 라고 먼저 겁을 주는 것이 이상하고,
     * `cli-mode-list-and-auto-notice.test.ts` 가 AUTO 경고 블록 안에 `return` 이 없어야
     * 한다고 못 박고 있다(경고가 실행을 멈추지 않는다는 계약). 그 구간에 넣었더니 그
     * 가드가 바로 잡아냈다.
     *
     * exit 2 는 이 CLI 가 잘못된 인자에 쓰는 코드다(`--temperature 999` 등과 같은 자리).
     */
    if (positional.join(" ").trim() === "") {
      process.stderr.write("보낼 내용이 없습니다. 실행할 프롬프트를 적어 주세요: connect-code-cli run \"<질문>\"\n");
      process.exitCode = 2;
      return;
    }
    // Plan 147 (QA v45 BUG-004): 이 형식에서는 제어 파일이 열리지도 않는다. 막지 않고 알린다.
    const ignored = controlFileIgnoredNotice(options.queueControlFile, options.outputFormat);
    if (ignored) process.stderr.write(ignored);
    /*
     * AUTO 로 도는 실행은 그렇다고 말한다 — 41회차 QA BUG-Q.
     *
     * 실측(1.6.9): `--mode auto` 는 `--yes` 없이도 승인을 통째로 건너뛰는데 화면에 한 줄도
     * 나오지 않았다. `--yes` 조차 파괴적 명령 앞에서는 멈추므로, **더 강한 쪽이 더
     * 조용했다.** 데스크톱과 VS Code 확장은 둘 다 AUTO 전환에 차단 모달을 띄운다.
     *
     * CLI 에서는 막지 않고 **적기만 한다.** 이 호스트는 스크립트·CI 에서 도는 곳이라
     * 확인을 기다리면 그 쓰임 자체가 깨진다 — 그리고 사람이 안 보는 데서 도는 만큼
     * 로그에 남는 것이 더 중요하다.
     *
     * `stderr` 로 낸다: `--output-format json` 의 stdout 은 **전부 유효한 JSON** 이어야
     * 하고(41회차에 그것이 지켜지는 것을 확인했다), 한 줄이라도 섞이면 파이프가 깨진다.
     */
    /*
     * 설정 · 기본값에서 온 AUTO 도 같다 (2026-11-04 QA BUG-007). 종전에는 `--mode auto` 를 **적었을 때만** 경고해, 플래그 없이 치는 사람 — 기본이 AUTO 다(Plan 180) —
     * 은 삭제와 폴더 밖 쓰기가 승인 없이 도는 것을 어디서도 듣지 못했다(ConPTY 18/18, 파이프 6/6).
     */
    if (settings.mode === "auto") {
      /*
       * 경고문을 **직접 쓰지 않는다** — QA v48 BUG-011.
       *
       * 예전에는 이 자리에 두 줄짜리 요약을 따로 적어 두었고, 그 둘째 줄이 작업공간 경계와
       * readOnly 가 **둘 다 그대로 적용된다**고 말했다.
       *
       * **절반이 거짓이었다.** readOnly 는 실제로 지켜진다(실측 확인). 그러나 작업공간
       * 경계는 셸 명령에 대해 지켜지지 않는다 — `write_file` 은 거부하는데 `bash` 로
       * `Set-Content -Path "C:\…\바깥\파일"` 을 시키면 그대로 쓰인다(실측 재현 2/2,
       * 실행은 exit 0 으로 성공 보고). 그것은 버그가 아니라 AUTO 의 설계다: AUTO 가 여는
       * 것이 바로 `confirmCritical` 이고, 거기에 "워크스페이스 밖 bash" 가 들어 있다.
       *
       * 즉 코드가 아니라 **문장**이 틀렸고, 틀린 방향이 하필 "생각보다 안전하다" 였다.
       * 이 글을 읽고 AUTO 를 켜는 사람은 피해 범위를 그 폴더로 믿는다.
       *
       * 옳은 글은 이미 있었다. `autoModeWarning()` 은 GUI 두 호스트가 쓰는 문구이고
       * `• 작업공간 바깥에서의 명령 실행` 을 명시한다. 그 머리말이 밝히듯 일부러
       * `vscode` 를 import 하지 않아 어느 호스트에서나 쓸 수 있게 되어 있다 — CLI 만
       * 쓰지 않고 자기 요약을 들고 있었다.
       *
       * 길어지는 것은 감수한다. 이 호스트는 사람이 안 보는 데서 도는 만큼 로그에 남는
       * 것이 더 중요하고(그 판단은 41회차가 이미 내렸다), 안전 문구에서 짧은 것보다
       * 빠짐없는 것이 낫다.
       */
      const warning = autoModeWarning(
        resolveLanguageSetting(settings.language, Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en",
        settings.permissions.defaultMode === "readOnly",
      );
      for (const line of [warning.message, ...warning.detail.split("\n")]) {
        process.stderr.write(line ? `[auto] ${line}\n` : "[auto]\n");
      }
    }
    // Plan 116 F-1: no-ops unless CONNECT_CODE_WORKER_INSTANCE_ID/CONNECT_CODE_LOG_DIR are set by a
    // parent process spawning this CLI invocation as a sub-agent worker (see SubagentRunner.ts).
    const heartbeat = startWorkerHeartbeat();
    try {
      code = await harness.run(positional.join(" "));
    } finally {
      heartbeat.stop();
    }
  } else if (command === "ui-html") {
    /*
     * Plan 141 ②-A: 네 번째 호스트(VS2022)가 채팅 화면을 그릴 때 쓰는 페이지.
     *
     * 이 명령이 있는 이유는 **마크업의 출처를 하나로 두기 위해서**다. C# 이 마크업을 갖게
     * 하면 사본이 생기고, 이 저장소는 사본 때문에 "고쳤는데 화면에 도달하지 않은" 사고를
     * 이미 겪었다(`test/webview-i18n-parity.test.ts` 머리말).
     *
     * 설정을 읽지 않는다 — 페이지는 설정과 무관하고, 읽으면 `--config` 가 없는 호스트에서
     * 이 명령이 실패할 이유가 생긴다.
     */
    const { renderUiHtml } = await import("./UiHtmlCommand.js");
    if (!options.assetBase) {
      process.stderr.write("ui-html requires --asset-base <url>\n");
      code = 2;
    } else {
      process.stdout.write(renderUiHtml({ assetBase: options.assetBase }));
    }
  } else if (command === "ui-init") {
    // Plan 141 ②-B: 헤더가 어느 프로필에 붙어 있는지 말하게 한다. 없으면 모델 칸이 빈 채로
    // 남아, 사용자가 무엇에 말을 걸고 있는지 모른 채 보내게 된다.
    const ui = await import("./UiHtmlCommand.js");
    /*
     * 순서가 의미를 갖는다 — `init` 은 모델 드롭다운을 **한 칸짜리로 갈아 끼운다.**
     * 그래서 `modelsList` 가 뒤에 와야 고를 수 있는 목록이 남는다. 뒤집으면 모델이 하나로 줄고,
     * 그것은 결함처럼 보이지 않는다 — 그냥 "이 서버에 모델이 하나뿐인가 보다" 로 보인다.
     */
    /*
     * 서버가 실제로 제공하는 모델을 물어본다 — Plan 157 ①.
     *
     * 이것이 없어서 VS2022 의 드롭다운은 설정에 적힌 이름만 보여 줬고, 그 이름이 서버에
     * 없으면 **바꿀 방법이 화면에 없었다.** VS Code 는 같은 자리에서 `listModels()` 를
     * 부른다.
     *
     * 실패는 조용히 삼킨다 — 목록을 못 받는 것(`/models` 미지원·연결 실패·자격증명 없음)은
     * 흔하고, 그때는 설정 프로필로 돌아가면 된다. 여기서 던지면 **화면이 아예 안 뜬다.**
     * 짧은 타임아웃을 주는 이유도 같다: 헤더 하나 때문에 창이 오래 비어 있으면 안 된다.
     */
    let providerModels: string[] = [];
    try {
      const { ProviderFactory } = await import("../providers/ProviderFactory.js");
      const { EnvSecretStore } = await import("../config/SecretStore.js");
      const probeSettings = { ...settings, requestTimeoutMs: Math.min(settings.requestTimeoutMs, 5_000) };
      const provider = await ProviderFactory.create(probeSettings, new EnvSecretStore(probeSettings.profiles));
      providerModels = await provider.listModels();
    } catch {
      providerModels = [];
    }
    const lines = [
      ui.renderUiInit(settings),
      ui.renderUiModels(settings, providerModels),
      ui.renderUiModeState(settings),
      ui.renderUiOutputVisibility(settings),
      ui.renderUiOptionalUi(settings),
    ];
    /*
     * 세션에서 나오는 둘 — Plan 141 ②-D 후속.
     *
     *   workflow       지금 도는 워크플로 카드
     *   incompleteRun  지난 실행이 끝을 못 봤으면 "이어서 하기" 가 뜬다
     *
     * 둘 다 **없으면 조용히 건너뛴다.** 빈 목록을 보내는 것과 안 보내는 것이 화면에서 같지
     * 않다 — `incompleteRun` 은 보내는 순간 버튼이 뜨므로, 이어 갈 것이 없을 때 보내면
     * 누를 수 있는데 아무 일도 없는 버튼이 생긴다.
     */
    const workspaceRoot = options.cwd ?? process.cwd();
    try {
      // 1.8.0 S3b: VS2022 는 창을 열 때 이것을 먼저 부른다 — 워크플로 store 가 중앙 폴더를 읽기 전에 이주를 끝낸다(던지지 않는다).
      const { prepareWorkspaceData } = await import("../engine/runtime/WorkspaceDataMigration.js");
      await prepareWorkspaceData(workspaceRoot, { memoryLongTermPath: settings.memory?.longTerm?.path });
      const { FileSessionStore } = await import("../engine/runtime/Session.js");
      const { shouldOfferContinue, mapWorkflowRecord } = await import("../ui/host/WebviewState.js");
      const session = await new FileSessionStore(options.session ?? settings.sessions.path, options.cwd ?? process.cwd()).load();
      if (shouldOfferContinue(session)) {
        lines.push(JSON.stringify({ type: "incompleteRun", runId: session.id, stopReason: session.lastStopReason }));
      }
      const { WorkflowStore } = await import("../engine/runtime/WorkflowStore.js");
      const active = await new WorkflowStore(workspaceRoot).active(session.id);
      if (active.length > 0) {
        lines.push(JSON.stringify({ type: "workflow", workflows: active.map((item) => mapWorkflowRecord(item)) }));
      }
    } catch {
      // 세션이 아직 없을 수 있다(첫 실행). 헤더는 그것과 무관하게 떠야 한다.
    }
    process.stdout.write(`${lines.join("\n")}\n`);
  } else if (command === "ui-attach") {
    /*
     * 첨부 파일을 프롬프트로 조립한다 — Plan 163 (QA v50 BUG-021).
     *
     * ## 무엇이 잘못됐나
     *
     * 웹뷰의 📎 버튼과 이미지 붙여넣기는 `promptWithFile` 에 `files` 를 실어 보낸다.
     * VS Code 호스트는 그것을 `withAttachedFiles` 로 조립하는데, **VS2022 호스트는
     * `value` 만 꺼내고 `files` 를 쓰는 곳이 한 군데도 없었다.**
     *
     * 그래서 파일을 붙이고 보내면 화면에는 첨부가 보이는데 모델은 그 파일을 받지 못한 채
     * "이 파일들을 봐 달라" 는 문장만 받는다. 붙여넣은 이미지도 같은 길이라 함께 버려졌다.
     * 조용히 틀린 답이 나오는 부류다 — 사용자는 모델이 파일을 봤다고 믿는다.
     *
     * ## 왜 C# 에 옮겨 적지 않나
     *
     * 조립 규칙(예산·이미지 경로·잘림 안내)은 이미 `withAttachedFiles` 에 있고 VS Code
     * 의존이 없다. C# 으로 옮겨 적으면 규칙이 두 벌이 되고, 두 벌은 조용히 갈라진다 —
     * 이 저장소가 반복해서 치른 대가다.
     *
     * ## 왜 인자가 아니라 파일로 받나
     *
     * 첨부는 base64 라 수 MB 가 된다. 명령줄 인자 길이 제한에 걸리면 **첨부가 클수록
     * 실패**하는, 가장 알아채기 어려운 실패가 된다(이 회차에 20만 자 프롬프트로 그 벽을
     * 실제로 만났다: `Argument list too long`).
     */
    const inputPath = options.attachInput;
    if (!inputPath) {
      process.stderr.write("ui-attach 에는 --attach-input <파일> 이 필요합니다.\n");
      process.exitCode = 2;
      return;
    }
    const { withAttachedFiles } = await import("../application/PromptAttachments.js");
    const { readFile } = await import("node:fs/promises");
    let payload: { prompt?: unknown; files?: unknown };
    try {
      payload = JSON.parse(await readFile(inputPath, "utf8")) as { prompt?: unknown; files?: unknown };
    } catch (error) {
      process.stderr.write(`첨부 입력을 읽지 못했습니다: ${error instanceof Error ? error.message : String(error)}\n`);
      process.exitCode = 2;
      return;
    }
    const prompt = typeof payload.prompt === "string" ? payload.prompt : "";
    const files = Array.isArray(payload.files) ? (payload.files as Parameters<typeof withAttachedFiles>[1]) : [];
    /*
     * 1.8.0 S3b: 첨부는 중앙 `attachments/` 에 쓴다 — 이주보다 먼저 쓰면 그 폴더가 먼저 생겨 이주가 옛 첨부를 건너뛴다(대상이 있으면 덮지 않음).
     * 그래서 store 를 쓰기 전에 준비를 기다린다(던지지 않는다).
     */
    const { prepareWorkspaceData } = await import("../engine/runtime/WorkspaceDataMigration.js");
    await prepareWorkspaceData(options.cwd ?? process.cwd(), { memoryLongTermPath: settings.memory?.longTerm?.path });
    const built = await withAttachedFiles(prompt, files, settings.maxContextFiles, options.cwd ?? process.cwd());
    /*
     * `images` 는 싣지 않는다. 그것은 provider 에게 바이트로 가는 시각 입력이고, 이 통로는
     * **프롬프트 한 줄**만 돌려준다. 조립된 프롬프트에는 이미지 경로가 이미 들어 있어
     * 모델이 `read_media_file` 로 다시 열 수 있다 — 그 규칙은 `withAttachedFiles` 가 정한다.
     */
    process.stdout.write(`${JSON.stringify({ type: "attachedPrompt", prompt: built.prompt })}\n`);
  } else if (command === "ui-sessions") {
    /*
     * Plan 141 ②-D: 세션 선택기가 여는 목록.
     *
     * `sessions list` 와 따로 두는 이유는 **모양이 다르기 때문**이다. 그쪽은 사람이 읽는
     * 탭 구분 줄이고, 여기는 웹뷰가 카드로 그리는 객체(제목·턴 수·활성 여부)다. 한쪽을
     * 다른 쪽에 맞추면 둘 중 하나가 쓰기 나빠진다.
     */
    const { FileSessionStore } = await import("../engine/runtime/Session.js");
    const store = new FileSessionStore(options.session ?? settings.sessions.path, options.cwd ?? process.cwd());
    let activeId: string | undefined;
    try { activeId = (await store.load()).id; } catch { activeId = undefined; }
    let sessions: unknown[] = [];
    // 목록을 못 읽는 것은 대화를 못 하는 것과 다르다 — 빈 목록을 주고 창은 그대로 둔다.
    try { sessions = await store.history(activeId); } catch { sessions = []; }
    // `renameSupported`: VS2022 호스트가 `renameSession` 을 `ui-session rename` 으로 처리한다(2026-11-18).
    process.stdout.write(`${JSON.stringify({ type: "sessionList", sessions, renameSupported: true })}\n`);
  } else if (command === "ui-session") {
    /*
     * 세션 선택기의 두 동작 — Plan 141 ②-D.
     *
     *   new          현재 대화를 보관하고 새 대화를 연다
     *   load <id>    고른 대화를 활성으로 올린다 (현재 것은 보관된다)
     *
     * 둘 다 <b>보관을 먼저</b> 한다. 보관하지 않고 덮으면 사용자가 방금까지 하던 대화가
     * 사라지는데, 그 사실은 화면에 나타나지 않는다 — 목록에서 없어져 있을 뿐이다.
     */
    const { FileSessionStore } = await import("../engine/runtime/Session.js");
    const { sessionSwitchMessages } = await import("../ui/host/SessionView.js");
    const { activeProfile } = await import("../config/schema.js");
    const store = new FileSessionStore(options.session ?? settings.sessions.path, options.cwd ?? process.cwd());
    const action = positional[0];
    /*
     * `restore` 는 **보관하지 않는다** — QA v47 BUG-004.
     *
     * `new`·`load` 는 지금 대화를 떠나므로 먼저 보관해야 한다. `restore` 는 떠나지 않는다 —
     * 같은 대화를 화면에 다시 그릴 뿐이다. 여기서 `archiveActive()` 를 부르면 창을 열 때마다
     * 같은 대화가 목록에 한 번씩 더 쌓인다.
     */
    if (action === "restore") {
      try {
        const record = await store.load();
        process.stdout.write(`${sessionSwitchMessages(record).join("\n")}\n`);
      } catch {
        // 아직 대화가 없다(첫 실행). 화면은 빈 환영 상태 그대로가 맞다 — 오류가 아니다.
      }
    } else if (action === "rename") {
      /*
       * `rename <id> b64:<이름의 UTF-8 base64>` — 대화 이름 바꾸기 (2026-11-18, VS2022 세션 선택기의 ✎). 대화를 떠나지 않으므로 보관하지 않는다.
       * 이름을 base64 로 받는 이유: `-` 로 시작하는 이름이 옵션으로 읽히거나 빈 이름이 명령줄에서 사라지지 않게. 이름표만 고친다(`renameById`).
       * 새 목록과 지금 대화 이름을 낸다 — VS Code 호스트의 `renameSession` 처리와 같은 결과.
       */
      const id = positional[1];
      const encoded = positional[2];
      // 세션 id 는 엔진이 짓는 모양만 받는다(검토 L-11) — 경로 조각 · 옵션 모양이 파일 이름 비교까지 가지 않게.
      // 이름 값은 base64 글자만(재검토 L-i) — Buffer.from 은 틀린 글자를 조용히 버려 다른 이름을 저장한다.
      if (!id || !/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(id) || !encoded || !encoded.startsWith("b64:") || !/^[A-Za-z0-9+/]*={0,2}$/.test(encoded.slice(4))) {
        process.stderr.write("ui-session rename requires <id> b64:<base64 title>\n");
        code = 2;
      } else {
        const { sessionTitle } = await import("../engine/runtime/Session.js");
        const title = Buffer.from(encoded.slice(4), "base64").toString("utf8");
        // 못 찾음(false)과 쓰기 실패(던짐)는 문구를 가른다(검토 L-9).
        const outcome = await store.renameById(id, title).then((ok) => (ok ? "renamed" : "notFound"), () => "writeFailed");
        if (outcome !== "renamed") {
          const { webviewI18nBundle } = await import("../i18n/index.js");
          const language = resolveLanguageSetting(settings.language, options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en";
          const key = outcome === "notFound" ? "sessions.renameFailed" : "sessions.renameWriteFailed";
          // 범용 `error` 가 아니다 — 웹뷰가 실행 중인 답을 끊거나 오류 카드를 남기지 않고 선택기 안에서 알린다(재검토 M-B). 종료 코드는 0(정상 처리된 거절).
          process.stdout.write(`${JSON.stringify({ type: "sessionRenameFailed", message: webviewI18nBundle(language)[key] })}\n`);
        }
        let activeId: string | undefined;
        let activeTitle: string | undefined;
        try {
          const active = await store.load();
          activeId = active.id;
          activeTitle = sessionTitle(active) || undefined;
        } catch {
          activeId = undefined;
        }
        let sessions: unknown[] = [];
        try { sessions = await store.history(activeId); } catch { sessions = []; }
        process.stdout.write(`${JSON.stringify({ type: "sessionList", sessions, renameSupported: true })}\n`);
        process.stdout.write(`${JSON.stringify({ type: "sessionTitle", ...(activeTitle ? { title: activeTitle } : {}) })}\n`);
      }
    } else try {
      await store.archiveActive().catch(() => undefined);
      let record;
      if (action === "load") {
        const id = positional[1];
        if (!id) {
          process.stderr.write("ui-session load requires a session id\n");
          code = 2;
        } else {
          record = await store.loadById(id);
          await store.save(record);
          // 승격된 뒤에도 보관본이 남아 있으면 목록에 같은 대화가 두 번 뜬다.
          await store.removeArchive(id).catch(() => undefined);
        }
      } else if (action === "new") {
        record = await store.clear(options.cwd ?? process.cwd(), activeProfile(settings).id, settings.mode);
      } else {
        process.stderr.write("ui-session requires `new`, `load <id>`, `rename <id> b64:<title>` or `restore`\n");
        code = 2;
      }
      if (record) process.stdout.write(`${sessionSwitchMessages(record).join("\n")}\n`);
      // 새 대화 · 전환의 저장이 읽기 전용 등으로 다른 경로에 물러났으면 화면에 말한다 — 안 그러면 다시 열 때 이 대화가 보이지 않는다 (2026-11-09 QA R3-003).
      const moved = store.takeSaveRelocation();
      if (moved) {
        const { describeSessionSaveRelocation } = await import("../ui/host/SessionView.js");
        const language = resolveLanguageSetting(settings.language, options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en";
        process.stdout.write(`${JSON.stringify({ type: "focusInput", notice: describeSessionSaveRelocation(moved, language) })}\n`);
      }
    } catch (error) {
      // 전환 실패는 화면에 말해야 한다 — 조용히 실패하면 사용자는 선택기가 멈춘 줄 안다.
      // 사용자 결정(2026-11-15): `new` 도 지금 대화를 이력에 보관한 뒤에만 지운다 — 보관하지 못했으면 그 이유를 화면 언어로 말한다.
      const { SessionArchiveFailedError } = await import("../engine/runtime/Session.js");
      const language = resolveLanguageSetting(settings.language, options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en";
      const message = error instanceof SessionArchiveFailedError ? error.localized[language] : error instanceof Error ? error.message : String(error);
      process.stdout.write(`${JSON.stringify({ type: "error", message })}\n`);
      code = 1;
    }
  } else if (command === "ui-i18n") {
    // Plan 141 ②-A: 웹뷰의 `i18n:get` 에 호스트가 답할 내용. 설정을 읽으므로 `--config` 가
    // 가리키는 language 를 따른다 — 네 번째 호스트도 같은 언어 결정을 쓴다.
    const { renderUiI18n } = await import("./UiHtmlCommand.js");
    process.stdout.write(renderUiI18n(settings, options.hostLanguage));
  } else if (command === "models") code = await harness.models();
  else if (command === "doctor") code = await harness.doctor();
  else if (command === "sessions") code = await sessionsCommand(positional, options, settings);
  else {
    // 오타에 사용법을 함께 낸다 — 알 수 없는 명령을 친 사람이 다음에 무엇을 칠지
    // 알아야 하고, 그 목록은 바로 아래 `printHelp()`에 이미 있다 (R11-5).
    process.stderr.write(`${localizeEarly(`Unknown command: ${command}`)}\n\n`);
    printHelp();
    code = 1;
  }
  process.exitCode = code;
}

/**
 * `--mode auto` 한 줄 설명 — 41회차 QA BUG-Q.
 *
 * 도움말에 값만 나열하면 `auto` 가 다른 넷과 같은 무게로 보인다. 이것 하나만 승인 절차를
 * 통째로 건너뛰므로, 목록 옆에 그 사실을 적는다.
 */
const AUTO_HELP_NOTE = `
                                 (default: auto = 승인 없이 전부 실행 · runs everything without asking, including
                                 deletes and writes outside the folder. run asks before critical actions.
                                 plan/edit/multi-edit ask in a terminal, but with no terminal they proceed
                                 without asking — use --permission-mode readOnly when nothing may change)`;

function printHelp(): void {
  process.stdout.write(`connect-code-cli

Commands:
  help [command]             (usage of one command: run | doctor | models | sessions;
                              "<command> --help" does the same)
  run <prompt>
  run -                      (read the prompt from standard input — for prompts longer than the
                              command line allows; see "run --help")
  run --prompt-file <absolute path>   (read the prompt from a file; same limits as "run -")
  models
  doctor [--strict]          (--strict: exit 1 when the diagnosis is not "ok", e.g. the server
                              is unreachable; without it doctor prints the report and exits 0)
  sessions list              (id, updated, file, workspace — tab separated;
                              add --session <path> to list the chats stored beside that file;
                              add --cwd <path> to keep only the chats of that workspace)
  sessions export --session <path> --format markdown|json
  --version | -v | -V | version   (print the version)

Host integration (used by the editor extensions, not needed by hand):
  ui-html --asset-base <url> (chat webview page; assets are served by the host)
  ui-i18n                    (i18n:update payload for the chat webview)
  ui-init                    (init + modelsList + modeState payloads for the chat webview)
  ui-sessions                (sessionList payload for the chat webview)
  ui-session new|load <id>   (switch chats; emits clearChat + restoreMessages + sessionRestored)
  ui-session rename <id> b64:<title> (rename a chat, empty = automatic title; emits sessionList + sessionTitle;
                             not found / write failed: also sessionRenameFailed, exit 0; malformed id or title: exit 2)
  ui-session restore         (redraw the ACTIVE chat without switching — what a host calls on
                              startup so a restored window is not blank while the model still
                              has the context)

Global options:
  --profile <id-or-label>
  --engine <openai-compat|anthropic>
  --base-url <url>
  --server <url>            (alias of --base-url)
  --model <id>
  --permission-mode <readOnly|workspaceWrite|dangerFullAccess>
                                 (readOnly blocks writes, shell and network in every mode. workspaceWrite
                                 keeps file tools inside the folder, not shell commands — in AUTO those
                                 run anywhere)
  --output-format <tty|json|webview>   (webview is for editor hosts; json|webview also
                                 enable the control file below)
  --mode <${OPERATION_MODES.join("|")}>${AUTO_HELP_NOTE}
  --cwd <path>
  --timeout <seconds>        (one model request, including its retries)
  --context-tokens <n>       (declared model context window; also CONNECT_CODE_CONTEXT_TOKENS)
  --max-iterations <n>       (total for this run, including auto-continue)
  --phase-max-iterations <n>  (per-phase cap for /plan-execute and /autopilot; default 40)
  --auto-continue-until-complete <true|false>
  --max-auto-continues <n>
  --think <off|auto|low|medium|xhigh>  (thinking level, weakest to strongest; also
                                 CONNECT_CODE_THINK_MODE; default auto)
  --temperature <0-2>
  --top-p <0-1>
  --top-k <n>
  --session <path>
  --answer <value>
  --memory-log <path>
  --memory-log-disabled
  --context-store-disabled       (do not use the context store for this run; parallel
                                 workers pass it)
  --client-instance <kind:id>    (resume-snapshot delivery identity, e.g. vs2022:<hash>;
                                 default cli:<store id>)
  --memory-rollup-after <days>
  --tool-os <windows|mac|linux>  (tool execution environment; default windows → PowerShell)
  --interrupt-mode <queue|inject|abort-redirect>
  --config <path>                (settings file: VS Code settings.json, dotted keys, or
                                 nested JSON, also {"connectCode":{…}}. Flags > this file >
                                 env > defaults, except the profile env vars
                                 CONNECT_CODE_ENGINE/BASE_URL/MODEL/PROFILE, which override
                                 the file's profile. Unread top-level keys are reported
                                 on stderr)
  --queue-control-file <path>    (queue/steer/stop a running turn by writing to this file;
                                 read ONLY with --output-format json|webview)
  --interactive-control          (with --output-format json: answer permission/question
                                 requests by writing {"responses":[…]} to the control file;
                                 the entry format is in "run --help")
  --interactive-control-timeout <ms>  (default 300000; falls back to the usual
                                 non-interactive behavior when no answer arrives)
  --yes                          (approve non-critical permission requests automatically; critical
                                 ones are refused with no terminal to ask. AUTO, the default, asks
                                 nothing at all, so destructive commands run — use --mode run to
                                 keep critical confirmations)
  --allow-unlisted-model         (do not fail when the server answers as a different model
                                 than --model asked for; without it such a run still prints
                                 its answer but exits 2, so scripts notice the substitution)
`);
}

async function sessionsCommand(positional: string[], options: CliOptions, settings: ConnectSettings): Promise<number> {
  const { FileSessionStore } = await import("../engine/runtime/Session.js");
  const subcommand = positional[0];
  // Same store path `run` resolves (`CliHarness.run`). Passing only `options.session` made these
  // subcommands fall back to the built-in default path, so they could not see the sessions the
  // configured `sessions.path` had just been writing.
  const storePath = options.session ?? settings.sessions.path;
  // QA v47 BUG-002: `run` 과 **같은 작업공간**을 넘긴다. 저장하는 곳과 찾는 곳이 갈리면
  // 방금 만든 대화가 바로 다음 명령에서 보이지 않는다.
  const storeWorkspace = options.cwd ?? process.cwd();
  if (subcommand === "list") {
    const store = new FileSessionStore(storePath, storeWorkspace);
    const sessions = await store.list();
    /*
     * 어느 작업공간의 대화인지 함께 낸다 (11회차 R11-2).
     *
     * 세션 저장소 경로는 프로세스 cwd를 따르므로(`localFallbackPath`) `--cwd`로 다른 프로젝트를
     * 지목해도 대화는 CLI를 띄운 디렉터리에 쌓인다. 실측: 홈 디렉터리에 22개가 있었고 그중
     * 서로 다른 네 프로젝트의 것이 섞여 있었는데, 세 열(id·시각·경로)이 전부 같은 디렉터리를
     * 가리켜 어느 것이 지금 프로젝트의 대화인지 가려낼 수 없었다.
     *
     * 데이터는 옮기지 않는다 — 저장 위치를 바꾸는 것은 마이그레이션 결정이 필요한 별개 문제이고,
     * 여기서는 이미 record 안에 있던 사실을 보이게만 한다. 열은 뒤에 덧붙였으므로 앞 세 열을
     * 읽던 쪽은 그대로다.
     */
    /*
     * 4차 QA: `--cwd` 는 이 목록의 **필터**다. 종전에는 `--cwd` 를 줘도 같은 폴더의 모든 작업공간 대화가 나와 필터처럼 보이는 인자가 필터가 아니었다.
     * 작업공간을 모르는 옛 대화는 어느 쪽으로도 단정할 수 없어 뺀다 — 몇 개를 뺐는지 stderr 로 알린다(stdout 의 표는 그대로다).
     */
    let shown = sessions;
    if (options.cwd !== undefined) {
      const same = (left: string, right: string): boolean => {
        const norm = (value: string): string => {
          const resolved = path.resolve(value).replace(/[\\/]+$/, "");
          return process.platform === "win32" ? resolved.toLowerCase() : resolved;
        };
        return norm(left) === norm(right);
      };
      shown = sessions.filter((session) => session.workspaceRoot !== undefined && same(session.workspaceRoot, options.cwd!));
      const left = sessions.length - shown.length;
      if (left > 0) process.stderr.write(`${localizeEarly(`--cwd kept ${shown.length} of ${sessions.length} chats (the others belong to another or an unknown workspace); omit --cwd to list all.`)}\n`);
    }
    const rows = shown.map(
      (session) => `${session.id}\t${session.updatedAt}\t${session.path}\t${session.workspaceRoot ?? "(unknown workspace)"}`,
    );
    process.stdout.write(`${rows.join("\n") || "No sessions."}\n`);
    return 0;
  }
  if (subcommand === "export") {
    const store = new FileSessionStore(storePath, storeWorkspace);
    /*
     * 읽지 못한 이유를 **사람의 말로** 말한다 — QA v47 BUG-006.
     *
     * 예전에는 Node 의 원시 문자열이 그대로 나왔다:
     *
     *   ENOENT: no such file or directory, open 'C:\…\nope.json'
     *   Expected property name or '}' in JSON at position 2 (line 1 column 3)
     *
     * 같은 제품의 `run` 은 같은 두 상황에 "이 대화 파일을 읽을 수 없어 새 대화로
     * 시작합니다" 라고 말한다. 한 제품이 같은 사실을 두 어휘로 말하면, 사용자는 둘을
     * 다른 일로 읽는다. 진단은 내다 버리지 않고 뒤에 붙인다 — 경로 오타를 찾는 데 필요하다.
     */
    let session;
    try {
      session = await store.load();
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      const missing = /ENOENT/.test(detail);
      process.stderr.write(
        (missing
          ? `대화 파일이 없습니다: ${store.path}`
          : `대화 파일을 읽을 수 없습니다(형식이 깨졌을 수 있습니다): ${store.path}`)
        + `\n내보낼 대화를 --session 으로 지정하거나, sessions list 로 있는 대화를 확인하세요.\n(${detail})\n`,
      );
      return 1;
    }
    process.stdout.write(options.format === "json" ? `${JSON.stringify(session, null, 2)}\n` : store.exportMarkdown(session));
    return 0;
  }
  process.stderr.write("Unknown sessions command.\n");
  return 1;
}

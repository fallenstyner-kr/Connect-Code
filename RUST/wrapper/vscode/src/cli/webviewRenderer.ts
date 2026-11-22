import type { LanguageSetting, ConnectSettings } from "../config/schema.js";
import type { RuntimeEvent, RuntimeSummary } from "../engine/runtime/MessageTypes.js";
import type { RuntimeQueueEvent } from "../engine/runtime/RuntimeController.js";
import { resolveLanguageSetting, type ResolvedLanguage } from "../i18n/index.js";
import type { SlashCommandResult } from "../ui/slashCommands/SlashCommandRegistry.js";
import { forwardRuntimeEvent } from "../ui/host/RuntimeEventForwarder.js";
import { gaugeFallbackMaxTokens } from "../ui/host/WebviewState.js";
import { describeRunStop } from "../engine/runtime/RunStopDescription.js";
import type { HostToWebview, ToolUseView } from "../ui/webview/types.js";

/**
 * 웹뷰 프로토콜로 내보내는 세 번째 렌더러 — Plan 141 ②-B.
 *
 * ## 왜 렌더러인가
 *
 * CLI 는 이미 `TtyRenderer`(사람이 보는 터미널)와 `JsonRenderer`(기계가 읽는 JSON Lines)를
 * 갖고 있고, `CliHarness` 는 넷(`event`·`slash`·`queue`·`summary`)만 부른다. 그 자리에
 * 하나를 더하는 것이 이 통로를 여는 **가장 작은 변경**이다 — 실행 경로도, 세션도, 승인도
 * 이미 있는 것을 그대로 쓴다.
 *
 * ## 왜 C# 이 번역하지 않나
 *
 * 그러면 엔진 이벤트 → 웹뷰 메시지 번역이 **세 벌**이 된다(VSIX·데스크톱·VS2022). 두 벌이
 * 갈라진 대가는 이미 기록되어 있다 — `DesktopAgentRuntime.ts` 주석의 `agentStatus` 이야기다.
 * 여기서 번역해서 내보내면 C# 은 **줄을 그대로 웹뷰에 넣기만** 하면 된다.
 *
 * ## `streamEnd` 를 누가 내나
 *
 * 엔진의 `message-stop` 은 LLM 차례마다 나오고 그 뒤로 도구 호출과 다음 차례가 이어질 수
 * 있어서, 그것을 끝으로 옮기면 실행 도중에 중지 버튼이 사라진다(포워더 머리말). 그래서
 * <b>실행이 실제로 끝났을 때</b> `summary()` 에서 한 번 낸다 — VSIX 가 `runtime.run()` 이
 * 풀린 뒤에 내는 것과 같은 자리다.
 */
/** "이번 실행 동안 허용" 버튼의 글자. 긴 범위는 자른다. */
function allowForRunButton(tool: string, runScope: string | undefined, language: string): { allowForRunLabel?: string } {
  if (tool !== "bash") return { allowForRunLabel: language === "ko" ? `이번 실행 동안 허용 (${tool})` : `Allow for this run (${tool})` };
  if (!runScope) return {};
  const shown = runScope.length > 48 ? `${runScope.slice(0, 48)}…` : runScope;
  return { allowForRunLabel: language === "ko" ? `이번 실행 동안 허용 (\`${shown}\` 종류)` : `Allow for this run (\`${shown}\` commands)` };
}

export class WebviewRenderer {
  private readonly language: ResolvedLanguage;
  private readonly maxTokens: number;
  /**
   * 도구 호출 id → 화면에 이미 보인 도구.
   *
   * 결과 이벤트에는 입력이 없다. 이 지도가 없으면 도구가 끝날 때 카드가 무엇을 실행한
   * 것인지 잃는다.
   */
  private readonly activeToolUses = new Map<string, ToolUseView>();
  private started = false;
  /** 마지막 오류 문구. `describeRunStop` 이 설정 오류와 연결 오류를 가르는 근거다. */
  private lastErrorMessage: string | undefined;
  /**
   * 카드가 보여 줄 대기 예산 — Plan 141 ②-C.
   *
   * **엔진이 실제로 쓸 값이어야 한다.** 여기서 따로 정하면 화면이 세는 시간과 엔진이
   * 포기하는 시점이 갈리고, 그러면 카운트다운이 절반쯤에서 조용히 사라진다 — 사용자에게는
   * 카드가 이유 없이 없어진 것으로 보인다.
   */
  private readonly cardWaitTimeoutMs: number;

  /** 호스트가 값을 주지 않을 때의 바닥. `CliHarness` 의 `--interactive-control-timeout` 기본값과 같다. */
  static readonly DEFAULT_CARD_WAIT_TIMEOUT_MS = 300_000;

  /**
   * @param hostLanguage 호스트의 표시 언어. `auto` 를 푸는 데만 쓴다 — `vscode.env.language`
   * 에 해당하는 값을 네 번째 호스트가 넘긴다. 없으면 이 프로세스의 로캘로 푼다.
   */
  constructor(settings: ConnectSettings, hostLanguage?: string, cardWaitTimeoutMs?: number) {
    const setting: LanguageSetting = settings.language ?? "auto";
    this.language = resolveLanguageSetting(setting, hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale);
    // 실행 전 게이지 분모 — 실행이 알린 창(`contextWindow` 이벤트)이 오면 웹뷰가 그것을 쓴다 (Plan 167 F-12).
    this.maxTokens = gaugeFallbackMaxTokens(settings);
    this.cardWaitTimeoutMs = Number.isFinite(cardWaitTimeoutMs) && (cardWaitTimeoutMs as number) > 0
      ? (cardWaitTimeoutMs as number)
      : WebviewRenderer.DEFAULT_CARD_WAIT_TIMEOUT_MS;
  }

  /** 시험이 출력을 가로챌 수 있도록 쓰기를 한 자리에 모은다. */
  protected write(message: HostToWebview): void {
    process.stdout.write(`${JSON.stringify(message)}\n`);
  }

  event(event: RuntimeEvent): void {
    /*
     * 첫 이벤트에서 `streamStart` 를 낸다.
     *
     * 웹뷰는 이것을 받아야 **응답 거품을 만들고 중지 버튼을 켠다.** 실행을 시작하는 쪽은
     * C# 인데, 그쪽이 내게 하면 "언제가 시작인가" 판단이 호스트마다 갈린다 — 엔진이 처음
     * 무언가를 말한 순간이 시작이라는 판단을 여기 한 곳에 둔다.
     */
    const wasStarted = this.started;
    if (!this.started) {
      this.started = true;
      this.writeStreamStart();
    }
    forwardRuntimeEvent(event, {
      /*
       * 이 호스트의 조종 파일에는 "항상 허용" 을 기억할 곳이 없다 — 눌러도 한 번만 허용된다. 카드에서 뺀다 (2026-11-04 QA BUG-006: `--yes` 를 AUTO · RUN 에만 주면서 비-critical 카드가 처음으로 뜬다).
       * critical 카드와 같은 이유다(Plan 103 F-4 — 지킬 수 없는 약속).
       */
      post: (message) => this.write(message.type === "permissionRequest"
        ? {
          ...message,
          request: {
            ...message.request,
            cannotRemember: true,
            // 파일에는 남기지 않고 이 프로세스 동안만 기억한다. critical 은 언제나 다시 묻는다 (독립 검토 C M3, 2026-11-05 사용자 결정). 기억하는 범위를 글자로 말한다 — bash 는 명령 종류이고, 그 범위가 없는 체인 명령에는 버튼이 없다 (11-06 사용자 결정 1).
            ...(message.request.critical ? {} : allowForRunButton(message.request.toolUse.name, event.type === "permission-request" ? event.runScope : undefined, this.language)),
          },
        }
        : message),
      language: this.language,
      maxTokens: this.maxTokens,
      activeToolUses: this.activeToolUses,
      cardWaitTimeoutMs: this.cardWaitTimeoutMs,
    });
    /*
     * 마지막 오류 문구를 들고 있는다 — Plan 160 (QA v50 BUG-017).
     *
     * `describeRunStop` 은 설정 오류(모델 미지정·401·모델 없음)와 연결 오류를 `cause` 로
     * 가른다. 주지 않으면 네트워크로 나간 적조차 없는 실패가 "통신 실패" 로 설명된다 —
     * QA v46 이 tty 에서 만난 그 함정이고, 여기서 되풀이하지 않는다.
     */
    if (event.type === "error" && typeof (event as { message?: unknown }).message === "string") {
      this.lastErrorMessage = (event as { message: string }).message;
    }
    /*
     * 웹뷰는 `error` 를 실행의 끝으로 읽고 중지 버튼 · 상태 표시줄을 끈다. 이 렌더러에서 실행의 끝은
     * `summary()` · `slash()` 뿐이므로, 그 전에 온 `error` 뒤에는 실행 중을 다시 켠다 — `/plan-execute` 가
     * 단계 런 실패 뒤 같은 명령 안에서 재시도하면 효과만 멈춘 채로 남았다(2026-10-31 사용자 보고, VS Code 와 같은 처방).
     *
     * `streamStart` 가 아니라 `queue` 다 (독립 검토 HIGH): `streamStart` 는 웹뷰의 실행 단위 기억(`runFinalizedResponseEl` ·
     * `lastFailureMessage`)을 지워, 오류로 먼저 닫힌 부분 답이 `finalAnswer` 로 한 번 더 그려졌다. 이미 실행 중이었을 때만 켠다 —
     * `summary()` 뒤에 오는 완료 검증 실패 `error` 가 끝난 실행을 다시 켜지 않게 (검토 MEDIUM).
     */
    if (event.type === "error" && wasStarted) {
      this.relit = true;
      this.write({ type: "queue", running: true, queued: 0 });
    }
  }

  /**
   * 이번 차례가 처리하는 지시의 id (R183-07 검토 후속). `CliHarness` 가 차례마다 정한다 — 첫 지시는 `--prompt-id`, 대기열에서 꺼낸 차례는
   * 조종 파일 `prompts[].id`, 체계가 시작한 차례(자동 이어가기 · `kind:"run"` · 재개)는 빈 배열. `undefined` 면 싣지 않는다(옛 호스트 — 웹뷰가 종전 동작으로 물러난다).
   * 웹뷰는 이 id 의 말풍선만 대기 표시를 떼고 그 아래에 답을 그린다.
   */
  private turnPromptIds?: string[];
  setTurnPromptIds(ids: string[] | undefined): void {
    this.turnPromptIds = ids ? [...ids] : undefined;
  }
  /** 드라이브의 다음 차례가 시작된다 — 실행 중을 다시 켠다. 끝(`summary` · `slash`)의 `settleRelit` 이 거둔다. */
  nextTurnStarting(queued: number): void {
    this.relit = true;
    this.write({ type: "queue", running: true, queued: Math.max(0, queued) });
  }
  private writeStreamStart(): void {
    this.write(this.turnPromptIds ? { type: "streamStart", promptIds: this.turnPromptIds } : { type: "streamStart" });
  }

  /** 위에서 `queue running:true` 로 다시 켰으면 끝에서 칩까지 거둔다 — `streamEnd` · `slashResult` 는 `queue` 칩을 숨기지 않는다. */
  private relit = false;
  private settleRelit(): void {
    if (!this.relit) return;
    this.relit = false;
    this.write({ type: "queue", running: false, queued: 0 });
  }

  slash(result: SlashCommandResult): void {
    // 웹뷰의 `slashResult` 는 셋 중 하나다(text·error·json). 모르는 모양을 억지로 text 로
    // 밀어 넣으면 화면에 `[object Object]` 가 뜨므로, 값이 문자열일 때만 text 로 낸다.
    this.settleRelit();
    /*
     * 슬래시 차례도 한 차례다 (2026-11-12). 이벤트 없이 끝난 슬래시는 `streamStart` 를 내지 않아, 실행 중에 대기시킨 슬래시 명령이 돌 때 웹뷰가 그 시작을 몰랐다
     * (말풍선의 대기 표시가 남고 결과가 앞 묶음에 그려진다). 이벤트를 낸 슬래시는 `started` 를 켠 채 끝나, 같은 프로세스의 다음 차례가 `streamStart` 없이 돌았다(중지 버튼이 꺼진 채).
     * VS Code 는 슬래시 갈래에서도 `streamStart` 를 낸다 — 같은 규칙으로 맞춘다.
     */
    if (!this.started) this.writeStreamStart();
    this.started = false;
    const text = (result as { text?: unknown }).text;
    if (typeof text === "string") {
      // 손잡이(`actions`)도 함께 넘긴다 — VS Code 의 `slashToViewResult` 와 같은 규칙(QA v58).
      // 빠뜨리면 VS2022 웹뷰에서만 [기존 작업 이어서] 같은 버튼이 사라진다.
      const actions = (result as { actions?: unknown }).actions;
      this.write({ type: "slashResult", result: { kind: "text", text, ...(Array.isArray(actions) && actions.length ? { actions } : {}) } });
      return;
    }
    /*
     * 4차 QA Q4-09 · 모르는 슬래시 오류: 이 둘은 JSON 으로 내면 "Slash command" 카드에 원시 이벤트가 찍히고 오류가 읽히지 않았다.
     * - `error`: 웹뷰가 알아듣는 error 결과로 낸다(사람이 읽는 한 줄).
     * - `event`: 진행 중에 `emit` 으로 이미 카드가 그려졌고 마지막 이벤트도 같은 것이다 — 카드를 또 만들지 않고 실행 표시만 끄도록 빈 text 로 낸다(웹뷰는 빈 text 를 카드 없이 끝낸다).
     * - `run`: 프롬프트는 호스트가 다음 차례로 다시 돌린다 — 보여 줄 결과가 아니다.
     */
    if (result.kind === "error") {
      this.write({ type: "slashResult", result: { kind: "error", message: result.message } });
      return;
    }
    if (result.kind === "event" || result.kind === "run") {
      this.write({ type: "slashResult", result: { kind: "text", text: "" } });
      return;
    }
    this.write({ type: "slashResult", result: { kind: "json", value: result } });
  }

  /**
   * 호스트 안내 한 줄 — 대화 파일을 읽거나 쓰지 못한 일 같은 것 (2026-11-09 QA R3-002 · R3-003).
   *
   * 이 호스트(VS2022)는 exit 0 이면 stderr 를 화면에 보이지 않으므로, 침묵하던 저장 실패 · 손상 복구를 **화면에 닿는 통로**로 낸다.
   * 웹뷰의 `focusInput.notice` 는 오류가 아닌 안내 카드다 — 실행 표시를 끄지 않고 포커스도 옮기지 않는다(2026-11-04 QA BUG-009 가 같은 이유로 고른 통로).
   * 새 메시지 종류를 만들지 않아 이미 설치된 웹뷰도 그린다.
   */
  notice(text: string): void {
    this.write({ type: "focusInput", notice: text });
  }

  queue(event: RuntimeQueueEvent): void {
    // 멈춤으로 대기열이 비었다 — 사람이 친 글을 입력칸으로 되돌린다. VS Code 의 `returnQueuedPromptsToInput` 과 같은 뜻 · 같은 메시지다 (2026-11-04 QA BUG-009).
    if (event.action === "cancelled-all" && event.returned?.length) {
      const notice = this.language === "ko"
        ? `실행을 멈췄습니다. 대기 중이던 글 ${event.returned.length}개는 실행하지 않고 입력칸으로 되돌렸습니다.`
        : `Stopped. ${event.returned.length} queued message(s) were not run and are back in the input box.`;
      // 돌려준 지시의 id 도 싣는다 — 웹뷰가 그 말풍선을 id 로 거두고, id 없던 지시의 글만 글자로 고른다(R183-07 2차 검토 N2 · 3차 검토 L1).
      const ids = event.returnedIds && event.returnedIds.length > 0 ? { restoredPromptIds: event.returnedIds } : {};
      this.write({ type: "focusInput", restoreText: event.returned.join("\n\n"), ...ids, notice });
    }
    /*
     * 웹뷰의 `queue` 는 실행 여부와 대기 수 둘만 본다. 예전에는 사건에 없는 필드를 읽어 늘 `queued: 0` 이었고 끝에서 칩을 거두지도 않았다 — 이 길은 실행 중 후속 지시를 전달한 적이 없어(BUG-009)
     * 드러나지 않았다. 대기 수를 싣고, 끝(`summary` · `slash`)에서 `settleRelit` 이 칩을 거두게 한다.
     */
    this.relit = true;
    this.write({ type: "queue", running: true, queued: event.size });
  }

  summary(summary: RuntimeSummary): void {
    /*
     * 끝. 순서가 중요하다 — `finalAnswer` 를 `streamEnd` **앞에** 내야 웹뷰가 스트리밍으로
     * 쌓은 본문을 최종본으로 갈아 끼운 뒤 거품을 닫는다. 뒤집으면 닫힌 거품에 답이 도착해
     * 화면에 아무것도 남지 않는다.
     *
     * 빈 답에는 `finalAnswer` 를 내지 않는다. 도구만 돌고 끝난 실행(또는 중단된 실행)에
     * 빈 문자열을 보내면 **쌓아 둔 스트리밍 본문이 지워진다.**
     */
    if (typeof summary.text === "string" && summary.text.length > 0) {
      this.write({ type: "finalAnswer", value: summary.text });
    }
    /*
     * 왜 멈췄는지를 **화면에도** 말한다 — Plan 160 (QA v50 BUG-017, 사용자 보고).
     *
     * 사용자가 본 것은 이것뿐이었다:
     *
     * ```text
     * fetch failed
     * 엔진이 종료 코드 1 로 끝났습니다.
     * ```
     *
     * 같은 실패에 터미널은 세 줄을 냈다 — `fetch failed` 에 더해 "모델 서버와 통신하지
     * 못해 실행이 멈췄습니다" 와 "설정 › Provider에서 주소·모델 이름·API 키를 확인하세요".
     * 그 두 줄을 만드는 `describeRunStop` 은 **`ttyRenderer` 에만** 배선돼 있었다.
     *
     * 고칠 수 있는 사람에게 고치는 법이 가지 않았다. `fetch failed` 는 원인도 아니고
     * 다음 행동도 아니다 — 사용자는 같은 실행을 반복하며 같은 줄을 다시 받는다.
     *
     * `error` 로 내는 이유는 웹뷰가 그리는 모양이 그것뿐이기 때문이다(`msg.message` 한 줄).
     * 새 메시지 종류를 더하면 웹뷰·호스트 양쪽을 고쳐야 하고, 그동안 옛 웹뷰를 든 호스트는
     * 아무것도 못 본다.
     */
    if (!summary.success) {
      // 이 렌더러의 다른 문구와 같은 언어로 (종합 QA 2026-10-17, BUG-038).
      const described = describeRunStop(summary.stopReason, {
        maxIterations: summary.iterations,
        cause: this.lastErrorMessage,
      }, this.language);
      if (described) {
        const hint = described.hint ? `\n${described.hint}` : "";
        // `cause`: 앞서 이미 그려진 원문 오류다. 웹뷰가 이 안내와 합쳐 카드 하나로 보이고 원문은 접힌 상세로 둔다 (4차 QA Q4-32).
        this.write({ type: "error", message: `${described.message}${hint}`, ...(this.lastErrorMessage ? { cause: this.lastErrorMessage } : {}) });
      }
    }
    this.settleRelit();
    this.write({ type: "streamEnd" });
    this.started = false;
    this.lastErrorMessage = undefined;
  }

  /**
   * 실행이 끝을 못 봤다 — 화면에 "이어서 하기" 를 띄운다 (Plan 159 ①, 사용자 보고).
   *
   * ## 무엇이 빠져 있었나
   *
   * > "VS2022에서 정지시 재시작이나 정지시 다시 시작같은 버튼 표시나 재시작기능이
   * > code에 비해 떨어지는것같아"
   *
   * VS Code 는 `SidebarChatProvider.setIncompleteRun()` 에서 실행이 실패로 끝날 때마다
   * `incompleteRun` 을 보내 **그 자리에서** 버튼을 띄운다. VS2022 는 같은 웹뷰를 쓰지만
   * 엔진을 CLI 자식 프로세스로 부르고, 이 렌더러는 `finalAnswer` 와 `streamEnd` 만 냈다.
   * 그래서 그 버튼은 `ui-init` 이 도는 **창을 여는 순간에만** 떴다 — 실행 중에 멈추면
   * VS 를 껐다 켜야 보였다.
   *
   * 도구 호출 한도(`Tool "bash" called 51 times…`)처럼 **한 번에 끝나는 중단**에서 특히
   * 아프다. 사용자는 멈춘 화면과 영어 오류 한 줄만 받고, 이어 갈 방법이 화면에 없다.
   *
   * ## 판정은 새로 만들지 않는다
   *
   * `shouldOfferContinue(session)` 은 `ui-init` 이 창을 열 때 쓰는 바로 그 술어다. 같은
   * 사실을 두 규칙으로 판정하면 "창을 열면 버튼이 뜨는데 방금 멈췄을 때는 안 뜬다" 같은
   * 어긋남이 생긴다 — 이 결함이 정확히 그 모양이었다.
   *
   * `progress` 를 함께 내는 것도 VS Code 와 같다. 그쪽이 `continuationPrompt` 를 실어
   * 화면이 **무엇을 다시 보낼지** 알게 한다.
   */
  offerContinue(runId: string, stopReason: string, continuationPrompt: string): void {
    this.write({ type: "incompleteRun", runId, stopReason });
    this.write({
      type: "progress",
      event: { taskId: runId, stage: "incomplete", title: "Run incomplete", status: "paused", stopReason, continuationPrompt },
    });
  }
}

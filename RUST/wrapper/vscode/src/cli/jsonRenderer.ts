import type { LanguageSetting } from "../config/schema.js";
import type { RuntimeEvent, RuntimeSummary } from "../engine/runtime/MessageTypes.js";
import type { RuntimeQueueEvent } from "../engine/runtime/RuntimeController.js";
import { localizeRuntimeMessage, resolveLanguageSetting, type ResolvedLanguage } from "../i18n/index.js";
import { describeRunStop } from "../engine/runtime/RunStopDescription.js";
import type { SlashCommandResult } from "../ui/slashCommands/SlashCommandRegistry.js";

/**
 * 이 이벤트에서 **사람이 읽는 문구**가 담긴 필드를 꺼낸다 (Plan 135 D-3).
 *
 * 목록은 `TtyRenderer` 가 `localizeRuntimeMessage` 를 거는 자리와 **같다** — 같은 CLI 경로의
 * 두 렌더러가 "무엇이 메시지인가" 에 대해 다른 답을 내면, 터미널에서 번역된 문장이 JSON
 * 소비자에게는 영어로 가거나 그 반대가 된다.
 *
 * `permission-result` 는 `TtyRenderer` 가 따로 찍지 않지만 같은 모양의 `reason` 을 들고 있어
 * 함께 넣는다. 빠뜨리면 승인 결과만 영어로 남는다.
 */
function localizableText(event: RuntimeEvent): string | undefined {
  switch (event.type) {
    case "status":
    case "error":
    case "tool-error":
      return event.message;
    case "permission-request":
    case "permission-result":
      return event.reason;
    case "recovery":
      return event.errorSummary;
    // Plan 147 (QA v45 BUG-008): `TtyRenderer` 가 이 줄에도 번역을 걸게 됐으므로 여기도
    // 함께 온다. 한쪽만 고치면 이 머리말의 "두 목록은 같다" 가 거짓이 되고, 터미널에서는
    // 번역된 문장이 JSON 소비자(VS2022 확장 등)에게는 영어로 간다.
    case "failure":
      return event.failure.message;
    default:
      return undefined;
  }
}

/**
 * CLI 의 JSON Lines 출력.
 *
 * ## `localized` 를 더한 이유 (Plan 135 D-3)
 *
 * 엔진은 영어로 문구를 내고 **호스트가 번역한다** — VSIX 는 `SidebarChatProvider` 에서,
 * CLI 의 터미널 출력은 `TtyRenderer` 에서 그렇게 한다. 그런데 이 렌더러만 번역하지 않아,
 * JSON 을 읽는 호스트(VS2022 확장 등)에는 영어만 도착했다.
 *
 * 번역 규칙표(`src/i18n/runtimeMessages.ts`, 94개 정규식)를 소비자 쪽 언어로 옮겨 적는 것은
 * **사본을 만드는 일**이고, 사본은 제품 문구가 바뀌어도 조용히 통과한다. 그래서 번역을
 * 한 곳에 남기고 결과만 실어 보낸다.
 *
 * ## 조건: 기존 필드를 바꾸지 않는다
 *
 * `localized` 는 **더하기만** 한다. 기존 JSON 소비자(스모크 스크립트 셋)가 읽는 키는 그대로
 * 있어야 하고, 시험이 그것을 고정한다.
 *
 * ## `tool-error` 에서 TTY 와 일부러 갈리는 곳
 *
 * `TtyRenderer` 는 `formatToolErrorMessage` 로 셸 payload 를 한 줄로 접고 stderr 를 몇 줄로
 * 자른다 — 그 함수 머리말이 스스로 "Display only" 라고 적는다. JSON 소비자에게 그것을
 * 적용하면 **정보를 잃는다**(전체 stderr 가 사라진다). 그래서 여기서는 자르지 않고 번역만
 * 한다. 두 렌더러가 다른 것은 서식이지 번역이 아니다.
 */
export class JsonRenderer {
  private readonly language: ResolvedLanguage;
  /** 마지막 오류 문구. `describeRunStop` 이 설정 오류와 연결 오류를 가르는 근거다. */
  private lastErrorMessage: string | undefined;

  /**
   * `TtyRenderer` 와 같은 방식으로 `auto` 를 푼다 — 설정값을 그대로 넘기면 `auto` 가 언제나
   * 영어로 떨어진다(10회차 R10-3 이 그 결함을 고쳤다).
   */
  constructor(language: LanguageSetting = "auto") {
    this.language = resolveLanguageSetting(language, Intl.DateTimeFormat().resolvedOptions().locale);
  }

  event(event: RuntimeEvent): void {
    // Plan 160 (QA v50 BUG-017): `describeRunStop` 이 설정 오류와 연결 오류를 가르는 근거.
    if (event.type === "error" && typeof (event as { message?: unknown }).message === "string") {
      this.lastErrorMessage = (event as { message: string }).message;
    }
    const source = localizableText(event);
    // 문구가 없는 이벤트에는 키를 붙이지 않는다 — 소비자 규칙은 "localized 가 있으면 그것을
    // 보여 준다" 하나로 끝나야 하고, 빈 문자열이 섞이면 그 규칙이 무너진다.
    const payload = source === undefined
      ? event
      : { ...event, localized: localizeRuntimeMessage(source, this.language) };
    process.stdout.write(`${JSON.stringify(payload)}\n`);
  }

  slash(result: SlashCommandResult): void {
    process.stdout.write(`${JSON.stringify({ type: "slash-result", ...result })}\n`);
  }

  /**
   * 슬래시 명령이 모델 실행 없이 끝났을 때의 `summary` 한 줄 — 4차 QA N5.
   *
   * 모델 실행의 json 출력은 늘 `summary` 로 끝나는데, 슬래시 명령(`/status` · `/doctor` · 오류)은 `slash-result` 한 줄로 끝나 소비자가 "끝났다" 를 찾을 줄이
   * 없었다. `slash-result` 는 그대로 두고(기존 소비자 호환) 그 **뒤에** 더한다. `kind: "run"` 은 모델 실행이 이어서 자기 `summary` 를 내므로 더하지 않는다.
   * `failed` 는 종료 코드 판정(`slashResultExitCode` — 오류 · 멈춘 계획 · 실패한 목표)과 같은 값이다.
   */
  slashSummary(result: SlashCommandResult, failed: boolean): void {
    if (result.kind === "run") return;
    const text = result.kind === "text" ? result.text : result.kind === "error" ? result.message : (result.event as { message?: string }).message ?? "";
    const stopReason = failed ? "tool_error" : "final_answer";
    process.stdout.write(`${JSON.stringify({
      type: "summary",
      summary: { runId: `slash-${Date.now()}`, stopReason, success: !failed, text, iterations: 0 },
      stopReason,
      slash: true,
    })}\n`);
  }

  queue(event: RuntimeQueueEvent): void {
    process.stdout.write(`${JSON.stringify(event)}\n`);
  }

  summary(summary: RuntimeSummary): void {
    /*
     * 왜 멈췄는지를 **기계 소비자에게도** 준다 — Plan 160 (QA v50 BUG-017).
     *
     * 이 표(`describeRunStop`)는 `ttyRenderer` 에만 걸려 있었다. 그래서 같은 실패가
     * 터미널에서는 "모델 서버와 통신하지 못해 …" 로, 이 통로에서는 `fetch failed` 로만
     * 보였다. 호스트가 스스로 같은 판정을 다시 만들면 두 벌이 되고, 두 벌은 갈라진다.
     *
     * 필드를 **더하기만** 한다. `stopReason` 을 읽던 소비자는 그대로 동작한다.
     */
    const described = summary.success
      ? undefined
      // `localized` 와 같은 언어로 (종합 QA 2026-10-17, BUG-038).
      : describeRunStop(summary.stopReason, { maxIterations: summary.iterations, cause: this.lastErrorMessage }, this.language);
    process.stdout.write(`${JSON.stringify({
      type: "summary",
      summary,
      stopReason: summary.stopReason,
      ...(described ? { description: { message: described.message, ...(described.hint ? { hint: described.hint } : {}) } } : {}),
    })}\n`);
    this.lastErrorMessage = undefined;
  }
}

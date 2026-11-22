import type { UserQuestionHandler, UserQuestionPrompt, UserQuestionResult } from "../engine/tools/UserQuestion.js";
import type { PendingInteractions } from "../engine/runtime/PendingInteractions.js";
import type { RuntimeEvent } from "../engine/runtime/MessageTypes.js";
import { readLine } from "./readLine.js";
import { tsafe } from "./terminalSafeText.js";

export class CliQuestionHandler implements UserQuestionHandler {
  constructor(
    private readonly options: {
      json: boolean;
      answer?: string;
      autoAnswerDefault?: boolean;
      /** Plan 137: 조종 채널로 답을 기다린다. 없으면 이 경로 전체가 없는 것과 같다. */
      pending?: PendingInteractions;
      /** Plan 137 D-4: 답을 기다리는 상한(ms). 0 이하면 기다리지 않는다. */
      interactiveControlTimeoutMs?: number;
      /** 답 없는 카드의 연속 횟수를 승인 카드와 함께 센다(`CliPermissionPrompter`). */
      unanswered?: { noteCardAnswered(): void; noteCardTimedOut(): void };
      /**
       * 호스트가 볼 질문 카드(`user-question` · `user-answer` 사건)를 내는 통로 (2026-11-09 3차 QA R3-001).
       *
       * 도구 경로(`ask_user_question`)는 `ToolExecutor` 가 사건을 먼저 내고 `announced` 를 켜서 부른다. 게이트 · 계획 · 슬래시는 이 핸들러를
       * 직접 부르므로 사건이 없었고, 조종 채널 호스트(VS2022)는 보이지 않는 질문에 대기 상한(기본 300초)을 통째로 기다렸다.
       * VS Code 는 같은 이유로 `SidebarChatProvider.askUserQuestion` 에서 카드를 직접 올린다(Plan 112 F-1).
       */
      announce?: (event: RuntimeEvent) => void;
      /** 직접 호출 사건에 실을 실행 id. 없으면 질문 id 로 대신한다(진행 중인 실행이 없는 슬래시 구간). */
      currentRunId?: () => string | undefined;
    },
  ) {}

  async askUserQuestion(prompt: UserQuestionPrompt): Promise<UserQuestionResult> {
    /*
     * Plan 137 — 조종 채널이 켜져 있으면 사람의 답을 기다린다.
     *
     * `--answer` 보다 **뒤**에 둔다. `--answer` 는 사용자가 실행 전에 명시적으로 지정한
     * 값이고, 명시적 지정이 채널보다 우선하는 것이 이 저장소의 일관된 규칙이다
     * (`--yes` 가 설정보다 우선하는 것과 같은 결).
     */
    if (this.options.answer !== undefined) {
      return { answered: true, answer: this.options.answer, reason: "Answered by --answer.", source: "cli-answer" };
    }
    // Autonomous workers (sub-agents) cannot prompt a human, so auto-answer with the question's
    // own default/first choice instead of failing with awaiting_input (which stalled the agent).
    if (this.options.autoAnswerDefault) {
      const answer = prompt.defaultAnswer ?? prompt.choices?.[0] ?? "yes";
      return { answered: true, answer, reason: "Auto-answered with default (non-interactive worker).", source: "auto-default" };
    }
    if (this.options.pending) {
      const waitLimitMs = this.options.interactiveControlTimeoutMs ?? 0;
      const askedAt = Date.now();
      // 카드는 대기를 등록하기 **전에** 낸다 — 호스트가 답을 보내기 시작하는 순간 받을 곳이 있어야 한다.
      const announce = waitLimitMs > 0 && !prompt.announced ? this.options.announce : undefined;
      const runId = this.options.currentRunId?.() ?? prompt.questionId;
      this.announceQuestion(announce, runId, prompt);
      const answered = await this.options.pending.register(
        prompt.questionId,
        "question",
        waitLimitMs,
      );
      if (answered && typeof answered.answer === "string") {
        this.announceAnswer(announce, runId, prompt, true, answered.reason ?? "Answered by host.");
        this.options.unanswered?.noteCardAnswered();
        // `source: "host"` 는 이미 있는 값이다 — 유니온을 넓히지 않는다. 답이 호스트에서
        // 온다는 뜻이 정확히 이 경우다.
        return { answered: true, answer: answered.answer, reason: answered.reason ?? "Answered by host.", source: "host" };
      }
      // 모델이 답 없는 질문을 다시 부르면 끝나지 않는다 — 상한 1초에서 280초 · 모델 261회, 기본 상한이면 21시간이 넘는다 (묶음 D 재검토 M-1). 승인 카드와 같은 연속 횟수로 끝낸다.
      if (waitLimitMs > 0 && Date.now() - askedAt >= waitLimitMs) this.options.unanswered?.noteCardTimedOut();
      // 답이 없었다 → 아래 기존 갈래로 그대로 흘러간다 (Plan 137 D-4). 화면의 카드는 거둔다.
      this.announceAnswer(announce, runId, prompt, false, "User input required in noninteractive mode.");
    }
    if (this.options.json || !process.stdin.isTTY) {
      return { answered: false, reason: "User input required in noninteractive mode." };
    }
    process.stderr.write(formatQuestion(prompt));
    const typed = await readLine();
    // Ctrl+C 는 답이 아니다 — 기본값으로 진행하면 취소가 승낙이 된다 (2026-11-04 QA BUG-030).
    if (typed === undefined) return { answered: false, reason: "Cancelled by Ctrl+C at the question prompt." };
    const answer = typed.trim() || prompt.defaultAnswer;
    if (!answer) return { answered: false, reason: "No answer provided." };
    return { answered: true, answer, reason: "Answered by user.", source: "user" };
  }

  /** 사건 방출은 계측과 같다 — 실패가 질문의 결과를 바꾸지 않는다. */
  private announceQuestion(announce: ((event: RuntimeEvent) => void) | undefined, runId: string, prompt: UserQuestionPrompt): void {
    if (!announce) return;
    try {
      announce({
        type: "user-question",
        timestamp: new Date().toISOString(),
        runId,
        questionId: prompt.questionId,
        toolCallId: prompt.toolCallId,
        question: prompt.question,
        choices: prompt.choices,
        defaultAnswer: prompt.defaultAnswer,
        input: prompt.input,
      });
    } catch {
      // 카드가 나가지 못해도 기존 대기 · 상한 규칙이 그대로 지킨다.
    }
  }

  private announceAnswer(announce: ((event: RuntimeEvent) => void) | undefined, runId: string, prompt: UserQuestionPrompt, answered: boolean, reason: string): void {
    if (!announce) return;
    try {
      announce({ type: "user-answer", timestamp: new Date().toISOString(), runId, questionId: prompt.questionId, toolCallId: prompt.toolCallId, answered, reason });
    } catch {
      // 위와 같다.
    }
  }
}

function formatQuestion(prompt: UserQuestionPrompt): string {
  const choices = prompt.choices?.length ? tsafe`\nChoices: ${prompt.choices.join(", ")}` : "";
  const defaultAnswer = prompt.defaultAnswer ? tsafe`\nDefault: ${prompt.defaultAnswer}` : "";
  return `${tsafe`Question: ${prompt.question}`}${choices}${defaultAnswer}\nAnswer: `;
}

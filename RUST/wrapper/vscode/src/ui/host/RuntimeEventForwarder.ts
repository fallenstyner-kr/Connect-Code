import type { RuntimeEvent } from "../../engine/runtime/MessageTypes.js";
import { localizeRuntimeMessage, type ResolvedLanguage } from "../../i18n/index.js";
import type { HostToWebview, ToolUseView } from "../webview/types.js";

/**
 * 엔진 이벤트를 웹뷰 메시지로 옮긴다 — Plan 141 ②-B.
 *
 * ## 왜 여기로 뗐나
 *
 * 이 함수는 `SidebarChatProvider` 안에 있었다. 그런데 네 번째 호스트(VS2022)가 같은 웹뷰를
 * 쓰기 시작하면서, 이 번역이 **호스트마다 한 벌씩** 생길 참이었다.
 *
 * 그 대가는 이 저장소에 이미 기록되어 있다:
 *
 * > "확장(`SidebarChatProvider`)은 `agentStatus` 를 예전부터 그리는데 데스크톱만 `case` 가
 * > [없었다]" — `desktop/src/agent/DesktopAgentRuntime.ts`
 *
 * 한 벌만 두면 엔진이 이벤트를 하나 더할 때 **모든 호스트가 같이 따라온다.** 빠뜨릴 자리가
 * 없어진다.
 *
 * ## 왜 `vscode` 를 모르나
 *
 * 원본은 `hostLanguage(this.settings.language)` 를 불렀는데 그 함수는 `vscode` 를 import
 * 한다(`vscode.env.language` 를 읽는 유일한 자리다). 그래서 **푼 언어를 인자로 받는다** —
 * 그 결정은 호스트가 하고, 번역은 여기서 한 번만 한다.
 *
 * ## 무엇을 내보내지 않나
 *
 * `message-stop` 은 일부러 아무것도 내지 않는다. 엔진은 LLM 차례마다 그것을 내는데 도구
 * 호출과 다음 차례가 이어질 수 있어서, 그것을 `streamEnd` 로 옮기면 **실행 도중에 상태
 * 표시줄이 멈추고 중지 버튼이 사라진다.** `streamEnd` 는 실행이 끝난 뒤 호스트가 한 번 낸다.
 */
export interface ForwardContext {
  /** 웹뷰로 내보내는 곳. */
  post(message: HostToWebview): void;
  /** 이미 푼 표시 언어. `auto` 해석은 호스트의 몫이다(위 머리말). */
  language: ResolvedLanguage;
  /** 컨텍스트 게이지가 쓰는 분모. */
  maxTokens: number;
  /**
   * 도구 호출 id → 화면에 이미 보인 도구.
   *
   * 결과 이벤트에는 입력이 없다. 이 지도가 없으면 도구가 끝날 때 카드가 **무엇을 실행한
   * 것인지 잃는다** — 그래서 호출 때 넣고 결과 때 꺼낸다. 호스트가 소유하는 이유는 실행
   * 사이에 살아 있어야 하기 때문이다.
   */
  activeToolUses: Map<string, ToolUseView>;
  /** 질문 카드가 보여 줄 대기 예산. */
  cardWaitTimeoutMs: number;
}

export function toolUseFrom(event: { toolCallId: string; name: string; input?: unknown }): ToolUseView {
  return { id: event.toolCallId, name: event.name, input: event.input ?? {} };
}

export function stringify(value: unknown): string {
  return typeof value === "string" ? value : JSON.stringify(value, null, 2);
}

/*
 * 실행 **전에** 막힌 도구 호출의 엔진 문구 (`ToolExecutor.execute` 의 실행 전 반환). 번역 **전** 원문으로 본다 — 화면 문구는
 * `localizeRuntimeMessage` 를 거쳐 한국어가 될 수 있다.
 */
const NOT_RUN_MESSAGE = /^(?:Tool '[^']+' was not run:|Tool '[^']+' is not available in the [\w-]+ execution profile\.|CAPABILITY_NOT_AVAILABLE:|Tool pre-hook failed:|Plan First (?:requires|plan is missing)|Invalid [\w-]+ input:)/;

/**
 * 도구가 **실행되지 않은** 실패인가 (QA1029 VSCODE-R2-001 · VSCODE-BUG-011).
 *
 * 실측(1.7.4 r2, 2/2): 계획 전 확인 턴에서 거절된 bash 가 "Exit: unknown / (no stdout or stderr) / Note: … may have failed to
 * launch … or was terminated early" 로 보였다 — 모델은 "Tool 'bash' was not run: …" 을 받았다. 권한을 거부했을 때도 같은 카드가
 * 섰다. 웹뷰의 셸 카드는 구조화 결과가 없으면 종료 코드를 "unknown" 으로 읽고 실행 실패 안내를 붙이기 때문이다.
 *
 * 판정: 구조화 결과(`event.result`)가 있으면 실행된 것이다. 없을 때 정책 · 사람의 거부(`policyDenied`) 또는 실행 전 거절 문구면
 * 거절이다. 감시 시간 초과처럼 실행 중에 던져진 실패는 실행됐을 수 있으므로 거절이라 하지 않는다(종전 안내 유지).
 */
export function toolErrorWasNotRun(event: { message: string; result?: unknown; policyDenied?: string }): boolean {
  if (event.result !== undefined) return false;
  return Boolean(event.policyDenied) || NOT_RUN_MESSAGE.test(event.message);
}

/**
 * 재시도의 최대 횟수 (QA 2026-10-22, V-BUG-006).
 *
 * `retry` 이벤트에는 최대 횟수 칸이 없다. 내보내는 두 곳(`RetryPolicy` · `ToolExecutor`)은 문구에 `(지금/최대)` 를 싣고,
 * 화면 본문도 그 문구다. 그 `지금` 이 이벤트의 시도 번호와 같을 때만 `최대` 를 쓴다 — 모르면 `undefined` 이고 웹뷰는
 * 분모 없이 그린다. 지어낸 분모보다 없는 분모가 낫다.
 */
export function retryTotal(attempt: number, message: string | undefined): number | undefined {
  const match = /\((\d+)\/(\d+)\)/.exec(message ?? "");
  if (!match || Number(match[1]) !== attempt) return undefined;
  const total = Number(match[2]);
  return total >= attempt ? total : undefined;
}

/** 재시도 분모 — 필드가 있고 말이 되면(현재 번호 이상) 그것, 아니면 문구에서 (G-5(c)). */
function retryTotalOf(event: { attempt: number; message?: string; maxAttempts?: number }): number | undefined {
  if (event.maxAttempts !== undefined) {
    return Number.isInteger(event.maxAttempts) && event.maxAttempts >= event.attempt ? event.maxAttempts : undefined;
  }
  return retryTotal(event.attempt, event.message);
}

export function forwardRuntimeEvent(event: RuntimeEvent, ctx: ForwardContext): void {
  const post = ctx.post;
  // 별칭을 두지 않는다 — `permission-reason-i18n` 가드가 `case` 절 본문에서
  // `localizeRuntimeMessage` 라는 **이름**을 찾는다. 그 그물을 느슨하게 하지 않는다.
  switch (event.type) {
    case "text-delta":
      post({ type: "streamChunk", value: event.text });
      return;
    case "reasoning-delta":
      /*
       * 사고는 답과 **다른 채널**로 보낸다 (105회차). `streamChunk` 로 섞으면 대화
       * 본문이 되고, 그러면 세션 이력·내보내기·복사에 모델의 혼잣말이 들어간다.
       */
      post({ type: "reasoningChunk", value: event.text });
      return;
    case "message-stop":
      // 머리말 참조 — 이것을 streamEnd 로 옮기면 실행 도중에 화면이 끝난 것처럼 된다.
      return;
    case "usage":
      post({
        type: "usage",
        inputTokens: event.usage.inputTokens,
        outputTokens: event.usage.outputTokens,
        cacheCreationInputTokens: event.usage.cacheWriteTokens,
        cacheReadInputTokens: event.usage.cacheReadTokens,
        maxTokens: ctx.maxTokens,
      });
      return;
    case "tool-call":
      ctx.activeToolUses.set(event.toolCallId, toolUseFrom(event));
      post({ type: "toolStart", toolUse: toolUseFrom(event) });
      return;
    case "tool-result":
      post({
        type: "toolEnd",
        toolUse: ctx.activeToolUses.get(event.toolCallId) ?? toolUseFrom(event),
        result: { ok: true, content: stringify(event.result), data: event.result },
      });
      return;
    case "tool-error":
      /*
       * F-2 (Plan 84): 도구가 구조화된 실패를 돌려줬으면(bash 의 {exitCode,stdout,stderr,
       * timedOut} 같은) 그것을 `data` 로 넘겨 웹뷰가 종료 코드와 출력을 그릴 수 있게 한다 —
       * 그러지 않으면 정보 없이 "Exit: unknown" 만 남는다.
       *
       * 21회차 후속: 정책 **거부** 사유가 여기로 흘러 화면에 닿는다. `ask` 는 승인 카드가
       * 따로 옮겨 주는데 `deny` 는 옮기는 사람이 없어 영어로 떴다. `data` 는 웹뷰가 종료
       * 코드를 읽는 원본이므로 **구조가 있으면 손대지 않고**, 문자열뿐인 대체 경로만 함께
       * 옮겨 두 자리가 다른 말을 하지 않게 한다.
       */
      post({
        type: "toolEnd",
        toolUse: ctx.activeToolUses.get(event.toolCallId) ?? toolUseFrom(event),
        result: {
          ok: false,
          content: localizeRuntimeMessage(event.message, ctx.language),
          data: event.result ?? { message: localizeRuntimeMessage(event.message, ctx.language) },
          ...(toolErrorWasNotRun(event) ? { refused: true as const } : {}),
        },
      });
      return;
    case "permission-request":
      post({ type: "permissionPreparing", requestId: event.requestId });
      // Plan 103 (F-4): `critical` 을 함께 보내 카드가 "항상 허용" 을 숨기게 한다 — critical
      // 승인은 기억되지 않으므로 그 버튼은 지킬 수 없는 약속이었다("always 를 눌러도 또 묻는다").
      // W-2(코드감사 2026-12-03 3차): 엔진이 보낸 `cannotRemember` 도 넘긴다 — 웹뷰는 critical || cannotRemember 일 때 "항상 허용" 을 숨긴다.
      post({ type: "permissionRequest", request: { requestId: event.requestId, reason: localizeRuntimeMessage(event.reason, ctx.language), detail: stringify(event.input), critical: event.critical === true, ...(event.cannotRemember === true ? { cannotRemember: true } : {}), toolUse: { id: event.requestId, name: event.tool, input: event.input } } });
      return;
    case "permission-result":
      post({ type: "permissionResolved", requestId: event.requestId, decision: event.approved ? "allowOnce" : "deny" });
      return;
    case "user-question":
      // Plan 112 (F-4): timeoutMs/defaultAnswer 가 있어야 카드가 남은 시간과 "답하지 않으면
      // 무엇이 되는지" 를 말한다 — 없으면 조용히 멈춘 것처럼 보인다.
      post({
        type: "userQuestion",
        event: {
          requestId: event.questionId,
          question: event.question,
          options: event.choices,
          defaultAnswer: event.defaultAnswer,
          timeoutMs: ctx.cardWaitTimeoutMs,
          status: "paused",
        },
      });
      return;
    case "user-answer":
      if (event.answered) {
        post({ type: "userQuestion", event: { requestId: event.questionId, question: "", options: [], status: "answered" } });
      } else {
        post({ type: "userQuestionCanceled", requestId: event.questionId });
      }
      return;
    case "retry":
      // 분모는 최대 시도 횟수다 — 예전에는 현재 번호를 실어 "Retry 2/2, 3/3" 이 됐다 (QA 2026-10-22, V-BUG-006).
      // 엔진이 실은 분모(`maxAttempts`)를 먼저 쓴다 — 문구 파싱은 그 필드가 없는 옛 사건의 폴백이다 (2026-10-22 QA 후속, G-5(c)).
      post({ type: "retry", event: { attempt: event.attempt, total: retryTotalOf(event), errorSummary: event.message, createdAt: event.timestamp } });
      return;
    case "progress":
      post({ type: "progress", event: { ...event, createdAt: event.timestamp } });
      return;
    case "recovery":
      post({
        type: "recovery",
        event: { ...event, errorSummary: event.errorSummary ? localizeRuntimeMessage(event.errorSummary, ctx.language) : event.errorSummary, createdAt: event.timestamp },
      });
      return;
    case "contextWindow":
      post({ type: "contextWindow", event: { ...event, createdAt: event.timestamp } });
      return;
    case "promptDelivery":
      post({ type: "promptDelivery", event: { ...event, createdAt: event.timestamp } });
      return;
    case "failure":
      /*
       * 문구를 `error` 와 같이 옮긴다 (QA 2026-10-22, V-BUG-003). 엔진은 같은 provider 실패를 failure · error 로 두 번 내는데
       * 이쪽만 영어로 남아, 한국어 화면에서 웹뷰가 둘을 같은 실패로 알아보지 못하고 카드 두 장을 그렸다.
       */
      post({ type: "failure", event: { ...event, failure: { ...event.failure, message: localizeRuntimeMessage(event.failure.message, ctx.language), createdAt: event.failure.createdAt ?? event.timestamp } } });
      return;
    case "taskState":
      post({ type: "taskState", event: { ...event, createdAt: event.timestamp } });
      return;
    case "agentStatus":
      post({ type: "agentStatus", event: { ...event, createdAt: event.timestamp } });
      return;
    case "laneEvent":
      post({ type: "laneEvent", event: { ...event, detail: event.detail ? localizeRuntimeMessage(event.detail, ctx.language) : event.detail, createdAt: event.timestamp } });
      return;
    case "userMessage":
      post({ type: "userMessage", event: { ...event, createdAt: event.timestamp } });
      return;
    case "error":
      post({ type: "error", message: localizeRuntimeMessage(event.message, ctx.language) });
      return;
    case "status": {
      // updateKey("stall" 등)가 있어야 웹뷰가 카드 하나를 제자리에서 갱신한다 — 없으면
      // 틱마다 새 카드가 쌓인다.
      const statusMsg = localizeRuntimeMessage(event.message, ctx.language);
      post({
        type: "progress",
        event: { taskId: event.runId, stage: statusMsg, title: statusMsg, status: "running", updateKey: event.updateKey, createdAt: event.timestamp },
      });
      return;
    }
    case "session":
      post({ type: "taskState", event: { itemType: "session", id: event.sessionId, action: event.action, status: "completed", detail: event.action, createdAt: event.timestamp } });
      return;
    case "goal":
      post({ type: "goal", event: { ...event, goalId: event.goalId ?? event.runId, detail: event.message, createdAt: event.timestamp } });
      return;
    case "plan":
      // 멈춤 안내(원인 · 설정 키 · 다음 명령)를 화면 언어로 — 한국어 화면의 계획 카드가 영어뿐이었다 (2026-10-22 QA 후속, V-BUG-015).
      // 모르는 문장은 `localizeRuntimeMessage` 가 원문 그대로 돌려준다.
      post({ type: "plan", event: { ...event, planId: event.planId ?? event.runId, detail: localizeRuntimeMessage(event.message, ctx.language), createdAt: event.timestamp } });
      return;
    case "multi-edit":
      post({
        type: "multi-edit",
        event: {
          ...event,
          multiEditId: (event as Record<string, unknown>).multiEditId ?? event.runId,
          detail: (event as Record<string, unknown>).message,
          createdAt: event.timestamp,
        },
      });
      return;
    case "undo":
      // 1차 webview display: userMessage 카드로 낸다(자세한 내용은 slashResult 텍스트가 싣는다).
      post({
        type: "userMessage",
        event: {
          runId: event.runId,
          message: event.message,
          title: `undo:${event.action}`,
          level: event.status === "blocked" || event.status === "failed" ? "warning" : "info",
          createdAt: event.timestamp,
        },
      });
      return;
  }
}

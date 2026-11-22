import { activeProfile, type ConnectSettings } from "../../config/schema.js";
import { resolveWindow } from "../../engine/runtime/ContextBudgetPlanner.js";
import type { SessionRecord } from "../../engine/runtime/Session.js";
import type { ImageAttachment } from "../../providers/types.js";
import type { WebviewOptionalUiSettings, WebviewOutputVisibilitySettings } from "../webview/types.js";

/**
 * 설정과 세션에서 곧바로 나오는 화면 상태 — Plan 141 ②-D 후속.
 *
 * `SidebarChatProvider` 안에 흩어져 있던 순수 매퍼들을 모았다. 네 번째 호스트가 같은 화면을
 * 쓰므로 여기 두지 않으면 **호스트마다 한 벌씩** 생긴다 — 그 대가는
 * `RuntimeEventForwarder` 머리말에 적어 둔 그대로다.
 *
 * `vscode` 를 모른다. 그래서 CLI 가 그대로 쓴다.
 */

/**
 * 어떤 카드를 접어 둘 것인가.
 *
 * `||` 로 묶는 것이 핵심이다 — "비필수 작업 숨김" 과 "상태 표시 끔" 은 사용자에게 다른
 * 스위치지만 화면에서는 같은 결과를 낸다. 둘 중 하나라도 켜져 있으면 숨긴다.
 */
export function outputVisibilityForWebview(settings: ConnectSettings): WebviewOutputVisibilitySettings {
  return {
    hideNonEssentialTasks: settings.outputVisibility.hideNonEssentialTasks || !settings.outputVisibility.showStatus,
    hideNonEssentialMessages: settings.outputVisibility.hideNonEssentialMessages || !settings.outputVisibility.showToolOutput,
    showHiddenSummary: settings.outputVisibility.showHiddenSummary,
  };
}

/**
 * 어떤 입력 버튼을 보일 것인가(음성·VIM·이미지 붙여넣기).
 *
 * 보내지 않으면 웹뷰가 자기 기본값으로 그리는데, 그러면 <b>꺼 둔 기능의 버튼이 뜬다</b> —
 * 누르면 아무 일도 없고, 사용자는 그것을 고장으로 읽는다.
 */
export function optionalUiForWebview(settings: ConnectSettings): WebviewOptionalUiSettings {
  return {
    voiceEnabled: settings.optional.voice.enabled,
    vimModeEnabled: settings.optional.vimMode.enabled,
    imagePasteEnabled: settings.optional.imagePaste.enabled,
  };
}

/**
 * 실행 전 게이지 분모 — Plan 167 F-12.
 *
 * 엔진이 압축에 쓰는 규칙(`resolveWindow`)으로 활성 프로필의 창을 고른다(모델별 선언 → 프로필 선언 → 설정 상한).
 * 서버 계측·학습값은 실행이 알아야 하므로 여기서는 빠지고, 실행의 `contextWindow` 이벤트가 오면 웹뷰가 그 값을 쓴다.
 * 종전에는 설정 상한(`contextWindow.maxTokens`)을 그대로 보내 프로필이 창을 적어도 게이지가 200,000 을 분모로 했다.
 */
export function gaugeFallbackMaxTokens(settings: ConnectSettings): number {
  return resolveWindow(activeProfile(settings), undefined, settings.contextWindow).tokens;
}

/**
 * 지난 실행이 끝을 못 봤는가 — "이어서 하기" 버튼이 뜰 조건.
 *
 * `final_answer` 로 끝난 실행은 완결이다. 그 외의 종료 사유(도구 오류·중단·한도)는 사용자가
 * 이어 가고 싶을 수 있는 자리다. 메시지가 하나도 없으면 이어 갈 것도 없다.
 */
export function shouldOfferContinue(session: SessionRecord): boolean {
  return Boolean(session.messages.length && session.lastStopReason && session.lastStopReason !== "final_answer");
}

/** 끝을 못 본 실행을 이어 갈 때 보내는 기본 문구. 웹뷰의 Continue 카드도 이 문장을 싣는다. */
export const GENERIC_CONTINUATION_PROMPT = "Continue from the previous incomplete run.";

/**
 * Continue 가 실제로 무엇을 보낼지 (QA 2026-10-22, V-BUG-002).
 *
 * 실측(첫 실행 1/1): 모델이 없어 실패한 첫 질문 뒤 Add profile 로 서버를 등록하고 [Continue] 를 눌렀더니 모델 요청이
 * system + "Continue from the previous incomplete run." 뿐이었다. 대화는 프로필에 묶여 있어(`loadOrCreate`) 프로필이
 * 바뀌면 다음 실행은 **빈 새 대화**에서 돈다 — 원래 질문은 이전 대화(1 message)에 남고, 새 대화의 제목은 그 내부 문구가 됐다.
 *
 * 그래서 실패한 실행이 돈 **대화의 id** 를 기억했다가, 다음 실행이 쓸 대화가 **다른 대화일 때만** 질문을(첨부 이미지와
 * 함께) 다시 보낸다. 같은 대화면 종전처럼 "이어서" 만 보낸다 — 질문은 이미 거기 있다.
 *
 * 처음에는 "마지막 사용자 말이 그 질문인가" 로 판정했다. 독립 검토(review18-ui)가 틀렸다고 짚었다: 엔진은 같은 대화에
 * 합성 사용자 턴(`markSyntheticTurn` — 회복 힌트 등)을 넣고, 실행 중 "지금 반영" 메시지도 사용자 말로 남는다. 그 둘이
 * 마지막이면 같은 대화인데도 질문을 다시 보내 두 번 쌓였다. 대화 내용을 해석하지 않고 대화가 바뀌었는가만 본다.
 *
 * 화면이 다른 문구를 실었거나(진행 카드의 이어쓰기 문구), 기억이 없거나(창을 다시 열어 복원된 경우), 다음 대화를 열지
 * 못했으면 요청을 그대로 둔다.
 */
export interface IncompleteRunOrigin {
  /** 실패한 실행이 받은 질문(첨부 파일 내용은 이미 이 글에 들어 있다). */
  input: string;
  /** 그 실행이 돈 대화. */
  sessionId: string;
  /** 그 질문에 붙은 이미지 참조 — 다시 보낼 때 함께 간다. */
  images?: ImageAttachment[];
}

export function continuationPromptFor(
  requested: string | undefined,
  origin: IncompleteRunOrigin | undefined,
  nextSessionId: string | undefined,
): { prompt: string; resend: boolean; images?: ImageAttachment[] } {
  const prompt = requested && requested.trim() ? requested : GENERIC_CONTINUATION_PROMPT;
  if (prompt !== GENERIC_CONTINUATION_PROMPT || !origin || !origin.input.trim() || !nextSessionId) return { prompt, resend: false };
  if (origin.sessionId === nextSessionId) return { prompt, resend: false };
  return { prompt: origin.input, resend: true, ...(origin.images?.length ? { images: origin.images } : {}) };
}

/**
 * 모델이 정해지지 않아 요청 전에 멈춘 실패인가 (QA 2026-10-22, V-BUG-003) — 두 provider 가 던지는 우리 문장이다
 * (`OpenAICompatProvider` · `AnthropicProvider`). 이때 Continue 카드는 "연결을 확인하라" 가 아니라 모델을 고르는 길을 말한다.
 */
export function isMissingModelError(message: string | undefined): boolean {
  // 앞에 고정하지 않는다 — 라우터 · 재시도가 앞에 말을 덧붙여도 원인은 같다.
  return typeof message === "string" && /(OpenAI-compatible|Anthropic) request requires a model\./.test(message);
}

/** 워크플로 카드 한 장. `WorkflowStore` 의 기록을 화면이 아는 모양으로 옮긴다. */
export interface WorkflowRecordLike {
  id: string;
  kind: string;
  status: string;
  stages: Array<{ name: string; status: string }>;
  evidenceCount: number;
  meta?: Record<string, unknown>;
}

export function mapWorkflowRecord(record: WorkflowRecordLike, errorMessage?: string) {
  return {
    id: record.id,
    kind: record.kind,
    status: record.status,
    /*
     * 지금 어느 단계인가. 도는 단계가 없으면 다음 대기 단계를 보여 준다 — 둘 다 없으면
     * `-` 다. 빈 문자열을 주면 카드에 라벨만 남고 그 자리가 깨져 보인다.
     */
    stage: record.stages.find((s) => s.status === "running")?.name
      ?? record.stages.find((s) => s.status === "pending")?.name
      ?? "-",
    stages: record.stages.map((s) => ({ name: s.name, status: s.status })),
    evidenceCount: record.evidenceCount,
    errorMessage: errorMessage ?? (record.status === "failed" ? (record.meta?.errorMessage as string | undefined) : undefined),
    // Plan 83 (W-1): 진행 문구와 심장 박동 — "마지막 활동 N초 전" 멈춤 표시가 이것을 쓴다.
    detail: typeof record.meta?.currentDetail === "string" ? record.meta.currentDetail : undefined,
    heartbeatAt: typeof record.meta?.heartbeatAt === "string" ? record.meta.heartbeatAt : undefined,
  };
}

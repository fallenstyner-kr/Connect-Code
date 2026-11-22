import { homedir } from "node:os";
import { sessionTitle, type SessionRecord, type SessionRecoveryNotice } from "../../engine/runtime/Session.js";
import { isRealUserTurn } from "../../engine/runtime/SyntheticTurn.js";
import { queuedPromptBatchItems } from "../../engine/runtime/QueuedPromptContext.js";
import { webviewI18nBundle } from "../../i18n/index.js";
import type { ChatMessage } from "../../providers/types.js";
import type { RuntimeEvent } from "../../engine/runtime/MessageTypes.js";
import type { DisplayMessage, HostToWebview } from "../webview/types.js";

/**
 * 저장된 대화를 화면이 그릴 수 있는 모양으로 — Plan 141 ②-D.
 *
 * `SidebarChatProvider` 안에 있던 것을 뗐다. 네 번째 호스트가 세션 선택기를 열기 시작하면서
 * 같은 변환이 **호스트마다 한 벌씩** 생길 참이었고, 그 대가는 이 저장소에 이미 기록되어
 * 있다(`RuntimeEventForwarder` 머리말 참조).
 *
 * `vscode` 를 모른다 — 그래서 CLI 가 그대로 쓴다.
 *
 * 로그 계약: 계측 없음 — 저장본을 화면 모양으로 바꾸는 순수 변환이다. 예외 하나: `appendPlanTranscript` 는 넘겨받은 저장소로
 * 대화 파일에 계획 결말 두 줄을 덧붙인다(QA1029 VSCODE-R2-002). 실패는 삼킨다.
 */

/**
 * 도구 호출·시스템 턴을 걸러 내고 **사람과 모델의 말만** 남긴다.
 *
 * user 턴은 사람이 친 글만 남긴다 — 판정은 엔진의 정본 `isRealUserTurn` 하나다(Plan 167 리뷰 L-12(1)). 합성 턴 · 훅 문맥 ·
 * 계획 단계 프롬프트 · goal 회차 프롬프트는 엔진이 지은 글이고(데스크톱 `visibleTranscript` 는 38회차 BUG-K 로 이미 거른다),
 * 압축 앵커(첫 요청 · 마지막 지시를 작업 뷰에 다시 넣은 user 턴)는 사람이 친 글의 사본이라 그리면 같은 질문이 말풍선으로
 * 한 번 더 생긴다(Plan 167 F-07). 앵커를 접힌 카드로 되살리는 것은 데스크톱만 한다 — 이 화면은 거르기만 한다.
 *
 * 마지막 20개로 자르는 것은 화면의 결정이다. 긴 대화를 통째로 보내면 웹뷰가 수백 개를
 * 한 번에 그리느라 멈춘 것처럼 보이고, 그 위쪽은 어차피 스크롤 밖이다.
 */
export function displayMessages(session: SessionRecord): DisplayMessage[] {
  /*
   * QA1029 VSCODE-BUG-009 (실측 2/2): 복원된 대화에 도구 카드가 없고, 대기열 묶음의 내부 문구("The user submitted multiple queued
   * instructions…")가 사용자 말풍선으로 보였다. 묶음은 사람이 친 지시들로 되살리고(머리말은 엔진이 지은 글이다), 도구 호출은
   * 저장본(assistant `toolCalls` + 같은 id 의 `tool` 결과)에서 한 줄씩 되살린다. 엔진은 실패를 `{ "error": … }` 모양으로만 적는다.
   */
  const results = new Map<string, string>();
  for (const message of session.messages) {
    if (message.role === "tool" && typeof message.toolCallId === "string" && typeof message.content === "string") results.set(message.toolCallId, message.content);
  }
  const out: DisplayMessage[] = [];
  for (const message of session.messages) {
    if (message.role === "user" || message.role === "assistant") {
      // 문자열이 아닌 턴은 그리지 않는다(종전 규칙 그대로 — 141).
      const text = typeof message.content === "string" ? message.content : "";
      if (text.trim().length > 0 && (message.role !== "user" || isRealUserTurn({ role: "user", content: text }))) {
        const queued = message.role === "user" ? queuedPromptBatchItems(text) : undefined;
        if (queued) for (const item of queued) out.push({ role: "user", text: item, content: item });
        else out.push({ role: message.role, text, content: text });
      }
    }
    if (message.role === "assistant" && Array.isArray(message.toolCalls)) {
      for (const call of message.toolCalls) {
        if (!call || typeof call.id !== "string" || typeof call.name !== "string") continue;
        const raw = results.get(call.id);
        const status = raw === undefined ? "interrupted" : restoredToolFailed(raw) ? "failed" : "completed";
        out.push({ role: "tool", text: call.name, content: call.name, toolStatus: status });
      }
    }
  }
  /*
   * 마지막 20개는 사람 · 모델의 말로 센다(T4 독립 검토). 도구 줄까지 세면 도구를 30번 부른 마지막 실행 하나가 사람의 질문을 전부
   * 밀어냈다. 20번째 말부터 끝까지 — 그 사이의 도구 줄은 모두 남기고, 잘린 앞 말에 딸린 도구 줄은 남기지 않는다.
   */
  let start = out.length;
  for (let spoken = 0; start > 0 && spoken < 20;) {
    start -= 1;
    if (out[start]!.role !== "tool") spoken += 1;
  }
  return out.slice(start);
}

/** 엔진의 도구 실패 기록(`{ error, result? }`, `ConversationRuntime` 의 `toolFailurePayload`)인가. */
function restoredToolFailed(raw: string): boolean {
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return false;
    const record = parsed as Record<string, unknown>;
    return typeof record.error === "string" && Object.keys(record).every((key) => key === "error" || key === "result");
  } catch {
    return false;
  }
}

/** 요약에 적는 단계 줄의 상한 — `/plan-execute status` 처럼 긴 계획이 대화를 밀어내지 않게. */
const PLAN_TRANSCRIPT_PHASE_LINES = 20;

/**
 * 슬래시 명령이 그린 계획 카드의 결말을 대화 기록 두 줄로 (QA1029 VSCODE-R2-002).
 *
 * 실측(1.7.4 r2 2/2, 1.7.3 같은 절차에서도 같음 — 회귀 아님): 창을 다시 연 뒤 `/plan-execute` 의 프롬프트 · 계획 카드 · 결말이
 * 대화에서 사라졌다. 슬래시 갈래는 대화 파일에 아무것도 남기지 않고(`plans.json` 에만 남는다), 복원은 대화 파일만 본다. 사람이 친
 * 명령(user)과 계획 결말 요약(assistant: 상태 · 목표 · 단계와 상태 · 마지막 안내)을 남긴다. 단계 런타임의 대화(단계 프롬프트 · 도구
 * 출력)는 남기지 않는다 — 종전에도 저장되지 않았고, 저장하면 다음 차례 모델 문맥이 계획 크기만큼 커진다.
 *
 * 계획 사건(`type: "plan"`, 단계 목록이 있는 것)이 아니면 `undefined`.
 */
export function planTranscriptMessages(input: string, event: RuntimeEvent): ChatMessage[] | undefined {
  const prompt = input.trim();
  if (!prompt || event.type !== "plan" || !Array.isArray(event.phases)) return undefined;
  const lines = [`Plan ${event.status}${event.objective ? ` — ${event.objective}` : ""}`];
  // `1)` 이지 `1.` 가 아니다 — 웹뷰의 문장 줄바꿈(`insertSentenceLineBreaks`)이 "1. " 뒤에서 줄을 갈라 번호와 단계가 떨어졌다(실측).
  for (const phase of event.phases.slice(0, PLAN_TRANSCRIPT_PHASE_LINES)) {
    lines.push(`${phase.index + 1}) [${phase.status ?? "unknown"}] ${phase.title ?? phase.id ?? ""}`.trimEnd());
  }
  if (event.phases.length > PLAN_TRANSCRIPT_PHASE_LINES) lines.push(`… ${event.phases.length - PLAN_TRANSCRIPT_PHASE_LINES} more phase(s)`);
  if (event.message.trim()) lines.push("", event.message.trim());
  return [{ role: "user", content: prompt }, { role: "assistant", content: lines.join("\n") }];
}

/** 상태만 읽거나 바꾸는 하위 명령 — 계획을 돌리지 않는다. */
const PLAN_READ_ONLY_COMMANDS = new Set(["status", "list", "graph", "pause"]);

/**
 * 이 계획 명령이 앞선 일반 턴의 "이어서 하기"(Continue)를 낡게 만드는가 (2026-11-03 사용자 보고: "다시 열면 진행 중 표시").
 *
 * 실측(VS Code 2/2): 중지한 일반 턴 뒤 같은 대화에서 `/plan-execute` 를 끝까지 마쳐도, 다시 열 때마다 계획 요약 아래 그 턴의 Continue
 * 카드가 떴다. Continue 의 근거(`lastStopReason`)는 일반 턴만 쓰고 슬래시 갈래는 지우지 않았다. 계획을 돌리거나 끝낸 명령(목표 ·
 * resume · retry-phase · approve · clear)은 그 뒤의 마지막 실행이므로 옛 턴의 Continue 를 거둔다. 검토 게이트에 막혀 런이 0번이어도
 * 거둔다 — 기준은 "사용자가 계획으로 넘어갔다" 이고, 옛 턴은 직접 "continue" 를 치면 이어 간다(독립 검토 L-3, 의도). 읽기 명령(`status` 등)은
 * 아무것도 돌리지 않았으니 그대로 둔다.
 */
export function planCommandSupersedesContinue(input: string): boolean {
  // 명령 이름을 떼고 첫 낱말을 본다 — `/plan-execute status` 와 키워드 꼴 `plan-execute:status` · `plan-execute : status` 가 같다 (독립 검토 L-2).
  const sub = input.trim().replace(/^\/?[\w-]+\s*:?\s*/, "").split(/\s+/)[0]?.toLowerCase() ?? "";
  return !PLAN_READ_ONLY_COMMANDS.has(sub);
}

/**
 * {@link planTranscriptMessages} 를 대화 파일에 덧붙인다 (QA1029 VSCODE-R2-002).
 *
 * **저장본**을 다시 읽어 덧붙인다 — 실행 중의 메모리 대화에는 단계 런타임이 갈아 끼운 단계 기록과 `lastStopReason` 같은 필드가
 * 남아 있어, 그것을 저장하면 종전에 남지 않던 것까지 남는다. 다른 대화 · 계획이 아닌 결과 · 읽기/쓰기 실패면 아무것도 하지 않고
 * `false` — 기록 실패가 이미 끝난 실행의 결과를 바꾸지 않는다.
 *
 * 로그 계약: 계측 없음. 영속 쓰기는 넘겨받은 `store.save` 한 번뿐이다.
 */
export async function appendPlanTranscript(
  store: { load(): Promise<SessionRecord>; save(session: SessionRecord): Promise<void> },
  sessionId: string,
  input: string,
  event: RuntimeEvent,
): Promise<boolean> {
  const entries = planTranscriptMessages(input, event);
  if (!entries) return false;
  try {
    const persisted = await store.load();
    if (persisted?.id !== sessionId || !Array.isArray(persisted.messages)) return false;
    persisted.messages.push(...entries);
    if (planCommandSupersedesContinue(input)) persisted.lastStopReason = undefined;
    await store.save(persisted);
    return true;
  } catch {
    return false;
  }
}

/**
 * 세션을 바꾼 뒤 웹뷰에 보낼 세 통 — Plan 141 ②-D.
 *
 * **순서가 의미를 갖는다.** `clearChat` 이 먼저 와야 이전 대화가 지워지고, 그 다음에
 * `restoreMessages` 가 새 내용을 채운다. 뒤집으면 새 대화가 옛 대화 **아래에** 붙는다 —
 * 사용자는 세션을 바꿨는데 두 대화가 이어 붙은 화면을 본다.
 *
 * `sessionRestored` 를 따로 내는 이유는 웹뷰가 그것으로 선택기를 닫고 활성 표시를 옮기기
 * 때문이다. 앞의 둘만 보내면 내용은 바뀌는데 **선택기가 열린 채 남는다.**
 */
/**
 * `/undo` · `/redo` 뒤 화면에 보낼 것 (QA 2026-10-22, V-BUG-004).
 *
 * 예전에는 undo 계열 명령이면 **무조건** 대화를 다시 그렸다 — 첫 단어만 봤으므로 읽기 전용인 `/undo list` · `show` ·
 * `dry-run` 과 실패한 되돌리기도 그랬고, 그 다시 그리기가 방금 보인 결과 카드 · 도구 카드를 지우고 시각을 지금으로
 * 바꿨다(4/4). 이제 세션이 **실제로** 되감겼을 때만 보낸다: 되돌리기는 `session.messages` 를 스냅숏의 새 배열로
 * 바꾸므로(`RunUndoManager.restoreSession`) 배열이 그대로면 되감긴 것이 없다. 엔진의 되돌리기 결과 문구에 기대지 않는다.
 *
 * `undo` 는 이 명령이 낸 `undo` 이벤트(체크포인트 id)다. 있으면 웹뷰가 그 턴만 "되돌림" 으로 표시하고, 화면에 그 턴이
 * 없을 때만 `messages` 로 다시 그린다.
 */
export function undoRewindMessage(
  session: SessionRecord,
  messagesBefore: unknown,
  undo: { action: "undo" | "redo"; checkpointId: string } | undefined,
): HostToWebview | undefined {
  if (session.messages === messagesBefore || !Array.isArray(session.messages)) return undefined;
  const messages = displayMessages(session);
  return { type: "sessionRestored", sessionId: session.id, messages, title: sessionTitle(session), ...(undo ? { rewind: undo } : {}) };
}

/**
 * 대화를 여는 중에 일어난 복구를 한 줄로 (QA 2026-10-22, V-BUG-010).
 *
 * 실측: 활성 대화 파일이 반으로 잘리자 원본은 `latest.json.corrupted.<시각>` 으로 보관됐지만 VS Code 는 새 빈 대화를
 * **알림 없이** 열었다 — CLI · 데스크톱은 `lastRecovery()` 를 읽어 말하는데 확장만 읽지 않았다. 무엇이 어디에 남았고
 * 어떻게 이어 가는지를 말한다. 홈 폴더는 `~` 로 줄인다(화면에 계정명을 늘어놓지 않는다).
 */
export function describeSessionRecovery(notice: SessionRecoveryNotice, language: "ko" | "en"): string {
  // 문구는 `src/i18n` 의 ko/en 키다(독립 검토 review18-ui). 빈칸 {path} {count} {id} 를 여기서 채운다.
  const bundle = webviewI18nBundle(language);
  const fill = (key: string, values: Record<string, string | number> = {}) =>
    (bundle[key] ?? key).replace(/\{(\w+)\}/g, (whole, name: string) => (name in values ? String(values[name]) : whole));
  const where = displayPath(notice.archivedPath);
  if (notice.kind === "replaced") {
    return notice.sessionId ? fill("session.recovery.replaced", { id: notice.sessionId }) : fill("session.recovery.replacedFile", { path: where });
  }
  /*
   * 원본 보관(이름 바꾸기)이 실패했으면 `archivedPath` 는 원본이 아니라 **살린 사본**(`<id>.json`)이다. 그것을 "원본을 여기
   * 보관했다" 고 말하면 거짓이다 — 보관하지 못했다고 따로 말한다 (독립 검토 review18-ui).
   */
  const head = notice.originalArchiveFailed ? fill("session.recovery.notArchived") : fill("session.recovery.corrupted", { path: where });
  const tail = !notice.sessionId
    ? (notice.originalArchiveFailed ? "" : fill("session.recovery.nothing"))
    : notice.salvagedMessages !== undefined
      ? fill("session.recovery.salvaged", { count: notice.salvagedMessages, id: notice.sessionId })
      : fill("session.recovery.listed", { id: notice.sessionId });
  return `${head}${tail}`;
}

/**
 * 대화를 원래 자리에 저장하지 못해 다른 경로에 저장했다는 안내 (2026-11-09 QA R3-003).
 *
 * VS Code 는 이 사실을 `takeSaveRelocation()` 으로 읽어 알렸지만(1.7.7) CLI 는 exit 0 · 경고 없음, VS2022 는 화면에 아무것도 없었다 —
 * 읽기 전용 파일에 쓴 턴이 다시 열면 사라져 있었다. 세 호스트가 같은 문구를 쓰도록 한 곳에 둔다. 경로는 홈 폴더를 `~` 로 줄인다.
 */
export function describeSessionSaveRelocation(relocation: { from: string; to: string }, language: "ko" | "en"): string {
  const bundle = webviewI18nBundle(language);
  const template = bundle["session.saveRelocated"] ?? "session.saveRelocated";
  const values: Record<string, string> = { from: displayPath(relocation.from), to: displayPath(relocation.to) };
  return template.replace(/\{(\w+)\}/g, (whole, name: string) => (name in values ? values[name]! : whole));
}

function displayPath(target: string): string {
  const home = homedir();
  return home && target.startsWith(home) ? `~${target.slice(home.length)}` : target;
}

export function sessionSwitchMessages(session: SessionRecord): string[] {
  const messages = displayMessages(session);
  return [
    JSON.stringify({ type: "clearChat" }),
    JSON.stringify({ type: "restoreMessages", value: messages }),
    // `title`: 웹뷰 머리글에 보일 이 대화의 이름(붙인 이름, 없으면 자동 제목, 둘 다 없으면 "" — 재검토 L-k 로 언제나 싣는다).
    JSON.stringify({ type: "sessionRestored", sessionId: session.id, messages, title: sessionTitle(session) }),
  ];
}

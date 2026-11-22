// 로그 계약: 계측 없음 — 메시지를 provider 형식으로 옮기는 순수 함수들이다. 아무것도 기록하지 않는다.
// 사고 재전송(Plan 167 F-15)도 호출자가 넘긴 조회로 본문에 싣기만 하고 아무것도 남기지 않는다 — 조회가 없으면 종전 출력과 바이트 동일.
import type { ChatMessage, ToolUseBlock } from "./types.js";
import { rawArgumentsMatch } from "./toolCallBridge.js";

/**
 * 이 메시지가 실제로 보낼 수 있는 이미지를 가졌는가 (GUI_Plan 52 B-1).
 *
 * `images` 가 있어도 `data` 가 비어 있으면 **블록을 만들지 않는다.** 그 배열은
 * 영속화된 참조이고(경로만), 바이트는 전송 직전 `hydrateImages` 가 만든 사본에만
 * 들어있다. 이 구분이 없으면 수화되지 않은 메시지가 `data: undefined` 를 실은 빈
 * 이미지 블록으로 나가 provider 가 400 을 돌려준다.
 */
function sendableImages(message: ChatMessage): NonNullable<ChatMessage["images"]> {
  return (message.images ?? []).filter((image) => typeof image.data === "string" && image.data.length > 0);
}


/**
 * 중단·실패한 실행 뒤에 호스트가 남기는 표식의 머리 (종합 QA 2026-10-17, A4 후속).
 *
 * 데스크톱(`DesktopAgentRuntime`)은 이 상수로 표식 문구를 만든다 — 문자열을 두 곳에 복제하면 한쪽만 바뀌는 순간 표식이
 * 다른 system 처럼 맨 앞으로 끌려가 A4 가 되살아난다.
 */
export const RUN_INTERRUPTION_MARKER_PREFIX = "[시스템] 직전 실행";

/** 이 글이 중단·실패 표식인가. */
export function isRunInterruptionMarker(content: unknown): boolean {
  return typeof content === "string" && content.trimStart().startsWith(RUN_INTERRUPTION_MARKER_PREFIX);
}

/**
 * 두 user 턴 **사이**에 놓인 system 메시지의 위치 (종합 QA 2026-10-17, A4).
 *
 * 데스크톱은 중단·실패한 요청 뒤에 "직전 실행이 중단되었습니다" 표식을 system 으로 남기고, 그 다음에 사람의 새 질문이 온다.
 * 이 표식을 다른 system 처럼 맨 앞으로 끌어올리면 두 user 턴이 경계 없이 붙어 `"길게 써줘\n\n바로 다시"` 가 하나의 요청처럼
 * 모델에 갔다 — 앞 요청이 중단됐다는 사실이 그 자리에서 사라진다. 이 위치의 system 은 끌어올리지 않고 그 자리의 user 글로
 * 보낸다(합친 user 글 안에서 두 요청의 경계가 된다 — 4차 검토부터 Anthropic 도 같다). 그 밖의 system 은 종전대로 맨 앞이다.
 *
 * 위치만으로 고르지 않고 **표식만** 고른다 (A4 후속). 런타임은 적용 스킬 문맥(system)을 기록 뒤·새 질문 바로 앞에 넣으므로,
 * 기록이 표식으로 끝나면 스킬 블록도 "두 user 사이" 에 놓인다 — 위치만 보면 호스트가 쓴 지시가 user 글로 강등됐다.
 *
 * 앞이 assistant 여도 같다 (종합 QA 2026-10-17, P2-6). 데스크톱은 멈춘 실행의 부분 답을 assistant 로 남기므로 표식 앞이 그
 * 답이 된다. 그때 끌어올리면 "직전 실행이 중단됐다" 가 대화 맨 앞의 지시가 되어, 이후 모든 턴에서 엉뚱한 실행을 가리킨다.
 *
 * 앞이 tool 이어도 같다 (종합 QA 2026-10-17, 4차 검토 M-1). 가장 흔한 "bash 도중 중단" 기록이 `[…, assistant(도구 호출), tool, 표식, user]`
 * 다. 끌어올리면 위와 같은 상설 지시가 되고, Anthropic 에서는 system 파라미터가 바뀌어 프롬프트 캐시도 깨진다. tool 다음 user 는 두
 * 서버 모두 허용하는 순서다(Anthropic 은 도구 결과 user 턴에 합쳐져 결과 블록 뒤에 온다).
 *
 * 앞에 대화 턴이 하나도 없어도 같다 (종합 QA 2026-10-17, 5차 검토 M1). 압축 뒤 꼬리가 표식으로 시작하면 `[고정 system…, 요약 capsule, 표식, user]`
 * 이 되어 앞쪽 판정이 실패하고 표식이 system 프롬프트로 끌려갔다. 그래서 앞 역할은 보지 않는다 — 표식은 뒤가 user 면 언제나 그 자리의 user 글이다.
 */
function systemIndexesBetweenUserTurns(messages: ChatMessage[]): Set<number> {
  const between = new Set<number>();
  for (let i = 0; i < messages.length; i++) {
    if (messages[i]!.role !== "system" || !isRunInterruptionMarker(messages[i]!.content)) continue;
    let after = i + 1;
    while (after < messages.length && messages[after]!.role === "system") after++;
    if (messages[after]?.role === "user") between.add(i);
  }
  return between;
}

/** 두 user 턴 사이의 중단·실패 표식은 그 자리의 user 글로, 그 밖의 system 은 걸러 낸다 — 빈 글은 버린다. */
function inlineSystemBetweenUserTurns(messages: ChatMessage[]): ChatMessage[] {
  const between = systemIndexesBetweenUserTurns(messages);
  return messages.flatMap((message, index): ChatMessage[] => {
    if (message.role !== "system") return [message];
    if (!between.has(index) || !message.content.trim()) return [];
    return [{ role: "user", content: message.content.trim() }];
  });
}

/** `toOpenAiMessages` 의 선택 — 없으면 종전 출력 그대로다. */
export interface OpenAiMessageOptions {
  /**
   * 도구 호출 id 로 그 턴의 사고를 찾는다 (Plan 167 F-15). 찾으면 그 assistant 도구 호출 턴에 `reasoning_content` 로
   * 싣는다. 도구 호출이 없는 assistant 턴에는 싣지 않는다. provider 가 `strict-reasoning-echo` 일 때만 넘긴다.
   */
  reasoningFor?: (toolCallId: string) => string | undefined;
}

/** 이 도구 호출 턴에 실을 사고 — 턴의 도구 호출 중 처음 찾은 것. 빈 글은 싣지 않는다. */
function echoedReasoning(message: ChatMessage, options: OpenAiMessageOptions | undefined): string | undefined {
  if (!options?.reasoningFor) return undefined;
  for (const toolCall of message.toolCalls ?? []) {
    const reasoning = options.reasoningFor(toolCall.id);
    if (typeof reasoning === "string" && reasoning.length > 0) return reasoning;
  }
  return undefined;
}

export function toOpenAiMessages(messages: ChatMessage[], options?: OpenAiMessageOptions): unknown[] {
  // Some OpenAI-compatible servers use Jinja chat templates that require EVERY system message to be at
  // the very beginning — they `raise_exception("System message must be at the beginning")` (HTTP 400)
  // when a system message appears after a user/assistant/tool message. Our runtime can place a system
  // message mid-array (context injection, compaction summary), so hoist all system messages to the front
  // and merge them into a single leading system block before mapping. This also matches the OpenAI spec's
  // expectation that the system prompt leads the conversation.
  // 예외: 두 user 턴 사이의 system(중단 표식)은 끌어올리지 않고 합친 user 글의 경계로 남긴다 (종합 QA 2026-10-17, A4).
  // 표식은 뒤에 user 가 없어도 끌어올리지 않는다 — 그 자리에 둘 수 없으면 버린다(상설 지시 · 캐시 깨짐보다 낫다, 5차 검토 M1).
  const systemText = messages
    .filter((message) => message.role === "system" && !isRunInterruptionMarker(message.content) && message.content.trim())
    .map((message) => message.content.trim())
    .join("\n\n");
  const rest = inlineSystemBetweenUserTurns(messages);
  const ordered: ChatMessage[] = systemText ? [{ role: "system", content: systemText }, ...rest] : rest;
  return mergeConsecutiveTurns(ordered.map((message) => {
    if (message.role === "tool") return { role: "tool", tool_call_id: message.toolCallId, content: message.content };
    if (message.role === "assistant" && message.toolCalls?.length) {
      // F-15: 사고가 없으면 키 자체를 두지 않는다 — 능력이 없는 요청은 바이트 동일.
      const reasoning = echoedReasoning(message, options);
      return {
        role: "assistant",
        content: message.content || null,
        ...(reasoning !== undefined ? { reasoning_content: reasoning } : {}),
        tool_calls: message.toolCalls.map((toolCall) => ({
          id: toolCall.id,
          type: "function",
          function: { name: toolCall.name, arguments: openAiToolArguments(toolCall) },
        })),
      };
    }
    const images = sendableImages(message);
    if (images.length > 0) {
      /*
       * 이미지를 텍스트 **앞**에 둔다. 두 provider 문서가 같은 순서를 권하고,
       * 사람이 그림을 보여 주고 묻는 순서와도 같다.
       */
      return {
        role: message.role,
        content: [
          ...images.map((image) => ({ type: "image_url", image_url: { url: `data:${image.mime};base64,${image.data}` } })),
          ...(message.content ? [{ type: "text", text: message.content }] : []),
        ],
      };
    }
    return { role: message.role, content: message.content };
  }), (turn) => Array.isArray(turn.tool_calls) && turn.tool_calls.length > 0);
}

/**
 * 재전송할 도구 인자 문자열 (Plan 167 F-08, RC-08).
 *
 * 모델이 낸 원문(`rawArguments`)이 있고 지금 `input` 과 같은 뜻이면 **원문 바이트 그대로** 보낸다 — `JSON.stringify` 로 다시
 * 만들면 공백·키 순서·이스케이프가 바뀌어 서버 프리픽스 캐시가 그 지점부터 어긋난다. 원문이 없거나, 유효한 JSON 이 아니거나,
 * 호스트가 인자를 고쳐 뜻이 달라졌으면 지금처럼 재직렬화한다. `rawArguments` 칸 자체는 본문에 싣지 않는다.
 */
function openAiToolArguments(toolCall: ToolUseBlock): string {
  const input = toolCall.input ?? {};
  if (typeof toolCall.rawArguments === "string" && rawArgumentsMatch(toolCall.rawArguments, input)) return toolCall.rawArguments;
  return JSON.stringify(input);
}

type OpenAiContent = string | Array<Record<string, unknown>> | null;
type MappedTurn = { role?: string; content?: OpenAiContent; tool_calls?: unknown };

/**
 * 연달아 온 user 턴을 하나로 합친다 (데스크톱 GUI_Plan 53 남은 위험 R6, 2026-10-17).
 *
 * user/assistant 가 번갈아 와야 하는 채팅 템플릿은 `[user, user]` 를 400 으로 거절한다 — 위의 "시스템 메시지는 맨 앞" 과 같은 부류다.
 * 런타임은 훅 문맥을 마지막 질문 바로 앞에 user 로 끼우고, 옮겨 온 기억도 user 턴이라 실제로 이 모양이 서버로 갔다(실측).
 * 글은 빈 줄로 잇고, 이미지 블록이 있으면 둘 다 블록 배열로 바꿔 순서대로 잇는다. 전송 형식만 바꾼다 — 저장된 대화는 그대로다.
 * 두 user 사이에 있던 system(중단 표식)은 이 앞에서 user 글이 되어 들어오므로, 합친 글 안에서 두 요청의 경계로 남는다 (A4).
 *
 * 연달아 온 assistant 도 같은 규칙으로 합친다 (종합 QA 2026-10-17, 4차 검토 M-2). 런타임은 실행 도중 받은 글을 assistant 로 기록에 넣고
 * 다시 보낸다(유휴 회복 · 오류 갈래 · 강제-도구 재시도) — 그 뒤의 답이 또 assistant 로 오면 `assistant, assistant` 가 서버로 갔다.
 * **앞 턴이 도구 호출을 가졌으면 합치지 않는다** — 호출과 그 결과 사이에 글을 끼우는 셈이라 짝이 깨진다. 뒤 턴의 도구 호출은 합친 턴이
 * 이어 갖는다(글 → 호출 순서 그대로). Anthropic 도 같은 함수를 쓴다 (`toAnthropicMessages`).
 */
function mergeConsecutiveTurns(mapped: unknown[], hasToolCall: (turn: MappedTurn) => boolean): unknown[] {
  const out: unknown[] = [];
  for (const entry of mapped) {
    const current = entry as MappedTurn;
    const previous = out.at(-1) as MappedTurn | undefined;
    const sameRole = previous !== undefined && previous.role === current.role && (current.role === "user" || current.role === "assistant");
    if (!sameRole || (current.role === "assistant" && hasToolCall(previous))) {
      out.push(entry);
      continue;
    }
    out[out.length - 1] = { ...current, content: mergeContent(previous.content ?? null, current.content ?? null) };
  }
  return out;
}

/** 두 턴의 내용을 잇는다 — 둘 다 글이면 빈 줄로, 하나라도 블록이면 블록 배열로. 둘 다 비고 뒤가 `null` 이면 `null` 그대로다. */
function mergeContent(before: OpenAiContent, after: OpenAiContent): OpenAiContent {
  if (Array.isArray(before) || Array.isArray(after)) return [...asBlocks(before), ...asBlocks(after)];
  const text = [before ?? "", after ?? ""].filter((part) => part.length > 0).join("\n\n");
  return text.length === 0 && after === null ? null : text;
}

function asBlocks(content: OpenAiContent): Array<Record<string, unknown>> {
  if (Array.isArray(content)) return content;
  return content ? [{ type: "text", text: content }] : [];
}

export function toAnthropicMessages(messages: ChatMessage[]): unknown[] {
  // 두 user 턴 사이의 system(중단 표식)은 system 파라미터가 아니라 그 자리의 user 글로 간다 (종합 QA 2026-10-17, A4).
  // 연달아 온 같은 역할 턴은 OpenAI 와 같은 규칙으로 합친다 (4차 검토 LOW · M-2) — 도구 결과(user) 뒤의 표식 · 질문은 그 턴의 결과 블록 뒤에 붙는다.
  return mergeConsecutiveTurns(inlineSystemBetweenUserTurns(messages)
    .map((message) => {
      if (message.role === "tool") {
        return { role: "user", content: [{ type: "tool_result", tool_use_id: message.toolCallId, content: message.content }] };
      }
      if (message.role === "assistant" && message.toolCalls?.length) {
        return {
          role: "assistant",
          content: [
            ...(message.content ? [{ type: "text", text: message.content }] : []),
            ...message.toolCalls.map((toolCall) => ({ type: "tool_use", id: toolCall.id, name: toolCall.name, input: toolCall.input ?? {} })),
          ],
        };
      }
      const images = sendableImages(message);
      if (images.length > 0) {
        return {
          role: message.role,
          content: [
            ...images.map((image) => ({
              type: "image",
              source: { type: "base64", media_type: image.mime, data: image.data },
            })),
            ...(message.content ? [{ type: "text", text: message.content }] : []),
          ],
        };
      }
      return { role: message.role, content: message.content };
    }), (turn) => Array.isArray(turn.content) && turn.content.some((block) => block.type === "tool_use"));
}

export type AnthropicCacheTtl = "5m" | "1h" | "2h" | "3h" | "4h" | "5h" | "6h";

export function toAnthropicSystem(
  messages: ChatMessage[],
  promptCache: boolean,
  cacheTtl?: AnthropicCacheTtl,
): string | Array<{ type: "text"; text: string; cache_control?: { type: "ephemeral"; ttl?: AnthropicCacheTtl } }> | undefined {
  // 두 user 턴 사이의 system 은 `toAnthropicMessages` 가 그 자리에 싣는다 — 여기 또 넣으면 두 번 간다 (종합 QA 2026-10-17, A4).
  // 그 밖의 자리의 표식도 system 에 넣지 않는다 — 캐시되는 system 이 실행마다 바뀐다 (5차 검토 M1).
  const systemMessages = messages.filter((message) => message.role === "system" && !isRunInterruptionMarker(message.content) && message.content.trim());
  if (systemMessages.length === 0) return undefined;
  if (!promptCache) return systemMessages.map((message) => message.content.trim()).join("\n\n");
  // Anthropic's extended cache (>5m) is gated by the prompt-caching-2025-04-20 beta header.
  // The default "5m" remains a plain ephemeral cache block; longer TTLs are passed explicitly.
  const useExtendedTtl = cacheTtl && cacheTtl !== "5m";
  return systemMessages.map((message, index) => ({
    type: "text",
    text: message.content.trim(),
    ...(index === systemMessages.length - 1
      ? { cache_control: useExtendedTtl ? { type: "ephemeral" as const, ttl: cacheTtl } : { type: "ephemeral" as const } }
      : {}),
  }));
}

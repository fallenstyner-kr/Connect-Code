/** 로그 계약: 타입 선언만 있으며 계측·영속 쓰기·런타임 부작용은 없다. */
import type { ToolSpec } from "../engine/tools/specs.js";
import type { ThinkLevel } from "../config/schema.js";

/**
 * Plan 71 (I-1): how the provider should constrain tool calling for a request.
 * - "auto" (default): the model decides whether to call a tool.
 * - "required": the model MUST call some tool this turn (forces action from models that only narrate).
 * - { name }: the model MUST call exactly that tool (used to force plan_decompose / write_file).
 * OpenAI-compatible and Anthropic providers map this to their respective `tool_choice` shapes; servers
 * that ignore the field simply fall back to "auto" behavior.
 */
export type ProviderToolChoice = "auto" | "required" | { name: string };

export interface ChatMessage {
  role: "system" | "user" | "assistant" | "tool";
  content: string;
  toolCallId?: string;
  toolCalls?: ToolUseBlock[];
  /**
   * 이 메시지에 달린 이미지 — **참조만** 담는다 (GUI_Plan 52 B-1).
   *
   * `content` 를 `string | Block[]` 로 넓히지 않고 선택 필드를 더한 이유는, 그 문자열을
   * 문자열로 다루는 소비처가 수십 곳이기 때문이다(압축·마스킹·토큰 추정·세션
   * 직렬화·CLI 렌더러). 선택 필드이므로 그 코드는 전부 그대로 옳다.
   */
  images?: ImageAttachment[];
  /**
   * 끝나기 전에 멈춘 실행의 부분 답이다 (종합 QA 2026-10-17, P2-6). assistant 에만 붙고, 호스트가
   * `keepInterruptedReply` 를 넘겼을 때만 생긴다. 화면이 "중단됨" 으로 그리기 위한 표시일 뿐이라 어댑터
   * (`MessageAdapter`)는 이 칸을 서버로 보내지 않는다 — 모델은 뒤따르는 중단 표식(system)으로 같은 사실을 안다.
   */
  interrupted?: boolean;
  /**
   * 컨텍스트 저장소 원장의 메시지 id (Plan 168 §8.2) — 저장소가 켜졌을 때 원장 sync 가 제자리에서 채운다. 세션 JSON 에 남아
   * 작업 뷰의 메시지가 어느 원장 메시지인지 가리킨다. `MessageAdapter` 는 이 칸을 서버로 보내지 않는다(V-21).
   */
  id?: string;
  /** 원장의 `original_sha256`(redaction 전 정규화 해시, Plan 168 §8.1) — 원장 비교는 이것으로만 한다. 저장소가 켜졌을 때만 달린다. */
  hash?: string;
  /**
   * 압축 앵커가 가리키는 원래 메시지 id (Plan 168 §8.2) — 원래 메시지에 id 가 없으면 `"unknown"`. 압축 앵커에만 붙고, 기본 꺼짐
   * (저장소 꺼짐)에서도 달리는 유일한 필드다(Plan 166 D-14 예외). 서버로 보내지 않는다.
   */
  anchorOf?: string;
  /**
   * 런타임이 의도적으로 줄이거나 바꾼 사본 (Plan 168 §8.2) — 압축의 tool 결과 절단(`compaction-truncation`)과 압축 앵커(`anchor`).
   * 원장은 같은 id 의 원문을 그대로 두고 이 사본의 다른 해시를 무시한다. 원장 id 가 있는 메시지(저장소 켜짐)에서만 달린다.
   */
  derivedFrom?: "compaction-truncation" | "anchor";
  /**
   * 압축 블록 렌더(system, capsule 표식으로 시작)가 담은 블록 ID — Plan 172 §11.2. 블록 ID 의 권위는 이 구조화 필드다(글 속 `blk_…` 는 믿지
   * 않는다). 블록 모드(`contextWindow.compaction.blocks=auto`)의 렌더 메시지에만 달린다. `MessageAdapter` 는 이 칸을 서버로 보내지 않는다.
   */
  blockIds?: string[];
}

/**
 * 보낼 이미지 하나에 대한 참조.
 *
 * `data` 를 선택으로 둔 것이 핵심이다 — 세션 파일과 되돌리기 블롭에 base64 가
 * 들어가면 실행마다 수백 KB 가 곱해진다. 그래서 보내는 순간에만 채우고, 영속화되는
 * 배열에는 채우지 않는다. 그 보장은 타입이 아니라 **구조**가 한다 — `hydrateImages`
 * 가 새 배열을 만들고 원본을 건드리지 않는다.
 */
export interface ImageAttachment {
  /** 작업공간 상대 경로 — A 단계가 준비해 둔 그 파일. */
  path: string;
  mime: string;
  bytes: number;
  width?: number;
  height?: number;
  /** 전송 직전에만 채워지고 영속화 전에 비워진다. base64. */
  data?: string;
}

export interface ToolUseBlock {
  id: string;
  name: string;
  input: unknown;
  /**
   * 모델이 낸 인자 **원문 문자열** (Plan 167 F-08, RC-08).
   *
   * OpenAI 호환 재전송(`MessageAdapter`)은 `JSON.stringify(input)` 대신 이 바이트를 그대로 보낸다 — 다시 만들면
   * 공백·키 순서·이스케이프가 달라져 서버 프리픽스 캐시가 그 지점부터 어긋난다. repair 없이 파싱됐고 그 결과가
   * `input` 과 같고 32KB 이하일 때만 있다(`attachRawArguments`). 보낼 때도 `input` 과 같은 뜻인지 다시 보고, 다르면
   * (호스트가 인자를 고침) 재직렬화한다. 세션 JSON 에 선택 필드로 남을 뿐 provider 본문에 따로 실리지 않고, 토큰
   * 추정에도 세지 않는다(보내는 것은 둘 중 하나다). Anthropic 은 객체 `input` 을 보내므로 기록용이다.
   */
  rawArguments?: string;
}

/**
 * Plan 122 RC-08 (§5.5): why a provider tool call could not be turned into a usable `tool-call`.
 * Emitted as a structured `tool-call-error` event instead of degrading the failure to narration text.
 */
export type ToolCallErrorReason =
  | "missing-name"
  | "invalid-json"
  | "schema-invalid"
  | "unknown-tool"
  | "duplicate-id"
  | "incomplete-call";

export type ProviderStreamEvent =
  | { type: "text-delta"; text: string }
  /**
   * 모델의 **사고**가 답과 별도 필드로 올 때 (105회차).
   *
   * 실측(1.6.14, llama.cpp + Qwen_3.8): 서버는 1.56초에 응답을 시작해 1.4MB 를 흘렸는데
   * 전부 `delta.reasoning_content` 였고 `delta.content` 는 끝까지 null 이었다. 앱은 그
   * 필드를 읽지 않았으므로 **한 토큰도 세지 못했고**, 화면은 그 300초 내내 "백엔드
   * 무응답" 이라고 말한 뒤 같은 프롬프트를 두 번 더 보냈다.
   *
   * `activity` 로 뭉뚱그리지 않는 이유: 사고는 **사용자에게 보여 줄 내용**이지 단순
   * 하트비트가 아니다. `activity` 는 내용이 없다는 전제로 throttle 되고 요약만 낸다.
   * 다만 완료 판정에 대해서는 `activity` 와 같게 다룬다 — 사고만 하고 끝난 스트림은
   * 여전히 "쓸 수 있는 답이 없음" 이다(`attemptHadOutput` 을 세우지 않는다).
   */
  | { type: "reasoning-delta"; text: string }
  | { type: "tool-call"; toolCall: ToolUseBlock }
  /** Plan 122 RC-08: a malformed/unusable tool call. The runtime accounts this as a structured
   * tool-error (fingerprint/retry disposition), not as narration text. `detail` carries a redacted
   * reason only — never the raw arguments payload. */
  | { type: "tool-call-error"; reason: ToolCallErrorReason; toolName: string; detail: string; toolCallId?: string }
  | {
    type: "usage"; inputTokens?: number; outputTokens?: number; cacheReadTokens?: number; cacheWriteTokens?: number;
    /**
     * Plan 173 §4.1 · §4.5 — 관측 전용(런타임 사건 · 세션에 실리지 않는다). `cachedInputTokens` 는 `inputTokens` **안에 이미 포함된** 캐시 적중
     * 토큰(OpenAI 호환 `prompt_tokens_details.cached_tokens`) — Anthropic 의 `cacheReadTokens`(입력에서 뺀 값)와 달리 더하지 않는다.
     * `serverTimings` 는 llama.cpp 계열 서버가 주는 `timings`(`prompt_ms` · `prompt_n` · `cache_n`). 서버가 주지 않으면 없다.
     */
    cachedInputTokens?: number;
    serverTimings?: { promptMs?: number; promptTokens?: number; cachedTokens?: number };
  }
  | { type: "message-stop"; reason?: string }
  /** Liveness heartbeat (throttled) while the backend streams output that produces no user-visible
   * event yet — tool-call argument JSON, buffered text-tool-call content, extended thinking. Without
   * this, the runtime's stall watch sees a long "silent" gap during legitimate generation and
   * force-aborts the stream mid-tool-call. Consumers that don't know this type can ignore it. */
  | { type: "activity"; detail?: string }
  /** A fact about this request the user should see **once** — not liveness (73회차 R73-A).
   * `activity` cannot carry this: the runtime treats it as a stall heartbeat, throttles it by
   * `stallWarnMs` and wraps it as "backend streaming … for Ns", so a notice sent that way is
   * either swallowed or reworded into something untrue. Consumers that don't know this type can
   * ignore it. */
  | { type: "notice"; detail: string };

export interface ReasoningEchoRecord { scope: string; toolCallId: string; text: string }

export interface ProviderStreamRequest {
  messages: ChatMessage[];
  model?: string;
  maxTokens?: number;
  tools?: ToolSpec[];
  abortSignal?: AbortSignal;
  /** Sampling temperature (0-2). Passed to providers that support it. */
  temperature?: number;
  /** Nucleus sampling top_p (0-1). Passed to providers that support it. */
  topP?: number;
  /** Anthropic-only top_k. Ignored by OpenAI-compatible providers. */
  topK?: number;
  /** Anthropic extended-thinking budget in tokens. Ignored by OpenAI-compatible providers. */
  thinkingBudget?: number;
  /**
   * 사고 단계 (105회차). `thinkingBudget` 은 Anthropic 의 토큰 예산이라 다른 엔진에는
   * 옮길 수 없었다 — 그래서 openai-compat 은 사고를 켤 방법이 아예 없었다.
   * 단계는 엔진 중립이고, 각 provider 가 자기 방언으로 번역한다.
   */
  thinkingLevel?: ThinkLevel;
  /** Plan 71 (I-1): constrain tool calling for this request. Omitted/undefined ⇒ provider default (auto). */
  toolChoice?: ProviderToolChoice;
  /**
   * 이번 run 의 도구 호출 턴마다 모델이 낸 사고 — 도구 호출 id → 사고 글 (Plan 167 F-15).
   *
   * **run 메모리에만 있다.** `ChatMessage` 에 칸을 두지 않은 이유: 메시지는 세션 파일 · 압축 입력 · 토큰 추정 · 요약
   * 요청으로 그대로 흘러가므로, 칸이 생기면 그 모든 길에서 빼야 한다. 이 지도는 provider 요청에만 실리고 그 밖 어디에도
   * 가지 않는다. OpenAI 호환 provider 는 이 (origin, 모델)이 `strict-reasoning-echo` 로 기록됐거나 서버가 400 으로
   * `reasoning_content` 를 요구했을 때만 이것을 assistant 도구 호출 턴의 `reasoning_content` 로 싣는다 — 그 밖에는
   * 본문이 이것이 없을 때와 바이트 동일하다. 다른 provider 는 무시한다.
   */
  assistantReasoning?: ReadonlyMap<string, string>;
  /** Validated session echo cache, separate from messages/ledger/compaction and filtered by the provider's exact endpoint/model/auth scope. */
  persistedReasoning?: readonly ReasoningEchoRecord[];
}

export interface ILLMProvider {
  /** Opaque scope only when this provider/model has proved strict reasoning echo is required. */
  reasoningEchoScope?(model?: string): string | undefined;
  /** Stable exact auth/model/endpoint identity for local budgeting, even before strict capability is learned. */
  reasoningEchoIdentity?(model?: string): string | undefined;
  id: string;
  defaultModel: string;
  listModels(): Promise<string[]>;
  stream(request: ProviderStreamRequest): AsyncIterable<ProviderStreamEvent>;
}

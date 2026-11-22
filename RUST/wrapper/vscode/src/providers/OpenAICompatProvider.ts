/*
 * 로그 계약: 계측 없음 — provider 는 로거를 받지 않는다. 사용자에게 알릴 사실은 `notice` 이벤트로
 * (런타임이 `status`, updateKey `provider-notice` 로 바꿔 낸다), 실패는 예외 메시지로만 낸다.
 * 그 문구에 요청·응답 원문, 도구 인자, 키를 싣지 않는다 — 연속 JSON 파싱 실패는 이벤트 순번·바이트
 * 수·코드만 붙이고(Plan 167 F-10, `sseParseFailureDetail`), tool_calls 조각의 id·이름 충돌은 값 없는
 * 고정 문장으로 스트림당 한 번 알린다(F-11). 인자 원문 보존(F-08)·선두 `<think>` 분리(F-09)는 기록하지 않는다 —
 * 분리한 사고는 `reasoning-delta` 이벤트로만 나간다.
 * `stream_options` 강등(F-06)은 값 없는 고정 문장의 `activity` 한 번으로만 알리고, 거절 사실은 영속 계측 캐시
 * (`ServerCapabilityProbe` 의 store — 설정·인증 지문만)에 남긴다. 단일 JSON 본문(§4.1)의 해석 실패는 바이트 수만 싣고,
 * 글이 아닌 content part 를 버린 사실은 개수만 `notice` 로 낸다. 단일 JSON 본문의 도구 인자가 객체도 문자열도 아니면 값 없는 고정
 * 문장의 `tool-call-error` 로 낸다(리뷰 M-3).
 * 사고 재전송(F-15)도 값 없는 고정 문장의 `activity` 한 번으로만 알리고, 배운 사실(`strict-reasoning-echo`)은 같은 영속 캐시에
 * 시각 하나로 남긴다. 400 본문과 사고 원문은 로그에 쓰지 않는다. strict tool-turn의 가려진 사고는 별도 session cache에 제한 보존할 수 있다.
 * 강등 · 사고 재전송의 알림(`activity`/`notice`)은 **재전송 응답의 첫 사건과 함께** 내보낸다 — 재전송 전에 내면 런타임이 그것을
 * 첫 사건으로 세어 재전송의 긴 prefill 을 첫 토큰 창이 아니라 대기 창으로 판정한다(리뷰 L-2). 재전송도 실패하면 오류 전에 낸다.
 * 배운 사실의 영속 쓰기는 기다리지 않고 시작해, 스트림 끝에서 최대 `MEMORY_WRITE_SETTLE_MS` 만 기다린다 — 실패는 무해하다(L-11).
 * 학습은 그 재전송이 **성공했을 때만** 한다(F-06 은 리뷰 M-5 로 F-15 와 같아졌다).
 */
import type { ILLMProvider, ProviderStreamEvent, ProviderStreamRequest, ProviderToolChoice } from "./types.js";
import { createHash } from "node:crypto";
import { openAiCompatUrl } from "./url.js";
import { toOpenAiTools } from "./toolMapping.js";
import { toOpenAiMessages } from "./MessageAdapter.js";
import { providerErrorMessage, providerFetch, providerFetchStreaming, readBodyJson } from "./ProviderFetch.js";
import { isForcedToolChoiceThinkingIncompatibility } from "../engine/runtime/FailureKind.js";
import { resolveThinkingDialect } from "./providerCapabilities.js";
import type { ThinkingDialect } from "../config/schema.js";
import { attachRawArguments, cutAtTextToolCallMarkup, extractTextToolCalls, normalizeProviderToolCall } from "./toolCallBridge.js";
import { normalizeToolName } from "../engine/tools/ToolName.js";
import { InlineThinkSplitter, type InlineThinkParts } from "./InlineThinkSplitter.js";
import { defaultModelListCache, type ModelListCache } from "./ModelListCache.js";
import { SseParser, sseParseFailureDetail } from "./sseParser.js";
import { servedModelMismatch } from "./servedModel.js";

const MAX_PARSE_FAILURES = 5;
/** QA1029 T2 2차: 사건 없는 본문이 주석뿐인지 가를 때 보는 앞부분 길이. */
const RAW_BODY_HEAD_CHARS = 4096;
const TEXT_TOOL_CALL_MARKER = "<tool_call";
const TEXT_TOOL_CALL_TAIL_CHARS = TEXT_TOOL_CALL_MARKER.length - 1;
/** Hard cap on output that streams without producing a user-visible event (tool-call argument JSON,
 * buffered text-tool-call content). 2M chars ≈ 500k tokens of pure tool args — far beyond any
 * legitimate call — so hitting it means the model is looping; abort instead of filling the context. */
const MAX_HIDDEN_STREAM_CHARS = 2_000_000;
/** Throttle for `activity` liveness events so a fast token stream doesn't flood the runtime. */
const ACTIVITY_THROTTLE_MS = 1000;
/** Plan 167 F-11: 한 스트림에 한 번만 낸다. 어긋난 id·이름 값은 싣지 않는다. */
const TOOL_CALL_FRAGMENT_CONFLICT_NOTICE = "Tool call fragment changed its id or name mid-stream; keeping the first value.";
/** Plan 167 F-06: 한 요청의 호환 강등 재전송(stream_options · 사고 재전송(F-15) · tool_choice · thinking) 합계 상한. */
const MAX_REQUEST_RETRANSMITS = 3;
/** Plan 167 §4.1: `stream:true` 요청에 단일 JSON 본문으로 답하는 서버의 본문 상한 — SSE 한 이벤트 상한과 같다. */
const MAX_JSON_BODY_BYTES = 16 * 1024 * 1024;
/**
 * Plan 167 F-06 · 리뷰 M-5: `stream_options` 를 **거절한다는** 400/422 인가. 필드 이름만으로는 고르지 않는다 — 요청 본문을
 * 되풀이해 보여 주는 다른 원인의 오류에도 그 이름(과 `include_usage`)이 들어 있다. 그래서 거절 낱말이 함께 있어야 하고
 * (`include_usage` 는 낱말로 치지 않는다 — 되풀이된 본문에 늘 있다), 그래도 틀릴 수 있으므로 학습은 재전송 성공 뒤에만 한다.
 */
const STREAM_OPTIONS_FIELD = /stream_options/i;
const FIELD_REJECTION_WORDS = /recogni[sz]ed|unknown|support|not allowed|not permitted|forbidden|extra|unexpected|invalid|reject/i;
/** 리뷰 L-11: 배운 사실의 영속 쓰기를 스트림 끝에서 기다리는 상한(ms). 넘으면 쓰기는 뒤에서 끝난다(잠금 경합 — 실패 무해). */
const MEMORY_WRITE_SETTLE_MS = 1_000;
/** 리뷰 M-3: 단일 JSON 본문의 도구 인자가 객체도 문자열도 아닐 때의 고정 문구 — 값을 싣지 않는다. */
const NON_OBJECT_ARGUMENTS_DETAIL = "tool arguments were neither a JSON object nor a JSON string";

export interface OpenAICompatProviderOptions {
  id: string;
  baseUrl: string;
  apiKey?: string;
  defaultModel?: string;
  timeoutMs: number;
  /** Abort a silent stream after this long (ms). Defaults to timeoutMs when omitted/0. */
  idleTimeoutMs?: number;
  modelListCache?: ModelListCache;
  /** 이 endpoint 가 사고를 켜는 방언 (105회차). 프로필이 정하고 provider 는 따르기만 한다. */
  thinking?: ThinkingDialect;
  /**
   * content 선두의 `<think>…</think>` 를 사고로 분리한다 (Plan 167 F-09). 설정 `generation.splitInlineThink`
   * (`auto` → true, `off` → false)를 `ProviderFactory` 가 넘긴다. 없으면 켬(설정 기본 `auto` 와 같다).
   */
  splitInlineThink?: boolean;
  /**
   * `stream_options` 거절 기억 (Plan 167 F-06). `ProviderFactory` 가 작업공간의 영속 계측 캐시
   * (`.connect-code/server-capabilities.json`)로 만든다 — 새 프로세스(다음 CLI 턴 · VS2022 프롬프트)도 다시 묻지 않게.
   * 없으면 이 인스턴스 안에서만 기억한다.
   */
  streamOptionsMemory?: { rejected(): boolean; recordRejected(): Promise<void> };
  /**
   * `strict-reasoning-echo` 기억 (Plan 167 F-15) — 모델 이름을 받는다: 같은 서버라도 모델마다 따로 배운다((origin, 모델)).
   * `ProviderFactory` 가 같은 영속 계측 캐시로 만든다. 없으면 이 인스턴스 안에서만 기억한다.
   */
  reasoningEchoMemory?: { required(model: string): boolean; recordRequired(model: string): Promise<void> };
}

export class OpenAICompatProvider implements ILLMProvider {
  readonly id: string;
  readonly defaultModel: string;
  /** 이 인스턴스가 본 `stream_options` 거절 (F-06). 영속 기억이 없거나 쓰기에 실패해도 같은 run 에서 다시 묻지 않는다. */
  private streamOptionsRejectedHere = false;
  /** 이 인스턴스가 배운 `strict-reasoning-echo` 모델들 (F-15). 영속 기억이 없거나 쓰기에 실패해도 같은 run 에서 다시 400 을 받지 않는다. */
  private readonly reasoningEchoRequiredHere = new Set<string>();

  constructor(private readonly options: OpenAICompatProviderOptions) {
    this.id = options.id;
    this.defaultModel = options.defaultModel ?? "";
  }

  private echoScopeKey(model: string): string {
    return createHash("sha256").update(`strict-echo-v1\0${this.options.baseUrl.replace(/\/+$/, "")}\0${model}\0${this.options.apiKey ?? ""}`).digest("hex");
  }

  reasoningEchoScope(model = this.defaultModel): string | undefined {
    return this.reasoningEchoRequiredHere.has(model) || this.options.reasoningEchoMemory?.required(model) ? this.echoScopeKey(model) : undefined;
  }

  reasoningEchoIdentity(model = this.defaultModel): string { return this.echoScopeKey(model); }

  async listModels(): Promise<string[]> {
    const cache = this.options.modelListCache ?? defaultModelListCache;
    return cache.getOrLoad(`openai-compat:${this.options.baseUrl}:${this.options.apiKey ? "auth" : "anon"}`, () => this.fetchModels());
  }

  private async fetchModels(): Promise<string[]> {
    const response = await providerFetch(openAiCompatUrl(this.options.baseUrl, "models"), { headers: this.headers() }, { timeoutMs: this.options.timeoutMs });
    if (!response.ok) throw new Error(await providerErrorMessage("OpenAI-compatible model list", response, this.options.timeoutMs));
    const body = await readBodyJson<{ data?: Array<{ id?: string }> }>(response, this.options.timeoutMs);
    return (body.data ?? []).map((model) => model.id).filter((id): id is string => typeof id === "string");
  }

  /**
   * 리뷰 L-2: 강등 · 사고 재전송 직전의 알림은 `streamOnce` 가 `deferred` 에 모아 두고, 여기서 재전송 응답의 첫 사건 바로 앞에
   * 내보낸다 — 런타임(`ConversationRuntime`)은 어떤 provider 사건이든 첫 사건으로 세어 첫 토큰 창(기본 300s)을 대기 창(120s)으로
   * 바꾸므로, 재전송 전에 내면 재전송의 긴 prefill 이 대기 창으로 판정된다. 재전송도 실패하면 오류를 던지기 전에 낸다(잃지 않는다).
   */
  async *stream(request: ProviderStreamRequest): AsyncIterable<ProviderStreamEvent> {
    const deferred: ProviderStreamEvent[] = [];
    try {
      for await (const event of this.streamOnce(request, deferred)) {
        if (deferred.length > 0) yield* deferred.splice(0);
        yield event;
      }
    } catch (error) {
      if (deferred.length > 0) yield* deferred.splice(0);
      throw error;
    }
    if (deferred.length > 0) yield* deferred.splice(0);
  }

  private async *streamOnce(request: ProviderStreamRequest, deferred: ProviderStreamEvent[]): AsyncIterable<ProviderStreamEvent> {
    const model = request.model || this.options.defaultModel || undefined;
    if (!model) {
      throw new Error("OpenAI-compatible request requires a model. Select one with /v1/models or set the profile's model before starting a run.");
    }
    // Plan 71 (I-1): tool_choice is only meaningful when tools are present; forces action from narration-only models.
    const sendsToolChoice = Boolean(request.toolChoice && request.tools && request.tools.length > 0);
    /*
     * 사고 제어 (105회차).
     *
     * 이 provider 는 사고를 켜고 끌 방법이 **아예 없었다** — `thinkingBudget` 은 Anthropic
     * 전용 토큰 예산이라 여기로 옮길 수 없었기 때문이다. 그 결과 로컬 사고형 모델은 예산
     * 전부를 사고에 쓰고 `finish_reason: "length"` 로 끝났다(실측: 16,384 토큰 전부).
     *
     * 방언은 프로필이 정한다(`resolveThinkingDialect`). 여기서 다시 추정하지 않는다 —
     * 두 곳에서 추정하면 라우터와 provider 가 다른 결론에 도달한다.
     */
    const dialect = resolveThinkingDialect({ engine: "openai-compat", thinking: this.options.thinking });
    const level = request.thinkingLevel;
    const thinkingParams = (omit: boolean): Record<string, unknown> => {
      if (omit || !level) return {};
      if (dialect === "enable_thinking") {
        // 이 방언은 켜기/끄기만 구분한다 — low·mid·high 는 전부 "켬" 으로 내려앉는다.
        return { chat_template_kwargs: { enable_thinking: level !== "off" } };
      }
      if (dialect === "reasoning_effort") {
        if (level === "off") return {};
        // `max` 는 이 방언의 맨 위로 번역한다. 이 엔드포인트가 받는 등급은 low·medium·high 뿐이라
        // "최대" 는 곧 `high` 이고, `max` 를 그대로 실어 보내면 모르는 값이라 400 이 난다.
        if (level === "max") return { reasoning_effort: "high" };
        // 단계 이름이 이 방언의 값과 같아졌다(105회차) — 옮겨 적을 것이 없다.
        return { reasoning_effort: level };
      }
      // "off" 와 "anthropic"(이 엔드포인트에는 해당 없음)은 아무것도 싣지 않는다.
      return {};
    };
    /*
     * Plan 167 F-06: 마지막 청크(`choices: []` + usage)로 실제 토큰 수를 받는다. 이 필드를 400 으로 거절하는 서버를
     * 본 적이 있으면(이 인스턴스 또는 영속 캐시) 처음부터 싣지 않는다.
     */
    let omitStreamOptions = this.streamOptionsRejectedHere || (this.options.streamOptionsMemory?.rejected() ?? false);
    /*
     * Plan 167 F-15: 도구 호출 턴의 사고(`request.assistantReasoning`, run 메모리)를 `reasoning_content` 로 되돌려 보낼지.
     * 이 모델이 `strict-reasoning-echo` 로 기록됐을 때만 처음부터 싣는다. 실을 사고가 없거나 능력이 없으면 본문은 종전과
     * 바이트 동일하다(어댑터에 조회를 넘기지 않는다).
     */
    const persisted = new Map((request.persistedReasoning ?? []).filter(item => item.scope === this.echoScopeKey(model) && typeof item.text === "string" && item.text.length <= 64000).map(item => [item.toolCallId, item.text]));
    const reasoningFor = (toolCallId: string): string | undefined => request.assistantReasoning?.get(toolCallId) ?? persisted.get(toolCallId);
    const hasEchoableReasoning = Boolean(request.assistantReasoning?.size || persisted.size) && request.messages.some((message) =>
      message.role === "assistant" && (message.toolCalls ?? []).some((toolCall) => Boolean(reasoningFor(toolCall.id))));
    let echoReasoning = hasEchoableReasoning && (this.reasoningEchoRequiredHere.has(model) || (this.options.reasoningEchoMemory?.required(model) ?? false));
    const buildBody = (omitToolChoice: boolean, omitThinking = false): string =>
      JSON.stringify({
        model,
        messages: toOpenAiMessages(request.messages, echoReasoning ? { reasoningFor } : undefined),
        stream: true,
        ...(omitStreamOptions ? {} : { stream_options: { include_usage: true } }),
        tools: request.tools ? toOpenAiTools(request.tools) : undefined,
        ...(sendsToolChoice && !omitToolChoice
          ? { tool_choice: toOpenAiToolChoice(request.toolChoice!) }
          : {}),
        ...(isFiniteNumber(request.temperature) ? { temperature: request.temperature } : {}),
        ...(isFiniteNumber(request.topP) ? { top_p: request.topP } : {}),
        ...(isFiniteNumber(request.topK) ? { top_k: request.topK } : {}),
        // Bound degenerate generation at the server: llama.cpp/Ollama default to unlimited output
        // when max_tokens is omitted, so a looping local model generates until the context fills.
        ...(isFiniteNumber(request.maxTokens) && request.maxTokens > 0 ? { max_tokens: request.maxTokens } : {}),
        ...thinkingParams(omitThinking),
      });

    const openStream = (omitToolChoice: boolean, omitThinking = false) => providerFetchStreaming(openAiCompatUrl(this.options.baseUrl, "chat/completions"), {
      method: "POST",
      headers: { ...this.headers(), "content-type": "application/json", accept: "text/event-stream" },
      body: buildBody(omitToolChoice, omitThinking),
    }, { timeoutMs: this.options.timeoutMs, signal: request.abortSignal });

    // Plan 130 §12 (C-01): a reasoning/thinking OpenAI-compatible server rejects a forced `tool_choice`
    // (required or named object) with a deterministic 400 BEFORE any streaming event. Rather than fail the
    // whole run, retry ONCE against the SAME endpoint keeping `tools` but omitting `tool_choice` only when
    // the error matches the exact known signature. Any other 400 (auth, schema, unknown) is thrown as-is;
    // a second failure falls through to the shared `!response.ok` throw below (no third request).
    let transport = await openStream(false);
    /*
     * 거절 본문은 한 번만 읽을 수 있다. 아래 강등 갈래들이 같은 400 을 차례로 보므로 읽은 문구를 지금 transport 에
     * 묶어 두고, 다시 보낼 때 지운다. 한 요청의 재전송은 갈래마다 한 번, 합계 `MAX_REQUEST_RETRANSMITS` 이하다
     * (Plan 167 F-06 — 사고 재전송(F-15)도 이 상한 안에 든다).
     */
    let rejection: string | undefined;
    let retransmits = 0;
    const readRejection = async (): Promise<string> => {
      if (rejection === undefined) {
        rejection = await providerErrorMessage("OpenAI-compatible chat", transport.response, this.options.timeoutMs, request.abortSignal);
        transport.dispose();
      }
      return rejection;
    };
    const reopen = async (omitToolChoice: boolean, omitThinking = false): Promise<void> => {
      if (retransmits >= MAX_REQUEST_RETRANSMITS) throw new Error(await readRejection());
      retransmits += 1;
      rejection = undefined;
      transport = await openStream(omitToolChoice, omitThinking);
    };
    /*
     * 배운 사실의 영속 쓰기(리뷰 L-11). 스트림 경로에서 기다리지 않는다 — 잠금 경합이면 수 초가 걸릴 수 있다. 스트림 끝에서
     * `MEMORY_WRITE_SETTLE_MS` 만 기다려, 끝까지 읽은 호출자(런타임 · 다음 provider)가 대개 기록된 상태를 보게 한다.
     */
    const pendingMemoryWrites: Array<Promise<unknown>> = [];
    /*
     * Plan 167 F-06: `stream_options` 를 모르는 서버의 400 — 모르는 필드를 422 로 막는 서버(FastAPI `extra_forbidden`)도 같다
     * (리뷰 M-4, 이 갈래만 422 를 본다). 본문에 그 이름과 거절 낱말이 함께 있을 때만, 다른 강등 갈래보다 **먼저** 한 번 빼고
     * 다시 보낸다 — 아래 갈래들은 문구로 원인을 고르므로, 이 400 을 자기 것으로 오인하지 않게 앞에 둔다.
     * 기억(이 인스턴스 + 영속 캐시)은 **그 재전송이 성공했을 때만** 한다(리뷰 M-5) — 요청을 되풀이해 보여 주는 다른 원인의
     * 400 이면 재전송도 같은 400 이고, 그때 배우면 10분 동안 usage(F-04 표본 · 게이지)를 잃는다. 문구 원문은 남기지 않는다.
     */
    if (!transport.response.ok && (transport.response.status === 400 || transport.response.status === 422) && !omitStreamOptions) {
      const message = await readRejection();
      if (STREAM_OPTIONS_FIELD.test(message) && FIELD_REJECTION_WORDS.test(message)) {
        omitStreamOptions = true;
        deferred.push({ type: "activity", detail: "stream_options compatibility downgrade (server does not accept usage reporting)" });
        await reopen(false);
        if (transport.response.ok) {
          this.streamOptionsRejectedHere = true;
          const write = this.options.streamOptionsMemory?.recordRejected();
          if (write) pendingMemoryWrites.push(write.catch(() => undefined));
        }
      }
    }
    /*
     * Plan 167 F-15: 도구 호출 턴의 사고를 되돌려 받아야 하는 서버(DeepSeek · GLM thinking · QwQ 류)의 400. 본문에
     * `reasoning_content` 가 있고 실을 사고가 있을 때만, 사고를 실어 **한 번** 다시 보낸다 — tool_choice · thinking 갈래보다
     * 앞이다(그 갈래들은 이 400 을 자기 것으로 오인해 던지거나 사고를 끈다). 재전송 상한(F-06) 안에 든다.
     * 성공해야만 이 모델을 `strict-reasoning-echo` 로 기억한다. 재전송도 400 이면 배우지 않고 **원래 오류**로 끝낸다 —
     * 다른 원인의 400 을 능력으로 굳히지 않는다. 거절 문구는 판정에만 쓰고 남기지 않는다(알림은 값 없는 고정 문장).
     */
    if (!transport.response.ok && transport.response.status === 400 && !echoReasoning && hasEchoableReasoning && /reasoning_content/i.test(await readRejection())) {
      const original = await readRejection();
      echoReasoning = true;
      deferred.push({ type: "activity", detail: "reasoning echo retry (server requires reasoning_content on tool-call turns)" });
      await reopen(false);
      if (!transport.response.ok) {
        await readRejection();
        throw new Error(original);
      }
      this.reasoningEchoRequiredHere.add(model);
      const write = this.options.reasoningEchoMemory?.recordRequired(model);
      if (write) pendingMemoryWrites.push(write.catch(() => undefined));
    }
    if (!transport.response.ok && sendsToolChoice && transport.response.status === 400) {
      const errorMessage = await readRejection();
      if (!isForcedToolChoiceThinkingIncompatibility(errorMessage)) throw new Error(errorMessage);
      // Redacted observability signal (C-06): no prompt/tokens/secrets, just the fact of the downgrade.
      deferred.push({ type: "activity", detail: "tool_choice compatibility downgrade (thinking mode)" });
      await reopen(true);
    }
    /*
     * 105회차: 엄격한 서버는 모르는 필드(`chat_template_kwargs` 등)에 400 을 낸다. 사고를
     * 켜려다 요청 전체를 잃는 것은 나쁜 교환이므로, 사고 파라미터만 빼고 **한 번** 다시
     * 보낸다. 강등했다는 사실은 남긴다 — 조용히 물러나면 "왜 사고가 안 켜지지" 가 된다.
     */
    if (!transport.response.ok && transport.response.status === 400 && level) {
      const errorMessage = await readRejection();
      deferred.push({ type: "notice", detail: `thinking parameters rejected by the server (${dialect}); retrying without them` });
      await reopen(sendsToolChoice ? false : false, true);
      if (!transport.response.ok) { transport.dispose(); throw new Error(errorMessage); }
    }
    const response = transport.response;
    if (!response.ok) { const message = await readRejection(); transport.dispose(); throw new Error(message); }
    if (!response.body) { transport.dispose(); throw new Error("OpenAI-compatible chat: empty response body"); }

    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    const parser = new SseParser();
    const idleTimeoutMs = Math.max(1, this.options.idleTimeoutMs || this.options.timeoutMs);
    const toolAcc = new Map<number, { id: string; name: string; args: string; argumentsKind?: ToolArgumentsKind }>();
    const canExtractTextToolCalls = Boolean(request.tools && request.tools.length > 0);
    let bufferTextToolCalls = Boolean(request.toolChoice && canExtractTextToolCalls);
    const contentBuffer: string[] = [];
    let pendingContent = "";
    let usage: OpenAiUsage | undefined;
    // Plan 173 §4.5: llama.cpp 계열이 마지막 청크에 싣는 `timings`(관측 전용).
    let timings: OpenAiTimings | undefined;
    let finishReason: string | undefined;
    // 한 번만 알린다 — 청크마다 오면 알림이 아니라 소음이다.
    let servedModelReported = false;

    let idleTimer: ReturnType<typeof setTimeout> | undefined;
    let timedOut = false;
    let upstreamAborted = false;
    let completedNaturally = false;
    let receivedDone = false;
    let parseFailures = 0;
    // 파서가 낸 SSE 이벤트 순번(1부터). 파싱 실패 진단에 원문 대신 싣는다(Plan 167 F-10).
    let sseEventIndex = 0;
    // QA1029 T2: 형식 오류 판정용 — 읽은 JSON 사건 수 · 실패한 사건 총수(연속 아님) · 받은 본문 바이트.
    let validSseEvents = 0;
    let totalParseFailures = 0;
    let rawBodyBytes = 0;
    // 2차(R-G): 본문 앞부분(최대 4 KiB) — 사건이 하나도 없을 때 "주석만" 인지 "SSE 가 아닌 글" 인지 가른다. 메시지에는 싣지 않는다.
    let rawBodyHead = "";
    // 2차(R-G): 글이나 도구 호출 조각을 하나라도 받았는가 — 깨진 사건이 섞였을 때 형식 오류로 멈출지 경고만 할지 가른다.
    let sawUsableOutput = false;
    let toolFragmentConflictReported = false;
    /*
     * Plan 167 §4.1 "비스트림": `stream:true` 요청에 `content-type: application/json` 단일 본문으로 답하는 서버.
     * 본문을 모아 `choices[0].message`·`usage` 를 SSE 청크 하나로 옮기고 같은 처리기(`handleChunk`)로 낸다 — 사고
     * 분리·글 도구 호출 추출·도구 조각 누적이 두 경로에서 같다. `stream:false` 요청은 만들지 않는다. 머리글만 JSON 이고
     * 본문이 SSE 면(첫 글자가 `{` 가 아니면) SSE 로 읽는다. 잘린 JSON·choices 없는 JSON 은 정상 완료가 아니다.
     */
    let jsonBody = /\bapplication\/json\b/i.test(response.headers.get("content-type") ?? "");
    /*
     * 본문 조각은 배열에 모았다가 EOF 에 한 번 잇는다. 첫 비공백 글자(`{` 인가)는 그 글자가 처음 나온 조각에서 한 번만 본다 —
     * 전에는 조각마다 모은 문자열 전체를 `trimStart()` 해 O(n²)이었다(16 MiB 를 4 KiB 조각으로 받으면 수 초, 리뷰 보안 M-3).
     */
    const jsonParts: string[] = [];
    let jsonHeadSeen = false;
    let jsonBytes = 0;
    // Liveness + runaway-generation guards for output that yields no user-visible event while it
    // streams (tool-call argument JSON, buffered text-tool-call content). Without the heartbeat the
    // runtime's stall watch mistakes legitimate generation for backend silence and force-aborts the
    // stream mid-tool-call; without the cap a degenerate model loops until the context window fills.
    let hiddenAccumChars = 0;
    let lastActivityYieldAt = 0;
    const resetIdle = () => {
      if (idleTimer !== undefined) clearTimeout(idleTimer);
      idleTimer = setTimeout(() => {
        timedOut = true;
        reader.cancel(new Error("stream idle timed out")).catch(() => undefined);
      }, idleTimeoutMs);
    };
    const onAbort = () => {
      upstreamAborted = true;
      reader.cancel(new Error("stream aborted")).catch(() => undefined);
    };
    if (request.abortSignal?.aborted) onAbort();
    else request.abortSignal?.addEventListener("abort", onAbort, { once: true });

    const bufferOrFlushContent = (content: string): string | undefined => {
      if (!canExtractTextToolCalls) return content;
      if (bufferTextToolCalls) {
        contentBuffer.push(content);
        return undefined;
      }
      pendingContent += content;
      if (pendingContent.toLowerCase().includes(TEXT_TOOL_CALL_MARKER)) {
        bufferTextToolCalls = true;
        contentBuffer.push(pendingContent);
        pendingContent = "";
        return undefined;
      }
      if (pendingContent.length <= TEXT_TOOL_CALL_TAIL_CHARS) return undefined;
      const flushLength = pendingContent.length - TEXT_TOOL_CALL_TAIL_CHARS;
      const flushed = pendingContent.slice(0, flushLength);
      pendingContent = pendingContent.slice(flushLength);
      return flushed;
    };

    /*
     * content 는 선두 `<think>` 분리기(Plan 167 F-09)를 **먼저** 지나고, 그 뒤 글만 `<tool_call` 표식 보류로 간다.
     * 본 경로·EOF flush 분기가 이 함수를 같이 쓰고, 오류 salvage 는 분리기의 `finish()` 를 직접 부른다 — 한 곳이라도
     * 빠지면 마지막 조각이나 오류 직전 조각의 사고가 본문으로 샌다. 끄면(`generation.splitInlineThink: off`) 분리기가
     * 없고 content 가 지금처럼 곧장 표식 보류로 간다.
     * 두 곳(사고 필드 `reasoning_content`/`reasoning` 와 content 선두 `<think>`)에 같은 사고를 싣는 서버에서 사고가 두 번
     * 기록되지 않게(§4.1) **먼저 온 쪽 하나만** 낸다. 필드가 먼저면 떼어 낸 inline 사고를 버리고, inline 사고가 먼저면 뒤에 오는
     * 필드를 버린다(리뷰 L-8 — 전에는 필드가 먼저일 때만 막아 inline 이 앞 조각에 오면 두 번 나갔다). 떼어 내는 것은 그대로다
     * (본문에 남지 않게). 블록이 닫힐 때까지 모으지 않는다 — inline 사고만 오는 서버(주 사용처)에서 사고가 조각마다 흘러나가야 한다.
     */
    const thinkSplitter = this.options.splitInlineThink === false ? undefined : new InlineThinkSplitter();
    let reasoningSource: "field" | "inline" | undefined;
    const routeContentParts = (parts: InlineThinkParts): ProviderStreamEvent[] => {
      const events: ProviderStreamEvent[] = [];
      if (parts.reasoning && reasoningSource !== "field") {
        reasoningSource = "inline";
        events.push({ type: "reasoning-delta", text: parts.reasoning });
      }
      if (parts.text) {
        const text = bufferOrFlushContent(parts.text);
        if (text) events.push({ type: "text-delta", text });
      }
      return events;
    };
    const routeContent = (content: string): ProviderStreamEvent[] =>
      routeContentParts(thinkSplitter ? thinkSplitter.push(content) : { text: content });

    /*
     * tool_calls 조각을 index 별로 모은다 (Plan 167 F-11).
     *
     * `id` 와 `function.name` 은 **처음 받은 비어 있지 않은 값**으로 고정한다. 뒤 조각이 다른 값을
     * 실으면(비표준 서버) 앞 값을 지키고 true 를 돌려 호출부가 `notice` 를 한 번 내게 한다 — 덮으면
     * 도구 결과가 모델이 낸 적 없는 id 로 돌아간다. 빈 문자열과 같은 값의 반복은 충돌이 아니다.
     * `arguments` 는 이어 붙인다. index 가 없는 조각은 0 으로 본다.
     */
    const accumulateToolCall = (tc: StreamToolCallFragment): boolean => {
      const idx = tc.index ?? 0;
      let acc = toolAcc.get(idx);
      if (!acc) {
        acc = { id: "", name: "", args: "" };
        toolAcc.set(idx, acc);
      }
      // 단일 JSON 본문(§4.1)만 싣는 표시 — 인자를 우리가 직렬화했거나(원문 아님) 쓸 수 없는 형이었다(리뷰 M-3).
      if (tc.argumentsKind) acc.argumentsKind = tc.argumentsKind;
      let conflict = false;
      if (tc.id) {
        if (!acc.id) acc.id = tc.id;
        else if (acc.id !== tc.id) conflict = true;
      }
      const name = tc.function?.name;
      if (name) {
        if (!acc.name) acc.name = name;
        else if (acc.name !== name) conflict = true;
      }
      if (typeof tc.function?.arguments === "string") acc.args += tc.function.arguments;
      return conflict;
    };
    const reportToolFragmentConflict = (conflict: boolean): ProviderStreamEvent | undefined => {
      if (!conflict || toolFragmentConflictReported) return undefined;
      toolFragmentConflictReported = true;
      return { type: "notice", detail: TOOL_CALL_FRAGMENT_CONFLICT_NOTICE };
    };

    /*
     * 파싱한 청크 하나를 이벤트로 바꾼다 — SSE 본 경로와 단일 JSON 본문(§4.1)이 같은 처리기를 쓴다.
     * (EOF flush 분기는 종전대로 따로 둔다 — 그 분기의 동작은 이 단계에서 바꾸지 않는다.)
     */
    const handleChunk = function* (parsed: OpenAiStreamChunk): Generator<ProviderStreamEvent> {
      // 이름을 **실제로 본 순간**에만 확정한다. 첫 청크에 `model` 을 싣지 않는 서버가
      // 있고, 거기서 플래그를 먼저 세우면 검사를 영영 건너뛴다.
      if (!servedModelReported && typeof parsed.model === "string" && parsed.model.trim()) {
        servedModelReported = true;
        const mismatch = servedModelMismatch(model, parsed.model);
        if (mismatch) yield { type: "notice", detail: mismatch };
      }
      const choice = parsed.choices?.[0];
      const delta = choice?.delta;
      if (delta?.content || (delta?.tool_calls?.length ?? 0) > 0) sawUsableOutput = true;
      let hiddenActivityDetail: string | undefined;
      /*
       * 사고를 먼저 읽는다 (105회차). 같은 청크에 사고와 답이 함께 오는 서버가 있으므로
       * content 분기와 배타적으로 두지 않는다.
       */
      const reasoningText = delta?.reasoning_content ?? delta?.reasoning;
      if (reasoningText && reasoningSource !== "inline") {
        reasoningSource = "field";
        yield { type: "reasoning-delta", text: reasoningText };
      }
      if (delta?.content) {
        const contentEvents = routeContent(delta.content);
        for (const contentEvent of contentEvents) yield contentEvent;
        if (contentEvents.length === 0) {
          hiddenAccumChars += delta.content.length;
          hiddenActivityDetail = "buffered text";
        }
      }
      for (const tc of delta?.tool_calls ?? []) {
        const notice = reportToolFragmentConflict(accumulateToolCall(tc));
        if (notice) yield notice;
        if (typeof tc.function?.arguments === "string") {
          hiddenAccumChars += tc.function.arguments.length;
          hiddenActivityDetail = "tool call arguments";
        }
      }
      if (hiddenAccumChars > MAX_HIDDEN_STREAM_CHARS) {
        reader.cancel(new Error("hidden stream output cap exceeded")).catch(() => undefined);
        throw new Error(
          `OpenAI-compatible stream: accumulated ${hiddenAccumChars} chars of tool-call/buffered output ` +
          `(limit ${MAX_HIDDEN_STREAM_CHARS}). The model appears stuck generating unbounded output; aborting this stream.`,
        );
      }
      if (hiddenActivityDetail && Date.now() - lastActivityYieldAt >= ACTIVITY_THROTTLE_MS) {
        lastActivityYieldAt = Date.now();
        yield { type: "activity", detail: hiddenActivityDetail };
      }
      if (choice?.finish_reason) finishReason = choice.finish_reason;
      if (parsed.usage) usage = parsed.usage;
      if (parsed.timings) timings = parsed.timings;
    };

    try {
      resetIdle();
      while (true) {
        const { done, value } = await reader.read();
        if (done && jsonBody) {
          // §4.1 단일 JSON 본문: 다 모인 뒤에만 해석한다. 멈춤·타임아웃이면 해석하지 않고 아래 검사가 던진다.
          jsonParts.push(decoder.decode());
          if (!upstreamAborted && !timedOut) {
            const single = singleJsonResponseAsChunk(jsonParts.join(""), jsonBytes);
            yield* handleChunk(single.chunk);
            if (single.droppedParts > 0) {
              yield { type: "notice", detail: `The server's answer contained ${single.droppedParts} content part(s) that are not text; they were not added to the answer.` };
            }
            receivedDone = true;
          }
        }
        if (done) {
          // 디코더가 쥐고 있던 마지막 바이트(잘린 멀티바이트 문자)를 내보낸 뒤 파서를 비운다(F-10).
          const decoderTail = jsonBody ? "" : decoder.decode();
          const finalEvents = jsonBody ? [] : decoderTail ? [...parser.push(decoderTail), ...parser.flush()] : parser.flush();
          for (const event of finalEvents) {
            sseEventIndex++;
            if (event.data.trim() === "[DONE]") { receivedDone = true; continue; }
            const parsed = tryParseJson(event.data);
            if (!parsed) { if (!isHeartbeatData(event.data)) { parseFailures++; totalParseFailures++; } continue; }
            parseFailures = 0;
            validSseEvents++;
            const flushedDelta = parsed.choices?.[0]?.delta;
            if (flushedDelta?.content || (flushedDelta?.tool_calls?.length ?? 0) > 0) sawUsableOutput = true;
            if (flushedDelta?.content) {
              for (const contentEvent of routeContent(flushedDelta.content)) yield contentEvent;
            }
            // M-01: accumulate tool_calls from the final buffered SSE event too. Non-standard
            // backends may emit the closing tool_call delta in the last chunk before [DONE]; without
            // this the tool call would be silently dropped (toolAcc is emitted after the loop).
            for (const tc of flushedDelta?.tool_calls ?? []) {
              const notice = reportToolFragmentConflict(accumulateToolCall(tc));
              if (notice) yield notice;
            }
            if (parsed.choices?.[0]?.finish_reason) finishReason = parsed.choices[0].finish_reason;
            if (parsed.usage) usage = parsed.usage;
            if (parsed.timings) timings = parsed.timings;
          }
          // 분리기가 쥔 것(닫히지 않은 사고, 태그일지 모를 앞부분)을 내놓는다(F-09). 오류로 이어지면 아래 salvage 가 받는다.
          if (thinkSplitter) {
            for (const contentEvent of routeContentParts(thinkSplitter.finish())) yield contentEvent;
          }
          // F-01 (Plan 119): a cancelled reader can settle with done:true instead of rejecting — this
          // must never read as a natural completion. Only confirm completedNaturally when neither the
          // provider's own idle backstop nor an upstream abort (runtime deadline or user Stop) was in
          // flight; otherwise fall through to the typed abort/timeout checks below regardless of what
          // (if anything) the final flushed chunk contained.
          if (!upstreamAborted && !timedOut) {
            /*
             * QA1029 T2(DESKTOP-BUG-006 · VSCODE-BUG-007): 서버는 답했는데 **읽을 수 있는 사건이 하나도 없었다**. 종전 판정은 둘 다 틀렸다:
             *  · `data: {깨진 JSON` 뒤 `[DONE]` → 정상 완료로 보고 빈 답 → `empty_response` "모델이 아무것도 내지 않았다, 다른 모델".
             *  · HTML 200(프록시 로그인 화면 등) → SSE 사건 0개 · `[DONE]` 없음 → "prefill 중 연결을 끊었다".
             * 실제 원인은 응답 형식이다. 문장에 `parse` 를 넣어 `RunStopDescription` 이 "OpenAI 호환 형식이 아니어서 읽지 못했다" 를
             * 고르게 한다(재시도 불가 — 같은 요청에 같은 답). 서버가 준 본문 · 바이트 수는 싣지 않는다 — 그 낱말("timeout")이나 숫자(500 →
             * `\b5\d\d\b`)가 분류를 바꾼다.
             */
            if (!jsonBody && validSseEvents === 0 && totalParseFailures > 0) {
              throw new Error(`OpenAI-compatible stream: could not parse any event as JSON — the response is not OpenAI-compatible SSE`);
            }
            /*
             * QA1029 T2 2차(R-G, 1.7.4 재시험 DESKTOP-BUG-006 남은 형태 2/2): 정상 조각 **뒤에** 깨진 조각이 오면 위 판정(정상 사건 0개)에
             * 걸리지 않아 빈 정상 완료 → `empty_response` "다른 모델" 이 됐다. 실패 수는 정상 사건 뒤에도 센다(`totalParseFailures` 는 연속이
             * 아니라 총수). 쓸 내용(글 · 도구 호출)이 없었으면 형식 오류로 멈추고(재시도 불가), 내용이 있었으면 그 답은 두고 건너뛴 사건이
             * 있다는 것을 알린다. 수는 두 자리까지만 싣는다 — 세 자리 수(예 500)는 `\b5\d\d\b` 로 HTTP 상태처럼 읽힌다.
             */
            if (!jsonBody && totalParseFailures > 0) {
              const skipped = totalParseFailures < 100 ? String(totalParseFailures) : "99+";
              if (!sawUsableOutput) {
                throw new Error(`OpenAI-compatible stream: could not parse ${skipped} event(s) as JSON and no usable content arrived — the response is not OpenAI-compatible SSE`);
              }
              yield { type: "notice", detail: `The server's stream contained ${skipped} event(s) that could not be parsed as JSON; they were skipped, so the answer may be incomplete.` };
            }
            /*
             * 둘째 판정은 머리글이 `text/event-stream` 이 **아닐** 때만이다(독립 검토 MEDIUM 1). SSE 머리글로 주석(`: keepalive`)만 보내다
             * 끊는 것은 prefill 중 서버가 끊은 정상 모양이다 — 그것까지 형식 오류로 보면 아래 prefill 문장 · 런타임의 강제 압축 재시도
             * (`PREFILL_ABORT_RE`) · prefill 안내가 모두 꺼진다.
             */
            const contentType = /^[\w.+-]+\/[\w.+-]+/.exec(response.headers.get("content-type") ?? "")?.[0]?.toLowerCase() ?? "none";
            /*
             * 2차(R-G): SSE 머리글에 HTML 본문(1/1)은 주석이 아닌 글이 있다 — 앞 4 KiB 에 빈 줄 · `:` 주석 · SSE 필드가 아닌 줄이 있으면
             * 머리글과 무관하게 SSE 가 아니다. 주석만 온 끊김(keepalive)은 종전대로 아래 prefill 판정이다.
             */
            const nonSseText = rawBodyHead.split(/\r?\n/).some((line) => line.trim() !== "" && !line.startsWith(":") && !/^(?:data|event|id|retry)(?::|$)/.test(line));
            if (!jsonBody && !receivedDone && sseEventIndex === 0 && rawBodyBytes > 0 && (contentType !== "text/event-stream" || nonSseText)) {
              throw new Error(`OpenAI-compatible stream: could not parse the response as an event stream (content-type ${contentType}, no SSE events)`);
            }
            if (!receivedDone) {
              throw new Error(
                "OpenAI-compatible stream: provider closed connection before [DONE] marker " +
                "(backend may have aborted request during prefill)"
              );
            }
            completedNaturally = true;
          }
          break;
        }
        // Do NOT call resetIdle() here — SSE comment/heartbeat lines (e.g. ": OPENROUTER PROCESSING")
        // also cause reader.read() to return but produce no real data. Resetting on every raw chunk
        // means heartbeats prevent the idle timeout from ever firing.
        // resetIdle() is called below only when valid JSON (real backend activity) is parsed.
        let chunk = decoder.decode(value, { stream: true });
        rawBodyBytes += value?.byteLength ?? 0;
        if (rawBodyHead.length < RAW_BODY_HEAD_CHARS) rawBodyHead += chunk.slice(0, RAW_BODY_HEAD_CHARS - rawBodyHead.length);
        if (jsonBody) {
          jsonBytes += value.byteLength;
          if (jsonBytes > MAX_JSON_BODY_BYTES) {
            reader.cancel(new Error("json body cap exceeded")).catch(() => undefined);
            throw new Error(`OpenAI-compatible response: JSON body exceeded ${MAX_JSON_BODY_BYTES} bytes`);
          }
          jsonParts.push(chunk);
          if (!jsonHeadSeen) {
            const first = chunk.search(/\S/);
            if (first < 0) continue; // 아직 앞 공백뿐
            jsonHeadSeen = true;
            if (chunk[first] !== "{") {
              // 머리글만 JSON 이고 본문은 SSE 인 서버 — 모은 것을 SSE 로 넘기고 이후도 SSE 로 읽는다.
              jsonBody = false;
              chunk = jsonParts.join("");
              jsonParts.length = 0;
            }
          }
          if (jsonBody) { resetIdle(); continue; } // 본문 바이트가 오는 중 — 서버가 답하고 있다
        }
        for (const event of parser.push(chunk)) {
          sseEventIndex++;
          if (event.data.trim() === "[DONE]") { receivedDone = true; resetIdle(); continue; }
          const parsed = tryParseJson(event.data);
          if (!parsed) {
            if (isHeartbeatData(event.data)) continue; // 심장박동(`data: ping` 등) — 실패로 세지 않는다. 유휴 타이머도 새로 하지 않는다.
            parseFailures++;
            totalParseFailures++;
            if (parseFailures > MAX_PARSE_FAILURES) {
              throw new Error(`OpenAI-compatible stream: ${parseFailures} consecutive JSON parse failures (${sseParseFailureDetail(sseEventIndex, event.data)})`);
            }
            continue;
          }
          parseFailures = 0;
          validSseEvents++;
          resetIdle(); // real JSON event — backend is actively responding
          yield* handleChunk(parsed);
        }
      }
      if (timedOut) throw new Error(`OpenAI-compatible stream idle timed out after ${idleTimeoutMs}ms`);
      if (upstreamAborted && !completedNaturally) throw new Error("OpenAI-compatible stream aborted");
    } catch (error) {
      /*
       * 이미 도착한 글을 버리지 않고 내보낸다 (20회차 R20-1).
       *
       * `bufferOrFlushContent`는 `<tool_call` 표식이 조각 경계에 걸치는 것을 놓치지 않으려
       * **항상 마지막 9글자를 쥐고 있고**(`TEXT_TOOL_CALL_TAIL_CHARS`), 표식을 한 번 보면
       * 그 뒤 내용을 전부 `contentBuffer`로 모은다. 쥔 것을 내놓는 자리는 아래 루프 **밖**에
       * 있어서, 스트림이 던지면 그 줄에 닿지 못하고 모아 둔 것이 통째로 사라졌다.
       *
       * 실측(20회차, 가짜 provider):
       *   서버가 보낸 40자 → 화면에 31자   (표식 없음: 창에 걸린 9자 손실)
       *   서버가 보낸 43자 → 화면에  2자   (표식 이후: 모아 둔 것 전부 손실)
       *
       * 서버가 죽는 순간은 사용자가 받은 것을 가장 아끼는 때이고, 부분 출력 보존은 바로
       * 그 상황을 위해 있는 기능이다. 조용히 끝을 잘라내면 그 목적을 스스로 어긴다.
       *
       * **도구 호출은 복원하지 않는다.** 잘린 markup에서 도구를 뽑아내면 truncate된 인자로
       * 도구를 실행하게 되고, 그것은 글자를 잃는 것보다 훨씬 위험하다. 정상 경로도 추출에
       * 실패하면 모아 둔 것을 그대로 글로 내보내므로(아래), 오류 때 글로만 주는 것은 그
       * 행동과 어긋나지 않는다.
       */
      // 사고 분리기(F-09)가 쥔 것도 같은 이유로 살린다 — 닫히지 않은 사고는 사고로, 태그일지 모를 앞부분은 글로.
      // 분리기는 표식 보류보다 **앞**이므로 그 글은 보류분 뒤에 붙는다. EOF 에서 이미 비웠으면 빈 결과다.
      const splitTail = thinkSplitter?.finish() ?? {};
      if (splitTail.reasoning && reasoningSource !== "field") yield { type: "reasoning-delta", text: splitTail.reasoning };
      let salvaged = `${contentBuffer.join("")}${pendingContent}${splitTail.text ?? ""}`;
      /*
       * 단, **사용자가 멈춘 경우**에는 표식부터 뒤를 버린다 (종합 QA 2026-10-17, BUG-039 후속).
       * 런타임은 중단 뒤에 오는 글을 "이미 받은 답의 끝" 으로 받으므로(BUG-039), 여기서 모아 둔
       * 도구 호출 마크업까지 내보내면 `<tool_call>{"name":"bash",...` 가 화면과 요약 답에 그대로
       * 찍혔다. 마크업은 답이 아니라 실행하지 않기로 한 명령이다. 표식 앞의 보통 글은 남긴다.
       * 서버 쪽 오류(위 R20-1 상황)는 그대로 둔다 — 그때는 사용자가 무엇이 왔는지 볼 근거가 된다.
       */
      // 표식 목록은 런타임의 저장 갈래와 같은 함수 하나다 (종합 QA 2026-10-17, 4차 검토 LOW).
      if (upstreamAborted) salvaged = cutAtTextToolCallMarkup(salvaged);
      contentBuffer.length = 0;
      pendingContent = "";
      if (salvaged) {
        yield { type: "text-delta", text: salvaged };
      }
      if (timedOut) throw new Error(`OpenAI-compatible stream idle timed out after ${idleTimeoutMs}ms`);
      if (upstreamAborted && !completedNaturally) throw new Error("OpenAI-compatible stream aborted");
      throw error;
    } finally {
      if (idleTimer !== undefined) clearTimeout(idleTimer);
      request.abortSignal?.removeEventListener("abort", onAbort);
      /*
       * Tear down the upstream request when the stream did not finish (감사 P1-3).
       *
       * `dispose()` only detaches the abort listener — it never touched the
       * connection. That is right for a stream read to `[DONE]`, and wrong for
       * every other exit. The common one is steering: the runtime breaks out of
       * its `for await` without aborting, so the generator returned, the socket
       * stayed open, and the model kept generating (and billing) server-side
       * while the next request was already in flight. Repeated steering
       * accumulated one orphaned connection per turn, which on a local server
       * with few slots delays the very request that replaced it.
       *
       * Only when the stream did not complete: aborting a finished request
       * would cancel nothing and muddy provider-side metrics.
       */
      if (!completedNaturally) transport.abort();
      // §5.4: detach the transport's own upstream-abort binding now the body is fully consumed.
      transport.dispose();
    }

    let trailingContentToFlush = "";
    if (pendingContent) {
      if (bufferTextToolCalls) contentBuffer.push(pendingContent);
      else trailingContentToFlush = pendingContent;
      pendingContent = "";
    }

    const bufferedContent = contentBuffer.join("");
    const textToolCalls = toolAcc.size === 0 && bufferedContent
      ? extractTextToolCalls(bufferedContent, request.tools?.map((tool) => tool.name) ?? [])
      : [];
    if (textToolCalls.length > 0) {
      for (const toolCall of textToolCalls) yield { type: "tool-call", toolCall };
    } else if (bufferedContent && canExtractTextToolCalls && cutAtTextToolCallMarkup(bufferedContent) !== bufferedContent) {
      // Explicit attempted tool markup that could not be parsed is a protocol
      // failure, never a successful answer saying an edit was completed.
      yield { type: "tool-call-error", reason: "invalid-json", toolName: "unknown", detail: "Text tool call was incomplete, invalid, or not in the allowed tool list." };
    } else if (bufferedContent) {
      yield { type: "text-delta", text: bufferedContent };
    }
    if (trailingContentToFlush) yield { type: "text-delta", text: trailingContentToFlush };

    for (const acc of toolAcc.values()) {
      if (acc.argumentsKind === "invalid") {
        // 리뷰 M-3: 숫자 · 배열 같은 인자로는 도구를 실행하지 않는다 — `{}` 로 바꿔 실행하면 모델이 낸 적 없는 호출이 된다.
        yield { type: "tool-call-error", reason: "invalid-json", toolName: normalizeToolName(acc.name.trim() || "unknown"), detail: NON_OBJECT_ARGUMENTS_DETAIL, toolCallId: acc.id };
        continue;
      }
      const normalized = normalizeProviderToolCall({ id: acc.id, name: acc.name, arguments: acc.args });
      if (!normalized.ok) {
        // Plan 122 RC-08: surface a structured tool-call-error (not narration text) so the runtime
        // accounts the protocol failure instead of misreading it as a no-tool response.
        yield { type: "tool-call-error", reason: normalized.reason, toolName: normalized.name, detail: normalized.message, toolCallId: acc.id };
        continue;
      }
      // Plan 167 F-08: 이어 붙인 인자 원문을 함께 싣는다 — repair 없이 파싱되고 input 과 같을 때만(`attachRawArguments`).
      // 단일 JSON 본문의 객체 인자를 우리가 직렬화한 문자열은 모델이 낸 바이트가 아니므로 원문으로 두지 않는다(리뷰 M-3).
      yield { type: "tool-call", toolCall: acc.argumentsKind === "serialized" ? normalized.toolCall : attachRawArguments(normalized.toolCall, acc.args) };
    }
    if (usage) yield { type: "usage", inputTokens: usage.prompt_tokens, outputTokens: usage.completion_tokens, ...usageObservations(usage, timings) };
    yield { type: "message-stop", reason: finishReason ?? "stop" };
    // 리뷰 L-11: 끝까지 읽은 호출자에게는 배운 사실이 대개 기록된 뒤에 끝난다 — 상한이 있어 잠금 경합으로 붙잡히지 않는다.
    await settleWithin(pendingMemoryWrites, MEMORY_WRITE_SETTLE_MS);
  }

  private headers(): Record<string, string> {
    return this.options.apiKey ? { authorization: `Bearer ${this.options.apiKey}` } : {};
  }
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/** Plan 71 (I-1): map the abstract tool choice to the OpenAI `tool_choice` shape. */
function toOpenAiToolChoice(choice: ProviderToolChoice): "auto" | "required" | { type: "function"; function: { name: string } } {
  if (choice === "auto" || choice === "required") return choice;
  return { type: "function", function: { name: choice.name } };
}

/** 단일 JSON 본문(§4.1)의 도구 인자가 문자열이 아니었을 때: 객체라 우리가 직렬화했다(`serialized`), 쓸 수 없는 형이다(`invalid`). */
type ToolArgumentsKind = "serialized" | "invalid";
type StreamToolCallFragment = { index?: number; id?: string; function?: { name?: string; arguments?: string }; argumentsKind?: ToolArgumentsKind };

/** 기다릴 것이 있으면 다 끝나거나 `ms` 가 지날 때까지 기다린다. 던지지 않는다(넘긴 약속은 이미 `.catch` 가 붙어 있다). */
async function settleWithin(pending: Array<Promise<unknown>>, ms: number): Promise<void> {
  if (pending.length === 0) return;
  let timer: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([
    Promise.allSettled(pending),
    new Promise<void>((resolve) => { timer = setTimeout(resolve, ms); }),
  ]);
  clearTimeout(timer);
}

interface OpenAiStreamChunk {
  model?: string;
  choices?: Array<{
    delta?: {
      content?: string;
      /* 사고 필드의 이름은 서버마다 다르다. llama.cpp·vLLM·DeepSeek 호환 서버가 쓰는 두
         표기를 모두 읽는다 — 하나만 읽으면 다른 서버에서 같은 침묵이 재현된다. */
      reasoning_content?: string;
      reasoning?: string;
      tool_calls?: StreamToolCallFragment[];
    };
    finish_reason?: string;
  }>;
  usage?: OpenAiUsage;
  timings?: OpenAiTimings;
}

type OpenAiUsage = { prompt_tokens?: number; completion_tokens?: number; prompt_tokens_details?: { cached_tokens?: number } };
type OpenAiTimings = { prompt_ms?: number; prompt_n?: number; cache_n?: number };

function finiteNonNegative(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

/**
 * Plan 173 §4.1 · §4.5 — usage 사건에 덧붙이는 관측 값(서버가 준 것만). `cached_tokens` 는 `prompt_tokens` 에 이미 포함된 수라
 * `cacheReadTokens` 로 옮기지 않는다(F-04 의 입력 합계가 두 번 세게 된다).
 */
function usageObservations(usage: OpenAiUsage, timings: OpenAiTimings | undefined): { cachedInputTokens?: number; serverTimings?: { promptMs?: number; promptTokens?: number; cachedTokens?: number } } {
  const cached = finiteNonNegative(usage.prompt_tokens_details?.cached_tokens);
  const promptMs = finiteNonNegative(timings?.prompt_ms);
  const promptTokens = finiteNonNegative(timings?.prompt_n);
  const cachedTokens = finiteNonNegative(timings?.cache_n);
  const serverTimings = {
    ...(promptMs !== undefined ? { promptMs } : {}),
    ...(promptTokens !== undefined ? { promptTokens } : {}),
    ...(cachedTokens !== undefined ? { cachedTokens } : {}),
  };
  return { ...(cached !== undefined ? { cachedInputTokens: cached } : {}), ...(Object.keys(serverTimings).length > 0 ? { serverTimings } : {}) };
}

/**
 * QA1029 T2 2차 검토(MEDIUM): 공백 없는 한 낱말 data(`ping` · `keep-alive` · `heartbeat` · `keepalive`, 영문자 · `_` · `-` 32자 이하)는
 * 심장박동이다 — 서버가 살아 있다는 표시이지 형식 오류가 아니다. 세면 생각만 온 응답(길이 상한)의 빈 응답 진단 · 복구가 "OpenAI 호환
 * 형식이 아니다" 로 바뀌고, 정상 답마다 "답이 불완전할 수 있다" 경고가 붙었다(실측, 검토 probe r2-sse). 그 밖의 JSON 아닌 data 는
 * 실패다 — `data: {깨진`(R-G)도, 평문을 흘리는 호환 안 되는 서버(`data: Hello world`)도. 처음에 "JSON 처럼 보이지 않으면 모두 건너뛴다" 로
 * 넓혔더니 평문 서버가 `empty_response` "다른 모델" 로 되돌아갔다(최종 검토).
 */
function isHeartbeatData(data: string): boolean {
  return /^[A-Za-z_-]{1,32}$/.test(data.trim());
}

function tryParseJson(data: string): OpenAiStreamChunk | undefined {
  try {
    return JSON.parse(data);
  } catch {
    return undefined;
  }
}

const stringOrUndefined = (value: unknown): string | undefined => (typeof value === "string" ? value : undefined);

/**
 * 단일 JSON 본문의 `function.arguments` (리뷰 M-3). 규격은 JSON 문자열이지만 객체를 그대로 싣는 서버가 있다 — 객체면 직렬화해 받고
 * (원문이 아니므로 `rawArguments` 는 두지 않는다), 없거나 `null` 이면 지금처럼 빈 인자, 그 밖의 형(숫자 · 배열 · 불리언)이면 쓸 수 없다.
 */
function toolArgumentsOf(value: unknown): { text?: string; kind?: ToolArgumentsKind } {
  if (typeof value === "string") return { text: value };
  if (value === undefined || value === null) return {};
  if (typeof value === "object" && !Array.isArray(value)) {
    try {
      return { text: JSON.stringify(value), kind: "serialized" };
    } catch {
      return { kind: "invalid" };
    }
  }
  return { kind: "invalid" };
}

/**
 * `stream:true` 요청에 단일 JSON 본문으로 온 답을 SSE 청크 하나로 옮긴다 (Plan 167 §4.1).
 *
 * 서버 응답이라 믿지 않는다 — 문자열이 아닌 필드는 버린다. `content` 가 part 배열이면 `text` part 만 글로 잇고,
 * 그 밖의 part(오디오·이미지 등 지금 타입으로 보존할 수 없는 것)는 **글로 바꾸지 않고** 개수만 돌려준다 — 호출자가
 * 알린다. 도구 호출 `arguments` 는 문자열이면 그대로, 객체면 직렬화하고, 그 밖의 형은 `invalid` 로 표시한다(`toolArgumentsOf`).
 * 호출의 index 는 배열 위치다. 해석할 수 없으면 던진다 — 정상 완료가 아니다.
 * 오류 문구에 본문을 싣지 않는다(바이트 수만).
 */
function singleJsonResponseAsChunk(text: string, bytes: number): { chunk: OpenAiStreamChunk; droppedParts: number } {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new Error(`OpenAI-compatible response: the JSON body could not be parsed (${bytes} bytes; truncated or not JSON)`);
  }
  const body = parsed !== null && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
  const choice = Array.isArray(body.choices) && body.choices[0] !== null && typeof body.choices[0] === "object" ? (body.choices[0] as Record<string, unknown>) : undefined;
  const message = choice && choice.message !== null && typeof choice.message === "object" ? (choice.message as Record<string, unknown>) : undefined;
  if (!message) throw new Error(`OpenAI-compatible response: the JSON body has no choices[0].message (${bytes} bytes)`);

  let droppedParts = 0;
  let content: string | undefined;
  if (typeof message.content === "string") content = message.content;
  else if (Array.isArray(message.content)) {
    const texts: string[] = [];
    for (const part of message.content) {
      const record = part !== null && typeof part === "object" ? (part as Record<string, unknown>) : undefined;
      if (record?.type === "text" && typeof record.text === "string") texts.push(record.text);
      else droppedParts += 1;
    }
    content = texts.join("");
  }
  const toolCalls: StreamToolCallFragment[] = Array.isArray(message.tool_calls)
    ? message.tool_calls.map((call, index) => {
      const record = call !== null && typeof call === "object" ? (call as Record<string, unknown>) : {};
      const fn = record.function !== null && typeof record.function === "object" ? (record.function as Record<string, unknown>) : {};
      const args = toolArgumentsOf(fn.arguments);
      return {
        // 완결 본문의 호출은 배열 하나에 다 있다 — 위치가 곧 index 다. 서버의 `index` 를 그대로 쓰면 겹친 값이 호출을 합쳤다(리뷰 L-11).
        index,
        id: stringOrUndefined(record.id),
        function: { name: stringOrUndefined(fn.name), arguments: args.text },
        ...(args.kind ? { argumentsKind: args.kind } : {}),
      };
    })
    : [];
  const usage = body.usage !== null && typeof body.usage === "object" ? (body.usage as Record<string, unknown>) : undefined;
  return {
    droppedParts,
    chunk: {
      model: stringOrUndefined(body.model),
      choices: [{
        delta: {
          content,
          reasoning_content: stringOrUndefined(message.reasoning_content),
          reasoning: stringOrUndefined(message.reasoning),
          tool_calls: toolCalls,
        },
        finish_reason: stringOrUndefined(choice!.finish_reason),
      }],
      usage: usage
        ? {
          prompt_tokens: typeof usage.prompt_tokens === "number" ? usage.prompt_tokens : undefined,
          completion_tokens: typeof usage.completion_tokens === "number" ? usage.completion_tokens : undefined,
          ...(usage.prompt_tokens_details !== null && typeof usage.prompt_tokens_details === "object" ? { prompt_tokens_details: usage.prompt_tokens_details as { cached_tokens?: number } } : {}),
        }
        : undefined,
      ...(body.timings !== null && typeof body.timings === "object" ? { timings: body.timings as OpenAiTimings } : {}),
    },
  };
}

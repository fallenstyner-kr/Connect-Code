/*
 * 로그 계약: 계측 없음 — provider 는 로거를 받지 않는다. 사용자에게 알릴 사실은 `notice` 이벤트로
 * (런타임이 `status`, updateKey `provider-notice` 로 바꿔 낸다), 실패는 예외 메시지로만 낸다.
 * 그 문구에 요청·응답 원문, 도구 인자, 키를 싣지 않는다 — 연속 JSON 파싱 실패는 이벤트 순번·바이트
 * 수·코드만 붙인다(Plan 167 F-10, `sseParseFailureDetail`).
 */
import type { AuthCredential } from "../config/SecretStore.js";
import type { ILLMProvider, ProviderStreamEvent, ProviderStreamRequest, ProviderToolChoice } from "./types.js";
import { anthropicUrl } from "./url.js";
import { toAnthropicTools } from "./toolMapping.js";
import { toAnthropicMessages, toAnthropicSystem } from "./MessageAdapter.js";
import { providerErrorMessage, providerFetch, providerFetchStreaming, readBodyJson } from "./ProviderFetch.js";
import { attachRawArguments, normalizeProviderToolCall } from "./toolCallBridge.js";
import { defaultModelListCache, type ModelListCache } from "./ModelListCache.js";
import { SseParser, sseParseFailureDetail } from "./sseParser.js";
import { servedModelMismatch } from "./servedModel.js";
import { MIN_ANSWER_TOKENS } from "../engine/runtime/ContextBudgetPlanner.js";

const MAX_PARSE_FAILURES = 5;
/** Hard cap on output that streams without producing a user-visible event (tool-call argument JSON).
 * Hitting it means the model is looping; abort instead of accumulating unbounded memory. */
const MAX_HIDDEN_STREAM_CHARS = 2_000_000;
/** Throttle for `activity` liveness events so a fast token stream doesn't flood the runtime. */
const ACTIVITY_THROTTLE_MS = 1000;

/**
 * Anthropic 이 요구하는 최소 사고 예산. 이보다 작게는 켤 수 없다.
 */
const ANTHROPIC_MIN_THINKING_BUDGET = 1024;
/**
 * 사고가 다 먹지 않도록 답 몫으로 남기는 토큰 (105회차). 사고가 상한을 채우면 답이 없는
 * 응답이 되고, 그것이 이 회차가 고치려는 `empty_response` 와 같은 모양이다.
 *
 * Plan 167 F-01: 송신 전 예산 게이트의 "최소 답 공간" 과 같은 값이라 공용 상수(`MIN_ANSWER_TOKENS`)를 쓴다 — 게이트가 줄인
 * `max_tokens` 안에서도 사고 예산이 이 몫을 남긴다.
 */
const ANTHROPIC_ANSWER_RESERVE_TOKENS = MIN_ANSWER_TOKENS;
/**
 * 호출자가 상한을 주지 않았고 모델도 모를 때 쓰는 값. 실제로는 런타임이 항상
 * `generation.maxOutputTokens` 를 실어 보내므로 여기까지 오는 일은 드물다.
 */
const DEFAULT_MAX_OUTPUT_TOKENS = 16384;

export interface AnthropicProviderOptions {
  id: string;
  baseUrl: string;
  credential?: AuthCredential;
  defaultModel: string;
  timeoutMs: number;
  /** Abort a silent stream after this long (ms). Defaults to timeoutMs when omitted/0. */
  idleTimeoutMs?: number;
  promptCache: boolean;
  /** Cache TTL: "5m" uses standard ephemeral cache; longer values require the extended-cache beta. */
  promptCacheTtl?: "5m" | "1h" | "2h" | "3h" | "4h" | "5h" | "6h";
  modelListCache?: ModelListCache;
}

export class AnthropicProvider implements ILLMProvider {
  readonly id: string;
  readonly defaultModel: string;

  constructor(private readonly options: AnthropicProviderOptions) {
    this.id = options.id;
    this.defaultModel = options.defaultModel;
  }

  async listModels(): Promise<string[]> {
    const authKey = this.options.credential ? `${this.options.credential.type}:auth` : "anon";
    const cache = this.options.modelListCache ?? defaultModelListCache;
    return cache.getOrLoad(`anthropic:${this.options.baseUrl}:${authKey}`, () => this.fetchModels());
  }

  private async fetchModels(): Promise<string[]> {
    const response = await providerFetch(anthropicUrl(this.options.baseUrl, "models"), { headers: this.headers() }, { timeoutMs: this.options.timeoutMs });
    if (!response.ok) throw new Error(await providerErrorMessage("Anthropic model list", response, this.options.timeoutMs));
    const body = await readBodyJson<{ data?: Array<{ id?: string }> }>(response, this.options.timeoutMs);
    return (body.data ?? []).map((model) => model.id).filter((id): id is string => typeof id === "string");
  }

  async *stream(request: ProviderStreamRequest): AsyncIterable<ProviderStreamEvent> {
    const headers: Record<string, string> = {
      ...this.headers(),
      "content-type": "application/json",
      "anthropic-version": "2023-06-01",
      accept: "text/event-stream",
    };
    // The extended (>5m) cache TTL is gated by an explicit beta header.
    const useExtendedTtl = this.options.promptCache && this.options.promptCacheTtl && this.options.promptCacheTtl !== "5m";
    if (useExtendedTtl) {
      const existing = headers["anthropic-beta"];
      headers["anthropic-beta"] = existing ? `${existing},prompt-caching-2025-04-20` : "prompt-caching-2025-04-20";
    }
    const model = request.model || this.options.defaultModel;
    if (!model) {
      throw new Error("Anthropic request requires a model. Set the profile's model or pass model in the request.");
    }
    /*
     * 사고 예산은 출력 상한 **안에서** 쓰인다 (105회차).
     *
     * Anthropic 은 `budget_tokens < max_tokens` 를 요구한다. 그런데 이 앱의 사고 예산 기본값은
     * 262144 이고 `generation.maxOutputTokens` 기본은 16384 다 — 그대로 보내면 요청이 거절되고,
     * 사용자에게는 "Anthropic 을 고르면 그냥 안 된다" 로 보인다.
     *
     * 그래서 상한 아래로 자르되 **자른 사실을 말한다.** 조용히 줄이면 설정 화면의 숫자와 실제로
     * 쓰인 숫자가 갈리고, 그건 이 저장소가 여러 번 겪은 실패다.
     *
     * 답 몫으로 `ANSWER_RESERVE` 를 남긴다. 예산이 상한을 다 먹으면 사고만 하고 답이 없는
     * 응답이 되는데, 그것은 지금 고치려는 문제와 같은 모양이다.
     */
    /*
     * 상한은 **아는 경우에만** 자른다 (105회차).
     *
     * 종전 식은 `Math.min(request.maxTokens ?? cap, cap)` 이라 앱의 추측이 언제나 사용자
     * 설정을 이겼다. 표에 없는 모델에서는 그 추측이 4096 이었으므로, `generation.
     * maxOutputTokens` 를 아무리 올려도 4096 이 나갔다 — 설정 화면과 실제가 갈리는 자리다.
     *
     * 모르면 사용자 값을 그대로 쓴다. 그 값이 너무 크면 Anthropic 이 400 으로 분명하게
     * 말해 주고, 그것이 조용히 잘려서 답이 끊기는 것보다 낫다.
     */
    const knownCap = knownMaxOutputTokens(model);
    const requestedMaxTokens = request.maxTokens ?? knownCap ?? DEFAULT_MAX_OUTPUT_TOKENS;
    const effectiveMaxTokens = knownCap === undefined ? requestedMaxTokens : Math.min(requestedMaxTokens, knownCap);
    // 잘랐으면 말한다. 종전에는 이 자름만 조용했다 — 사고 예산 자름은 이미 알리고 있었다.
    if (effectiveMaxTokens < requestedMaxTokens) {
      yield {
        type: "notice",
        detail: `max_tokens reduced ${requestedMaxTokens} -> ${effectiveMaxTokens}: model "${model}" caps output there`,
      };
    }
    const thinkingHeadroom = effectiveMaxTokens - ANTHROPIC_ANSWER_RESERVE_TOKENS;
    /*
     * `max` 는 숫자가 아니라 요구다 — "이 모델이 낼 수 있는 최대로" (사용자 지시).
     *
     * 화면의 Auto 가 이 값으로 온다. 이 엔진에서 최대는 `max_tokens` 에서 답 몫을 뺀 값이므로
     * 천장을 그대로 요구 예산으로 삼는다. 종전에는 Auto 도 고정 숫자(262144)를 보냈고 그것이
     * 모든 천장보다 커서 **우연히** 최대가 됐는데, 그때마다 아래 "줄였다" 안내가 떴다 —
     * 의도한 동작을 매 요청마다 교정으로 말하고 있었다.
     */
    const wantsModelMaximum = request.thinkingLevel === "max";
    const callerBudget = typeof request.thinkingBudget === "number" && request.thinkingBudget > 0 ? request.thinkingBudget : undefined;
    /*
     * `max` 여도 호출자가 준 예산은 **상한으로** 존중한다.
     *
     * 처음 `max` 를 넣을 때 이 값을 통째로 무시했고, 그 순간 `hooks.thinkMode.alwaysBudget` 이
     * 죽은 설정이 됐다 — 두 화면에서 고칠 수 있는데 1000 을 넣든 262144 를 넣든 나가는 값이
     * 같았다(실측). 이 회차에 지운 #9 와 같은 결함을 같은 회차에 다시 만든 것이다.
     *
     * 그래서 `max` 의 뜻을 "천장까지, 단 네가 정한 한도 안에서" 로 적는다. 기본값
     * (262144)은 어떤 모델의 천장보다도 크므로 "Auto = 모델 최대" 는 그대로 참이고, 낮춰 둔
     * 사용자에게는 그 숫자가 실제로 듣는다.
     */
    const requestedThinkingBudget = wantsModelMaximum
      ? (thinkingHeadroom > 0 ? Math.min(callerBudget ?? thinkingHeadroom, thinkingHeadroom) : undefined)
      : callerBudget;
    /** 상한이 실제로 물었는가 — 그때는 "모델 최대" 라고 말하면 거짓이다. */
    const cappedBySetting = wantsModelMaximum && callerBudget !== undefined && callerBudget < thinkingHeadroom;
    const thinkingBudget = requestedThinkingBudget === undefined
      ? undefined
      : thinkingHeadroom >= ANTHROPIC_MIN_THINKING_BUDGET
        ? Math.min(requestedThinkingBudget, thinkingHeadroom)
        : undefined;
    if (requestedThinkingBudget !== undefined && thinkingBudget === undefined) {
      yield {
        type: "notice",
        detail: `thinking disabled: max_tokens ${effectiveMaxTokens} leaves no room for Anthropic's ${ANTHROPIC_MIN_THINKING_BUDGET}-token minimum thinking budget. Raise generation.maxOutputTokens to use it.`,
      };
    } else if (wantsModelMaximum && thinkingBudget !== undefined) {
      /*
       * 줄인 것이 아니라 **요구대로 푼 것**이므로 그렇게 말한다. 다만 무엇이 한도였는지는
       * 갈린다 — 모델의 천장이거나, 사용자가 설정한 상한이거나. 둘을 같은 문장으로 말하면
       * 상한을 낮춰 둔 사용자가 "모델이 이만큼밖에 못 한다" 로 잘못 읽는다.
       */
      yield {
        type: "notice",
        detail: cappedBySetting
          ? `thinking budget set to ${thinkingBudget}, the ceiling from hooks.thinkMode.alwaysBudget (this model would allow ${thinkingHeadroom}). Raise that setting for more.`
          : `thinking budget set to this model's maximum ${thinkingBudget} (max_tokens ${effectiveMaxTokens} minus ${ANTHROPIC_ANSWER_RESERVE_TOKENS} reserved for the answer). Raise generation.maxOutputTokens for more.`,
      };
    } else if (requestedThinkingBudget !== undefined && thinkingBudget !== requestedThinkingBudget) {
      yield {
        type: "notice",
        detail: `thinking budget reduced ${requestedThinkingBudget} -> ${thinkingBudget} to stay under max_tokens ${effectiveMaxTokens} (Anthropic requires budget_tokens < max_tokens).`,
      };
    }
    if (thinkingBudget && useExtendedTtl) {
      const existing = headers["anthropic-beta"];
      headers["anthropic-beta"] = existing ? `${existing},interleaved-thinking-2025-05-14` : "interleaved-thinking-2025-05-14";
    } else if (thinkingBudget) {
      headers["anthropic-beta"] = "interleaved-thinking-2025-05-14";
    }
    const transport = await providerFetchStreaming(anthropicUrl(this.options.baseUrl, "messages"), {
      method: "POST",
      headers,
      body: JSON.stringify({
        model,
        // 아는 모델에서만 상한으로 자른 값. 모르는 모델에서는 사용자 설정 그대로다.
        max_tokens: effectiveMaxTokens,
        system: toAnthropicSystem(request.messages, this.options.promptCache, this.options.promptCacheTtl),
        messages: toAnthropicMessages(request.messages),
        tools: request.tools ? toAnthropicTools(request.tools) : undefined,
        // Plan 71 (I-1): forced tool choice. Anthropic forbids combining a forcing tool_choice with
        // extended thinking, so only send it when thinking is off and tools are present.
        ...(request.toolChoice && request.tools && request.tools.length > 0 && !thinkingBudget
          ? { tool_choice: toAnthropicToolChoice(request.toolChoice) }
          : {}),
        stream: true,
        ...(thinkingBudget ? { thinking: { type: "enabled", budget_tokens: thinkingBudget }, temperature: 1 } : {
          ...(isFiniteNumber(request.temperature) ? { temperature: request.temperature } : {}),
          ...(isFiniteNumber(request.topP) ? { top_p: request.topP } : {}),
          ...(isFiniteNumber(request.topK) ? { top_k: request.topK } : {}),
        }),
      }),
    }, { timeoutMs: this.options.timeoutMs, signal: request.abortSignal });
    const response = transport.response;
    if (!response.ok) { transport.dispose(); throw new Error(await providerErrorMessage("Anthropic message", response, this.options.timeoutMs, request.abortSignal)); }
    if (!response.body) { transport.dispose(); throw new Error("Anthropic message: empty response body"); }

    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    const parser = new SseParser();
    const idleTimeoutMs = Math.max(1, this.options.idleTimeoutMs || this.options.timeoutMs);
    let idleTimer: ReturnType<typeof setTimeout> | undefined;
    let timedOut = false;
    let upstreamAborted = false;
    const parseFailures = { count: 0 };
    // 파서가 낸 SSE 이벤트 순번(1부터). 파싱 실패 진단에 원문 대신 싣는다(Plan 167 F-10).
    let sseEventIndex = 0;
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

    const blocks = new Map<number, { type: "text" } | { type: "tool_use"; id: string; name: string; args: string } | { type: "thinking" }>();
    let usage: { input_tokens?: number; output_tokens?: number; cache_read_input_tokens?: number; cache_creation_input_tokens?: number } | undefined;
    let stopReason: string | undefined;
    let completedNaturally = false;
    // Plan 117 F-07: a genuinely complete Anthropic response ends with an explicit terminal signal —
    // a `message_stop` frame, or a `message_delta` carrying a `stop_reason`. A reader that hits EOF
    // (`done`) WITHOUT either of those means the connection dropped mid-response, but the code below
    // still set `completedNaturally = true`, so a truncated stream was reported as a successful
    // completion (mismatching the OpenAI-compatible provider's `[DONE]` requirement). Track it so a
    // marker-less EOF becomes a provider error instead of a silent partial success.
    const terminal = { seen: false };
    // Liveness heartbeat + runaway cap for output with no user-visible event while it streams
    // (tool-call argument JSON, extended thinking). See ProviderStreamEvent "activity".
    const liveness = { hiddenChars: 0, lastActivityAt: 0 };
    // 답한 모델은 message_start 한 번에만 온다. 한 번만 알린다 (73회차 R73-A).
    const servedModelReported = { seen: false };

    try {
      resetIdle();
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          // 디코더가 쥐고 있던 마지막 바이트(잘린 멀티바이트 문자)를 내보낸 뒤 파서를 비운다(F-10).
          const decoderTail = decoder.decode();
          const finalEvents = decoderTail ? [...parser.push(decoderTail), ...parser.flush()] : parser.flush();
          for (const event of finalEvents) {
            sseEventIndex++;
            yield* this.handleAnthropicEvent(event.data, blocks, (u) => { usage = { ...(usage ?? {}), ...u }; }, (r) => { stopReason = r; }, parseFailures, liveness, terminal, model, servedModelReported);
            if (parseFailures.count > MAX_PARSE_FAILURES) {
              throw new Error(`Anthropic stream: ${parseFailures.count} consecutive JSON parse failures (${sseParseFailureDetail(sseEventIndex, event.data)})`);
            }
          }
          // F-01 (Plan 119): a cancelled reader can settle with done:true instead of rejecting — only
          // treat this as a natural completion when neither the provider's own idle backstop nor an
          // upstream abort (runtime deadline or user Stop) was in flight; otherwise fall through to
          // the typed abort/timeout checks below instead of the F-07 terminal-marker check.
          if (!upstreamAborted && !timedOut) completedNaturally = true;
          break;
        }
        // Do NOT call resetIdle() here — SSE comment lines also cause reader.read() to return but
        // produce no real data. Resetting on every raw chunk means heartbeats prevent the idle
        // timeout from ever firing. resetIdle() is called below for each real SSE event.
        const chunk = decoder.decode(value, { stream: true });
        for (const event of parser.push(chunk)) {
          sseEventIndex++;
          resetIdle(); // SseParser never yields comment lines, so any event = real backend activity
          yield* this.handleAnthropicEvent(event.data, blocks, (u) => { usage = { ...(usage ?? {}), ...u }; }, (r) => { stopReason = r; }, parseFailures, liveness, terminal, model, servedModelReported);
          if (parseFailures.count > MAX_PARSE_FAILURES) {
            throw new Error(`Anthropic stream: ${parseFailures.count} consecutive JSON parse failures (${sseParseFailureDetail(sseEventIndex, event.data)})`);
          }
          if (liveness.hiddenChars > MAX_HIDDEN_STREAM_CHARS) {
            reader.cancel(new Error("hidden stream output cap exceeded")).catch(() => undefined);
            throw new Error(
              `Anthropic stream: accumulated ${liveness.hiddenChars} chars of tool-call arguments ` +
              `(limit ${MAX_HIDDEN_STREAM_CHARS}). The model appears stuck generating unbounded output; aborting this stream.`,
            );
          }
        }
      }
      if (timedOut) throw new Error(`Anthropic stream idle timed out after ${idleTimeoutMs}ms`);
      if (upstreamAborted && !completedNaturally) throw new Error("Anthropic stream aborted");
      // Plan 117 F-07: reader reached EOF but never saw a terminal marker (no message_stop, no
      // stop_reason) and was not aborted — the connection dropped mid-response. Text deltas already
      // yielded above are preserved in the runtime's buffer, but this is NOT a successful completion,
      // so surface it as a provider error (mirrors the OpenAI-compatible provider's [DONE] check).
      if (completedNaturally && !terminal.seen && !upstreamAborted) {
        throw new Error("Anthropic stream ended without a terminal marker (message_stop/stop_reason) — connection likely dropped mid-response; treating as an incomplete provider error.");
      }
    } catch (error) {
      if (timedOut) throw new Error(`Anthropic stream idle timed out after ${idleTimeoutMs}ms`);
      if (upstreamAborted && !completedNaturally) throw new Error("Anthropic stream aborted");
      throw error;
    } finally {
      if (idleTimer !== undefined) clearTimeout(idleTimer);
      request.abortSignal?.removeEventListener("abort", onAbort);
      // Same reasoning as the OpenAI-compatible provider (감사 P1-3): an exit
      // that is not a completed stream must close the upstream request, or a
      // steered turn leaves the model generating against a socket nobody reads.
      if (!completedNaturally) transport.abort();
      // §5.4: detach the transport's own upstream-abort binding now the body is fully consumed.
      transport.dispose();
    }

    for (const block of blocks.values()) {
      if (block.type === "thinking") continue;
      if (block.type === "tool_use") {
        let input: unknown;
        if (!block.args) {
          input = {};
        } else {
          try {
            input = JSON.parse(block.args);
          } catch {
            // Partial or malformed JSON from an interrupted/streaming response. Plan 122 RC-08:
            // surface a structured tool-call-error (not narration text) so the runtime accounts the
            // protocol failure instead of executing garbage or misreading it as a no-tool response.
            yield { type: "tool-call-error", reason: "invalid-json", toolName: block.name ?? "unknown", detail: "tool arguments were not valid JSON", toolCallId: block.id };
            continue;
          }
        }
        const normalized = normalizeProviderToolCall({ id: block.id, name: block.name, input });
        // Plan 167 F-08: input_json_delta 원문을 같은 필드에 기록만 한다 — Anthropic 재전송은 객체 input 이라 본문은 그대로다.
        if (normalized.ok) yield { type: "tool-call", toolCall: block.args ? attachRawArguments(normalized.toolCall, block.args) : normalized.toolCall };
        else yield { type: "tool-call-error", reason: normalized.reason, toolName: normalized.name, detail: normalized.message, toolCallId: block.id };
      }
    }
    if (usage) {
      yield {
        type: "usage",
        inputTokens: usage.input_tokens,
        outputTokens: usage.output_tokens,
        cacheReadTokens: usage.cache_read_input_tokens,
        cacheWriteTokens: usage.cache_creation_input_tokens,
      };
    }
    yield { type: "message-stop", reason: stopReason };
  }

  private *handleAnthropicEvent(
    data: string,
    blocks: Map<number, { type: "text" } | { type: "tool_use"; id: string; name: string; args: string } | { type: "thinking" }>,
    onUsage: (u: { input_tokens?: number; output_tokens?: number; cache_read_input_tokens?: number; cache_creation_input_tokens?: number }) => void,
    onStop: (reason: string | undefined) => void,
    parseFailures: { count: number },
    liveness: { hiddenChars: number; lastActivityAt: number },
    terminal: { seen: boolean },
    model: string,
    servedModelReported: { seen: boolean },
  ): Iterable<ProviderStreamEvent> {
    if (!data) return;
    let parsed: AnthropicStreamEvent | undefined;
    try { parsed = JSON.parse(data) as AnthropicStreamEvent; } catch { parseFailures.count++; return; }
    parseFailures.count = 0;
    if (!parsed?.type) return;
    if (parsed.type === "content_block_start" && typeof parsed.index === "number" && parsed.content_block) {
      const cb = parsed.content_block;
      if (cb.type === "text") blocks.set(parsed.index, { type: "text" });
      else if (cb.type === "thinking") blocks.set(parsed.index, { type: "thinking" });
      else if (cb.type === "tool_use" && cb.id && cb.name) {
        blocks.set(parsed.index, { type: "tool_use", id: cb.id, name: cb.name, args: "" });
      }
      return;
    }
    if (parsed.type === "content_block_delta" && typeof parsed.index === "number" && parsed.delta) {
      const block = blocks.get(parsed.index);
      if (block?.type === "thinking") {
        // Thinking content stays internal, but the stall watch must still see liveness — extended
        // thinking can run for minutes with no other event, which previously read as backend silence.
        if (Date.now() - liveness.lastActivityAt >= ACTIVITY_THROTTLE_MS) {
          liveness.lastActivityAt = Date.now();
          yield { type: "activity", detail: "thinking" };
        }
        return;
      }
      if (parsed.delta.type === "text_delta" && typeof parsed.delta.text === "string") {
        return yield { type: "text-delta", text: parsed.delta.text };
      }
      if (parsed.delta.type === "input_json_delta" && typeof parsed.delta.partial_json === "string" && block?.type === "tool_use") {
        block.args += parsed.delta.partial_json;
        liveness.hiddenChars += parsed.delta.partial_json.length;
        if (Date.now() - liveness.lastActivityAt >= ACTIVITY_THROTTLE_MS) {
          liveness.lastActivityAt = Date.now();
          yield { type: "activity", detail: "tool call arguments" };
        }
      }
      return;
    }
    if (parsed.type === "message_delta") {
      if (parsed.usage) onUsage(parsed.usage);
      // A stop_reason is itself a terminal signal (the model decided to stop), even if the explicit
      // message_stop frame is dropped by a compatible server — accept it so we don't over-report a
      // genuinely-complete response from a lenient backend as truncated.
      if (parsed.delta?.stop_reason) { onStop(parsed.delta.stop_reason); terminal.seen = true; }
      return;
    }
    if (parsed.type === "message_start") {
      if (parsed.message?.usage) onUsage(parsed.message.usage);
      /*
       * 답한 모델을 확인한다 (73회차 R73-A). OpenAI-compatible 쪽에서 llama.cpp 가 요청한
       * 이름을 무시하고 다른 모델로 답하는 것을 실측했고, 그때 두 provider **모두** 응답의
       * `model` 을 읽지 않고 있었다. 한쪽만 고치면 다음에 같은 일이 이쪽에서 난다.
       * 버전이 붙은 이름(claude-sonnet-4-6 → …-20250219)은 접두 규칙이 걸러 준다.
       */
      const mismatch = servedModelMismatch(model, parsed.message?.model);
      if (mismatch && !servedModelReported.seen) { servedModelReported.seen = true; yield { type: "notice", detail: mismatch }; }
    }
    if (parsed.type === "content_block_stop") {
      // Block boundary signal — no state change needed. We aggregate per-block content via
      // content_block_delta and finalize all blocks after stream end.
      return;
    }
    // message_stop confirms end-of-stream. stop_reason was already recorded by message_delta;
    // calling onStop(undefined) here would overwrite it, so we skip the call. Record the terminal
    // marker (Plan 117 F-07) so the caller can distinguish a real end from a dropped connection.
    if (parsed.type === "message_stop") { terminal.seen = true; return; }
  }

  private headers(): Record<string, string> {
    if (!this.options.credential) return {};
    if (this.options.credential.type === "bearer") return { authorization: `Bearer ${this.options.credential.value}`, "anthropic-beta": "oauth-2025-04-20" };
    return { "x-api-key": this.options.credential.value };
  }
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/** Plan 71 (I-1): map the abstract tool choice to Anthropic's `tool_choice` shape. */
function toAnthropicToolChoice(choice: ProviderToolChoice): { type: "auto" } | { type: "any" } | { type: "tool"; name: string } {
  if (choice === "auto") return { type: "auto" };
  if (choice === "required") return { type: "any" };
  return { type: "tool", name: choice.name };
}

/**
 * 이 모델의 출력 상한 — **아는 것만** 답한다. 모르면 `undefined`.
 *
 * 105회차에 구조를 뒤집었다. 종전에는 `opus-4`·`sonnet-4`·`haiku-4` 셋만 알고 **나머지를
 * 전부 4096 으로** 떨어뜨렸다. 그 폴백이 곧 미래의 모든 모델이라, 새 모델일수록 더 심하게
 * 깎였다 — 실측: `claude-opus-5`·`claude-sonnet-5` 는 출력이 4096 에서 잘리고 사고 예산은
 * 3072 가 됐다. 사용자가 지정한 262144 와 무관하게.
 *
 * 옛 모델은 **닫힌 집합**이다(더 나오지 않는다). 그러니 그쪽을 명시하고, 모르는 것은
 * "모른다" 로 둔다. 모를 때 무엇을 쓸지는 호출자가 정한다 — 여기서 추측한 숫자가
 * 사용자 설정을 이기는 것이 이 결함의 뿌리였다.
 */
function knownMaxOutputTokens(model: string): number | undefined {
  // Claude 3.5 / 3.7 세대. `claude-3-5-sonnet` 은 아래 3세대 규칙에도 걸리므로 먼저 본다.
  if (/claude-3-[57]-(?:sonnet|haiku)/i.test(model)) return 8192;
  if (/claude-3-(?:opus|sonnet|haiku)/i.test(model)) return 4096;
  if (/opus-4/i.test(model)) return 32000;
  if (/(?:sonnet|haiku)-4/i.test(model)) return 64000;
  return undefined;
}

interface AnthropicStreamEvent {
  type: string;
  index?: number;
  content_block?: { type: string; id?: string; name?: string };
  delta?: { type?: string; text?: string; partial_json?: string; stop_reason?: string };
  message?: { model?: string; usage?: { input_tokens?: number; output_tokens?: number; cache_read_input_tokens?: number; cache_creation_input_tokens?: number } };
  usage?: { input_tokens?: number; output_tokens?: number; cache_read_input_tokens?: number; cache_creation_input_tokens?: number };
}

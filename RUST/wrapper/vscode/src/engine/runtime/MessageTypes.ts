import type { ChatMessage, ProviderToolChoice, ImageAttachment } from "../../providers/types.js";
import type { WindowSource } from "./ContextBudgetPlanner.js";

export type RuntimeStopReason =
  | "final_answer"
  | "awaiting_permission"
  | "max_iterations"
  | "provider_error"
  | "tool_error"
  | "awaiting_input"
  | "aborted"
  | "steered"
  | "incomplete"
  | "empty_response"
  | "paused"
  /**
   * Plan 167 F-03: 송신 전 예산 게이트가 하한으로도 창을 넘는 요청을 보내지 않고 멈췄다(provider 호출 0). throw 가 아니라 종료 사유다 —
   * throw 하면 오류 문장이 `FailureKind` 의 overflow 정규식에 걸려 `context_overflow` 로 오분류된다. 화면 문구는 `describeRunStop`.
   */
  | "context_budget_exceeded";

export interface RuntimeUsage {
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
}

export interface RuntimeContinuation {
  kind: string;
  prompt: string;
  attempt: number;
  maxAttempts: number;
}

/**
 * Plan 119 (F-03): per-run diagnostic so a silent/empty/failed turn's cause is visible to hosts
 * instead of only a bare stopReason — which deadline stage (if any) aborted it, whether the provider
 * ever emitted anything, whether a protocol terminal marker was seen, and how many provider requests
 * this run actually made. Never includes endpoint/API key — only providerId/model/counts/kinds.
 */
export interface RuntimeAttemptDiagnostic {
  providerId: string;
  effectiveModel?: string;
  providerAttempts: number;
  firstProviderEventSeen: boolean;
  terminalMarkerSeen: boolean;
  deadlineStage?: "connect" | "first-token" | "mid-stream" | "wall";
  effectiveDeadlineMs?: number;
  // Plan 124 (R-05/V-07): context_overflow is preserved as its own kind rather than collapsed into
  // "provider" — the outer plan loop uses it to pause (retry-later) instead of blind-resending the same
  // oversized prompt after the runtime's bounded force-compact budget is already exhausted.
  // Plan 130 §12 (C-02): request_incompatible is preserved as its own kind (a deterministic request-shape
  // rejection such as forced tool_choice in thinking mode) so the plan loop pauses retry-later instead of
  // blind-retrying the same rejected request or relabeling it a generic provider hiccup.
  /** `thinking_only`: 모델이 사고만 흘리고 답을 내놓지 않았다 (105회차). `empty` 와 나누는
   * 이유는 처방이 다르기 때문이다 — 빈 응답은 다시 시도할 일이고, 이쪽은 **사고 단계를
   * 낮추거나 출력 상한을 올릴** 일이다. 하나로 묶으면 사용자가 무엇을 바꿔야 할지 모른다. */
  failureKind?: "timeout" | "network" | "provider" | "aborted" | "empty" | "no-tool" | "context_overflow" | "request_incompatible" | "thinking_only" | "context_budget_exceeded";
  /** Plan 123 F-06: count of malformed tool-call repair messages injected this run (one per distinct
   * fingerprint — see ConversationRuntime's `tool-call-error` handling). Lets `recordDriveRun` fold
   * real production repair counts into the drive ledger's `toolProtocolRepairs` bucket. */
  toolProtocolRepairs?: number;
  /** Plan 123 F-05: count of Smart Router candidate failovers this run (create/prepare/stream failures
   * that moved to an alternate candidate). Undefined/0 when Smart Router is disabled. Lets
   * `recordDriveRun` fold real router-failover recovery signals into `routerCandidates`. */
  routerCandidates?: number;
}

export interface RuntimeSummary {
  runId: string;
  stopReason: RuntimeStopReason;
  success: boolean;
  text: string;
  iterations?: number;
  usage?: RuntimeUsage;
  /** Plan 120 (invariant 13): semantic map/reduce token usage across every compaction attempt this
   * run, separate from main generation `usage` — "usage is not free". */
  compactionUsage?: { inputTokens: number; outputTokens: number };
  /** Plan 121 §3.9 fix: the provider-measured input token count of this run's LAST iteration — a
   * SNAPSHOT of end-of-run context size, distinct from cumulative `usage.inputTokens` (which sums
   * every iteration). Used by phase-boundary telemetry as a transcript-size proxy. Undefined when the
   * provider never reported usage. */
  lastInputTokens?: number;
  /** Continuation hints from stop hooks (e.g. incomplete todos). Callers can use these to queue a follow-up prompt. */
  continuationHints?: string[];
  /** Structured continuation state used to enforce hook-specific retry budgets across new runIds. */
  continuation?: RuntimeContinuation;
  /** Anthropic prompt cache cumulative stats (when settings.anthropic.promptCacheStatsEnabled). */
  promptCacheStats?: {
    requests: number;
    inputTokens: number;
    outputTokens: number;
    cacheReadTokens: number;
    cacheWriteTokens: number;
    cacheTokenRatio: number;
  };
  /** Plan 119 (F-03): structured diagnostic for this run's LAST attempt. */
  diagnostic?: RuntimeAttemptDiagnostic;
  /** Plan 124 (R-04/V-04): durable work evidence for THIS run — how many successful *mutating* tool
   * calls (write/edit/execute) it made, so a caller can tell "the run failed but DID change the
   * workspace" apart from "the run failed having done nothing". Zero when the run only read/searched. */
  successfulMutationCount?: number;
  /** Plan 124 (R-04/V-04): best-effort list of file paths a successful mutating tool touched this run
   * (from the tool input's `path`, when present). Advisory — bash edits and path-less mutations are not
   * captured. Undefined when nothing was captured. */
  mutatedFiles?: string[];
  /** Plan 124 (R-04/V-04): true when the run made ≥1 successful mutation but still ended non-success
   * (e.g. a write succeeded, then a summary-continuation/provider error overwrote the outcome). Callers
   * MUST NOT blind-retry such a run — the work already happened; re-running would redo it. */
  failureAfterWork?: boolean;
  /** Plan 124 (R-03/V-06): true when this run ended because a plan-decomposition one-shot tool call
   * (plan_decompose) succeeded and terminated the run (F-05). The run is success=true even with no final
   * text — the tool call was the terminal deliverable — so telemetry/hooks can tell this apart from a
   * silent empty_response failure. */
  terminalToolSuccess?: boolean;
  /** QA1029 CLI-BUG-003: true when the run ended `tool_error` because the model never called the
   * explicitly required tool (REQUIRED_TOOL_NOT_USED) — no tool ran or failed. Callers must not report
   * it as a failing tool, and must not blind-retry it without bound (the same request gets the same answer). */
  requiredToolNotUsed?: boolean;
}

export type RuntimeEvent =
  | { type: "text-delta"; timestamp: string; runId: string; text: string }
  /** 모델의 사고 (105회차). 답(`text-delta`)과 섞이지 않게 별도 타입으로 둔다 — 호스트가
   * 접어 두거나 흐리게 그릴 수 있어야 하고, 대화 이력에도 답으로 들어가면 안 된다. */
  | { type: "reasoning-delta"; timestamp: string; runId: string; text: string }
  | { type: "message-stop"; timestamp: string; runId: string; reason?: string }
  | { type: "usage"; timestamp: string; runId: string; usage: RuntimeUsage }
  | { type: "tool-call"; timestamp: string; runId: string; toolCallId: string; name: string; input: unknown }
  | { type: "tool-result"; timestamp: string; runId: string; toolCallId: string; name: string; result: unknown }
  /**
   * `policyDenied`: 실패가 아니라 **거부**였다 — `ToolExecutor` 가 단 표식 그대로(`"user-denied"` = 사람이 [거부], `"no-response"` = 승인 카드 무응답(시간 초과 — 거부 횟수에 세지 않는다),
   * `mode:…`/`tool-access:…` = 정책). 호스트가 거부를 "❌ 실패" 로 그리지 않게 싣는다 (종합 QA 2026-10-17, BUG-046).
   * `softBlock`: 실패 예산을 쓰지 않은 쓰기 신선도 거절(경로마다 실행당 첫 번째) — 읽거나 재시도하면 풀리는 안내다. 계획
   * 오케스트레이터는 이것을 "마지막 도구 실패" 로 세지 않는다 (종합 QA 2026-10-17, 1.6.48 회귀 · 검토 LOW-2).
   */
  | { type: "tool-error"; timestamp: string; runId: string; toolCallId: string; name: string; message: string; result?: unknown; policyDenied?: string; softBlock?: true }
  | { type: "permission-request"; timestamp: string; runId: string; requestId: string; tool: string; reason: string; critical?: boolean; /** 엔진이 "항상 허용" 을 기억할 수 없다고 한 요청 (W-2) — 카드가 그 단추를 숨긴다. */ cannotRemember?: boolean; input: unknown; /** bash: "이번 실행 동안 허용" 이 기억할 명령 종류. */ runScope?: string }
  /**
   * Plan 171 §4.6(선택 필드): `toolCallId` — 이 승인이 걸린 도구 호출, `decisionSource` — 누가 답했나(`user` = 사람이 실제로 답함,
   * `stored-rule` = 저장된 신뢰 규칙, `auto-policy` = `--yes` · 비대화 정책 · 자동 승인). 출처가 없으면 `auto-policy` 로 읽는다(거짓 사용자 결정 금지).
   */
  | { type: "permission-result"; timestamp: string; runId: string; requestId: string; tool: string; approved: boolean; reason: string; policyTags?: string[]; toolCallId?: string; decisionSource?: "user" | "stored-rule" | "auto-policy" }
  | { type: "user-question"; timestamp: string; runId: string; questionId: string; toolCallId: string; question: string; choices?: string[]; defaultAnswer?: string; input: unknown }
  | { type: "user-answer"; timestamp: string; runId: string; questionId: string; toolCallId: string; answered: boolean; reason: string }
  /** `maxAttempts`: 이 재시도의 분모 (2026-10-22 QA 후속, G-5(c)). 호스트가 문구를 파싱하지 않게 싣는다 — 선택 필드라 옛 소비자는 무시한다. */
  | { type: "retry"; timestamp: string; runId: string; attempt: number; message: string; maxAttempts?: number }
  | { type: "error"; timestamp: string; runId: string; message: string; fatal: boolean }
  /** `boundary`: 이 상태 사건이 표시하는 경계 — 지금은 끼어든 말을 대화에 넣은 순간(`"steering-injected"`)뿐이다 (review19 M-2). `updateKey` 와 달리 화면 갱신 방식에 영향이 없다. */
  | { type: "status"; timestamp: string; runId: string; message: string; updateKey?: string; boundary?: "steering-injected" }
  | { type: "session"; timestamp: string; runId: string; sessionId: string; action: "created" | "restored" | "compacted" | "exported" | "cleared" }
  | { type: "progress"; timestamp: string; runId: string; taskId?: string; stage: string; title?: string; status?: string; detail?: string; iteration?: number; percent?: number; continuationPrompt?: string; stopReason?: RuntimeStopReason }
  | { type: "recovery"; timestamp: string; runId: string; taskId?: string; tool?: string; errorSummary?: string }
  /**
   * `maxTokens` 는 압축 판단과 같은 창(`resolveWindow`)이다 — 네 호스트의 게이지 분모 (Plan 167 F-12).
   * `windowSource` 는 그 창의 출처, `windowState: "unknown"` 은 아무도 창을 말하지 않아 설정 상한을 쓴 경우다.
   */
  | { type: "contextWindow"; timestamp: string; runId: string; taskId?: string; status: string; estimatedTokens?: number; maxTokens?: number; windowSource?: WindowSource; windowState?: "known" | "unknown"; detail?: string }
  | { type: "promptDelivery"; timestamp: string; runId: string; taskId?: string; agentId: string; status: string; detail?: string }
  | { type: "failure"; timestamp: string; runId: string; taskId?: string; failure: { kind: string; message: string; source?: string; createdAt?: string } }
  | { type: "taskState"; timestamp: string; runId: string; itemType: string; id: string; action?: string; status?: string; detail?: string }
  | { type: "agentStatus"; timestamp: string; runId: string; agentId: string; status?: string; detail?: string }
  | { type: "laneEvent"; timestamp: string; runId: string; dedupKey: string; title?: string; kind?: string; status?: string; detail?: string; lane?: string }
  | { type: "userMessage"; timestamp: string; runId: string; message: string; title?: string; level?: "info" | "warning" | "error" }
  | { type: "goal"; timestamp: string; runId: string; goalId?: string; status: string; message: string; iteration?: number; maxIterations?: number; autoContinues?: number; maxAutoContinues?: number; tokenEstimateUsed?: number; tokenBudget?: number; objective?: string; pauseReason?: string; pendingReviewApproval?: boolean }
  | { type: "plan"; timestamp: string; runId: string; planId?: string; phaseId?: string; status: string; message: string; currentPhaseIndex?: number; phaseIndex?: number; phaseCount?: number; tokenEstimateUsed?: number; tokenBudget?: number; objective?: string; phases?: Array<{ index: number; status?: string; kind?: string; title?: string; id?: string; pendingReviewApproval?: boolean; budgetExhausted?: boolean; workEvidence?: boolean }>; graph?: { pendingDecision?: { question?: string; options?: string[] }; previousNode?: string; currentNode?: string }; updateRevision?: number; recovery?: { phaseId: string; actions: Array<"resume" | "approve" | "retry-phase">; retryNeedsConfirmation?: true } }
  | { type: "multi-edit"; timestamp: string; runId: string; multiEditId: string; status: string; objective: string; tasks: Array<{ id: string; title: string; agentId?: string; category: string; writeScope: string[]; status: string }>; message: string }
  | { type: "undo"; timestamp: string; runId: string; checkpointId: string; action: "undo" | "redo" | "dry-run" | "clear"; status: "started" | "completed" | "blocked" | "failed"; filesChanged?: number; conflicts?: string[]; message: string }
  | { type: "workflow-update"; timestamp: string; runId: string; workflowId: string; kind: string; status: string; currentStage: string; stages: Array<{ name: string; status: string }>; evidenceCount: number; errorMessage?: string }
  /**
   * GUI_Plan 46 S5 — one named step *inside* a unit of work.
   *
   * ## 로그 계약
   *
   * Purely observational. Emitting one must never change what the surrounding code does, and it is
   * only persisted when `logging.execution.level` is `trace` (`ExecutionLogStore.mapRuntimeEvent`).
   * Renderers ignore it: every consumer switch in this repo has a `default` arm or falls through, so
   * an unhandled `trace-step` is a no-op on screen rather than a broken frame.
   *
   * `detail` is a **summary the caller composed**, never a raw argument or result. GUI_Plan 46 §2 D-6
   * puts the boundary here rather than in the redactor: the code that builds the string is the code
   * that knows which parts are file contents, prompts, or credentials.
   */
  | {
    type: "trace-step";
    timestamp: string;
    runId: string;
    toolCallId?: string;
    name: string;
    fn: string;
    status?: string;
    detail?: string;
    durationMs?: number;
    /**
     * What kind of unit this step belongs to (GUI_Plan 46 S6/S7/S8).
     *
     * Decides the log `kind` and the level required to persist it. A tool's internal steps are
     * `trace` volume; a provider attempt, an MCP call, or a background job is a *boundary* between
     * subsystems and belongs at `detail` — those are what "which subsystem did the run actually
     * talk to, and how long did it take" is answered from.
     */
    category?: "tool" | "provider" | "mcp" | "job";
  };

export interface ConversationRunRequest {
  prompt: string;
  /** 이 실행의 반복 상한을 설정보다 더 낮춘다 — CLI 가 `--max-iterations` 의 남은 몫을 준다 (2026-11-04 QA BUG-032). */
  maxIterations?: number;
  /**
   * 이 프롬프트에 따라붙는 이미지 (GUI_Plan 52 B-3). **참조만** — 바이트는 없다.
   *
   * 호스트가 이미 준비해 둔 작업공간 파일을 가리킨다. 런타임은 전송 직전에만 그 바이트를
   * 읽으므로(`hydrateImages`), 이 요청 객체도 세션도 base64 를 담지 않는다.
   *
   * 프롬프트 본문의 `### 이미지: <경로>` 블록을 **대체하지 않고 더한다.** 그 블록은
   * 그림을 못 보는 모델에게도 쓸모가 있고(`read_media_file` 로 읽는다), 시각 입력이 꺼진
   * 뒤에도 그대로 남아 동작이 조용히 줄지 않게 한다.
   */
  promptImages?: ImageAttachment[];
  /**
   * Plan 171 리뷰 H-1: `prompt` 안에서 사용자가 **친** 글의 범위(UTF-16, 끝 제외) — 호스트가 첨부 블록을 붙였을 때만 넘긴다. 저널의 규칙 추출 ·
   * 사용자 요청 기록만 이 범위를 쓴다(첨부 본문은 사용자 발화가 아니다). 요청 본문 · 세션에는 실리지 않는다. 없으면 결정적 폴백(첨부 머리).
   */
  promptTypedSpan?: { start: number; end: number };
  messages?: ChatMessage[];
  sessionId?: string;
  abortSignal?: AbortSignal;
  /** Structured state from the previous run when this request is an automatic continuation. */
  continuation?: RuntimeContinuation;
  // Per-request model override. When unset, the provider falls back to its default model.
  // Plumbed from the webview model selector so users get the model they just picked even
  // before the settings save/refresh round-trip completes.
  model?: string;
  /**
   * Plan 71 (I-1): force tool calling for the FIRST provider iteration of this run (subsequent
   * iterations revert to auto so the model can still produce a final answer). Used by the plan
   * decompose turn (force plan_decompose) and program-phase execution (force a real tool call) so
   * narration-only models are pushed to act. Providers that ignore tool_choice fall back to auto.
   */
  toolChoice?: ProviderToolChoice;
  /**
   * plan-execute 의 한 라운드(= 계획 단계 하나의 `step()`)가 run() 호출들 사이에서 함께 세는 수 (2026-10-21, 사용자 요청 —
   * "라운드당 반복 · 도구 호출 회수로 적용").
   *
   * 한도의 단위가 run() 한 번이라, 같은 단계 안에서 run() 을 다시 부르면(반복 예산 연장 · no-tool 재시도 · 이어 쓰기) 도구
   * 이름별 호출 수 · 실패 예산 · 화면의 `iteration N` 이 0 으로 되돌아갔다. 실측: maxGlobCallsPerRun=5 인데 한 단계에서
   * glob 20회(5 × 4 런). 수명은 런타임이 아니라 요청(=`step()`)이 정한다 — 그래서 런타임 옵션이 아니라 여기에 싣는다.
   * 없으면 run() 은 종전과 완전히 같다(일반 채팅 · CLI · /goal · 하위 에이전트).
   */
  roundCounters?: RoundCounters;
  /**
   * Plan 171 §6.3 재개 사건 1: 호스트가 대화를 열거나 바꾼 뒤의 첫 run 이다(VSIX · 데스크톱의 대화 목록). 저널이 켜져 있으면 이 클라이언트가
   * 받지 않은 최신 체크포인트를 한 번 넣는다. 없으면(기본) 아무 일도 없다.
   */
  resume?: boolean;
}

/**
 * `ConversationRunRequest.roundCounters` 의 모양. Map 은 참조로 함께 쓰고, 수(스칼라)는 run() 이 시작할 때 읽고 끝날 때 되쓴다.
 * 라운드에 들어가지 **않는** 것(런 지역 유지): 같은 입력 반복 감지 · 성공 결과 재생 캐시(낡은 결과 위험) · 복구 예산 ·
 * 권한 거부 수 · 쓰기 신선도 거절 수 · provider 재시도 · 반복 상한(`while (iteration < maxIterations)` — 총량은
 * `phaseIterationCeiling` 이 막는다).
 */
export interface RoundCounters {
  /** 도구 이름별 호출 수 — `runtime.max*CallsPerRun` 상한이 이 수를 본다. */
  toolCallCountByName: Map<string, number>;
  /** 도구 이름별 실패 수(같은 이름의 성공이 지운다) — `MAX_TOOL_FAILURES_PER_NAME`. */
  toolFailureCountByName: Map<string, number>;
  /** test/build 실패 누적 — `MAX_TEST_BUILD_FAILURE_TOTAL`. 편집 뒤 test/build 통과(진전)가 0 으로 되돌린다 (2026-10-30). */
  testBuildFailureTotal: number;
  /** test/build 실패의 단계 절대 수 — `MAX_TEST_BUILD_FAILURE_ABSOLUTE`. 진전이 되돌리지 않는다 (2026-10-30). */
  testBuildFailureAbsolute: number;
  /** 성공 없이 이어진 도구 실패 — `MAX_CONSECUTIVE_TOOL_FAILURES`. */
  consecutiveToolFailures: number;
  /** 이 라운드의 앞선 run() 들이 쓴 반복 수 — 표시(`iteration N`)만 이어 가고, 반복 상한은 런 지역이다. */
  iterationsBefore: number;
}

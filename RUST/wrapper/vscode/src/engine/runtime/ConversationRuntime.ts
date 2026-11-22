/** 로그 계약: 새 메모리/저장소 계측은 코드·건수·소요만 metrics에 기록한다. 실행 로그는 호스트의 기존 detail/trace·마스킹 통로를 사용하며 선택적 계측 실패는 실행 흐름에 영향을 주지 않는다. */
import { activeProfile, DEFAULT_RUNTIME_ITERATION_DELAY_MS, MAX_RUNTIME_ITERATION_DELAY_MS, type ConnectSettings } from "../../config/schema.js";
import type { ChatMessage, ILLMProvider, ProviderStreamEvent, ProviderToolChoice } from "../../providers/types.js";
import { isRouterFailoverSource } from "../../providers/SmartRoutingProvider.js";
import { cutAtTextToolCallMarkup } from "../../providers/toolCallBridge.js";
// GUI_Plan 46 S6 — 이 파일은 provider 시도 경계를 로그에 남긴다(모델·시도·소요·결과만,
// 프롬프트/응답 본문 제외). 계약은 ExecutionTrace.ts 헤더 참조.
// Plan 167 F-03 — 송신 전 예산 게이트의 판정을 반복마다 한 줄 `pre-send-gate`(provider 범주 → `detail` 레벨에서 영속)로 남긴다:
// 판정 종류 · 거친 단계 · 창 · 하한/상한 · 근거 · max_tokens 숫자만(프롬프트 원문 · 경로 · 키 없음). 창을 모르면(게이트가 종전 그대로
// 보낼 때) 남기지 않는다. 계측 실패는 traceStep 이 삼킨다 — 실행에 무해하다.
// Plan 167 F-02 — 압축마다 `compaction-metrics`(provider 범주 → `detail` 레벨에서 영속): 압축 경로·회수 토큰·직후 요청의
// 서버 prompt 토큰(서버가 주지 않으면 생략)만. F-04 의 보정 표본은 로그가 아니라 `token-calibration.json` 에 숫자로만 남는다.
// Plan 167 F-15 — 도구 호출 턴의 사고를 run 메모리에만 보관해 provider 요청에 넘긴다. 계측 없음 — 사고 글은 로그 · 세션 · 압축 입력 어디에도 남지 않는다.
// Plan 167 리뷰 수정(2026-10-23) — `pre-send-gate` 의 steps 에 `compact-skipped`(진척 없던 게이트 압축을 같은 크기에서 다시 하지 않음, M-8)가
// 더해진다. run 중 overflow 로 더 작은 창을 배우면 `contextWindow` 사건을 한 번 더 낸다(L-3, 숫자 · 출처만). 출력 예약 거절 뒤 재전송(M-1)은
// `recovery` 사건 한 줄(숫자만). 새 영속 기록 없음 — 실패해도 무해하다.
// Plan 168 §10 — 원장 sync 가 건너뛰면(사유마다 run 당 1회) `context-store`/`ledger-sync`(provider 범주 → `detail` 레벨에서 영속):
// 사유 코드 · 원장 지연 수만. 버전 충돌(lease 우회 탐지)은 status `warn`, 그 밖은 `skipped`. 상태 문구는 `status`(updateKey
// `context-store`)로 화면에 간다. 저장소 실패는 run 을 멈추지 않는다.
import { traceStep } from "./ExecutionTrace.js";
import { findDuplicateReads } from "./DuplicateReadShadow.js";
import type { HookExecutor } from "../hooks/HookExecutor.js";
import type { OtelWrapper } from "../../telemetry/otel/OtelWrapper.js";
import type { ToolExecutor } from "../tools/ToolExecutor.js";
import type { ToolRegistry } from "../tools/ToolRegistry.js";
import type { AppliedSkill } from "../../skills/RuntimeSkillCatalog.js";
import { buildAppliedSkillContext, isAppliedSkillContextMessage } from "./AppliedSkillContext.js";
import { effectivePonytailMode, isPonytailCodingRun, ponytailInstructions, ponytailInvocation } from "../../skills/PonytailAddon.js";
import type { ToolRunPurpose, ToolSpec } from "../tools/specs.js";
import { isMutatingPermission } from "../tools/specs.js";
import { providerVisibleSpecs } from "../tools/ToolVisibilityPolicy.js";
import { CONTEXT_STORE_TOOLS_SYSTEM_SENTENCE, envelopeGenerationOf } from "../tools/impls/contextStoreTools.js";
import type { ConversationRunRequest, RoundCounters, RuntimeAttemptDiagnostic, RuntimeEvent, RuntimeStopReason, RuntimeSummary, RuntimeUsage } from "./MessageTypes.js";
import type { SessionRecord } from "./Session.js";
import { createId } from "./AtomicFile.js";
import { runContextPreflight, type CompactionJournalPort } from "./ContextPreflight.js";
import { blockCompactionPortFor, renderedBlockIds, type BlockCompactionPort } from "./BlockCompactor.js";
import { classifyFailure, isServerUnreachable, type ClassifiedFailure } from "./FailureKind.js";
import { clearEstimateCache, estimateTokens } from "./ContextPreflight.js";
import { computeBudget, estimateMessagesWeight, estimateTextWeight, MIN_ANSWER_TOKENS, resolveWindow } from "./ContextBudgetPlanner.js";
import { estimateWithCalibration, familyFromCounts, lowerBoundFromCounts, parseOverflowTokenCounts, scriptCounts, type CalibratedEstimate } from "./TokenCalibration.js";
import { decidePreSend, formatBudgetExceeded, type PreSendVerdict } from "./PreSendBudgetGate.js";
import { toOpenAiMessages } from "../../providers/MessageAdapter.js";
import { toOpenAiTools } from "../../providers/toolMapping.js";
import type { HookInjectItem } from "../hooks/types.js";
import { calibrationKeyDigest, type TokenCalibrationStore } from "./TokenCalibrationStore.js";
import { hydrateImages, withheldImages } from "./imageHydration.js";
import { decideVisionInput, imageRejectionReason, retryWithoutImagesWorthTrying } from "../../providers/visionInput.js";
import { MEDIA_MAX_BYTES } from "../tools/impls/filesystemExtras.js";
import { managedDataDirFor, readManagedFile, resolveReadablePath } from "../tools/impls/workspacePathGuard.js";
import { ContextWindowRegistry, parseContextOverflowLimit, providerConfigDigest, type WindowKey } from "./ContextWindowRegistry.js";
import { serverCountSanityRange, type ServerCapabilityProbe } from "../../providers/ServerCapabilityProbe.js";
import { formatCompactionResult } from "./ContextCompactor.js";
import { recoveryRecipeForFailure } from "./RecoveryRecipes.js";
import { RetryPolicy } from "./RetryPolicy.js";
import { UsageLedger } from "./UsageLedger.js";
import { PromptCacheStats } from "../../providers/PromptCacheStats.js";
import { buildMultiEditSystemPrompt, MULTI_EDIT_SYSTEM_MARKER } from "./MultiEditPrompt.js";
import { classifyBashCommand } from "../tools/impls/Bash/BashValidation.js";
import { HOOK_CONTEXT_MARKER, isHookContextMessage, isResumeSnapshotMessage } from "./HookContextMarker.js";
import { compactionJournalOptions, RunJournal } from "../contextStore/EventJournalRecorder.js";
import type { EventJournal, SnapshotRenderMeta } from "../contextStore/EventJournal.js";
import { journalDegradedMessage, RESUME_SNAPSHOT_DEFAULT_BYTES, resumeLoadedNotice, resumeSnapshotMessageContent } from "../contextStore/ResumeSnapshotText.js";
import { buildTurnRecall, markRecallOffered, markRecallSent, type RecallItem } from "../contextStore/TurnRecall.js";
import { isRealUserTurn, markSyntheticTurn } from "./SyntheticTurn.js";
import { stableStringify } from "./StableStringify.js";
// Plan 168 — 컨텍스트 저장소 원장. 상태 사건(`updateKey: "context-store"`)으로 가용성 변화 · 원장 건너뛰기 · 압축 강등 · 원장 지연을 알린다
// (원문 · 경로 없이 사유 코드 · 수만). 실행 로그에는 새로 쓰지 않는다. 저장소 실패는 run 을 멈추지 않는다 — 삼키고 다음 sync 가 따라잡는다.
import type { ContextStoreHandle } from "../contextStore/ContextStoreHost.js";
import { recordContextMetric } from "../contextStore/ContextMetrics.js";
import { RequestMemorySampler } from "./RequestMemorySampler.js";
import type { SummaryRequestAttempt } from "./SummaryRequestMetrics.js";
import { readReasoningEcho, mergeReasoningEcho } from "./ReasoningEcho.js";
import { recordCompactionReread } from "../contextStore/FileFactTracking.js";
import { ledgerLagMessage, ledgerSkippedMessage } from "../contextStore/ContextStoreHost.js";
import { ledgerCandidates, UNAVAILABLE_LEDGER, type MessageLedgerPort, type SyncResult } from "../contextStore/MessageLedger.js";
import { resolve as resolvePath } from "node:path";

export interface ConversationRuntimeOptions {
  provider: ILLMProvider;
  tools: ToolRegistry;
  toolExecutor: ToolExecutor;
  settings: ConnectSettings;
  session?: SessionRecord;
  telemetry?: OtelWrapper;
  hookExecutor?: HookExecutor;
  /** Plan 69: run kind, forwarded to userPromptSubmit/stop hook contexts so Second Brain can skip
   * orchestration-internal runs (plan-decomposition/plan-phase). Defaults to interactive behavior. */
  runPurpose?: ToolRunPurpose;
  /**
   * Which room the message was typed in (GUI_Plan 48 §4.4).
   *
   * Selects the behaviour contract only — the tool registry, provider and
   * permission model are identical either way. Absent means `"code"`, which is
   * what every caller before the Home surface got.
   */
  surface?: RuntimeSurface;
  /**
   * RUN · AUTO 프롬프트가 "되돌리는 길" 로 말할 이름 (종합 QA 2026-10-17, X2).
   *
   * 없으면 `/undo` — CLI · VS Code 는 그 명령을 실행하므로 참이고, 프롬프트가 글자 하나 다르지 않다. 데스크톱은 `/undo` 를
   * 실행하지 않고 결과 카드의 단추로 되돌리므로 그 이름을 넘긴다. 모델이 이 문장을 사용자에게 옮겨도 동작하는 길이어야 한다.
   */
  undoAffordance?: string;
  /**
   * 호스트 화면의 언어 (종합 QA 2026-10-17, P2-8 후속). `outputLanguage` 와 `language` 가 **둘 다** `auto` 일 때만 응답 언어 지시에
   * 쓴다. 데스크톱의 화면 언어는 `language` 키가 아니라 `locale` 이라, 이것 없이는 영어 화면 + `language=auto` 에서 지시가 없었다.
   * 데스크톱만 넘긴다 — 없으면 예전과 같다(CLI · VS Code).
   */
  hostLanguage?: "ko" | "en";
  /**
   * 이 런에 적용할 스킬 (GUI_Plan 51 §4.3.1).
   *
   * 이미 해석된 snapshot이다 — 호스트가 카탈로그에서 opaque ID를 풀어 만들었고, 본문은
   * 로더가 16KB에서 자른 텍스트다. 런타임은 파일을 읽지 않는다.
   *
   * 없으면 아무것도 더하지 않는다. 이 옵션이 생기기 전 모든 호출자가 받던 메시지 배열이
   * **바이트 단위로 그대로**라는 뜻이고, 그것이 CLI·VSIX·Cowork에 대한 보증이다.
   */
  appliedSkill?: AppliedSkill;
  /** Plan 121 §3.4/§3.5: adaptive context-window registry. When present, the runtime consults a
   * learned window bound to size proactive compaction and LEARNS a new bound from a context_overflow
   * error that carries a numeric limit. Absent = declared-window behavior (unchanged). */
  contextWindowRegistry?: ContextWindowRegistry;
  /** Plan 167 F-05: server measurement probe (`createRuntimeEnvironment` builds it only when
   * `contextWindow.serverProbe` is on and a workspace keys the cache). Consulted once at run start; a
   * reported window sizes compaction (`server-reported`). Absent = no extra requests, behavior unchanged. */
  serverCapabilityProbe?: ServerCapabilityProbe;
  /** Plan 167 F-04: token calibration (`.connect-code/token-calibration.json`, `createRuntimeEnvironment` builds it when a
   * workspace keys the file). Each completed provider response with `usage` adds a sample; compaction start conditions
   * (F-02) read it. Absent = no samples, the per-script lower formula. Request bodies are unchanged either way. */
  tokenCalibrationStore?: TokenCalibrationStore;
  /** Plan 132 (TRAP-4): test-only seam for the iteration pacing wait. Production assembly never
   * passes this — `createRuntimeEnvironment` leaves it undefined and the runtime uses the same
   * abort-aware `sleep` the rate-limit backoff uses. Injecting it lets the regression tests assert
   * call count/arguments deterministically instead of measuring the wall clock, which §6.1 forbids.
   * It replaces only the `(ms, signal)` wait contract; the gate's own conditions are unchanged. */
  iterationDelayWaiter?: (ms: number, signal?: AbortSignal) => Promise<void>;
  /**
   * 멈춘(`aborted`) · 모델 서버 오류(`provider_error`)로 끝난 실행이 이미 받은 답을 기록에 남긴다 (종합 QA 2026-10-17, P2-6).
   *
   * 데스크톱은 중단한 답을 화면에 남기는데, 대화를 다시 열면 그 답이 없었다 — 아래 저장 갈래가 두 경우의 부분 답을 넣지
   * 않았기 때문이다. 넣을 때는 `interrupted: true` 를 달아 화면이 "중단됨" 으로 그린다. 없으면 예전과 같다 — CLI · VS Code 는
   * 넘기지 않으므로 저장되는 대화가 한 글자도 다르지 않다.
   */
  keepInterruptedReply?: boolean;
  /**
   * plan-phase 런타임만: 단계 상한으로 줄이기 **전**의 사용자 `runtime.maxIterations` (종합 QA 2026-10-17, 1.6.48 회귀 측정 qa-b).
   *
   * 이 런타임의 `settings.runtime.maxIterations` 는 `min(runtime.maxIterations, plan.phaseMaxIterations)` 로 줄어 있어 원래 값을
   * 알 수 없다. `PlanOrchestrator` 가 반복 예산 연장의 총량(처음 런 + 연장 런 반복 합)을 이 값 안에 두는 데 쓴다. 런 자체의
   * 동작은 바꾸지 않는다. 없으면(다른 런 · 시험의 가짜) 연장은 종전대로 횟수 상한만 본다.
   */
  phaseIterationCeiling?: number;
  /**
   * Plan 168: 컨텍스트 저장소 손잡이 — `contextStore.enabled` 일 때만 `createRuntimeEnvironment` 가 넘긴다. 있으면 run 시작 · 압축 전후 ·
   * run 종료에 원장 sync(§8.3)를 한다. 없으면(기본) 아무것도 하지 않고 동작이 수정 전과 같다(Plan 166 D-14).
   */
  contextStore?: ContextStoreHandle;
  /**
   * Plan 171 §7 구독 (a): run 의 `emit` 이 `onEvent` 옆에서 부르는 추가 관찰자. 예외는 삼킨다. 없으면(기본) 아무 일도 하지 않는다.
   */
  eventObservers?: Array<(event: RuntimeEvent) => void>;
}

const MAX_TOOL_LOOP_RECOVERIES = 2;
const MAX_TOOL_FINGERPRINT_ENTRIES = 1000;
/** Plan 167 F-15: run 메모리에 두는 도구 호출 턴 사고의 상한 — 한 턴의 글자 수 · 기억하는 턴 수(오래된 것부터 버린다). */
const MAX_ECHO_REASONING_CHARS = 64_000;
const MAX_ECHO_REASONING_TURNS = 64;
// R-01: Response-text loop detection constants.
const MAX_RESPONSE_LOOP_STREAK = 2;       // consecutive similar-prefix iterations before action
const MAX_RESPONSE_LOOP_RECOVERIES = 2;   // recovery hints injected before hard abort
const RESPONSE_LOOP_PREFIX_LEN = 300;     // chars of each iteration's text to fingerprint
const RESPONSE_LOOP_MATCH_MIN = 100;      // long absolute common prefix (paraphrase/elaboration loop)
const RESPONSE_LOOP_EXACT_MIN = 16;       // shorter preamble counts as a loop when near-identical (90%+) — catches a ~47-char "I'll analyze the structure" repeated every iteration that the 100-char gate misses
const MAX_TOOL_FAILURES_PER_NAME = 3;
// Plan 92 (F-2): a test/build command (pytest/tsc/npm test …) that RAN and exited non-zero is the
// fix loop's feedback signal, not a tool malfunction. The strict budgets (one recovery per
// fingerprint, MAX_TOOL_FAILURES_PER_NAME) ended the whole turn the second time the same pytest
// command failed — punishing exactly the re-run the fix loop requires. Such failures get this
// larger (still bounded) per-fingerprint budget instead and stay out of the per-name count.
const MAX_TEST_BUILD_FAILURE_RECOVERIES = 5;
// Plan 129 (R-01): a cumulative cap on test/build FAILURES across a run, independent of command
// fingerprint. MAX_TEST_BUILD_FAILURE_RECOVERIES is enforced per-fingerprint and the test/build
// exemption keeps these failures out of the per-name count, so a fix loop that varies the command tail
// each turn (`…-First 30` → `…-First 20` → `…Select-String`) reset the per-fingerprint budget every
// time and only stopped at the loose bash:40 name-call cap (a reported run repeated edit→build 32×).
// This bounds the whole edit→build→edit→build thrash regardless of how the command is spelled — high
// enough that a genuine multi-round fix loop still converges (Plan 92/126's exemption is preserved).
const MAX_TEST_BUILD_FAILURE_TOTAL = 15;
// 2026-10-30 (사용자 보고): MAX_TEST_BUILD_FAILURE_TOTAL 은 이제 "마지막 진전 이후" 의 수다 — 편집(성공한 변경) 뒤 test/build
// 명령이 실제로 통과하면 0 으로 돌아간다. 그 전에는 한 번도 0 으로 돌아가지 않아, 시험 묶음을 하나씩 고쳐 통과시키며 수렴하던
// 1시간 40분짜리 단계가 누적 16번째 실패(4 · 4 · 3 · 3 · 2, 사이마다 통과)에서 멈췄다. 진전이 되돌리지 않는 이 둘째 수가
// 고치기 → 깨기를 끝없이 되풀이하는 단계를 막는다. plan-execute 에서는 한 라운드(단계 step() 하나, RoundCounters)의 수다.
const MAX_TEST_BUILD_FAILURE_ABSOLUTE = 60;
// Plan 129 (R-03): a cross-tool consecutive-failure ceiling. The per-name (MAX_TOOL_FAILURES_PER_NAME)
// and per-fingerprint budgets are each scoped to ONE tool/command, so a loop that fails across DIFFERENT
// tool names (bash → read_file → glob → bash …) can stay under every one while making no progress. This
// resets on ANY tool success, so a healthy fix loop (edit succeeds, then build fails) never approaches
// it — only a genuine no-progress streak of this many failures with zero successful steps between trips
// it. Higher than the per-name/per-fingerprint caps so it never pre-empts them; a last-resort backstop.
const MAX_CONSECUTIVE_TOOL_FAILURES = 20;
/**
 * 끼어든 말(steer)을 대화에 넣는 순간의 상태 사건 표시 (2026-10-22 QA 후속, G-5(a) · D-BUG-003). `drainSteer` 는 provider 사건 종류와
 * 상관없이 돌므로, 호스트가 "받은 뒤 첫 글 조각" 으로 자리를 짐작하면 틀린다 — 이 사건이 정확한 경계다. 데스크톱은
 * `run.queue.updated(applied)` 로 옮긴다.
 *
 * `updateKey` 가 아니라 **별도 필드**(`boundary`)다 (review19 M-2). `updateKey` 는 "같은 키의 다음 사건이 이것을 대신한다" 는 뜻이라
 * CLI TTY 가 제자리 갱신 줄로 그려 앞뒤 상태 줄과 이어 붙였고, VS Code 웹뷰는 다음 사건에서 그 카드를 지웠다.
 */
export const STEERING_INJECTED_BOUNDARY = "steering-injected";
// Loop guard (block-repeat): some tools return ok:true with `{ blocked: true, reason }` (e.g.
// multi_agent / delegate_task preflight blocks) so the call "succeeds" and bypasses every failure
// detector below. If the SAME tool is blocked for the SAME reason this many times, the model is
// stuck re-attempting a blocked action (e.g. multi_agent → empty-head → multi_agent …); stop the run
// with an actionable message so it changes strategy instead of looping.
const MAX_SAME_TOOL_BLOCK_REPEATS = 3;

/*
 * 권한 정책 거부의 상한 (2026-08-23, 7회차 평가 W-3).
 *
 * 이 부류는 도구를 갈아타도 결과가 같다 — 설정이 막고 있기 때문이다. 세 번이면
 * 모델이 "다른 도구로 우회"를 시도했고 전부 같은 벽에 부딪혔다는 뜻이다.
 */
const MAX_PERMISSION_DENIALS = 3;
// C-03: Cap context-overflow forced-compaction recoveries per run. Without this, a provider that
// keeps returning "prompt too long" causes an unbounded compact→retry loop when compaction cannot
// shrink the payload further (e.g. a single oversized message).
const MAX_OVERFLOW_RECOVERIES = 3;
/** OpenAICompatProvider 가 [DONE] 없이 끝난 스트림에 붙이는 문장 (GUI_Plan 53 §5). 출력 없이 끊긴 경우만 문맥 압박으로 본다. */
const PREFILL_ABORT_RE = /closed connection before \[DONE\] marker \(backend may have aborted request during prefill\)/;
/** After a prefill disconnect, compact toward this fraction of the refused size (the server gave no number). */
const PREFILL_RETRY_FRACTION = 0.6;
/** Plan 167 리뷰 L-7: output-cap 상태를 다시 내는 변화량 — max(512, 직전 알린 값의 10%). 그보다 작은 흔들림은 같은 사실이다. */
const OUTPUT_CAP_REANNOUNCE_MIN_TOKENS = 512;
const OUTPUT_CAP_REANNOUNCE_RATIO = 0.1;
/** Plan 167 리뷰 M-6: `OpenAICompatProvider` 가 사고 재전송(F-15) 때 내는 `activity` 의 고정 문장. 바뀌면 이 정규식도 함께 바꾼다. */
const REASONING_ECHO_ACTIVITY_RE = /reasoning echo retry/i;
/** Plan 167 리뷰 M-1: 출력 예약이 원인인 거절 뒤 재전송의 `max_tokens` 최소값 — 이보다 작으면 입력 자체가 문제라 압축 갈래로 간다. */
const COMPLETION_RETRY_MIN_TOKENS = MIN_ANSWER_TOKENS;

/** The smaller of two optional token bounds; undefined only when both are. */
function smallerBound(a: number | undefined, b: number | undefined): number | undefined {
  if (a === undefined) return b;
  if (b === undefined) return a;
  return Math.min(a, b);
}
// Second Brain capture summary: bound the one-shot summarizer so it cannot hang post-run teardown.
const BRAIN_SUMMARY_TIMEOUT_MS = 30000;
const BRAIN_SUMMARY_INPUT_CAP = 12000;
// L-02: Name-level call guard — caps how many times any single tool name can be called in total
// across a run, regardless of fingerprint variation. Prevents micro-variation loop evasion.
// File-writing tools (write_file, edit_file, patch_file) and bash have high limits because
// sub-agents legitimately write dozens of files or run many build/test commands in one run.
// Lookup/search tools that loop without real progress get a tighter bound.
/* export 는 시험을 위해서다 — 이 표의 값과 `RuntimeSettings` 의 기본값이 **같은 숫자를 두 번**
 * 적고 있고(설정이 없을 때 이 표가 폴백이므로 둘이 어긋나면 호스트마다 한도가 달라진다),
 * 그 어긋남을 잡는 게이트가 `test/tool-call-limit-settings.test.ts` 다. */
export const TOOL_CALL_LIMITS: Record<string, number> = {
  write_file: 120,
  edit_file: 120,
  patch_file: 120,
  bash: 100,
  shell: 100,
  read_file: 100,
  glob: 60,
  grep: 60,
  // Plan 90 renamed the Second Brain tools (brain_search/read_brain/write_brain →
  // brain_query/brain_read/brain_write); the limits must follow the new names.
  brain_query: 16,
  brain_read: 16,
  brain_write: 20,
};
const MAX_TOOL_CALLS_PER_NAME_DEFAULT = 40;

/** 지금 run() 하나가 쥐고 있는 라운드 수 — 동시 사용 거절용(`run()` 참조, 2026-10-21 검토 LOW-1). */
const ROUND_COUNTERS_IN_USE = new WeakSet<RoundCounters>();

/**
 * 한도에 막힌 사용자가 **무엇을 올리면 되는지** — Plan 159 ② (사용자 보고).
 *
 * Plan 126 이 이 표의 모든 항목을 설정으로 열면서 이렇게 적었다:
 *
 * > 문제는 한도가 40이라는 것이 아니라, **그 값에 손댈 방법이 없다는 것**이었다.
 *
 * 값은 열렸는데 **막히는 순간의 문구는 그 키를 말하지 않았다.** 그래서 `bash` 를 50으로
 * 올려 본 사용자가 다음에 `shell`(40) 이나 `read_file`(40) 에 막히면, 화면에는 또 숫자만
 * 있고 어디를 고쳐야 하는지는 없다 — 같은 일을 처음부터 다시 겪는다.
 *
 * 표 밖의 도구(MCP·커스텀)는 `maxToolCallsPerRunDefault` 가 받는다.
 */
const TOOL_CALL_LIMIT_SETTING: Record<string, string> = {
  read_file: "runtime.maxFileReadsPerRun",
  bash: "runtime.maxBashCallsPerRun",
  shell: "runtime.maxShellCallsPerRun",
  write_file: "runtime.maxWriteFileCallsPerRun",
  edit_file: "runtime.maxEditFileCallsPerRun",
  patch_file: "runtime.maxPatchFileCallsPerRun",
  glob: "runtime.maxGlobCallsPerRun",
  grep: "runtime.maxGrepCallsPerRun",
  brain_query: "runtime.maxBrainQueryCallsPerRun",
  brain_read: "runtime.maxBrainReadCallsPerRun",
  brain_write: "runtime.maxBrainWriteCallsPerRun",
};

export function toolCallLimitSettingKey(toolName: string): string {
  return TOOL_CALL_LIMIT_SETTING[toolName] ?? "runtime.maxToolCallsPerRunDefault";
}
// W-01: Within-iteration text repetition detector. Checks accumulated text every N chars.
const WITHIN_ITER_CHECK_EVERY = 300;   // chars between checks
const WITHIN_ITER_PREFIX_LEN = 120;    // leading chars to use as fingerprint
const WITHIN_ITER_REPEAT_LIMIT = 5;    // how many times the prefix can repeat before abort

/**
 * 강제된 반복이 도구 대신 산문을 쏟아낼 때의 한도 (11회차 R11-1).
 *
 * 위 W-01 감지기는 **여는 문장의 반복**을 센다. 실측한 폭주는 그 모양이 아니었다 — 모델이
 * 답을 한 번 더 쓴 뒤 서로 다른 이모지 수백 개를 냈고, 접두사가 반복되지 않아 `occurrences`가
 * 1로 남았다. 그래서 16384 토큰을 다 채울 때까지 **251초** 동안 아무도 멈추지 않았다.
 *
 * 강제된 반복(`tool_choice: required`)의 임무는 도구 호출을 내는 것이다. 그것을 무시하고
 * 산문만 계속 내는 서버(llama.cpp 계열이 그렇다)에 출력 상한까지 내줄 이유가 없다.
 *
 * 4000자는 서두 몇 문장의 3~4배다 — 도구 호출 앞에 붙는 정상적인 preamble을 자르지 않으면서,
 * 폭주를 251초가 아니라 약 15~25초에 멈춘다. 도구 호출 자체는 `tool-call` 이벤트로 와서
 * `hadTool`을 세우므로 이 검사에 걸리지 않는다.
 */
const FORCED_TOOL_TEXT_LIMIT = 4000;
const MAX_STEER_ROLLBACKS = 8;
// I-01: Bound idle-abort recovery attempts per run. When the stream goes silent and the idle
// timeout fires, inject an activity hint and retry rather than hard-stopping, but only up to
// this many times — prevents an infinite silence→hint→silence loop.
const MAX_IDLE_ABORT_RECOVERIES = 2;
// Plan 113 (F-2): compact on idle recovery only when the context is at least this fraction of the
// window — below it, size is not the plausible cause and compaction would only destroy the server's
// prompt-cache prefix.
const IDLE_COMPACT_MIN_CONTEXT_RATIO = 0.6;
/**
 * Fallback threshold for the "waiting for your approval" notice, used only when
 * stall warnings are switched off and there is no configured value to follow.
 *
 * Not zero: an approval answered promptly should not leave a "waiting" line in
 * the timeline for work that never actually paused.
 */
const APPROVAL_WAIT_NOTICE_MS = 5_000;

const MAX_SESSION_EVENTS = 500;
const MAX_PENDING_STEERS = 32;
// Hidden marker in the RUN-mode system prompt so it can be de-duplicated across runs/auto-continues
// (the prompt is persisted into session.messages and rebuilt each run). Mirrors MULTI_EDIT_SYSTEM_MARKER.
const RUN_MODE_SYSTEM_MARKER = "__connect_run_mode__";
const TOOL_USE_SYSTEM_MARKER = "__connect_tool_use_contract__";

const INTERNAL_TOOLS_NO_RECOVERY_HINT = new Set([
  "plan_decompose",
  "worker_task",
  "worker_task_output",
  "todo_write",
  "ask_user_question",
]);

/** Plan 124 (R-11): phase_status/goal_progress are scoped control signals, not conversational tools.
 * Once a valid signal is accepted, the orchestration turn is complete; continuing to ask the model for
 * narration is what triggered the no-tool recovery loop in plan-execute/goal runs. */
function isTerminalControlResult(runPurpose: ToolRunPurpose | undefined, toolName: string, result: unknown): boolean {
  if (!result || typeof result !== "object") return false;
  const payload = result as { state?: unknown; decision?: unknown };
  if (runPurpose === "plan-phase" && toolName === "phase_status") {
    return payload.state === "already_satisfied" || payload.state === "blocked";
  }
  if (runPurpose === "goal-iteration" && toolName === "goal_progress") {
    return payload.decision === "continue" || payload.decision === "blocked" || payload.decision === "ready_to_verify";
  }
  return false;
}

function evictOldest<K, V>(map: Map<K, V>, max: number): void {
  while (map.size > max) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

// Plan 129 (R-02): trailing output-processing pipe stages a model appends only to trim/format a
// command's output. Varying them (`… | Select-Object -First 30` → `-First 20`, `… | Select-String x`)
// respells an otherwise-identical run, which the exact-input fingerprint treats as a brand-new command
// — resetting its per-fingerprint failure budget every turn. Peeling a TRAILING run of these yields a
// stable loop key so the respellings share one budget.
const BASH_OUTPUT_SHAPING_TAIL = new Set([
  "select-object", "select-string", "sls", "sort-object", "measure-object", "out-string",
  "format-table", "format-list", "ft", "fl", "head", "tail", "more", "less", "findstr",
  "grep", "wc", "sort", "uniq", "cat", "tee", "nl",
]);

/** Plan 129 (R-02): normalize a bash command for LOOP/FAILURE counting ONLY — never for cache replay or
 * execution (the tool still runs verbatim and the success cache stays keyed by the exact input). Peels a
 * trailing run of pure output-shaping pipe stages and one trailing stream redirection, so `tsc |
 * Select-Object -First 30`, `… -First 20`, and `… | Select-String x` collapse to a single key. Only
 * trailing display/filter stages are peeled; a filter that is the command's actual purpose earlier in
 * the pipe is left intact. Imperfect quote/redirection handling is acceptable: a mis-normalized key only
 * makes two runs share (or not share) a loop budget — it never changes what executes or what is cached. */
export function bashLoopKey(command: string): string {
  const stages = command.trim().split("|");
  while (stages.length > 1) {
    const head = stages[stages.length - 1].trim().split(/\s+/)[0]?.toLowerCase().replace(/^.*[\\/]/, "").replace(/\.(exe|cmd|ps1)$/i, "");
    if (head && BASH_OUTPUT_SHAPING_TAIL.has(head)) { stages.pop(); continue; }
    break;
  }
  return stages.join("|").trim().replace(/\s+\d?>>?(?:&\d?)?(?:\s*[^\s|]+)?\s*$/, "").trim();
}

/**
 * test/build 명령이 **실제로 종료 코드 0** 으로 끝났는가 (2026-10-30, 독립 검토 S2-2) — 진전 판정에만 쓴다.
 *
 * - `exitCode === 0` 이고 `exitCodeUnknown` 이 아니어야 한다. `| Select-Object -First N` 이 앞 명령을 끊은 결과는 ok 이지만 모름이다.
 * - 출력 꼬리 파이프(`bashLoopKey` 가 떼는 `| tail` · `| head` · `| Select-Object …` 등)가 붙었으면 POSIX 셸에서는 마지막 단계의 종료
 *   코드라 시험의 결과가 아니다. PowerShell 래퍼는 네이티브 명령의 종료 코드를 지킨다(실측: `pytest … | Select-String … |
 *   Select-Object -Last 12` 가 exit 1) — 그래서 결과의 `shellKind` 가 `powershell` 일 때만 인정한다. 셸 종류를 모르면 인정하지 않는다.
 */
function isRealTestBuildPass(command: string, result: unknown, workspaceRoot?: string): boolean {
  const body = (result && typeof result === "object" ? result : {}) as { exitCode?: unknown; exitCodeUnknown?: unknown; shellKind?: unknown };
  if (body.exitCode !== 0 || body.exitCodeUnknown === true) return false;
  /*
   * 순차 실행이 종료 코드를 덮는 꼴(재검토 S3): `pytest X; exit 0` · `pytest X || true` · `pytest X && echo ok` 는 시험이 실패해도 0 이다.
   * `||` 가 있으면 인정하지 않고, 마지막 순차 단계가 그 자체로 test/build 명령일 때만 인정한다 — `cd X; uv run pytest …` 는 그대로 인정.
   */
  const { segments, hasOr } = topLevelSequence(command);
  if (hasOr) return false;
  const last = segments[segments.length - 1] ?? "";
  if (!last || classifyBashCommand(last, { workspaceRoot }).lane !== "test_build") return false;
  const hasOutputShapingTail = bashLoopKey(last).split("|").length < last.trim().split("|").length;
  return !hasOutputShapingTail || body.shellKind === "powershell";
}

/** 따옴표 밖의 `;` · `&&` · `||` · 줄바꿈으로 명령을 나눈다(빈 조각은 버린다). 진전 판정 전용. */
function topLevelSequence(command: string): { segments: string[]; hasOr: boolean } {
  const segments: string[] = [];
  let hasOr = false;
  let quote: string | undefined;
  let start = 0;
  const cut = (end: number, width: number): void => {
    const text = command.slice(start, end).trim();
    if (text) segments.push(text);
    start = end + width;
  };
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (quote) { if (ch === quote) quote = undefined; continue; }
    if (ch === "'" || ch === "\"") quote = ch;
    else if (ch === "|" && command[i + 1] === "|") { hasOr = true; cut(i, 2); i += 1; }
    else if (ch === "&" && command[i + 1] === "&") { cut(i, 2); i += 1; }
    else if (ch === ";" || ch === "\n") cut(i, 1);
  }
  cut(command.length, 0);
  return { segments, hasOr };
}

/** test/build 진전 판정의 "편집" — 파일을 쓰는 도구 권한 (2026-10-30, 독립 검토 S3). bash(execute)는 lane 으로 따로 본다. */
function isFileWritePermission(permission: string | undefined): boolean {
  return permission === "write" || permission === "write-light";
}

/**
 * 성공했지만 파일을 바꾸지 않은 쓰기 — edit_file 의 "이미 적용됨"(`replacements: 0`). 진전 판정의 편집 · 작업 증거 · 바뀐 파일 ·
 * 변경 리비전 어디에도 세지 않는다. 도구 결과 모양에 기댄다: 훅의 `replaceResult` 나 출력 게이트 봉투가 결과를 감싸
 * `replacements` 가 보이지 않으면 종전처럼 편집으로 센다(보수적 — 진전을 덜 주는 쪽이 아니라 종전 동작으로 돌아간다).
 */
function wroteNothing(result: unknown): boolean {
  return Boolean(result && typeof result === "object" && (result as { replacements?: unknown }).replacements === 0);
}

/** Extract a stable block signature from an ok:true tool result that reports `{ blocked: true,
 * reason }` (e.g. multi_agent / delegate_task preflight blocks). Returns undefined for normal
 * results. Used by the block-repeat loop guard to detect a tool that keeps refusing the same way. */
function toolBlockSignature(name: string, result: unknown): { sig: string; reason: string } | undefined {
  if (!result || typeof result !== "object") return undefined;
  const r = result as { blocked?: unknown; reason?: unknown };
  if (r.blocked !== true) return undefined;
  const reason = typeof r.reason === "string" && r.reason ? r.reason : "blocked";
  return { sig: `${name}:${reason}`, reason };
}

/** Plan 121 §3.6: a tool whose success means the workspace changed (drives mutation revision). */
/** 판단은 `specs.ts` 가 갖는다 — 되돌리기 추적기와 갈리지 않기 위해서다 (31회차 R31-1). */
const isMutatingTool = isMutatingPermission;

/** Plan 171: 한 run 의 저널 기록 상태 — run 끝(또는 예외로 빠진 run 의 `run()` finally)에 한 번 마무리한다. */
interface ActiveJournalRun {
  runJournal: RunJournal;
  journal: EventJournal;
  sessionId: string;
  clientInstanceId?: string;
  render: () => SnapshotRenderMeta;
  finished: boolean;
}

export class ConversationRuntime {
  private readonly pendingSteers: string[] = [];
  /** 현재 run 의 이름 지정 강제 도구(`toolChoice: { name }`) — `providerSpecs` 가 꺼진 도구 필터에서 남긴다. `run` 이 시작할 때마다 다시 정한다. */
  private forcedToolName: string | undefined;
  // Best-effort post-run work (e.g. Second Brain capture/summarize) that must not delay run() completion.
  // Tracked so tests and host shutdown can await it; in normal operation the host stays alive (VSIX) or
  // drains the event loop gracefully (CLI uses process.exitCode, not process.exit) so it completes anyway.
  private readonly backgroundTasks = new Set<Promise<unknown>>();
  /** A non-cooperative expired run is allowed to drain in the background, but
   * a second run must not start against the same mutable session meanwhile. */
  private overdueRunDrain: Promise<void> | undefined;
  constructor(private readonly options: ConversationRuntimeOptions) {}

  /**
   * run 종료 마무리(§4.1 run_ended · §5.1 run-end 체크포인트 · §6.1 client_runs). 실패는 run 결과를 바꾸지 않는다. 한 번만 — 마무리할 run 을
   * 직접 받는다(같은 런타임에 겹친 run 이 있어도 다른 run 의 기록기를 닫지 않게).
   */
  private async finishJournalRun(active: ActiveJournalRun | undefined, stopReason: string): Promise<void> {
    if (!active || active.finished) return;
    active.finished = true;
    try {
      await active.runJournal.end(stopReason);
      await active.journal.checkpoint(active.sessionId, "run-end", { render: active.render(), ...(active.clientInstanceId ? { clientInstanceId: active.clientInstanceId } : {}) });
      if (active.clientInstanceId) await active.journal.recordClientRun(active.clientInstanceId, active.sessionId);
    } catch {
      // 저널 실패는 진단(`/context-store state`)으로만 — run 은 이미 끝났다.
    }
  }

  /**
   * Plan 168 §8.3: 이 런타임의 원장 포트와 "저장소가 켜졌는가". 런타임 밖의 압축 진입점(`PlanOrchestrator` 단계 경계)이 쓴다.
   * 저장소가 꺼져 있으면 `{ required: false }` — 그 호출자는 예전과 같은 옵션으로 압축한다.
   */
  contextLedger(): { ledger?: MessageLedgerPort; required: boolean; journal?: CompactionJournalPort; journalRequired?: boolean; blocks?: BlockCompactionPort } {
    const handle = this.options.contextStore;
    if (!handle?.active) return { required: false };
    // Plan 171 §6.3: 단계 경계 압축도 pre-compact 체크포인트를 남긴다(저널이 꺼져 있으면 빈 객체 — 예전과 같다).
    const journalOptions = compactionJournalOptions(handle, this.options.session?.id, () => {
      const names = this.providerSpecs().map((spec) => spec.name);
      return { budgetBytes: this.options.settings.contextStore?.resume?.maxBytes ?? RESUME_SNAPSHOT_DEFAULT_BYTES, searchVisible: names.includes("context_search"), restoreVisible: names.includes("context_restore") };
    });
    // Plan 172 §8.2 표: 단계 경계도 블록 모드(결정적 블록만 — provider 없이)로. blocks=off 면 없다.
    const visible = (): string[] => this.providerSpecs().map((spec) => spec.name);
    const blocks = blockCompactionPortFor(handle, this.options.settings, {
      sessionId: this.options.session?.id,
      restoreVisible: () => visible().includes("context_restore"),
      readFileVisible: () => visible().includes("read_file"),
      ...(this.options.session?.workspaceRoot ? { workspaceRoot: this.options.session.workspaceRoot } : {}),
    });
    return { ledger: handle.ledger() ?? UNAVAILABLE_LEDGER, required: true, ...journalOptions, ...(blocks ? { blocks } : {}) };
  }

  /** `ConversationRuntimeOptions.phaseIterationCeiling` — plan-phase 런타임이 아니면 undefined. */
  get phaseIterationCeiling(): number | undefined {
    return this.options.phaseIterationCeiling;
  }

  /** Register a fire-and-forget background task. Failures are swallowed (best-effort); the promise is
   * tracked until settled so flushBackgroundTasks() can await it. */
  /**
   * 이번 run 에서 모델에게 보이는 도구 — 목적별 필터(`providerVisibleSpecs`)에 사용자가 끈 도구(`permissions.toolAccess.disabledTools`)를 더한다
   * (2026-11-08 T1b). 실행 시점 거부(`PermissionPolicy`)는 그대로이고, 측정 · 보정 키 · 저장소 도구 가시성도 같은 목록을 본다.
   */
  private providerSpecs(): ToolSpec[] {
    return providerVisibleSpecs(this.options.tools.specs(), this.options.runPurpose, {
      disabledTools: this.options.settings.permissions?.toolAccess?.disabledTools,
      ...(this.forcedToolName ? { keep: this.forcedToolName } : {}),
    });
  }

  private trackBackgroundTask(task: Promise<unknown>): void {
    const tracked = task.catch(() => undefined).finally(() => { this.backgroundTasks.delete(tracked); });
    this.backgroundTasks.add(tracked);
  }

  /** Await all in-flight background tasks. Hosts may call this at shutdown; tests use it for determinism.
   * G-4: bounded by an aggregate deadline so a single non-settling task can never hang shutdown. Each
   * registered task is currently self-bounded (e.g. the brain summary's 30 s abort), but the race
   * guarantees this method returns even if a future task forgets its own timeout. */
  async flushBackgroundTasks(timeoutMs = 35000): Promise<void> {
    await Promise.race([
      Promise.all([...this.backgroundTasks]),
      new Promise<void>((resolve) => { (setTimeout(resolve, timeoutMs) as unknown as { unref?: () => void }).unref?.(); }),
    ]);
  }

  steer(text: string): void {
    const trimmed = text.trim();
    if (!trimmed) return;
    if (this.pendingSteers.length >= MAX_PENDING_STEERS) {
      // Drop the oldest pending steer to prevent unbounded growth from misbehaving clients.
      this.pendingSteers.shift();
    }
    this.pendingSteers.push(trimmed);
  }

  /**
   * Bound the complete turn as well as individual provider silence. The linked
   * signal keeps normal user cancellation intact while preventing a run that
   * keeps receiving tiny valid events from living forever.
   */
  async run(request: ConversationRunRequest, onEvent: (event: RuntimeEvent) => void): Promise<RuntimeSummary> {
    if (this.overdueRunDrain) {
      throw Object.assign(new Error("RUNTIME_PREVIOUS_RUN_DRAINING"), { code: "RUNTIME_PREVIOUS_RUN_DRAINING" });
    }
    /*
     * 라운드 수(`request.roundCounters`)는 **차례로** 도는 run() 들이 함께 쓰는 것이다 (2026-10-21, 검토 LOW-1). Map 은 참조로
     * 공유하고 스칼라는 시작에 읽어 끝에 되쓰므로, 두 run() 이 동시에 쥐면 한쪽의 되쓰기가 다른 쪽의 셈을 덮는다. 지금 유일한
     * 호출자(`PlanOrchestrator.step()`)는 await 로 차례를 지키지만, 어기는 호출을 조용히 받지 않고 여기서 거절한다.
     */
    const roundCounters = request.roundCounters;
    if (roundCounters) {
      if (ROUND_COUNTERS_IN_USE.has(roundCounters)) {
        throw Object.assign(new Error("RUNTIME_ROUND_COUNTERS_IN_USE: a RoundCounters object is already held by another run()"), { code: "RUNTIME_ROUND_COUNTERS_IN_USE" });
      }
      ROUND_COUNTERS_IN_USE.add(roundCounters);
    }
    const controller = new AbortController();
    const forwardAbort = () => controller.abort();
    if (request.abortSignal?.aborted) forwardAbort();
    else request.abortSignal?.addEventListener("abort", forwardAbort, { once: true });
    const timeoutMs = Math.min(Math.max(this.options.settings.runtime.maxRunDurationMs ?? 14_400_000, 300_000), 86_400_000);
    const deadline = { timedOut: false, timeoutMs };
    let rejectDeadline!: (reason: Error) => void;
    const deadlineWaiter = new Promise<never>((_resolve, reject) => { rejectDeadline = reject; });
    const timer = setTimeout(() => {
      deadline.timedOut = true;
      controller.abort();
      rejectDeadline(Object.assign(new Error(`RUNTIME_RUN_DEADLINE_EXCEEDED after ${timeoutMs}ms`), {
        code: "RUNTIME_RUN_DEADLINE_EXCEEDED",
      }));
    }, timeoutMs);
    timer.unref?.();
    /*
     * Plan 171: 이 run() 호출의 저널 기록기 — 정상 종료는 run 안에서 마무리하고(`finishJournalRun`), 예외로 빠지면 아래 finally 가 `error` 로
     * 마무리한다(한 번만). 런타임 필드 한 칸이 아니라 호출마다의 칸이다(리뷰 L-4 — 겹친 run 이 다른 run 의 기록기를 닫거나 덮지 않게).
     */
    const journalSlot: { run?: ActiveJournalRun } = {};
    const work = this.runWithinDeadline({ ...request, abortSignal: controller.signal }, onEvent, deadline, journalSlot);
    try {
      return await Promise.race([work, deadlineWaiter]);
    } catch (error) {
      if (deadline.timedOut) {
        // Node filesystem and third-party hooks are not universally
        // abortable.  Let the old run settle without leaking an unhandled
        // rejection, but reject a new run until it has stopped so late writes
        // cannot corrupt a newer session's state.
        const draining = work.then(() => undefined, () => undefined).finally(() => {
          if (this.overdueRunDrain === draining) this.overdueRunDrain = undefined;
        });
        this.overdueRunDrain = draining;
      }
      throw error;
    } finally {
      clearTimeout(timer);
      request.abortSignal?.removeEventListener("abort", forwardAbort);
      if (roundCounters) ROUND_COUNTERS_IN_USE.delete(roundCounters);
      // Plan 171: 예외 · 기한 초과로 빠진 run 의 저널 마무리(정상 종료는 run 안에서 이미 했다 — 그때는 아무 일도 하지 않는다).
      if (journalSlot.run && !journalSlot.run.finished) await this.finishJournalRun(journalSlot.run, deadline.timedOut ? "timeout" : "error");
    }
  }

  private async runWithinDeadline(
    request: ConversationRunRequest,
    onEvent: (event: RuntimeEvent) => void,
    runDeadline: { timedOut: boolean; timeoutMs: number },
    journalSlot: { run?: ActiveJournalRun } = {},
  ): Promise<RuntimeSummary> {
    const runId = createId("run");
    const baseMessages: ChatMessage[] = [...(request.messages ?? this.options.session?.messages ?? [])];
    // 105회차: `outputLanguage: auto` 는 화면 언어를 따른다. 종전에는 아무것도 따르지 않아
    // 한국어 화면에서 모델이 영어로 답했다.
    // 둘 다 auto 면 호스트 화면 언어(데스크톱만 넘긴다 — 종합 QA 2026-10-17, P2-8 후속).
    const outputLanguageInstruction = buildOutputLanguageSystemMessage(
      this.options.settings.outputLanguage,
      this.options.settings.language,
      this.options.hostLanguage,
    );
    // Remove any stale __connect_output_language__ instruction from a previous run that may have
    // used a different setting. This allows outputLanguage changes to take effect immediately
    // rather than being blocked by the existing session history check.
    const oldInstructionIdx = baseMessages.findIndex((m) => m.role === "system" && m.content.includes("__connect_output_language__"));
    if (oldInstructionIdx >= 0) baseMessages.splice(oldInstructionIdx, 1);
    if (outputLanguageInstruction) {
      baseMessages.unshift({ role: "system", content: outputLanguageInstruction });
    }
    // Mode-scoped system prompts are persisted into session.messages and rebuilt each run, so ALWAYS
    // strip any prior mode marker first — otherwise a stale prompt lingers after a mode switch (e.g. a
    // RUN "act without permission" prompt surviving into plan/edit, instructing autonomy in a gated
    // mode) and accumulates one copy per run. Then add the prompt for the CURRENT mode only.
    /*
     * 지난 런에서 남은 적용 스킬을 먼저 떼어 낸다 (GUI_Plan 51 §4.3.3).
     *
     * 영속 저장에서 제외하고 있으므로 보통은 남지 않지만, 이전 버전이 저장한 세션이나
     * 저장 실패 경로에서 남을 수 있다. 남은 채로 새 스킬을 더하면 두 벌이 함께 간다.
     */
    for (let i = baseMessages.length - 1; i >= 0; i--) {
      if (isAppliedSkillContextMessage(baseMessages[i]!)) baseMessages.splice(i, 1);
    }
    for (let i = baseMessages.length - 1; i >= 0; i--) {
      const m = baseMessages[i];
      if (m.role === "system" && (m.content.includes(MULTI_EDIT_SYSTEM_MARKER) || m.content.includes(RUN_MODE_SYSTEM_MARKER) || m.content.includes(TOOL_USE_SYSTEM_MARKER))) {
        baseMessages.splice(i, 1);
      }
    }
    // Plan 170 §8.4: 저장소 도구가 등록된 경우에만 고정 문장 하나(home · code 같은 문장). 등록되지 않으면 수정 전과 바이트 동일.
    // 리뷰 L-1: 이번 run 의 목적에서 모델에게 실제로 보이는 도구(`providerVisibleSpecs`)로 보고, 문장이 말하는 일("큰 출력은 저장되어 ID 와
    // 발췌로 온다")이 실제로 일어나는 게이트 켜짐에서만 싣는다.
    const contextStoreToolsRegistered = this.options.toolExecutor.outputGateEnabled
      && this.providerSpecs().some((spec) => spec.name === "context_restore" || spec.name === "context_search");
    baseMessages.unshift({ role: "system", content: buildToolUseSystemPrompt(this.options.surface, { contextStoreTools: contextStoreToolsRegistered }) });
    if (this.options.settings.mode === "multi-edit" && this.options.settings.multiEdit.enabled) {
      baseMessages.unshift({ role: "system", content: buildMultiEditSystemPrompt(this.options.settings.multiEdit) });
    }
    // Plan 52: RUN (autonomous) mode — tell the model it may act without permission prompts.
    if (this.options.settings.mode === "run" && this.options.settings.run.autoApprove) {
      const confirmNote = this.options.settings.run.confirmCritical
        ? " Destructive commands, secret-risk actions, and edits outside the workspace still ask for confirmation."
        : "";
      /*
       * 엄격 모드 (종합 QA 2026-10-17, P2-7 후속). 켜면 스크립트 파일 실행도 승인을 묻는다 — 모델이 카드가 뜬 뒤에야 알지 않게
       * 미리 말한다. 정책이 실제로 묻는 자리(confirmCritical 켜짐, dangerFullAccess 아님)에서만 더한다. 끄면 이 프롬프트는
       * 글자 하나 다르지 않다.
       */
      const strictNote = this.options.settings.run.confirmScriptExecution === true
        && this.options.settings.run.confirmCritical
        && this.options.settings.permissions.defaultMode !== "dangerFullAccess"
        ? " Strict mode is on: running a script file through an interpreter or by path (for example node build.js, python gen.py, ./build.sh) also asks for approval."
        : "";
      // Plan 99: auto-approval removes PERMISSION prompts, not requirement decisions. When the
      // request itself is ambiguous the model should interview the user instead of guessing.
      // Plan 106 (R-8): gated on ambiguityGate.enabled too (not autonomousInterview alone) — that
      // master switch defaults false, and every other autonomous-interview call site (Plan 99/103's
      // allowAutonomousInterview) already requires it. Without this, a user who never turned the
      // ambiguity gate on still saw this hint in RUN mode, inconsistent with the feature being off.
      const clarifyNote = this.options.settings.ambiguityGate.enabled && this.options.settings.ambiguityGate.autonomousInterview
        ? " If the REQUEST itself is ambiguous — materially different implementations are possible — resolve it with the ask_user_question tool BEFORE implementing; never use it to ask for permission or confirmation to proceed."
        : "";
      baseMessages.unshift({
        role: "system",
        content: `${RUN_MODE_SYSTEM_MARKER}\nYou are in RUN (autonomous) mode. Implement the user's request end-to-end on your own without asking for permission for ordinary file writes, edits, or shell commands — they are auto-approved.${confirmNote}${strictNote}${clarifyNote} Every file change is checkpointed and revertible via ${this.options.undoAffordance ?? "/undo"}, so act decisively. Verify your work (build/tests) before reporting completion.`,
      });
    }
    /*
     * AUTO (전권 자율) 모드 — Plan 133.
     *
     * 같은 `RUN_MODE_SYSTEM_MARKER` 를 쓴다. 그 마커는 매 턴 시작에 기존 주입을 걷어내는 위쪽
     * 정리 루프가 이미 보고 있다. 새 마커를 만들면 정리 루프도 같이 고쳐야 하고, 한 곳이라도
     * 빠뜨리면 프롬프트가 턴마다 쌓인다. 두 모드는 배타적이므로 마커를 나눌 이유가 없다.
     *
     * 문구가 RUN 과 달라야 하는 이유: RUN 은 "파괴적 명령은 여전히 확인을 받는다" 고 말하는데
     * AUTO 에서는 그 말이 거짓이다. 확인이 사라진 만큼 판단의 책임을 모델에게 명시한다.
     */
    if (this.options.settings.mode === "auto") {
      const clarifyNote = this.options.settings.ambiguityGate.enabled && this.options.settings.ambiguityGate.autonomousInterview
        ? " If the REQUEST itself is ambiguous — materially different implementations are possible — resolve it with the ask_user_question tool BEFORE implementing; never use it to ask for permission or confirmation to proceed."
        : "";
      baseMessages.unshift({
        role: "system",
        content: `${RUN_MODE_SYSTEM_MARKER}\nYou are in AUTO mode: full autonomy. Every tool action — file writes and deletions, shell commands, and network requests — is approved without asking the user, including destructive commands, writes to .git/ or secret files, and commands outside the workspace. Nothing will stop you, so YOU are the only check: before an irreversible action, ask yourself whether the user's request actually requires it, and prefer the narrower action that achieves the same result. Never run a command whose blast radius you have not established. File changes are checkpointed and revertible via ${this.options.undoAffordance ?? "/undo"}, but executed commands and network requests are NOT — treat those as final.${clarifyNote} Implement the request end-to-end and verify your work (build/tests) before reporting completion.`,
      });
    }
    /*
     * 적용 스킬은 **호스트 계약을 모두 조립한 뒤 맨 끝에** 붙인다 (GUI_Plan 51 §3.4).
     *
     * `MessageAdapter`가 system 메시지를 배열 순서 그대로 이어 붙여 하나로 만들므로,
     * 마지막 host-authored 항목이라는 것은 곧 모델이 읽는 system 블록에서 기존 안전·증거
     * 규칙 **뒤에** 온다는 뜻이다. 사용자가 고른 지시이되 호스트보다 높지는 않다.
     */
    if (this.options.appliedSkill) {
      baseMessages.push(buildAppliedSkillContext(this.options.appliedSkill));
    }
    // Plan 174: run-local, non-persistent guidance uses the existing transient skill marker.
    const ponytail = isPonytailCodingRun(this.options.runPurpose, this.options.surface)
      ? ponytailInstructions(effectivePonytailMode(this.options.settings, this.options.session), ponytailInvocation(request.prompt)) : undefined;
    if (ponytail) baseMessages.push(buildAppliedSkillContext({
      id: "ponytail-addon", name: "Ponytail", source: "bundled", body: ponytail,
      bytes: Buffer.byteLength(ponytail, "utf8"),
    }));
    let messages: ChatMessage[] = [...baseMessages, {
      role: "user",
      content: request.prompt,
      // GUI_Plan 52 B-3: 참조만 달린다. 바이트는 전송 직전 `hydrateImages` 가 별도 배열에 채운다.
      ...(request.promptImages?.length ? { images: request.promptImages } : {}),
    }];
    const text: string[] = [];
    // User-facing final answer only. `text` remains the full streamed transcript so CLI streaming,
    // tool-call message content, and diagnostics keep their existing behavior.
    let finalAssistantText = "";
    // Human-readable summary of what the agent is currently working on, shown alongside the
    // "sending request to backend" status. Starts as the user's request; after each tool call it
    // becomes that tool's action so the user can follow what the agent is doing each iteration.
    let lastActivity = truncate(request.prompt);
    let usage: RuntimeUsage | undefined;
    // Plan 121 §3.2 (RC-22): `usage` above is the latest single provider request's snapshot (used for
    // lastInputTokens, prompt-cache stats, and the live "current context size" gauge event — all
    // deliberately non-cumulative). This ledger accumulates every iteration's usage so the run's
    // FINAL summary reports the true total, not just whichever iteration happened to run last.
    const usageLedger = new UsageLedger();
    let stopReason: RuntimeStopReason = "final_answer";
    let exhaustedIterations = false;
    // F-5 (Plan 104): whether ANY tool call happened anywhere in this run — used only by the
    // empty/incomplete diagnostic at the end of run() below (unlike per-iteration `hadTool`, this is
    // never reset).
    let anyToolActivityThisRun = false;
    // Plan 124 (R-04/V-04): per-run work evidence — successful mutating-tool calls and the file paths
    // they touched. Populated at every successful tool result (normal + loop-recovery paths) and read
    // when assembling RuntimeSummary so a run that mutated-then-failed is not blind-retried.
    let runSuccessfulMutations = 0;
    const runMutatedFiles = new Set<string>();
    // Plan 124 (R-03/V-06): function-scoped mirror of the loop-local decomposeOneShotDone, so the
    // post-loop summary/reclassification code can tell a plan-decomposition terminal-tool success apart
    // from a silent empty turn (the loop-local flag is out of scope after the loop breaks).
    let terminalDecomposeSuccess = false;
    // Plan 124 (R-11): terminal orchestration controls (phase_status/goal_progress) end the current
    // runtime turn after a valid result, so the provider cannot add a narration-only iteration.
    let terminalControlSuccess = false;
    // Plan 123 F-06: count of malformed-tool-call repair messages injected this run (see the
    // `tool-call-error` branch below) — folded into the diagnostic so recordDriveRun can attribute
    // real production repairs to the drive ledger's toolProtocolRepairs bucket.
    let toolProtocolRepairsThisRun = 0;
    let flushedAssistantLength = 0;
    const promptCacheStats = this.options.settings.anthropic.promptCacheStatsEnabled ? new PromptCacheStats() : undefined;
    const repeatedToolCalls = new Map<string, number>();
    const toolLoopRecoveries = new Map<string, number>();
    // Plan 123 F-06: per-fingerprint (tool + reason + detail) count of malformed tool-call repair
    // attempts already injected — caps repair at exactly one per distinct malformed call so a model
    // that keeps producing the identical broken call cannot loop forever on repair messages.
    const malformedToolRepairs = new Map<string, number>();
    // F-2 (Plan 104): last SUCCESSFUL result per tool-call fingerprint, so the loop-recovery path below
    // can reuse it instead of re-executing an identical call the model is stuck repeating.
    const lastSuccessByFingerprint = new Map<string, unknown>();
    // Plan 92 (F-2): last tool-call fingerprint, for the consecutive-only repeat rule on test/build commands.
    let lastToolCallFingerprint: string | undefined;
    // Block-repeat loop guard: counts ok:true `{ blocked: true }` results per tool+reason.
    const blockedToolSignatures = new Map<string, number>();
    // R-01: Response-text loop detection. Tracks the first N chars of each iteration's output.
    // If the same preamble repeats MAX_RESPONSE_LOOP_STREAK times consecutively, inject a
    // recovery hint (up to MAX_RESPONSE_LOOP_RECOVERIES times) then abort.
    let prevIterTextPrefix = "";
    let responseLoopStreak = 0;
    let responseLoopRecoveries = 0;
    let textLenAtIterStart = 0;
    const toolFailureRecoveries = new Map<string, number>();
    /*
     * plan-execute 라운드(단계 step() 하나)의 수 (2026-10-21, 사용자 요청 — "라운드당 반복 · 도구 호출 회수로 적용").
     * 호출자가 넘기면 이름별 호출 수 · 이름별 실패 수(Map, 참조 공유) · test/build 실패 누적 · 연속 실패(스칼라 — 여기서 읽고
     * 아래 `finally` 에서 되쓴다)와 표시용 반복 번호를 같은 단계의 앞선 run() 들에서 이어 센다. 같은 단계 안의 연장 · no-tool
     * 재시도 · 이어 쓰기 런마다 0 으로 되돌아가 상한이 최대 4배로 커지던 것을 막는다(실측: glob 상한 5 에 한 단계 20회).
     * 없으면 종전과 같다 — 새 Map · 0 에서 시작한다.
     */
    const roundCounters = request.roundCounters;
    const iterationsBefore = roundCounters?.iterationsBefore ?? 0;
    const toolFailureCountByName = roundCounters?.toolFailureCountByName ?? new Map<string, number>();
    // Plan 126.2 (U-01): successful-mutation count observed the last time each fingerprint FAILED. A
    // repeat is only a fix loop if the workspace actually changed in between — see the failure branch.
    const failureMutationMark = new Map<string, number>();
    // Plan 129 (R-01): run-scoped cumulative count of test/build FAILURES, independent of command
    // fingerprint — the cross-fingerprint backstop the per-fingerprint budget lacked.
    let testBuildFailureTotal = roundCounters?.testBuildFailureTotal ?? 0;
    // 2026-10-30: 진전이 되돌리지 않는 test/build 실패 절대 수(MAX_TEST_BUILD_FAILURE_ABSOLUTE) — 라운드면 단계 전체, 아니면 이 run().
    let testBuildFailureAbsolute = roundCounters?.testBuildFailureAbsolute ?? 0;
    /*
     * test/build 진전 판정용 **편집** 수 (2026-10-30, 독립 검토 S3). `runSuccessfulMutations` 는 성공한 bash(execute) 전부를 세서
     * `ls` · `node -e` · 통과한 시험 자신도 "편집" 이 됐다. 여기서는 파일 쓰기 도구(권한 write/write-light) 성공과 lane 이
     * `workspace_write` 인 bash 성공만 센다. `runSuccessfulMutations`(작업 증거 · failureAfterWork)의 뜻은 그대로다.
     */
    let runFileEdits = 0;
    // 마지막 test/build 실패 때의 runFileEdits (이 run() 지역) — 전역 수(MAX_TEST_BUILD_FAILURE_TOTAL)를 되돌릴지 판정한다.
    // 이 run() 에 실패가 없었는데 이어받은 수가 있으면 "이 run() 에 편집이 하나라도 있었나" 로 잰다(아래 성공 갈래).
    let editsAtLastTestBuildFailure: number | undefined;
    // 같은 표시를 fingerprint 마다 (독립 검토 S2-1) — 명령별 회복 수(MAX_TEST_BUILD_FAILURE_RECOVERIES)는 그 명령의 마지막 실패 이후
    // 편집이 있었는지로 지운다. 전역 표시만 보면, 다른 명령의 통과가 전역 수를 되돌린 뒤 그 명령의 통과가 진전으로 보이지 않았다.
    const editsAtTestBuildFailureByFingerprint = new Map<string, number>();
    // Plan 129 (R-03): tool failures since the last successful tool step (reset on any ok result).
    let consecutiveToolFailures = roundCounters?.consecutiveToolFailures ?? 0;
    // 같은 셈의 **이 run() 몫** — 이어받은 값 없이 같은 자리에서 올리고 내린다. "가장 최근 도구 단계가 실패했다"(BUG-103) 판정용
    // (2026-10-21, 검토 LOW-2). 라운드 밖에서는 consecutiveToolFailures 와 늘 같다.
    let consecutiveToolFailuresThisRun = 0;
    /*
     * 권한 정책 거부만 따로 센다 (W-3).
     *
     * `consecutiveToolFailures`로는 못 잡는다 — 그 카운터는 **아무** 도구가
     * 성공하면 0이 되는데, 막힌 에이전트는 그 사이에도 read_file 같은 읽기를
     * 계속 성공시킨다. 실측된 순서가 정확히 그랬다:
     *   read_file ✅ → edit_file ❌ → file_info ✅ → write_file ❌ → bash ❌ →
     *   registry_status ✅ → glob ✅ → read_file ✅ → patch_file ❌ → …
     * 그래서 10회 문턱에 영영 닿지 못했다.
     *
     * 이 카운터는 **성공한 변경(mutation)에서만** 0으로 돌아간다 — 벽이 실제로
     * 걷혔을 때가 그때뿐이기 때문이다.
     */
    let permissionDenials = 0;
    /*
     * 경로별 쓰기 신선도 거절 수 (종합 QA 2026-10-17, 1.6.48 회귀 · 독립 검토 MEDIUM). 첫 거절만 예산 밖이다 — 파일을 계속 고치는
     * 감시자(watcher) 앞에서는 매 쓰기가 "바뀌었다" 로 막히는데, 그것까지 공짜면 도구별 호출 상한(사용자 설정으로 수백)까지
     * 요청이 이어졌다(실측 P5: 거절 120 · 요청 121). 실행마다 새로 센다.
     */
    const softBlocksByPath = new Map<string, number>();
    // L-02: name-level total call counter to catch micro-variation loops. plan-execute 라운드에서는 단계 전체의 수다(위 roundCounters).
    const toolCallCountByName = roundCounters?.toolCallCountByName ?? new Map<string, number>();
    /*
     * 도구별 한도를 설정으로 연다. 예전에는 `read_file` 하나만 덮을 수 있어서,
     * bash가 40에서 막히면 사용자가 손댈 방법이 없었다 — 긴 구현 작업이 도중에
     * 끊기는데 화면 어디에도 그 값이 없었다.
     *
     * `??` 체인의 끝이 `TOOL_CALL_LIMITS`인 것이 중요하다. CLI 경로(`CliSettings`)는
     * `runtime`의 대부분 필드를 넘기지 않으므로(Plan 132 기록) 그쪽에서는 여전히
     * 이 표가 최종 폴백이어야 한다.
     */
    const runtimeSettings = this.options.settings.runtime;
    const effectiveToolCallLimits: Record<string, number> = {
      ...TOOL_CALL_LIMITS,
      read_file: runtimeSettings.maxFileReadsPerRun ?? TOOL_CALL_LIMITS.read_file,
      bash: runtimeSettings.maxBashCallsPerRun ?? TOOL_CALL_LIMITS.bash,
      shell: runtimeSettings.maxShellCallsPerRun ?? TOOL_CALL_LIMITS.shell,
      write_file: runtimeSettings.maxWriteFileCallsPerRun ?? TOOL_CALL_LIMITS.write_file,
      edit_file: runtimeSettings.maxEditFileCallsPerRun ?? TOOL_CALL_LIMITS.edit_file,
      patch_file: runtimeSettings.maxPatchFileCallsPerRun ?? TOOL_CALL_LIMITS.patch_file,
      glob: runtimeSettings.maxGlobCallsPerRun ?? TOOL_CALL_LIMITS.glob,
      grep: runtimeSettings.maxGrepCallsPerRun ?? TOOL_CALL_LIMITS.grep,
      brain_query: runtimeSettings.maxBrainQueryCallsPerRun ?? TOOL_CALL_LIMITS.brain_query,
      brain_read: runtimeSettings.maxBrainReadCallsPerRun ?? TOOL_CALL_LIMITS.brain_read,
      brain_write: runtimeSettings.maxBrainWriteCallsPerRun ?? TOOL_CALL_LIMITS.brain_write,
    };
    // 표에 없는 도구(MCP·커스텀)용 폴백도 설정으로 덮을 수 있다.
    const defaultToolCallLimit = runtimeSettings.maxToolCallsPerRunDefault ?? MAX_TOOL_CALLS_PER_NAME_DEFAULT;
    const retryPolicy = new RetryPolicy(this.options.settings.retry);
    // Plan 130 §12 (C-03): only infer a forced tool_choice from the PROMPT TEXT for direct user-facing
    // runs ("normal"/undefined). Internal orchestration runs (plan-decomposition, plan-phase,
    // ambiguity-gate, goal-iteration) embed their objective into the prompt, so words like "프로젝트",
    // "상태", "확인" wrongly tripped the inference and forced `tool_choice=required` on them — which a
    // thinking-mode OpenAI-compatible server then rejects with a 400. Those runs honor only an EXPLICIT
    // caller-set `request.toolChoice` (e.g. plan_decompose's named tool, plan-phase's forceProgramTool).
    const runPurpose = this.options.runPurpose;
    const allowPromptToolChoiceInference = runPurpose === undefined || runPurpose === "normal";
    const inferredToolChoice = request.toolChoice === "auto" ? undefined : request.toolChoice ?? (allowPromptToolChoiceInference ? inferToolChoiceForPrompt(request.prompt) : undefined);
    // 이 run 이 이름으로 강제할 수 있는 도구 — `providerSpecs` 가 `disabledTools` 로 빼지 않는다(검토 MEDIUM).
    this.forcedToolName = inferredToolChoice && typeof inferredToolChoice === "object" ? inferredToolChoice.name : undefined;
    /*
     * 이 강제가 **추정**에서 왔는가, 호출자가 **명시**한 것인가 (105회차).
     *
     * 아래 no-tool 폐기 답 되살리기는 추정이 틀렸을 때만 옳다. 호출자가 특정 도구를
     * 명시한 실행(plan 분해의 `plan_decompose`, plan-phase 의 강제 도구)에서 산문은
     * 답이 아니라 **비준수**이고, 그것을 최종 답으로 되살리면 `empty_response` 가
     * `final_answer` 로 바뀌어 오케스트레이터가 성공으로 읽는다 — 이 저장소가 여러 겹의
     * 가드를 쌓아 막아 온 거짓 COMPLETE 다. `plan125` 시험이 이 구분을 잡아 줬다.
     */
    const toolChoiceCameFromPromptInference = request.toolChoice === undefined && inferredToolChoice !== undefined;
    let forceToolChoiceNextIteration = Boolean(inferredToolChoice);
    let noToolRecoveryAttempts = 0;
    // Caller tool_choice applies to initial execution. Once the requested tool was called,
    // its result may legitimately be followed by a final prose answer without another action.
    let explicitToolChoiceSatisfied = false;
    // Prompt inference asks for evidence once in this run. A valid tool result
    // may be followed by a final answer; re-forcing after it discards completion
    // and sends already-verified work into unrelated tools (QA176).
    let inferredToolChoiceSatisfied = false;
    // Plan 127 (D-03): the run ENDED with the model answering in prose after its forced-tool retry was
    // already spent. Distinct from noToolRecoveryAttempts (which only says a retry happened) and from
    // !anyToolActivityThisRun (which only covers a run that never acted at all).
    let endedNoToolAfterRecovery = false;
    // QA1029 CLI-BUG-003: REQUIRED_TOOL_NOT_USED 로 끝났는지 — `tool_error` 만으로는 "도구가 계속 실패했다" 와 구별되지 않았다.
    let requiredToolNotUsed = false;
    /*
     * 폐기한 답을 버리지 않고 들고 있는다 (105회차).
     *
     * 종전에는 `flushedAssistantLength` 를 답 끝까지 밀어 최종 답에서 제외했다. 재시도가
     * 좋은 답을 주면 문제가 없지만, 재시도가 **빈 응답으로 끝나면 사용자는 둘 다 잃는다** —
     * 사고형 모델에서 실제로 그렇게 된다(105회차 실측: 사고만 하고 content 0).
     * 그래서 마지막에 최종 답이 비어 있으면 이것을 되살린다.
     */
    let noToolFallbackText = "";
    // 105회차: 이 실행에서 모델이 사고에 쓴 글자 수. "생각만 하고 답이 없다" 를 진단하는 근거다.
    let reasoningCharsThisRun = 0;
    /*
     * Plan 167 F-15: 이번 run 의 도구 호출 턴마다 모델이 낸 사고(도구 호출 id → 사고). 대화 기록에는 여전히 사고를 넣지 않는다 —
     * 메시지 · 압축 입력 · 요약 요청에는 넣지 않는다. 학습된 strict scope만 별도 session cache에 보존하고 송신 예산에도 센다.
     * provider 는 그 (origin, 모델)이 `strict-reasoning-echo` 이거나 서버가 400 으로 요구할 때만 싣는다(그 밖에는 본문 바이트 동일).
     */
    const reasoningByToolCallId = new Map<string, string>();
    const persistedReasoning = readReasoningEcho(this.options.session?.reasoningEcho, this.options.session?.messages ?? []);
    const initialEchoScope = this.options.provider.reasoningEchoScope?.(request.model);
    // Plan 127 (D-03): whether the model has called a tool SINCE the last forced-tool re-prompt. Without
    // this, the legitimate narrate → re-prompt → act → summarise run would be flagged non-compliant: it
    // ends on prose with the budget spent, exactly like a model that never complied. Compliance is "it
    // acted when told to", so an attempted call counts even if the tool itself then failed.
    let toolCalledSinceNoToolRecovery = false;
    // C-01: Track the last measured inputTokens from the provider so runContextPreflight can use the
    // exact value instead of our char-based estimate when it's available.
    let lastInputTokens = 0;
    // Plan 120 (invariant 13): semantic map/reduce token usage is not free — accumulate it separately
    // from the main generation `usage` so RuntimeSummary can report both.
    const compactionUsage = { inputTokens: 0, outputTokens: 0 };
    const accumulateCompactionUsage = (attempt: SummaryRequestAttempt) => {
      // Per-attempt observations survive rejected summaries and failed commits. Preflight writes the metric once.
      compactionUsage.inputTokens += attempt.inputTokens ?? 0;
      compactionUsage.outputTokens += attempt.outputTokens ?? 0;
    };
    // C-03: Bound context-overflow recovery. Each forced compaction that does not actually shrink
    // the message set must not retry forever — cap the total overflow recoveries per run.
    let overflowRecoveries = 0;
    // I-01: Bound idle-abort recovery per run (see MAX_IDLE_ABORT_RECOVERIES).
    let idleAbortRecoveries = 0;
    // F-03 (Plan 119): structured per-run diagnostic (see RuntimeAttemptDiagnostic) so a silent/empty
    // turn's cause is visible to hosts instead of only a bare stopReason.
    let runProviderAttempts = 0;
    let runFirstProviderEventSeen = false;
    let runTerminalMarkerSeen = false;
    let runDeadlineStage: RuntimeAttemptDiagnostic["deadlineStage"];
    let runEffectiveDeadlineMs: number | undefined;
    let lastClassifiedFailureKind: ClassifiedFailure["kind"] | undefined;
    this.options.telemetry?.recordSpan("connect.runtime.run", {
      run_id: runId,
      mode: this.options.settings.mode,
      max_iterations: this.options.settings.runtime.maxIterations,
    });

    /**
     * When the run went quiet because it is waiting for the *user*, not for the
     * provider or a tool (Plan: runtime stability audit F-1).
     *
     * The tool executor emits through this same closure, so the permission
     * events already pass through here and no new plumbing is needed.
     *
     * Cleared by any non-`status` event rather than by the matching
     * `permission-result`: an approval that expires rejects out of the
     * executor, so the paired result is never emitted. Trusting the pair would
     * leave this latched forever and disable the stall watchdog for the rest of
     * the run — worse than the gap it is meant to close. `status` is excluded
     * because the waiting notice below is itself a status event.
     */
    let awaitingApprovalSince: number | undefined;
    /** Plan 171 §7 구독 (a): 이 run 의 저널 기록기 — 저장소 · 저널이 켜져 있고 세션이 있을 때만(아래에서 만든다). */
    let runJournal: RunJournal | undefined;
    let journalRun: ActiveJournalRun | undefined;
    let observeFileReads: ((event: RuntimeEvent) => void) | undefined;
    const eventObservers = this.options.eventObservers ?? [];

    const emit = (event: RuntimeEvent) => {
      if (event.type === "permission-request") awaitingApprovalSince = Date.now();
      else if (event.type !== "status") awaitingApprovalSince = undefined;
      const session = this.options.session;
      if (session && event.type !== "reasoning-delta") {
        session.events.push(event);
        if (session.events.length > MAX_SESSION_EVENTS) {
          session.events.splice(0, session.events.length - MAX_SESSION_EVENTS); // reverse loop is safe; filter() would allocate
        }
      }
      onEvent(event);
      // Plan 171 §7: 관찰자는 `onEvent` 옆에서 — 예외를 삼키고 동기 버퍼에만 넣는다(run 을 늦추거나 멈추지 않는다).
      runJournal?.observe(event);
      observeFileReads?.(event);
      for (const observer of eventObservers) {
        try {
          observer(event);
        } catch {
          // 관찰자의 실패는 run 의 일이 아니다.
        }
      }
    };
    this.options.toolExecutor.setEmitter(emit);

    emit({ type: "status", timestamp: now(), runId, message: "runtime started" });
    /*
     * Plan 168 §8.3: 원장. 저장소가 켜져 있고(`contextStore` 손잡이는 그때만 온다) 세션이 있을 때만. view 는 이 run 의 지역 배열이다 —
     * 새 사용자 프롬프트가 붙은 직후(위 `messages` 조립과 이 줄 사이에 배열을 바꾸는 코드는 없다). 실패는 run 을 멈추지 않는다.
     */
    const contextStore = this.options.contextStore?.active ? this.options.contextStore : undefined;
    const ledgerSessionId = contextStore ? this.options.session?.id : undefined;
    if (contextStore && ledgerSessionId) observeFileReads = event => {
      if (event.type !== "tool-result" || event.name !== "read_file") return;
      const opened = contextStore.store();
      if (opened) recordCompactionReread(opened.scope, ledgerSessionId, runId, event.toolCallId);
    };
    // 열 수 없는 저장소(Node 판 · 경로 · 손상)는 언제나 `store-unavailable` 로 건너뛰는 포트 — 압축 강등의 사유가 그것으로 남는다.
    const ledgerPort: MessageLedgerPort | undefined = ledgerSessionId ? contextStore!.ledger() ?? UNAVAILABLE_LEDGER : undefined;
    if (ledgerSessionId) {
      for (const notice of contextStore!.takeNotices()) emit({ type: "status", timestamp: now(), runId, updateKey: "context-store", message: notice });
    }
    const reportedLedgerSkips = new Set<string>();
    const emitLedgerStatus = (message: string) => emit({ type: "status", timestamp: now(), runId, updateKey: "context-store", message });
    const syncLedger = async (view: ChatMessage[], reason: "run-start" | "run-end"): Promise<SyncResult | undefined> => {
      if (!ledgerSessionId || !ledgerPort) return undefined;
      let result: SyncResult;
      try {
        result = await ledgerPort.sync({ sessionId: ledgerSessionId, view, reason, runId });
      } catch {
        result = { complete: false, version: 0, appended: 0, adopted: 0, skipped: "store-unavailable", lag: ledgerCandidates(view).length };
      }
      // 같은 사유는 run 당 한 번만 — 지연일 뿐 누락이 아니다(작업 뷰에 남아 있다). 열 수 없는 저장소는 위 가용성 문구가 이미 말했다.
      if (!result.complete && result.skipped && ledgerPort !== UNAVAILABLE_LEDGER && !reportedLedgerSkips.has(result.skipped)) {
        reportedLedgerSkips.add(result.skipped);
        emitLedgerStatus(ledgerSkippedMessage(result.skipped));
        // §10: 버전 충돌은 lease 우회(버그)의 탐지기다 — 실행 로그(`detail`)에도 남긴다. 사유 코드 · 숫자만, 본문 없음.
        traceStep({ emit }, "context-store", "ledger-sync", { category: "provider", status: result.skipped === "version-conflict" ? "warn" : "skipped", detail: `reason=${reason} skipped=${result.skipped} lag=${result.lag}`, runId });
      }
      return result;
    };
    /*
     * Plan 171: 세션 이벤트 저널 · 재개 스냅샷. 저장소와 저널이 둘 다 켜져 있고 세션이 있을 때만(둘 다 기본 꺼짐 — D-14: 꺼져 있으면 아래 모든
     * 갈래가 아무것도 하지 않고 요청 본문 · 세션 파일이 수정 전과 같다).
     */
    const storeSettings = this.options.settings.contextStore;
    const journal = ledgerSessionId && contextStore ? contextStore.journal() : undefined;
    const clientInstanceId = journal ? contextStore!.resolvedClientInstanceId() : undefined;
    if (journal && ledgerSessionId) {
      runJournal = new RunJournal({
        journal,
        sessionId: ledgerSessionId,
        runId,
        workspaceRoot: this.options.session?.workspaceRoot ?? "",
        extractRules: storeSettings?.journal?.extractRules !== false,
        ...(this.options.runPurpose ? { runPurpose: this.options.runPurpose } : {}),
      });
      // `snapshotMeta` 는 아래에서 정의된다 — 마무리 때(이 run 의 끝 또는 run() 의 finally)에만 부른다.
      journalRun = { runJournal, journal, sessionId: ledgerSessionId, ...(clientInstanceId ? { clientInstanceId } : {}), render: () => snapshotMeta(), finished: false };
      journalSlot.run = journalRun;
    }
    const resumeInjectOn = journal !== undefined && clientInstanceId !== undefined && storeSettings?.resume?.inject !== false;
    const journalDegradedAtStart = journal && ledgerSessionId ? journal.diagnostics(ledgerSessionId).degraded === true : false;
    /** 이번 요청에 넣은 스냅샷(아직 첫 응답 전) — provider 가 첫 사건을 돌려주면 `sent`(§6.4-4). */
    let snapshotDelivery: { checkpointId: string; digest: string } | undefined;
    const deliveryWrites: Array<Promise<void>> = [];
    /** Plan 170 §8.7: 이번 run 에 넣은 회상 블록 본문과 그 항목(첫 응답 뒤 `sent`). 게이트가 빼면 비운다(항목은 `offered` 로 남는다). */
    let recallBlockContent: string | undefined;
    let recallItems: RecallItem[] = [];
    const visibleToolNames = (): string[] => this.providerSpecs().map((spec) => spec.name);
    const snapshotMeta = (): SnapshotRenderMeta => {
      const names = visibleToolNames();
      return {
        ...(this.options.session?.currentPlanId ? { currentPlanId: this.options.session.currentPlanId } : {}),
        budgetBytes: storeSettings?.resume?.maxBytes ?? RESUME_SNAPSHOT_DEFAULT_BYTES,
        searchVisible: names.includes("context_search"),
        restoreVisible: names.includes("context_restore"),
        ...(effectiveModel ? { modelId: effectiveModel } : {}),
        ...(resolvedCompactionWindowInfo.state === "known" ? { contextWindow: resolvedCompactionWindowInfo.tokens } : {}),
      };
    };
    /**
     * 스냅샷 주입(§6.3 주입 위치). `before-last` = 마지막 메시지(이번 run 의 새 실제 사용자 프롬프트) 바로 앞, `end` = 배열 끝(반복 중 압축 직후 —
     * 마지막 tool 결과 뒤, 짝 사이가 아니다). 한 요청에 스냅샷은 최대 1개 — 압축이 이미 무효화한 자리의 지난 스냅샷만 바꾼다(run 안 바이트 고정).
     */
    const injectSnapshot = async (place: "before-last" | "after-compaction", pendingOnly: boolean): Promise<void> => {
      if (!resumeInjectOn || !journal || !clientInstanceId || !ledgerSessionId) return;
      const snapshot = await journal.prepareInjection(ledgerSessionId, clientInstanceId, { explicitResume: request.resume === true && !pendingOnly, render: snapshotMeta(), pendingOnly });
      if (!snapshot) return;
      for (let i = messages.length - 1; i >= 0; i -= 1) if (isResumeSnapshotMessage(messages[i]!)) messages.splice(i, 1);
      const message: ChatMessage = { role: "user", content: resumeSnapshotMessageContent(snapshot.checkpointId, snapshot.text) };
      // 압축 직후: 마지막이 이번 실제 사용자 프롬프트면(첫 반복) 그 앞, 아니면(tool 결과 뒤) 끝.
      const last = messages[messages.length - 1];
      const where = place === "before-last" || (last !== undefined && isRealUserTurn(last)) ? "before-last" : "end";
      if (where === "end") messages.push(message);
      else messages.splice(Math.max(0, messages.length - 1), 0, message);
      clearEstimateCache(messages);
      snapshotDelivery = { checkpointId: snapshot.checkpointId, digest: snapshot.digest };
      emit({ type: "status", timestamp: now(), runId, updateKey: "context-store", message: resumeLoadedNotice(snapshot.counts) });
      if (snapshot.overBudgetBytes > 0) {
        // P1 이 예산을 넘었다 — 빼지 않고 넣었고 초과량만 남긴다(§6.2 `resume-overbudget`). 수만, 본문 없음.
        traceStep({ emit }, "context-store", "resume-overbudget", { category: "provider", status: "warn", detail: `bytes=${snapshot.bytes} over=${snapshot.overBudgetBytes}`, runId });
      }
    };
    // Plan 172 §13: 블록 모드 포트 — `compaction.blocks=auto` 이고 저장소가 켜져 있을 때만(없으면 아래 옵션이 수정 전과 같다 — D-14).
    const blocksPort = ledgerSessionId ? blockCompactionPortFor(contextStore, this.options.settings, {
      sessionId: ledgerSessionId,
      restoreVisible: () => visibleToolNames().includes("context_restore"),
      readFileVisible: () => visibleToolNames().includes("read_file"),
      ...(this.options.session?.workspaceRoot ? { workspaceRoot: this.options.session.workspaceRoot } : {}),
    }) : undefined;
    // 일곱 압축 진입점에 넘길 옵션 — 저장소가 꺼져 있으면 빈 객체라 압축 호출이 수정 전과 같다.
    const ledgerCompactionOptions = {
      observeSummaryAttempt: accumulateCompactionUsage,
      ...(ledgerSessionId && ledgerPort ? { ledger: ledgerPort, ledgerRequired: true, onLedgerStatus: emitLedgerStatus, runId } : {}),
      // Plan 171 §6.3 · §7: pre-compact 체크포인트(대기 주입) · capsule 압축의 `compression_committed`.
      ...compactionJournalOptions(contextStore, ledgerSessionId, snapshotMeta, runId),
      ...(blocksPort ? { blocks: blocksPort } : {}),
    };
    await syncLedger(messages, "run-start");
    // Plan 171 §4.1: run 경계 · 이번 실제 사용자 턴(원장 sync 가 붙인 ID 로 — V-21).
    runJournal?.started();
    // 이번 사용자 턴은 run 시작 스냅샷을 만든 **뒤에** 싣는다 — 재개 스냅샷은 이 턴 이전의 상태다(§6.3, 새 프롬프트는 바로 뒤에 그대로 온다).
    const journalPrompt = runJournal && messages.length > 0 ? messages[messages.length - 1] : undefined;
    /*
     * Plan 169 §5.10: 암묵 의도 — 이번 run 의 마지막 **실제** 사용자 턴(합성 · 훅 주입 · 계획 단계 프롬프트 · 압축 앵커 제외). 도구 출력
     * 게이트가 큰 출력을 줄일 때 이것과 맞는 구간을 함께 싣는다. 게이트가 꺼져 있으면 `setRunContext` 가 아무 일도 하지 않는다.
     */
    const gateImplicitIntent = this.options.toolExecutor.outputGateEnabled
      ? [...messages].reverse().find((message) => isRealUserTurn(message))?.content
      : undefined;
    // RC-13 (Plan 120): only a genuine context-window overflow forces a compact at the start of the
    // NEXT run — a bare provider_error (network/rate-limit/auth) must not destroy context it didn't need to.
    const forceCompactOnStart = this.options.session?.lastFailureKind === "context_overflow";
    // GUI_Plan 53 §5: a prefill disconnect left the size the server refused. The declared window says
    // nothing about that server, so the start compaction aims below the refused size instead.
    const failedPromptTokens = forceCompactOnStart ? this.options.session?.lastFailedPromptTokens : undefined;
    // Consumed exactly once — a later unrelated run must not keep force-compacting because of a
    // failure two runs ago.
    if (this.options.session) {
      this.options.session.lastFailureKind = undefined;
      this.options.session.lastFailedPromptTokens = undefined;
    }
    const effectiveModel = request.model ?? this.options.provider.defaultModel;
    const compactionProfile = activeProfile(this.options.settings);
    /*
     * 이 실행이 그림을 실을 것인가 (GUI_Plan 52 B-2).
     *
     * **실행 단위 메모리다.** `auto` 가 이미지 원인 4xx 를 배우면 이 값만 내리고
     * 설정 파일은 건드리지 않는다 — 앱이 사용자 설정을 고치는 경로를 만들지 않는다
     * (§8.3.3 의 자동 승격 금지와 같은 이유). 한 번 잘못 배우면 사용자는 왜 그림이
     * 안 가는지 영원히 모른다.
     */
    const visionDecision = decideVisionInput(compactionProfile);
    let sendImages = visionDecision.send;
    let visionFallbackUsed = false;
    /*
     * 원격이라 보내지 않았다면 **그렇다고 말한다** (GUI_Plan 52 D-6).
     *
     * 조용히 빼면 사용자는 vision 모델을 쓰면서도 왜 그림을 못 본다는 답이 오는지
     * 알 길이 없다 — 54회차에 붙여넣기가 아무 말도 없이 아무 일도 안 하던 것과 같다.
     * 이미지가 실제로 있을 때만 말한다 — 없는 대화에서는 알 필요 없는 사실이다.
     */
    if (!visionDecision.send && visionDecision.reason === "remote-needs-consent" && request.promptImages?.length) {
      emit({
        type: "status",
        timestamp: now(),
        runId,
        updateKey: "vision",
        message: `원격 endpoint 라 그림을 보내지 않았습니다 — 화면 캡처에는 비밀값이 들어 있기 쉽습니다.`,
      });
      /*
       * 같은 사실을 `recovery` 로 한 번 더 낸다 — 이쪽이 **타임라인에 남는** 줄이다.
       *
       * 위의 `status` 는 실행이 끝나면 지워진다(53회차 F-23). 실측에서 실제로
       * 그랬다 — 바이트는 안 나갔는데 화면에는 이유가 없었고, 그것은 이 계획이 없애려던
       * 바로 그 조용한 보류다.
       */
      emit({
        type: "recovery",
        timestamp: now(),
        runId,
        tool: undefined,
        errorSummary: "image input withheld from a remote endpoint; sent the file path instead",
      });
    }
    // Plan 121 §3.5: consult a learned window bound once per run so every compaction entry point sizes
    // to the provider's OBSERVED limit when it is smaller than the declared window.
    const compactionWindowKey: WindowKey = {
      profileId: compactionProfile.id,
      engine: compactionProfile.engine,
      effectiveModel: effectiveModel ?? compactionProfile.model,
      providerConfigDigest: providerConfigDigest(compactionProfile),
    };
    /*
     * 학습 창은 둘로 나눈다 (Plan 167 리뷰 M-9):
     *   - `windowLearnedMaxTokens` — 서버가 실제로 밝힌 한계(학습 창 레지스트리 · 이 run 의 overflow). 게이트 · 게이지의 **물리 창**이 된다.
     *   - `learnedMaxTokens` — 압축 목표. 위에 더해 prefill 끊김 휴리스틱(거절된 크기×0.6)을 넣는다. 그 값은 "이 크기 아래로 줄여 보자"
     *     는 추측이지 서버의 창이 아니다 — 게이트 · 게이지 창으로 쓰면 창을 모르는 프로필이 `adaptive-learned`(known) 창을 얻어
     *     max_tokens 와 차단 판정이 추측에 묶였다. 압축 호출에만 넘긴다.
     */
    let windowLearnedMaxTokens = this.options.contextWindowRegistry?.lookup(compactionWindowKey);
    let learnedMaxTokens = smallerBound(windowLearnedMaxTokens, failedPromptTokens ? Math.floor(failedPromptTokens * PREFILL_RETRY_FRACTION) : undefined);
    // Plan 167 F-05: what the server says about its window — the persistent cache answers at once; a cold
    // cache starts the probe and waits at most 1.5s (the probe keeps running and caches for the next run).
    // Never throws; "unknown" leaves every window decision as it was.
    const serverCapabilities = await this.options.serverCapabilityProbe?.capabilitiesFor(compactionProfile, effectiveModel, request.abortSignal).catch(() => undefined);
    let serverWindowTokens = serverCapabilities?.windowTokens;
    // Resolved once per run (and again only when this run learns a SMALLER window from an overflow — `adoptLearnedWindow`, review
    // L-3) and reused by every compaction gate/call site below so they all agree with the compactor's own window resolution — a
    // profile/model with a smaller declared window must not be compared against the raw global ceiling anywhere.
    let resolvedCompactionWindowInfo = resolveWindow(compactionProfile, effectiveModel, this.options.settings.contextWindow, windowLearnedMaxTokens, serverWindowTokens);
    let resolvedCompactionWindow = resolvedCompactionWindowInfo.tokens;
    // Plan 167 F-02: the compactor's own trigger (now kept below the input ceiling).
    let runBudget = computeBudget(resolvedCompactionWindowInfo, this.options.settings.contextWindow, this.options.settings.contextWindow.compaction, this.options.settings.generation.maxOutputTokens, 0);
    let compactionTrigger = runBudget.trigger;
    /*
     * Plan 167 리뷰 L-5: preCompact 훅은 압축이 **실제로 진행될 때만** 돈다 — 압축기에 지연 실행기(`auxiliaryContextLoader`)로 넘긴다.
     * 예전에는 값싼 크기 어림이 시작점의 0.9 배를 넘으면 훅부터 돌렸고, 압축이 F-02 시작 조건으로 보류되면 반복마다 훅만 돌았다.
     */
    const preCompactLoader = (detail: string) => () => this.runPreCompactHook(runId, emit, detail);
    /*
     * Plan 167 F-04: 보정 계수는 모델 + 실제 송신 도구 스키마 + 문자 계열(리뷰 H-2)별이다. 판정 때마다 지금의 스키마 · 대화로 조회한다(도구
     * 목록이 run 중에 바뀔 수 있다). 저장소가 없으면 직렬화도 세기도 하지 않는다.
     */
    const currentCalibration = () => {
      const store = this.options.tokenCalibrationStore;
      if (!store) return undefined;
      const toolsJson = JSON.stringify(this.providerSpecs());
      return store.lookup(calibrationKeyDigest(compactionWindowKey, toolsJson, familyFromCounts(scriptCounts(messages, toolsJson))));
    };
    // Plan 167 F-02: 이 run 에서 마지막 압축 직후의 크기(세션이 없는 호출자용 — 세션이 있으면 preflight 가 요약에서 읽는다)와,
    // 압축마다 실행 로그에 남길 회수량(직후 요청의 서버 prompt 토큰과 한 줄로).
    let runLastCompactionAfterTokens: number | undefined;
    let pendingCompactionMetric: { reason: string; recovered: number } | undefined;
    /*
     * Plan 167 리뷰 M-8: 송신 게이트의 강제 압축이 진척 없이 끝난(blocked · no-progress) 본문 크기(추정 단위). 다음 반복의 게이트는
     * 본문이 이보다 간격 하한(`compactionIntervalTokens`)만큼 자라기 전에는 압축을 다시 시도하지 않는다 — semantic 요약은 모델
     * 호출(최대 60s)이라 반복마다 헛되이 돌았다. 판정 자체는 매번 새로 한다(차단을 기억하지 않는 규칙과 별개 — 압축 시도만 억제).
     * 어떤 경로든 압축이 성공하면 잊는다.
     */
    let gateCompactionFailedAtEst: number | undefined;
    const noteCompaction = (result: Awaited<ReturnType<typeof runContextPreflight>>["result"], reason: string) => {
      if (result.outcome !== "compacted") return;
      runLastCompactionAfterTokens = result.candidate.afterTokens;
      gateCompactionFailedAtEst = undefined;
      pendingCompactionMetric = { reason, recovered: Math.max(0, result.candidate.beforeTokens - result.candidate.afterTokens) };
    };
    const flushCompactionMetric = (promptTokens: number | undefined, serverPromptN?: number) => {
      if (!pendingCompactionMetric) return;
      const { reason, recovered } = pendingCompactionMetric;
      pendingCompactionMetric = undefined;
      // 서버가 준 prompt 토큰(usage)과, llama.cpp 계열이면 `timings.prompt_n`(이번에 실제로 prefill 한 토큰 — 캐시 적중분 제외,
      // provider 가 `serverTimings.promptTokens` 로 싣는다)을 숫자로만 남긴다. 없으면 각각 생략한다(Plan 167 F-02).
      const promptN = serverPromptN !== undefined && Number.isSafeInteger(serverPromptN) && serverPromptN >= 0 ? ` prompt_n=${serverPromptN}` : "";
      traceStep({ emit }, "context-compaction", "compaction-metrics", { category: "provider", status: "ok", detail: `reason=${reason} recovered=${recovered}` + (promptTokens && promptTokens > 0 ? ` prompt_tokens=${promptTokens}` : "") + promptN, runId });
    };
    const preflight = await runContextPreflight(this.options.session, messages, this.options.settings.contextWindow, {
      forceCompact: forceCompactOnStart,
      reason: "run-start",
      profile: compactionProfile,
      effectiveModel,
      maxOutputTokens: this.options.settings.generation.maxOutputTokens,
      provider: this.options.provider,
      abortSignal: request.abortSignal,
      auxiliaryContextLoader: preCompactLoader("run-start"),
      learnedMaxTokens,
      serverWindowTokens,
      calibration: currentCalibration(),
      ...ledgerCompactionOptions,
    });
    if (preflight.compacted) { messages = preflight.messages; clearEstimateCache(messages); }
    noteCompaction(preflight.result, "run-start");
    /*
     * 압축은 **보낼 대화의 일부를 버리는 일**이다 (81회차).
     *
     * 이 두 문장(`Auto-compacted context (…): N -> M tokens.`,
     * `Context compaction blocked (…)`)과 아래 실행 중 압축 안내에는 `updateKey` 가 없었다.
     * CLI 와 확장은 키 없는 status 도 그리지만 데스크톱은 통과 목록으로 고르므로, 세 문장이
     * 모두 데스크톱에서만 사라졌다. 그러면 모델이 앞의 대화를 "잊은" 것처럼 보이는데 이유를
     * 어디에서도 알 수 없다 — `vision`·`provider-notice` 와 같은 부류다: 사용자가 본 것과
     * 실제로 나간 것이 다르다.
     */
    if (preflight.warning) emit({ type: "status", timestamp: now(), runId, updateKey: "context-compaction", message: preflight.warning });
    // Plan 62: feed the bottom context-window gauge with a provider-independent estimate on every
    // prompt. The provider `usage` event later refines this to the exact count when the server
    // returns one (many local OpenAI-compatible servers do not), so without this the gauge would
    // sit at 0% for those providers. When compaction ran, re-estimate the now-smaller working set.
    // Plan 167 F-12: the denominator is the very window every compaction decision above uses, with where it
    // came from and whether anything actually stated it — the raw `contextWindow.maxTokens` ceiling made the
    // gauge % and the compaction point disagree.
    let gaugeWindow = resolvedCompactionWindowInfo;
    emit({
      type: "contextWindow",
      timestamp: now(),
      runId,
      status: preflight.compacted ? "compacted" : "ok",
      estimatedTokens: preflight.compacted ? estimateTokens(messages) : preflight.tokenEstimate,
      maxTokens: gaugeWindow.tokens,
      windowSource: gaugeWindow.source,
      windowState: gaugeWindow.state,
      detail: compactionDetail(preflight.result),
    });
    let thinkingBudget: number | undefined;
    // 105회차: 엔진 중립 단계. Anthropic 은 예산을, 나머지는 이 단계를 쓴다.
    let thinkingLevel: "off" | "low" | "medium" | "high" | "max" | undefined;
    /*
     * Plan 167 F-03: 훅 주입을 **항목**으로 들고 있는다 — 송신 전 예산 게이트가 넘칠 때 `retrieval` → `memory` 항목 하나씩만 뺀다
     * (블록 전체를 한꺼번에 빼지 않는다). 블록 본문은 종전과 같은 바이트(`항목.join("\n\n")`)라 항목 경계 표식을 본문에 싣지 않고,
     * 게이트는 이 배열과 지금 블록 본문(`hookBlockContent`)으로 그 메시지를 찾아 다시 만든다.
     */
    let hookInjectItems: HookInjectItem[] = [];
    let hookBlockContent: string | undefined;
    const renderHookBlock = (items: HookInjectItem[]) => `${HOOK_CONTEXT_MARKER}\n${items.map((item) => item.text).join("\n\n")}`;
    if (this.options.hookExecutor) {
      const promptInjects = await this.options.hookExecutor.runUserPromptSubmit(
        { runId, prompt: request.prompt, messages: baseMessages, settings: this.options.settings, runPurpose: this.options.runPurpose, sessionId: this.options.session?.id },
        emit,
      );
      const contextInjects: HookInjectItem[] = [];
      // 문자열을 돌려주는 실행기(시험의 가짜 · 옛 호출부)는 `other` 항목이다 — 게이트가 빼지 않고, 블록 바이트는 종전과 같다.
      for (const raw of promptInjects as Array<HookInjectItem | string>) {
        const inject: HookInjectItem = typeof raw === "string" ? { hookId: "unknown", kind: "other", text: raw } : raw;
        const budgetMatch = inject.text.match(/^__connect_thinking_budget__:\s*(\d+)/);
        const levelMatch = inject.text.match(/__connect_thinking_level__:\s*(off|low|medium|high|max)/);
        if (budgetMatch || levelMatch) {
          if (budgetMatch) thinkingBudget = parseInt(budgetMatch[1], 10);
          if (levelMatch) thinkingLevel = levelMatch[1] as typeof thinkingLevel;
        } else {
          contextInjects.push(inject);
        }
      }
      if (contextInjects.length > 0) {
        // F-2 (Plan 105): hook context (Second Brain notes, notepad/project memory, README injection) is
        // regenerated fresh on EVERY prompt, so any copy left in the working set from an earlier turn is
        // pure duplication — with brain injection enabled, up to 3KB accumulated per turn into durable
        // session history (context 오염). Drop prior marked blocks before splicing the fresh one; the
        // session-persist step below additionally filters them out of durable history.
        for (let i = messages.length - 1; i >= 0; i -= 1) {
          // Plan 171 §6.3: 재개 스냅샷은 이 제거의 대상이 아니다(`isResumeSnapshotMessage` 로만 뺀다 — Second Brain 블록과 구분).
          if (isHookContextMessage(messages[i]) && !isResumeSnapshotMessage(messages[i]!)) messages.splice(i, 1);
        }
        // Inject mid-array context as a `user` message, NOT `system`: strict local chat templates reject
        // any system message that isn't first ("System message must be at the beginning"). Using `user`
        // keeps the injected context in its recency position without violating that constraint. (The
        // OpenAI adapter also hoists leading system messages, so the two fixes are complementary.)
        hookInjectItems = contextInjects;
        hookBlockContent = renderHookBlock(contextInjects);
        messages.splice(messages.length - 1, 0, { role: "user", content: hookBlockContent });
        // M-05: the token estimate cache assumes append-only growth. A mid-array splice invalidates
        // the cached prefix weight, so clear it to force a full re-scan on the next preflight.
        clearEstimateCache(messages);
      }
    }
    /*
     * Plan 171 §6.3 주입 위치(run 시작): hookExecutor 유무와 무관하게 훅 블록 **뒤**, 마지막 실제 사용자 메시지 바로 앞 — `훅 블록 → 스냅샷 →
     * (회상) → 새 프롬프트`. system 블록이 아니다(프리픽스 안정). 후보는 이 클라이언트에게 대기 중인 체크포인트(run 시작 압축 · 단계 경계 ·
     * /compact · /context-store checkpoint) 또는 재개 사건(§6.3).
     */
    if (messages.length > 0 && messages[messages.length - 1]!.role === "user") await injectSnapshot("before-last", false);
    // Plan 171 리뷰 H-1: 호스트가 아는 "사용자가 친 글" 범위(첨부 본문 제외) — 이번 run 의 새 프롬프트에만 해당한다.
    if (runJournal && journalPrompt) runJournal.userPrompt(journalPrompt, journalPrompt.content === request.prompt ? request.promptTypedSpan : undefined);
    /*
     * Plan 170 §8.7 턴 경계 회상(선택, 기본 꺼짐): 압축이 있었던 세션의 새 실제 사용자 턴에서만. 스냅샷 뒤 · 프롬프트 앞. 같은 run 에서는 그대로
     * 두고(바이트 고정), 송신 게이트가 줄여야 하면 가장 먼저 통째로 뺀다(167 F-03 규칙 4 의 축소 순서 — 아래 `trimOneInject`).
     */
    const promptMessage = messages[messages.length - 1];
    if (contextStore && ledgerSessionId && storeSettings?.recall?.onTurn === true && promptMessage && isRealUserTurn(promptMessage)) {
      const opened = contextStore.store();
      if (opened && opened.store.availability().state === "available") {
        const names = visibleToolNames();
        const indexer = contextStore.indexer();
        const block = await buildTurnRecall({
          store: opened.store,
          scope: opened.scope,
          ...(indexer ? { indexer } : {}),
          workspaceRoot: this.options.session?.workspaceRoot ?? "",
          sessionId: ledgerSessionId,
          prompt: typeof promptMessage.content === "string" ? promptMessage.content : "",
          maxBytes: storeSettings.recall.maxBytes,
          restoreVisible: names.includes("context_restore"),
          journalEnabled: contextStore.journalEnabled,
          ...(request.abortSignal ? { signal: request.abortSignal } : {}),
        });
        if (block) {
          messages.splice(messages.length - 1, 0, { role: "user", content: block.content });
          clearEstimateCache(messages);
          recallBlockContent = block.content;
          recallItems = block.items;
          await markRecallOffered(opened.store, opened.scope, ledgerSessionId, block.items);
        }
      }
    }

    /*
     * 무거운 실행에서는 사고 단계를 한 칸 낮춘다 (105회차 3차 · 1-C).
     *
     * 실측한 실패는 이렇다 — 최고 단계로 켠 모델이 `generation.maxOutputTokens`(기본 16384)를
     * 사고에 다 쓰고 `finish_reason: "length"` 로 끝난다. 답이 한 글자도 없으니 plan
     * 오케스트레이터는 그 단계를 실패로 읽고, 세 번 반복되면 계획이 `failed` 가 된다.
     * 사용자가 본 "그래프 탐색이 중간에 멈춘다" 가 이것이다.
     *
     * **단계만** 낮추고 예산은 그대로 둔다. 예산을 쓰는 엔진은 Anthropic 하나뿐이고 그쪽은
     * 이미 예산을 `max_tokens` 아래로 자르며 답 몫 1024 를 남긴다(3-A). 남은 위험은 단계로만
     * 조절되는 openai-compat 쪽이고, 이 한 칸이 정확히 그 자리를 덮는다.
     *
     * 사용자가 화면에서 고른 값은 건드리지 않는다 — 이 낮춤은 `normal` 실행에 오지 않으므로
     * "Auto 는 항상 최고 단계" 는 사용자가 보는 모든 자리에서 그대로다.
     */
    const heavyRunPurpose = this.options.runPurpose === "plan-phase" || this.options.runPurpose === "plan-decomposition";
    // `max` 도 여기 걸려야 한다. 화면의 Auto 가 그 값으로 실리므로, 이것을 빼면 기본 설정의
    // 계획 실행이 낮춤을 통과해 버린다 — 이 낮춤이 막으려던 바로 그 경우다.
    if (heavyRunPurpose && (thinkingLevel === "high" || thinkingLevel === "max")) {
      thinkingLevel = "medium";
      // 조용히 낮추면 "왜 계획 단계만 생각을 덜 하지" 가 된다.
      emit({
        type: "status",
        timestamp: now(),
        runId,
        updateKey: "think-mode",
        message: `[thinking mode] level lowered to medium for this ${this.options.runPurpose} turn so the answer has room; raise generation.maxOutputTokens to keep the highest level`,
      });
    }

    if (
      thinkingBudget &&
      this.options.provider.id === "anthropic" &&
      isFiniteNumber(this.options.settings.generation.temperature) &&
      this.options.settings.generation.temperature !== 1
    ) {
      emit({ type: "status", timestamp: now(), runId, message: `[thinking mode] temperature forced to 1 (Anthropic requirement); configured value ${this.options.settings.generation.temperature} ignored` });
    }
    /*
     * 49회차 QA: think 모드를 켜도 로컬 LLM 에서는 아무 일도 일어나지 않았다.
     *
     * 설정은 저장되고, 훅은 돌고, 예산까지 계산되는데 마지막에 버려졌다 —
     * `thinkingBudget` 을 실제로 쓰는 provider 는 `AnthropicProvider` 하나뿐이고
     * `OpenAICompatProvider` 에는 그 낱말이 한 번도 나오지 않는다. 실측으로
     * 요청 본문을 확인했다 — `thinking`·`reasoning`·`reasoning_effort` 어느 것도 없었다.
     *
     * 여기서 필드를 임의로 태우지 않는다 — 로컬 런타임마다 받는 이름이 달라
     * (`reasoning_effort` · `chat_template_kwargs.enable_thinking`) 틀린 것을 보내면 400 이 된다.
     * 대신 **적용되지 않는다는 사실을 말한다.** 위의 temperature 경고와 같은 자리다.
     */
    /*
     * 105회차: 이 경고는 더 이상 openai-compat 에 해당하지 않는다. 예산(Anthropic 고유)은
     * 여전히 그 엔진에서만 쓰이지만, **단계**는 이제 모든 엔진이 자기 방언으로 번역한다.
     * 그래서 "적용되지 않았다" 고 말할 자리는 단계조차 없을 때뿐이다.
     */
    if (thinkingBudget && !thinkingLevel && this.options.provider.id !== "anthropic") {
      // `updateKey` 를 붙인다 — 데스크톱은 통과시킬 status 를 키로 고른다(아래 참조).
      emit({ type: "status", timestamp: now(), runId, updateKey: "think-mode", message: `[thinking mode] budget ${thinkingBudget} not applied: provider "${this.options.provider.id}" has no thinking-budget parameter (only the anthropic engine does)` });
    }

    /*
     * Plan 167 F-01 + F-03 — 송신 전 예산 게이트. 판정은 순수 모듈(`decidePreSend`)이 하고, 여기는 그 판정이 요구하는 일
     * (훅 항목 축소 · 강제 압축 · 서버 계수)을 하는 자리다. 반복마다 **한 번**, `preStreamSteer` 처리 뒤 · `do {` 진입 전에
     * 부른다(정지 감시 · 절대 상한 타이머 시작 전 — semantic 압축이 거짓 "backend silent" 를 내지 않는다). `do` 안의 재시도
     * (무응답 · overflow · vision)는 게이트를 다시 타지 않는다 — 압축으로 본문이 바뀐 재시도만 `requestBudgetAfterChange` 로
     * `max_tokens` 와 보정 표본 `est` 를 다시 정한다.
     */
    const preSendGateMode: "enforce" | "warn" = this.options.settings.contextWindow.preSendGate === "warn" ? "warn" : "enforce";
    const configuredMaxTokens = this.options.settings.generation.maxOutputTokens;
    const unknownWindowMaxTokens = configuredMaxTokens > 0 ? configuredMaxTokens : undefined;
    let gateWindow = { tokens: resolvedCompactionWindowInfo.tokens, state: resolvedCompactionWindowInfo.state };
    // "응답 한도를 줄였다" 는 처음 한 번, 그 뒤에는 값이 뜻 있게(±max(512, 10%)) 바뀔 때만 다시 말한다(F-01, 리뷰 L-7 — 32K 창에서는
    // 상한이 늘 묶여 본문이 조금씩 자랄 때마다 값이 바뀌었고, 반복마다 같은 줄이 다시 떴다).
    let announcedOutputCap: number | undefined;
    /*
     * Plan 167 F-15 · 리뷰 M-6: 서버가 도구 호출 턴의 사고 재전송을 요구한다는 것을 이 run 에서 보았는가(provider 의 "reasoning echo retry"
     * 알림). 본 뒤로는 provider 가 같은 (origin, 모델)에 사고를 처음부터 싣는다 — 그 사고를 게이트 추정 · 서버 계수 본문 · F-04 표본 est 에
     * 넣는다. 빼면 est 가 실제보다 작아 r 이 부풀고, 창을 넘는 max_tokens 로 서버 400 이 났다.
     * 한계: 이전 run(다른 프로세스)이 배운 능력으로 provider 가 처음부터 싣는 경우는 provider 의 내부 기억이라 여기서 알 수 없다 —
     * 그 run 의 표본은 사고를 빼고 잰다(후속: provider 가 능력 조회를 export 하면 그것으로 바꾼다).
     */
    let reasoningEchoObserved = initialEchoScope !== undefined;
    /** provider 가 이 본문에 실을 수 있는 사고 — `MessageAdapter` 와 같은 규칙(assistant 도구 호출 턴마다 처음 찾은 호출 id 의 사고, 빈 글 제외). */
    const echoableReasoningTexts = (body: ChatMessage[]): string[] => {
      const scope = this.options.provider.reasoningEchoScope?.(effectiveModel || request.model);
      const identity = scope ?? this.options.provider.reasoningEchoIdentity?.(effectiveModel || request.model);
      const candidates = persistedReasoning.filter(item => !identity || item.scope === identity);
      if (scope) {
        reasoningEchoObserved = true;
      }
      // Before Smart Router selects a candidate, reserve the largest possible persisted echo for each
      // tool turn. These estimates never enter assistantReasoning: the actual provider filters auth/model scope.
      if (!scope && candidates.length) reasoningEchoObserved = true;
      if (reasoningByToolCallId.size === 0 && !candidates.length) return [];
      const texts: string[] = [];
      for (const message of body) {
        if (message.role !== "assistant" || !message.toolCalls?.length) continue;
        for (const toolCall of message.toolCalls) {
          const reasoning = reasoningByToolCallId.get(toolCall.id) ?? candidates
            .filter(item => item.toolCallId === toolCall.id)
            .reduce<string | undefined>((longest, item) => !longest || estimateTextWeight(item.text) > estimateTextWeight(longest) ? item.text : longest, undefined);
          if (reasoning) { texts.push(reasoning); break; }
        }
      }
      return texts;
    };
    /** 최종 송신 본문의 추정 — 보낼 메시지(보내지 않는 그림은 뺀 사본) + 실제 도구 스키마 직렬화(+ 실릴 사고). O(n) 한 번. */
    const measureRequestBody = () => {
      const bodyMessages = sendImages ? messages : withheldImages(messages);
      const requestTools = this.providerSpecs();
      const toolsJson = JSON.stringify(requestTools);
      const reasoningTexts = echoableReasoningTexts(bodyMessages);
      const reasoningWeight = reasoningTexts.reduce((sum, text) => sum + estimateTextWeight(text), 0);
      const echoed = reasoningEchoObserved ? reasoningTexts : [];
      // 하한식(F-04)과 문자 계열(리뷰 H-2)은 같은 글자 세기 한 번으로 — 판정 단계마다 다시 세지 않는다.
      const counts = scriptCounts(bodyMessages, toolsJson, echoed);
      return {
        bodyMessages,
        requestTools,
        toolsJson,
        // F-04 표본의 `est` 와 같은 식이다(직전 서버 실측을 섞지 않는다). 이미지는 `hydrateImages` 가 싣는 마지막 그림 메시지만 센다.
        est: Math.ceil(estimateMessagesWeight(bodyMessages) + estimateTextWeight(toolsJson) + (reasoningEchoObserved ? reasoningWeight : 0)),
        /** 아직 재전송을 보지 못했지만 provider 가 이 요청에서 실을 수도 있는 사고의 무게 — 시도 중 알림을 보면 표본 est 에 더한다. */
        pendingEchoWeight: reasoningEchoObserved ? 0 : Math.ceil(reasoningWeight),
        scriptLower: lowerBoundFromCounts(counts),
        calibrationKey: this.options.tokenCalibrationStore ? calibrationKeyDigest(compactionWindowKey, toolsJson, familyFromCounts(counts)) : undefined,
      };
    };
    const calibratedEstimate = (measured: ReturnType<typeof measureRequestBody>, serverCount?: number): CalibratedEstimate => estimateWithCalibration({
      est: measured.est,
      scriptLower: measured.scriptLower,
      calibration: measured.calibrationKey ? this.options.tokenCalibrationStore?.lookup(measured.calibrationKey) : undefined,
      serverCount,
    });
    const verdictFor = (estimate: CalibratedEstimate, flags: { injects: boolean; compacted: boolean; mode: "enforce" | "warn" }): PreSendVerdict => decidePreSend({
      window: gateWindow,
      promptLower: estimate.lower,
      promptUpper: estimate.upper,
      calibration: estimate.basis === "estimate-only" ? "none" : estimate.basis,
      safetyReserve: runBudget.safetyReserve,
      configuredMaxTokens,
      outputGoal: runBudget.outputGoal,
      minAnswerTokens: MIN_ANSWER_TOKENS,
      optionalInjectsRemaining: flags.injects,
      compactionAttempted: flags.compacted,
      mode: flags.mode,
    });
    const noteOutputCap = (maxTokens: number | undefined, estimate: CalibratedEstimate) => {
      const ceiling = configuredMaxTokens > 0 ? configuredMaxTokens : runBudget.outputGoal;
      if (maxTokens === undefined || maxTokens >= ceiling) return;
      if (announcedOutputCap !== undefined && Math.abs(maxTokens - announcedOutputCap) < Math.max(OUTPUT_CAP_REANNOUNCE_MIN_TOKENS, announcedOutputCap * OUTPUT_CAP_REANNOUNCE_RATIO)) return;
      announcedOutputCap = maxTokens;
      // `prompt ~N` 의 N 은 보정 토큰(보정 전에는 추정치 — 리뷰 L-7: 예전에는 하한식이라 실제보다 2~2.5배 작게 보였다).
      emit({ type: "status", timestamp: now(), runId, updateKey: "output-cap", message: `output cap reduced to ${maxTokens} tokens — window ${gateWindow.tokens}, prompt ~${estimate.point}` });
    };
    /**
     * 규칙 4 로 뺄 항목: retrieval 먼저, 다음 memory — 같은 종류는 뒤에 붙은 것부터. protected 는 빼지 않는다.
     * Plan 171 §6.4-4(V-25): 재개 스냅샷(`isResumeSnapshotMessage`)은 줄이지 않는다 — 훅 블록 본문과 정확히 같은 메시지만 찾으므로 스냅샷은
     * 이 경로에 들어오지 않는다(아래 `!isResumeSnapshotMessage` 는 그 사실을 고정하는 방어선).
     */
    const trimmableInjectIndex = (): number => {
      if (hookBlockContent === undefined || !messages.some((message) => message.role === "user" && message.content === hookBlockContent && !isResumeSnapshotMessage(message))) return -1;
      for (const kind of ["retrieval", "memory"] as const) {
        for (let index = hookInjectItems.length - 1; index >= 0; index -= 1) {
          if (hookInjectItems[index].kind === kind && !hookInjectItems[index].protected) return index;
        }
      }
      return -1;
    };
    /** Plan 170 §8.7 · 167 F-03 규칙 4 의 축소 순서: 회상 블록(한 단위) → retrieval → memory. */
    const recallBlockPresent = (): boolean => recallBlockContent !== undefined && messages.some((message) => message.role === "user" && message.content === recallBlockContent);
    const canTrimInjects = (): boolean => recallBlockPresent() || trimmableInjectIndex() >= 0;
    const trimOneInject = (): HookInjectItem | undefined => {
      if (recallBlockPresent()) {
        const recallAt = messages.findIndex((message) => message.role === "user" && message.content === recallBlockContent);
        const removed: HookInjectItem = { hookId: "context-recall", kind: "retrieval", text: recallBlockContent! };
        messages.splice(recallAt, 1);
        // 회상 항목은 `offered` 로 남는다(송신되지 않았다 — 다음 턴에 다시 후보).
        recallBlockContent = undefined;
        recallItems = [];
        clearEstimateCache(messages);
        return removed;
      }
      const index = trimmableInjectIndex();
      const at = messages.findIndex((message) => message.role === "user" && message.content === hookBlockContent);
      if (index < 0 || at < 0) return undefined;
      const [removed] = hookInjectItems.splice(index, 1);
      if (hookInjectItems.length === 0) {
        messages.splice(at, 1);
        hookBlockContent = undefined;
      } else {
        hookBlockContent = renderHookBlock(hookInjectItems);
        messages[at] = { ...messages[at], content: hookBlockContent };
      }
      clearEstimateCache(messages);
      return removed;
    };
    /** 이 요청의 `max_tokens` 와 F-04 표본 재료(est · 키 · 시도 중 사고 재전송을 보면 est 에 더할 무게). */
    type RequestBudget = { maxTokens: number | undefined; est: number; pendingEchoWeight: number; calibrationKey?: string; remainingInputBudgetTokens?: number };
    const budgetOf = (maxTokens: number | undefined, measured: ReturnType<typeof measureRequestBody> | undefined): RequestBudget =>
      ({ maxTokens, est: measured?.est ?? 0, pendingEchoWeight: measured?.pendingEchoWeight ?? 0, calibrationKey: measured?.calibrationKey });
    /*
     * Plan 170 §8.2 · 재검증 N-1 · N-3: 판정 직후의 남은 송신 예산 = `max(0, W − safetyReserve − promptUpper − minAnswerTokens)`. 출력 예약
     * (`maxTokens`)은 빼지 않는다 — 빼면 실사용에서 0 으로 무너진다. 소비처는 저장소 도구(복원 · 검색 반환 상한)뿐이고, 창을 모르면 없다.
     */
    const remainingInputBudgetOf = (estimate: CalibratedEstimate): number | undefined => (gateWindow.state === "known"
      ? Math.max(0, Math.floor(gateWindow.tokens - runBudget.safetyReserve - estimate.upper - MIN_ANSWER_TOKENS))
      : undefined);
    type GateOutcome =
      | ({ kind: "send" } & RequestBudget)
      | { kind: "block"; message: string }
      | { kind: "aborted" };
    const applyPreSendBudgetGate = async (): Promise<GateOutcome> => {
      // 1. 창을 모르면 종전 그대로 — 측정은 보정 표본이 필요할 때만 한다(F-04 와 같은 조건).
      if (gateWindow.state !== "known") {
        return { kind: "send", ...budgetOf(unknownWindowMaxTokens, this.options.tokenCalibrationStore ? measureRequestBody() : undefined) };
      }
      const capacity = gateWindow.tokens - runBudget.safetyReserve;
      const counter = serverCapabilities?.tokenCounter === "chat-input-tokens" ? this.options.serverCapabilityProbe : undefined;
      let measured = measureRequestBody();
      let serverCount: number | undefined;
      // 서버 계수는 판정 한 번에 최대 두 번(처음 · 본문이 바뀐 뒤) — 매 반복 · 매 단계 부르지 않는다(로컬 서버의 토크나이즈도 비용이다).
      let countsLeft = 2;
      let compactionAttempted = false;
      const steps: string[] = [];
      // 단계 상한: 뺄 수 있는 훅 항목 수 + 압축 1 + 판정 여유. 판정이 순수하므로 실제로는 이 안에서 끝난다.
      const maxSteps = hookInjectItems.length + 4;
      let estimate = calibratedEstimate(measured);
      let verdict: PreSendVerdict = verdictFor(estimate, { injects: false, compacted: true, mode: "warn" });
      for (let step = 0; step < maxSteps; step += 1) {
        estimate = calibratedEstimate(measured, serverCount);
        // 정확 계수(F-05): 상한이 정책 용량의 85%를 넘을 때만. 보정 표본이 없어 추정만으로 막게 되는 경우도 이 조건 안이다(규칙 6 단서).
        // Never send another auth scope's persisted text to a remote counter before router selection.
        const echoCountScopeKnown = !persistedReasoning.length || this.options.provider.reasoningEchoScope?.(effectiveModel || request.model) !== undefined;
        if (counter && echoCountScopeKnown && serverCount === undefined && countsLeft > 0 && estimate.upper > capacity * 0.85) {
          countsLeft -= 1;
          // 계수 본문은 provider 가 보낼 본문과 같게 — 사고 재전송을 본 뒤면 같은 어댑터 규칙으로 사고를 싣는다(리뷰 M-6).
          const countScope = this.options.provider.reasoningEchoScope?.(effectiveModel || request.model);
          const countMessages = toOpenAiMessages(measured.bodyMessages, reasoningEchoObserved ? { reasoningFor: (toolCallId) => reasoningByToolCallId.get(toolCallId)
            ?? persistedReasoning.filter(item => item.toolCallId === toolCallId && (!countScope || item.scope === countScope))
              .reduce<string | undefined>((longest, item) => !longest || estimateTextWeight(item.text) > estimateTextWeight(longest) ? item.text : longest, undefined) } : undefined);
          // 범위 밖 계수(하한식의 절반 미만 · 추정의 20배 초과)는 provider 쪽에서 버린다 — 추정 판정으로 간다(보안 리뷰 L-6).
          serverCount = await counter.countInputTokens(compactionProfile, effectiveModel, { messages: countMessages, tools: toOpenAiTools(measured.requestTools) }, request.abortSignal, serverCountSanityRange(measured.scriptLower, measured.est)).catch(() => undefined);
          if (request.abortSignal?.aborted) return { kind: "aborted" };
          if (serverCount !== undefined) {
            steps.push("count");
            estimate = calibratedEstimate(measured, serverCount);
          }
        }
        verdict = verdictFor(estimate, { injects: canTrimInjects(), compacted: compactionAttempted, mode: preSendGateMode });
        if (verdict.kind === "trim-injects") {
          const removed = trimOneInject();
          if (!removed) break;
          steps.push(`trim:${removed.kind}`);
          emit({ type: "status", timestamp: now(), runId, updateKey: "context-compaction", message: `pre-send budget: left out ${removed.kind} context "${removed.hookId}" so the request fits the ${gateWindow.tokens}-token window` });
          measured = measureRequestBody();
          serverCount = undefined;
          continue;
        }
        if (verdict.kind === "compact") {
          compactionAttempted = true;
          // 리뷰 M-8: 이 run 에서 게이트 압축이 진척 없이 끝난 크기에서 간격 하한만큼 자라지 않았으면 다시 시도하지 않는다(판정은 계속 —
          // 압축 시도 뒤의 규칙 6 · 7 이 정한다).
          if (gateCompactionFailedAtEst !== undefined && measured.est < gateCompactionFailedAtEst + runBudget.compactionIntervalTokens) {
            steps.push("compact-skipped");
            continue;
          }
          steps.push("compact");
          const estBeforeCompaction = measured.est;
          /*
           * 일곱 번째 압축 진입점 (Plan 166 §15.6 H-2): 송신 게이트의 강제 압축. F-02 의 시작 조건 · 보류 규칙을 받지 않는다(강제 경로).
           * Plan 168 의 원장(`ledgerCompactionOptions`, §8.3)을 다른 여섯 진입점과 같이 넘긴다. Plan 171 의 `journal?`(§6.3)은 그 착지 커밋이 더한다.
           */
          const gateCompact = await runContextPreflight(this.options.session, messages, this.options.settings.contextWindow, {
            reason: "pre-send-gate",
            forceCompact: true,
            lastInputTokens,
            profile: compactionProfile,
            effectiveModel,
            maxOutputTokens: this.options.settings.generation.maxOutputTokens,
            provider: this.options.provider,
            abortSignal: request.abortSignal,
            auxiliaryContextLoader: preCompactLoader("pre-send-gate"),
            learnedMaxTokens,
            serverWindowTokens,
            calibration: currentCalibration(),
            ...ledgerCompactionOptions,
          });
          noteCompaction(gateCompact.result, "pre-send-gate");
          // 요약 중 취소(V-43): 압축기는 `cancelled` 로 끝나고 아무것도 커밋하지 않는다. 본 요청도 보내지 않는다.
          if (request.abortSignal?.aborted) return { kind: "aborted" };
          if (!gateCompact.compacted) gateCompactionFailedAtEst = estBeforeCompaction;
          if (gateCompact.compacted) {
            messages = gateCompact.messages;
            clearEstimateCache(messages);
            lastInputTokens = 0;
            // Plan 171 §6.3: 압축 직후 pre-compact 체크포인트의 스냅샷(재측정 전에 — 게이트가 그 바이트까지 잰다).
            await injectSnapshot("after-compaction", true);
            emit({ type: "status", timestamp: now(), runId, updateKey: "context-compaction", message: "context auto-compacted before sending" });
            if (gateCompact.warning) emit({ type: "status", timestamp: now(), runId, updateKey: "context-compaction", message: gateCompact.warning });
            emit({ type: "contextWindow", timestamp: now(), runId, status: "compacted", estimatedTokens: estimateTokens(messages), maxTokens: gaugeWindow.tokens, windowSource: gaugeWindow.source, windowState: gaugeWindow.state, detail: compactionDetail(gateCompact.result) });
            measured = measureRequestBody();
            serverCount = undefined;
          } else if (gateCompact.warning) {
            emit({ type: "status", timestamp: now(), runId, updateKey: "context-compaction", message: gateCompact.warning });
          }
          continue;
        }
        break;
      }
      if (verdict.kind !== "send" && verdict.kind !== "block") {
        // 단계 상한에 닿았다(뺄 항목을 찾지 못함 등) — 압축 시도 뒤의 판정으로 끝낸다. 막을지는 같은 규칙(6)이 정한다.
        verdict = verdictFor(estimate, { injects: false, compacted: true, mode: preSendGateMode });
      }
      steps.push(verdict.kind);
      traceStep({ emit }, "context-budget", "pre-send-gate", {
        category: "provider",
        status: verdict.kind === "block" ? "blocked" : "ok",
        detail: `verdict=${verdict.kind} steps=${steps.join(">")} window=${gateWindow.tokens} lower=${estimate.lower} upper=${estimate.upper} basis=${estimate.basis}`
          + (verdict.kind === "send" ? ` maxTokens=${verdict.maxTokens ?? "none"}${verdict.warning ? ` warning=${verdict.warning}` : ""}` : ""),
        runId,
      });
      // 차단 문구에 창의 출처를 싣는다(보안 리뷰 M-1 · M-7 — 학습 · 서버 보고 창은 작업공간 캐시에서 온다).
      if (verdict.kind === "block") return { kind: "block", message: formatBudgetExceeded(verdict, MIN_ANSWER_TOKENS, resolvedCompactionWindowInfo.source) };
      if (verdict.kind !== "send") return { kind: "send", ...budgetOf(unknownWindowMaxTokens, measured), remainingInputBudgetTokens: remainingInputBudgetOf(estimate) };
      if (verdict.warning === "would-block") {
        announcedOutputCap = verdict.maxTokens;
        emit({ type: "status", timestamp: now(), runId, updateKey: "output-cap", message: `pre-send budget check (warn): even the lower-bound size ~${estimate.lower} tokens plus ${MIN_ANSWER_TOKENS} answer tokens exceeds the ${gateWindow.tokens}-token window — sending anyway with max_tokens ${verdict.maxTokens} (contextWindow.preSendGate=warn)` });
      } else {
        noteOutputCap(verdict.maxTokens, estimate);
      }
      return { kind: "send", ...budgetOf(verdict.maxTokens, measured), remainingInputBudgetTokens: remainingInputBudgetOf(estimate) };
    };
    /**
     * 재시도가 압축으로 본문을 바꾼 뒤(무응답 2회차 · overflow): 게이트를 다시 타지 않고 같은 규칙으로 `max_tokens` 와 표본 `est` 만
     * 다시 정한다. 막지 않는다(서버가 이미 답한 뒤의 복구 경로다) — 압축 시도 뒤 · warn 판정과 같다(규칙 7). 이 run 에서 더 작은 창을
     * 배웠으면(`adoptLearnedWindow`) 그 창으로 정한다(리뷰 L-3).
     */
    const requestBudgetAfterChange = (): RequestBudget => {
      if (gateWindow.state !== "known") return budgetOf(unknownWindowMaxTokens, this.options.tokenCalibrationStore ? measureRequestBody() : undefined);
      const measured = measureRequestBody();
      const estimate = calibratedEstimate(measured);
      const verdict = verdictFor(estimate, { injects: false, compacted: true, mode: "warn" });
      const maxTokens = verdict.kind === "send" ? verdict.maxTokens : unknownWindowMaxTokens;
      noteOutputCap(maxTokens, estimate);
      return { ...budgetOf(maxTokens, measured), remainingInputBudgetTokens: remainingInputBudgetOf(estimate) };
    };
    /**
     * 리뷰 L-3: 이 run 의 overflow 가 더 작은 창(학습 한계 `learned` · 서버가 밝힌 `n_ctx`)을 알려 주면 게이트 · 게이지 · 압축 예산을 그
     * 창으로 다시 정한다. 창을 몰랐거나 더 작아질 때만 바꾼다(아는 창이 한 run 안에서 커지지 않는다). 바꾸면 게이지에 `contextWindow`
     * 사건을 한 번 더 낸다. 캐시 출처 창의 하한(2,048 — `resolveWindow`)은 그대로 적용된다.
     */
    const adoptLearnedWindow = (learned: number | undefined, reportedServer: number | undefined): void => {
      if (learned === undefined && reportedServer === undefined) return;
      const nextLearned = smallerBound(windowLearnedMaxTokens, learned);
      const nextServer = smallerBound(serverWindowTokens, reportedServer);
      const next = resolveWindow(compactionProfile, effectiveModel, this.options.settings.contextWindow, nextLearned, nextServer);
      learnedMaxTokens = smallerBound(learnedMaxTokens, learned);
      if (next.state !== "known" || (resolvedCompactionWindowInfo.state === "known" && next.tokens >= resolvedCompactionWindowInfo.tokens)) return;
      windowLearnedMaxTokens = nextLearned;
      serverWindowTokens = nextServer;
      resolvedCompactionWindowInfo = next;
      resolvedCompactionWindow = next.tokens;
      runBudget = computeBudget(next, this.options.settings.contextWindow, this.options.settings.contextWindow.compaction, this.options.settings.generation.maxOutputTokens, 0);
      compactionTrigger = runBudget.trigger;
      gaugeWindow = next;
      gateWindow = { tokens: next.tokens, state: next.state };
      emit({ type: "contextWindow", timestamp: now(), runId, status: "ok", estimatedTokens: estimateTokens(messages), maxTokens: next.tokens, windowSource: next.source, windowState: next.state });
    };

    const maxIterations = Math.max(1, Math.min(this.options.settings.runtime.maxIterations, request.maxIterations ?? Number.POSITIVE_INFINITY));
    // Plan 132 (TRAP-6): `createDefaultSettings` REPLACES the whole `runtime` object rather than
    // merging it, so a caller that builds a partial one (the CLI does) arrives here with this field
    // undefined. Falling back to the shared default is what keeps VSIX and CLI on the same pacing
    // instead of silently disabling it on one host.
    const iterationDelayMs = Math.min(
      Math.max(this.options.settings.runtime.iterationDelayMs ?? DEFAULT_RUNTIME_ITERATION_DELAY_MS, 0),
      MAX_RUNTIME_ITERATION_DELAY_MS,
    );
    const iterationDelayWait = this.options.iterationDelayWaiter ?? sleep;
    /** True once a primary provider request has been issued in this run — see the gate below. */
    let primaryIterationStarted = false;
    let iteration = 0;
    let steerRollbacks = 0;
    let stalledAborted = false;
    try {
      while (iteration < maxIterations) {
        /*
         * 멈춤이 이미 왔으면 다음 반복을 시작하지 않는다 (QA1029 CLI-BUG-002).
         *
         * 도구 실행 중의 Ctrl+C 는 도구를 끊고, 도구 결과와 함께 이 반복이 끝난 뒤 루프가 다음 반복으로 넘어왔다. 아래
         * 경로 어디에도 이 시점의 멈춤 검사가 없었고(대기 · 계수 · 압축 갈래에만 있다), 시도마다 새로 만드는 시도용
         * AbortController 는 **이미 발화한** 'abort' 를 듣지 못해, 요청이 한 번 더 나가고 그 답이 출력된 뒤에야 끝났다
         * (실측 2/2: exit 130 까지 약 8 초, "반복 2: 백엔드에 요청 전송" 뒤 답 출력). 1803 줄의 "닿을 수 없는 상태" 라는
         * 주석은 이 경로를 놓쳤다.
         */
        if (request.abortSignal?.aborted) {
          stopReason = "aborted";
          break;
        }
        iteration += 1;
        textLenAtIterStart = text.join("").length;
        // C-01/C-03: mid-run compact — the shared semantic compactor finds a tool-pair-safe retain
        // boundary and truncates oversized tool results internally, so a single blocked window no
        // longer skips compaction entirely.
        if (iteration > 1) {
          // RC-16 (Plan 120): flush any unflushed streaming delta into `messages` BEFORE compacting.
          // The old code advanced flushedAssistantLength to "everything flushed" right after swapping
          // in the compacted array WITHOUT ever pushing the pending delta into messages, silently
          // discarding it. Flushing first makes it part of the snapshot the compactor sizes/summarizes.
          flushAssistantMessage(messages, text, flushedAssistantLength);
          flushedAssistantLength = text.join("").length;
          const midResult = await runContextPreflight(this.options.session, messages, this.options.settings.contextWindow, {
            reason: "mid-run",
            lastInputTokens,
            profile: compactionProfile,
            effectiveModel,
            maxOutputTokens: this.options.settings.generation.maxOutputTokens,
            provider: this.options.provider,
            abortSignal: request.abortSignal,
            auxiliaryContextLoader: preCompactLoader("mid-run"),
            learnedMaxTokens,
            serverWindowTokens,
            calibration: currentCalibration(),
            lastCompactionAfterTokens: runLastCompactionAfterTokens,
            ...ledgerCompactionOptions,
          });
          noteCompaction(midResult.result, "mid-run");
          if (midResult.compacted) {
            messages = midResult.messages;
            clearEstimateCache(messages);
            // H-01: the previous provider input-token count described the PRE-compaction context.
            // Reset it so the next preflight estimates the now-smaller working set instead of
            // re-compacting every iteration against a stale high value (over-compaction).
            lastInputTokens = 0;
            emit({ type: "status", timestamp: now(), runId, updateKey: "context-compaction", message: "context auto-compacted mid-run" });
            emit({ type: "contextWindow", timestamp: now(), runId, status: "compacted", estimatedTokens: estimateTokens(messages), maxTokens: gaugeWindow.tokens, windowSource: gaugeWindow.source, windowState: gaugeWindow.state, detail: compactionDetail(midResult.result) });
            flushedAssistantLength = text.join("").length;
            // Plan 171 §6.3: 반복 중 압축 — 배열 끝(마지막 tool 결과 뒤)에 pre-compact 체크포인트의 스냅샷.
            await injectSnapshot("after-compaction", true);
          }
        }
        // Plan 132: iteration pacing. Placed AFTER the mid-run preflight above and BEFORE the main
        // attempt because both neighbours matter: semantic compaction can itself call the provider
        // (§2.9), so waiting before it would not space out the main request; and the stall/first-token
        // watchdogs start inside the `do` block below (§2.4), so waiting there would read as backend
        // silence. The condition is `primaryIterationStarted`, NOT `iteration > 1` — steering rolls
        // `iteration` back (`iteration -= 1` further down), so the second real primary request can
        // still carry iteration === 1 (§2.2 / TRAP-3).
        if (primaryIterationStarted && iterationDelayMs > 0) {
          emit({ type: "status", timestamp: now(), runId, message: `pacing: waiting ${iterationDelayMs}ms before the next request`, updateKey: "iteration-delay" });
          await iterationDelayWait(iterationDelayMs, request.abortSignal);
          // The waiter RESOLVES on abort rather than rejecting (same contract as the rate-limit
          // backoff at the bottom of this file), so this re-check is mandatory. Without it a Stop
          // pressed during the wait would fall through and issue one more provider request. Setting
          // stopReason explicitly matters too: `break` alone would leave the initial "final_answer"
          // in place and the empty-response normalization near the end of run() would relabel it
          // `empty_response`. No symmetric pre-wait check: an abort raised before this point already
          // ends the run earlier in the loop, so a guard here would be for an unreachable state.
          if (request.abortSignal?.aborted) {
            stopReason = "aborted";
            break;
          }
        }
        /*
         * 반복 진행 상황은 **한 줄이 갱신되는 것**이지 줄이 쌓이는 것이 아니다 (10회차 R10-5).
         *
         * 두 가지를 고쳤다.
         *
         * 1. `/${maxIterations}`를 뺐다. `iteration 1/99`의 99는 내부 상한(`runtime.maxIterations`)
         *    이고 사용자가 할 수 있는 일이 없다. 실측 화면에서 이 줄은 "99번 돌 수도 있다"로
         *    읽혀 불안만 줬다. 값이 궁금한 사람은 설정에서 본다.
         * 2. `updateKey`를 달았다. 이 기제는 이미 stall 경고가 쓰던 것이고("update one card in
         *    place instead of stacking a new one per tick"), 반복 상태야말로 매 반복 새 카드가
         *    아니라 같은 카드가 갱신되어야 하는 것이다. 확장 webview는 `updateKey`가 없으면
         *    반복마다 `TASK` 카드를 하나씩 쌓아 대화 기록을 로그 덤프로 만들었다.
         *
         * 아래 "sending request to backend"도 같은 키를 쓴다 — 한 반복 안에서 준비→전송은
         * 이어지는 한 상태이고, 두 줄로 나뉠 이유가 없다.
         *
         * 옛 형식(`iteration N/M: preparing`)의 번역 규칙은 `runtimeMessages.ts`에 그대로 둔다.
         * 이미 기록된 실행 로그를 다시 읽을 때 필요하다.
         */
        // 번호는 라운드의 앞선 run() 반복에 이어 붙인다(`iterationsBefore`, 라운드 밖은 0) — 같은 단계의 연장 런이 1 로 되감기지 않는다.
        // 형식은 그대로라 번역 규칙 · 웹뷰 · TTY 가 바뀌지 않는다 (2026-10-21).
        emit({ type: "status", timestamp: now(), runId, message: `iteration ${iterationsBefore + iteration}: preparing`, updateKey: "iteration" });
        // Every path from here reaches the provider attempt loop, so this marks "a primary request has
        // been issued in this run" for the pacing gate above. Deliberately not reset by steering: the
        // point is that a real request already went out, whatever the counter says afterwards.
        primaryIterationStarted = true;
        let hadTool = false;
        // Plan 123 F-06: mirrors `hadTool` for the purposes of the end-of-iteration `!hadTool` break
        // below — a first-time malformed-tool-call repair counts as legitimate in-run activity that
        // earns the model one more iteration to retry, same as a real tool call would. Without this,
        // the repair message injected into `messages` was pushed but the run ended before any
        // provider call could ever see it (line ~1138 broke the loop on `!hadTool` regardless).
        let toolCallErrorRepaired = false;
        // F-05 (Plan 124): the plan-decomposition run exists solely to obtain ONE valid
        // plan_decompose tool call (invariant §4-6). When that call succeeds, this flag ends the
        // run right after the tool result so a following narration-only iteration cannot trip
        // required-tool recovery and call plan_decompose a second time (RC-04). Scoped to
        // runPurpose="plan-decomposition" so no other run's tool loop changes.
        let decomposeOneShotDone = false;
        let steered = false;
        const preStreamSteer = this.drainSteer();
        if (preStreamSteer) {
          flushAssistantMessage(messages, text, flushedAssistantLength);
          flushedAssistantLength = text.join("").length;
          messages.push({ role: "user", content: preStreamSteer });
          // `boundary` — 호스트가 끼어든 말을 대화의 정확한 자리에 세우는 경계 (2026-10-22 QA 후속, G-5(a) · review19 M-2).
          emit({ type: "status", timestamp: now(), runId, message: `steering injected: ${truncate(preStreamSteer)}`, boundary: STEERING_INJECTED_BOUNDARY });
        }
        /*
         * Plan 167 F-03: 송신 전 예산 게이트 — 이 반복의 **최종 송신 본문**(훅 주입 · steering · 도구 스키마 · 그림까지 붙은 뒤)으로
         * 한 번 판정한다. 타이머가 시작되기 전이라 게이트의 강제 압축이 정지 감시에 잡히지 않는다. 막으면 throw 하지 않고 종료
         * 사유로 끝낸다(throw 하면 FailureKind 가 context_overflow 로 오분류한다). 원인 문장은 호스트가 `describeRunStop` 에 넘긴다.
         */
        const gate = await applyPreSendBudgetGate();
        if (gate.kind === "aborted") {
          stopReason = "aborted";
          break;
        }
        if (gate.kind === "block") {
          stopReason = "context_budget_exceeded";
          emit({ type: "error", timestamp: now(), runId, message: gate.message, fatal: true });
          break;
        }
        // F-01: 이 반복의 요청 `max_tokens` 와 F-04 표본 재료. 압축으로 본문을 바꾼 재시도만 다시 정한다.
        let requestMaxTokens = gate.maxTokens;
        let requestEstimate = gate.est;
        let requestPendingEchoWeight = gate.pendingEchoWeight;
        let requestCalibrationKey = gate.calibrationKey;
        let requestRemainingInputBudget = gate.remainingInputBudgetTokens;
        const adoptRequestBudget = (budget: RequestBudget, keepMaxTokens = false) => {
          if (!keepMaxTokens) requestMaxTokens = budget.maxTokens;
          requestEstimate = budget.est;
          requestPendingEchoWeight = budget.pendingEchoWeight;
          requestCalibrationKey = budget.calibrationKey;
          requestRemainingInputBudget = budget.remainingInputBudgetTokens;
        };
        let attempt = 1;
        // 2026-11-04 QA BUG-035: 이 모델 요청의 첫 시도 시각 — `--timeout` 의 시간 예산(`retry.budgetMs`)은 재시도까지 포함해 여기서 잰다.
        const providerCallStartedAt = Date.now();
        // QA1029 T2: 이 반복에서 복구 안내를 이미 낸 실패 종류 — provider 재시도 블록이 종류마다 한 번만 낸다.
        const recoveryNoticedKinds = new Set<string>();
        let retryProviderIteration = false;
        const forceToolChoiceThisIteration = forceToolChoiceNextIteration;
        forceToolChoiceNextIteration = false;
        do {
          retryProviderIteration = false;
          let attemptHadOutput = false;
          let reportedFirstToken = false;
          // F-15: 이 시도의 사고 — 이 시도의 도구 호출 턴에 붙인다. 실패한 시도의 사고는 다음 시도로 넘어가지 않는다.
          let attemptReasoning = "";
          /*
           * 한 시도의 병렬 도구 호출은 **모두** 같은 사고에 맵핑한다(리뷰 L-1). 런타임은 병렬 호출을 assistant 메시지 하나씩으로 쪼개 기록하므로,
           * 첫 호출에만 붙이고 비우면 둘째부터의 도구 호출 턴은 사고 없이 나가 그것을 요구하는 서버가 400 을 냈다. 같은 사고가 턴마다 실리는
           * 만큼 본문이 커진다 — 그 무게는 게이트 추정에 들어간다(`echoableReasoningTexts`, 리뷰 M-6).
           */
          const rememberToolTurnReasoning = (toolCallId: string): void => {
            if (!attemptReasoning || !toolCallId) return;
            reasoningByToolCallId.set(toolCallId, attemptReasoning);
            evictOldest(reasoningByToolCallId, MAX_ECHO_REASONING_TURNS);
          };
          emit({
            type: "status", timestamp: now(), runId,
            message: attempt > 1
              ? `iteration ${iterationsBefore + iteration}: retrying request to backend (attempt ${attempt}) : "${lastActivity}"`
              : `iteration ${iterationsBefore + iteration}: sending request to backend : "${lastActivity}"`,
            updateKey: "iteration",   // 바로 위 "preparing"과 같은 카드다 (R10-5)
          });
          // Stall watch: the provider's idle watchdog aborts a silent stream eventually, but until
          // then the user sees nothing. Emit a periodic status while no provider event has arrived
          // so VSIX/CLI surface "backend silent for Ns" instead of appearing frozen.
          const stallWarnMs = this.options.settings.runtime.stallWarnMs ?? 15000;
          const idleAbortMs = this.options.settings.runtime.streamIdleTimeoutMs || this.options.settings.requestTimeoutMs;
          // Plan 113 (F-1): local LLM prompt-eval emits NO stream events, so before the first provider
          // event a healthy request looks identical to a dead one. Use a separate (usually longer)
          // abort window until the first event arrives. Plan 119 (F-02): this is the OWNER deadline in
          // its own right when set (>0) — it must NOT be widened by idleAbortMs/requestTimeoutMs (the
          // previous Math.max() let a large request timeout silently inflate a smaller configured
          // first-token window, e.g. requestTimeout=900s made a configured 300s first-token window
          // wait a full 900s before aborting).
          const configuredFirstTokenMs = this.options.settings.runtime.firstTokenTimeoutMs ?? 300000;
          const firstTokenAbortMs = configuredFirstTokenMs > 0 ? configuredFirstTokenMs : idleAbortMs;
          const absoluteAttemptMs = Math.min(
            Math.max(this.options.settings.runtime.absoluteProviderAttemptTimeoutMs ?? 1_800_000, 60_000),
            7_200_000,
          );
          let firstProviderEventSeen = false;
          let lastProviderEventAt = Date.now();
          // Per-attempt abort controller so the stall watch can actually kill the stream when the
          // idle timeout fires, without affecting the outer request's abort signal.
          const iterAbortController = new AbortController();
          stalledAborted = false;
          // Forward outer aborts to the per-attempt controller. Keep a reference so the finally can
          // detach it — otherwise each attempt leaks a listener on the long-lived request.abortSignal
          // (Node warns past 10), retaining the dead controller until the whole run ends.
          const forwardAbort = () => iterAbortController.abort();
          if (request.abortSignal) {
            // QA1029 CLI-BUG-002: 이미 멈춘 신호의 'abort' 는 다시 오지 않는다 — 리스너만 걸면 이 시도는 끊을 수 없는 요청이 된다.
            if (request.abortSignal.aborted) forwardAbort();
            request.abortSignal.addEventListener("abort", forwardAbort, { once: true });
          }
          // W-01: within-iteration text repetition state. iterCharsSoFar is a running counter so the
          // hot per-delta path stays O(1) — the expensive text.join() only runs when the gate trips.
          let withinIterLastCheckLen = 0;
          let iterCharsSoFar = 0;
          // Hidden-output liveness (provider "activity" events): first-seen time and last status
          // emission, so long tool-call-argument/thinking generation shows throttled progress
          // instead of reading as backend silence.
          let hiddenStreamingSince = 0;
          let lastHiddenStatusAt = 0;
          /*
           * 이 시도가 **언제 시작됐는지** (11회차 R11-3 후속, 사용자 결정 C).
           *
           * 정지 감시는 `lastProviderEventAt` 기준 **무응답**일 때만 말한다. 실측 251초짜리
           * 응답은 서로 다른 이모지를 쉬지 않고 흘렸으므로 `silentMs`가 매번 0으로 돌아갔고,
           * 그래서 4분 내내 한 마디도 나오지 않았다. 숨은 출력(`activity`)에는 이미
           * "backend streaming … for Ns"가 있는데 **보이는 텍스트에는 대응물이 없었다.**
           *
           * 상한(`absoluteProviderAttemptTimeoutMs`, 기본 30분)은 사용자 결정에 따라 **그대로
           * 둔다** — 정당하게 오래 걸리는 작업을 죽이지 않기 위해서다. 대신 오래 걸리는 중이라는
           * 사실과 경과·상한을 말한다. 불만은 "오래 걸린다"가 아니라 "오래 걸리는데 아무 말이
           * 없다"였다.
           *
           * `absoluteAttemptStartedAt`을 쓰지 않는 이유는 그것이 이 타이머보다 **아래에서**
           * 선언되기 때문이다. 같은 시각을 두 번 재지 않도록 그쪽이 이 값을 받아 쓴다.
           */
          const attemptWallStartedAt = Date.now();
          let lastElapsedNoticeAt = 0;
          // While a tool runs (e.g. multi_agent spawning sub-agents for minutes) no provider events
          // arrive, so the backend-silent watch would falsely report "backend silent for Ns". Track the
          // active tool so the stall tick reports the tool is working instead of implying a frozen backend.
          let activeToolCall: { name: string; since: number } | undefined;
          // Plan 117 F-03: `stallWarnMs=0` must silence only the periodic "backend silent" WARNING, not
          // the idle/first-token ABORT check itself — previously the whole timer was gated on
          // `stallWarnMs > 0`, so setting it to 0 disabled every runtime-side abort and left a hung
          // stream to run until the provider's own (possibly misconfigured) timeout, or forever. Keep
          // the timer running whenever there is any abort window OR warnings are enabled; when warnings
          // are off, poll at a bounded default interval so the abort still fires promptly.
          const warnStalls = stallWarnMs > 0;
          const stallCheckIntervalMs = warnStalls ? stallWarnMs : 5000;
          const stallTimer = (warnStalls || idleAbortMs > 0 || firstTokenAbortMs > 0)
            ? setInterval(() => {
                if (activeToolCall) {
                  // A run blocked on the user's approval used to be silent for
                  // as long as the prompt stood — the permission wait happens
                  // before the tool watchdog starts, and this branch turns off
                  // the idle and wall-clock aborts, so nothing else spoke. From
                  // outside it was indistinguishable from a hang. The wait is
                  // legitimate and is NOT shortened here; only the silence is.
                  if (awaitingApprovalSince !== undefined) {
                    const waitingMs = Date.now() - awaitingApprovalSince;
                    // Reuse the user's own "tell me when things are slow"
                    // threshold rather than inventing a second knob; fall back
                    // only when stall warnings are switched off entirely.
                    const noticeAtMs = warnStalls ? stallWarnMs : APPROVAL_WAIT_NOTICE_MS;
                    if (waitingMs >= noticeAtMs) {
                      emit({
                        type: "status", timestamp: now(), runId,
                        message: `waiting ${Math.round(waitingMs / 1000)}s for your approval of ${activeToolCall.name}`,
                        updateKey: "stall",
                      });
                    }
                    return;
                  }
                  if (warnStalls) {
                    const runningMs = Date.now() - activeToolCall.since;
                    if (runningMs >= stallWarnMs) {
                      emit({
                        type: "status", timestamp: now(), runId,
                        message: `tool ${activeToolCall.name} running for ${Math.round(runningMs / 1000)}s`,
                        updateKey: "stall",
                      });
                    }
                  }
                  return;
                }
                const silentMs = Date.now() - lastProviderEventAt;
                // Plan 113 (F-1): before the first provider event use the (longer) first-token window.
                const abortAtMs = firstProviderEventSeen ? idleAbortMs : firstTokenAbortMs;
                const abortLabel = firstProviderEventSeen ? "idle" : "first-token";
                // Abort check runs independently of warnStalls (F-03). The abort status is always
                // emitted (even when warnings are off) so the user still learns WHY the stream stopped.
                if (abortAtMs > 0 && silentMs >= abortAtMs && !stalledAborted) {
                  stalledAborted = true;
                  // F-03 (Plan 119): record which deadline stage tripped, for the run's diagnostic.
                  runDeadlineStage = firstProviderEventSeen ? "mid-stream" : "first-token";
                  runEffectiveDeadlineMs = abortAtMs;
                  iterAbortController.abort();
                  emit({
                    type: "status", timestamp: now(), runId,
                    message: `backend idle ${Math.round(silentMs / 1000)}s — aborting stream (${abortLabel} timeout ${Math.round(abortAtMs / 1000)}s; resends left ${Math.max(0, MAX_IDLE_ABORT_RECOVERIES - idleAbortRecoveries)})`,
                    updateKey: "stall",
                  });
                } else if (warnStalls && silentMs >= stallWarnMs) {
                  /*
                   * QA1029 T2(CLI-BUG-013 · VSCODE-BUG-005): 남은 재전송 수를 함께 말한다. 종전 문장은 "600초가 지나면 자동으로 중단" 이라고
                   * 했지만, 중단 뒤 아래 `catch` 가 같은 요청을 `MAX_IDLE_ABORT_RECOVERIES`(2)번 더 보냈다 — 실제 상한은 그 세 배였다.
                   */
                  emit({
                    type: "status", timestamp: now(), runId,
                    message: `backend silent for ${Math.round(silentMs / 1000)}s (stall watch; ${abortLabel} abort at ${Math.round(abortAtMs / 1000)}s; resends left ${Math.max(0, MAX_IDLE_ABORT_RECOVERIES - idleAbortRecoveries)})`,
                    updateKey: "stall",
                  });
                } else if (warnStalls) {
                  /*
                   * 조용하지 않은데 오래 걸리는 경우 (사용자 결정 C).
                   *
                   * 위 두 갈래는 **무응답**을 다룬다. 이 갈래는 그 반대다 — 서버가 계속 보내고
                   * 있어서 정지 감시가 발화하지 않는 상태. 실측 251초가 정확히 여기였다.
                   *
                   * 같은 `updateKey`를 쓰므로 카드가 늘지 않는다. 두 갈래는 서로 배타적이다:
                   * 어느 순간이든 스트림은 조용하거나 흐르거나 둘 중 하나이고, 카드는 그때의
                   * 사실을 말한다.
                   *
                   * `stallWarnMs`를 임계값 겸 주기로 재사용한다 — "느리면 알려 달라"는 사용자
                   * 자신의 손잡이이고, 두 번째 손잡이를 만들 이유가 없다(바로 위 승인 대기
                   * 갈래가 같은 근거로 같은 값을 쓴다).
                   */
                  const elapsedMs = Date.now() - attemptWallStartedAt;
                  if (elapsedMs >= stallWarnMs && Date.now() - lastElapsedNoticeAt >= stallWarnMs) {
                    lastElapsedNoticeAt = Date.now();
                    emit({
                      type: "status", timestamp: now(), runId,
                      message: `backend responding for ${Math.round(elapsedMs / 1000)}s (attempt limit ${Math.round(absoluteAttemptMs / 1000)}s)`,
                      updateKey: "stall",
                    });
                  }
                }
              }, stallCheckIntervalMs)
            : undefined;
          // The idle deadline is refreshed by every valid event. This separate
          // cap is intentionally not refreshed, closing the valid-delta
          // trickle path that otherwise prevents termination forever.
          let absoluteAttemptTimedOut = false;
          // 위 경과 알림과 **같은 시각**을 쓴다. 두 번 재면 두 값이 미묘하게 달라져, 알림이
          // 말하는 경과와 상한이 실제로 재는 경과와 어긋난다.
          const absoluteAttemptStartedAt = attemptWallStartedAt;
          const absoluteAttemptTimer = setInterval(() => {
            // A tool call has its own watchdog and the enclosing run has its
            // own wall deadline. Do not cut a legitimate long tool merely
            // because the preceding provider stream has ended.
            if (activeToolCall || Date.now() - absoluteAttemptStartedAt < absoluteAttemptMs) return;
            absoluteAttemptTimedOut = true;
            runDeadlineStage = "wall";
            runEffectiveDeadlineMs = absoluteAttemptMs;
            iterAbortController.abort();
            emit({
              type: "status",
              timestamp: now(),
              runId,
              message: `provider attempt exceeded ${Math.round(absoluteAttemptMs / 1000)}s; aborting stream`,
              updateKey: "stall",
            });
          }, Math.min(5_000, absoluteAttemptMs));
          absoluteAttemptTimer.unref?.();
          runProviderAttempts += 1;
          /*
           * Provider 시도 경계 계측 (GUI_Plan 46 S6, G2 잔여).
           *
           * 종전에는 **실패(`retry`)만** 로그에 남았다. 성공한 요청이 어느 프로필·모델로 갔고
           * 얼마나 걸렸는지는 어디에도 없어서, "느리다"·"엉뚱한 모델로 갔다"를 로그로 확인할
           * 방법이 없었다.
           *
           * 프롬프트·응답 본문은 싣지 않는다 — 모델 이름, 시도 번호, 소요, 결과만(§2 D-6).
           * `detail` 레벨에서 영속화된다(`TRACE_CATEGORY.provider`).
           */
          const providerLabel = this.options.settings.activeProfileId || "provider";
          const attemptStartedAt = Date.now();
          // Plan 173 §4.4: 이 시도의 번호 — 재시도 분기가 `finally` 전에 `attempt` 를 올리므로 지표는 시작 때 값을 쓴다.
          const attemptNumber = attempt;
          const memorySampler = contextStore?.active ? new RequestMemorySampler() : undefined;
          /*
           * 이미지를 실어 보낸다면 **몇 장 · 몇 바이트인지** 남긴다 (GUI_Plan 52 §3.2.6, 55회차 D).
           *
           * 그림은 한 턴 안에서 provider 반복마다 다시 실린다 — 모델이 작업 도중 그림을 잃지
           * 않으려면 그래야 하지만, 도구 왕복이 많은 실행은 그만큼 곱해진다. 55회차 실측에서
           * 5장 첨부 한 턴이 요청 4회에 회당 ~270 KB 였다.
           *
           * 그 비용은 지금까지 **어디에도 보이지 않았다.** 동작을 바꾸는 대신 값을 남겨,
           * "왜 이 실행이 비쌌나" 를 나중에 답할 수 있게 한다. 경로도 본문도 싣지 않는다 —
           * 세는 것은 개수와 바이트뿐이다.
           */
          const outboundImages = sendImages
            ? messages.reduce<{ count: number; bytes: number }>((acc, message) => {
                if (!message.images?.length) return acc;
                return { count: message.images.length, bytes: message.images.reduce((sum, image) => sum + image.bytes, 0) };
              }, { count: 0, bytes: 0 })
            : { count: 0, bytes: 0 };
          traceStep({ emit }, providerLabel, `attempt ${attempt}`, {
            category: "provider",
            status: "started",
            detail: `iteration ${iteration}, model=${effectiveModel || request.model || "(default)"}`
              + (outboundImages.count > 0 ? `, images=${outboundImages.count} bytes=${outboundImages.bytes}` : ""),
            runId,
          });
          let attemptOutcome = "error";
          // Plan 167 F-04: 이 시도의 표본 재료 — 보낸 본문의 추정치·보정 키, 서버가 센 입력 토큰(캐시 적중분 포함).
          let attemptRequestEstimate = 0;
          // 리뷰 M-6: 이 시도 중 provider 가 사고 재전송을 알리면 표본 est 에 더할 무게(보낸 본문의 실릴 수 있는 사고).
          let attemptPendingEchoWeight = 0;
          let attemptCalibrationKey: string | undefined;
          let attemptPromptTokens = 0;
          // Plan 173 §4.4: 요청 지표의 재료 — 첫 사건 시각(TTFT) · 이 시도의 서버 보고 usage(없으면 미제공 — 0 이 아니다).
          let attemptFirstEventAt = 0;
          let attemptUsage: RuntimeUsage | undefined;
          // 관측 전용(사건 · 세션에 싣지 않는다): OpenAI 호환의 입력 안 캐시 적중 수, llama.cpp 계열 `timings`(Plan 173 §4.5).
          let attemptCachedInputTokens: number | undefined;
          let attemptServerTimings: { promptMs?: number; promptTokens?: number; cachedTokens?: number } | undefined;
          try {
        /*
         * GUI_Plan 52 B-2: 이미지 바이트는 **보내는 순간에만** 채운다.
         *
         * `hydrateImages` 는 새 배열을 만들고 `messages` 를 건드리지 않는다. 그래서
         * 세션 파일·되돌리기 체크포인트에 base64 가 새지 않는 것을 타입이 아니라
         * 구조가 보장한다. 이미지가 없는 대화에서는 **입력 배열을 그대로** 돌려주므로
         * 이 기능을 쓰지 않는 실행은 한 글자도 달라지지 않는다.
         */
        const outbound = sendImages
          ? await hydrateImages(messages, (image) => this.readAttachmentImage(image))
          : withheldImages(messages);
        /*
         * 2026-11-08 중복 `read_file` 그림자 측정 — 보내는 사본(`outbound`)을 읽기만 하고 바꾸지 않는다. 계산은 실행 로그가 가장 상세한
         * `trace` 일 때만 한다(그 수준에서만 남으므로 그 밖에서는 비용만 든다). 새 설정 키는 없다. 압축 판정용 `messages` 는 보지 않는다.
         */
        if (this.options.settings.logging?.execution?.level === "trace") {
          // 계측은 실행을 바꾸지 않는다 — 깨진 히스토리(이름 없는 도구 호출 등)에서 계산이 던져도 삼킨다(검토 LOW, AGENTS.md §8.3.6).
          try {
            const shadowStarted = Date.now();
            const shadow = findDuplicateReads(outbound);
            traceStep({ emit }, "context-dedup-shadow", "read-file-duplicates", {
              status: "ok",
              detail: `duplicates=${shadow.count} savedBytes=${shadow.savedBytes} readResults=${shadow.readResults} readBytes=${shadow.readBytes} ms=${Date.now() - shadowStarted}`,
              runId,
            });
          } catch {
            // 측정 실패는 기록하지 않는다 — 요청은 그대로 나간다.
          }
        }
        const requestTools = this.providerSpecs();
        // Plan 169 §4: 도구 출력 게이트의 실행 문맥 — 요청마다(창이 run 중에 줄 수 있고 도구 목록은 이 요청의 것이다).
        // Plan 170 §8.2: 저장소 도구도 같은 문맥(남은 송신 예산 · 작업 뷰 envelope 의 세대 조회)을 읽는다.
        if (this.options.toolExecutor.outputGateEnabled || this.options.toolExecutor.contextToolsEnabled) {
          this.options.toolExecutor.setRunContext({
            ...(resolvedCompactionWindowInfo.state === "known" ? { windowTokens: resolvedCompactionWindowInfo.tokens } : {}),
            visibleToolNames: requestTools.map((spec) => spec.name),
            ...(typeof gateImplicitIntent === "string" && gateImplicitIntent.trim() ? { implicitIntent: gateImplicitIntent } : {}),
            ...(requestRemainingInputBudget !== undefined ? { remainingInputBudgetTokens: requestRemainingInputBudget } : {}),
            ...(this.options.toolExecutor.contextToolsEnabled ? { findEnvelopeGeneration: (artifactId: string) => envelopeGenerationOf(messages, artifactId) } : {}),
            // Plan 172 §12: 블록 모드면 작업 뷰의 블록 렌더(구조화 필드)로 "격리된 이전 저장소" 판정.
            ...(this.options.toolExecutor.contextToolsEnabled && blocksPort ? { findBlockInView: (blockId: string) => renderedBlockIds(messages).has(blockId) } : {}),
          });
        }
        if (this.options.tokenCalibrationStore) {
          /*
           * Plan 167 F-04: 표본의 `est` 는 **송신 전 게이트(F-03) 판정 위치의 최종 송신 본문 추정치**다 — 보낼 메시지(보낼 그림 포함)와
           * 실제 도구 스키마. 직전 서버 실측(`lastInputTokens`)을 섞지 않는다(리뷰 H1). 압축으로 본문을 바꾼 재시도(무응답 2회차 ·
           * overflow)와 그림을 뺀 재시도(vision)는 아래 복구 갈래가 같은 식으로 다시 정해 둔다.
           */
          attemptRequestEstimate = requestEstimate;
          attemptPendingEchoWeight = requestPendingEchoWeight;
          attemptCalibrationKey = requestCalibrationKey;
        }
        for await (const event of this.options.provider.stream({
          messages: outbound,
          tools: requestTools,
          abortSignal: iterAbortController.signal,
          model: request.model,
          temperature: this.options.settings.generation.temperature,
          topP: this.options.settings.generation.topP,
          topK: this.options.settings.generation.topK,
          // Bound a single response's output so a degenerate local model cannot generate until the
          // context window fills (llama.cpp/Ollama default to unlimited when max_tokens is omitted).
          // Plan 167 F-01: 창을 알면 송신 전 게이트가 남은 공간에 맞춘 값(사용자 상한 이하), 모르면 종전 그대로의 설정값.
          maxTokens: requestMaxTokens,
          thinkingBudget,
          thinkingLevel,
          // Force tool choice only for the initial/recovery turn that needs action. After a tool call,
          // later iterations use auto so the model can finish with a final answer.
          toolChoice: forceToolChoiceThisIteration ? inferredToolChoice : request.toolChoice === "auto" ? "auto" : undefined,
          // Plan 167 F-15: run 메모리의 도구 호출 턴 사고 — 실을지는 provider 가 능력으로 정한다.
          ...(reasoningByToolCallId.size > 0 ? { assistantReasoning: reasoningByToolCallId } : {}),
          ...(persistedReasoning.length ? { persistedReasoning } : {}),
        })) {
          lastProviderEventAt = Date.now();
          if (attemptFirstEventAt === 0) attemptFirstEventAt = lastProviderEventAt;
          firstProviderEventSeen = true;
          runFirstProviderEventSeen = true;
          /*
           * Plan 171 §6.4-4 · 170 §8.7: 이 요청에 실린 스냅샷 · 회상은 provider 가 첫 사건을 돌려준 뒤에야 `sent` 다(송신 실패 · 게이트 차단은
           * `offered` 로 남아 다음 run 에 다시 후보). 쓰기는 기다리지 않고 run 끝에서 모은다.
           */
          if (snapshotDelivery && journal && clientInstanceId && ledgerSessionId) {
            const delivered = snapshotDelivery;
            snapshotDelivery = undefined;
            deliveryWrites.push(journal.markSent(ledgerSessionId, clientInstanceId, delivered.checkpointId, delivered.digest).catch(() => undefined));
          }
          if (recallItems.length > 0 && recallBlockPresent()) {
            const delivered = recallItems;
            recallItems = [];
            const opened = contextStore?.store();
            if (opened && ledgerSessionId) deliveryWrites.push(markRecallSent(opened.store, opened.scope, ledgerSessionId, delivered).catch(() => undefined));
          }
          if (request.abortSignal?.aborted) {
            /*
             * 멈춘 뒤 provider 가 내놓는 글은 **이미 받은 답의 끝**이다 (종합 QA 2026-10-17, BUG-039). OpenAI 호환 provider 는
             * `<tool_call` 표식을 놓치지 않으려 마지막 9글자를 쥐고 있다가 중단되면 그것을 내놓는다(R20-1). 여기서 그 사건을
             * 버려서 중단한 답이 화면과 저장본 모두 "SLOW5 SLO" 처럼 단어 중간에서 잘렸다. 글만 받고, 다른 사건은 그대로 버린다.
             */
            if (event.type === "text-delta" && event.text) {
              text.push(event.text);
              emit({ type: "text-delta", timestamp: now(), runId, text: event.text });
            }
            stopReason = "aborted";
            break;
          }
          if (event.type === "reasoning-delta") {
            /*
             * 사고도 "백엔드가 응답하고 있다" 는 사실이다 (105회차).
             *
             * 이 한 줄이 없어서 화면이 거짓말을 했다 — 서버가 1.4MB 를 흘리는 동안
             * "백엔드 270초간 무응답" 을 세고 있었다. 스트림 이벤트는 위에서 이미
             * `lastProviderEventAt` 를 갱신하므로 정지 감시도 함께 풀린다.
             *
             * `attemptHadOutput` 은 **세우지 않는다.** 사고만 하고 끝난 스트림에 쓸 수 있는
             * 답은 없고, 그 판정을 흐리면 "완료" 가 거짓이 된다. `activity` 가 같은 이유로
             * 같은 선택을 한다.
             */
            if (!reportedFirstToken) {
              reportedFirstToken = true;
              emit({ type: "status", timestamp: now(), runId, message: "receiving response from backend" });
            }
            reasoningCharsThisRun += event.text.length;
            if (attemptReasoning.length < MAX_ECHO_REASONING_CHARS) attemptReasoning += event.text.slice(0, MAX_ECHO_REASONING_CHARS - attemptReasoning.length);
            emit({ type: "reasoning-delta", timestamp: now(), runId, text: event.text });
          } else if (event.type === "text-delta") {
            if (!reportedFirstToken) {
              reportedFirstToken = true;
              emit({ type: "status", timestamp: now(), runId, message: "receiving response from backend" });
            }
            attemptHadOutput = true;
            text.push(event.text);
            emit({ type: "text-delta", timestamp: now(), runId, text: event.text });
            // W-01: within-iteration repetition detector. Catches the model repeating the same sentence
            // dozens of times in a single stream (different from the cross-iteration R-01 detector).
            iterCharsSoFar += event.text.length;
            {
              if (iterCharsSoFar - withinIterLastCheckLen >= WITHIN_ITER_CHECK_EVERY) {
                withinIterLastCheckLen = iterCharsSoFar;
                const iterTextSoFar = text.join("").slice(textLenAtIterStart);
                const prefix = iterTextSoFar.slice(0, WITHIN_ITER_PREFIX_LEN).trim();
                if (prefix.length >= 30) {
                  const escaped = prefix.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
                  const occurrences = (iterTextSoFar.match(new RegExp(escaped, "g")) ?? []).length;
                  if (occurrences >= WITHIN_ITER_REPEAT_LIMIT) {
                    stalledAborted = true;
                    iterAbortController.abort();
                    stopReason = "tool_error";
                    emit({
                      type: "error", timestamp: now(), runId,
                      message: `Response text loop detected within iteration: opening phrase repeated ${occurrences}× in one stream. Stopping to prevent runaway output.`,
                      fatal: true,
                    });
                    break;
                  }
                }
                /*
                 * R11-1: 강제된 반복인데 도구 대신 산문만 나온다.
                 *
                 * 위 검사가 못 잡는 형태다 — 실측한 폭주는 같은 문장의 반복이 아니라 서로
                 * 다른 이모지 수백 개였고, 접두사가 반복되지 않아 `occurrences`가 1로 남았다.
                 * 그 결과 하나의 호출이 **251초** 동안 출력 상한까지 갔다.
                 *
                 * `tool_choice: required`를 무시하는 서버에서만 도달하는 지점이다. 순응하는
                 * 서버는 도구 호출을 내고, 그러면 `hadTool`이 서서 여기 오지 않는다. 도구
                 * 호출 앞의 정상적인 preamble도 4000자에는 닿지 않는다.
                 *
                 * 출구는 위와 **같은 것**을 쓴다 — 새 종료 경로를 만들면 그 경로만 다르게
                 * 처리되는 자리가 생긴다.
                 */
                if (forceToolChoiceThisIteration && !hadTool && iterCharsSoFar >= FORCED_TOOL_TEXT_LIMIT) {
                  stalledAborted = true;
                  iterAbortController.abort();
                  stopReason = "tool_error";
                  emit({
                    type: "error", timestamp: now(), runId,
                    message: `Forced tool-choice iteration produced ${iterCharsSoFar} characters of text without calling a tool. Stopping to prevent runaway output.`,
                    fatal: true,
                  });
                  break;
                }
              }
            }
          } else if (event.type === "tool-call-error") {
            // Plan 122 RC-08: the provider produced a tool call that could not be turned into a usable
            // call (bad JSON, no name, ...). Account it as a STRUCTURED tool-error — not narration — so
            // it lands in the tool-error log and failure fingerprints instead of being misread as a
            // no-tool text response that forces a narration retry. It counts as activity (the model DID
            // try to act) but is NOT pushed to the assistant text. `detail` is a redacted reason only.
            attemptHadOutput = true;
            anyToolActivityThisRun = true;
            emit({
              type: "tool-error",
              timestamp: now(),
              runId,
              toolCallId: event.toolCallId ?? `malformed-${event.toolName}`,
              name: event.toolName,
              message: `malformed tool call (${event.reason}): ${event.detail}`,
            });
            // Plan 123 F-06: previously nothing was pushed to `messages` here — a malformed call with
            // no accompanying text silently fell through to empty_response with no feedback loop for
            // the model to correct itself. Give exactly one in-run repair attempt per distinct
            // malformed call (same tool + reason + detail); a repeat of the SAME fingerprint after that
            // stops explicitly with tool_error instead of retrying forever or going silent.
            {
              const malformedFingerprint = `${event.toolName}:${event.reason}:${event.detail}`;
              const malformedRepairs = malformedToolRepairs.get(malformedFingerprint) ?? 0;
              if (malformedRepairs < 1) {
                // Plan 123 (review fix): flush any assistant text the model emitted BEFORE the
                // malformed call first, exactly as the no-tool/response-loop recovery paths do. Without
                // this, the repair `user` message is pushed ahead of the model's own preceding
                // narration (the run-end flush appends that text afterwards), inverting the durable
                // history to [user repair] → [assistant narration] and hiding the narration from the
                // next provider request.
                flushAssistantMessage(messages, text, flushedAssistantLength);
                flushedAssistantLength = text.join("").length;
                messages.push({
                  role: "user",
                  content: markSyntheticTurn(`Your last tool call to "${event.toolName}" could not be parsed (${event.reason}: ${event.detail}). Reissue it as a single, well-formed tool call with valid JSON arguments.`),
                });
                malformedToolRepairs.set(malformedFingerprint, malformedRepairs + 1);
                evictOldest(malformedToolRepairs, MAX_TOOL_FINGERPRINT_ENTRIES);
                toolProtocolRepairsThisRun += 1;
                toolCallErrorRepaired = true;
                emit({ type: "status", timestamp: now(), runId, message: `tool-call repair injected for ${event.toolName} (${event.reason})` });
              } else {
                stopReason = "tool_error";
                emit({
                  type: "error",
                  timestamp: now(),
                  runId,
                  message: `Tool "${event.toolName}" produced the same malformed call again after one repair attempt (${event.reason}); stopping instead of looping silently.`,
                  fatal: true,
                });
                break;
              }
            }
          } else if (event.type === "activity") {
            // The event already refreshed lastProviderEventAt above, which is what stops the stall
            // watch from force-aborting a legitimately-generating stream. Surface throttled progress
            // so the user sees "streaming tool call arguments" instead of nothing. Deliberately does
            // NOT set attemptHadOutput: a stream that died after only hidden activity should still
            // count as producing no usable output for the retry/empty-response logic.
            /*
             * Plan 167 리뷰 M-6: provider 가 400(`reasoning_content`) 뒤 사고를 실어 재전송했다고 알렸다(F-15 의 고정 문장). 이 시도의 본문에는
             * 사고가 실렸으므로 표본 est 에 그 무게를 더하고, 이 run 의 다음 판정부터는 게이트 추정 · 서버 계수 본문에도 넣는다.
             */
            if (REASONING_ECHO_ACTIVITY_RE.test(event.detail ?? "")) {
              reasoningEchoObserved = true;
              attemptRequestEstimate += attemptPendingEchoWeight;
              attemptPendingEchoWeight = 0;
            }
            if (hiddenStreamingSince === 0) {
              hiddenStreamingSince = Date.now();
              /*
               * 첫 경고도 `stallWarnMs`를 기다린다 (14회차 R14-5).
               *
               * 두 값 모두 시도마다 0에서 시작하므로 `Date.now() - 0 >= stallWarnMs`가
               * **첫 activity에서 즉시 참**이었고, 그 순간 `hiddenStreamingSince`는 바로
               * 윗줄에서 방금 찍힌 값이라 경과가 0이었다. 결과: 숨은 출력이 있는 모든
               * 반복이 시작하자마자 `백엔드 출력 수신 중: … (0초 경과)`를 냈다.
               *
               * 실측(2026-08-25): 데스크톱 배너가 반복마다 "0초 경과"를 표시했다. 이
               * 알림의 존재 이유는 "이만큼 지났다"인데 0초를 말하고 있었다.
               */
              lastHiddenStatusAt = hiddenStreamingSince;
            }
            if (Date.now() - lastHiddenStatusAt >= stallWarnMs && stallWarnMs > 0) {
              lastHiddenStatusAt = Date.now();
              emit({
                type: "status", timestamp: now(), runId, updateKey: "stall",
                message: `backend streaming ${event.detail ?? "hidden output"} for ${Math.round((Date.now() - hiddenStreamingSince) / 1000)}s`,
              });
            }
          } else if (event.type === "notice") {
            /*
             * provider 가 이 요청에 대해 **한 번** 알리는 사실 (73회차 R73-A).
             *
             * `activity` 로 보내면 안 된다 — 바로 위 갈래가 그것을 정체 하트비트로 보고
             * `stallWarnMs` 로 눌러 삼키거나 "backend streaming … for Ns" 로 감싸 버린다.
             * 그러면 알림이 사라지거나, 사실이 아닌 문장이 된다.
             *
             * `attemptHadOutput` 은 건드리지 않는다: 이것은 모델의 출력이 아니라 요청에
             * 대한 메타 사실이고, 이것만 오고 끝난 스트림은 여전히 "출력 없음"이다.
             * `updateKey` 를 붙여 한 카드로 갱신되게 한다(확장 webview 는 키 없는 status 를
             * 흘려보낸다).
             */
            emit({ type: "status", timestamp: now(), runId, updateKey: "provider-notice", message: event.detail });
          } else if (event.type === "usage") {
            attemptHadOutput = true;
            usage = usageFrom(event);
            attemptUsage = usage;
            attemptCachedInputTokens = event.cachedInputTokens;
            attemptServerTimings = event.serverTimings;
            usageLedger.record(usage);
            // C-01: record the provider's exact input token count for use in the next preflight.
            if (usage.inputTokens && usage.inputTokens > 0) lastInputTokens = usage.inputTokens;
            // Plan 167 F-04: 서버가 센 입력 전체. Anthropic 의 `input_tokens` 는 캐시 적중·기록분을 빼고 세므로 더한다
            // (openai-compat 의 `prompt_tokens` 는 이미 포함하고 그 두 필드를 싣지 않는다).
            attemptPromptTokens = (usage.inputTokens ?? 0) + (usage.cacheReadTokens ?? 0) + (usage.cacheWriteTokens ?? 0);
            flushCompactionMetric(attemptPromptTokens, event.serverTimings?.promptTokens);
            promptCacheStats?.record(usage);
            emit({ type: "usage", timestamp: now(), runId, usage });
            emit({ type: "status", timestamp: now(), runId, message: `tokens: prompt=${usage.inputTokens ?? 0}, output=${usage.outputTokens ?? 0}` });
          } else if (event.type === "message-stop") {
            runTerminalMarkerSeen = true;
            emit({ type: "message-stop", timestamp: now(), runId, reason: event.reason });
            // Map provider truncation reasons to runtime "incomplete" so success/auto-continue
            // can reflect that the model output was cut short rather than naturally completed.
            if (event.reason === "length" || event.reason === "max_tokens") {
              stopReason = "incomplete";
            }
          } else if (event.type === "tool-call") {
            attemptHadOutput = true;
            hadTool = true;
            anyToolActivityThisRun = true;
            if (request.toolChoice && request.toolChoice !== "auto"
              && this.options.tools.specs().some(spec => spec.name === event.toolCall.name)
              && (request.toolChoice === "required" || request.toolChoice.name === event.toolCall.name)) explicitToolChoiceSatisfied = true;
            lastActivity = summarizeAgentActivity(event.toolCall.name, event.toolCall.input);
            const exactFingerprint = `${event.toolCall.name}:${stableStringify(event.toolCall.input)}`;
            // Plan 92 (F-2): re-running the SAME test/build command after editing files is the fix
            // loop working as intended (edit → pytest → edit → pytest …), not a stuck model. Count
            // such a call as a repeat only when it is CONSECUTIVE — identical back-to-back runs with
            // nothing in between are still spam and stay guarded.
            const bashCommand = event.toolCall.name === "bash" ? bashCommandOf(event.toolCall.input) : undefined;
            /*
             * QA v62: `workspaceRoot` 를 넘긴다. 종전에는 넘기지 않아 **예산을 가르는 lane 이
             * 실제 검증의 lane 과 달라질 수 있었다** — 경계 밖 경로가 든 명령을 검증은
             * `outside_workspace` 로 보는데 여기서는 그 검사 없이 분류했다. 같은 명령에 대한
             * 두 판정이 갈리면 어느 쪽이 참인지 아무도 모른다.
             */
            const bashLane = bashCommand !== undefined
              ? classifyBashCommand(bashCommand, { workspaceRoot: this.options.session?.workspaceRoot }).lane
              : undefined;
            const isTestBuildCommand = bashLane === "test_build";
            // test/build 진전 판정용 편집인가 (독립 검토 S3) — 파일 쓰기 도구, 또는 작업 폴더에 쓰는 bash.
            const isFileEdit = bashCommand !== undefined
              ? bashLane === "workspace_write"
              : isFileWritePermission(this.options.tools.get(event.toolCall.name)?.spec.permission);
            // Plan 129 (R-02): loop/failure/repeat maps key a bash call by its NORMALIZED command
            // (output-shaping tails stripped) so respelled re-runs share one budget. Non-bash tools and
            // the success cache keep the exact key (exactFingerprint below), so a respelled command still
            // executes verbatim and never replays another command's cached result.
            const fingerprint = bashCommand !== undefined ? `bash:${bashLoopKey(bashCommand)}` : exactFingerprint;
            if (isTestBuildCommand && lastToolCallFingerprint !== fingerprint) repeatedToolCalls.delete(fingerprint);
            const repeatCount = (repeatedToolCalls.get(fingerprint) ?? 0) + 1;
            repeatedToolCalls.set(fingerprint, repeatCount);
            lastToolCallFingerprint = fingerprint;
            evictOldest(repeatedToolCalls, MAX_TOOL_FINGERPRINT_ENTRIES);
            evictOldest(toolLoopRecoveries, MAX_TOOL_FINGERPRINT_ENTRIES);
            // L-02: name-level total call cap — catches micro-variation loops (slightly different
            // inputs each time) that evade the fingerprint-based identical-input detector.
            // Per-tool limits are tuned: file-writing tools and bash have high limits so
            // sub-agents implementing multi-file tasks are not prematurely stopped.
            const nameCallCount = (toolCallCountByName.get(event.toolCall.name) ?? 0) + 1;
            toolCallCountByName.set(event.toolCall.name, nameCallCount);
            const toolCallLimit = effectiveToolCallLimits[event.toolCall.name] ?? defaultToolCallLimit;
            if (nameCallCount > toolCallLimit) {
              stopReason = "tool_error";
              emit({
                type: "error",
                timestamp: now(),
                runId,
                // Plan 159 ②: 숫자만 말하지 않고 **어느 설정을 올리면 되는지** 함께 말한다.
                // 라운드에서 센 수면 "in this phase" — 이 run() 하나가 아니라 단계 전체의 수라서다 (2026-10-21). 옛 문구는 라운드 밖 그대로.
                message: `Tool "${event.toolCall.name}" called ${nameCallCount} times in ${roundCounters ? "this phase" : "one run"} (limit ${toolCallLimit}); stopping to prevent a loop. Raise ${toolCallLimitSettingKey(event.toolCall.name)} to allow more.`,
                fatal: true,
              });
              break;
            }
            if (repeatCount > 3) {
              const recoveries = toolLoopRecoveries.get(fingerprint) ?? 0;
              if (recoveries >= MAX_TOOL_LOOP_RECOVERIES) {
                stopReason = "tool_error";
                emit({
                  type: "error",
                  timestamp: now(),
                  runId,
                  message: `Tool ${event.toolCall.name} repeated ${repeatCount} times with the same input; stopping to avoid a tool loop.`,
                  fatal: true,
                });
                break;
              }
              {
                const preToolText = captureUnflushedText(text, flushedAssistantLength);
                flushedAssistantLength = text.join("").length;
                messages.push({ role: "assistant", content: preToolText, toolCalls: [event.toolCall] });
                rememberToolTurnReasoning(event.toolCall.id);
              }
              emit({ type: "tool-call", timestamp: now(), runId, toolCallId: event.toolCall.id, name: event.toolCall.name, input: event.toolCall.input });
              // F-2 (Plan 104): a fingerprint that already succeeded once needs no re-execution to prove
              // it still works — replaying that cached result keeps the tool-call/tool-result pairing
              // intact while cutting the actual executor runs a stuck loop causes (previously up to
              // ~11 real executions before the hard stop). A fingerprint with only prior FAILURES is
              // still re-executed here: an edit made in between may have fixed it.
              const hasCachedSuccess = lastSuccessByFingerprint.has(exactFingerprint);
              let loopResult: { ok: boolean; result: unknown; message?: string; messageIsResult?: true; gateProcessed?: true };
              if (hasCachedSuccess) {
                loopResult = { ok: true, result: lastSuccessByFingerprint.get(exactFingerprint) };
              } else {
                activeToolCall = { name: event.toolCall.name, since: Date.now() };
                loopResult = await this.options.toolExecutor.execute(runId, event.toolCall.id, event.toolCall.name, event.toolCall.input, request.abortSignal);
                activeToolCall = undefined;
                lastProviderEventAt = Date.now();
                // Plan 121 §3.6 fix: this recovery branch also runs the tool for real on a cache miss —
                // a successful mutating call here must advance mutationRevision too, else a retry that
                // finally succeeds leaves stale verifications looking current. The cached-success path
                // above did no real execution, so it correctly does not bump.
                // 독립 검토 S3: 아무것도 쓰지 않은 성공(edit_file "이미 적용됨")은 작업 증거가 아니다 — 리비전도 올리지 않는다.
                if (loopResult.ok && !(isFileEdit && wroteNothing(loopResult.result)) && this.bumpMutationRevisionIfMutating(event.toolCall.name)) {
                  // Plan 124 (R-04): the loop-recovery path also executes the tool for real on a cache
                  // miss — count its successful mutation as work evidence too.
                  runSuccessfulMutations += 1;
                  if (isFileEdit) runFileEdits += 1;
                  const mutatedPath = (event.toolCall.input as { path?: unknown } | undefined)?.path;
                  if (typeof mutatedPath === "string" && mutatedPath.trim()) runMutatedFiles.add(mutatedPath.trim());
                }
              }
              const resultContext = loopResult.ok ? JSON.stringify(loopResult.result).slice(0, 300) : (loopResult.message ?? "Tool failed");
              /*
               * 위에서 `tool-call` 을 알렸으면 끝도 알린다 (종합 QA 2026-10-17, A8). 이 갈래만 결과를 대화에 넣고 끝남 이벤트를
               * 내지 않아, 데스크톱의 도구 카드가 실행이 끝난 뒤에도 "실행 중..." 으로 남았다. 정상 갈래와 같은 두 이벤트다.
               */
              if (loopResult.ok) {
                emit({ type: "tool-result", timestamp: now(), runId, toolCallId: event.toolCall.id, name: event.toolCall.name, result: loopResult.result });
              } else {
                emit({ type: "tool-error", timestamp: now(), runId, toolCallId: event.toolCall.id, name: event.toolCall.name, message: loopResult.message ?? "Tool failed", result: loopResult.result });
              }
              /*
               * Plan 169 §5.2 · V-20: 게이트가 실패 결과를 다뤘으면 이 갈래도 정상 실패 갈래와 같은 envelope 를 보낸다 — 4,000자 `message`
               * (`toolResultMessage`, 앞 2,000 + 뒤 1,500)는 증거 · 원본 참조가 없다. 게이트가 꺼져 있으면 지금 동작 그대로다.
               */
              const loopFailurePayload = loopResult.gateProcessed
                ? (loopResult.messageIsResult ? { error: "tool_failed", result: loopResult.result } : { error: loopResult.message ?? "Tool failed", result: loopResult.result })
                : { error: loopResult.message };
              messages.push({ role: "tool", toolCallId: event.toolCall.id, content: loopResult.ok ? JSON.stringify(loopResult.result) : JSON.stringify(loopFailurePayload) });
              const cacheNote = hasCachedSuccess ? " (result reused from that call's last success — the tool was not re-run.)" : "";
              if (loopResult.ok && isTerminalControlResult(this.options.runPurpose, event.toolCall.name, loopResult.result)) {
                terminalControlSuccess = true;
                emit({ type: "status", timestamp: now(), runId, message: `${event.toolCall.name} succeeded - ending orchestration turn.` });
              }
              messages.push({ role: "user", content: markSyntheticTurn(buildToolLoopRecoveryHint(event.toolCall.name, event.toolCall.input, resultContext) + cacheNote) });
              repeatedToolCalls.delete(fingerprint);
              toolLoopRecoveries.set(fingerprint, recoveries + 1);
              emit({ type: "status", timestamp: now(), runId, message: `tool loop recovery injected for ${event.toolCall.name} (attempt ${recoveries + 1}${hasCachedSuccess ? ", cached result" : ""})` });
              break;
            }
            {
              const preToolText = captureUnflushedText(text, flushedAssistantLength);
              flushedAssistantLength = text.join("").length;
              messages.push({ role: "assistant", content: preToolText, toolCalls: [event.toolCall] });
              // F-15: 이 턴의 사고는 메시지가 아니라 run 메모리에 — 기록 · 압축 입력 · 토큰 추정에 들어가지 않는다.
              rememberToolTurnReasoning(event.toolCall.id);
            }
            emit({ type: "tool-call", timestamp: now(), runId, toolCallId: event.toolCall.id, name: event.toolCall.name, input: event.toolCall.input });
            activeToolCall ={ name: event.toolCall.name, since: Date.now() };
            const result = await this.options.toolExecutor.execute(runId, event.toolCall.id, event.toolCall.name, event.toolCall.input, request.abortSignal);
            activeToolCall = undefined;
            lastProviderEventAt = Date.now();
            if (result.ok) {
              if (toolChoiceCameFromPromptInference) inferredToolChoiceSatisfied = true;
              // Plan 129 (R-03): a successful step breaks any cross-tool no-progress failure streak.
              consecutiveToolFailures = 0;
              consecutiveToolFailuresThisRun = 0;
              /*
               * 이름 단위 실패 수도 **성공이 되돌린다** — 182회차 (사용자 보고).
               *
               * `toolFailureCountByName` 은 만들어진 뒤 더해지기만 할 뿐 어디서도 0 으로
               * 돌아가지 않았다. 그래서 이 수는 "지금 실패가 이어지는 중" 이 아니라 "이 실행이
               * 시작된 뒤 누적된 실패" 를 셌고, 긴 실행은 사이에 성공이 아무리 많아도 네 번째
               * 실패에서 끝났다. 실측: 호출 13회(성공 9회가 사이에 있었다) 중 4번째 실패에서
               * `stopReason=tool_error`.
               *
               * 바로 윗줄 `consecutiveToolFailures` 와 같은 규율이다 — 그 카운터는 처음부터
               * 성공에 되돌아갔다. 상한(`MAX_TOOL_FAILURES_PER_NAME`)이 지키려던 것은
               * "한 도구가 계속 오작동한다" 이지 "이 실행에서 총 몇 번 실패했나" 가 아니다.
               */
              toolFailureCountByName.delete(event.toolCall.name);
              // F-2 (Plan 104): remember this fingerprint's success so a later loop-recovery pass (see
              // repeatCount > 3 below) can replay it instead of re-executing an identical call. Keyed by
              // the EXACT input (Plan 129 R-02) so a respelled command never replays another's result.
              lastSuccessByFingerprint.set(exactFingerprint, result.result);
              evictOldest(lastSuccessByFingerprint, MAX_TOOL_FINGERPRINT_ENTRIES);
              /*
               * test/build 가 **편집 뒤에** 통과했다 = 진전 (2026-10-30, 사용자 보고). 진전 이후 실패 수(MAX_TEST_BUILD_FAILURE_TOTAL)와
               * 이 명령의 fingerprint 별 회복 수(MAX_TEST_BUILD_FAILURE_RECOVERIES)를 0 으로 되돌린다. 절대 수는 그대로다.
               * 편집 없이 통과한 것(이미 통과하던 다른 명령)은 진전이 아니다 — `run → run` 이 엄격하다는 Plan 92/126 계약 그대로.
               * 이 run() 에 실패가 없었는데 이어받은 수가 있으면 이 run() 에 편집이 하나라도 있었어야 한다.
               */
              if (isTestBuildCommand && isRealTestBuildPass(bashCommand!, result.result, this.options.session?.workspaceRoot)) {
                const progressed = editsAtLastTestBuildFailure !== undefined
                  ? runFileEdits > editsAtLastTestBuildFailure
                  : testBuildFailureTotal > 0 && runFileEdits > 0;
                if (progressed) {
                  testBuildFailureTotal = 0;
                  editsAtLastTestBuildFailure = undefined;
                }
                const commandMark = editsAtTestBuildFailureByFingerprint.get(fingerprint);
                if (commandMark !== undefined && runFileEdits > commandMark) {
                  toolFailureRecoveries.delete(fingerprint);
                  editsAtTestBuildFailureByFingerprint.delete(fingerprint);
                }
              }
              // 독립 검토 S3: 아무것도 쓰지 않은 성공(edit_file "이미 적용됨")은 편집 · 작업 증거 · 바뀐 파일 · 리비전 어디에도 세지 않는다.
              const noOpWrite = isFileEdit && wroteNothing(result.result);
              if (isFileEdit && !noOpWrite) runFileEdits += 1;
              if (!noOpWrite && this.bumpMutationRevisionIfMutating(event.toolCall.name)) {
                // Plan 124 (R-04): a successful mutating tool is durable work evidence for this run.
                runSuccessfulMutations += 1;
                // 벽이 실제로 걷혔다 (W-3). 읽기 성공으로는 되돌리지 않는다.
                permissionDenials = 0;
                const mutatedPath = (event.toolCall.input as { path?: unknown } | undefined)?.path;
                if (typeof mutatedPath === "string" && mutatedPath.trim()) runMutatedFiles.add(mutatedPath.trim());
              }
              emit({ type: "tool-result", timestamp: now(), runId, toolCallId: event.toolCall.id, name: event.toolCall.name, result: result.result });
              messages.push({ role: "tool", toolCallId: event.toolCall.id, content: JSON.stringify(result.result) });
              // Block-repeat loop guard: a tool that returns ok:true + { blocked: true } "succeeds" and
              // therefore bypasses the failure detectors in the else branch. Count same-tool/same-reason
              // blocks and stop the run when the model keeps re-attempting a blocked action (the
              // multi_agent → empty-head → multi_agent … loop) instead of adapting.
              const block = toolBlockSignature(event.toolCall.name, result.result);
              if (block) {
                const blockCount = (blockedToolSignatures.get(block.sig) ?? 0) + 1;
                blockedToolSignatures.set(block.sig, blockCount);
                evictOldest(blockedToolSignatures, MAX_TOOL_FINGERPRINT_ENTRIES);
                if (blockCount >= MAX_SAME_TOOL_BLOCK_REPEATS) {
                  stopReason = "tool_error";
                  emit({
                    type: "error",
                    timestamp: now(),
                    runId,
                    message: `Tool "${event.toolCall.name}" was blocked ${blockCount} times for the same reason ("${block.reason}"); stopping to avoid a failure loop. Change strategy (fix the blocking precondition or switch to EDIT mode) instead of retrying.`,
                    fatal: true,
                  });
                  break;
                }
              }
              if (result.injects?.length) {
                for (const inject of result.injects) {
                  // 훅이 만든 글이지 사람이 친 글이 아니다 (38회차 BUG-K). 여기가 복원
                  // 화면에 파일 절대 경로를 사용자 말풍선으로 띄우던 자리다.
                  messages.push({ role: "user", content: markSyntheticTurn(inject) });
                }
              }
              if (isTerminalControlResult(this.options.runPurpose, event.toolCall.name, result.result)) {
                terminalControlSuccess = true;
                emit({ type: "status", timestamp: now(), runId, message: `${event.toolCall.name} succeeded - ending orchestration turn.` });
                break;
              }
              // F-05 (Plan 124): first valid plan_decompose success ends the dedicated
              // decomposition run. Schema-invalid / phases-less calls return ok:false and take the
              // else branch below, so a repair retry is still allowed before this fires.
              if (this.options.runPurpose === "plan-decomposition" && event.toolCall.name === "plan_decompose") {
                decomposeOneShotDone = true;
                emit({ type: "status", timestamp: now(), runId, message: "plan_decompose succeeded — ending decomposition run (one-shot)." });
                break;
              }
            } else {
              // Always: emit tool-error + add tool_result to messages (preserves messages integrity, no orphan tool_call)
              // 거부 표식도 싣는다 — 호스트가 사람의 [거부] 를 "실패" 로 그리지 않게 (종합 QA 2026-10-17, BUG-046).
              // 예산 밖의 신선도 거절(경로마다 첫 번째 — 아래)에는 `softBlock` 표식을 싣는다: 계획 오케스트레이터가 그것을 "마지막 도구
              // 실패" 로 인용하지 않게 (종합 QA 2026-10-17, 1.6.48 회귀 · 검토 LOW-2).
              let freeSoftBlock = false;
              if (result.softBlock) {
                const key = softBlockPathKey(event.toolCall.input, this.options.session?.workspaceRoot);
                const count = (softBlocksByPath.get(key) ?? 0) + 1;
                softBlocksByPath.set(key, count);
                evictOldest(softBlocksByPath, MAX_TOOL_FINGERPRINT_ENTRIES);
                freeSoftBlock = count === 1;
              }
              emit({ type: "tool-error", timestamp: now(), runId, toolCallId: event.toolCall.id, name: event.toolCall.name, message: result.message ?? "Tool failed", result: result.result, ...(result.policyDenied ? { policyDenied: result.policyDenied } : {}), ...(freeSoftBlock ? { softBlock: true as const } : {}) });
              /*
               * 같은 페이로드를 두 번 싣지 않는다 (9회차 B-2).
               *
               * 소프트 실패의 `message`는 `result`를 JSON으로 찍은 것 자체다
               * (`ToolExecutor.toolResultMessage`). 그래서 이 줄은 실패한 도구의 결과를 **두 번**
               * 보냈다 — 한 번은 이스케이프된 문자열로, 한 번은 구조체로. 실패한 `npm test` 하나가
               * 2KB에서 4KB가 됐고, 실패가 반복되는 런에서는 그만큼 컨텍스트를 두 배로 먹었다.
               *
               * 실행기가 `messageIsResult`로 그 사실을 알려 준다 — 여기서 `result !== undefined`로
               * 추측하지 않는 이유는 그것이 틀리기 때문이다(`ask_user_question` 거부는 result와
               * 별개의 사유 문자열을 함께 싣는다). 중복이 아닌 메시지는 지금까지처럼 그대로 간다.
               *
               * 구조체 쪽을 남긴다: 이스케이프된 사본보다 모델이 읽기 쉽고, bash 같은 도구는 그
               * 안에 자기 `error` 필드를 이미 담고 있다.
               */
              const toolFailurePayload = result.messageIsResult
                ? { error: "tool_failed", result: result.result }
                : { error: result.message ?? "Tool failed", result: result.result };
              messages.push({ role: "tool", toolCallId: event.toolCall.id, content: JSON.stringify(toolFailurePayload) });

              /*
               * 쓰기 신선도 거절(`softBlock`)은 실패가 아니다 — 아래 예산을 하나도 쓰지 않는다 (종합 QA 2026-10-17, 1.6.48 회귀).
               *
               * 실측(qa-b · qa-a 3/3): 압축 직후 이 대화가 쓴 파일 넷이 차례로 "읽지 않았다" 로 막혔고(파일마다 첫 시도), 사이의
               * read_file 성공은 이름 단위 수를 되돌리지 않아 넷째에서 `nameFailureCount > MAX_TOOL_FAILURES_PER_NAME` 로 런이
               * `tool_error` 가 됐다 — 단계가 "a tool kept failing" 으로 멈췄다. 이 거절은 고장도 정책 거부도 아니고, 읽거나 그대로
               * 재시도하면 풀린다(같은 지문의 재시도는 통과한다). 그래서 이름 단위 · 연속(R-03) · test/build · 지문별 복구 예산을
               * 건드리지 않고, `permissionDenials`(재시도로 안 풀리는 거부의 상한)에도 넣지 않는다.
               * 일반 실패 안내("다른 방법을 찾고 같은 입력을 반복하지 말라")도 붙이지 않는다 — 도구 결과의 거절 문구가 정확히
               * "read_file 하거나 그대로 재시도하라" 이고, 그 안내는 정면으로 어긋난다.
               * 무한 반복은 여전히 막힌다: 같은 입력 반복(repeatCount) · 도구별 호출 상한(`maxWriteFileCallsPerRun`) · 반복 상한.
               *
               * 공짜는 **경로마다 실행당 첫 거절**뿐이다(검토 MEDIUM). 같은 경로가 또 막히면 — 파일을 계속 고치는 감시자, 또는 거절을
               * 무시하는 모델 — 아래의 보통 실패 셈으로 흘려 보낸다(종전 동작). 실측의 "서로 다른 파일 넷이 한 번씩" 은 그대로 공짜다.
               */
              if (freeSoftBlock) break;

              // Plan 129 (R-03): cross-tool no-progress ceiling — a failure streak with no successful
              // step in between, even across DIFFERENT tool names, is a stuck loop the per-name and
              // per-fingerprint budgets each miss. The tool-error + tool_result above keep messages
              // intact, so stopping here leaves no orphan tool_call.
              /*
               * 권한 정책이 막은 것이면 따로 센다 (W-3). 거부는 재시도로 풀리지
               * 않으므로, 반복되면 사람에게 돌려주는 것이 맞다 — 사용자는 지금
               * ❌의 벽을 보며 직접 중단해야 했다.
               */
              if (result.policyDenied && result.policyDenied !== "no-response") {
                permissionDenials += 1;
                if (permissionDenials >= MAX_PERMISSION_DENIALS) {
                  stopReason = "tool_error";
                  emit({
                    type: "error",
                    timestamp: now(),
                    runId,
                    /*
                     * 이 문장은 **사람이 읽는다.** 모델이 아니다.
                     *
                     * 바로 아래에서 `break` 하므로 이 메시지는 모델의 다음 턴에 도달할 수
                     * 없다. 그런데 종전 문구는 마지막 문장이 모델에게 하는 지시였다 —
                     * "Tell the user what is blocking the action instead of trying more
                     * tools." 아무에게도 닿지 않는 그 지시가 화면에는 그대로 떴다.
                     *
                     * 실측(17회차 후속, 2026-08-26): 계획만 모드에서 쓰기를 세 번 거부하자
                     * 오류 카드에 "원인: … Tell the user what is blocking the action …" 이
                     * 통째로 표시됐다. 사용자는 자기가 방금 세 번 거부한 일에 대해
                     * 모델용 지시문을 읽었다.
                     *
                     * 무엇이 일어났는지만 적는다. "바뀐 파일이 없다"는 주장은 여기서 하지
                     * 않는다 — 그것은 변경 요약 카드가 증거를 갖고 말하는 몫이다.
                     */
                    message: `Permission was refused ${permissionDenials} times in this run (${result.policyDenied}); stopping. A refusal is a decision, not a tool failure — retrying will not change it.`,
                    fatal: true,
                  });
                  break;
                }
              }
              /*
               * 182회차에 이 카운터에서 `ranProgram` 을 빼려다 되돌렸다.
               *
               * 그렇게 하면 Plan 129 R-03 이 세우려던 것이 무너진다. 이 백스톱이 재는 것은
               * "0 이 아님" 이 아니라 **"사이에 성공한 단계가 하나도 없다"** 이고, 성공이
               * 한 번도 없이 열 번이 이어지는 것은 종료 코드와 무관하게 정체다. 보고된
               * 증상(몇 번 만에 끝남)의 원인은 여기가 아니라 아래 `nameFailureCount` 였다.
               */
              consecutiveToolFailures += 1;
              consecutiveToolFailuresThisRun += 1;
              if (consecutiveToolFailures >= MAX_CONSECUTIVE_TOOL_FAILURES) {
                stopReason = "tool_error";
                emit({ type: "error", timestamp: now(), runId, message: `${consecutiveToolFailures} consecutive tool failures with no successful step in between; stopping to prevent a stuck loop.`, fatal: true });
                break;
              }

              // 무응답(승인 카드 시간 초과)은 사유 문구를 읽지 않고 표식으로 판정한다 — 사람이 자리에 없어 멈춘 것이다 (독립 검토 B-1).
              const classifiedStop = result.policyDenied === "no-response" ? "awaiting_permission" : stopReasonFromToolError(result.message);
              const recoveries = toolFailureRecoveries.get(fingerprint) ?? 0;
              // Plan 92 (F-2): a test/build command that actually RAN (numeric exitCode, not a
              // "bash refused" string and not a timeout) and reported failures is feedback the fix
              // loop needs. Keep it out of the per-name failure count and give the fingerprint the
              // larger MAX_TEST_BUILD_FAILURE_RECOVERIES budget. Refusals and timeouts stay on the
              // strict path: retrying an identical refused/hung command can never succeed cheaply.
              const failurePayload = (result.result && typeof result.result === "object" ? result.result : undefined) as
                | { exitCode?: unknown; timedOut?: unknown; spawnFailed?: unknown }
                | undefined;
              // Plan 126.1 (T-01/T-02). Two independent conditions decide whether a bash failure is the
              // fix loop's FEEDBACK (larger budget) or a malfunction (strict one recovery):
              //
              //  1. It must have actually RUN. Plan 126's S-02 tried to infer this from "has a numeric
              //     exitCode" and was retracted — baseTools flattens a spawn failure to exitCode 1 too.
              //     `spawnFailed` (T-01) now reports it directly, so a missing binary no longer looks
              //     like a program that reported findings.
              //  2. It must look like iteration rather than spam: either a recognized test/build command
              //     (Plan 92's original signal, widened by S-01), or a repeat whose WORKSPACE CHANGED
              //     since this same command last failed — `edit → run → edit → run`. The latter closes
              //     S-01's residual gap without loosening Plan 92's contract that `run → run` with
              //     nothing in between stays strict, and it no longer depends on a pattern list
              //     recognizing every project's runner.
              //
              // Plan 126.2 (U-01): condition 2's second half first used "was the previous tool call a
              // different one", which a model could satisfy with any filler tool (`run → read_file →
              // run`) even though nothing about the command's outcome could have changed. A successful
              // MUTATION is the honest signal: only a real edit can make the same command behave
              // differently. Read-only tools no longer extend the budget.
              const mutationsAtLastFailure = failureMutationMark.get(fingerprint);
              const workspaceChangedSinceLastFailure =
                mutationsAtLastFailure !== undefined && runSuccessfulMutations > mutationsAtLastFailure;
              failureMutationMark.set(fingerprint, runSuccessfulMutations);
              evictOldest(failureMutationMark, MAX_TOOL_FINGERPRINT_ENTRIES);
              const ranProgram =
                typeof failurePayload?.exitCode === "number" &&
                failurePayload?.spawnFailed !== true &&
                failurePayload?.timedOut !== true;
              const isTestBuildFeedback = ranProgram && (isTestBuildCommand || workspaceChangedSinceLastFailure);
              /*
               * **0 이 아닌 종료는 오작동이 아니다** — 182회차 (사용자 보고).
               *
               * 사용자: *"Bash 도구가 0이 아닌 코드를 오류로 인식해서 프로세스가 종료되는 현상"*.
               *
               * `bash` 는 `ok: !error` 로 결과를 낸다. Node `execFile` 은 종료 코드가 0 이
               * 아니면 언제나 `error` 를 채우므로, **프로그램이 제 할 일을 하고 답을 낸 경우**
               * 까지 실패로 온다. 그리고 그 실패가 `recoveries >= 1 || nameFailureCount > 3`
               * 이라는 **오작동용** 예산을 태웠다. 실측(제품 코드):
               *
               * ```text
               * 서로 다른 명령이 0 아닌 값을 낸다 → 4회 만에 stopReason=tool_error
               * 같은 명령을 두 번 부른다          → 2회 만에 stopReason=tool_error
               * 사이에 성공을 9회 끼워도          → 4번째 "0 아님" 에서 그대로 멈춘다
               * ```
               *
               * Plan 92/126 이 이 문제를 절반 알아채고 `test_build` 만 넉넉한 예산으로 뺐는데,
               * 그 판정이 **이름 목록**이다. 0 이 아닌 값이 정상 답인 명령이 전부 바깥에 있다
               * (실측): `grep`·`findstr`·`rg`(찾는 것 없음) · `git diff --quiet`(바뀐 것 있음) ·
               * `where`(없음) · `fc`(다름) · `git rev-parse --verify`(그 ref 없음) · `ctest`.
               *
               * 제품은 "돌았는가" 를 **이미 안다**(`ranProgram`, Plan 126.1 T-01 이 만든 신호).
               * 그것을 이름 단위 누적에 쓰지 않은 것이 결함이다.
               *
               * **고치는 것은 `nameFailureCount` 하나다.** 이 수는 fingerprint 와 무관하게
               * "이 이름의 도구가 이 실행에서 몇 번 실패했나" 를 세는 것이고, 상한 3 은 **한
               * 도구가 계속 오작동한다**를 잡으려던 것이다. 서로 다른 명령이 각자 정상적으로
               * 0 이 아닌 답을 낸 것은 오작동이 아니므로 여기에 쌓이면 안 된다.
               *
               * **건드리지 않는 것 셋** — 전부 "0 이 아님" 이 아니라 **"진전이 없다"** 를 잰다:
               *
               * ```text
               * recoveries >= 1                같은 명령을 사이에 아무것도 없이 두 번 (Plan 92)
               * repeatCount > 3                같은 입력 반복 (ok 와 무관하게 동작)
               * MAX_CONSECUTIVE_TOOL_FAILURES  성공이 하나도 없이 연속 20회 (Plan 129 R-03)
               * ```
               *
               * 첫 수정에서 이 셋까지 완화했다가 되돌렸다 — 세 계약 시험이 그것을 잡았고,
               * 읽어 보니 각각이 의도적으로 내린 결정이었다.
               */
              const ranNonZeroExit = ranProgram && !isTestBuildFeedback;
              // Plan 129 (R-01): count every test/build failure cumulatively, regardless of fingerprint,
              // so a varied-command fix loop can no longer evade the budget by respelling the command.
              if (isTestBuildFeedback) {
                testBuildFailureTotal += 1;
                testBuildFailureAbsolute += 1;
                editsAtLastTestBuildFailure = runFileEdits;
                editsAtTestBuildFailureByFingerprint.set(fingerprint, runFileEdits);
                evictOldest(editsAtTestBuildFailureByFingerprint, MAX_TOOL_FINGERPRINT_ENTRIES);
              }
              let nameFailureCount = toolFailureCountByName.get(event.toolCall.name) ?? 0;
              if (!isTestBuildFeedback && !ranNonZeroExit) {
                nameFailureCount += 1;
                toolFailureCountByName.set(event.toolCall.name, nameFailureCount);
                evictOldest(toolFailureCountByName, MAX_TOOL_FINGERPRINT_ENTRIES);
              }
              /*
               * test/build 상한 셋 중 어느 것에 닿았는지 — 멈출 때 사람이 읽는 `error` 문장으로 말한다 (2026-10-30, 사용자 보고). 그 전에는
               * 아무 문장 없이 `tool_error` 로만 끝나, 계획 멈춤이 "a tool kept failing and its retry budget was exhausted" 로 원인을 흐렸다.
               * 문장 머리 "Test/build failures reached the limit:" 를 `PlanOrchestrator` · `RunStopDescription` · ko 표가 읽는다.
               */
              const testBuildLimitMessage = !isTestBuildFeedback
                ? undefined
                : recoveries >= MAX_TEST_BUILD_FAILURE_RECOVERIES
                ? `Test/build failures reached the limit: the same command failed ${recoveries + 1} times without passing (limit ${MAX_TEST_BUILD_FAILURE_RECOVERIES} retries); stopping so the failures can be reviewed.`
                : testBuildFailureTotal > MAX_TEST_BUILD_FAILURE_TOTAL
                ? `Test/build failures reached the limit: ${testBuildFailureTotal} failures since the last passing run after an edit (limit ${MAX_TEST_BUILD_FAILURE_TOTAL}); stopping so the failures can be reviewed.`
                : testBuildFailureAbsolute > MAX_TEST_BUILD_FAILURE_ABSOLUTE
                ? `Test/build failures reached the limit: ${testBuildFailureAbsolute} test/build failures in ${roundCounters ? "this phase" : "one run"} (limit ${MAX_TEST_BUILD_FAILURE_ABSOLUTE}); stopping so the failures can be reviewed.`
                : undefined;
              const recoveryBudgetExhausted = isTestBuildFeedback
                ? testBuildLimitMessage !== undefined
                : recoveries >= 1 || nameFailureCount > MAX_TOOL_FAILURES_PER_NAME;

              // Permission/approval/plan-first blocks are now recoverable IN-RUN: feed the error
              // back (with a hint to NOT blindly retry and to report the blockage) so the model
              // adapts within the same run instead of hard-stopping — which previously made it
              // re-attempt the identical blocked command on the next run (an infinite loop). Only
              // awaiting_input (never satisfiable mid-run) stops immediately. When the in-run
              // recovery budget is spent we stop with the classified reason: awaiting_permission
              // stays NON-auto-continuable (no blind cross-run auto-retry), tool_error stays
              // auto-continuable.
              const recoverableInRun = classifiedStop === "tool_error" || classifiedStop === "awaiting_permission";
              if (!recoverableInRun || recoveryBudgetExhausted) {
                stopReason = classifiedStop;
                if (recoverableInRun && testBuildLimitMessage) emit({ type: "error", timestamp: now(), runId, message: testBuildLimitMessage, fatal: true });
                break;
              }

              // Soft failure: tool_result already communicates the error to the agent.
              // Optionally inject an explicit user hint for cases where the tool message alone may be insufficient.
              const recoveryHint = buildRecoverableToolFailureHint(event.toolCall.name, event.toolCall.input, result.result, result.message, result.gateEvidence);
              // 실행이 중단된 뒤(승인 프롬프트의 Ctrl+C 등)에는 모델에게 다시 묻지 않는다 — "다른 방법을 묻습니다" 안내가 "실행이 중단되었습니다" 와 함께 나오던 모순 (R183-04).
              if (recoveryHint && !request.abortSignal?.aborted) {
                // 사람이 거부한 것은 도구 오류가 아니다 — 안내도 그렇게 말한다 (종합 QA 2026-10-17, BUG-046).
                // 두 문장을 errorSummary 필드의 글자 그대로 둔다 — `runtime-recovery-coverage` 가 그 모양으로 뽑아 번역 표를 검사한다.
                emit(result.policyDenied === "user-denied"
                  ? { type: "recovery", timestamp: now(), runId, tool: event.toolCall.name, errorSummary: "You declined this action; asking the model for another way." }
                  : result.policyDenied === "no-response"
                  ? { type: "recovery", timestamp: now(), runId, tool: event.toolCall.name, errorSummary: "No answer on the approval card; asking the model for another way." }
                  : { type: "recovery", timestamp: now(), runId, tool: event.toolCall.name, errorSummary: "Tool error; asking the model to try a different approach." });
                messages.push({ role: "user", content: markSyntheticTurn(recoveryHint) });
              }
              toolFailureRecoveries.set(fingerprint, recoveries + 1);
              evictOldest(toolFailureRecoveries, MAX_TOOL_FINGERPRINT_ENTRIES);
              break;
            }
          }
          if (stopReason !== "aborted") {
            const steer = this.drainSteer();
            if (steer) {
              flushAssistantMessage(messages, text, flushedAssistantLength);
              flushedAssistantLength = text.join("").length;
              messages.push({ role: "user", content: steer });
              emit({ type: "status", timestamp: now(), runId, message: `steering injected: ${truncate(steer)}`, boundary: STEERING_INJECTED_BOUNDARY });
              stopReason = "steered";
              steered = true;
              break;
            }
          }
          // Stall watch measures time waiting for the NEXT provider event only. Tool execution and
          // hooks run inside this loop body and can legitimately take minutes — refresh the mark at
          // the end of the body so our own work is never reported as backend silence.
          lastProviderEventAt = Date.now();
        }
          // F-01 (Plan 119): final defense. The stall watch above calls iterAbortController.abort()
          // and ALWAYS sets stopReason before any other `break` in the loop body — so if this point is
          // reached with stopReason still "final_answer" while stalledAborted is true, no other exit
          // path claimed it: the provider swallowed the abort and simply ended its stream instead of
          // throwing. Without this, that silently-swallowed stall reads as a completed turn (empty or
          // no-tool). Force it through the same bounded idle-abort recovery the catch block below
          // already provides for a provider that DOES throw on abort.
          if (stalledAborted && stopReason === "final_answer") {
            throw new Error("Provider stream ended after a stalled-abort request without a terminal error (abort not observed by the provider)");
          }
          // As with the idle watchdog above, some provider adapters resolve a
          // stream after AbortSignal rather than rejecting it.  Do not allow
          // that path to be reported as a successful final answer: the stream
          // ended because its absolute deadline fired, not because the model
          // completed a turn.
          if (absoluteAttemptTimedOut && stopReason === "final_answer") {
            throw new Error(`Provider stream ended after the ${absoluteAttemptMs}ms absolute attempt deadline`);
          }
          // 여기까지 왔으면 스트림이 정상 종료됐다. `finally`가 이 값을 결과로 기록한다.
          attemptOutcome = "ok";
          // Plan 167 F-04: 끝까지 받은 응답의 usage 만 표본이다 — 취소·중단된 응답, `prompt_tokens ≤ 0`, usage 없음은 제외.
          // 압축 요약 호출의 usage 는 이 경로를 지나지 않는다(ContextCompactor 가 직접 받는다). 파일 쓰기 실패는 무해하다.
          if (attemptCalibrationKey && attemptPromptTokens > 0 && stopReason !== "aborted" && !request.abortSignal?.aborted && this.options.tokenCalibrationStore) {
            this.trackBackgroundTask(this.options.tokenCalibrationStore.recordSample(attemptCalibrationKey, attemptPromptTokens, attemptRequestEstimate, false));
          }
          // usage 를 주지 않는 서버: 압축 직후 요청이 끝났으니 회수량만 남긴다.
          flushCompactionMetric(undefined);
          } catch (error) {
            if (request.abortSignal?.aborted || absoluteAttemptTimedOut) throw error;
            // I-01: idle-abort recovery. The stall watch fires iterAbortController.abort() when the
            // stream has been silent for idleAbortMs. Rather than hard-stopping (old behavior), inject
            // an activity hint and retry so the model gets a chance to resume. Bounded by
            // MAX_IDLE_ABORT_RECOVERIES to prevent an infinite silence→hint→silence loop.
            if (stalledAborted) {
              const retryBudgetMs = this.options.settings.retry.budgetMs;
              if (retryBudgetMs !== undefined && Date.now() - providerCallStartedAt >= retryBudgetMs && idleAbortRecoveries < MAX_IDLE_ABORT_RECOVERIES) {
                // 예산은 이 모델 요청의 첫 시도부터 잰다 — 복구를 한 번도 안 했는데 "복구 후에도 지속" 이라고 말하지 않는다 (독립 검토 L2).
                emit({ type: "status", timestamp: now(), runId, message: "backend idle abort; the --timeout budget is already spent, so no recovery was attempted; stopping" });
                throw error;
              }
              if (idleAbortRecoveries >= MAX_IDLE_ABORT_RECOVERIES) {
                emit({ type: "status", timestamp: now(), runId, message: `backend idle abort persisted after ${idleAbortRecoveries} recovery attempt(s); stopping` });
                throw error;
              }
              idleAbortRecoveries++;
              const idlePartial = attemptHadOutput ? capturePartialReply(text, flushedAssistantLength) : "";
              if (idlePartial) {
                messages.push({ role: "assistant", content: idlePartial });
                flushedAssistantLength = text.join("").length;
              }
              // Plan 113 (F-2): the FIRST recovery resends the same prompt untouched. Rewriting the
              // history (compaction/hint) invalidates the server's prompt-cache prefix, so a local
              // model that was merely slow on prompt-eval would re-evaluate everything from scratch —
              // making the retry slower than the original request. Only the second recovery may
              // compact, and only when the context is large enough to be the plausible cause.
              if (idleAbortRecoveries === 1) {
                emit({ type: "status", timestamp: now(), runId, message: "idle timeout — resending the same prompt unchanged (server prompt cache preserved)" });
                // QA1029 T2(VSCODE-BUG-005): 아래 숫자는 실제로 발화한 제한(`runEffectiveDeadlineMs` — 첫 토큰이면 600초)이다. 종전 `idleAbortMs` 는
                // 첫 토큰 중단에도 requestTimeout(900초)을 말해, 한 화면에 600 · 300 · 900 세 숫자가 섞였다.
                emit({ type: "recovery", timestamp: now(), runId, tool: undefined, errorSummary: `idle timeout ${Math.round((runEffectiveDeadlineMs ?? idleAbortMs) / 1000)}s — resending unchanged (${idleAbortRecoveries}/${MAX_IDLE_ABORT_RECOVERIES})` });
              } else {
                let idleRetryCompacted = false;
                const estimatedTokens = lastInputTokens > 0 ? lastInputTokens : estimateTokens(messages);
                // RC-17 (Plan 120): compare against the RESOLVED profile/model window, not the raw
                // global settings.contextWindow.maxTokens — a profile/model with a smaller declared
                // window previously never crossed this gate because the ratio was computed against the
                // (larger) global default instead of the window it will actually be compacted against.
                // Plan 167 F-02: never above the compactor's own trigger — a context past the point where proactive compaction
                // starts is large enough to be the plausible cause.
                if (estimatedTokens >= Math.min(resolvedCompactionWindow * IDLE_COMPACT_MIN_CONTEXT_RATIO, compactionTrigger)) {
                  // The compactor itself only returns outcome:"compacted" after validating real
                  // progress (afterTokens < beforeTokens) and tool-pair well-formedness, so no separate
                  // outer progress check is needed here — invariant 6 is enforced inside compactMessages.
                  const idleCompact = await runContextPreflight(this.options.session, messages, this.options.settings.contextWindow, {
                    reason: "idle-timeout",
                    forceCompact: true,
                    lastInputTokens,
                    profile: compactionProfile,
                    effectiveModel,
                    maxOutputTokens: this.options.settings.generation.maxOutputTokens,
                    provider: this.options.provider,
                    abortSignal: request.abortSignal,
                    auxiliaryContextLoader: preCompactLoader("idle-timeout"),
                    learnedMaxTokens,
                    serverWindowTokens,
                    ...ledgerCompactionOptions,
                  });
                  noteCompaction(idleCompact.result, "idle-timeout");
                  if (idleCompact.compacted) {
                    messages = idleCompact.messages;
                    clearEstimateCache(messages);
                    lastInputTokens = 0;
                    idleRetryCompacted = true;
                    emit({ type: "status", timestamp: now(), runId, message: "idle timeout — context compacted before retry" });
                    await injectSnapshot("after-compaction", true); // Plan 171 §6.3
                  } else {
                    emit({ type: "status", timestamp: now(), runId, message: "idle timeout — compaction made no progress; retrying with activity hint only" });
                  }
                } else {
                  emit({ type: "status", timestamp: now(), runId, message: "idle timeout — context below compaction threshold; retrying with activity hint only" });
                }
                messages.push({ role: "user", content: markSyntheticTurn(buildIdleAbortHint(Math.round((runEffectiveDeadlineMs ?? idleAbortMs) / 1000),idleAbortRecoveries, MAX_IDLE_ABORT_RECOVERIES)) });
                // Plan 167 F-01/F-03: 압축으로 본문이 바뀐 재시도만 max_tokens · 표본 est 를 다시 정한다(게이트는 다시 타지 않는다).
                if (idleRetryCompacted) adoptRequestBudget(requestBudgetAfterChange());
                emit({ type: "recovery", timestamp: now(), runId, tool: undefined, errorSummary: `idle timeout ${Math.round((runEffectiveDeadlineMs ?? idleAbortMs) / 1000)}s — compacting and retrying (${idleAbortRecoveries}/${MAX_IDLE_ABORT_RECOVERIES})` });
              }
              attempt += 1;
              retryProviderIteration = true;
            } else {
            const failure = classifyFailure(error, "provider");
            lastClassifiedFailureKind = failure.kind;
            emit({ type: "failure", timestamp: now(), runId, failure });

            // C-02/C-03: context_overflow is not retryable by resending — force-compact then retry,
            // but BOUNDED. The recovery stops when (a) the per-run overflow budget is exhausted, or
            // (b) compaction failed to actually shrink the payload (same message count AND no
            // oversized single message we can trim). This prevents the unbounded compact→retry loop
            // when the provider keeps rejecting an already-minimal-but-still-too-large context.
            /*
             * 이미지가 원인인 4xx — 한 번만 텔스트로 다시 보낸다 (GUI_Plan 52 B-2).
             *
             * 모델이 그림을 못 받는다는 것을 여기서야 알 수 있다 — 이름으로 추정하지
             * 않기로 했으므로(D-2), 배우는 자리는 실제 거절뿐이다.
             *
             * 두 가지를 동시에 지킨다.
             *
             *  · **한 번만.** `visionFallbackUsed` 가 무한 재시도를 막는다(CLAUDE.md 반복 규칙).
             *    두 번째로 같은 오류가 오면 이미지 탓이 아니므로 원래 오류를 보인다.
             *  · **조용히 바꾸지 않는다.** 그림을 빼고 다시 보내는 것은 사용자가 본 것과
             *    다른 요청이다. `updateKey: "vision"` 으로 화면에 적는다.
             */
            /*
             * 아는 문구와 **모르는 4xx** 를 나눠 다룬다 (56회차).
             *
             * `imageRejectionReason` 의 목록은 구현체 문서에서 옮긴 것이지 진짜 vision
             * 모델로 확인한 것이 아니다. 목록에 없는 문구를 만나면 사용자는 그림을 붙일
             * 때마다 알 수 없는 오류를 받고 이유를 영원히 모른다 — 이 계획이 없애려던
             * 조용한 실패다. 그래서 모르는 4xx 도 한 번은 그림 없이 다시 보낸다.
             *
             * 다만 **문구는 다르다.** 아는 경우는 원인을 말하고, 모르는 경우는 "거절돼
             * 다시 보낸다" 까지만 말한다 — 안다고 단정하지 않는다.
             */
            /*
             * 서버가 프롬프트를 읽다가(prefill) 연결을 끊었다 — 문맥 초과와 같은 길로 보낸다 (2026-10-16, GUI_Plan 53 §5).
             *
             * 실측(R5): 긴 메시지가 이렇게 끊긴 뒤 같은 대화에서 무엇을 보내도 같은 긴 기록을 통째로 다시 보내 또 끊겼고,
             * 새 대화만 됐다. 로컬 서버는 너무 긴 프롬프트를 400 으로 거절하지 않고 이렇게 끊기도 한다. **이 시도에서 출력을
             * 하나도 받지 못했을 때만**이다 — 응답 도중에 끊긴 것은 네트워크 사고일 수 있어 예전 그대로 둔다.
             * 압축이 줄이지 못하면(지금 보낸 메시지 자체가 너무 크면) 아래 분기가 `lastFailureKind` 를 남겨 다음 실행이
             * 시작할 때 압축한다 — 그래서 같은 대화의 다음 질문은 회복된다.
             */
            const prefillAbort = !attemptHadOutput && PREFILL_ABORT_RE.test(failure.message ?? "");
            const imagesInPlay = sendImages && !visionFallbackUsed && messages.some((message) => message.images?.length);
            const imageReason = imagesInPlay ? imageRejectionReason(failure.message, failure.httpStatus) : undefined;
            const blindRetry = imagesInPlay && !imageReason
              && retryWithoutImagesWorthTrying(failure.kind, failure.httpStatus);
            if (imageReason || blindRetry) {
              sendImages = false;
              visionFallbackUsed = true;
              // Plan 167 F-04: 그림을 뺀 본문이 다음 시도의 표본 est 다. max_tokens 는 그대로 둔다(본문이 줄었을 뿐이다 — 계획 F-03).
              adoptRequestBudget(requestBudgetAfterChange(), true);
              attempt += 1;
              retryProviderIteration = true;
              emit({
                type: "status",
                timestamp: now(),
                runId,
                updateKey: "vision",
                message: imageReason
                  ? `이 모델이 이미지를 받지 못했습니다 (${imageReason}). 그림 대신 파일 경로만 보내 다시 시도합니다 — 모델은 read_media_file 로 그 파일을 읽을 수 있습니다.`
                  : `요청이 거절돼(${failure.httpStatus}) 그림 없이 한 번 더 보냅니다. 이 모델이 그림을 못 받는 것일 수 있습니다 — 그렇다면 프로필의 "이미지 입력"을 "보내지 않는다" 로 두세요.`,
              });
              emit({
                type: "recovery",
                timestamp: now(),
                runId,
                tool: undefined,
                errorSummary: imageReason
                  ? `provider rejected image input (${imageReason}); resending as a text path`
                  : `request rejected (${failure.httpStatus}); retrying once without the image`,
              });
            } else if (failure.kind === "context_overflow" || prefillAbort) {
              // Plan 121 §3.4/§3.5: learn the provider's real window from an overflow error that
              // carries an unambiguous numeric limit, keyed so it never leaks to another profile/model.
              // Fire-and-forget: a registry write must never block or fail the recovery path.
              const overflowMessage = error instanceof Error ? error.message : String(error);
              const learned = parseContextOverflowLimit(overflowMessage);
              if (learned && this.options.contextWindowRegistry) {
                void this.options.contextWindowRegistry.observe(compactionWindowKey, learned.maxTokens, learned.limitKind).catch(() => undefined);
              }
              /*
               * Plan 167 F-04: 서버가 밝힌 입력 토큰 수(llama.cpp `n_prompt_tokens`, "… in the messages")는 이 요청 본문 추정과 짝지은
               * **정확 표본**이다(EMA 없이 그 비율). 함께 밝힌 창(`n_ctx` 등)은 서버 계측 캐시에 `server-reported` 로 둔다. 숫자를 못
               * 읽으면 아무것도 하지 않는다. 오류 문장은 어디에도 기록하지 않는다 — 숫자만 쓴다.
               */
              const overflowCounts = failure.kind === "context_overflow" ? parseOverflowTokenCounts(overflowMessage) : undefined;
              if (overflowCounts && attemptCalibrationKey && attemptRequestEstimate > 0 && this.options.tokenCalibrationStore) {
                this.trackBackgroundTask(this.options.tokenCalibrationStore.recordSample(attemptCalibrationKey, overflowCounts.promptTokens, attemptRequestEstimate, true));
              }
              // Plan 167 F-05: the server-reported window just proved too optimistic — drop that cache entry so
              // the next run probes again (the learned bound above already wins for this run). Fire-and-forget.
              // When the error itself names the server's window (F-04), store that instead of dropping the entry.
              if (failure.kind === "context_overflow" && this.options.serverCapabilityProbe) {
                const probe = this.options.serverCapabilityProbe;
                // 실행 모델로 키를 잡는다(리뷰 M-15) — 실행 모델이 프로필 모델과 다르면 프로필 모델의 항목을 건드리지 않는다.
                void (overflowCounts?.windowTokens !== undefined ? probe.recordOverflowWindow(compactionProfile, overflowCounts.windowTokens, effectiveModel) : probe.invalidateWindow(compactionProfile, effectiveModel)).catch(() => undefined);
              }
              // 리뷰 L-3: 이 run 이 배운 더 작은 창을 게이트 · 게이지 · 재시도 max_tokens 에 곧바로 쓴다(종전에는 다음 run 부터).
              adoptLearnedWindow(learned?.maxTokens, overflowCounts?.windowTokens);
              // H-02: flush any partial text before compaction so it is preserved in history.
              let overflowPartial = "";
              if (attemptHadOutput) {
                const partial = capturePartialReply(text, flushedAssistantLength);
                if (partial) {
                  messages.push({ role: "assistant", content: partial });
                  flushedAssistantLength = text.join("").length;
                  overflowPartial = partial;
                }
              }
              /*
               * 리뷰 M-1: 서버가 입력 토큰과 창을 밝혔고 입력은 창에 들어가는데(최소 답 공간 이상 남는다) 이번 `max_tokens` 가 남은 자리보다
               * 크면 — 원인은 출력 예약이다(vLLM "'max_tokens' … is too large … your request has N input tokens", OpenAI "(N in the messages,
               * M in the completion)"). 압축하지 않고 같은 본문을 `max_tokens = 창 − 입력` 으로 한 번 다시 보낸다. 압축은 대화를 줄이지만 이
               * 거절을 고치지 못해, 작은 창 · 보정 전에는 같은 값으로 재시도 3회를 헛썼다. overflow 복구 상한 안에 든다.
               */
              const reportedWindow = learned?.maxTokens ?? overflowCounts?.windowTokens;
              const completionRoom = reportedWindow !== undefined && overflowCounts ? reportedWindow - overflowCounts.promptTokens : undefined;
              const completionRetry = !prefillAbort && !overflowPartial && completionRoom !== undefined && completionRoom >= COMPLETION_RETRY_MIN_TOKENS
                && requestMaxTokens !== undefined && requestMaxTokens > completionRoom && overflowRecoveries < MAX_OVERFLOW_RECOVERIES;
              if (completionRetry) {
                requestMaxTokens = completionRoom;
                overflowRecoveries += 1;
                attempt += 1;
                retryProviderIteration = true;
                announcedOutputCap = completionRoom;
                emit({ type: "status", timestamp: now(), runId, updateKey: "output-cap", message: `output cap reduced to ${completionRoom} tokens — window ${reportedWindow}, prompt ~${overflowCounts!.promptTokens}` });
                emit({ type: "recovery", timestamp: now(), runId, tool: undefined, errorSummary: `provider rejected the requested output reservation; resending with max_tokens ${completionRoom} (overflow recovery ${overflowRecoveries}/${MAX_OVERFLOW_RECOVERIES})` });
              }
              if (!completionRetry && overflowRecoveries >= MAX_OVERFLOW_RECOVERIES) {
                if (overflowPartial) finalAssistantText = overflowPartial;
                if (this.options.session) {
                  this.options.session.lastFailureKind = "context_overflow";
                  if (prefillAbort) this.options.session.lastFailedPromptTokens = estimateTokens(messages);
                }
                emit({ type: "status", timestamp: now(), runId, message: `context overflow persisted after ${overflowRecoveries} compaction attempt(s); giving up to avoid a loop` });
                throw error;
              }
              let overflowCompact: Awaited<ReturnType<typeof runContextPreflight>> | undefined;
              if (!completionRetry) {
                emit({ type: "status", timestamp: now(), runId, message: `${prefillAbort ? "provider closed the connection while reading the prompt (prefill) — treating it as context pressure" : "context overflow from provider"} — force-compacting and retrying (overflow recovery ${overflowRecoveries + 1}/${MAX_OVERFLOW_RECOVERIES})` });
                overflowCompact = await runContextPreflight(this.options.session, messages, this.options.settings.contextWindow, {
                  reason: "overflow-forced",
                  forceCompact: true,
                  lastInputTokens,
                  profile: compactionProfile,
                  effectiveModel,
                  maxOutputTokens: this.options.settings.generation.maxOutputTokens,
                  provider: this.options.provider,
                  abortSignal: request.abortSignal,
                  auxiliaryContextLoader: preCompactLoader("overflow"),
                  // Use the just-parsed limit immediately (the async registry write won't reflect for
                  // this recovery); fall back to the run-start learned bound. A prefill disconnect carries
                  // no number, but the size it refused IS one — aim below it (GUI_Plan 53 §5).
                  learnedMaxTokens: smallerBound(learned?.maxTokens ?? overflowCounts?.windowTokens ?? learnedMaxTokens, prefillAbort ? Math.floor(estimateTokens(messages) * PREFILL_RETRY_FRACTION) : undefined),
                  serverWindowTokens,
                  ...ledgerCompactionOptions,
                });
              }
              if (overflowCompact) noteCompaction(overflowCompact.result, "overflow");
              // The compactor only returns outcome:"compacted" after validating real progress
              // (afterTokens < beforeTokens) and tool-pair well-formedness (invariant 6), so no separate
              // outer reduction/well-formedness check is needed here.
              if (overflowCompact?.compacted) {
                messages = overflowCompact.messages;
                clearEstimateCache(messages);
                // H-01: reset stale provider token count so the next preflight sizes the smaller set.
                lastInputTokens = 0;
                // Plan 171 §6.3: 압축 직후의 스냅샷 — 예산을 다시 정하기 전에 넣어 그 바이트까지 잰다.
                await injectSnapshot("after-compaction", true);
                // Plan 167 F-01/F-03: 압축된 본문으로 max_tokens · 표본 est 만 다시 정한다(게이트는 다시 타지 않는다).
                adoptRequestBudget(requestBudgetAfterChange());
                overflowRecoveries += 1;
                attempt += 1;
                retryProviderIteration = true;
                // Recovery succeeded and the run continues normally — do NOT mark lastFailureKind here;
                // that would force an unrelated later run to compact for a condition this run resolved.
                emit({ type: "recovery", timestamp: now(), runId, tool: undefined, errorSummary: overflowCompact.warning ?? "context compacted after overflow" });
              } else if (overflowCompact) {
                // Compaction did not reduce the payload (or produced a malformed set) — retrying would
                // loop. Surface the error.
                if (overflowPartial) finalAssistantText = overflowPartial;
                if (this.options.session) {
                  this.options.session.lastFailureKind = "context_overflow";
                  if (prefillAbort) this.options.session.lastFailedPromptTokens = estimateTokens(messages);
                }
                emit({ type: "status", timestamp: now(), runId, message: "context overflow compaction made no progress; surfacing provider error" });
                throw error;
              }
            } else {
              // H-02: for network/timeout failures after partial TEXT output, flush the text first
              // so it is preserved even if we ultimately cannot retry.
              const failedPartial = attemptHadOutput ? capturePartialReply(text, flushedAssistantLength) : "";
              if (attemptHadOutput && !failure.retryable) {
                if (failedPartial) {
                  messages.push({ role: "assistant", content: failedPartial });
                  flushedAssistantLength = text.join("").length;
                }
              }
              const decision = retryPolicy.decide(failure, attempt, attemptHadOutput, Date.now() - providerCallStartedAt);
              if (decision.retry) {
                attempt = decision.nextAttempt;
                retryProviderIteration = true;
                emit({ type: "retry", timestamp: now(), runId, attempt, message: decision.message, ...(decision.maxAttempts ? { maxAttempts: decision.maxAttempts } : {}) });
                // QA1029 T2(DESKTOP-BUG-009): 복구 안내는 첫 재시도에만 — 같은 문장이 재시도마다 한 줄씩 쌓였다(실측 9줄). 진행은 아래 `stall` 줄이 제자리에서 말한다.
                // 실패 종류마다 한 번 — 유휴 복구가 `attempt` 를 먼저 올렸어도 빠지지 않게 번호가 아니라 종류로 센다(독립 검토 LOW).
                if (!recoveryNoticedKinds.has(failure.kind)) {
                  recoveryNoticedKinds.add(failure.kind);
                  emit({ type: "recovery", timestamp: now(), runId, ...recoveryRecipeForFailure(failure) });
                }
                /*
                 * QA1029 T2(CLI-BUG-001 · VSCODE-BUG-006 · DESKTOP-BUG-009): 대기 동안 정지 감시 · 시도 상한 타이머를 멈춘다. 이 대기는
                 * 이 시도의 `finally` 보다 먼저 돌아서 정지 감시가 계속 깨어 있었고, 연결 거부 · 500 대기 중에 "15초째 첫 응답을 보내지
                 * 않습니다… 600초" 를 말했다(서버는 이미 답했다), `requestTimeout=15` 에서 "47초째" 가 나왔다(대기 30초가 더해졌다).
                 * 대신 무엇을 왜 얼마나 기다리는지 한 줄(`stall`, 모든 호스트가 제자리 갱신)로 말한다. `finally` 가 다시 지우는 것은 무해하다.
                 */
                if (stallTimer !== undefined) clearInterval(stallTimer);
                clearInterval(absoluteAttemptTimer);
                const retryReason = isServerUnreachable(failure.message, failure.httpStatus) ? "server not reachable"
                  : failure.httpStatus ? `HTTP ${failure.httpStatus}` : failure.kind;
                emit({
                  type: "status", timestamp: now(), runId,
                  message: `provider ${retryReason} — retry ${attempt}/${decision.maxAttempts ?? attempt} in ${Math.max(0, Math.round((decision.delayMs ?? 0) / 1000))}s`,
                  updateKey: "stall",
                });
                // Abort-aware backoff: a Retry-After delay can be minutes long; without racing the
                // abort signal, pressing Stop during the wait silently blocks until the timer fires.
                // P1-4: auto-record long rate-limit waits so the host can surface and resume them.
                if (decision.delayMs && decision.delayMs > 0 && decision.rateLimitMode === "long-wait" && this.options.session?.workspaceRoot) {
                  const rlWait = this.options.session.workspaceRoot;
                  void Promise.all([
                    import("./RateLimitWaitStore.js").then(({ RateLimitWaitStore }) =>
                      new RateLimitWaitStore(rlWait).record(decision.delayMs!, "auto-detected rate-limit")),
                    import("./NotificationStore.js").then(({ NotificationStore }) =>
                      new NotificationStore(rlWait).record("rate-limit-wait", `long wait ${Math.round(decision.delayMs! / 1000)}s auto-recorded`)),
                  ]).catch(() => {
                    emit({ type: "status", timestamp: now(), runId, message: "[rate-limit] warning: could not persist waiting state to disk", updateKey: "rl-persist-warn" });
                  });
                  emit({ type: "status", timestamp: now(), runId, message: `[rate-limit] long wait ${Math.round(decision.delayMs / 1000)}s — auto-recorded waiting state` });
                }
                if (decision.delayMs && decision.delayMs > 0) await sleep(decision.delayMs, request.abortSignal);
                if (request.abortSignal?.aborted) { retryProviderIteration = false; throw new Error("Run aborted during retry backoff."); }
              } else {
                if (failedPartial) finalAssistantText = failedPartial;
                throw error;
              }
            }
            }
          } finally {
            const memorySnapshot = memorySampler?.finish();
            const echoScope = this.options.provider.reasoningEchoScope?.(effectiveModel || request.model);
            if (echoScope && this.options.session) {
              const echo = mergeReasoningEcho(this.options.session.reasoningEcho, echoScope, reasoningByToolCallId, messages);
              if (echo.length) this.options.session.reasoningEcho = echo;
              else delete this.options.session.reasoningEcho;
            }
            if (stallTimer !== undefined) clearInterval(stallTimer);
            clearInterval(absoluteAttemptTimer);
            request.abortSignal?.removeEventListener("abort", forwardAbort);
            // `finally`이므로 실패·중단한 시도도 종료 기록이 남는다. 성공 경로에만 두면
            // 분석이 필요한 경우에 정확히 비게 된다(GUI_Plan 46 §5 위험표). 라벨은 시작 때 번호 — 재시도 분기가 `attempt` 를 먼저 올린다.
            traceStep({ emit }, providerLabel, `attempt ${attemptNumber}`, {
              category: "provider",
              status: attemptOutcome,
              durationMs: Date.now() - attemptStartedAt,
              runId,
            });
            /*
             * Plan 173 §4.1 · §4.4: 요청 지표 — 저장소가 켜져 있을 때만(꺼진 기본값은 아무것도 쓰지 않는다, D-14). 추정(송신 전 게이트 판정의 최종
             * 본문 추정)과 서버 보고(이 시도의 usage — 없으면 NULL)를 다른 열에. TTFT · 전체 소요 · 창 · 결과. 본문 · 모델 출력은 싣지 않는다.
             */
            if (contextStore && ledgerSessionId) {
              const opened = contextStore.store();
              if (opened) {
                const reportedInput = attemptUsage && (attemptUsage.inputTokens !== undefined || attemptUsage.cacheReadTokens !== undefined) ? attemptPromptTokens : undefined;
                recordContextMetric(opened.store, opened.scope, {
                  operation: "request", sessionId: ledgerSessionId, success: attemptOutcome === "ok", durationMs: Date.now() - attemptStartedAt,
                  ...(requestEstimate > 0 ? { estimatedInputTokens: requestEstimate } : {}),
                  ...(reportedInput !== undefined ? { providerInputTokens: reportedInput } : {}),
                  // 캐시 적중: Anthropic 은 `cacheReadTokens`(입력에서 뺀 값 — 위 합계에 더했다), OpenAI 호환은 입력에 이미 든 `cached_tokens`.
                  ...((attemptUsage?.cacheReadTokens ?? attemptCachedInputTokens) !== undefined ? { providerCachedTokens: attemptUsage?.cacheReadTokens ?? attemptCachedInputTokens } : {}),
                  // Plan 173 §4.4: purpose — 이 반복의 첫 시도는 `main`, 같은 반복을 다시 보낸 것(재시도 · 넘침 복구 · 그림 뺀 재전송 · 유휴 복구)은
                  // `retry`. attemptId 는 시도 하나를 가리키는 키(run · 반복 · 시도) — 같은 요청의 여러 행을 묶지 않게.
                  detail: {
                    runId, iteration, attempt: attemptNumber, attemptId: `${runId}:${iteration}:${attemptNumber}`, purpose: attemptNumber > 1 ? "retry" : "main",
                    model: effectiveModel || request.model || "default",
                    usageReceived: attemptUsage !== undefined,
                    ...(attemptUsage?.outputTokens !== undefined ? { outputTokens: attemptUsage.outputTokens } : {}),
                    ...(attemptFirstEventAt > 0 ? { ttftMs: attemptFirstEventAt - attemptStartedAt } : {}),
                    ...(attemptServerTimings?.promptMs !== undefined ? { serverPromptMs: attemptServerTimings.promptMs } : {}),
                    ...(attemptServerTimings?.promptTokens !== undefined ? { serverPromptN: attemptServerTimings.promptTokens } : {}),
                    ...(attemptServerTimings?.cachedTokens !== undefined ? { serverCacheN: attemptServerTimings.cachedTokens } : {}),
                    ...(resolvedCompactionWindowInfo.state === "known" ? { windowTokens: resolvedCompactionWindowInfo.tokens } : {}),
                    windowState: resolvedCompactionWindowInfo.state,
                    outcome: attemptOutcome,
                    ...(memorySnapshot ?? {}),
                  },
                });
              }
            }
          }
        } while (retryProviderIteration);
        // F-05 (Plan 124): stop the outer iteration loop after the one-shot plan_decompose success.
        // hadTool is true here, so the natural `!hadTool` break at the end of the iteration would not
        // fire — this cleanly ends the run with a success stop reason instead.
        if (decomposeOneShotDone) { stopReason = "final_answer"; terminalDecomposeSuccess = true; break; }
        if (terminalControlSuccess) { stopReason = "final_answer"; break; }
        if (steered) {
          stopReason = "final_answer";
          if (steerRollbacks < MAX_STEER_ROLLBACKS) {
            steerRollbacks += 1;
            iteration -= 1;
          } else {
            emit({ type: "status", timestamp: now(), runId, message: `steer rollback budget exhausted after ${MAX_STEER_ROLLBACKS}; iteration counter advances normally` });
          }
          continue;
        }
        // Plan 127 (D-03): an attempted call is compliance with the forced-tool re-prompt, whatever the
        // tool then returned — so this tracks hadTool, not tool success.
        if (hadTool) toolCalledSinceNoToolRecovery = true;
        /*
         * 가장 최근 도구 단계가 실패했으면 그 뒤의 설명은 답이다 (2026-10-02, 종합 QA 2회차 BUG-103).
         *
         * 실측(실제 로컬 모델, 2/2): curl 이 연결 거부로 실패 → 모델이 그 사실을 옳게 설명 → 여기서 그 설명을 폐기하고
         * 도구를 강제 → 모델이 같은 명령을 다시 실행해 또 실패 → RUN_TOOL_ERROR. 아래 재시도 힌트의 목적은 "로컬 상태를
         * 관찰하고 그 결과로 답하라" 인데, 실패한 결과를 받고 그것으로 답했으면 이미 관찰했다. 강제는 실패한 명령의
         * 반복만 낳는다(부작용이 있는 명령이면 더 나쁘다). 성공한 도구 뒤의 산문(Plan 86·127)과 도구 없는 산문은 그대로
         * 강제한다 — `test/no-tool-recovery-after-failure.test.ts`.
         */
        // 연속 실패 수는 라운드에서 앞 run() 의 것을 이어받을 수 있다 — 판정은 이 run() 몫으로만 한다. "이 run() 에서 도구를 불렀다" 만
        // 보면 이어받은 수가 남은 채 예산 밖 거절(신선도 soft-block)이나 반복 재생만 한 run() 의 산문이 '실패 뒤 설명' 으로 오인됐다
        // (2026-10-21, 검토 LOW-2). 라운드 밖에서는 종전 `consecutiveToolFailures > 0` 과 같다.
        const lastToolStepFailed = consecutiveToolFailuresThisRun > 0;
        if (stopReason === "final_answer" && !hadTool && !toolCallErrorRepaired && inferredToolChoice && !lastToolStepFailed && !explicitToolChoiceSatisfied && !inferredToolChoiceSatisfied) {
          const noToolText = captureUnflushedText(text, flushedAssistantLength);
          // F-03 (Plan 119): no-tool recovery is for a genuine narration-only answer (a terminal
          // marker with NON-EMPTY text and no tool call). A terminal marker with NO text at all is a
          // clean empty response instead — that belongs to EmptyResponseRecoveryHook below. Without
          // this gate, a swallowed timeout/abort (zero output) could previously be misread as "the
          // model narrated instead of acting" and get the wrong recovery message.
          if (noToolText && noToolRecoveryAttempts >= 1 && !toolCalledSinceNoToolRecovery) {
            // Plan 127 (D-03): the retry budget is already spent and the model answered in prose AGAIN.
            // Prompt inference can be wrong, so keep its existing prose behaviour. An explicit caller
            // contract (required/named tool) cannot be reported as successful after repeated non-compliance.
            endedNoToolAfterRecovery = true;
            if (request.toolChoice && request.toolChoice !== "auto") {
              stopReason = "tool_error";
              requiredToolNotUsed = true;
              emit({ type: "error", timestamp: now(), runId, fatal: true, message: "REQUIRED_TOOL_NOT_USED: the model did not execute the explicitly required tool after recovery; the task is not verified as complete." });
            }
          }
          if (noToolText && noToolRecoveryAttempts < 1) {
            messages.push({ role: "assistant", content: noToolText });
            // 105회차: 버리지 않고 들고 있는다 — 재시도가 빈손이면 이것이 최종 답이 된다.
            noToolFallbackText = noToolText;
            flushedAssistantLength = text.join("").length;
            noToolRecoveryAttempts += 1;
            forceToolChoiceNextIteration = true;
            // Plan 127 (D-03): compliance is measured from THIS re-prompt onward — tool calls the model
            // made earlier in the run do not excuse ignoring the instruction it is about to be given.
            toolCalledSinceNoToolRecovery = false;
            // Plan 86 (W-2): the iteration status interpolates lastActivity, which only tool calls
            // update — without this reset, the retry iteration re-displays the PREVIOUS tool call
            // (e.g. "read_file: plan/…"), which reads as the agent repeating the same tool every
            // iteration when it is actually retrying a discarded no-tool answer.
            lastActivity = "retrying with required tool use (previous answer had no tool call)";
            messages.push({ role: "user", content: markSyntheticTurn(buildGenericNoToolRecoveryHint(request.prompt)) });
            emit({
              type: "recovery",
              timestamp: now(),
              runId,
              errorSummary: "The model answered without calling tools for a workspace/status request; retrying with tool_choice=required.",
            });
            continue;
          }
        }
        if (stopReason !== "final_answer" || (!hadTool && !toolCallErrorRepaired)) break;
        // R-01: Detect response-text loops. Compare the preamble text of this iteration
        // with the previous one; if they share a long common prefix, the model is stuck.
        {
          const iterText = text.join("").slice(textLenAtIterStart).trim();
          const iterPrefix = iterText.slice(0, RESPONSE_LOOP_PREFIX_LEN);
          const minLen = Math.min(iterPrefix.length, prevIterTextPrefix.length);
          if (minLen >= RESPONSE_LOOP_EXACT_MIN) {
            const commonLen = commonPrefixLength(iterPrefix, prevIterTextPrefix);
            // Loop if the absolute common prefix is long (≥100, paraphrase/elaboration loop) OR the
            // two preambles are ≥90% identical even when short — the latter catches a ~47-char
            // "I'll analyze the structure" repeated verbatim each iteration, which the 100-char gate missed.
            if (commonLen >= RESPONSE_LOOP_MATCH_MIN || commonLen >= minLen * 0.9) {
              responseLoopStreak++;
              if (responseLoopStreak >= MAX_RESPONSE_LOOP_STREAK) {
                if (responseLoopRecoveries < MAX_RESPONSE_LOOP_RECOVERIES) {
                  responseLoopRecoveries++;
                  responseLoopStreak = 0;
                  flushAssistantMessage(messages, text, flushedAssistantLength);
                  flushedAssistantLength = text.join("").length;
                  messages.push({ role: "user", content: markSyntheticTurn(buildResponseLoopHint(iterPrefix, responseLoopRecoveries, MAX_RESPONSE_LOOP_RECOVERIES)) });
                  emit({ type: "status", timestamp: now(), runId, message: `[response loop] repeated preamble detected — injecting recovery hint (${responseLoopRecoveries}/${MAX_RESPONSE_LOOP_RECOVERIES})`, updateKey: "response-loop" });
                } else {
                  stopReason = "tool_error";
                  emit({ type: "error", timestamp: now(), runId, message: `Agent response loop: the same text preamble was repeated ${MAX_RESPONSE_LOOP_STREAK}+ times. Stopping to prevent an infinite loop.`, fatal: true });
                  break;
                }
              }
            } else {
              responseLoopStreak = 0;
            }
          }
          prevIterTextPrefix = iterPrefix;
        }
        if (iteration >= maxIterations) exhaustedIterations = true;
      }
      if (stopReason === "final_answer" && exhaustedIterations) stopReason = "max_iterations";
      // Defensive: if the loop exited because the iteration counter hit the cap (including via
      // steer rollback exhaustion), and the last attempt did not actually reach a final answer,
      // mark this as max_iterations instead of falsely reporting success.
      if (stopReason === "final_answer" && iteration >= maxIterations && steerRollbacks >= MAX_STEER_ROLLBACKS) {
        stopReason = "max_iterations";
      }
    } catch (error) {
      /*
       * **우리가 물어놓고 답을 못 받은 것**은 provider 장애가 아니다 (57회차 R57-F).
       *
       * 이 `catch` 는 루프를 빠져나온 모든 예외를 `provider_error` 로 표시하는 포괄 처리다.
       * 승인/질문 카드의 만료도 예외로 올라오므로 여기로 떨어졌고, 화면은 이렇게 말했다:
       *
       * > 모델 서버와 통신하지 못해 실행이 멈췄습니다.
       * > 설정 › Provider에서 주소·모델 이름·API 키를 확인하세요.
       *
       * 실측(2026-09-04, 실제 모델 · 서버가 살아 있음을 curl 로 확인한 상태에서 2회):
       * 실행 로그에는 `QUESTION_EXPIRED`(`ask_user_question` 을 320초간 아무도 답하지 않음)
       * 와 `PERMISSION_EXPIRED` 가 남았는데 화면은 네트워크 장애를 가리켰다. 자리를 잠깐
       * 비운 사용자가 돌아와 있지도 않은 API 키 문제를 찾는다. 답을 기다리던 카드는 바로
       * 그 화면에 남아 있다.
       *
       * 갈 곳은 **이미 지어져 있었다.** `awaiting_permission` · `awaiting_input` 은
       * "기다리다 시간이 초과되어 실행이 멈췄습니다" 를 이미 말한다(`describeRunStop`).
       * 만료가 그 자리에 닿지 못했을 뿐이다 — AGENTS.md §9.
       *
       * `PlanOrchestrator` 의 provider 분기들은 `failureKind`(timeout · context_overflow ·
       * request_incompatible)로 한 번 더 좁히므로, 만료가 빠져나가도 그 분기에 걸리던
       * 것이 아니다. 두 stopReason 은 이미 그쪽의 "성공이 아닌 모든 결말" 처리에 있다.
       */
      const expiry = interactionExpiry(error);
      if (expiry) {
        stopReason = expiry;
      } else if (runDeadline.timedOut) {
        // stalledAborted is a per-attempt idle timeout — treat as provider_error, not user abort.
        runDeadlineStage = "wall";
        runEffectiveDeadlineMs = runDeadline.timeoutMs;
        stopReason = "provider_error";
      } else {
        stopReason = (!stalledAborted && request.abortSignal?.aborted) ? "aborted" : "provider_error";
      }
      if (stopReason !== "aborted") emit({ type: "error", timestamp: now(), runId, message: error instanceof Error ? error.message : String(error), fatal: true });
    } finally {
      // 라운드의 스칼라 수와 이 run() 이 쓴 반복을 되쓴다 — 실패 · 중단으로 끝난 run() 도 같은 단계의 다음 run() 이 이어 센다 (2026-10-21).
      if (roundCounters) {
        roundCounters.testBuildFailureTotal = testBuildFailureTotal;
        roundCounters.testBuildFailureAbsolute = testBuildFailureAbsolute;
        roundCounters.consecutiveToolFailures = consecutiveToolFailures;
        roundCounters.iterationsBefore = iterationsBefore + iteration;
      }
    }

    // Flush the final assistant text into messages so session restore/export preserves it.
    // - final_answer / max_iterations: natural completion, full text.
    // - incomplete (provider truncation: length / max_tokens): partial text — auto-continue
    //   needs this so the next request includes what the model already said and avoids repeating.
    // abort/provider_error paths still leave partial output unflushed by design — unless the host
    // asked to keep it (`keepInterruptedReply`, below).
    if (stopReason === "final_answer" || stopReason === "max_iterations" || stopReason === "incomplete" || stopReason === "tool_error") {
      const finalDelta = captureUnflushedText(text, flushedAssistantLength);
      if (finalDelta) finalAssistantText = finalDelta;
      flushAssistantMessage(messages, text, flushedAssistantLength);
    } else if (this.options.keepInterruptedReply && (stopReason === "aborted" || stopReason === "provider_error")) {
      /*
       * 멈춘 실행의 부분 답을 "중단됨" 으로 남긴다 (종합 QA 2026-10-17, P2-6).
       *
       * `finalAssistantText` 는 건드리지 않는다 — 정지 훅(기억 요약 등)과 요약 답이 멈춘 답을 완료된 답처럼 다루지 않게.
       * 도구 호출 마크업 뒤는 남기지 않는다(BUG-039 후속): provider 는 중단 때 그 마크업을 이미 내보내지 않지만, 기록은 다음
       * 요청에 그대로 실려 모델이 그것을 호출 예시로 읽으므로 저장하는 이 자리에서도 한 번 더 자른다(`capturePartialReply`).
       *
       * `awaiting_permission` · `awaiting_input` 은 여기 넣지 않는다 (4차 검토 LOW, 결정): 그 정지는 도구 호출을 처리하는 도중에만 나고,
       * 도구 호출 앞의 글은 이미 그 호출 메시지의 본문으로 기록에 들어가 있다 — 남길 부분 답이 없다. `empty_response` 도 같다.
       */
      const partial = capturePartialReply(text, flushedAssistantLength);
      /*
       * 기록의 끝이 평범한 assistant(도구 호출 없음)면 그것은 이 실행이 멈추기 전에 넣은 부분 답이다 — 유휴 회복(I-01) · 오류
       * 갈래(H-02) · 강제-도구 재시도 앞의 답. 실행은 늘 질문을 기록 끝에 넣고 시작하므로 앞 실행의 답일 수 없다. 거기에 이어 붙이고
       * 표시한다 (종합 QA 2026-10-17, 4차 검토 M-2). 새 assistant 를 하나 더 넣으면 `assistant, assistant` 가 저장되어 역할 교대를 강제하는
       * 서버가 다음 요청을 거절하고, 화면은 한 말풍선으로 그린 글을 다시 열면 둘로 나눠 앞 조각에만 "중단됨" 을 빠뜨렸다.
       * 끝이 도구 호출 · 도구 결과 · 질문이면 그 뒤에 새로 넣는다 — 그 앞의 답은 멈춘 자리의 답이 아니다.
       */
      const last = messages.at(-1);
      const lastIsPlainReply = last?.role === "assistant" && !last.toolCalls?.length;
      if (partial && lastIsPlainReply) {
        last.content = last.content ? `${last.content}\n\n${partial}` : partial;
        last.interrupted = true;
      } else if (partial) {
        messages.push({ role: "assistant", content: partial, interrupted: true });
      } else if (lastIsPlainReply) {
        last.interrupted = true;
      }
    }

    /*
     * 강제-도구 재시도가 빈손이면 앞서 폐기한 답을 되살린다 (105회차).
     *
     * 이것이 없으면 사용자는 **둘 다** 잃는다 — 첫 답은 최종 답에서 빠졌고 재시도는 아무
     * 말도 하지 않았으니 화면에 남는 것이 없다. 사고형 모델에서 실제로 그 조합이 난다.
     * 되살렸다는 사실은 말한다 — 조용히 바꾸면 "왜 옛 답이 최종이지" 가 된다.
     */
    if (toolChoiceCameFromPromptInference && !finalAssistantText.trim() && noToolFallbackText.trim()) {
      finalAssistantText = noToolFallbackText;
      emit({
        type: "recovery",
        timestamp: now(),
        runId,
        errorSummary: "The forced-tool retry produced no answer; restoring the earlier response.",
      });
    }

    if (this.options.session) {
      // Replace session.messages with the local working set. This is correct whether or not
      // auto-compaction occurred during the run, since `messages` always reflects the truthful
      // conversation history at this point.
      // F-2 (Plan 105): exclude the per-run hook context block from durable history — it is
      // regenerated fresh on the next prompt, so persisting it only accumulates duplicates.
      /*
       * 적용 스킬은 저장하지 않는다 (GUI_Plan 51 §4.3.3).
       *
       * 매 런 snapshot에서 다시 만들어지므로 저장할 이유가 없고, 저장하면 (가) 스킬을 끈
       * 뒤에도 세션 재개가 그것을 되살리고 (나) 사용자 파일 전문이 세션 파일에 복제된다.
       * `isHookContextMessage`와 같은 성질의 transient 컨텍스트다.
       */
      /*
       * Plan 168 §8.3: run 종료 sync — 교체 **직전**, view = 지역 `messages`. 교체가 같은 객체를 넣으므로 세션 JSON 이 id 를 받는다.
       * 그 뒤 진척 감시(버전을 올리지 않는 작은 트랜잭션): 두 run 연속 지연이 줄지 않으면 알린다. 실패는 지연일 뿐 run 을 멈추지 않는다.
       */
      if (ledgerSessionId) {
        const endSync = await syncLedger(messages, "run-end");
        const lag = endSync ? endSync.lag : ledgerCandidates(messages).length;
        const progress = await ledgerPort?.recordRunLag?.({ sessionId: ledgerSessionId, lag }).catch(() => undefined);
        if (progress && progress.lagRuns >= 2) emitLedgerStatus(ledgerLagMessage(progress.lag));
        contextStore?.scheduleMaintenance();
      }
      this.options.session.messages.splice(0, this.options.session.messages.length,
        ...messages.filter((m) => !isHookContextMessage(m) && !isAppliedSkillContextMessage(m)));
    }
    let continuationHints: string[] | undefined;
    let continuation: RuntimeSummary["continuation"];
    if (this.options.hookExecutor) {
      const sessionMessages = this.options.session?.messages ?? messages;
      const stopResult = await this.options.hookExecutor.runStop(
        {
          runId,
          prompt: request.prompt,
          continuation: request.continuation,
          stopReason,
          text: finalAssistantText,
          sessionMessages,
          sessionId: this.options.session?.id,
          settings: this.options.settings,
          runPurpose: this.options.runPurpose,
          summarize: (input) => this.summarizeForBrain(input.prompt, input.answer, request.model),
          registerBackgroundTask: (task) => this.trackBackgroundTask(task),
          emit,
        },
        emit,
      );
      if (stopResult.injects.length > 0) continuationHints = stopResult.injects;
      continuation =
        stopResult.continuations.find((item) => item.kind === "empty_response") ??
        stopResult.continuations[0];
    }
    // A provider can end normally without emitting any final text. That is not a successful answer:
    // recovery hooks may request a bounded retry, but once they stop, hosts must not keep treating
    // the empty turn as completed or let plan phases advance.
    // Plan 124 (R-03/V-06): EXCEPT a plan-decomposition one-shot. There, the successful `plan_decompose`
    // tool call IS the terminal outcome (F-05 ended the run right after it) — a lack of final assistant
    // text is expected, not a silent failure. Re-classifying it to empty_response would report the run as
    // success=false to telemetry/hooks/DriveRecoveryLedger even though the plan was really created.
    if (stopReason === "final_answer" && finalAssistantText.trim().length === 0 && !terminalDecomposeSuccess && !terminalControlSuccess) {
      stopReason = "empty_response";
    }
    /*
     * Plan 171 §4.1 · §5.1 · §6.1: 저널 마무리 — 송신 표시 쓰기를 모으고, run_ended · run-end 체크포인트 · client_runs. 저널이 이번 run 에
     * 저하(기록 실패로 이벤트를 잃음)되었으면 한 번 알린다(수만, 본문 없음). 실패는 run 결과를 바꾸지 않는다.
     */
    if (journal) {
      await Promise.all(deliveryWrites);
      await this.finishJournalRun(journalRun, stopReason);
      const journalState = ledgerSessionId ? journal.diagnostics(ledgerSessionId) : journal.diagnostics();
      if (journalState.degraded && !journalDegradedAtStart) {
        emit({ type: "status", timestamp: now(), runId, updateKey: "context-store", message: journalDegradedMessage(journalState.lostEvents + journalState.persistFailed) });
      }
    }
    // F-03 (Plan 119): assemble the structured per-run diagnostic. effectiveModel falls back to the
    // provider's own default (never an endpoint/API key) so hosts can tell WHICH backend/model a
    // silent turn actually talked to.
    /*
     * 사고만 하고 답이 없었는가 (105회차).
     *
     * 실측: 무거운 요청에서 로컬 사고형 모델이 출력 예산 16,384 토큰을 전부 사고에 쓰고
     * `finish_reason: "length"` 로 끝났다 — content 0. 짧은 요청에서는 멀쩡하다.
     * 끝나는 방식이 둘로 갈리므로(`length` → incomplete, `stop` → empty_response)
     * **끝난 이유가 아니라 "사고는 왔고 답은 없다" 로** 판정한다.
     *
     * `stopReason` 은 바꾸지 않는다. 이것은 진단이고, 동작을 바꾸면 호출자들의 판단이
     * 함께 흔들린다 — 이번 회차는 원인이 보이게 하는 데까지다.
     */
    const thinkingOnly = reasoningCharsThisRun > 0
      && finalAssistantText.trim().length === 0
      && !anyToolActivityThisRun
      && (stopReason === "empty_response" || stopReason === "incomplete");
    const diagnosticFailureKind: RuntimeAttemptDiagnostic["failureKind"] =
      stopReason === "aborted" ? "aborted" :
      // Plan 167 F-03: 송신 전 게이트의 차단 — provider 실패가 아니다(재시도로 풀리지 않는다).
      stopReason === "context_budget_exceeded" ? "context_budget_exceeded" :
      thinkingOnly ? "thinking_only" :
      stopReason === "empty_response" ? "empty" :
      // runDeadlineStage means the runtime's OWN stall watch fired at some point this run — that is a
      // timeout from the runtime's perspective regardless of how the provider worded the resulting
      // error (e.g. "stream aborted", which classifyFailure's message patterns would otherwise bucket
      // as "aborted"/"provider" — see Plan 119 RC-02/F-03).
      runDeadlineStage ? "timeout" :
      lastClassifiedFailureKind === "timeout" ? "timeout" :
      lastClassifiedFailureKind === "network" ? "network" :
      // Plan 124 (R-05/V-07): preserve context_overflow instead of collapsing it to "provider" so the
      // outer plan loop can distinguish an oversized-prompt exhaustion (do NOT blind-resend) from a
      // generic provider hiccup (safe to retry-now).
      lastClassifiedFailureKind === "context_overflow" ? "context_overflow" :
      // Plan 130 §12 (C-02): preserve request_incompatible instead of collapsing it to "provider" so the
      // plan loop pauses retry-later (a deterministic request-shape rejection) rather than retry-now.
      lastClassifiedFailureKind === "request_incompatible" ? "request_incompatible" :
      lastClassifiedFailureKind ? "provider" :
      // Plan 127 (D-03): `!anyToolActivityThisRun` alone only caught a run that NEVER acted. A run that
      // acted once and then went non-compliant (the reported shape: write_file, then prose loops after
      // the forced-tool retry was spent) was classified clean, so the plan orchestrator saw one success
      // and completed the phase. endedNoToolAfterRecovery covers that ending too.
      (noToolRecoveryAttempts > 0 && finalAssistantText.trim().length > 0 && (!anyToolActivityThisRun || endedNoToolAfterRecovery)) ? "no-tool" :
      undefined;
    const diagnostic: RuntimeAttemptDiagnostic = {
      providerId: this.options.provider.id,
      effectiveModel: request.model ?? this.options.provider.defaultModel,
      providerAttempts: runProviderAttempts,
      firstProviderEventSeen: runFirstProviderEventSeen,
      terminalMarkerSeen: runTerminalMarkerSeen,
      deadlineStage: runDeadlineStage,
      effectiveDeadlineMs: runEffectiveDeadlineMs,
      failureKind: diagnosticFailureKind,
      toolProtocolRepairs: toolProtocolRepairsThisRun,
      // Plan 123 F-05: fold this run's Smart Router candidate failovers (0 when the provider is not a
      // router). Consuming resets the source's counter so the next run starts clean.
      routerCandidates: isRouterFailoverSource(this.options.provider) ? this.options.provider.consumeRouterFailovers() : 0,
    };
    // F-5 (Plan 104): a bare stopReason in the event log could not distinguish context pressure from a
    // provider hiccup from a model that just made no tool calls — field reports of "무언정지" could not
    // be diagnosed without live access to the session. This is additive only: the 3-layer recovery above
    // (empty/incomplete hooks, continuation acceptance) is unchanged.
    if (stopReason === "empty_response" || stopReason === "incomplete") {
      emit({
        type: "status",
        timestamp: now(),
        runId,
        message: `LLM turn diagnostic: stopReason=${stopReason} provider=${diagnostic.providerId} model=${diagnostic.effectiveModel ?? "default"} inputTokens=${usage?.inputTokens ?? 0} outputTokens=${usage?.outputTokens ?? 0} recoveryAttempt=${continuation?.attempt ?? 0}/${continuation?.maxAttempts ?? 0} priorToolActivity=${anyToolActivityThisRun} providerAttempts=${diagnostic.providerAttempts} firstProviderEventSeen=${diagnostic.firstProviderEventSeen} terminalMarkerSeen=${diagnostic.terminalMarkerSeen}${diagnostic.deadlineStage ? ` deadlineStage=${diagnostic.deadlineStage}` : ""}${diagnostic.effectiveDeadlineMs ? ` effectiveDeadlineMs=${diagnostic.effectiveDeadlineMs}` : ""}`,
      });
    }
    /*
     * 사고만 하고 끝났을 때는 **무엇을 바꾸면 되는지**를 말한다 (105회차).
     *
     * 위의 진단 한 줄은 개발자용이라 사용자 화면에 그대로 두면 "또 실패했다" 로만 읽힌다.
     * 이 상황의 처방은 정해져 있다 — 사고 단계를 낮추거나 출력 상한을 올리는 것.
     */
    if (thinkingOnly) {
      emit({
        type: "status",
        timestamp: now(),
        runId,
        updateKey: "think-mode",
        message: `the model spent this turn thinking (${reasoningCharsThisRun} chars) and produced no answer; lower the Think level or raise generation.maxOutputTokens`,
      });
    }
    if (this.options.session) this.options.session.lastStopReason = stopReason;

    this.options.telemetry?.recordSpan("connect.runtime.summary", { run_id: runId, stop_reason: stopReason, success: stopReason === "final_answer" });
    return {
      runId,
      stopReason,
      success: stopReason === "final_answer",
      text: finalAssistantText,
      iterations: iteration,
      // Plan 121 §3.2 (RC-22): the ledger's running total across every iteration this run made, not
      // just the last one — `isEmpty()` is exactly the case where `usage` itself is still undefined
      // (no provider ever returned a usage event), so this preserves the existing "no usage" contract.
      usage: usageLedger.isEmpty() ? usage : usageLedger.snapshot(),
      compactionUsage: compactionUsage.inputTokens > 0 || compactionUsage.outputTokens > 0 ? compactionUsage : undefined,
      // Plan 121 §3.9 fix: end-of-run snapshot (not the cumulative sum) for phase-boundary telemetry;
      // undefined when the provider never reported usage (lastInputTokens stays 0).
      lastInputTokens: lastInputTokens > 0 ? lastInputTokens : undefined,
      continuationHints,
      continuation,
      promptCacheStats: promptCacheStats?.snapshot(),
      diagnostic,
      // Plan 124 (R-04/V-04): durable work evidence for this run. failureAfterWork lets a plan phase tell
      // "mutated then the run failed" (do NOT blind-retry) apart from "failed having done nothing".
      successfulMutationCount: runSuccessfulMutations,
      mutatedFiles: runMutatedFiles.size > 0 ? [...runMutatedFiles] : undefined,
      failureAfterWork: runSuccessfulMutations > 0 && stopReason !== "final_answer",
      // Plan 124 (R-03/V-06): a decomposition one-shot success is a terminal-tool success, not a silent
      // empty turn — flag it so telemetry/hooks read the true outcome.
      terminalToolSuccess: terminalDecomposeSuccess || terminalControlSuccess || undefined,
      requiredToolNotUsed: (requiredToolNotUsed && stopReason === "tool_error") || undefined,
    };
  }

  private drainSteer(): string | undefined {
    return this.pendingSteers.shift();
  }

  /** Plan 121 §3.6: a successful mutating tool changed the workspace — bump the session's mutation
   * revision so a capsule verification stamped at an earlier revision is later treated as stale (a
   * past test pass no longer looks current after this edit). Shared by the normal and the
   * tool-loop-recovery execution paths so neither silently skips the bump. */
  private bumpMutationRevisionIfMutating(toolName: string): boolean {
    const mutating = isMutatingTool(this.options.tools.get(toolName)?.spec.permission);
    if (mutating && this.options.session) {
      this.options.session.mutationRevision = (this.options.session.mutationRevision ?? 0) + 1;
    }
    // Plan 124 (R-04): return whether this tool was a mutation so the run loop can accumulate per-run
    // work evidence (independent of whether a session existed to bump).
    return mutating;
  }

  /**
   * Plan 120 (RC-11): fire preCompact lifecycle hooks BEFORE the compactor runs (the source session is
   * still fully intact at this point) and return the injects so the compactor can use them as
   * auxiliary (advisory-only, never promoted to a user objective) context for the summarizer.
   * Previously this ran AFTER the session was already mutated and its return value was discarded.
   */
  private async runPreCompactHook(runId: string, emit: (event: RuntimeEvent) => void, detail: string): Promise<string[]> {
    if (!this.options.hookExecutor) return [];
    // Plan 121 §3.8: runLifecycle now returns HookContribution[] (hook-ID provenance, byte cap,
    // aggregate deadline — RC-23). ContextCompactor's auxiliaryContext is still a flat string[] for
    // this pass — flatten here rather than widening the compactor's request shape.
    const contributions = await this.options.hookExecutor.runLifecycle({ runId, settings: this.options.settings, event: "preCompact", detail }, emit);
    return contributions.map((c) => c.content);
  }

  /**
   * One-shot, best-effort LLM summary of a completed answer for Second Brain capture. Runs a single
   * non-tool provider request bounded by a timeout; returns undefined on any failure/timeout/empty so
   * the caller falls back to the raw answer. Never throws into the stop-hook path.
   */
  /**
   * 첨부 이미지 하나를 base64 로 읽는다 (GUI_Plan 52 B-2).
   *
   * 경로는 `resolveReadablePath` 를 거친다 — 세션 파일은 사용자가 손으로 고칠 수
   * 있는 JSON 이므로, 거기 적힌 경로를 그대로 열면 작업공간 밖 파일을 모델에게
   * 보내는 통로가 된다. `read_media_file` 과 같은 가드다. 1.8.0 S5: 새 첨부는 중앙 데이터 폴더에 있고
   * 경로가 `connect-data:attachments/…` 다(읽기 전용 예외, 데이터 폴더는 해석기가 정한다). 이전 대화의
   * `.connect-code/attachments/…` 는 작업공간 가드로 그대로 읽힌다(원본은 지우지 않는다 — 결정 3).
   *
   * 못 읽으면 `undefined` 를 돌려 호출부가 본문에 "찾을 수 없음" 을 적게 한다 —
   * 던지지 않는다. 첨부 하나 때문에 실행을 놓치는 것은 과잉이다.
   */
  private async readAttachmentImage(image: { path: string; bytes: number }): Promise<string | undefined> {
    const root = this.options.session?.workspaceRoot;
    if (!root) return undefined;
    try {
      const readContext = { workspaceRoot: root, workspaceDataDir: managedDataDirFor(root) };
      // 앱 데이터(`connect-data:`)는 검증한 핸들에서 읽는다(검토 M1). 작업공간 경로는 예전처럼 readFile.
      const bytes = await readManagedFile(readContext, await resolveReadablePath(readContext, image.path));
      // 상한은 준비 단계가 이미 지켰지만, 그 뒤에 파일이 바뀌었을 수 있다.
      if (bytes.byteLength > MEDIA_MAX_BYTES) return undefined;
      return Buffer.from(bytes).toString("base64");
    } catch {
      return undefined;
    }
  }

  private async summarizeForBrain(prompt: string, answer: string, model?: string): Promise<string | undefined> {
    const trimmed = answer.trim();
    if (!trimmed) return undefined;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), BRAIN_SUMMARY_TIMEOUT_MS);
    try {
      const messages: ChatMessage[] = [
        { role: "system", content: "You organize a completed answer into a concise knowledge-base note. Output 3-8 bullet points capturing the key facts, decisions, and reusable conclusions. No preamble, no headings — bullets only." },
        { role: "user", content: `Task: ${prompt}\n\nAnswer to organize:\n${trimmed.slice(0, BRAIN_SUMMARY_INPUT_CAP)}` },
      ];
      let out = "";
      for await (const event of this.options.provider.stream({ messages, abortSignal: controller.signal, model })) {
        if (event.type === "text-delta") out += event.text;
      }
      const result = out.trim();
      return result.length > 0 ? result : undefined;
    } catch {
      return undefined;
    } finally {
      clearTimeout(timer);
    }
  }
}

/** Short human-readable summary of a compaction outcome for the `contextWindow` event's `detail` field. */
function compactionDetail(result: import("./ContextCompactor.js").CompactionResult): string | undefined {
  // Routine "not-needed" results are gauge-only noise (matches the "ok" status suppression pattern
  // used elsewhere) — every other outcome delegates to the shared formatter (formatCompactionResult)
  // so this can never drift from the /compact response's wording (e.g. a dropped fallbackReason).
  if (result.outcome === "not-needed") return undefined;
  return formatCompactionResult(result);
}

function flushAssistantMessage(messages: ChatMessage[], text: string[], flushedLength: number): void {
  const current = text.join("");
  const delta = current.slice(flushedLength).trim();
  if (delta) messages.push({ role: "assistant", content: delta });
}

function captureUnflushedText(text: string[], flushedLength: number): string {
  return text.join("").slice(flushedLength).trim();
}

/**
 * 끝나지 않은 답을 기록에 넣기 전의 모양 — 도구 호출 마크업부터 뒤는 버린다 (종합 QA 2026-10-17, 4차 검토 LOW).
 * 멈춘 · 실패한 답을 넣는 갈래(유휴 회복 · H-02 · 중단 보존)가 모두 이것을 쓴다. 표식 목록은 provider 와 같은 함수 하나다.
 */
function capturePartialReply(text: string[], flushedLength: number): string {
  return cutAtTextToolCallMarkup(captureUnflushedText(text, flushedLength)).trim();
}

function truncate(value: string): string {
  return value.length > 120 ? `${value.slice(0, 117)}...` : value;
}

/**
 * One-line, user-facing summary of what the agent is doing for a tool call — shown next to the
 * "sending request to backend" status so the user can follow the agent's progress. Picks the most
 * meaningful field from the tool input (command, file path, objective, etc.) and falls back to the
 * tool name. Kept compact via truncate().
 */
function summarizeAgentActivity(toolName: string, input: unknown): string {
  const args = input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  const str = (v: unknown): string | undefined => (typeof v === "string" && v.trim() ? v.trim() : undefined);
  const detail =
    str(args.command) ??
    str(args.path) ??
    str(args.objective) ??
    str(args.title) ??
    str(args.prompt) ??
    str(args.query) ??
    str(args.pattern);
  return truncate(detail ? `${toolName}: ${detail}` : toolName);
}

function stopReasonFromToolError(message: string | undefined): RuntimeStopReason {
  const msg = message ?? "";
  // Noninteractive mode can never satisfy "awaiting_input" — surface as tool_error to avoid a useless Continue loop
  if (/noninteractive mode/i.test(msg)) return "tool_error";
  // Agent-recoverable policy failures: the model can adapt WITHIN the run (author/fix the plan,
  // or delegate to a sub-agent). Classify as recoverable tool_error so the run feeds the error
  // back with a hint instead of hard-stopping. The per-tool recovery budget still caps retries.
  if (isAgentRecoverablePolicyFailure(msg)) return "tool_error";
  if (/permission|approval|plan first/i.test(msg)) return "awaiting_permission";
  if (/user input required|no answer provided/i.test(msg)) return "awaiting_input";
  return "tool_error";
}

/**
 * Policy failures the agent can resolve on its own during the same run — so they must NOT
 * hard-stop the loop. Plan First "no plan yet" and "missing sections" are fixable by writing
 * the plan file; the MULTI-EDIT delegation guard is satisfied by calling multi_agent. Note:
 * Plan First "requires user approval" is deliberately excluded — that is a human gate, so it
 * still surfaces as awaiting_permission below.
 */
function isAgentRecoverablePolicyFailure(message: string): boolean {
  if (/Plan First requires .* before mutating actions/i.test(message)) return true;
  if (/Plan First plan is missing required section/i.test(message)) return true;
  if (/delegates implementation to sub-agents/i.test(message)) return true;
  return false;
}

function usageFrom(event: Extract<ProviderStreamEvent, { type: "usage" }>): RuntimeUsage {
  return {
    inputTokens: event.inputTokens,
    outputTokens: event.outputTokens,
    cacheReadTokens: event.cacheReadTokens,
    cacheWriteTokens: event.cacheWriteTokens,
  };
}

function now(): string {
  return new Date().toISOString();
}

/**
 * 신선도 거절을 경로별로 세는 키 (종합 QA 2026-10-17, 검토 MEDIUM · 재검토 LOW) — 표기 차이(`./a` · `a/../a` · 절대 경로 · `A` · `\`)가
 * 같은 경로로 모이게. 신선도 가드의 키(`path.resolve(workspaceRoot, p).toLowerCase()`)와 같은 규칙이다 — 달라지면 같은 파일이
 * 표기마다 공짜 거절을 한 번씩 받는다. 작업공간을 모르면(세션 없는 호출) 문자열만 다듬는다.
 */
function softBlockPathKey(input: unknown, workspaceRoot?: string): string {
  const raw = input && typeof input === "object" ? (input as { path?: unknown }).path : undefined;
  if (typeof raw !== "string") return "";
  const text = raw.trim();
  if (workspaceRoot) return resolvePath(workspaceRoot, text).toLowerCase();
  return text.replace(/\\/g, "/").replace(/^(\.\/)+/, "").toLowerCase();
}

/** Plan 92 (F-2): the bash tool's `command` string, when present. */
function bashCommandOf(input: unknown): string | undefined {
  if (!input || typeof input !== "object") return undefined;
  const command = (input as { command?: unknown }).command;
  return typeof command === "string" && command.length > 0 ? command : undefined;
}

/** Plan 92 (F-2): true when a bash failure is a test/build command that RAN to completion and exited
 * non-zero — i.e. legitimate fix-loop feedback, as opposed to a refusal (string content, no exitCode)
 * or a timeout (re-running an identical hung command wastes minutes per attempt). */
function isExecutedTestBuildFailure(input: unknown, result: unknown): boolean {
  const command = bashCommandOf(input);
  if (!command || classifyBashCommand(command).lane !== "test_build") return false;
  if (!result || typeof result !== "object") return false;
  const payload = result as { exitCode?: unknown; timedOut?: unknown };
  return typeof payload.exitCode === "number" && payload.exitCode !== 0 && payload.timedOut !== true;
}

function buildToolLoopRecoveryHint(toolName: string, input: unknown, lastResult: string): string {
  const inputSummary = JSON.stringify(input).slice(0, 150);
  return (
    `[Tool loop detected: "${toolName}" was called with the same input multiple times.]\n` +
    `Last input: ${inputSummary}\n` +
    `Last result: ${lastResult.slice(0, 200)}\n\n` +
    `Please analyze why this approach is not working and try a different method. ` +
    `Do not repeat the same command. ` +
    `Consider: verifying the actual directory structure first with a broader search, ` +
    `using a simpler or more targeted command, or breaking the task into smaller steps.`
  );
}

function buildRecoverableToolFailureHint(toolName: string, input: unknown, result: unknown, message?: string, gateEvidence?: readonly string[]): string | undefined {
  const details = toolFailureDetails(result, message, gateEvidence);
  if (!details) return undefined;
  if (/^Unknown tool:/i.test(details)) {
    const inputSummary = JSON.stringify(input).slice(0, 200);
    const isPhaseLifecycleTool = toolName === "phase_complete" || toolName === "phase_run";
    const guidance = isPhaseLifecycleTool
      ? `This phase is already running under PlanOrchestrator. Do not call phase_complete, phase_run, or plan_decompose, and do not edit plan state directly. ` +
        `Complete the current phase's actual work with the available workspace tools, then return a final text response. ` +
        `The orchestrator will verify the result and update the phase status automatically.`
      : `Use only tools included in the current tool schema. If needed, use tool_search to inspect registered tools. ` +
        `Do not retry the missing tool or search for it as a workspace file.`;
    return (
      `[Tool unavailable: "${toolName}" is not registered for this run.]\n` +
      `Input: ${inputSummary}\n` +
      `Error: ${details.slice(0, 800)}\n\n` +
      guidance
    );
  }
  // Internal/coordination tools: model-driven argument tweaks don't help here
  if (INTERNAL_TOOLS_NO_RECOVERY_HINT.has(toolName)) return undefined;
  // Agent-recoverable policy failures (Plan First / multi-edit delegation) get targeted guidance
  // BEFORE the generic non-recoverable skip-list below (which would otherwise swallow them).
  const policyHint = buildPolicyRecoveryHint(details);
  if (policyHint) return policyHint;
  // "bash refused" for shell-syntax reasons (&&, ||, ;, metacharacters) IS recoverable by rewriting
  // the command — give explicit guidance so the model stops re-issuing the identical rejected form.
  // This is the fix for the `cd <path> && git init` infinite-retry loop: the model kept retrying the
  // same `&&` command because no actionable hint was returned.
  if (/bash refused/i.test(details) && /&&|\|\||metacharacter|not supported|"cd"|control characters|unterminated/i.test(details)) {
    return (
      `[bash refused — shell syntax] The command used an unsupported shell construct (e.g. "&&", "||", ";", or other metacharacters). ` +
      `This runtime executes a single command without a shell. Rewrite as ONE command:\n` +
      `- Do NOT prefix with "cd <dir> &&". Instead pass the target path directly to the command (e.g. "git -C <dir> init", "python -m pytest <dir>/tests"), or use a relative path — the working directory is already the workspace root.\n` +
      `- For "git init" specifically, run "git init" alone (no cd) — it initializes the current workspace directory.\n` +
      `Do NOT repeat the same "&&" command; it will keep failing.`
    );
  }
  /*
   * 워크스페이스 밖 경로는 **다시 쏴도 절대 안 된다** — QA v56 (사용자 보고).
   *
   * 실측: 자율 phase 실행이 Rust 빌드를 위해 MSVC 툴체인을 찾으려 했다.
   *
   * ```text
   * Get-ChildItem "C:\Program Files\Microsoft Visual Studio\2022" …
   * → outside_workspace (critical) → 승인 대기 → 자율 실행에는 답할 사람이 없다
   * ```
   *
   * 아래 일반 skip 이 이 경우를 삼켜서 모델에게 **아무 안내도 가지 않았다.** 도구
   * 결과의 거부 문구만 보고 모델은 같은 명령을 다시 쐈고, 비-test/build 실패의 복구
   * 예산은 1회뿐(`recoveries >= 1`)이라 곧바로 예산이 소진돼 phase 가 멈췄다. 18개
   * phase 짜리 계획이 2번에서 끝난 것이 그 결과다.
   *
   * 봉쇄 자체는 **옳다.** 읽기 전용 탐침도 막는 것이 의도된 계약이고
   * (`test/bash-containment.test.ts` 가 `type /etc/passwd` 를 고정한다), RUN 모드는
   * non-critical 을 프롬프트 없이 실행하므로 이 분류기가 유일한 방어선이다. 낮출 것이
   * 아니라 **나갈 길을 말해 줘야** 한다 — 사람 없이는 성공할 수 없는 명령이라는 사실과,
   * 대신 무엇을 할지.
   *
   * 일반 skip 보다 **먼저** 놓는다. 그 줄의 `permission`·`approval` 이 이 문구를 함께
   * 삼키기 때문이다.
   */
  if (/in the (?:active Python environment|user site-packages), outside the workspace/i.test(details) && (toolName === "bash" || toolName === "shell")) {
    // 2026-11-04 QA BUG-005: 경로가 아니라 설치 대상의 문제다 — 나갈 길이 작업 폴더 안의 가상환경이다.
    return (
      `[Blocked — this installs into a Python environment outside the workspace.] It requires human approval and CANNOT succeed on its own. ` +
      `Do not retry it in another form that installs into the same environment.\n` +
      `- Create a virtual environment inside the workspace and use it: \`python -m venv .venv\`, then \`.venv/Scripts/python -m pip install …\` (\`.venv/bin/python\` on macOS/Linux). That needs no approval.\n` +
      `- If the task cannot be done that way, report plainly in your final response what is missing and why.`
    );
  }
  if (/outside the workspace/i.test(details) && (toolName === "bash" || toolName === "shell")) {
    return (
      `[Blocked — path outside the workspace.] This command references a path outside the workspace root, ` +
      `so it requires human approval and CANNOT succeed on its own. Retrying it — or respelling the same path — ` +
      `will fail the same way and will exhaust this run's retry budget.\n` +
      `- If you can do the work inside the workspace, do that instead (all tools already run at the workspace root; use relative paths).\n` +
      `- If the task genuinely requires something outside the workspace (an external toolchain, SDK, or install location), stop probing for it. ` +
      `Report the blockage instead: in a plan phase call phase_status with state='blocked'; otherwise say plainly in your final response what you need and why.`
    );
  }
  // Permission/plan-first/user-input/network errors are not recoverable by adjusting tool input; classify them upstream
  if (/bash refused|permission|approval|plan first|user input|no answer provided|unauthorized|insufficient|denied|not allowed|noninteractive mode/i.test(details)) return undefined;
  if (/ENOTFOUND|ETIMEDOUT|ECONNREFUSED|ECONNRESET|EAI_AGAIN|ERR_NETWORK|ERR_TLS/i.test(details)) return undefined;
  // read_file/edit_file/patch_file already return a user-friendly "File not found" message; skip the duplicate recovery hint
  if (/file not found|target file does not exist|no such file or directory/i.test(details)) return undefined;
  // Plan 92 (F-2): an executed test/build command exiting non-zero is feedback, not a malfunction.
  // The generic "try a different approach / do not repeat" advice below is actively harmful here —
  // observed in the field, it pushed a model to abandon pytest for an unrelated browser MCP tool.
  // Steer the fix loop instead.
  if ((toolName === "bash" || toolName === "shell") && isExecutedTestBuildFailure(input, result)) {
    /*
     * 사용자가 수정을 금지했는지는 모델이 판단한다 (2026-11-04 QA BUG-008). "고치지 마" 에 이 안내가 "fix that code" 를 넣어 시험을 변조했고(실모델 5/7), 낱말 목록으로 가른 첫 수정은
     * 양쪽으로 틀렸다 — "테스트는 건드리지 말고 소스를 고쳐줘" 를 금지로, "Do not make any changes." 를 수정 허용으로 읽었다(독립 검토 H1 · H2). 그래서 런타임은 판정하지 않고 조건을 그대로 말한다.
     */
    return (
      `[Test/build failure — this is feedback, not a tool error.]\n` +
      `The command executed and reported failures. ` +
      `If the user's request forbids changing files or asks only to run something and report, do not change any file: ` +
      `report the failure as it is (the command, the exit code, what failed) and stop. ` +
      `Otherwise read the failure output above carefully, identify the failing test/file/line it points at, ` +
      `fix that code with read_file/edit_file, then re-run the SAME command to verify. ` +
      `Either way, do not weaken or delete the failing tests, do not switch to unrelated tools, and do not wrap the command differently.`
    );
  }
  /*
   * 도구가 **없어서** 실패한 경우는 다르게 말한다 (45회차 QA).
   *
   * 작업대 문서 작업은 `domain-tools-only` 프로파일이라 도구가 여덟 개뿐이다.
   * 그런 자리에서 `write_file` 이 차단됐는데(차단 자체는 정확했다) 이어지는 안내가
   * **"use glob to list workspace files"** 였다 — 그 프로파일에는 `glob` 도 없다.
   *
   * 일반 코딩 기준의 문장 하나가 모든 경우에 나가면, 모델은 없는 도구를 부르려 하고
   * 다시 거부된다. 다른 방법을 찾으라고 하지 말고, **이 프로파일에서는 불가능하다는
   * 사실**을 말해야 모델이 사용자에게 그렇게 전할 수 있다.
   */
  if (/is not available in the [\w-]+ execution profile/i.test(details)) {
    return (
      `[Tool unavailable: "${toolName}" is not part of this execution profile.]
` +
      `Error: ${details.slice(0, 400)}

` +
      `Do not retry this tool and do not substitute another one that is also outside the profile ` +
      `(the profile lists the tools you may call). If the request cannot be completed with the ` +
      `available tools, say so plainly and stop.`
    );
  }
  const isBash = toolName === "bash" || toolName === "shell";
  // For bash, only inject a hint on inspectable failure patterns to avoid spurious hints on every non-zero exit
  if (isBash && !/(Traceback|AttributeError|ImportError|ModuleNotFoundError|has no attribute|command not found)/i.test(details)) return undefined;
  const inputSummary = JSON.stringify(input).slice(0, 200);
  const guidance = isBash
    ? `Do not stop at this error if the task can still be answered by inspecting the actual runtime structure. ` +
      `First verify what exists, then adapt the command. For Python module/version checks, prefer ` +
      `package-specific constants, importlib.metadata.version(...), dir(module), or importing likely submodules ` +
      `instead of assuming module.__version__ exists. Use a different command; do not repeat the same failed input.`
    : `Analyze the error and try a different approach. ` +
      `Do not repeat the same failing input. ` +
      `Consider verifying that the target path or resource exists (use glob to list workspace files), ` +
      `adjusting the parameters, or breaking the task into smaller steps.`;
  return (
    `[Tool failure: "${toolName}" returned an error.]\n` +
    `Input: ${inputSummary}\n` +
    `Error: ${details.slice(0, 800)}\n\n` +
    guidance
  );
}

/**
 * Targeted recovery guidance for agent-recoverable policy failures so the model knows exactly
 * how to proceed instead of treating the block as terminal. Returns undefined for everything
 * else (handled by the generic path).
 */
function buildPolicyRecoveryHint(details: string): string | undefined {
  if (/Plan First requires .* before mutating actions/i.test(details)) {
    return (
      `[Plan First] A current plan is required before any file mutation. ` +
      `Create the plan file (default ".connect-code/current-plan.md") with write_file — writing the plan file itself is always permitted, even in MULTI-EDIT mode. ` +
      `Include every required section header; if any are missing the next attempt will list the exact ones. Then retry your change. Do not stop.`
    );
  }
  if (/Plan First plan is missing required section/i.test(details)) {
    return (
      `[Plan First] The plan file exists but is missing required section(s). ` +
      `The error above lists the exact section headers that must be present — rewrite ".connect-code/current-plan.md" so it contains ALL of them verbatim, then retry. Do not stop.`
    );
  }
  if (/delegates implementation to sub-agents/i.test(details)) {
    return (
      `[Multi-Edit] In MULTI-EDIT mode you must not edit files directly. ` +
      `Call the multi_agent tool to launch sub-agents with non-overlapping write_scope to perform the edits, or delegate_task for a single specialized agent. Do not stop.`
    );
  }
  if (/Plan First requires user approval/i.test(details)) {
    return (
      `[Plan First] A human must approve the plan before any mutation (run /plan-first approve), ` +
      `or requireApproval must be disabled for autonomous runs. You CANNOT self-approve. ` +
      `Do NOT retry the same mutation — clearly tell the user that plan approval is required, then stop.`
    );
  }
  if (/permission|requires approval|not permitted|not allowed|denied/i.test(details)) {
    return (
      `[Permission] This action is blocked by the current permission policy/mode and was not granted. ` +
      `Do NOT blindly retry the exact same command — it will keep failing and loop. ` +
      `Either achieve the goal another way (e.g. inspect with read_file/grep/glob instead of running a shell command), ` +
      `or state plainly which command/action needs approval and how to grant it (approve the prompt, or change permission mode), then stop.`
    );
  }
  return undefined;
}

/**
 * 실패 힌트 정규식의 입력. Plan 169 §5.8: 게이트가 켜져 있으면 증거(`gateEvidence` — 원본 전체에서 뽑은 `Traceback` · `ModuleNotFoundError`
 * 류 줄)를 맨 앞에 붙인다. 중간이 잘린 stdout 에 있던 단서를 힌트가 놓치지 않게. 게이트가 꺼져 있으면 증거가 없어 지금과 같다.
 */
function toolFailureDetails(result: unknown, message?: string, gateEvidence?: readonly string[]): string {
  const parts: string[] = [];
  if (gateEvidence && gateEvidence.length > 0) parts.push(gateEvidence.join("\n"));
  if (message) parts.push(message);
  if (result && typeof result === "object") {
    const record = result as Record<string, unknown>;
    for (const key of ["stderr", "stdout", "error", "message"]) {
      const value = record[key];
      if (typeof value === "string" && value.trim()) parts.push(value.trim());
    }
  }
  if (parts.length === 0 && result !== undefined) {
    try {
      parts.push(JSON.stringify(result));
    } catch (_error) {
      parts.push(String(result));
    }
  }
  return parts.join("\n").slice(0, 4000);
}

/** Sleep that wakes early when the abort signal fires, so long retry backoffs stay cancellable. */
function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal?.aborted) { resolve(); return; }
    const timer = setTimeout(() => { signal?.removeEventListener("abort", onAbort); resolve(); }, ms);
    const onAbort = () => { clearTimeout(timer); resolve(); };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/**
 * 모델에게 어떤 언어로 답하라고 말할 것인가.
 *
 * 105회차에 실측으로 잡았다: `outputLanguage` 기본값이 `auto` 인데 그때 이 함수가
 * `undefined` 를 돌려줘 **지시가 아예 나가지 않았다**. 그래서 화면 언어를 `ko` 로 두고 쓰는
 * 사용자에게 모델이 영어로 답했다 — 기술·에이전트 문맥에서 모델이 스스로 고르는 언어는
 * 거의 항상 영어다.
 *
 * 두 설정의 `auto` 가 서로 다른 뜻이었던 것이 원인이다:
 *
 *   `language`(UI)      auto → 호스트 환경을 따른다 (설명에 그렇게 적혀 있고 실제로 그렇다)
 *   `outputLanguage`    auto → **아무것도 따르지 않는다**
 *
 * 같은 낱말이 한쪽에서는 "환경을 따른다", 다른 쪽에서는 "지시하지 않는다" 였다. 이제
 * `auto` 는 화면 언어를 따른다 — 화면이 한국어인데 답이 영어인 것은 사용자가 고른 적 없는
 * 상태다.
 *
 * **남는 경우**: 둘 다 `auto` 면 여전히 지시가 없다. 호스트 로캘(`vscode.env.language`)은
 * 코어가 부를 수 없고(CLI 도 이 코드를 쓴다) 그 값을 여기까지 옮기려면 런타임 옵션을
 * 새로 뚫어야 한다. 그쪽은 별도 작업으로 남긴다.
 *
 * (종합 QA 2026-10-17, P2-8 후속) 그 옵션이 `hostLanguage` 다 — 지금은 데스크톱만 넘긴다(화면 언어 `locale`). 둘 다 auto 일
 * 때만 쓴다. CLI · VS Code 는 넘기지 않아 위 "남는 경우" 가 그대로다.
 */
function buildOutputLanguageSystemMessage(
  setting: string | undefined,
  uiLanguage?: string,
  hostLanguage?: "ko" | "en",
): string | undefined {
  const explicit = setting && setting !== "auto" ? setting : undefined;
  const effective = explicit ?? (uiLanguage && uiLanguage !== "auto" ? uiLanguage : hostLanguage);
  const label = effective === "ko" ? "Korean (한국어)" : effective === "en" ? "English" : undefined;
  if (!label) return undefined;
  return `__connect_output_language__: respond in ${label} regardless of the user's input language unless the user explicitly requests another language.`;
}

/**
 * The behaviour contract for the turn, chosen by the surface the message came
 * from (GUI_Plan 48 §4.4).
 *
 * The `code` text is unchanged from before the Home surface existed, byte for
 * byte, because every caller that does not pass a surface still gets it — a
 * different prompt for the same request would be a silent behaviour change for
 * the CLI, the VSIX and the Code tab alike.
 *
 * `home` differs in one thing only: what the agent assumes the request is
 * about. Code says "you are a coding agent"; Home says "you are a workspace
 * assistant" and has to be told explicitly that a general question deserves a
 * general answer — otherwise a model reading "you have workspace tools" opens
 * files to answer a question that needed none.
 *
 * What the two share is the part that matters: observe before asserting, never
 * claim a registered tool is unavailable, and never report work that was not
 * done.
 */
export type RuntimeSurface = "code" | "home";

const TOOL_USE_SHARED_RULES = [
  "Never claim that you cannot access the user's local filesystem when a matching tool is available.",
  "Use bash for shell/runtime facts such as the current folder; on Windows prefer `Get-Location` or `pwd`.",
  "Use glob/grep/read_file for files and folders. Use registry_status for current profile, model, provider, and tool registry status. Use tool_search if you need to discover a tool.",
  "After tool results arrive, answer only from the observed results and clearly say when a requested fact could not be verified.",
  /*
   * 인터페이스를 바꿨으면 그것을 적은 문서를 찾는다 (13회차 R13-1).
   *
   * 실측: 에이전트가 `tools/summarize.py` 의 `argv[1]` 의미를 "메모 폴더"에서 "프로젝트
   * 루트"로 바꾸고, 자기 새 형식으로 실행해 확인한 뒤 "✅ 처리되었습니다"라고 보고했다.
   * 같은 폴더의 `tools/README.md` 가 옛 형식(`python tools/summarize.py notes`)을 문자
   * 그대로 적고 있었는데 손대지 않았고, 그 명령은 **출력 0줄 · 종료 코드 0** 이 됐다.
   *
   * 검증까지 갔다는 것이 요점이다 — 스크립트를 실제로 실행했다. 다만 **자기가 만든 새
   * 계약으로만** 실행해서, 회귀를 볼 기회가 있었는데 보지 않았다.
   *
   * 이것은 프롬프트 규칙이지 보증이 아니다. 결정적 검사를 하려면 "공개 인터페이스"가
   * 무엇인지 파일 종류마다 알아야 하고, 그것은 이 자리에서 답할 수 없다. 대신 모델이
   * 이미 갖고 있는 도구(grep)로 확인할 수 있는 **구체적 행동**을 지시한다.
   */
  "If you change how existing code is invoked - a script's arguments, a function's signature, a command's flags - grep the workspace for the old form before reporting done, and either update the docs and callers that show it or name the ones you left alone.",
];

function buildToolUseSystemPrompt(surface: RuntimeSurface = "code", options: { contextStoreTools?: boolean } = {}): string {
  const contextStoreLines = options.contextStoreTools ? [CONTEXT_STORE_TOOLS_SYSTEM_SENTENCE] : [];
  if (surface === "home") {
    return [
      TOOL_USE_SYSTEM_MARKER,
      "You are running inside CONNECT Code as a general workspace assistant with tools.",
      "The user is talking to you in a conversation window, not an editor. Answer conversationally and keep replies short unless detail was asked for.",
      "Decide whether the request needs the workspace at all. General questions, explanations and ideas are answered directly - do not call a tool merely to appear thorough.",
      "When the request concerns this machine's files, folders, project contents, settings or runtime state, do not guess: call the tools needed to observe it, then answer from what you observed.",
      "When asked to analyse a folder, start with the highest-information files (manifests, README, entry points) and widen only if that is not enough. Do not read every file by default.",
      "When asked to create or change a file, read an existing one first when there is one, follow its conventions, write it, and verify what you wrote.",
      "Treat reading and writing as different requests. Do not create or modify files for a request that only asked you to look at or explain something.",
      "If the target or the format is ambiguous enough that a wrong guess would waste the user's time, ask once with ask_user_question; otherwise proceed with a sensible default and say what you assumed.",
      "When you finish, say what you did, what you checked it against, which files you created or changed, and anything you could not verify.",
      "Never report an action as done unless a tool result shows it was done.",
      ...TOOL_USE_SHARED_RULES,
      ...contextStoreLines,
    ].join("\n");
  }
  return [
    TOOL_USE_SYSTEM_MARKER,
    "You are running inside CONNECT Code, a local coding agent with workspace tools.",
    "When the user asks about local files, folders, the current working directory, workspace contents, project implementation state, settings, active profile, current model, or available tools, call an appropriate tool instead of answering from memory.",
    ...TOOL_USE_SHARED_RULES,
    ...contextStoreLines,
  ].join("\n");
}

/*
 * 105회차: 이 추정이 틀리는 대가가 크다는 것을 실측하고 두 가지를 고쳤다.
 *
 * 이 함수가 `required` 를 돌려주면 아래 두 가지가 따라온다 — 첫 요청부터 `tool_choice` 가
 * 강제되고, 모델이 산문으로 답하면 **그 답이 최종 답에서 빠진다**(폐기 후 재질의).
 * 그런데 판정 근거는 모델이 한 일이 아니라 **사용자 프롬프트의 낱말**뿐이다.
 *
 * 실측(14개 프롬프트): 4개가 강제됐고 그중 둘이 오탐이었다.
 *   · "md 문법 알려 줘"      — 파일 이름 규칙의 맨 `md` 가 걸었다 → 규칙에서 뺐다
 *   · "도구 사용법 알려 줘"   — 도구를 **쓰라**가 아니라 **설명하라**였다 → 아래 게이트
 * 반대로 "src/price.js 읽어 줘" 는 놓친다. 누락은 답을 잃지 않지만 오탐은 잃으므로,
 * 이번에는 **넓히지 않고 좁히는 쪽만** 손댔다.
 */
function inferToolChoiceForPrompt(prompt: string): ProviderToolChoice | undefined {
  const compact = prompt.trim().toLowerCase();
  if (!compact) return undefined;

  /*
   * "도구 사용법 알려 줘" 는 도구를 **쓰라**가 아니라 **설명하라**다.
   *
   * 이 게이트를 함수 맨 앞에 두었더니 너무 많이 걷어냈다 — "이 프로젝트 구현 상태를 설명해 줘"
   * 까지 놓쳤고, 그건 원래 작업공간을 봐야 하는 요청이다(실측으로 잡았다). 그래서 아래
   * **도구 분기에만** 건다. 작업공간·파일 요청은 "설명" 이라는 낱말과 무관하게 그대로 둔다.
   */
  const asksHowToUseTools = /(사용법|쓰는\s*법|어떻게\s*(쓰|사용)|문법|how\s+to\s+use|what\s+(is|are)|explain)/.test(compact);

  const workspaceOrFileRequest =
    /(현재|작업)\s*(폴더|경로|디렉토리|디렉터리)|current\s+(folder|directory|working directory|cwd)|\bpwd\b|get-location/.test(compact) ||
    /(plan|플랜)\s*(폴더|folder|directory|디렉토리|디렉터리)|\bplan\/|\bplan\\/.test(compact) ||
    /(파일|폴더|디렉토리|디렉터리|workspace|작업공간|repo|repository|프로젝트).*(확인|읽|읽어|목록|검색|검토|비교|구현|상태|check|read|list|inspect|search|compare|implementation|status)/.test(compact) ||
    /(확인|읽|읽어|목록|검색|검토|비교|구현|상태|check|read|list|inspect|search|compare|implementation|status).*(파일|폴더|디렉토리|디렉터리|workspace|작업공간|repo|repository|프로젝트)/.test(compact) ||
    /\b(package\.json|settings\.json|agents\.md|readme\.md)\b/.test(compact);

  const runtimeStatusRequest =
    /(현재|active|configured|available).*(모델|model|profile|프로필|provider|서버|server|tool|tools|도구|설정|settings)/.test(compact) ||
    /(모델명|model\s*name|active\s*profile|registry\s*status|tool\s*call|toolcall|툴\s*콜|도구\s*호출)/.test(compact);

  const explicitToolRequest =
    /(툴|도구|tool|tools|bash|shell|명령|command).*(사용|호출|실행|써서|통해서|확인|use|call|run|execute)/.test(compact) ||
    /(사용|호출|실행|써서|통해서|use|call|run|execute).*(툴|도구|tool|tools|bash|shell|명령|command)/.test(compact);

  return workspaceOrFileRequest || runtimeStatusRequest || (explicitToolRequest && !asksHowToUseTools) ? "required" : undefined;
}

function buildGenericNoToolRecoveryHint(originalPrompt: string): string {
  return (
    `[Tool required]\n` +
    `The previous assistant response did not call a tool, but this request requires observing local runtime or workspace state.\n` +
    `Call one appropriate tool now, then answer from its result. Do not say you cannot access local files/tools unless the tool result proves that.\n\n` +
    `Original request: ${originalPrompt}`
  );
}

/**
 * 이 실패가 **호스트가 물어놓고 답을 못 받은 것**인가 (57회차 R57-F).
 *
 * 승인·질문 카드의 만료는 호스트가 던진다(데스크톱은 `agentRunShared.ts`). 엔진에 닿을
 * 때 남는 것은 사실상 메시지뿐이므로 — contextBridge 를 넘는 것도 아니고 호스트마다
 * 오류 타입이 다르다 — 코드 이름을 문자열로 알아본다. `code` 속성이 붙어 있으면 그것을
 * 먼저 보고, 없으면 메시지에서 찾는다.
 *
 * 돌려주는 것은 **이미 있는** 두 stopReason 이다. `describeRunStop` 이 그 둘에 대해
 * "기다리다 시간이 초과되어 실행이 멈췄습니다" 를 이미 말하고 있었다 — 새 문구를 만드는
 * 대신 닿지 못하던 자리로 보낸다.
 *
 * 만료가 아니면 `undefined` 를 돌려주므로, 부르는 쪽의 판단은 종전과 한 글자도 다르지 않다.
 */
function interactionExpiry(error: unknown): "awaiting_permission" | "awaiting_input" | undefined {
  const code = error && typeof error === "object" && typeof (error as { code?: unknown }).code === "string"
    ? (error as { code: string })
    : undefined;
  const text = code?.code ?? (error instanceof Error ? error.message : typeof error === "string" ? error : "");
  if (!text) return undefined;
  if (/\bPERMISSION_EXPIRED\b/.test(text)) return "awaiting_permission";
  /*
   * `QUESTION_UNATTENDED` 는 무인 실행(예약)에서 **기다리지 않고 곧바로** 끝낸 경우다
   * (58회차 R58-D). 결말의 갈래는 만료와 같다 — 물었고 답을 받지 못했다 — 이므로 같은
   * stopReason 으로 보내고, 호스트가 `cause` 로 두 문장을 가른다.
   */
  if (/\bQUESTION_(?:EXPIRED|UNATTENDED)\b/.test(text)) return "awaiting_input";
  return undefined;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

// R-01: Response-text loop helpers.
function commonPrefixLength(a: string, b: string): number {
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  return i;
}

// I-01: hint injected after an idle-abort recovery so the model understands why it was
// interrupted and emits tokens more actively on the retry.
function buildIdleAbortHint(idleSeconds: number, recovery: number, maxRecoveries: number): string {
  const finalWarning = recovery >= maxRecoveries
    ? "\nThis is your final recovery attempt — if the stream goes idle again the run will be stopped."
    : "";
  return (
    `[Idle timeout — the backend stream was silent for ${idleSeconds}s with no output.]\n\n` +
    `Your previous response was interrupted because no tokens were emitted for ${idleSeconds} seconds. ` +
    `To avoid another idle timeout:\n` +
    `1. Emit reasoning or progress text AS you work — do not process silently for long periods.\n` +
    `2. If calling a tool, call it immediately rather than analyzing the situation at length first.\n` +
    `3. If uncertain, produce a partial answer or ask a clarifying question.\n\n` +
    `Continue the task from where it left off.` +
    finalWarning
  );
}

function buildResponseLoopHint(repeatedPrefix: string, attempt: number, maxAttempts: number): string {
  const preview = repeatedPrefix.slice(0, 200);
  const finalWarning = attempt >= maxAttempts
    ? "\nThis is your final hint — if you repeat the same preamble again the run will be stopped automatically."
    : "";
  return (
    `[Response loop detected — your last ${MAX_RESPONSE_LOOP_STREAK} responses started with the same text.]\n` +
    `Repeated preamble (first 200 chars): "${preview}"\n\n` +
    `You are re-stating your plan without making progress. To break the loop:\n` +
    `1. Do NOT re-list files or directories you already know.\n` +
    `2. Pick ONE specific file and start reading or editing it RIGHT NOW.\n` +
    `3. If a tool returned unexpected results, try a different path or command.\n` +
    `4. Make a concrete change in this response — no more planning text.` +
    finalWarning
  );
}

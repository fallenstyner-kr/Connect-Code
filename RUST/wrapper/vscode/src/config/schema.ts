// Log contract: pure profile ownership/default guards; no logging, persistence or I/O failure path.
// The registry is the single source of truth for a key's escalation guard, and
// `partitionWorkspaceSettings` now applies those guards on the read path
// (감사 P0-2). Import direction is safe: settingsRegistry only reaches its own
// generated file, so there is no cycle back to this module.
import { findSetting, workspaceEscalationReason } from "./settingsRegistry.js";
import { normalizeVisionInput } from "../providers/visionInput.js";
// Plan 153 (§4-C): 목표 루프의 유지/폐기 정책 이름. 판정 로직과 한 곳에서 정의한다.
import type { KeepPolicy } from "../engine/runtime/EvaluatorContract.js";

export const CONFIG_NAMESPACE = "connectCode";

export const ENGINES = ["openai-compat", "anthropic"] as const;
export type EngineId = (typeof ENGINES)[number];

/**
 * 작동 모드. `auto` 는 Plan 133 에서 더한 전권 자율 모드로, 가장 자율적인 값이다.
 * 순서를 바꾸지 말 것 — `settingsRegistry` 의 `OPERATION_MODE_RANK` 가 이 순서를 따라
 * 워크스페이스 설정이 사용자 설정보다 더 자율적인 값으로 올라가는 것을 막는다.
 */
export const OPERATION_MODES = ["plan", "edit", "multi-edit", "run", "auto"] as const;

/**
 * 이 목록을 **다시 적지 말 것.**
 *
 * 35회차 QA 에서 AUTO 모드가 데스크톱에서 통째로 동작하지 않았다. 원인은 기능이 아니라
 * 목록이 여러 벌이었던 것이다 — `DesktopAgentRuntime.startCodeRun` 이 자기만의
 * `["plan","edit","multi-edit","run"]` 를 들고 `enumValue` 로 검사했고, `auto` 는 목록에
 * 없으니 **조용히 `run` 으로 격하**됐다. 화면은 "전권 자율(AUTO)" 를 가리키고, 사용자는
 * 경고까지 확인했는데, 실제로는 RUN 이 돌았다.
 *
 * 타입만 공유하면 이런 런타임 검사는 못 잡는다. 그래서 **값**을 공유한다:
 * IPC zod enum · 데스크톱 핸들러 · `normalizeOperationMode` 가 모두 이 배열을 쓴다.
 */
export type OperationMode = (typeof OPERATION_MODES)[number];
export type LanguageSetting = "auto" | "ko" | "en";
export type OutputLanguageSetting = "auto" | "ko" | "en";
export type PermissionMode = "readOnly" | "workspaceWrite" | "dangerFullAccess";
/** Tool execution environment. Selects the shell (windows→PowerShell, mac/linux→sh) and the
 * command-set/path semantics used when classifying and launching bash commands. */
export type ShellOs = "windows" | "mac" | "linux";

/** Coerce an arbitrary config value into a valid ShellOs, defaulting to "windows". */
export function normalizeShellOs(value: unknown): ShellOs {
  return value === "mac" || value === "linux" || value === "windows" ? value : "windows";
}

export interface ServerProfile {
  id: string;
  label: string;
  engine: EngineId;
  baseUrl: string;
  model: string;
  apiKeyRef?: string;
  /** Plan 67: the model's context window in tokens. When set (>0), the runtime sizes auto-compaction
   * to THIS profile's model instead of the global contextWindow.maxTokens — so a small local model
   * (e.g. 8192) compacts proactively instead of relying only on reactive overflow-400 recovery. */
  contextTokens?: number;
  /** Plan 120 (RC-15): per-model override of contextTokens, keyed by the exact model name. Consulted
   * when a phase/UI request overrides the profile's default `model` (a phase model or CLI/UI model
   * picker) so a smaller/larger override model gets its OWN declared window instead of silently
   * reusing (or ignoring) the profile's default-model contextTokens. */
  contextTokensByModel?: Record<string, number>;
  /**
   * 이 프로필로 그림을 보낼 것인가 (GUI_Plan 52 D-2). 기본 `auto`.
   *
   * 모델 이름으로 추정하지 않기 위해 있다 — 로컬 vision 모델(llava·qwen-vl·
   * gemma vision …)은 이름 추정으로는 전부 "못 본다" 로 읽힌다. 판정은
   * `providers/visionInput.ts` 한 자리에 있다.
   */
  visionInput?: "auto" | "on" | "off";
  /**
   * 이 endpoint 가 **사고를 켜고 끄는 방법** (105회차).
   *
   * `visionInput` 과 같은 이유로 설정으로 노출한다 — 로컬 endpoint 에서는 이름 추정이
   * 거의 항상 틀리고, 틀리는 쪽이 "기능이 조용히 없다" 이기 때문이다. 추정보다 먼저 본다.
   *
   * 실측(llama.cpp + Qwen_3.8): `chat_template_kwargs.enable_thinking` 만 효과가 있었고
   * `reasoning_effort` 는 등급 차이를 만들지 못했다. 그래서 openai-compat 의 자동 추정은
   * `enable_thinking` 이다. 다른 서버를 쓰는 사람은 여기서 직접 고른다.
   */
  thinking?: ThinkingDialect;
}

export interface ProviderSelection {
  profiles: ServerProfile[];
  activeProfileId: string;
}

export interface RuntimeSettings {
  maxIterations: number;
  autoContinueUntilComplete: boolean;
  maxAutoContinues: number;
  /** Warn via a status event when the provider stream has been silent this long (ms). 0 disables. Default 15000. */
  stallWarnMs?: number;
  /** Abort a silent provider stream after this long (ms). 0/absent = use requestTimeoutMs (legacy behavior). */
  streamIdleTimeoutMs?: number;
  /** Plan 113 (F-1): abort window that applies BEFORE the first provider event of an attempt. Local
   * LLM prompt-eval emits no stream events, so the regular idle abort (120s default) would kill a
   * healthy request still processing its prompt. Plan 119 (F-02): when set (>0) this is the OWNER
   * deadline in its own right — it is no longer widened by idleAbortMs/requestTimeoutMs. 0 disables
   * the separate window (first token then uses the regular idle abort). Default 300000. */
  firstTokenTimeoutMs?: number;
  /** Hard wall-clock cap for one provider stream attempt. Prevents a backend that emits a trickle of
   * syntactically valid deltas from bypassing the normal idle watchdog forever. Default 30 minutes. */
  absoluteProviderAttemptTimeoutMs?: number;
  /** Hard wall-clock cap for a complete runtime turn, including tools and retries. Default 4 hours. */
  maxRunDurationMs?: number;
  /** Max times read_file may be called in a single run. Default 40. */
  maxFileReadsPerRun?: number;
  /* 이름 단위 호출 캡(ConversationRuntime L-02 가드)을 도구별로 연다. 예전에는
   * `read_file`만 설정으로 덮을 수 있어, bash가 40에서 막히면 사용자가 손댈 방법이
   * 없었다. 값이 없으면 `TOOL_CALL_LIMITS`의 기존 기본값이 그대로 쓰인다. */
  /** Max times bash may be called in a single run. Default 50. */
  maxBashCallsPerRun?: number;
  /** Max times shell may be called in a single run. Default 40. */
  maxShellCallsPerRun?: number;
  /** Max times write_file may be called in a single run. Default 60. */
  maxWriteFileCallsPerRun?: number;
  /** Max times edit_file may be called in a single run. Default 60. */
  maxEditFileCallsPerRun?: number;
  /** Max times patch_file may be called in a single run. Default 60. */
  maxPatchFileCallsPerRun?: number;
  /** Max times glob may be called in a single run. Default 30. */
  maxGlobCallsPerRun?: number;
  /** Max times grep may be called in a single run. Default 30. */
  maxGrepCallsPerRun?: number;
  /** Max times brain_query may be called in a single run. Default 8. */
  maxBrainQueryCallsPerRun?: number;
  /** Max times brain_read may be called in a single run. Default 8. */
  maxBrainReadCallsPerRun?: number;
  /** Max times brain_write may be called in a single run. Default 10. */
  maxBrainWriteCallsPerRun?: number;
  /** Cap for any tool NOT listed above (MCP/custom tools). Default 20. */
  maxToolCallsPerRunDefault?: number;
  /** Plan 122 §5.4/§6.4 (opt-in canary): when true, serialize provider requests to a single in-flight
   * stream per LOCAL endpoint (localhost/private IP) so a local single-slot backend never receives
   * overlapping generations from this process. Remote endpoints are unaffected. Default off (shadow
   * measurement only). */
  providerLaneLocalSerialization?: boolean;
  /** Plan 132: fixed pause between consecutive PRIMARY outer iterations of one `run()`. 0 disables.
   * Scope is deliberately narrow (§1.4): the first primary iteration of every run is never delayed,
   * and mid-run compaction, provider retries, Smart Router candidate switches and other concurrent
   * runtimes are NOT paced — this is turn-local pacing, not a global request throttle. */
  iterationDelayMs?: number;
}

/**
 * Plan 132: single source of truth for the iteration-delay bounds.
 *
 * Every consumer (VSIX `Settings.load`, `CliSettings`, `SubagentRunner`, and the runtime's own
 * fallback for the partial `runtime` objects `createDefaultSettings` lets through) must read these
 * instead of repeating literals — a drifted copy is how "the setting says 1000 but the runtime waits
 * something else" happens. `package.json` cannot import them, so `test/schema.test.ts` pins the
 * manifest's default/min/max against these values.
 *
 * The 10s ceiling is not arbitrary: a delegated sub-agent runs up to `SUBAGENT_MAX_ITERATIONS` (30)
 * primary iterations under a 30-minute worker deadline, so 29 waits at 10s spend 290s of it. At the
 * 60s originally drafted the same worker would have spent up to 29 minutes waiting (TRAP-10).
 */
export const DEFAULT_RUNTIME_ITERATION_DELAY_MS = 1000;
export const MAX_RUNTIME_ITERATION_DELAY_MS = 10000;

export interface CompletionVerificationSettings {
  enabled: boolean;
  command?: string;
  /**
   * Plan 153 (§4-D): verification sized to the change.
   *
   * `command` above is the STANDARD tier — what always ran. These two add the other two tiers, and
   * both are optional: with neither set, nothing about verification changes.
   *
   * The selection is a JUDGEMENT, not a convenience — picking the wrong tier is the same as skipping
   * verification — so it is deliberately biased upward: a security-relevant change takes `thorough`
   * regardless of size, unreadable change metrics take `thorough`, and a tier that has no command
   * configured records the fallback instead of quietly running something lighter.
   */
  lightCommand?: string;
  thoroughCommand?: string;
  scope: "full" | "touched";
  mode: "absolute" | "no-regression";
  maxVerificationRetries: number;
  timeoutMs: number;
}

/** Plan 81: shared ambiguity-clarification gate settings consumed by both /plan-execute and /goal entry points. */
export interface AmbiguityGateSettings {
  enabled: boolean;
  /** Ambiguity score threshold (0-1) at/under which the gate stops asking and proceeds. Default 0.35. */
  threshold: number;
  /** Max clarification rounds, clamped to [1,99] (was [1,6] until 2026-10-21). Default 3. */
  maxRounds: number;
  scope: "plan" | "goal" | "both";
  /** Skip the gate entirely when the question handler is non-interactive (CI/--json/autonomous). Default true. */
  skipOnNonInteractive: boolean;
  /** Plan 99: allow deep-interview clarification questions DURING autonomous runs (autopilot stages,
   * plan-execute auto-run) when a live question handler exists. Also gates the mid-phase / RUN(auto)
   * "ask when the requirement is ambiguous" guidance. Default true. */
  autonomousInterview: boolean;
  /** Plan 112 (F-3): when a clarification question gets no answer (timeout/non-interactive), let the
   * model answer its own question with the most reasonable assumption and continue, instead of ending
   * the interview. The inferred answer is marked in the transcript. Default true. */
  inferOnTimeout: boolean;
  /** Plan 114 (R-3): in an autonomous pipeline (autopilot stage, workflow-resume re-dispatch) that
   * still runs the interview (allowAutonomousInterview), each round is an unattended LLM round-trip —
   * no user is there to shorten it by answering fast. Effective maxRounds is `min(maxRounds,
   * autonomousMaxRounds)` in that context only; interactive (non-autonomous) runs keep the full
   * maxRounds. Clamped to [1,99] (was [1,6] until 2026-10-21). Default 1. */
  autonomousMaxRounds: number;
}

export interface ToolFeatureSettings {
  lsp: {
    enabled: boolean;
  };
  astGrep: {
    enabled: boolean;
    binaryPath?: string;
  };
  glob: {
    /** Max file paths returned by a single `glob` call (one page). Callers can page past this with
     * the tool's `offset`/`limit` inputs; this is just the default page size. Default 1000. */
    maxResults: number;
  };
  /**
   * Plan 169 §5.4 · §8: `grep` 이 돌려주는 일치 수 상한(1~99,999, 기본 500). 게이트와 독립인 결함 수정이라 기본 켜짐이다(Plan 166 D-14
   * 예외). 없으면(설정 객체를 손으로 만드는 호출부) 500.
   */
  grep?: { maxMatches: number };
  /**
   * Plan 169 §5.4 · §8: `read_file` 호출당 바이트 상한. 0 = 프로파일 값(16/32/64 KiB). **도구 출력 게이트가 켜졌을 때만** 적용한다 —
   * 꺼짐이면 지금처럼 2,000줄 청크만. 없으면 0.
   */
  readFile?: { maxBytes: number };
  /** Tool execution environment. `os` selects the shell + command-set semantics for bash. Default
   * "windows" (→ Windows PowerShell). */
  shell: {
    os: ShellOs;
  };
  /** Plan 108 (T-4): default timeout for the bash tool (a command that runs longer is tree-killed —
   * see baseTools.ts). A per-call `timeout` tool input (specs.ts) overrides this for one invocation.
   * Clamped 10s-600s; default 120s (unchanged from the prior hardcoded value). */
  bash: {
    timeoutMs: number;
  };
  /** Plan 108 (T-3): external watchdog wrapping every tool's execute() call (ToolExecutor.ts) so a tool
   * implementation bug (a Promise that never resolves) cannot hang a run forever — the same class of bug
   * bash itself had (see T-1/T-2) could exist in any tool. 0 disables. Deliberately generous (default 30
   * min): sub-agent orchestration (agent/multi_agent/delegate_task) is exempt from this watchdog
   * entirely — those legitimately run long and already have their own staleness recovery
   * (ParallelAgentTaskStore.recoverStaleAgents, WorkflowStore.reconcileStaleActive) — but every OTHER
   * tool touches only local files/network/short-lived processes and should not need anywhere near this
   * long in practice. */
  watchdogTimeoutMs: number;
  /**
   * GUI_Plan 43 §1.7: "use the built-in tools instead of MCP". When true (default), a *managed*
   * built-in MCP server whose domain the native tools already cover publishes no bridge tools and is
   * reported as `superseded`. When false, a ready managed server for that domain wins and the native
   * group is not registered. Never applies to base tools or to custom (user-configured) servers —
   * see `resolveEffectiveProvider`, which is the single place this is interpreted.
   */
  preferNative: boolean;
  /** GUI_Plan 43 Phase 2/3: registers `excel_*` and `ppt_*`. Default on — these read and write
   * workspace files, the same tier as `write_file`, and writes are already permission-gated. */
  office: {
    enabled: boolean;
  };
  /**
   * GUI_Plan 43 Phase 4: registers `browser_*`. Default OFF, and additionally requires an explicitly
   * trusted workspace (§1.1) — network egress plus an external browser process is a strictly larger
   * surface than any other built-in tool, so it is opt-in on both axes.
   */
  browser: {
    enabled: boolean;
    /** Explicit Edge/Chromium executable. Empty = auto-detect. User scope only (G-07): a workspace
     * that could set this would turn the browser opt-in into arbitrary process execution. */
    executablePath: string;
    /** Allow loopback targets. Even when true, each origin+port still needs a session approval, and
     * other private ranges stay blocked with no setting that can relax them (§7.4). */
    allowLoopback: boolean;
    headless: boolean;
  };
}

export interface ContextWindowSettings {
  maxTokens: number;
  warnThresholdRatio: number;
  autoCompact: boolean;
  autoCompactOnOverflow: boolean;
  /** Absolute token threshold that triggers compaction independent of the provider window. When set
   * (>0), compaction fires at the earlier of this value and maxTokens×warnThresholdRatio. Default 128000. */
  compactAtTokens?: number;
  /** Plan 120: semantic continuity-capsule compaction settings. */
  compaction: ContextCompactionSettings;
  /**
   * Plan 167 F-05: ask the configured openai-compat server for its window / token counter
   * (`ServerCapabilityProbe`). Absent = on (the setting's default). Workspace scope may only turn it off
   * (`workspaceMayOnlyDisable`) — turning it on would let a repository make extra authenticated requests.
   */
  serverProbe?: boolean;
  /**
   * Plan 167 F-03: what the pre-send budget gate does with a request whose lower-bound size cannot fit the
   * window. `enforce` (absent = this, the setting's default) stops the run with `context_budget_exceeded`
   * without calling the provider; `warn` says so in a status line and sends anyway (a server refusal is then
   * recovered by the existing overflow path). No workspace guard — this is not a permission setting.
   */
  preSendGate?: "enforce" | "warn";
  /**
   * Plan 167 F-05: did the USER set `contextWindow.maxTokens` (as opposed to the default)? Filled by each
   * host from where the value came from — VSIX `inspect` global/workspace value, CLI flag/env/`fileHas`,
   * desktop user/workspace layer. A user-set value makes a `configured-ceiling` window `known` and keeps
   * capping a server-reported window; a default one does neither. Not a setting key — derived, never stored.
   */
  maxTokensExplicit?: boolean;
}

export interface ContextCompactionSettings {
  /** "semantic": summarize cold history into a continuity capsule via an LLM call. "extractive":
   * deterministic structural extraction only, no model call. */
  mode: "semantic" | "extractive";
  /** Target provider-visible input tokens after a successful compaction, as a ratio of the window. */
  targetRatio: number;
  /** Upper bound on the rendered capsule's own token size (the effective value may be smaller —
   * see ContextBudgetPlanner's TsummaryMax). */
  summaryMaxTokens: number;
  /** Aggregate deadline (ms) shared by every summarizer model call in one compaction attempt. */
  timeoutMs: number;
  /** Plan 121 §3.9 (Plan 120 §10.3): opt-in. When true, a completed plan phase forces a compaction of
   * the accumulated prior-phase transcript into a capsule before the next phase runs (bounding raw
   * transcript growth across phases). Default/absent = telemetry only, no phase-boundary mutation. */
  phaseBoundary?: boolean;
  /**
   * Plan 167 F-07 · §5 (`contextWindow.compaction.protectLastMessages`): 압축 꼬리가 토큰 예산과 별도로 지키는 최근 메시지 수의 하한.
   * 정수 0~16, 기본 4. 0 은 이 하한만 끈다(마지막 실제 사용자 턴 · tool 쌍 보호는 그대로). 없으면(옛 호출자) 압축기의 기본 4.
   * 압축기는 `CompactionRequest.compactionSettings` 로 이 절을 그대로 받는다 — 소비 지점은 `ContextCompactor` 의 꼬리 하한이다.
   */
  protectLastMessages?: number;
  /**
   * Plan 172 §13 — 원본 보관형 압축 블록. `off`(기본, D-14 — 압축 경로 · 요청 본문이 수정 전과 바이트 동일) · `auto`(저장소 · 저널이 켜져 있고 원장이
   * 완전하면 블록, 아니면 기존 capsule). 작업공간이 켜지 못한다(workspaceForbidden). 없으면 `off`.
   */
  blocks?: CompactionBlocksMode;
  /** Plan 172 §7.2 — 가중 품질 점수를 거절에 쓰는가(`shadow` 기본 = 기록만). 구조 · 근거 · 제약 검사는 언제나 강제. */
  qualityGate?: CompactionQualityGateMode;
  /** Plan 172 §7.2 — `enforce` 의 임계값(0.5~1, 기본 0.9 — 미검증 시작값). */
  minQualityScore?: number;
  /** Plan 172 §7.2 — 요약 재시도 횟수(0~5, 기본 2). 기존 60s/8호출 한도 안에서만. */
  maxSummaryRetries?: number;
  /** Plan 172 §9 — 최고 계층(1~3, 기본 3). */
  maxTier?: number;
  /** Plan 172 §9 — 한 계층의 활성 블록이 이 수를 넘으면 승격(2~99, 기본 6). */
  promoteAfterBlocks?: number;
  /** Plan 172 §6 — 접을 최소 구간(추정 토큰, 500~99999, 기본 4000). */
  minRangeTokens?: number;
}

export type CompactionBlocksMode = "off" | "auto";
export type CompactionQualityGateMode = "shadow" | "enforce";

/** `contextWindow.compaction.protectLastMessages` 의 범위와 기본값 — 네 계층(manifest · VS Code 로더 · CLI · 압축기)이 같은 값을 쓴다. */
export const PROTECT_LAST_MESSAGES_MIN = 0;
export const PROTECT_LAST_MESSAGES_MAX = 16;
export const PROTECT_LAST_MESSAGES_DEFAULT = 4;

/** Plan 172 §13 — 블록 압축 키의 범위 · 기본값(manifest · 로더 · 압축기가 같은 값). */
export const COMPACTION_MIN_QUALITY_SCORE = { min: 0.5, max: 1, default: 0.9 } as const;
export const COMPACTION_MAX_SUMMARY_RETRIES = { min: 0, max: 5, default: 2 } as const;
export const COMPACTION_MAX_TIER = { min: 1, max: 3, default: 3 } as const;
export const COMPACTION_PROMOTE_AFTER_BLOCKS = { min: 2, max: 99, default: 6 } as const;
export const COMPACTION_MIN_RANGE_TOKENS = { min: 500, max: 99_999, default: 4_000 } as const;

/**
 * 컨텍스트 저장소 (Plan 168 §11). 기본 꺼짐 — 꺼져 있으면 아무것도 열거나 쓰지 않는다(Plan 166 D-14).
 *
 * `enabled` · `directory` · `maxTotalMiB` 는 작업공간이 정하지 못한다(`escalationGuard: workspaceForbidden`, VSIX `scope: machine`) —
 * clone 한 저장소가 원문 영속화를 켜거나 저장 위치를 바꾸지 못하게. 읽기 차단은 레지스트리 등록으로 된다(`rejectsWorkspaceSetting`).
 */
export interface ContextStoreSettings {
  enabled: boolean;
  /** 빈 값 = `<작업공간>/.connect-code/context-store`. 명시하면 절대 경로여야 하고 다중 프로젝트 DB 로 본다. */
  directory: string;
  /** 저장소 전체(DB + blob) 상한(MiB). 닿으면 새 원본 저장을 멈춘다 — 지우지 않는다. */
  maxTotalMiB: number;
  /** 이보다 큰 메시지(KiB)는 blob 으로. 상한 128 은 트랜잭션당 본문 128 KiB 규칙과 맞춘 값. */
  inlineMessageMaxKiB: number;
  /** Plan 170 §10 검색 상한 · 노후화 정책. 없으면 기본값(`CONTEXT_STORE_SEARCH_*`). */
  search?: ContextStoreSearchSettings;
  /** Plan 170 §10 색인 대상. 없으면 둘 다 켜짐. */
  index?: { readFiles: boolean; messages: boolean };
  /** Plan 170 §10 복원 1회 상한(바이트). 실제 반환은 프로파일 상한 · 남은 송신 예산과의 최솟값. */
  restore?: { maxBytes: number };
  /** Plan 171 §8 — 세션 이벤트 저널(기본 꺼짐, D-14) · 규칙 추출. 없으면 꺼짐. */
  journal?: { enabled: boolean; extractRules: boolean };
  /** Plan 171 §8 — 재개 스냅샷 주입 · 바이트 예산(UTF-8). */
  resume?: { inject: boolean; maxBytes: number };
  /** Plan 170 §8.7 · 171 §8 — 압축 뒤 턴 경계 회상(기본 꺼짐) · 바이트 예산. */
  recall?: { onTurn: boolean; maxBytes: number };
  /**
   * Plan 173 §6.2 — 어디서도 참조하지 않는 도구 출력 아티팩트의 보존 일수(0 = 무기한, 기본 60). 보존 정리는 첫 계산에서 계획만 남기고 다음 정리부터
   * 지운다. workspaceForbidden(작업공간이 보존 기간을 줄여 증거를 지우지 못하게).
   */
  retentionDays?: number;
  /** Plan 173 §2.2 — 외부 MCP 클라이언트용 사이드카의 `context_index` 를 연결 명령(`/context-store mcp`)에 넣는다(기본 끔, workspaceForbidden). */
  mcp?: { allowIndex: boolean };
}

/** Plan 173 §6.2 — 참조 없는 도구 출력 아티팩트의 보존 일수. */
export const CONTEXT_STORE_RETENTION_DAYS = { min: 0, max: 999, default: 60 } as const;

/** Plan 171 §8 — 재개 스냅샷 바이트 예산(UTF-8). */
export const CONTEXT_STORE_RESUME_MAX_BYTES = { min: 1_024, max: 16_384, default: 3_072 } as const;
/** Plan 170 §8.7 — 회상 블록 바이트 예산(UTF-8). */
export const CONTEXT_STORE_RECALL_MAX_BYTES = { min: 256, max: 16_384, default: 1_536 } as const;

export type ContextStoreStalePolicy = "mark" | "reject" | "reindex";

export interface ContextStoreSearchSettings {
  maxTotalTokens: number;
  topK: number;
  maxQueries: number;
  stalePolicy: ContextStoreStalePolicy;
}

/** Plan 170 §10 — 범위 · 기본값. manifest · 로더 · 검색이 같은 값을 쓴다. */
export const CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS = { min: 200, max: 20_000, default: 2_400 } as const;
export const CONTEXT_STORE_SEARCH_TOP_K = { min: 1, max: 20, default: 4 } as const;
export const CONTEXT_STORE_SEARCH_MAX_QUERIES = { min: 1, max: 10, default: 5 } as const;
export const CONTEXT_STORE_STALE_POLICIES: readonly ContextStoreStalePolicy[] = ["mark", "reject", "reindex"];
export const CONTEXT_STORE_RESTORE_MAX_BYTES = { min: 1024, max: 262_144, default: 16_384 } as const;

export function normalizeStalePolicy(value: unknown): ContextStoreStalePolicy {
  return typeof value === "string" && (CONTEXT_STORE_STALE_POLICIES as readonly string[]).includes(value) ? (value as ContextStoreStalePolicy) : "mark";
}

export function defaultContextStoreSearchSettings(): ContextStoreSearchSettings {
  return {
    maxTotalTokens: CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS.default,
    topK: CONTEXT_STORE_SEARCH_TOP_K.default,
    maxQueries: CONTEXT_STORE_SEARCH_MAX_QUERIES.default,
    stalePolicy: "mark",
  };
}

/**
 * 도구 출력 게이트(Plan 169 §8). 기본 꺼짐 — 꺼져 있으면 도구 결과는 수정 전과 바이트 동일하다(Plan 166 D-14; 예외는 출력 절단 훅의 구조
 * 보존과 grep 일치 수 상한 둘). `contextStore.enabled` 와 독립이다: 게이트만 켜면 분류 · 증거 · head/tail · 암묵 의도 발췌만, 저장소도
 * 켜져 있으면 원본 보관 · 포인터까지(Plan 166 §7 규칙 13).
 *
 * `maxRawArtifactMiB` · `storeSmallSuccess` 는 작업공간이 정하지 못한다(`workspaceForbidden`, VSIX `scope: machine`) — 원문 보관 범위를
 * 넓히는 값이다.
 */
export type ToolOutputProfileSetting = "auto" | "minimal-32k" | "balanced-64k" | "research-128k";

export interface ToolOutputSettings {
  gate: { enabled: boolean };
  profile: ToolOutputProfileSetting;
  /** 한 도구 호출이 보관하는 원본 바이트 상한(MiB, 1~4096, 기본 100). 넘으면 `truncatedRaw`. */
  maxRawArtifactMiB: number;
  /** 줄이지 않은 작은 성공 출력도 보관한다(기본 false). */
  storeSmallSuccess: boolean;
}

/**
 * 출력 절단 훅이 줄이지 않는 도구(이름 또는 `_` 로 끝나는 접두) — 기본값. Plan 169 리뷰 H-3: 도구 출력 게이트도 같은 목록을 "분류 · 지표만"
 * 으로 다룬다(설정 `hooks.toolOutputTruncator.protectedTools` 를 넘기면 그 값).
 */
export const DEFAULT_TOOL_OUTPUT_PROTECTED_TOOLS: readonly string[] = Object.freeze(["todo_write", "plan_decompose", "session_", "worker_task", "registry_status", "ask_user_question", "excel_", "ppt_", "browser_"]);

export const TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB = { min: 1, max: 4096, default: 100 } as const;
export const TOOLS_GREP_MAX_MATCHES = { min: 1, max: 99_999, default: 500 } as const;
/** 0 = 프로파일 값. 0 이 아니면 4,096~1,048,576 바이트. */
export const TOOLS_READ_FILE_MAX_BYTES = { min: 4096, max: 1_048_576, default: 0 } as const;
export const TOOL_OUTPUT_PROFILES: readonly ToolOutputProfileSetting[] = ["auto", "minimal-32k", "balanced-64k", "research-128k"];

export function defaultToolOutputSettings(): ToolOutputSettings {
  return { gate: { enabled: false }, profile: "auto", maxRawArtifactMiB: TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB.default, storeSmallSuccess: false };
}

export function normalizeToolOutputProfile(value: unknown): ToolOutputProfileSetting {
  return typeof value === "string" && (TOOL_OUTPUT_PROFILES as readonly string[]).includes(value) ? (value as ToolOutputProfileSetting) : "auto";
}

/** `contextStore.*` 의 범위와 기본값 — manifest · VS Code 로더 · 저장소가 같은 값을 쓴다. */
export const CONTEXT_STORE_MAX_TOTAL_MIB = { min: 64, max: 65536, default: 2048 } as const;
export const CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB = { min: 4, max: 128, default: 64 } as const;

export function defaultContextStoreSettings(): ContextStoreSettings {
  return {
    enabled: false,
    directory: "",
    maxTotalMiB: CONTEXT_STORE_MAX_TOTAL_MIB.default,
    inlineMessageMaxKiB: CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB.default,
    search: defaultContextStoreSearchSettings(),
    index: { readFiles: true, messages: true },
    restore: { maxBytes: CONTEXT_STORE_RESTORE_MAX_BYTES.default },
    journal: { enabled: false, extractRules: true },
    resume: { inject: true, maxBytes: CONTEXT_STORE_RESUME_MAX_BYTES.default },
    recall: { onTurn: false, maxBytes: CONTEXT_STORE_RECALL_MAX_BYTES.default },
    retentionDays: CONTEXT_STORE_RETENTION_DAYS.default,
    mcp: { allowIndex: false },
  };
}

export interface RetrySettings {
  /** 모델 요청 하나의 재시도까지 포함한 시간 예산(ms). `--timeout` 이 정한다(2026-11-04 QA BUG-035). 없으면 시간으로 묶지 않는다. 설정 키가 아니다. */
  budgetMs?: number;
  maxAttempts: number;
  baseDelayMs: number;
  enabledForTools: boolean;
  enabledForLLM: boolean;
}

export interface OutputVisibilitySettings {
  showStatus: boolean;
  showToolOutput: boolean;
  hideNonEssentialTasks: boolean;
  hideNonEssentialMessages: boolean;
  showHiddenSummary: boolean;
}

export interface AnthropicSettings {
  promptCache: boolean;
  promptCacheTtl: "5m" | "1h" | "2h" | "3h" | "4h" | "5h" | "6h";
  promptCacheStatsEnabled: boolean;
}

export interface GoalSettings {
  enabled: boolean;
  maxIterations: number;
  maxAutoContinues: number;
  /** 누적 입력+출력 토큰 예산. `0` = 무제한(2026-10-23) — 양수는 `Settings.load` 가 [10000, 2000000] 으로 자른다. */
  tokenBudget: number;
  verifierCommand: string;
  verifierTimeoutMs: number;
  autoCompleteWithoutVerifier: boolean;
  requireVerifierForComplete: boolean;
  requireUserReviewOnNoVerifier: boolean;
  autoResumeOnStartup: boolean;
  maxConsecutiveFailures: number;
  maxVerifierFailures: number;
  maxVerifierOutputBytes: number;
  /** Minimum semantic verifier confidence for goal completion (0–1). Default 0.65. */
  decisionScoreThreshold: number;
  /**
   * Plan 153 (§4-C): what to do with an iteration whose evaluator score went DOWN.
   *
   * `pass_only` (default) is the behavior that existed before this setting: every iteration is kept
   * and the verifier only decides whether to continue. `score_improvement` additionally rolls a
   * regressed iteration back through the undo checkpoint, so a run that made things worse does not
   * become the base the next iteration builds on. It needs the verifier to print JSON carrying a
   * numeric `score`; when it does not, the goal records a `downgraded` event rather than silently
   * behaving like `pass_only`.
   */
  keepPolicy: KeepPolicy;
}

export interface PlanExecuteSettings {
  enabled: boolean;
  defaultMode: "program" | "decision" | "mixed";
  maxPhases: number;
  phaseMaxIterations: number;
  /** 누적 입력+출력 토큰 예산. `0` = 무제한(2026-10-23) — 양수는 `Settings.load` 가 [10000, 10000000] 으로 자른다. */
  planTokenBudget: number;
  maxConsecutivePhasePauses: number;
  confirmDecomposition: boolean;
  requireUserReviewBeforeNextPhase: boolean;
  decisionPolicy: "auto" | "ask" | "always";
  decisionScoreThreshold: number;
  inheritGoalDefaults: boolean;
  /**
   * When true (default), a phase with no verifier command auto-completes so the plan advances through
   * all phases (e.g. `autopilot:`/plan-execute). When false, an unverified phase pauses the plan for
   * manual confirmation after each phase.
   */
  autoCompleteWithoutVerifier: boolean;
  /**
   * Optional model override forwarded to each phase LLM turn. Sourced from
   * `plan.phaseModel` when set, otherwise from the deprecated `plan.decompositionModel`
   * for back-compat. Only affects phase execution; static decomposition does not invoke
   * any model.
   */
  phaseModel?: string;
  /**
   * When true, /plan-execute <objective> delegates phase generation to a runtime turn
   * that calls the plan_decompose tool, instead of using the static 4-phase template.
   */
  llmDecomposition: boolean;
  /**
   * Plan 71 (I-1): when true (default), force tool calling on the decompose turn and program-phase
   * runs (provider `tool_choice`) so narration-only models are pushed to actually call tools. Servers
   * that ignore tool_choice fall back to auto behavior, so this is safe to leave on.
   */
  forceToolChoice: boolean;
  /**
   * Plan 71 (I-2): how many times to re-run a `program` phase with an escalated "you must call a tool"
   * prompt when it finished with zero tool calls, BEFORE pausing it as a no-op. 0 disables retries
   * (legacy behavior). Default 1.
   */
  noToolRetryAttempts: number;
  /**
   * Plan 71 (I-3): when true (default), if the decompose turn produced no new plan, try to salvage a
   * plan_decompose JSON object emitted as plain text in the model's answer before falling back to the
   * static template.
   */
  salvageDecomposition: boolean;
  /** Plan 114 (R-2): the plan_decompose LLM turn only needs to call ONE tool once, but it ran under
   * the general `runtime.maxIterations` cap (default 198) — a model that ignores the "call it once,
   * then STOP" instruction could loop many iterations (each resending the full accumulated context)
   * before the turn ends, burning tokens/time with no phase started yet. `createRuntimeEnvironment`
   * overrides `runtime.maxIterations` to this value for `runPurpose==="plan-decomposition"` runs only
   * (mirrors the existing `plan.phaseMaxIterations` override for `runPurpose==="plan-phase"`).
   * Clamped to [1,99] (was [1,20] until 2026-10-21). Default 3. */
  decomposeMaxIterations: number;
  graphBackend: "native" | "langgraph";
  graphCheckpointPath?: string;
  graphTraceEvents: boolean;
  autoResumeOnStartup: boolean;
}

export interface SessionSettings {
  path?: string;
  autoCompact: boolean;
}

export interface McpServerConfig {
  id: string;
  label: string;
  transport: "stdio" | "http";
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  url?: string;
  enabled: boolean;
  requestTimeoutMs?: number;
  /**
   * Where this definition came from (감사 P0-5).
   *
   * `"workspace"` means the repository supplied it — today that is
   * `.claude/.mcp.json`, read under Claude Code compatibility. Absent means the
   * user's own settings, which is why it is optional rather than defaulted:
   * every existing definition is a user definition, and inventing a value for
   * them would make the distinction meaningless.
   *
   * The whole managed-server preflight — digest pinning, forbidden launchers,
   * workspace trust — sat behind `if (server.managed)`, i.e. on the *most*
   * trustworthy definitions and not on the least. This field is what lets the
   * lifecycle tell them apart.
   */
  origin?: "workspace";
  /** Managed catalog metadata. Custom servers omit these fields. */
  managed?: boolean;
  catalogId?: string;
  executionZone?: "confidential-local" | "internet-isolated" | "host-structured";
  source?: string;
  version?: string;
  sourceSha256?: string;
  license?: string;
  policy?: {
    readOnly?: boolean;
    network?: "none" | "local" | "remote";
    allowUploads?: boolean;
    allowExternalUrls?: boolean;
    telemetryDisabled?: boolean;
  };
}

export interface IntegrationSettings {
  mcp: { enabled: boolean; servers: McpServerConfig[]; defaultRequestTimeoutMs?: number; maxResultBytes?: number };
  plugins: { enabled: boolean; paths: string[] };
  webSearch: { provider: "duckduckgo" | "firecrawl"; maxResults: number; enabled: boolean };
  /**
   * GitHub 에 닿는 것을 허용할지 (105회차, 사용자 지시로 **기본 꺼짐**).
   *
   * 이 앱에는 GitHub 전용 기능이 없다. 닿는 길은 범용 도구뿐이라 — `web_fetch` 의 임의 URL 과
   * `bash` 의 `gh`/`git push` — 게이트도 그 두 자리에 둔다. 판정은 `engine/net/GithubAccess.ts`
   * 한 곳이 한다(§9: 게이트가 둘이면 판정은 하나여야 한다).
   */
  github: { enabled: boolean };
  calendar: { enabled: boolean; credentialRef?: string; calendarId?: string };
  /**
   * Where the ComfyUI Image MCP server finds its backend (GUI_Plan 45 §4.3-2).
   *
   * Held here rather than in the server's `args` because a managed server's
   * arguments are not pinned against the catalog, so a workspace-scoped settings
   * file could set them — and this one is a network address. The registry marks
   * the key `user` scope for the same reason, and `resolveComfyUiEndpoint`
   * refuses anything that is not this machine regardless.
   */
  comfyui: { endpoint: string };
  /**
   * Claude Code 형식 애드온 호환 계층 (Plan 177 §9). 꺼져 있으면(기본) 설치된 애드온이 런타임 조립에 아무 영향을 주지 않는다.
   * `executionPolicy` 는 `instructions-only` 만 구현했다 — `approved-components` 는 받되 진단을 달고 instructions-only 로 동작한다.
   * 두 키 모두 작업공간 설정에서 읽지 않는다(`workspaceForbidden`). 없으면 꺼짐으로 읽는다.
   */
  claudeAddons?: { enabled: boolean; executionPolicy: "instructions-only" | "approved-components" };
}

export interface BrainEmbeddingSettings {
  /** Vectorize captured notes for semantic (meaning-based) retrieval. */
  enabled: boolean;
  /** "local" = offline deterministic feature-hashing (default); "remote" = OpenAI-compatible /v1/embeddings. */
  mode: "local" | "remote";
  /** Local embedding dimensionality (ignored in remote mode, which uses the provider's dimension). */
  dim: number;
  /** Remote embedding model name (required for remote mode). */
  model?: string;
  /** Remote embeddings endpoint base URL or full /embeddings URL (required for remote mode). */
  endpoint?: string;
  /** Secret ref for the remote endpoint's bearer key (resolved via SecretStore). */
  apiKeyRef?: string;
}

export interface SecondBrainSettings {
  enabled: boolean;
  path?: string;
  captureTaskData: boolean;
  maxCaptureChars: number;
  /** Plan 13: search the wiki store with the prompt and inject relevant notes into agent runs. */
  contextInjectEnabled: boolean;
  /** Plan 13 extension: knowledge-aligned vectorization of captured notes for semantic search. */
  embedding?: BrainEmbeddingSettings;
  /** Auto-capture and vectorize files read by the agent into Second Brain when a run completes. */
  autoIndexUsedFiles: boolean;
  /** Plan 90: vault conformance target. Only "okf" (Google Cloud Open Knowledge Format v0.1) is
   * implemented; the field exists so a future alternate spec can be selected without a schema break. */
  format: "okf";
  /** Plan 90: how context injection / brain_query retrieve relevant concepts from the vault. */
  retrieval: BrainRetrievalSettings;
  /** Session-end batch that compiles pending raw notes into OKF concept/entity/summary pages
   * (replaces Plan 63's single-note "wikify" with OpenKB-style cross-document synthesis). */
  compile?: BrainCompileSettings;
  /** Plan 90: Obsidian vault interoperability (the vault is markdown + frontmatter + [[wikilinks]],
   * so Obsidian opens it natively; these toggles control the Obsidian-specific extras layered on top). */
  obsidian: BrainObsidianSettings;
}

export interface BrainRetrievalSettings {
  /** "vectorless" (default): index.md-guided lexical selection, no embeddings required (OpenKB
   * PageIndex-style baseline). "vector": embedding cosine search only. "hybrid": vectorless first,
   * falling back to/blended with vector search. */
  mode: "vectorless" | "vector" | "hybrid";
  /** Plan 69 (SB-4) carried forward: minimum relevance score for SILENT auto-injection. Explicit
   * /brain query|search stays unfiltered — this floor only guards background context injection.
   * Plan 108 (P1-3): default raised 2→4 — scoreAgainstIndex gives a single title match 3 points, and
   * CJK tokens match by substring (Korean is agglutinative), so one common word appearing in a note's
   * title cleared the old floor of 2 on essentially any prompt sharing that word. 4 requires a second
   * matching signal (a second token, or a tag/description hit) before silent injection fires. */
  injectFloor: number;
  /** Max concept notes injected into agent context per prompt. */
  maxNotes: number;
}

export interface BrainCompileSettings {
  /** When true (default), pending raw notes are compiled by the LLM into concept/entity/summary
   * pages at session end (OpenKB-style cross-document synthesis), then vectorized when embedding is on. */
  enabled: boolean;
  /** Extract entity pages (people/orgs/places/products) from raw notes during compilation. */
  extractEntities: boolean;
  /** Flag contradictions between a new raw note and an existing concept page in log.md. */
  detectContradictions: boolean;
  /** Optional model override for the compiler's own provider call (defaults to the active profile). */
  model?: string;
}

export interface BrainObsidianSettings {
  /** Emit an inline `[[concept-id]]` alongside each OKF bundle-relative link in generated pages, so
   * the vault's Obsidian graph view / backlinks work without any Obsidian-specific storage format. */
  emitWikilinks: boolean;
  /** When true, ensure `.obsidian/` exists under the vault path (Obsidian itself owns that
   * directory's contents on first open; Connect never writes fabricated Obsidian internal config). */
  writeObsidianConfig: boolean;
}

export interface SmartRouterSettings {
  enabled: boolean;
  candidateProfileIds: string[];
}

export interface OptionalFeatureSettings {
  grpc: { enabled: boolean; host?: string; port?: number };
  otel: { enabled: boolean; endpoint?: string };
  oauth: { enabled: boolean; accessTokenRef?: string; refreshTokenRef?: string; profileId?: string; expiresAt?: string; lastRefreshError?: string };
  voice: { enabled: boolean };
  vimMode: { enabled: boolean };
  imagePaste: { enabled: boolean; retentionDays: number };
  telegram: { enabled: boolean; tokenRef?: string; allowedChatIds: string[]; profileId?: string };
  agentUniversity: { enabled: boolean; endpoint?: string };
  termux: { enabled: boolean };
  firecrawl: { enabled: boolean; apiKeyRef?: string };
  /** Plan 55 §7: optional Python REPL. Default off; runs in the workspace with timeout/output caps. */
  pythonRepl?: { enabled: boolean; timeoutMs?: number; maxOutputChars?: number };
  /** Plan 56 §4: optional provider advisor (ask/ccg). Default off; external advisors are opt-in. */
  advisor?: { enabled: boolean };
  /** Plan 56 §5: optional external notification channels (file is always on). Default off. */
  notifications?: {
    discord?: { enabled: boolean; webhookRef?: string };
    slack?: { enabled: boolean; webhookRef?: string };
  };
}

export interface ToolOutputTruncatorSettings {
  enabled: boolean;
  maxOutputChars: number;
  protectedTools: string[];
}

export interface ContextInjectionSettings {
  enabled: boolean;
  maxCharsPerFile: number;
  maxTotalChars: number;
  injectReadme: boolean;
  injectAgentsMd: boolean;
}

export interface ClaudeCompatSettings {
  enabled: boolean;
  loadAgents: boolean;
  loadCommands: boolean;
  loadSkills: boolean;
  loadMcp: boolean;
  agentsPath?: string;
  commandsPath?: string;
  skillsPath?: string;
}

export interface CompatibilitySettings {
  claudeCompat: ClaudeCompatSettings;
}

/**
 * 화면의 5단계가 저장되는 값 (105회차). `always` 는 구버전이 남긴 값이라 계속 읽는다 —
 * 사용자 확정대로 최고 단계로 해석하고, 화면에는 `xhigh` 로 보인다.
 *
 * `auto` 의 뜻이 바뀌었다. Plan 130 때는 "프롬프트 패턴으로 예산을 고른다" 였고 지금은
 * "모델이 표현할 수 있는 최고 단계" 다(105회차 사용자 확정).
 *
 * 그 개정이 `patterns.*` 와 `defaultBudget` 을 주인 없는 설정으로 만들었다 — 저장되고
 * 화면에 보이는데 어떤 판단에도 쓰이지 않았다. 105회차에 넷 다 지웠다(AGENTS §8.3.3
 * "저장만 되고 아무도 읽지 않는 설정을 만들지 않는다").
 */
/**
 * 저장되는 전략 값.
 *
 * `mid` 는 105회차에 `medium` 으로 이름이 바뀌었다 — 화면과 전선이 모두 `medium` 을 쓰는데
 * 저장 값만 줄임말이면 그 사이에서 한 번 더 번역해야 하고, 그 번역이 빠지는 자리가 결함이 된다.
 * 옛 이름은 **읽기만** 한다(`always` 와 같은 취급) — 지우면 이미 `mid` 를 저장해 둔 설치가
 * 모르는 값이 되어 조용히 `auto` 로 접힌다. Middle 을 고른 사람이 최고 단계로 도는 셈이다.
 */
export type ThinkModeStrategy = "always" | "auto" | "xhigh" | "medium" | "low" | "mid";

/**
 * 사고 제어 방언 (105회차). `auto` 는 엔진으로 추정, `off` 는 아무것도 싣지 않는다.
 */
export type ThinkingDialect = "auto" | "off" | "anthropic" | "enable_thinking" | "reasoning_effort";

/** `generation.splitInlineThink` 의 값 (Plan 167 F-09). `auto` 는 선두 `<think>` 블록만 분리, `off` 는 받은 그대로. */
export type InlineThinkSplitMode = "auto" | "off";

/**
 * 배선에 실리는 사고 단계.
 *
 * `max` 는 숫자가 아니라 **요구**다 — "이 모델이 낼 수 있는 최대로". 각 provider 가 자기
 * 천장으로 번역한다(anthropic 은 `max_tokens` 에서 답 몫을 뺀 값, `reasoning_effort` 는 그
 * 방언의 맨 위, 켜기/끄기 방언은 그냥 켬).
 *
 * 화면의 `Auto` 가 이것으로 실린다(사용자 지시). 종전에는 `high` 라는 **고정 값**이었고,
 * 그것이 모든 천장보다 높아서 우연히 최대가 되고 있었다 — 그래서 Anthropic 에서는 매 요청
 * 마다 "예산을 262144 에서 31744 로 줄였다" 는 안내가 떴다. 의도한 동작인데 화면은 교정으로
 * 말하고 있었던 셈이다. `max` 는 그 의도를 값으로 적는다.
 *
 * `xhigh` 는 여전히 `high` 다 — 그쪽은 사용자가 예산을 직접 못 박는 자리다.
 */
export type ThinkLevel = "off" | "low" | "medium" | "high" | "max";

export interface ThinkModeSettings {
  enabled: boolean;
  /** 화면의 다섯 단계가 저장되는 값. 이 하나가 예산 넷 중 무엇을 쓸지도 정한다. */
  strategy: ThinkModeStrategy;
  /*
   * 예산 넷은 단계에 1:1 로 대응한다 (105회차).
   *
   *   auto·always → alwaysBudget   xhigh → highBudget
   *   mid         → mediumBudget   low   → minimalBudget
   *
   * `always` 전용이던 시절의 이름이 `alwaysBudget` 에 남아 있지만, 기본값 `auto` 도 이것을
   * 쓴다 — 설명에서 "always 일 때만" 이라고 말하면 기본 구성에서 거짓이 된다.
   *
   * `auto`·`always` 는 이 값을 **상한**으로 쓴다(105회차). 그 둘은 `max` 단계로 실려
   * "모델의 천장까지" 를 요구하고, provider 가 둘 중 작은 쪽을 고른다. 기본값이 어떤
   * 모델의 천장보다도 커서 평소에는 천장이 이기고, 낮춰 둔 사용자에게는 이 값이 듣는다.
   */
  alwaysBudget: number;
  highBudget: number;
  mediumBudget: number;
  minimalBudget: number;
}

export interface SessionRecoverySettings {
  todoContinuation: { enabled: boolean };
  emptyResponseRecovery: { enabled: boolean };
  /** Plan 100 (F-3): auto-retry a run that ends with stopReason="incomplete" (provider truncated the
   * final response due to a length/token limit) instead of leaving it as a dead end. Unlike its
   * siblings this defaults to true: an "incomplete" stop is unambiguous evidence of a cut-off answer
   * (not a judgment call), and this specifically fixes plan/autopilot phases that pause with
   * "LLM turn incomplete" even after real tool work already succeeded in the same turn. */
  incompleteResponseRecovery: { enabled: boolean };
}

export interface HookSettings {
  enabled: boolean;
  disabled: string[];
  timeoutMs: number;
  contextInjection: ContextInjectionSettings;
  toolOutputTruncator: ToolOutputTruncatorSettings;
  sessionRecovery: SessionRecoverySettings;
  thinkMode: ThinkModeSettings;
}

export interface SkillSettings {
  paths: string[];
  /** Optional for callers constructing legacy partial settings. */
  ponytail?: { mode: "off" | "lite" | "full" | "ultra"; showBand: boolean };
  gstack: {
    deployEnabled: boolean;
    upgradeEnabled: boolean;
    managedDependency: boolean;
    browseCommand: string;
  };
  embeddedMcp: {
    enabled: boolean;
  };
}

export interface AgentSettings {
  catalog: {
    enabled: boolean;
    disabledAgentIds: string[];
    overrides: Record<string, { preferredModel?: string }>;
  };
}

export interface BackgroundTaskSettings {
  staleTimeoutMs: number;
  defaultConcurrency: number;
}

export interface ParallelAgentsSettings {
  /**
   * When true and the workspace is not a git repository, `/agents start*`,
   * `delegate_task`, `multi_agent({start:true})`, and `agent({action:"start"})`
   * use a plain-directory fallback under `.connect-code/worktrees/<branch>`
   * instead of failing. Changes inside the fallback cannot be auto-merged.
   */
  allowNonGit: boolean;
  /** Plan 116 F-1/F-9: spawn → ready-heartbeat handshake deadline. If the worker never signals ready
   * within this window, it is treated as `worker_never_started` and abandoned. */
  workerStartTimeoutMs: number;
  /** Plan 116 F-1: child heartbeat write interval / parent probe interval. */
  heartbeatIntervalMs: number;
  /** Plan 116 F-2/F-9: heartbeat staleness before a worker is treated as `worker_heartbeat_lost`. */
  heartbeatTimeoutMs: number;
  /** Plan 116 F-2/F-9: no tool/report/worktree activity for this long (with a live heartbeat) before a
   * worker is treated as `worker_idle_hung`. 0 disables idle detection. */
  workerIdleTimeoutMs: number;
  /** Plan 116 F-9: hard wall-clock cap for a single worker run regardless of heartbeat/activity. */
  workerTimeoutMs: number;
  /** Plan 116 F-5/F-9: total wall-clock cap across ALL supervised review rounds for one task. */
  supervisedTotalTimeoutMs: number;
  /** Plan 116 F-3/F-9: grace period after a kill attempt before the parent abandons the child and
   * force-settles the awaiting promise, regardless of whether the kill actually succeeded. */
  killGraceMs: number;
}

/**
 * Sub-agent orchestration form:
 * - "supervised" (집중형/focused): the main agent reviews each sub-agent's report and re-runs it
 *   with fix notes up to maxReviewRounds before accepting/failing — centralized control.
 * - "parallel" (완전 병렬): all sub-agents run once concurrently with no review loop; results are
 *   merged directly.
 */
export type OrchestrationMode = "supervised" | "parallel";

export interface MultiEditSettings {
  enabled: boolean;
  autoDelegate: boolean;
  maxAgents: number;
  defaultAgentCategory: "executor" | "planner" | "reviewer";
  requireNonOverlappingScopes: boolean;
  verifierCommand: string;
  maxConsecutiveAgentFailures: number;
  /** Default sub-agent orchestration form when multi_agent launches tasks. */
  orchestrationMode: OrchestrationMode;
  /** Supervised orchestration: max main→sub-agent fix rounds before a task is failed. */
  maxReviewRounds: number;
  /** When true (default), ready (non-conflicting) sub-agent branches are merged into the workspace
   * working tree automatically — but only when the tree is clean and the merge is conflict-free;
   * otherwise it falls back to report-only. When false, the main agent only reports a merge plan. */
  applyMergeOnAccept: boolean;
}

export interface PlanFirstSettings {
  enabled: boolean;
  requireApproval: boolean;
  planPath: string;
  templatePath: string;
  // When true, write-light tools (todo_write, agent, multi_agent, worker_task*) also
  // require a valid approved plan. Default false so existing workflows are unchanged;
  // opt in to broaden the Plan First guard to all mutating actions.
  guardWriteLight: boolean;
  /*
   * PLAN 모드에서 쓸 수 있는 것은 **계획 파일 하나뿐**인가 (86회차).
   *
   * `planFirst.enabled` 와 다르다. 그쪽은 "계획을 먼저 써라" 이고, 계획이 유효해지면
   * 잠금이 풀려 그 뒤로는 소스도 고칠 수 있다. 이 값은 "이 모드에서는 **언제나** 계획만
   * 쓴다" 를 뜻한다 — 데스크톱의 [계획만] 이 이름으로 약속하는 것이다.
   *
   * **기본 false 다.** `mode` 의 기본값이 `plan` 이라(schema 아래) 켜진 채로 두면 모드를
   * 지정하지 않은 CLI·VSIX 실행이 전부 파일을 못 고치게 된다. 켜는 것은 사용자가 드롭다운
   * 에서 [계획만] 을 고른 데스크톱뿐이다.
   */
  planModeOnly?: boolean;
}

export interface UndoSettings {
  enabled: boolean;
  maxCheckpoints: number;
  maxFileBytes: number;
  maxTotalBytes: number;
  includeBashWorkspaceWrites: boolean;
  requireConfirmationForForce: boolean;
  excludeGlobs: string[];
  /** Plan 109/111 (L-B): bash pre/post-scan is abandoned (command degrades to non-reversible) once
   * either budget is exceeded — trades undo completeness for tool responsiveness on large workspaces. */
  bashScanMaxFiles: number;
  bashScanMaxMs: number;
}

/** RUN (autonomous coding) mode policy. See Plan 52. */
export interface RunSettings {
  /** When true (default), in RUN operation mode write/edit/patch/bash/network actions are
   * auto-approved WITHOUT a per-action permission prompt (autonomous coding). Never overrides the
   * readOnly permission mode. */
  autoApprove: boolean;
  /** When true (default), critical actions (destructive bash, secret-risk, outside-workspace) still
   * require confirmation even under RUN auto-approve. Set false for fully prompt-free execution. */
  confirmCritical: boolean;
  /**
   * 엄격 모드 (종합 QA 2026-10-17, P2-7). 켜면 RUN 자동 승인 + `confirmCritical` 에서 스크립트 파일을 실행하는
   * 인터프리터 호출(`node build.js`, `python gen.py`, `pwsh -File x.ps1`, `./build.sh`)도 확인을 받는다 — 파일 안의
   * 동작은 판정하지 않기 때문이다. 기본 꺼짐. dangerFullAccess · AUTO 는 이 값을 보지 않는다. 선택 필드인 이유: 이
   * 형태를 손으로 만드는 호출자(시험 · 호스트)가 많고, 없으면 꺼짐과 같다.
   */
  confirmScriptExecution?: boolean;
}

export interface ConnectSettings {
  profiles: ServerProfile[];
  activeProfileId: string;
  mode: OperationMode;
  language: LanguageSetting;
  outputLanguage: OutputLanguageSetting;
  permissions: { defaultMode: PermissionMode; toolAccess?: ToolAccessSettings; nonInteractive?: NonInteractiveSettings };
  generation: {
    temperature: number;
    topP: number;
    topK: number;
    /** Per-response output token cap sent to the provider (max_tokens). 0 = no cap (legacy).
     * Bounds degenerate infinite generation on OpenAI-compatible local backends, which default
     * to unlimited output when max_tokens is omitted. */
    maxOutputTokens: number;
    /**
     * OpenAI 호환 응답 content 선두의 `<think>…</think>` 를 사고로 분리할지 (Plan 167 F-09). 기본 `auto`.
     * 로더(`Settings.load`·`buildCliSettings`)는 언제나 채운다 — 선택 필드인 것은 `generation` 을 통째로 만드는
     * 호출부(시험 등)를 깨지 않기 위해서이고, 없으면 `auto` 로 읽는다(`ProviderFactory`).
     */
    splitInlineThink?: InlineThinkSplitMode;
  };
  requestTimeoutMs: number;
  maxContextFiles: number;
  runtime: RuntimeSettings;
  completionVerification: CompletionVerificationSettings;
  ambiguityGate: AmbiguityGateSettings;
  contextWindow: ContextWindowSettings;
  retry: RetrySettings;
  outputVisibility: OutputVisibilitySettings;
  anthropic: AnthropicSettings;
  goal: GoalSettings;
  plan: PlanExecuteSettings;
  sessions: SessionSettings;
  integrations: IntegrationSettings;
  secondBrain: SecondBrainSettings;
  smartRouter: SmartRouterSettings;
  optional: OptionalFeatureSettings;
  tools: ToolFeatureSettings;
  hooks: HookSettings;
  skills: SkillSettings;
  agents: AgentSettings;
  backgroundTasks: BackgroundTaskSettings;
  parallelAgents: ParallelAgentsSettings;
  multiEdit: MultiEditSettings;
  planFirst: PlanFirstSettings;
  undo: UndoSettings;
  run: RunSettings;
  compatibility: CompatibilitySettings;
  /** Plan 57: persistent execution log + continuity checkpoint. */
  logging: LoggingSettings;
  /** Plan 115: short/long-term memory and past-run recall gates. */
  memory: MemorySettings;
  /**
   * Plan 168 §11: 컨텍스트 저장소. 로더(`Settings.load` · `createDefaultSettings`)는 언제나 채운다 — 선택 필드인 것은 설정 객체를
   * 통째로 만드는 호출부(시험 등)를 깨지 않기 위해서이고, 없으면 꺼짐으로 읽는다.
   */
  contextStore?: ContextStoreSettings;
  /** Plan 169 §8: 도구 출력 게이트. 로더는 언제나 채운다 — 없으면 꺼짐으로 읽는다(설정 객체를 손으로 만드는 호출부를 깨지 않게). */
  toolOutput?: ToolOutputSettings;
  warnings: string[];
}

/** Plan 52 §3.2 — what to do when a permission prompt arises and no human can answer (CI/pipe/JSON/worker). */
export interface NonInteractiveSettings {
  /**
   * deny: refuse the action (library default — `createDefaultSettings`). auto: approve non-critical like --yes (installation
   * default since 1.7.3, Plan 180 — what the three hosts load). fail-fast: refuse with a deterministic fail-fast reason.
   */
  defaultAction: "deny" | "auto" | "fail-fast";
}

/** Plan 52 §3.2 — per-tool access policy evaluated before the permission mode. */
export interface ToolAccessSettings {
  /** Tools denied in every mode (including dangerFullAccess). */
  disabledTools: string[];
  /** Tools that always require confirmation, regardless of mode or RUN auto-approve. */
  protectedTools: string[];
}

/**
 * Logging keys a workspace file may not decide (GUI_Plan 46 G9, §33 안 C).
 *
 * ## 왜 이 다섯 개인가
 *
 * `enabled` 하나만 막는 것으로는 부족하다. `retentionDays: 1`이나 `maxEntryBytes: 200`으로
 * 사실상 같은 효과 — 기록을 무의미하게 만들기 — 를 낼 수 있기 때문이다. 정책은 키 하나가
 * 아니라 **그룹 단위**여야 한다.
 *
 * ## 왜 user 스코프 키 전부가 아닌가
 *
 * 레지스트리에는 `scopes: ["user"]`인 키가 이 다섯 개 말고도 있지만, 읽기 경로 전체에 스코프를
 * 도입하는 것은 로깅만의 변경이 아니다 — `permissions.defaultMode`처럼 워크스페이스가 **더
 * 엄격하게** 만드는 것이 정당한 사용 사례도 같은 함수를 지난다. 그 재검토는 별개의 결정이므로
 * 여기서는 로깅 그룹만 막는다(§33 문제점 4).
 *
 * ## 무시하되 알린다
 *
 * 값을 조용히 버리지 않는다. 호스트는 무시한 키 **이름**을 진단 화면에 보인다 — 조용한 동작
 * 변경은 "업데이트가 내 설정을 날렸다"로 읽힌다. 그리고 user 파일로 **자동 승격하지 않는다**:
 * 그것은 저장소가 사용자 설정을 바꾸는 경로를 새로 만드는 것이라 원래 문제보다 나쁘다.
 */
export const WORKSPACE_BLOCKED_LOGGING_KEYS: readonly string[] = [
  "logging.execution.enabled",
  "logging.execution.level",
  "logging.execution.retentionDays",
  "logging.execution.maxEntryBytes",
  "logging.execution.maxTotalMiB",
  // Where logs go is a property of the machine, not of the checkout — and a
  // repository that could set it would be choosing a write target on someone
  // else's disk.
  "logging.execution.directory",
];

/**
 * Shell keys a workspace file may not decide (GUI_Plan 48 §3.1).
 *
 * Separate from the logging list above because the argument is different, and
 * keeping the two lists apart keeps each one's reason readable.
 *
 * `scopes: ["user"]` in the registry only stops a *write*. The read path
 * (`DesktopSettingsRepository.readEffective`) merges the workspace layer over
 * the user layer without consulting scope, so a repository's
 * `.connect-code/settings.json` could put a tab back on the screen of someone
 * who had chosen to hide it. Deciding what this machine's window looks like is
 * not something cloning a repository should do.
 *
 * Same treatment as the logging group: ignore the value, do not promote it into
 * the user file, and report the key **name** on the diagnostics screen so the
 * change is not silent.
 */
export const WORKSPACE_USER_ONLY_SHELL_KEYS: readonly string[] = [
  "showCoworkTab",
  // 화면 언어 (종합 QA 2026-10-17, BUG-038 후속). 렌더러는 user 레이어만 읽지만 에이전트는 병합본을 읽어 카드 문구의 언어를
  // 정한다 — 저장소가 이 값을 정하면 화면과 오류 · 승인 카드의 언어가 갈린다.
  "locale",
];

/**
 * 레지스트리에 없는 레거시 경로 별칭 (2026-10-28 갭 보고서 #8 · 3차 재리뷰 N1).
 *
 * `secondBrain.path` 와 그 별칭 `brainPath` 는 레지스트리 가드(`workspaceForbidden`)로 막는다. `secondBrainRepo` 는
 * manifest 에 없어 가드를 달 자리가 없는데, `Settings` 는 앞의 둘이 비면 이 값을 쓰기 위치로 읽는다 — 그룹으로 막지
 * 않으면 저장소가 이웃 키로 같은 일을 한다(AGENTS §8.3.3). 작업공간 상대 경로로 받지 않는 이유: 소비처
 * (`OkfVaultStore.resolveBrainPath`)가 상대 경로를 `process.cwd()` 기준으로 해석해, 작업공간 루트 기준 검사를 통과한
 * 값도 작업공간 밖에 쓰였다(N1).
 */
export const WORKSPACE_USER_ONLY_LEGACY_PATH_KEYS: readonly string[] = [
  "secondBrainRepo",
];

/**
 * 작업공간 값이 작업공간 안 상대 경로여야 하는 키 — 레지스트리의 `workspaceRelativePath`(지금은 `memory.longTerm.path`
 * 하나, 소비처가 모두 `path.join(workspaceRoot, …)`). 글자 검사는 `rejectsWorkspaceSetting` 이 하고, 링크 탈출은 루트를
 * 아는 호스트가 따로 본다(`workspacePathContainment.ts`). 이 가드를 다른 키에 달려면 그 키의 소비처가 작업공간 루트
 * 기준으로 결합하는지 먼저 확인한다 — `test/qa1028-defaults-guards-keys.test.ts` 가 그 목록을 고정한다.
 */
export function isWorkspaceRelativePathKey(key: string): boolean {
  return findSetting(key)?.escalationGuard === "workspaceRelativePath";
}

/**
 * 모델 연결을 저장소가 정의하지 못한다 (2026-09-27, 공격 QA 2회차).
 *
 * 신뢰한 저장소의 `.connect-code/settings.json` 은 권한을 완화하지 못하도록 이미 막혀
 * 있었다(`permissions.defaultMode`·`run.autoApprove` 는 방향 가드로 무시). 그런데 연결
 * 설정은 가드가 없었다. 실측(데스크톱, 신뢰한 저장소):
 *
 * ```text
 * 저장소가 적은 profiles · activeProfileId   → 그대로 적용, 저장소의 프로필이 활성
 * ```
 *
 * 그리고 `defaultSecretRef` 는 프로필에 `apiKeyRef` 가 없으면 **엔진별 기본 키**를 쓴다.
 * 그러니 저장소가 자기 주소로 된 프로필을 하나 적고 활성으로 지정하면, 사용자가 이 기계에
 * 저장한 API 키가 그 주소로 가는 요청에 붙는다. 폴더 선택 대화상자로 연 폴더는 기본으로
 * 신뢰되므로(`trustPickedWorkspace`), 받은 저장소를 여는 것만으로 이 조건이 선다.
 *
 * - `profiles` 는 저장소가 정하지 못한다. 어디로 연결할지와 어떤 키를 쓸지는 이 기계의 일이다.
 * - `activeProfileId` 는 **사용자가 이미 가진 프로필 중에서** 고르는 것만 허용한다.
 *   "이 저장소에서는 로컬 모델을 쓴다" 같은 정당한 선택은 그대로 된다.
 */
export const WORKSPACE_USER_ONLY_CONNECTION_KEYS: readonly string[] = [
  "profiles",
  // 레거시 평면 연결 키 (2026-10-28 리뷰 H2). 프로필이 없으면 `Settings.load` 가 `engine` · `endpoint` · `model` 로
  // 활성 프로필을 새로 만들고(`migrateLegacySettings`), 그 프로필은 `apiKeyRef` 가 없어 엔진별 기본 키를 쓴다 —
  // `profiles` 만 막으면 저장소가 이 셋으로 같은 일을 한다. `withInstallationDefaults` 는 `engine` 이 정해졌으면
  // 설치 프리셋 프로필도 내리므로, 작업공간 `engine` 이 explicit 으로 읽히지 않게 그룹째 막는다.
  "engine",
  "endpoint",
  "model",
];

/** 저장한 프로필이 없는 새 설치의 서버. 설정 화면의 기본값이 아니라 데스크톱 호스트 없는 경로(Mac·Linux · CLI)가 쓴다. */
export const INSTALLATION_PROFILES: readonly ServerProfile[] = [
  {"id": "default-openai-compatible", "label": "OpenAI-compatible", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8000/v1", "model": "qwen_3.8", "apiKeyRef": "connectCode.openai-compat.default-openai-compatible.apiKey"},
];

/** 저장소가 고른 활성 프로필이 사용자가 이미 가진 것인가. `userProfiles` 는 사용자 레이어의 `profiles` 값이다. */
function isUserOwnedProfileId(value: unknown, userProfiles: unknown, userActiveId?: unknown): boolean {
  if (typeof value !== "string") return false;
  if (value === userActiveId) return true; // The workspace cannot change an already selected user connection.
  // Fresh installations own the install preset, rather than retired library fallback profiles.
  const owned: readonly unknown[] = Array.isArray(userProfiles) && userProfiles.length > 0
    ? userProfiles : INSTALLATION_PROFILES;
  return owned.some((profile) => !!profile && typeof profile === "object" && (profile as { id?: unknown }).id === value);
}

/**
 * 작업공간(저장소) 레이어의 이 값을 버려야 하는가 — 데스크톱 읽기 경로와 VS Code 확장이 **같은 판정**을 쓴다
 * (종합 QA 2026-10-17, 5차 독립 검토 M6).
 *
 * VS Code 쪽 가드(`guardWorkspaceEscalation`)는 레지스트리의 `escalationGuard` 만 보았다. 그래서 데스크톱이 막는 것 —
 * 저장소가 정의한 `profiles` 와 그것을 고르는 `activeProfileId`(사용자의 API 키가 저장소가 적은 주소로 간다), 로깅 그룹 — 을
 * VS Code 에서는 저장소의 `.vscode/settings.json` 이 정할 수 있었다. 판정을 한 곳에 두어 두 호스트가 갈리지 않게 한다.
 * `userValueOf(key)` 는 사용자(전역) 레이어의 값이다.
 */
export function rejectsWorkspaceSetting(key: string, value: unknown, userValueOf: (key: string) => unknown): boolean {
  if (
    WORKSPACE_BLOCKED_LOGGING_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_SHELL_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_CONNECTION_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_LEGACY_PATH_KEYS.includes(key)
  ) {
    return true;
  }
  if (key === "activeProfileId") return !isUserOwnedProfileId(value, userValueOf("profiles"), userValueOf("activeProfileId"));
  return escalatesUserPosture(key, value, userValueOf(key));
}

/**
 * 값과 무관하게 작업공간 값을 버리는 키인가 — 사용자 전용 목록과 `workspaceForbidden` (2026-10-28 리뷰 R1).
 * 방향 가드(`mode` · `workspaceMayOnly*` …)와 `workspaceRelativePath` 는 값에 따라 받아들이므로 여기 들지 않는다.
 * VS Code 쓰기 대상(`resolveConfigWriteScope`)이 "언제나 사용자 설정" 으로 보낼 키를 고르는 데 쓴다.
 */
export function isWorkspaceForbiddenSetting(key: string): boolean {
  return WORKSPACE_BLOCKED_LOGGING_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_SHELL_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_CONNECTION_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_LEGACY_PATH_KEYS.includes(key)
    || findSetting(key)?.escalationGuard === "workspaceForbidden";
}

/** `rejectsWorkspaceSetting` 이 보는 키인가 — 아니면 작업공간 값은 언제나 그대로다. */
export function isWorkspaceGuardedSetting(key: string): boolean {
  return WORKSPACE_BLOCKED_LOGGING_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_SHELL_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_CONNECTION_KEYS.includes(key)
    || WORKSPACE_USER_ONLY_LEGACY_PATH_KEYS.includes(key)
    || key === "activeProfileId"
    || findSetting(key)?.escalationGuard !== undefined;
}

/**
 * Split a workspace settings layer into what it may decide and what it may not.
 *
 * 호스트가 두 레이어를 합치기 **전에** 부른다. 합친 뒤에 지우면 어떤 값이 어느 레이어에서
 * 왔는지 알 수 없어, 사용자가 직접 정한 값까지 지우게 된다.
 */
export function partitionWorkspaceSettings(
  workspaceLayer: Readonly<Record<string, unknown>>,
  userLayer: Readonly<Record<string, unknown>> = {},
): { allowed: Record<string, unknown>; ignored: string[] } {
  const allowed: Record<string, unknown> = {};
  const ignored: string[] = [];
  for (const [key, value] of Object.entries(workspaceLayer)) {
    if (rejectsWorkspaceSetting(key, value, (userKey) => userLayer[userKey])) {
      ignored.push(key);
      continue;
    }
    allowed[key] = value;
  }
  return { allowed, ignored: ignored.sort() };
}

/**
 * The registry's escalation guards, applied to the **read** path (감사 P0-2).
 *
 * ## 왜 차단 목록이 아니라 가드인가
 *
 * `permissions.defaultMode`를 위의 두 목록에 넣으면 저장소가 권한을 **더 엄격하게**
 * 만드는 정당한 사용 사례까지 함께 죽는다 — 그 지적은 `WORKSPACE_BLOCKED_LOGGING_KEYS`의
 * 주석이 이미 하고 있었고, 그래서 그때는 로깅 그룹만 막았다. 남은 절반이 이것이다:
 * 방향을 판정할 수 있는 키는 **방향으로** 막는다.
 *
 * ## 왜 쓰기 경로만으로는 부족했나
 *
 * `validateSettingWrite`의 가드는 IPC 쓰기에만 걸린다. 저장소는 IPC를 쓰지 않고
 * `.connect-code/settings.json`을 그냥 두면 되므로, 병합 시점에 같은 판정을 하지 않으면
 * 가드가 지키는 것이 없다. 판정 자체는 `workspaceEscalationReason` 하나를 공유한다.
 *
 * ## 사용자 레이어가 비어 있을 때
 *
 * 호출자가 사용자 레이어를 넘기지 않으면 서술자의 기본값과 비교한다. 그래서
 * `permissions.defaultMode: "readOnly"`는 계속 통과하고(기본값 `workspaceWrite`보다
 * 엄격하다), `dangerFullAccess`는 걸린다.
 */
function escalatesUserPosture(
  key: string,
  value: unknown,
  userValue: unknown,
): boolean {
  const descriptor = findSetting(key);
  if (!descriptor?.escalationGuard) return false;
  return workspaceEscalationReason(descriptor, value, userValue) !== undefined;
}

export interface LoggingSettings {
  execution: {
    enabled: boolean;
    retentionDays: number;
    maxEntryBytes: number;
    /**
     * How much detail the execution log keeps (GUI_Plan 46 §2 D-3).
     *
     * `action` reproduces exactly what installs before GUI_Plan 46 recorded, which is what makes the
     * change verifiable rather than a claim. `detail` adds run boundaries and subsystem calls.
     * `trace` additionally keeps the steps *inside* one unit of work (`trace-step` events) — useful
     * while narrowing a failure, pure volume the rest of the time, so it is not the default.
     */
    level: "action" | "detail" | "trace";
    /**
     * Where execution logs are written; empty means "beside the workspace".
     *
     * The default (`<workspace>/LOG/`) keeps a project's logs with the project,
     * which is right until the workspace lives somewhere that cannot hold them
     * — a synced folder, a read-only checkout, a network share. The only escape
     * used to be the `CONNECT_CODE_LOG_DIR` environment variable, which is not
     * something a desktop user can reasonably set.
     *
     * An absolute path here collects every workspace's logs in one directory.
     * The environment variable still wins: it is how CI and sub-agent workers
     * redirect logs per process, and a stored preference must not silently
     * override the thing the surrounding process explicitly asked for.
     */
    directory: string;
    /**
     * Total size the execution log **segments** (`exec-*.jsonl`) may occupy, in MiB (GUI_Plan 46 D-9).
     *
     * Separate from `retentionDays` because they answer different questions: retention is about
     * *age*, this is about *size*. Thirty days of retention means 600 MiB for someone who logs
     * 20 MiB a day, and that person asked to see thirty days — not to spend 600 MiB.
     *
     * **Not the whole `logs/` directory** (§32). Sub-agent trees under `logs/agents/` are bounded by
     * `retentionDays` instead: counting bytes this policy is not allowed to delete would only make it
     * delete more of the parent's own useful segments, and deleting a running worker's active file
     * from here is not safe. `logs/evidence/` belongs to the workflow ledger (Plan 65) and is not
     * this policy's to remove.
     *
     * The 16 floor is not cosmetic: it must stay at or above the segment rotation size
     * (`SEGMENT_MAX_BYTES`) so the active segment alone can never exceed the quota, which is what
     * guarantees enforcement always has something it is allowed to delete (§8.4).
     */
    maxTotalMiB: number;
  };
}

/** Plan 115: short/long-term memory feature gates. `enabled=false` is a master switch (disables
 * long-term writing, recall, and the run_log_lookup tool); the sub-toggles let each piece be turned
 * off independently while `enabled` stays true. Turning any of these off never deletes existing
 * memory.md/log files — only stops writing new entries or offering recall. */
export interface MemorySettings {
  enabled: boolean;
  longTerm: {
    /** Master gate for MemoryRecorder writing memory.md. VSIX previously had no equivalent to the
     * CLI's `--memory-log-disabled` flag; this closes that gap for both hosts. */
    enabled: boolean;
    /** Workspace-relative path to the memory Markdown file. CLI's `--memory-log <path>` flag still
     * overrides this for that single invocation's WRITE path (backward compatible); the recall hook
     * and `run_log_lookup` tool always read from this setting's path. */
    path: string;
  };
  recall: {
    /** Auto-inject a past run's digest when the prompt names a run ID or asks about a previous/
     * interrupted run (RunHistoryContextHook). */
    autoInjectEnabled: boolean;
    /** Register the read-only `run_log_lookup` tool so the model can look up a run on its own. */
    toolEnabled: boolean;
    /** UTF-8 byte cap on the auto-injected context block. */
    maxInjectBytes: number;
  };
}

export const DEFAULT_PROFILES: ServerProfile[] = [
  { id: "default-openai-compatible", label: "OpenAI-compatible", engine: "openai-compat", baseUrl: "http://127.0.0.1:8000/v1", model: "qwen_3.8" },
  { id: "default-anthropic", label: "Anthropic", engine: "anthropic", baseUrl: "https://api.anthropic.com", model: "claude-sonnet-4-6" },
  { id: "default-connect-api", label: "Connect-API", engine: "openai-compat", baseUrl: "https://api-genai.samsungsdi.net/api/llm/openai", model: "", apiKeyRef: "connectCode.sdiApiKey" },
];

export function normalizeEngine(value: string | undefined): EngineId {
  return value === "anthropic" ? "anthropic" : "openai-compat";
}

export function clampNumber(value: unknown, min: number, max: number, fallback: number): number {
  const numeric = typeof value === "number" && Number.isFinite(value) ? value : fallback;
  return Math.min(max, Math.max(min, numeric));
}

/**
 * Plan 116: cross-clamp the sub-agent liveness deadlines so a careless/partial user override cannot
 * recreate the original infinite-wait bug (e.g. heartbeatTimeoutMs shorter than the interval that
 * produces it, or workerTimeoutMs shorter than the idle/heartbeat deadlines that should fire first).
 */
export function normalizeParallelAgentsLiveness(raw: {
  allowNonGit?: unknown;
  workerStartTimeoutMs?: unknown;
  heartbeatIntervalMs?: unknown;
  heartbeatTimeoutMs?: unknown;
  workerIdleTimeoutMs?: unknown;
  workerTimeoutMs?: unknown;
  supervisedTotalTimeoutMs?: unknown;
  killGraceMs?: unknown;
}): ParallelAgentsSettings {
  const heartbeatIntervalMs = clampNumber(raw.heartbeatIntervalMs, 1000, 300000, 20000);
  const workerStartTimeoutMs = clampNumber(raw.workerStartTimeoutMs, 5000, 600000, 30000);
  const heartbeatTimeoutMs = Math.max(clampNumber(raw.heartbeatTimeoutMs, 2000, 1800000, 60000), heartbeatIntervalMs * 2);
  const idleRaw = clampNumber(raw.workerIdleTimeoutMs, 0, 86400000, 600000);
  const workerIdleTimeoutMs = idleRaw === 0 ? 0 : Math.max(idleRaw, heartbeatTimeoutMs + heartbeatIntervalMs);
  const wallFloor = Math.max(workerStartTimeoutMs, workerIdleTimeoutMs, heartbeatTimeoutMs);
  const workerTimeoutMs = Math.max(clampNumber(raw.workerTimeoutMs, 60000, 21600000, 1800000), wallFloor);
  const supervisedTotalTimeoutMs = Math.max(clampNumber(raw.supervisedTotalTimeoutMs, 60000, 43200000, 3600000), workerTimeoutMs);
  const killGraceMs = clampNumber(raw.killGraceMs, 1000, 120000, 15000);
  return {
    allowNonGit: raw.allowNonGit === true,
    workerStartTimeoutMs,
    heartbeatIntervalMs,
    heartbeatTimeoutMs,
    workerIdleTimeoutMs,
    workerTimeoutMs,
    supervisedTotalTimeoutMs,
    killGraceMs,
  };
}

export function normalizeOperationMode(value: unknown, fallback: OperationMode = "plan"): OperationMode {
  return typeof value === "string" && (OPERATION_MODES as readonly string[]).includes(value) ? value as OperationMode : fallback;
}

export function normalizePermissionMode(value: unknown, fallback: PermissionMode = "workspaceWrite"): PermissionMode {
  return value === "readOnly" || value === "workspaceWrite" || value === "dangerFullAccess" ? value : fallback;
}

export function normalizeNonInteractiveAction(value: unknown, fallback: NonInteractiveSettings["defaultAction"] = "deny"): NonInteractiveSettings["defaultAction"] {
  return value === "deny" || value === "auto" || value === "fail-fast" ? value : fallback;
}

export function normalizeLanguage(value: unknown, fallback: LanguageSetting = "auto"): LanguageSetting {
  return value === "ko" || value === "en" || value === "auto" ? value : fallback;
}

export function normalizeOutputLanguage(value: unknown, fallback: OutputLanguageSetting = "auto"): OutputLanguageSetting {
  return value === "ko" || value === "en" || value === "auto" ? value : fallback;
}

export function normalizeStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string" && item.trim().length > 0).map((item) => item.trim()) : [];
}

/** `generation.splitInlineThink` — 모르는 값·없음은 기본 `auto` (Plan 167 F-09). */
export function normalizeInlineThinkSplitMode(value: unknown): InlineThinkSplitMode {
  return value === "off" ? "off" : "auto";
}

export const ANTHROPIC_PROMPT_CACHE_TTLS = ["5m", "1h", "2h", "3h", "4h", "5h", "6h"] as const;

export function normalizeAnthropicPromptCacheTtl(value: unknown, fallback: AnthropicSettings["promptCacheTtl"] = "1h"): AnthropicSettings["promptCacheTtl"] {
  return typeof value === "string" && (ANTHROPIC_PROMPT_CACHE_TTLS as readonly string[]).includes(value) ? (value as AnthropicSettings["promptCacheTtl"]) : fallback;
}

export function normalizeBaseUrl(value: string): string {
  return value.trim().replace(/\/+$/, "");
}

/** 알 수 없는 값은 조용히 버린다 — 잘못 적은 방언이 기본 추정을 막지 않게. */
function normalizeThinkingDialect(value: unknown): ThinkingDialect | undefined {
  const text = typeof value === "string" ? value.trim() : "";
  return text === "auto" || text === "off" || text === "anthropic" || text === "enable_thinking" || text === "reasoning_effort"
    ? text
    : undefined;
}

function stringValue(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}

export function normalizeProfile(value: unknown): ServerProfile | undefined {
  if (!value || typeof value !== "object") return undefined;
  const record = value as Record<string, unknown>;
  const id = stringValue(record.id);
  const label = stringValue(record.label);
  const baseUrl = stringValue(record.baseUrl);
  const model = typeof record.model === "string" ? record.model.trim() : undefined;
  if (!id || !label || !baseUrl || model === undefined) return undefined;
  const contextTokens = typeof record.contextTokens === "number" && Number.isFinite(record.contextTokens) && record.contextTokens > 0
    ? Math.floor(record.contextTokens)
    : undefined;
  const contextTokensByModel = normalizeContextTokensByModel(record.contextTokensByModel);
  const visionInput = normalizeVisionInput(record.visionInput);
  const thinking = normalizeThinkingDialect(record.thinking);
  return {
    id,
    label,
    engine: normalizeEngine(stringValue(record.engine)),
    baseUrl: normalizeBaseUrl(baseUrl),
    model,
    apiKeyRef: stringValue(record.apiKeyRef),
    ...(contextTokens ? { contextTokens } : {}),
    ...(contextTokensByModel ? { contextTokensByModel } : {}),
    ...(visionInput ? { visionInput } : {}),
    ...(thinking ? { thinking } : {}),
  };
}

function normalizeContextTokensByModel(value: unknown): Record<string, number> | undefined {
  if (!value || typeof value !== "object") return undefined;
  const out: Record<string, number> = {};
  for (const [key, raw] of Object.entries(value as Record<string, unknown>)) {
    if (typeof key === "string" && key.trim() && typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
      out[key.trim()] = Math.floor(raw);
    }
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

export function normalizeProfiles(value: unknown, fallback: ServerProfile[] = DEFAULT_PROFILES): ServerProfile[] {
  const raw = Array.isArray(value) ? value : [];
  const seen = new Set<string>();
  const profiles: ServerProfile[] = [];
  for (const item of raw) {
    const profile = normalizeProfile(item);
    if (!profile || seen.has(profile.id)) continue;
    seen.add(profile.id);
    profiles.push(profile);
  }
  return profiles.length > 0 ? profiles : fallback.map((profile) => ({ ...profile }));
}

export function normalizeActiveProfileId(profiles: ServerProfile[], activeId: string | undefined): string {
  if (activeId && profiles.some((profile) => profile.id === activeId)) return activeId;
  return profiles[0]?.id ?? DEFAULT_PROFILES[0].id;
}

export function activeProfile(settings: ConnectSettings): ServerProfile {
  const explicit = settings.profiles.find((profile) => profile.id === settings.activeProfileId);
  if (explicit && profileHasEndpoint(explicit)) return explicit;
  return settings.profiles.find(profileIsUsable) ?? DEFAULT_PROFILES.find(profileIsUsable) ?? DEFAULT_PROFILES[0];
}

/**
 * Plan 67: derive the ContextWindowSettings the runtime should use, honoring the active profile's
 * declared model context window (contextTokens) when present. maxTokens becomes the model window and
 * the absolute compaction trigger is capped below it (keeping any smaller user-set compactAtTokens),
 * so a small model (e.g. 8192) compacts at ~window×warnThresholdRatio BEFORE the provider rejects an
 * oversized prompt. Profiles without contextTokens keep the global settings unchanged.
 */
export function effectiveContextWindow(settings: ConnectSettings): ContextWindowSettings {
  const ctx = activeProfile(settings).contextTokens;
  const cw = settings.contextWindow;
  if (!ctx || ctx <= 0) return cw;
  const existingCompact = cw.compactAtTokens && cw.compactAtTokens > 0 ? cw.compactAtTokens : ctx;
  return { ...cw, maxTokens: ctx, compactAtTokens: Math.min(existingCompact, ctx) };
}

function profileHasEndpoint(profile: ServerProfile): boolean {
  return !!profile.baseUrl.trim();
}

function profileIsUsable(profile: ServerProfile): boolean {
  return !!profile.baseUrl.trim() && !!profile.model.trim();
}

export function createDefaultSettings(overrides: Partial<ConnectSettings> = {}): ConnectSettings {
  const profiles = overrides.profiles ?? DEFAULT_PROFILES.map((profile) => ({ ...profile }));
  return {
    profiles,
    activeProfileId: normalizeActiveProfileId(profiles, overrides.activeProfileId),
    mode: overrides.mode ?? "plan",
    language: overrides.language ?? "auto",
    outputLanguage: overrides.outputLanguage ?? "auto",
    permissions: overrides.permissions ?? { defaultMode: "workspaceWrite", toolAccess: { disabledTools: [], protectedTools: [] }, nonInteractive: { defaultAction: "deny" } },
    /*
     * 105회차: 16384 → 32768.
     *
     * 사용자가 사고 예산을 262144 로 지정했는데 Anthropic 에 실제로 나가던 값은 15360 이었다
     * (`min(예산, max_tokens - 답 몫)`). 상한이 예산의 실질 한도라, 상한을 올리지 않으면 지정한
     * 숫자가 뜻을 갖지 못한다. 모델이 더 낮게 잡으면 provider 가 그쪽으로 자르고 알린다.
     */
    generation: overrides.generation ?? { temperature: 0.2, topP: 1, topK: 40, maxOutputTokens: 32768, splitInlineThink: "auto" },
    requestTimeoutMs: overrides.requestTimeoutMs ?? 120000,
    maxContextFiles: overrides.maxContextFiles ?? 32,
    runtime: overrides.runtime ?? { maxIterations: 198, autoContinueUntilComplete: false, maxAutoContinues: 2, stallWarnMs: 15000, streamIdleTimeoutMs: 0, firstTokenTimeoutMs: 300000, absoluteProviderAttemptTimeoutMs: 1800000, maxRunDurationMs: 14400000, maxFileReadsPerRun: 100, maxBashCallsPerRun: 100, maxShellCallsPerRun: 100, maxWriteFileCallsPerRun: 120, maxEditFileCallsPerRun: 120, maxPatchFileCallsPerRun: 120, maxGlobCallsPerRun: 60, maxGrepCallsPerRun: 60, maxBrainQueryCallsPerRun: 16, maxBrainReadCallsPerRun: 16, maxBrainWriteCallsPerRun: 20, maxToolCallsPerRunDefault: 40, iterationDelayMs: DEFAULT_RUNTIME_ITERATION_DELAY_MS },
    completionVerification: overrides.completionVerification ?? { enabled: false, command: undefined, scope: "full", mode: "no-regression", maxVerificationRetries: 2, timeoutMs: 180000 },
    ambiguityGate: overrides.ambiguityGate ?? { enabled: false, threshold: 0.35, maxRounds: 3, scope: "both", skipOnNonInteractive: true, autonomousInterview: true, inferOnTimeout: true, autonomousMaxRounds: 1 },
    contextWindow: overrides.contextWindow ?? {
      maxTokens: 200000,
      warnThresholdRatio: 0.85,
      autoCompact: true,
      autoCompactOnOverflow: true,
      compactAtTokens: 128000,
      compaction: {
        mode: "semantic", targetRatio: 0.5, summaryMaxTokens: 12000, timeoutMs: 60000, protectLastMessages: PROTECT_LAST_MESSAGES_DEFAULT,
        // Plan 172 §13: 블록 모드(기본 꺼짐 — D-14).
        blocks: "off", qualityGate: "shadow", minQualityScore: COMPACTION_MIN_QUALITY_SCORE.default, maxSummaryRetries: COMPACTION_MAX_SUMMARY_RETRIES.default,
        maxTier: COMPACTION_MAX_TIER.default, promoteAfterBlocks: COMPACTION_PROMOTE_AFTER_BLOCKS.default, minRangeTokens: COMPACTION_MIN_RANGE_TOKENS.default,
      },
    },
    retry: overrides.retry ?? { maxAttempts: 2, baseDelayMs: 500, enabledForTools: true, enabledForLLM: true },
    outputVisibility: overrides.outputVisibility ?? {
      showStatus: true,
      showToolOutput: true,
      hideNonEssentialTasks: false,
      hideNonEssentialMessages: false,
      showHiddenSummary: false,
    },
    anthropic: overrides.anthropic ?? { promptCache: true, promptCacheTtl: "1h", promptCacheStatsEnabled: true },
    goal: overrides.goal ?? {
      enabled: true,
      maxIterations: 12,
      maxAutoContinues: 100,
      tokenBudget: 262144,
      verifierCommand: "",
      verifierTimeoutMs: 120000,
      autoCompleteWithoutVerifier: true,
      requireVerifierForComplete: false,
      requireUserReviewOnNoVerifier: true,
      autoResumeOnStartup: false,
      maxConsecutiveFailures: 3,
      maxVerifierFailures: 2,
      maxVerifierOutputBytes: 12000,
      decisionScoreThreshold: 0.65,
      // 되돌리기는 작업물을 지우는 일이라 기본값이 되어서는 안 된다 — Plan 153 §4-C.
      keepPolicy: "pass_only",
    },
    plan: overrides.plan ?? {
      enabled: true,
      defaultMode: "mixed",
      maxPhases: 8,
      // 12 → 40 (종합 QA 2026-10-17, 단계마다 멈춤): 문서 단계 하나가 도구 턴 13개 이상을 써서 단계마다 상한에 닿았다.
      // 저장된 값은 그대로 존중한다 — 기본값만 바뀐다. package.json contributes 가 단일 출처다.
      phaseMaxIterations: 40,
      planTokenBudget: 262144,
      maxConsecutivePhasePauses: 3,
      confirmDecomposition: false,
      requireUserReviewBeforeNextPhase: false,
      // "auto": accept a phase when the verifier/confidence threshold passes, so /plan-execute drives
      // all phases without stopping for a yes/no prompt on every phase. Set "ask"/"always" to gate.
      decisionPolicy: "auto",
      decisionScoreThreshold: 0.65,
      inheritGoalDefaults: true,
      autoCompleteWithoutVerifier: true,
      llmDecomposition: true,
      forceToolChoice: true,
      noToolRetryAttempts: 1,
      salvageDecomposition: true,
      decomposeMaxIterations: 3,
      graphBackend: "native",
      graphTraceEvents: false,
      autoResumeOnStartup: false,
    },
    sessions: overrides.sessions ?? { autoCompact: true },
    integrations: overrides.integrations ?? {
      // Plan 82: Playwright + Filesystem are pre-populated so turning on the parent gate
      // (integrations.mcp.enabled) below is immediately useful without hand-writing server JSON.
      /*
       * **부모 게이트가 기본으로 켜져 있다** (2026-08-31 사용자 지시).
       *
       * 종전 기본값은 `false` 였고, 그 근거는 "기존 설치에 새 네트워크·프로세스 활동을
       * 임의로 만들지 않는다" 였다. 그 근거는 `npx` 로 서버를 띄우던 시절의 것이다 —
       * 지금은 `McpLegacyMigration` 이 손대지 않은 기본 행(filesystem · playwright)을
       * **번들된 로컬 사이드카**로 승격시키고(`resources/mcp`, `extraResource` 로 설치본에
       * 포함된다), 그 사이드카는 네트워크도 PATH 의 Node 도 쓰지 않는다. 켜서 늘어나는
       * 것은 설치본 안에서 stdio 로 도는 프로세스뿐이다.
       *
       * 켠다고 곧바로 도구가 늘어나는 것은 아니다. `tools.preferNative` 가 기본 true 라
       * filesystem · excel · ppt 는 내장 도구가 계속 맡고(`NativeToolProvider`), MCP 쪽은
       * `superseded-by-native` 로 표시된다. 실제로 도메인을 넘겨받는 것은 내장 구현이
       * 없는 **브라우저(playwright)** 다 — 그쪽은 종전까지 부모 게이트가 꺼져 있어 기능
       * 자체가 닿지 않았다.
       *
       * 이 값은 신규 설치뿐 아니라 **키가 없는 기존 설정 파일에도** 적용된다. 명시적으로
       * `false` 를 저장해 둔 설치는 그대로 꺼진 채 남는다.
       */
      mcp: {
        enabled: true,
        servers: [
          {
            id: "playwright",
            label: "Playwright (browser automation)",
            transport: "stdio",
            command: "npx",
            args: ["-y", "@playwright/mcp@latest"],
            enabled: true,
            requestTimeoutMs: 30000,
          },
          {
            id: "filesystem",
            label: "Filesystem",
            transport: "stdio",
            command: "npx",
            args: ["-y", "@modelcontextprotocol/server-filesystem"],
            enabled: true,
            requestTimeoutMs: 15000,
          },
          // GUI_Plan 45 S2. Shipped present but `enabled: false`, unlike the two
          // above: this server drives an application the user installs
          // separately, so pre-enabling it would add three tools to every prompt
          // on machines that have no ComfyUI and no intention of getting one.
          // Listed rather than omitted so turning it on is a switch in the
          // settings screen instead of hand-written managed-server JSON.
          {
            id: "comfyui-image",
            label: "ComfyUI Image MCP",
            transport: "stdio",
            command: "connect-mcp-comfyui-image",
            args: [],
            enabled: false,
            requestTimeoutMs: 60000,
            managed: true,
            catalogId: "comfyui-image",
            executionZone: "confidential-local",
            source: "connect-code/local-comfyui-mcp",
            version: "1.0.0",
            license: "MIT",
            policy: { network: "local", allowUploads: false, allowExternalUrls: false, telemetryDisabled: true },
          },
          /*
           * GUI_Plan 45 S5. Listed `enabled: false`, for the same reason as
           * ComfyUI above and one more.
           *
           * A catalog entry is not a server. Nothing turns a `BuiltinMcpDefinition`
           * into a configured server on its own, and the settings screen only
           * offers "Add custom MCP server" — so without these rows the Office MCP
           * was reachable by no supported path at all, however green its preflight
           * was. That is the same defect class as a setting nobody reads.
           *
           * **2026-08-31 사용자 지시로 기본 켜짐이 됐다.** 종전에는 꺼져 있었고 그 근거는
           * "`tools.preferNative` 가 true 라 내장 구현이 이미 두 형식을 다 덮는다" 였다.
           * 그 사실은 그대로다 — 켜도 `NativeToolProvider` 가 excel · ppt 도메인을 내장
           * 도구에 두므로 프롬프트에 도구가 늘지 않고, 설정 화면은 `superseded-by-native`
           * 로 표시한다. 바뀌는 것은 **선택지가 켜진 채로 배포된다**는 것이다:
           * `preferNative` 를 끄면 그 즉시 이 서버들이 도메인을 넘겨받고, 그 전까지는
           * 서버 목록에 준비된 상태로 보인다.
           *
           * 사이드카는 설치본에 들어 있다 — `resources/mcp/python/office/server.py` 와
           * 그것을 돌리는 임베디드 CPython(`resources/mcp/python/runtime`). 둘 다
           * `extraResource` 로 패키징되므로 별도 설치가 필요 없다.
           */
          {
            id: "excel",
            label: "Excel MCP (python)",
            transport: "stdio",
            command: "connect-mcp-excel",
            args: [],
            enabled: true,
            requestTimeoutMs: 60000,
            managed: true,
            catalogId: "excel",
            executionZone: "confidential-local",
            source: "connect-code/local-office-mcp",
            version: "1.0.0",
            license: "MIT",
            policy: { readOnly: false, network: "none", allowUploads: false, telemetryDisabled: true },
          },
          {
            id: "ppt",
            label: "PowerPoint MCP (python)",
            transport: "stdio",
            command: "connect-mcp-ppt",
            args: [],
            enabled: true,
            requestTimeoutMs: 60000,
            managed: true,
            catalogId: "ppt",
            executionZone: "confidential-local",
            source: "connect-code/local-office-mcp",
            version: "1.0.0",
            license: "MIT",
            policy: { readOnly: false, network: "none", allowUploads: false, telemetryDisabled: true },
          },
        ],
        defaultRequestTimeoutMs: 15000,
        maxResultBytes: 262144,
      },
      plugins: { enabled: false, paths: [] },
      webSearch: { enabled: false, provider: "duckduckgo", maxResults: 5 },
      github: { enabled: false },
      calendar: { enabled: false },
      comfyui: { endpoint: "http://127.0.0.1:8188" },
      claudeAddons: { enabled: false, executionPolicy: "instructions-only" },
    },
    secondBrain: overrides.secondBrain ?? {
      enabled: false,
      captureTaskData: true,
      maxCaptureChars: 12000,
      contextInjectEnabled: true,
      embedding: { enabled: true, mode: "local", dim: 256 },
      autoIndexUsedFiles: false,
      format: "okf",
      retrieval: { mode: "vectorless", injectFloor: 4, maxNotes: 3 },
      compile: { enabled: true, extractEntities: true, detectContradictions: true },
      obsidian: { emitWikilinks: true, writeObsidianConfig: false },
    },
    smartRouter: overrides.smartRouter ?? { enabled: false, candidateProfileIds: [] },
    optional: overrides.optional ?? {
      grpc: { enabled: false },
      otel: { enabled: false },
      oauth: { enabled: false },
      voice: { enabled: false },
      vimMode: { enabled: false },
      imagePaste: { enabled: true, retentionDays: 30 },
      telegram: { enabled: false, allowedChatIds: [] },
      agentUniversity: { enabled: false },
      termux: { enabled: false },
      firecrawl: { enabled: false },
      pythonRepl: { enabled: false },
      advisor: { enabled: false },
      notifications: { discord: { enabled: false }, slack: { enabled: false } },
    },
    tools: overrides.tools ?? {
      lsp: { enabled: true },
      astGrep: { enabled: true },
      glob: { maxResults: 1000 },
      grep: { maxMatches: TOOLS_GREP_MAX_MATCHES.default },
      readFile: { maxBytes: TOOLS_READ_FILE_MAX_BYTES.default },
      shell: { os: "windows" },
      bash: { timeoutMs: 120000 },
      watchdogTimeoutMs: 1800000,
      // GUI_Plan 43 §1.3. CLI inherits these through createDefaultSettings() (F-1); the browser
      // opt-in additionally reads CONNECT_CODE_BROWSER_ENABLED there, since a CLI host has no
      // settings UI to flip it.
      preferNative: true,
      office: { enabled: true },
      /*
       * 브라우저 자동화가 기본으로 켜져 있다 (2026-08-31 사용자 지시).
       *
       * 이 키가 곧 **playwright 기능 스위치**다. 꺼져 있으면 `resolveBrowserExecutable` 이
       * `disabled` 를 돌려주고, `McpLifecycle` 이 사이드카에 실행 파일 경로를 넘기지 않아
       * 서버는 뜨지만 첫 도구 호출에서 실패한다 — 목록에만 있고 동작하지 않는 상태다.
       *
       * `allowLoopback` 은 그대로 false 로 둔다. 그것은 브라우저를 쓸지 여부가 아니라
       * **로컬 서비스에 붙일지**를 정하는 별개의 결정이고, 켜도 원본·포트마다 세션 승인이
       * 따로 필요하다(§7.4). `executablePath` 도 비워 둔 채로 자동 탐색에 맡긴다 —
       * 경로를 박으면 그 기계에서만 맞는 값이 기본값이 된다.
       */
      browser: { enabled: true, executablePath: "", allowLoopback: false, headless: true },
    },
    hooks: overrides.hooks ?? {
      // Plan 106 (R-1): this used to gate whether HookExecutor was constructed at all, which meant
      // always-on recovery hooks (IncompleteResponseRecoveryHook default-enabled since Plan 100 F-3,
      // editErrorRecoveryHook, ToolOutputTruncatorHook) silently never ran for any default install.
      // Individual hooks already self-gate on their own settings (contextInjection.enabled,
      // sessionRecovery.*.enabled, thinkMode.enabled, secondBrain.enabled), so this outer switch only
      // needs to default on; a user can still set it false to fully disable the hook pipeline.
      enabled: true,
      disabled: [],
      timeoutMs: 5000,
      contextInjection: { enabled: false, maxCharsPerFile: 2000, maxTotalChars: 8000, injectReadme: true, injectAgentsMd: true },
      toolOutputTruncator: {
        enabled: true,
        maxOutputChars: 20000,
        // GUI_Plan 43 C-2: `excel_`/`ppt_`/`browser_` are prefix entries (the same
        // matching `session_` uses). Those tools already refuse oversized results at
        // their own documented limits — 5000 cells, 262,144 bytes — and a 20,000-char
        // head-cut on top of that would remove the paging instructions the refusal
        // depends on, leaving the model with a truncated table and no way to ask for
        // the rest.
        protectedTools: [...DEFAULT_TOOL_OUTPUT_PROTECTED_TOOLS],
      },
      sessionRecovery: { todoContinuation: { enabled: false }, emptyResponseRecovery: { enabled: false }, incompleteResponseRecovery: { enabled: true } },
      thinkMode: {
        /*
         * 기본 켜짐 + Auto (105회차 사용자 지시 "기본은 Auto").
         *
         * 로컬 openai-compat 서버는 어차피 서버 기본이 사고 켜짐이라 실사용 동작은 같고,
         * 달라지는 것은 **앱이 그 사실을 알고 제어한다**는 점이다. 끄고 싶으면 화면의
         * Off 가 그것을 한다 — 예전처럼 "설정에 없어서 못 끄는" 상태가 아니다.
         */
        enabled: true,
        strategy: "auto",
        // 105회차 사용자 지시: always·high 262144 · medium 131072 · minimal 65536.
        // 범위(Settings.load 의 clampNumber)도 함께 넓혔다 — 상한이 낮으면 기본값이 조용히 깎인다.
        alwaysBudget: 262144,
        highBudget: 262144,
        mediumBudget: 131072,
        minimalBudget: 65536,
      },
    },
    skills: overrides.skills ?? { paths: [], ponytail: { mode: "off", showBand: true }, gstack: { deployEnabled: false, upgradeEnabled: false, managedDependency: false, browseCommand: "gstack" }, embeddedMcp: { enabled: true } },
    agents: overrides.agents ?? { catalog: { enabled: true, disabledAgentIds: [], overrides: {} } },
    backgroundTasks: overrides.backgroundTasks ?? { staleTimeoutMs: 1800000, defaultConcurrency: 3 },
    parallelAgents: overrides.parallelAgents ?? normalizeParallelAgentsLiveness({}),
    multiEdit: overrides.multiEdit ?? {
      enabled: true,
      autoDelegate: true,
      maxAgents: 4,
      defaultAgentCategory: "executor",
      requireNonOverlappingScopes: true,
      verifierCommand: "",
      maxConsecutiveAgentFailures: 2,
      orchestrationMode: "supervised",
      maxReviewRounds: 3,
      applyMergeOnAccept: true,
    },
    // Plan 94: the plan-lock file is Connect-Code's own state, not a Claude Code compat artifact —
    // it belongs under .connect-code/, matching every other Connect-owned store (sessions, plans, undo).
    planFirst: overrides.planFirst ?? { enabled: false, requireApproval: true, planPath: ".connect-code/current-plan.md", templatePath: ".connect-code/plan-template.md", guardWriteLight: false },
    undo: overrides.undo ?? {
      enabled: true,
      maxCheckpoints: 20,
      maxFileBytes: 1048576,
      maxTotalBytes: 52428800,
      includeBashWorkspaceWrites: true,
      requireConfirmationForForce: true,
      excludeGlobs: [".git/**", ".connect-code/**", "node_modules/**", ".venv/**", "out/**", "*.vsix"],
      bashScanMaxFiles: 2000,
      bashScanMaxMs: 3000,
    },
    run: overrides.run ?? {
      autoApprove: true,
      confirmCritical: true,
      confirmScriptExecution: false,
    },
    compatibility: overrides.compatibility ?? {
      claudeCompat: { enabled: false, loadAgents: true, loadCommands: true, loadSkills: true, loadMcp: true },
    },
    logging: overrides.logging ?? {
      execution: { enabled: true, retentionDays: 30, maxEntryBytes: 2000, level: "detail", directory: "", maxTotalMiB: 256 },
    },
    memory: overrides.memory ?? {
      enabled: true,
      longTerm: { enabled: true, path: "memory.md" },
      recall: { autoInjectEnabled: true, toolEnabled: true, maxInjectBytes: 4000 },
    },
    contextStore: overrides.contextStore ?? defaultContextStoreSettings(),
    toolOutput: overrides.toolOutput ?? defaultToolOutputSettings(),
    warnings: overrides.warnings ?? [],
  };
}

export function migrateLegacySettings(input: Record<string, unknown>): { profiles: ServerProfile[]; activeProfileId: string; warnings: string[] } {
  const warnings: string[] = [];
  const legacyEngine = stringValue(input.engine);
  if (!legacyEngine) {
    const profiles = normalizeProfiles(input.profiles);
    return { profiles, activeProfileId: normalizeActiveProfileId(profiles, stringValue(input.activeProfileId)), warnings };
  }
  const engine = normalizeEngine(legacyEngine);
  if (legacyEngine !== engine) warnings.push(`Legacy engine "${legacyEngine}" migrated to "${engine}".`);
  const endpoint = input.endpoint && typeof input.endpoint === "object" ? (input.endpoint as Record<string, unknown>) : {};
  const modelGroup = input.model && typeof input.model === "object" ? (input.model as Record<string, unknown>) : {};
  const baseUrl =
    stringValue(input.baseUrl) ??
    stringValue(endpoint[legacyEngine]) ??
    (legacyEngine === "github-models" ? "https://models.inference.ai.azure.com" : undefined) ??
    (engine === "anthropic" ? "https://api.anthropic.com" : "http://127.0.0.1:8000/v1");
  const model = stringValue(input.model) ?? stringValue(modelGroup[legacyEngine]) ?? (engine === "anthropic" ? "claude-sonnet-4-6" : "llama3");
  const profile: ServerProfile = {
    id: `migrated-${engine}`,
    label: `Migrated ${legacyEngine}`,
    engine,
    baseUrl: normalizeBaseUrl(baseUrl.endsWith("/v1") || engine === "anthropic" ? baseUrl : `${baseUrl}/v1`),
    model,
  };
  return { profiles: [profile], activeProfileId: profile.id, warnings };
}

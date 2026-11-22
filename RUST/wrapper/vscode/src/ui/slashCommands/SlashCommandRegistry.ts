/** 로그 계약: 세션별 block capability 전달 자체는 계측 없음. 명령의 기존 호스트 이벤트/로그 통로를 유지하며 본문·인증값의 별도 영속 경로를 만들지 않는다. */
import { activeProfile, createDefaultSettings, defaultContextStoreSettings, type ConnectSettings } from "../../config/schema.js";
import { safeDiagnosticWrite } from "../../engine/runtime/StreamWriteDeadline.js";
import { existsSync } from "node:fs";
import { mkdir, readFile, realpath, writeFile } from "node:fs/promises";
import * as path from "node:path";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import { McpManager } from "../../engine/mcp/McpManager.js";
import { PluginLoader } from "../../engine/plugins/PluginLoader.js";
import { TrustStore } from "../../engine/permissions/TrustStore.js";
import { detectNonInteractiveEnvironment } from "../../engine/permissions/NonInteractiveEnvironment.js";
import type { RuntimeEvent } from "../../engine/runtime/MessageTypes.js";
import { estimateTokens, clearEstimateCache } from "../../engine/runtime/ContextPreflight.js";
import { formatCompactionResult } from "../../engine/runtime/ContextCompactor.js";
import { resolveWindow } from "../../engine/runtime/ContextBudgetPlanner.js";
import { lookupKnownWindowBounds } from "../../engine/runtime/KnownWindowBounds.js";
import { ParallelAgentTaskStore } from "../../engine/runtime/ParallelAgentCoordinator.js";
import { SubagentRunner, cliWorkerLifecycle, worktreeBackedLifecycle } from "../../engine/runtime/SubagentRunner.js";
import { MergeCoordinator } from "../../engine/runtime/MergeCoordinator.js";
import { MultiEditStore, normalizeOrchestrationMode } from "../../engine/runtime/MultiEditStore.js";
import { buildMultiEditStartPrompt, buildMultiEditStatusPrompt, buildMultiEditNoOpRetryPrompt } from "../../engine/runtime/MultiEditPrompt.js";
import { RunUndoStore } from "../../engine/runtime/RunUndoStore.js";
import { workspaceStatePaths } from "../../engine/runtime/WorkspaceDataPaths.js";
import { storageCommand, storageHelpText } from "./storageCommand.js";
import { addonsCommand, addonsHelpText, runAddonSlashCommand } from "./addonsCommand.js";
import { displayDataPath } from "../../engine/runtime/WorkspaceDataMigration.js";
import { RunUndoManager, SHELL_IN_FLIGHT_WARNING, isInterruptedCheckpoint, type RestorePlan } from "../../engine/runtime/RunUndoManager.js";
import type { RunMutationTracker } from "../../engine/runtime/RunMutationTracker.js";
import { WorktreeManager, isGitRepository, workspaceLacksCommittedSource } from "../../engine/runtime/WorktreeManager.js";
import { normalizeSessionTitle, SessionArchiveFailedError, sessionTitle, type FileSessionStore, type SessionRecord } from "../../engine/runtime/Session.js";
import { GoalStore, type GoalPauseReason, type GoalRecord } from "../../engine/runtime/GoalStore.js";
import { decideGateTransition, planPhaseRecoveryActions, planRecoveryCommandText, planRecoveryOf, retryPhaseNeedsConfirmation, type PendingGateKind } from "../../engine/runtime/PendingGate.js";
import { GoalRuntime, type GoalRuntimeFactory } from "../../engine/runtime/GoalRuntime.js";
import { allowAutonomousInterview, effectiveMaxRounds, runAmbiguityGate, runConfirmDecompositionFallback, type AmbiguityGateRuntimeFactory } from "../../engine/runtime/AmbiguityGate.js";
// Plan 153 §4-B: retry-phase 재실행 확인 질문의 id.
import { createId } from "../../engine/runtime/AtomicFile.js";
// Plan 153 §4-C: 버린 회차를 되돌리는 이음매.
import type { IterationReverter } from "../../engine/runtime/EvaluatorContract.js";
import { contextStoreHandleFor, createRuntimeEnvironment } from "../../engine/runtime/createRuntimeEnvironment.js";
// Plan 168 §12 — `/context-store`. 조회는 아무것도 쓰지 않고, 쓰기(`backup` · `doctor --quarantine`)는 명시 명령으로만.
import {
  buildContextStoreStatus, ContextStoreError, ContextStoreHandle, formatContextStoreDoctor, formatContextStoreStatus, indexWorkspaceFolder, rebuildContextStoreFts, runContextStoreDoctor,
  searchContextStore, UNAVAILABLE_LEDGER, type ContextStoreHostInfo,
} from "../../engine/contextStore/index.js";
import { formatSessionStateLines, RESUME_SNAPSHOT_DEFAULT_BYTES } from "../../engine/contextStore/ResumeSnapshotText.js";
import { buildContextStoreStats, formatContextStoreStats } from "../../engine/contextStore/ContextMetrics.js";
import { executePurge, planPurge, type PurgePlan, type PurgeSelector } from "../../engine/contextStore/ContextStorePurge.js";
import { resolveMcpResourceRoot } from "../../engine/mcp/McpSidecarRuntime.js";
import { compactionJournalOptions, RunJournal } from "../../engine/contextStore/EventJournalRecorder.js";
import { blockCompactionPortFor, type BlockCompactionPort } from "../../engine/runtime/BlockCompactor.js";
import { randomUUID } from "node:crypto";
import { localizeRuntimeMessage } from "../../i18n/runtimeMessages.js";
import { ProviderFactory } from "../../providers/ProviderFactory.js";
import { AutoPermissionPrompter, type PermissionPrompter } from "../../engine/permissions/PermissionPrompter.js";
import { isQuestionExpiry, unansweredIfExpired, type UserQuestionHandler, type UserQuestionPrompt, type UserQuestionResult } from "../../engine/tools/UserQuestion.js";
import { describeRunStop } from "../../engine/runtime/RunStopDescription.js";
import { resolveLanguageSetting } from "../../i18n/index.js";
import { PlanGraph } from "../../engine/runtime/PlanGraph.js";
import { planGraphBackendLine, resolvePlanGraphBackend } from "../../engine/runtime/PlanGraphBackend.js";
import { PlanFirstGuard } from "../../engine/runtime/PlanFirstGuard.js";
import { PlanOrchestrator, DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES, MAX_PLAN_STEPS } from "../../engine/runtime/PlanOrchestrator.js";
import type { DriveRecoveryLedger } from "../../engine/runtime/DriveRecoveryLedger.js";
import { PlanStore, buildPlanRuntimeEvent, pushPlanEvent, salvagePhasesFromText, isDocumentationObjective, type PhaseRecord, type PlanRecord } from "../../engine/runtime/PlanStore.js";
import { leaseLostFromSignal, leaseLostPauseMessage } from "../../engine/runtime/RunAdmissionCoordinator.js";
import { WorkflowStore, isPrdWorkflow, type WorkflowRecord } from "../../engine/runtime/WorkflowStore.js";
import { GeneratedSkillStore, looksLikeSecret } from "../../engine/runtime/GeneratedSkillStore.js";
import { NotepadStore, NOTEPAD_TIERS, type NotepadTier } from "../../engine/runtime/NotepadStore.js";
import { ProjectMemoryStore } from "../../engine/runtime/ProjectMemoryStore.js";
import { NotificationStore, NOTIFICATION_EVENTS, dispatchNotification } from "../../engine/runtime/NotificationStore.js";
import { SharedMemoryStore } from "../../engine/runtime/SharedMemoryStore.js";
import { WikiStore } from "../../engine/runtime/WikiStore.js";
import { OMC_AGENT_CATALOG } from "../../engine/runtime/OmcAgentCatalog.js";
import { AGENT_CATALOG, AgentCatalog } from "../../engine/agents/AgentCatalog.js";
import { OmcSkillRegistry } from "../../engine/runtime/OmcSkillRegistry.js";
import { OMC_HOOK_CATALOG } from "../../engine/runtime/OmcHookCatalog.js";
import { classifyRateLimitWait } from "../../engine/runtime/RetryPolicy.js";
import { externalCliAdvisorCaller } from "../../engine/runtime/CcgAdvisor.js";
import { ExecutionLogStore, LOGS_DIR_NAME, type ExecutionLogEntry } from "../../engine/runtime/ExecutionLogStore.js";
import { RateLimitWaitStore } from "../../engine/runtime/RateLimitWaitStore.js";
import { runVerifier } from "../../engine/runtime/GoalRuntime.js";
import { shellFreeRefusalReason } from "../../engine/tools/impls/Bash/ShellFreeCommand.js";
import { optionalFeatureStatus } from "../../integrations/OptionalFeatureStatus.js";
import { workspaceFootprintLines } from "../../engine/runtime/workspaceFootprint.js";
import { agentUniversityConfigStatus } from "../../integrations/AgentUniversityBridge.js";
import { calendarStatus } from "../../integrations/CalendarStatus.js";
import { grpcStatus } from "../../grpc/GrpcHeadlessServer.js";
import { optionalUiFeatureStatusText } from "../OptionalUiFeatureStatus.js";
import { telegramStatus, telegramStatusText } from "../../integrations/TelegramBotStatus.js";
import { runTelegramTextMessage } from "../../integrations/TelegramBotBridge.js";
import { otelStatus, otelStatusText } from "../../telemetry/otel/OtelWrapper.js";
import { oauthStatus, oauthStatusText } from "../../auth/OAuthStatus.js";
import { safeFetchDnsPinningStatus, safeFetchRuntimeDescriptor } from "../../engine/net/SafeFetch.js";
import { resolveAgentsFile } from "../../engine/hooks/impls/ContextInjectionCollector.js";
import { SkillIndex } from "../../skills/SkillIndex.js";
import { registerPonytailCommands } from "./PonytailCommands.js";
import { withSessionPonytail } from "../../skills/PonytailAddon.js";
import { detectOmoFiles } from "../../features/OmoDetector.js";
import { OKF_VERSION, OkfVaultStore, resolveBrainPath } from "../../engine/runtime/OkfVaultStore.js";
import { OpenKbCompiler, readCompileDiagnostic } from "../../engine/runtime/OpenKbCompiler.js";
import { createBrainEmbedder } from "../../engine/runtime/BrainEmbedder.js";
import { renderMermaid, renderDot, renderGraphSummary } from "../../engine/runtime/BrainGraph.js";
import { buildMigrationPreview } from "../../features/OmoMigrationPreview.js";
import { ExecutionJournal } from "../../engine/runtime/ExecutionJournal.js";

export interface SlashCommandContext {
  settings: ConnectSettings;
  session: SessionRecord;
  sessions: FileSessionStore;
  goalStore: GoalStore;
  planStore: PlanStore;
  multiEditStore?: InstanceType<typeof MultiEditStore>;
  /** Plan 53 workflow state/evidence store. Defaults to a workspace-rooted store when omitted. */
  workflowStore?: WorkflowStore;
  undoStore?: InstanceType<typeof RunUndoStore>;
  undoManager?: InstanceType<typeof RunUndoManager>;
  /**
   * 계획 실행의 단계 런타임에 붙일 변경 추적기 (종합 QA 2026-10-17, A5). 단계 런타임은 `runPlanLoop` 안에서만 만들어지므로
   * 호스트가 그 도구 실행기에 닿을 길이 이것뿐이다. 데스크톱은 이것으로 `/plan-execute` 전체를 한 되돌리기 지점 · 한 변경 카드로
   * 묶는다. CLI(VS2022 포함) · VS Code 도 2026-11-04 QA BUG-002 부터 넘긴다. 목표(`runGoalLoop`) · UltraQA 런타임에도 붙는다.
   */
  mutationTracker?: RunMutationTracker;
  /**
   * 단계마다 따로 붙일 변경 추적기 (종합 QA 2026-10-17, P3-13). 있으면 단계 런타임을 만들 때마다 그 단계로 불러 받은 추적기를
   * 붙인다 — 데스크톱은 `RunUndoManager.startPhase` 로 실행 체크포인트 안에 단계 구간을 열어 결과 카드가 단계마다 되돌린다.
   * `undefined` 를 돌려주면 `mutationTracker` 로 물러난다. 없으면 종전과 같다(CLI · VS Code · VS2022 는 넘기지 않는다).
   */
  phaseMutationTracker?: (phase: { planId: string; phaseId: string; title?: string }) => RunMutationTracker | undefined;
  /**
   * 계획 실행의 단계 런타임이 RUN · AUTO 프롬프트에서 "되돌리는 길" 로 말할 이름 (종합 QA 2026-10-17, X2 후속).
   * `createRuntimeEnvironment` 의 같은 이름 옵션으로 그대로 간다. 없으면 `/undo` 이고 종전과 같다(CLI · VS Code · VS2022 는
   * 넘기지 않는다). 데스크톱은 `/undo` 를 실행하지 않고 결과 카드의 단추로 되돌리므로 그 이름을 넘긴다.
   */
  undoAffordance?: string;
  /**
   * 계획 실행의 단계 런타임에 넘길 호스트 화면 언어 (종합 QA 2026-10-17, P2-8 후속). `createRuntimeEnvironment` 의 같은 이름 옵션으로
   * 그대로 간다. 데스크톱만 넘긴다 — 없으면 종전과 같다(CLI · VS Code · VS2022).
   */
  hostLanguage?: "ko" | "en";
  /**
   * 글만 돌려주는 명령(`/storage` 등)이 쓸 호스트 화면 언어 (4차 QA Q4-21). `hostLanguage` 와 달리 단계 런타임으로 가지 않는다 — 그 동작을 바꾸지 않고
   * 표시만 맞춘다. CLI 는 `--host-language` 를 푼 값, VS Code 는 표시 언어를 넘긴다. 없으면 `hostLanguage` → 설정 · OS 언어.
   */
  displayLanguage?: "ko" | "en";
  /**
   * 계획 실행의 단계 런타임도 멈춘 실행의 부분 답을 "중단됨" 으로 남긴다 (종합 QA 2026-10-17, P2-6 후속). `createRuntimeEnvironment`
   * 의 같은 이름 옵션으로 그대로 간다. 데스크톱만 넘긴다 — 없으면 종전과 같다(CLI · VS Code · VS2022).
   */
  keepInterruptedReply?: boolean;
  trustStore?: TrustStore;
  secrets?: ApiKeyStore;
  version: string;
  /** Host permission prompter (CLI or VSIX) for nested runtime invocations like /goal resume. */
  prompter?: PermissionPrompter;
  /** Host user-question handler for nested runtime invocations. */
  questionHandler?: UserQuestionHandler;
  /** Host runtime event forwarder for nested runtime invocations like /goal resume. */
  emit?: (event: RuntimeEvent) => void;
  /** Host abort signal for nested runtime invocations. */
  abortSignal?: AbortSignal;
  /** Explicit path to cli.js for subagent workers. Required in VSIX environments. */
  cliPath?: string;
  /** Plan 88 (W-1): true when this context drives an unattended pipeline (autopilot stages, workflow
   * resume re-dispatch). Clarification gates must not ask interactive questions here — an unanswered
   * question card stalls the whole pipeline for the full 10-minute waiter timeout. */
  autonomous?: boolean;
  /** Plan 123 F-05: the parent drive's shadow recovery ledger (CLI/VSIX host). When present,
   * `runPlanLoop` hands it to `PlanOrchestrator` so genuine plan-phase retries land in the
   * `phaseRetries` counter instead of going unattributed (§6.4 shadow — counting only). */
  driveLedger?: DriveRecoveryLedger;
  /**
   * Plan 168 §5.1: 호스트가 판정한 "명시된 작업공간" 인가 — `createRuntimeEnvironment` 의 같은 이름 옵션으로 가고, `/compact` ·
   * `/context-store` 가 저장소를 열 때 쓴다. `false`(VSIX 작업공간 폴더 없음)면 저장소는 `no-workspace` 다. 없으면 CLI 규칙.
   */
  workspaceExplicit?: boolean;
  /** Plan 168 §15: 컨텍스트 저장소의 호스트 정보(상태 문구의 호스트 · 작업자 run 의 `--context-store-disabled`). */
  contextStoreHost?: ContextStoreHostInfo;
}

/**
 * 슬래시 결과에 붙는 **손잡이** (QA v58, 사용자 요청).
 *
 * 거부 문구가 "`/cancel` 을 쓰라" 고 정확히 알려줘도, 사용자는 그것을 손으로 다시 쳐야 했고
 * 실측에서 `/cancle` 로 한 글자 틀려 또 한 왕복을 잃었다. 안내가 있는 자리에는 **그 안내를
 * 실행하는 버튼**이 있어야 한다 — plan 카드가 이미 그렇게 한다
 * (`appendPlanRecoveryActions`: 승인 / 다시 시도 / 이어서 실행).
 *
 * 라벨은 **웹뷰 i18n 키**로 보낸다. 번역 사전은 웹뷰에 있고(`webviewI18nBundle`), 호스트가
 * 미리 번역해 보내면 언어를 바꿨을 때 이미 그려진 버튼이 갱신되지 않는다.
 */
export interface SlashCommandAction {
  /** 웹뷰 i18n 키 — 버튼 글자. */
  labelKey: string;
  /** 웹뷰 i18n 키 — 누른 뒤 글자(중복 전송 방지 표시). */
  busyKey: string;
  /** 누르면 보낼 슬래시 명령. */
  command: string;
}

export type SlashCommandResult =
  | { kind: "text"; text: string; actions?: SlashCommandAction[]; ponytailMode?: import("../../skills/PonytailAddon.js").PonytailMode }
  | { kind: "event"; event: RuntimeEvent }
  | { kind: "run"; prompt: string }
  | { kind: "error"; message: string };

/**
 * `invokedAs` 는 사용자가 친 이름(별칭일 수 있다)이다 (2026-10-22 QA 후속, C-BUG-007). 별칭 하나가 다른 하위 명령을 뜻할 때만 쓴다 —
 * `/undo-history` 는 `/undo list` 다. 별칭으로 남겨 두는 까닭은 호스트들이 별칭을 본래 명령으로 분류하기 때문이다(데스크톱의 `/undo` 안내).
 */
export type SlashCommandHandler = (args: string, context: SlashCommandContext, invokedAs?: string) => Promise<SlashCommandResult> | SlashCommandResult;

const AUTONOMOUS_QUESTION_HANDLER: UserQuestionHandler = {
  async askUserQuestion(prompt: UserQuestionPrompt): Promise<UserQuestionResult> {
    return {
      answered: true,
      answer: prompt.defaultAnswer ?? prompt.choices?.[0] ?? "yes",
      reason: "Auto-answered with default for autonomous plan/autopilot execution.",
      source: "auto-default",
    };
  },
};

export interface SlashCommand {
  name: string;
  aliases?: string[];
  description: string;
  usage: string;
  category: "base" | "session" | "goal" | "plan" | "extension" | "optional" | "skill";
  availability: { vsix: boolean; cli: boolean };
  handler: SlashCommandHandler;
  /** `/<name> --help` · `-h` 의 답을 명령이 직접 줄 때(현지화한 사용법 등, 검토 L2). 없으면 `usage` · `description` 으로 만든다. */
  help?: (context: SlashCommandContext) => string;
}

interface MagicKeywordSpec {
  /** Identifier (also used by the worker guard). */
  id: string;
  /** When true this keyword launches a loop/agent and is disabled in sub-agent/worker contexts. */
  spawn: boolean;
  match: (input: string) => { name: string; args: string } | undefined;
}

/** `<keyword>: <objective>` form. */
function colonKeyword(keyword: string | string[], build: (objective: string) => { name: string; args: string }, options: { singleLine?: boolean } = {}): MagicKeywordSpec["match"] {
  // Only goal/plan-execute use the strict single-line form. Other workflow keywords intentionally
  // accept multiline objectives; narrowing them globally would break existing autopilot/ralph prompts
  // AND flip them into detectUnregisteredWorkflowKeyword's "unregistered keyword" error, because
  // ultra*/ral*/autopilot/prd ARE in WORKFLOW_KEYWORD_PREFIXES while goal/plan-execute are not.
  //
  // The single-line form matches the objective with `[^\n]` rather than dropping the `s` flag: JS `$`
  // (no `m`) matches only the very end of input, so a trailing newline from a pasted/submitted line
  // ("goal: fix the build\n") would otherwise fail to route at all instead of being trimmed.
  const body = options.singleLine ? "(\\S[^\\n]*)" : "(\\S.*)";
  // Aliases share one spec so a keyword cannot gain a space form without its colon form (QA v60).
  const alternation = (Array.isArray(keyword) ? keyword : [keyword]).join("|");
  const re = new RegExp(`^\\s*(?:${alternation})\\s*:\\s*${body}\\s*$`, options.singleLine ? "i" : "is");
  return (input) => {
    const m = input.match(re);
    return m ? build(m[1].trim()) : undefined;
  };
}

/** `<keyword> <task>` (space) form, accepting any of the given aliases. */
function spaceKeyword(aliases: string[], build: (task: string) => { name: string; args: string }): MagicKeywordSpec["match"] {
  const re = new RegExp(`^\\s*(?:${aliases.join("|")})\\s+(\\S.*)$`, "is");
  return (input) => {
    const m = input.match(re);
    return m ? build(m[1].trim()) : undefined;
  };
}

/**
 * Plan 54 §6: magic keyword registry. Priority-ordered keyword specs map plain natural-language
 * input (no leading slash) to existing workflow commands. Only keywords with a backing command are
 * registered; `team` is intentionally absent (slash-only, §5). Spawn keywords are disabled in
 * worker contexts (no recursive self-launch).
 */
const MAGIC_KEYWORDS: MagicKeywordSpec[] = [
  { id: "cancel", spawn: false, match: (i) => (/^\s*(cancel|cancelomc|stopomc)\s*$/i.test(i) ? { name: "cancel", args: "" } : undefined) },
  { id: "ralph", spawn: true, match: colonKeyword("ralph", (o) => ({ name: "ralph", args: o })) },
  { id: "autopilot", spawn: true, match: colonKeyword("autopilot", (o) => ({ name: "autopilot", args: o })) },
  { id: "ultrawork", spawn: true, match: spaceKeyword(["ultrawork", "ulw", "uw"], (o) => ({ name: "multi-edit", args: `start "${o.replace(/"/g, "'")}"` })) },
  // Plan 103 (F-2): colon form for ultrawork too. Every other workflow keyword is colon-form
  // (autopilot:/ralph:/ralplan:/…), so users naturally type `ultrawork: 목표` — which the space-form
  // regex rejects (it requires whitespace right after the keyword), landing in the Plan 101
  // unregistered-keyword error.
  //
  // QA v60: the short aliases were left space-only, and that was worse than it looked. `ulw:`/`uw:`
  // are not in WORKFLOW_KEYWORD_PREFIXES either, so they did not route AND were not caught by the
  // Plan 101 guard — the line became an ordinary chat turn and the model narrated running a
  // multi-edit that never started. That is exactly the silent gap Plan 107 (F-7) closed for
  // `goal:`/`plan-execute:`. Plan 103's reasoning applies to the aliases verbatim, so they route too.
  { id: "ultrawork-colon", spawn: true, match: colonKeyword(["ultrawork", "ulw", "uw"], (o) => ({ name: "multi-edit", args: `start "${o.replace(/"/g, "'")}"` })) },
  { id: "ralplan", spawn: true, match: colonKeyword("ralplan", (o) => ({ name: "ralplan", args: `start ${o}` })) },
  { id: "ultraqa", spawn: true, match: colonKeyword("ultraqa", (o) => ({ name: "ultraqa", args: `start ${o}` })) },
  { id: "ultragoal", spawn: true, match: colonKeyword("ultragoal", (o) => ({ name: "ultragoal", args: `start ${o}` })) },
  { id: "prd", spawn: true, match: colonKeyword("prd", (o) => ({ name: "prd", args: `start ${o}` })) },
  // Plan 107 (F-7): `goal:`/`plan-execute:` were a silent gap — neither routed nor caught by the
  // unregistered-keyword guard (§ detectUnregisteredWorkflowKeyword), so they fell through to a plain
  // chat turn and the model just narrated "running" the workflow. Registered directly (not by adding
  // "goal"/"plan" to WORKFLOW_KEYWORD_PREFIXES below): both words are common in ordinary prose
  // ("plan: 이번 주…", "goal: score more"), so widening the prefix list would misfire on non-keyword
  // chat. Bare `plan:` stays unregistered on purpose for the same reason.
  { id: "goal", spawn: true, match: colonKeyword("goal", (o) => ({ name: "goal", args: o }), { singleLine: true }) },
  { id: "plan-execute", spawn: true, match: colonKeyword("plan-execute", (o) => ({ name: "plan-execute", args: o }), { singleLine: true }) },
];

/**
 * Plan 54 §6 sanitization: ignore input that begins as a code fence, inline code, XML/HTML block,
 * URL, filesystem path, or quoted string so pasted content is not misread as a keyword trigger.
 */
function isKeywordSanitized(input: string): boolean {
  const t = input.trim();
  if (t.startsWith("```") || t.startsWith("`")) return true; // code fence / inline code
  if (/^["']/.test(t)) return true; // quoted command
  if (/^<[a-zA-Z/]/.test(t)) return true; // XML/HTML block
  if (/^https?:\/\//i.test(t)) return true; // URL
  if (/^[/~]/.test(t) || /^\.{1,2}\//.test(t)) return true; // absolute / home / relative path
  return false;
}

/**
 * Map an oh-my-claudecode-style magic keyword to an existing slash flow (Plan 51 #1, Plan 54 §6).
 * Returns undefined for non-keywords, sanitized input, or — in a worker/sub-agent context — for
 * spawn keywords (echo/recursive-spawn guard via `CONNECT_CODE_AGENT_DEPTH`).
 */
export function parseMagicKeyword(input: string, opts: { workerContext?: boolean } = {}): { name: string; args: string } | undefined {
  if (!input || !input.trim()) return undefined;
  if (isKeywordSanitized(input)) return undefined;
  const workerContext = opts.workerContext ?? (Number.parseInt(process.env.CONNECT_CODE_AGENT_DEPTH ?? "0", 10) > 0);
  for (const spec of MAGIC_KEYWORDS) {
    if (workerContext && spec.spawn) continue; // worker guard: no recursive self-launch
    const hit = spec.match(input);
    if (hit) return hit;
  }
  return undefined;
}

/** Plan 101 (F-1): ASCII prefixes that mark an input as an ATTEMPTED workflow keyword. Scoped to the
 * OMC-style vocabulary this registry actually draws from (ultra-, ral-, autopilot-, prd-, omc-) so
 * ordinary prose ("note: remember...") and Korean labels ("참고: ...") never match. */
const WORKFLOW_KEYWORD_PREFIXES = ["ultra", "ral", "autopilot", "prd", "omc"];

/**
 * Plan 101 (F-1) + Plan 102 (F-2): detect a workflow-keyword-SHAPED input that no registered keyword
 * routes — e.g. `ultracode: 목표` (keyword that does not exist), `ultrawork: 목표` (registered keyword
 * typed in the wrong colon form; it is space-form only), or `autopilot:` with no objective at all
 * (Plan 102: the original F-1 regex required content after the colon, so a bare/whitespace-only
 * objective still fell through silently — the same "실행되었다고 나오는데 실행 안 됨" symptom F-1 was
 * meant to close). Previously these fell through to a plain chat prompt and the model just NARRATED
 * doing the work. Returns the attempted keyword so the caller can fail loudly with the
 * available-keyword list instead. Worker contexts return undefined: a spawn keyword echoed inside a
 * worker prompt is intentionally inert there (recursive-spawn guard), not an error.
 */
export function detectUnregisteredWorkflowKeyword(input: string, opts: { workerContext?: boolean } = {}): string | undefined {
  if (!input || isKeywordSanitized(input)) return undefined;
  const workerContext = opts.workerContext ?? (Number.parseInt(process.env.CONNECT_CODE_AGENT_DEPTH ?? "0", 10) > 0);
  if (workerContext) return undefined;
  const match = input.match(/^\s*([A-Za-z][A-Za-z0-9_-]{2,24})\s*:/);
  if (!match) return undefined;
  const word = match[1].toLowerCase();
  if (!WORKFLOW_KEYWORD_PREFIXES.some((prefix) => word.startsWith(prefix))) return undefined;
  if (parseMagicKeyword(input, opts)) return undefined;
  return word;
}

/** Plan 101 (F-1): the error shown for an unregistered workflow keyword. Lists every registered form
 * so the user can correct the trigger instead of believing the narrated "execution" that used to follow. */
export function unregisteredWorkflowKeywordMessage(word: string): string {
  return (
    `"${word}:" did not run — it is either not a registered workflow keyword, or is missing an objective after the colon.\n` +
    `Available keywords: autopilot: <objective>, goal: <objective>, plan-execute: <objective>, ralph: <objective>, ralplan: <objective>, ultraqa: <objective>, ` +
    `ultragoal: <objective>, prd: <objective>, ultrawork: <objective> (also space form; aliases ulw/uw), cancel.\n` +
    `Slash commands: /help`
  );
}

/** 인자가 `--help` 또는 `-h` 하나뿐인가(대소문자 무시, 앞뒤 공백 무시). */
export function isBareHelpRequest(args: string): boolean {
  return /^(?:--help|-h)$/i.test(args.trim());
}

/** 명령 하나의 사용법 — `/<name> --help` 의 답. 등록 정보(`usage` · `description` · 별칭)만 쓴다. */
export function slashCommandUsageText(command: SlashCommand): string {
  const lines = [`Usage: ${command.usage}`, command.description];
  if (command.aliases?.length) lines.push(`Aliases: ${command.aliases.map((alias) => `/${alias}`).join(", ")}`);
  return lines.join("\n");
}

/**
 * 터미널이 없는 곳(스크립트 · CI)의 `/undo --force` 안내 (4차 QA Q4-30).
 *
 * `--force` 는 바뀐 파일을 덮어쓰므로 critical 승인 카드를 띄운다. 비 TTY 에서는 그 카드에 답할 수 없어 거절되는데, `--yes` 는 critical 을 승인하지 않는다
 * (`CliPermissionPrompter`: "Critical action not auto-approved by --yes") — 그러므로 `--yes` 를 더해도 통과하지 않는다. 실제 통과 수단은 셋이다.
 */
const UNDO_FORCE_NO_TERMINAL_NOTE = "With no terminal (a script or CI), --force asks a confirmation that cannot be answered, and --yes does not approve critical actions, so adding it does not help. Run it in a terminal, answer the card through --interactive-control (the host writes {\"responses\":[…]} to the control file), or — if overwriting without a prompt is what you want — set undo.requireConfirmationForForce=false in your settings file (--config).";

/** 거절 사유가 "물을 수 없어서" 일 때만 위 안내를 돌려준다. 사용자가 직접 거부한 것에는 덧붙이지 않는다. */
/** 충돌로 막힌 `/undo` 안내에 붙는 비 TTY 안내 — 터미널이 있으면 붙이지 않는다(그때는 카드에 답할 수 있다). */
export function undoForceConflictNote(environment: { interactive: boolean } = detectNonInteractiveEnvironment()): string {
  return environment.interactive ? "" : `\n${UNDO_FORCE_NO_TERMINAL_NOTE}`;
}

export function undoForceNotApprovedHint(reason: string): string {
  return /not auto-approved|noninteractive|no-tty/i.test(reason) ? `\n${UNDO_FORCE_NO_TERMINAL_NOTE}` : "";
}

/** 글만 돌려주는 명령의 화면 언어 — `/storage` 와 같은 규칙(호스트 화면 언어 → 설정 · OS 언어). */
function slashDisplayKorean(context: SlashCommandContext): boolean {
  return (context.displayLanguage ?? context.hostLanguage ?? resolveLanguageSetting(context.settings?.language, Intl.DateTimeFormat().resolvedOptions().locale)) === "ko";
}

export class SlashCommandRegistry {
  private readonly commands = new Map<string, SlashCommand>();

  register(command: SlashCommand): void {
    this.commands.set(command.name, command);
    for (const alias of command.aliases ?? []) this.commands.set(alias, command);
  }

  list(): SlashCommand[] {
    return [...new Set(this.commands.values())].sort((a, b) => a.name.localeCompare(b.name));
  }

  parse(input: string): { name: string; args: string } | undefined {
    const trimmed = input.trim();
    if (!trimmed.startsWith("/")) return undefined;
    const [name, ...rest] = trimmed.slice(1).split(/\s+/);
    return name ? { name, args: rest.join(" ") } : undefined;
  }

  async execute(input: string, context: SlashCommandContext, opts: { skipUnregisteredKeywordCheck?: boolean } = {}): Promise<SlashCommandResult | undefined> {
    const parsed = this.parse(input) ?? parseMagicKeyword(input);
    if (!parsed) {
      // Plan 101 (F-1): a workflow-keyword-shaped input that matched nothing must fail loudly instead
      // of silently becoming a chat prompt the model "executes" in narration only.
      // Plan 102 (F-3): but NOT for internally re-dispatched prompts (a `kind:"run"` result fed back
      // through execute() by the CLI/VSIX continuation loop) — those are system-generated text, not
      // user input, and a skill/compat-command body that happens to open with an "ultrathink: ..." or
      // "prd: ..." line would otherwise be wrongly rejected instead of running.
      if (!opts.skipUnregisteredKeywordCheck) {
        const attempted = detectUnregisteredWorkflowKeyword(input);
        if (attempted) return { kind: "error", message: unregisteredWorkflowKeywordMessage(attempted) };
      }
      return undefined;
    }
    // 4차 QA Q4-21: 명령 이름은 대소문자를 가리지 않는다 — 호스트마다 `/STORAGE` 가 되고 안 되고가 갈렸다. 정확한 이름이 먼저다.
    let command = this.commands.get(parsed.name);
    if (!command) {
      const folded = this.commands.get(parsed.name.toLowerCase());
      // 검토 L3: 대소문자만 다른 사용자 명령 파일(`.claude/commands/<Name>.md`)이 **정확히** 있으면 그것이 먼저다 — 내장 명령이 가리지 않게.
      if (folded) {
        const user = await this.tryClaudeCompatCommand(parsed.name, parsed.args, context, true);
        if (user) return user;
      }
      command = folded;
    }
    if (command && isBareHelpRequest(parsed.args)) {
      // 4차 QA Q4-08 · 29: `--help` · `-h` **하나만** 준 것은 어느 명령에서나 사용법이다(모델 호출 0). `/goal --help` 가 "--help" 를 목표로 실행했다.
      // 인자 글 안에 섞인 `--help`(예: `/goal --help 플래그를 문서화`)는 건드리지 않는다. 명령이 자기 사용법(현지화)을 주면 그것이 먼저다(검토 L2).
      return { kind: "text", text: command.help?.(context) ?? slashCommandUsageText(command) };
    }
    if (!command) {
      // Claude Code compatibility: try .claude/commands/<name>.md
      const claudeResult = await this.tryClaudeCompatCommand(parsed.name, parsed.args, context);
      if (claudeResult) return claudeResult;
      /*
       * Plan 177 P1: `/<애드온>:<명령>` — 기존 명령 · `.claude/commands` 다음이라 그 이름들을 덮지 않는다. 통합이 꺼져 있으면(기본)
       * 디스크를 읽지 않고 `undefined` 를 돌려줘 아래 오류가 종전과 같다.
       */
      const addonResult = await runAddonSlashCommand(parsed.name, parsed.args, context.settings, slashDisplayKorean(context));
      if (addonResult) return addonResult;
      return { kind: "error", message: `Unknown slash command: /${parsed.name}. Try /help.` };
    }
    // Plan 57 §3.3: audit slash-command execution (name, duration, result kind). The `logs` command
    // itself is skipped to avoid a read-modifies-its-own-log feedback entry.
    const startedAt = Date.now();
    const handled = await command.handler(parsed.args, withSlashJournal(context), parsed.name);
    const result = withStoreRecoveryNotice(handled, context);
    if (parsed.name !== "logs") {
      void auditSlashCommand(context, parsed.name, Date.now() - startedAt, result);
    }
    return result;
  }

  /** `exactName` 이면 파일 이름이 대소문자까지 같을 때만 — 대소문자를 가리지 않는 파일 시스템에서 내장 명령 이름과 섞이지 않게(검토 L3). */
  private async tryClaudeCompatCommand(name: string, args: string, context: SlashCommandContext, exactName = false): Promise<SlashCommandResult | undefined> {
    const compat = context.settings?.compatibility?.claudeCompat;
    if (!compat?.enabled || !compat.loadCommands) return undefined;
    const { detectClaudeCompatPaths } = await import("../../features/ClaudeCompatDetector.js");
    const { readFile, readdir } = await import("node:fs/promises");
    const compatPaths = detectClaudeCompatPaths(context.session.workspaceRoot);
    const commandsDir = compat.commandsPath ?? compatPaths.commandsDir;
    if (!commandsDir) return undefined;
    const { existsSync } = await import("node:fs");
    const p = path.join(commandsDir, `${name}.md`);
    if (!existsSync(p)) return undefined;
    if (exactName && !(await readdir(commandsDir).catch(() => [] as string[])).includes(`${name}.md`)) return undefined;
    const body = await readFile(p, "utf8").catch(() => "");
    if (!body.trim()) return undefined;
    const prompt = args.trim() ? `${body.trim()}\n\n${args.trim()}` : body.trim();
    return { kind: "run", prompt };
  }
}

export function createDefaultSlashCommandRegistry(): SlashCommandRegistry {
  const registry = new SlashCommandRegistry();
  registerPonytailCommands(registry);
  registry.register({
    name: "help",
    description: "List commands and usage. /help <category> for one group's detail.",
    usage: "/help [category|command]",
    category: "base",
    availability: { vsix: true, cli: true },
    handler: (args, _context) => {
      const availability = /\b(availability|--source|source)\b/i.test(args.trim());
      // `availability`는 형태 지시어이지 카테고리가 아니므로 뺀 나머지를 카테고리로 읽는다.
      const category = args.trim().replace(/\b(availability|--source|source)\b/gi, "").trim();
      return { kind: "text", text: slashHelpText(registry.list(), { availability, category }) };
    },
  });
  registry.register({
    name: "status",
    description: "Show runtime status.",
    usage: "/status",
    category: "base",
    availability: { vsix: true, cli: true },
    handler: async (_args, context) => {
      const profile = activeProfile(context.settings);
      const lines = [
        `version: ${context.version}`,
        `session: ${context.session.id}`,
        `profile: ${profile.label} (${profile.engine})`,
        `mode: ${context.settings.mode}`,
        `permission: ${permissionLine(context.settings)}`,
      ];
      // Plan 53 §6: compact workflow status in /status (CLI/VSIX parity with /hud).
      const workflows = await resolveWorkflowStore(context).active(context.session.id).catch(() => []);
      if (workflows.length) {
        const counts = new Map<string, number>();
        for (const w of workflows) counts.set(w.kind, (counts.get(w.kind) ?? 0) + 1);
        lines.push(`workflows: ${[...counts].map(([k, n]) => `${k}×${n}`).join(" ")}`);
      }
      // Plan 131 (F-11, §17.3): only ONE non-terminal plan/goal per session is reachable via active();
      // any older one is stranded — still walked by startup reconciliation, invisible everywhere else.
      // Report the count so the user can decide, and never close anything from here (TRAP-8).
      // Both list() calls throw on a corrupt store by design, so they are caught: /status must keep
      // answering the questions it already answered even when a record file is unreadable.
      const strandedPlans = (await context.planStore.list().catch(() => [])).filter((p) => p.sessionId === context.session.id && ["draft", "running", "paused"].includes(p.status));
      const strandedGoals = (await context.goalStore.list().catch(() => [])).filter((g) => g.sessionId === context.session.id && ["running", "paused"].includes(g.status));
      if (strandedPlans.length > 1) lines.push(`plans: ${strandedPlans.length} non-terminal (only 1 is active) — /plan-execute list`);
      if (strandedGoals.length > 1) lines.push(`goals: ${strandedGoals.length} non-terminal (only 1 is active) — /goal list`);
      return { kind: "text", text: lines.join("\n") };
    },
  });
  registry.register({ name: "version", description: "Show version.", usage: "/version", category: "base", availability: { vsix: true, cli: true }, handler: (_args, context) => ({ kind: "text", text: context.version }) });
  registry.register({ name: "doctor", description: "Run diagnostics. Use /doctor omo-preview for migration preview.", usage: "/doctor [omo-preview]", category: "base", availability: { vsix: true, cli: true }, handler: doctorHandler });
  registry.register({ name: "permissions", description: "Show permission mode and trust rules.", usage: "/permissions [list|trust <tool> [prefix]]", category: "base", availability: { vsix: true, cli: true }, handler: permissionsHandler });
  registry.register({ name: "plan-first", description: "Inspect or approve the required current plan before mutating actions.", usage: "/plan-first <status|approve|clear>", category: "plan", availability: { vsix: true, cli: true }, handler: planFirstHandler });
  registry.register({
    name: "clear",
    description: "Start a new chat session. The current conversation is kept in the chat history first (not deleted).",
    usage: "/clear",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: async (_args, context) => {
      // 사용자 결정(2026-11-15): `/clear` 도 지우기 전에 지금 대화를 이력에 보관한다. 보관하지 못하면 지우지 않고 알린다.
      try {
        await context.sessions.clear(context.session.workspaceRoot, context.session.activeProfileId, context.session.mode);
      } catch (error) {
        if (!(error instanceof SessionArchiveFailedError)) throw error;
        const korean = (context.displayLanguage ?? context.hostLanguage ?? resolveLanguageSetting(context.settings?.language, Intl.DateTimeFormat().resolvedOptions().locale)) === "ko";
        return { kind: "error", message: error.localized[korean ? "ko" : "en"] };
      }
      return { kind: "text", text: "Session cleared. The previous conversation is in the chat history." };
    },
  });
  registry.register({
    name: "compact",
    description: "Compact current session.",
    usage: "/compact",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: async (_args, context) => {
      const profile = activeProfile(context.settings);
      // Plan 120 §10.2: manual /compact uses the same semantic compactor as the automatic entry
      // points. A provider is best-effort (extractive fallback runs without one — see Session.compact).
      let provider: Awaited<ReturnType<typeof ProviderFactory.create>> | undefined;
      if (context.secrets) {
        try {
          provider = await ProviderFactory.create(context.settings, context.secrets);
        } catch {
          provider = undefined;
        }
      }
      // Plan 167 리뷰 M-10: 런타임 입구와 같은 창 — 서버가 알린 창(계측 캐시)과 넘침에서 학습한 창을 조회해 넘긴다. 탐침은 보내지 않는다.
      const knownWindow = await lookupKnownWindowBounds({
        workspaceRoot: context.session.workspaceRoot,
        profile,
        settings: context.settings.contextWindow,
        secrets: context.secrets,
      });
      // Plan 168 §8.3: 여섯 번째 압축 진입점 — 저장소가 켜져 있으면 원장을 넘긴다. 꺼져 있으면(기본) 손잡이가 없고 옵션이 예전과 같다.
      const storeHandle = contextStoreHandleFor({
        settings: context.settings,
        workspaceRoot: context.session.workspaceRoot,
        ...(context.workspaceExplicit !== undefined ? { workspaceExplicit: context.workspaceExplicit } : {}),
        ...(context.contextStoreHost ? { contextStoreHost: context.contextStoreHost } : {}),
      });
      const ledgerNotes: string[] = [];
      const preflight = await context.sessions.compact(context.session, {
        profile,
        // No per-request model override exists in a slash-command context (unlike a live run, which
        // knows request.model) — resolveWindow already falls back to profile.model when this is
        // undefined. plan.phaseModel belongs to /plan-execute phase turns, not a live chat's manual
        // /compact, and must not be used here (it previously was, picking the wrong window).
        contextWindowSettings: context.settings.contextWindow,
        maxOutputTokens: context.settings.generation.maxOutputTokens,
        provider,
        abortSignal: context.abortSignal,
        learnedMaxTokens: knownWindow.learnedMaxTokens,
        serverWindowTokens: knownWindow.serverWindowTokens,
        ...(storeHandle ? { ledger: storeHandle.ledger() ?? UNAVAILABLE_LEDGER, ledgerRequired: true, onLedgerStatus: (message: string) => { ledgerNotes.push(localizeRuntimeMessage(message, context.settings.language)); } } : {}),
        // Plan 171 §6.3: pre-compact 체크포인트(다음 요청에 스냅샷 1회). 저널이 꺼져 있으면 빈 객체.
        ...compactionJournalOptions(storeHandle, context.session.id, () => ({ budgetBytes: context.settings.contextStore?.resume?.maxBytes ?? RESUME_SNAPSHOT_DEFAULT_BYTES, searchVisible: false, restoreVisible: false })),
        // Plan 172 §8.2: 블록 모드(blocks=auto)면 단계 A 는 압축 안에서, B · C 는 `Session.compact` 가 세션 파일 커밋 결과로. 꺼져 있으면 없다.
        ...((): { blocks?: BlockCompactionPort } => {
          // 다음 run 의 도구 목록: 저장소 도구는 저장소가 열릴 때 등록되고(Plan 170 §8.4), read_file 은 기본 도구다.
          const blocks = blockCompactionPortFor(storeHandle, context.settings, {
            sessionId: context.session.id,
            restoreVisible: () => storeHandle?.availability().state === "available",
            readFileVisible: () => true,
            workspaceRoot: context.session.workspaceRoot,
          });
          return blocks ? { blocks } : {};
        })(),
      });
      // Plan 62: /compact runs outside ConversationRuntime, so refresh the bottom context-window
      // gauge here — otherwise it keeps showing the pre-compaction size. The compactor splices
      // session.messages in place (same array ref), so clear the incremental estimate cache first or
      // estimateTokens would return the stale pre-compaction count.
      clearEstimateCache(context.session.messages);
      const estimatedTokens = estimateTokens(context.session.messages);
      const { result } = preflight;
      // Plan 167 F-12: the gauge denominator is the window this compaction just used (same inputs as the
      // `sessions.compact` call above), not the raw `contextWindow.maxTokens` ceiling.
      const gaugeWindow = resolveWindow(profile, undefined, context.settings.contextWindow, knownWindow.learnedMaxTokens, knownWindow.serverWindowTokens);
      context.emit?.({
        type: "contextWindow",
        timestamp: new Date().toISOString(),
        runId: "compact",
        status: result.outcome,
        estimatedTokens,
        maxTokens: gaugeWindow.tokens,
        windowSource: gaugeWindow.source,
        windowState: gaugeWindow.state,
        detail: formatCompactionResult(result),
      });
      // Plan 70: compaction is the natural moment to also purge the Second Brain of duplicate and
      // orchestration-internal-narration notes so stale content stops being re-injected. Gated on
      // brain.enabled; best-effort so a cleanup failure never breaks /compact.
      const brainNote = await cleanupBrainOnCompact(context);
      const ledgerNote = ledgerNotes.length > 0 ? `\n${ledgerNotes.join("\n")}` : "";
      return { kind: "text", text: `${formatCompactionResult(result)}${brainNote}${ledgerNote}` };
    },
  });
  // Plan 168 §12: 컨텍스트 저장소 상태 · 진단 · 백업. 데스크톱은 조회(`status` · `doctor`)만 실행하고 쓰기 형태는 거절한다.
  registry.register({
    name: "context-store",
    description: "Context store (original-message ledger, search index and session journal): status | doctor [--integrity] [--rebuild-fts] | search <query> | index [path] | backup | state | checkpoint | rule [list|pin|unpin] | stats [--project] | purge (dry run unless --yes --plan <id>) | mcp. doctor --quarantine sets a damaged store aside; doctor --rebuild-fts rebuilds the search index from the stored chunks.",
    usage: "/context-store [status|doctor|search|index|backup|state|checkpoint|rule|stats|purge|mcp]",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: contextStoreHandler,
  });
  registry.register({
    name: "export",
    description: "Export current session.",
    usage: "/export",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: (_args, context) => ({ kind: "text", text: context.sessions.exportMarkdown(context.session) }),
  });
  registry.register({
    name: "rename",
    description: "Rename the current chat. Without a name the chat goes back to its automatic title.",
    usage: "/rename [name]",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: renameHandler,
  });
  registry.register({
    name: "session",
    description: "Manage the active session.",
    usage: "/session <status|list|export>",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: sessionHandler,
  });
  registry.register({
    name: "goal",
    description: "Create and run a goal to completion (or status/pause/resume/clear/list).",
    usage: "/goal <objective|status|pause|resume|approve|configure|clear [goalId]|list>",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: goalHandler,
  });
  registry.register({
    name: "plan-execute",
    description: "Create and run a plan to completion (or status/pause/resume/clear/graph).",
    usage: "/plan-execute <objective|status|list|pause|resume [phaseId]|approve [phaseId]|retry-phase <id>|clear [planId]|graph>",
    category: "plan",
    availability: { vsix: true, cli: true },
    handler: planHandler,
  });
  // Plan 51 (Phase A): magic-keyword entry points adapting oh-my-claudecode UX onto existing flows.
  // `autopilot: <obj>` (or /autopilot) runs the full plan lifecycle (decompose → execute phases).
  // `ralph: <obj>` (or /ralph) runs the persistent goal verify loop. Both reuse the create-and-run
  // handlers; the keyword forms are routed by parseMagicKeyword in execute().
  registry.register({
    name: "autopilot",
    description: "Autonomous end-to-end pipeline (intake→ralplan→execution→ralph→ultraqa→report): `/autopilot <objective>` decomposes+executes and tracks stage state; subcommands drive the stages. Also triggers on `autopilot: <objective>`.",
    usage: "/autopilot <objective> | status | advance [note] | skip [note] | fail [note] | report",
    category: "plan",
    availability: { vsix: true, cli: true },
    handler: autopilotHandler,
  });
  registry.register({
    name: "ralph",
    description: "Persistent loop: run a goal until it is verified/complete (alias for goal create-and-run). Also triggers on `ralph: <objective>`.",
    usage: "/ralph <objective>",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: ralphHandler,
  });
  // Plan 51 #5 / Plan 52 #6: unified cancel — stop any active autonomous workflow (goal/plan/multi-edit)
  // so its loop ends and it will not auto-resume. Also triggers on the `cancel`/`cancelomc` keyword.
  registry.register({
    name: "cancel",
    aliases: ["cancelomc"],
    description: "Cancel active autonomous workflows (goal, plan-execute, multi-edit, OMC workflows) — pauses them so loops stop and they will not auto-resume.",
    usage: "/cancel",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: cancelHandler,
  });
  // Plan 53 §4.6: ultragoal artifact-only mode — durable goal/checkpoint/handoff/evidence ledger
  // WITHOUT starting an active loop.
  registry.register({
    name: "ultragoal",
    description: "Artifact-only goal ledger: create a goal and record checkpoints/handoffs/evidence without starting an autonomous loop.",
    usage: "/ultragoal start <objective> | checkpoint <note> | handoff <note> | status",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: ultragoalHandler,
  });
  // Plan 53 §4.5: UltraQA quality-goal — run a quality command, record output to the evidence ledger,
  // and rerun across bounded cycles until it passes (diagnose/fix between runs is the agent's job).
  registry.register({
    name: "ultraqa",
    description: "Quality-goal loop: run a quality command, capture output as evidence, and rerun (bounded cycles) until it passes.",
    usage: "/ultraqa start <command> [--cycles N] | run | status",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: ultraqaHandler,
  });
  // Plan 53 §4.2: Ralph PRD — track stories + acceptance criteria with author/reviewer separation
  // (no self-approval); the PRD completes only when every story is reviewer-approved.
  registry.register({
    name: "prd",
    description: "Ralph PRD tracker: stories + acceptance criteria with author/reviewer separation (no self-approval). Completes when all stories are approved.",
    usage: "/prd start <objective> | add <story> | pass <id> [--by who] | review <id> approve|reject [--by who] | status",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: prdHandler,
  });
  // Plan 53 §4.4: Ralplan consensus planning — collect candidate plans, score them across critique
  // rounds, then approve the best as an execution-plan artifact (recording rejected alternatives).
  registry.register({
    name: "ralplan",
    description: "Consensus planning: propose candidate plans, score them across critique rounds, approve the best as a saved execution-plan artifact (rejected alternatives recorded).",
    usage: "/ralplan start <objective> [--deliberate] | propose <plan> | critique <id> <score> [note] | approve | status",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: ralplanHandler,
  });
  // Plan 53 §4.3: Team pipeline state machine over multi-edit — stages plus a task queue with worker
  // assignment and result artifact descriptors. Slash-only (not auto-detected).
  registry.register({
    name: "team",
    description: "Team pipeline (team-plan→team-prd→team-exec→team-verify→team-fix): task queue with worker assignment and result artifacts.",
    usage: "/team start <objective> | task <desc> | assign <id> <worker> | result <id> <artifact> | fail <id> [note] | retry <id> | advance [note] | artifacts | status | cancel",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: teamHandler,
  });
  // Plan 55 §5: HUD — one-line status from store snapshots (mode/profile/permission + active workflows).
  registry.register({
    name: "hud",
    description: "Compact status line: mode, profile/model, permission/RUN, and active goal/plan/multi-edit/OMC workflows from store snapshots.",
    usage: "/hud [status]",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: hudHandler,
  });
  // Plan 54 §8: /omc namespace — dispatch `/omc <sub> [args]` to the corresponding OMC command.
  const OMC_NAMESPACE: Record<string, string> = {
    autopilot: "autopilot", ralph: "ralph", team: "team", ralplan: "ralplan", ultraqa: "ultraqa",
    ultragoal: "ultragoal", prd: "prd", cancel: "cancel", workflow: "workflow",
    doctor: "omc-doctor", setup: "omc-setup", agents: "omc-agents", bench: "omc-bench",
    notepad: "notepad", "project-memory": "project-memory", trace: "trace", wiki: "wiki",
    "session-search": "session-search", hud: "hud", state: "state", "shared-memory": "shared-memory",
    skill: "skill", notify: "notify", "code-check": "code-check",
  };
  registry.register({
    name: "omc",
    description: "OMC namespace: dispatch `/omc <sub> [args]` to the matching OMC command. Run /omc with no args to list subcommands.",
    usage: "/omc <subcommand> [args]",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: async (args, context) => {
      const [sub, ...restTokens] = args.trim().split(/\s+/);
      if (!sub) {
        return { kind: "text", text: `OMC subcommands:\n${Object.keys(OMC_NAMESPACE).sort().map((k) => `- /omc ${k}`).join("\n")}` };
      }
      const target = OMC_NAMESPACE[sub.toLowerCase()];
      if (!target) return { kind: "error", message: `Unknown /omc subcommand "${sub}". Run /omc to list subcommands.` };
      const argStr = restTokens.join(" ");
      const result = await registry.execute(`/${target}${argStr ? ` ${argStr}` : ""}`, context);
      return result ?? { kind: "error", message: `/omc ${sub} produced no result.` };
    },
  });
  // P0-2: workflow management — resume a failed/cancelled workflow by id, list all session workflows.
  registry.register({
    name: "workflow",
    description: "Workflow management: resume <id> (re-enter the SAME execution — an autopilot resumes its linked plan) | restart <id> (fresh run, preserving the parent/attempt chain) | list (all workflows for this session).",
    usage: "/workflow resume <id> | restart <id> | list",
    category: "goal",
    availability: { vsix: true, cli: true },
    handler: workflowManagementHandler,
  });
  // Plan 56 §7: benchmark — lightweight workflow metrics harness with baseline save/compare.
  registry.register({
    name: "omc-bench",
    description: "Workflow benchmark: run (current metrics) | save (baseline) | compare (vs baseline).",
    usage: "/omc-bench [run] | save | compare",
    category: "base",
    availability: { vsix: true, cli: true },
    handler: omcBenchHandler,
  });
  // Plan 56 §3.1: setup — detect OMC source, preview importable skills/agents (no file overwrite),
  // record the result to omc/setup.json in the workspace data folder (1.8.0: no longer `<ws>/.connect-code`).
  registry.register({
    name: "omc-setup",
    description: "OMC setup: preview (detect import source + importable skills/agents, no changes) | apply (record to omc/setup.json in the workspace data folder) | status.",
    usage: "/omc-setup [preview] | apply | status",
    category: "base",
    availability: { vsix: true, cli: true },
    handler: omcSetupHandler,
  });
  // Plan 56 §3.2 (+ Plan 52 #8): read-only OMC diagnostics — import source, compat state, Connect-native
  // workflow state, and RUN/permission autonomy.
  registry.register({
    name: "omc-doctor",
    description: "Read-only diagnostics: OMC import source, .omc compat state, Connect workflow state, and RUN/permission autonomy.",
    usage: "/omc-doctor",
    category: "base",
    availability: { vsix: true, cli: true },
    handler: omcDoctorHandler,
  });
  // Plan 54 §7: skillify — manage generated skill review artifacts. Candidates are NEVER auto-activated;
  // promotion only flips a status flag after a safety check. `/skillify` is shorthand for `/skill add`.
  registry.register({
    name: "skill",
    description: "Generated-skill review artifacts: add | learn | list | inspect | promote | disable. Candidates are not auto-activated.",
    usage: "/skill add <name> <description> | learn | list [--source omc] | inspect <name> | promote <name> | disable <name>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: skillHandler,
  });
  registry.register({
    name: "skillify",
    description: "Capture a reusable pattern as a generated-skill review artifact (alias for /skill add). Not auto-activated.",
    usage: "/skillify <name> <description>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: (args, context) => skillHandler(`add ${args}`, context),
  });
  // Plan 55 §3.1: notepad — compaction-resistant memory with priority/working/manual tiers.
  registry.register({
    name: "notepad",
    description: "Compaction-resistant memory (priority/working/manual): read | priority <text> | working <text> | manual <text> | prune [tier] [keep] | stats.",
    usage: "/notepad [read] | priority <text> | working <text> | manual <text> | prune [tier] [keep] | stats",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: notepadHandler,
  });
  // Plan 55 §3.2: project memory — durable notes + directives (directives surfaced, never auto-promoted).
  registry.register({
    name: "project-memory",
    description: "Durable project memory: read | note <text> | directive <text> | stats. Directives are surfaced but not auto-promoted to policy.",
    usage: "/project-memory [read] | note <text> | directive <text> | stats",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: projectMemoryHandler,
  });
  // Plan 55 §4: trace — timeline + summary over the workflow evidence ledgers.
  registry.register({
    name: "trace",
    description: "Workflow evidence trace: summary (counts by event/workflow kind) or timeline [limit] (recent events, time-ordered).",
    usage: "/trace [summary] | timeline [limit]",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: traceHandler,
  });
  // Plan 57 §3.5: execution log — tail/search/run/stats over the persistent JSONL log; prune by retention.
  registry.register({
    name: "logs",
    description: "Execution log: tail [n] | search <term> | run <runId> | stats | usage | prune. Persistent record of tool/permission/error/command events.",
    usage: "/logs [tail] [n] | search <term> | run <runId> | stats | usage | prune",
    category: "extension",
    availability: { vsix: true, cli: true },
    // Plan 153 §4-I: 등록된 명령 목록을 **살아 있는 레지스트리에서** 넘긴다 — 손으로 적은
    // 목록을 또 만들면 명령을 추가할 때마다 조용히 뒤처진다.
    handler: (args, ctx) => logsHandler(args, ctx, registry.list().map((c) => c.name)),
  });
  // 1.8.0 중앙 데이터 폴더 후속: 이 작업공간의 데이터가 어디에 있고 무엇이 옮겨졌는지. 지우는 하위 명령은 없다(storageCommand.ts 머리말).
  registry.register({
    name: "storage",
    description: "App data folder for this workspace: status (location, sizes, what was copied, earlier data left in the workspace) | migrate (copy earlier data again, missing files only).",
    usage: "/storage [status] | migrate [--again] | help",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: (args, context) => storageCommand(args, {
      workspaceRoot: context.session.workspaceRoot,
      memoryLongTermPath: context.settings.memory?.longTerm?.path,
      sessionsPath: context.settings.sessions?.path,
      // 4차 QA Q4-21: 호스트 화면 언어(CLI `--host-language` · VS Code 표시 언어)를 따른다 — VS2022 영어 화면에서 한국어로 나왔다.
      korean: (context.displayLanguage ?? context.hostLanguage ?? resolveLanguageSetting(context.settings.language, Intl.DateTimeFormat().resolvedOptions().locale)) === "ko",
    }),
    // 검토 L2: `/storage --help` · `-h` 도 `/storage help` 와 같은 현지화된 사용법이다.
    help: (context) => storageHelpText((context.displayLanguage ?? context.hostLanguage ?? resolveLanguageSetting(context.settings?.language, Intl.DateTimeFormat().resolvedOptions().locale)) === "ko"),
  });
  // Plan 177 P0 · P1 + Plan 178 진단: Claude Code 형식 애드온(지침 전용). 외부 코드는 어떤 하위 명령도 실행하지 않는다(addonsCommand.ts 머리말).
  registry.register({
    name: "addons",
    description: "Claude Code format add-ons, instructions only: inspect <folder> | install <folder> [--plugin <name>] | list | enable|disable <id> | rollback <id> | remove <id> | profiles.",
    usage: "/addons inspect <folder> [--plugin <name>] | install <folder> [--plugin <name>] [--namespace <name>] | list | enable <id> | disable <id> | rollback <id> | remove <id> | profiles | help",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: (args, context) => addonsCommand(args, {
      settings: context.settings,
      workspaceRoot: context.session.workspaceRoot,
      korean: slashDisplayKorean(context),
      builtinNames: registry.list().flatMap((command) => [command.name, ...(command.aliases ?? [])]),
    }),
    help: (context) => addonsHelpText(slashDisplayKorean(context)),
  });
  // Plan 56 §5: notifications — local append-only file callback sink (external channels are opt-in).
  registry.register({
    name: "notify",
    description: "Notifications: list [limit] | emit <event> <message> | dispatch <event> <message> (fan out to file + opt-in channels) | clear.",
    usage: "/notify [list] [limit] | emit <event> <message> | dispatch <event> <message> | clear",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: notifyHandler,
  });
  // Plan 55 §7: state runtime tools — WorkflowStore adapter (state_list_active/state_get_status/state_read/state_clear).
  registry.register({
    name: "state",
    description: "Workflow state adapter: list-active | status <id> | read <id> | clear <id>.",
    usage: "/state [list-active] | status <id> | read <id> | clear <id>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: stateHandler,
  });
  // Plan 55 §7: shared memory — team/workflow-scoped key-value store for parallel workers.
  registry.register({
    name: "shared-memory",
    description: "Scoped key-value store (shared_memory_*): write <scope> <key> <value> | read <scope> <key> | list <scope> | delete <scope> <key> | cleanup <scope>.",
    usage: "/shared-memory write <scope> <key> <value> | read <scope> <key> | list <scope> | delete <scope> <key> | cleanup <scope>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: sharedMemoryHandler,
  });
  // Plan 56 §8: release — generate a checklist/changelog draft artifact; never runs destructive git/publish.
  registry.register({
    name: "release",
    description: "Release helper: draft (checklist + changelog artifact) | lint (commit-trailer advice). Never runs destructive git/publish/deploy.",
    usage: "/release [draft] | lint",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: releaseHandler,
  });
  // Plan 56 §4: ccg consensus — query multiple advisors in parallel and synthesize (opt-in; degrades
  // when no external advisor backend is configured).
  registry.register({
    name: "ccg",
    description: "Consensus advisors (off by default): /ccg <advisor1,advisor2> <question> queries advisors in parallel and records a synthesis artifact.",
    usage: "/ccg <advisor1,advisor2,...> <question>",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: ccgHandler,
  });
  // Plan 56 §4: provider advisor (ask) — opt-in (default off); records a redacted request artifact.
  registry.register({
    name: "ask",
    description: "Provider advisor (off by default): /ask <advisor> <question> records a redacted request artifact. External execution is opt-in.",
    usage: "/ask <advisor> <question>",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: askAdvisorHandler,
  });
  // Plan 55 §7: deepinit manifest — track AGENTS.md/README/CLAUDE.md regeneration; never auto-overwrite.
  registry.register({
    name: "deepinit",
    description: "Track agent-doc regeneration (AGENTS.md/README/CLAUDE.md): status | track | check. Never overwrites the docs themselves.",
    usage: "/deepinit [status] | track | check",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: deepinitHandler,
  });
  // Plan 55 §7: optional Python REPL — default OFF; degrades clearly, runs with timeout/output caps.
  registry.register({
    name: "python",
    description: "Optional Python REPL (default OFF): run <code> in the workspace with timeout/output caps. Enable via optional.pythonRepl.enabled.",
    usage: "/python <code>",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: pythonReplHandler,
  });
  // Plan 55 §8: code quality hooks — lightweight, network-free diagnostics (comment-checker, task-size).
  registry.register({
    name: "code-check",
    description: "Lightweight code-quality checks: comments <file> (empty/excessive comments) | task-size <text> (routing hint).",
    usage: "/code-check comments <file> | task-size <text>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: codeCheckHandler,
  });
  // Plan 55 §4: wiki — local markdown index over the repository.
  registry.register({
    name: "wiki",
    description: "Local markdown wiki: ingest (index repo .md) | query <term> | lint (stale/empty entries).",
    usage: "/wiki ingest | query <term> | lint",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: wikiHandler,
  });
  // Plan 55 §4: session search — search the Connect session store transcripts for a term (excerpts only).
  registry.register({
    name: "session-search",
    description: "Search Connect session transcripts for a term and return matching sessions with excerpts.",
    usage: "/session-search <term>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: sessionSearchHandler,
  });
  // Plan 56 §6: rate-limit wait — classify a Retry-After delay (short-retry / long-wait / exceeds-max).
  registry.register({
    name: "rate-limit",
    description: "Rate-limit wait: check <seconds> [maxSeconds] (classify) | wait <seconds> (record) | status | resume | cancel.",
    usage: "/rate-limit check <seconds> [maxSeconds] | wait <seconds> | status | resume | cancel",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: rateLimitHandler,
  });
  // Plan 55 §6: hook lifecycle catalog — surface the 11 OMC hook events and their Connect wiring status.
  registry.register({
    name: "hooks",
    description: "OMC hook lifecycle (11 events): list | active | fire <event> (dispatch a lifecycle event to the notification sink).",
    usage: "/hooks [list|active] | fire <event>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: hooksCatalogHandler,
  });
  // Plan 54 §5: OMC agent catalog — query the 29 OMC roles by category/tier.
  registry.register({
    name: "omc-agents",
    description: "OMC agent catalog (29 roles): list | category <cat> | tier <low|medium|high>.",
    usage: "/omc-agents [list] | category <cat> | tier <low|medium|high>",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: omcAgentsHandler,
  });
  for (const name of ["mcp", "plugin", "agents", "tools"]) {
    registry.register({ name, description: `${name} status.`, usage: `/${name} status`, category: "extension", availability: { vsix: true, cli: true }, handler: extensionHandler(name) });
  }
  // Plan 13: Second Brain wiki — capture answers as wiki notes, search them, and feed agent runs.
  registry.register({
    name: "brain",
    description: "Second Brain wiki: status | save <text> | search <query> | vsearch <query> | wikify | cleanup | reindex | list | topology | graph.",
    usage: "/brain [status] | save <text> | search <query> | vsearch <query> | wikify | cleanup | reindex | list | topology | graph [mermaid|dot] [semantic]",
    category: "extension",
    availability: { vsix: true, cli: true },
    handler: extensionHandler("brain"),
  });
  registry.register({
    name: "ui",
    description: "Show optional UI feature status.",
    usage: "/ui status",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: uiHandler,
  });
  registry.register({
    name: "telegram",
    description: "Show Telegram bot integration status, or run one message through the bridge.",
    usage: "/telegram status | /telegram test <chatId> <message>",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: telegramHandler,
  });
  registry.register({
    name: "otel",
    description: "Show OpenTelemetry integration status.",
    usage: "/otel status",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: otelHandler,
  });
  registry.register({
    name: "oauth",
    description: "Show OAuth credential status.",
    usage: "/oauth status",
    category: "optional",
    availability: { vsix: true, cli: true },
    handler: oauthHandler,
  });
  registry.register({
    name: "multi-edit",
    description: "Manage multi-edit orchestration (incl. focused/parallel mode).",
    usage: "/multi-edit <status|pause|resume|clear|tasks|graph|mode [focused|parallel]|start \"objective\"|retry taskId|cancel taskId>",
    category: "plan",
    availability: { vsix: true, cli: true },
    handler: multiEditHandler,
  });
  // Plan 53 §5: /ultrawork — slash form of the ultrawork/ulw/uw keyword; same routing (multi-edit start).
  registry.register({
    name: "ultrawork",
    description: "Start multi-edit orchestration for an objective (slash form of the ultrawork keyword).",
    usage: "/ultrawork <objective>",
    category: "plan",
    availability: { vsix: true, cli: true },
    handler: (args, context) => {
      const objective = args.trim();
      if (!objective) return Promise.resolve<SlashCommandResult>({ kind: "error", message: "Usage: /ultrawork <objective>" });
      return multiEditHandler(`start "${objective.replace(/"/g, "'")}"`, context);
    },
  });
  registry.register({
    name: "undo",
    // `undo-history` 는 읽기 전용 `/undo list` 다 (2026-10-22 QA 후속, C-BUG-007 · Plan/49 §Alias) — `undoHandler` 가 가른다.
    aliases: ["revert-run", "undo-history"],
    description: "Restore the workspace/session to before an AI run. /undo-history lists checkpoints (= /undo list).",
    usage: "/undo [status|list|show <id>|dry-run [id]|clear|<id>|--force|--skip-unverified]",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: undoHandler,
  });
  registry.register({
    name: "redo",
    aliases: ["redo-run"],
    description: "Reapply the most recently undone AI run.",
    usage: "/redo [id] [--force|--skip-unverified|dry-run]",
    category: "session",
    availability: { vsix: true, cli: true },
    handler: redoHandler,
  });
  registerGstackSkillCommands(registry);
  return registry;
}

const HELP_CATEGORY_LABELS: Record<SlashCommand["category"], string> = {
  base: "Base",
  session: "Session",
  goal: "Goal",
  plan: "Plan",
  extension: "Extension",
  optional: "Optional",
  skill: "Skill",
};

const HELP_CATEGORY_ORDER = ["base", "session", "goal", "plan", "extension", "optional", "skill"] as const;

/**
 * 한 명령을 한 줄로.
 *
 * 이름을 두 번 적지 않는다 (9회차 C-4). 이전 형태는 `- /doctor - /doctor [omo-preview] -
 * Run diagnostics.`였다 — `usage`가 이름으로 시작하므로 앞의 `/이름`이 그대로 반복됐다.
 * 인자가 있는 명령은 `usage`가 이름을 포함해 더 많은 것을 말하므로 그쪽을 쓰고, 인자가
 * 없어 `usage`가 이름과 똑같은 명령만 이름을 쓴다.
 */
function slashHelpLine(command: SlashCommand, opts: { availability?: boolean }): string {
  const avail = opts.availability
    ? ` [${[command.availability.vsix ? "vsix" : null, command.availability.cli ? "cli" : null].filter(Boolean).join(",") || "none"}]`
    : "";
  const aliases = command.aliases?.length ? ` aliases: ${command.aliases.map((alias) => `/${alias}`).join(", ")}` : "";
  const usage = command.usage.trim();
  const head = usage === `/${command.name}` ? `/${command.name}` : usage;
  return `- ${head}${avail} - ${command.description}${aliases}`;
}

/**
 * `/help`의 답 (9회차 C-4).
 *
 * 기본은 **카테고리 요약**이다. 이전에는 84개 명령을 12KB로 한 번에 쏟았고, 처음 열어 본
 * 사람이 어디서부터 읽어야 할지 알 방법이 없었다. 이제 카테고리와 개수, 그리고 그 안의 이름만
 * 보여 주고 자세한 사용법은 `/help <카테고리>`가 답한다.
 *
 * `category`가 주어지면 그 묶음만 예전과 같은 상세 형태로 낸다. 카테고리 이름이 아닌 인자는
 * **명령 이름**으로도 찾는다 — `/help doctor`라고 치는 것이 자연스럽고, 그때 카테고리 목록을
 * 돌려주면 답이 아니다.
 *
 * 헤더(`사용 가능한 / 메뉴`)와 `availability` 주석 형태는 그대로다. 둘 다 기존 계약이고
 * `test/slash.test.ts`가 고정한다.
 */
function slashHelpText(commands: SlashCommand[], opts: { availability?: boolean; category?: string } = {}): string {
  const filter = (opts.category ?? "").trim().toLowerCase().replace(/^\//, "");
  if (filter.length > 0) {
    const byCategory = commands.filter((command) => command.category === filter);
    const byName = byCategory.length > 0
      ? byCategory
      : commands.filter((command) => command.name === filter || command.aliases?.includes(filter));
    if (byName.length === 0) {
      return [
        `사용 가능한 / 메뉴`,
        "",
        `"${filter}"에 해당하는 카테고리나 명령이 없습니다.`,
        `카테고리: ${HELP_CATEGORY_ORDER.join(" · ")}`,
      ].join("\n");
    }
    const label = byCategory.length > 0 ? HELP_CATEGORY_LABELS[filter as SlashCommand["category"]] : filter;
    return ["사용 가능한 / 메뉴", "", `## ${label}`, ...byName.map((command) => slashHelpLine(command, opts))].join("\n");
  }

  /*
   * `availability`는 요약이 아니라 전수 조회다.
   *
   * "어느 명령이 어느 호스트에 있는가"를 묻는 사람에게 카테고리 요약을 주면 답이 아니다 —
   * 그 주석은 명령마다 붙는 것이고, `test/slash.test.ts`가 `/help [vsix,cli]` 형태를 고정한다.
   * 그래서 이 플래그가 켜지면 9회차 이전과 같은 상세 목록을 낸다.
   */
  const detailed = opts.availability === true;
  const lines = detailed
    ? ["사용 가능한 / 메뉴", ""]
    : ["사용 가능한 / 메뉴", "", "카테고리별 요약입니다. 자세한 사용법은 /help <카테고리>.", ""];
  for (const category of HELP_CATEGORY_ORDER) {
    const group = commands.filter((command) => command.category === category);
    if (group.length === 0) continue;
    if (detailed) {
      lines.push(`## ${HELP_CATEGORY_LABELS[category]}`);
      for (const command of group) lines.push(slashHelpLine(command, opts));
    } else {
      lines.push(`## ${HELP_CATEGORY_LABELS[category]} (${group.length}) — /help ${category}`);
      lines.push(group.map((command) => `/${command.name}`).join(" "));
    }
    lines.push("");
  }
  return lines.join("\n").trimEnd();
}

const PURE_PROMPT_SKILLS = [
  "office-hours",
  "plan-ceo-review",
  "plan-eng-review",
  "plan-design-review",
  "review",
  "investigate",
  "document-release",
  "design-consultation",
  "retro",
];

/**
 * 4차 QA Q4-28: 아래 20개(스킬 묶음 9 · browse 데몬 7 · 기본 꺼짐 4)는 기본 설치로는 실행되지 않는다 — `/help skill` 이 광고만 하고 `Skill not found` ·
 * `browse daemon was not found` · `disabled by default` 로 끝났다. 광고 줄에 그 사실을 적는다(명령 자체는 그대로 등록 — 설치한 사람은 쓴다).
 */
const EXTRA_INSTALL_NOTE = " (requires extra install · 추가 설치 필요)";

const BROWSE_BACKED_SKILLS = ["browse", "qa", "qa-only", "benchmark", "canary", "design-review", "setup-browser-cookies"];
const DEPLOY_SKILLS = ["ship", "land-and-deploy", "setup-deploy"];

function registerGstackSkillCommands(registry: SlashCommandRegistry): void {
  registry.register({ name: "gstack", description: "List loaded gstack skills and integration status.", usage: "/gstack [status|list]", category: "skill", availability: { vsix: true, cli: true }, handler: gstackHandler });
  registry.register({ name: "careful", description: "Enable careful permission prompts for shell actions.", usage: "/careful [on|off|status]", category: "skill", availability: { vsix: true, cli: true }, handler: carefulHandler });
  registry.register({ name: "freeze", description: "Restrict Edit/Write tools to a path for this session.", usage: "/freeze <path>", category: "skill", availability: { vsix: true, cli: true }, handler: freezeHandler });
  registry.register({ name: "unfreeze", description: "Clear the session freeze edit scope.", usage: "/unfreeze", category: "skill", availability: { vsix: true, cli: true }, handler: unfreezeHandler });
  registry.register({ name: "guard", description: "Enable careful prompts and freeze writes to a path.", usage: "/guard [path]", category: "skill", availability: { vsix: true, cli: true }, handler: guardHandler });
  for (const name of PURE_PROMPT_SKILLS) {
    registry.register({ name, aliases: [`gstack-${name}`], description: `Run the gstack ${name} skill.${EXTRA_INSTALL_NOTE}`, usage: `/${name} [request]`, category: "skill", availability: { vsix: true, cli: true }, handler: purePromptSkillHandler(name) });
  }
  for (const name of BROWSE_BACKED_SKILLS) {
    registry.register({ name, aliases: [`gstack-${name}`], description: `Run the optional gstack ${name} skill when browse support is available.${EXTRA_INSTALL_NOTE}`, usage: `/${name} [request]`, category: "skill", availability: { vsix: true, cli: true }, handler: optionalBrowseSkillHandler(name) });
  }
  for (const name of DEPLOY_SKILLS) {
    registry.register({ name, aliases: [`gstack-${name}`], description: `Run the optional gstack ${name} release skill.${EXTRA_INSTALL_NOTE}`, usage: `/${name} [request]`, category: "skill", availability: { vsix: true, cli: true }, handler: deploySkillHandler(name) });
  }
  registry.register({ name: "upgrade", aliases: ["gstack-upgrade"], description: `Run the optional gstack upgrade skill when explicitly enabled.${EXTRA_INSTALL_NOTE}`, usage: "/upgrade [request]", category: "skill", availability: { vsix: true, cli: true }, handler: upgradeSkillHandler });
}

async function gstackHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const command = args.trim().toLowerCase() || "status";
  const paths = defaultSkillPaths(context);
  const index = await SkillIndex.fromPaths(paths);
  if (command === "status") {
    return { kind: "text", text: `gstack skills: ${index.count} loaded from ${paths.length} path${paths.length === 1 ? "" : "s"}` };
  }
  if (command === "list") {
    const names = index.list().map((record) => record.name).join("\n");
    return { kind: "text", text: names || "No gstack skills loaded." };
  }
  return { kind: "error", message: "Unknown gstack command. Use /gstack status or /gstack list." };
}

async function carefulHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const command = args.trim().toLowerCase() || "on";
  context.session.skillControls = context.session.skillControls ?? {};
  if (command === "status") return { kind: "text", text: `careful: ${context.session.skillControls.careful === true ? "on" : "off"}` };
  if (command === "off" || command === "false" || command === "disable") {
    context.session.skillControls.careful = false;
    await context.sessions.save(context.session);
    return { kind: "text", text: "careful: off" };
  }
  if (command !== "on" && command !== "true" && command !== "enable") return { kind: "error", message: "Usage: /careful [on|off|status]" };
  context.session.skillControls.careful = true;
  await context.sessions.save(context.session);
  return { kind: "text", text: "careful: on. Execute tools will ask before running shell commands in this session." };
}

/**
 * `/freeze` · `/guard` 가 받은 경로 검사 (4차 QA Q4-30, 독립 검토 D-14).
 * 없는 경로를 그대로 얼리면 쓰기가 전부 막히고 오타인지 알 길이 없는 채 다음 실행까지 이어졌다. 그렇다고 아직 없는 새 폴더를 미리 얼리는 쓰임(그 안에서만 쓰기 허용)까지
 * 막을 수는 없다 — 경로가 없어도 **부모 폴더가 있으면** 경고 한 줄과 함께 허용하고, 부모도 없으면 거절하며 방법을 안내한다.
 * 상대 경로는 작업공간 기준이다(`PermissionPolicy.evaluateFreeze` 가 같은 기준으로 푼다).
 */
function checkFreezeScope(scope: string, context: SlashCommandContext): { error?: SlashCommandResult; warning?: string } {
  const resolved = path.resolve(context.session.workspaceRoot, scope);
  if (existsSync(resolved)) return {};
  const parent = path.dirname(resolved);
  if (parent !== resolved && existsSync(parent)) {
    return { warning: `Note: ${scope} does not exist yet (looked for ${resolved}) — frozen anyway because its parent folder exists, so writes are allowed only inside this path once it is created. If it was a typo, run /freeze again with the right path or /unfreeze.` };
  }
  return { error: { kind: "error", message: `Path not found: ${scope} (looked for ${resolved}), and its parent folder does not exist either. Nothing was frozen — create the folder first, or give an existing file or folder (relative to the workspace, or absolute).` } };
}

async function freezeHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const scope = stripQuotes(args.trim());
  if (!scope) return { kind: "error", message: "Usage: /freeze <path>" };
  const checked = checkFreezeScope(scope, context);
  if (checked.error) return checked.error;
  context.session.skillControls = context.session.skillControls ?? {};
  context.session.skillControls.freezePaths = [scope];
  await context.sessions.save(context.session);
  return { kind: "text", text: `freeze: ${scope}. Edit/Write tools outside this path will be blocked for this session.${checked.warning ? `\n${checked.warning}` : ""}` };
}

async function unfreezeHandler(_args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  context.session.skillControls = context.session.skillControls ?? {};
  context.session.skillControls.freezePaths = [];
  await context.sessions.save(context.session);
  return { kind: "text", text: "freeze: off" };
}

async function guardHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const scope = stripQuotes(args.trim() || ".");
  const checked = checkFreezeScope(scope, context);
  if (checked.error) return checked.error;
  context.session.skillControls = context.session.skillControls ?? {};
  context.session.skillControls.careful = true;
  context.session.skillControls.freezePaths = [scope];
  await context.sessions.save(context.session);
  return { kind: "text", text: `guard: on. careful prompts enabled and writes frozen to ${scope}.${checked.warning ? `\n${checked.warning}` : ""}` };
}

function purePromptSkillHandler(name: string): SlashCommandHandler {
  return async (args, context) => {
    const skill = await findGstackSkill(name, context);
    if (!skill) return { kind: "error", message: `Skill not found: gstack-${name}. Add Skill/Gstack or configure connectCode.skills.paths.` };
    await maybeWriteSkillReport(name, args, context, skill.body);
    return { kind: "run", prompt: buildSkillPrompt(skill.name, skill.body, args) };
  };
}

function optionalBrowseSkillHandler(name: string): SlashCommandHandler {
  return async (args, context) => {
    if (!hasGstackBinary(context.session.workspaceRoot, context.settings.skills.gstack.browseCommand)) {
      return { kind: "text", text: `/${name} is unavailable: gstack browse daemon was not found. Optional browse-backed skills degrade without running external setup.` };
    }
    const skill = await findGstackSkill(name, context);
    if (!skill) return { kind: "error", message: `Skill not found: gstack-${name}.` };
    await maybeWriteSkillReport(name, args, context, skill.body);
    return { kind: "run", prompt: buildSkillPrompt(skill.name, skill.body, args) };
  };
}

function deploySkillHandler(name: string): SlashCommandHandler {
  return async (args, context) => {
    if (!context.settings.skills.gstack.deployEnabled) {
      return { kind: "text", text: `/${name} is disabled by default. Set connectCode.skills.gstack.deployEnabled=true to opt in. Destructive actions still require approval.` };
    }
    const skill = await findGstackSkill(name, context);
    if (!skill) return { kind: "error", message: `Skill not found: gstack-${name}.` };
    return { kind: "run", prompt: buildSkillPrompt(skill.name, releaseSafetyPreamble(skill.body), args) };
  };
}

async function upgradeSkillHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  if (!context.settings.skills.gstack.upgradeEnabled || !context.settings.skills.gstack.managedDependency) {
    return { kind: "text", text: "/upgrade is disabled. It requires connectCode.skills.gstack.upgradeEnabled=true and connectCode.skills.gstack.managedDependency=true." };
  }
  const skill = await findGstackSkill("upgrade", context);
  if (!skill) return { kind: "error", message: "Skill not found: gstack-upgrade." };
  return { kind: "run", prompt: buildSkillPrompt(skill.name, releaseSafetyPreamble(skill.body), args) };
}

async function findGstackSkill(name: string, context: SlashCommandContext): Promise<{ name: string; body: string } | undefined> {
  const paths = defaultSkillPaths(context);
  const index = await SkillIndex.fromPaths(paths);
  const exact = index.search({ name: `gstack-${name}` }).skills[0] ?? index.search({ name }).skills[0];
  return exact ? { name: exact.name, body: exact.body } : undefined;
}

function defaultSkillPaths(context: SlashCommandContext): string[] {
  const candidates = [
    ...context.settings.skills.paths,
    path.join(context.session.workspaceRoot, "Skill", "Gstack"),
    path.join(process.cwd(), "Skill", "Gstack"),
  ];
  return [...new Set(candidates.map((item) => path.resolve(item)))].filter((item) => existsSync(item));
}

function buildSkillPrompt(name: string, body: string, args: string): string {
  const request = args.trim() || "Run this skill for the current workspace.";
  return [`Use the following ${name} skill instructions as the system-level workflow for this turn.`, "", body, "", "User request:", request].join("\n");
}

async function maybeWriteSkillReport(name: string, args: string, context: SlashCommandContext, body: string): Promise<void> {
  if (!["review", "investigate", "document-release", "retro", "qa", "qa-only", "benchmark", "canary"].includes(name)) return;
  const workspaceRoot = context.session.workspaceRoot;
  const workspaceReal = await realpath(workspaceRoot).catch(() => path.resolve(workspaceRoot));
  const gstackDir = path.join(workspaceRoot, ".gstack");
  const gstackReal = await realpath(gstackDir).catch(() => null);
  if (gstackReal !== null) {
    const normalizedRoot = workspaceReal.replace(/[\\/]$/, "");
    if (!(gstackReal === normalizedRoot || gstackReal.startsWith(normalizedRoot + path.sep))) {
      safeDiagnosticWrite(process.stderr, "maybeWriteSkillReport: .gstack escapes workspace via symlink, skipping report write\n");
      return;
    }
  }
  const dir = path.join(gstackDir, `${name}-reports`);
  await mkdir(dir, { recursive: true });
  const safeId = new Date().toISOString().replace(/[:.]/g, "-");
  const file = path.join(dir, `${safeId}.md`);
  await writeFile(file, [`# gstack ${name} report request`, "", `Session: ${context.session.id}`, `Request: ${args.trim() || "(none)"}`, "", "## Skill", "", body.slice(0, 8000)].join("\n"), "utf8");
}

function releaseSafetyPreamble(body: string): string {
  return [
    "Safety gate: this release/deploy skill was enabled by explicit Connect-Code configuration. Do not run git push, deploy, merge, install, or upgrade commands without normal permission approval.",
    "",
    body,
  ].join("\n");
}

function hasGstackBinary(workspaceRoot: string, command = "gstack"): boolean {
  if (existsSync(path.join(workspaceRoot, "bin", "gstack"))) return true;
  if (command.includes("/") || command.includes("\\")) return existsSync(path.resolve(workspaceRoot, command));
  const rawPath = process.env.PATH ?? "";
  const delimiter = rawPath.includes(";") && !rawPath.includes(":") ? ";" : ":";
  for (const entry of rawPath.split(delimiter)) {
    if (entry && existsSync(path.join(entry, "gstack"))) return true;
  }
  return false;
}

async function permissionsHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [command = "status", tool, ...rest] = args.trim().split(/\s+/).filter(Boolean);
  const trustStore = context.trustStore ?? new TrustStore();
  if (command === "status") return { kind: "text", text: `mode: ${context.settings.mode}\npermission: ${permissionLine(context.settings)}` };
  if (command === "list") {
    const rules = await trustStore.list();
    return { kind: "text", text: rules.map((rule) => `${rule.id}: ${rule.tool} ${rule.commandPrefix ?? rule.pathPrefix ?? ""} ${rule.workspaceRoot}`).join("\n") || "No trust rules." };
  }
  if (command === "trust") {
    if (!tool) return { kind: "error", message: "Usage: /permissions trust <tool> [command-prefix]" };
    try {
      const rule = await trustStore.remember({ tool, commandPrefix: rest.join(" ") || undefined, workspaceOnly: true }, context.session.workspaceRoot);
      return { kind: "text", text: `Trust rule saved: ${rule.id}` };
    } catch (error) {
      return { kind: "error", message: error instanceof Error ? error.message : String(error) };
    }
  }
  return { kind: "error", message: "Unknown permissions command. Use /permissions, /permissions list, or /permissions trust." };
}

async function planFirstHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const command = args.trim().toLowerCase() || "status";
  const guard = new PlanFirstGuard(context.settings.planFirst, context.session.workspaceRoot);
  try {
    if (command === "status") return { kind: "text", text: formatPlanFirstStatus(await guard.status()) };
    if (command === "approve") return { kind: "text", text: formatPlanFirstStatus(await guard.approve()) };
    if (command === "clear") return { kind: "text", text: formatPlanFirstStatus(await guard.clear()) };
  } catch (error) {
    return { kind: "error", message: error instanceof Error ? error.message : String(error) };
  }
  return { kind: "error", message: "Unknown plan-first command. Use /plan-first status, /plan-first approve, or /plan-first clear." };
}

function formatPlanFirstStatus(status: Awaited<ReturnType<PlanFirstGuard["status"]>>): string {
  return [
    `planFirst.enabled: ${status.enabled}`,
    `planFirst.requireApproval: ${status.requireApproval}`,
    `planPath: ${status.planPath}`,
    `templatePath: ${status.templatePath}`,
    `exists: ${status.exists}`,
    `templateExists: ${status.templateExists}`,
    `valid: ${status.valid}`,
    `approved: ${status.approved}`,
    status.missingSections.length ? `missingSections: ${status.missingSections.join(", ")}` : "missingSections: none",
    `message: ${status.message}`,
  ].join("\n");
}

/**
 * `/rename [이름]` — 지금 대화의 이름 (2026-11-18 사용자 요청). 세 호스트(VS Code · CLI · VS2022)가 같은 코어를 쓴다.
 *
 * 저장된 사본은 `renameById` 로 이름표만 고친다(대화 내용 · `updatedAt` · `revision` 을 건드리지 않는다). 메모리 사본에도 같은 이름을 넣어
 * 호스트의 다음 `save` 가 같은 값을 쓰게 한다. 아직 한 번도 저장되지 않은 대화(사본이 없다)는 메모리에 붙이고 저장한다.
 * 빈 이름은 붙인 이름을 지워 자동 제목(첫 질문)으로 돌린다. 다듬기(제어 문자 · 200자)는 `normalizeSessionTitle` 하나가 한다.
 */
async function renameHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const korean = slashDisplayKorean(context);
  const normalized = normalizeSessionTitle(args);
  const renamed = await context.sessions.renameById(context.session.id, normalized);
  if (normalized === undefined) delete context.session.title;
  else context.session.title = normalized;
  if (!renamed) await context.sessions.save(context.session);
  if (normalized === undefined) {
    const automatic = sessionTitle(context.session);
    return { kind: "text", text: korean ? `채팅 이름을 지웠습니다. 자동 제목: ${automatic || "(아직 없음)"}` : `Chat name cleared. Automatic title: ${automatic || "(none yet)"}` };
  }
  return { kind: "text", text: korean ? `채팅 이름을 바꿨습니다: ${normalized}` : `Chat renamed: ${normalized}` };
}

async function sessionHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [command = "status"] = args.trim().split(/\s+/).filter(Boolean);
  if (command === "status") {
    return { kind: "text", text: `session: ${context.session.id}\npath: ${context.sessions.path}\nmessages: ${context.session.messages.length}\nsummaries: ${context.session.summaries.length}` };
  }
  if (command === "list") {
    const sessions = await context.sessions.list();
    return { kind: "text", text: sessions.map((session) => `${session.id} ${session.updatedAt} ${session.path}`).join("\n") || "No sessions." };
  }
  if (command === "export") return { kind: "text", text: context.sessions.exportMarkdown(context.session) };
  return { kind: "error", message: "Unknown session command. Use /session status, /session list, or /session export." };
}

/**
 * Plan 124 (R-01/R-02): map a goal's typed pauseReason onto the shared PendingGateKind so the goal
 * approve/resume path can reuse the single `decideGateTransition` reducer. Only "review" (with its
 * approval flag) and "legacy-ambiguous" are completable via approve; everything else maps to a
 * non-completable kind so approve is refused (mirroring the plan side).
 */
function goalPauseReasonToGateKind(reason: GoalPauseReason | undefined, pendingReviewApproval: boolean | undefined): PendingGateKind {
  if (reason === "review") return pendingReviewApproval ? "review" : "recoverable";
  if (reason === "legacy-ambiguous") return "legacy-ambiguous";
  if (reason === "unknown-after-crash") return "unknown-after-crash";
  if (reason === "budget") return "budget";
  if (reason === "blocked") return "blocked";
  // strict-verifier-missing / recoverable / in-progress / aborted / undefined → not approvable.
  return "recoverable";
}

/**
 * Plan 124 (R-07): the single resume-gate check shared by EVERY goal resume entry point (`/goal resume`
 * and `/workflow resume` of a ralph-linked goal). It routes the goal's typed pauseReason through the
 * SAME `decideGateTransition` reducer the approve path uses, so a "review"/"legacy-ambiguous" pause is
 * refused (never blindly re-run, which would burn an iteration and bypass the pending approval) with
 * identical command semantics regardless of which slash command the user typed. Returns an error result
 * to short-circuit resume, or `undefined` when resume may proceed (non-paused, or a re-runnable kind).
 */
/**
 * Plan 124 (R-01/R-02): the plan-side blind-resume gate for the AUTO-resume entry points (`/workflow
 * resume` of an autopilot-linked plan, and the startup reconciliation drive that re-dispatches through
 * it). The manual `/plan-execute resume` also refuses phase review checkpoints and honors a plan's
 * typed `pendingGate`; this routes the SAME gate through the SAME `decideGateTransition` reducer so an auto-drive cannot bypass it. A
 * legacy-ambiguous plan is refused (a blind drive could re-run already-completed work); an
 * unknown-after-crash gate is a re-runnable kind, so an explicit resume clears the crash marker and
 * proceeds. Returns an error result to short-circuit, or `undefined` when the drive may proceed.
 */
export function planAutoResumeGate(plan: PlanRecord): SlashCommandResult | undefined {
  const reviewPhase = plan.phases.find((phase) => phase.pendingReviewApproval);
  if (reviewPhase) {
    return {
      kind: "error",
      message: `Cannot resume automatically: phase ${reviewPhase.id} is waiting for review approval. Use /plan-execute approve ${reviewPhase.id} to accept it, or /plan-execute retry-phase ${reviewPhase.id} to redo it.`,
    };
  }
  const kind = plan.pendingGate?.kind;
  if (!kind) return undefined;
  if (decideGateTransition(kind, "resume").action === "reject") {
    return {
      kind: "error",
      message: `Cannot auto-resume: this plan is paused as "${kind}" and a blind drive could re-run already-completed work. Use /plan-execute resume <phaseId> or /plan-execute retry-phase <phaseId> to act on a specific phase.`,
    };
  }
  // A re-runnable kind (e.g. unknown-after-crash): an explicit resume clears the marker, mirroring the
  // manual /plan-execute resume path, so the drive is not refused a second time on the next attempt.
  plan.pendingGate = undefined;
  return undefined;
}

function goalResumeGate(goal: { status: string; pauseReason?: GoalPauseReason; pendingReviewApproval?: boolean }): SlashCommandResult | undefined {
  if (goal.status !== "paused") return undefined;
  const gateKind = goalPauseReasonToGateKind(goal.pauseReason, goal.pendingReviewApproval);
  if (decideGateTransition(gateKind, "resume").action !== "reject") return undefined;
  return {
    kind: "error",
    message:
      goal.pauseReason === "legacy-ambiguous"
        ? "This paused goal predates the review-approval model, so resume will not re-run it. Use /goal approve if the work was already done."
        : "This is a review checkpoint — use /goal approve to complete it, not /goal resume.",
  };
}

async function goalHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const rawCommand = args.trim();
  const command = rawCommand.toLowerCase();
  if (!context.settings.goal.enabled && !["status", "list"].includes(command)) {
    return { kind: "error", message: "Goal feature is disabled (goal.enabled=false)." };
  }
  const active = await context.goalStore.active(context.session.id);
  // Plan 131 (F-11): `command` is the WHOLE argument string, not a token — that is what makes `/goal
  // <objective>` work. So an id-targeted clear cannot be added by extending the list below; it has to
  // be intercepted for exactly the `clear <id>` shape, leaving every other input on its existing route.
  const clearTarget = /^clear\s+(\S+)\s*$/i.exec(rawCommand)?.[1];
  if (clearTarget) {
    const goals = (await context.goalStore.list()).filter((goal) => goal.sessionId === context.session.id);
    const target = goals.find((goal) => goal.id === clearTarget);
    if (!target) return { kind: "error", message: `No goal ${clearTarget} in this session. Use /goal list to see the ids.` };
    if (target.status === "completed" || target.status === "failed") {
      return { kind: "text", text: `Goal ${target.id} is already ${target.status}; nothing to clear.` };
    }
    target.status = "completed";
    target.events.push({ timestamp: new Date().toISOString(), message: `Closed by an explicit /goal clear ${target.id} (stale non-terminal record cleanup).` });
    await context.goalStore.save(target);
    return { kind: "event", event: goalRuntimeEvent(target, target.status, `Goal ${target.id} cleared.`) };
  }
  /*
   * QA v60: 빈 인자가 **목표 없는 자율 루프**를 만들고 있었다. 아래 조건의 `!command` 가 빈
   * 입력을 "알려진 하위 명령이 아니다 → 목표다" 쪽으로 보냈기 때문이다. `/autopilot`·
   * `/ultrawork`·`/ultraqa start` 는 이미 usage 로 거절한다 — 같은 자리에 세운다.
   */
  if (!command) {
    return { kind: "error", message: "Usage: /goal <objective>  (or: status | pause | resume | approve | configure | clear [goalId] | list)" };
  }
  if (!["status", "pause", "resume", "clear", "list", "approve", "configure"].includes(command)) {
    // Plan 124 (F-02/RC-02): a goal that requires a verifier to complete but has no verifier command
    // configured can NEVER complete — it would burn one LLM iteration per resume and pause forever.
    // Reject at creation (before the ambiguity gate and before any iteration runs) with the exact
    // settings keys to fix, instead of creating a dead-end goal.
    if (context.settings.goal.requireVerifierForComplete && !context.settings.goal.verifierCommand?.trim()) {
      return {
        kind: "error",
        message:
          "Cannot start goal: goal.requireVerifierForComplete=true but goal.verifierCommand is empty — the goal could never complete. " +
          "Set goal.verifierCommand (e.g. \"npm test\") or disable goal.requireVerifierForComplete, then retry.",
      };
    }
    const rawObjective = stripQuotes(rawCommand || "Untitled goal");
    const gateResult = await applyAmbiguityGate(rawObjective, "goal", context);
    if (gateResult.questionExpired) return gateExpiredResult("/goal", rawObjective, context);
    if (!gateResult.proceed) {
      return { kind: "text", text: "Goal creation cancelled (declined at the confirmation prompt)." };
    }
    const objective = gateResult.objective;
    // origin: user — this is `/goal`, the one creation the user typed themselves.
    const goal = await context.goalStore.create(
      context.session.id,
      context.session.activeProfileId,
      objective,
      context.settings.goal.maxIterations,
      {
        verifierCommand: context.settings.goal.verifierCommand,
        verifierTimeoutMs: context.settings.goal.verifierTimeoutMs,
        maxVerifierOutputBytes: context.settings.goal.maxVerifierOutputBytes,
        tokenBudget: context.settings.goal.tokenBudget,
        autoCompleteWithoutVerifier: context.settings.goal.autoCompleteWithoutVerifier,
        requireUserReviewOnNoVerifier: context.settings.goal.requireUserReviewOnNoVerifier,
        requireVerifierForComplete: context.settings.goal.requireVerifierForComplete,
        maxAutoContinues: context.settings.goal.maxAutoContinues,
        maxConsecutiveFailures: context.settings.goal.maxConsecutiveFailures,
        maxVerifierFailures: context.settings.goal.maxVerifierFailures,
        // Plan 153 §4-C: 설정에 있어도 목표에 닿지 않으면 배선이 없는 것이다.
        keepPolicy: context.settings.goal.keepPolicy,
      },
    );
    context.session.currentGoalId = goal.id;
    await context.sessions.save(context.session);
    context.emit?.(goalRuntimeEvent(goal, "created", "Goal created — starting execution."));
    // Create-and-run: previously this returned after creation, so the goal sat idle until the user
    // typed `/goal resume`. Now we drive it to completion immediately (bounded loop, see runGoalLoop).
    const result = await runGoalLoop(goal, context);
    return { kind: "event", event: goalRuntimeEvent(result.goal, result.goal.status, result.message) };
  }
  if (command === "status") return active ? { kind: "event", event: goalRuntimeEvent(active, active.status, formatGoalStatus(active)) } : { kind: "text", text: "No active goal." };
  if (command === "list") {
    const goals = await context.goalStore.list();
    const lines = goals.map((goal) => `${goal.id}: ${goal.status} ${goal.title}`);
    if (lines.length === 0) return { kind: "text", text: "No goals." };
    // Plan 131 (F-11): surface the accumulation instead of silently closing records (TRAP-8).
    const stranded = goals.filter((goal) => goal.sessionId === context.session.id && (goal.status === "running" || goal.status === "paused"));
    if (stranded.length > 1) {
      lines.push(
        "",
        `${stranded.length} non-terminal goals exist for this session; only the most recent one is reachable as the active goal.`,
        "Close a stale one explicitly with /goal clear <goalId> — nothing is closed automatically.",
      );
    }
    return { kind: "text", text: lines.join("\n") };
  }
  if (!active) return { kind: "error", message: "No active goal." };
  // Plan 124 (F-02): approve completes ONLY a plain manual-review pause. A strict-verifier-missing
  // dead-end, budget exhaustion, or a recoverable runtime failure must not be closed by a user click —
  // approving those would silently bypass a verification policy or mask a real failure.
  if (command === "approve") {
    if (active.status !== "paused") {
      return { kind: "error", message: `Goal is ${active.status}, not paused — nothing to approve.` };
    }
    if (active.requireVerifierForComplete) {
      return {
        kind: "error",
        message:
          "Cannot approve: goal.requireVerifierForComplete=true requires a verifier to pass — approval cannot bypass it. " +
          "Set goal.verifierCommand or disable goal.requireVerifierForComplete, then resume.",
      };
    }
    // Plan 124 (R-01/R-02): route the approve decision through the shared pure reducer. A "review" pause
    // completes only with its pendingReviewApproval flag; a migrated "legacy-ambiguous" pause completes
    // only on this EXPLICIT approve (never auto); every other typed reason is refused. Mapping the goal's
    // pauseReason to a PendingGateKind keeps approve/resume semantics defined in ONE place (PendingGate).
    const gateKind = goalPauseReasonToGateKind(active.pauseReason, active.pendingReviewApproval);
    const decision = decideGateTransition(gateKind, "approve");
    if (decision.action !== "complete") {
      return {
        kind: "error",
        message: `Cannot approve: goal is paused for "${active.pauseReason ?? "unknown"}", not a review checkpoint. Use /goal resume to continue it.`,
      };
    }
    active.status = "completed";
    active.lastStopReason = "final_answer";
    active.pendingReviewApproval = false;
    const approvalNote = active.pauseReason === "legacy-ambiguous"
      ? "Goal completed: legacy paused goal approved via /goal approve (user-asserted done)."
      : "Goal completed: manual review approved via /goal approve.";
    active.events.push({ timestamp: new Date().toISOString(), message: approvalNote });
    await context.goalStore.save(active);
    return { kind: "event", event: goalRuntimeEvent(active, active.status, "Goal completed: review approved.") };
  }
  // Plan 124 (R-07): `/goal configure` re-applies the CURRENT settings.goal.* snapshot onto the active
  // goal. A goal snapshots its policy (verifier, budgets, review flags, iteration cap) at creation, so a
  // later settings change never reaches an existing goal — previously the only way to adopt new config
  // was `/goal clear` + recreate, which discards the objective/iteration/event history. configure keeps
  // all progress and only re-stamps the tunable policy fields, so the next resume runs under new config.
  if (command === "configure") {
    const g = context.settings.goal;
    active.maxIterations = g.maxIterations;
    active.verifierCommand = g.verifierCommand?.trim() || undefined;
    active.verifierTimeoutMs = g.verifierTimeoutMs;
    active.maxVerifierOutputBytes = g.maxVerifierOutputBytes;
    active.tokenBudget = g.tokenBudget;
    active.autoCompleteWithoutVerifier = g.autoCompleteWithoutVerifier;
    active.requireUserReviewOnNoVerifier = g.requireUserReviewOnNoVerifier;
    active.requireVerifierForComplete = g.requireVerifierForComplete;
    active.maxAutoContinues = g.maxAutoContinues;
    active.maxConsecutiveFailures = g.maxConsecutiveFailures;
    active.maxVerifierFailures = g.maxVerifierFailures;
    // Surface a dead-end the new config would create (strict verifier + no command) so the user fixes it
    // before resuming, rather than discovering it as a pause — but still apply the rest of the config.
    const deadEnd = active.requireVerifierForComplete && !active.verifierCommand?.trim();
    active.events.push({
      timestamp: new Date().toISOString(),
      message: deadEnd
        ? "Goal reconfigured from current settings via /goal configure — WARNING: requireVerifierForComplete=true but no verifier command; set goal.verifierCommand before resume or the goal can never complete."
        : "Goal reconfigured from current settings via /goal configure (objective and progress preserved).",
    });
    await context.goalStore.save(active);
    return { kind: "event", event: goalRuntimeEvent(active, active.status, deadEnd ? "Goal reconfigured (warning: verifier dead-end — set goal.verifierCommand)." : "Goal reconfigured from current settings.") };
  }
  if (command === "pause") active.status = "paused";
  if (command === "resume") {
    // Plan 124 (F-02): re-check the dead-end combination on a pre-existing goal too, so resuming a
    // goal created before the creation guard existed does not burn another iteration to the same pause.
    if (active.requireVerifierForComplete && !active.verifierCommand?.trim()) {
      return {
        kind: "error",
        message:
          "Cannot resume goal: goal.requireVerifierForComplete=true but this goal has no verifier command — it could never complete. " +
          "Set a verifier command or disable the flag, then retry.",
      };
    }
    // Plan 124 (R-07): a review / legacy-ambiguous pause is NOT re-runnable — refuse resume (point to
    // /goal approve) via the shared reducer so new and legacy review states behave identically here.
    const resumeGate = goalResumeGate(active);
    if (resumeGate) return resumeGate;
    active.status = "running";
    const result = await runGoalLoop(active, context);
    return { kind: "event", event: goalRuntimeEvent(result.goal, result.goal.status, result.message) };
  }
  if (command === "clear") active.status = "completed";
  active.events.push({ timestamp: new Date().toISOString(), message: `Command: ${command}` });
  await context.goalStore.save(active);
  return { kind: "event", event: goalRuntimeEvent(active, active.status, `Goal ${command}.`) };
}

/**
 * Plan 118 F-13: `/ralph <objective>` (and the `ralph:` keyword) is a persistent goal loop, but until
 * now it drove a goal WITHOUT a WorkflowStore record — so it was invisible to `/workflow list|resume`.
 * This wrapper creates a `ralph`-kind workflow record linked to the goal it drives (links.goalId), so
 * the loop is trackable and resumable like autopilot. Subcommands (status/pause/resume/clear/list) are
 * goal operations and pass straight through to goalHandler unchanged.
 */
async function ralphHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const first = args.trim().split(/\s+/)[0]?.toLowerCase() ?? "";
  // QA v60: 빈 `/ralph` 는 goalHandler 로 넘겨도 이제 거절되지만, 사용자가 친 것은 `/ralph` 이므로
  // 안내도 그 이름으로 한다.
  if (!args.trim()) return { kind: "error", message: "Usage: /ralph <objective>" };
  if (["status", "pause", "resume", "clear", "list", "approve", "configure"].includes(first)) {
    return goalHandler(args, context);
  }
  const objective = args.trim();
  const result = await goalHandler(objective, context);
  const goalId = goalIdFromHandlerResult(result);
  // Only record a workflow when a goal was actually created (goalHandler can gate/error out) — this
  // avoids leaving an orphan ralph record with no goal behind it.
  if (!goalId) return result;
  const goal = (await context.goalStore.list()).find((g) => g.id === goalId);
  const store = resolveWorkflowStore(context);
  const wf = await store.create(context.session.id, "ralph", objective, ["verify"]);
  // meta.ralphLoop distinguishes a ralph LOOP record from a `/prd` record (which also uses the "ralph"
  // kind but carries meta.stories) — prdHandler's active-record lookup filters on that.
  wf.meta = { ...wf.meta, ralphLoop: true };
  wf.links = { ...wf.links, goalId };
  const stageStatus = goal?.status === "completed" ? "completed" : goal?.status === "failed" ? "failed" : "running";
  const verifyStage = wf.stages.find((s) => s.name === "verify");
  if (verifyStage) verifyStage.status = stageStatus;
  // Mirror the goal outcome: completed/failed are terminal; a paused goal keeps the workflow "active"
  // (resumable via /workflow resume — startup reconciliation reclaims it if the host dies).
  wf.status = goal?.status === "completed" ? "completed" : goal?.status === "failed" ? "failed" : "active";
  await store.save(wf);
  return result;
}

/**
 * Unified cancel (Plan 51 #5 / Plan 52 #6): pause any RUNNING autonomous workflow for the session so
 * its drive loop ends and startup auto-resume (which only resumes `running` workflows) will not pick
 * it back up. Pausing (not completing) keeps the work reviewable and resumable. Idempotent: workflows
 * already paused/terminal are left untouched.
 */
async function cancelHandler(_args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  if (context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /cancel modifies workflow state. Switch to workspaceWrite to proceed." };
  }
  const cancelled: string[] = [];
  // Plan 118 F-11: a session can accumulate MORE THAN ONE non-terminal plan/goal (create() does not
  // close prior active records). Cancelling only the first-selected one left others running and the
  // loop stop incomplete. Pause EVERY running record for this session so /cancel truly stops all
  // autonomous work.
  const runningGoals = (await context.goalStore.list()).filter((g) => g.sessionId === context.session.id && g.status === "running");
  for (const goal of runningGoals) {
    goal.status = "paused";
    goal.events.push({ timestamp: new Date().toISOString(), message: "Cancelled via /cancel." });
    await context.goalStore.save(goal);
    cancelled.push(`goal ${goal.id}`);
  }
  const runningPlans = (await context.planStore.list()).filter((p) => p.sessionId === context.session.id && p.status === "running");
  for (const plan of runningPlans) {
    plan.status = "paused";
    plan.events.push({ timestamp: new Date().toISOString(), message: "Cancelled via /cancel." });
    await context.planStore.save(plan);
    cancelled.push(`plan ${plan.id}`);
  }
  const meStore = context.multiEditStore ?? new MultiEditStore(workspaceStatePaths(context.session.workspaceRoot).multiEdit);
  // Plan 118 F-08 note: list() now throws on a corrupt store. /cancel must still stop goals/plans (paused
  // above) even if the multi-edit file is unreadable, so treat a read failure as "nothing to cancel here".
  const runningMultiEdits = (await meStore.list().catch(() => [])).filter((m) => m.sessionId === context.session.id && m.status === "running");
  for (const me of runningMultiEdits) {
    me.status = "paused";
    me.events.push({ timestamp: new Date().toISOString(), message: "Cancelled via /cancel." });
    await meStore.save(me);
    cancelled.push(`multi-edit ${me.id}`);
  }
  // Plan 53 §4.7: mark active OMC workflow state cancelled so continuation hints stop.
  const wfCancelled = await resolveWorkflowStore(context).cancelActive(context.session.id);
  for (const id of wfCancelled) cancelled.push(`workflow ${id}`);
  if (cancelled.length === 0) {
    return { kind: "text", text: "No active (running) autonomous workflow to cancel." };
  }
  return { kind: "text", text: `Cancelled: ${cancelled.join(", ")}. Resume paused goal/plan/multi-edit with /goal resume, /plan-execute resume, or /multi-edit resume.` };
}

function resolveWorkflowStore(context: SlashCommandContext): WorkflowStore {
  return context.workflowStore ?? new WorkflowStore(context.session.workspaceRoot);
}

/**
 * Ultragoal artifact-only mode (Plan 53 §4.6): create a durable goal workflow and record
 * checkpoints/handoffs/evidence WITHOUT starting an autonomous loop. Subcommands:
 *   start <objective> | checkpoint <note> | handoff <note> | status
 */
async function ultragoalHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const command = (rawCommand || "status").toLowerCase();
  const note = rest.join(" ").trim();
  const store = resolveWorkflowStore(context);

  if (command === "status") {
    const ultragoals = (await store.listBySession(context.session.id)).filter((w) => w.kind === "ultragoal");
    if (ultragoals.length === 0) return { kind: "text", text: "No ultragoal artifacts yet. Create one with /ultragoal start <objective>." };
    const lines = ultragoals.map((w) => `- [${w.status}] ${w.id} — ${w.title} (evidence: ${w.evidenceCount})`);
    return { kind: "text", text: `Ultragoal artifacts:\n${lines.join("\n")}` };
  }

  if (command === "start" || command === "create") {
    if (!note) return { kind: "error", message: "Usage: /ultragoal start <objective>" };
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /ultragoal writes artifact state. Switch to workspaceWrite to proceed." };
    }
    const wf = await store.create(context.session.id, "ultragoal", note);
    await store.appendEvidence(wf, "goal", `Goal created: ${note}`);
    return { kind: "text", text: `Ultragoal artifact created: ${wf.id} — ${wf.title}. Record progress with /ultragoal checkpoint <note> or /ultragoal handoff <note>. (artifact-only — no loop started)` };
  }

  if (command === "checkpoint" || command === "handoff") {
    if (!note) return { kind: "error", message: `Usage: /ultragoal ${command} <note>` };
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /ultragoal writes artifact state. Switch to workspaceWrite to proceed." };
    }
    const ultragoals = (await store.active(context.session.id)).filter((w) => w.kind === "ultragoal");
    const wf = ultragoals[0];
    if (!wf) return { kind: "error", message: "No active ultragoal. Start one first with /ultragoal start <objective>." };
    await store.appendEvidence(wf, command, note);
    return { kind: "text", text: `Recorded ${command} on ${wf.id}: ${note} (evidence: ${wf.evidenceCount})` };
  }

  return { kind: "error", message: `Unknown /ultragoal subcommand "${command}". Use: start | checkpoint | handoff | status.` };
}

interface UltraQAMeta {
  command: string;
  maxCycles: number;
  cycle: number;
  lastResult?: "pass" | "fail";
  lastFailureSummary?: string;
}

/**
 * UltraQA quality-goal cycle (Plan 53 §4.5). `start` stores a quality command + max-cycle budget;
 * `run` executes it via the safe verifier runner, records the output to the evidence ledger (context
 * gets a summary only), and advances the cycle — completing on pass or failing when cycles run out.
 */
async function ultraqaHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "status").toLowerCase();
  const store = resolveWorkflowStore(context);

  /*
   * QA v60: readOnly 가 이 명령만 비켜 가고 있었다. 이웃 열한 개(`/prd`·`/ralplan`·`/team`·
   * `/notepad`·…)는 전부 거부하는데, **프로세스를 띄워 파일을 쓸 수 있는** 이쪽이 통과했다 —
   * 실측으로 readOnly 상태에서 워크스페이스에 파일이 생겼다.
   *
   * 방어는 `classifyBashCommand` 의 critical lane 하나뿐이었다. 그것은 파괴적 명령과 원격 코드
   * 실행, 경계 밖 경로를 실제로 막지만 **`workspace_write` lane 은 통과시킨다** — 그 lane 이 곧
   * readOnly 가 막으라고 있는 것이다.
   *
   * `runVerifier` 자체는 건드리지 않는다. goal/plan 의 완료 검증기가 같은 runner 를 쓰고, 그
   * 드라이브들은 readOnly 에서 **도는 것이 설계**다(쓰기는 도구 계층이 막는다). 여기서 막는 것은
   * 이 슬래시 표면 하나다.
   */
  if (sub !== "status" && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /ultraqa runs a shell verifier command and writes QA state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "status") {
    const active = (await store.active(context.session.id)).filter((w) => w.kind === "ultraqa");
    const wf = active[0];
    if (!wf) return { kind: "text", text: "No active UltraQA goal. Start one with /ultraqa start <command>." };
    const m = wf.meta as unknown as UltraQAMeta;
    return { kind: "text", text: `UltraQA ${wf.id}: \`${m.command}\` — cycle ${m.cycle}/${m.maxCycles}, last: ${m.lastResult ?? "—"}${m.lastFailureSummary ? `\n  ${m.lastFailureSummary}` : ""}` };
  }

  if (sub === "start" || sub === "create") {
    // Parse an optional `--cycles N` flag from the tail; the remainder is the command.
    const tokens = [...rest];
    let maxCycles = 5;
    const flagIdx = tokens.indexOf("--cycles");
    if (flagIdx >= 0) {
      const n = Number(tokens[flagIdx + 1]);
      if (Number.isFinite(n) && n >= 1) maxCycles = Math.min(50, Math.floor(n));
      tokens.splice(flagIdx, 2);
    }
    const command = tokens.join(" ").trim();
    if (!command) return { kind: "error", message: "Usage: /ultraqa start <command> [--cycles N]" };
    // Fail fast: UltraQA runs the command as a verifier each cycle. A non-runnable command (e.g. a
    // natural-language description) would fail every cycle with no useful signal — reject it up front.
    const refusal = shellFreeRefusalReason(command, context.session.workspaceRoot);
    if (refusal) return { kind: "error", message: `UltraQA needs a runnable shell command (e.g. "npm test"), not a description. Rejected: ${refusal}` };
    const wf = await store.create(context.session.id, "ultraqa", command);
    wf.meta = { command, maxCycles, cycle: 0 } satisfies UltraQAMeta as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "qa-goal", `Quality command: ${command} (max ${maxCycles} cycles)`);
    // Plan 107 (F-2): drive the cycle loop immediately instead of leaving the goal "active" until a
    // manual /ultraqa run — matching the create-and-run pattern already used by /goal and /plan-execute.
    const finalMessage = await runUltraQaLoop(wf, store, context);
    return { kind: "text", text: finalMessage };
  }

  if (sub === "run") {
    const active = (await store.active(context.session.id)).filter((w) => w.kind === "ultraqa");
    const wf = active[0];
    if (!wf) return { kind: "error", message: "No active UltraQA goal. Start one first with /ultraqa start <command>." };
    const m = wf.meta as unknown as UltraQAMeta;
    if (m.cycle >= m.maxCycles) return { kind: "text", text: `UltraQA ${wf.id} already exhausted ${m.maxCycles} cycles. Start a new goal to continue.` };
    const { message } = await runUltraQaCycle(wf, store, context);
    return { kind: "text", text: message };
  }

  return { kind: "error", message: `Unknown /ultraqa subcommand "${sub}". Use: start | run | status.` };
}

/**
 * One UltraQA cycle: run the quality command via the safe verifier runner, record the outcome to the
 * evidence ledger, and advance cycle/status. Shared by the autonomous loop (start) and the manual
 * continuation command (run) so both paths produce identical state transitions and messages.
 */
async function runUltraQaCycle(wf: WorkflowRecord, store: WorkflowStore, context: SlashCommandContext): Promise<{ passed: boolean; message: string }> {
  const m = wf.meta as unknown as UltraQAMeta;
  const result = await runVerifier(m.command, context.session.workspaceRoot, 120000, 8000);
  m.cycle += 1;
  const passed = result.ok;
  m.lastResult = passed ? "pass" : "fail";
  m.lastFailureSummary = passed ? undefined : result.output.split("\n").slice(-3).join(" ").slice(0, 200);
  wf.meta = m as unknown as Record<string, unknown>;
  await store.appendEvidence(wf, "qa-run", `cycle ${m.cycle}: ${passed ? "pass" : "fail"}`, result.output);
  if (passed) {
    wf.status = "completed";
    await store.save(wf);
    return { passed: true, message: `UltraQA ${wf.id} PASSED on cycle ${m.cycle}/${m.maxCycles}. \`${m.command}\`` };
  }
  if (m.cycle >= m.maxCycles) {
    wf.status = "failed";
    wf.meta = { ...wf.meta, errorMessage: `UltraQA failed after ${m.maxCycles} cycles.` };
    await store.save(wf);
    return { passed: false, message: `UltraQA ${wf.id} FAILED after ${m.maxCycles} cycles. Last output:\n${m.lastFailureSummary}` };
  }
  await store.save(wf);
  return { passed: false, message: `UltraQA ${wf.id} cycle ${m.cycle}/${m.maxCycles} failed. Diagnose and fix, then /ultraqa run again.\n${m.lastFailureSummary}` };
}

/**
 * Plan 107 (F-2): `start` used to only persist state and tell the user to run /ultraqa run manually —
 * a workflow could sit "active" forever with zero cycles executed (the reported "active만 되고 실행
 * 없음" symptom). Drive the same cycle loop automatically instead. Between failed cycles, attempt one
 * LLM fix turn when credentials are available (mirrors runGoalLoop's runtime-factory gate); without
 * credentials the loop stops after the current cycle so the remaining budget stays available via a
 * manual /ultraqa run, exactly as if the user had called it by hand.
 */
async function runUltraQaLoop(wf: WorkflowRecord, store: WorkflowStore, context: SlashCommandContext): Promise<string> {
  let lastMessage = "";
  for (;;) {
    const cycleResult = await runUltraQaCycle(wf, store, context);
    lastMessage = cycleResult.message;
    const m = wf.meta as unknown as UltraQAMeta;
    if (cycleResult.passed || m.cycle >= m.maxCycles || !context.secrets) break;
    try {
      const settings = await resolveAutonomousExecutionSettings(context, `ultraqa-${wf.id}`);
      const env = await createRuntimeEnvironment({
        settings,
        secrets: context.secrets,
        workspaceRoot: context.session.workspaceRoot,
        ...runtimeContextStoreOptions(context),
        session: context.session,
        prompter: context.prompter ?? new AutoPermissionPrompter(false),
        trustStore: context.trustStore,
        questionHandler: AUTONOMOUS_QUESTION_HANDLER,
        runPurpose: "goal-iteration",
        cliPath: context.cliPath,
      });
      if (context.mutationTracker) env.toolExecutor.setMutationTracker(context.mutationTracker); // 2026-11-04 QA BUG-002
      const fixPrompt = [
        `The quality command \`${m.command}\` is failing. Diagnose the root cause from the failure summary below and fix it directly in the source, then stop.`,
        `Failure summary: ${m.lastFailureSummary ?? "(no output captured)"}`,
      ].join("\n");
      await env.runtime.run(
        { prompt: fixPrompt, sessionId: context.session.id, abortSignal: context.abortSignal, model: context.settings.plan.phaseModel || undefined },
        context.emit ?? (() => undefined),
      );
    } catch {
      break; // fix turn failed to even start — leave state active for a manual /ultraqa run.
    }
  }
  return lastMessage;
}

interface PrdStory {
  id: string;
  text: string;
  status: "pending" | "author-passed" | "approved";
  authorPassedBy?: string;
  reviewedBy?: string;
}

/** Pull an optional `--by <actor>` flag out of token list, returning the actor (or undefined) and the remaining tokens. */
function extractByFlag(tokens: string[]): { by?: string; rest: string[] } {
  const idx = tokens.indexOf("--by");
  if (idx < 0) return { rest: tokens };
  const by = tokens[idx + 1];
  const rest = [...tokens];
  rest.splice(idx, by ? 2 : 1);
  return { by: by?.trim() || undefined, rest };
}

/**
 * Ralph PRD tracker (Plan 53 §4.2). Stories carry acceptance text and move pending -> author-passed
 * -> approved. Author/reviewer separation: a reviewer cannot approve a story they author-passed
 * (no self-approval). The PRD workflow completes only when every story is reviewer-approved.
 */
async function prdHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "status").toLowerCase();
  const store = resolveWorkflowStore(context);
  const writes = sub !== "status";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /prd writes PRD state. Switch to workspaceWrite to proceed." };
  }

  // Plan 118 F-13: the "ralph" kind WAS also used by standalone /ralph loop records (meta.ralphLoop),
  // so a PRD was disambiguated by carrying meta.stories.
  // QA v60: PRDs are now their own kind, because sharing "ralph" did more than mislabel the record in
  // seven read surfaces — `/workflow restart` dispatches on kind, so restarting a finished PRD started
  // an autonomous goal loop on its objective (measured). Reads stay lenient: a PRD written before this
  // change is on disk as `ralph` + meta.stories and must still be found.
  // QA v61: 판별은 `WorkflowStore.isPrdWorkflow` 하나가 한다 — 같은 규칙이 회수 제외에도
  // 필요해서, 복사본을 두면 옛 PRD 가 어느 한쪽에서만 PRD 로 보인다.
  const getActive = async () => (await store.active(context.session.id)).filter(isPrdWorkflow)[0];
  const stories = (wf: WorkflowRecord): PrdStory[] => ((wf.meta?.stories as PrdStory[] | undefined) ?? []);

  if (sub === "start" || sub === "create") {
    const objective = rest.join(" ").trim();
    if (!objective) return { kind: "error", message: "Usage: /prd start <objective>" };
    const wf = await store.create(context.session.id, "prd", objective);
    wf.meta = { stories: [] };
    await store.appendEvidence(wf, "prd-goal", `PRD started: ${objective}`);
    return { kind: "text", text: `PRD created: ${wf.id} — ${wf.title}. Add stories with /prd add <story>.` };
  }

  const wf = await getActive();
  if (!wf) return { kind: "error", message: "No active PRD. Start one with /prd start <objective>." };
  const list = stories(wf);

  if (sub === "add") {
    const text = rest.join(" ").trim();
    if (!text) return { kind: "error", message: "Usage: /prd add <story with acceptance criteria>" };
    const story: PrdStory = { id: `s${list.length + 1}`, text, status: "pending" };
    list.push(story);
    wf.meta = { ...wf.meta, stories: list };
    await store.appendEvidence(wf, "story-add", `${story.id}: ${text}`);
    return { kind: "text", text: `Added ${story.id}: ${text}` };
  }

  if (sub === "pass") {
    const { by, rest: ids } = extractByFlag(rest);
    const story = list.find((s) => s.id === ids[0]);
    if (!story) return { kind: "error", message: `No story "${ids[0]}". See /prd status.` };
    story.status = "author-passed";
    story.authorPassedBy = by ?? "author";
    story.reviewedBy = undefined;
    wf.meta = { ...wf.meta, stories: list };
    await store.appendEvidence(wf, "story-pass", `${story.id} author-passed by ${story.authorPassedBy}`);
    return { kind: "text", text: `${story.id} author-passed by ${story.authorPassedBy}. Awaiting a different reviewer: /prd review ${story.id} approve --by <reviewer>.` };
  }

  if (sub === "review") {
    const { by, rest: revRest } = extractByFlag(rest);
    const story = list.find((s) => s.id === revRest[0]);
    const verdict = (revRest[1] || "").toLowerCase();
    if (!story) return { kind: "error", message: `No story "${revRest[0]}". See /prd status.` };
    if (verdict !== "approve" && verdict !== "reject") return { kind: "error", message: `Usage: /prd review ${story.id} approve|reject [--by who]` };
    if (story.status !== "author-passed") return { kind: "error", message: `${story.id} is not ready for review (status: ${story.status}). Author must /prd pass it first.` };
    const reviewer = by ?? "reviewer";
    if (reviewer === story.authorPassedBy) {
      return { kind: "error", message: `Self-approval refused: ${reviewer} author-passed ${story.id}. A different reviewer must review it.` };
    }
    if (verdict === "reject") {
      story.status = "pending";
      story.reviewedBy = reviewer;
      wf.meta = { ...wf.meta, stories: list };
      await store.appendEvidence(wf, "story-reject", `${story.id} rejected by ${reviewer}`);
      return { kind: "text", text: `${story.id} rejected by ${reviewer} — back to pending.` };
    }
    story.status = "approved";
    story.reviewedBy = reviewer;
    wf.meta = { ...wf.meta, stories: list };
    await store.appendEvidence(wf, "story-approve", `${story.id} approved by ${reviewer}`);
    const allApproved = list.length > 0 && list.every((s) => s.status === "approved");
    if (allApproved) {
      wf.status = "completed";
      await store.appendEvidence(wf, "prd-complete", `All ${list.length} stories approved.`);
      return { kind: "text", text: `${story.id} approved by ${reviewer}. PRD ${wf.id} COMPLETE — all ${list.length} stories approved.` };
    }
    await store.save(wf);
    return { kind: "text", text: `${story.id} approved by ${reviewer}. ${list.filter((s) => s.status === "approved").length}/${list.length} stories approved.` };
  }

  if (sub === "status") {
    if (list.length === 0) return { kind: "text", text: `PRD ${wf.id} — ${wf.title}: no stories yet. Add with /prd add <story>.` };
    const lines = list.map((s) => `- [${s.status}] ${s.id}: ${s.text}${s.reviewedBy ? ` (reviewer: ${s.reviewedBy})` : ""}`);
    const approved = list.filter((s) => s.status === "approved").length;
    return { kind: "text", text: `PRD ${wf.id} — ${wf.title} (${approved}/${list.length} approved):\n${lines.join("\n")}` };
  }

  return { kind: "error", message: `Unknown /prd subcommand "${sub}". Use: start | add | pass | review | status.` };
}

interface RalplanProposal {
  id: string;
  text: string;
  scores: number[];
  rejected?: boolean;
}

interface RalplanMeta {
  objective: string;
  minRounds: number;
  rounds: number;
  proposals: RalplanProposal[];
}

const avgScore = (p: RalplanProposal): number => (p.scores.length ? p.scores.reduce((a, b) => a + b, 0) / p.scores.length : 0);

/** Normalize a user-supplied score to 0..1: accepts 0..1 directly, or 0..100 (divided by 100). */
function normalizeScore(raw: string): number | undefined {
  const n = Number(raw);
  if (!Number.isFinite(n) || n < 0) return undefined;
  if (n > 1) return Math.min(1, n / 100);
  return n;
}

/**
 * Ralplan consensus planning (Plan 53 §4.4). Planner/architect roles `propose` candidate plans;
 * critics `critique` them with quality scores across rounds (`--deliberate` raises the required
 * rounds for high-risk work). `approve` selects the highest-scoring plan, records the rejected
 * alternatives, and writes an execution-plan artifact under `.connect-code/omc/plans/`.
 */
async function ralplanHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "status").toLowerCase();
  const store = resolveWorkflowStore(context);
  const writes = sub !== "status";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /ralplan writes planning state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "start" || sub === "create") {
    const deliberate = rest.includes("--deliberate");
    const objective = rest.filter((t) => t !== "--deliberate").join(" ").trim();
    if (!objective) return { kind: "error", message: "Usage: /ralplan start <objective> [--deliberate]" };
    const wf = await store.create(context.session.id, "ralplan", objective);
    wf.meta = { objective, minRounds: deliberate ? 2 : 1, rounds: 0, proposals: [] } satisfies RalplanMeta as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "ralplan-goal", `Planning: ${objective} (minRounds ${deliberate ? 2 : 1})`);
    return { kind: "text", text: `Ralplan started: ${wf.id} — ${objective}. Add candidates with /ralplan propose <plan>.` };
  }

  const wf = (await store.active(context.session.id)).filter((w) => w.kind === "ralplan")[0];
  if (!wf) return { kind: "error", message: "No active ralplan. Start one with /ralplan start <objective>." };
  const m = wf.meta as unknown as RalplanMeta;

  if (sub === "propose") {
    const text = rest.join(" ").trim();
    if (!text) return { kind: "error", message: "Usage: /ralplan propose <plan>" };
    const proposal: RalplanProposal = { id: `p${m.proposals.length + 1}`, text, scores: [] };
    m.proposals.push(proposal);
    wf.meta = m as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "proposal", `${proposal.id}: ${text}`);
    return { kind: "text", text: `Proposed ${proposal.id}: ${text}` };
  }

  if (sub === "critique") {
    const proposal = m.proposals.find((p) => p.id === rest[0]);
    if (!proposal) return { kind: "error", message: `No proposal "${rest[0]}". See /ralplan status.` };
    const score = normalizeScore(rest[1] ?? "");
    if (score === undefined) return { kind: "error", message: "Usage: /ralplan critique <id> <score 0-1 or 0-100> [note]" };
    proposal.scores.push(score);
    m.rounds += 1;
    wf.meta = m as unknown as Record<string, unknown>;
    const note = rest.slice(2).join(" ").trim();
    await store.appendEvidence(wf, "critique", `${proposal.id} scored ${score.toFixed(2)} (round ${m.rounds})`, note || undefined);
    return { kind: "text", text: `${proposal.id} scored ${score.toFixed(2)} — round ${m.rounds}/${m.minRounds}.` };
  }

  if (sub === "approve") {
    const scored = m.proposals.filter((p) => p.scores.length > 0);
    if (scored.length === 0) return { kind: "error", message: "No scored proposals yet. Use /ralplan critique <id> <score> first." };
    if (m.rounds < m.minRounds) return { kind: "error", message: `Consensus not reached: ${m.rounds}/${m.minRounds} critique rounds. Add more /ralplan critique rounds.` };
    const winner = scored.reduce((best, p) => (avgScore(p) > avgScore(best) ? p : best));
    const rejected = m.proposals.filter((p) => p.id !== winner.id);
    for (const p of rejected) p.rejected = true;
    wf.meta = m as unknown as Record<string, unknown>;
    const artifact = [
      `# Approved execution plan: ${m.objective}`,
      ``,
      `Selected: ${winner.id} (score ${avgScore(winner).toFixed(2)})`,
      ``,
      `## Plan`,
      winner.text,
      ``,
      `## Rejected alternatives`,
      ...(rejected.length ? rejected.map((p) => `- ${p.id} (score ${avgScore(p).toFixed(2)}): ${p.text}`) : ["- (none)"]),
      ``,
    ].join("\n");
    const file = await store.writePlanArtifact(m.objective, artifact);
    await store.appendEvidence(wf, "approved", `Approved ${winner.id} (score ${avgScore(winner).toFixed(2)}); artifact: ${file}`);
    wf.status = "completed";
    await store.save(wf);
    return { kind: "text", text: `Ralplan approved ${winner.id} (score ${avgScore(winner).toFixed(2)}). ${rejected.length} alternative(s) rejected. Plan artifact: ${file}` };
  }

  if (sub === "status") {
    if (m.proposals.length === 0) return { kind: "text", text: `Ralplan ${wf.id} — ${m.objective}: no proposals yet (rounds ${m.rounds}/${m.minRounds}).` };
    const lines = m.proposals.map((p) => `- ${p.rejected ? "[rejected] " : ""}${p.id} (score ${avgScore(p).toFixed(2)}): ${p.text}`);
    return { kind: "text", text: `Ralplan ${wf.id} — ${m.objective} (rounds ${m.rounds}/${m.minRounds}):\n${lines.join("\n")}` };
  }

  return { kind: "error", message: `Unknown /ralplan subcommand "${sub}". Use: start | propose | critique | approve | status.` };
}

const AUTOPILOT_STAGES = ["intake", "ralplan", "execution", "ralph", "ultraqa", "report"];
const AUTOPILOT_SUBCOMMANDS = new Set(["status", "advance", "skip", "fail", "report"]);

/**
 * P0-2: Workflow management — resume a failed/cancelled workflow by id, or list all session workflows.
 * The resume path finds the workflow, resets it to active, and re-dispatches to the kind-specific
 * handler so the pipeline continues from where it left off without creating a duplicate workflow.
 */
/**
 * Plan 131 R-09: shared zombie guard for the handlers that flip a workflow to "active" and then await
 * a long drive. Without it an unexpected throw leaves the record "active" with no live process behind
 * it, so the card reads as running until the next startup reconciliation reclaims it.
 *
 * TRAP-6: a user Stop surfaces here as a thrown abort. Persisting that as `failed` would misreport a
 * deliberate cancellation, so an aborted drive stays `paused` (resumable) and only a genuine runtime
 * fault is recorded as `failed`.
 */
async function finalizeWorkflowAfterThrow(
  wf: WorkflowRecord,
  store: WorkflowStore,
  context: SlashCommandContext,
  error: unknown,
): Promise<SlashCommandResult> {
  const reason = error instanceof Error ? error.message : String(error);
  const aborted = context.abortSignal?.aborted === true;
  const stamp = new Date().toISOString();
  for (const stage of wf.stages) {
    if (stage.status !== "running") continue;
    stage.status = aborted ? "paused" : "failed";
    if (!aborted) stage.completedAt = stamp;
  }
  wf.status = aborted ? "paused" : "failed";
  wf.meta = {
    ...wf.meta,
    errorMessage: aborted ? "Run stopped by user (user_cancelled)." : `Workflow resume errored: ${reason}`,
  };
  await store.save(wf).catch(() => undefined);
  await store.appendEvidence(wf, aborted ? "resume-cancelled" : "resume-error", reason.slice(0, 500)).catch(() => undefined);
  return aborted
    ? { kind: "text", text: `Workflow ${wf.id}: run stopped by user. Use /workflow resume ${wf.id} to continue.` }
    : { kind: "error", message: `Workflow ${wf.id} resume FAILED: ${reason}\nUse /workflow resume ${wf.id} to retry.` };
}

/**
 * 이 프로세스가 **지금** 돌리고 있는 autopilot 드라이브의 id (종합 QA 2026-10-17, 사용자 요청: [기존 작업 이어서] 버튼).
 *
 * 레코드의 `active` 만으로는 "실행 중" 인지 알 수 없다. 드라이브는 한 프로세스 안에서 동기로 돌고
 * (`WorkflowStore.reconcileStaleActive`), 좀비 회수는 프로세스 시작 때만 하므로 — 데스크톱처럼 아예 회수하지
 * 않는 호스트도 있다 — 같은 실행 중에 드라이브가 비정상으로 끝나 `active` 로 남은 레코드는 `/workflow resume` 이
 * "already active — no action taken" 으로 거절하고 `/autopilot <새 목표>` 는 그것에 막혔다. 막힘을 푸는 버튼을
 * 내려면 "지금 돌고 있는가" 를 레코드가 아니라 이 집합으로 판정해야 한다. 레지스트리는 호출마다 새로 만들어지므로
 * (데스크톱 · VS Code) 모듈 수준에 둔다.
 */
const liveAutopilotDrives = new Set<string>();

/** 드라이브가 실제로 도는 구간을 감싼다 — 어떤 끝(완료 · 실패 · 던짐 · 중단)에서도 집합에서 빠진다. */
export async function withLiveAutopilotDrive<T>(id: string, drive: () => Promise<T>): Promise<T> {
  liveAutopilotDrives.add(id);
  try {
    return await drive();
  } finally {
    liveAutopilotDrives.delete(id);
  }
}

/** 시험용 스냅숏 — 지금 이 프로세스에서 돌고 있는 autopilot 드라이브 id. */
export function liveAutopilotDriveIds(): string[] {
  return [...liveAutopilotDrives];
}

/**
 * 이 autopilot 레코드 뒤에 살아 있는 실행이 있을 수 있나 (종합 QA 2026-10-17).
 *
 * 이 프로세스가 돌리고 있으면 그렇다. `active` 레코드는 한 가지를 더 본다 — 같은 세션을 다른 창(다른 프로세스)이
 * 돌리고 있을 수 있으므로, 드라이브가 시작할 때 남긴 `meta.drivePid` 가 이 프로세스가 아니고 살아 있으면 "살아
 * 있음" 으로 읽는다(AGENTS.md §8.3.6: 판별 실패 · `EPERM` 도 살아 있음). pid 가 없는 레코드(이 변경 이전 것)는
 * 이 프로세스의 집합만으로 판정한다. `paused` 레코드는 정의상 드라이브가 멈춘 상태라 pid 를 보지 않는다.
 */
function autopilotDriveMayBeLive(wf: WorkflowRecord): boolean {
  if (liveAutopilotDrives.has(wf.id)) return true;
  if (wf.status !== "active") return false;
  const pid = wf.meta?.drivePid;
  if (typeof pid !== "number" || !Number.isSafeInteger(pid) || pid <= 0 || pid === process.pid) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as { code?: string }).code !== "ESRCH";
  }
}

async function workflowManagementHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [sub, ...rest] = args.trim().split(/\s+/);
  const store = resolveWorkflowStore(context);

  if (!sub || sub === "list") {
    const all = await store.listBySession(context.session.id);
    if (all.length === 0) return { kind: "text", text: "No workflows for this session." };
    return { kind: "text", text: `Workflows (${all.length}):\n${all.map((w) => `- ${w.id} [${w.kind}] ${w.status} — ${w.title}`).join("\n")}` };
  }

  if (sub === "resume" || sub === "restart") {
    const id = rest[0];
    if (!id) return { kind: "error", message: `Usage: /workflow ${sub} <id>` };
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: `Refused in readOnly mode: /workflow ${sub} writes workflow state.` };
    }
    const wf = await store.get(context.session.id, id);
    if (!wf) return { kind: "error", message: `Workflow ${id} not found in this session.` };
    /*
     * autopilot 은 레코드의 `active` 가 아니라 "지금 돌고 있는가" 로 가른다 (종합 QA 2026-10-17, 사용자 요청).
     * 살아 있으면 지금처럼 아무것도 하지 않는다 — paused 라도 연결 계획을 이 프로세스가 몰고 있으면 두 번째 드라이브를
     * 만들지 않는다. 살아 있지 않은 `active` 는 비정상으로 끝난 드라이브가 남긴 기록이므로 paused 로 바로잡고 같은
     * 재개 경로로 보낸다 — 그러지 않으면 [기존 작업 이어서] 버튼이 눌러도 아무 일도 없는 버튼이 된다. 다른 종류
     * (ralph · ultrawork · ultraqa)는 이 판정 밖이다(그 드라이브들은 아직 집합에 등록하지 않는다).
     */
    if (wf.kind === "autopilot" && autopilotDriveMayBeLive(wf)) {
      return { kind: "text", text: `Workflow ${id} (${wf.kind}) is already running — no action taken.` };
    }
    if (wf.status === "active" && wf.kind !== "autopilot") return { kind: "text", text: `Workflow ${id} (${wf.kind}) is already active — no action taken.` };
    if (wf.status === "active") {
      wf.status = "paused";
      for (const stage of wf.stages) if (stage.status === "running") stage.status = "paused";
      wf.meta = {
        ...wf.meta,
        stale: true,
        reconciledBy: "workflow-resume",
        errorMessage: (wf.meta?.errorMessage as string | undefined) ?? "Drive ended before completion (no live run in this process).",
      };
      // appendEvidence 가 레코드도 저장한다 — 아래 경로가 어디서 끝나든 좀비 active 로 남지 않는다.
      await store.appendEvidence(wf, "resume-stale-active", `No live drive for ${wf.id} in this process; treating the active record as stopped and resuming at ${new Date().toISOString()}`);
    }

    // Plan 118 F-02: RESUME re-enters the SAME execution when possible. For an autopilot whose linked
    // plan (F-01) is still resumable, drive THAT plan instead of spawning a brand-new pipeline+plan —
    // otherwise "resume" silently discarded the prior work and restarted from intake. RESTART keeps the
    // explicit fresh-run behavior below.
    if (sub === "resume" && wf.kind === "autopilot" && wf.links?.planId) {
      const linkedPlan = (await context.planStore.list()).find((p) => p.id === wf.links!.planId && p.sessionId === context.session.id);
      if (linkedPlan && linkedPlan.status !== "completed") {
        // Plan 124 (R-01/R-02): honor the plan's typed pendingGate here too — an auto-drive of a
        // legacy-ambiguous plan is refused (steer to an explicit /plan-execute command) exactly as the
        // manual resume path does, so /workflow resume cannot bypass a gate /plan-execute enforces.
        const gate = planAutoResumeGate(linkedPlan);
        if (gate) {
          // A review checkpoint is a paused workflow state, not an execution failure. Persist that
          // state before returning so the workflow card and a later `/workflow resume` show the same
          // approval gate instead of repeatedly reporting a failed pipeline.
          const reviewPhase = linkedPlan.phases.find((phase) => phase.pendingReviewApproval);
          if (reviewPhase) {
            wf.status = "paused";
            const execStage = wf.stages.find((stage) => stage.name === "execution");
            if (execStage) execStage.status = "paused";
            wf.meta = { ...wf.meta, errorMessage: gate.kind === "error" ? gate.message : "Execution is waiting for review approval." };
            await store.save(wf);
          }
          return gate;
        }
        await store.appendEvidence(wf, "resume", `Resuming linked plan ${linkedPlan.id} at ${new Date().toISOString()}`);
        // Mirror the manual /plan-execute resume: fresh retry budget + revive failed/stuck phases.
        linkedPlan.consecutivePhasePauses = 0;
        for (const phase of linkedPlan.phases) if (phase.status === "failed" || phase.status === "running") phase.status = "pending";
        linkedPlan.status = "running";
        // Plan 131 R-08: an explicit `/workflow resume` is a user decision, so it may raise the step
        // ceiling (never reset the counter). The autopilot pipeline's own automatic drive does not.
        await extendBudgetsForExplicitResume(linkedPlan, context.planStore, await explicitResumeTokenIncrement(context));
        context.session.currentPlanId = linkedPlan.id;
        await context.sessions.save(context.session);
        // 레코드는 active 가 아니지만(아래 주석) 이 구간은 그 드라이브가 실제로 도는 시간이다 — 그동안 [기존 작업 이어서]
        // 버튼과 `/workflow resume` 이 두 번째 드라이브를 만들지 않게 집합에 올린다 (종합 QA 2026-10-17).
        const result = await withLiveAutopilotDrive(wf.id, () => runPlanLoop(linkedPlan, context));
        // Reflect the plan outcome on the execution stage but do NOT flip the workflow to "active":
        // nothing drives the remaining verification stages once this handler returns, so an "active"
        // record here would be a zombie. The workflow keeps its prior (failed/cancelled) status; when the
        // plan is now complete the user re-runs full verification with /workflow restart.
        const execStage = wf.stages.find((s) => s.name === "execution");
        if (execStage) execStage.status = result.plan.status === "completed" ? "completed" : "failed";
        await store.save(wf);
        const hint = result.plan.status === "completed"
          // Plan 131 R-04: `/workflow restart` does NOT re-run verification only — it cancels this
          // record and re-dispatches autopilotHandler from `intake`, which decomposes a NEW plan and
          // re-executes every phase. Say so, so the user is not told to "re-run verification" and
          // silently gets a full re-implementation of an objective that already completed.
          ? ` Execution plan complete — verification (ralph/ultraqa) was not run for it. /workflow restart ${wf.id} starts the WHOLE pipeline again (new decomposition + re-execution), so use it only if you want the objective redone.`
          : "";
        return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, `Workflow ${wf.id} resumed its linked plan (${result.plan.id}): ${result.message}.${hint}`) };
      }
    }

    // Plan 118 F-13: RESUME a standalone ralph loop by re-entering its LINKED goal (not a fresh goal).
    if (sub === "resume" && wf.kind === "ralph" && wf.links?.goalId) {
      const linkedGoal = (await context.goalStore.list()).find((g) => g.id === wf.links!.goalId && g.sessionId === context.session.id);
      if (linkedGoal && linkedGoal.status !== "completed") {
        // Plan 124 (R-07): same shared resume-gate as /goal resume — a review/legacy-ambiguous linked
        // goal is refused here too, so /workflow resume cannot bypass an approval that /goal resume honors.
        const resumeGate = goalResumeGate(linkedGoal);
        if (resumeGate) return resumeGate;
        wf.status = "active";
        await store.appendEvidence(wf, "resume", `Resuming linked goal ${linkedGoal.id} at ${new Date().toISOString()}`);
        linkedGoal.status = "running";
        await context.goalStore.save(linkedGoal);
        try {
          const result = await runGoalLoop(linkedGoal, context);
          const verifyStage = wf.stages.find((s) => s.name === "verify");
          const stageStatus = result.goal.status === "completed" ? "completed" : result.goal.status === "failed" ? "failed" : "running";
          if (verifyStage) verifyStage.status = stageStatus;
          wf.status = result.goal.status === "completed" ? "completed" : result.goal.status === "failed" ? "failed" : "active";
          await store.save(wf);
          return { kind: "event", event: goalRuntimeEvent(result.goal, result.goal.status, `Workflow ${wf.id} resumed its linked goal (${result.goal.id}): ${result.message}`) };
        } catch (error) {
          return finalizeWorkflowAfterThrow(wf, store, context, error);
        }
      }
    }

    // Plan 118 F-13: RESUME an ultrawork orchestration by re-entering its LINKED multi-edit plan.
    if (sub === "resume" && wf.kind === "ultrawork" && wf.links?.multiEditId) {
      wf.status = "active";
      await store.appendEvidence(wf, "resume", `Resuming linked multi-edit ${wf.links.multiEditId} at ${new Date().toISOString()}`);
      await store.save(wf);
      context.session.currentMultiEditId = wf.links.multiEditId;
      await context.sessions.save(context.session);
      try {
        return await multiEditHandler("resume", context);
      } catch (error) {
        return finalizeWorkflowAfterThrow(wf, store, context, error);
      }
    }

    // Fresh-run kinds (an explicit restart, autopilot resume with no resumable linked plan, or
    // ralplan/ultraqa/team): mark the old record superseded (cancelled) first — otherwise it stays
    // "active" forever and pollutes store.active()/the card — then re-dispatch a fresh run. Preserve
    // the parent id + attempt count so the restart chain is not broken (Plan 118 F-02).
    if (wf.kind === "autopilot" || wf.kind === "ralplan" || wf.kind === "ultraqa" || wf.kind === "team") {
      const attempt = ((wf.meta?.attempt as number | undefined) ?? 1) + 1;
      wf.status = "cancelled";
      // Plan 83 (W-4): mark the supersede so repeatedAutopilotFailureMessage can skip this cancelled
      // record and keep counting the underlying consecutive-failure chain across resume retries.
      wf.meta = { ...wf.meta, supersededByResume: true, attempt, previousPlanId: wf.links?.planId };
      await store.appendEvidence(wf, sub, `Superseded by a fresh ${wf.kind} run (attempt ${attempt}, parent ${wf.id}) at ${new Date().toISOString()}`);
      switch (wf.kind) {
        case "autopilot": return autopilotHandler(wf.objective, context);
        case "ralplan":   return ralplanHandler(`start ${wf.objective}`, context);
        case "ultraqa":   return ultraqaHandler(wf.objective, context);
        case "team":      return teamHandler(`start ${wf.objective}`, context);
      }
    }

    // ralph and other kinds: reactivate the same record (goalHandler does not create a workflow
    // record, so the reactivated record stays the active PRD) and clear the last failed/running stage.
    //
    // QA v60: a PRD written before the `prd` kind existed is on disk as `ralph` + meta.stories, so the
    // goal-loop branch below would still catch it. `meta.stories` is what told `/prd` apart all along
    // (Plan 118 F-13) — use the same mark here so restarting an old PRD reactivates the document
    // instead of launching an autonomous loop on its objective.
    const isLegacyPrdRecord = wf.kind === "ralph" && isPrdWorkflow(wf);
    wf.status = "active";
    const lastNonTerminal = [...wf.stages].reverse().find((s) => s.status === "failed" || s.status === "running");
    if (lastNonTerminal) {
      lastNonTerminal.status = "pending";
      delete lastNonTerminal.startedAt;
      delete lastNonTerminal.completedAt;
    }
    await store.appendEvidence(wf, sub, `Resumed at ${new Date().toISOString()}`);
    // Plan 88 (W-1): a resumed ralph loop is unattended — skip interactive clarification gates.
    // Plan 131 R-09: guarded so a throw cannot leave this reactivated record "active" forever.
    if (wf.kind === "ralph" && !isLegacyPrdRecord) {
      try {
        return await goalHandler(wf.objective, { ...context, autonomous: true });
      } catch (error) {
        return finalizeWorkflowAfterThrow(wf, store, context, error);
      }
    }
    const statusCommand = isLegacyPrdRecord ? "prd" : wf.kind;
    return { kind: "text", text: `Workflow ${id} (${statusCommand}) reset to active. Use /${statusCommand} status to check progress.` };
  }

  return { kind: "error", message: `Unknown /workflow subcommand "${sub}". Use: resume <id> | restart <id> | list` };
}

/**
 * Autopilot pipeline (Plan 53 §4.1): `intake -> ralplan -> execution -> ralph -> ultraqa -> report`.
 * A bare `/autopilot <objective>` bootstraps the pipeline workflow (intake+ralplan recorded, execution
 * running) and delegates the actual decompose+execute to the existing plan-execute flow; subcommands
 * (`advance`/`skip`/`fail`/`status`/`report`) drive the stage state machine and evidence ledger.
 */
/**
 * Plan 71 (I-6): best-effort check that the active profile's model is actually available before a long
 * pipeline starts, so a 404/missing-model surfaces upfront instead of as a mysterious mid-run pause.
 * Returns an error message only when we are confident the model is absent (the server listed models
 * and the configured one is not among them). Any uncertainty (no secrets, listing fails/empty, no model
 * configured) returns undefined so we never block on a flaky or non-listing endpoint.
 */
const PREFLIGHT_MODEL_LIST_TIMEOUT_MS = 10_000;

/**
 * Plan 131 R-10: preflight is a READ-ONLY probe. It reports a blocking `error`, or a `fallbackModel`
 * the caller may apply to its OWN settings copy — it never mutates the shared settings/profile
 * objects (doing so leaked an autopilot-scoped substitution into every later chat turn of the host).
 * `target` says which knob the caller must override so the substitution reaches the same consumer the
 * old in-place write did: `plan.phaseModel` when one is configured, otherwise the active profile.
 */
interface PreflightModelResult {
  error?: string;
  fallbackModel?: string;
  target?: "phaseModel" | "profileModel";
}

/**
 * Plan 131 R-10: apply a preflight fallback model to a COPY of the settings. `phaseModel` is a plain
 * scalar; the profile case rewrites only the active profile entry (same shape as the VSIX host's own
 * settingsWithActiveModel), leaving every other profile untouched.
 */
function settingsWithPreflightModel(settings: ConnectSettings, result: PreflightModelResult): ConnectSettings {
  const model = result.fallbackModel?.trim();
  if (!model) return settings;
  if (result.target === "phaseModel") return { ...settings, plan: { ...settings.plan, phaseModel: model } };
  const active = activeProfile(settings);
  return { ...settings, profiles: settings.profiles.map((profile) => profile.id === active.id ? { ...profile, model } : profile) };
}

async function preflightModelAvailable(context: SlashCommandContext): Promise<PreflightModelResult> {
  if (!context.secrets) return {};
  const profile = activeProfile(context.settings);
  const phaseModel = (context.settings.plan.phaseModel ?? "").trim();
  const expected = (phaseModel || profile.model || "").trim();
  if (!expected) return {};
  try {
    const provider = await ProviderFactory.create(context.settings, context.secrets);
    // Plan 83 (W-3): the model listing is otherwise bounded only by the profile's requestTimeout
    // (minutes for local-LLM setups) and runs BEFORE any workflow card exists — a hung server made
    // the pipeline appear dead with zero UI. Cap it short; uncertainty fails open as documented.
    const models = await Promise.race([
      provider.listModels().catch(() => undefined),
      new Promise<undefined>((resolve) => {
        const timer = setTimeout(() => resolve(undefined), PREFLIGHT_MODEL_LIST_TIMEOUT_MS);
        (timer as unknown as { unref?: () => void }).unref?.();
      }),
    ]);
    if (!Array.isArray(models) || models.length === 0) return {};
    const want = expected.toLowerCase();
    const found = models.some((m) => {
      const id = m.toLowerCase();
      return id === want || id.includes(want) || want.includes(id);
    });
    if (found) return {};
    if (models.length === 1) {
      // A single-model server (the common LM Studio/Ollama setup) with a stale profile entry is a
      // recoverable mismatch, not a blocker: report the substitution and let the caller scope it to
      // this run. Refusing to start here would block autopilot on the most common local-LLM config.
      const fallback = models[0];
      context.emit?.({
        type: "userMessage",
        runId: context.session.id,
        timestamp: new Date().toISOString(),
        level: "warning",
        message: `Configured model "${expected}" is unavailable; using "${fallback}" for this autopilot run.`,
      });
      return { fallbackModel: fallback, target: phaseModel ? "phaseModel" : "profileModel" };
    }
    return { error: `Model "${expected}" was not found on the configured server (available: ${models.slice(0, 8).join(", ")}${models.length > 8 ? ", …" : ""}). Select an available model in the profile before running autopilot.` };
  } catch {
    return {};
  }
}

function autopilotFailureFingerprint(stage: string, planStatus: string | undefined, planEvents: Array<{ message: string }> | undefined): string {
  const recentCause = [...(planEvents ?? [])]
    .reverse()
    .map((event) => event.message)
    .find((message) => /failed|paused|no successful tool activity|identical text|looping|not a git|empty_response|completion verification/i.test(message));
  return `${stage}:${planStatus ?? "unknown"}:${(recentCause ?? "unknown").replace(/\s+/g, " ").slice(0, 240)}`;
}

/**
 * A plan loop deliberately persists an operator cancellation as `paused` so the work can be
 * resumed.  Autopilot must preserve that pause; treating every non-completed plan as a failure
 * loses the distinction between a user stop and an execution error.
 */
export function planWasStoppedByUser(plan: Pick<PlanRecord, "status" | "events"> | undefined): boolean {
  if (plan?.status !== "paused") return false;
  return plan.events.slice(-20).some((event) => /user_cancelled|stopped by user/i.test(event.message));
}

/**
 * Plan 126 (S-03): autopilot's verdict on the execution stage.
 *
 * This used to enumerate the resumable sub-cases (a `pendingReviewApproval` phase, a user cancel) and
 * treat everything else as a failure — so any OTHER paused plan was reported as `Pipeline FAILED`.
 * The case that actually bit: a phase that applied file changes and then hit a tool/provider error
 * pauses carrying `workEvidence`, and its `pendingReviewApproval` is only set by the NEXT `step()`
 * preflight. At autopilot's decision point the flag is still false, so the pipeline was declared
 * FAILED while the plan card simultaneously told the user to `approve` or `retry-phase` it.
 *
 * `paused` IS the resumable state: PlanOrchestrator reserves `failed` for genuinely terminal cases
 * (invalid graph, MAX_PLAN_STEPS, consecutive-pause cap exceeded). Keying on that keeps every future
 * pause kind resumable by default instead of requiring this list to be updated.
 */
export function classifyAutopilotExecution(
  plan: Pick<PlanRecord, "status" | "consecutivePhasePauses" | "maxConsecutivePhasePauses"> | undefined,
): "completed" | "paused" | "failed" {
  if (plan?.status === "completed") return "completed";
  if (plan?.status !== "paused") return "failed";
  // Plan 126.1 (T-03): treating EVERY paused plan as resumable relies on PlanOrchestrator storing
  // `failed` whenever the pause cap is reached. That holds today, but a plan whose consecutive-pause
  // budget is already spent has nothing left to resume INTO — resuming would immediately re-pause and
  // the user would be told to resume again. Check the budget here too, so this stays correct even if a
  // future pause path forgets to demote the status.
  const cap = plan.maxConsecutivePhasePauses ?? DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES;
  if ((plan.consecutivePhasePauses ?? 0) >= cap) return "failed";
  return "paused";
}

/**
 * Plan 126 (S-05): whether an autopilot failure is plausibly the git/worktree requirement. The hint
 * used to be attached to EVERY failure in a non-git workspace, so a run that died for an unrelated
 * reason (a tool's retry budget running out) told the user to `git init` — the wrong remedy, printed
 * where the real cause should have been.
 */
export function autopilotFailureSuggestsGitInit(plan: Pick<PlanRecord, "events"> | undefined): boolean {
  return plan?.events?.some((event) => /\b(git|worktree|delegat\w*|parallel agent|subagent)\b/i.test(event.message)) ?? false;
}

export function goalWasStoppedByUser(goal: Pick<GoalRecord, "status" | "lastStopReason" | "pauseReason" | "events"> | undefined): boolean {
  if (goal?.status !== "paused") return false;
  return goal.lastStopReason === "aborted" ||
    goal.pauseReason === "aborted" ||
    goal.events.slice(-20).some((event) => /user_cancelled|stopped by user/i.test(event.message));
}

export async function repeatedAutopilotFailureMessage(store: WorkflowStore, sessionId: string, objective: string): Promise<string | undefined> {
  const records = (await store.listBySession(sessionId))
    .filter((workflow) => workflow.kind === "autopilot" && workflow.objective === objective)
    .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  let fingerprint: string | undefined;
  let count = 0;
  for (const record of records) {
    // Plan 83 (W-4): /workflow resume supersedes a failed record with a cancelled copy (marker set,
    // fingerprint preserved by the meta spread). Those are failure LINKS, not chain breaks — count
    // them like failed records, otherwise a pure fail→resume→same-fail loop supersedes every failed
    // record before this guard runs and the count never reaches 2. A superseded record WITHOUT a
    // fingerprint replaced a non-failed run (user-cancelled) and still breaks the chain below, as
    // does a plain /cancel record.
    const superseded = record.status === "cancelled" && record.meta?.supersededByResume === true;
    if (!superseded && record.status !== "failed") break;
    const current = typeof record.meta?.autopilotFailureFingerprint === "string" ? record.meta.autopilotFailureFingerprint : undefined;
    if (!current) break;
    if (!fingerprint) fingerprint = current;
    if (current !== fingerprint) break;
    count += 1;
  }
  if (count < 2 || !fingerprint) return undefined;
  return [
    `Autopilot stopped before restarting: the same objective failed ${count} consecutive times for the same reason.`,
    `Reason: ${fingerprint}`,
    "Fix the blocker first, then retry. For non-git/delegation issues, run git init or enable parallelAgents.allowNonGit; for narration/no-tool failures, use a model with reliable tool calling.",
  ].join("\n");
}

/**
 * Plan 83 (W-1/W-2): live progress bridge between the long single-await execution/ralph stages and
 * the workflow card. The pipeline used to go silent for the whole execution stage — the card froze
 * at "stage execution | evidence 1", indistinguishable from a hang. This wrapper forwards every
 * runtime event unchanged, and additionally mirrors plan/goal/status progress and permission/
 * question waits into the workflow record (meta.currentDetail + meta.heartbeatAt) with a throttled
 * save so the card updates in near-real-time. Saves are fire-and-forget: progress display must
 * never block or fail the pipeline. Waiting/resumed transitions save immediately (they are exactly
 * the states a user mistakes for a silent stall); phase boundaries also append an evidence entry.
 */
const WORKFLOW_PROGRESS_SAVE_THROTTLE_MS = 5_000;
export function workflowProgressEmitter(
  wf: WorkflowRecord,
  store: WorkflowStore,
  base: ((event: RuntimeEvent) => void) | undefined,
  throttleMs = WORKFLOW_PROGRESS_SAVE_THROTTLE_MS,
  // Plan 114 (R-1): fired when a "plan" event reports status "created" — the caller (autopilot
  // bootstrap) uses this to flip its own ralplan/execution stage bookkeeping at exactly the moment
  // the pre-execution (ambiguity gate + decompose) window actually ends, instead of guessing.
  onPlanCreated?: () => void,
): (event: RuntimeEvent) => void {
  let lastSaveAt = 0;
  let lastEvidenceKey = "";
  const touch = (detail: string, immediate: boolean): void => {
    wf.meta = { ...wf.meta, currentDetail: detail.replace(/\s+/g, " ").slice(0, 200), heartbeatAt: new Date().toISOString() };
    const nowMs = Date.now();
    if (!immediate && nowMs - lastSaveAt < throttleMs) return;
    lastSaveAt = nowMs;
    void store.save(wf).catch(() => undefined);
  };
  return (event) => {
    base?.(event);
    switch (event.type) {
      case "plan": {
        if (event.status === "created") onPlanCreated?.();
        touch(`plan ${event.status}${event.phaseId ? ` · phase ${event.phaseId}` : ""}: ${event.message}`, false);
        // One evidence entry per phase/status transition — an audit trail for the execution stage,
        // deduped so repeated same-phase events (task text, runtime forwards) do not spam the ledger.
        const key = `${event.phaseId ?? ""}:${event.status}`;
        if (event.phaseId && key !== lastEvidenceKey) {
          lastEvidenceKey = key;
          lastSaveAt = Date.now(); // appendEvidence saves the record itself — reset the throttle window.
          void store.appendEvidence(wf, "execution-progress", `${event.status}: ${event.phaseId} — ${event.message}`.replace(/\s+/g, " ").slice(0, 300)).catch(() => undefined);
        }
        return;
      }
      case "goal":
        touch(`goal ${event.status}${event.iteration !== undefined ? ` · iteration ${event.iteration}` : ""}: ${event.message}`, false);
        return;
      case "status":
        touch(event.message, false);
        return;
      case "permission-request":
        touch(`waiting: permission (${event.tool})`, true);
        return;
      case "user-question":
        touch("waiting: user question", true);
        return;
      case "permission-result":
      case "user-answer":
        touch("resumed after user response", true);
        return;
      default:
        return;
    }
  };
}

async function autopilotHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [raw, ...rest] = trimmed.split(/\s+/);
  const sub = (raw || "").toLowerCase();
  const store = resolveWorkflowStore(context);
  const now = () => new Date().toISOString();

  // Objective path: bootstrap the pipeline and run all stages end-to-end automatically.
  if (!AUTOPILOT_SUBCOMMANDS.has(sub)) {
    if (!trimmed) return { kind: "error", message: "Usage: /autopilot <objective>  (or: status | advance | skip | fail | report)" };
    if (context.settings.permissions.defaultMode === "readOnly") {
      // In readOnly, fall through to plan so we don't create workflow state.
      return planHandler(args, context);
    }

    // Plan 71 (I-6): fail fast with a clear message when the configured model is missing, instead of
    // spinning up the pipeline only to pause mid-run on a 404.
    const preflight = await preflightModelAvailable(context);
    if (preflight.error) return { kind: "error", message: preflight.error };
    const repeatedFailure = await repeatedAutopilotFailureMessage(store, context.session.id, trimmed);
    if (repeatedFailure) return { kind: "text", text: repeatedFailure };

    // Plan 122 §5.3 (RC-05): objective-aware exclusive start. A live autopilot drive for the SAME
    // objective is idempotent (return it, do not re-run); one for a DIFFERENT objective is refused so
    // we never spawn two competing durable drives for the session.
    const started = await store.startExclusive(context.session.id, "autopilot", trimmed, { stageNames: AUTOPILOT_STAGES });
    if (started.outcome === "busy") {
      /*
       * 막는 것은 옳다(경쟁하는 durable 드라이브 둘을 만들지 않는다). 그런데 **다음에 무엇을
       * 할지**까지 손이 닿아야 한다 — 실측에서 사용자는 이 문구대로 `/cancel` 을 치려다
       * `/cancle` 로 한 글자 틀려 또 막혔다(QA v58). 세 갈래를 글로 적고 버튼으로도 낸다.
       *
       * [기존 작업 이어서] 는 막고 있는 드라이브가 **지금 돌고 있지 않을 때만** 낸다 (종합 QA 2026-10-17, 사용자 요청).
       * id 는 `started.active.id` 로 이미 있다. 돌고 있으면 `/workflow resume` 이 아무것도 하지 않으므로 버튼을 내지
       * 않고 글도 그렇게 말한다. 사용자가 원하는 주 동작이라 맨 앞에 둔다. readOnly 는 위에서 plan 으로 빠지므로
       * 이 갈래에 오지 않는다 — 그 뒤에 모드를 바꿔 누르면 `/workflow resume` 의 readOnly 거절 문구가 보인다.
       */
      const objective = `${started.active.objective.slice(0, 60)}${started.active.objective.length > 60 ? "…" : ""}`;
      const resumeCommand = `/workflow resume ${started.active.id}`;
      const resumable = !autopilotDriveMayBeLive(started.active);
      return {
        kind: "text",
        text: [
          `An autopilot drive is already active for a different objective ("${objective}").`,
          "",
          "- `/workflow list` — 무엇이 막고 있는지 봅니다. 아무것도 취소하지 않습니다.",
          "- `/cancel` — 살아 있는 드라이브를 끝냅니다. 그 뒤에 새 목표로 다시 시작할 수 있습니다.",
          resumable
            ? `- \`${resumeCommand}\` — 버리지 않고 기존 작업을 마저 끝냅니다.`
            : `- 기존 드라이브는 지금 실행 중이라 \`${resumeCommand}\` 로 이어갈 것이 없습니다 — 끝나기를 기다리거나 \`/cancel\` 하세요.`,
        ].join("\n"),
        actions: [
          ...(resumable ? [{ labelKey: "workflow.resumeDrive", busyKey: "workflow.resuming", command: resumeCommand }] : []),
          { labelKey: "workflow.list", busyKey: "workflow.listing", command: "/workflow list" },
          { labelKey: "workflow.cancelDrive", busyKey: "workflow.cancelling", command: "/cancel" },
        ],
      };
    }
    if (started.outcome === "reused") {
      // 같은 레코드를 이 프로세스가 지금 몰고 있으면(연결 계획 재개 중) 이어서 버튼은 아무 일도 하지 않는다 — 아래 "이미 실행 중" 으로 답한다 (종합 QA 2026-10-17).
      if (started.record.status === "paused" && !autopilotDriveMayBeLive(started.record)) {
        return {
          kind: "text",
          text: `Autopilot ${started.record.id} is paused for this objective. Use /workflow resume ${started.record.id} to continue.`,
          actions: [
            {
              labelKey: "workflow.resumeDrive",
              busyKey: "workflow.resuming",
              command: `/workflow resume ${started.record.id}`,
            },
          ],
        };
      }
      return {
        kind: "text",
        text: `Autopilot is already running this objective (workflow ${started.record.id}). Use /autopilot status to check progress.`,
      };
    }
    const wf = started.record;
    const setStage = (name: string, status: WorkflowRecord["stages"][number]["status"]) => {
      const s = wf.stages.find((x) => x.name === name);
      if (s) {
        s.status = status;
        // Plan 83 (W-1): only stamp startedAt when the stage starts (or was never stamped) — the
        // completion path used to overwrite it, losing the stage's real start time/duration.
        if (status === "running" || !s.startedAt) s.startedAt = now();
        if (status !== "pending" && status !== "running" && status !== "paused") s.completedAt = now();
      }
    };
    // Plan 114 (R-1): ralplan runs NO consensus-planning round (Plan 101 F-3 was right about that),
    // but planHandler's pre-execution window (ambiguity gate rounds + the plan_decompose LLM turn)
    // still has to happen before any phase starts — and users were attributing that window's token
    // burn/heartbeat to silence in the wrong (already-"done") stage, since it had no home of its own.
    // Redefine ralplan as that pre-plan window: "running" while it's in flight, flipped to
    // "completed" (via onPlanCreated below) exactly when planHandler's decompose turn produces a
    // plan. Only claim the window exists when planHandler will actually attempt it — this mirrors
    // planHandler's own gate (isDocumentationObjective/llmDecomposition/secrets); the no-decompose
    // paths keep the honest "skipped" from Plan 101 since no window opens for them.
    let ralplanTransitioned = false;
    const onPlanCreated = (): void => {
      if (ralplanTransitioned) return;
      const ralplanStage = wf.stages.find((s) => s.name === "ralplan");
      if (ralplanStage?.status !== "running") return;
      ralplanTransitioned = true;
      setStage("ralplan", "completed");
      setStage("execution", "running");
      void store.save(wf).catch(() => undefined);
    };
    // Plan 83 (W-1/W-2): the execution/ralph stages are single awaits that can run for a long time;
    // mirror their plan/goal/permission progress into the workflow record so the card stays live.
    // Plan 88 (W-1): mark the pipeline autonomous so clarification gates never wait on a question
    // no one is going to answer.
    const pipelineContext: SlashCommandContext = {
      ...context,
      // Plan 131 R-10: the preflight substitution lives on THIS pipeline's settings copy only, so the
      // host's shared settings/profile objects (and every later chat turn) are left untouched.
      settings: settingsWithPreflightModel(context.settings, preflight),
      emit: workflowProgressEmitter(wf, store, context.emit, undefined, onPlanCreated),
      autonomous: true,
    };
    // Wrap the stage pipeline so an unexpected throw (an aborted/rejected await, store error, etc.) marks
    // the workflow failed instead of leaving it stuck "active" with no running process (zombie-workflow).
    // 종합 QA 2026-10-17: 이 드라이브가 도는 동안 이 프로세스의 집합에 올리고(아래 finally 에서 내린다), 레코드에
    // 이 프로세스의 pid 를 남긴다 — 다른 프로세스가 이 `active` 를 "멈춘 기록" 으로 오판해 재개하지 않게 한다.
    // pid 는 바로 아래 intake 증거가 저장한다.
    liveAutopilotDrives.add(wf.id);
    wf.meta = { ...wf.meta, drivePid: process.pid };
    try {
    setStage("intake", "completed");
    const willAttemptDecompose = !isDocumentationObjective(trimmed) && context.settings.plan.llmDecomposition && !!context.secrets;
    setStage("ralplan", willAttemptDecompose ? "running" : "skipped");
    // No window opens on the skip path — start execution immediately as before. On the decompose
    // path, execution stays pending until onPlanCreated fires (or the try/catch below fails the
    // whole workflow, in which case the pending stage is left for the operator to see where it stuck).
    if (!willAttemptDecompose) setStage("execution", "running");
    await store.appendEvidence(wf, "intake", `Objective: ${trimmed}`);

    // --- Stage: execution (plan decompose + run) ---
    const planResult = await planHandler(args, pipelineContext);
    // Plan 65 (RC-2): judge execution success against the SPECIFIC plan planHandler just ran (its
    // returned plan event carries the planId), not `allPlans.find(sessionId)`. The latter returned the
    // newest session plan — which could be a stale completed plan from a prior objective — so a no-op
    // execution (e.g. a reused paused plan that ran zero phases) was mis-reported as success and the
    // pipeline advanced to ralph. Tie the verdict to the plan that actually executed.
    const ranPlanId = planIdFromHandlerResult(planResult);
    const allPlans = await context.planStore.list();
    const latestPlan = (ranPlanId ? allPlans.find((p) => p.id === ranPlanId) : undefined) ??
      (context.session.currentPlanId ? allPlans.find((p) => p.id === context.session.currentPlanId) : undefined);
    // Plan 118 F-01: durably link the workflow to the plan it actually drove so /workflow resume can
    // re-enter THIS plan (F-02) and the UI can navigate to it — not just show the stage name.
    const effectivePlanId = ranPlanId ?? latestPlan?.id;
    if (effectivePlanId) {
      wf.links = { ...wf.links, planId: effectivePlanId, phaseId: latestPlan?.currentPhaseId };
      await store.save(wf);
    }
    // F-7 (Plan 104): a single no-op/narration/verifier-failure pause used to be given ONE retry here
    // by resuming the plan. That auto-retry is now absorbed into runPlanLoop itself — any "recoverable"
    // pauseKind is retried in-loop (bounded by maxConsecutivePhasePauses) before planHandler even
    // returns. If `latestPlan.status` is still "paused" at this point, step() classified it "user-gate"
    // or "budget" — a human decision or explicit /workflow resume is needed, so retrying blindly here
    // would just hit the identical gate again.
    const executionOutcome = classifyAutopilotExecution(latestPlan);
    const executionOk = executionOutcome === "completed";
    const executionPaused = executionOutcome === "paused";
    const awaitingReview = latestPlan?.status === "paused" && latestPlan.phases.some((phase) => phase.pendingReviewApproval);
    const stoppedByUser = planWasStoppedByUser(latestPlan);
    // Safety net: onPlanCreated (above) normally resolves ralplan the moment planHandler's decompose
    // path emits a "created" plan event. If that path exited without ever emitting one (no plan was
    // produced at all), ralplan would otherwise be left stuck "running" forever — resolve it here
    // using the same verdict as execution.
    if (wf.stages.find((s) => s.name === "ralplan")?.status === "running") setStage("ralplan", executionPaused ? "paused" : executionOk ? "completed" : "failed");
    setStage("execution", executionPaused ? "paused" : executionOk ? "completed" : "failed");
    await store.appendEvidence(wf, "execution", `Plan ${latestPlan?.status ?? "unknown"} (${latestPlan?.id ?? "n/a"})`);

    if (executionPaused) {
      const reviewPhase = latestPlan?.phases.find((phase) => phase.pendingReviewApproval);
      wf.status = "paused";
      // Plan 126 (S-03): three distinct resumable shapes — a review checkpoint, a user cancel, and
      // "paused for some other recoverable reason" (a tool/provider failure after work, a budget gate).
      // The third case previously could not be reached and fell through to the FAILED branch.
      const pausedReason = reviewPhase
        ? `Execution is waiting for review approval at phase ${reviewPhase.id}. Use /plan-execute approve ${reviewPhase.id}.`
        : stoppedByUser
          ? "Execution was paused because the run was stopped by the user."
          : `Execution paused and is resumable (plan ${latestPlan?.id ?? "unknown"}). Use /workflow resume ${wf.id}.`;
      wf.meta = { ...wf.meta, errorMessage: pausedReason };
      await store.save(wf);
      if (reviewPhase) {
        return {
          kind: "text",
          text: `Autopilot ${wf.id}: execution paused for review at phase ${reviewPhase.id}. Use /plan-execute approve ${reviewPhase.id} to continue; /workflow resume will not re-run a review checkpoint.`,
        };
      }
      if (stoppedByUser) {
        return {
          kind: "text",
          text: `Autopilot ${wf.id}: execution paused because the run was stopped by the user. Use /workflow resume ${wf.id} to continue.`,
        };
      }
      return {
        kind: "text",
        text: `Autopilot ${wf.id}: execution paused — the plan is resumable, not failed. Use /workflow resume ${wf.id} to continue; check /plan-execute status for the pause reason (a phase that already applied changes will ask you to approve or retry-phase it).`,
      };
    }

    if (!executionOk) {
      const fingerprint = autopilotFailureFingerprint("execution", latestPlan?.status, latestPlan?.events);
      wf.status = "failed";
      wf.meta = {
        ...wf.meta,
        errorMessage: `Execution stage failed (plan ${latestPlan?.status ?? "did not complete"}).`,
        autopilotFailureFingerprint: fingerprint,
      };
      await store.save(wf);
      await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} FAILED at execution`).catch(() => undefined);
      // Plan 64 (RC-5): when execution failed in a non-git workspace, the likely cause is the
      // worktree/delegation requirement — surface the concrete remedy instead of only "resume".
      const gitReady = await isGitRepository(context.session.workspaceRoot).catch(() => true);
      const gitHint = gitReady || !autopilotFailureSuggestsGitInit(latestPlan)
        ? ""
        : ` This workspace is not a git repository; parallel/delegated execution needs git — run \`git init\` (auto-init is attempted) or set parallelAgents.allowNonGit=true, then retry.`;
      // Plan 71 (I-4): when the cause is narration-without-tools, point at the real remedy (a
      // tool-calling model) instead of an endless resume loop that will hit the same wall.
      const noOp = latestPlan?.events?.some((e) => /no tool activity|identical text|looping/i.test(e.message)) ?? false;
      const modelHint = noOp
        ? ` The model returned narration without calling tools (even after forced-tool retries) — use a model that supports tool/function calling, or adjust plan.noToolRetryAttempts.`
        : "";
      return { kind: "text", text: `Autopilot ${wf.id}: execution stage failed (plan ${latestPlan?.status ?? "did not complete"}). Pipeline FAILED.\nUse /workflow resume ${wf.id} to retry.${gitHint}${modelHint}` };
    }

    // Plan 118 F-12: track verification-stage RUNTIME errors separately from intentional
    // not-configured skips. A runtime error (store/provider/process fault) must not be recorded as
    // "skipped" and must not let the pipeline report "completed" as if the check passed.
    const verificationErrors: string[] = [];
    // --- Stage: ralph (verification goal — bounded, optional) ---
    setStage("ralph", "running");
    await store.save(wf);
    if (context.settings.goal.enabled && context.secrets) {
      try {
        const ralphGoal = await context.goalStore.create(
          context.session.id,
          context.session.activeProfileId,
          `verify completion: ${trimmed}`,
          Math.min(context.settings.goal.maxIterations, 3),
          {
            // Plan 131 R-02: snapshot the user's goal SAFETY caps so the verification goal is bounded
            // the same way an interactive goal is. Without these the record leaves them `undefined`,
            // and GoalRuntime's `maxX !== undefined &&` guards evaluate false forever — the failure
            // caps the user configured were silently inert for this goal only.
            maxConsecutiveFailures: context.settings.goal.maxConsecutiveFailures,
            maxVerifierFailures: context.settings.goal.maxVerifierFailures,
            maxAutoContinues: context.settings.goal.maxAutoContinues,
            maxVerifierOutputBytes: context.settings.goal.maxVerifierOutputBytes,
            tokenBudget: context.settings.goal.tokenBudget,
            verifierCommand: context.settings.goal.verifierCommand,
            verifierTimeoutMs: context.settings.goal.verifierTimeoutMs,
            // The two POLICY knobs are deliberately NOT inherited (Plan 131 TRAP-4): ralph is an
            // optional unattended stage, so a strict interactive profile must not turn it into an
            // unfinishable goal (requireVerifierForComplete with no verifier pauses at iteration 0)
            // or park an autonomous pipeline on a human review gate.
            autoCompleteWithoutVerifier: true,
            requireVerifierForComplete: false,
            requireUserReviewOnNoVerifier: false,
            // GUI_Plan 06 §16.8: this goal belongs to the pipeline, not to the
            // user. Marking it keeps `goal.autoResumeOnStartup` from adopting it
            // next launch as though the user had written it.
            origin: "pipeline",
          },
        );
        // Plan 118 F-01/F-13: link the ralph verification goal to the workflow so the pipeline's
        // verification stage is traceable to the goal it ran.
        wf.links = { ...wf.links, goalId: ralphGoal.id };
        await store.save(wf);
        const ralphResult = await runGoalLoop(ralphGoal, pipelineContext);
        const ralphOk = ralphResult.goal.status === "completed";
        const ralphStoppedByUser = goalWasStoppedByUser(ralphResult.goal);
        setStage("ralph", ralphStoppedByUser ? "paused" : ralphOk ? "completed" : "failed");
        await store.appendEvidence(wf, "ralph", `Goal ${ralphResult.goal.status}: ${ralphResult.message}`);
        if (!ralphOk) {
          if (ralphStoppedByUser) {
            wf.status = "paused";
            wf.meta = {
              ...wf.meta,
              errorMessage: "Ralph verification was paused because the run was stopped by the user.",
            };
            await store.save(wf);
            return {
              kind: "text",
              text: `Autopilot ${wf.id}: ralph verification paused because the run was stopped by the user. Use /workflow resume ${wf.id} to continue.`,
            };
          }
          // Plan 131 R-03: a bounded/inconclusive ralph run is not a product failure. Two shapes reach
          // here and BOTH must be treated as "verification did not conclude", not "the product is
          // broken": a `paused` goal (progress-missing user-gate, budget) and a goal the runtime marked
          // `failed` purely because it ran out of its own iteration cap — ralph gets maxIterations
          // min(setting, 3), so exhausting it is the expected outcome of a slow verification, not a
          // verdict. Only a genuine failure verdict (consecutive/verifier failure caps) fails the
          // pipeline. User abort is handled above and stays a paused workflow needing explicit resume.
          const ralphExhaustedIterations = ralphResult.goal.lastStopReason === "max_iterations";
          if (ralphResult.goal.status === "paused" || ralphExhaustedIterations) {
            setStage("ralph", "skipped");
            await store.appendEvidence(wf, "ralph-inconclusive", `Ralph verification inconclusive (${ralphResult.message}); continuing to the next verification stage.`);
          } else {
            wf.status = "failed";
            wf.meta = {
              ...wf.meta,
              errorMessage: `Ralph verification failed: goal ${ralphResult.goal.status}.`,
              autopilotFailureFingerprint: `ralph:${ralphResult.goal.status}:${ralphResult.message.replace(/\s+/g, " ").slice(0, 240)}`,
            };
            await store.save(wf);
            await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} FAILED at ralph`).catch(() => undefined);
            return { kind: "text", text: `Autopilot ${wf.id}: ralph verification failed. Pipeline FAILED.\nUse /workflow resume ${wf.id} to retry.` };
          }
        }
      } catch (error) {
        // Plan 118 F-12: this stage WAS configured (goal.enabled + secrets) and threw at runtime —
        // that is a failure, not a skip. Record it distinctly so the pipeline does not report success.
        const reason = error instanceof Error ? error.message : String(error);
        setStage("ralph", "failed");
        verificationErrors.push(`ralph: ${reason}`);
        await store.appendEvidence(wf, "ralph-error", `Ralph verification runtime_error: ${reason.slice(0, 200)}`);
      }
    } else {
      setStage("ralph", "skipped");
      await store.appendEvidence(wf, "ralph-skip", "Ralph stage skipped (goal.enabled=false or no secrets).");
    }

    // --- Stage: ultraqa (quality verifier, optional) ---
    setStage("ultraqa", "running");
    await store.save(wf);
    const verifierCmd = context.settings.goal.verifierCommand;
    if (verifierCmd) {
      try {
        const verifierResult = await runVerifier(verifierCmd, context.session.workspaceRoot, context.settings.goal.verifierTimeoutMs ?? 30000, context.settings.goal.maxVerifierOutputBytes ?? 8192);
        const qaOk = verifierResult.ok;
        setStage("ultraqa", qaOk ? "completed" : "failed");
        await store.appendEvidence(wf, "ultraqa", `verifier ${qaOk ? "passed" : "failed"}: ${verifierResult.output.slice(0, 200)}`);
        if (!qaOk) {
          wf.status = "failed";
          wf.meta = {
            ...wf.meta,
            errorMessage: `UltraQA quality check failed: ${verifierResult.output.slice(0, 120)}`,
            autopilotFailureFingerprint: `ultraqa:failed:${verifierResult.output.replace(/\s+/g, " ").slice(0, 240)}`,
          };
          await store.save(wf);
          await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} FAILED at ultraqa`).catch(() => undefined);
          return { kind: "text", text: `Autopilot ${wf.id}: ultraqa quality check failed. Pipeline FAILED.\nUse /workflow resume ${wf.id} to retry.` };
        }
      } catch (error) {
        // Plan 118 F-12: a verifier RUNTIME fault (spawn/process/store error) is distinct from the
        // "no verifierCommand configured" skip below — record it as a failure, not a skip.
        const reason = error instanceof Error ? error.message : String(error);
        setStage("ultraqa", "failed");
        verificationErrors.push(`ultraqa: ${reason}`);
        await store.appendEvidence(wf, "ultraqa-error", `UltraQA runtime_error: ${reason.slice(0, 200)}`);
      }
    } else {
      setStage("ultraqa", "skipped");
      await store.appendEvidence(wf, "ultraqa-skip", "UltraQA skipped (no verifierCommand configured).");
    }

    // --- Stage: report ---
    setStage("report", "running");
    await store.save(wf);
    // Plan 118 F-12: if a verification stage errored at RUNTIME (not an intentional not-configured
    // skip), the pipeline must not report "completed" as though the check passed. Fail with a distinct
    // runtime_error fingerprint so /workflow resume retries rather than the run silently succeeding.
    if (verificationErrors.length > 0) {
      setStage("report", "failed");
      wf.status = "failed";
      wf.meta = {
        ...wf.meta,
        errorMessage: `Verification stage runtime_error (not a configuration skip): ${verificationErrors.join("; ").slice(0, 200)}`,
        autopilotFailureFingerprint: `verify-runtime-error:${verificationErrors.join(";").replace(/\s+/g, " ").slice(0, 240)}`,
      };
      await store.save(wf);
      await store.appendEvidence(wf, "report", `Pipeline FAILED: verification runtime_error — ${verificationErrors.join("; ").slice(0, 300)}`).catch(() => undefined);
      await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} FAILED (verification runtime error)`).catch(() => undefined);
      return { kind: "text", text: `Autopilot ${wf.id}: a verification stage errored at runtime (not a configuration skip). Pipeline FAILED.\nUse /workflow resume ${wf.id} to retry.\nStages: ${wf.stages.map((s) => `${s.name}:${s.status}`).join(" → ")}` };
    }
    const allEvidence = await store.readEvidence(wf.id);
    await store.appendEvidence(wf, "report", `Pipeline complete: ${allEvidence.length} evidence entries.`);
    setStage("report", "completed");
    wf.status = "completed";
    await store.save(wf);
    await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} COMPLETE: ${trimmed}`).catch(() => undefined);
    return { kind: "text", text: `Autopilot ${wf.id} COMPLETE — ${trimmed}\nStages: ${wf.stages.map((s) => `${s.name}:${s.status}`).join(" → ")}` };
    } catch (error) {
      // Zombie-workflow guard: an unexpected throw must not leave the pipeline stuck "active". Mark the
      // running stage + workflow failed, record the cause, and surface it so the run has a definitive end.
      // Plan 131 TRAP-6: a user Stop reaches this catch as a thrown abort. Recording that as `failed`
      // (with a failure fingerprint that repeatedAutopilotFailureMessage then counts toward the
      // restart block) misreports a deliberate cancellation — keep it a resumable `paused` instead.
      const reason = error instanceof Error ? error.message : String(error);
      const aborted = context.abortSignal?.aborted === true;
      for (const stage of wf.stages) {
        if (stage.status !== "running") continue;
        stage.status = aborted ? "paused" : "failed";
        if (!aborted) stage.completedAt = now();
      }
      wf.status = aborted ? "paused" : "failed";
      wf.meta = aborted
        ? { ...wf.meta, errorMessage: "Autopilot stopped by user (user_cancelled)." }
        : {
          ...wf.meta,
          errorMessage: `Autopilot pipeline errored: ${reason}`,
          autopilotFailureFingerprint: `pipeline-error:${reason.replace(/\s+/g, " ").slice(0, 240)}`,
        };
      await store.save(wf).catch(() => undefined);
      await store.appendEvidence(wf, aborted ? "pipeline-cancelled" : "pipeline-error", reason.slice(0, 500)).catch(() => undefined);
      if (aborted) {
        return { kind: "text", text: `Autopilot ${wf.id}: stopped by user. Use /workflow resume ${wf.id} to continue.` };
      }
      await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} FAILED (error)`).catch(() => undefined);
      return { kind: "error", message: `Autopilot ${wf.id} FAILED: ${reason}\nUse /workflow resume ${wf.id} to retry.` };
    } finally {
      liveAutopilotDrives.delete(wf.id);
    }
  }

  const wf = (await store.active(context.session.id)).filter((w) => w.kind === "autopilot")[0];
  if (!wf) return { kind: "error", message: "No active autopilot pipeline. Start one with /autopilot <objective>." };
  if (context.settings.permissions.defaultMode === "readOnly" && sub !== "status" && sub !== "report") {
    return { kind: "error", message: "Refused in readOnly mode: /autopilot writes pipeline state. Switch to workspaceWrite to proceed." };
  }
  const note = rest.join(" ").trim();

  if (sub === "status" || sub === "report") {
    const evidence = sub === "report" ? await store.readEvidence(wf.id) : undefined;
    const lines = wf.stages.map((s) => `- [${s.status}] ${s.name}`);
    const head = sub === "report"
      ? `Autopilot ${wf.id} report — ${wf.title} (${wf.status}, ${evidence!.length} evidence):`
      : `Autopilot ${wf.id} — ${wf.title} (${wf.status}):`;
    return { kind: "text", text: `${head}\n${lines.join("\n")}` };
  }

  const current = wf.stages.find((s) => s.status === "running") ?? wf.stages.find((s) => s.status === "pending");
  if (!current) return { kind: "text", text: `Autopilot ${wf.id} has no remaining stages (${wf.status}).` };

  if (sub === "fail") {
    current.status = "failed";
    current.completedAt = now();
    wf.status = "failed";
    wf.meta = { ...wf.meta, errorMessage: note ? `Stage ${current.name} failed: ${note}` : `Stage ${current.name} failed.` };
    await store.appendEvidence(wf, "stage-fail", `${current.name} failed${note ? `: ${note}` : ""}`);
    return { kind: "text", text: `Autopilot ${wf.id}: stage ${current.name} failed. Pipeline failed.` };
  }

  // advance | skip: close the current stage and open the next pending one (or complete the pipeline).
  current.status = sub === "skip" ? "skipped" : "completed";
  current.completedAt = now();
  await store.appendEvidence(wf, sub === "skip" ? "stage-skip" : "stage-advance", `${current.name} ${current.status}${note ? `: ${note}` : ""}`);
  const next = wf.stages.find((s) => s.status === "pending");
  if (next) {
    next.status = "running";
    next.startedAt = now();
    await store.save(wf);
    return { kind: "text", text: `Autopilot ${wf.id}: ${current.name} ${current.status} → ${next.name} running.` };
  }
  wf.status = "completed";
  await store.appendEvidence(wf, "autopilot-complete", "All stages done.");
  await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, "workflow-complete", `autopilot ${wf.id} COMPLETE`).catch(() => undefined);
  return { kind: "text", text: `Autopilot ${wf.id}: ${current.name} ${current.status}. Pipeline COMPLETE.` };
}

const TEAM_STAGES = ["team-plan", "team-prd", "team-exec", "team-verify", "team-fix"];

interface TeamTask {
  id: string;
  desc: string;
  worker?: string;
  status: "pending" | "assigned" | "done" | "failed";
  artifact?: string;
}

interface TeamMeta {
  objective: string;
  tasks: TeamTask[];
}

/**
 * Team pipeline (Plan 53 §4.3) over multi-edit's worktree-backed workers. Tracks the
 * team-plan→team-prd→team-exec→team-verify→team-fix stage machine plus a task queue: each task can
 * be assigned a worker and resolved with a result artifact descriptor. Slash-only (not auto-detected).
 */
async function teamHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [raw, ...rest] = trimmed.split(/\s+/);
  const sub = (raw || "status").toLowerCase();
  const store = resolveWorkflowStore(context);
  const now = () => new Date().toISOString();
  const writes = sub !== "status" && sub !== "artifacts";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /team writes pipeline state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "start" || sub === "create") {
    const objective = rest.join(" ").trim();
    if (!objective) return { kind: "error", message: "Usage: /team start <objective>" };
    const wf = await store.create(context.session.id, "team", objective, TEAM_STAGES);
    wf.meta = { objective, tasks: [] } satisfies TeamMeta as unknown as Record<string, unknown>;
    wf.stages[0].status = "running";
    wf.stages[0].startedAt = now();
    await store.appendEvidence(wf, "team-goal", `Team pipeline started: ${objective}`);
    return { kind: "text", text: `Team pipeline created: ${wf.id} — ${objective}. Add tasks with /team task <desc>.` };
  }

  const wf = (await store.active(context.session.id)).filter((w) => w.kind === "team")[0];
  if (!wf) return { kind: "error", message: "No active team pipeline. Start one with /team start <objective>." };
  const m = wf.meta as unknown as TeamMeta;
  const findTask = (id: string) => m.tasks.find((t) => t.id === id);

  if (sub === "task" || sub === "add") {
    const desc = rest.join(" ").trim();
    if (!desc) return { kind: "error", message: "Usage: /team task <desc>" };
    const task: TeamTask = { id: `t${m.tasks.length + 1}`, desc, status: "pending" };
    m.tasks.push(task);
    wf.meta = m as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "task-add", `${task.id}: ${desc}`);
    return { kind: "text", text: `Added ${task.id}: ${desc}` };
  }

  if (sub === "assign") {
    const task = findTask(rest[0]);
    const worker = rest.slice(1).join(" ").trim();
    if (!task) return { kind: "error", message: `No task "${rest[0]}". See /team status.` };
    if (!worker) return { kind: "error", message: "Usage: /team assign <id> <worker>" };
    task.worker = worker;
    task.status = "assigned";
    wf.meta = m as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "task-assign", `${task.id} → ${worker}`);
    return { kind: "text", text: `${task.id} assigned to ${worker}.` };
  }

  if (sub === "result") {
    const task = findTask(rest[0]);
    const artifact = rest.slice(1).join(" ").trim();
    if (!task) return { kind: "error", message: `No task "${rest[0]}". See /team status.` };
    if (!artifact) return { kind: "error", message: "Usage: /team result <id> <artifact descriptor>" };
    task.status = "done";
    task.artifact = artifact;
    wf.meta = m as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "task-result", `${task.id} done: ${artifact}`);
    return { kind: "text", text: `${task.id} done. Artifact: ${artifact}` };
  }

  if (sub === "fail") {
    const task = findTask(rest[0]);
    if (!task) return { kind: "error", message: `No task "${rest[0]}". See /team status.` };
    task.status = "failed";
    wf.meta = m as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "task-fail", `${task.id} failed${rest.slice(1).length ? `: ${rest.slice(1).join(" ")}` : ""}`);
    return { kind: "text", text: `${task.id} marked failed. Retry with /team retry ${task.id}.` };
  }

  if (sub === "retry") {
    const task = findTask(rest[0]);
    if (!task) return { kind: "error", message: `No task "${rest[0]}". See /team status.` };
    task.status = task.worker ? "assigned" : "pending";
    task.artifact = undefined;
    wf.meta = m as unknown as Record<string, unknown>;
    await store.appendEvidence(wf, "task-retry", `${task.id} reset to ${task.status}`);
    return { kind: "text", text: `${task.id} reset to ${task.status}.` };
  }

  if (sub === "artifacts") {
    const done = m.tasks.filter((t) => t.status === "done" && t.artifact);
    if (done.length === 0) return { kind: "text", text: "No result artifacts yet." };
    return { kind: "text", text: `Team ${wf.id} artifacts:\n${done.map((t) => `- ${t.id} (${t.worker ?? "?"}): ${t.artifact}`).join("\n")}` };
  }

  if (sub === "advance") {
    const current = wf.stages.find((s) => s.status === "running") ?? wf.stages.find((s) => s.status === "pending");
    if (!current) return { kind: "text", text: `Team ${wf.id} has no remaining stages (${wf.status}).` };
    current.status = "completed";
    current.completedAt = now();
    await store.appendEvidence(wf, "stage-advance", `${current.name} completed${rest.length ? `: ${rest.join(" ")}` : ""}`);
    const next = wf.stages.find((s) => s.status === "pending");
    if (next) {
      next.status = "running";
      next.startedAt = now();
      await store.save(wf);
      return { kind: "text", text: `Team ${wf.id}: ${current.name} completed → ${next.name} running.` };
    }
    wf.status = "completed";
    await store.appendEvidence(wf, "team-complete", "All stages done.");
    return { kind: "text", text: `Team ${wf.id}: ${current.name} completed. Pipeline COMPLETE.` };
  }

  if (sub === "cancel") {
    wf.status = "cancelled";
    await store.appendEvidence(wf, "team-cancel", "Team pipeline cancelled.");
    return { kind: "text", text: `Team ${wf.id} cancelled.` };
  }

  if (sub === "status") {
    const stageLines = wf.stages.map((s) => `- [${s.status}] ${s.name}`);
    const taskLines = m.tasks.length
      ? m.tasks.map((t) => `  - [${t.status}] ${t.id}${t.worker ? ` (${t.worker})` : ""}: ${t.desc}${t.artifact ? ` → ${t.artifact}` : ""}`)
      : ["  (no tasks)"];
    return { kind: "text", text: `Team ${wf.id} — ${m.objective} (${wf.status}):\n${stageLines.join("\n")}\nTasks:\n${taskLines.join("\n")}` };
  }

  return { kind: "error", message: `Unknown /team subcommand "${sub}". Use: start | task | assign | result | fail | retry | advance | artifacts | status | cancel.` };
}

/**
 * Render a compact one-line HUD (Plan 55 §5) from store snapshots — the same source of truth used by
 * VSIX cards and the CLI. Reads (never owns) runtime state: mode/profile/permission + active goal,
 * plan, multi-edit, and OMC workflows.
 */
async function renderHudStatus(context: SlashCommandContext): Promise<string> {
  const s = context.settings;
  const profile = s.profiles.find((p) => p.id === s.activeProfileId);
  const segments: string[] = [`mode:${s.mode}`];
  segments.push(profile ? `profile:${profile.label}(${profile.model || "?"})` : `profile:${s.activeProfileId}`);
  let perm = `perm:${s.permissions.defaultMode}`;
  if (s.mode === "run") perm += ` RUN:${s.run.autoApprove ? "auto" : "manual"}${s.run.confirmCritical ? "+confirmCritical" : ""}`;
  segments.push(perm);

  const active: string[] = [];
  const goal = await context.goalStore.active(context.session.id);
  if (goal) active.push(`goal(${goal.status})`);
  const plan = await context.planStore.active(context.session.id);
  if (plan) active.push(`plan(${plan.status})`);
  const meStore = context.multiEditStore ?? new MultiEditStore(workspaceStatePaths(context.session.workspaceRoot).multiEdit);
  const me = await meStore.active(context.session.id);
  if (me) active.push(`multi-edit(${me.status})`);
  segments.push(`active:${active.length ? " " + active.join(" ") : " none"}`);

  const workflows = await resolveWorkflowStore(context).active(context.session.id);
  if (workflows.length) {
    const counts = new Map<string, number>();
    for (const w of workflows) counts.set(w.kind, (counts.get(w.kind) ?? 0) + 1);
    segments.push(`wf: ${[...counts].map(([k, n]) => `${k}×${n}`).join(" ")}`);
  }
  // Plan 56 §6: surface an active rate-limit wait-until in the HUD.
  const rlWait = await new RateLimitWaitStore(context.session.workspaceRoot).get();
  if (rlWait) segments.push(`rate-limit: waiting until ${rlWait.waitingUntil}`);
  return `Connect | ${segments.join(" | ")}`;
}

async function hudHandler(_args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  return { kind: "text", text: await renderHudStatus(context) };
}

/**
 * Read-only OMC diagnostics (Plan 56 §3.2, Plan 52 #8). Reports OMC import source presence, `.omc`
 * compat state, Connect-native workflow state, and RUN/permission autonomy. Features that are not yet
 * implemented are reported as `n/a` rather than omitted, so the report is a faithful status map.
 */
async function renderOmcDoctor(context: SlashCommandContext): Promise<string> {
  const root = context.session.workspaceRoot;
  const s = context.settings;
  const ok = (b: boolean) => (b ? "ok" : "missing");
  const lines: string[] = ["OMC doctor (read-only):"];

  const importDir = path.join(root, "Import", "oh-my-claudecode-main");
  lines.push(`- OMC import source: ${existsSync(importDir) ? `ok (${importDir})` : "missing"}`);
  lines.push(`- .omc compat state: ${existsSync(path.join(root, ".omc")) ? "found" : "none"}`);

  const workflows = await resolveWorkflowStore(context).active(context.session.id);
  if (workflows.length) {
    const counts = new Map<string, number>();
    for (const w of workflows) counts.set(w.kind, (counts.get(w.kind) ?? 0) + 1);
    lines.push(`- Connect workflow state: ${workflows.length} active (${[...counts].map(([k, n]) => `${k}×${n}`).join(" ")})`);
  } else {
    lines.push("- Connect workflow state: no active workflows");
  }
  lines.push(`- Connect-native store: workflows/evidence under omc/ in the workspace data folder ${ok(existsSync(workspaceStatePaths(root).omc))}`);

  let runLine = `- RUN/permission autonomy: mode=${s.mode}, permission=${s.permissions.defaultMode}`;
  if (s.mode === "run") runLine += `, autoApprove=${s.run.autoApprove}, confirmCritical=${s.run.confirmCritical}`;
  if (s.permissions.defaultMode === "readOnly") runLine += " (readOnly — RUN auto-approve never overrides)";
  lines.push(runLine);
  lines.push("- HUD: available (/hud status)");

  // Plan 52 §6: permission audit aggregation from the persistent execution log (Plan 57).
  try {
    const execLog = new ExecutionLogStore(root);
    const permissions = (await execLog.readAll()).filter((e) => e.kind === "permission");
    if (permissions.length) {
      const approved = permissions.filter((e) => e.status === "approved").length;
      const denied = permissions.length - approved;
      // Aggregate by policyTag to surface which policy categories drove decisions.
      const tagCounts: Record<string, { approved: number; denied: number }> = {};
      for (const e of permissions) {
        for (const tag of e.policyTags ?? []) {
          const bucket = (tagCounts[tag] ??= { approved: 0, denied: 0 });
          if (e.status === "approved") bucket.approved++;
          else bucket.denied++;
        }
      }
      const tagSummary = Object.entries(tagCounts)
        .sort(([, a], [, b]) => (b.approved + b.denied) - (a.approved + a.denied))
        .slice(0, 6)
        .map(([tag, c]) => `${tag}(✓${c.approved}/✗${c.denied})`)
        .join(" ");
      lines.push(`- permission audit: ${permissions.length} decisions (approved ${approved} / denied ${denied})${tagSummary ? ` — by policy: ${tagSummary}` : ""} — see /logs search permission`);
    } else {
      lines.push("- permission audit: no recorded decisions (execution log empty or logging.execution disabled)");
    }
  } catch {
    lines.push("- permission audit: unavailable (execution log unreadable)");
  }

  lines.push("- provider advisor / notifications / rate-limit wait / Python REPL: n/a (not configured)");
  return lines.join("\n");
}

async function omcDoctorHandler(_args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  return { kind: "text", text: await renderOmcDoctor(context) };
}

/**
 * OMC setup (Plan 56 §3.1). Detects the OMC import source and previews importable skills/agents
 * WITHOUT overwriting any files; `apply` only records the detection result (external features default
 * off, CLAUDE.md never overwritten) to `.connect-code/omc/setup.json`.
 */
async function omcSetupHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const sub = (args.trim().split(/\s+/)[0] || "preview").toLowerCase();
  const root = context.session.workspaceRoot;
  const importDir = path.join(root, "Import", "oh-my-claudecode-main");
  const hasSource = existsSync(importDir);
  const setupFile = path.join(workspaceStatePaths(root).omc, "setup.json");

  if (sub === "status") {
    if (!existsSync(setupFile)) return { kind: "text", text: "No OMC setup recorded. Run /omc-setup apply." };
    return { kind: "text", text: await readFileText(setupFile) };
  }

  // P1-7: enumerate importable artifacts (names, not just counts) only when the source exists.
  let skillList: string[] = [];
  let agentList: string[] = [];
  if (hasSource) {
    try {
      const { readdir } = await import("node:fs/promises");
      const skillsDir = path.join(importDir, "skills");
      if (existsSync(skillsDir)) skillList = (await readdir(skillsDir, { withFileTypes: true })).filter((d) => d.isDirectory()).map((d) => d.name);
      const agentsDir = path.join(importDir, "agents");
      if (existsSync(agentsDir)) agentList = (await readdir(agentsDir)).filter((f) => f.endsWith(".md")).map((f) => f.replace(/\.md$/, ""));
    } catch {
      // enumeration is best-effort; report what we can
    }
  }
  const summary = `OMC source: ${hasSource ? importDir : "missing"} | importable skills: ${skillList.length}, agents: ${agentList.length} | external features default OFF | CLAUDE.md not overwritten`;

  if (sub === "preview") {
    return { kind: "text", text: `OMC setup preview (no changes written):\n- ${summary}\n- record with /omc-setup apply` };
  }

  if (sub === "apply") {
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /omc-setup apply writes setup.json. Switch to workspaceWrite to proceed." };
    }
    const record = {
      generated: new Date().toISOString(),
      omcSource: hasSource ? importDir : null,
      importableSkills: skillList.length,
      importableAgents: agentList.length,
      skillNames: skillList,
      agentNames: agentList,
      externalDefaultsOff: true,
      claudeMdOverwritten: false,
      applied: true,
    };
    await mkdir(path.dirname(setupFile), { recursive: true });
    await writeFile(setupFile, JSON.stringify(record, null, 2), "utf8");
    return { kind: "text", text: `OMC setup recorded to ${displayDataPath(setupFile)}.\n- ${summary}\n- Skills: ${skillList.join(", ") || "(none)"}\n- Agents: ${agentList.join(", ") || "(none)"}` };
  }

  return { kind: "error", message: `Unknown /omc-setup subcommand "${sub}". Use: preview | apply | status.` };
}

async function readFileText(file: string): Promise<string> {
  const { readFile } = await import("node:fs/promises");
  return readFile(file, "utf8");
}

interface BenchMetrics {
  total: number;
  completed: number;
  failed: number;
  cancelled: number;
  active: number;
  evidence: number;
}

/**
 * OMC workflow benchmark harness (Plan 56 §7). Computes lightweight metrics from the workflow store
 * (counts by status + total evidence), can save them as a baseline, and compares the current run
 * against the saved baseline. Heavy prompt/eval benchmarks remain manual `npm run bench:*` commands.
 */
async function omcBenchHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const sub = (args.trim().split(/\s+/)[0] || "run").toLowerCase();
  const store = resolveWorkflowStore(context);
  const baselineFile = path.join(workspaceStatePaths(context.session.workspaceRoot).omc, "benchmark-baseline.json");

  const workflows = await store.listBySession(context.session.id);
  const metrics: BenchMetrics = { total: workflows.length, completed: 0, failed: 0, cancelled: 0, active: 0, evidence: 0 };
  for (const w of workflows) {
    if (w.status === "completed") metrics.completed += 1;
    else if (w.status === "failed") metrics.failed += 1;
    else if (w.status === "cancelled") metrics.cancelled += 1;
    else metrics.active += 1;
    metrics.evidence += w.evidenceCount;
  }
  const fmt = (m: BenchMetrics) => `workflows ${m.total} (completed ${m.completed}, failed ${m.failed}, cancelled ${m.cancelled}, active ${m.active}), evidence ${m.evidence}`;

  if (sub === "run") {
    return { kind: "text", text: `OMC benchmark (current): ${fmt(metrics)}` };
  }

  if (sub === "save") {
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /omc-bench save writes a baseline. Switch to workspaceWrite to proceed." };
    }
    await mkdir(path.dirname(baselineFile), { recursive: true });
    await writeFile(baselineFile, JSON.stringify({ savedAt: new Date().toISOString(), metrics }, null, 2), "utf8");
    return { kind: "text", text: `OMC benchmark baseline saved: ${fmt(metrics)}` };
  }

  if (sub === "compare") {
    if (!existsSync(baselineFile)) return { kind: "text", text: "No baseline saved. Run /omc-bench save first." };
    const baseline = JSON.parse(await readFileText(baselineFile)) as { metrics: BenchMetrics };
    const diff = (k: keyof BenchMetrics) => {
      const d = metrics[k] - baseline.metrics[k];
      return `${k} ${baseline.metrics[k]}→${metrics[k]} (${d >= 0 ? "+" : ""}${d})`;
    };
    const keys: (keyof BenchMetrics)[] = ["total", "completed", "failed", "cancelled", "active", "evidence"];
    return { kind: "text", text: `OMC benchmark compare vs baseline:\n${keys.map(diff).map((s) => `- ${s}`).join("\n")}` };
  }

  return { kind: "error", message: `Unknown /omc-bench subcommand "${sub}". Use: run | save | compare.` };
}

/**
 * Skillify / generated-skill management (Plan 54 §7). Candidates are written as review artifacts and
 * are never auto-activated; `promote` only flips a status flag and is blocked when the candidate looks
 * like it contains secrets.
 */
async function skillHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "list").toLowerCase();
  const store = new GeneratedSkillStore(context.session.workspaceRoot);
  const writes = sub === "add" || sub === "promote" || sub === "disable" || sub === "learn";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /skill writes artifact state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "list") {
    const sourceIdx = rest.indexOf("--source");
    const source = sourceIdx >= 0 ? (rest[sourceIdx + 1] ?? "").toLowerCase() : "generated";
    if (source === "omc") {
      const omc = await new OmcSkillRegistry(context.session.workspaceRoot).list();
      if (omc.length === 0) return { kind: "text", text: "No OMC bundled skills found (Import/oh-my-claudecode-main/skills missing)." };
      return { kind: "text", text: `OMC bundled skills (${omc.length}, source=omc):\n${omc.map((s) => `- ${s.name}${s.description ? `: ${s.description}` : ""}`).join("\n")}` };
    }
    const skills = await store.list();
    if (skills.length === 0) return { kind: "text", text: "No generated skills. Capture one with /skill add <name> <description>." };
    return { kind: "text", text: `Generated skills:\n${skills.map((s) => `- [${s.status}] ${s.name}: ${s.description}`).join("\n")}` };
  }

  if (sub === "add") {
    const name = rest[0];
    const description = rest.slice(1).join(" ").trim();
    if (!name || !description) return { kind: "error", message: "Usage: /skill add <name> <description>" };
    try {
      const entry = await store.create(name, description);
      // QA v60: 저장된 이름이 사용자가 친 것과 다르면 **그 사실을 먼저 말한다.** 종전에는
      // `배포-check` 가 말없이 `check` 로 저장돼, 목록에 사용자가 짓지 않은 이름이 떴다.
      const renamed = entry.name !== name ? `Stored as "${entry.name}" (the name was normalized from "${name}" for the artifact path). ` : "";
      return { kind: "text", text: `${renamed}Captured draft skill "${entry.name}" (review artifact, not active). Inspect with /skill inspect ${entry.name}, promote after review with /skill promote ${entry.name}.` };
    } catch (error) {
      return { kind: "error", message: (error as Error).message };
    }
  }

  if (sub === "inspect") {
    const content = await store.read(rest[0] ?? "");
    if (!content) return { kind: "error", message: `No generated skill "${rest[0]}". See /skill list.` };
    return { kind: "text", text: content };
  }

  if (sub === "learn") {
    // Plan 54 §7: extract reusable-pattern candidates from captured notepad memory (priority+working)
    // as DRAFT review artifacts. Never auto-activated; secret-bearing or duplicate notes are skipped.
    const notepad = new NotepadStore(context.session.workspaceRoot);
    const md = await notepad.render();
    const noteLines = md
      .split("\n")
      .filter((l) => l.startsWith("- ") && l.trim() !== "- (empty)")
      .map((l) => l.slice(2).trim());
    let created = 0;
    let skipped = 0;
    for (const note of noteLines) {
      if (looksLikeSecret(note)) {
        skipped += 1;
        continue;
      }
      const name = note.split(/\s+/).slice(0, 4).join("-");
      try {
        await store.create(name, note);
        created += 1;
      } catch {
        skipped += 1; // duplicate name or invalid → skip
      }
    }
    if (created === 0 && skipped === 0) return { kind: "text", text: "Nothing to learn: no notepad entries found. Capture notes with /notepad working <text>." };
    return { kind: "text", text: `Learned ${created} draft skill candidate(s) from notepad (${skipped} skipped). Review with /skill list, promote with /skill promote <name>.` };
  }

  if (sub === "promote") {
    const entry = await store.get(rest[0] ?? "");
    if (!entry) return { kind: "error", message: `No generated skill "${rest[0]}". See /skill list.` };
    const content = (await store.read(entry.name)) ?? "";
    if (looksLikeSecret(content)) {
      return { kind: "error", message: `Promotion blocked: "${entry.name}" appears to contain secrets. Remove them before promoting (Plan 54 §7: no secrets).` };
    }
    await store.setStatus(entry.name, "promoted");
    // 승격된 생성 스킬은 `loadRuntimeSkillCatalog`(→ `SkillIndex.addPromotedGenerated`)가 카탈로그에 넣는다.
    // 예전 문구 "not wired into the live loader" 는 그 배선이 생긴 뒤에도 남아 있었다(2026-10-18 확인).
    return { kind: "text", text: `Promoted "${entry.name}". It joins the skill catalog from the next run (an existing skill with the same name still wins).` };
  }

  if (sub === "disable") {
    const updated = await store.setStatus(rest[0] ?? "", "disabled");
    if (!updated) return { kind: "error", message: `No generated skill "${rest[0]}". See /skill list.` };
    return { kind: "text", text: `Disabled "${updated.name}".` };
  }

  return { kind: "error", message: `Unknown /skill subcommand "${sub}". Use: add | learn | list | inspect | promote | disable.` };
}

/** Notepad memory (Plan 55 §3.1): priority/working/manual tiers with read/write/prune/stats. */
async function notepadHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "read").toLowerCase();
  const store = new NotepadStore(context.session.workspaceRoot);
  const writes = sub !== "read" && sub !== "stats";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /notepad writes memory state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "read") return { kind: "text", text: await store.render() };

  if (sub === "stats") {
    const s = await store.stats();
    return { kind: "text", text: `Notepad: priority ${s.priority}, working ${s.working}, manual ${s.manual}.` };
  }

  if ((NOTEPAD_TIERS as string[]).includes(sub)) {
    const text = rest.join(" ").trim();
    if (!text) return { kind: "error", message: `Usage: /notepad ${sub} <text>` };
    await store.write(sub as NotepadTier, text);
    return { kind: "text", text: `Noted in ${sub}: ${text}` };
  }

  if (sub === "prune") {
    const tier = (NOTEPAD_TIERS as string[]).includes((rest[0] ?? "").toLowerCase()) ? (rest[0].toLowerCase() as NotepadTier) : "all";
    const keepArg = (NOTEPAD_TIERS as string[]).includes((rest[0] ?? "").toLowerCase()) ? rest[1] : rest[0];
    const keep = Number(keepArg);
    if (!Number.isFinite(keep) || keep < 0) return { kind: "error", message: "Usage: /notepad prune [priority|working|manual|all] <keep>" };
    const removed = await store.prune(tier, keep);
    return { kind: "text", text: `Pruned ${removed} entr${removed === 1 ? "y" : "ies"} from ${tier} (kept ${keep}).` };
  }

  return { kind: "error", message: `Unknown /notepad subcommand "${sub}". Use: read | priority | working | manual | prune | stats.` };
}

/** Project memory (Plan 55 §3.2): durable notes + directives. Directives are not auto-promoted to policy. */
async function projectMemoryHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "read").toLowerCase();
  const store = new ProjectMemoryStore(context.session.workspaceRoot);
  const writes = sub === "note" || sub === "directive";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /project-memory writes memory state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "read") return { kind: "text", text: await store.render() };

  if (sub === "stats") {
    const s = await store.stats();
    return { kind: "text", text: `Project memory: ${s.notes} note(s), ${s.directives} directive(s).` };
  }

  if (sub === "note" || sub === "directive") {
    const text = rest.join(" ").trim();
    if (!text) return { kind: "error", message: `Usage: /project-memory ${sub} <text>` };
    if (sub === "directive") await store.addDirective(text);
    else await store.addNote(text);
    return { kind: "text", text: `Recorded ${sub}: ${text}` };
  }

  return { kind: "error", message: `Unknown /project-memory subcommand "${sub}". Use: read | note | directive | stats.` };
}

/**
 * Trace (Plan 55 §4): timeline and summary over the workflow evidence ledgers. `summary` aggregates
 * event counts by evidence kind and by workflow kind; `timeline` lists the most recent events in time
 * order (bounded by a limit, summaries truncated) so large ledgers return excerpts, not full dumps.
 */
async function traceHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "summary").toLowerCase();
  const store = resolveWorkflowStore(context);
  const workflows = await store.listBySession(context.session.id);

  // Collect evidence across all session workflows, tagged with the owning workflow.
  const events: { ts: string; kind: string; summary: string; wfKind: string; wfId: string }[] = [];
  for (const wf of workflows) {
    for (const e of await store.readEvidence(wf.id)) {
      events.push({ ts: e.timestamp, kind: e.kind, summary: e.summary, wfKind: wf.kind, wfId: wf.id });
    }
  }
  events.sort((a, b) => a.ts.localeCompare(b.ts));

  if (sub === "summary") {
    if (events.length === 0) return { kind: "text", text: "No workflow trace yet." };
    const byKind = new Map<string, number>();
    const byWf = new Map<string, number>();
    for (const e of events) {
      byKind.set(e.kind, (byKind.get(e.kind) ?? 0) + 1);
      byWf.set(e.wfKind, (byWf.get(e.wfKind) ?? 0) + 1);
    }
    const fmt = (m: Map<string, number>) => [...m].sort((a, b) => b[1] - a[1]).map(([k, n]) => `${k}×${n}`).join(" ");
    return { kind: "text", text: `Trace summary: ${events.length} events across ${workflows.length} workflow(s).\n- by workflow: ${fmt(byWf)}\n- by event: ${fmt(byKind)}` };
  }

  if (sub === "timeline") {
    if (events.length === 0) return { kind: "text", text: "No workflow trace yet." };
    const limit = Math.min(100, Math.max(1, Number(rest[0]) || 20));
    const recent = events.slice(-limit);
    const lines = recent.map((e) => `${e.ts} ${e.wfKind}/${e.wfId} ${e.kind}: ${e.summary.slice(0, 80)}`);
    return { kind: "text", text: `Trace timeline (last ${recent.length} of ${events.length}):\n${lines.join("\n")}` };
  }

  return { kind: "error", message: `Unknown /trace subcommand "${sub}". Use: summary | timeline [limit].` };
}

/** Plan 57 §3.3: best-effort slash-command audit to the execution log. Never throws into the command path. */
async function auditSlashCommand(context: SlashCommandContext, name: string, durationMs: number, result: SlashCommandResult | undefined): Promise<void> {
  if (!context.settings.logging?.execution.enabled) return;
  try {
    const store = new ExecutionLogStore(context.session.workspaceRoot, context.settings.logging.execution.maxEntryBytes);
    /*
     * `scope: "session"` (GUI_Plan 46 G13/S10-B).
     *
     * 실측: 전체 엔트리의 75%가 `runId` 없이 남아 있고 그 대부분이 여기서 나온다. 손실처럼
     * 보였지만 아니다 — `/status`나 `/help`는 run 안에서 돌지 않으므로 붙일 id 자체가 없다.
     * `SlashCommandContext`에도 runId가 없다(확인함). 없는 값을 지어내는 것이 갭보다 나쁘므로,
     * "해당 없음"을 명시해 "누락"과 구분한다.
     */
    await store.record({ kind: "slash-command", name: `/${name}`, status: result?.kind ?? "none", durationMs, sessionId: context.session.id, scope: "session" });
  } catch {
    // Auditing must never break command execution.
  }
}

/**
 * Fold runs of identical consecutive entries for display (GUI_Plan 46 S11).
 *
 * ## 왜 쓰기가 아니라 읽기에서 접는가
 *
 * §22.4는 `slash-command`가 전체 엔트리의 71%이고 그중 `/brain` 하나가 55%라는 것을 측정했다.
 * 그 엔트리는 `status:"text"`에 `summary`가 없는, 사실상 카운터다. 원래 계획은 **쓰기 시점에**
 * 접어 `repeat: N`을 싣는 것이었다.
 *
 * S9 실측 후 그 근거가 사라졌다. 압축의 목적은 총량과 조회 비용이었는데, 자동 prune(S10-C)이
 * 총량을 30일로 묶었고 streaming reader(S3)가 `tail`을 65 ms → 3.7 ms로 만들었다. 남은 것은
 * **읽을 때의 소음**뿐이고, 그것은 표시에서 접으면 된다.
 *
 * 읽기에서 접는 쪽이 되돌릴 수 있다: 파일은 그대로이므로 감사 기록이 온전하고, 접는 규칙이
 * 틀렸다고 판명되면 표시만 바꾸면 된다. 쓰기에서 접으면 잃은 엔트리는 돌아오지 않는다.
 */
export function foldRepeats(entries: readonly ExecutionLogEntry[]): Array<{ entry: ExecutionLogEntry; repeat: number }> {
  const folded: Array<{ entry: ExecutionLogEntry; repeat: number }> = [];
  for (const entry of entries) {
    const previous = folded[folded.length - 1];
    // 같은 종류·이름·상태·요약이 연달아 나온 것만 접는다. 시각과 소요는 달라도 되지만
    // 내용이 다르면 접지 않는다 — 접힌 줄이 사실을 감추면 안 된다.
    const same = previous
      && previous.entry.kind === entry.kind
      && previous.entry.name === entry.name
      && previous.entry.status === entry.status
      && previous.entry.summary === entry.summary
      && previous.entry.runId === entry.runId;
    if (same) previous.repeat += 1;
    else folded.push({ entry, repeat: 1 });
  }
  return folded;
}

/** Execution log query (Plan 57 §3.5): tail / search / run / stats over the persistent JSONL log; prune. */
/**
 * How much is left in the location execution logs used to use (9회차 C-7).
 *
 * Returns undefined when the folder is absent — the ordinary case, and the one where saying
 * nothing is right. Best-effort: a directory this cannot read is reported as absent rather than
 * failing a status command.
 */
async function legacyLogDirSize(workspaceRoot: string): Promise<{ files: number; bytes: number } | undefined> {
  const dir = path.join(workspaceRoot, ".connect-code", "logs");
  const { readdir, stat } = await import("node:fs/promises");
  const names = await readdir(dir).catch(() => undefined);
  if (!names || names.length === 0) return undefined;
  let bytes = 0;
  let files = 0;
  for (const name of names) {
    const info = await stat(path.join(dir, name)).catch(() => undefined);
    if (!info?.isFile()) continue;
    files += 1;
    bytes += info.size;
  }
  return files > 0 ? { files, bytes } : undefined;
}

/**
 * Plan 171 §7 구독 (b): 슬래시 명령의 `plan` · `goal` 사건(PlanOrchestrator · GoalRuntime 은 슬래시 `context.emit` 으로만 낸다)을 세션 저널에
 * 싣는다. 세 호스트(CLI · VSIX · 데스크톱 — VS2022 는 CLI 경로)가 모두 이 `execute` 를 지나므로 한 곳에서 감싼다. 나머지 사건은 구독 (a)
 * (런타임 emit)가 맡고, 두 경로를 지나는 사건은 dedupe 키가 1건으로 만든다. 저장소 · 저널이 꺼져 있거나 `emit` 이 없으면 문맥을 그대로
 * 돌려준다(D-14 — 아무것도 바뀌지 않는다). 저널은 첫 plan · goal 사건에서야 연다.
 */
function withSlashJournal(context: SlashCommandContext): SlashCommandContext {
  const emit = context.emit;
  const storeSettings = context.settings.contextStore;
  if (!emit || storeSettings?.enabled !== true || storeSettings.journal?.enabled !== true) return context;
  const handle = contextStoreHandleFor({ settings: context.settings, workspaceRoot: context.session.workspaceRoot, ...runtimeContextStoreOptions(context) });
  if (!handle) return context;
  let recorder: RunJournal | null | undefined;
  return {
    ...context,
    emit: (event: RuntimeEvent) => {
      emit(event);
      if (event.type !== "plan" && event.type !== "goal") return;
      try {
        if (recorder === undefined) {
          const journal = handle.journal();
          recorder = journal
            ? new RunJournal({ journal, sessionId: context.session.id, runId: `slash:${randomUUID()}`, workspaceRoot: context.session.workspaceRoot, extractRules: false })
            : null;
        }
        recorder?.slashEvent(event);
      } catch {
        // 기록은 슬래시 명령을 멈추지 않는다.
      }
    },
  };
}

/**
 * 슬래시 명령이 만드는 런타임(goal · plan-execute · workflow …)에 호스트의 저장소 정보를 그대로 넘긴다 (Plan 168 §15).
 * 호스트가 넘기지 않았으면 빈 객체 — `createRuntimeEnvironment` 옵션이 예전과 같다.
 */
function runtimeContextStoreOptions(context: SlashCommandContext): { workspaceExplicit?: boolean; contextStoreHost?: ContextStoreHostInfo } {
  return {
    ...(context.workspaceExplicit !== undefined ? { workspaceExplicit: context.workspaceExplicit } : {}),
    ...(context.contextStoreHost ? { contextStoreHost: context.contextStoreHost } : {}),
  };
}

/**
 * `/context-store` (Plan 168 §12).
 *
 * - `status`(기본): 가용성 · 위치(상대) · 스키마 · 세대 · 원장 수. 꺼져 있으면 열지 않고 "꺼짐(이유)" 만 말한다(D-14 예외 표).
 * - `doctor [--integrity]`: 전체 점검 — 아무것도 지우거나 고치지 않는다. `integrity_check` 는 `--integrity` 때만.
 * - `backup`: 온라인 백업(§13) — 쓰기다. 데스크톱은 거절한다(`readOnlySlashCommands`).
 * - `doctor --quarantine`: 연결을 닫고 DB 를 `store.sqlite.corrupt-<시각>` 으로 옮긴다(삭제 없음). 다음 실행이 새 세대로 연다. 쓰기다.
 * - `doctor --rebuild-fts`: FTS 두 벌을 청크 표에서 다시 만든다(`rebuildContextStoreFts`). 쓰기다 — 데스크톱은 거절한다.
 *
 * 출력은 `key: value` 줄이고 값만 화면 언어로 옮긴다(`formatDoctorReport` 와 같은 경계). 원문 오류 · 절대 경로를 싣지 않는다.
 */
async function contextStoreHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [rawSub, ...rest] = args.trim().split(/\s+/).filter(Boolean);
  const sub = (rawSub ?? "status").toLowerCase();
  const handle = new ContextStoreHandle({
    settings: context.settings.contextStore ?? defaultContextStoreSettings(),
    workspaceRoot: context.session.workspaceRoot,
    ...(context.workspaceExplicit !== undefined ? { workspaceExplicit: context.workspaceExplicit } : {}),
    ...context.contextStoreHost,
  });
  const language = context.settings.language;
  const render = (lines: string[]): SlashCommandResult => ({
    kind: "text",
    text: lines.map((line) => {
      const at = line.indexOf(": ");
      return at < 0 ? localizeRuntimeMessage(line, language) : `${line.slice(0, at)}: ${localizeRuntimeMessage(line.slice(at + 2), language)}`;
    }).join("\n"),
  });
  const errorCode = (error: unknown): string => (error instanceof ContextStoreError ? error.detailCode ?? error.code : "UNKNOWN");
  if (sub === "status") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
  if (sub === "doctor") {
    if (rest.some((token) => token.toLowerCase() === "--quarantine")) {
      const opened = handle.active ? handle.store() : undefined;
      if (!opened) return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
      const moved = opened.store.quarantineByRequest();
      return render([moved.ok
        ? `context-store.quarantine: ${moved.relativeFile} - the next run opens a new store generation`
        : `context-store.quarantine: not moved (${moved.detailCode})`]);
    }
    if (rest.some((token) => token.toLowerCase() === "--rebuild-fts")) {
      // Plan 168 §12(갭 보고서 3.2): FTS 두 벌을 청크 표에서 다시 만든다 — 쓰기다. 데스크톱은 조회만(위 `readOnlySlashCommands` 와 같은 경계).
      if (handle.host === "desktop") return render(["context-store.ftsRebuild: not run - it writes the search index; run it from the CLI or VS Code"]);
      const rebuilt = await rebuildContextStoreFts(handle, { confirmed: rest.some((token) => token.toLowerCase() === "--yes") });
      if (!rebuilt.ok && rebuilt.detailCode === "unavailable") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
      // 리뷰 L7: 큰 색인은 재구축 동안 쓰기 잠금을 오래 쥔다 — 확인(`--yes`) 없이는 하지 않고 수 · 소요만 말한다.
      if (!rebuilt.ok && rebuilt.detailCode === "confirm-large") return render([`context-store.ftsRebuild: not run - ${rebuilt.chunks ?? 0} chunks; rebuilding holds the store's write lock for minutes (about 75 s per 50,000 chunks measured); run again with --yes`]);
      return render([rebuilt.ok
        ? `context-store.ftsRebuild: rebuilt ${rebuilt.chunks} chunks, integrity ${rebuilt.integrity} (${Math.round(rebuilt.elapsedMs / 100) / 10} s)`
        : `context-store.ftsRebuild: not run (${rebuilt.detailCode})`]);
    }
    return render(formatContextStoreDoctor(await runContextStoreDoctor(handle, { integrity: rest.some((token) => token.toLowerCase() === "--integrity"), compactionBlocks: context.settings.contextWindow.compaction.blocks ?? "off" }), handle.host));
  }
  if (sub === "backup") {
    const opened = handle.active ? handle.store() : undefined;
    if (!opened || opened.store.availability().state !== "available") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
    try {
      const result = await opened.store.backup();
      return render([`context-store.backup: ${result.relativeDir} (${result.blobCount} blobs, ${result.missingBlobs} missing, db ${result.dbBytes} bytes)`]);
    } catch (error) {
      return { kind: "error", message: `context-store.backup: failed (${errorCode(error)})` };
    }
  }
  // Plan 170 §9: 사람용 검색(읽기) — 모델 도구와 같은 서비스 · 같은 범위(현재 세션 · 브랜치). 결과 본문은 snippet(저장본 = redacted 본)뿐이다.
  if (sub === "search") {
    const query = rest.join(" ").trim();
    if (!query) return { kind: "error", message: "Usage: /context-store search <query>" };
    const opened = handle.active ? handle.store() : undefined;
    const indexer = handle.active ? handle.indexer() : undefined;
    if (!opened || !indexer || opened.store.availability().state !== "available") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
    const search = context.settings.contextStore?.search;
    const result = await searchContextStore({ queries: [query] }, {
      store: opened.store,
      scope: opened.scope,
      indexer,
      workspaceRoot: context.session.workspaceRoot,
      sessionId: context.session.id,
      limits: { maxQueries: search?.maxQueries ?? 5, topK: search?.topK ?? 4, maxTotalTokens: search?.maxTotalTokens ?? 2_400, stalePolicy: search?.stalePolicy ?? "mark" },
      journalEnabled: handle.journalEnabled,
      // Plan 172: 블록 모드면 활성 블록의 요약 · 사실도 찾는다.
      blocksEnabled: context.settings.contextWindow.compaction.blocks === "auto",
    });
    if (!result.ok) return { kind: "error", message: `context-store.search: ${result.error}` };
    const lines = [`context-store.search: ${result.hits.length} hits (pending ${result.pendingIndex})`];
    for (const hit of result.hits) {
      lines.push(`context-store.hit: ${hit.score.toFixed(2)} ${hit.source} L${hit.lineStart}-${hit.lineEnd}${hit.stale ? " (stale)" : ""}${hit.historical ? " (historical)" : ""} ${hit.artifactId ?? hit.messageId ?? hit.eventId ?? hit.blockId ?? ""}`);
      lines.push(`  ${hit.snippet.replace(/\s+/g, " ").slice(0, 200)}`);
    }
    for (const note of result.notes) lines.push(`context-store.note: ${note}`);
    return render(lines);
  }
  // Plan 170 §6.1: 작업공간 폴더 색인(쓰기 — 데스크톱은 거절한다, `readOnlySlashCommands`). 경로는 작업공간 안만.
  if (sub === "index") {
    const opened = handle.active ? handle.store() : undefined;
    if (!opened || opened.store.availability().state !== "available") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
    // 리뷰 L-10: 취소(호스트 중단 신호)와 진행률(100파일마다 `progress` 사건 하나 — 같은 카드가 갱신된다).
    const progressRunId = `context-store-index-${Date.now()}`;
    const result = await indexWorkspaceFolder(handle, context.session.workspaceRoot, rest.join(" ").trim() || ".", {
      ...(context.abortSignal ? { signal: context.abortSignal } : {}),
      onProgress: ({ done, total }) => {
        if (!context.emit || (done % 100 !== 0 && done !== total)) return;
        context.emit({ type: "progress", timestamp: new Date().toISOString(), runId: progressRunId, stage: "context-store-index", percent: total > 0 ? Math.floor((done / total) * 100) : 100, detail: `${done}/${total}` });
      },
    });
    if (!result.ok) return { kind: "error", message: `context-store.index: refused (${result.code})` };
    const skipped = Object.entries(result.skipped).map(([reason, count]) => `${reason} ${count}`).join(", ");
    return render([
      `context-store.index: ${result.target} - ${result.indexed} indexed, ${result.unchanged} unchanged of ${result.total} files (${result.listing}${result.fallback ? `, ${result.fallback}` : ""})${result.cancelled ? ", cancelled" : ""}`,
      ...(skipped ? [`context-store.skipped: ${skipped}`] : []),
    ]);
  }
  // Plan 171 §9: 세션 저널 — `state`(읽기) · `rule list`(읽기) · `checkpoint` · `rule pin|unpin <evt_…>`(쓰기 — 데스크톱은 거절한다).
  if (sub === "state" || sub === "checkpoint" || sub === "rule") {
    const journal = handle.journal();
    if (!journal) {
      if (handle.active && !handle.journalEnabled) return render(["context-store.journal: off (contextStore.journal.enabled is false)"]);
      return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
    }
    const sessionId = context.session.id;
    if (sub === "state") return render(formatSessionStateLines(journal.liveState(sessionId), journal.diagnostics()));
    if (sub === "checkpoint") {
      const storeSettings = context.settings.contextStore;
      const client = handle.resolvedClientInstanceId();
      const made = await journal.checkpoint(sessionId, "manual", {
        render: { budgetBytes: storeSettings?.resume?.maxBytes ?? RESUME_SNAPSHOT_DEFAULT_BYTES, searchVisible: false, restoreVisible: false },
        ...(client ? { clientInstanceId: client } : {}),
        pendingInjection: storeSettings?.resume?.inject !== false,
      });
      if (!made) return render(["context-store.checkpoint: not created (no journal events for this session yet, or the store is busy)"]);
      return render([`context-store.checkpoint: ${made.record.checkpointId} (cursor ${made.record.cursor}) - the next request carries it once`]);
    }
    const [rawAction, target] = rest;
    const action = (rawAction ?? "list").toLowerCase();
    if (action === "list") {
      const rules = journal.ruleList(sessionId);
      if (rules.length === 0) return render(["context-store.rules: none"]);
      return render(formatSessionStateLines({ ...journal.liveState(sessionId), activeTasks: [], openBlockers: [], pendingApprovals: [], pendingToolCalls: [], recentFiles: [] }, journal.diagnostics()).filter((line) => line.startsWith("context-store.rule:")));
    }
    if ((action === "pin" || action === "unpin") && target) {
      const changed = await journal.changeRule(sessionId, target, action, `slash:${randomUUID()}`);
      return changed
        ? render([`context-store.rule: ${target} ${action === "pin" ? "pinned" : "unpinned"}`])
        : { kind: "error", message: `context-store.rule: ${action} refused (not a rule of this session: use /context-store rule list)` };
    }
    return { kind: "error", message: "Usage: /context-store rule [list|pin <evt_id>|unpin <evt_id>]" };
  }
  // Plan 173 §4.2: 지표 통계(읽기) — 이 세션(기본) 또는 `--project`. 바이트와 토큰 · 추정과 서버 보고를 따로, "토큰 절감" 을 말하지 않는다.
  if (sub === "stats") {
    const opened = handle.active ? handle.store() : undefined;
    if (!opened || opened.store.availability().state !== "available") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
    const project = rest.some((token) => token.toLowerCase() === "--project");
    return render(formatContextStoreStats(buildContextStoreStats(opened.store, opened.scope, project ? undefined : context.session.id)));
  }
  // Plan 173 §6.1: 정리 — 기본은 dry-run(계획만). 실제 삭제는 `--yes --plan <id>`(dry-run 이 낸 계획 ID)로만 — `--yes` 만으로는 계획을 보이고
  // 지우지 않는다(`plan-required`). 그 뒤 대상이 바뀌었으면 실행하지 않는다(`plan-changed`).
  if (sub === "purge") {
    const opened = handle.active ? handle.store() : undefined;
    if (!opened || opened.store.availability().state !== "available") return render(formatContextStoreStatus(await buildContextStoreStatus(handle), handle.host));
    const selector = parsePurgeSelector(rest);
    if (!selector) return { kind: "error", message: "Usage: /context-store purge (--session <id> | --artifacts-older-than <days> | --unreferenced | --all) [--yes --plan <id>]" };
    // 지금 대화의 원장을 지우면 이 프로세스의 원장 캐시(버전 · seq)와 DB 가 어긋난다 — 새 대화에서 지우게 한다.
    if (selector.kind === "session" && selector.sessionId === context.session.id) return { kind: "error", message: "context-store.purge: not run (current-session) - this conversation's own records cannot be purged while it is open; start a new conversation and purge it from there" };
    const yes = rest.some((token) => token.toLowerCase() === "--yes");
    const planAt = rest.findIndex((token) => token.toLowerCase() === "--plan");
    const expectedPlanId = planAt >= 0 ? rest[planAt + 1] : undefined;
    if (!yes) {
      const plan = planPurge(opened.store, opened.scope, selector);
      if ("ok" in plan) return { kind: "error", message: `context-store.purge: not planned (${plan.code})` };
      return render(formatPurgePlan(plan));
    }
    const result = await executePurge(opened.store, opened.scope, selector, { ...(expectedPlanId ? { expectedPlanId } : {}), otherWriterAlive: () => opened.store.otherWriterAlive() });
    if (!result.ok) {
      if (result.plan && result.code === "plan-required") return render(["context-store.purge: not run (plan-required) - deleting needs the plan id from a dry run; review this plan and run again with --yes --plan <id>", ...formatPurgePlan(result.plan)]);
      return result.plan && result.code === "plan-changed"
        ? render([`context-store.purge: not run (plan-changed) - the targets changed since plan ${expectedPlanId ?? ""}; review the new plan`, ...formatPurgePlan(result.plan)])
        : { kind: "error", message: `context-store.purge: not run (${result.code})` };
    }
    return render([
      `context-store.purge: done (plan ${result.planId}) - ${result.deleted.sessions} sessions, ${result.deleted.messages} messages, ${result.deleted.artifacts} artifacts, ${result.deleted.events} events, ${result.deleted.blocks} blocks, ${result.deleted.chunks} index chunks deleted`,
      ...(result.skippedReferenced > 0 ? [`context-store.purge.skipped: ${result.skippedReferenced} artifacts became referenced after the plan and were kept`] : []),
      result.filesDeleted ? "context-store.purge.files: the store database and blob folder were deleted; a new store is created on the next run" : "context-store.purge.files: unreferenced blob files are removed by the next idle cleanup (after a 10-minute grace)",
      ...(result.backupsKept ? ["context-store.purge.backups: backups were kept (.connect-code/context-store/backups) - delete them yourself if no longer needed"] : []),
    ]);
  }
  // Plan 173 §7.1: 외부 MCP 클라이언트 연결 명령 — 이 호스트의 MCP 서버 목록에는 넣지 않는다(같은 기능이 두 번 보인다).
  if (sub === "mcp") return render(contextStoreMcpLines(context));
  return { kind: "error", message: "Usage: /context-store [status|doctor [--integrity]|search <query>|index [path]|backup|state|checkpoint|rule [list|pin <evt_id>|unpin <evt_id>]|stats [--project]|purge ...|mcp]" };
}

/** `/context-store purge` 의 대상 선택(정확히 하나). 형식이 틀리면 `undefined`. */
function parsePurgeSelector(tokens: readonly string[]): PurgeSelector | undefined {
  const lower = tokens.map((token) => token.toLowerCase());
  const picks: PurgeSelector[] = [];
  const sessionAt = lower.indexOf("--session");
  if (sessionAt >= 0 && tokens[sessionAt + 1]) picks.push({ kind: "session", sessionId: tokens[sessionAt + 1]! });
  const olderAt = lower.indexOf("--artifacts-older-than");
  if (olderAt >= 0) {
    const days = Number(tokens[olderAt + 1]);
    if (!Number.isInteger(days) || days < 0) return undefined;
    picks.push({ kind: "artifacts-older-than", days });
  }
  if (lower.includes("--unreferenced")) picks.push({ kind: "unreferenced" });
  if (lower.includes("--all")) picks.push({ kind: "all" });
  return picks.length === 1 ? picks[0] : undefined;
}

function formatPurgePlan(plan: PurgePlan): string[] {
  return [
    `context-store.purge.plan: ${plan.planId} (dry run - nothing deleted; run again with --yes --plan ${plan.planId})`,
    `context-store.purge.targets: ${plan.sessions} sessions, ${plan.messages.count} messages (${plan.messages.bytes} bytes), ${plan.artifacts.count} artifacts (${plan.artifacts.bytes} bytes), ${plan.events} events, ${plan.blocks} blocks, ${plan.chunks} index chunks`,
    ...(plan.artifacts.examples.length > 0 ? [`context-store.purge.examples: ${plan.artifacts.examples.join(", ")}`] : []),
    `context-store.purge.blocks: ${plan.unrestorableBlocks} blocks in other sessions become unrestorable`,
    ...(plan.excludedReferenced > 0 ? [`context-store.purge.kept: ${plan.excludedReferenced} artifacts are still referenced (working view, blocks, journal or a backup) and are not targets`] : []),
    plan.selector.kind === "all"
      ? (plan.deletesFiles ? "context-store.purge.scope: the whole store of this workspace (database and blobs; take a backup first: /context-store backup)" : "context-store.purge.scope: this project's rows in the shared store (contextStore.directory); the database file and other projects' blobs are kept")
      : `context-store.purge.scope: ${plan.selector.kind}${plan.sharedDatabase ? " (shared store: only this project's rows)" : ""}`,
    ...plan.notIncluded.map((item) => `context-store.purge.notIncluded: ${item}`),
  ];
}

/** 외부 MCP 클라이언트용 연결 명령(Plan 173 §7.1) — 설치된 사이드카 경로 · 이 작업공간 · 설정의 저장 위치 · `--allow-index`(사용자 설정). */
function contextStoreMcpLines(context: SlashCommandContext): string[] {
  const root = resolveMcpResourceRoot();
  const entry = root ? path.join(root, "node", "context-store", "server.cjs") : undefined;
  const found = entry !== undefined && existsSync(entry);
  const storeSettings = context.settings.contextStore;
  const args = [`--workspace "${context.session.workspaceRoot}"`];
  if (storeSettings?.directory && storeSettings.directory.trim()) args.push(`--store-dir "${storeSettings.directory.trim()}"`);
  if (storeSettings?.mcp?.allowIndex === true) args.push("--allow-index");
  return [
    found
      ? `context-store.mcp: node "${entry}" ${args.join(" ")}`
      : `context-store.mcp: the sidecar is not installed in this build (resources/mcp/node/context-store/server.cjs) - run npm run mcp:prepare in a source checkout`,
    "context-store.mcp.node: run it with the external client's own Node 22.13 or later (the Connect Code app binary cannot run it)",
    "context-store.mcp.tools: context_search, context_restore, context_status (read-only)" + (storeSettings?.mcp?.allowIndex === true ? ", context_index (contextStore.mcp.allowIndex)" : ""),
    "context-store.mcp.note: do not add this server to Connect Code's own MCP servers - the same context tools are built in",
  ];
}

async function logsHandler(args: string, context: SlashCommandContext, registeredCommandNames: string[] = []): Promise<SlashCommandResult> {
  const [rawCommand, ...rest] = args.trim().split(/\s+/);
  const sub = (rawCommand || "tail").toLowerCase();
  const store = new ExecutionLogStore(context.session.workspaceRoot, context.settings.logging.execution.maxEntryBytes);
  const fmt = (e: ExecutionLogEntry) =>
    `${e.ts} [${e.kind}]${e.name ? ` ${e.name}` : ""}${e.status ? ` (${e.status})` : ""}${e.durationMs !== undefined ? ` ${e.durationMs}ms` : ""}${e.summary ? `: ${e.summary.slice(0, 100)}` : ""}`;

  if (sub === "tail" || sub === "") {
    const limit = Math.min(500, Math.max(1, Number(rest[0]) || 20));
    const entries = await store.tail(limit);
    if (entries.length === 0) return { kind: "text", text: "No execution log entries yet." };
    return { kind: "text", text: `Execution log (last ${entries.length}):\n${foldRepeats(entries).map(({ entry, repeat }) => (repeat > 1 ? `${fmt(entry)}  ×${repeat}` : fmt(entry))).join("\n")}` };
  }

  if (sub === "search") {
    const term = rest.join(" ").trim();
    if (!term) return { kind: "error", message: "Usage: /logs search <term>" };
    const entries = await store.search(term);
    if (entries.length === 0) return { kind: "text", text: `No log entries match "${term}".` };
    return { kind: "text", text: `Log matches for "${term}" (${entries.length}):\n${entries.map(fmt).join("\n")}` };
  }

  if (sub === "run") {
    const runId = rest[0];
    if (!runId) return { kind: "error", message: "Usage: /logs run <runId>" };
    const entries = await store.byRun(runId);
    if (entries.length === 0) return { kind: "text", text: `No log entries for run "${runId}".` };
    return { kind: "text", text: `Log for run ${runId} (${entries.length}):\n${entries.map(fmt).join("\n")}` };
  }

  /*
   * Plan 153 §4-I: 어떤 명령이 실제로 쓰이는지. 새 계측을 붙이지 않았다 — 실행 로그가 이미
   * 모든 슬래시 명령을 적고 있었고, 없던 것은 읽는 쪽이다.
   *
   * 이름과 횟수만 나온다. 인자는 애초에 기록되지 않으므로 여기에도 들어올 수 없다.
   */
  if (sub === "usage") {
    const rows = await store.slashCommandUsage();
    if (rows.length === 0) {
      return { kind: "text", text: "아직 기록된 슬래시 명령 실행이 없습니다. (실행 로그가 켜져 있어야 합니다: logging.execution.enabled)" };
    }
    const registered = new Set(registeredCommandNames);
    const used = new Set(rows.map((r) => r.name.replace(/^\//, "")));
    const width = Math.max(...rows.map((r) => r.name.length));
    const lines = [
      `슬래시 명령 사용 (기록된 ${rows.length}개, 많이 쓴 순):`,
      ...rows.map((r) => `  ${r.name.padEnd(width)}  ×${String(r.count).padStart(4)}${r.lastUsedAt ? `  마지막 ${r.lastUsedAt}` : ""}`),
    ];
    if (registered.size > 0) {
      /*
       * `/logs` 자신은 **일부러 기록되지 않는다**(`execute()` 가 제외한다 — 로그를 읽는 행위가
       * 로그를 늘리면 읽을 때마다 결과가 달라진다). 그래서 이 목록에 두면 영원히 "한 번도 쓰지
       * 않음" 으로 보인다. 측정되지 않는 것과 쓰이지 않는 것은 다르고, 그 둘을 섞으면 이 집계가
       * 하려던 판단 자체가 틀어진다.
       */
      const unused = [...registered].filter((n) => !used.has(n) && n !== "logs").sort();
      lines.push(
        "",
        unused.length === 0
          ? "이 로그가 남은 이래 등록된 모든 명령이 한 번 이상 쓰였습니다."
          : `이 로그가 남은 이래 한 번도 쓰이지 않은 명령 ${unused.length}개: ${unused.join(", ")}`,
        "(`/logs` 자신은 기록되지 않으므로 이 목록에서 제외했습니다.)",
        "이것은 은퇴 결정이 아니라 **판단 근거**입니다 — 로그 보존 기간보다 드물게 쓰는 명령은 여기서 쓰이지 않은 것처럼 보입니다.",
      );
    }
    return { kind: "text", text: lines.join("\n") };
  }

  if (sub === "stats") {
    const s = await store.stats();
    const byKind = Object.entries(s.byKind).sort((a, b) => b[1] - a[1]).map(([k, n]) => `${k}×${n}`).join(" ") || "(none)";
    const lines = [`Execution log: ${s.total} entries across ${s.files} file(s).`, `- by kind: ${byKind}`];
    // GUI_Plan 46 S10-C: 유예된 삭제 계획이 있으면 여기서 알린다. 마커 파일과 로그 한 줄만으로는
    // 사용자가 볼 기회가 적고, 삭제는 되돌릴 수 없다.
    const plan = await store.readPrunePlan();
    if (plan) {
      lines.push(
        `- retention: ${plan.files.length} file(s) / ${plan.bytes} bytes older than ${plan.retentionDays} day(s) will be deleted on the next session.`,
        `  Change logging.execution.retentionDays to keep them, or run /logs prune to delete now.`,
      );
    }
    /*
     * 옛 위치에 남은 것을 보고한다 (9회차 C-7).
     *
     * 실행 로그는 워크스페이스 루트의 `LOG/`에 쓰지만, 그 전에는 `.connect-code/logs/`였다.
     * 보존 정책은 지금 위치만 보므로 옛 폴더의 내용은 **어떤 설정으로도 줄지 않는다** —
     * 이 저장소에서 12MB가 그렇게 남아 있었고, 용량을 물어본 사람에게 그 사실이 보이지
     * 않는 것이 문제다.
     *
     * 지우지 않는다. 자동 삭제할 근거가 없고(그 파일들이 무엇인지 이 코드는 모른다),
     * 사용자가 직접 명령한 경로만 즉시 삭제한다는 이 저장소의 규칙과도 맞지 않는다.
     * 보고만 하고 판단은 사람에게 남긴다.
     */
    const legacy = await legacyLogDirSize(context.session.workspaceRoot);
    if (legacy) {
      lines.push(
        `- legacy location: ${legacy.files} file(s) / ${legacy.bytes} bytes in .connect-code/logs/ (execution logs moved to ${LOGS_DIR_NAME}/).`,
        `  Retention does not look there. Delete the folder yourself if you no longer need it.`,
      );
    }
    return { kind: "text", text: lines.join("\n") };
  }

  if (sub === "prune") {
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /logs prune deletes log files. Switch to workspaceWrite to proceed." };
    }
    const removed = await store.prune(context.settings.logging.execution.retentionDays);
    return { kind: "text", text: `Pruned ${removed} log file(s) older than ${context.settings.logging.execution.retentionDays} day(s).` };
  }

  return { kind: "error", message: `Unknown /logs subcommand "${sub}". Use: tail [n] | search <term> | run <runId> | stats | prune.` };
}

/** Local notification log (Plan 56 §5): append-only file callback. External channels are opt-in elsewhere. */
async function notifyHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const first = (rawCommand || "list").toLowerCase();
  const store = new NotificationStore(context.session.workspaceRoot);
  const writes = first === "emit" || first === "clear" || first === "dispatch";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /notify writes the notification log. Switch to workspaceWrite to proceed." };
  }

  if (first === "emit") {
    const event = rest[0];
    const message = rest.slice(1).join(" ").trim();
    if (!event || !message) return { kind: "error", message: "Usage: /notify emit <event> <message>" };
    const known = (NOTIFICATION_EVENTS as readonly string[]).includes(event);
    await store.record(event, message);
    return { kind: "text", text: `Notified [${event}]: ${message}${known ? "" : " (note: non-standard event name)"}` };
  }

  if (first === "clear") {
    await store.clear();
    return { kind: "text", text: "Notification log cleared." };
  }

  if (first === "dispatch") {
    const event = rest[0];
    const message = rest.slice(1).join(" ").trim();
    if (!event || !message) return { kind: "error", message: "Usage: /notify dispatch <event> <message>" };
    const results = await dispatchNotification(context.session.workspaceRoot, context.settings.optional.notifications, event, message, {
      resolveWebhook: context.secrets ? (ref) => context.secrets!.getApiKey(ref) : undefined,
    });
    return { kind: "text", text: `Dispatched [${event}] to ${results.length} channel(s):\n${results.map((r) => `- ${r}`).join("\n")}` };
  }

  // default: list (optionally `list <limit>` or just `<limit>`)
  const limitArg = first === "list" ? rest[0] : rawCommand;
  const limit = Math.min(200, Math.max(1, Number(limitArg) || 20));
  const entries = await store.read(limit);
  if (entries.length === 0) return { kind: "text", text: "No notifications logged." };
  const lines = entries.map((e) => `${e.ts} [${e.event}] ${e.message}`);
  return { kind: "text", text: `Notifications (last ${entries.length}):\n${lines.join("\n")}` };
}

/**
 * Workflow state adapter (Plan 55 §7): list-active / status / read / clear over the WorkflowStore —
 * a single surface to inspect and tidy any OMC workflow state regardless of which command created it.
 */
async function stateHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "list-active").toLowerCase();
  const store = resolveWorkflowStore(context);
  const id = rest[0];

  if (sub === "list-active" || sub === "list") {
    const active = await store.active(context.session.id);
    if (active.length === 0) return { kind: "text", text: "No active workflow state." };
    return { kind: "text", text: `Active workflow state:\n${active.map((w) => `- ${w.id} [${w.kind}/${w.status}] ${w.title} (evidence: ${w.evidenceCount})`).join("\n")}` };
  }

  if (sub === "status" || sub === "read") {
    if (!id) return { kind: "error", message: `Usage: /state ${sub} <id>` };
    const wf = await store.get(context.session.id, id);
    if (!wf) return { kind: "error", message: `No workflow "${id}". See /state list-active.` };
    const stages = wf.stages.length ? `\n  stages: ${wf.stages.map((s) => `${s.name}=${s.status}`).join(" ")}` : "";
    const meta = sub === "read" && wf.meta ? `\n  meta: ${Object.keys(wf.meta).join(", ")}` : "";
    return { kind: "text", text: `${wf.id} [${wf.kind}/${wf.status}] ${wf.title} (evidence: ${wf.evidenceCount})${stages}${meta}` };
  }

  if (sub === "clear") {
    if (!id) return { kind: "error", message: "Usage: /state clear <id>" };
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /state clear modifies workflow state. Switch to workspaceWrite to proceed." };
    }
    const wf = await store.get(context.session.id, id);
    if (!wf) return { kind: "error", message: `No workflow "${id}". See /state list-active.` };
    if (wf.status !== "active") return { kind: "text", text: `${wf.id} is already ${wf.status}.` };
    wf.status = "cancelled";
    await store.appendEvidence(wf, "state-clear", "Cleared via /state clear.");
    return { kind: "text", text: `Cleared ${wf.id} (${wf.kind}) → cancelled.` };
  }

  return { kind: "error", message: `Unknown /state subcommand "${sub}". Use: list-active | status <id> | read <id> | clear <id>.` };
}

/** Team/workflow-scoped shared key-value store (Plan 55 §7): write/read/list/delete/cleanup. */
async function sharedMemoryHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "").toLowerCase();
  const store = new SharedMemoryStore(context.session.workspaceRoot);
  const writes = sub === "write" || sub === "delete" || sub === "cleanup";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /shared-memory writes KV state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "write") {
    const [scope, key] = rest;
    const value = rest.slice(2).join(" ");
    if (!scope || !key || !value) return { kind: "error", message: "Usage: /shared-memory write <scope> <key> <value>" };
    await store.write(scope, key, value);
    return { kind: "text", text: `Stored ${scope}/${key}.` };
  }

  if (sub === "read") {
    const [scope, key] = rest;
    if (!scope || !key) return { kind: "error", message: "Usage: /shared-memory read <scope> <key>" };
    const entry = await store.read(scope, key);
    if (!entry) return { kind: "error", message: `No value at ${scope}/${key}.` };
    return { kind: "text", text: `${scope}/${key} = ${entry.value}` };
  }

  if (sub === "list") {
    const scope = rest[0];
    if (!scope) return { kind: "error", message: "Usage: /shared-memory list <scope>" };
    const items = await store.list(scope);
    if (items.length === 0) return { kind: "text", text: `Scope "${scope}" is empty.` };
    return { kind: "text", text: `${scope}:\n${items.map((i) => `- ${i.key} = ${i.value}`).join("\n")}` };
  }

  if (sub === "delete") {
    const [scope, key] = rest;
    if (!scope || !key) return { kind: "error", message: "Usage: /shared-memory delete <scope> <key>" };
    const existed = await store.delete(scope, key);
    return { kind: "text", text: existed ? `Deleted ${scope}/${key}.` : `Nothing to delete at ${scope}/${key}.` };
  }

  if (sub === "cleanup") {
    const scope = rest[0];
    if (!scope) return { kind: "error", message: "Usage: /shared-memory cleanup <scope>" };
    const removed = await store.cleanup(scope);
    return { kind: "text", text: `Cleaned up scope "${scope}" (${removed} key${removed === 1 ? "" : "s"} removed).` };
  }

  return { kind: "error", message: `Unknown /shared-memory subcommand "${sub}". Use: write | read | list | delete | cleanup.` };
}

/** Run a git command best-effort, returning trimmed stdout or null on any failure. */
async function gitBestEffort(cwd: string, args: string[]): Promise<string | null> {
  const { execFile } = await import("node:child_process");
  return new Promise((resolve) => {
    execFile("git", args, { cwd, timeout: 5000, maxBuffer: 1024 * 1024 }, (error, stdout) => {
      resolve(error ? null : stdout.trim());
    });
  });
}

/**
 * Release helper (Plan 56 §8). Produces a checklist + changelog DRAFT artifact and offers commit-trailer
 * advice. It never runs destructive git/publish/deploy — it only reads git history and writes a draft.
 */
async function releaseHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const sub = (args.trim().split(/\s+/)[0] || "draft").toLowerCase();
  const root = context.session.workspaceRoot;

  if (sub === "lint") {
    const msg = await gitBestEffort(root, ["log", "-1", "--pretty=%B"]);
    if (msg === null) return { kind: "text", text: "release lint: no git history available (advice only)." };
    const hasTrailer = /\n\s*(Co-Authored-By|Signed-off-by|Co-authored-by):/i.test(`\n${msg}`);
    return { kind: "text", text: `release lint: HEAD commit ${hasTrailer ? "has a recognized trailer." : "has no Co-Authored-By/Signed-off-by trailer — consider adding one (advice only)."}` };
  }

  if (sub === "draft") {
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /release draft writes an artifact. Switch to workspaceWrite to proceed." };
    }
    const version = context.version;
    const log = await gitBestEffort(root, ["log", "--oneline", "-20"]);
    const checklist = [
      "- [ ] tests pass (npm test)",
      "- [ ] typecheck clean (npm run typecheck)",
      "- [ ] version bumped + synced",
      "- [ ] CHANGELOG/README updated",
      "- [ ] no secrets in diff",
      "- [ ] tag created (manually)",
    ];
    const body = [
      `# Release draft: ${version}`,
      "",
      `Created: ${new Date().toISOString()}`,
      "",
      "> Draft only — no destructive git/publish/deploy was performed.",
      "",
      "## Checklist",
      ...checklist,
      "",
      "## Changelog (recent commits)",
      log && log.length ? log : "(no git history available)",
      "",
    ].join("\n");
    const file = path.join(workspaceStatePaths(root).omc, "artifacts", `release-${version}.md`);
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, body, "utf8");
    return { kind: "text", text: `Release draft written: ${displayDataPath(file)} (no git/publish executed).` };
  }

  return { kind: "error", message: `Unknown /release subcommand "${sub}". Use: draft | lint.` };
}

/**
 * ccg consensus advisors (Plan 56 §4). Default OFF — degrades when disabled. When enabled it runs the
 * named advisors in parallel and records a synthesis artifact; with no external advisor backend wired,
 * each advisor degrades cleanly and the artifact notes there is nothing to synthesize.
 */
async function ccgHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  if (!context.settings.optional.advisor?.enabled) {
    return { kind: "text", text: "Provider advisor is disabled (optional.advisor.enabled=false). External advisors are off by default; enable in settings to use /ccg. No request sent." };
  }
  const [advisorCsv, ...rest] = args.trim().split(/\s+/);
  const question = rest.join(" ").trim();
  const advisors = (advisorCsv ?? "").split(",").map((a) => a.trim()).filter(Boolean);
  if (advisors.length === 0 || !question) return { kind: "error", message: "Usage: /ccg <advisor1,advisor2,...> <question>" };
  if (context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /ccg writes a synthesis artifact. Switch to workspaceWrite to proceed." };
  }
  const { runCcg, externalCliAdvisorCaller } = await import("../../engine/runtime/CcgAdvisor.js");
  const result = await runCcg(context.session.workspaceRoot, question, advisors, externalCliAdvisorCaller());
  const okCount = result.responses.filter((r) => r.ok).length;
  return { kind: "text", text: `ccg artifact: ${result.artifactPath} (${okCount}/${advisors.length} advisors responded${okCount === 0 ? " — advisor CLIs not found on PATH" : ""}).` };
}

/** Redact obvious secret tokens before persisting advisor request artifacts (Plan 56 §4 safety). */
function redactSecrets(text: string): string {
  return text
    .replace(/sk-[A-Za-z0-9]{8,}/g, "[REDACTED]")
    .replace(/ghp_[A-Za-z0-9]{20,}/g, "[REDACTED]")
    .replace(/(\b(?:api[_-]?key|password|secret|token)\b\s*[:=]\s*)\S+/gi, "$1[REDACTED]");
}

/**
 * Provider advisor `ask` (Plan 56 §4). Default OFF — degrades clearly when disabled. When enabled it
 * records a secrets-redacted request artifact under `.connect-code/omc/artifacts/ask/`; live external
 * advisor execution requires a configured AdvisorProvider (not connected here) and is reported as such.
 */
async function askAdvisorHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  if (!context.settings.optional.advisor?.enabled) {
    return { kind: "text", text: "Provider advisor is disabled (optional.advisor.enabled=false). External advisors are off by default; enable in settings to use /ask. No request sent." };
  }
  const [advisor, ...rest] = args.trim().split(/\s+/);
  const question = rest.join(" ").trim();
  if (!advisor || !question) return { kind: "error", message: "Usage: /ask <advisor> <question>" };
  if (context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /ask writes a request artifact. Switch to workspaceWrite to proceed." };
  }
  const slug = question.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "ask";
  const ts = new Date().toISOString().replace(/[:.]/g, "-");
  const file = path.join(workspaceStatePaths(context.session.workspaceRoot).omc, "artifacts", "ask", `${advisor}-${slug}-${ts}.md`);

  // P1-6: call the external advisor CLI directly (single-advisor, unlike /ccg which is multi-advisor).
  const caller = externalCliAdvisorCaller(60000);
  let responseText: string;
  let ok = false;
  try {
    responseText = await caller(advisor, question);
    ok = true;
  } catch (err) {
    responseText = err instanceof Error ? err.message : String(err);
  }
  // External CLI output may echo env/credentials in errors — redact before persisting or displaying.
  responseText = redactSecrets(responseText);
  const statusLine = ok ? `Response received from ${advisor}.` : `Advisor ${advisor} failed: ${responseText}`;
  const body = [
    `# Advisor: ${advisor}`,
    ``,
    `Created: ${new Date().toISOString()}`,
    `Status: ${ok ? "ok" : "failed"}`,
    ``,
    `## Question`,
    redactSecrets(question),
    ``,
    `## Response`,
    ok ? (responseText || "(empty)") : `Error: ${responseText}`,
  ].join("\n");
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, body, "utf8");
  return { kind: "text", text: `${statusLine}\nArtifact: ${displayDataPath(file)}` };
}

const DEEPINIT_DOCS = ["AGENTS.md", "README.md", "CLAUDE.md"];

/**
 * deepinit manifest (Plan 55 §7): track regeneration state of agent docs. It only reads the docs and
 * writes its own manifest under `.connect-code/omc/` — it never overwrites AGENTS.md/README/CLAUDE.md.
 */
async function deepinitHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const sub = (args.trim().split(/\s+/)[0] || "status").toLowerCase();
  const root = context.session.workspaceRoot;
  const manifestFile = path.join(workspaceStatePaths(root).omc, "deepinit-manifest.json");

  const sizeOf = async (rel: string): Promise<number | null> => {
    // Plan 131: `AGENTS.md` may sit on disk as `Agents.md`. Report the file that is actually there
    // instead of "missing". The manifest keeps keying by the canonical name, so a tracked repo stays
    // tracked no matter which casing a given checkout produced.
    const abs = rel === "AGENTS.md" ? resolveAgentsFile(root) : path.join(root, rel);
    if (!abs || !existsSync(abs)) return null;
    return Buffer.byteLength(await readFileText(abs), "utf8");
  };

  if (sub === "status") {
    const lines: string[] = [];
    for (const doc of DEEPINIT_DOCS) {
      const bytes = await sizeOf(doc);
      lines.push(`- ${doc}: ${bytes === null ? "missing" : `${bytes} bytes`}`);
    }
    return { kind: "text", text: `deepinit doc status (read-only):\n${lines.join("\n")}` };
  }

  if (sub === "track") {
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /deepinit track writes the manifest. Switch to workspaceWrite to proceed." };
    }
    const entries: Record<string, number> = {};
    for (const doc of DEEPINIT_DOCS) {
      const bytes = await sizeOf(doc);
      if (bytes !== null) entries[doc] = bytes;
    }
    await mkdir(path.dirname(manifestFile), { recursive: true });
    await writeFile(manifestFile, JSON.stringify({ trackedAt: new Date().toISOString(), docs: entries }, null, 2), "utf8");
    return { kind: "text", text: `deepinit manifest tracked ${Object.keys(entries).length} doc(s). (docs themselves were NOT modified.)` };
  }

  if (sub === "check") {
    if (!existsSync(manifestFile)) return { kind: "text", text: "No deepinit manifest. Run /deepinit track first." };
    const manifest = JSON.parse(await readFileText(manifestFile)) as { docs: Record<string, number> };
    const changed: string[] = [];
    const missing: string[] = [];
    const untracked: string[] = [];
    for (const doc of DEEPINIT_DOCS) {
      const bytes = await sizeOf(doc);
      const tracked = manifest.docs[doc];
      if (tracked === undefined) {
        if (bytes !== null) untracked.push(doc);
      } else if (bytes === null) {
        missing.push(doc);
      } else if (bytes !== tracked) {
        changed.push(`${doc} (${tracked}→${bytes} bytes)`);
      }
    }
    if (changed.length === 0 && missing.length === 0 && untracked.length === 0) {
      return { kind: "text", text: "deepinit check: all tracked docs unchanged." };
    }
    const parts: string[] = [];
    if (changed.length) parts.push(`changed (consider regenerating): ${changed.join(", ")}`);
    if (missing.length) parts.push(`missing: ${missing.join(", ")}`);
    if (untracked.length) parts.push(`untracked: ${untracked.join(", ")}`);
    return { kind: "text", text: `deepinit check:\n- ${parts.join("\n- ")}` };
  }

  return { kind: "error", message: `Unknown /deepinit subcommand "${sub}". Use: status | track | check.` };
}

/**
 * Optional Python REPL (Plan 55 §7). Default OFF — when disabled it degrades to a clear message with
 * no execution. When enabled it runs the code in the workspace with a timeout and output cap.
 */
async function pythonReplHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const cfg = context.settings.optional.pythonRepl;
  if (!cfg?.enabled) {
    return { kind: "text", text: "Python REPL is disabled (optional.pythonRepl.enabled=false). Enable it in settings to run code. No execution performed." };
  }
  const code = args.trim();
  if (!code) return { kind: "error", message: "Usage: /python <code>" };
  if (context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /python can execute code. Switch to workspaceWrite to proceed." };
  }
  const timeoutMs = cfg.timeoutMs ?? 10000;
  const maxOutputChars = cfg.maxOutputChars ?? 10000;
  const { execFile } = await import("node:child_process");
  return new Promise<SlashCommandResult>((resolve) => {
    const child = execFile(
      "python3",
      ["-c", code],
      { cwd: context.session.workspaceRoot, timeout: timeoutMs, maxBuffer: 1024 * 1024 },
      (error, stdout, stderr) => {
        const cap = (s: string) => (s.length > maxOutputChars ? `${s.slice(0, maxOutputChars)}\n…(truncated)` : s);
        if (error && (error as { code?: string }).code === "ENOENT") {
          resolve({ kind: "error", message: "python3 not found on PATH." });
          return;
        }
        const timedOut = (error as { killed?: boolean })?.killed;
        const out = [stdout && `stdout:\n${cap(stdout)}`, stderr && `stderr:\n${cap(stderr)}`].filter(Boolean).join("\n\n");
        if (timedOut) {
          resolve({ kind: "text", text: `Python timed out after ${timeoutMs}ms.${out ? `\n${out}` : ""}` });
          return;
        }
        resolve({ kind: "text", text: out || "(no output)" });
      },
    );
    void child;
  });
}

/**
 * Code-quality hooks (Plan 55 §8): lightweight, network-free diagnostics. `comments` flags empty and
 * excessive comments in a file; `task-size` is a heuristic router hint (direct vs plan vs team/autopilot).
 */
async function codeCheckHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "").toLowerCase();

  if (sub === "comments") {
    const rel = rest[0];
    if (!rel) return { kind: "error", message: "Usage: /code-check comments <file>" };
    const abs = path.resolve(context.session.workspaceRoot, rel);
    if (!existsSync(abs)) return { kind: "error", message: `File not found: ${rel}` };
    const content = await readFileText(abs);
    let comment = 0;
    let empty = 0;
    let code = 0;
    for (const line of content.split("\n")) {
      const t = line.trim();
      if (t === "") continue;
      if (t.startsWith("//") || t.startsWith("#")) {
        comment += 1;
        if (/^(\/\/|#)\s*$/.test(t)) empty += 1;
      } else if (/^\/\*.*\*\/$/.test(t)) {
        comment += 1;
        if (/^\/\*\s*\*\/$/.test(t)) empty += 1;
      } else {
        code += 1;
      }
    }
    const ratio = comment + code > 0 ? comment / (comment + code) : 0;
    const warnings: string[] = [];
    if (empty > 0) warnings.push(`${empty} empty comment line(s)`);
    if (ratio > 0.5 && comment > 3) warnings.push(`high comment ratio (${Math.round(ratio * 100)}%)`);
    const verdict = warnings.length ? `warnings: ${warnings.join("; ")}` : "ok";
    return { kind: "text", text: `code-check comments ${rel}: ${comment} comment / ${code} code line(s) — ${verdict}` };
  }

  if (sub === "task-size") {
    const text = rest.join(" ").trim();
    if (!text) return { kind: "error", message: "Usage: /code-check task-size <text>" };
    const words = text.split(/\s+/).length;
    const steps = (text.match(/\band\b|,|;|\n|\bthen\b|→/gi) ?? []).length;
    let size: string;
    let hint: string;
    if (words < 20 && steps < 3) {
      size = "small";
      hint = "handle directly";
    } else if (words < 80 && steps < 8) {
      size = "medium";
      hint = "consider /plan-execute";
    } else {
      size = "large";
      hint = "consider /team or /autopilot (multi-stage)";
    }
    return { kind: "text", text: `code-check task-size: ${size} (${words} words, ~${steps} steps) — ${hint}` };
  }

  return { kind: "error", message: `Unknown /code-check subcommand "${sub}". Use: comments <file> | task-size <text>.` };
}

/** Local markdown wiki (Plan 55 §4): ingest / query / lint over the repository's `.md` files. */
async function wikiHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [rawCommand, ...rest] = trimmed.split(/\s+/);
  const sub = (rawCommand || "query").toLowerCase();
  const store = new WikiStore(context.session.workspaceRoot);

  if (sub === "ingest") {
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /wiki ingest writes the index. Switch to workspaceWrite to proceed." };
    }
    const count = await store.ingest();
    return { kind: "text", text: `Wiki indexed ${count} markdown file(s).` };
  }

  if (sub === "query") {
    const term = rest.join(" ").trim();
    if (!term) return { kind: "error", message: "Usage: /wiki query <term>" };
    const hits = await store.query(term);
    if (hits.length === 0) return { kind: "text", text: `No wiki matches for "${term}". (Run /wiki ingest first if the index is empty.)` };
    return { kind: "text", text: `Wiki matches for "${term}":\n${hits.map((h) => `- ${h.path} — ${h.title}${h.excerpt ? `\n    …${h.excerpt}…` : ""}`).join("\n")}` };
  }

  if (sub === "lint") {
    const { stale, empty } = await store.lint();
    if (stale.length === 0 && empty.length === 0) return { kind: "text", text: "Wiki lint: no stale or empty entries." };
    const parts: string[] = [];
    if (stale.length) parts.push(`stale (file missing): ${stale.join(", ")}`);
    if (empty.length) parts.push(`empty: ${empty.join(", ")}`);
    return { kind: "text", text: `Wiki lint:\n- ${parts.join("\n- ")}` };
  }

  return { kind: "error", message: `Unknown /wiki subcommand "${sub}". Use: ingest | query <term> | lint.` };
}

/**
 * Session search (Plan 55 §4): scan Connect session transcripts for a term and return matching sessions
 * with short excerpts (not full transcripts). Results are labelled `[session]` to distinguish Connect
 * project sessions from compat transcripts (Claude/OMC compat search is not implemented here).
 */
async function sessionSearchHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const term = args.trim();
  if (!term) return { kind: "error", message: "Usage: /session-search <term>" };
  const needle = term.toLowerCase();
  const { readFile, readdir, stat } = await import("node:fs/promises");
  const matches: string[] = [];

  // Search Connect session store.
  const sessions = await context.sessions.list();
  for (const s of sessions) {
    if (matches.length >= 20) break;
    let record: SessionRecord;
    try {
      record = JSON.parse(await readFile(s.path, "utf8")) as SessionRecord;
    } catch {
      continue;
    }
    for (const m of record.messages) {
      const idx = m.content.toLowerCase().indexOf(needle);
      if (idx >= 0) {
        const excerpt = m.content.slice(Math.max(0, idx - 50), idx + 60).replace(/\s+/g, " ").trim();
        matches.push(`- [session] ${s.id} (${s.updatedAt}) ${m.role}: …${excerpt}…`);
        break;
      }
    }
  }

  // P1-3: Also search Claude/OMC compat transcript directories (opt-in, path-limited, byte-capped).
  const compatDirs = [
    path.join(context.session.workspaceRoot, ".claude", "sessions"),
    path.join(context.session.workspaceRoot, ".omc", "sessions"),
  ];
  const MAX_COMPAT_BYTES = 256 * 1024;
  for (const dir of compatDirs) {
    if (!existsSync(dir)) continue;
    let files: string[];
    try { files = (await readdir(dir)).filter((f) => f.endsWith(".json") || f.endsWith(".jsonl")).slice(0, 50); } catch { continue; }
    for (const f of files) {
      if (matches.length >= 20) break;
      const fpath = path.join(dir, f);
      try {
        // Check size via stat before reading so an oversized transcript is never loaded into memory.
        if ((await stat(fpath)).size > MAX_COMPAT_BYTES) continue;
        const raw = await readFile(fpath, "utf8");
        const idx = raw.toLowerCase().indexOf(needle);
        if (idx >= 0) {
          const excerpt = raw.slice(Math.max(0, idx - 50), idx + 60).replace(/\s+/g, " ").trim();
          matches.push(`- [compat] ${f} (${path.basename(dir)}): …${excerpt}…`);
        }
      } catch { continue; }
    }
  }

  if (matches.length === 0) return { kind: "text", text: `No session matches for "${term}".` };
  return { kind: "text", text: `Session matches for "${term}" (${matches.length}):\n${matches.join("\n")}` };
}

/**
 * Rate-limit wait (Plan 56 §6): `check` classifies a wait; `wait`/`status`/`resume`/`cancel` drive the
 * long-wait state machine (record waiting_rate_limit, resume once elapsed within budget, cancel clears).
 */
async function rateLimitHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [rawSub, ...rest] = args.trim().split(/\s+/);
  const sub = (rawSub || "check").toLowerCase();
  const store = new RateLimitWaitStore(context.session.workspaceRoot);
  const writes = sub === "wait" || sub === "resume" || sub === "cancel";
  if (writes && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: "Refused in readOnly mode: /rate-limit writes wait state. Switch to workspaceWrite to proceed." };
  }

  if (sub === "check") {
    const seconds = Number(rest[0]);
    if (!Number.isFinite(seconds) || seconds < 0) return { kind: "error", message: "Usage: /rate-limit check <seconds> [maxSeconds]" };
    const maxMs = Number.isFinite(Number(rest[1])) && Number(rest[1]) > 0 ? Number(rest[1]) * 1000 : undefined;
    const decision = classifyRateLimitWait(seconds * 1000, maxMs);
    return { kind: "text", text: `rate-limit: ${decision.mode} — ${decision.message}` };
  }

  if (sub === "wait") {
    const seconds = Number(rest[0]);
    if (!Number.isFinite(seconds) || seconds < 0) return { kind: "error", message: "Usage: /rate-limit wait <seconds>" };
    const decision = classifyRateLimitWait(seconds * 1000);
    if (decision.mode === "exceeds-max") return { kind: "text", text: `rate-limit: ${decision.message} (not recording a wait state).` };
    const state = await store.record(seconds * 1000, "rate-limited");
    await new NotificationStore(context.session.workspaceRoot).record("rate-limit-wait", `waiting until ${state.waitingUntil}`);
    return { kind: "text", text: `rate-limit: waiting_rate_limit recorded — resume at ${state.waitingUntil}.` };
  }

  if (sub === "status") {
    const state = await store.get();
    if (!state) return { kind: "text", text: "rate-limit: no active wait." };
    const ready = await store.isReady();
    return { kind: "text", text: `rate-limit: waiting until ${state.waitingUntil} (${ready ? "ready to resume" : "still waiting"}).` };
  }

  if (sub === "resume") {
    const state = await store.get();
    if (!state) return { kind: "text", text: "rate-limit: nothing waiting." };
    if (!(await store.isReady())) return { kind: "text", text: `rate-limit: still waiting until ${state.waitingUntil} — not yet resumable.` };
    await store.clear();
    return { kind: "text", text: "rate-limit: wait window elapsed — resumed." };
  }

  if (sub === "cancel") {
    await store.clear();
    return { kind: "text", text: "rate-limit: wait state cleared." };
  }

  return { kind: "error", message: `Unknown /rate-limit subcommand "${sub}". Use: check | wait | status | resume | cancel.` };
}

// Lifecycle events whose dispatch has a bounded local side-effect (recording to the notification sink).
const HOOK_NOTIFY_EVENTS = new Set(["SessionEnd", "SessionStart", "PostToolUseFailure", "SubagentStop", "PreCompact"]);

/**
 * OMC hook lifecycle (Plan 55 §6): `list`/`active` query the catalog; `fire <event>` dispatches a
 * lifecycle event to its bounded side-effect (notification sink). This makes the dispatch path real
 * and testable; auto-invoking it from the deep runtime execution path remains a separate runtime task.
 */
async function hooksCatalogHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [rawSub, ...rest] = args.trim().split(/\s+/);
  const sub = (rawSub || "list").toLowerCase();

  if (sub === "list" || sub === "active") {
    const events = sub === "active" ? OMC_HOOK_CATALOG.filter((e) => e.status === "active") : OMC_HOOK_CATALOG;
    const lines = events.map((e) => `- [${e.status}] ${e.event} — ${e.note}`);
    const active = OMC_HOOK_CATALOG.filter((e) => e.status === "active").length;
    return { kind: "text", text: `OMC hook lifecycle (${OMC_HOOK_CATALOG.length} events, ${active} active):\n${lines.join("\n")}` };
  }

  if (sub === "fire") {
    const event = rest[0];
    const known = OMC_HOOK_CATALOG.find((e) => e.event.toLowerCase() === (event ?? "").toLowerCase());
    if (!known) return { kind: "error", message: `Unknown hook event "${event}". See /hooks list.` };
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /hooks fire records to the notification log. Switch to workspaceWrite to proceed." };
    }
    if (!HOOK_NOTIFY_EVENTS.has(known.event)) {
      // QA v60: 종전 문구는 "no local side-effect registered" 였고, 이것을 **등록된 훅이 없다**로
      // 읽는 오독이 실제로 났다(검증 중 보고자 본인이 그렇게 읽었다). 여기서 말하는 것은
      // `HOOK_NOTIFY_EVENTS` — 이 명령이 알림 로그에 남기는 이벤트인가 하나뿐이다. 그대로 적는다.
      return { kind: "text", text: `Hook ${known.event} dispatched (this event is not one /hooks fire records to the notification log; see /hooks list for its wiring status).` };
    }
    const note = rest.slice(1).join(" ").trim() || `${known.event} dispatched via /hooks fire`;
    await new NotificationStore(context.session.workspaceRoot).record(known.event === "SessionEnd" ? "session-end" : known.event, note);
    return { kind: "text", text: `Hook ${known.event} dispatched → recorded to notification log.` };
  }

  return { kind: "error", message: `Unknown /hooks subcommand "${sub}". Use: list | active | fire <event>.` };
}

/** OMC agent catalog query (Plan 54 §5): list all roles or filter by category/tier. */
async function omcAgentsHandler(args: string, _context: SlashCommandContext): Promise<SlashCommandResult> {
  const [rawCommand, ...rest] = args.trim().split(/\s+/);
  const sub = (rawCommand || "list").toLowerCase();
  const render = (roles: typeof OMC_AGENT_CATALOG) => roles.map((r) => `- ${r.role} [${r.category}${r.tier !== "none" ? `/${r.tier}` : ""}] — ${r.note}`).join("\n");

  if (sub === "list") {
    return { kind: "text", text: `OMC agent catalog (${OMC_AGENT_CATALOG.length} roles):\n${render(OMC_AGENT_CATALOG)}` };
  }
  if (sub === "category") {
    const cat = (rest[0] ?? "").toLowerCase();
    if (!cat) return { kind: "error", message: "Usage: /omc-agents category <cat>" };
    const filtered = OMC_AGENT_CATALOG.filter((r) => r.category.toLowerCase().includes(cat));
    if (filtered.length === 0) return { kind: "text", text: `No OMC agents in category "${cat}".` };
    return { kind: "text", text: `OMC agents in category "${cat}" (${filtered.length}):\n${render(filtered)}` };
  }
  if (sub === "tier") {
    const tier = (rest[0] ?? "").toLowerCase();
    if (!["low", "medium", "high"].includes(tier)) return { kind: "error", message: "Usage: /omc-agents tier <low|medium|high>" };
    const filtered = OMC_AGENT_CATALOG.filter((r) => r.tier === tier);
    if (filtered.length === 0) return { kind: "text", text: `No OMC agents at tier "${tier}".` };
    return { kind: "text", text: `OMC agents at tier "${tier}" (${filtered.length}):\n${render(filtered)}` };
  }
  return { kind: "error", message: `Unknown /omc-agents subcommand "${sub}". Use: list | category <cat> | tier <low|medium|high>.` };
}

/**
 * Drive a goal to completion by repeatedly calling GoalRuntime.iterate while it stays `running`.
 * GoalRuntime.iterate runs ONE iteration and returns; without this loop the caller would have to
 * issue `/goal resume` once per iteration. The loop stops when the goal leaves `running` (completed/
 * failed/paused), the abort signal fires, or a hard safety bound is hit (defense against a goal that
 * never advances its iteration counter).
 */
/**
 * Plan 65 (RC-1): from the plans that exist AFTER a decompose turn, select the one plan_decompose
 * created THIS turn (id not present before the turn). Never returns a stale paused/draft plan from a
 * prior objective — planStore.active() would, because it includes paused plans, which caused autopilot
 * to "run" a leftover paused plan (zero phases) and falsely advance. Returns undefined when the model
 * produced no new plan, so the caller falls back to creating a fresh plan.
 */
export function selectFreshlyCreatedPlan<T extends { id: string; sessionId: string; phases: unknown[] }>(
  plansAfter: T[],
  sessionId: string,
  beforeIds: ReadonlySet<string>,
): T | undefined {
  return plansAfter.find((p) => p.sessionId === sessionId && !beforeIds.has(p.id) && p.phases.length > 0);
}

/**
 * Plan 65 (RC-2): extract the planId from a planHandler result so a pipeline (autopilot) judges
 * execution success against the plan it actually ran — not the newest session plan (which may be a
 * stale completed plan from a prior objective). Returns undefined for non-plan results (→ treated as
 * failure by the caller, which is the safe default).
 */
export function planIdFromHandlerResult(result: SlashCommandResult): string | undefined {
  return result.kind === "event" && result.event.type === "plan" ? result.event.planId : undefined;
}

/** Plan 118 F-13: extract the goalId a goal/ralph run produced, so a wrapping ralph workflow record
 * can link to the goal it actually drove (mirrors planIdFromHandlerResult). */
export function goalIdFromHandlerResult(result: SlashCommandResult): string | undefined {
  return result.kind === "event" && result.event.type === "goal" ? result.event.goalId : undefined;
}

/**
 * Plan 65 (RA-1): MULTI-EDIT delegates ALL implementation to sub-agents that run in git worktrees
 * branched from HEAD. When the workspace has no committed source (non-git, HEAD-less, or only an empty
 * base commit with untracked source), every worktree is empty AND direct edits are denied — a hard
 * deadlock (the autopilot logs: multi_agent blocked → fragile LLM git bootstrap → empty_response).
 * For autonomous plan/goal runs, downgrade to EDIT so a single agent edits the workspace directly. A
 * repo with any tracked file stays MULTI-EDIT (real delegation is viable). Best-effort: a preflight
 * error leaves the mode unchanged.
 */
async function resolveAutonomousExecutionSettings(context: SlashCommandContext, runId: string): Promise<ConnectSettings> {
  if (context.settings.mode !== "multi-edit") return context.settings;
  const lacksSource = await workspaceLacksCommittedSource(context.session.workspaceRoot).catch(() => false);
  if (!lacksSource) return context.settings;
  context.emit?.({
    type: "userMessage",
    timestamp: new Date().toISOString(),
    runId,
    level: "info",
    title: "Execution mode",
    message: "MULTI-EDIT requires committed source for sub-agent worktrees; this workspace has none, so the run uses EDIT mode (single agent, direct edits). Commit your source to enable parallel delegation.",
  });
  return { ...context.settings, mode: "edit" };
}

/**
 * `/status` · `/permissions` 의 권한 줄 (2026-11-04 QA BUG-007). AUTO 에서 `permission: workspaceWrite` 만 적으면 작업 폴더 안만 쓴다고 읽힌다 — 실제로 AUTO 는 그 모드의 확인을 전부 건너뛴다.
 */
function permissionLine(settings: ConnectSettings): string {
  const mode = settings.permissions.defaultMode;
  if (settings.mode !== "auto" || mode === "readOnly") return mode;
  return `${mode} (AUTO: nothing asks — deletes and commands outside the workspace run without confirmation)`;
}

/** 이 명령이 손상된 plans.json · goals.json 을 보관했으면 결과 앞에 한 줄로 알린다 (2026-11-04 QA BUG-031). 글이 없는 결과는 상태 사건으로 낸다. */
function withStoreRecoveryNotice<T extends SlashCommandResult | undefined>(result: T, context: SlashCommandContext): T | SlashCommandResult {
  const notice = [context.goalStore?.takeRecoveryNotice?.(), context.planStore?.takeRecoveryNotice?.()].filter((line): line is string => Boolean(line))
    .map((line) => localizeRuntimeMessage(line, resolveLanguageSetting(context.settings.language, Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en")).join("\n");
  if (!notice) return result;
  if (result?.kind === "text") return { ...result, text: `${notice}\n${result.text}` };
  if (result?.kind === "error") return { ...result, message: `${notice}\n${result.message}` };
  context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: `store-recovery-${context.session.id}`, message: notice });
  return result;
}

/** 질문 만료로 계획 · 목표를 시작하지 못했을 때의 안내 — 일반 실행의 RUN_AWAITING_INPUT 과 같은 문장 + 목표 + 다시 시도할 명령 (2026-11-04 QA BUG-020). */
function gateExpiredResult(command: "/plan-execute" | "/goal", objective: string, context: SlashCommandContext): SlashCommandResult {
  const language = resolveLanguageSetting(context.settings.language, Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en";
  const described = describeRunStop("awaiting_input", { cause: "QUESTION_EXPIRED" }, language);
  const nothingStarted = language === "ko"
    ? `아직 아무것도 실행하지 않았습니다. 목표: ${objective}\n다시 시도: ${command} "${objective}"`
    : `Nothing has been run yet. Objective: ${objective}\nTo try again: ${command} "${objective}"`;
  return { kind: "error", message: `${described?.message ?? "QUESTION_EXPIRED"} ${described?.hint ?? ""}\n${nothingStarted}` };
}

/**
 * Plan 81 §6 — apply the ambiguity-clarification gate (or the legacy plan.confirmDecomposition
 * fallback when the gate itself is off) to an objective before /plan-execute or /goal decomposes
 * it. Every "can't judge" path fails OPEN — gate disabled, wrong scope, no questionHandler with
 * skipOnNonInteractive on, or no secrets to build a runtimeFactory (§11-E) — so the caller always
 * gets an objective to proceed with and is never blocked on something that cannot arrive.
 */
export async function applyAmbiguityGate(objective: string, scope: "plan" | "goal", context: SlashCommandContext): Promise<{ objective: string; proceed: boolean; questionExpired?: boolean }> {
  /*
   * 질문 만료는 예외로 올라온다(데스크톱 `QUESTION_EXPIRED`). 잡지 않으면 슬래시 명령 전체가 예외로 끝나고 목표가 사라졌다
   * (2026-11-04 QA BUG-020, 스스로 묻는 6분이 통째로 날아감). 사람이 자리를 비운 것이므로 추측으로 파일을 바꾸지 않고, 멈춘 뒤 다시 시도할 길을 준다.
   */
  try {
    return await runGateForObjective(objective, scope, context);
  } catch (error) {
    if (isQuestionExpiry(error)) return { objective, proceed: false, questionExpired: true };
    throw error;
  }
}

async function runGateForObjective(objective: string, scope: "plan" | "goal", context: SlashCommandContext): Promise<{ objective: string; proceed: boolean }> {
  const gate = context.settings.ambiguityGate;
  // Plan 88 (W-1): the gate exists to ask the USER for clarification. In an unattended pipeline
  // (autopilot execution stage, workflow-resume re-dispatch) there is no user answering — the
  // question card just burns the full 10-minute CARD_WAIT_TIMEOUT_MS before failing open (observed:
  // every autopilot run stalled ~10 min between "stage execution" and the decompose runtime).
  // Plan 99: when the user explicitly enabled the gate, kept autonomousInterview on, AND a live
  // question handler exists (VSIX sidebar / interactive CLI), the deep interview runs mid-pipeline
  // too; every other autonomous context keeps the Plan 88 instant fail-open. The legacy
  // confirmDecomposition fallback below never runs autonomously — it is a yes/no confirmation,
  // not ambiguity resolution, and would reintroduce the per-plan stall Plan 88 removed.
  if (context.autonomous && !allowAutonomousInterview(gate, Boolean(context.questionHandler))) return { objective, proceed: true };
  const scopeMatches = gate.scope === "both" || gate.scope === scope;
  const noHandler = !context.questionHandler;

  if (gate.enabled && scopeMatches && context.secrets && !(noHandler && gate.skipOnNonInteractive)) {
    const effectiveHandler = context.questionHandler ?? AUTONOMOUS_QUESTION_HANDLER;
    const isBrownfield = ["package.json", ".git", "pyproject.toml", "Cargo.toml", "go.mod"].some((marker) =>
      existsSync(path.join(context.session.workspaceRoot, marker)),
    );
    // Plan 126 (S-06): run the gate against a DETACHED copy of the session. ConversationRuntime
    // replaces `session.messages` with its working set at the end of every run, so sharing the durable
    // session made each gate round persist its scoring prompt and JSON verdict into the conversation
    // — and every later plan-phase turn (which shares that same session) then saw them. A weak local
    // model reproduced the gate's verdict JSON verbatim, numbers and all, inside phase execution turns,
    // burning an iteration each time. The gate is self-contained (it carries its own `transcript` in
    // the prompt and only reads `runResult.text`), so it needs nothing from the durable history. The id
    // is preserved so any id-keyed correlation still lines up; only the message log is detached.
    const gateSession = { ...context.session, messages: [] };
    const runtimeFactory: AmbiguityGateRuntimeFactory = () =>
      createRuntimeEnvironment({
        settings: context.settings,
        secrets: context.secrets!,
        workspaceRoot: context.session.workspaceRoot,
        ...runtimeContextStoreOptions(context),
        session: gateSession,
        prompter: context.prompter ?? new AutoPermissionPrompter(false),
        trustStore: context.trustStore,
        questionHandler: effectiveHandler,
        runPurpose: "ambiguity-gate",
        cliPath: context.cliPath,
        // 분리 사본에서 읽은 것은 본래 대화의 모델이 보지 못했다 — 쓰기 신선도 기억을 나누지 않는다 (종합 QA 2026-10-17, 검토 MEDIUM-1).
        isolatedWriteFreshness: true,
      }).then((env) => ({ runtime: env.runtime, session: gateSession }));
    // Plan 114 (R-3): reaching here in an autonomous context means allowAutonomousInterview already
    // passed (line above) — the interview runs unattended (autopilot stage, workflow-resume), so every
    // round is an LLM round-trip with no user to answer quickly. Cap rounds tighter than the
    // interactive default so an unattended run cannot spend the full maxRounds burning tokens/time
    // before proceeding. Interactive runs (context.autonomous falsy) keep the configured maxRounds.
    const effectiveGate = { ...gate, maxRounds: effectiveMaxRounds(gate, Boolean(context.autonomous)) };
    // Plan 113 (F-4): pass the caller's emit so the gate's per-round LLM calls surface liveness
    // (round announcements, stall watch, recoveries) in the VSIX sidebar and CLI instead of running
    // as an invisible multi-minute silence on slow local models.
    // QA1029 1.7.4 재검증 CLI-R-008: 계획 전 게이트 구간에 plan 사건이 하나도 없어, JSON 소비자 · 계획 카드에는 느린 모델에서 10 분이
    // 빈 화면이었다. 분해 턴의 "decomposing" 표시처럼 이 구간의 시작을 알린다(라운드별 진행은 게이트의 status 가 잇는다).
    if (scope === "plan") {
      context.emit?.(planProgressEvent(`plan-gate-${context.session.id}`, "clarifying", "Plan clarity check: assessing the objective before planning (read-only lookups, no changes)…"));
    }
    const result = await runAmbiguityGate(objective, isBrownfield, effectiveGate, runtimeFactory, effectiveHandler, context.abortSignal, context.emit);
    return { objective: result.objective, proceed: true };
  }

  if (!context.autonomous && !gate.enabled && context.settings.plan.confirmDecomposition && context.questionHandler) {
    const result = await runConfirmDecompositionFallback(objective, context.questionHandler);
    return { objective, proceed: result.proceed };
  }

  return { objective, proceed: true };
}

async function runGoalLoop(goal: Awaited<ReturnType<GoalStore["create"]>>, context: SlashCommandContext): Promise<{ goal: typeof goal; message: string }> {
  // Use the host prompter when provided (CLI / VSIX) so write/network/execute calls surface through
  // the user's normal approval flow. Fall back to AutoPermissionPrompter only when no host prompter
  // is available (e.g. ad-hoc test contexts).
  const effectiveSettings = await resolveAutonomousExecutionSettings(context, `goal-${goal.id}`);
  // F-6 (Plan 104): the runtime environment's questionHandler is what the ask_user_question TOOL uses
  // when the model spontaneously calls it mid-run. Plan 103 (F-1) already gated the PROMPT text that
  // invites such questions on allowAutonomousInterview, but a model can still call the tool unprompted;
  // without this gate it reached a live handler (VSIX sidebar card) and waited out the full
  // CARD_WAIT_TIMEOUT_MS in an autonomous run with no one to answer it. Gate the same way here so an
  // unprompted question is answered with its default immediately when the interview gate is off.
  const questionHandler = allowAutonomousInterview(context.settings.ambiguityGate, Boolean(context.questionHandler))
    ? (context.questionHandler ?? AUTONOMOUS_QUESTION_HANDLER)
    : AUTONOMOUS_QUESTION_HANDLER;
  const executionJournal = new ExecutionJournal(context.session.workspaceRoot);
  const factory: GoalRuntimeFactory | undefined = context.secrets
    ? (runContext) => createRuntimeEnvironment({
        settings: effectiveSettings,
        secrets: context.secrets!,
        workspaceRoot: context.session.workspaceRoot,
        ...runtimeContextStoreOptions(context),
        session: context.session,
        prompter: context.prompter ?? new AutoPermissionPrompter(false),
        trustStore: context.trustStore,
        questionHandler,
        // F-4 (Plan 105): mark goal/ralph iterations as orchestration-internal so the Second Brain
        // hooks skip them (SB-1) — goal verification narration was captured into the vault and prior
        // notes injected into iteration prompts because these runs defaulted to "normal".
        runPurpose: "goal-iteration",
        cliPath: context.cliPath,
        mutationCheckpoint: runContext?.mutationCheckpoint,
      }).then((env) => {
        // 계획 실행과 같이 호스트의 추적기를 회차 런타임에 붙인다 — 없으면 `/goal` · `ralph:` 의 변경이 `/undo` 대상이 아니다 (2026-11-04 QA BUG-002).
        if (context.mutationTracker) env.toolExecutor.setMutationTracker(context.mutationTracker);
        return { runtime: env.runtime, session: context.session };
      })
    : undefined;
  const rollbackNotices: string[] = [];
  const runtime = new GoalRuntime(
    context.goalStore,
    context.session.workspaceRoot,
    factory,
    context.settings.goal.decisionScoreThreshold,
    context.settings.completionVerification,
    executionJournal,
    // Plan 153 §4-C: 버린 회차를 되돌리는 통로. 이미 있는 실행 취소 기구를 그대로 쓴다.
    goalIterationReverter(context, (notice) => {
      rollbackNotices.push(notice);
      context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: `goal-${goal.id}`, message: notice });
    }),
  );
  // Hard bound: at most maxIterations+1 calls (iterate increments goal.iteration each call). The +1
  // covers the terminal call that detects the cap. This is a safety net; iterate's own caps normally
  // stop the loop first (paused on budget/failure, completed on success).
  const hardBound = Math.max(1, context.settings.goal.maxIterations) + 1;
  let last = { goal, stopReason: "paused" as string, message: "Goal not run." };
  for (let i = 0; i < hardBound; i++) {
    if (context.abortSignal?.aborted) { last = { ...last, message: "Goal run aborted." }; break; }
    const result = await runtime.iterate(goal, context.abortSignal, context.emit);
    last = result;
    context.emit?.(goalRuntimeEvent(result.goal, result.goal.status, result.message));
    if (result.goal.status === "running") continue;
    // Plan 118 F-05: a "recoverable" pause (non-success LLM turn, verifier/completion-gate failure) is
    // the "keep working until verified" contract that /ralph and /goal loops are meant to honor. Flip
    // the goal back to running and iterate again so the model gets another turn to make progress.
    // iterate()'s own caps (maxConsecutiveFailures/maxVerifierFailures → status "failed") and this
    // loop's hardBound bound the retries. A "user-gate"/"budget" pause needs a human or a raised budget
    // and stops here, as does any completed/failed terminal state.
    if (result.goal.status === "paused" && result.pauseKind === "recoverable") {
      result.goal.status = "running";
      continue;
    }
    break;
  }
  // Plan 118 F-05/F-06: never return a goal still "running" — no live driver is behind it once the loop
  // exits, so startup auto-resume would re-drive a zombie. An abort is a user_cancelled pause; otherwise
  // the loop ran out of its hard bound while recoverable retries kept it running.
  if (last.goal.status === "running") {
    last.goal.status = "paused";
    if (context.abortSignal?.aborted) {
      last.goal.lastStopReason = "aborted";
      // QA1029 T1 후속: lease 를 잃어 끊긴 중단은 사용자 취소가 아니다.
      const leaseLost = leaseLostFromSignal(context.abortSignal);
      last.goal.events.push({ timestamp: new Date().toISOString(), message: leaseLost ? leaseLostPauseMessage("Goal", leaseLost) : "Goal paused: run stopped by user (user_cancelled)." });
    } else {
      last.goal.lastStopReason = "paused";
      last.goal.events.push({ timestamp: new Date().toISOString(), message: "Goal paused: driver hard bound reached after repeated recoverable retries. Resume with /goal resume." });
    }
    await context.goalStore.save(last.goal).catch(() => undefined);
  }
  // 되돌리지 않은 회차는 요약에도 남긴다(사건은 `GoalRuntime` 이 남긴다). 앞에 붙여 끝 문구로 판정하는 저널을 흔들지 않는다.
  return { goal: last.goal, message: rollbackNotices.length > 0 ? `${[...new Set(rollbackNotices)].join("\n")}\n${last.message}` : last.message };
}

/**
 * Plan 131 (F-11): a session accumulates non-terminal plan/goal records because create() never closes
 * the previous one, and `active()` only ever returns the FIRST match — so every older non-terminal
 * record becomes invisible while still being walked by startup reconciliation.
 *
 * §17.3 allows exactly two remedies here, and no more: make the records VISIBLE, and offer EXPLICIT
 * cleanup. Automatic supersede stays forbidden (TRAP-8) — it would silently close work the user never
 * asked to close, and there is no way to tell a stale leftover from a plan they intend to resume.
 */
const NON_TERMINAL_PLAN_STATUSES: PlanRecord["status"][] = ["draft", "running", "paused"];

function isNonTerminalPlan(plan: PlanRecord): boolean {
  return NON_TERMINAL_PLAN_STATUSES.includes(plan.status);
}

/**
 * Session-scoped on purpose. Plan 118 F-03 already showed what crossing that boundary costs: ids
 * collide across sessions, and an unscoped lookup can reassign another session's record.
 */
async function sessionPlans(context: SlashCommandContext): Promise<PlanRecord[]> {
  return (await context.planStore.list()).filter((plan) => plan.sessionId === context.session.id);
}

async function planListText(context: SlashCommandContext): Promise<string> {
  const plans = await sessionPlans(context);
  if (plans.length === 0) return "No plans for this session.";
  const activeId = (await context.planStore.active(context.session.id))?.id;
  const lines = plans.map((plan) => {
    const done = plan.phases.filter((phase) => phase.status === "completed").length;
    const marker = plan.id === activeId ? "*" : " ";
    return `${marker} ${plan.id}  ${plan.status.padEnd(9)} ${done}/${plan.phases.length} phases  ${plan.objective}`;
  });
  const nonTerminal = plans.filter(isNonTerminalPlan);
  if (nonTerminal.length > 1) {
    lines.push(
      "",
      `${nonTerminal.length} non-terminal plans exist for this session; only the one marked * is reachable as the active plan.`,
      "Close a stale one explicitly with /plan-execute clear <planId> — nothing is closed automatically.",
    );
  }
  return lines.join("\n");
}

async function planHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const rawCommand = args.trim();
  const [commandToken = "", ...commandArgs] = rawCommand.split(/\s+/);
  const rawSubcommand = commandToken.toLowerCase();
  // Plan 124 (R-01/R-02): `approve` and `resume` are DISTINCT commands, not aliases. `approve` (below)
  // completes a review checkpoint WITHOUT re-running its LLM turn — it drives step() with approveReview,
  // which the orchestrator's preflight turns into a direct completion of a pendingReviewApproval phase.
  // A blind `resume` of a review checkpoint is refused so it cannot re-run the phase without approval, and a
  // legacy-ambiguous/unknown-after-crash `pendingGate` is enforced explicitly further down. No token is
  // rewritten to the other command here — each keeps its own semantics.
  const command = rawSubcommand;
  const knownCommand = ["status", "list", "pause", "resume", "clear", "graph", "retry-phase", "approve"].includes(command);
  if (!context.settings.plan.enabled && !["status", "list", "graph"].includes(command)) {
    return { kind: "error", message: "Plan feature is disabled (plan.enabled=false)." };
  }
  /*
   * QA v60: 같은 자리의 Plan 131 F-11 과 같은 계열이다 — 그때는 `list` 가 목표가 되어 "list" 라는
   * 계획이 만들어졌고, 여기서는 **빈 입력**이 목표 없는 계획을 만들어 실행까지 갔다(실측).
   * 기능 게이트 다음, 활성 레코드를 읽거나 바꾸기 전에 세운다.
   */
  if (!rawCommand) {
    return { kind: "error", message: "Usage: /plan-execute <objective>  (or: status | list | graph | pause | resume [phaseId] | approve [phaseId] | retry-phase <id> | clear [planId])" };
  }
  // Plan 131 (F-11): `list` was missing from knownCommand while the feature gate above and the
  // legacy-ambiguous gate below BOTH already treated it as a read-only command — so `/plan-execute
  // list` fell through to the creation branch and created (and drove) a plan whose objective was
  // literally "list". Handled here, before anything reads or mutates the active record.
  if (command === "list") {
    if (commandArgs.length > 0) return { kind: "error", message: "Usage: /plan-execute list" };
    return { kind: "text", text: await planListText(context) };
  }
  let active = await context.planStore.active(context.session.id);
  if (!rawCommand || !knownCommand) {
    const rawObjective = stripQuotes(rawCommand || "Untitled plan");
    const gateResult = await applyAmbiguityGate(rawObjective, "plan", context);
    if (gateResult.questionExpired) return gateExpiredResult("/plan-execute", rawObjective, context);
    if (!gateResult.proceed) {
      return { kind: "text", text: "Plan creation cancelled (declined at the confirmation prompt)." };
    }
    const objective = gateResult.objective;
    // llmDecomposition: run ONE decomposition turn so the model fills phases via plan_decompose,
    // then EXECUTE the created plan to completion. Previously this returned kind:"run" (decompose
    // only) and never drove the plan through the orchestrator — the model was left to "do the work"
    // in free-form continue-runs, which (with a failing discovery tool) looped indefinitely. The
    // decompose turn is bounded by the runtime's own caps; runPlanLoop then runs each phase.
    // R-1 (Plan 74): a documentation/plan-file objective ("…계획 md 파일로 만들어줘", "write the design
    // doc") is a writing task, not a build. Skip LLM decomposition entirely so it does NOT get broken
    // into implementation phases (which then try to edit non-existent source files); the static template
    // (decomposePlan → isDocumentationObjective) produces a single write-the-file phase instead.
    // F-8 (Plan 104): track WHY the static template ends up being used, if it does, so that fallback is
    // surfaced as an explicit event instead of silently degrading decomposition quality. A documentation
    // objective intentionally skips LLM decomposition (R-1 above) — that is correct behavior, not a
    // fallback, so it is not flagged here.
    let decompositionFallbackReason: string | undefined;
    if (!isDocumentationObjective(objective) && context.settings.plan.llmDecomposition && context.secrets) {
      const maxPhases = context.settings.plan.maxPhases;
      const defaultMode = context.settings.plan.defaultMode;
      const decomposePrompt = [
        `Call the plan_decompose tool EXACTLY ONCE to create an ordered phase plan for the objective below, then STOP.`,
        `Do NOT begin implementing — phase execution runs automatically right after decomposition.`,
        `Objective: "${objective}"`,
        ``,
        `Constraints:`,
        `- Produce at most ${maxPhases} phases.`,
        // R-4 (Plan 74): bias toward small, single-turn phases. Local models stall on large phases
        // (one phase that tries to "implement parallel image processing" never finishes a single turn);
        // many small phases done one-by-one complete far more reliably.
        `- Prefer small, single-focus phases: each phase should be completable in ONE focused turn (e.g. one file or one function). Many small phases are better than a few large ones — local models finish small phases far more reliably.`,
        `- Each phase needs: id (kebab-case), title, kind (program|decision|verification|documentation), objective, acceptance (1-3 short bullets), and dependsOn (ids of upstream phases, in order).`,
        `- Default mode hint: ${defaultMode}.`,
        `- Do not add unrelated work; stay scoped to the objective.`,
        // Plan 100 (F-4): a real-world 30-phase run spent >12 phases on "review/document/re-confirm the
        // plan" before any code was written, and several of those redundant phases wrote near-duplicate
        // summary files. Small phases are still correct (R-4, Plan 74) — the fix is disallowing phases
        // whose only output is re-reviewing/re-confirming a plan that was already produced, not undoing
        // the small-phase guidance.
        `- Every phase must produce a NEW concrete deliverable (code, a file, or a test) — never create a phase whose only purpose is to review, re-confirm, or re-document a plan/objective/summary an earlier phase already produced; that is redundant, not a phase.`,
        `- Order phases so real implementation (kind=program) starts as early as possible. Use kind=documentation only for phases that write a genuinely new document (not a restatement of this plan). Use kind=verification for exactly one final check, not repeated confirmations.`,
      ].join("\n");
      // Plan 126.1 (T-04): the decomposition turn is a meta sub-turn about the objective, exactly like
      // the ambiguity gate (S-06) — it produces a plan RECORD, and everything downstream reads that
      // record (planStore) plus the tool-result/text-delta events, never the session transcript. Run it
      // on a detached session copy so its "Call plan_decompose EXACTLY ONCE…" prompt and JSON output do
      // not persist into the conversation that every later plan-phase turn inherits, where a weak model
      // reproduces them verbatim instead of doing the phase's work.
      const decomposeSession = { ...context.session, messages: [] };
      const env = await createRuntimeEnvironment({
        settings: context.settings,
        secrets: context.secrets,
        workspaceRoot: context.session.workspaceRoot,
        ...runtimeContextStoreOptions(context),
        session: decomposeSession,
        prompter: context.prompter ?? new AutoPermissionPrompter(false),
        trustStore: context.trustStore,
        questionHandler: context.questionHandler,
        planStore: context.planStore,
        runPurpose: "plan-decomposition",
        cliPath: context.cliPath,
        // 분리 사본 — 위 게이트와 같은 이유로 쓰기 신선도 기억을 나누지 않는다 (종합 QA 2026-10-17, 검토 MEDIUM-1).
        isolatedWriteFreshness: true,
      });
      // Plan 65 (RC-1): drive ONLY a plan that plan_decompose creates during THIS turn. Previously we
      // re-queried planStore.active(), but active() also returns `paused` plans — so a leftover paused
      // plan from a PRIOR objective was picked up, runPlanLoop saw status!=="running" and ran zero
      // phases, and autopilot then advanced to ralph as if execution succeeded. Snapshot the session's
      // plan ids before the turn and select the new one after; if the model produced none (e.g. it only
      // narrated without calling the tool), fall through to the static-template create below — a FRESH
      // plan for THIS objective — instead of reusing the stale one.
      const beforePlanIds = new Set(
        (await context.planStore.list()).filter((p) => p.sessionId === context.session.id).map((p) => p.id),
      );
      // Plan 114 (R-4): mark the start of the decompose turn as a "plan" event — previously this
      // whole window (an LLM turn that can run several iterations on a slow model) had no progress
      // marker of its own, so the card/CLI showed nothing until the turn finished.
      context.emit?.(planProgressEvent(`plan-decompose-${context.session.id}`, "decomposing", "Plan decomposition: calling plan_decompose (LLM turn)…"));
      // Plan 71 (I-1): force the plan_decompose tool so a narration-only model is pushed to call it.
      // F-07 (Plan 119): capture the EXACT planId the plan_decompose tool result reports, instead of
      // only inferring it from a before/after ID diff below. The tool can UPDATE an existing
      // zero-progress plan in place (extraTools.ts's dedup reuse) rather than creating a new record —
      // when it does, the plan's id is already in beforePlanIds, so selectFreshlyCreatedPlan() alone
      // would miss it and this handler would wrongly fall through to a salvage/static-template plan,
      // discarding the model-authored phases that were actually saved (RC-08).
      let decomposedPlanIdFromToolResult: string | undefined;
      // Plan 125 (R-01): the FULL assistant transcript of the decompose turn. `RuntimeSummary.text`
      // only carries the tail still unflushed when the run ended, so a plan the model narrated in a
      // NON-final iteration (the no-tool recovery flushes it into history, then later tool iterations
      // leave an empty tail) was invisible to the salvage path below and a complete model-authored
      // plan was silently replaced by the generic template. `text-delta` is emitted 1:1 with the
      // runtime's own transcript buffer, so accumulating it here reconstructs the whole turn without
      // putting a potentially large string on every RuntimeSummary (the CLI --json renderer
      // serializes the entire summary).
      const decomposeTranscript: string[] = [];
      const decomposeRun = await env.runtime.run(
        {
          prompt: decomposePrompt,
          sessionId: context.session.id,
          abortSignal: context.abortSignal,
          model: context.settings.plan.phaseModel || undefined,
          toolChoice: context.settings.plan.forceToolChoice ? { name: "plan_decompose" } : undefined,
        },
        (event) => {
          if (event.type === "text-delta") decomposeTranscript.push(event.text);
          if (event.type === "tool-result" && event.name === "plan_decompose" && event.result && typeof event.result === "object") {
            const planId = (event.result as { planId?: unknown }).planId;
            if (typeof planId === "string" && planId) decomposedPlanIdFromToolResult = planId;
          }
          // Plan 125 (R-03): a SCHEMA-rejected plan_decompose call (e.g. "phases must be array") is
          // rejected by ToolExecutor BEFORE the handler runs, so the handler's own decompose-nudge —
          // which only covers the phases-MISSING case — never fires and the card/CLI showed nothing
          // for the whole retry round-trip. Scoped to the executor's validation prefix so handler-level
          // rejections, which already announce themselves, are not reported twice.
          if (event.type === "tool-error" && event.name === "plan_decompose" && event.message.startsWith("Invalid plan_decompose input:")) {
            context.emit?.(planProgressEvent(`plan-decompose-${context.session.id}`, "decompose-nudge", `Plan decomposition: plan_decompose call rejected — ${event.message}`));
          }
          context.emit?.(event);
        },
      );
      const decomposed =
        (decomposedPlanIdFromToolResult
          ? (await context.planStore.list()).find((p) => p.id === decomposedPlanIdFromToolResult && p.sessionId === context.session.id)
          : undefined) ??
        selectFreshlyCreatedPlan(await context.planStore.list(), context.session.id, beforePlanIds);
      if (decomposed) {
        context.session.currentPlanId = decomposed.id;
        await context.sessions.save(context.session);
        context.emit?.(planRuntimeEvent(decomposed, "created", "Plan decomposed — starting execution."));
        const result = await runPlanLoop(decomposed, context);
        return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, result.message) };
      }
      // Plan 71 (I-3): the model did not call plan_decompose, but may have emitted the phase plan as
      // text. Salvage it instead of discarding a good breakdown for the generic template.
      // Plan 125 (R-01): salvage from the accumulated transcript (see decomposeTranscript above), which
      // is a superset of the run's trailing `text`. salvagePhasesFromText takes the LAST phase plan in
      // the text, so a model that redrafted mid-turn still yields the plan it settled on.
      const decomposeText = decomposeTranscript.join("").trim();
      if (context.settings.plan.salvageDecomposition && decomposeText) {
        context.emit?.(planProgressEvent(`plan-decompose-${context.session.id}`, "decompose-salvage", "Plan decomposition: plan_decompose was not called — salvaging phases from decompose text…"));
        const salvaged = salvagePhasesFromText(decomposeText, maxPhases);
        if (salvaged && salvaged.length > 0) {
          const plan = await context.planStore.create(
            context.session.id,
            context.session.activeProfileId,
            objective,
            maxPhases,
            { phases: salvaged, maxConsecutivePhasePauses: context.settings.plan.maxConsecutivePhasePauses, defaultMode },
          );
          context.session.currentPlanId = plan.id;
          await context.sessions.save(context.session);
          context.emit?.(planRuntimeEvent(plan, "created", "Plan recovered from decompose text — starting execution."));
          const result = await runPlanLoop(plan, context);
          return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, result.message) };
        }
      }
      // Decomposition produced no NEW plan (model did not call plan_decompose) — fall through to the
      // static-template create-and-run below so a FRESH plan for THIS objective is created and run.
      decompositionFallbackReason = `produced no plan (stopReason=${decomposeRun?.stopReason ?? "unknown"})`;
    } else if (!isDocumentationObjective(objective) && !context.settings.plan.llmDecomposition) {
      decompositionFallbackReason = "off";
    } else if (!isDocumentationObjective(objective) && !context.secrets) {
      decompositionFallbackReason = "unavailable (no credentials)";
    }
    // inheritGoalDefaults: carry active goal's token budget into the new plan when configured.
    // 0 = 무제한 (2026-10-23): 둘 중 한쪽이 무제한이면 다른 쪽이 상한이다. `min(0, G)` 는 0 이 되어 목표가 정한 상한을 지웠다.
    let inheritedTokenBudget = context.settings.plan.planTokenBudget;
    if (context.settings.plan.inheritGoalDefaults) {
      const activeGoal = await context.goalStore.active(context.session.id);
      if (activeGoal?.tokenBudget && activeGoal.tokenBudget > 0) {
        inheritedTokenBudget = inheritedTokenBudget > 0 ? Math.min(inheritedTokenBudget, activeGoal.tokenBudget) : activeGoal.tokenBudget;
      }
    }
    if (decompositionFallbackReason) {
      // Plan 114 (R-4): promoted from a plain "status" event to "plan" (decompose-fallback) so this
      // moment surfaces the same way as the other decompose-turn markers above, instead of only
      // trickling into currentDetail through the generic status path.
      context.emit?.(planProgressEvent(`plan-decompose-${context.session.id}`, "decompose-fallback", `LLM decomposition ${decompositionFallbackReason} — generic template used.`));
    }
    const plan = await context.planStore.create(
      context.session.id,
      context.session.activeProfileId,
      objective,
      context.settings.plan.maxPhases,
      {
        tokenBudget: inheritedTokenBudget,
        maxConsecutivePhasePauses: context.settings.plan.maxConsecutivePhasePauses,
        defaultMode: context.settings.plan.defaultMode,
      },
    );
    context.session.currentPlanId = plan.id;
    await context.sessions.save(context.session);
    context.emit?.(planRuntimeEvent(plan, "created", "Plan created — starting execution."));
    // Create-and-run: previously returned after creation, leaving the plan idle until `/plan-execute
    // resume`. Now drive every ready phase to completion immediately (bounded loop, see runPlanLoop).
    const result = await runPlanLoop(plan, context);
    return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, result.message) };
  }
  if (["status", "pause", "graph"].includes(command) && commandArgs.length > 0) {
    return { kind: "error", message: `Usage: /plan-execute ${command}` };
  }
  // Plan 131 (F-11): `clear` now takes an OPTIONAL plan id so a stale non-terminal record — one that
  // `active()` will never return because a newer record shadows it — can be closed explicitly. No
  // argument keeps the pre-existing "close the active plan" behavior exactly.
  if (command === "clear" && commandArgs.length > 1) {
    return { kind: "error", message: "Usage: /plan-execute clear [planId]" };
  }
  if (command === "clear" && commandArgs[0]) {
    const targetId = commandArgs[0];
    const target = (await sessionPlans(context)).find((plan) => plan.id === targetId);
    if (!target) return { kind: "error", message: `No plan ${targetId} in this session. Use /plan-execute list to see the ids.` };
    if (!isNonTerminalPlan(target)) return { kind: "text", text: `Plan ${target.id} is already ${target.status}; nothing to clear.` };
    // Closed as "completed", the same terminal state a bare `clear` uses. A new status value would be
    // a persisted-schema change that older readers cannot interpret (§19), so the WHY goes in the
    // event log instead of into the status field.
    target.status = "completed";
    target.events.push({ timestamp: new Date().toISOString(), message: `Closed by an explicit /plan-execute clear ${target.id} (stale non-terminal record cleanup).` });
    await context.planStore.save(target);
    return { kind: "event", event: planRuntimeEvent(target, target.status, `Plan ${target.id} cleared.`) };
  }
  if (command === "resume" && commandArgs.length > 1) {
    return { kind: "error", message: "Usage: /plan-execute resume [phaseId]" };
  }
  /*
   * Plan 153 §4-B: `force` 는 이미 작업을 수행한 phase 의 재실행 확인을 건너뛴다. 오타를
   * 조용히 삼키지 않도록 **그 한 단어만** 받는다 — `retry-phase p1 fores` 는 계속 사용법
   * 오류다.
   */
  if (
    command === "retry-phase" &&
    (commandArgs.length < 1 ||
      commandArgs.length > 2 ||
      (commandArgs.length === 2 && commandArgs[1] !== "force" && commandArgs[1] !== "--force"))
  ) {
    return { kind: "error", message: "Usage: /plan-execute retry-phase <phaseId> [force]" };
  }
  if (command === "approve" && commandArgs.length > 1) {
    return { kind: "error", message: "Usage: /plan-execute approve [phaseId]" };
  }
  const resumePhaseId = command === "resume" ? commandArgs[0] : undefined;
  const approvePhaseId = command === "approve" ? commandArgs[0] : undefined;
  // retry-phase 도 단계 id 를 받는다 — 연속 멈춤 상한으로 failed 가 된 계획에서 상한 문구가 권한 `retry-phase <id>` 가
  // "No active plan." 이었다 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015).
  const phaseTargetId = resumePhaseId ?? approvePhaseId ?? (command === "retry-phase" ? commandArgs[0] : undefined);
  if (phaseTargetId && !active?.phases.some((phase) => phase.id === phaseTargetId)) {
    // Plan 118 F-03: restrict the phase-id fallback search to THIS session's plans. Common phase ids
    // ("impl", "verify", "phase-1") collide across sessions, so an unscoped search could select — and
    // then (below) reassign ownership of — another session's plan. Never cross the session boundary.
    const sessionPlansList = await context.planStore.list();
    // retry-phase 는 찾지 못하면 지금 계획을 그대로 둔다 — 그 계획에 대고 "Phase not found" 를 말해야 한다(종전 동작).
    const keepWhenMissing = command === "retry-phase" ? active : undefined;
    active = sessionPlansList.find(
      (plan) =>
        plan.sessionId === context.session.id &&
        ["draft", "running", "paused"].includes(plan.status) &&
        plan.phases.some((phase) => phase.id === phaseTargetId),
    )
      /*
       * 이 세션이 추적하는 계획이 연속 멈춤 상한으로 failed 가 됐으면 그 계획의 단계 지정 명령도 받는다 (2026-10-22 QA 후속).
       * 단계를 지정하지 않은 resume 은 이미 그 계획을 되살린다(F-07) — 단계를 지정한 [이 단계 이어서] · [승인] · retry-phase 만
       * 막다른 길이었다. 완료된 계획은 되살리지 않는다.
       */
      ?? sessionPlansList.find(
        (plan) =>
          plan.id === context.session.currentPlanId &&
          plan.sessionId === context.session.id &&
          plan.status === "failed" &&
          plan.phases.some((phase) => phase.id === phaseTargetId),
      )
      ?? keepWhenMissing;
  }
  if (command === "status") {
    // F-07 (Plan 119): the session's own tracked plan takes priority — active()'s session-scoped but
    // otherwise arbitrary "first running/paused/draft" pick is only the deterministic fallback for a
    // session with no (or a since-removed) currentPlanId. Also covers a plan that has since finished
    // (completed/failed) — `active()` alone never returns those.
    const bySessionCurrentId = context.session.currentPlanId
      ? (await context.planStore.list()).find((p) => p.id === context.session.currentPlanId)
      : undefined;
    const shown = bySessionCurrentId ?? active;
    return shown ? { kind: "event", event: planRuntimeEvent(shown, shown.status, formatPlanStatus(shown)) } : { kind: "text", text: "No active plan." };
  }
  if (command === "resume" && !resumePhaseId) {
    // F-07 (Plan 119): the session's own tracked plan takes priority over active()'s arbitrary pick
    // among ALL running/paused/draft plans for the session (which could be a stale plan left over from
    // an older objective) — active() is only the deterministic fallback when the session has no (or a
    // stale) currentPlanId. This also revives a plan that already left the active set entirely (e.g.
    // failed via the consecutive-pause cap), so an explicit resume actually retries it instead of
    // returning "No active plan".
    const bySessionCurrentId = context.session.currentPlanId
      ? (await context.planStore.list()).find((p) => p.id === context.session.currentPlanId)
      : undefined;
    if (bySessionCurrentId && bySessionCurrentId.status !== "completed") active = bySessionCurrentId;
  }
  if (!active) return { kind: "error", message: "No active plan." };
  if (command === "resume") {
    const reviewPhase = active.phases.find((phase) => phase.pendingReviewApproval && (!resumePhaseId || phase.id === resumePhaseId));
    if (reviewPhase) {
      return {
        kind: "error",
        message: `Phase ${reviewPhase.id} is waiting for review approval. Use /plan-execute approve ${reviewPhase.id} to accept it, or /plan-execute retry-phase ${reviewPhase.id} to redo it.`,
      };
    }
  }
  if (command === "approve") {
    // id 없는 approve 는 승인 대기 단계만 고른다 — 예산 소진 단계는 id 로만(버튼이 id 를 보낸다) 승인한다 (재검토 L-c).
    const phase = approvePhaseId
      ? active.phases.find((item) => item.id === approvePhaseId)
      : active.phases.find((item) => item.pendingReviewApproval);
    if (!phase) return { kind: "error", message: "No phase is waiting for review approval." };
    /*
     * 반복 예산을 다 쓰고 멈춘 단계는 "지금 상태 그대로 승인" 할 수 있다 (종합 QA 2026-10-17, 검토 M-4). 일을 하던 단계라
     * 결과가 이미 충분할 수 있는데, 길이 이어 가기(또 예산을 쓴다)와 다시 하기(처음부터)뿐이었다. 검토 게이트와 같은 길로
     * 보낸다 — 오케스트레이터의 승인 갈래가 단계를 완료하고 승인 기록(바꾼 파일 수 · 파일)을 남긴다.
     */
    /*
     * 변경 뒤 멈춘 단계(`failureAfterWork`)도 같다 (2026-10-22 QA 후속, C-BUG-015). 예전에는 approve <id> 가 "not waiting for review
     * approval" 로 거절됐고 resume 이 검토 게이트를 연 뒤에야 승인할 수 있었다 — CLI status 가 권한 resume 이 "use approve" 로 돌아왔다.
     * 무엇을 받는지는 호스트 손잡이와 같은 표(`planPhaseRecoveryActions`)가 정한다.
     */
    if (!phase.pendingReviewApproval && phase.status === "paused" && planPhaseRecoveryActions(phase).includes("approve")) {
      const afterBudget = phase.budgetExhausted === true;
      phase.pendingReviewApproval = true;
      phase.budgetExhausted = undefined;
      if (phase.workEvidence?.failureAfterWork) phase.workEvidence = { ...phase.workEvidence, failureAfterWork: false };
      pushPlanEvent(active, afterBudget
        ? `Phase ${phase.id} accepted as is via /plan-execute approve after its iteration budget ran out.`
        : `Phase ${phase.id} accepted as is via /plan-execute approve after it stopped with changes already applied.`);
    }
    if (!phase.pendingReviewApproval) return { kind: "error", message: `Phase ${phase.id} is not waiting for review approval.` };
    active.status = "running";
    active.currentPhaseId = phase.id;
    /*
     * 승인은 사람의 명시적 결정이다 — resume · retry-phase 처럼 연속 멈춤 수를 지운다 (종합 QA 2026-10-17, 재검토 HIGH-A).
     * `step()` 은 승인 갈래보다 **먼저** 연속 멈춤 상한을 본다. 지우지 않으면 상한(기본 3)에 닿은 계획에서 승인이 계획을
     * `failed` 로 만들었고, 그 뒤 resume 은 "No active plan." 이었다 — 기존 검토 게이트의 approve 도 같은 막다른 길이었다.
     */
    active.consecutivePhasePauses = 0;
    await extendBudgetsForExplicitResume(active, context.planStore, await explicitResumeTokenIncrement(context));
    await context.planStore.save(active);
    const result = await runPlanLoop(active, context, phase.id, true);
    return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, result.message) };
  }
  // Plan 124 (R-01/R-02): a legacy plan migrated to a "legacy-ambiguous" gate must not be BLIND-resumed
  // (a bare resume revives every failed/running phase and re-runs — re-doing already-completed work is
  // exactly the V-01 symptom). Read-only/finishing commands pass through; an EXPLICIT phase-targeted
  // resume/retry-phase is the user's deliberate choice, so it clears the gate and proceeds; a bare
  // resume (and approve, which cannot be inferred for a legacy phase) is refused with guidance.
  if (active.pendingGate?.kind === "legacy-ambiguous" && !["status", "graph", "list", "pause", "clear"].includes(command)) {
    const explicitPhaseTarget = (command === "resume" && !!resumePhaseId) || command === "retry-phase";
    if (explicitPhaseTarget) {
      active.pendingGate = undefined;
      active.events.push({ timestamp: new Date().toISOString(), message: "Legacy-ambiguous pause cleared by an explicit phase-targeted command." });
    } else {
      return {
        kind: "error",
        message:
          "This plan predates the review-approval model, so its paused state is ambiguous and a blind resume could re-run already-completed work. Choose explicitly: /plan-execute resume <phaseId> to continue a specific phase, /plan-execute retry-phase <phaseId> to redo one, or /plan-execute clear to finish.",
      };
    }
  }
  if (active.pendingGate?.kind === "unknown-after-crash" && command === "resume") {
    active.pendingGate = undefined;
    active.events.push({ timestamp: new Date().toISOString(), message: "Unknown-after-crash gate cleared by explicit resume; phase will be retried." });
  }
  if (command === "graph") return { kind: "text", text: `${planGraphBackendLine(resolvePlanGraphBackend(context.settings))}\n${new PlanGraph(active).topology()}` };
  if (command === "retry-phase") {
    const phaseId = commandArgs[0];
    const phase = active.phases.find((p) => p.id === phaseId);
    if (!phase) return { kind: "error", message: `Phase not found: ${phaseId}` };
    /*
     * 다시 시도할 수 **없는** 것만 거부한다 — Plan 148 (사용자 보고).
     *
     * 예전에는 `failed` 와 `running` 만 받았다. 그런데 phase 가 멈추는 가장 흔한 길이
     * **`paused`** 다 — `tool_error`·`max_iterations`·승인 대기가 전부 그 상태로 간다
     * (`PlanOrchestrator` 의 `emit(plan, phase, "paused", …)`).
     *
     * 그래서 제품이 스스로 모순됐다. `PlanOrchestrator:280`·`:298`·`:691` 이 사용자에게
     * 이렇게 안내한다:
     *
     * > Use /plan-execute approve <id> to accept it, or /plan-execute retry-phase <id> to redo it.
     *
     * 안내대로 누르면 "is not failed or stuck running (current: paused)" 로 거부당했고,
     * 남은 출구가 **승인뿐**이었다 — 그리고 승인은 실패한 작업을 완료로 만든다.
     * 사용자가 보고한 "승인하면 phase 가 강제로 넘어간다" 가 그 결과다.
     *
     * 뒤집어서, **끝난 일은 계속 거부한다.** 넓히려는 것은 "멈춘 것을 다시" 이지
     * "끝난 것을 취소" 가 아니다 — 의존 phase 가 이미 그 결과를 쓰고 있을 수 있고,
     * 되돌리려면 그 여파를 함께 결정해야 한다.
     *
     * (`running` 이 여기 있는 이유는 그대로다: 프로세스가 phase 도중 죽으면 그 상태로
     * 남는데 `readyPhases()` 는 `running` 을 다시 내주지 않으므로, 없으면 영영 못 돌린다.)
     */
    if (phase.status === "completed" || phase.status === "skipped") {
      return { kind: "error", message: `Phase ${phaseId} is already ${phase.status} — retry-phase only redoes a phase that stopped (current: ${phase.status})` };
    }
    /*
     * 다시 돌려도 되는지 **묻는다** — Plan 153 §4-B.
     *
     * Plan 148 이 "멈춘 phase 를 다시 시도할 수 있게" 문을 열었지만 그때 묻지 않은 것이
     * 있다: **그 phase 가 이미 무엇을 했는가.** 파일을 쓴 phase 와 테스트만 돈 phase 가
     * 같은 취급을 받아, 배포나 `git push` 를 포함한 phase 를 다시 돌리면 조용히 두 번
     * 일어난다.
     *
     * 판정은 **선언이 아니라 관측**을 우선한다. `workEvidence`(Plan 124)에 그 phase 가
     * 실제로 성공시킨 변경 도구 호출 수가 이미 들어 있다 — 선언은 "바꿀 생각이다" 이고
     * 관측은 "바꿨다" 인데, 재시도 안전성에 필요한 것은 후자다. `effect` 선언은 관측이
     * 덮지 못하는 두 자리만 메운다(`PhaseRecord.effect` 주석 참고).
     *
     * 기록이 없는 phase 는 **예전 그대로 즉시** 돈다. 거기까지 확인을 요구하면 Plan 148 이
     * 연 길을 다시 좁히는 것이고, 그러면 "다시 시도" 는 또 쓸모없어진다.
     */
    const mutationCount = phase.workEvidence?.mutationCount ?? 0;
    // 안내(`next:` · `Next:` · 버튼)와 같은 판정을 쓴다 — `PendingGate.retryPhaseNeedsConfirmation` (review19 L-1).
    const needsRetryConfirmation = retryPhaseNeedsConfirmation(phase);
    const forced = commandArgs.slice(1).some((arg) => arg === "force" || arg === "--force");
    if (needsRetryConfirmation && !forced) {
      const changed = mutationCount > 0
        ? `이미 ${mutationCount}건을 변경했습니다${phase.workEvidence?.files?.length ? ` (${phase.workEvidence.files.slice(0, 3).join(", ")}${phase.workEvidence.files.length > 3 ? " 외" : ""})` : ""}`
        : `effect=mutating 으로 선언된 phase 입니다`;
      const ask = `Phase ${phaseId} 를 다시 실행하면 그 작업이 한 번 더 일어납니다 — ${changed}. 그래도 다시 실행할까요?`;
      /*
       * 물어볼 수 있으면 막지 않고 **묻는다**. 물어볼 상대가 없을 때(CLI --json, 자율 실행)만
       * 거부하며, 그때도 "안 됩니다" 로 끝내지 않고 이유와 출구를 함께 준다 — 이유 없는
       * 거부는 사용자에게 Plan 148 이전으로 되돌아간 것처럼 보인다.
       */
      if (context.questionHandler) {
        const questionId = createId("retry-effect");
        const answer = await context.questionHandler.askUserQuestion({
          questionId,
          toolCallId: questionId,
          question: ask,
          choices: ["yes", "no"],
          defaultAnswer: "no",
          input: { phaseId, mutationCount },
        }).catch(unansweredIfExpired);
        /*
         * 답이 오지 않으면 **하지 않는다**. 되돌릴 수 없는 일에서 침묵은 승낙이 아니다.
         *
         * 그리고 거절에도 **출구를 함께 준다.** 실측(설치본, 비대화형 CLI)에서 이 경로가
         * "취소했습니다" 로만 끝나 사용자가 다음에 무엇을 해야 하는지 알 수 없었다 —
         * 이유 없는 거부는 Plan 148 이전으로 되돌아간 것처럼 보인다는 그 문제가, 안내가
         * 빠진 쪽 분기에서 그대로 재현됐다.
         */
        if (!answer.answered || answer.answer === "no") {
          return {
            kind: "error",
            message: `Phase ${phaseId} 재실행을 취소했습니다 — ${changed}. 그래도 다시 실행하려면 /plan-execute retry-phase ${phaseId} force 를 쓰세요.`,
          };
        }
      } else {
        return {
          kind: "error",
          message: `Phase ${phaseId} 는 ${changed}. 다시 실행하면 그 작업이 한 번 더 일어납니다 — 확인했다면 /plan-execute retry-phase ${phaseId} force 로 진행하세요.`,
        };
      }
    }
    phase.status = "pending";
    /*
     * 변경 뒤 멈춤 표시(`failureAfterWork`)도 지운다 (2026-11-03 사용자 보고: "재시작을 2번 물어봄").
     *
     * 이 표시는 `PlanOrchestrator.step()` 의 검토 게이트를 한 번 연다. 남겨 두면 사용자가 위 확인에 yes 로 답한 재시도가 런 0 번으로
     * 그 게이트에 떨어져 같은 [다시 시도] 를 또 눌러야 했고, 확인 질문이 한 번 더 떴다(실측 VS Code 3/3). 다시 하기는 그 변경을
     * 알고 고른 것이다 — `approve` 가 같은 표시를 지우는 것과 같은 이유다. 작업 증거(변경 수 · 파일)는 남긴다.
     */
    if (phase.workEvidence?.failureAfterWork) phase.workEvidence = { ...phase.workEvidence, failureAfterWork: false };
    /*
     * 승인 대기 표시를 **함께 지운다.** 남겨 두면 다시 돌린 phase 가 끝나기도 전에
     * `PlanOrchestrator` 의 승인 게이트(`phase.status === "paused" && pendingReviewApproval`)로
     * 다시 떨어진다 — 사용자는 "다시 시도" 를 눌렀는데 같은 승인 화면을 또 만난다.
     */
    phase.pendingReviewApproval = false;
    /*
     * 반복 예산 소진 표시도 지운다 (종합 QA 2026-10-17, 검토 M-1). 다시 하기는 처음부터다 — 남겨 두면 단계 프롬프트가 "이미 바꾼
     * 파일 · 다시 하지 말라" 를 실어 사용자가 고른 것과 반대로 지시한다. 연장 횟수도 새로 센다.
     */
    phase.budgetExhausted = undefined;
    phase.budgetExtensions = undefined;
    active.status = "running";
    active.consecutivePhasePauses = 0;
    active.events.push({ timestamp: new Date().toISOString(), message: `Phase ${phaseId} reset to pending via retry-phase.` });
    await context.planStore.save(active);
    /*
     * 초기화한 다음 **실제로 돌린다** — QA v56 (사용자 보고).
     *
     * 여기까지는 상태만 바꾸고 이벤트를 반환했다. `active.status = "running"` 을 써 놓고
     * 돌리는 주체가 없었으므로 화면은 `/plan-execute - running  phase 2/18` 에서 멈춘 채
     * 남았다 — 진행 중이라고 적혀 있는데 아무것도 진행하지 않는다. 웹뷰의 [다시 시도] 는
     * 이 명령 **하나만** 보내므로(`ui/webview/main.js` 의 plan 카드 버튼) 사용자가 이어서
     * 누를 것도 없었고, 좀비 강등(`PlanStore.reconcileStaleRunning()`)은 그 함수 주석대로
     * **startup 전용**이라 세션 중에는 구제되지 않았다.
     *
     * 그래서 불변식은 이것이다: `plan.status = "running"` 으로 저장하는 명령은 그 호출
     * 안에서 구동해야 한다. `approve`(`runPlanLoop(…, phase.id, true)`)와
     * `resume`(`runPlanLoop(…, resumePhaseId)`)이 이미 그렇게 한다.
     *
     * 예산 연장도 그 둘과 같이 가져간다. `extendBudgetsForExplicitResume` 의 주석이
     * **명시적 사용자 명령에서만** 부르라고 적어 둔 자리이고, `retry-phase` 가 바로 그
     * 셋째다 — 자동 드라이버에서 부르면 안전 상한이 스스로 자란다(Plan 131 §1.1).
     */
    await extendBudgetsForExplicitResume(active, context.planStore, await explicitResumeTokenIncrement(context));
    const result = await runPlanLoop(active, context, phaseId);
    return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, result.message) };
  }
  if (command === "pause") active.status = "paused";
  if (command === "resume") {
    if (resumePhaseId) {
      const phase = active.phases.find((candidate) => candidate.id === resumePhaseId);
      if (!phase) return { kind: "error", message: `Phase not found: ${resumePhaseId}` };
      if (phase.status === "failed") {
        return { kind: "error", message: `Phase ${resumePhaseId} is failed. Use /plan-execute retry-phase ${resumePhaseId}.` };
      }
      if (phase.status === "completed" || phase.status === "skipped") {
        return { kind: "error", message: `Phase ${resumePhaseId} is already ${phase.status}.` };
      }
      const unmetDependencies = phase.dependsOn.filter(
        (dependencyId) => active.phases.find((candidate) => candidate.id === dependencyId)?.status !== "completed",
      );
      if (unmetDependencies.length > 0) {
        return { kind: "error", message: `Phase ${resumePhaseId} is blocked by: ${unmetDependencies.join(", ")}` };
      }
      if (phase.status === "running") phase.status = "paused";
      active.currentPhaseId = phase.id;
      active.consecutivePhasePauses = 0;
      // Plan 118 F-03: the phase search above is now session-scoped, so `active` is always owned by
      // this session — record it as the current plan WITHOUT rewriting any record's sessionId (an
      // ownership change is never a side effect of resume).
      if (context.session.currentPlanId !== active.id) {
        context.session.currentPlanId = active.id;
        await context.sessions.save(context.session);
      }
      active.events.push({
        timestamp: new Date().toISOString(),
        message: `Phase ${resumePhaseId} explicitly resumed via /plan-execute resume.`,
      });
    } else {
      // General resume (no specific phase): an explicit user resume is a manual intervention, so give
      // the plan a fresh retry budget (otherwise a plan paused near the consecutive-pause cap fails
      // again on the very next pause) and revive any failed phases so execution can move forward.
      // Also revive phases stuck at "running" (orphaned by a crash/interrupt mid-phase): readyPhases()
      // never re-offers "running", so without this a plan with a stuck phase re-pauses on every resume
      // with the same "no ready phase" message, mirroring the phase-targeted resume branch above (L3458).
      active.consecutivePhasePauses = 0;
      for (const phase of active.phases) if (phase.status === "failed" || phase.status === "running") phase.status = "pending";
    }
    active.status = "running";
    await extendBudgetsForExplicitResume(active, context.planStore, await explicitResumeTokenIncrement(context));
    const result = await runPlanLoop(active, context, resumePhaseId);
    return { kind: "event", event: planRuntimeEvent(result.plan, result.plan.status, result.message) };
  }
  if (command === "clear") active.status = "completed";
  active.events.push({ timestamp: new Date().toISOString(), message: `Command: ${command}` });
  await context.planStore.save(active);
  return { kind: "event", event: planRuntimeEvent(active, active.status, `Plan ${command}.`) };
}

/**
 * Drive a plan to completion by repeatedly calling PlanOrchestrator.step while the plan stays
 * `running`. step() advances ONE ready phase per call; without this loop a plan with N phases would
 * need N `/plan-execute resume` invocations. The loop stops when the plan leaves `running` (completed/
 * paused/failed — e.g. a phase paused for review, verifier failure, or the consecutive-pause cap),
 * the abort signal fires, or a hard safety bound is hit (defense against a phase that never advances).
 */
/**
 * Plan 124 (R-10): one-line human summary of the plan's review/verifier policy and the next command a
 * paused phase will need. Shown once at plan start for CLI/VSIX parity so "왜 멈췄고 다음에 뭘 눌러야
 * 하나"가 실행 전에 보인다 — the U.txt user paused on every phase without knowing to use approve.
 */
function planPolicyLine(settings: SlashCommandContext["settings"]): string {
  const p = settings.plan;
  const manualReview = !p.autoCompleteWithoutVerifier || p.requireUserReviewBeforeNextPhase || p.decisionPolicy === "always";
  const next = manualReview
    ? "review pause → /plan-execute approve [phaseId]; recoverable pause → /plan-execute resume"
    : "phases auto-advance; watch with /plan-execute status";
  // Plan 125 (R-05): with autoCompleteWithoutVerifier=false, every phase that carries no verifier
  // command pauses for manual approval — and phases only get one when a decomposition sets it, so in
  // practice that is all of them. This is the combination that stalled the reported run, and the two
  // setting names do not make it obvious (the user had turned requireUserReviewBeforeNextPhase off,
  // expecting no gating). Say it before the plan starts rather than at the first pause.
  const warning = !p.autoCompleteWithoutVerifier
    ? " WARNING: autoCompleteWithoutVerifier=false, so every phase without its own verifier command pauses for manual approval. Set plan.autoCompleteWithoutVerifier=true to let phases advance."
    : "";
  return `Plan policy: autoCompleteWithoutVerifier=${p.autoCompleteWithoutVerifier}, requireUserReviewBeforeNextPhase=${p.requireUserReviewBeforeNextPhase}, decisionPolicy=${p.decisionPolicy}. Next: ${next}${warning}`;
}

/**
 * Plan 131 R-08: raise a plan's MONOTONIC step ceiling so an exhausted-but-legitimate plan can be
 * driven again, without ever resetting `stepCount` (TRAP-2: `stepCount` is `updateRevision`, and
 * rewinding it makes the webview's terminal-card dedup swallow every later pause/complete update).
 *
 * Deliberately called ONLY from the explicit user commands — `/plan-execute resume`, `approve`, and
 * `/workflow resume`'s linked-plan re-entry. It must NOT live inside `runPlanLoop`: that is also the
 * automatic driver for autopilot's execution stage and every objective-path drive, so extending
 * there would turn a hard safety ceiling into one that grows on its own (Plan 131 §1.1 / TRAP-9).
 */
/**
 * 명시적 재개가 계획 토큰 예산에 더할 양 (종합 QA 2026-10-17, 재검토 L-d). 기본은 `plan.planTokenBudget` 이다.
 * `plan.inheritGoalDefaults` 로 계획이 진행 중인 목표의 예산을 물려받는 경우에는 목표에 남은 토큰을 넘지 않는다 — 계획 예산만
 * 늘리면 목표가 정한 상한을 계획이 넘어선다. 목표를 읽지 못하면 기본값을 쓴다.
 *
 * 0 = 무제한 (2026-10-23). 예산이 0 인 계획은 `extendBudgetsForExplicitResume` 가 애초에 건드리지 않는다. 설정이 0 인데 예산이
 * 있는 계획(설정을 0 으로 바꾸기 전에 만들었거나 목표 예산을 물려받은 것)은 늘어야 한다 — 늘릴 양이 0 이면 재개해도 단계 시작의
 * 토큰 검사에서 곧바로 다시 멈춘다. 그 계획의 예산을 0(무제한)으로 바꾸지는 않는다: 기본 예산 한 번만큼 늘린다. 목표 예산이 0 이면
 * 목표는 증액을 묶지 않는다.
 */
async function explicitResumeTokenIncrement(context: SlashCommandContext): Promise<number> {
  const configured = context.settings.plan.planTokenBudget;
  const base = configured > 0 ? configured : createDefaultSettings().plan.planTokenBudget;
  if (!context.settings.plan.inheritGoalDefaults) return base;
  // 목표 저장소를 넘기지 않는 호출부(시험 · 일부 호스트)도 있다 — 읽지 못하면 기본값이다.
  let goal: Awaited<ReturnType<SlashCommandContext["goalStore"]["active"]>> | undefined;
  try {
    goal = await context.goalStore?.active(context.session.id);
  } catch {
    goal = undefined;
  }
  if (!goal?.tokenBudget || goal.tokenBudget <= 0) return base;
  return Math.max(0, Math.min(base, goal.tokenBudget - (goal.tokensUsed ?? 0)));
}

async function extendBudgetsForExplicitResume(plan: PlanRecord, store: PlanStore, tokenIncrement: number): Promise<void> {
  let changed = false;
  const budget = plan.stepBudget ?? MAX_PLAN_STEPS;
  if ((plan.stepCount ?? 0) >= budget) {
    plan.stepBudget = budget + MAX_PLAN_STEPS;
    pushPlanEvent(plan, `Plan step budget extended to ${plan.stepBudget} by an explicit resume (stepCount ${plan.stepCount} is preserved).`);
    changed = true;
  }
  /*
   * 계획 토큰 예산도 같은 규칙으로 늘린다 (종합 QA 2026-10-17, 검토 HIGH-2). 예산은 계획을 만들 때 설정에서 복사되고, 여기서
   * 늘지 않으면 다 쓴 계획은 재개해도 단계 시작의 토큰 검사에서 곧바로 다시 멈췄다 — 회복할 길이 없었다. 사용량은 지우지 않는다.
   */
  const used = plan.tokensUsed ?? 0;
  if (plan.tokenBudget && plan.tokenBudget > 0 && used >= plan.tokenBudget && tokenIncrement > 0) {
    plan.tokenBudget = Math.max(plan.tokenBudget, used) + tokenIncrement;
    pushPlanEvent(plan, `Plan token budget extended to ${plan.tokenBudget} by an explicit resume (tokensUsed ${used} is preserved).`);
    changed = true;
  }
  /*
   * 반복 예산 연장 횟수는 단계 기록에 남아 같은 드라이브에서 이어 센다(검토 M-3). 새로 세는 것은 사람의 명시적 재개뿐이다 —
   * 자동 드라이버가 늘리면 안전 상한이 스스로 자란다(이 함수의 위 주석과 같은 이유).
   */
  for (const phase of plan.phases) {
    if (phase.budgetExtensions && phase.status !== "completed" && phase.status !== "skipped") {
      phase.budgetExtensions = undefined;
      changed = true;
    }
  }
  if (changed) await store.save(plan).catch(() => undefined);
}

async function runPlanLoop(
  plan: Awaited<ReturnType<PlanStore["create"]>>,
  context: SlashCommandContext,
  preferredPhaseId?: string,
  approveReview = false,
): Promise<{ plan: typeof plan; message: string }> {
  const effectiveSettings = await resolveAutonomousExecutionSettings(context, `plan-${plan.id}`);
  // F-6 (Plan 104): two distinct uses of "questionHandler" must be wired separately here.
  // - toolQuestionHandler feeds the runtime environment's ask_user_question TOOL (a model can call it
  //   spontaneously during a phase run). Gated on allowAutonomousInterview so an unprompted question in
  //   an autonomous run is answered with its default immediately instead of waiting on a live UI card
  //   for the full CARD_WAIT_TIMEOUT_MS (the S-7 무언정지 symptom).
  // - orchestratorQuestionHandler feeds PlanOrchestrator's decisionPolicy="ask" phase-completion
  //   approval — a setting the user explicitly opted into, so it stays live/unGated (unchanged).
  const toolQuestionHandler = allowAutonomousInterview(context.settings.ambiguityGate, Boolean(context.questionHandler))
    ? (context.questionHandler ?? AUTONOMOUS_QUESTION_HANDLER)
    : AUTONOMOUS_QUESTION_HANDLER;
  const orchestratorQuestionHandler = context.questionHandler ?? AUTONOMOUS_QUESTION_HANDLER;
  const executionJournal = new ExecutionJournal(context.session.workspaceRoot);
  const factory = context.secrets
    ? (runContext: import("../../engine/runtime/PlanOrchestrator.js").PlanRuntimeFactoryContext | undefined) => createRuntimeEnvironment({
        settings: effectiveSettings,
        secrets: context.secrets!,
        workspaceRoot: context.session.workspaceRoot,
        ...runtimeContextStoreOptions(context),
        session: context.session,
        prompter: context.prompter ?? new AutoPermissionPrompter(false),
        trustStore: context.trustStore,
        questionHandler: toolQuestionHandler,
        planStore: context.planStore,
        runPurpose: "plan-phase",
        cliPath: context.cliPath,
        mutationCheckpoint: runContext?.mutationCheckpoint,
        // 없으면 넘기지 않는다 — CLI · VS Code 의 단계 런타임 옵션이 종전과 같다 (종합 QA 2026-10-17, X2 후속).
        ...(context.undoAffordance ? { undoAffordance: context.undoAffordance } : {}),
        // 없으면 넘기지 않는다 — 같은 이유 (종합 QA 2026-10-17, P2-8 후속).
        ...(context.hostLanguage ? { hostLanguage: context.hostLanguage } : {}),
        // 없으면 넘기지 않는다 — 같은 이유 (종합 QA 2026-10-17, P2-6 후속).
        ...(context.keepInterruptedReply ? { keepInterruptedReply: true } : {}),
      }).then((env) => {
        // 호스트가 넘긴 추적기를 단계 런타임에도 붙인다 — 없으면 종전과 같다 (종합 QA 2026-10-17, A5).
        // 단계별 추적기를 청한 호스트에는 그 단계의 것을 붙인다 (P3-13).
        const phaseTracker = runContext?.phaseId
          ? context.phaseMutationTracker?.({ planId: plan.id, phaseId: runContext.phaseId, title: runContext.phaseTitle })
          : undefined;
        const tracker = phaseTracker ?? context.mutationTracker;
        if (tracker) env.toolExecutor.setMutationTracker(tracker);
        return { runtime: env.runtime, session: context.session };
      })
    : undefined;
  const orchestrator = new PlanOrchestrator(context.planStore, {
    workspaceRoot: context.session.workspaceRoot,
    graphBackend: resolvePlanGraphBackend(context.settings),
    graphCheckpointPath: context.settings.plan.graphCheckpointPath,
    graphTraceEvents: context.settings.plan.graphTraceEvents,
    runtimeFactory: factory,
    emit: context.emit,
    abortSignal: context.abortSignal,
    requireUserReviewBeforeNextPhase: context.settings.plan.requireUserReviewBeforeNextPhase,
    decisionPolicy: context.settings.plan.decisionPolicy,
    decisionScoreThreshold: context.settings.plan.decisionScoreThreshold,
    questionHandler: orchestratorQuestionHandler,
    // Plan 99: phases may interview the user about ambiguous objectives ONLY when a live handler
    // exists — the AUTONOMOUS_QUESTION_HANDLER fallback would answer questions with their default,
    // so prompting the model to ask would waste a turn.
    // Plan 103 (F-1): gate on allowAutonomousInterview (which REQUIRES ambiguityGate.enabled), not
    // just autonomousInterview. autonomousInterview defaults to true and VSIX always has a live
    // handler, so the old condition invited mid-phase questions for EVERY user — an autopilot that
    // looked frozen for the 10-minute card timeout whenever the model felt unsure ("무언정지"). The
    // interview master switch is ambiguityGate.enabled (default off); phase-level questions are part
    // of that same opt-in feature, not an independent default-on behavior.
    allowClarifyingQuestions: allowAutonomousInterview(context.settings.ambiguityGate, Boolean(context.questionHandler)),
    model: context.settings.plan.phaseModel,
    // Without this, a phase that has no verifier command pauses the whole plan for manual confirmation,
    // so `autopilot:`/plan-execute stops after phase 1. Honor the user's plan.autoCompleteWithoutVerifier
    // setting (default true) so unverified phases auto-complete and the loop advances through all phases.
    allowUnverifiedAutoComplete: context.settings.plan.autoCompleteWithoutVerifier,
    preferredPhaseId,
    // Plan 71 (I-1/I-2): push narration-only models to actually call tools, and retry a no-op program
    // phase with an escalated prompt before pausing it.
    forceToolChoice: context.settings.plan.forceToolChoice,
    noToolRetryAttempts: context.settings.plan.noToolRetryAttempts,
    completionVerification: context.settings.completionVerification,
    // Plan 121 §3.9: window inputs for phase-boundary compaction telemetry (measurement only).
    contextWindow: context.settings.contextWindow,
    activeProfile: activeProfile(context.settings),
    maxOutputTokens: context.settings.generation.maxOutputTokens,
    // Plan 167 리뷰 M-10: 단계 경계 압축이 서버 계측 캐시를 같은 키로 조회하게 한다(키 원문은 지문 계산에만 쓴다).
    secrets: context.secrets,
    // Plan 123 F-05: hand the parent drive's shadow ledger down so genuine plan-phase retries and
    // router failovers during phase runs are attributed to phaseRetries/routerCandidates.
    driveLedger: context.driveLedger,
    executionJournal,
    approveReview,
  });
  // Hard bound: each step completes/pauses/skips at most one phase, so maxPhases+1 calls suffice for
  // a linear plan; double it to allow for re-runs of paused-then-resumed phases within one drive.
  const hardBound = Math.max(1, context.settings.plan.maxPhases) * 2 + 1;
  // Plan 124 (R-10): surface the review/verifier policy and the next command a paused phase will need
  // ONCE at plan start (never-driven plan), so a user in strict manual mode sees WHY a phase pauses and
  // which command to use — the exact confusion in the U.txt log. Both CLI and VSIX render this status
  // event, so the guidance reaches both hosts identically. Skipped on resume of an already-driven plan.
  if (!plan.stepCount) {
    context.emit?.(planProgressEvent(`plan-${plan.id}`, "policy", planPolicyLine(context.settings)));
  }
  let last = { plan, message: "Plan not run." };
  for (let i = 0; i < hardBound; i++) {
    if (context.abortSignal?.aborted) {
      // A cancellation can arrive between plan creation and the first orchestrator step. Promote the
      // draft to running so the common demotion below persists a resumable `paused` plan with the
      // user_cancelled event instead of leaving an undriven draft that autopilot reports as failed.
      if (last.plan.status === "draft") last.plan.status = "running";
      last = { ...last, message: "Plan run aborted." };
      break;
    }
    const result = await orchestrator.step(plan);
    last = { plan: result.plan, message: result.message };
    // F-09 (Plan 119): pass result.phase (the exact phase step() just processed) instead of relying on
    // plan.currentPhaseId, which lags behind until phase completion — the same accurate source
    // PlanOrchestrator's own inner events already use.
    context.emit?.(planRuntimeEvent(result.plan, result.plan.status, result.message, result.phase));
    if (result.plan.status === "running") continue;
    // F-7 (Plan 104): a "recoverable" pause (empty/incomplete LLM turn, narration-only, verifier
    // failure, etc.) is worth an automatic retry — step()'s own maxConsecutivePhasePauses cap (and this
    // loop's hardBound) already bound how many times that can happen before the plan is marked failed.
    // "user-gate"/"budget" pauses need a human decision or explicit resume, so they stop the loop here
    // exactly as before.
    // Plan 119 (F-05): a "recoverable" pause whose retryDisposition is "retry-later" (provider
    // unavailable — first-token timeout, or a repeated mid-stream timeout) or "none" (user abort) must
    // NOT be auto-retried here even though pauseKind is still "recoverable" — that immediate blind
    // resend is exactly RC-01~RC-05's amplification. Only fall through to the auto-retry when
    // retryDisposition is absent (older pause branches this plan did not change) or "retry-now".
    if (
      result.plan.status === "paused" &&
      result.pauseKind === "recoverable" &&
      result.retryDisposition !== "retry-later" &&
      result.retryDisposition !== "none"
    ) {
      // Plan 118 F-04/F-15: a recoverable failure that left its phase "failed" (runtime exception,
      // verifier failure, or completion-gate failure) is excluded from readyPhases(), so flipping the
      // plan back to "running" alone would dead-end on the next step ("no ready phase" → user-gate).
      // Revive the blocked phase to "pending" — the same thing the manual `/plan-execute resume` does
      // — so the automatic retry actually re-runs it. consecutivePhasePauses is deliberately NOT reset
      // here, so maxConsecutivePhasePauses still bounds how many times this can loop.
      if (result.phase && result.phase.status === "failed") result.phase.status = "pending";
      result.plan.status = "running";
      continue;
    }
    break;
  }
  // Plan 117 F-11: if the loop exhausted its hard bound while the plan is STILL "running" (repeated
  // recoverable pauses kept resetting it to running above), the driver is giving up — but the plan
  // record would be left "running" with no live driver behind it, so the next resume/startup would
  // re-enter the same non-terminating cycle. Demote it to an explicit "paused" with a diagnostic
  // event so /plan-execute status shows why it stopped and resume starts fresh instead of looping.
  if (last.plan.status === "running") {
    last.plan.status = "paused";
    // Plan 118 F-14①: the abort break above (context.abortSignal.aborted) also lands here with the
    // plan still "running". Distinguish a user Stop from a genuine hard-bound exhaustion — recording a
    // user_cancelled as "driver hard bound reached" misdiagnoses the cause on the card and in events.
    const aborted = context.abortSignal?.aborted === true;
    // QA1029 CLI-BUG-012: lease 를 잃어 끊긴 중단은 사용자 취소가 아니다 — 참 사유(lease_lost)와 할 일을 적는다.
    const leaseLost = aborted ? leaseLostFromSignal(context.abortSignal) : undefined;
    if (leaseLost) {
      const leaseMessage = leaseLostPauseMessage("Plan", leaseLost);
      pushPlanEvent(last.plan, leaseMessage);
      await context.planStore.save(last.plan).catch(() => undefined);
      context.emit?.(planRuntimeEvent(last.plan, "paused", leaseMessage));
      return { plan: last.plan, message: leaseMessage };
    }
    const reason = aborted
      ? "Plan paused: run stopped by user (user_cancelled)."
      : `Plan paused: driver hard bound (${hardBound} steps) reached while still running — too many recoverable pauses in one drive. Resume with /plan-execute resume, or split the plan if a phase keeps failing to make progress.`;
    pushPlanEvent(last.plan, reason);
    await context.planStore.save(last.plan).catch(() => undefined);
    context.emit?.(planRuntimeEvent(last.plan, "paused", aborted ? "Plan paused: stopped by user (user_cancelled)." : "Plan paused: driver hard bound reached (driver_hard_bound)."));
    last = { plan: last.plan, message: aborted ? "Plan paused: run stopped by user." : "Plan paused: driver hard bound reached without completing." };
  }
  return last;
}

function goalRuntimeEvent(goal: Awaited<ReturnType<GoalStore["create"]>>, status: string, message: string): RuntimeEvent {
  return {
    type: "goal",
    timestamp: new Date().toISOString(),
    runId: `goal-${goal.id}`,
    goalId: goal.id,
    status,
    message,
    iteration: goal.iteration,
    maxIterations: goal.maxIterations,
    // Surface the goal-scoped auto-continue cap so observers (CLI renderer, VSIX webview)
    // can show the configured limit alongside the runtime-wide setting.
    maxAutoContinues: goal.maxAutoContinues,
    tokenBudget: goal.tokenBudget,
    tokenEstimateUsed: goal.tokensUsed,
    objective: goal.objective,
    // 멈춘 이유 — CLI 종료 코드가 "설계된 검토 대기(0)" 와 "멈춤(1)" 을 가른다 (2026-10-22 QA 후속, C-BUG-006).
    ...(goal.status === "paused" && goal.pauseReason ? { pauseReason: goal.pauseReason } : {}),
    // review 멈춤이 실제로 승인을 기다리는지 — `pauseReason` 만으로는 모른다 (review19 L-6).
    ...(goal.status === "paused" && goal.pendingReviewApproval ? { pendingReviewApproval: true } : {}),
  };
}

/** Plan 114 (R-4): decompose-turn progress markers (start/nudge/salvage/template-fallback) that have
 * no plan record yet — unlike planRuntimeEvent, which requires one. Promoted to "plan" type (not
 * "status") so the workflow card's progress line and CLI both show a "plan decomposition …" step
 * instead of this window trickling in only as a throttled/overwritten status line. */
function planProgressEvent(runId: string, status: string, message: string): RuntimeEvent {
  return { type: "plan", timestamp: new Date().toISOString(), runId, status, message };
}

/**
 * Plan 119 (F-09): thin wrapper over the shared buildPlanRuntimeEvent() builder (also used by
 * PlanOrchestrator's own inner events) so the outer (post-step) event and any inner (mid-phase) event
 * for the same plan/phase always carry the identical planId/phaseIndex/phaseCount/phases snapshot.
 * `phase` is optional — pass the specific PhaseRecord a caller already has (more accurate than the
 * plan.currentPhaseId fallback, which is only updated on phase completion) when available.
 */
function planRuntimeEvent(plan: Awaited<ReturnType<PlanStore["create"]>>, status: string, message: string, phase?: PhaseRecord): RuntimeEvent {
  return buildPlanRuntimeEvent(plan, phase ?? plan.currentPhaseId, status, message);
}

/**
 * What `/plan-execute status` should say.
 *
 * The event this rides on has always carried the whole plan (objective, every phase, the current
 * index) for the VS Code card to draw. The message it carried was the literal string "Plan status.",
 * and the CLI renders a plan event as `[plan] <status>: <message>` — so the one host that has no
 * card printed six words and no state, while a paused run's own advice was "watch with
 * /plan-execute status" (measured 2026-08-23).
 *
 * Bounded on purpose: the phase list is what a status answer is, but a 30-phase plan must not push
 * the rest of the terminal away.
 */
const STATUS_PHASE_LINES = 8;

function formatPlanStatus(plan: Awaited<ReturnType<PlanStore["create"]>>): string {
  const index = plan.phases.findIndex((phase) => phase.id === plan.currentPhaseId);
  const position = index >= 0 ? ` · phase ${index + 1}/${plan.phases.length}` : ` · ${plan.phases.length} phase(s)`;
  const lines = [`Plan ${plan.id} [${plan.status}]${position} — ${truncateText(plan.objective, 80)}`];
  for (const [i, phase] of plan.phases.slice(0, STATUS_PHASE_LINES).entries()) {
    const marker = phase.id === plan.currentPhaseId ? "▶" : " ";
    lines.push(`  ${marker} ${i + 1}. [${phase.status}] ${truncateText(phase.title, 60)} (${phase.kind})`);
  }
  if (plan.phases.length > STATUS_PHASE_LINES) lines.push(`  … ${plan.phases.length - STATUS_PHASE_LINES} more phase(s)`);
  const pauses = plan.consecutivePhasePauses ?? 0;
  if (pauses > 0) lines.push(`  consecutive phase pauses: ${pauses}/${plan.maxConsecutivePhasePauses ?? 3}`);
  // The last event is where the reason for the current state lives (the pause message names it).
  const last = plan.events[plan.events.length - 1];
  if (last) lines.push(`  last: ${truncateText(last.message, 120)}`);
  /*
   * 다음 명령은 엔진이 **받는** 것만 적는다 (2026-10-22 QA 후속, C-BUG-015). 예전에는 언제나 "resume (or approve/retry-phase …)" 였는데
   * 변경 뒤 멈춘 단계는 resume 이 검토 게이트로 빠지고, 상한으로 failed 가 된 계획에는 next 줄이 아예 없었다. 호스트 손잡이와 같은
   * 표(`planRecoveryOf`)를 쓴다. 판독 불가한 옛 기록(legacy-ambiguous)은 단계를 지정한 명령만 받는다.
   */
  if (plan.status === "paused" || plan.status === "failed") {
    const recovery = planRecoveryOf(plan);
    if (recovery) lines.push(`  next: ${recovery.actions.map((action) => planRecoveryCommandText(action, recovery.phaseId, recovery.retryNeedsConfirmation === true)).join(" | ")}`);
    else if (plan.pendingGate?.kind !== "legacy-ambiguous") lines.push("  next: /plan-execute resume");
    else lines.push("  next: /plan-execute resume <phaseId> | /plan-execute retry-phase <phaseId> | /plan-execute clear");
  }
  return lines.join("\n");
}

/** The goal-side twin of {@link formatPlanStatus} — same defect, same shape (`"Goal status."`). */
function formatGoalStatus(goal: Awaited<ReturnType<GoalStore["create"]>>): string {
  const lines = [`Goal ${goal.id} [${goal.status}] · iteration ${goal.iteration}/${goal.maxIterations} — ${truncateText(goal.objective, 80)}`];
  // 0(또는 없음) = 무제한 (2026-10-23) — 예산 줄을 빼면 무제한인지 모른다. 사용량은 그대로 센다.
  lines.push(goal.tokenBudget && goal.tokenBudget > 0 ? `  tokens: ${goal.tokensUsed ?? 0}/${goal.tokenBudget}` : `  tokens: ${goal.tokensUsed ?? 0} (unlimited)`);
  if (goal.pauseReason) lines.push(`  paused because: ${goal.pauseReason}`);
  /*
   * `/goal approve` · `/goal resume` 과 **같은 판정**(goalPauseReasonToGateKind → decideGateTransition)으로 받는 명령만 적는다
   * (2026-10-22 QA 후속, C-BUG-015). 예전 "resume (or approve when it waits on review)" 는 검토 대기 목표에서 resume 을 먼저 권했고,
   * 그 resume 은 "use /goal approve" 로 거절됐다.
   */
  if (goal.status === "paused") {
    if (goal.requireVerifierForComplete && !goal.verifierCommand?.trim()) {
      lines.push("  next: set goal.verifierCommand (or turn off goal.requireVerifierForComplete), then /goal resume");
    } else {
      const kind = goalPauseReasonToGateKind(goal.pauseReason, goal.pendingReviewApproval);
      const accepted = [
        ...(decideGateTransition(kind, "approve").action === "complete" ? ["/goal approve"] : []),
        ...(decideGateTransition(kind, "resume").action === "rerun" ? ["/goal resume"] : []),
      ];
      lines.push(`  next: ${accepted.length > 0 ? accepted.join(" | ") : "/goal clear"}`);
    }
  }
  return lines.join("\n");
}

function extensionHandler(name: string): SlashCommandHandler {
  return async (args, context) => {
    if (name === "mcp") return { kind: "text", text: JSON.stringify(new McpManager(context.settings).status(), null, 2) };
    if (name === "plugin") return pluginHandler(args, context);
    if (name === "brain") return brainHandler(args, context);
    if (name === "agents") return agentsHandler(args, context);
    return { kind: "text", text: `Extra tools registered through ToolRegistry. Web search enabled: ${context.settings.integrations.webSearch.enabled}.\n\n${optionalFeatureStatus(context.settings)}` };
  };
}

function uiHandler(args: string, context: SlashCommandContext): SlashCommandResult {
  const command = args.trim() || "status";
  if (command === "status") return { kind: "text", text: optionalUiFeatureStatusText(context.settings) };
  return { kind: "error", message: "Unknown UI command. Use /ui status." };
}

/**
 * `/telegram status` reports configuration; `/telegram test` proves the pipeline.
 *
 * `runTelegramTextMessage` — config check, chat-ID allowlist, profile
 * resolution, then the shared runtime — was finished code with no caller: the
 * only thing missing for a Telegram bot is the long-polling transport, and a
 * standing network daemon with token lifecycle is a product change, not a
 * wiring gap. `test` runs exactly the same path a real incoming message would,
 * minus the transport, so a user can verify token, allowlist and profile
 * without one (재감사 2026-08-08).
 *
 * The bridge builds its runtime with no permission prompter, which resolves to
 * `AutoPermissionPrompter(false)` — every permission request is denied. This
 * command therefore cannot approve anything the interactive session would ask
 * about, which is the correct posture for a path a remote sender drives.
 */
async function telegramHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [command = "status", ...rest] = trimmed.length > 0 ? trimmed.split(/\s+/) : [];
  if (command === "status") return { kind: "text", text: telegramStatusText(await telegramStatus(context.settings, context.secrets)) };
  if (command === "test") {
    const chatId = rest[0];
    const text = rest.slice(1).join(" ").trim();
    if (!chatId || !text) return { kind: "error", message: "Usage: /telegram test <chatId> <message>" };
    if (!context.secrets) return { kind: "error", message: "Telegram test needs a secret store; none is available in this host." };
    const result = await runTelegramTextMessage({
      settings: context.settings,
      secrets: context.secrets,
      workspaceRoot: context.session.workspaceRoot,
      chatId,
      text,
      sessionPath: context.settings.sessions.path,
      // 호스트가 아는 워커 진입점 — 이 경로의 위임 도구가 진입점을 찾게 (rv20-5).
      cliPath: context.cliPath,
    });
    // `status` text is the same redacted line `/telegram status` prints — it
    // never contains the token.
    const lines = [
      `telegram test: ${result.state}`,
      telegramStatusText(result.status),
      result.message,
    ];
    if (result.text) lines.push("", "--- reply ---", result.text);
    if (result.stopReason) lines.push(`stopReason: ${result.stopReason}`);
    return { kind: "text", text: lines.join("\n") };
  }
  return { kind: "error", message: "Unknown Telegram command. Use /telegram status or /telegram test <chatId> <message>." };
}

function otelHandler(args: string, context: SlashCommandContext): SlashCommandResult {
  const command = args.trim() || "status";
  if (command === "status") return { kind: "text", text: otelStatusText(otelStatus(context.settings)) };
  return { kind: "error", message: "Unknown OpenTelemetry command. Use /otel status." };
}

async function oauthHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const command = args.trim() || "status";
  if (command === "status") return { kind: "text", text: oauthStatusText(await oauthStatus(context.settings, context.secrets)) };
  return { kind: "error", message: "Unknown OAuth command. Use /oauth status." };
}

async function pluginHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [command = "status", ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
  if (["inspect", "install", "enable", "disable", "rollback", "remove", "profiles"].includes(command)) {
    return addonsCommand(trimmed, {
      settings: context.settings,
      workspaceRoot: context.session.workspaceRoot,
      korean: slashDisplayKorean(context),
      builtinNames: [],
    });
  }
  if (!context.settings.integrations.plugins.enabled) {
    return { kind: "text", text: "Plugin system enabled: false." };
  }
  const result = await new PluginLoader().load(context.settings.integrations.plugins.paths);
  if (command === "status") {
    const skillDirs = result.loaded.reduce((sum, p) => sum + (p.skillPaths?.length ?? 0), 0);
    const cmdDirs = result.loaded.reduce((sum, p) => sum + (p.commandPaths?.length ?? 0), 0);
    const mcpFiles = result.loaded.reduce((sum, p) => sum + (p.mcpConfigPaths?.length ?? 0), 0);
    return {
      kind: "text",
      text: `Plugin system enabled: true.\nPaths: ${context.settings.integrations.plugins.paths.length}\nLoaded: ${result.loaded.length} (skills dirs: ${skillDirs}, commands dirs: ${cmdDirs}, mcp configs: ${mcpFiles})\nDiagnostics: ${result.diagnostics.length}`,
    };
  }
  if (command === "list" || command === "reload") {
    const plugins = result.loaded.map((plugin) => {
      const kind = plugin.instructionAddon ? ` [${plugin.instructionAddon}]` : "";
      const extras: string[] = [];
      if (plugin.skillPaths?.length) extras.push(`skills:${plugin.skillPaths.length}`);
      if (plugin.commandPaths?.length) extras.push(`commands:${plugin.commandPaths.length}`);
      if (plugin.agentPaths?.length) extras.push(`agents:${plugin.agentPaths.length}`);
      if (plugin.mcpConfigPaths?.length) extras.push(`mcp:${plugin.mcpConfigPaths.length}`);
      if (plugin.marketplacePlugins?.length) extras.push(`catalog:${plugin.marketplacePlugins.length}`);
      const suffix = extras.length ? ` (${extras.join(", ")})` : "";
      return `${plugin.id}@${plugin.version}: ${plugin.name}${kind}${suffix}`;
    }).join("\n") || "No plugins loaded.";
    const diagnostics = result.diagnostics.length ? `\nDiagnostics:\n${result.diagnostics.join("\n")}` : "";
    return { kind: "text", text: `${plugins}${diagnostics}` };
  }
  void rest;
  return {
    kind: "error",
    message: "Unknown plugin command. Use /plugin status | list | reload | inspect <path> | install <path> | enable <id> | disable <id> | remove <id>.",
  };
}

async function agentsHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [command = "status", ...rest] = args.trim().split(/\s+/).filter(Boolean);
  // Ponytail G-06: `start`·`start-all` 의 작업자(코딩 런)에게는 세션의 `/ponytail` override 를 반영한 설정을 넘긴다 — 기본 경로
  // (`createRuntimeEnvironment` → `subagentPacingEnv` 의 `CONNECT_CODE_PONYTAIL_PARENT_MODE`)와 같은 규칙. 예전에는 `context.settings` 를
  // 그대로 넘겨 세션에서 끈(또는 켠) 모드가 작업자에게 닿지 않았다.
  const workerSettings = withSessionPonytail(context.settings, context.session);
  const store = new ParallelAgentTaskStore(workspaceStatePaths(context.session.workspaceRoot).agents);
  // These subcommands persist task state, spawn worker processes, or recursively delete worktrees —
  // all mutations that bypass ToolExecutor's permission policy. Refuse them in readOnly mode.
  const mutatingCommands = new Set(["add", "cancel", "start", "start-all", "cleanup"]);
  if (mutatingCommands.has(command) && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: `Refused in readOnly mode: /agents ${command} modifies state (tasks, worker processes, or worktrees). Switch to workspaceWrite to proceed.` };
  }
  if (command === "status") {
    const tasks = await store.list();
    return { kind: "text", text: tasks.map((task) => `${task.id}: ${task.status} ${task.title} [${task.writeScope.join(",")}] ${task.worktreePath}`).join("\n") || "No parallel agents." };
  }
  if (command === "add") {
    const title = rest[0] ?? "Parallel task";
    const scopes = (rest[1] ?? "").split(",").map((item) => item.trim()).filter(Boolean);
    if (scopes.length === 0) return { kind: "error", message: "Usage: /agents add <title> <scope1,scope2>" };
    // M-10: append a random suffix so same/symbol-different/non-ASCII titles do not collapse to the
    // same branch/worktree (which would let agents share or wipe each other's worktree on retry).
    const slug = `${title.replace(/[^a-z0-9_-]/gi, "-") || "task"}-${Math.random().toString(36).slice(2, 8)}`;
    const task = await store.add({
      title,
      objective: rest.slice(2).join(" ") || title,
      worktreePath: path.join(workspaceStatePaths(context.session.workspaceRoot).worktrees, slug),
      branchName: `connect-agent/${slug}`,
      writeScope: scopes,
      parentSessionId: context.session.id,
    });
    return { kind: "text", text: `Agent task added: ${task.id}` };
  }
  if (command === "cancel") {
    const task = await store.cancel(rest[0] ?? "");
    return task ? { kind: "text", text: `Agent task cancelled: ${task.id}` } : { kind: "error", message: "Agent task not found." };
  }
  if (command === "start-all") {
    // Drive every pending task through SubagentRunner.runMany so they run concurrently and
    // share a single MergeCoordinator pass at the end. Cancelled/failed/completed tasks are
    // skipped so re-invocation is idempotent.
    const ids = rest.length > 0 ? new Set(rest) : undefined;
    const tasks = (await store.list()).filter((task) =>
      task.status === "pending" && (!ids || ids.has(task.id))
    );
    if (tasks.length === 0) {
      return { kind: "text", text: ids ? "No matching pending agent tasks." : "No pending agent tasks." };
    }
    const allowNonGit = context.settings.parallelAgents.allowNonGit;
    const lifecycle = context.secrets
      ? cliWorkerLifecycle(context.session.workspaceRoot, workerSettings, { secrets: context.secrets, cliPath: context.cliPath, allowNonGit })
      : worktreeBackedLifecycle(context.session.workspaceRoot, undefined, { allowNonGit });
    const runner = new SubagentRunner({ lifecycle });
    try {
      const { results, merge } = await runner.runMany(tasks, context.abortSignal);
      for (const result of results) {
        await store.update(result.task.id, { status: result.task.status, worktreePath: result.task.worktreePath }).catch(() => undefined);
      }
      const lines = results.map((result) => `${result.task.id}: ${result.task.status}${result.error ? ` (${result.error})` : ""}`);
      const readyLine = merge.readyTaskIds.length > 0 ? `ready to merge: ${merge.readyTaskIds.join(", ")}` : "ready to merge: (none)";
      const conflictLines = merge.conflicts.map((c) => `  · ${c.leftTaskId} ↔ ${c.rightTaskId} on "${c.path}"`);
      const conflictBlock = conflictLines.length ? `conflicts:\n${conflictLines.join("\n")}` : "conflicts: (none)";
      return { kind: "text", text: [`Started ${tasks.length} agent task(s) in parallel:`, ...lines, "", readyLine, conflictBlock].join("\n") };
    } catch (error) {
      return { kind: "error", message: error instanceof Error ? error.message : String(error) };
    }
  }
  if (command === "start") {
    const id = rest[0] ?? "";
    const task = (await store.list()).find((item) => item.id === id);
    if (!task) return { kind: "error", message: "Agent task not found." };
    try {
      // Use cliWorkerLifecycle when secrets are available (full execution context);
      // fall back to worktreeBackedLifecycle (worktree staging only) for dry-run.
      // Pass secrets so API keys are forwarded to the sub-process env, and use the
      // parent's permission mode rather than escalating to dangerFullAccess.
      const allowNonGit = context.settings.parallelAgents.allowNonGit;
      const lifecycle = context.secrets
        ? cliWorkerLifecycle(context.session.workspaceRoot, workerSettings, { secrets: context.secrets, cliPath: context.cliPath, allowNonGit })
        : worktreeBackedLifecycle(context.session.workspaceRoot, undefined, { allowNonGit });
      const runner = new SubagentRunner({ lifecycle });
      const outcome = await runner.run(task);
      await store.update(task.id, { status: outcome.task.status, worktreePath: outcome.task.worktreePath });
      if (outcome.task.status === "failed") return { kind: "error", message: outcome.error ?? "Agent task failed." };
      const label = outcome.task.status === "completed" ? "Agent completed" : "Agent worktree ready";
      // After completion, surface a merge plan so the user knows what's mergeable and what conflicts.
      let mergeNote = "";
      if (outcome.task.status === "completed") {
        const allTasks = await store.list();
        const plan = new MergeCoordinator().plan(allTasks);
        const readyOther = plan.readyTaskIds.filter((id) => id !== task.id);
        const lines: string[] = [];
        lines.push(`\n\nMerge plan (manual git merge required):`);
        lines.push(`- ready to merge: ${task.id}${readyOther.length ? `, ${readyOther.join(", ")}` : ""}`);
        if (plan.conflicts.length) {
          lines.push(`- conflicts:`);
          for (const c of plan.conflicts) lines.push(`  · ${c.leftTaskId} ↔ ${c.rightTaskId} on "${c.path}"`);
        }
        lines.push(`Suggested: git -C ${context.session.workspaceRoot} merge ${task.branchName}`);
        mergeNote = lines.join("\n");
      }
      const nonGitNote = allowNonGit ? `\n(non-git fallback may be in effect; verify before suggesting a git merge.)` : "";
      return { kind: "text", text: `${label}: ${task.id}\n${outcome.task.worktreePath}${mergeNote}${nonGitNote}` };
    } catch (error) {
      await store.update(task.id, { status: "failed" });
      return { kind: "error", message: error instanceof Error ? error.message : String(error) };
    }
  }
  if (command === "cleanup") {
    const id = rest[0] ?? "";
    const task = (await store.list()).find((item) => item.id === id);
    if (!task) return { kind: "error", message: "Agent task not found." };
    try {
      await new WorktreeManager(context.session.workspaceRoot, { allowNonGit: context.settings.parallelAgents.allowNonGit }).remove(task);
      await store.update(task.id, { status: "cancelled" });
      return { kind: "text", text: `Agent worktree removed: ${task.id}` };
    } catch (error) {
      return { kind: "error", message: error instanceof Error ? error.message : String(error) };
    }
  }
  // Plan 106 (R-6): the delegate_task agent catalog (Plan 41, AGENT_CATALOG) had no slash-command
  // surface at all — disabling one meant hand-editing connectCode.agents.catalog.disabledAgentIds.
  // "catalog" lists it; enable/disable toggle it for the CURRENT session only (mutates the live
  // settings object in place, exactly what a subsequent delegate_task call reads) since there is no
  // existing mechanism in this file for a slash command to durably rewrite VS Code/CLI settings —
  // the message says so explicitly rather than implying a permanent change.
  if (command === "catalog") {
    const catalog = new AgentCatalog();
    const lines = AGENT_CATALOG.map((agent) => {
      const disabled = catalog.isDisabled(agent.id, context.settings);
      return `- ${agent.id} [${agent.category}${agent.readonly ? "/readonly" : ""}${agent.delegatable ? "" : "/not-delegatable"}]${disabled ? " (disabled)" : ""} — ${agent.description}`;
    });
    return { kind: "text", text: `Delegate-task agent catalog (${AGENT_CATALOG.length}):\n${lines.join("\n")}` };
  }
  if (command === "enable" || command === "disable") {
    const id = rest[0] ?? "";
    const agent = AGENT_CATALOG.find((item) => item.id === id);
    if (!agent) return { kind: "error", message: `Unknown agent id "${id}". Use /agents catalog to list valid ids.` };
    const disabledIds = context.settings.agents.catalog.disabledAgentIds;
    if (command === "disable") {
      if (!disabledIds.includes(id)) disabledIds.push(id);
    } else {
      const index = disabledIds.indexOf(id);
      if (index >= 0) disabledIds.splice(index, 1);
    }
    return {
      kind: "text",
      text: `Agent "${id}" ${command}d for this session. This is session-only — it resets on restart; ` +
        `set connectCode.agents.catalog.disabledAgentIds permanently to make it durable.`,
    };
  }
  return { kind: "error", message: "Unknown agents command. Use /agents status, /agents add, /agents start, /agents start-all, /agents cleanup, /agents cancel, /agents catalog, /agents enable, or /agents disable." };
}

async function multiEditHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const [command = "status", ...rest] = args.trim().split(/\s+/).filter(Boolean);
  if (!context.settings.multiEdit.enabled && command !== "status") {
    return { kind: "error", message: "Multi-edit mode is disabled (multiEdit.enabled=false)." };
  }
  // M-09: these subcommands mutate the orchestration store, spawn workers, or change session state,
  // bypassing ToolExecutor's permission policy. Refuse them in readOnly mode (mirrors /agents, /undo).
  const mutatingMultiEdit = new Set(["start", "pause", "resume", "clear", "retry", "cancel"]);
  if (mutatingMultiEdit.has(command) && context.settings.permissions.defaultMode === "readOnly") {
    return { kind: "error", message: `Refused in readOnly mode: /multi-edit ${command} modifies orchestration state. Switch to workspaceWrite to proceed.` };
  }
  const store = context.multiEditStore ?? new MultiEditStore(workspaceStatePaths(context.session.workspaceRoot).multiEdit);
  let active = await store.active(context.session.id);
  // Plan 118 F-07: recovery commands can target a FAILED plan (store.active() excludes completed/failed).
  // Resolve one by an explicit trailing plan id or the session's currentMultiEditId so a failed
  // orchestration stays reachable for inspection/retry/resume/clear instead of being lost forever.
  if (!active && ["status", "tasks", "resume", "retry", "clear"].includes(command)) {
    const positionalId = command === "retry" ? undefined : rest[0]; // retry's positional arg is a taskId
    const targetId = positionalId ?? context.session.currentMultiEditId;
    if (targetId) {
      const byId = await store.getById(context.session.id, targetId);
      if (byId) active = byId;
    }
  }

  if (command === "status") {
    if (!active) return { kind: "text", text: `multi-edit: no active orchestration.\nenabled: ${context.settings.multiEdit.enabled}\nmaxAgents: ${context.settings.multiEdit.maxAgents}` };
    return {
      kind: "event",
      event: multiEditRuntimeEvent(active, active.status, multiEditStatusLine(active)),
    };
  }
  if (command === "tasks") {
    if (!active) return { kind: "text", text: "No active multi-edit orchestration." };
    const lines = active.tasks.map((t) => {
      const review = (t.reviewRounds ?? 0) > 0 ? ` reviews=${t.reviewRounds}/${t.maxReviewRounds ?? "?"}` : "";
      const report = t.lastReport ? ` report=${t.lastReport.status}` : "";
      const lastNote = t.reviewNotes && t.reviewNotes.length > 0 ? `\n    last review: ${t.reviewNotes[t.reviewNotes.length - 1].slice(0, 200)}` : "";
      return `${t.id}: [${t.status}] ${t.title} scope=${t.writeScope.join(",")}${review}${report}${lastNote}`;
    });
    return { kind: "text", text: lines.join("\n") || "No tasks." };
  }
  if (command === "graph") {
    if (!active) return { kind: "text", text: "No active multi-edit orchestration." };
    const idToTitle = new Map(active.tasks.map((t) => [t.id, t.title]));
    const lines = active.tasks.map((t) => {
      const deps = t.dependsOn.length > 0
        ? ` -> ${t.dependsOn.map((id) => idToTitle.get(id) ?? id).join(", ")}`
        : "";
      return `${t.title} [${t.status}]${deps}`;
    });
    return { kind: "text", text: lines.join("\n") || "No tasks." };
  }
  if (command === "mode") {
    const requested = normalizeOrchestrationMode(rest[0]);
    // Query form (no/unknown arg): report the effective mode without mutating state.
    if (!requested) {
      const current = active?.orchestrationMode ?? context.settings.multiEdit.orchestrationMode;
      return { kind: "text", text: `multi-edit orchestration mode: ${current} (focused=supervised).\nUsage: /multi-edit mode <focused|parallel>` };
    }
    if (context.settings.permissions.defaultMode === "readOnly") {
      return { kind: "error", message: "Refused in readOnly mode: /multi-edit mode persists orchestration state. Switch to workspaceWrite to proceed." };
    }
    if (active) {
      active.orchestrationMode = requested;
      active.events.push({ timestamp: new Date().toISOString(), message: `Orchestration mode set to ${requested} via /multi-edit mode.` });
      await store.save(active);
      return { kind: "event", event: multiEditRuntimeEvent(active, active.status, `Orchestration mode: ${requested}.`) };
    }
    // No active orchestration yet: persist the preference on a planning plan so the next launch
    // (natural-language multi_agent or /multi-edit start) reuses it. start reuses an empty plan.
    const plan = await store.create(context.session.id, "Multi-edit orchestration", context.settings.multiEdit.verifierCommand || undefined, requested);
    context.session.currentMultiEditId = plan.id;
    await context.sessions.save(context.session);
    return { kind: "event", event: multiEditRuntimeEvent(plan, plan.status, `Orchestration mode: ${requested}. Applies to the next orchestration.`) };
  }
  if (command === "pause") {
    if (!active) return { kind: "error", message: "No active multi-edit orchestration." };
    active.status = "paused";
    active.events.push({ timestamp: new Date().toISOString(), message: "Paused via /multi-edit pause." });
    await store.save(active);
    return { kind: "event", event: multiEditRuntimeEvent(active, "paused", "Multi-edit paused.") };
  }
  if (command === "resume") {
    if (!active) return { kind: "error", message: "No active multi-edit orchestration." };
    active.status = "running";
    active.events.push({ timestamp: new Date().toISOString(), message: "Resumed via /multi-edit resume." });
    await store.save(active);
    const statusText = buildMultiEditStatusPrompt(active);
    return {
      kind: "run",
      prompt: `Multi-edit orchestration is resuming.\n\n${statusText}\n\nContinue orchestrating: review the current task statuses and launch any launchable pending tasks using multi_agent or delegate_task. If all tasks are complete, generate the merge plan and run verification.`,
    };
  }
  if (command === "clear") {
    if (!active) return { kind: "text", text: "No active multi-edit orchestration to clear." };
    active.status = "completed";
    active.events.push({ timestamp: new Date().toISOString(), message: "Cleared via /multi-edit clear." });
    await store.save(active);
    context.session.currentMultiEditId = undefined;
    await context.sessions.save(context.session);
    return { kind: "text", text: "Multi-edit orchestration cleared." };
  }
  if (command === "start") {
    // A tasks-empty active plan is just a carrier for a `/multi-edit mode` preference — reuse it
    // (set its objective) rather than blocking. A plan that already has tasks is a real
    // orchestration and must be resumed/cleared first.
    if (active && active.tasks.length > 0) {
      return { kind: "error", message: `Active multi-edit orchestration already exists (${active.id}). Use /multi-edit resume or /multi-edit clear.` };
    }
    const objective = stripQuotes(rest.join(" ") || "Untitled multi-edit");
    let plan = active;
    if (plan) {
      plan.objective = objective;
      plan.verifierCommand = context.settings.multiEdit.verifierCommand || plan.verifierCommand;
      plan.events.push({ timestamp: new Date().toISOString(), message: "Objective set via /multi-edit start." });
      await store.save(plan);
    } else {
      plan = await store.create(context.session.id, objective, context.settings.multiEdit.verifierCommand || undefined, context.settings.multiEdit.orchestrationMode);
    }
    context.session.currentMultiEditId = plan.id;
    await context.sessions.save(context.session);
    // Plan 118 F-13: register an ultrawork WorkflowStore record linked to this multi-edit plan so
    // /workflow list|resume sees the orchestration (previously multi-edit/ultrawork used MultiEditStore
    // only, invisible to /workflow). Deduped by links.multiEditId so re-running start on the same plan
    // never duplicates the record. Covers /ultrawork, the ultrawork/ulw/uw keywords, and /multi-edit start.
    const uwStore = resolveWorkflowStore(context);
    const existingUw = (await uwStore.listBySession(context.session.id)).find((w) => w.kind === "ultrawork" && w.links?.multiEditId === plan.id);
    if (!existingUw) {
      const uwWf = await uwStore.create(context.session.id, "ultrawork", plan.objective, ["orchestrate"]);
      uwWf.links = { ...uwWf.links, multiEditId: plan.id };
      const orchStage = uwWf.stages.find((s) => s.name === "orchestrate");
      if (orchStage) orchStage.status = "running";
      await uwStore.save(uwWf);
    }
    context.emit?.(multiEditRuntimeEvent(plan, "planning", "Multi-edit plan created."));
    // Plan 107 (F-3): mark this plan's start turn for a no-op check — the host verifies after the
    // reinjected prompt's turn completes that at least one task was actually launched.
    plan.pendingStartCheck = true;
    await store.save(plan);
    return { kind: "run", prompt: buildMultiEditStartPrompt(plan, context.settings.multiEdit) };
  }
  if (command === "retry") {
    if (!active) return { kind: "error", message: "No active multi-edit orchestration." };
    const taskId = rest[0] ?? "";
    const task = active.tasks.find((t) => t.id === taskId);
    if (!task) return { kind: "error", message: `Task not found: ${taskId}` };
    if (task.status !== "failed") return { kind: "error", message: `Task ${taskId} is not failed (current: ${task.status}).` };
    task.status = "pending";
    task.consecutiveFailures = 0;
    if (active.status === "paused") active.status = "running";
    active.events.push({ timestamp: new Date().toISOString(), message: `Task ${taskId} reset to pending via retry.` });
    await store.save(active);
    context.emit?.(multiEditRuntimeEvent(active, active.status, `Task ${taskId} reset to pending.`));
    /*
     * 되돌린 다음 **구동을 일으킨다** — QA v56 후속.
     *
     * 여기까지는 task 를 `pending` 으로 되돌리고 `active.status` 를 `running` 으로 올린 뒤
     * 이벤트만 반환했다. 그런데 multi-edit 의 드라이버는 프로그램 루프가 아니라 **모델
     * 턴**이고, 그것을 다시 도는 유일한 방법은 `kind: "run"` 으로 프롬프트를 돌려주어
     * 호스트가 런타임에 재주입하게 하는 것이다(`CliHarness.ts` 의
     * `if (slash.kind === "run") next = …`, `SidebarChatProvider.ts` 의 같은 분기).
     *
     * 그래서 레코드에는 진행 중이라고 적히는데 되돌린 task 를 집어 갈 턴이 없었다 —
     * `/plan-execute retry-phase` 에서 고친 것과 정확히 같은 좀비다. 같은 핸들러의 다른
     * 출구(`start`·`resume`)는 이미 `kind: "run"` 이다.
     *
     * 이벤트는 버리지 않고 `context.emit` 으로 먼저 내보낸다. 반환값 하나만 쓰던 자리라
     * `kind` 를 바꾸면 카드 갱신이 조용히 사라진다.
     */
    const statusText = buildMultiEditStatusPrompt(active);
    return {
      kind: "run",
      prompt: `Multi-edit orchestration is retrying task ${taskId}, which is now pending again.\n\n${statusText}\n\nContinue orchestrating: review the current task statuses and launch any launchable pending tasks using multi_agent or delegate_task. If all tasks are complete, generate the merge plan and run verification.`,
    };
  }
  if (command === "cancel") {
    if (!active) return { kind: "error", message: "No active multi-edit orchestration." };
    const taskId = rest[0] ?? "";
    const task = active.tasks.find((t) => t.id === taskId);
    if (!task) return { kind: "error", message: `Task not found: ${taskId}` };
    task.status = "cancelled";
    active.events.push({ timestamp: new Date().toISOString(), message: `Task ${taskId} cancelled.` });
    const allTerminal = active.tasks.every((t) => t.status === "completed" || t.status === "cancelled" || t.status === "failed");
    if (allTerminal && active.status === "running") {
      active.status = "paused";
      active.events.push({ timestamp: new Date().toISOString(), message: "All tasks terminal; orchestration paused." });
    }
    await store.save(active);
    return { kind: "event", event: multiEditRuntimeEvent(active, active.status, `Task ${taskId} cancelled.`) };
  }
  return { kind: "error", message: "Unknown multi-edit command. Use /multi-edit status, tasks, graph, mode <focused|parallel>, pause, resume, clear, start, retry <taskId>, or cancel <taskId>." };
}

/**
 * `/multi-edit status` 의 한 줄 (4차 QA N6). 종전 문구는 "Multi-edit status." 뿐이라 `[multi-edit] paused: Multi-edit status.` 처럼 상태 이름 말고는 알려 주는 것이 없었다.
 * 상태는 이벤트의 `status` 가 앞에 붙으므로 여기서는 목표와 작업 수 · 상태별 개수를 말한다.
 */
function multiEditStatusLine(plan: { objective: string; tasks: Array<{ status: string }> }): string {
  const objective = plan.objective.length > 80 ? `${plan.objective.slice(0, 77)}...` : plan.objective;
  if (plan.tasks.length === 0) return `"${objective}" — no tasks yet.`;
  const counts = new Map<string, number>();
  for (const task of plan.tasks) counts.set(task.status, (counts.get(task.status) ?? 0) + 1);
  return `"${objective}" — ${plan.tasks.length} task(s): ${[...counts].map(([status, count]) => `${count} ${status}`).join(", ")}.`;
}

function multiEditRuntimeEvent(plan: { id: string; status: string; objective: string; tasks: Array<{ id: string; title: string; agentId?: string; category: string; writeScope: string[]; status: string }> }, status: string, message: string): RuntimeEvent {
  return {
    type: "multi-edit",
    timestamp: new Date().toISOString(),
    runId: `medit-${plan.id}`,
    multiEditId: plan.id,
    status,
    objective: plan.objective,
    tasks: plan.tasks.map((t) => ({ id: t.id, title: t.title, agentId: t.agentId, category: t.category, writeScope: t.writeScope, status: t.status })),
    message,
  };
}

/**
 * Plan 107 (F-3): called by the host after a normal turn completes. If the just-finished turn was a
 * multi-edit start turn (`pendingStartCheck`) and it launched zero tasks — narration instead of a real
 * multi_agent/delegate_task call — this either returns an escalated forced-tool retry prompt (first
 * miss) or marks the plan failed (second miss), mirroring PlanOrchestrator's no-tool retry. Scoped to
 * the plan that actually set the flag, so a `/multi-edit mode` preference-carrier plan (0 tasks by
 * design, flag never set) and unrelated later turns are never affected.
 */
export async function checkMultiEditStartNoOp(store: MultiEditStore, sessionId: string, settings: ConnectSettings["multiEdit"]): Promise<string | undefined> {
  const plan = (await store.list()).find((p) => p.sessionId === sessionId && p.pendingStartCheck);
  if (!plan) return undefined;
  plan.pendingStartCheck = false;
  if (plan.tasks.length > 0) {
    await store.save(plan);
    return undefined;
  }
  if (!plan.noOpRetryUsed) {
    plan.noOpRetryUsed = true;
    plan.pendingStartCheck = true;
    plan.events.push({ timestamp: new Date().toISOString(), message: "Start turn launched no tasks — retrying once with a forced tool call." });
    await store.save(plan);
    return buildMultiEditNoOpRetryPrompt(plan, settings);
  }
  plan.status = "failed";
  plan.events.push({ timestamp: new Date().toISOString(), message: "Multi-edit start failed: no task was launched after a forced-tool retry (narration-only)." });
  await store.save(plan);
  return undefined;
}

/**
 * Plan 153 §4-C: roll one goal iteration back through the machinery `/undo` already uses.
 *
 * No new restore path is written here on purpose. `/undo` has the conflict detection (refusing to
 * overwrite files the USER edited after the run), the dry-run inspection and the checkpoint history;
 * duplicating any of that for the goal loop would mean a second restorer that has to be kept correct
 * in parallel — the shape this repo keeps having to undo.
 *
 * `force` stays FALSE. A discarded iteration is the machine's judgement, and it must not be a reason
 * to overwrite something the user changed by hand. When conflicts block the restore, the caller
 * records that the rollback did not happen instead of forcing it.
 */
function goalIterationReverter(context: SlashCommandContext, onKept?: (notice: string) => void): IterationReverter | undefined {
  if (!context.settings.undo.enabled) return undefined;
  return {
    async revertIteration(sessionId: string) {
      const korean = resolveLanguageSetting(context.settings.language, Intl.DateTimeFormat().resolvedOptions().locale) === "ko";
      /*
       * 호스트의 추적기가 돌고 있으면 이 목표 실행 전체가 아직 열린 체크포인트 하나다(`/goal` 이 끝나야 commit 된다) — 회차 하나를 되돌릴 기록이 없다.
       * 그런데 아래 `planRestore` 는 커밋된 것 중 가장 최근을 고르므로 **앞선 다른 실행** 을 되돌린다. 실측: 앞 실행이 만든 파일이 지워지고 "Rolled back: 1 deleted" 라 적혔으며, 이 회차의 파일은 남았다
       * (묶음 F 결정 2 를 재다 찾음, 2026-11-06). 되돌리지 않고 알린다. 목표가 끝나면 `/undo` 가 실행 전체를 되돌린다.
       */
      if (context.mutationTracker) {
        onKept?.(korean
          ? "이 회차는 되돌리지 않았습니다: 목표 실행 전체가 체크포인트 하나로 기록되어 한 회차만 되돌릴 수 없습니다. 목표가 끝난 뒤 /undo 로 확인하고 되돌릴 수 있습니다."
          : "This iteration was not rolled back: the whole goal run is recorded as one checkpoint, so one iteration cannot be undone alone. Review and undo with /undo after the goal ends.");
        return { reverted: false, detail: "the goal run is recorded as one checkpoint until it ends, so one iteration cannot be undone alone; review and undo with /undo after the goal ends" };
      }
      const manager = resolveUndoManager(context);
      const plan = await manager.planRestore("undo", undefined, sessionId);
      if (!plan) return { reverted: false, detail: "no undo checkpoint for this session" };
      if (!plan.restorable) {
        // 충돌이 없으면 막은 것은 담지 못한 파일이다 — 빈 "user edits in" 을 쓰지 않는다 (2026-10-22 QA 후속, C-BUG-002).
        return {
          reverted: false,
          detail: plan.conflicts.length > 0
            ? `blocked by user edits in ${plan.conflicts.join(", ")}`
            : `blocked: not restorable (${plan.uncaptured.join(", ")})`,
        };
      }
      /*
       * 셸이 바꾼 파일은 사람에게 묻고서만 되돌린다 — `/undo` 는 카드로 묻는데 회차 되돌리기만 묻지 않고 복원하면, 셸 실행 중 사용자가 저장한 내용을 잃는다 (묶음 D 재검토 M-3, 2026-11-06 사용자 결정 2).
       * 무인 루프에서 카드를 기다리지 않는다. 아무것도 바꾸지 않고 체크포인트를 남기며, 목표는 이 회차 위에서 이어 간다(`keptScore` 는 그대로라 다음 회차가 그 점수를 넘어야 남는다).
       */
      const shellFiles = shellRecordedRestores(plan);
      if (shellFiles.length > 0) {
        const names = formatShellRecordedNames(shellFiles);
        onKept?.(korean
          ? `이 회차는 되돌리지 않았습니다: 셸 명령이 바꾼 파일이 있습니다(${names}). /undo 로 확인한 뒤 되돌릴 수 있습니다.`
          : `This iteration was not rolled back: shell commands changed files in it (${names}). Review them and undo with /undo.`);
        return { reverted: false, detail: `shell commands changed ${shellFiles.length} file(s) that may include your own edits (${names}); review them and undo with /undo` };
      }
      const result = await manager.applyRestore(plan, context.session, false);
      return result.status === "completed"
        ? { reverted: true, detail: `${result.filesRestored} restored, ${result.filesDeleted} deleted` }
        : { reverted: false, detail: `${result.status}: ${result.message}` };
    },
  };
}

function resolveUndoManager(context: SlashCommandContext): RunUndoManager {
  if (context.undoManager) return context.undoManager;
  const store = context.undoStore ?? new RunUndoStore(workspaceStatePaths(context.session.workspaceRoot).undo);
  return new RunUndoManager(context.session.workspaceRoot, store, context.settings.undo);
}

async function undoHandler(args: string, context: SlashCommandContext, invokedAs?: string): Promise<SlashCommandResult> {
  /*
   * 이름이 "history" 인 명령은 보기만 한다 (2026-10-22 QA 후속, C-BUG-007). 종전에는 `/undo` 의 별칭이라 실제 되돌리기를 실행했다 —
   * 이력을 보려던 사람의 파일과 대화가 되돌아갔다. Plan/49 §Alias 가 정한 뜻(`/undo-history -> /undo list`)으로 보낸다. 인자는 받지 않는다.
   */
  if (invokedAs === "undo-history") return runUndoRedo("undo", "list", context);
  return runUndoRedo("undo", args, context);
}

async function redoHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  return runUndoRedo("redo", args, context);
}

/**
 * 지금 계획을 그대로 적용하면 안 되는 이유. 없으면 undefined. 승인을 기다리는 동안 파일이 바뀔 수 있어 새로 세운 계획에도 다시 돈다 (독립 검토 B LOW-4).
 */
function restoreRefusal(action: "undo" | "redo", plan: RestorePlan, force: boolean, skipUnverified: boolean): SlashCommandResult | undefined {
  /*
   * 충돌만 막는다 (2026-10-22 QA 후속, C-BUG-002). 종전에는 `restorable` 이 거짓이면 — 담지 못한 파일(상한 초과 · 이진) 하나만으로도 —
   * "blocked by conflicts:" 를 냈고 그 아래 목록은 비어 있었다(충돌이 아니었으니까). `--force` 로도 풀리지 않았다. 이제 담지 못한
   * 파일은 부분 복원이 이름과 이유로 건너뛰고(`applyRestore` 의 `partial`), 여기서는 실행 뒤에 바뀐 파일(충돌)만 묻는다 — 문서대로
   * `--force` 는 그것만 덮는다.
   */
  const unrestorable = plan.files.filter((f) => f.reason !== undefined).map((f) => `- ${f.path}: ${f.reason}`);
  if (plan.conflicts.length > 0 && !force) {
    return {
      kind: "error",
      message: `${action} blocked by conflicts (changed after the AI run):\n${plan.conflicts.map((p) => `- ${p}`).join("\n")}`
        + (unrestorable.length > 0 ? `\n\nAlso not ${action === "undo" ? "restorable" : "reappliable"} without --force or at all:\n${unrestorable.join("\n")}` : "")
        + `\n\nRun /${action} dry-run to inspect, or /${action} --force to overwrite current changes.${undoForceConflictNote()}`,
    };
  }
  /*
   * 확인할 수 없는 파일이 있으면 먼저 묻는다 — 부분 복원부터 하지 않는다 (출시 판정 리뷰 review20-final 1).
   *
   * "실행 뒤에 바뀌지 않았다" 를 증명할 수 없는 파일(중단된 실행이 쓰던 도중의 파일 · 후 상태를 담지 못한 파일)은 `--force` 일 때만 덮는다.
   * 종전에는 기본 `/undo` 가 그 파일을 건너뛰고 나머지를 되돌린 뒤 체크포인트를 `undone` 으로 바꿨다 — 그러면 안내한 `/undo <id> --force`
   * 는 "No undoable checkpoint found" 였고 `/redo` 는 충돌로 막혀, 원본 블롭이 있는데도 반쯤 쓰인 파일을 되살릴 길이 없었다. 이제 아무것도
   * 바꾸기 전에 둘 중 하나를 고르게 하고, 두 명령 모두 지금 그대로 실행된다. 담지 못한 파일(내용 자체가 없음)은 고를 것이 없어 종전처럼
   * 이름 · 이유와 함께 건너뛴다. 데스크톱 결과 카드(`restoreRun`)는 `--force` 가 없어 엔진의 부분 복원(확인할 수 없는 파일은 건너뜀)을 그대로 쓴다.
   */
  const unverifiable = plan.files.filter((f) => f.unverifiable === true);
  if (unverifiable.length > 0 && !force && !skipUnverified) {
    const target = action === "undo" ? "the saved originals" : "the saved run results";
    return {
      kind: "error",
      message: `${action === "undo" ? "Undo" : "Redo"} needs your decision — nothing was changed.`
        + ` These file(s) cannot be verified as unchanged since the run, so ${action === "undo" ? "restoring" : "reapplying"} them would overwrite whatever is there now:\n`
        + unverifiable.map((f) => `- ${f.path}: ${f.reason ?? "cannot verify it is unchanged"}`).join("\n")
        + `\n\nChoose one:\n- /${action} ${plan.checkpoint.id} --force — overwrite them with ${target} (the other files are ${action === "undo" ? "restored" : "reapplied"} too)`
        + `\n- /${action} ${plan.checkpoint.id} --skip-unverified — ${action === "undo" ? "restore" : "reapply"} the other files and leave these as they are`
        + ` (afterwards this checkpoint is marked ${action === "undo" ? "undone" : "redone"}, so these files cannot be ${action === "undo" ? "restored" : "reapplied"} from it later)`,
    };
  }
  return undefined;
}

/** 승인 왕복의 상한. 카드를 누르는 사이에 파일이 계속 바뀌면 끝없이 묻지 않고 멈춘다. */
const MAX_RESTORE_APPROVAL_ROUNDS = 3;
const SHELL_NAMES_SHOWN = 20;
const SHELL_NAME_MAX_LENGTH = 120;
const SHELL_NAMES_MAX_TOTAL = 800;

/** 셸 명령 중에 바뀌어 스캔으로 기록된 파일 가운데 이번 되돌리기가 실제로 쓰거나 지울 것. 이미 목표와 같은 파일은 빠진다. */
function shellRecordedRestores(plan: RestorePlan): Array<{ path: string; op: string }> {
  const shell = new Set(plan.checkpoint.files.filter((entry) => entry.source === "bash-scan").map((entry) => entry.path));
  return plan.files.filter((file) => shell.has(file.path) && (file.op === "write" || file.op === "delete")).map((file) => ({ path: file.path, op: file.op }));
}

/** 카드 · 터미널 · 결과에 넣는 이름 목록. 스캔은 수천 개를 담을 수 있으니 개수와 길이를 묶는다 — 넘치면 나머지 개수를 말한다. */
function formatShellRecordedNames(files: ReadonlyArray<{ path: string; op: string }>): string {
  const shown: string[] = [];
  let length = 0;
  for (const file of files.slice(0, SHELL_NAMES_SHOWN)) {
    const name = file.path.length > SHELL_NAME_MAX_LENGTH ? `…${file.path.slice(-SHELL_NAME_MAX_LENGTH)}` : file.path;
    const label = file.op === "delete" ? `${name} (deleted)` : name;
    if (length + label.length > SHELL_NAMES_MAX_TOTAL && shown.length > 0) break;
    shown.push(label);
    length += label.length;
  }
  return shown.join(", ") + (files.length > shown.length ? `, … and ${files.length - shown.length} more` : "");
}

async function runUndoRedo(action: "undo" | "redo", args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  if (!context.settings.undo.enabled) return { kind: "error", message: "Undo/redo is disabled (undo.enabled=false)." };
  const manager = resolveUndoManager(context);
  const tokens = args.trim().split(/\s+/).filter(Boolean);
  const sub = (tokens[0] ?? "").toLowerCase();

  // Management subcommands (undo-only; redo only supports [id]/dry-run/--force).
  if (action === "undo" && (sub === "status" || sub === "list")) {
    const all = await manager.list();
    if (all.length === 0) return { kind: "text", text: "No undo checkpoints." };
    /*
     * 목록의 범위와 **복원의 범위가 달랐다** — QA v48 BUG-012.
     *
     * 여기는 `manager.list()` 를 그대로 냈고 복원은 `planRestore(…, context.session.id)` 로
     * 현재 대화만 본다. 그래서 실측에서 이런 화면이 나왔다: `/undo status` 가 체크포인트
     * 6개(그중 하나는 `1 file(s)`)를 보여 주는데, 바로 이어서 친 `/undo` 는 여섯 번 모두
     * **"No undoable checkpoint found."** 였다. 눈앞에 있는 것을 되돌릴 수 없다.
     *
     * 세션으로 좁히는 것 자체는 옳다 — `selectTarget` 머리말이 밝히듯, 다른 대화의 스냅숏을
     * 이 대화에 덮어쓰지 않으려는 것이다. 틀린 것은 **목록이 그 사실을 말하지 않은 것**이다.
     *
     * 그리고 되돌릴 방법이 아예 없는 것도 아니다: `checkpointId` 를 주면 `selectTarget` 은
     * 세션 필터를 건너뛴다. 능력은 있는데 안내가 없었을 뿐이라, 여기서 그 길을 알려 준다.
     */
    const here = context.session.id;
    const lines = all.map((c) => {
      // 끝나지 못한 실행은 그렇게 말한다 — 프로세스가 죽어 커밋되지 못했지만 원본은 기록돼 있어 되돌릴 수 있다 (2026-10-22 QA 후속, C-BUG-005).
      const status = c.status === "open" ? (isInterruptedCheckpoint(c) ? "interrupted — /undo <id> restores it" : "open — still running") : c.status;
      // 셸 명령 도중에 끝났다면 그 명령의 변경은 기록에 없다 — 그렇게 말한다 (독립 검토 review18-data 3).
      const shellNote = c.status === "open" && c.warnings.includes(SHELL_IN_FLIGHT_WARNING)
        ? "  (stopped during a shell command — its file changes are not tracked)"
        : "";
      const base = `${c.id}  [${status}]  ${c.files.length} file(s)  ${truncateText(c.prompt, 60)}${shellNote}`;
      return c.sessionId === here ? base : `${base}   ← 다른 대화`;
    });
    const mine = all.filter((c) => c.sessionId === here);
    if (mine.length === 0) {
      lines.push("");
      lines.push(
        `이 대화(${here})에서 만든 체크포인트가 없습니다. 위 항목은 같은 작업공간의 다른 대화 것이라`
        + " 그냥 /undo 로는 잡히지 않습니다 — 되돌리려면 id 를 직접 주세요: /undo <id>",
      );
    }
    return { kind: "text", text: lines.join("\n") };
  }
  if (action === "undo" && sub === "show") {
    const cp = tokens[1] ? await manager.show(tokens[1]) : (await manager.list())[0];
    if (!cp) return { kind: "error", message: "No matching checkpoint." };
    return { kind: "text", text: formatCheckpoint(cp) };
  }
  // H-02: restore (undo/redo apply) and `undo clear` mutate workspace files and the checkpoint
  // store, bypassing ToolExecutor's permission policy. Refuse them in readOnly mode. Read-only
  // subcommands (status/list/show/dry-run) above remain allowed.
  const readOnly = context.settings.permissions.defaultMode === "readOnly";
  if (action === "undo" && sub === "clear") {
    if (readOnly) return { kind: "error", message: "Refused in readOnly mode: /undo clear deletes the checkpoint store. Switch to workspaceWrite to proceed." };
    const removed = await manager.clear();
    return { kind: "text", text: `Cleared ${removed} undo checkpoint(s).` };
  }

  const dryRun = tokens.includes("dry-run");
  const force = tokens.includes("--force") || tokens.includes("force");
  // A restore (non-dry-run) writes/deletes workspace files and restores the session — block in readOnly.
  if (readOnly && !dryRun) {
    return { kind: "error", message: `Refused in readOnly mode: /${action} restores workspace files and session state. Use /${action} dry-run to inspect, or switch to workspaceWrite to apply.` };
  }
  const id = tokens.find((t) => !t.startsWith("-") && t !== "dry-run" && t !== "force");
  let plan = await manager.planRestore(action, id, context.session.id);
  if (!plan) {
    /*
     * 왜 못 찾았는지 말한다 — QA v48 BUG-012.
     *
     * "No undoable checkpoint found." 한 줄은 두 가지 아주 다른 상황에 똑같이 나왔다:
     * 정말 아무것도 없을 때와, **바로 앞 `/undo status` 가 보여 준 것들이 다른 대화의
     * 것일 때**다. 뒤쪽에서 사용자는 눈앞의 목록과 모순되는 문장을 읽는다.
     *
     * 저장소를 한 번 더 읽어 그 둘을 가른다. 실패해도 예전 문장으로 돌아갈 뿐이다 —
     * 안내를 만들려다 되돌리기 자체를 실패시키지 않는다.
     */
    const noun = action === "undo" ? "undoable" : "redoable";
    if (!id) {
      const others = await manager.list().catch(() => []);
      const elsewhere = others.filter((c) => c.sessionId !== context.session.id);
      if (elsewhere.length > 0) {
        return {
          kind: "error",
          message: `No ${noun} checkpoint in this chat. ${elsewhere.length} checkpoint(s) belong to other chats in this workspace —`
            + ` run /undo status to see them and pass the id to restore one: /${action} <id>`,
        };
      }
    }
    return { kind: "error", message: `No ${noun} checkpoint found.` };
  }

  if (dryRun) {
    return { kind: "text", text: formatRestorePlan(plan) };
  }
  /*
   * 셸 기록은 승인을 받고 되돌린다 (사용자 결정 2026-11-05, 독립 검토 B HIGH-2). 스캔은 셸 명령이 도는 동안의 차이를 전부 "실행이 바꿈" 으로 담고 후 상태를 기준으로 삼으므로, 그 사이 사용자가 저장한
   * 파일도 충돌 없이 지워지거나 덮인다 — 계획 실행처럼 수 분~수 시간 도는 실행에서 복구할 길이 없는 손실이다. 편집 도구 기록만 있으면 지금처럼 바로 되돌린다. 카드 경로는 `--force` 와 같다(BUG-004).
   * critical 이라 기억되지 않고, 묻지 못하는 곳(비 TTY · `--yes`)은 거부되어 `--force` 를 말한다. `--force` 는 그 자체가 이 파일들을 덮겠다는 명시다.
   *
   * 승인 뒤에는 계획을 다시 세운다 (독립 검토 B LOW-4). 카드는 최대 10분 열려 있어, 그 사이 바뀐 파일을 카드에 없던 채로 덮으면 안 된다. 늘었으면 적용하지 않고 다시 묻는다.
   */
  const skipUnverified = tokens.includes("--skip-unverified");
  const approvedOverwrites = new Set<string>();
  const approvedShell = new Set<string>();
  for (let round = 1; ; round += 1) {
    const refusal = restoreRefusal(action, plan, force, skipUnverified);
    if (refusal) return refusal;
    const asksForce = force && context.settings.undo.requireConfirmationForForce && context.prompter !== undefined;
    const overwrites = asksForce
      ? [...plan.conflicts, ...plan.files.filter((f) => f.unverifiable === true).map((f) => f.path)].filter((name) => !approvedOverwrites.has(name))
      : [];
    const shellFiles = action === "undo" && !force ? shellRecordedRestores(plan).filter((file) => !approvedShell.has(file.path)) : [];
    if (overwrites.length === 0 && shellFiles.length === 0) break;
    const retryForce = `/${action} ${plan.checkpoint.id} --force`;
    if (shellFiles.length > 0 && !context.prompter) {
      return { kind: "error", message: `${action === "undo" ? "Undo" : "Redo"} needs approval — nothing was changed. These file(s) were recorded while a shell command ran and may include your own edits: ${formatShellRecordedNames(shellFiles)}.\nTo restore them anyway: ${retryForce}` };
    }
    if (round > MAX_RESTORE_APPROVAL_ROUNDS) {
      return { kind: "error", message: `${action === "undo" ? "Undo" : "Redo"} stopped — files kept changing while waiting for approval, so nothing was changed. Run /${action} dry-run to inspect them.` };
    }
    const shellOnly = overwrites.length === 0;
    const reason = shellOnly
      ? `/${action} will restore ${shellFiles.length} file(s) recorded while a shell command ran (${shellFiles.filter((file) => file.op === "write").length} written, ${shellFiles.filter((file) => file.op === "delete").length} deleted; ${plan.files.filter((file) => file.op === "write" || file.op === "delete").length} file(s) in total with the editing tools' files). They may include your own edits from that time, which cannot be recovered afterwards: ${formatShellRecordedNames(shellFiles)}. /${action} dry-run lists them all.`
      : `/${action} --force will overwrite ${overwrites.length} file(s) changed (or unverifiable) since the AI run.`;
    const decision = { state: "ask" as const, critical: true, reason };
    const requestId = `${action}-${shellOnly ? "shell" : "force"}-${plan.checkpoint.id}${round > 1 ? `-${round}` : ""}`;
    const tool = shellOnly ? `/${action}` : `/${action} --force`;
    const runId = `undo-${plan.checkpoint.id}`;
    const input = shellOnly ? { checkpoint: plan.checkpoint.id, shellRecorded: shellFiles.length } : { checkpoint: plan.checkpoint.id, overwrites };
    /*
     * 도구 실행기처럼 요청을 알린다 (2026-11-04 QA BUG-004). 사이드바의 승인 카드는 이 이벤트로 그려진다 — 프롬프터만 부르면 대기 항목만 생기고 화면에는 아무것도 없어,
     * 카드 시간 상한(10분)까지 또는 Stop 까지 조용히 멈췄다. 되돌릴 수 없는 덮어쓰기라 `critical` 이다("항상 허용" 없음).
     */
    context.emit?.({ type: "permission-request", timestamp: new Date().toISOString(), runId, requestId, tool, reason: decision.reason, critical: true, input });
    const answer = await context.prompter!.requestPermission({ requestId, tool, input, decision });
    context.emit?.({ type: "permission-result", timestamp: new Date().toISOString(), runId, requestId, tool, approved: answer.approved, reason: answer.reason });
    if (!answer.approved) {
      return shellOnly
        ? { kind: "error", message: `/${action} was not approved, so nothing was changed: ${answer.reason}\nThese file(s) were recorded while a shell command ran and may include your own edits: ${formatShellRecordedNames(shellFiles)}.\nTo restore them without being asked (for example, with no terminal): ${retryForce}` }
        : { kind: "error", message: `/${action} --force was not approved: ${answer.reason}${undoForceNotApprovedHint(answer.reason)}` };
    }
    for (const name of overwrites) approvedOverwrites.add(name);
    for (const file of shellFiles) approvedShell.add(file.path);
    const fresh = await manager.planRestore(action, plan.checkpoint.id, context.session.id);
    if (!fresh) return { kind: "error", message: `${action === "undo" ? "Undo" : "Redo"} stopped — checkpoint ${plan.checkpoint.id} can no longer be ${action === "undo" ? "undone" : "reapplied"}, so nothing was changed.` };
    plan = fresh;
  }
  const forcedShellFiles = force ? shellRecordedRestores(plan) : [];
  const result = await manager.applyRestore(plan, context.session, force, { partial: true });
  if (result.status === "completed") await context.sessions.save(context.session);
  context.emit?.({
    type: "undo",
    timestamp: new Date().toISOString(),
    runId: `undo-${result.checkpointId}`,
    checkpointId: result.checkpointId,
    action,
    status: result.status,
    filesChanged: result.filesRestored + result.filesDeleted,
    conflicts: result.conflicts,
    message: result.message,
  });
  if (result.status === "blocked") {
    // 아무것도 바꾸지 않았다 — 무엇이 왜 막았는지(이름 · 이유)를 말한다 (C-BUG-002). 종전에는 이 경우에도 계획을 보고 "session restored: yes" 라 했다.
    return {
      kind: "error",
      message: `${action === "undo" ? "Undo" : "Redo"} blocked — nothing was changed.\n${result.message}`
        + (result.notRestored.length > 0 ? `\n${result.notRestored.map((item) => `- ${item.path}: ${item.reason}`).join("\n")}` : ""),
    };
  }
  // 지우거나 쓰지 못한 파일이 있다 — "완료" 라 하지 않는다. 체크포인트와 대화는 그대로라 같은 명령으로 다시 시도할 수 있다 (독립 검토 B LOW-5).
  if (result.status === "failed") return { kind: "error", message: result.message };
  const lines = [
    `${action === "undo" ? "Undo" : "Redo"} ${result.status}${result.notRestored.length > 0 ? ` — partially: ${result.notRestored.length} file(s) were not ${action === "undo" ? "restored" : "reapplied"}` : ""}.`,
    "",
    `- checkpoint: ${result.checkpointId}`,
    `- prompt: ${truncateText(plan.checkpoint.prompt, 80)}`,
    `- files restored: ${result.filesRestored}`,
    `- files deleted: ${result.filesDeleted}`,
    // 계획이 아니라 실제로 한 일이다 (C-BUG-002) — 끝나지 못한 실행은 대화를 되돌리지 않는다(C-BUG-005).
    `- session restored: ${result.sessionRestored ? "yes" : "no"}`,
  ];
  for (const item of result.notRestored) lines.push(`- not ${action === "undo" ? "restored" : "reapplied"}: ${item.path} — ${item.reason}`);
  // 대화와 파일이 어긋난 채 끝났다 — 한 줄로 말한다 (독립 검토 review18-data 9).
  if (result.notRestored.length > 0 && result.sessionRestored) {
    lines.push(action === "undo"
      ? "- warning: the conversation was rewound to before the run, but the files listed as not restored still have the run's changes."
      : "- warning: the conversation was restored to after the run, but the files listed as not reapplied were not changed.");
  }
  // 파일이 하나도 돌아가지 않았으면 무엇이 돌아갔는지 정확히 말한다 (2026-11-04 QA BUG-002). 이 수정 전의 계획 실행 체크포인트처럼 기록에 없는 변경이 디스크에 남아 있을 수 있다.
  if (plan.files.length === 0 && result.sessionRestored) {
    lines.push(action === "undo"
      ? "- note: no file changes were recorded for this run; only the conversation was rewound. If files did change (a tool outside this record or a run from an older version), use git to revert them."
      : "- note: no file changes were recorded for this run; only the conversation was restored.");
  }
  if (force && result.conflicts.length > 0) lines.push(`- overwritten conflicts: ${result.conflicts.join(", ")}`);
  // `--force` 는 묻지 않았으니 셸 기록으로 되돌린 파일의 이름을 결과에 남긴다 (독립 검토 B HIGH-2).
  if (action === "undo" && forcedShellFiles.length > 0) lines.push(`- restored from shell records (may have included your own edits): ${formatShellRecordedNames(forcedShellFiles)}`);
  for (const effect of plan.nonReversible) lines.push(`- non-reversible side effect: ${effect.kind} — ${effect.detail}`);
  for (const warning of plan.warnings) lines.push(`- warning: ${warning}`);
  return { kind: "text", text: lines.join("\n") };
}

function formatRestorePlan(plan: { action: string; checkpoint: { id: string; prompt: string }; files: Array<{ path: string; op: string; conflict: boolean; unverifiable?: true; reason?: string }>; conflicts: string[]; sessionWillRestore: boolean; warnings: string[]; nonReversible: Array<{ kind: string; detail: string }> }): string {
  const lines = [`Dry run for /${plan.action} (checkpoint ${plan.checkpoint.id}):`, `- prompt: ${truncateText(plan.checkpoint.prompt, 80)}`];
  const write = plan.files.filter((f) => f.op === "write" && f.unverifiable !== true).map((f) => f.path);
  const del = plan.files.filter((f) => f.op === "delete" && f.unverifiable !== true).map((f) => f.path);
  // 이유와 함께 (2026-10-22 QA 후속, C-BUG-002) — 담지 못한 파일은 건너뛰고, 검증할 수 없는 파일은 --force 일 때만 덮는다.
  const skip = plan.files.filter((f) => f.op === "skip-uncaptured").map((f) => `${f.path} — ${f.reason ?? "content was not captured"}`);
  const unverifiable = plan.files.filter((f) => f.unverifiable === true).map((f) => `${f.path} — ${f.reason ?? "cannot verify it is unchanged"}`);
  if (write.length) lines.push(`- will restore (${write.length}): ${write.join(", ")}`);
  if (del.length) lines.push(`- will delete (${del.length}): ${del.join(", ")}`);
  if (skip.length) lines.push(`- not restorable, will be skipped (${skip.length}): ${skip.join("; ")}`);
  if (unverifiable.length) lines.push(`- only with --force (${unverifiable.length}): ${unverifiable.join("; ")}`);
  lines.push(`- session restore: ${plan.sessionWillRestore ? "yes" : "no"}`);
  if (plan.conflicts.length) lines.push(`- conflicts (${plan.conflicts.length}): ${plan.conflicts.join(", ")}`);
  for (const effect of plan.nonReversible) lines.push(`- non-reversible: ${effect.kind} — ${effect.detail}`);
  for (const warning of plan.warnings) lines.push(`- warning: ${warning}`);
  return lines.join("\n");
}

function formatCheckpoint(cp: { id: string; status: string; prompt: string; createdAt: string; files: Array<{ path: string }>; warnings: string[]; nonReversibleEffects: Array<{ kind: string; detail: string }> }): string {
  const lines = [
    `checkpoint: ${cp.id}`,
    `status: ${cp.status}`,
    `created: ${cp.createdAt}`,
    `prompt: ${truncateText(cp.prompt, 120)}`,
    `files (${cp.files.length}):`,
    ...cp.files.map((f) => `  - ${f.path}`),
  ];
  for (const effect of cp.nonReversibleEffects) lines.push(`non-reversible: ${effect.kind} — ${effect.detail}`);
  for (const warning of cp.warnings) lines.push(`warning: ${warning}`);
  return lines.join("\n");
}

function truncateText(value: string, max: number): string {
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

async function brainHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const trimmed = args.trim();
  const [command, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
  const payload = rest.join(" ").trim();
  const brain = context.settings.secondBrain;
  const enabled = brain.enabled === true;
  if (command === "status") {
    const store = await buildBrainStore(brain, context);
    const concepts = enabled ? await store.list(10000, "concept").catch(() => []) : [];
    const entities = enabled ? await store.list(10000, "entity").catch(() => []) : [];
    const summaries = enabled ? await store.list(10000, "summary").catch(() => []) : [];
    const vectorCount = enabled ? await store.vectorCount().catch(() => 0) : 0;
    // W-3 (Plan 85), carried forward: surface the raw layer too — without this a stalled compile batch
    // (raw notes piling up, no concept notes coming out) looked identical to "capture itself is broken".
    const rawNotes = enabled ? await store.listRaw().catch(() => []) : [];
    const pendingRaw = rawNotes.filter((r) => !r.compiled).length;
    // Plan 110/111 (B-1/P0-4): surface WHY the last compile attempt did or didn't run, and how many
    // raw notes gave up after repeated failures — without this, "compile off", "no provider/secret",
    // "nothing pending", and "it actually ran" all looked identical to the user (pending count alone
    // does not distinguish them).
    const skippedRaw = rawNotes.filter((r) => r.compileSkipped).length;
    const retryingRaw = rawNotes.filter((r) => !r.compiled && r.compileAttempts > 0).length;
    const diagnostic = enabled ? await readCompileDiagnostic(brain).catch(() => undefined) : undefined;
    const emb = brain.embedding;
    return {
      kind: "text",
      text: [
        `Second Brain enabled: ${enabled}`,
        `Path: ${resolveBrainPath(brain)} (format: ${brain.format})`,
        `Retrieval mode: ${brain.retrieval.mode}`,
        `Capture answers (captureTaskData): ${brain.captureTaskData}`,
        `Context injection (contextInjectEnabled): ${brain.contextInjectEnabled}`,
        `Compile (compile.enabled): ${brain.compile?.enabled ?? true}`,
        `Embedding: ${emb?.enabled === false ? "disabled" : `${emb?.mode ?? "local"}${emb?.mode === "remote" ? ` (${emb?.model ?? "no model"})` : ` d${emb?.dim ?? 256}`}`}`,
        enabled ? `Concepts: ${concepts.length} | Entities: ${entities.length} | Summaries: ${summaries.length} | Vectors: ${vectorCount}` : "Enable with secondBrain.enabled=true (VSIX settings) or CONNECT_CODE_BRAIN_ENABLED=true (CLI).",
        enabled ? `Raw: ${rawNotes.length} (pending compile: ${pendingRaw}, retrying: ${retryingRaw}, gave up: ${skippedRaw})${pendingRaw > 0 ? " — run /brain compile to process now." : ""}` : "",
        enabled ? `Last compile attempt: ${diagnostic ? `${diagnostic.at} — ${diagnostic.outcome} (built ${diagnostic.built}, pending after ${diagnostic.pendingAfter}, skipped ${diagnostic.skipped})` : "none recorded yet"}` : "",
      ].filter(Boolean).join("\n"),
    };
  }
  if (!enabled) {
    return { kind: "error", message: "Second Brain is disabled. Set secondBrain.enabled=true (VSIX settings) or CONNECT_CODE_BRAIN_ENABLED=true (CLI) first." };
  }
  const store = await buildBrainStore(brain, context);
  if (command === "save" || command === "reinforce") {
    if (!payload) return { kind: "error", message: "Usage: /brain save <text>" };
    const note = await store.capture({ content: payload, source: "user", tags: ["manual"] });
    return { kind: "text", text: `Saved concept "${note.title}" (${note.id}).` };
  }
  if (command === "query") {
    if (!payload) return { kind: "error", message: "Usage: /brain query <question> — grounded search with citations." };
    const hits = await store.hybridSearch(payload, 5);
    if (hits.length === 0) return { kind: "text", text: `No vault notes matched "${payload}".` };
    return { kind: "text", text: hits.map((h) => `- [${h.note.title}](/${h.note.id}) (score ${h.score.toFixed(3)})\n  ${truncateText(h.snippet.replace(/\n/g, " "), 160)}`).join("\n") };
  }
  if (command === "search") {
    if (!payload) return { kind: "error", message: "Usage: /brain search <query> — lexical keyword search." };
    const hits = await store.search(payload, 5);
    if (hits.length === 0) return { kind: "text", text: `No vault notes matched "${payload}".` };
    return { kind: "text", text: hits.map((h) => `- [${h.note.title}](/${h.note.id}) (score ${h.score})\n  ${truncateText(h.snippet.replace(/\n/g, " "), 160)}`).join("\n") };
  }
  if (command === "vsearch") {
    if (!payload) return { kind: "error", message: "Usage: /brain vsearch <query> — semantic (vector) search." };
    const hits = await store.semanticSearch(payload, 5);
    if (hits.length === 0) return { kind: "text", text: `No semantically similar notes for "${payload}". If notes exist, run /brain reindex to build the vector index.` };
    return { kind: "text", text: hits.map((h) => `- [${h.note.title}](/${h.note.id}) (similarity ${h.score.toFixed(3)})\n  ${truncateText(h.snippet.replace(/\n/g, " "), 160)}`).join("\n") };
  }
  if (command === "reindex") {
    const count = await store.reindex();
    return { kind: "text", text: `Reindexed ${count} note(s) into the vector store (${brain.embedding?.mode ?? "local"} embeddings).` };
  }
  if (command === "compile" || command === "wikify") {
    const pending = await store.listPendingRaw();
    if (pending.length === 0) return { kind: "text", text: "No pending raw notes to compile." };
    const result = await new OpenKbCompiler(context.settings, context.secrets).compilePending();
    return {
      kind: "text",
      text: `Compiled ${result.built} raw note(s) into concept/entity pages; ${result.pending} still pending.${result.skipped > 0 ? ` ${result.skipped} gave up after repeated failures (marked compiled+skipped).` : ""}${result.contradictions > 0 ? ` ${result.contradictions} possible contradiction(s) logged in log.md.` : ""}`,
    };
  }
  if (command === "cleanup" || command === "prune") {
    const res = await store.cleanup();
    return { kind: "text", text: `Brain cleanup: removed ${res.removedNarration} internal-narration + ${res.removedDuplicates} duplicate note(s) (scanned ${res.scanned}).` };
  }
  if (command === "list") {
    const notes = await store.list(10);
    if (notes.length === 0) return { kind: "text", text: "No concepts yet. Notes are captured from final answers or saved with /brain save." };
    return { kind: "text", text: notes.map((n) => `- ${n.title} [${n.tags.join(", ") || "no tags"}] (${n.updatedAt.slice(0, 10)})`).join("\n") };
  }
  if (command === "entity") {
    if (!payload) return { kind: "error", message: "Usage: /brain entity <name>" };
    const entities = await store.list(10000, "entity");
    const entity = entities.find((e) => e.id === payload || e.title.toLowerCase() === payload.toLowerCase());
    if (!entity) return { kind: "text", text: `No entity found for "${payload}".` };
    return { kind: "text", text: `# ${entity.title}\n\n${entity.body}` };
  }
  if (command === "index") {
    const idx = await readFile(store.indexFile(), "utf8").catch(() => "");
    return { kind: "text", text: idx.trim() || "index.md is empty. Capture or compile notes first." };
  }
  if (command === "log") {
    const log = await readFile(store.logFile(), "utf8").catch(() => "");
    return { kind: "text", text: log.trim() || "log.md is empty." };
  }
  if (command === "validate") {
    const result = await store.validateConformance();
    const legacyNote = result.legacyV01 > 0 ? ` ${result.legacyV01} file(s) still use v0.1 fields (timestamp) — run /brain migrate to port them.` : "";
    if (result.ok) return { kind: "text", text: `OKF v${OKF_VERSION} conformant — ${result.scanned} file(s) scanned, no issues.${legacyNote}` };
    return {
      kind: "text",
      text: [
        `OKF conformance issues (${result.issues.length} of ${result.scanned} file(s)):`,
        ...result.issues.map((i) => `- ${path.relative(resolveBrainPath(brain), i.file)}: ${i.reason}`),
      ].join("\n"),
    };
  }
  if (command === "migrate") {
    const result = await store.migrateToOkfVault();
    const ported = await store.migrateToOkfV02();
    const lines = [
      result.migrated > 0 ? `Migrated ${result.migrated} legacy note(s) from notes/ into concepts/ (OKF frontmatter added).` : "",
      ported.migrated > 0 ? `Ported ${ported.migrated} note(s) to OKF v${OKF_VERSION} (timestamp → generated; bodies unchanged).` : "",
      ported.skipped > 0 ? `Skipped ${ported.skipped} file(s) without readable frontmatter (left untouched).` : "",
    ].filter(Boolean);
    return {
      kind: "text",
      text: lines.length > 0
        ? lines.join("\n")
        : `Nothing to migrate — no legacy notes/ directory, and every note is already on OKF v${OKF_VERSION}.`,
    };
  }
  if (command === "topology") {
    return { kind: "text", text: await store.topology() };
  }
  if (command === "graph") {
    const tokens = rest.map((t) => t.toLowerCase());
    const semantic = tokens.includes("semantic") || tokens.includes("+semantic");
    const format = tokens.find((t) => t === "mermaid" || t === "dot" || t === "text") ?? "text";
    const graph = await store.graphify({ semantic });
    if (graph.nodes.length === 0) return { kind: "text", text: "No vault notes to graph yet. Capture or /brain save notes first." };
    if (format === "mermaid") return { kind: "text", text: renderMermaid(graph) };
    if (format === "dot") return { kind: "text", text: renderDot(graph) };
    return { kind: "text", text: renderGraphSummary(graph) };
  }
  return {
    kind: "error",
    message: `Unknown /brain command "${command}". Available: status, save <text>, query <text>, search <text>, vsearch <text>, compile, validate, index, log, entity <name>, cleanup, reindex, list, topology, graph [mermaid|dot] [semantic], migrate.`,
  };
}

/**
 * Plan 70: purge duplicate / orchestration-internal-narration brain notes during /compact. Returns a
 * trailing summary string ("" when brain is off or nothing was removed) to append to the compact
 * message. Never throws — cleanup is an opportunistic side-effect of compaction.
 */
async function cleanupBrainOnCompact(context: SlashCommandContext): Promise<string> {
  const brain = context.settings.secondBrain;
  if (!brain.enabled) return "";
  try {
    const store = await buildBrainStore(brain, context);
    const res = await store.cleanup();
    if (res.removedNarration + res.removedDuplicates === 0) return "";
    return ` Brain cleanup: removed ${res.removedNarration} narration + ${res.removedDuplicates} duplicate note(s).`;
  } catch {
    return "";
  }
}

/**
 * Build an OkfVaultStore, resolving a remote embedder when secondBrain.embedding.mode="remote" and a
 * key is available. Otherwise the store falls back to the offline local embedder (default).
 */
async function buildBrainStore(brain: SlashCommandContext["settings"]["secondBrain"], context: SlashCommandContext): Promise<OkfVaultStore> {
  const emb = brain.embedding;
  if (emb?.mode === "remote" && emb.endpoint && emb.model) {
    const apiKey = emb.apiKeyRef && context.secrets ? await context.secrets.getApiKey(emb.apiKeyRef).catch(() => undefined) : undefined;
    return new OkfVaultStore(brain, createBrainEmbedder(emb, apiKey));
  }
  return new OkfVaultStore(brain);
}

async function doctorHandler(args: string, context: SlashCommandContext): Promise<SlashCommandResult> {
  const sub = args.trim().toLowerCase();
  if (sub === "omo-preview") {
    const detected = await detectOmoFiles(context.session.workspaceRoot);
    if (detected.length === 0) return { kind: "text", text: "Migration Preview: No OMO or Claude Code files detected." };
    const preview = buildMigrationPreview(detected, context.settings);
    const lines = [
      "Migration Preview (read-only):",
      ...preview.map((item) => {
        const rel = path.relative(context.session.workspaceRoot, item.file);
        return `  ${rel.padEnd(40)} → ${item.action.padEnd(12)} (${item.reason})`;
      }),
      "",
      context.settings.compatibility.claudeCompat.enabled
        ? "claude compat: enabled"
        : "To import: set connectCode.compatibility.claudeCompat.enabled = true in VS Code settings",
    ];
    return { kind: "text", text: lines.join("\n") };
  }
  return { kind: "text", text: await doctorText(context) };
}

async function doctorText(context: SlashCommandContext): Promise<string> {
  const grpc = grpcStatus(context.settings);
  const calendar = await calendarStatus(context.settings, context.secrets);
  const agentUniversity = agentUniversityConfigStatus(context.settings);
  const telegram = await telegramStatus(context.settings, context.secrets);
  const otel = otelStatus(context.settings);
  const oauth = await oauthStatus(context.settings, context.secrets);
  const dnsPinning = await safeFetchDnsPinningStatus();
  /*
   * 이 앱이 사용자 폴더에 남기는 것 (10회차 R10-4 후속, 2026-08-24).
   *
   * 두 줄 다 `CliHarness`의 doctor에만 있었고 그것이 결함이었다 — 이 함수는 자기 줄 목록을
   * 따로 갖고 있어 둘이 없었고, **데스크톱 앱과 VS Code 확장 사용자는 영영 못 봤다.**
   * `.gitignore`가 조용히 편집되고 `memory.md`가 생기는 것을 겪는 사람이 바로 그 둘이다 —
   * `node out/cli.js doctor`를 치는 사람이 아니라.
   */
  const footprint = await workspaceFootprintLines(context.session.workspaceRoot, context.settings);
  const detected = await detectOmoFiles(context.session.workspaceRoot);
  const omoLines: string[] = [];
  if (detected.length === 0) {
    omoLines.push("omo/claude-compat: no files detected");
  } else {
    for (const f of detected) {
      const rel = path.relative(context.session.workspaceRoot, f.path);
      const badge = f.unsafe ? "⚠" : f.importable ? "✓" : "○";
      const note = f.unsafe ? `unsafe: ${f.unsafe}` : f.importable ? `importable (compatibility.claudeCompat.enabled)${f.count !== undefined ? ` (${f.count} files)` : ""}` : `unsupported: ${f.unsupported}`;
      omoLines.push(`omo/claude-compat: ${badge} ${rel} — ${note}`);
    }
    omoLines.push("omo/claude-compat: use /doctor omo-preview for migration details");
  }
  const s = context.settings;
  return [
    /*
     * 헤드라인은 이 명령이 **실제로 본 것**만 말한다 (12회차 후속).
     *
     * 종전에는 `"doctor: ok"`가 조건 없는 문자열 리터럴이었다. 서버가 죽어 있어도, 모델
     * 이름이 틀려도, API 키가 없어도 "ok"였다 — provider 줄 자체가 이 목록에 없기 때문이다.
     * `doctor`라는 이름은 "무엇이 잘못됐는지 한 줄로"를 약속하는데, 그 한 줄이 언제나
     * 참이 아닌 안심을 주고 있었다.
     *
     * probe를 여기에 넣지 않는 이유: 이 함수가 지금 하는 일은 **전부 로컬**이다(비밀 저장소
     * 읽기, 모듈 로드, `git rev-parse`). 채팅 중에 치는 즉답 명령이고, provider probe는
     * `PROVIDER_PROBE_TIMEOUT_MS`(5초)를 쓴다 — 서버가 죽어 있을 때 정확히 5초를 기다리게
     * 되는데, 그때가 사용자가 답을 가장 급하게 원하는 순간이다.
     *
     * 그래서 지연 0으로 **정직해지는 쪽**을 골랐다: 무엇을 보지 않았는지 말하고, 살아 있는
     * 확인을 어디서 하는지 가리킨다. 실측 확인은 데스크톱의 진단 화면과 CLI `doctor`가 한다.
     */
    "doctor: config only - the provider was not contacted (CLI `doctor` or the desktop 진단 screen probes it)",
    `profiles: ${s.profiles.length}`,
    `activeProfileId: ${s.activeProfileId}`,
    `mcp: ${s.integrations.mcp.enabled ? "enabled" : "disabled"}`,
    `plugins: ${s.integrations.plugins.enabled ? "enabled" : "disabled"}`,
    `grpc: ${grpc.state} - ${grpc.message}`,
    `calendar: ${calendar.state} - ${calendar.message}`,
    `agentUniversity: ${agentUniversity.state} - ${agentUniversity.message}`,
    telegramStatusText(telegram),
    otelStatusText(otel),
    oauthStatusText(oauth),
    `smartRouter: ${s.smartRouter.enabled ? `enabled (${s.smartRouter.candidateProfileIds.length} candidates)` : "disabled"}`,
    ...optionalUiFeatureStatusText(s).split("\n"),
    `termux: ${s.optional.termux.enabled ? "enabled" : "disabled"}`,
    `firecrawl: ${s.optional.firecrawl.enabled ? (s.optional.firecrawl.apiKeyRef ? `enabled (api key ref: ${s.optional.firecrawl.apiKeyRef})` : "enabled (missing api key ref)") : "disabled"}`,
    // Plan 131 (CR-07): print the runtime immediately BEFORE the pinning state. In the extension host
    // this is the bundled Electron Node, which is what decides whether `import("undici")` resolves —
    // reading the two lines together is the whole measurement, so they must not drift apart.
    `runtime: ${safeFetchRuntimeDescriptor()}`,
    `safeFetch.dnsPinning: ${dnsPinning.state} - ${dnsPinning.message}`,
    ...footprint,
    ...omoLines,
  ].join("\n");
}

function stripQuotes(value: string): string {
  return value.replace(/^["']|["']$/g, "");
}

/**
 * Plan 153 §4-C: `goalIterationReverter` 를 시험이 부를 수 있게 내보낸다.
 *
 * 시험이 같은 것을 손으로 다시 조립하면 **제품이 아니라 그 사본**을 재게 된다 — 배선이
 * 끊겨도 초록으로 남는다. 이 기능에서 확인해야 하는 것이 정확히 "배선이 살아 있는가" 라서
 * 그 위험을 지고 갈 수 없다.
 */
export const goalIterationReverterForTest = goalIterationReverter;

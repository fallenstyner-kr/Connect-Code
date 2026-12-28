// Log contract: settings reads add no logs or persistence; existing operation contracts remain.
import * as path from "node:path";
import * as vscode from "vscode";
import { Settings } from "../config/Settings.js";
import { guardWorkspaceEscalation, type WorkspaceGuardOptions } from "../config/workspaceGuardedConfiguration.js";
import type { ApiKeyStore } from "../config/SecretStore.js";
import { activeProfile, type ConnectSettings } from "../config/schema.js";
import { buildSettingsBackup, collectSettingKeys, selectApplicableSettings } from "../config/SettingsPortability.js";
import { CONNECT_CODE_VERSION } from "../version.js";
import { MemoryRecorder, type MemoryRecord } from "../engine/memory/MemoryRecorder.js";
import { loadSkillsFromPaths } from "../skills/SkillLoader.js";
import type { PermissionPromptRequest, PermissionPrompter } from "../engine/permissions/PermissionPrompter.js";
import type { PermissionScope } from "../engine/permissions/PermissionPolicy.js";
import { TrustStore } from "../engine/permissions/TrustStore.js";
import { rehydrateBackgroundTasks } from "../engine/runtime/BackgroundWorker.js";
import type { ConversationRuntime } from "../engine/runtime/ConversationRuntime.js";
import { OpenKbCompiler } from "../engine/runtime/OpenKbCompiler.js";
import { NotificationStore } from "../engine/runtime/NotificationStore.js";
import { GoalStore } from "../engine/runtime/GoalStore.js";
import type { RuntimeContinuation, RuntimeEvent } from "../engine/runtime/MessageTypes.js";
import { PlanStore, findUndrivenRunningPlan } from "../engine/runtime/PlanStore.js";
import { MultiEditStore } from "../engine/runtime/MultiEditStore.js";
import { ParallelAgentTaskStore } from "../engine/runtime/ParallelAgentCoordinator.js";
import { prepareWorkspaceData, type Notice as WorkspaceDataNotice } from "../engine/runtime/WorkspaceDataMigration.js";
import { type WorkspaceStatePaths } from "../engine/runtime/WorkspaceDataPaths.js";
import { memoryLogFile, memoryLogPathWarning, takeMemoryLogPathWarning } from "../engine/runtime/MemoryLogPath.js";
import { RuntimeController, type RuntimeQueueEvent } from "../engine/runtime/RuntimeController.js";
import { isPromptClientId, promptClientIdsOf } from "../engine/runtime/PromptQueue.js";
import { acceptRuntimeContinuation, MAX_NO_PROGRESS_RECOVERIES, noProgressRecoveryHint } from "../engine/runtime/RuntimeContinuation.js";
import { drainQueuedPromptBatch } from "../engine/runtime/QueuedPromptContext.js";
import { FileSessionStore, normalizeSessionTitle, SessionArchiveFailedError, SessionFileBlockedError, sessionTitle, type SessionRecord } from "../engine/runtime/Session.js";
import { DEFAULT_TTL_MS, RunAdmissionCoordinator, LeaseLostError } from "../engine/runtime/RunAdmissionCoordinator.js";
import { appendRunInterruptionMarker, describeRunStop } from "../engine/runtime/RunStopDescription.js";
import { DriveRecoveryLedger, recordDriveRun } from "../engine/runtime/DriveRecoveryLedger.js";
import { createId } from "../engine/runtime/AtomicFile.js";
import { withAttachedFiles } from "../application/PromptAttachments.js";
import type { ImageAttachment } from "../providers/types.js";
import type { UserQuestionPrompt, UserQuestionResult } from "../engine/tools/UserQuestion.js";
import { contextStoreHandleFor, createRuntimeEnvironment } from "../engine/runtime/createRuntimeEnvironment.js";
import { bindCompressionAfterSave, reconcileCompressionAfterLoad } from "../engine/runtime/BlockCompactor.js";
import { LspVsCodeAdapter } from "../engine/tools/impls/Lsp/LspVsCodeAdapter.js";
import { runSessionLifecycle } from "../engine/hooks/index.js";
import { journalUndoCheckpoint } from "../engine/contextStore/EventJournalRecorder.js";
import type { ContextStoreHostInfo } from "../engine/contextStore/ContextStoreHost.js";
import { ExecutionLogStore } from "../engine/runtime/ExecutionLogStore.js";
// GUI_Plan 46 S4 — 이 파일은 실행 로그를 남긴다(chat/slash/drive 3경로). 계약은 RunExecutionLog.ts 헤더 참조.
import { createRunExecutionLog } from "../engine/runtime/RunExecutionLog.js";
import { sharedProviderRequestCoordinator } from "../providers/ProviderRequestCoordinator.js";
import { WorkflowStore } from "../engine/runtime/WorkflowStore.js";
import { RunUndoStore } from "../engine/runtime/RunUndoStore.js";
import { isInterruptedCheckpoint, RunUndoManager } from "../engine/runtime/RunUndoManager.js";
import type { SlashViewAction } from "./webview/types.js";
import { captureCompletionBaseline, runConfiguredCompletionVerifier, type CompletionVerificationResult } from "../engine/runtime/CompletionVerifier.js";
import { ProviderFactory } from "../providers/ProviderFactory.js";
import { createDefaultSlashCommandRegistry, detectUnregisteredWorkflowKeyword, parseMagicKeyword, checkMultiEditStartNoOp, type SlashCommandResult } from "./slashCommands/SlashCommandRegistry.js";
import { renderWebviewHtml } from "./webview/WebviewHtml.js";
import { forwardRuntimeEvent, toolUseFrom, stringify } from "./host/RuntimeEventForwarder.js";
import { appendPlanTranscript, describeSessionRecovery, planCommandSupersedesContinue, displayMessages, undoRewindMessage } from "./host/SessionView.js";
import { continuationPromptFor, gaugeFallbackMaxTokens, GENERIC_CONTINUATION_PROMPT, type IncompleteRunOrigin, isMissingModelError, mapWorkflowRecord, optionalUiForWebview, outputVisibilityForWebview, shouldOfferContinue } from "./host/WebviewState.js";
import type { AttachedFile, DisplayMessage, HostToWebview, ProfileSummary, SlashViewResult, ToolUseView, WebviewOptionalUiSettings, WebviewPromptMode, WebviewToHost } from "./webview/types.js";
import { pickMode } from "./quickpicks/modePicker.js";
import { pickModel } from "./quickpicks/modelPicker.js";
import { manageProfiles } from "./quickpicks/profilePicker.js";
import { tuneParams } from "./quickpicks/paramTuner.js";
import { showIntegrationRoadmap } from "./quickpicks/integrationRoadmap.js";
import { webviewI18nBundle, localizeRuntimeMessage } from "../i18n/index.js";
import { hostLanguage } from "./hostLanguage.js";
import { updateConnectCodeConfig, updateVsCodeConfig } from "./VsCodeConfigWriter.js";
import { effectiveSettingSource, workspaceWriteNotice, type EffectiveSettingSource } from "./ConfigWriteScope.js";
import { autoModeWarning } from "./AutoModeWarning.js";
import { modelsListPayload } from "../cli/UiHtmlCommand.js";
import { MAX_UNANSWERED_CARDS, approvalStalledMessage } from "../cli/CliPermissionPrompter.js";
import { currentUiLanguage } from "./quickpicks/locale.js";
import { resolveThinkModeViewState } from "./ThinkModeViewState.js";
import { safeDiagnosticWrite } from "../engine/runtime/StreamWriteDeadline.js";
import {
  detectVramConflicts,
  discoverAvailableSkills,
  hasActiveSubAgents,
  importSkillMarkdown,
  loadAgentsConfig,
  loadExistingAgentsConfig,
  normalizeAgentsConfig,
  saveAgentsConfig,
  saveAgentSecret,
  setAgentUiLanguage,
  validateAgentsConfig,
  workspaceAgentsConfigPath,
  type AgentServerConfig,
  type AgentsConfig,
} from "../engine/agents/AgentManagerConfig.js";
import {
  createCallSubAgentTool,
  HostExecutionScheduler,
  runStageSubAgents,
  testServerConnection,
  type SubAgentResult,
} from "../engine/agents/AgentOrchestrator.js";

function completionVerificationRecoveryPrompt(command: string | undefined, output: string): string {
  return [
    "The previous answer claimed completion, but the canonical completion verification command failed.",
    `Command: ${command ?? "(auto-detected verifier)"}`,
    // 2026-11-04 QA BUG-008: 사용자가 수정을 금지했을 수 있다. 판정은 모델이 한다 — `buildRecoverableToolFailureHint` 와 같은 조건이다.
    "If the user's request forbids changing files or asks only to run something and report, do not change any file: report that the verifier failed and stop. Otherwise fix the failing checks with minimal changes, then stop only after the verifier is expected to pass.",
    "Verifier output:",
    output.slice(0, 6000),
  ].join("\n");
}

/** Plan 122 §5.2 (RC-03): a stable per-extension-host id so this VSIX host's foreground-run lease
 * owner digest is distinct from any CLI process (or another window) on the same session. */
const VSIX_HOST_INSTANCE_ID = createId("vsix-host");

export class SidebarChatProvider implements vscode.WebviewViewProvider {
  static readonly viewId = "connectCode.chatView";

  private settings: ConnectSettings;
  private view?: vscode.WebviewView;
  /**
   * 웹뷰가 받을 준비가 되기 전에 도착한 주입 프롬프트 (10회차 R10-2).
   *
   * `sendPromptFromExtension`이 세우고 `flushInjectedPrompt`가 읽자마자 지운다. 하나만
   * 붙든다 — 준비되기 전에 두 번 실행하면 나중 것이 사용자가 마지막에 고른 것이다.
   */
  private pendingInjectedPrompt?: string;
  /** While a bulk settings import writes many keys, skip per-key refreshSettings churn; refresh once after. */
  private _suppressSettingsRefresh = false;
  private activeIncompleteRunId?: string;
  /** 끝을 못 본 실행의 질문 · 대화 id · 첨부 — 다음 실행이 다른 대화면 Continue 가 질문을 다시 보낸다 (QA 2026-10-22, V-BUG-002). */
  private activeIncompleteInput?: IncompleteRunOrigin;
  /** 그 실행의 Continue 안내(모델 미설정) — 웹뷰를 다시 그릴 때도 같은 카드로 (출시 판정 리뷰 review20-final). */
  private activeIncompleteHint?: "modelMissing";
  private _lastRunStopReason?: string;
  private _lastRunSucceeded = false;
  private readonly controller: RuntimeController;
  private activeSteeringStats?: { queued: number; injected: number; abortedRedirect: number };
  private activeTrustStore?: TrustStore;
  private activeWorkspaceRoot?: string;
  /** Plan 108 (P2-3): the most recently created runtime, tracked so `flushPendingBackgroundTasks()`
   * (called from `extension.ts` `deactivate()`) can await its in-flight best-effort work (e.g. Second
   * Brain capture) instead of letting the extension host tear down mid-write. */
  private currentRuntime?: ConversationRuntime;
  /**
   * 지금 도는 대화 턴 (2026-11-09 QA R3-006). 런타임이 사용자 글을 세션에 넣는 시점은 실행이 **끝날 때**(`session.messages` 교체)뿐이라,
   * 실행 도중 확장 호스트가 내려가면 그 글이 파일에 없다. `preserveInFlightTurnOnShutdown` 이 이것을 본다.
   * `settled` 는 실행 끝 저장이 시작됐거나 실행이 끝났다는 표시 — 그 뒤에는 종료 쪽이 같은 파일을 덮지 않는다.
   * `baseMessages` 는 턴 시작 때 세션에 있던 메시지 객체들 — 런타임이 이미 이 턴을 `session.messages` 에 넣었는지(끝 교체 · 실행 중 압축) 가려내는 기준이다.
   * `shutdownSave` 는 종료 쪽 사본 저장 — 실행의 끝 저장이 그것을 기다린 뒤 덮어 오래된 사본이 최종본을 이기지 않는다.
   */
  private inFlightTurn?: { input: string; images: ImageAttachment[]; session: SessionRecord; store: FileSessionStore; settled: boolean; baseMessages: ReadonlySet<unknown>; shutdownSave?: Promise<void> };
  private readonly activeToolUses = new Map<string, ToolUseView>();
  private readonly permissionWaiters = new Map<string, (value: { approved: boolean; reason: string; source?: "user" | "auto-policy"; rememberForRun?: boolean; remember?: boolean; noResponse?: boolean }) => void>();
  private readonly permissionRequests = new Map<string, PermissionPromptRequest>();
  private readonly questionWaiters = new Map<string, (value: UserQuestionResult) => void>();
  private readonly regenerationRequests = new Map<string, { input: string; model?: string }>();
  private regenerationSequence = 0;
  /** Plan 171 §9: 대화 전환 뒤 첫 run 에 `resume: true` — 전환 시 켜고 그 run 이 시작하면 끈다. */
  private resumeOnNextRun = false;
  /** Plan 171 §9: dispose 의 `sessionEnd` 에 넘길 마지막 run 의 세션 id. */
  private lastRunSessionId: string | undefined;

  /**
   * Plan 168 §15 · 171 §6.3: VSIX 의 저장소 호스트 정보. 클라이언트 식별자는 VS Code 창 세션 ID(`vscode.env.sessionId`)에서 허용 문자만 남긴다 —
   * 없으면(시험의 가짜 vscode) 빼고, 그러면 저널이 `cli:<store_id>` 로 채운다.
   */
  private contextStoreHostInfo(): ContextStoreHostInfo {
    const raw = (vscode.env as { sessionId?: unknown } | undefined)?.sessionId;
    const id = typeof raw === "string" ? raw.replace(/[^A-Za-z0-9_-]/g, "").slice(0, 64) : "";
    return { host: "vsix", ...(id ? { clientInstanceId: `vsix:${id}` } : {}) };
  }
  // H-04: when the webview is visible but a permission/question card is lost (postMessage drop,
  // render error, user walks away), the runtime would await the waiter forever — a silent hang.
  // Each waiter arms a timeout that auto-resolves (deny / no-answer) so the run can fail cleanly.
  private readonly waiterTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private static readonly CARD_WAIT_TIMEOUT_MS = 600_000; // 10 minutes
  private static readonly MAX_REGENERATION_REQUESTS = 20;
  // Plan 107 (F-5): resolveWebviewView fires on every webview recreation (e.g. hiding/reshowing the
  // sidebar), not just extension activation — but zombie reconciliation must run at process-startup
  // ONLY (WorkflowStore.reconcileStaleActive's own contract) or it can demote a workflow/plan/goal
  // that a LIVE run in this same process is actively driving. Gate on this instance flag, which
  // persists for the provider's lifetime (one instance per activation; see extension.ts).
  private hasReconciledStaleWorkflowsOnce = false;
  // Plan 118 F-10: a barrier that resolves once the startup stale-reconciliation pass (workflow/goal/
  // plan/multi-edit/agent) has finished. runSinglePrompt awaits it BEFORE creating a new run's records
  // so reconciliation can never race a fresh run and demote its just-created "running" record.
  private startupReconciliation: Promise<void> = Promise.resolve();
  /**
   * 1.8.0 S3b: `prepareWorkspaceData` 의 알림(이주 완료 · 휘발성 저장 …). **이 단계에서는 보관만 한다** — VS Code 정보 메시지로 내는 일은 S10.
   */
  workspaceDataNotices: WorkspaceDataNotice[] = [];
  private readonly shownWorkspaceDataNotices = new Set<string>();

  /**
   * 1.8.0 S3b (DESIGN §3-1): 이 작업공간의 store 경로. store 를 만드는 모든 자리는 **이것을 먼저 기다린다** — 준비(레거시 이주)보다 먼저
   * store 가 빈 중앙 파일을 만들면 이주가 그 파일을 덮지 않아 기존 기록이 보이지 않게 된다. 준비는 프로세스당 한 번이다(S2 가 메모한다).
   * 던지지 않는다. 결과가 쓸 수 없음(writable=false)이어도 경로는 돌려준다 — 그 store 쓰기는 실패하고 AtomicFile 폴백 규칙을 따른다.
   */
  private async workspaceStatePaths(workspaceRoot: string = this.workspaceRoot()): Promise<WorkspaceStatePaths> {
    const preparing = prepareWorkspaceData(workspaceRoot, { memoryLongTermPath: this.settings.memory?.longTerm?.path });
    // 첫 이주는 파일이 많으면 수십 초가 걸린다 — 그동안 화면이 멈춘 것처럼 보이지 않게 상태 표시줄에 알린다(끝난 준비는 메모된 Promise 라 깜빡이지 않는다).
    const slow = setTimeout(() => {
      try {
        // 4차 QA Q4-19: VS Code 표시 언어가 아니라 Connect Code 화면 언어 설정(`language`)을 따른다.
        vscode.window.setStatusBarMessage(hostLanguage(this.settings.language) === "ko" ? "Connect Code: 작업공간 데이터를 준비하는 중…" : "Connect Code: preparing workspace data…", preparing);
      } catch {
        // 표시일 뿐이다.
      }
    }, 1500);
    const prepared = await preparing.finally(() => clearTimeout(slow));
    // 이주 · 저장 위치 안내는 작업공간과 안내 종류마다 한 번만 보인다 — 다시 시도한 준비가 같은 경고를 또 돌려줘도 다시 띄우지 않는다.
    {
      for (const notice of prepared.notices) {
        const shownKey = workspaceRoot + "|" + notice.code;
        if (this.shownWorkspaceDataNotices.has(shownKey)) continue;
        this.shownWorkspaceDataNotices.add(shownKey);
        const text = `Connect Code: ${notice.message[hostLanguage(this.settings.language) === "ko" ? "ko" : "en"]}`;
        void (notice.level === "warn" ? vscode.window.showWarningMessage(text) : vscode.window.showInformationMessage(text));
      }
    }
    this.workspaceDataNotices = prepared.notices;
    return prepared.paths;
  }

  constructor(private readonly context: vscode.ExtensionContext, private readonly secrets: ApiKeyStore) {
    // 저장소의 .vscode/settings.json 은 권한을 조이기만 할 수 있다 — 데스크톱과 같은 가드 (종합 QA 2026-10-17, M-9).
    this.settings = this.loadSidebarSettings();
    this.controller = new RuntimeController({
      onQueueEvent: (event) => this.onQueueEvent(event),
    });
  }

  /**
   * 사이드바의 설정. 화면에서 [계획만] 을 고른 사용자는 "파일이 바뀌지 않는다" 를 고른 것이므로, 이 호스트는
   * `planFirst.planModeOnly` 를 켠다 — 계획 파일 말고는 승인으로도 바뀌지 않는다 (35차 BUG-023).
   */
  private loadSidebarSettings(): ConnectSettings {
    const loaded = Settings.loadInstallation(guardWorkspaceEscalation(vscode.workspace.getConfiguration("connectCode"), this.workspaceGuardOptions()));
    return { ...loaded, planFirst: { ...loaded.planFirst, planModeOnly: true } };
  }

  refreshSettings(): void {
    if (this._suppressSettingsRefresh) return;
    const next = this.loadSidebarSettings();
    const changes = diffSettings(this.settings, next);
    this.settings = next;
    // Update header/state in place. Do NOT call postInit() — it re-posts restoreMessages and
    // sessionRestored, which wipe and re-render the chat (felt as a full webview reset). The
    // webview retains its context (retainContextWhenHidden), so existing messages stay put.
    this.post({ type: "settingsChanged", activeProfile: this.profileSummary(), mode: this.settings.mode, modeSource: this.modeSource(), optionalUi: optionalUiForWebview(this.settings), contextMaxTokens: gaugeFallbackMaxTokens(this.settings), thinkMode: resolveThinkModeViewState(this.settings) });
    this.post({ type: "i18n:update", bundle: i18nBundle(this.settings), locale: hostLanguage(this.settings?.language) });
    this.postHeaderState();
    // Tell the user what changed, then keep waiting for the next command. An empty diff means
    // settings were already in sync (e.g. the second fire when an in-app command also triggers
    // onDidChangeConfiguration), so stay silent rather than print a noise notice.
    if (changes.length) this.post({ type: "configNotice", changes });
  }

  async resolveWebviewView(view: vscode.WebviewView): Promise<void> {
    this.view = view;
    view.webview.options = { enableScripts: true, localResourceRoots: [this.webviewRoot()] };
    view.webview.html = this.renderHtml(view.webview);
    const messageListener = view.webview.onDidReceiveMessage((message) => {
      this.onWebviewMessage(message).catch((error) => this.post({ type: "error", message: errorMessage(error) }));
    });
    view.onDidDispose?.(() => {
      messageListener.dispose();
      this.releasePendingWaiters("webview disposed");
      // Plan 55 §6 (best-effort) · Plan 171 §9: 현재 세션 id — 저널이 켜져 있으면 session-end 체크포인트.
      void runSessionLifecycle(this.workspaceRoot(), this.settings, "sessionEnd", "session", this.lastRunSessionId, { contextStoreHost: this.contextStoreHostInfo(), workspaceExplicit: this.hasWorkspaceFolder() });
      // Best-effort session-end wiki-ification (host may be torn down before it finishes; the
      // post-run trigger in runSinglePrompt (Plan 85 W-1) reprocesses anything left pending).
      void new OpenKbCompiler(this.settings, this.secrets, undefined, this.workspaceRoot()).compilePending().catch(() => undefined);
    });
    // Host-startup recovery: rehydrate background workers left in flight by a prior
    // extension host activation. The VSIX host stays alive long enough to actually
    // re-run the SubagentRunner; orphaned records (missing rehydration metadata or
    // agentTask) are marked `failed` so users see a definitive outcome.
    const workspaceRoot = this.workspaceRoot();
    const cliPath = vscode.Uri.joinPath(this.context.extensionUri, "out", "cli.js").fsPath;
    // Zombie-workflow/plan/goal/multi-edit reconciliation: a prior extension-host activation may have
    // died mid-pipeline, leaving records stuck "active"/"running" with no live run. Reconcile them so
    // the sidebar never shows a non-running pipeline as active. Plan 107 (F-5): this must run ONLY
    // once per activation (see hasReconciledStaleWorkflowsOnce) — resolveWebviewView also fires every
    // time the webview is recreated (e.g. hiding/reshowing the sidebar), and re-running this against a
    // LIVE run in this same process would wrongly demote it mid-flight.
    if (!this.hasReconciledStaleWorkflowsOnce) {
      this.hasReconciledStaleWorkflowsOnce = true;
      const logReconcileError = (label: string) => (error: unknown) => {
        safeDiagnosticWrite(process.stderr, `${label} reconciliation failed: ${error instanceof Error ? error.message : String(error)}\n`);
      };
      // Plan 118 F-10: AWAIT the four store reconciliations (+ agent-orphan pass) as a single barrier
      // that runSinglePrompt gates on. Previously each ran fire-and-forget, so a user who started a new
      // run before they finished could have their fresh "running" record demoted mid-flight by a late
      // reconcileStaleRunning. Serialized so a new run sees a settled store, then creates its records.
      this.startupReconciliation = (async () => {
        // 1.8.0 S3b: 이주가 먼저다 — 아래 정리가 중앙 폴더를 처음 만지기 전에 끝나야 한다(DESIGN §3-1).
        const paths = await this.workspaceStatePaths(workspaceRoot);
        await new WorkflowStore(workspaceRoot).reconcileAllStale().catch(logReconcileError("workflow"));
        // Plan 107 (F-4): same reconciliation extended to plan/goal/multi-edit stores.
        // 이 정리가 손상된 파일을 보관하므로 그 안내는 이 인스턴스들에 남는다 — `announceInterruptedWork` 가 읽는다 (독립 검토 B MEDIUM-2).
        const startupGoalStore = new GoalStore(paths.goals);
        const startupPlanStore = new PlanStore(paths.plans);
        this.startupRecoveryStores = [startupGoalStore, startupPlanStore];
        await startupGoalStore.reconcileStaleRunning().catch(logReconcileError("goal"));
        await startupPlanStore.reconcileStaleRunning().catch(logReconcileError("plan"));
        await new MultiEditStore(paths.multiEdit).reconcileStaleInFlight().catch(logReconcileError("multi-edit"));
        // Plan 117 F-01: the agent-store orphan reconciliation (Plan 116 F-8) MUST complete BEFORE
        // rehydration re-enqueues work, or rehydrate could re-spawn a worker onto a worktree whose prior
        // process was still being evaluated for orphan status. reconcileOrphaned leaves records with a
        // still-live pid untouched, and rehydrate then skips those (live-pid guard).
        await new ParallelAgentTaskStore(paths.agents).reconcileOrphaned().catch(logReconcileError("agent"));
      })();
      // Rehydration re-enqueues in-flight background workers. It runs AFTER the reconciliation barrier
      // but is NOT part of it (a run need not wait for workers to be re-enqueued, only for stale records
      // to settle), so it stays a detached tail.
      void this.startupReconciliation.then(async () => {
        try {
          await rehydrateBackgroundTasks(workspaceRoot, this.settings, { secrets: this.secrets, cliPath });
        } catch (error) {
          safeDiagnosticWrite(process.stderr, `background task rehydrate failed: ${error instanceof Error ? error.message : String(error)}\n`);
        }
      });
    }
    await this.postInit();
  }

  private releasePendingWaiters(reason: string): void {
    for (const [requestId, resolve] of this.permissionWaiters) {
      resolve({ approved: false, reason: `Permission denied: ${reason}.` });
      this.permissionRequests.delete(requestId);
    }
    this.permissionWaiters.clear();
    for (const [, resolve] of this.questionWaiters) {
      resolve({ answered: false, reason });
    }
    this.questionWaiters.clear();
    // H-04: clear any armed waiter timeouts so they cannot fire against a new run.
    for (const timer of this.waiterTimers.values()) clearTimeout(timer);
    this.waiterTimers.clear();
  }

  // ─── Public command surface (called from extension.ts handlers) ─────────────

  focusInput(): void {
    this.post({ type: "focusInput" });
    void vscode.commands.executeCommand("connectCode.chatView.focus");
  }

  /**
   * Plan 108 (P2-3): await the current runtime's in-flight best-effort background work (e.g. Second
   * Brain raw capture, registered via ConversationRuntime.registerBackgroundTask) before the extension
   * host tears down. Without this, a run that just finished streaming its answer could still be mid-write
   * on capture when the user closes the window — silently dropping that turn's knowledge. Bounded by
   * flushBackgroundTasks' own internal deadline; called from `extension.ts` `deactivate()`.
   */
  async flushPendingBackgroundTasks(): Promise<void> {
    await this.currentRuntime?.flushBackgroundTasks().catch(() => undefined);
  }

  /**
   * Plan 110/111 (B-5, P2-1): on extension shutdown, make a bounded attempt to compile pending raw notes
   * (unfiltered — the session is ending) so a VSIX user who never runs `/brain compile` still gets their
   * knowledge wiki-ified. `deactivate()` must return promptly, so this races the batch against a short
   * deadline; if the batch has not finished in time, its own `compiled` flags make it idempotently
   * resumable on the next start, and a NotificationStore entry records that pending work remains.
   */
  async compilePendingBrainOnShutdown(deadlineMs = 4000): Promise<void> {
    // 확장은 시작할 때 켜진다(onStartupFinished) — 화면을 연 적 없는 창을 닫을 때는 아무것도 하지 않는다.
    if (!this.settings.secondBrain.enabled || !this.view) return;
    const workspaceRoot = this.workspaceRoot();
    const compile = new OpenKbCompiler(this.settings, this.secrets, undefined, workspaceRoot)
      .compilePending()
      .then(() => "done" as const)
      .catch(() => "done" as const);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<"timeout">((resolve) => { timer = setTimeout(() => resolve("timeout"), deadlineMs); });
    const outcome = await Promise.race([compile, timeout]);
    if (timer) clearTimeout(timer);
    if (outcome === "timeout") {
      await new NotificationStore(workspaceRoot)
        .record("background-task-complete", "Second Brain: compile did not finish before shutdown — it will resume on next start.", ["brain-compile"])
        .catch(() => undefined);
    }
  }

  /**
   * 턴이 도는 중에 확장 호스트가 내려가면 그 턴의 사용자 글을 세션에 남긴다 (2026-11-09 QA R3-006, 알려진 BUG-016 의 정상 종료판).
   *
   * 사용자 글은 실행이 끝나야 세션 파일에 들어간다(런타임이 `session.messages` 를 끝에 교체) — 창을 닫으면 그 글이 사라졌다.
   * 시작 시점 저장은 런타임에 저장 지점을 새로 내야 하고 표식 없는 반쪽 턴을 남기므로(BUG-014), 종료 시점에 두 단계로 한다.
   *  1. Stop 과 같은 길로 실행을 멈춘다. 실행이 자기 끝 경로로 부분 답 · 중단 표식과 함께 한 번 저장한다(계획 · 목표는 재개할 수 있는 `paused`).
   *  2. 제한 시간 안에 끝나지 않으면 읽은 시점의 대화에 사용자 글과 중단 표식을 덧붙인 **사본**을 저장한다. 실행이 뒤늦게 끝 저장을 하면
   *     그 저장이 통째로 교체하므로 두 번 쌓이지 않는다. 실행의 끝 저장이 이미 시작됐다면 아무것도 쓰지 않는다.
   * 제한 시간은 `deactivate()` 가 짧게 돌아와야 해서 있다. 무한 대기 없음.
   */
  async preserveInFlightTurnOnShutdown(deadlineMs = 2500): Promise<void> {
    const turn = this.inFlightTurn;
    if (!turn) return;
    this.requestUserStop("extension host shutting down");
    const deadline = Date.now() + Math.max(0, deadlineMs);
    while (this.inFlightTurn === turn && Date.now() < deadline) await new Promise<void>((resolve) => setTimeout(resolve, 25));
    if (this.inFlightTurn !== turn || turn.settled) return;
    turn.settled = true;
    const korean = hostLanguage(this.settings.language) === "ko";
    /*
     * 런타임이 이 턴을 이미 `session.messages` 에 넣었을 수 있다 — 실행 끝의 교체(그 뒤 Stop 훅 · 계획 읽기 같은 꼬리가 길어질 때) 또는 실행 중 압축.
     * 그때 사용자 글을 또 붙이면 두 번 쌓이고(검토 H-1), 정상 완료된 턴에 중단 표식을 붙이면 거짓이다. 턴 시작 때 없던 같은 글의 user 메시지가 있으면 "이미 들어 있다".
     */
    const messages = [...turn.session.messages];
    const merged = messages.some((m) => m.role === "user" && m.content === turn.input && !turn.baseMessages.has(m));
    if (!merged) messages.push({ role: "user", content: turn.input, ...(turn.images.length > 0 ? { images: turn.images } : {}) });
    const last = messages[messages.length - 1];
    const completed = merged && last?.role === "assistant" && !last.toolCalls?.length && !last.interrupted;
    const snapshot: SessionRecord = { ...turn.session, messages };
    if (!completed) appendRunInterruptionMarker(snapshot, { cancelled: false, reason: korean ? "창이 닫혀 응답을 끝내지 못했습니다" : "the window closed before the response finished" });
    turn.shutdownSave = turn.store.save(snapshot).catch(() => undefined);
    await turn.shutdownSave;
  }

  async resetChat(): Promise<void> {
    const profile = activeProfile(this.settings);
    const store = new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey());
    /*
     * 사용자 결정(2026-11-15): 새 채팅 · `/clear` 는 같은 보관 경로다 — `clear` 가 지우기 전에 지금 대화를 `<id>.json` 이력으로 올린다(빈 대화는 남기지
     * 않음, 손상본은 보관 · 알림). 예전에는 보관 실패를 삼키고 새 대화로 덮었다 — 이제 보관하지 못하면 지우지 않고 알린다.
     */
    let session: SessionRecord;
    try {
      session = await store.clear(this.workspaceRoot(), profile.id, this.settings.mode);
    } catch (error) {
      this.announceSessionRecovery(store);
      if (!(error instanceof SessionArchiveFailedError)) throw error;
      void Promise.resolve(vscode.window.showWarningMessage(`Connect Code: ${error.localized[hostLanguage(this.settings.language) === "ko" ? "ko" : "en"]}`)).catch(() => undefined);
      return;
    }
    this.announceSessionRecovery(store);
    // The previous chat ended → wiki-ify its (and any other) pending raw notes in the background.
    void new OpenKbCompiler(this.settings, this.secrets, undefined, this.workspaceRoot()).compilePending().catch(() => undefined);
    this.activeIncompleteRunId = undefined;
    this.activeIncompleteInput = undefined;
    this.activeIncompleteHint = undefined;
    this.regenerationRequests.clear();
    this.post({ type: "clearChat" });
    this.post({ type: "restoreMessages", value: [] });
    this.post({ type: "sessionRestored", sessionId: session.id, messages: [], title: sessionTitle(session) });
    void this.refreshViewTitle();
  }

  /** Push the history-picker session list to the webview modal. */
  private async postSessionList(): Promise<void> {
    try {
      const store = new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey());
      let activeId: string | undefined;
      try {
        activeId = (await store.load()).id;
      } catch {
        activeId = undefined;
      }
      // `renameSupported`: 이 호스트는 `renameSession` 을 받는다 — 웹뷰가 이름 바꾸기 단추를 보인다(VS2022 는 CLI `ui-sessions` 가 같은 값을 낸다).
      this.post({ type: "sessionList", sessions: await store.history(activeId), renameSupported: true });
    } catch {
      this.post({ type: "sessionList", sessions: [], renameSupported: true });
    }
  }

  private sessionOps: Promise<void> = Promise.resolve();

  /** 선택기의 대화 파일 동작을 받은 순서대로 하나씩(앞 동작의 실패가 뒤를 막지 않는다). 반환은 이 동작이 끝날 때 끝난다. */
  private queueSessionOp(op: () => Promise<void>): Promise<void> {
    const run = this.sessionOps.then(op, op);
    this.sessionOps = run.catch(() => undefined);
    return run;
  }

  /**
   * 세션 선택기에서 대화 이름을 바꾼다 (2026-11-18 사용자 요청).
   *
   * `renameById` 는 그 id 의 저장된 사본들(활성 · 이력)의 이름표만 고친다 — 대화 내용 · `updatedAt` · `revision` 은 그대로라 내용 보존 불변식
   * 밖이고, 실행 중에도 안전하다. 실행 중이면 런타임이 들고 있는 메모리 사본에도 같은 이름을 넣고, 그 밖의 사본(다른 창 · CLI)은 다음
   * `save` 가 디스크 이름을 따른다(`adoptStoredTitle`). 찾지 못하면 목록을 다시 보내고 알린다.
   */
  private async renameSessionById(sessionId: unknown, title: unknown): Promise<void> {
    if (typeof sessionId !== "string" || !sessionId) return;
    const name = typeof title === "string" ? title : "";
    const store = new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey());
    // 못 찾음(false)과 쓰기 실패(던짐 — 잠금 · 권한 · 디스크)는 사용자가 할 일이 달라 문구를 가른다(검토 L-9).
    let outcome: "renamed" | "notFound" | "writeFailed";
    try {
      outcome = (await store.renameById(sessionId, name)) ? "renamed" : "notFound";
    } catch {
      outcome = "writeFailed";
    }
    if (outcome === "renamed" && this.activeRunSession?.id === sessionId) {
      const stored = normalizeSessionTitle(name); // `renameById` 가 쓴 값과 같은 다듬기
      if (stored === undefined) delete this.activeRunSession.title;
      else this.activeRunSession.title = stored;
    }
    if (outcome !== "renamed") {
      const key = outcome === "notFound" ? "sessions.renameFailed" : "sessions.renameWriteFailed";
      // 범용 `error` 가 아니다 — 그것은 실행 중인 답을 끊고(endStream) 대화에 오류 카드를 남긴다. 선택기 안에서만 알린다(재검토 M-B).
      this.post({ type: "sessionRenameFailed", message: i18nBundle(this.settings)[key] ?? key });
    }
    await this.postSessionList();
    await this.refreshViewTitle();
  }

  /**
   * 지금 대화의 이름을 보인다 (2026-11-18) — 웹뷰 머리글의 앱 이름 자리(`sessionTitle`)와 VS Code 뷰의 설명 자리(뷰가 머리글을 보일 때,
   * 예: 패널로 옮기거나 다른 뷰와 함께 있을 때). 붙인 이름, 없으면 자동 제목(첫 질문). 대화가 비었거나 읽지 못하면 지운다.
   * 표시일 뿐이라 실패는 삼킨다.
   */
  private async refreshViewTitle(): Promise<void> {
    const view = this.view;
    if (!view) return;
    let label: string | undefined;
    try {
      const record = await new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey()).load();
      label = sessionTitle(record) || undefined;
    } catch {
      label = undefined;
    }
    try {
      // 닫힌(dispose 된) 뷰에 대입하면 던진다 — 호출부가 `void` 로 부르므로 여기서 삼키지 않으면 처리되지 않은 거부가 된다(검토 L-1).
      view.description = label;
    } catch {
      return;
    }
    this.post({ type: "sessionTitle", ...(label ? { title: label } : {}) });
  }

  /** Switch the active chat to a stored session, archiving the current one first so nothing is lost. */
  async loadSessionById(sessionId: string): Promise<void> {
    if (this.controller.isRunning() || this._isLooping) {
      this.post({ type: "error", message: "실행이 끝난 뒤에 다른 채팅으로 전환할 수 있어요." });
      return;
    }
    const store = new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey());
    let current: SessionRecord | undefined;
    try {
      current = await store.load();
    } catch {
      current = undefined;
    }
    // Already the active session → just re-render it.
    if (current && current.id === sessionId) {
      const restored = displayMessages(current);
      this.post({ type: "restoreMessages", value: restored });
      this.post({ type: "sessionRestored", sessionId: current.id, messages: restored, title: sessionTitle(current) });
      void this.refreshViewTitle();
      return;
    }
    // Preserve the outgoing chat, then load and promote the target to the active latest.json.
    // 읽히지 않는 활성 파일도 덮기 전에 보관한다 — `archiveActive` 는 그것을 건너뛰어 아래 `save(target)` 이 원본을 지웠다.
    // 읽히는 대화를 남기지 못했으면 전환하지 않는다(덮으면 그 대화가 사라진다) (QA 2026-10-22, V-BUG-010).
    try {
      await store.preserveActiveBeforeReplacing(sessionId);
    } catch {
      this.post({ type: "error", message: i18nBundle(this.settings)["session.switch.archiveFailed"] ?? "session.switch.archiveFailed" });
      return;
    }
    this.announceSessionRecovery(store);
    let target: SessionRecord;
    try {
      target = await store.loadById(sessionId);
    } catch (error) {
      this.post({ type: "error", message: errorMessage(error) });
      return;
    }
    await store.save(target);
    await store.removeArchive(sessionId).catch(() => undefined);
    this.activeIncompleteRunId = undefined;
    this.activeIncompleteInput = undefined;
    this.activeIncompleteHint = undefined;
    this.regenerationRequests.clear();
    const restored = displayMessages(target);
    this.post({ type: "clearChat" });
    this.post({ type: "restoreMessages", value: restored });
    this.post({ type: "sessionRestored", sessionId: target.id, messages: restored, title: sessionTitle(target) });
    void this.refreshViewTitle();
    // Plan 171 §6.3 재개 사건 1: 전환한 대화의 첫 run 에 재개 스냅샷(저널이 꺼져 있으면 런타임이 무시한다).
    this.resumeOnNextRun = true;
  }

  async exportChat(): Promise<void> {
    await this.runChatInput("/export");
  }

  /** Save the current connectCode settings to a JSON file (export). Keys are manifest-driven. */
  async exportSettingsCommand(): Promise<void> {
    const config = vscode.workspace.getConfiguration("connectCode");
    const keys = collectSettingKeys(this.context.extension.packageJSON);
    const backup = buildSettingsBackup(
      keys,
      (key) => {
        const inspected = config.inspect(key);
        // Explicitly-set value only (skip pure defaults) so the file records what the user customized.
        return inspected?.workspaceFolderValue ?? inspected?.workspaceValue ?? inspected?.globalValue;
      },
      CONNECT_CODE_VERSION,
    );
    const count = Object.keys(backup.settings).length;
    const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
    const uri = await vscode.window.showSaveDialog({
      title: "Connect Code 설정 내보내기",
      saveLabel: "설정 저장",
      defaultUri: vscode.Uri.file(path.join(this.workspaceRoot(), `connect-code-settings-${stamp}.json`)),
      filters: { JSON: ["json"] },
    });
    if (!uri) return;
    try {
      await vscode.workspace.fs.writeFile(uri, new TextEncoder().encode(`${JSON.stringify(backup, null, 2)}\n`));
      void vscode.window.showInformationMessage(`Connect Code: 설정 ${count}개를 내보냈습니다 → ${uri.fsPath}`);
    } catch (error) {
      void vscode.window.showErrorMessage(`Connect Code: 설정을 저장하지 못했습니다. ${errorMessage(error)}`);
    }
  }

  /** Load connectCode settings from a JSON file, overwriting current values (import). */
  async importSettingsCommand(): Promise<void> {
    const picked = await vscode.window.showOpenDialog({
      title: "Connect Code 설정 가져오기",
      canSelectFiles: true,
      canSelectFolders: false,
      canSelectMany: false,
      openLabel: "설정 불러오기",
      filters: { JSON: ["json"] },
    });
    if (!picked || picked.length === 0) return;
    let parsed: unknown;
    try {
      const bytes = await vscode.workspace.fs.readFile(picked[0]);
      parsed = JSON.parse(new TextDecoder().decode(bytes));
    } catch (error) {
      void vscode.window.showErrorMessage(`Connect Code: 설정 파일을 읽을 수 없습니다. ${errorMessage(error)}`);
      return;
    }
    let selection: ReturnType<typeof selectApplicableSettings>;
    try {
      /*
       * 지금 값 = 사용자(전역) 레이어 값, 없으면 기본값 (출시 판정 리뷰 review20-final). 지금 값과 같은 항목은 바뀌는 것이 없어
       * 통과하고, 다르면 실행 · 경로 · 연결 · 권한 완화 키는 막는다. 병합된 값(`get`)을 쓰지 않는 이유: 저장소의 작업공간 값과
       * 같다는 이유로 그 값이 사용자 전역 설정으로 옮겨 가면 안 된다 — 작업공간 판정이 쓰는 "사용자 값" 과 같은 기준이다.
       */
      const current = vscode.workspace.getConfiguration("connectCode");
      const userValueOf = (key: string): unknown => {
        const inspected = current.inspect<unknown>(key);
        return inspected?.globalValue !== undefined ? inspected.globalValue : inspected?.defaultValue;
      };
      selection = selectApplicableSettings(parsed, collectSettingKeys(this.context.extension.packageJSON), userValueOf);
    } catch (error) {
      void vscode.window.showErrorMessage(`Connect Code: ${errorMessage(error)}`);
      return;
    }
    // 범위 밖 · 형식이 틀린 값은 쓰지 않고 키와 이유를 말한다 (QA 2026-10-22, V-BUG-005) — 판정은 `selectApplicableSettings`.
    const rejectedNote = describeRejectedSettings(selection.rejected);
    if (selection.entries.length === 0) {
      void vscode.window.showWarningMessage(`Connect Code: 적용할 설정 항목이 없습니다.${rejectedNote}`);
      return;
    }
    const confirmed = await vscode.window.showWarningMessage(
      `현재 설정에 ${selection.entries.length}개 항목을 덮어씁니다. 계속할까요?${describeRejectedSettings(selection.rejected, true)}`,
      { modal: true },
      "가져오기",
    );
    if (confirmed !== "가져오기") return;
    const config = vscode.workspace.getConfiguration("connectCode");
    let applied = 0;
    this._suppressSettingsRefresh = true;
    try {
      for (const [key, value] of selection.entries) {
        if (await updateVsCodeConfig(config, key, value)) applied += 1;
      }
    } finally {
      this._suppressSettingsRefresh = false;
    }
    this.refreshSettings();
    const skippedNote = selection.skipped.length ? ` (모르는 키 건너뜀 ${selection.skipped.length}개)` : "";
    const report = `Connect Code: 설정 ${applied}개를 가져왔습니다.${skippedNote}${rejectedNote}`;
    void (selection.rejected.length ? vscode.window.showWarningMessage(report) : vscode.window.showInformationMessage(report));
  }

  /**
   * 설치 후 **첫** "선택 영역 설명"이 선택을 잃었다 (10회차 R10-2).
   *
   * 예전에는 두 줄이었고 순서가 반대였다 — 웹뷰에 보낸 **다음** 웹뷰를 열었다. `post`는
   * `this.view?.webview.postMessage(...)`이므로 뷰가 아직 없으면 **조용히 버려진다.**
   * 캡처 서버로 잰 결과가 그대로다: 사이드바를 한 번도 연 적 없는 상태에서 실행하면
   * 20초 동안 provider 요청이 한 건도 없고, 사이드바를 먼저 연 뒤 다시 하면 같은 초에
   * 도착한다. 사용자에게는 "패널은 열렸는데 아무것도 안 온다 → 다시 하니 된다"로 보인다.
   *
   * **두 줄을 맞바꾸는 것으로는 부족하다.** `focus`로 `this.view`가 생겨도 웹뷰 스크립트가
   * 아직 로드 중이면 `postMessage`를 받는 쪽이 없다 — 타이밍에 따라 되기도 안 되기도 하는,
   * 지금보다 더 나쁜 상태가 된다.
   *
   * 그래서 웹뷰가 부팅하며 보내는 `ready`(`main.js`)를 기다린다. 리스너가 걸린 뒤의
   * 신호이므로 **도착이 보장되는 가장 이른 시점**이다. 이미 살아 있으면 즉시 흘린다.
   */
  sendPromptFromExtension(prompt: string): void {
    this.pendingInjectedPrompt = prompt;
    void vscode.commands.executeCommand("connectCode.chatView.focus");
    this.flushInjectedPrompt();
  }

  /**
   * 붙들고 있던 프롬프트를 웹뷰로 흘린다.
   *
   * **읽자마자 지우는 것이 계약이다.** `ready`는 사이드바를 숨겼다 다시 열 때마다 새로
   * 오고(그래서 `postInit`도 두 번 불린다), 지우지 않으면 접었다 펼 때마다 옛 선택이
   * 다시 전송된다 — `injectPrompt`는 웹뷰에서 곧바로 `send()`까지 간다.
   */
  private flushInjectedPrompt(): void {
    const prompt = this.pendingInjectedPrompt;
    if (prompt === undefined || !this.view) return;
    this.pendingInjectedPrompt = undefined;
    this.post({ type: "injectPrompt", value: prompt });
  }

  async pickEngineCommand(): Promise<void> {
    await manageProfiles(this.secrets);
    this.refreshSettings();
  }

  async pickModeCommand(): Promise<void> {
    const next = await pickMode(this.settings.mode);
    if (next) await this.setMode(next);
  }

  async pickModelCommand(): Promise<void> {
    const model = await pickModel(this.secrets);
    if (model) await this.setModel(model);
  }

  async tuneParamsCommand(): Promise<void> {
    await tuneParams();
    this.refreshSettings();
  }

  async setApiKey(): Promise<void> {
    const profile = activeProfile(this.settings);
    const ref = profile.apiKeyRef ?? `connectCode.${profile.engine}.${profile.id}.apiKey`;
    const value = await vscode.window.showInputBox({
      prompt: `API key for "${profile.label}" (${profile.engine})`,
      password: true,
      ignoreFocusOut: true
    });
    if (value?.trim()) await this.secrets.setApiKey(ref, value.trim());
  }

  async manageServersCommand(): Promise<void> {
    await manageProfiles(this.secrets);
    this.refreshSettings();
  }

  async showIntegrationRoadmapCommand(): Promise<void> {
    await showIntegrationRoadmap();
  }

  // kept for backward-compat callers that still use handleCommand
  async handleCommand(command: string): Promise<void> {
    if (command === "connectCode.focusChat")      { this.focusInput(); return; }
    if (command === "connectCode.newChat")         { await this.resetChat(); return; }
    if (command === "connectCode.exportChat")      { await this.exportChat(); return; }
    if (command === "connectCode.manageServers" || command === "connectCode.pickEngine") { await this.manageServersCommand(); return; }
    if (command === "connectCode.pickMode")        { await this.pickModeCommand(); return; }
    if (command === "connectCode.pickModel")       { await this.pickModelCommand(); return; }
    if (command === "connectCode.tuneParams")      { await this.tuneParamsCommand(); return; }
    if (command === "connectCode.setApiKey")       { await this.setApiKey(); return; }
    if (command === "connectCode.showIntegrationRoadmap") { await this.showIntegrationRoadmapCommand(); return; }
    await vscode.window.showInformationMessage(`${command} is wired to the shared runtime.`);
  }

  async runChatInput(
    input: string,
    mode: WebviewPromptMode = "queue",
    model?: string,
    /**
     * 이 프롬프트에 따라붙는 이미지 참조 (GUI_Plan 52 B-4). 경로뿐, 바이트는 없다.
     *
     * 기본값이 빈 배열이므로 기존 호출부(슬래시 명령·내보내기 등)는 그대로 옳다.
     */
    images: ImageAttachment[] = [],
    /** 첨부를 조립하기 전에 사용자가 친 글. 거부되어 입력칸으로 되돌릴 때 쓴다 (독립 검토 B LOW-7). */
    typedText?: string,
    /** 웹뷰가 이 지시(말풍선)에 붙인 id. 모양이 틀리면 없는 것으로 본다 (R183-07 검토 후속). */
    requestedPromptId?: string,
  ): Promise<string> {
    const promptId = isPromptClientId(requestedPromptId) ? requestedPromptId : undefined;
    if (this.controller.isRunning() || this._isLooping) {
      // Plan 131 F-06: /cancel is an interrupt command, not ordinary queued work. Handle it before
      // queue admission so the active provider/plan loop receives the abort signal immediately.
      if (/^\s*\/?(?:cancel|cancelomc|stopomc)\s*$/i.test(input)) {
        this.requestUserStop("run cancelled");
        return "Cancellation requested.";
      }
      const answered = await this.answerWhileRunning(input);
      if (answered) return answered;
      // 화면이 붙인 id 를 대기열 항목에 싣는다 — 그 항목이 돌 때 `streamStart.promptIds` 로 돌려준다 (R183-07 검토 후속).
      const item = this.controller.submit(input, mode, model, promptId);
      this.postQueue();
      return item?.mode === "inject" ? "Steered." : item?.mode === "abort-redirect" ? "Redirecting." : "Queued.";
    }
    // Plan 122 §5.2 (RC-03): cross-process foreground admission. The intra-process guard above already
    // queues a submit while THIS host is running; the sidecar lease additionally blocks a run while a
    // DIFFERENT process (a CLI, or another extension window) is driving the same session. On `busy` we
    // surface it rather than queue, since no loop is running here to drain the queue. The lease is
    // heartbeated for the whole prompt loop and released in the finally.
    // Plan 123 F-03: reset before this drive's admission is (re)acquired so a lease-lost callback
    // from a PRIOR drive can never leak into this new one and immediately abort it.
    this._leaseLostError = undefined;
    /*
     * 드라이브를 입장(lease) **전에** 차지한다 (R183-07 검토 OQ-1). 예전에는 `_isLooping` 이 입장 뒤에 켜져, 입장을 기다리는 수 ms 사이에
     * 온 둘째 지시가 두 번째 `runChatInput` 으로 들어가 자기 입장에서 "다른 프로세스가 쓰는 중" 이라는 거짓 오류를 받았고, 그 사이의 멈춤은
     * 끊을 실행도 표시할 드라이브도 없어 사라졌다. 이제 그 지시는 대기열로 가고, 멈춤은 `_userStopRequested` 로 남아 실행을 여는 즉시 걸린다.
     * 멈춤 표시는 이 드라이브의 시작인 여기서 지운다(`runPromptLoop` 첫머리에서 지우면 입장 중의 멈춤이 지워진다).
     */
    this._isLooping = true;
    this._userStopRequested = false;
    // 입장 중의 `/status` 가 직전 드라이브의 대화를 답하지 않게 — 이 드라이브의 대화는 실행을 열 때 정해진다(2차 검토 N6).
    this.activeRunSession = undefined;
    let admission: RunAdmissionCoordinator;
    let busy: boolean;
    try {
      admission = await this.createDriveAdmission();
      busy = (await admission.acquire()) === "busy";
    } catch (error) {
      this.endDriveClaim();
      throw error;
    }
    if (busy) {
      // 입장 중에 대기열로 간 지시도 이 드라이브가 돌리지 못한다 — 사람이 친 글은 함께 입력칸으로 되돌린다.
      const queuedItems = this.controller.queue.list().filter((item) => !item.skipKeywordGate);
      const queuedWhileAdmitting = queuedItems.map((item) => item.text);
      this.controller.queue.clear();
      /*
       * 거부한 글을 입력칸으로 되돌리고 기다릴 시간을 말한다 (2026-11-04 QA BUG-017). 웹뷰는 보낼 때 입력칸을 이미 비웠다. 강제 종료한 창의 lease 도 TTL 동안 살아 있어(규칙은 그대로)
       * "다른 프로세스가 돌고 있다" 만 들은 사용자는 언제까지 기다릴지 몰랐다.
       */
      const seconds = Math.round(DEFAULT_TTL_MS / 1000);
      const korean = hostLanguage(this.settings.language) === "ko";
      this.post({
        type: "error",
        message: korean
          ? `이 대화를 다른 Connect-Code 프로세스(CLI 실행이나 다른 창)가 쓰고 있습니다. 그 실행이 끝나면 풀립니다. 방금 창을 강제로 닫았다면 최대 ${seconds}초 뒤에 풀립니다. 보낸 글은 입력칸으로 되돌렸습니다.`
          : `This session is being driven by another Connect-Code process (a CLI run or another window). It is released when that run finishes, or within ${seconds} seconds if a window was just force-closed. Your message is back in the input box.`,
      });
      /*
       * 조립된 글(첨부 본문이 펼쳐진 것)이 아니라 사용자가 친 글을 돌려준다 (독립 검토 B LOW-7). 첨부 목록은 웹뷰가 보낼 때 이미 비워 여기서 되살릴 수 없다 — 그렇게 말한다.
       */
      const attachmentsLost = typedText !== undefined && (typedText !== input || images.length > 0);
      this.post({
        type: "focusInput",
        restoreText: [typedText ?? input, ...queuedWhileAdmitting].join("\n\n"),
        // 돌려준 지시의 id — 웹뷰가 그 말풍선만 거둔다(2차 검토 N2).
        ...restoredIdsField([promptId, ...promptIdsOfItems(queuedItems)]),
        ...(attachmentsLost ? { notice: korean ? "첨부는 되돌리지 못했습니다. 보내기 전에 다시 붙여 주세요." : "Attachments could not be restored. Attach them again before sending." } : {}),
      });
      // 드라이브 끝은 되돌림 **뒤에** 알린다 — 먼저 알리면 웹뷰가 그 말풍선을 "실행되지 않음" 으로 정리한 뒤에 되돌림이 온다(3차 검토 L1).
      this.endDriveClaim();
      return "Busy.";
    }
    // Plan 122 §5.7 (shadow): one recovery ledger for this whole drive (initial run + auto-continues).
    const driveLedger = new DriveRecoveryLedger();
    this.activeDriveLedger = driveLedger;
    this.activeDriveSessionId = undefined;
    try {
      const result = await this.runPromptLoop(input, model, images, promptId ? [promptId] : []);
      return this._leaseLostError ? "Lease lost — run aborted." : result;
    } finally {
      // 드라이브가 끝났다 — 실행 표시를 끈다(드라이브 동안은 실행 사이에도 켜 둔다, `postQueue`).
      this.endDriveClaim();
      // Auto-continues are tracked as a field across the loop; fold them in before emitting.
      driveLedger.record("continuations", this._autoContinueCount);
      const driveBreakdown = driveLedger.breakdown();
      if (driveBreakdown && this.activeDriveSessionId) {
        // GUI_Plan 46 S4: the enabled/level gate lives in `createRunExecutionLog`, so this call site
        // no longer decides on its own whether logging is on — `undefined` means it is off.
        void createRunExecutionLog(this.settings, this.workspaceRoot())
          ?.record({ kind: "drive-recovery", sessionId: this.activeDriveSessionId, status: "shadow", summary: driveBreakdown })
          .catch(() => undefined);
      }
      this.activeDriveLedger = undefined;
      this.activeDriveSessionId = undefined;
      await admission.release();
      // 첫 질문이 자동 제목이 되거나 `/rename` 이 이름을 바꿨을 수 있다 — 뷰 머리글을 맞춘다(표시만, 실패 무시).
      void this.refreshViewTitle();
    }
  }

  /** 이 드라이브의 전경 입장(lease) 조정자. 세션 파일의 실제 경로로 키를 잡는다. */
  private async createDriveAdmission(): Promise<RunAdmissionCoordinator> {
    return new RunAdmissionCoordinator(
      // Resolve the selector to the real session file (parity with CLI, which reads sessionStore.path
      // only AFTER loadOrCreate). The bare `.path` getter returns defaultSessionPath() while a
      // selector is unresolved, which would key the lease to a different file than the CLI's.
      await new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey()).resolvePath(),
      VSIX_HOST_INSTANCE_ID,
      createId("drive"),
      undefined,
      undefined,
      (error) => {
        this._leaseLostError = error;
        this.post({ type: "error", message: `Foreground run lease lost (${error.reason}): ${error.message}. Aborting this run.` });
        // QA1029 VSCODE-BUG-002 (T1 인계): 사유를 실어 중단한다 — 없으면 엔진이 임대 상실을 user_cancelled 로 보고한다.
        this.controller.abort(error);
      },
    );
  }

  /** 드라이브 차지를 푼다 — 웹뷰의 실행 표시도 끈다(드라이브 동안은 `postQueue` 가 켜 둔다). */
  private endDriveClaim(): void {
    this._isLooping = false;
    this.postQueue();
  }

  private _autoContinueCount = 0;
  private _isLooping = false;
  /** 지금 턴이 `streamStart` 를 냈다 — 던졌을 때 그 지시가 시작도 못 한 것인지 가른다(2차 검토 N1). */
  private turnStreamStarted = false;
  // Plan 123 F-03: set by the active drive's RunAdmissionCoordinator when the foreground lease is
  // provably lost mid-run (renew failed/reassigned) — checked by runPromptLoop's loops so the drive
  // stops instead of continuing once a different host may already be driving this session.
  private _leaseLostError?: LeaseLostError;
  // Plan 122 §5.7 (shadow): the current drive's recovery ledger + the session id to attribute its
  // breakdown to, set for the lifetime of one runChatInput drive.
  private activeDriveLedger?: DriveRecoveryLedger;
  private activeDriveSessionId?: string;
  private _lastContinuationHints?: string[];
  private _lastContinuation?: RuntimeContinuation;

  // BUG-001: 슬래시 `kind:"run"` 으로 방금 대기열 맨 앞에 넣은 프롬프트 — `runSinglePrompt` 가 이것을 슬래시로 다시 처리하지 않는다.
  private pendingLiteralRunPrompt?: string;
  // BUG-013: 이 드라이브에서 사용자가 Stop · /cancel · pause 를 눌렀다. 대기열을 자동으로 돌리지 않는다.
  private _userStopRequested = false;
  // 독립 검토 B LOW-3: Stop 을 누른 순간 대기열에 있던 항목. 그 뒤에 친 글은 "멈추고 바로 다시 지시" 라서 실행한다.
  private _queuedAtStop = new Set<string>();
  // BUG-015: 지금 도는 대화와 슬래시 실행 이름 — 실행 중에 답하는 읽기 명령과 pause 가 본다. 실행 사이에는 직전 값이다(`_isLooping` 동안만 쓴다).
  private activeRunSession?: SessionRecord;
  private activeSlashDrive?: string;

  /** 사용자의 중지 (BUG-013). 실행 중일 때만 표시한다 — 다음 드라이브는 `runPromptLoop` 첫머리에서 지운다. */
  private requestUserStop(reason: string): void {
    if (this.controller.isRunning() || this._isLooping) {
      this._userStopRequested = true;
      this._queuedAtStop = new Set(this.controller.queue.list().map((item) => item.id));
    }
    this.controller.abort();
    this.releasePendingWaiters(reason);
  }

  /**
   * 엔진 시작 전 구간(드라이브는 돌지만 `startRun` 전)에 받은 멈춤을 방금 연 실행에 건다 (1.8.3 회귀 R183-07).
   * 그 구간의 `controller.abort()` 는 끊을 실행이 아직 없어 아무 일도 하지 않았고, 첫 지시가 끝까지 돌았다. 멈춤 표시는 드라이브를 차지할 때
   * (`runChatInput`, 입장 전)와 Stop 뒤에 친 글(`returnQueuedPromptsToInput`)만 지우므로, 여기서 참이면 이 드라이브의 멈춤이다.
   */
  private applyStopRequestedBeforeStart(): void {
    if (this._userStopRequested) this.controller.abort();
  }

  /** 대기 중이던 글을 잃지 않게 입력칸으로 되돌린다 (BUG-013). 체계가 넣은 항목(재개 · `kind:"run"` 연쇄)은 사람의 글이 아니라 버린다. */
  private returnQueuedPromptsToInput(): void {
    const items = this.controller.queue.list();
    const typedItems = items.filter((item) => !item.skipKeywordGate && this._queuedAtStop.has(item.id));
    const typed = typedItems.map((item) => item.text);
    const later = items.filter((item) => !item.skipKeywordGate && !this._queuedAtStop.has(item.id));
    this.controller.queue.clear();
    for (const item of later) this.controller.queue.enqueue(item.text, item.mode, item.model, false, promptClientIdsOf(item));
    // Stop 뒤에 친 글이 있으면 이 드라이브가 그것을 실행한다 — Stop 의 표시는 여기까지다.
    if (later.length > 0) this._userStopRequested = false;
    this.postQueue();
    if (typed.length === 0) return;
    const notice = hostLanguage(this.settings.language) === "ko"
      ? `실행을 멈췄습니다. 대기 중이던 글 ${typed.length}개는 실행하지 않고 입력칸으로 되돌렸습니다.`
      : `Stopped. ${typed.length} queued message(s) were not run and are back in the input box.`;
    // 돌려준 지시의 id 도 싣는다 — 웹뷰가 글자가 아니라 id 로 그 말풍선만 거둔다(2차 검토 N2: 같은 글 · 부분 문자열인 다른 말풍선을 거뒀다).
    this.post({ type: "focusInput", restoreText: typed.join("\n\n"), ...restoredIdsField(promptIdsOfItems(typedItems)), notice });
  }

  /**
   * 시작하지 못한 지시를 입력칸으로 돌려준다 (2차 검토 N1). 대기열에서 꺼낸 지시의 실행이 `streamStart` 전에 던지면(대화 파일 잠김 ·
   * 런타임을 만들지 못함) 그 id 는 다시 오지 않아, 웹뷰의 말풍선이 영영 "대기 중" 으로 남고 글도 사라졌다. 멈춤의 되돌림(BUG-013)과 같은 길이다.
   */
  private returnFailedPromptsToInput(items: Array<{ text: string; clientId?: string; clientIds?: string[] }>): void {
    if (items.length === 0) return;
    const notice = hostLanguage(this.settings.language) === "ko"
      ? `대기 중이던 글 ${items.length}개를 시작하지 못해 입력칸으로 되돌렸습니다.`
      : `${items.length} queued message(s) could not start and are back in the input box.`;
    this.post({ type: "focusInput", restoreText: items.map((item) => item.text).join("\n\n"), ...restoredIdsField(promptIdsOfItems(items)), notice });
  }

  /**
   * 실행 중에도 바로 듣는 명령 (2026-11-04 QA BUG-015). 대기열로 보내면 계획이 멈춘 듯 보일 때 상태를 볼 수 없고(계획 카드는 "/plan-execute status 로 보라" 고 한다), `pause` 는 끝난 뒤에야 돌아 뜻이 없다.
   * 읽기 명령만 슬래시로 돌린다 — 도는 실행의 상태를 쓰지 않는다. `pause` 는 Stop 과 같은 길이다: 중단된 계획 · 목표는 재개할 수 있는 `paused` 로 남는다. 그 실행을 몰고 있지 않으면(일반 대화 중) 종전처럼 대기열이다.
   */
  private async answerWhileRunning(input: string): Promise<string | undefined> {
    const pause = /^\s*\/(plan-execute|goal)\s+pause\s*$/i.exec(input);
    if (pause) {
      const target = pause[1]!.toLowerCase();
      const owners = target === "goal" ? ["goal", "ralph", "autopilot"] : ["plan-execute", "autopilot"];
      if (!this.activeSlashDrive || !owners.includes(this.activeSlashDrive)) return undefined;
      this.requestUserStop("run paused");
      const text = hostLanguage(this.settings.language) === "ko"
        ? `멈춤을 요청했습니다. 현재 단계를 중단합니다. 이어서 하려면 /${target} resume`
        : `Pause requested: stopping the current step. Continue with /${target} resume.`;
      this.post({ type: "slashResult", keepSending: true, result: { kind: "text", text } });
      return "Pause requested.";
    }
    const session = this.activeRunSession;
    if (!session || !/^\s*\/(?:status|plan-execute\s+status|goal\s+status)\s*$/i.test(input)) return undefined;
    const workspaceRoot = this.workspaceRoot();
    // `keepSending`: 실행은 계속 돈다 — 웹뷰가 입력 상태를 끝난 것으로 바꾸지 않게 한다. 읽기 실패도 같은 카드다(`error` 메시지는 입력 상태를 끝낸다).
    try {
      const statePaths = await this.workspaceStatePaths(workspaceRoot);
      const slash = await createDefaultSlashCommandRegistry().execute(input, {
        settings: this.settings,
        session,
        sessions: new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey()),
        goalStore: new GoalStore(statePaths.goals),
        planStore: new PlanStore(statePaths.plans),
        workflowStore: new WorkflowStore(workspaceRoot),
        trustStore: new TrustStore(),
        version: CONNECT_CODE_VERSION,
        workspaceExplicit: this.hasWorkspaceFolder(),
        contextStoreHost: this.contextStoreHostInfo(),
        displayLanguage: hostLanguage(this.settings.language) === "ko" ? "ko" : "en", // 4차 QA Q4-21
      });
      if (!slash) return undefined;
      this.post({ type: "slashResult", keepSending: true, result: slash.kind === "error" ? { kind: "error", message: slash.message } : { kind: "text", text: slashText(slash) } });
    } catch (error) {
      this.post({ type: "slashResult", keepSending: true, result: { kind: "error", message: errorMessage(error) } });
    }
    return "Answered.";
  }

  private async runPromptLoop(
    initial: string,
    model?: string,
    initialImages: ImageAttachment[] = [],
    /** 첫 실행이 처리하는 화면 지시의 id (R183-07 검토 후속). 대기열에서 꺼낸 실행은 그 항목들의 id, 체계가 시작한 실행은 빈 배열이다. */
    initialPromptIds: string[] = [],
  ): Promise<string> {
    const workspaceRoot = this.workspaceRoot();
    const completionBaseline = await captureCompletionBaseline(this.settings.completionVerification, workspaceRoot).catch(() => undefined);
    let nextText: string | undefined = initial;
    let nextModel: string | undefined = model;
    let nextContinuation: RuntimeContinuation | undefined;
    let nextRegeneratable = true;
    // Plan 102 (F-3): true when nextText is system-generated (queued kind:"run" continuation, a
    // recovery/continuation hint) rather than the user's own typed text — see runSinglePrompt.
    let nextSkipKeywordGate = false;
    /*
     * 그림은 **첫 턴에만** 실린다 (GUI_Plan 52 D-5). 대기열·자동 이어쓰기로 뒤따라오는 턴은
     * 사용자가 그림을 다시 붙인 것이 아니고, 매 턴 다시 실으면 비용이 턴 수에 비례해 늘다.
     */
    let nextImages = initialImages;
    // 다음 실행이 처리하는 화면 지시의 id — `streamStart.promptIds`. 대기열에서 꺼낼 때만 채우고, 그 밖의 실행(자동 이어가기 · 회복 · 검증 재시도)은 빈 배열이다.
    let nextPromptIds = initialPromptIds;
    const promptIdsOf = (batch: { items: Array<{ clientId?: string; clientIds?: string[] }> }): string[] => promptIdsOfItems(batch.items);
    // 다음 실행이 대기열에서 꺼낸 사람의 지시 — 그 실행이 시작도 못 하고 던지면 입력칸으로 돌려준다(2차 검토 N1).
    let nextQueuedItems: Array<{ text: string; clientId?: string; clientIds?: string[] }> = [];
    const userItemsOf = (batch: { items: Array<{ text: string; clientId?: string; clientIds?: string[]; skipKeywordGate?: boolean }> }) => batch.items.filter((item) => !item.skipKeywordGate);
    let lastText = "";
    let previousAutoText = "";
    let recoveryAttempts = 0;
    let completionVerificationRetries = 0;
    const seenContinuationAttempts = new Map<string, number>();
    this._autoContinueCount = 0;
    this._lastContinuationHints = undefined;
    this._lastRunSucceeded = false;
    // 멈춤 표시(`_userStopRequested`)는 여기서 지우지 않는다 — 드라이브를 차지할 때(`runChatInput`) 지운다. 여기서 지우면 입장 중의 멈춤이 사라진다(R183-07 검토 OQ-1).
    this.unansweredCards = 0; // 새 실행은 무응답 횟수를 처음부터 센다.
    this.clearLastContinuation();
    while (nextText && !this._leaseLostError) {
      const turnPromptIds = nextPromptIds;
      nextPromptIds = [];
      const turnQueuedItems = nextQueuedItems;
      nextQueuedItems = [];
      this.turnStreamStarted = false;
      try {
        lastText = await this.runSinglePrompt(nextText, nextModel, nextContinuation, nextRegeneratable, nextSkipKeywordGate, nextImages, turnPromptIds);
        nextImages = [];
      } catch (error) {
        // 대기열에서 꺼낸 지시가 시작도 못 했다 — 그 글을 id 와 함께 입력칸으로(N1). 시작한 뒤 던졌으면 실행된 지시다.
        if (!this.turnStreamStarted) this.returnFailedPromptsToInput(turnQueuedItems);
        if (this._userStopRequested) this.returnQueuedPromptsToInput();
        // If runSinglePrompt throws (e.g. provider misconfiguration), drain the queue
        // and surface the error as a text response so queued prompts are not silently lost.
        const drained2 = drainQueuedPromptBatch(this.controller.queue);
        if (drained2) {
          // There are more prompts waiting — log the error and continue with the next one.
          this.post({ type: "error", message: error instanceof Error ? error.message : String(error) });
          nextText = drained2.text;
          nextPromptIds = promptIdsOf(drained2);
          nextQueuedItems = userItemsOf(drained2);
          nextModel = drained2.model;
          nextContinuation = undefined;
          nextRegeneratable = true;
          nextSkipKeywordGate = drained2.skipKeywordGate;
          seenContinuationAttempts.clear();
          this._autoContinueCount = 0;
          this._lastContinuationHints = undefined;
          this._lastContinuation = undefined;
          this._lastRunSucceeded = false;
          this.postQueue();
          continue;
        }
        throw error;
      }
      // 사용자가 멈췄다 — 대기열을 묻지 않고 실행하지 않는다 (2026-11-04 QA BUG-013). 실행이 스스로 끝난 경우는 아래 그대로다.
      if (this._userStopRequested) {
        this.returnQueuedPromptsToInput();
        if (this._userStopRequested) {
          nextText = undefined;
          break;
        }
      }
      const drained = drainQueuedPromptBatch(this.controller.queue);
      const continuationHint = this._lastContinuationHints?.[0];
      const structuredContinuation: RuntimeContinuation | undefined = this._lastContinuation;
      // No-progress guard: if an auto-continue produced the SAME final answer as the previous turn,
      // re-running with the same prompt only repeats it. Rather than hard-stopping, first nudge the
      // agent with a recovery hint (up to MAX_NO_PROGRESS_RECOVERIES times) so it can change approach
      // and recover on its own; only stop if it keeps repeating despite the nudge.
      const repeatedAnswer = this._autoContinueCount > 0 && lastText.trim().length > 0 && lastText.trim() === previousAutoText.trim();
      previousAutoText = lastText;
      if (!repeatedAnswer) recoveryAttempts = 0; // progress was made → refill the recovery budget
      if (drained) {
        nextText = drained.text;
        nextPromptIds = promptIdsOf(drained);
        nextQueuedItems = userItemsOf(drained);
        nextModel = drained.model;
        nextContinuation = undefined;
        nextRegeneratable = true;
        nextSkipKeywordGate = drained.skipKeywordGate;
        seenContinuationAttempts.clear();
        this._autoContinueCount = 0;
        this._lastContinuationHints = undefined;
        this._lastContinuation = undefined;
        previousAutoText = "";
        recoveryAttempts = 0;
        completionVerificationRetries = 0;
      } else if (
        repeatedAnswer &&
        this.settings.runtime.autoContinueUntilComplete &&
        recoveryAttempts < MAX_NO_PROGRESS_RECOVERIES &&
        this._autoContinueCount < this.settings.runtime.maxAutoContinues
      ) {
        // No progress → inject an escalating recovery hint (different each attempt) so the agent
        // breaks out of the repetition itself.
        nextText = noProgressRecoveryHint(recoveryAttempts);
        recoveryAttempts += 1;
        this._autoContinueCount += 1;
        nextContinuation = undefined;
        nextRegeneratable = false;
        nextSkipKeywordGate = true;
        this._lastContinuation = undefined;
        this._lastContinuationHints = undefined;
        nextModel = nextModel ?? model;
      } else if (repeatedAnswer) {
        // Still repeating after the recovery nudges (or auto-continue budget exhausted) → stop.
        nextText = undefined;
      } else if (
        structuredContinuation &&
        this.settings.runtime.autoContinueUntilComplete &&
        this._autoContinueCount < this.settings.runtime.maxAutoContinues &&
        acceptRuntimeContinuation(structuredContinuation, seenContinuationAttempts)
      ) {
        this._autoContinueCount += 1;
        nextText = structuredContinuation.prompt;
        nextContinuation = structuredContinuation;
        nextRegeneratable = false;
        nextSkipKeywordGate = true;
        this._lastContinuation = undefined;
        this._lastContinuationHints = undefined;
        nextModel = nextModel ?? model;
      } else if (
        !structuredContinuation &&
        continuationHint &&
        this.settings.runtime.autoContinueUntilComplete &&
        this._autoContinueCount < this.settings.runtime.maxAutoContinues
      ) {
        // Stop hooks (TodoContinuation, EmptyResponseRecovery) produced a specific hint —
        // use it as the next prompt instead of the generic "Continue" fallback.
        this._autoContinueCount += 1;
        nextText = continuationHint;
        nextContinuation = undefined;
        nextRegeneratable = false;
        nextSkipKeywordGate = true;
        this._lastContinuationHints = undefined;
        nextModel = nextModel ?? model;
      } else if (
        !structuredContinuation &&
        this._lastRunStopReason &&
        this.settings.runtime.autoContinueUntilComplete &&
        isAutoContinuable(this._lastRunStopReason) &&
        this._autoContinueCount < this.settings.runtime.maxAutoContinues
      ) {
        this._autoContinueCount += 1;
        nextText = "Continue from the previous incomplete run.";
        nextContinuation = undefined;
        nextRegeneratable = false;
        nextSkipKeywordGate = true;
        // Preserve the model selected for the interrupted/incomplete chain.
        nextModel = nextModel ?? model;
      } else if (this._lastRunSucceeded) {
        // Plan 117 F-04: wrap the post-run verifier in a start/finishRun pair so a webview Stop
        // (cancelRun → controller.abort()) interrupts the verifier command immediately instead of
        // letting it run its full timeout, mirroring the Goal/Plan loops.
        const verifierAbort = this.controller.startRun();
        let completion: CompletionVerificationResult;
        try {
          completion = await runConfiguredCompletionVerifier(this.settings.completionVerification, workspaceRoot, completionBaseline, 4000, verifierAbort);
        } finally {
          this.controller.finishRun();
        }
        if (
          completion.configured &&
          !completion.ok &&
          this.settings.runtime.autoContinueUntilComplete &&
          completionVerificationRetries < this.settings.completionVerification.maxVerificationRetries
        ) {
          completionVerificationRetries += 1;
          // Plan 123 F-05: record the completion-verification retry under its own counter (parity with
          // CliHarness), distinct from plan-phase retries.
          this.activeDriveLedger?.record("verificationRetries");
          nextText = completionVerificationRecoveryPrompt(completion.command, completion.output);
          nextContinuation = undefined;
          nextRegeneratable = false;
          nextSkipKeywordGate = true;
          this._lastContinuation = undefined;
          this._lastContinuationHints = undefined;
          nextModel = nextModel ?? model;
        } else {
          if (completion.configured && !completion.ok && !verifierAbort.aborted) {
            this.post({ type: "error", message: `Completion verification failed: ${completion.command}\n${completion.output}` });
          }
          nextText = undefined;
        }
      } else {
        nextText = undefined;
      }
      this.postQueue();
    }
    // Plan 123 F-04: do NOT reset _autoContinueCount here — runChatInput's `finally` reads it right
    // after this returns to fold it into the drive ledger (`driveLedger.record("continuations", ...)`),
    // so zeroing it here made that count always 0. The next runPromptLoop call already re-zeroes it
    // at entry, which is the correct place for a fresh drive to start from.
    this._lastContinuationHints = undefined;
    this._lastContinuation = undefined;
    this._lastRunSucceeded = false;
    return lastText;
  }

  private async runSinglePrompt(
    input: string,
    model?: string,
    continuation?: RuntimeContinuation,
    regeneratable = false,
    // Plan 102 (F-3): true when `input` is system-generated (queued kind:"run" continuation,
    // recovery/continuation hint) rather than the user's own typed text — see runPromptLoop.
    skipKeywordGate = false,
    /** 이 턴에만 실리는 이미지 참조 (GUI_Plan 52 B-4). 경로뿐, 바이트는 없다. */
    images: ImageAttachment[] = [],
    /** 이 턴이 처리하는 화면 지시의 id — `streamStart.promptIds` 로 돌려준다. 빈 배열은 체계가 시작한 턴 (R183-07 검토 후속). */
    promptIds: string[] = [],
  ): Promise<string> {
    const workspaceRoot = this.workspaceRoot();
    // Plan 118 F-10: wait for the startup stale-reconciliation barrier to settle BEFORE this run creates
    // any records, so a late reconcileStaleRunning pass can never demote this fresh run's "running" plan/
    // goal. Resolves immediately after the first run (the barrier is a resolved promise thereafter).
    await this.startupReconciliation.catch(() => undefined);
    // 1.8.0 S3b: 사이드바를 거치지 않은 첫 실행(명령 팔레트 · 시험 하네스)에서도 이주가 store 보다 먼저다. 이미 끝났으면 메모된 결과다.
    const statePaths = await this.workspaceStatePaths(workspaceRoot);
    // Plan 110/111 (B-2): captured before the run starts so the post-run compile trigger below can
    // include this session's OLDER pending raw (unlike excludeSessionId, which blocked the whole
    // session) while still excluding the note THIS run's own turn is about to capture — that exclusion
    // is what actually prevents the self-reinforcement/parrot loop (Plan 105 F-3), not the session id.
    const runStartedAt = new Date().toISOString();
    const runSettings = model ? settingsWithActiveModel(this.settings, model) : this.settings;
    const profile = activeProfile(runSettings);
    const sessionStore = new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey());
    // Load session before starting any run so stream lifecycle errors surface cleanly.
    // If this throws (e.g. file permission error), no stream has started yet so nothing needs cleanup.
    let session: SessionRecord;
    try {
      session = await sessionStore.loadOrCreate(workspaceRoot, profile.id, runSettings.mode);
    } catch (error) {
      // 4차 QA 검토 M1: 대화 파일을 읽을 수 없는 이유(잠금 · 권한)를 화면 언어로 말한다.
      if (error instanceof SessionFileBlockedError) throw new Error(error.localized[hostLanguage(this.settings.language) === "ko" ? "ko" : "en"]);
      throw error;
    }
    this.announceSessionRecovery(sessionStore); // QA 2026-10-22, V-BUG-010
    // 4차 QA 검토 M2: 홈 아래 대화 폴더를 쓸 수 없어 휘발성 자리를 쓰는 동안은 실행마다 알린다(사용자 결정: 휘발 + 경고).
    // 통합 검토: VS Code 는 창(프로세스)마다 한 번만 알린다 — 보낼 때마다 뜨면 소음이다. 그 뒤로는 `/storage` · doctor 가 보인다.
    const volatileSession = this.volatileSessionAnnounced ? undefined : sessionStore.takeVolatileNotice();
    if (volatileSession) this.volatileSessionAnnounced = true;
    if (volatileSession) void Promise.resolve(vscode.window.showWarningMessage(`Connect Code: ${volatileSession[hostLanguage(this.settings.language) === "ko" ? "ko" : "en"]}`)).catch(() => undefined);
    this.activeRunSession = session;
    // Plan 172 §8.3: 세션 적재 직후 압축 블록 조정(블록 모드가 아니면 아무것도 열지 · 쓰지 않는다 — D-14).
    const compressionHandle = contextStoreHandleFor({ settings: runSettings, workspaceRoot, workspaceExplicit: this.hasWorkspaceFolder(), contextStoreHost: this.contextStoreHostInfo() });
    await reconcileCompressionAfterLoad(compressionHandle, runSettings, session, sessionStore.path);
    await runSessionLifecycle(workspaceRoot, runSettings, "sessionStart", session.id); // Plan 55 §6
    // Plan 88 (W-2): no Second Brain wikify catch-up HERE — a batch fired at run start queues its
    // (up to 20 × 60s) LLM calls ahead of the interactive run's first request on a serial local
    // model server, delaying the run the user just started. The post-run trigger below (Plan 85
    // W-1) already catches up on anything left pending, including notes from prior activations.
    // 4차 QA Q4-03~05: 설정값은 데이터 폴더 기준 상대 경로로만 쓴다(이주 · doctor 와 같은 판정). 잘못된 값이면 기본값으로 물러나고 한 번 알린다.
    const memoryLog = memoryLogFile(workspaceRoot, runSettings.memory.longTerm.path);
    const memoryWarning = memoryLogPathWarning(memoryLog);
    if (memoryWarning && takeMemoryLogPathWarning(memoryLog)) {
      void Promise.resolve(vscode.window.showWarningMessage(`Connect Code: ${memoryWarning[hostLanguage(this.settings.language) === "ko" ? "ko" : "en"]}`)).catch(() => undefined);
    }
    const recorder = new MemoryRecorder(memoryLog.file, { workspaceRoot });
    const handle = recorder.createHandle({
      profileLabel: profile.label,
      engine: profile.engine,
      model: profile.model,
      mode: runSettings.mode,
      permissionMode: runSettings.permissions.defaultMode,
      prompt: input,
      sessionId: session.id,
    });
    const undoStore = new RunUndoStore(statePaths.undo);
    const undoManager = new RunUndoManager(workspaceRoot, undoStore, this.settings.undo);
    // Plan 59: real-time workflow card push — onUpdate fires on every save() in WorkflowStore.
    const wfStore = new WorkflowStore(workspaceRoot, (record) => {
      try {
        this.post({ type: "workflow", workflows: [SidebarChatProvider.mapWorkflowRecord(record)] });
      } catch {
        // Informational; never block the run.
      }
    });
    const registry = createDefaultSlashCommandRegistry();
    // Route both slash commands (/foo) and magic keywords (autopilot:/ralph:) through the slash
    // branch — registry.execute() handles both, but the gate must also recognize the keyword form
    // (registry.parse only matches '/...'), otherwise the keyword falls through to a plain prompt.
    // Plan 101 (F-1): unregistered workflow-keyword shapes (ultracode: …) must also enter this branch
    // so execute() can surface the explicit error instead of the input becoming a narrated chat run.
    // Plan 102 (F-3): but not for skipKeywordGate inputs — a system-generated continuation (skill/
    // compat-command body fed back via kind:"run", a recovery hint) is not user input, and treating a
    // body that happens to open with "ultrathink: ..." as an unregistered-keyword error would silently
    // drop the whole continuation (see the `if (!slash) return "";` below).
    /*
     * 슬래시가 돌려준 `kind:"run"` 은 모델에게 보낼 프롬프트다 — 다시 슬래시로 처리하지 않는다 (2026-11-04 QA BUG-001). `/ponytail-audit` 은 같은 글을 돌려주므로
     * (런타임이 그 글을 보고 지침을 붙인다) 종전에는 모델을 한 번도 부르지 않고 대기열을 끝없이 돌며 카드를 쌓아 웹뷰가 멈췄다. 표시는 글이 같은 그 항목에만 듣는다 —
     * 체계가 넣는 `/plan-execute resume` 재주입은 그대로 슬래시다.
     */
    const literalRunPrompt = skipKeywordGate && this.pendingLiteralRunPrompt === input;
    if (literalRunPrompt) this.pendingLiteralRunPrompt = undefined;
    if (!literalRunPrompt && (registry.parse(input) || parseMagicKeyword(input) || (!skipKeywordGate && detectUnregisteredWorkflowKeyword(input)))) {
      const slashTrustStore = new TrustStore();
      const abortSignal = this.controller.startRun();
      this.applyStopRequestedBeforeStart();
      this.activeTrustStore = slashTrustStore;
      this.activeWorkspaceRoot = workspaceRoot;
      this.activeToolUses.clear();
      this.post({ type: "streamStart", promptIds });
      this.turnStreamStarted = true;
      this.postQueue();
      // Plan 122 RC-11: persist the slash/Autopilot branch's internal provider/tool/permission events
      // to the execution log too (the chat branch below already does). workflowProgressEmitter forwards
      // every event to this outer emit, so one tap here captures the whole Autopilot pipeline.
      // GUI_Plan 46 S4: shared gate so all three hosts record at the same level.
      const slashExecLog = createRunExecutionLog(runSettings, workspaceRoot);
      // Plan 122 §5.4/§5.8 (shadow): measure THIS Autopilot drive's provider-request overlap from a
      // clean slate. The RuntimeController busy guard (RC-04) ensures no other foreground drive runs
      // concurrently in this process, so resetting here attributes the measurement to this run.
      if (slashExecLog) sharedProviderRequestCoordinator.reset();
      // `/undo` · `/redo` 가 세션을 실제로 되감았는지 가르는 기준과 그 체크포인트 (QA 2026-10-22, V-BUG-004) — `undoRewindMessage`.
      const messagesBeforeSlash = session.messages;
      let undoRewind: { action: "undo" | "redo"; checkpointId: string } | undefined;
      // 슬래시로 도는 실행도 일반 실행처럼 한 체크포인트다 (2026-11-04 QA BUG-002). 바뀐 것이 없으면(`status` 등) `commit` 이 버린다.
      const undoTracker = slashDrivesAgentRun(registry, input) ? await undoManager.startPrompt(input, session, runSettings.mode, profile.id).catch(() => undefined) : undefined;
      this.activeSlashDrive = (registry.parse(input) ?? parseMagicKeyword(input))?.name;
      try {
        const slash = await registry.execute(
          input,
          {
            settings: runSettings,
            session,
            sessions: sessionStore,
            // Scope goal/plan stores to the active workspace so multiple workspaces in one
            // VS Code window do not share goals.json/plans.json through the home fallback.
            goalStore: new GoalStore(statePaths.goals),
            planStore: new PlanStore(statePaths.plans),
            workflowStore: wfStore,
            undoStore,
            undoManager,
            trustStore: slashTrustStore,
            secrets: this.secrets,
            version: CONNECT_CODE_VERSION,
            prompter: this.createPermissionPrompter(),
            questionHandler: { askUserQuestion: (prompt) => this.askUserQuestion(prompt) },
            abortSignal,
            // Plan 123 F-05: the active drive's shadow ledger so /plan-execute phase retries and router
            // failovers are attributed (host parity with CLI).
            driveLedger: this.activeDriveLedger,
            cliPath: vscode.Uri.joinPath(this.context.extensionUri, "out", "cli.js").fsPath,
            // Plan 168 §15: `/context-store` · `/compact` · 슬래시 런타임이 같은 판정으로 저장소를 연다.
            workspaceExplicit: this.hasWorkspaceFolder(),
            contextStoreHost: this.contextStoreHostInfo(),
            // 4차 QA Q4-21: 글만 돌려주는 명령(`/storage`)은 VS Code 표시 언어를 따른다.
            displayLanguage: hostLanguage(this.settings.language) === "ko" ? "ko" : "en",
            ...(undoTracker ? { mutationTracker: undoTracker } : {}),
            emit: (event) => {
              handle.event(event);
              if (event.type === "undo" && (event.action === "undo" || event.action === "redo")) undoRewind = { action: event.action, checkpointId: event.checkpointId };
              this.forwardRuntimeEvent(event);
              void slashExecLog?.recordEvent(event, session.id).catch(() => undefined);
            },
          },
          { skipUnregisteredKeywordCheck: skipKeywordGate },
        );
        if (!slash) return "";
        const text = slashText(slash);
        /*
         * /undo · /redo 가 세션을 되감았으면 화면에 알린다 — **결과 카드보다 먼저** (QA 2026-10-22, V-BUG-004).
         *
         * 예전에는 undo 계열이면 결과 카드 **뒤에** 무조건 restoreMessages · sessionRestored 를 보냈다. 그 다시 그리기가
         * 방금 보인 "Undo completed …" · 체크포인트 목록을 지우고 대화를 요약형으로 바꿨다 — 읽기 전용 `/undo list` 도 같았다
         * (첫 단어만 봤다). 이제 세션이 실제로 되감겼을 때만 보내고, 웹뷰는 그 턴만 "되돌림" 으로 표시한다.
         */
        const rewind = isUndoFamilyInput(input) ? undoRewindMessage(session, messagesBeforeSlash, undoRewind) : undefined;
        if (rewind) this.post(rewind);
        if (slash.kind === "event") {
          this.forwardRuntimeEvent(slash.event);
          // QA1029 VSCODE-R2-002: 계획 카드를 그린 슬래시는 명령과 결말 요약을 대화 파일에 남긴다 — 없으면 창을 다시 연 뒤 실행 기록이 통째로 사라졌다.
          if (await appendPlanTranscript(sessionStore, session.id, input, slash.event) && planCommandSupersedesContinue(input)) {
            // 저장본과 같이 이 창의 기억도 거둔다 — 웹뷰를 다시 그리면(postInit) 메모리의 Continue 가 먼저 쓰인다 (2026-11-03 사용자 보고).
            session.lastStopReason = undefined;
            this.activeIncompleteRunId = undefined;
            this.activeIncompleteInput = undefined;
            this.activeIncompleteHint = undefined;
          }
        } else {
          this.post({ type: "slashResult", result: slashToViewResult(slash) });
        }
        // Workflow commands (/autopilot, /cancel, ...) may have changed state — refresh the card.
        void this.postWorkflowStatus(workspaceRoot, session.id);
        // Only record a memory entry for slash results that ARE the final output (text/error).
        // "event" (goal/plan/autopilot/ralph/multi-edit) ran real multi-turn loops whose progress is
        // tracked in their own stores/events, and "run" results are fed back into the runtime below
        // (which records its own accurate memory). Recording a synthetic iterations:0 entry for those
        // would misattribute substantial autonomous work as a zero-iteration command.
        if ((slash.kind === "text" || slash.kind === "error") && runSettings.memory.enabled && runSettings.memory.longTerm.enabled) {
          await this.safeAppendMemory(
            recorder,
            handle.finish({
              runId: `run-${Date.now()}`,
              stopReason: slash.kind === "error" ? "tool_error" : "final_answer",
              success: slash.kind !== "error",
              text,
              iterations: 0,
            })
          );
        }
        // For pure-prompt slash commands (e.g. /review, /investigate, /ship opt-in), CLI feeds
        // the resolved prompt back into the runtime. Match that behavior here so VSIX users get
        // the same agent run instead of just seeing the prompt text.
        if (slash.kind === "run" && typeof slash.prompt === "string" && slash.prompt.trim()) {
          // Plan 102 (F-3): this prompt is system-generated (skill/compat-command body, multi-edit
          // resume status) — mark it so the drain path skips the Plan 101 unregistered-workflow-keyword
          // check for it. A skill body that happens to open with "ultrathink: ..." must still run.
          this.pendingLiteralRunPrompt = slash.prompt;
          this.controller.queue.enqueueFront(slash.prompt, "queue", undefined, true);
          this.postQueue();
        }
        return text;
      } finally {
        this.activeSlashDrive = undefined;
        this.announceSessionSaveRelocation(sessionStore, false); // `/undo` · 계획 기록처럼 슬래시도 저장한다
        const checkpoint = undoTracker ? await undoManager.commit(session).catch(() => undefined) : undefined;
        if (checkpoint) await journalUndoCheckpoint(compressionHandle, checkpoint);
        this.post({ type: "streamEnd", ...(checkpoint?.id ? { checkpointId: checkpoint.id } : {}) });
        this.controller.finishRun();
        this.releasePendingWaiters("slash command ended");
        this.activeTrustStore = undefined;
        this.activeWorkspaceRoot = undefined;
        this.activeToolUses.clear();
        this.postQueue();
        // Plan 122 RC-11: fire-and-forget recordEvent() writes must land before the log is read.
        await slashExecLog?.flush();
        // Plan 122 §5.8 (shadow telemetry): if this drive ever sent overlapping client requests to one
        // endpoint, record a client-observed maxObservedInFlight entry. Shadow only — no serialization.
        const laneOverlap = sharedProviderRequestCoordinator.describeOverlap();
        if (laneOverlap) await slashExecLog?.record({ kind: "provider-lane", sessionId: session.id, status: "shadow", summary: laneOverlap });
      }
    }

    const trustStore = new TrustStore();
    const planStore = new PlanStore(statePaths.plans);
    const chunks: string[] = [];
    // Multi-Agent Management Mode: activate ONLY when agents_config.json is enabled with active sub-agents.
    const amConfig = loadExistingAgentsConfig(workspaceRoot, runSettings);
    setAgentUiLanguage(hostLanguage(this.settings?.language));
    const amActive = hasActiveSubAgents(amConfig) ? amConfig : undefined;
    const amScheduler = amActive ? new HostExecutionScheduler(amActive) : undefined;
    const emitAgentStatus = (update: { agentId: string; name: string; stage: string; status: string; latencyMs?: number; message: string }) => {
      this.post({ type: "agentStatus", event: update as Record<string, unknown> });
    };
    const amAutoTool = amActive && amScheduler
      ? createCallSubAgentTool(amActive, workspaceRoot, this.secrets, amScheduler, emitAgentStatus)
      : undefined;
    // Build the runtime environment before starting the run controller so that any
    // initialization failure (provider error, missing secrets, etc.) throws before
    // streamStart is posted — keeping the stream lifecycle consistent.
    const environment = await createRuntimeEnvironment({
      settings: runSettings,
      secrets: this.secrets,
      workspaceRoot,
      session,
      trustStore,
      planStore,
      prompter: this.createPermissionPrompter(),
      questionHandler: { askUserQuestion: (prompt) => this.askUserQuestion(prompt) },
      cliPath: vscode.Uri.joinPath(this.context.extensionUri, "out", "cli.js").fsPath,
      lspAdapter: new LspVsCodeAdapter(vscode),
      // Plan 168 §5.1 · §15: `workspaceFolders` 가 비면 루트는 `process.cwd()` 폴백이다 — 저장소에는 그 폴백을 쓰지 않는다.
      workspaceExplicit: this.hasWorkspaceFolder(),
      contextStoreHost: this.contextStoreHostInfo(),
      ...(amAutoTool ? { extraTools: [amAutoTool] } : {}),
    });
    this.currentRuntime = environment.runtime;
    // Undo: open a checkpoint for this run and capture file mutations through the tool executor.
    const undoTracker = await undoManager.startPrompt(input, session, runSettings.mode, profile.id).catch(() => undefined);
    if (undoTracker) environment.toolExecutor.setMutationTracker(undoTracker);
    let undoRunId: string | undefined;
    const steeringStats = { queued: 0, injected: 0, abortedRedirect: 0 };
    const regenerationId = regeneratable ? this.rememberRegenerationRequest(input, model) : undefined;
    this.activeSteeringStats = steeringStats;
    this.activeTrustStore = trustStore;
    this.activeWorkspaceRoot = workspaceRoot;
    this.activeToolUses.clear();
    const abortSignal = this.controller.startRun((text) => environment.runtime.steer(text));
    this.applyStopRequestedBeforeStart();
    const turn: NonNullable<SidebarChatProvider["inFlightTurn"]> = { input, images, session, store: sessionStore, settled: false, baseMessages: new Set<unknown>(session.messages) };
    this.inFlightTurn = turn;
    this.post({ type: "streamStart", promptIds });
    this.turnStreamStarted = true;
    this.postQueue();
    try {
      // Plan 57: persistent execution log + continuity checkpoint (best-effort, never blocks the run).
      const execLog = createRunExecutionLog(runSettings, workspaceRoot);
      let lastTool: string | undefined;
      let lastError: string | undefined;
      const resume = this.resumeOnNextRun;
      this.resumeOnNextRun = false;
      this.lastRunSessionId = session.id;
      let effectiveInput = input;
      let amParallelPromise: Promise<SubAgentResult[]> | undefined;
      if (amActive && amScheduler) {
        emitAgentStatus({
          agentId: amActive.main_agent.id,
          name: amActive.main_agent.name,
          stage: "ORCHESTRATE",
          status: "running",
          message: "오케스트레이터 실행 시작",
        });
        const preResults = await runStageSubAgents(
          "PRE_PROCESS",
          amActive,
          input,
          "",
          undefined,
          workspaceRoot,
          this.secrets,
          amScheduler,
          emitAgentStatus,
          abortSignal,
        );
        if (preResults.length > 0) {
          const blocks: string[] = [];
          for (const r of preResults) {
            if (r.ok && r.output.trim()) {
              blocks.push(`### [PRE_PROCESS] ${r.name} (${r.agent_id})\n${r.output.trim()}`);
            } else if (!r.ok) {
              blocks.push(
                r.fallback_used
                  ? `### [PRE_PROCESS Fallback] ${r.name} (${r.agent_id}): 실패(${r.error ?? "error"}) — 메인 에이전트가 직접 처리하세요.`
                  : `### [PRE_PROCESS Error] ${r.name} (${r.agent_id}): ${r.error ?? "error"}`,
              );
            }
          }
          if (blocks.length > 0) {
            effectiveInput = `${input}\n\n[Sub-Agent Pre-Process Results]\n${blocks.join("\n\n")}`;
          }
        }
        if (amActive.sub_agents.some((s) => s.execution_mode === "ALWAYS_ON" && s.execution_stage === "PARALLEL")) {
          amParallelPromise = runStageSubAgents(
            "PARALLEL",
            amActive,
            input,
            "",
            undefined,
            workspaceRoot,
            this.secrets,
            amScheduler,
            emitAgentStatus,
            abortSignal,
          ).catch(() => []);
        }
      }
      const summary = await environment.runtime.run({ prompt: effectiveInput, promptImages: images.length > 0 ? images : undefined, sessionId: session.id, abortSignal, model, continuation, ...(resume ? { resume: true } : {}) }, (event) => {
        this.controller.currentRunId = event.runId;
        handle.event(event);
        if (event.type === "text-delta") chunks.push(event.text);
        if (event.type === "error") chunks.push(`\nError: ${event.message}`);
        if (event.type === "tool-call" || event.type === "tool-result") lastTool = event.name;
        if (event.type === "tool-error" || event.type === "error") lastError = event.message;
        void execLog?.recordEvent(event, session.id).catch(() => undefined);
        this.forwardRuntimeEvent(event);
      });
      let finalAnswerText = summary.text;
      if (amActive && amScheduler) {
        const extraSections: string[] = [];
        if (amParallelPromise) {
          const parResults = await amParallelPromise;
          for (const r of parResults) {
            if (r.ok && r.output.trim()) {
              extraSections.push(`### [병렬 서브 에이전트: ${r.name}]\n${r.output.trim()}`);
            }
          }
        }
        const postResults = await runStageSubAgents(
          "POST_PROCESS",
          amActive,
          input,
          "",
          finalAnswerText,
          workspaceRoot,
          this.secrets,
          amScheduler,
          emitAgentStatus,
          abortSignal,
        );
        for (const r of postResults) {
          if (r.ok && r.output.trim()) {
            extraSections.push(`### [후처리 검증: ${r.name}]\n${r.output.trim()}`);
          }
        }
        if (extraSections.length > 0) {
          const suffix = `\n\n---\n${extraSections.join("\n\n")}`;
          chunks.push(suffix);
          finalAnswerText += suffix;
          this.post({ type: "streamChunk", value: suffix });
        }
        emitAgentStatus({
          agentId: amActive.main_agent.id,
          name: amActive.main_agent.name,
          stage: "ORCHESTRATE",
          status: "done",
          message: "오케스트레이션 완료",
        });
      }
      this.post({ type: "finalAnswer", value: finalAnswerText });
      // Plan 122 §5.7 (shadow): fold this run into the drive ledger (breakdown emitted at drive end).
      if (this.activeDriveLedger) {
        recordDriveRun(this.activeDriveLedger, summary);
        this.activeDriveSessionId = session.id;
      }
      void execLog?.writeLastRun({ runId: summary.runId, sessionId: session.id, promptSummary: input.slice(0, 200), stopReason: summary.stopReason, lastTool, lastError, finishedAt: new Date().toISOString() }).catch(() => undefined);
      void this.postWorkflowStatus(workspaceRoot, session.id);
      // Plan 107 (F-1): a normal (non-slash) turn can call plan_decompose directly — if it created a
      // plan but nothing drove it (no /plan-execute involved), the record sits "running" forever with
      // nothing executing. Auto-inject a resume so it is not silently orphaned.
      if (findUndrivenRunningPlan(await planStore.list(), session.id)) {
        this.controller.queue.enqueueFront("/plan-execute resume", "queue", undefined, true);
        this.postQueue();
      }
      // Plan 107 (F-3): if this turn was a multi-edit start turn that launched no tasks, either
      // re-inject a forced-tool retry once or the plan is already marked failed.
      const multiEditRetryPrompt = await checkMultiEditStartNoOp(
        new MultiEditStore(statePaths.multiEdit),
        session.id,
        runSettings.multiEdit,
      );
      if (multiEditRetryPrompt) {
        this.controller.queue.enqueueFront(multiEditRetryPrompt, "queue", undefined, true);
        this.postQueue();
      }
      /*
       * 끝나지 못한 실행은 대화에 경계를 남긴다 (2026-11-04 QA BUG-014) — 없으면 그 요청이 다음 메시지와 합쳐져 모델로 간다. 자동 이어가기가 곧바로 돌 때는 남기지 않는다(이어가기가 그 실행을 잇는다).
       * Continue 는 사용자의 "다시 요구" 다. 표식은 그 글 앞에 놓이고 Continue 문구는 그대로다.
       */
      const autoContinues = this.settings.runtime.autoContinueUntilComplete
        && this._autoContinueCount < this.settings.runtime.maxAutoContinues
        && (Boolean(summary.continuation) || (summary.continuationHints?.length ?? 0) > 0 || isAutoContinuable(summary.stopReason));
      if (!summary.success && !autoContinues) {
        const cancelled = summary.stopReason === "aborted";
        appendRunInterruptionMarker(session, { cancelled, redirected: cancelled && steeringStats.abortedRedirect > 0, reason: describeRunStop(summary.stopReason, { maxIterations: runSettings.runtime.maxIterations, cause: lastError })?.message ?? lastError });
        /*
         * 제공자 오류는 화면 언어의 원인 · 다음 행동을 원문(`cause`)과 함께 낸다 — VS2022 렌더러(`WebviewRenderer.summary`)와 같은 메시지 (1.8.3 회귀 R183-01).
         * 웹뷰가 이 실행의 제공자 실패 카드를 이 안내로 바꾸고 원문은 접힌 "자세히" 에 둔다(Q4-32). 내지 않으면 영문 원문 카드가 그대로 남았다.
         */
        if (summary.stopReason === "provider_error") {
          const described = describeRunStop(summary.stopReason, { maxIterations: runSettings.runtime.maxIterations, cause: lastError }, hostLanguage(this.settings.language));
          if (described) {
            this.post({ type: "error", message: `${described.message}${described.hint ? `\n${described.hint}` : ""}`, ...(lastError ? { cause: lastError } : {}) });
            // 웹뷰는 `error` 를 실행의 끝으로 읽고 실행 표시를 끈다 — 저장 · 정리가 끝나는 `streamEnd` 까지 Stop 단추가 남게 다시 켠다(검토 #4).
            this.postQueue();
          }
        }
      }
      turn.settled = true;
      await turn.shutdownSave; // 종료 쪽 사본이 쓰는 중이면 그것이 끝난 뒤 최종본으로 덮는다
      await sessionStore.save(session);
      this.announceSessionSaveRelocation(sessionStore, true);
      // Plan 172 §8.5: 저장 성공 — 렌더가 참조하는 메모리 블록을 `durable` 로.
      bindCompressionAfterSave(compressionHandle, runSettings, session, sessionStore.path);
      undoRunId = summary.runId;
      if (runSettings.memory.enabled && runSettings.memory.longTerm.enabled) {
        // Plan 115 (R-6): fire-and-forget recordEvent() writes must have landed before
        // MemoryRecorder.append checks "which log files exist" (R-1) — otherwise the pointer can miss
        // events from this very run.
        await execLog?.flush();
        await this.safeAppendMemory(recorder, handle.finish(summary, hasSteering(steeringStats) ? steeringStats : "none"));
      }
      // Second Brain (Plan 85 W-1): wiki-ify pending raw notes after every completed run — the only
      // other VSIX triggers (sessionStart catch-up, webview dispose, resetChat) fire far too rarely
      // for a long-lived single chat session to ever get classified. Background + best-effort.
      // Plan 110/111 (B-2): use `olderThan: runStartedAt` instead of `excludeSessionId: session.id`
      // (Plan 105 F-3). excludeSessionId blocked the ENTIRE live session's raw until resetChat/dispose —
      // in a long-lived single chat (the VSIX sidebar's normal usage pattern), pending raw could pile up
      // indefinitely with nothing ever compiling it (Plan 110's reported symptom). olderThan still
      // excludes the one note THIS run's own turn is about to capture (its createdAt is >= runStartedAt)
      // — which is what actually prevents the self-reinforcement/parrot loop — while letting this same
      // session's OLDER pending raw (from earlier turns) get compiled like any other session's.
      void new OpenKbCompiler(runSettings, this.secrets, undefined, workspaceRoot).compilePending({ olderThan: runStartedAt }).catch(() => undefined);
      const redirected = summary.stopReason === "aborted" && steeringStats.abortedRedirect > 0;
      this._lastRunSucceeded = summary.success;
      this._lastRunStopReason = summary.success ? undefined : summary.stopReason;
      if (summary.success) {
        // 끝을 본 실행 뒤에는 앞선 실패의 Continue 기억을 들고 있지 않는다 — 낡은 질문이 나중에 다시 가지 않게 (출시 판정 리뷰).
        this.activeIncompleteRunId = undefined;
        this.activeIncompleteInput = undefined;
        this.activeIncompleteHint = undefined;
      }
      this._lastContinuationHints = summary.continuationHints?.length ? summary.continuationHints : undefined;
      this._lastContinuation = summary.continuation;
      const hasContinuationHint = Boolean(summary.continuation) || (summary.continuationHints?.length ?? 0) > 0;
      const willUseContinuationHint =
        hasContinuationHint &&
        this.settings.runtime.autoContinueUntilComplete &&
        this._autoContinueCount < this.settings.runtime.maxAutoContinues;
      // 모델이 없어 요청 전에 멈췄으면 Continue 카드가 "연결 확인" 이 아니라 모델을 고르는 길을 말한다 (QA 2026-10-22, V-BUG-003).
      const incompleteHint = isMissingModelError(lastError) ? "modelMissing" as const : undefined;
      // 이 실행이 돈 대화와 첨부 — 다음 실행이 다른 대화면 Continue 가 질문을 그대로 다시 보낸다 (V-BUG-002).
      const origin: IncompleteRunOrigin = { input, sessionId: session.id, images };
      if (!summary.success && !redirected && !willUseContinuationHint && !isAutoContinuable(summary.stopReason)) {
        this.setIncompleteRun(summary.runId, summary.stopReason, input, incompleteHint, origin);
      } else if (!summary.success && !redirected && isAutoContinuable(summary.stopReason) && !this.settings.runtime.autoContinueUntilComplete) {
        this.setIncompleteRun(summary.runId, summary.stopReason, input, incompleteHint, origin);
      }
      return chunks.join("");
    } finally {
      turn.settled = true; // 실행이 끝났다 — 저장했든 실패했든 종료 쪽 보충 저장은 더 하지 않는다
      // 이 턴의 체크포인트 id 를 화면 묶음에 남긴다 — `/undo` 가 다시 그리지 않고 그 턴만 표시하는 열쇠다 (QA 2026-10-22, V-BUG-004).
      const checkpoint = undoTracker ? await undoManager.commit(session, undoRunId).catch(() => undefined) : undefined;
      await journalUndoCheckpoint(environment.contextStore, checkpoint); // Plan 171 §4.1 — 저널이 꺼져 있으면 아무 일도 안 한다
      this.post({ type: "streamEnd", regenerationId, ...(checkpoint?.id ? { checkpointId: checkpoint.id } : {}) });
      this.controller.finishRun();
      this.releasePendingWaiters("run ended");
      this.activeSteeringStats = undefined;
      this.activeTrustStore = undefined;
      this.activeWorkspaceRoot = undefined;
      this.activeToolUses.clear();
      this.postQueue();
      if (this.inFlightTurn === turn) this.inFlightTurn = undefined;
    }
  }

  private clearLastContinuation(): void {
    this._lastContinuation = undefined;
  }

  private rememberRegenerationRequest(input: string, model?: string): string {
    const id = `regenerate-${Date.now()}-${++this.regenerationSequence}`;
    this.regenerationRequests.set(id, { input, model });
    while (this.regenerationRequests.size > SidebarChatProvider.MAX_REGENERATION_REQUESTS) {
      const oldest = this.regenerationRequests.keys().next().value;
      if (typeof oldest !== "string") break;
      this.regenerationRequests.delete(oldest);
    }
    return id;
  }

  private async onWebviewMessage(message: unknown): Promise<void> {
    if (!message || typeof message !== "object") return;
    const msg = message as WebviewToHost;
    if (msg.type === "ready") {
      await this.postInit();
      // 이 순간이 "웹뷰가 받을 수 있다"의 가장 이른 증거다 (R10-2). `postInit` 뒤에
      // 흘리는 이유: 그쪽이 restoreMessages로 대화를 다시 그리므로, 먼저 보내면
      // 주입한 프롬프트가 그 렌더에 덮인다.
      this.flushInjectedPrompt();
      return;
    }
    if (msg.type === "i18n:get") {
      this.post({ type: "i18n:update", bundle: i18nBundle(this.settings), locale: hostLanguage(this.settings?.language) });
      return;
    }
    if (msg.type === "getModels") {
      this.postModelsList();
      return;
    }
    if (msg.type === "prompt" || msg.type === "promptWithFile") {
      const built = msg.type === "promptWithFile"
        ? await withAttachedFiles(msg.value, msg.files, this.settings.maxContextFiles, this.workspaceRoot())
        : { prompt: msg.value, images: [] };
      await this.runChatInput(built.prompt, msg.mode ?? "queue", msg.model, built.images, msg.value, msg.promptId).catch((error) => this.post({ type: "error", message: errorMessage(error) }));
      return;
    }
    if (msg.type === "queuePrompt") {
      const built = await withAttachedFiles(msg.value, msg.files ?? [], this.settings.maxContextFiles, this.workspaceRoot());
      await this.runChatInput(built.prompt, msg.mode ?? "queue", msg.model, built.images, msg.value, msg.promptId).catch((error) => this.post({ type: "error", message: errorMessage(error) }));
      return;
    }
    if (msg.type === "continuationResume") {
      const continuation = await this.resolveContinuationPrompt(msg.value);
      await this.runChatInput(continuation.prompt, "queue", msg.model, continuation.images).catch((error) => this.post({ type: "error", message: errorMessage(error) }));
      return;
    }
    if (msg.type === "stopGeneration") {
      this.requestUserStop("stop");
      return;
    }
    if (msg.type === "regenerate") {
      const request = this.regenerationRequests.get(msg.regenerationId);
      if (!request) {
        this.post({ type: "error", message: "This response can no longer be regenerated." });
        return;
      }
      await this.runChatInput(request.input, "queue", request.model).catch((error) => this.post({ type: "error", message: errorMessage(error) }));
      return;
    }
    if (msg.type === "permissionDecision") {
      this.noteCardAnswered();
      const waiter = this.permissionWaiters.get(msg.requestId);
      this.permissionWaiters.delete(msg.requestId);
      this.clearWaiterTimer(msg.requestId);
      const result = await this.resolvePermissionDecision(msg.requestId, msg.decision, msg.note);
      waiter?.(result);
      this.post({ type: "permissionResolved", requestId: msg.requestId, decision: msg.decision });
      return;
    }
    if (msg.type === "userQuestionDecision") {
      this.noteCardAnswered();
      const waiter = this.questionWaiters.get(msg.requestId);
      this.questionWaiters.delete(msg.requestId);
      this.clearWaiterTimer(msg.requestId);
      waiter?.({ answered: Boolean(msg.answer), answer: msg.answer, reason: "Answered in webview.", source: "user" });
      return;
    }
    if (msg.type === "modeSelected") return this.setMode(msg.mode);
    if (msg.type === "modelSelected") return this.setModel(msg.model);
    if (msg.type === "setThinkMode") return this.setThinkMode(msg.mode);
    if (msg.type === "pickEngine") return this.manageServersCommand();
    if (msg.type === "submitPrompt") {
      if (!msg.text.trim()) return;
      await this.runChatInput(msg.text, msg.mode ?? "queue", msg.model).catch((error) => this.post({ type: "error", message: errorMessage(error) }));
      return;
    }
    if (msg.type === "cancelRun") {
      this.requestUserStop("run cancelled");
      return;
    }
    if (msg.type === "approvePermission") {
      const waiter = msg.requestId ? this.permissionWaiters.get(msg.requestId) : undefined;
      if (msg.requestId) { this.permissionWaiters.delete(msg.requestId); this.clearWaiterTimer(msg.requestId); }
      const result = msg.requestId ? await this.resolvePermissionDecision(msg.requestId, msg.decision === "always" ? "allowAlways" : msg.decision === "approve" ? "allowOnce" : "deny") : { approved: msg.decision !== "deny", reason: `Permission ${msg.decision} from webview.` };
      waiter?.(result);
      return;
    }
    if (msg.type === "answerQuestion") {
      const waiter = this.questionWaiters.get(msg.questionId);
      this.questionWaiters.delete(msg.questionId);
      this.clearWaiterTimer(msg.questionId);
      waiter?.({ answered: Boolean(msg.answer), answer: msg.answer, reason: "Answered in webview.", source: "user" });
      return;
    }
    if (msg.type === "pickProfile") return this.manageServersCommand();
    if (msg.type === "pickMode") return this.pickModeCommand();
    if (msg.type === "pickModel") return this.pickModelCommand();
    /*
     * 대화 파일을 바꾸는 선택기 동작(새 대화 · 전환 · 이름 바꾸기)은 받은 순서대로 하나씩 한다 (2026-11-18 재검토 열린 질문). 이름 칸의 blur 저장과
     * 같은 클릭의 전환이 겹치면, 전환의 보관(`preserveActiveBeforeReplacing`)이 이름을 고치기 전 내용을 `<id>.json` 으로 남긴 뒤 이름 바꾸기가 그 사본을
     * 놓쳐 옛 이름이 이력에 남을 수 있었다.
     */
    if (msg.type === "newChat") return this.queueSessionOp(() => this.resetChat());
    if (msg.type === "requestSessionList") return this.postSessionList();
    if (msg.type === "loadSession") return this.queueSessionOp(() => this.loadSessionById(msg.sessionId));
    if (msg.type === "renameSession") return this.queueSessionOp(() => this.renameSessionById(msg.sessionId, msg.title));
    if (msg.type === "exportChat") return this.exportChat();
    if (msg.type === "continueRun") {
      // Intentionally omit model override — continueRun resumes prior context where the
      // profile's active model is the canonical choice. Use continuationResume + msg.model
      // when per-message override is required.
      return this.resolveContinuationPrompt(undefined).then((continuation) => this.runChatInput(continuation.prompt, "queue", undefined, continuation.images)).then(() => undefined);
    }
    if (msg.type === "openSettings") return vscode.commands.executeCommand("workbench.action.openSettings", "connectCode").then(() => undefined);
    if (msg.type === "exportSettings") return this.exportSettingsCommand();
    if (msg.type === "importSettings") return this.importSettingsCommand();
    if (msg.type === "selectSecondBrainFolder") return this.selectSecondBrainFolder();
    if (msg.type === "manageSkills") return this.manageSkillsCommand();
    if (typeof msg.type === "string" && msg.type.startsWith("agentManager:")) {
      setAgentUiLanguage(hostLanguage(this.settings?.language));
    }
    if (msg.type === "agentManager:get") {
      const ws = this.workspaceRoot();
      const cfg = loadAgentsConfig(ws, this.settings);
      const skills = discoverAvailableSkills(ws, this.settings.skills?.paths ?? []).map(({ body: _body, ...meta }) => meta);
      const vramConflicts = detectVramConflicts(cfg);
      this.post({
        type: "agentManager:state",
        ok: true,
        config: cfg,
        availableSkills: skills,
        vramConflicts,
        configPath: workspaceAgentsConfigPath(ws),
      });
      return;
    }
    if (msg.type === "agentManager:save") {
      const ws = this.workspaceRoot();
      try {
        const normalized = normalizeAgentsConfig((msg.config ?? {}) as Partial<AgentsConfig>, this.settings);
        const errs = validateAgentsConfig(normalized);
        if (errs.length > 0) {
          this.post({ type: "agentManager:saved", ok: false, errors: errs, message: errs.join(" | ") });
          return;
        }
        const savedPath = saveAgentsConfig(ws, normalized);
        this.post({
          type: "agentManager:saved",
          ok: true,
          config: normalized,
          vramConflicts: detectVramConflicts(normalized),
          configPath: savedPath,
        });
      } catch (err) {
        this.post({ type: "agentManager:saved", ok: false, message: errorMessage(err) });
      }
      return;
    }
    if (msg.type === "agentManager:saveSecret") {
      try {
        const apiKeyRef = await saveAgentSecret(msg.agentId, msg.apiKey, this.secrets);
        this.post({ type: "agentManager:secretSaved", ok: true, agentId: msg.agentId, apiKeyRef });
      } catch (err) {
        this.post({ type: "agentManager:secretSaved", ok: false, agentId: msg.agentId, message: errorMessage(err) });
      }
      return;
    }
    if (msg.type === "agentManager:testConnection") {
      try {
        const res = await testServerConnection((msg.server ?? {}) as AgentServerConfig, this.secrets);
        this.post({ type: "agentManager:testResult", agentId: msg.agentId, ok: res.ok, result: res });
      } catch (err) {
        this.post({
          type: "agentManager:testResult",
          agentId: msg.agentId,
          ok: false,
          result: { ok: false, status: "unreachable", latencyMs: 0, models: [], message: errorMessage(err) },
        });
      }
      return;
    }
    if (msg.type === "agentManager:importSkill") {
      try {
        const skill = importSkillMarkdown(this.workspaceRoot(), msg.fileName, msg.content);
        this.post({ type: "agentManager:skillImported", ok: true, skill });
      } catch (err) {
        this.post({ type: "agentManager:skillImported", ok: false, message: errorMessage(err) });
      }
      return;
    }
  }

  async selectSecondBrainFolder(): Promise<void> {
    const config = vscode.workspace.getConfiguration("connectCode");
    // Open the dialog at the currently-configured folder when one exists, so the user starts where expected.
    // 2026-10-28 리뷰 M2: 작업공간 가드를 지난 값을 읽는다 — 저장소가 정한(무시되는) 경로에서 대화상자를 열지 않는다.
    const current = guardWorkspaceEscalation(config).get<string>("secondBrain.path")?.trim();
    const picked = await vscode.window.showOpenDialog({
      canSelectFiles: false,
      canSelectFolders: true,
      canSelectMany: false,
      openLabel: "Second Brain 폴더로 선택",
      defaultUri: current ? vscode.Uri.file(current) : undefined,
    });
    if (!picked || picked.length === 0) return;

    const folderPath = picked[0].fsPath;
    if (!await updateVsCodeConfig(config, "secondBrain.path", folderPath)) return;
    void vscode.window.showInformationMessage(`Connect Code: Second Brain 폴더가 설정됐습니다 → ${folderPath}`);
  }

  /**
   * Generic path picker for settings exposed via a `command:connectCode.selectConfigPath?[key,kind]`
   * markdownDescription link. kind: "folder"/"file" → single string; "folders" → merge into string[].
   */
  async selectConfigPath(key: string, kind: "folder" | "file" | "folders"): Promise<void> {
    const config = vscode.workspace.getConfiguration("connectCode");
    // 2026-10-28 리뷰 M2: 현재 값은 가드를 지나 읽는다. 병합 값을 그대로 읽으면 저장소의 `.vscode/settings.json` 이 적은(무시되는)
    // 경로가 목록에 섞여, 아래 쓰기가 그것을 사용자 설정으로 옮긴다 — 저장소가 사용자 설정을 바꾸는 길이 된다.
    const guarded = guardWorkspaceEscalation(config);
    if (kind === "folders") {
      const listed = guarded.get<unknown>(key);
      const current = Array.isArray(listed) ? listed.filter((entry): entry is string => typeof entry === "string") : [];
      const picked = await vscode.window.showOpenDialog({
        canSelectFiles: false,
        canSelectFolders: true,
        canSelectMany: true,
        openLabel: "선택",
      });
      if (!picked || picked.length === 0) return;
      const next = Array.from(new Set([...current, ...picked.map((uri) => uri.fsPath)]));
      if (!await updateVsCodeConfig(config, key, next)) return;
      void vscode.window.showInformationMessage(`Connect Code: ${key} → ${next.length} path(s)`);
      return;
    }
    // Open the dialog at the currently-configured path when one exists, so the user starts where expected.
    const current = guarded.get<string>(key)?.trim();
    const picked = await vscode.window.showOpenDialog({
      canSelectFiles: kind === "file",
      canSelectFolders: kind === "folder",
      canSelectMany: false,
      openLabel: "선택",
      defaultUri: current ? vscode.Uri.file(current) : undefined,
    });
    if (!picked || picked.length === 0) return;
    const target = picked[0].fsPath;
    if (!await updateVsCodeConfig(config, key, target)) return;
    void vscode.window.showInformationMessage(`Connect Code: ${key} → ${target}`);
  }

  private async manageSkillsCommand(): Promise<void> {
    const config = vscode.workspace.getConfiguration("connectCode");
    // 2026-10-28 리뷰 M2: `selectConfigPath` 와 같은 이유로 가드를 지난 값을 읽는다(저장소의 스킬 경로가 사용자 설정으로 옮겨지지 않게).
    const listed = guardWorkspaceEscalation(config).get<unknown>("skills.paths");
    const current = Array.isArray(listed) ? listed.filter((entry): entry is string => typeof entry === "string") : [];
    const action = await vscode.window.showQuickPick(
      [
        { label: "$(add) Add folder or file", value: "add" as const, description: `${current.length} path(s) currently loaded` },
        { label: "$(trash) Remove path", value: "remove" as const, description: current.length === 0 ? "No paths to remove" : undefined },
        { label: "$(info) List loaded skills", value: "list" as const },
      ],
      { placeHolder: "Manage SKILL.md sources" }
    );
    if (!action) return;
    if (action.value === "add") {
      const picked = await vscode.window.showOpenDialog({
        canSelectFiles: true,
        canSelectFolders: true,
        canSelectMany: true,
        filters: { Markdown: ["md"] },
        openLabel: "Add as skill source",
      });
      if (!picked || picked.length === 0) return;
      const next = Array.from(new Set([...current, ...picked.map((uri) => uri.fsPath)]));
      if (!await updateVsCodeConfig(config, "skills.paths", next)) return;
      const records = await loadSkillsFromPaths(next);
      void vscode.window.showInformationMessage(`Connect Code: ${records.length} skill(s) loaded from ${next.length} path(s).`);
      return;
    }
    if (action.value === "remove") {
      if (current.length === 0) return;
      const picked = await vscode.window.showQuickPick(current, { placeHolder: "Select path to remove", canPickMany: true });
      if (!picked || picked.length === 0) return;
      const drop = new Set(picked);
      const next = current.filter((path) => !drop.has(path));
      if (!await updateVsCodeConfig(config, "skills.paths", next)) return;
      const records = await loadSkillsFromPaths(next);
      void vscode.window.showInformationMessage(`Connect Code: ${records.length} skill(s) loaded from ${next.length} path(s).`);
      return;
    }
    if (action.value === "list") {
      const records = await loadSkillsFromPaths(current);
      const summary = records.length === 0 ? "No skills loaded." : `${records.length} skill(s) loaded: ${records.map((r) => r.name).slice(0, 10).join(", ")}${records.length > 10 ? ` and ${records.length - 10} more` : ""}`;
      void vscode.window.showInformationMessage(summary);
    }
  }

  private async postInit(): Promise<void> {
    this.post({ type: "i18n:update", bundle: i18nBundle(this.settings), locale: hostLanguage(this.settings?.language) });
    this.postHeaderState();
    this.post({ type: "init", activeProfile: this.profileSummary(), mode: this.settings.mode, modeSource: this.modeSource(), version: CONNECT_CODE_VERSION, optionalUi: optionalUiForWebview(this.settings), contextMaxTokens: gaugeFallbackMaxTokens(this.settings), thinkMode: resolveThinkModeViewState(this.settings) });
    const session = await this.loadSession().catch(() => undefined);
    const messages = session ? displayMessages(session) : [];
    const sessionId = session?.id ?? "new";
    // Always send restoreMessages so the webview renders the welcome card or chat history
    this.post({ type: "restoreMessages", value: messages });
    // 재검토 L-k: 모든 `sessionRestored` 가 이름을 싣는다(없으면 "") — 웹뷰는 이 값으로 머리글을 바로 맞춘다.
    this.post({ type: "sessionRestored", sessionId, messages, title: session ? sessionTitle(session) : "" });
    void this.refreshViewTitle();
    /*
     * 이 호스트가 이미 들고 있는 Continue 기억(실행 · 질문 · 안내)은 **덮지 않고** 다시 그리기만 한다 (출시 판정 리뷰
     * review20-final). 예전에는 웹뷰가 ready 를 다시 보낼 때마다(사이드바를 접었다 펴기) 세션 id 로 새로 세워 질문 기억과
     * 모델 미설정 안내가 지워졌다. 기억이 없을 때만(창을 새로 연 경우) 세션의 마지막 종료 사유로 세운다.
     */
    if (this.activeIncompleteRunId) {
      this.post({ type: "incompleteRun", runId: this.activeIncompleteRunId, ...(this.activeIncompleteHint ? { hint: this.activeIncompleteHint } : {}) });
    } else if (session && shouldOfferContinue(session)) {
      this.setIncompleteRun(session.id, session.lastStopReason ?? "incomplete", GENERIC_CONTINUATION_PROMPT);
    }
    this.postQueue();
    if (session && !this.interruptedWorkAnnounced) {
      this.interruptedWorkAnnounced = true;
      void this.announceInterruptedWork(session).catch((error) => safeDiagnosticWrite(process.stderr, `interrupted-work notice failed: ${errorMessage(error)}\n`));
    }
  }

  private interruptedWorkAnnounced = false;
  private startupRecoveryStores: Array<{ takeRecoveryNotice(): string | undefined }> = [];

  /**
   * 창을 다시 열 때 끊긴 일을 말한다 (2026-11-04 QA BUG-016 · BUG-031 후속). 계획이 `paused(unknown-after-crash)` 인데 화면은 환영 카드뿐이라 `/plan-execute resume` 을 알아야만 이어갈 수 있었고,
   * 손상된 저장소 안내는 슬래시 결과에서만 보였다. 활성화당 한 번이다 — 사이드바를 접었다 펴도 `postInit` 이 다시 돌기 때문이다.
   */
  private async announceInterruptedWork(session: SessionRecord): Promise<void> {
    await this.startupReconciliation.catch(() => undefined);
    if (this.controller.isRunning() || this._isLooping) return;
    const workspaceRoot = this.workspaceRoot();
    const korean = hostLanguage(this.settings.language) === "ko";
    const statePaths = await this.workspaceStatePaths(workspaceRoot);
    const planStore = new PlanStore(statePaths.plans);
    const goalStore = new GoalStore(statePaths.goals);
    const plans = await planStore.list().catch(() => []);
    const goals = await goalStore.list().catch(() => []);
    const lines: string[] = [];
    const actions: SlashViewAction[] = [];
    const resume = (command: string) => actions.push({ labelKey: "workflow.resumeDrive", busyKey: "workflow.resuming", command });
    const plan = plans.find((record) => record.sessionId === session.id && record.status === "paused" && record.pendingGate?.kind === "unknown-after-crash");
    if (plan) {
      lines.push(korean
        ? `이전 창이 끊겨 계획 "${truncateForNotice(plan.objective)}" 이(가) 멈춰 있습니다. 그 단계가 바꾼 파일은 디스크에 남아 있습니다 — 변경을 확인한 뒤 /plan-execute resume 으로 이어가세요.`
        : `The previous window was cut off and the plan "${truncateForNotice(plan.objective)}" is paused. Files that step changed are still on disk — review them, then continue with /plan-execute resume.`);
      resume("/plan-execute resume");
    }
    const goal = goals.find((record) => record.sessionId === session.id && record.status === "paused" && record.pauseReason === "unknown-after-crash");
    if (goal) {
      lines.push(korean
        ? `이전 창이 끊겨 목표 "${truncateForNotice(goal.objective)}" 이(가) 멈춰 있습니다. /goal resume 으로 이어갈 수 있습니다.`
        : `The previous window was cut off and the goal "${truncateForNotice(goal.objective)}" is paused. Continue with /goal resume.`);
      resume("/goal resume");
    }
    const undoStore = new RunUndoStore(statePaths.undo);
    /*
     * 체크포인트당 한 번이다 (독립 검토 B MEDIUM-3). `open` 기록은 `/undo` 해야만 사라져 "변경을 확인했고 유지한다" 를 표시할 길이 없었고, 몇 주 전 기록도 창을 열 때마다 나왔다.
     * 그 뒤에 이 대화가 성공한 실행이 있으면 이미 넘어간 일이라 말하지 않는다.
     */
    const checkpoints = (await undoStore.list().catch(() => [])).filter((checkpoint) => checkpoint.sessionId === session.id);
    const unannounced = checkpoints
      .filter((checkpoint) => isInterruptedCheckpoint(checkpoint) && checkpoint.files.length > 0 && !checkpoint.noticeShownAt)
      .sort((a, b) => a.createdAt.localeCompare(b.createdAt));
    const newest = unannounced[unannounced.length - 1];
    const last = newest && !checkpoints.some((checkpoint) => checkpoint.status === "committed" && checkpoint.createdAt > newest.createdAt) ? newest : undefined;
    if (last) {
      lines.push(korean
        ? `끝나지 못한 실행이 있습니다: "${truncateForNotice(last.prompt)}". 이 요청은 대화에 저장되지 않았고, 바꾼 파일 ${last.files.length}개는 디스크에 남아 있습니다. 변경을 확인하세요. 되돌리려면 /undo ${last.id}`
        : `A run did not finish: "${truncateForNotice(last.prompt)}". That request was not saved to this chat, and the ${last.files.length} file(s) it changed are still on disk. Review them, or revert with /undo ${last.id}.`);
      actions.push({ labelKey: "workflow.list", busyKey: "workflow.listing", command: "/undo list" });
      for (const checkpoint of unannounced) await undoStore.markNoticeShown(checkpoint).catch(() => undefined);
    }
    for (const notice of [...this.startupRecoveryStores, goalStore, planStore].map((store) => store.takeRecoveryNotice())) {
      if (notice) lines.push(notice);
    }
    this.startupRecoveryStores = [];
    if (lines.length > 0) this.post({ type: "slashResult", result: { kind: "text", text: lines.join("\n\n"), ...(actions.length > 0 ? { actions } : {}) } });
  }

  private postHeaderState(): void {
    this.post({ type: "modeState", mode: this.settings.mode, modeSource: this.modeSource() });
    void this.postModelsList();
    this.post({ type: "outputVisibility", value: outputVisibilityForWebview(this.settings) });
    this.post({ type: "optionalUi", value: optionalUiForWebview(this.settings) });
  }

  private async postModelsList(): Promise<void> {
    const profile = activeProfile(this.settings);
    let providerModels: string[] = [];
    try {
      providerModels = await (await ProviderFactory.create(this.settings, this.secrets)).listModels();
    } catch {
      providerModels = [];
    }
    /*
     * 규칙은 `modelsListPayload` 한 곳에 있다 — Plan 157 ①.
     *
     * 예전에는 이 세 줄이 규칙을 직접 들고 있었고, VS2022 가 쓰는
     * `renderUiModels(settings)` 는 **서버에 묻지도 않는** 다른 규칙이었다. 같은 화면의
     * 같은 드롭다운이 호스트마다 다르게 채워졌고, 사용자는 VS2022 에서 모델을 바꾸지
     * 못했다. 목록을 구해 오는 일(여기서는 인프로세스 provider)만 호스트가 하고, 무엇을
     * 넣을지는 공유 함수가 정한다.
     */
    const payload = modelsListPayload(this.settings, providerModels);
    this.post({ type: "modelsList", ...payload });
  }

  /**
   * 엔진 이벤트를 웹뷰 메시지로 — Plan 141 ②-B 에서 `src/ui/host/RuntimeEventForwarder.ts` 로 뗐다.
   *
   * 옮긴 이유는 네 번째 호스트(VS2022)가 같은 웹뷰를 쓰기 때문이다. 여기 두면 번역이
   * 호스트마다 한 벌씩 생기고, 그 대가는 이미 `DesktopAgentRuntime.ts` 주석에 기록되어
   * 있다 — 데스크톱만 `agentStatus` 를 한동안 그리지 않았다.
   *
   * 이 클래스가 하는 일은 **호스트만 아는 값을 건네주는 것**뿐이다: 푼 표시 언어
   * (`hostLanguage` 는 `vscode.env.language` 를 읽으므로 코어가 부를 수 없다), 컨텍스트
   * 분모, 그리고 실행 사이에 살아 있어야 하는 도구 지도.
   */
  private forwardRuntimeEvent(event: RuntimeEvent): void {
    forwardRuntimeEvent(event, {
      post: (message) => this.post(message),
      language: hostLanguage(this.settings.language),
      maxTokens: gaugeFallbackMaxTokens(this.settings),
      activeToolUses: this.activeToolUses,
      cardWaitTimeoutMs: SidebarChatProvider.CARD_WAIT_TIMEOUT_MS,
    });
    /*
     * 실행 도중의 `error` 뒤에는 "아직 실행 중" 을 다시 알린다 (2026-10-31 사용자 보고).
     *
     * 웹뷰는 `error` 를 받으면 실행이 끝난 것으로 보고 상태 표시줄 · 중지 버튼을 끈다. 그런데 `/plan-execute` 는
     * `streamStart` 를 명령 전체에 한 번만 내고, 단계 런의 실패(실측: 4시간 실행 상한) 뒤 같은 명령 안에서 곧바로
     * 재시도한다 — 작업은 계속되는데 효과만 멈춘 채로 남았다. 실행이 정말 끝나면 `finally` 가 `streamEnd` 와
     * `running: false` 를 내므로 여기서 다시 켜도 끝 표시는 그대로다.
     */
    if (event.type === "error" && this.controller.isRunning()) this.postQueue();
  }

  private onQueueEvent(event: RuntimeQueueEvent): void {
    if (this.activeSteeringStats) {
      if (event.action === "injected") this.activeSteeringStats.injected += 1;
      if (event.action === "added") {
        if (event.item.mode === "abort-redirect") this.activeSteeringStats.abortedRedirect += 1;
        else if (event.item.mode === "inject") this.activeSteeringStats.injected += 1;
        else this.activeSteeringStats.queued += 1;
      }
    }
    this.postQueue();
  }

  private createPermissionPrompter(): PermissionPrompter {
    return {
      requestPermission: async (request) => {
        if (!this.isVisible()) {
          this.permissionRequests.set(request.requestId, request);
          // Plan 83 (W-2): H-04 parity — the QuickPick only self-resolves on focus loss, so with no
          // focus change at all an unattended run would wait forever. Race the same card timeout;
          // undefined falls through to the deny branch below.
          // Plan 103 (F-4): critical approvals are never remembered, so "Allow Always" is omitted for
          // them — same false-promise removal as the webview card.
          const choices = request.decision.critical ? ["Allow Once", "Deny"] : ["Allow Once", "Allow Always", "Deny"];
          const picked = await Promise.race([
            vscode.window.showQuickPick(choices, { placeHolder: `${request.tool}: ${request.decision.reason}` }),
            new Promise<undefined>((resolve) => {
              const timer = setTimeout(() => resolve(undefined), SidebarChatProvider.CARD_WAIT_TIMEOUT_MS);
              (timer as unknown as { unref?: () => void }).unref?.();
            }),
          ]);
          if (picked === "Allow Always") return this.resolvePermissionDecision(request.requestId, "allowAlways");
          if (picked === "Allow Once") return this.resolvePermissionDecision(request.requestId, "allowOnce");
          return this.resolvePermissionDecision(request.requestId, "deny");
        }
        return this.awaitPermission(request);
      },
    };
  }

  /** H-04: cancel a waiter's armed auto-resolve timeout once it is answered/resolved normally. */
  private clearWaiterTimer(id: string): void {
    const timer = this.waiterTimers.get(id);
    if (timer) { clearTimeout(timer); this.waiterTimers.delete(id); }
  }

  /**
   * 독립 검토 B-1: 자리를 비우면 카드(600초)가 2~8장 반복되고 끝날 때 안내도 없었다. 연속 `MAX_UNANSWERED_CARDS` 번 무응답이면 CLI 호스트와 같은
   * 문장으로 알리고 실행을 끝낸다. 사람이 답한 카드(승인 · 질문)는 횟수를 처음으로 되돌린다.
   */
  private unansweredCards = 0;

  private noteCardAnswered(): void {
    this.unansweredCards = 0;
  }

  private noteCardTimedOut(): void {
    this.unansweredCards += 1;
    if (this.unansweredCards < MAX_UNANSWERED_CARDS) return;
    this.unansweredCards = 0;
    this.post({ type: "error", message: approvalStalledMessage(MAX_UNANSWERED_CARDS, hostLanguage(this.settings.language) === "ko" ? "ko" : "en") });
    this.requestUserStop("approval cards unanswered");
  }

  private async awaitPermission(request: PermissionPromptRequest): Promise<{ approved: boolean; reason: string; source?: "user" | "auto-policy"; rememberForRun?: boolean; remember?: boolean; noResponse?: boolean }> {
    return new Promise((resolve) => {
      this.permissionRequests.set(request.requestId, request);
      this.permissionWaiters.set(request.requestId, resolve);
      // H-04: auto-deny if no answer arrives before the timeout, so a lost card cannot hang the run.
      const timer = setTimeout(() => {
        if (!this.permissionWaiters.has(request.requestId)) return;
        this.permissionWaiters.delete(request.requestId);
        this.permissionRequests.delete(request.requestId);
        this.waiterTimers.delete(request.requestId);
        resolve({ approved: false, reason: "Permission request timed out (no response from the UI).", noResponse: true });
        this.noteCardTimedOut();
      }, SidebarChatProvider.CARD_WAIT_TIMEOUT_MS);
      const unref = (timer as unknown as { unref?: () => void }).unref;
      if (typeof unref === "function") unref.call(timer);
      this.waiterTimers.set(request.requestId, timer);
    });
  }

  /** 사람이 사이드바 카드 · QuickPick 에서 고른 답 — Plan 171 §4.6 의 `source:"user"`(시간 초과 갈래는 출처 없음 = auto-policy). */
  private async resolvePermissionDecision(requestId: string, decision: "allowOnce" | "allowForRun" | "allowAlways" | "deny", note = ""): Promise<{ approved: boolean; reason: string; source: "user"; rememberForRun?: boolean; remember?: boolean }> {
    return { ...(await this.decidePermission(requestId, decision, note)), source: "user" };
  }

  private async decidePermission(requestId: string, decision: "allowOnce" | "allowForRun" | "allowAlways" | "deny", note = ""): Promise<{ approved: boolean; reason: string; rememberForRun?: boolean; remember?: boolean }> {
    const request = this.permissionRequests.get(requestId);
    this.permissionRequests.delete(requestId);
    const cleanNote = note.trim();
    if (decision === "deny") return { approved: false, reason: `Permission denied from webview.${cleanNote ? ` Note: ${cleanNote}` : ""}` };
    if (decision === "allowForRun") {
      return {
        approved: true,
        rememberForRun: true,
        reason: `Permission approved for this run.${cleanNote ? ` Note: ${cleanNote}` : ""}`,
      };
    }
    if (decision === "allowAlways") {
      /*
       * W-2(코드감사 2026-12-03 3차): Rust 엔진 모드(`createRuntimeEnvironment` 와 같은 스위치)에서는 엔진이 규칙을 직접 남긴다 —
       * `remember: true` 를 받으면 자기가 읽는 `<작업공간>/.connect-code/trust.json` 에 쓴다. TS TrustStore 는 다른 파일
       * (`<사용자 데이터 루트>/trust.json`)에 쓰고 엔진은 그것을 읽지 않으므로, 여기서는 쓰지 않는다 — 쓰면 "기억됨" 이라 말하면서
       * 엔진은 다음 실행에 또 묻는다.
       */
      if (process.env.CONNECT_CODE_RUST_ENGINE && !request?.decision.critical) {
        return { approved: true, remember: true, reason: `Permission approved; the engine will remember it.${cleanNote ? ` Note: ${cleanNote}` : ""}` };
      }
      const scope = request ? permissionScopeFrom(request) : undefined;
      if (scope && this.activeTrustStore && this.activeWorkspaceRoot && !request?.decision.critical) {
        try {
          await this.activeTrustStore.remember(scope, this.activeWorkspaceRoot);
          return { approved: true, reason: `Permission approved and remembered.${cleanNote ? ` Note: ${cleanNote}` : ""}` };
        } catch (error) {
          // Never let trust-store errors break permission resolution — approve once and move on.
          // Surfaces the failure reason so the user knows remember() did not persist.
          const message = error instanceof Error ? error.message : String(error);
      safeDiagnosticWrite(process.stderr, `trust remember failed: ${message}\n`);
          return { approved: true, reason: `Permission approved once; remember failed (${message}).${cleanNote ? ` Note: ${cleanNote}` : ""}` };
        }
      }
      return { approved: true, reason: `Permission approved for this run; remember was unavailable.${cleanNote ? ` Note: ${cleanNote}` : ""}` };
    }
    return { approved: true, reason: `Permission approved once.${cleanNote ? ` Note: ${cleanNote}` : ""}` };
  }

  private async askUserQuestion(prompt: UserQuestionPrompt): Promise<UserQuestionResult> {
    if (!this.isVisible()) {
      // H-04 parity: BOTH pickers can wait forever unattended — ignoreFocusOut keeps the InputBox
      // open indefinitely, and the QuickPick only self-resolves on focus LOSS, which never happens
      // when nothing changes focus at all (the exact hole the permission QuickPick fixed). Race both
      // against the same card timeout the visible path uses.
      const timeoutRace = new Promise<undefined>((resolve) => {
        const timer = setTimeout(() => resolve(undefined), SidebarChatProvider.CARD_WAIT_TIMEOUT_MS);
        const unref = (timer as unknown as { unref?: () => void }).unref;
        if (typeof unref === "function") unref.call(timer);
      });
      const answer = prompt.choices?.length
        ? await Promise.race([vscode.window.showQuickPick(prompt.choices, { placeHolder: prompt.question }), timeoutRace])
        : await Promise.race([
            vscode.window.showInputBox({ prompt: prompt.question, value: prompt.defaultAnswer, ignoreFocusOut: true }),
            timeoutRace,
          ]);
      return answer ? { answered: true, answer, reason: "Answered in VS Code.", source: "user" } : { answered: false, reason: "No answer provided." };
    }
    // Plan 112 (F-1): questions asked through the handler directly (ambiguity-gate deep interview)
    // never went through the user-question RuntimeEvent, so NO card was ever posted — the run waited
    // out the full card timeout on a question the user could not even see. Post the card here; the
    // webview dedupes by requestId, so the tool path (which posts via the runtime event first) is safe.
    this.post({
      type: "userQuestion",
      event: { requestId: prompt.questionId, question: prompt.question, options: prompt.choices, defaultAnswer: prompt.defaultAnswer, timeoutMs: SidebarChatProvider.CARD_WAIT_TIMEOUT_MS, status: "paused" },
    });
    return new Promise((resolve) => {
      this.questionWaiters.set(prompt.questionId, resolve);
      // H-04: auto-resolve on timeout so a lost question card cannot hang the run. Plan 112 (F-3):
      // with a defaultAnswer available, proceed with it (marked "inferred") instead of failing the
      // question — the interview/confirmation continues instead of dying with the silence.
      const timer = setTimeout(() => {
        if (!this.questionWaiters.has(prompt.questionId)) return;
        this.questionWaiters.delete(prompt.questionId);
        this.waiterTimers.delete(prompt.questionId);
        this.noteCardTimedOut();
        if (prompt.defaultAnswer) {
          this.post({ type: "userQuestion", event: { requestId: prompt.questionId, question: "", options: [], status: "answered", answer: `${prompt.defaultAnswer} (auto)` } });
          resolve({ answered: true, answer: prompt.defaultAnswer, reason: "No user response — proceeding with the default answer.", source: "inferred" });
          return;
        }
        this.post({ type: "userQuestionCanceled", requestId: prompt.questionId });
        resolve({ answered: false, reason: "Question timed out (no response from the UI)." });
      }, SidebarChatProvider.CARD_WAIT_TIMEOUT_MS);
      const unref = (timer as unknown as { unref?: () => void }).unref;
      if (typeof unref === "function") unref.call(timer);
      this.waiterTimers.set(prompt.questionId, timer);
    });
  }

  private async safeAppendMemory(recorder: MemoryRecorder, record: MemoryRecord): Promise<void> {
    try {
      await recorder.append(record);
    } catch (error) {
      safeDiagnosticWrite(process.stderr, `memory log write failed: ${errorMessage(error)}\n`);
    }
  }

  private setIncompleteRun(runId: string, stopReason: string = "incomplete", continuationPrompt = GENERIC_CONTINUATION_PROMPT, hint?: "modelMissing", origin?: IncompleteRunOrigin): void {
    if (this.activeIncompleteRunId === runId) return;
    this.activeIncompleteRunId = runId;
    // 기억해 두었다가 Continue 때 다음 실행이 다른 대화인지 본다 (V-BUG-002) — `continuationPromptFor`.
    this.activeIncompleteInput = origin;
    this.activeIncompleteHint = hint;
    this.post({ type: "incompleteRun", runId, stopReason, ...(hint ? { hint } : {}) });
    this.post({ type: "progress", event: { taskId: runId, stage: "incomplete", title: "Run incomplete", status: "paused", stopReason, continuationPrompt } });
  }

  private async loadSession(): Promise<SessionRecord> {
    const profile = activeProfile(this.settings);
    const store = new FileSessionStore(this.settings.sessions.path, this.sessionWorkspaceKey());
    const session = await store.loadOrCreate(this.workspaceRoot(), profile.id, this.settings.mode);
    this.announceSessionRecovery(store);
    return session;
  }

  /**
   * 대화를 여는 중에 손상 파일을 보관 · 복구했으면 한 줄로 알린다 (QA 2026-10-22, V-BUG-010).
   *
   * 엔진은 원본을 `.corrupted.<시각>` 으로 보관하고(살릴 수 있으면 목록에도 올리고) 새 대화로 시작한다. CLI · 데스크톱은
   * 그 사실을 `lastRecovery()` 로 읽어 말하는데 확장만 읽지 않아, 사용자는 빈 대화가 알림 없이 열린 것만 보았다.
   * 알림 실패가 대화 열기를 막지 않는다.
   */
  private announceSessionRecovery(store: FileSessionStore): void {
    const notice = store.lastRecovery();
    if (!notice) return;
    const language = hostLanguage(this.settings.language) === "ko" ? "ko" : "en";
    const text = `Connect Code: ${describeSessionRecovery(notice, language)}`;
    /*
     * 손상은 경고 팝업이다. 다른 작업 폴더 · 프로필의 대화를 기록으로 옮긴 것은 **상태 표시줄**에 잠깐 남긴다 — 여러 창이
     * 같은 홈 `latest.json` 을 번갈아 쓰면 실행마다 일어나는 일이라(대화 id 도 매번 다르다) 팝업이면 소음이 된다
     * (독립 검토 review18-ui). CLI · 데스크톱도 둘 다 말한다(파리티).
     */
    if (notice.kind === "corrupted") {
      void Promise.resolve(vscode.window.showWarningMessage(text)).catch(() => undefined);
    } else {
      vscode.window.setStatusBarMessage(text, 15_000);
    }
  }

  private readonly announcedSaveRelocations = new Set<string>();
  /** 홈 아래 대화 폴더를 쓸 수 없어 휘발성 자리를 쓴다는 알림을 이 창에서 이미 보였는가(창마다 한 번 — 통합 검토). */
  private volatileSessionAnnounced = false;

  /**
   * 대화를 원래 자리에 저장하지 못했으면 알린다 (2026-11-04 QA BUG-018). 저장소는 권한 오류 때 다른 경로로 조용히 물러나고(`lockedMutateJsonWithFallback`), 다음에 여는 곳은 원래 파일이라
   * 그 대화가 사라진 것처럼 보였다. 같은 파일은 한 번만 알린다 — 실행마다 저장하므로 알림이 쌓인다. 저장했는데 물러나지 않았으면(`saved`) 잊어 다음 실패를 다시 알린다.
   */
  private announceSessionSaveRelocation(store: FileSessionStore, saved: boolean): void {
    // 4차 QA 재검토: 대화 내용을 잃지 않으려고 새 id 이력으로 따로 남겼으면 알린다(두 판이 갈라졌다).
    const preserved = store.takePreservedNotice();
    if (preserved) void Promise.resolve(vscode.window.showWarningMessage(`Connect Code: ${preserved[hostLanguage(this.settings.language) === "ko" ? "ko" : "en"]}`)).catch(() => undefined);
    const relocation = store.takeSaveRelocation();
    if (!relocation) {
      if (saved) this.announcedSaveRelocations.delete(store.path);
      return;
    }
    if (this.announcedSaveRelocations.has(relocation.from)) return;
    this.announcedSaveRelocations.add(relocation.from);
    this.announcedSaveRelocations.add(relocation.to);
    const text = hostLanguage(this.settings.language) === "ko"
      ? `Connect Code: 대화를 ${relocation.from} 에 저장하지 못해 ${relocation.to} 에 저장했습니다. 파일이 읽기 전용이거나 권한이 없는지 확인하세요 — 고치지 않으면 다시 열 때 이 대화가 보이지 않을 수 있습니다.`
      : `Connect Code: could not save this chat to ${relocation.from}, so it was saved to ${relocation.to}. Check whether the file is read-only or lacks permission — otherwise this chat may not appear when you reopen it.`;
    void Promise.resolve(vscode.window.showWarningMessage(text)).catch(() => undefined);
  }

  /**
   * Continue 가 보낼 문구를 정하고 끝을 못 본 실행의 기억을 비운다 (QA 2026-10-22, V-BUG-002) — `continuationPromptFor`.
   * 다음 실행이 쓸 대화를 미리 연다. `runSinglePrompt` 가 곧 같은 것을 열므로 두 번째 열기는 같은 대화를 돌려준다.
   */
  private async resolveContinuationPrompt(requested: string | undefined): Promise<{ prompt: string; images?: ImageAttachment[] }> {
    const origin = this.activeIncompleteInput;
    this.activeIncompleteRunId = undefined;
    this.activeIncompleteInput = undefined;
    this.activeIncompleteHint = undefined;
    // 실행 중이면 이 요청은 대기열로 간다 — 도는 실행 옆에서 대화를 열지 않고 종전 문구를 쓴다.
    if (!origin || this.controller.isRunning() || this._isLooping) return continuationPromptFor(requested, undefined, undefined);
    const session = await this.loadSession().catch(() => undefined);
    return continuationPromptFor(requested, origin, session?.id);
  }

  private async setMode(mode: ConnectSettings["mode"]): Promise<void> {
    if (!await this.confirmAutoMode(mode)) return;
    // 쓰기 **전에** 작업공간 층이 이미 정했는지 본다(T4 독립 검토). 사용자 설정 쓰기가 실패해 작업공간으로 물러난 경우는
    // `updateVsCodeConfig` 가 이미 그렇게 알리므로, 여기서 같은 알림을 한 번 더 띄우지 않는다.
    // 효력 출처가 아니라 그 층에 값이 **있는가**로 본다(T4 재검토) — 가드에 버려진 작업공간 값도 `autoWriteTarget` 은 그 층에 쓴다.
    let inspected: ReturnType<ReturnType<typeof vscode.workspace.getConfiguration>["inspect"]>;
    try {
      inspected = vscode.workspace.getConfiguration("connectCode").inspect("mode");
    } catch {
      inspected = undefined;
    }
    const workspaceHadIt = inspected?.workspaceValue !== undefined || inspected?.workspaceFolderValue !== undefined;
    if (!await updateConnectCodeConfig("mode", mode)) {
      /*
       * QA1029 VSCODE-BUG-003: 쓰기가 거절(작업공간 가드 · 쓰기 실패)되면 예전에는 여기서 그냥 끝났다. 웹뷰 `<select>` 는 사용자가
       * 고른 순간 이미 새 값을 가리키므로 화면은 `AUTO ⚠` · `/status` 는 `mode: plan` 인 채로 남았다(실측 2/2) —
       * `confirmAutoMode` 취소 때 막아 둔 것과 같은 유령 상태다. 효력 값을 다시 보낸다.
       */
      this.postHeaderState();
      return;
    }
    this.refreshSettings();
    // 작업공간 층에 썼다면(Plan 128 규칙 — 그 층이 이미 정한 키) 저장소 파일을 고쳤다는 사실을 말한다.
    if (workspaceHadIt) void vscode.window.showInformationMessage(workspaceWriteNotice("mode"));
  }

  /** 효력 있는 모드가 어느 설정 층에서 왔는가 — 웹뷰가 드롭다운 옆에 보인다(QA1029 VSCODE-BUG-003). `inspect` 가 던지면 모른다. */
  private modeSource(): EffectiveSettingSource | undefined {
    try {
      return effectiveSettingSource(vscode.workspace.getConfiguration("connectCode").inspect("mode"), this.settings.mode);
    } catch {
      return undefined;
    }
  }

  /**
   * AUTO 모드는 확인을 받고서만 켜진다 — Plan 133 §4 D-4.
   *
   * 여기 하나에 두는 이유: 모드를 바꾸는 길이 셋(QuickPick 명령 · 웹뷰 드롭다운 ·
   * 웹뷰 pickMode 메시지)인데 셋 다 `setMode` 로 모인다. 화면 쪽에 두면 새 진입점이
   * 생길 때마다 빠뜨린다.
   *
   * modal 이어야 한다. 이 결정은 "파일을 지우는 명령도 묻지 않는다" 는 뜻이고, 알림
   * 토스트는 읽히지 않은 채 사라진다.
   *
   * 취소하면 설정을 **쓰지 않고** 헤더 상태를 다시 보낸다. 웹뷰 `<select>` 는 사용자가
   * 고른 순간 이미 AUTO 를 가리키고 있어서, 되돌리지 않으면 화면만 AUTO 인 유령 상태가
   * 남는다 — 실제 권한과 표시가 어긋나는 가장 나쁜 결과다.
   */
  private async confirmAutoMode(next: ConnectSettings["mode"]): Promise<boolean> {
    // 이미 AUTO 인데 AUTO 를 다시 고른 경우는 묻지 않는다. 같은 값 재선택에 대화상자를
    // 띄우는 것은 안전이 아니라 소음이다.
    if (next !== "auto" || this.settings.mode === "auto") return true;
    const warning = autoModeWarning(currentUiLanguage(vscode.workspace.getConfiguration("connectCode")), this.settings.permissions.defaultMode === "readOnly");
    // `detail` 은 이 저장소가 쓰는 @types/vscode 의 `MessageOptions` 에 없다. 본문에 이어
    // 붙인다 — modal 대화상자는 여러 줄 본문을 그대로 보여 준다.
    const answer = await vscode.window.showWarningMessage(
      `${warning.message}\n\n${warning.detail}`,
      { modal: true },
      warning.confirmLabel,
    );
    if (answer === warning.confirmLabel) return true;
    this.postHeaderState();
    return false;
  }

  private async setModel(value: string): Promise<void> {
    const model = value.trim();
    if (!model) return;
    const available = await this.availableProviderModels();
    if (available.length > 0 && !available.includes(model)) {
      const fallback = available[0];
      this.post({ type: "error", message: `Model "${model}" is not available on the configured server. Switching to "${fallback}".` });
      await this.setModel(fallback);
      return;
    }
    const cfg = vscode.workspace.getConfiguration("connectCode");
    const latest = Settings.loadInstallation(guardWorkspaceEscalation(cfg));
    const profile = activeProfile(latest);
    const profiles = latest.profiles.map((item) => item.id === profile.id ? { ...item, model } : item);
    if (!await updateVsCodeConfig(cfg, "profiles", profiles)) return;
    this.refreshSettings();
  }

  /** Re-send the current authoritative Think Mode state — used both after a successful save and
   * after rejecting a request, so the webview never keeps an optimistic value the host didn't apply. */
  private postThinkModeState(): void {
    this.post({ type: "settingsChanged", activeProfile: this.profileSummary(), mode: this.settings.mode, modeSource: this.modeSource(), optionalUi: optionalUiForWebview(this.settings), contextMaxTokens: gaugeFallbackMaxTokens(this.settings), thinkMode: resolveThinkModeViewState(this.settings) });
  }

  /**
   * Plan 130 §5.2: validate → busy-guard → availability-guard → write (strategy before enabled, so
   * a failure between the two writes leaves the feature OFF rather than briefly ON/AUTO with the
   * wrong strategy) → single refresh → re-send authoritative state on every path, success or not.
   */
  private async setThinkMode(mode: unknown): Promise<void> {
    /*
     * 105회차: 화면이 다섯 값을 보낸다 (Off/Auto/xHigh/Middle/Low).
     *
     * 모르는 값에서 **그냥 return 하지 않는다.** 그러면 웹뷰의 낙관적 잠금이 풀리지 않아
     * 셀렉터가 영영 비활성으로 남는다 — 화면이 조용히 죽는 자리다. 권위 있는 상태를 다시
     * 보내 셀렉터를 되돌린다.
     */
    const known = ["off", "auto", "xhigh", "medium", "low"];
    if (typeof mode !== "string" || !known.includes(mode)) {
      this.postThinkModeState();
      return;
    }
    if (this.controller.isRunning() || this._isLooping) {
      this.postThinkModeState();
      return;
    }
    if (mode !== "off") {
      const availability = resolveThinkModeViewState(this.settings).availability;
      if (availability !== "supported" && availability !== "conditional") {
        this.postThinkModeState();
        return;
      }
    }
    const cfg = vscode.workspace.getConfiguration("connectCode");
    this._suppressSettingsRefresh = true;
    try {
      if (mode === "off") {
        await updateVsCodeConfig(cfg, "hooks.thinkMode.enabled", false);
      } else if (await updateVsCodeConfig(cfg, "hooks.thinkMode.strategy", mode)) {
        // 화면 값이 곧 저장 값이다 (105회차). 구버전 `always` 는 읽기만 하고 새로 쓰지 않는다.
        await updateVsCodeConfig(cfg, "hooks.thinkMode.enabled", true);
      }
      // If the strategy write above failed, enabled is deliberately left untouched (still whatever
      // it was) rather than writing enabled=true with a stale/unwritten strategy underneath it.
    } finally {
      this._suppressSettingsRefresh = false;
    }
    this.refreshSettings();
    this.postThinkModeState();
  }

  private async availableProviderModels(): Promise<string[]> {
    try {
      const models = await (await ProviderFactory.create(this.settings, this.secrets)).listModels();
      return Array.isArray(models) ? unique(models.filter(Boolean)) : [];
    } catch {
      return [];
    }
  }

  private renderHtml(webview: vscode.Webview): string {
    return renderWebviewHtml({
      cspSource: webview.cspSource,
      styleUri: String(webview.asWebviewUri(vscode.Uri.joinPath(this.webviewRoot(), "main.css"))),
      messagingUri: String(webview.asWebviewUri(vscode.Uri.joinPath(this.webviewRoot(), "messaging.js"))),
      formatterUri: String(webview.asWebviewUri(vscode.Uri.joinPath(this.webviewRoot(), "formatter.js"))),
      mainUri: String(webview.asWebviewUri(vscode.Uri.joinPath(this.webviewRoot(), "main.js"))),
      agentManagerUri: String(webview.asWebviewUri(vscode.Uri.joinPath(this.webviewRoot(), "agentManagerModal.js"))),
    });
  }

  private webviewRoot(): vscode.Uri {
    return vscode.Uri.joinPath(this.context.extensionUri, "out", "src", "ui", "webview");
  }

  private profileSummary(): ProfileSummary {
    const profile = activeProfile(this.settings);
    return { id: profile.id, label: profile.label, engine: profile.engine, model: profile.model };
  }

  private workspaceRoot(): string {
    return vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? process.cwd();
  }

  /**
   * 대화 파일 · lease 의 작업공간 열쇠 (QA1029 묶음 K · T4 독립 검토). 열린 폴더만 열쇠가 된다 — 폴더 없는 창은 `undefined` 로 옛 단일
   * 파일(`latest.json`)을 쓴다. `workspaceRoot()` 의 `process.cwd()` 대체값을 쓰면 VS Code 를 띄운 방식(바로가기 · 터미널)마다 열쇠가
   * 달라져, 같은 폴더 없는 창의 대화가 실행마다 다른 파일로 갈렸다. 6곳(lease 경로 포함)이 모두 이것을 쓴다.
   */
  private sessionWorkspaceKey(): string | undefined {
    return vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  }

  /** 작업공간 설정 중 이미 알린 무시 키 — 설정을 다시 읽을 때마다 같은 줄을 찍지 않는다. */
  private readonly reportedIgnoredWorkspaceKeys = new Set<string>();

  /**
   * 작업공간 가드의 루트와 진단 (2026-10-28 리뷰 R2). 루트는 열린 폴더가 있을 때만 준다 — `process.cwd()` 는 저장소가 아니다.
   * 버린 작업공간 값은 **키 이름만** 확장 호스트 로그에 한 번 남긴다(값 · 경로는 계정명을 담을 수 있어 싣지 않는다).
   */
  private workspaceGuardOptions(): WorkspaceGuardOptions {
    return {
      workspaceRoot: vscode.workspace.workspaceFolders?.[0]?.uri.fsPath,
      onIgnored: (key) => {
        if (this.reportedIgnoredWorkspaceKeys.has(key)) return;
        this.reportedIgnoredWorkspaceKeys.add(key);
        console.warn(`[Connect Code] 작업공간 설정 connectCode.${key} 를 무시했습니다 — 저장소가 정할 수 없는 값이거나 작업공간 밖을 가리킵니다.`);
      },
    };
  }

  /** 열린 작업공간 폴더가 있는가 — 컨텍스트 저장소의 "명시된 작업공간" 판정(Plan 168 §5.1). 다중 루트는 첫 폴더(위와 같은 관례). */
  private hasWorkspaceFolder(): boolean {
    return (vscode.workspace.workspaceFolders?.length ?? 0) > 0;
  }

  private isVisible(): boolean {
    return this.view?.visible !== false;
  }

  private post(message: HostToWebview): void {
    void this.view?.webview.postMessage(message);
  }

  /**
   * 실행 표시 · 대기 수를 웹뷰에 알린다. 드라이브가 도는 동안은 실행과 실행 사이 · 엔진 시작 전 구간에도 `running: true` 다 (R183-07 검토 #1) —
   * `isRunning()` 만 보면 그 틈에 `running: false` 가 나가, 웹뷰가 그 사이 친 지시를 대기 지시가 아니라 새 지시로 보냈다. 드라이브 끝은 `endDriveClaim`.
   */
  private postQueue(): void {
    const running = this.controller.isRunning() || this._isLooping;
    // 드라이브 밖이면 끝이다 — 웹뷰가 시작하지 못한 말풍선을 정리한다(2차 검토 N1 안전망).
    this.post({ type: "queue", running, queued: this.controller.queue.list().length, ...(running ? {} : { driveEnded: true }) });
  }

  /** Plan 53 §6 / Plan 59: push active workflow state to the webview card. */
  private async postWorkflowStatus(workspaceRoot: string, sessionId: string): Promise<void> {
    try {
      // 1.8.0 S3b: 창을 처음 열 때 이것이 이주보다 먼저 중앙 폴더를 읽으면 옛 워크플로 카드가 빠진다 — 준비를 기다린다(메모됨).
      await this.workspaceStatePaths(workspaceRoot);
      const active = await new WorkflowStore(workspaceRoot).active(sessionId);
      this.post({
        type: "workflow",
        workflows: active.map((w) => SidebarChatProvider.mapWorkflowRecord(w)),
      });
    } catch {
      // Workflow status is informational; never break the chat flow over it.
    }
  }

  /**
   * Plan 141: 매핑은 `host/WebviewState.ts` 가 한다 — 네 번째 호스트가 같은 카드를 그리므로
   * 여기 두면 두 벌이 된다. 이 자리는 이름만 남겨 호출부를 그대로 둔다.
   */
  private static mapWorkflowRecord(
    w: { id: string; kind: string; status: string; stages: Array<{ name: string; status: string }>; evidenceCount: number; meta?: Record<string, unknown> },
    errorMessage?: string,
  ) {
    return mapWorkflowRecord(w, errorMessage);
  }
}

/**
 * 가져오지 않은 설정을 "M개는 적용하지 않았습니다 — 키, 키: 이유; …" 로 (QA 2026-10-22, V-BUG-005). 이유가 같은 키를 묶고
 * 키는 **모두** 싣는다(자르지 않는다). `multiline` 이면 확인 모달용으로 이유마다 한 줄이다. 없으면 빈 문자열이다.
 */
function describeRejectedSettings(rejected: Array<{ key: string; reason: string }>, multiline = false): string {
  if (rejected.length === 0) return "";
  /*
   * 이유가 같은 키는 묶어 **키 이름을 모두** 싣는다 (독립 검토 review18-ui) — 실행 · 경로 설정을 막았다는 사실이 "외 N개"
   * 뒤로 숨으면 사용자는 무엇이 들어오지 않았는지 모른다.
   */
  const byReason = new Map<string, string[]>();
  for (const item of rejected) byReason.set(item.reason, [...(byReason.get(item.reason) ?? []), item.key]);
  const lines = [...byReason].map(([reason, keys]) => `${keys.join(", ")}: ${reason}`);
  if (multiline) return `\n\n다음 ${rejected.length}개는 적용하지 않습니다:\n${lines.map((line) => `- ${line}`).join("\n")}`;
  return ` ${rejected.length}개는 적용하지 않았습니다 — ${lines.join("; ")}`;
}

function hasSteering(stats: { queued: number; injected: number; abortedRedirect: number }): boolean {
  return stats.queued > 0 || stats.injected > 0 || stats.abortedRedirect > 0;
}

function isAutoContinuable(stopReason: string): boolean {
  return stopReason === "max_iterations" || stopReason === "tool_error" || stopReason === "incomplete";
}

function settingsWithActiveModel(settings: ConnectSettings, model: string): ConnectSettings {
  const clean = model.trim();
  if (!clean) return settings;
  const active = activeProfile(settings);
  return {
    ...settings,
    profiles: settings.profiles.map((profile) => profile.id === active.id ? { ...profile, model: clean } : profile),
  };
}

function truncateForNotice(text: string): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length > 80 ? `${flat.slice(0, 80)}…` : flat;
}

/** 슬래시 안에서 런타임을 돌려 파일을 바꿀 수 있는 명령 — 변경 추적을 붙인다 (2026-11-04 QA BUG-002). 위임 작업자(`/multi-edit` · `/team` · `/agents`)는 다른 프로세스 · 작업 트리라 여기 없다. */
const SLASH_AGENT_RUN_COMMANDS = new Set(["plan-execute", "goal", "autopilot", "ralph", "ralplan", "ultraqa"]);

function slashDrivesAgentRun(registry: { parse(input: string): { name: string } | undefined }, input: string): boolean {
  const parsed = registry.parse(input) ?? parseMagicKeyword(input);
  return parsed !== undefined && SLASH_AGENT_RUN_COMMANDS.has(parsed.name);
}

/**
 * /undo and /redo (and aliases) MAY restore session state. Only a gate — whether the chat is refreshed is decided by
 * `undoRewindMessage` from whether the session was actually rewound (`list` · `show` · `dry-run` are not; QA 2026-10-22, V-BUG-004).
 */
function isUndoFamilyInput(input: string): boolean {
  const name = input.trim().toLowerCase().split(/\s+/)[0];
  return ["/undo", "/redo", "/revert-run", "/redo-run", "/undo-history"].includes(name);
}

function permissionScopeFrom(request: PermissionPromptRequest): PermissionScope {
  const scope = request.decision.suggestedScope ?? { tool: request.tool, workspaceOnly: true };
  return scope.tool ? scope : { ...scope, tool: request.tool };
}

/**
 * 화면 문자열 사전.
 *
 * `auto`(기본값)를 VS Code의 표시 언어로 푼 뒤 사전을 고른다 (10회차 R10-3). 예전에는
 * `auto`를 그대로 넘겼고, 코어의 사전 선택기는 `"ko"`가 아닌 값을 전부 영어로 읽으므로
 * **`auto`는 언제나 영어**였다 — 설정 설명이 "호스트 환경을 따릅니다"라고 적는데도.
 */
function i18nBundle(settings?: ConnectSettings): Record<string, string> {
  return webviewI18nBundle(hostLanguage(settings?.language));
}

// Produce human-readable leaf-level differences between two settings snapshots so a config
// change can be reported in the chat without reloading the webview. Secret-like leaves are
// reported as "(updated)" rather than printing their values.
function diffSettings(prev: ConnectSettings, next: ConnectSettings): string[] {
  const lines: string[] = [];
  const secretKey = /api[_-]?key|token|secret|password|credential/i;
  const fmt = (value: unknown): string => {
    if (value === undefined) return "(none)";
    const text = typeof value === "string" ? value : JSON.stringify(value);
    return text.length > 80 ? `${text.slice(0, 80)}…` : text;
  };
  const walk = (a: unknown, b: unknown, path: string): void => {
    if (lines.length >= 20 || a === b) return;
    const isPlainObject = (value: unknown): value is Record<string, unknown> =>
      typeof value === "object" && value !== null && !Array.isArray(value);
    if (isPlainObject(a) && isPlainObject(b)) {
      for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
        walk(a[key], b[key], path ? `${path}.${key}` : key);
      }
      return;
    }
    if (JSON.stringify(a) === JSON.stringify(b)) return;
    const leaf = path.split(".").pop() ?? path;
    lines.push(secretKey.test(leaf) ? `${path}: (updated)` : `${path}: ${fmt(a)} → ${fmt(b)}`);
  };
  walk(prev, next, "");
  return lines;
}

function unique(values: string[]): string[] {
  return [...new Set(values.map((value) => value.trim()).filter(Boolean))];
}

function slashText(result: SlashCommandResult): string {
  if (result.kind === "text") return result.text;
  if (result.kind === "error") return result.message;
  if (result.kind === "event") {
    if (result.event.type === "goal" || result.event.type === "plan") return result.event.message;
    return `${result.event.type} event`;
  }
  return result.prompt;
}

function slashToViewResult(result: SlashCommandResult): SlashViewResult {
  // QA v58: `actions` 도 함께 넘긴다. 여기서 객체를 새로 만들므로, 빠뜨리면 손잡이가
  // 호스트에서 조용히 사라진다 — 붙이는 쪽은 멀쩡한데 화면에는 버튼이 없다.
  if (result.kind === "text") return { kind: "text", text: result.text, ...(result.actions?.length ? { actions: result.actions } : {}) };
  if (result.kind === "error") return { kind: "error", message: result.message };
  return { kind: "json", value: result };
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** 대기열 항목들이 지닌 화면 지시 id 전부(`clientIds` 를 펼친다, 3차 검토 M1) — 모양이 맞는 것만 (R183-07 검토 후속). */
function promptIdsOfItems(items: ReadonlyArray<{ clientId?: string; clientIds?: string[] }>): string[] {
  return items.flatMap(promptClientIdsOf);
}

/**
 * `focusInput.restoredPromptIds` — 돌려준 지시 가운데 id 가 있는 것(2차 검토 N2 · 3차 검토 L1). 웹뷰는 그 id 의 말풍선을 거두고, id 가 없던 지시의 글만
 * 글자로 고른다. 하나도 없으면 싣지 않는다(웹뷰가 전부 글자로 고른다).
 */
function restoredIdsField(ids: ReadonlyArray<string | undefined>): { restoredPromptIds?: string[] } {
  const valid = ids.filter(isPromptClientId);
  return valid.length > 0 ? { restoredPromptIds: valid } : {};
}

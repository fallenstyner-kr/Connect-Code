import * as path from "node:path";
import { defaultSecretRef, EnvSecretStore } from "../config/SecretStore.js";
import { ProviderFactory } from "../providers/ProviderFactory.js";
import { probeServerCapabilities, type TokenCounterCapability } from "../providers/ServerCapabilityProbe.js";
import { MIN_ANSWER_TOKENS } from "../engine/runtime/ContextBudgetPlanner.js";
import { TokenCalibrationStore } from "../engine/runtime/TokenCalibrationStore.js";
import { workspaceFootprintLines } from "../engine/runtime/workspaceFootprint.js";
import { activeProfile, defaultContextStoreSettings, type ConnectSettings } from "../config/schema.js";
import { ContextStoreHandle, type ContextStoreHostInfo } from "../engine/contextStore/ContextStoreHost.js";
import { formatContextStoreDoctor, runContextStoreDoctor } from "../engine/contextStore/ContextStoreDoctor.js";
import { CONNECT_CODE_VERSION } from "../version.js";
import { agentUniversityConfigStatus } from "../integrations/AgentUniversityBridge.js";
import { calendarStatus } from "../integrations/CalendarStatus.js";
import { optionalFeatureStatus } from "../integrations/OptionalFeatureStatus.js";
import { telegramStatus, telegramStatusText } from "../integrations/TelegramBotStatus.js";
import { otelStatus, otelStatusText } from "../telemetry/otel/OtelWrapper.js";
import { oauthStatus, oauthStatusText } from "../auth/OAuthStatus.js";
import { safeFetchDnsPinningStatus, safeFetchRuntimeDescriptor } from "../engine/net/SafeFetch.js";
import { localizeRuntimeMessage, resolveLanguageSetting, type ResolvedLanguage } from "../i18n/index.js";
import { detectOmoFiles } from "../features/OmoDetector.js";
import { MemoryRecorder, type MemoryRecord } from "../engine/memory/MemoryRecorder.js";
import { loadSkillsFromPaths } from "../skills/SkillLoader.js";
import { TrustStore } from "../engine/permissions/TrustStore.js";
import { GoalStore } from "../engine/runtime/GoalStore.js";
import { PlanStore, findUndrivenRunningPlan } from "../engine/runtime/PlanStore.js";
import { MultiEditStore } from "../engine/runtime/MultiEditStore.js";
import { RunUndoStore } from "../engine/runtime/RunUndoStore.js";
import { RunUndoManager } from "../engine/runtime/RunUndoManager.js";
import { RuntimeController, type RuntimeQueueEvent } from "../engine/runtime/RuntimeController.js";
import { acceptRuntimeContinuation, MAX_NO_PROGRESS_RECOVERIES, noProgressRecoveryHint } from "../engine/runtime/RuntimeContinuation.js";
import { drainQueuedPromptBatch } from "../engine/runtime/QueuedPromptContext.js";
import { isPromptClientId, promptClientIdsOf } from "../engine/runtime/PromptQueue.js";
import { FileSessionStore, SessionFileBlockedError } from "../engine/runtime/Session.js";
import { cancelPendingReadLines } from "./readLine.js";
import { RunAdmissionCoordinator, LeaseLostError, DEFAULT_TTL_MS } from "../engine/runtime/RunAdmissionCoordinator.js";
import { DriveRecoveryLedger, recordDriveRun } from "../engine/runtime/DriveRecoveryLedger.js";
import { createId } from "../engine/runtime/AtomicFile.js";
import { WorkerTaskStore } from "../engine/runtime/WorkerTaskStore.js";
import { ParallelAgentTaskStore } from "../engine/runtime/ParallelAgentCoordinator.js";
import { prepareWorkspaceData, type Notice as WorkspaceDataNotice } from "../engine/runtime/WorkspaceDataMigration.js";
import { memoryLogFile, memoryLogPathWarning, takeMemoryLogPathWarning } from "../engine/runtime/MemoryLogPath.js";
import { contextStoreHandleFor, createRuntimeEnvironment } from "../engine/runtime/createRuntimeEnvironment.js";
import { isServedModelMismatchNotice, servedModelMismatch } from "../providers/servedModel.js";
import { runSessionLifecycle } from "../engine/hooks/index.js";
import { ExecutionLogStore } from "../engine/runtime/ExecutionLogStore.js";
// GUI_Plan 46 S4 — 이 파일은 실행 로그를 남긴다. 계약은 RunExecutionLog.ts 헤더 참조.
import { createRunExecutionLog } from "../engine/runtime/RunExecutionLog.js";
import { appendRunInterruptionMarker, describeRunStop } from "../engine/runtime/RunStopDescription.js";
import { sharedProviderRequestCoordinator } from "../providers/ProviderRequestCoordinator.js";
import { OpenKbCompiler } from "../engine/runtime/OpenKbCompiler.js";
import { WorkflowStore } from "../engine/runtime/WorkflowStore.js";
import { captureCompletionBaseline, runConfiguredCompletionVerifier } from "../engine/runtime/CompletionVerifier.js";
import { createDefaultSlashCommandRegistry, checkMultiEditStartNoOp, parseMagicKeyword, type SlashCommandResult } from "../ui/slashCommands/SlashCommandRegistry.js";
import { flushBashChildRegistry } from "../engine/tools/impls/baseTools.js";
import { resolveCliPath } from "../engine/runtime/SubagentRunner.js";
import { PendingInteractions } from "../engine/runtime/PendingInteractions.js";
import { CliPermissionPrompter, approvalStalledMessage } from "./CliPermissionPrompter.js";
import { CliQuestionHandler } from "./CliQuestionHandler.js";
import type { CliOptions } from "./CliSettings.js";
import { stdinArbiter } from "./StdinArbiter.js";
import { JsonRenderer } from "./jsonRenderer.js";
import { withSlowNotice, workspaceDataPreparingMessage } from "./PreparingNotice.js";
import { WebviewRenderer } from "./webviewRenderer.js";
import { shouldOfferContinue } from "../ui/host/WebviewState.js";
import { describeSessionRecovery, describeSessionSaveRelocation } from "../ui/host/SessionView.js";
import { TtyRenderer } from "./ttyRenderer.js";
import { disposeBackgroundTaskQueue } from "../engine/runtime/BackgroundTaskQueue.js";
import { drainAllContextIndexers, flushAllContextJournals } from "../engine/contextStore/ContextStore.js";
import { journalUndoCheckpoint } from "../engine/contextStore/EventJournalRecorder.js";
import { bindCompressionAfterSave, reconcileCompressionAfterLoad } from "../engine/runtime/BlockCompactor.js";

/** Plan 170 §6.0 — CLI 종료 전 색인 큐 비우기의 상한. */
const CLI_INDEX_DRAIN_MS = 3_000;
/** Plan 171 §4.3: 종료 전 저널 버퍼 기록의 상한. */
const CLI_JOURNAL_FLUSH_MS = 1_000;
import { safeDiagnosticWrite } from "../engine/runtime/StreamWriteDeadline.js";

async function skillStatusLine(settings: ConnectSettings): Promise<string> {
  const paths = settings.skills.paths;
  if (paths.length === 0) return "skills: 0 loaded from 0 paths";
  const records = await loadSkillsFromPaths(paths);
  return `skills: ${records.length} loaded from ${paths.length} path${paths.length === 1 ? "" : "s"}`;
}

/**
 * Keys `doctor` prints from their credential-aware status helper, and must not print again from
 * `optionalFeatureStatus`'s config-only line for the same feature.
 */
const DOCTOR_LINES_ALREADY_PRINTED = new Set(["calendar", "agentUniversity", "telegram", "otel", "oauth"]);

/** How long `doctor` waits for the endpoint's model list before calling it unreachable. */
const PROVIDER_PROBE_TIMEOUT_MS = 5_000;

/**
 * Ask the configured endpoint whether it is there.
 *
 * `doctor` used to print `doctor: ok` for an endpoint that refused every connection — it read
 * settings and never sent a packet, so the one question it exists to answer ("why does nothing
 * respond?") was the one it did not check (measured 2026-08-23 against a dead port).
 *
 * Bounded by building the provider from a settings copy whose `requestTimeoutMs` is the probe
 * budget: `providerFetch` then aborts on its own, so there is no dangling socket keeping the CLI
 * process alive after the answer is printed.
 *
 * Three outcomes, kept distinct on purpose (AGENTS.md §8.3.6): reachable, unreachable, and
 * `unknown` — a provider that could not even be constructed (missing credential) is not the same
 * fact as a server that refused the connection.
 */
async function probeProvider(settings: ConnectSettings, secrets: EnvSecretStore): Promise<{ headline: string; lines: string[] }> {
  const profile = activeProfile(settings);
  const probeSettings: ConnectSettings = {
    ...settings,
    requestTimeoutMs: Math.min(settings.requestTimeoutMs, PROVIDER_PROBE_TIMEOUT_MS),
  };
  let provider;
  try {
    provider = await ProviderFactory.create(probeSettings, secrets);
  } catch (error) {
    return { headline: "ok", lines: [`provider: unknown - not probed (${errorText(error)})`] };
  }
  try {
    return describeReachableProvider(profile.model, await provider.listModels());
  } catch (error) {
    return {
      headline: "attention - the active provider did not answer",
      lines: [`provider: unreachable - ${errorText(error)}`],
    };
  }
}

/**
 * 서버 계측 결과 한 줄 (Plan 167 F-05) — run 이 압축 창으로 쓰는 값(`server-reported`)과 토큰 계수 능력을 보인다.
 *
 * run 과 같은 탐침(`probeServerCapabilities`)을 그 자리에서 한 번 돌린다. 캐시는 쓰지 않는다 — `doctor` 는 어느 폴더에서나
 * 돌 수 있고, 진단 명령이 그 폴더에 `.connect-code/` 를 만들면 안 된다. 설정이 꺼져 있으면 요청 0 이고 `disabled` 로 접힌다.
 * 키는 줄에 싣지 않는다.
 */
async function serverProbeStatusLine(settings: ConnectSettings, secrets: EnvSecretStore): Promise<{ line: string; tokenCounter?: TokenCounterCapability }> {
  if (settings.contextWindow.serverProbe === false) return { line: "serverProbe: disabled" };
  const profile = activeProfile(settings);
  if (profile.engine !== "openai-compat" || !profile.baseUrl.trim()) return { line: "serverProbe: not applicable - only OpenAI-compatible servers are probed" };
  const apiKey = await secrets.getApiKey(defaultSecretRef(profile)).catch(() => undefined);
  const capabilities = await probeServerCapabilities({ baseUrl: profile.baseUrl, apiKey, model: profile.model });
  const counter = capabilities.tokenCounter ?? "none";
  return {
    line: capabilities.windowTokens !== undefined
      ? `serverProbe: window ${capabilities.windowTokens} tokens (server ${capabilities.windowOrigin}), token counter: ${counter}`
      : `serverProbe: unknown - the server reported no context window (token counter: ${counter})`,
    tokenCounter: capabilities.tokenCounter,
  };
}

/**
 * 송신 전 예산 게이트 한 줄 (Plan 167 F-03 · §11 완료 기준).
 *
 * 게이트는 하한 · 물리 창 기준으로만 막는다. 그래서 서버 계수(`chat-input-tokens`)도 없고 보정 표본도 3개 미만이면 하한이
 * 실제보다 낮을 수 있어 **송신 전 차단이 보장되지 않는다**(서버 거절 뒤 반응형 복구로 간다) — 그 사실과, 지금 막히면 근거가
 * 추정뿐(`estimate-only`)이라는 것을 말한다. 표본 수는 이 작업공간 `.connect-code/token-calibration.json` 의 가장 많은 표본
 * (모델 · 도구 목록별 기록)이다. 읽기만 한다 — 파일이 없으면 0.
 */
export function preSendGateStatusLine(settings: ConnectSettings, tokenCounter: TokenCounterCapability | undefined, calibrationSamples: number): string {
  if (settings.contextWindow.preSendGate === "warn") {
    return "preSendGate: warn - a request that cannot fit the window even at its lower-bound size is sent anyway after a warning (a server refusal is recovered by compaction)";
  }
  const counted = tokenCounter === "chat-input-tokens";
  const head = `preSendGate: enforce - blocks only a request whose lower-bound size plus ${MIN_ANSWER_TOKENS} answer tokens exceeds the window (server token count: ${counted ? "yes" : "none"}, calibration samples: up to ${calibrationSamples})`;
  if (counted || calibrationSamples >= 3) return head;
  return `${head}; pre-send block not guaranteed - no server token count and fewer than 3 calibration samples, so a block now would be estimate-only and an oversized request is refused by the server and recovered by compaction`;
}

/**
 * 토큰 추정 보정 계수 한 줄 (Plan 167 F-04 · 리뷰 — doctor 가 r 을 보이지 않았다). r = 서버가 센 입력 토큰 ÷ 우리 추정치를 표본마다
 * 지수 평균한 값이고, 추정치에 곱해 송신 전 판정에 쓴다. 이 작업공간 `.connect-code/token-calibration.json` 에서 표본이 가장 많은 기록
 * (모델 · 도구 목록별)의 값이다. 표본 3개 미만이면 송신 전 판정은 아직 이 값을 믿지 않는다(F-03).
 */
export function tokenCalibrationStatusLine(state: { ratio: number; samples: number } | undefined): string {
  if (!state || !Number.isFinite(state.ratio) || state.samples <= 0) return "tokenCalibration: none - no calibration samples in this workspace yet (estimates are used as-is, r = 1)";
  const trusted = state.samples >= 3 ? "used by the pre-send gate" : "not yet trusted by the pre-send gate (fewer than 3 samples)";
  return `tokenCalibration: r ${state.ratio.toFixed(3)} (server-counted / estimated input tokens) from ${state.samples} sample${state.samples === 1 ? "" : "s"} - the record with the most samples; ${trusted}`;
}

/**
 * 도달한 endpoint에 대해 `doctor`가 무엇이라고 말할지 (12회차 R12-3).
 *
 * 설정된 모델이 서버 목록에 없다는 것은 **도달 여부와 다른 사실**이고, "연결은 되는데 답은
 * 다른 모델이 한다"를 만드는 바로 그 사실이다 — llama.cpp는 요청의 이름을 무시하고 적재된
 * 모델로 답한다. 9회차가 그 줄을 추가했지만 **헤드라인은 계속 `ok`였다.**
 *
 * ```text
 * doctor: ok                                                          ← 새 사용자가 읽는 줄
 * provider: reachable (1 model)
 * model: "llama3" is not in this endpoint's list (served: …gguf)      ← 세 줄 아래
 * ```
 *
 * `doctor`의 존재 이유가 "무엇이 잘못됐는지 한 줄로" 말하는 것인데, 가장 중요한 문제를
 * 헤드라인이 덮고 있었다. 실측: 새 작업공간의 첫 `doctor`가 정확히 이 모양이었다.
 *
 * 네트워크를 타지 않는 **순수 판단부**로 떼어 낸 이유는 시험 가능성이다 — probe 자체는
 * 소켓이 필요하지만 이 결정은 문자열 두 개만 있으면 된다.
 */
export function describeReachableProvider(profileModel: string | undefined, models: string[]): { headline: string; lines: string[] } {
  const lines = [`provider: reachable (${models.length} model${models.length === 1 ? "" : "s"})`];
  /*
   * 목록에 **같은 모델이 하나도 없는가** — QA v47 BUG-003.
   *
   * 예전에는 `models.includes()` 로 정확히 일치하는지만 봤다. 그런데 버전이 붙은 이름으로
   * 답하는 서버가 흔하다(`gpt-4o` → `gpt-4o-2024-08-06`). 정확 일치로만 보면 그런 멀쩡한
   * 설정이 매번 경고를 받고, 경고가 흔해지면 정말 알려야 할 때 읽히지 않는다.
   *
   * 그 관용 규칙은 `servedModelMismatch` 가 **이미** 갖고 있다(73회차 R73-A). 규칙을 여기
   * 다시 적으면 사본이 되고, 사본은 한쪽만 고쳐질 때 조용히 갈린다. 그래서 그것을 부른다 —
   * `undefined` 를 돌려주면 "같은 모델로 본다" 는 뜻이다.
   */
  const served = profileModel && models.length > 0
    ? models.some((candidate) => servedModelMismatch(profileModel, candidate) === undefined)
    : true;
  if (!served && profileModel) {
    lines.push(`model: "${profileModel}" is not in this endpoint's list (served: ${models.slice(0, 5).join(", ")}${models.length > 5 ? ", …" : ""})`);
    return { headline: `attention - the configured model "${profileModel}" is not served by this endpoint`, lines };
  }
  return { headline: "ok", lines };
}


/** 읽는 쪽이 닫힌 출력에 쓴 오류. Windows 는 `EOF` 로 오기도 한다. */
export function isClosedPipeError(error: NodeJS.ErrnoException): boolean {
  return error.code === "EPIPE" || error.code === "EOF" || error.code === "ERR_STREAM_DESTROYED" || error.code === "ERR_STREAM_WRITE_AFTER_END";
}
export const BROKEN_PIPE_EXIT_CODE = 141;

/**
 * 이 실행을 <b>호스트가 몰고 있는가</b> — Plan 141 ②-B.
 *
 * `tty` 만 사람이 터미널에 직접 친다. `json` 과 `webview` 는 둘 다 호스트가 자식 프로세스로
 * 띄운 경우이고, 그때 승인·질문·중지는 전부 조종 파일로 오간다.
 *
 * 이 판단이 여러 곳에 `=== "json"` 으로 흩어져 있었다. 형식을 하나 더할 때 그중 하나라도
 * 빠뜨리면 그 호스트에서만 조용히 다른 동작이 된다 — 그래서 한 함수로 모은다.
 */
export function isHostDriven(format: "tty" | "json" | "webview" | undefined): boolean {
  return format === "json" || format === "webview";
}

/**
 * `--queue-control-file` 이 이 형식에서 **읽히지 않는다**고 알린다 — Plan 147 (QA v45 BUG-004).
 *
 * `RuntimeController.startInputs()` 는 출력 형식으로 갈린다: `tty`(기본)면 키보드 리더를,
 * `json`·`webview` 면 제어 파일 폴링을 켠다. 그래서 `tty` 로 `--queue-control-file` 을 주면
 * 그 파일은 **열리지도 않는다.**
 *
 * 실측(QA v45): 12회 반복·14초 동안 폴링 기회가 충분했는데도 중지 신호가 무시됐고, 파일은
 * 그대로 남아 있었다. 도움말은 이 옵션을 독립 전역 옵션으로 나열하므로 그대로 쓴 사용자는
 * "중지가 안 먹는다" 고 판단한다 — 조용한 무시다.
 *
 * **막지 않고 알리기만 한다.** `tty` 에서도 폴링을 켜는 쪽은 기존 동작을 바꾸는 일이라
 * 별개 판단이고(사람이 키보드 앞에 있는 실행에 두 번째 입력 통로를 여는 셈이다), 여기서
 * 고치려는 것은 "아무 말 없이 버려지는 것" 이다.
 *
 * 반환값이 `undefined` 면 알릴 것이 없다 — 부르는 쪽이 조건을 다시 쓰지 않게 한다.
 */
export function controlFileIgnoredNotice(
  queueControlFile: string | undefined,
  format: "tty" | "json" | "webview" | undefined,
): string | undefined {
  if (!queueControlFile || isHostDriven(format)) return undefined;
  return `--queue-control-file 은 --output-format json 또는 webview 에서만 읽힙니다. 지금은 ${format ?? "tty"} 이므로 그 파일은 무시됩니다.\n`;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Plan 35: standalone `node out/cli.js doctor` must also surface OMO/Claude-compat detection, matching the in-session /doctor slash command. */
async function omoStatusLine(workspaceRoot: string): Promise<string> {
  const detected = await detectOmoFiles(workspaceRoot);
  if (detected.length === 0) return "omo/claude-compat: no files detected";
  const lines = detected.map((f) => {
    const rel = path.relative(workspaceRoot, f.path);
    const badge = f.unsafe ? "⚠" : f.importable ? "✓" : "○";
    const note = f.unsafe ? `unsafe: ${f.unsafe}` : f.importable ? `importable (compatibility.claudeCompat.enabled)${f.count !== undefined ? ` (${f.count} files)` : ""}` : `unsupported: ${f.unsupported}`;
    return `omo/claude-compat: ${badge} ${rel} — ${note}`;
  });
  lines.push("omo/claude-compat: use /doctor omo-preview (in-session) for migration details");
  return lines.join("\n");
}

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

/** Plan 122 §5.2 (RC-03): a stable per-process id so this CLI process's foreground-run lease owner
 * digest (`sha256(hostInstanceId:driveId)`) is distinct from any other process on the same session. */
const CLI_HOST_INSTANCE_ID = createId("cli-host");


/** `calendar: disabled - …` 처럼 꺼져 있다고만 말하는 줄. 키를 뽑아 한 줄로 모은다. */
const DISABLED_LINE = /^([A-Za-z][\w.]*): disabled\b/;

/**
 * `doctor` 의 출력을 사람이 읽을 모양으로 — Plan 147 (QA 보고서 v45 BUG-009).
 *
 * ## 꺼진 기능이 화면을 먹고 있었다
 *
 * 실측(1.6.27): 22줄 중 **11줄이 `disabled`** 나열이었다. 쓰지도 않는 기능 목록이 절반을
 * 차지하고, 정작 하나뿐인 진짜 문제(`provider: unreachable`)가 그 사이에 묻혔다.
 * `doctor` 의 존재 이유가 "무엇이 잘못됐는지 한 줄로" 인데 그 반대로 동작했다.
 *
 * **버리지 않고 접는다.** 이름은 전부 남긴다 — "내가 켠 줄 알았던 기능이 꺼져 있다" 를
 * 발견하는 것도 이 명령의 쓸모이고, 목록이 사라지면 그 길이 막힌다. 켜진 기능은 접지
 * 않는다: 그쪽은 실제로 동작에 영향을 준다.
 *
 * ## 키는 두고, 문장만 옮긴다
 *
 * `profile:`·`baseUrl:`·`runtime:` 같은 키는 **식별자**다. 사용자가 그것으로 문서를 찾고
 * 검색하며, 옮기면 대조가 어려워진다. 옮기는 것은 값 쪽의 사람 문장이다 — 이 경계가
 * 없으면 "절반만 번역된 화면" 이 되고 그것은 양쪽 어느 쪽보다 나쁘다.
 *
 * 번역은 기존 규칙표를 그대로 쓴다. 아는 문장만 옮기고 나머지는 영어로 남으므로, 규칙을
 * 더할수록 화면이 점점 한국어가 된다 — 한 번에 8개 모듈을 고치지 않아도 된다.
 */
export function formatDoctorReport(lines: string[], language: ResolvedLanguage): string {
  const disabled: string[] = [];
  const kept: Array<string | null> = [];
  for (const line of lines) {
    const match = DISABLED_LINE.exec(line);
    if (match) {
      // 첫 자리에 자리표시자를 남겨 **원래 순서**를 지킨다. 맨 끝으로 몰면 "provider 다음에
      // 무엇을 보던 화면" 이 통째로 바뀐다.
      if (disabled.length === 0) kept.push(null);
      disabled.push(match[1]);
      continue;
    }
    kept.push(line);
  }
  const summary = disabled.length > 0 ? `disabled: ${disabled.join(", ")}` : undefined;
  return kept
    .map((line) => (line === null ? summary ?? "" : localizeDoctorLine(line, language)))
    .filter((line) => line.length > 0)
    .join("\n") + "\n";
}

/**
 * 키는 남기고 **값 쪽 문장만** 옮긴다.
 *
 * 줄 전체를 규칙표에 넣으면 규칙마다 키를 함께 적어야 하고(`^doctor: attention - …`),
 * 그러면 같은 문장이 다른 키로 나올 때마다 규칙이 하나씩 더 필요해진다. 값만 넘기면
 * 규칙이 **문장 하나에 하나**다.
 *
 * 첫 `": "` 에서만 가른다 — `baseUrl: http://…` 의 `://` 는 값 안쪽이므로 건드리면 안 된다.
 */
function localizeDoctorLine(line: string, language: ResolvedLanguage): string {
  const at = line.indexOf(": ");
  if (at < 0) return localizeRuntimeMessage(line, language);
  const key = line.slice(0, at);
  const value = line.slice(at + 2);
  return `${key}: ${localizeRuntimeMessage(value, language)}`;
}

/**
 * `models` 가 실패했을 때 하는 말 — Plan 147 (QA 보고서 v45 BUG-010).
 *
 * 세 가지를 담는다: 무엇을 하려 했는가(모델 목록 조회), **어디에** 연결하려 했는가,
 * 서버/네트워크가 뭐라고 했는가. 마지막 것은 원문 그대로 둔다 — 증거이고, 옮겨 적으면
 * 지어내는 것이 된다(`runtimeMessages.ts` 머리말이 그은 경계).
 *
 * 예전에는 예외를 잡지 않아 `fetch failed` 한 줄만 나왔다(실측). 같은 상황에서 `doctor` 는
 * baseUrl 을 함께 보여주는데, 두 명령이 같은 사실을 다른 품질로 말하고 있었다.
 */
export function modelsFailureMessage(baseUrl: string | undefined, error: unknown): string {
  const where = baseUrl ? ` (${baseUrl})` : "";
  return [
    `모델 목록을 가져오지 못했습니다${where}: ${errorText(error)}`,
    "서버가 실행 중인지, 주소와 API 키가 맞는지 확인하세요. `doctor` 가 더 자세히 알려줍니다.",
    "",
  ].join("\n");
}

/**
 * 세션이 이미 물려 있을 때 하는 말 — QA 보고서 v45 BUG-005.
 *
 * 예전 문구는 이랬다:
 *
 * > Another CONNECT-Code run is already active for this session.
 * > **Wait for it to finish**, or start with a different --session.
 *
 * 두 조언이 다 빗나간다. 강제 종료(또는 크래시)된 실행의 자리도 TTL 이 지나기 전에는 이
 * 갈래로 오는데, **그 실행은 끝나지 않는다** — 기다려도 소용없다. 두 번째 조언은 대화
 * 연속성을 버리라는 말이라 대가가 크고, 대개 필요하지도 않다.
 *
 * 실측(QA v45): SIGKILL 뒤 약 25~27초 막혔다가 스스로 풀렸다. 그 숫자의 출처가
 * `DEFAULT_TTL_MS` 이므로 문구가 그 값을 **직접 읽는다** — 상수가 바뀌면 안내도 따라간다.
 * 여기에 초를 옮겨 적으면 그 사본이 조용히 낡는다.
 *
 * 내보낸 함수인 이유는 시험이 문구를 붙들기 위해서다. 사람이 읽고 행동을 바꾸는 문장은
 * 기능이고, 기능은 시험이 지킨다.
 */
export function busySessionMessage(ttlMs: number = DEFAULT_TTL_MS): string {
  const seconds = Math.ceil(ttlMs / 1000);
  return [
    "이 세션에서 이미 실행이 진행 중입니다.",
    `직전 실행이 비정상 종료된 것이라면 최대 ${seconds}초 뒤 자동으로 풀리므로, 잠시 뒤 다시 시도하세요.`,
    "다른 대화로 지금 바로 시작하려면 --session 에 다른 경로를 주세요(이 대화의 이어짐은 끊깁니다).",
    "",
  ].join("\n");
}

export class CliHarness {
  /**
   * 1.8.0 S3b: `prepareWorkspaceData` 가 돌려준 알림(이주 완료 · 휘발성 저장 · 잠금 대기 초과 …). **이 단계에서는 보관만 한다** —
   * stderr 한 줄 · doctor 줄로 내는 일은 S10 이다. 실행마다 덮어쓴다(같은 프로세스의 같은 작업공간이면 같은 결과다).
   */
  workspaceDataNotices: WorkspaceDataNotice[] = [];

  constructor(private readonly settings: ConnectSettings, private readonly options: CliOptions) {}

  /** Plan 168 §15: CLI(· VS2022 엔진)의 저장소 호스트 정보 — 상태 문구는 Node 하한을 말한다. 작업자는 `--context-store-disabled`. */
  private contextStoreHost(): ContextStoreHostInfo {
    return {
      host: "cli",
      ...(this.options.contextStoreDisabled ? { disabledByCliFlag: true } : {}),
      // Plan 171 §6.3: VS2022 는 `vs2022:<작업공간 해시>` 를 넘긴다. 없으면 저널이 `cli:<store_id>` 로 채운다.
      ...(this.options.clientInstance ? { clientInstanceId: this.options.clientInstance } : {}),
    };
  }

  async run(prompt: string): Promise<number> {
    const workspaceRoot = this.options.cwd ?? process.cwd();
    /*
     * 1.8.0 S3b (DESIGN §3-1): 작업공간 데이터 준비를 **어떤 store 보다 먼저** 기다린다. 늦으면 아래 store(정리 · 실행 로그 · 되돌리기)가
     * 빈 중앙 파일을 먼저 만들고, 이주는 있는 파일을 덮지 않으므로 기존 기록이 보이지 않게 된다. 던지지 않는다(실패는 결과 객체).
     * `writable === false` 면 store 쓰기는 기본 경로에서 실패하고 AtomicFile 폴백 규칙(작업공간으로 가지 않음)을 따른다 — 실행은 계속된다.
     */
    const storageLanguage = resolveLanguageSetting(this.settings.language, this.options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale);
    // 4차 QA Q4-23: 첫 이주가 1.5초를 넘기면 stderr 에 한 줄 — VS Code 상태 표시줄과 같은 문구·기준. stdout(JSON · 웹뷰 줄)은 건드리지 않는다.
    const workspaceData = await withSlowNotice(
      prepareWorkspaceData(workspaceRoot, { memoryLongTermPath: this.settings.memory?.longTerm?.path }),
      () => process.stderr.write(`[storage] ${workspaceDataPreparingMessage(storageLanguage === "ko" ? "ko" : "en")}
`),
    );
    this.workspaceDataNotices = workspaceData.notices;
    // 이주 · 저장 위치 안내는 stderr 한 줄씩 — stdout(JSON · 웹뷰 줄)은 건드리지 않는다.
    for (const notice of workspaceData.notices) process.stderr.write(`[storage] ${notice.message[storageLanguage === "ko" ? "ko" : "en"]}\n`);
    const statePaths = workspaceData.paths;
    const profile = activeProfile(this.settings);
    const secrets = new EnvSecretStore(this.settings.profiles);

    /*
     * 요청한 모델이 **실제로 답했는가** — QA v47 BUG-003.
     *
     * 실측(v47): `--model no-such-model-xyz` 로 실행하면 서버가 적재된 모델로 답하고
     * 실행은 **exit 0** 으로 끝났다. 진행 로그에 `[status] 모델 불일치…` 한 줄이 흐르지만
     * 수십 줄 사이에 섞이고, 스크립트가 읽는 종료 코드는 성공이다. 모델을 바꿔 가며
     * 비교하는 쪽은 **내내 같은 모델로 돌면서 전부 성공을 받는다.**
     *
     * 판정의 근거는 **서버의 응답 본문**이다(`servedModelMismatch`). 실행 전에
     * `/models` 목록과 대조하는 방법도 만들어 봤지만 걷어냈다 — 그것은 예측이고,
     * 모델을 아예 부르지 않는 실행(`/status`·`/version` 같은 슬래시 명령)까지 막았다.
     * 실측으로 확인한 과잉이다(termux 스모크 2건이 그렇게 막혔다). 서버가 무엇으로
     * 답했는지는 예측이 아니라 사실이고, 그 사실만으로 충분하다.
     *
     * 접두사 관용(`gpt-4o` → `gpt-4o-2024-08-06`)은 `servedModelMismatch` 안에 이미 있다.
     */
    let servedModelMismatched = false;
    // QA v47 BUG-002: 대화도 `--cwd` 를 따른다. 되돌리기·memory.md·LOG·agents 는 이미
    // `workspaceRoot` 를 쓰는데 대화만 프로세스 cwd 를 따라가고 있었다.
    const sessionStore = new FileSessionStore(this.options.session ?? this.settings.sessions.path, workspaceRoot);

    /*
     * QA v47 BUG-005: 잠금을 **세션을 건드리기 전에** 얻는다.
     *
     * 예전 순서는 `loadOrCreate` → `acquire` 였다. 그래서 잠긴 세션에 실행을 시도하면
     * 출력이 이랬다:
     *
     *   [session] …새 대화로 시작합니다. 이전 내용은 그대로 보관했습니다: …backup.<시각>
     *   이 세션에서 이미 실행이 진행 중입니다.
     *
     * **교체가 먼저 끝나고 그 다음에 거부된다.** 실행은 하지도 않았는데 대화의 이어짐은
     * 끊기고 백업이 하나 늘어난다. 게다가 거부 문구는 "잠시 뒤 다시 시도하세요" 라고
     * 권하므로, 안내를 따르는 사용자는 **시도할 때마다 백업을 하나씩 더 만든다.**
     *
     * `resolvePath()` 를 쓰는 이유는 `path` 게터가 선택자(selector)가 안 풀린 동안
     * 기본 경로를 돌려주기 때문이다 — 그것으로 잠금을 걸면 엉뚱한 파일을 잠근다.
     * VSIX 호스트는 이미 이 메서드를 쓰고 있었고, CLI 만 쓰지 않았다.
     */
    let leaseLostError: LeaseLostError | undefined;
    let activeController: RuntimeController | undefined;
    const admission = new RunAdmissionCoordinator(await sessionStore.resolvePath(), CLI_HOST_INSTANCE_ID, createId("drive"), undefined, undefined, (error) => {
      leaseLostError = error;
      process.stderr.write(`Foreground run lease lost (${error.reason}): ${error.message}. Aborting this drive.\n`);
      // QA1029 CLI-BUG-012: 사유를 싣는다 — 없으면 plan-execute 가 이 중단을 user_cancelled 로 적는다.
      activeController?.abort(error);
    });
    if ((await admission.acquire()) === "busy") {
      process.stderr.write(busySessionMessage());
      return 1;
    }
    /*
     * 출력을 읽는 쪽이 사라졌다(`… | head -1`, 2026-11-04 QA BUG-029, 3/3). 듣는 곳이 없어 EPIPE 가 처리되지 않은 예외로 프로세스를 죽였고, 스택이 나오고 lease 가 남아 다음 실행이
     * "이미 실행이 진행 중" 이었다. 실행을 중단해 정상 경로로 lease 를 푼다 — 계속해도 결과를 받을 쪽이 없다. 종료 코드는 SIGPIPE 관례(128+13)다.
     */
    let outputClosed = false;
    const onOutputClosed = (error: NodeJS.ErrnoException): void => {
      if (!isClosedPipeError(error)) throw error;
      if (outputClosed) return;
      outputClosed = true;
      activeController?.abort(new Error("Output pipe closed."));
    };
    // stderr 만 닫혔으면 결과를 받을 쪽은 살아 있다 — 실행을 끝내지 않고 진단만 잃는다 (독립 검토 L1).
    const onDiagnosticsClosed = (error: NodeJS.ErrnoException): void => {
      if (!isClosedPipeError(error)) throw error;
    };
    process.stdout.on("error", onOutputClosed);
    process.stderr.on("error", onDiagnosticsClosed);

    /*
     * 2026-11-09 QA R3-002 · R3-003: 대화 파일을 읽지 못해 새로 시작했거나 쓰지 못해 다른 곳에 저장했다는 사실을 **호스트 화면에 닿게** 한다.
     *
     * 이 사실들은 stderr 한 줄로만 나갔거나(손상) 아예 나가지 않았다(저장 물러남) — VS2022 는 exit 0 이면 stderr 를 보이지 않고 CLI 는 exit 0 이었다.
     * 화면 통로(`WebviewRenderer.notice`)는 렌더러가 만들어진 뒤에야 쓸 수 있어 문구를 모았다가 `flushHostNotices` 가 낸다.
     */
    const noticeLanguage = (): ResolvedLanguage => resolveLanguageSetting(this.settings.language, this.options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale);
    const pendingHostNotices: string[] = [];
    const announcedSaveRelocations = new Set<string>();
    let sessionSaveRelocated = false;
    /** 직전 저장이 다른 경로로 물러났으면 한 번 알린다 — 같은 원본 파일은 이 실행에서 다시 알리지 않는다(자동 이어가기 · 검증 재시도마다 저장하므로). */
    const noteSaveRelocation = (): void => {
      // 4차 QA 재검토: 대화 내용을 잃지 않으려고 새 id 이력으로 따로 남겼으면 알린다(두 판이 갈라졌다).
      const preserved = sessionStore.takePreservedNotice();
      if (preserved) {
        const text = preserved[noticeLanguage() === "ko" ? "ko" : "en"];
        process.stderr.write(`[session] ${text}\n`);
        pendingHostNotices.push(text);
      }
      const moved = sessionStore.takeSaveRelocation();
      if (!moved) return;
      sessionSaveRelocated = true;
      if (announcedSaveRelocations.has(moved.from)) return;
      announcedSaveRelocations.add(moved.from);
      announcedSaveRelocations.add(moved.to);
      const text = describeSessionSaveRelocation(moved, noticeLanguage());
      process.stderr.write(`[session] ${text}\n`);
      pendingHostNotices.push(text);
    };
    let session: Awaited<ReturnType<FileSessionStore["loadOrCreate"]>>;
    try {
      session = await sessionStore.loadOrCreate(workspaceRoot, profile.id, this.settings.mode);
    } catch (error) {
      // 잠금은 이미 우리 것이다. 여기서 놓지 않으면 다음 실행이 TTL 만큼 막힌다 —
      // 순서를 바꾸면서 새로 생긴 유일한 실패 경로다.
      await admission.release().catch(() => undefined);
      // 4차 QA 검토 M1: 대화 파일을 읽을 수 없는 이유(잠금 · 권한)를 화면 언어로 말한다.
      if (error instanceof SessionFileBlockedError) throw new Error(error.localized[noticeLanguage() === "ko" ? "ko" : "en"]);
      throw error;
    }
    // 4차 QA 검토 M2: 홈 아래 대화 폴더를 쓸 수 없어 휘발성 자리를 쓰는 동안은 실행마다 알린다(사용자 결정: 휘발 + 경고).
    const volatileSession = sessionStore.takeVolatileNotice();
    if (volatileSession) {
      const text = volatileSession[noticeLanguage() === "ko" ? "ko" : "en"];
      process.stderr.write(`[session] ${text}\n`);
      pendingHostNotices.push(text);
    }
    /*
     * QA v46 BUG-004: 대화가 복구됐으면 **말한다.**
     *
     * 복구 자체는 잘 동작했다 — 원본을 `…corrupted.<시각>` 로 챙기고 새로 시작한다. 그런데
     * 실행 출력에 그 사실이 한 줄도 없어서(실측 4/4), 사용자가 보는 것은 "대화가 통째로
     * 사라졌다" 였다. 보관본이 바로 옆에 있는데 그것을 알 방법이 없었다.
     */
    /*
     * Plan 172 §8.3: 세션 적재 직후 압축 블록 조정 — 이 파일 경로를 `sessions.last_session_file` 로 남기고, 이 파일이 만든 미완 · 메모리 블록을
     * 저장된 세션 파일의 렌더 참조로 판정한다. 블록 모드(blocks=auto)가 아니면 손잡이만 만들고 아무것도 열지 · 쓰지 않는다(D-14).
     */
    const compressionHandle = contextStoreHandleFor({ settings: this.settings, workspaceRoot, contextStoreHost: this.contextStoreHost() });
    await reconcileCompressionAfterLoad(compressionHandle, this.settings, session, sessionStore.path);
    const recovered = sessionStore.lastRecovery();
    if (recovered) {
      const reason = recovered.kind === "corrupted"
        ? "이 대화 파일을 읽을 수 없어"
        : "이 파일에 다른 작업공간/프로필의 대화가 들어 있어";
      /*
       * QA v47 BUG-001: 보관본이 **목록에 올랐으면 그렇게 말한다.**
       *
       * 예전에는 어느 경우든 파일 경로만 알렸다. 경로는 그 순간 stdout 에만 흐르고,
       * 나중에 대화를 찾으려는 사용자에게는 제품 안에 아무 단서도 남지 않았다.
       * 이제 승격된 경우에는 `sessions list` 로 다시 찾을 수 있으므로 그 방법을 알린다.
       */
      const where = recovered.sessionId
        ? `이전 대화는 목록에 남겨 두었습니다 — sessions list 에서 ${recovered.sessionId}, 이어가려면 --session ${recovered.archivedPath}`
        : `이전 내용은 그대로 보관했습니다: ${recovered.archivedPath}`;
      process.stderr.write(`[session] ${reason} 새 대화로 시작합니다. ${where}\n`);
      // 화면에도 — 손상만. 다른 작업공간 · 프로필 대화를 옮긴 일은 VS Code 도 상태 표시줄에 잠깐 남기는 소음 수준이라 화면 카드로 올리지 않는다.
      if (recovered.kind === "corrupted") pendingHostNotices.push(describeSessionRecovery(recovered, noticeLanguage()));
    }

    /*
     * Plan 123 F-03 · Plan 122 §5.2 (RC-03) — 이 배관은 위로 옮겼다(QA v47 BUG-005).
     *
     * `leaseLostError` 는 심장박동이 이 프로세스의 소유를 더 이상 확인하지 못할 때 세워지고,
     * 아래 프롬프트·자동이어가기·검증 루프가 그것을 보고 멈춘다. `activeController` 는
     * RuntimeController 가 생긴 뒤에 대입되므로, 실행 도중 콜백이 떠도 진행 중인
     * 제공자/도구 호출을 끊을 수 있다. 잠금은 아래 finally 에서 해제한다.
     */
    // Plan 122 §5.7 (shadow): accumulate this drive's recovery signals (provider requests, idle/network
    // retries, auto-continues, verifier retries) in one ledger, then emit a breakdown at drive end. §6.4:
    // shadow only — it counts and logs, it does not yet block any recovery.
    const driveLedger = new DriveRecoveryLedger();
    /*
     * 이 실행의 되돌리기 체크포인트를 아직 커밋하지 않았으면 그 일을 담는다 (2026-10-22 QA 후속, 출시 판정 리뷰 review20-final 4). 정상 경로는
     * 실행 끝에서 커밋하고 비운다. 예외로 그 줄을 건너뛰면 아래 finally 가 커밋한다 — 안 그러면 실행 중에 쓴 열린 기록이 이 프로세스가 끝날
     * 때까지 "open — still running" 으로 남아 되돌릴 수 없다.
     */
    let commitPendingUndo: (() => Promise<unknown>) | undefined;
    try {
    await runSessionLifecycle(workspaceRoot, this.settings, "sessionStart", session.id); // Plan 55 §6
    const completionBaseline = await captureCompletionBaseline(this.settings.completionVerification, workspaceRoot).catch(() => undefined);
    // Plan 57: persistent execution log + continuity checkpoint. Best-effort; never blocks the run.
    // GUI_Plan 46 S4: `createRunExecutionLog` is the shared gate (enabled + maxEntryBytes + level), so
    // the CLI, VSIX and desktop hosts cannot end up recording at different detail levels.
    const execLog = createRunExecutionLog(this.settings, workspaceRoot);
    let lastTool: string | undefined;
    let lastError: string | undefined;
    const tapEvent = (event: { type: string; name?: string; message?: string; runId?: string }) => {
      /*
       * QA v47 BUG-003: 서버가 다른 모델로 답했다는 사실을 붙든다.
       *
       * `execLog` 가드보다 **위**에 둔다 — 실행 로그를 끄고 돌리는 쪽(스크립트·CI)이야말로
       * 종료 코드로만 판단하는 쪽이라, 거기서 판정이 꺼지면 고친 의미가 없다.
       */
      if (event.type === "status" && isServedModelMismatchNotice(event.message)) servedModelMismatched = true;
      if (!execLog) return;
      if (event.type === "tool-result" || event.type === "tool-call") lastTool = event.name;
      if (event.type === "tool-error" || event.type === "error") lastError = event.message;
      void execLog.recordEvent(event as never, session.id).catch(() => undefined);
    };

    // Host-startup recovery: background workers from a prior CLI run cannot still be in
    // flight (this is a fresh process), so reap any running/pending records older than
    // the configured stale timeout. Best-effort — store errors are logged to stderr but
    // do not block the new run.
    await new WorkerTaskStore(statePaths.workerTasks)
      .recoverOrphanedRunning(
        this.settings.backgroundTasks.staleTimeoutMs,
        new Date(),
        statePaths.agents,
      )
      .catch((error: unknown) => {
        const message = error instanceof Error ? error.message : String(error);
        process.stderr.write(`worker task recovery failed: ${message}\n`);
      });
    // Release write scopes held by agent records abandoned by a prior (now-dead) CLI process so
    // /agents status and merge inputs stay honest. Overlap no longer blocks creation, so this is
    // hygiene rather than a hard requirement. Best-effort.
    await new ParallelAgentTaskStore(statePaths.agents)
      .recoverStaleAgents(this.settings.backgroundTasks.staleTimeoutMs, new Date())
      .catch(() => undefined);
    /*
     * Plan 137: 승인·질문 대기소. `--interactive-control` 이 켜졌을 때만 만든다 — 만들지
     * 않으면 두 핸들러의 대기 갈래가 통째로 없는 것과 같아, 옵트인이 꺼진 실행은 오늘과
     * 동일한 경로를 탄다(수용 기준 5).
     *
     * 조종 채널은 **사람이 터미널 앞에 없을 때만** 폴링되므로(`startInputs`) 그 조건도 같이
     * 본다. TTY 실행은 이미 사람에게 직접 물을 수 있어 이 채널이 필요 없다.
     *
     * Plan 141 ②-B: `webview` 도 같은 쪽이다. 여기가 `=== "json"` 으로 남아 있으면 네 번째
     * 호스트에서 **승인 카드를 눌러도 아무 일이 없다** — 화면은 멀쩡한데 답이 갈 길이 없다.
     */
    const interactiveControlEnabled = Boolean(this.options.interactiveControl) && isHostDriven(this.options.outputFormat);
    const pendingInteractions = interactiveControlEnabled ? new PendingInteractions() : undefined;
    const interactiveControlTimeoutMs = this.options.interactiveControlTimeoutMs ?? 300_000;
    let approvalStalled = false;
    const cliPrompter = new CliPermissionPrompter({
      yes: this.options.yes ?? false,
      json: isHostDriven(this.options.outputFormat),
      nonInteractiveAction: this.settings.permissions.nonInteractive?.defaultAction,
      pending: pendingInteractions,
      interactiveControlTimeoutMs,
      onApprovalStalled: (count) => {
        const language = resolveLanguageSetting(this.settings.language, this.options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale);
        const message = approvalStalledMessage(count, language === "ko" ? "ko" : "en");
        // 끝낸 실행을 자동 이어가기가 다시 살리면 카드가 끝없이 뜬다(실측: 8초에 8장). 아래 이어가기 · 검증 루프가 이 표시를 본다.
        approvalStalled = true;
        renderer.event({ type: "error", timestamp: new Date().toISOString(), runId: controller.currentRunId ?? "approval-stalled", message, fatal: true });
        controller.abort(new Error(message));
      },
    });
    const cliQuestionHandler = new CliQuestionHandler({
      unanswered: cliPrompter,
      json: isHostDriven(this.options.outputFormat),
      answer: this.options.answer,
      autoAnswerDefault: this.options.autoAnswerDefault,
      pending: pendingInteractions,
      interactiveControlTimeoutMs,
      // R3-001: 게이트 · 계획 · 슬래시가 핸들러를 직접 부르는 질문도 호스트에 카드로 나간다 (도구 경로는 `announced` 로 겹치지 않는다).
      announce: (event) => { renderer.event(event); tapEvent(event); },
      currentRunId: () => controller.currentRunId,
    });
    const undoStore = new RunUndoStore(statePaths.undo);
    const undoManager = new RunUndoManager(workspaceRoot, undoStore, this.settings.undo);
    // Scope goal/plan stores to the resolved workspaceRoot so that --cwd, multiple workspaces,
    // and VSIX hosts each get their own {goals,plans}.json instead of sharing the process cwd or
    // home-directory fallback. 1.8.0: that file lives in the workspace's central data folder
    // (`statePaths`, prepared above), not in `<workspace>/.connect-code`.
    // Plan 59: wire WorkflowStore so stage transitions emit workflow-update events to the execution log.
    const wfStore = new WorkflowStore(workspaceRoot, (record) => {
      const event = {
        type: "workflow-update" as const,
        timestamp: new Date().toISOString(),
        runId: "slash",
        workflowId: record.id,
        kind: record.kind,
        status: record.status,
        currentStage: record.stages.find((s) => s.status === "running")?.name ?? record.stages.find((s) => s.status === "pending")?.name ?? "-",
        stages: record.stages.map((s) => ({ name: s.name, status: s.status })),
        evidenceCount: record.evidenceCount,
        errorMessage: record.status === "failed" ? (record.meta?.errorMessage as string | undefined) : undefined,
      };
      tapEvent(event);
    });
    // Host-startup recovery (zombie workflows): autopilot/workflow handlers run synchronously within
    // one CLI process, so any workflow still "active" here was abandoned by a prior (now-dead) process.
    // Mark them failed so the UI/`/workflow status` reflect reality instead of a non-running "active"
    // pipeline. Best-effort; runs before this process starts any new workflow. (Plan: zombie-workflow C)
    await wfStore.reconcileStaleActive(session.id).catch((error: unknown) => {
      process.stderr.write(`workflow reconciliation failed: ${error instanceof Error ? error.message : String(error)}\n`);
    });
    const goalStore = new GoalStore(statePaths.goals);
    const planStore = new PlanStore(statePaths.plans);
    const multiEditStore = new MultiEditStore(statePaths.multiEdit);
    // Plan 107 (F-4): same zombie reconciliation as wfStore.reconcileStaleActive above, extended to
    // the plan/goal/multi-edit stores — a "running"/in-flight record with no live drive loop behind
    // it (host crashed/killed mid-run) used to sit "active" forever with nothing executing.
    await goalStore.reconcileStaleRunning().catch((error: unknown) => {
      process.stderr.write(`goal reconciliation failed: ${error instanceof Error ? error.message : String(error)}\n`);
    });
    await planStore.reconcileStaleRunning().catch((error: unknown) => {
      process.stderr.write(`plan reconciliation failed: ${error instanceof Error ? error.message : String(error)}\n`);
    });
    // 2026-11-04 QA BUG-031: 손상된 저장 파일을 보관했으면 한 줄로 알린다(json 의 stdout 은 건드리지 않는다).
    for (const notice of [goalStore.takeRecoveryNotice(), planStore.takeRecoveryNotice()]) {
      if (notice) process.stderr.write(`${localizeRuntimeMessage(notice, resolveLanguageSetting(this.settings.language, Intl.DateTimeFormat().resolvedOptions().locale))}\n`);
    }
    await multiEditStore.reconcileStaleInFlight().catch((error: unknown) => {
      process.stderr.write(`multi-edit reconciliation failed: ${error instanceof Error ? error.message : String(error)}\n`);
    });
    // Plan 116 F-8: same zombie reconciliation extended to sub-agent worker records — a
    // pending/running ParallelAgentTask whose recorded pid is verifiably no longer alive (prior host
    // process died mid-orchestration) is marked failed/orphaned so it does not sit "running" forever
    // with no live monitor behind it. Ownership-unverifiable records (no pid, or pid alive/ambiguous)
    // are left untouched — recoverStaleAgents' timestamp-based path still reclaims genuinely stale ones.
    await new ParallelAgentTaskStore(statePaths.agents).reconcileOrphaned().catch((error: unknown) => {
      process.stderr.write(`agent reconciliation failed: ${error instanceof Error ? error.message : String(error)}\n`);
    });
    const context = {
      settings: this.settings,
      session,
      sessions: sessionStore,
      goalStore,
      planStore,
      multiEditStore,
      workflowStore: wfStore,
      undoStore,
      undoManager,
      trustStore: new TrustStore(),
      secrets,
      version: CONNECT_CODE_VERSION,
      prompter: cliPrompter,
      questionHandler: cliQuestionHandler,
      // Plan 123 F-05: expose this drive's shadow recovery ledger to slash commands so /plan-execute
      // (runPlanLoop → PlanOrchestrator) attributes plan-phase retries and router failovers.
      driveLedger,
      // Plan 168 §15: CLI 규칙 — 작업공간은 `--cwd`(없으면 cwd), 홈 · 파일시스템 루트면 저장소 없음. 작업자는 플래그로 끈다.
      contextStoreHost: this.contextStoreHost(),
    };
    // Plan 135 D-3: JSON 렌더러도 화면 언어를 받는다. 종전에는 이 경로만 번역을 지나지 않아
    // JSON 을 읽는 호스트에는 영어만 도착했다.
    /*
     * Plan 141 ②-B: 세 번째 렌더러.
     *
     * `webview` 는 엔진 이벤트를 **웹뷰 메시지로 번역해서** 낸다. 네 번째 호스트(VS2022)가
     * 그 줄을 그대로 WebView2 에 넣기만 하면 되도록 — 번역을 C# 에 두면 이 저장소의 세 번째
     * 번역 사본이 된다.
     */
    const renderer = this.options.outputFormat === "webview"
      // Plan 141 ②-C: 카드의 카운트다운은 **엔진이 실제로 쓸 값**에서 온다. 두 곳에서
      // 따로 정하면 화면은 10분을 세는데 엔진은 5분에 포기하는 식이 된다 — 그때 사용자는
      // 카운트다운이 절반에서 조용히 사라지는 것을 본다.
      ? new WebviewRenderer(this.settings, this.options.hostLanguage, interactiveControlTimeoutMs)
      : this.options.outputFormat === "json" ? new JsonRenderer(this.settings.language) : new TtyRenderer(this.settings.language);
    const flushHostNotices = (): void => {
      const texts = pendingHostNotices.splice(0);
      if (renderer instanceof WebviewRenderer) for (const text of texts) renderer.notice(text);
    };
    flushHostNotices();
    let activeQueueStats: { queued: number; injected: number; abortedRedirect: number } | undefined;
    const controller = new RuntimeController({
      interruptMode: this.options.interruptMode ?? "queue",
      queueControlFile: this.options.queueControlFile,
      outputFormat: this.options.outputFormat,
      // Plan 137: 핸들러와 **같은** 대기소를 쓴다. 다른 것을 쓰면 답이 아무도 기다리지
      // 않는 곳으로 배달된다.
      pendingInteractions,
      onTtyLineSetup: (handler) => {
        stdinArbiter.setControlHandler(handler);
        return () => stdinArbiter.setControlHandler(undefined);
      },
      onQueueEvent: (event: RuntimeQueueEvent) => {
        if (activeQueueStats) {
          if (event.action === "injected") activeQueueStats.injected += 1;
          if (event.action === "added") {
            if (event.item.mode === "abort-redirect") activeQueueStats.abortedRedirect += 1;
            else if (event.item.mode === "inject") activeQueueStats.injected += 1;
            else activeQueueStats.queued += 1;
          }
        }
        renderer.queue(event);
      },
    });
    activeController = controller;
    // Graceful shutdown: abort the active run on SIGINT/SIGTERM so detached worker process
    // groups are killed via the abort chain instead of being orphaned by a hard exit. `once`
    // keeps a second Ctrl+C an immediate exit — 4차 QA: 다만 그 즉시 종료가 lease 파일을 남겨 다음 실행이 30초 "이미 진행 중" 이었다.
    // 둘째 신호는 자기 lease 만 동기로 지우고(남의 것은 두고) 130 으로 끝낸다.
    let interrupted = false;
    const onSignal = () => {
      interrupted = true;
      process.once("SIGINT", () => {
        admission.releaseSyncBestEffort();
        process.exit(130);
      });
      controller.abort();
      // 2026-11-04 QA BUG-030: 승인 · 질문 프롬프트의 입력 대기는 abort 를 듣지 않아 첫 Ctrl+C 가 먹지 않았다(승인 3/3, 질문 2/2). 거절 · 취소로 끝낸다.
      cancelPendingReadLines();
    };
    process.once("SIGINT", onSignal);
    process.once("SIGTERM", onSignal);
    const recorder = this.createMemoryRecorder(workspaceRoot);
    const createHandle = (promptText: string) =>
      recorder?.createHandle({
        profileLabel: profile.label,
        engine: profile.engine,
        model: profile.model,
        mode: this.settings.mode,
        permissionMode: this.settings.permissions.defaultMode,
        prompt: promptText,
        sessionId: session.id,
      });
    // Plan 102 (F-3): `isReentrant` marks a `next` derived from a slash `kind:"run"` result — a
    // system-generated continuation prompt (skill/compat-command body, multi-edit resume status),
    // never the user's own typed text. Only such prompts skip the Plan 101 unregistered-keyword
    // check; a fresh user prompt or a genuinely queued user message always gets it.
    /*
     * R183-07 검토 후속: 차례마다 "이 실행이 처리하는 화면 지시의 id" 를 웹뷰 렌더러에 준다(`streamStart.promptIds`). 웹뷰 출력이면 언제나 —
     * `--prompt-id` 없이 뜬 실행(이어서 하기 · `submitPrompt`)의 첫 차례는 빈 배열이다(2차 검토 N3: 예전에는 그 프로세스 전체가 옛 동작이었다).
     * 체계가 시작한 차례도 빈 배열이다.
     */
    const idAware = this.options.outputFormat === "webview";
    const initialPromptIds = (this.options.promptIds ?? []).filter(isPromptClientId);
    const setTurnPromptIds = (ids: string[] | undefined): void => {
      if (renderer instanceof WebviewRenderer) renderer.setTurnPromptIds(idAware ? (ids ?? []) : undefined);
    };
    const drainedPromptIds = (batch: { items: Array<{ clientId?: string; clientIds?: string[] }> }): string[] => batch.items.flatMap(promptClientIdsOf);
    let next: { text: string; model?: string; isReentrant?: boolean; promptIds?: string[] } | undefined = { text: prompt, model: this.options.model, promptIds: initialPromptIds };

    // Undo: open a checkpoint for this invocation (unless it is itself an undo/redo command).
    // Auto-continue and slash kind:"run" chaining fold into this single checkpoint.
    const undoTracker = isUndoFamilyCommand(prompt) ? undefined : await undoManager.startPrompt(prompt, session, this.settings.mode, profile.id).catch(() => undefined);
    let lastRunId: string | undefined;
    if (undoTracker) {
      // Plan 171 §4.1: 커밋한 체크포인트의 파일 항목을 저널에(저널이 꺼져 있으면 아무 일도 안 한다).
      commitPendingUndo = async () => {
        const committed = await undoManager.commit(session, lastRunId);
        await journalUndoCheckpoint(contextStoreHandleFor({ settings: this.settings, workspaceRoot, contextStoreHost: this.contextStoreHost() }), committed);
        return committed;
      };
    }

    // autoResumeOnStartup: if a running plan or goal exists for this session, inject a resume
    // command before the user's initial prompt so the paused workflow continues automatically.
    const autoResumeCommands = await resolveAutoResumeCommands(this.settings, context.planStore, context.goalStore, session.id, context.multiEditStore, prompt);
    if (autoResumeCommands.length > 0) {
      const isAlreadyResume = isWorkflowResumeCommand(next.text);
      if (!isAlreadyResume) {
        // Push the user's original prompt to the queue; run the resume command(s) first.
        // 첫 지시가 여럿을 합친 것(못 읽은 지시를 다시 띄운 실행)이면 id 전부를 싣는다 — 하나만 실으면 실제로 실행된 나머지 말풍선이
        // 드라이브 끝에 "실행되지 않음" 으로 남았다(3차 검토 M1, 다시 보내면 두 번 실행).
        controller.queue.enqueueFront(next.text, "queue", next.model, false, initialPromptIds);
      }
      // Enqueue additional resume commands (goal, if any) behind the primary one.
      for (let i = autoResumeCommands.length - 1; i >= 1; i--) {
        controller.queue.enqueueFront(autoResumeCommands[i], "queue");
      }
      next = { text: autoResumeCommands[0] };
    }

    let exitCode = 0;
    let turnIndex = 0;
    while (next && !leaseLostError) {
      const currentPrompt: string = next.text;
      const currentModel = next.model;
      const currentIsReentrant: boolean = next.isReentrant ?? false;
      setTurnPromptIds(next.promptIds);
      // 앞 차례의 `streamEnd` 가 웹뷰의 실행 표시를 껐다 — 드라이브는 계속되므로 다시 켠다. 그 사이 친 지시가 새 지시가 아니라 대기 지시로 간다(R183-07 검토 #1).
      if (turnIndex > 0 && renderer instanceof WebviewRenderer) renderer.nextTurnStarting(controller.queue.list().length);
      turnIndex += 1;
      next = undefined;
      // Long-running slash commands (/goal resume, /plan-execute resume) need to stream
      // permission/question/tool events live and respect Ctrl+C. Wrap every slash
      // invocation in a controller run so the host abort signal and renderer event sink
      // are wired through SlashCommandContext.
      //
      // slashHandle is created lazily: only when an event fires during slash execution
      // OR when the slash command returns a result. This prevents a redundant handle from
      // being allocated for non-slash prompts (which create their own handle below).
      const slashAbort = controller.startRun();
      // `abort` 는 실행 중일 때만 듣는다(`RuntimeController`). 실행 전에 끊겼으면 지금 건다 (독립 검토 M3).
      if (outputClosed) controller.abort(new Error("Output pipe closed."));
      controller.startInputs();
      // Plan 122 §5.4/§5.8 (shadow): measure this drive's provider-request overlap from a clean slate.
      if (execLog) sharedProviderRequestCoordinator.reset();
      let slashHandle: ReturnType<typeof createHandle> | undefined;
      let slash: Awaited<ReturnType<ReturnType<typeof createDefaultSlashCommandRegistry>["execute"]>>;
      try {
        /*
         * 슬래시가 돌려준 `kind:"run"` 은 모델에게 보낼 프롬프트다 — 다시 슬래시로 처리하지 않는다 (2026-11-04 QA BUG-001). `/ponytail-audit` 은 같은 글을
         * 돌려주므로 종전에는 모델을 한 번도 부르지 않고 끝없이 돌았다(.claude/commands 끼리 서로 부르는 본문도 같다).
         */
        slash = currentIsReentrant ? undefined : await createDefaultSlashCommandRegistry().execute(
          currentPrompt,
          {
            ...context,
            // 슬래시로 도는 실행(`/plan-execute` · `/goal` · `/autopilot` …)의 단계 런타임도 이 호출의 체크포인트에 쓴다 — 없으면 `/undo` 가 대화만 되감았다 (BUG-002).
            mutationTracker: undoTracker,
            // Forward cliPath so /goal resume, /plan-execute resume, and /agents start can
            // spawn subagent workers using the correct CLI binary even when CONNECT-Code is
            // invoked from a workspace whose cwd does not contain out/cli.js.
            cliPath: resolveCliPath(),
            // 4차 QA Q4-21: 글만 돌려주는 명령(`/storage`)은 호스트 화면 언어(VS2022 의 `--host-language`)를 따른다. 단계 런타임 언어는 바꾸지 않는다.
            displayLanguage: resolveLanguageSetting(this.settings.language, this.options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en",
            abortSignal: slashAbort,
            emit: (event) => {
              if (!slashHandle) slashHandle = createHandle(currentPrompt);
              controller.currentRunId = event.runId;
              slashHandle?.event(event);
              renderer.event(event);
              // Plan 122 RC-11: the slash/Autopilot branch must also persist provider/tool/permission
              // events to the execution log, not just the direct-chat branch — otherwise an Autopilot
              // run leaves only the slash-command entry and its internal events are unauditable.
              tapEvent(event);
            },
          },
        );
      } finally {
        controller.stopInputs();
        controller.finishRun();
        // Plan 122 §5.8 (shadow telemetry): record client-observed provider-request overlap for this drive.
        const laneOverlap = sharedProviderRequestCoordinator.describeOverlap();
        if (laneOverlap) void execLog?.record({ kind: "provider-lane", sessionId: session.id, status: "shadow", summary: laneOverlap }).catch(() => undefined);
      }
      if (slash) {
        if (!slashHandle) slashHandle = createHandle(currentPrompt);
        const slashFailed = slashResultExitCode(currentPrompt, slash, { eventDrivenHost: interactiveControlEnabled }) === 1;
        renderer.slash(slash);
        // 4차 QA N5: json 출력은 모델 실행이 아니어도 summary 로 끝난다(`slash-result` 는 그대로, 그 뒤에 더한다).
        if (renderer instanceof JsonRenderer) renderer.slashSummary(slash, slashFailed);
        noteSaveRelocation(); // `/clear` · `/session` 같은 슬래시가 대화를 저장하다 물러났을 수 있다.
        flushHostNotices();
        await this.safeAppendMemory(
          recorder,
          slashHandle?.finish({
            runId: `run-${Date.now()}`,
            stopReason: slash.kind === "error" ? "tool_error" : "final_answer",
            success: slash.kind !== "error",
            text: slash.kind === "text" ? slash.text : slash.kind === "error" ? slash.message : JSON.stringify(slash),
            iterations: 0,
          })
        );
        // 계획 · 목표의 멈춤 · 실패도 1 이다 — `slashResultExitCode` 머리말 (2026-10-22 QA 후속, C-BUG-006).
        if (slashFailed) exitCode = 1;
        if (slash.kind === "run") next = { text: slash.prompt, isReentrant: true, promptIds: [] };
        const drained: ReturnType<typeof drainQueuedPromptBatch> = next ? undefined : drainQueuedPromptBatch(controller.queue);
        next = next ?? (drained ? { text: drained.text, model: drained.model, promptIds: drainedPromptIds(drained) } : undefined);
        continue;
      }
      const environment = await createRuntimeEnvironment({
        settings: this.settings,
        secrets,
        workspaceRoot,
        session,
        trustStore: context.trustStore,
        planStore: context.planStore,
        prompter: cliPrompter,
        questionHandler: cliQuestionHandler,
        cliPath: resolveCliPath(),
        contextStoreHost: this.contextStoreHost(),
      });
      if (undoTracker) environment.toolExecutor.setMutationTracker(undoTracker);
      const handle = createHandle(currentPrompt);
      activeQueueStats = { queued: 0, injected: 0, abortedRedirect: 0 };
      const abortSignal = controller.startRun((text) => environment.runtime.steer(text));
      if (outputClosed) controller.abort(new Error("Output pipe closed."));
      controller.startInputs();
      let summary: Awaited<ReturnType<typeof environment.runtime.run>>;
      try {
          summary = await environment.runtime.run({ prompt: currentPrompt, sessionId: session.id, abortSignal, model: currentModel }, (event) => {
          controller.currentRunId = event.runId;
          handle?.event(event);
          renderer.event(event);
          tapEvent(event);
        });
      } finally {
        controller.stopInputs();
        controller.finishRun();
      }
      recordDriveRun(driveLedger, summary); // §5.7 shadow accounting
      await sessionStore.save(session);
      noteSaveRelocation();
      // Plan 172 §8.5: 저장이 성공했다 — 이 뷰가 렌더로 참조하는 블록을 `durable` 로(블록 모드가 아니면 아무것도 하지 않는다).
      bindCompressionAfterSave(compressionHandle, this.settings, session, sessionStore.path);
      void execLog?.writeLastRun({ runId: summary.runId, sessionId: session.id, promptSummary: currentPrompt.slice(0, 200), stopReason: summary.stopReason, lastTool, lastError, finishedAt: new Date().toISOString() }).catch(() => undefined);
      // Plan 115 (R-6): fire-and-forget tapEvent() writes must have landed before MemoryRecorder.append
      // checks "which log files exist" (R-1) — otherwise the pointer can miss events from this very run.
      await execLog?.flush();
      await this.safeAppendMemory(recorder, handle?.finish(summary, hasSteering(activeQueueStats) ? activeQueueStats : "none"));
      renderer.summary(summary);
      flushHostNotices(); // 답 다음에 — 실행 중 말풍선 사이에 끼지 않는다.
      const redirected = summary.stopReason === "aborted" && activeQueueStats.abortedRedirect > 0;
      activeQueueStats = undefined;
      if (!summary.success && !redirected) exitCode = 1;

      // Auto-continue: if enabled and the run ended in a recoverable state (or produced
      // continuation hints from stop hooks like TodoContinuation/EmptyResponseRecovery),
      // re-queue a continuation prompt up to maxAutoContinues times.
      /*
       * 2026-11-04 QA BUG-032: 명시한 `--max-iterations` 는 auto-continue 를 포함한 전체 상한이다. 실행마다 새로 세어 곱해졌고(기본 maxAutoContinues 99), `--max-iterations 3` 이
       * 300초에도 끝나지 않았다(도구 호출 148회). 플래그가 없거나 위임 작업자면(그쪽 값은 한 실행의 예산이다 — SubagentRunner) 종전 그대로다.
       */
      const iterationCap = this.options.maxIterations !== undefined && !process.env.CONNECT_CODE_WORKER_INSTANCE_ID ? this.options.maxIterations : undefined;
      let iterationsUsed = summary.iterations ?? 0;
      const iterationsLeft = (): number => (iterationCap === undefined ? Number.POSITIVE_INFINITY : iterationCap - iterationsUsed);
      if (this.settings.runtime.autoContinueUntilComplete) {
        let autoContinues = 0;
        const maxContinues = this.settings.runtime.maxAutoContinues;
        const seenContinuationAttempts = new Map<string, number>();
        let previousAutoText = summary.text;
        let recoveryAttempts = 0;
        // When set, the next iteration uses this recovery hint instead of the run's own continuation,
        // nudging the agent to break out of a repeated-answer loop rather than hard-stopping it.
        let pendingRecoveryPrompt: string | undefined;
        while (
          autoContinues < maxContinues &&
          iterationsLeft() > 0 &&
          !leaseLostError &&
          !approvalStalled &&
          !outputClosed && // 실행 사이에 끊기면 스트림은 다시 알리지 않는다 — 받을 쪽 없이 도구까지 돌면 안 된다 (독립 검토 M3).
          (pendingRecoveryPrompt ||
            Boolean(summary.continuation) ||
            (summary.continuationHints?.length ?? 0) > 0 ||
            (!summary.success && isAutoContinuable(summary.stopReason)))
        ) {
          // A pending recovery nudge overrides the structured continuation for this one iteration.
          const structuredContinuation = pendingRecoveryPrompt ? undefined : summary.continuation;
          if (structuredContinuation && !acceptRuntimeContinuation(structuredContinuation, seenContinuationAttempts)) break;
          autoContinues += 1;
          const continuePrompt = pendingRecoveryPrompt ?? structuredContinuation?.prompt ?? summary.continuationHints?.[0] ?? "Continue from the previous incomplete run.";
          pendingRecoveryPrompt = undefined;
          const continueHandle = createHandle(continuePrompt);
          setTurnPromptIds([]); // 체계가 시작한 차례 — 대기 지시의 표시를 떼지 않는다
          activeQueueStats = { queued: 0, injected: 0, abortedRedirect: 0 };
          const continueAbort = controller.startRun((text) => environment.runtime.steer(text));
          controller.startInputs();
          try {
            summary = await environment.runtime.run(
              {
                prompt: continuePrompt,
                sessionId: session.id,
                abortSignal: continueAbort,
                model: currentModel,
                continuation: structuredContinuation,
                ...(iterationCap !== undefined ? { maxIterations: iterationsLeft() } : {}),
              },
              (event) => { controller.currentRunId = event.runId; continueHandle?.event(event); renderer.event(event); tapEvent(event); },
            );
          } finally {
            controller.stopInputs();
            controller.finishRun();
          }
          recordDriveRun(driveLedger, summary); // §5.7 shadow accounting
          iterationsUsed += summary.iterations ?? 0;
          driveLedger.record("continuations");
          await sessionStore.save(session);
          noteSaveRelocation();
          bindCompressionAfterSave(compressionHandle, this.settings, session, sessionStore.path);
          await execLog?.flush();
          await this.safeAppendMemory(recorder, continueHandle?.finish(summary, "none"));
          renderer.summary(summary);
          flushHostNotices();
          activeQueueStats = undefined;
          // No-progress guard: if this auto-continue produced the SAME answer as the previous turn,
          // re-running with the same prompt only repeats it. Rather than hard-stopping, first nudge the
          // agent with a recovery hint (up to MAX_NO_PROGRESS_RECOVERIES times) so it can change
          // approach and recover on its own; only stop if it keeps repeating despite the nudge.
          const repeated = summary.text.trim().length > 0 && summary.text.trim() === previousAutoText.trim();
          previousAutoText = summary.text;
          if (repeated) {
            if (recoveryAttempts < MAX_NO_PROGRESS_RECOVERIES && autoContinues < maxContinues) {
              pendingRecoveryPrompt = noProgressRecoveryHint(recoveryAttempts); // escalating hint
              recoveryAttempts += 1;
              continue;
            }
            break; // still repeating after recovery nudges → stop
          }
          recoveryAttempts = 0; // progress was made → refill the recovery budget
        }
        if (iterationCap !== undefined && iterationsLeft() <= 0 && !summary.success) {
          process.stderr.write(`${localizeRuntimeMessage(`--max-iterations ${iterationCap}: reached the total iteration limit, including auto-continue; stopping.`, resolveLanguageSetting(this.settings.language, Intl.DateTimeFormat().resolvedOptions().locale))}\n`);
        }
        // Reconcile exitCode with the final run outcome.
        if (summary.success) exitCode = 0;
        else if (!summary.success) exitCode = 1;
      }

      if (summary.success && !outputClosed && !approvalStalled) {
        // Plan 117 F-04: the post-run completion verifier runs outside any active run window, so a
        // Ctrl+C here previously had no AbortController to hit and the verifier ran its full timeout.
        // Wrap each invocation in a start/finishRun pair so the SIGINT handler's controller.abort()
        // kills the verifier process tree immediately, mirroring the Goal/Plan loops.
        const runVerifier = async () => {
          const verifierAbort = controller.startRun();
          try {
            return await runConfiguredCompletionVerifier(this.settings.completionVerification, workspaceRoot, completionBaseline, 4000, verifierAbort);
          } finally {
            controller.finishRun();
          }
        };
        let completion = await runVerifier();
        let verificationRetries = 0;
        while (
          completion.configured &&
          !completion.ok &&
          !leaseLostError &&
          !outputClosed &&
          !approvalStalled &&
          iterationsLeft() > 0 &&
          this.settings.runtime.autoContinueUntilComplete &&
          verificationRetries < this.settings.completionVerification.maxVerificationRetries
        ) {
          verificationRetries += 1;
          const recoveryPrompt = completionVerificationRecoveryPrompt(completion.command, completion.output);
          const recoveryHandle = createHandle(recoveryPrompt);
          setTurnPromptIds([]); // 체계가 시작한 차례
          activeQueueStats = { queued: 0, injected: 0, abortedRedirect: 0 };
          const recoveryAbort = controller.startRun((text) => environment.runtime.steer(text));
          controller.startInputs();
          try {
            summary = await environment.runtime.run(
              { prompt: recoveryPrompt, sessionId: session.id, abortSignal: recoveryAbort, model: currentModel, ...(iterationCap !== undefined ? { maxIterations: iterationsLeft() } : {}) },
              (event) => { controller.currentRunId = event.runId; recoveryHandle?.event(event); renderer.event(event); tapEvent(event); },
            );
          } finally {
            controller.stopInputs();
            controller.finishRun();
          }
          recordDriveRun(driveLedger, summary); // §5.7 shadow accounting
          iterationsUsed += summary.iterations ?? 0;
          // Plan 123 F-05: this is the completion-VERIFICATION retry loop, not a plan-phase retry —
          // record it under the correct counter. `phaseRetries` is now recorded by PlanOrchestrator.
          driveLedger.record("verificationRetries");
          await sessionStore.save(session);
          noteSaveRelocation();
          bindCompressionAfterSave(compressionHandle, this.settings, session, sessionStore.path);
          await execLog?.flush();
          await this.safeAppendMemory(recorder, recoveryHandle?.finish(summary, "none"));
          renderer.summary(summary);
          flushHostNotices();
          activeQueueStats = undefined;
          if (!summary.success) break;
          completion = await runVerifier();
        }
        if (completion.configured && !completion.ok && !interrupted) {
          exitCode = 1;
          const message = `Completion verification failed: ${completion.command}\n${completion.output}`;
          const event = { type: "error" as const, timestamp: new Date().toISOString(), runId: summary.runId, message, fatal: true };
          renderer.event(event);
          tapEvent(event);
        } else if (completion.configured && completion.ok) {
          exitCode = 0;
        }
      }

      // 이어가기까지 끝난 뒤에도 끝을 못 봤다 — 다음 메시지와 합쳐져 모델로 가지 않게 대화에 경계를 남긴다 (2026-11-04 QA BUG-014, VS2022 도 이 길이다).
      if (!summary.success && !leaseLostError) {
        const cancelled = summary.stopReason === "aborted";
        appendRunInterruptionMarker(session, { cancelled, redirected: cancelled && redirected, reason: describeRunStop(summary.stopReason, { maxIterations: this.settings.runtime.maxIterations })?.message });
        await sessionStore.save(session);
        noteSaveRelocation();
        flushHostNotices();
      }

      // Plan 107 (F-1): a normal (non-slash) turn can call plan_decompose directly — if it created a
      // plan but nothing drove it (no /plan-execute involved), the record sits "running" forever with
      // nothing executing. Auto-inject a resume so it is not silently orphaned.
      const orphanedPlan = findUndrivenRunningPlan(await planStore.list(), session.id);
      if (orphanedPlan) controller.queue.enqueueFront("/plan-execute resume", "queue", undefined, true);

      // Plan 107 (F-3): if this turn was a multi-edit start turn (pendingStartCheck) that launched no
      // tasks, either re-inject a forced-tool retry once or the plan is already marked failed.
      const multiEditRetryPrompt = await checkMultiEditStartNoOp(multiEditStore, session.id, this.settings.multiEdit);
      if (multiEditRetryPrompt) controller.queue.enqueueFront(multiEditRetryPrompt, "queue", undefined, true);

      lastRunId = summary.runId;
      const drained = drainQueuedPromptBatch(controller.queue);
      next = drained ? { text: drained.text, model: drained.model, promptIds: drainedPromptIds(drained) } : undefined;
    }
    /*
     * 끝을 못 본 실행이면 **"이어서 하기" 를 띄운다** — Plan 159 ① (사용자 보고).
     *
     * > "VS2022에서 정지시 재시작이나 정지시 다시 시작같은 버튼 표시나 재시작기능이
     * > code에 비해 떨어지는것같아"
     *
     * VS Code 는 실행이 실패로 끝날 때마다 `setIncompleteRun()` 으로 그 자리에서 버튼을
     * 띄운다. VS2022 는 같은 웹뷰를 쓰지만 엔진을 이 CLI 로 부르고, 이쪽에서는 그 신호를
     * 낸 적이 없었다 — 그래서 그 버튼은 창을 여는 순간(`ui-init`)에만 떴고, 실행 중에
     * 멈추면 VS 를 껐다 켜야 보였다.
     *
     * **여기가 맞는 자리인 이유**: 프롬프트 루프가 끝난 뒤다. 루프 안에서 내면
     * 자동 이어가기·큐 처리로 곧 이어질 실행에도 "멈췄다" 고 말하게 된다.
     *
     * 판정은 `shouldOfferContinue(session)` — `ui-init` 이 쓰는 바로 그 술어다. 같은 사실을
     * 두 규칙으로 판정하면 "창을 열면 뜨는데 방금 멈췄을 때는 안 뜬다" 가 된다.
     *
     * 호스트가 몰 때만 낸다. 사람이 터미널에서 보는 화면에는 누를 버튼이 없다.
     */
    if (isHostDriven(this.options.outputFormat) && renderer instanceof WebviewRenderer) {
      try {
        const latest = await sessionStore.load();
        if (shouldOfferContinue(latest)) {
          renderer.offerContinue(
            lastRunId ?? latest.id,
            latest.lastStopReason ?? "incomplete",
            "Continue from the previous incomplete run.",
          );
        }
      } catch {
        // 세션을 못 읽으면 버튼을 띄우지 않는다. 안내를 만들려다 실행 종료를 막지 않는다.
      }
    }

    // Undo: finalize the checkpoint for this invocation (no-op when nothing changed). 커밋은 한 번만 — finally 가 다시 하지 않게 비운다.
    if (commitPendingUndo) {
      const commitNow = commitPendingUndo;
      commitPendingUndo = undefined;
      await commitNow().catch(() => undefined);
    }
    await runSessionLifecycle(workspaceRoot, this.settings, "sessionEnd", session.id, session.id, { contextStoreHost: this.contextStoreHost() }); // Plan 55 §6 · Plan 171 session-end 체크포인트
    // Plan 109/111 (Z-A/Z-5): reap any bash-spawned descendants still alive before this CLI process
    // exits — a fresh process next run cannot find or clean these up, so this is the last chance.
    // includeRunning (종합 QA 2026-10-17, J-G): watchdog 이 포기한(raceWithWatchdog) 도구는 아직 끝나지 않아 기록에 끝 시각이
    // 없다 — 기본 flush 는 그 뿌리를 건너뛰었고, 이 프로세스가 내려가면 그 명령을 끝낼 경로가 더는 없다. 뿌리 PID 는 여전히
    // 생성 시각이 맞을 때만 죽인다(레지스트리 경로라 살아 있는 핸들 규칙은 쓰지 않는다). 마감(30 + 20초)은 그대로다.
    await flushBashChildRegistry({ includeRunning: true });
    // Plan 122 §5.7 (shadow): emit this drive's recovery breakdown (skip when nothing was recovered).
    const driveBreakdown = driveLedger.breakdown();
    if (driveBreakdown) {
      void execLog?.record({ kind: "drive-recovery", sessionId: session.id, status: "shadow", summary: driveBreakdown }).catch(() => undefined);
    }
    /*
     * Second Brain: 이 실행이 남긴 raw 노트를 위키 페이지로 컴파일한다 — **세션 lease 를 놓은 뒤에**, 사람이 보는 터미널에서만
     * (QA1029 1.7.4 재검증 CLI-R-007).
     *
     * 예전에는 답을 낸 뒤 lease 를 쥔 채 여기서 모델 요청을 더 보냈다(노트당 최대 약 60초). 실측: 스텁 23초 · 실모델 100초 넘게
     * 프로세스가 살아 있었고, 그동안 곧바로 친 `/undo` 가 "이미 실행 중" 으로 거절됐으며 공유 서버에 사용자가 모르는 요청이 갔다.
     * f8b980a(1.7.3)에도 같았다 — 이 호출은 Plan 96 무렵부터 있었고, 1.7.3 설치 기본값이 `secondBrain.enabled` 를 켜면서 드러났다.
     *
     * - lease: 컴파일은 대화 파일을 건드리지 않는다(볼트에만 쓴다). 대화의 뒷정리(sessionEnd · 자식 프로세스 정리)가 끝났으니 놓는다.
     *   아래 finally 의 해제는 두 번째 호출이라 아무 일도 하지 않는다.
     * - 호스트가 모는 실행(json · webview — VS2022 는 프롬프트마다 이 프로세스를 띄운다)은 기다리지 않는다. 노트는 pending 으로
     *   남아 다음 사람용 CLI 종료 · VS Code 창 시작 · `/brain compile` 에서 컴파일된다(잃지 않는다).
     * - 요청 자체는 `[brain] compile start: …` 줄로 보이고, `secondBrain.compile.enabled=false` 로 끈다(기존 설정).
     */
    if (!leaseLostError) await admission.release().catch(() => undefined);
    if (!isHostDriven(this.options.outputFormat)) {
      await new OpenKbCompiler(this.settings, secrets).compilePending({ sessionId: session.id }).catch(() => undefined);
    }
    // 130 = terminated by SIGINT convention; the run's own exit code would otherwise mask it.
    // Plan 123 F-03: lease loss also overrides — the drive was aborted mid-run because a different
    // host may already be driving this session, which is a distinct failure from a normal run error.
    if (leaseLostError) return 1;
    if (outputClosed) return BROKEN_PIPE_EXIT_CODE;
    /*
     * 답한 모델이 요청한 모델과 다르면 **성공으로 끝내지 않는다** — QA v47 BUG-003.
     *
     * 실행 자체는 돌았고 답도 나왔으므로 출력은 그대로 둔다. 바뀌는 것은 종료 코드뿐이다 —
     * 그것 하나가, 모델을 바꿔 가며 돌리는 스크립트가 "내내 같은 모델이 답했다" 를 알아챌
     * 유일한 신호다. 사람이 보는 화면에는 이미 `[status] 모델 불일치…` 가 떠 있었다.
     *
     * 별칭을 받아 주면서 목록에는 다른 이름으로 답하는 서버가 있으므로, 알고 쓰는 사람은
     * `--allow-unlisted-model` 로 이 판정을 끈다.
     *
     * 다른 실패를 덮지 않는다 — 이미 0 이 아니면 그 코드가 더 구체적이다.
     *
     * **호스트가 몰고 있으면 코드를 바꾸지 않는다** (`isHostDriven`). 그쪽은 같은 사실을
     * `updateKey: "provider-notice"` 인 구조화된 status 이벤트로 이미 받아 화면에 그린다.
     * 거기에 종료 코드까지 얹으면 VS2022 가 "엔진이 종료 코드 2 로 끝났습니다" 를 띄우는데,
     * 그 문구는 **왜** 인지 말하지 않아 성공한 실행이 실패처럼 보인다(실측으로 확인했다 —
     * 답은 정상 출력됐는데 그 아래에 오류처럼 보이는 줄이 붙었다).
     *
     * 2026-11-04 QA BUG-033: "호스트가 몰고 있다" 를 `json` 까지 넓게 읽어, 스크립트가 쓰는 맨 `--output-format json` 이 exit 0 · success:true 였다 — 도움말은
     * "exits 2, so scripts notice" 라고 적는다. 화면이 있는 쪽만 뺀다: `webview`, 조종 채널(`--interactive-control`, VS2022), 위임 작업자(부모가 결과를 읽는다).
     */
    const hasHostScreen = this.options.outputFormat === "webview" || Boolean(this.options.interactiveControl) || Boolean(process.env.CONNECT_CODE_WORKER_INSTANCE_ID);
    if (servedModelMismatched && !this.options.allowUnlistedModel && exitCode === 0 && !interrupted && !hasHostScreen) {
      process.stderr.write(
        "요청한 모델과 다른 모델이 답했습니다(위 [status] 참조). 답은 그대로 출력했지만 실패로 끝냅니다.\n"
        + "--model 을 서버가 제공하는 이름으로 바꾸거나, 의도한 것이라면 --allow-unlisted-model 을 주세요.\n",
      );
      return 2;
    }
    /*
     * 대화를 원래 자리에 저장하지 못했으면(읽기 전용 등) **성공으로 끝내지 않는다** — 2026-11-09 QA N1. 답은 그대로 출력됐지만 `--session` 파일에는 이 턴이 없다.
     * 스크립트가 "이 파일에 대화가 쌓였다" 를 믿고 다음 실행을 이어 가면 맥락이 없다. 위 모델 불일치와 같은 규칙: 화면이 있는 쪽(웹뷰 · VS2022 조종 채널 · 위임 작업자)은
     * 코드를 바꾸지 않는다 — 같은 사실이 화면 안내(`focusInput.notice`)로 이미 갔고, 종료 코드까지 얹으면 성공한 실행이 실패 카드로 보인다.
     */
    if (sessionSaveRelocated && exitCode === 0 && !interrupted && !hasHostScreen) return 1;
    return interrupted ? 130 : exitCode;
    } finally {
      // 예외로 정상 경로의 커밋을 건너뛰었다 — 지금 커밋한다 (review20-final 4). 실패는 삼킨다(그러면 프로세스가 끝난 뒤 "interrupted" 로 보인다).
      if (commitPendingUndo) await commitPendingUndo().catch(() => undefined);
      // Plan 122 §5.2 (RC-03): stop the heartbeat and release the foreground lease on every exit path
      // (normal return, error, or SIGINT) so the next run on this session is not blocked until TTL.
      await disposeBackgroundTaskQueue(workspaceRoot, 5_000).catch((error: unknown) => {
        const message = error instanceof Error ? error.message : String(error);
        safeDiagnosticWrite(process.stderr, `background queue shutdown failed: ${message}\n`);
      });
      try {
        await admission.release();
      } finally {
        // Plan 170 §6.0: 컨텍스트 저장소의 색인 큐를 최대 3초 비운다(결과 출력 · 종료 코드 확정 뒤 — 결과를 늦추지 않는다). 남은 일은 원천의
        // `pending` 으로 남아 다음 실행이 이어 하고(미완 세대는 이어 쓴다 — 리뷰 H-3), 그 수는 `doctor` · `context_status` 가 보인다.
        // 리뷰 L-7: 세션의 전경 lease 를 놓은 **뒤에** 비운다 — 색인은 대화가 아니므로 다음 실행(같은 세션)을 3초 막지 않는다.
        // Plan 171 §4.3: 저널 버퍼를 최대 1초 기록한다(보통은 run 종료가 이미 비웠다 — 예외 경로의 남은 것). 색인 비우기 앞 — 기록된 이벤트가 같은 비우기에서 색인된다.
        await flushAllContextJournals(CLI_JOURNAL_FLUSH_MS).catch(() => undefined);
        await drainAllContextIndexers(CLI_INDEX_DRAIN_MS).catch(() => undefined);
        // lease 를 놓은 **뒤에** 뗀다. 먼저 떼면 그 사이의 EPIPE 를 `main` 혼자 들어 곧바로 끝내고, 해제를 건너뛴다 (독립 검토 O2).
        process.stdout.off("error", onOutputClosed);
        process.stderr.off("error", onDiagnosticsClosed);
      }
    }
  }

  async models(): Promise<number> {
    const environment = await createRuntimeEnvironment({
      settings: this.settings,
      secrets: new EnvSecretStore(this.settings.profiles),
      workspaceRoot: this.options.cwd ?? process.cwd(),
      autoApprove: this.options.yes,
      // `run` 과 같은 진입점 — 조립되는 위임 도구가 워커를 찾게 (rv20-5).
      cliPath: resolveCliPath(),
    });
    try {
      const models = await environment.provider.listModels();
      process.stdout.write(`${models.join("\n")}\n`);
      return 0;
    } catch (error) {
      /*
       * 실패를 **맥락과 함께** 말한다 — Plan 147 (QA 보고서 v45 BUG-010).
       *
       * 예전에는 잡지 않아 예외가 그대로 올라갔고, 사용자가 본 것은 `fetch failed` 한 줄
       * 이었다(실측). 어디에 연결하려 했는지도, 다음에 무엇을 할지도 없다 — 같은 상황에서
       * `doctor` 는 baseUrl 을 함께 보여준다. 두 명령이 같은 사실에 대해 다른 품질로
       * 말하고 있었다.
       */
      process.stderr.write(modelsFailureMessage(activeProfile(this.settings).baseUrl, error));
      return 1;
    }
  }

  async doctor(): Promise<number> {
    const profile = activeProfile(this.settings);
    const secrets = new EnvSecretStore(this.settings.profiles);
    const probe = await probeProvider(this.settings, secrets);
    const serverProbe = await serverProbeStatusLine(this.settings, secrets);
    const calibrationStore = new TokenCalibrationStore(this.options.cwd ?? process.cwd());
    await calibrationStore.load();
    const preSendGateLine = preSendGateStatusLine(this.settings, serverProbe.tokenCounter, calibrationStore.maxSamples());
    const calendar = await calendarStatus(this.settings, secrets);
    const agentUniversity = agentUniversityConfigStatus(this.settings);
    const telegram = await telegramStatus(this.settings, secrets);
    const otel = otelStatus(this.settings);
    const oauth = await oauthStatus(this.settings, secrets);
    const skillsLine = await skillStatusLine(this.settings);
    const dnsPinning = await safeFetchDnsPinningStatus();
    const omoLine = await omoStatusLine(this.options.cwd ?? process.cwd());
    // Plan 168 §12: 컨텍스트 저장소 — 꺼져 있으면 열지 않고 "꺼짐(이유)" 와 이 Node 의 능력만, 켜져 있으면 전체 점검(dry-run, 쓰지 않음).
    const contextStoreHandle = new ContextStoreHandle({
      settings: this.settings.contextStore ?? defaultContextStoreSettings(),
      workspaceRoot: this.options.cwd ?? process.cwd(),
      ...this.contextStoreHost(),
      // 진단은 아무 폴더에서나 돈다 — 저장소가 없으면 만들지 않고 "아직 없음" 이라 말한다(리뷰 권장 15).
      openOverrides: { createIfMissing: false },
    });
    const contextStoreLines = formatContextStoreDoctor(await runContextStoreDoctor(contextStoreHandle, { compactionBlocks: this.settings.contextWindow.compaction.blocks ?? "off" }), "cli");
    // 두 줄을 공유 모듈에서 받는다 — 세션 안 `/doctor`가 같은 함수를 부른다.
    const footprint = (await workspaceFootprintLines(this.options.cwd ?? process.cwd(), this.settings)).join("\n");
    // The five statuses above are printed with their credential-aware message; `optionalFeatureStatus`
    // carries a terser config-only line for the same keys. Printing both put each of them on screen
    // twice, in two formats (measured 2026-08-23: 5 of 27 lines were duplicates). Keep the richer one.
    const optional = optionalFeatureStatus(this.settings)
      .split("\n")
      .filter((line) => !DOCTOR_LINES_ALREADY_PRINTED.has(line.split(":")[0] ?? ""))
      .join("\n");
    /*
     * 줄을 **모아서** 한 번에 형식을 정한다 — Plan 147 (QA 보고서 v45 BUG-009).
     *
     * 예전에는 여기서 곧장 한 덩어리 문자열로 찍었다. 그래서 꺼진 기능 11줄을 접을 자리도,
     * 번역을 걸 자리도 없었다. 조립과 표현을 가르면 둘 다 `formatDoctorReport` 가 맡는다.
     */
    const report = [
      `doctor: ${probe.headline}`,
      `profile: ${profile.label}`,
      `engine: ${profile.engine}`,
      `baseUrl: ${profile.baseUrl}`,
      ...probe.lines,
      serverProbe.line,
      preSendGateLine,
      tokenCalibrationStatusLine(calibrationStore.strongest()),
      ...contextStoreLines,
      `calendar: ${calendar.state} - ${calendar.message}`,
      `agentUniversity: ${agentUniversity.state} - ${agentUniversity.message}`,
      telegramStatusText(telegram),
      otelStatusText(otel),
      oauthStatusText(oauth),
      ...optional.split("\n"),
      `runtime: ${safeFetchRuntimeDescriptor()}`,
      `safeFetch.dnsPinning: ${dnsPinning.state} - ${dnsPinning.message}`,
      skillsLine,
      ...footprint.split("\n"),
      ...omoLine.split("\n"),
    ];
    process.stdout.write(formatDoctorReport(report, resolveLanguageSetting(this.settings.language, Intl.DateTimeFormat().resolvedOptions().locale)));
    // 4차 QA: 서버가 꺼져 있어도 0 이던 것을 옵트인으로 막는다. 기본은 그대로다 — 보고서만 읽는 기존 스크립트 · 설치 점검이 서버를 켜기 전에 돌 수 있다(판정은 첫 줄 `doctor: ok | attention …`).
    return this.options.strict && probe.headline.startsWith("attention") ? 1 : 0;
  }

  private createMemoryRecorder(workspaceRoot: string): MemoryRecorder | undefined {
    if (this.options.memoryLogDisabled) {
      process.stderr.write("memory log disabled by flag\n");
      return undefined;
    }
    // Plan 115 (R-4): settings.memory.enabled/longTerm.enabled are the persistent (settings-file)
    // gate; --memory-log-disabled above remains the highest-priority per-invocation override.
    if (!this.settings.memory.enabled || !this.settings.memory.longTerm.enabled) {
      return undefined;
    }
    // `||` (not `??`) so a blank --memory-log falls back to the default instead of an empty path,
    // which would produce a ".lock" lock with an empty base.
    // 4차 QA Q4-03~05: 설정값은 데이터 폴더 기준 상대 경로로만 쓴다(`memoryLogFile` — 이주 · doctor 와 같은 판정). 잘못된 값이면 기본값으로
    // 물러나고 stderr 에 한 번 알린다. 명시 플래그 `--memory-log` 는 이 판정 밖이다(지금 동작 유지).
    const explicit = this.options.memoryLog?.trim();
    if (explicit) return new MemoryRecorder(explicit, { rollupAfterDays: this.options.memoryRollupAfter, workspaceRoot });
    const memoryLog = memoryLogFile(workspaceRoot, this.settings.memory.longTerm.path);
    const warning = memoryLogPathWarning(memoryLog);
    if (warning && takeMemoryLogPathWarning(memoryLog)) {
      const language = resolveLanguageSetting(this.settings.language, this.options.hostLanguage ?? Intl.DateTimeFormat().resolvedOptions().locale);
      process.stderr.write(`[memory] ${warning[language === "ko" ? "ko" : "en"]}\n`);
    }
    return new MemoryRecorder(memoryLog.file, { rollupAfterDays: this.options.memoryRollupAfter, workspaceRoot });
  }

  private async safeAppendMemory(recorder: MemoryRecorder | undefined, record: MemoryRecord | undefined): Promise<void> {
    if (!recorder || !record) return;
    try {
      await recorder.append(record);
    } catch (error) {
      process.stderr.write(`memory log write failed: ${error instanceof Error ? error.message : String(error)}\n`);
    }
  }
}

function hasSteering(stats: { queued: number; injected: number; abortedRedirect: number }): boolean {
  return stats.queued > 0 || stats.injected > 0 || stats.abortedRedirect > 0;
}

/** /undo and /redo (and aliases) must not open their own undo checkpoint. */
function isUndoFamilyCommand(prompt: string): boolean {
  const name = prompt.trim().toLowerCase().split(/\s+/)[0];
  return ["/undo", "/redo", "/revert-run", "/redo-run", "/undo-history"].includes(name);
}

export function isWorkflowResumeCommand(prompt: string): boolean {
  const normalized = prompt.trim().toLowerCase();
  return (
    normalized === "/goal resume" ||
    normalized === "/multi-edit resume" ||
    /^\/plan-execute\s+resume(?:\s+\S+)?$/.test(normalized)
  );
}

export async function resolveAutoResumeCommands(
  settings: ConnectSettings,
  planStore: InstanceType<typeof PlanStore>,
  goalStore: InstanceType<typeof GoalStore>,
  sessionId: string,
  multiEditStore?: InstanceType<typeof MultiEditStore>,
  /** 이번 호출에서 사용자가 친 글. 모르면(시험 · 옛 호출) 종전처럼 판정한다. */
  userPrompt?: string,
): Promise<string[]> {
  const commands: string[] = [];
  if (settings.plan.autoResumeOnStartup) {
    const plan = await planStore.active(sessionId);
    if (plan && (plan.status === "running" || plan.status === "paused")) commands.push("/plan-execute resume");
  }
  if (settings.goal.autoResumeOnStartup) {
    // `activeUserGoal`, not `active`: an autopilot's internal verification goal
    // is resumed by `/workflow resume`, along with the pipeline that owns it.
    const goal = await goalStore.activeUserGoal(sessionId);
    if (goal && (goal.status === "running" || goal.status === "paused")) commands.push("/goal resume");
  }
  /*
   * multi-edit 은 plan · goal 과 달리 옵트인 설정이 없어 시작할 때마다 이어 간다. 그래서 두 경우를 뺀다 (2026-11-09 3차 QA R3-007).
   *   - 작업이 하나도 없는 계획: `/multi-edit mode` 가 선호만 실어 두려고 만든 운반 계획이다. 다음 프로세스의 좀비 정리가 `paused` 로 내리면
   *     이어 갈 것이 없는데도 resume 프롬프트가 모델로 갔다.
   *   - 사용자가 슬래시 명령을 쳤다: `/multi-edit status` 같은 조회가 `resume` 으로 바뀌어 모델 호출과 상태 전이(running)를 일으켰다.
   *     명령을 친 사람은 이미 무엇을 할지 말했다 — 재개가 필요하면 `/multi-edit resume` 을 직접 친다.
   */
  const typedSlashCommand = userPrompt !== undefined && userPrompt.trimStart().startsWith("/");
  if (settings.multiEdit.enabled && multiEditStore && !typedSlashCommand) {
    const medit = await multiEditStore.active(sessionId);
    if (medit && medit.tasks.length > 0 && (medit.status === "running" || medit.status === "paused")) commands.push("/multi-edit resume");
  }
  return commands;
}

/** 상태를 바꾸지 않고 답만 하는 하위 명령 — 멈춘 계획을 조회해도 조회 자체는 성공이다. */
const PLAN_QUERY_SUBCOMMANDS: ReadonlySet<string> = new Set(["status", "list", "graph", "pause", "clear"]);
const GOAL_QUERY_SUBCOMMANDS: ReadonlySet<string> = new Set(["status", "list", "pause", "clear", "configure"]);

/**
 * 슬래시 결과의 종료 코드 (2026-10-22 QA 후속, C-BUG-006).
 *
 * 예전에는 `kind: "error"` 만 1 이었다. 그래서 `/plan-execute` 가 단계 상한에서 멈추거나 상한으로 실패해도, `/goal` 이
 * "consecutive failures cap" 으로 실패해도 `run` 이 0 으로 끝났다 — 문서(explan/03-cli.md · CLI 메뉴얼)는 "실패는 1" 이고,
 * 스크립트는 stdout 의 직전 단계 "PHASE_COMPLETE" 만 보고 성공으로 읽었다.
 *
 * 새 코드를 만들지 않고 기존 체계의 1 을 쓴다(0 성공 · 1 실패 · 2 인자/모델 불일치 · 130 SIGINT).
 *   1  계획 failed · 사람의 결정 없이는 다시 돌지 않는 계획 paused · 목표 failed · 검토 대기 밖의 목표 paused
 *   0  완료 · **설계된 검토 대기**(수동 검토 정책에서 단계/목표가 승인을 기다린다 — 정상 흐름이다) · 조회 하위 명령
 * `--output-format json` 은 같은 판정의 재료를 이미 싣는다(`slash-result.event.status` · `phases[].pendingReviewApproval` ·
 * 목표의 `pauseReason`).
 */
export function slashResultExitCode(
  prompt: string,
  result: SlashCommandResult,
  /**
   * `eventDrivenHost`: 사건으로 상태를 읽는 호스트가 이 프로세스를 몬다(`--interactive-control` — VS2022). 그 호스트는 0 이 아닌
   * 종료 코드를 "엔진이 종료 코드 1 로 끝났습니다" 실패 알림으로 띄우므로(`ChatToolWindowControl` `_run.Exited`), 계획 · 목표의
   * 설계된 멈춤까지 엔진 실패처럼 보였다(review19 M-3). 그 호스트에는 명령 오류만 1 로 알린다 — 멈춤 · 실패는 이미 사건으로 받았다.
   */
  options: { eventDrivenHost?: boolean } = {},
): 0 | 1 {
  if (result.kind === "error") return 1;
  if (result.kind !== "event") return 0;
  if (options.eventDrivenHost) return 0;
  const event = result.event;
  if (event.type !== "plan" && event.type !== "goal") return 0;
  const parsed = createDefaultSlashCommandRegistry().parse(prompt) ?? parseMagicKeyword(prompt);
  const subcommand = (parsed?.args ?? "").trim().split(/\s+/)[0]?.toLowerCase() ?? "";
  if ((event.type === "plan" ? PLAN_QUERY_SUBCOMMANDS : GOAL_QUERY_SUBCOMMANDS).has(subcommand)) return 0;
  if (event.status === "failed") return 1;
  if (event.status !== "paused") return 0;
  if (event.type === "plan") return event.phases?.some((phase) => phase.pendingReviewApproval) ? 0 : 1;
  // 승인 표시 없는 review 멈춤은 승인할 수 없는 회복 멈춤이다(`goalPauseReasonToGateKind`) — 둘 다 볼 때만 검토 대기 (review19 L-6).
  return event.pauseReason === "review" && event.pendingReviewApproval === true ? 0 : 1;
}

function isAutoContinuable(stopReason: string): boolean {
  return stopReason === "max_iterations" || stopReason === "tool_error" || stopReason === "incomplete";
}

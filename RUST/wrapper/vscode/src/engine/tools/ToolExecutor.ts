/** 로그 계약: 도구 경계는 기존 호스트 이벤트, 내부 단계는 traceStep(tool/trace) 통로다. 새 sink 수명 관리 자체는 기록하지 않는다. 선택적 계측 실패와 원본 보관 실패는 도구 실행 실패로 승격하지 않는다. */
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import * as path from "node:path";
import type { RetrySettings, ConnectSettings } from "../../config/schema.js";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import type { HookExecutor } from "../hooks/HookExecutor.js";
import { AGENT_MERGE_POLICY_TAG, type PermissionAnswer, type PermissionPrompter } from "../permissions/PermissionPrompter.js";
import { PermissionPolicy } from "../permissions/PermissionPolicy.js";
import type { TrustStore } from "../permissions/TrustStore.js";
import type { RuntimeEvent } from "../runtime/MessageTypes.js";
import type { PlanFirstGuard } from "../runtime/PlanFirstGuard.js";
import type { PlanStore } from "../runtime/PlanStore.js";
import type { RunMutationTracker } from "../runtime/RunMutationTracker.js";
import type { UndoNonReversibleEffect } from "../runtime/RunUndoStore.js";
import type { MutationCheckpointEvent } from "../runtime/ExecutionJournal.js";
import { withOperationDeadline } from "../runtime/OperationDeadline.js";
import { rememberFingerprint, seenFingerprintsFor, sessionFreshnessScope, wasForgottenByCompaction, type SeenFingerprint } from "./WriteFreshnessMemory.js";
import { classifyBashCommand, requiresPlanFirstForBashLane } from "./impls/Bash/BashValidation.js";
import { extractBashScanTargetDirs } from "./impls/Bash/ShellFreeCommand.js";
import { resolveCommandEnvironment } from "./impls/Bash/CommandEnvironment.js";
import { parseUnifiedPatch } from "./UnifiedPatch.js";
import type { ToolRegistry } from "./ToolRegistry.js";
import type { AgentMergeApprovalRequest, ToolRunPurpose } from "./specs.js";
import { AGENT_MERGE_NOT_APPROVED, isMutatingPermission } from "./specs.js";
import { validateToolInput, describeSchemaShape } from "./SchemaValidator.js";
import { normalizeToolName } from "./ToolName.js";
import { normalizeToolCall } from "./ToolCallNormalizer.js";
import { parseUserQuestionInput, type UserQuestionHandler } from "./UserQuestion.js";
import { isToolAllowedForRunPurpose } from "./ToolVisibilityPolicy.js";
import type { ContextStoreHandle } from "../contextStore/ContextStoreHost.js";
import { traceStep } from "../runtime/ExecutionTrace.js";
import { ToolOutputGate, type GateProcessOutput, type GateRunContext } from "./output/ToolOutputGate.js";
import { reduceStructured } from "./output/ToolResultEnvelope.js";
import type { ContextToolRunState } from "./impls/contextStoreTools.js";
import type { MemoryArtifactSink } from "./output/ArtifactSink.js";
import { managedDataDirFor } from "./impls/workspacePathGuard.js";

export interface ToolExecutorOptions {
  registry: ToolRegistry;
  runPurpose?: ToolRunPurpose;
  permissions: PermissionPolicy;
  prompter: PermissionPrompter;
  workspaceRoot: string;
  sessionId?: string;
  activeProfileId?: string;
  planStore?: PlanStore;
  trustStore?: TrustStore;
  planFirstGuard?: PlanFirstGuard;
  questionHandler?: UserQuestionHandler;
  /** Retry policy applied to transient tool failures (network/timeouts) when `enabledForTools`. */
  retry?: RetrySettings;
  /** Settings forwarded to tools that need profile/agent configuration (e.g. agent spawn). */
  settings?: ConnectSettings;
  /** Secret store for tools that spawn sub-processes needing API keys. */
  secrets?: ApiKeyStore;
  /** Explicit CLI entry-point path for subagent workers (needed in VSIX environments). */
  cliPath?: string;
  hookExecutor?: HookExecutor;
  /** Optional undo mutation tracker — captures before/after file states for /undo checkpoints. */
  mutationTracker?: RunMutationTracker;
  /** Durable checkpoint called after a successful mutating tool result is settled. */
  mutationCheckpoint?: (event: MutationCheckpointEvent) => Promise<void>;
  /**
   * Capability snapshot for this run (GUI_Plan 39 §4.2).
   *
   * When supplied, a tool must be in `executableToolNames` to run. Hiding a
   * tool from the provider schema is not a boundary — a remote provider can
   * name any tool it likes — so the same snapshot that built the schema is
   * re-checked here.
   *
   * Optional because the Code surface has no manifest coverage yet; omitting it
   * leaves the existing run-purpose gate as the only filter, which is what
   * every current caller outside Cowork relies on.
   */
  capabilitySnapshot?: { revision: number; executableToolNames: ReadonlySet<string> };
  /**
   * 쓰기 신선도 가드의 기억을 대화(sessionId)가 아니라 이 실행기 하나에 둔다 (독립 검토 MEDIUM-1).
   * 같은 id 에 빈 기록을 단 분리 사본(분해 턴 · 모호성 게이트)이 쓴다 — 그 맥락에서 읽은 것은 본래 대화의 모델이 보지 못했다.
   */
  isolatedWriteFreshness?: boolean;
  /**
   * Plan 169: 컨텍스트 저장소 손잡이 — 도구 출력 게이트(`toolOutput.gate.enabled`)가 켜져 있을 때 원본을 보관하는 곳. 없거나 열 수 없으면
   * 게이트는 분류 · 증거 · head/tail 만 한다(Plan 166 §7 규칙 13).
   */
  contextStore?: ContextStoreHandle;
  /**
   * Plan 170 §8.4: 저장소 도구(`context_search` · `context_restore` · `context_status`)가 등록됐을 때 그 도구들이 읽는 실행 문맥. 없으면
   * 저장소 도구가 없다.
   */
  contextToolRunState?: ContextToolRunState;
  emit(event: RuntimeEvent): void;
}

/** `execute` 의 결과. `gateProcessed` · `gateEvidence` 는 도구 출력 게이트(Plan 169)가 결과를 다뤘을 때만. */
export interface ToolExecutionOutcome {
  ok: boolean;
  result: unknown;
  message?: string;
  messageIsResult?: true;
  injects?: string[];
  policyDenied?: string;
  softBlock?: "write-freshness";
  gateProcessed?: true;
  gateEvidence?: string[];
}

const TRANSIENT_TOOL_ERROR_RE = /ETIMEDOUT|ECONNRESET|ECONNREFUSED|ENOTFOUND|EAI_AGAIN|socket hang up|fetch failed|stream idle timed out|network|temporarily unavailable|503\b|502\b|504\b|429\b/i;

// Plan 108 (T-3): sub-agent orchestration legitimately runs for a very long, unbounded time (an actual
// coding sub-task) and already has its own staleness recovery (ParallelAgentTaskStore.recoverStaleAgents,
// WorkflowStore.reconcileStaleActive) — a generic watchdog on top would risk killing in-progress work.
const WATCHDOG_EXEMPT_TOOLS = new Set(["agent", "multi_agent", "delegate_task"]);
const TOOL_PRECONDITION_DEADLINE_MS = 15_000;
const TOOL_MUTATION_STAGE_DEADLINE_MS = 30_000;
const TOOL_POSTPROCESS_DEADLINE_MS = 15_000;

/**
 * Plan 108 (T-3): race a tool's execute() call against a watchdog timeout so a tool implementation bug
 * (a Promise that never resolves — the same class of bug bash itself had, see T-1/T-2) cannot hang a run
 * forever. The runtime moves on with a synthetic ok:false result through the normal failure path.
 *
 * Plan 117 F-08: on timeout, `onTimeout` is invoked FIRST — the caller wires it to abort the tool's
 * AbortSignal, so a cancellable tool (bash, verifier, sub-agent) runs its own process-tree cleanup
 * instead of being silently abandoned while its process keeps running and produces late side effects.
 * `.catch(() => undefined)` on the abandoned promise is a defensive no-op so a later rejection never
 * surfaces as an unhandled rejection.
 */
function raceWithWatchdog(promise: Promise<{ ok: boolean; content: unknown }>, timeoutMs: number, toolName: string, onTimeout?: () => void): Promise<{ ok: boolean; content: unknown }> {
  promise.catch(() => undefined);
  let timer: ReturnType<typeof setTimeout>;
  const timeout = new Promise<{ ok: boolean; content: unknown }>((resolve) => {
    timer = setTimeout(() => {
      // Ask the tool to cancel (best-effort) before the runtime abandons it, so its cleanup can run.
      try { onTimeout?.(); } catch { /* cancellation is best-effort */ }
      resolve({
        ok: false,
        content: {
          error: `Tool '${toolName}' did not complete within the watchdog timeout (${Math.round(timeoutMs / 1000)}s) and was cancelled/abandoned as a safety net against a stuck tool implementation.`,
        },
      });
    }, timeoutMs);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

// 이보다 큰 파일은 내용 대신 크기+mtime 을 지문으로 쓴다 — 쓰기 직전 · 직후 한 번씩 읽는 비용의 상한.
const FRESHNESS_HASH_MAX_BYTES = 1024 * 1024;
// 지문 읽기의 마감 (독립 검토 LOW-6). 넘으면 "모름" 이고 막지 않는다(종전 동작) — 멈춘 네트워크 공유가 도구 파이프라인을 붙잡지 않게.
const FRESHNESS_FINGERPRINT_DEADLINE_MS = TOOL_PRECONDITION_DEADLINE_MS;

// 쓰기 신선도 가드의 기억(범위 · 상한 · 잊기)은 `WriteFreshnessMemory.ts` 에 있다 (종합 QA 2026-10-17, 신선도 가드).
let freshnessInstanceSeq = 0;

export class ToolExecutor {
  private emitOverride?: (event: RuntimeEvent) => void;
  // 세션이 없거나 분리 사본일 때의 신선도 범위 — 이 실행기의 수명.
  private readonly freshnessInstanceScope = `executor:${(freshnessInstanceSeq += 1)}`;
  /*
   * 승인 요청을 세는 번호 (30회차 R30-4).
   *
   * 종전에는 `requestId` 가 `runId` + `toolCallId` 뿐이었다. 그래서 모델이 한 실행 안에서
   * **같은 `toolCallId` 를 다시 쓰면 두 번째 승인 요청의 id 가 첫 번째와 같아졌다.**
   * 화면은 답한 승인을 id 로 기억하므로(`approvalResolution`), 두 번째 카드가 첫 번째의
   * 답을 입은 채 **버튼 없이** 그려졌다 — 사용자는 답할 수단이 없고 엔진은 5분 만료까지
   * 기다렸다(실측 2026-09-01: `rm -rf ./src` 거부 뒤 4분간 정지, 중단으로 탈출).
   *
   * 실행마다 초기화하지 않는다. id 는 `runId` 를 이미 포함하므로 실행 사이 충돌이 없고,
   * 단조 증가가 곧 "다른 요청" 이라는 사실을 가장 싸게 보장한다.
   */
  private permissionSeq = 0;

  /**
   * 도구 출력 게이트(Plan 169 §5.2) — `toolOutput.gate.enabled` 일 때만 있다. 없으면 도구 결과는 수정 전과 바이트 동일하다(D-14).
   */
  private readonly outputGate: ToolOutputGate | undefined;

  constructor(private readonly options: ToolExecutorOptions) {
    const toolOutput = options.settings?.toolOutput;
    this.outputGate = toolOutput?.gate.enabled === true
      ? new ToolOutputGate({
        settings: toolOutput,
        workspaceRoot: options.workspaceRoot,
        ...(options.sessionId && !options.isolatedWriteFreshness ? { sessionId: options.sessionId } : {}),
        ...(options.contextStore ? { contextStore: options.contextStore } : {}),
        ...(options.settings?.hooks?.toolOutputTruncator?.protectedTools ? { protectedTools: options.settings.hooks.toolOutputTruncator.protectedTools } : {}),
      })
      : undefined;
  }

  /**
   * 이번 요청의 실행 문맥(Plan 169 §4) — 창 크기(프로파일 자동 선택) · 보이는 도구 이름(복원 힌트) · 암묵 의도(§5.10) · 남은 송신
   * 예산(Plan 170 §8.2 — 저장소 도구의 반환 상한). 게이트와 저장소 도구가 둘 다 없으면 아무 일도 하지 않는다.
   */
  setRunContext(context: GateRunContext): void {
    this.outputGate?.setRunContext(context);
    this.options.contextToolRunState?.set(context);
  }

  /** 시험 · 진단 — 게이트가 켜져 있는가. */
  get outputGateEnabled(): boolean {
    return this.outputGate !== undefined;
  }

  /** Plan 170 — 저장소 도구가 등록돼 실행 문맥이 필요한가. */
  get contextToolsEnabled(): boolean {
    return this.options.contextToolRunState !== undefined;
  }

  /** 이 대화(세션이 없거나 분리 사본이면 이 실행기)가 본 경로의 지문. */
  private seenFingerprints(): Map<string, SeenFingerprint> {
    const sessionId = this.options.isolatedWriteFreshness ? undefined : this.options.sessionId;
    return seenFingerprintsFor(sessionId ? sessionFreshnessScope(sessionId) : this.freshnessInstanceScope);
  }

  /**
   * 성공한 도구가 "본" 파일의 지금 지문을 기억한다 (종합 QA 2026-10-17, 신선도 가드).
   *
   * 종전에는 read_file · edit_file 의 **호출**만 기록했다(실패해도). 그래서 자기가 방금 write_file 로 만든 파일을 다시 쓰면
   * 막혔고, 찾기에 실패한 edit_file 뒤의 통째 다시 쓰기(F-4 가 막으려던 바로 그것)는 통과했다. 이제는 성공한 읽기와 쓰기의
   * 대상만 기록한다 — 쓴 내용은 모델이 아는 내용이다. 부분 읽기(offset/limit · 자동 청크)도 "본 것" 이다: 큰 파일은 한 번에
   * 다 읽을 수 없고, 이 가드가 지키는 것은 "본 뒤에 남이 바꾼 것을 덮지 않기" 이므로 지문은 파일 전체로 잡는다.
   * 실패는 삼킨다 — 기록하지 못하면 다음 쓰기가 한 번 막힐 뿐이다.
   *
   * 독립 검토 후속:
   *   - 대상은 이 다섯 도구뿐이다(LOW-3). 경로를 받는 그 밖 쓰기 도구(`doctor_report` · `excel_edit_cells` …)가 만든 내용은 모델이
   *     본 내용이 아니다 — 기억을 건드리지 않으므로, 본 적 없던 파일은 "읽지 않음", 본 파일은 "바뀜" 으로 다음 쓰기가 한 번 막힌다.
   *   - `move_path` 는 기억을 **옮긴다**(MEDIUM-2). 원본을 본 적이 있으면 그 지문을 대상으로 옮기고(옮기기 전에 남이 바꿨다면
   *     다음 쓰기가 "바뀜" 으로 막힌다), 본 적이 없으면 대상도 본 것이 아니다 — 읽지 않은 파일을 옮긴 뒤 통째로 덮는 길을 막는다.
   *   - 기록할 것이 없는 도구(glob · grep …)는 범위를 만들거나 건드리지 않는다(LOW-9).
   */
  private async recordSeenAfterSuccess(name: string, input: unknown, content: unknown): Promise<void> {
    if (name === "move_path") {
      const from = stringField(input, "from");
      const to = stringField(input, "to");
      if (!from || !to) return;
      const seen = this.seenFingerprints();
      const fromKey = this.resolveGuardPath(from);
      const toKey = this.resolveGuardPath(to);
      const carried = seen.get(fromKey);
      seen.delete(fromKey);
      // "만든 파일" 표시는 원본이 가졌을 때만 옮긴다 (종합 QA 2026-10-17, 1.6.48 회귀 · 검토 HIGH).
      if (carried !== undefined && this.isInsideWorkspace(toKey)) rememberFingerprint(seen, toKey, carried.fingerprint, carried.created);
      else seen.delete(toKey);
      return;
    }
    const targets = name === "read_file" || name === "write_file" || name === "edit_file"
      ? [stringField(input, "path")].filter((p): p is string => p !== undefined)
      : name === "patch_file" ? patchTargets(input) : [];
    if (targets.length === 0) return;
    // 독립 검토 S3: 바꾼 것이 없는 edit_file 성공("이미 적용됨", `replacements: 0`)은 모델이 파일을 본 증거가 아니다 — 그 search 는
    // 지금 내용과 맞지 않았다. 본 것으로 적지 않는다(전에 본 기억은 그대로 둔다 — 디스크가 바뀌지 않았으니 여전히 맞다).
    if (name === "edit_file" && (content as { replacements?: unknown } | undefined)?.replacements === 0) return;
    const seen = this.seenFingerprints();
    for (const target of targets) {
      const key = this.resolveGuardPath(target);
      if (!this.isInsideWorkspace(key)) continue;
      /*
       * 이 대화가 **만든** 파일인가 — 압축은 만든 파일만 남긴다 (종합 QA 2026-10-17, 1.6.48 회귀 · 독립 검토 HIGH).
       * write_file 만 세운다: 도구 자신이 쓰기 직전에 잰 "이미 있었다"(`replacedExisting`)가 없으면 이 쓰기가 만들었다. 만든 파일을
       * 다시 쓴 것도 만든 파일이다 — 쓰기 직전 신선도 검사가 디스크가 기억한 지문 그대로임을 확인했다(다르면 막으며 표시를 지운다).
       * edit_file · patch_file 은 세우지 않는다(만든 파일을 고치면 표시가 지워진다 — 압축 뒤 한 번 막힐 뿐이다): 고치기 전 디스크가
       * 기억과 같았는지 이 자리에서는 알 수 없고, 이미 있던 사용자 파일의 일부만 보고 고친 경우와 가릴 수 없다.
       */
      const created = name === "write_file" && (writeFileCreatedTarget(content) || seen.get(key)?.created === true);
      const fingerprint = await fileFingerprint(path.resolve(this.options.workspaceRoot, target));
      if (fingerprint === undefined) seen.delete(key);
      else rememberFingerprint(seen, key, fingerprint, created);
    }
  }

  /**
   * Is this resolved path inside the workspace root (R53-F)?
   *
   * Advisory, like `resolveGuardPath` itself: the tool's own resolution is the security boundary.
   * This only decides whether the freshness advisory has standing to speak, and it is deliberately
   * conservative — anything it cannot place inside the root is treated as outside, so the stricter
   * guard answers.
   */
  private isInsideWorkspace(resolvedLowercase: string): boolean {
    const root = path.resolve(this.options.workspaceRoot).toLowerCase();
    if (resolvedLowercase === root) return true;
    // `path.sep` matters: `/wsfoo` must not count as inside `/ws`.
    return resolvedLowercase.startsWith(root.endsWith(path.sep) ? root : root + path.sep);
  }

  private resolveGuardPath(p: string): string {
    // Advisory heuristic only (not a security boundary — the tool's own path resolution enforces
    // workspace containment) — lowercase so case-insensitive filesystems (Windows/macOS default) don't
    // treat differently-cased references to the same file as distinct paths.
    return path.resolve(this.options.workspaceRoot, p).toLowerCase();
  }

  /**
   * F-4 (Plan 104): a model that gives up on edit_file after repeated failures was previously nudged
   * toward write_file (full rewrite) — see EditErrorRecoveryHook — and would then reconstruct the
   * WHOLE file from memory, since write_file has no read-before-write requirement. Silently overwriting
   * with a truncated/hallucinated body is the "file damage" symptom (S-3/S-4). Block the FIRST such
   * write and let the retry through — the model either reads the file first (the intended fix) or just
   * retries write_file, which now passes (no hard block, matches the existing let-through pattern used
   * elsewhere in this codebase, e.g. plan_decompose's under-specified-objective gate). New files
   * (nothing on disk yet) are never affected.
   *
   * "정말 바뀌었을 때만" 막는다 (종합 QA 2026-10-17, 신선도 가드). 이 대화에서 본(읽었거나 성공적으로 쓴) 파일은 그때의
   * 지문과 지금 디스크가 같으면 통과한다. 본 적이 없으면 종전 문구로, 본 뒤 디스크가 바뀌었으면(사용자 편집 · bash · 다른
   * 도구) "바뀌었다" 문구로 한 번 막는다. 막을 때 지금 지문을 기억해 재시도가 통과하게 한다 — 이것은 "읽었다" 가 아니라
   * "경고를 받았다" 이며, 막은 뒤 재시도 전에 디스크가 또 바뀌면 다시 막는다.
   */
  private async checkWriteFreshness(input: unknown): Promise<{ ok: false; result: undefined; message: string; softBlock: "write-freshness" } | undefined> {
    const p = stringField(input, "path");
    if (!p) return undefined;
    const resolved = this.resolveGuardPath(p);
    /*
     * Outside the workspace this check has nothing to say (53회차 QA R53-F).
     *
     * It ran first and answered with `existsSync`, so a write to a path outside the workspace got
     * "that file already exists and you have not read it" — which tells the model that a file
     * outside the workspace **exists**, and invites a read. The boundary guard lives in the tool
     * and only spoke on the second attempt.
     *
     * Freshness is about "read before you overwrite". A path the tool will refuse outright is not a
     * path anyone is about to overwrite, so this steps aside and lets the stricter guard answer.
     */
    if (!this.isInsideWorkspace(resolved)) return undefined;
    // 지문은 소문자 키가 아니라 실제 경로로 읽는다 — 대소문자를 가리는 파일시스템에서 소문자 경로는 다른(없는) 파일이다.
    const current = await fileFingerprint(path.resolve(this.options.workspaceRoot, p));
    if (current === undefined) return undefined;
    const seen = this.seenFingerprints();
    const previous = seen.get(resolved);
    if (previous?.fingerprint === current) return undefined;
    rememberFingerprint(seen, resolved, current);
    /*
     * `softBlock`: 이 거절은 도구 실패가 아니다 (종합 QA 2026-10-17, 1.6.48 회귀). 고장도 정책 거부(`policyDenied` — "갈아타도
     * 소용없다")도 아니고, 모델이 읽거나 그대로 재시도하면 풀리는 안내다. 런타임은 이 표식을 보고 실패 예산(이름 단위 · 연속 ·
     * test/build)을 쓰지 않는다 — 서로 다른 파일 넷이 차례로 막히자 `write_file` 실패 예산이 소진돼 단계가 멈췄다.
     */
    if (previous !== undefined) {
      return {
        ok: false,
        result: undefined,
        message: `write_file would overwrite ${p}, which changed on disk since you last read or wrote it. Call read_file again to see its current content (or use edit_file for a targeted change), then retry write_file.`,
        softBlock: "write-freshness",
      };
    }
    /*
     * 압축이 "읽었다" 는 기억을 지운 경우를 사실대로 말한다 (2026-10-22 QA 후속, V-BUG-011). 차단은 그대로다 — 읽기만 한 기존 파일을
     * 압축 뒤 기억으로 통째 덮는 것은 독립 검토 HIGH 가 막은 길이다. "읽지 않았다" 는 모델과 사용자를 헷갈리게 했다.
     */
    const scope = this.options.isolatedWriteFreshness || !this.options.sessionId ? this.freshnessInstanceScope : sessionFreshnessScope(this.options.sessionId);
    if (wasForgottenByCompaction(scope, resolved)) {
      return {
        ok: false,
        result: undefined,
        message: `write_file would overwrite an existing file (${p}) that was read earlier in this conversation, but that read was dropped from the context by compaction. Call read_file again to see its current content (or use edit_file for a targeted change), then retry write_file.`,
        softBlock: "write-freshness",
      };
    }
    return {
      ok: false,
      result: undefined,
      message: `write_file would overwrite an existing file (${p}) that has not been read in this conversation. Call read_file first to see its current content (or use edit_file for a targeted change), then retry write_file.`,
      softBlock: "write-freshness",
    };
  }

  setEmitter(emit: (event: RuntimeEvent) => void): void {
    this.emitOverride = emit;
  }

  /** Attach (or clear) the undo mutation tracker for the current run. */
  setMutationTracker(tracker: RunMutationTracker | undefined): void {
    this.mutationTrackerOverride = tracker;
    this.mutationTrackerSet = true;
  }

  private mutationTrackerOverride?: RunMutationTracker;
  private mutationTrackerSet = false;

  private get mutationTracker(): RunMutationTracker | undefined {
    return this.mutationTrackerSet ? this.mutationTrackerOverride : this.options.mutationTracker;
  }

  /**
   * 위임 병합 앞의 카드 (2026-11-06 사용자 결정 3). 파일 도구와 같은 요청 · 결과 이벤트라 세 호스트의 카드 · 터미널 프롬프트 · 실행 로그가 그대로 받는다.
   * `critical` 로 묻는 이유는 `AGENT_MERGE_POLICY_TAG` 를 본다.
   */
  private async confirmAgentMerge(runId: string, toolCallId: string, tool: string, request: AgentMergeApprovalRequest): Promise<PermissionAnswer> {
    this.permissionSeq += 1;
    const requestId = `${runId}:${toolCallId}:agent-merge:${this.permissionSeq}`;
    const decision = { state: "ask" as const, reason: request.reason, critical: true, policyTags: [AGENT_MERGE_POLICY_TAG] };
    this.emit({ type: "permission-request", timestamp: now(), runId, requestId, tool, reason: request.reason, critical: true, input: request.input });
    const answer = await this.options.prompter.requestPermission({ requestId, tool, input: request.input, decision });
    this.emit({ type: "permission-result", timestamp: now(), runId, requestId, tool, approved: answer.approved, reason: answer.reason, policyTags: decision.policyTags, toolCallId, decisionSource: answer.source === "user" ? "user" : "auto-policy" });
    return answer;
  }

  /**
   * Tool implementations already receive their own AbortSignal/watchdog. This
   * covers the surrounding guards and persistence work so an undo snapshot or
   * trust-file I/O cannot leave the conversation stuck before/after the tool.
   */
  private async runBoundedStage<T>(
    runId: string,
    stage: string,
    timeoutMs: number,
    operation: () => Promise<T>,
    signal?: AbortSignal,
  ): Promise<T> {
    return withOperationDeadline(
      {
        stage: `tool.${stage}`,
        timeoutMs,
        signal,
        onTimeout: () => this.emit({
          type: "status",
          timestamp: now(),
          runId,
          message: `Tool ${stage} exceeded ${Math.round(timeoutMs / 1000)}s; continuing with a safe failure policy.`,
          updateKey: `tool-stage-${stage}`,
        }),
      },
      () => operation(),
    );
  }

  /** Undo: snapshot pre-mutation state for file-/command-mutating tools. */
  private async captureMutationBefore(name: string, input: unknown): Promise<void> {
    const tracker = this.mutationTracker;
    if (!tracker) return;
    // Network tools can have external side effects (POST/PUT, calendar writes, MCP HTTP calls) that
    // /undo cannot reverse. Record a non-reversible note (endpoint + tool, length-limited) so the
    // restore plan honestly warns the user instead of implying a clean revert.
    const networkTool = this.options.registry.get(normalizeToolName(name));
    if (networkTool && networkTool.spec.permission === "network") {
      const endpoint = stringField(input, "url") ?? stringField(input, "endpoint") ?? stringField(input, "query") ?? "";
      tracker.recordNonReversible({ kind: "network", detail: `${name}${endpoint ? `: ${endpoint.slice(0, 200)}` : ""}` });
    }
    if (name === "write_file" || name === "edit_file") {
      const p = stringField(input, "path");
      if (p) await tracker.recordBefore(p, name);
    } else if (name === "patch_file") {
      for (const p of patchTargets(input)) await tracker.recordBefore(p, "patch_file");
    } else if (name === "move_path") {
      // GUI_Plan 43 (F-3): a move is two file states, not one. Snapshotting only the
      // source would let /undo restore it while leaving the moved copy in place —
      // a restore that duplicates the file instead of reverting the move. Both
      // sides are recorded so `after` can show the source gone and the
      // destination present, which is what makes the move actually reversible.
      const from = stringField(input, "from");
      const to = stringField(input, "to");
      if (from) await tracker.recordBefore(from, "move_path");
      if (to) await tracker.recordBefore(to, "move_path");
    } else if (name === "bash" || name === "shell") {
      const command = stringField(input, "command") ?? "";
      const classified = classifyBashCommand(command, { workspaceRoot: this.options.workspaceRoot });
      const lane = classified.lane;
      if (shouldScanBashCommand(this.options.settings, classified)) {
        // Plan 109/111 (L-C): scope the scan to the command's own target directories when they can be
        // safely extracted (undefined falls back to the previous full-workspace-scan behavior).
        // 인자가 곧 대상인 등급(쓰기·삭제)에서만 좁힌다 (A1). `python scripts/gen.py` 의 인자는 스크립트이지 그것이 쓸
        // 곳이 아니다 — 거기로 좁히면 스크립트가 루트에 쓴 파일을 놓친다.
        const platform = resolveCommandEnvironment(this.options.settings).platform;
        const scanRoots = requiresPlanFirstForBashLane(lane) ? extractBashScanTargetDirs(command, this.options.workspaceRoot, platform) : undefined;
        await tracker.beginBashScan(scanRoots);
      }
    } else if (name === "agent" || name === "multi_agent" || name === "delegate_task") {
      // Sub-agent work happens in separate processes/worktrees; main-workspace effects (if any)
      // arrive at merge time. Record a non-reversible note so /undo surfaces it honestly.
      tracker.recordNonReversible({ kind: "background-task", detail: `${name} delegated sub-agent work (worktree/process changes are not auto-reversible).` });
      tracker.markUntrackedEffect();
    } else if (isMutatingPermission(this.options.registry.get(normalizeToolName(name))?.spec.permission)) {
      /*
       * 위 목록에 없는 쓰기 도구 (31회차 R31-1).
       *
       * 종전에는 여기까지 오면 아무것도 기록하지 않았다. 그래서 `excel_create` 가
       * `report.xlsx` 를 만든 실행에서 화면이 **"파일 변경 없이 완료"** 라고 말하고
       * 되돌리기도 주지 않았다(실측 2026-09-01). `deriveChangeSummary` 는 빈 추적을
       * "지켜봤는데 아무것도 없었다" 로 읽고, 그것이 이 앱에서 안심을 말할 수 있는
       * 유일한 근거다 — 지켜보지 않았는데 지켜봤다고 답한 셈이다.
       *
       * 같은 목록에서 빠져 있던 쓰기 도구: `excel_create` · `excel_edit_cells` ·
       * `ppt_create` · `ast_grep_replace` · `create_dir` 등.
       *
       * 경로를 알 수 있으면 기록하고, 알 수 없으면 **비가역으로 등재한다.** 위의 network
       * 갈래가 쓰는 방식과 같다 — "되돌릴 수 없다" 는 언제나 "안 바뀌었다" 보다 낫다.
       */
      const p = stringField(input, "path");
      if (p) await tracker.recordBefore(p, "tool");
      else {
        tracker.recordNonReversible(unpathedToolEffect(name));
        // 작업공간 파일을 건드리지 않는 도구는 "변경 없이 완료" 를 지우지 않는다 (BUG-101 독립 검토). `todo_write` 한 번으로
        // 읽기만 한 실행의 안심 카드가 사라졌다.
        if (!NO_WORKSPACE_FILE_EFFECT_TOOLS.has(normalizeToolName(name))) tracker.markUntrackedEffect();
      }
    }
  }

  /** Undo: snapshot post-mutation state for the same tools. */
  private async captureMutationAfter(name: string, input: unknown): Promise<void> {
    const tracker = this.mutationTracker;
    if (!tracker) return;
    if (name === "write_file" || name === "edit_file") {
      const p = stringField(input, "path");
      if (p) await tracker.recordAfter(p);
    } else if (name === "patch_file") {
      for (const p of patchTargets(input)) await tracker.recordAfter(p);
    } else if (name === "move_path") {
      const from = stringField(input, "from");
      const to = stringField(input, "to");
      if (from) await tracker.recordAfter(from);
      if (to) await tracker.recordAfter(to);
    } else if (name === "bash" || name === "shell") {
      const command = stringField(input, "command") ?? "";
      const classified = classifyBashCommand(command, { workspaceRoot: this.options.workspaceRoot });
      const lane = classified.lane;
      if (shouldScanBashCommand(this.options.settings, classified)) {
        await tracker.endBashScan(command);
      } else {
        tracker.recordNonReversible({ kind: "bash", detail: command.slice(0, 200) });
        /*
         * 스캔하지 않은 셸 명령 (2026-10-02, 종합 QA 2회차 BUG-101).
         *
         * 읽기 전용 등급만 안심을 유지한다. 그 밖(빌드·시험 등급, 스캔이 꺼진 설정)은 잡지 못한 변경이 있을 수 있다 —
         * 추적된 변경이 있어도 결과와 되돌리기가 그 사실을 말해야 한다 (종합 QA 2026-10-17, A1 · M1).
         */
        if (lane !== "read_only" || classified.opaqueEffects) tracker.markUntrackedEffect();
      }
    } else if (isMutatingPermission(this.options.registry.get(normalizeToolName(name))?.spec.permission)) {
      // 사전 기록과 짝을 맞춘다 (31회차 R31-1). 짝이 없으면 `after.exists` 가 false 로 남아
      // 만든 파일이 "삭제됨" 으로 분류된다 — 없던 것을 지웠다고 말하는 쪽이 더 나쁘다.
      const p = stringField(input, "path");
      if (p) await tracker.recordAfter(p);
    }
  }

  async execute(runId: string, toolCallId: string, name: string, input: unknown, abortSignal?: AbortSignal): Promise<ToolExecutionOutcome> {
    const { name: normalizedName, input: normalizedInput } = normalizeToolCall(
      name,
      input,
      (candidate) => this.options.registry.get(candidate)?.spec.inputSchema,
    );
    const tool = this.options.registry.get(normalizedName);
    if (!tool) return { ok: false, result: undefined, message: `Unknown tool: ${name}` };
    if (!isToolAllowedForRunPurpose(tool.spec.name, this.options.runPurpose, tool.spec.permission)) {
      return {
        ok: false,
        result: undefined,
        // QA1029 DESKTOP-BUG-001: 분해 런에서는 모델에게 할 일(plan_decompose 호출)을 말한다 — 거절만 하면 약한 모델이 다른 도구를 또 부른다.
        message: this.options.runPurpose === "plan-decomposition"
          ? `Tool '${tool.spec.name}' was not run: this turn only plans. Call plan_decompose with the phases now — the work itself runs in the phases after the plan exists.`
          : this.options.runPurpose === "ambiguity-gate"
            // QA1029 1.7.4 재검증 DESKTOP-R-001: 게이트는 읽기만 한다 — 무엇을 하면 되는지 말한다.
            ? `Tool '${tool.spec.name}' was not run: this turn only assesses how clear the objective is. Use read-only lookups (read_file, grep, glob) if needed, then reply with the JSON verdict — changes happen later, in the plan's phases.`
            : `Tool '${tool.spec.name}' is not available in the ${this.options.runPurpose} execution profile.`,
      };
    }
    const snapshot = this.options.capabilitySnapshot;
    if (snapshot && !snapshot.executableToolNames.has(tool.spec.name)) {
      // Same reason string the renderer shows for the same capability, so a
      // refusal here and a greyed-out card cannot disagree about why.
      return {
        ok: false,
        result: undefined,
        message: `CAPABILITY_NOT_AVAILABLE: '${tool.spec.name}' is not available in the current capability snapshot (revision ${snapshot.revision}).`,
      };
    }
    if (tool.spec.name === "ask_user_question") return this.askUserQuestion(runId, toolCallId, normalizedInput);
    const validation = validateToolInput(tool.spec.inputSchema, normalizedInput);
    if (!validation.ok) {
      // Plan 125 (R-03): carry the accepted shape back to the model. The bare error alone ("phases
      // must be array") left a weak model repeating the same malformed call every iteration.
      const shape = describeSchemaShape(tool.spec.inputSchema);
      const detail = `${validation.errors.join("; ")}${shape ? `. ${shape}` : ""}`;
      return { ok: false, result: undefined, message: `Invalid ${tool.spec.name} input: ${detail}` };
    }

    // F-4 (Plan 104): gate write_file on having seen the file it is about to overwrite in this
    // conversation (what counts as "seen" is recorded after a tool succeeds — `recordSeenAfterSuccess`).
    // Checked before permissions so a write that will be rejected anyway does not first interrupt the
    // user with an approval prompt.
    if (normalizedName === "write_file") {
      const freshnessBlock = await this.checkWriteFreshness(normalizedInput);
      if (freshnessBlock) return freshnessBlock;
    }

    // Plan 52: RUN (autonomous) mode bypasses the Plan First gate — autonomous coding should not stall
    // waiting for an approved plan. Other modes still enforce Plan First when enabled.
    const runAutonomous = this.options.settings?.mode === "run" && this.options.settings?.run?.autoApprove === true;
    if (this.options.planFirstGuard && !runAutonomous) {
      try {
        const planFirst = await this.runBoundedStage(
          runId,
          "plan-first",
          TOOL_PRECONDITION_DEADLINE_MS,
          () => this.options.planFirstGuard!.assertToolAllowed(tool.spec, normalizedInput),
          abortSignal,
        );
        if (!planFirst.allowed) return { ok: false, result: undefined, message: planFirst.reason };
      } catch (error) {
        return { ok: false, result: undefined, message: error instanceof Error ? error.message : String(error) };
      }
    }

    const decision = this.options.permissions.evaluate(tool.spec, normalizedInput);
    if (decision.state === "deny") {
      /*
       * 왜 이 거부에만 표식을 다나 (2026-08-23, 7회차 평가 W-3).
       *
       * 권한 정책이 만든 거부는 평범한 도구 오류와 **성질이 다르다.** 도구를 갈아타도
       * 결과가 같다 — 설정이 막고 있기 때문이다. 실측: readOnly에서 edit_file ·
       * write_file · bash · patch_file이 차례로 거부됐는데 에이전트가 도구 10종을
       * 2바퀴 돌고 226초에도 끝나지 않았다. 그 사이 read_file 같은 읽기가 성공하면서
       * 기존 `consecutiveToolFailures`가 매번 0으로 초기화돼 가드가 걸리지 않았다.
       *
       * 태그를 위로 올려 런타임이 이 부류만 따로 셀 수 있게 한다.
       */
      const policyDenied = decision.policyTags?.find((tag) => tag.startsWith("mode:") || tag.startsWith("tool-access:"));
      return { ok: false, result: undefined, message: decision.reason, policyDenied };
    }
    /** Plan 171 §7: 이 호출의 승인이 어떻게 정해졌나 — 물었을 때만(훅 문맥 `permission`). */
    let permissionAnswer: { decision: "approved" | "denied"; source: "user" | "stored-rule" | "auto-policy" } | undefined;
    if (decision.state === "ask") {
      const scope = decision.suggestedScope ?? this.options.permissions.scopeFor(tool.spec, normalizedInput);
      // tool-access:protected means "always requires confirmation" (Plan 52 §3.2) — a stored trust
      // rule must not silently bypass it, so protected decisions skip the trust shortcut.
      const trustBypassable = !decision.critical && !decision.policyTags?.includes("tool-access:protected");
      const runScope = tool.spec.name === "bash" ? this.options.permissions.runScopeFor(tool.spec, normalizedInput) : undefined;
      // 신뢰 규칙은 앞 두 단어만 비교하므로 `npm test` 규칙이 `npm test && curl …` · `npm test > .env` 까지 통과시켰다 (2026-11-06 QA 수정 묶음 H). "이번 실행 동안 허용" 과 같은 기준으로 범위가 없는 bash 명령은 규칙을 보지 않고 묻는다.
      const trustRuleApplies = trustBypassable && (tool.spec.name !== "bash" || runScope !== undefined);
      const trusted = this.options.trustStore && trustRuleApplies
        ? await this.runBoundedStage(
          runId,
          "trust-check",
          TOOL_PRECONDITION_DEADLINE_MS,
          () => this.options.trustStore!.isTrusted(scope, this.options.workspaceRoot),
          abortSignal,
        )
        : false;
      if (trustBypassable && this.options.prompter.isAllowedForRun?.(tool.spec.name, runScope) === true) {
        // 이번 프로세스에서 사람이 이 범위(bash 는 명령 종류, 나머지는 도구)를 허용했다 (VS2022 카드, 2026-11-05 · 11-06 사용자 결정). 카드를 다시 띄우지 않는다.
        permissionAnswer = { decision: "approved", source: "stored-rule" };
        this.emit({ type: "permission-result", timestamp: now(), runId, requestId: `${runId}:${toolCallId}:allowed-for-run`, tool: tool.spec.name, approved: true, reason: "Allowed for this run.", policyTags: decision.policyTags, toolCallId, decisionSource: "stored-rule" });
      } else if (trusted) {
        // Plan 171 §4.6: 저장된 신뢰 규칙 통과는 `stored-rule` — 사용자 결정이 아니다.
        permissionAnswer = { decision: "approved", source: "stored-rule" };
        this.emit({ type: "permission-result", timestamp: now(), runId, requestId: `${runId}:${toolCallId}:trusted`, tool: tool.spec.name, approved: true, reason: "Allowed by trust rule.", policyTags: decision.policyTags, toolCallId, decisionSource: "stored-rule" });
      } else {
        this.permissionSeq += 1;
        const requestId = `${runId}:${toolCallId}:permission:${this.permissionSeq}`;
        this.emit({ type: "permission-request", timestamp: now(), runId, requestId, tool: tool.spec.name, reason: decision.reason, critical: decision.critical, input: normalizedInput, ...(runScope ? { runScope } : {}) });
        const answer = await this.options.prompter.requestPermission({ requestId, tool: tool.spec.name, input: normalizedInput, decision, ...(runScope ? { runScope } : {}) });
        // Plan 171 §4.6: 출처는 prompter 가 밝힌 것만 — 없으면 `auto-policy`(거짓 사용자 결정 금지).
        const decisionSource = answer.source === "user" ? "user" : "auto-policy";
        permissionAnswer = { decision: answer.approved ? "approved" : "denied", source: decisionSource };
        this.emit({ type: "permission-result", timestamp: now(), runId, requestId, tool: tool.spec.name, approved: answer.approved, reason: answer.reason, policyTags: decision.policyTags, toolCallId, decisionSource });
        if (!answer.approved) {
          // P1-5: auto-record permission-blocked notification (best-effort, never blocks the tool result).
          import("../runtime/NotificationStore.js").then(({ NotificationStore }) =>
            new NotificationStore(this.options.workspaceRoot).record("permission-blocked", `${tool.spec.name}: ${answer.reason ?? "denied by user"}`),
          ).catch(() => undefined);
          /*
           * 사람이 거부한 것도 **같은 부류**다 (2026-08-23, 결함 대장 후속).
           *
           * W-3에서 정책 거부를 셌는데 사용자의 거부는 태그가 없어 빠져 있었다.
           * 둘 다 "도구를 갈아타도 결과가 같다"는 성질이 같으므로 같이 센다.
           * 재시도로 풀리지 않는 거절을 반복하게 두면 사용자가 ❌의 벽을 보며
           * 직접 중단해야 한다 — 고치려던 것이 그것이었다.
           */
          /*
           * 무응답(시간 초과)은 사람의 결정이 아니다 (4차 QA Q4-14). `no-response` 로 달아 "권한 거부 N회" 셈에서 뺀다 — 연속 무응답은 호스트의
           * 무응답 종료가 끝내므로, 둘이 함께 나와 사용자가 거부하지 않았는데 "거부했다" 는 안내까지 읽던 일이 없어진다.
           */
          return { ok: false, result: undefined, message: answer.reason, policyDenied: answer.noResponse === true ? "no-response" : "user-denied" };
        }
        // 승인 카드가 열려 있던 동안(분 단위일 수 있다) 사용자가 그 파일을 고쳤을 수 있다 — 쓰기 직전에 한 번 더 본다 (독립 검토 LOW-4).
        if (normalizedName === "write_file") {
          const changedWhileAsking = await this.checkWriteFreshness(normalizedInput);
          if (changedWhileAsking) return changedWhileAsking;
        }
      }
    }

    if (this.options.hookExecutor && this.options.settings) {
      try {
        await this.runBoundedStage(
          runId,
          "pre-hook",
          TOOL_POSTPROCESS_DEADLINE_MS,
          () => this.options.hookExecutor!.runPreToolUse(
            { runId, toolName: normalizedName, toolInput: normalizedInput, settings: this.options.settings!, toolCallId },
            (event) => this.emit(event),
          ),
          abortSignal,
        );
      } catch (error) {
        return { ok: false, result: undefined, message: `Tool pre-hook failed: ${error instanceof Error ? error.message : String(error)}` };
      }
    }

    // Undo: capture pre-mutation file state before the tool runs (write/edit/patch/bash/agents).
    // Plan 109/111 (L-E): timed so bash/shell results can report the undo-scan overhead separately
    // from the command's own execution time — otherwise "why is this slow" is unanswerable from the
    // tool result alone.
    const mutationBeforeStart = Date.now();
    await this.runBoundedStage(
      runId,
      "mutation-before",
      TOOL_MUTATION_STAGE_DEADLINE_MS,
      () => this.captureMutationBefore(normalizedName, normalizedInput),
      abortSignal,
    ).catch(() => undefined);
    const mutationBeforeMs = Date.now() - mutationBeforeStart;

    // Retry transient tool failures (network/timeouts) up to `retry.maxAttempts` when enabled.
    // Only network-permission tools are retried so we never re-run mutating side effects.
    const retry = this.options.retry;
    // MCP bridge calls may mutate remote state even when the transport reports a transient
    // response failure. Do not replay them without an explicit idempotency contract; the built-in
    // web fetch/search tools remain eligible for the existing bounded retry policy.
    const isRetryEligible = retry?.enabledForTools
      && !tool.spec.name.startsWith("mcp_")
      && (tool.spec.permission === "network" || tool.spec.name === "web_fetch" || tool.spec.name === "web_search");
    const maxAttempts = isRetryEligible ? Math.max(1, retry?.maxAttempts ?? 1) : 1;
    // 유한한 수가 아니면 값이 없을 때와 같이 500 이다 — `Math.max(0, NaN)` 은 NaN 이고 setTimeout(NaN) 은 1 ms 라 대기가 사라졌다 (2026-10-21).
    const baseDelayMs = Number.isFinite(retry?.baseDelayMs) ? Math.max(0, retry!.baseDelayMs) : 500;
    /*
     * 재시도 대기에 상한을 둔다 — 공급자 재시도(`RetryPolicy`)와 같은 30 s (2026-10-21, 최대 상한 한도).
     * `retry.maxAttempts` 가 6 일 때는 `baseDelayMs × 2^(n-1)` 이 최대 30000 × 16 = 8 분이라 상한이 없어도 됐다. 99 까지 열리면
     * n=18 에서 2^31-1 ms 를 넘고, Node 는 그 setTimeout 을 1 ms 로 바꾼다 — 대기가 사라져 남은 시도가 연달아 발화한다(실측: 300 ms 에 25회).
     */
    const retryDelayMs = (attempt: number): number => Math.min(baseDelayMs * Math.pow(2, attempt - 1), 30_000);
    let lastError: unknown;
    let lastSoftFailure: { ok: false; result: unknown; message: string; messageIsResult?: true; injects?: string[]; gateProcessed?: true; gateEvidence?: string[]; policyDenied?: string } | undefined;
    // Plan 108 (T-3): applies per attempt (a retry gets its own fresh budget). 0 disables entirely.
    const watchdogMs = this.options.settings?.tools.watchdogTimeoutMs ?? 0;
    const watchdogApplies = watchdogMs > 0 && !WATCHDOG_EXEMPT_TOOLS.has(tool.spec.name);
    for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
      // Plan 117 F-08: pass the tool a signal that aborts on EITHER the run's own abort OR the
      // watchdog timeout, so a cancellable tool runs its process-tree cleanup instead of leaking a
      // live process when the watchdog abandons it. Fresh per attempt so a retry gets a clean signal.
      const attemptAbort = new AbortController();
      const onOuterAbort = () => attemptAbort.abort();
      if (abortSignal?.aborted) attemptAbort.abort();
      else abortSignal?.addEventListener("abort", onOuterAbort, { once: true });
      // Plan 169 §5.3: 게이트가 켜져 있을 때만 시도마다 새 sink — 없으면 도구는 지금처럼 동작한다.
      const sink: MemoryArtifactSink | undefined = this.outputGate?.createSink({ runId, toolCallId, attempt, toolName: tool.spec.name, input: normalizedInput });
      try {
        const execPromise = tool.execute(normalizedInput, {
          workspaceRoot: this.options.workspaceRoot,
          // 1.8.0 S5: `connect-data:` reads resolve against this — the resolver's answer, never the model's.
          workspaceDataDir: managedDataDirFor(this.options.workspaceRoot),
          runPurpose: this.options.runPurpose,
          sessionId: this.options.sessionId,
          activeProfileId: this.options.activeProfileId,
          planStore: this.options.planStore,
          emit: (event) => this.emit(event),
          runId,
          // GUI_Plan 46 S5: 이미 인자로 받고 있던 값을 도구에게 전달만 한다. 도구는
          // `traceStep()`으로 내부 단계를 남길 때 이 값을 상관키로 쓴다.
          toolCallId,
          settings: this.options.settings,
          secrets: this.options.secrets,
          abortSignal: attemptAbort.signal,
          cliPath: this.options.cliPath,
          ...(this.options.permissions.requiresAgentMergeApproval() ? { confirmAgentMerge: (request: AgentMergeApprovalRequest) => this.confirmAgentMerge(runId, toolCallId, tool.spec.name, request) } : {}),
          ...(sink ? { artifactSink: sink, readFileMaxBytes: this.outputGate!.readFileMaxBytes(this.options.settings?.tools.readFile?.maxBytes) } : {}),
        });
        const result = watchdogApplies ? await raceWithWatchdog(execPromise, watchdogMs, tool.spec.name, () => attemptAbort.abort()) : await execPromise;
        // Undo: capture post-mutation state (covers ok and soft-fail; tool already settled).
        const mutationAfterStart = Date.now();
        await this.runBoundedStage(
          runId,
          "mutation-after",
          TOOL_MUTATION_STAGE_DEADLINE_MS,
          () => this.captureMutationAfter(normalizedName, normalizedInput),
          abortSignal,
        ).catch(() => undefined);
        // Plan 109/111 (L-E): merge the undo-scan overhead into the bash/shell result content, in
        // place, so every downstream use (success/soft-fail/hooks) sees it.
        if ((normalizedName === "bash" || normalizedName === "shell") && result.content && typeof result.content === "object") {
          (result.content as Record<string, unknown>).overheadMs = mutationBeforeMs + (Date.now() - mutationAfterStart);
        }
        /*
         * Plan 169 §5.2: 도구 출력 게이트 — 결과가 정해진 바로 그 자리에서, 시도마다(재시도 회차는 `attempt`). 모델 · 훅 · 화면은 게이트가
         * 만든 envelope 를 받는다. 쓰기 신선도 기억 · 재시도 판정은 도구가 돌려준 원래 결과로 한다. 게이트가 던지면 원래 결과를 그대로
         * 보낸다(게이트가 결과를 삼키지 않는다) — 실패는 `trace-step` 으로만 남긴다(원문 없이).
         */
        let gated: GateProcessOutput | undefined;
        if (this.outputGate) {
          try {
            gated = await this.outputGate.process({ runId, toolCallId, attempt, toolName: normalizedName, input: normalizedInput, ok: result.ok, content: result.content, ...(sink ? { sink } : {}) });
          } catch (error) {
            // 리뷰 L-2: 게이트가 켜진 도구는 원본을 sink 로 넘기고 결과를 덜 자를 수 있다(web_fetch 실패 본문 8 MB). 성공 결과는 뒤의 절단 훅이
            // 상한을 걸지만 실패 결과는 훅을 지나지 않는다 — 실패로 물러설 때 같은 상한(구조 보존)을 건다. 게이트가 꺼져 있으면 이 갈래가 없다.
            const cap = this.options.settings?.hooks?.toolOutputTruncator?.maxOutputChars ?? 20_000;
            const bounded = result.ok ? undefined : reduceStructured(result.content, cap, (value) => {
              try { return JSON.stringify(value)?.length ?? 0; } catch { return String(value).length; }
            });
            gated = bounded?.reduced ? { content: bounded.value, processed: false, evidence: [], artifactIds: [], rawBytes: 0, returnedBytes: 0 } : undefined;
            traceStep({ emit: (event) => this.emit(event), toolCallId }, "tool-output-gate", "process", {
              status: "error",
              detail: `gate failed (${error instanceof Error ? error.name : "unknown"}); the original result was passed through`,
            });
          }
        }
        const deliveredContent = gated ? gated.content : result.content;
        const gateMarks = gated?.processed ? { gateProcessed: true as const, ...(gated.evidence.length > 0 ? { gateEvidence: gated.evidence } : {}) } : {};
        if (result.ok) {
          // 쓰기 신선도 가드가 볼 "본 것" — 성공한 결과만 (종합 QA 2026-10-17, 신선도 가드). 실패해도 도구 결과는 그대로다.
          await this.recordSeenAfterSuccess(normalizedName, normalizedInput, result.content).catch(() => undefined);
          if (["write", "execute", "network", "write-light", "execute-light"].includes(tool.spec.permission)) {
            await this.runBoundedStage(
              runId,
              "mutation-checkpoint",
              TOOL_POSTPROCESS_DEADLINE_MS,
              () => this.options.mutationCheckpoint?.({ toolName: normalizedName, input: normalizedInput }) ?? Promise.resolve(),
              abortSignal,
            ).catch(() => undefined);
          }
          let finalResult: unknown = deliveredContent;
          let hookInjects: string[] | undefined;
          if (this.options.hookExecutor && this.options.settings) {
            const postHook = await this.runBoundedStage(
              runId,
              "post-hook",
              TOOL_POSTPROCESS_DEADLINE_MS,
              () => this.options.hookExecutor!.runPostToolUse(
                { runId, toolName: normalizedName, toolInput: normalizedInput, result: deliveredContent, ok: true, settings: this.options.settings!, ...(gated?.processed ? { gateProcessed: true } : {}), toolCallId, ...(permissionAnswer ? { permission: permissionAnswer } : {}) },
                (event) => this.emit(event),
              ),
              abortSignal,
            ).catch(() => ({ injects: [] as string[], replaceResult: undefined }));
            if (postHook.replaceResult !== undefined) finalResult = postHook.replaceResult;
            if (postHook.injects.length > 0) hookInjects = postHook.injects;
          }
          return { ok: true, result: finalResult, injects: hookInjects, ...gateMarks };
        }
        const softMessage = toolResultMessage(result.content);
        // 사람이 병합 카드를 거절했다 (G 검토 LOW-2). 도구는 아무것도 하지 않았으니 시작 때 남긴 "바꿨을 수 있다" 를 거두고, 호스트에는 카드 거부와 같게 알린다.
        const mergeRefused = normalizedName === "apply_agent_merge" && (result.content as { reason?: unknown } | undefined)?.reason === AGENT_MERGE_NOT_APPROVED;
        if (mergeRefused) this.mutationTracker?.retractUntrackedEffect(unpathedToolEffect(normalizedName));
        let softInjects: string[] | undefined;
        if (this.options.hookExecutor && this.options.settings) {
          const postHookFail = await this.runBoundedStage(
            runId,
            "post-hook",
            TOOL_POSTPROCESS_DEADLINE_MS,
            () => this.options.hookExecutor!.runPostToolUse(
              { runId, toolName: normalizedName, toolInput: normalizedInput, result: deliveredContent, ok: false, settings: this.options.settings!, ...(gated?.processed ? { gateProcessed: true } : {}), toolCallId, ...(permissionAnswer ? { permission: permissionAnswer } : {}) },
              (event) => this.emit(event),
            ),
            abortSignal,
          ).catch(() => ({ injects: [] as string[] }));
          if (postHookFail.injects.length > 0) softInjects = postHookFail.injects;
        }
        // `messageIsResult`: this message IS `result` serialised (`toolResultMessage` above), not a
        // separate explanation. Callers that put both in one payload were sending the model the same
        // object twice — a failing `npm test` went out as ~2KB of JSON and again as an escaped copy
        // of the same JSON (9회차 B-2). Only this branch is a duplicate; every other failure return
        // carries a distinct message (a denial reason, an invalid-input detail, a question), which is
        // why the fact is stated here rather than guessed downstream from `result !== undefined`.
        lastSoftFailure = { ok: false, result: deliveredContent, message: softMessage, messageIsResult: true, injects: softInjects, ...gateMarks, ...(mergeRefused ? { policyDenied: "user-denied" } : {}) };
        if (isRetryEligible && attempt < maxAttempts && TRANSIENT_TOOL_ERROR_RE.test(softMessage)) {
          this.emit({ type: "retry", timestamp: now(), runId, attempt: attempt + 1, message: `Tool ${tool.spec.name} transient failure; retrying (${attempt + 1}/${maxAttempts}).`, maxAttempts });
          await sleep(retryDelayMs(attempt), abortSignal);
          if (abortSignal?.aborted) break;
          continue;
        }
        return lastSoftFailure;
      } catch (error) {
        lastError = error;
        // Undo: a tool that threw may still have made partial file changes — best-effort capture.
        await this.runBoundedStage(
          runId,
          "mutation-after",
          TOOL_MUTATION_STAGE_DEADLINE_MS,
          () => this.captureMutationAfter(normalizedName, normalizedInput),
          abortSignal,
        ).catch(() => undefined);
        const message = error instanceof Error ? error.message : String(error);
        if (isRetryEligible && attempt < maxAttempts && TRANSIENT_TOOL_ERROR_RE.test(message)) {
          this.emit({ type: "retry", timestamp: now(), runId, attempt: attempt + 1, message: `Tool ${tool.spec.name} transient error; retrying (${attempt + 1}/${maxAttempts}).`, maxAttempts });
          await sleep(retryDelayMs(attempt), abortSignal);
          if (abortSignal?.aborted) break;
          continue;
        }
        // Run postToolUse hooks on thrown errors so hooks always see a paired post event.
        if (this.options.hookExecutor && this.options.settings) {
          await this.runBoundedStage(
            runId,
            "post-hook",
            TOOL_POSTPROCESS_DEADLINE_MS,
            () => this.options.hookExecutor!.runPostToolUse(
              { runId, toolName: normalizedName, toolInput: normalizedInput, result: undefined, ok: false, settings: this.options.settings!, toolCallId, ...(permissionAnswer ? { permission: permissionAnswer } : {}) },
              (event) => this.emit(event),
            ),
            abortSignal,
          ).catch(() => undefined);
        }
        return { ok: false, result: undefined, message };
      } finally {
        // Plan 117 F-08: detach the outer-abort listener so this per-attempt controller does not keep
        // the long-lived run abortSignal referencing a stale closure across the run's other tool calls.
        sink?.release();
        abortSignal?.removeEventListener("abort", onOuterAbort);
      }
    }
    return lastSoftFailure ?? { ok: false, result: undefined, message: lastError instanceof Error ? lastError.message : String(lastError) };
  }

  private emit(event: RuntimeEvent): void {
    (this.emitOverride ?? this.options.emit)(event);
  }

  private async askUserQuestion(runId: string, toolCallId: string, input: unknown): Promise<{ ok: boolean; result: unknown; message?: string }> {
    const parsed = parseUserQuestionInput(input);
    const questionId = `${runId}:${toolCallId}:question`;
    this.emit({
      type: "user-question",
      timestamp: now(),
      runId,
      questionId,
      toolCallId,
      question: parsed.question,
      choices: parsed.choices,
      defaultAnswer: parsed.defaultAnswer,
      input,
    });
    const result = this.options.questionHandler
      ? await this.options.questionHandler.askUserQuestion({ ...parsed, questionId, toolCallId, announced: true })
      : { answered: false, reason: "User input required in noninteractive mode." };
    this.emit({ type: "user-answer", timestamp: now(), runId, questionId, toolCallId, answered: result.answered, reason: result.reason });
    if (!result.answered) return { ok: false, result: { questionId, question: parsed.question }, message: result.reason };
    return { ok: true, result: { questionId, answer: result.answer ?? "", source: result.source ?? "host" } };
  }
}

/**
 * 쓰기 등급이지만 작업공간 파일에 닿지 않는 도구 (BUG-101 독립 검토, 2026-10-02).
 *
 * 경로 없는 쓰기 도구는 "확인하지 못한 효과" 로 세어 빈 기록의 안심 카드를 지운다. 이 도구들은 앱이 관리하는 상태
 * (할 일 목록 · 작업 기록 · 기억 저장소 · 샌드박스 조회 · MCP 서버 정지)만 바꾸므로 세지 않는다. 작업공간에 병합하는
 * `apply_agent_merge` 는 **여기 넣지 않는다** — 그것은 파일을 바꾼다.
 */
export const NO_WORKSPACE_FILE_EFFECT_TOOLS: ReadonlySet<string> = new Set([
  "todo_write",
  "sandbox_probe",
  "brain_write",
  "worker_task",
  "worker_task_output",
  "worker_task_stop",
  "background_cancel",
  "skill_mcp_stop",
]);

/**
 * 이 셸 명령에 사전·사후 스냅샷을 찍는가 (종합 QA 2026-10-17, A1).
 *
 * 종전에는 쓰기·삭제·경계 밖·비밀 등급만 찍었다. `node -e "…writeFileSync('notes.md')"` 는 `unknown` 이라 스냅샷이
 * 없었고, 그 실행의 결과 카드와 [이 실행 되돌리기] 는 덮어쓴 notes.md 를 몰랐다. 작업 폴더를 바꿀 수 있는 명령은
 * 읽기 전용이 아닌 모든 등급이다(`npm test` 도 스냅숏·산출물을 쓴다). 비용은 기존 상한(`undo.bashScanMaxFiles`·
 * `bashScanMaxMs`)이 막고, 상한을 넘으면 그 명령은 "잡지 못한 변경" 으로 결과와 되돌리기에 남는다.
 * `requiresPlanFirstForBashLane` 은 Plan First 가 쓰는 다른 질문이라 그대로 둔다.
 *
 * 독립 검토 후속 (종합 QA 2026-10-17, H2 · M1):
 *   - 파일 영향을 읽을 수 없는 명령(`opaqueEffects` — 인라인 코드 · 변수 경로)은 등급과 무관하게 찍는다. 등급은 명령의
 *     첫 모습으로 정해지는 경우가 있어, 그것만 믿으면 `ls; python -c …` 같은 연쇄가 다시 빠진다.
 *   - 빌드·시험(`test_build`)은 찍지 않는다. 찍으면 `npm run build` 의 산출물(`dist/` …)이 "이 실행의 변경" 이 되고
 *     [이 실행 되돌리기] 가 그것을 지웠으며, 큰 저장소에서는 시험 한 번마다 스캔 상한(쪽마다 최대 3초)을 썼다. 대신
 *     사후 단계가 "잡지 못한 효과" 로 세어(`markUntrackedEffect`) 결과와 되돌리기가 그 사실을 말한다.
 */
/** 입력에 경로가 없는 쓰기 도구의 비가역 기록. 일어나지 않았다고 밝혀지면 같은 기록을 거둔다. */
function unpathedToolEffect(name: string): UndoNonReversibleEffect {
  return { kind: "external", detail: `${name} may have changed files (no path in its input; not auto-reversible).` };
}

function shouldScanBashCommand(settings: ConnectSettings | undefined, classified: { lane: string; opaqueEffects?: true }): boolean {
  if (settings?.undo.includeBashWorkspaceWrites !== true) return false;
  if (classified.opaqueEffects) return true;
  return classified.lane !== "read_only" && classified.lane !== "test_build";
}

// F-1 (Plan 104): a tool's failure conclusion (e.g. a test/build summary) is often at the END of its
// output. Head-only truncation showed the model the start of a long failure but not why it failed,
// prompting a re-run "to check the result" (a tool-call loop). Bash shapes its OWN stdout/stderr before
// this point (see baseTools.ts), so this is now a defensive net for every other tool's content.
const TOOL_RESULT_MESSAGE_MAX_CHARS = 4000;
const TOOL_RESULT_MESSAGE_HEAD_CHARS = 2000;
const TOOL_RESULT_MESSAGE_TAIL_CHARS = 1500;

function truncateHeadTail(text: string): string {
  if (text.length <= TOOL_RESULT_MESSAGE_MAX_CHARS) return text;
  const head = text.slice(0, TOOL_RESULT_MESSAGE_HEAD_CHARS);
  const tail = text.slice(text.length - TOOL_RESULT_MESSAGE_TAIL_CHARS);
  const omitted = text.length - TOOL_RESULT_MESSAGE_HEAD_CHARS - TOOL_RESULT_MESSAGE_TAIL_CHARS;
  return `${head}\n…[${omitted} chars omitted]…\n${tail}`;
}

function toolResultMessage(content: unknown): string {
  if (typeof content === "string") return truncateHeadTail(content);
  try {
    return truncateHeadTail(JSON.stringify(content));
  } catch (_error) {
    return truncateHeadTail(String(content));
  }
}

function now(): string {
  return new Date().toISOString();
}

function stringField(input: unknown, key: string): string | undefined {
  if (!input || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>)[key];
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

/**
 * 쓰기 신선도 가드의 내용 지문 (종합 QA 2026-10-17, 신선도 가드). 일반 파일만 — 없거나 디렉터리면 undefined(새 파일로 본다).
 * 상한 이하는 내용의 sha256, 넘으면 크기+mtime 이다. 상한을 넘나들며 형식이 바뀌면 "바뀜" 으로 읽힌다 — 막는 쪽으로 틀린다.
 * 마감을 넘으면 "모름"(undefined)이다 (독립 검토 LOW-6): 쓰기 검사는 막지 않고(종전 동작), 기록은 그 경로를 잊는다.
 */
/**
 * 성공한 write_file 이 대상을 **새로 만들었나** — 도구가 쓰기 직전에 잰 사실을 읽는다 (종합 QA 2026-10-17, 1.6.48 회귀 · 검토 HIGH).
 * 내장 write_file 은 기존 파일을 덮으면 `replacedExisting: true` 를 싣는다(`baseTools.ts`). 그 모양(`bytes` 수)이 아니면 모른다 —
 * 모르면 만들지 않은 것으로 본다(압축 뒤 한 번 막히는 쪽이 안전하다).
 */
function writeFileCreatedTarget(content: unknown): boolean {
  if (!content || typeof content !== "object") return false;
  const report = content as { bytes?: unknown; replacedExisting?: unknown };
  return typeof report.bytes === "number" && report.replacedExisting !== true;
}

async function fileFingerprint(absolutePath: string): Promise<string | undefined> {
  return withOperationDeadline(
    { stage: "tool.write-freshness", timeoutMs: FRESHNESS_FINGERPRINT_DEADLINE_MS },
    () => readFileFingerprint(absolutePath),
  ).catch(() => undefined);
}

async function readFileFingerprint(absolutePath: string): Promise<string | undefined> {
  let info;
  try {
    info = await stat(absolutePath);
  } catch {
    return undefined;
  }
  if (!info.isFile()) return undefined;
  if (info.size > FRESHNESS_HASH_MAX_BYTES) return `stat:${info.size}:${info.mtimeMs}`;
  try {
    return `sha256:${createHash("sha256").update(await readFile(absolutePath)).digest("hex")}`;
  } catch {
    return `stat:${info.size}:${info.mtimeMs}`;
  }
}

/** Extract workspace-relative paths touched by a unified-diff patch_file input. */
function patchTargets(input: unknown): string[] {
  const patch = stringField(input, "patch");
  if (!patch) return [];
  let files;
  try {
    files = parseUnifiedPatch(patch);
  } catch {
    return [];
  }
  const targets = new Set<string>();
  for (const file of files) {
    for (const raw of [file.newPath, file.oldPath]) {
      if (!raw) continue;
      const stripped = raw === "/dev/null" ? "" : raw.replace(/^[ab]\//, "");
      if (stripped) targets.add(stripped);
    }
  }
  return [...targets];
}

/**
 * Plan 106 (R-9): retry backoff must not block a stop/cancel. Previously this ignored the tool's
 * abortSignal entirely, so a user-requested stop during the backoff wait had to sit through the full
 * delay (up to baseDelayMs * 2^attempt) before the run actually stopped. Resolving immediately on
 * abort lets the retry loop's `abortSignal?.aborted` check (added alongside this) break out right away.
 */
function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

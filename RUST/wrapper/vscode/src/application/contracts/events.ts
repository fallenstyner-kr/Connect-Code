/**
 * Application Service Contracts — Events
 *
 * Host-neutral event types for streaming runtime events to hosts.
 * MUST NOT import vscode, electron, or DOM APIs.
 */

export type ApplicationEvent =
  | RunStartedEvent
  | RunOutputDeltaEvent
  | RunToolStartedEvent
  | RunToolCompletedEvent
  | RunApprovalRequestedEvent
  | RunApprovalExpiredEvent
  | RunQuestionRequestedEvent
  | RunQuestionExpiredEvent
  | RunPlanUpdatedEvent
  | RunGoalUpdatedEvent
  | RunWorkflowUpdatedEvent
  | RunMultiEditUpdatedEvent
  | RunStatusEvent
  | RunRecoveryEvent
  | RunContextEvent
  | RunQueueUpdatedEvent
  | RunCompletedEvent
  | RunFailedEvent
  | RunCancelledEvent
  | CoworkProposalReadyEvent
  | CoworkProposalAppliedEvent
  | CoworkRevisionCreatedEvent
  | CoworkJobProgressEvent
  | CoworkJobCompletedEvent
  | CoworkJobFailedEvent
  | CoworkTaskUpdatedEvent
  | CoworkProjectCreatedEvent
  | CoworkProjectDeletedEvent
  | WorkspaceChangedEvent
  | AppUpdateAvailableEvent
  | AppUpdateReadyEvent
  | AppFatalErrorEvent;

export interface ApplicationEventEnvelope<T = ApplicationEvent> {
  schemaVersion: 1;
  eventId: string;
  requestId: string;
  workspaceId: string;
  sessionId?: string;
  runId?: string;
  sequence: number;
  occurredAt: string;
  payload: T;
}

export interface RunStartedEvent {
  type: "run.started";
  runId: string;
  mode: string;
  purpose?: string;
}

export interface RunOutputDeltaEvent {
  type: "run.output.delta";
  runId: string;
  delta: string;
}

export interface RunToolStartedEvent {
  type: "run.tool.started";
  runId: string;
  toolCallId: string;
  toolName: string;
  input?: string;
}

export interface RunToolCompletedEvent {
  type: "run.tool.completed";
  runId: string;
  toolCallId: string;
  toolName: string;
  ok: boolean;
  output?: string;
  durationMs?: number;
  /**
   * 실패가 아니라 **사용자가 거부했다** (`ok: false` 와 함께만). 엔진 `tool-error` 의 `policyDenied: "user-denied"` 에서 온다 —
   * 화면이 거부를 "❌ 실패" 로 그리지 않게 (종합 QA 2026-10-17, BUG-046).
   */
  refused?: boolean;
}

export interface RunApprovalRequestedEvent {
  type: "run.approval.requested";
  runId: string;
  approvalId: string;
  actionType: string;
  description: string;
  actionDigest: string;
  /**
   * What approving will actually do, one consequence per line (GUI_Plan 06 §10).
   *
   * Separate from `description`, which is the policy engine's *reason*. A host
   * that derives nothing sends nothing; an empty list means "no specific
   * consequence could be read off the arguments", never "harmless".
   */
  impact?: string[];
  /**
   * How loudly to say it. `critical` marks the four cases §10 requires
   * highlighting: 대량 삭제, 작업공간 밖 쓰기, 되돌릴 수 없는 명령, 그리고 정책
   * 엔진이 이미 critical로 판정한 것.
   */
  severity?: "normal" | "elevated" | "critical";
  /** Structured consent metadata; optional for backwards-compatible hosts. */
  critical?: boolean;
  canAlwaysAllow?: boolean;
  suggestedScope?: { tool: string; commandPrefix?: string; workspaceOnly?: boolean; pathPrefix?: string };
}

export interface RunApprovalExpiredEvent {
  type: "run.approval.expired";
  runId: string;
  approvalId: string;
}

export interface RunQuestionRequestedEvent {
  type: "run.question.requested";
  runId: string;
  questionId: string;
  prompt: string;
  choices?: string[];
}

export interface RunQuestionExpiredEvent {
  type: "run.question.expired";
  runId: string;
  questionId: string;
}

export interface RunPlanUpdatedEvent {
  type: "run.plan.updated";
  runId: string;
  planId: string;
  status: string;
  phaseIndex?: number;
  phaseCount?: number;
  updateRevision?: number;
}

export interface RunGoalUpdatedEvent {
  type: "run.goal.updated";
  runId: string;
  goalId: string;
  status: string;
  iteration?: number;
}

/**
 * Autopilot / plan-execute / ultrawork stage progress (P3-17).
 *
 * The stage *list* travels, not just the current name: a dashboard that knows
 * only "we are in 리뷰" cannot say how many stages there are or which ones have
 * passed, and the runtime has been reporting all of it since workflows existed.
 */
export interface RunWorkflowUpdatedEvent {
  type: "run.workflow.updated";
  runId: string;
  workflowId: string;
  kind: string;
  status: string;
  currentStage?: string;
  stages?: Array<{ name: string; status: string }>;
  evidenceCount?: number;
  errorMessage?: string;
}

export interface RunMultiEditUpdatedEvent {
  type: "run.multiEdit.updated";
  runId: string;
  multiEditId: string;
  status: string;
}

/**
 * 실행이 **왜 오래 걸리는지** 한 줄 (13회차 R13-3).
 *
 * 런타임의 정지 감시가 내는 상태(`updateKey === "stall"`)만 이 형태로 건너온다 — 백엔드
 * 무응답, 응답 중 경과, 도구 실행 중, 승인 대기. 기록이 아니라 **지금 상태**이므로 런마다
 * 마지막 하나만 뜻이 있고, 소비자는 그렇게 다룬다.
 */
export interface RunStatusEvent {
  type: "run.status";
  runId: string;
  /** 이미 표시할 언어로 옮겨진 문장. 아는 문구만 옮기고 나머지는 원문이다. */
  message: string;
}

/**
 * 런타임이 직전 답을 **폐기하고 다시 시켰다**는 사실 (13회차 R13-9).
 *
 * 폐기는 대화 이력에서만 일어나고 화면에서는 일어나지 않는다 — 그 답은 이미 `text-delta`로
 * 흘러간 뒤다. 그래서 같은 결론이 두세 번 남고, 이 이벤트가 "왜 또 나오는지"의 유일한
 * 설명이 된다.
 */
export interface RunRecoveryEvent {
  type: "run.recovery";
  runId: string;
  /** 이미 표시할 언어로 옮겨진 문장. */
  message: string;
}

/**
 * 이 실행이 쓰는 컨텍스트 창 (Plan 167 F-12).
 *
 * 엔진의 `contextWindow` 이벤트를 옮긴 것이다 — `maxTokens` 는 압축 판단과 같은 창(`resolveWindow`)이라
 * 화면의 게이지가 이것을 분모로 쓰면 사용자가 보는 %와 압축이 시작되는 지점이 같아진다.
 * `windowState` 가 `unknown` 이면 아무도 창을 말하지 않아 설정 상한을 쓴 것이다.
 */
export interface RunContextEvent {
  type: "run.context";
  runId: string;
  maxTokens: number;
  windowSource?: "profile-declared" | "profile-model-declared" | "server-reported" | "configured-ceiling" | "adaptive-learned";
  windowState?: "known" | "unknown";
  estimatedTokens?: number;
  /**
   * 이 창을 쓴 실행의 프로필 · 모델 (Plan 167 리뷰 M-11). 화면은 지금 활성 프로필 · 모델과 다르면 이 사건을 분모로 쓰지 않는다 —
   * 프로필을 바꾼 뒤 이전 모델의 창을 보이지 않게. 없으면(옛 사건) 종전대로 쓴다.
   */
  profileId?: string;
  model?: string;
  /** 서버 계측이 꺼진 openai-compat 실행이다 — 창을 모를 때만 "계측을 켜세요" 를 말할 근거 (리뷰 L-13(3)). 아니면 싣지 않는다. */
  serverProbeOff?: true;
}

/**
 * 실행 중에 사용자가 넣은 메시지가 **어떻게 처리됐는지** (P1-5, 14회차 R14-2).
 *
 * 데스크톱은 이 이벤트를 예전부터 내보냈지만 — emit 자리의 주석이 "the renderer needs it
 * to show what is waiting"이라고 적고 있다 — 공유 계약에는 없었고 렌더러에 소비자도
 * 없었다. 그래서 `지금 반영`으로 보낸 메시지가 실행 중 화면 어디에도 남지 않았고, 대화를
 * 다시 열면 저장된 목록에서 나타나 **같은 대화가 두 화면에서 다르게** 보였다.
 *
 * `action`이 `injected`인 것만이 자기 런을 갖지 않는다. 나머지는 차례가 오면
 * `run.started`가 텍스트를 싣고 오므로, 여기서 함께 그리면 두 번 보인다.
 */
export interface RunQueueUpdatedEvent {
  type: "run.queue.updated";
  runId: string;
  action: "added" | "removed" | "drained" | "cleared" | "injected" | "abort-redirect" | "cancelled-all";
  /** 대기 중인 항목 수. */
  size: number;
  /** 사용자가 쓴 그대로. `cancelled-all`에는 없다. */
  text?: string;
  mode?: string;
}

export interface RunCompletedEvent {
  type: "run.completed";
  runId: string;
  outcome: string;
  ponytail?: import("../../skills/PonytailMetrics.js").PonytailRunMetrics;
}

export interface RunFailedEvent {
  type: "run.failed";
  runId: string;
  ponytail?: import("../../skills/PonytailMetrics.js").PonytailRunMetrics;
  error: import("../errors/ApplicationError.js").SerializedAppError;
}

export interface RunCancelledEvent {
  type: "run.cancelled";
  runId: string;
  ponytail?: import("../../skills/PonytailMetrics.js").PonytailRunMetrics;
  reason?: string;
}

export interface CoworkProposalReadyEvent {
  type: "cowork.proposal.ready";
  taskId: string;
  proposalId: string;
  kind: "document" | "image";
  summary: string;
  baseRevisionId: string;
}

export interface CoworkProposalAppliedEvent {
  type: "cowork.proposal.applied";
  proposalId: string;
  newRevisionId: string;
}

export interface CoworkRevisionCreatedEvent {
  type: "cowork.revision.created";
  projectId: string;
  revision: unknown;
}

export interface CoworkJobProgressEvent {
  type: "cowork.job.progress";
  jobId: string;
  progress: number;
  stage: string;
}

export interface CoworkJobCompletedEvent {
  type: "cowork.job.completed";
  jobId: string;
  assetIds: string[];
}

export interface CoworkJobFailedEvent {
  type: "cowork.job.failed";
  jobId: string;
  error: import("../errors/ApplicationError.js").SerializedAppError;
}

export interface CoworkTaskUpdatedEvent {
  type: "cowork.task.updated";
  task: {
    taskId: string;
    projectId: string;
    title: string;
    status: "queued" | "running" | "awaiting-user" | "paused" | "completed" | "failed" | "cancelled";
    progress?: number;
    pendingProposalCount: number;
    runId?: string;
    kind: "document" | "image" | "mixed";
  };
}

/**
 * Cowork 프로젝트가 생기거나 사라졌다 (15회차 R15-5).
 *
 * 데스크톱은 `deleted` 를 예전부터 내보냈지만 공유 계약에는 없었고, 생성 쪽은 이벤트
 * 자체가 없었다. 그래서 프로젝트 목록을 든 화면은 다시 읽으라는 신호를 받지 못해
 * 만들어도 지워도 ↻ 를 손으로 누를 때까지 옛 목록을 보여 줬다.
 *
 * 목록을 싣지 않는다 — 화면은 이미 자기 목록을 읽는 길을 갖고 있다. 여기 사본을 두면
 * 둘이 갈라진다.
 */
export interface CoworkProjectCreatedEvent {
  type: "cowork.project.created";
  projectId: string;
}

export interface CoworkProjectDeletedEvent {
  type: "cowork.project.deleted";
  projectId: string;
}

export interface WorkspaceChangedEvent {
  type: "workspace.changed";
  workspaceId: string;
  displayName: string;
  trustLevel: "untrusted" | "trusted";
}

export interface AppUpdateAvailableEvent {
  type: "app.update.available";
  version?: string;
}

export interface AppUpdateReadyEvent {
  type: "app.update.ready";
  version: string;
  notes?: string;
}

export interface AppFatalErrorEvent {
  type: "app.fatalError";
  error: import("../errors/ApplicationError.js").SerializedAppError;
}

/**
 * Event sink interface — hosts implement this to receive events.
 */
export interface AgentEventSink {
  emit(event: ApplicationEvent): void;
  flush(): Promise<void>;
}

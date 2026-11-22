/**
 * Cowork Domain Contracts — Project / Task / Artifact / Run
 *
 * Core domain manifests and state machines.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/07-cowork-domain-and-storage-plan.md §3-§4
 * Reference: GUI_Plan/21-cowork-state-ipc-error-contracts.md §1, §2
 */

import type { JsonValue } from "./common.js";

// ─── Shared value types ───

export type ArtifactKind = "document" | "image" | "fileset";

export interface ExportProfile {
  format: "md" | "html" | "pdf" | "docx" | "png" | "jpeg" | "webp";
  defaultOptions?: Record<string, JsonValue>;
}

/**
 * A folder the user explicitly granted the Project access to.
 * The real absolute path is stored as an opaque root ID in the secure
 * user-data store; the manifest keeps only the root ID + display name.
 */
export interface ConnectedFolderGrant {
  rootId: string;
  displayName: string;
  grantedAt: string;
  permissions: ("read" | "write")[];
}

export interface CoworkProjectPolicyDefaults {
  /** Require explicit approval before overwriting existing exports. */
  confirmOverwrite: boolean;
  /** Strip EXIF/location metadata on image import by default. */
  stripImageMetadata: boolean;
  /** Max concurrent runs for this project's tasks. */
  maxConcurrentRuns: number;
  /** Days to retain rejected/unapplied proposals before cleanup. */
  proposalRetentionDays: number;
}

// ─── Project Manifest ───

/**
 * A Project has NO kind. One Project can hold document, image and fileset
 * Artifacts simultaneously (07 §2).
 */
export interface CoworkProjectManifestV1 {
  schemaVersion: 1;
  projectId: string;
  name: string;
  description?: string;
  createdAt: string;
  updatedAt: string;
  appVersionCreated: string;
  appVersionUpdated: string;
  /**
   * Cowork's own version line (`COWORK_VERSION`), independent of the host app
   * version above. Optional because projects written before Cowork got its own
   * version track do not carry it; treat a missing value as "pre-0.1.0".
   */
  coworkVersionCreated?: string;
  coworkVersionUpdated?: string;
  taskIndexPath: "tasks/index.json";
  artifactIndexPath: "artifacts/index.json";
  assetsDirectory: "assets";
  connectedFolders: ConnectedFolderGrant[];
  referenceIds: string[];
  instructions?: string;
  projectMemoryEnabled: boolean;
  exportProfiles: ExportProfile[];
  locale?: string;
  policyDefaults: CoworkProjectPolicyDefaults;
  metadata?: Record<string, JsonValue>;
  // Claude Cowork homage: per-project custom guidance
  customInstructions?: string;
  knowledgeBaseRefs?: string[];
  defaultTone?: "formal" | "casual" | "technical" | "creative";
  defaultOutputFormat?: "md" | "html" | "pdf" | "docx";
}

export const DEFAULT_PROJECT_POLICY: CoworkProjectPolicyDefaults = {
  confirmOverwrite: true,
  stripImageMetadata: true,
  maxConcurrentRuns: 3,
  proposalRetentionDays: 30,
};

// ─── Task Manifest & State Machine ───

export type CoworkTaskStatus =
  | "draft"
  | "planning"
  | "queued"
  | "running"
  | "waiting"
  | "paused"
  | "completed"
  | "failed"
  | "cancelled";

export interface TaskBlocker {
  kind: "permission" | "question" | "capability" | "resource" | "unknown";
  message: string;
  since: string;
}

/**
 * `ready`, `waiting` and `cancelled` were added for the plan-progress reducer
 * (GUI_Plan 39 §8.4). A step that is blocked on an approval or a question is
 * not "running" — showing it as running is what made a stalled task look busy —
 * and a step abandoned by a cancel is not "failed".
 *
 * Plans written before this only ever contain the original five values, so they
 * still read without migration.
 */
export type CoworkTaskPlanStepStatus =
  | "pending"
  | "ready"
  | "running"
  | "waiting"
  | "done"
  | "skipped"
  | "failed"
  | "cancelled";

export interface CoworkTaskPlanStep {
  stepId: string;
  title: string;
  status: CoworkTaskPlanStepStatus;
  detail?: string;
  /** v2, optional: step ids that must finish first. Absent means no dependency. */
  dependsOn?: string[];
  /** v2, optional: capabilities the router may pick from for this step. */
  candidateCapabilityIds?: string[];
  /** v2, optional: the capability the router actually selected. */
  selectedCapabilityId?: string;
  /** v2, optional: bounded progress within one step. */
  progress?: { current: number; total: number; unit: string };
  startedAt?: string;
  finishedAt?: string;
  errorCode?: string;
}

export interface CoworkTaskPlan {
  planId: string;
  steps: CoworkTaskPlanStep[];
  createdAt: string;
  updatedAt: string;
  /** v2, optional: the capability snapshot the plan was built against. */
  capabilitySnapshotRevision?: number;
}

export interface CoworkTaskManifestV1 {
  schemaVersion: 1;
  taskId: string;
  projectId: string;
  title: string;
  goal: string;
  status: CoworkTaskStatus;
  blocker?: TaskBlocker;
  runIds: string[];
  artifactIds: string[];
  plan?: CoworkTaskPlan;
  version: number;
  createdAt: string;
  updatedAt: string;
  completedAt?: string;
  /** Number of explicit user retries after a terminal failure. Optional for
   * manifests written before retry actions were exposed in the desktop UI. */
  retryCount?: number;
  /** ISO time of the most recent explicit retry request. */
  lastRetriedAt?: string;
  /**
   * 마지막으로 끝난 실행이 산출물을 바꿨는가 (36회차 QA BUG-B).
   *
   * `completed` 하나로는 "보고서가 쓰였다" 와 "모델이 답만 하고 문서는 그대로다" 를
   * 구분할 수 없었다. 옛 매니페스트에는 이 값이 없으므로 `undefined` 는 **모름**이고,
   * 모르는 것은 화면에 적지 않는다(AGENTS.md §8.3.6 의 "꺼짐과 아직 모름을 구분한다").
   */
  lastRunChangedArtifact?: boolean;
}

export interface CoworkTaskSummary {
  taskId: string;
  projectId: string;
  title: string;
  status: CoworkTaskStatus;
  progress?: number;
  lastActivityAt: string;
  pendingProposalCount: number;
  runId?: string;
  artifactKinds: ArtifactKind[];
  /** 36회차 QA BUG-B — 목록의 배지가 "완료" 를 홀로 적지 않게 하는 값. */
  lastRunChangedArtifact?: boolean;
}

export type CoworkTaskEvent =
  | { type: "start_planning" }
  | { type: "plan_ready" }
  | { type: "slot_free" }
  | { type: "proposal_ready"; proposalId: string }
  | { type: "apply"; proposalId: string; selectedOps: string[] }
  | { type: "reject"; proposalId: string }
  | { type: "run_error"; retryable: boolean }
  /**
   * 이 실행이 끝났다. `artifactChanged` 는 **산출물이 실제로 바뀌었는가**다 — 36회차 QA BUG-B.
   *
   * 상태는 그대로 `completed` 다. `completed` 는 이 상태 기계에서 "이번 회차가 끝났다" 이지
   * "결과물이 완성됐다" 가 아니다(아래 `completed` 절 주석 참고). 문제는 상태가 아니라
   * **화면이 그것을 "완료" 로만 읽는 것**이었다: 빈 문서에 지시를 보내고 모델이 도구를
   * 부르지 않은 실행 뒤에도 작업 목록과 저장 파일이 `completed` 였고, 스레드에만 남은
   * 정직한 안내("산출물은 바뀌지 않았습니다")는 이력에 묻혔다.
   *
   * 생략하면 **바뀐 것으로 본다.** 이 이벤트를 보내는 기존 자리는 제안 적용·이미지 작업
   * 완료뿐이고, 둘 다 실제로 산출물을 바꾼 뒤다.
   */
  | { type: "all_done"; artifactChanged?: boolean }
  | { type: "user_cancel" }
  | { type: "retry" }
  /**
   * The user sent another instruction in the same thread.
   *
   * Cowork's UI is a chat, but without this the task machine was single-shot:
   * `completed` had no way out, so applying a proposal ended the conversation.
   */
  | { type: "new_instruction" }
  | { type: "pause" }
  | { type: "resume" };

/**
 * Task state machine transition table (07 §4.1, 21 §1).
 * Terminal states: completed, cancelled — no transitions out.
 * Returns null for an illegal transition.
 */
export function transitionTaskState(
  current: CoworkTaskStatus,
  event: CoworkTaskEvent,
): CoworkTaskStatus | null {
  switch (current) {
    case "draft":
      if (event.type === "start_planning") return "planning";
      if (event.type === "slot_free") return "running";
      if (event.type === "user_cancel") return "cancelled";
      return null;

    case "planning":
      if (event.type === "plan_ready") return "queued";
      if (event.type === "slot_free") return "running";
      if (event.type === "user_cancel") return "cancelled";
      return null;

    case "queued":
      if (event.type === "slot_free") return "running";
      if (event.type === "user_cancel") return "cancelled";
      return null;

    case "running":
      if (event.type === "proposal_ready") return "waiting";
      if (event.type === "run_error" && !event.retryable) return "failed";
      if (event.type === "run_error" && event.retryable) return "running";
      if (event.type === "all_done") return "completed";
      if (event.type === "user_cancel") return "cancelled";
      if (event.type === "pause") return "paused";
      return null;

    case "waiting":
      if (event.type === "apply") return "running";
      // A rejected proposal leaves nothing running. `running` would be a lie
      // that also holds a concurrency slot (see `occupiesSlot`), so a few
      // rejections could starve the project. `queued` is the honest state and
      // already has a slot-checked path back into `running`.
      if (event.type === "reject") return "queued";
      if (event.type === "new_instruction") return "running";
      if (event.type === "user_cancel") return "cancelled";
      if (event.type === "pause") return "paused";
      return null;

    case "paused":
      if (event.type === "resume") return "running";
      if (event.type === "new_instruction") return "running";
      if (event.type === "user_cancel") return "cancelled";
      return null;

    case "failed":
      if (event.type === "retry") return "running";
      if (event.type === "new_instruction") return "running";
      if (event.type === "user_cancel") return "cancelled";
      return null;

    // `completed` is an ending, not a closure: the same thread reopens when the
    // user asks for more. `cancelled` is a deliberate stop and stays closed.
    case "completed":
      if (event.type === "new_instruction") return "running";
      return null;

    case "cancelled":
      return null;

    default:
      return null;
  }
}

export function isTerminalStatus(status: CoworkTaskStatus): boolean {
  return status === "completed" || status === "cancelled";
}

/**
 * Estimate 0..1 progress from a plan's step statuses — or `undefined` when
 * there is no plan to estimate from (22회차 R22-3).
 *
 * "계획이 없다"와 "계획의 0%가 끝났다"는 다른 사실인데, 예전에는 둘 다 `0`이었다.
 * 화면에서 그 값은 진행 막대가 되고, 계획 없이 끝난 작업은 **완료라고 적힌 옆에서
 * 0% 막대**를 달았다(실측: `<progress value=0 max=1>` 옆의 "완료"). 그 상태로 대화형
 * 지시를 한 번만 보내도 모든 작업이 그렇게 보인다.
 *
 * 값을 주지 않으면 `TaskSidebar`의 `task.progress != null` 조건이 막대를 그리지 않는다 —
 * 소비 측을 고치지 않아도 "모르는 것은 말하지 않는" 쪽으로 떨어진다. AGENTS.md §8.3.6이
 * 로그 상태에 세운 규칙("꺼짐"과 "아직 모름"을 구분한다)과 같은 판단이다.
 *
 * 반환형이 넓어졌지만 `CoworkTaskSummary.progress`는 원래 선택 필드다.
 */
export function estimateTaskProgress(plan?: CoworkTaskPlan): number | undefined {
  if (!plan || plan.steps.length === 0) return undefined;
  const done = plan.steps.filter((s) => s.status === "done" || s.status === "skipped").length;
  return done / plan.steps.length;
}

// ─── Artifact Manifest ───

export interface CoworkArtifactManifestV1 {
  schemaVersion: 1;
  artifactId: string;
  projectId: string;
  kind: ArtifactKind;
  name: string;
  canonicalEntrypoint: string;
  revisionDirectory: "revisions";
  headRevisionId?: string;
  createdByTaskId: string;
  lastModifiedByTaskId: string;
  referencedAssetIds: string[];
  exportProfiles: ExportProfile[];
  createdAt: string;
  updatedAt: string;
}

// ─── Run Manifest ───

export type CoworkRunStatus =
  | "pending"
  | "running"
  | "completed"
  | "failed"
  | "cancelled";

export interface CoworkRunManifestV1 {
  schemaVersion: 1;
  runId: string;
  taskId: string;
  projectId: string;
  status: CoworkRunStatus;
  startedAt: string;
  finishedAt?: string;
  providerId?: string;
  model?: string;
  errorCode?: string;
  errorMessage?: string;
  createdArtifactIds: string[];
  createdRevisionIds: string[];
}

// ─── Proposal State Machine ───

export type ProposalStatus =
  | "created"
  | "previewing"
  | "applying"
  | "applied"
  | "rejected"
  | "conflict";

export type ProposalKind = "document" | "image";

export interface ApplyResult {
  ok: boolean;
  newRevisionId?: string;
  appliedOpIds: string[];
  skippedOpIds: string[];
  conflict?: {
    baseRevisionId: string;
    headRevisionId: string;
    conflictingNodeIds: string[];
  };
}

export function transitionProposalStatus(
  current: ProposalStatus,
  event: "preview" | "apply_start" | "apply_success" | "apply_conflict" | "reject" | "discard",
): ProposalStatus | null {
  switch (current) {
    case "created":
      if (event === "preview") return "previewing";
      if (event === "reject") return "rejected";
      if (event === "discard") return "rejected";
      return null;

    case "previewing":
      if (event === "apply_start") return "applying";
      if (event === "reject") return "rejected";
      if (event === "discard") return "rejected";
      return null;

    case "applying":
      if (event === "apply_success") return "applied";
      if (event === "apply_conflict") return "conflict";
      return null;

    case "conflict":
      if (event === "apply_start") return "applying"; // rebase/retry
      if (event === "discard") return "rejected";
      return null;

    // Terminal states
    case "applied":
    case "rejected":
      return null;

    default:
      return null;
  }
}

// ─── Project Lock ───

export interface LockRecord {
  projectId: string;
  processId: number;
  instanceId: string;
  createdAt: string;
  renewedAt: string;
  ttlMs: number;
}

export const DEFAULT_LOCK_TTL_MS = 90_000;
export const LOCK_RENEW_INTERVAL_MS = 30_000;

export function isLockStale(lock: LockRecord, now: Date): boolean {
  const renewedAt = new Date(lock.renewedAt);
  return now.getTime() - renewedAt.getTime() > lock.ttlMs;
}

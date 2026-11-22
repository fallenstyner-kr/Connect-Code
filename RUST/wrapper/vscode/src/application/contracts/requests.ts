/**
 * Application Service Contracts — Requests
 *
 * Host-neutral request types shared by VSIX, CLI, and Desktop hosts.
 * These types MUST NOT import vscode, electron, or DOM APIs.
 */

export type HostKind = "vscode" | "cli" | "desktop";

export type RunMode = "plan" | "edit" | "multi-edit" | "run" | "auto";

export type RunPurpose =
  | "normal"
  | "code"
  | "plan-decomposition"
  | "plan-phase"
  | "goal-iteration"
  | "ambiguity-gate"
  | "cowork-document"
  | "cowork-image"
  | "cowork-mixed";

export interface ContextReference {
  kind: "file" | "selection" | "folder" | "image" | "document";
  path: string;
  range?: { startLine: number; endLine: number };
  /**
   * 이 참조가 실제로 몇 바이트인가 (GUI_Plan 52 A-3).
   *
   * 전송 미리보기가 합계를 내는 데 쓴다. 파일·선택은 경로로 크기를 추정할 수 있지만
   * 이미지는 본문이 프롬프트에 인라인되지 않아 추정이 틀린다 — 준비한 쪽이 아는 값을
   * 실어 보낸다. 선택 필드라 다른 호스트는 채우지 않아도 된다.
   */
  bytes?: number;
}

export interface StartRunRequest {
  requestId: string;
  workspaceId: string;
  mode: RunMode;
  message: string;
  contextRefs?: ContextReference[];
  runPurpose?: RunPurpose;
  clientRunId?: string;
  /**
   * 이 전송에 적용된 스킬의 **요약** (GUI_Plan 51 §4.3.4).
   *
   * 본문도 경로도 없다. 전송 미리보기가 "무엇이 얼마나 나가는가"를 말하는 데 필요한
   * 최소한이고, 그 이상을 담으면 미리보기 자체가 유출 경로가 된다.
   */
  appliedSkill?: { name: string; bytes: number; secretSuspected?: boolean };
}

export interface CancelRunInput {
  runId: string;
  reason?: string;
}

export interface ApprovalResponse {
  approvalId: string;
  runId: string;
  decision: "allowOnce" | "allowAlways" | "deny";
  actionDigest: string;
}

export interface QuestionResponse {
  questionId: string;
  runId: string;
  answer: string;
  cancelled?: boolean;
}

export interface SteeringInput {
  runId: string;
  message: string;
  kind: "queue" | "inject" | "abort-redirect";
}

export interface InitializeWorkspaceInput {
  workspaceId: string;
  rootPath: string;
  trustLevel: "untrusted" | "trusted";
}

export interface SessionListInput {
  workspaceId: string;
}

export interface LoadSessionInput {
  workspaceId: string;
  sessionId: string;
}

export interface ResetSessionInput {
  workspaceId: string;
}

export interface WorkspaceDescriptor {
  id: string;
  rootPath: string;
  displayName: string;
  caseSensitive: boolean;
}

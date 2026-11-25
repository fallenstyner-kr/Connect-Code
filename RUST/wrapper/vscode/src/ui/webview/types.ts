import type { OperationMode, ServerProfile } from "../../config/schema.js";
import type { RuntimeEvent } from "../../engine/runtime/MessageTypes.js";
import type { ChatMessage } from "../../providers/types.js";
import type { ThinkModeViewState } from "../ThinkModeViewState.js";
import type { EffectiveSettingSource } from "../ConfigWriteScope.js";

export type { ThinkModeViewState } from "../ThinkModeViewState.js";

export interface ProfileSummary {
  id: string;
  label: string;
  engine: ServerProfile["engine"];
  model: string;
}

export type WebviewPromptMode = "queue" | "inject" | "abort-redirect";

/*
 * 모양은 코어가 가진다 — 프롬프트를 조립하는 쪽과 이 전송 계약이 가리키는 대상은
 * 하나여야 한다. 두 벌을 두면 한쪽에 필드를 더하고 다른 쪽은 그대로 두는 일이 조용히
 * 일어난다.
 */
import type { AttachedFile } from "../../application/PromptAttachments.js";
export type { AttachedFile };

export interface ToolUseView {
  id: string;
  name: string;
  input: unknown;
}

export interface ToolResultView {
  ok: boolean;
  content: string;
  data?: unknown;
  /** QA1029 VSCODE-R2-001 · VSCODE-BUG-011: 도구가 실행되지 않았다(정책 · 사람의 거부, 실행 프로필, 사전 훅) — 웹뷰는 실행 실패가 아니라 거절로 그린다. */
  refused?: true;
}

export interface PermissionRequestView {
  requestId: string;
  reason: string;
  detail: string;
  /** Plan 103 (F-4): critical approvals are never remembered, so the card hides "Allow Always". */
  critical?: boolean;
  /** VS2022: 조종 파일에는 "항상 허용" 을 기억할 곳이 없어 카드가 그 버튼을 숨긴다 (2026-11-04 QA BUG-006). */
  cannotRemember?: boolean;
  /** VS2022: 있으면 카드에 이 글자로 "이번 실행 동안 허용" 버튼을 둔다(프로세스 메모리에만 기억, 2026-11-05 사용자 결정). 없으면 버튼도 없다. */
  allowForRunLabel?: string;
  toolUse: ToolUseView;
}

export interface WebviewOutputVisibilitySettings {
  hideNonEssentialTasks: boolean;
  hideNonEssentialMessages: boolean;
  showHiddenSummary: boolean;
}

export interface WebviewOptionalUiSettings {
  voiceEnabled: boolean;
  vimModeEnabled: boolean;
  imagePasteEnabled: boolean;
}

export interface UserQuestionView {
  requestId: string;
  question: string;
  options?: string[];
  status?: "paused" | "answered" | "canceled";
  answer?: string;
  /** Plan 112 (F-4): total wait budget so the card can show a countdown. */
  timeoutMs?: number;
  /** Plan 112 (F-3): answer used automatically when the timeout expires (shown in the countdown note). */
  defaultAnswer?: string;
}

export interface SessionListItem {
  id: string;
  title: string;
  updatedAt: string;
  messageCount: number;
  active: boolean;
}

export type WebviewToHost =
  | { type: "ready" }
  | { type: "i18n:get" }
  | { type: "getModels" }
  // `promptId`: 웹뷰가 이 지시(말풍선)에 붙인 id — 호스트가 그 실행의 `streamStart.promptIds` 로 돌려준다 (R183-07 검토 후속).
  | { type: "prompt"; value: string; model?: string; mode?: WebviewPromptMode; promptId?: string }
  | { type: "promptWithFile"; value: string; model?: string; files: AttachedFile[]; mode?: WebviewPromptMode; promptId?: string }
  | { type: "queuePrompt"; value: string; model?: string; files?: AttachedFile[]; mode?: WebviewPromptMode; promptId?: string }
  | { type: "continuationResume"; value: string; model?: string }
  | { type: "stopGeneration" }
  | { type: "regenerate"; regenerationId: string }
  | { type: "permissionDecision"; requestId: string; decision: "allowOnce" | "allowForRun" | "allowAlways" | "deny"; note?: string }
  | { type: "userQuestionDecision"; requestId: string; answer: string }
  | { type: "modeSelected"; mode: OperationMode }
  | { type: "modelSelected"; model: string }
  | { type: "setThinkMode"; mode: "off" | "on" | "auto" }
  | { type: "pickEngine" }
  | { type: "submitPrompt"; text: string; model?: string; mode?: WebviewPromptMode }
  | { type: "cancelRun" }
  | { type: "approvePermission"; runId: string; requestId?: string; decision: "approve" | "deny" | "always" }
  | { type: "answerQuestion"; questionId: string; answer: string }
  | { type: "pickProfile" }
  | { type: "pickMode" }
  | { type: "pickModel" }
  | { type: "exportChat" }
  | { type: "newChat" }
  | { type: "requestSessionList" }
  | { type: "loadSession"; sessionId: string }
  /** 대화 이름 바꾸기 (2026-11-18). 빈 이름은 자동 제목으로 되돌린다. */
  | { type: "renameSession"; sessionId: string; title: string }
  | { type: "continueRun" }
  | { type: "openSettings" }
  | { type: "exportSettings" }
  | { type: "importSettings" }
  | { type: "manageSkills" }
  | { type: "selectSecondBrainFolder" }
  | { type: "agentManager:get" }
  | { type: "agentManager:save"; config: unknown }
  | { type: "agentManager:saveSecret"; agentId: string; apiKey: string }
  | { type: "agentManager:testConnection"; agentId: string; server: unknown }
  | { type: "agentManager:importSkill"; agentId?: string; fileName: string; content: string };

/**
 * 슬래시 결과에 붙는 손잡이 (QA v58). 라벨은 **웹뷰 i18n 키**이고 웹뷰가 `t()` 로 푼다 —
 * 호스트가 미리 번역해 보내면 언어를 바꿨을 때 이미 그려진 버튼이 갱신되지 않는다.
 */
export interface SlashViewAction {
  labelKey: string;
  busyKey: string;
  command: string;
}

export type SlashViewResult =
  | { kind: "text"; text: string; actions?: SlashViewAction[] }
  | { kind: "error"; message: string }
  | { kind: "json"; value: unknown };

/** `ConfigWriteScope.effectiveSettingSource` 의 결과 — 모드가 어느 설정 층에서 왔는가. */
export type ModeSourceView = EffectiveSettingSource;

export type HostToWebview =
  /*
   * `locale`은 번들과 **같은 결정**에서 나온 해석된 언어다 (12회차 R12-7).
   *
   * 번들만 보내면 웹뷰는 문자열은 골라 쓰면서 날짜·시각은 `Intl` 기본값(= OS 로캘)으로
   * 짓는다. 두 축이 갈리면 한 줄 안에서 언어가 섞인다 — 실측: 영어 라벨 옆의 "오후 07:45".
   * 선택 필드로 둔 이유는 옛 웹뷰가 이 값을 모른 채로도 예전처럼 동작해야 하기 때문이다.
   */
  | { type: "i18n:update"; bundle: Record<string, string>; locale?: string }
  | { type: "modelsList"; value: string[]; selected?: string }
  /** QA1029 VSCODE-BUG-003: `modeSource` — 효력 있는 모드가 어느 설정 층에서 왔는가. VS Code 호스트만 보낸다(없으면 표시하지 않는다). */
  | { type: "modeState"; mode: OperationMode; modeSource?: ModeSourceView }
  | { type: "outputVisibility"; value: WebviewOutputVisibilitySettings }
  | { type: "optionalUi"; value: WebviewOptionalUiSettings }
  | { type: "restoreMessages"; value: DisplayMessage[] }
  | { type: "clearChat" }
  /** `restoreText`: 보내지 못한 글을 입력칸으로 되돌린다(`notice` 는 대화에 한 줄) — 전송 거부 · Stop 뒤 대기열 (2026-11-04 QA BUG-013 · BUG-017). 없으면 포커스만. */
  // `restoredPromptIds`: 입력칸으로 돌려준 지시의 id — 웹뷰가 그 말풍선만 거둔다. 없으면(옛 호스트) 글자로 고른다 (R183-07 2차 검토 N2).
  | { type: "focusInput"; restoreText?: string; restoredPromptIds?: string[]; notice?: string }
  | { type: "injectPrompt"; value: string }
  // `promptIds`: 이 실행이 처리하는 지시의 id. 빈 배열은 체계가 시작한 실행(자동 이어가기 · 재개 등), 없으면 옛 호스트(웹뷰가 종전 동작).
  | { type: "streamStart"; promptIds?: string[] }
  | { type: "streamChunk"; value: string }
  | { type: "streamReplace"; rawText: string; replacement: string }
  | { type: "finalAnswer"; value: string }
  /** `checkpointId`: 이 턴이 남긴 되돌리기 체크포인트 — `/undo` 가 화면의 그 턴을 찾는 열쇠 (QA 2026-10-22, V-BUG-004). */
  | { type: "streamEnd"; regenerationId?: string; checkpointId?: string }
  | { type: "progress"; event: Record<string, unknown> }
  | { type: "usage"; inputTokens?: number; outputTokens?: number; cacheCreationInputTokens?: number; cacheReadInputTokens?: number; maxTokens?: number }
  | { type: "retry"; event: Record<string, unknown> }
  | { type: "recovery"; event: Record<string, unknown> }
  | { type: "contextWindow"; event: Record<string, unknown> }
  | { type: "promptDelivery"; event: Record<string, unknown> }
  | { type: "failure"; event: Record<string, unknown> }
  | { type: "taskState"; event: Record<string, unknown> }
  | { type: "agentStatus"; event: Record<string, unknown> }
  | { type: "goal"; event: Record<string, unknown> }
  | { type: "plan"; event: Record<string, unknown> }
  | { type: "reasoningChunk"; value: string }
  | { type: "multi-edit"; event: Record<string, unknown> }
  | { type: "workflow"; workflows: Array<{ id: string; kind: string; status: string; stage: string; stages: Array<{ name: string; status: string }>; evidenceCount: number; errorMessage?: string; detail?: string; heartbeatAt?: string }> }
  | { type: "laneEvent"; event: Record<string, unknown> }
  | { type: "userMessage"; event: Record<string, unknown> }
  | { type: "userQuestion"; event: UserQuestionView }
  | { type: "userQuestionCanceled"; requestId: string }
  | { type: "toolStart"; toolUse: ToolUseView }
  | { type: "toolEnd"; toolUse: ToolUseView; result: ToolResultView }
  | { type: "permissionPreparing"; requestId: string }
  | { type: "permissionRequest"; request: PermissionRequestView }
  | { type: "permissionResolved"; requestId: string; decision: "allowOnce" | "allowForRun" | "allowAlways" | "deny" }
  | { type: "permissionDenied"; toolUse: ToolUseView; reason: string }
  | { type: "permissionCanceled"; requestId: string }
  | { type: "init"; activeProfile: ProfileSummary; mode: OperationMode; modeSource?: ModeSourceView; version: string; optionalUi?: WebviewOptionalUiSettings; contextMaxTokens?: number; thinkMode?: ThinkModeViewState }
  | { type: "settingsChanged"; activeProfile: ProfileSummary; mode: OperationMode; modeSource?: ModeSourceView; optionalUi?: WebviewOptionalUiSettings; contextMaxTokens?: number; thinkMode?: ThinkModeViewState }
  | { type: "configNotice"; changes: string[] }
  | { type: "runtimeEvent"; event: RuntimeEvent }
  /** `keepSending`: 실행 중에 답한 명령이다 — 입력 상태(실행 중)를 끝난 것으로 바꾸지 않는다 (2026-11-04 QA BUG-015). */
  | { type: "slashResult"; result: SlashViewResult; keepSending?: boolean }
  /** `hint: "modelMissing"`: 모델이 없어 멈췄다 — Continue 카드가 모델을 고르는 길을 말한다 (QA 2026-10-22, V-BUG-003). */
  | { type: "incompleteRun"; runId: string; stopReason?: string; hint?: "modelMissing" }
  /** `renameSupported`: 이 호스트가 `renameSession` 을 받는다 — 없으면 웹뷰는 이름 바꾸기 단추를 숨긴다(그 메시지를 모르는 호스트). VS Code · VS2022(CLI `ui-sessions`) 가 준다. */
  | { type: "sessionList"; sessions: SessionListItem[]; renameSupported?: boolean }
  /**
   * `rewind`: `/undo` · `/redo` 가 세션을 **실제로** 되감았다 (QA 2026-10-22, V-BUG-004). 웹뷰는 그 체크포인트의 턴이
   * 화면에 있으면 표시만 바꾸고, 없을 때만 `messages` 로 다시 그린다.
   */
  | { type: "sessionRestored"; sessionId: string; messages: DisplayMessage[]; rewind?: { action: "undo" | "redo"; checkpointId: string }; title?: string }
  /** 지금 대화의 이름(붙인 이름, 없으면 자동 제목). 없으면 웹뷰는 앱 이름을 보인다 (2026-11-18). */
  | { type: "sessionTitle"; title?: string }
  /** 이름 바꾸기 실패 — 범용 `error` 와 달리 실행 중인 답 · 대화 기록을 건드리지 않고 선택기 안에서 알린다(재검토 M-B). */
  | { type: "sessionRenameFailed"; message: string }
  // `driveEnded`: 드라이브(대기열까지 포함한 실행 묶음)가 끝났다 — 웹뷰가 시작하지 못한 말풍선을 "실행되지 않음" 으로 정리한다 (2차 검토 N1).
  | { type: "queue"; running: boolean; queued: number; driveEnded?: boolean }
  /** `cause`: 이 안내가 설명하는 원문 오류(이미 그려진 카드) — 웹뷰가 합쳐서 카드 하나로 보인다. */
  | { type: "error"; message: string; cause?: string }
  | { type: "agentManager:state"; ok: boolean; config: unknown; availableSkills: unknown[]; vramConflicts: unknown[]; configPath: string }
  | { type: "agentManager:saved"; ok: boolean; config?: unknown; vramConflicts?: unknown[]; configPath?: string; errors?: string[]; message?: string }
  | { type: "agentManager:secretSaved"; ok: boolean; agentId: string; apiKeyRef?: string; message?: string }
  | { type: "agentManager:testResult"; agentId: string; ok: boolean; result: unknown }
  | { type: "agentManager:skillImported"; ok: boolean; skill?: unknown; message?: string };

export interface DisplayMessage {
  role: ChatMessage["role"];
  text?: string;
  content: string;
  /** QA1029 VSCODE-BUG-009: `role: "tool"` 인 복원 줄의 결말 — 결과가 저장되지 않은 호출은 `interrupted`. */
  toolStatus?: "completed" | "failed" | "interrupted";
}

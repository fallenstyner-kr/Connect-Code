import type { PermissionDecision } from "./PermissionPolicy.js";

export interface PermissionPromptRequest {
  requestId: string;
  tool: string;
  input: unknown;
  decision: PermissionDecision;
  /** bash 만: "이번 실행 동안 허용" 이 기억할 명령 종류(`PermissionPolicy.runScopeFor`). 없으면 기억하지 않는다. */
  runScope?: string;
}

/**
 * 위임 병합 카드의 표시 (2026-11-06 사용자 결정 3). 기억할 수 없어 `critical` 로 묻되 — 그래서 어느 호스트의 카드에도 "항상 허용" 이 없고 비 TTY 의 `auto` 도 스스로 승인하지 않는다 —
 * 사람이 미리 승인한 `--yes` 는 통과한다. 작업자는 `--yes` 로 돌고, 스크립트로 쓰는 `--mode multi-edit --yes` 도 지금처럼 합쳐야 한다.
 */
export const AGENT_MERGE_POLICY_TAG = "agent-merge";

export function isAgentMergeDecision(decision: PermissionDecision): boolean {
  return decision.policyTags?.includes(AGENT_MERGE_POLICY_TAG) === true;
}

/**
 * 답의 출처(Plan 171 §4.6) — `user` 는 사람이 실제로 답한 갈래(CLI TTY · 호스트 조종 채널 · VSIX · 데스크톱 승인 카드)뿐이다. 자동 승인
 * (`AutoPermissionPrompter` · `--yes` · 비대화 정책)은 `auto-policy`. 출처가 없으면 `auto-policy` 로 읽는다(거짓 사용자 결정 금지).
 */
export type PermissionAnswerSource = "user" | "auto-policy";

export interface PermissionAnswer {
  approved: boolean;
  reason: string;
  source?: PermissionAnswerSource;
  /** "이번 실행 동안 허용" 선택 시 true — 호스트 프록시(RustRuntimeProxy)가 제어 파일 `rememberForRun` 으로 전달한다. */
  rememberForRun?: boolean;
  /**
   * "항상 허용" 을 엔진이 직접 기억해야 할 때 true (W-2, 코드감사 2026-12-03 3차). Rust 엔진 모드에서만 쓴다 —
   * 호스트 프록시(RustRuntimeProxy)가 제어 파일 `remember: true` 로 넘기고, 엔진이 자기 trust.json 에 남긴다.
   */
  remember?: boolean;
  /**
   * 사람이 답하지 않아 시간 상한에서 풀린 거부다(4차 QA Q4-14). 사람의 결정이 아니므로 "권한 거부" 횟수에 넣지 않는다 —
   * 연속 무응답은 호스트의 무응답 종료(`onApprovalStalled`)가 따로 끝낸다.
   */
  noResponse?: boolean;
}

export interface PermissionPrompter {
  requestPermission(request: PermissionPromptRequest): Promise<PermissionAnswer>;
  /** 사람이 "이번 실행 동안 허용" 을 고른 범위인가 — bash 는 명령 종류(`runScope`), 나머지는 도구. 참이면 도구 실행기가 카드를 띄우지 않는다. 기억하는 프롬프터만 구현한다. */
  isAllowedForRun?(tool: string, runScope?: string): boolean;
}

export class AutoPermissionPrompter implements PermissionPrompter {
  constructor(
    private readonly approve: boolean,
    private readonly approveCritical = false,
  ) {}

  async requestPermission(request: PermissionPromptRequest): Promise<PermissionAnswer> {
    /*
     * 거부에는 **이유를 싣는다** — QA v56 후속 (실측으로 발견).
     *
     * 이 문장은 `ToolExecutor` 가 `message: answer.reason` 으로 그대로 도구 실패 메시지에
     * 넣고, 그것이 모델에게 가는 전부다. 종전에는 critical 거부만 사유를 버리고
     * "Critical action requires explicit user approval." 만 돌려줬다.
     *
     * 그 조합이 실제로 일어나는 자리가 있다: `--yes` 로 띄운 무인 CLI 실행이다
     * (`CliHarness.ts` 의 `autoApprove: this.options.yes` → `AutoPermissionPrompter(true)`).
     * 승인할 사람이 **없는** 바로 그 실행에서 모델은 무엇이 왜 막혔는지 듣지 못했고,
     * 같은 명령을 다시 쏘다 복구 예산을 태웠다 — QA v56 이 보고받은 정지 그대로다.
     *
     * 실측(로컬 provider 스텁으로 phase 를 실제 실행):
     *
     * ```text
     * iteration 1: [tool] bash → [tool-error] bash: Critical action requires explicit user approval.
     * iteration 2: [tool] bash → [tool-error] bash: Critical action requires explicit user approval.
     * → stopReason=awaiting_permission
     * ```
     *
     * 두 번 다 같은 `Get-ChildItem "C:\Program Files\…"` 였다. 분류기는 "워크스페이스 밖"
     * 이라고 정확히 판정했는데 그 사실이 여기서 버려졌고, 그래서 그 문구에 걸리는
     * 복구 안내(`buildRecoverableToolFailureHint`)도 발화하지 못했다.
     *
     * 승인 정책은 **바꾸지 않는다.** critical 은 여전히 거부된다 — 말만 더 한다.
     */
    if (this.approve && request.decision.critical && !this.approveCritical && !isAgentMergeDecision(request.decision)) {
      return { approved: false, reason: `Critical action requires explicit user approval. ${request.decision.reason}`.trim(), source: "auto-policy" };
    }
    return { approved: this.approve, reason: this.approve ? "Auto-approved." : request.decision.reason, source: "auto-policy" };
  }
}

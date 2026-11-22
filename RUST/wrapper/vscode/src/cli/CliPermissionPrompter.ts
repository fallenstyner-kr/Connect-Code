import { isAgentMergeDecision, type PermissionAnswer, type PermissionPrompter, type PermissionPromptRequest } from "../engine/permissions/PermissionPrompter.js";
import { detectNonInteractiveEnvironment } from "../engine/permissions/NonInteractiveEnvironment.js";
import type { PendingInteractions } from "../engine/runtime/PendingInteractions.js";
import { commandPrefixMatches } from "../engine/permissions/TrustStore.js";
import { readLine } from "./readLine.js";
import { tsafe } from "./terminalSafeText.js";

/** 답 없는 카드가 이만큼 이어지면 실행을 끝낸다 (2026-11-05 사용자 결정). */
export const MAX_UNANSWERED_CARDS = 3;

/** 연속 무응답으로 실행을 끝낼 때의 안내 — CLI 호스트와 VS Code 사이드바가 같은 문장을 쓴다(독립 검토 B-1). */
export function approvalStalledMessage(count: number, language: "ko" | "en"): string {
  return language === "ko"
    ? `승인 · 질문 카드에 연속 ${count}번 답이 없어 실행을 끝냈습니다. 자리에 돌아와 다시 보내 주세요.`
    : `The run was ended because ${count} approval or question cards in a row went unanswered. Send it again when you are back.`;
}

export class CliPermissionPrompter implements PermissionPrompter {
  constructor(
    private readonly options: {
      yes: boolean;
      json: boolean;
      /**
       * Plan 52 §3.2 — behavior when a prompt arises and no human can answer. 설치 기본값은 "auto"(1.7.3, Plan 180 —
       * `permissions.nonInteractive.defaultAction`, CliHarness 가 설정에서 넘긴다). 값이 오지 않을 때(설치 기본값을 거치지 않은
       * 라이브러리 설정)만 "deny" 로 읽는다.
       */
      nonInteractiveAction?: "deny" | "auto" | "fail-fast";
      /** Plan 137: 조종 채널로 답을 기다린다. 없으면 이 경로 전체가 없는 것과 같다. */
      pending?: PendingInteractions;
      /** Plan 137 D-4: 답을 기다리는 상한(ms). 0 이하면 기다리지 않는다. */
      interactiveControlTimeoutMs?: number;
      /** 카드 시간 초과가 연속 `MAX_UNANSWERED_CARDS` 번이다 — 사람이 자리에 없다. 호스트가 실행을 끝낸다. */
      onApprovalStalled?: (count: number) => void;
    },
  ) {}

  /**
   * 사람이 "이번 실행 동안 허용" 을 고른 범위. 이 프로세스의 메모리에만 있고 파일에 쓰지 않아 다음 실행은 다시 묻는다.
   * bash 는 신뢰 규칙과 같은 명령 종류로만 기억한다 — 도구 단위면 첫 카드 하나로 `echo K=V > .env` · `curl 메타데이터 주소` 까지 카드가 사라졌다 (묶음 D 재검토 M-2, 2026-11-06 사용자 결정 1).
   */
  private readonly allowedForRun = new Set<string>();
  private readonly allowedBashForRun = new Set<string>();
  private unansweredCards = 0;

  isAllowedForRun(tool: string, runScope?: string): boolean {
    if (tool !== "bash") return this.allowedForRun.has(tool);
    return runScope !== undefined && [...this.allowedBashForRun].some((prefix) => commandPrefixMatches(prefix, runScope));
  }

  /** 카드에 답이 왔다. 승인 · 질문 카드가 같은 횟수를 쓴다. */
  noteCardAnswered(): void {
    this.unansweredCards = 0;
  }

  /** 카드가 시간 상한까지 답을 받지 못했다. 연속 `MAX_UNANSWERED_CARDS` 번이면 호스트에 알린다. */
  noteCardTimedOut(): void {
    this.unansweredCards += 1;
    if (this.unansweredCards >= MAX_UNANSWERED_CARDS) {
      this.options.onApprovalStalled?.(this.unansweredCards);
      this.unansweredCards = 0;
    }
  }

  async requestPermission(request: PermissionPromptRequest): Promise<PermissionAnswer> {
    /*
     * Plan 137 — 조종 채널이 켜져 있으면 **사람의 답을 기다린다.**
     *
     * 이 블록은 기존 코드를 고치지 않고 앞에 덧댄 것이다. 옵트인이 꺼지면 없는 것과 같다.
     * 답이 오지 않으면 `--yes` 와 함께일 때만 아래 기존 갈래로 간다(D-4, critical 거부) —
     * `--yes` 없이는 여기서 거부한다(아래 2026-11-04 QA BUG-006).
     *
     * D-5: `--yes` 와 함께 오면 비-critical 은 사람을 부르지 않고 즉시 통과시킨다. 사람을
     * 부르는 횟수를 최소로 하기 위해서다. critical 만 기다린다 — `--yes` 가 critical 을
     * 거부하던 근거가 "사람이 없어서" 인데(위임 워커는 TTY 가 없다) 이 채널이 사람의
     * 존재 자체를 만들기 때문이다.
     */
    if (this.options.pending) {
      if (this.options.yes && (!request.decision.critical || isAgentMergeDecision(request.decision))) {
        return { approved: true, reason: "Approved by --yes.", source: "auto-policy" };
      }
      const waitLimitMs = this.options.interactiveControlTimeoutMs ?? 0;
      const askedAt = Date.now();
      const answered = await this.options.pending.register(
        request.requestId,
        "permission",
        waitLimitMs,
      );
      if (answered && typeof answered.approved === "boolean") {
        this.noteCardAnswered();
        // critical · protected 는 기억하지 않는다 — 도구 실행기의 신뢰 규칙과 같은 선이다.
        if (answered.approved && answered.rememberForRun === true && !request.decision.critical && !request.decision.policyTags?.includes("tool-access:protected")) {
          if (request.tool !== "bash") {
            this.allowedForRun.add(request.tool);
          } else if (request.runScope) {
            this.allowedBashForRun.add(request.runScope);
            return { approved: true, reason: `Approved for this run: \`${request.runScope}\` commands.`, source: "user" };
          }
        }
        return {
          approved: answered.approved,
          reason: answered.reason ?? (answered.approved ? "Approved by host." : "Denied by host."),
          // Plan 171 §4.6: 호스트 조종 채널의 답은 사람이 승인 카드에서 고른 것이다.
          source: "user",
        };
      }
      /*
       * 답이 없으면(시간 초과 · 중단) **승인으로 흐르지 않는다** — 2026-11-04 QA BUG-006.
       *
       * 카드를 띄운 호스트의 실행이다. 아래 비대화형 갈래로 내려가면 설치 기본값 `nonInteractive.defaultAction=auto` 가 비-critical 을 승인해, 사람이 카드를 안 누른 채 5분이
       * 지나면 PLAN · EDIT 의 쓰기가 스스로 실행된다(`--yes` 를 AUTO · RUN 에만 주기로 하면서 처음 열리는 길이다). `--yes` 가 함께면 여기 오는 것은 critical 뿐이고 그 갈래는 이미 거부한다.
       */
      /*
       * 자리를 비우면 카드마다 시간 상한을 기다린 뒤 거부되고, 모델이 다시 시도하면 새 카드가 뜬다 — `/plan-execute` 는 단계 재시도까지 곱해진다 (독립 검토 C M3, 2026-11-05 사용자 결정).
       * 연속 3번이면 호스트에 알려 실행을 끝낸다. 중단으로 풀린 대기는 상한 전에 돌아오므로 세지 않는다. 상한이 0 이면 애초에 기다리지 않는 설정이라 세지 않는다.
       */
      const timedOut = waitLimitMs > 0 && Date.now() - askedAt >= waitLimitMs;
      if (timedOut) this.noteCardTimedOut();
      if (!this.options.yes) {
        return { approved: false, reason: timedOut ? "No answer on the approval card before the wait limit; not approved." : "The run was stopped before the approval card was answered; not approved.", source: "auto-policy", ...(timedOut ? { noResponse: true } : {}) };
      }
      // 무응답을 "--yes 가 승인하지 않는다" 로만 말하면 원인을 가린다 (묶음 D 재검토 L-6).
      if (timedOut) {
        return { approved: false, reason: "No answer on the approval card before the wait limit. Critical action not auto-approved by --yes; run interactively to approve.", source: "auto-policy", noResponse: true };
      }
    }
    // --yes auto-approves, EXCEPT critical actions (destructive bash, secret-risk, outside-workspace,
    // dangerFullAccess escalations). This matches AutoPermissionPrompter and matters most for delegated
    // workers: they run the CLI with --yes and no TTY, so without this gate a single delegation would
    // silently escalate to auto-approving every critical action. Criticals need genuine interactive
    // approval, which a worker has none of, so they are declined.
    if (this.options.yes) {
      if (request.decision.critical && !isAgentMergeDecision(request.decision)) return { approved: false, reason: "Critical action not auto-approved by --yes; run interactively to approve.", source: "auto-policy" };
      return { approved: true, reason: "Approved by --yes.", source: "auto-policy" };
    }
    const environment = detectNonInteractiveEnvironment({ json: this.options.json });
    if (!environment.interactive) {
      const action = this.options.nonInteractiveAction ?? "deny";
      const where = `noninteractive (${environment.signals.join(", ")})`;
      if (action === "auto") {
        // 파일 도구는 비 TTY 에서 승인 없이 진행하지만(사용자 결정), 위임 병합은 거절한다(사용자 결정 3). 결과는 분기에 남고 길은 `--yes` 다.
        if (isAgentMergeDecision(request.decision)) return { approved: false, reason: `Merging agent results is not auto-approved in ${where}; re-run with --yes, or merge the agent branch yourself.`, source: "auto-policy" };
        if (request.decision.critical) return { approved: false, reason: `Critical action not auto-approved in ${where}; run interactively to approve.`, source: "auto-policy" };
        return { approved: true, reason: `Approved by permissions.nonInteractive.defaultAction=auto in ${where}.`, source: "auto-policy" };
      }
      if (action === "fail-fast") {
        return { approved: false, reason: `fail-fast: permission required in ${where} and no prompt is possible (permissions.nonInteractive.defaultAction=fail-fast).`, source: "auto-policy" };
      }
      /*
       * 막는 이유만 말하고 **길은 말하지 않았다** (11회차 R11-6).
       *
       * 실측: 파이프/CI처럼 TTY가 없는 환경에서 `run`을 시키면 34초를 쓰고 아무것도 하지
       * 못한 채 "승인해 주시면 하겠습니다"로 끝났다 — 승인할 방법이 없는 환경에서.
       * 방법은 있었다(`--yes` 하나로 충분하고, 같은 작업이 21.8초에 끝난다). 그런데 이
       * 문장이 그 이름을 대지 않아, 사용자가 `help`를 따로 찾아 읽어야만 알 수 있었다.
       *
       * 바로 위 `fail-fast` 갈래는 이미 자기 설정 이름을 적고 있다. 그때 기본값이던 이 갈래만
       * 적지 않고 있던 것이다.
       *
       * 1.7.3(Plan 180)부터 설치 기본값은 `auto` 라 이 갈래는 사용자가 `deny` 를 **고른** 경우(또는 설치
       * 기본값을 거치지 않은 설정)에만 온다. 그래서 안내도 "기본으로 만들라" 가 아니라 "auto 로 되돌리라" 다.
       */
      return {
        approved: false,
        reason: `Permission required in ${where}. Re-run with --yes to auto-approve non-critical actions, `
          + `or set permissions.nonInteractive.defaultAction=auto (the installation default) to auto-approve them when no prompt is possible.`,
        source: "auto-policy",
      };
    }
    // 값은 세탁하고 줄바꿈은 접는다 — 파일 이름의 ESC · 줄바꿈으로 프롬프트를 위조하지 못하게 (묶음 D 재검토 L-5).
    const oneLine = (text: string) => text.replace(/[\r\n]+/g, " ");
    process.stderr.write(tsafe`Permission required: ${oneLine(request.tool)}\nReason: ${oneLine(request.decision.reason)}\nApprove? [y/N]: `);
    const answer = await readLine();
    if (answer === undefined) return { approved: false, reason: "Denied by Ctrl+C at the approval prompt.", source: "user" };
    const approved = answer.trim().toLowerCase().startsWith("y");
    return { approved, reason: approved ? "Approved by user." : "Denied by user.", source: "user" };
  }
}

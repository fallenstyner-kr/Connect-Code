import type { PhaseRecord, PlanRecord } from "./PlanStore.js";
import { hasClarificationBlock } from "./AmbiguityGate.js";

export interface PlanPromptOptions {
  includeCompleted?: boolean;
  includeEvents?: boolean;
  /** Plan 99: when a live user question handler exists, permit deep-interview clarification via
   * ask_user_question for genuinely ambiguous phase objectives (requirements only, not permission). */
  allowClarifyingQuestions?: boolean;
  /**
   * Plan 125 (R-04): absolute workspace root. Without it the model guesses one and prefixes shell
   * commands with `cd /some/guessed/path &&` — and when the guess does not match the real root, the
   * bash gate correctly classifies the whole command `outside_workspace` (critical), so an otherwise
   * benign `npm install` turns into an approval prompt that stalls an unattended run.
   */
  workspaceRoot?: string;
}

/** `buildPlanPrompt` 의 첫 줄 — 단계 프롬프트를 알아보는 표지다. 바꾸면 `isPlanPhasePrompt` 가 옛 기록을 놓친다. */
export const PLAN_PROMPT_HEADER = "You are executing an CONNECT Code plan.";

/**
 * 이 `user` 턴이 계획 실행기가 단계마다 지어 넣은 프롬프트인가 (2026-10-17).
 *
 * 단계 런타임은 사용자의 세션에 이 프롬프트를 쌓는다. 그 본문에는 작업공간 절대 경로(계정명이 든다)가 있고,
 * 사람이 친 글이 아니다 — 대화를 복원할 때 사람의 말풍선으로 그리면 안 된다. 모델에게 가는 본문은 그대로 둔다
 * (`markSyntheticTurn` 처럼 표식을 붙이면 세 호스트의 단계 프롬프트가 모두 바뀐다).
 */
export function isPlanPhasePrompt(message: { role: string; content: unknown }): boolean {
  return message.role === "user" && typeof message.content === "string" && message.content.startsWith(PLAN_PROMPT_HEADER);
}

export function buildPlanPrompt(plan: PlanRecord, phase?: PhaseRecord, options: PlanPromptOptions = {}): string {
  const current = phase ?? plan.phases.find((item) => item.id === plan.currentPhaseId) ?? plan.phases.find((item) => item.status === "pending");
  const phases = options.includeCompleted ? plan.phases : plan.phases.filter((item) => item.status !== "completed" && item.status !== "skipped");
  const lines = [
    PLAN_PROMPT_HEADER,
    `Objective: ${plan.objective}`,
    `Plan status: ${plan.status}`,
    `Current phase: ${current ? `${current.id} - ${current.title}` : "none"}`,
    "",
    ...(options.workspaceRoot ? [`Workspace root: ${options.workspaceRoot}`, ""] : []),
    "Execution contract:",
    "- You are already inside the selected current phase.",
    // Plan 125 (R-04): a guessed `cd <abs path>` makes the bash gate flag the whole command
    // outside_workspace (critical) and stalls unattended runs — see PlanPromptOptions.workspaceRoot.
    //
    // QA v56: `cd` 만 말한 것이 좁았다. 실측된 정지는 `cd` 가 아니라 **인자**였다 —
    // `Get-ChildItem "C:\Program Files\Microsoft Visual Studio\2022"` (Rust 빌드에 필요한
    // MSVC 툴체인 탐색). `referencesOutsideWorkspace()` 는 명령 전체를 훑으므로 인자든
    // 리다이렉트 대상이든 똑같이 critical 이고, 읽기 전용 탐침도 예외가 아니다(그건
    // 의도된 봉쇄다 — `test/bash-containment.test.ts` 가 `type /etc/passwd` 를 고정한다).
    // 그러니 금지 범위를 정확히 말하고, **막혔을 때 나갈 길**을 함께 준다. 길을 주지
    // 않으면 모델은 같은 명령을 다시 쏘고 재시도 예산을 태운 뒤 phase 가 멈춘다.
    ...(options.workspaceRoot
      ? [
          "- All tools already run in the workspace root shown above, so use paths relative to it. Never reference an absolute path outside the workspace — not as a `cd` target, not as a command argument, and not as a redirect target. Such a command is blocked (it needs human approval) and will stall this run. (Relative `cd` into a subdirectory is fine.)",
          "- If the phase genuinely needs something outside the workspace (an external toolchain, SDK, or install location), do NOT probe for it with shell commands and do NOT retry a blocked command — it cannot succeed without a human. Call phase_status with state='blocked' naming what you need and why.",
        ]
      : []),
    "- Perform only the current phase objective using the available workspace tools.",
    "- Make real changes with tools (write_file, edit_file, bash). Do NOT just describe what you would do — actually call the tools. A phase that produces no file changes is rejected, not completed.",
    "- Do not invent or call lifecycle tools such as phase_complete or phase_run.",
    // Plan 127 (D-04): the objective above may carry the ambiguity gate's settled Q&A. Presented bare it
    // reads as an open interview — the reported run embedded a question the user had declined to answer
    // ("A: 니가 직접 확인하고 분석해") and a weak model re-entered clarification mode, answering plan turns
    // with the gate's scoring JSON ({goal, constraints, criteria, weakestDimension, gap, nextQuestion})
    // for several iterations. Say the block is closed, and name the output that is never wanted here.
    ...(hasClarificationBlock(plan.objective)
      ? ["- The objective's clarification block records requirements that are ALREADY settled. Treat them as given: do not re-open them, do not score the objective's clarity, and never respond with clarification/scoring JSON (goal/constraints/criteria/weakestDimension/gap/nextQuestion). Implement against them."]
      : []),
    "- Do not call plan_decompose, edit plan state directly, or start the next phase.",
    // Plan 124 (R-04/V-03): the escape valve for the "no file changes is rejected" rule above — a phase
    // whose acceptance is ALREADY met must not be forced into a spurious/damaging edit.
    "- EXCEPTION to the no-change rule: if, after reading/searching/testing, you confirm EVERY acceptance criterion is ALREADY satisfied and no edit is needed, call the phase_status tool with state='already_satisfied' and a one-line rationale citing that evidence — do NOT make a spurious edit just to avoid the no-change rejection. If you truly cannot proceed without user input, call phase_status with state='blocked'.",
    ...(options.allowClarifyingQuestions
      ? [
          "- If the phase objective is genuinely ambiguous — materially different implementations are possible and the phases/acceptance criteria do not settle it — call the ask_user_question tool FIRST to resolve the ambiguity, then implement the answer. Ask about requirements only; never ask for permission or confirmation to proceed.",
        ]
      : []),
    "- When the acceptance criteria are satisfied AND you have made the actual changes, return a final text response summarizing what you changed.",
    "- The orchestrator will verify the result, mark this phase complete, and start the next phase.",
    "",
    "Phases:",
    ...phases.map(formatPhase),
  ];
  if (current) {
    lines.push("", "Current phase acceptance:", ...current.acceptance.map((item) => `- ${item}`));
    if (current.verifierCommand) lines.push(`Verifier: ${current.verifierCommand}`);
    /*
     * 반복 예산을 다 쓰고 멈춘 단계를 재개한다 (종합 QA 2026-10-17, 단계마다 멈춤). 단계는 이미 일을 했다 — 처음부터
     * 다시 하면 같은 편집이 한 번 더 일어난다(Plan 124 V-04). 무엇을 바꿨는지와 "이어서 하라" 를 함께 준다.
     * 표시는 이 상태에서만 선다. retry-phase(처음부터 다시 하기)는 이 표시를 지운 뒤 돌리므로(`SlashCommandRegistry`, 검토 M-1)
     * 보통 단계와 다시 하기의 프롬프트에는 붙지 않는다.
     */
    if (current.budgetExhausted) lines.push("", ...budgetContinuationLines(current.workEvidence?.files));
  }
  if (options.includeEvents && plan.events.length) {
    lines.push("", "Recent events:", ...plan.events.slice(-8).map((event) => `- ${event.timestamp}: ${event.message}`));
  }
  return lines.join("\n");
}

/** 이어 가는 런에 보여 줄 파일 수의 상한 — 프롬프트가 파일 목록으로 불어나지 않게 한다. */
const CONTINUATION_FILE_LIMIT = 20;

/**
 * 같은 단계를 이어 가는 런에 주는 안내 (종합 QA 2026-10-17, 단계마다 멈춤). 단계 안의 자동 연장(`PlanOrchestrator`)과
 * 연장을 다 쓴 뒤의 재개(`buildPlanPrompt`)가 같은 문장을 쓴다.
 */
export function budgetContinuationLines(files: readonly string[] | undefined): string[] {
  const shown = (files ?? []).slice(0, CONTINUATION_FILE_LIMIT);
  const more = (files?.length ?? 0) - shown.length;
  return [
    // 도구별 호출 상한으로 멈춘 단계도 같은 이어 가기를 받는다 (2026-10-21, 검토 HIGH-1) — 둘 다 실패가 아니라 한도다.
    "This phase already did part of its work in an earlier run that used up its iteration budget or a tool-call limit.",
    shown.length
      ? `Files already changed in this phase: ${shown.join(", ")}${more > 0 ? ` (+${more} more)` : ""}.`
      : "No file changes were recorded yet (earlier tool calls may have been commands or checks).",
    "Do not redo work that is already done. Check the current state only as far as you need, continue from where the earlier run stopped, and give the final summary once the acceptance criteria are met.",
  ];
}

function formatPhase(phase: PhaseRecord): string {
  const deps = phase.dependsOn.length ? phase.dependsOn.join(", ") : "start";
  return `- ${phase.id} [${phase.kind}/${phase.status}] ${phase.title}; dependsOn=${deps}; objective=${phase.objective}`;
}

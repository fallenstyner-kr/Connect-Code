import type { AmbiguityGateSettings } from "../../config/schema.js";
import type { ConversationRuntime } from "./ConversationRuntime.js";
import type { RuntimeEvent } from "./MessageTypes.js";
import type { SessionRecord } from "./Session.js";
import type { UserQuestionHandler } from "../tools/UserQuestion.js";
import { createId } from "./AtomicFile.js";

/** Plan 81 §4/§11-E: same shape as GoalRuntimeFactory — constructed fresh per call site with runPurpose="ambiguity-gate". */
export type AmbiguityGateRuntimeFactory = () => Promise<{ runtime: ConversationRuntime; session: SessionRecord }>;

export interface AmbiguityScore {
  goal: number;
  constraints: number;
  criteria: number;
  context?: number;
  weakestDimension: "goal" | "constraints" | "criteria" | "context";
  gap: string;
  nextQuestion?: string;
  /**
   * Plan 153 §4-E-1: the top-level components this objective touches. Captured from the FIRST round
   * that supplies it and then held fixed for the remaining rounds. Without it the core entity keeps
   * shifting between rounds, and then no number of questions narrows the scope — the interview just
   * re-discovers a different thing each time.
   */
  components?: string[];
  /**
   * Plan 153 §4-E-2: the repository path/symbol that made this question necessary. Shown WITH the
   * question so the user is not sent to rediscover what the model already found.
   */
  evidence?: string;
}

export type AmbiguityGateStopReason =
  | "below-threshold"
  | "no-question"
  | "max-rounds"
  | "unanswered"
  | "aborted"
  | "parse-failed"
  /** QA1029 1.7.4 2차 검토 LOW 6: 모델 시간 예산(`AMBIGUITY_GATE_MODEL_BUDGET_MS`)을 다 썼다 — 계획으로 그대로 간다(fail open). */
  | "time-budget";

/**
 * 게이트가 모델에 쓸 수 있는 총 시간 (QA1029 1.7.4 재검증 2차 검토 LOW 6).
 *
 * 반복 상한(4)만으로는 시간이 묶이지 않는다 — 느린 모델은 요청마다 첫 토큰까지 45~135 초를 기다려(CLI-R-008 실측), 한 라운드가
 * 몇 분이 된다. 게이트는 계획 앞의 보조 단계라 그만큼 기다릴 가치가 없다. 사용자의 답을 기다리는 시간은 세지 않고 모델 호출 시간만
 * 센다. 다 쓰면 그 호출을 끊고 지금까지의 답으로 계획에 간다.
 */
export const AMBIGUITY_GATE_MODEL_BUDGET_MS = 120_000;

export interface AmbiguityGateResult {
  /** Original objective, augmented with clarified Q&A (unchanged if transcript is empty). */
  objective: string;
  transcript: Array<{ q: string; a: string }>;
  finalScore?: AmbiguityScore;
  rounds: number;
  stopReason: AmbiguityGateStopReason;
}

const WEAKEST_DIMENSIONS = ["goal", "constraints", "criteria", "context"] as const;

/**
 * Plan 99: decide whether an AUTONOMOUS pipeline (autopilot stage, workflow-resume re-dispatch) may
 * still run the deep-interview gate. Plan 88 (W-1) skipped it unconditionally because an unanswered
 * question card stalls the pipeline for the full card timeout; that stall guard stays for contexts
 * with no live question handler, but when the user enabled the gate, kept autonomousInterview on,
 * AND a live handler exists (VSIX sidebar / interactive CLI), the interview runs mid-pipeline too.
 */
export function allowAutonomousInterview(gate: AmbiguityGateSettings, hasQuestionHandler: boolean): boolean {
  return gate.enabled && gate.autonomousInterview && hasQuestionHandler;
}

/**
 * Plan 114 (R-3): when the interview above runs INSIDE an autonomous pipeline (autopilot stage,
 * workflow-resume re-dispatch), every round is an unattended LLM round-trip — there is no user to
 * answer quickly and shorten it. Cap rounds tighter than the interactive default in that case only;
 * interactive runs (autonomous=false) keep the full configured maxRounds.
 */
export function effectiveMaxRounds(gate: AmbiguityGateSettings, autonomous: boolean): number {
  return autonomous ? Math.min(gate.maxRounds, gate.autonomousMaxRounds) : gate.maxRounds;
}

function clamp01(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : 0;
}

/** Greenfield: Goal 40% / Constraints 30% / Criteria 30%. Brownfield: Goal 35% / Constraints 25% / Criteria 25% / Context 15%. */
function computeAmbiguity(score: AmbiguityScore, isBrownfield: boolean): number {
  const goal = clamp01(score.goal);
  const constraints = clamp01(score.constraints);
  const criteria = clamp01(score.criteria);
  if (isBrownfield) {
    const context = clamp01(score.context);
    return 1 - (goal * 0.35 + constraints * 0.25 + criteria * 0.25 + context * 0.15);
  }
  return 1 - (goal * 0.4 + constraints * 0.3 + criteria * 0.3);
}

/** Tolerant of ```json fences and surrounding prose. Rejects objects without a numeric `goal` key so unrelated JSON is not mistaken for a score. */
function extractAmbiguityJson(text: string): Record<string, unknown> | undefined {
  const fenceMatch = text.match(/```(?:json)?\s*([\s\S]*?)```/i);
  const candidates = fenceMatch ? [fenceMatch[1], text] : [text];
  for (const candidate of candidates) {
    const start = candidate.indexOf("{");
    if (start < 0) continue;
    let depth = 0;
    let inString = false;
    let escaped = false;
    for (let i = start; i < candidate.length; i += 1) {
      const ch = candidate[i];
      if (inString) {
        if (escaped) escaped = false;
        else if (ch === "\\") escaped = true;
        else if (ch === '"') inString = false;
        continue;
      }
      if (ch === '"') inString = true;
      else if (ch === "{") depth += 1;
      else if (ch === "}") {
        depth -= 1;
        if (depth === 0) {
          try {
            const parsed = JSON.parse(candidate.slice(start, i + 1));
            if (parsed && typeof parsed === "object" && typeof (parsed as Record<string, unknown>).goal === "number") {
              return parsed as Record<string, unknown>;
            }
          } catch {
            // keep scanning for another balanced brace group
          }
          break;
        }
      }
    }
  }
  return undefined;
}

function parseAmbiguityScore(text: string): AmbiguityScore | undefined {
  const rec = extractAmbiguityJson(text);
  if (!rec) return undefined;
  const goal = typeof rec.goal === "number" && Number.isFinite(rec.goal) ? rec.goal : undefined;
  const constraints = typeof rec.constraints === "number" && Number.isFinite(rec.constraints) ? rec.constraints : undefined;
  const criteria = typeof rec.criteria === "number" && Number.isFinite(rec.criteria) ? rec.criteria : undefined;
  if (goal === undefined || constraints === undefined || criteria === undefined) return undefined;
  const weakestDimension = WEAKEST_DIMENSIONS.includes(rec.weakestDimension as (typeof WEAKEST_DIMENSIONS)[number])
    ? (rec.weakestDimension as AmbiguityScore["weakestDimension"])
    : "goal";
  const context = typeof rec.context === "number" && Number.isFinite(rec.context) ? rec.context : undefined;
  const nextQuestion = typeof rec.nextQuestion === "string" && rec.nextQuestion.trim().length > 0 ? rec.nextQuestion.trim() : undefined;
  /*
   * Plan 153 §4-E: both new fields are OPTIONAL on purpose. A weak local model ignores fields it was
   * not trained to emit, and if a missing `components` or `evidence` made the score unparseable the
   * enhancement would DELETE the gate for exactly the models that need it most. Absent means absent.
   */
  const components = Array.isArray(rec.components)
    ? rec.components.filter((item): item is string => typeof item === "string" && item.trim().length > 0).map((item) => item.trim())
    : undefined;
  const evidence = typeof rec.evidence === "string" && rec.evidence.trim().length > 0 ? rec.evidence.trim() : undefined;
  return {
    goal, constraints, criteria, context, weakestDimension,
    gap: typeof rec.gap === "string" ? rec.gap : "",
    nextQuestion,
    components: components && components.length > 0 ? components : undefined,
    evidence,
  };
}

function buildScoringPrompt(
  objective: string,
  transcript: Array<{ q: string; a: string }>,
  isBrownfield: boolean,
  settledComponents?: string[],
): string {
  const transcriptText = transcript.length === 0
    ? "(no answers yet)"
    : transcript.map((t, i) => `Q${i + 1}: ${t.q}\nA${i + 1}: ${t.a}`).join("\n");
  const contextInstruction = isBrownfield
    ? "This objective changes an existing codebase. Also score the \"context\" dimension (0-1) for how clearly it identifies which existing files/behavior are affected."
    : "";
  const contextField = isBrownfield ? `, "context": 0-1` : "";
  const dimensionEnum = isBrownfield ? `"goal"|"constraints"|"criteria"|"context"` : `"goal"|"constraints"|"criteria"`;

  /*
   * Plan 153 §4-E-3: for brownfield work, most "which part do you mean?" questions are answerable by
   * the repository itself. Asking the user anyway spends a round AND pushes them to look up something
   * the model could read. The gate runtime has the read-only tools (QA1029 1.7.4: ToolVisibilityPolicy now
   * limits runPurpose="ambiguity-gate" to `read` tools + ask_user_question, at schema AND execution); it was simply never told to use them, and the old
   * "JSON ONLY" wording actively discouraged it.
   *
   * Greenfield gets none of this: there is no existing code to check, so the instruction would only
   * buy a tool loop hunting for files that do not exist — on a slow local model that costs more than
   * the whole gate.
   */
  const exploreInstruction = isBrownfield
    ? [
        "Before asking the user anything, resolve what you can yourself with a few read-only repository lookups (search/read files).",
        "Do not ask the user for a fact the repository already answers — ask only what the code cannot tell you (intent, preference, priority, acceptance).",
      ].join(" ")
    : "";

  /*
   * Plan 153 §4-E-1: once a round has named the top-level components, later rounds get them back as
   * SETTLED. Presenting the list without that word invites the model to re-derive it every round,
   * which is the drift this is meant to stop — the value is the "this part is closed" signal, not
   * the list itself.
   */
  const settledInstruction = settledComponents && settledComponents.length > 0
    ? `Settled component list for this objective (do not renegotiate or re-derive it; ask within it):\n${settledComponents.map((c) => `- ${c}`).join("\n")}`
    : "";

  const componentsField = settledComponents && settledComponents.length > 0
    ? ""
    : `, "components": ["top-level component this objective touches", "..."]`;
  const evidenceField = isBrownfield
    ? `, "evidence": "repository path or symbol that made this question necessary, or null"`
    : "";
  const replyRule = isBrownfield
    ? `Finish your reply with JSON and nothing after it:`
    : `Respond with JSON ONLY (no prose, no markdown fences):`;

  return [
    `Evaluate how clear this implementation objective is: "${objective}"`,
    `Answers so far:\n${transcriptText}`,
    contextInstruction,
    exploreInstruction,
    settledInstruction,
    `${replyRule} { "goal": 0-1, "constraints": 0-1, "criteria": 0-1${contextField}, "weakestDimension": ${dimensionEnum}, "gap": "one sentence describing what is unclear", "nextQuestion": "one question targeting the weakest dimension, or null if already clear enough"${componentsField}${evidenceField} }`,
  ].filter(Boolean).join("\n\n");
}

/**
 * Plan 153 §4-E-2: the question the user actually reads. When the model named the repository place
 * that triggered the question, it travels WITH the question — otherwise the user is asked to go find
 * what the model already had in hand.
 */
function questionWithEvidence(question: string, evidence?: string): string {
  return evidence ? `${question}\n\n(근거: ${evidence})` : question;
}

/**
 * Plan 127 (D-04): heading that marks the gate's settled Q&A inside an augmented objective. Exported so
 * the plan/goal prompts can DETECT the block instead of matching a duplicated literal — they add a line
 * telling the model those answers are already-settled requirements. Without it the block reads as an
 * open interview (the reported run carried an unanswered question, `A: 니가 직접 확인하고 분석해`) and a
 * weak model re-entered clarification mode, answering plan turns in the gate's scoring JSON.
 */
export const CLARIFICATION_HEADING = "명확화된 요구사항:";

/** True when an objective carries a gate clarification block (see CLARIFICATION_HEADING). */
export function hasClarificationBlock(objective: string): boolean {
  return objective.includes(CLARIFICATION_HEADING);
}

function augmentObjective(objective: string, transcript: Array<{ q: string; a: string }>): string {
  if (transcript.length === 0) return objective;
  const clarifications = transcript.map((t) => `- Q: ${t.q} A: ${t.a}`).join("\n");
  return `${objective}\n\n${CLARIFICATION_HEADING}\n${clarifications}`;
}

/**
 * Plan 81 §4 — lightweight deep-interview-style ambiguity gate. One combined LLM call per round
 * scores clarity AND proposes the next question (vs. the original design's two separate calls),
 * halving round-trip cost for local models. Every exit path is bounded (§7): maxRounds hard caps
 * the loop, an unanswered question or an aborted signal ends the gate immediately without retrying,
 * and a score that fails to parse makes the gate fail OPEN (proceed with the objective unchanged)
 * rather than blocking normal flow — the same "don't let an unreliable verdict block progress"
 * philosophy as Plan 80 §11-G.
 */
export async function runAmbiguityGate(
  objective: string,
  isBrownfield: boolean,
  settings: AmbiguityGateSettings,
  runtimeFactory: AmbiguityGateRuntimeFactory,
  questionHandler: UserQuestionHandler,
  signal?: AbortSignal,
  emit?: (event: RuntimeEvent) => void,
  modelBudgetMs: number = AMBIGUITY_GATE_MODEL_BUDGET_MS,
): Promise<AmbiguityGateResult> {
  // 상한은 설정 범위(manifest `ambiguityGate.maxRounds` 1..99)와 같다 (2026-10-21, 최대 상한 한도). 옛 하드 상한 6 이 남아 있으면
  // 설정 화면이 받은 7..99 가 저장만 되고 여기서 조용히 6 으로 깎였다. 라운드마다 중단 신호를 먼저 보므로 99 라운드도 멈출 수 있다.
  const maxRounds = Math.min(99, Math.max(1, settings.maxRounds));
  const transcript: Array<{ q: string; a: string }> = [];
  let finalScore: AmbiguityScore | undefined;
  /*
   * Plan 153 §4-E-1. Locked from the FIRST round that names components and never replaced — a later
   * round that returns a different list is ignored, because accepting it would be the drift this
   * exists to stop. Stays undefined when no round supplies one, and then nothing changes.
   */
  let settledComponents: string[] | undefined;
  // Plan 113 (F-4): the gate's scoring runs used to discard EVERY runtime event, so each round's LLM
  // call (on a slow local model: minutes) was completely invisible — the "silent wait while the GPU
  // is busy" field symptom. Forward liveness events (stall watch, retries, recoveries, failures) to
  // the caller's emit and announce each round, so both VSIX and CLI show what the gate is doing.
  const forwardGateEvent: (event: RuntimeEvent) => void = emit
    ? (event) => {
        if (event.type === "status" || event.type === "retry" || event.type === "recovery" || event.type === "failure") emit(event);
        // QA1029 1.7.4 재검증 DESKTOP-R-001: 게이트 런의 도구 호출(읽기 · 거절)도 호스트에 보낸다. 예전에는 버려져서, 게이트가
        // 파일을 바꿔도 카드 · 실행 로그가 하나도 없었다. 이제 쓰기는 거절되지만 그 거절과 읽기도 보여야 "무엇을 하고 있나" 가 보인다.
        else if (event.type === "tool-call" || event.type === "tool-result" || event.type === "tool-error") emit(event);
      }
    : () => undefined;
  const gateStatus = (message: string): void => {
    emit?.({ type: "status", timestamp: new Date().toISOString(), runId: "ambiguity-gate", message, updateKey: "ambiguity-gate" });
  };
  /*
   * 모델 호출 하나를 남은 예산 안에 묶는다 (QA1029 1.7.4 2차 검토 LOW 6). 사용자의 중단 신호도 그대로 전한다. 예산은 모델 호출 시간만
   * 쌓는다 — 질문 카드에서 사람이 생각하는 시간은 세지 않는다.
   */
  let modelMsUsed = 0;
  let budgetExhausted = false;
  const withModelBudget = () => {
    const controller = new AbortController();
    const forward = (): void => controller.abort(signal?.reason);
    if (signal?.aborted) forward();
    else signal?.addEventListener("abort", forward, { once: true });
    const startedAt = Date.now();
    const remaining = Math.max(0, modelBudgetMs - modelMsUsed);
    const timer = setTimeout(() => { budgetExhausted = true; controller.abort(); }, remaining);
    if (remaining === 0) { budgetExhausted = true; controller.abort(); }
    return {
      signal: controller.signal,
      expired: (): boolean => budgetExhausted,
      done: (): void => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", forward);
        modelMsUsed += Date.now() - startedAt;
      },
    };
  };

  for (let round = 1; round <= maxRounds; round += 1) {
    if (signal?.aborted) {
      return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round - 1, stopReason: "aborted" };
    }

    let scoreResult: AmbiguityScore | undefined;
    const budget = withModelBudget();
    try {
      gateStatus(`ambiguity gate round ${round}/${maxRounds}: scoring objective clarity`);
      const { runtime, session } = await runtimeFactory();
      const prompt = buildScoringPrompt(objective, transcript, isBrownfield, settledComponents);
      const runResult = await runtime.run({ prompt, sessionId: session.id, abortSignal: budget.signal }, forwardGateEvent);
      scoreResult = budget.expired() ? undefined : parseAmbiguityScore(runResult.text);
    } catch {
      scoreResult = undefined;
    } finally {
      budget.done();
    }

    if (budget.expired() && !signal?.aborted) {
      gateStatus(`ambiguity gate: model time budget (${Math.round(modelBudgetMs / 1000)}s) used up — proceeding to planning with the objective as stated`);
      return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round - 1, stopReason: "time-budget" };
    }
    if (!scoreResult) {
      return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round - 1, stopReason: "parse-failed" };
    }
    finalScore = scoreResult;
    // Plan 153 §4-E-1: first list wins; later rounds cannot replace it (see the declaration above).
    if (!settledComponents && scoreResult.components && scoreResult.components.length > 0) {
      settledComponents = scoreResult.components;
      gateStatus(`ambiguity gate: component list settled — ${settledComponents.join(", ")}`);
    }

    const ambiguity = computeAmbiguity(scoreResult, isBrownfield);
    if (ambiguity <= settings.threshold) {
      return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round, stopReason: "below-threshold" };
    }
    if (!scoreResult.nextQuestion) {
      return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round, stopReason: "no-question" };
    }

    const questionId = createId("ambiguity-q");
    const answer = await questionHandler.askUserQuestion({
      questionId,
      toolCallId: questionId,
      // Plan 153 §4-E-2: the repository evidence travels with the question.
      question: questionWithEvidence(scoreResult.nextQuestion, scoreResult.evidence),
      input: { objective, round },
    });
    if (!answer.answered) {
      // Plan 112 (F-3): no user answer (timeout / non-interactive). Instead of ending the interview,
      // let the model answer its own question with the most reasonable assumption and continue — the
      // user asked for exactly this ("입력창을 넣거나 에이전트가 유추"). Marked in the transcript so
      // the augmented objective is honest about which answers were inferred. Any failure here falls
      // back to the previous behavior (fail open, stop the interview).
      let inferred: string | undefined;
      if (settings.inferOnTimeout) {
        const inferBudget = withModelBudget();
        try {
          inferred = await inferAnswerForQuestion(objective, scoreResult.nextQuestion, runtimeFactory, forwardGateEvent, inferBudget.signal);
        } finally {
          inferBudget.done();
        }
        if (inferBudget.expired() && !signal?.aborted) {
          gateStatus(`ambiguity gate: model time budget (${Math.round(modelBudgetMs / 1000)}s) used up — proceeding to planning with the objective as stated`);
          return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round, stopReason: "time-budget" };
        }
      }
      if (!inferred) {
        return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: round, stopReason: "unanswered" };
      }
      gateStatus(`ambiguity question unanswered — proceeding with inferred answer`);
      transcript.push({ q: scoreResult.nextQuestion, a: `${inferred} (에이전트 유추)` });
      continue;
    }
    transcript.push({ q: scoreResult.nextQuestion, a: answer.answer ?? "" });
  }

  return { objective: augmentObjective(objective, transcript), transcript, finalScore, rounds: maxRounds, stopReason: "max-rounds" };
}

/** Plan 112 (F-3): one bounded LLM call that answers the gate's own clarification question with the
 * most reasonable assumption. Returns undefined on any failure/empty answer so the caller can fall
 * back to the previous unanswered behavior — never blocks or throws. */
async function inferAnswerForQuestion(
  objective: string,
  question: string,
  runtimeFactory: AmbiguityGateRuntimeFactory,
  forwardGateEvent: (event: RuntimeEvent) => void,
  signal?: AbortSignal,
): Promise<string | undefined> {
  try {
    const { runtime, session } = await runtimeFactory();
    const prompt = [
      `You asked this clarification question about the objective "${objective}":`,
      question,
      "No user answer arrived. Provide the most reasonable assumption yourself so work can continue.",
      "Respond with ONLY the assumed answer in one short sentence (no preamble, no markdown).",
    ].join("\n\n");
    const result = await runtime.run({ prompt, sessionId: session.id, abortSignal: signal }, forwardGateEvent);
    const answer = result.text.trim();
    return answer.length > 0 ? answer : undefined;
  } catch {
    return undefined;
  }
}

/** Plan 81 §3/§4 Step 0 — minimal fallback for the legacy `plan.confirmDecomposition` setting when the
 * full ambiguity gate is off: a single yes/no confirmation, no rounds/scoring. Fails open (proceeds)
 * when unanswered, matching §7's non-blocking philosophy. */
export async function runConfirmDecompositionFallback(
  objective: string,
  questionHandler: UserQuestionHandler,
): Promise<{ proceed: boolean }> {
  const questionId = createId("confirm-decompose");
  const result = await questionHandler.askUserQuestion({
    questionId,
    toolCallId: questionId,
    question: `다음 계획대로 진행할까요?\n\n${objective}`,
    choices: ["yes", "no"],
    defaultAnswer: "yes",
    input: { objective },
  });
  if (!result.answered) return { proceed: true };
  return { proceed: result.answer !== "no" };
}

import type { ChatMessage } from "../../providers/types.js";
import { isHookContextMessage } from "./HookContextMarker.js";
import { redactSecrets } from "../../context/SecondBrain.js";
import { parseProviderToolInput } from "../../providers/toolCallBridge.js";

/**
 * Plan 120 §7: continuity capsule v2 — a structured semantic summary of cold (compacted-away)
 * history, replacing the metadata-only summary text. Core-scope simplification (see Plan 120 status
 * note): fact supersession/status, verification-freshness-by-mutation-revision, and the full
 * structural size/referential-closure guarantees (G-02/G-03) are deferred to a follow-up plan. This
 * module still enforces "evidence over invention" (invariant 11): every fact must cite a real source
 * unit id, and a claimed "passed" verification that contradicts its own cited tool output is dropped.
 */

export const CAPSULE_SYSTEM_MARKER = "__connect_continuity_capsule_v2__";

export type SourceUnitId = string;

export interface SourceUnit {
  id: SourceUnitId;
  kind: "user" | "assistant" | "tool" | "system";
  content: string;
  ordinal: number;
}

/**
 * Plan 121 §3.6 (Plan 120 §7): fact lifecycle. `active` is the current instruction/record; `superseded`
 * was replaced by a later fact (linked via another fact's `supersedesFactIds`); `stale` is a
 * verification whose result predates a later mutation; `unknown` is unclassified. Absent = active
 * (backward compatible — pre-lifecycle facts render exactly as before).
 */
export type FactStatus = "active" | "superseded" | "stale" | "unknown";

export interface CapsuleFact {
  text: string;
  sourceIds: SourceUnitId[];
  /** Stable id so another fact can reference this one via `supersedesFactIds`. */
  id?: string;
  status?: FactStatus;
  /** Ids of prior facts this fact supersedes (the referenced facts become `superseded`). */
  supersedesFactIds?: string[];
}

export type VerificationOutcome = "passed" | "failed" | "cancelled" | "unknown";

export interface VerificationFact extends CapsuleFact {
  outcome: VerificationOutcome;
  command?: string;
  /** The mutation revision at which this verification result was observed (Plan 121 §3.6). When the
   * session's current mutation revision is greater, the result predates later changes → `stale`. */
  verifiedMutationRevision?: number;
}

export interface ContinuityCapsuleV2 {
  schemaVersion: 2;
  objective: CapsuleFact;
  userConstraints: CapsuleFact[];
  decisions: CapsuleFact[];
  completedWork: CapsuleFact[];
  verification: VerificationFact[];
  failedApproaches: CapsuleFact[];
  currentState: {
    goalId?: string;
    planId?: string;
    phaseId?: string;
    multiEditId?: string;
    stopReason?: string;
  };
  pendingWork: CapsuleFact[];
  blockers: CapsuleFact[];
}

const MAX_FACTS_PER_ARRAY = 60;
const MAX_FACT_TEXT_CHARS = 600;
// Plan 121 §3.7 (Plan 120 §7): absolute structural safety net above the softer product caps — a guard
// against a pathological/hostile capsule, not the normal shaping. `sourceIds`/`supersedesFactIds` are
// otherwise uncapped per fact; the whole-capsule byte ceiling bounds the injected system message.
const MAX_REFS_PER_FACT = 64;
const MAX_CAPSULE_BYTES = 256 * 1024;

function emptyCapsule(): ContinuityCapsuleV2 {
  return {
    schemaVersion: 2,
    objective: { text: "", sourceIds: [] },
    userConstraints: [],
    decisions: [],
    completedWork: [],
    verification: [],
    failedApproaches: [],
    currentState: {},
    pendingWork: [],
    blockers: [],
  };
}

/** Deterministic short digest (not cryptographic — just enough to disambiguate equal-content units). */
function shortHash(input: string): string {
  let h = 0;
  for (let i = 0; i < input.length; i++) {
    h = (Math.imul(31, h) + input.charCodeAt(i)) | 0;
  }
  return (h >>> 0).toString(36);
}

/** 요약 입력에서 멈춘 부분 답 단위 앞에 붙는 머리 (종합 QA 2026-10-17, 4차 검토 M-3). */
const INTERRUPTED_UNIT_PREFIX ="[INTERRUPTED — incomplete reply]";

/** One source unit per eligible message, in original order. Hook-context (ephemeral) messages are
 * excluded — they are never promoted into durable capsule evidence (Plan 108 P0-2 / Plan 120 §8.1).
 * Content is redacted before it ever becomes registry/fact text, both so a secret never reaches the
 * external summarizer call and so the extractive path (which copies unit.content directly) is safe. */
export function buildSourceRegistry(units: ChatMessage[]): SourceUnit[] {
  const registry: SourceUnit[] = [];
  let ordinal = 0;
  for (const message of units) {
    if (isHookContextMessage(message)) continue;
    const kind: SourceUnit["kind"] = message.role === "tool" ? "tool" : message.role === "assistant" ? "assistant" : message.role === "system" ? "system" : "user";
    // 멈춘 실행의 부분 답은 끝난 답이 아니다 — 요약(과 그대로 옮기는 추출 경로)이 그 사실을 잃지 않게 단위 글에 적는다 (종합 QA 2026-10-17, 4차 검토 M-3).
    const content = `${message.interrupted === true ? `${INTERRUPTED_UNIT_PREFIX} ` : ""}${redactSecrets(message.content)}`;
    registry.push({ id: `unit_${ordinal}_${shortHash(content)}`, kind, content, ordinal });
    ordinal += 1;
  }
  return registry;
}

// The word-alternatives keep \b (still correct for word matching); the exit-code alternative allows
// multi-digit codes (a bare \b after a single digit never matches between two \w characters, so
// "exit code: 127" previously failed outright); the ✗/✘/✓/✔ symbols are unanchored since \b never
// matches around a non-word character, so wrapping them in \b...\b made them permanently dead.
const FAIL_SIGNS = /\b(FAILED|Traceback|AssertionError)\b|\bexit code[:\s]+[1-9]\d*\b|[✗✘]/;
const PASS_SIGNS = /\b(PASSED|all tests? passed)\b|[✓✔]/i;

function sniffOutcome(content: string): VerificationOutcome {
  if (FAIL_SIGNS.test(content)) return "failed";
  if (PASS_SIGNS.test(content)) return "passed";
  return "unknown";
}

/** 도구 결과 글의 성공 · 실패 신호(결정적) — Plan 172 의 결정적 블록이 extractive capsule 과 같은 판정을 쓴다. */
export function sniffVerificationOutcome(content: string): VerificationOutcome {
  return sniffOutcome(content);
}

function truncateFactCapped<T extends CapsuleFact>(fact: T): T {
  return fact.text.length > MAX_FACT_TEXT_CHARS ? { ...fact, text: fact.text.slice(0, MAX_FACT_TEXT_CHARS) + "…" } : fact;
}

function capArrayCapped<T>(items: T[]): T[] {
  return items.length > MAX_FACTS_PER_ARRAY ? items.slice(0, MAX_FACTS_PER_ARRAY) : items;
}

/**
 * Validate an arbitrary (LLM-produced) object against the v2 shape, dropping any fact whose
 * `sourceIds` do not resolve entirely to real registry units (no hallucinated evidence — invariant
 * 11), and any "passed" verification fact whose OWN cited tool source shows a clear failure signal.
 * Returns undefined only when the objective itself cannot be salvaged (no valid evidenced text).
 */
export function validateCapsule(raw: unknown, registry: SourceUnit[], options: { lossless?: boolean } = {}): ContinuityCapsuleV2 | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const record = raw as Record<string, unknown>;
  const byId = new Map(registry.map((unit) => [unit.id, unit]));
  /*
   * Plan 172 §4.1 (F-01): 블록 모드는 근거 규칙(없는 id 제거 · objective 필수 · passed 모순 제거)만 쓰고 자르지 않는다 — `truncateFact`(600자) ·
   * `capArray`(60개) · 256 KiB 꼬리 버리기를 거치지 않는다. 구조 상한을 넘는 후보는 버리지 않고 통째로 거절한다(호출자가 범위를 줄인다).
   * 옵션이 없으면(capsule 경로) 종전 그대로다.
   */
  const lossless = options.lossless === true;
  const truncateFact = <T extends CapsuleFact>(fact: T): T => (lossless ? fact : truncateFactCapped(fact));
  const capArray = <T>(items: T[]): T[] => (lossless ? items : capArrayCapped(items));

  // Plan 121 §3.6: parse optional lifecycle metadata (id/status/supersedesFactIds) when a producer
  // emits it. Absent fields leave the fact as a plain active fact (backward compatible).
  const parseLifecycle = (item: Record<string, unknown>): Pick<CapsuleFact, "id" | "status" | "supersedesFactIds"> => {
    const id = typeof item.id === "string" && item.id.trim() ? item.id.trim() : undefined;
    const rawStatus = item.status;
    const status: FactStatus | undefined =
      rawStatus === "active" || rawStatus === "superseded" || rawStatus === "stale" || rawStatus === "unknown" ? rawStatus : undefined;
    const supersedesFactIds = Array.isArray(item.supersedesFactIds)
      ? (item.supersedesFactIds as unknown[]).filter((x): x is string => typeof x === "string" && x.trim().length > 0)
      : undefined;
    return { id, status, supersedesFactIds: supersedesFactIds && supersedesFactIds.length > 0 ? supersedesFactIds : undefined };
  };

  const asFactArray = (value: unknown): CapsuleFact[] => {
    if (!Array.isArray(value)) return [];
    const out: CapsuleFact[] = [];
    for (const item of value) {
      if (!item || typeof item !== "object") continue;
      const record = item as Record<string, unknown>;
      const text = typeof record.text === "string" ? record.text as string : "";
      const rawIds = Array.isArray(record.sourceIds) ? record.sourceIds as unknown[] : [];
      const sourceIds = rawIds.filter((id): id is string => typeof id === "string" && byId.has(id));
      if (!text.trim() || sourceIds.length === 0) continue; // evidence over invention
      out.push(truncateFact({ text: text.trim(), sourceIds, ...parseLifecycle(record) }));
    }
    return capArray(out);
  };

  const asVerificationArray = (value: unknown): VerificationFact[] => {
    if (!Array.isArray(value)) return [];
    const out: VerificationFact[] = [];
    for (const item of value) {
      if (!item || typeof item !== "object") continue;
      const record = item as Record<string, unknown>;
      const text = typeof record.text === "string" ? record.text.trim() : "";
      const rawIds = Array.isArray(record.sourceIds) ? (record.sourceIds as unknown[]) : [];
      const sourceIds = rawIds.filter((id): id is string => typeof id === "string" && byId.has(id));
      if (!text || sourceIds.length === 0) continue; // evidence over invention
      const claimedOutcome = typeof record.outcome === "string" ? record.outcome : "unknown";
      const outcome: VerificationOutcome = claimedOutcome === "passed" || claimedOutcome === "failed" || claimedOutcome === "cancelled" ? claimedOutcome : "unknown";
      const command = typeof record.command === "string" ? record.command : undefined;
      const verifiedMutationRevision = typeof record.verifiedMutationRevision === "number" && Number.isFinite(record.verifiedMutationRevision) ? record.verifiedMutationRevision : undefined;
      // A claimed pass must not contradict its own cited evidence.
      if (outcome === "passed" && sourceIds.some((id) => sniffOutcome(byId.get(id)?.content ?? "") === "failed")) continue;
      out.push(truncateFact({ text, sourceIds, outcome, command, verifiedMutationRevision, ...parseLifecycle(record) }));
    }
    return capArray(out);
  };

  const objectiveRaw = record.objective && typeof record.objective === "object" ? record.objective as Record<string, unknown> : undefined;
  const objectiveText = objectiveRaw && typeof objectiveRaw.text === "string" ? objectiveRaw.text.trim() : "";
  const objectiveIds = objectiveRaw && Array.isArray(objectiveRaw.sourceIds) ? (objectiveRaw.sourceIds as unknown[]).filter((id): id is string => typeof id === "string" && byId.has(id)) : [];
  if (!objectiveText || objectiveIds.length === 0) return undefined;

  const currentStateRaw = record.currentState && typeof record.currentState === "object" ? record.currentState as Record<string, unknown> : {};
  const stringOrUndefined = (value: unknown): string | undefined => (typeof value === "string" && value.trim() ? value.trim() : undefined);

  // Plan 121 §3.7: apply the absolute structural safety net at the untrusted-input gate.
  const finish = (capsule: ContinuityCapsuleV2): ContinuityCapsuleV2 | undefined => {
    if (!lossless) return enforceStructuralCaps(capsule);
    const capped = capReferences(capsule);
    return Buffer.byteLength(JSON.stringify(capped), "utf8") > MAX_CAPSULE_BYTES ? undefined : capped;
  };
  return finish({
    schemaVersion: 2,
    objective: truncateFact({ text: objectiveText, sourceIds: objectiveIds }),
    userConstraints: asFactArray(record.userConstraints),
    decisions: asFactArray(record.decisions),
    completedWork: asFactArray(record.completedWork),
    verification: asVerificationArray(record.verification),
    failedApproaches: asFactArray(record.failedApproaches),
    currentState: {
      goalId: stringOrUndefined(currentStateRaw.goalId),
      planId: stringOrUndefined(currentStateRaw.planId),
      phaseId: stringOrUndefined(currentStateRaw.phaseId),
      multiEditId: stringOrUndefined(currentStateRaw.multiEditId),
      stopReason: stringOrUndefined(currentStateRaw.stopReason),
    },
    pendingWork: asFactArray(record.pendingWork),
    blockers: asFactArray(record.blockers),
  });
}

/**
 * Best-effort JSON extraction from an LLM response that may wrap the object in prose or fences.
 * Delegates to the existing depth/string-aware extractor (toolCallBridge.ts) instead of naive
 * `indexOf("{")`/`lastIndexOf("}")` brace matching, which breaks the moment a fact's own summarized
 * text contains a `{`/`}` character after the true JSON close.
 */
export function parseCapsuleJson(text: string): unknown | undefined {
  const result = parseProviderToolInput(text);
  return result.ok && result.value && typeof result.value === "object" ? result.value : undefined;
}

function dedupeFacts<T extends CapsuleFact>(items: T[]): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of items) {
    const key = item.text.trim().toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(item);
  }
  return capArrayCapped(out);
}

/**
 * Recursive continuity (invariant 8): merge the previous capsule with newly extracted facts so
 * re-compaction accumulates rather than discards. Singular fields (objective/currentState) take the
 * newer value when present — the newest user request/state is the most relevant — list fields union
 * with de-duplication and a bounded cap.
 */
export function mergeCapsules(previous: ContinuityCapsuleV2 | undefined, next: ContinuityCapsuleV2): ContinuityCapsuleV2 {
  if (!previous) return next;
  return {
    schemaVersion: 2,
    objective: next.objective.text ? next.objective : previous.objective,
    // New-first for every list (matching pendingWork/blockers below): when the shared MAX_FACTS_PER_ARRAY
    // cap truncates the tail, the NEWEST facts survive — honoring the "latest corrections" framing of the
    // userConstraints section, and letting dedupeFacts keep the freshest copy of a re-extracted fact
    // (e.g. a verification re-stamped with a newer verifiedMutationRevision) instead of a stale one.
    userConstraints: dedupeFacts([...next.userConstraints, ...previous.userConstraints]),
    decisions: dedupeFacts([...next.decisions, ...previous.decisions]),
    completedWork: dedupeFacts([...next.completedWork, ...previous.completedWork]),
    verification: dedupeFacts([...next.verification, ...previous.verification]),
    failedApproaches: dedupeFacts([...next.failedApproaches, ...previous.failedApproaches]),
    currentState: {
      goalId: next.currentState.goalId ?? previous.currentState.goalId,
      planId: next.currentState.planId ?? previous.currentState.planId,
      phaseId: next.currentState.phaseId ?? previous.currentState.phaseId,
      multiEditId: next.currentState.multiEditId ?? previous.currentState.multiEditId,
      stopReason: next.currentState.stopReason ?? previous.currentState.stopReason,
    },
    pendingWork: dedupeFacts([...next.pendingWork, ...previous.pendingWork]).slice(0, MAX_FACTS_PER_ARRAY),
    blockers: dedupeFacts([...next.blockers, ...previous.blockers]).slice(0, MAX_FACTS_PER_ARRAY),
  };
}

/**
 * Plan 121 §3.6 (Plan 120 §7): compute fact status from supersession links and (optionally)
 * mutation-revision freshness. Any fact whose `id` is referenced by another fact's `supersedesFactIds`
 * becomes `superseded`; a verification whose `verifiedMutationRevision` predates
 * `currentMutationRevision` becomes `stale`. Pure — returns a new capsule and never DROPS a fact
 * (history is preserved, just demoted so the renderer can separate it from current instructions).
 * With no `currentMutationRevision`, only supersession links are applied.
 */
export function applyFactLifecycle(capsule: ContinuityCapsuleV2, currentMutationRevision?: number): ContinuityCapsuleV2 {
  const superseded = new Set<string>();
  const allFacts: CapsuleFact[] = [
    capsule.objective,
    ...capsule.userConstraints, ...capsule.decisions, ...capsule.completedWork,
    ...capsule.verification, ...capsule.failedApproaches, ...capsule.pendingWork, ...capsule.blockers,
  ];
  for (const fact of allFacts) for (const id of fact.supersedesFactIds ?? []) superseded.add(id);

  const markFact = <T extends CapsuleFact>(fact: T): T => {
    if (fact.id && superseded.has(fact.id) && fact.status !== "superseded") return { ...fact, status: "superseded" };
    return fact;
  };
  const markVerification = (fact: VerificationFact): VerificationFact => {
    const marked = markFact(fact);
    if (marked.status === "superseded") return marked;
    if (currentMutationRevision !== undefined && marked.verifiedMutationRevision !== undefined && marked.verifiedMutationRevision < currentMutationRevision) {
      return { ...marked, status: "stale" };
    }
    return marked;
  };

  return {
    ...capsule,
    objective: markFact(capsule.objective),
    userConstraints: capsule.userConstraints.map(markFact),
    decisions: capsule.decisions.map(markFact),
    completedWork: capsule.completedWork.map(markFact),
    verification: capsule.verification.map(markVerification),
    failedApproaches: capsule.failedApproaches.map(markFact),
    pendingWork: capsule.pendingWork.map(markFact),
    blockers: capsule.blockers.map(markFact),
  };
}

/**
 * Plan 121 §3.7 (Plan 120 §7): absolute structural caps applied as a final safety net over the softer
 * product caps. Bounds each fact's reference arrays (`sourceIds`/`supersedesFactIds`) and the whole
 * serialized capsule byte size, dropping lowest-importance facts tail-first (objective and user
 * constraints are preserved the longest) until it fits. Pure; drops nothing when already within limits.
 */
/** 사실마다 참조 배열(`sourceIds` · `supersedesFactIds`)을 64개로 — 사실은 버리지 않는다(구조 안전망의 첫 단계). */
function capReferences(capsule: ContinuityCapsuleV2): ContinuityCapsuleV2 {
  const capRefs = <T extends CapsuleFact>(fact: T): T => {
    const sourceIds = fact.sourceIds.length > MAX_REFS_PER_FACT ? fact.sourceIds.slice(0, MAX_REFS_PER_FACT) : fact.sourceIds;
    const supersedesFactIds = fact.supersedesFactIds && fact.supersedesFactIds.length > MAX_REFS_PER_FACT ? fact.supersedesFactIds.slice(0, MAX_REFS_PER_FACT) : fact.supersedesFactIds;
    return sourceIds === fact.sourceIds && supersedesFactIds === fact.supersedesFactIds ? fact : { ...fact, sourceIds, supersedesFactIds };
  };
  return {
    ...capsule,
    objective: capRefs(capsule.objective),
    userConstraints: capsule.userConstraints.map(capRefs),
    decisions: capsule.decisions.map(capRefs),
    completedWork: capsule.completedWork.map(capRefs),
    verification: capsule.verification.map(capRefs),
    failedApproaches: capsule.failedApproaches.map(capRefs),
    pendingWork: capsule.pendingWork.map(capRefs),
    blockers: capsule.blockers.map(capRefs),
  };
}

export function enforceStructuralCaps(capsule: ContinuityCapsuleV2): ContinuityCapsuleV2 {
  let result: ContinuityCapsuleV2 = capReferences(capsule);
  // Whole-capsule byte ceiling: drop lowest-importance facts tail-first until under the limit. Order
  // keeps objective (never dropped) and user constraints — the current instructions — the longest.
  const byteLen = (value: ContinuityCapsuleV2): number => Buffer.byteLength(JSON.stringify(value), "utf8");
  const dropOrder: (keyof ContinuityCapsuleV2)[] = ["failedApproaches", "completedWork", "verification", "decisions", "blockers", "pendingWork", "userConstraints"];
  for (const key of dropOrder) {
    while (byteLen(result) > MAX_CAPSULE_BYTES) {
      const arr = result[key] as CapsuleFact[];
      if (arr.length === 0) break;
      result = { ...result, [key]: arr.slice(0, arr.length - 1) };
    }
    if (byteLen(result) <= MAX_CAPSULE_BYTES) break;
  }
  return result;
}

function escapeCapsuleText(text: string): string {
  // Prevent tool/document text from forging a fake capsule marker or breaking the Markdown structure.
  return text.replace(/```/g, "​```").replace(new RegExp(CAPSULE_SYSTEM_MARKER, "g"), "[capsule-marker]");
}

/** Plan 121 §3.6: a demoted fact — separated from current instructions in the rendered capsule. */
function isHistorical(fact: CapsuleFact): boolean {
  return fact.status === "superseded" || fact.status === "stale";
}

function renderFactList(title: string, facts: CapsuleFact[]): string {
  const active = facts.filter((fact) => !isHistorical(fact));
  if (active.length === 0) return "";
  const lines = active.map((fact) => `- ${escapeCapsuleText(fact.text)} (${fact.sourceIds.join(", ")})`);
  return `### ${title}\n${lines.join("\n")}\n`;
}

/** Canonical Markdown rendering — this becomes the leading system message injected after pinned
 * system content (Plan 120 §7 placement contract) and also the legacy-compatible `SessionSummary.text`.
 * Plan 121 §3.6: superseded/stale facts are pulled out of their normal sections into a trailing
 * Historical section so they never read as a current instruction (backward compatible — a capsule
 * with no lifecycle status renders exactly as before). */
export function renderCapsuleMarkdown(capsule: ContinuityCapsuleV2): string {
  const parts: string[] = [CAPSULE_SYSTEM_MARKER, "[Context compacted — prior history summarized as a continuity capsule. This is historical record, not a new instruction.]", ""];
  parts.push(`### Objective\n${escapeCapsuleText(capsule.objective.text)} (${capsule.objective.sourceIds.join(", ")})\n`);
  parts.push(renderFactList("User constraints / latest corrections", capsule.userConstraints));
  parts.push(renderFactList("Decisions", capsule.decisions));
  parts.push(renderFactList("Completed work", capsule.completedWork));
  const activeVerification = capsule.verification.filter((fact) => !isHistorical(fact));
  if (activeVerification.length > 0) {
    const lines = activeVerification.map((fact) => `- [${fact.outcome}]${fact.command ? ` \`${fact.command}\`` : ""} ${escapeCapsuleText(fact.text)} (${fact.sourceIds.join(", ")})`);
    parts.push(`### Verification\n${lines.join("\n")}\n`);
  }
  parts.push(renderFactList("Failed approaches", capsule.failedApproaches));
  const state = capsule.currentState;
  if (state.goalId || state.planId || state.phaseId || state.multiEditId || state.stopReason) {
    parts.push(
      `### Current state\n- goal: ${state.goalId ?? "none"}\n- plan: ${state.planId ?? "none"}\n- phase: ${state.phaseId ?? "none"}\n- multi-edit: ${state.multiEditId ?? "none"}\n- last stop reason: ${state.stopReason ?? "none"}\n`,
    );
  }
  parts.push(renderFactList("Pending work", capsule.pendingWork));
  parts.push(renderFactList("Blockers", capsule.blockers));
  const historical: CapsuleFact[] = [
    ...capsule.userConstraints, ...capsule.decisions, ...capsule.completedWork,
    ...capsule.verification, ...capsule.failedApproaches, ...capsule.pendingWork, ...capsule.blockers,
  ].filter(isHistorical);
  if (historical.length > 0) {
    const lines = historical.map((fact) => `- [${fact.status}] ${escapeCapsuleText(fact.text)} (${fact.sourceIds.join(", ")})`);
    parts.push(`### Historical (superseded / stale — not current instructions)\n${lines.join("\n")}\n`);
  }
  return parts.filter((part) => part.trim().length > 0).join("\n");
}

export interface ExtractiveAnchors {
  goalId?: string;
  planId?: string;
  phaseId?: string;
  multiEditId?: string;
  stopReason?: string;
  /** Plan 121 §3.6: the session's mutation revision at capsule-build time, stamped onto verification
   * facts so a later revision marks them stale. */
  mutationRevision?: number;
}

/**
 * Deterministic fallback (Plan 120 §8.3) used when semantic summarization is unavailable, timed out,
 * or failed validation. Extracts the same v2 shape from structural signals only — no LLM call.
 */
export function buildExtractiveCapsule(registry: SourceUnit[], anchors: ExtractiveAnchors): ContinuityCapsuleV2 {
  const capsule = emptyCapsule();
  const userUnits = registry.filter((unit) => unit.kind === "user");
  const first = userUnits[0];
  if (first) capsule.objective = { text: first.content.slice(0, 800), sourceIds: [first.id] };
  for (const unit of userUnits.slice(1).slice(-10)) {
    capsule.userConstraints.push({ text: unit.content.slice(0, 400), sourceIds: [unit.id] });
  }
  for (const unit of registry) {
    if (unit.kind !== "tool") continue;
    const outcome = sniffOutcome(unit.content);
    const tail = unit.content.slice(-400);
    if (outcome !== "unknown") {
      // Plan 121 §3.6: stamp the current mutation revision so this pass/fail is marked stale once a
      // later mutation bumps the revision.
      capsule.verification.push({ text: tail, sourceIds: [unit.id], outcome, verifiedMutationRevision: anchors.mutationRevision });
    } else {
      capsule.completedWork.push({ text: `tool result: ${unit.content.slice(0, 300)}`, sourceIds: [unit.id] });
    }
  }
  capsule.completedWork = capsule.completedWork.slice(-20);
  capsule.verification = capsule.verification.slice(-20);
  const assistantUnits = registry.filter((unit) => unit.kind === "assistant");
  const lastAssistant = assistantUnits[assistantUnits.length - 1];
  if (lastAssistant) capsule.pendingWork.push({ text: `most recent assistant note: ${lastAssistant.content.slice(0, 400)}`, sourceIds: [lastAssistant.id] });
  capsule.currentState = { goalId: anchors.goalId, planId: anchors.planId, phaseId: anchors.phaseId, multiEditId: anchors.multiEditId, stopReason: anchors.stopReason };
  return capsule;
}

export function isCapsuleSystemMessage(message: ChatMessage): boolean {
  return message.role === "system" && message.content.startsWith(CAPSULE_SYSTEM_MARKER);
}

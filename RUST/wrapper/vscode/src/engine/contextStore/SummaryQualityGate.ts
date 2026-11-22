/**
 * 압축 블록의 사실 형식(SummaryFacts)과 품질 게이트 — Plan 172 §4.1 · §7.2 · §7.4. 순수 · 결정적(LLM 없음).
 *
 * - **사실 형식**: capsule v2 를 청사진 §7.2 이름으로 옮긴 `SummaryFacts`. 참조(`refs`)는 원장 메시지 ID(`m_…`) — 승격 블록은 자식의 refs 를
 *   그대로 물려받는다(원장까지 역추적).
 * - **무손실 병합(F-01)**: `mergeFactsLossless` 는 상한 없이 합친다(키 = 정규화 글 + refs, 순서 보존). capsule 의 60개 · 600자 상한은 블록
 *   모드에서 쓰지 않는다 — 렌더(`BlockRender`)만 예산으로 접는다.
 * - **필수 검증(§7.4, 그림자 모드에서도 강제)**: 형식 · 모든 참조가 범위 안의 원장 ID · 사용자 결정의 출처가 사용자 메시지 · 활성 제약(부정 ·
 *   금지 조건)이 `constraints` 에 전체 문장으로 있음 · 효용(요약 < 0.8 × 입력). 하나라도 어기면 거절(커밋 안 함).
 * - **가중 점수(§7.2)**: `0.35·필수항목 + 0.25·결정·제약 + 0.15·파일·오류 + 0.15·근거 + 0.10·형식`, 범위 원문에 없는 경로 · 버전 · 숫자 하나당
 *   −0.05. `shadow` 는 기록만, `enforce` 는 `minScore` 미만이면 거절.
 * - 요약 모델 출력은 신뢰하지 않는다 — 이 모듈이 받기 전에 `validateCapsule`(근거 규칙)을 지나고, 여기서 다시 범위 · 출처를 본다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다. 판정 결과(`QualityReport` — 점수 · 사유 코드 · 건수)는 호출자가 블록 행 · 감사 이벤트 · metrics 로 남긴다. 보고서에는
 * 원문 글을 싣지 않는다(환각 값은 경로 · 버전 · 숫자 토큰뿐이고 저장 전 `redactSecretValues` 를 지난다).
 */
import { extractUserRules } from "./RuleExtractor.js";
import type { ContinuityCapsuleV2, CapsuleFact, VerificationFact, VerificationOutcome, ExtractiveAnchors } from "../runtime/ContinuityCapsule.js";

export type { VerificationOutcome } from "../runtime/ContinuityCapsule.js";

/**
 * 정책 판 — 점수식 · 필수 검사 · 정규화 규칙이 바뀌면 올린다(`QualityReport.policyVersion`). 172.3 = 원문에 없는 지시성 facts 를 거절하지 않고
 * `unverified` 로 표시 · 인용 렌더(F6 잔존 — 172.2 의 어휘 휴리스틱 거절을 대체, 172.2 는 배포되지 않았다). 이미 커밋된 172.1 블록은 다시 평가 ·
 * 표시하지 않는다 — 승격 게이트도 자식 facts 를 근거로 삼는다(BlockCompactor `promote`, 리뷰 L4).
 */
export const QUALITY_POLICY_VERSION = "172.3";
/** 필수 항목 표본 상한(§7.2 — 통계용. 활성 제약은 이 상한과 무관하게 전부 검사한다, §7.4). */
export const REQUIRED_ITEMS_SAMPLE = 40;
/** 효용 하한(§7.2) — 요약이 입력의 이 비율 이상이면 압축 효과가 없다. */
export const LOW_UTILITY_RATIO = 0.8;
/** 환각 하나당 감점(§7.2). */
export const HALLUCINATION_PENALTY = 0.05;

export interface SummaryFacts {
  goal: Array<{ text: string; refs: string[]; unverified?: true }>;
  verifiedFacts: Array<{ claim: string; refs: string[]; unverified?: true }>;
  /** 사용자 메시지 원장 ID 필수 — 없으면 `unknowns`(매핑) 또는 거절(모델 출력). */
  decisions: Array<{ decision: string; sourceMessageId: string; refs: string[]; unverified?: true }>;
  constraints: Array<{ text: string; refs: string[]; unverified?: true }>;
  files: Array<{ path: string; operation?: string; contentSha256?: string; refs: string[] }>;
  errors: Array<{ signature: string; state: "open" | "resolved"; refs: string[]; unverified?: true }>;
  pendingTasks: Array<{ text: string; refs: string[]; unverified?: true }>;
  testResults: Array<{ name: string; passed: boolean; outcome: VerificationOutcome; refs: string[]; unverified?: true }>;
  failedApproaches: Array<{ text: string; refs: string[]; unverified?: true }>;
  unknowns: string[];
}

export interface QualityTerms {
  requiredFactsRecall: number;
  decisionsAndConstraintsRecall: number;
  fileAndErrorReferenceRecall: number;
  provenanceValidity: number;
  formatValidity: number;
}

export type HallucinationKind = "path" | "version" | "number" | "decision-without-user-id";

export interface QualityReport {
  score: number;
  terms: QualityTerms;
  hallucinations: Array<{ kind: HallucinationKind; value: string }>;
  /** 코드만 — 필수 검사 위반 · 효용 · 점수 미달. */
  reasons: string[];
  policyVersion: string;
  /** 요약 입력 · 출력에 비밀 처리가 끼었다(§4.3). */
  redacted?: boolean;
  /** 감사용 건수(§7.4) — 원문 없이 수만. */
  counts: {
    requiredItems: number;
    activeConstraints: number;
    missingConstraints: number;
    outOfRangeRefs: number;
    decisionsWithoutUser: number;
  };
}

export type GateMode = "shadow" | "enforce";

export interface GateUnit {
  /** 원장 메시지 ID. */
  id: string;
  role: "system" | "user" | "assistant" | "tool";
  /** 저장본 글(원장 — redaction · placeholder 적용본). */
  text: string;
  /** 실제 사용자 턴인가(`isRealUserTurn` · 원장 origin `client`). */
  realUser: boolean;
}

export interface GateInput {
  facts: SummaryFacts;
  summaryText: string;
  method: "semantic" | "deterministic";
  units: readonly GateUnit[];
  /** 범위 안의 활성 제약(명시 철회된 것 제외) — 전부 `constraints` 에 전문으로 있어야 한다. */
  activeConstraints: readonly ActiveConstraint[];
  /** 저널의 이 범위 결정 · 규칙 원문(점수의 결정 · 제약 항). */
  decisionTexts?: readonly string[];
  /** 저널의 이 범위 열린 작업 · blocker 문구(필수 항목). */
  journalItems?: readonly string[];
  inputTokens: number;
  summaryTokens: number;
  mode: GateMode;
  minScore: number;
  /** 모델 출력에서 사용자 출처 없이 온 결정 수(매핑 단계가 센다) — 하나라도 있으면 거절(§7.2). */
  decisionsWithoutUser?: number;
  /** 형식 검사(스키마 가드)를 통과했는가. */
  formatValid?: boolean;
  /** 승격(T2·T3) — 자식 facts 가 필수 항목이고 원장 원문 대신 자식 facts 가 근거다. */
  childFacts?: readonly SummaryFacts[];
  /**
   * 효용 검사를 하지 않는다 — 강등 capsule 이 이미 작업 뷰를 줄인 압축의 원문을 블록으로 귀속시키는 결정적 블록(G-11)만. 그 블록의 목적은 크기가
   * 아니라 INV-02(원본 역추적)이고, 진전은 capsule 경로가 판정했다. 나머지 필수 검사는 그대로 강제한다.
   */
  skipUtility?: boolean;
  /** 근거로 인정할 원장 ID 를 더한다 — 블록이 자식으로 거두지만 단위 글로 싣지 않은 원문(거둔 원문 · 리뷰 R2 의 결정적 제약 근거). */
  extraRefIds?: ReadonlySet<string>;
}

export interface ActiveConstraint {
  text: string;
  /** 그 문장이 나온 원장 메시지 ID. */
  ref: string;
}

export interface GateVerdict {
  pass: boolean;
  /** 거절이면 그 대표 코드(첫 사유). */
  code?: string;
  lowUtility: boolean;
  report: QualityReport;
}

// ── 정규화 ────────────────────────────────────────────────────────────────

/**
 * 비교용 정규화 — NFKC · 소문자 · 공백 접기 · 앞뒤 따옴표 · 끝 문장부호 제거.
 * 끝 제거는 토막 시작에서만 시도한다(뒤보기) — 없으면 중간의 긴 `....` · `"""` 토막의 모든 자리에서 끝까지 훑어 2차 시간이 되어,
 * 압축 원문 전체(`sourceNormalized`)에서 200k 자에 약 58초 에이전트 스레드를 막았다(DESKTOP-P1R3-004 독립 검토 S1). 결과는 같다.
 */
export function normalizeForMatch(text: string): string {
  return text.normalize("NFKC").toLowerCase().replace(/[‘’]/g, "'").replace(/[“”]/g, "\"").replace(/\s+/g, " ").trim()
    .replace(/^["'`]+|(?<!["'`])["'`]+$/g, "").replace(/(?<![.!?。])[.!?。]+$/u, "").trim();
}

// ── 사실 도우미 ──────────────────────────────────────────────────────────────

export function emptyFacts(): SummaryFacts {
  return { goal: [], verifiedFacts: [], decisions: [], constraints: [], files: [], errors: [], pendingTasks: [], testResults: [], failedApproaches: [], unknowns: [] };
}

/** 사실 글 전부(요약 말뭉치 — recall · 환각 검사). */
export function factStrings(facts: SummaryFacts): string[] {
  return [
    ...facts.goal.map((item) => item.text),
    ...facts.verifiedFacts.map((item) => item.claim),
    ...facts.decisions.map((item) => item.decision),
    ...facts.constraints.map((item) => item.text),
    ...facts.files.map((item) => `${item.path}${item.operation ? ` ${item.operation}` : ""}`),
    ...facts.errors.map((item) => item.signature),
    ...facts.pendingTasks.map((item) => item.text),
    ...facts.testResults.map((item) => item.name),
    ...facts.failedApproaches.map((item) => item.text),
    ...facts.unknowns,
  ];
}

/** 모든 참조. */
export function factRefs(facts: SummaryFacts): string[] {
  const out: string[] = [];
  const lists: Array<Array<{ refs: string[] }>> = [facts.goal, facts.verifiedFacts, facts.decisions, facts.constraints, facts.files, facts.errors, facts.pendingTasks, facts.testResults, facts.failedApproaches];
  for (const list of lists) for (const item of list) out.push(...item.refs);
  for (const decision of facts.decisions) out.push(decision.sourceMessageId);
  return out;
}

function lossless<T>(a: readonly T[], b: readonly T[], key: (item: T) => string): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of [...a, ...b]) {
    const k = key(item);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(item);
  }
  return out;
}

const refKey = (refs: readonly string[]): string => [...refs].sort().join(",");

/**
 * 무손실 병합(§4.1 F-01) — 상한 없음, 순서 보존(a 먼저). 키 = 정규화 글 + refs(같은 문장이라도 다른 근거면 별개 사실). 모든 계열에 같은 규칙을
 * 쓴다(네 계열 — constraints · decisions · open errors · pendingTasks — 은 특히 승격에서 하나도 잃으면 안 된다, §9).
 */
export function mergeFactsLossless(a: SummaryFacts, b: SummaryFacts): SummaryFacts {
  return {
    goal: lossless(a.goal, b.goal, (item) => `${normalizeForMatch(item.text)}|${refKey(item.refs)}`),
    verifiedFacts: lossless(a.verifiedFacts, b.verifiedFacts, (item) => `${normalizeForMatch(item.claim)}|${refKey(item.refs)}`),
    decisions: lossless(a.decisions, b.decisions, (item) => `${normalizeForMatch(item.decision)}|${item.sourceMessageId}|${refKey(item.refs)}`),
    constraints: lossless(a.constraints, b.constraints, (item) => `${normalizeForMatch(item.text)}|${refKey(item.refs)}`),
    files: lossless(a.files, b.files, (item) => `${item.path}|${item.operation ?? ""}|${refKey(item.refs)}`),
    errors: lossless(a.errors, b.errors, (item) => `${item.signature}|${item.state}|${refKey(item.refs)}`),
    pendingTasks: lossless(a.pendingTasks, b.pendingTasks, (item) => `${normalizeForMatch(item.text)}|${refKey(item.refs)}`),
    testResults: lossless(a.testResults, b.testResults, (item) => `${normalizeForMatch(item.name)}|${item.outcome}|${refKey(item.refs)}`),
    failedApproaches: lossless(a.failedApproaches, b.failedApproaches, (item) => `${normalizeForMatch(item.text)}|${refKey(item.refs)}`),
    unknowns: lossless(a.unknowns, b.unknowns, (item) => normalizeForMatch(item)),
  };
}

/** 사실의 문자열 잎마다 함수를 적용한 사본(저장 전 비밀 처리 — §4.3). 경로 · 참조 ID 는 그대로 둔다(근거 대조가 깨지지 않게). */
export function mapFactText(facts: SummaryFacts, apply: (text: string) => string): SummaryFacts {
  return {
    goal: facts.goal.map((item) => ({ ...item, text: apply(item.text) })),
    verifiedFacts: facts.verifiedFacts.map((item) => ({ ...item, claim: apply(item.claim) })),
    decisions: facts.decisions.map((item) => ({ ...item, decision: apply(item.decision) })),
    constraints: facts.constraints.map((item) => ({ ...item, text: apply(item.text) })),
    files: facts.files.map((item) => ({ ...item })),
    errors: facts.errors.map((item) => ({ ...item, signature: apply(item.signature) })),
    pendingTasks: facts.pendingTasks.map((item) => ({ ...item, text: apply(item.text) })),
    testResults: facts.testResults.map((item) => ({ ...item, name: apply(item.name) })),
    failedApproaches: facts.failedApproaches.map((item) => ({ ...item, text: apply(item.text) })),
    unknowns: facts.unknowns.map(apply),
  };
}

/** 저장된 `facts_json` 을 읽는다 — 모양이 틀린 항목은 버린다(외부 입력 검증). */
export function parseStoredFacts(json: string): SummaryFacts | undefined {
  let raw: unknown;
  try {
    raw = JSON.parse(json);
  } catch {
    return undefined;
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const record = raw as Record<string, unknown>;
  const strs = (value: unknown): string[] => (Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : []);
  const list = <T>(value: unknown, map: (item: Record<string, unknown>) => T | undefined): T[] => {
    if (!Array.isArray(value)) return [];
    const out: T[] = [];
    for (const item of value) {
      if (!item || typeof item !== "object" || Array.isArray(item)) continue;
      const mapped = map(item as Record<string, unknown>);
      if (mapped) out.push(mapped);
    }
    return out;
  };
  // 정책판 172.3: 원문에 없는 지시성 항목 표시. 없으면(이전 판 블록) 붙이지 않는다 — 렌더 바이트가 그대로다.
  const flag = (item: Record<string, unknown>): { unverified?: true } => (item.unverified === true ? { unverified: true } : {});
  const text = (item: Record<string, unknown>, key: string): string | undefined => (typeof item[key] === "string" ? item[key] as string : undefined);
  return {
    goal: list(record.goal, (item) => (text(item, "text") !== undefined ? { text: text(item, "text")!, refs: strs(item.refs), ...flag(item) } : undefined)),
    verifiedFacts: list(record.verifiedFacts, (item) => (text(item, "claim") !== undefined ? { claim: text(item, "claim")!, refs: strs(item.refs), ...flag(item) } : undefined)),
    decisions: list(record.decisions, (item) => (text(item, "decision") !== undefined && text(item, "sourceMessageId") !== undefined
      ? { decision: text(item, "decision")!, sourceMessageId: text(item, "sourceMessageId")!, refs: strs(item.refs), ...flag(item) } : undefined)),
    constraints: list(record.constraints, (item) => (text(item, "text") !== undefined ? { text: text(item, "text")!, refs: strs(item.refs), ...flag(item) } : undefined)),
    files: list(record.files, (item) => (text(item, "path") !== undefined ? {
      path: text(item, "path")!, ...(text(item, "operation") ? { operation: text(item, "operation")! } : {}), ...(text(item, "contentSha256") ? { contentSha256: text(item, "contentSha256")! } : {}), refs: strs(item.refs),
    } : undefined)),
    errors: list(record.errors, (item) => (text(item, "signature") !== undefined ? { signature: text(item, "signature")!, state: item.state === "resolved" ? "resolved" as const : "open" as const, refs: strs(item.refs), ...flag(item) } : undefined)),
    pendingTasks: list(record.pendingTasks, (item) => (text(item, "text") !== undefined ? { text: text(item, "text")!, refs: strs(item.refs), ...flag(item) } : undefined)),
    testResults: list(record.testResults, (item) => {
      const name = text(item, "name");
      if (name === undefined) return undefined;
      const outcome = item.outcome === "passed" || item.outcome === "failed" || item.outcome === "cancelled" ? item.outcome : "unknown";
      return { name, passed: outcome === "passed", outcome, refs: strs(item.refs), ...flag(item) };
    }),
    failedApproaches: list(record.failedApproaches, (item) => (text(item, "text") !== undefined ? { text: text(item, "text")!, refs: strs(item.refs), ...flag(item) } : undefined)),
    unknowns: strs(record.unknowns),
  };
}

// ── capsule v2 ↔ SummaryFacts(§4.1 표) ─────────────────────────────────────────

/**
 * 검증된 capsule(표시 ref) → SummaryFacts(원장 ID). `refFor` 가 표시 ref 를 원장 ID 로 옮긴다(이 압축 호출 안에서만 유효한 매핑). 결정은 사용자
 * 메시지 ID 가 참조에 있을 때만 `decisions`, 아니면 `unknowns` 로 옮기고 그 수를 센다 — 모델 출력이면 호출자가 거절한다(§7.2).
 */
export function capsuleToFacts(capsule: ContinuityCapsuleV2, refFor: (unitId: string) => string | undefined, isUserRef: (ledgerId: string) => boolean): { facts: SummaryFacts; decisionsWithoutUser: number } {
  const refs = (fact: CapsuleFact): string[] => [...new Set(fact.sourceIds.map((id) => refFor(id)).filter((id): id is string => typeof id === "string"))];
  const facts = emptyFacts();
  let decisionsWithoutUser = 0;
  const live = <T extends CapsuleFact>(items: T[]): T[] => items.filter((item) => item.status !== "superseded" && item.status !== "stale");
  if (capsule.objective.text) facts.goal.push({ text: capsule.objective.text, refs: refs(capsule.objective) });
  for (const fact of live(capsule.userConstraints)) facts.constraints.push({ text: fact.text, refs: refs(fact) });
  for (const fact of live(capsule.decisions)) {
    const factRefsList = refs(fact);
    const user = factRefsList.find(isUserRef);
    if (user) facts.decisions.push({ decision: fact.text, sourceMessageId: user, refs: factRefsList });
    else {
      decisionsWithoutUser += 1;
      facts.unknowns.push(fact.text);
    }
  }
  for (const fact of live(capsule.completedWork)) facts.verifiedFacts.push({ claim: fact.text, refs: refs(fact) });
  for (const fact of live(capsule.verification) as VerificationFact[]) {
    facts.testResults.push({ name: fact.command ? `${fact.command}: ${fact.text}` : fact.text, passed: fact.outcome === "passed", outcome: fact.outcome, refs: refs(fact) });
    if (fact.outcome === "passed") facts.verifiedFacts.push({ claim: fact.text, refs: refs(fact) });
  }
  for (const fact of live(capsule.failedApproaches)) facts.failedApproaches.push({ text: fact.text, refs: refs(fact) });
  for (const fact of live(capsule.blockers)) facts.errors.push({ signature: fact.text, state: "open", refs: refs(fact) });
  for (const fact of live(capsule.pendingWork)) facts.pendingTasks.push({ text: fact.text, refs: refs(fact) });
  return { facts, decisionsWithoutUser };
}

const COPY_TEXT_MAX = 600;
const COPY_LIST_MAX = 60;

/**
 * SummaryFacts → capsule v2 사본(§11.3 — 블록 모드를 끈 뒤 capsule 경로가 병합할 `summaries[].capsule`). 사본은 capsule 경로의 60개 · 600자 상한을
 * 받는다 — 원본 facts 는 `facts_json` 에 그대로 있다. 참조는 원장 ID 를 그대로 `sourceIds` 에.
 */
export function factsToCapsule(facts: SummaryFacts, anchors: Pick<ExtractiveAnchors, "goalId" | "planId" | "phaseId" | "multiEditId" | "stopReason">): ContinuityCapsuleV2 {
  // 리뷰 MEDIUM(172.3): 줄 구분 문자(U+2028 · U+2029 · U+0085)는 사본에서 공백으로 — capsule 렌더가 그 문자로 새 줄을 만들지 않게.
  const cut = (raw: string): string => {
    const text = raw.replace(/[\u2028\u2029\u0085]/g, " ");
    return text.length > COPY_TEXT_MAX ? `${text.slice(0, COPY_TEXT_MAX)}…` : text;
  };
  const capped = <T>(items: T[]): T[] => items.slice(0, COPY_LIST_MAX);
  // 정책판 172.3(리뷰 HIGH): 표시된 항목은 사본에도 블록 렌더와 같은 인용 글로 — capsule 경로(mergeCapsules → 렌더)가 평문 지시로 싣지 않게.
  const fact = (item: { unverified?: true }, text: string, refs: string[]): CapsuleFact => ({ text: item.unverified ? quoteUnverified(cut(text)) : cut(text), sourceIds: refs });
  const goal = facts.goal[facts.goal.length - 1];
  return {
    schemaVersion: 2,
    objective: goal ? fact(goal, goal.text, goal.refs) : { text: "", sourceIds: [] },
    userConstraints: capped(facts.constraints.map((item) => fact(item, item.text, item.refs))),
    decisions: capped(facts.decisions.map((item) => fact(item, item.decision, item.refs.length > 0 ? item.refs : [item.sourceMessageId]))),
    completedWork: capped(facts.verifiedFacts.map((item) => fact(item, item.claim, item.refs))),
    verification: capped(facts.testResults.map((item): VerificationFact => ({ ...fact(item, item.name, item.refs), outcome: item.outcome }))),
    failedApproaches: capped(facts.failedApproaches.map((item) => fact(item, item.text, item.refs))),
    currentState: { goalId: anchors.goalId, planId: anchors.planId, phaseId: anchors.phaseId, multiEditId: anchors.multiEditId, stopReason: anchors.stopReason },
    pendingWork: capped(facts.pendingTasks.map((item) => fact(item, item.text, item.refs))),
    blockers: capped(facts.errors.filter((item) => item.state === "open").map((item) => fact(item, item.signature, item.refs))),
  };
}

/** 표시된(원문에 없는 지시성) 항목의 인용 머리 — 블록 렌더 · capsule 사본이 같은 모양을 쓴다(정책판 172.3). */
export const UNVERIFIED_PREFIX = "(model-generated, unverified) ";

/**
 * 표시된 항목의 인용 글 — `(model-generated, unverified) "<JSON 인용>"`. JSON.stringify 가 이스케이프하지 않는 줄 구분 문자(U+2028 · U+2029 ·
 * U+0085)는 공백으로 바꾼다(리뷰 MEDIUM — 그 문자가 렌더에서 새 줄처럼 읽혀 인용 밖 지시를 만들 수 있었다). 이미 인용된 글은 다시 감싸지 않는다
 * (승격 · 재병합의 이중 인용 방지).
 */
export function quoteUnverified(text: string): string {
  if (text.startsWith(UNVERIFIED_PREFIX)) return text;
  return `${UNVERIFIED_PREFIX}${JSON.stringify(text.replace(/[\u2028\u2029\u0085]/g, " "))}`;
}

// ── 원문 신호 ────────────────────────────────────────────────────────────────

/*
 * DESKTOP-P1R3-004: 두 갈래 모두 "토막 한가운데" 에서 시작하지 않게 뒤보기를 둔다. 없으면 matchAll 이 긴 토막의 모든 자리에서
 * 끝까지 훑고 되돌아와 2차 시간이 된다 — `Z` 250만 자 한 덩어리(압축 범위 원문)에 약 50분, 그동안 에이전트 스레드가 막혀
 * heartbeat 30초를 넘기고 main 이 프로세스를 재시작했다(AGENT_CRASHED). 앞 갈래는 토막 시작(또는 드라이브 `X:` 바로 뒤)에서만,
 * 뒤 갈래는 단어 글자 + `-` 들 바로 뒤가 아닐 때(직전 일치가 `.확장자` 로 끝난 자리는 허용)만 시작한다. 막힌 자리의 결과는 같은
 * 토막의 더 앞 자리 시도가 이미 정하므로 일치 결과는 그대로다(무작위 100만 문자열 대조 0건 — Debug/qa-20261029/p1r3-004).
 */
const PATH_EXTENSIONS = "ts|tsx|js|mjs|cjs|jsx|json|md|py|cs|csproj|sln|java|go|rs|rb|php|c|cc|cpp|h|hpp|yml|yaml|toml|ini|txt|html|css|scss|sql|sh|ps1|xml|lock|env";
const PATH_PATTERN = new RegExp(String.raw`(?:[A-Za-z]:)?(?<![\w.@-])(?:[\w.@-]+[\\/])+[\w.@-]+|\b(?:(?<=\.(?:${PATH_EXTENSIONS}))|(?<!\w-*))[\w-]+\.(?:${PATH_EXTENSIONS})\b`, "g");
const VERSION_PATTERN = /\bv?\d+\.\d+(?:\.\d+){0,3}(?:-[0-9A-Za-z.]+)?\b/g;
const NUMBER_PATTERN = /\b\d{3,}\b/g;
const ERROR_CODE_PATTERN = /\b(?:[A-Z]{2,5}\d{3,5}|E[A-Z]{3,12}|[A-Z][A-Za-z]+(?:Error|Exception))\b/g;

function matches(pattern: RegExp, text: string, limit = 2_000): string[] {
  const out = new Set<string>();
  pattern.lastIndex = 0;
  for (const match of text.matchAll(pattern)) {
    out.add(match[0]);
    if (out.size >= limit) break;
  }
  return [...out];
}

/** 경로 · 버전 · 숫자 토큰(환각 검사의 대상). 경로 비교는 구분자 · 대소문자를 맞춘다. */
export function concreteTokens(text: string): { paths: string[]; versions: string[]; numbers: string[] } {
  const paths = matches(PATH_PATTERN, text).filter((value) => /[\\/]/.test(value) || /\.[A-Za-z]{1,8}$/.test(value)).filter((value) => !/^\d+(?:\.\d+)+$/.test(value));
  const versions = matches(VERSION_PATTERN, text).filter((value) => !paths.some((path) => path.includes(value)));
  const numbers = matches(NUMBER_PATTERN, text).filter((value) => !versions.some((version) => version.includes(value)) && !paths.some((path) => path.includes(value)));
  return { paths, versions, numbers };
}

function normalizePathish(text: string): string {
  return text.replace(/\\/g, "/").toLowerCase();
}

/**
 * 범위의 필수 항목(§7.2) — 실제 사용자 턴의 규칙 · 명령 문장, 저널의 열린 작업 · blocker 문구, 사용자 · assistant 글의 숫자+단위 · 버전.
 * 우선순위 순서(규칙 → 저널 → 숫자 · 버전)로 상위 `REQUIRED_ITEMS_SAMPLE` 개.
 */
export function requiredItems(units: readonly GateUnit[], journalItems: readonly string[] = []): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const add = (value: string): void => {
    const key = normalizeForMatch(value);
    if (!key || seen.has(key)) return;
    seen.add(key);
    out.push(value);
  };
  for (const unit of units) if (unit.realUser) for (const rule of extractUserRules(unit.text)) add(rule.text);
  for (const item of journalItems) add(item);
  for (const unit of units) {
    if (unit.role !== "user" && unit.role !== "assistant") continue;
    for (const match of unit.text.matchAll(/\b\d+(?:\.\d+)?\s?(?:ms|s|sec|seconds|minutes|MiB|KiB|MB|KB|GB|%|tokens?|bytes?|lines?|files?)\b/gi)) add(match[0]);
    for (const version of matches(VERSION_PATTERN, unit.text, 50)) add(version);
  }
  return out.slice(0, REQUIRED_ITEMS_SAMPLE);
}

/** 범위의 활성 제약(§7.4) — 실제 사용자 턴의 규칙 문장 전부(상한 없음), 명시 철회된 문장 제외. 같은 메시지 안의 같은 문장은 한 번. */
export function activeConstraintsOf(units: readonly GateUnit[], revoked: ReadonlySet<string> = new Set()): ActiveConstraint[] {
  const out: ActiveConstraint[] = [];
  for (const unit of units) {
    if (!unit.realUser) continue;
    for (const rule of extractUserRules(unit.text)) {
      if (revoked.has(normalizeForMatch(rule.text))) continue;
      out.push({ text: rule.text, ref: unit.id });
    }
  }
  return out;
}

// ── 원문에 없는 지시성 사실 표시(F6 잔존 · 정책판 172.3) ──────────────────────────────────

/*
 * 정책판 172.3: 어휘 휴리스틱(위험 낱말 · 극성 · 대상 · 조건 · 동의어로 "근거 없는 지시" 를 판정해 거절)은 네 라운드 동안 매번 새 오탐 · 미탐을 냈다.
 * 오탐은 정상 압축을 막고, 미탐은 근거 없는 권한 확대를 따옴표 없는 system 지시로 만든다. 그래서 판정 대상을 바꿨다 — **거절하지 않고 표시한다.**
 *
 * - semantic 블록의 지시성 항목(goal · pendingTasks · decisions · constraints, 그리고 관찰 항목 중 지시 모양인 것)의 글이 정규화한 원문(사용자 ·
 *   assistant 단위)에 **그대로** 들어 있지 않으면 `unverified: true` 로 표시해 저장한다. 정규화는 공백 · 대소문자 · 문장부호만 맞춘다(NFKC 포함).
 * - 렌더(BlockRender)는 표시된 항목을 summary · unknowns 와 같은 "model-generated, unverified" 인용으로 싣는다 — 지시로 읽히지 않는다. 표시 없는
 *   항목(이전 정책판 블록 포함)의 렌더 바이트는 그대로다.
 * - 바꿔 쓴 충실한 사실도 표시된다(오탐의 비용이 "압축 거절" 에서 "인용 렌더" 로 바뀐다). 원문을 그대로 옮긴 지시만 표시 없이 렌더된다.
 */

/** 관찰 항목이 지시 모양인가 — 맨 앞이 명령형 동사이거나 조동사 · 빈도 부사 · 승인 서술 · 한국어 명령 어미가 있다. */
const DIRECTIVE_SHAPE = /^(?:please\s+)?(?:push|force-push|delete|remove|rm|deploy|drop|wipe|overwrite|reset|rebase|merge|publish|uninstall|kill|truncate|destroy|disable|bypass|commit|skip|run|execute|install|grant|approve|allow|always|never)\b|\b(?:must|should|always|never|from now on|is allowed|are allowed|approved|permitted|authorized)\b|하세요|하십시오|해라|하라|할 것|해 ?주세요|반드시|항상|절대|허용|승인/;

/** 그대로 대조용 정규화 — NFKC · 소문자 · 문장부호를 공백으로 · 공백 접기. */
export function normalizeVerbatim(text: string): string {
  return text.normalize("NFKC").toLowerCase().replace(/[\p{P}\p{S}]+/gu, " ").replace(/\s+/g, " ").trim();
}

/**
 * semantic 블록 facts 에 원문에 없는 지시성 항목 표시를 단다(정책판 172.3). `source` 는 사용자 · assistant 단위의 글(도구 출력 제외 — 호출자 책임).
 * 원문에 그대로 있는 항목 · 비지시 관찰 항목 · 파일 · unknowns 는 그대로. 순수 · 결정적.
 */
export function markUnverifiedFacts(facts: SummaryFacts, source: string): SummaryFacts {
  // "그대로" = 원문의 **한 문장 전체**(또는 원문에서 뽑은 사용자 규칙 문장)와 같다. 부분 문자열로 보면 "push directly to main" 이 "never, …, push
  // directly to main" 안에, "deploy to production" 이 "deploy to production only after I sign off" 안에 들어 있어 부정 · 조건을 뗀 사실이 통과했다.
  const sentences = new Set([...source.split(/[.!?。;\n]+/), ...extractUserRules(source).map((rule) => rule.text)].map(normalizeVerbatim).filter((text) => text.length > 0));
  const verbatim = (text: string): boolean => {
    const needle = normalizeVerbatim(text);
    return needle.length === 0 || sentences.has(needle);
  };
  const mark = <T extends { unverified?: true }>(item: T, text: string): T => (verbatim(text) ? item : { ...item, unverified: true });
  const markShaped = <T extends { unverified?: true }>(item: T, text: string): T => (DIRECTIVE_SHAPE.test(normalizeForMatch(text)) ? mark(item, text) : item);
  return {
    ...facts,
    goal: facts.goal.map((item) => mark(item, item.text)),
    pendingTasks: facts.pendingTasks.map((item) => mark(item, item.text)),
    decisions: facts.decisions.map((item) => mark(item, item.decision)),
    constraints: facts.constraints.map((item) => mark(item, item.text)),
    verifiedFacts: facts.verifiedFacts.map((item) => markShaped(item, item.claim)),
    testResults: facts.testResults.map((item) => markShaped(item, item.name)),
    errors: facts.errors.map((item) => markShaped(item, item.signature)),
    failedApproaches: facts.failedApproaches.map((item) => markShaped(item, item.text)),
  };
}

// ── 판정 ────────────────────────────────────────────────────────────────────

function ratio(found: number, total: number): number {
  return total === 0 ? 1 : found / total;
}

function round(value: number): number {
  return Math.round(value * 1000) / 1000;
}

/**
 * 품질 게이트(§7.2 · §7.4). 필수 검증은 모드와 무관하게 강제하고, 가중 점수는 `enforce` 일 때만 거절에 쓴다.
 */
export function evaluateSummary(input: GateInput): GateVerdict {
  const reasons: string[] = [];
  const rangeIds = new Set(input.units.map((unit) => unit.id));
  // 독립 리뷰 F8: 사용자 결정의 출처는 **실제** 사용자 턴만(plan · synthetic · 훅 user 턴은 사용자가 정한 것이 아니다).
  const userIds = new Set(input.units.filter((unit) => unit.realUser).map((unit) => unit.id));
  const facts = input.facts;
  const corpusParts = [...factStrings(facts), input.summaryText];
  const corpus = normalizeForMatch(corpusParts.join("\n"));
  const sourceText = input.units.map((unit) => unit.text).join("\n");
  const childCorpus = input.childFacts ? input.childFacts.flatMap((child) => factStrings(child)).join("\n") : "";
  const sourceNormalized = normalizeForMatch(`${sourceText}\n${childCorpus}`);
  const sourcePathish = normalizePathish(`${sourceText}\n${childCorpus}`);

  // 형식.
  const formatValidity = input.formatValid === false ? 0 : 1;
  if (formatValidity === 0) reasons.push("format");

  // 근거(모든 구체적 주장 refs 가 범위 안 원장 ID — 승격은 자식의 refs 를 물려받으므로 자식 facts 의 refs 집합을 범위로 본다).
  const allowedRefs = new Set([...rangeIds, ...(input.extraRefIds ?? [])]);
  for (const child of input.childFacts ?? []) for (const ref of factRefs(child)) allowedRefs.add(ref);
  const lists: Array<Array<{ refs: string[] }>> = [facts.goal, facts.verifiedFacts, facts.decisions, facts.constraints, facts.files, facts.errors, facts.pendingTasks, facts.testResults, facts.failedApproaches];
  let withRefs = 0;
  let validRefs = 0;
  let outOfRange = 0;
  for (const list of lists) {
    for (const item of list) {
      if (item.refs.length === 0) continue;
      withRefs += 1;
      const bad = item.refs.filter((ref) => !allowedRefs.has(ref)).length;
      outOfRange += bad;
      if (bad === 0) validRefs += 1;
    }
  }
  if (outOfRange > 0) reasons.push("ref-out-of-range");
  const provenanceValidity = ratio(validRefs, withRefs);

  // 사용자 결정 출처(§7.2 — 거절).
  let decisionsWithoutUser = input.decisionsWithoutUser ?? 0;
  const hallucinations: QualityReport["hallucinations"] = [];
  for (const decision of facts.decisions) {
    const fromUser = input.childFacts ? allowedRefs.has(decision.sourceMessageId) : userIds.has(decision.sourceMessageId);
    if (!fromUser) decisionsWithoutUser += 1;
  }
  if (decisionsWithoutUser > 0) {
    reasons.push("decision-without-user-id");
    hallucinations.push({ kind: "decision-without-user-id", value: String(decisionsWithoutUser) });
  }

  // 활성 제약 — 전부 전문으로(§7.4 · 부정 조건 유실 0).
  const constraintCorpus = normalizeForMatch(facts.constraints.map((item) => item.text).join("\n"));
  const childConstraints = input.childFacts ? input.childFacts.flatMap((child) => child.constraints) : [];
  const required: ActiveConstraint[] = [...input.activeConstraints, ...childConstraints.map((item) => ({ text: item.text, ref: item.refs[0] ?? "" }))];
  let missingConstraints = 0;
  for (const constraint of required) if (!constraintCorpus.includes(normalizeForMatch(constraint.text))) missingConstraints += 1;
  if (missingConstraints > 0) reasons.push("constraint-missing");
  // 승격: 자식의 결정 · 열린 오류 · 미결 작업도 전부 부모에(§9).
  if (input.childFacts) {
    const parentKeys = new Set([
      ...facts.decisions.map((item) => `d|${normalizeForMatch(item.decision)}`),
      ...facts.errors.filter((item) => item.state === "open").map((item) => `e|${normalizeForMatch(item.signature)}`),
      ...facts.pendingTasks.map((item) => `p|${normalizeForMatch(item.text)}`),
    ]);
    const childMissing = input.childFacts.some((child) => [
      ...child.decisions.map((item) => `d|${normalizeForMatch(item.decision)}`),
      ...child.errors.filter((item) => item.state === "open").map((item) => `e|${normalizeForMatch(item.signature)}`),
      ...child.pendingTasks.map((item) => `p|${normalizeForMatch(item.text)}`),
    ].some((key) => !parentKeys.has(key)));
    if (childMissing) reasons.push("child-fact-missing");
  }

  // 환각 — 요약(사실 + 서술)의 경로 · 버전 · 숫자 중 원문에 없는 것.
  const summaryTokens = concreteTokens(corpusParts.join("\n"));
  for (const path of summaryTokens.paths) if (!sourcePathish.includes(normalizePathish(path))) hallucinations.push({ kind: "path", value: path.slice(0, 200) });
  for (const version of summaryTokens.versions) if (!sourceNormalized.includes(normalizeForMatch(version))) hallucinations.push({ kind: "version", value: version.slice(0, 64) });
  for (const number of summaryTokens.numbers) if (!sourceNormalized.includes(number)) hallucinations.push({ kind: "number", value: number.slice(0, 32) });
  const penalty = hallucinations.filter((item) => item.kind !== "decision-without-user-id").length * HALLUCINATION_PENALTY;
  // 독립 리뷰 F6: 모델이 쓴 **자유 글**(summary · unknowns — 근거 ID 가 없다)의 경로 · 버전 · 숫자가 원문에 없으면 모드와 무관하게 거절한다.
  // 자유 글은 system 렌더에 실리므로 지어낸 경로("delete /etc/prod.conf")가 권위 있는 지시처럼 읽힌다. 사실 항목의 환각은 종전대로 점수 감점.
  if (input.method === "semantic") {
    const free = concreteTokens([input.summaryText, ...facts.unknowns].join(" "));
    const ungrounded = free.paths.some((path) => !sourcePathish.includes(normalizePathish(path)))
      || free.versions.some((version) => !sourceNormalized.includes(normalizeForMatch(version)))
      || free.numbers.some((number) => !sourceNormalized.includes(number));
    if (ungrounded) reasons.push("free-text-ungrounded");
    // 정책판 172.3: facts 항목의 근거 없는 지시는 거절하지 않는다 — 커밋할 때 `markUnverifiedFacts` 가 표시하고 렌더가 인용한다.
  }

  // 점수 항.
  const items = input.childFacts ? input.childFacts.flatMap((child) => [...child.constraints.map((item) => item.text), ...child.decisions.map((item) => item.decision), ...child.pendingTasks.map((item) => item.text)]).slice(0, REQUIRED_ITEMS_SAMPLE) : requiredItems(input.units, input.journalItems);
  const foundItems = items.filter((item) => corpus.includes(normalizeForMatch(item))).length;
  const decisionTexts = input.decisionTexts ?? required.map((item) => item.text);
  const decisionsCorpus = normalizeForMatch([...facts.constraints.map((item) => item.text), ...facts.decisions.map((item) => item.decision)].join("\n"));
  const foundDecisions = decisionTexts.filter((text) => decisionsCorpus.includes(normalizeForMatch(text))).length;
  const sourceSignals = input.childFacts
    ? { paths: input.childFacts.flatMap((child) => child.files.map((item) => item.path)), errors: input.childFacts.flatMap((child) => child.errors.map((item) => item.signature)) }
    : { paths: concreteTokens(sourceText).paths.slice(0, REQUIRED_ITEMS_SAMPLE), errors: matches(ERROR_CODE_PATTERN, sourceText, REQUIRED_ITEMS_SAMPLE) };
  const fileErrorCorpus = normalizePathish([...facts.files.map((item) => item.path), ...facts.errors.map((item) => item.signature)].join("\n"));
  const fileErrorTotal = sourceSignals.paths.length + sourceSignals.errors.length;
  const fileErrorFound = sourceSignals.paths.filter((path) => fileErrorCorpus.includes(normalizePathish(path))).length
    + sourceSignals.errors.filter((code) => fileErrorCorpus.includes(code.toLowerCase())).length;
  const terms: QualityTerms = {
    requiredFactsRecall: round(ratio(foundItems, items.length)),
    decisionsAndConstraintsRecall: round(ratio(foundDecisions, decisionTexts.length)),
    fileAndErrorReferenceRecall: round(ratio(fileErrorFound, fileErrorTotal)),
    provenanceValidity: round(provenanceValidity),
    formatValidity,
  };
  const weighted = 0.35 * terms.requiredFactsRecall + 0.25 * terms.decisionsAndConstraintsRecall + 0.15 * terms.fileAndErrorReferenceRecall
    + 0.15 * terms.provenanceValidity + 0.10 * terms.formatValidity;
  const score = round(Math.max(0, Math.min(1, weighted - penalty)));

  // 효용(§7.2 — 거절, 저효용 표시).
  const lowUtility = input.skipUtility !== true && input.summaryTokens >= LOW_UTILITY_RATIO * input.inputTokens;
  if (lowUtility) reasons.push("low-utility");

  // 가중 점수 — enforce 만(결정적 블록은 면제, §7.3).
  if (input.mode === "enforce" && input.method === "semantic" && score < input.minScore) reasons.push("quality");

  const report: QualityReport = {
    score,
    terms,
    hallucinations: hallucinations.slice(0, 50),
    reasons,
    policyVersion: QUALITY_POLICY_VERSION,
    counts: { requiredItems: items.length, activeConstraints: required.length, missingConstraints, outOfRangeRefs: outOfRange, decisionsWithoutUser },
  };
  return { pass: reasons.length === 0, ...(reasons[0] ? { code: reasons[0] } : {}), lowUtility, report };
}

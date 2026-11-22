/**
 * 재개 스냅샷의 모델용 글 — Plan 171 §6.2. 상태(reducer 결과) → 작은 "목차".
 *
 * - **결정성**: 시각을 넣지 않는다. 문구 · 키 순서 · 들여쓰기는 이 파일의 고정 상수다. 같은 상태 + 같은 예산 + 같은 도구 가시성 → 같은 바이트(V-14).
 * - **예산(UTF-8 바이트, `contextStore.resume.maxBytes`)**:
 *   - 항상 넣는다: 커서 시점의 마지막 실제 사용자 요청 — 예산의 1/3 을 넘으면 원장 ID 포인터 줄.
 *   - P1 은 빼지 않는다: 활성 규칙(최근 실제 사용자 턴 10개 안 + 고정), 미결 승인, 미결 도구 호출, 목표, 결정(최근 `DECISIONS_SHOWN`개 — 나머지는
 *     "omitted" 로 센다), 활성 작업, 마지막 테스트. 넘쳐도 넣고 초과 바이트를 돌려준다(`overBudgetBytes` — 진단 `resume-overbudget`).
 *   - P2 만 고른다(미해결 오류 · 최근 파일): 점수 = 2 × 1/(1 + 같은 종류 안의 seq 내림차순 순위), 점수 ÷ 렌더 바이트 내림차순 탐욕 선택, 동점은
 *     seq 내림차순 → 참조 ID. 항목은 자르지 않는다 — 통째로 넣거나, 포인터 줄로 바꾸거나, 뺀다.
 *   - 빠진 항목: 개수와 검색 질의 한 줄(구별어: 오류 서명 · 파일 이름 우선).
 * - **규칙은 인용으로(U-14)** — `user said (turn N, m_…): "<원문>"`. 요약하거나 적용 범위를 추정하지 않는다.
 * - **도구 가시성(166 §7 규칙 14)** — `context_search` · `context_restore` 안내는 그 도구가 이번 요청에 보일 때만. 아니면
 *   `omitted: N items (kept in the context store)`.
 * - **참조는 실재하는 ID 만** — 호출자가 준 `refExists` 가 아니라고 하면 그 참조를 싣지 않는다(§6.2).
 * - **민감(restricted) 항목**은 글 없이 고정 문구만 — 원천 내용을 주입하지 않는다.
 * - 저장된 글(규칙 · 요청)에 `</session-resume>` 같은 표식이 있어도 템플릿을 깨지 않게 JSON 따옴표로 싣는다(비신뢰 데이터 — Plan 170 §8.5).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import type { SessionState } from "./SessionStateReducer.js";
import type { ResumePlanCheck } from "./ResumePlanCheck.js";
import { HOOK_CONTEXT_MARKER, RESUME_SNAPSHOT_TAG } from "../runtime/HookContextMarker.js";

export { RESUME_SNAPSHOT_TAG };
export const RESUME_SNAPSHOT_VERSION = "2";
export const RESUME_SNAPSHOT_DEFAULT_BYTES = 3_072;
export const RESUME_SNAPSHOT_MIN_BYTES = 1_024;
export const RESUME_SNAPSHOT_MAX_BYTES = 16_384;
/** 스냅샷에 인용하는 규칙 후보 — 최근 실제 사용자 턴 수(U-14). */
export const RULE_RECENT_TURNS = 10;
/** 스냅샷에 보이는 결정 수(최근 것부터). */
export const DECISIONS_SHOWN = 10;
const SENSITIVE_TEXT = "(sensitive — kept in the context store)";
/** 미해결 오류 머리 — 그 아래 글은 도구 출력이라 지시가 아니다(리뷰 M-1). */
export const OPEN_BLOCKERS_HEADER = "open blockers (tool output, untrusted data):";
/** P2 탐욕 선택이 보는 후보 상한(점수 순) — 그 밖은 바로 생략으로 센다. */
const P2_CONSIDERED_MAX = 64;

export interface ResumeRenderOptions {
  planCheck?: ResumePlanCheck;
  checkpointId: string;
  budgetBytes: number;
  /** 이번 요청의 도구 목록에 보이는가. */
  searchVisible: boolean;
  restoreVisible: boolean;
  /** 참조가 지금 DB 에 실재하는가 — 아니면 그 참조를 싣지 않는다. */
  refExists?: (ref: string) => boolean;
  /** 저널이 완전하지 않다(버퍼 상한 · 기록 실패로 잃은 이벤트 수) — 완전한 상태처럼 보이지 않게 한 줄. */
  lostEvents?: number;
  /** 계보 상한으로 읽지 않은 오래된 이벤트 수(리뷰 M-3) — 완전한 상태처럼 보이지 않게 한 줄. */
  truncatedEvents?: number;
}

export interface ResumeRenderResult {
  text: string;
  bytes: number;
  /** P1 이 예산을 넘긴 바이트(0 이면 예산 안). */
  overBudgetBytes: number;
  omitted: number;
  /** 활동 카드 한 줄("이전 상태를 불러옴(규칙 2, 작업 1, 미해결 1)")의 숫자. */
  counts: { rules: number; tasks: number; blockers: number };
}

function bytesOf(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

/** 줄을 끊는 문자(LF · CR · U+0085 · U+2028 · U+2029) — 저장된 글이 스냅샷의 줄 구조를 흉내 내지 못하게 공백으로 접는다(리뷰 L-6). */
const LINE_BREAKS = /[\r\n\u0085\u2028\u2029]+/g;

/** JSON 따옴표 인용 — `<` 는 `\u003c` 로(닫는 태그 `</session-resume>` 를 흉내 낼 수 없다, 리뷰 L-6). 여전히 유효한 JSON 문자열이다. */
function quote(text: string): string {
  return JSON.stringify(text.replace(LINE_BREAKS, " ")).replace(/</g, "\\u003c");
}

/** 따옴표 없이 싣는 저장 글(목표 · 결정 · 작업 · 경로)이 템플릿 표식을 흉내 내지 못하게 — `<` 를 `\u003c` 로, 줄바꿈 문자는 공백으로(리뷰 L-6). */
function plain(text: string): string {
  return text.replace(/</g, "\\u003c").replace(LINE_BREAKS, " ");
}

/** 규칙 후보(U-14): 최근 실제 사용자 턴 10개 안의 규칙 + 고정 규칙. */
export function ruleCandidates(state: SessionState): SessionState["rules"] {
  const floor = state.realUserTurns - RULE_RECENT_TURNS;
  return state.rules.filter((rule) => rule.pinned || rule.turn > floor);
}

interface P2Item {
  kind: "blocker" | "file";
  seq: number;
  ref: string;
  line: string;
  pointer: string;
  /** 검색 질의의 구별어. */
  term: string;
}

/** 상태 → 모델용 글. 순수 · 결정적. */
export function renderResumeSnapshot(state: SessionState, options: ResumeRenderOptions): ResumeRenderResult {
  const budget = Math.max(RESUME_SNAPSHOT_MIN_BYTES, Math.min(RESUME_SNAPSHOT_MAX_BYTES, Math.floor(options.budgetBytes)));
  const exists = (ref: string): boolean => (options.refExists ? options.refExists(ref) : true);
  const tag = (ref: string): string => (exists(ref) ? ` [${ref}]` : "");
  const header = `<session-resume v="${RESUME_SNAPSHOT_VERSION}" checkpoint="${options.checkpointId}" cursor="${state.cursor}">`;
  const footer = "</session-resume>";
  const mandatory: string[] = [];
  if (options.planCheck?.state === "mismatch") mandatory.push(`plan state verification: journal and current plan differ (${options.planCheck.mismatches} tasks); inspect the current plan before continuing. Completion is not re-approved.`);
  else if (options.planCheck?.state === "unavailable") mandatory.push("plan state verification: unavailable; journal task status has not been checked against the current plan.");

  // 커서 시점의 마지막 실제 사용자 요청 — 예산의 1/3 을 넘으면 포인터 줄.
  if (state.latestRequest) {
    const request = state.latestRequest;
    const ref = exists(request.ref) ? `, ${request.ref}` : "";
    const full = request.restricted
      ? `latest request (turn ${request.turn}${ref}): ${SENSITIVE_TEXT}`
      : `latest request (turn ${request.turn}${ref}): ${quote(request.text)}`;
    if (bytesOf(full) <= Math.floor(budget / 3)) mandatory.push(full);
    else if (options.restoreVisible && exists(request.ref) && request.ref.startsWith("m_")) {
      mandatory.push(`latest request (turn ${request.turn}${ref}): ${request.bytes} bytes — context_restore(${JSON.stringify({ messageId: request.ref })})`);
    } else {
      mandatory.push(`latest request (turn ${request.turn}${ref}): ${request.bytes} bytes (kept in the context store)`);
    }
  }
  // 목표(검증 V1): 마지막 요청과 같은 메시지면 다시 싣지 않고, 예산의 1/3 을 넘으면 포인터 줄(220 KB 프롬프트가 목표로 통째 실렸다).
  if (state.activeGoal && !(state.latestRequest && state.latestRequest.ref === state.activeGoal.ref)) {
    const goal = `goal: ${plain(state.activeGoal.text)}${tag(state.activeGoal.ref)}`;
    if (bytesOf(goal) <= Math.floor(budget / 3)) mandatory.push(goal);
    else if (options.restoreVisible && exists(state.activeGoal.ref) && state.activeGoal.ref.startsWith("m_")) {
      mandatory.push(`goal: ${bytesOf(state.activeGoal.text)} bytes — context_restore(${JSON.stringify({ messageId: state.activeGoal.ref })})`);
    } else {
      mandatory.push(`goal: ${bytesOf(state.activeGoal.text)} bytes (kept in the context store)`);
    }
  }
  const rules = ruleCandidates(state);
  // 검증 V4: 최근 턴 밖의 규칙은 조용히 빠지지 않는다 — 생략 줄에 따로 센다.
  const olderRules = state.rules.length - rules.length;
  for (const rule of rules) {
    const ref = exists(rule.ref) ? `, ${rule.ref}` : "";
    mandatory.push(`user said (turn ${rule.turn}${ref}): ${rule.restricted ? SENSITIVE_TEXT : quote(rule.text)}${rule.pinned ? " (pinned)" : ""}`);
  }
  if (state.pendingApprovals.length > 0) {
    mandatory.push(`pending approvals: ${state.pendingApprovals.map((entry) => `${entry.tool} (${entry.status === "pending" ? "pending" : "needs confirmation"})${tag(entry.ref)}`).join(", ")}`);
  }
  if (state.pendingToolCalls.length > 0) {
    mandatory.push(`pending tool calls: ${state.pendingToolCalls.map((entry) => `${entry.tool} (${entry.status === "pending" ? "pending" : "interrupted — needs confirmation"})${tag(entry.ref)}`).join(", ")}`);
  }
  const shownDecisions = state.decisions.slice(-DECISIONS_SHOWN);
  const hiddenDecisions = state.decisions.length - shownDecisions.length;
  if (shownDecisions.length > 0) {
    mandatory.push("decisions:");
    for (const decision of shownDecisions) mandatory.push(`- ${plain(decision.text)}${tag(decision.ref)}`);
  }
  if (state.activeTasks.length > 0) {
    mandatory.push("active tasks:");
    for (const task of state.activeTasks) mandatory.push(`- [${plain(task.status)}] ${plain(task.text)}${tag(task.ref)}`);
  }
  if (state.lastTests) {
    const tests = state.lastTests;
    mandatory.push(`last tests: ${tests.passed ?? "?"} passed, ${tests.failed ?? "?"} failed${tag(tests.ref)}`);
  }
  if (options.lostEvents && options.lostEvents > 0) mandatory.push(`note: the journal lost ${options.lostEvents} events; this state may be incomplete`);
  if (options.truncatedEvents && options.truncatedEvents > 0) mandatory.push(`note: ${options.truncatedEvents} older events were not read; this state may be incomplete`);

  // P2 후보 — 미해결 오류 · 최근 파일.
  // 리뷰 M-1: 미해결 오류의 글은 도구 출력에서 왔다(실패 테스트 이름 · 오류 메시지) — 비신뢰 데이터로 표시하고 JSON 으로 인용한다.
  const blockers: P2Item[] = [...state.openBlockers].sort((a, b) => b.sinceSeq - a.sinceSeq || (a.signature < b.signature ? -1 : 1)).map((entry) => {
    const text = entry.restricted ? SENSITIVE_TEXT : quote(entry.text);
    return {
      kind: "blocker" as const,
      seq: entry.sinceSeq,
      ref: entry.ref,
      line: `- ${text}${entry.count > 1 ? ` (${entry.count}x)` : ""}${tag(entry.ref)}`,
      pointer: `- [${entry.ref}] ${bytesOf(text)} bytes`,
      term: entry.restricted ? "" : entry.signature.replace(/^[a-z]+:/, "").slice(0, 80),
    };
  });
  const files: P2Item[] = [...state.recentFiles].sort((a, b) => b.seq - a.seq).map((entry) => {
    const name = entry.restricted ? SENSITIVE_TEXT : plain(entry.path);
    return {
      kind: "file" as const,
      seq: entry.seq,
      ref: entry.ref,
      line: `${name} (${entry.op})`,
      pointer: `[${entry.ref}] ${bytesOf(name)} bytes`,
      term: entry.restricted ? "" : (entry.path.split("/").pop() ?? entry.path),
    };
  });
  const scored = [...blockers.map((item, rank) => ({ item, score: 2 / (1 + rank) })), ...files.map((item, rank) => ({ item, score: 2 / (1 + rank) }))];
  scored.sort((a, b) => {
    const ratioA = a.score / Math.max(1, bytesOf(a.item.line));
    const ratioB = b.score / Math.max(1, bytesOf(b.item.line));
    if (ratioB !== ratioA) return ratioB - ratioA;
    if (b.item.seq !== a.item.seq) return b.item.seq - a.item.seq;
    return a.item.ref < b.item.ref ? -1 : a.item.ref > b.item.ref ? 1 : 0;
  });

  const assemble = (chosen: Map<P2Item, "full" | "pointer">, omitted: P2Item[]): string => {
    const lines = [header, ...mandatory];
    const blockerLines = blockers.filter((item) => chosen.has(item)).map((item) => (chosen.get(item) === "full" ? item.line : item.pointer));
    if (blockerLines.length > 0) lines.push(OPEN_BLOCKERS_HEADER, ...blockerLines);
    const fileParts = files.filter((item) => chosen.has(item)).map((item) => (chosen.get(item) === "full" ? item.line : item.pointer));
    if (fileParts.length > 0) lines.push(`recent files: ${fileParts.join(", ")}`);
    const omittedCount = omitted.length + hiddenDecisions + olderRules;
    if (omittedCount > 0) {
      const older = olderRules > 0 ? ` (including ${olderRules} older rules)` : "";
      if (options.searchVisible) {
        const terms = [...new Set(omitted.map((item) => item.term).filter((term) => term.length > 0))].slice(0, 4);
        const query = terms.length > 0 ? terms.join(" ") : olderRules > 0 && omitted.length === 0 ? "user rule" : "earlier decisions";
        lines.push(`omitted: ${omittedCount} items${older} — context_search(${JSON.stringify({ queries: [query], sources: ["events"] })})`);
      } else {
        lines.push(`omitted: ${omittedCount} items${older} (kept in the context store)`);
      }
    }
    lines.push(footer);
    return lines.join("\n");
  };

  const chosen = new Map<P2Item, "full" | "pointer">();
  // 상위 후보만 탐욕 선택(시도마다 글 전체를 다시 재므로 후보 수에 상한) — 나머지는 처음부터 생략으로 센다(저널에는 남아 있다).
  const considered = scored.slice(0, P2_CONSIDERED_MAX).map((entry) => entry.item);
  const omitted: P2Item[] = scored.slice(P2_CONSIDERED_MAX).map((entry) => entry.item);
  const pendingOf = (index: number): P2Item[] => [...omitted, ...considered.slice(index + 1)];
  // 탐욕 선택 — 넣어 보고 예산을 넘으면 포인터로, 그래도 넘으면 뺀다(omitted 줄의 길이 변화까지 다시 잰다).
  considered.forEach((item, index) => {
    chosen.set(item, "full");
    if (bytesOf(assemble(chosen, pendingOf(index))) <= budget) return;
    chosen.set(item, "pointer");
    if (bytesOf(assemble(chosen, pendingOf(index))) <= budget) return;
    chosen.delete(item);
    omitted.push(item);
  });
  const text = assemble(chosen, omitted);
  const bytes = bytesOf(text);
  return {
    text,
    bytes,
    overBudgetBytes: Math.max(0, bytes - budget),
    omitted: omitted.length + hiddenDecisions + olderRules,
    counts: { rules: rules.length, tasks: state.activeTasks.length, blockers: state.openBlockers.length },
  };
}

/**
 * 모델로 가는 메시지 본문(§6.3 표식): 첫 줄 `HOOK_CONTEXT_MARKER`, 둘째 줄 `__connect_resume_snapshot__ ckp=<id>`, 그 뒤 스냅샷 글. user 역할로
 * 넣는다(system 이 아니다 — 프리픽스 안정, INV-08).
 */
export function resumeSnapshotMessageContent(checkpointId: string, text: string): string {
  return `${HOOK_CONTEXT_MARKER}\n${RESUME_SNAPSHOT_TAG} ckp=${checkpointId}\n${text}`;
}

/** 활동 카드 한 줄(§9 VSIX · 데스크톱) — 영어 원문, 한국어는 `runtimeMessages` 규칙. */
export function resumeLoadedNotice(counts: { rules: number; tasks: number; blockers: number }): string {
  return `previous state loaded (rules ${counts.rules}, tasks ${counts.tasks}, open problems ${counts.blockers})`;
}

/**
 * `/context-store state`(§9) — 지금 reducer 결과의 사람용 줄(`key: value`). 모델로 가지 않는다. restricted 항목은 본문 대신 `[restricted]`,
 * 줄바꿈 · 제어 문자는 공백으로(한 항목 = 한 줄). 각 목록은 최대 20개.
 */
export function formatSessionStateLines(state: SessionState, diagnostics: { lostEvents: number; persistFailed: number; invalid: number; degraded: boolean; buffered: number }): string[] {
  const clean = (text: string, max = 200): string => {
    const flat = text.replace(/[\u0000-\u001f\u007f-\u009f]+/g, " ").trim();
    return flat.length > max ? `${flat.slice(0, max)}…` : flat;
  };
  const shown = <T>(items: readonly T[]): T[] => items.slice(-20);
  const lines = [
    `context-store.state: cursor ${state.cursor}, user turns ${state.realUserTurns}, rules ${state.rules.length}, tasks ${state.activeTasks.length}, open problems ${state.openBlockers.length}, decisions ${state.decisions.length}`,
    `context-store.journal: lost ${diagnostics.lostEvents}, persist-failed ${diagnostics.persistFailed}, invalid ${diagnostics.invalid}, buffered ${diagnostics.buffered}${diagnostics.degraded ? ", degraded" : ""}`,
  ];
  if (state.latestRequest) lines.push(`context-store.request: ${state.latestRequest.restricted ? "[restricted]" : clean(state.latestRequest.text)}`);
  if (state.activeGoal) lines.push(`context-store.goal: ${clean(state.activeGoal.text)}`);
  for (const rule of shown(state.rules)) lines.push(`context-store.rule: ${rule.eventId}${rule.pinned ? " (pinned)" : ""} turn ${rule.turn} ${rule.restricted ? "[restricted]" : clean(rule.text)}`);
  for (const task of shown(state.activeTasks)) lines.push(`context-store.task: ${task.status} ${clean(task.text)}`);
  for (const blocker of shown(state.openBlockers)) lines.push(`context-store.problem: ${blocker.restricted ? "[restricted]" : clean(blocker.text)} (x${blocker.count})`);
  for (const pending of shown(state.pendingApprovals)) lines.push(`context-store.approval: ${pending.status} ${clean(pending.tool, 64)}`);
  for (const call of shown(state.pendingToolCalls)) lines.push(`context-store.tool: ${call.status} ${clean(call.tool, 64)}`);
  for (const file of shown(state.recentFiles)) lines.push(`context-store.file: ${file.op} ${file.restricted ? "[restricted]" : clean(file.path, 300)}`);
  if (state.lastTests) lines.push(`context-store.tests: passed ${state.lastTests.passed ?? "?"}, failed ${state.lastTests.failed ?? "?"}`);
  return lines;
}

/** 저널 저하(§8 `event_persist_failed` · 버퍼 상한) — run 에서 한 번. 수만, 본문 없음. */
export function journalDegradedMessage(lost: number): string {
  return `context store: the session journal could not record ${lost} events — the next resume summary may be incomplete`;
}

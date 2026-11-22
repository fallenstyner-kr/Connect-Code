/**
 * 모델에 가는 형태 조립 — Plan 169 §5.7 · §5.9 · §5.10.
 *
 * 규칙:
 * - 기존 결과 필드는 **그대로 두고 덧붙인다**(UI 카드 · 프롬프트 · 시험이 기존 필드를 읽는다). 문자열 결과를 줄여야 하면
 *   `{ output, gate }` 로 감싼다(세 호스트가 `output` 을 문자열 결과처럼 그린다 — V-21).
 * - 모델 반환 총량(프로파일)은 **전체 JSON envelope 의 UTF-8 바이트**다. 우선순위: 종료 코드 · timedOut/aborted · 보관 상태(기존
 *   필드와 `gate.original`) → 증거 → 의도 발췌(`hits`, 통째 청크만) → head/tail. 넘치면 뒤에서부터 줄인다.
 * - 생략 표식은 세 형태의 **고정 상수**다(V-27): 복원 도구가 보일 때 / 보관했지만 도구가 안 보일 때 / 미보관.
 *
 * `reduceStructured` 는 출력 절단 훅(구조 보존 절단 — Plan 38 원래 요구, D-14 예외)도 쓴다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { headChars, tailChars } from "./selectors/common.js";
import type { EnvelopeClassification } from "./EvidenceExtractor.js";
import type { TextChunk } from "./rankChunksInMemory.js";

// ── 생략 표식(고정 상수 — V-27 이 바이트를 고정한다) ───────────────────────

/** ① 복원 도구가 이번 요청의 도구 목록에 보일 때. */
export function omittedMarkerRestorable(bytes: number, artifactId: string): string {
  return `[${bytes} bytes omitted. Full output: context_restore({"artifactId":"${artifactId}"})]`;
}
/** ② 보관했지만 복원 도구가 보이지 않을 때. */
export function omittedMarkerKept(bytes: number): string {
  return `[${bytes} bytes omitted (kept in the context store)]`;
}
/** ③ 보관하지 않았을 때 — 사유 코드. */
export function omittedMarkerNotStored(bytes: number, reasonCode: string): string {
  return `[${bytes} bytes omitted (not stored: ${reasonCode})]`;
}

/** 복원 힌트(구조화 필드 `gate.restore`). */
export function restoreHint(artifactId: string, lineEnd: number): string {
  return `context_restore({"artifactId":"${artifactId}","lineStart":1,"lineEnd":${Math.max(1, Math.min(200, lineEnd))}})`;
}

// ── 원본 서술 ────────────────────────────────────────────────────────────

export interface StoredOriginal {
  stored: true;
  artifactId: string;
  stream: string;
  bytes: number;
  lines: number;
  /** 저장본 SHA-256 의 앞 12자. */
  sha256: string;
  generation: number;
  redacted?: true;
  truncatedRaw?: true;
}

export interface UnstoredOriginal {
  stored: false;
  /** 사람이 읽는 사유(`context store unavailable` · `sensitive path` …). */
  reason: string;
  /** 생략 표식에 싣는 사유 코드. */
  code: string;
  truncatedRaw?: true;
}

export type OriginalInfo = StoredOriginal | UnstoredOriginal;

export const UNSTORED_STORE_OFF: UnstoredOriginal = Object.freeze({ stored: false, reason: "context store unavailable", code: "context-store-unavailable" }) as UnstoredOriginal;
export const UNSTORED_SENSITIVE: UnstoredOriginal = Object.freeze({ stored: false, reason: "sensitive path", code: "sensitive-path" }) as UnstoredOriginal;
export const UNSTORED_QUOTA: UnstoredOriginal = Object.freeze({ stored: false, reason: "context store quota exceeded", code: "quota-exceeded" }) as UnstoredOriginal;
export const UNSTORED_FAILED: UnstoredOriginal = Object.freeze({ stored: false, reason: "context store write failed", code: "store-failed" }) as UnstoredOriginal;

/** envelope 에 싣는 모양 — 미보관이면 `stored` · `reason` 만(§5.7). */
export function originalForEnvelope(original: OriginalInfo): Record<string, unknown> {
  if (!original.stored) return { stored: false, reason: original.reason, ...(original.truncatedRaw ? { truncatedRaw: true } : {}) };
  return {
    artifactId: original.artifactId,
    stream: original.stream,
    bytes: original.bytes,
    lines: original.lines,
    sha256: original.sha256,
    generation: original.generation,
    stored: true,
    ...(original.redacted ? { redacted: true } : {}),
    ...(original.truncatedRaw ? { truncatedRaw: true } : {}),
  };
}

// ── 바이트 단위 자르기 ───────────────────────────────────────────────────

export function utf8Bytes(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

export function jsonBytes(value: unknown): number {
  let text: string | undefined;
  try {
    text = JSON.stringify(value);
  } catch {
    text = String(value);
  }
  return utf8Bytes(text ?? "");
}

function codePointBytes(code: number): number {
  return code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
}

/** 앞에서 UTF-8 `maxBytes` 이하 — 코드포인트 경계. */
export function utf8Head(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  let bytes = 0;
  let index = 0;
  while (index < text.length) {
    const code = text.codePointAt(index)!;
    const size = codePointBytes(code);
    if (bytes + size > maxBytes) break;
    bytes += size;
    index += code > 0xffff ? 2 : 1;
  }
  return text.slice(0, index);
}

/** 뒤에서 UTF-8 `maxBytes` 이하 — 코드포인트 경계. */
export function utf8Tail(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  let bytes = 0;
  let index = text.length;
  while (index > 0) {
    let start = index - 1;
    const low = text.charCodeAt(start);
    if (low >= 0xdc00 && low <= 0xdfff && start > 0) {
      const high = text.charCodeAt(start - 1);
      if (high >= 0xd800 && high <= 0xdbff) start -= 1;
    }
    const size = codePointBytes(text.codePointAt(start)!);
    if (bytes + size > maxBytes) break;
    bytes += size;
    index = start;
  }
  return text.slice(index);
}

export function countLines(text: string): number {
  if (!text) return 0;
  let count = 1;
  for (let i = 0; i < text.length; i += 1) if (text.charCodeAt(i) === 10) count += 1;
  return text.endsWith("\n") ? count - 1 : count;
}

// ── 보호 도구(출력 절단 훅 · 게이트 공용) ──────────────────────────────────

/**
 * 절단 훅의 보호 목록 판정 — 이름 그대로 또는 `_` 로 끝나는 항목은 접두(`session_` · `excel_` …), `worker_task` 도 접두. 게이트도 같은 판정으로
 * 이 도구들의 내용을 줄이지 않는다(Plan 169 리뷰 H-3 — `todo_write` 40항목이 25항목으로 잘렸다).
 */
export function isProtectedToolName(toolName: string, protectedTools: readonly string[]): boolean {
  for (const entry of protectedTools) {
    if (entry === toolName) return true;
    if (entry.endsWith("_") && toolName.startsWith(entry)) return true;
    if ((entry === "session_" || entry === "worker_task") && toolName.startsWith(entry)) return true;
  }
  return false;
}

// ── 구조 보존 축소(출력 절단 훅 · 일반 결과) ──────────────────────────────

function shrinkValue(value: unknown, stringCap: number, arrayCap: number, depth: number): unknown {
  if (typeof value === "string") {
    if (value.length <= stringCap) return value;
    const omitted = value.length - stringCap;
    const head = headChars(value, Math.floor(stringCap * 0.4));
    const tail = tailChars(value, stringCap - head.length);
    return `${head}\n…[${omitted} chars omitted]…\n${tail}`;
  }
  if (!value || typeof value !== "object") return value;
  // 깊이 상한 너머의 컨테이너는 그대로 두지 않는다(리뷰 M-1 — 25단 중첩의 200 KB 문자열이 그대로 갔다).
  if (depth > 20) return "[nested value omitted]";
  if (Array.isArray(value)) {
    const kept = value.slice(0, arrayCap).map((item) => shrinkValue(item, stringCap, arrayCap, depth + 1));
    if (value.length > arrayCap) kept.push(`[${value.length - arrayCap} more items omitted]`);
    return kept;
  }
  // 키가 아주 많은 객체도 앞 키만(리뷰 M-1 — 키 2만 개 객체가 상한을 넘은 채 갔다). 생략 수는 표지 키 하나로.
  const out: Record<string, unknown> = {};
  const entries = Object.entries(value as Record<string, unknown>);
  for (const [key, item] of entries.slice(0, arrayCap)) out[key] = shrinkValue(item, stringCap, arrayCap, depth + 1);
  if (entries.length > arrayCap) out["…"] = `[${entries.length - arrayCap} more keys omitted]`;
  return out;
}

/** 구조 보존으로 끝내 맞추지 못했을 때의 마지막 물러섬 — 직렬화 머리 + 표지 문자열(예전 절단 훅과 같은 형태지만 상한 안). */
function serializedHeadFallback(value: unknown, limit: number, measure: (candidate: unknown) => number): string {
  let serialized: string;
  try {
    serialized = JSON.stringify(value) ?? String(value);
  } catch {
    serialized = String(value);
  }
  let keep = Math.max(0, limit - 120);
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const candidate = `${headChars(serialized, keep)}…[output truncated: ${serialized.length} chars serialized]`;
    if (measure(candidate) <= limit || keep === 0) return candidate;
    keep = Math.floor(keep / 2);
  }
  return `[output truncated: ${serialized.length} chars serialized]`;
}

/**
 * JSON 형태를 유지한 채 `measure(value) ≤ limit` 이 되도록 문자열 필드는 앞+뒤로, 긴 배열 · 키가 많은 객체는 앞 원소 · 앞 키 + 생략 표시로
 * 줄인다. 단계마다 상한을 반으로 줄인다(최대 14회). 끝까지 못 맞추면 직렬화 머리 + 표지 문자열로 물러선다(리뷰 M-1 — 상한은 언제나 지킨다).
 */
export function reduceStructured(value: unknown, limit: number, measure: (candidate: unknown) => number): { value: unknown; reduced: boolean } {
  if (measure(value) <= limit) return { value, reduced: false };
  let stringCap = Math.max(256, Math.floor(limit / 2));
  let arrayCap = 200;
  for (let attempt = 0; attempt < 14; attempt += 1) {
    const candidate = shrinkValue(value, stringCap, arrayCap, 0);
    if (measure(candidate) <= limit) return { value: candidate, reduced: true };
    if (stringCap <= 32 && arrayCap <= 3) break;
    stringCap = Math.max(32, Math.floor(stringCap / 2));
    arrayCap = Math.max(3, Math.floor(arrayCap / 2));
  }
  return { value: serializedHeadFallback(value, limit, measure), reduced: true };
}

// ── envelope ──────────────────────────────────────────────────────────────

/** 전체 원문에서 다시 만들 문자열 필드 하나(bash `stdout` · `stderr`, 문자열 결과의 `output`). */
export interface EnvelopeStream {
  field: string;
  /** 디코딩된 전체 원문(모델 전달본 — redaction 하지 않는다, §6.2). */
  text: string;
  original: OriginalInfo;
}

export interface EnvelopeInput {
  /** 도구가 돌려준 결과(기존 필드). */
  base: unknown;
  ok: boolean;
  /** inline 상한을 넘어 줄이는가. */
  reduce: boolean;
  streams: EnvelopeStream[];
  classification: EnvelopeClassification;
  evidence: string[];
  hits: TextChunk[];
  terms: string[];
  /** 대표 원본(`gate.original`). */
  original?: OriginalInfo;
  /** 그 밖의 보관 원본(bash stderr 등). */
  others?: OriginalInfo[];
  /** 복원 도구가 이번 요청에 보이는가. */
  restoreVisible: boolean;
  /** 모델 반환 총량(UTF-8 바이트, 전체 envelope). */
  budgetBytes: number;
  /**
   * 분석 창 표시(Plan 169 재검토 N-1) — 분류 · 증거가 원본의 앞 · 뒤와 가운데 문제 줄만 봤을 때. `gate.analysis` 로 그대로 싣는다(구조화
   * 필드). 작은 출력에는 없다.
   */
  analysis?: { headBytes: number; tailBytes: number; skippedBytes: number; middleScanned: boolean; middleExcerptCapped?: true };
}

export interface EnvelopeOutput {
  content: unknown;
  returnedBytes: number;
}

function markerFor(stream: EnvelopeStream, omittedBytes: number, restoreVisible: boolean): string {
  const original = stream.original;
  if (original.stored) return restoreVisible ? omittedMarkerRestorable(omittedBytes, original.artifactId) : omittedMarkerKept(omittedBytes);
  return omittedMarkerNotStored(omittedBytes, original.code);
}

/** 한 스트림을 `allocBytes` 안의 앞 + 표식 + 뒤로. 다 들어가면 원문 그대로. */
function shapeStream(stream: EnvelopeStream, allocBytes: number, restoreVisible: boolean): string {
  const total = utf8Bytes(stream.text);
  if (total <= allocBytes) return stream.text;
  const probe = markerFor(stream, total, restoreVisible);
  const room = Math.max(0, allocBytes - utf8Bytes(probe) - 2);
  const head = utf8Head(stream.text, Math.floor(room * 0.4));
  const tail = utf8Tail(stream.text, room - utf8Bytes(head));
  const omitted = total - utf8Bytes(head) - utf8Bytes(tail);
  return `${head}\n${markerFor(stream, omitted, restoreVisible)}\n${tail}`;
}

/** 실패한 작은 출력: 결과는 그대로, `gate` 에 분류와 증거만(§5.7). 문자열 결과는 감싸지 않는다. */
function smallFailure(input: EnvelopeInput): unknown {
  if (input.evidence.length === 0 || !input.base || typeof input.base !== "object" || Array.isArray(input.base)) return input.base;
  return { ...(input.base as Record<string, unknown>), gate: { classification: input.classification, evidence: input.evidence } };
}

export function buildEnvelope(input: EnvelopeInput): EnvelopeOutput {
  if (!input.reduce) {
    const content = input.ok ? input.base : smallFailure(input);
    return { content, returnedBytes: jsonBytes(content) };
  }
  const stringResult = typeof input.base === "string";
  const baseRecord: Record<string, unknown> = stringResult
    ? { output: "" }
    : input.base && typeof input.base === "object" && !Array.isArray(input.base)
      ? { ...(input.base as Record<string, unknown>) }
      : { output: input.base };
  for (const stream of input.streams) baseRecord[stream.field] = "";
  const gate: Record<string, unknown> = { classification: input.classification, evidence: [...input.evidence] };
  if (input.original) gate.original = originalForEnvelope(input.original);
  if (input.others && input.others.length > 0) gate.others = input.others.map(originalForEnvelope);
  if (input.original?.stored && input.restoreVisible) gate.restore = restoreHint(input.original.artifactId, input.original.lines);
  if (input.analysis) gate.analysis = { ...input.analysis };
  const assemble = (): Record<string, unknown> => ({ ...baseRecord, gate });
  // 스트림이 없는 일반 객체는 본문을 나중에 구조 보존 축소로 맞춘다 — gate 는 예산의 절반 안에서 먼저 정한다.
  const generic = input.streams.length === 0 && !stringResult;
  const fitAssemble = generic ? (): Record<string, unknown> => ({ gate }) : assemble;
  /*
   * 재검토 N-2: 스트림 필드는 고정 부분을 맞춘 뒤 채우는데, 다 비워도 생략 표식은 남는다 — 그 몫(스트림마다 원문과 표식 중 작은 쪽,
   * JSON 이스케이프 포함)을 먼저 떼어 둔다. 아니면 증거 · 발췌가 예산을 채운 뒤 표식이 붙어 예산을 넘었다(20 MB 로그 4,054 B > 4,000).
   */
  const streamFloor = generic ? 0 : input.streams.reduce((sum, stream) => {
    const full = jsonBytes(stream.text) - 2;
    const marker = jsonBytes(`\n${markerFor(stream, utf8Bytes(stream.text), input.restoreVisible)}\n`) - 2;
    return sum + Math.max(0, Math.min(full, marker));
  }, 0);
  const fitBudget = generic ? Math.floor(input.budgetBytes / 2) : Math.max(0, input.budgetBytes - streamFloor);
  // 고정 부분(기존 필드 + gate)이 예산을 넘으면 증거를 뒤에서부터 덜어 낸다(종료 코드 · 보관 상태는 남긴다).
  trimGate(fitAssemble(), gate, fitBudget);
  // 증거 다음이 의도 발췌다 — 남은 예산에 **통째로** 들어가는 청크만 싣는다(청크를 자르지 않는다, §5.10). 구별어는 그 뒤.
  const hits: Array<{ stream?: string; lineStart: number; lineEnd: number; text: string }> = [];
  for (const hit of input.hits) {
    const entry = { ...(hit.stream ? { stream: hit.stream } : {}), lineStart: hit.lineStart, lineEnd: hit.lineEnd, text: hit.text };
    gate.hits = [...hits, entry];
    if (jsonBytes(fitAssemble()) <= fitBudget) hits.push(entry);
  }
  if (hits.length > 0) gate.hits = hits;
  else delete gate.hits;
  if (input.terms.length > 0) {
    gate.terms = [...input.terms];
    if (jsonBytes(fitAssemble()) > fitBudget) delete gate.terms;
  }

  if (generic) {
    const fixed = jsonBytes({ gate });
    const reduced = reduceStructured(input.base, Math.max(256, input.budgetBytes - fixed), jsonBytes);
    const content = reduced.value && typeof reduced.value === "object" && !Array.isArray(reduced.value)
      ? { ...(reduced.value as Record<string, unknown>), gate }
      : { output: reduced.value, gate };
    return { content, returnedBytes: jsonBytes(content) };
  }

  const fixedBytes = jsonBytes(assemble());
  let remaining = Math.max(0, input.budgetBytes - fixedBytes);
  const weights = streamWeights(input.streams, input.ok);
  let content = assemble();
  for (let attempt = 0; attempt < 10; attempt += 1) {
    input.streams.forEach((stream, index) => {
      baseRecord[stream.field] = shapeStream(stream, Math.floor(remaining * weights[index]!), input.restoreVisible);
    });
    content = assemble();
    const over = jsonBytes(content) - input.budgetBytes;
    if (over <= 0) break;
    remaining = Math.max(0, remaining - Math.max(over, Math.floor(remaining * 0.15)));
  }
  return { content, returnedBytes: jsonBytes(content) };
}

function streamWeights(streams: readonly EnvelopeStream[], ok: boolean): number[] {
  if (streams.length <= 1) return streams.map(() => 1);
  const stderrWeight = ok ? 0.2 : 0.4;
  const stderrCount = streams.filter((stream) => stream.field === "stderr").length;
  const otherCount = streams.length - stderrCount;
  return streams.map((stream) => stream.field === "stderr"
    ? stderrWeight / Math.max(1, stderrCount)
    : (stderrCount > 0 ? 1 - stderrWeight : 1) / Math.max(1, otherCount));
}

/** 예산을 넘는 고정 부분 — `hits` 전부 → `terms` → 증거(뒤에서부터, 최소 1줄)를 덜어 내고 덜어 낸 증거 수를 남긴다. */
function trimGate(content: Record<string, unknown>, gate: Record<string, unknown>, budget: number): void {
  const fits = (): boolean => jsonBytes(content) <= budget;
  if (fits()) return;
  if (Array.isArray(gate.hits)) {
    const hits = gate.hits as unknown[];
    while (hits.length > 0 && !fits()) hits.pop();
    if (hits.length === 0) delete gate.hits;
  }
  if (fits()) return;
  delete gate.terms;
  if (fits()) return;
  const evidence = gate.evidence as string[];
  let removed = 0;
  while (evidence.length > 1 && !fits()) {
    evidence.pop();
    removed += 1;
    gate.evidenceOmitted = removed;
  }
}

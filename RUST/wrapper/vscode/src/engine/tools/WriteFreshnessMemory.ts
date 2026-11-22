/**
 * 쓰기 신선도 가드의 기억 — 범위 키 → (경로 → 본 시점의 내용 지문) (종합 QA 2026-10-17, 신선도 가드).
 *
 * 왜 모듈 수준인가: plan-execute 는 단계마다 새 런타임(새 `ToolExecutor`)을 만들고, 반복 예산 연장마다 새 runId 로 다시 돌며,
 * 데스크톱은 턴마다 환경을 새로 만든다. 실행기 인스턴스 안의 runId 키였던 예전 기억은 그때마다 비어, 앞에서 읽고 쓴 파일도
 * "읽지 않았다" 로 막혔다. 범위는 대화(`session:<id>`)이고, 세션이 없거나 분리 사본인 실행기는 자기 인스턴스다.
 *
 * 왜 따로 된 파일인가: 이 기억을 **잊게 하는** 쪽(압축 `ContextPreflight` · 데스크톱 되감기 · 기록 고치기)이 실행기와 다른
 * 층이다. 실행기를 import 하면 도구 구현까지 끌려와 순환이 생길 수 있어 기억만 여기 둔다.
 *
 * 대화 범위의 기억은 **세션 기록에 함께 저장한다** (2026-10-22 QA 후속, C-BUG-004). CLI · VS2022 호스트는 턴마다 새 프로세스라
 * 직전 턴에 에이전트가 만든 파일도 다음 턴에 "읽지 않았다" 로 막혔다(7/7). `FileSessionStore.save` 가 `exportWriteFreshness` 로
 * 기록에 싣고, `createRuntimeEnvironment` 가 `primeWriteFreshness` 로 프로세스마다 한 번 되살린다. 저장 형식과 안전 규칙은
 * `PersistedWriteFreshness` 머리말에 있다. 실패 예산을 쓰지 않는 차단 예산(`softBlocksByPath`)은 실행 단위라 저장하지 않는다.
 *
 * 로그 계약: 남기는 것 없음. 기억을 잃어도 결과는 "다음 write_file 이 한 번 더 막힘" 뿐이라 무해하다 — 그래서 영속 기록이 손상 ·
 * 구버전 · 다른 작업공간이면 던지지 않고 **믿지 않는다**(잃는 쪽으로 기운다).
 */
import * as path from "node:path";

const MAX_FRESHNESS_SCOPE_ENTRIES = 200;
const MAX_FRESHNESS_PATHS_PER_SCOPE = 2000;
/** 세션 파일에 싣는 경로 수 상한 — 기록은 저장마다 다시 쓰이므로 최근 것만 남긴다. 넘친 것은 "한 번 더 막힘" 이 될 뿐이다. */
const MAX_PERSISTED_PATHS = 500;
const PERSISTED_VERSION = 1;
/**
 * 저장 · 되살리기는 **내용 해시** 지문만 한다 (review19 L-4). `ToolExecutor.fileFingerprint` 는 1MiB 를 넘는 파일에 `stat:크기:시각` 을
 * 내는데, 그것은 프로세스 사이에서 내용을 증명하지 못한다(같은 크기 · 시각으로 바뀐 파일, 시각을 되돌린 복사). 큰 파일은 다음
 * 프로세스에서 한 번 막힐 뿐이다 — 그 비용을 받아들인다.
 */
const PERSISTED_FINGERPRINT_SHAPE = /^sha256:[0-9a-f]{64}$/;

/** 오래 사는 프로세스(데스크톱)에서 대화 수만큼 쌓이는 장부의 상한 (review19 L-5). 가장 먼저 넣은 것부터 버린다. */
function capInsertionOrder<K>(collection: Set<K> | Map<K, unknown>, max: number): void {
  while (collection.size > max) {
    const oldest = collection.keys().next().value as K | undefined;
    if (oldest === undefined) break;
    collection.delete(oldest);
  }
}

/**
 * 경로 하나의 기억 — 본 시점의 지문과, 그 파일을 **이 대화가 만들었는지** (종합 QA 2026-10-17, 1.6.48 회귀 — 압축 뒤 연속 거절).
 *
 * `created` 는 압축이 무엇을 남길지 가른다(`forgetWriteFreshness` 의 `keepCreated`). 첫 write_file 직전에 디스크에 없던 경로를
 * 그 write_file 이 만들었을 때만 선다 — 그 파일의 내용은 처음부터 모델의 산출물이다. 이미 있던 파일은 고쳤어도(edit · patch ·
 * 통째 쓰기) 서지 않는다: 모델이 본 것은 그 파일의 일부일 수 있고, 압축 뒤 남은 기억으로 통째 쓰기를 통과시키면 파일이 잘린다
 * (독립 검토 HIGH, P1 — 3,000줄 파일의 5줄만 읽고 한 줄 고친 뒤 압축, 3줄 본문 write_file 이 경고 없이 통과했다).
 */
export interface SeenFingerprint {
  fingerprint: string;
  created: boolean;
}

const fingerprintsByScope = new Map<string, Map<string, SeenFingerprint>>();

export function sessionFreshnessScope(sessionId: string): string {
  return `session:${sessionId}`;
}

/** 범위의 기억 — 없으면 만든다. 쓰면 최근 순서로 옮겨, 상한을 넘으면 가장 오래 안 쓴 범위부터 버린다. */
export function seenFingerprintsFor(scope: string): Map<string, SeenFingerprint> {
  let seen = fingerprintsByScope.get(scope);
  if (seen) fingerprintsByScope.delete(scope);
  else seen = new Map<string, SeenFingerprint>();
  fingerprintsByScope.set(scope, seen);
  /*
   * 되살림 표시도 사용 순서를 따른다 (rv20-2). 표시는 넣은 순서로만 줄 서 있어서, 쓰고 있는 대화도 다른 대화 200개가 되살아나면
   * 가장 오래된 것으로 밀려 그 기억과 영속 기록까지 지워졌다(표시 축출이 기억도 지운다 — L-5).
   */
  if (primedScopes.has(scope)) {
    primedScopes.delete(scope);
    primedScopes.add(scope);
  }
  while (fingerprintsByScope.size > MAX_FRESHNESS_SCOPE_ENTRIES) {
    const oldest = fingerprintsByScope.keys().next().value;
    if (oldest === undefined) break;
    fingerprintsByScope.delete(oldest);
    // 기억을 버린 범위의 압축 표시도 버린다 — 문구 선택용이라 잃어도 "읽지 않았다" 로 돌아갈 뿐이다 (review19 L-5).
    compactionForgottenByScope.delete(oldest);
  }
  return seen;
}

/**
 * 경로 하나의 지문을 최근 순서로 넣고, 범위당 상한을 넘으면 가장 오래된 경로부터 버린다.
 *
 * `created` 를 세우는 것은 호출자다(만든 write_file · 만든 파일의 이어 쓰기 · 그것을 옮긴 move_path). 그 밖의 기록(읽기 · 차단
 * 경고)은 **같은 지문**의 "만든 것" 을 덮지 않는다 — 만든 뒤 확인차 읽은 파일은 여전히 이 대화의 산출물이다. 지문이 다르면
 * (그 사이 다른 손이 바꿨다) 더는 산출물이 아니다.
 */
export function rememberFingerprint(seen: Map<string, SeenFingerprint>, key: string, fingerprint: string, created = false): void {
  const previous = seen.get(key);
  const keepsCreated = !created && previous?.created === true && previous.fingerprint === fingerprint;
  seen.delete(key);
  seen.set(key, { fingerprint, created: created || keepsCreated });
  while (seen.size > MAX_FRESHNESS_PATHS_PER_SCOPE) {
    const oldest = seen.keys().next().value;
    if (oldest === undefined) break;
    seen.delete(oldest);
  }
}

/**
 * 이 대화가 본 것을 잊는다 (독립 검토 MEDIUM-1).
 *
 * 기억은 "모델이 그 내용을 맥락에 갖고 있다" 는 근거다. 압축 · 되감기 · 기록 고치기는 같은 id 를 둔 채 그 맥락을 지운다 —
 * 기억만 남으면 다음 실행의 "기억으로 통째 다시 쓰기" 가 조용히 통과한다. 잊으면 다음 쓰기가 한 번 막힐 뿐이다.
 *
 * `keepCreated` (압축만 쓴다 — 종합 QA 2026-10-17, 1.6.48 회귀): 이 대화가 **만든** 파일만 남기고 나머지(읽은 것 · 이미 있던
 * 파일을 고친 것)는 잊는다. 통째로 잊자 긴 단계 런에서 압축 직후 자기가 방금 만든 파일 넷이 차례로 "읽지 않았다" 로 막혀 단계가
 * 멈췄다(1.6.47 은 0건). 고친 파일까지 남기면 일부만 본 사용자 파일의 통째 덮어쓰기가 통과한다(검토 HIGH) — 그런 파일은 압축 뒤
 * 한 번 막히고, 그 거절은 실패 예산을 쓰지 않는다. 남긴 기억도 지문으로 비교되므로 만든 뒤 다른 손이 바꾼 파일은 "바뀌었다" 로
 * 막힌다. 되감기 · 기록 고치기는 만든 사실 자체가 기록에서 사라질 수 있으므로 지금처럼 전부 잊는다(옵션 없이 부른다).
 */
export function forgetWriteFreshness(sessionId: string, options: { keepCreated?: boolean } = {}): void {
  const scope = sessionFreshnessScope(sessionId);
  /*
   * 이 프로세스가 아직 영속 기록을 되살리지 않았다면 잊을 것을 **적어 둔다** (2026-10-22 QA 후속, C-BUG-004). 되살릴 때(`prime`)와
   * 저장할 때(`export`) 그 기록에 같은 잊기를 적용한다 — 안 그러면 압축 · 되감기가 지운 "본 것" 이 다음 프로세스에서 되살아난다.
   */
  if (!primedScopes.has(scope)) {
    const pending = !options.keepCreated || pendingForgetByScope.get(scope) === "all" ? "all" : "created";
    pendingForgetByScope.delete(scope);
    pendingForgetByScope.set(scope, pending);
    // 상한 (review19 L-5). 버린 것은 되살릴 때의 기록 길이 검사(되감기)와 되감기의 `delete writeFreshness`(L-3)가 대신 막는다.
    capInsertionOrder(pendingForgetByScope, MAX_FRESHNESS_SCOPE_ENTRIES);
  }
  const seen = fingerprintsByScope.get(scope);
  if (!seen) return;
  if (!options.keepCreated) {
    fingerprintsByScope.delete(scope);
    compactionForgottenByScope.delete(scope);
    return;
  }
  const forgotten = compactionForgottenByScope.get(scope) ?? new Set<string>();
  for (const [key, entry] of seen) {
    if (entry.created) continue;
    seen.delete(key);
    forgotten.add(key);
  }
  while (forgotten.size > MAX_FRESHNESS_PATHS_PER_SCOPE) {
    const oldest = forgotten.values().next().value;
    if (oldest === undefined) break;
    forgotten.delete(oldest);
  }
  compactionForgottenByScope.delete(scope);
  compactionForgottenByScope.set(scope, forgotten);
  capInsertionOrder(compactionForgottenByScope, MAX_FRESHNESS_SCOPE_ENTRIES);
  if (seen.size === 0) fingerprintsByScope.delete(scope);
}

/** 장부의 크기 — 진단과 시험용 (review19 L-5). */
export function writeFreshnessBookkeepingSizes(): { scopes: number; primed: number; pendingForget: number; compactionForgotten: number } {
  return {
    scopes: fingerprintsByScope.size,
    primed: primedScopes.size,
    pendingForget: pendingForgetByScope.size,
    compactionForgotten: compactionForgottenByScope.size,
  };
}

/**
 * 압축(`keepCreated`)이 "본 것" 에서 지운 경로 — 거절 문구를 사실대로 고르는 데만 쓴다 (2026-10-22 QA 후속, V-BUG-011).
 * 차단 여부는 바꾸지 않는다: 읽기만 한 기존 파일을 압축 뒤 통째로 덮는 쓰기는 여전히 한 번 막는다(독립 검토 HIGH 설계). 저장하지 않는다.
 */
const compactionForgottenByScope = new Map<string, Set<string>>();

export function wasForgottenByCompaction(scope: string, key: string): boolean {
  return compactionForgottenByScope.get(scope)?.has(key) === true;
}

/** 이 프로세스에서 영속 기록을 되살렸거나(또는 되살릴 것이 없음을 확인했거나) 기억이 그것을 대신하게 된 대화 범위. */
const primedScopes = new Set<string>();
/** 되살리기 전에 들어온 잊기 — "all"(되감기 · 기록 고치기) 이 "created"(압축)보다 강하다. */
const pendingForgetByScope = new Map<string, "all" | "created">();

/**
 * 세션 기록에 싣는 신선도 기억 (2026-10-22 QA 후속, C-BUG-004).
 *
 *   v        형식 판. 모르는 판은 믿지 않는다.
 *   root     만든 작업공간(소문자 절대 경로). 다른 작업공간으로 옮긴 기록은 믿지 않는다 — 같은 상대 경로가 다른 파일이다.
 *   messages 저장 때의 기록 길이. 다음에 되살릴 때 기록이 이보다 짧으면 이 저장을 거치지 않은 되감기(`updateById`)가 있었다는 뜻 —
 *            그 구간의 read_file 결과는 모델의 맥락에 없으므로 전부 잊는다(압축은 `save` 를 거치며 이 값을 함께 줄인다).
 *   entries  { p: 작업공간 기준 상대 경로(소문자 · '/'), f: 지문, c?: 이 대화가 만든 파일 }. 최근 `MAX_PERSISTED_PATHS` 개.
 *
 * 안전 불변식은 그대로다: 되살린 기억도 **지금 디스크의 지문과 같을 때만** 쓰기를 통과시킨다(`ToolExecutor.checkWriteFreshness`).
 */
export interface PersistedWriteFreshness {
  v: number;
  root: string;
  messages: number;
  entries: Array<{ p: string; f: string; c?: true }>;
}

interface SessionLike {
  id: string;
  workspaceRoot: string;
  messages: readonly unknown[];
  writeFreshness?: unknown;
}

function normalizedRoot(workspaceRoot: string): string {
  return path.resolve(workspaceRoot).toLowerCase();
}

/** 상대 경로 → 기억의 키(소문자 절대 경로). 작업공간 밖이거나 모양이 이상하면 undefined. */
function keyFromRelative(root: string, relative: unknown): string | undefined {
  if (typeof relative !== "string" || relative.length === 0 || relative.length > 1024 || relative.includes("\0")) return undefined;
  if (path.isAbsolute(relative) || /^[a-z]:/i.test(relative)) return undefined;
  const key = path.resolve(root, relative).toLowerCase();
  return key.startsWith(root.endsWith(path.sep) ? root : root + path.sep) ? key : undefined;
}

function relativeFromKey(root: string, key: string): string | undefined {
  const relative = path.relative(root, key);
  if (!relative || relative.startsWith("..") || path.isAbsolute(relative)) return undefined;
  return relative.split(path.sep).join("/");
}

/** 기록의 신선도 항목을 읽는다 — 믿을 수 없으면 빈 목록. */
function readPersisted(session: SessionLike): Array<{ key: string; fingerprint: string; created: boolean }> {
  // 구버전 · 손으로 고친 기록은 workspaceRoot 가 없을 수 있다 — 믿을 기준이 없으면 비운다 (rv20-1).
  if (typeof session.workspaceRoot !== "string" || session.workspaceRoot.length === 0) return [];
  const raw = session.writeFreshness as Partial<PersistedWriteFreshness> | undefined;
  if (!raw || typeof raw !== "object" || raw.v !== PERSISTED_VERSION || !Array.isArray(raw.entries)) return [];
  const root = normalizedRoot(session.workspaceRoot);
  if (raw.root !== root) return [];
  if (typeof raw.messages !== "number" || session.messages.length < raw.messages) return [];
  const out: Array<{ key: string; fingerprint: string; created: boolean }> = [];
  for (const entry of raw.entries.slice(-MAX_PERSISTED_PATHS)) {
    if (!entry || typeof entry !== "object") continue;
    const key = keyFromRelative(root, (entry as { p?: unknown }).p);
    const fingerprint = (entry as { f?: unknown }).f;
    if (!key || typeof fingerprint !== "string" || !PERSISTED_FINGERPRINT_SHAPE.test(fingerprint)) continue;
    out.push({ key, fingerprint, created: (entry as { c?: unknown }).c === true });
  }
  return out;
}

/**
 * 세션 기록의 신선도 기억을 이 프로세스의 기억으로 되살린다 — 대화 범위마다 한 번 (2026-10-22 QA 후속, C-BUG-004).
 * 이미 이 프로세스에 기억이 있으면 그것이 더 새것이므로 빈 자리만 채운다. 되살리기 전에 들어온 잊기를 먼저 적용한다.
 */
export function primeWriteFreshness(session: SessionLike): void {
  const scope = sessionFreshnessScope(session.id);
  if (primedScopes.has(scope)) return;
  primedScopes.add(scope);
  /*
   * 상한 (review19 L-5). 표시를 버린 범위는 기억과 압축 표시도 함께 버린다 — 표시 없이 기억만 남으면 다음 prime 이 그 위에 옛 기록을
   * 덧입힌다. 버린 범위의 다음 저장은 세션 기록에 있던 것을 그대로 쓰고(그 기록은 마지막 저장 때의 기억이다), 되감기는 기록 길이
   * 검사와 L-3 이 막는다.
   */
  while (primedScopes.size > MAX_FRESHNESS_SCOPE_ENTRIES) {
    const oldest = primedScopes.values().next().value;
    if (oldest === undefined) break;
    primedScopes.delete(oldest);
    fingerprintsByScope.delete(oldest);
    compactionForgottenByScope.delete(oldest);
  }
  const pending = pendingForgetByScope.get(scope);
  pendingForgetByScope.delete(scope);
  if (pending === "all") return;
  const entries = readPersisted(session).filter((entry) => pending !== "created" || entry.created);
  if (entries.length === 0) return;
  const seen = seenFingerprintsFor(scope);
  const existing = new Map(seen);
  seen.clear();
  for (const entry of entries) if (!existing.has(entry.key)) rememberFingerprint(seen, entry.key, entry.fingerprint, entry.created);
  for (const [key, value] of existing) rememberFingerprint(seen, key, value.fingerprint, value.created);
}

/**
 * 세션 기록에 실을 신선도 기억 — `FileSessionStore.save` 가 부른다. 없으면 undefined(필드를 지운다).
 * 이 프로세스가 되살린 범위면 지금 기억을, 아니면 기록에 있던 것에 되살리기 전 잊기를 적용해 돌려준다.
 */
export function exportWriteFreshness(session: SessionLike): PersistedWriteFreshness | undefined {
  /*
   * workspaceRoot 가 문자열이 아닌 기록에서 `path.resolve` 가 던져 `FileSessionStore.save` 자체가 실패했다(HEAD 대비 퇴행, rv20-1) —
   * `looksLikeSessionRecord` 는 id · messages 만 본다. 기준이 없으면 신선도 기록을 싣지 않는다(잃는 쪽).
   */
  if (typeof session.workspaceRoot !== "string" || session.workspaceRoot.length === 0) return undefined;
  const scope = sessionFreshnessScope(session.id);
  const root = normalizedRoot(session.workspaceRoot);
  let entries: Array<{ key: string; fingerprint: string; created: boolean }>;
  // 되살리지 않았어도 이 프로세스가 기억을 갖고 있으면(되살리기 없이 만든 실행기) 그것이 더 새것이다 — 잃는 쪽으로 기운다.
  if (primedScopes.has(scope) || fingerprintsByScope.has(scope)) {
    const seen = fingerprintsByScope.get(scope);
    entries = seen ? [...seen].map(([key, value]) => ({ key, fingerprint: value.fingerprint, created: value.created })) : [];
  } else {
    const pending = pendingForgetByScope.get(scope);
    entries = pending === "all" ? [] : readPersisted(session).filter((entry) => pending !== "created" || entry.created);
  }
  const persisted: PersistedWriteFreshness["entries"] = [];
  for (const entry of entries.slice(-MAX_PERSISTED_PATHS)) {
    const relative = relativeFromKey(root, entry.key);
    if (relative === undefined || !PERSISTED_FINGERPRINT_SHAPE.test(entry.fingerprint)) continue;
    persisted.push({ p: relative, f: entry.fingerprint, ...(entry.created ? { c: true as const } : {}) });
  }
  return persisted.length > 0 ? { v: PERSISTED_VERSION, root, messages: session.messages.length, entries: persisted } : undefined;
}

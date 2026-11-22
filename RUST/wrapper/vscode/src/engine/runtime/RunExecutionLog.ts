/**
 * 한 번의 실행에 붙는 실행 로그 sink (GUI_Plan 46 S4, D-13).
 *
 * ## 로그 계약 (이 모듈을 쓰는 호스트에 적용)
 *
 * - **설정이 꺼져 있으면 store를 만들지 않는다.** 파일도, 디렉터리도 생기지 않는다.
 *   R3("온오프 하여 저장하거나 안하게")이 조건문 하나가 아니라 **객체의 존재 여부**로
 *   표현되는 것이 중요하다 — 나중에 조건을 빠뜨린 쓰기 경로가 생길 수 없다.
 * - **실패는 호출자에게 전파되지 않는다.** 로그 기록이 실행을 실패시키면 그것이 결함이다.
 * - **런 시작 시점의 설정 스냅숏을 쓴다.** 런 도중 설정을 바꿔 파일이 중간에 끊기면
 *   "여기서 문제가 생겼다"와 "여기서 껐다"를 구분할 수 없다(GUI_Plan 46 §3.3).
 *
 * ## 왜 호스트마다 만들지 않는가
 *
 * CLI·VSIX·데스크톱이 각자 `new ExecutionLogStore(...)`를 조립하고 있었고, 그 결과 데스크톱은
 * 조립 자체를 빠뜨려 GUI 실행이 아무 로그도 남기지 않았다(G1). 조립을 한 곳에 두면 새 호스트가
 * 생겨도 같은 게이트·같은 레벨·같은 실패 처리를 얻는다.
 */

import type { ConnectSettings } from "../../config/schema.js";
import {
  ExecutionLogStore,
  resolveLogsDir,
  type ExecutionLogKind,
  type ExecutionLogLevel,
} from "./ExecutionLogStore.js";

/**
 * Log directories this process has already run retention against.
 *
 * Once per process per directory, not once per run: retention is a housekeeping pass, and a CLI that
 * runs twenty prompts in one session has no reason to scan the directory twenty times. The desktop
 * agent process is long-lived, so it does the pass on its first run and not again — a machine left
 * running for days prunes at next launch, which is soon enough for a 30-day policy.
 */
const prunedDirs = new Set<string>();

/** Test seam: forget which directories were pruned so a case can drive the pass again. */
export function resetRetentionPassForTest(): void {
  prunedDirs.clear();
}

/**
 * 이 런이 시작될 때의 설정 값 (GUI_Plan 46 §3.3).
 *
 * `run-start`에 실려야 하는 이유는 "설정 파일에서 읽어야 한다"(R2)가 **읽혔는지 확인할 수 있어야**
 * 비로소 요구사항이기 때문이다. 설정 화면이 64를 보여주는 것과 그 런이 64로 돌았다는 것은 다른
 * 사실이고, 후자는 로그에 남아야만 나중에 확인할 수 있다.
 *
 * `WeakMap`인 이유: 호스트마다 이 요약을 조립하게 하면 호스트마다 빠뜨리거나 다르게 적는다 —
 * G1이 정확히 그 실패였다. 게이트가 만들고 경계 기록이 꺼내 쓴다. store가 사라지면 함께 사라진다.
 */
const configSummaries = new WeakMap<ExecutionLogStore, string>();

/** 값만. 경로도, 어떤 파일에서 왔는지도 넣지 않는다. */
function configSummary(execution: {
  level: string; retentionDays: number; maxEntryBytes: number; maxTotalMiB: number;
}): string {
  return `config level=${execution.level} retentionDays=${execution.retentionDays}`
    + ` maxEntryBytes=${execution.maxEntryBytes} maxTotalMiB=${execution.maxTotalMiB}`;
}

/**
 * 호스트가 시작할 때 한 번 도는 정리 작업.
 *
 * 순서에 이유가 있다.
 *
 *  1. **reconcile 먼저.** 죽은 런의 종료를 적는 일이고, 그 근거인 `run-start`가 아래 삭제
 *     대상에 걸릴 수 있다. 지우기 전에 읽는다.
 *  2. **retention(나이) 다음.** 오래된 것을 먼저 비우면 quota가 지울 것이 줄어든다.
 *  3. **quota(크기) 마지막.** 나이 기준으로 지운 뒤에도 남은 초과분만 처리한다.
 *
 * 전부 실패를 삼킨다. 로그 정리가 실행을 지연시키거나 실패시키지 않는다.
 */
async function housekeeping(store: ExecutionLogStore, execution: {
  retentionDays: number; maxTotalMiB: number;
}): Promise<void> {
  await store.reconcileOrphanRuns().catch(() => undefined);
  await store.pruneWithGrace(execution.retentionDays).catch(() => undefined);
  await store.enforceQuota(execution.maxTotalMiB).catch(() => undefined);
}

/**
 * 이 프로세스의 실행 로그 상태 — 진단 화면이 읽는 형태 (GUI_Plan 46 G11, D-17).
 *
 * `ExecutionLogStore.healthSnapshot()`은 **store 한 개**의 카운터이고, store는 런마다 새로
 * 만들어져 런이 끝나면 사라진다. 사용자가 진단을 여는 시점에 그 런은 이미 끝나 있으므로,
 * store를 그대로 노출하면 "방금 무슨 일이 있었나"에 답할 수 없다. 여기서 프로세스 단위로
 * 누적한다.
 */
export interface ExecutionLogRuntimeHealth {
  /**
   * 마지막으로 관찰된 설정 상태.
   *
   * `unknown`은 "이 프로세스가 아직 런을 시작한 적이 없다"이며 `disabled`와 다르다 — 껐다는
   * 사실과 아직 모른다는 사실을 같은 값으로 보고하면 사용자가 설정을 의심하게 된다.
   */
  configured: "enabled" | "disabled" | "unknown";
  /** 켜져 있을 때의 상세도. 꺼져 있으면 없다. */
  level?: ExecutionLogLevel;
  /** 로그가 켜진 채 시작된 런의 수. */
  runs: number;
  written: number;
  failed: number;
  dropped: number;
  /**
   * 실패 **코드**만 (`EACCES`, `ENOSPC` 등).
   *
   * 원문 메시지는 `EACCES: permission denied, open 'D:\Users\<이름>\...'` 형태라 계정명과
   * 절대 경로를 담는다. UI·지원 번들로 나가는 값에 그것을 실을 수 없다(§10, AGENTS.md §7).
   */
  lastErrorCode?: string;
}

/**
 * 이미 끝난 런들의 합계. 진행 중인 store는 `liveStores`에서 따로 더한다.
 */
const retired = { runs: 0, written: 0, failed: 0, dropped: 0 };
let retiredLastErrorCode: string | undefined;
let observedConfigured: "enabled" | "disabled" | "unknown" = "unknown";
let observedLevel: ExecutionLogLevel | undefined;

/**
 * 진행 중인 store들.
 *
 * 여기 있어야 런이 도는 **동안** 진단이 실패/드롭을 볼 수 있다. 사용자가 진단을 여는 시점은
 * 보통 뭔가 잘못 돌아가는 중이지 끝난 뒤가 아니다.
 */
const liveStores = new Set<ExecutionLogStore>();

/**
 * 호스트가 `releaseRunExecutionLog`을 빠뜨려도 집합이 무한히 자라지 않게 하는 상한.
 *
 * 누락은 버그지만, 그 버그의 대가가 장시간 실행되는 에이전트 프로세스의 메모리 누수여서는
 * 안 된다. 넘치면 가장 오래된 것부터 접어 넣는다(카운터는 보존된다 — 버려지지 않는다).
 */
const MAX_LIVE_STORES = 64;

/**
 * 오류 메시지에서 코드만 뽑는다.
 *
 * 앞머리의 대문자 토큰(`EACCES`, `ENOSPC`, `EPERM`…)만 취하고, 형태가 맞지 않으면 `UNKNOWN`을
 * 준다. **원문을 그대로 돌려주는 분기는 두지 않는다** — 그런 분기가 하나라도 있으면 언젠가
 * 경로가 실린 메시지가 그 분기로 들어간다.
 */
export function executionLogErrorCode(message: string | undefined): string | undefined {
  if (!message) return undefined;
  return /^([A-Z][A-Z0-9_]{2,})\b/.exec(message)?.[1] ?? "UNKNOWN";
}

/** 한 store의 카운터를 누적분에 접어 넣는다. */
function fold(store: ExecutionLogStore): void {
  const snapshot = store.healthSnapshot();
  retired.written += snapshot.written;
  retired.failed += snapshot.failed;
  retired.dropped += snapshot.dropped;
  const code = executionLogErrorCode(snapshot.lastError);
  if (code) retiredLastErrorCode = code;
}

/**
 * 런이 끝났으니 이 store의 카운터를 누적으로 옮긴다.
 *
 * `finally`에서 부른다. 두 번 불러도 안전하다 — 집합에서 실제로 제거된 경우에만 접기 때문에
 * 같은 카운터가 두 번 더해지지 않는다.
 */
export function releaseRunExecutionLog(store: ExecutionLogStore | undefined): void {
  if (!store) return;
  if (!liveStores.delete(store)) return;
  fold(store);
}

/**
 * 진단 화면이 읽는 누적 상태.
 *
 * 이 함수는 **로그를 쓰지 않는다.** 실패한 store에 실패를 기록하면 또 실패하거나, 성공해서
 * 문제를 성공처럼 보이게 만든다(§29 G11 규칙, AGENTS.md §8.3.6).
 */
export function executionLogRuntimeHealth(): ExecutionLogRuntimeHealth {
  const total = { ...retired };
  let lastErrorCode = retiredLastErrorCode;
  for (const store of liveStores) {
    const snapshot = store.healthSnapshot();
    total.written += snapshot.written;
    total.failed += snapshot.failed;
    total.dropped += snapshot.dropped;
    const code = executionLogErrorCode(snapshot.lastError);
    if (code) lastErrorCode = code;
  }
  return {
    configured: observedConfigured,
    level: observedConfigured === "enabled" ? observedLevel : undefined,
    runs: total.runs,
    written: total.written,
    failed: total.failed,
    dropped: total.dropped,
    lastErrorCode,
  };
}

/** Test seam: 누적 카운터를 비운다. */
export function resetExecutionLogHealthForTest(): void {
  retired.runs = 0;
  retired.written = 0;
  retired.failed = 0;
  retired.dropped = 0;
  retiredLastErrorCode = undefined;
  observedConfigured = "unknown";
  observedLevel = undefined;
  liveStores.clear();
}

/**
 * 이 실행이 로그를 남겨야 하면 store를, 아니면 `undefined`를 준다.
 *
 * `undefined`가 반환되는 것이 정상 경로다 — 사용자가 로그를 껐다는 뜻이며, 호출부는
 * `execLog?.` 로 받아 아무것도 하지 않게 된다.
 */
export function createRunExecutionLog(settings: ConnectSettings, workspaceRoot: string): ExecutionLogStore | undefined {
  const execution = settings.logging?.execution;
  if (!execution?.enabled) {
    // 껐다는 사실 자체가 진단이 답해야 하는 질문이다 — "로그가 왜 없나"에 "꺼져 있다"로
    // 답할 수 있어야 사용자가 파일 시스템을 의심하지 않는다.
    observedConfigured = "disabled";
    observedLevel = undefined;
    return undefined;
  }
  const store = new ExecutionLogStore(workspaceRoot, execution.maxEntryBytes, execution.level);
  observedConfigured = "enabled";
  observedLevel = store.logLevel;
  retired.runs += 1;
  if (liveStores.size >= MAX_LIVE_STORES) {
    const oldest = liveStores.values().next().value;
    if (oldest) {
      liveStores.delete(oldest);
      fold(oldest);
    }
  }
  liveStores.add(store);
  /*
   * 보존 정책 적용 (GUI_Plan 46 S10-C).
   *
   * `retentionDays`는 설정 화면에 보이는 값이었지만 자동 호출자가 없어 **한 번도 적용된 적이
   * 없었다** — 실측: 7일 기본값으로 59일치 47파일이 남아 있었다. 여기서 처음으로 적용된다.
   *
   * `pruneWithGrace`이므로 첫 계산은 아무것도 지우지 않고 계획만 남긴다. fire-and-forget이며
   * 실패를 삼킨다 — 로그 정리가 실행을 지연시키거나 실패시키지 않는다.
   */
  configSummaries.set(store, configSummary(execution));
  const dir = resolveLogsDir(workspaceRoot);
  if (!prunedDirs.has(dir)) {
    prunedDirs.add(dir);
    void housekeeping(store, execution).catch(() => undefined);
  } else {
    /*
     * quota만 매 런 확인한다 (GUI_Plan 46 §8.4).
     *
     * reconcile과 retention은 프로세스당 한 번이면 충분하다 — 죽은 런은 시작 시점에 이미
     * 죽어 있었고, 나이는 하루 단위로 변한다. 크기는 다르다: 데스크톱 에이전트 프로세스는
     * 며칠씩 살아 있을 수 있고, 그동안 상한을 넘겨도 다음 재시작까지 아무도 보지 않는다.
     * 비용은 readdir 한 번과 파일당 stat이며 런 시작에 얹기에 충분히 작다.
     */
    void store.enforceQuota(execution.maxTotalMiB).catch(() => undefined);
  }
  return store;
}

/**
 * 실행의 시작/종료 경계를 남긴다.
 *
 * `ExecutionLogKind`에 `run-start`/`run-end`는 Plan 57부터 정의되어 있었지만 **기록하는
 * 호출자가 없었다**(GUI_Plan 46 G2 실측). 그래서 로그만 보고는 실행의 경계를 알 수 없었고,
 * 여러 런의 이벤트가 한 파일에서 구분 없이 이어져 보였다.
 *
 * 예외를 던지지 않는다. 종료 경계는 `finally`에서 호출되므로, 여기서 던지면 원래 오류를
 * 덮어써 진단을 더 어렵게 만든다 — 로그가 문제를 감추는 최악의 형태다.
 */
export async function recordRunBoundary(
  execLog: ExecutionLogStore | undefined,
  kind: Extract<ExecutionLogKind, "run-start" | "run-end">,
  fields: { runId: string; sessionId?: string; status?: string; summary?: string; durationMs?: number },
): Promise<void> {
  if (!execLog) return;
  try {
    /*
     * `run-start`에 이 런이 실제로 쓴 설정 값을 함께 남긴다 (GUI_Plan 46 §3.3).
     *
     * 설정 화면이 64를 보여주는 것과 **그 런이 64로 돌았다**는 것은 다른 사실이다. 뒤의 것은
     * 여기 남지 않으면 나중에 확인할 방법이 없고, "설정 파일에서 읽어야 한다"는 요구는 읽혔음을
     * 확인할 수 있을 때만 검증 가능한 요구가 된다.
     */
    const config = kind === "run-start" ? configSummaries.get(execLog) : undefined;
    const summary = config ? [fields.summary, config].filter(Boolean).join(" | ") : fields.summary;
    await execLog.record({ kind, ...fields, summary });
  } catch {
    // 기록 실패가 실행 결과를 바꾸지 않는다.
  }
}

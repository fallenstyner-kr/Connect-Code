/**
 * 주 연결의 `node:sqlite` 어댑터 — Plan 168 §5. 큰 색인 쓰기는 `IndexBatchWriter`의 고정 worker 소스가 보조 연결로 실행한다.
 *
 * - 모듈은 함수 안에서 지연 `require` 한다. 최상위 import 는 Node 20 에서 로드 자체가 실패해 엔진 전체를 죽인다(D-02 · D-03).
 * - 타입은 `node:sqlite` 의 선언을 쓰지 않고 쓰는 메서드만 담은 구조 인터페이스(`SqliteHandle`)로 좁힌다 — 런타임과 타입 정의가
 *   갈리는 지점을 이 파일 하나에 가둔다(§5.1. `src/types/node-shim.d.ts` 는 고치지 않는다).
 * - 클래스 이름은 `DatabaseSync`(현재)와 `Database`(Node 26.11 개명, 별칭 유지) 둘 다 찾는다.
 * - 오류는 `errcode` 숫자로만 분류한다. `message`·`errstr` 는 로캘 · 판에 따라 바뀌고 경로를 담을 수 있어 보지 않는다(§5.3).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 이 파일은 아무것도 기록하지 않는다. 능력 검사 결과는 `probeSqlite()` 가 돌려주고(프로세스당 1회 캐시), 호출자가
 * 상태 사건 · doctor 로 알린다. Node 22 의 ExperimentalWarning 은 Node 가 stderr 에 스스로 한 번 내며 억제하지 않는다(§5.1).
 * 실패는 무해하다: 모듈이 없거나 능력이 모자라면 `unavailable` 을 돌려줄 뿐 던지지 않는다.
 */
import { ContextStoreError, type NodeTier, type StoreAvailability, type StoreDetailCode, type StoreUnavailableReason } from "./types.js";

export type SqliteValue = null | number | bigint | string | Uint8Array;

export interface SqliteRunResult {
  changes: number | bigint;
  lastInsertRowid: number | bigint;
}

/** 이 저장소가 쓰는 statement 표면. 결과 행은 열 이름 → 값. */
export interface SqliteStatement {
  run(...params: SqliteValue[]): SqliteRunResult;
  get(...params: SqliteValue[]): Record<string, unknown> | undefined;
  all(...params: SqliteValue[]): Array<Record<string, unknown>>;
}

/** 이 저장소가 쓰는 연결 표면(§5.1 — 자체 구조 인터페이스). */
export interface SqliteHandle {
  exec(sql: string): void;
  prepare(sql: string): SqliteStatement;
  close(): void;
  readonly isTransaction: boolean;
}

type SqliteConstructor = new (location: string, options?: Record<string, unknown>) => SqliteHandle;

interface SqliteModule {
  DatabaseSync?: SqliteConstructor;
  Database?: SqliteConstructor;
  backup?: (source: SqliteHandle, target: string, options?: Record<string, unknown>) => Promise<number>;
}

/**
 * busy 대기(ms). 대기는 동기라 이벤트 루프를 막으므로 짧게 둔다 — 긴 대기는 `withStoreRetry` 가 트랜잭션 **밖에서** await 로 맡는다
 * (2차 점검 실측: `timeout` 1500 에서 루프 1,685ms 정지, §5.2).
 */
export const BUSY_TIMEOUT_MS = 100;
/** 체크포인트 뒤 WAL 파일을 줄일 크기(§5.2). */
export const JOURNAL_SIZE_LIMIT_BYTES = 8 * 1024 * 1024;
/** `withStoreRetry` 의 지연(§5.3). 첫 시도 뒤 최대 3회 다시 한다. */
export const STORE_RETRY_DELAYS_MS: readonly number[] = [50, 100, 200];
const STORE_RETRY_JITTER_MS = 25;
/** 실측 등급의 하한 — 이 PC 가 잰 판(Plan 166 §11.2). 그 아래 22.13~ 는 지원하되 미실측이다. */
const VERIFIED_NODE_MIN: readonly [number, number] = [24, 15];

function defaultLoader(): unknown {
  // 함수 안의 지연 require — 최상위로 옮기면 Node 20 에서 엔진 로드가 실패한다(이 파일 머리말).
  return require("node:sqlite");
}

let loader: () => unknown = defaultLoader;
let cachedModule: SqliteModule | undefined;
let cachedProbe: StoreAvailability | undefined;

/** 시험 전용: `node:sqlite` 로더를 바꾼다(V-02 · V-03). 인자 없이 부르면 원래 로더로 돌아간다. 캐시를 함께 비운다. */
export function setSqliteLoaderForTests(next?: () => unknown): void {
  loader = next ?? defaultLoader;
  cachedModule = undefined;
  cachedProbe = undefined;
}

function loadModule(): SqliteModule | undefined {
  if (cachedModule) return cachedModule;
  try {
    const loaded = loader();
    if (!loaded || typeof loaded !== "object") return undefined;
    cachedModule = loaded as SqliteModule;
    return cachedModule;
  } catch {
    return undefined;
  }
}

function databaseClass(mod: SqliteModule): SqliteConstructor | undefined {
  if (typeof mod.DatabaseSync === "function") return mod.DatabaseSync;
  if (typeof mod.Database === "function") return mod.Database;
  return undefined;
}

/** Node 판 → 등급. 판을 읽지 못하면 미실측으로 둔다(모르는 것을 안다고 하지 않는다). */
export function nodeTierOf(version: string): NodeTier {
  const match = /^(\d+)\.(\d+)/.exec(version);
  if (!match) return "supported-unverified";
  const major = Number(match[1]);
  const minor = Number(match[2]);
  return major > VERIFIED_NODE_MIN[0] || (major === VERIFIED_NODE_MIN[0] && minor >= VERIFIED_NODE_MIN[1]) ? "verified" : "supported-unverified";
}

function unavailable(reason: StoreUnavailableReason, detailCode: StoreDetailCode): StoreAvailability {
  return { state: "unavailable", reason, detailCode };
}

/** `PRAGMA x` 한 값을 읽는다. 열 이름은 PRAGMA 마다 다르므로 첫 열을 쓴다. */
export function readPragma(db: SqliteHandle, pragma: string): unknown {
  const row = db.prepare(`PRAGMA ${pragma}`).get();
  if (!row) return undefined;
  const values = Object.values(row);
  return values.length > 0 ? values[0] : undefined;
}

/**
 * 능력 검사(§5.1) — 메모리 DB 로 FTS5 · trigram · `isTransaction` · `backup` · busy_timeout 되읽기를 본다. 프로세스당 1회 캐시.
 * 셋(`isTransaction` · `backup` · busy_timeout) 중 하나라도 어긋나면 `api-missing`(detailCode 는 어긋난 항목).
 */
export function probeSqlite(): StoreAvailability {
  if (!cachedProbe) cachedProbe = computeProbe();
  return cachedProbe;
}

function computeProbe(): StoreAvailability {
  const mod = loadModule();
  const Database = mod ? databaseClass(mod) : undefined;
  if (!mod || !Database) return unavailable("module-missing", "node-too-old");
  let db: SqliteHandle | undefined;
  try {
    db = new Database(":memory:", { timeout: BUSY_TIMEOUT_MS });
    try {
      db.exec("CREATE VIRTUAL TABLE probe_fts USING fts5(x)");
    } catch {
      return unavailable("fts5-missing", "sqlite-without-fts5");
    }
    let trigram = true;
    try {
      db.exec("CREATE VIRTUAL TABLE probe_trigram USING fts5(x, tokenize='trigram')");
    } catch {
      trigram = false;
    }
    if (typeof db.isTransaction !== "boolean") return unavailable("api-missing", "no-is-transaction");
    if (typeof mod.backup !== "function") return unavailable("api-missing", "no-backup");
    db.exec(`PRAGMA busy_timeout=${BUSY_TIMEOUT_MS}`);
    if (Number(readPragma(db, "busy_timeout")) !== BUSY_TIMEOUT_MS) return unavailable("api-missing", "busy-timeout-not-applied");
    const versionRow = db.prepare("SELECT sqlite_version() AS v").get();
    return {
      state: "available",
      sqliteVersion: typeof versionRow?.v === "string" ? versionRow.v : "unknown",
      fts5: true,
      trigram,
      nodeVersion: process.versions.node,
      nodeTier: nodeTierOf(process.versions.node),
    };
  } catch {
    // 생성자 · PRAGMA 자체가 던지는 런타임 — 쓸 수 있다고 말할 근거가 없다.
    return unavailable("api-missing", "unknown");
  } finally {
    try { db?.close(); } catch { /* 이미 닫혔다 */ }
  }
}

export interface OpenDatabaseOptions {
  readOnly?: boolean;
  /** 새 파일 — `auto_vacuum=INCREMENTAL` 은 첫 테이블 전에만 유효하다(§5.2). */
  newFile?: boolean;
  /**
   * 파일에 쓰는 PRAGMA(`journal_mode=WAL` · `auto_vacuum` · `synchronous` …)를 미룬다 — 무결성 검사와 스키마 판(`schema-newer`)을
   * 쓰기 없이 먼저 보기 위해서다(§6.3 "구판이 열면 쓰기 0"). 미뤘으면 호출자가 `applyJournalPragmas` 를 부른다.
   */
  deferJournalPragmas?: boolean;
}

/** 파일에 영향을 주는 PRAGMA(§5.2). 새 DB 면 `auto_vacuum=INCREMENTAL` 을 첫 테이블 전에 건다. */
export function applyJournalPragmas(db: SqliteHandle, newFile: boolean): void {
  try {
    if (newFile) db.exec("PRAGMA auto_vacuum=INCREMENTAL");
    db.exec("PRAGMA journal_mode=WAL");
    db.exec(`PRAGMA journal_size_limit=${JOURNAL_SIZE_LIMIT_BYTES}`);
    db.exec("PRAGMA synchronous=FULL");
  } catch (error) {
    throw classifySqliteError(error);
  }
}

/**
 * 파일 DB 를 열고 §5.2 의 PRAGMA 를 건다. 실패는 분류된 `ContextStoreError` 다. 확장 로드는 쓰지 않는다(`allowExtension` 미사용).
 */
export function openDatabase(file: string, options: OpenDatabaseOptions = {}): SqliteHandle {
  const mod = loadModule();
  const Database = mod ? databaseClass(mod) : undefined;
  if (!Database) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE", "node-too-old");
  let db: SqliteHandle;
  try {
    db = new Database(file, {
      timeout: BUSY_TIMEOUT_MS,
      enableForeignKeyConstraints: true,
      defensive: true,
      readOnly: options.readOnly === true,
    });
  } catch (error) {
    throw classifySqliteError(error);
  }
  try {
    db.exec(`PRAGMA busy_timeout=${BUSY_TIMEOUT_MS}`);
    db.exec("PRAGMA foreign_keys=ON");
    db.exec("PRAGMA trusted_schema=OFF");
    if (!options.readOnly && !options.deferJournalPragmas) applyJournalPragmas(db, options.newFile === true);
  } catch (error) {
    try { db.close(); } catch { /* 원래 오류를 던진다 */ }
    throw classifySqliteError(error);
  }
  return db;
}

/** `node:sqlite` 온라인 백업(§13). 능력 검사가 `backup` 존재를 이미 확인했다. */
export async function backupDatabase(source: SqliteHandle, targetFile: string): Promise<void> {
  const mod = loadModule();
  if (!mod || typeof mod.backup !== "function") throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE", "no-backup");
  try {
    await mod.backup(source, targetFile);
  } catch (error) {
    throw classifySqliteError(error);
  }
}

/** `node:sqlite` 가 던진 오류인가 — `errcode` 숫자가 있다. */
export function isSqliteError(error: unknown): boolean {
  return !!error && typeof error === "object" && typeof (error as { errcode?: unknown }).errcode === "number";
}

/**
 * 오류 분류(§5.3) — `errcode & 0xff` 로만 가른다(확장 코드를 기본 코드로 접는다). 파일계 오류(`ENOSPC`·`EACCES` …)는 `code` 로 본다.
 *
 * | 기본 코드 | 분류 |
 * |---|---|
 * | 5 BUSY · 6 LOCKED | `STORE_BUSY` — `withStoreRetry` 가 재시도 |
 * | 13 FULL | `DISK_FULL` |
 * | 11 CORRUPT · 26 NOTADB | `CORRUPT` — §12 자동 격리 판정 |
 * | 14 CANTOPEN | `OPEN_FAILED`(cannot-open) — 격리하지 않고 강등 |
 * | 3 PERM · 8 READONLY · 23 AUTH | `OPEN_FAILED`(permission-denied) — 계획 표에 없던 갈래, 강등 쪽이 맞다 |
 * | 19 CONSTRAINT | `CONSTRAINT` — 버그다 |
 * | 그 밖 | `UNKNOWN` — 강등 |
 */
export function classifySqliteError(error: unknown): ContextStoreError {
  if (error instanceof ContextStoreError) return error;
  if (isSqliteError(error)) {
    const primary = (error as { errcode: number }).errcode & 0xff;
    switch (primary) {
      case 5:
      case 6:
        return new ContextStoreError("STORE_BUSY", "store-busy");
      case 13:
        return new ContextStoreError("DISK_FULL", "disk-full");
      case 11:
      case 26:
        return new ContextStoreError("CORRUPT");
      case 14:
        return new ContextStoreError("OPEN_FAILED", "cannot-open");
      case 3:
      case 8:
      case 23:
        return new ContextStoreError("OPEN_FAILED", "permission-denied");
      case 19:
        return new ContextStoreError("CONSTRAINT");
      default:
        return new ContextStoreError("UNKNOWN", "unknown");
    }
  }
  const code = error && typeof error === "object" ? (error as { code?: unknown }).code : undefined;
  if (code === "ENOSPC") return new ContextStoreError("DISK_FULL", "disk-full");
  if (code === "EDQUOT") return new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
  if (code === "EACCES" || code === "EPERM") return new ContextStoreError("OPEN_FAILED", "permission-denied");
  if (code === "EBUSY") return new ContextStoreError("OPEN_FAILED", "cannot-open");
  return new ContextStoreError("UNKNOWN", "unknown");
}

/** 원장 쓰기의 `BEGIN IMMEDIATE` 동기 busy 대기(ms) — 아래 `withImmediateTransaction` 의 `beginBusyTimeoutMs` 설명. */
export const LEDGER_BEGIN_BUSY_TIMEOUT_MS = 20;

/**
 * `BEGIN IMMEDIATE` … `COMMIT`(§5.3). `node:sqlite` 에는 `db.transaction(fn)` 이 없다.
 *
 * - 중첩 금지 — 설계로 막는다(`NESTED_TRANSACTION`).
 * - `fn` 안에서 await 하지 않는다(동기 API 다. 트랜잭션 중에 루프를 넘기면 다른 호출이 같은 연결로 들어온다). 그래서 `fn` 의
 *   반환이 Promise 면 롤백하고 던진다.
 * - `fn` 이 던진 SQLite 오류는 분류해 던지고, 그 밖의 오류(버그)는 그대로 던진다.
 * - `beginBusyTimeoutMs`: `BEGIN IMMEDIATE` 의 동기 busy 대기만 짧게 한다(끝나면 100ms 로 되돌린다). 실측(V-07, Windows): SQLite 의
 *   busy 처리기는 1·2·5·10·15·20·25ms… 를 자는데 Windows `Sleep` 의 해상도(15.6ms) 때문에 busy_timeout 100 이 실제로는 최대
 *   185ms 를 막았다. `withStoreRetry` 로 비동기 재시도하는 쓰기 경로(원장)는 짧은 대기를 쓰고 긴 대기는 await 로 넘긴다.
 */
export function withImmediateTransaction<T>(db: SqliteHandle, fn: () => T, options: { beginBusyTimeoutMs?: number } = {}): T {
  if (db.isTransaction) throw new ContextStoreError("NESTED_TRANSACTION");
  const shortWait = options.beginBusyTimeoutMs !== undefined && options.beginBusyTimeoutMs < BUSY_TIMEOUT_MS;
  try {
    if (shortWait) db.exec(`PRAGMA busy_timeout=${Math.max(0, Math.floor(options.beginBusyTimeoutMs!))}`);
    try {
      db.exec("BEGIN IMMEDIATE");
    } finally {
      if (shortWait) db.exec(`PRAGMA busy_timeout=${BUSY_TIMEOUT_MS}`);
    }
  } catch (error) {
    throw classifySqliteError(error);
  }
  try {
    const result = fn();
    if (result && typeof (result as { then?: unknown }).then === "function") {
      throw new TypeError("withImmediateTransaction: the callback must be synchronous");
    }
    db.exec("COMMIT");
    return result;
  } catch (error) {
    try { db.exec("ROLLBACK"); } catch { /* 이미 롤백됐다 — 원래 오류를 던진다 */ }
    throw isSqliteError(error) ? classifySqliteError(error) : error;
  }
}

export interface StoreRetryOptions {
  delaysMs?: readonly number[];
  sleep?: (ms: number) => Promise<void>;
}

/**
 * 재시도 대기. 타이머를 `unref` 하지 **않는다** — 이 대기를 누군가 await 하고 있다. CLI · VS2022 엔진처럼 다른 핸들이 없는
 * 프로세스에서 unref 된 타이머만 남으면 Node 가 대기 중에 exit 0 으로 끝나고, 뒤따르던 세션 저장이 사라진다(리뷰 Critical).
 * 유휴 정리 타이머(`ContextStore.scheduleMaintenance`)는 기다리는 쪽이 없으므로 그대로 unref 다.
 */
/**
 * 재시도 대기. 타이머를 `unref` 하지 **않는다** — 이 대기를 누군가 await 하고 있다. CLI · VS2022 엔진처럼 다른 핸들이 없는
 * 프로세스에서 unref 된 타이머만 남으면 Node 가 대기 중에 exit 0 으로 끝나고 뒤따르던 세션 저장이 사라진다(리뷰 Critical —
 * 다른 프로세스가 저장소 잠금을 쥐고 있을 때 CLI 의 run 종료 sync 에서 실측). 유휴 정리 타이머(`ContextStore.scheduleMaintenance`)는
 * 기다리는 쪽이 없으므로 그대로 unref 다.
 */
function defaultSleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

/**
 * `STORE_BUSY` 만 재시도한다(§5.3). 대기는 트랜잭션 **밖**에서 await — 이벤트 루프를 막지 않는다. 50 · 100 · 200ms + 지터, 최대 3회.
 * 그 밖의 오류는 곧장 던진다(재시도가 진짜 실패를 다른 실패로 바꾸지 않게).
 */
export async function withStoreRetry<T>(op: () => T | Promise<T>, options: StoreRetryOptions = {}): Promise<T> {
  const delays = options.delaysMs ?? STORE_RETRY_DELAYS_MS;
  const sleep = options.sleep ?? defaultSleep;
  for (let attempt = 0; ; attempt += 1) {
    try {
      return await op();
    } catch (error) {
      const classified = error instanceof ContextStoreError ? error : isSqliteError(error) ? classifySqliteError(error) : undefined;
      if (!classified) throw error;
      if (classified.code !== "STORE_BUSY" || attempt >= delays.length) throw classified;
      await sleep(delays[attempt]! + Math.floor(Math.random() * STORE_RETRY_JITTER_MS));
    }
  }
}

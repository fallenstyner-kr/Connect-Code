import { createHash, randomUUID } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import { chmod, copyFile, link, lstat, mkdir, readdir, readFile, realpath, rename, rm, stat, unlink, utimes, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { CONNECT_CODE_VERSION } from "../../version.js";
import { FOREIGN_MARKER_TTL_MS, foreignMarkerState, hostRelation } from "../contextStore/CompressionLedger.js";
import { acquireFileLock, directoryIsWritable, quarantineCorruptFile, renameWithRetry, writeJsonAtomic, type FileLock } from "./AtomicFile.js";
import { DEFAULT_MEMORY_LOG_PATH, isSafeMigrationName, resolveMemoryLogSetting } from "./MemoryLogPath.js";
import { isProductLogName } from "./RunMutationTracker.js";
import {
  DATA_DIR_ENV,
  WORKSPACE_MANIFEST_NAME,
  findWorkspaceDataDir,
  legacyLogsDir,
  legacyWorkspaceStateDir,
  normalizeWorkspaceRoot,
  rememberPreparedWorkspaceDataDir,
  resetWorkspaceDataDirCache,
  resolveUserDataRoot,
  statePathsForDataDir,
  volatileFallbackDir,
  workspaceKey,
  type DataPathDeps,
  type DataPathWarning,
  type DataRootSource,
  type WorkspaceDataLookup,
  type WorkspaceStatePaths,
} from "./WorkspaceDataPaths.js";

/**
 * 작업공간 데이터 준비 + 레거시 이주 (1.8.0 중앙 데이터 폴더 S2) — **모든 호스트가 store 를 만들기 전에 부르는 단일 진입점**
 * `prepareWorkspaceData(root)`. 근거: `Debug/central-data-20261109/DESIGN.md` §3 · §7, `IMPL-BRIEF.md` 사용자 결정 3 · 7 · 8.
 *
 * 순서(§3-1): ① `findWorkspaceDataDir`(프로세스당 한 번) ② 데이터 폴더 + `workspace.json`(없을 때만, 원자적) ③ manifest 의
 * `migration.state` 가 끝난 상태면 빠른 경로 ④ 아니면 `<dataDir>/.migrate.lock` 안에서 이주.
 *
 * 지키는 것:
 * - **원본을 지우거나 고치지 않는다.** 읽기와 `lstat` 만 한다(작업공간 쪽에는 쓰기 호출이 없다 — 시험이 트리 해시로 고정).
 * - **작업공간으로 되돌아가지 않는다**(결정 7). 데이터 루트에 쓸 수 없으면 OS 임시 폴더의 휘발성 폴더 + 매 결과 경고 notice.
 * - 덮어쓰지 않는다. 항목마다 `.migrating-<pid>/` 에 복사한 뒤 대상이 없을 때만 제자리로 옮긴다(`rename` · 파일은 `link`).
 * - 링크 · 정션은 따라가지 않는다(lstat). `trust.json` · 세션 채택 · 워크트리는 복사 매트릭스 밖이다(§7 "레거시 세탁" 방지).
 * - 이 모듈은 `AtomicFile.localFallbackPath`(cwd 기준, F2)에 의존하지 않는다.
 *
 * 로그 계약(AGENTS.md §8.3.6): 이 모듈은 아무것도 기록하지 않는다. 결과의 `notices` 와 manifest 가 전부이고, 사용자 표시는 S10 이 한다.
 * notice 의 `data.location` 은 홈을 `~` 로 줄인 **표시용** 경로다 — 실행 로그에 그대로 싣지 않는다. fs 오류는 원문이 아니라 코드만 남긴다.
 * 실패는 결과 객체로 돌려준다(던지지 않는다).
 */

/** 첫 이주 전체 상한(D8) — 넘는 항목은 통째로 건너뛰고 `size-cap` 으로 남긴다. 설정 키가 아니라 코드 상수다(새 설정 키 금지). */
export const MIGRATION_TOTAL_MAX_BYTES = 512 * 1024 * 1024;
/** 항목 하나의 상한 — logs(보존 상한 256 MiB) · context-store(최대 2 GiB) 가 혼자 전체를 먹지 않게. */
export const MIGRATION_ITEM_MAX_BYTES = 256 * 1024 * 1024;
/** 파일 수 상한(악의적 트리 — 10만 개 파일). 넘으면 그 항목을 건너뛴다. */
export const MIGRATION_MAX_FILES = 50_000;
/** 디렉터리 깊이 상한(악의적 트리 — 100단 중첩). */
export const MIGRATION_MAX_DEPTH = 32;
/** 다른 프로세스가 이주 중일 때 기다리는 상한(§3-2). `acquireFileLock` 한 바퀴(≈3~9초) 단위로 확인하므로 그만큼 넘칠 수 있다. */
export const MIGRATION_LOCK_WAIT_MS = 60_000;
/** 데이터 폴더 만들기 + 쓰기 probe 의 상한 — 도달 불가 UNC 에서 동기 mkdir 하나가 3.3초 막혔다(S0). 넘으면 쓸 수 없음으로 본다. */
export const DATA_DIR_PROBE_TIMEOUT_MS = 3_000;
export const MIGRATION_LOCK_NAME = ".migrate.lock";
export const MIGRATION_STAGING_PREFIX = ".migrating-";
/** 폴백으로 저장됐던 `sessions/latest*.json` 이 가는 곳 — **활성 대화로 채택하지 않는다**(F3). */
export const LEGACY_SESSIONS_TARGET = "sessions-legacy";
/** 구 `<ws>/.connect-code/logs` 가 가는 곳(보존 정책이 손대지 않는 하위 폴더). */
export const LEGACY_CONNECT_LOGS_TARGET = "legacy-connect-code-logs";
/** `memory.longTerm.path` 기본값(`schema.ts` 의 `memory.longTerm.path`). 판정은 `MemoryLogPath.ts` 가 한다. */
export { DEFAULT_MEMORY_LOG_PATH };

/** 이주 잠금의 나이 상한 — mtime 이 이보다 오래되면 pid 가 살아 있어도 남은 잠금으로 본다(검토 M2). */
export const MIGRATION_LOCK_STALE_MS = 10 * 60_000;
/** 잠금을 쥔 동안 mtime 을 갱신하는 주기 — 나이 상한보다 충분히 짧다. */
export const MIGRATION_LOCK_HEARTBEAT_MS = 60_000;
/** 이미 있는 대상이 원본과 같은지 볼 때 내용 해시까지 비교하는 크기 상한(크기 · mtime 이 같으면 해시하지 않는다). */
const SAME_CONTENT_HASH_MAX_BYTES = 64 * 1024 * 1024;
/** context-store 의 "살아 있는 작성자" 로 건너뛴 항목을 다음 시작에서 다시 시도하는 횟수 상한(manifest 의 `runs` 기준). */
export const MIGRATION_MAX_START_RETRIES = 5;

const COPY_RETRY_DELAYS_MS = [40, 120, 300];
const RECORD_LIST_MAX = 200;
const LABEL_MAX_CHARS = 200;
const REALPATH_TIMEOUT_MS = 1_000;
const MANIFEST_SCHEMA = 1;

export type PrepareState = "ready" | "migrated" | "migrated-with-skips" | "none-needed" | "volatile" | "unavailable";
export type UnavailableReason = "no-writable-location" | "lock-timeout" | "lock-failed" | "manifest-unreadable" | "manifest-write-failed" | "internal-error";

export type NoticeCode =
  | "migrated"
  | "migrated-with-skips"
  | "migration-retry-pending"
  | "legacy-changed"
  | "legacy-link-ignored"
  | "data-root-unwritable"
  | "storage-unavailable"
  | "data-root-inside-workspace"
  | "identity-mismatch"
  | "migration-lock-timeout"
  | "migration-failed"
  | "data-dir-env-ignored"
  | "home-unavailable";

/** 호스트가 보여 줄 알림(S10 이 VS Code 정보 메시지 · CLI stderr 한 줄 · doctor 줄로 표시). 여기서는 데이터만 만든다. */
export interface Notice {
  level: "info" | "warn";
  code: NoticeCode;
  message: { en: string; ko: string };
  data?: Record<string, string | number | boolean | string[]>;
}

export type SkipReason =
  | "link"
  | "special"
  | "unexpected-type"
  | "unsafe-name"
  | "hardlink"
  | "too-deep"
  | "too-many-files"
  | "size-cap"
  | "live-writer"
  | "target-exists"
  | "changed"
  | "busy"
  | "access-denied"
  | "disk-full"
  | "io-error"
  | "data-root"
  | "list-truncated";

export type ExclusionReason = "user-file" | "security" | "worktree" | "global-store" | "desktop" | "vs2022-host" | "not-app-data";

/**
 * `alreadyPresent`: 대상이 이미 제자리에 있었고 내용이 원본과 같았다(강제 종료 뒤 재실행 · 이전 이주) — 이번에 복사하지 않았지만 빠진 것도
 * 아니다(검토 M3). 그때 `files` · `bytes` 는 이미 있던 양이다.
 */
export interface CopiedItem {
  name: string;
  files: number;
  bytes: number;
  alreadyPresent?: boolean;
  /** 수동 재이주가 이미 옮긴 항목에 이번에 더한 파일 수(`files` · `bytes` 는 앞 기록을 더한 합계, Q4-07). */
  addedFiles?: number;
  /**
   * 이 항목을 실제로 복사한 마지막 시각(ISO). 재이주는 이 시각 뒤에 바뀌거나 생긴 파일만 채운다(검토 M3) — 기록 전체의 `at` 은 자동 재시도
   * 실행이 새로 써서, 첫 복사와 재시도 사이에 생긴 파일을 영영 옮기지 않았다. 없으면(1.8.2 기록) `at`.
   */
  copiedAt?: string;
}
export interface SkippedItem { name: string; reason: SkipReason }
export interface ExcludedItem { name: string; reason: ExclusionReason }

export interface MigrationSummary {
  copied: CopiedItem[];
  skipped: SkippedItem[];
  excluded: ExcludedItem[];
  /** 이주 때 레거시 원천의 파일 목록 · 크기 · mtime 해시(D5 — 이후 구버전이 쓴 것을 감지). */
  fingerprint: string;
  /** 다음 시작에서 자동으로 다시 시도할 항목(context-store 의 살아 있는 작성자). */
  retryOnStart: string[];
}

export interface PrepareResult {
  /** `path.resolve(root)`. */
  workspaceRoot: string;
  /** 이 작업공간의 데이터 폴더(중앙 · 휘발성 · 작업자 지정). */
  dataDir: string;
  /** store 경로 — S3 이 `const { paths } = await prepareWorkspaceData(root)` 로 쓴다. */
  paths: WorkspaceStatePaths;
  state: PrepareState;
  /** `dataDir` 에 쓸 수 있는가. `unavailable` 이면서 false 면 저장 없이 실행해야 한다. */
  writable: boolean;
  unavailableReason?: UnavailableReason;
  migration?: MigrationSummary;
  /** 수동 재이주(`again`)였을 때만 — 이번에 새로 복사한 파일이 있었나(없으면 "이미 옮겨져 있음", Q4-07). */
  again?: { copiedNow: boolean };
  notices: Notice[];
}

export interface MigrationLimits {
  totalMaxBytes: number;
  itemMaxBytes: number;
  maxFiles: number;
  maxDepth: number;
  lockWaitMs: number;
  probeTimeoutMs: number;
}

/** 시험 전용 끼움 — 운영 코드는 넘기지 않는다. */
export interface MigrationTestHooks {
  /** 잠금을 잡은 직후(경쟁 시험이 겹치게 하려고). */
  afterLockAcquired?: () => Promise<void> | void;
  /** `fs.copyFile` 대신(EBUSY 흉내). */
  copyFile?: (source: string, destination: string, mode: number) => Promise<void>;
}

export interface PrepareOptions {
  env?: NodeJS.ProcessEnv;
  deps?: DataPathDeps;
  /** 설정 `memory.longTerm.path`. 기본값(`memory.md`)일 때만 `<ws>/memory.md` 를 옮긴다. */
  memoryLongTermPath?: string;
  /** 수동 재이주(`/storage migrate --again` — 명령 연결은 S10). 이미 있는 파일은 덮지 않고 없는 파일만 채운다(자동 병합 없음, D5). */
  again?: boolean;
  appVersion?: string;
  /** 시험 전용 — 상한을 낮춘다. 운영 값은 위 상수다. */
  limits?: Partial<MigrationLimits>;
  testHooks?: MigrationTestHooks;
}

interface MigrationRecord {
  state: "done" | "done-with-skips" | "none-needed";
  at: string;
  appVersion: string;
  runs: number;
  reason?: string;
  sourceFingerprint: string;
  /** 얕은 지문(항목 뿌리의 크기 · mtime) — 매 시작의 값싼 변경 감지. 다르면 그때만 전체 지문을 다시 잰다. */
  sourceStamp: string;
  copied: CopiedItem[];
  skipped: SkippedItem[];
  excluded: ExcludedItem[];
  retryOnStart: string[];
}

interface WorkspaceManifest {
  schema: number;
  key: string;
  normalizedRoot: string;
  realRoot?: string;
  slug: string;
  appVersion: string;
  createdAt: string;
  migration?: MigrationRecord;
  [extra: string]: unknown;
}

// ---------------------------------------------------------------------------------------------------------------------
// 공개 도우미

/** 표시용 경로 — 홈 아래면 `~` 로 줄인다(계정명을 화면에 싣지 않으려고). 홈을 모르면 그대로. */
export function displayDataPath(target: string, deps: DataPathDeps = {}): string {
  let home: string | undefined;
  try {
    home = (deps.homedir ?? os.homedir)();
  } catch {
    home = undefined;
  }
  if (!home || !path.isAbsolute(home)) return target;
  const rel = path.relative(home, target);
  if (!isInsideRelative(rel)) return target;
  return rel === "" ? "~" : `~${path.sep}${rel}`;
}

const SKIP_REASON_TEXT: Record<SkipReason, { en: string; ko: string }> = {
  link: { en: "a link or junction", ko: "링크 또는 정션" },
  special: { en: "not a regular file", ko: "일반 파일이 아님" },
  "unexpected-type": { en: "a file where a folder was expected (or the reverse)", ko: "폴더 자리에 파일이 있음(또는 반대)" },
  "unsafe-name": { en: "a name that cannot be used safely", ko: "안전하게 쓸 수 없는 이름" },
  hardlink: { en: "a hard link to a file outside it", ko: "바깥 파일과 이어진 하드링크" },
  "too-deep": { en: "too many folder levels", ko: "폴더 단계가 너무 많음" },
  "too-many-files": { en: "too many files", ko: "파일이 너무 많음" },
  "size-cap": { en: "over the size limit", ko: "크기 상한 초과" },
  "live-writer": { en: "in use by another program (retried on a later start)", ko: "다른 프로그램이 사용 중(다음 시작 때 다시 시도)" },
  "target-exists": { en: "the data folder already has different data there (nothing was overwritten)", ko: "데이터 폴더에 이미 다른 내용이 있음(덮어쓰지 않음)" },
  changed: { en: "changed while copying", ko: "복사하는 동안 바뀜" },
  busy: { en: "locked by another program", ko: "다른 프로그램이 잠금" },
  "access-denied": { en: "access denied", ko: "접근 거부" },
  "disk-full": { en: "the disk is full", ko: "디스크 가득 참" },
  "io-error": { en: "a read or write error", ko: "읽기 · 쓰기 오류" },
  "data-root": { en: "already inside the data folder", ko: "이미 데이터 폴더 안에 있음" },
  "list-truncated": { en: "more items not listed", ko: "목록에 다 싣지 못한 항목" },
};

/** 건너뛴 사유를 사람이 읽을 말로 (4차 QA Q4-07 — 화면에 `target-exists` · `live-writer` 같은 원시 코드를 싣지 않는다). */
export function skipReasonText(reason: SkipReason, language: "en" | "ko"): string {
  return (SKIP_REASON_TEXT[reason] ?? SKIP_REASON_TEXT["io-error"])[language];
}

const ENV_REASON: Partial<Record<DataPathWarning["code"], { en: string; ko: string }>> = {
  "env-relative": { en: "is a relative path", ko: "상대 경로입니다" },
  "env-root-relative": { en: "starts at a drive root without a drive letter", ko: "드라이브 글자 없이 루트에서 시작합니다" },
  "env-drive-relative": { en: "names a drive without a full path (like D:folder)", ko: "드라이브 뒤에 전체 경로가 없습니다(D:folder 꼴)" },
  "env-quoted": { en: "contains quotation marks", ko: "따옴표가 들어 있습니다" },
  "env-nul": { en: "contains a NUL character", ko: "NUL 문자가 들어 있습니다" },
  "env-unexpanded-variable": { en: "contains an unexpanded %VARIABLE%", ko: "펼쳐지지 않은 %변수% 가 들어 있습니다" },
  "env-tilde": { en: "starts with ~ (only a shell expands it)", ko: "~ 로 시작합니다(셸만 펼칩니다)" },
  "env-incomplete-unc": { en: "is an incomplete network path (\\\\host without a share)", ko: "완전하지 않은 네트워크 경로입니다(공유 이름 없는 \\\\host)" },
  "env-colon": { en: "contains ':' inside a folder name", ko: "폴더 이름 안에 ':' 가 들어 있습니다" },
};

/**
 * 데이터 경로 해석의 경고(`DataPathWarning`)를 사용자 알림으로 (4차 QA Q4-06). 예전에는 경고 코드를 만들기만 하고 읽는 곳이 없어 잘못된
 * `CONNECT_CODE_DATA_DIR` 가 조용히 무시됐다. 준비(`runPrepare`)가 실행 시작 알림에 싣고, doctor(`workspaceFootprint`)가 같은 문구를 보인다.
 * 값은 싣지 않는다(경로 · 계정명이 들 수 있다) — 변수 이름과 이유, 대신 쓰는 위치(홈은 `~`)만.
 */
export function dataPathWarningNotices(warnings: readonly DataPathWarning[], dataRoot: string, deps: DataPathDeps = {}): Notice[] {
  const notices: Notice[] = [];
  const location = displayDataPath(dataRoot, deps);
  for (const warning of warnings) {
    const reason = ENV_REASON[warning.code];
    if (reason && warning.variable) {
      notices.push(notice("warn", "data-dir-env-ignored", {
        en: `${warning.variable} was ignored because it ${reason.en}. Set it to a full folder path, or remove it. Using ${location} instead.`,
        ko: `${warning.variable} 값은 ${reason.ko}. 그래서 무시하고 ${location} 를 씁니다. 전체 폴더 경로로 정하거나 지우세요.`,
      }, { variable: warning.variable, reason: warning.code, location }));
    } else if (warning.code === "home-unavailable" || warning.code === "home-relative") {
      notices.push(notice("warn", "home-unavailable", {
        en: `The home folder is unknown or not a full path, so CONNECT Code keeps its data in a temporary folder (${location}) that may be lost. Set ${DATA_DIR_ENV} to a writable folder to keep it.`,
        ko: `홈 폴더를 알 수 없거나 전체 경로가 아니어서 CONNECT Code 가 데이터를 임시 폴더(${location})에 둡니다. 사라질 수 있습니다. 보존하려면 ${DATA_DIR_ENV} 를 쓸 수 있는 폴더로 정하세요.`,
      }, { reason: warning.code, location }));
    }
  }
  return notices;
}

// `isSafeMigrationName` 은 기억 로그 경로 판정과 같은 규칙이라 `MemoryLogPath.ts` 로 옮겼다(4차 QA Q4-03~05). 공개 이름은 그대로 둔다.
export { isSafeMigrationName };

// ---------------------------------------------------------------------------------------------------------------------
// 메모이즈

const prepared = new Map<string, Promise<PrepareResult>>();
/**
 * 준비가 한 번 실패한(메모하지 않은) 작업공간. 호스트는 store 를 만들 때마다 준비를 부르므로, 다시 시도할 때마다 잠금을 처음처럼 60초씩 기다리면
 * 다른 창의 이주가 끝날 때까지 호출마다 화면이 멈춘다(2026-11-12 안정화). 다시 시도는 잠깐만 기다린다 — 잠금이 풀렸으면 바로 이주하고, 아니면 바로 휘발성으로 돌아간다.
 */
const failedOnce = new Set<string>();
const RETRY_LOCK_WAIT_MS = 500;

/** 시험 전용 — "재시작" 흉내: 준비 결과 메모와 해석기 캐시를 비운다. */
export function resetWorkspaceDataPreparation(): void {
  prepared.clear();
  failedOnce.clear();
  resetWorkspaceDataDirCache();
}

function memoKey(root: string, options: PrepareOptions): string {
  const env = options.env ?? process.env;
  let dataRoot = "";
  try {
    dataRoot = resolveUserDataRoot(env, options.deps ?? {}).root;
  } catch {
    dataRoot = "";
  }
  const fold = (value: string) => (process.platform === "win32" ? value.toLowerCase() : value);
  return `${fold(dataRoot)}\0${normalizeWorkspaceRoot(root)}\0${env.CONNECT_CODE_WORKSPACE_DATA_DIR ?? ""}`;
}

/**
 * 작업공간 데이터 준비의 **단일 진입점**. 프로세스(작업공간)당 한 번만 일하고 동시 호출은 진행 중인 Promise 를 공유한다.
 * 던지지 않는다 — 실패는 `state: "unavailable"` · `"volatile"` 와 notice 로 돌려준다. 다시 시도할 만한 실패(잠금 대기 초과 등)는
 * 메모하지 않아 다음 호출이 다시 본다. `again` 은 메모를 건너뛰고(진행 중인 것이 끝난 뒤) 다시 이주한다.
 */
export function prepareWorkspaceData(workspaceRoot: string, options: PrepareOptions = {}): Promise<PrepareResult> {
  const key = memoKey(workspaceRoot, options);
  const existing = prepared.get(key);
  if (existing && !options.again) return existing;
  const retrying = failedOnce.has(key);
  const previous = existing ? existing.then(() => undefined, () => undefined) : Promise.resolve();
  const run = previous
    .then(() => runPrepare(workspaceRoot, retrying ? { ...options, limits: { ...options.limits, lockWaitMs: Math.min(limitsOf(options).lockWaitMs, RETRY_LOCK_WAIT_MS) } } : options))
    .catch((): PrepareResult => internalErrorResult(workspaceRoot, options));
  const tracked = run.then((result) => {
    // 쓸 곳이 없는 경우 말고는 실패를 메모하지 않는다 — 다음 호출(그리고 다음 시작)이 이주를 다시 시도한다(잠금 대기 초과 포함, 검토 M2).
    // 대신 이 작업공간이 한 번 실패했다고 적어 둔다 — 다음 시도는 잠금을 길게 기다리지 않는다(아래 `RETRY_LOCK_WAIT_MS`).
    if (result.state === "unavailable" && result.unavailableReason !== "no-writable-location") {
      failedOnce.add(key);
      if (prepared.get(key) === tracked) prepared.delete(key);
    } else {
      failedOnce.delete(key);
    }
    /*
     * S3b: 이 결과의 폴더를 해석기 레지스트리에 남긴다 — prepare 결과를 받지 못하는 동기 호출부(도구 · 슬래시 명령 · 작업자)가
     * `workspaceStatePaths(root)` 만으로 호스트와 같은 폴더를 보게 한다. 쓸 수 있으면 중앙(또는 휘발성) 폴더다. **쓸 수 없는 결과
     * (writable=false — 잠금 대기 초과 · 잠금 실패 · 내부 오류 · 쓸 곳 없음)도 남긴다**: 그때 `dataDir` 는 중앙이 아니라 휘발성 경로이므로
     * (위 `unavailable`), 이주가 끝나지 않은 중앙 폴더에 동기 호출부가 store 를 먼저 만들어 레거시를 가리는 일을 막는다. 메모하지 않은
     * 실패는 다음 호출이 다시 준비하고, 그 결과가 레지스트리를 덮어쓴다.
     */
    try {
      rememberPreparedWorkspaceDataDir(workspaceRoot, result.dataDir, options.env ?? process.env, options.deps ?? {});
    } catch {
      // 데이터 루트를 모른다(`WorkspaceDataPathError`) — 레지스트리 없이도 결과는 그대로다.
    }
    return result;
  });
  prepared.set(key, tracked);
  return tracked;
}

// ---------------------------------------------------------------------------------------------------------------------
// 준비

function limitsOf(options: PrepareOptions): MigrationLimits {
  return {
    totalMaxBytes: MIGRATION_TOTAL_MAX_BYTES,
    itemMaxBytes: MIGRATION_ITEM_MAX_BYTES,
    maxFiles: MIGRATION_MAX_FILES,
    maxDepth: MIGRATION_MAX_DEPTH,
    lockWaitMs: MIGRATION_LOCK_WAIT_MS,
    probeTimeoutMs: DATA_DIR_PROBE_TIMEOUT_MS,
    ...options.limits,
  };
}

interface Context {
  root: string;
  options: PrepareOptions;
  limits: MigrationLimits;
  deps: DataPathDeps;
  notices: Notice[];
}

async function runPrepare(workspaceRoot: string, options: PrepareOptions): Promise<PrepareResult> {
  const ctx: Context = { root: path.resolve(workspaceRoot), options, limits: limitsOf(options), deps: options.deps ?? {}, notices: [] };
  let lookup: WorkspaceDataLookup;
  try {
    // 해석기의 정체성 찾기는 준비 레지스트리(S3b — 앞선 휘발성 · 무저장 결과)를 보지 않는다(S3a). 그래서 다시 준비해도 중앙으로 이주한다.
    lookup = await findWorkspaceDataDir(ctx.root, options.env ?? process.env, ctx.deps);
  } catch {
    // 홈도 임시 폴더도 모른다(`WorkspaceDataPathError`) — 쓸 곳이 없다.
    return volatileResult(ctx, "data-root-unwritable");
  }
  // 4차 QA Q4-06: 무시된 환경변수 · 모르는 홈을 실행 시작 알림으로 말한다(예전에는 경고 코드를 아무도 읽지 않았다).
  ctx.notices.push(...dataPathWarningNotices(lookup.warnings, lookup.dataRoot, ctx.deps));
  if (lookup.warnings.some((warning) => warning.code === "data-root-inside-workspace")) {
    ctx.notices.push(notice("warn", "data-root-inside-workspace", {
      en: "The CONNECT Code data folder is inside this workspace; app data may end up in the repository.",
      ko: "CONNECT Code 데이터 폴더가 이 작업공간 안에 있습니다. 앱 데이터가 저장소에 들어갈 수 있습니다.",
    }, { location: displayDataPath(lookup.dataRoot, ctx.deps) }));
  }

  // 작업자 지정 폴더 · 중앙 안 워크트리 제자리: 부모(또는 제자리 규칙)가 주인이다 — 만들지도 이주하지도 않는다.
  if (lookup.kind !== "central") {
    return { ...baseResult(ctx, lookup.dir), state: "none-needed", writable: true };
  }

  /*
   * 데이터 루트가 휘발성 루트다(홈을 모름 · 호스트가 스스로 휘발성 루트로 물러나 그 경로를 `CONNECT_CODE_DATA_DIR` 로 넘겼다 — VS2022 검토 M-3).
   * 휘발성 폴더로 물러난 것과 같게 다룬다: 이주하지 않고(임시 폴더로 옮길 까닭이 없다), 휘발 상태와 안내를 낸다.
   */
  if (lookup.dataRootSource === "volatile") {
    if (!(await probeWritableDir(lookup.dir, ctx.limits.probeTimeoutMs))) return unavailable(ctx, "no-writable-location");
    if (!ctx.notices.some((item) => item.code === "home-unavailable")) {
      ctx.notices.push(notice("warn", "data-root-unwritable", volatileMessage(undefined, ctx.deps), { location: displayDataPath(lookup.dir, ctx.deps) }));
    }
    return { ...baseResult(ctx, lookup.dir), state: "volatile", writable: true };
  }
  if (!(await probeWritableDir(lookup.dir, ctx.limits.probeTimeoutMs))) return volatileResult(ctx, "data-root-unwritable", { root: lookup.dataRoot, source: lookup.dataRootSource });

  const ensured = await ensureManifest(ctx, lookup);
  if (ensured.kind === "mismatch") return volatileResult(ctx, "identity-mismatch");
  if (ensured.kind === "error") return unavailable(ctx, "manifest-unreadable");

  const migrateAllowed = lookup.legacy.migrate && !isInside(ctx.root, lookup.dataRoot);
  const record = migrationRecordOf(ensured.manifest);
  if (!options.again && record && isFinal(record) && record.retryOnStart.length === 0) {
    if (migrateAllowed) await noticeLegacyChange(ctx, lookup, record);
    return { ...baseResult(ctx, lookup.dir), state: "ready", writable: true, migration: summaryOf(record) };
  }

  return await migrateUnderLock(ctx, lookup, migrateAllowed);
}

function baseResult(ctx: Context, dataDir: string): Pick<PrepareResult, "workspaceRoot" | "dataDir" | "paths" | "notices"> {
  return { workspaceRoot: ctx.root, dataDir, paths: statePathsForDataDir(dataDir), notices: ctx.notices };
}

/** 저장하지 않는 결과가 가리킬 곳 — 휘발성 폴더(못 구하면 OS 임시 폴더 아래 고정 이름). **중앙 폴더를 가리키지 않는다.** */
function nonPersistentDir(ctx: Context): string {
  try {
    return volatileFallbackDir(ctx.root, ctx.deps);
  } catch {
    // 작업공간마다 다른 이름 — 고정 이름이면 모든 작업공간이 같은 goals · plans 파일을 나눠 쓴다 (독립 검토 M-3).
    return path.join(os.tmpdir(), "connect-code-volatile", `unavailable-${workspaceKey(ctx.root)}`);
  }
}

/**
 * 준비 실패. `centralDir` 는 이주 복사가 **이미 제자리에 놓인 뒤** manifest 만 못 쓴 경우(`manifest-write-failed`)에만 넘긴다 — 그때만
 * 중앙 폴더를 쓸 수 있는 결과(writable=true)로 돌려준다.
 *
 * 그 밖의 실패(잠금 대기 초과 · 잠금 실패 · manifest 를 읽지 못함 · 내부 오류)는 이주가 끝나지 않은 상태다. 이때 호스트가 중앙 폴더에
 * store 를 만들면 나중에 이주가 그 항목을 `target-exists` 로 건너뛰어 레거시가 영구히 가려진다(검토 RV-s2s5 M2). 그래서
 * **writable=false + 휘발성 경로**로 돌려준다 — 계약: `writable === false` 면 호스트는 저장 없이(또는 휘발성으로) 실행하고, 다음 시작에서
 * 이주를 다시 시도한다(이 결과는 메모하지 않는다).
 */
function unavailable(ctx: Context, reason: UnavailableReason, centralDir?: string): PrepareResult {
  const writable = reason === "manifest-write-failed" && centralDir !== undefined;
  const failure = reason === "lock-timeout"
    ? notice("warn", "migration-lock-timeout", {
      en: "Another CONNECT Code window is still moving this workspace's data. This session will not be saved; the move is retried on the next start.",
      ko: "다른 CONNECT Code 창이 아직 이 작업공간의 데이터를 옮기고 있습니다. 이번 세션은 저장되지 않으며, 다음 시작 때 다시 옮깁니다.",
    })
    : reason === "no-writable-location"
      ? notice("warn", "storage-unavailable", {
        en: "CONNECT Code cannot save data anywhere on this machine. This session will not be saved.",
        ko: "CONNECT Code 가 이 컴퓨터 어디에도 데이터를 저장할 수 없습니다. 이번 세션은 저장되지 않습니다.",
      })
      : writable
        ? notice("warn", "migration-failed", {
          en: "CONNECT Code copied this workspace's earlier data but could not record it. Earlier data stays where it was.",
          ko: "CONNECT Code 가 이 작업공간의 이전 데이터를 복사했지만 기록을 남기지 못했습니다. 이전 데이터는 원래 자리에 그대로 있습니다.",
        }, { reason })
        : notice("warn", "migration-failed", {
          en: "CONNECT Code could not finish preparing this workspace's data folder. This session will not be saved; earlier data stays where it was.",
          ko: "CONNECT Code 가 이 작업공간의 데이터 폴더 준비를 끝내지 못했습니다. 이번 세션은 저장되지 않으며, 이전 데이터는 원래 자리에 그대로 있습니다.",
        }, { reason });
  ctx.notices.push(failure);
  const dataDir = writable && centralDir !== undefined ? centralDir : nonPersistentDir(ctx);
  return { ...baseResult(ctx, dataDir), state: "unavailable", writable, unavailableReason: reason };
}

function internalErrorResult(workspaceRoot: string, options: PrepareOptions): PrepareResult {
  const ctx: Context = { root: path.resolve(workspaceRoot), options, limits: limitsOf(options), deps: options.deps ?? {}, notices: [] };
  return unavailable(ctx, "internal-error");
}

/** 결정 7 — OS 임시 폴더의 휘발성 폴더. 작업공간에는 절대 쓰지 않는다. 그마저 안 되면 저장 없이(`unavailable`, writable=false). */
async function volatileResult(ctx: Context, cause: "data-root-unwritable" | "identity-mismatch", blocked?: { root: string; source: DataRootSource }): Promise<PrepareResult> {
  let dir: string | undefined;
  try {
    dir = volatileFallbackDir(ctx.root, ctx.deps);
  } catch {
    dir = undefined;
  }
  if (cause === "identity-mismatch") {
    ctx.notices.push(notice("warn", "identity-mismatch", {
      en: "The data folder chosen for this workspace belongs to a different workspace; using a temporary folder instead.",
      ko: "이 작업공간용으로 고른 데이터 폴더가 다른 작업공간의 것입니다. 대신 임시 폴더를 씁니다.",
    }));
  }
  if (dir && (await probeWritableDir(dir, ctx.limits.probeTimeoutMs))) {
    ctx.notices.push(notice("warn", "data-root-unwritable", volatileMessage(blocked, ctx.deps), {
      location: displayDataPath(dir, ctx.deps),
      ...(blocked ? { blocked: displayDataPath(blocked.root, ctx.deps), cause: blocked.source } : {}),
    }));
    return { ...baseResult(ctx, dir), state: "volatile", writable: true };
  }
  return unavailable(ctx, "no-writable-location");
}

/**
 * 휘발성 폴더 안내 — **막힌 경로와 원인이 어느 쪽인지** 말한다(4차 QA Q4-22). 예전 문구는 원인이 `CONNECT_CODE_DATA_DIR` 여도
 * "홈 폴더에 쓸 수 없어" 로 읽혔고, 대처를 말하지 않았다.
 */
function volatileMessage(blocked: { root: string; source: DataRootSource } | undefined, deps: DataPathDeps): Notice["message"] {
  const where = blocked ? displayDataPath(blocked.root, deps) : "";
  if (blocked?.source === "env") {
    return {
      en: `CONNECT Code cannot write to the folder set in ${DATA_DIR_ENV} (${where}). This session is stored in a temporary folder and may be lost. Fix that folder's permissions or change ${DATA_DIR_ENV}.`,
      ko: `${DATA_DIR_ENV} 로 정한 폴더(${where})에 쓸 수 없습니다. 이번 세션은 임시 폴더에 저장되며 사라질 수 있습니다. 그 폴더의 권한을 고치거나 ${DATA_DIR_ENV} 를 바꾸세요.`,
    };
  }
  if (blocked?.source === "home") {
    return {
      en: `CONNECT Code cannot create or write its data folder in the home folder (${where}). This session is stored in a temporary folder and may be lost. Fix the home folder, or set ${DATA_DIR_ENV} to a writable folder.`,
      ko: `홈 폴더 아래 CONNECT Code 데이터 폴더(${where})를 만들거나 쓸 수 없습니다. 이번 세션은 임시 폴더에 저장되며 사라질 수 있습니다. 홈 폴더를 고치거나 ${DATA_DIR_ENV} 를 쓸 수 있는 폴더로 정하세요.`,
    };
  }
  return {
    en: "CONNECT Code cannot write to its data folder. This session is stored in a temporary folder and may be lost.",
    ko: "CONNECT Code 데이터 폴더에 쓸 수 없습니다. 이번 세션은 임시 폴더에 저장되며 사라질 수 있습니다.",
  };
}

/** 비동기 + 시간 제한 — 만들고(있으면 그대로) 실제로 파일 하나를 써 본다. 시간 초과 · 오류는 "쓸 수 없음". */
async function probeWritableDir(dir: string, timeoutMs: number): Promise<boolean> {
  const work = (async () => {
    await mkdir(dir, { recursive: true });
    return await directoryIsWritable(dir);
  })().catch(() => false);
  const outcome = await withTimeout(work, timeoutMs);
  return outcome === true;
}

async function withTimeout<T>(work: Promise<T>, ms: number): Promise<T | "timeout"> {
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<"timeout">((resolve) => {
    timer = setTimeout(() => resolve("timeout"), ms);
    timer.unref?.();
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

function notice(level: Notice["level"], code: NoticeCode, message: Notice["message"], data?: Notice["data"]): Notice {
  return data ? { level, code, message, data } : { level, code, message };
}

// ---------------------------------------------------------------------------------------------------------------------
// manifest

type ManifestRead = { kind: "ok"; manifest: WorkspaceManifest } | { kind: "missing" } | { kind: "corrupt"; raw: string } | { kind: "error" };

async function readManifestFile(file: string): Promise<ManifestRead> {
  let raw: string;
  try {
    raw = await readFile(file, "utf8");
  } catch (error) {
    return errorCode(error) === "ENOENT" ? { kind: "missing" } : { kind: "error" };
  }
  try {
    const parsed: unknown = JSON.parse(raw.replace(/^﻿/, ""));
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return { kind: "corrupt", raw };
    return { kind: "ok", manifest: parsed as WorkspaceManifest };
  } catch {
    return { kind: "corrupt", raw };
  }
}

type EnsuredManifest = { kind: "ok"; manifest: WorkspaceManifest } | { kind: "mismatch" } | { kind: "error" };

/** `workspace.json` 이 있으면 보존하고(정체성만 확인), 없으면 원자적으로 만든다(덮지 않음 — 경쟁하면 먼저 쓴 것이 이긴다). */
async function ensureManifest(ctx: Context, lookup: WorkspaceDataLookup): Promise<EnsuredManifest> {
  const file = path.join(lookup.dir, WORKSPACE_MANIFEST_NAME);
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const read = await readManifestFile(file);
    if (read.kind === "ok") {
      const recorded = read.manifest.normalizedRoot;
      if (typeof recorded === "string" && normalizeWorkspaceRoot(recorded) !== lookup.normalizedRoot) return { kind: "mismatch" };
      if (typeof recorded === "string") return { kind: "ok", manifest: read.manifest };
      // 정체성 없는 manifest(형식이 다른 기록) — 손상과 같게 보관하고 새로 쓴다.
      await quarantineCorruptFile(file).catch(() => undefined);
      continue;
    }
    if (read.kind === "error") return { kind: "error" };
    if (read.kind === "corrupt") {
      const archived = await quarantineCorruptFile(file, read.raw).catch(() => "failed" as const);
      if (archived === "failed") return { kind: "error" };
      continue;
    }
    const manifest: WorkspaceManifest = {
      schema: MANIFEST_SCHEMA,
      key: lookup.key,
      normalizedRoot: lookup.normalizedRoot,
      ...(await realRootOf(ctx.root)),
      slug: lookup.slug,
      appVersion: ctx.options.appVersion ?? CONNECT_CODE_VERSION,
      createdAt: new Date().toISOString(),
    };
    const tmp = `${file}.${process.pid}.${randomUUID()}.tmp`;
    try {
      await writeFile(tmp, JSON.stringify(manifest, null, 2), "utf8");
      const placed = await placeFileNoOverwrite(tmp, file);
      if (placed === "placed") return { kind: "ok", manifest };
    } catch {
      return { kind: "error" };
    } finally {
      await unlink(tmp).catch(() => undefined);
    }
  }
  return { kind: "error" };
}

async function realRootOf(root: string): Promise<{ realRoot?: string }> {
  const resolved = await withTimeout(realpath(root).catch(() => undefined), REALPATH_TIMEOUT_MS);
  return typeof resolved === "string" ? { realRoot: resolved } : {};
}

/**
 * manifest 의 `migration` 을 형식 검사해 읽는다 — 손으로 고쳤거나 다른 판이 쓴 기록에서 배열이 빠져도 던지지 않는다.
 * 상태를 모르는 기록은 없는 것으로 본다(그러면 잠금 안에서 다시 이주하고, 대상이 있으면 덮지 않으므로 무해하다).
 */
function migrationRecordOf(manifest: WorkspaceManifest): MigrationRecord | undefined {
  const raw = manifest.migration as unknown;
  if (typeof raw !== "object" || raw === null) return undefined;
  const value = raw as Record<string, unknown>;
  const state = value.state;
  if (state !== "done" && state !== "done-with-skips" && state !== "none-needed") return undefined;
  const list = <T>(field: string, valid: (item: unknown) => boolean): T[] => (Array.isArray(value[field]) ? (value[field] as unknown[]).filter(valid) as T[] : []);
  const named = (item: unknown) => typeof item === "object" && item !== null && typeof (item as { name?: unknown }).name === "string";
  const text = (field: string) => (typeof value[field] === "string" ? (value[field] as string) : "");
  return {
    state,
    at: text("at"),
    appVersion: text("appVersion"),
    runs: typeof value.runs === "number" && Number.isFinite(value.runs) ? value.runs : 1,
    ...(typeof value.reason === "string" ? { reason: value.reason } : {}),
    sourceFingerprint: text("sourceFingerprint"),
    sourceStamp: text("sourceStamp"),
    copied: list<CopiedItem>("copied", named),
    skipped: list<SkippedItem>("skipped", named),
    excluded: list<ExcludedItem>("excluded", named),
    retryOnStart: list<string>("retryOnStart", (item) => typeof item === "string"),
  };
}

function isFinal(record: MigrationRecord): boolean {
  return record.state === "done" || record.state === "done-with-skips" || record.state === "none-needed";
}

function summaryOf(record: MigrationRecord): MigrationSummary {
  return {
    copied: record.copied ?? [],
    skipped: record.skipped ?? [],
    excluded: record.excluded ?? [],
    fingerprint: record.sourceFingerprint ?? "",
    retryOnStart: record.retryOnStart ?? [],
  };
}

// ---------------------------------------------------------------------------------------------------------------------
// 잠금

/** 이 프로세스가 지금 잡고 있는 이주 잠금 — 같은 pid 가 적힌 잠금이 여기 없으면 지난 프로세스(pid 재사용)의 남은 잠금이다. */
const heldLocks = new Set<string>();

/**
 * `heldLocks` 의 키. 같은 잠금을 다른 표기(`a/../x` · Windows 대소문자)로 부르면 "우리가 잡지 않은 우리 pid 의 잠금" 으로 읽혀
 * 자기 잠금을 넘겨받았다(2026-11-19 독립 검토). 그래서 넣기 · 찾기 · 빼기 모두 이 키로 한다.
 */
function heldLockKey(lockPath: string): string {
  const resolved = path.resolve(lockPath);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

function processIsAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM: 있지만 신호 권한이 없다(다른 사용자) — 살아 있음으로 읽는다(AGENTS.md §8.3.6 "죽었다고 기록하기 전에").
    return errorCode(error) !== "ESRCH";
  }
}

function pidOfLock(raw: string): number | undefined {
  try {
    const pid = (JSON.parse(raw) as { pid?: unknown }).pid;
    return typeof pid === "number" && Number.isSafeInteger(pid) && pid > 0 ? pid : undefined;
  } catch {
    return undefined;
  }
}

/**
 * `AtomicFile.acquireFileLock` 은 mtime 이 30초 넘고 pid 가 죽은 잠금만 깬다 — 방금 죽은 프로세스의 잠금은 30초 동안 막고, pid 가 재사용돼
 * 무관한 살아 있는 프로세스를 가리키면 영영 깨지 않는다. 이주 잠금은 다음이면 넘겨받는다:
 * - pid 가 죽었다(나이 무관), 또는 이 프로세스의 pid 인데 우리가 잡은 것이 아니다(지난 프로세스가 같은 pid 였다).
 * - **mtime 이 `MIGRATION_LOCK_STALE_MS`(10분)보다 오래됐다** — pid 가 살아 있어도(검토 RV-s2s5 M2: 크래시 + pid 재사용). 주인은
 *   `MIGRATION_LOCK_HEARTBEAT_MS` 마다 mtime 을 갱신하므로 살아 있는 이주의 잠금은 늙지 않는다. pid 의 시작 시각은 Node 가 플랫폼 공통으로
 *   주지 않아 쓰지 않는다.
 * pid 를 아직 쓰지 않은 젊은 잠금(빈 내용)은 판정하지 않는다 — 막 만든 잠금일 수 있다. 넘겨받기는 rename-claim 이고, 옮긴 것의 내용이
 * 판정한 내용과 다르면(그 사이 새 잠금이 생겼다) 되돌린다.
 */
async function breakStaleMigrationLock(lockPath: string): Promise<void> {
  const raw = await readFile(lockPath, "utf8").catch(() => undefined);
  if (raw === undefined) return;
  const info = await stat(lockPath).catch(() => undefined);
  if (!info) return;
  const aged = Date.now() - info.mtimeMs > MIGRATION_LOCK_STALE_MS;
  const pid = pidOfLock(raw);
  const ours = pid === process.pid;
  if (ours && heldLocks.has(heldLockKey(lockPath))) return;
  const deadOwner = pid !== undefined && (ours || !processIsAlive(pid));
  if (!aged && !deadOwner) return;
  const claim = `${lockPath}.stale.${process.pid}.${Date.now()}.${randomUUID().slice(0, 8)}`;
  try {
    await rename(lockPath, claim);
  } catch {
    return;
  }
  const claimed = await readFile(claim, "utf8").catch(() => "");
  if (claimed !== raw) {
    // 읽은 뒤 다른 프로세스가 새 잠금을 만들었고 그것을 옮겼다 — 비어 있으면 되돌린다(덮지 않음).
    await link(claim, lockPath).catch(() => undefined);
  }
  await unlink(claim).catch(() => undefined);
}

function touchLock(lockPath: string): void {
  const now = new Date();
  utimes(lockPath, now, now).catch(() => undefined);
}

/**
 * 이주 잠금을 잡는다(나이 · 죽은 주인 넘겨받기 + 하트비트). `waitMs` 안에 못 잡으면 `"timeout"`.
 * 데스크톱의 데스크톱 전용 상태 이주(`desktop/src/agent/desktopStateMigration.ts`)도 같은 규칙을 쓰려고 내보낸다.
 * **재진입하지 않는다:** 이 프로세스가 이미 쥔 잠금(표기가 달라도 같은 파일)을 다시 잡으면 기다리지 않고 곧바로 `"timeout"` 이다 —
 * 같은 프로세스 안에서는 놓일 때까지 기다리는 쪽이 아니라 호출 순서를 맞추는 쪽(예: `prepareWorkspaceData` 의 진행 중 Promise 공유)이 책임진다.
 */
export async function acquireMigrationLock(lockPath: string, waitMs: number): Promise<FileLock | "timeout"> {
  const key = heldLockKey(lockPath);
  if (heldLocks.has(key)) return "timeout";
  const deadline = Date.now() + waitMs;
  for (;;) {
    await breakStaleMigrationLock(lockPath);
    const lock = await acquireFileLock(lockPath);
    if (lock) {
      heldLocks.add(key);
      // 살아 있는 이주의 잠금이 나이 상한으로 깨지지 않게 mtime 을 갱신한다(프로세스 종료를 막지 않게 unref).
      const heartbeat = setInterval(() => touchLock(lockPath), MIGRATION_LOCK_HEARTBEAT_MS);
      heartbeat.unref?.();
      return {
        async release() {
          clearInterval(heartbeat);
          heldLocks.delete(key);
          await lock.release();
        },
      };
    }
    if (Date.now() >= deadline) return "timeout";
  }
}

// ---------------------------------------------------------------------------------------------------------------------
// 이주

async function migrateUnderLock(ctx: Context, lookup: WorkspaceDataLookup, migrateAllowed: boolean): Promise<PrepareResult> {
  const dataDir = lookup.dir;
  const lockPath = path.join(dataDir, MIGRATION_LOCK_NAME);
  let lock: FileLock | "timeout";
  try {
    lock = await acquireMigrationLock(lockPath, ctx.limits.lockWaitMs);
  } catch {
    return unavailable(ctx, "lock-failed");
  }
  if (lock === "timeout") return unavailable(ctx, "lock-timeout");
  try {
    await ctx.options.testHooks?.afterLockAcquired?.();
    const manifestPath = path.join(dataDir, WORKSPACE_MANIFEST_NAME);
    const reread = await readManifestFile(manifestPath);
    if (reread.kind !== "ok") return unavailable(ctx, "manifest-unreadable");
    const manifest = reread.manifest;
    const previous = migrationRecordOf(manifest);
    // 잠금을 기다리는 동안 다른 프로세스가 끝냈다.
    if (!ctx.options.again && previous && isFinal(previous) && previous.retryOnStart.length === 0) {
      return { ...baseResult(ctx, dataDir), state: "ready", writable: true, migration: summaryOf(previous) };
    }
    await removeDeadStaging(dataDir);

    const now = new Date().toISOString();
    const appVersion = ctx.options.appVersion ?? CONNECT_CODE_VERSION;
    if (!migrateAllowed) {
      const record: MigrationRecord = {
        state: "none-needed", at: now, appVersion, runs: (previous?.runs ?? 0) + 1, reason: lookup.legacy.migrate ? "inside-data-root" : lookup.legacy.reason,
        sourceFingerprint: "", sourceStamp: "", copied: [], skipped: [], excluded: [], retryOnStart: [],
      };
      if (!(await writeManifest(manifestPath, { ...manifest, migration: record }))) return unavailable(ctx, "manifest-write-failed", dataDir);
      return { ...baseResult(ctx, dataDir), state: "none-needed", writable: true, migration: summaryOf(record) };
    }

    const retryOnly = !ctx.options.again && previous !== undefined && isFinal(previous) && previous.retryOnStart.length > 0;
    const scan = await scanLegacy(ctx, lookup);
    const stamp = await legacyStamp(ctx, lookup);
    // 4차 QA Q4-07: 수동 재이주(`again`)는 앞 이주의 기록을 안다 — 이미 옮긴 항목은 "건너뜀" 이 아니라 "이미 있음" 이고, 그 항목에서 앞 이주
    // 뒤에 생긴 파일만 채운다(`copyPlans` 머리말).
    const prior = ctx.options.again && previous && isFinal(previous) ? previous : undefined;
    const outcome = await copyPlans(ctx, dataDir, scan, retryOnly && previous ? new Set(previous.retryOnStart) : undefined, prior, now);
    // 자동 재시도는 시작 횟수로 묶는다 — 판별이 계속 "작성자 있음" 이면(읽을 수 없는 폴더 등) 무한히 다시 하지 않는다.
    if ((previous?.runs ?? 0) + 1 >= MIGRATION_MAX_START_RETRIES) outcome.retryOnStart = [];

    let copied = outcome.copied;
    if (prior) {
      // 처음의 복사 기록(크기 · 파일 수)을 0 으로 덮지 않는다 — 이번에 다루지 않은 앞 항목(원본을 지운 것 등)도 기록에 남긴다.
      const handled = new Set(copied.map((item) => item.name));
      copied = [...copied, ...prior.copied.filter((item) => !handled.has(item.name))];
    }
    let skipped = [...scan.skips, ...outcome.skipped];
    let excluded = scan.excluded;
    let fingerprint = scan.fingerprint;
    let sourceStamp = stamp;
    if (retryOnly && previous) {
      // 재시도는 남은 항목만 — 처음 이주의 기록과 지문은 그대로 둔다(그 사이 구버전이 쓴 것을 조용히 흡수하지 않게).
      const retried = new Set(previous.retryOnStart);
      copied = [...previous.copied, ...outcome.copied];
      skipped = [...previous.skipped.filter((item) => !retried.has(item.name)), ...outcome.skipped];
      excluded = previous.excluded;
      fingerprint = previous.sourceFingerprint;
      sourceStamp = previous.sourceStamp;
    }
    skipped = capList(skipped);
    const nothing = scan.present === 0 && skipped.length === 0;
    const record: MigrationRecord = {
      state: nothing ? "none-needed" : skipped.length > 0 ? "done-with-skips" : "done",
      // 검토 M3: 자동 재시도는 처음 이주의 시각을 그대로 둔다(항목별 복사 시각은 `copiedAt`).
      at: retryOnly && previous?.at ? previous.at : now,
      appVersion,
      runs: (previous?.runs ?? 0) + 1,
      sourceFingerprint: fingerprint,
      sourceStamp,
      copied,
      skipped,
      excluded: capExcluded(excluded),
      retryOnStart: outcome.retryOnStart,
    };
    if (!(await writeManifest(manifestPath, { ...manifest, migration: record }))) return unavailable(ctx, "manifest-write-failed", dataDir);

    const summary = summaryOf(record);
    if (nothing) return { ...baseResult(ctx, dataDir), state: "none-needed", writable: true, migration: summary };
    pushMigrationNotices(ctx, dataDir, outcome.copied, skipped, outcome.retryOnStart, scan.legacyLink);
    // 다시 옮겼는데 새로 복사한 것도 건너뛴 것도 없다 — 이미 옮겨져 있다(Q4-07). "복사했다" 로 말하지 않는다.
    const copiedNow = outcome.copied.some((item) => !item.alreadyPresent && item.files > 0);
    const state: PrepareState = skipped.length > 0 ? "migrated-with-skips" : prior && !copiedNow ? "ready" : "migrated";
    return { ...baseResult(ctx, dataDir), state, writable: true, migration: summary, ...(prior ? { again: { copiedNow } } : {}) };
  } catch {
    return unavailable(ctx, "internal-error");
  } finally {
    await lock.release().catch(() => undefined);
  }
}

async function writeManifest(file: string, manifest: WorkspaceManifest): Promise<boolean> {
  try {
    await writeJsonAtomic(file, manifest);
    return true;
  } catch {
    return false;
  }
}

function capList(items: SkippedItem[]): SkippedItem[] {
  if (items.length <= RECORD_LIST_MAX) return items;
  return [...items.slice(0, RECORD_LIST_MAX - 1), { name: `+${items.length - RECORD_LIST_MAX + 1}`, reason: "list-truncated" }];
}

function capExcluded(items: ExcludedItem[]): ExcludedItem[] {
  return items.slice(0, RECORD_LIST_MAX);
}

function pushMigrationNotices(ctx: Context, dataDir: string, copied: CopiedItem[], skipped: SkippedItem[], retry: string[], legacyLink: boolean): void {
  const location = displayDataPath(dataDir, ctx.deps);
  // Q4-07: 이번에 실제로 복사한 것이 있을 때만 "복사했다" 고 말한다 — 이미 있던 항목(재이주 · 강제 종료 뒤)만이면 말하지 않는다.
  if (copied.some((item) => !item.alreadyPresent && item.files > 0)) {
    ctx.notices.push(notice("info", "migrated", {
      en: "CONNECT Code copied this workspace's earlier data to its data folder. The originals were left in place.",
      ko: "CONNECT Code 가 이 작업공간의 이전 데이터를 데이터 폴더로 복사했습니다. 원본은 그대로 두었습니다.",
    }, {
      location,
      items: copied.length,
      files: copied.reduce((sum, item) => sum + item.files, 0),
      bytes: copied.reduce((sum, item) => sum + item.bytes, 0),
    }));
  }
  if (legacyLink) {
    ctx.notices.push(notice("warn", "legacy-link-ignored", {
      en: "The workspace's .connect-code folder is a link or junction, so it was not copied.",
      ko: "작업공간의 .connect-code 폴더가 링크 또는 정션이라 복사하지 않았습니다.",
    }));
  }
  const real = skipped.filter((item) => item.reason !== "live-writer");
  if (real.length > 0) {
    // Q4-07: 실제 사유만 사람 말로 적는다 — 예전에는 사유가 무엇이든 "(링크, 크기 상한, 사용 중인 파일)" 이었다.
    const reasons = [...new Set(real.map((item) => item.reason))];
    const say = (language: "en" | "ko") => reasons.slice(0, 4).map((reason) => skipReasonText(reason, language)).join(language === "ko" ? ", " : "; ");
    ctx.notices.push(notice("warn", "migrated-with-skips", {
      en: `Some earlier data was not copied (${say("en")}). The originals were left in place.`,
      ko: `이전 데이터 일부는 복사하지 않았습니다(${say("ko")}). 원본은 그대로 두었습니다.`,
    }, { location, skipped: real.slice(0, 10).map((item) => `${item.name} (${skipReasonText(item.reason, "en")})`) }));
  }
  if (retry.length > 0) {
    // Q4-15: 표지가 남은 이유를 확신할 수 없어 옮기지 않았을 때 사용자가 풀 방법을 말한다.
    ctx.notices.push(notice("info", "migration-retry-pending", {
      en: "Another program seems to be using the earlier context store (.connect-code/context-store has open.<number> files), so it will be copied on a later start. If no other CONNECT Code window, CLI or app is running, those files are leftovers of a closed program: delete the open.<number> files there, then run /storage migrate.",
      ko: "다른 프로그램이 이전 컨텍스트 저장소를 쓰는 것으로 보여(.connect-code/context-store 에 open.<숫자> 파일이 있음) 다음 시작 때 다시 복사합니다. 다른 CONNECT Code 창 · CLI · 앱이 떠 있지 않다면 그 파일은 닫힌 프로그램이 남긴 것입니다 — 그 open.<숫자> 파일을 지운 뒤 /storage migrate 를 실행하세요.",
    }, { items: retry }));
  }
}

/**
 * 이주가 만드는 스테이징 이름 `<접두사><pid>` — pid 는 0 으로 시작하지 않는 10자리 이하 숫자(이주는 `process.pid` 를 그대로 붙인다).
 * 접두사는 상수에서 만든다(이름 규칙이 두 곳으로 갈라지지 않게).
 */
const STAGING_NAME_PATTERN = new RegExp(`^${MIGRATION_STAGING_PREFIX.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}([1-9]\\d{0,9})$`);

/** 데이터 폴더의 `.migrating-<pid>` 중 주인이 죽었거나(또는 이 pid 인데 지금 쓰는 것이 아닌) 것을 지운다. 잠금 안에서만 부른다. */
async function removeDeadStaging(dataDir: string): Promise<void> {
  const entries = await readdir(dataDir, { withFileTypes: true }).catch(() => []);
  for (const entry of entries) {
    // 이주가 만든 이름(`.migrating-<pid>`)만 본다. 접두사만 맞추면 다른 이름(예: 다른 호스트의 임시 폴더)이 pid 를 못 읽어(NaN) "죽음" 으로
    // 판정되고, 그 주인이 쓰는 중에 지워졌다(데스크톱 이주 독립 검토 HIGH-1).
    const match = STAGING_NAME_PATTERN.exec(entry.name);
    if (!match) continue;
    const pid = Number(match[1]);
    const dead = !Number.isSafeInteger(pid) || pid <= 0 || pid === process.pid || !processIsAlive(pid);
    if (dead) await rm(path.join(dataDir, entry.name), { recursive: true, force: true }).catch(() => undefined);
  }
}

// ---------------------------------------------------------------------------------------------------------------------
// 복사 매트릭스 (DESIGN §3-3)

type ItemKind = "file" | "tree" | "log-products" | "sessions" | "context-store";

interface ItemSpec {
  /** manifest 에 남는 원천 이름(작업공간 기준, `/`). */
  id: string;
  source: string;
  /** 데이터 폴더 기준 대상 조각. */
  target: string[];
  kind: ItemKind;
  /** `connect-data:` 로 모델이 읽게 되는 항목 — 하드링크(`nlink>1`)를 받지 않는다(S0 읽기 예외 규칙과 같은 기준). */
  modelReadable?: boolean;
}

const LEGACY_JSON_FILES = [
  "goals.json", "plans.json", "multi-edit.json", "agents.json", "worker-tasks.json", "execution-journal.json",
  "token-calibration.json", "server-capabilities.json", "context-windows.json",
];
const LEGACY_TREES = ["omc", "undo", "backups", "attachments", "browser", "comfy"];
const MODEL_READABLE = new Set(["attachments", "browser", "comfy"]);

/** 매트릭스가 다루는 최상위 이름 — 나머지는 `excluded` 로 기록만 한다. */
const HANDLED_TOP_LEVEL = new Set([...LEGACY_JSON_FILES, ...LEGACY_TREES, "logs", "context-store", "sessions", "skills"].map((name) => name.toLowerCase()));

/** 이주하지 않는 최상위 이름과 사유(§3-3 제외 목록). `skills` 는 generated 만 따로 옮기고 나머지는 사용자 파일이다. */
const EXCLUDED_TOP_LEVEL: Array<[RegExp, ExclusionReason]> = [
  [/^(settings\.json|plan-template\.md|current-plan\.md|comfy-workflows)$/i, "user-file"],
  [/^trust\.json$/i, "security"],
  [/^worktrees$/i, "worktree"],
  [/^plan-graph-checkpoints\.json$/i, "global-store"],
  [/^(cowork|desktop-sessions)$/i, "desktop"],
  [/^vs2022-/i, "vs2022-host"],
];

/** 어디서든 옮기지 않는 일시 파일(잠금 · 원자 쓰기 임시 · 열기 표지 · lease · 정리 계획 · probe). 기록하지 않는다. */
function isTransientName(name: string): boolean {
  return /\.(lock|tmp)$/i.test(name)
    || /^open\./i.test(name)
    || /\.run-lease\.json$/i.test(name)
    || /^\.gitignore$/i.test(name)
    || /^node_modules$/i.test(name)
    || /^\.write-probe\./i.test(name)
    || /\.lock\.stale\./i.test(name)
    || /^\.prune-plan\.json$/i.test(name);
}

const LATEST_SESSION = /^latest(?:-[A-Za-z0-9_-]{1,64})?\.json$/i;
const CASELESS = process.platform === "win32" || process.platform === "darwin";

/** `<ws>/LOG` 안에서 제품 로그가 있을 수 있는 디렉터리인가 — `(agents/<x>/){0,8}` 뒤의 `agents` · `<x>` · `evidence`. 사용자 폴더로 내려가지 않는다. */
function isProductLogDir(segments: readonly string[]): boolean {
  const same = (a: string, b: string) => (CASELESS ? a.toLowerCase() === b.toLowerCase() : a === b);
  let index = 0;
  let pairs = 0;
  while (index < segments.length && same(segments[index] ?? "", "agents")) {
    if (index + 1 >= segments.length) return pairs < 8;
    index += 2;
    pairs += 1;
  }
  if (pairs > 8) return false;
  if (index === segments.length) return true;
  return index === segments.length - 1 && same(segments[index] ?? "", "evidence");
}

function buildItems(ctx: Context): ItemSpec[] {
  const legacy = legacyWorkspaceStateDir(ctx.root);
  const at = (...segments: string[]) => path.join(legacy, ...segments);
  const items: ItemSpec[] = LEGACY_JSON_FILES.map((name) => ({ id: `.connect-code/${name}`, source: at(name), target: [name], kind: "file" }));
  // 기억 로그는 실행 쪽과 **같은 판정**(`resolveMemoryLogSetting`)의 상대 경로로 옮긴다 — 실행 쪽이 그 자리를 읽으므로 같은 자리에 놓여야 이어진다.
  // 기본값이 아닌 경로는 1.8.0 에서 옮기지 않아, 기존 기록이 알림 없이 끊기고 새 파일이 시작됐다(2026-11-12). 잘못된 값(절대 · 드라이브 · `..` ·
  // 안전하지 않은 이름)이면 실행 쪽이 기본값으로 물러나므로 여기서도 기본값의 `<ws>/memory.md` 를 옮긴다(4차 QA Q4-03~05). 작업공간 밖을 읽거나
  // 데이터 폴더 밖에 쓰는 길은 판정이 막는다(`containedPath` 가 2차 방어다).
  const memoryTarget = resolveMemoryLogSetting(ctx.options.memoryLongTermPath).segments;
  items.push({ id: memoryTarget.join("/"), source: path.join(ctx.root, ...memoryTarget), target: memoryTarget, kind: "file" });
  items.push({ id: ".connect-code/sessions", source: at("sessions"), target: [LEGACY_SESSIONS_TARGET], kind: "sessions" });
  items.push({ id: ".connect-code/omc", source: at("omc"), target: ["omc"], kind: "tree" });
  items.push({ id: ".connect-code/skills/generated", source: at("skills", "generated"), target: ["skills-generated"], kind: "tree" });
  for (const name of LEGACY_TREES.filter((tree) => tree !== "omc")) {
    items.push({ id: `.connect-code/${name}`, source: at(name), target: [name], kind: "tree", modelReadable: MODEL_READABLE.has(name) });
  }
  items.push({ id: "LOG", source: legacyLogsDir(ctx.root), target: ["logs"], kind: "log-products" });
  items.push({ id: ".connect-code/logs", source: at("logs"), target: ["logs", LEGACY_CONNECT_LOGS_TARGET], kind: "tree" });
  items.push({ id: ".connect-code/context-store", source: at("context-store"), target: ["context-store"], kind: "context-store" });
  return items;
}

interface PlannedFile {
  rel: string[];
  source: string;
  size: number;
  mtimeMs: number;
  atimeMs: number;
  ino: number;
  /** `nlink>1` 인 일반 파일의 `<dev>:<ino>` 와 링크 수 — 바깥 하드링크 판정(검토 M6). */
  linkKey?: string;
  nlink?: number;
}

interface ItemPlan {
  spec: ItemSpec;
  present: boolean;
  isFile: boolean;
  files: PlannedFile[];
  dirs: string[][];
  bytes: number;
  abort?: SkipReason;
}

interface LegacyScan {
  plans: ItemPlan[];
  /** 항목 안에서 건너뛴 것(링크 · 이름 · 하드링크 등). 항목 전체를 건너뛴 것은 `plan.abort`. */
  skips: SkippedItem[];
  excluded: ExcludedItem[];
  fingerprint: string;
  /** 원천이 하나라도 있었던 항목 수. */
  present: number;
  legacyLink: boolean;
}

function label(id: string, rel: readonly string[]): string {
  const text = [id, ...rel].join("/").replace(/[\u0000-\u001f\u007f]/g, "?");
  return text.length > LABEL_MAX_CHARS ? `${text.slice(0, LABEL_MAX_CHARS - 1)}…` : text;
}

function reasonFromError(error: unknown): SkipReason {
  const code = errorCode(error);
  if (code === "EBUSY") return "busy";
  if (code === "EACCES" || code === "EPERM") return "access-denied";
  if (code === "ENOSPC") return "disk-full";
  if (code === "ECHANGED") return "changed";
  return "io-error";
}

function errorCode(error: unknown): string | undefined {
  const code = (error as { code?: unknown } | undefined)?.code;
  return typeof code === "string" ? code : undefined;
}

/** `lstat` 결과에서 쓰는 부분(저장소의 `src/types/node-shim.d.ts` 가 좁힌 모양). */
type EntryInfo = { isDirectory(): boolean; isFile(): boolean; isSymbolicLink(): boolean; mtimeMs: number; size: number; dev: number; ino: number; mode: number };

/** shim 에 없는 `Stats` 숫자 필드(`nlink` · `atimeMs`) — 실행 시에는 있다. 없으면 0. */
function extraNumber(info: EntryInfo, field: "nlink" | "atimeMs"): number {
  const value = (info as unknown as Record<string, unknown>)[field];
  return typeof value === "number" || typeof value === "bigint" ? Number(value) : 0;
}

async function lstatOrUndefined(target: string): Promise<EntryInfo | undefined> {
  try {
    return await lstat(target);
  } catch (error) {
    if (errorCode(error) === "ENOENT" || errorCode(error) === "ENOTDIR") return undefined;
    throw error;
  }
}

/** 레거시 원천을 계획한다 — 읽기(`lstat` · `readdir`)만. 같은 함수가 이주와 "구버전이 썼나" 판정 둘 다에 쓰인다(지문이 같은 규칙에서 나온다). */
async function scanLegacy(ctx: Context, lookup: WorkspaceDataLookup): Promise<LegacyScan> {
  const skips: SkippedItem[] = [];
  const fingerprint = createHash("sha256");
  const budget = { files: 0, bytes: 0 };
  const plans: ItemPlan[] = [];
  let present = 0;

  const legacy = legacyWorkspaceStateDir(ctx.root);
  const legacyInfo = await lstatOrUndefined(legacy).catch(() => undefined);
  const legacyLink = legacyInfo !== undefined && !legacyInfo.isDirectory() && legacyInfo.isSymbolicLink();
  if (legacyLink) skips.push({ name: ".connect-code", reason: "link" });
  const legacyUsable = legacyInfo?.isDirectory() === true;

  for (const spec of buildItems(ctx)) {
    // `<ws>/.connect-code` 가 링크 · 정션이면 그 아래 항목은 보지 않는다(링크를 따라가지 않는다).
    if (!legacyUsable && spec.source.startsWith(legacy + path.sep)) continue;
    const plan = await planItem(ctx, lookup, spec, budget, skips, fingerprint);
    if (plan.present) present += 1;
    plans.push(plan);
  }
  await resolveExactLinkKeys(plans);
  rejectExternalHardlinks(plans, skips);
  const excluded = legacyUsable ? await listExcluded(legacy) : [];
  return { plans, skips, excluded, fingerprint: fingerprint.digest("hex").slice(0, 32), present, legacyLink };
}

/**
 * 하드링크(검토 RV-s2s5 M6). `nlink>1` 인 일반 파일은 그 링크가 **모두 이번 복사 대상 안에** 있을 때만 복사한다 — context-store 의
 * `backups/` 가 blob 을 하드링크로 두는 것처럼 앱이 스스로 만든 링크는 이어지고, 저장소 밖 파일(예: 홈의 비밀 파일)에 건 하드링크는
 * 그 내용을 중앙으로 옮기지 않는다(원본 트리 밖 링크 수 = 전체 링크 수 − 여기서 본 수). 모델이 읽는 항목(attachments · browser · comfy)은
 * 그보다 엄격하게 `nlink>1` 이면 모두 거부한다(`planItem`, S0 읽기 예외 규칙과 같다).
 * 사용자 영향: 작업공간 안에서 사용자가 일부러 바깥 파일과 하드링크로 묶어 둔 앱 데이터는 옮겨지지 않고 `skipped(hardlink)` 로 남는다(원본은 그대로).
 * 단일 파일 항목과 context-store(일관성이 필요한 SQLite 묶음)는 하나라도 걸리면 항목 전체를 건너뛴다(context-store 는 새로 시작, D9).
 */
/**
 * 하드링크 판정의 키를 **정확한** 파일 식별 번호로 다시 잡는다 (2026-11-12).
 *
 * `Stats.ino` 는 JS number 라 2^53 을 넘는 값이 깎인다. NTFS 의 파일 ID 는 늘 그 위다(실측: 파일 400개의 번호가 number 로는 356가지뿐).
 * 깎인 번호가 겹치면 서로 다른 파일이 같은 키로 세어져, 바깥 파일에 건 하드링크가 "링크가 모두 복사 대상 안에 있다" 로 통과했다 —
 * 시험이 부하에서 드물게 흔들린 원인이고, 통과한 경우 바깥 파일의 내용이 데이터 폴더로 복사된다. 링크가 둘 이상인 파일만 다시 읽는다(드물다).
 * 읽지 못하면 누구와도 겹치지 않는 키를 준다 — 본 수가 링크 수보다 적어져 거부된다(닫힌 쪽으로 실패).
 */
async function resolveExactLinkKeys(plans: ItemPlan[]): Promise<void> {
  const exactLstat = lstat as unknown as (target: string, options: { bigint: true }) => Promise<{ dev: bigint; ino: bigint }>;
  let unresolved = 0;
  for (const plan of plans) {
    for (const file of plan.files) {
      if (file.linkKey === undefined) continue;
      try {
        const info = await exactLstat(file.source, { bigint: true });
        file.linkKey = `${info.dev}:${info.ino}`;
      } catch {
        unresolved += 1;
        file.linkKey = `unresolved:${unresolved}`;
      }
    }
  }
}

function rejectExternalHardlinks(plans: ItemPlan[], skips: SkippedItem[]): void {
  const seen = new Map<string, number>();
  for (const plan of plans) for (const file of plan.files) if (file.linkKey) seen.set(file.linkKey, (seen.get(file.linkKey) ?? 0) + 1);
  for (const plan of plans) {
    if (plan.abort) continue;
    const external = plan.files.filter((file) => file.linkKey !== undefined && (seen.get(file.linkKey) ?? 0) < (file.nlink ?? 0));
    if (external.length === 0) continue;
    if (plan.isFile || plan.spec.kind === "context-store") {
      aborted(plan, "hardlink");
      continue;
    }
    const drop = new Set(external);
    for (const file of external) {
      skips.push({ name: label(plan.spec.id, file.rel), reason: "hardlink" });
      plan.bytes -= file.size;
    }
    plan.files = plan.files.filter((file) => !drop.has(file));
    if (plan.files.length === 0) {
      plan.present = false;
      plan.dirs = [];
    }
  }
}

async function listExcluded(legacy: string): Promise<ExcludedItem[]> {
  const names = await readdir(legacy).catch(() => [] as string[]);
  const excluded: ExcludedItem[] = [];
  for (const name of names.sort()) {
    if (isTransientName(name)) continue;
    const known = EXCLUDED_TOP_LEVEL.find(([pattern]) => pattern.test(name));
    if (known) excluded.push({ name: label(".connect-code", [name]), reason: known[1] });
    else if (name.toLowerCase() === "skills") excluded.push({ name: ".connect-code/skills", reason: "user-file" });
    else if (!HANDLED_TOP_LEVEL.has(name.toLowerCase())) excluded.push({ name: label(".connect-code", [name]), reason: "not-app-data" });
  }
  return excluded;
}

async function planItem(
  ctx: Context,
  lookup: WorkspaceDataLookup,
  spec: ItemSpec,
  budget: { files: number; bytes: number },
  skips: SkippedItem[],
  fingerprint: ReturnType<typeof createHash>,
): Promise<ItemPlan> {
  const plan: ItemPlan = { spec, present: false, isFile: spec.kind === "file", files: [], dirs: [], bytes: 0 };
  let rootInfo;
  try {
    rootInfo = await lstatOrUndefined(spec.source);
  } catch (error) {
    plan.present = true;
    plan.abort = reasonFromError(error);
    return plan;
  }
  if (!rootInfo) return plan;
  plan.present = true;
  if (rootInfo.isSymbolicLink()) return aborted(plan, "link");
  if (isInside(spec.source, lookup.dataRoot)) return aborted(plan, "data-root");

  const files = { count: 0 };
  const accept = (rel: string[], source: string, info: EntryInfo): SkipReason | undefined => {
    if (spec.modelReadable && extraNumber(info, "nlink") > 1) {
      skips.push({ name: label(spec.id, rel), reason: "hardlink" });
      return undefined;
    }
    files.count += 1;
    if (budget.files + files.count > ctx.limits.maxFiles) return "too-many-files";
    plan.bytes += Number(info.size);
    if (plan.bytes > ctx.limits.itemMaxBytes) return "size-cap";
    const nlink = extraNumber(info, "nlink");
    plan.files.push({
      rel, source, size: Number(info.size), mtimeMs: Number(info.mtimeMs), atimeMs: extraNumber(info, "atimeMs") || Number(info.mtimeMs), ino: Number(info.ino),
      ...(nlink > 1 ? { linkKey: `${Number(info.dev)}:${Number(info.ino)}`, nlink } : {}),
    });
    fingerprint.update(`${spec.id}/${rel.join("/")}\t${Number(info.size)}\t${Math.trunc(Number(info.mtimeMs))}\n`);
    return undefined;
  };

  if (spec.kind === "file") {
    if (!rootInfo.isFile()) return aborted(plan, "unexpected-type");
    const verdict = accept([], spec.source, rootInfo);
    if (verdict) return aborted(plan, verdict);
  } else {
    if (!rootInfo.isDirectory()) return aborted(plan, "unexpected-type");
    if (spec.kind === "context-store" && (await hasLiveWriter(spec.source))) return aborted(plan, "live-writer");
    const verdict = await walkTree(ctx, lookup, spec, skips, plan, accept);
    if (verdict) return aborted(plan, verdict);
  }
  // 옮길 파일이 없으면(빈 폴더 · 사용자 파일뿐인 `LOG/`) 원천이 없는 것과 같다 — 빈 폴더를 만들거나 "복사함" 으로 알리지 않는다.
  if (plan.files.length === 0) {
    plan.present = false;
    plan.dirs = [];
    return plan;
  }
  if (budget.bytes + plan.bytes > ctx.limits.totalMaxBytes) return aborted(plan, "size-cap");
  budget.bytes += plan.bytes;
  budget.files += plan.files.length;
  return plan;
}

function aborted(plan: ItemPlan, reason: SkipReason): ItemPlan {
  plan.abort = reason;
  plan.files = [];
  plan.dirs = [];
  plan.bytes = 0;
  return plan;
}

/** 직접 순회(`fs.cp` 는 실험적 기능이라 쓰지 않는다). 링크 · 정션 · 특수 파일은 lstat 으로 판정해 건너뛰고 따라가지 않는다. */
async function walkTree(
  ctx: Context,
  lookup: WorkspaceDataLookup,
  spec: ItemSpec,
  skips: SkippedItem[],
  plan: ItemPlan,
  accept: (rel: string[], source: string, info: EntryInfo) => SkipReason | undefined,
): Promise<SkipReason | undefined> {
  const stack: Array<{ dir: string; rel: string[] }> = [{ dir: spec.source, rel: [] }];
  while (stack.length > 0) {
    const next = stack.pop();
    if (!next) break;
    const { dir, rel } = next;
    let names: string[];
    try {
      names = await readdir(dir);
    } catch (error) {
      if (errorCode(error) === "ENOENT") continue;
      return reasonFromError(error);
    }
    names.sort();
    const subdirs: Array<{ dir: string; rel: string[] }> = [];
    for (const name of names) {
      const childRel = [...rel, name];
      if (!isSafeMigrationName(name)) {
        skips.push({ name: label(spec.id, childRel), reason: "unsafe-name" });
        continue;
      }
      if (isTransientName(name)) continue;
      // 세션은 맨 위의 `latest*.json` 만(대화 채택 없음, F3).
      if (spec.kind === "sessions" && !LATEST_SESSION.test(name)) continue;
      const source = path.join(dir, name);
      let info;
      try {
        info = await lstatOrUndefined(source);
      } catch (error) {
        return reasonFromError(error);
      }
      if (!info) continue;
      if (info.isSymbolicLink()) {
        skips.push({ name: label(spec.id, childRel), reason: "link" });
        continue;
      }
      if (isInside(source, lookup.dataRoot)) {
        skips.push({ name: label(spec.id, childRel), reason: "data-root" });
        continue;
      }
      if (info.isDirectory()) {
        if (spec.kind === "sessions") continue;
        if (spec.kind === "log-products" && !isProductLogDir(childRel)) continue;
        if (childRel.length > ctx.limits.maxDepth) return "too-deep";
        plan.dirs.push(childRel);
        subdirs.push({ dir: source, rel: childRel });
        continue;
      }
      if (!info.isFile()) {
        skips.push({ name: label(spec.id, childRel), reason: "special" });
        continue;
      }
      if (spec.kind === "log-products" && !isProductLogName(childRel.join("/"))) continue;
      const verdict = accept(childRel, source, info);
      if (verdict) return verdict;
    }
    // 이름 순서를 지키려고 거꾸로 쌓는다(지문이 순서에 의존하지 않게 하려는 것이 아니라 결정적이게).
    stack.push(...subdirs.reverse());
  }
  return undefined;
}

/** `context-store/open.<pid>` 로 살아 있는 작성자가 있는가 — 읽기만 한다(원본의 죽은 표지를 지우지 않는다). 판별 실패는 "있음". */
async function hasLiveWriter(storeDir: string): Promise<boolean> {
  let names: string[];
  try {
    names = await readdir(storeDir);
  } catch {
    return true;
  }
  for (const name of names) {
    const match = /^open\.(\d+)$/.exec(name);
    if (!match) continue;
    const pid = Number(match[1]);
    if (!Number.isSafeInteger(pid) || pid <= 0) continue;
    // 이 프로세스의 pid 면 보수적으로 "있음"(지난 프로세스가 같은 pid 였을 수도, 이 프로세스가 열었을 수도 있다).
    if (pid === process.pid) return true;
    const foreign = foreignMarkerState(storeDir, pid);
    if (foreign) {
      if (foreign.state === "fresh") return true;
      continue;
    }
    if (processIsAlive(pid) && !(await sameHostMarkerAbandoned(storeDir, pid))) return true;
  }
  return false;
}

/**
 * pid 는 살아 있지만 그 표지의 주인은 아니라고 **확신할 수 있는가** (4차 QA Q4-15 — 강제 종료된 프로세스의 pid 가 무관한 프로세스에 재사용됐다).
 *
 * 쓰는 정보는 표지 안의 것뿐이다. 이 호스트의 표지(`host` 가 있는 표지 — 그 판부터 주인은 `MARKER_REFRESH_MS`(1시간)마다 수정 시각을 갱신한다)가
 * `FOREIGN_MARKER_TTL_MS`(24시간)보다 오래 갱신되지 않았으면 주인이 없다 — 다른 호스트 표지를 만료로 보는 것과 같은 기준이다. 다른 프로세스의
 * 시작 시각은 Node 가 플랫폼 공통으로 주지 않고, Windows 의 `os.uptime()` 기준 부팅 시각은 절전에 흔들릴 수 있어 쓰지 않는다.
 * `host` 가 없는 표지(이전 판 — 갱신하지 않는다) · 읽기 실패 · 링크는 확신할 수 없으므로 거짓(옮기지 않음, AGENTS.md §8.3.6). 그때 안내문이
 * 해결 방법을 말한다(`migration-retry-pending`).
 */
async function sameHostMarkerAbandoned(storeDir: string, pid: number): Promise<boolean> {
  const file = path.join(storeDir, `open.${pid}`);
  try {
    const info = await lstat(file);
    if (!info.isFile()) return false;
    const marker = JSON.parse(await readFile(file, "utf8")) as unknown;
    if (hostRelation(marker) !== "same") return false;
    return Date.now() - Number(info.mtimeMs) > FOREIGN_MARKER_TTL_MS;
  } catch {
    return false;
  }
}

/** 얕은 지문 — 항목 뿌리와 `LOG` · `sessions` 맨 위 항목의 크기 · mtime. 매 시작 값싸게 비교하고, 다를 때만 전체 지문을 다시 잰다. */
async function legacyStamp(ctx: Context, lookup: WorkspaceDataLookup): Promise<string> {
  const hash = createHash("sha256");
  const add = (id: string, info: EntryInfo | undefined) => {
    if (!info) return;
    const type = info.isSymbolicLink() ? "l" : info.isDirectory() ? "d" : info.isFile() ? "f" : "o";
    hash.update(`${id}\t${type}\t${Number(info.size)}\t${Math.trunc(Number(info.mtimeMs))}\n`);
  };
  for (const spec of buildItems(ctx)) {
    if (isInside(spec.source, lookup.dataRoot)) continue;
    const info = await lstatOrUndefined(spec.source).catch(() => undefined);
    add(spec.id, info);
    if (info?.isDirectory() && (spec.kind === "log-products" || spec.kind === "sessions")) {
      const names = (await readdir(spec.source).catch(() => [] as string[])).sort();
      for (const name of names.slice(0, 2_000)) {
        if (isTransientName(name) || !isSafeMigrationName(name)) continue;
        if (spec.kind === "sessions" && !LATEST_SESSION.test(name)) continue;
        add(`${spec.id}/${name}`, await lstatOrUndefined(path.join(spec.source, name)).catch(() => undefined));
      }
    }
  }
  return hash.digest("hex").slice(0, 32);
}

/** 빠른 경로의 D5 판정 — 이주 뒤 레거시가 바뀌었으면(구버전이 썼으면) 안내만 한다(자동 병합 없음). */
async function noticeLegacyChange(ctx: Context, lookup: WorkspaceDataLookup, record: MigrationRecord): Promise<void> {
  try {
    if ((await legacyStamp(ctx, lookup)) === record.sourceStamp) return;
    const scan = await scanLegacy(ctx, lookup);
    if (scan.fingerprint === record.sourceFingerprint) return;
    ctx.notices.push(notice("info", "legacy-changed", {
      en: "Files in this workspace's old .connect-code or LOG folder changed after they were copied (an older CONNECT Code may have written them). Run /storage migrate --again to copy the new files.",
      ko: "복사한 뒤에 이 작업공간의 옛 .connect-code 또는 LOG 폴더 파일이 바뀌었습니다(이전 버전 CONNECT Code 가 썼을 수 있습니다). 새 파일을 가져오려면 /storage migrate --again 을 실행하세요.",
    }));
  } catch {
    // 판정 실패는 무해하다 — 안내만 빠진다.
  }
}

// ---------------------------------------------------------------------------------------------------------------------
// 복사와 제자리 옮기기

interface CopyOutcome {
  copied: CopiedItem[];
  skipped: SkippedItem[];
  retryOnStart: string[];
}

/**
 * 계획한 항목을 복사한다. `prior` 는 수동 재이주(`again`)일 때 앞 이주의 기록이다 (4차 QA Q4-07 — 재이주 규칙):
 * - 앞 이주가 **이미 옮긴 항목**(prior.copied)의 대상이 있으면, 그 항목은 건너뜀(`target-exists`)이 아니라 "이미 있음" 이고 기록의 크기 ·
 *   파일 수는 앞 기록을 그대로 둔다(0 으로 덮지 않는다). 다만 원본이 앞 이주 뒤에 바뀌었는데(옛 판이 썼다) 합칠 수 없는 항목(단일 파일 ·
 *   context-store)은 종전대로 `target-exists` 로 남긴다 — 옮기지 못한 새 내용이 있다는 사실이다.
 * - 그 항목의 하위 파일은 **앞 이주 뒤에 바뀌거나 생긴 것**(mtime > 앞 이주 시각)만 채운다. 앞 이주 때 이미 있던 파일이 지금 중앙에 없다면
 *   중앙 store 가 스스로 정리한 것이다(되돌리기 blob 정리 · 로그 보존 정책) — 옛 위치에서 다시 채우면 아무도 가리키지 않는 고아가 된다
 *   (실측: 정리된 undo blob 12개 5.6 MB 가 되살아났다). 옛 판이 이주 뒤에 쓴 새 파일(D5 `legacy-changed` 안내가 가리키는 것)은 그대로 채운다.
 * - 앞 이주가 옮기지 못한 항목(건너뜀 · 처음 보는 항목)은 예전과 같다 — 없는 파일만 채운다.
 */
async function copyPlans(ctx: Context, dataDir: string, scan: LegacyScan, only: Set<string> | undefined, prior: MigrationRecord | undefined, now: string): Promise<CopyOutcome> {
  const outcome: CopyOutcome = { copied: [], skipped: [], retryOnStart: [] };
  const priorCopied = new Map((prior?.copied ?? []).map((item) => [item.name, item] as const));
  // 검토 M3: 앞 이주가 파일 단위로 건너뛴 것(하드링크 · 링크 · 이름 …)은 시각과 무관하게 다시 채울 수 있다 — 그때 복사하지 않았으니
  // 중앙이 정리한 것일 수 없다(기록은 `<항목>/<경로>` 이름을 남긴다).
  const priorSkipped = new Set((prior?.skipped ?? []).map((item) => item.name));
  const staging = path.join(dataDir, `${MIGRATION_STAGING_PREFIX}${process.pid}`);
  await rm(staging, { recursive: true, force: true }).catch(() => undefined);
  await mkdir(staging, { recursive: true });
  try {
    for (const [index, plan] of scan.plans.entries()) {
      if (!plan.present) continue;
      if (only && !only.has(plan.spec.id)) continue;
      if (plan.abort) {
        outcome.skipped.push({ name: plan.spec.id, reason: plan.abort });
        if (plan.abort === "live-writer") outcome.retryOnStart.push(plan.spec.id);
        continue;
      }
      const earlier = priorCopied.get(plan.spec.id);
      // 검토 M3: 항목별 실제 복사 시각. 없으면(1.8.2 기록) 기록 전체의 시각.
      const copiedAtMs = earlier ? Date.parse(earlier.copiedAt ?? prior?.at ?? "") : Number.NaN;
      const filledBefore = earlier && Number.isFinite(copiedAtMs) ? copiedAtMs : undefined;
      const refill = (file: PlannedFile) => priorSkipped.has(label(plan.spec.id, file.rel));
      const result = await materialize(ctx, dataDir, path.join(staging, `item-${index}`), plan, filledBefore, refill);
      // 앞 이주 뒤에 원본이 바뀌었는데(옛 판이 썼다) 대상이 이미 있어 합치지 못했으면 그것은 진짜 건너뜀이다 — 덮지 않았다고 말한다(D5).
      const changedSince = filledBefore !== undefined && plan.files.some((file) => file.mtimeMs > filledBefore);
      const conflict = result.kind === "skipped" && result.reason === "target-exists" && changedSince;
      const keptAt = earlier?.copiedAt ?? prior?.at;
      if (earlier && !conflict && (result.kind === "present" || (result.kind === "skipped" && result.reason === "target-exists") || (result.kind === "copied" && result.files === 0))) {
        outcome.copied.push({ name: plan.spec.id, files: earlier.files, bytes: earlier.bytes, alreadyPresent: true, ...(keptAt ? { copiedAt: keptAt } : {}) });
      } else if (earlier && result.kind === "copied") {
        outcome.copied.push({ name: plan.spec.id, files: earlier.files + result.files, bytes: earlier.bytes + result.bytes, addedFiles: result.files, copiedAt: now });
      } else if (result.kind === "copied") outcome.copied.push({ name: plan.spec.id, files: result.files, bytes: result.bytes, copiedAt: now });
      else if (result.kind === "present") outcome.copied.push({ name: plan.spec.id, files: result.files, bytes: result.bytes, alreadyPresent: true, copiedAt: now });
      else outcome.skipped.push({ name: plan.spec.id, reason: result.reason });
    }
  } finally {
    await rm(staging, { recursive: true, force: true }).catch(() => undefined);
  }
  return outcome;
}

type Materialized = { kind: "copied"; files: number; bytes: number } | { kind: "present"; files: number; bytes: number } | { kind: "skipped"; reason: SkipReason };

async function fileSha256(file: string): Promise<string> {
  return createHash("sha256").update(await readFile(file)).digest("hex");
}

/**
 * 이미 있는 대상 파일이 원본과 같은 내용인가(검토 M3). 크기가 다르면 다르다. 크기와 mtime(복사가 원본 값으로 맞춘다)이 같으면 같다.
 * 크기만 같으면 `SAME_CONTENT_HASH_MAX_BYTES` 이하일 때 sha256 을 비교한다(넘으면 다르다고 본다 — 덮지 않으므로 안전한 쪽).
 */
async function sameContent(file: PlannedFile, target: string): Promise<boolean> {
  const info = await lstatOrUndefined(target).catch(() => undefined);
  if (!info || info.isSymbolicLink() || !info.isFile() || Number(info.size) !== file.size) return false;
  if (Math.trunc(Number(info.mtimeMs)) === Math.trunc(file.mtimeMs)) return true;
  if (file.size > SAME_CONTENT_HASH_MAX_BYTES) return false;
  try {
    return (await fileSha256(file.source)) === (await fileSha256(target));
  } catch {
    return false;
  }
}

/** 이미 있는 대상(파일 또는 폴더)이 계획한 파일을 모두 같은 내용으로 갖고 있나. 대상 쪽의 남는 파일은 보지 않는다. */
async function targetMatchesPlan(plan: ItemPlan, target: string): Promise<boolean> {
  if (plan.isFile) {
    const file = plan.files[0];
    return file !== undefined && (await sameContent(file, target));
  }
  const info = await lstatOrUndefined(target).catch(() => undefined);
  if (!info || info.isSymbolicLink() || !info.isDirectory()) return false;
  for (const file of plan.files) {
    if (!(await sameContent(file, containedPath(target, file.rel)))) return false;
  }
  return true;
}

async function materialize(ctx: Context, dataDir: string, stage: string, plan: ItemPlan, filledBefore?: number, refill?: (file: PlannedFile) => boolean): Promise<Materialized> {
  const target = path.join(dataDir, ...plan.spec.target);
  if (!isInside(target, dataDir) || target === dataDir) return { kind: "skipped", reason: "unsafe-name" };
  const again = ctx.options.again === true;
  const targetExists = (await lstatOrUndefined(target).catch(() => undefined)) !== undefined;
  /*
   * 대상이 있으면 덮지 않는다. `again` 에서도 단일 파일 · context-store(SQLite)는 합치지 않는다(D5 — 자동 병합 없음).
   * 다만 대상이 원본과 같은 내용이면(강제 종료 뒤 재실행 — 이미 제자리에 놓였다) 건너뜀이 아니라 `alreadyPresent` 다(검토 M3).
   */
  if (targetExists && (!again || plan.isFile || plan.spec.kind === "context-store")) {
    if (await targetMatchesPlan(plan, target).catch(() => false)) return { kind: "present", files: plan.files.length, bytes: plan.bytes };
    return { kind: "skipped", reason: "target-exists" };
  }
  try {
    if (plan.isFile) {
      const file = plan.files[0];
      if (!file) return { kind: "skipped", reason: "io-error" };
      if (!(await copyOne(ctx, file, stage))) return { kind: "copied", files: 0, bytes: 0 };
      await mkdir(path.dirname(target), { recursive: true });
      if ((await placeFileNoOverwrite(stage, target)) === "exists") return { kind: "skipped", reason: "target-exists" };
      return { kind: "copied", files: 1, bytes: (await stat(target)).size };
    }

    let files = 0;
    let bytes = 0;
    if (targetExists) {
      // `again` 합치기 — **복사하기 전에** 대상에 있는지 보고, 없는 파일만 복사해 채운다(검토 M4). 있는 파일은 그대로(중앙이 앞서 있다).
      for (const file of plan.files) {
        // Q4-07: 앞 이주 때 이미 있던 파일은 다시 채우지 않는다 — 중앙에 없다면 중앙 store 가 정리한 것이다(`copyPlans` 머리말).
        if (filledBefore !== undefined && file.mtimeMs <= filledBefore && !refill?.(file)) continue;
        const destination = containedPath(target, file.rel);
        if ((await lstatOrUndefined(destination).catch(() => undefined)) !== undefined) continue;
        const staged = containedPath(stage, file.rel);
        await mkdir(path.dirname(staged), { recursive: true });
        if (!(await copyOne(ctx, file, staged))) continue;
        await mkdir(path.dirname(destination), { recursive: true });
        if ((await placeFileNoOverwrite(staged, destination)) === "placed") {
          files += 1;
          bytes += file.size;
        }
      }
      return { kind: "copied", files, bytes };
    }

    await mkdir(stage, { recursive: true });
    for (const dir of plan.dirs) await mkdir(containedPath(stage, dir), { recursive: true });
    for (const file of plan.files) {
      if (await copyOne(ctx, file, containedPath(stage, file.rel))) {
        files += 1;
        bytes += file.size;
      }
    }
    await mkdir(path.dirname(target), { recursive: true });
    if ((await lstatOrUndefined(target).catch(() => undefined)) !== undefined) return { kind: "skipped", reason: "target-exists" };
    await renameWithRetry(stage, target);
    return { kind: "copied", files, bytes };
  } catch (error) {
    return { kind: "skipped", reason: reasonFromError(error) };
  } finally {
    await rm(stage, { recursive: true, force: true }).catch(() => undefined);
  }
}

/** 조각을 붙인 경로가 `base` 밖으로 나가지 않는지 확인한다(이름 검증이 1차, 이것이 2차 방어). */
function containedPath(base: string, rel: readonly string[]): string {
  const joined = path.join(base, ...rel);
  if (!isInside(joined, base)) throw Object.assign(new Error("path escapes the data folder"), { code: "EESCAPE" });
  return joined;
}

/**
 * 파일 하나를 스테이징으로 복사한다 — `COPYFILE_EXCL`, 직전에 다시 lstat 해서 계획 뒤 링크로 바뀐 것을 거부한다. EBUSY · EACCES · EPERM 은
 * 짧게 3회 다시 시도한다. 원천이 사라졌으면 false(그 파일만 빠진다). 읽기 전용 원천의 속성은 복사본에서 벗긴다 — 중앙 store 가 그 파일을
 * 다시 써야 한다. mtime 은 원본 값으로 맞춘다(보존 정책이 옛 첨부 · 로그를 새것으로 보지 않게).
 */
async function copyOne(ctx: Context, file: PlannedFile, destination: string): Promise<boolean> {
  const copy = ctx.options.testHooks?.copyFile ?? ((source: string, target: string, mode: number) => copyFile(source, target, mode));
  for (let attempt = 0; ; attempt += 1) {
    try {
      const now = await lstatOrUndefined(file.source);
      if (!now) return false;
      if (!now.isFile() || Number(now.ino) !== file.ino) throw Object.assign(new Error("source changed"), { code: "ECHANGED" });
      await copy(file.source, destination, fsConstants.COPYFILE_EXCL);
      break;
    } catch (error) {
      const code = errorCode(error);
      const delay = COPY_RETRY_DELAYS_MS[attempt];
      if ((code === "EBUSY" || code === "EACCES" || code === "EPERM") && delay !== undefined) {
        await rm(destination, { force: true }).catch(() => undefined);
        await sleep(delay);
        continue;
      }
      if (code === "ENOENT" && (await lstatOrUndefined(file.source).catch(() => undefined)) === undefined) return false;
      throw error;
    }
  }
  const copied = await stat(destination);
  if ((copied.mode & 0o200) === 0) await chmod(destination, (copied.mode | 0o600) & 0o777);
  await utimes(destination, new Date(file.atimeMs), new Date(file.mtimeMs)).catch(() => undefined);
  return true;
}

/**
 * 파일을 대상 자리에 놓되 **덮지 않는다** — `link` 는 대상이 있으면 EEXIST 로 실패한다(원자적). 하드링크를 못 쓰는 파일 시스템이면
 * 없음을 확인하고 `rename`(Windows 는 `rename` 이 파일을 덮으므로 확인이 필요하다). 성공하면 원래 이름은 지운다.
 */
async function placeFileNoOverwrite(source: string, target: string): Promise<"placed" | "exists"> {
  try {
    await link(source, target);
    await unlink(source).catch(() => undefined);
    return "placed";
  } catch (error) {
    if (errorCode(error) === "EEXIST") return "exists";
    if ((await lstatOrUndefined(target).catch(() => undefined)) !== undefined) return "exists";
    await renameWithRetry(source, target);
    return "placed";
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** 세그먼트 단위로 `child` 가 `parent` 와 같거나 그 아래인가(win32 는 `path.relative` 가 대소문자를 무시한다). */
function isInside(child: string, parent: string): boolean {
  return isInsideRelative(path.relative(parent, child));
}

function isInsideRelative(rel: string): boolean {
  if (rel === "") return true;
  if (path.isAbsolute(rel)) return false;
  return rel !== ".." && !rel.startsWith(`..${path.sep}`) && !rel.startsWith("../");
}

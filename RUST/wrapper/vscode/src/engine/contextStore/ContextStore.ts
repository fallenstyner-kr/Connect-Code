/**
 * 작업공간별 컨텍스트 저장소 — Plan 168 §5.2 · §5.4 · §6 · §7.4 · §9 · §12 · §13.
 *
 * 하는 일:
 * - 열기 전에 작업공간(`no-workspace` — 홈 · 파일시스템 루트 · 열린 폴더 없음)과 저장 경로(UNC · WSL · 매핑 네트워크 드라이브 ·
 *   POSIX 네트워크 파일계 → `network-fs`, OneDrive → 경고)를 분류한다.
 * - 기본 위치(`<작업공간>/.connect-code/context-store`)의 `realpath` 가 작업공간 밖이면(symlink · junction) 열지 않는다(`link-escape`).
 *   `contextStore.directory` 를 **명시**한 경우만 다른 위치를 허용하고, 그때는 다중 프로젝트 DB 로 본다(이동 판정 없음).
 * - 열 때 마이그레이션 **전에** `PRAGMA quick_check`(256 MiB 초과면 생략). 손상 계열이고 살아 있는 다른 writer 가 없으면
 *   DB · WAL · SHM 을 `store.sqlite.corrupt-<시각>` 으로 옮기고(삭제 금지) 새 세대로 연다 — 프로세스당 1회.
 * - 같은 프로세스에서 같은 경로는 주 연결 하나(참조 수). 색인 배치 worker는 작업마다 보조 연결을 열고 ACK 전에 닫는다. 연 프로세스는 `open.<pid>` 표지를 남기고 닫을 때 지운다.
 * - WAL 회수: 열 때 `wal_checkpoint(TRUNCATE)` 1회, 쓰기 200회마다 `PASSIVE`, 마지막 참조가 닫힐 때 `TRUNCATE`.
 * - 용량 상한(`maxTotalMiB`): 넘으면 새 원본 저장을 멈춘다(지우지 않는다). 쓰기 전에 저장소 단위로 여유를 예약한다.
 * - 백업(§13 · §13.1): 온라인 DB 복사를 먼저 확정하고 그 복사본이 참조하는 blob 만 하드링크(실패 시 복사)한다. `.tmp` 에서 만들고
 *   모든 검증 뒤 rename 으로 공개한다.
 *
 * 읽기 전용 열기 `openReadOnly`(§5.5) — Plan 173 의 MCP 사이드카가 쓴다. 쓰기 경로(마이그레이션 · 격리 · checkpoint · 표지 · 레지스트리 ·
 * 정리 · 색인기)를 타지 않는다(`readOnly`).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 이 모듈은 실행 로그에 쓰지 않는다. 열기 결과는 `StoreAvailability`(reason · detailCode 열거형)와 열기 사건
 * (`quarantined` · `moved` · `onedrive`)으로 돌려주고, 호스트 배선(`ContextStoreHost`)이 상태 사건 1회로 알린다. 원문 오류 · 절대
 * 경로는 어떤 반환값에도 싣지 않는다 — 경로는 기본 위치 상대(`.connect-code/context-store/…`) 또는 `<custom>` 이다. 실패는 무해하다:
 * 열 수 없으면 `unavailable` 을 돌려주고 대화는 기존 방식으로 계속된다.
 */
import { randomUUID, createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import {
  existsSync, lstatSync, mkdirSync, readdirSync, realpathSync, renameSync, statSync, statfsSync, unlinkSync, utimesSync, writeFileSync,
} from "node:fs";
import { link, copyFile, mkdir, open as openFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { workspaceStatePaths } from "../runtime/WorkspaceDataPaths.js";
import { CONNECT_CODE_VERSION } from "../../version.js";
import { withFileLock } from "../runtime/AtomicFile.js";
import { ContentBlobStore, type OrphanReport } from "./ContentBlobStore.js";
import { applyMigrations, isSchemaNewer, latestSchemaVersion, readSchemaState } from "./ContextStoreSchema.js";
import { canonicalizeRoot, projectDisplayName, projectIdFor, type CanonicalRoot } from "./ProjectIdentity.js";
import {
  applyJournalPragmas, backupDatabase, classifySqliteError, isSqliteError, openDatabase, probeSqlite, readPragma, withImmediateTransaction, type SqliteHandle,
} from "./SqliteDriver.js";
import {
  CONTEXT_STORE_DB_FILE, CONTEXT_STORE_RELATIVE_DIR, ContextStoreError, type StoreAvailability, type StoreDetailCode, type StoreUnavailableReason,
} from "./types.js";
import { MessageLedger } from "./MessageLedger.js";
import { ArtifactRepository } from "./ArtifactRepository.js";
import { ContextIndexer, type IndexerConfig } from "./ContextIndexer.js";
import { IndexBatchWriter } from "./IndexBatchWriter.js";
import { EventJournal } from "./EventJournal.js";
import { CompressionLedger, foreignMarkerState, MARKER_REFRESH_MS, PROCESS_HOST, PROCESS_WRITER_ID } from "./CompressionLedger.js";
import { runRetention } from "./ContextStorePurge.js";

/** Plan 173 §6.2 — 참조 없는 도구 출력 아티팩트의 기본 보존 일수(설정 `contextStore.retentionDays` 와 같은 값). */
const CONTEXT_STORE_DEFAULT_RETENTION_DAYS = 60;

function clampRetentionDays(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.min(999, Math.floor(value))) : CONTEXT_STORE_DEFAULT_RETENTION_DAYS;
}

/** 이보다 큰 DB 는 열 때 `quick_check` 를 생략한다(§12-1 — 열기 지연 미실측, 초기값). */
export const QUICK_CHECK_MAX_BYTES = 256 * 1024 * 1024;
/** 주기 checkpoint 간격(쓰기 횟수, §5.2). */
export const CHECKPOINT_EVERY_WRITES = 200;
/** 유휴 정리 지연 — run 이 끝나고 이만큼 조용하면 정리한다(§7.4). */
const MAINTENANCE_DELAY_MS = 2_000;
/** incremental_vacuum 한 번의 양 — 128 KiB 규칙과 같은 양 상한(§7.4). */
const INCREMENTAL_VACUUM_BYTES = 128 * 1024;

export type UnavailableStore = Extract<StoreAvailability, { state: "unavailable" }>;

/** 열기 중 busy 를 다시 해 보는 횟수 — 각 시도가 busy_timeout(100ms)을 기다리므로 최악 약 300ms, 열 때 한 번뿐이다. */
const OPEN_BUSY_ATTEMPTS = 3;

/**
 * 열기의 짧은 쓰기(WAL 전환 · 마이그레이션 · store_meta · 프로젝트 행)를 busy 면 몇 번 더 한다. 열기는 동기라 await 할 수 없다 —
 * 대기는 SQLite 의 busy_timeout 이 한다. 같은 DB 를 두 프로세스가 동시에 처음 열 때(V-07) 한쪽이 바로 실패하지 않게.
 */
function retryWhenBusySync<T>(fn: () => T): T {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return fn();
    } catch (error) {
      const classified = error instanceof ContextStoreError ? error : isSqliteError(error) ? classifySqliteError(error) : undefined;
      if (!classified || classified.code !== "STORE_BUSY" || attempt >= OPEN_BUSY_ATTEMPTS) throw error;
    }
  }
}

function unavailable(reason: StoreUnavailableReason, detailCode: StoreDetailCode): UnavailableStore {
  return { state: "unavailable", reason, detailCode };
}

/** `ContextStoreError` → 가용성. 손상은 이 함수가 아니라 열기 흐름이 격리 판정으로 다룬다. */
export function availabilityForError(error: ContextStoreError): UnavailableStore {
  switch (error.code) {
    case "DISK_FULL": return unavailable("disk-full", "disk-full");
    case "QUOTA_EXCEEDED": return unavailable("disk-full", "quota-exceeded");
    case "CORRUPT": return unavailable("corrupt", "corrupt-quarantine-failed");
    case "STORE_BUSY": return unavailable("open-failed", "store-busy");
    case "OPEN_FAILED": return unavailable("open-failed", error.detailCode ?? "cannot-open");
    case "CONTEXT_STORE_UNAVAILABLE": return unavailable("module-missing", error.detailCode ?? "node-too-old");
    default: return unavailable("open-failed", "unknown");
  }
}

// ── 작업공간 · 저장 경로 분류 ──────────────────────────────────────────────

export interface ClassifyDeps {
  platform: NodeJS.Platform;
  homedir: string;
  env: NodeJS.ProcessEnv;
}

function defaultDeps(overrides: Partial<ClassifyDeps> = {}): ClassifyDeps {
  return { platform: overrides.platform ?? process.platform, homedir: overrides.homedir ?? os.homedir(), env: overrides.env ?? process.env };
}

function pathFor(platform: NodeJS.Platform): path.PlatformPath {
  return platform === "win32" ? path.win32 : path.posix;
}

function samePath(a: string, b: string, platform: NodeJS.Platform): boolean {
  const p = pathFor(platform);
  const left = p.resolve(a);
  const right = p.resolve(b);
  return platform === "win32" ? left.toLowerCase() === right.toLowerCase() : left === right;
}

/**
 * "명시된 작업공간" 인가(Plan 166 D-05 · 168 §5.1). 아니면 `no-workspace` 의 세부 코드.
 * - `workspaceExplicit === false`: 호스트가 열린 작업공간이 없다고 말했다(VSIX `workspaceFolders` 비어 있음 · 데스크톱 작업공간 없음).
 * - 루트가 홈이면 `home-root`, 드라이브 · 파일시스템 루트면 `filesystem-root`(CLI · VS2022 — `--cwd` 또는 `process.cwd()`).
 */
export function classifyWorkspace(root: string | undefined, workspaceExplicit: boolean | undefined, deps: Partial<ClassifyDeps> = {}): StoreDetailCode | undefined {
  const { platform, homedir } = defaultDeps(deps);
  if (workspaceExplicit === false || !root || !root.trim()) return "no-workspace-folder";
  const p = pathFor(platform);
  const resolved = p.resolve(root);
  if (homedir && samePath(resolved, homedir, platform)) return "home-root";
  if (p.parse(resolved).root === resolved || samePath(p.parse(resolved).root, resolved, platform)) return "filesystem-root";
  return undefined;
}

export type StorePathClass =
  | { kind: "local"; oneDrive: boolean }
  | { kind: "network"; detailCode: "unc-path" | "mapped-network-drive" | "wsl-path" | "posix-network-fs" };

/** Linux `statfs` 의 네트워크 파일계 매직 넘버(NFS · SMB · CIFS · SMB2 · AFS · Ceph · CODA · NCP). */
const POSIX_NETWORK_FS_TYPES: ReadonlySet<number> = new Set([0x6969, 0x517b, 0xff534d42, 0xfe534d42, 0x5346414f, 0x00c36400, 0x73757245, 0x564c]);

export interface PathClassifyDeps extends ClassifyDeps {
  /** 가장 가까운 존재하는 조상의 `realpath.native`(매핑 드라이브가 UNC 로 풀리는지). */
  realpathNative: (target: string) => string | undefined;
  statfsType: (target: string) => number | undefined;
}

function nearestExisting(target: string, platform: NodeJS.Platform): string {
  const p = pathFor(platform);
  let current = p.resolve(target);
  for (let i = 0; i < 64; i += 1) {
    if (existsSync(current)) return current;
    const parent = p.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return current;
}

function defaultPathDeps(overrides: Partial<PathClassifyDeps> = {}): PathClassifyDeps {
  const base = defaultDeps(overrides);
  return {
    ...base,
    realpathNative: overrides.realpathNative ?? ((target) => {
      try { return realpathSync.native(nearestExisting(target, base.platform)); } catch { return undefined; }
    }),
    statfsType: overrides.statfsType ?? ((target) => {
      try { return Number(statfsSync(nearestExisting(target, base.platform)).type); } catch { return undefined; }
    }),
  };
}

/** 저장 경로 분류(§9 — 열기 전에). SQLite 의 WAL · 잠금은 네트워크 파일계에서 보장되지 않는다. */
export function classifyStorePath(target: string, overrides: Partial<PathClassifyDeps> = {}): StorePathClass {
  const deps = defaultPathDeps(overrides);
  if (deps.platform === "win32") {
    const lower = target.replace(/\//g, "\\").toLowerCase();
    if (lower.startsWith("\\\\wsl$\\") || lower.startsWith("\\\\wsl.localhost\\") || lower.startsWith("\\\\?\\unc\\wsl")) return { kind: "network", detailCode: "wsl-path" };
    if (lower.startsWith("\\\\?\\unc\\")) return { kind: "network", detailCode: "unc-path" };
    if (lower.startsWith("\\\\") && !lower.startsWith("\\\\?\\") && !lower.startsWith("\\\\.\\")) return { kind: "network", detailCode: "unc-path" };
    if (/^[a-z]:/.test(lower.replace(/^\\\\\?\\/, ""))) {
      const resolved = deps.realpathNative(target);
      if (resolved && /^(\\\\|\/\/)/.test(resolved) && !/^\\\\\?\\[a-z]:/i.test(resolved)) return { kind: "network", detailCode: "mapped-network-drive" };
    }
  } else if (deps.platform === "linux") {
    const type = deps.statfsType(target);
    if (type !== undefined && POSIX_NETWORK_FS_TYPES.has(type >>> 0)) return { kind: "network", detailCode: "posix-network-fs" };
  }
  return { kind: "local", oneDrive: isUnderOneDrive(target, deps) };
}

function isUnderOneDrive(target: string, deps: ClassifyDeps): boolean {
  const p = pathFor(deps.platform);
  const resolved = p.resolve(target);
  for (const name of ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"]) {
    const root = deps.env[name];
    if (!root || !root.trim()) continue;
    const rel = p.relative(p.resolve(root), resolved);
    const inside = rel === "" || (!rel.startsWith("..") && !p.isAbsolute(rel));
    if (inside) return true;
  }
  return false;
}

function isWithin(root: string, target: string, platform: NodeJS.Platform = process.platform): boolean {
  const p = pathFor(platform);
  const rel = platform === "win32" ? p.relative(root.toLowerCase(), target.toLowerCase()) : p.relative(root, target);
  return rel === "" || (!rel.startsWith("..") && !p.isAbsolute(rel));
}

/** 링크인가(가리키는 곳이 없어도). 없는 경로는 false. */
function isLinkPath(target: string): boolean {
  try {
    return lstatSync(target).isSymbolicLink();
  } catch {
    return false;
  }
}

/**
 * 저장소 안의 파일 · 폴더 하나가 링크(symlink · junction)가 아니고 실제 위치가 저장소 안인가 — 없으면 통과(리뷰 High: 파일 단위
 * 바꿔치기). clone 한 저장소가 `store.sqlite` · `-wal` · `open.<pid>` · `blobs/.tmp` · `backups` 를 바깥을 가리키는 링크로 심어 두면
 * 폴더 단위 검사만으로는 바깥 파일을 열거나 덮어쓴다.
 */
export function assertNotLinkedOut(storeReal: string, target: string, platform: NodeJS.Platform = process.platform): void {
  let isLink: boolean;
  try {
    isLink = lstatSync(target).isSymbolicLink();
  } catch {
    return;
  }
  if (isLink) throw new ContextStoreError("OPEN_FAILED", "link-escape");
  let real: string;
  try {
    real = realpathSync.native(target);
  } catch {
    throw new ContextStoreError("OPEN_FAILED", "link-escape");
  }
  if (!isWithin(storeReal, real, platform)) throw new ContextStoreError("OPEN_FAILED", "link-escape");
}

/**
 * 기본 위치(1.8.0: 중앙 데이터 폴더의 `context-store`)가 링크로 그 폴더 밖을 가리키는가. 만들기 **전에**도, 만든 뒤에도 본다 —
 * `mkdir` 은 링크를 따라가 바깥에 폴더를 만든다. 부모(이 작업공간의 데이터 폴더)가 아직 없으면 빠질 것도 없다.
 */
/** Default store folder, or `undefined` when the data folder cannot be resolved (no home and no temp dir) - `open` reports that instead of throwing. */
function defaultStoreDir(workspaceRoot: string): string | undefined {
  try {
    return workspaceStatePaths(workspaceRoot).contextStore;
  } catch {
    return undefined;
  }
}

function defaultLocationEscapes(storeDir: string, platform: NodeJS.Platform): boolean {
  if (isLinkPath(storeDir)) return true;
  if (!existsSync(storeDir)) return false;
  try {
    return !isWithin(realpathSync.native(pathFor(platform).dirname(storeDir)), realpathSync.native(storeDir), platform);
  } catch {
    return true;
  }
}

/**
 * 저장 DB 가 이 작업공간의 git 에 추적되고 있는가(리뷰 Medium — clone 한 저장소가 심어 둔 DB 를 원장으로 열지 않는다). 셸 없이
 * `git ls-files --error-unmatch` 를 3초 상한으로 한 번 부른다. 미추적/비저장소만 허용하고,
 * 실행 실패·시간 초과는 별도 코드로 거절한다. 원문 stderr 는 기록하거나 반환하지 않는다.
 */
function mayHaveGitMetadata(rootReal: string): boolean {
  // Git discovers .git directories/files (including worktrees) or bare HEAD
  // files in ancestors. With neither, no repository can supply a tracked DB.
  // Avoid spawning Git for ordinary folders: under suite/system load even that
  // negative lookup can exceed the process deadline and disable a healthy store.
  if (["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"].some((key) => process.env[key])) return true;
  for (let dir = rootReal; ; dir = path.dirname(dir)) {
    for (const name of [".git", "HEAD"]) {
      try { lstatSync(path.join(dir, name)); return true; }
      catch (error) {
        // An unreadable path is unknown, never proof of absence.
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") return true;
      }
    }
    if (path.dirname(dir) === dir) return false;
  }
}

function trackedByGit(rootReal: string, dbFile: string): "tracked" | "untracked" | "unknown" {
  if (!mayHaveGitMetadata(rootReal)) return "untracked";
  const rel = path.relative(rootReal, dbFile).split(path.sep).join("/");
  try {
    const result = spawnSync("git", ["-C", rootReal, "ls-files", "--error-unmatch", "--", rel], {
      timeout: 3_000,
      encoding: "utf8",
      windowsHide: true,
      env: { ...process.env, GIT_OPTIONAL_LOCKS: "0", LC_ALL: "C", LANG: "C" },
    });
    if (result.error || result.signal) return "unknown";
    if (result.status === 0) return "tracked";
    if (result.status === 1) return "untracked";
    // Git documents 128 for fatal errors. Only this specific non-repository
    // diagnostic is benign; permissions, unsafe ownership and corrupt indexes are not.
    if (result.status === 128 && /^fatal: not a git repository\b/.test(result.stderr)) return "untracked";
    return "unknown";
  } catch {
    return "unknown";
  }
}

/**
 * 읽기 전용 열기(Plan 173 사이드카 — 요청마다 연다)의 git 추적 판정 캐시. 요청마다 `git` 을 띄우면 부하에서 요청 하나가 수백 ms 늘었다.
 * 결과는 1분 동안 쓴다(그 사이 DB 가 새로 추적되는 경우는 다음 판정에서 잡힌다). 엔진의 일반 열기(프로세스당 한 번)는 캐시하지 않는다.
 */
const READ_ONLY_GIT_CHECK_TTL_MS = 60_000;
const readOnlyGitCheck = new Map<string, { tracked: "tracked" | "untracked"; at: number }>();

function trackedByGitCached(rootReal: string, dbFile: string): "tracked" | "untracked" | "unknown" {
  const key = `${rootReal}\u0000${dbFile}`;
  const cached = readOnlyGitCheck.get(key);
  if (cached && Date.now() - cached.at < READ_ONLY_GIT_CHECK_TTL_MS) return cached.tracked;
  const tracked = trackedByGit(rootReal, dbFile);
  // Transient failures must be retried on the next request, never cached as safe.
  if (tracked === "unknown") return tracked;
  if (readOnlyGitCheck.size >= 64) readOnlyGitCheck.clear();
  readOnlyGitCheck.set(key, { tracked, at: Date.now() });
  return tracked;
}

/**
 * 이 앱이 만든 DB 인가 — `store_meta.store_id` 가 있다. 표가 하나도 없으면(만들다 멈춘 빈 DB) 해가 없으므로 true. 다른 표가 있는데
 * 표식이 없으면 false. 손상은 던진다(호출자의 격리 판정으로).
 */
function looksAppCreated(db: SqliteHandle): boolean {
  try {
    const anyTable = db.prepare("SELECT 1 AS present FROM sqlite_master WHERE type = 'table' LIMIT 1").get();
    if (!anyTable) return true;
    const table = db.prepare("SELECT 1 AS present FROM sqlite_master WHERE type = 'table' AND name = 'store_meta'").get();
    if (!table) return false;
    const row = db.prepare("SELECT value FROM store_meta WHERE key = 'store_id'").get();
    return Boolean(row && typeof row.value === "string" && row.value.length > 0);
  } catch (error) {
    if (isSqliteError(error) && classifySqliteError(error).code === "CORRUPT") throw error;
    return false;
  }
}

// ── 범위 토큰(INV-07) ─────────────────────────────────────────────────────

const SCOPE_TOKEN: unique symbol = Symbol("ProjectScope");

/**
 * 프로젝트 범위 토큰 — `ContextStore.open` 만 만들 수 있다(모듈 밖에서는 생성자 토큰이 없다). 모든 조회는 이것을 받고 SQL 은
 * 언제나 `project_id = ?` 를 바인딩한다. 모델 입력의 projectId 를 권한 토큰으로 쓰지 않는다(§9).
 */
export class ProjectScope {
  readonly projectId: string;
  readonly displayName: string;
  /** 기본 위치 DB 가 다른 경로에서 만들어졌다(작업공간 폴더 이동) — 옛 행은 읽지도 쓰지도 않는다(§9). */
  readonly movedFromOtherRoot: boolean;
  /** @internal */
  readonly store: ContextStore;
  /** @internal 정규 루트(비교 · 저장용). 화면에는 `displayName` 만 보인다. */
  readonly root: CanonicalRoot;

  constructor(token: typeof SCOPE_TOKEN, store: ContextStore, root: CanonicalRoot, moved: boolean) {
    if (token !== SCOPE_TOKEN) throw new TypeError("ProjectScope is created by ContextStore.open only");
    this.store = store;
    this.root = root;
    this.projectId = projectIdFor(root);
    this.displayName = projectDisplayName(root);
    this.movedFromOtherRoot = moved;
  }
}

// ── 저장소 ────────────────────────────────────────────────────────────────

export interface ContextStoreOpenOptions {
  workspaceRoot: string | undefined;
  /** 호스트가 판정한 "명시된 작업공간" 인가 — `false` 면 `no-workspace`(§5.1). 없으면 CLI 규칙(홈 · 루트만 거절). */
  workspaceExplicit?: boolean;
  /** `contextStore.directory`. 빈 값 = 기본 위치. */
  directory?: string;
  /**
   * 없으면 만들지 않는다(진단 명령 — 리뷰 권장 15: CLI `doctor` 가 아무 폴더에서나 저장소를 새로 만들지 않게). 없으면
   * `open-failed/not-created-yet` 이고 폴더도 만들지 않는다. 기본 true.
   */
  createIfMissing?: boolean;
  maxTotalMiB?: number;
  inlineMessageMaxKiB?: number;
  /** Plan 173 §6.2 — 참조 없는 도구 출력 아티팩트의 보존 일수(0 = 무기한, 기본 60). 유휴 정리가 쓴다(첫 계산은 계획만). */
  retentionDays?: number;
  appVersion?: string;
  /** 시험 주입. */
  platform?: NodeJS.Platform;
  homedir?: string;
  env?: NodeJS.ProcessEnv;
  clock?: () => Date;
  pathDeps?: Partial<PathClassifyDeps>;
}

export type StoreOpenEvent =
  | { kind: "quarantined"; relativeFile: string; generation: number }
  | { kind: "moved" }
  | { kind: "onedrive" };

export type ContextStoreOpenResult =
  | { ok: true; store: ContextStore; scope: ProjectScope; events: StoreOpenEvent[] }
  | { ok: false; availability: UnavailableStore };

export interface CheckpointResult {
  busy: number;
  log: number;
  checkpointed: number;
}

const registry = new Map<string, ContextStore>();
const quarantinedThisProcess = new Set<string>();
let exitHookInstalled = false;

function installExitHook(): void {
  if (exitHookInstalled) return;
  exitHookInstalled = true;
  // 동기만 가능하다 — close 는 동기라 된다(§5.4).
  process.once("exit", () => {
    for (const store of [...registry.values()]) store.closeNow();
  });
}

function isoNow(clock?: () => Date): string {
  return (clock ? clock() : new Date()).toISOString();
}

function compactStamp(date: Date): string {
  return date.toISOString().replace(/[-:]/g, "").replace(/\.(\d{3})Z$/, "$1Z");
}

/** 다른 살아 있는 writer 가 있는가 — `EPERM` · 판별 실패는 살아 있음으로 읽는다(AGENTS.md §8.3.6). 죽은 표지는 지운다. */
function otherLiveWriter(storeDir: string): boolean {
  let alive = false;
  for (const { name } of readdirSync(storeDir, { withFileTypes: true })) {
    const match = /^open\.(\d+)$/.exec(name);
    if (!match) continue;
    const pid = Number(match[1]);
    if (!Number.isSafeInteger(pid) || pid <= 0 || pid === process.pid) continue;
    let isAlive = true;
    // F3 잔존: 다른 호스트(WSL · 컨테이너)의 표지는 이 호스트의 PID 로 판정하지 않는다 — 만료 전이면 살아 있음, 만료 · 지난 부팅이면 죽은 표지로 지운다.
    const foreign = foreignMarkerState(storeDir, pid);
    if (foreign) isAlive = foreign.state === "fresh";
    else {
      try {
        process.kill(pid, 0);
      } catch (error) {
        isAlive = (error as NodeJS.ErrnoException)?.code !== "ESRCH";
      }
    }
    if (isAlive) alive = true;
    else {
      try { unlinkSync(path.join(storeDir, name)); } catch { /* 다른 프로세스가 먼저 지웠다 */ }
    }
  }
  return alive;
}

function countQuarantined(storeDir: string): number {
  try {
    return readdirSync(storeDir, { withFileTypes: true }).filter(({ name }) => /^store\.sqlite\.corrupt-[0-9TZ]+$/.test(name)).length;
  } catch {
    return 0;
  }
}

/** 손상된 DB 의 세대를 읽어 본다 — 못 읽으면 0. */
function readGenerationBestEffort(dbFile: string): number {
  let db: SqliteHandle | undefined;
  try {
    db = openDatabase(dbFile, { readOnly: true });
    const row = db.prepare("SELECT value FROM store_meta WHERE key = 'generation'").get();
    return row && typeof row.value === "string" ? Number.parseInt(row.value, 10) || 0 : 0;
  } catch {
    return 0;
  } finally {
    try { db?.close(); } catch { /* 이미 닫혔다 */ }
  }
}

export interface ContextStoreStatusSnapshot {
  availability: StoreAvailability;
  schemaVersion: number;
  generation: number;
  /** 기본 위치 상대(`.connect-code/context-store`) 또는 `<custom>`. */
  location: string;
  explicitDirectory: boolean;
  quickCheck: "ok" | "skipped-large" | "new-store" | "after-quarantine";
  quarantinedFiles: string[];
  oneDrive: boolean;
  lastCheckpoint?: CheckpointResult;
  lastErrorCode?: string;
  maxTotalMiB: number;
}

export class ContextStore {
  private db: SqliteHandle | undefined;
  private refCount = 0;
  private writeCount = 0;
  private closed = false;
  private failure: UnavailableStore | undefined;
  private usageBytes: number | undefined;
  private reservedBytes = 0;
  private maintenanceTimer: NodeJS.Timeout | undefined;
  private maintenanceRunning = false;
  private readonly ledgers = new Map<string, MessageLedger>();
  private readonly artifactRepositories = new Map<string, ArtifactRepository>();
  private readonly indexers = new Map<string, ContextIndexer>();
  private indexBatchWriter: IndexBatchWriter | undefined;
  private readonly journals = new Map<string, EventJournal>();
  private readonly compressions = new Map<string, CompressionLedger>();
  /** 진행 중인 백업이 쓰는 blob — 정리가 지우지 않는다(§13.1-2). */
  readonly pins = new Set<string>();
  readonly blobs: ContentBlobStore;
  generation = 1;
  quickCheck: ContextStoreStatusSnapshot["quickCheck"] = "new-store";
  lastCheckpoint: CheckpointResult | undefined;
  lastErrorCode: string | undefined;
  readonly quarantinedFiles: string[] = [];
  readonly sqliteVersion: string;
  /** `openReadOnly` 로 연 저장소(Plan 168 §5.5) — 아무것도 쓰지 않는다(체크포인트 · 표지 · 정리 · 색인기 없음). */
  readOnly = false;
  /** Plan 173 §6.2 — 보존 일수(0 = 무기한). 마지막으로 연 손잡이의 값이 이긴다. */
  retentionDays = CONTEXT_STORE_DEFAULT_RETENTION_DAYS;
  /** 이 프로세스가 연 범위 — 보존 정리는 이 범위만 본다(공유 DB 의 다른 프로젝트는 그 프로젝트의 설정으로). */
  private readonly openedScopes = new Map<string, ProjectScope>();

  private constructor(
    readonly dir: string,
    readonly explicitDirectory: boolean,
    readonly oneDrive: boolean,
    readonly maxTotalBytes: number,
    readonly inlineMaxBytes: number,
    readonly platform: NodeJS.Platform,
    private readonly clock: (() => Date) | undefined,
    private readonly appVersion: string,
    private readonly registryKey: string,
  ) {
    this.blobs = new ContentBlobStore(path.join(dir, "blobs"), () => this.handle(), () => this.now());
    const probe = probeSqlite();
    this.sqliteVersion = probe.state === "available" ? probe.sqliteVersion : "unknown";
  }

  get dbFile(): string {
    return path.join(this.dir, CONTEXT_STORE_DB_FILE);
  }

  now(): string {
    return isoNow(this.clock);
  }

  /** 열린 연결. 닫혔거나 이 프로세스 수명 동안 꺼졌으면 `CONTEXT_STORE_UNAVAILABLE`. */
  handle(): SqliteHandle {
    if (this.closed || !this.db) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE");
    if (this.failure) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE", this.failure.detailCode);
    return this.db;
  }

  /** 지금 쓸 수 있는가 — 디스크 가득 · 운영 중 손상이면 이 프로세스 수명 동안 꺼진다(§5.3). */
  availability(): StoreAvailability {
    if (this.closed) return unavailable("open-failed", "cannot-open");
    if (this.failure) return this.failure;
    return probeSqlite();
  }

  /** 운영 중 오류의 영향을 기록한다 — 디스크 가득 · 손상은 프로세스 수명 동안 끈다(격리는 다음 열기에서). */
  noteFailure(error: ContextStoreError): void {
    this.lastErrorCode = error.detailCode ?? error.code;
    if (error.code === "DISK_FULL") this.failure = unavailable("disk-full", "disk-full");
    else if (error.code === "CORRUPT") this.failure = unavailable("corrupt", "corrupt-quarantine-failed");
  }

  /**
   * 열기 — Plan 168 §5.1 · §9 · §12. 동기다(`node:sqlite` 는 동기 API).
   */
  static open(options: ContextStoreOpenOptions): ContextStoreOpenResult {
    const probe = probeSqlite();
    if (probe.state !== "available") return { ok: false, availability: probe };
    const platform = options.platform ?? process.platform;
    const deps = { platform, homedir: options.homedir ?? os.homedir(), env: options.env ?? process.env };
    const noWorkspace = classifyWorkspace(options.workspaceRoot, options.workspaceExplicit, deps);
    if (noWorkspace) return { ok: false, availability: unavailable("no-workspace", noWorkspace) };
    let rootReal: string;
    try {
      rootReal = realpathSync.native(options.workspaceRoot!);
      if (!statSync(rootReal).isDirectory()) return { ok: false, availability: unavailable("no-workspace", "no-workspace-folder") };
    } catch {
      return { ok: false, availability: unavailable("no-workspace", "no-workspace-folder") };
    }
    const explicitDirectory = typeof options.directory === "string" && options.directory.trim() !== "";
    // 명시 위치는 절대 경로만 — 상대 경로는 프로세스 cwd(확장 호스트 · 앱 설치 폴더)에 붙어 엉뚱한 곳에 DB 를 만든다.
    if (explicitDirectory && !pathFor(platform).isAbsolute(options.directory!.trim())) return { ok: false, availability: unavailable("open-failed", "directory-not-absolute") };
    // Classify the configured spelling before native resolution can erase a foreign-platform UNC prefix.
    const declaredPathClass = explicitDirectory ? classifyStorePath(options.directory!.trim(), { ...deps, ...options.pathDeps }) : undefined;
    if (declaredPathClass?.kind === "network") return { ok: false, availability: unavailable("network-fs", declaredPathClass.detailCode) };
    const storeDir = explicitDirectory ? path.resolve(options.directory!.trim()) : defaultStoreDir(options.workspaceRoot!);
    if (storeDir === undefined) return { ok: false, availability: unavailable("open-failed", "cannot-open") };
    const pathClass = classifyStorePath(storeDir, { ...deps, ...options.pathDeps });
    if (pathClass.kind === "network") return { ok: false, availability: unavailable("network-fs", pathClass.detailCode) };
    // 기본 위치는 중앙 데이터 폴더다(1.8.0). 링크로 밖을 가리키면 열지 않는다 — 만들기 **전에** 본다(리뷰 High).
    if (!explicitDirectory && defaultLocationEscapes(storeDir, platform)) return { ok: false, availability: unavailable("open-failed", "link-escape") };
    if (options.createIfMissing === false && !existsSync(path.join(storeDir, CONTEXT_STORE_DB_FILE))) {
      return { ok: false, availability: unavailable("open-failed", "not-created-yet") };
    }
    let storeReal: string;
    try {
      mkdirSync(storeDir, { recursive: true, mode: 0o700 });
      storeReal = realpathSync.native(storeDir);
    } catch (error) {
      return { ok: false, availability: availabilityForError(classifySqliteError(error)) };
    }
    // 만든 뒤에도 다시 본다 — 검사와 생성 사이에 바뀐 경우.
    if (!explicitDirectory && defaultLocationEscapes(storeDir, platform)) return { ok: false, availability: unavailable("open-failed", "link-escape") };
    const registryKey = platform === "win32" ? storeReal.toLowerCase() : storeReal;
    const existing = registry.get(registryKey);
    if (existing && !existing.closed) {
      existing.refCount += 1;
      if (options.retentionDays !== undefined) existing.retentionDays = clampRetentionDays(options.retentionDays);
      try {
        return { ok: true, store: existing, scope: existing.scopeFor(rootReal), events: [] };
      } catch (error) {
        existing.release();
        const classified = classifySqliteError(error);
        return { ok: false, availability: availabilityForError(classified) };
      }
    }
    const maxTotalBytes = Math.max(64, Math.min(65536, Math.floor(options.maxTotalMiB ?? 2048))) * 1024 * 1024;
    const inlineMaxBytes = Math.max(4, Math.min(128, Math.floor(options.inlineMessageMaxKiB ?? 64))) * 1024;
    const store = new ContextStore(
      storeReal, explicitDirectory, pathClass.oneDrive, maxTotalBytes, inlineMaxBytes, platform, options.clock,
      options.appVersion ?? CONNECT_CODE_VERSION, registryKey,
    );
    if (options.retentionDays !== undefined) store.retentionDays = clampRetentionDays(options.retentionDays);
    const opened = store.openDatabaseFile(explicitDirectory ? undefined : rootReal);
    if (!opened.ok) return opened;
    store.refCount = 1;
    registry.set(registryKey, store);
    installExitHook();
    const events: StoreOpenEvent[] = [...opened.events];
    if (pathClass.oneDrive) events.push({ kind: "onedrive" });
    let scope: ProjectScope;
    try {
      scope = store.scopeFor(rootReal);
    } catch (error) {
      store.release();
      return { ok: false, availability: availabilityForError(classifySqliteError(error)) };
    }
    if (scope.movedFromOtherRoot) events.push({ kind: "moved" });
    return { ok: true, store, scope, events };
  }

  /**
   * 읽기 전용 열기 — Plan 168 §5.5 · Plan 173 §2.4(MCP 사이드카). 이미 있는 DB 를 `readOnly` 연결로만 연다.
   *
   * **하지 않는 것:** 폴더 · 파일 만들기(`mkdir` 없음 — DB 가 없으면 `not-created-yet`), 마이그레이션, 열 때 `quick_check`, 자동 격리,
   * `wal_checkpoint`(열 때 · 주기 · 닫을 때), `open.<pid>` 표지, 레지스트리 등록(엔진의 같은 경로 연결과 섞이지 않는다), 프로젝트 행 기록.
   * 스키마 판이 이 앱의 최신 판과 다르면 열지 않는다(더 새 판 `schema-newer`, 더 낮은 판 `schema-older` — 올리지 않는다).
   * 판정 규칙(작업공간 · 네트워크 경로 · 링크 탈출 · 이 앱이 만든 DB · git 추적)은 `open` 과 같다.
   */
  static openReadOnly(options: Pick<ContextStoreOpenOptions, "workspaceRoot" | "workspaceExplicit" | "directory" | "platform" | "homedir" | "env" | "clock" | "pathDeps">): ContextStoreOpenResult {
    const probe = probeSqlite();
    if (probe.state !== "available") return { ok: false, availability: probe };
    const platform = options.platform ?? process.platform;
    const deps = { platform, homedir: options.homedir ?? os.homedir(), env: options.env ?? process.env };
    const noWorkspace = classifyWorkspace(options.workspaceRoot, options.workspaceExplicit, deps);
    if (noWorkspace) return { ok: false, availability: unavailable("no-workspace", noWorkspace) };
    let rootReal: string;
    try {
      rootReal = realpathSync.native(options.workspaceRoot!);
      if (!statSync(rootReal).isDirectory()) return { ok: false, availability: unavailable("no-workspace", "no-workspace-folder") };
    } catch {
      return { ok: false, availability: unavailable("no-workspace", "no-workspace-folder") };
    }
    const explicitDirectory = typeof options.directory === "string" && options.directory.trim() !== "";
    if (explicitDirectory && !path.isAbsolute(options.directory!.trim())) return { ok: false, availability: unavailable("open-failed", "directory-not-absolute") };
    const storeDir = explicitDirectory ? path.resolve(options.directory!.trim()) : defaultStoreDir(options.workspaceRoot!);
    if (storeDir === undefined) return { ok: false, availability: unavailable("open-failed", "cannot-open") };
    const pathClass = classifyStorePath(storeDir, { ...deps, ...options.pathDeps });
    if (pathClass.kind === "network") return { ok: false, availability: unavailable("network-fs", pathClass.detailCode) };
    if (!explicitDirectory && defaultLocationEscapes(storeDir, platform)) return { ok: false, availability: unavailable("open-failed", "link-escape") };
    const dbFile = path.join(storeDir, CONTEXT_STORE_DB_FILE);
    if (!existsSync(dbFile)) return { ok: false, availability: unavailable("open-failed", "not-created-yet") };
    let storeReal: string;
    try {
      storeReal = realpathSync.native(storeDir);
      for (const name of ["blobs", CONTEXT_STORE_DB_FILE, `${CONTEXT_STORE_DB_FILE}-wal`, `${CONTEXT_STORE_DB_FILE}-shm`]) assertNotLinkedOut(storeReal, path.join(storeReal, name), platform);
    } catch (error) {
      if (error instanceof ContextStoreError) return { ok: false, availability: availabilityForError(error) };
      return { ok: false, availability: availabilityForError(classifySqliteError(error)) };
    }
    // git 추적 검사는 저장 폴더가 작업공간 **안**일 때만 뜻이 있다(1.8.0: 기본 위치는 밖이다 — 홈을 작업공간으로 연 경우만 안).
    if (!explicitDirectory && isWithin(rootReal, storeReal, platform)) {
      const gitState = trackedByGitCached(rootReal, path.join(storeReal, CONTEXT_STORE_DB_FILE));
      if (gitState !== "untracked") return { ok: false, availability: unavailable("open-failed", gitState === "tracked" ? "tracked-by-git" : "git-check-failed") };
    }
    let db: SqliteHandle | undefined;
    try {
      db = openDatabase(path.join(storeReal, CONTEXT_STORE_DB_FILE), { readOnly: true });
      const state = readSchemaState(db);
      if (isSchemaNewer(state)) {
        db.close();
        return { ok: false, availability: unavailable("schema-newer", "schema-newer") };
      }
      if (state.version !== latestSchemaVersion()) {
        db.close();
        return { ok: false, availability: unavailable("open-failed", "schema-older") };
      }
      if (!looksAppCreated(db)) {
        db.close();
        return { ok: false, availability: unavailable("open-failed", "foreign-database") };
      }
    } catch (error) {
      try { db?.close(); } catch { /* 원래 오류로 답한다 */ }
      const classified = classifySqliteError(error);
      if (classified.code === "CORRUPT") return { ok: false, availability: unavailable("corrupt", "corrupt-quarantine-failed") };
      return { ok: false, availability: availabilityForError(classified) };
    }
    const store = new ContextStore(
      storeReal, explicitDirectory, pathClass.oneDrive, 0, 0, platform, options.clock, CONNECT_CODE_VERSION, `readonly:${randomUUID()}`,
    );
    store.db = db;
    store.readOnly = true;
    store.refCount = 1;
    store.quickCheck = "skipped-large";
    try {
      const generationRow = db.prepare("SELECT value FROM store_meta WHERE key = 'generation'").get();
      store.generation = generationRow && typeof generationRow.value === "string" ? Number.parseInt(generationRow.value, 10) || 1 : 1;
      const root = canonicalizeRoot(rootReal, platform);
      const meta = db.prepare("SELECT value FROM store_meta WHERE key = 'project_id'").get();
      const moved = !explicitDirectory && meta !== undefined && meta.value !== projectIdFor(root);
      return { ok: true, store, scope: new ProjectScope(SCOPE_TOKEN, store, root, moved), events: moved ? [{ kind: "moved" }] : [] };
    } catch (error) {
      store.closeNow();
      return { ok: false, availability: availabilityForError(classifySqliteError(error)) };
    }
  }

  /**
   * DB 파일 열기. `workspaceRootReal` 은 기본 위치일 때만 — 그때 이미 있는 DB 가 git 에 추적되면 열지 않는다(리뷰 Medium).
   */
  private openDatabaseFile(workspaceRootReal?: string): { ok: true; events: StoreOpenEvent[] } | { ok: false; availability: UnavailableStore } {
    const events: StoreOpenEvent[] = [];
    const blobsDir = path.join(this.dir, "blobs");
    try {
      // 저장소가 여는 파일 · 폴더는 하나하나 링크가 아니어야 한다(리뷰 High). SQLite 가 스스로 만드는 짝 파일(-wal · -shm · -journal)도.
      for (const name of ["blobs", "backups", CONTEXT_STORE_DB_FILE, `${CONTEXT_STORE_DB_FILE}-wal`, `${CONTEXT_STORE_DB_FILE}-shm`, `${CONTEXT_STORE_DB_FILE}-journal`]) {
        assertNotLinkedOut(this.dir, path.join(this.dir, name), this.platform);
      }
      mkdirSync(blobsDir, { recursive: true, mode: 0o700 });
      if (!isWithin(this.dir, realpathSync.native(blobsDir), this.platform)) return { ok: false, availability: unavailable("open-failed", "link-escape") };
    } catch (error) {
      if (error instanceof ContextStoreError) return { ok: false, availability: availabilityForError(error) };
      return { ok: false, availability: availabilityForError(classifySqliteError(error)) };
    }
    let isNew = !existsSync(this.dbFile);
    // git 추적 검사는 DB 가 작업공간 **안**일 때만 한다 — 밖(1.8.0 기본 위치)의 파일을 git 에 물으면 "모름"이 되어 열리지 않는다.
    if (!isNew && workspaceRootReal && isWithin(workspaceRootReal, this.dbFile, this.platform)) {
      const gitState = trackedByGit(workspaceRootReal, this.dbFile);
      if (gitState !== "untracked") return { ok: false, availability: unavailable("open-failed", gitState === "tracked" ? "tracked-by-git" : "git-check-failed") };
    }
    let generationForNew = countQuarantined(this.dir) + 1;
    let db: SqliteHandle | undefined;
    if (!isNew) {
      let corrupt = false;
      let size = 0;
      try { size = statSync(this.dbFile).size; } catch { size = 0; }
      try {
        // 파일에 쓰는 PRAGMA 는 미룬다 — 무결성 · 스키마 판을 쓰기 없이 먼저 본다(§6.3 "구판이 열면 쓰기 0").
        db = openDatabase(this.dbFile, { deferJournalPragmas: true });
        // 더 새 판이 만든 DB 는 무결성 검사보다 **먼저** 거절한다 — 이 SQLite 가 모르는 형식을 손상으로 오판해 옮기지(격리) 않게.
        if (isSchemaNewer(readSchemaState(db))) {
          db.close();
          return { ok: false, availability: unavailable("schema-newer", "schema-newer") };
        }
        // 이 앱이 만든 DB 표식(`store_meta.store_id`)이 없으면 열지 않는다(리뷰 Medium — 미리 심어 둔 DB). 표가 없는 빈 DB 는 만들다 멈춘 것이라 통과.
        if (!looksAppCreated(db)) {
          db.close();
          return { ok: false, availability: unavailable("open-failed", "foreign-database") };
        }
        if (size <= QUICK_CHECK_MAX_BYTES) {
          const rows = db.prepare("PRAGMA quick_check").all();
          const ok = rows.length === 1 && Object.values(rows[0]!)[0] === "ok";
          if (!ok) corrupt = true;
          this.quickCheck = "ok";
        } else {
          this.quickCheck = "skipped-large";
        }
      } catch (error) {
        const classified = classifySqliteError(error);
        if (classified.code !== "CORRUPT") {
          try { db?.close(); } catch { /* 원래 오류로 답한다 */ }
          return { ok: false, availability: availabilityForError(classified) };
        }
        corrupt = true;
      }
      if (corrupt) {
        try { db?.close(); } catch { /* 격리 전에 닫는다 */ }
        db = undefined;
        const quarantine = this.quarantine();
        if (!quarantine.ok) return { ok: false, availability: unavailable("corrupt", quarantine.detailCode) };
        generationForNew = quarantine.generation;
        events.push({ kind: "quarantined", relativeFile: quarantine.relativeFile, generation: quarantine.generation });
        this.quickCheck = "after-quarantine";
        isNew = true;
      }
    }
    try {
      if (!db) db = openDatabase(this.dbFile, { deferJournalPragmas: true });
      const state = readSchemaState(db);
      if (isSchemaNewer(state)) {
        db.close();
        return { ok: false, availability: unavailable("schema-newer", "schema-newer") };
      }
      const handle = db;
      retryWhenBusySync(() => applyJournalPragmas(handle, isNew));
      // 이 앱이 만든 DB 표식(store_id)은 첫 마이그레이션과 **같은 트랜잭션**에서 남긴다 — 그 사이에 죽어 표식 없는 DB 가 남지 않게.
      retryWhenBusySync(() => applyMigrations(handle, {
        appVersion: this.appVersion,
        now: () => this.now(),
        seedMeta: () => [["store_id", randomUUID().replace(/-/g, "")], ["created_at", this.now()], ["generation", String(generationForNew)]],
      }));
      retryWhenBusySync(() => withImmediateTransaction(handle, () => {
        const put = handle.prepare("INSERT INTO store_meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO NOTHING");
        put.run("store_id", randomUUID().replace(/-/g, ""));
        put.run("created_at", this.now());
        put.run("generation", String(generationForNew));
      }));
      const generationRow = handle.prepare("SELECT value FROM store_meta WHERE key = 'generation'").get();
      this.generation = generationRow && typeof generationRow.value === "string" ? Number.parseInt(generationRow.value, 10) || 1 : 1;
      try {
        this.lastCheckpoint = checkpointResult(handle.prepare("PRAGMA wal_checkpoint(TRUNCATE)").get());
      } catch {
        // 지난 프로세스의 WAL 회수는 최선의 노력이다 — 실패를 무시한다(§5.2).
      }
    } catch (error) {
      try { db?.close(); } catch { /* 원래 오류로 답한다 */ }
      const classified = classifySqliteError(error);
      if (classified.code === "CORRUPT") return { ok: false, availability: unavailable("corrupt", "corrupt-quarantine-failed") };
      return { ok: false, availability: availabilityForError(classified) };
    }
    this.db = db;
    const marker = path.join(this.dir, `open.${process.pid}`);
    try {
      // 이미 있는 것(지난 같은 PID 의 표지 · 심어 둔 링크)은 그 항목 자체를 지우고 새로 만든다 — 링크를 따라 바깥 파일에 쓰지 않는다(리뷰 High).
      if (existsSync(marker) || isLinkPath(marker)) unlinkSync(marker);
      this.writeMarker();
    } catch {
      // 표지를 못 남기면 다른 프로세스의 격리 판정이 이 프로세스를 "죽었다" 로 볼 수 있다 — 그래도 동작은 막지 않는다.
    }
    // 리뷰 M3: 쓰지 않고 오래 열려 있어도 표지를 갱신한다(unref — 이 타이머가 프로세스를 붙잡지 않는다). 닫을 때 멈춘다.
    this.markerTimer = setInterval(() => this.refreshMarker(true), MARKER_REFRESH_MS);
    this.markerTimer.unref?.();
    return { ok: true, events };
  }

  /**
   * 수동 격리 — `/context-store doctor --quarantine`(§12). 연결을 닫고 같은 옮기기 절차를 밟는다. 새 세대는 다음 열기에서 시작한다.
   * 살아 있는 다른 writer 가 있으면 옮기지 않는다.
   */
  quarantineByRequest(): { ok: true; relativeFile: string } | { ok: false; detailCode: StoreDetailCode } {
    this.closeNow();
    const result = this.quarantine(true);
    return result.ok ? { ok: true, relativeFile: result.relativeFile } : result;
  }

  /** 손상 격리(§12-2) — 옮기기만 한다(삭제 금지). 자동 격리는 프로세스당 같은 경로 1회(`manual` 은 사용자 명령이라 예외). */
  private quarantine(manual = false): { ok: true; relativeFile: string; generation: number } | { ok: false; detailCode: StoreDetailCode } {
    if (!manual && quarantinedThisProcess.has(this.registryKey)) return { ok: false, detailCode: "corrupt-quarantine-failed" };
    let writerAlive: boolean;
    try {
      writerAlive = otherLiveWriter(this.dir);
    } catch {
      writerAlive = true;
    }
    if (writerAlive) return { ok: false, detailCode: "corrupt-writer-alive" };
    const previous = readGenerationBestEffort(this.dbFile);
    const stamp = compactStamp(this.clock ? this.clock() : new Date());
    const base = `${CONTEXT_STORE_DB_FILE}.corrupt-${stamp}`;
    try {
      renameSync(this.dbFile, path.join(this.dir, base));
    } catch {
      return { ok: false, detailCode: "corrupt-quarantine-failed" };
    }
    // WAL · SHM 도 함께 옮겨야 한다 — 남으면 새 DB 가 옛 WAL 을 같은 이름으로 만난다. 하나라도 못 옮기면 되돌리고 격리 실패로 답한다(리뷰 권장 11).
    const moved: Array<[string, string]> = [[this.dbFile, path.join(this.dir, base)]];
    for (const suffix of ["-wal", "-shm"]) {
      const source = `${this.dbFile}${suffix}`;
      if (!existsSync(source)) continue;
      const target = path.join(this.dir, `${base}${suffix}`);
      try {
        renameSync(source, target);
        moved.push([source, target]);
      } catch {
        for (const [original, current] of moved.reverse()) {
          try { renameSync(current, original); } catch { /* 되돌리기도 실패 — 다음 열기가 다시 판정한다 */ }
        }
        return { ok: false, detailCode: "corrupt-quarantine-failed" };
      }
    }
    quarantinedThisProcess.add(this.registryKey);
    const relativeFile = this.relativeLocation(base);
    this.quarantinedFiles.push(relativeFile);
    const generation = Math.max(previous + 1, countQuarantined(this.dir) + 1);
    return { ok: true, relativeFile, generation };
  }

  /** 화면에 보일 위치 — 기본 위치 상대 또는 `<custom>`(절대 경로를 싣지 않는다). */
  relativeLocation(child?: string): string {
    const base = this.explicitDirectory ? "<custom>" : CONTEXT_STORE_RELATIVE_DIR;
    return child ? `${base}/${child}` : base;
  }

  /** 이 저장소에서 작업공간 루트의 범위 토큰. 기본 위치 DB 의 첫 프로젝트와 다르면 이동으로 본다(§9). */
  scopeFor(rootReal: string): ProjectScope {
    const root = canonicalizeRoot(rootReal, this.platform);
    const projectId = projectIdFor(root);
    const db = this.handle();
    let moved = false;
    // 이미 기록돼 있으면 쓰지 않는다(리뷰 권장 14 — 열 때마다 쓰기 트랜잭션을 잡지 않게).
    const metaNow = db.prepare("SELECT value FROM store_meta WHERE key = 'project_id'").get();
    const projectRow = db.prepare("SELECT 1 AS present FROM projects WHERE project_id = ?").get(projectId);
    if (metaNow && projectRow) {
      const known = new ProjectScope(SCOPE_TOKEN, this, root, !this.explicitDirectory && metaNow.value !== projectId);
      this.openedScopes.set(projectId, known);
      return known;
    }
    retryWhenBusySync(() => withImmediateTransaction(db, () => {
      const meta = db.prepare("SELECT value FROM store_meta WHERE key = 'project_id'").get();
      if (!meta) {
        db.prepare("INSERT INTO store_meta(key, value) VALUES ('project_id', ?) ON CONFLICT(key) DO NOTHING").run(projectId);
        db.prepare("INSERT INTO store_meta(key, value) VALUES ('canonical_root', ?) ON CONFLICT(key) DO NOTHING").run(root.canonicalRoot);
      } else if (!this.explicitDirectory && meta.value !== projectId) {
        moved = true;
      }
      db.prepare("INSERT INTO projects(project_id, canonical_root, display_name, created_at) VALUES (?, ?, ?, ?) ON CONFLICT(project_id) DO NOTHING")
        .run(projectId, root.canonicalRoot, projectDisplayName(root), this.now());
    }));
    const scope = new ProjectScope(SCOPE_TOKEN, this, root, moved);
    this.openedScopes.set(projectId, scope);
    return scope;
  }

  /** 살아 있는 다른 writer(다른 프로세스의 `open.<pid>`)가 있는가 — 판별 실패는 있음(Plan 173 §6.3 `--all`). */
  otherWriterAlive(): boolean {
    try {
      return otherLiveWriter(this.dir);
    } catch {
      return true;
    }
  }

  /** 범위에 묶인 원장(§8.3). 같은 범위는 같은 원장 객체다 — 세션별 sync 직렬화가 그 안에 있다. */
  ledgerFor(scope: ProjectScope): MessageLedger {
    this.assertScope(scope);
    let ledger = this.ledgers.get(scope.projectId);
    if (!ledger) {
      ledger = new MessageLedger(this, scope);
      this.ledgers.set(scope.projectId, ledger);
    }
    return ledger;
  }

  /** 범위에 묶인 아티팩트 저장소(Plan 169 §7). 같은 범위는 같은 객체다. */
  artifactsFor(scope: ProjectScope): ArtifactRepository {
    this.assertScope(scope);
    let repository = this.artifactRepositories.get(scope.projectId);
    if (!repository) {
      repository = new ArtifactRepository(this, scope);
      this.artifactRepositories.set(scope.projectId, repository);
    }
    return repository;
  }

  /**
   * 범위에 묶인 색인기(Plan 170 §6). 같은 범위는 같은 객체다 — 큐 · 진행 · 실패 기억이 그 안에 있다. 설정은 마지막으로 넘긴 값이 이긴다.
   * 처음 만들 때 `pending` 원천을 다시 큐에 넣는다(§6.0).
   */
  indexerFor(scope: ProjectScope, config: IndexerConfig): ContextIndexer {
    this.assertScope(scope);
    // 읽기 전용 연결에는 색인기가 없다 — 처음 쓸 때의 정리(`cleanupLeftovers`) · 재큐잉이 쓰기다(Plan 173 §2.4).
    if (this.readOnly) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE", "permission-denied");
    let indexer = this.indexers.get(scope.projectId);
    if (!indexer) {
      indexer = new ContextIndexer(this, scope, config);
      this.indexers.set(scope.projectId, indexer);
      indexer.requeuePending();
    } else {
      indexer.configure(config);
    }
    return indexer;
  }

  /**
   * 범위에 묶인 세션 이벤트 저널(Plan 171 §7). 같은 범위는 같은 객체다 — 버퍼 · 상태 캐시 · 진단이 그 안에 있다. 기록 직후 `pending` 이벤트를
   * 이 범위의 색인기(있으면)에 알린다(Plan 170 §6 — 이벤트 원천).
   */
  journalFor(scope: ProjectScope): EventJournal {
    this.assertScope(scope);
    let journal = this.journals.get(scope.projectId);
    if (!journal) {
      journal = new EventJournal(this, scope);
      journal.onRecorded = (eventIds) => this.indexers.get(scope.projectId)?.afterEventsRecorded(eventIds);
      this.journals.set(scope.projectId, journal);
    }
    return journal;
  }

  /** 범위에 묶인 압축 블록 원장(Plan 172 §4 · §8). 같은 범위는 같은 객체다. */
  compressionFor(scope: ProjectScope): CompressionLedger {
    this.assertScope(scope);
    let ledger = this.compressions.get(scope.projectId);
    if (!ledger) {
      ledger = new CompressionLedger(this, scope);
      this.compressions.set(scope.projectId, ledger);
    }
    return ledger;
  }

  /** CLI 종료 · 세션 끝 — 이 저장소의 저널들. */
  journalsForFlush(): EventJournal[] {
    return this.closed ? [] : [...this.journals.values()];
  }

  /** CLI 종료 비우기용 — 이 저장소의 색인기들. */
  indexersForDrain(): ContextIndexer[] {
    return this.closed ? [] : [...this.indexers.values()];
  }

  /** 이미 만들어진 색인기(원장 sync 뒤 알림용) — 없으면 `undefined`(색인을 쓰는 손잡이가 아직 없다). */
  existingIndexer(projectId: string): ContextIndexer | undefined {
    return this.indexers.get(projectId);
  }

  assertScope(scope: ProjectScope): void {
    if (!(scope instanceof ProjectScope) || scope.store !== this) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE");
  }

  /** 열기 표지를 쓴(갱신한) 시각 — 0 이면 표지를 쓴 적이 없다. */
  private markerTouchedAt = 0;
  private markerTimer: NodeJS.Timeout | undefined;

  /**
   * 열기 표지를 새로 쓴다(`wx` — 이미 있거나 링크면 실패). writer ID(Plan 172 독립 리뷰 F3)는 다른 프로세스의 블록 조정이 "이 PID 가 그 블록을 쓴
   * 프로세스인가" 를 PID 재사용과 구별하게 하고, host(F3 잔존)는 다른 호스트의 프로세스가 이 PID 를 자기 PID 공간으로 판정하지 않게 한다(해시만).
   */
  private writeMarker(): void {
    writeFileSync(path.join(this.dir, `open.${process.pid}`), JSON.stringify({ pid: process.pid, startedAt: this.now(), writerId: PROCESS_WRITER_ID, host: PROCESS_HOST }), { mode: 0o600, flag: "wx" });
    this.markerTouchedAt = Date.now();
  }

  /**
   * F3 잔존: 다른 호스트의 프로세스는 이 표지를 수정 시각 기준 만료(`FOREIGN_MARKER_TTL_MS`)로만 판정한다 — 열려 있는 동안 `MARKER_REFRESH_MS` 마다
   * (타이머 · 쓰기 경로) 수정 시각을 갱신한다. 리뷰 M3: 표지가 사라졌으면(다른 호스트가 만료로 지웠다) `wx` 로 다시 만든다. 링크 · 디렉터리면
   * 건드리지 않는다. 실패는 무시한다(다음 주기에 다시).
   */
  private refreshMarker(force = false): void {
    if (this.closed || this.readOnly || this.markerTouchedAt === 0) return;
    if (!force && Date.now() - this.markerTouchedAt < MARKER_REFRESH_MS) return;
    this.markerTouchedAt = Date.now();
    const marker = path.join(this.dir, `open.${process.pid}`);
    try {
      let info;
      try {
        info = lstatSync(marker);
      } catch (error) {
        if ((error as NodeJS.ErrnoException)?.code === "ENOENT") this.writeMarker();
        return;
      }
      if (!info.isFile()) return;
      const now = new Date();
      utimesSync(marker, now, now);
    } catch {
      // 갱신 실패 — 다음 주기에 다시 한다.
    }
  }

  /** 시험 전용 — 표지 갱신을 지금 한 번(타이머 주기를 기다리지 않는다). */
  refreshMarkerForTests(): void {
    this.refreshMarker(true);
  }

  /** 쓰기 횟수를 세고 200회마다 PASSIVE checkpoint(§5.2). */
  noteWrites(count: number): void {
    if (this.readOnly) return;
    this.refreshMarker();
    const before = Math.floor(this.writeCount / CHECKPOINT_EVERY_WRITES);
    this.writeCount += Math.max(0, count);
    if (Math.floor(this.writeCount / CHECKPOINT_EVERY_WRITES) === before) return;
    try {
      this.lastCheckpoint = checkpointResult(this.handle().prepare("PRAGMA wal_checkpoint(PASSIVE)").get());
    } catch {
      // checkpoint 실패는 다음 주기에 다시 한다.
    }
  }

  /** Internal index SQL only. FTS writes and their PASSIVE checkpoint run off the host event loop. */
  async writeIndexBatch(sql: string, rows: readonly (readonly (string | number | null)[])[], writes: number): Promise<number> {
    const db = this.handle();
    if (this.readOnly) throw new ContextStoreError("CONTEXT_STORE_UNAVAILABLE");
    if (!this.indexBatchWriter) {
      const stat = statSync(this.dbFile);
      const storeId = String(db.prepare("SELECT value FROM store_meta WHERE key = 'store_id'").get()?.value ?? "");
      this.indexBatchWriter = new IndexBatchWriter({ file: this.dbFile, dev: String(stat.dev), ino: String(stat.ino), storeId, generation: this.generation });
    }
    const result = await this.indexBatchWriter.run(sql, rows, writes);
    if (result.changes > 0) this.writeCount += Math.max(0, writes);
    if (result.checkpoint) this.lastCheckpoint = result.checkpoint;
    return result.changes;
  }

  /** DB + WAL + SHM + blob 바이트 — 쿼터 판정의 기준. 처음 한 번 걷고 이후 기록마다 더한다. */
  async usedBytes(): Promise<number> {
    if (this.usageBytes === undefined) {
      let total = 0;
      for (const suffix of ["", "-wal", "-shm"]) {
        try { total += statSync(`${this.dbFile}${suffix}`).size; } catch { /* 없는 파일 */ }
      }
      total += (await this.blobs.totalBytes()).bytes;
      this.usageBytes = total;
    }
    return this.usageBytes;
  }

  /**
   * 쓰기 전에 여유를 예약한다(§13.1-5). 상한을 넘으면 false — 새 원본 저장을 멈추고 아무것도 지우지 않는다(§11).
   * 예약은 `settleReservation` 으로 사용량에 옮기거나 푼다.
   */
  async reserve(bytes: number): Promise<boolean> {
    const used = await this.usedBytes();
    if (used + this.reservedBytes + bytes > this.maxTotalBytes) return false;
    this.reservedBytes += bytes;
    return true;
  }

  settleReservation(reserved: number, actuallyWritten: number): void {
    this.reservedBytes = Math.max(0, this.reservedBytes - reserved);
    this.usageBytes = (this.usageBytes ?? 0) + Math.max(0, actuallyWritten);
  }

  /** run 이 끝나고 조용하면 정리한다(§7.4 — 열 때가 아니라 유휴 시점). 타이머는 프로세스를 붙잡지 않는다. */
  scheduleMaintenance(): void {
    if (this.closed || this.readOnly || this.maintenanceTimer) return;
    this.maintenanceTimer = setTimeout(() => {
      this.maintenanceTimer = undefined;
      this.runMaintenance().catch(() => undefined);
    }, MAINTENANCE_DELAY_MS);
    this.maintenanceTimer.unref?.();
  }

  /**
   * 정리 한 번(§7.4): 고아 blob(첫 실행 dry-run → 이후 유예 뒤 삭제) · incremental_vacuum · PASSIVE checkpoint.
   * 첫 실행 표시와 참조 없는 blob 계획은 `store_meta` 에 남긴다.
   */
  async runMaintenance(): Promise<OrphanReport | undefined> {
    if (this.closed || this.failure || this.maintenanceRunning) return undefined;
    this.maintenanceRunning = true;
    try {
      const db = this.handle();
      const plannedAt = db.prepare("SELECT value FROM store_meta WHERE key = 'gc_planned_at'").get();
      const planRow = db.prepare("SELECT value FROM store_meta WHERE key = 'gc_unreferenced_plan'").get();
      let planned: string[] = [];
      try {
        planned = planRow && typeof planRow.value === "string" ? (JSON.parse(planRow.value) as unknown[]).filter((v): v is string => typeof v === "string") : [];
      } catch {
        planned = [];
      }
      const report = await this.blobs.collectGarbage({ allowDelete: plannedAt !== undefined, plannedUnreferenced: planned, pinned: this.pins });
      if (!this.closed && !this.failure) {
        const handle = this.handle();
        withImmediateTransaction(handle, () => {
          const put = handle.prepare("INSERT INTO store_meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value");
          if (!plannedAt) put.run("gc_planned_at", this.now());
          put.run("gc_unreferenced_plan", JSON.stringify(report.nextPlan));
        });
        if (Number(readPragma(handle, "auto_vacuum")) === 2) {
          const pageSize = Number(readPragma(handle, "page_size")) || 4096;
          handle.exec(`PRAGMA incremental_vacuum(${Math.max(1, Math.floor(INCREMENTAL_VACUUM_BYTES / pageSize))})`);
        }
        // Plan 173 §6.2 · §4: 보존 정리(이 프로세스가 연 범위 — 첫 계산은 계획만) · 지표 보존(90일, 범위별 — runRetention 맨 앞).
        for (const scope of this.openedScopes.values()) {
          if (this.closed || this.failure) break;
          await runRetention(this, scope, this.retentionDays).catch(() => undefined);
        }
        this.lastCheckpoint = checkpointResult(handle.prepare("PRAGMA wal_checkpoint(PASSIVE)").get());
        this.usageBytes = undefined;
      }
      return report;
    } catch (error) {
      if (error instanceof ContextStoreError) this.lastErrorCode = error.detailCode ?? error.code;
      return undefined;
    } finally {
      this.maintenanceRunning = false;
    }
  }

  /** 상태 요약 — `/context-store status` · 데스크톱 진단. 경로는 상대 표기만. */
  statusSnapshot(): ContextStoreStatusSnapshot {
    let schemaVersion = 0;
    try {
      schemaVersion = readSchemaState(this.handle()).version;
    } catch {
      schemaVersion = 0;
    }
    return {
      availability: this.availability(),
      schemaVersion,
      generation: this.generation,
      location: this.relativeLocation(),
      explicitDirectory: this.explicitDirectory,
      quickCheck: this.quickCheck,
      quarantinedFiles: [...this.quarantinedFiles],
      oneDrive: this.oneDrive,
      ...(this.lastCheckpoint ? { lastCheckpoint: this.lastCheckpoint } : {}),
      ...(this.lastErrorCode ? { lastErrorCode: this.lastErrorCode } : {}),
      maxTotalMiB: Math.round(this.maxTotalBytes / (1024 * 1024)),
    };
  }

  /** 파일 크기(DB · WAL · blob) — doctor. */
  async sizes(): Promise<{ dbBytes: number; walBytes: number; blobFiles: number; blobBytes: number }> {
    const size = (file: string): number => { try { return statSync(file).size; } catch { return 0; } };
    const blobs = await this.blobs.totalBytes();
    return { dbBytes: size(this.dbFile), walBytes: size(`${this.dbFile}-wal`), blobFiles: blobs.files, blobBytes: blobs.bytes };
  }

  /**
   * 백업(§13 · §13.1) — 명시 명령으로만. 반환값의 경로는 기본 위치 상대다.
   *
   * 1. 저장소 단위 잠금으로 다른 백업 · 정리와 직렬화한다(긴 blob 복사 동안 DB 쓰기 트랜잭션을 잡지 않는다).
   * 2. 온라인 DB 복사를 먼저 확정하고, **그 복사본**이 참조하는 blob 목록을 얻어 백업이 끝날 때까지 정리에서 보호(pin)한다.
   * 3. blob 은 원본 해시를 검증한 뒤 하드링크(같은 볼륨), 실패하면 복사. 누락 · 손상은 manifest 에 그대로 적는다.
   * 4. `.tmp-…` 폴더에서 만들고 manifest 까지 쓴 뒤 rename 으로 공개한다 — 중간 실패 · kill 은 완료 백업으로 보이지 않는다.
   */
  async backup(): Promise<{ relativeDir: string; blobCount: number; missingBlobs: number; dbBytes: number }> {
    const backupsDir = path.join(this.dir, "backups");
    assertNotLinkedOut(this.dir, backupsDir, this.platform);
    await mkdir(backupsDir, { recursive: true, mode: 0o700 });
    assertNotLinkedOut(this.dir, backupsDir, this.platform);
    return withFileLock(path.join(backupsDir, "backup.lock"), async () => {
      const db = this.handle();
      // 잠금 안에서 남아 있는 `.tmp-…` 는 죽은 백업의 것이다(백업은 이 잠금으로 프로세스 사이에서도 직렬이다) — 지운다(리뷰 권장 17).
      for (const entry of await readdir(backupsDir, { withFileTypes: true }).catch(() => [])) {
        if (/^\.tmp-/.test(entry.name) && entry.isDirectory() && !entry.isSymbolicLink()) {
          await rm(path.join(backupsDir, entry.name), { recursive: true, force: true }).catch(() => undefined);
        }
      }
      const stamp = compactStamp(this.clock ? this.clock() : new Date()).replace(/^(\d{8})T(\d{6}).*$/, "$1-$2");
      const tmpDir = path.join(backupsDir, `.tmp-${stamp}-${randomUUID().slice(0, 8)}`);
      await mkdir(tmpDir, { recursive: true, mode: 0o700 });
      const pinned: string[] = [];
      try {
        const targetDb = path.join(tmpDir, CONTEXT_STORE_DB_FILE);
        await backupDatabase(db, targetDb);
        const copy = openDatabase(targetDb, { readOnly: true });
        let referenced: Array<{ sha: string; bytes: number }>;
        let projects: string[];
        let messageCount: number;
        let restricted: number;
        try {
          // 원장 메시지와 아티팩트(Plan 169 v2)가 참조하는 blob 모두.
          referenced = copy.prepare(
            "SELECT r.sha AS sha, COALESCE(b.byte_length, 0) AS bytes FROM ("
            + "SELECT blob_sha256 AS sha FROM messages WHERE blob_sha256 IS NOT NULL "
            + "UNION SELECT blob_sha256 AS sha FROM artifacts WHERE blob_sha256 IS NOT NULL) r LEFT JOIN blobs b ON b.sha256 = r.sha",
          ).all().map((row) => ({ sha: String(row.sha), bytes: Number(row.bytes) || 0 }));
          projects = copy.prepare("SELECT project_id FROM projects ORDER BY project_id").all().map((row) => String(row.project_id));
          messageCount = Number(copy.prepare("SELECT COUNT(*) AS n FROM messages").get()?.n ?? 0);
          restricted = Number(copy.prepare("SELECT COUNT(*) AS n FROM messages WHERE sensitivity = 'restricted'").get()?.n ?? 0);
        } finally {
          copy.close();
        }
        for (const blob of referenced) {
          this.pins.add(blob.sha);
          pinned.push(blob.sha);
        }
        const blobEntries: Array<{ sha256: string; bytes: number; state: "copied" | "linked" | "missing" | "corrupt" }> = [];
        for (const blob of referenced) {
          let state: "copied" | "linked" | "missing" | "corrupt";
          try {
            await this.blobs.getVerified(blob.sha);
            const source = this.blobs.sourcePathForBackup(blob.sha);
            const targetShard = path.join(tmpDir, "blobs", blob.sha.slice(0, 2));
            await mkdir(targetShard, { recursive: true, mode: 0o700 });
            const target = path.join(targetShard, blob.sha);
            state = await link(source, target).then(() => "linked" as const, async () => {
              await copyFile(source, target);
              return "copied" as const;
            });
          } catch (error) {
            state = error instanceof ContextStoreError && error.code === "ARTIFACT_HASH_MISMATCH" ? "corrupt" : "missing";
          }
          blobEntries.push({ sha256: blob.sha, bytes: blob.bytes, state });
        }
        const dbBytes = (await stat(targetDb)).size;
        const dbSha256 = await sha256OfFile(targetDb);
        const manifest = {
          format: 1,
          createdAt: this.now(),
          appVersion: this.appVersion,
          schemaVersion: latestSchemaVersion(),
          canonicalVersion: 1,
          generation: this.generation,
          projects,
          messages: messageCount,
          restrictedMessages: restricted,
          db: { file: CONTEXT_STORE_DB_FILE, bytes: dbBytes, sha256: dbSha256 },
          blobs: blobEntries,
          missingBlobs: blobEntries.filter((entry) => entry.state === "missing" || entry.state === "corrupt").map((entry) => entry.sha256),
          notIncluded: ["image attachments (.connect-code/attachments)", "workspace files referenced by read_file results"],
          warning: "This backup contains original conversation content. Keep it with the same permissions as the store.",
        };
        await writeFile(path.join(tmpDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`, { encoding: "utf8", mode: 0o600 });
        let finalName = stamp;
        for (let n = 1; existsSync(path.join(backupsDir, finalName)) && n < 100; n += 1) finalName = `${stamp}-${n}`;
        await rename(tmpDir, path.join(backupsDir, finalName));
        return {
          relativeDir: this.relativeLocation(`backups/${finalName}`),
          blobCount: blobEntries.length,
          missingBlobs: manifest.missingBlobs.length,
          dbBytes,
        };
      } catch (error) {
        await rm(tmpDir, { recursive: true, force: true }).catch(() => undefined);
        throw error instanceof ContextStoreError ? error : classifySqliteError(error);
      } finally {
        for (const sha of pinned) this.pins.delete(sha);
      }
    });
  }

  /** 참조를 하나 놓는다. 마지막 참조면 TRUNCATE checkpoint 후 닫는다(§5.4). */
  release(): void {
    if (this.closed) return;
    this.refCount -= 1;
    if (this.refCount <= 0) this.closeNow();
  }

  /** 즉시 닫는다(프로세스 종료 · 마지막 참조). 동기다. */
  closeNow(): void {
    if (this.closed) return;
    this.closed = true;
    if (this.maintenanceTimer) clearTimeout(this.maintenanceTimer);
    this.maintenanceTimer = undefined;
    if (this.markerTimer) clearInterval(this.markerTimer);
    this.markerTimer = undefined;
    for (const indexer of this.indexers.values()) indexer.stop();
    this.indexBatchWriter?.close();
    this.indexBatchWriter = undefined;
    for (const journal of this.journals.values()) journal.stop();
    if (registry.get(this.registryKey) === this) registry.delete(this.registryKey);
    const db = this.db;
    this.db = undefined;
    if (db) {
      // 읽기 전용 연결은 checkpoint 하지 않는다(Plan 168 §5.5) — 그리고 같은 프로세스의 엔진 표지(`open.<pid>`)를 지우지 않는다.
      if (!this.readOnly) {
        try { db.exec("PRAGMA wal_checkpoint(TRUNCATE)"); } catch { /* 다른 연결이 읽는 중이면 다음 열기가 회수한다 */ }
      }
      try { db.close(); } catch { /* 이미 닫혔다 */ }
    }
    if (this.readOnly) return;
    try { unlinkSync(path.join(this.dir, `open.${process.pid}`)); } catch { /* 표지가 없었다 */ }
  }

  get isClosed(): boolean {
    return this.closed;
  }
}

/** 파일 해시를 조각으로 읽어 잰다 — 큰 백업 DB 를 통째로 메모리에 올리지 않는다(리뷰 권장 17). */
async function sha256OfFile(file: string): Promise<string> {
  const hash = createHash("sha256");
  const handle = await openFile(file, "r");
  try {
    const buffer = new Uint8Array(1024 * 1024);
    for (let position = 0; ; ) {
      const { bytesRead } = await handle.read(buffer, 0, buffer.byteLength, position);
      if (bytesRead <= 0) break;
      hash.update(buffer.subarray(0, bytesRead));
      position += bytesRead;
    }
  } finally {
    await handle.close().catch(() => undefined);
  }
  return hash.digest("hex");
}

function checkpointResult(row: Record<string, unknown> | undefined): CheckpointResult | undefined {
  if (!row) return undefined;
  return { busy: Number(row.busy) || 0, log: Number(row.log), checkpointed: Number(row.checkpointed) };
}

/**
 * 이 프로세스의 색인 큐를 모두 `deadlineMs` 안에서 비운다 — CLI 종료 직전(Plan 170 §6.0: 결과 출력 · 종료 코드 확정 뒤, 최대 3초). 남은 일은
 * 원천의 `pending` 으로 남아 다음 실행이 다시 큐에 넣는다. 던지지 않는다. 남은 작업 수를 돌려준다.
 */
export async function drainAllContextIndexers(deadlineMs: number): Promise<number> {
  const startedAt = Date.now();
  let remaining = 0;
  for (const store of [...registry.values()]) {
    for (const indexer of store.indexersForDrain()) {
      const left = Math.max(0, deadlineMs - (Date.now() - startedAt));
      remaining += left > 0 ? await indexer.drain(left).catch(() => indexer.queuedCount) : indexer.queuedCount;
    }
  }
  return remaining;
}

/**
 * 이 프로세스의 저널 버퍼를 모두 기록한다 — CLI 종료 직전(Plan 171 §7: 1초 타이머는 `unref` 라 프로세스가 먼저 끝날 수 있다). `deadlineMs`
 * 안에서만 기다리고 던지지 않는다. 남은(기록하지 못한) 버퍼 수를 돌려준다.
 */
export async function flushAllContextJournals(deadlineMs: number): Promise<number> {
  const journals = [...registry.values()].flatMap((store) => store.journalsForFlush());
  if (journals.length === 0) return 0;
  let timer: NodeJS.Timeout | undefined;
  const deadline = new Promise<void>((resolve) => {
    timer = setTimeout(resolve, Math.max(0, deadlineMs));
  });
  try {
    await Promise.race([Promise.all(journals.map((journal) => journal.flush().catch(() => false))), deadline]);
  } finally {
    if (timer) clearTimeout(timer);
  }
  return journals.reduce((sum, journal) => sum + journal.diagnostics().buffered, 0);
}

/** 열린 저장소를 모두 닫는다 — VSIX `deactivate` · 데스크톱 에이전트 종료(§15). 동기다. */
export function closeAllContextStores(): void {
  for (const store of [...registry.values()]) store.closeNow();
}

/** 시험 전용 — 열린 저장소를 모두 닫고 프로세스 상태(격리 1회 기록)를 비운다. */
export function resetContextStoresForTests(): void {
  for (const store of [...registry.values()]) store.closeNow();
  registry.clear();
  quarantinedThisProcess.clear();
}

/** 시험 · 진단용 — 이 프로세스에서 열린 저장소 수. */
export function openContextStoreCount(): number {
  return registry.size;
}

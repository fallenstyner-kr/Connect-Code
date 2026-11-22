/**
 * Cowork Storage — unified facade
 *
 * Wires Project/Task/Artifact/Asset repositories + lock manager against a
 * workspace root. Manages the on-disk layout:
 *   <workspace>/.connect-code/cowork/{index.json,locks/,recovery/}   (생성자 `metaDir`(절대 경로)를 주면 그 폴더 — 데스크톱이 데이터 폴더의 cowork/ 를 넘긴다)
 *   <workspace>/cowork-projects/<slug>/...
 * Renderer never touches these paths; the agent resolves IDs to repos.
 * No vscode/electron/DOM imports.
 * Reference: GUI_Plan/07 §3
 */

import { lstat, mkdir, readFile, realpath, rm } from "node:fs/promises";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "../../engine/runtime/AtomicFile.js";
import { CoworkProjectRepository } from "./CoworkProjectRepository.js";
import { CoworkTaskRepository } from "./CoworkTaskRepository.js";
import { CoworkArtifactRepository } from "./CoworkArtifactRepository.js";
import { CoworkAssetStore } from "./CoworkAssetStore.js";
import { CoworkThumbnailStore } from "./CoworkThumbnailStore.js";
import { CoworkLockManager } from "./CoworkLockManager.js";
import { MigrationRegistry, SCHEMA_TOO_NEW, createBuiltinMigrations, migrateFile } from "./migrations/index.js";
import type { AssetLimits } from "../contracts/assets.js";
import type { CreateCoworkProjectInput, CoworkProjectHandle } from "./CoworkProjectRepository.js";
import type { CoworkProjectManifestV1, LockRecord } from "../contracts/project.js";
import { isLockStale } from "../contracts/project.js";

export interface CoworkIndexEntry {
  projectId: string;
  name: string;
  projectRoot: string; // workspace-relative POSIX path
  archived: boolean;
  updatedAt: string;
}

export interface CoworkIndex {
  schemaVersion: 1;
  projects: CoworkIndexEntry[];
  updatedAt: string;
}

/**
 * Another live instance owns this project.
 *
 * Carries the holder so the surface can say *who* rather than "try again":
 * the difference between a user closing the other window and a user filing a
 * bug is knowing there is another window.
 */
export class CoworkProjectLockedError extends Error {
  readonly code = "COWORK_PROJECT_LOCKED";
  constructor(readonly projectId: string, readonly holder?: LockRecord) {
    super(
      holder
        ? `Project ${projectId} is open in another instance (pid ${holder.processId}, last seen ${holder.renewedAt}).`
        : `Project ${projectId} is locked by another instance.`,
    );
    this.name = "CoworkProjectLockedError";
  }
}

export class CoworkStore {
  private readonly coworkMetaDir: string;
  private readonly projectsRoot: string;
  private readonly locksDir: string;
  private readonly recoveryDir: string;
  private readonly projectRepo: CoworkProjectRepository;
  private readonly migrations: MigrationRegistry;
  /** Re-entrancy depth per project, so a nested mutation cannot release early. */
  private readonly heldLeases = new Map<string, number>();
  readonly locks: CoworkLockManager;

  constructor(
    private readonly workspaceRoot: string,
    private readonly assetLimits: Partial<AssetLimits> = {},
    /**
     * 메타 폴더(색인 · 잠금 · 복구)의 위치. 주지 않으면 종전대로 `<workspace>/.connect-code/cowork`. 데스크톱은 작업공간 데이터 폴더의
     * `cowork/` 를 넘긴다(중앙 데이터 폴더 — 데스크톱 전용 상태 이전). 프로젝트 폴더(`cowork-projects/`)는 사용자 내용이라 그대로다.
     */
    metaDir?: string,
  ) {
    // 빈 값 · 상대 경로는 프로세스 cwd 기준으로 풀려 엉뚱한 곳에 색인 · 잠금을 만든다 — 조용히 기본값으로 물러나지 않고 던진다.
    if (metaDir !== undefined && !path.isAbsolute(metaDir)) throw new Error("COWORK_META_DIR_NOT_ABSOLUTE");
    this.coworkMetaDir = metaDir ?? path.join(workspaceRoot, ".connect-code", "cowork");
    this.projectsRoot = path.join(workspaceRoot, "cowork-projects");
    this.locksDir = path.join(this.coworkMetaDir, "locks");
    this.recoveryDir = path.join(this.coworkMetaDir, "recovery");
    this.projectRepo = new CoworkProjectRepository(this.projectsRoot);
    this.locks = new CoworkLockManager(this.locksDir);
    this.migrations = new MigrationRegistry();
    for (const migration of createBuiltinMigrations()) this.migrations.register(migration);
  }

  async init(): Promise<void> {
    await mkdir(this.coworkMetaDir, { recursive: true });
    await mkdir(this.locksDir, { recursive: true });
    await mkdir(this.recoveryDir, { recursive: true });
    await mkdir(this.projectsRoot, { recursive: true });
    const indexPath = this.indexPath();
    /*
     * 색인은 **정말로 없을 때만** 만든다 — QA v56 후속 (실측으로 찾음).
     *
     * 종전에는 읽기가 실패하기만 하면 빈 색인으로 덮었다(`catch { write(empty) }`).
     * 그런데 이 함수는 IPC 호출마다 돈다 — `coworkProjectAccess.coworkStore()` 가 호출마다
     * 새 `CoworkStore` 를 만들고 `init()` 을 부른다. 그래서 다음 순서가 성립했다:
     *
     *   1. `createProject` 가 색인을 쓴다(임시 파일 + rename).
     *   2. 곧바로 이어지는 `createTask` 가 새 스토어를 만들고 `init()` 을 돈다.
     *   3. rename 직후라 그 `readFile` 이 일시적으로 실패한다(Windows sharing violation).
     *   4. `init()` 이 **빈 색인으로 덮는다** — 방금 만든 프로젝트가 사라진다.
     *   5. `listProjects()` 는 이제 정직하게 빈 목록을 돌려주고, 호출자는
     *      `COWORK_PROJECT_NOT_FOUND` 를 받는다.
     *
     * 실측(2026-09-18): Cowork E2E 씨뿌리기가 이 코드로 간헐적으로 끊겼다. 읽기 쪽을
     * 엄격하게 고친 뒤에도 그대로였는데, 색인이 **실제로 비워지고** 있었기 때문이다.
     *
     * 시험 얘기가 아니다. 어느 IPC 호출에서든 이 창에 걸리면 사용자의 Cowork 프로젝트
     * 목록이 통째로 지워진다(폴더는 남고 목록에서만 사라진다).
     *
     * `readIndexStrict()` 가 셋을 구분한다: 없음(→ 만든다) · 일시적 실패(재시도 후 던짐) ·
     * 깨짐(던짐). 어느 쪽도 **덮지 않는다.**
     *
     * "없음" 은 **잠금 안에서 다시 확인한다** (2026-11-06 QA 수정 묶음 H). 잠금 없이 쓰면 처음
     * 쓰는 작업공간에서 "없음" 을 본 뒤 쓰기 전에 다른 쪽이 프로젝트를 등록할 수 있고, 늦게 온
     * 빈 색인이 그것을 덮는다(프로세스 6 개, 120 개 중 34 개가 사라졌다). `mutateIndex` 와 같은
     * 잠금이다. 색인이 이미 있으면 잠금을 잡지 않는다 — 이 함수는 IPC 호출마다 돈다.
     */
    if ((await this.readIndexStrict()) === undefined) {
      await withFileLock(`${indexPath}.lock`, async () => {
        if ((await this.readIndexStrict()) === undefined) await writeJsonAtomic(indexPath, this.emptyIndex());
      });
    }
    // Schema migrations are part of the live storage bootstrap, not a
    // dormant helper. Existing v0 project indexes are upgraded atomically
    // before any caller reads or mutates Cowork metadata.
    const migration = await migrateFile(indexPath, 1, this.migrations);
    if (!migration.ok) {
      /*
       * "더 새로운 앱이 썼다"와 "변환이 실패했다"는 다른 사건이다.
       *
       * 전자는 이 빌드가 손대면 안 되는 파일이고 사용자가 할 일은 최신 버전을 쓰는
       * 것이다. 후자는 진짜 고장이다. 둘을 한 코드로 뭉치면 화면이 줄 수 있는 조언은
       * "다시 시도"뿐인데, 첫 번째 경우 그것은 영원히 듣지 않는 조언이다.
       */
      if (migration.error?.startsWith(SCHEMA_TOO_NEW)) {
        throw new Error(`COWORK_INDEX_SCHEMA_TOO_NEW: ${migration.error}`);
      }
      /*
       * "읽지 못했다"와 "변환이 실패했다"도 다른 사건이다.
       *
       * 위의 구분(더 새로운 앱 vs 고장)과 같은 이유다. 파일을 열지도 못한 경우를 변환 실패로
       * 보고하면, 스키마에 아무 문제가 없는 사용자가 있지도 않은 변환 문제를 찾게 된다.
       * 실제로 그렇게 나타났다 — 일시적인 파일 잠금이 `COWORK_INDEX_MIGRATION_FAILED`로
       * 보고됐고, 진단에 남는 코드가 원인과 무관했다.
       */
      if (migration.unreadable) {
        throw new Error(`COWORK_INDEX_UNREADABLE: ${migration.error ?? "unknown error"}`);
      }
      throw new Error(`COWORK_INDEX_MIGRATION_FAILED: ${migration.error ?? "unknown error"}`);
    }
  }

  /**
   * Attach to an already-initialized store without creating or writing
   * anything.
   *
   * `init()` creates four directories and an index file. Calling it from a
   * read path means merely *looking at* an untrusted workspace writes
   * `.connect-code/cowork/` into it — the workspace is supposed to be
   * exploration-only until the user grants trust, and a directory tree
   * appearing in someone's repository is exactly the kind of side effect that
   * boundary exists to prevent.
   *
   * Throws `COWORK_STORE_ABSENT` when there is nothing to attach to, so a
   * caller that wants "no projects" can say so explicitly rather than having
   * one materialized underneath it.
   */
  async initReadOnly(): Promise<void> {
    let raw: string;
    try {
      raw = await readFile(this.indexPath(), "utf8");
    } catch {
      throw new Error("COWORK_STORE_ABSENT");
    }
    let parsed: { schemaVersion?: unknown };
    try {
      parsed = JSON.parse(raw) as { schemaVersion?: unknown };
    } catch {
      throw new Error("COWORK_INDEX_UNREADABLE");
    }
    /*
     * Migration rewrites the index, which read-only mode must not do. Reading
     * an older schema as if it were current would be worse than refusing.
     *
     * Older and newer are told apart here for the same reason `init()` does it:
     * an older index becomes readable the moment the workspace is trusted and
     * `init()` upgrades it, while a newer one never will on this build. One
     * shared code said "migration required" for both and sent the user looking
     * for a migration that is not coming.
     */
    const version = typeof parsed.schemaVersion === "number" ? parsed.schemaVersion : 0;
    if (version > 1) throw new Error("COWORK_INDEX_SCHEMA_TOO_NEW");
    if (version !== 1) throw new Error("COWORK_INDEX_MIGRATION_REQUIRED");
  }

  private indexPath(): string {
    return path.join(this.coworkMetaDir, "index.json");
  }

  private emptyIndex(): CoworkIndex {
    return { schemaVersion: 1, projects: [], updatedAt: new Date().toISOString() };
  }

  async createProject(input: CreateCoworkProjectInput): Promise<CoworkProjectHandle> {
    await this.init();
    const handle = await this.projectRepo.create(input);
    await this.addToIndex({
      projectId: handle.projectId,
      name: handle.manifest.name,
      projectRoot: this.toWorkspaceRelative(handle.projectRoot),
      archived: false,
      updatedAt: handle.manifest.updatedAt,
    });
    return handle;
  }

  async openProject(projectRoot: string): Promise<CoworkProjectHandle> {
    const resolved = this.resolveProjectRoot(path.relative(this.workspaceRoot, projectRoot));
    const projectsRoot = path.resolve(this.projectsRoot);
    const projectsRootReal = await realpath(projectsRoot).catch(() => projectsRoot);
    if (path.resolve(projectsRootReal) !== projectsRoot) {
      throw new Error("COWORK_PROJECTS_ROOT_SYMLINK_FORBIDDEN");
    }
    const projectRootReal = await realpath(resolved);
    if (!projectRootReal.startsWith(`${projectsRootReal}${path.sep}`)) {
      throw new Error("COWORK_PROJECT_PATH_ESCAPE");
    }
    if (await this.pathContainsSymlink(resolved)) {
      throw new Error("COWORK_PROJECT_SYMLINK_FORBIDDEN");
    }
    return this.projectRepo.open(projectRootReal);
  }

  /**
   * Run a mutation while this instance holds the project's advisory lock.
   *
   * The lock manager has existed since the first Cowork commit and **nothing
   * ever called `tryAcquire`** (GUI_Plan 07 §18, P0-2) — the primitive was
   * built, the policy above it was not, and `CoworkLockManager` sat at 48.06%
   * coverage, the lowest of any core module. The gap that leaves is not the
   * one file locks already cover: `withFileLock` serialises writes to *one
   * file*, so two app instances editing the same project interleave happily,
   * each producing individually-valid manifests that together describe a
   * project neither user asked for.
   *
   * This is the policy: a project mutation is refused, loudly and with the
   * holder named, when another live instance holds the lock.
   *
   * - **Same owner re-entry is allowed.** Nested mutations inside one operation
   *   are normal and must not deadlock; `tryAcquire` treats a matching
   *   pid+instance as re-acquirable, and the outermost caller releases.
   * - **Stale locks do not block.** A crashed instance leaves its file behind;
   *   `isLockStale` reclaims it after the TTL so a crash is not a permanent
   *   lockout. That is why the refusal names `renewedAt` — a user looking at a
   *   stuck project can see whether anyone is actually alive.
   * - **Release always runs.** A mutation that throws must not leave the
   *   project locked for a TTL.
   */
  async withProjectWriteLease<T>(
    projectId: string,
    owner: { processId: number; instanceId: string; ttlMs?: number },
    mutate: () => Promise<T>,
  ): Promise<T> {
    /*
     * Re-entrancy is decided BEFORE touching the lock file, and the nested call
     * owns no handle at all.
     *
     * The first version of this method acquired first and then early-returned
     * `mutate()` for the nested case — which skipped the `finally` entirely, so
     * the depth counter went up and never came back down, and the *outer*
     * release then saw depth 1 and never released. A nested mutation leaked the
     * lock for a full TTL. The six tests written for this method all passed
     * anyway; deliberately breaking the depth bookkeeping and watching nothing
     * fail is what exposed it.
     */
    const depth = this.heldLeases.get(projectId) ?? 0;
    if (depth > 0) {
      this.heldLeases.set(projectId, depth + 1);
      try {
        return await mutate();
      } finally {
        const remaining = (this.heldLeases.get(projectId) ?? 1) - 1;
        if (remaining <= 0) this.heldLeases.delete(projectId);
        else this.heldLeases.set(projectId, remaining);
      }
    }

    const handle = await this.locks.tryAcquire(projectId, owner);
    if (!handle) {
      const holder = await this.locks.peek(projectId);
      throw new CoworkProjectLockedError(projectId, holder);
    }
    this.heldLeases.set(projectId, 1);
    try {
      return await mutate();
    } finally {
      // The outermost frame owns the file lock, and only it releases. Any
      // deeper frame has already decremented itself by the time we get here.
      this.heldLeases.delete(projectId);
      await handle.release().catch(() => undefined);
    }
  }

  /** Who holds this project, if anyone — for a read path that wants to say so. */
  async projectLockHolder(projectId: string): Promise<LockRecord | undefined> {
    const holder = await this.locks.peek(projectId);
    if (!holder) return undefined;
    return isLockStale(holder, new Date()) ? undefined : holder;
  }

  /** Persist a project manifest mutation under the repository's atomic lock. */
  async updateProjectManifest(
    projectRoot: string,
    mutate: (manifest: CoworkProjectManifestV1) => CoworkProjectManifestV1,
  ): Promise<CoworkProjectManifestV1> {
    return this.projectRepo.saveManifest(projectRoot, mutate);
  }

  /** Resolve a project's absolute root from its workspace-relative path. */
  resolveProjectRoot(relativeRoot: string): string {
    const resolved = path.resolve(this.workspaceRoot, relativeRoot.replace(/\//g, path.sep));
    const projectsRoot = path.resolve(this.projectsRoot);
    if (!resolved.startsWith(`${projectsRoot}${path.sep}`)) {
      throw new Error("COWORK_PROJECT_PATH_ESCAPE");
    }
    return resolved;
  }

  private async pathContainsSymlink(target: string): Promise<boolean> {
    const relative = path.relative(path.resolve(this.projectsRoot), path.resolve(target));
    if (relative.startsWith("..") || path.isAbsolute(relative)) return true;
    let cursor = path.resolve(this.projectsRoot);
    if ((await lstat(cursor).catch(() => undefined))?.isSymbolicLink()) return true;
    for (const segment of relative.split(path.sep).filter(Boolean)) {
      cursor = path.join(cursor, segment);
      if ((await lstat(cursor).catch(() => undefined))?.isSymbolicLink()) return true;
    }
    return false;
  }

  tasks(projectRoot: string): CoworkTaskRepository {
    return new CoworkTaskRepository(projectRoot);
  }

  artifacts(projectRoot: string): CoworkArtifactRepository {
    return new CoworkArtifactRepository(projectRoot);
  }

  assets(projectRoot: string): CoworkAssetStore {
    return new CoworkAssetStore(projectRoot, this.assetLimits);
  }

  /** The regenerable thumbnail / canvas-preview cache (GUI_Plan 07 §5·§8). */
  thumbnails(projectRoot: string): CoworkThumbnailStore {
    return new CoworkThumbnailStore(projectRoot);
  }

  async listProjects(): Promise<CoworkIndexEntry[]> {
    return (await this.readIndexStrict())?.projects ?? [];
  }

  async setArchived(projectId: string, archived: boolean): Promise<void> {
    await this.mutateIndex((index) => {
      const entry = index.projects.find((p) => p.projectId === projectId);
      if (!entry) return false;
      entry.archived = archived;
      entry.updatedAt = new Date().toISOString();
      return true;
    });
  }

  /** Delete one indexed project after the caller has obtained user confirmation. */
  async deleteProject(projectId: string): Promise<void> {
    const index = await this.readIndex();
    const entry = index.projects.find((project) => project.projectId === projectId);
    if (!entry) throw new Error("COWORK_PROJECT_NOT_FOUND");
    const root = this.resolveProjectRoot(entry.projectRoot);
    const projectsRoot = path.resolve(this.projectsRoot);
    if (!root.startsWith(`${projectsRoot}${path.sep}`)) {
      throw new Error("COWORK_PROJECT_DELETE_SCOPE_VIOLATION");
    }
    if (await this.pathContainsSymlink(root)) throw new Error("COWORK_PROJECT_SYMLINK_FORBIDDEN");
    const canonicalRoot = await realpath(root);
    const canonicalProjectsRoot = await realpath(projectsRoot);
    const relative = path.relative(canonicalProjectsRoot, canonicalRoot);
    if (relative.startsWith("..") || path.isAbsolute(relative)) throw new Error("COWORK_PROJECT_DELETE_SCOPE_VIOLATION");
    await rm(canonicalRoot, { recursive: true, force: false });
    // 폴더 삭제는 오래 걸릴 수 있어 잠금 밖에서 했다. 색인은 **잠금 안에서 다시 읽고** 고친다 —
    // 위에서 읽은 `index` 로 쓰면 그 사이 다른 프로세스가 더한 프로젝트를 지운다.
    await this.mutateIndex((fresh) => {
      fresh.projects = fresh.projects.filter((project) => project.projectId !== projectId);
      fresh.updatedAt = new Date().toISOString();
    });
  }

  private async addToIndex(entry: CoworkIndexEntry): Promise<void> {
    await this.mutateIndex((index) => {
      if (!index.projects.some((p) => p.projectId === entry.projectId)) {
        index.projects.push(entry);
      }
      index.updatedAt = new Date().toISOString();
    });
  }

  /**
   * 색인의 읽고-고쳐-쓰기를 **한 잠금 안에서** 한다 (2026-09-25, 개선 점검 P2).
   *
   * 이 색인은 main 프로세스와 agent 프로세스가 각자 연다. 종전 세 자리(`addToIndex`·
   * `setArchived`·`deleteProject`)는 잠금 없이 읽고 → 고치고 → 썼고, 두 쓰기가 겹치면 늦게
   * 쓴 쪽이 **먼저 읽은 옛 내용**으로 덮었다. 같은 파일의 마이그레이션은 이미
   * `withFileLock` 으로 잠그는데 일상적인 수정만 빠져 있었다.
   *
   * 실측(같은 작업공간에 프로세스 N 개가 프로젝트를 5개씩 만든다, 6회 반복):
   *
   *   동시 1   30 개 중 사라짐  0
   *   동시 2   60 개 중 사라짐  2
   *   동시 4  120 개 중 사라짐 22
   *
   * 오류는 하나도 없었다. 폴더는 디스크에 만들어졌는데 **목록에서만 조용히 사라졌다** —
   * 위 `init()` 주석이 경고한 "목록이 지워진다" 가 다른 경로로 남아 있었던 것이다. Cowork
   * E2E 의 씨뿌리기가 `COWORK_PROJECT_NOT_FOUND` 로 간헐적으로 끊긴 것도 이 모양과 맞는다.
   *
   * `mutate` 가 `false` 를 돌려주면 쓰지 않는다(바꿀 것이 없었다).
   */
  private async mutateIndex(mutate: (index: CoworkIndex) => boolean | void): Promise<void> {
    const indexPath = this.indexPath();
    await withFileLock(`${indexPath}.lock`, async () => {
      const index = await this.readIndex();
      if (mutate(index) === false) return;
      await writeJsonAtomic(indexPath, index);
    });
  }

  private async readIndex(): Promise<CoworkIndex> {
    return (await this.readIndexStrict()) ?? this.emptyIndex();
  }

  /**
   * 색인을 읽되, **"없다"와 "지금 못 읽었다"를 구분한다** — QA v56 후속.
   *
   * 종전에는 둘 다 빈 색인으로 떨어졌고(`catch { return [] }`), 그것이 두 결함을 낳았다.
   *
   * ## ① 방금 만든 프로젝트를 다음 호출이 못 찾는다
   *
   * `createProject` 는 색인을 원자적으로 쓴다(임시 파일 + `renameWithRetry`). 바로 이어지는
   * `createTask` 는 `resolveCoworkProject` → `listProjects()` 로 그 프로젝트를 확인하는데,
   * rename 직후의 읽기가 Windows 에서 일시적으로 실패하면 `[]` 가 돌아오고 호출자는
   * `COWORK_PROJECT_NOT_FOUND` 를 받는다 — 있는 프로젝트를 없다고 한 것이다.
   *
   * 실측(2026-09-18): Cowork E2E 의 씨뿌리기가 간헐적으로 이 코드로 끊겼다(8개 시험 중
   * 1개꼴). **쓰기 쪽은 이미 이 사실을 알고 재시도한다**(`renameWithRetry`, 그 파일의
   * 주석이 Windows 의 일시적 sharing violation 을 적어 두었다). 읽기 쪽만 몰랐다.
   *
   * ## ② 되쓰기가 색인을 지운다
   *
   * 더 무거운 쪽이다. `addToIndex` 는 읽고-고쳐-쓴다. 읽기가 일시적으로 실패해 빈 색인이
   * 돌아오면, 되쓰기는 **새 항목 하나만 담아 색인을 덮는다** — 기존 프로젝트가 전부 목록에서
   * 사라진다. 폴더는 디스크에 남지만 어디에서도 보이지 않는다.
   *
   * ## 그래서
   *
   * - 파일이 **없는** 것은 정상이다(아직 아무것도 안 만들었다) → `undefined`.
   * - 일시적 실패는 **재시도**한다. 그래도 안 되면 **던진다** — 빈 값으로 둔갑시키지 않는다.
   * - 내용이 깨진 것도 던진다. 조용히 빈 색인으로 대체하면 다음 쓰기가 그것을 확정한다.
   *
   * `init()` 이 이미 같은 구분을 하고 같은 코드를 쓴다(`COWORK_INDEX_UNREADABLE`).
   */
  private async readIndexStrict(): Promise<CoworkIndex | undefined> {
    let lastError: unknown;
    for (let attempt = 0; attempt < INDEX_READ_ATTEMPTS; attempt += 1) {
      let text: string;
      try {
        text = await readFile(this.indexPath(), "utf8");
      } catch (error) {
        if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return undefined;
        lastError = error;
        if (!mayBeTransientReadError(error)) break;
        await delay(INDEX_READ_RETRY_MS * (attempt + 1));
        continue;
      }
      try {
        const parsed = JSON.parse(text) as CoworkIndex;
        if (!Array.isArray(parsed.projects)) parsed.projects = [];
        return parsed;
      } catch (error) {
        /*
         * 부분적으로 쓰인 파일을 읽었을 수 있다 — 그것도 일시적이다. 한 번 더 본다.
         * 계속 깨져 있으면 아래에서 던진다.
         */
        lastError = error;
        await delay(INDEX_READ_RETRY_MS * (attempt + 1));
      }
    }
    const detail = lastError instanceof Error ? lastError.message : String(lastError);
    throw new Error(`COWORK_INDEX_UNREADABLE: ${detail}`);
  }

  private toWorkspaceRelative(absPath: string): string {
    return path.relative(this.workspaceRoot, absPath).replace(/\\/g, "/");
  }
}

/**
 * 색인 읽기 재시도 예산 — `readIndexStrict` 참고.
 *
 * 쓰기 쪽(`renameWithRetry`)과 같은 성격의 창을 덮는 정도로만 잡는다. 크게 잡으면 진짜
 * 고장난 파일에서 사용자를 기다리게 한다.
 */
const INDEX_READ_ATTEMPTS = 4;
const INDEX_READ_RETRY_MS = 20;

const delay = (ms: number): Promise<void> => new Promise((resolve) => { setTimeout(resolve, ms); });

/**
 * Windows 에서 이 코드들은 **일시적인 경우와 영구적인 경우를 모두** 덮는다
 * (`AtomicFile.ts` 의 같은 판정과 같은 한계다). 그래서 이것만으로 단정하지 않고,
 * 몇 번 더 시도해 본 뒤에도 같으면 던진다.
 */
function mayBeTransientReadError(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException | undefined)?.code;
  if (typeof code === "string") return code === "EPERM" || code === "EACCES" || code === "EBUSY";
  return error instanceof Error && /EPERM|EACCES|EBUSY/i.test(error.message);
}

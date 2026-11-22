/**
 * content-addressed blob 저장소 — Plan 168 §7.
 *
 * 배치: `<store>/blobs/<sha[0:2]>/<sha256>`, 임시 파일은 `<store>/blobs/.tmp/<pid>-<random>`. blob 의 내용은 **저장본**(redaction
 * 을 거친 UTF-8)이고 해시도 그 바이트의 것이다.
 *
 * 쓰기 순서(파일과 DB 는 한 트랜잭션이 될 수 없다 — §7.2):
 * 1. 임시 파일에 쓰며 스트리밍 SHA-256(전체를 메모리에 들지 않는다).
 * 2. `fsync(fd)` → close.
 * 3. 최종 경로가 이미 있으면(같은 내용) 임시 파일 삭제, 없으면 `renameWithRetry`(Windows 공유 위반 대기).
 * 4. 디렉터리 fsync — POSIX 만(Windows 는 디렉터리 fsync 를 할 수 없다).
 * 5. 호출자가 DB 트랜잭션에서 `blobs` 행 upsert + 참조 행 insert(`registerBlobRow`).
 * 3 과 5 사이에 죽으면 파일만 있는 고아가 남는다 → `collectGarbage`. 5 가 먼저 되는 경로는 없다.
 *
 * 읽기는 모듈 내부 API 다 — sha 를 직접 받는 공개 API 를 두지 않는다(§6.1, INV-07). 읽기는 언제나 `project_id` 로 범위가 걸린
 * 메시지 행을 거친다(`MessageLedger.get`).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 결과(해시 불일치 · 누락)는 `blobs.state` 와 던지는 `ContextStoreError`(`ARTIFACT_HASH_MISMATCH` ·
 * `ARTIFACT_NOT_FOUND`)로만 알린다. 파일 경로 원문은 오류에 싣지 않는다. 고아 정리의 결과는 doctor 가 보고한다.
 */
import { createHash, randomUUID } from "node:crypto";
import { lstat, mkdir, open, readdir, readFile, realpath, rm, stat, unlink, utimes } from "node:fs/promises";
import * as path from "node:path";
import { renameWithRetry } from "../runtime/AtomicFile.js";
import { ContextStoreError } from "./types.js";
import type { SqliteHandle } from "./SqliteDriver.js";
import { inspectStoredContent, type StoredPrivacyVerdict } from "./StoredContentPrivacy.js";

/** 파일만 있는 고아를 지우기 전 유예 — `RunUndoStore` 의 `ORPHAN_BLOB_GRACE_MS` 와 같은 값(§7.4). */
export const BLOB_ORPHAN_GRACE_MS = 10 * 60 * 1000;
/** 한 번의 정리가 보는 최대 항목 수(§7.4). */
export const BLOB_GC_MAX_ITEMS = 1000;

const SHA256_HEX = /^[0-9a-f]{64}$/;

export interface BlobPutResult {
  sha256: string;
  byteLength: number;
  /** 이번에 새로 만든 파일인가(같은 내용이 이미 있었으면 false). */
  created: boolean;
}

export interface OrphanReport {
  /** 파일만 있는 고아(DB 행 없음). */
  fileOnly: { count: number; bytes: number; deleted: number };
  /** 쓰다 멈춘 임시 파일(`blobs/.tmp`) — 쓴 프로세스가 살아 있지 않고 유예가 지난 것만 지운다. */
  tempFiles: { count: number; bytes: number; deleted: number };
  /** 행은 있으나 어떤 메시지도 참조하지 않는 blob. */
  unreferenced: { count: number; bytes: number; deleted: number };
  /** 파일 없는 행(`state='missing'` 으로 표시). */
  missing: number;
  /** 이번 정리가 지우지 않고 계획만 했는가(첫 실행 dry-run). */
  dryRun: boolean;
}

export class ContentBlobStore {
  private readonly tmpDir: string;
  /** 이 프로세스 안에서 정리(GC)와 원장의 blob 쓰기(① put ~ ② 행 등록)를 한 줄로 세운다 — 리뷰 High(GC 경쟁). */
  private gate: Promise<unknown> = Promise.resolve();
  private readonly privacyCache = new Map<string, { stamp: string; verdict: StoredPrivacyVerdict }>();

  /**
   * `blobsDir` 는 저장소가 `realpath` 로 작업공간(또는 명시 위치) 안임을 확인한 폴더다. `db` 는 그 저장소의 연결 — 행 기록은
   * 호출자의 트랜잭션에서 `registerBlobRow` 로 한다.
   */
  constructor(private readonly blobsDir: string, private readonly db: () => SqliteHandle, private readonly now: () => string) {
    this.tmpDir = path.join(blobsDir, ".tmp");
  }

  /**
   * 정리와 blob 쓰기를 직렬화한다. 원장 sync 는 blob 을 put 한 뒤 행을 등록할 때까지, 정리는 목록을 읽고 지울 때까지 이 안에서
   * 돈다 — 정리가 "행 없음" 으로 본 파일을 sync 가 다시 쓰고 등록하는 사이에 지우지 않게. 다른 프로세스와는 정리 쪽의 삭제 직전
   * 재확인(행 · 수정 시각)이 막는다.
   */
  exclusive<T>(op: () => Promise<T>): Promise<T> {
    const run = this.gate.then(op, op);
    this.gate = run.then(() => undefined, () => undefined);
    return run;
  }

  /** blob 최종 경로. sha 모양이 아니면 던진다(경로 순회 방지 — sha 만 경로 조각이 된다). */
  private finalPath(sha256: string): string {
    if (!SHA256_HEX.test(sha256)) throw new ContextStoreError("ARTIFACT_NOT_FOUND");
    return path.join(this.blobsDir, sha256.slice(0, 2), sha256);
  }

  /** 하위 샤드 폴더를 만들고, 그 realpath 가 blob 폴더 안인지 확인한다(junction 바꿔치기 — §9). */
  private async ensureShardDir(sha256: string): Promise<string> {
    const shard = path.join(this.blobsDir, sha256.slice(0, 2));
    await mkdir(shard, { recursive: true, mode: 0o700 });
    const [shardReal, rootReal] = await Promise.all([realpath(shard), realpath(this.blobsDir)]);
    if (!isWithin(rootReal, shardReal)) throw new ContextStoreError("OPEN_FAILED", "link-escape");
    const info = await lstat(shard);
    if (info.isSymbolicLink()) throw new ContextStoreError("OPEN_FAILED", "link-escape");
    return shard;
  }

  /**
   * 스트리밍 put(§7.2 1~4). 데이터는 문자열(UTF-8) · Buffer · 그 조각들의 비동기 반복자. 행 기록(5)은 호출자 몫이다.
   */
  async put(data: string | Uint8Array | AsyncIterable<string | Uint8Array>, publication?: { register: (result: BlobPutResult) => Promise<void> }): Promise<BlobPutResult> {
    await this.ensureTmpDir();
    const tmp = path.join(this.tmpDir, `${process.pid}-${randomUUID().replace(/-/g, "").slice(0, 16)}`);
    const hash = createHash("sha256");
    let byteLength = 0;
    const encoder = new TextEncoder();
    const handle = await open(tmp, "wx", 0o600);
    try {
      const write = async (chunk: string | Uint8Array): Promise<void> => {
        const bytes = typeof chunk === "string" ? encoder.encode(chunk) : chunk;
        if (bytes.byteLength === 0) return;
        hash.update(bytes);
        byteLength += bytes.byteLength;
        let offset = 0;
        while (offset < bytes.byteLength) {
          const { bytesWritten } = await handle.write(bytes, offset, bytes.byteLength - offset);
          offset += bytesWritten;
        }
      };
      if (typeof data === "string" || data instanceof Uint8Array) {
        await write(data);
      } else {
        for await (const chunk of data) await write(chunk);
      }
      await handle.sync();
    } catch (error) {
      await handle.close().catch(() => undefined);
      await unlink(tmp).catch(() => undefined);
      throw translateFsError(error);
    }
    await handle.close();
    const sha256 = hash.digest("hex");
    const publish = async (): Promise<BlobPutResult> => {
      try {
      const shard = await this.ensureShardDir(sha256);
      const target = path.join(shard, sha256);
      const existing = await lstat(target).catch(() => undefined);
      if (existing?.isSymbolicLink()) {
        // 심어 둔 링크 — 링크만 지우고 진짜 파일로 바꾼다(링크를 따라 바깥을 읽거나 쓰지 않는다).
        await unlink(target);
      } else if (existing?.isFile()) {
        // 같은 내용이 이미 있다. 수정 시각을 지금으로 — 오래된 고아로 보이던 파일을 정리가 "유예 지남" 으로 지우지 않게(리뷰 High).
        await unlink(tmp).catch(() => undefined);
        const now = new Date();
        await utimes(target, now, now).catch(() => undefined);
        const result = { sha256, byteLength, created: false };
        await publication?.register(result);
        return result;
      }
      await renameWithRetry(tmp, target);
      if (process.platform !== "win32") await fsyncDirectory(shard);
      const result = { sha256, byteLength, created: true };
      await publication?.register(result);
      return result;
    } catch (error) {
      await unlink(tmp).catch(() => undefined);
      throw translateFsError(error);
      }
    };
    // Long-lived producers write temporary *redacted* chunks concurrently. Only publication plus DB registration
    // holds the GC mutex; holding it while awaiting stdout would deadlock a backpressured stderr producer.
    return publication ? this.exclusive(publish) : publish();
  }

  /** `blobs/.tmp` 를 만들고 링크가 아닌지 · blob 폴더 안인지 본다(리뷰 High — 임시 파일이 바깥에 쓰이지 않게). */
  private async ensureTmpDir(): Promise<void> {
    const before = await lstat(this.tmpDir).catch(() => undefined);
    if (before?.isSymbolicLink()) throw new ContextStoreError("OPEN_FAILED", "link-escape");
    await mkdir(this.tmpDir, { recursive: true, mode: 0o700 });
    const [tmpReal, rootReal, after] = await Promise.all([realpath(this.tmpDir), realpath(this.blobsDir), lstat(this.tmpDir)]);
    if (after.isSymbolicLink() || !isWithin(rootReal, tmpReal)) throw new ContextStoreError("OPEN_FAILED", "link-escape");
  }

  /** 호출자의 트랜잭션 안에서 — `blobs` 행 upsert(§7.2-5). 이미 있으면 상태를 `present` 로 되돌린다. */
  registerBlobRow(sha256: string, byteLength: number, mimeType = "application/json"): void {
    this.db().prepare(
      "INSERT INTO blobs(sha256, byte_length, mime_type, created_at, state) VALUES (?, ?, ?, ?, 'present') "
      + "ON CONFLICT(sha256) DO UPDATE SET state = 'present'",
    ).run(sha256, byteLength, mimeType, this.now());
  }

  private markState(sha256: string, state: "present" | "missing" | "corrupt"): void {
    try {
      this.db().prepare("UPDATE blobs SET state = ?, verified_at = ? WHERE sha256 = ?").run(state, this.now(), sha256);
    } catch {
      // 상태 표시는 부수 기록이다 — 실패해도 읽기 결과(던지는 오류)는 그대로다.
    }
  }

  /** 전체 읽기 + 해시 재계산(§7.3). 다르면 `ARTIFACT_HASH_MISMATCH`(+`corrupt`), 없으면 `ARTIFACT_NOT_FOUND`(+`missing`). */
  async getVerified(sha256: string): Promise<Uint8Array> {
    const file = this.finalPath(sha256);
    let data: Uint8Array;
    try {
      data = await readFile(file);
    } catch {
      this.markState(sha256, "missing");
      throw new ContextStoreError("ARTIFACT_NOT_FOUND");
    }
    if (createHash("sha256").update(data).digest("hex") !== sha256) {
      this.markState(sha256, "corrupt");
      throw new ContextStoreError("ARTIFACT_HASH_MISMATCH");
    }
    return data;
  }

  /** Read-only, bounded scan before exposing an old original. Cache is bound to file identity and modification metadata. */
  async privacyVerdict(sha256: string, signal?: AbortSignal): Promise<StoredPrivacyVerdict> {
    const file = this.finalPath(sha256);
    let handle;
    try { handle = await open(file, "r"); } catch { throw new ContextStoreError("ARTIFACT_NOT_FOUND"); }
    try {
      const info = await handle.stat();
      const stamp = `${info.dev}:${info.ino}:${info.size}:${info.mtimeMs}:${info.ctimeMs}`;
      const cached = this.privacyCache.get(sha256);
      if (cached?.stamp === stamp) return cached.verdict;
      const hash = createHash("sha256");
      async function* chunks(): AsyncIterable<Uint8Array> {
        const buffer = new Uint8Array(64 * 1024);
        for (;;) {
          const { bytesRead } = await handle!.read(buffer, 0, buffer.length, null);
          if (!bytesRead) return;
          const part = buffer.subarray(0, bytesRead); hash.update(part); yield part;
        }
      }
      const verdict = await inspectStoredContent(chunks(), signal);
      if (verdict === "safe" && hash.digest("hex") !== sha256) {
        this.markState(sha256, "corrupt");
        throw new ContextStoreError("ARTIFACT_HASH_MISMATCH");
      }
      const after = await handle.stat();
      if (`${after.dev}:${after.ino}:${after.size}:${after.mtimeMs}:${after.ctimeMs}` !== stamp) return "unreviewable";
      if (this.privacyCache.size >= 256) this.privacyCache.delete(this.privacyCache.keys().next().value!);
      this.privacyCache.set(sha256, { stamp, verdict });
      return verdict;
    } finally { await handle.close().catch(() => undefined); }
  }

  /** 범위 읽기 — 검증하지 않는다. 응답의 `verified:false` 가 "부분 읽기는 전체 해시 검증을 하지 않았다" 는 표시다(§7.3). */
  async getRange(sha256: string, offset: number, length: number): Promise<{ data: Uint8Array; verified: false }> {
    const file = this.finalPath(sha256);
    const safeOffset = Math.max(0, Math.floor(offset));
    const safeLength = Math.max(0, Math.min(Math.floor(length), 64 * 1024 * 1024));
    let handle;
    try {
      handle = await open(file, "r");
    } catch {
      this.markState(sha256, "missing");
      throw new ContextStoreError("ARTIFACT_NOT_FOUND");
    }
    try {
      const buffer = new Uint8Array(safeLength);
      const { bytesRead } = await handle.read(buffer, 0, safeLength, safeOffset);
      return { data: buffer.subarray(0, bytesRead), verified: false };
    } finally {
      await handle.close().catch(() => undefined);
    }
  }

  /** 전체 검증만(doctor · 백그라운드). 상태를 기록하고 돌려준다. */
  async verify(sha256: string): Promise<"present" | "missing" | "corrupt"> {
    try {
      await this.getVerified(sha256);
      this.markState(sha256, "present");
      return "present";
    } catch (error) {
      return error instanceof ContextStoreError && error.code === "ARTIFACT_HASH_MISMATCH" ? "corrupt" : "missing";
    }
  }

  /**
   * 고아 · 누락 정리(§7.4). 한 번에 최대 `BLOB_GC_MAX_ITEMS` 항목.
   *
   * - 파일만 있는 고아: 유예(`graceMs`)보다 오래된 것만 지운다. `allowDelete=false`(첫 실행)이면 세기만 한다(dry-run).
   * - 참조 없는 blob(행은 있으나 참조 없음): `plannedUnreferenced`(앞 정리가 계획한 목록) 가운데 여전히 참조 없는 것만 지운다 —
   *   dry-run 계획 → 유예 → 삭제. 이번에 찾은 목록은 `nextPlan` 으로 돌려주어 호출자가 저장한다.
   * - 누락(파일 없는 행): 지우지 않고 `state='missing'`.
   * - `pinned` 는 진행 중인 백업이 쓰는 blob — 지우지 않는다(§13.1-2).
   */
  collectGarbage(options: { allowDelete: boolean; graceMs?: number; nowMs?: number; plannedUnreferenced?: readonly string[]; pinned?: ReadonlySet<string>; markMissing?: boolean }): Promise<OrphanReport & { nextPlan: string[] }> {
    // 지우는 정리만 줄을 선다 — 세기만 하는 doctor(dry-run)는 아무것도 지우지 않으므로 기다리지 않는다.
    return options.allowDelete ? this.exclusive(() => this.collectGarbageNow(options)) : this.collectGarbageNow(options);
  }

  private async collectGarbageNow(options: { allowDelete: boolean; graceMs?: number; nowMs?: number; plannedUnreferenced?: readonly string[]; pinned?: ReadonlySet<string>; markMissing?: boolean }): Promise<OrphanReport & { nextPlan: string[] }> {
    const graceMs = options.graceMs ?? BLOB_ORPHAN_GRACE_MS;
    const nowMs = options.nowMs ?? Date.now();
    const pinned = options.pinned ?? new Set<string>();
    const report: OrphanReport & { nextPlan: string[] } = {
      fileOnly: { count: 0, bytes: 0, deleted: 0 },
      tempFiles: { count: 0, bytes: 0, deleted: 0 },
      unreferenced: { count: 0, bytes: 0, deleted: 0 },
      missing: 0,
      dryRun: !options.allowDelete,
      nextPlan: [],
    };
    const db = this.db();
    const known = new Set<string>(db.prepare("SELECT sha256 FROM blobs").all().map((row) => String(row.sha256)));
    let budget = BLOB_GC_MAX_ITEMS;
    // 쓰다 멈춘 임시 파일 — 이름 앞의 PID 가 살아 있으면(또는 판별할 수 없으면) 그대로 둔다(AGENTS.md §8.3.6).
    for (const entry of await readdir(this.tmpDir, { withFileTypes: true }).catch(() => [])) {
      if (budget <= 0) break;
      budget -= 1;
      const match = /^(\d+)-[0-9a-f]+$/.exec(entry.name);
      if (!entry.isFile() || !match) continue;
      const full = path.join(this.tmpDir, entry.name);
      const info = await stat(full).catch(() => undefined);
      if (!info) continue;
      report.tempFiles.count += 1;
      report.tempFiles.bytes += info.size;
      if (options.allowDelete && nowMs - info.mtimeMs >= graceMs && !processAlive(Number(match[1]))) {
        if (await rm(full, { force: true }).then(() => true, () => false)) report.tempFiles.deleted += 1;
      }
    }
    const shards = await readdir(this.blobsDir, { withFileTypes: true }).catch(() => []);
    for (const shard of shards) {
      if (budget <= 0) break;
      if (!shard.isDirectory() || !/^[0-9a-f]{2}$/.test(shard.name)) continue;
      const shardDir = path.join(this.blobsDir, shard.name);
      const files = await readdir(shardDir, { withFileTypes: true }).catch(() => []);
      for (const file of files) {
        if (budget <= 0) break;
        budget -= 1;
        if (!file.isFile() || !SHA256_HEX.test(file.name) || known.has(file.name)) continue;
        const full = path.join(shardDir, file.name);
        const info = await stat(full).catch(() => undefined);
        if (!info) continue;
        report.fileOnly.count += 1;
        report.fileOnly.bytes += info.size;
        if (options.allowDelete && !pinned.has(file.name) && nowMs - info.mtimeMs >= graceMs) {
          // 지우기 직전에 다시 본다 — 그 사이에 원장(다른 프로세스 포함)이 이 내용을 다시 쓰고 등록했을 수 있다(리뷰 High).
          if (this.hasRow(file.name)) continue;
          const again = await lstat(full).catch(() => undefined);
          if (!again || again.isSymbolicLink() || nowMs - again.mtimeMs < graceMs) continue;
          if (await rm(full, { force: true }).then(() => true, () => false)) report.fileOnly.deleted += 1;
        }
      }
    }
    // 참조 없는 행 — 원장 메시지 · 아티팩트(Plan 169 v2)가 참조하는 blob 은 대상이 아니다. 공유 디렉터리 DB 면 모든 프로젝트의 참조를 본다(project_id 로 걸지 않음).
    const unreferenced = db.prepare(
      `SELECT b.sha256 AS sha256, b.byte_length AS bytes FROM blobs b WHERE NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = b.sha256)${artifactRefClause(db, "b.sha256")} LIMIT ?`,
    ).all(BLOB_GC_MAX_ITEMS);
    const planned = new Set(options.plannedUnreferenced ?? []);
    for (const row of unreferenced) {
      const sha = String(row.sha256);
      report.unreferenced.count += 1;
      report.unreferenced.bytes += Number(row.bytes) || 0;
      if (options.allowDelete && planned.has(sha) && !pinned.has(sha)) {
        try {
          const removed = db.prepare(`DELETE FROM blobs WHERE sha256 = ? AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = ?)${artifactRefClause(db, "?")}`)
            .run(...(hasArtifactsTable(db) ? [sha, sha, sha] : [sha, sha]));
          if (Number(removed.changes) === 1) {
            await rm(this.finalPath(sha), { force: true }).catch(() => undefined);
            report.unreferenced.deleted += 1;
            continue;
          }
        } catch {
          // 바쁜 저장소 — 다음 정리로 미룬다.
        }
      }
      report.nextPlan.push(sha);
    }
    // 누락 — 파일 없는 행은 지우지 않고 표시만.
    for (const sha of [...known].slice(0, BLOB_GC_MAX_ITEMS)) {
      const exists = await stat(this.finalPath(sha)).then((info) => info.isFile(), () => false);
      if (!exists) {
        report.missing += 1;
        // doctor 의 세기(`markMissing:false`)는 아무것도 쓰지 않는다 — 조회 명령이다.
        if (options.markMissing !== false) this.markState(sha, "missing");
      }
    }
    return report;
  }

  /** 지금 이 blob 의 행이 있는가(삭제 직전 재확인). 읽지 못하면 있다고 본다(지우지 않는 쪽). */
  private hasRow(sha256: string): boolean {
    try {
      return Boolean(this.db().prepare("SELECT 1 AS present FROM blobs WHERE sha256 = ?").get(sha256));
    } catch {
      return true;
    }
  }

  /** blob 폴더 전체 크기(바이트) — 쿼터 · doctor 용. 항목 상한 없이 걷되 하위 두 단계만 본다. */
  async totalBytes(): Promise<{ files: number; bytes: number }> {
    let files = 0;
    let bytes = 0;
    const shards = await readdir(this.blobsDir, { withFileTypes: true }).catch(() => []);
    for (const shard of shards) {
      if (!shard.isDirectory() || !/^[0-9a-f]{2}$/.test(shard.name)) continue;
      const shardDir = path.join(this.blobsDir, shard.name);
      const entries = await readdir(shardDir, { withFileTypes: true }).catch(() => []);
      for (const entry of entries) {
        if (!entry.isFile()) continue;
        const info = await stat(path.join(shardDir, entry.name)).catch(() => undefined);
        if (!info) continue;
        files += 1;
        bytes += info.size;
      }
    }
    return { files, bytes };
  }

  /** 백업이 blob 을 하드링크(실패 시 복사)할 원본 경로 — 모듈 내부 API(백업 전용). */
  sourcePathForBackup(sha256: string): string {
    return this.finalPath(sha256);
  }
}

/** v2(Plan 169) 의 `artifacts` 표가 있는가 — 마이그레이션 전 DB(시험의 옛 판 픽스처)에서도 정리가 돈다. */
function hasArtifactsTable(db: SqliteHandle): boolean {
  try {
    return db.prepare("SELECT 1 AS present FROM sqlite_master WHERE type = 'table' AND name = 'artifacts'").get() !== undefined;
  } catch {
    return false;
  }
}

/** 아티팩트 참조도 "참조됨" 으로 보는 조건절. `shaExpr` 는 열 이름이거나 `?`(그때 호출자가 값을 하나 더 넘긴다). */
function artifactRefClause(db: SqliteHandle, shaExpr: string): string {
  return hasArtifactsTable(db) ? ` AND NOT EXISTS (SELECT 1 FROM artifacts a WHERE a.blob_sha256 = ${shaExpr})` : "";
}

/** 이 PID 가 살아 있는가 — `EPERM` · 판별 실패는 살아 있음으로 읽는다(지우지 않는 쪽). */
function processAlive(pid: number): boolean {
  if (!Number.isSafeInteger(pid) || pid <= 0) return true;
  if (pid === process.pid) return true;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as { code?: unknown })?.code !== "ESRCH";
  }
}

function isWithin(root: string, target: string): boolean {
  const rel = path.relative(root, target);
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

async function fsyncDirectory(dir: string): Promise<void> {
  const handle = await open(dir, "r").catch(() => undefined);
  if (!handle) return;
  try {
    await handle.sync();
  } catch {
    // 일부 파일계는 디렉터리 fsync 를 지원하지 않는다 — 파일 fsync 는 이미 됐다.
  } finally {
    await handle.close().catch(() => undefined);
  }
}

function translateFsError(error: unknown): unknown {
  if (error instanceof ContextStoreError) return error;
  const code = error && typeof error === "object" ? (error as { code?: unknown }).code : undefined;
  if (code === "ENOSPC") return new ContextStoreError("DISK_FULL", "disk-full");
  if (code === "EDQUOT") return new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
  if (code === "EACCES" || code === "EPERM") return new ContextStoreError("OPEN_FAILED", "permission-denied");
  if (code === "EBUSY") return new ContextStoreError("OPEN_FAILED", "cannot-open");
  // 파일계 오류가 아니면(버그) 그대로 던진다 — 분류가 원인을 지우지 않게.
  return typeof code === "string" ? new ContextStoreError("UNKNOWN", "unknown") : error;
}

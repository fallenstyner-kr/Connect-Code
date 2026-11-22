import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, readFile, readdir, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import type { OperationMode } from "../../config/schema.js";
import { isPermissionError, pruneTimestampedBackups, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { decodeUtf8, isValidUtf8 } from "./Utf8Text.js";

/** 아무도 가리키지 않는 블롭이라도 이보다 최근에 쓰였으면 지우지 않는다 (review18-data 7 — `cleanupOrphanBlobs` 참고). */
const ORPHAN_BLOB_GRACE_MS = 10 * 60 * 1000;

export type UndoCheckpointStatus = "open" | "committed" | "undone" | "redone" | "discarded";

export interface UndoBlobRef {
  sha256: string;
  bytes: number;
  /**
   * 정보용 표시다 — 블롭 파일은 언제나 원본 바이트 그대로이고 복원은 바이트로 한다 (2026-10-22 QA 후속, C-BUG-001).
   * `"utf8"` 은 유효한 UTF-8 텍스트(세션 스냅숏 · 옛 기록 전부), `"binary"` 는 그 밖(CP949 · 이진). 옛 기록에는 `"utf8"` 만 있다.
   */
  encoding: "utf8" | "binary";
}

/** 내용을 담지 못한 이유 (C-BUG-002). 화면이 파일 이름과 함께 말한다. 이 필드가 생기기 전의 기록에는 없다(경고 문구로 대신한다). */
export type UndoUncapturedReason = "too-large" | "budget" | "unreadable" | "unknown-after" | "interrupted";

export interface UndoFileState {
  exists: boolean;
  sha256?: string;
  bytes?: number;
  blob?: UndoBlobRef;
  /** Set when the file changed but its content was not captured (size limit/budget/unreadable). */
  uncaptured?: boolean;
  uncapturedReason?: UndoUncapturedReason;
}

export interface UndoFileEntry {
  path: string; // workspace-relative normalized path
  before: UndoFileState;
  after: UndoFileState;
  /** `"tool"` 은 이름별 특수 처리가 없는 쓰기 등급 도구다 (31회차 R31-1). */
  source: "write_file" | "edit_file" | "patch_file" | "bash-scan" | "agent-scope" | "session" | "move_path" | "tool";
}

export interface UndoNonReversibleEffect {
  kind: "bash" | "network" | "background-task" | "external";
  detail: string;
}

export interface UndoCheckpoint {
  id: string;
  workspaceRoot: string;
  sessionId: string;
  runId?: string;
  prompt: string;
  mode: OperationMode;
  activeProfileId: string;
  status: UndoCheckpointStatus;
  createdAt: string;
  committedAt?: string;
  undoneAt?: string;
  redoneAt?: string;
  beforeSessionBlob?: UndoBlobRef;
  afterSessionBlob?: UndoBlobRef;
  files: UndoFileEntry[];
  warnings: string[];
  nonReversibleEffects: UndoNonReversibleEffect[];
  /**
   * 이 실행에서 파일을 바꿨을 수 있는데 잡지 못한 동작의 수 (종합 QA 2026-10-17, A1). 되돌리기가 "그것은 되돌리지
   * 않았다" 고 말하는 근거다. 이 필드가 생기기 전의 체크포인트에는 없다(0 으로 읽는다).
   */
  untrackedEffects?: number;
  /**
   * 계획 실행의 단계 구간 (종합 QA 2026-10-17, P3-13). 단계마다 그 단계가 바꾼 파일의 전 · 후다 — `files` 는 그대로 실행
   * 전체의 순변화다. 호스트가 `RunUndoManager.startPhase` 를 부를 때만 생긴다(데스크톱 `/plan-execute`). 없으면 종전과 같다.
   */
  phases?: UndoPhaseSegment[];
  /**
   * 마감 때 재지 못한 후 상태를 채운 뒤에 저장한 기록인가 (종합 QA 2026-10-17, r6 M1). 참이면 후 상태의 "없음" 은 실제로 잰 사실이다 —
   * 다시 적용이 옛 기록용 휴리스틱(`skip-unknown`)으로 의심하지 않는다. 이 필드가 생기기 전의 기록에는 없다.
   */
  afterSettled?: boolean;
  /**
   * `status: "open"` 기록을 디스크에 쓴 프로세스 (2026-10-22 QA 후속, C-BUG-005). 실행 중에 변경이 생길 때마다 열린 기록을 증분으로
   * 남기므로, 프로세스가 강제 종료돼도 다음 실행이 그 기록을 찾는다. 이 pid 가 살아 있지 않으면 "중단된 실행" 이다
   * (`isInterruptedCheckpoint`). 커밋된 기록 · 이 필드가 생기기 전의 기록에는 없다.
   */
  ownerPid?: number;
  /** 끊긴 실행 안내를 사용자에게 보인 시각 (독립 검토 B MEDIUM-3). 있으면 창을 다시 열어도 말하지 않는다. */
  noticeShownAt?: string;
  /**
   * 그 프로세스의 호스트와 인스턴스 (독립 검토 review18-data 2). PID 하나로는 판정이 틀린다 — 컨테이너에서 다음 실행이 같은 PID 를
   * 받으면 죽은 기록이 영영 "실행 중" 이고, 네트워크 드라이브의 다른 호스트 기록은 여기서 "죽음" 으로 보여 진행 중인 실행의 파일을
   * 되돌릴 수 있었다. 호스트가 다르면 판정하지 않고(살아 있음), 같은 PID 라도 인스턴스가 다르면 다른 프로세스다. 옛 기록에는 없다.
   */
  ownerHost?: string;
  ownerInstance?: string;
  /** `commit` 이 실패해 이 프로세스가 더는 이 기록을 끝내지 않는다 (review18-data 8) — 살아 있어도 중단된 실행이다. */
  abandoned?: true;
}

/** 단계 구간 하나 (P3-13). `status` 가 `"undone"` 이면 그 단계만 되돌린 상태다 — 없으면 적용된 상태다. */
export interface UndoPhaseSegment {
  phaseId: string;
  title?: string;
  files: UndoFileEntry[];
  status?: "undone";
  /** 이 단계에서 잡지 못한 변경의 수 (A1 와 같은 뜻). 0 이면 없다. */
  untrackedEffects?: number;
}

/**
 * Content-addressed blob store + checkpoint index under `.connect-code/undo`. Identical content
 * is stored once; checkpoints reference blobs by sha256 so session snapshots and repeated file
 * contents dedupe. File content is stored and restored as raw bytes (2026-10-22 QA 후속, C-BUG-001 — utf8 문자열로 담으면
 * CP949 · 이진 파일이 U+FFFD 로 깨진 채 "복원" 됐다); session snapshots are utf8 JSON text. Writes use
 * withFileLock + writeJsonAtomic; permission errors fall back to a volatile temp directory (never the workspace or cwd).
 */
export class RunUndoStore {
  private undoDir: string;

  constructor(undoDir: string) {
    this.undoDir = undoDir;
  }

  get directory(): string {
    return this.undoDir;
  }

  /** Redirect to the volatile fallback undo dir (used when the primary dir is read-only). Since
   * checkpointsPath/blobPath derive from undoDir via getters, updating undoDir is sufficient.
   * 1.8.0 S3a (F2): 예전 자리는 `<cwd>/.connect-code/undo` 였다 — 시험이 이 저장소에 블롭을 남긴 길이다. 이제 OS 임시 폴더의
   * 휘발성 자리이고, 이미 그 안이거나 물러날 수 없으면 원래 오류(`cause`)를 던진다. */
  private redirectToFallbackDir(cause: unknown): void {
    this.undoDir = volatileFallbackOrThrow(this.undoDir, cause, "undo");
  }

  private get checkpointsPath(): string {
    return path.join(this.undoDir, "checkpoints.json");
  }

  private blobPath(sha256: string): string {
    return path.join(this.undoDir, "blobs", sha256);
  }

  /**
   * 문자열(세션 스냅숏 · 텍스트)은 그 UTF-8 바이트로, 바이트는 그대로 담는다 (2026-10-22 QA 후속, C-BUG-001). 해시는 언제나 담은
   * 바이트의 해시다 — 문자열의 해시(`update(string)` 은 UTF-8 로 인코드한다)와 같으므로 옛 블롭 이름 · 기록의 sha256 과 호환된다.
   */
  async writeBlob(content: string | Uint8Array): Promise<UndoBlobRef> {
    const bytes = typeof content === "string" ? new TextEncoder().encode(content) : content;
    const sha256 = createHash("sha256").update(bytes).digest("hex");
    const ref: UndoBlobRef = { sha256, bytes: bytes.length, encoding: typeof content === "string" || isValidUtf8(bytes) ? "utf8" : "binary" };
    const target = this.blobPath(sha256);
    if (existsSync(target)) return ref;
    await this.ensureDir(path.dirname(target));
    const tmp = `${target}.tmp.${process.pid}.${Date.now()}`;
    await writeFile(tmp, bytes);
    await rename(tmp, target).catch(async (error) => {
      await unlink(tmp).catch(() => undefined);
      throw error;
    });
    return ref;
  }

  /**
   * 블롭을 **텍스트로** 읽는다 — 세션 스냅숏과 화면의 비교 보기용이다. 유효한 UTF-8 이 아니거나 NUL 이 든 블롭(CP949 · 이진)은
   * `undefined` 다: 그것을 문자열로 주면 U+FFFD 로 깨진 내용이 "원본" 처럼 보인다 (C-BUG-001). 파일 복원은 `readBlobBytes` 를 쓴다.
   */
  async readBlob(sha256: string): Promise<string | undefined> {
    const bytes = await this.readBlobBytes(sha256);
    if (bytes === undefined || bytes.includes(0) || !isValidUtf8(bytes)) return undefined;
    // BOM 을 남긴다 — 종전 `readFile(…, "utf8")` 과 같은 문자열이다.
    return decodeUtf8(bytes);
  }

  /** 블롭의 원본 바이트 (C-BUG-001). 옛 utf8 블롭도 파일은 그 바이트 그대로라 같은 길로 읽힌다. */
  async readBlobBytes(sha256: string): Promise<Buffer | undefined> {
    const target = this.blobPath(sha256);
    if (!existsSync(target)) return undefined;
    return readFile(target);
  }

  /**
   * 블롭의 크기와 텍스트 보기 가능 여부 (독립 검토 review18-data — 비교 보기용 추가 API). `readBlob` 의 `undefined` 는 "없음" 과
   * "텍스트가 아님(CP949 · 이진)" 을 가르지 않는다 — 화면이 둘을 다르게 말하려면 이것을 먼저 본다. 없으면 `undefined`.
   */
  async readBlobInfo(sha256: string): Promise<{ bytes: number; nonText: boolean } | undefined> {
    const bytes = await this.readBlobBytes(sha256);
    if (bytes === undefined) return undefined;
    return { bytes: bytes.length, nonText: bytes.includes(0) || !isValidUtf8(bytes) };
  }

  /*
   * 실행 중인 체크포인트(`status: "open"`)는 인덱스가 아니라 `open/<id>.json` 에 따로 쓴다 (독립 검토 review18-data 4). 증분 기록은
   * 쓰기 도구마다 두 번 일어나는데, 인덱스에 쓰면 매번 잠금 + 인덱스 전체 읽기 + 전체 재기록이었다(실측: 체크포인트 999개에서 쓰기 1회
   * 100 ms). 따로 쓰면 크기가 그 기록 하나라 인덱스 크기와 무관하다. `list` 와 `mutate` 가 둘을 합쳐 보이고, 상태가 `open` 이 아니게
   * 되면(커밋 · 되돌림) 인덱스로 옮기고 그 파일을 지운다. 이 형식을 모르는 옛 판은 열린 기록을 보지 못할 뿐이다(옛 판에는 그런 기록이 없었다).
   */
  /** `list` 가 열린 기록 파일에서 읽은 객체들 — `mutate` 가 어느 기록을 그 파일로 돌려보낼지 가른다 (review18-data 4). */
  private readonly fromOpenFile = new WeakSet<UndoCheckpoint>();

  private get openDir(): string {
    return path.join(this.undoDir, "open");
  }

  private openPath(id: string): string {
    return path.join(this.openDir, `${id.replace(/[^A-Za-z0-9_-]/g, "_")}.json`);
  }

  /** 열린 기록 하나를 그 자신의 파일에 쓴다 (review18-data 4). 인덱스는 건드리지 않는다. 권한 오류면 종전처럼 인덱스에 쓴다. */
  async saveOpen(checkpoint: UndoCheckpoint): Promise<void> {
    try {
      await this.ensureDir(this.openDir);
      await writeJsonAtomic(this.openPath(checkpoint.id), checkpoint);
    } catch (error) {
      if (!isPermissionError(error)) throw error;
      await this.save(checkpoint);
    }
  }

  /**
   * 끊긴 실행을 사용자에게 알렸다고 적는다 (독립 검토 B MEDIUM-3). 창을 열 때마다 같은 안내가 나오지 않게 한다. 되돌릴 수 있는 기록은 그대로다.
   * 열린 기록은 인덱스가 아니라 자기 파일에 있어 `mutateCheckpoint` 가 찾지 못하면 그 파일에 쓴다. 인덱스에 있으면 `list` 는 인덱스 쪽을 읽는다.
   */
  async markNoticeShown(checkpoint: UndoCheckpoint): Promise<void> {
    const noticeShownAt = new Date().toISOString();
    const updated = await this.mutateCheckpoint(checkpoint.id, () => ({ noticeShownAt }));
    if (!updated) await this.saveOpen({ ...checkpoint, noticeShownAt });
  }

  /** 인덱스와 열린 기록 파일을 합친 목록. 같은 id 가 둘 다에 있으면 인덱스가 이긴다(옮기는 도중에 멈춘 경우). */
  async list(): Promise<UndoCheckpoint[]> {
    const index = await this.listIndex();
    return [...index, ...(await this.listOpen(index))];
  }

  /** `stale` 을 주면 인덱스에 이미 있는 id 의 열린 기록 파일 경로를 거기에 모은다 — 커밋 뒤 지우지 못한 파일이다 (review20-final 3). */
  private async listOpen(index: readonly UndoCheckpoint[], stale?: string[]): Promise<UndoCheckpoint[]> {
    const names = await readdir(this.openDir).catch(() => [] as string[]);
    const known = new Set(index.map((c) => c.id));
    const open: UndoCheckpoint[] = [];
    for (const name of names) {
      if (!name.endsWith(".json")) continue; // 원자적 쓰기의 임시 파일
      try {
        const parsed = JSON.parse(await readFile(path.join(this.openDir, name), "utf8")) as UndoCheckpoint;
        if (parsed && typeof parsed.id === "string" && known.has(parsed.id)) stale?.push(path.join(this.openDir, name));
        if (parsed && typeof parsed.id === "string" && !known.has(parsed.id)) {
          this.fromOpenFile.add(parsed);
          open.push(parsed);
        }
      } catch {
        // 읽지 못하는 열린 기록은 건너뛴다 — 되돌리기 목록 전체를 막을 이유가 아니다.
      }
    }
    return open;
  }

  private async listIndex(): Promise<UndoCheckpoint[]> {
    if (!existsSync(this.checkpointsPath)) return [];
    const raw = await readFile(this.checkpointsPath, "utf8");
    try {
      const parsed = JSON.parse(raw) as UndoCheckpoint[];
      return Array.isArray(parsed) ? parsed : [];
    } catch {
      // Corrupted index — archive so the user can recover manually, then start fresh.
      await rename(this.checkpointsPath, `${this.checkpointsPath}.corrupted.${Date.now()}`).catch(() => undefined);
      await pruneTimestampedBackups(this.checkpointsPath);
      return [];
    }
  }

  async save(checkpoint: UndoCheckpoint): Promise<void> {
    await this.mutate((all) => {
      const idx = all.findIndex((c) => c.id === checkpoint.id);
      if (idx >= 0) all[idx] = checkpoint;
      else all.push(checkpoint);
      return all;
    });
  }

  async update(id: string, patch: Partial<UndoCheckpoint>): Promise<UndoCheckpoint | undefined> {
    let updated: UndoCheckpoint | undefined;
    await this.mutate((all) => {
      const cp = all.find((c) => c.id === id);
      if (cp) {
        Object.assign(cp, patch);
        updated = cp;
      }
      return all;
    });
    return updated;
  }

  /**
   * 잠금 안에서 **최신** 기록을 보고 바꿀 값을 계산한다 (종합 QA 2026-10-17, H-1).
   *
   * `update` 의 patch 는 호출자가 잠금 밖에서 읽은 스냅숏으로 만든다. 단계 복원 둘이 같은 스냅숏에서 `phases` 를 만들어 쓰면
   * 뒤에 쓴 쪽이 앞의 단계 표시를 지운다 — 파일은 되돌려졌는데 기록은 적용됨이 되어 그 뒤 모든 되돌리기가 충돌로 막혔다.
   * 기록의 지금 값에서 새 값을 만드는 변경은 이것을 쓴다.
   */
  async mutateCheckpoint(id: string, fn: (current: UndoCheckpoint) => Partial<UndoCheckpoint>): Promise<UndoCheckpoint | undefined> {
    let updated: UndoCheckpoint | undefined;
    await this.mutate((all) => {
      const cp = all.find((c) => c.id === id);
      if (cp) {
        Object.assign(cp, fn(cp));
        updated = cp;
      }
      return all;
    });
    return updated;
  }

  /** 기록 하나를 지운다 — 커밋하지 않고 끝난 실행의 증분 기록을 거둘 때 쓴다 (2026-10-22 QA 후속, C-BUG-005). 블롭은 다음 prune 이 정리한다. */
  async remove(id: string): Promise<void> {
    await this.mutate((all) => all.filter((c) => c.id !== id));
  }

  /** Atomically replace the full checkpoint set (used by prune/clear). */
  async replaceAll(checkpoints: UndoCheckpoint[]): Promise<void> {
    await this.mutate(() => checkpoints);
  }

  /**
   * Drop checkpoints beyond maxCheckpoints (oldest first) and delete blobs no longer referenced
   * by any surviving checkpoint.
   */
  async prune(maxCheckpoints: number): Promise<void> {
    /*
     * 남길 목록은 잠금 안의 최신 기록으로 고른다 (종합 QA 2026-10-17, r5 LOW). 잠금 밖에서 읽은 목록으로 통째로 덮으면 그 사이에
     * 끝난 `mutateCheckpoint`(단계 표시 · 되돌림 상태)를 옛 스냅숏이 지웠다 — H-1 이 막은 것과 같은 유실이다.
     */
    let keep: UndoCheckpoint[] = [];
    await this.mutate((all) => {
      const sorted = [...all].sort((a, b) => a.createdAt.localeCompare(b.createdAt));
      keep = sorted.slice(Math.max(0, sorted.length - Math.max(1, maxCheckpoints)));
      return keep.length !== all.length ? keep : all;
    });
    await this.cleanupOrphanBlobs(keep);
  }

  private async cleanupOrphanBlobs(checkpoints: UndoCheckpoint[]): Promise<void> {
    const referenced = new Set<string>();
    for (const cp of checkpoints) {
      if (cp.beforeSessionBlob) referenced.add(cp.beforeSessionBlob.sha256);
      if (cp.afterSessionBlob) referenced.add(cp.afterSessionBlob.sha256);
      // 단계 구간의 전 · 후는 순변화(`files`)에 없는 중간 내용일 수 있다 — 그것도 지키지 않으면 단계 되돌리기가 빈손이 된다 (P3-13).
      for (const f of [...cp.files, ...(cp.phases ?? []).flatMap((phase) => phase.files)]) {
        if (f.before.blob) referenced.add(f.before.blob.sha256);
        if (f.after.blob) referenced.add(f.after.blob.sha256);
      }
    }
    const blobsDir = path.join(this.undoDir, "blobs");
    const names = await readdir(blobsDir).catch(() => [] as string[]);
    /*
     * 막 쓴 블롭은 고아가 아닐 수 있다 (독립 검토 review18-data 7). 실행 중인 추적기는 블롭을 먼저 쓰고 기록은 그 뒤에 쓴다 — 그 사이에
     * 다른 실행의 prune 이 돌면 아직 아무도 가리키지 않는 블롭을 지웠다. 최근 `ORPHAN_BLOB_GRACE_MS` 안에 수정된 블롭은 다음 정리로 미룬다.
     */
    const graceStart = Date.now() - ORPHAN_BLOB_GRACE_MS;
    for (const name of names) {
      if (name.includes(".tmp")) continue;
      if (referenced.has(name)) continue;
      const target = path.join(blobsDir, name);
      const info = await stat(target).catch(() => undefined);
      if (!info || info.mtimeMs > graceStart) continue;
      await unlink(target).catch(() => undefined);
    }
  }

  private async mutate(fn: (all: UndoCheckpoint[]) => UndoCheckpoint[]): Promise<void> {
    await this.ensureDir(this.undoDir);
    const runLocked = async () => {
      await withFileLock(`${this.checkpointsPath}.lock`, async () => {
        /*
         * 인덱스에 이미 있는 id 의 열린 기록 파일을 먼저 거둔다 (출시 판정 리뷰 review20-final 3). 커밋이 기록을 인덱스로 옮긴 뒤 그 파일을
         * 지우지 못하면(Windows 백신 잠금 등) 남는다. 인덱스에 같은 id 가 있는 동안은 `list` 가 인덱스 쪽을 보여 해가 없지만, 나중에
         * prune 이 인덱스에서 그 id 를 지우면 그 파일이 "interrupted" 로 되살아났다. 그래서 인덱스가 바뀌기 전, 잠금 안에서 지운다.
         */
        const stale: string[] = [];
        await this.listOpen(await this.listIndex(), stale);
        for (const file of stale) await unlink(file).catch(() => undefined);
        const all = await this.list();
        const openIds = new Map(all.filter((c) => this.fromOpenFile.has(c)).map((c) => [c.id, JSON.stringify(c)]));
        const next = fn(all);
        // 여전히 열린, 열린 기록 파일 출신은 그 파일에 남긴다 — 인덱스에 넣으면 증분 기록이 다시 인덱스 크기를 따라간다 (review18-data 4).
        const staysOpen = (c: UndoCheckpoint) => openIds.has(c.id) && c.status === "open";
        await this.writeIndex(next.filter((c) => !staysOpen(c)));
        const byId = new Map(next.map((c) => [c.id, c]));
        for (const [id, before] of openIds) {
          const current = byId.get(id);
          if (current && staysOpen(current)) {
            if (JSON.stringify(current) !== before) await writeJsonAtomic(this.openPath(id), current);
          } else {
            // 커밋 · 되돌림으로 인덱스에 옮겼거나 지웠다 — 열린 기록 파일을 거둔다.
            await unlink(this.openPath(id)).catch(() => undefined);
          }
        }
      });
    };
    try {
      await runLocked();
    } catch (error) {
      // M-02: a permission error acquiring the lock (read-only primary dir) bypassed writeIndex's
      // own fallback. Redirect to the volatile undo dir and retry the locked mutate there.
      if (!isPermissionError(error)) throw error;
      this.redirectToFallbackDir(error);
      await this.ensureDir(this.undoDir);
      await runLocked();
    }
  }

  private async writeIndex(checkpoints: UndoCheckpoint[]): Promise<void> {
    try {
      await this.ensureDir(this.undoDir);
      await writeJsonAtomic(this.checkpointsPath, checkpoints);
    } catch (error) {
      if (!isPermissionError(error)) throw error;
      this.redirectToFallbackDir(error);
      await this.ensureDir(this.undoDir);
      await writeJsonAtomic(this.checkpointsPath, checkpoints);
    }
  }

  private async ensureDir(dir: string): Promise<void> {
    await mkdir(dir, { recursive: true }).catch(() => undefined);
  }
}

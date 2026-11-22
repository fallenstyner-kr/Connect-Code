import { createHash, randomUUID } from "node:crypto";
import { copyFile, mkdir, open, readFile, readdir, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { userDataRoot, volatileUserDataRoot } from "./WorkspaceDataPaths.js";

let idSequence = 0;

// H-03: Increased retries + jitter backoff so parallel agents competing for the same lock
// file don't all wake up at the same time and re-collide. Total max wait: 60 × (50–150ms) ≈
// 3–9 seconds — long enough to absorb brief undo/session save bursts without stalling the runtime.
const LOCK_RETRIES = 60;
const LOCK_DELAY_BASE_MS = 50;
const LOCK_DELAY_JITTER_MS = 100;
const STALE_LOCK_MS = 30_000;

/*
 * Windows refuses `rename` onto a target another handle has open — even a *reader* — and reports
 * it with the same errno as a genuine permission denial. Measured on this repo:
 *
 *   sharing violation   code=EPERM errno=-4048   stat().mode read-only = false
 *   read-only attribute code=EPERM errno=-4048   stat().mode read-only = true
 *   ACL deny            code=EPERM errno=-4048   stat().mode read-only = false
 *
 * So the error object cannot separate "wait a moment" from "never going to work", and neither can
 * the file mode on its own (it catches the read-only attribute and misses ACLs). The only reliable
 * discriminator is behaviour: a sharing violation clears, a permission denial does not.
 *
 * Two concurrent accessors of one JSON file reproduced this at 21/60 (two tasks) and 53/60 (four);
 * one accessor never failed. A retry cleared it in 129ms across five attempts. The budget below is
 * sized from that — long enough for a reader to close, short enough that a genuine failure is still
 * prompt.
 */
const RENAME_RETRIES = 5;
const RENAME_DELAY_BASE_MS = 15;
const RENAME_DELAY_JITTER_MS = 25;

export interface FileLock {
  release(): Promise<void>;
}

export async function acquireFileLock(lockPath: string): Promise<FileLock | undefined> {
  // Normalize to an absolute path so the lock location is stable regardless of cwd. A bare ".lock"
  // basename means the caller built `${base}.lock` from an empty base — a bug that would otherwise
  // collapse many independent locks onto a single shared "./.lock" and serialize unrelated operations
  // until they time out. Fail loudly and immediately instead of stalling 60× then surfacing a cryptic
  // "Could not acquire file lock: .lock".
  const resolved = path.resolve(lockPath);
  if (path.basename(resolved) === ".lock") {
    throw new Error(`Invalid lock path with empty base: "${lockPath}". The store/file path is empty; pass a real file path.`);
  }
  lockPath = resolved;
  await mkdir(path.dirname(lockPath), { recursive: true }).catch(() => undefined);
  for (let attempt = 0; attempt < LOCK_RETRIES; attempt += 1) {
    try {
      const handle = await open(lockPath, "wx");
      // Write meta through the same handle we hold exclusively. This prevents a race where
      // a concurrent stale-break + reopen could overwrite the lock content via a separate open.
      await handle.write(JSON.stringify({ pid: process.pid, acquiredAt: Date.now() }), 0, "utf8").catch(() => undefined);
      return {
        async release() {
          await handle.close();
          await unlink(lockPath).catch(() => undefined);
        },
      };
    } catch (error) {
      /*
       * A permission error may mean we cannot create the lock file here AT ALL (e.g. read-only
       * dir), and retrying 60× would just stall and then fail. But on Windows the same errno also
       * covers a passing sharing violation, so the error alone cannot decide it — ask the
       * directory. If it takes a file, this was transient and the retry loop below is right.
       *
       * Contention (EEXIST) is not a permission error and still retries below.
       */
      if (isPermissionError(error) && !(await directoryIsWritable(path.dirname(lockPath)))) throw error;
      if (await tryBreakStaleLock(lockPath)) continue;
      // H-03: Randomised jitter prevents all waiters waking simultaneously and re-colliding.
      await sleep(LOCK_DELAY_BASE_MS + Math.floor(Math.random() * LOCK_DELAY_JITTER_MS));
    }
  }
  return undefined;
}

export async function withFileLock<T>(lockPath: string, fn: () => Promise<T>): Promise<T> {
  const lock = await acquireFileLock(lockPath);
  if (!lock) throw new Error(`Could not acquire file lock: ${lockPath}`);
  try {
    return await fn();
  } finally {
    await lock.release();
  }
}

async function tryBreakStaleLock(lockPath: string): Promise<boolean> {
  const stats = await stat(lockPath).catch(() => undefined);
  if (!stats) return false;
  if (Date.now() - stats.mtimeMs < STALE_LOCK_MS) return false;
  const meta = await readFile(lockPath, "utf8").catch(() => "");
  let parsed: { pid?: number } | undefined;
  try { parsed = JSON.parse(meta) as { pid?: number }; } catch { parsed = undefined; }
  if (parsed?.pid && processIsAlive(parsed.pid)) return false;
  // B-02: claim the stale lock atomically by renaming it to a unique name. rename() of a given
  // inode succeeds for exactly ONE racing process; the losers get ENOENT (the file already moved)
  // and return false to retry the open(wx) loop. This prevents the previous TOCTOU where a blind
  // unlink(lockPath) could delete a *fresh* lock another process had just created — letting two
  // processes both believe they hold the lock. We only ever delete the copy WE claimed.
  const claim = `${lockPath}.stale.${process.pid}.${Date.now()}.${randomUUID().slice(0, 8)}`;
  try {
    await rename(lockPath, claim);
  } catch {
    return false;
  }
  await unlink(claim).catch(() => undefined);
  return true;
}

/**
 * 손상된 저장 파일을 `.corrupted.<시각>` 으로 보관하고 그 이름을 돌려준다 (2026-11-04 QA BUG-031). 원본은 지우지 않는다. 옮기지 못하면(잠김) 사본을 남긴다 —
 * 사본도 못 만들면 던져서 부르는 쪽이 빈 상태로 덮어쓰지 못하게 한다. 다른 프로세스가 먼저 옮겼으면 `undefined`.
 *
 * `expectedRaw`: 손상을 판정한 내용. 옮기기 직전에 다시 읽어 다르면 옮기지 않는다 — 잠금 없는 reader 가 판정한 뒤에 다른 쪽이 새 파일을 썼을 수 있다(TOCTOU, 독립 검토 O1).
 * 그 사이의 창은 남지만 옮길 대상이 "방금 읽어 같음을 확인한 내용" 으로 좁혀진다.
 */
export async function quarantineCorruptFile(filePath: string, expectedRaw?: string): Promise<string | undefined> {
  if (expectedRaw !== undefined) {
    const current = await readStoreText(filePath).catch((error: { code?: string }) => {
      if (error.code === "ENOENT") return undefined;
      throw error;
    });
    if (current !== expectedRaw) return undefined;
  }
  const archived = `${filePath}.corrupted.${Date.now()}`;
  try {
    await rename(filePath, archived);
  } catch (error) {
    if ((error as { code?: string }).code === "ENOENT") return undefined;
    // 옮기지 못하면 원본이 남으므로 다음 읽기가 또 여기로 온다. 호출마다 사본을 만들면 진짜 보관본이 밀려난다 (2차 검토 R2).
    const existing = await latestArchiveWithSameContent(filePath);
    if (existing) return existing;
    await copyFile(filePath, archived);
  }
  await pruneTimestampedBackups(filePath, 5, archived);
  return path.basename(archived);
}

/** 가장 최근 보관본이 지금 파일과 바이트까지 같으면 그 이름. */
async function latestArchiveWithSameContent(filePath: string): Promise<string | undefined> {
  const [latest] = await sidecarsNewestFirst(filePath, ".corrupted.");
  if (!latest) return undefined;
  const archived = await readFile(path.join(path.dirname(filePath), latest)).catch(() => undefined) as unknown as { equals(other: unknown): boolean } | undefined;
  return archived?.equals(await readFile(filePath)) ? latest : undefined;
}

/** 저장 파일의 글. PowerShell 5.1 의 `>` · `Out-File` 은 UTF-16LE BOM(FF FE) 으로 쓴다 — 데이터는 멀쩡한데 UTF-8 로 읽으면 깨져 손상으로 치워졌다 (2차 검토 L12). */
async function readStoreText(filePath: string): Promise<string> {
  const bytes = await readFile(filePath);
  return bytes[0] === 0xff && bytes[1] === 0xfe ? new TextDecoder("utf-16le").decode(bytes.subarray(2)) : bytes.toString();
}

/**
 * 레코드 배열 저장 파일(`plans.json` · `goals.json`)을 읽는다 (2026-11-04 QA BUG-031, 독립 검토 H3 · M7). 치우는 것은 **파싱이 안 되는 파일**뿐이다.
 *   - BOM 은 벗긴다 — 메모장 · PowerShell 5.1 로 고치면 붙는다. 데이터는 멀쩡하다.
 *   - 비었거나 공백뿐: 잃을 것이 없으므로 보관도 알림도 없이 빈 목록. 보관하면 진짜 보관본을 회전으로 밀어낸다(2차 검토 R2).
 *   - `SyntaxError`: 보관하고 빈 목록. 보관을 못 하면 던진다 — 빈 목록을 돌려주면 save 가 복구할 수 있는 데이터를 덮어쓴다.
 *   - 배열이 아닌 유효 JSON: 치우지 않고 던진다 — 판을 낮췄을 때 새 버전이 쓴 파일일 수 있다.
 *   - 읽기 오류(잠김 등): 그대로 던진다. 손상이 아니다.
 *   - 쓸 수 없는 레코드(`isUsable` 이 아니라고 하거나 던진다): 그것만 뺀다. 파일은 그대로 두고 수를 알린다 — 지우는 것은 부르는 쪽의 다음 save 이고, 그 앞에서 `backupStoreFile` 로 백업한다.
 * 내용이 판정 중에 바뀌었으면(`quarantineCorruptFile` 이 옮기지 않았으면) 새 내용을 다시 읽는다. 횟수에 상한이 있다.
 */
export async function readStoredRecords(filePath: string, label: string, isUsable: (record: Record<string, unknown>) => boolean = () => true): Promise<{ records: unknown[]; skipped: number; archived?: string }> {
  const usable = (record: unknown): boolean => {
    if (typeof record !== "object" || record === null || Array.isArray(record)) return false;
    try {
      return isUsable(record as Record<string, unknown>);
    } catch {
      return false;
    }
  };
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const raw = await readStoreText(filePath).catch((error: { code?: string }) => {
      if (error.code === "ENOENT") return undefined;
      throw error;
    });
    if (raw === undefined || raw.trim() === "") return { records: [], skipped: 0 };
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw.charCodeAt(0) === 0xfeff ? raw.slice(1) : raw);
    } catch (error) {
      const archived = await quarantineCorruptFile(filePath, raw).catch(() => {
        throw new Error(`Failed to parse ${label} store at ${filePath}: ${(error as Error).message}`);
      });
      if (archived) return { records: [], skipped: 0, archived };
      continue;
    }
    if (!Array.isArray(parsed)) {
      throw new Error(`Failed to parse ${label} store at ${filePath}: expected a JSON array. The file was left as it is; a newer version may have written it.`);
    }
    const records = parsed.filter(usable);
    return { records, skipped: parsed.length - records.length };
  }
  throw new Error(`Failed to parse ${label} store at ${filePath}: the file kept changing during recovery.`);
}

/** 저장이 지울 레코드가 든 원본을 `.backup.<시각>` 으로 복사하고 그 이름을 돌려준다. 실패하면 던진다 — 백업 없이 지우지 않는다 (독립 검토 M7). */
export async function backupStoreFile(filePath: string): Promise<string> {
  const backup = `${filePath}.backup.${Date.now()}`;
  await copyFile(filePath, backup);
  await pruneTimestampedBackups(filePath, 5, backup);
  return path.basename(backup);
}

/**
 * `<base><suffix><ts>` 이름들, 최신이 앞이다. 이름의 `<ts>` 로 순서를 정한다 (2차 검토 R1) — `rename` · `copyFile` 은 원본 mtime 을 유지해서, mtime 으로 고르면 방금 만든 보관본이
 * "가장 오래된 것" 이 되어 곧바로 지워졌다. 숫자가 아닌 꼬리만 mtime 을 본다.
 */
async function sidecarsNewestFirst(basePath: string, suffix: string): Promise<string[]> {
  const dir = path.dirname(basePath);
  const prefix = path.basename(basePath) + suffix;
  const entries = await readdir(dir).catch(() => [] as string[]);
  const withTime = await Promise.all(
    entries.filter((name) => name.startsWith(prefix)).map(async (name) => {
      const tail = name.slice(prefix.length);
      // 제품이 쓰는 꼬리는 `Date.now()` 13자리뿐이다. `.backup.20261105` 같은 사용자 파일을 ms 로 읽으면 가장 오래된 것이 되어 먼저 지워진다 (독립 검토 B LOW-7).
      if (/^\d{13}$/.test(tail)) return { name, time: Number(tail) };
      const st = await stat(path.join(dir, name)).catch(() => undefined);
      return { name, time: st?.mtimeMs ?? 0 };
    }),
  );
  return withTime.sort((a, b) => b.time - a.time).map(({ name }) => name);
}

/**
 * Bound the number of timestamped sidecar archives (`<base>.backup.<ts>` and `<base>.corrupted.<ts>`)
 * that a store creates when it archives a mismatched or corrupted file. Keeps the newest `keep` of
 * EACH suffix group (by the name's timestamp) and removes the rest. `justCreated` is never removed —
 * the caller is about to tell the user that name. Best-effort: every filesystem error is
 * swallowed so pruning never breaks the caller's save/recovery path.
 */
export async function pruneTimestampedBackups(basePath: string, keep = 5, justCreated?: string): Promise<void> {
  const dir = path.dirname(basePath);
  const created = justCreated && path.basename(justCreated);
  for (const suffix of [".backup.", ".corrupted."]) {
    const names = await sidecarsNewestFirst(basePath, suffix);
    if (names.length <= keep) continue;
    const others = names.filter((name) => name !== created);
    for (const name of others.slice(others.length < names.length ? keep - 1 : keep)) {
      await unlink(path.join(dir, name)).catch(() => undefined);
    }
  }
}

function processIsAlive(pid: number): boolean {
  try { process.kill(pid, 0); return true; }
  catch (error) {
    // EPERM: process exists but we lack permission to signal (different user). Treat as alive
    // to avoid breaking another user's lock. ESRCH or other errors mean the process is gone.
    const code = (error as { code?: string }).code;
    return code === "EPERM";
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export function createId(prefix: string): string {
  idSequence += 1;
  return `${prefix}-${Date.now()}-${idSequence}-${randomUUID().slice(0, 8)}`;
}

export interface WriteJsonAtomicOptions {
  // POSIX file mode to apply to the written file (e.g. 0o600 for secrets). Falls back to the
  // default open(2) permissions affected by the process umask when omitted.
  mode?: number;
}

/**
 * Is the target *provably* unwritable, so retrying is pointless?
 *
 * One-directional on purpose. `true` means the read-only attribute is set and no amount of waiting
 * will help. `false` proves nothing — an ACL denial reports mode `0o666` (measured) — so callers
 * must not read it as "this will succeed eventually".
 */
async function targetIsReadOnly(target: string): Promise<boolean> {
  const info = await stat(target).catch(() => undefined);
  return info !== undefined && (info.mode & 0o200) === 0;
}

/**
 * Can this directory be written to at all?
 *
 * The question the fallback paths actually need answered. A locked or read-only *file* says nothing
 * about its directory — in both reproduced failures the directory was perfectly writable — so
 * deciding "relocate the store" from a per-file error moves data for no reason.
 *
 * A unique probe name so two callers never collide, and every failure is swallowed: this is a
 * question, not a write anybody depends on.
 */
export async function directoryIsWritable(dir: string): Promise<boolean> {
  const probe = path.join(dir, `.write-probe.${process.pid}.${randomUUID()}`);
  try {
    await writeFile(probe, "");
    return true;
  } catch {
    return false;
  } finally {
    await unlink(probe).catch(() => undefined);
  }
}

/** EPERM/EACCES/EBUSY — on Windows these cover both the transient and the permanent case. */
function mayBeTransientWriteError(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException | undefined)?.code;
  if (typeof code === "string") return code === "EPERM" || code === "EACCES" || code === "EBUSY";
  return error instanceof Error && /EPERM|EACCES|EBUSY/i.test(error.message);
}

/**
 * `rename`, waiting out a sharing violation.
 *
 * Retrying is safe because the source is a uniquely named temp file: the operation either lands or
 * it does not, and a repeat cannot damage a partially applied state. When the budget runs out the
 * **original** error is thrown — a retry loop must not turn a real failure into a different one.
 *
 * Exported for the context store's content-addressed blob writes (Plan 168 §7.2) — the same Windows
 * sharing-violation wait applies when a blob's temp file is renamed into place.
 */
export async function renameWithRetry(from: string, to: string): Promise<void> {
  for (let attempt = 0; ; attempt += 1) {
    try {
      await rename(from, to);
      return;
    } catch (error) {
      const lastAttempt = attempt >= RENAME_RETRIES;
      if (lastAttempt || !mayBeTransientWriteError(error)) throw error;
      // Proven permanent: spend no budget on it.
      if (await targetIsReadOnly(to)) throw error;
      await sleep(RENAME_DELAY_BASE_MS + Math.floor(Math.random() * RENAME_DELAY_JITTER_MS));
    }
  }
}

/**
 * Parse JSON text that may start with a UTF-8 BOM (2026-11-09 QA R3-010).
 *
 * Editors such as Notepad prepend a BOM, and `JSON.parse` throws on it, so an intact session was treated as corrupted and its context
 * was lost (CLI and VS2022). A BOM is one character, not content, so stripping it on read is safe. Writers never add one
 * ({@link writeJsonAtomic}): the next save rewrites the same content plus the new turn without a BOM. A file that is genuinely broken
 * after the BOM still throws exactly as before.
 */
export function parseJsonStrippingBom(raw: string): unknown {
  return JSON.parse(raw.charCodeAt(0) === 0xfeff ? raw.slice(1) : raw) as unknown;
}

export async function writeJsonAtomic(targetPath: string, value: unknown, options: WriteJsonAtomicOptions = {}): Promise<void> {
  const tmp = `${targetPath}.${process.pid}.${Date.now()}.${randomUUID()}.tmp`;
  const writeOptions = options.mode !== undefined ? { encoding: "utf8" as const, mode: options.mode } : { encoding: "utf8" as const };
  await writeFile(tmp, JSON.stringify(value, null, 2), writeOptions);
  try {
    await renameWithRetry(tmp, targetPath);
  } catch (error) {
    await unlink(tmp).catch(() => undefined);
    throw error;
  }
}

/**
 * Does this error *look* like a permission problem?
 *
 * Kept for the store-level fallback decisions that already use it, but note what it cannot do: on
 * Windows this is `true` for a transient sharing violation as well. That mattered before
 * `writeJsonAtomic` learned to retry, because a passing lock on a file could relocate a whole store.
 * It matters much less now — transients are absorbed below this line — and where the real question
 * is "can I write here", {@link directoryIsWritable} answers it directly instead of guessing.
 */
export function isPermissionError(error: unknown): boolean {
  return error instanceof Error && /EPERM|EACCES|operation not permitted/i.test(error.message);
}

/**
 * Decide-and-delete under **one** hold of the file's lock.
 *
 * `lockedMutateJsonWithFallback` can only end in a write, so a caller that
 * wanted the file gone had to unlock first and unlink after — and in that window
 * another process can take the very thing the caller was releasing. For the run
 * lease that is not a leak, it is two hosts driving one session: A releases, B
 * acquires, A's late unlink removes B's lease, C reads "no lease" and acquires
 * too. Deciding and deleting while still holding the lock closes the window
 * because every other lease operation takes the same lock.
 *
 * `decide` returns true to delete. It runs inside the lock, so it may read the
 * file to check ownership. A missing file is success: the post-state the caller
 * asked for is "not there".
 *
 * The fallback mirrors `lockedMutateJsonWithFallback`: only a *permission*
 * failure relocates, because that is the one that says the location — not this
 * attempt — is unusable.
 */
export async function lockedDeleteWithFallback(
  state: { filePath: string },
  decide: () => Promise<boolean>,
  fallback: () => string,
): Promise<void> {
  const attempt = async (): Promise<void> => {
    await withFileLock(`${state.filePath}.lock`, async () => {
      if (!(await decide())) return;
      await unlink(state.filePath).catch((error: unknown) => {
        // Already gone is the state we wanted; anything else is real.
        if ((error as { code?: string } | undefined)?.code !== "ENOENT") throw error;
      });
    });
  };
  try {
    await attempt();
    return;
  } catch (error) {
    if (!isPermissionError(error) || isVolatileFallbackPath(state.filePath)) throw error;
    state.filePath = relocateOrRethrow(fallback, error);
  }
  await attempt();
}

/*
 * 권한 오류 폴백 (1.8.0 S3a, DESIGN F2 · 결정 7).
 *
 * 예전에는 `localFallbackPath(...)` = `<process.cwd()>/.connect-code/…` 로 물러났다. cwd 는 작업공간이 아닐 수도 있고(VS Code 는
 * 확장 호스트의 cwd 를 정하지 않는다), 작업공간이라면 앱이 저장소 안에 쓰는 숨은 지점이었다 — 시험 전체가 이 저장소의
 * `.connect-code/undo/blobs` 에 파일을 남긴 것이 그 길이다(A1 보고 남은 위험 1). 그리고 그 위치를 **먼저 읽는** 기본값
 * (`existsSync(local) ? local : home`)이 붙어 있어서, 저장소가 심어 둔 `trust.json` 이 신뢰 규칙으로 읽혔다(F3).
 *
 * 이제 물러날 곳은 OS 임시 폴더의 **휘발성 데이터 루트**(`WorkspaceDataPaths.volatileUserDataRoot`) 하나다. 작업공간 · cwd 로는
 * 절대 가지 않는다. 데이터 루트 아래 경로는 같은 상대 위치로 비춘다(`<data>/workspaces/<n>/goals.json` →
 * `<volatile>/workspaces/<n>/goals.json` — `prepareWorkspaceData` 의 휘발성 폴더와 같은 자리). 데이터 루트 밖의 명시 경로는
 * `<volatile>/external/<디렉터리 해시>/<파일 이름>` 이다(경로 원문을 이름에 싣지 않는다). 이미 휘발성 폴더 안에서 실패했거나
 * 임시 폴더가 상대 경로이면 물러나지 않고 원래 오류를 그대로 던진다(= 저장하지 않음).
 *
 * 경고: 물러날 때마다가 아니라 **store 이름별로 프로세스당 한 번** 기록한다(`volatileFallbackNotices` / `onVolatileFallback`).
 * 호스트가 그것을 읽어 사용자에게 알린다. 이 모듈은 로그를 쓰지 않는다 — 경로는 계정명을 담으므로 알림에도 싣지 않는다.
 */

/** store 쓰기가 휘발성 폴더로 물러났다는 알림. 경로는 싣지 않는다. */
export interface VolatileFallbackNotice {
  code: "volatile-fallback";
  /** store 이름(파일 · 폴더 이름, 예 `goals.json`, `undo`). */
  store: string;
  /** 처음 물러난 시각(ISO). */
  at: string;
}

const volatileFallbackRecords = new Map<string, VolatileFallbackNotice>();
const volatileFallbackListeners = new Set<(notice: VolatileFallbackNotice) => void>();

function isSameOrInsidePath(child: string, parent: string): boolean {
  const rel = path.relative(parent, child);
  if (rel === "") return true;
  if (path.isAbsolute(rel)) return false;
  return rel !== ".." && !rel.startsWith(`..${path.sep}`) && !rel.startsWith("../");
}

function recordVolatileFallback(store: string): void {
  if (volatileFallbackRecords.has(store)) return;
  const notice: VolatileFallbackNotice = { code: "volatile-fallback", store, at: new Date().toISOString() };
  volatileFallbackRecords.set(store, notice);
  for (const listener of [...volatileFallbackListeners]) {
    try {
      listener(notice);
    } catch {
      // 알림을 받는 쪽의 실패가 저장을 막지 않는다.
    }
  }
}

/** 이 프로세스에서 휘발성 폴더로 물러난 store 들(store 이름별 첫 기록). 호스트 · doctor 가 읽는다. */
export function volatileFallbackNotices(): VolatileFallbackNotice[] {
  return [...volatileFallbackRecords.values()];
}

/** store 가 처음 휘발성 폴더로 물러날 때(store 이름별 한 번) 불린다. 돌려준 함수로 구독을 끊는다. */
export function onVolatileFallback(listener: (notice: VolatileFallbackNotice) => void): () => void {
  volatileFallbackListeners.add(listener);
  return () => {
    volatileFallbackListeners.delete(listener);
  };
}

/** 시험 전용 — 기록과 구독을 비운다. */
export function resetVolatileFallbackNotices(): void {
  volatileFallbackRecords.clear();
  volatileFallbackListeners.clear();
}

/** 휘발성 폴더로 물러날 수 없다 — 이미 그 안이거나, 임시 폴더를 쓸 수 없다. 호출자는 원래 오류를 던진다. */
export class VolatileFallbackUnavailableError extends Error {
  constructor(readonly reason: "already-volatile" | "volatile-unavailable") {
    super(`volatile fallback unavailable: ${reason}`);
    this.name = "VolatileFallbackUnavailableError";
  }
}

function volatileRootOrThrow(): string {
  /*
   * cwd 와 비교하지 않는다: VS Code · CLI 의 cwd 가 홈이면 OS 임시 폴더(`%LOCALAPPDATA%\Temp`)가 늘 그 "안" 이라, 비교하면 폴백이
   * 통째로 꺼진다. 막아야 하는 것은 작업공간의 `.connect-code` 로 되돌아가는 것이고, 휘발성 루트는 이름이 고정된 OS 임시 폴더 아래다.
   */
  try {
    return path.resolve(volatileUserDataRoot());
  } catch {
    throw new VolatileFallbackUnavailableError("volatile-unavailable");
  }
}

/** 이 경로가 휘발성 데이터 루트 안인가(물러난 뒤의 경로인가). 임시 폴더를 모르면 false. */
export function isVolatileFallbackPath(target: string): boolean {
  try {
    return isSameOrInsidePath(path.resolve(target), path.resolve(volatileUserDataRoot()));
  } catch {
    return false;
  }
}

/**
 * 휘발성 데이터 루트 아래의 고정 위치(`<volatile>/<segments…>`) — 전역 store(lease 사이드카 등)용. 경고 상태를 기록한다.
 * 물러날 수 없으면 `VolatileFallbackUnavailableError`.
 */
export function volatileFallbackAt(store: string, ...segments: string[]): string {
  const target = path.join(volatileRootOrThrow(), ...segments);
  recordVolatileFallback(store);
  return target;
}

/**
 * `primaryPath`(파일 또는 store 폴더) 대신 쓸 휘발성 경로. 데이터 루트 아래면 같은 상대 위치, 밖이면
 * `<volatile>/external/<부모 디렉터리 해시 16자>/<이름>`. 경고 상태를 기록한다. 이미 휘발성 폴더 안이거나 물러날 수 없으면
 * `VolatileFallbackUnavailableError`.
 */
export function volatileFallbackFor(primaryPath: string, store: string = path.basename(primaryPath)): string {
  const target = volatileFallbackPathFor(primaryPath);
  recordVolatileFallback(store);
  return target;
}

/**
 * `volatileFallbackFor` 의 순수 계산판 — 경고 상태를 남기지 않는다. 이전 프로세스가 물러나 저장한 사본이 있는지 **읽기만** 할 때
 * 쓴다(`Session` 기본 경로). 물러날 수 없으면 `VolatileFallbackUnavailableError`.
 */
export function volatileFallbackPathFor(primaryPath: string): string {
  const primary = path.resolve(primaryPath);
  const volatileRoot = volatileRootOrThrow();
  if (isSameOrInsidePath(primary, volatileRoot)) throw new VolatileFallbackUnavailableError("already-volatile");
  let dataRoot: string | undefined;
  try {
    dataRoot = path.resolve(userDataRoot());
  } catch {
    dataRoot = undefined;
  }
  let target: string;
  if (dataRoot !== undefined && primary !== dataRoot && isSameOrInsidePath(primary, dataRoot)) {
    target = path.join(volatileRoot, path.relative(dataRoot, primary));
  } else {
    const parent = path.dirname(primary);
    const digest = createHash("sha256").update(process.platform === "win32" ? parent.toLowerCase() : parent).digest("hex").slice(0, 16);
    target = path.join(volatileRoot, "external", digest, path.basename(primary));
  }
  return target;
}

/**
 * store 가 직접 잡은 권한 오류의 폴백 — `primaryPath` 의 휘발성 자리를 돌려주거나, 물러날 수 없으면(이미 휘발성 · 임시 폴더 불가)
 * **`cause` 를 그대로 던진다**. 작업공간 · cwd 로는 가지 않는다.
 */
export function volatileFallbackOrThrow(primaryPath: string, cause: unknown, store?: string): string {
  if (isVolatileFallbackPath(primaryPath)) throw cause;
  return relocateOrRethrow(() => volatileFallbackFor(primaryPath, store), cause);
}

/** 물러날 경로를 구하되, 구할 수 없으면 **원래 오류**를 던진다(저장하지 않음 — 작업공간으로는 가지 않는다). */
function relocateOrRethrow(fallback: () => string, cause: unknown): string {
  try {
    return fallback();
  } catch {
    throw cause;
  }
}

export async function writeJsonAtomicWithFallback<T>(
  state: { filePath: string },
  value: T,
  fallback: () => string,
): Promise<void> {
  try {
    await mkdir(path.dirname(state.filePath), { recursive: true });
    await writeJsonAtomic(state.filePath, value);
  } catch (error) {
    if (isVolatileFallbackPath(state.filePath)) throw error;
    /*
     * Relocate only when the *location* is unusable.
     *
     * This used to relocate on any permission-looking error, which on Windows includes a file
     * momentarily held open by a reader — a condition that says nothing about the directory. In
     * both reproduced failures the directory was writable, so the old rule would have moved a
     * store because one write lost a race. Ask the directory instead of guessing from the error.
     */
    if (await directoryIsWritable(path.dirname(state.filePath))) throw error;
    state.filePath = relocateOrRethrow(fallback, error);
    await mkdir(path.dirname(state.filePath), { recursive: true });
    await writeJsonAtomic(state.filePath, value);
  }
}

/**
 * Lock + atomic-write-with-fallback in one step, where the LOCK PATH itself participates in the
 * fallback (M-02). If the primary directory is read-only, acquiring its `.lock` throws a permission
 * error (acquireFileLock now surfaces those immediately); we then switch to the fallback path and
 * lock+write there. The previous pattern held the lock OUTSIDE the write's try/catch, so a
 * lock-acquisition EACCES bypassed the write-time fallback entirely. Mutates state.filePath to the
 * path actually written.
 */
export async function lockedWriteJsonWithFallback<T>(
  state: { filePath: string },
  value: T,
  fallback: () => string,
): Promise<void> {
  try {
    await withFileLock(`${state.filePath}.lock`, async () => {
      await writeJsonAtomicWithFallback(state, value, fallback);
    });
    return;
  } catch (error) {
    if (!isPermissionError(error) || isVolatileFallbackPath(state.filePath)) throw error;
    // Primary lock path was not writable — redirect to the fallback path and lock+write there.
    state.filePath = relocateOrRethrow(fallback, error);
  }
  await mkdir(path.dirname(state.filePath), { recursive: true });
  await withFileLock(`${state.filePath}.lock`, async () => {
    await writeJsonAtomic(state.filePath, value);
  });
}

/**
 * Run a read-modify-write under the file lock, with lock-path fallback (A-H03). `fn` receives the
 * current `state.filePath` and returns the value to persist. If acquiring the primary `.lock`
 * fails with a permission error (read-only dir), the operation is retried under the fallback path.
 * Mutates `state.filePath` to the path actually written. Used by stores whose mutations are
 * read-modify-write (e.g. ParallelAgentTaskStore) rather than blind overwrites.
 */
// IMPORTANT: `fn` must NOT call lockedMutateJsonWithFallback (or any withFileLock) on the same
// filePath — doing so would cause a deadlock because the outer lock is already held.
export async function lockedMutateJsonWithFallback<T>(
  state: { filePath: string },
  fn: () => Promise<T>,
  fallback: () => string,
): Promise<T> {
  try {
    return await withFileLock(`${state.filePath}.lock`, async () => {
      const value = await fn();
      await writeJsonAtomicWithFallback(state, value, fallback);
      return value;
    });
  } catch (error) {
    if (!isPermissionError(error) || isVolatileFallbackPath(state.filePath)) throw error;
    state.filePath = relocateOrRethrow(fallback, error);
  }
  await mkdir(path.dirname(state.filePath), { recursive: true });
  return await withFileLock(`${state.filePath}.lock`, async () => {
    const value = await fn();
    await writeJsonAtomic(state.filePath, value);
    return value;
  });
}

import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { lockedDeleteWithFallback, lockedMutateJsonWithFallback, volatileFallbackAt } from "./AtomicFile.js";
import type { LeaseAcquireResult, RunLease } from "./SessionMutationCoordinator.js";
import { isLeaseActive } from "./SessionMutationCoordinator.js";

/**
 * Plan 122 §5.2 (RC-14): the foreground run lease lives in its own sidecar file
 * (`<session>.run-lease.json`) with its own lock, completely separate from the session content
 * record. This is deliberate: the Plan 121 lease helpers in `SessionMutationCoordinator` bump the
 * session content `revision` on every acquire/renew/release, which would let a pure heartbeat
 * invalidate a concurrent semantic-compaction CAS (`commitSessionPatch`'s `expectedRevision`
 * check). Keeping owner/expiry/heartbeat in a distinct file means lease renewal never touches the
 * revision that compaction gates on. The sidecar carries `heartbeatAt` for observability; the CAS
 * lives entirely in the last-writer-wins lease body under the sidecar's own `.lock`.
 */
export interface SidecarLease extends RunLease {
  /** Last time the owner renewed; distinct from `expiresAt` (renewal advances both). */
  heartbeatAt: string;
}

/** `<session>.run-lease.json` — adjacent to the session file, never the session file itself. */
export function sidecarLeasePath(sessionFilePath: string): string {
  return `${sessionFilePath}.run-lease.json`;
}

/** Plan 123 F-08: the fallback lease (used when the primary session directory's lock is not
 * writable) must stay keyed to the session it belongs to. A fixed `latest.run-lease.json` name
 * merged every session that fell back on the same host into one lease, producing false busy /
 * cross-session ownership races. Keying by a digest of the primary sidecar path keeps different
 * sessions' fallback leases separate while never leaking the raw path into the filename. */
export function fallbackSidecarPath(sidecarPath: string): string {
  const digest = createHash("sha256").update(sidecarPath).digest("hex").slice(0, 16);
  // 1.8.0 S3a (F2): 예전에는 `<cwd>/.connect-code/sessions/` 였다(이 저장소에 lease 파일이 수십 개 쌓였다). 이제 OS 임시 폴더의
  // 휘발성 데이터 루트 아래다 — 작업공간 · cwd 로는 가지 않는다. 물러날 수 없으면 `VolatileFallbackUnavailableError`(호출자가 원래 오류를 던진다).
  return volatileFallbackAt("sessions", "sessions", `${digest}.run-lease.json`);
}

/** Tolerant read: a missing/corrupt sidecar means "no lease held" rather than an error, so a
 * first acquisition on a session that never held a lease succeeds cleanly. */
async function readSidecar(filePath: string): Promise<SidecarLease | undefined> {
  try {
    const raw = await readFile(filePath, "utf8");
    const parsed = JSON.parse(raw) as Partial<SidecarLease>;
    if (!parsed || typeof parsed.ownerDigest !== "string" || typeof parsed.expiresAt !== "string") {
      return undefined;
    }
    return { ownerDigest: parsed.ownerDigest, expiresAt: parsed.expiresAt, heartbeatAt: parsed.heartbeatAt ?? parsed.expiresAt };
  } catch {
    return undefined;
  }
}

/**
 * Acquire the session's foreground-run lease under CAS in the sidecar file. Succeeds when there is
 * no active lease or the caller already owns it (re-entrant renew-as-acquire); returns `busy` with
 * the current lease when a different, still-active owner holds it. Expired leases are freely
 * reclaimed (crash recovery via TTL).
 */
export async function acquireSidecarLease(
  sidecarPath: string,
  ownerDigest: string,
  ttlMs: number,
): Promise<LeaseAcquireResult> {
  const state = { filePath: sidecarPath };
  let outcome: LeaseAcquireResult | undefined;
  await lockedMutateJsonWithFallback(
    state,
    async () => {
      const current = await readSidecar(state.filePath);
      if (isLeaseActive(current) && current!.ownerDigest !== ownerDigest) {
        outcome = { outcome: "busy", lease: current! };
        return current;
      }
      const now = new Date();
      const lease: SidecarLease = {
        ownerDigest,
        expiresAt: new Date(now.getTime() + ttlMs).toISOString(),
        heartbeatAt: now.toISOString(),
      };
      outcome = { outcome: "acquired", lease };
      return lease;
    },
    () => fallbackSidecarPath(sidecarPath),
  );
  return outcome ?? { outcome: "busy", lease: { ownerDigest: "unknown", expiresAt: new Date().toISOString() } };
}

/** Extend an already-held lease's expiry and heartbeat. Returns false if the lease was reassigned to a
 * different owner (or removed) in the meantime — the caller must treat that as lease loss. A lease that
 * merely EXPIRED while still carrying our digest is renewed (QA1029 CLI-BUG-012, see below). */
export async function renewSidecarLease(
  sidecarPath: string,
  ownerDigest: string,
  ttlMs: number,
): Promise<boolean> {
  const state = { filePath: sidecarPath };
  let renewed = false;
  try {
    await lockedMutateJsonWithFallback(
      state,
      async () => {
        const current = await readSidecar(state.filePath);
        /*
         * 만료됐어도 아직 우리 digest 면 갱신한다 (QA1029 CLI-BUG-012 · VSCODE-BUG-002).
         *
         * 예전에는 "만료된 lease 는 주인에게도 잃은 것" 이었다. 그런데 TTL 의 목적은 **죽은** 호스트의 자리를 비우는
         * 것이고, 살아 있는 호스트가 부하로 늦게 갱신한 것까지 잃음으로 판정할 이유가 없다. 실측: 부하가 걸린 기계에서
         * 이벤트 루프가 40~70 초 멈췄고(스텁 재현 09:07:35→09:08:17, 사이 이벤트 0), 다른 소유자가 하나도 없는데
         * `renew-false` 로 실행이 끊겼다(QA 3/4, plan-execute 는 그것을 user_cancelled 로 보고).
         *
         * 두 프로세스 보호는 그대로다. 다른 호스트는 만료를 보면 같은 잠금 아래에서 **자기 digest 를 써서** 가져간다
         * (`acquireSidecarLease`). 그러면 여기서 digest 가 달라 false 다. 가져갔다가 놓았으면 파일이 없어 false 다.
         * 파일에 우리 digest 가 그대로 있다는 것은 그 사이에 아무도 이 세션을 몰지 않았다는 증거다.
         */
        if (!current || current.ownerDigest !== ownerDigest) {
          /*
           * 기본 자리에서 권한 오류가 나 대체 경로로 옮겨 왔는데 거기에 lease 가 없으면, 그것은 "다른 주인" 의 증거가
           * 아니라 이번 갱신이 엉뚱한 파일을 읽은 것이다(Windows 에서 rename 공유 위반이 EPERM 으로 온다). false 로
           * 답하면 곧바로 잃음이 된다 — 오류로 던져 `renew-errors`(연속 2 회) 쪽 판정을 받게 하고, 다음 박동이
           * 기본 자리를 다시 읽는다. 아무 것도 쓰지 않는다.
           */
          if (!current && state.filePath !== sidecarPath) throw new Error("run lease not found at the fallback path — renew could not read the primary lease file");
          // 기본 자리에 파일이 없으면 잃음이 맞다. 그런데 `undefined` 를 돌려주면 잠금 도우미가 그것을 쓰려다 TypeError 로
          // 던졌고, 그래서 이 판정이 `renew-errors`(경로 없는 원문 오류) 로 둔갑했다. 쓰지 않고 빠져나와 false 로 답한다.
          if (!current) throw LEASE_GONE;
          return current;
        }
        renewed = true;
        const now = new Date();
        const lease: SidecarLease = {
          ownerDigest,
          expiresAt: new Date(now.getTime() + ttlMs).toISOString(),
          heartbeatAt: now.toISOString(),
        };
        return lease;
      },
      () => fallbackSidecarPath(sidecarPath),
    );
  } catch (error) {
    if (error === LEASE_GONE) return false;
    throw error;
  }
  return renewed;
}

/** 갱신 중 기본 lease 파일이 없음을 알리는 내부 표식 — 쓰기 없이 잠금을 빠져나오는 데만 쓴다. */
const LEASE_GONE = new Error("run lease file is gone");

/**
 * Best-effort release: removes the lease only if still owned by `ownerDigest` (never steals a lease
 * a different owner has since acquired).
 *
 * The file goes away rather than being emptied (9회차 R9-2). Emptying left one 127-byte sidecar per
 * session forever — 190 of them against 1 real session in this repo by 2026-08-23 — and every one of
 * them sat in the sessions directory, which is also where `listSessionsInDir` looks. That is how a
 * lease file became the thing that crashed `sessions list`.
 *
 * Deleting is only safe **inside the lock**, which is why this uses `lockedDeleteWithFallback`
 * rather than unlinking after a release. Unlock-then-unlink has a window: A releases, B acquires,
 * A's late unlink removes B's lease, and the next reader sees "no lease" while B believes it holds
 * one — two hosts driving one session. Acquire and renew take this same lock, so deciding and
 * deleting under it means no one can slip in between.
 *
 * A missing sidecar reads as "no lease held" (`readSidecar` catches ENOENT), so every caller sees
 * exactly what an emptied file used to mean.
 */
export async function releaseSidecarLease(sidecarPath: string, ownerDigest: string): Promise<void> {
  const state = { filePath: sidecarPath };
  await lockedDeleteWithFallback(
    state,
    async () => {
      const current = await readSidecar(state.filePath);
      return current?.ownerDigest === ownerDigest;
    },
    () => fallbackSidecarPath(sidecarPath),
  );
}

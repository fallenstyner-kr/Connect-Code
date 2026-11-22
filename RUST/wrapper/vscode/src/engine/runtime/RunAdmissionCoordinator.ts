import { createHash } from "node:crypto";
import { readFileSync, unlinkSync } from "node:fs";
import { acquireSidecarLease, releaseSidecarLease, renewSidecarLease, sidecarLeasePath } from "./RunLeaseSidecar.js";

/** Default lease TTL and heartbeat cadence. TTL must comfortably exceed the heartbeat interval so a
 * single missed renew (GC pause, brief event-loop stall) does not drop a live lease; a crashed host
 * loses its lease one TTL after its last heartbeat. */
/**
 * 크래시한 호스트의 자리는 이 시간이 지나면 저절로 비워진다.
 *
 * `export` 인 이유는 사용자에게 **이 숫자를 말해 주기 위해서다** — QA 보고서 v45 BUG-005.
 * 강제 종료된 실행 뒤 재시도하면 "먼저 끝나기를 기다리라" 는 안내가 나왔는데, 그 실행은
 * 죽었으므로 끝나지 않는다. 기다릴 시간을 말할 수 있으려면 문구 쪽이 이 값을 알아야 한다.
 */
export const DEFAULT_TTL_MS = 30_000;
const DEFAULT_HEARTBEAT_MS = 10_000;

export type RunAdmissionOutcome = "acquired" | "busy";

/** Plan 123 F-03: thrown reason is never surfaced as raw text so callers can branch on it instead of
 * string-matching. `renew-false` means a different host provably holds the lease now (TTL expiry or
 * a reassigned owner) — definite loss. `renew-errors` means the heartbeat could not confirm renewal
 * several times in a row (I/O failure, disk full) — we cannot prove we still hold it, so it is also
 * treated as loss rather than optimistically continuing to run unguarded. */
export type LeaseLostReason = "renew-false" | "renew-errors";

/** Plan 123 F-03: a heartbeat that could not confirm the lease is still ours. Previously the
 * heartbeat interval swallowed both a `renew() === false` result and thrown errors, so a host whose
 * lease had already been reclaimed by another process (after a TTL-exceeding event-loop stall,
 * suspend/resume, or a transient I/O failure) kept driving the run with no signal to stop — the other
 * host could acquire the same lease and run concurrently. */
export class LeaseLostError extends Error {
  readonly reason: LeaseLostReason;
  constructor(reason: LeaseLostReason, message: string) {
    super(message);
    this.name = "LeaseLostError";
    this.reason = reason;
  }
}

/**
 * QA1029 CLI-BUG-012: 실행이 lease 를 잃어 끊겼는지 — 호스트가 `controller.abort(leaseLostError)` 로 사유를 실어 보낸
 * 경우다. 예전에는 사유 없이 abort 했고, plan-execute 는 모든 abort 를 "stopped by user (user_cancelled)" 로 적었다
 * (사용자는 아무것도 하지 않았다). 이름으로도 판정하는 이유: 번들 경계를 넘으면 `instanceof` 가 다른 클래스를 볼 수 있다.
 */
export function leaseLostFromSignal(signal: AbortSignal | undefined): LeaseLostError | undefined {
  const reason: unknown = signal?.aborted ? signal.reason : undefined;
  if (reason instanceof LeaseLostError) return reason;
  if (reason instanceof Error && reason.name === "LeaseLostError") return reason as LeaseLostError;
  // 데스크톱(`DesktopSessionLease`)은 코드만 단 Error(`SESSION_LEASE_LOST`)로 끊는다 — 같은 사건이다(독립 검토 LOW). 그쪽은 원래
  // 사유(renew-false/renew-errors)를 싣지 않으므로 갱신 실패로 적고, 할 일은 같은 문장으로 말한다.
  if (reason instanceof Error && (reason as { code?: unknown }).code === "SESSION_LEASE_LOST") {
    return new LeaseLostError("renew-false", "the desktop app could not keep this session's run lease (SESSION_LEASE_LOST) — another CONNECT-Code process may be driving it; stop the other run, then resume this one");
  }
  return undefined;
}

/** QA1029 CLI-BUG-012: lease 를 잃어 멈춘 계획 · 단계의 문장. user_cancelled 와 섞이지 않게 고유 코드(`lease_lost`)를 단다. */
export function leaseLostPauseMessage(subject: "Plan" | "Phase" | "Goal", error: LeaseLostError): string {
  return `${subject} paused: this run lost its session run lease (lease_lost, ${error.reason}) — you did not cancel it. ${error.message}.`;
}

/**
 * Plan 122 §5.2 (RC-03): the foreground-run admission gate shared by the VSIX and CLI hosts. A host
 * calls `acquire()` when it knows the session file path and is about to drive a foreground run (chat
 * prompt loop or Autopilot pipeline); the coordinator takes the session's sidecar lease
 * (`<session>.run-lease.json`, RC-14-separated from session content), then renews it on a background
 * interval so the lease stays live through tool execution, permission/question waits, and verifier
 * runs without threading a renew() call through each. `release()` in the host's `finally` stops the
 * heartbeat and clears the lease; a crashed host is recovered by TTL expiry. The owner digest is
 * `sha256(hostInstanceId:driveId)` — no raw pid/path is persisted, and a different host process (a
 * second CLI, or CLI + VSIX on the same session) gets a different owner and is told `busy`.
 *
 * Plan 123 F-03: pass `onLeaseLost` to be notified the moment a renew provably fails (or fails
 * `maxConsecutiveRenewErrors` times in a row) so the caller can abort the drive instead of continuing
 * to run without a lease. The heartbeat stops itself on first loss so it cannot keep firing forever.
 */
export class RunAdmissionCoordinator {
  private readonly sidecarPath: string;
  private readonly ownerDigest: string;
  private heartbeat: ReturnType<typeof setInterval> | undefined;
  private renewInFlight = false;
  private consecutiveRenewErrors = 0;
  private leaseLost: LeaseLostError | undefined;
  /** Plan 123 (review fix): set the instant {@link release} is called so a renew that was already
   * in flight (awaiting the sidecar lock when release cleared it) cannot resolve `false` afterwards
   * and fire `onLeaseLost` — which, in a long-lived host, would abort the NEXT drive that reuses the
   * same callback wiring. Once stopped, this coordinator never declares lease loss again. */
  private stopped = false;

  constructor(
    sessionFilePath: string,
    hostInstanceId: string,
    driveId: string,
    private readonly ttlMs: number = DEFAULT_TTL_MS,
    private readonly heartbeatMs: number = DEFAULT_HEARTBEAT_MS,
    private readonly onLeaseLost?: (error: LeaseLostError) => void,
    private readonly maxConsecutiveRenewErrors: number = 2,
  ) {
    this.sidecarPath = sidecarLeasePath(sessionFilePath);
    this.ownerDigest = createHash("sha256").update(`${hostInstanceId}:${driveId}`).digest("hex").slice(0, 16);
  }

  /** Attempt to become the session's single foreground drive. On `acquired`, a heartbeat interval is
   * started; on `busy`, a different active owner holds the lease and the caller must not run. */
  async acquire(): Promise<RunAdmissionOutcome> {
    const result = await acquireSidecarLease(this.sidecarPath, this.ownerDigest, this.ttlMs);
    if (result.outcome === "acquired") {
      this.consecutiveRenewErrors = 0;
      this.leaseLost = undefined;
      this.startHeartbeat();
    }
    return result.outcome;
  }

  private startHeartbeat(): void {
    if (this.heartbeat) return;
    this.heartbeat = setInterval(() => {
      if (this.renewInFlight || this.stopped || this.leaseLost) return;
      this.renewInFlight = true;
      void renewSidecarLease(this.sidecarPath, this.ownerDigest, this.ttlMs).then(
        (renewed) => {
          if (renewed) { this.consecutiveRenewErrors = 0; return; }
          // QA1029 CLI-BUG-012: 늦은 갱신은 이제 성공한다(RunLeaseSidecar) — false 는 다른 프로세스가 가져갔거나 lease 파일이
          // 지워졌다는 뜻뿐이다. 사용자가 할 일(다른 실행을 끝내고 재개)을 함께 말한다.
          this.declareLeaseLost("renew-false", "another CONNECT-Code process (a CLI run, a VS Code window or the desktop app) took over this session's run lease, or the lease file was removed — stop the other run, then resume this one");
        },
        (error: unknown) => {
          this.consecutiveRenewErrors += 1;
          if (this.consecutiveRenewErrors < this.maxConsecutiveRenewErrors) return;
          const message = error instanceof Error ? error.message : String(error);
          this.declareLeaseLost("renew-errors", `lease renew failed ${this.consecutiveRenewErrors} times in a row: ${message}`);
        },
      ).finally(() => { this.renewInFlight = false; });
    }, this.heartbeatMs);
    // Never let the heartbeat timer keep the process alive on its own (CLI exit, host dispose).
    (this.heartbeat as unknown as { unref?: () => void }).unref?.();
  }

  private declareLeaseLost(reason: LeaseLostReason, message: string): void {
    if (this.stopped) return; // released — a late in-flight renew result must not fire the callback
    if (this.leaseLost) return; // already reported once — do not re-fire on every subsequent tick
    if (this.heartbeat) {
      clearInterval(this.heartbeat);
      this.heartbeat = undefined;
    }
    this.leaseLost = new LeaseLostError(reason, message);
    this.onLeaseLost?.(this.leaseLost);
  }

  /** True once a `LeaseLostError` has been declared for this drive (heartbeat is stopped). */
  get isLeaseLost(): boolean {
    return this.leaseLost !== undefined;
  }

  /**
   * 기다릴 수 없는 종료용 동기 해제 — 4차 QA (2차 Ctrl+C 즉사 뒤 lease 가 30초 남아 "이미 실행이 진행 중").
   *
   * 둘째 Ctrl+C 는 비동기 `release()` 를 기다리지 않고 프로세스를 끝낸다. 그때 lease 파일이 남으면 다음 실행이 TTL(30초)까지 거절당한다. lease 에는 소유 pid 가
   * 없다(소유자는 `sha256(호스트:드라이브)` 요약뿐 — 위 머리말) 그래서 죽은 소유자를 **밖에서** 알아낼 방법이 없고, 소유자 자신이 죽기 직전에 지우는 길만 안전하다.
   * 파일의 소유자 요약이 이 코디네이터의 것일 때만 지운다(남의 lease 는 건드리지 않는다). 잠금은 잡지 않는다 — 곧 프로세스가 끝나고, 읽기 · 지우기 실패는 삼킨다.
   */
  releaseSyncBestEffort(): void {
    this.stopped = true;
    if (this.heartbeat) {
      clearInterval(this.heartbeat);
      this.heartbeat = undefined;
    }
    if (this.leaseLost) return;
    // 기본 위치만 본다 — 휘발성 폴백 위치를 계산하면 "휘발성 저장" 경고 상태가 기록되는 부작용이 있다(`AtomicFile.volatileFallbackAt`).
    try {
      const parsed = JSON.parse(readFileSync(this.sidecarPath, "utf8")) as { ownerDigest?: unknown };
      if (parsed.ownerDigest === this.ownerDigest) unlinkSync(this.sidecarPath);
    } catch {
      // 없거나 읽을 수 없으면 지울 것이 없다.
    }
  }

  /** Stop heartbeating and release the lease if still owned. Safe to call more than once. Skips the
   * release call once the lease is already known lost — another host may already own it, and issuing
   * a release keyed to our own digest is a harmless no-op there, but skipping avoids a pointless I/O
   * on the abort path. */
  async release(): Promise<void> {
    // Mark stopped BEFORE clearing the timer so a renew already in flight (awaiting the lock) that
    // resolves after this release cannot declare lease loss on an owner that is deliberately leaving.
    this.stopped = true;
    if (this.heartbeat) {
      clearInterval(this.heartbeat);
      this.heartbeat = undefined;
    }
    if (this.leaseLost) return;
    await releaseSidecarLease(this.sidecarPath, this.ownerDigest);
  }
}

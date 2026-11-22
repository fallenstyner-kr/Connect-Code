import { mkdir, readFile, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 56 §6 — long rate-limit wait state. When a rate-limit wait is too long for an inline retry it
 * is recorded here as `waiting_rate_limit` with a wait-until timestamp; `resume` clears it once the
 * window has elapsed (resume-within-budget), and `cancel` clears it unconditionally. This realizes the
 * wait/resume state machine deterministically without daemonizing the request loop.
 */
export interface RateLimitWaitState {
  waitingUntil: string;
  reason: string;
}

export class RateLimitWaitStore {
  constructor(private workspaceRoot: string) {}

  private file(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더의 `omc/`(`prepareWorkspaceData` 전이면 기본 이름 폴더).
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "rate-limit-wait.json");
  }

  async get(): Promise<RateLimitWaitState | undefined> {
    const f = this.file();
    if (!existsSync(f)) return undefined;
    try {
      return JSON.parse(await readFile(f, "utf8")) as RateLimitWaitState;
    } catch {
      return undefined;
    }
  }

  async record(waitMs: number, reason: string, now = new Date()): Promise<RateLimitWaitState> {
    const state: RateLimitWaitState = { waitingUntil: new Date(now.getTime() + Math.max(0, waitMs)).toISOString(), reason };
    await withFileLock(`${this.file()}.lock`, async () => {
      await mkdir(path.dirname(this.file()), { recursive: true });
      await writeJsonAtomic(this.file(), state);
    });
    return state;
  }

  /** True when there is no active wait or the wait window has elapsed. */
  async isReady(now = new Date()): Promise<boolean> {
    const state = await this.get();
    return !state || now.getTime() >= new Date(state.waitingUntil).getTime();
  }

  async clear(): Promise<void> {
    const f = this.file();
    await withFileLock(`${f}.lock`, async () => {
      if (existsSync(f)) await rm(f).catch(() => undefined);
    });
  }
}

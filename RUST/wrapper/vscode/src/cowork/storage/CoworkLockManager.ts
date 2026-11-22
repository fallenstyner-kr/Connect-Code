/**
 * Cowork Storage — Project Lock Manager
 *
 * Advisory lock with TTL + renewal. Stale locks (dead process + TTL expired)
 * are recovered. No vscode/electron/DOM imports.
 * Reference: GUI_Plan/07 §10; GUI_Plan/21 §9
 */

import { readFile, unlink } from "node:fs/promises";
import * as path from "node:path";
import { writeJsonAtomic } from "../../engine/runtime/AtomicFile.js";
import type { LockRecord } from "../contracts/project.js";
import { DEFAULT_LOCK_TTL_MS, LOCK_RENEW_INTERVAL_MS, isLockStale } from "../contracts/project.js";
import { sanitizeCoworkId } from "./pathSafety.js";

export interface AcquireLockOptions {
  processId: number;
  instanceId: string;
  ttlMs?: number;
}

export interface ProjectLockHandle {
  record: LockRecord;
  renew(): Promise<void>;
  release(): Promise<void>;
}

export class CoworkLockManager {
  constructor(private readonly locksDir: string) {}

  private lockPath(projectId: string): string {
    return path.join(this.locksDir, `${sanitizeCoworkId(projectId, "projectId")}.json`);
  }

  /**
   * Try to acquire the advisory lock. Returns a handle on success, or undefined
   * if a live (non-stale) lock is held by another instance.
   */
  async tryAcquire(projectId: string, opts: AcquireLockOptions): Promise<ProjectLockHandle | undefined> {
    const lockFile = this.lockPath(projectId);
    const now = new Date();
    const ttlMs = opts.ttlMs ?? DEFAULT_LOCK_TTL_MS;

    const existing = await this.readLock(projectId);
    if (existing) {
      const sameOwner = existing.instanceId === opts.instanceId && existing.processId === opts.processId;
      if (!sameOwner && !isLockStale(existing, now)) {
        return undefined; // Live lock held by someone else.
      }
      // Stale or same-owner: safe to (re)acquire.
    }

    const record: LockRecord = {
      projectId,
      processId: opts.processId,
      instanceId: opts.instanceId,
      createdAt: now.toISOString(),
      renewedAt: now.toISOString(),
      ttlMs,
    };
    await writeJsonAtomic(lockFile, record);

    const handle: ProjectLockHandle = {
      record,
      renew: async () => {
        const current = await this.readLock(projectId);
        if (!current || current.instanceId !== opts.instanceId) {
          throw new Error("Lock lost: cannot renew");
        }
        current.renewedAt = new Date().toISOString();
        await writeJsonAtomic(lockFile, current);
        handle.record = current;
      },
      release: async () => {
        const current = await this.readLock(projectId);
        if (current && current.instanceId === opts.instanceId) {
          await unlink(lockFile).catch(() => undefined);
        }
      },
    };
    return handle;
  }

  /** Force-recover a stale lock. Returns true if a stale lock was removed. */
  async recoverStale(projectId: string): Promise<boolean> {
    const existing = await this.readLock(projectId);
    if (existing && isLockStale(existing, new Date())) {
      await unlink(this.lockPath(projectId)).catch(() => undefined);
      return true;
    }
    return false;
  }

  /** Read the current lock without modifying it. */
  async peek(projectId: string): Promise<LockRecord | undefined> {
    return this.readLock(projectId);
  }

  get renewIntervalMs(): number {
    return LOCK_RENEW_INTERVAL_MS;
  }

  private async readLock(projectId: string): Promise<LockRecord | undefined> {
    try {
      const text = await readFile(this.lockPath(projectId), "utf8");
      return JSON.parse(text) as LockRecord;
    } catch {
      return undefined;
    }
  }
}

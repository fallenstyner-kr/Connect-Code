import { existsSync } from "node:fs";
import { mkdir, readFile } from "node:fs/promises";
import * as path from "node:path";
import type { PlanGraphCheckpoint } from "./PlanGraph.js";
import type { PlanRecord } from "./PlanStore.js";
import { isPermissionError, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { userDataRoot } from "./WorkspaceDataPaths.js";

export interface StoredPlanGraphCheckpoint extends PlanGraphCheckpoint {
  planId: string;
  sessionId: string;
  createdAt: string;
  topology?: string;
}

export class PlanGraphCheckpointer {
  constructor(private filePath = defaultCheckpointPath()) {}

  async save(plan: PlanRecord, checkpoint: PlanGraphCheckpoint, topology?: string): Promise<StoredPlanGraphCheckpoint> {
    return withFileLock(`${this.filePath}.lock`, async () => {
      const stored: StoredPlanGraphCheckpoint = {
        ...checkpoint,
        planId: plan.id,
        sessionId: plan.sessionId,
        createdAt: new Date().toISOString(),
        topology,
      };
      const checkpoints = (await this.list()).filter((item) => item.id !== stored.id);
      checkpoints.unshift(stored);
      try {
        await mkdir(path.dirname(this.filePath), { recursive: true });
        await writeJsonAtomic(this.filePath, checkpoints.slice(0, 200));
      } catch (error) {
        if (!isPermissionError(error)) throw error;
        const fallback = volatileFallbackOrThrow(this.filePath, error, "plan-graph-checkpoints.json");
        this.filePath = fallback;
        await mkdir(path.dirname(fallback), { recursive: true });
        await writeJsonAtomic(fallback, checkpoints.slice(0, 200));
      }
      return stored;
    });
  }

  async list(planId?: string): Promise<StoredPlanGraphCheckpoint[]> {
    if (!existsSync(this.filePath)) return [];
    const raw = await readFile(this.filePath, "utf8");
    let parsed: StoredPlanGraphCheckpoint[];
    try {
      parsed = JSON.parse(raw) as StoredPlanGraphCheckpoint[];
    } catch (error) {
      // Fail loudly with the path so a corrupt store can be inspected/repaired manually.
      // Silently returning [] would let save() overwrite the file and destroy recoverable data.
      throw new Error(`Failed to parse plan-graph checkpoints at ${this.filePath}: ${(error as Error).message}`);
    }
    return planId ? parsed.filter((item) => item.planId === planId) : parsed;
  }

  async latest(planId: string): Promise<StoredPlanGraphCheckpoint | undefined> {
    return (await this.list(planId))[0];
  }
}

/**
 * 전역 store — `userDataRoot()/plan-graph-checkpoints.json` (1.8.0 S3a). `<cwd>/.connect-code/…` 가 있으면 그것을 고르던
 * 갈래(F3)는 없앴다. `CONNECT_CODE_DATA_DIR` 가 없으면 예전 `~/.connect-code/…` 와 같은 경로다.
 */
function defaultCheckpointPath(): string {
  return path.join(userDataRoot(), "plan-graph-checkpoints.json");
}

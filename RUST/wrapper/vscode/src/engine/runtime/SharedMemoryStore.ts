import { mkdir, readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 55 §7 — team/workflow-scoped shared key-value store. Keys are namespaced by an arbitrary scope
 * (e.g. a team name or workflow id) so parallel workers can exchange small values without colliding.
 * Stored CONNECT-native at `.connect-code/omc/shared-memory.json`.
 */
export interface SharedMemoryValue {
  value: string;
  ts: string;
}

type SharedMemoryData = Record<string, Record<string, SharedMemoryValue>>;

export class SharedMemoryStore {
  constructor(private workspaceRoot: string) {}

  private file(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더의 `omc/`(`prepareWorkspaceData` 전이면 기본 이름 폴더).
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "shared-memory.json");
  }

  private async load(): Promise<SharedMemoryData> {
    const f = this.file();
    if (!existsSync(f)) return {};
    try {
      return JSON.parse(await readFile(f, "utf8")) as SharedMemoryData;
    } catch (error) {
      throw new Error(`Failed to parse shared memory at ${f}: ${(error as Error).message}`);
    }
  }

  private async mutate<T>(fn: (data: SharedMemoryData) => T): Promise<T> {
    return withFileLock(`${this.file()}.lock`, async () => {
      const data = await this.load();
      const result = fn(data);
      await mkdir(path.dirname(this.file()), { recursive: true });
      await writeJsonAtomic(this.file(), data);
      return result;
    });
  }

  async write(scope: string, key: string, value: string): Promise<SharedMemoryValue> {
    if (!scope.trim() || !key.trim()) throw new Error("Shared-memory scope and key must be non-empty.");
    return this.mutate((data) => {
      const bucket = (data[scope] ??= {});
      const entry: SharedMemoryValue = { value, ts: new Date().toISOString() };
      bucket[key] = entry;
      return entry;
    });
  }

  async read(scope: string, key: string): Promise<SharedMemoryValue | undefined> {
    return (await this.load())[scope]?.[key];
  }

  async list(scope: string): Promise<{ key: string; value: string }[]> {
    const bucket = (await this.load())[scope] ?? {};
    return Object.entries(bucket).map(([key, v]) => ({ key, value: v.value }));
  }

  /** Delete one key; returns true when it existed. */
  async delete(scope: string, key: string): Promise<boolean> {
    return this.mutate((data) => {
      const bucket = data[scope];
      if (!bucket || !(key in bucket)) return false;
      delete bucket[key];
      if (Object.keys(bucket).length === 0) delete data[scope];
      return true;
    });
  }

  /** Remove an entire scope; returns the number of keys removed. */
  async cleanup(scope: string): Promise<number> {
    return this.mutate((data) => {
      const count = data[scope] ? Object.keys(data[scope]).length : 0;
      delete data[scope];
      return count;
    });
  }
}

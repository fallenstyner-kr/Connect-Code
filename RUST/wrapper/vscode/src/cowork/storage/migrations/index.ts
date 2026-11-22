/**
 * Cowork Storage — Schema Migration Framework
 *
 * Handles schema version upgrades for Cowork project data.
 * Each migration is atomic and reversible (where possible).
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/07-cowork-domain-and-storage-plan.md §8
 */

import { mkdir, readFile, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "../../../engine/runtime/AtomicFile.js";
import type { JsonValue } from "../../contracts/common.js";

/**
 * A data file written by a *newer* build than this one.
 *
 * Distinct from "needs migrating" because the correct response is the opposite:
 * an older file is upgraded, a newer one must be left completely alone. See
 * `migrateFile` for why this is not merely a nicety.
 */
export const SCHEMA_TOO_NEW = "SCHEMA_TOO_NEW";

export interface Migration {
  fromVersion: number;
  toVersion: number;
  description: string;
  migrate(data: JsonValue): JsonValue;
  rollback?(data: JsonValue): JsonValue;
}

export interface MigrationResult {
  ok: boolean;
  fromVersion: number;
  toVersion: number;
  error?: string;
  backupPath?: string;
  /**
   * The file could not be read or locked, so no migration was ever attempted.
   *
   * Without this the caller cannot tell "this file's schema defeated us" from "we never got to
   * look at it", and it reported both as a migration failure. That sent a user whose index was
   * momentarily locked looking for a schema problem that did not exist — and it is precisely how
   * a transient Windows sharing violation surfaced as `COWORK_INDEX_MIGRATION_FAILED`.
   */
  unreadable?: boolean;
}

/**
 * Registry of all Cowork schema migrations.
 */
export class MigrationRegistry {
  private readonly migrations: Migration[] = [];

  register(migration: Migration): void {
    this.migrations.push(migration);
  }

  /**
   * Migrate data from one schema version to another.
   * Creates a backup before migrating.
   */
  async migrate(data: JsonValue, fromVersion: number, toVersion: number, backupDir?: string): Promise<MigrationResult & { data: JsonValue }> {
    if (fromVersion === toVersion) {
      return { ok: true, fromVersion, toVersion, data };
    }

    if (fromVersion > toVersion) {
      // Rollback
      return this.rollback(data, fromVersion, toVersion, backupDir);
    }

    // Forward migration
    let current = data;
    let currentVersion = fromVersion;

    /*
     * 백업 실패는 치명적이다 (GUI_Plan 07 §18.11).
     *
     * 이전에는 `catch { /* non-fatal *\/ }`였다. 그 결과 **백업하지 못한 데이터를 그대로
     * 변환**했다 — 디스크가 꽉 찼거나 권한이 없는 상황, 즉 변환이 실패할 확률이 가장
     * 높은 바로 그 상황에서 되돌릴 수단만 사라지는 구조였다. 백업이 없으면 변환하지
     * 않는다. 변환하지 않은 파일은 여전히 열 수 있지만, 반쯤 변환되고 백업도 없는
     * 파일은 아무도 열 수 없다.
     */
    let backupPath: string | undefined;
    if (backupDir) {
      backupPath = path.join(backupDir, `backup_v${fromVersion}_${Date.now()}.json`);
      try {
        await mkdir(backupDir, { recursive: true });
        await writeFile(backupPath, JSON.stringify(data, null, 2), "utf8");
      } catch (err) {
        return {
          ok: false,
          fromVersion,
          toVersion: fromVersion,
          error: `Backup failed before migration; data left untouched: ${err instanceof Error ? err.message : String(err)}`,
          data,
        };
      }
    }

    while (currentVersion < toVersion) {
      const migration = this.migrations.find((m) => m.fromVersion === currentVersion && m.toVersion === currentVersion + 1);
      if (!migration) {
        return {
          ok: false,
          fromVersion,
          toVersion: currentVersion,
          error: `No migration from v${currentVersion} to v${currentVersion + 1}`,
          backupPath,
          data: current,
        };
      }

      try {
        const next = migration.migrate(current);
        /*
         * 변환 후 재검증 (§18.11).
         *
         * 두 가지만 본다: 결과가 여전히 JSON 객체인가, 그리고 스키마 버전이 실제로
         * 올라갔는가. 두 번째가 중요한 이유는 마이그레이션이 `schemaVersion` 갱신을
         * 잊으면 다음 실행이 **같은 변환을 다시 돌리기** 때문이다 — 멱등하지 않은
         * 변환이라면 그때마다 데이터가 한 번 더 망가진다.
         */
        if (!isJsonObject(next)) {
          throw new Error(`migration produced ${next === null ? "null" : typeof next}, not an object`);
        }
        if (getSchemaVersion(next) !== migration.toVersion) {
          throw new Error(`migration left schemaVersion at ${getSchemaVersion(next)}, expected ${migration.toVersion}`);
        }
        current = next;
        currentVersion = migration.toVersion;
      } catch (err) {
        return {
          ok: false,
          fromVersion,
          toVersion: currentVersion,
          error: `Migration v${migration.fromVersion}→v${migration.toVersion} failed: ${err instanceof Error ? err.message : String(err)}`,
          backupPath,
          data: current,
        };
      }
    }

    return {
      ok: true,
      fromVersion,
      toVersion: currentVersion,
      backupPath,
      data: current,
    };
  }

  /**
   * Rollback data from a higher version to a lower version.
   */
  private async rollback(data: JsonValue, fromVersion: number, toVersion: number, _backupDir?: string): Promise<MigrationResult & { data: JsonValue }> {
    let current = data;
    let currentVersion = fromVersion;

    while (currentVersion > toVersion) {
      const migration = this.migrations.find((m) => m.toVersion === currentVersion && m.fromVersion === currentVersion - 1);
      if (!migration || !migration.rollback) {
        return {
          ok: false,
          fromVersion,
          toVersion: currentVersion,
          error: `No rollback from v${currentVersion} to v${currentVersion - 1}`,
          data: current,
        };
      }

      try {
        current = migration.rollback(current);
        currentVersion = migration.fromVersion;
      } catch (err) {
        return {
          ok: false,
          fromVersion,
          toVersion: currentVersion,
          error: `Rollback v${migration.toVersion}→v${migration.fromVersion} failed: ${err instanceof Error ? err.message : String(err)}`,
          data: current,
        };
      }
    }

    return {
      ok: true,
      fromVersion,
      toVersion: currentVersion,
      data: current,
    };
  }
}

/**
 * Built-in migrations for Cowork schema.
 */
export function createBuiltinMigrations(): Migration[] {
  return [
    // v0 → v1: Initial schema
    {
      fromVersion: 0,
      toVersion: 1,
      description: "Initial schema migration — add schemaVersion field if missing",
      migrate(data: JsonValue): JsonValue {
        const obj = data as Record<string, unknown>;
        if (!obj.schemaVersion) {
          obj.schemaVersion = 1;
        }
        return obj as JsonValue;
      },
    },
    // v1 → v2: Add metadata field to projects
    {
      fromVersion: 1,
      toVersion: 2,
      description: "Add metadata field to project manifest",
      migrate(data: JsonValue): JsonValue {
        const obj = data as Record<string, unknown>;
        if (!obj.metadata) {
          obj.metadata = {};
        }
        // The post-condition added with the re-validation step: a migration
        // that does not advance the version makes the next run repeat it.
        obj.schemaVersion = 2;
        return obj as JsonValue;
      },
      rollback(data: JsonValue): JsonValue {
        const obj = data as Record<string, unknown>;
        delete obj.metadata;
        return obj as JsonValue;
      },
    },
  ];
}

/**
 * Get the current schema version for a data file.
 */
export function getSchemaVersion(data: JsonValue): number {
  const obj = data as Record<string, unknown>;
  return typeof obj?.schemaVersion === "number" ? obj.schemaVersion : 0;
}

/** A JSON value that is a plain object — the only shape a manifest may take. */
function isJsonObject(value: JsonValue): boolean {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Migrate a file on disk to the target version.
 *
 * Three properties this upholds, each of which was missing (GUI_Plan 07 §18.11):
 *
 * 1. **It never downgrades.** A file whose version is *higher* than the target
 *    was written by a newer build, and this one cannot know what it contains.
 *    Previously such a file was routed to `rollback()`, which ran the reverse
 *    migrations — `delete obj.metadata` and friends — and wrote the result
 *    back. Opening a project with an older build therefore **destroyed the
 *    newer build's data, with no backup** (the rollback path never took one).
 *    Refusing costs the user an error message; the old behaviour cost them the
 *    file.
 * 2. **It holds a lock.** Read → transform → write is not atomic, so two
 *    processes bootstrapping the same workspace could interleave and lose one
 *    another's result. The same `withFileLock` the artifact and trust stores
 *    already use serialises it.
 * 3. **It validates both ends.** A file that does not parse to an object is not
 *    a manifest, and per-step post-conditions are enforced in `migrate()`.
 */
export async function migrateFile(
  filePath: string,
  targetVersion: number,
  registry: MigrationRegistry,
): Promise<MigrationResult> {
  try {
    return await withFileLock(`${filePath}.migrate.lock`, async () => {
      const content = await readFile(filePath, "utf8");
      const data = JSON.parse(content) as JsonValue;
      if (!isJsonObject(data)) {
        return {
          ok: false,
          fromVersion: 0,
          toVersion: targetVersion,
          error: "File is not a JSON object; refusing to migrate",
        };
      }
      const currentVersion = getSchemaVersion(data);

      if (currentVersion === targetVersion) {
        return { ok: true, fromVersion: currentVersion, toVersion: targetVersion };
      }

      if (currentVersion > targetVersion) {
        return {
          ok: false,
          fromVersion: currentVersion,
          toVersion: currentVersion,
          error: `${SCHEMA_TOO_NEW}: file is at v${currentVersion}, this build understands v${targetVersion}. Leave it to the newer build.`,
        };
      }

      const backupDir = path.dirname(filePath);
      const result = await registry.migrate(data, currentVersion, targetVersion, backupDir);

      // `writeJsonAtomic` rather than a hand-rolled tmp+rename: it writes a temp
      // file and renames it into place (waiting out Windows sharing violations),
      // so a migration never survives as a torn file. It does NOT fsync — a power
      // cut can still lose the last write (Plan 168 §2 corrected this comment).
      if (result.ok) await writeJsonAtomic(filePath, result.data);

      return result;
    });
  } catch (err) {
    /*
     * Everything that reaches here failed *before* the schema was read — acquiring the lock,
     * reading the file, parsing it. The migration itself reports its own failures by returning
     * `ok: false` from inside the lock, so this catch is exactly the "never got to look" case and
     * can say so.
     */
    return {
      ok: false,
      fromVersion: 0,
      toVersion: targetVersion,
      error: err instanceof Error ? err.message : String(err),
      unreadable: true,
    };
  }
}

/**
 * Backup and preview for workspace `.connect-code` state migrations
 * (GUI_Plan 11 §297·§298, P1 잔여-B).
 *
 * `desktop-settings.json` has had a pre-migration backup since SET-007. The
 * state that actually holds a user's work — `goals.json`, `plans.json` — had
 * none: its records are migrated in memory on every load and the new shape is
 * committed by the next ordinary `save()`, so the old file is replaced by a
 * write nobody asked for and nothing kept a copy of.
 *
 * Two decisions, both borrowed from paths this repo already settled:
 *
 *   1. **A backup that fails blocks the migration** (07 §485). The moment a
 *      copy cannot be written — a full disk, a read-only directory — is exactly
 *      the moment the migration is most likely to go wrong, so proceeding
 *      without one removes the parachute precisely when it is needed. An
 *      unmigrated file still opens; a migrated file with no backup cannot be
 *      undone.
 *   2. **A manifest, not just a copy.** A directory of timestamped files does
 *      not say what changed or why. The manifest is what makes a backup
 *      answerable months later, when the question is "what did the upgrade do
 *      to my goals?" rather than "is there a file here?".
 *
 * The preview names records and fields, never absolute paths: this text reaches
 * a UI and a log, and an absolute path carries the account name (GUI_Plan 46
 * §"화면·지원 번들로 나가는 오류는 원문이 아니라 코드다").
 *
 * 로그 계약: 이 모듈은 로그를 쓰지 않는다. `MigrationPreview`를 호출자에게 돌려주고,
 * 호출자가 자기 채널(goal 이벤트, 진단 화면)로 보고한다. 백업 실패는 삼키지 않고 던진다.
 */

import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import path from "node:path";

/** One field a migration would rewrite on one record. */
export interface MigrationChange {
  recordId: string;
  field: string;
  from: unknown;
  to: unknown;
}

export interface MigrationPreview {
  /** Basename only — see the note about absolute paths above. */
  file: string;
  toVersion: number;
  /** Distinct schema versions found on disk, ascending. `0` stands for "unstamped". */
  fromVersions: number[];
  recordCount: number;
  changedCount: number;
  /** Bounded sample; `changedCount` is the true total. */
  changes: MigrationChange[];
}

/** Enough detail to be useful without turning a log line into a data dump. */
export const MAX_PREVIEW_CHANGES = 20;

/** Backups live beside the file they protect, in one directory a user can find. */
export const BACKUP_DIR_NAME = "backups";
export const MANIFEST_NAME = "manifest.json";

export interface MigrationManifestEntry {
  at: string;
  file: string;
  backup: string;
  toVersion: number;
  fromVersions: number[];
  changedCount: number;
  changes: MigrationChange[];
}

/**
 * What migrating these records would change.
 *
 * `describeOne` returns the fields one record would gain or lose. It is given
 * the record as read, so it must not mutate it — the preview has to be
 * answerable before anything is written.
 */
export function describeMigration<T extends { id?: string; schemaVersion?: number }>(
  records: readonly T[],
  toVersion: number,
  filePath: string,
  describeOne: (record: T) => Array<{ field: string; from: unknown; to: unknown }>,
): MigrationPreview {
  const versions = new Set<number>();
  const changes: MigrationChange[] = [];
  let changedCount = 0;

  for (const record of records) {
    const from = typeof record.schemaVersion === "number" ? record.schemaVersion : 0;
    if (from === toVersion) continue;
    versions.add(from);
    const fields = describeOne(record);
    if (fields.length === 0) {
      // A version bump with no field change is still a change to the file.
      changedCount += 1;
      continue;
    }
    changedCount += 1;
    for (const field of fields) {
      if (changes.length < MAX_PREVIEW_CHANGES) {
        changes.push({ recordId: record.id ?? "(id 없음)", ...field });
      }
    }
  }

  return {
    file: path.basename(filePath),
    toVersion,
    fromVersions: [...versions].sort((a, b) => a - b),
    recordCount: records.length,
    changedCount,
    changes,
  };
}

export function migrationNeeded(preview: MigrationPreview | undefined): preview is MigrationPreview {
  return !!preview && preview.changedCount > 0;
}

/**
 * Copy the file aside and record why, before anything overwrites it.
 *
 * Throws if the copy or the manifest cannot be written. That is the point: the
 * caller must not proceed. Returns the backup path so the caller can name it in
 * whatever it reports.
 */
export async function backupBeforeMigration(
  filePath: string,
  preview: MigrationPreview,
  now: Date = new Date(),
): Promise<string> {
  const directory = path.join(path.dirname(filePath), BACKUP_DIR_NAME);
  // A colon is not a legal Windows path character, and throwing here would
  // fail the migration over the *name* of a rescue copy.
  const stamp = now.toISOString().replace(/[:.]/g, "-");
  const backup = path.join(directory, `${path.basename(filePath)}.pre-v${preview.toVersion}-${stamp}`);

  await mkdir(directory, { recursive: true });
  await copyFile(filePath, backup);
  await appendManifest(directory, {
    at: now.toISOString(),
    file: preview.file,
    backup: path.basename(backup),
    toVersion: preview.toVersion,
    fromVersions: preview.fromVersions,
    changedCount: preview.changedCount,
    changes: preview.changes,
  });
  return backup;
}

/**
 * Add one entry to the manifest.
 *
 * A damaged manifest is replaced rather than treated as fatal: it is a record
 * *about* backups, and losing the index must not stop the copy that matters
 * from being made. The copies themselves are still on disk and still named.
 */
async function appendManifest(directory: string, entry: MigrationManifestEntry): Promise<void> {
  const manifestPath = path.join(directory, MANIFEST_NAME);
  let entries: MigrationManifestEntry[] = [];
  if (existsSync(manifestPath)) {
    try {
      const parsed = JSON.parse(await readFile(manifestPath, "utf8")) as unknown;
      if (Array.isArray(parsed)) entries = parsed as MigrationManifestEntry[];
    } catch {
      entries = [];
    }
  }
  entries.push(entry);
  await writeFile(manifestPath, JSON.stringify(entries, null, 2), "utf8");
}

/** One line a host can show or log. Names records and counts, never a path. */
export function summarizeMigration(preview: MigrationPreview, backupName?: string): string {
  const from = preview.fromVersions.map((version) => (version === 0 ? "버전 없음" : `v${version}`)).join(", ");
  const head = `${preview.file}: ${preview.changedCount}/${preview.recordCount}건을 ${from} → v${preview.toVersion}으로 옮깁니다`;
  return backupName ? `${head} (백업: ${backupName})` : head;
}

/** File provenance, bounded current-file checks and post-compaction rereads.
 * Log contract: no file content or paths are logged; metrics contain counts and occurrence hashes.
 * Optional inspection/accounting failures never fail the run.
 */
import { createHash } from "node:crypto";
import { open, realpath } from "node:fs/promises";
import path from "node:path";
import { isSensitiveForStorage } from "../permissions/SensitivePath.js";
import { resolveInsideWorkspace } from "./ContextIndexer.js";
import type { ProjectScope } from "./ContextStore.js";
import type { SummaryFacts } from "./SummaryQualityGate.js";
import { withImmediateTransaction, LEDGER_BEGIN_BUSY_TIMEOUT_MS } from "./SqliteDriver.js";

type FileFact = SummaryFacts["files"][number];
export type FileFreshness = "changed" | "unchanged" | "unavailable";
export function normalizedFactPath(value: string): string {
  const normalized = path.normalize(value).replace(/\\/g, "/");
  return process.platform === "win32" ? normalized.toLowerCase() : normalized;
}
export function fileFactKey(file: Pick<FileFact, "path" | "contentSha256">): string {
  return `${normalizedFactPath(file.path)}\0${file.contentSha256 ?? ""}`;
}

/** Only a read artifact linked to an original message can supply a file fingerprint. */
export function storedFileFacts(scope: ProjectScope, sessionId: string, messageIds: readonly string[]): FileFact[] {
  const files = new Map<string, FileFact>();
  const positions = new Map<string, number>();
  try {
    for (let start = 0; start < messageIds.length; start += 128) {
      const ids = messageIds.slice(start, start + 128);
      if (!ids.length) continue;
      const rows = scope.store.handle().prepare(
        `SELECT a.source_locator, a.file_sha256, m.message_id, m.seq FROM messages m JOIN artifacts a `
        + `ON a.project_id=m.project_id AND a.session_id=m.session_id AND a.tool_call_id=m.tool_call_id `
        + `AND a.branch_id=m.branch_id AND a.anchor_message_seq=m.seq `
        + `WHERE m.project_id=? AND m.session_id=? AND m.message_id IN (${ids.map(() => "?").join(",")}) `
        + `AND a.source_kind='file' AND a.sensitivity<>'restricted' AND a.file_sha256 IS NOT NULL ORDER BY m.seq DESC, a.attempt DESC`,
      ).all(scope.projectId, sessionId, ...ids);
      for (const row of rows) {
        const filePath = String(row.source_locator), hash = String(row.file_sha256);
        const key = normalizedFactPath(filePath);
        if ((positions.get(key) ?? -1) < Number(row.seq) && /^[a-f0-9]{64}$/.test(hash)) {
          positions.set(key, Number(row.seq));
          files.set(key, { path: filePath, contentSha256: hash, refs: [String(row.message_id)] });
        }
      }
    }
  } catch { return []; }
  return [...files.values()];
}

export function attachFileFactHashes(facts: SummaryFacts, originals: readonly FileFact[]): SummaryFacts {
  const byPath = new Map(originals.map(file => [normalizedFactPath(file.path), file]));
  return { ...facts, files: facts.files.map(file => {
    const original = byPath.get(normalizedFactPath(file.path));
    const { contentSha256: _untrusted, ...rest } = file;
    return original?.contentSha256 ? { ...rest, contentSha256: original.contentSha256 } : rest;
  }) };
}

/** At most 128 facts, 2MiB/file, 16MiB total. Larger/unavailable files are explicitly unverified. */
export async function inspectFileFacts(files: readonly FileFact[], workspaceRoot: string | undefined, signal?: AbortSignal): Promise<Map<string, FileFreshness>> {
  const result = new Map(files.map(file => [fileFactKey(file), "unavailable" as FileFreshness]));
  if (!workspaceRoot) return result;
  let bytesRead = 0;
  const current = new Map<string, string>();
  for (const file of files.slice(0, 128)) {
    if (signal?.aborted || !file.contentSha256 || isSensitiveForStorage(normalizedFactPath(file.path))) continue;
    const key = normalizedFactPath(file.path);
    try {
      let hash = current.get(key);
      if (!hash) {
        const relative = path.isAbsolute(file.path) ? path.relative(workspaceRoot, file.path) : file.path;
        const absolute = await resolveInsideWorkspace(workspaceRoot, relative);
        if (!absolute || isSensitiveForStorage(normalizedFactPath(absolute))) continue;
        const handle = await open(absolute, "r");
        try {
          const before = await handle.stat();
          if (!before.isFile() || before.size > 2097152 || bytesRead + before.size > 16777216) continue;
          const data = new Uint8Array(before.size + 1);
          const read = await handle.read(data, 0, data.length, 0);
          bytesRead += read.bytesRead;
          if (read.bytesRead !== before.size) continue;
          const after = await handle.stat();
          if (before.size !== after.size || before.mtimeMs !== after.mtimeMs || await realpath(absolute) !== absolute) continue;
          hash = createHash("sha256").update(data.subarray(0, read.bytesRead)).digest("hex");
          current.set(key, hash);
        } finally { await handle.close().catch(() => undefined); }
      }
      result.set(fileFactKey(file), hash === file.contentSha256 ? "unchanged" : "changed");
    } catch { /* Unavailable is not unchanged. */ }
  }
  return result;
}

/** Counts successful rereads once per run/tool occurrence, across repeated event delivery. */
export function recordCompactionReread(scope: ProjectScope, sessionId: string, runId: string, toolCallId: string): void {
  if (scope.store.readOnly) return;
  try {
    withImmediateTransaction(scope.store.handle(), () => {
      const db = scope.store.handle();
      const compaction = db.prepare("SELECT id, created_at, detail_json FROM metrics WHERE project_id=? AND session_id=? AND operation='compaction' AND success=1 ORDER BY id DESC LIMIT 1").get(scope.projectId, sessionId);
      if (!compaction) return;
      const occurrence = createHash("sha256").update(`${runId}\0${toolCallId}`).digest("hex");
      if (db.prepare("SELECT 1 AS present FROM metrics WHERE project_id=? AND session_id=? AND operation='read-after-compaction' AND json_extract(detail_json,'$.occurrence')=? LIMIT 1").get(scope.projectId, sessionId, occurrence)) return;
      const file = db.prepare("SELECT artifact_id, source_locator FROM artifacts WHERE project_id=? AND session_id=? AND tool_call_id=? AND source_kind='file' AND sensitivity<>'restricted' ORDER BY created_at DESC, attempt DESC LIMIT 1").get(scope.projectId, sessionId, toolCallId);
      if (!file) return;
      if (!db.prepare("SELECT 1 AS present FROM artifacts WHERE project_id=? AND session_id=? AND source_kind='file' AND sensitivity<>'restricted' AND source_locator=? AND artifact_id<>? AND created_at<=? LIMIT 1").get(scope.projectId, sessionId, String(file.source_locator), String(file.artifact_id), String(compaction.created_at))) return;
      const detail = JSON.parse(String(compaction.detail_json ?? "{}")) as Record<string, unknown>;
      detail.rereadAfterCompaction = Math.max(0, Number(detail.rereadAfterCompaction) || 0) + 1;
      db.prepare("UPDATE metrics SET detail_json=? WHERE project_id=? AND id=?").run(JSON.stringify(detail), scope.projectId, Number(compaction.id));
      db.prepare("INSERT INTO metrics(project_id, session_id, operation, success, detail_json, created_at) VALUES (?,?,'read-after-compaction',1,?,?)").run(scope.projectId, sessionId, JSON.stringify({ occurrence, compactionId: compaction.id }), scope.store.now());
    }, { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS });
  } catch { /* Metrics do not control tool execution. */ }
}

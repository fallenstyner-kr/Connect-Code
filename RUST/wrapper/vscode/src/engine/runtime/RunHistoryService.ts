import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { ExecutionLogStore, redactLogSecrets, type ExecutionLogEntry } from "./ExecutionLogStore.js";

/**
 * Plan 115 (R-8) — shared query layer for "what happened in run X / what was the last run". A single
 * parser over memory.md (the primary source — always written, long-lived) enriched with the detailed
 * exec-*.jsonl trace when it is still available (default 7-day retention), so `run_log_lookup` (R-2)
 * and `RunHistoryContextHook` (R-3) never each invent their own memory.md regex.
 */

export interface RunHistoryTimelineEntry {
  ts: string;
  kind: string;
  name?: string;
  status?: string;
  summary?: string;
}

export interface RunHistoryDigest {
  runId: string;
  sessionId?: string;
  /** Where this digest's fields came from. */
  source: "memory" | "memory+log" | "checkpoint" | "not-found";
  /** How much of the picture is actually available. Callers must not treat "summary-only"/"partial" as
   * a complete account — Plan 115 R-9's uncertainty layer. */
  completeness: "full" | "summary-only" | "partial" | "not-found";
  startedAt?: string;
  finishedAt?: string;
  stopReason?: string;
  promptPreview?: string;
  resultPreview?: string;
  error?: string;
  toolCounts?: Record<string, number>;
  /** Workspace-relative execution-log JSONL file(s), when known. */
  logFiles?: string[];
  /** Bounded, redacted tool-call/result/error trace from the JSONL, when available. */
  timeline?: RunHistoryTimelineEntry[];
  /** Human-readable caveat for the caller to surface (e.g. "detailed log expired", "not found",
   * "no normal-termination record — process may have been interrupted"). */
  note?: string;
}

interface ParsedMemoryRecord {
  runId: string;
  date: string;
  time: string;
  fields: Record<string, string>;
  sessionId?: string;
  logFiles?: string[];
}

const HEADER_RE = /^### (\d{2}:\d{2}:\d{2}) - (\S+)\s*$/;
const DAY_RE = /^## (\d{4}-\d{2}-\d{2})\s*$/;

/** Parse memory.md's `<!-- BEGIN AUTO LOG -->...<!-- END AUTO LOG -->` section (formatRecord's known
 * fixed shape) plus the compact rollup line (`extractCompactRunRefs`'s `runId(stopReason)` shape) so a
 * run ID that has already rolled off the detailed section is still findable, just with less detail. */
function parseMemoryRecords(content: string): { detailed: ParsedMemoryRecord[]; compact: Map<string, string> } {
  const detailed: ParsedMemoryRecord[] = [];
  const compact = new Map<string, string>(); // runId -> stopReason
  const autoBegin = content.indexOf("<!-- BEGIN AUTO LOG -->");
  const autoEnd = content.indexOf("<!-- END AUTO LOG -->");
  if (autoBegin >= 0 && autoEnd > autoBegin) {
    const section = content.slice(autoBegin, autoEnd);
    const lines = section.split(/\r?\n/);
    let currentDate = "";
    let current: ParsedMemoryRecord | undefined;
    const flush = () => { if (current) detailed.push(current); current = undefined; };
    for (const line of lines) {
      const dayMatch = DAY_RE.exec(line);
      if (dayMatch) { flush(); currentDate = dayMatch[1]; continue; }
      const headerMatch = HEADER_RE.exec(line);
      if (headerMatch) {
        flush();
        current = { runId: headerMatch[2], date: currentDate, time: headerMatch[1], fields: {} };
        continue;
      }
      if (!current) continue;
      const fieldMatch = /^- \*\*([^:]+):\*\* (.*)$/.exec(line);
      if (fieldMatch) {
        current.fields[fieldMatch[1].trim()] = fieldMatch[2].trim();
        if (fieldMatch[1].trim() === "Logs") {
          const logsField = fieldMatch[2];
          const sessionMatch = /\*\*Session:\*\* (\S+)/.exec(logsField);
          if (sessionMatch) current.sessionId = sessionMatch[1];
          const logsOnly = logsField.split(" · **Session:**")[0].trim();
          current.logFiles = logsOnly && logsOnly !== "(none)" ? logsOnly.split(",").map((s) => s.trim()).filter(Boolean) : [];
        }
      }
    }
    flush();
  }
  // Rollup section: `## date..date (rolled up - N runs)\n- ... — runId1(stop1), runId2(stop2), ...`
  const rollupBegin = content.indexOf("<!-- BEGIN ROLLUP -->");
  const rollupEnd = content.indexOf("<!-- END ROLLUP -->");
  if (rollupBegin >= 0 && rollupEnd > rollupBegin) {
    const section = content.slice(rollupBegin, rollupEnd);
    const refRe = /(\S+)\((\S+?)\)/g;
    let m: RegExpExecArray | null;
    while ((m = refRe.exec(section))) compact.set(m[1], m[2]);
  }
  return { detailed, compact };
}

function digestFromDetailed(record: ParsedMemoryRecord, hasLog: boolean): RunHistoryDigest {
  return {
    runId: record.runId,
    sessionId: record.sessionId,
    source: hasLog ? "memory+log" : "memory",
    completeness: "summary-only",
    startedAt: record.date && record.time ? `${record.date}T${record.time}Z` : undefined,
    stopReason: record.fields["Stop"]?.split(" · ")[0]?.trim(),
    promptPreview: record.fields["Prompt"],
    resultPreview: record.fields["Result"],
    logFiles: record.logFiles,
  };
}

async function buildTimeline(store: ExecutionLogStore, runId: string, maxEntries: number): Promise<RunHistoryTimelineEntry[] | undefined> {
  let entries: ExecutionLogEntry[];
  try {
    entries = await store.byRun(runId);
  } catch {
    return undefined;
  }
  if (entries.length === 0) return undefined;
  // Prioritize the start and the end of the run over the (usually more repetitive) middle — a bounded
  // budget that still shows "what it began doing" and "how it ended" rather than a plain tail.
  const headCount = Math.min(5, Math.ceil(maxEntries / 4));
  const head = entries.slice(0, headCount);
  const tail = entries.slice(headCount, maxEntries);
  return [...head, ...tail].map((e) => ({ ts: e.ts, kind: e.kind, name: e.name, status: e.status, summary: e.summary }));
}

export interface RunHistoryLookupOptions {
  workspaceRoot: string;
  memoryPath: string;
  /** Explicit run ID to look up. */
  runId?: string;
  /** When true (and runId is unset), resolve "the last run" instead. */
  wantLast?: boolean;
  /** Prefer a run from this session when resolving "last". */
  sessionId?: string;
  /** Never select this run for "last" (the run currently asking the question). */
  excludeRunId?: string;
  maxTimelineEntries?: number;
}

export async function lookupRun(opts: RunHistoryLookupOptions): Promise<RunHistoryDigest> {
  const maxTimelineEntries = opts.maxTimelineEntries ?? 30;
  const memoryText = existsSync(opts.memoryPath) ? await readFile(opts.memoryPath, "utf8").catch(() => "") : "";
  const { detailed, compact } = parseMemoryRecords(memoryText);
  const execLog = new ExecutionLogStore(opts.workspaceRoot);

  let record: ParsedMemoryRecord | undefined;
  if (opts.runId) {
    record = detailed.find((r) => r.runId === opts.runId);
    if (!record && compact.has(opts.runId)) {
      const digest: RunHistoryDigest = {
        runId: opts.runId,
        source: "memory",
        completeness: "partial",
        stopReason: compact.get(opts.runId),
        note: "Detailed memory.md entry has been rolled up (older than the retention window); only stop reason is preserved. The execution log may also have expired.",
      };
      const timeline = await buildTimeline(execLog, opts.runId, maxTimelineEntries);
      if (timeline) { digest.timeline = timeline; digest.source = "memory+log"; digest.completeness = "partial"; }
      return digest;
    }
  } else if (opts.wantLast) {
    const candidates = detailed
      .filter((r) => r.runId !== opts.excludeRunId)
      .sort((a, b) => `${b.date}T${b.time}`.localeCompare(`${a.date}T${a.time}`));
    record = (opts.sessionId ? candidates.find((r) => r.sessionId === opts.sessionId) : undefined) ?? candidates[0];
    if (!record) {
      // Fall back to the continuity checkpoint (Plan 57 §3.4) — its first real consumer (Plan 115).
      // This is the case a normal termination never got to write a memory.md entry for at all.
      const checkpoint = await execLog.readLastRun().catch(() => undefined);
      if (checkpoint && checkpoint.runId !== opts.excludeRunId) {
        return {
          runId: checkpoint.runId,
          sessionId: checkpoint.sessionId,
          source: "checkpoint",
          completeness: "partial",
          finishedAt: checkpoint.finishedAt,
          stopReason: checkpoint.stopReason,
          promptPreview: checkpoint.promptSummary,
          error: checkpoint.lastError,
          note: "No memory.md entry found for this run — sourced only from the last-run continuity checkpoint. If the process was interrupted before finishing normally, this may be an incomplete picture.",
        };
      }
    }
  }
  if (!record) {
    return { runId: opts.runId ?? "(last)", source: "not-found", completeness: "not-found", note: "No matching run found in memory.md or the last-run checkpoint." };
  }

  const timeline = await buildTimeline(execLog, record.runId, maxTimelineEntries);
  const digest = digestFromDetailed(record, Boolean(timeline));
  if (timeline) {
    digest.timeline = timeline;
    digest.completeness = "full";
  } else if (record.logFiles && record.logFiles.length > 0) {
    digest.note = "This run's log file was recorded, but no matching entries could be read now (likely pruned since — Plan 57 default retention is 7 days).";
  }
  return digest;
}

/** Plan 115 (R-10): redact + cap a digest's free-text fields the same way the JSONL itself does, since
 * this reads memory.md (a human-editable file outside the JSONL's own redaction path) and re-surfaces
 * it as new context. */
export function redactDigest(digest: RunHistoryDigest, maxFieldBytes = 800): RunHistoryDigest {
  const cap = (s: string | undefined) => s === undefined ? undefined : redactLogSecrets(s).slice(0, maxFieldBytes);
  return {
    ...digest,
    promptPreview: cap(digest.promptPreview),
    resultPreview: cap(digest.resultPreview),
    error: cap(digest.error),
    note: cap(digest.note),
    timeline: digest.timeline?.map((t) => ({ ...t, summary: cap(t.summary) })),
  };
}

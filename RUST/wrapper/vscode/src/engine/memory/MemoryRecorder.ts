import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, open, readFile, readdir, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import type { EngineId, ConnectSettings } from "../../config/schema.js";
import { createId } from "../runtime/AtomicFile.js";
import { logFilesContainingRun } from "../runtime/ExecutionLogStore.js";
import { safeDiagnosticWrite } from "../runtime/StreamWriteDeadline.js";
import type { RuntimeEvent, RuntimeStopReason, RuntimeSummary, RuntimeUsage } from "../runtime/MessageTypes.js";

const AUTO_BEGIN = "<!-- BEGIN AUTO LOG -->";
const DAY_SECTION_RE = /^## (\d{4}-\d{2}-\d{2})$/gm;
const AUTO_END = "<!-- END AUTO LOG -->";
const ROLLUP_BEGIN = "<!-- BEGIN ROLLUP -->";
const ROLLUP_END = "<!-- END ROLLUP -->";
const LOCK_RETRIES = 5;
const LOCK_DELAY_MS = 100;
const STALE_LOCK_MS = 60_000;
// RC-4: cap the verbose AUTO LOG to its most-recent N detailed entries. Day-level rollup only
// consolidates sections OLDER than rollupAfterDays, so a single busy day (dozens of /compact or
// "Continue…" runs) grows unbounded and the agent re-reads the whole repetitive history each run,
// reinforcing response loops. Keeping a bounded tail preserves recent context without the bloat.
const DEFAULT_MAX_AUTO_ENTRIES = 40;

export interface MemoryRecord {
  runId: string;
  startedAt: string;
  finishedAt: string;
  profileLabel: string;
  engine: EngineId;
  model: string;
  mode: ConnectSettings["mode"];
  permissionMode: string;
  promptPreview: string;
  stopReason: RuntimeStopReason;
  iterations: number;
  usage?: RuntimeUsage;
  toolCounts: Record<string, number>;
  steering: "none" | { queued: number; injected: number; abortedRedirect: number };
  resultPreview: string;
  error?: string;
  /** Plan 115 (R-1): session this run belonged to, so a recall query can prefer "same session, most
   * recent" over an unrelated session's run. */
  sessionId?: string;
  /** Plan 115 (R-1): workspace-relative execution-log JSONL file(s) this run's events landed in
   * (`.connect-code/logs/exec-YYYY-MM-DD.jsonl`), computed by MemoryRecorder.append() via
   * `logFilesContainingRun` unless already supplied. Empty array (not undefined) means "computed,
   * but this run produced no loggable events" — distinct from `undefined`, which means "not
   * computed at all" (e.g. a MemoryRecorder constructed without a workspaceRoot). Never fabricated.
   *
   * That "no loggable events" reading is only true because the pointer is **checked**: the resolver
   * used to return every segment of the run's dates, so a run that logged nothing still got a
   * pointer to somebody else's entries and an empty array meant "no file that day" instead. */
  logFiles?: string[];
}

export interface RecordContext {
  profileLabel: string;
  engine: EngineId;
  model: string;
  mode: ConnectSettings["mode"];
  permissionMode: string;
  prompt: string;
  startedAt?: string;
  /** Plan 115 (R-1): threaded onto the finished MemoryRecord as `sessionId`. */
  sessionId?: string;
}

export interface RecordHandle {
  event(event: RuntimeEvent): void;
  finish(summary: RuntimeSummary, steering?: MemoryRecord["steering"]): MemoryRecord;
}

export class MemoryRecorder {
  constructor(private readonly filePath: string, private readonly options: { rollupAfterDays?: number; maxAutoEntries?: number; workspaceRoot?: string } = {}) {}

  observe(emitter: { on(event: "event", fn: (event: RuntimeEvent) => void): void }, ctx: RecordContext): RecordHandle {
    const handle = createRecordHandle(ctx);
    emitter.on("event", (event) => handle.event(event));
    return handle;
  }

  createHandle(ctx: RecordContext): RecordHandle {
    return createRecordHandle(ctx);
  }

  async append(record: MemoryRecord): Promise<void> {
    await mkdir(path.dirname(this.filePath), { recursive: true }).catch(() => undefined);
    // Plan 115 (R-1): resolve the log-file pointer here (not in RecordHandle.finish, which has no
    // workspaceRoot) unless the caller already supplied one. Callers should `await execLogStore.flush()`
    // before append() so fire-and-forget writes made during the run have actually landed on disk by
    // the time this existence check runs (see ExecutionLogStore.flush, Plan 115 R-6).
    const workspaceRoot = this.options.workspaceRoot ?? path.dirname(this.filePath);
    const resolved: MemoryRecord = record.logFiles !== undefined
      ? record
      : { ...record, logFiles: await logFilesContainingRun(workspaceRoot, record.runId, record.startedAt, record.finishedAt) };
    const lock = await acquireLock(this.lockPath());
    if (!lock) {
      await this.writePending(resolved);
      safeDiagnosticWrite(process.stderr, `memory log lock timeout; wrote pending record for ${resolved.runId}\n`);
      return;
    }
    try {
      const records = [...(await this.drainPending()), resolved];
      let content = await readTextIfExists(this.filePath);
      content = ensureDocument(content);
      for (const item of records) content = insertRecord(content, item);
      content = updateLastModified(content, record.finishedAt);
      content = rollupIfNeeded(content, this.options.rollupAfterDays ?? 7, isoDate(record.finishedAt));
      content = capAutoLogEntries(content, this.options.maxAutoEntries ?? DEFAULT_MAX_AUTO_ENTRIES);
      await writeFileAtomic(this.filePath, content);
    } finally {
      await lock.release();
    }
  }

  async rollupIfNeeded(today: string): Promise<void> {
    const lock = await acquireLock(this.lockPath());
    if (!lock) return;
    try {
      const content = rollupIfNeeded(ensureDocument(await readTextIfExists(this.filePath)), this.options.rollupAfterDays ?? 7, today);
      await writeFileAtomic(this.filePath, content);
    } finally {
      await lock.release();
    }
  }

  private lockPath(): string {
    return `${this.filePath}.lock`;
  }

  private pendingPrefix(): string {
    return `${path.basename(this.filePath)}.pending-`;
  }

  private async writePending(record: MemoryRecord): Promise<void> {
    const pendingPath = `${this.filePath}.pending-${process.pid}-${createId("p")}.log`;
    await writeFile(pendingPath, `${JSON.stringify(record)}\n`, "utf8");
  }

  private async drainPending(): Promise<MemoryRecord[]> {
    const dir = path.dirname(this.filePath);
    const prefix = this.pendingPrefix();
    const files = existsSync(dir) ? await readdir(dir) : [];
    const records: MemoryRecord[] = [];
    for (const file of files.filter((item) => item.startsWith(prefix) && item.endsWith(".log")).sort()) {
      const pendingPath = path.join(dir, file);
      try {
        const text = await readFile(pendingPath, "utf8");
        for (const line of text.split(/\r?\n/).filter(Boolean)) records.push(JSON.parse(line) as MemoryRecord);
        await unlink(pendingPath);
      } catch {
        // Keep unreadable pending records for a later run.
      }
    }
    return records;
  }
}

function createRecordHandle(ctx: RecordContext): RecordHandle {
  const startedAt = ctx.startedAt ?? new Date().toISOString();
  const toolCounts: Record<string, number> = {};
  let error: string | undefined;
  let runId = createId("run");
  let iterations = 0;
  return {
    event(event) {
      runId = event.runId;
      if (event.type === "tool-call") toolCounts[event.name] = (toolCounts[event.name] ?? 0) + 1;
      if (event.type === "error") error = event.message;
      if (event.type === "status" && event.message === "runtime started") iterations += 1;
    },
    finish(summary, steering = "none") {
      return {
        runId: summary.runId || runId,
        startedAt,
        finishedAt: new Date().toISOString(),
        profileLabel: ctx.profileLabel,
        engine: ctx.engine,
        model: ctx.model,
        mode: ctx.mode,
        permissionMode: ctx.permissionMode,
        promptPreview: preview(ctx.prompt),
        stopReason: summary.stopReason,
        iterations: summary.iterations ?? iterations,
        usage: summary.usage,
        toolCounts,
        steering,
        resultPreview: preview(summary.text),
        error,
        sessionId: ctx.sessionId,
      };
    },
  };
}

function ensureDocument(content: string): string {
  const today = new Date().toISOString().slice(0, 10);
  const base = content.trimEnd() || `# Connect Code 작업 기록\n\n작성일: ${today}\n최종 갱신일: ${today}`;
  let next = base;
  if (!next.includes(AUTO_BEGIN) || !next.includes(AUTO_END)) {
    next = `${next}\n\n${AUTO_BEGIN}\n${AUTO_END}`;
  }
  if (!next.includes(ROLLUP_BEGIN) || !next.includes(ROLLUP_END)) {
    next = `${next}\n\n${ROLLUP_BEGIN}\n${ROLLUP_END}`;
  }
  return `${next.trimEnd()}\n`;
}

function insertRecord(content: string, record: MemoryRecord): string {
  const begin = content.indexOf(AUTO_BEGIN);
  const end = content.indexOf(AUTO_END);
  if (begin < 0 || end < begin) return `${content.trimEnd()}\n\n${AUTO_BEGIN}\n${formatRecord(record)}\n${AUTO_END}\n`;
  const before = content.slice(0, begin + AUTO_BEGIN.length);
  const section = content.slice(begin + AUTO_BEGIN.length, end).trim();
  const after = content.slice(end);
  const date = isoDate(record.startedAt);
  const entry = formatRecord(record);
  const updatedSection = section.startsWith(`## ${date}`)
    ? section.replace(`## ${date}`, `## ${date}\n\n${entry}`)
    : `## ${date}\n\n${entry}${section ? `\n\n${section}` : ""}`;
  return `${before}\n${updatedSection.trimEnd()}\n${after.trimStart()}`;
}

function formatRecord(record: MemoryRecord): string {
  const time = isoTime(record.startedAt);
  const lines = [
    `### ${time} - ${record.runId}`,
    `- **Profile:** ${escapeInline(record.profileLabel)} (${record.engine}, ${escapeInline(record.model || "unknown")})`,
    `- **Mode:** ${record.mode} · **Permission:** ${escapeInline(record.permissionMode)}`,
    `- **Prompt:** ${escapeInline(record.promptPreview || "(empty)")}`,
    `- **Stop:** ${record.stopReason} · **Iter:** ${record.iterations} · **Tokens:** ${formatUsage(record.usage)}`,
    `- **Tools:** ${formatTools(record.toolCounts)}`,
    `- **Steering:** ${formatSteering(record.steering)}`,
    `- **Result:** ${escapeInline(record.error ? `error: ${record.error}` : record.resultPreview || "(empty)")}`,
  ];
  // Plan 115 (R-1): link this entry to its detailed execution log so a run ID can be traced back to
  // what actually happened. Omitted entirely (not a fabricated "unavailable" line) when logFiles was
  // never computed at all (record predates this feature / no workspaceRoot was available) — but shown
  // as "(none)" when it WAS computed and came up empty, since that is itself informative (logging
  // disabled, or a run with no loggable tool activity).
  if (record.logFiles !== undefined || record.sessionId) {
    const logsText = record.logFiles && record.logFiles.length > 0 ? record.logFiles.join(", ") : "(none)";
    const sessionText = record.sessionId ? ` · **Session:** ${escapeInline(record.sessionId)}` : "";
    lines.push(`- **Logs:** ${logsText}${sessionText}`);
  }
  return lines.join("\n");
}

function rollupIfNeeded(content: string, rollupAfterDays: number, today: string): string {
  const begin = content.indexOf(AUTO_BEGIN);
  const end = content.indexOf(AUTO_END);
  if (begin < 0 || end < begin) return content;
  const section = content.slice(begin + AUTO_BEGIN.length, end).trim();
  if (!section) return content;
  const cutoff = Date.parse(`${today}T00:00:00.000Z`) - rollupAfterDays * 24 * 60 * 60 * 1000;
  const parts = splitDaySections(section);
  const keep: string[] = [];
  const rolled: Array<{ date: string; text: string }> = [];
  for (const part of parts) {
    const timestamp = Date.parse(`${part.date}T00:00:00.000Z`);
    if (Number.isFinite(timestamp) && timestamp < cutoff) rolled.push(part);
    else keep.push(part.text);
  }
  if (!rolled.length) return content;
  const runCount = rolled.reduce((sum, part) => sum + (part.text.match(/^### /gm)?.length ?? 0), 0);
  // Plan 115 (R-7 lite): a bare "N runs" rollup line loses every run ID once a day rolls off the
  // detailed AUTO LOG — a user asking "what was run <id>?" for an old run had nothing left to search.
  // Keep a compact `runId(stopReason)` list (capped so a very busy day cannot bloat the rollup section
  // itself) so old run IDs stay discoverable even after their detailed entry is gone.
  const compactIds = rolled.flatMap((part) => extractCompactRunRefs(part.text));
  const idsPreview = compactIds.length > 0
    ? ` — ${compactIds.slice(0, 30).join(", ")}${compactIds.length > 30 ? `, +${compactIds.length - 30} more` : ""}`
    : "";
  const rollupLine = `## ${rolled[rolled.length - 1].date}..${rolled[0].date} (rolled up - ${runCount} runs)\n- Older CLI memory entries were consolidated automatically.${idsPreview}`;
  const withAuto = `${content.slice(0, begin + AUTO_BEGIN.length)}\n${keep.join("\n\n").trim()}\n${content.slice(end).trimStart()}`;
  return insertRollup(withAuto, rollupLine);
}

/** Extract `runId(stopReason)` references from a day-section's detailed entries, for the rollup's
 * compact preservation (Plan 115 R-7). Best-effort regex over `formatRecord`'s known fixed shape. */
function extractCompactRunRefs(dayText: string): string[] {
  const refs: string[] = [];
  const headerRe = /^### \S+ - (\S+)\s*$/gm;
  let match: RegExpExecArray | null;
  while ((match = headerRe.exec(dayText))) {
    const runId = match[1];
    const nextHeaderIndex = dayText.indexOf("\n### ", match.index + 1);
    const block = dayText.slice(match.index, nextHeaderIndex < 0 ? undefined : nextHeaderIndex);
    const stopMatch = block.match(/\*\*Stop:\*\* (\S+)/);
    refs.push(`${runId}(${stopMatch ? stopMatch[1] : "?"})`);
  }
  return refs;
}

function capAutoLogEntries(content: string, maxEntries: number): string {
  if (maxEntries <= 0) return content;
  const begin = content.indexOf(AUTO_BEGIN);
  const end = content.indexOf(AUTO_END);
  if (begin < 0 || end < begin) return content;
  const section = content.slice(begin + AUTO_BEGIN.length, end).trim();
  if (!section) return content;
  const days = splitDaySections(section);
  if (!days.length) return content;
  const total = days.reduce((sum, day) => sum + (day.text.match(/^### /gm)?.length ?? 0), 0);
  if (total <= maxEntries) return content;
  // Document order is newest-first (newest day first, newest entry first within a day), so keep the
  // leading `maxEntries` records and drop the older overflow.
  let remaining = maxEntries;
  const keptDays: string[] = [];
  for (const day of days) {
    if (remaining <= 0) break;
    const headerEnd = day.text.indexOf("\n");
    const body = (headerEnd < 0 ? "" : day.text.slice(headerEnd + 1)).trim();
    const kept = splitEntries(body).slice(0, remaining);
    if (!kept.length) continue;
    remaining -= kept.length;
    keptDays.push(`## ${day.date}\n\n${kept.join("\n\n")}`);
  }
  const rebuilt = keptDays.join("\n\n").trim();
  return `${content.slice(0, begin + AUTO_BEGIN.length)}\n${rebuilt}\n${content.slice(end).trimStart()}`;
}

function splitEntries(body: string): string[] {
  const matches = [...body.matchAll(/^### .*$/gm)];
  if (!matches.length) return body.trim() ? [body.trim()] : [];
  return matches.map((match, index) => {
    const start = match.index ?? 0;
    const next = matches[index + 1]?.index ?? body.length;
    return body.slice(start, next).trim();
  });
}

function splitDaySections(section: string): Array<{ date: string; text: string }> {
  DAY_SECTION_RE.lastIndex = 0;
  const matches = [...section.matchAll(DAY_SECTION_RE)];
  if (!matches.length) return [];
  return matches.map((match, index) => {
    const start = match.index ?? 0;
    const next = matches[index + 1]?.index ?? section.length;
    return { date: match[1], text: section.slice(start, next).trim() };
  });
}

function insertRollup(content: string, rollupLine: string): string {
  const begin = content.indexOf(ROLLUP_BEGIN);
  const end = content.indexOf(ROLLUP_END);
  if (begin < 0 || end < begin) return `${content.trimEnd()}\n\n${ROLLUP_BEGIN}\n${rollupLine}\n${ROLLUP_END}\n`;
  const before = content.slice(0, begin + ROLLUP_BEGIN.length);
  const section = content.slice(begin + ROLLUP_BEGIN.length, end).trim();
  const after = content.slice(end);
  return `${before}\n${rollupLine}${section ? `\n\n${section}` : ""}\n${after.trimStart()}`;
}

function updateLastModified(content: string, iso: string): string {
  const date = isoDate(iso);
  return content.includes("최종 갱신일:")
    ? content.replace(/최종 갱신일: .*/, `최종 갱신일: ${date}`)
    : content.replace(/작성일: .*/, (line) => `${line}\n최종 갱신일: ${date}`);
}

async function acquireLock(lockPath: string): Promise<{ release(): Promise<void> } | undefined> {
  for (let attempt = 0; attempt < LOCK_RETRIES; attempt += 1) {
    try {
      const handle = await open(lockPath, "wx");
      await handle.write(JSON.stringify({ pid: process.pid, acquiredAt: Date.now() }), 0, "utf8").catch(() => undefined);
      return {
        async release() {
          await handle.close();
          await unlink(lockPath).catch(() => undefined);
        },
      };
    } catch {
      if (await tryBreakStaleLock(lockPath)) continue;
      await sleep(LOCK_DELAY_MS);
    }
  }
  return undefined;
}

async function writeFileAtomic(target: string, content: string): Promise<void> {
  const tmp = `${target}.${process.pid}.${Date.now()}.${randomUUID()}.tmp`;
  await writeFile(tmp, content, "utf8");
  try {
    await rename(tmp, target);
  } catch (error) {
    await unlink(tmp).catch(() => undefined);
    throw error;
  }
}

async function tryBreakStaleLock(lockPath: string): Promise<boolean> {
  const stats = await stat(lockPath).catch(() => undefined);
  if (!stats) return false;
  const ageMs = Date.now() - stats.mtimeMs;
  if (ageMs < STALE_LOCK_MS) return false;
  const meta = await readFile(lockPath, "utf8").catch(() => "");
  const parsed = parseLockMeta(meta);
  if (parsed?.pid && processIsAlive(parsed.pid)) return false;
  await unlink(lockPath).catch(() => undefined);
  return true;
}

function parseLockMeta(text: string): { pid?: number; acquiredAt?: number } | undefined {
  try {
    return JSON.parse(text) as { pid?: number; acquiredAt?: number };
  } catch {
    return undefined;
  }
}

function processIsAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    const code = (error as { code?: string }).code;
    return code === "EPERM";
  }
}

async function readTextIfExists(filePath: string): Promise<string> {
  try {
    return await readFile(filePath, "utf8");
  } catch {
    return "";
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function preview(text: string): string {
  const single = text.replace(/\s+/g, " ").trim();
  return single.length > 200 ? `${single.slice(0, 197)}...` : single;
}

function escapeInline(text: string): string {
  return text.replace(/\|/g, "\\|").replace(/\r?\n/g, " ");
}

function formatUsage(usage: RuntimeUsage | undefined): string {
  if (!usage) return "in=0 out=0 cache=0";
  const cache = (usage.cacheReadTokens ?? 0) + (usage.cacheWriteTokens ?? 0);
  return `in=${usage.inputTokens ?? 0} out=${usage.outputTokens ?? 0} cache=${cache}`;
}

function formatTools(toolCounts: Record<string, number>): string {
  const entries = Object.entries(toolCounts).sort((a, b) => a[0].localeCompare(b[0]));
  return entries.length ? entries.map(([name, count]) => `${name} x${count}`).join(", ") : "none";
}

function formatSteering(steering: MemoryRecord["steering"]): string {
  if (steering === "none") return "none";
  return `queued(${steering.queued}) injected(${steering.injected}) aborted-redirect(${steering.abortedRedirect})`;
}

function isoDate(iso: string): string {
  return iso.slice(0, 10);
}

function isoTime(iso: string): string {
  return iso.slice(11, 19);
}

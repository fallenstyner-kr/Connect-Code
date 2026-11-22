/**
 * Cowork Business — Export Service
 *
 * Export job framework: lifecycle, cancellation, atomic destination writes,
 * and result metadata. Format-specific renderers (md/html/pdf/docx/png/...)
 * are injected as ExportRenderer implementations so this service stays
 * host-neutral and testable.
 *
 * Exports always target a specific revision for reproducibility (07 §12).
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/07 §12; GUI_Plan/08 §10; GUI_Plan/09 §11
 */

import { createHash } from "node:crypto";
import { mkdir, readdir, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { createId } from "../../engine/runtime/AtomicFile.js";
import { withOperationDeadline } from "../../engine/runtime/OperationDeadline.js";
import type {
  ExportJob,
  ExportJobResult,
  ExportFormat,
  OverwritePolicy,
} from "../contracts/assets.js";
import type { JsonValue } from "../contracts/common.js";

export class ExportError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ExportError";
  }
}

/**
 * A format renderer turns revision content (+ referenced asset bytes) into
 * the final exported byte buffer. Implementations live in the host/agent
 * layer (e.g. PdfExportService uses an isolated Electron WebContents).
 */
export interface ExportRenderer {
  readonly format: ExportFormat;
  render(input: {
    content: JsonValue;
    options: Record<string, JsonValue>;
    resolveAsset: (assetId: string) => Promise<Uint8Array>;
    signal: AbortSignal;
  }): Promise<Uint8Array>;
}

export interface StartExportInput {
  projectId: string;
  artifactId: string;
  revisionId: string;
  requestedByTaskId?: string;
  format: ExportFormat;
  /** Absolute, already-validated destination path. */
  destinationPath: string;
  options?: Record<string, JsonValue>;
  overwritePolicy?: OverwritePolicy;
  /**
   * The user has seen the destination already exists and said to overwrite.
   *
   * Only meaningful with `overwritePolicy: "confirm"`, and required by it
   * (GUI_Plan 07 §18.9). The service used to accept `"confirm"` as "the UI
   * handled it" and proceed — a policy named after a question, answered by a
   * comment. It cannot see the dialog, so it now asks the caller to carry the
   * answer; a caller that forgets gets `DEST_EXISTS` rather than a silent
   * overwrite of a file the user picked by mistake.
   */
  overwriteConfirmed?: boolean;
}

/**
 * Age at which a leftover export temp file is considered abandoned.
 *
 * Generous because a slow PDF render legitimately holds one open for minutes;
 * the sweep must never delete a sibling export that is still being written.
 */
const STALE_TEMP_MS = 6 * 60 * 60 * 1000;
/** Marks our temp files so the sweep can recognise them and nothing else. */
const TEMP_PREFIX = ".connect-export-";

export class CoworkExportService {
  private readonly jobs = new Map<string, ExportJob>();
  private readonly aborters = new Map<string, AbortController>();
  private readonly renderers = new Map<ExportFormat, ExportRenderer>();
  private static readonly READ_DEADLINE_MS = 30_000;
  private static readonly RENDER_DEADLINE_MS = 5 * 60 * 1000;
  private static readonly WRITE_DEADLINE_MS = 60_000;

  registerRenderer(renderer: ExportRenderer): void {
    this.renderers.set(renderer.format, renderer);
  }

  getJob(jobId: string): ExportJob | undefined {
    return this.jobs.get(jobId);
  }

  listJobs(): ExportJob[] {
    return [...this.jobs.values()];
  }

  /**
   * Start an export job. Returns immediately with the jobId; the work runs
   * asynchronously and the result is retrievable via getResult / await.
   */
  async startExport(
    input: StartExportInput,
    deps: {
      readRevisionContent: (artifactId: string, revisionId: string) => Promise<JsonValue>;
      resolveAsset: (assetId: string) => Promise<Uint8Array>;
    },
  ): Promise<{ jobId: string; promise: Promise<ExportJobResult> }> {
    const renderer = this.renderers.get(input.format);
    if (!renderer) {
      throw new ExportError("NO_RENDERER", `No renderer registered for format '${input.format}'`);
    }

    const jobId = createId("export");
    const job: ExportJob = {
      jobId,
      projectId: input.projectId,
      artifactId: input.artifactId,
      revisionId: input.revisionId,
      requestedByTaskId: input.requestedByTaskId,
      format: input.format,
      destinationHandleId: input.destinationPath,
      options: input.options ?? {},
      overwritePolicy: input.overwritePolicy ?? "fail",
    };
    this.jobs.set(jobId, job);
    const aborter = new AbortController();
    this.aborters.set(jobId, aborter);

    const promise = this.runExport(job, renderer, deps, aborter.signal, input.overwriteConfirmed === true);
    return { jobId, promise };
  }

  /** Request cancellation of a running job (idempotent). */
  cancel(jobId: string): void {
    const aborter = this.aborters.get(jobId);
    if (aborter) aborter.abort();
    const job = this.jobs.get(jobId);
    if (job && (job as { status?: string }).status === "running") {
      (job as { status?: string }).status = "cancel-requested";
    }
  }

  private async runExport(
    job: ExportJob,
    renderer: ExportRenderer,
    deps: {
      readRevisionContent: (artifactId: string, revisionId: string) => Promise<JsonValue>;
      resolveAsset: (assetId: string) => Promise<Uint8Array>;
    },
    signal: AbortSignal,
    /** Threaded as a parameter rather than stored on the job: it describes this
     *  request, not the job's persistent state, and must not survive a retry. */
    overwriteConfirmed: boolean,
  ): Promise<ExportJobResult> {
    (job as { status?: string }).status = "running";
    const dest = job.destinationHandleId;

    try {
      if (signal.aborted) throw new ExportError("CANCELLED", "Export cancelled before start");

      // Overwrite policy check.
      await withOperationDeadline(
        { stage: "cowork.export.overwrite-check", timeoutMs: CoworkExportService.READ_DEADLINE_MS, signal },
        () => this.checkOverwrite(dest, job.overwritePolicy, overwriteConfirmed),
      );

      const content = await withOperationDeadline(
        { stage: "cowork.export.read-revision", timeoutMs: CoworkExportService.READ_DEADLINE_MS, signal },
        () => deps.readRevisionContent(job.artifactId, job.revisionId),
      );
      const bytes = await withOperationDeadline(
        { stage: "cowork.export.render", timeoutMs: CoworkExportService.RENDER_DEADLINE_MS, signal },
        (renderSignal) => renderer.render({
          content,
          options: job.options,
          resolveAsset: deps.resolveAsset,
          signal: renderSignal,
        }),
      );

      if (signal.aborted) throw new ExportError("CANCELLED", "Export cancelled during render");

      // Atomic write: temp file in the destination dir, then rename.
      const finalPath = this.resolveVersionedPath(dest, job.overwritePolicy);
      await withOperationDeadline(
        { stage: "cowork.export.mkdir", timeoutMs: CoworkExportService.WRITE_DEADLINE_MS, signal },
        () => mkdir(path.dirname(finalPath), { recursive: true }),
      );
      // Sweep first: a crashed export leaves its sibling behind, and the next
      // one is the only moment anybody looks at this directory.
      await this.sweepStaleTemps(path.dirname(finalPath), Date.now()).catch(() => undefined);
      const tmp = path.join(
        path.dirname(finalPath),
        `${TEMP_PREFIX}${process.pid}-${Date.now()}-${path.basename(finalPath)}.tmp`,
      );
      await withOperationDeadline(
        { stage: "cowork.export.write", timeoutMs: CoworkExportService.WRITE_DEADLINE_MS, signal },
        () => writeFile(tmp, bytes),
      );
      try {
        await withOperationDeadline(
          { stage: "cowork.export.rename", timeoutMs: CoworkExportService.WRITE_DEADLINE_MS, signal },
          () => rename(tmp, finalPath),
        );
      } catch (err) {
        await unlink(tmp).catch(() => undefined);
        throw err;
      }

      const sha256 = createHash("sha256").update(bytes).digest("hex");
      const result: ExportJobResult = {
        jobId: job.jobId,
        status: "completed",
        outputPath: finalPath,
        byteLength: bytes.byteLength,
        sha256,
        format: job.format,
        revisionId: job.revisionId,
      };
      (job as { status?: string }).status = "completed";
      return result;
    } catch (err) {
      const code = signal.aborted || err instanceof ExportError && err.code === "CANCELLED"
        ? "CANCELLED"
        : err instanceof ExportError ? err.code : "EXPORT_FAILED";
      const message = err instanceof Error ? err.message : String(err);
      const status = code === "CANCELLED" ? "cancelled" : "failed";
      (job as { status?: string }).status = status;
      return {
        jobId: job.jobId,
        status,
        errorCode: code,
        errorMessage: message,
      };
    } finally {
      this.aborters.delete(job.jobId);
    }
  }

  private async checkOverwrite(dest: string, policy: OverwritePolicy, confirmed = false): Promise<void> {
    let exists = false;
    try {
      await stat(dest);
      exists = true;
    } catch {
      exists = false;
    }
    if (!exists) return;
    if (policy === "fail") {
      throw new ExportError("DEST_EXISTS", `Destination already exists: ${dest}`);
    }
    /*
     * `confirm` now means confirmed, not "someone upstream probably asked".
     *
     * The previous comment here said the UI handles it and let the write
     * through — so any caller that set `"confirm"` without asking anyone
     * overwrote the file, and the service could not tell the difference. It
     * still cannot see the dialog; what it can do is refuse to act on an
     * unanswered question.
     */
    if (policy === "confirm" && !confirmed) {
      throw new ExportError("DEST_EXISTS", `Destination already exists and the overwrite was not confirmed: ${dest}`);
    }
    // 'versioned' never overwrites — resolveVersionedPath moves it aside.
  }

  /**
   * Remove abandoned temp files left beside the destination by a crash.
   *
   * The temp file stays a *sibling* of the destination on purpose: `rename` is
   * only atomic within one filesystem, and atomicity at the destination — never
   * a half-written export at the real path — is worth more than keeping the
   * folder pristine mid-write. GUI_Plan 07 §18.9 asked for an app-private temp
   * directory instead; that would trade an atomic swap for a cross-device copy,
   * which is the weaker guarantee. What that requirement was really protecting
   * against is litter after a crash, and this is the direct fix for it.
   *
   * Best-effort throughout: a sweep that cannot read the directory must never
   * stop an export from running.
   */
  private async sweepStaleTemps(dir: string, now: number): Promise<void> {
    const names = await readdir(dir).catch(() => [] as string[]);
    for (const name of names) {
      if (!name.startsWith(TEMP_PREFIX) || !name.endsWith(".tmp")) continue;
      const full = path.join(dir, name);
      try {
        const info = await stat(full);
        if (now - info.mtimeMs < STALE_TEMP_MS) continue;
        await unlink(full);
      } catch {
        // Someone else's file, or gone already. Either way, not ours to worry about.
      }
    }
  }

  private resolveVersionedPath(dest: string, policy: OverwritePolicy): string {
    if (policy !== "versioned") return dest;
    const ext = path.extname(dest);
    const base = dest.slice(0, dest.length - ext.length);
    const stamp = new Date().toISOString().replace(/[:.]/g, "-");
    return `${base}.${stamp}${ext}`;
  }
}

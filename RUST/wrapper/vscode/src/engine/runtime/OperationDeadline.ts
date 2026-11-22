/**
 * Small, host-neutral deadline primitive for operations that otherwise expose
 * only a Promise.  A timeout always settles the caller and aborts the signal
 * passed to cooperative work; it cannot magically interrupt a non-abortable
 * kernel filesystem call, so callers must also make late completion harmless.
 */
export class OperationDeadlineError extends Error {
  readonly code = "OPERATION_DEADLINE_EXCEEDED";

  constructor(
    readonly stage: string,
    readonly timeoutMs: number,
  ) {
    super(`${stage} exceeded its ${Math.round(timeoutMs / 1000)}s deadline.`);
    this.name = "OperationDeadlineError";
  }
}

export interface OperationDeadlineOptions {
  stage: string;
  timeoutMs: number;
  signal?: AbortSignal;
  onTimeout?: () => void;
}

/**
 * Run `operation` with a linked AbortSignal and a hard caller-side deadline.
 * The operation is deliberately observed after a timeout so a late rejection
 * never becomes an unhandled rejection.
 */
export async function withOperationDeadline<T>(
  options: OperationDeadlineOptions,
  operation: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const timeoutMs = Math.max(1, Math.floor(options.timeoutMs));
  const controller = new AbortController();
  let timedOut = false;
  const forwardAbort = () => controller.abort(options.signal?.reason);
  if (options.signal?.aborted) forwardAbort();
  else options.signal?.addEventListener("abort", forwardAbort, { once: true });

  let timer: ReturnType<typeof setTimeout> | undefined;
  const work = Promise.resolve().then(() => operation(controller.signal));
  // A Promise raced away from may still settle later. Observe it to keep the
  // process-wide unhandled-rejection handler meaningful for real defects.
  work.catch(() => undefined);
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      const error = new OperationDeadlineError(options.stage, timeoutMs);
      controller.abort(error);
      try { options.onTimeout?.(); } catch { /* timeout cleanup is best-effort */ }
      reject(error);
    }, timeoutMs);
    timer.unref?.();
  });
  let rejectAbort: ((reason: unknown) => void) | undefined;
  const aborted = new Promise<never>((_, reject) => {
    rejectAbort = reject;
  });
  const onInternalAbort = () => {
    if (timedOut) return;
    rejectAbort?.(controller.signal.reason instanceof Error ? controller.signal.reason : new Error("Operation aborted."));
  };
  if (controller.signal.aborted) onInternalAbort();
  else controller.signal.addEventListener("abort", onInternalAbort, { once: true });

  try {
    return await Promise.race([work, timeout, aborted]);
  } finally {
    if (timer) clearTimeout(timer);
    options.signal?.removeEventListener("abort", forwardAbort);
    controller.signal.removeEventListener("abort", onInternalAbort);
  }
}

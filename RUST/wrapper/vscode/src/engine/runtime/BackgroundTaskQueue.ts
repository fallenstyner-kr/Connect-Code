/**
 * BackgroundTaskQueue — in-process fire-and-forget runner for delegated background workers.
 *
 * Each enqueued work item is awaited by a worker slot bounded by `capacity`
 * (sourced from `settings.backgroundTasks.defaultConcurrency`). Tasks that exceed
 * the capacity wait in FIFO order. Failures inside the work function are routed to
 * `onError` so the caller can persist them to the WorkerTaskStore without crashing
 * the host runtime.
 *
 * Scope: this is an in-process queue. Records survive restart (the WorkerTaskStore
 * is persisted), but in-flight execution does not — restarted hosts will see those
 * tasks as `running` until they go stale via the existing staleAt mechanism.
 */
import { safeDiagnosticWrite } from "./StreamWriteDeadline.js";

export type BackgroundWork = () => Promise<void>;

export interface BackgroundTaskQueueOptions {
  capacity: number;
  /** Maximum FIFO backlog; prevents an unbounded producer from consuming memory. */
  maxPending?: number;
  onError?: (error: unknown) => void;
  onRejected?: (reason: string) => void;
}

interface QueuedWork {
  work: BackgroundWork;
  onDrop?: () => void;
}

export class BackgroundTaskQueue {
  private active = 0;
  private readonly waiting: QueuedWork[] = [];
  private stopping = false;
  private readonly drainWaiters: Array<() => void> = [];
  private readonly shutdownController = new AbortController();

  constructor(private readonly options: BackgroundTaskQueueOptions) {
    if (!Number.isFinite(options.capacity) || options.capacity < 1) {
      throw new Error(`BackgroundTaskQueue capacity must be >= 1 (got ${options.capacity})`);
    }
    if (options.maxPending !== undefined && (!Number.isFinite(options.maxPending) || options.maxPending < 0)) {
      throw new Error(`BackgroundTaskQueue maxPending must be >= 0 (got ${options.maxPending})`);
    }
  }

  enqueue(work: BackgroundWork, onDrop?: () => void): boolean {
    if (this.stopping) {
      this.options.onRejected?.("BACKGROUND_QUEUE_STOPPING");
      try { onDrop?.(); } catch (error) { this.options.onError?.(error); }
      return false;
    }
    const maxPending = this.options.maxPending ?? Math.max(32, this.options.capacity * 50);
    if (this.waiting.length >= maxPending) {
      this.options.onRejected?.("BACKGROUND_QUEUE_FULL");
      try { onDrop?.(); } catch (error) { this.options.onError?.(error); }
      return false;
    }
    this.waiting.push({ work, onDrop });
    this.pump();
    return true;
  }

  /** Number of jobs currently in flight. */
  get inFlight(): number {
    return this.active;
  }

  /** Number of jobs queued but not yet started. */
  get pending(): number {
    return this.waiting.length;
  }

  get isStopping(): boolean {
    return this.stopping;
  }

  get shutdownSignal(): AbortSignal {
    return this.shutdownController.signal;
  }

  /** Stop accepting work, discard queued-but-not-started items, and wait boundedly for active work. */
  async dispose(timeoutMs = 5_000): Promise<boolean> {
    this.stopping = true;
    this.shutdownController.abort(new Error("BACKGROUND_QUEUE_DISPOSED"));
    const dropped = this.waiting.splice(0);
    for (const entry of dropped) {
      try { entry.onDrop?.(); } catch (error) { this.options.onError?.(error); }
    }
    if (this.active === 0) return true;
    await Promise.race([
      new Promise<void>((resolve) => this.drainWaiters.push(resolve)),
      new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, Math.max(1, timeoutMs));
        (timer as unknown as { unref?: () => void }).unref?.();
      }),
    ]);
    return this.active === 0;
  }

  private pump(): void {
    while (this.active < this.options.capacity && this.waiting.length > 0) {
      const entry = this.waiting.shift();
      if (!entry) break;
      this.active += 1;
      void this.runOne(entry.work);
    }
  }

  private async runOne(work: BackgroundWork): Promise<void> {
    try {
      await work();
    } catch (error) {
      this.options.onError?.(error);
    } finally {
      this.active -= 1;
      this.pump();
      if (this.stopping && this.active === 0) {
        const waiters = this.drainWaiters.splice(0);
        for (const resolve of waiters) resolve();
      }
    }
  }
}

const queues = new Map<string, BackgroundTaskQueue>();

/**
 * Per-workspace singleton queue. Re-uses the same instance when called with the
 * same workspaceRoot so subsequent delegations share concurrency budget. Capacity
 * is fixed on first creation; later calls reuse the existing queue regardless of
 * the requested capacity (live re-tuning is out of scope for this surface).
 */
export function getBackgroundTaskQueue(workspaceRoot: string, capacity: number): BackgroundTaskQueue {
  const existing = queues.get(workspaceRoot);
  if (existing) return existing;
  const queue = new BackgroundTaskQueue({
    capacity,
    maxPending: Math.max(32, capacity * 50),
    onError: (error) => {
      const message = error instanceof Error ? error.message : String(error);
      safeDiagnosticWrite(process.stderr, `background task error in ${workspaceRoot}: ${message}\n`);
    },
    onRejected: (reason) => safeDiagnosticWrite(process.stderr, `background task rejected in ${workspaceRoot}: ${reason}\n`),
  });
  queues.set(workspaceRoot, queue);
  return queue;
}

/** Shutdown hook for hosts that own a workspace lifecycle. */
export async function disposeBackgroundTaskQueue(workspaceRoot: string, timeoutMs = 5_000): Promise<void> {
  const queue = queues.get(workspaceRoot);
  if (!queue) return;
  const drained = await queue.dispose(timeoutMs);
  // Keep a non-drained stopping queue in the map so a new caller cannot start
  // work concurrently with an old active worker after a timed-out shutdown.
  if (drained && queues.get(workspaceRoot) === queue) queues.delete(workspaceRoot);
}

/** Shutdown hook for a host that may own more than one workspace queue. */
export async function disposeAllBackgroundTaskQueues(timeoutMs = 5_000): Promise<void> {
  const roots = [...queues.keys()];
  await Promise.all(roots.map((workspaceRoot) => disposeBackgroundTaskQueue(workspaceRoot, timeoutMs)));
}

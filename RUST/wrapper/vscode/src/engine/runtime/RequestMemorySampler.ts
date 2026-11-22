/** Request-lifetime observed memory high water (Plan 173 §4.4).
 * Log contract: numeric process-wide samples only, persisted in context-store request metrics.
 * Sampling/stop failures are harmless. No payload, model text, path or remote telemetry is collected.
 */
export const REQUEST_MEMORY_SAMPLE_MS = 250;
export interface RequestMemorySnapshot {
  peakRssBytes: number;
  peakHeapBytes: number;
  rssGrowthBytes: number;
  heapGrowthBytes: number;
  memorySamples: number;
  memoryScope: "host-process-sampled";
  memorySampleIntervalMs: number;
}

export class RequestMemorySampler {
  private timer: ReturnType<typeof setInterval> | undefined;
  private samples = 0;
  private firstRss = 0;
  private firstHeap = 0;
  private peakRss = 0;
  private peakHeap = 0;
  private stopped = false;
  constructor(private readonly read: () => { rss: number; heapUsed: number } = () => process.memoryUsage(), intervalMs = REQUEST_MEMORY_SAMPLE_MS) {
    this.intervalMs = Math.max(10, intervalMs);
    this.sample();
    this.timer = setInterval(() => this.sample(), this.intervalMs);
    (this.timer as unknown as { unref?: () => void }).unref?.();
  }
  private readonly intervalMs: number;

  private sample(): void {
    try {
      const value = this.read();
      if (![value.rss, value.heapUsed].every(n => Number.isFinite(n) && n >= 0)) return;
      if (this.samples === 0) { this.firstRss = value.rss; this.firstHeap = value.heapUsed; }
      this.peakRss = Math.max(this.peakRss, value.rss);
      this.peakHeap = Math.max(this.peakHeap, value.heapUsed);
      this.samples += 1;
    } catch { /* Optional accounting never affects the request. */ }
  }

  finish(): RequestMemorySnapshot | undefined {
    if (!this.stopped) {
      this.stopped = true;
      if (this.timer !== undefined) clearInterval(this.timer);
      this.timer = undefined;
      this.sample();
    }
    if (this.samples === 0) return undefined;
    return {
      peakRssBytes: this.peakRss, peakHeapBytes: this.peakHeap,
      rssGrowthBytes: Math.max(0, this.peakRss - this.firstRss), heapGrowthBytes: Math.max(0, this.peakHeap - this.firstHeap),
      memorySamples: this.samples, memoryScope: "host-process-sampled", memorySampleIntervalMs: this.intervalMs,
    };
  }
}

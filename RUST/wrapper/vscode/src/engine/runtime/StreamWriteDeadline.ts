/**
 * Bound a writable-stream callback. Node's Writable callback normally fires when
 * the chunk has been handed to the underlying stream, but a closed or
 * backpressured child pipe can otherwise leave callers waiting forever.
 *
 * A timeout cannot interrupt the kernel write; callers must retire/kill the
 * owning child after this rejects and ignore late callbacks by generation.
 */
export async function writeStreamWithDeadline(
  stream: {
    writable?: boolean;
    destroyed?: boolean;
    write(chunk: string | Uint8Array, callback: (error?: Error | null) => void): unknown;
  },
  chunk: string | Uint8Array,
  timeoutMs: number,
): Promise<void> {
  if (stream.destroyed === true || stream.writable === false) throw new Error("WRITE_STREAM_CLOSED");
  // Keep the deadline finite even when a caller passes an untrusted setting.
  // Infinity would otherwise create a timer that never fires and NaN would
  // silently turn into a near-immediate timeout in Node.
  const boundedMs = Number.isFinite(timeoutMs)
    ? Math.max(1, Math.min(10 * 60_000, Math.floor(timeoutMs)))
    : 30_000;
  await new Promise<void>((resolve, reject) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout>;
    const finish = (error?: Error | null): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (error) reject(error);
      else resolve();
    };
    timer = setTimeout(() => finish(new Error(`WRITE_TIMEOUT_${boundedMs}MS`)), boundedMs);
    (timer as unknown as { unref?: () => void }).unref?.();
    try {
      stream.write(chunk, (error) => finish(error));
    } catch (error) {
      finish(error instanceof Error ? error : new Error(String(error)));
    }
  });
}

/** Best-effort diagnostics sink used after normal transports have begun closing. */
export function safeDiagnosticWrite(stream: { write(chunk: string, callback?: (error?: Error | null) => void): unknown }, text: string): void {
  try { stream.write(text, () => undefined); } catch { /* shutdown diagnostics are best effort */ }
}

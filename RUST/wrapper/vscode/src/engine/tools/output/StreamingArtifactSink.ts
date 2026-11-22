/** Bounded bash capture. Raw bytes stay in RAM; only decoded/redacted complete lines reach disk.
 * Log contract: no content/path logging. Optional storage failures become honest unstored results, never command failures.
 */
import { createHash } from "node:crypto";
import type { ArtifactRepository, ArtifactRowInput } from "../../contextStore/ArtifactRepository.js";
import { ContextStoreError } from "../../contextStore/types.js";
import { isKeyBodyLine } from "../../runtime/LogRedaction.js";
import { StreamSecretRedactor } from "./StreamSecretRedactor.js";
import { concatChunks, MemoryArtifactSink, type CapturedStream, type SinkHint, type SinkStreamName, type SinkSummary, type SinkWriter } from "./ArtifactSink.js";
import { UNSTORED_FAILED, UNSTORED_QUOTA, type OriginalInfo } from "./ToolResultEnvelope.js";

const SMALL = 128 * 1024;
const PREVIEW = 32 * 1024;
const LINE_LIMIT = 64 * 1024;

/** One producer slot. The next iterator pull acknowledges the previous disk write, bounding both queue and RAM. */
class ChunkPipe {
  private slot: { text: string; done: () => void } | undefined;
  private wake: (() => void) | undefined;
  private ended = false;
  private failure: Error | undefined;
  async push(text: string): Promise<void> {
    if (!text || this.ended) return;
    await new Promise<void>(resolve => { this.slot = { text, done: resolve }; this.wake?.(); });
  }
  end(error?: Error): void { this.failure ??= error; this.ended = true; this.slot?.done(); this.wake?.(); }
  async *read(): AsyncIterable<string> {
    while (true) {
      if (!this.slot && !this.ended) await new Promise<void>(resolve => { this.wake = resolve; });
      this.wake = undefined;
      const next = this.slot;
      this.slot = undefined;
      if (next) { try { yield next.text; } finally { next.done(); } }
      else if (this.ended) { if (this.failure) throw this.failure; return; }
    }
  }
}

export interface StreamedCapture extends CapturedStream {
  streamed?: { original: OriginalInfo; preview: string; encoding: string; rawHash: string; lines: number };
}

export class StreamingArtifactSink extends MemoryArtifactSink {
  override readonly streaming = true;
  private entries: StreamedCapture[] = [];
  private pending: Promise<unknown>[] = [];
  private aborters: Array<() => void> = [];
  private closed = false;
  private total = 0;
  constructor(readonly captureLimitBytes: number, private readonly repository: ArtifactRepository, private readonly row: (stream: SinkStreamName) => ArtifactRowInput,
    private readonly filterLine: (line: string) => string) { super(captureLimitBytes); }

  override open(stream: SinkStreamName, hint: SinkHint = {}): SinkWriter {
    const entry: StreamedCapture = { stream, hint, chunks: [], rawBytes: 0, capturedBytes: 0, truncatedRaw: false, aborted: false };
    this.entries.push(entry);
    const hash = createHash("sha256");
    const secrets = new StreamSecretRedactor();
    let rawHash = "", head = "", tail = "", evidence = "", carry = "", droppingLine = false, pem = false, redacted = false, lines = 0;
    let encoding = "utf-8", decoder: TextDecoder | undefined, pipe: ChunkPipe | undefined, task: Promise<void> | undefined;
    let original: OriginalInfo = UNSTORED_FAILED;
    let sealed = false, chain = Promise.resolve();
    this.aborters.push(() => { entry.aborted = true; pipe?.end(new Error("capture-released")); entry.chunks = []; });
    const summarize = (): SinkSummary => ({ stream, rawBytes: entry.rawBytes, capturedBytes: entry.capturedBytes, rawSha256: rawHash, truncatedRaw: entry.truncatedRaw });
    const acceptText = async (text: string, final = false): Promise<void> => {
      carry += text;
      let safe = "";
      const emit = (line: string, newline: boolean): void => {
        const wasPem = pem;
        if (/-----BEGIN [^-]*PRIVATE KEY-----/.test(line)) pem = true;
        // A streamed line has no look-ahead over the next key-body lines. Conservatively mask each
        // key-shaped line; never publish the first three lines of a headerless private key to disk.
        // Inspect the raw header before filename filtering can hide its multiline credential state.
        let clean = this.filterLine(secrets.line(line, wasPem || pem || droppingLine || isKeyBodyLine(line)));
        if (/-----END [^-]*PRIVATE KEY-----/.test(line)) pem = false;
        if (clean !== line) redacted = true;
        clean += newline ? "\n" : "";
        lines += newline ? 1 : 0;
        if (head.length < PREVIEW) head = (head + clean).slice(0, PREVIEW);
        tail = (tail + clean).slice(-PREVIEW);
        if (/error|fail|exception|fatal|warning|assert/i.test(clean) && evidence.length < PREVIEW) evidence += clean.slice(0, 2048);
        safe += clean;
      };
      let at: number;
      while ((at = carry.indexOf("\n")) >= 0) {
        emit(carry.slice(0, at), true); carry = carry.slice(at + 1); droppingLine = false;
      }
      if (carry.length > LINE_LIMIT) { secrets.discardFragment(carry); carry = ""; droppingLine = true; redacted = true; }
      if (final && (carry || droppingLine)) { emit(carry, false); carry = ""; }
      await pipe?.push(safe);
    };
    const start = async (): Promise<void> => {
      const initial = concatChunks(entry.chunks);
      // Keep the existing codepage detector; incremental decoding avoids splitting multibyte characters at pipe boundaries.
      encoding = hint.decode?.(initial).encoding ?? "utf-8";
      if (initial[0] === 0xff && initial[1] === 0xfe) encoding = "utf-16le";
      else if (initial[0] === 0xfe && initial[1] === 0xff) encoding = "utf-16be";
      decoder = new TextDecoder(encoding, { fatal: true });
      pipe = new ChunkPipe();
      // Masking an empty line inside a credential can expand one raw byte to a whole marker.
      // This is only a safety ceiling; repository reservations follow actual redacted bytes.
      task = this.repository.storeStream(pipe.read(), this.captureLimitBytes * 32 + SMALL, () => ({
        ...this.row(stream), lineCount: lines + (tail.endsWith("\n") ? 0 : 1), rawSha256: rawHash,
        rawByteLength: entry.rawBytes, rawEncoding: encoding, truncatedRaw: entry.truncatedRaw, redacted,
      })).then(stored => {
        original = { stored: true, artifactId: stored.artifactId, stream, bytes: stored.byteLength, lines: lines + (tail.endsWith("\n") ? 0 : 1),
          sha256: (stored.sha256 ?? "").slice(0, 12), generation: stored.generation, ...(redacted ? { redacted: true as const } : {}), ...(entry.truncatedRaw ? { truncatedRaw: true as const } : {}) };
      }).catch(error => { original = error instanceof ContextStoreError && error.code === "QUOTA_EXCEEDED" ? UNSTORED_QUOTA : UNSTORED_FAILED;
      }).finally(() => pipe?.end());
      this.pending.push(task);
      entry.chunks = [];
      await acceptText(decoder.decode(initial, { stream: true }));
    };
    const write = async (chunk: Uint8Array): Promise<void> => {
      if (this.closed || sealed || !chunk.byteLength) return;
      entry.rawBytes += chunk.byteLength;
      const room = Math.max(0, this.captureLimitBytes - this.total);
      const bytes = chunk.subarray(0, room);
      if (bytes.length !== chunk.length) entry.truncatedRaw = true;
      this.total += bytes.length; entry.capturedBytes += bytes.length; hash.update(bytes);
      if (entry.aborted) return;
      try {
        if (!decoder) {
          entry.chunks.push(bytes);
          if (entry.capturedBytes > SMALL) await start();
        } else await acceptText(decoder.decode(bytes, { stream: true }));
      } catch { entry.aborted = true; pipe?.end(new Error("stream-decode-failed")); original = UNSTORED_FAILED; }
    };
    return {
      write: chunk => { chain = chain.then(() => write(chunk)); return chain; },
      close: meta => {
        const close = chain.then(async () => {
          if (sealed) return summarize();
          sealed = true;
          if (meta?.truncatedRaw) entry.truncatedRaw = true;
          rawHash = hash.digest("hex");
          if (decoder) {
            try { await acceptText(decoder.decode(), true); } catch { entry.aborted = true; pipe?.end(new Error("stream-decode-failed")); original = UNSTORED_FAILED; }
            pipe?.end(); await task;
            entry.streamed = { original: entry.aborted ? UNSTORED_FAILED : original, preview: `${head}\n[stream preview; middle omitted]\n${evidence}\n${tail}`, encoding, rawHash, lines };
            entry.aborted = false; // Failures remain visible as unstored, not silently removed.
          }
          return summarize();
        });
        this.pending.push(close); return close;
      },
      abort: async () => { entry.aborted = true; pipe?.end(new Error("stream-aborted")); await task; entry.chunks = []; },
    };
  }
  override async settle(): Promise<void> { await Promise.all(this.pending); }
  override seal(): CapturedStream[] { this.closed = true; return this.entries.filter(entry => !entry.aborted); }
  override release(): void { this.closed = true; for (const abort of this.aborters) abort(); this.aborters = []; for (const entry of this.entries) { entry.chunks = []; delete entry.streamed; } this.entries = []; }
}

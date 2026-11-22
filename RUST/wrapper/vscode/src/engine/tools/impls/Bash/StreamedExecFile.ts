/** spawn adapter for durable streamed output. Retains only a bounded callback preview.
 * Log contract: no logging; callers retain the existing timeout/abort/process-tree cleanup contract.
 */
import { spawn, type execFile } from "node:child_process";
import { concatChunks } from "../../output/ArtifactSink.js";

type ByteStream = { on(event: "data", listener: (chunk: Uint8Array) => void): void };
type ByteChild = { stdout: ByteStream; stderr: ByteStream; on(event: "error", listener: (error: Error) => void): void; on(event: "close", listener: (code: number | null, signal: string | null) => void): void };

export const streamedExecFile = ((file: string, args: string[], options: Record<string, unknown>, callback: (error: (Error & { code?: number }) | null, stdout: Uint8Array, stderr: Uint8Array) => void) => {
  const { encoding: _encoding, maxBuffer: _maxBuffer, timeout: _timeout, ...spawnOptions } = options;
  const child = spawn(file, args, { ...spawnOptions, stdio: ["ignore", "pipe", "pipe"] });
  const bytes = child as unknown as ByteChild;
  const preview = () => {
    let head: Uint8Array = new Uint8Array(0), tail: Uint8Array = new Uint8Array(0), length = 0;
    return {
      write(chunk: Uint8Array): void {
        length += chunk.length;
        if (head.length < 32768) head = concatChunks([head, chunk.subarray(0, 32768 - head.length)]);
        // Copy only the last window; never retain a backing buffer containing the entire output.
        tail = concatChunks([tail, chunk.subarray(Math.max(0, chunk.length - 32768))]).slice(-32768);
      },
      read: () => Buffer.from(length <= 32768 ? head : concatChunks([head, new TextEncoder().encode("\n[stream preview; middle omitted]\n"), tail])),
    };
  };
  const stdout = preview(), stderr = preview();
  bytes.stdout.on("data", chunk => stdout.write(chunk)); bytes.stderr.on("data", chunk => stderr.write(chunk));
  let settled = false;
  const finish = (error: (Error & { code?: number }) | null) => {
    if (settled) return; settled = true; callback(error, stdout.read(), stderr.read());
  };
  bytes.on("error", error => finish(error));
  bytes.on("close", (code, signal) => finish(code === 0 ? null : Object.assign(new Error(signal ? `command ended by ${signal}` : `command exited with code ${code}`), { code: code ?? 1 })));
  return child;
}) as unknown as typeof execFile;

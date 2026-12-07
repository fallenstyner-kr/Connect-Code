declare module "node:worker_threads" {
  export class Worker {
    constructor(source: string, options: { eval: boolean; workerData: unknown });
    on(event: "message", listener: (message: unknown) => void): this;
    on(event: "error", listener: (error: Error) => void): this;
    on(event: "exit", listener: (code: number) => void): this;
    postMessage(value: unknown): void;
    ref(): void;
    unref(): void;
    terminate(): Promise<number>;
  }
}

declare const process: {
  argv: string[];
  execPath: string;
  pid: number;
  platform: string;
  arch: string;
  // `electron` is present only in the VS Code extension host, which is exactly the distinction the
  // CR-07 runtime report needs to make — hence optional, not string.
  versions: { node: string; electron?: string };
  env: Record<string, string | undefined>;
  cwd(): string;
  memoryUsage(): { rss: number; heapUsed: number; heapTotal: number; external: number; arrayBuffers: number };
  kill(pid: number, signal?: number | string): void;
  exitCode?: number;
  on(event: string, listener: (...args: unknown[]) => void): void;
  once(event: string, listener: (...args: unknown[]) => void): void;
  stdin: {
    isTTY?: boolean;
    setEncoding(encoding: string): void;
    on(event: string, listener: (chunk: string) => void): void;
    off(event: string, listener: (chunk: string) => void): void;
    off(event: "end", listener: () => void): void;
    once(event: string, listener: () => void): void;
    resume(): void;
    pause(): void;
  };
  stdout: { write(chunk: string): void };
  stderr: { write(chunk: string): void };
};

declare function require(name: string): unknown;
declare namespace require {
  function resolve(name: string): string;
}

declare const Buffer: {
  byteLength(value: string, encoding?: string): number;
  // base64 는 별도로 적는다 — 실제 Node 의 Buffer 는 Uint8Array 이고, 첨부 경로는 그
  // 사실이 필요하다(바이트를 그대로 파일로 내려놓는다). 아래 일반 오버로드는
  // 문자열 변환만 하는 기존 호출부를 그대로 둔다.
  from(value: string, encoding: "base64"): Uint8Array & { toString(encoding?: string): string };
  from(value: string, encoding?: string): { subarray(start: number, end?: number): { toString(encoding?: string): string }; toString(encoding?: string): string };
  from(value: ArrayLike<number>): Uint8Array & { toString(encoding?: string): string };
};

declare class TextEncoder {
  encode(input?: string): Uint8Array;
}

declare class TextDecoder {
  constructor(label?: string);
  decode(input?: Uint8Array): string;
}

declare module "node:fs/promises" {
  export interface FileHandle {
    close(): Promise<void>;
    write(data: string, position?: number | null, encoding?: "utf8"): Promise<{ bytesWritten: number }>;
    /**
     * Byte form + `sync` — the context store's content-addressed blob writer streams bytes into a temp file and
     * fsyncs it before the rename (Plan 168 §7.2). The `node:sqlite` surface is NOT declared here (Plan 168 §5.1).
     */
    write(buffer: Uint8Array, offset?: number, length?: number, position?: number | null): Promise<{ bytesWritten: number }>;
    sync(): Promise<void>;
    /** Read a window of an existing file. Needed by the execution log's reverse tail reader (GUI_Plan 46 S3). */
    read(buffer: Uint8Array, offset: number, length: number, position: number): Promise<{ bytesRead: number }>;
    stat(): Promise<{ size: number; mtimeMs: number; ctimeMs: number; dev: number; ino: number; isFile(): boolean }>;
  }
  /** `mode` — the context store creates its folders 0700 on POSIX (Plan 168 §9). */
  export function mkdir(path: string, options?: { recursive?: boolean; mode?: number }): Promise<void>;
  export function mkdtemp(prefix: string): Promise<string>;
  /** `mode` — blob temp files are created 0600 with `wx` (Plan 168 §7.2, §9). */
  export function open(path: string, flags: string, mode?: number): Promise<FileHandle>;
  export function readFile(path: string): Promise<Buffer>;
  export function readFile(path: string, encoding: "utf8"): Promise<string>;
  export function rename(oldPath: string, newPath: string): Promise<void>;
  export function symlink(target: string, path: string, type?: "dir" | "file" | "junction"): Promise<void>;
  export function unlink(path: string): Promise<void>;
  export function rm(path: string, options?: { recursive?: boolean; force?: boolean }): Promise<void>;
  export function chmod(path: string, mode: number): Promise<void>;
  export function writeFile(path: string, data: string, encoding?: "utf8"): Promise<void>;
  export function writeFile(path: string, data: string, options: { encoding: "utf8"; mode?: number }): Promise<void>;
  export function writeFile(path: string, data: Uint8Array): Promise<void>;
  export function appendFile(path: string, data: string, encoding?: "utf8"): Promise<void>;
  export function readdir(path: string, options?: { withFileTypes?: false }): Promise<string[]>;
  export function readdir(path: string, options: { withFileTypes: true }): Promise<Array<{ name: string; isDirectory(): boolean; isFile(): boolean; isSymbolicLink(): boolean }>>;
  export function stat(path: string): Promise<{ isDirectory(): boolean; isFile(): boolean; mtimeMs: number; mode: number; size: number }>;
  /**
   * Like `stat` but does NOT follow symlinks — needed to tell a link from what it points at.
   *
   * Declaring this here shadows `@types/node`, so the shape must carry every field the existing
   * callers read (`workspacePathGuard.pathIdentity` builds an identity from `dev`/`ino`/
   * `birthtimeMs`). A narrower declaration compiles this file and breaks those.
   */
  export function lstat(path: string): Promise<{
    isDirectory(): boolean; isFile(): boolean; isSymbolicLink(): boolean;
    mtimeMs: number; birthtimeMs: number; mode: number; size: number; dev: number; ino: number;
    /** Hard link count — `workspacePathGuard.resolveManagedRead` refuses a regular file with more than one (1.8.0 S5). */
    nlink: number;
  }>;
  /** Test-facing: retention judges a directory by the newest mtime inside it, so a case has to be able to set one. */
  export function utimes(path: string, atime: Date, mtime: Date): Promise<void>;
  export function realpath(path: string): Promise<string>;
  export function access(path: string): Promise<void>;
}

declare module "node:fs" {
  export function existsSync(path: string): boolean;
  // Byte form, for digests. Hashing the "utf8" overload's string instead would
  // agree only for text files, so a binary sidecar would hash to the wrong value.
  export function readFileSync(path: string): Buffer;
  export function readFileSync(path: string, encoding: "utf8"): string;
  export function readdirSync(path: string, options: { withFileTypes: true }): Array<{ name: string; isDirectory(): boolean; isFile(): boolean; isSymbolicLink(): boolean }>;
  /**
   * `.native` — the context store needs the OS resolution (junctions, and whether a mapped drive letter resolves to a
   * UNC share) before it opens a database file (Plan 168 §9). Callers of the plain form are unchanged.
   */
  export const realpathSync: { (path: string): string; native(path: string): string };
}

declare module "node:path" {
  export function join(...parts: string[]): string;
  export function resolve(...parts: string[]): string;
  export function relative(from: string, to: string): string;
  export function dirname(path: string): string;
  export function basename(path: string, suffix?: string): string;
  export function extname(path: string): string;
  export function isAbsolute(path: string): boolean;
  export const sep: string;
  interface PlatformPath {
    join(...parts: string[]): string;
    resolve(...parts: string[]): string;
    sep: string;
  }
  export const posix: PlatformPath;
  export const win32: PlatformPath;
}

declare module "node:os" {
  export function homedir(): string;
  export function tmpdir(): string;
  export const EOL: string;
}

declare module "node:child_process" {
  export interface NodeReadable {
    on(event: "data", listener: (chunk: string) => void): this;
    // Plan 170 §6.1 (`git ls-files -z` streamed): decode stdout as text.
    setEncoding(encoding: string): this;
  }
  export interface ChildProcess {
    stdin: { write(chunk: string, callback?: (error?: Error | null) => void): void };
    stdout: NodeReadable | null;
    stderr: NodeReadable | null;
    kill(): void;
    once(event: "error", listener: (error: Error) => void): void;
    once(event: "exit", listener: (code: number | null) => void): void;
    // Plan 170 §6.1: `close` fires after stdio has drained (`exit` may come first).
    on(event: "close", listener: (code: number | null) => void): this;
    on(event: "error", listener: (error: Error & { code?: string }) => void): this;
  }
  export interface ChildProcessWithoutNullStreams extends ChildProcess {
    // Plan 173 V-15: the sidecar test closes the pipe (stdin EOF) to end the server.
    stdin: { write(chunk: string, callback?: (error?: Error | null) => void): void; end(): void; on(event: "error", listener: (error: Error) => void): void };
    stdout: NodeReadable;
    stderr: NodeReadable;
  }
  // encoding:"buffer" overload first (more specific): stdout/stderr arrive as byte buffers so the
  // caller can decode with the correct codepage (see decodeShellOutput). Real Node Buffers are
  // Uint8Array subclasses with an encoding-aware toString.
  export function execFile(
    file: string,
    args: string[],
    options: { cwd?: string; timeout?: number; maxBuffer?: number; shell?: boolean; detached?: boolean; env?: Record<string, string | undefined>; encoding: "buffer" },
    callback: (error: Error & { code?: number } | null, stdout: Uint8Array & { toString(encoding?: string): string }, stderr: Uint8Array & { toString(encoding?: string): string }) => void
  ): { pid?: number; stdin?: { end(): void } };
  export function execFile(
    file: string,
    args: string[],
    options: { cwd?: string; timeout?: number; maxBuffer?: number; shell?: boolean; detached?: boolean; env?: Record<string, string | undefined> },
    callback: (error: Error & { code?: number } | null, stdout: string, stderr: string) => void
  ): { pid?: number; stdin?: { end(): void } };
  export function spawn(command: string, args?: string[], options?: { cwd?: string; stdio?: string[]; shell?: boolean; env?: NodeJS.ProcessEnv; windowsHide?: boolean }): ChildProcessWithoutNullStreams;
  export function spawnSync(
    file: string,
    args?: string[],
    // `env`/`stdio`/`windowsHide` are real Node options the shim had not modelled;
    // the runtime-capability probe needs all three.
    options?: { cwd?: string; timeout?: number; encoding?: string; env?: Record<string, string | undefined>; stdio?: string; windowsHide?: boolean },
  ): { status: number | null; stdout: string; stderr: string; error?: Error; signal?: string | null };
}

declare module "node:readline" {
  export interface Interface {
    on(event: "line", listener: (line: string) => void): void;
    close(): void;
  }
  export function createInterface(options: { input: unknown }): Interface;
}

declare module "node:dns/promises" {
  export function lookup(hostname: string, options: { all: true; verbatim?: boolean }): Promise<Array<{ address: string; family: number }>>;
}

declare module "node:url" {
  /**
   * Narrow on purpose: only the member `src/` uses. The shim exists so engine
   * code cannot quietly reach for a Node-only API, and a full `URL` surface
   * would defeat that.
   */
  export function pathToFileURL(path: string): { href: string };
}

declare module "node:crypto" {
  export function randomUUID(): string;
  export interface Hash {
    update(data: string, encoding?: string): Hash;
    update(data: Uint8Array): Hash;
    digest(encoding: "hex"): string;
  }
  export function createHash(algorithm: string): Hash;
}

/**
 * Raw DEFLATE, for reading and writing the OOXML (ZIP) packages Cowork
 * exports. Narrow on purpose: only the two raw entry points a ZIP needs, and
 * only over `Uint8Array`, so this stays a codec and not a filesystem.
 */
declare module "node:zlib" {
  export function deflateRawSync(data: Uint8Array): Uint8Array;
  /**
   * `maxOutputLength` makes the decompressor refuse an over-cap stream mid-flight
   * (ERR_BUFFER_TOO_LARGE) instead of allocating the output and letting the
   * caller check afterwards — which is the difference between rejecting a ZIP
   * bomb and materializing one (GUI_Plan 43 §5.2).
   */
  export function inflateRawSync(data: Uint8Array, options?: { maxOutputLength?: number }): Uint8Array;
}

declare module "node:assert/strict" {
  const assert: {
    equal(actual: unknown, expected: unknown, message?: string): void;
    notEqual(actual: unknown, expected: unknown, message?: string): void;
    deepEqual(actual: unknown, expected: unknown, message?: string): void;
    throws(fn: () => unknown, message?: string): void;
    rejects(fn: () => Promise<unknown>, message?: string): Promise<void>;
    ok(value: unknown, message?: string): asserts value;
    match(value: string, regex: RegExp, message?: string): void;
    doesNotMatch(value: string, regex: RegExp, message?: string): void;
  };
  export default assert;
}

declare module "node:test" {
  export default function test(name: string, fn: () => void | Promise<void>): void;
}

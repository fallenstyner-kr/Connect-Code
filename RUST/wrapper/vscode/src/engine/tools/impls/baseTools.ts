/** 로그 계약: 출력 수집 자체의 별도 로그는 없다. 기존 laneEvent와 traceStep(tool/trace)은 유지하며 원본/명령 본문을 새 로그로 추가하지 않는다. 수집 실패는 게이트의 미보관 상태로 알린다. */
import { execFile } from "node:child_process";
import { streamedExecFile } from "./Bash/StreamedExecFile.js";
import { randomUUID } from "node:crypto";
import { mkdir, readFile, readdir, realpath, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { LOGS_DIR_NAME } from "../../runtime/ExecutionLogStore.js";
import { parseUserQuestionInput } from "../UserQuestion.js";
import { applyUnifiedPatch } from "../UnifiedPatch.js";
import { BASE_TOOL_SPECS, type ToolImplementation, type ToolResult } from "../specs.js";
import { classifyBashCommand } from "./Bash/BashValidation.js";
import { classifyAndTokenizeShellFreeCommand, extractCdPrefix } from "./Bash/ShellFreeCommand.js";
import { resolveShellCommand, resolveTokenizedCommand, shellExecExtraOptions, posixOnlyCommandHint, moduleNotFoundHint, watchModeCommandHint, resolveCdTargetCandidates, decodeShellOutput, decodeShellOutputDetailed, killWindowsDescendants, holdsLiveChildHandle, pipelineStoppedBySelectFirst, SELECT_FIRST_EXIT_NOTE, type ShellOutputBytes } from "./Bash/PlatformCommandRunner.js";
import { concatChunks, type SinkWriter } from "../output/ArtifactSink.js";
import { resolveCommandEnvironment } from "./Bash/CommandEnvironment.js";
import { isUnder, isVirtualDataPath, ManagedReadError, readManagedFile, resolveReadablePath, resolveWorkspaceRealPath, type ReadablePath } from "./workspacePathGuard.js";
/*
 * GUI_Plan 46 S5 — 이 파일의 `bash`·`edit_file`은 단위 기능 내부 단계를 로그에 남긴다.
 *
 * 계약(자세한 내용은 `ExecutionTrace.ts` 헤더): 발행은 항상 하고 영속화는
 * `logging.execution.level === "trace"`일 때만 일어난다. `traceStep`은 `void`이며 예외를
 * 삼키므로 계측이 도구의 동작·반환값·실패 여부를 바꾸지 않는다. `detail`에는 요약만 싣고
 * 명령 문자열·파일 본문은 넣지 않는다.
 */
import { traceStep } from "../../runtime/ExecutionTrace.js";
import { decodeLegacyKoreanForDisplay, decodeUtf16ForDisplay, decodeUtf8, detectUtf16, isEditableUtf8Text, nonUtf8EditRefusal } from "../../runtime/Utf8Text.js";
import { commandReachesGithub, githubBlockedMessage } from "../../net/GithubAccess.js";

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

function objectInput(input: unknown): Record<string, unknown> {
  return input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
}

/** Default chunk size (lines) for read_file. Large files are paged so a single read cannot flood context. */
const DEFAULT_READ_MAX_LINES = 2000;

/**
 * Return a line-based chunk of a file's content. With no offset/limit, files up to DEFAULT_READ_MAX_LINES
 * are returned whole; larger files return the first chunk with a truncation header pointing at the next
 * line to read. offset (1-based start line) and limit (max lines) read an explicit window. The return is
 * always a string (content stays string-typed for backward compatibility with consumers that JSON-parse it).
 */
function chunkFileContentByLines(raw: string, offsetInput: unknown, limitInput: unknown): string {
  if (raw.length === 0) return raw;
  const explicitOffset = typeof offsetInput === "number" && offsetInput >= 1 ? Math.floor(offsetInput) : undefined;
  const explicitLimit = typeof limitInput === "number" && limitInput >= 1 ? Math.floor(limitInput) : undefined;
  const lines = raw.split("\n");
  // A trailing newline produces a final empty element — drop it so line counts and the next-offset hint
  // match the file's actual lines (otherwise paging can land on a phantom empty trailing line).
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  const total = lines.length;
  // No paging requested and the file is small enough — return verbatim (no behavior change).
  if (explicitOffset === undefined && explicitLimit === undefined && total <= DEFAULT_READ_MAX_LINES) return raw;
  const start = explicitOffset ? explicitOffset - 1 : 0;
  const limit = explicitLimit ?? DEFAULT_READ_MAX_LINES;
  const end = Math.min(total, start + limit);
  if (start >= total) {
    return `[read_file: offset ${start + 1} is past end of file (${total} lines).]`;
  }
  const body = lines.slice(start, end).join("\n");
  const truncatedTail = end < total;
  const header = truncatedTail
    ? `[file truncated: showing lines ${start + 1}-${end} of ${total}. Call read_file again with offset=${end + 1} to continue.]\n`
    : `[showing lines ${start + 1}-${end} of ${total}.]\n`;
  return header + body;
}

/** read_file 스펙 + `byteOffset`(Plan 169 §5.4, 게이트 켜짐 때만). 원본 스펙은 바꾸지 않는다. */
function readFileSpecWithByteOffset<T extends { inputSchema: unknown; description: string }>(spec: T): T {
  const schema = spec.inputSchema as { properties?: Record<string, unknown> } & Record<string, unknown>;
  return {
    ...spec,
    description: `${spec.description} Each call returns at most a fixed number of bytes; when one line is longer than that, the header gives nextByteOffset — call again with the same offset and byteOffset=<nextByteOffset>.`,
    inputSchema: {
      ...schema,
      properties: {
        ...(schema.properties ?? {}),
        byteOffset: { type: "number", description: "UTF-8 byte position inside the line given by offset, to continue a line that was cut (use nextByteOffset from the header)." },
      },
    },
  };
}

function utf8ByteLength(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

/** UTF-8 `maxBytes` 이하가 되는 앞부분의 글자 수(코드포인트 경계). */
function charsWithinBytes(text: string, maxBytes: number): number {
  let bytes = 0;
  let index = 0;
  while (index < text.length) {
    const code = text.codePointAt(index)!;
    const size = code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
    if (bytes + size > maxBytes) break;
    bytes += size;
    index += code > 0xffff ? 2 : 1;
  }
  return index;
}

/** UTF-8 바이트 위치 → 글자 위치. 코드포인트 중간이면 다음 경계로. */
function charIndexAtByte(text: string, byteOffset: number): number {
  let bytes = 0;
  let index = 0;
  while (index < text.length && bytes < byteOffset) {
    const code = text.codePointAt(index)!;
    bytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
    index += code > 0xffff ? 2 : 1;
  }
  return index;
}

/**
 * 바이트 상한이 있는 청크(Plan 169 §5.4 — 게이트가 켜졌을 때만). 줄 단위 청크(`chunkFileContent`)와 같은 머리말 형식이고 같은 규칙으로
 * 떼어진다(`stripReadChunkHeader` 의 `file truncated:` · `showing lines `). 상한에 닿으면 **줄 경계**에서 멈추고 다음 줄을 알린다. 한 줄이
 * 상한을 넘으면 코드포인트 경계에서 자르고 `lineContinues` · `nextByteOffset`(디코딩본 기준 UTF-8 바이트)을 알린다.
 */
function chunkFileContentCapped(raw: string, offsetInput: unknown, limitInput: unknown, byteOffsetInput: unknown, maxBytes: number): string {
  if (raw.length === 0) return raw;
  const explicitOffset = typeof offsetInput === "number" && offsetInput >= 1 ? Math.floor(offsetInput) : undefined;
  const explicitLimit = typeof limitInput === "number" && limitInput >= 1 ? Math.floor(limitInput) : undefined;
  const byteOffset = typeof byteOffsetInput === "number" && byteOffsetInput > 0 ? Math.floor(byteOffsetInput) : 0;
  const lines = raw.split("\n");
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  const total = lines.length;
  if (explicitOffset === undefined && explicitLimit === undefined && byteOffset === 0 && total <= DEFAULT_READ_MAX_LINES && utf8ByteLength(raw) <= maxBytes) return raw;
  const start = explicitOffset ? explicitOffset - 1 : 0;
  if (start >= total) return `[read_file: offset ${start + 1} is past end of file (${total} lines).]`;
  const limit = explicitLimit ?? DEFAULT_READ_MAX_LINES;

  // 한 줄 안에서 이어 읽기 · 상한보다 긴 첫 줄 — 그 줄의 조각만.
  const firstLine = lines[start]!;
  const firstFrom = charIndexAtByte(firstLine, byteOffset);
  const firstRest = firstLine.slice(firstFrom);
  if (byteOffset > 0 || utf8ByteLength(firstRest) > maxBytes) {
    const lineBytes = utf8ByteLength(firstLine);
    const startByte = utf8ByteLength(firstLine.slice(0, firstFrom));
    const take = charsWithinBytes(firstRest, maxBytes);
    const piece = firstRest.slice(0, take);
    const endByte = startByte + utf8ByteLength(piece);
    if (endByte < lineBytes) {
      return `[file truncated: showing line ${start + 1} bytes ${startByte}-${endByte} of ${lineBytes} (lineContinues=true, nextByteOffset=${endByte}). Call read_file again with offset=${start + 1} and byteOffset=${endByte} to continue.]\n${piece}`;
    }
    return start + 1 < total
      ? `[file truncated: showing line ${start + 1} bytes ${startByte}-${endByte} of ${lineBytes} (end of line) of ${total} lines. Call read_file again with offset=${start + 2} to continue.]\n${piece}`
      : `[showing line ${start + 1} bytes ${startByte}-${endByte} of ${lineBytes} (end of line) of ${total} lines.]\n${piece}`;
  }

  // 줄 경계에서 멈춘다.
  let end = start;
  let bytes = 0;
  while (end < total && end - start < limit) {
    const add = utf8ByteLength(lines[end]!) + (end > start ? 1 : 0);
    if (end > start && bytes + add > maxBytes) break;
    bytes += add;
    end += 1;
  }
  const body = lines.slice(start, end).join("\n");
  if (end < total) {
    const byBytes = end - start < limit;
    return `[file truncated: showing lines ${start + 1}-${end} of ${total}${byBytes ? ` (byte limit ${maxBytes})` : ""}. Call read_file again with offset=${end + 1} to continue.]\n${body}`;
  }
  return `[showing lines ${start + 1}-${end} of ${total}.]\n${body}`;
}

/** Strip a leading read_file chunk header (added by chunkFileContent) so downstream consumers that
 * re-index the content do not embed the truncation/paging instruction as if it were file content. */
export function stripReadChunkHeader(content: string): string {
  // `showing line N bytes …`(한 줄 바이트 조각, Plan 169 §5.4)도 뗀다 — 리뷰 L-1.
  return content.replace(/^\[(?:file truncated:|showing lines? |read_file: offset )[^\]]*\]\n/, "");
}

// Plan 43 §3: the workspace boundary these tools enforce now lives in one module so the native
// filesystem/Office tools enforce the SAME rule rather than each re-implementing it. The functions
// moved verbatim — this file's behavior is unchanged, which the existing base-tool tests prove.

// Default page size for glob when settings/input do not specify one. Configurable via
// settings.tools.glob.maxResults and the glob tool's `limit` input.
const DEFAULT_GLOB_LIMIT = 1000;
// Hard safety ceiling on total matches collected in one walk, independent of page size, to bound
// memory on pathological trees. Pagination cannot reach matches beyond this ceiling.
const WALK_HARD_CEILING = 100_000;

// I-02: stdout/stderr capture cap for the bash tool. The previous 1MB cap made any command that
// emits more than 1MB (large test/build logs) fail with ERR_CHILD_PROCESS_STDIO_MAXBUFFER even
// when it succeeded. 10MB matches the CLI worker's buffer so success is judged by exit code, not
// log volume. Output beyond this still errors (a hard memory bound), which is intentional.
const BASH_MAX_BUFFER = 10 * 1024 * 1024;

// Plan 126.2 (U-02): exit statuses a SHELL uses to report that the requested program does not exist.
// 127 = POSIX sh/bash "command not found"; 9009 = cmd.exe's equivalent.
const SHELL_COMMAND_NOT_FOUND_EXIT_CODES = new Set([127, 9009]);

/**
 * Plan 126.2 (U-02): true when a SHELL-routed command failed because the program does not exist.
 *
 * The errno check that normally detects a spawn failure only fires when we spawned the program
 * ourselves. Through a shell the spawn succeeds — the shell starts fine — and the missing program is
 * reported as the shell's OWN exit status, which otherwise reads as "the program ran and failed" and
 * wrongly earns the fix-loop feedback budget. Exported so the judgement is testable without depending
 * on which shell the host platform picks.
 *
 * A program that genuinely exits 127 is only downgraded from the feedback budget to the strict one,
 * so the ambiguity costs an early stop rather than a retry loop.
 */
export function isShellCommandNotFound(viaShell: boolean, exitCode: number): boolean {
  return viaShell && SHELL_COMMAND_NOT_FOUND_EXIT_CODES.has(exitCode);
}
// Plan 108 (residual gap): execFile's own `maxBuffer` enforcement kills only the direct child (the same
// B-1 gap its `timeout` option had) — a stdio-inherited grandchild would still hold the pipes open. We
// track combined stdout+stderr bytes ourselves (below) and tree-kill through killProcessTree once
// BASH_MAX_BUFFER is exceeded. execFile's own maxBuffer is set to this higher value purely as a
// last-resort memory backstop if our own tracking somehow fails to fire.
const BASH_MAX_BUFFER_BACKSTOP = BASH_MAX_BUFFER * 2;

// F-2 (Plan 84): shared with the execFile `timeout` option below so the timeout note in the error
// message always matches the value that actually triggered the kill.
const BASH_TIMEOUT_MS = 120_000;

// Plan 108 (T-2): grace window after BASH_TIMEOUT_MS before the tool forcibly resolves even if the
// child's process tree has not fully exited. Covers the Windows case (B-1) where a surviving
// grandchild process holds the inherited stdout/stderr pipes open — execFile's completion callback
// waits for those pipes to close and would otherwise never fire, hanging the run indefinitely.
const BASH_HARD_DEADLINE_GRACE_MS = 10_000;
// Plan 117 F-04: after a Stop/abort, force a tool result this long after the kill attempt even if the
// process callback never fires (a surviving descendant holding the pipes). Short so a Stop feels
// responsive, but long enough for a well-behaved process to exit and let execFile's callback win.
const BASH_ABORT_DEADLINE_GRACE_MS = 3_000;

/** The project's hand-written `node:child_process` type shim (src/types/node-shim.d.ts) declares a
 * minimal `ChildProcess` (no `pid`, `kill()` takes no signal, no `stdout`/`stderr` stream access) sized
 * for this file's pre-Plan-108 usage. killProcessTree and the manual maxBuffer tracking below need all
 * of these, so this works against a small local shape instead of widening the shim. */
interface BashChildProcess {
  pid?: number;
  /** 진짜 ChildProcess 는 exit 전까지 `null` 이다 — `holdsLiveChildHandle` 이 본다 (종합 QA 2026-10-17, J-G). */
  exitCode?: number | null;
  signalCode?: string | null;
  kill(signal?: string): void;
  stdout?: { on(event: "data", listener: (chunk: Uint8Array) => void): void; pause?(): void; resume?(): void } | null;
  stderr?: { on(event: "data", listener: (chunk: Uint8Array) => void): void; pause?(): void; resume?(): void } | null;
}

/**
 * Plan 108 (T-1): kill a bash child's ENTIRE process tree, not just the direct child. On Windows the
 * child is `powershell.exe` (see PlatformCommandRunner.ts); killing only that leaves any grandchild it
 * started (npm scripts, dev servers, pytest, …) alive, holding the inherited stdio pipes open forever —
 * execFile's callback then never fires (B-1). `taskkill /T` mirrors the tree-kill SubagentRunner.ts
 * already uses for its own child processes. On POSIX, `process.kill(-pid, …)` targets the whole process
 * group; this only works when the child was spawned with `detached: true` (see the bash execute() call).
 */
function killProcessTree(childProc: BashChildProcess | undefined, platform: "win32" | "posix", signal: string = "SIGTERM"): void {
  const pid = childProc?.pid;
  if (!pid) return;
  if (platform === "win32") {
    execFile("taskkill", ["/PID", String(pid), "/T", "/F"], { timeout: 10000 }, () => undefined);
    return;
  }
  try {
    process.kill(-pid, signal);
  } catch {
    childProc?.kill(signal);
  }
}

// Plan 109/111 (Z-A): track bash-spawned root pids so a background descendant left behind by a
// SUCCESSFULLY completed command (no timeout/abort ever fires for it — Z-1) can still be found later.
// Entries are NOT removed as soon as their own command settles: on Windows, sweeping is only ever done
// in a batched, throttled pass (sweepBashDescendants below) to avoid paying a CIM-enumeration cost on
// every single bash call — an entry has to outlive its own command for the next periodic sweep to have
// something to check.
interface BashRootRecord {
  pid: number;
  spawnedAtMs: number;
  platform: "win32" | "posix";
  /**
   * 명령이 끝난(도구 결과가 정해진) 시각. 없으면 아직 실행 중이다 (종합 QA 2026-10-17, H-3).
   *
   * 종전에는 spawn 때 등록하고 끝나도 표시하지 않아, 600초까지 허용되는 `npm test` 가 도는 중에 주기 청소가 돌면
   * 그 명령의 뿌리와 자식 전부가 `taskkill /F` 를 맞았다. 청소 · flush 는 끝난 뿌리만 본다 — 실행 중인 명령은 자기
   * timeout/abort/하드 데드라인 경로가 책임진다(그 경로는 언제나 결과를 정하므로 끝나지 않는 기록은 없다).
   */
  endedAtMs?: number;
}
/**
 * 키는 `${pid}:${spawnedAtMs}` 다 (종합 QA 2026-10-17, J-G · 독립 검토 r5 LOW). PID 만 키로 쓰면 끝난 A 의 PID 를 보존 기간(10분)
 * 안에 새 명령 B 가 받았을 때 B 의 등록이 A 의 기록을 덮어, A 가 남긴 고아를 다시는 찾지 못했다.
 */
const recentBashRoots = new Map<string, BashRootRecord>();
const bashRootKey = (record: BashRootRecord): string => `${record.pid}:${record.spawnedAtMs}`;
const RECENT_ROOT_RETENTION_MS = 10 * 60 * 1000;
const BASH_JANITOR_INTERVAL_MS = 5 * 60 * 1000;
let bashJanitorTimer: ReturnType<typeof setInterval> | undefined;

function registerBashRoot(pid: number | undefined, platform: "win32" | "posix", spawnedAtMs: number): BashRootRecord | undefined {
  if (!pid) return undefined;
  const record: BashRootRecord = { pid, spawnedAtMs, platform };
  recentBashRoots.set(bashRootKey(record), record);
  pruneStaleBashRoots();
  ensureBashJanitorStarted();
  return record;
}

/** 시험 전용: 실제 bash 없이 뿌리를 등록한다(PID 재사용 같은 경우를 결정적으로 만든다). 돌려준 기록의 `endedAtMs` 를 시험이 정한다. */
export function registerBashRootForTests(pid: number, platform: "win32" | "posix", spawnedAtMs: number): BashRootRecord | undefined {
  return registerBashRoot(pid, platform, spawnedAtMs);
}

function pruneStaleBashRoots(): void {
  // 보존 기간은 끝난 시각부터 센다 — spawn 부터 세면 10분 넘게 도는 명령은 끝나기도 전에 지워져 남긴 고아를 못 찾는다.
  const cutoff = Date.now() - RECENT_ROOT_RETENTION_MS;
  for (const [key, record] of recentBashRoots) {
    if (record.endedAtMs !== undefined && record.endedAtMs < cutoff) recentBashRoots.delete(key);
  }
}

/** 이 PID 를 지금 어떤 프로세스가 쥐고 있는가. `EPERM`(남의 소유)도 살아 있음이다 — 판별이 틀리면 남의 그룹을 친다. */
function isPidAlive(pid: number): boolean {
  try { process.kill(pid, 0); return true; } catch (error) { return (error as { code?: string }).code === "EPERM"; }
}

function ensureBashJanitorStarted(): void {
  if (bashJanitorTimer) return;
  bashJanitorTimer = setInterval(() => { void sweepBashDescendants(); }, BASH_JANITOR_INTERVAL_MS);
  (bashJanitorTimer as unknown as { unref?: () => void }).unref?.();
}

/** Plan 109/111 (Z-C/Z-D): reap any live descendants of tracked bash roots. Covers the success-path
 * orphan case (Z-1) that no timeout/abort ever triggers a kill for — e.g. a PowerShell `Start-Process`
 * or a dev-server that detaches from its caller's stdio and outlives the command that started it. Cheap
 * on POSIX (an existence-scoped process-group kill is a single syscall, a harmless no-op if the group
 * is already empty); batched into ONE CIM snapshot on Windows so that cost is paid once per sweep
 * (every BASH_JANITOR_INTERVAL_MS), not once per command — a per-call Windows sweep would reintroduce
 * the exact latency this plan's L-series items remove. */
async function sweepBashDescendants(options: { snapshotTimeoutMs?: number; retry?: boolean; includeRunning?: boolean } = {}): Promise<boolean> {
  pruneStaleBashRoots();
  // 종합 QA 2026-10-17 (H-3): 끝난 뿌리만 — 실행 중인 명령은 자기 경로가 끝낸다. 예외는 호스트가 내려가는 중이라
  // 그 경로가 더는 돌지 않을 때다(`includeRunning`, extension deactivate).
  const roots = [...recentBashRoots.values()].filter((root) => options.includeRunning || root.endedAtMs !== undefined);
  if (roots.length === 0) return true;
  for (const root of roots) {
    if (root.platform !== "posix") continue;
    // POSIX 도 같은 규칙이다(bash 는 detached 로 띄워 뿌리가 자기 그룹의 리더다). 뿌리는 끝났으므로 그 PID 가 지금 살아
    // 있으면 다른 프로세스가 재사용한 것이다 — 그 프로세스가 같은 번호로 새 그룹을 만들었을 수 있어 그룹 kill 을 하지 않는다.
    // (하드 데드라인이 결과를 정했는데 뿌리가 아직 안 죽은 경우도 여기서 건너뛰지만, 그 그룹은 그때 이미 SIGKILL 을 받았다.)
    if (root.endedAtMs !== undefined && isPidAlive(root.pid)) continue;
    try { process.kill(-root.pid, "SIGTERM"); } catch { /* group already empty/gone */ }
  }
  const win32Roots = roots.filter((root) => root.platform === "win32");
  if (win32Roots.length === 0) return true;
  // 종합 QA 2026-10-17 (BUG-055): 스냅숏을 못 얻어 아무것도 못 본 청소는 성공이 아니다 — 호출자가 알아야 한다.
  return killWindowsDescendants(
    win32Roots.map((root) => ({ pid: root.pid, spawnedAtMs: root.spawnedAtMs })),
    options,
  );
}

/**
 * 종료 시점 flush 의 스냅숏 마감 (2026-09-25, 개선 점검 P2 — 불안정 시험 조사에서 나왔다).
 *
 * 부하에서 Windows 프로세스 스냅숏(PowerShell `Get-CimInstance`)이 주기적 청소의 8초
 * 마감을 넘기면 빈 목록이 돌아오고, 그러면 **아무것도 죽이지 않은 채 성공한 것처럼**
 * 끝났다. 종료 때 부르는 것이니 고아 프로세스가 앱보다 오래 살아남는다.
 *
 * 실측(24코어, 같은 CIM 쿼리):
 *
 *   한가함              약 0.5초
 *   코어 수만큼 바쁨     4.7~5.4초
 *   1.5배 과포화        17~25초    ← 8초 마감 실패, 30초 안
 *   2.0배 과포화        32~39초
 *
 * 전체 시험 스위트에서 이 시험이 흔들린 것이 바로 이것이었다(부하 36개로 결정적으로
 * 재현: 9.8초에 "should have reaped" 로 실패). 아래 주석이 이미 말하듯 종료 시점에는
 * "sweep cost no longer matters" 이므로 이 경로에만 긴 마감을 준다. 주기적 청소는 실행
 * 중에 돌므로 8초 그대로다.
 */
const FLUSH_SNAPSHOT_TIMEOUT_MS = 30_000;

/**
 * 첫 flush 가 스냅숏을 못 얻었을 때의 두 번째 시도 마감 (종합 QA 2026-10-17, BUG-055).
 *
 * 종전에는 한 번 실패해도 뿌리를 지워 버려서, 부하가 2배 넘게 과포화이면 고아가 종료 뒤에도 남았다.
 * 이제 실패한 Windows 뿌리는 지우지 않고 **한 번만** 더 시도한다. 종료 시간은 최악 30 + 20 = 50초로
 * 상한이 있다(루프 없음). 더 길게 잡지 않는 것은 위 2026-09-25 의 이유 그대로다 — 종료를 무한정 붙잡지 않는다.
 */
const FLUSH_RETRY_SNAPSHOT_TIMEOUT_MS = 20_000;

/** Plan 109/111 (Z-A/Z-5): immediate, unthrottled full sweep + registry clear. Used when the host
 * process is about to exit (extension deactivate / CLI run end), where sweep cost no longer matters and
 * waiting for the next periodic janitor tick would let orphans outlive the process that could reap
 * them.
 *
 * 스냅숏을 끝내 못 얻으면 Windows 뿌리는 레지스트리에 남긴다(종합 QA 2026-10-17, BUG-055) — 호스트가 살아
 * 있으면 다음 주기 청소가 다시 본다. 재시도 없이(`retry: false`) 여기서 직접 한 번 더 한다.
 *
 * 기본은 끝난 명령의 뿌리만 본다(종합 QA 2026-10-17, H-3) — 아직 도는 명령은 자기 timeout/abort 경로가 끝낸다.
 * `includeRunning` 은 그 경로가 더는 돌지 않는 호스트 종료(extension deactivate — 실행을 중단하지 않고 내려간다 · CLI 종료,
 * 종합 QA 2026-10-17 J-G) 전용이다. 그때도 뿌리 PID 는 생성 시각이 맞을 때만 죽인다(killWindowsDescendants). */
export async function flushBashChildRegistry(options: { includeRunning?: boolean } = {}): Promise<void> {
  const includeRunning = options.includeRunning === true;
  let swept = await sweepBashDescendants({ snapshotTimeoutMs: FLUSH_SNAPSHOT_TIMEOUT_MS, retry: false, includeRunning });
  if (!swept) swept = await sweepBashDescendants({ snapshotTimeoutMs: FLUSH_RETRY_SNAPSHOT_TIMEOUT_MS, retry: false, includeRunning });
  // 실행 중인 뿌리는 청소하지 않았으므로 지우지도 않는다(종합 QA 2026-10-17, H-3) — 끝난 뒤의 청소가 그 고아를 찾아야 한다.
  for (const [key, root] of recentBashRoots) {
    if (root.endedAtMs === undefined && !includeRunning) continue;
    if (swept || root.platform === "posix") recentBashRoots.delete(key);
  }
}

// F-1 (Plan 104): test/build tool output puts its conclusion (pass/fail summary, failure list) at the
// TAIL of stdout. A head-only truncation shows the model the start of a long run but not the verdict,
// so it re-runs the same command "to check the result" — a tool-call loop. Head+tail truncation keeps
// enough context (the command's early setup output) while guaranteeing the tail survives.
const BASH_STDOUT_HEAD_CHARS = 1536;
const BASH_STDOUT_TAIL_CHARS = 2048;
// stderr is capped much smaller than stdout — it is rarely where a test/build summary lives, and
// large stderr (verbose warnings) previously crowded stdout's tail out of the shared 4KB truncation
// budget applied later in ToolExecutor (S-6 log pollution).
const BASH_STDERR_TAIL_CHARS = 1024;

/** Head+tail truncation: keeps the start (context) and the end (conclusion) of long text, dropping
 * the middle. Returns the original text unchanged when it already fits. */
function truncateHeadTail(text: string, headChars: number, tailChars: number): { text: string; truncated: boolean } {
  if (text.length <= headChars + tailChars) return { text, truncated: false };
  const omitted = text.length - headChars - tailChars;
  const head = headChars > 0 ? text.slice(0, headChars) : "";
  const tail = tailChars > 0 ? text.slice(text.length - tailChars) : "";
  return { text: `${head}\n…[${omitted} chars omitted]…\n${tail}`, truncated: true };
}

function countLines(text: string): number {
  if (!text) return 0;
  const lines = text.split(/\r?\n/);
  return lines[lines.length - 1] === "" ? lines.length - 1 : lines.length;
}

/** Shape bash stdout for delivery to the model: head+tail truncation so a long run's concluding
 * summary always survives, regardless of how much setup/progress output preceded it. */
function shapeStdout(stdout: string): string {
  return truncateHeadTail(stdout, BASH_STDOUT_HEAD_CHARS, BASH_STDOUT_TAIL_CHARS).text;
}

/** Shape bash stderr for delivery to the model: capped to a small tail, and downgraded to a short
 * "last few lines + total count" summary on a successful exit (stderr is then almost always noise —
 * deprecation warnings, progress bars — not a diagnostic the model needs in full). */
/**
 * Node 의 `execFile` 실패 메시지를 읽을 수 있는 한 줄로 줄인다 — 36회차 QA BUG-C.
 *
 * Node 가 만드는 문자열은 `Command failed: <argv 전체>` + 줄바꿈 + **원시 stderr** 다.
 * 그 둘 다 여기서는 해롭다.
 *
 *   - argv 에는 `-EncodedCommand <base64>` 가 통째로 들어간다. 사람에게도 모델에게도
 *     의미가 없고 결과를 길게만 만든다(실측 1,145자 중 대부분).
 *   - 뒤에 붙는 stderr 는 Node 가 **UTF-8 로 디코딩한 바이트**다. 한국어 Windows 의
 *     레거시 코드페이지 오류는 여기서 이미 복구 불가능한 깨진 글자가 되고, PowerShell
 *     오류는 CLIXML 원문 그대로다. 실측에서 도구 카드와 모델이 그 덩어리를 함께 받았다.
 *
 * 둘 다 **이미 더 정확한 형태로 따로 보고된다**: `command` 필드와, `decodeShellOutput`
 * 로 코드페이지·CLIXML 을 푼 `stderr` 필드. 그래서 첫 줄만 남기고 base64 를 접는다.
 * spawn 실패(`spawn xyz ENOENT`)는 원래 한 줄이라 그대로 지나간다 — 그때는 stderr 가
 * 비어 있어 이 한 줄이 유일한 단서다.
 */
export function concisePlatformExecError(message: string | undefined): string {
  if (!message) return "";
  const firstLine = message.split("\n", 1)[0] ?? message;
  return firstLine.replace(/(-EncodedCommand)\s+\S+/i, "$1 …").trim();
}

function shapeStderr(stderr: string, exitOk: boolean): { stderr: string; stderrLineCount: number; stderrTruncated: boolean } {
  if (!stderr) return { stderr: "", stderrLineCount: 0, stderrTruncated: false };
  const stderrLineCount = countLines(stderr);
  if (exitOk) {
    const lastLines = stderr.split(/\r?\n/).slice(-5).join("\n");
    const { text, truncated: tailTruncated } = truncateHeadTail(lastLines, 0, BASH_STDERR_TAIL_CHARS);
    const summarized = stderrLineCount > 5 || tailTruncated;
    return {
      stderr: summarized ? `[stderr: ${stderrLineCount} line(s) total, showing last ${Math.min(5, stderrLineCount)}]\n${text}` : text,
      stderrLineCount,
      stderrTruncated: summarized,
    };
  }
  const { text, truncated } = truncateHeadTail(stderr, 0, BASH_STDERR_TAIL_CHARS);
  return { stderr: text, stderrLineCount, stderrTruncated: truncated };
}

interface WalkResult {
  /** The requested page of matches (sorted, sliced by offset/limit). */
  paths: string[];
  /** True when more matches exist beyond this page (offset+limit < total collected). */
  truncated: boolean;
  /** Total matches collected (capped at WALK_HARD_CEILING). */
  total: number;
  /** The offset this page started at. */
  offset: number;
  /** Offset to pass for the next page, or undefined when this is the last page. */
  nextOffset?: number;
  /** True when the walk hit the hard ceiling and `total` is a floor, not the exact count. */
  capped: boolean;
}

interface WalkOptions {
  /** Max paths to return in this page. Defaults to DEFAULT_GLOB_LIMIT. */
  limit?: number;
  /** Number of leading (sorted) matches to skip — enables paging past `limit`. Default 0. */
  offset?: number;
}

/** Plan 100 (F-1): infrastructure directories that are never useful to `glob`/`grep` results — version
 * control internals, this tool's own runtime state dir, and language package/build caches. Skipping
 * them at traversal time (not just filtering matched files) avoids walking huge trees like `.git/objects`
 * or `node_modules` that previously flooded results with noise and inflated model context for no reason.
 * Exported for the context store's folder index (Plan 170 §6.1) — the same exclusion list, not a copy. */
export const DEFAULT_WALK_IGNORED_DIRS: ReadonlySet<string> = new Set([
  ".git", ".connect-code", "node_modules", "__pycache__", ".pytest_cache", ".mypy_cache", ".venv", "venv", ".tox",
  /*
   * `LOG` joins the list because the execution log moved out of `.connect-code/`
   * on 2026-08-09 and was therefore no longer covered by that entry.
   *
   * This is not tidiness. The log is the record of what the agent just did, and
   * a `glob "**\/*"` that walks into it feeds the agent its own transcript —
   * megabytes of JSONL, every tool call it already made, straight back into the
   * context window. The old path was skipped as a side effect of skipping the
   * runtime directory; keeping that property is part of the move.
   */
  LOGS_DIR_NAME,
]);

/** `tools.grep.maxMatches` 의 기본값(Plan 169 §8). */
export const GREP_DEFAULT_MAX_MATCHES = 500;

/**
 * 파일마다 돌아가며 앞 일치를 하나씩 — `max` 개까지. 한 파일의 일치가 상한을 다 먹어 다른 파일이 보이지 않는 일을 막는다. 고른 뒤에는
 * 원래 순서(파일 · 줄)로 되돌린다.
 */
function roundRobinByFile<T extends { path: string }>(matches: readonly T[], max: number): T[] {
  const byFile = new Map<string, Array<{ item: T; index: number }>>();
  matches.forEach((item, index) => {
    const list = byFile.get(item.path);
    if (list) list.push({ item, index });
    else byFile.set(item.path, [{ item, index }]);
  });
  const queues = [...byFile.values()];
  const picked: Array<{ item: T; index: number }> = [];
  for (let round = 0; picked.length < max; round += 1) {
    let progressed = false;
    for (const queue of queues) {
      if (picked.length >= max) break;
      const next = queue[round];
      if (!next) continue;
      picked.push(next);
      progressed = true;
    }
    if (!progressed) break;
  }
  return picked.sort((a, b) => a.index - b.index).map((entry) => entry.item);
}

/** Backward-compatible helper used by grep: returns ALL matches (up to the hard ceiling), sorted. */
async function walk(root: string, pattern: string): Promise<string[]> {
  return (await collectMatches(root, pattern)).all;
}

/** Walk the tree once, collecting every match (sorted, deduped) up to WALK_HARD_CEILING. */
async function collectMatches(root: string, pattern: string): Promise<{ all: string[]; capped: boolean }> {
  const matcher = fileMatcher(pattern);
  const matches = new Set<string>();
  const visited = new Set<string>();
  const stack = [root];
  let capped = false;
  while (stack.length > 0) {
    if (matches.size >= WALK_HARD_CEILING) { capped = true; break; }
    const base = stack.pop() ?? root;
    const real = await realpath(base).catch(() => base);
    if (visited.has(real)) continue;
    visited.add(real);
    const entries = (await readdir(base, { withFileTypes: true }).catch(() => [])).sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      if (entry.isSymbolicLink()) continue;
      if (entry.isDirectory() && DEFAULT_WALK_IGNORED_DIRS.has(entry.name)) continue;
      const full = path.join(base, entry.name);
      const rel = path.relative(root, full).replace(/\\/g, "/");
      if (entry.isDirectory()) {
        stack.push(full);
        continue;
      }
      if (entry.isFile() && matcher(rel)) matches.add(rel);
      if (matches.size >= WALK_HARD_CEILING) { capped = true; break; }
    }
  }
  return { all: [...matches].sort(), capped };
}

/**
 * Walk the tree and return a single page of matches. Results are sorted (stable across calls), so
 * `offset`/`limit` give deterministic pagination: a caller can read all files in chunks by repeating
 * the call with the returned `nextOffset` until `truncated` is false.
 */
async function walkWithMeta(root: string, pattern: string, opts: WalkOptions = {}): Promise<WalkResult> {
  const limit = Math.max(1, Math.floor(opts.limit ?? DEFAULT_GLOB_LIMIT));
  const offset = Math.max(0, Math.floor(opts.offset ?? 0));
  const { all, capped } = await collectMatches(root, pattern);
  const page = all.slice(offset, offset + limit);
  const consumed = offset + page.length;
  const truncated = consumed < all.length || capped;
  return {
    paths: page,
    truncated,
    total: all.length,
    offset,
    nextOffset: consumed < all.length ? consumed : undefined,
    capped,
  };
}

function fileMatcher(pattern: string): (value: string) => boolean {
  if (!pattern) return () => true;
  if (!/[*?[\]{}]/.test(pattern)) {
    const needle = pattern.toLowerCase();
    return (value) => value.toLowerCase().includes(needle);
  }
  const regex = globToRegex(pattern);
  return (value) => regex.test(value);
}

function globToRegex(pattern: string): RegExp {
  let source = "";
  for (let index = 0; index < pattern.length; index += 1) {
    const char = pattern[index];
    const next = pattern[index + 1];
    if (char === "*" && next === "*") {
      if (pattern[index + 2] === "/") {
        source += "(?:.*/)?";
        index += 2;
      } else {
        source += ".*";
        index += 1;
      }
    } else if (char === "*") source += "[^/]*";
    else if (char === "?") source += "[^/]";
    else source += char.replace(/[.+^${}()|[\]\\]/g, "\\$&");
  }
  return new RegExp(`^${source}$`, "i");
}

async function isProbablyBinary(filePath: string): Promise<boolean> {
  const text = await readFile(filePath, "utf8").catch(() => "");
  return text.includes("\0");
}

interface EditOp {
  search: string;
  replace: string;
  replaceAll?: boolean;
}

function parseEditOps(args: Record<string, unknown>): EditOp[] {
  if (Array.isArray(args.edits)) {
    return (args.edits as unknown[]).map((raw, i) => {
      const o = objectInput(raw);
      if (typeof o.search !== "string" || typeof o.replace !== "string") {
        throw new Error(`edits[${i}]: search and replace must be strings`);
      }
      return { search: o.search, replace: o.replace, replaceAll: o.replaceAll === true };
    });
  }
  if (typeof args.search !== "string" || typeof args.replace !== "string") {
    throw new Error("search and replace must be strings (or provide an `edits` array for a batch of edits)");
  }
  return [{ search: args.search, replace: args.replace, replaceAll: args.replaceAll === true }];
}

// F-3 (Plan 104): bound the cost of the near-match diagnostic below — it runs a similarity comparison
// per candidate line, only on a genuine edit_file failure (not a hot path), but must stay cheap even
// against a huge generated file.
const NEAR_MATCH_MAX_LINES_SCANNED = 5000;
const NEAR_MATCH_MAX_LINE_CHARS = 400;
/** 찾기 실패 안내 창: 가장 가까운 줄 앞뒤 줄 수, 줄 하나 · 창 전체 글자 상한 (2026-10-30). */
const NEAR_MATCH_CONTEXT_LINES = 4;
const NEAR_MATCH_SNIPPET_LINE_CHARS = 240;
const NEAR_MATCH_SNIPPET_MAX_CHARS = 2000;

function levenshtein(a: string, b: string): number {
  if (a === b) return 0;
  if (a.length === 0) return b.length;
  if (b.length === 0) return a.length;
  let prevRow = new Array<number>(b.length + 1);
  for (let j = 0; j <= b.length; j++) prevRow[j] = j;
  for (let i = 1; i <= a.length; i++) {
    const row = new Array<number>(b.length + 1);
    row[0] = i;
    for (let j = 1; j <= b.length; j++) {
      row[j] = a[i - 1] === b[j - 1] ? prevRow[j - 1] : 1 + Math.min(prevRow[j - 1], prevRow[j], row[j - 1]);
    }
    prevRow = row;
  }
  return prevRow[b.length];
}

/** 0..1 similarity (1 = identical). Lines longer than NEAR_MATCH_MAX_LINE_CHARS score 0 (too costly). */
function lineSimilarity(a: string, b: string): number {
  if (a.length > NEAR_MATCH_MAX_LINE_CHARS || b.length > NEAR_MATCH_MAX_LINE_CHARS) return 0;
  const maxLen = Math.max(a.length, b.length, 1);
  return 1 - levenshtein(a, b) / maxLen;
}

/**
 * F-3 (Plan 104): when a search string is not found, point the model at the actual file line closest
 * to what it was looking for (±2 lines of context) instead of leaving it to guess — a failed edit_file
 * that gives no diagnostic beyond "not found" is what previously pushed models toward a full rewrite.
 */
function findNearestLine(fileLines: string[], search: string): { lineNumber: number; snippet: string } | undefined {
  const needle = search.split(/\r?\n/)[0]?.trim();
  if (!needle) return undefined;
  let bestIndex = -1;
  let bestScore = 0;
  const scanLimit = Math.min(fileLines.length, NEAR_MATCH_MAX_LINES_SCANNED);
  for (let i = 0; i < scanLimit; i++) {
    const score = lineSimilarity(fileLines[i].trim(), needle);
    if (score > bestScore) {
      bestScore = score;
      bestIndex = i;
    }
  }
  // A low-similarity "best" match is noise, not a useful hint — require at least half the line to match.
  if (bestIndex < 0 || bestScore < 0.5) return undefined;
  // 2026-10-30 (사용자 보고): ±2 → ±4줄. 실패한 search 의 대부분은 파일의 지금 내용이 아니라 grep · 부분 셸 출력 · 기억에서
  // 만든 것이었다 — 고칠 자리의 앞뒤를 더 보여 준다. 긴 줄은 자르고 창 전체도 상한을 둔다(생성 파일 한 줄이 수천 자일 수 있다).
  const start = Math.max(0, bestIndex - NEAR_MATCH_CONTEXT_LINES);
  const end = Math.min(fileLines.length, bestIndex + NEAR_MATCH_CONTEXT_LINES + 1);
  let snippet = "";
  for (let i = start; i < end; i++) {
    const line = fileLines[i].length > NEAR_MATCH_SNIPPET_LINE_CHARS ? `${fileLines[i].slice(0, NEAR_MATCH_SNIPPET_LINE_CHARS)}… [line truncated]` : fileLines[i];
    const next = `${snippet ? "\n" : ""}${i + 1}: ${line}`;
    if (snippet.length + next.length > NEAR_MATCH_SNIPPET_MAX_CHARS) break;
    snippet += next;
  }
  return { lineNumber: bestIndex + 1, snippet };
}

/** 찾기 실패 뒤 모델에게 주는 다음 행동 (2026-10-30, 사용자 보고) — 실패의 대부분이 지금 내용을 보지 않고 만든 search 였다. */
function rereadInstruction(lineNumber: number | undefined): string {
  // 독립 검토 S4: 지시는 늘 제 줄에서 시작한다(창 뒤에 "\n " 이 붙지 않게). 줄 번호 접두어 언급은 창을 보여 줬을 때만.
  const where = lineNumber !== undefined
    ? `read_file with offset=${Math.max(1, lineNumber - 10)} and limit=30`
    : "read_file (with offset/limit around the region you meant to change)";
  const prefixNote = lineNumber !== undefined ? " (without the \"N: \" line-number prefixes shown above)" : "";
  return `\nNext: re-read the exact current lines with ${where} and copy \`search\` from that output verbatim${prefixNote}. Do not build \`search\` from grep results, partial shell output (Get-Content -Skip/-First, head, sed) or memory. If an earlier edit in this run already changed this region, re-read it before retrying.`;
}

/*
 * 줄 끝 정규화 일치 (2026-10-30, 사용자 보고). 정확 일치(`indexOf`)가 실패했을 때**만** 쓴다 — 정확 일치는 종전과 바이트 단위로 같다.
 *
 * CRLF 파일에 LF 로 보낸 여러 줄 search 는 정확 일치로는 절대 맞지 않았다(read_file 출력에서 `\r` 이 사라지기 쉽다). search 를
 * 파일에 실제로 있는 줄 끝(CRLF · LF) 각각으로 바꿔 찾고, 맞은 자리의 줄 끝으로 replace 도 바꿔 쓴다 — 파일의 줄 끝을 지킨다.
 * 섞인 파일은 두 갈래를 모두 찾는다: 한 갈래의 일치는 그 안의 줄바꿈이 모두 그 한 가지라는 뜻이라, "맞은 구역이 한 가지 줄 끝으로
 * 일관될 때만 정규화" 가 그대로 성립한다. 두 갈래의 일치를 합쳐 세므로 모호성 · replaceAll 규칙이 종전과 같다.
 */
interface EolNormalizedMatch {
  index: number;
  length: number;
  replace: string;
}

type LineEnding = "\r\n" | "\n";

function countLineEndings(text: string): { crlf: number; bareLf: number } {
  let crlf = 0;
  let bareLf = 0;
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) {
    if (i > 0 && text.charCodeAt(i - 1) === 13) crlf += 1;
    else bareLf += 1;
  }
  return { crlf, bareLf };
}

function withLineEnding(text: string, eol: LineEnding): string {
  const lf = text.replace(/\r\n/g, "\n");
  return eol === "\n" ? lf : lf.replace(/\n/g, "\r\n");
}

/** 겹치지 않는 모든 위치 — `buffer.split(needle)` 이 자르는 자리와 같다. */
function nonOverlappingIndices(buffer: string, needle: string): number[] {
  const found: number[] = [];
  if (needle.length === 0) return found;
  for (let i = buffer.indexOf(needle); i >= 0; i = buffer.indexOf(needle, i + needle.length)) found.push(i);
  return found;
}

/** `boundary` 가 `\r` 과 `\n` 사이(CRLF 쌍 안)인가. */
function splitsCrlfPair(buffer: string, boundary: number): boolean {
  return boundary > 0 && boundary < buffer.length && buffer.charCodeAt(boundary - 1) === 13 && buffer.charCodeAt(boundary) === 10;
}

function findEolNormalizedMatches(buffer: string, search: string, replace: string): EolNormalizedMatch[] {
  if (!search.includes("\n")) return [];
  const { crlf, bareLf } = countLineEndings(buffer);
  const matches: EolNormalizedMatch[] = [];
  for (const eol of ["\r\n", "\n"] as const) {
    if (eol === "\r\n" ? crlf === 0 : bareLf === 0) continue;
    const variant = withLineEnding(search, eol);
    if (variant === search) continue; // 정확 일치는 이미 실패했다.
    const variantReplace = withLineEnding(replace, eol);
    for (const index of nonOverlappingIndices(buffer, variant)) {
      // CRLF 쌍 한가운데서 시작하거나 끝나는 일치는 `\r` 이나 `\n` 을 홀로 남긴다 — 그 자리는 일치가 아니다(두 갈래 모두,
      // 독립 검토 S4: "a\r\nb\r\nc\r\n" 에 search "a\nb\r" 가 끝에서 쌍을 갈라 "A\r\nB\nc" 를 만들었다).
      if (splitsCrlfPair(buffer, index) || splitsCrlfPair(buffer, index + variant.length)) continue;
      matches.push({ index, length: variant.length, replace: variantReplace });
    }
  }
  matches.sort((a, b) => a.index - b.index);
  const nonOverlapping: EolNormalizedMatch[] = [];
  let end = -1;
  for (const match of matches) {
    if (match.index < end) continue;
    nonOverlapping.push(match);
    end = match.index + match.length;
  }
  return nonOverlapping;
}

/** 일치 자리가 든 줄의 줄 끝 (2026-11-04 QA BUG-012). 마지막 줄이면 앞 줄의 끝이다. 파일에 줄바꿈이 없거나 CRLF 쌍을 가르는 일치면 `undefined`. */
function lineEndingAt(buffer: string, index: number, length: number): LineEnding | undefined {
  if (splitsCrlfPair(buffer, index) || splitsCrlfPair(buffer, index + length)) return undefined;
  const after = buffer.indexOf("\n", index + length);
  if (after >= 0) return after > 0 && buffer.charCodeAt(after - 1) === 13 ? "\r\n" : "\n";
  const before = index > 0 ? buffer.lastIndexOf("\n", index - 1) : -1;
  if (before < 0) return undefined;
  return before > 0 && buffer.charCodeAt(before - 1) === 13 ? "\r\n" : "\n";
}

/**
 * 정확 일치에서 replace 를 그 자리의 줄 끝으로 맞춘다.
 * 실측(1.7.6): 한 줄 search + 여러 줄 replace 가 CRLF 파일에 `a\r\nx\ny\r\n` 를 썼다(스텁 9/9, 실모델 3/4). 줄 끝 정규화 경로만 맞추고 있었다.
 * search 에 줄바꿈이 있으면 그 줄 끝이 곧 일치한 자리의 줄 끝이다. 단 search 와 replace 가 줄 끝만 다르면 줄 끝을 바꾸려는 편집이므로 보낸 바이트 그대로 쓴다.
 * 줄 수가 같으면 줄별로 맞춘다 — 섞인 자리를 하나로 고르면 모델이 건드리지 않은 줄 끝이 바뀐다(2차 검토 L2). 줄 수가 다르면 줄이 대응하지 않으므로 search 의 CRLF 유무로 고른다.
 */
function replaceWithLocalLineEnding(buffer: string, index: number, search: string, replace: string): string {
  if (!replace.includes("\n")) return replace;
  if (!search.includes("\n")) {
    const eol = lineEndingAt(buffer, index, search.length);
    return eol ? withLineEnding(replace, eol) : replace;
  }
  if (withLineEnding(search, "\n") === withLineEnding(replace, "\n")) return replace;
  // CRLF 쌍을 가르는 일치는 어느 줄 끝도 그 자리의 것이 아니다 — `lineEndingAt` 과 같은 판단이다.
  if (splitsCrlfPair(buffer, index) || splitsCrlfPair(buffer, index + search.length)) return replace;
  const searchEols = search.match(/\r?\n/g) ?? [];
  const replaceLines = replace.split(/\r?\n/);
  if (searchEols.length === replaceLines.length - 1) return replaceLines.map((line, position) => line + (searchEols[position] ?? "")).join("");
  return withLineEnding(replace, search.includes("\r\n") ? "\r\n" : "\n");
}

function spliceEolMatches(buffer: string, matches: readonly EolNormalizedMatch[]): string {
  let out = "";
  let cursor = 0;
  for (const match of matches) {
    out += buffer.slice(cursor, match.index) + match.replace;
    cursor = match.index + match.length;
  }
  return out + buffer.slice(cursor);
}

/*
 * 이미 적용된 편집 인식 (2026-10-30, 사용자 보고). search 를 (정규화로도) 찾지 못했는데 replace 가 이미 파일에 있으면, 같은 편집을
 * 다시 보낸 것이다(실측: 실패 중 18건 이상). 오탐을 막는 규칙:
 *   - replace 가 비었거나 공백뿐이면(삭제) 절대 적용됨으로 보지 않는다 — "없다" 는 어디에나 성립한다.
 *   - replace 가 사소하면(글자가 있는 줄 2줄 미만이거나 공백 아닌 글자 40자 미만) 보지 않는다 — `x = 2` 같은 글은 우연히 있다(아래 독립 검토 후속).
 *   - 단일 편집은 replace 가 **정확히 한 번** 있어야 한다(정확 + 줄 끝 정규화 합산). 여러 번이면 어느 것이 이 편집인지 모른다.
 *     replaceAll 은 한 번 이상이면 된다 — 남은 search 가 0 이고 결과가 있다는 뜻이다.
 *   - "replace 가 search 를 포함" 하는 편집(앵커 뒤에 덧붙이기)은 따로 막을 필요가 없다: replace 가 있으면 그 안의 search 도
 *     있으므로 이 자리에 오지 않는다.
 */
/*
 * 독립 검토 후속 (2026-10-30, REQUEST CHANGES S2/S3). 실측 오탐: 2줄 `"  return x;\n}"` · 닫는 괄호 쌍 `"    }\n  }"` · 다른 곳에 있던
 * 46자 로그 한 줄 · 무관한 2줄 블록이 모두 "이미 적용됨" 으로 성공했고 진짜 대상은 그대로였다. 규칙을 조인다:
 *   - 사소함 판정이 OR 에서 AND 로: 글자(문자 · 숫자)가 있는 줄 2줄 이상 **그리고** 공백 아닌 글자 40자 이상. 괄호 · 구두점뿐인 줄은 세지 않는다.
 *   - 위치 확인: search 의 첫 (공백 아닌) 줄과 닮은 줄(유사도 ≥ 0.8)이 replace 가 있는 자리(± 2줄) **밖에서** 그 안의 가장 닮은 줄만큼
 *     또는 더 닮게 있으면, 고치려던 옛 대상이 아직 남아 있다는 뜻이다 → 적용됨이 아니다(평소의 찾기 실패 안내로 간다).
 *   - 호출 쪽은 원본(이 호출 전 내용)과 지금 버퍼 **둘 다** 에서 이 판정을 요구한다 — 같은 배치의 앞 op 가 만든 글은 "이미 있던" 것이 아니다.
 */
const ALREADY_APPLIED_MIN_NONBLANK_LINES = 2;
const ALREADY_APPLIED_MIN_NONSPACE_CHARS = 40;
const ALREADY_APPLIED_STALE_SIMILARITY = 0.8;
const ALREADY_APPLIED_SPAN_SLACK_LINES = 2;

function lineNumberAt(buffer: string, index: number): number {
  let line = 0;
  for (let i = buffer.indexOf("\n"); i >= 0 && i < index; i = buffer.indexOf("\n", i + 1)) line += 1;
  return line;
}

function isEditAlreadyApplied(buffer: string, op: EditOp): boolean {
  if (op.replace.trim().length === 0) return false;
  const wordLines = op.replace.split(/\r?\n/).filter((line) => /[\p{L}\p{N}]/u.test(line)).length;
  const nonSpaceChars = op.replace.replace(/\s/g, "").length;
  if (wordLines < ALREADY_APPLIED_MIN_NONBLANK_LINES || nonSpaceChars < ALREADY_APPLIED_MIN_NONSPACE_CHARS) return false;
  const exact = nonOverlappingIndices(buffer, op.replace).map((index) => ({ index, length: op.replace.length }));
  const occurrences = [...exact, ...findEolNormalizedMatches(buffer, op.replace, "")];
  if (!(op.replaceAll ? occurrences.length >= 1 : occurrences.length === 1)) return false;
  // 위치 확인 — search 의 첫 줄과 가장 닮은 줄이 replace 자리 밖에 있으면 옛 대상이 남아 있다.
  const needle = op.search.split(/\r?\n/).map((line) => line.trim()).find((line) => line.length > 0);
  if (!needle) return true;
  /*
   * 위치를 확인할 수 없으면 적용됨이 아니다 (재검토 S4) — 비교 상한을 넘는 첫 줄(`lineSimilarity` 가 0 을 낸다)이나 스캔 상한을 넘는
   * 파일에서는 옛 대상이 남아 있는지 볼 수 없다. 종전처럼 찾기 실패로 둔다.
   */
  if (needle.length > NEAR_MATCH_MAX_LINE_CHARS) return false;
  const spans = occurrences.map((match) => {
    const first = lineNumberAt(buffer, match.index);
    const last = first + (buffer.slice(match.index, match.index + match.length).match(/\n/g)?.length ?? 0);
    return [first - ALREADY_APPLIED_SPAN_SLACK_LINES, last + ALREADY_APPLIED_SPAN_SLACK_LINES] as const;
  });
  const lines = buffer.split(/\r?\n/);
  if (lines.length > NEAR_MATCH_MAX_LINES_SCANNED) return false;
  let bestInside = 0;
  let bestOutside = 0;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    // 길이 차이만으로 유사도 < 0.8 이 확정되는 줄은 Levenshtein 을 돌리지 않는다 (재검토 S3 — 긴 줄 파일에서 수 초).
    if (Math.abs(line.length - needle.length) > (1 - ALREADY_APPLIED_STALE_SIMILARITY) * Math.max(line.length, needle.length)) continue;
    const score = lineSimilarity(line, needle);
    if (spans.some(([from, to]) => i >= from && i <= to)) bestInside = Math.max(bestInside, score);
    else bestOutside = Math.max(bestOutside, score);
  }
  return !(bestOutside >= ALREADY_APPLIED_STALE_SIMILARITY && bestOutside >= bestInside);
}

/**
 * `readFileByteOffset`(Plan 169 §5.4 — 도구 출력 게이트가 켜졌을 때만): read_file 입력 스키마에 선택 인자 `byteOffset`(그 줄 안의 UTF-8
 * 바이트 위치)을 더한다. 없으면 스키마가 수정 전과 같다.
 */
export function createBaseTools(options: { readFileByteOffset?: boolean } = {}): ToolImplementation[] {
  const byName: Record<string, (typeof BASE_TOOL_SPECS)[number]> = Object.fromEntries(BASE_TOOL_SPECS.map((spec) => [spec.name, spec]));
  if (options.readFileByteOffset && byName.read_file) byName.read_file = readFileSpecWithByteOffset(byName.read_file);
  const spec = (name: string) => {
    const found = byName[name];
    if (!found) throw new Error(`Missing base tool spec: ${name}`);
    return found;
  };
  return [
    {
      spec: spec("read_file"),
      async execute(input, context) {
        const args = objectInput(input);
        const filePath = typeof args.path === "string" ? args.path : "";
        let readable: ReadablePath;
        try {
          // 1.8.0 S5: the read-only `connect-data:` exception is taken here on purpose; write_file / edit_file below do not take it.
          readable = await resolveReadablePath(context, filePath);
        } catch (error) {
          if (error instanceof Error && (error as { code?: string }).code === "ENOENT") {
            return { ok: false, content: isVirtualDataPath(filePath)
              ? `File not found: ${filePath}.`
              : `File not found: ${filePath}. Use glob to list workspace files and find the correct path.` };
          }
          if (error instanceof ManagedReadError) return { ok: false, content: `${error.message} (path: ${filePath})` };
          throw error;
        }
        // Workspace paths: `readFile` as before. App data: read through a verified handle (review M1), errors carry a code, no path.
        let bytes: Buffer;
        try {
          bytes = await readManagedFile(context, readable);
        } catch (error) {
          if (readable.virtual && error instanceof ManagedReadError) return { ok: false, content: `${error.message} (path: ${filePath})` };
          throw error;
        }
        // Plan 169 §5.4: 게이트가 켜졌을 때만 호출당 바이트 상한(`readFileMaxBytes`). 없으면 지금처럼 줄 단위 청크만.
        const maxBytes = context.readFileMaxBytes;
        const chunkFileContent = (raw: string, offset: unknown, limit: unknown): string => (maxBytes && maxBytes > 0
          ? chunkFileContentCapped(raw, offset, limit, args.byteOffset, maxBytes)
          : chunkFileContentByLines(raw, offset, limit));
        if (isEditableUtf8Text(bytes)) return { ok: true, content: chunkFileContent(decodeUtf8(bytes), args.offset, args.limit) };
        // UTF-16(BOM 이 있거나 모양이 분명한 것)은 그 인코딩으로 풀어 보여 준다 — 읽기 전용 (독립 검토 review18-data 6).
        const utf16 = detectUtf16(bytes);
        if (utf16) {
          const notice = `[read_file: ${filePath} is ${utf16 === "utf-16le" ? "UTF-16 LE" : "UTF-16 BE"}, not UTF-8 — shown decoded for reading only. edit_file and patch_file will refuse to edit it (write_file may still replace the whole file). / UTF-16 파일이라 읽기 전용으로 보여 줍니다.]\n`;
          return { ok: true, content: notice + chunkFileContent(decodeUtf16ForDisplay(bytes, utf16), args.offset, args.limit) };
        }
        /*
         * UTF-8 이 아닌 파일 (2026-10-22 QA 후속, C-BUG-001). 종전에는 깨진 글자(U+FFFD)를 아무 말 없이 돌려줘, 모델이 그것을 원본으로
         * 알고 편집했다. 이제 그 사실을 맨 앞에 말하고, EUC-KR/CP949 로 풀리면 읽을 수 있게 그 글자로 보여 준다 — 읽기 전용이다.
         */
        const legacy = decodeLegacyKoreanForDisplay(bytes);
        const notice = legacy !== undefined
          ? `[read_file: ${filePath} is not UTF-8 — it decodes as EUC-KR/CP949 and is shown that way for reading only. edit_file and patch_file will refuse to edit it (write_file may still replace the whole file); convert it to UTF-8 first with the user's approval, or ask the user to edit it. / UTF-8 이 아닌 파일(EUC-KR/CP949)이라 읽기 전용으로 보여 줍니다.]\n`
          : `[read_file: ${filePath} is not valid UTF-8 (a binary file or an unknown encoding) — invalid bytes are shown as U+FFFD. edit_file and patch_file will refuse to edit it (write_file may still replace the whole file). / UTF-8 이 아닌 파일이라 편집 도구가 바꾸지 않습니다.]\n`;
        return { ok: true, content: notice + chunkFileContent(legacy ?? decodeUtf8(bytes), args.offset, args.limit) };
      },
    },
    {
      spec: spec("write_file"),
      async execute(input, context) {
        const args = objectInput(input);
        if (typeof args.content !== "string") throw new Error("content must be a string");
        const target = await resolveWorkspaceRealPath(context.workspaceRoot, args.path, "write");
        // F-4 (Plan 104): report whether this call replaced an existing file (and its prior size) so an
        // overwrite's blast radius is visible in the event log instead of looking like a new file write.
        const existingStat = await stat(target).catch(() => undefined);
        /*
         * UTF-8 이 아닌 기존 파일의 **통째 교체는 허용한다** (2026-10-22 QA 후속, 출시 판정 리뷰 review20-final 2). 한때 거절했지만 그것은
         * HEAD 에서 되던 의도적인 교체(PowerShell 5.1 `>` 가 만든 UTF-16 · CP949 파일을 새 UTF-8 내용으로)를 막았다. 조용한 손상의 위험은
         * 부분 편집(edit_file · patch_file — 문자열 왕복이 나머지 바이트를 U+FFFD 로 바꾼다)에 있고 그 거절은 그대로다. 통째 교체는 새 내용
         * 전부를 모델이 정했고, 되돌리기 저장소는 이제 원본 바이트를 그대로 담는다. 그래서 막지 않고 결과에 그 사실을 적는다. 먼저 읽기(신선도)는
         * 실행기 규칙 그대로다.
         */
        let replacedNonUtf8 = false;
        if (existingStat?.isFile()) {
          const existing = await readFile(target).catch(() => undefined);
          replacedNonUtf8 = existing !== undefined && !isEditableUtf8Text(existing);
        }
        await mkdir(path.dirname(target), { recursive: true });
        await writeFileAtomic(target, args.content);
        // 바이트다 — `bytesBefore`(stat 의 크기)와 같은 단위 (C-BUG-008). 종전 `content.length` 는 UTF-16 문자 수라 한글이 1/3 로 보였다.
        const bytesAfter = Buffer.byteLength(args.content, "utf8");
        const undoNote = context.settings?.undo.enabled === false ? "" : " /undo restores the original bytes.";
        return {
          ok: true,
          content: {
            path: path.relative(context.workspaceRoot, target),
            bytes: bytesAfter,
            ...(existingStat ? { replacedExisting: true, bytesBefore: existingStat.size, bytesAfter } : {}),
            ...(replacedNonUtf8
              ? { warning: `The original file was not UTF-8 text (for example EUC-KR/CP949, UTF-16 or binary); it was replaced and the new content is saved as UTF-8.${undoNote}` }
              : {}),
          },
        };
      },
    },
    {
      spec: spec("edit_file"),
      async execute(input, context) {
        const args = objectInput(input);
        const ops = parseEditOps(args);
        const filePath = typeof args.path === "string" ? args.path : "";
        let target: string;
        try {
          target = await resolveWorkspaceRealPath(context.workspaceRoot, filePath, "read");
        } catch (error) {
          if (error instanceof Error && (error as { code?: string }).code === "ENOENT") {
            return { ok: false, content: `Target file does not exist: ${filePath}. edit_file modifies existing files only; use write_file to create a new file, or glob to locate the correct path.` };
          }
          throw error;
        }
        // 바이트로 읽어 UTF-8 인지 먼저 본다 (2026-10-22 QA 후속, C-BUG-001). 아니면 문자열로 고쳐 쓰는 순간 원본이 U+FFFD 로 깨진다 —
        // 종전에는 그렇게 깨고 성공을 보고했다(실측: CP949 60B → 102B). 유효한 UTF-8 은 문자열 왕복이 바이트를 그대로 지킨다(BOM · CRLF 포함).
        const originalBytes = await readFile(target);
        if (!isEditableUtf8Text(originalBytes)) {
          traceStep(context, "edit_file", "read-original", { status: "not-utf8" });
          return { ok: false, content: nonUtf8EditRefusal("edit_file", filePath) };
        }
        const original = decodeUtf8(originalBytes);
        traceStep(context, "edit_file", "read-original", { status: "ok", detail: `${ops.length} op(s), ${original.length} chars` });
        // F-3 (Plan 104): apply every op to an in-memory buffer first; only write once, and only if ALL
        // ops succeed. A batch that fails partway previously left the file half-applied ("문법 깨짐"),
        // which then pushed the model toward a full rewrite. Nothing on disk changes until the loop
        // below completes without throwing.
        let buffer = original;
        let totalReplacements = 0;
        const eolNormalized: number[] = [];
        const alreadyApplied: number[] = [];
        for (let i = 0; i < ops.length; i++) {
          const op = ops[i];
          const label = ops.length > 1 ? `edits[${i}]` : "search text";
          const index = buffer.indexOf(op.search);
          if (index < 0) {
            // 2026-10-30: 정확 일치가 없을 때만 줄 끝을 맞춰 다시 찾는다(위 findEolNormalizedMatches).
            const normalized = findEolNormalizedMatches(buffer, op.search, op.replace);
            if (normalized.length > 1 && !op.replaceAll) {
              traceStep(context, "edit_file", `op[${i}]`, { status: "ambiguous", detail: "eol-normalized" });
              throw new Error(`${label} matches multiple locations in ${filePath} — no changes were applied. Provide longer context to make it unique, or pass replaceAll=true to apply globally.`);
            }
            if (normalized.length > 0) {
              buffer = spliceEolMatches(buffer, normalized);
              totalReplacements += normalized.length;
              eolNormalized.push(i);
              traceStep(context, "edit_file", `op[${i}]`, { status: "applied", detail: `replacements=${totalReplacements} (eol-normalized)${op.replaceAll ? " (replaceAll)" : ""}` });
              continue;
            }
            // 원본(이 호출 전)과 지금 버퍼 둘 다 — 같은 배치의 앞 op 가 만든 글을 "이미 적용됨" 으로 보지 않는다(독립 검토 S3, 순서 의존).
            if (isEditAlreadyApplied(original, op) && (buffer === original || isEditAlreadyApplied(buffer, op))) {
              alreadyApplied.push(i);
              traceStep(context, "edit_file", `op[${i}]`, { status: "already-applied" });
              continue;
            }
            // GUI_Plan 46 S5: 어느 op에서 멈췄는지 남긴다. 배치 편집이 실패하면 오류 메시지는
            // 마지막 하나만 말하므로, 앞의 op들이 성공했는지가 로그에만 남는다.
            traceStep(context, "edit_file", `op[${i}]`, { status: "not-found" });
            const near = findNearestLine(buffer.split(/\r?\n/), op.search);
            const hint = near ? ` Closest match in the file is around line ${near.lineNumber}:\n${near.snippet}` : "";
            throw new Error(`${label} not found in ${filePath} — no changes were applied.${hint}${rereadInstruction(near?.lineNumber)}`);
          }
          const secondIndex = buffer.indexOf(op.search, index + op.search.length);
          if (secondIndex >= 0 && !op.replaceAll) {
            traceStep(context, "edit_file", `op[${i}]`, { status: "ambiguous" });
            throw new Error(`${label} matches multiple locations in ${filePath} — no changes were applied. Provide longer context to make it unique, or pass replaceAll=true to apply globally.`);
          }
          // 일치한 자리의 줄 끝에 replace 를 맞춘다(2026-11-04 QA BUG-012). 위치마다 따로 — 줄 끝이 섞인 파일에서 자리마다 다르다.
          const indices = op.replaceAll ? nonOverlappingIndices(buffer, op.search) : [index];
          buffer = spliceEolMatches(buffer, indices.map((at) => ({ index: at, length: op.search.length, replace: replaceWithLocalLineEnding(buffer, at, op.search, op.replace) })));
          totalReplacements += indices.length;
          traceStep(context, "edit_file", `op[${i}]`, { status: "applied", detail: `replacements=${totalReplacements}${op.replaceAll ? " (replaceAll)" : ""}` });
        }
        const relativePath = path.relative(context.workspaceRoot, target);
        const labelOf = (i: number) => (ops.length > 1 ? `edits[${i}]` : "the edit");
        const notes: string[] = [];
        if (eolNormalized.length > 0) {
          notes.push(`${eolNormalized.map(labelOf).join(", ")} matched only after normalizing line endings (the file's line endings were kept).`);
        }
        if (alreadyApplied.length > 0) {
          notes.push(`${alreadyApplied.map(labelOf).join(", ")}: search text not found, but the replace text is already present in ${relativePath} — treated as already applied, nothing changed for ${alreadyApplied.length === 1 ? "it" : "them"}. If that is not what you meant, re-read the file with read_file before editing again.`);
        }
        const extra = {
          ...(eolNormalized.length > 0 ? { eolNormalized } : {}),
          ...(alreadyApplied.length > 0 ? { alreadyApplied } : {}),
          ...(notes.length > 0 ? { note: notes.join(" ") } : {}),
        };
        // 모두 이미 적용됐으면(바뀐 것이 없으면) 쓰지 않는다 — mtime · 바이트가 그대로이고, 되돌리기 추적의 전 · 후 해시가 같아
        // 바뀐 파일로 남지 않는다(RunUndoManager `entryChanged` · runChangeSummary `unchangedByHash`).
        // 기준은 "적용한 치환이 0" 이다(= 모든 op 가 이미 적용) — search === replace 인 정확 일치 편집은 종전처럼 쓴다.
        if (totalReplacements === 0) {
          traceStep(context, "edit_file", "write-atomic", { status: "skipped", detail: "no change (already applied)" });
          return { ok: true, content: { path: relativePath, replacements: totalReplacements, edits: ops.length, ...extra } };
        }
        await writeFileAtomic(target, buffer);
        // 쓰기 성공 후에 남긴다 — 이 줄이 없으면 "적용은 됐는데 저장에서 실패"와
        // "적용까지 다 됐다"를 로그로 구분할 수 없다.
        traceStep(context, "edit_file", "write-atomic", { status: "ok", detail: `${buffer.length} chars` });
        return { ok: true, content: { path: relativePath, replacements: totalReplacements, edits: ops.length, ...extra } };
      },
    },
    {
      spec: spec("patch_file"),
      async execute(input, context): Promise<ToolResult> {
        const patch = objectInput(input).patch;
        if (typeof patch !== "string" || patch.length === 0) throw new Error("patch must be a non-empty string");
        return { ok: true, content: await applyUnifiedPatch(context.workspaceRoot, patch) };
      },
    },
    {
      spec: spec("glob"),
      async execute(input, context) {
        const args = objectInput(input);
        const pattern = args.pattern;
        // Page size: explicit `limit` input wins, else the configured default, else 1000.
        const configuredLimit = context.settings?.tools.glob.maxResults ?? DEFAULT_GLOB_LIMIT;
        const limit = typeof args.limit === "number" && Number.isFinite(args.limit) && args.limit > 0
          ? Math.floor(args.limit)
          : configuredLimit;
        const offset = typeof args.offset === "number" && Number.isFinite(args.offset) && args.offset > 0
          ? Math.floor(args.offset)
          : 0;
        const result = await walkWithMeta(context.workspaceRoot, typeof pattern === "string" ? pattern : "", { limit, offset });
        return {
          ok: true,
          content: {
            paths: result.paths,
            truncated: result.truncated,
            limit,
            offset: result.offset,
            total: result.total,
            // When truncated, the agent can call glob again with this offset to read the next page.
            nextOffset: result.nextOffset,
            // True only if the walk hit the hard safety ceiling (very large trees); `total` is then a floor.
            capped: result.capped,
          },
        };
      },
    },
    {
      spec: spec("grep"),
      async execute(input, context) {
        const pattern = objectInput(input).pattern;
        if (typeof pattern !== "string" || pattern.length === 0) throw new Error("pattern must be a non-empty string");
        const files = await walk(context.workspaceRoot, "");
        const truncated = files.length > 300;
        const matches: Array<{ path: string; line: number; text: string }> = [];
        for (const file of files.slice(0, 300)) {
          const fullPath = path.join(context.workspaceRoot, file);
          if (await isProbablyBinary(fullPath)) continue;
          const text = await readFile(fullPath, "utf8").catch(() => "");
          text.split(/\r?\n/).forEach((line, index) => {
            if (line.includes(pattern)) matches.push({ path: file, line: index + 1, text: line });
          });
        }
        const base = { matches, truncated, scanned: Math.min(files.length, 300), totalFiles: files.length, mode: "substring" };
        /*
         * 일치 수 상한 (Plan 169 §5.4 — 게이트와 독립인 결함 수정, Plan 166 D-14 예외). 상한이 없어 일치 10,000건이 그대로 모델로 갔다.
         * 상한 이하는 결과가 수정 전과 같다. 넘으면 파일마다 돌아가며 앞 일치를 고르고(어느 파일도 빠지지 않게) 총수를 알린다. 게이트가
         * 켜져 있으면(`artifactSink`) 전체 목록을 원본으로 흘린다 — 게이트가 저장 판정 · 보관을 한다.
         */
        const maxMatches = context.settings?.tools.grep?.maxMatches ?? GREP_DEFAULT_MAX_MATCHES;
        if (matches.length <= maxMatches) return { ok: true, content: base };
        if (context.artifactSink) {
          const writer = context.artifactSink.open("result", { mime: "application/json" });
          await writer.write(new TextEncoder().encode(JSON.stringify(base)));
          await writer.close();
        }
        return { ok: true, content: { ...base, matches: roundRobinByFile(matches, maxMatches), totalMatches: matches.length, matchesTruncated: true } };
      },
    },
    {
      spec: spec("bash"),
      async execute(input, context) {
        // Plan 109/111 (L-E): total wall time for this call, merged into the result content in
        // finish() below — separates "the command itself was slow" from undo-scan overhead (which
        // ToolExecutor reports separately as overheadMs) when a user/model asks "why is this slow".
        const toolStartedAt = Date.now();
        const rawCommand = objectInput(input).command;
        if (typeof rawCommand !== "string" || rawCommand.length === 0) throw new Error("command must be a non-empty string");
        /*
         * GitHub 접근은 기본 꺼짐 (105회차 사용자 지시).
         *
         * `web_fetch` 만 막으면 문이 하나 열린 채로 남는다 — `gh`, `curl github.com`,
         * 그리고 GitHub 원격으로의 `git push` 가 여기로 나간다. 판정은 두 게이트가 같은
         * `GithubAccess` 를 부른다(§9: 게이트가 둘이면 판정은 하나여야 한다).
         *
         * `settings` 가 없는 직접 호출(테스트 등)에서는 막지 않는다 — 정책은 설정이 있을 때만
         * 뜻이 있고, 없는 곳에서 임의로 막으면 도구가 호스트마다 다르게 동작한다.
         */
        if (context.settings && !context.settings.integrations.github.enabled
            && commandReachesGithub(rawCommand, context.workspaceRoot)) {
          return { ok: false, content: { error: githubBlockedMessage("this shell command") } };
        }
        // Plan 108 (T-4): a per-call `timeout` (seconds) overrides the configured default so a genuinely
        // long-running command (e.g. this repo's own multi-minute test suite) doesn't get force-killed
        // at a fixed 120s. Falls back to tools.bash.timeoutMs, then to BASH_TIMEOUT_MS when settings are
        // entirely absent (e.g. a direct test call).
        const requestedTimeoutSec = objectInput(input).timeout;
        const effectiveTimeoutMs = typeof requestedTimeoutSec === "number" && Number.isFinite(requestedTimeoutSec)
          ? Math.min(600_000, Math.max(10_000, Math.round(requestedTimeoutSec * 1000)))
          : (context.settings?.tools.bash.timeoutMs ?? BASH_TIMEOUT_MS);
        // Models commonly prefix commands with `cd <workspace-abs-path> && <cmd>` because they are
        // told the workspace's absolute path. The `&&` would otherwise be rejected, looping forever.
        // Strip a leading `cd <dir> && ...` when <dir> resolves inside the workspace, and run the
        // remaining command with cwd set to that directory. This is safe: the boundary check ensures
        // the target stays inside the workspace, and only a single leading cd is consumed.
        let command = rawCommand;
        let effectiveCwd = context.workspaceRoot;
        const env = resolveCommandEnvironment(context.settings);
        const cdPrefix = extractCdPrefix(rawCommand);
        if (cdPrefix) {
          const candidates = resolveCdTargetCandidates(context.workspaceRoot, cdPrefix.dir, env.platform);
          for (const resolvedDir of candidates) {
            const rel = path.relative(context.workspaceRoot, resolvedDir);
            const insideWorkspace = rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
            if (!insideWorkspace) continue;
            const realDir = await realpath(resolvedDir).catch(() => undefined);
            const realRoot = await realpath(context.workspaceRoot).catch(() => path.resolve(context.workspaceRoot));
            if (realDir && isUnder(realRoot, realDir)) {
              command = cdPrefix.rest;
              effectiveCwd = resolvedDir;
              break;
            }
          }
        }
        /*
         * GUI_Plan 46 S5 파일럿 — bash 는 실사용 2위(측정: 1,168회)이고 실패 원인이 가장
         * 불투명한 도구다. 명령이 셸을 타는지, cd 접두가 벗겨졌는지, 어느 lane으로 분류됐는지가
         * 종전에는 최종 오류 문자열에만 압축되어 있었다.
         *
         * 명령 문자열 자체는 남기지 않는다 — 인자에 자격증명이 실릴 수 있고, 마스킹은 최후
         * 방어선이지 허가가 아니다(§2 D-6). 대신 길이·분류·모드만 남긴다.
         */
        traceStep(context, "bash", "resolve-cwd", {
          status: "ok",
          detail: `${cdPrefix ? "cd-prefix stripped, " : ""}cwd=${path.relative(context.workspaceRoot, effectiveCwd) || "."}`,
        });
        const classified = classifyBashCommand(command, { workspaceRoot: effectiveCwd, environment: env });
        traceStep(context, "bash", "classify", { status: classified.lane, detail: classified.reason });
        const dedupKey = `${context.runId ?? "tool"}:bash:${Buffer.from(command).toString("base64url").slice(0, 24)}`;
        context.emit?.({ type: "laneEvent", timestamp: new Date().toISOString(), runId: context.runId ?? "tool", dedupKey, title: "Bash validation", kind: "bash", status: "started", detail: classified.reason, lane: classified.lane });
        // Plan 98: NO shell-character blocking. Anything the shell-free tokenizer can't turn into a clean
        // argv (metacharacters, pipes, `&&`/`||`, `;`, `$(...)`/backtick substitution, background `&`, or
        // a `critical` command) is routed through the configured shell (Windows→PowerShell, mac/linux→sh)
        // instead of being refused. The safety gate is entirely PermissionPolicy: classifyBashCommand →
        // `critical` → approval prompt. (Replaces Plan 95's tool-level `bash refused` + injection guard.)
        const tokens = classifyAndTokenizeShellFreeCommand(command, effectiveCwd, { platform: env.platform });
        // 원문도 넘긴다 — cmdlet 인자에 PowerShell 식이 있으면 토큰을 따옴표로 감싸지 않고 원문을 셸로 보낸다(QA1029 F). 분류는 위에서 같은 원문으로 끝났다.
        const resolved = tokens.ok ? resolveTokenizedCommand(tokens.tokens, env, command) : resolveShellCommand(command, env);
        // "셸 없이 argv로 실행" vs "셸 경유"는 인용·이스케이프 동작이 완전히 달라 실패 원인의
        // 절반을 설명한다. 명령 내용 대신 어느 경로였는지와 길이만 남긴다.
        traceStep(context, "bash", "spawn", {
          status: tokens.ok ? "argv" : "shell",
          detail: `timeout=${effectiveTimeoutMs}ms, commandChars=${command.length}`,
        });
        /*
         * Plan 169 §5.4 1단계: 도구 출력 게이트가 켜져 있으면(`artifactSink`) stdout · stderr 의 원래 바이트를 따로 흘린다. execFile ·
         * 10 MB 상한은 그대로다. 받은 조각의 참조만 붙잡는다(execFile 이 같은 Buffer 를 받는다 — 복사가 아니다). 강제 결과(abort 유예 ·
         * 하드 데드라인)도 받은 부분을 같은 경로로 넘기고 모델에도 그 부분을 보인다. sink 가 없으면 아래는 모두 건너뛴다(바이트 동일).
         */
        const sink = context.artifactSink;
        const captureLimit = sink?.streaming ? sink.captureLimitBytes ?? BASH_MAX_BUFFER : BASH_MAX_BUFFER;
        const runner = sink?.streaming ? streamedExecFile : execFile;
        const decodeForSink = (bytes: Uint8Array) => decodeShellOutputDetailed(Buffer.from(bytes) as unknown as ShellOutputBytes);
        const stdoutWriter: SinkWriter | undefined = sink?.open("stdout", { mime: "text/plain", decode: decodeForSink });
        const stderrWriter: SinkWriter | undefined = sink?.open("stderr", { mime: "text/plain", decode: decodeForSink });
        const partialStdout: Uint8Array[] = [];
        const partialStderr: Uint8Array[] = [];
        const partialText = (chunks: Uint8Array[]): string => (chunks.length === 0 ? "" : decodeForSink(concatChunks(chunks)).text);
        return new Promise<ToolResult>((resolve) => {
          let childProc: BashChildProcess | undefined;
          let rootRecord: BashRootRecord | undefined;
          let settled = false;
          // Plan 108 (T-1): our own timer replaces execFile's built-in `timeout` option so the kill goes
          // through killProcessTree (whole process tree) instead of Node's default (direct child only,
          // which on Windows is powershell.exe — see killProcessTree's doc comment for why that hangs).
          let timedOutByUs = false;
          // Plan 108 (residual gap): mirrors timedOutByUs for the output-volume case — see
          // BASH_MAX_BUFFER_BACKSTOP's doc comment for why execFile's own maxBuffer isn't tree-aware.
          let bufferExceededByUs = false;
          let outputBytes = 0;
          // Plan 117 F-04: an abort schedules its OWN short hard deadline (below), independent of the
          // command's original timeout — otherwise a Stop of a long-timeout command whose grandchild
          // keeps the stdout/stderr pipes open would wait until the ORIGINAL timeout's hard deadline
          // (minutes away) before finish() fired, since execFile's callback only fires on pipe `close`.
          let abortDeadlineTimer: ReturnType<typeof setTimeout> | undefined;
          const clearTimers = (): void => {
            clearTimeout(softTimeoutTimer);
            clearTimeout(hardDeadlineTimer);
            if (abortDeadlineTimer) clearTimeout(abortDeadlineTimer);
          };
          // Plan 108 (T-2): single settle point so the hard deadline below and the execFile callback can
          // race safely — whichever resolves first wins, and the other becomes a no-op. Also detaches
          // the abort listener below: `request.abortSignal` is the whole RUN's signal, long-lived across
          // every tool call in it, not just this one. Node's own ChildProcess.kill() is safe to call
          // after the process has already exited (a documented no-op), but killProcessTree's taskkill/
          // process.kill(-pid) act on a bare pid — if left attached, a LATER abort (e.g. the user cancels
          // after this bash call already finished) would fire this stale listener and could target a pid
          // the OS has since reused for an unrelated process.
          const finish = (result: ToolResult): void => {
            if (settled) return;
            settled = true;
            clearTimers();
            context.abortSignal?.removeEventListener("abort", onAbort);
            // 종합 QA 2026-10-17 (H-3): 이제부터 청소 대상이다 — 그 전에는 주기 청소 · flush 가 이 명령을 건드리지 않는다.
            if (rootRecord) rootRecord.endedAtMs = Date.now();
            // Plan 109/111 (Z-C): settle-time descendant cleanup for the success path (Z-1) — no
            // timeout/abort ever fires a kill for a command that exits cleanly but leaves a detached
            // background descendant behind. POSIX is cheap enough (a single existence-scoped syscall,
            // harmless no-op if the group is already empty) to do unconditionally here; Windows relies
            // on the throttled janitor sweep (sweepBashDescendants) instead of paying a CIM-enumeration
            // cost on every single bash call.
            if (env.platform === "posix" && childProc?.pid) {
              try { process.kill(-childProc.pid, "SIGTERM"); } catch { /* group already empty/gone */ }
            }
            // Plan 169: 받은 원본을 닫는다(동기로 표시된다 — 결과보다 먼저). 10 MB 상한으로 **실제로 끊겼으면**(kill 이 닿아 실패로 끝남)
            // 원본도 잘렸다고 표시한다. 상한을 넘었어도 kill 전에 정상 종료했으면 받은 것이 전부다.
            const cutByLimit = bufferExceededByUs && !result.ok;
            stdoutWriter?.close({ truncatedRaw: cutByLimit }).catch(() => undefined);
            stderrWriter?.close({ truncatedRaw: cutByLimit }).catch(() => undefined);
            resolve({
              ...result,
              content: result.content && typeof result.content === "object"
                ? { ...(result.content as Record<string, unknown>), elapsedMs: Date.now() - toolStartedAt }
                : result.content,
            });
          };
          const onAbort = (): void => {
            // G-3: SIGTERM first, then escalate to SIGKILL if the command ignores it (e.g. a process
            // trapping SIGTERM). Plan 108 (T-1): both go through killProcessTree so an abort also reaps
            // the whole tree, not just the direct child.
            killProcessTree(childProc, env.platform, "SIGTERM");
            const killTimer = setTimeout(() => {
              killProcessTree(childProc, env.platform, "SIGKILL");
            }, 3000);
            (killTimer as unknown as { unref?: () => void }).unref?.();
            // Plan 117 F-04: guarantee this tool settles within a short grace of the ABORT (not the
            // original command timeout). If execFile's callback never fires — a surviving descendant is
            // holding the pipes — force a result so a Stop is never left waiting minutes for the
            // original hard deadline. finish() is idempotent (settled guard), so racing the callback and
            // the SIGKILL escalation above is safe.
            if (!abortDeadlineTimer && !settled) {
              abortDeadlineTimer = setTimeout(() => {
                if (env.platform === "win32" && childProc?.pid) {
                  void killWindowsDescendants([{ pid: childProc.pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(childProc) }]);
                }
                finish({
                  ok: false,
                  content: {
                    command,
                    shell: resolved.viaShell ? "shell" : "execFile",
                    exitCode: -1,
                    stdout: sink ? shapeStdout(partialText(partialStdout)) : "",
                    stderr: sink ? shapeStderr(partialText(partialStderr), false).stderr : "",
                    timedOut: false,
                    aborted: true,
                    ...(sink ? { partialOutput: true } : {}),
                    error: "command aborted; its process (tree) did not release its pipes within the abort grace, so a result was forced to avoid an indefinite hang",
                  },
                });
              }, BASH_ABORT_DEADLINE_GRACE_MS);
              (abortDeadlineTimer as unknown as { unref?: () => void }).unref?.();
            }
          };
          // Plan 109/111 (Z-B): captured before spawn so the hard-deadline handler below can pass it to
          // killWindowsDescendants' PID-reuse guard (a live process is only a descendant if it was
          // created at or after this moment).
          const spawnedAtMs = Date.now();
          // encoding:"buffer" + decodeShellOutput: on localized Windows, cmd.exe builtin errors arrive
          // in the legacy OEM codepage; decoded blindly as UTF-8 they become unreadable mojibake and
          // the model retries the same failing command (an observed tool-call loop driver).
          childProc = runner(resolved.file, resolved.args, {
            cwd: effectiveCwd,
            maxBuffer: BASH_MAX_BUFFER_BACKSTOP,
            shell: false,
            encoding: "buffer",
            // Plan 108 (T-1): detached on POSIX makes the child the leader of its own process group so
            // killProcessTree can signal the whole tree via `process.kill(-pid, …)`. Windows has no
            // process-group signaling equivalent; its tree-kill goes through `taskkill /T` instead, so
            // detached is skipped there (and would only add an unwanted new console/session there).
            ...(env.platform === "posix" ? { detached: true } : {}),
            /*
             * 1.7.4 재검증 VSCODE-R-002: 셸 없이 띄우는 python(`python -c "print('파이썬 한글')"`)은 PowerShell 래퍼의 `PYTHONIOENCODING` 을 받지 못해
             * 파이프에 ANSI(CP949)로 썼고, VS Code(Intl 로캘 en)의 디코더가 windows-1252 로 풀어 `ÆÄÀÌ½ã ÇÑ±Û` 가 됐다. 모든 경로에서 비었을 때만
             * `utf-8` 로 준다 — 표준 입출력만 바꾸고 파일 열기 기본값(`PYTHONUTF8`)은 건드리지 않는다. 디코더 쪽도 실제 ANSI 코드페이지를 쓰게 고쳤다.
             */
            ...(env.platform === "win32" && !process.env.PYTHONIOENCODING ? { env: { ...process.env, PYTHONIOENCODING: "utf-8" } } : {}),
            ...shellExecExtraOptions(resolved, env.platform),
          }, (error, stdoutBytes, stderrBytes) => {
            if (!error && sink?.streaming && bufferExceededByUs) error = Object.assign(new Error("capture limit exceeded"), { code: 1 });
            const stdout = decodeShellOutput(stdoutBytes);
            const stderr = decodeShellOutput(stderrBytes);
            // F-2 (Plan 84): distinguish OUR timeout/abort kill from any other failure so "Exit: unknown"
            // is never the only information the user/model gets for a hung or cancelled command.
            const timedOut = timedOutByUs || Boolean((error as { killed?: boolean } | null)?.killed);
            // 2026-10-29: `Select-Object -First N` 이 앞 명령을 멈춰 생긴 -1 은 실패가 아니라 "모름" 이다(`pipelineStoppedBySelectFirst`).
            // 우리가 끊은 것(시간 초과 · 출력 상한 · 취소)은 그대로 실패다.
            const exitUnknown = Boolean(error) && resolved.viaShell && !timedOut && !bufferExceededByUs && !context.abortSignal?.aborted
              && pipelineStoppedBySelectFirst(command, (error as { code?: unknown } | null)?.code, env.shell, stdout, stderr);
            if (exitUnknown) error = null;
            context.emit?.({ type: "laneEvent", timestamp: new Date().toISOString(), runId: context.runId ?? "tool", dedupKey, title: "Bash validation", kind: "bash", status: error ? "failed" : "completed", detail: classified.reason, lane: classified.lane });
            // Surface the actual failure reason on error. Without this, a command that fails with no
            // stdout/stderr (e.g. a POSIX-only `2>/dev/null`/`ls` run on Windows cmd.exe, or ENOENT)
            // returned an empty result with no message — the model could not tell WHY it failed and
            // would repeat the identical failing command, driving an auto-continue loop. The `error`
            // field gives toolResultMessage something to relay so the model can adapt.
            // Plan 64 (RC-2): make the message non-opaque — note when no output was captured and add a
            // Windows hint when a POSIX-only command (ls/cat/rm/…) was used so "Exit: unknown" never recurs.
            let errorMessage: string | undefined;
            if (error) {
              // G-1 (Plan 78): prefer the Windows POSIX-command hint; otherwise, when a python -m/pytest
              // style command failed (often with no output), point at the missing module + venv fix so
              // the model installs it instead of re-running the same failing command. Plan 108 (T-5):
              // on an actual timeout, also flag a persistent dev-server/watch-mode command so the model
              // doesn't just retry the identical command into the same timeout.
              const hint = posixOnlyCommandHint(command, env.platform)
                ?? moduleNotFoundHint(command, stdout, stderr)
                ?? (timedOutByUs ? watchModeCommandHint(command) : undefined);
              const noOutput = !stdout && !stderr ? " (no output captured)" : "";
              const timeoutNote = timedOutByUs
                ? ` (timed out after ${effectiveTimeoutMs}ms)`
                : bufferExceededByUs
                  ? sink?.streaming ? ` (output exceeded the ${Math.round(captureLimit / (1024 * 1024))}MB capture limit)` : ` (output exceeded the ${Math.round(BASH_MAX_BUFFER / (1024 * 1024))}MB max buffer)`
                  : timedOut
                    ? " (timed out)"
                    : "";
              errorMessage = `${concisePlatformExecError(error.message) || "command failed"}${timeoutNote}${noOutput}${hint ? `\nHint: ${hint}` : ""}`;
            }
            // F-1 (Plan 104): shape stdout/stderr for the model AFTER hints above already inspected the
            // full untruncated text — exitCode/command/timedOut are never subject to truncation.
            // 종료 코드를 모를 때는 진단을 마지막 5줄로 줄이지 않는다 — 실패였을 수도 있다.
            const shapedStderr = shapeStderr(stderr, !error && !exitUnknown);
            const resolvedExitCode = typeof error?.code === "number" ? error.code : (error ? 1 : 0);
            finish({
              ok: !error,
              content: {
                command,
                shell: resolved.viaShell ? "shell" : "execFile",
                // 어느 셸이 파이프를 돌렸나 (2026-10-30) — PowerShell 은 네이티브 명령의 종료 코드를 지키고 POSIX 셸은 마지막 단계의 것을
                // 낸다. 런타임의 test/build 진전 판정(`isRealTestBuildPass`)이 출력 꼬리가 붙은 통과를 믿을지 이것으로 정한다.
                ...(resolved.viaShell ? { shellKind: env.shell } : {}),
                // 모르는 종료 코드는 0 이 아니라 null 이다 — 화면은 "unknown" 으로, 통과 판정은 "unverified" 로 읽는다.
                exitCode: exitUnknown ? null : resolvedExitCode,
                ...(exitUnknown ? { exitCodeUnknown: true, note: SELECT_FIRST_EXIT_NOTE } : {}),
                // Plan 126.1 (T-01): "the program ran and exited non-zero" (fix-loop feedback) and "the
                // command could not be started" (a malfunction) were indistinguishable downstream,
                // because the exitCode above flattens BOTH to a number — execFile reports a numeric
                // `code` only for a real exit, while a spawn failure carries a string errno
                // (ENOENT/EACCES/...) that falls through to the `error ? 1 : 0` branch. Report the
                // distinction explicitly so the runtime's failure budget can rely on it instead of
                // inferring "did it run" from the command's name.
                // Plan 126.2 (U-02): also covers the shell-routed form — see isShellCommandNotFound.
                spawnFailed:
                  typeof (error as { code?: unknown } | undefined)?.code === "string" ||
                  (Boolean(error) && isShellCommandNotFound(resolved.viaShell, resolvedExitCode)),
                stdout: shapeStdout(stdout),
                stderr: shapedStderr.stderr,
                stderrLineCount: shapedStderr.stderrLineCount,
                stderrTruncated: shapedStderr.stderrTruncated,
                timedOut,
                // Plan 169 V-07: abort 뒤 유예 안에 콜백이 먼저 끝난 경로도 취소였음을 말한다 — 게이트가 켜졌을 때만(꺼짐은 바이트 동일).
                ...(sink && context.abortSignal?.aborted && !timedOutByUs ? { aborted: true } : {}),
                ...(errorMessage ? { error: errorMessage } : {}),
              },
            });
          }) as unknown as BashChildProcess;
          // Plan 109/111 (Z-A): register so a background descendant left behind by a successful
          // completion (Z-1 — no timeout/abort ever fires for that case) can still be reaped by the
          // periodic janitor sweep or an explicit flush (extension deactivate / CLI exit).
          rootRecord = registerBashRoot(childProc.pid, env.platform, spawnedAtMs);
          // Plan 108 (residual gap): track combined stdout+stderr bytes ourselves so a maxBuffer-style
          // overflow also goes through killProcessTree (whole tree) instead of execFile's own internal
          // maxBuffer handling, which only ever kills the direct child (see BASH_MAX_BUFFER_BACKSTOP).
          const onOutputData = (chunk: Uint8Array): void => {
            outputBytes += chunk.length;
            if (outputBytes > captureLimit && !bufferExceededByUs && !timedOutByUs) {
              bufferExceededByUs = true;
              killProcessTree(childProc, env.platform, "SIGTERM");
            }
          };
          childProc.stdout?.on("data", onOutputData);
          childProc.stderr?.on("data", onOutputData);
          if (sink) {
            childProc.stdout?.on("data", (chunk) => {
              if (settled) return;
              if (!sink.streaming || partialStdout.reduce((sum, piece) => sum + piece.length, 0) < 65536) partialStdout.push(chunk);
              if (sink.streaming) childProc?.stdout?.pause?.();
              void stdoutWriter?.write(chunk).catch(() => undefined).finally(() => childProc?.stdout?.resume?.());
            });
            childProc.stderr?.on("data", (chunk) => {
              if (settled) return;
              if (!sink.streaming || partialStderr.reduce((sum, piece) => sum + piece.length, 0) < 65536) partialStderr.push(chunk);
              if (sink.streaming) childProc?.stderr?.pause?.();
              void stderrWriter?.write(chunk).catch(() => undefined).finally(() => childProc?.stderr?.resume?.());
            });
          }
          const softTimeoutTimer = setTimeout(() => {
            timedOutByUs = true;
            killProcessTree(childProc, env.platform, "SIGTERM");
            // Plan 109/111 (Z-E): escalate to SIGKILL if the tree ignores SIGTERM, mirroring onAbort's
            // own escalation below — previously only the abort path had this, so a POSIX process
            // trapping SIGTERM could survive a timeout indefinitely (Windows already uses taskkill /F,
            // so this only matters on POSIX).
            const escalateTimer = setTimeout(() => {
              killProcessTree(childProc, env.platform, "SIGKILL");
            }, 3000);
            (escalateTimer as unknown as { unref?: () => void }).unref?.();
          }, effectiveTimeoutMs);
          (softTimeoutTimer as unknown as { unref?: () => void }).unref?.();
          // Plan 108 (T-2): hard deadline — guarantees this tool ALWAYS resolves. If the tree-kill above
          // still leaves a pipe-holding descendant alive (kill racing the OS, or a process ignoring the
          // signal), execFile's callback waits on `close` and would otherwise hang indefinitely (B-1).
          const hardDeadlineTimer = setTimeout(() => {
            // Plan 109/111 (Z-B): one more kill attempt before forcing a result. Reaching this point
            // means the soft-timeout tree-kill above already failed to make execFile's callback fire
            // within the grace window — on Windows this is usually Z-4 (the direct child died before
            // `taskkill /T` ran, so its tree-walk found nothing while a grandchild holding the pipes
            // survived); killWindowsDescendants can still find it via the CIM ppid snapshot. Fire-and-
            // forget: the hard deadline's whole purpose is to resolve promptly, so this must not delay
            // finish() below.
            // 종합 QA 2026-10-17 (J-G): 뿌리가 hung 이면(Node 가 아직 exit 를 못 봤으면) 생성 시각 없이 트리째 죽인다 — liveHandle.
            if (env.platform === "win32" && childProc?.pid) {
              void killWindowsDescendants([{ pid: childProc.pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(childProc) }]);
            } else {
              killProcessTree(childProc, env.platform, "SIGKILL");
            }
            finish({
              ok: false,
              content: {
                command,
                shell: resolved.viaShell ? "shell" : "execFile",
                exitCode: -1,
                stdout: sink ? shapeStdout(partialText(partialStdout)) : "",
                stderr: sink ? shapeStderr(partialText(partialStderr), false).stderr : "",
                timedOut: true,
                ...(sink ? { partialOutput: true } : {}),
                error: `command timed out after ${effectiveTimeoutMs}ms and its process (tree) did not exit in time; forcing a result to avoid an indefinite hang`,
              },
            });
          }, effectiveTimeoutMs + BASH_HARD_DEADLINE_GRACE_MS);
          (hardDeadlineTimer as unknown as { unref?: () => void }).unref?.();
          context.abortSignal?.addEventListener("abort", onAbort, { once: true });
        });
      },
    },
    {
      spec: spec("todo_write"),
      async execute(input) {
        return { ok: true, content: { items: objectInput(input).items ?? [] } };
      },
    },
    {
      spec: spec("ask_user_question"),
      async execute(input, context) {
        if (context.askUserQuestion) {
          const parsed = parseUserQuestionInput(input);
          const answer = await context.askUserQuestion({ ...parsed, questionId: "direct-question", toolCallId: "direct" });
          return answer.answered ? { ok: true, content: { answer: answer.answer ?? "", source: answer.source ?? "host" } } : { ok: false, content: answer.reason };
        }
        return { ok: false, content: "Host must handle interactive questions." };
      },
    },
  ];
}

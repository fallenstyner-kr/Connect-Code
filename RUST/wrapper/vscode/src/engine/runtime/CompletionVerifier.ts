import { execFile } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import * as path from "node:path";
import type { CompletionVerificationSettings } from "../../config/schema.js";
import { classifyAndTokenizeShellFreeCommand } from "../tools/impls/Bash/ShellFreeCommand.js";
import { collectChangeMetadata } from "./ChangeMetadataGit.js";
import { resolveTierCommand, selectVerificationTier, type VerificationTier } from "./VerificationTier.js";
import { currentPlatform, holdsLiveChildHandle, killProcessTree, killWindowsDescendants, moduleNotFoundHint, resolveShellCommand, resolveTokenizedCommand, shellExecExtraOptions } from "../tools/impls/Bash/PlatformCommandRunner.js";

// Plan 108 (follow-up): grace window after the verifier's own timeout before the promise forcibly
// resolves even if the process tree has not fully exited — mirrors the bash tool's hard deadline.
const VERIFIER_HARD_DEADLINE_GRACE_MS = 10_000;

export interface StructuredTestSummary {
  runner: "pytest" | "jest" | "go" | "node" | "unknown";
  failed?: number;
  passed?: number;
}

export interface CompletionVerificationSnapshot {
  command: string;
  failed?: number;
  passed?: number;
  exitOk: boolean;
  output: string;
  runnable: boolean;
}

export interface CompletionVerificationResult extends CompletionVerificationSnapshot {
  configured: boolean;
  ok: boolean;
  summary: StructuredTestSummary;
}

/**
 * Plan 153 §4-D: 설정된 등급 명령이 있을 때만 등급을 고른다.
 *
 * 하나도 없으면 `undefined` 를 돌려주고, 호출부는 예전 경로를 그대로 탄다 — 이 기능은
 * 켜는 쪽이 명시적이어야 한다.
 */
async function selectTieredVerification(
  settings: CompletionVerificationSettings,
  workspaceRoot: string,
): Promise<{ command: string; effectiveTier: VerificationTier; reasons: string[] } | undefined> {
  const commands = {
    light: settings.lightCommand,
    standard: detectCanonicalCommand(workspaceRoot, settings.command),
    thorough: settings.thoroughCommand,
  };
  if (!commands.light && !commands.thorough) return undefined;

  const change = await collectChangeMetadata(workspaceRoot);
  const decision = selectVerificationTier(change);
  const resolved = resolveTierCommand(decision.tier, commands);
  if (!resolved.command) return undefined;
  return {
    command: resolved.command,
    effectiveTier: resolved.effectiveTier,
    reasons: [...decision.reasons, ...resolved.reasons],
  };
}

export function detectCanonicalCommand(workspaceRoot: string, configuredCommand?: string): string | undefined {
  const explicit = configuredCommand?.trim();
  if (explicit) return explicit;

  const packageJsonPath = path.join(workspaceRoot, "package.json");
  if (existsSync(packageJsonPath)) {
    try {
      const parsed = JSON.parse(readFileSync(packageJsonPath, "utf8")) as { scripts?: Record<string, unknown> };
      if (typeof parsed.scripts?.test === "string" && parsed.scripts.test.trim()) return "npm test";
    } catch {
      // Ignore malformed package.json here; the regular project build/test path will surface it.
    }
  }

  const testsDir = ["tests", "test"].find((dir) => existsSync(path.join(workspaceRoot, dir)));
  const hasPytestConfig = ["pytest.ini", "pyproject.toml", "setup.cfg"].some((file) => {
    const filePath = path.join(workspaceRoot, file);
    if (!existsSync(filePath)) return false;
    if (file === "pytest.ini") return true;
    const text = readFileSync(filePath, "utf8");
    return /\bpytest\b|\[tool\.pytest/i.test(text);
  });
  if ((hasPytestConfig || testsDir) && projectHasPythonFiles(workspaceRoot)) {
    return testsDir ? `python -m pytest ${testsDir}` : "python -m pytest";
  }

  if (existsSync(path.join(workspaceRoot, "Cargo.toml"))) return "cargo test";
  if (existsSync(path.join(workspaceRoot, "go.mod"))) return "go test ./...";
  return undefined;
}

export async function captureCompletionBaseline(
  settings: CompletionVerificationSettings,
  workspaceRoot: string,
  maxOutputBytes = 4000,
): Promise<CompletionVerificationSnapshot | undefined> {
  if (!settings.enabled || settings.mode !== "no-regression") return undefined;
  const command = detectCanonicalCommand(workspaceRoot, settings.command);
  if (!command) return undefined;
  const result = await runCompletionVerifier(command, workspaceRoot, settings, maxOutputBytes);
  if (!result.configured || !result.runnable) return undefined;
  return {
    command: result.command,
    failed: result.failed,
    passed: result.passed,
    exitOk: result.exitOk,
    output: result.output,
    runnable: result.runnable,
  };
}

export async function runConfiguredCompletionVerifier(
  settings: CompletionVerificationSettings,
  workspaceRoot: string,
  baseline?: CompletionVerificationSnapshot,
  maxOutputBytes = 4000,
  signal?: AbortSignal,
): Promise<CompletionVerificationResult> {
  if (!settings.enabled) return unconfiguredResult();
  /*
   * Plan 153 §4-D — 변경 크기에 맞춰 검증 명령을 고른다.
   *
   * 등급 명령을 **하나도 설정하지 않으면 이 블록은 아무 일도 하지 않는다**: `tiered` 가
   * undefined 로 나가고 아래 경로가 예전 그대로 돈다. 판정 기능이 기본으로 켜져서 누군가의
   * 검증을 조용히 가볍게 만드는 일이 없어야 한다.
   *
   * 고른 이유(그리고 등급이 **내려갔다면 내려간 사실**)는 검증 출력 앞에 붙는다. 그 한 줄이
   * 없으면 이 기능은 조용히 검증을 줄이는 장치가 된다.
   */
  const tiered = await selectTieredVerification(settings, workspaceRoot);
  const command = tiered?.command ?? detectCanonicalCommand(workspaceRoot, settings.command);
  if (!command) return unconfiguredResult();
  const current = await runCompletionVerifier(command, workspaceRoot, settings, maxOutputBytes, signal);
  if (tiered) {
    current.output = `[verification tier ${tiered.effectiveTier}] ${tiered.reasons.join(" · ")}
${current.output}`;
  }
  if (!current.configured || !current.runnable) return current;
  if (settings.mode === "no-regression" && baseline?.command === command && typeof baseline.failed === "number" && typeof current.failed === "number") {
    return {
      ...current,
      ok: current.failed <= baseline.failed,
      output: `${current.output}${current.failed > baseline.failed ? `\nCompletion verification regression: failed count increased ${baseline.failed} -> ${current.failed}.` : ""}`,
    };
  }
  return current;
}

export async function runCompletionVerifier(
  command: string,
  workspaceRoot: string,
  settings: Pick<CompletionVerificationSettings, "timeoutMs">,
  maxOutputBytes = 4000,
  signal?: AbortSignal,
): Promise<CompletionVerificationResult> {
  const tokens = classifyAndTokenizeShellFreeCommand(command, workspaceRoot, { allowPipeAndRedirect: true, allowAndSequence: true });
  if (!tokens.ok) {
    return {
      configured: true,
      command,
      ok: false,
      exitOk: false,
      runnable: false,
      output: `completion verifier refused: ${tokens.reason}`,
      summary: { runner: "unknown" },
    };
  }
  if (!tokens.tokens.length) {
    return {
      configured: true,
      command,
      ok: false,
      exitOk: false,
      runnable: false,
      output: "completion verifier command is empty",
      summary: { runner: "unknown" },
    };
  }
  const isShellWrapped = tokens.tokens[0] === "sh" && tokens.tokens[1] === "-c";
  const resolved = isShellWrapped ? resolveShellCommand(command) : resolveTokenizedCommand(tokens.tokens);
  const { file, args } = resolved;
  const timeout = Math.max(1000, settings.timeoutMs);
  const bufferCap = Math.max(maxOutputBytes * 2, 64 * 1024);
  const platform = currentPlatform();
  return new Promise((resolve) => {
    let settled = false;
    const finish = (result: CompletionVerificationResult): void => {
      if (settled) return;
      settled = true;
      clearTimeout(softTimeoutTimer);
      clearTimeout(hardDeadlineTimer);
      if (abortDeadlineTimer) clearTimeout(abortDeadlineTimer);
      signal?.removeEventListener("abort", onAbort);
      resolve(result);
    };
    // Plan 117 F-04: the verifier runs repeatedly in autonomous goal/plan loops; when the run is
    // Stopped it must terminate immediately instead of running the full command timeout. Kill the
    // process tree on abort and force a bounded result if the callback does not fire.
    let childRef: { pid?: number } | undefined;
    let abortDeadlineTimer: ReturnType<typeof setTimeout> | undefined;
    const onAbort = (): void => {
      if (settled) return;
      const child = childRef;
      if (child?.pid) killProcessTree(child.pid);
      abortDeadlineTimer = setTimeout(() => {
        if (platform === "win32" && child?.pid) void killWindowsDescendants([{ pid: child.pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(child) }]);
        finish({
          configured: true,
          command,
          ok: false,
          exitOk: false,
          runnable: false,
          output: "completion verifier aborted (run stopped) before completing",
          summary: { runner: "unknown" },
        });
      }, 3000);
      (abortDeadlineTimer as unknown as { unref?: () => void }).unref?.();
    };
    // Plan 108 (follow-up): our own timer replaces execFile's built-in `timeout` so the kill goes
    // through killProcessTree (whole process tree) instead of Node's default (direct child only) —
    // this verifier command runs repeatedly across autonomous RUN-mode iterations, so a command that
    // spawns a grandchild (e.g. a test runner forking workers) previously leaked an orphaned process
    // on every single iteration it timed out.
    // Plan 109/111 (Z-B/Z-F): captured before spawn for killWindowsDescendants' PID-reuse guard below.
    const spawnedAtMs = Date.now();
    const child = execFile(file, args, {
      cwd: workspaceRoot,
      shell: false,
      maxBuffer: bufferCap,
      ...(platform === "posix" ? { detached: true } : {}),
      ...shellExecExtraOptions(resolved),
    }, (error, stdout, stderr) => {
      const output = `${stdout}${stderr}`.trim().slice(0, maxOutputBytes);
      if ((error as { code?: string } | null)?.code === "ENOENT") {
        finish({
          configured: true,
          command,
          ok: false,
          exitOk: false,
          runnable: false,
          output: `command not found: ${file}`,
          summary: { runner: "unknown" },
        });
        return;
      }
      const summary = parseStructuredTestSummary(output, command);
      const failed = summary.failed;
      const exitOk = !error;
      const ok = typeof failed === "number" ? failed === 0 && exitOk : exitOk;
      const hint = !ok && error ? moduleNotFoundHint(command, stdout, stderr) : undefined;
      finish({
        configured: true,
        command,
        ok,
        exitOk,
        runnable: true,
        failed,
        passed: summary.passed,
        output: `${output || (ok ? "completion verifier passed" : "completion verifier failed")}${hint ? `\n${hint}` : ""}`,
        summary,
      });
    });
    const softTimeoutTimer = setTimeout(() => killProcessTree(child.pid), timeout);
    (softTimeoutTimer as unknown as { unref?: () => void }).unref?.();
    // Hard deadline: guarantees this always resolves even if the tree-kill above leaves a
    // pipe-holding descendant alive (kill racing the OS, or a process ignoring the signal).
    const hardDeadlineTimer = setTimeout(() => {
      // Plan 109/111 (Z-B/Z-F): one more kill attempt on Windows before forcing a result — reaching
      // this point usually means the direct child already died before `taskkill /T` (softTimeoutTimer)
      // ran, so its tree-walk found nothing while a grandchild holding the pipes survived (Z-4).
      // killWindowsDescendants can still find it via the CIM ppid snapshot. Fire-and-forget: the hard
      // deadline's whole purpose is to resolve promptly, so this must not delay finish() below.
      // 종합 QA 2026-10-17 (J-G): hung 뿌리(Node 가 아직 exit 를 못 봤다)는 생성 시각 없이 트리째 — baseTools 의 하드 데드라인과 같다.
      if (platform === "win32" && child.pid) {
        void killWindowsDescendants([{ pid: child.pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(child) }]);
      }
      finish({
        configured: true,
        command,
        ok: false,
        exitOk: false,
        runnable: false,
        output: `completion verifier timed out after ${timeout}ms and its process (tree) did not exit in time`,
        summary: { runner: "unknown" },
      });
    }, timeout + VERIFIER_HARD_DEADLINE_GRACE_MS);
    (hardDeadlineTimer as unknown as { unref?: () => void }).unref?.();
    // Plan 117 F-04: wire the abort signal now that the child exists. Handle an already-aborted signal
    // synchronously so a run Stopped before/at verifier launch does not run the whole command.
    childRef = child;
    if (signal?.aborted) onAbort();
    else signal?.addEventListener("abort", onAbort, { once: true });
  });
}

export function parseStructuredTestSummary(output: string, command = ""): StructuredTestSummary {
  const text = output.replace(/\r/g, "");
  const runner = /pytest/i.test(command) || /==+ .* in [\d.]+s ==+/.test(text) ? "pytest"
    : /\bTests:\s+\d+/i.test(text) || /vitest|jest/i.test(command) ? "jest"
    : /\bgo test\b/i.test(command) || /^ok\s+[\w/.-]+/m.test(text) || /^FAIL\s+[\w/.-]+/m.test(text) ? "go"
    : /^# tests\s+\d+/m.test(text) || /^# suites\s+\d+/m.test(text) ? "node"
    : "unknown";

  if (runner === "pytest") {
    const failed = /(\d+)\s+failed\b/i.exec(text)?.[1];
    const passed = /(\d+)\s+passed\b/i.exec(text)?.[1];
    if (failed || passed) return { runner, failed: Number(failed ?? 0), passed: Number(passed ?? 0) };
  }

  const jest = /Tests:\s+(?:(\d+)\s+failed,\s*)?(?:(\d+)\s+passed)/i.exec(text);
  if (runner === "jest" && jest) {
    return { runner, failed: Number(jest[1] ?? 0), passed: Number(jest[2] ?? 0) };
  }

  if (runner === "node") {
    const failed = /^# fail\s+(\d+)/m.exec(text)?.[1];
    const passed = /^# pass\s+(\d+)/m.exec(text)?.[1];
    return { runner, failed: failed ? Number(failed) : undefined, passed: passed ? Number(passed) : undefined };
  }

  if (runner === "go") {
    const failed = [...text.matchAll(/^FAIL\s+[\w/.-]+/gm)].length + (/^FAIL$/m.test(text) ? 1 : 0);
    const passed = [...text.matchAll(/^ok\s+[\w/.-]+/gm)].length;
    return { runner, failed, passed };
  }

  return { runner };
}

export function normalizeVerifierCommand(command: string | undefined): string {
  return (command ?? "").trim().replace(/\s+/g, " ").toLowerCase();
}

function unconfiguredResult(): CompletionVerificationResult {
  return {
    configured: false,
    command: "",
    ok: true,
    exitOk: true,
    runnable: false,
    output: "",
    summary: { runner: "unknown" },
  };
}

function projectHasPythonFiles(workspaceRoot: string): boolean {
  const stack = [workspaceRoot];
  let visited = 0;
  while (stack.length && visited < 2000) {
    visited += 1;
    const dir = stack.pop()!;
    let entries: Array<{ name: string; isDirectory(): boolean; isFile(): boolean }>;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      if (entry.name === "node_modules" || entry.name === ".git" || entry.name === ".venv" || entry.name === "out") continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) stack.push(full);
      else if (entry.isFile() && entry.name.endsWith(".py")) return true;
    }
  }
  return false;
}

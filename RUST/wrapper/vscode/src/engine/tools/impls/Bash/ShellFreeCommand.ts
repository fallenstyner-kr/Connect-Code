import { existsSync, statSync } from "node:fs";
import * as path from "node:path";
import { classifyBashCommand } from "./BashValidation.js";
import { resolveCdTargetCandidates } from "./PlatformCommandRunner.js";

export type TokenizeResult = { ok: true; tokens: string[] } | { ok: false; reason: string };

export interface ShellFreeCommandOptions {
  allowPipeAndRedirect?: boolean;
  /** Allow a top-level `cmd1 && cmd2 [&& …]` chain (routed through the shell) when every segment is
   * independently safe (non-critical). Lets command sites run natural multi-step flows instead of
   * refusing the `&&` and looping on the same rejected command. */
  allowAndSequence?: boolean;
  /** Platform mode for backslash handling. On "win32" a backslash is a path separator, not an
   * escape character, so `C:\repo\src` tokenizes intact instead of becoming `C:reposrc`. */
  platform?: "win32" | "posix";
}

export interface ShellMetacharOptions {
  allowSequence?: boolean;
}

/** Resolve the effective platform for tokenization. Explicit option wins; otherwise the host. */
function effectivePlatform(platform?: "win32" | "posix"): "win32" | "posix" {
  if (platform) return platform;
  return process.platform === "win32" ? "win32" : "posix";
}

export function classifyAndTokenizeShellFreeCommand(command: string, workspaceRoot?: string, options: ShellFreeCommandOptions = {}): TokenizeResult {
  if (command.length > 4096) return { ok: false, reason: "command too long" };
  const classified = classifyBashCommand(command, { workspaceRoot });
  if (classified.critical) return { ok: false, reason: `${classified.lane} - ${classified.reason}` };
  const tokens = tokenizeShellFreeCommand(command, options.platform);
  if (tokens.ok) return tokens;
  // Caller opted into `&&` chains: route a top-level `&&` sequence through the shell when every
  // segment is independently safe (non-critical). Mirrors the Bash tool path so verifier/command
  // sites run "npm run build && npm test" instead of refusing the && and looping.
  if (options.allowAndSequence && shellAndSequenceIsSafe(command, workspaceRoot, options.platform)) {
    return { ok: true, tokens: ["sh", "-c", command] };
  }
  if (!options.allowPipeAndRedirect) return tokens;
  return onlyPipeAndRedirectMetachars(command, {}, options.platform) ? { ok: true, tokens: ["sh", "-c", command] } : tokens;
}

export function shellFreeRefusalReason(command: string, workspaceRoot?: string): string | undefined {
  const result = classifyAndTokenizeShellFreeCommand(command, workspaceRoot);
  return result.ok ? undefined : result.reason;
}

export function tokenizeShellFreeCommand(command: string, platform?: "win32" | "posix"): TokenizeResult {
  const isWindows = effectivePlatform(platform) === "win32";
  const tokens: string[] = [];
  let current = "";
  let quote: "'" | "\"" | undefined;
  let escaped = false;

  for (let index = 0; index < command.length; index += 1) {
    const char = command[index];
    if (char === "\0") return { ok: false, reason: "control characters are not allowed" };
    // A newline inside quotes is token data (e.g. `python -c "line1\nline2"`), not a shell metachar —
    // execution is execFile(shell:false), so there is no injection risk. Outside quotes it still means
    // multiple commands / an ambiguous boundary and stays rejected.
    if ((char === "\n" || char === "\r") && !quote) return { ok: false, reason: "control characters are not allowed" };
    if (escaped) {
      current += char;
      escaped = false;
      continue;
    }
    // On Windows, a backslash is a path separator (C:\repo\src), NOT an escape character.
    // Only treat `\` as escape outside quotes when NOT on Windows. Inside double quotes on
    // Windows we also keep it literal (cmd.exe does not use \ as an escape in quotes).
    if (char === "\\" && quote !== "'" && !isWindows) {
      escaped = true;
      continue;
    }
    if (quote) {
      if (char === quote) quote = undefined;
      else current += char;
      continue;
    }
    if (char === "'" || char === "\"") {
      quote = char;
      continue;
    }
    if (/[;&|<>`$]/.test(char)) {
      if (char === "&" && index + 1 < command.length && command[index + 1] === "&") {
        return { ok: false, reason: `"&&" is not supported; rewrite as a single command with a relative path (e.g. "python -m pytest dir/tests/" instead of "cd dir && python -m pytest tests/")` };
      }
      if (char === "|" && index + 1 < command.length && command[index + 1] === "|") {
        return { ok: false, reason: `"||" is not supported; rewrite as a single command instead of chaining with ||` };
      }
      return { ok: false, reason: `shell metacharacter "${char}" requires a safer tool or an explicit script file` };
    }
    if (/\s/.test(char)) {
      if (current) {
        tokens.push(current);
        current = "";
      }
      continue;
    }
    current += char;
  }

  if (escaped) current += "\\";
  if (quote) return { ok: false, reason: "unterminated quote" };
  if (current) tokens.push(current);
  if (tokens.length === 0) return { ok: false, reason: "empty command" };
  return { ok: true, tokens };
}

export function onlyPipeAndRedirectMetachars(command: string, options: ShellMetacharOptions = {}, platform?: "win32" | "posix"): boolean {
  const isWindows = effectivePlatform(platform) === "win32";
  let sawPipe = false;
  for (let i = 0, quoted: string | undefined; i < command.length; i++) {
    const c = command[i];
    if (c === "\0") return false;
    if ((c === "\n" || c === "\r") && !quoted) return false;
    // On Windows a backslash is a path separator, not an escape character (mirrors
    // tokenizeShellFreeCommand) — treating it as escape let a Windows-live metacharacter like `\&`
    // slip through as "escaped" here while the tokenizer correctly rejected it, so the caller's
    // useShell fallback would route a command containing a live `&` through cmd.exe as "safe".
    if (c === "\\" && quoted !== "'" && !isWindows) { i++; continue; }
    if (quoted) { if (c === quoted) quoted = undefined; continue; }
    if (c === "'" || c === "\"") { quoted = c; continue; }
    if (c === "|") {
      if (command[i + 1] === "|" || command[i + 1] === "&") return false;
      if (sawPipe) return false;
      sawPipe = true;
      continue;
    }
    if (c === "&") {
      const prev = command[i - 1];
      const next = command[i + 1];
      if ((prev !== ">" && prev !== "<") || (next !== "0" && next !== "1" && next !== "2" && next !== "-")) return false;
      continue;
    }
    if (c === ";") {
      if (!options.allowSequence || command[i + 1] === ";") return false;
      continue;
    }
    if (c === "`") return false;
    if (c === "$" && command[i + 1] === "(") return false;
    // Process substitution (감사 P0-1). `<` was never examined here, so
    // `grep x <(python3 -c "…")` passed the "pipe and redirect only" test and
    // was handed to `sh -c` — with the substituted command running as a full
    // child shell. It is the same escape `$(…)` above is refused for, spelled
    // with a redirect operator. `>(…)` is the write-side twin.
    //
    // A plain input redirect (`< input.txt`) is untouched: only the `(` that
    // turns it into a command makes it unsafe.
    if ((c === "<" || c === ">") && command[i + 1] === "(") return false;
  }
  return true;
}

export interface CdPrefixResult {
  /** Directory the `cd` targets (raw, as written). */
  dir: string;
  /** The remaining command after `cd <dir> &&`. */
  rest: string;
}

/**
 * Detect a leading `cd <dir> && <command>` prefix. Models very commonly write
 * `cd /abs/workspace/path && git init` because they are told the workspace's absolute path.
 * Without handling this, the `&&` is rejected and the model loops forever retrying the same
 * command. We split off the `cd` and let the caller run `<command>` with cwd set to `<dir>`,
 * provided `<dir>` resolves inside the workspace (enforced by the caller). Only a SINGLE leading
 * `cd ... &&` is recognized; any further chaining in `rest` is still subject to normal rules.
 *
 * Returns undefined when the command is not a simple `cd <dir> && <rest>` form.
 */
export function extractCdPrefix(command: string): CdPrefixResult | undefined {
  // Match: optional leading ws, `cd`, ws, <dir> (quoted or bare, no shell metachars in bare form),
  // ws, `&&`, ws, <rest>. The dir must not itself contain unescaped shell metacharacters.
  const m = /^\s*cd\s+("(?:[^"\\]|\\.)*"|'[^']*'|[^\s'"`$;|&<>]+)\s+&&\s+(.+)$/s.exec(command);
  if (!m) return undefined;
  let dir = m[1];
  const rest = m[2].trim();
  if (!rest) return undefined;
  // Strip surrounding quotes from the dir.
  if ((dir.startsWith('"') && dir.endsWith('"')) || (dir.startsWith("'") && dir.endsWith("'"))) {
    dir = dir.slice(1, -1);
  }
  if (!dir) return undefined;
  return { dir, rest };
}

/**
 * F-1 (Plan 77): allow `cmd1 && cmd2 && …` chains when EVERY segment is independently safe (non-critical
 * and itself shell-free or pipe/redirect-only). Weak local models lean on `&&` for natural multi-step
 * flows (create venv, install deps, run tests); rejecting it made them loop on the same rejected command.
 * Segments are validated individually, so a critical segment (rm -rf, etc.) ANYWHERE blocks the whole
 * chain. Returns false for `||`, background `&`, mixed `;`, raw newlines, or any unsafe segment — the
 * caller then falls through to the normal refusal. Unlike shellSequenceIsProbeSafe (verifier probes,
 * which forbid workspace_write/long_running), this is for real bash execution and only blocks `critical`.
 */
export function shellAndSequenceIsSafe(command: string, workspaceRoot?: string, platform?: "win32" | "posix"): boolean {
  const segments = splitAndSequence(command, platform);
  if (!segments || segments.length <= 1) return false;
  return segments.every((segment) => {
    const classified = classifyBashCommand(stripFdDupRedirects(segment), { workspaceRoot });
    if (classified.critical) return false;
    if (tokenizeShellFreeCommand(segment, platform).ok) return true;
    return onlyPipeAndRedirectMetachars(segment, {}, platform);
  });
}

/** Split on top-level `&&` only. Rejects (returns undefined) `||`, background `&`, `;`, and newlines. */
function splitAndSequence(command: string, platform?: "win32" | "posix"): string[] | undefined {
  const isWindows = effectivePlatform(platform) === "win32";
  const segments: string[] = [];
  let start = 0;
  let quoted: string | undefined;
  for (let i = 0; i < command.length; i++) {
    const c = command[i];
    if (c === "\0") return undefined;
    if ((c === "\n" || c === "\r") && !quoted) return undefined;
    // Windows: backslash is a path separator, not an escape (mirrors tokenizeShellFreeCommand).
    if (c === "\\" && quoted !== "'" && !isWindows) { i++; continue; }
    if (quoted) { if (c === quoted) quoted = undefined; continue; }
    if (c === "'" || c === "\"") { quoted = c; continue; }
    if (c === ";") return undefined; // mixed ; sequences are not handled by this path
    if (c === "|" && command[i + 1] === "|") return undefined; // || is unsupported
    if (c === "&") {
      if (command[i + 1] === "&") {
        const seg = command.slice(start, i).trim();
        if (!seg) return undefined;
        segments.push(seg);
        i += 1;
        start = i + 1;
        continue;
      }
      // A lone `&` is a background operator (unsafe) UNLESS it is part of an fd-dup redirect (2>&1).
      const prev = command[i - 1];
      if (prev !== ">" && prev !== "<") return undefined;
    }
  }
  if (quoted) return undefined;
  const tail = command.slice(start).trim();
  if (tail) segments.push(tail);
  return segments.length > 1 ? segments : undefined;
}

export function shellSequenceIsProbeSafe(command: string, workspaceRoot?: string, platform?: "win32" | "posix"): boolean {
  const segments = splitShellSequence(command, platform);
  if (!segments || segments.length <= 1) return true;
  return segments.every((segment) => {
    const classified = classifyBashCommand(stripFdDupRedirects(segment), { workspaceRoot });
    return !classified.critical && classified.lane !== "workspace_write" && classified.lane !== "long_running";
  });
}

function stripFdDupRedirects(command: string): string {
  return command.replace(/(^|\s)(?:[012])?[<>]&[012-](?=\s|$)/g, "$1");
}

/**
 * Plan 109/111 (L-C): best-effort extraction of the workspace-relative directories a bash command's
 * path arguments target, so the undo bash-scan (RunMutationTracker.beginBashScan/endBashScan) can be
 * scoped to just those directories instead of walking the entire workspace. Deliberately conservative —
 * returns undefined (meaning "fall back to a full-workspace scan") whenever the command needs shell
 * routing (pipes/redirects/`&&`/`||`/`;`/`$()`/backtick/background `&`, which can touch paths named
 * anywhere in a redirect target this function cannot safely see) or any resolved argument would escape
 * the workspace. A leading `cd <dir> &&` prefix (the common way models reference the workspace's
 * absolute path) is stripped first, mirroring the same handling the bash tool itself applies before
 * execution (baseTools.ts), so scoping still engages for that very common command shape.
 */
export function extractBashScanTargetDirs(rawCommand: string, workspaceRoot: string, platform?: "win32" | "posix"): string[] | undefined {
  let command = rawCommand;
  let effectiveRoot = workspaceRoot;
  const cdPrefix = extractCdPrefix(rawCommand);
  if (cdPrefix) {
    const resolvedDir = resolveCdTargetCandidates(workspaceRoot, cdPrefix.dir, platform).find((dir) => {
      const rel = path.relative(workspaceRoot, dir);
      return (rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel))) && existsSync(dir);
    });
    if (resolvedDir === undefined) return undefined;
    command = cdPrefix.rest;
    effectiveRoot = resolvedDir;
  }
  const tokenized = tokenizeShellFreeCommand(command, platform);
  if (!tokenized.ok) return undefined;
  const [, ...args] = tokenized.tokens;
  const relDirs = new Set<string>();
  for (const arg of args) {
    if (arg.startsWith("-")) continue; // flag, not a path
    const abs = path.resolve(effectiveRoot, arg);
    const rel = path.relative(workspaceRoot, abs);
    if (rel !== "" && (rel.startsWith("..") || path.isAbsolute(rel))) return undefined; // escapes workspace — bail to full scan
    relDirs.add(closestExistingAncestorDir(workspaceRoot, rel));
  }
  return relDirs.size > 0 ? [...relDirs] : undefined;
}

/** Walk up from `rel` (workspace-relative) until an existing directory is found — handles both an
 * already-existing target (its own directory) and a not-yet-created one (e.g. `mkdir foo/bar`, where
 * neither `foo` nor `foo/bar` exists yet: walk up to the closest ancestor that does).
 *
 * 있는 **파일**도 올라간다 (종합 QA 2026-10-17, A1). 종전에는 "있으면 멈춘다" 여서 `del notes.md` 의 스캔 루트가
 * `notes.md` 자체가 됐다. 스캔은 루트를 `readdir` 하는데 파일은 읽을 수 없어 전·후 목록이 모두 비었고, 지운 파일이
 * 결과에도 되돌리기에도 없었다. 파일을 바꾸는 명령의 범위는 그 파일이 든 폴더다. */
function closestExistingAncestorDir(workspaceRoot: string, rel: string): string {
  let dir = rel;
  while (dir !== "" && !isDirectory(path.join(workspaceRoot, dir))) {
    const parent = path.dirname(dir);
    dir = parent === dir || parent === "." ? "" : parent;
  }
  return dir;
}

function isDirectory(abs: string): boolean {
  try {
    return statSync(abs).isDirectory();
  } catch {
    return false;
  }
}

function splitShellSequence(command: string, platform?: "win32" | "posix"): string[] | undefined {
  const isWindows = effectivePlatform(platform) === "win32";
  const segments: string[] = [];
  let start = 0;
  let quoted: string | undefined;
  for (let i = 0; i < command.length; i++) {
    const c = command[i];
    // Windows: backslash is a path separator, not an escape (mirrors tokenizeShellFreeCommand).
    if (c === "\\" && quoted !== "'" && !isWindows) { i++; continue; }
    if (quoted) { if (c === quoted) quoted = undefined; continue; }
    if (c === "'" || c === "\"") { quoted = c; continue; }
    if (c !== ";") continue;
    const segment = command.slice(start, i).trim();
    if (!segment) return undefined;
    segments.push(segment);
    start = i + 1;
  }
  if (quoted) return undefined;
  const tail = command.slice(start).trim();
  if (tail) segments.push(tail);
  return segments;
}

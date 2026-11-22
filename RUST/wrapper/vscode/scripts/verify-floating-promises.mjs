/**
 * A discarded promise must not be able to end a process.
 *
 * `desktop/src/main/main.ts` treats `unhandledRejection` as fatal on purpose —
 * it logs, enters safe mode, and calls `app.exit(1)`. The agent process installs
 * no handler at all, so Node's default ends it. Either way a `void somePromise()`
 * whose callee can reject turns an ordinary operational failure into a dead
 * process, and this repository has no ESLint, so `no-floating-promises` is not
 * watching for it.
 *
 * This is the same shape as `verify-production-imports.mjs`: an allowlist that
 * has to keep earning its place. A new discarded promise fails the check, and so
 * does an allowlist entry that no longer matches anything — an entry that stops
 * describing real code is a claim nobody is testing.
 *
 * Scope follows the failure policy, not the directory tree. In scope are the
 * processes where a discarded rejection actually ends something:
 *
 *   desktop/src/main    fatal by design — logs, enters safe mode, app.exit(1)
 *   desktop/src/agent   no handler at all, so Node's default ends the process
 *   desktop/src/ipc     shared by both of the above
 *   src/** (engine)     loaded by the agent process and by the CLI
 *
 * Out of scope, because an unhandled rejection there is a console line rather
 * than a dead process: `desktop/src/renderer` and `desktop/src/preload` (the
 * Chromium renderer — main's handler cannot see it), and `src/ui` (the VSCode
 * extension host, whose discarded promises are overwhelmingly
 * `vscode.window.show*Message`, which does not reject). Widening the scope to
 * them would put ~29 entries of noise in front of the ones that can kill a
 * process, which is how a check stops being read.
 */

import { existsSync, readdirSync, readFileSync } from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** Roots whose discarded promises can reach a process that dies on rejection. */
const SCOPES = ["desktop/src", "src"];
const EXCLUDED = ["src/ui", "desktop/src/renderer", "desktop/src/preload"];

/**
 * Each entry is a discarded promise that was reviewed and found safe.
 *
 * `why` is the finding, not a wish: it has to name the reason the callee cannot
 * reject, or the reason a rejection *should* end the process.
 */
const ALLOWLIST = [
  {
    file: "desktop/src/main/AppWindow.ts",
    head: "void win.loadURL(",
    why: "A renderer that cannot load is the broken-invariant case requestFatalShutdown exists for; recovering into a blank window would hide it.",
  },
  {
    file: "desktop/src/main/AppWindow.ts",
    head: "void win.loadFile(",
    why: "Same as loadURL: a packaged build whose renderer will not load has nothing to fall back to.",
  },
  {
    file: "desktop/src/main/main.ts",
    head: "void (async () => {",
    why: "The shutdown sequence wraps its whole body in try/catch/finally; only app.quit() runs outside, and that does not throw.",
  },
  {
    file: "desktop/src/main/WorkspaceTreeWatcher.ts",
    head: "void this.snapshot(",
    why: "snapshot() is readdir().catch(() => []), and the callback only writes a Map.",
  },
  {
    file: "desktop/src/agent/CoworkRunService.ts",
    head: "void usageLog.append(",
    why: "IntegrationUsageLog.append catches both filesystem calls by contract — 'an audit log that fails must not fail the task it is observing'.",
  },
  {
    file: "src/engine/mcp/McpStdioTransport.ts",
    head: "void this.terminate(",
    why: "terminate() awaits a resolve-only Promise and guards every kill in try/catch.",
  },
  {
    file: "src/engine/runtime/BackgroundTaskQueue.ts",
    head: "void this.runOne(",
    why: "runOne() wraps the work in try/catch/finally and routes failures to options.onError.",
  },
  {
    file: "src/engine/runtime/RuntimeController.ts",
    head: "void physicalDone.then(",
    why: "physicalDone is resolved from both branches of a then(ok, err) pair, so it cannot reject; the callback only clears flags and re-arms the timer.",
  },
  {
    file: "src/engine/runtime/CompletionVerifier.ts",
    head: "void killWindowsDescendants(",
    why: "killWindowsDescendants never rejects: the snapshot resolves [] on any error and every taskkill is a resolve-only Promise.",
  },
  {
    file: "src/engine/runtime/GoalRuntime.ts",
    head: "void killWindowsDescendants(",
    why: "See CompletionVerifier — same callee, same reason.",
  },
  {
    file: "src/engine/runtime/PlanOrchestrator.ts",
    head: "void killWindowsDescendants(",
    why: "See CompletionVerifier — same callee, same reason.",
  },
  {
    file: "src/engine/tools/impls/baseTools.ts",
    head: "void killWindowsDescendants(",
    why: "See CompletionVerifier — same callee, same reason.",
  },
  {
    file: "src/engine/tools/impls/baseTools.ts",
    head: "void sweepBashDescendants(",
    why: "Guards each process.kill in try/catch and otherwise only calls killWindowsDescendants.",
  },
  {
    file: "src/engine/net/SafeFetch.ts",
    head: "void closeDispatcher(",
    why: "closeDispatcher returns void, not a promise — it already wraps the dispatcher's close in Promise.resolve().catch().",
  },
  {
    file: "desktop/src/agent/DesktopAgentRuntime.ts",
    head: "void this.updatePlanFromRuntimeEvent(",
    why: "It awaits recordPlanProgress, whose queued work is wrapped in try/catch — 'progress is advisory, never fail a run over it'.",
  },
  {
    file: "src/sidecars/filesystem/server.ts",
    head: "void handleFilesystemServerMessage(",
    why: "Every await in the dispatch is total: refreshRoots resolves through a resolve-only askClient and per-root try/catch, and callTool converts throws into toolError.",
  },
  {
    file: "src/sidecars/comfyui/server.ts",
    head: "void handleComfyUiServerMessage(",
    why: "Same shape as the filesystem pump; toolStatus and runGeneration each wrap their body in try/catch/finally.",
  },
  {
    file: "src/sidecars/playwright/server.ts",
    head: "void handlePlaywrightServerMessage(",
    why: "Same shape again; callTool wraps its body and closeBrowser swallows a failed close by contract.",
  },
  {
    file: "src/sidecars/playwright/server.ts",
    head: "void closeBrowser(",
    why: "closeBrowser awaits current?.close().catch(() => undefined) — 'never let a close failure surface as a tool error'.",
  },
];

/**
 * Statements of the form `void <expr>;`, sliced at the semicolon that closes
 * them rather than at the end of the line — most of these are multi-line chains
 * and a line-based match reports a `.catch()` two lines down as missing.
 *
 * Matching only a line-leading `void` was the first version, and falsification
 * caught it: `export function f(): void { void g(); }` went unreported. So a
 * `void` also counts when the previous non-space character opens a statement,
 * and the two type positions — `: void` and `Promise<void>` — are excluded by
 * that same character.
 */
const STATEMENT_OPENERS = new Set(["{", "}", ";", ")", ">"]);

function voidStatements(source) {
  const found = [];
  const pattern = /\bvoid\s/g;
  let match;
  while ((match = pattern.exec(source)) !== null) {
    const start = match.index;
    let back = start - 1;
    while (back >= 0 && /\s/.test(source[back])) back -= 1;
    const previous = back >= 0 ? source[back] : "";
    const lineLeading = source.lastIndexOf("\n", start) === back || back < 0;
    // `: void` is a return type and `<void>` a type argument; `=>` ends in ">",
    // which is why the opener set is consulted only when it is not one of those.
    if (previous === ":" || previous === "<") continue;
    if (!lineLeading && !STATEMENT_OPENERS.has(previous)) continue;
    // `=>` ends in ">", so `(e: E) => void = handler` reaches here as a
    // statement opener. What follows separates them: a statement continues into
    // an expression, a type does not.
    if (!/^\s*[A-Za-z_$(]/.test(source.slice(start + 4))) continue;
    let depth = 0;
    let end = start;
    while (end < source.length) {
      const char = source[end];
      if (char === "(" || char === "[" || char === "{") depth += 1;
      else if (char === ")" || char === "]" || char === "}") depth -= 1;
      else if (char === ";" && depth <= 0) break;
      end += 1;
    }
    found.push({ line: source.slice(0, start).split("\n").length, text: source.slice(start, end + 1) });
  }
  return found;
}

/** `.catch(...)` anywhere, or a `.then(onFulfilled, onRejected)` with two arguments. */
function hasRejectionHandler(statement) {
  if (statement.includes(".catch(")) return true;
  const thenPattern = /\.then\(/g;
  let match;
  while ((match = thenPattern.exec(statement)) !== null) {
    let depth = 1;
    let commas = 0;
    for (let i = match.index + match[0].length; i < statement.length && depth > 0; i += 1) {
      const char = statement[i];
      if (char === "(" || char === "[" || char === "{") depth += 1;
      else if (char === ")" || char === "]" || char === "}") depth -= 1;
      else if (char === "," && depth === 1) commas += 1;
    }
    if (commas >= 1) return true;
  }
  return false;
}

/** Walked rather than globbed: `fs.globSync` needs Node 22 and this check should not pin that. */
function typeScriptFilesUnder(relativeRoot) {
  const out = [];
  const walk = (relative) => {
    if (EXCLUDED.includes(relative)) return;
    let entries;
    try { entries = readdirSync(path.join(ROOT, relative), { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      const child = `${relative}/${entry.name}`;
      if (entry.isDirectory()) walk(child);
      else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")) out.push(child);
    }
  };
  walk(relativeRoot);
  return out;
}

const files = SCOPES.flatMap(typeScriptFilesUnder).sort();

const findings = [];
for (const relative of files) {
  const source = readFileSync(path.join(ROOT, relative), "utf8");
  for (const statement of voidStatements(source)) {
    const body = statement.text.trim().slice(5).trim();
    // `void someIdentifier;` marks a value as intentionally unused — not a promise.
    if (!/\w\s*\(/.test(body)) continue;
    if (hasRejectionHandler(statement.text)) continue;
    findings.push({ file: relative, line: statement.line, head: statement.text.trim().replace(/\s+/g, " ") });
  }
}

const problems = [];
const matched = new Set();
for (const finding of findings) {
  const hit = ALLOWLIST.findIndex((entry) => entry.file === finding.file && finding.head.startsWith(entry.head));
  if (hit === -1) {
    problems.push(
      `${finding.file}:${finding.line} discards a promise with no rejection handler\n`
      + `      ${finding.head.slice(0, 100)}\n`
      + "      Add .catch(...) / .then(ok, err), or add an ALLOWLIST entry in this script saying why a rejection here cannot end the process.",
    );
    continue;
  }
  matched.add(hit);
}

// The desktop sources were removed from the working tree on purpose: an allowlist entry for a file that
// cannot be scanned is not stale, so it is not reported until `desktop/src` is back.
const desktopAbsent = !existsSync(path.join(ROOT, "desktop", "tsconfig.json"));
for (const [i, entry] of ALLOWLIST.entries()) {
  if (desktopAbsent && entry.file.startsWith("desktop/")) continue;
  if (!matched.has(i)) {
    problems.push(`ALLOWLIST entry no longer matches anything: ${entry.file} — "${entry.head}". Remove it, or fix the pattern it was meant to describe.`);
  }
}

console.log("Connect Code floating promises");
if (problems.length > 0) {
  for (const problem of problems) console.error(`  fail - ${problem}`);
  process.exit(1);
}
console.log(`ok - ${findings.length} discarded promises, all reviewed (${files.length} files in the fatal-on-rejection processes; renderer/preload/vscode-ui excluded, see this script's header)`);

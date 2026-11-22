#!/usr/bin/env node
/**
 * Plan 173 §5 — context bench (structural, deterministic). Root script; not shipped in any package.
 *
 *   npm run bench:context -- [--modes baseline,tool-only,conversation-only,hybrid] [--seed 173] [--scale ci|large]
 *                            [--window 12000] [--observe] [--raw-control] [--out <dir>] [--suite structural]
 *
 * - Runs the compiled runner (`out/test/support/contextBench.js` — `npm run bench:context` compiles first) with a stub model that replays a
 *   fixed scenario. Each mode gets its own temporary workspace and store; nothing is written to this repository or to ~/.connect-code.
 * - Writes `bench-YYYYMMDD-HHmm.json` (per-mode rows, generator seed/version/digest, verdict) and a `.md` summary to `--out`
 *   (default: a folder under the OS temp directory — pass `--out <workspace>/.connect-code/context-store/reports` to keep it with a store).
 * - Numbers are estimated tokens and bytes. A stub reports no server usage, so the verdict always says the token saving is unproven: the
 *   default-switch decision (Plan 173 §9) needs the live bench with a real server.
 * - Live bench (Plan 173 §5.2-2):
 *     node scripts/bench-context.mjs --live --endpoint <http(s)://host:port/v1> --model <id> [--api-key-env NAME] [--runs 3..20]
 *                                     [--timeout-ms N] [--modes a,b] [--dry-run] [--live-allow-any-tool]
 *   There is NO default endpoint or model: --live runs only when both are given explicitly. The API key is read from the environment
 *   variable NAMED by --api-key-env (a raw --api-key is refused, and so is an endpoint carrying credentials or a query string). Each mode
 *   runs --runs times (default 3) and the report holds per-mode medians. --dry-run validates and prints the plan without any network call.
 *   --observe / --raw-control are structural only.
 *   The model's tool calls are untrusted: by default only the bench's own commands run (bash `node emit.js <fixture>` and the read-only
 *   context_* tools); anything else is refused and counted in the report (refusedToolCalls). --live-allow-any-tool lifts that and lets the
 *   model run ANY tool auto-approved in the temporary workspace - use it only with a model and server you trust.
 *   Exit code 1 when a live run ends in provider_error / aborted (that mode is reported as failed).
 * - Exit code: 0 when the run finished (whatever the verdict), 1 when a mode failed to run, 2 for bad arguments.
 */
import { createRequire } from "node:module";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const RUNNER = path.join(ROOT, "out", "test", "support", "contextBench.js");

function usage(message) {
  if (message) console.error(`bench-context: ${message}`);
  console.error("usage: node scripts/bench-context.mjs [--modes a,b] [--seed N] [--scale ci|large] [--window N] [--observe] [--raw-control] [--out <dir>] [--suite structural]");
  console.error("       node scripts/bench-context.mjs --live --endpoint <url> --model <id> [--api-key-env NAME] [--runs N] [--timeout-ms N] [--modes a,b] [--dry-run] [--live-allow-any-tool]");
  console.error("       WARNING: --live-allow-any-tool lets the model run any tool, auto-approved, in the bench workspace (default: only the bench's own commands)");
  process.exit(2);
}

function parse(argv) {
  const options = { observe: false, rawControl: false, live: false, dryRun: false, allowAnyTool: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const value = () => {
      const next = argv[i + 1];
      if (next === undefined || next.startsWith("--")) usage(`${arg} needs a value`);
      i += 1;
      return next;
    };
    if (arg === "--modes") options.modes = value().split(",").map((mode) => mode.trim()).filter(Boolean);
    else if (arg === "--seed") options.seed = Number(value());
    else if (arg === "--scale") options.scale = value();
    else if (arg === "--window") options.contextWindow = Number(value());
    else if (arg === "--out") options.out = path.resolve(value());
    else if (arg === "--suite") options.suite = value();
    else if (arg === "--observe") options.observe = true;
    else if (arg === "--raw-control") options.rawControl = true;
    else if (arg === "--live") options.live = true;
    else if (arg === "--dry-run") options.dryRun = true;
    else if (arg === "--live-allow-any-tool") options.allowAnyTool = true;
    else if (arg === "--endpoint") options.endpoint = value();
    else if (arg === "--model") options.model = value();
    else if (arg === "--api-key-env") options.apiKeyEnv = value();
    else if (arg === "--runs") options.runs = Number(value());
    else if (arg === "--timeout-ms") options.timeoutMs = Number(value());
    else if (arg === "--api-key") usage("--api-key is refused - a key on the command line lands in shell history and process lists; pass the NAME of an environment variable with --api-key-env");
    else usage(`unknown argument ${arg}`);
  }
  const liveOnly = ["endpoint", "model", "apiKeyEnv", "runs", "timeoutMs"].filter((key) => options[key] !== undefined);
  if (!options.live && (liveOnly.length > 0 || options.dryRun || options.allowAnyTool)) usage("--endpoint/--model/--api-key-env/--runs/--timeout-ms/--dry-run/--live-allow-any-tool need --live");
  if (options.live && (options.observe || options.rawControl)) usage("--observe and --raw-control are structural only (not with --live)");
  if (options.live && options.suite !== undefined) usage("--suite does not apply to --live");
  if (options.seed !== undefined && (!Number.isInteger(options.seed) || options.seed < 1)) usage("--seed must be a positive integer");
  if (options.scale !== undefined && !["ci", "large"].includes(options.scale)) usage("--scale must be ci or large");
  if (options.contextWindow !== undefined && (!Number.isInteger(options.contextWindow) || options.contextWindow < 2_000 || options.contextWindow > 1_000_000)) usage("--window must be an integer between 2000 and 1000000");
  if (options.suite !== undefined && options.suite !== "structural") usage("only --suite structural exists");
  return options;
}

const options = parse(process.argv.slice(2));
if (!existsSync(RUNNER)) usage("the compiled runner is missing - run npm run compile (npm run bench:context does)");
const require = createRequire(import.meta.url);
const bench = require(RUNNER);
if (options.modes) {
  const unknown = options.modes.filter((mode) => !bench.BENCH_MODES.includes(mode));
  if (unknown.length > 0) usage(`unknown mode ${unknown.join(", ")} (modes: ${bench.BENCH_MODES.join(", ")})`);
}

let live;
if (options.live) {
  const checked = bench.validateLiveTarget({ endpoint: options.endpoint, model: options.model, apiKeyEnv: options.apiKeyEnv, runs: options.runs, timeoutMs: options.timeoutMs });
  if (checked.errors.length > 0) usage(checked.errors.join("; "));
  live = { target: checked.target, runs: checked.runs, allowAnyTool: options.allowAnyTool };
  if (options.allowAnyTool) console.error("bench-context: WARNING --live-allow-any-tool: the model's tool calls run auto-approved in the bench workspace");
  if (options.dryRun) {
    console.log(JSON.stringify({ ...bench.describeLivePlan(live.target, live.runs, options.modes ?? bench.BENCH_MODES), toolPolicy: options.allowAnyTool ? "any-tool" : "bench-commands-only" }, null, 2));
    process.exit(0);
  }
}

// Resolve the engine's relative lookups (resources, scripts) from the repository root.
process.chdir(ROOT);
const stamp = new Date().toISOString().replace(/[-:]/g, "").replace("T", "-").slice(0, 13);
const out = options.out ?? path.join(tmpdir(), "connect-context-bench-reports");
const report = await bench.runContextBench({
  ...(options.modes ? { modes: options.modes } : {}),
  ...(options.seed !== undefined ? { seed: options.seed } : {}),
  ...(options.scale ? { scale: options.scale } : {}),
  ...(options.contextWindow !== undefined ? { contextWindow: options.contextWindow } : {}),
  observe: options.observe,
  rawControl: options.rawControl,
  ...(live ? { live } : {}),
});
mkdirSync(out, { recursive: true });
const base = path.join(out, `bench-${stamp}`);
writeFileSync(`${base}.json`, `${JSON.stringify(report, null, 2)}\n`);
writeFileSync(`${base}.md`, bench.formatBenchMarkdown(report));
console.log(bench.formatBenchMarkdown(report));
console.log(`bench-context: wrote ${base}.json and ${base}.md`);
const failed = Object.values(report.modes).some((result) => result && result.status === "failed");
process.exit(failed ? 1 : 0);

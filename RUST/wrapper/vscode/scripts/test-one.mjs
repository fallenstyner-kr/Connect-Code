/**
 * Run one test file the way `npm test` runs it.
 *
 * This exists because the obvious shortcut is wrong. `npm test` is
 * `node --test out/test/*.test.js` — **compiled CJS** — and reaching for
 * `npx tsx --test test/x.test.ts` instead runs the same source as ESM, where a
 * module namespace object's properties are non-configurable. Any test that
 * swaps a dependency with `Object.defineProperty` then fails with
 * `TypeError: Cannot redefine property`, which reads exactly like a real
 * failure. Measured: `cowork-office-export-validation-wiring` reports 2 of 4
 * failing under tsx and 4 of 4 passing under the real runner.
 *
 * Building first is the default rather than an option for the same reason
 * (GUI_Plan 45 §9.2): the MCP sidecars execute the esbuild bundle under
 * `resources/`, not `src`, so a source edit that skips `mcp:prepare` is tested
 * against the previous bundle and reports a result about code that is no longer
 * there. `--no-build` skips both steps and says so, for when you have just
 * built and are re-reading a failure.
 *
 * Usage:
 *   npm run test:one -- mcp                       # test/mcp.test.ts
 *   npm run test:one -- test/mcp-zone-gate.test.ts
 *   npm run test:one -- mcp-guard-coverage --no-build
 */

import { spawnSync } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OUT_TESTS = path.join(ROOT, "out", "test");

const argv = process.argv.slice(2);
const build = !argv.includes("--no-build");
const targets = argv.filter((arg) => !arg.startsWith("--"));

if (targets.length === 0) {
  console.error("usage: npm run test:one -- <name|path> [--no-build]");
  console.error("       npm run test:one -- mcp-guard-coverage");
  process.exit(2);
}

/** `test/x.test.ts`, `out/test/x.test.js`, `x.test.ts` and `x` all name the same suite. */
function baseNameOf(target) {
  const bare = path.basename(target.replace(/\\/g, "/"));
  return bare.replace(/\.(test\.)?(ts|js|mjs|cjs)$/, "").replace(/\.test$/, "");
}

/** The compiled file, or a report naming what is actually there. */
function resolveCompiled(target) {
  const base = baseNameOf(target);
  const file = path.join(OUT_TESTS, `${base}.test.js`);
  if (existsSync(file)) return file;

  const available = existsSync(OUT_TESTS)
    ? readdirSync(OUT_TESTS).filter((name) => name.endsWith(".test.js")).map((name) => name.replace(/\.test\.js$/, ""))
    : [];
  // A near-miss is far more likely than a wrong idea about where tests live, so
  // lead with the candidates rather than with the path that did not exist.
  const near = available.filter((name) => name.includes(base) || base.includes(name)).slice(0, 10);
  console.error(`no compiled test matches "${target}" (looked for out/test/${base}.test.js)`);
  if (near.length > 0) console.error(`did you mean: ${near.join(", ")}`);
  else if (available.length === 0) console.error("out/test is empty — run `npm run compile` first, or drop --no-build");
  return undefined;
}

/** Follows `scripts/build-vsix-win.mjs`: node entry points run directly, never through a shell. */
function runNode(args, label) {
  const result = spawnSync(process.execPath, args, { cwd: ROOT, stdio: "inherit", shell: false });
  if (result.error) {
    console.error(`${label} failed to start: ${result.error.message}`);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status ?? 1);
}

if (build) {
  // The same steps as `pretest`, invoked directly so this needs no shell.
  runNode([path.join(ROOT, "scripts", "sync-version.mjs")], "sync-version");
  runNode([path.join(ROOT, "node_modules", "typescript", "bin", "tsc"), "-p", "."], "tsc");
  runNode([path.join(ROOT, "scripts", "copy-webview.mjs")], "copy-webview");
  runNode([path.join(ROOT, "scripts", "prepare-builtin-mcp.mjs")], "mcp:prepare");
} else {
  console.log("--no-build: using the existing out/ and resources/ trees; a source edit since the last build is not in this run.");
}

const files = targets.map(resolveCompiled);
if (files.some((file) => file === undefined)) process.exit(1);

const result = spawnSync(process.execPath, ["--test", ...files], { cwd: ROOT, stdio: "inherit", shell: false });
if (result.error) {
  console.error(`node --test failed to start: ${result.error.message}`);
  process.exit(1);
}
process.exit(result.status ?? 1);

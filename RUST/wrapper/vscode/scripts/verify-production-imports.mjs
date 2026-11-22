#!/usr/bin/env node
/**
 * Plan 131 CR-09 — production import-graph gate.
 *
 * Walks the static + dynamic import graph from the real entrypoints and reports production modules
 * under `src/` that nothing reaches. Dead modules are how a "fixed" code path quietly stops being the
 * one that runs (Plan 128 found `src/config/ModeState.ts` in exactly that state).
 *
 * Deliberately dependency-free and deliberately NOT a mass-deletion tool:
 *   - the gate is "no NEW orphan", measured against `scripts/orphan-baseline.json`
 *   - pre-existing orphans are listed, never auto-removed — removing them is a separate, reviewed change
 *
 * Usage:
 *   node scripts/verify-production-imports.mjs              # gate (exit 1 on a new orphan)
 *   node scripts/verify-production-imports.mjs --list       # print every orphan, exit 0
 *   node scripts/verify-production-imports.mjs --write-baseline
 */
import { readFileSync, writeFileSync, existsSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const srcDir = join(root, "src");
// Without the desktop entrypoints, modules only the desktop app reaches look like orphans. They are
// recorded in a separate baseline so the gate still catches a NEW orphan while desktop is absent, and
// the normal baseline is untouched for when the sources return.
const desktopAbsent = !existsSync(join(root, "desktop", "tsconfig.json"));
const baselinePath = join(root, "scripts", desktopAbsent ? "orphan-baseline.no-desktop.json" : "orphan-baseline.json");
const args = new Set(process.argv.slice(2));

/**
 * Roots of the graph. `extension.ts`/`cli.ts` are the two original process
 * entrypoints. The Electron main and utility-agent entrypoints are separate
 * Vite inputs, so they must be graph roots as well: otherwise desktop-only
 * production modules are incorrectly reported as dead code.
 *
 * The renderer and preload are Vite inputs too, and leaving them out made the
 * gate lie in the most dangerous direction: a `src/` module imported ONLY by
 * the renderer was reported as an orphan, i.e. as safe to delete. That is how
 * `src/application/errors/ApplicationError.ts` and `contracts/events.ts` came
 * to sit in `orphan-baseline.json` while `GlobalErrorState.tsx`,
 * `AppContext.tsx` and `EventReducer.tsx` were importing them (재감사 2026-08-08).
 * A false orphan is worse than a missed one — it invites a deletion.
 *
 * `version.ts` is loaded by the host rather than imported by our code, so it
 * is also a root:
 *   - version.ts is written by sync-version.mjs and imported widely, but must never be "orphaned" away
 *   - type-only declaration files have no runtime edges
 */
const ENTRYPOINTS = [
  "src/extension.ts",
  "src/cli.ts",
  "src/version.ts",
  "desktop/src/main/main.ts",
  "desktop/src/agent/main.ts",
  "desktop/src/renderer/main.tsx",
  "desktop/src/preload/preload.ts",
];

/** Files that are intentionally not reachable from an entrypoint. Keep this list short and justified. */
/**
 * Structural exemptions: files that are not orphans in any meaningful sense.
 *
 * Separate from `DEFERRED` below because these have no flip condition and no
 * expiry — a `.d.ts` never has a runtime edge, and the desktop tree is reached
 * from its own entrypoint. Nothing about them can go stale.
 */
const STRUCTURAL_ALLOWLIST = [
  /^src\/types\/.*\.d\.ts$/,     // ambient declarations: no runtime edges by definition
  /^src\/desktop\//,             // Electron desktop app: separate entrypoint (desktop/src/main/main.ts), not reached from extension.ts/cli.ts
];

/**
 * Deferred wiring: built and tested, deliberately not on a runtime path yet.
 *
 * Every entry carries the condition that would make it wrong, and the check at
 * the bottom of this file **fails when the entry stops matching an unreachable
 * file** — that is, when the module was wired or deleted and nobody came back
 * to remove the exemption. Without that check a satisfied flip condition just
 * leaves a dead regex behind and the gate says nothing, which is the same
 * gradual rot that let `orphan-baseline.json` reach 39 unjustifiable entries
 * (GUI_Plan 44 감사 G-3).
 */
const DEFERRED = [
  /*
   * Adjudicated 2026-08-07 (GUI_Plan 44 T4). Each entry names what would have
   * to happen for it to be wired, so "not yet" cannot quietly become "never".
   *
   * These are listed here rather than dumped into `orphan-baseline.json`
   * because the baseline records no reason: it already carried 39 entries
   * nobody could justify, which is how the gate went red and stayed red.
   *
   * NOT a place for dead code. `coworkTools.ts` was deleted instead — every
   * export was duplicated by live code and nothing imported it.
   */

  /*
   * `McpZonePolicy` and `McpQueryDeidentifier` were deferred here, with the flip
   * condition written out: "a stdio catalog entry with `executionZone:
   * "internet-isolated"` gains a `sidecar` field". GUI_Plan 45 S4 gave the
   * browser entry exactly that, so both are wired through
   * `src/engine/mcp/McpZoneGate.ts` and the deferrals are gone rather than
   * reworded. A stated flip condition that fires and is then edited to survive
   * is worse than never having written one.
   */

  /*
   * The browser sidecar's entry point is the *build*, not `src/extension.ts`.
   *
   * `scripts/prepare-builtin-mcp.mjs` bundles it to
   * `resources/mcp/node/playwright/lib/server.cjs`, and `McpPackagedSidecar`
   * loads that file by path at run time. Nothing in `src/` imports it and
   * nothing may: a static import pulls `playwright-core` into the Electron main
   * bundle, where Rollup fails to resolve its optional native dependency
   * (`kerberos`) — `test/playwright-sidecar.test.ts` asserts that no host module
   * does it. The other two sidecars are *not* here because they legitimately are
   * imported: they are small, dependency-free, and belong in the host bundle.
   *
   * Flip condition: `McpLifecycle` (or any host) imports
   * `src/sidecars/playwright/server.ts` again — then it is reachable and this
   * entry stops describing anything.
   */
  /^src\/sidecars\/playwright\/server\.ts$/,

  /*
   * Plan 173 §2.1: the context store MCP sidecar's entry point is the *build* too — `prepare-builtin-mcp.mjs` bundles it to
   * `resources/mcp/node/context-store/server.cjs` for **external** MCP clients, and no host launches or imports it (our hosts use the store
   * in-process; adding it to the catalog or a host import would show the native context tools twice). The engine modules it imports are
   * reachable from the hosts already and are not listed here.
   *
   * Flip condition: a host (or `BuiltinMcpCatalog`) imports or launches `src/sidecars/context-store/server.ts` — then it is reachable and this
   * entry stops describing anything.
   */
  /^src\/sidecars\/context-store\//,

  // Turning a transfer disclosure into a transfer *gate* adds an approval step
  // the user must answer. That is a product change, not untangling. Call sites
  // that would host it already exist (the three `run.transmission.preview`
  // emits in DesktopAgentRuntime). Flip condition: the approval surface is
  // specified.
  /^src\/application\/ExternalTransferGate\.ts$/,

  // Needs a sink and a storage location (where the audit log lives, how long it
  // is kept) before `ToolExecutor` can write records. Flip condition: that
  // decision is made; the interceptor point is `ToolExecutor.execute`.
  /^src\/application\/CapabilityAudit\.ts$/,

  // Routing has nothing to route: `CoworkPlanner` emits steps carrying no
  // capability ids. The two are one unit — `RouterScoring`'s only production
  // importer is `CapabilityRouter`. Flip condition: plan steps carry capability
  // ids.
  /^src\/engine\/capabilities\/CapabilityRouter\.ts$/,
  /^src\/engine\/capabilities\/RouterScoring\.ts$/,

  // There is no Cowork sub-agent feature at all — no spawn path exists to call
  // it from (GUI_Plan 39 P1-02). Flip condition: Cowork delegation is built.
  /^src\/cowork\/business\/CoworkDelegationService\.ts$/,
];

const ALLOWLIST = [...STRUCTURAL_ALLOWLIST, ...DEFERRED];

function listTsFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) out.push(...listTsFiles(full));
    else if (entry.endsWith(".ts")) out.push(full);
  }
  return out;
}

const toPosix = (p) => relative(root, p).split("\\").join("/");

/**
 * Collect specifiers from static imports/exports AND `await import(...)` — a module reached only
 * through a lazy import is very much alive, and treating it as an orphan would be a false positive.
 */
function specifiersOf(content) {
  const specs = [];
  const patterns = [
    /(?:^|\n)\s*import\s[^;]*?from\s*["']([^"']+)["']/g,
    /(?:^|\n)\s*import\s*["']([^"']+)["']/g,
    /(?:^|\n)\s*export\s[^;]*?from\s*["']([^"']+)["']/g,
    /\bimport\s*\(\s*["']([^"']+)["']\s*\)/g,
  ];
  for (const pattern of patterns) {
    let match;
    while ((match = pattern.exec(content)) !== null) specs.push(match[1]);
  }
  return specs;
}

/**
 * Resolve a relative or Vite `@core/` specifier to its TypeScript source. `.js`
 * specifiers map back to `.ts`.
 *
 * `.tsx` is in the candidate list because the renderer root is a `.tsx` file and
 * the walk dies at the first component import without it — which would leave the
 * renderer root a root in name only.
 */
function resolveSpecifier(fromFile, spec) {
  const base = spec.startsWith("@core/")
    ? resolve(root, "src", spec.slice("@core/".length))
    : spec.startsWith(".")
      ? resolve(dirname(fromFile), spec)
      : undefined;
  if (!base) return undefined; // node: builtins, vscode, npm deps
  const candidates = [
    base.replace(/\.js$/, ".ts"),
    base.replace(/\.js$/, ".tsx"),
    `${base}.ts`,
    `${base}.tsx`,
    join(base, "index.ts"),
    join(base, "index.tsx"),
    base.replace(/\.js$/, ".d.ts"),
  ];
  return candidates.find((candidate) => existsSync(candidate) && statSync(candidate).isFile());
}

const allFiles = listTsFiles(srcDir);
const reached = new Set();
const queue = [];
for (const entry of ENTRYPOINTS) {
  const full = join(root, entry);
  // The desktop sources were removed from the working tree on purpose; their entrypoints are skipped
  // (and said so) rather than failing every commit. They are checked again once `desktop/src` is back.
  if (entry.startsWith("desktop/") && desktopAbsent) {
    process.stdout.write(`skip - entrypoint ${entry}: desktop sources are not in this working tree\n`);
    continue;
  }
  if (!existsSync(full)) {
    process.stderr.write(`entrypoint missing: ${entry}\n`);
    process.exit(1);
  }
  queue.push(full);
}

while (queue.length > 0) {
  const file = queue.pop();
  const key = toPosix(file);
  if (reached.has(key)) continue;
  reached.add(key);
  for (const spec of specifiersOf(readFileSync(file, "utf8"))) {
    const target = resolveSpecifier(file, spec);
    if (target && !reached.has(toPosix(target))) queue.push(target);
  }
}

const unreached = allFiles.map(toPosix).filter((file) => !reached.has(file));
const orphans = unreached
  .filter((file) => !ALLOWLIST.some((pattern) => pattern.test(file)))
  .sort();

/**
 * A deferral that no longer matches anything is a deferral that came true.
 *
 * Either the module was wired (its flip condition was met) or it was deleted.
 * Both are good news, and both leave a dead regex that silently widens the
 * exemption for whatever file is created at that path next. Checked before the
 * orphan comparison so a stale entry cannot hide behind a green count.
 */
const staleDeferrals = DEFERRED.filter((pattern) => !unreached.some((file) => pattern.test(file)));

if (args.has("--write-baseline")) {
  writeFileSync(baselinePath, `${JSON.stringify({ orphans }, null, 2)}\n`, "utf8");
  process.stdout.write(`orphan baseline written: ${orphans.length} entries\n`);
  process.exit(0);
}

if (args.has("--list")) {
  process.stdout.write(`reachable: ${reached.size} / ${allFiles.length} src files\n`);
  process.stdout.write(`orphans: ${orphans.length}\n`);
  for (const file of orphans) process.stdout.write(`- ${file}\n`);
  process.exit(0);
}

const baseline = existsSync(baselinePath)
  ? new Set(JSON.parse(readFileSync(baselinePath, "utf8")).orphans ?? [])
  : new Set();
const added = orphans.filter((file) => !baseline.has(file));
const removed = [...baseline].filter((file) => !orphans.includes(file));

if (staleDeferrals.length > 0) {
  process.stderr.write(`production import gate FAILED: ${staleDeferrals.length} stale ALLOWLIST deferral(s)\n`);
  for (const pattern of staleDeferrals) process.stderr.write(`- ${pattern}\n`);
  process.stderr.write("Each of these exempts a module that is now reachable or gone, so the exemption\n");
  process.stderr.write("no longer describes anything. Remove the entry from DEFERRED.\n");
  process.exit(1);
}

if (added.length > 0) {
  process.stderr.write(`production import gate FAILED: ${added.length} new orphan module(s)\n`);
  for (const file of added) process.stderr.write(`- ${file}\n`);
  process.stderr.write("A module no entrypoint reaches will never run. Wire it up, delete it, or —\n");
  process.stderr.write("if it is intentionally unreachable — add it to ALLOWLIST with a reason.\n");
  process.exit(1);
}

process.stdout.write("CONNECT Code production import graph\n");
// `reached`는 진입점에서 닿은 **모든** 파일이라 src 밖까지 들어 있다.
// 전에는 그것을 `allFiles.length`(src만)와 나란히 찍어 526/346처럼 비율이
// 될 수 없는 수가 나왔다. 게이트는 멀줦했지만, 매번 이상한 수를 보여 주면
// 그 게이트의 다른 출력도 안 믿게 된다. src 안으로 한정해 센다.
const reachedInSrc = allFiles.map(toPosix).filter((file) => reached.has(file)).length;
process.stdout.write(`ok - reachable ${reachedInSrc}/${allFiles.length} src files from ${ENTRYPOINTS.length} entrypoints\n`);
process.stdout.write(`ok - no new orphan modules (baseline ${baseline.size})\n`);
process.stdout.write(`ok - all ${DEFERRED.length} ALLOWLIST deferrals still describe an unreachable module\n`);
if (removed.length > 0) {
  process.stdout.write(`note - ${removed.length} baseline orphan(s) are now reachable or deleted; refresh with --write-baseline\n`);
  for (const file of removed) process.stdout.write(`  - ${file}\n`);
}

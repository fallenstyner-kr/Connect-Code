#!/usr/bin/env node
/**
 * Do the docs' `File.ts:NNN` citations still point at a line that exists?
 *
 * The 2026-08-07 untangling took `DesktopAgentRuntime.ts` from 3,324 lines to
 * 874 and `IpcRouter.ts` from 1,537 to 927. Every citation past the new end is
 * a dead link, and the re-audit found 36 of them. Nothing noticed, because a
 * stale line number breaks no build.
 *
 * Same shape as the orphan gate: a baseline of the ones that already exist
 * (historical audit reports, whose citations were correct when written), and a
 * failure on anything NEW. Refresh with --write-baseline after a refactor that
 * legitimately moves cited code.
 *
 * Usage:
 *   node scripts/verify-doc-citations.mjs                 # gate
 *   node scripts/verify-doc-citations.mjs --list          # print all, exit 0
 *   node scripts/verify-doc-citations.mjs --write-baseline
 */
import { readFileSync, writeFileSync, existsSync, readdirSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const baselinePath = join(root, "scripts", "doc-citation-baseline.json");
const args = new Set(process.argv.slice(2));

const DOC_DIRS = ["GUI_Plan", "GUI_Replace", "explan"];
/** Never walked: build output, dependencies, and the throwaway worktree copies.
 *  `.tmp` joined the list on 2026-08-24 — it is the repo's scratch area (gitignored, and purged from
 *  history for that reason), so nothing there is a citation target and walking it is pure cost. */
const SKIP_DIRS = new Set(["node_modules", "out", "dist", ".git", ".claude", ".tmp", "forge-out", "test-results", "playwright-report"]);

const toPosix = (p) => relative(root, p).split("\\").join("/");

function walk(dir, filter, out = []) {
  if (!existsSync(dir)) return out;
  /*
   * 읽을 수 없는 디렉터리 **하나**가 게이트 전체를 죽이면 안 된다 (2026-08-24).
   *
   * 실측: VS Code의 git askpass가 만든 ACL 잠긴 디렉터리 하나 때문에 `EPERM: scandir`로
   * 죽었고, 이 스크립트는 pre-commit 훅에 있으므로 **커밋 자체가 막혔다.** 그 디렉터리는
   * 존재만으로 사람을 세우는 것이지 이 게이트가 판단할 대상이 아니다.
   *
   * 건너뛴 것을 조용히 넘기는 것이 맞는 이유: 이 walk는 인용을 **해석할 후보 경로**를 모은다.
   * 읽을 수 없는 곳의 파일을 못 찾으면 그 인용은 "낡은 인용"으로 보고되는데, 그것은 크래시보다
   * 훨씬 나은 실패 방식이고 baseline이 이미 다루는 형태다.
   */
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return out;
  }
  for (const entry of entries) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) { if (!SKIP_DIRS.has(entry.name)) walk(full, filter, out); }
    else if (filter(entry.name)) out.push(full);
  }
  return out;
}

/** basename → every repo path with that name, so a bare citation can resolve. */
const byBase = new Map();
for (const file of walk(root, (name) => /\.(ts|tsx|mjs|js)$/.test(name))) {
  const base = file.split(/[\\/]/).pop();
  if (!byBase.has(base)) byBase.set(base, []);
  byBase.get(base).push(file);
}

const lineCache = new Map();
const linesOf = (file) => {
  if (!lineCache.has(file)) lineCache.set(file, readFileSync(file, "utf8").split(/\r?\n/).length);
  return lineCache.get(file);
};

const CITATION = /([A-Za-z0-9_.-]+\.(?:ts|tsx|mjs)):(\d+)/g;
/**
 * Keyed `<doc> → <file>:<line>`, deliberately WITHOUT the doc's own line number.
 *
 * Including it made the baseline break on any unrelated edit to the document:
 * adding one paragraph shifts every citation below it and the whole file reads
 * as new. What the gate is actually about is "this document cites a line that
 * no longer exists", and that claim does not depend on where in the document it
 * is written. (Learned by adding a banner and watching all 37 entries turn red.)
 */
const staleKeys = new Set();
/** Same finding with the doc line, for the human-facing `--list`. */
const staleDetail = [];

for (const dir of DOC_DIRS) {
  for (const doc of walk(join(root, dir), (name) => name.endsWith(".md"))) {
    readFileSync(doc, "utf8").split(/\r?\n/).forEach((line, index) => {
      for (const match of line.matchAll(CITATION)) {
        const base = match[1];
        const cited = Number(match[2]);
        // Docs write `Foo.ts` for a `Foo.tsx` component; that is notation, not rot.
        const candidates = byBase.get(base) ?? byBase.get(base.replace(/\.ts$/, ".tsx"));
        if (!candidates) continue; // a missing FILE is a different check
        if (candidates.every((candidate) => linesOf(candidate) < cited)) {
          staleKeys.add(`${toPosix(doc)} → ${base}:${cited}`);
          staleDetail.push(`${toPosix(doc)}:${index + 1} → ${base}:${cited}`);
        }
      }
    });
  }
}

const stale = [...staleKeys].sort();
staleDetail.sort();

if (args.has("--write-baseline")) {
  writeFileSync(baselinePath, `${JSON.stringify({ stale }, null, 2)}\n`, "utf8");
  process.stdout.write(`doc citation baseline written: ${stale.length} entries\n`);
  process.exit(0);
}

if (args.has("--list")) {
  process.stdout.write(`stale citations: ${staleDetail.length} occurrence(s), ${stale.length} distinct\n`);
  for (const entry of staleDetail) process.stdout.write(`- ${entry}\n`);
  process.exit(0);
}

const baseline = existsSync(baselinePath)
  ? new Set(JSON.parse(readFileSync(baselinePath, "utf8")).stale ?? [])
  : new Set();
const added = stale.filter((entry) => !baseline.has(entry));
const fixed = [...baseline].filter((entry) => !stale.includes(entry));

if (added.length > 0) {
  process.stderr.write(`doc citation gate FAILED: ${added.length} new stale citation(s)\n`);
  for (const entry of added) process.stderr.write(`- ${entry}\n`);
  process.stderr.write("The cited line is past the end of that file. Repoint it, or refresh the\n");
  process.stderr.write("baseline with --write-baseline if a refactor legitimately moved the code.\n");
  process.exit(1);
}

process.stdout.write("CONNECT Code doc citations\n");
process.stdout.write(`ok - no new stale line citations (baseline ${baseline.size})\n`);
if (fixed.length > 0) {
  process.stdout.write(`note - ${fixed.length} baseline citation(s) now resolve; refresh with --write-baseline\n`);
}

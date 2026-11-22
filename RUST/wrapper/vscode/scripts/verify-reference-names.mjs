#!/usr/bin/env node
/**
 * Plan 173 V-13 (Plan 166 Q-4) — release check: the names and repository links of the reference projects that inspired the context-store
 * work must appear nowhere in this repository's files.
 *
 * The names are deliberately NOT written here (or anywhere in the repository): they are read at run time from a file outside the
 * repository that the maintainer keeps.
 *
 *   node scripts/verify-reference-names.mjs --names-file <file outside the repo> [--root <repo>] [--exclude <path>]... [--urls]
 *   node scripts/verify-reference-names.mjs --blueprint <blueprint document> [...]
 *
 * - `--names-file`: one name or URL per line (`#` starts a comment). Matching is case-insensitive; a URL also matches without its scheme.
 * - `--blueprint`: reads the blueprint document and takes every repository link in it (`https://<host>/<owner>/<repo>`) plus the `<repo>`
 *   and `<owner>/<repo>` parts as names. Use `--names-file` when the blueprint is not available.
 * - Scanned: every file git tracks plus untracked files that are not ignored (`git ls-files --cached --others --exclude-standard`), minus
 *   `--exclude` paths (the blueprint itself when it sits in the repository root is the user's input document and is excluded by default).
 *   Binary files (a NUL byte in the first 8 KiB) are skipped.
 * - `--urls`: also counts the external http(s) URLs in files that differ from HEAD or are untracked, for a manual review (not a failure). It
 *   prints, per distinct URL, only where it first appears (`file:line`) and a short sha256 of it - never the URL itself, which may be a
 *   reference project's link (Plan 166 Q-4: names and links must not end up in a log). Open the file at that line to review it.
 * - Output names only the file and line of each hit, never the matched text, so the report itself can be pasted anywhere.
 * - Exit code: 0 = no hit, 1 = hits, 2 = NOT RUN (no names given or the input could not be read).
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const DEFAULT_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function notRun(message) {
  console.error(`reference-names: NOT RUN - ${message}`);
  process.exit(2);
}

function parseArgs(argv) {
  const options = { root: DEFAULT_ROOT, exclude: [], urls: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const value = () => {
      const next = argv[i + 1];
      if (next === undefined) notRun(`${arg} needs a value`);
      i += 1;
      return next;
    };
    if (arg === "--names-file") options.namesFile = path.resolve(value());
    else if (arg === "--blueprint") options.blueprint = path.resolve(value());
    else if (arg === "--root") options.root = path.resolve(value());
    else if (arg === "--exclude") options.exclude.push(value());
    else if (arg === "--urls") options.urls = true;
    else notRun(`unknown argument ${arg}`);
  }
  return options;
}

/** `https://host/owner/repo(.git)` → the link without scheme, `owner/repo`, `repo`. */
export function namesFromBlueprint(text) {
  const names = new Set();
  for (const match of text.matchAll(/https?:\/\/([A-Za-z0-9.-]+)\/([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+?)(?:\.git)?(?=[\s)"'>\]#?]|$)/g)) {
    const [, host, owner, repo] = match;
    names.add(`${host}/${owner}/${repo}`);
    names.add(`${owner}/${repo}`);
    if (repo.length >= 4) names.add(repo);
  }
  return [...names];
}

export function namesFromFile(text) {
  return text.split(/\r?\n/).map((line) => line.replace(/#.*$/, "").trim()).filter((line) => line.length >= 3)
    .map((line) => line.replace(/^https?:\/\//i, ""));
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** One case-insensitive pattern per name; a name made of word characters must not be part of a longer word. */
export function patternsFor(names) {
  return names.map((name) => {
    const body = escapeRegExp(name);
    const wordish = /^[A-Za-z0-9_]/.test(name) && /[A-Za-z0-9_]$/.test(name);
    return new RegExp(wordish ? `(?<![A-Za-z0-9_])${body}(?![A-Za-z0-9_])` : body, "i");
  });
}

function listFiles(root) {
  const out = execFileSync("git", ["ls-files", "-z", "--cached", "--others", "--exclude-standard"], { cwd: root, encoding: "buffer", maxBuffer: 256 * 1024 * 1024 });
  return [...new Set(out.toString("utf8").split("\0").filter(Boolean))];
}

function changedFiles(root) {
  let diff = [];
  try {
    diff = execFileSync("git", ["diff", "--name-only", "-z", "HEAD"], { cwd: root, encoding: "buffer", maxBuffer: 64 * 1024 * 1024, stdio: ["ignore", "pipe", "ignore"] }).toString("utf8").split("\0");
  } catch {
    // A repository without a commit has no HEAD — every file is new and comes from the untracked list below.
  }
  const untracked = execFileSync("git", ["ls-files", "-z", "--others", "--exclude-standard"], { cwd: root, encoding: "buffer", maxBuffer: 64 * 1024 * 1024 }).toString("utf8").split("\0");
  return [...new Set([...diff, ...untracked].filter(Boolean))];
}

function readText(file) {
  try {
    if (!statSync(file).isFile()) return undefined;
    const bytes = readFileSync(file);
    if (bytes.subarray(0, 8192).includes(0)) return undefined;
    return bytes.toString("utf8");
  } catch {
    return undefined;
  }
}

export function scan(root, names, exclude = []) {
  const patterns = patternsFor(names);
  const excluded = new Set(exclude.map((entry) => path.relative(root, path.resolve(root, entry)).split(path.sep).join("/")));
  const hits = [];
  let scanned = 0;
  for (const relative of listFiles(root)) {
    if (excluded.has(relative)) continue;
    const text = readText(path.join(root, relative));
    if (text === undefined) continue;
    scanned += 1;
    const lines = text.split(/\r?\n/);
    for (let index = 0; index < lines.length; index += 1) {
      const which = patterns.findIndex((pattern) => pattern.test(lines[index]));
      if (which >= 0) hits.push({ file: relative, line: index + 1, nameIndex: which });
    }
  }
  return { scanned, hits };
}

function externalUrls(root) {
  const urls = new Map();
  for (const relative of changedFiles(root)) {
    const text = readText(path.join(root, relative));
    if (text === undefined) continue;
    // 줄 번호는 앞으로만 세며 이어 간다 — 일치마다 머리부터 다시 자르면 URL 이 많은 큰 파일에서 O(n²) 이다.
    let line = 1;
    let counted = 0;
    for (const match of text.matchAll(/https?:\/\/[^\s"'<>)\]`]+/g)) {
      for (let at = text.indexOf("\n", counted); at !== -1 && at < match.index; at = text.indexOf("\n", at + 1)) line += 1;
      counted = match.index;
      const url = match[0].replace(/[.,;:]+$/, "");
      if (/^https?:\/\/(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])([:/]|$)/i.test(url)) continue;
      if (!urls.has(url)) urls.set(url, { file: relative, line });
    }
  }
  return urls;
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  if (!options.namesFile && !options.blueprint) notRun("no names given (--names-file <file outside the repository> or --blueprint <document>)");
  let names = [];
  const inputs = [options.namesFile, options.blueprint].filter(Boolean);
  for (const input of inputs) {
    if (!existsSync(input)) notRun("an input file does not exist");
    const relative = path.relative(options.root, input);
    if (input === options.namesFile && !relative.startsWith("..") && !path.isAbsolute(relative)) notRun("the names file must live outside the repository (writing the names into it would defeat the check)");
  }
  if (options.namesFile) names.push(...namesFromFile(readFileSync(options.namesFile, "utf8")));
  if (options.blueprint) {
    names.push(...namesFromBlueprint(readFileSync(options.blueprint, "utf8")));
    const relative = path.relative(options.root, options.blueprint);
    if (!relative.startsWith("..") && !path.isAbsolute(relative)) options.exclude.push(relative);
  }
  names = [...new Set(names)];
  if (names.length === 0) notRun("the inputs contain no names");
  const { scanned, hits } = scan(options.root, names, options.exclude);
  console.log(`reference-names: ${names.length} names, ${scanned} files scanned, ${hits.length} hits`);
  for (const hit of hits) console.log(`  ${hit.file}:${hit.line} (name #${hit.nameIndex + 1})`);
  if (options.urls) {
    const urls = externalUrls(options.root);
    console.log(`reference-names.urls: ${urls.size} external URLs in changed or new files (review by hand at each location; the URLs themselves are not printed):`);
    for (const [url, where] of urls) console.log(`  ${where.file}:${where.line} (url sha256:${createHash("sha256").update(url).digest("hex").slice(0, 12)})`);
  }
  process.exit(hits.length > 0 ? 1 : 0);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();

#!/usr/bin/env node
/**
 * Plan 131 CR-07 (option A) — runtime compatibility gate.
 *
 * DNS pinning in `SafeFetch` depends on `undici`, and undici depends on a minimum Node. When the host
 * is below that minimum the import fails and the security boundary switches off. The original defect
 * was not the version gap itself — it was that NOTHING compared the three places the requirement is
 * written down, so the gap could appear at any dependency bump and stay invisible.
 *
 * This gate compares them:
 *   1. the installed undici's `engines.node`  (package-lock.json — what is actually true)
 *   2. `package.json.engines.node`            (what we promise consumers)
 *   3. `UNDICI_MIN_NODE` in SafeFetch.ts      (what the running program checks itself against)
 *
 * It also MEASURES a VS Code install when one is available, because the extension host runs the
 * bundled Electron Node, not the CLI's — `ELECTRON_RUN_AS_NODE=1 Code.exe -e …` is the same runtime
 * the extension host uses, so this is a real measurement rather than an Electron/Node table lookup.
 * A missing VS Code is a skip, never a failure: this must stay runnable headless and in CI.
 *
 * Usage:
 *   node scripts/verify-runtime-matrix.mjs
 *   node scripts/verify-runtime-matrix.mjs --vscode "C:/path/to/Code.exe"   # measure a specific install
 */
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const errors = [];
const notes = [];

const argv = process.argv.slice(2);
const vscodeArgIndex = argv.indexOf("--vscode");
const vscodeArg = vscodeArgIndex >= 0 ? argv[vscodeArgIndex + 1] : undefined;

function parseVersion(value) {
  return String(value).split(".").map((part) => Number.parseInt(part, 10) || 0);
}

function meetsMinimum(actual, minimum) {
  const [aMajor, aMinor, aPatch] = parseVersion(actual);
  const [mMajor, mMinor, mPatch] = parseVersion(minimum);
  if (aMajor !== mMajor) return aMajor > mMajor;
  if (aMinor !== mMinor) return aMinor > mMinor;
  return aPatch >= mPatch;
}

// ---- 1. what undici actually requires -------------------------------------------------------
const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
const undiciEntry = Object.entries(lock.packages ?? {}).find(([name]) => name.endsWith("node_modules/undici"));
if (!undiciEntry) {
  process.stderr.write("runtime matrix: undici not found in package-lock.json\n");
  process.exit(1);
}
const [, undiciMeta] = undiciEntry;
const undiciVersion = undiciMeta.version;
const required = undiciMeta.engines?.node?.replace(/^>=\s*/, "").trim();
if (!required) {
  process.stderr.write(`runtime matrix: undici@${undiciVersion} declares no engines.node to check against\n`);
  process.exit(1);
}

// ---- 2. what package.json promises ----------------------------------------------------------
const pkg = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
const declaredNode = pkg.engines?.node?.replace(/^>=\s*/, "").trim();
if (!declaredNode) {
  errors.push("package.json declares no engines.node — the CLI's Node requirement is unstated");
} else if (declaredNode !== required) {
  errors.push(`package.json engines.node is >=${declaredNode} but undici@${undiciVersion} requires >=${required}`);
}
if (!pkg.engines?.vscode) errors.push("package.json declares no engines.vscode");

// ---- 3. what the running program checks itself against --------------------------------------
const safeFetch = readFileSync(join(root, "src", "engine", "net", "SafeFetch.ts"), "utf8");
const constMatch = safeFetch.match(/UNDICI_MIN_NODE\s*=\s*"([^"]+)"/);
if (!constMatch) {
  errors.push("SafeFetch.ts no longer exports a UNDICI_MIN_NODE constant — the runtime self-check is gone");
} else if (constMatch[1] !== required) {
  errors.push(`SafeFetch.ts UNDICI_MIN_NODE is ${constMatch[1]} but undici@${undiciVersion} requires >=${required}`);
}

// ---- 4. measure the extension host's Node, when one is installed -----------------------------
function candidateVsCodePaths() {
  if (vscodeArg) return [vscodeArg];
  const local = process.env.LOCALAPPDATA;
  const programFiles = process.env.ProgramFiles;
  const home = process.env.HOME;
  return [
    local && join(local, "Programs", "Microsoft VS Code", "Code.exe"),
    programFiles && join(programFiles, "Microsoft VS Code", "Code.exe"),
    "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
    home && join(home, "Applications", "Visual Studio Code.app", "Contents", "MacOS", "Electron"),
    "/usr/share/code/code",
    "/usr/bin/code",
  ].filter(Boolean);
}

function measureExtensionHostNode(exe) {
  // ELECTRON_RUN_AS_NODE is exactly how VS Code starts the extension host process, so the version it
  // prints is the version extension code will see — no Electron→Node table involved.
  const out = execFileSync(exe, ["-e", "process.stdout.write(process.versions.node + ' ' + (process.versions.electron || '?'))"], {
    env: { ...process.env, ELECTRON_RUN_AS_NODE: "1" },
    encoding: "utf8",
    timeout: 60_000,
  });
  const [node, electron] = out.trim().split(/\s+/);
  return { node, electron };
}

const exe = candidateVsCodePaths().find((candidate) => existsSync(candidate));
let measured;
if (!exe) {
  notes.push("no VS Code install found — extension-host measurement skipped (pass --vscode <path> to measure one)");
} else {
  try {
    measured = measureExtensionHostNode(exe);
    if (!meetsMinimum(measured.node, required)) {
      errors.push(
        `the extension host at ${exe} runs Node ${measured.node} (electron ${measured.electron}), below undici's >=${required} — ` +
        "DNS pinning would be OFF there; raise engines.vscode or pin undici to a version this host satisfies",
      );
    }
  } catch (error) {
    notes.push(`could not measure ${exe}: ${(error && error.message) || error}`);
  }
}

// The declared engines.vscode floor is a CLAIM about a version we may not have installed. Measuring a
// NEWER install cannot confirm it, so say so plainly instead of implying the floor was verified —
// reporting an unverified claim as verified is the exact mistake CR-07's first investigation made.
if (measured && pkg.engines?.vscode) {
  notes.push(`measured install satisfies the requirement, but it is not the declared floor ${pkg.engines.vscode}; run with --vscode pointing at that version to confirm the floor itself`);
}

if (errors.length > 0) {
  process.stderr.write(`CONNECT Code runtime matrix FAILED (${errors.length})\n`);
  for (const error of errors) process.stderr.write(`- ${error}\n`);
  process.exit(1);
}

process.stdout.write("CONNECT Code runtime matrix\n");
process.stdout.write(`ok - undici@${undiciVersion} requires node >=${required}\n`);
process.stdout.write(`ok - package.json engines.node, SafeFetch UNDICI_MIN_NODE, and the lockfile agree\n`);
process.stdout.write(`ok - engines.vscode declared: ${pkg.engines.vscode}\n`);
if (measured) process.stdout.write(`ok - extension host measured: node ${measured.node} / electron ${measured.electron} (${exe})\n`);
for (const note of notes) process.stdout.write(`note - ${note}\n`);

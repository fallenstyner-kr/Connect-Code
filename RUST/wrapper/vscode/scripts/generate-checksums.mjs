#!/usr/bin/env node
/**
 * SHA256SUMS for the release artifacts (GUI_Plan 14 §9, §19.7).
 *
 * The SBOM already emitted its own `.sha256`, which verifies *the SBOM*. What
 * a person downloading an installer needs is a checksum of **the installer**,
 * in the format `sha256sum -c` reads — so verification is a command they
 * already know rather than a manual hex comparison.
 *
 * Usage:
 *   node scripts/generate-checksums.mjs [--dir desktop/out/make] [--out SHA256SUMS]
 *   node scripts/generate-checksums.mjs --verify [--dir ...]
 *
 * Exit codes: 0 ok, 1 nothing to hash or a mismatch on --verify.
 */

import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import { createReadStream } from "node:fs";
import path from "node:path";

/** Only shipped artifacts. Intermediates and logs would be noise a verifier cannot act on. */
const RELEASE_EXTENSIONS = new Set([".exe", ".msi", ".nupkg", ".zip", ".dmg", ".appimage", ".deb", ".rpm"]);
/** The output itself, plus signatures, must never appear in their own manifest. */
const EXCLUDED_NAMES = new Set(["SHA256SUMS", "SHA256SUMS.asc", "SHA256SUMS.sig"]);

function parseArgs(argv) {
  const args = { dir: "desktop/out/make", out: undefined, verify: false };
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === "--dir" && argv[i + 1]) { args.dir = argv[i + 1]; i += 1; continue; }
    if (argv[i] === "--out" && argv[i + 1]) { args.out = argv[i + 1]; i += 1; continue; }
    if (argv[i] === "--verify") { args.verify = true; continue; }
  }
  args.out = args.out ?? path.join(args.dir, "SHA256SUMS");
  return args;
}

/** Every release-shaped file under `dir`, as paths relative to it, sorted. */
async function collectArtifacts(dir) {
  const found = [];
  async function walk(current) {
    let entries;
    try {
      entries = await fs.readdir(current, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        await walk(full);
        continue;
      }
      if (!entry.isFile()) continue;
      if (EXCLUDED_NAMES.has(entry.name)) continue;
      if (!RELEASE_EXTENSIONS.has(path.extname(entry.name).toLowerCase())) continue;
      found.push(path.relative(dir, full).split(path.sep).join("/"));
    }
  }
  await walk(dir);
  return found.sort();
}

/** Streamed, because an installer is hundreds of megabytes. */
async function sha256(file) {
  const hash = createHash("sha256");
  await new Promise((resolve, reject) => {
    createReadStream(file).on("data", (chunk) => hash.update(chunk)).on("end", resolve).on("error", reject);
  });
  return hash.digest("hex");
}

/**
 * The `sha256sum` manifest format: `<hex>  <name>` (two spaces, binary mode).
 * Deliberately not a bespoke JSON shape — the point is that `sha256sum -c
 * SHA256SUMS` works without this repository being involved.
 */
function formatLine(digest, name) {
  return `${digest}  ${name}\n`;
}

function parseManifest(text) {
  const entries = new Map();
  for (const line of text.split("\n")) {
    const match = /^([0-9a-f]{64}) [ *](.+)$/.exec(line.trim());
    if (match) entries.set(match[2], match[1]);
  }
  return entries;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const dir = path.resolve(args.dir);
  const artifacts = await collectArtifacts(dir);

  if (artifacts.length === 0) {
    // A release with no artifacts is a broken release, and a SHA256SUMS
    // containing nothing would look like a successful one.
    console.error(`checksums: no release artifacts under ${args.dir}`);
    process.exitCode = 1;
    return;
  }

  if (args.verify) {
    const manifestPath = path.resolve(args.out);
    const text = await fs.readFile(manifestPath, "utf8").catch(() => "");
    const expected = parseManifest(text);
    let failures = 0;
    for (const name of artifacts) {
      const actual = await sha256(path.join(dir, name));
      const want = expected.get(name);
      if (!want) {
        console.error(`checksums: MISSING  ${name}`);
        failures += 1;
      } else if (want !== actual) {
        console.error(`checksums: MISMATCH ${name}`);
        failures += 1;
      } else {
        console.log(`checksums: ok       ${name}`);
      }
    }
    // An entry naming a file that is not there is also a broken manifest: it
    // means an artifact was removed after signing.
    for (const name of expected.keys()) {
      if (!artifacts.includes(name)) {
        console.error(`checksums: ORPHAN   ${name}`);
        failures += 1;
      }
    }
    if (failures > 0) process.exitCode = 1;
    return;
  }

  let manifest = "";
  for (const name of artifacts) {
    manifest += formatLine(await sha256(path.join(dir, name)), name);
  }
  await fs.writeFile(path.resolve(args.out), manifest, "utf8");
  console.log(`checksums: wrote ${artifacts.length} entr${artifacts.length === 1 ? "y" : "ies"} to ${args.out}`);
}

await main();

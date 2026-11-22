#!/usr/bin/env node
/**
 * Vendor an embedded CPython runtime for the Office MCP sidecars (GUI_Plan 45 S5).
 *
 * ## Why a bundled interpreter rather than the one on PATH
 *
 * `McpPreflight` refuses a `python` sidecar unless this build ships a runtime,
 * and that refusal is the point: resolving `python` on PATH would run whatever
 * answers to the name on the user's machine — the same failure the catalog's
 * `connect-mcp-*` commands taught this codebase to prevent, except the thing being
 * run is a general-purpose interpreter. So the runtime is a *release artifact*
 * with pinned versions and digests, like the Node sidecars.
 *
 * ## Provenance
 *
 * Every archive is fetched from its publisher over HTTPS and checked against a
 * digest pinned below **before** a single byte is extracted. A mismatch fails the
 * build; there is no "warn and continue" path, because a runtime that does not
 * match its pin is either a re-release or a substitution and both need a human.
 *
 * The wheel digests are authoritative: they are what PyPI's own JSON API reports
 * for those files. The CPython digest is weaker — python.org publishes GPG and
 * sigstore signatures rather than a sha256 next to the file, so the value here
 * was recorded from the official URL on 2026-08-13 and is trust-on-first-use.
 * It still pins every *subsequent* build. Verifying the sigstore bundle would
 * make the first fetch trustworthy too and is the honest follow-up.
 *
 * ## Windows only, deliberately
 *
 * "Embeddable" CPython is a Windows distribution. macOS and Linux have no
 * equivalent single-directory build, and the product ships a Windows installer
 * (`gui:installer` → squirrel.windows). On other platforms this script refuses
 * and preflight keeps reporting `runtime-unavailable`, which is true there.
 */

// Logging contract: stdout reports archive names and build counts; stderr
// reports failures. No persistent execution log is written.
import { createHash } from "node:crypto";
import { readZipEntries, readZipEntry } from "./lib/zip.mjs";
import { mkdir, readFile, writeFile, rm, readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OUT_ROOT = path.join(ROOT, "resources", "mcp", "python");
const RUNTIME_DIR = path.join(OUT_ROOT, "runtime");
const SITE_PACKAGES = path.join(RUNTIME_DIR, "Lib", "site-packages");
const LICENSE_DIR = path.join(OUT_ROOT, "LICENSES");
// Under `node_modules` so it is already ignored by git and cleaned by a fresh install.
const CACHE_DIR = path.join(ROOT, "node_modules", ".cache", "connect-python-vendor");

/** CPython 3.12: the newest line every wheel below publishes a `cp312` build for. */
export const PYTHON_VERSION = "3.12.10";
const PYTHON = {
  url: `https://www.python.org/ftp/python/${PYTHON_VERSION}/python-${PYTHON_VERSION}-embed-amd64.zip`,
  sha256: "4acbed6dd1c744b0376e3b1cf57ce906f9dc9e95e68824584c8099a63025a3c3",
  bytes: 11_133_606,
};

/**
 * The Office libraries, pinned by the digest PyPI reports for each file.
 *
 * `lxml` and `Pillow` are the reason this is 55 MB rather than 25: both are
 * compiled extensions and both are python-pptx's own requirements, not choices
 * made here. openpyxl needs only the pure-Python `et_xmlfile`.
 */
export const WHEELS = [
  { name: "openpyxl", version: "3.1.5", file: "openpyxl-3.1.5-py2.py3-none-any.whl", url: "https://files.pythonhosted.org/packages/c0/da/977ded879c29cbd04de313843e76868e6e13408a94ed6b987245dc7c8506/openpyxl-3.1.5-py2.py3-none-any.whl", sha256: "5282c12b107bffeef825f4617dc029afaf41d0ea60823bbb665ef3079dc79de2" },
  { name: "et_xmlfile", version: "2.0.0", file: "et_xmlfile-2.0.0-py3-none-any.whl", url: "https://files.pythonhosted.org/packages/c1/8b/5fe2cc11fee489817272089c4203e679c63b570a5aaeb18d852ae3cbba6a/et_xmlfile-2.0.0-py3-none-any.whl", sha256: "7a91720bc756843502c3b7504c77b8fe44217c85c537d85037f0f536151b2caa" },
  { name: "python-pptx", version: "1.0.2", file: "python_pptx-1.0.2-py3-none-any.whl", url: "https://files.pythonhosted.org/packages/d9/4f/00be2196329ebbff56ce564aa94efb0fbc828d00de250b1980de1a34ab49/python_pptx-1.0.2-py3-none-any.whl", sha256: "160838e0b8565a8b1f67947675886e9fea18aa5e795db7ae531606d68e785cba" },
  { name: "lxml", version: "6.1.1", file: "lxml-6.1.1-cp312-cp312-win_amd64.whl", url: "https://files.pythonhosted.org/packages/1b/89/45198e9624762af2dfd2cb8782598477ceb29f6e59caab560388ae1f4ec1/lxml-6.1.1-cp312-cp312-win_amd64.whl", sha256: "26e6eda8d38c1fcab1090dd196ee87cbd13788e531937610e2589085de074e77" },
  { name: "pillow", version: "12.3.0", file: "pillow-12.3.0-cp312-cp312-win_amd64.whl", url: "https://files.pythonhosted.org/packages/45/89/da2f7971a317f83d807fdd4065c0af40208e59e692cc43d315a71a0e96d1/pillow-12.3.0-cp312-cp312-win_amd64.whl", sha256: "a2b55dd6b2a4c4b7d87ffa56bdb33fdc5fdb9a462173861a7bc097f17d91cb09" },
  { name: "XlsxWriter", version: "3.2.9", file: "xlsxwriter-3.2.9-py3-none-any.whl", url: "https://files.pythonhosted.org/packages/3a/0c/3662f4a66880196a590b202f0db82d919dd2f89e99a27fadef91c4a33d41/xlsxwriter-3.2.9-py3-none-any.whl", sha256: "9a5db42bc5dff014806c58a20b9eae7322a134abb6fce3c92c181bfb275ec5b3" },
  { name: "typing_extensions", version: "4.16.0", file: "typing_extensions-4.16.0-py3-none-any.whl", url: "https://files.pythonhosted.org/packages/49/d3/b8441a820a491ddfc024b0b0cf0393375b75ea13866d9c66727e54c2fc80/typing_extensions-4.16.0-py3-none-any.whl", sha256: "481caa481374e813c1b176ada14e97f1f67a4539ce9cfeb3f350d78d6370c2e8" },
];

// ---------------------------------------------------------------------------
// zip
// ---------------------------------------------------------------------------

/**
 * Extract into `dest`, refusing any entry that would land outside it.
 *
 * The archives are digest-pinned, so a traversal entry would mean the *publisher*
 * shipped one — but writing outside the output root is never a thing this script
 * should be able to do, and the check costs nothing.
 */
async function extractZip(buf, dest) {
  const entries = readZipEntries(buf);
  const withSep = dest.endsWith(path.sep) ? dest : dest + path.sep;
  let written = 0;
  for (const entry of entries) {
    if (entry.name.endsWith("/")) continue;
    const target = path.resolve(dest, entry.name);
    if (!target.startsWith(withSep)) throw new Error(`archive entry escapes the output directory: ${entry.name}`);
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, readZipEntry(buf, entry));
    written += 1;
  }
  return written;
}

// ---------------------------------------------------------------------------
// download
// ---------------------------------------------------------------------------

async function cached(url, sha256, label) {
  const file = path.join(CACHE_DIR, `${sha256.slice(0, 16)}-${path.basename(new URL(url).pathname)}`);
  const hit = await readFile(file).catch(() => undefined);
  if (hit && createHash("sha256").update(hit).digest("hex") === sha256) return hit;

  if (process.env.CONNECT_CODE_OFFLINE_BUILD === "1" || process.argv.includes("--check-cache")) {
    throw new Error(`${label}: verified local archive is missing. Run npm run gui:prepare:offline while online.`);
  }

  process.stdout.write(`  fetching ${label} … `);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${label}: HTTP ${response.status} from ${url}`);
  const body = Buffer.from(await response.arrayBuffer());
  const actual = createHash("sha256").update(body).digest("hex");
  if (actual !== sha256) {
    throw new Error(`${label}: digest mismatch.\n  expected ${sha256}\n  actual   ${actual}\n  source   ${url}`);
  }
  await mkdir(CACHE_DIR, { recursive: true });
  await writeFile(file, body);
  console.log(`${(body.length / 1048576).toFixed(1)} MB ok`);
  return body;
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

/**
 * Let the embedded interpreter see the vendored packages.
 *
 * The embeddable distribution ships a `._pth` file that pins `sys.path` and, by
 * design, leaves `site` disabled — that is what makes it embeddable rather than
 * an installation. Appending the site-packages directory is the supported way to
 * add libraries to it. `import site` stays commented out: enabling it would make
 * the interpreter pick up a per-user site directory outside this bundle, which is
 * exactly the "runs whatever is on the machine" behaviour being avoided.
 */
async function patchPathFile() {
  const names = await readdir(RUNTIME_DIR);
  const pth = names.find((name) => /^python\d+\._pth$/.test(name));
  if (!pth) throw new Error("the embeddable runtime has no ._pth file; its layout changed");
  const file = path.join(RUNTIME_DIR, pth);
  const current = await readFile(file, "utf8");
  if (current.includes("Lib\\site-packages")) return pth;
  await writeFile(file, `${current.trimEnd()}\nLib\\site-packages\n`, "utf8");
  return pth;
}

/** Copy each wheel's own license text out of its `.dist-info`, as the Node sidecars do. */
async function collectLicenses() {
  await mkdir(LICENSE_DIR, { recursive: true });
  const missing = [];
  for (const wheel of WHEELS) {
    const dirs = await readdir(SITE_PACKAGES, { withFileTypes: true });
    const info = dirs.find((d) => d.isDirectory() && d.name.endsWith(".dist-info")
      && d.name.toLowerCase().startsWith(wheel.name.replace(/-/g, "_").toLowerCase()));
    if (!info) { missing.push(wheel.name); continue; }
    /*
     * Ask METADATA which files are the licence, rather than guessing at names.
     *
     * Guessing was tried and was wrong twice in one run. `Pillow` and `lxml` put
     * their texts in a `licenses/` *directory*, so a name match followed by
     * `readFile` fails with EISDIR; `openpyxl` and `et_xmlfile` spell it
     * `LICENCE.rst`, which a `/^LICENSE/i` pattern misses by one character and
     * would have shipped their code with no licence text at all.
     *
     * `License-File:` is the packaging spec's own declaration, so it covers both
     * spellings and both layouts. The name pattern stays as a fallback for older
     * wheels that predate the field.
     */
    const infoDir = path.join(SITE_PACKAGES, info.name);
    const metadata = await readFile(path.join(infoDir, "METADATA"), "utf8").catch(() => "");
    const declared = [...metadata.matchAll(/^License-File:\s*(.+)$/gim)].map((match) => match[1].trim());

    const candidates = declared.length > 0 ? declared : await (async () => {
      const found = [];
      for (const entry of await readdir(infoDir, { withFileTypes: true })) {
        if (entry.isDirectory() && /^(licenses|license_files)$/i.test(entry.name)) {
          for (const file of await readdir(path.join(infoDir, entry.name))) found.push(`${entry.name}/${file}`);
        } else if (entry.isFile() && /^(LICEN[CS]E|COPYING|NOTICE)/i.test(entry.name)) {
          found.push(entry.name);
        }
      }
      return found;
    })();

    const texts = [];
    for (const relative of candidates) {
      // A wheel may list the file under `licenses/` while storing it at the root
      // (or the reverse), so both are tried before giving up on that entry.
      for (const attempt of [relative, path.posix.basename(relative), `licenses/${path.posix.basename(relative)}`]) {
        const text = await readFile(path.join(infoDir, attempt), "utf8").catch(() => undefined);
        if (text !== undefined) { texts.push(`===== ${relative} =====\n${text}`); break; }
      }
    }
    if (texts.length === 0) { missing.push(wheel.name); continue; }
    await writeFile(path.join(LICENSE_DIR, `${wheel.name}-LICENSE.txt`), texts.join("\n\n"), "utf8");
  }
  if (missing.length > 0) {
    // Same rule as `npm-bundle`: shipping third-party code without its license is
    // a build failure, not a warning.
    throw new Error(`no license text found for: ${missing.join(", ")}`);
  }
}

async function main() {
  if (process.platform !== "win32" && !process.argv.includes("--force")) {
    /*
     * Two callers, two right answers.
     *
     * A person typing `npm run mcp:python` on macOS asked for something this
     * script cannot do, and a non-zero exit says so. The packaging chain runs it
     * unconditionally and must not fail there — the Windows installer is built on
     * Windows, and every other platform legitimately has no interpreter to
     * vendor. `--if-supported` is that caller.
     */
    const message = `embedded CPython is a Windows distribution; nothing to vendor on ${process.platform}.`;
    if (process.argv.includes("--if-supported")) {
      console.log(`${message} skipping.`);
      return;
    }
    console.error(message);
    console.error("Preflight reports `runtime-unavailable` for the python sidecars there, which is accurate.");
    process.exit(1);
  }

  if (process.argv.includes("--check-cache")) {
    await cached(PYTHON.url, PYTHON.sha256, `CPython ${PYTHON_VERSION}`);
    for (const wheel of WHEELS) await cached(wheel.url, wheel.sha256, `${wheel.name} ${wheel.version}`);
    console.log("Python vendor cache verified.");
    return;
  }

  console.log(`vendoring CPython ${PYTHON_VERSION} + ${WHEELS.length} wheels`);
  const runtime = await cached(PYTHON.url, PYTHON.sha256, `CPython ${PYTHON_VERSION}`);
  if (runtime.length !== PYTHON.bytes) throw new Error("CPython archive size disagrees with the pin");

  // Rebuild from scratch: a leftover file from a previous pin would ship silently.
  await rm(OUT_ROOT, { recursive: true, force: true });
  await mkdir(SITE_PACKAGES, { recursive: true });

  let files = await extractZip(runtime, RUNTIME_DIR);
  for (const wheel of WHEELS) {
    const body = await cached(wheel.url, wheel.sha256, `${wheel.name} ${wheel.version}`);
    files += await extractZip(body, SITE_PACKAGES);
  }

  const pth = await patchPathFile();
  await collectLicenses();

  /*
   * Per-file digests for the interpreter binaries, so preflight can check what it
   * is about to execute.
   *
   * The archive digest above is a *build-time* fact: it says the download was not
   * tampered with. It says nothing about the files sitting in an installation
   * months later. The node sidecars get this for free — one bundled file, one
   * manifest digest — and a vendored interpreter breaks that shape, so the
   * equivalent has to be recorded explicitly.
   *
   * Scope is `python.exe` plus `python3*.dll`, which is the interpreter itself.
   * `site-packages` is deliberately not covered: it is 700 files and hashing them
   * on every server start would be a real cost for a weaker threat model than the
   * one installer signing (WV-01) closes. Stated here rather than implied.
   */
  const interpreter = [];
  for (const name of (await readdir(RUNTIME_DIR)).sort()) {
    if (!/^python\.exe$|^python\d*\.dll$/i.test(name)) continue;
    const bytes = await readFile(path.join(RUNTIME_DIR, name));
    interpreter.push({ file: name, sha256: createHash("sha256").update(bytes).digest("hex") });
  }
  if (interpreter.length === 0) throw new Error("no interpreter binaries found to record; the embeddable layout changed");

  const record = {
    schema: 2,
    platform: "win32-x64",
    python: { version: PYTHON_VERSION, sha256: PYTHON.sha256, pathFile: pth, interpreter },
    packages: WHEELS.map(({ name, version, sha256 }) => ({ name, version, sha256 })),
  };
  await writeFile(path.join(OUT_ROOT, "vendor.json"), `${JSON.stringify(record, null, 2)}\n`, "utf8");

  console.log(`vendored ${files} files into resources/mcp/python`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(`python vendoring failed: ${error.message}`);
    process.exit(1);
  });
}

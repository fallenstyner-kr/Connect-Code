#!/usr/bin/env node
/**
 * Build the bundled MCP sidecars and record their digests (GUI_Plan 42 L1-1).
 *
 * Kept out of `npm run compile` on purpose. The compile step runs constantly
 * during development; bundling is a packaging concern whose output is a
 * *release artifact* with a digest, and regenerating that digest on every
 * incremental build would make the manifest churn without meaning.
 *
 * `--check` verifies that what is on disk matches the manifest and that the
 * manifest covers every sidecar the catalog declares. That is the form the
 * release gate uses: it fails on a stale artifact rather than shipping one.
 */

import { build } from "esbuild";
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile, copyFile, access } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const RESOURCE_ROOT = path.join(ROOT, "resources", "mcp");
const MANIFEST_PATH = path.join(RESOURCE_ROOT, "manifest.json");

/**
 * What to build. `entry` must match the catalog's `sidecar.entry` exactly —
 * `--check` asserts that, because a rename in one place and not the other is
 * how a resolver ends up looking for a file nobody produces.
 *
 * `build` selects the strategy, because the target architecture has three kinds
 * of server and they are packaged differently:
 *
 * | build | source | ships |
 * | --- | --- | --- |
 * | `first-party-ts` | a TS entry in this repo | one bundled `.cjs`, no supply chain |
 * | `npm-bundle` | a third-party npm package | one bundled `.cjs` + its LICENSE |
 * | `python-vendored` | a Python package + embedded interpreter | reserved — see below |
 *
 * `npm-bundle` deliberately produces a single file rather than vendoring
 * `node_modules`: Electron Packager copies only `desktop/`, so a sidecar that
 * still needed sibling modules at runtime would be missing them in the packaged
 * app — the same failure `verify-main-externals` exists to prevent for the main
 * bundle.
 *
 * Two descriptor fields are orthogonal to `build`, because "whose code is this"
 * and "what does the bundle need beside it" are separate questions:
 *
 * - `bundledPackages` names third-party packages inlined into the bundle. Their
 *   licence text must ship, and the build fails if it cannot be found. Declaring
 *   it is what keeps `first-party-ts` honest once such a server exists: the
 *   entry is ours, the supply chain is not, and the descriptor says both.
 * - `runtimeAssets` names *data files* the bundled code reads by path at run
 *   time, copied to a location relative to the artifact.
 *
 * `runtimeAssets` is not a reversal of the single-file rule. That rule is about
 * **module resolution** — a bundle that still calls `require('some-package')`
 * has nothing to resolve against in a packaged app. A JSON file copied to a
 * known relative path is resolved by the build, not by Node, and is as pinned as
 * the bundle itself. GUI_Plan 45 §3.2 judged `playwright-core` ineligible for
 * bundling because it reads `browsers.json` from its package root; measurement
 * (2026-08-13) showed that root is `path.join(__dirname, "..")`, so placing the
 * artifact at `<id>/lib/server.cjs` and its data at `<id>/` reproduces the real
 * package layout in two small files. A bundled `playwright-core` then drives
 * system Edge with no vendored `node_modules` and no browser download.
 *
 * `python-vendored` ships a Python entry point that runs on the interpreter
 * `scripts/vendor-python-runtime.mjs` places in `resources/mcp/python/runtime`.
 * There is nothing to bundle — CPython imports from `site-packages` — so the
 * build's job is to prove the runtime is there and copy the server beside it.
 */
const SIDECARS = [
  {
    id: "filesystem",
    build: "first-party-ts",
    source: path.join(ROOT, "src", "sidecars", "filesystem", "server.ts"),
    entry: "node/filesystem/server.cjs",
    version: "1.0.0",
    license: "MIT",
    licenseSource: path.join(ROOT, "LICENSE"),
  },
  {
    // GUI_Plan 45 S2. Also `first-party-ts` — it reaches ComfyUI over the
    // global `fetch`, so nothing third-party ends up in the bundle even though
    // it is the first sidecar that opens a socket.
    id: "comfyui-image",
    build: "first-party-ts",
    source: path.join(ROOT, "src", "sidecars", "comfyui", "server.ts"),
    entry: "node/comfyui-image/server.cjs",
    version: "1.0.0",
    license: "MIT",
    licenseSource: path.join(ROOT, "LICENSE"),
  },
  {
    /*
     * GUI_Plan 45 S4. First-party entry, third-party engine.
     *
     * `lib/` in the path is load-bearing, not tidiness: `playwright-core`
     * computes its package root as `path.join(__dirname, "..")`, so the artifact
     * has to sit one directory below the assets for that to land on them.
     */
    id: "playwright",
    build: "first-party-ts",
    source: path.join(ROOT, "src", "sidecars", "playwright", "server.ts"),
    entry: "node/playwright/lib/server.cjs",
    version: "1.0.0",
    license: "MIT AND Apache-2.0",
    licenseSource: path.join(ROOT, "LICENSE"),
    bundledPackages: [{ package: "playwright-core", licenseFile: "LICENSE" }],
    runtimeAssets: [{ package: "playwright-core", files: ["browsers.json", "package.json"], dest: ".." }],
    /*
     * `playwright-core` requires `chromium-bidi` from inside a lazy init block
     * without declaring it, and it is not installed. Only the BiDi path reaches
     * it at run time, but esbuild resolves statically and the bundle fails
     * without this.
     */
    external: ["chromium-bidi", "chromium-bidi/*"],
  },
  {
    /*
     * Plan 173 §2. The context store sidecar for **external** MCP clients — our own hosts use the store in-process and never launch it, so
     * it is deliberately absent from `BuiltinMcpCatalog` (adding it there would pin a tool inventory, expose it through the bridge and show
     * the native context tools twice). `hostLaunched: false` turns the catalog check around for this entry: it must NOT be declared.
     * `node:sqlite` stays a runtime `require` (esbuild keeps `node:` built-ins external for `platform: "node"`; `--check` asserts it).
     */
    id: "context-store",
    build: "first-party-ts",
    source: path.join(ROOT, "src", "sidecars", "context-store", "server.ts"),
    entry: "node/context-store/server.cjs",
    version: "1.0.0",
    license: "MIT",
    licenseSource: path.join(ROOT, "LICENSE"),
    hostLaunched: false,
    requiresInBundle: ["node:sqlite"],
  },
  {
    /*
     * GUI_Plan 45 S5. One file, two catalog entries.
     *
     * `excel` and `ppt` are separate `ToolDomain`s — `NATIVE_COVERED_CATALOG_IDS`
     * maps each to its own id so `tools.preferNative` can hand one domain to the
     * native implementation and the other to MCP. That needs two catalog entries,
     * but not two servers: the MCP scaffolding, workspace-root boundary, and path
     * checks are identical, and copying them is the drift this repo keeps paying
     * for. The entries differ by `args: ["--domain", …]`, and each process then
     * advertises only its own domain's tools.
     */
    id: "office",
    build: "python-vendored",
    source: path.join(ROOT, "src", "sidecars", "python", "office", "server.py"),
    entry: "python/office/server.py",
    version: "1.0.0",
    license: "MIT",
    licenseSource: path.join(ROOT, "LICENSE"),
  },
];

/** Where `vendor-python-runtime.mjs` puts the interpreter. */
const PYTHON_RUNTIME_DIR = path.join(RESOURCE_ROOT, "python", "runtime");

/**
 * Every data file a sidecar needs beside its entry, by basename.
 *
 * Exported so the installer-payload check can be held to the same list. The
 * manifest names entry files only, so anything copied *beside* one was invisible
 * to that check — it shipped absent and failed at the first tool call, which is
 * the exact category that check exists for.
 */
export function sidecarRuntimeAssets() {
  return SIDECARS.flatMap((sidecar) => (sidecar.runtimeAssets ?? []).flatMap((asset) => asset.files.map((file) => path.posix.basename(file))));
}

async function sha256(file) {
  return createHash("sha256").update(await readFile(file)).digest("hex");
}

async function exists(file) {
  try {
    await access(file);
    return true;
  } catch {
    return false;
  }
}

/** Resolve the entry file this sidecar's strategy feeds to the bundler. */
async function resolveBuildEntry(sidecar) {
  if (sidecar.build === "first-party-ts") return sidecar.source;
  if (sidecar.build === "npm-bundle") {
    const packageRoot = path.join(ROOT, "node_modules", sidecar.package);
    if (!await exists(packageRoot)) {
      throw new Error(`sidecar ${sidecar.id}: ${sidecar.package} is not installed. Add it as a dependency before bundling.`);
    }
    return path.join(packageRoot, sidecar.packageEntry);
  }
  throw new Error(`sidecar ${sidecar.id}: unknown build strategy ${JSON.stringify(sidecar.build)}`);
}

/**
 * Ship the licence text of every third-party package inlined into a bundle.
 *
 * A failure here stops the build. Shipping someone's code without their licence
 * is not a warning-level problem, and the `npm-bundle` strategy has enforced the
 * same rule since it existed — this extends it to a first-party entry that
 * bundles a third-party engine, which is the shape `playwright` introduced.
 */
async function copyBundledLicenses(sidecar, outDir) {
  for (const dependency of sidecar.bundledPackages ?? []) {
    const source = path.join(ROOT, "node_modules", dependency.package, dependency.licenseFile ?? "LICENSE");
    if (!await exists(source)) {
      throw new Error(`sidecar ${sidecar.id}: no license file at ${dependency.package}/${dependency.licenseFile ?? "LICENSE"}; a bundled dependency must ship its license.`);
    }
    await copyFile(source, path.join(outDir, `${dependency.package}-LICENSE.txt`));
  }
}

/** Copy the data files a bundle reads by path at run time, relative to the artifact. */
async function copyRuntimeAssets(sidecar, outDir) {
  const copied = [];
  for (const asset of sidecar.runtimeAssets ?? []) {
    const destDir = path.resolve(outDir, asset.dest ?? ".");
    await mkdir(destDir, { recursive: true });
    for (const file of asset.files) {
      const source = path.join(ROOT, "node_modules", asset.package, file);
      if (!await exists(source)) {
        // Loud, because the bundle would still *build* — it fails at the user's
        // first tool call instead, which is what §3.2 warned about.
        throw new Error(`sidecar ${sidecar.id}: runtime asset ${asset.package}/${file} is missing.`);
      }
      await copyFile(source, path.join(destDir, path.basename(file)));
      copied.push(path.basename(file));
    }
  }
  return copied;
}

/**
 * A Python sidecar is copied, not bundled.
 *
 * The interpreter has to exist first: without it the entry would be shipped with
 * nothing able to run it, and preflight would report `missing-sidecar` — a true
 * statement about the wrong file. The message names the command that fixes it.
 */
/**
 * Platforms where a python sidecar can exist at all.
 *
 * Embedded CPython is a Windows distribution, so on macOS and Linux there is
 * nothing to vendor and nothing to ship — and `preflightDefinition` already
 * reports `runtime-unavailable` there, which is true rather than a downgrade.
 * Skipping keeps `npm run mcp:prepare` usable on those platforms instead of
 * failing on an artifact they can never have.
 */
export function pythonSupportedHere(platform = process.platform) {
  return platform === "win32";
}

async function buildPython(sidecar, outfile) {
  if (!await exists(path.join(RESOURCE_ROOT, "python", "vendor.json"))) {
    throw new Error(`sidecar ${sidecar.id}: no vendored Python runtime. Run \`npm run mcp:python\` first.`);
  }
  await copyFile(sidecar.source, outfile);
}

async function buildOne(sidecar) {
  const outfile = path.join(RESOURCE_ROOT, sidecar.entry);
  const outDir = path.dirname(outfile);
  await mkdir(outDir, { recursive: true });

  if (sidecar.build === "python-vendored") {
    await buildPython(sidecar, outfile);
  } else {
    await build({
      entryPoints: [await resolveBuildEntry(sidecar)],
      outfile,
      bundle: true,
      platform: "node",
      format: "cjs",
      target: "node18",
      // Not minified: this file executes with the user's own privileges, and a
      // reviewer being able to read what ships is worth more than the kilobytes.
      minify: false,
      legalComments: "inline",
      logLevel: "warning",
      external: sidecar.external ?? [],
    });
  }

  // A bundled third-party server must ship its own license text, not this repo's.
  const licenseSource = sidecar.build === "npm-bundle"
    ? path.join(ROOT, "node_modules", sidecar.package, sidecar.licenseFile ?? "LICENSE")
    : sidecar.licenseSource;
  if (licenseSource && await exists(licenseSource)) {
    await copyFile(licenseSource, path.join(outDir, "LICENSE.txt"));
  } else if (sidecar.build === "npm-bundle") {
    throw new Error(`sidecar ${sidecar.id}: no license file found in ${sidecar.package}; a bundled third-party server must ship its license.`);
  }

  await copyBundledLicenses(sidecar, outDir);
  const assets = await copyRuntimeAssets(sidecar, outDir);

  return {
    id: sidecar.id,
    entry: sidecar.entry,
    version: sidecar.version,
    license: sidecar.license,
    sha256: await sha256(outfile),
    ...(assets.length > 0 ? { runtimeAssets: assets } : {}),
  };
}

async function readManifest() {
  try {
    return JSON.parse(await readFile(MANIFEST_PATH, "utf8"));
  } catch {
    return undefined;
  }
}

/** Catalog entries that declare a sidecar, read without importing the TS build. */
async function declaredSidecarEntries() {
  const catalog = await readFile(path.join(ROOT, "src", "engine", "mcp", "BuiltinMcpCatalog.ts"), "utf8");
  return [...catalog.matchAll(/sidecar:\s*\{[^}]*entry:\s*"([^"]+)"/g)].map((match) => match[1]);
}

/**
 * The catalog ↔ script correspondence (pure — exported for the test). Every catalog entry must be built here, every built host sidecar must
 * be declared, and a sidecar marked `hostLaunched: false` (Plan 173) must NOT be declared.
 */
export function catalogCorrespondenceProblems(sidecars, declared) {
  const problems = [];
  for (const entry of declared) {
    const sidecar = sidecars.find((s) => s.entry === entry);
    if (!sidecar) problems.push(`catalog declares a sidecar this script does not build: ${entry}`);
    else if (sidecar.hostLaunched === false) problems.push(`catalog declares a sidecar that hosts must not launch: ${entry}`);
  }
  for (const sidecar of sidecars) {
    if (sidecar.hostLaunched === false) continue;
    if (!declared.includes(sidecar.entry)) problems.push(`this script builds a sidecar the catalog does not declare: ${sidecar.entry}`);
  }
  return problems;
}

/** Read-only view of what this script builds (for tests). */
export function builtinSidecarDefinitions() {
  return SIDECARS.map((sidecar) => ({ ...sidecar }));
}

export { declaredSidecarEntries };

async function check() {
  const manifest = await readManifest();
  const problems = [];
  if (!manifest) problems.push("resources/mcp/manifest.json is missing — run `npm run mcp:prepare`.");

  const KNOWN_BUILDS = ["first-party-ts", "npm-bundle", "python-vendored"];
  for (const sidecar of SIDECARS) {
    if (!KNOWN_BUILDS.includes(sidecar.build)) problems.push(`sidecar ${sidecar.id} has an unknown build strategy: ${sidecar.build}`);
    // Same rule as the build: an artifact this platform cannot produce is not a
    // missing artifact. The catalog↔script correspondence below still runs, so a
    // rename is caught everywhere.
    if (sidecar.build === "python-vendored" && !pythonSupportedHere()) continue;
    const outfile = path.join(RESOURCE_ROOT, sidecar.entry);
    if (!await exists(outfile)) {
      problems.push(`sidecar artifact missing: ${sidecar.entry}`);
      continue;
    }
    const recorded = manifest?.sidecars?.find((s) => s.id === sidecar.id);
    if (!recorded) {
      problems.push(`manifest has no entry for sidecar: ${sidecar.id}`);
      continue;
    }
    const actual = await sha256(outfile);
    if (actual !== recorded.sha256) problems.push(`sidecar digest mismatch: ${sidecar.entry}`);
    if (recorded.entry !== sidecar.entry) problems.push(`manifest entry path disagrees with the build: ${sidecar.id}`);

    /*
     * The artifact being present is not the same as it being runnable, and these
     * two are exactly where that gap lives: a bundle whose data files were not
     * copied builds fine and dies at the first tool call, and a Python entry
     * without an interpreter is a file nothing can execute.
     */
    for (const asset of sidecar.runtimeAssets ?? []) {
      for (const file of asset.files) {
        const target = path.resolve(path.dirname(outfile), asset.dest ?? ".", path.basename(file));
        if (!await exists(target)) problems.push(`runtime asset missing for ${sidecar.id}: ${path.basename(file)}`);
      }
    }
    for (const dependency of sidecar.bundledPackages ?? []) {
      if (!await exists(path.join(path.dirname(outfile), `${dependency.package}-LICENSE.txt`))) {
        problems.push(`bundled dependency license missing for ${sidecar.id}: ${dependency.package}`);
      }
    }
    if (sidecar.build === "python-vendored" && !await exists(path.join(PYTHON_RUNTIME_DIR, "python.exe"))) {
      problems.push(`sidecar ${sidecar.id} needs the vendored Python runtime — run \`npm run mcp:python\`.`);
    }
    // Plan 173 V-05: a runtime built-in the bundle must still `require` at run time (not inlined, not dropped).
    if (sidecar.requiresInBundle?.length) {
      const text = await readFile(outfile, "utf8");
      for (const name of sidecar.requiresInBundle) {
        if (!text.includes(`require("${name}")`)) problems.push(`sidecar ${sidecar.id} bundle does not require ${name} at run time`);
      }
    }
  }

  // The catalog and this script must name the same files, or the resolver looks
  // for something no build produces. A sidecar our hosts never launch
  // (`hostLaunched: false`, Plan 173) is checked the other way round: the
  // catalog must not declare it.
  problems.push(...catalogCorrespondenceProblems(SIDECARS, await declaredSidecarEntries()));

  if (problems.length > 0) {
    console.error("built-in MCP sidecar check failed:");
    for (const problem of problems) console.error(`  - ${problem}`);
    process.exit(1);
  }
  console.log(`built-in MCP sidecars OK (${SIDECARS.length}: ${SIDECARS.map((s) => `${s.id}/${s.build}`).join(", ")})`);
}

async function main() {
  if (process.argv.includes("--check")) return check();
  await mkdir(RESOURCE_ROOT, { recursive: true });
  const built = [];
  for (const sidecar of SIDECARS) {
    if (sidecar.build === "python-vendored" && !pythonSupportedHere()) {
      console.log(`skipped ${sidecar.entry}  (no embedded CPython on ${process.platform})`);
      continue;
    }
    built.push(await buildOne(sidecar));
  }
  const manifest = {
    schema: 1,
    // No build timestamp: it would change the manifest on every run and make
    // reproducible-build comparison noisy, for information the digests already
    // pin more usefully.
    sidecars: built,
  };
  await writeFile(MANIFEST_PATH, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  for (const sidecar of built) console.log(`built ${sidecar.entry}  sha256=${sidecar.sha256}`);
}

// 스크립트로 직접 실행될 때만 돈다. import 한 번이 릴리스 빌드를 시작하는 일이 없도록 —
// 고지 생성기가 벤더 스크립트를 import하는 것과 같은 형태가 여기서도 가능하다.
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}

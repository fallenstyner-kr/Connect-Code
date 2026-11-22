/**
 * SBOM generator (GUI_Plan 22 §8 "SBOM", 23 §6).
 *
 * Emits a CycloneDX 1.5 JSON document describing the production dependency
 * closure of the extension/CLI package and the desktop package. The tree is
 * read from `package-lock.json` so the output reflects what `npm ci` actually
 * installs, not the semver ranges in package.json.
 *
 * Usage:
 *   node scripts/generate-sbom.mjs [--out <path>] [--include-dev]
 */

import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/**
 * Build the component list from the lockfile's flat `packages` map.
 * Root ("") and link entries are skipped; workspace packages are emitted as
 * components so the desktop app appears in the bill of materials.
 *
 * `locations`, when given, selects an explicit set of lockfile locations and
 * the `includeDev` flag no longer applies — the caller has already decided what
 * ships. The notices generator needs this because dev/prod classification does
 * not predict what Vite bundles into app.asar (see `redistributed-closure.mjs`).
 */
export function buildComponents(lock, { includeDev = false, locations } = {}) {
  const packages = lock.packages ?? {};
  const components = [];
  for (const [location, entry] of Object.entries(packages)) {
    if (location === "" || entry.link === true) continue;
    if (locations ? !locations.has(location) : !includeDev && entry.dev === true) continue;
    const name = entry.name ?? nameFromLocation(location);
    if (!name || !entry.version) continue;
    const component = {
      type: "library",
      "bom-ref": `pkg:npm/${encodeURIComponent(name)}@${entry.version}`,
      name,
      version: entry.version,
      purl: `pkg:npm/${name.replace("@", "%40")}@${entry.version}`,
      scope: entry.dev === true ? "optional" : "required",
    };
    if (entry.license) component.licenses = [{ license: { id: String(entry.license) } }];
    if (typeof entry.resolved === "string") component.externalReferences = [{ type: "distribution", url: entry.resolved }];
    if (typeof entry.integrity === "string") {
      const hash = integrityToHash(entry.integrity);
      if (hash) component.hashes = [hash];
    }
    components.push(component);
  }
  // Deterministic ordering keeps the SBOM diffable across releases.
  return components.sort((a, b) => (a.purl < b.purl ? -1 : a.purl > b.purl ? 1 : 0));
}

function nameFromLocation(location) {
  const marker = "node_modules/";
  const index = location.lastIndexOf(marker);
  return index >= 0 ? location.slice(index + marker.length) : location;
}

/** `sha512-<base64>` from the lockfile becomes a CycloneDX hash entry. */
export function integrityToHash(integrity) {
  const [algorithm, value] = integrity.split("-", 2);
  if (!value) return undefined;
  const alg = algorithm === "sha512" ? "SHA-512" : algorithm === "sha256" ? "SHA-256" : algorithm === "sha1" ? "SHA-1" : undefined;
  if (!alg) return undefined;
  return { alg, content: Buffer.from(value, "base64").toString("hex") };
}

export function buildSbom({ rootPackage, desktopPackage, lock, includeDev }) {
  const components = buildComponents(lock, { includeDev });
  if (desktopPackage) {
    components.unshift({
      type: "application",
      "bom-ref": `pkg:npm/${desktopPackage.name}@${desktopPackage.version}`,
      name: desktopPackage.name,
      version: desktopPackage.version,
      purl: `pkg:npm/${desktopPackage.name}@${desktopPackage.version}`,
      scope: "required",
    });
  }
  const serial = createHash("sha256")
    .update(`${rootPackage.name}@${rootPackage.version}:${components.length}`)
    .digest("hex");
  return {
    bomFormat: "CycloneDX",
    specVersion: "1.5",
    serialNumber: `urn:uuid:${serial.slice(0, 8)}-${serial.slice(8, 12)}-4${serial.slice(13, 16)}-a${serial.slice(17, 20)}-${serial.slice(20, 32)}`,
    version: 1,
    metadata: {
      // No wall-clock timestamp: a byte-identical rebuild must produce a
      // byte-identical SBOM so release checksums stay verifiable.
      component: {
        type: "application",
        "bom-ref": `pkg:npm/${rootPackage.name}@${rootPackage.version}`,
        name: rootPackage.name,
        version: rootPackage.version,
        licenses: rootPackage.license ? [{ license: { id: rootPackage.license } }] : undefined,
      },
      tools: [{ vendor: "CONNECT Code", name: "generate-sbom", version: rootPackage.version }],
    },
    components,
  };
}

async function readJson(relative) {
  return JSON.parse(await fs.readFile(path.join(repoRoot, relative), "utf8"));
}

async function main() {
  const argv = process.argv.slice(2);
  const outIndex = argv.indexOf("--out");
  const outPath = outIndex >= 0 && argv[outIndex + 1]
    ? path.resolve(repoRoot, argv[outIndex + 1])
    : path.join(repoRoot, "out", "sbom.cdx.json");
  const includeDev = argv.includes("--include-dev");

  const rootPackage = await readJson("package.json");
  const desktopPackage = await readJson("desktop/package.json").catch(() => undefined);
  const lock = await readJson("package-lock.json").catch(() => {
    throw new Error("package-lock.json not found — run `npm install` before generating an SBOM.");
  });

  const sbom = buildSbom({ rootPackage, desktopPackage, lock, includeDev });
  const json = `${JSON.stringify(sbom, null, 2)}\n`;
  await fs.mkdir(path.dirname(outPath), { recursive: true });
  await fs.writeFile(outPath, json, "utf8");
  const digest = createHash("sha256").update(json).digest("hex");
  await fs.writeFile(`${outPath}.sha256`, `${digest}  ${path.basename(outPath)}\n`, "utf8");
  process.stdout.write(`SBOM written: ${path.relative(repoRoot, outPath)} (${sbom.components.length} components)\nSHA-256: ${digest}\n`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
  });
}

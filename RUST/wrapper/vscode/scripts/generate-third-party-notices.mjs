/**
 * THIRD-PARTY-NOTICES generator (GUI_Plan 14 §374·375 — F-2).
 *
 * Builds the OSS license inventory from the same lockfile the SBOM reads, so
 * the notices describe what `npm ci` actually installs rather than the semver
 * ranges in package.json.
 *
 * Generated rather than hand-written on purpose: a hand-maintained notices file
 * is accurate on the day it is written and wrong by the next dependency bump,
 * and nothing about it fails loudly when it drifts.
 *
 * ## The inventory covers what ships, not what package.json calls a dependency
 *
 * An earlier version of this script listed the production dependency closure,
 * reasoning that "build tooling is not distributed". That reasoning does not
 * hold for a Vite-bundled Electron app: `monaco-editor`, `@tiptap/*` and
 * `prosemirror-*` are declared as devDependencies and are nevertheless copied
 * into app.asar — along with a font — because Vite bundles everything that is
 * not `electron` or a Node built-in. The result was a notices file with 11
 * entries for an installer carrying hundreds.
 *
 * `redistributed-closure.mjs` now decides membership by asking whether the
 * build copies the package, which is the question an attribution obligation
 * actually turns on.
 *
 * Scope: this produces the *inventory*. Legal review of the wording and of any
 * obligations the licenses impose is GUI_Plan 35 WV-04 and is not attempted here.
 *
 * Usage:
 *   node scripts/generate-third-party-notices.mjs [--out <path>] [--check]
 *
 * `--check` regenerates in memory and exits non-zero if the file on disk
 * differs — which is what makes this useful in CI.
 */

import fs from "node:fs/promises";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { buildComponents } from "./generate-sbom.mjs";
import { redistributedClosure, rootNamesFromSources } from "./redistributed-closure.mjs";
// The vendored Python pins are *source*, not a build output — see `vendoredPythonComponents`.
import { PYTHON_VERSION, WHEELS } from "./vendor-python-runtime.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/**
 * Source trees whose imports end up inside the installer.
 *
 * `src` is here because the desktop app reaches it through the `@core/*` path
 * aliases, so its imports are bundled just as `desktop/src`'s are.
 */
const BUNDLED_SOURCE_ROOTS = ["desktop/src", "src"];

const SOURCE_EXTENSIONS = new Set([".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"]);

/** Read every source file under `dir`, skipping anything a build would not read. */
async function readSourceTree(dir) {
  const sources = [];
  const entries = await fs.readdir(dir, { withFileTypes: true }).catch(() => []);
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === "node_modules" || entry.name.startsWith(".")) continue;
      sources.push(...(await readSourceTree(full)));
      continue;
    }
    if (!SOURCE_EXTENSIONS.has(path.extname(entry.name))) continue;
    if (entry.name.endsWith(".d.ts")) continue;
    sources.push(await fs.readFile(full, "utf8"));
  }
  return sources;
}

/**
 * Licenses that carry an attribution obligation and therefore have to appear.
 *
 * Not an allowlist — anything not listed here is still reported, and unknown
 * licenses are called out explicitly rather than quietly omitted, because a
 * dependency whose license could not be read is exactly the one worth looking at.
 */
const NOTABLE_COPYLEFT = ["GPL-2.0", "GPL-3.0", "AGPL-3.0", "LGPL-2.1", "LGPL-3.0", "MPL-2.0", "EPL-2.0"];

/**
 * Copyleft detection over SPDX *expressions*, not bare identifiers.
 *
 * npm records compound expressions — `(MIT OR GPL-3.0-or-later)` is real and
 * present in this tree. Exact-set membership misses those entirely, which is
 * the worst outcome: the obligation is invisible precisely where it is least
 * obvious. Substring matching over-reports instead, and over-reporting only
 * costs a reviewer one extra look.
 */
export function copyleftTerms(licenseId) {
  return NOTABLE_COPYLEFT.filter((term) => licenseId.includes(term));
}

/**
 * `(MIT OR GPL-3.0-or-later)` lets the distributor take MIT, so it is a
 * different kind of item from a term that binds unconditionally. Both get
 * reported; only the second is a constraint on how we ship.
 */
export function offersLicenseChoice(licenseId) {
  return / OR /i.test(licenseId);
}

/** Group components by license id so the file reads as a summary, not a dump. */
export function groupByLicense(components) {
  const groups = new Map();
  for (const component of components) {
    const id = component.licenses?.[0]?.license?.id ?? "UNKNOWN";
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(component);
  }
  return new Map(
    [...groups.entries()].sort(([a], [b]) => {
      // UNKNOWN sorts last: it is a to-do list, not a result.
      if (a === "UNKNOWN") return 1;
      if (b === "UNKNOWN") return -1;
      return a < b ? -1 : a > b ? 1 : 0;
    }),
  );
}

export function renderNotices({ groups, appName, appVersion, totalCount }) {
  const lines = [];
  lines.push(`# Third-Party Notices — ${appName} ${appVersion}`);
  lines.push("");
  lines.push(
    "이 문서는 설치본(`app.asar`)에 실제로 복사되는 오픈소스 구성 요소와 라이선스 목록입니다.",
  );
  lines.push(
    "포함 기준은 package.json의 dependencies/devDependencies 구분이 **아니라 번들 여부**입니다 —",
  );
  lines.push(
    "Vite가 `electron`과 Node 빌트인을 제외한 전부를 번들하므로, devDependency로 선언된 패키지도 재배포됩니다.",
  );
  lines.push(
    "`scripts/generate-third-party-notices.mjs`가 `package-lock.json`에서 생성하므로 직접 편집하지 마십시오.",
  );
  lines.push(
    "**범위 밖**: VS2022 VSIX는 Node 런타임(`Runtime\\node.exe`)을 함께 담으며, 그 라이선스 전문은",
  );
  lines.push(
    "같은 폴더의 `LICENSE.node.txt`로 산출물 안에서 함께 배포됩니다 — npm 의존성이 아니라 여기 목록에 없습니다.",
  );
  lines.push("");
  lines.push(`총 ${totalCount}개 구성 요소, ${groups.size}종 라이선스.`);
  lines.push("");

  const unknown = groups.get("UNKNOWN") ?? [];
  if (unknown.length > 0) {
    lines.push("> **확인 필요**: 아래 목록 중 `UNKNOWN` 항목은 lockfile에 라이선스 필드가 없습니다.");
    lines.push("> 배포 전에 각 패키지의 저장소에서 라이선스를 직접 확인해야 합니다.");
    lines.push("");
  }

  const binding = [...groups.keys()].filter((id) => copyleftTerms(id).length > 0 && !offersLicenseChoice(id));
  const optional = [...groups.keys()].filter((id) => copyleftTerms(id).length > 0 && offersLicenseChoice(id));
  if (binding.length > 0) {
    lines.push(`> **주의**: 배포 조건이 있는 라이선스가 포함되어 있습니다 — ${binding.join(", ")}.`);
    lines.push("");
  }
  if (optional.length > 0) {
    lines.push(
      `> **선택 가능**: 아래 라이선스는 copyleft 조항을 포함하지만 다른 조건을 선택할 수 있습니다 — ${optional.join(", ")}.`,
    );
    lines.push("> 배포 시 어느 조건으로 수령하는지 명시해야 합니다.");
    lines.push("");
  }

  lines.push("## 라이선스별 요약");
  lines.push("");
  lines.push("| 라이선스 | 구성 요소 수 |");
  lines.push("|---|---|");
  for (const [id, components] of groups) {
    lines.push(`| ${id} | ${components.length} |`);
  }
  lines.push("");

  lines.push("## 구성 요소 전체 목록");
  lines.push("");
  for (const [id, components] of groups) {
    lines.push(`### ${id}`);
    lines.push("");
    lines.push("| 패키지 | 버전 |");
    lines.push("|---|---|");
    for (const component of components) {
      lines.push(`| ${component.name} | ${component.version} |`);
    }
    lines.push("");
  }

  lines.push(...ponytailNoticeLines());
  return lines.join("\n");
}

/**
 * 동봉한 Ponytail 지침 자산의 고지 (Plan 174, gap G-11).
 *
 * 버전 · 커밋 · 저장소 · 라이선스는 `vendor-ponytail.mjs` 가 쓴 `resources/ponytail/upstream.json` 에서, 저작권자는 같은 때 받은
 * `LICENSE` 에서 읽는다. 예전에는 이 줄에 값을 손으로 적어 두어 자산을 다시 받으면 고지만 옛 버전으로 남았고, 가운뎃점이
 * `?`(0x3F)로 깨진 채 생성됐다. 값이 없거나 모양이 틀리면 조용히 틀린 고지를 쓰지 않고, 무엇이 틀렸는지 말하며 멈춘다.
 *
 * `LICENSE` 는 `upstream.json` 의 `hashes.LICENSE`(받을 때의 sha256)와 대조한다 — 다른 판의 라이선스를 그 판의 버전 · 커밋과
 * 함께 고지하지 않게. 대조 전에 CRLF 를 LF 로 맞춘다: `core.autocrlf=true` 체크아웃은 내용이 같아도 바이트가 다르다.
 * 저작권 줄은 `(c)` · `(C)` · `©` 와 연도 범위(`2024-2026`, 쉼표 목록)를 받는다.
 *
 * `root` 는 시험이 임시 폴더를 넘기기 위한 것이다.
 */
export function ponytailNoticeLines(root = repoRoot) {
  const fail = (reason) => { throw new Error(`Ponytail notice: ${reason} — re-run scripts/vendor-ponytail.mjs`); };
  let upstream;
  try {
    upstream = JSON.parse(readFileSync(path.join(root, "resources/ponytail/upstream.json"), "utf8"));
  } catch (error) {
    fail(`resources/ponytail/upstream.json is missing or not JSON (${error.code ?? error.name})`);
  }
  let license;
  try {
    license = readFileSync(path.join(root, "resources/ponytail/LICENSE"), "utf8");
  } catch (error) {
    fail(`resources/ponytail/LICENSE is missing (${error.code ?? error.name})`);
  }
  const { version, commit, repository } = upstream ?? {};
  if (typeof version !== "string" || !/^\d+\.\d+\.\d+$/.test(version)) fail(`upstream.json version ${JSON.stringify(version)} is not X.Y.Z`);
  if (typeof commit !== "string" || !/^[0-9a-f]{40}$/.test(commit)) fail("upstream.json commit is not a 40-hex commit id");
  if (typeof repository !== "string" || !/^https:\/\/github\.com\/[\w.-]+\/[\w.-]+$/.test(repository)) fail("upstream.json repository is not a GitHub repository URL");
  if (typeof upstream.license !== "string" || upstream.license.trim() === "") fail("upstream.json license is empty");
  const expected = upstream.hashes?.LICENSE;
  if (typeof expected !== "string" || !/^[0-9a-f]{64}$/.test(expected)) fail("upstream.json hashes.LICENSE is missing");
  const actual = createHash("sha256").update(license.replace(/\r\n/g, "\n")).digest("hex");
  if (actual !== expected) fail(`resources/ponytail/LICENSE does not match upstream.json hashes.LICENSE (${actual.slice(0, 12)} ≠ ${expected.slice(0, 12)})`);
  const holder = /^Copyright\s+(?:\([cC]\)|©)\s*\d{4}(?:\s*[-–,]\s*\d{4})*\s+(.+)$/m.exec(license)?.[1]?.trim();
  if (!holder) fail("LICENSE has no recognisable 'Copyright (c) YEAR HOLDER' line");
  return ["## Ponytail instruction assets", "", `Ponytail ${version} · ${holder} · ${upstream.license}.`, `Source: ${repository}/tree/${commit}`, "", license];
}

/**
 * The vendored Python runtime and its libraries (GUI_Plan 45 S5).
 *
 * These ship inside the installer and appear in no lockfile, so the npm walk
 * above cannot see them — an installer carrying CPython, lxml and Pillow while
 * this document listed neither is exactly the gap a licence review exists to
 * catch.
 *
 * Read from `vendor-python-runtime.mjs`'s own pins rather than from
 * `resources/mcp/python/vendor.json`. The generated document has to be identical
 * on every machine or `--check` fails for whoever has not run `npm run
 * mcp:python`; the pins are source, the vendored tree is a build output.
 *
 * Licences are the SPDX identifiers those projects publish. The full texts ship
 * beside the runtime in `resources/mcp/python/LICENSES/`, collected at vendoring
 * time from each wheel's own `License-File:` declaration.
 */
function vendoredPythonComponents() {
  return [
    { name: "CPython", version: PYTHON_VERSION, license: "PSF-2.0", source: "https://www.python.org/" },
    ...WHEELS.map((wheel) => ({
      name: wheel.name,
      version: wheel.version,
      license: PYTHON_WHEEL_LICENSES[wheel.name] ?? "UNKNOWN",
      source: `https://pypi.org/project/${wheel.name}/`,
    })),
  ];
}

/** SPDX identifiers as each project declares them in its wheel metadata. */
const PYTHON_WHEEL_LICENSES = {
  openpyxl: "MIT",
  et_xmlfile: "MIT",
  "python-pptx": "MIT",
  lxml: "BSD-3-Clause",
  pillow: "MIT-CMU",
  XlsxWriter: "BSD-2-Clause",
  typing_extensions: "PSF-2.0",
};

async function main() {
  const args = process.argv.slice(2);
  const checkOnly = args.includes("--check");
  const outIndex = args.indexOf("--out");
  const outPath = path.resolve(
    repoRoot,
    outIndex >= 0 && args[outIndex + 1] ? args[outIndex + 1] : "THIRD-PARTY-NOTICES.md",
  );

  const [lockRaw, pkgRaw] = await Promise.all([
    fs.readFile(path.join(repoRoot, "package-lock.json"), "utf8"),
    fs.readFile(path.join(repoRoot, "package.json"), "utf8"),
  ]);
  const lock = JSON.parse(lockRaw);
  const pkg = JSON.parse(pkgRaw);

  // Membership is decided by what the build copies, not by dev/prod
  // classification — see the header and `redistributed-closure.mjs`.
  const sources = (
    await Promise.all(BUNDLED_SOURCE_ROOTS.map((relative) => readSourceTree(path.join(repoRoot, relative))))
  ).flat();
  const locations = redistributedClosure(lock, rootNamesFromSources(sources));

  // Workspace packages are dropped: the SBOM includes them so the app itself
  // appears in the bill of materials, but they are first-party here and would
  // otherwise show up under UNKNOWN, turning our own code into a review item.
  const workspaceNames = new Set(
    Object.entries(lock.packages ?? {})
      .filter(([location, entry]) => location !== "" && entry.link === true && entry.resolved)
      .map(([, entry]) => entry.resolved)
      .concat(Object.keys(lock.packages ?? {}).filter((location) => location && !location.includes("node_modules/")))
      .map((location) => lock.packages?.[location]?.name)
      .filter(Boolean),
  );
  const components = buildComponents(lock, { locations })
    .filter((component) => !workspaceNames.has(component.name))
    .concat(vendoredPythonComponents());
  const groups = groupByLicense(components);
  const rendered = renderNotices({
    groups,
    appName: pkg.displayName ?? pkg.name ?? "Connect Code",
    appVersion: pkg.version ?? "0.0.0",
    totalCount: components.length,
  });

  if (checkOnly) {
    const existing = await fs.readFile(outPath, "utf8").catch(() => null);
    if (existing === null) {
      console.error(`✗ ${path.relative(repoRoot, outPath)} is missing. Run without --check to create it.`);
      process.exit(1);
    }
    if (existing.trimEnd() !== rendered.trimEnd()) {
      console.error(
        `✗ ${path.relative(repoRoot, outPath)} is out of date. Run \`node scripts/generate-third-party-notices.mjs\`.`,
      );
      process.exit(1);
    }
    console.log(`✓ ${path.relative(repoRoot, outPath)} is up to date (${components.length} components).`);
    return;
  }

  await fs.writeFile(outPath, `${rendered}\n`, "utf8");
  console.log(
    `✓ Wrote ${path.relative(repoRoot, outPath)} — ${components.length} components, ${groups.size} licenses.`,
  );
}

// Only run when invoked directly; the exports above are used by tests.
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(`✗ ${error.message}`);
    process.exit(1);
  });
}

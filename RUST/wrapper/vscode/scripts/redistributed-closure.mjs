/**
 * Which packages actually ship inside the installer (GUI_Plan 35 WV-04).
 *
 * ## Why dependency classification is the wrong question here
 *
 * The obvious answer — "the production dependency closure" — is wrong for this
 * app, and the notices file was wrong for exactly that reason.
 *
 * `desktop/scripts/verify-main-externals.mjs` enforces the rule that makes it
 * wrong: only `electron` and Node built-ins may stay external, because npm
 * workspaces hoist runtime dependencies to the ROOT `node_modules` while
 * Electron Packager copies only `desktop/`. Anything Vite leaves external is
 * simply absent at runtime. So **Vite bundles everything else into app.asar**,
 * and app.asar is what we hand to users.
 *
 * `monaco-editor`, `@tiptap/*` and `prosemirror-*` are declared as
 * devDependencies — they are build-time inputs in package.json terms — yet they
 * are redistributed verbatim. Reading `includeDev: false` as "not distributed"
 * dropped them, along with a font, from the attribution list.
 *
 * So the question this module answers is not "is it a dependency?" but
 * **"does a line of this package's code leave the build?"**
 *
 * ## Deliberately over-inclusive
 *
 * Roots are collected by scanning source for bare import specifiers, and the
 * root `src/` tree is scanned whole even though parts of it serve the CLI
 * rather than the desktop app. Tree-shaking may well drop some of what this
 * reports.
 *
 * That bias is intentional and one-directional: attributing a package we did
 * not ship costs a table row, while omitting one we did ship is the failure
 * this module exists to prevent. Where the two readings disagree, this errs
 * toward listing.
 */

import { builtinModules } from "node:module";

/** Supplied by the Electron runtime, never copied into app.asar. */
const RUNTIME_PROVIDED = new Set(["electron"]);

const NODE_BUILTINS = new Set(builtinModules.flatMap((name) => [name, `node:${name}`]));

/**
 * Path aliases that resolve back into this repository's own source.
 * First-party code needs no third-party attribution.
 */
const FIRST_PARTY_PREFIXES = ["@core/"];

/**
 * DefinitelyTyped packages ship `.d.ts` files and nothing else, so no byte of
 * them can reach a bundle. They appear only because packages like
 * `prosemirror-markdown` declare `@types/markdown-it` as a runtime dependency.
 *
 * This is the one exclusion that is a fact rather than a judgement, which is
 * why it is the only one made against the over-inclusive bias above.
 */
export function isTypesOnlyPackage(name) {
  return name.startsWith("@types/");
}

/**
 * Every bare specifier a bundler would have to resolve.
 *
 * Covers static `from "x"`, bare side-effect `import "x"`, dynamic
 * `import("x")` — which is how Monaco is loaded — and CommonJS `require("x")`.
 * Type-only positions (`typeof import("monaco-editor")`) match too, and should:
 * the same file imports it for real a line later, and a specifier that appears
 * only in a type position costs one over-inclusive row at worst.
 */
export function collectBareSpecifiers(source) {
  const found = new Set();
  const patterns = [
    /\bfrom\s*["']([^"']+)["']/g,
    /\bimport\s*\(\s*["']([^"']+)["']\s*\)/g,
    /\brequire\s*\(\s*["']([^"']+)["']\s*\)/g,
    /\bimport\s+["']([^"']+)["']/g,
  ];
  for (const pattern of patterns) {
    for (const match of source.matchAll(pattern)) {
      const specifier = match[1];
      // Relative and absolute specifiers are first-party files.
      if (specifier.startsWith(".") || specifier.startsWith("/")) continue;
      found.add(specifier);
    }
  }
  return [...found].sort();
}

/** `@scope/pkg/deep/path` → `@scope/pkg`; `pkg/deep` → `pkg`. */
export function packageNameOf(specifier) {
  const segments = specifier.split("/");
  return specifier.startsWith("@") ? segments.slice(0, 2).join("/") : segments[0];
}

/** Drop the specifiers that never become a copied file. */
export function isThirdPartyRuntimePackage(specifier) {
  if (NODE_BUILTINS.has(specifier)) return false;
  if (FIRST_PARTY_PREFIXES.some((prefix) => specifier.startsWith(prefix))) return false;
  const name = packageNameOf(specifier);
  if (RUNTIME_PROVIDED.has(name)) return false;
  if (NODE_BUILTINS.has(name)) return false;
  if (isTypesOnlyPackage(name)) return false;
  return name.length > 0;
}

/**
 * npm's resolution walk, as recorded in the lockfile.
 *
 * A dependency of `node_modules/a` may be deduped to the top level or nested at
 * `node_modules/a/node_modules/b` when versions conflict. Checking only the top
 * level would silently miss every nested copy — and nested copies are usually
 * the *older* versions, which are the ones worth attributing correctly.
 */
export function resolveFrom(lock, importerLocation, name) {
  const packages = lock.packages ?? {};
  let base = importerLocation;
  for (;;) {
    const candidate = base ? `${base}/node_modules/${name}` : `node_modules/${name}`;
    if (packages[candidate]) return candidate;
    if (!base) return undefined;
    const index = base.lastIndexOf("/node_modules/");
    base = index === -1 ? "" : base.slice(0, index);
  }
}

/**
 * Transitive closure of everything the build copies, keyed by lockfile location.
 *
 * `importers` are the workspace locations whose source was scanned — `""` for
 * the repo root and `"desktop"` for the app — because a root package resolves
 * differently depending on which workspace asked for it.
 */
export function redistributedClosure(lock, rootNames, importers = ["desktop", ""]) {
  const packages = lock.packages ?? {};
  const locations = new Set();
  const queue = [];

  for (const name of rootNames) {
    for (const importer of importers) {
      const location = resolveFrom(lock, importer, name);
      if (location) {
        queue.push(location);
        break;
      }
    }
  }

  while (queue.length > 0) {
    const location = queue.pop();
    if (locations.has(location)) continue;
    locations.add(location);
    const entry = packages[location];
    if (!entry) continue;
    // Optional dependencies are installed when the platform allows, and an
    // installed package is a copied package. peerDependencies are excluded:
    // they are satisfied by an entry already reached through some other edge,
    // or not installed at all.
    const dependencies = {
      ...(entry.dependencies ?? {}),
      ...(entry.optionalDependencies ?? {}),
    };
    for (const name of Object.keys(dependencies)) {
      if (RUNTIME_PROVIDED.has(name) || isTypesOnlyPackage(name)) continue;
      const resolved = resolveFrom(lock, location, name);
      if (resolved && !locations.has(resolved)) queue.push(resolved);
    }
  }

  return locations;
}

/** Roots for the closure: third-party packages named anywhere in the scanned source. */
export function rootNamesFromSources(sources) {
  const names = new Set();
  for (const source of sources) {
    for (const specifier of collectBareSpecifiers(source)) {
      if (!isThirdPartyRuntimePackage(specifier)) continue;
      names.add(packageNameOf(specifier));
    }
  }
  return [...names].sort();
}

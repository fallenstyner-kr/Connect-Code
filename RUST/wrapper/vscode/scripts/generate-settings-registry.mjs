/**
 * Generate the settings registry from the VS Code contribution point.
 *
 * `package.json` `contributes.configuration` is the existing source of truth for
 * every agent parameter, and `src/config/Settings.ts` already reads those keys
 * (minus the `connectCode.` prefix) out of whatever settings source the host
 * supplies. The desktop app therefore consumes all of them today — it just has
 * no way to *write* them, because the renderer allowlist names seven keys.
 *
 * Copying 252 descriptors by hand would drift from `package.json` the first time
 * someone adds a setting. Generating them instead means adding a VS Code setting
 * automatically surfaces it in the desktop UI, and a drift test fails the build
 * if the generated file falls behind.
 *
 * Usage:
 *   node scripts/generate-settings-registry.mjs           # write
 *   node scripts/generate-settings-registry.mjs --check   # verify only (CI)
 */

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const packageJsonPath = path.join(repoRoot, "package.json");
const overridesPath = path.join(repoRoot, "scripts", "settings-registry-overrides.json");
const outputPath = path.join(repoRoot, "src", "config", "settingsRegistry.generated.ts");

const KEY_PREFIX = "connectCode.";

/**
 * Descriptions in package.json are NLS placeholders (`%connectCode.config.x%`).
 * Resolve them against the Korean bundle, falling back to English, so the
 * settings UI shows real prose instead of the placeholder token.
 */
function loadNlsResolver() {
  const read = (file) => {
    const full = path.join(repoRoot, file);
    return fs.existsSync(full) ? JSON.parse(fs.readFileSync(full, "utf8")) : {};
  };
  const ko = read("package.nls.ko.json");
  const en = read("package.nls.json");
  return (text) => {
    if (typeof text !== "string") return "";
    const match = /^%(.+)%$/.exec(text.trim());
    if (!match) return text.trim();
    const nlsKey = match[1];
    return (ko[nlsKey] ?? en[nlsKey] ?? "").trim();
  };
}

/** Read the contribution properties, tolerating both the object and array forms. */
function readContributedProperties() {
  const pkg = JSON.parse(fs.readFileSync(packageJsonPath, "utf8"));
  const configuration = pkg.contributes?.configuration;
  if (!configuration) throw new Error("package.json has no contributes.configuration");
  return Array.isArray(configuration)
    ? Object.assign({}, ...configuration.map((section) => section.properties ?? {}))
    : (configuration.properties ?? {});
}

/**
 * Map a JSON-schema property to a registry type.
 *
 * `enum` wins over the declared type because the UI renders a choice control,
 * and validation must check membership rather than just `typeof`.
 */
function resolveType(schema) {
  if (Array.isArray(schema.enum) && schema.enum.length > 0) return "enum";
  const declared = Array.isArray(schema.type) ? schema.type[0] : schema.type;
  switch (declared) {
    case "boolean": return "boolean";
    case "number":
    case "integer": return "number";
    case "string": return "string";
    case "array":
      // Only string arrays get a tag editor; anything else is edited as JSON.
      return schema.items?.type === "string" || schema.items === undefined ? "string[]" : "json";
    case "object": return "json";
    default: return "json";
  }
}

/** Longest matching prefix wins so `plan.` and `planFirst.` cannot be confused. */
function classify(key, overrides) {
  const merged = { ...overrides.defaults };
  const prefixes = Object.keys(overrides.byPrefix ?? {})
    .filter((prefix) => key.startsWith(prefix))
    .sort((a, b) => b.length - a.length);
  if (prefixes.length > 0) Object.assign(merged, overrides.byPrefix[prefixes[0]]);
  if (overrides.byKey?.[key]) Object.assign(merged, overrides.byKey[key]);
  delete merged.reason; // documentation only; never emitted
  return merged;
}

/**
 * 2026-10-28 리뷰 L5 — `workspaceForbidden` 키는 작업공간 쓰기가 언제나 거절된다. 그 스코프를 광고하면 데스크톱 설정 화면에
 * 늘 실패하는 선택지가 남는다. 그래서 여기서 `workspace` 를 뺀다(남는 것이 없으면 user). 방향 가드는 조이는 쓰기가 되므로 둔다.
 */
function writableScopes(schema, classification) {
  const scopes = schema.scope === "machine" ? ["user"] : classification.scopes;
  if (classification.escalationGuard !== "workspaceForbidden" || !Array.isArray(scopes)) return scopes;
  const userOnly = scopes.filter((scope) => scope !== "workspace");
  return userOnly.length > 0 ? userOnly : ["user"];
}

function buildDescriptors() {
  const properties = readContributedProperties();
  const overrides = JSON.parse(fs.readFileSync(overridesPath, "utf8"));
  const resolveNls = loadNlsResolver();
  const descriptors = [];

  for (const [prefixedKey, schema] of Object.entries(properties)) {
    if (!prefixedKey.startsWith(KEY_PREFIX)) continue;
    // Settings.load() asks for the bare dotted key, so that is what we store.
    const key = prefixedKey.slice(KEY_PREFIX.length);
    const type = resolveType(schema);
    const classification = classify(key, overrides);

    const descriptor = {
      key,
      type,
      default: schema.default,
      group: key.split(".")[0],
      description: resolveNls(schema.markdownDescription ?? schema.description ?? ""),
      category: classification.category,
      tier: classification.tier,
      // `scope: "machine"` in package.json is how VS Code is told a key may not
      // be set per-workspace. Deriving `scopes` from it keeps one declaration
      // driving both hosts; before this, the same policy lived in package.json,
      // in this overrides file, and in the desktop read path, and the three
      // drifted — three logging keys still advertised a workspace scope after
      // GUI_Plan 46 G9 had already blocked them everywhere else.
      scopes: writableScopes(schema, classification),
      rendererWritable: classification.rendererWritable,
      origin: "vscode",
    };

    if (type === "enum") descriptor.choices = schema.enum;
    if (type === "number") {
      if (typeof schema.minimum === "number") descriptor.min = schema.minimum;
      if (typeof schema.maximum === "number") descriptor.max = schema.maximum;
      const declared = Array.isArray(schema.type) ? schema.type[0] : schema.type;
      if (declared === "integer") descriptor.integer = true;
    }
    if (classification.escalationGuard) descriptor.escalationGuard = classification.escalationGuard;
    /*
     * 이 값을 실제로 읽는 호스트 (14회차 R14-3).
     *
     * 없으면 셋 다 — 그래서 거의 모든 키에는 이 필드가 붙지 않는다. 붙는 것은 자동
     * 계속처럼 **호스트 하네스**에 사는 기능뿐이고, 데스크톱 설정 화면은 이 필드를 보고
     * "이 호스트에서는 적용되지 않는다"를 그린다.
     */
    if (classification.hosts) descriptor.hosts = classification.hosts;

    descriptors.push(descriptor);
  }

  descriptors.sort((a, b) => a.key.localeCompare(b.key));
  return descriptors;
}

function render(descriptors) {
  const body = descriptors
    .map((descriptor) => `  ${JSON.stringify(descriptor)},`)
    .join("\n");

  return `/**
 * GENERATED FILE — do not edit.
 *
 * Source:   package.json contributes.configuration
 * Overrides: scripts/settings-registry-overrides.json
 * Regenerate: npm run settings:registry
 *
 * ${descriptors.length} agent settings. Keys are stored without the
 * \`connectCode.\` prefix because that is the form \`Settings.load()\` requests.
 */

import type { SettingDescriptor } from "./settingsRegistry.js";

export const GENERATED_SETTINGS: readonly SettingDescriptor[] = [
${body}
];
`;
}

function main() {
  const descriptors = buildDescriptors();
  const rendered = render(descriptors);
  const checkOnly = process.argv.includes("--check");
  const current = fs.existsSync(outputPath) ? fs.readFileSync(outputPath, "utf8") : null;

  if (checkOnly) {
    if (current !== rendered) {
      process.stderr.write(
        "settingsRegistry.generated.ts is stale. Run `npm run settings:registry`.\n",
      );
      process.exitCode = 1;
      return;
    }
    process.stdout.write(`ok - settings registry up to date (${descriptors.length} keys)\n`);
    return;
  }

  fs.mkdirSync(path.dirname(outputPath), { recursive: true });
  fs.writeFileSync(outputPath, rendered, "utf8");
  process.stdout.write(`Wrote ${descriptors.length} settings to ${path.relative(repoRoot, outputPath)}\n`);
}

main();

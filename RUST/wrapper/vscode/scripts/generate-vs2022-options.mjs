/**
 * Generate the VS2022 tool-settings page from the VS Code contribution point.
 *
 * ## Why this is generated
 *
 * The user asked for VS2022 to configure tools "the same as VS Code". VS Code draws its
 * settings UI from `package.json contributes.configuration`, which is this repository's
 * single source of truth for all 275 keys. Hand-copying the tool keys into C# would create
 * a second list, and a second list goes stale the first time someone adds a setting —
 * silently, because nothing compares them.
 *
 * `scripts/generate-settings-registry.mjs` already solved exactly this problem for the
 * desktop renderer. This follows that precedent: generate, and let `--check` fail the
 * build when the generated file falls behind.
 *
 * ## Why only these key groups
 *
 * AGENTS §8.3.3 — do not create settings that are saved and never read. The page draws
 * the two groups the request names ("도구"):
 *
 *   - `tools.*`                  the tool surface itself (13 keys)
 *   - `runtime.max*PerRun*`      the per-run tool call limits (12 keys)
 *
 * Everything else in the 275 stays reachable through the pass-through settings file, which
 * costs one text box instead of 250 stale properties.
 *
 * ## Why every property is a string
 *
 * The page follows `EngineSettings.ToFlagPairs()`: an empty box says nothing, so the
 * user's own settings file keeps its value. `Nullable<bool>` would express that too, but
 * the WinForms PropertyGrid renders it as a text box anyway — and a plain `string` keeps
 * "empty means silent" true for all three JSON types with one rule instead of three.
 * `ToolSettings.ToConfigEntries()` converts back to the declared type on the way out, and
 * `Validate()` rejects what will not convert.
 *
 * Usage:
 *   node scripts/generate-vs2022-options.mjs           # write
 *   node scripts/generate-vs2022-options.mjs --check   # verify only (CI)
 */

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const packageJsonPath = path.join(repoRoot, "package.json");
// vs2022/ 는 원본 저장소에서는 repoRoot 아래, 이 Rust 워크스페이스에서는 repoRoot 의 형제(wrapper/vs2022)다.
const vs2022Dir = fs.existsSync(path.join(repoRoot, "vs2022")) ? path.join(repoRoot, "vs2022") : path.resolve(repoRoot, "..", "vs2022");
const outputPath = path.join(vs2022Dir, "ConnectCode.Vs2022", "Options", "ToolSettings.generated.cs");

const KEY_PREFIX = "connectCode.";

/**
 * Key groups the page draws, in display order.
 *
 * `match` is deliberately a predicate rather than a prefix: the per-run limits live under
 * `runtime.` next to a dozen keys that have nothing to do with tools, so a prefix would
 * drag in `maxIterations` and friends and the page would stop being about tools.
 */
const GROUPS = [
  {
    category: "도구",
    match: (key) => key.startsWith("tools."),
  },
  {
    category: "도구 호출 한도",
    match: (key) => key.startsWith("runtime.max") && /PerRun(Default)?$/.test(key),
  },
  // 종합 QA 2026-10-17 P2-7 — 셸 도구가 스크립트 파일을 실행할 때도 묻는 엄격 모드. 다른 `run.*` 은 종전처럼
  // 설정 파일로만 둔다(이 화면은 도구 화면이다 — 승인 정책 전체를 옮기지 않는다).
  {
    category: "셸 도구 승인",
    match: (key) => key === "run.confirmScriptExecution",
  },
  // 갭 보고서 G-05 — VS2022 에 Ponytail 설정이 하나도 없었다. 모드만 낸다: `showBand` 는 Electron 화면 전용이라 이 호스트에서
  // 읽는 곳이 없다(저장만 되고 아무도 읽지 않는 설정을 만들지 않는다, AGENTS §8.3.3). 엔진은 `--config` 의 이 키를 그대로 읽는다.
  {
    category: "Ponytail",
    match: (key) => key === "skills.ponytail.mode",
  },
  // 사용자 결정(2026-11-15): VS2022 의 언어 기본값은 auto(IDE 표시 언어를 따른다). 엔진의 설치 기본값은 "ko" 라 VS2022 가 넘기는 `--host-language en-US` 를 이겨,
  // 영어 IDE 에서도 `/storage` 같은 엔진 문구가 한국어로 나왔다. package.json 의 기본값은 VS Code 에도 쓰이므로 바꾸지 않고, 호스트가 정하지 않은 사용자에게
  // auto 를 넘긴다(`ConfigFile.ResolveWithHostDefaults`). 옵션에서 ko/en 을 고르면 그대로 따른다.
  {
    category: "언어",
    match: (key) => key === "language",
  },
];

/** Keys whose empty box means "this host's default", not the engine's install default. Mirrored by `ConfigFile.ResolveWithHostDefaults`. */
const HOST_DEFAULTS = {
  language: { value: "auto", emptyHint: "비워 두면 auto(Visual Studio 표시 언어를 따릅니다)" },
};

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
 * Descriptions are NLS placeholders (`%connectCode.config.x%`). Resolve against the Korean
 * bundle first — this page is Korean — and fall back to English so a key that only has an
 * English string still says something instead of showing the raw token.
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
    const resolved = match ? (ko[match[1]] ?? en[match[1]] ?? "") : text;
    return stripVsCodeMarkdown(resolved).trim();
  };
}

/**
 * Some descriptions embed a VS Code command link so the settings editor can show a file
 * picker: `[$(file) 파일 선택…](command:connectCode.selectConfigPath?%5B…%5D)`.
 *
 * That command does not exist in Visual Studio, and the PropertyGrid renders description
 * text literally — so left alone it shows the user a URL-encoded blob inviting them to
 * click something that cannot work. Drop the link and collapse the space it leaves.
 */
function stripVsCodeMarkdown(text) {
  return text
    .replace(/\[[^\]]*\]\(command:[^)]*\)/g, "")
    .replace(/\$\(([a-z-]+)\)/g, "")
    .replace(/\s*다이얼로그로[^.]*선택하려면 클릭하세요:\s*/g, " ")
    .replace(/[ \t]{2,}/g, " ");
}

function resolveType(schema) {
  if (Array.isArray(schema.enum) && schema.enum.length > 0) return "enum";
  const declared = Array.isArray(schema.type) ? schema.type[0] : schema.type;
  if (declared === "boolean") return "boolean";
  if (declared === "number" || declared === "integer") return "number";
  if (declared === "string") return "string";
  // An array/object tool key would need a JSON editor, which this page does not have.
  // Skipping it beats drawing a box that silently mangles the value.
  return "unsupported";
}

/** `tools.browser.allowLoopback` → `Tools_Browser_AllowLoopback` — a legal, collision-free C# name. */
function propertyName(key) {
  return key
    .split(".")
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join("_");
}

function csharpString(value) {
  return `"${String(value).replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\r?\n/g, " ")}"`;
}

/**
 * Number constraints the engine enforces (4차 QA Q4-12, VS22-BUG-005).
 *
 * Same source and same rule as `generate-settings-registry.mjs` (`min` / `max` from `minimum` / `maximum`,
 * `integer` from `type: "integer"`), so the page rejects exactly what the engine's `validateSettingWrite`
 * would — before this the page accepted `tools.bash.timeoutMs = 5000` and the engine only warned on stderr
 * (which the host hides on exit 0) and silently used the default.
 */
function numberConstraints(type, schema) {
  if (type !== "number") return {};
  const declared = Array.isArray(schema.type) ? schema.type[0] : schema.type;
  const constraints = { integer: declared === "integer" };
  if (typeof schema.minimum === "number") constraints.min = schema.minimum;
  if (typeof schema.maximum === "number") constraints.max = schema.maximum;
  return constraints;
}

/** A C# `double` literal. Exponent forms are refused rather than guessed (none exist in the current schema). */
function csharpDouble(value) {
  const text = String(value);
  if (!/^-?\d+(\.\d+)?$/.test(text)) throw new Error(`number bound ${text} cannot be written as a plain C# literal`);
  return `${text}d`;
}

/** The hint appended to every description, so the box says what it accepts and what it is now. */
function hint(entry) {
  const parts = [];
  if (entry.type === "enum") parts.push(entry.choices.join(" | "));
  else if (entry.type === "boolean") parts.push("true | false");
  else if (entry.type === "number") {
    const range = entry.min !== undefined && entry.max !== undefined ? ` ${entry.min}~${entry.max}`
      : entry.min !== undefined ? ` ${entry.min} 이상`
      : entry.max !== undefined ? ` ${entry.max} 이하` : "";
    parts.push(`${entry.integer ? "정수" : "숫자"}${range}`);
  }
  const hostDefault = HOST_DEFAULTS[entry.key];
  if (hostDefault) {
    // The engine's install default (package.json) stays; this host passes its own default when the box and the user's file are silent.
    parts.push(`기본값 ${JSON.stringify(hostDefault.value)}`);
    parts.push(hostDefault.emptyHint);
    return parts.join(" · ");
  }
  if (entry.defaultText !== undefined) parts.push(`기본값 ${entry.defaultText}`);
  parts.push("비워 두면 설정 파일/엔진 기본값을 따릅니다");
  return parts.join(" · ");
}

function collectEntries() {
  const properties = readContributedProperties();
  const resolveNls = loadNlsResolver();
  const entries = [];
  const skipped = [];
  for (const group of GROUPS) {
    for (const [rawKey, schema] of Object.entries(properties)) {
      if (!rawKey.startsWith(KEY_PREFIX)) continue;
      const key = rawKey.slice(KEY_PREFIX.length);
      if (!group.match(key)) continue;
      const type = resolveType(schema);
      if (type === "unsupported") {
        skipped.push(key);
        continue;
      }
      entries.push({
        key,
        fullKey: rawKey,
        category: group.category,
        name: propertyName(key),
        type,
        ...numberConstraints(type, schema),
        choices: type === "enum" ? schema.enum.map(String) : [],
        defaultText: schema.default === undefined ? undefined : JSON.stringify(schema.default),
        description: resolveNls(schema.description ?? schema.markdownDescription) || key,
      });
    }
  }
  entries.sort((a, b) => (a.category === b.category ? a.key.localeCompare(b.key) : 0));
  return { entries, skipped };
}

/**
 * 2026-10-28 갭 보고서 #6 — VS2022 가 엔진 실행 전에 미리 알아야 하는 설치 기본값. `ConfigFile.ContextStoreEnabled` 가
 * "키 없음" 을 손으로 false 라고 적어 두어, 1.7.3 에서 manifest 기본값이 true 가 되자 엔진(설치 기본값 true)과 갈렸다.
 * 같은 출처(package.json)에서 생성해 다시 갈라지지 않게 한다. 도구 화면 칸은 만들지 않는다 — 상수만 낸다.
 */
function readEngineDefaults() {
  const properties = readContributedProperties();
  const contextStore = properties[`${KEY_PREFIX}contextStore.enabled`];
  if (!contextStore || typeof contextStore.default !== "boolean") {
    throw new Error("package.json connectCode.contextStore.enabled must declare a boolean default");
  }
  return { contextStoreEnabled: contextStore.default };
}

function render({ entries, skipped }) {
  const engineDefaults = readEngineDefaults();
  const lines = [];
  lines.push("// <auto-generated>");
  lines.push("//     이 파일은 scripts/generate-vs2022-options.mjs 가 package.json 에서 만든다.");
  lines.push("//     손으로 고치지 말 것 — `npm run vs2022:options:check` 가 대조해서 잡는다.");
  lines.push("//     설정을 더하려면 package.json contributes.configuration 에 더하고 다시 생성한다.");
  lines.push("// </auto-generated>");
  lines.push("using System;");
  lines.push("using System.Collections.Generic;");
  lines.push("using System.ComponentModel;");
  lines.push("using System.Globalization;");
  lines.push("");
  lines.push("namespace ConnectCode.Vs2022.Options");
  lines.push("{");
  lines.push("    /// <summary>");
  lines.push("    /// 도구 설정 — Plan 140 D-1. <b>생성된 파일이다.</b>");
  lines.push("    ///");
  lines.push("    /// 값은 전부 문자열이고 <b>빈 칸은 아무 말도 하지 않는다</b>(D-3). 화면이 비었을 때");
  lines.push("    /// 기본값을 써 버리면 사용자가 넘겨준 설정 파일의 값을 화면이 덮는다.");
  lines.push("    ///");
  lines.push("    /// VS SDK 를 참조하지 않는다. 그래서 실험 인스턴스 없이도 시험이 형변환과 병합 규칙을");
  lines.push("    /// 잴 수 있다 — <see cref=\"ConnectCodeToolsOptionsPage\"/> 가 이 객체를 화면에 걸 뿐이다.");
  lines.push("    /// </summary>");
  lines.push("    public sealed class ToolSettings");
  lines.push("    {");
  let currentCategory = null;
  for (const entry of entries) {
    if (entry.category !== currentCategory) {
      currentCategory = entry.category;
      lines.push(`        // ---------------------------------------------------------- ${currentCategory}`);
    }
    lines.push("");
    lines.push(`        /// <summary>${entry.fullKey}</summary>`);
    lines.push(`        [Category(${csharpString(entry.category)})]`);
    lines.push(`        [DisplayName(${csharpString(entry.key)})]`);
    lines.push(`        [Description(${csharpString(`${entry.description} (${hint(entry)})`)})]`);
    if (entry.type === "enum" || entry.type === "boolean") {
      lines.push("        [TypeConverter(typeof(ChoiceConverter))]");
    }
    lines.push(`        public string ${entry.name} { get; set; } = string.Empty;`);
  }
  lines.push("");
  lines.push("        // ------------------------------------------------------------------ 메타데이터");
  lines.push("");
  lines.push("        /// <summary>");
  lines.push("        /// <c>connectCode.contextStore.enabled</c> 의 manifest(설치) 기본값. 설정 파일에 키가 없으면 엔진이 이 값으로 읽는다 —");
  lines.push("        /// <see cref=\"ConfigFile.ContextStoreEnabled\"/> 가 같은 값을 써서 Node 선택(<c>requireSqlite</c>)이 엔진과 갈리지 않게 한다.");
  lines.push("        /// </summary>");
  lines.push(`        public const bool ContextStoreEnabledDefault = ${engineDefaults.contextStoreEnabled ? "true" : "false"};`);
  lines.push("");
  lines.push("        /// <summary>속성 이름 → 이 설정이 받아들이는 값. <see cref=\"ChoiceConverter\"/> 가 목록을 그린다.</summary>");
  lines.push("        public static readonly IDictionary<string, string[]> Choices = new Dictionary<string, string[]>(StringComparer.Ordinal)");
  lines.push("        {");
  for (const entry of entries) {
    if (entry.type !== "enum" && entry.type !== "boolean") continue;
    const choices = entry.type === "boolean" ? ["true", "false"] : entry.choices;
    lines.push(`            { ${csharpString(entry.name)}, new[] { ${choices.map(csharpString).join(", ")} } },`);
  }
  lines.push("        };");
  lines.push("");
  lines.push("        private struct Descriptor");
  lines.push("        {");
  lines.push("            public string Property;");
  lines.push("            public string FullKey;");
  lines.push("            public string Kind;");
  lines.push("            // 엔진 레지스트리(settingsRegistry)의 min · max · integer — 4차 QA Q4-12. 없으면 그쪽 제약이 없다.");
  lines.push("            public bool HasMin;");
  lines.push("            public double Min;");
  lines.push("            public bool HasMax;");
  lines.push("            public double Max;");
  lines.push("            public bool Integer;");
  lines.push("        }");
  lines.push("");
  lines.push("        private static readonly Descriptor[] All = new[]");
  lines.push("        {");
  for (const entry of entries) {
    const kind = entry.type === "enum" ? "string" : entry.type;
    const bounds = [];
    if (entry.min !== undefined) bounds.push(`HasMin = true, Min = ${csharpDouble(entry.min)}`);
    if (entry.max !== undefined) bounds.push(`HasMax = true, Max = ${csharpDouble(entry.max)}`);
    if (entry.integer) bounds.push("Integer = true");
    lines.push(
      `            new Descriptor { Property = ${csharpString(entry.name)}, FullKey = ${csharpString(entry.fullKey)}, Kind = ${csharpString(kind)}${bounds.map((b) => `, ${b}`).join("")} },`,
    );
  }
  lines.push("        };");
  lines.push("");
  lines.push("        private string Read(string property)");
  lines.push("        {");
  lines.push("            var descriptor = TypeDescriptor.GetProperties(this)[property];");
  lines.push("            return descriptor == null ? null : (string)descriptor.GetValue(this);");
  lines.push("        }");
  lines.push("");
  lines.push("        /// <summary>");
  lines.push("        /// 비어 있지 않은 칸만 <c>connectCode.</c> 점 표기 키와 <b>선언된 형</b>의 값으로 낸다.");
  lines.push("        ///");
  lines.push("        /// 문자열로 내보내면 엔진의 스키마 검증이 그 값을 버린다 — 조용히. 그래서 여기서");
  lines.push("        /// 형을 되돌린다. 되돌릴 수 없는 값은 <see cref=\"Validate\"/> 가 먼저 막는다.");
  lines.push("        /// </summary>");
  lines.push("        public IEnumerable<KeyValuePair<string, object>> ToConfigEntries()");
  lines.push("        {");
  lines.push("            foreach (var descriptor in All)");
  lines.push("            {");
  lines.push("                var raw = Read(descriptor.Property);");
  lines.push("                if (string.IsNullOrWhiteSpace(raw)) continue;");
  lines.push("                string canonical;");
  lines.push("                // 목록 밖의 값은 내보내지 않는다. 내보내면 엔진의 스키마 검증이 그것을");
  lines.push("                // **조용히** 버리고, 사용자는 화면에 값이 있는데 안 먹는 것을 겪는다.");
  lines.push("                if (!TryCanonicalize(descriptor.Property, raw.Trim(), out canonical)) continue;");
  lines.push("                object value;");
  lines.push("                if (!TryConvert(descriptor.Kind, canonical, out value)) continue;");
  lines.push("                // 범위 밖 값도 내보내지 않는다. 내보내면 엔진이 stderr 로만 알리고 기본값을 쓴다(Q4-12) — 화면에는 값이 있는데 안 먹는 모양이다.");
  lines.push("                if (RangeProblem(descriptor, value) != null) continue;");
  lines.push("                yield return new KeyValuePair<string, object>(descriptor.FullKey, value);");
  lines.push("            }");
  lines.push("        }");
  lines.push("");
  lines.push("        /// <summary>잘못 친 값을 저장하게 두면 사용자는 그 사실을 아무 데서도 보지 못한다.</summary>");
  lines.push("        public IReadOnlyList<string> Validate()");
  lines.push("        {");
  lines.push("            var problems = new List<string>();");
  lines.push("            foreach (var descriptor in All)");
  lines.push("            {");
  lines.push("                var raw = Read(descriptor.Property);");
  lines.push("                if (string.IsNullOrWhiteSpace(raw)) continue;");
  lines.push("                var trimmed = raw.Trim();");
  lines.push("                string canonical;");
  lines.push("                if (!TryCanonicalize(descriptor.Property, trimmed, out canonical))");
  lines.push("                {");
  lines.push("                    problems.Add(descriptor.FullKey + \" 값이 올바르지 않습니다: \" + trimmed");
  lines.push("                                 + \" (가능: \" + string.Join(\", \", Choices[descriptor.Property]) + \")\");");
  lines.push("                    continue;");
  lines.push("                }");
  lines.push("                object ignored;");
  lines.push("                if (!TryConvert(descriptor.Kind, canonical, out ignored))");
  lines.push("                {");
  lines.push("                    problems.Add(descriptor.FullKey + \" 값이 \" + descriptor.Kind + \" 가 아닙니다: \" + trimmed);");
  lines.push("                    continue;");
  lines.push("                }");
  lines.push("                var range = RangeProblem(descriptor, ignored);");
  lines.push("                if (range != null) problems.Add(descriptor.FullKey + \" 값이 허용 범위 밖입니다: \" + trimmed + \" (\" + range + \")\");");
  lines.push("            }");
  lines.push("            return problems;");
  lines.push("        }");
  lines.push("");
  lines.push("        /// <summary>");
  lines.push("        /// 목록이 있는 설정의 값을 <b>목록에 적힌 글자 그대로</b> 되돌린다.");
  lines.push("        ///");
  lines.push("        /// 대소문자를 가리지 않고 찾되 돌려주는 것은 목록 쪽 표기다. 사람이 친 \"Windows\" 를");
  lines.push("        /// 그대로 내보내면 엔진의 enum 검증이 버리는데, 화면은 값이 있다고 보여 준다 —");
  lines.push("        /// 이 저장소가 반복해서 고쳐 온 \"설정했는데 안 먹는다\" 의 모양이다.");
  lines.push("        ///");
  lines.push("        /// 목록이 없는 설정(숫자·자유 문자열)은 친 그대로 통과한다.");
  lines.push("        /// </summary>");
  lines.push("        private static bool TryCanonicalize(string property, string trimmed, out string canonical)");
  lines.push("        {");
  lines.push("            canonical = trimmed;");
  lines.push("            string[] allowed;");
  lines.push("            if (!Choices.TryGetValue(property, out allowed)) return true;");
  lines.push("            foreach (var candidate in allowed)");
  lines.push("            {");
  lines.push("                if (!string.Equals(candidate, trimmed, StringComparison.OrdinalIgnoreCase)) continue;");
  lines.push("                canonical = candidate;");
  lines.push("                return true;");
  lines.push("            }");
  lines.push("            return false;");
  lines.push("        }");
  lines.push("");
  lines.push("        /// <summary>");
  lines.push("        /// 엔진이 거절할 숫자인가 — 범위(min · max) · 정수 여부. 맞으면 <c>null</c>, 아니면 허용 범위를 말하는 글.");
  lines.push("        ///");
  lines.push("        /// 범위가 없는 정수 키도 JS 의 안전한 정수(2^53-1) 안이어야 한다 — <c>1E+20</c> 이 Double 로 나가던 것이 증거였다.");
  lines.push("        /// </summary>");
  lines.push("        private static string RangeProblem(Descriptor descriptor, object value)");
  lines.push("        {");
  lines.push("            if (descriptor.Kind != \"number\" || value == null) return null;");
  lines.push("            var number = Convert.ToDouble(value, CultureInfo.InvariantCulture);");
  lines.push("            var outOfRange = (descriptor.HasMin && number < descriptor.Min) || (descriptor.HasMax && number > descriptor.Max);");
  lines.push("            var notInteger = descriptor.Integer && (number != Math.Floor(number) || Math.Abs(number) > MaxSafeInteger);");
  lines.push("            if (!outOfRange && !notInteger) return null;");
  lines.push("            var parts = new List<string>();");
  lines.push("            if (descriptor.HasMin && descriptor.HasMax) parts.Add(descriptor.Min.ToString(\"R\", CultureInfo.InvariantCulture) + \" 이상 \" + descriptor.Max.ToString(\"R\", CultureInfo.InvariantCulture) + \" 이하\");");
  lines.push("            else if (descriptor.HasMin) parts.Add(descriptor.Min.ToString(\"R\", CultureInfo.InvariantCulture) + \" 이상\");");
  lines.push("            else if (descriptor.HasMax) parts.Add(descriptor.Max.ToString(\"R\", CultureInfo.InvariantCulture) + \" 이하\");");
  lines.push("            if (descriptor.Integer) parts.Add(\"정수\");");
  lines.push("            return string.Join(\" \", parts);");
  lines.push("        }");
  lines.push("");
  lines.push("        private const double MaxSafeInteger = 9007199254740991d;");
  lines.push("");
  lines.push("        private static bool TryConvert(string kind, string raw, out object value)");
  lines.push("        {");
  lines.push("            value = null;");
  lines.push("            if (kind == \"boolean\")");
  lines.push("            {");
  lines.push("                if (string.Equals(raw, \"true\", StringComparison.OrdinalIgnoreCase)) { value = true; return true; }");
  lines.push("                if (string.Equals(raw, \"false\", StringComparison.OrdinalIgnoreCase)) { value = false; return true; }");
  lines.push("                return false;");
  lines.push("            }");
  lines.push("            if (kind == \"number\")");
  lines.push("            {");
  lines.push("                double parsed;");
  lines.push("                // InvariantCulture 로 못박는다. 한국어 Windows 는 아니지만 쉼표를 소수점으로 쓰는");
  lines.push("                // 로캘에서 이 화면이 열리면, 그렇지 않을 때 \"1,5\" 가 조용히 다른 수가 된다.");
  lines.push("                if (!double.TryParse(raw, NumberStyles.Float, CultureInfo.InvariantCulture, out parsed)) return false;");
  lines.push("                // NaN · Infinity 는 JSON 숫자가 아니다.");
  lines.push("                if (double.IsNaN(parsed) || double.IsInfinity(parsed)) return false;");
  lines.push("                value = parsed == Math.Floor(parsed) && Math.Abs(parsed) < long.MaxValue ? (object)(long)parsed : parsed;");
  lines.push("                return true;");
  lines.push("            }");
  lines.push("            value = raw;");
  lines.push("            return true;");
  lines.push("        }");
  lines.push("    }");
  lines.push("}");
  lines.push("");
  const text = lines.join("\r\n");
  return { text, skipped };
}

function main() {
  const collected = collectEntries();
  if (collected.entries.length === 0) {
    process.stderr.write("no tool settings matched — the key groups in GROUPS are stale\n");
    process.exit(1);
  }
  const { text, skipped } = render(collected);
  const check = process.argv.includes("--check");
  const existing = fs.existsSync(outputPath) ? fs.readFileSync(outputPath, "utf8") : null;
  if (check) {
    if (existing === text) {
      process.stdout.write(`vs2022 options up to date (${collected.entries.length} keys)\n`);
      return;
    }
    process.stderr.write(
      `${path.relative(repoRoot, outputPath)} is stale.\n`
      + "package.json contributes.configuration changed — run `npm run vs2022:options` and commit the result.\n",
    );
    process.exit(1);
  }
  fs.writeFileSync(outputPath, text, "utf8");
  process.stdout.write(`wrote ${path.relative(repoRoot, outputPath)} (${collected.entries.length} keys)\n`);
  if (skipped.length > 0) {
    // Not an error: an array/object tool key is reachable through the pass-through file.
    // Saying so beats letting it disappear without a word.
    process.stdout.write(`  skipped (array/object, use the settings file): ${skipped.join(", ")}\n`);
  }
}

main();

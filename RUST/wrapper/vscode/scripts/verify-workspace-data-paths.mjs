/**
 * 작업공간 안 앱 데이터 경로 게이트 (1.8.0 중앙 데이터 폴더, DESIGN.md §3-4 "원본에 새로 쓰는 코드가 남는 것 막기").
 *
 * 1.8.0 부터 앱이 만드는 작업공간별 데이터는 `<data>/workspaces/<slug>-<key>/` 에 둔다(`src/engine/runtime/WorkspaceDataPaths.ts`).
 * 그런데 `path.join(workspaceRoot, ".connect-code", …)` 나 `path.join(workspaceRoot, LOGS_DIR_NAME)` 처럼 **작업공간 경로에 직접
 * 결합하는** 코드가 한 곳이라도 남으면 그 기능은 계속 저장소 안에 쓴다. 단계(S3~S10)를 거치며 그 자리가 줄어드는지를 세고,
 * 새로 생기는 것을 드러내는 것이 이 게이트의 일이다.
 *
 * **지금은 보고 모드다(S1).** 현재 위반 수를 기준선으로 적어 두고 늘거나 줄면 알리지만 실패시키지 않는다. 차단 모드로의
 * 전환은 S11 에서 한다(`MODE` 를 바꾸고 기준선을 0 또는 허용 목록만 남긴 값으로 갱신).
 *
 *   node scripts/verify-workspace-data-paths.mjs                  # 보고
 *   node scripts/verify-workspace-data-paths.mjs --list           # 위반 위치 전부
 *   node scripts/verify-workspace-data-paths.mjs --write-baseline # 기준선 갱신
 *
 * ## 무엇을 위반으로 세는가
 *
 * - `literal-join`: 문자열 `".connect-code"` 가 `join(` / `resolve(` 호출의 인자다.
 * - `logs-join`: `LOGS_DIR_NAME`(또는 해석기의 `LEGACY_LOGS_DIR_NAME`)이 `join(` / `resolve(` 호출의 인자다.
 * - `constant-join`: 해석기가 공개하는 `DATA_DIR_NAME`(또는 그 import 별칭)이 `join(` / `resolve(` 호출의 인자다.
 * - `variable-join`: 같은 파일에서 `const x = ".connect-code"` 로 정한 이름이 `join(` / `resolve(` 호출의 인자다.
 * - `template`: 템플릿 문자열이 `${…}/.connect-code` 처럼 어떤 경로 뒤에 `.connect-code` 를 붙인다.
 * - `fallback-helper`: `workspaceFallbackPath(` · `localFallbackPath(` 호출 — 작업공간(또는 cwd) 아래 `.connect-code` 를 만든다.
 * - `segment-array`: `[".connect-code", "browser"]` 처럼 나중에 join 에 펼쳐 넣는 경로 조각 배열(사이드카 출력 폴더).
 * - `basename-check`: `basename(stateDir) === ".connect-code"` — 상태 폴더 이름으로 작업공간 루트를 거꾸로 계산한다(DESIGN.md F5).
 *
 * 세지 않는 것: 주석, 무시 목록(`[".git", ".connect-code", …]`), 상대 경로 비교(`startsWith(".connect-code/")`), 그리고
 * 첫 인자가 `homedir(` 인 결합(홈 기준 — 작업공간 경로가 아니다. 정보로만 따로 센다).
 *
 * ## 허용 목록
 *
 * 항목마다 **사유**를 적는다. 사유가 참이 아니게 되면 그 항목을 지운다(`NOT_CALLED_BY_RENDERER` 와 같은 방식).
 */

import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

/** "report" (S1~S10) | "block" (S11 부터). */
const MODE = "report";

const argv = process.argv.slice(2);
const args = new Set(argv);
/** `--root=<dir>`: 다른 트리(`<dir>/src`)를 센다 — 게이트 자체의 시험용. 기준선은 그 트리의 `scripts/` 에서 읽고 쓴다. */
const rootArg = argv.find((arg) => arg.startsWith("--root="))?.slice("--root=".length);
const root = rootArg ? resolve(rootArg) : fileURLToPath(new URL("..", import.meta.url));
const srcDir = join(root, "src");
const baselinePath = join(root, "scripts", "workspace-data-paths-baseline.json");

/** 파일 단위 허용 — 경로(저장소 기준, `/`)와 사유. */
const ALLOW_FILES = [
  { file: "src/engine/runtime/WorkspaceDataPaths.ts", reason: "중앙 경로 해석기 자체 — 레거시 경로(`legacyWorkspaceStateDir` · `legacyLogsDir`)를 이주 모듈과 doctor 에 알려 주는 유일한 곳" },
  { file: "src/engine/runtime/AtomicFile.ts", kinds: ["literal-join"], reason: "`workspaceFallbackPath` 정의 자체 — 호출부가 위반으로 따로 세어진다(fallback-helper)" },
  { file: "src/engine/runtime/WorkspaceDataMigration.ts", reason: "이주 모듈(S2) — 레거시 `<ws>/.connect-code` · `<ws>/LOG` · `<ws>/memory.md` 를 **읽기만** 해서 중앙으로 복사하는 곳. 경로는 해석기의 `legacyWorkspaceStateDir` · `legacyLogsDir` 로 얻고 작업공간에는 쓰지 않는다(시험이 트리 해시로 고정). 시험 도우미 `test/support/legacyWorkspaceFixture.ts` 도 레거시 트리를 일부러 만들지만 이 게이트는 `src/` 만 센다" },
];

/**
 * 결합 단위 허용 — 사용자가 직접 만들고 고치는 파일(결정 2: 작업공간에 남는다). **그 결합의 인자(템플릿 · 배열 본문)에** 이 이름이
 * 들어 있을 때만 위반이 아니다. 같은 줄의 다른 곳에 있는 이름은 보지 않는다(검토 RV-s1s9 ④: 줄 전체 면제는 우회로였다).
 * `skills/generated` 는 앱이 만든다(결정 8 D6) — `generated` 가 같은 인자에 있으면 허용하지 않는다.
 */
const ALLOW_SCOPE = [
  { pattern: /["'`]settings\.json["'`]/, reason: "사용자 설정 파일 `.connect-code/settings.json` (결정 2)" },
  { pattern: /["'`]skills["'`]/, unless: /generated/, reason: "사용자 스킬 `.connect-code/skills/` (결정 2, generated 제외)" },
  { pattern: /plan-template\.md/, reason: "사용자 계획 양식 `.connect-code/plan-template.md` (결정 2)" },
  { pattern: /current-plan\.md/, reason: "사용자 계획 파일 `.connect-code/current-plan.md` (결정 2)" },
  { pattern: /comfy-workflows/, reason: "사용자 ComfyUI 워크플로 `.connect-code/comfy-workflows/` (결정 2)" },
];

function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(full));
    else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")) out.push(full);
  }
  return out;
}

/** 주석을 같은 길이의 공백으로 바꾼다(줄 번호 · 위치 유지). 문자열 안의 `//` 는 건드리지 않는다. */
function blankComments(source) {
  let out = "";
  let i = 0;
  let quote = null;
  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];
    if (quote) {
      out += ch;
      if (ch === "\\") { out += next ?? ""; i += 2; continue; }
      if (ch === quote) quote = null;
      i += 1;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") { quote = ch; out += ch; i += 1; continue; }
    if (ch === "/" && next === "*") {
      const end = source.indexOf("*/", i + 2);
      const stop = end === -1 ? source.length : end + 2;
      out += source.slice(i, stop).replace(/[^\n]/g, " ");
      i = stop;
      continue;
    }
    if (ch === "/" && next === "/") {
      const end = source.indexOf("\n", i);
      const stop = end === -1 ? source.length : end;
      out += " ".repeat(stop - i);
      i = stop;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

/**
 * `index` 가 어떤 호출의 인자 안에 있으면 그 호출 이름과 첫 인자 텍스트를 돌려준다. 괄호 깊이를 거꾸로 센다.
 * 문장 경계(`;` `{` `}`)나 600자를 만나면 멈춘다.
 */
function enclosingCall(text, index) {
  let depth = 0;
  for (let i = index - 1, steps = 0; i >= 0 && steps < 600; i -= 1, steps += 1) {
    const ch = text[i];
    if (ch === ")" || ch === "]") depth += 1;
    else if (ch === "[") { if (depth === 0) return undefined; depth -= 1; }
    else if (ch === "(") {
      if (depth > 0) { depth -= 1; continue; }
      const name = /([A-Za-z_$][\w$]*)\s*$/.exec(text.slice(Math.max(0, i - 60), i))?.[1];
      return { name, argsStart: i + 1 };
    } else if (depth === 0 && (ch === ";" || ch === "{" || ch === "}")) return undefined;
  }
  return undefined;
}

/** `start` 부터 짝이 맞는 닫는 괄호(`)` 또는 `]`) 직전까지 — 호출 인자나 배열 리터럴 본문. 문자열 안의 괄호는 건너뛴다. */
function balancedSpan(text, start) {
  let depth = 0;
  let quote = null;
  for (let i = start; i < text.length && i < start + 2000; i += 1) {
    const ch = text[i];
    if (quote) {
      if (ch === "\\") { i += 1; continue; }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") { quote = ch; continue; }
    if (ch === "(" || ch === "[" || ch === "{") depth += 1;
    else if (ch === ")" || ch === "]" || ch === "}") {
      if (depth === 0) return text.slice(start, i);
      depth -= 1;
    }
  }
  return text.slice(start, start + 2000);
}

const JOIN_NAMES = new Set(["join", "resolve"]);

function lineOf(text, index) {
  let line = 1;
  for (let i = 0; i < index; i += 1) if (text.charCodeAt(i) === 10) line += 1;
  return line;
}

const sites = [];
let homeJoins = 0;
for (const file of walk(srcDir)) {
  const rel = relative(root, file).split(sep).join("/");
  const raw = readFileSync(file, "utf8");
  const text = blankComments(raw);
  const rawLines = raw.split(/\r?\n/);
  const allowFile = ALLOW_FILES.find((entry) => entry.file === rel);
  if (allowFile && !allowFile.kinds) continue;

  /**
   * `scope` 는 그 결합 자체의 텍스트(호출 인자 · 템플릿 · 배열 본문)다. 사용자 파일 면제는 그 안에 이름이 **인자로** 있을 때만이다 —
   * 같은 줄 어딘가에 `"settings.json"` 이 있다는 이유로 줄 전체를 면제하지 않는다.
   */
  const record = (kind, index, scope = "") => {
    if (allowFile?.kinds?.includes(kind)) return;
    if (ALLOW_SCOPE.some((entry) => entry.pattern.test(scope) && !(entry.unless && entry.unless.test(scope)))) return;
    sites.push({ file: rel, line: lineOf(text, index), kind });
  };
  const classifyJoin = (kind, index) => {
    const call = enclosingCall(text, index);
    if (!call || !JOIN_NAMES.has(call.name)) return;
    const firstArg = text.slice(call.argsStart, index);
    // 홈 기준(`os.homedir()` 또는 이름이 `home`/`homeDir` 인 변수) — 작업공간 경로가 아니다.
    if (/homedir\s*\(|^\s*home(Dir)?\s*,/i.test(firstArg)) { homeJoins += 1; return; }
    record(kind, index, balancedSpan(text, call.argsStart));
  };

  for (const match of text.matchAll(/(["'])\.connect-code\1/g)) classifyJoin("literal-join", match.index);
  // 로그 폴더 이름 상수(정의 · import 줄은 결합 호출 밖이라 세지 않는다).
  for (const match of text.matchAll(/\b(?:LEGACY_)?LOGS_DIR_NAME\b/g)) classifyJoin("logs-join", match.index);
  // 상수 경유: 해석기가 공개하는 `DATA_DIR_NAME`(그리고 그 import 별칭).
  const constantNames = new Set(["DATA_DIR_NAME"]);
  for (const match of text.matchAll(/\bDATA_DIR_NAME\s+as\s+([A-Za-z_$][\w$]*)/g)) constantNames.add(match[1]);
  for (const name of constantNames) {
    for (const match of text.matchAll(new RegExp(`(?<![\\w$.])${name.replace(/\$/g, "\\$")}(?![\\w$])`, "g"))) classifyJoin("constant-join", match.index);
  }
  // 변수 경유: 이 파일에서 `.connect-code` 로 정한 지역 이름(`const dir = ".connect-code"; join(root, dir, …)`).
  for (const decl of text.matchAll(/\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::\s*[\w$]+\s*)?=\s*(["'])\.connect-code\2/g)) {
    const name = decl[1];
    for (const match of text.matchAll(new RegExp(`(?<![\\w$.])${name.replace(/\$/g, "\\$")}(?![\\w$])`, "g"))) {
      if (match.index === decl.index + decl[0].indexOf(name)) continue;
      classifyJoin("variable-join", match.index);
    }
  }
  for (const match of text.matchAll(/\$\{[^}`]+\}[\\/]+\.connect-code/g)) {
    const end = text.indexOf("`", match.index);
    record("template", match.index, text.slice(match.index, end === -1 ? match.index + 200 : end));
  }
  // 나중에 join 에 펼쳐 넣는 경로 조각 배열(`const OUTPUT_DIR = [".connect-code", "browser"]`). 무시 목록은 `.connect-code` 로 시작하지 않는다.
  for (const match of text.matchAll(/\[\s*(["'])\.connect-code\1\s*,\s*["'`]/g)) record("segment-array", match.index, balancedSpan(text, match.index + 1));
  // 상태 폴더 이름으로 작업공간 루트를 거꾸로 계산(DESIGN.md F5) — 이동하면 엉뚱한 루트가 나온다.
  for (const match of text.matchAll(/basename\([^)]*\)\s*[!=]==?\s*(["'])\.connect-code\1/g)) record("basename-check", match.index);
  for (const match of text.matchAll(/\b(workspaceFallbackPath|localFallbackPath)\s*\(/g)) {
    const lineText = rawLines[lineOf(text, match.index) - 1] ?? "";
    if (/\bexport\s+function\b/.test(lineText)) continue;
    record("fallback-helper", match.index, balancedSpan(text, match.index + match[0].length));
  }
}

sites.sort((a, b) => a.file.localeCompare(b.file) || a.line - b.line);
const byFile = {};
for (const site of sites) byFile[site.file] = (byFile[site.file] ?? 0) + 1;
const byKind = {};
for (const site of sites) byKind[site.kind] = (byKind[site.kind] ?? 0) + 1;

if (args.has("--write-baseline")) {
  const sorted = Object.fromEntries(Object.entries(byFile).sort(([a], [b]) => a.localeCompare(b)));
  writeFileSync(baselinePath, `${JSON.stringify({ mode: MODE, total: sites.length, byKind, byFile: sorted }, null, 2)}\n`, "utf8");
  process.stdout.write(`workspace data path baseline written: ${sites.length} site(s) in ${Object.keys(sorted).length} file(s)\n`);
  process.exit(0);
}

const baseline = existsSync(baselinePath) ? JSON.parse(readFileSync(baselinePath, "utf8")) : { total: 0, byFile: {} };
const grown = Object.entries(byFile).filter(([name, count]) => count > (baseline.byFile?.[name] ?? 0));
const shrunk = Object.entries(baseline.byFile ?? {}).filter(([name, count]) => (byFile[name] ?? 0) < count);

process.stdout.write(`CONNECT Code workspace data paths (${MODE} mode)\n`);
process.stdout.write(`sites: ${sites.length} (baseline ${baseline.total ?? 0}) — ${Object.entries(byKind).map(([kind, count]) => `${kind} ${count}`).join(", ") || "none"}\n`);
process.stdout.write(`info - home-based joins (not workspace paths): ${homeJoins}\n`);
for (const [name, count] of grown) process.stdout.write(`grew - ${name}: ${count} (baseline ${baseline.byFile?.[name] ?? 0})\n`);
if (shrunk.length > 0) process.stdout.write(`note - ${shrunk.length} file(s) below baseline; refresh with --write-baseline\n`);
if (args.has("--list")) for (const site of sites) process.stdout.write(`${site.file}:${site.line}  ${site.kind}\n`);

if (MODE === "block" && grown.length > 0) {
  process.stderr.write("workspace data path gate FAILED: new code joins `.connect-code` / LOGS_DIR_NAME onto a workspace path.\n");
  process.stderr.write("use src/engine/runtime/WorkspaceDataPaths.ts (workspaceStatePaths / workspaceDataDir) instead.\n");
  process.exit(1);
}
process.stdout.write(grown.length > 0 ? "ok - report mode, not failing (blocking starts at S11)\n" : "ok - no file above baseline\n");

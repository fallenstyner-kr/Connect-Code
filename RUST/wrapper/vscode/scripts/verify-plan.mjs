#!/usr/bin/env node
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { readZipEntries, readZipEntry } from "./lib/zip.mjs";

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const planDir = join(root, "Plan");
const markdownFiles = readdirSync(planDir).filter((name) => name.endsWith(".md")).sort();
const errors = [];
const checks = [];

function pass(name) {
  checks.push(name);
}

function fail(name, message) {
  errors.push(`${name}: ${message}`);
}

function readPlan(name) {
  return readFileSync(join(planDir, name), "utf8");
}

for (const file of markdownFiles) {
  const content = readPlan(file);
  const lines = outsideFenceLines(content);
  const h1Count = lines.filter((line) => line.startsWith("# ")).length;
  if (h1Count !== 1) fail("h1", `${file} has ${h1Count} H1 headings`);

  const fenceCount = (content.match(/^```/gm) ?? []).length;
  if (fenceCount % 2 !== 0) fail("code fences", `${file} has unbalanced fenced code blocks`);
}
pass("plan markdown H1 and code fences");

const index = readPlan("00-README.md");
for (const file of markdownFiles.filter((name) => /^\d{2}-/.test(name) && name !== "00-README.md")) {
  if (!index.includes(`](${file})`)) fail("index links", `00-README.md does not link ${file}`);
}
pass("00-README links numbered documents");

const legacyProviders = ["ollama", "lm studio", "gemini", "github models", "bedrock", "vertex", "codex", "foundry", "atomic chat"];
for (const file of markdownFiles) {
  const content = readPlan(file);
  const lines = outsideFenceLines(content);
  for (const [index, line] of lines.entries()) {
    for (const provider of legacyProviders) {
      const engineEnumText = new RegExp(`Engine(?:Id|s)?[^\\n]*(?:contains|include|supports|enum)[^\\n]*${escapeRegExp(provider)}`, "i");
      const cells = line.startsWith("|") ? line.split("|").slice(1, -1).map((cell) => cell.trim().replace(/`/g, "").toLowerCase()) : [];
      const tableEngineCell = cells.length > 1 && cells[1] === provider;
      if (tableEngineCell || engineEnumText.test(line)) {
        fail("legacy provider promotion", `${file}:${index + 1} appears to promote ${provider} as a first-class engine`);
      }
    }
  }
}
pass("legacy providers are not promoted to first-class engines");

for (const file of markdownFiles) {
  const content = readPlan(file);
  const describesSharedRuntime = /\b(ConversationRuntime|RuntimeEvent|shared runtime|same runtime)\b/i.test(content);
  if (describesSharedRuntime) {
    if (!/\bVSIX\b/.test(content)) fail("entrypoint parity", `${file} describes runtime behavior without VSIX coverage`);
    if (!/\bCLI\b/.test(content)) fail("entrypoint parity", `${file} describes runtime behavior without CLI coverage`);
  }
}
pass("runtime documents mention VSIX and CLI parity");

const schema = readFileSync(join(root, "src/config/schema.ts"), "utf8");
const engineConst = schema.match(/ENGINES\s*=\s*\[([^\]]+)\]/s)?.[1] ?? "";
if (!engineConst.includes("\"openai-compat\"") || !engineConst.includes("\"anthropic\"")) {
  fail("engine enum", "schema.ts ENGINES must contain openai-compat and anthropic");
}
for (const provider of legacyProviders) {
  if (engineConst.toLowerCase().includes(provider)) fail("engine enum", `schema.ts ENGINES contains legacy provider ${provider}`);
}
pass("schema engine enum remains protocol-only");

// Plan 131 CR-05: version strings drifted across README/explan/Plan for many releases because nothing
// compared them to the one source of truth. Check every doc that states a CURRENT version against
// package.json. Only "current version" statements are checked — historical Plan text that cites the
// version a past change shipped in stays untouched (matching on a labelled line, not any digits).
const packageVersion = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
const versionSources = [
  { file: "README.md", pattern: /^-\s*현재 버전:\s*`([^`]+)`/m },
  { file: "explan/01-root-files.md", pattern: /`version:\s*"([^"]+)"`/ },
  { file: "Plan/00-README.md", pattern: /^Baseline:\s*`connect-code`\s*(\S+)/m },
];
for (const source of versionSources) {
  let content;
  try {
    content = readFileSync(join(root, source.file), "utf8");
  } catch {
    continue; // an optional doc that does not exist is not a drift failure
  }
  const match = content.match(source.pattern);
  if (!match) {
    fail("doc version drift", `${source.file} no longer states a current version in the expected form`);
    continue;
  }
  if (match[1] !== packageVersion) {
    fail("doc version drift", `${source.file} says ${match[1]} but package.json is ${packageVersion}`);
  }
}
pass("docs state the current package version");

/*
 * 42회차 QA: 사용자가 실제로 받는 설명서는 이 게이트 밖에 있었다.
 *
 * 위의 세 항목은 전부 개발자용 문서다. 정작 배포물인 `menual/` 은 아무도 보고 있지 않았고,
 * 그 결과 초보자용 슬라이드는 **1.5.37** 을 달고 배포되고 있었다 — 앱은 1.6.10 이다.
 * CLI 설명서는 더 나빴다. 생성기의 치환이 조각 하나에만 걸려 있어서 머리말에 자리표시자
 * 문자열이 그대로(`버전 {VERSION}`) 찍혀 나갔다.
 *
 * 버전만 보는 게 아니라 **다시 만들었는지**를 보는 검사다. 이 산출물들은 손으로 고치는
 * 문서가 아니라 생성기의 출력이므로, 버전이 맞다는 것은 곧 최신 원본으로 다시 만들었다는
 * 뜻이다. 어긋나면 생성기를 다시 돌리라고 말해 준다.
 *
 * `menual/index.html`(7.8.6)과 `menual/connect-code-desktop-manual.html`(1.0.0)은 **일부러**
 * 옛 판으로 남겨 둔 것이고 파일 첫머리에 그렇게 배너가 붙어 있다(README 참조). 그래서
 * 여기 넣지 않는다 — 게이트에 넣으면 의도된 보존물이 매 릴리스마다 거짓 실패가 된다.
 */
const shippedManuals = [
  {
    file: "menual/connect-code-manual.html",
    pattern: /<title>Connect Code ([0-9][0-9.]*) 사용 설명서<\/title>/,
    rebuild: "python menual/build/assemble.py",
  },
  {
    file: "menual/connect-code-cli-manual.html",
    pattern: /<title>Connect Code ([0-9][0-9.]*) CLI 사용 설명서<\/title>/,
    rebuild: "python menual/build/cli_manual.py",
  },
];
for (const manual of shippedManuals) {
  let content;
  try {
    content = readFileSync(join(root, manual.file), "utf8");
  } catch {
    fail("manual drift", `${manual.file} is missing — run \`${manual.rebuild}\``);
    continue;
  }
  const match = content.match(manual.pattern);
  if (!match) {
    fail("manual drift", `${manual.file} has no version in its <title> — run \`${manual.rebuild}\``);
    continue;
  }
  if (match[1] !== packageVersion) {
    fail(
      "manual drift",
      `${manual.file} was built for ${match[1]} but package.json is ${packageVersion} — run \`${manual.rebuild}\``,
    );
  }
  /*
   * 제목만으로는 부족하다는 것을 역검증이 보여 줬다.
   *
   * CLI 설명서의 실제 결함은 제목이 아니라 **머리말 배지**에 있었다. 생성기가 조각을 이어
   * 붙이면서 치환을 마지막 조각에만 걸어 두었기 때문에, 제목은 멀쩡하고 배지만
   * `버전 {VERSION}` 이었다. 위의 검사만 두면 그 결함이 그대로 통과한다 — 실제로 고친
   * 것을 되돌려 확인했다.
   *
   * 그래서 문서 전체에 치환되지 않은 자리표시자가 남아 있는지도 본다. 생성기가 쓰는 두
   * 표기(`{VERSION}`·`{{VERSION}}`)를 모두 본다.
   */
  for (const placeholder of ["{{VERSION}}", "{VERSION}", "{{CAPTURED}}"]) {
    if (content.includes(placeholder)) {
      fail(
        "manual drift",
        `${manual.file} still contains the unsubstituted placeholder ${placeholder} — run \`${manual.rebuild}\``,
      );
      break; // `{{VERSION}}` 이 있으면 `{VERSION}` 도 걸린다. 한 줄만 낸다.
    }
  }
}

/*
 * 슬라이드는 zip(OOXML) 안에 들어 있어 문자열로 읽히지 않는다. 그래서 **30개 판이 밀리는
 * 동안 아무도 몰랐다.** 첫 장의 부제에 버전이 찍히므로 그 한 장만 펼쳐 본다.
 */
const deckFile = "menual/Connect-Code-시작하기.pptx";
const deckRebuild = "python menual/build/beginner_deck.py";
try {
  const bytes = readFileSync(join(root, deckFile));
  const slide = readZipEntries(bytes).find((entry) => entry.name === "ppt/slides/slide1.xml");
  if (!slide) {
    fail("manual drift", `${deckFile} has no first slide — run \`${deckRebuild}\``);
  } else {
    const xml = readZipEntry(bytes, slide).toString("utf8");
    const match = xml.match(/버전 ([0-9][0-9.]*)/);
    if (!match) {
      fail("manual drift", `${deckFile} title slide no longer states a version — run \`${deckRebuild}\``);
    } else if (match[1] !== packageVersion) {
      fail(
        "manual drift",
        `${deckFile} was built for ${match[1]} but package.json is ${packageVersion} — run \`${deckRebuild}\``,
      );
    }
  }
} catch (error) {
  fail("manual drift", `${deckFile} could not be read (${error.message}) — run \`${deckRebuild}\``);
}
pass("shipped manuals were rebuilt for the current version");

// Plan 131 CR-05 (2nd pass): the version gate above catches a stale NUMBER, but the drift that actually
// survived two batches was a stale FILE — root `latest.json` was deleted while `code-map.md` and
// `explan/01-root-files.md` kept describing it, so both docs documented something that no longer
// existed. Check that every root file these two docs enumerate is really on disk.
//
// Scoped deliberately to the two enumerations (the code-map "Root Files" table and the explan root-file
// headings) rather than every backticked token in every doc: prose legitimately mentions paths that are
// examples, historical, or generated at runtime, and a gate that flags those would be turned off.
//
// Case-INSENSITIVE on purpose. The question this gate answers is "was this file deleted while the doc
// kept describing it"; policing casing on top of that would make the gate's own verdict depend on the
// filesystem it runs on, so the same tree could pass on Windows and fail on Linux. A gate that fails
// for a reason unrelated to what it checks gets disabled, which is worse than not having it.
const rootEntries = new Set(readdirSync(root).map((name) => name.toLowerCase()));
function rootFileExists(name) {
  const [head, ...rest] = name.split("/");
  if (!rootEntries.has(head.toLowerCase())) return false;
  return rest.length === 0 || existsSync(join(root, name));
}

const documentedRootFiles = new Map(); // name -> doc that claims it
const codeMap = readFileSync(join(root, "code-map.md"), "utf8");
const rootTable = codeMap.split(/^## Root Files$/m)[1]?.split(/^## /m)[0] ?? "";
for (const row of rootTable.split(/\r?\n/)) {
  if (!row.startsWith("|") || row.includes("---")) continue;
  const cell = row.split("|")[1] ?? "";
  for (const [, name] of cell.matchAll(/`([^`]+)`/g)) documentedRootFiles.set(name, "code-map.md");
}
const rootExplan = readFileSync(join(root, "explan", "01-root-files.md"), "utf8");
for (const [, name] of rootExplan.matchAll(/^## `([^`]+)`/gm)) documentedRootFiles.set(name, "explan/01-root-files.md");

for (const [name, doc] of documentedRootFiles) {
  if (!rootFileExists(name)) fail("documented root file", `${doc} documents \`${name}\`, which does not exist`);
}
pass("documented root files exist");

if (errors.length > 0) {
  process.stderr.write(`Connect Code plan verification failed (${errors.length})\n`);
  for (const error of errors) process.stderr.write(`- ${error}\n`);
  process.exit(1);
}

process.stdout.write("Connect Code plan verification\n");
for (const check of checks) process.stdout.write(`ok - ${check}\n`);
process.stdout.write(`summary: ${checks.length} checks passed across ${markdownFiles.length} plan files\n`);

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function outsideFenceLines(content) {
  const result = [];
  let fenced = false;
  for (const line of content.split(/\r?\n/)) {
    if (line.startsWith("```")) {
      fenced = !fenced;
      continue;
    }
    if (!fenced) result.push(line);
  }
  return result;
}

/**
 * 렌더러 컴포넌트가 화면에 글자를 그리면서 번역 표를 한 번도 안 쓰는 경우를 잡는다.
 *
 * 왜 필요한가. 16회차 평가에서 `SchedulerPanel.tsx` 가 **Cowork 패널 16개 중 유일하게**
 * `t()` 를 한 번도 쓰지 않은 파일이었다. 앱 전체가 한국어이고, 그 기능의 설정 항목도
 * 한국어이고, 사용자를 그 화면으로 데려간 상태 표시줄 배지도 한국어인데, 도착한
 * 대화상자만 통째로 영어였다 — 한국어 글자 수 0. 형제 파일들은 평균 27회를 썼다.
 *
 * 어떤 게이트도 이것을 잡지 못했다. 타입은 맞고, 클래스에는 규칙이 있고, 테스트는
 * 그 화면을 열지 않았다. 사람이 그 창을 실제로 열어 보기 전까지 아무도 몰랐다.
 *
 * orphan 게이트·문서 인용 게이트·렌더러 클래스 게이트와 같은 모양이다: 지금 있는 것을
 * baseline 으로 얼려 두고 **새로 생기는 것만** 실패시킨다.
 *
 *   node scripts/verify-renderer-i18n.mjs
 *   node scripts/verify-renderer-i18n.mjs --write-baseline
 *
 * ## 무엇을 "글자를 그린다"로 보는가
 *
 * 판정을 좁게 잡았다. 헛경고가 끼면 baseline 이 커지고, 커진 baseline 은 다음 결함을
 * 덮는다. 셋 중 하나라도 있으면 화면에 글자가 나가는 것으로 본다.
 *
 * 1. JSX 텍스트 노드 — `>글자<`
 * 2. `aria-label` / `placeholder` / `title` 에 박힌 문자열 리터럴
 * 3. `alt` 에 박힌 문자열 리터럴
 *
 * 그리고 다음은 글자로 치지 않는다.
 *
 * - 기호·화살표·숫자만 있는 것(`☰` `▣` `×` `1/2`). 번역할 것이 없다.
 * - `{...}` 안의 표현식. 그 안이 `t(...)` 인지 아닌지는 아래 `t(` 계수가 답한다.
 */

import { readFileSync, readdirSync, writeFileSync, existsSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

const args = new Set(process.argv.slice(2));
const root = fileURLToPath(new URL("..", import.meta.url));
const rendererRoot = join(root, "desktop", "src", "renderer");
const baselinePath = join(root, "scripts", "renderer-i18n-baseline.json");

/** 번역 표 자체와 순수 로직 모듈은 대상이 아니다. */
const SKIP_DIRS = new Set(["i18n", "state", "styles"]);

function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      out.push(...walk(join(dir, entry.name)));
    } else if (entry.name.endsWith(".tsx")) {
      out.push(join(dir, entry.name));
    }
  }
  return out;
}

/** 번역할 것이 있는 글자인가 — 글자(letter)가 두 자 이상 이어져야 한다. */
function isTranslatable(text) {
  const trimmed = text.trim();
  if (trimmed.length === 0) return false;
  // 한글 두 자 이상, 또는 라틴 문자 두 자 이상.
  return /[가-힣]{2,}/.test(trimmed) || /[A-Za-z]{2,}/.test(trimmed);
}

/**
 * 주석과 **제네릭 타입 인자**를 지운다.
 *
 * 주석: 설명문의 한국어를 화면 글자로 오해하지 않기 위해서.
 *
 * 제네릭: `useRef<HTMLElement>(null)` 의 `>` 와 다음 `<` 사이를 JSX 텍스트로 읽는
 * 오탐이 처음 실행에서 셋 나왔다. JSX 태그는 앞에 공백·`(`·`{` 가 오지만 제네릭은
 * **식별자에 바로 붙는다** — 그 차이로 가른다. 중첩(`Map<string, Set<number>>`)이
 * 있으므로 더 줄어들지 않을 때까지 돌린다.
 */
function normalize(source) {
  let text = source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1 ");
  for (let pass = 0; pass < 5; pass += 1) {
    const next = text.replace(/([\w$)\]])<[^<>()]*>/g, "$1 ");
    if (next === text) break;
    text = next;
  }
  return text;
}

function visibleLiterals(source) {
  const body = normalize(source);
  const hits = [];

  /*
   * 1) JSX 텍스트 노드. `>` 와 `<` 사이에 중괄호가 없는 조각.
   *
   * 뒤에 오는 `<` 가 **태그의 시작**이어야 한다. 그러지 않으면 제네릭 타입 인자가
   * 걸린다 — `useRef<HTMLElement>(null); … = useRef<` 의 가운데 토막을 화면 글자로
   * 읽는 오탐이 처음 실행에서 셋 나왔다.
   */
  for (const match of body.matchAll(/>([^<>{}]+)(?=<\/|<[A-Za-z])/g)) {
    const text = match[1];
    // 코드 조각을 걸러 낸다. 화면 글자에는 `;` `=` 나 선언 키워드가 오지 않는다.
    if (/[;=]|\b(const|let|var|return|function|await|import|export)\b/.test(text)) continue;
    if (isTranslatable(text)) hits.push(text.trim().slice(0, 40));
  }

  // 2·3) 사용자에게 읽히는 속성에 박힌 리터럴.
  for (const match of body.matchAll(/\b(aria-label|placeholder|title|alt)=("([^"]*)"|'([^']*)')/g)) {
    const value = match[3] ?? match[4] ?? "";
    if (isTranslatable(value)) hits.push(`${match[1]}="${value.slice(0, 40)}"`);
  }

  return hits;
}

const offenders = [];
for (const file of walk(rendererRoot)) {
  const source = readFileSync(file, "utf8");
  // `t("…")` 를 한 번이라도 쓰면 이 게이트의 대상이 아니다. 표를 쓸 줄 아는 파일에서
  // 한 문구를 빠뜨린 것은 이 검사가 아니라 리뷰가 잡을 일이다.
  if (/\bt\(\s*["'`]/.test(source)) continue;
  const hits = visibleLiterals(source);
  if (hits.length === 0) continue;
  offenders.push({ file: relative(root, file).split(sep).join("/"), hits: hits.slice(0, 4), count: hits.length });
}
offenders.sort((a, b) => a.file.localeCompare(b.file));

if (args.has("--write-baseline")) {
  const files = offenders.map((entry) => entry.file);
  writeFileSync(baselinePath, `${JSON.stringify({ files }, null, 2)}\n`, "utf8");
  process.stdout.write(`renderer i18n baseline written: ${files.length} entries\n`);
  process.exit(0);
}

const baseline = existsSync(baselinePath)
  ? new Set(JSON.parse(readFileSync(baselinePath, "utf8")).files ?? [])
  : new Set();
const added = offenders.filter((entry) => !baseline.has(entry.file));
const fixed = [...baseline].filter((name) => !offenders.some((entry) => entry.file === name));

if (added.length > 0) {
  process.stderr.write(`renderer i18n gate FAILED: ${added.length} file(s) render text without the translation table\n`);
  for (const entry of added) {
    process.stderr.write(`- ${entry.file}  (${entry.count} literal(s): ${entry.hits.join(" · ")})\n`);
  }
  process.stderr.write("이 파일은 화면에 글자를 그리면서 t() 를 한 번도 쓰지 않는다.\n");
  process.stderr.write("strings.ts 의 ko/en 양쪽에 키를 넣고 useI18n() 으로 읽는다.\n");
  process.stderr.write("번역할 것이 없는 파일이라면 --write-baseline 으로 baseline 을 갱신한다.\n");
  process.exit(1);
}

process.stdout.write("Connect Code renderer i18n\n");
process.stdout.write(`ok - no new components render text without t() (baseline ${baseline.size})\n`);
if (fixed.length > 0) {
  process.stdout.write(`note - ${fixed.length} baseline file(s) now translate; refresh with --write-baseline\n`);
}

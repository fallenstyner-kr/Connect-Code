#!/usr/bin/env node
/**
 * 렌더러가 쓰는 CSS 클래스에 규칙이 있는지 본다.
 *
 * 2026-08-21에 같은 결함을 여섯 번 고쳤다. 컴포넌트가 클래스 이름을 달고 있는데
 * 스타일시트에는 그 이름이 없는 것이다. 코드만 읽으면 드러나지 않는다 — 부모가
 * 스크롤 상자를 주고 `tokens.css`의 전역 리셋이 input·button을 칠해 주므로 화면은
 * "대충 괜찮아" 보인다. 실제로는 이랬다.
 *
 *   .welcome-screen*   폴더를 열기 전 첫 화면이 창의 1/5로 접혔다 (1426x106px)
 *   .boot-splash*      같은 슬롯의 형제, 같은 증상
 *   .code-terminal-panel*  머리글이 "Terminal중지됨닫기"로 붙었다
 *   .settings-*-panel*     [새 프로필][삭제]가 붙어 "새 프로필삭제"로 읽혔다
 *   .command-palette   Ctrl+Shift+P가 대화상자가 아니라 글자 뭉치를 띄웠다
 *
 * orphan 게이트·문서 인용 게이트와 같은 모양이다: 지금 있는 것을 baseline으로 얼려
 * 두고 **새로 생기는 것만** 실패시킨다. 리팩터 후에는 --write-baseline으로 갱신한다.
 *
 * 실행:
 *   node scripts/verify-renderer-classes.mjs
 *   node scripts/verify-renderer-classes.mjs --write-baseline
 *
 * 로그 계약: 아무것도 기록하지 않는다. 읽기 전용 검사이고 결과는 stdout/stderr로만 낸다.
 */

import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const rendererDir = join(root, "desktop", "src", "renderer");
const styleDir = join(rendererDir, "styles");
const baselinePath = join(root, "scripts", "renderer-class-baseline.json");
const args = new Set(process.argv.slice(2));

/** 스타일시트가 선택자로 언급하는 모든 클래스 이름. */
function definedClasses() {
  const names = new Set();
  for (const file of readdirSync(styleDir)) {
    if (!file.endsWith(".css")) continue;
    const css = readFileSync(join(styleDir, file), "utf8");
    for (const match of css.matchAll(/\.([A-Za-z][\w-]*)/g)) names.add(match[1]);
  }
  return names;
}

function sourceFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      if (full === styleDir) continue;
      out.push(...sourceFiles(full));
    } else if (entry.endsWith(".tsx") || entry.endsWith(".ts")) {
      out.push(full);
    }
  }
  return out;
}

/**
 * `className={...}`의 중괄호를 균형 맞춰 잘라낸다.
 *
 * `[^}]*`로는 못 자른다 — 템플릿 문자열의 `${…}`가 먼저 닫는 중괄호를 만든다.
 */
function braceBody(src, from) {
  let depth = 1;
  let i = from;
  while (i < src.length && depth > 0) {
    if (src[i] === "{") depth += 1;
    else if (src[i] === "}") depth -= 1;
    i += 1;
  }
  return src.slice(from, i - 1);
}

/**
 * 클래스 이름처럼 생긴 토큰인가.
 *
 * 하이픈이나 BEM 구분자가 있는 것만 센다. 이 저장소의 클래스는 전부 kebab-case이고,
 * `className={state.activeTab === "home" ? "active" : ""}` 같은 식에서 `"home"`은
 * 클래스가 아니라 **비교 대상**이다. 그런 낱말을 함께 세면 게이트가 오탐으로 가득
 * 차고, 오탐이 낀 baseline은 다음 결함을 덮는다.
 */
function looksLikeClass(token) {
  return /^[a-z][\w-]*$/.test(token) && (token.includes("-") || token.includes("__"));
}

const COMPARISON_TAIL = /[=!]==?\s*$/;

function usedClasses() {
  const used = new Map();
  for (const file of sourceFiles(rendererDir)) {
    const src = readFileSync(file, "utf8");
    const where = relative(root, file).replace(/\\/g, "/");
    for (const match of src.matchAll(/className\s*=\s*(?:"([^"]*)"|\{)/g)) {
      const literals = [];
      if (match[1] !== undefined) {
        literals.push(match[1]);
      } else {
        const body = braceBody(src, match.index + match[0].length);
        for (const lit of body.matchAll(/["'`]([^"'`]*)["'`]/g)) {
          // `=== "home"`의 오른쪽은 비교 대상이지 클래스가 아니다.
          if (COMPARISON_TAIL.test(body.slice(0, lit.index).trimEnd())) continue;
          literals.push(lit[1]);
        }
      }
      for (const literal of literals) {
        for (const token of literal.split(/\s+/)) {
          if (!looksLikeClass(token)) continue;
          if (!used.has(token)) used.set(token, new Set());
          used.get(token).add(where);
        }
      }
    }
  }
  return used;
}

const defined = definedClasses();
const used = usedClasses();
const missing = [...used.keys()].filter((name) => !defined.has(name)).sort();

if (args.has("--write-baseline")) {
  writeFileSync(baselinePath, `${JSON.stringify({ missing }, null, 2)}\n`, "utf8");
  process.stdout.write(`renderer class baseline written: ${missing.length} entries\n`);
  process.exit(0);
}

const baseline = existsSync(baselinePath)
  ? new Set(JSON.parse(readFileSync(baselinePath, "utf8")).missing ?? [])
  : new Set();
const added = missing.filter((name) => !baseline.has(name));
const fixed = [...baseline].filter((name) => !missing.includes(name));

if (added.length > 0) {
  process.stderr.write(`renderer class gate FAILED: ${added.length} class(es) with no CSS rule\n`);
  for (const name of added) {
    process.stderr.write(`- .${name}  (${[...used.get(name)].join(", ")})\n`);
  }
  process.stderr.write("이 이름을 선택자로 쓰는 규칙이 스타일시트에 없다. 규칙을 쓰거나,\n");
  process.stderr.write("스타일이 필요 없는 훅이라면 --write-baseline으로 baseline을 갱신한다.\n");
  process.exit(1);
}

process.stdout.write("CONNECT Code renderer classes\n");
process.stdout.write(`ok - ${used.size} classes used, no new ones without a CSS rule (baseline ${baseline.size})\n`);
if (fixed.length > 0) {
  process.stdout.write(`note - ${fixed.length} baseline class(es) now have rules; refresh with --write-baseline\n`);
}

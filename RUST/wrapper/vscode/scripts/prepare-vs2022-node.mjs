#!/usr/bin/env node
/**
 * VS2022 확장에 담을 Node 런타임을 내려받는다 — Plan 164.
 *
 * ## 왜 필요한가
 *
 * 세 호스트 중 **VS2022 만 시스템 Node 를 필요로 했다.** VS Code 는 확장 호스트에 Node 가
 * 들어 있고, 데스크톱 앱은 Electron 런타임을 동봉한다. VS2022 확장은 엔진 JS(`out/`)를 VSIX
 * 에 담으면서도 그것을 돌릴 런타임은 담지 않아, Node 가 없는 머신에서 웹뷰가 뜨지 않았다
 * (실측: `UiHtmlLoader.Load` → `Ok=false`, 폴백 화면 + "Node.js 를 찾지 못했습니다").
 *
 * ## 무엇을 하나
 *
 * nodejs.org 의 공식 `win-x64/node.exe` 하나를 내려받아 **SHA-256 을 공식
 * `SHASUMS256.txt` 와 대조한 뒤** 프로젝트의 `Runtime\` 에 둔다. Node 의 `LICENSE` 도 함께
 * 받아 같은 자리에 둔다 — 바이너리를 재배포하므로 라이선스 전문이 함께 가야 한다(그 파일
 * 하나에 OpenSSL·ICU·zlib·libuv 등 내장 구성요소의 고지가 모두 들어 있다).
 *
 * AGENTS.md §7 — "외부 URL 다운로드 스크립트는 출처와 체크섬을 명시한다." 출처는 아래
 * `DIST_BASE` 이고, 체크섬은 받은 파일에서 계산해 공식 목록과 **대조한 뒤에만** 쓴다.
 *
 * **두 파일의 보증 수준이 다르다는 점을 그대로 적는다.** `node.exe` 는 공식
 * `SHASUMS256.txt` 와 대조하므로 위변조를 검출한다. `LICENSE` 는 dist 에 단독으로 올라오지
 * 않아(확인: `/dist/<ver>/LICENSE` 는 404) **같은 태그의 git 원본**에서 받는다 — 대조할
 * 공식 목록이 없으므로 검증했다고 말하지 않고, 받은 것의 해시를 `runtime.json` 에 기록만
 * 한다. 태그는 불변이므로 다음 실행이 다른 것을 받으면 그 기록이 드러낸다.
 *
 * ## 왜 버전을 박아 두나
 *
 * "최신 LTS" 를 매번 따라가면 빌드가 재현되지 않고, 어느 날 조용히 다른 런타임이 담긴다.
 * 올릴 때는 이 상수를 고치고 `runtime.json` 이 새로 쓰이는 것을 확인한다.
 *
 * ## 사용법
 *
 * ```text
 * node scripts/prepare-vs2022-node.mjs           # 없거나 어긋나면 받는다
 * node scripts/prepare-vs2022-node.mjs --check   # 받지 않는다. 맞는지만 보고 exit code 로 답한다
 * node scripts/prepare-vs2022-node.mjs --force   # 있어도 다시 받는다
 * ```
 */

import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile, stat, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, "..");
// vs2022/ 는 원본 저장소에서는 ROOT 아래, 이 Rust 워크스페이스에서는 ROOT 의 형제(wrapper/vs2022)다.
const VS2022_DIR = existsSync(path.join(ROOT, "vs2022")) ? path.join(ROOT, "vs2022") : path.resolve(ROOT, "..", "vs2022");
const RUNTIME_DIR = path.join(VS2022_DIR, "ConnectCode.Vs2022", "Runtime");

/** 담을 Node 버전. LTS 만 쓴다. 올릴 때 여기만 고친다. */
const NODE_VERSION = "v24.21.0";
const DIST_BASE = "https://nodejs.org/dist";
/** 같은 태그의 git 원본. dist 에는 LICENSE 가 단독으로 올라오지 않는다(404 확인). */
const LICENSE_URL = (version) => `https://raw.githubusercontent.com/nodejs/node/${version}/LICENSE`;
/** `package.json` 의 `engines.node`. 담는 런타임이 이것을 만족하는지 여기서 한 번 더 본다. */
const MIN_NODE = "20.18.1";

const NODE_EXE = path.join(RUNTIME_DIR, "node.exe");
const NODE_LICENSE = path.join(RUNTIME_DIR, "LICENSE.node.txt");
const STAMP = path.join(RUNTIME_DIR, "runtime.json");

const args = new Set(process.argv.slice(2));
const CHECK_ONLY = args.has("--check");
const FORCE = args.has("--force");

function fail(message) {
  process.stderr.write(`prepare-vs2022-node: ${message}\n`);
  process.exit(1);
}

function log(message) {
  process.stdout.write(`prepare-vs2022-node: ${message}\n`);
}

/** `v24.21.0` 이 `20.18.1` 이상인가. 담는 런타임이 엔진 요구를 만족하는지 확인한다. */
function satisfiesMinimum(version) {
  const parse = (v) => v.replace(/^v/, "").split(".").map((n) => Number.parseInt(n, 10));
  const [a, b, c] = parse(version);
  const [x, y, z] = parse(MIN_NODE);
  if (a !== x) return a > x;
  if (b !== y) return b > y;
  return c >= z;
}

async function download(url) {
  const response = await fetch(url, { redirect: "follow" });
  if (!response.ok) throw new Error(`${response.status} ${response.statusText} — ${url}`);
  return Buffer.from(await response.arrayBuffer());
}

const sha256 = (buffer) => createHash("sha256").update(buffer).digest("hex");

/** 공식 목록에서 `win-x64/node.exe` 줄의 해시를 뽑는다. */
function expectedHashFrom(shasums) {
  for (const line of shasums.split("\n")) {
    const match = /^([0-9a-f]{64})\s+\*?win-x64\/node\.exe\s*$/.exec(line.trim());
    if (match) return match[1];
  }
  throw new Error("SHASUMS256.txt 에 win-x64/node.exe 줄이 없습니다.");
}

async function readStamp() {
  if (!existsSync(STAMP)) return undefined;
  try {
    return JSON.parse(await readFile(STAMP, "utf8"));
  } catch {
    return undefined;
  }
}

/** 지금 디스크에 있는 것이 기대와 같은가. 같으면 받을 이유가 없다. */
async function currentState() {
  if (!existsSync(NODE_EXE) || !existsSync(NODE_LICENSE)) return { ok: false, reason: "런타임이 없습니다." };
  const stamp = await readStamp();
  if (!stamp) return { ok: false, reason: "runtime.json 이 없거나 읽히지 않습니다." };
  if (stamp.version !== NODE_VERSION) {
    return { ok: false, reason: `담긴 버전이 ${stamp.version} 인데 ${NODE_VERSION} 를 기대합니다.` };
  }
  const actual = sha256(await readFile(NODE_EXE));
  if (actual !== stamp.sha256) {
    return { ok: false, reason: `node.exe 의 해시가 기록과 다릅니다 (${actual.slice(0, 16)}… ≠ ${String(stamp.sha256).slice(0, 16)}…).` };
  }
  return { ok: true, stamp, sha256: actual };
}

async function main() {
  if (!satisfiesMinimum(NODE_VERSION)) {
    fail(`담으려는 ${NODE_VERSION} 이 engines.node(>=${MIN_NODE})를 만족하지 않습니다.`);
  }

  const state = await currentState();

  if (CHECK_ONLY) {
    if (state.ok) {
      log(`ok — ${NODE_VERSION} (sha256 ${state.sha256.slice(0, 16)}…)`);
      return;
    }
    fail(`${state.reason} — \`node scripts/prepare-vs2022-node.mjs\` 로 준비하세요.`);
  }

  if (state.ok && !FORCE) {
    log(`이미 준비됨 — ${NODE_VERSION} (sha256 ${state.sha256.slice(0, 16)}…)`);
    return;
  }

  log(`${state.ok ? "다시 받습니다" : state.reason} → ${NODE_VERSION} 내려받는 중 …`);
  await mkdir(RUNTIME_DIR, { recursive: true });

  const shasums = (await download(`${DIST_BASE}/${NODE_VERSION}/SHASUMS256.txt`)).toString("utf8");
  const expected = expectedHashFrom(shasums);

  const exe = await download(`${DIST_BASE}/${NODE_VERSION}/win-x64/node.exe`);
  const actual = sha256(exe);
  if (actual !== expected) {
    // 받은 것을 남기지 않는다 — 검증에 실패한 바이너리가 디스크에 있으면 다음 빌드가 그것을 담는다.
    await rm(NODE_EXE, { force: true });
    fail(`체크섬 불일치. 기대 ${expected}, 실제 ${actual}. 내려받은 파일을 버렸습니다.`);
  }

  const license = await download(LICENSE_URL(NODE_VERSION));

  await writeFile(NODE_EXE, exe);
  await writeFile(NODE_LICENSE, license);
  await writeFile(
    STAMP,
    `${JSON.stringify({
      version: NODE_VERSION,
      sha256: actual,
      source: `${DIST_BASE}/${NODE_VERSION}/win-x64/node.exe`,
      verifiedAgainst: `${DIST_BASE}/${NODE_VERSION}/SHASUMS256.txt`,
      license: { source: LICENSE_URL(NODE_VERSION), sha256: sha256(license), note: "공식 체크섬 목록이 없어 기록만 한다" },
      retrieved: new Date().toISOString(),
    }, null, 2)}\n`,
    "utf8",
  );

  const size = (await stat(NODE_EXE)).size;
  log(`완료 — ${NODE_VERSION}, ${(size / (1024 * 1024)).toFixed(1)} MB, sha256 ${actual.slice(0, 16)}… (공식 목록과 일치)`);
}

main().catch((error) => fail(error instanceof Error ? error.message : String(error)));

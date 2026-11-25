#!/usr/bin/env node
/**
 * VS2022 확장에 담을 **엔진의 npm 런타임 의존성**을 모은다 — Plan 165.
 *
 * ## 왜 필요한가
 *
 * VS2022 VSIX 는 엔진 JS(`out/`)를 담으면서 그 JS 가 `require` 하는 패키지는 담지 않았다.
 * VS Code VSIX 는 `vsce` 가 production 의존성을 자동으로 담으므로 두 호스트가 갈려 있었다
 * (실측: VS Code 쪽 `extension/node_modules/{parse5,undici}` — 로드 확인, VS2022 쪽 없음).
 *
 * 실측된 결과 둘:
 *
 * - **`undici` 부재 — 실제 영향.** `SafeFetch` 의 DNS pinning 이 꺼진다. 네트워크 자체는
 *   동작하지만(models·doctor·run 전부 서버 도달) DNS 리바인딩 보호가 검증 시점 확인으로
 *   내려간다. 즉 **VS2022 설치본이 VS Code 설치본보다 약했다.**
 * - **`parse5` 부재 — 잠재.** `ImportSanitizer.js` 가 `MODULE_NOT_FOUND` 로 던진다(실측).
 *   지금 그 모듈을 import 하는 것은 `desktop/` 뿐이라 VS2022 의 CLI 경로에서는 로드되지
 *   않지만, 엔진이 그것을 쓰게 되는 날 조용히 깨진다.
 *
 * ## 무엇을 하나
 *
 * 루트 `package.json` 의 **`dependencies` 만** 출발점으로 잡고 그 폐포를 따라가며(전이
 * 의존성 포함) 각 패키지 폴더를 `EngineModules\` 로 복사한다. csproj 가 그것을 VSIX 의
 * `node_modules\` 로 담는다.
 *
 * **목록을 손으로 적지 않는 이유**가 이 스크립트의 존재 이유다. `parse5` 는 `entities` 를
 * 끌고 오는데, 그것을 빠뜨리면 `parse5` 는 담겼는데 로드에 실패한다 — 담은 쪽이 더 나쁜
 * 상태다("있는데 안 된다"). 의존성이 바뀌면 이 스크립트가 따라간다.
 *
 * **패키지를 통째로 담는다.** 파일을 골라내면(테스트·문서 제거) 언젠가 `require` 되는 것을
 * 지운다. VS Code 의 `vsce` 도 통째로 담고, 4 MB 는 이 VSIX 에서 잡음이다.
 *
 * ## 사용법
 *
 * ```text
 * node scripts/prepare-vs2022-engine-modules.mjs           # 스테이징
 * node scripts/prepare-vs2022-engine-modules.mjs --check   # 맞는지만 보고 exit code 로 답한다
 * ```
 */

import { cp, mkdir, readFile, writeFile, rm, readdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, "..");
// vs2022/ 는 원본 저장소에서는 ROOT 아래, 이 Rust 워크스페이스에서는 ROOT 의 형제(wrapper/vs2022)다.
const VS2022_DIR = existsSync(path.join(ROOT, "vs2022")) ? path.join(ROOT, "vs2022") : path.resolve(ROOT, "..", "vs2022");
const STAGE = path.join(VS2022_DIR, "ConnectCode.Vs2022", "EngineModules");
const MANIFEST = path.join(STAGE, "modules.json");

const CHECK_ONLY = process.argv.slice(2).includes("--check");

const fail = (m) => { process.stderr.write(`prepare-vs2022-engine-modules: ${m}\n`); process.exit(1); };
const log = (m) => { process.stdout.write(`prepare-vs2022-engine-modules: ${m}\n`); };

const readJson = async (file) => JSON.parse(await readFile(file, "utf8"));

/**
 * `from` 에서 위로 올라가며 `node_modules/<name>` 을 찾는다 — Node 의 해석 규칙 그대로.
 * 중첩 설치(`parse5/node_modules/entities`)를 평평한 설치와 같게 다룬다.
 */
function resolvePackageDir(name, from) {
  let dir = from;
  for (;;) {
    const candidate = path.join(dir, "node_modules", name);
    if (existsSync(path.join(candidate, "package.json"))) return candidate;
    const parent = path.dirname(dir);
    if (parent === dir) return undefined;
    dir = parent;
  }
}

/** production 의존성의 **폐포**. 이름만이 아니라 실제 설치 위치를 따라간다. */
async function closure() {
  const rootPkg = await readJson(path.join(ROOT, "package.json"));
  const seen = new Map();            // name -> { dir, version }
  const queue = Object.keys(rootPkg.dependencies ?? {}).map((name) => ({ name, from: ROOT }));

  while (queue.length > 0) {
    const { name, from } = queue.shift();
    if (seen.has(name)) continue;
    const dir = resolvePackageDir(name, from);
    if (!dir) fail(`의존성 "${name}" 를 node_modules 에서 찾지 못했습니다 — 먼저 \`npm install\` 을 실행하세요.`);
    const pkg = await readJson(path.join(dir, "package.json"));
    seen.set(name, { dir, version: pkg.version ?? "0.0.0" });
    // optionalDependencies 는 따라가지 않는다 — 없어도 되라고 선언된 것이다.
    for (const child of Object.keys(pkg.dependencies ?? {})) {
      if (!seen.has(child)) queue.push({ name: child, from: dir });
    }
  }
  return [...seen.entries()]
    .map(([name, info]) => ({ name, version: info.version, dir: info.dir }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

async function countFiles(dir) {
  let total = 0;
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) total += await countFiles(path.join(dir, entry.name));
    else total += 1;
  }
  return total;
}

async function main() {
  const packages = await closure();
  const expected = packages.map((p) => `${p.name}@${p.version}`).join(", ");

  if (CHECK_ONLY) {
    if (!existsSync(MANIFEST)) fail(`스테이징이 없습니다 — \`npm run vs2022:modules\` 를 실행하세요.`);
    const staged = await readJson(MANIFEST);
    const stagedIds = (staged.packages ?? []).map((p) => `${p.name}@${p.version}`).join(", ");
    if (stagedIds !== expected) {
      fail(`스테이징이 낡았습니다.\n  담긴 것: ${stagedIds || "(없음)"}\n  필요한 것: ${expected}`);
    }
    for (const p of packages) {
      if (!existsSync(path.join(STAGE, p.name, "package.json"))) fail(`${p.name} 의 파일이 없습니다.`);
    }
    log(`ok — ${expected}`);
    return;
  }

  // 통째로 다시 만든다. 남은 것을 지우지 않으면 의존성이 빠졌을 때 옛 패키지가 계속 실린다.
  await rm(STAGE, { recursive: true, force: true });
  await mkdir(STAGE, { recursive: true });

  let files = 0;
  for (const p of packages) {
    const target = path.join(STAGE, p.name);
    await cp(p.dir, target, { recursive: true, dereference: true });
    files += await countFiles(target);
  }

  await writeFile(
    MANIFEST,
    `${JSON.stringify({
      note: "루트 package.json 의 dependencies 폐포. scripts/prepare-vs2022-engine-modules.mjs 가 생성한다.",
      packages: packages.map((p) => ({ name: p.name, version: p.version })),
      files,
      staged: new Date().toISOString(),
    }, null, 2)}\n`,
    "utf8",
  );

  log(`완료 — ${expected} (파일 ${files}개)`);
}

main().catch((error) => fail(error instanceof Error ? error.message : String(error)));

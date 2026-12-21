#!/usr/bin/env node
/**
 * Generates the version constants from package.json.
 *
 * Two independent version lines live here:
 *   - `version`       → src/version.ts        (CONNECT_CODE_VERSION)  — the app
 *   - `coworkVersion` → src/cowork/version.ts (COWORK_VERSION)       — Cowork
 *
 * Cowork ships inside the app but is versioned on its own track (0.x while it
 * is pre-1.0), because a Cowork project on disk records which Cowork version
 * wrote it and that number must not move just because the host app released.
 */
import { readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(process.cwd());
const pkgRaw = await readFile(join(root, "package.json"), "utf8");
const pkg = JSON.parse(pkgRaw);

/** Write `target` only when the content actually changes, and report which. */
async function syncConstant({ label, version, field, target, constantName }) {
  if (typeof version !== "string" || !/^\d+\.\d+\.\d+/.test(version)) {
    throw new Error(`package.json ${field} is invalid: ${version}`);
  }
  const current = await readFile(target, "utf8").catch(() => "");
  const next = `export const ${constantName} = "${version}";\n`;
  if (current === next) {
    process.stdout.write(`sync-version: ${label} already ${version}\n`);
    return;
  }
  await writeFile(target, next, "utf8");
  process.stdout.write(`sync-version: ${label} -> ${version}\n`);
}

await syncConstant({
  label: "src/version.ts",
  version: pkg.version,
  field: "version",
  target: join(root, "src", "version.ts"),
  constantName: "CONNECT_CODE_VERSION",
});

await syncConstant({
  label: "src/cowork/version.ts",
  version: pkg.coworkVersion,
  field: "coworkVersion",
  target: join(root, "src", "cowork", "version.ts"),
  constantName: "COWORK_VERSION",
});

/*
 * desktop/package.json도 같은 줄을 따라간다 (2026-08-24).
 *
 * `desktop/test/contract/release-contract.test.ts`가 두 버전이 같아야 한다고 **강제한다**.
 * 그런데 그것을 **맞춰 주는 것은 아무것도 없었고**, 그 계약 테스트는 pre-commit 훅에 없다
 * (훅은 `verify:fast`이고 테스트는 사람 책임이다 — AGENTS.md 8.3.4). 그래서 루트만 올리고
 * 커밋하면 게이트를 통과하고, 어긋남은 다음에 누가 desktop 테스트를 돌릴 때까지 남는다.
 * 1.5.27 승격에서 실제로 그렇게 됐다.
 *
 * 이 스크립트는 `typecheck`가 부르고 `typecheck`는 훅에 있으므로, 여기서 맞추면 어긋난 채로
 * 커밋되는 경로가 사라진다. "선언됐지만 강제되지 않는 게이트"를 하나 줄이는 것이다.
 *
 * 파일 전체를 다시 직렬화하지 않고 **그 한 줄만** 바꾼다 — JSON.stringify로 다시 쓰면 들여쓰기와
 * 키 순서가 통째로 흔들려, 버전 한 자리 변경이 커다란 diff가 된다.
 */
async function syncDesktopPackageVersion(version) {
  const target = join(root, "desktop", "package.json");
  const current = await readFile(target, "utf8").catch(() => undefined);
  if (current === undefined) return;   // 데스크톱 워크스페이스가 없는 체크아웃도 있다.
  const versionLine = /^(\s*"version"\s*:\s*")([^"]*)(")/m;
  const match = versionLine.exec(current);
  if (!match) throw new Error("desktop/package.json has no version field");
  if (match[2] === version) {
    process.stdout.write(`sync-version: desktop/package.json already ${version}\n`);
    return;
  }
  await writeFile(target, current.replace(versionLine, `$1${version}$3`), "utf8");
  process.stdout.write(`sync-version: desktop/package.json -> ${version}\n`);
}

await syncDesktopPackageVersion(pkg.version);

/*
 * VS2022 확장의 **두** 버전 자리도 같은 줄을 따라간다 (Plan 145).
 *
 * VS2022 는 버전을 두 군데 적는다. 매니페스트의 `<Identity Version>` 은 VS 가 설치·업그레이드를
 * 판단하는 값이고, `InstalledProductRegistration` 의 셋째 인자는 "도움말 > Visual Studio 정보"
 * 에 **사용자에게 보이는** 값이다. 둘은 서로를 강제하지 않고, 어느 쪽도 package.json 을 보지
 * 않았다 — 손으로 올리는 숫자가 셋이면 언젠가 갈린다.
 *
 * 그리고 갈렸다. `604c5f6` 에서 매니페스트만 두 칸 올라가(1.6.24 → 1.6.26) `.cs` 는 한 칸
 * 올라갔고(1.6.24 → 1.6.25), **설치된 것은 1.6.26 인데 화면은 1.6.25 라고 적는** 상태로
 * 커밋됐다. `desktop/package.json` 이 바로 위에서 이 스크립트에 편입된 것과 같은 이유다 —
 * 이 스크립트는 `typecheck` 가 부르고 `typecheck` 는 pre-commit 훅에 있으므로, 여기서
 * 맞추면 어긋난 채로 커밋되는 경로가 사라진다.
 *
 * 파일 전체를 다시 쓰지 않고 **그 한 자리만** 바꾼다. 매니페스트는 BOM 이 있는 XML 이고,
 * `.cs` 는 한국어 주석이 든 소스다. 다시 직렬화하면 버전 한 자리 변경이 거대한 diff 가 된다.
 */
async function syncOne({ label, target, pattern, version, describe, suffix = "" }) {
  const current = await readFile(target, "utf8").catch(() => undefined);
  if (current === undefined) return; // VS2022 폴더가 없는 체크아웃도 있다.
  const match = pattern.exec(current);
  if (!match) throw new Error(`${label}: ${describe} 를 찾지 못했다 — 형식이 바뀌었다면 이 정규식도 함께 고친다`);
  const wanted = `${version}${suffix}`;
  if (match[2] === wanted) {
    process.stdout.write(`sync-version: ${label} already ${wanted}\n`);
    return;
  }
  await writeFile(target, current.replace(pattern, `$1${wanted}$3`), "utf8");
  process.stdout.write(`sync-version: ${label} -> ${wanted}\n`);
}

async function syncVs2022Versions(version) {
  const vs2022 = join(root, "..", "vs2022", "ConnectCode.Vs2022");
  await syncOne({
    label: "vs2022 source.extension.vsixmanifest",
    target: join(vs2022, "source.extension.vsixmanifest"),
    /*
     * `<Identity …>` 안의 `Version=` **만** 겨냥한다. `<PackageManifest Version="2.0.0">` 은
     * VSX **스키마** 버전이고, 그것을 제품 버전으로 덮어쓰면 매니페스트가 통째로 무효가 된다
     * — 게다가 그 실패는 빌드가 아니라 설치 시점에 나타나 원인을 찾기 어렵다.
     */
    pattern: /(<Identity\b[^>]*?\bVersion=")([^"]+)(")/,
    version,
    describe: "<Identity … Version=…>",
  });
  await syncOne({
    label: "vs2022 ConnectCodePackage.cs",
    target: join(vs2022, "ConnectCodePackage.cs"),
    pattern: /(InstalledProductRegistration\(\s*"[^"]*"\s*,\s*"[^"]*"\s*,\s*")([^"]+)(")/,
    version,
    describe: "InstalledProductRegistration 의 버전 인자",
  });
  /*
   * DLL 자신의 버전(어셈블리 · 파일 · 제품) — 4차 QA 2026-11-13. old-style csproj 는 이 특성을 만들지 않아 DLL 이 0.0.0.0 이었다. 탐색기의 파일 속성 ·
   * 크래시 덤프 · 지원 문의에서 "어느 빌드인가" 를 가리는 값이라 위 둘과 같은 줄을 따라간다. 어셈블리 · 파일 버전은 4자리(X.Y.Z.0)다.
   */
  const assemblyInfo = join(vs2022, "Properties", "AssemblyInfo.cs");
  // pre-release 꼬리(`1.9.0-beta.1`)는 어셈블리 · 파일 버전이 받지 못한다(숫자 4자리만) — 숫자 부분만 쓰고 꼬리는 정보 버전에만 남긴다.
  const numericVersion = /^\d+\.\d+\.\d+/.exec(version)[0];
  await syncOne({
    label: "vs2022 AssemblyVersion",
    target: assemblyInfo,
    pattern: /(\[assembly:\s*AssemblyVersion\(")([^"]+)("\)\])/,
    version: numericVersion,
    suffix: ".0",
    describe: "AssemblyVersion",
  });
  await syncOne({
    label: "vs2022 AssemblyFileVersion",
    target: assemblyInfo,
    pattern: /(\[assembly:\s*AssemblyFileVersion\(")([^"]+)("\)\])/,
    version: numericVersion,
    suffix: ".0",
    describe: "AssemblyFileVersion",
  });
  await syncOne({
    label: "vs2022 AssemblyInformationalVersion",
    target: assemblyInfo,
    pattern: /(\[assembly:\s*AssemblyInformationalVersion\(")([^"]+)("\)\])/,
    version,
    describe: "AssemblyInformationalVersion",
  });
}

await syncVs2022Versions(pkg.version);

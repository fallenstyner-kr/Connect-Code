# 실행 · 빌드 방법 (desktop · VS Code · VS 2022)

세 실행 대상의 빌드/실행 명령어셋. 루트의 [`build.ps1`](build.ps1)은 이미 각 타깃에 있는
빌드 스크립트를 한 자리에서 부르는 얇은 디스패처다 — 로직은 각 스크립트에 있고, 여기서는 경로만 잡는다.

| 타깃 | 산출물 | 빌드 명령 | 상태 |
|---|---|---|---|
| **desktop** | `connect-desktop.exe` (tao/wry 창) | `cargo build -p connect-desktop` | ✅ 빌드 성공 (release 24s) |
| **VS Code** | `connect-code-<ver>.vsix` | `node scripts\build-vsix-win.mjs` | ✅ 컴파일 성공 (tsc 13s) |
| **VS 2022** | `ConnectCode.Vs2022-<ver>.vsix` | `.\build.ps1` (MSBuild) | ⚠️ 게이트 정지 — 전제조건 아래 참조 |

> **빌드 사전 점검 (이 머신 실측):** cargo 1.99.1 · node v24.15.0 · npm 11.12.1 · dotnet 9.0.318.
> VS 2022 **정식 설치는 없고 BuildTools 18.8.2만** 설치됨 — vs2022 타깃은 이 머신에서 완결 검증 못 함.

## 디스패처 (루트)

```powershell
.\build.ps1 -Target desktop          # cargo
.\build.ps1 -Target vscode           # node build-vsix-win
.\build.ps1 -Target vs2022           # MSBuild
.\build.ps1                          # = all (desktop→vscode→vs2022)
.\build.ps1 -Target desktop -Configuration Debug
```

빌드가 성공하면 산출물을 `dist\` 에 **복사**한다 (desktop exe · vscode/vs2022 .vsix). dist 는 사본
폴더이고 원본은 각 빌드 경로에 남아 있다 (cargo 는 `target\`, MSBuild 는 `bin\` 을 소유 — 코멘트 참조).
vscode 는 스크립트가 이미 자체 전달 폴더(`wrapper\vscode\vsix\`)로 옮기고, dist 는 거기서 사본을 만든다.

---

## 1. desktop — cargo 워크스페이스

Rust 워크스페이스는 `RUST/` 에 있다 (`engine`·`harness`·`desktop`·`tools/difftool`·`wrapper/vs2022`·`tools/vsixpack`).
desktop 앱은 `connect-engine` lib 를 의존하므로 `-p connect-desktop` 이 exe 하나에 필요한 전부다.

```powershell
cd RUST
cargo build                    # 전체 워크스페이스 (debug)
cargo build -p connect-desktop --release   # desktop exe 만 (release)
```

산출물 → 실행:

```powershell
.\RUST\target\release\connect-desktop.exe
# 또는 이미 빌려둔 사본:
.\dist\connect-desktop.exe
```

- 설정 파일: `%APPDATA%/connect-code/config.json` (자동 생성).
- 작업 폴더: `CONNECT_WORKSPACE` 환경변수 (없으면 임시 폴더).
- 엔진 CLI 도 따로 돌릴 수 있다: `.\dist\connect-engine.exe doctor` · `run "hello" --session s.json --output-format json`.

## 2. VS Code — TS 셸 (node 스크립트)

확장 셸은 `RUST/wrapper/vscode/` (TypeScript). Windows 에서는 **`build-vsix-win.mjs`** 를 쓴다 —
npm 스크립트(`npm run compile`/`package`)가 bare `tsc`/`vsce` 셰임을 PATH 에서 찾는데,
macOS/Linux 에서 설치된 `node_modules` 는 Windows 용 `.cmd` 셰임을 만들지 않아 실패하기 때문이다.
이 스크립트는 각 도구를 Node 엔트리 파일로 직접 실행한다 (재설치 불필요).

```powershell
cd RUST\wrapper\vscode
node scripts\build-vsix-win.mjs                 # 현재 버전으로 빌드 (typecheck→compile→vsce)
node scripts\build-vsix-win.mjs --bump patch    # patch 버전 올리고 빌드
node scripts\build-vsix-win.mjs --skip-check    # typecheck 건너뜀
node scripts\build-vsix-win.mjs --skip-package  # 컴파일까지만 (패키징 건너뜀) ← 검증에 사용
node scripts\build-vsix-win.mjs --clean         # 이전 .vsix 정리 후 빌드
```

- 사전 조건: `RUST/wrapper/vscode/node_modules` 설치 (프로젝트 로컬 — 전역 설치 금지). ✅ 이미 있음.
  단 이 node_modules는 **원본 저장소(`D:\0.Mac_backup\Connect-Code_GUI`)로 연결**돼 있어 패키징 단계의
  `mcp:verify`(npm 트리 점검)가 원본 경로에서 실패한다 (2026-11-20 실측, exit 1) — 컴파일까지는 정상.
- 산출물: `vsix\connect-code-<ver>.vsix` (빌드 스크립트가 루트에서 전달 폴더로 **옮긴다**).
- 설치: `code --install-extension vsix\connect-code-<ver>.vsix` 또는 VS Code → Extensions → ⋯ → Install from VSIX.
- **VSIX 패키징은 사용자 지시 후에만** (AGENTS.md §12) — 그래서 검증은 `--skip-package` 로 컴파일까지만 돌렸다.

## 3. VS 2022 — C# 셸 (MSBuild)

빌드는 `RUST/wrapper/vs2022/build.ps1` (사본 `RUST/vs2022/build.ps1` 도 동일). `dotnet build` 로는
`.vsix` 가 안 나온다 — VSSDK 빌드 태스크가 .NET Framework 어셈블리라 .NET SDK MSBuild 에서 돌지 않는다.
그래서 스크립트는 vswhere 로 Visual Studio 의 MSBuild 를 찾아 `-t:Restore` → `-t:Build` 를 돌고 `.vsix` 를 만든다.

```powershell
cd RUST\wrapper\vs2022
.\build.ps1                    # 기본 Release
.\build.ps1 -Configuration Debug
```

- 사전 조건 (csproj 게이트가 검사, 없으면 **빌드를 세운다**):
  - `..\..\out\cli.js` — 원본 TS 엔진 컴파일 산출물 (JS 래퍼 폴백). 이 워크스페이스 단독에는 없음 → 원본 저장소 구조 필요.
  - `..\..\out\src\ui\webview\main.js` — `npm run compile`(copy-webview) 이 복사하는 웹뷰 자산.
  - `scripts\prepare-vs2022-node.mjs` / `-engine-modules.mjs` — 번들용 Node 런타임·npm 모듈 (없으면 경고 후 진행).
- 타깃 .NET Framework 4.7.2 · VSSDK buildtools 17.9.3168 (**NuGet** — 오프라인이면 막힘).
- 상태: restore 는 성공했으나 위 `out\cli.js` 게이트에서 정지 (설계대로 조용한 빈 VSIX 대신 멈춘 것).
  정식 VS 2022 미설치(BuildTools 18.8.2만) → 이 머신에서 **완결 빌드 미검증**.
- 사용: 설치 후 Visual Studio 2022 → 보기 > 다른 창 > Connect Code.

---

> 검증: desktop·vscode 경로는 실제로 돌려 확인했다. vs2022 는 경로 정상 + restore 성공까지,
> 완결 빌드는 위 전제조건(원본 엔진 산출물·정식 VS 2022) 때문에 이 머신에서 확인 못 했다.
> 상세 구조는 `RUST/codemap.md`, 이력은 `RUST/source-revision.md`.

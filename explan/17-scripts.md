# 17. scripts/ — 빌드/검증 스크립트

`scripts/`는 npm scripts(`package.json`)에서 호출되는 독립 실행형 Node `.mjs` 스크립트를 담는다(개수는 `ls scripts/*.mjs`로 확인 — 고정 숫자를 복제하면 drift한다). 컴파일 부산물 동기화, VSIX 패키징, plan 문서 검증, CLI smoke test 등 사람이 직접 실행하거나 CI/개발 워크플로우에서 호출하는 유틸리티다. 모두 `#!/usr/bin/env node`로 시작하는 ESM 모듈이며 외부 의존성 없이 Node 내장 모듈(`node:fs`, `node:path`, `node:child_process` 등)만 사용한다.

---

### `scripts/sync-version.mjs`

**역할**: `package.json`의 `version`/`coworkVersion`을 읽어 **다섯 자리**와 동기화한다 — `src/version.ts`(`CONNECT_CODE_VERSION`), `src/cowork/version.ts`(`COWORK_VERSION`, 독립 라인), `desktop/package.json`, 그리고 VS2022 확장의 두 버전 자리(`source.extension.vsixmanifest`의 `<Identity Version>`, `ConnectCodePackage.cs`의 `InstalledProductRegistration` 셋째 인자).

**주요 함수**: 없음 (top-level 절차형 스크립트, export 없음).

**로직 설명**: `process.cwd()`를 root로 삼아 `package.json`을 읽고 `version` 필드가 `X.Y.Z` 형식(정규식 `/^\d+\.\d+\.\d+/`)인지 검증한 뒤, 어긋나면 즉시 예외를 던져 스크립트를 실패시킨다. `src/version.ts`의 현재 내용을 읽어(파일이 없으면 빈 문자열로 폴백) 새로 생성할 `export const CONNECT_CODE_VERSION = "${version}";\n` 문자열과 비교한다. 이미 동일하면 변경 없이 "already {version}" 메시지만 출력하고, 다르면 파일을 덮어쓰고 갱신 메시지를 출력한다. `build-vsix-win.mjs`가 typecheck/compile 단계 진입 전에 이 스크립트를 직접 호출해 버전을 미리 맞춘다.

`desktop/package.json`과 VS2022 의 두 자리는 파일 전체를 다시 직렬화하지 않고 **해당 한 줄만** 치환한다 — 다시 쓰면 들여쓰기·키 순서·BOM 이 흔들려 버전 한 자리 변경이 거대한 diff 가 된다. VS2022 매니페스트 정규식은 `<Identity` 가 있는 태그 안의 `Version=` 만 겨냥한다 — `<PackageManifest Version="2.0.0">` 은 VSX **스키마** 버전이고, 제품 버전으로 덮어쓰면 매니페스트가 무효가 되는데 그 실패는 빌드가 아니라 **설치 시점**에 나타난다(Plan 145). 이 자리들이 여기 편입된 이유는 같다: 손으로 올리는 숫자가 여럿이면 갈리고, 실제로 갈렸다. 이 스크립트는 `typecheck`가 부르고 `typecheck`는 pre-commit 훅에 있으므로 어긋난 채로 커밋되는 경로가 사라진다.

---

### `scripts/copy-webview.mjs`

**역할**: `src/ui/webview/`의 정적 자산(html/css/js)을 TypeScript 컴파일 산출물 폴더(`out/`)로 복사하고, CLI 진입점에 실행 권한을 부여한다.

**주요 함수**: 없음 (top-level 절차형 스크립트).

**로직 설명**: `out/src/ui/webview/` 디렉터리를 재귀적으로 생성한 뒤, `src/ui/webview/` 안의 파일 중 `.html`/`.css`/`.js` 확장자를 가진 파일만 골라 대상 디렉터리로 복사한다(`tsc`는 `.ts`만 컴파일하므로 정적 자산은 별도 복사가 필요). 이어서 `out/cli.js`(shebang이 있는 CLI 번들 결과물)에 `chmod 0o755`를 적용해 `npx`나 `package.json`의 `bin` 항목을 통한 직접 실행이 가능하게 만든다. 이 파일이 아직 없는 빌드 구성(webview만 컴파일하는 경우 등)을 고려해 `ENOENT` 오류는 무시하고 그 외 오류만 다시 던진다.

---

### `scripts/verify-plan.mjs`

**역할**: `Plan/` 폴더의 모든 markdown 문서에 대해 구조적 일관성(H1 개수, 코드펜스 짝, 인덱스 링크, legacy provider 승격 여부, VSIX/CLI parity 서술, engine enum 무결성)을 검사하는 `npm run plan:verify`의 본체. (Plan 131 CR-05) 여기에 **문서 버전 드리프트** 검사가 추가됐다 — `versionSources`(README `현재 버전`, `explan/01-root-files.md`의 `version: "…"`, `Plan/00-README`의 `Baseline:`)를 `package.json.version`과 대조하고 불일치를 `doc version drift`로 실패시킨다. 각 패턴이 **라벨이 붙은 줄**만 매칭하므로, 과거 릴리스를 언급하는 이력 문구(예: "v8.3.9에서 구현")는 검사 대상이 아니다. 파일이 없으면 실패가 아니라 건너뛴다.

(Plan 131 CR-05 2차, v8.4.1) **`documented root files exist`** 검사도 추가됐다. 버전 게이트는 낡은 *숫자*를 잡지만 두 배치를 살아남은 실제 drift는 낡은 *파일*이었다 — root `latest.json`이 삭제된 뒤에도 `code-map.md`와 `explan/01-root-files.md`가 계속 그것을 설명하고 있었다. 검사는 code-map의 `## Root Files` 표와 `explan/01-root-files.md`의 `## \`파일명\`` 제목이 **열거하는** 항목만 대상으로 한다(산문 속 경로는 예시·이력·런타임 생성물일 수 있어 전부 훑으면 오탐으로 게이트가 꺼진다). 비교는 **대소문자 무시**다 — 이 게이트가 답해야 할 질문은 "문서가 설명하는 파일이 삭제됐는가"이고, 여기에 casing 검사를 얹으면 판정이 실행 파일시스템에 좌우돼 같은 트리가 Windows에서는 통과하고 Linux에서는 실패한다.

---

### `scripts/verify-runtime-matrix.mjs`

**역할**(Plan 131 CR-07 option A, 신규·무의존): `npm run verify:runtime`의 본체. SafeFetch의 DNS pinning은 undici에 의존하고 undici는 최소 Node에 의존한다. 원래 결함은 버전 갭 자체가 아니라 **요구치가 적힌 세 곳을 아무도 대조하지 않는다는 것**이었다 — 그래서 갭이 어느 의존성 업그레이드에서든 생길 수 있고, 생겨도 보이지 않았다.

**검사 대상 3자**:
1. lockfile의 installed undici `engines.node` — 실제로 참인 값
2. `package.json.engines.node` — 소비자에게 약속한 값
3. `SafeFetch.UNDICI_MIN_NODE` — 실행 중인 프로그램이 스스로 비교하는 값

셋이 어긋나면 exit 1이다. 다음 undici 업그레이드가 보안 경계를 조용히 끄는 대신 **게이트가 먼저 깨진다**.

**extension host 실측**: VS Code가 설치돼 있으면 `ELECTRON_RUN_AS_NODE=1 <Code.exe> -e "process.versions.node"`로 번들 Node를 직접 측정한다. 이는 VS Code가 extension host를 띄우는 바로 그 방식이므로 Electron→Node 대응표 조회가 아니라 **실측**이다(측정 예: VS Code 1.130.0 → Electron 42.6.0 → Node 24.18.0). 측정된 호스트가 최소치 미만이면 실패한다.

**의도적으로 하지 않는 것**: VS Code가 없으면 실패가 아니라 skip한다(헤드리스·CI에서 돌아야 하므로). 그리고 **더 최신 설치가 통과한 것을 선언된 하한의 확인으로 보고하지 않는다** — 하한을 확인하려면 그 버전을 설치해 `--vscode <path>`로 가리켜야 한다. 미확인 주장을 확인된 것처럼 보고하는 것이 CR-07 1차 조사가 저지른 바로 그 실수다.

**플래그**: 인자 없음(자동 탐색) / `--vscode <경로>`(특정 설치 측정).

---

### `scripts/verify-production-imports.mjs`

**역할**(Plan 131 CR-09, 신규·무의존): `npm run quality:static`의 본체. `src/extension.ts`·`src/cli.ts`·`src/version.ts`를 루트로 삼아 import 그래프를 순회하고, 어느 엔트리포인트에서도 도달하지 못하는 `src/**.ts`를 orphan으로 보고한다.

**설계 의도**:
- 정적 `import`/`export … from`뿐 아니라 `await import("…")`도 스캔한다. lazy-load로만 쓰이는 모듈(`NotificationStore`, `ClaudeCompatDetector` 등)을 orphan으로 오판하지 않기 위함.
- `.js` 스펙파이어를 `.ts`로 되돌려 해석하고, `index.ts`와 `.d.ts` 후보도 확인한다.
- 게이트 기준은 "**신규** orphan 0건"이다. 기존 orphan은 `scripts/orphan-baseline.json`에 고정해 두고 건드리지 않는다 — 도달 불가 모듈은 "고쳤다고 믿는 코드가 실제로는 실행되지 않는" 경로이므로(Plan 128이 `src/config/ModeState.ts`에서 겪은 상황) 목적은 대량 삭제가 아니라 **증가 차단**이다.
- `ALLOWLIST`는 `src/types/**.d.ts`(런타임 엣지가 없는 ambient 선언)만 담고 있으며, 항목 추가 시 사유를 함께 남긴다.

**플래그**: 인자 없음(게이트, 신규 orphan 시 exit 1) / `--list`(전체 목록 출력 후 exit 0) / `--write-baseline`(현재 상태를 기준으로 저장).

**주요 함수**:
- `pass(name: string): void` — 통과한 체크 이름을 `checks` 배열에 기록.
- `fail(name: string, message: string): void` — 실패 사유를 `errors` 배열에 기록.
- `readPlan(name: string): string` — `Plan/<name>`을 UTF-8로 읽어 반환.
- `escapeRegExp(value: string): string` — 정규식 특수문자를 이스케이프.
- `outsideFenceLines(content: string): string[]` — 코드펜스(\`\`\`) 안쪽 줄을 제외한 나머지 줄만 배열로 반환.

**로직 설명**: `Plan/` 디렉터리에서 `.md` 파일을 정렬해 나열한 뒤 5단계 검사를 순차 수행한다. ① 각 파일의 펜스 바깥 줄에서 H1(`# `)이 정확히 1개인지, 코드펜스 개수가 짝수(정상적으로 열고 닫힘)인지 확인. ② `00-README.md` 인덱스가 `NN-*.md` 형식의 모든 번호 문서를 링크하고 있는지 확인. ③ ollama/lm studio/gemini 등 legacy provider 이름이 표나 "Engine enum contains/supports" 류 서술에서 1급 engine처럼 승격되어 언급되지 않는지 정규식으로 스캔. ④ `ConversationRuntime`/`RuntimeEvent`/"shared runtime" 등 공유 런타임을 서술하는 문서는 반드시 `VSIX`와 `CLI` 키워드를 모두 포함하는지(양쪽 진입점 parity 서술 강제) 확인. ⑤ `src/config/schema.ts`의 `ENGINES` 배열이 `openai-compat`/`anthropic`만 protocol-level 값으로 유지하고 legacy provider 이름을 포함하지 않는지 검사. 오류가 하나라도 있으면 stderr에 목록을 출력하고 `exit(1)`, 없으면 통과한 체크 목록과 요약을 stdout에 출력한다.

---

### `scripts/build-vsix.mjs`

**역할**: macOS/Linux 환경에서 typecheck → compile → `vsce package`를 순차 실행해 VSIX를 빌드하는 대화형 CLI 스크립트. `--bump`로 버전을 올리거나 `--clean`으로 기존 산출물을 정리할 수 있다.

**주요 함수**:
- `log/info/ok/warn/fail/step/dim(msg: string): void` — ANSI 컬러 코드로 단계별 콘솔 출력을 형식화하는 로깅 헬퍼 묶음.
- `run(cmd: string, label: string, opts?): SpawnSyncReturns` — `spawnSync(cmd, { shell: true, cwd: ROOT, stdio: "inherit" })`로 셸 명령을 실행하고 소요 시간을 측정, 실패 시(`status !== 0`) 에러 메시지를 출력하고 `process.exit(1)`.
- `parseArgs(argv: string[]): { bump, skipCheck, clean }` — `--bump <kind>`, `--skip-check`, `--clean` CLI 플래그를 파싱.
- `bumpVersion(current: string, kind: "major"|"minor"|"patch"): string` — `X.Y.Z` 버전 문자열을 kind에 따라 증가(major는 `Y,Z`를 0으로 리셋, minor는 `Z`를 0으로 리셋).
- `main(): Promise<void>` — 전체 빌드 파이프라인의 진입점.

**로직 설명**: `main()`이 순서대로 실행된다. ① `package.json`을 읽어 현재 버전을 확인하고, `--bump` 옵션이 있으면 `bumpVersion()`으로 새 버전을 계산해 `package.json`에 다시 써넣는다. ② `--clean` 옵션이 있으면 루트의 기존 `*.vsix` 파일을 전부 삭제한다. ③ 이번에 만들 대상 파일명(`connect-code-{version}.vsix`)이 이미 존재하면 먼저 지운다. ④ `--skip-check`가 없으면 `run("npm run typecheck", ...)`으로 타입 검사를 수행(실패 시 즉시 중단). ⑤ `run("npm run compile", ...)`으로 tsc 컴파일 + webview 복사를 실행. ⑥ `run("npm run package", ...)`으로 `vsce package`를 호출해 VSIX를 생성. ⑦ 생성된 파일의 크기를 확인해 박스형 요약과 설치 안내(`code --install-extension ...`)를 출력한다. 최상위 `main().catch(...)`가 예외를 잡아 실패 메시지를 출력하고 `exit(1)`한다(`DEBUG` 환경변수가 있으면 스택도 출력).

---

### `scripts/build-vsix-win.mjs`

**역할**: `build-vsix.mjs`와 동일한 목적이지만 Windows 전용 — npm scripts가 의존하는 `.cmd` 셰임(tsc.cmd, vsce.cmd) 부재 문제를 피하기 위해 각 도구의 Node 엔트리 파일을 shell 없이 직접 spawn한다.

**주요 함수**:
- `log/info/ok/warn/fail/step/dim(msg: string): void` — `build-vsix.mjs`와 동일한 컬러 로깅 헬퍼.
- `runNode(args: string[], label: string): SpawnSyncReturns` — `args[0]`(Node 엔트리 스크립트의 절대 경로)이 존재하는지 확인 후 `spawnSync(process.execPath, args, { shell: false })`로 직접 실행. 엔트리 파일이 없으면 "node_modules가 불완전할 수 있다"는 안내와 함께 종료.
- `parseArgs(argv: string[]): { bump, skipCheck, skipPackage, clean }` — `build-vsix.mjs`의 옵션에 `--skip-package`(패키징 단계 생략, 컴파일까지만)가 추가된 버전.
- `bumpVersion(current: string, kind): string` — `build-vsix.mjs`와 동일한 버전 증가 로직.
- `main(): Promise<void>` — Windows 전용 빌드 파이프라인.

**로직 설명**: 상단에서 `node_modules/typescript/bin/tsc`, `node_modules/@vscode/vsce/vsce`, `scripts/sync-version.mjs`, `scripts/copy-webview.mjs`의 절대 경로를 상수로 준비해 둔다(셰임을 거치지 않고 Node 스크립트 자체를 실행 파일로 지정). `main()`은 `process.platform !== "win32"`면 경고만 출력하고 계속 진행한다. 버전 읽기/bump/clean/기존 파일 삭제 로직은 `build-vsix.mjs`와 동일하다. 이후 ① typecheck 단계에서 `runNode([SYNC_VERSION])`으로 버전을 동기화하고 `runNode([TSC, "-p", ".", "--noEmit"])`로 타입만 검사(`npm run typecheck` 대체). ② compile 단계에서 다시 버전 동기화 후 `runNode([TSC, "-p", "."])`로 실제 컴파일, `runNode([COPY_WEBVIEW])`로 webview 복사(`npm run compile` 대체). ③ `--skip-package`면 여기서 안내 메시지와 함께 조기 반환. 아니면 `runNode([VSCE, ...VSCE_PACKAGE_ARGS])`로 `vsce package`를 `--baseContentUrl`/`--baseImagesUrl` 인자(GitHub raw content 링크)와 함께 직접 실행(`npm run package` 대체). ④ 결과 파일 크기 확인과 설치 안내 출력은 `build-vsix.mjs`와 동일한 형식.

---

### `scripts/cli-provider-smoke.mjs`

**역할**: CLI가 stub("steering") 테스트 provider로 `models`/`run` 명령을 정상 실행하고, provider에 전달된 요청 페이로드가 기대한 형태인지 검증하는 smoke test. `npm run cli:provider-smoke`에서 호출.

**주요 함수**:
- `run(args: string[], env: NodeJS.ProcessEnv): Promise<{stdout, stderr}>` — `execFile(process.execPath, args, { cwd: root, env, timeout: 120000, shell: false })`로 시험 하네스 `out/test/support/steering-cli.js`(아래 로직 설명)를 자식 프로세스로 실행하고 결과를 Promise로 반환. 오류 시 stdout/stderr를 포함한 Error로 reject.
- `assert(condition: boolean, message: string): void` — 조건이 거짓이면 message로 예외를 던지는 최소 assertion 헬퍼.

**로직 설명**: 임시 디렉터리(`mkdtemp`)를 만들고 `CONNECT_CODE_TEST_PROVIDER_LOG=<tempfile>`, `CONNECT_CODE_TEST_PROVIDER_ABORT=false` 환경변수를 설정한 뒤, 제품 CLI(`out/cli.js`)가 아니라 **시험 하네스** `out/test/support/steering-cli.js` 를 돈다(종합 QA 2026-10-17, 보안 LOW). 하네스가 `installTestProviderForHarness` 로 stub provider(`SteeringTestProvider`)를 설치한 뒤 진짜 CLI `main()` 을 부른다 — 제품 CLI 는 환경변수만으로 provider 를 바꾸지 않는다(스크립트가 함께 넘기는 `CONNECT_CODE_TEST_PROVIDER=steering` 은 이제 아무도 읽지 않는다). ① 하네스 `models`를 실행해 출력이 정확히 `"steering-test"`인지 확인. ② 하네스 `run "provider smoke prompt" --output-format json --memory-log-disabled`를 실행해 응답 텍스트에 `"test provider first response"`가 포함되고 JSON summary 타입 필드가 있는지 확인. ③ provider 요청 로그 파일(JSONL)을 읽어 정확히 1개의 요청만 기록됐는지, 그 요청의 마지막 메시지가 `role: "user"`이고 content가 원래 프롬프트와 일치하는지 검증. 모든 assertion을 통과하면 각 단계별 "ok" 메시지를 stdout에 출력한다. 하나라도 실패하면 예외가 던져져 스크립트가 비정상 종료된다(별도 try/catch 없음 — top-level await 실패가 곧 실패).

---

### `scripts/cli-steering-integration.mjs`

**역할**: CLI 실행 중 컨트롤 파일(`--queue-control-file`)을 통한 mid-run steering(prompt queue/inject/abort-redirect) 3가지 모드가 실제로 동작하는지 검증하는 통합 테스트. `npm run cli:steering-integration` 같은 스크립트에서 호출.

**주요 함수**:
- `main(): Promise<void>` — 세 시나리오(`verifyQueue`, `verifyInject`, `verifyAbortRedirect`)를 순서대로 실행하고 각 단계 통과 시 "ok" 라인을 출력.
- `verifyQueue(): Promise<void>` — 실행 중인 CLI에 `mode: "queue"` 컨트롤 프롬프트를 주입해 두 번째 요청으로 큐잉되는지 검증.
- `verifyInject(): Promise<void>` — `mode: "inject"` 프롬프트가 현재 턴에 즉시 주입되는지 검증.
- `verifyAbortRedirect(): Promise<void>` — `mode: "abort-redirect"` 프롬프트가 진행 중인 요청을 중단시키고 빠르게(1초 이내) 새 프롬프트로 재요청하는지 검증.
- `createFixture(): Promise<{root, controlFile, memoryFile, logFile}>` — 임시 디렉터리와 컨트롤/메모리/로그 파일 경로를 만들어 반환.
- `runCliWithControl(fixture, prompt, interruptMode?, options?): Promise<{code, stdout, stderr}>` — 위 fixture 경로들과 stub provider 환경변수(`CONNECT_CODE_TEST_PROVIDER_LOG` · `_ABORT`)를 사용해 시험 하네스 `out/test/support/steering-cli.js run`을 실행(제품 `out/cli.js` 가 아니다 — 종합 QA 2026-10-17, 보안 LOW).
- `readRequests(logFile: string): Promise<object[]>` — provider 요청 로그 JSONL을 파싱해 배열로 반환.
- `lastMessage(request): string` — 요청 객체의 마지막 메시지 content를 반환.
- `assert(condition, message): void` — 최소 assertion 헬퍼.

**로직 설명**: 각 `verify*` 함수는 공통 패턴을 따른다 — `createFixture()`로 격리된 임시 파일들을 준비하고, `runCliWithControl()`로 CLI를 백그라운드 실행(Promise 반환, 아직 resolve 전)한 뒤, `setTimeout(..., 100)`으로 100ms 뒤 컨트롤 파일에 원하는 모드의 프롬프트를 써넣어 실행 중인 CLI의 `StdinArbiter`/제어 파일 폴링이 이를 감지하도록 유도한다. CLI 실행이 끝나면 요청 로그를 읽어 요청 개수, 각 요청의 마지막 메시지 content, stdout에 찍힌 상태 이벤트 텍스트(`"queued(1) injected(0)..."` 등 steering 통계 문구), memory 로그 파일 내용을 assertion으로 검증한다. `abort-redirect` 시나리오는 추가로 리다이렉트가 기록된 시각과 재요청 timestamp 차이가 1초 미만인지 확인해 abort 후 재요청이 지연 없이 이뤄지는지 검사한다. `main()`은 이 세 함수를 순차 호출하며 실패 시 `main().catch(...)`에서 스택을 stderr에 출력하고 `process.exitCode = 1`을 설정한다.

---

### `scripts/termux-smoke.mjs`

**역할**: VS Code API 없이 CLI 단독으로 Termux(Android) 등 경량 환경에서 정상 동작하는지 확인하는 read-only 진단 smoke test. `node scripts/termux-smoke.mjs`.

**주요 함수**:
- `record(name: string, ok: boolean, detail: string, fix: string): void` — 개별 체크 결과를 `checks` 배열에 push.
- `runCli(args: string[]): SpawnSyncReturns` — `spawnSync(process.execPath, [cliPath, ...args], { encoding: "utf8", env: {...process.env, NO_COLOR: "1"} })`로 CLI를 실행.
- `packageVersion(): string | undefined` — `package.json`을 읽어 `version` 필드를 반환, 실패 시 undefined.
- `trimOutput(value: string): string` — 출력 문자열의 공백을 압축하고 240자로 자름(로그 가독성용).

**로직 설명**: 먼저 `PREFIX` 환경변수나 `TERMUX_VERSION`으로 현재 Termux 환경인지 감지한다(`isTermux`). 이어서 순차적으로 4가지를 `record()`한다 — ① Node 메이저 버전이 18 이상인지, ② `package.json`이 읽히는지(버전 포함), ③ `out/cli.js` 산출물이 존재하는지(컴파일 여부), ④ 산출물이 있을 때만 실제로 `runCli(["help"])`(도움말에 "Commands:" 포함 여부), `runCli(["run", "/version", ...])`(출력이 package.json 버전과 일치하는지), `runCli(["run", "/status", "--output-format", "json", ...])`(JSON 파싱 결과 `type === "slash-result"`인지)을 실행해 검증한다. 각 체크는 실패 시 사람이 읽을 수 있는 `fix` 안내 문자열을 함께 기록한다. 마지막으로 전체 체크 결과를 OK/FAIL 목록과 요약 줄로 stdout에 출력하고, 실패가 하나라도 있으면 `process.exitCode = 1`로 설정한다(예외를 던지지 않고 종료 코드로만 실패를 알림).

---

### `scripts/md-to-html.mjs`

**역할**: 프로젝트 안의 모든 Markdown 파일(`memory.md`, `node_modules`, `Import`, `.git`, `out`, `Skill` 제외)을 GitHub 스타일 CSS를 곁들인 독립 HTML 파일로 변환하는 보조 도구. 자체 구현 mini Markdown 파서를 사용한다(외부 라이브러리 없음).

**주요 함수**:
- `escapeHtml(s: string): string`, `escapeAttr(s: string): string` — HTML 엔티티/속성 값 이스케이프.
- `renderInline(text: string): string` — 한 줄 안의 인라인 마크다운(코드 스팬, 이미지, 링크, 굵게/기울임/취소선)을 HTML로 변환. 코드 스팬은 먼저 스택에 빼두었다가 마지막에 복원해 다른 인라인 규칙이 코드 내용을 건드리지 않도록 한다.
- `isHorizontalRule(line: string): boolean` — `---`/`***`/`___` 류의 수평선 라인 판별.
- `parseTableRow(line: string): string[] | null` — `| a | b |` 형태의 테이블 행을 셀 배열로 분해.
- `isTableSeparator(line: string): boolean` — 테이블 헤더 구분선(`| --- | :--: |`)인지 판별.
- `mdToHtml(md: string): string` — 전체 Markdown 문자열을 한 줄씩 순회하며 코드펜스/헤딩/수평선/테이블/블록쿼트/리스트/문단을 인식해 HTML 블록 배열로 조립하는 핵심 변환 함수(재귀적으로 블록쿼트/리스트 내부에서도 자신을 호출).
- `indentOf(line: string): number` — 라인의 선행 공백 길이를 반환.
- `parseList(lines: string[], start: number): {html, consumed}` — 리스트 블록(순서/비순서, 중첩 포함)을 파싱해 `<ul>`/`<ol>` HTML과 다음에 이어서 읽을 라인 인덱스를 반환.
- `wrap(title: string, body: string): string` — 변환된 body HTML을 `<title>`과 내장 `STYLE`(GitHub 유사 라이트/다크 테마 CSS, `color-scheme: light dark` 사용)을 포함한 완전한 HTML 문서로 감싼다.
- `walk(dir: string): AsyncGenerator<string>` — 제외 목록을 건너뛰며 디렉터리를 재귀 순회해 `.md` 파일 경로를 하나씩 yield.
- `main(): Promise<void>` — 전체 변환 파이프라인 진입점.

**로직 설명**: `main()`이 `walk(ROOT)`로 프로젝트 전체를 순회하며 발견한 각 `.md` 파일을 읽어 `mdToHtml()`로 변환하고, 파일명에서 확장자를 뗀 것을 title로 삼아 `wrap()`으로 완성된 HTML 문서를 만든 뒤 원본과 같은 경로에 `.html` 확장자로 저장한다. 핵심은 `mdToHtml()`의 줄 단위 상태 기계다 — 각 반복에서 현재 줄이 코드펜스 시작이면 닫는 펜스까지 모아 `<pre><code>`로, 헤딩이면 레벨과 슬러그 id를 붙여 `<hN>`으로, 수평선이면 `<hr>`로, 다음 줄이 구분선인 테이블 헤더면 정렬 정보와 함께 `<table>`로, `>`로 시작하면 내용을 모아 재귀 호출로 `<blockquote>`로, 리스트 마커로 시작하면 `parseList()`(중첩은 들여쓰기 깊이로 판단)로, 그 외 연속된 일반 텍스트는 문단으로 모아 `<p>`로 각각 변환해 출력 배열에 push한다. 변환 완료 후 처리한 파일 수를 콘솔에 출력한다.

## `scripts/verify-floating-promises.mjs`

**역할**(2026-08-15 신규·무의존): `npm run quality:static`의 세 번째 검사. 거부할 수 있는
promise를 `void`로 버린 자리를 찾는다.

왜 게이트가 필요한가 — `desktop/src/main/main.ts:104`는 unhandled rejection을 **의도적으로**
치명 처리한다(로그 → safe mode → `app.exit(1)`). 에이전트 프로세스는 처리기가 아예 없어 Node
기본값으로 죽는다. 그래서 백신이 파일을 잠깐 잡거나 에이전트가 응답하지 않는 것 같은 평범한
운영 실패가, 그 promise를 아무도 안 받았다는 이유만으로 **프로세스 종료**가 된다. 이 저장소엔
ESLint가 없어 `no-floating-promises`가 지켜보지 않는다.

**범위는 디렉터리가 아니라 실패 정책으로 잡는다.** 죽는 프로세스(`desktop/src/main`·`agent`·
`ipc`와 `src/**`)만 보고, 콘솔 로그로 끝나는 `desktop/src/renderer`·`preload`·`src/ui`는
제외한다. 넓히면 ~29건의 잡음이 실제로 프로세스를 죽일 수 있는 것들 앞에 서게 되고, 그것이
검사를 읽지 않게 되는 경로다.

**판정**은 `verify-production-imports.mjs`와 같은 자정형 ALLOWLIST다. 새 항목이 생기면 실패하고,
아무것도 가리키지 않게 된 항목도 실패한다. `why`는 소망이 아니라 판정을 적는다 — callee가 거부할
수 없는 이유이거나, 거부가 프로세스를 끝내는 것이 옳은 이유.

**탐지**는 문장 단위다(세미콜론까지 훑으므로 여러 줄 체인의 `.catch()`를 놓치지 않는다).
`.then(ok, err)`도 처리된 것으로 센다. 첫 판은 줄머리 `void`만 봤고 역검증이 그것을 잡았다 —
`f(): void { void g(); }`가 보고되지 않았다. 고치자 8건이 더 나왔다.

## `scripts/vsix-activation-probe.cjs` · `scripts/run-vsix-activation.mjs` (2026-08-24 신규)

`npm run verify:vsix`. **세 호스트 중 VS Code 확장만 1~9회차 동안 한 번도 열리지 않았다.**
이 검사는 그 표면의 첫 게이트다.

UI를 자동화하지 않는다. 대신 이 저장소가 데스크톱에서 여러 번 잡은 결함 클래스를 확장에서
확인한다 — **선언은 있는데 배선이 없는 것**(`ipc-reachability-contract`가 데스크톱에서 강제하는
것과 같은 종류).

- **probe** (`.cjs`): VS Code가 `--extensionTestsPath`로 Extension Host 안에서 `run()`을 실행한다.
  매니페스트의 `contributes.commands`가 활성화 뒤 전부 등록됐는지, `contributes.configuration`이
  선언한 설정 키가 전부 읽히는지 대조하고, 어긋나면 던진다. 결과는 사람이 읽도록
  `scripts/.vsix-activation-report.txt`에도 남긴다(gitignore 대상).
- **launcher** (`.mjs`): 로컬에 설치된 VS Code를 쓴다. 다운로드하지 않는다 — 이 검사의 질문은
  "이 사람의 VS Code에서 이 확장이 뜨는가"이다. 임시 `--user-data-dir`/`--extensions-dir`/
  워크스페이스를 만들고 끝나면 지운다.

**자동 게이트에는 넣지 않았다**(`verify:fast`·`verify:all`·pre-commit). VS Code 설치가 필요하고
창을 하나 연다. `verify-runtime-matrix.mjs`가 VS Code 없이 skip하는 것과 같은 이유의 반대편
결정이다 — 저쪽은 부수 검사라 skip이 되지만, 이쪽은 검사 자체가 창을 여는 것이다.

실측 (2026-08-24):

```text
extension: sh-82-lee.connect-code v1.5.19
activate: ok (881ms) · isActive=true
commands: 15 declared · 15 registered
views declared: 1 (connectCode.chatView)
settings: 264 declared · 264 readable
```

**결함 없음.** 264는 `settings:registry:check`가 세는 수와 같다.

만들면서 두 번 틀렸고 둘 다 코드 주석에 남겼다.

1. `contributes.configuration`이 이 매니페스트에서는 **배열**(절 16개)인데 객체로 가정해 "설정
   0개"로 읽었다. 화면에서 **"264개가 전부 안 읽힌다"와 "내 프로브가 틀렸다"가 같은 결과로
   보인다** — 그래서 probe가 두 모양을 모두 받는다.
2. `code` 런처는 창을 띄우고 **즉시 반환한다**. 곧바로 리포트를 읽어 "리포트 없음"을 세 번 봤다.
   런처는 이제 리포트가 생길 때까지(최대 120초) 기다린다.

Windows 인용도 함께 정리했다. 인자 배열 + `shell: true`는 Node가 이스케이프 없이 이어 붙이는
조합(DEP0190 경고)이라 **공백이 든 경로 하나로 명령이 깨진다** — `C:\Users\John Doe\…`는 흔한
저장소 위치다. 명령 문자열 하나로 넘기고 인용은 스크립트가 한다.

## Plan 173 — 사이드카 빌드 · 벤치 · 출처 점검 (2026-10-24)

- `scripts/prepare-builtin-mcp.mjs`:
  - 항목 `context-store`(`first-party-ts`, `hostLaunched:false`, `requiresInBundle:["node:sqlite"]`)가 더해졌다.
  - `--check` 는 그 번들에 `require("node:sqlite")` 가 남았는지, 그 항목이 카탈로그에 **없는지** 본다.
  - 순수 함수 `catalogCorrespondenceProblems(sidecars, declared)` · `builtinSidecarDefinitions()` · `declaredSidecarEntries` 를 시험에 내보낸다.
- `package.json` `package` = `npm run mcp:verify && vsce package …`. `scripts/build-vsix-win.mjs` 도 vsce 전에 `--check` 를 돈다(`build-vsix.mjs` 는 `npm run package` 를 부르므로 같다).
- `scripts/verify-production-imports.mjs` — `DEFERRED` 에 `^src/sidecars/context-store/` 를 넣었다. 진입점이 빌드이고 호스트가 import 하지 않는다. 호스트가 이 파일을 import 하게 되면 뒤집는다.
- `scripts/bench-context.mjs`(`npm run bench:context`) — 구조 벤치 진입(러너 `test/support/contextBench.ts`).
  - 인자: `--modes` · `--seed` · `--scale ci|large` · `--window` · `--observe` · `--raw-control` · `--out` · `--suite structural`. `--live` 는 거절한다.
  - 종료 코드: 0 실행 완료(판정과 무관), 1 실패한 모드 있음, 2 인자 오류.
  - 보고서는 `--out`(기본 OS 임시 폴더)에 `.json` · `.md` 로 쓴다.
- `scripts/verify-reference-names.mjs` — 참조 프로젝트 이름 · 링크 0건 점검(Plan 166 Q-4). 이름은 저장소 밖 파일에서 읽는다. 종료 코드 0 / 1 / 2(NOT RUN).
- VS2022 csproj Target `ConnectCollectContextStoreSidecar` — 두 파일을 `resources\mcp\node\context-store\` 링크로 담는다. 없으면 Warning, `ConnectRequireBundledNode=true` 면 Error.

## E2E 완료 회차 선택·보존

`desktop/scripts/e2e-report.mjs`의 `completedRuns(root)`는 실제 디렉터리의 `results.json` 수정 시각으로 완료 회차를 정렬한다. `newestRunDir(root, runId)`는 명시한 회차만 고른다. 그 결과 파일이 없으면 undefined이며 다른 회차로 대체하지 않는다. runId를 지정하지 않은 조회에서만 가장 최근 완료 회차를 고른다. `prune(root, protectedRun)`는 완료 회차를 20개로 제한하되 현재 보고 회차·결과가 아직 없는 회차·디렉터리 링크를 남기며 실제 삭제 성공 수만 반환한다. 삭제 대상의 resolve된 부모가 root인지 확인한다. 보고·정리 실패는 Playwright 판정을 바꾸지 않는다. 시험은 `test/qa50-e2e-retention.test.ts`.

## 전체 회귀의 동시성

`npm test`는 컴파일된 `out/test/*.test.js` 전체를 `node --test --test-concurrency=8`로 실행한다. `test:heavy`는 기존처럼 별도 디렉터리를 직렬 실행한다. desktop unit/component는 Vitest `maxWorkers:4,minWorkers:1`을 사용하고 E2E 1worker와 분리한다. 동시성 제한은 시험 제외나 자동 재시도가 아니다.

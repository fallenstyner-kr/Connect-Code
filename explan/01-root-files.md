# 루트 파일

이 문서는 Connect Code 저장소 루트에 있는 설정/문서 파일과, 루트에 위치한 확장/CLI 진입점 shim 파일(`extension.ts`, `cli.ts`)을 정리한다. 코드가 아닌 파일은 역할만 서술하고, `.ts` shim과 `src/version.ts`는 실제 export와 로직까지 기술한다.

## `package.json`

**역할**: VS Code 확장(extension)의 manifest이자 npm 패키지 정의 파일. 코드 파일 아님(함수/클래스 없음).

- 기본 메타데이터: `name: "connect-code"`, `displayName: "Connect Code"`, `publisher: "sh-82-lee"`, `version: "1.7.9"`, `license: "MIT"`, `engines.vscode: "^1.98.0"`, `engines.node: ">=20.18.1"`(Plan 131 CR-07 A — undici의 최소 Node에서 유도, `npm run verify:runtime`이 lockfile·package.json·`SafeFetch.UNDICI_MIN_NODE` 3자 일치를 강제).
- 진입점: `main: "./out/extension.js"`(VS Code 확장), `bin.connect-code-cli: "./out/cli.js"`(CLI 실행 파일).
- `scripts` 섹션: `compile`(`sync-version.mjs` 실행 → `tsc -p .` → `copy-webview.mjs`), `typecheck`(`tsc --noEmit`, 버전 동기화 선행 — `sync-version.mjs`는 `src/version.ts`·`src/cowork/version.ts`에 더해 **`desktop/package.json`의 `version`도** 맞춘다. 2026-08-24 추가: `desktop/test/contract/release-contract.test.ts`가 두 버전이 같아야 한다고 강제하는데 맞춰 주는 것이 없었고, 그 계약 테스트는 pre-commit 훅에 없어서 어긋난 채로 커밋될 수 있었다 — 1.5.27 승격에서 실제로 그렇게 됐다. 이 스크립트는 훅에 있는 `typecheck`가 부르므로 여기서 맞추면 그 경로가 사라진다), `test`(`node --test out/test/*.test.js`, `pretest`가 `compile`을 먼저 실행), `package`(`vsce package`), `build`/`build:patch`/`build:minor`/`build:major`/`build:clean`/`build:fast`(`scripts/build-vsix.mjs` 변형), `build:win`/`build:win:patch`(Windows 전용 빌드 스크립트), `termux:smoke`/`cli:steering-smoke`/`cli:provider-smoke`(스모크 테스트), `plan:verify`(`scripts/verify-plan.mjs`).
- `contributes` 섹션: `viewsContainers.activitybar`(사이드바 컨테이너 `connect-code-sidebar`), `views`(웹뷰 `connectCode.chatView`), `menus`(커맨드 팔레트에서 `selectConfigPath` 숨김, `view/title`에 newChat/pickMode/manageServers 버튼), `commands`(15개: newChat/exportChat/explainSelection/focusChat/pickMode/manageServers/pickEngine/pickModel/tuneParams/setApiKey/selectSecondBrainFolder/selectConfigPath/showIntegrationRoadmap/exportSettings/importSettings), `configuration`(순서(order) 1~16의 16개 그룹 — general/profiles/permissions/runtime/goal/plan/multiEdit/sessions/tools/hooks/integrations/secondBrain/skills/undo/compatibility/optional — 로 나뉘어 `connectCode.*` 키를 정의하며, 각 항목의 제목/설명은 `package.nls*.json`의 `%key%` 플레이스홀더를 참조).
- `dependencies`: `undici: "^7.0.0"`. `devDependencies`: `@vscode/vsce: "^3.0.0"`, `typescript: "^5.4.0"`.

## `package-lock.json`

**역할**: npm 의존성 잠금 파일(`lockfileVersion: 3`, `name`/`version`이 `package.json`과 일치). 실제 설치 트리(전이 의존성 버전, resolved URL, integrity 해시)를 고정한다. 코드 파일 아님(함수/클래스 없음). `npm install` 계열 명령으로만 갱신하고 직접 수정하지 않는다.

## `tsconfig.json`

**역할**: TypeScript 컴파일 설정. `target`/`module`/`moduleResolution`은 `ES2022`/`NodeNext`/`NodeNext`, `lib: ["ES2022", "DOM"]`, `outDir: "out"`, `strict: true`, `esModuleInterop: true`, `skipLibCheck: true`, `declaration`과 `sourceMap` 생성. `include`는 `["cli.ts", "extension.ts", "src/**/*.ts", "test/**/*.ts", "src/**/*.d.ts"]`로, 루트의 두 shim 파일과 `src/`, `test/` 전체를 포함한다. 코드 파일 아님.

## `README.md`

**역할**: 사람이 읽는 프로젝트 설명 문서. 개요, 실행 환경, provider 종류(`openai-compat`/`anthropic`), 4개 작업 모드(plan/edit/multi-edit/run), 에이전트 기능 목록, workflow/OMC 계열 slash command, 선택형 기능, 빠른 시작, CLI 사용법과 주요 옵션, slash command 표, Multi-Edit, Undo/Redo, 주요 저장 경로(`.connect-code/*`), 개발/검증 명령, 프로젝트 구조, 현재 제한과 주의점을 순서대로 설명한다. 코드 파일 아님. 문서 상단 버전은 `1.3.2`이며 `package.json`/`src/version.ts`와 동기화된다.

## `AGENTS.md`

**역할**: 에이전트(코딩 어시스턴트)용 작업 규칙 문서. (Plan 131, v8.4.3) 작업 트리 파일명이 `Agents.md`, git 인덱스와 `code-map.md`는 `AGENTS.md`로 갈라져 있던 것을 **canonical `AGENTS.md`로 통일**했다 — 대소문자를 구분하는 파일시스템에서 갈라지면 `ContextInjectionCollector`가 규칙을 조용히 주입하지 못한다. 코드 쪽도 casing에 무관하도록 `resolveAgentsFile()`로 보강했다. 프로젝트 개요, Golden Rules(먼저 읽고 나중에 수정 / 작게 수정하고 검증 / 실행 가능한 결과를 남김 / 비밀값 비노출 / 사용자 지시 최우선), Repository Map, Setup/Build/Test 명령, Code Style, TypeScript Rules, Frontend/Webview Rules, Security Rules, Connect Code 전용 규칙(버전 관리 — `package.json`과 `src/version.ts` 동기화 및 `X.Y.Z` 증가 규칙, feature flag — Second Brain/Business Agent는 허락 전까지 비활성 유지, Provider 시스템 설명), Git/PR 지침, 신규 기능 추가 절차, 금지 사항(대규모 재구성·의존성 대량 변경·비밀값 노출 등), `code-map.md` 갱신 의무, 유지보수 지침을 규정한다. 코드 파일 아님.

## `CLAUDE.md`

**역할**: Claude 및 호환 LLM 코딩 에이전트를 위한 행동 지침 문서. 작업 시작 전 `Agents.md`를 반드시 읽도록 지시하고, 이어서 4가지 원칙 — "Think Before Coding"(가정을 명시하고 불확실하면 질문), "Simplicity First"(최소 구현, 불필요한 추상화·설정성 금지), "Surgical Changes"(요청 범위 밖 변경 금지, 인접 코드 개선 금지, 기존 스타일 유지, 자신이 만든 orphan만 정리), "Goal-Driven Execution"(작업을 검증 가능한 성공 기준으로 변환하고 그 기준이 충족될 때까지 반복) — 을 규정한다. 코드 파일 아님.

## `extension.ts` (루트)

**역할**: VS Code 확장 진입점의 루트 shim. 실제 구현은 `src/extension.ts`에 있으며, 이 파일은 그 모듈을 그대로 재-export만 한다.

**주요 export**:
- `activate`, `deactivate`, `loadSettingsForTests` — `./src/extension.js`에서 그대로 재-export(자체 구현 없음).

**로직 설명**: 한 줄짜리 재-export문(`export { activate, deactivate, loadSettingsForTests } from "./src/extension.js";`)만 있는 파일로, `package.json`의 `main` 필드(`./out/extension.js`)가 가리키는 컴파일 산출물이 실제로는 `src/extension.ts`의 구현으로 연결되도록 배선하는 역할만 한다. 자체 로직 없음.

## `cli.ts` (루트)

**역할**: CLI 진입점의 루트 shim. 실제 구현은 `src/cli.ts`에 있으며, 이 파일은 그것을 import해 실행되게만 한다.

**주요 export**: 없음(export문 없이, import의 부수효과로 `./src/cli.js`를 실행).

**로직 설명**: `#!/usr/bin/env node` shebang과 `import "./src/cli.js";` 한 줄로 구성된다. `package.json`의 `bin.connect-code-cli`(`./out/cli.js`)가 이 파일의 컴파일 산출물을 가리키며, import 시점에 `src/cli.ts`가 갖는 부수효과(내부에서 `main()` 호출)가 그대로 실행된다. 자체 로직 없음.

## `src/version.ts`

**역할**: 확장/CLI가 공유하는 버전 문자열 상수 정의.

**주요 export**:
- `CONNECT_CODE_VERSION: string` — 현재 값 `"1.6.30"`. `package.json`의 `version`과 항상 일치해야 하며(`AGENTS.md` §8.1), `node scripts/sync-version.mjs`로 동기화한다.

**로직 설명**: 상수 하나만 export하는 단일 라인 파일(`export const CONNECT_CODE_VERSION = "1.6.30";`). 로직 없음.

## `package.nls.json`

**역할**: VS Code manifest의 영어(기본) i18n 문자열 테이블. `package.json`의 `%key%` 플레이스홀더(커맨드 제목, 설정 그룹 제목, 각 설정 항목의 `markdownDescription` 등)를 채우는 key-value JSON 사전. 코드 파일 아님(함수/클래스 없음).

## `package.nls.ko.json`

**역할**: `package.nls.json`과 동일한 키 집합의 한국어 번역본. 코드 파일 아님.

## `LICENSE`

**역할**: MIT 라이선스 전문. `Copyright (c) 2026 Connect Code`. 코드 파일 아님.
# 2026-08-02 runtime settings addendum

`package.json`, `package.nls.json`, `package.nls.ko.json`,
`src/config/schema.ts`, and `src/config/Settings.ts` expose and normalize two
runtime safety settings. `connectCode.runtime.absoluteProviderAttemptTimeoutMs`
defaults to 1,800,000 ms (60,000–7,200,000), and
`connectCode.runtime.maxRunDurationMs` defaults to 14,400,000 ms
(300,000–86,400,000). The generated settings registry was refreshed with
`npm run settings:registry`; do not edit that generated file manually.

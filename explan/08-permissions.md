# 권한 (Permissions)

`src/engine/permissions/`는 도구 호출마다 허용/거부/확인 필요를 판정하는 정책 엔진(`PermissionPolicy`), 위험 커맨드 분류(`CriticalActionClassifier`), 사용자 승인 이력 저장(`TrustStore`), 비대화형 환경 감지(`NonInteractiveEnvironment`), 승인 요청 인터페이스(`PermissionPrompter`)로 구성된다.

### `src/engine/permissions/PermissionPolicy.ts`

**역할**: 모든 도구 호출에 대해 현재 권한 모드(readOnly/workspaceWrite/dangerFullAccess), 동작 모드(plan/edit/multi-edit/run/auto), RUN 자동승인, AUTO 전권 자율, freeze scope, MULTI-EDIT 위임 강제 등을 종합해 `allow`/`deny`/`ask` 판정을 내리는 핵심 정책 클래스.

**주요 export**:
- `interface PermissionScope { tool, commandPrefix?, workspaceOnly?, pathPrefix? }` — 신뢰(trust) 규칙이나 승인 범위를 식별하는 키.
- `interface PermissionDecision { state: "allow"|"deny"|"ask", reason, critical?, suggestedScope?, policyTags? }` — `policyTags`(Plan 52 §4-1)는 감사/UI용으로 어떤 정책 분기가 이 판정을 만들었는지 기록한다.
- `interface PermissionControlState { careful?, freezePaths? }` — 세션 단위 안전 토글(모든 execute에 확인 요구)과 프리즈 경로.
- `class PermissionPolicy`
  - `constructor(options: ConnectSettings["permissions"], workspaceRoot?, controls?: PermissionControlState, operationMode: OperationMode = "run", multiEditAutoDelegate = false, planFilePath?, runAutonomy = {autoApprove:false, confirmCritical:true}, planModeWritesPlanFileOnly = false)`
  - `evaluate(spec: ToolSpec, input: unknown): PermissionDecision` — 메인 판정 함수(아래 로직 설명).
  - `scopeFor(spec, input): PermissionScope` — trust에 기록할 스코프 계산(execute는 command 앞 2단어, 그 외는 path).
  - `private isPlanFileTarget(input): boolean` — 쓰기 대상이 Plan First 계획 파일인지.
  - `private isCritical(spec, input): boolean` — execute 권한이면서 `classifyCommand`가 critical로 분류하는지.
  - `private evaluateFreeze(spec, input): PermissionDecision | undefined` — freezePaths가 설정된 경우의 선행 검사.

**로직 설명**: `evaluate()`는 순서가 중요한 다단계 파이프라인이다. ① `toolAccess.disabledTools`/`protectedTools`를 모드 불문 최우선으로 검사 → ② `ast_grep_replace`의 `dryRun:true`는 read-only이므로 즉시 allow → ③ freeze scope 검사(`evaluateFreeze`) → ④ `spec.permission`이 read/internal이면 무조건 allow, write-light/execute-light는 readOnly 모드에서만 deny/ask로 승격 → ⑤ MULTI-EDIT 모드에서 `multiEditAutoDelegate`가 true이면 write/execute 권한 도구를 원칙적으로 deny해 `multi_agent`/`delegate_task` 사용을 강제한다(Plan 파일 쓰기와 `git init`/읽기전용 git 진단만 예외). 이때 ask가 아닌 deny를 쓰는 이유가 주석에 명시되어 있다 — ask는 자율 실행을 사람 없이 영원히 블록시키지만, deny는 RECOVERABLE 실패로 처리되어 모델이 자동으로 재라우팅한다 → ⑥ PLAN/EDIT/MULTI-EDIT 모드에서 write/execute를 ask로 격상(**86회차**: `planModeWritesPlanFileOnly` 가 켜진 PLAN 모드는 다르다 — 계획 파일이 대상이면 ask, 그 밖은 **deny** 하면서 계획 파일 경로를 함께 말한다. 기본값은 `false` 라 CLI·VSIX 동작은 그대로고, 데스크톱의 `applyDesktopToolGates` 가 `planFirst.planModeOnly` 로 켜서 보낸다. `mode:` policyTag 를 달지 않는다 — 경로를 고치면 되는 거부이므로 루프 가드가 재시도를 실패로 세면 안 된다) → ⑦ `controls.careful`이면 execute를 `classifyCommand` 기반 lane 정보와 함께 ask → ⑦-b **(Plan 133) AUTO 모드 분기.** `operationMode === "auto"`이면 여기서 판정이 끝난다. 순서상 ⑦(careful)의 뒤·⑧(dangerFullAccess)의 앞이어야 한다 — 뒤에 두면 dangerFullAccess의 critical→ask로 흘러 들어가 AUTO가 무의미해진다. 내부 순서는 (a) `readOnly`면 deny(AUTO도 readOnly를 넘지 않는다 — RUN의 기존 불변식과 동일), (b) `interactive`는 ask(권한이 아니라 사용자에게 던지는 질문이므로 자동 승인 대상이 아니다), (c) `controls.careful`이면 ask하되 사유에 `/careful off`를 함께 적는다(careful은 사용자가 슬래시 명령으로 직접 켜는 값이라 모드가 조용히 무시하지 않는다), (d) 그 외 write/execute/network는 `run.autoApprove`/`run.confirmCritical` 설정을 **읽지 않고** allow. `critical` 판정 자체는 그대로 실어 보낸다(묻지 않을 뿐 감사 기록은 남긴다). ①②③(disabledTools/protectedTools/freeze)은 이 분기에 닿기 전에 이미 처리되므로 AUTO에서도 유효하다 → ⑧ `dangerFullAccess` 모드는 critical만 ask, 나머지는 모드 제한 재확인 후 allow → ⑨ `readOnly` 모드는 interactive만 ask, 나머지 deny → ⑩ RUN 모드 + `runAutonomy.autoApprove`이면 write/execute/network를 자동 allow하되, critical이거나 network이거나 `.git/`·시크릿 파일 등 민감 쓰기 대상(`isSensitiveWriteTarget`)이면 `confirmCritical` 설정에 따라 ask로 격상한다(종합 QA 2026-10-17: 분류기가 `opaqueEffects` 를 붙인 인라인 코드·변수 경로도 같다. 엄격 모드 `runAutonomy.confirmScriptExecution` 이 켜져 있으면 `scriptFile` 표식 — 스크립트 파일을 실행하는 인터프리터 호출 — 도 `SCRIPT_FILE_REASON` 사유와 `script-file` 태그로 묻는다. confirmCritical 이 꺼져 있으면 엄격 모드도 적용되지 않는다. 판정 범위는 분류기가 정한다(`BashValidation` 의 `commandHeadTokens` · `runsScriptFile`, 07-tools 참고) — `env` · `xargs` · `Start-Process` · `cross-env` 같은 감싸기와 `npx` · `pnpm exec` · `uv run` 같은 실행기 하위 명령을 지나도 묻고, `npm run` · `make` · `deno task` 처럼 빌드 도구가 이름으로 돌리는 스크립트 · `node --test` · `python -m` 의 알려진 도구 모듈은 묻지 않는다. 7차(독립 검토 r6)에서 분류기 쪽이 바뀐 것 — 래퍼 본문 판정이 글자 예산(`ClassifyScope`)을 넘는 중첩은 읽지 않고 critical · `unknown`("Command is too complex to classify")이라 `confirmCritical` 이 켜진 곳에서 묻고, 단어 머리의 `#` 주석 · `$'…'` · 닫히지 않은 따옴표는 조각을 버리지 않고 과대 근사로 읽으며(주석 속 아포스트로피로 판정을 빠져나가지 못한다), `git -c core.pager=…` · `GIT_PAGER=…` · `git config <key> <값>` 처럼 git 이 실행할 값을 주는 형태는 무해한 값(빈 값 · `cat` · `true` · `less -R` 같은 글자 플래그만 붙은 `less` …)이면 통과하고 그 밖은 critical 이 아니라 `opaqueEffects` 라 위와 같이(`dangerFullAccess` 는 묻지 않고 `readOnly` 는 거부) 처리한다. 이 경우 묻는 사유는 공통 opaque 문구 대신 `GIT_COMMAND_OPTION_REASON`("git 이 명령으로 실행하는 설정값 · `GIT_*` 변수라 작업공간 경계에 대해 확인할 수 없다")이고, `core.hooksPath` 는 계속 묻는다(8차 J-M). 분류기는 PowerShell 블록 주석 `<# … #>` 도 건너뛰어 그 뒤 위험 명령을 놓치지 않는다. 상세는 07-tools. 이 설정 자체를 저장소가 끄지 못하는 것은 작업공간 가드(04-config `rejectsWorkspaceSetting`)와 로더의 `guardedFlag` 가 지킨다). `careful` 토글은 RUN 모드에서도 write/network까지 계속 게이팅한다(execute+careful은 이 이전 단계 ⑦에서 이미 처리됨) → ⑪ 그 외 기본값은 write/execute/network 모두 ask. `isSensitiveWriteTarget`은 `write_file`/`edit_file`의 `path`뿐 아니라 `patch_file`의 unified diff에서 `+++ b/...` 라인을 파싱해 패치 대상 파일들도 함께 검사한다(`.git/`는 매치하지만 `.github/`는 제외, `.env*`는 매치하지만 `.env.example`/`.env.sample`은 제외, `id_rsa` 등의 키 파일이나 `.pem`/`.key`/`.p12`/`.pfx` 확장자도 포함). MULTI-EDIT 모드에서 orchestrator가 직접 실행 가능한 git 서브커맨드는 `ORCHESTRATOR_GIT_SUBCOMMANDS`(init/status/log/rev-parse/diff/show/ls-files/describe)로 고정되어 있고, `isOrchestratorAllowedGit`이 셸 체이닝(`;`,`&`,`|`)을 거부해 명령 주입을 막는다. `evaluateFreeze`는 symlink를 통한 우회까지는 막지 못한다고 주석에 명시되어 있다(realpath 검증은 baseTools.ts의 워크스페이스 경계 체크가 담당).

### `src/engine/permissions/SensitivePath.ts` (Plan 168)

**역할**: 민감 경로 판정의 단일 출처. `PermissionPolicy.isSensitiveWriteTarget` 이 쓰던 세 정규식(`.git/`(`.github/` 제외), `.env*`(`.env.example` · `.env.sample` 제외), 키 파일 · `.pem` · `.key` · `.p12` · `.pfx`)을 그대로 옮겼다.

- `isSensitiveRelativePath(rel: string, options: SensitivePathOptions = {}): boolean`(`SensitivePathOptions = { caseInsensitive?: boolean }`) — `rel` 은 작업공간 기준 `/` 구분 상대 경로. `PermissionPolicy` 는 종전과 같은 결과를 위해 `caseInsensitive: false` 로 부르고(판정 불변), 컨텍스트 저장소의 원장 저장본(`LedgerRedaction.storedRepresentation`)은 win32 에서 `true` 로 부른다 — 대소문자를 무시하는 파일시스템에서 `.ENV` 를 읽은 도구 출력도 원문 대신 placeholder 로 저장한다. 규칙 판은 `SENSITIVE_PATH_RULES_VERSION = "sensitive-path/1"`(원장 행의 `redaction_rules` 에 남는다). Plan 169 의 도구 출력 게이트가 같은 함수를 확장점으로 쓴다. Plan 168 리뷰 수정(2026-10-23)으로 `PermissionPolicy.writeTargetsOf(input)`(쓰기 대상 추출 — `path` · `from` · `to` · `paths` · patch 의 `+++ b/…` 머리)를 export 했다 — `isSensitiveWriteTarget` 의 판정은 그대로이고, 원장이 민감 경로에 쓰는 호출의 인자를 저장하지 않을 때 같은 대상 추출을 쓴다. 원장은 이 판정을 macOS 에서도 대소문자 무시로 부른다.

### `src/engine/permissions/PermissionPrompter.ts`

**역할**: 사용자에게 권한 승인을 요청하는 인터페이스와, 테스트/자동화용 자동 응답 구현체.

**주요 export**:
- `interface PermissionPromptRequest { requestId, tool, input, decision: PermissionDecision }`
- `interface PermissionPrompter { requestPermission(request): Promise<{approved: boolean; reason: string}> }`
- `class AutoPermissionPrompter implements PermissionPrompter`
  - `constructor(private approve: boolean, private approveCritical = false)`
  - `requestPermission(request)` — `approve`가 true이고 critical 액션인데 `approveCritical`이 false면 거부; 그 외에는 `approve` 값 그대로 승인/거부.
  - **거부는 언제나 사유를 싣는다 (QA v56).** `ToolExecutor`가 `message: answer.reason`으로 이 문자열을 도구 실패 메시지에 그대로 넣으므로, 이것이 모델에게 가는 전부다. 종전에는 critical 거부만 분류기 사유를 버리고 `"Critical action requires explicit user approval."`만 돌려줬고, 그 조합이 실제로 일어나는 자리가 **`--yes`로 띄운 무인 CLI 실행**이다(`CliHarness.ts`의 `autoApprove: this.options.yes` → `AutoPermissionPrompter(true)`). 승인할 사람이 없는 그 실행에서 모델은 무엇이 왜 막혔는지 듣지 못해 같은 명령을 다시 쐈고, 그 문구에 걸리는 복구 안내(`buildRecoverableToolFailureHint`의 `outside the workspace` 분기)도 발화하지 못했다. 이제 `decision.reason`을 덧붙인다 — **승인 정책은 불변**이고(critical은 계속 거부) 말만 더 한다. `test/qa56-outside-workspace-guidance.test.ts`가 고정한다.

**(35회차 QA BUG-003)** 승인 사유·도구 오류는 `localizeRuntimeMessage`(`src/i18n/runtimeMessages.ts`)를 지나 화면에 닿는다. 통로는 이미 배선돼 있었고 **사전에 규칙이 없어서** 영어가 샜다 — `path must stay inside the workspace`, `waiting Ns for your approval of X`, `Denied by user.` 넷을 채웠다. 사전은 여전히 문자열마다 손으로 채우는 구조라, 엔진에 새 오류 문구가 생기면 또 샌다(게이트 없음).

**로직 설명**: 실제 VS Code UI 프롬프트는 이 인터페이스의 다른 구현체(UI 레이어)가 담당하며, 이 파일 자체는 인터페이스 계약과 non-interactive/테스트 상황을 위한 단순 자동 응답기만 제공한다.

### `src/engine/permissions/CriticalActionClassifier.ts`

**역할**: bash 커맨드를 위험도(lane/critical)로 분류하는 얇은 재노출(re-export) 래퍼.

**주요 export**:
- `type BashValidationLane`(재노출, 원본은 `../tools/impls/Bash/BashValidation.js`)
- `interface CriticalAction { critical: boolean; lane: BashValidationLane; reason: string }`
- `classifyCommand(command: string, workspaceRoot?: string): CriticalAction` — `classifyBashCommand(command, {workspaceRoot})`를 그대로 호출.

**로직 설명**: 실제 분류 로직은 `tools/impls/Bash/BashValidation.ts`에 있고, 이 파일은 permissions 계층에서 이름만 다르게 노출하는 단순 wrapper다.

### `src/engine/permissions/TrustStore.ts`

**역할**: 사용자가 "이 도구/커맨드는 앞으로 자동 승인"이라고 기억시킨 규칙을 파일에 영속화하고 조회하는 저장소.

**주요 export**:
- `interface TrustRule extends PermissionScope { id, createdAt, workspaceRoot, expiresAt? }`
- `class TrustStore`
  - `constructor(private filePath = defaultTrustPath())`
  - `list(): Promise<TrustRule[]>` — 파일이 없으면 빈 배열, 있으면 JSON 파싱(파싱 실패 시 throw).
  - `remember(scope: PermissionScope, workspaceRoot: string, ttlMs?: number): Promise<TrustRule>` — bash 도구는 critical 커맨드로 분류되면 신뢰 등록 자체를 거부. 파일 락 하에 만료된 규칙을 정리하며 새 규칙을 추가.
  - `isTrusted(scope: PermissionScope, workspaceRoot: string): Promise<boolean>` — 락 하에 만료되지 않은 규칙 중 매치되는 것이 있는지 확인.

**로직 설명**: 저장 위치는 `defaultTrustPath()`가 결정한다 — 언제나 `userDataRoot()/trust.json`(`CONNECT_CODE_DATA_DIR` 가 없으면 `~/.connect-code/trust.json`). 1.8.0 S3a 전에는 cwd 의 `.connect-code/trust.json` 이 있으면 그것을 먼저 골라, 저장소에 커밋된 신뢰 규칙이 읽혔다(F3). 쓰기/읽기는 `withFileLock`으로 파일 락을 잡고, 락 파일 자체를 만들 때 권한 오류(`isPermissionError`)가 나면(primary 위치가 읽기 전용일 때) 휘발성 폴더(`volatileFallbackOrThrow` — 작업공간 · cwd 아님, 1.8.0 S3a)로 전환해 재시도하는 `lockedMutate` 헬퍼를 `remember`가 공유한다(주석 M-02). `isTrusted`는 락 획득이 권한 오류로 실패하면 fail-closed 원칙에 따라 락 없이 읽기만 시도한다(동시 쓰기와 경합해도 최악의 경우 "거부"만 발생하고 잘못된 승인은 나지 않음). `remember`는 bash 신뢰 등록 시 `classifyBashCommand`로 재검증해 critical 커맨드의 신뢰 등록 자체를 차단한다. 매치 로직(`matches`, 비export)은 workspaceRoot·tool·workspaceOnly가 모두 같아야 하고, bash는 command prefix가 정확히 일치하거나 그 뒤에 공백이 오는 접두사 매치, 그 외 도구는 정규화된 path prefix가 일치하거나 하위 디렉터리인지로 판정한다. 비교 대상은 명령의 앞 두 단어뿐이라, `ToolExecutor`는 `runScopeFor`가 범위를 주지 않는 bash 명령(`;` · `&` · `|` · `<` · `>` · 백틱 · `(` · 줄바꿈 포함)에는 `isTrusted`를 부르지 않고 묻는다. 규칙 파일 형식은 그대로다. 락이 60초(`STALE_LOCK_MS`) 이상 오래되고 소유 PID가 죽어있으면(`processIsAlive`) 강제로 깨뜨리는 로직도 있다.

### `src/engine/permissions/NonInteractiveEnvironment.ts`

**역할**: 현재 프로세스가 사람에게 권한 프롬프트를 띄울 수 있는 대화형 환경인지 감지.

**주요 export**:
- `interface NonInteractiveEnvironment { interactive: boolean; signals: string[] }`
- `detectNonInteractiveEnvironment(options?: { env?, stdinIsTTY?, json?, backgroundWorker? }): NonInteractiveEnvironment` — CI 환경변수, stdin이 TTY가 아님, JSON 출력 모드, 백그라운드 워커(`CONNECT_BACKGROUND_WORKER=1`) 네 가지 신호를 검사해 하나라도 있으면 `interactive:false`.

**로직 설명**: 각 신호를 개별적으로 `signals` 배열에 누적하고 `interactive = signals.length === 0`으로 계산하는 단순 감지 함수다. 호스트(VSIX/CLI)는 이 결과와 `permissions.nonInteractive.defaultAction`(deny/auto/fail-fast)을 조합해, 사람이 답할 수 없는 권한 질문의 기본 동작을 결정한다.

#### Python 설치 판정 (2026-11-04 QA BUG-005)

`classifyCommand` 는 명령에 설치 도구 이름이 있을 때(`mentionsPythonInstaller`)만 `activeVirtualEnvInWorkspace`(VIRTUAL_ENV 가 작업 폴더 안이고 그 실행 파일 폴더가 PATH 맨 앞), `workspaceVenv`(루트의 `.venv` 가 있고 `VIRTUAL_ENV` · `CONDA_PREFIX` 가 비었거나 작업 폴더 안 — `uv` 가 찾는 순서), `isWorkspaceVenvActivation`(활성화 스크립트와 옆의 `pyvenv.cfg` 가 실제 있는가), `pathStaysInWorkspaceOnDisk`(글자로 안인 경로가 디스크에서도 안인가)를 구해 `classifyBashCommand` 에 넘긴다. 판정은 `BashValidation.pythonInstallOutsideWorkspace` 가 한다: `commandSegmentSequences` 로 셸 문법마다 조각 순서를 그대로 읽어(`&&` 사슬과 `deactivate` 는 순서가 뜻이다), 머리 토큰으로 pip · `python -m pip`(`-Im` 꼴 포함) · `py -m pip` · pipx · conda · mamba · `uv pip` · `uv tool` · `easy_install` · `setup.py install` · `ensurepip` · `python -c` 의 고정 문자열을 찾는다. 작업 폴더 안의 실행 파일 · `--target` 류면 넘어가고, activate 는 `&&` 로 이어지고 스크립트가 실제 있을 때만, POSIX `bin/activate` 는 `source` · `.` 로 불렀을 때만 인정한다. 서브셸 · `||` · `|` 뒤의 활성화와 `deactivate` 뒤는 무효다. `PIP_TARGET` · `PIP_PREFIX` · `PIP_USER` · `PIP_ROOT` 가 명령에 있으면 묻는다. `$( )` · 백틱 · `iex` 본문은 재귀로 읽는다. `… | iex` 는 앞 조각의 따옴표 본문이 대상이다. 깊이 상한 `MAX_WRAPPER_DEPTH` 를 넘은 본문에 설치 도구 이름이 있으면 묻는다. 치환을 찾기 전에 `blankLiteralShellText` 가 큰따옴표 밖의 작은따옴표 본문과 이스케이프된 글자를 지운다. `\`+줄바꿈 · 백틱+줄바꿈은 접은 글과 접지 않은 글을 둘 다 읽는다. `classifyCommand` 의 안 · 밖 판정(`isInsideWorkspace`)은 `realLocation` 으로 정션 · 심볼릭 링크를 푼 위치끼리 비교하고, 없는 꼬리는 있는 데까지 풀어 붙인다. 나머지는 `critical` · `outside_workspace` 이고 사유에 패키지와 위치를 적는다. RUN 은 승인, 비대화형은 거부, dangerFullAccess 도 critical 로 묻고, AUTO 는 판정 메타데이터만 달라지고 그대로 통과한다.

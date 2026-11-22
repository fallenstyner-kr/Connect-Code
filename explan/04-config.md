# 설정 (Config)

`src/config/`는 설정 타입·정규화(`schema.ts`), 실제 로딩(`Settings.ts`), 백업/복원(`SettingsPortability.ts`), API 키 보관(`SecretStore.ts`/`VsCodeSecretStore.ts`)을 담당한다. 제품 설정 기본값의 단일 출처는 `package.json` contributes와 생성 레지스트리다. `InstallationDefaults.ts`가 새 설치 프리셋 101개를 호스트용 `Settings.loadInstallation`에 공급하며, 내부 라이브러리 factory·레거시 로더의 기본값 계약은 보존한다.

### `src/config/InstallationDefaults.ts`

- `INSTALLATION_DEFAULT_KEYS`: 새 설치에 적용할 키 목록이다. 값은 복제하지 않고 생성 레지스트리에서 찾는다.
- `installationDefault`: 기본값을 독립 복제해 반환한다. 호출자가 배열·객체를 변경해도 레지스트리를 바꾸지 않는다.
- `installationSettings`: 선택된 99개 키(2026-10-29 — 개인 경로 둘을 목록에서 뺐다)의 flat 객체를 독립 복제해 제공한다. 정규화와 초→ms/Anthropic 필드 변환은 기존 `Settings.load`를 재사용한다.
- `withInstallationDefaults`: 저장값이 `undefined`일 때만 기본값을 공급한다. false·0·빈 배열·generation/출력/brainPath/plan 등 레거시 별칭을 보존한다. 저장된 레거시 활성 프로필만 있으면 기존 카탈로그에서 그 연결을 보존한다. `isExplicit`/VS Code `inspect` 메타데이터를 전달해 기본 창 크기를 사용자 명시값으로 오인하지 않는다.
- `Settings.loadInstallation`은 이 공급자로 기존 로더를 호출한다. Desktop의 agent/service/router/프로필 경로, VS Code Sidebar와 설정 단축 창, CLI 기본/파일 로딩에 사용한다. CLI는 파일·환경변수·명시 플래그의 우선순위를 유지한다. CLI 스킬 경로 환경변수의 빈 문자열은 명시적인 빈 목록이고, 저장된 활성 프로필은 목록 첫 항목으로 바꾸지 않는다.
- 로그 계약: 이 어댑터와 설정 조립은 I/O·영속 로그를 추가하지 않는다. 프로필의 키 참조 이름만 기본값에 들어가며 실제 인증키는 별도 SecretStore에 남는다.
- VS Code SDK가 기본 프로필 배열을 이미 합쳐 반환해도 저장된 활성 레거시 프로필을 유지한다. 프로필 목록을 명시적으로 저장해 제거한 연결은 복원하지 않는다. `isUserOwnedProfileId`는 새 manifest 목록과 실제 사용자 소유 연결을 기준으로 작업공간의 연결 변경을 제한하며, 프로필·모델 선택 화면도 같은 가드를 사용한다.
- `EnvSecretStore(profiles)`는 CLI/VS2022의 전역 키를 프리셋의 참조와 동일한 엔진·주소에 한해 연결한다. 같은 참조가 다른 주소에 공유되면 연결하지 않는다. 모델·표시 이름 변경과 주소 끝 슬래시는 허용하고, 명시 저장 키가 우선한다. 생성자는 키를 읽거나 영속화하지 않으며 세 CLI 실행 경로와 초기 연결 검사에 현재 프로필을 전달한다. `test/installation-default-auth.test.ts`가 더미 키로 정상 연결·모델 변경·다른 수신자 거절·명시 키 우선을 검증한다.
- `Settings.load`의 Anthropic prompt cache는 레거시 부모 키가 불리언일 때만 사용한다. VS Code가 자식 키들로 만든 그룹 객체를 반환하면 `anthropic.promptCache.enabled`를 읽고, 잘못된 형식은 기존 기본값 true로 정규화한다. 실제 VSIX 설치 시험에서 발견한 객체가 false를 덮는 결함을 수정했고, 레거시 false·현행 true/false·그룹 객체·잘못된 자식 형식을 회귀 검증한다.
- CLI 호스트 종료 코드 시험 `qa1022-cli-exit-code-host.test.ts`는 임시 설정 파일로 계획 연속 일시정지 한도 2·분해 확인 꺼짐·자동 결정·자동 계속 꺼짐·외부 통합과 실제 스킬/Brain 접근 꺼짐을 명시한다. 높은 설치 프리셋의 재시도 횟수와 종료 코드 계약을 분리하고, 시간 초과는 별도 오류로 보고한다. JSON 호스트는 실제 호스트처럼 제어 stdin pipe를 마지막 실패 이벤트까지 유지하며, 자식의 exit 대신 close를 기다려 stdout을 끝까지 모은다.
- 시험: `test/installation-defaults.test.ts`는 101개 manifest↔프리셋 비교, 명시 스냅숏↔무설정 호스트/CLI 비교, false/0/빈 목록 우선, 레거시 연결/별칭, CLI 덮어쓰기, 객체 독립성, 명시 창 크기 메타데이터와 사용자 활성 프로필을 검증한다. 저장소 동시 쓰기 시험은 provider 요청 시점을 기준으로 잠금을 잡아 초기 journal 유무와 분리한다. Desktop fixture는 켜진 SQLite를 삭제 전에 닫고 runtime mock에서 context-store export를 보존한다.

### 2026-10-29 설치 기본값 · 키 폴백 · 작업공간 가드

- **설치 기본값 99개.** `secondBrain.path` · `skills.paths` 는 `INSTALLATION_DEFAULT_KEYS` 밖이다 — 목록에 남기면 비어 있는 기본값이 1.6.50 의 '설정 안 됨'(레거시 별칭 `brainPath` 가 이어받음)과 갈린다. `integrations.mcp.servers` 는 목록에 남고 개인 항목만 빠졌다. UCO 4키는 true/`auto`, `skills.ponytail.mode` 는 `ultra`. 라이브러리 기본값(`createDefaultSettings` · `Settings.load` 누락값)은 바꾸지 않았다.
- **`legacySecretRefFor(ref, profiles)`**(`SecretStore.ts`): 새 프리셋 참조에 값이 없을 때만 옛 엔진별 기본 참조를 한 번 더 본다. 그 참조를 쓰는 프로필이 하나 이상 있고 **모두** 프리셋과 같은 엔진 · 주소(끝 슬래시 무시)일 때만 대응을 돌려준다. 옮겨 쓰지 않는다. `VsCodeSecretStore` · `EnvSecretStore` 가 쓴다.
- **`EnvSecretStore`의 전역 키 수신자 제한**: 프리셋 참조뿐 아니라 옛 기본 참조(`connectCode.openaiCompatApiKey` · `connectCode.anthropicApiKey`)에도 건다 — 그 참조를 쓰는 프로필이 모두 한 수신자일 때만 `CONNECT_CODE_API_KEY` 를 연결한다. 거절하면 참조마다 프로세스당 한 번 진단(서로 다른 수신자 수)을 낸다. 호환 깨짐: CLI `--config` 에 `apiKeyRef` 없는 같은 엔진 프로필이 둘 이상이고 주소가 다르면 전역 키를 받지 못한다 — 프로필마다 `apiKeyRef` 를 단다.
- **작업공간 가드 판정**(`schema.ts`): `rejectsWorkspaceSetting` 이 데스크톱 읽기 경로와 VS Code(`guardWorkspaceEscalation`)의 단일 판정이다. `isWorkspaceForbiddenSetting`(값과 무관하게 버리는 키 — 사용자 전용 목록 + `workspaceForbidden`), `isWorkspaceGuardedSetting`, `isWorkspaceRelativePathKey`(`workspaceRelativePath` — 지금은 `memory.longTerm.path` 하나). 레거시 경로 별칭 `secondBrainRepo` 는 `WORKSPACE_USER_ONLY_LEGACY_PATH_KEYS`, 레거시 연결 `engine` · `endpoint` · `model` 은 `WORKSPACE_USER_ONLY_CONNECTION_KEYS` 로 막는다. 링크 탈출은 루트를 아는 호스트가 `workspacePathContainment.workspaceValueEscapesByLink` 로 본다. 무시한 키 **이름**은 `onIgnored` 로 진단한다.
- **`resolveConfigWriteScope(inspection, write?)`**(`src/ui/ConfigWriteScope.ts`): `isWorkspaceForbiddenSetting` 키는 언제나 `global`. 그 밖은 Plan 128 규칙(효력이 있는 가장 높은 층, 없으면 사용자). 방향 가드 · 작업공간 경로 키의 값이 그 층에서 버려질 것이면(`workspaceWriteIgnored`) `VsCodeConfigWriter` 가 쓰지 않고 `workspacePinnedNotice`(키 이름만)를 보인다.
- 무시되는 키 전체 표는 [Plan 180 §2026-10-29](../Plan/180-installation-defaults-from-settings-snapshot.md) 와 `source-revision.md` 의 2026-10-29 항목. 시험 `test/qa1028-defaults-guards-keys.test.ts` 가 가드 목록을 고정한다.

### `src/config/schema.ts`

> 아래는 레거시 카탈로그 `DEFAULT_PROFILES`의 배경이다. 새 설치는 Plan180의 `Settings.loadInstallation`이 manifest의 지정 프로필 목록을 사용한다. 기존에 저장한 프로필·활성 연결은 유지한다.
>
> Plan 37 (2026-08-02) correction: new-install `DEFAULT_PROFILES` contains
> only `default-openai-compatible` and `default-anthropic`. The retired
> Huihui Qwen3.6 default profile is not shown in provider selection. This is
> not a destructive migration: an explicitly saved user profile remains valid
> and is preserved by `normalizeProfiles()`.
>
> 2026-08-24: `default-connect-api`(사내 게이트웨이)가 **목록 맨 끝에** 추가됐다. 순서가 계약이다 —
> `DEFAULT_PROFILES[0]`이 `normalizeActiveProfileId`/`activeProfile`의 폴백이므로 앞으로 옮기면
> 활성 프로필을 고르지 못한 설치가 그 endpoint로 조용히 옮겨 간다. `activeProfileId` 기본값은
> 그대로 `default-openai-compatible`이다. `model`은 비어 있고(endpoint가 무엇을 서비스하는지
> 모르는 상태에서 이름을 추측하면 "…이(가) 없어 …로 바꿨습니다" 배너를 재생산한다) 전용
> `apiKeyRef`를 갖는다(공용 ref를 쓰면 사내 키가 로컬 프로필 사용 시 `127.0.0.1`로 전송된다).
> `test/schema.test.ts`가 이 넷을 못 박는다.

**역할**: `ConnectSettings`와 그 산하 40여 개 인터페이스, 기본 프로필, 정규화(normalize) 함수, `createDefaultSettings`/`migrateLegacySettings`를 정의하는 설정 스키마의 시작점. 다른 모든 설정 관련 코드(Settings.ts, package.json의 `contributes.configuration`, 각 엔진 모듈)가 이 파일의 타입을 참조한다.

**주요 export**:

*상수/타입 별칭*
- `CONFIG_NAMESPACE = "connectCode"` — VS Code 설정 네임스페이스.
- `ENGINES = ["openai-compat", "anthropic"]`, `type EngineId` — 지원 provider 엔진.
- `type OperationMode = "plan" | "edit" | "multi-edit" | "run"`
- `type LanguageSetting`, `type OutputLanguageSetting = "auto" | "ko" | "en"`
- `type PermissionMode = "readOnly" | "workspaceWrite" | "dangerFullAccess"`
- `type ShellOs = "windows" | "mac" | "linux"` — bash 도구가 사용할 셸/커맨드셋을 결정.
- `normalizeShellOs(value: unknown): ShellOs` — 유효하지 않으면 `"windows"`로 폴백.
- `DEFAULT_PROFILES: ServerProfile[]` — 기본 3개 프로필(로컬 Huihui Qwen3.6, openai-compat 기본값, anthropic 기본값).
- `ANTHROPIC_PROMPT_CACHE_TTLS` — 허용된 prompt-cache TTL 목록(`"5m"`~`"6h"`).

*Provider/Profile*
- `interface ServerProfile { id, label, engine, baseUrl, model, apiKeyRef?, contextTokens?, contextTokensByModel? }` — 프로필 하나(엔드포인트+모델). `contextTokens`(Plan 67)는 이 프로필 모델의 컨텍스트창 크기, `contextTokensByModel`(Plan 120)은 모델명별 override 맵.
- `interface ProviderSelection { profiles, activeProfileId }`

*런타임/실행*
- `interface RuntimeSettings { maxIterations, autoContinueUntilComplete, maxAutoContinues, stallWarnMs?, streamIdleTimeoutMs?, firstTokenTimeoutMs?, maxFileReadsPerRun?, maxBashCallsPerRun?, maxShellCallsPerRun?, maxWriteFileCallsPerRun?, maxEditFileCallsPerRun?, maxPatchFileCallsPerRun?, maxGlobCallsPerRun?, maxGrepCallsPerRun?, maxBrainQueryCallsPerRun?, maxBrainReadCallsPerRun?, maxBrainWriteCallsPerRun?, maxToolCallsPerRunDefault?, providerLaneLocalSerialization?, iterationDelayMs? }` — 실행 루프 상한과 스톨/타임아웃. `max*CallsPerRun` 11개(1.6.16)는 `ConversationRuntime`의 이름 단위 호출 캡(`TOOL_CALL_LIMITS`)을 도구별로 연다 — 예전에는 `maxFileReadsPerRun`(read_file) 하나만 설정 가능해서 bash가 한도에 걸리면 사용자가 손댈 방법이 없었다. `maxToolCallsPerRunDefault`는 표에 없는 도구(MCP·커스텀)의 폴백이다. `firstTokenTimeoutMs`(Plan 113/119)는 첫 스트림 이벤트 이전 전용 데드라인으로, 설정 시 그 자체가 소유 데드라인이 되어 더 이상 `idleAbortMs`로 확장되지 않는다. `iterationDelayMs`(Plan 132)는 한 `run()` 안에서 **연속되는 primary iteration 사이**의 고정 대기다 — 전역 요청 제한이 아니다(§1.4).
- `DEFAULT_RUNTIME_ITERATION_DELAY_MS = 1000` / `MAX_RUNTIME_ITERATION_DELAY_MS = 10000` (Plan 132) — iteration 딜레이 경계의 **단일 출처**. `Settings.load`(VSIX), `CliSettings`(CLI env), `SubagentRunner`(child env), `ConversationRuntime`(partial runtime object fallback)가 모두 이 상수를 재사용한다. 리터럴을 복제하면 "설정은 1000이라는데 런타임은 다른 값을 기다리는" drift가 생기기 때문이다. `package.json`은 TS 상수를 import할 수 없으므로 `test/schema.test.ts`가 manifest의 default/min/max를 이 상수에 고정한다. 상한 10000의 근거는 sub-agent가 30 iteration을 30분 worker deadline 안에서 도는 것이다 — 29회 × 10초 = 290초로 예산의 일부만 쓴다(초안의 60초였다면 29분을 대기로 소모).
- `interface CompletionVerificationSettings { enabled, command?, scope: "full"|"touched", mode: "absolute"|"no-regression", maxVerificationRetries, timeoutMs }`
- `interface AmbiguityGateSettings { enabled, threshold, maxRounds, scope: "plan"|"goal"|"both", skipOnNonInteractive, autonomousInterview, inferOnTimeout, autonomousMaxRounds }` — Plan 81/99/112/114의 모호성 확인 게이트. `inferOnTimeout`(Plan 112 F-3)은 응답 없이 타임아웃되면 모델이 스스로 가장 합리적인 답을 추정하고 계속 진행하게 한다.
- `interface ToolFeatureSettings { lsp, astGrep, glob, shell, bash, watchdogTimeoutMs }` — 도구별 기능 토글/제한. `watchdogTimeoutMs`(Plan 108 T-3)는 모든 도구의 `execute()` 호출을 감싸는 워치독 상한(서브에이전트 계열 도구는 예외).
- `interface ContextWindowSettings { maxTokens, warnThresholdRatio, autoCompact, autoCompactOnOverflow, compactAtTokens?, compaction, serverProbe?, preSendGate?, maxTokensExplicit? }` — `preSendGate`(Plan 167 F-03, 설정 키 `contextWindow.preSendGate`, 없으면 `enforce`)는 송신 전 예산 게이트가 창을 넘는 요청을 막을지(`enforce`) 경고만 하고 보낼지(`warn`)다. `serverProbe`(Plan 167 F-05, 설정 키 `contextWindow.serverProbe`, 없으면 켬)는 설정된 openai-compat 서버에 창 크기 · 토큰 계수 능력을 묻는지다. `maxTokensExplicit` 는 **설정 키가 아니라 파생 값**이다 — 사용자가 `contextWindow.maxTokens` 를 직접 정했는지를 각 호스트가 출처에서 채우며(아래 "Plan 167" 절), 저장하지 않는다. 직접 정한 값이면 `resolveWindow` 가 출처 `configured-ceiling` 의 창을 `known` 으로 보고 서버가 알린 창을 그 값으로 눌러 둔다.
- `interface ContextCompactionSettings { mode: "semantic"|"extractive", targetRatio, summaryMaxTokens, timeoutMs, phaseBoundary?, protectLastMessages? }` — Plan 120의 연속성-캡슐 압축 설정. `protectLastMessages`(Plan 167 F-07, 설정 키 `contextWindow.compaction.protectLastMessages`)는 압축 꼬리가 토큰 예산과 별도로 지키는 최근 메시지 수의 하한이다. 범위 상수 `PROTECT_LAST_MESSAGES_MIN`(0) · `_MAX`(16) · `_DEFAULT`(4)를 `schema.ts` 가 내보내고 네 계층(매니페스트 · VS Code 로더 `Settings.load` · CLI · 압축기)이 같은 값을 쓴다.
- `interface RetrySettings { maxAttempts, baseDelayMs, enabledForTools, enabledForLLM }`
- `interface OutputVisibilitySettings { showStatus, showToolOutput, hideNonEssentialTasks, hideNonEssentialMessages, showHiddenSummary }`
- `interface AnthropicSettings { promptCache, promptCacheTtl, promptCacheStatsEnabled }`

*Goal / Plan / Session*
- `interface GoalSettings { enabled, maxIterations, maxAutoContinues, tokenBudget, verifierCommand, verifierTimeoutMs, autoCompleteWithoutVerifier, requireVerifierForComplete, requireUserReviewOnNoVerifier, autoResumeOnStartup, maxConsecutiveFailures, maxVerifierFailures, maxVerifierOutputBytes, decisionScoreThreshold }` — `/goal` 자율 루프 설정. `tokenBudget` 은 누적 입력+출력 토큰 예산이며 **`0` = 무제한**이다(아래 "Goal/Plan 토큰 예산").
- `interface PlanExecuteSettings { enabled, defaultMode, maxPhases, phaseMaxIterations, planTokenBudget, maxConsecutivePhasePauses, confirmDecomposition, requireUserReviewBeforeNextPhase, decisionPolicy, decisionScoreThreshold, inheritGoalDefaults, autoCompleteWithoutVerifier, phaseModel?, llmDecomposition, forceToolChoice, noToolRetryAttempts, salvageDecomposition, decomposeMaxIterations, graphBackend, graphCheckpointPath?, graphTraceEvents, autoResumeOnStartup }` — `/plan-execute` 설정. `planTokenBudget` 도 `0` = 무제한이다(아래 "Goal/Plan 토큰 예산"). `llmDecomposition`(기본 true)이면 정적 4단계 템플릿 대신 `plan_decompose` 도구 호출로 phase를 생성한다.
- `interface SessionSettings { path?, autoCompact }`

*MCP / 통합 / Second Brain (스키마만 — 상세 로직은 각 담당 문서 참고)*
- `interface McpServerConfig { id, label, transport: "stdio"|"http", command?, args?, url?, enabled, requestTimeoutMs? }`
- `interface IntegrationSettings { mcp, plugins, webSearch, calendar }`
- `interface BrainEmbeddingSettings { enabled, mode: "local"|"remote", dim, model?, endpoint?, apiKeyRef? }`
- `interface SecondBrainSettings { enabled, path?, captureTaskData, maxCaptureChars, contextInjectEnabled, embedding?, autoIndexUsedFiles, format: "okf", retrieval, compile?, obsidian }`
- `interface BrainRetrievalSettings { mode: "vectorless"|"vector"|"hybrid", injectFloor, maxNotes }`
- `interface BrainCompileSettings { enabled, extractEntities, detectContradictions, model? }`
- `interface BrainObsidianSettings { emitWikilinks, writeObsidianConfig }`
- `interface SmartRouterSettings { enabled, candidateProfileIds }`

*선택 기능/도구/훅/스킬/에이전트*
- `interface OptionalFeatureSettings { grpc, otel, oauth, voice, vimMode, imagePaste, telegram, agentUniversity, termux, firecrawl, pythonRepl?, advisor?, notifications? }` — grpc/otel/oauth/telegram 등 부가 기능 on/off 토글 모음.
- `interface ToolOutputTruncatorSettings { enabled, maxOutputChars, protectedTools }`
- `interface ContextInjectionSettings { enabled, maxCharsPerFile, maxTotalChars, injectReadme, injectAgentsMd }`
- `interface ClaudeCompatSettings { enabled, loadAgents, loadCommands, loadSkills, loadMcp, agentsPath?, commandsPath?, skillsPath? }`
- `interface CompatibilitySettings { claudeCompat }`
- `type ThinkModeStrategy = "always" | "auto"` — (Plan 130) 저장값은 `"always"`(UI "ON")/`"auto"`(UI "AUTO", 기본). UI의 "on" 표기와 혼동을 피하려고 `"always"`로 저장.
- `interface ThinkModeSettings { enabled, strategy: ThinkModeStrategy, alwaysBudget, highBudget, mediumBudget, minimalBudget }` — (105회차) 화면의 다섯 단계(Off/Auto/xHigh/Middle/Low)가 `enabled`+`strategy` 두 필드에 저장되고, 예산 넷이 단계에 1:1 로 대응한다(auto·always→`alwaysBudget`, xhigh→`highBudget`, mid→`mediumBudget`, low→`minimalBudget`). `alwaysBudget` 은 이름과 달리 **기본값 `auto` 도 쓴다**. Plan 130 의 `defaultBudget`·`patterns.*` 넷은 105회차에 삭제 — `auto` 의 뜻이 바뀌며 읽는 코드가 사라졌는데 설정만 화면에 남아 있었다(AGENTS §8.3.3).
- `interface SessionRecoverySettings { todoContinuation, emptyResponseRecovery, incompleteResponseRecovery }` — 셋 중 `incompleteResponseRecovery`(Plan 100 F-3)만 기본 true.
- `interface HookSettings { enabled, disabled, timeoutMs, contextInjection, toolOutputTruncator, sessionRecovery, thinkMode }`
- `interface SkillSettings { paths, gstack: { deployEnabled, upgradeEnabled, managedDependency, browseCommand }, embeddedMcp: { enabled } }`
- `interface AgentSettings { catalog: { enabled, disabledAgentIds, overrides: Record<string, {preferredModel?}> } }`
- `interface BackgroundTaskSettings { staleTimeoutMs, defaultConcurrency }`

*병렬 에이전트 / 멀티에딧 / Plan First / undo / run*
- `interface ParallelAgentsSettings { allowNonGit, workerStartTimeoutMs, heartbeatIntervalMs, heartbeatTimeoutMs, workerIdleTimeoutMs, workerTimeoutMs, supervisedTotalTimeoutMs, killGraceMs }` — Plan 116 서브에이전트 liveness 데드라인 묶음(상호 cross-clamp됨, 아래 로직 설명 참고).
- `type OrchestrationMode = "supervised" | "parallel"` — 서브에이전트 오케스트레이션 형태(집중형 리뷰 루프 vs 완전 병렬).
- `interface MultiEditSettings { enabled, autoDelegate, maxAgents, defaultAgentCategory, requireNonOverlappingScopes, verifierCommand, maxConsecutiveAgentFailures, orchestrationMode, maxReviewRounds, applyMergeOnAccept }`
- `interface PlanFirstSettings { enabled, requireApproval, planPath, templatePath, guardWriteLight }`
- `interface UndoSettings { enabled, maxCheckpoints, maxFileBytes, maxTotalBytes, includeBashWorkspaceWrites, requireConfirmationForForce, excludeGlobs, bashScanMaxFiles, bashScanMaxMs }`
- `interface RunSettings { autoApprove, confirmCritical, confirmScriptExecution? }` — RUN(자율 코딩) 모드 자동승인 정책(Plan 52). `confirmScriptExecution`(설정 `run.confirmScriptExecution`, 기본 꺼짐)은 엄격 모드다 — 켜면 `confirmCritical` 과 함께 스크립트 파일 실행(`node build.js` 등)도 묻는다(종합 QA 2026-10-17, P2-7).

*최상위 설정과 그 밖의 루트 인터페이스*
- `interface ConnectSettings { profiles, activeProfileId, mode, language, outputLanguage, permissions, generation, requestTimeoutMs, maxContextFiles, runtime, completionVerification, ambiguityGate, contextWindow, retry, outputVisibility, anthropic, goal, plan, sessions, integrations, secondBrain, smartRouter, optional, tools, hooks, skills, agents, backgroundTasks, parallelAgents, multiEdit, planFirst, undo, run, compatibility, logging, memory, warnings }` — **전체 설정의 루트 타입**. `permissions`(`{defaultMode, toolAccess?, nonInteractive?}`)와 `generation`(`{temperature, topP, topK, maxOutputTokens, splitInlineThink?}`)은 별도 인터페이스 없이 인라인으로 정의되어 있다. `splitInlineThink`(Plan 167 F-09)는 타입 `InlineThinkSplitMode = "auto" | "off"` 이고, 로더는 언제나 채우지만 `generation` 을 통째로 만드는 호출부(시험 등)를 깨지 않도록 선택 필드이며 없으면 `auto` 로 읽는다.
- `interface NonInteractiveSettings { defaultAction: "deny"|"auto"|"fail-fast" }` — Plan 52 §3.2, 사람이 응답할 수 없을 때의 기본 동작.
- `interface ToolAccessSettings { disabledTools, protectedTools }`
- `interface LoggingSettings { execution: { enabled, retentionDays, maxEntryBytes } }`
- `interface MemorySettings { enabled, longTerm: { enabled, path }, recall: { autoInjectEnabled, toolEnabled, maxInjectBytes } }` — Plan 115 단기/장기 메모리 기능 게이트.

*정규화·팩토리 함수*
- `normalizeEngine(value): EngineId` — `"anthropic"` 외에는 전부 `"openai-compat"`.
- `clampNumber(value, min, max, fallback): number`
- `normalizeParallelAgentsLiveness(raw): ParallelAgentsSettings` — Plan 116, 서브에이전트 데드라인들을 서로 cross-clamp(아래 로직 설명).
- `normalizeOperationMode`, `normalizePermissionMode`, `normalizeNonInteractiveAction`, `normalizeLanguage`, `normalizeOutputLanguage` — 각각 허용된 리터럴 집합으로 값 검증, 아니면 fallback.
- `normalizeStringArray(value): string[]` — 배열의 문자열 항목만 trim해서 필터링.
- `normalizeAnthropicPromptCacheTtl(value, fallback)`
- `normalizeInlineThinkSplitMode(value: unknown): InlineThinkSplitMode` — `"off"` 만 `"off"`, 나머지(모르는 값 · 없음)는 `"auto"` (Plan 167 F-09).
- `normalizeBaseUrl(value): string` — trailing slash 제거.
- `normalizeProfile(value): ServerProfile | undefined` — id/label/baseUrl/model 필수 검증 후 정규화.
- `normalizeProfiles(value, fallback): ServerProfile[]` — 배열을 순회하며 유효한 프로필만, id 중복은 제거, 결과가 비면 fallback 사용.
- `normalizeActiveProfileId(profiles, activeId): string`
- `activeProfile(settings): ServerProfile` — 활성 프로필을 찾되 엔드포인트가 없으면 usable한 다른 프로필로, 그마저 없으면 `DEFAULT_PROFILES`로 폴백.
- `effectiveContextWindow(settings): ContextWindowSettings` — Plan 67. 활성 프로필의 `contextTokens`가 있으면 그것을 `maxTokens`로 쓰고 `compactAtTokens`도 그 이하로 캡.
- `createDefaultSettings(overrides?): ConnectSettings` — **모든 설정의 기본값을 만드는 팩토리**(아래 로직 설명).
- `migrateLegacySettings(input): { profiles, activeProfileId, warnings }` — 구버전(엔진 하나만 있던 시절) 설정을 `ServerProfile[]`로 마이그레이션하고 경고 메시지를 생성.

**로직 설명**: schema.ts는 대부분 "타입 + 정규화 함수" 모음이지만 몇 곳은 상호 의존적인 검증 로직을 갖는다. `normalizeParallelAgentsLiveness`는 사용자가 일부 필드만 override해도 원래 있었던 "서브에이전트 무한 대기" 버그가 재현되지 않도록 여러 데드라인을 서로 검증한다: `heartbeatTimeoutMs`는 최소 `heartbeatIntervalMs*2`, `workerIdleTimeoutMs`는 (0이 아니면) 최소 `heartbeatTimeoutMs+heartbeatIntervalMs`, `workerTimeoutMs`는 `workerStartTimeoutMs`/`workerIdleTimeoutMs`/`heartbeatTimeoutMs` 중 최댓값 이상, `supervisedTotalTimeoutMs`는 `workerTimeoutMs` 이상이 되도록 각각 `Math.max`로 강제한다. `activeProfile`은 3단계 폴백(정확한 `activeProfileId` 매치 → 사용 가능한 첫 프로필 → `DEFAULT_PROFILES`)으로 항상 유효한 프로필을 반환한다. `createDefaultSettings`는 필드마다 `overrides.field ?? <기본값>` 패턴을 반복하며, 그 기본값 리터럴 자체가 사실상 "설정 기본값 문서" 역할을 겸한다 — 예를 들어 `integrations.mcp`는 playwright/filesystem 서버가 기본 등록되어 있지만 부모 게이트(`integrations.mcp.enabled`)는 false라 기존 설치에 영향이 없고, `undo.excludeGlobs`나 `hooks.thinkMode.patterns`의 기본 키워드도 여기서 정의된다. `migrateLegacySettings`는 `input.engine`이 없으면 즉시 `normalizeProfiles`만 적용하고, 있으면 legacy `endpoint`/`model` 그룹 객체에서 엔진별 키를 찾아 단일 `ServerProfile`을 합성한다. 비-export 헬퍼 `stringValue`/`normalizeContextTokensByModel`/`profileHasEndpoint`/`profileIsUsable`은 각각 문자열 trim, 모델별 컨텍스트 오버라이드 맵 검증, 프로필의 엔드포인트/모델 유효성 판정을 담당한다.

### `src/config/Settings.ts`

**역할**: `SettingsSource`(단일 키 조회 인터페이스)로부터 VS Code/CLI 설정 값을 읽어, `schema.ts`의 정규화 함수들을 통해 완전한 `ConnectSettings` 객체로 조립하는 로더.

**주요 export**:
- `interface SettingsSource { get<T>(key: string): T | undefined; isExplicit?(key: string): boolean }` — 설정 소스 추상화. VS Code `WorkspaceConfiguration`, CLI 설정 파일 등 어떤 구현체든 이 인터페이스만 만족하면 된다.
- `class Settings`
  - `static load(source?: SettingsSource): ConnectSettings` — source가 없으면 `createDefaultSettings()` 그대로 반환. 있으면 각 설정 그룹마다 `source.get(...)`으로 원시값을 읽어 `clampNumber`/`normalizeStringArray` 등으로 정규화한 뒤 `createDefaultSettings({...})`에 넘겨 최종 조립한다.
- (모듈 내부) `function isExplicitSetting(source: SettingsSource, key: string): boolean` — 사용자 · 작업공간이 이 키를 **실제로 정했는가**(Plan 167 F-05). `source.isExplicit` 가 있으면 그것을, 없고 `inspect` 가 있으면 전역 · 작업공간 · 폴더 값 중 하나라도 있는지를, 둘 다 없으면 `get(key) !== undefined` 를 쓴다. 기본값을 돌려주는 `get` 으로는 정한 것과 기본값을 구별할 수 없기 때문이다. `Settings.load` 가 `contextWindow.maxTokensExplicit` 를 채울 때만 쓴다.
- (모듈 내부) `function guardedFlag(value, fallback, safe): boolean` — 보안 스위치 읽기(종합 QA 2026-10-17, 5차 독립 검토 H2). boolean 은 그대로, 없으면(`undefined`/`null`) `fallback`, **형식이 틀리면 `safe`**. 무엇이 안전한 쪽인지는 키마다 다르다: `run.confirmCritical`(fallback true · safe true), `run.autoApprove`(true · false), `run.confirmScriptExecution`(false · true), `hooks.enabled`(true · **true**), `planFirst.requireApproval`(true · true). `hooks.enabled` 는 5차에는 형식 오류를 꺼짐(safe = false)으로 읽었으나 7차(독립 검토 r6 L2)에 **켜짐**으로 바꿨다 — 작업공간 레이어의 틀린 값은 가드(`workspaceMayOnlyDisable`)가 이미 버리므로 여기 닿는 것은 사용자 레이어이고, 끄는 쪽으로 읽으면 사용자 자신의 PreToolUse 거부 훅이 조용히 꺼졌다. 끄려면 boolean `false` 여야 한다. 종전에는 `?? true` 로 읽어 `run.confirmCritical: 0` 이 0 으로 남았고 `critical && 0` 이 거짓이 되어 `rm -rf` 가 승인 없이 돌았다.
- (모듈 내부) `function tokenBudgetSetting(value: unknown, max: number, fallback: number): number` — `goal.tokenBudget`(max 2,000,000) · `plan.planTokenBudget`(max 10,000,000) 읽기(기본 `fallback` 262144). `value === 0` 이면 0 그대로(무제한), 음수 숫자면 `fallback`, 그 밖에는 `clampNumber(value, 10000, max, fallback)`. 예전에는 음수가 하한 10000 이 됐다.

**로직 설명**: `load()`는 먼저 레거시 마이그레이션을 처리한다 — `profiles`가 비어있고 legacy `engine` 키가 있으면 `migrateLegacySettings`로 단일 프로필을 합성하고, 아니면 `normalizeProfiles`로 현재 형식의 프로필 배열을 사용한다. 이후 `ConnectSettings`의 모든 하위 필드를 하나씩 `source.get()`으로 읽어 기본값/clamp/enum 검증을 적용하는 긴 객체 리터럴이 이어진다. 주목할 지점: (1) `requestTimeoutMs`는 `resolveTimeoutMs`로 밀리초 키(`requestTimeoutMs`)와 초 단위 레거시 키(`requestTimeout`)를 절대 혼용하지 않고 각각 명시적으로 읽는다 — 주석에 "1200이 1200ms인지 1200s인지 임계값으로 추정하면 위험하다"고 적혀 있다. (2) `contextWindow.autoCompact`/`autoCompactOnOverflow`는 Plan 120 §11에 따라 신규 키가 없을 때만 구식 `sessions.autoCompact`를 폴백으로 쓴다(신규 키가 source of truth). (3) `plan.phaseModel`은 신규 키가 없으면 deprecated `plan.decompositionModel`을 쓰는 하위호환 별칭 처리다. (4) `hooks.toolOutputTruncator.protectedTools`는 값이 아예 없을 때(`!= null` 체크)만 기본 목록으로 폴백해, 사용자가 빈 배열을 명시적으로 넣은 경우와 "설정 안 함"을 구분한다. (5) `optional.agentUniversity`는 소스 값과 무관하게 항상 `{enabled: false}`로 고정된다 — 주석에 따르면 2026-07-09 사용자 요청으로 Agent University 브리지가 설정 화면에서 영구적으로 비활성화되었고(브리지/도구 코드 자체는 남아있지만 "disabled"만 보고), 어떤 설정이나 환경변수로도 켤 수 없다. 파일 하단의 비-export 헬퍼: `enumValue`(허용된 문자열 집합 검증), `undoExcludeGlobs`/`DEFAULT_UNDO_EXCLUDE_GLOBS`, `resolveTimeoutMs`, `numberValue`, `stringValue`, `mcpServers`(`McpServerConfig[]` 파싱, transport가 stdio/http가 아니면 해당 서버를 건너뜀), `agentOverrides`(agent id별 `{preferredModel?}` 맵 파싱).

**Plan 167 의 읽기 추가(2026-10-23)**: `generation.splitInlineThink` 는 `normalizeInlineThinkSplitMode` 로, `contextWindow.serverProbe` 는 `get(...) !== false`(boolean 이 아니면 기본 켬 — 작업공간이 켜는 값은 이 읽기 전에 가드가 버린다)로, `contextWindow.preSendGate` 는 `enumValue(…, ["enforce", "warn"], "enforce")` 로, `contextWindow.maxTokensExplicit` 는 `isExplicitSetting` 으로 채운다.

### 작업공간(저장소) 설정 가드 — `src/config/schema.ts` · `src/config/settingsRegistry.ts` · `src/config/workspaceGuardedConfiguration.ts`

**역할**: 저장소에 들어 있는 설정(데스크톱 `.connect-code/settings.json`, VS Code `.vscode/settings.json`)이 사용자의 보안 자세를 풀거나 연결 · 로깅을 정하지 못하게 한다. 두 호스트가 **같은 판정 함수**를 쓴다(종합 QA 2026-10-17, 4차 독립 검토 M-9 · 5차 M6).

**주요 export**:
- `function rejectsWorkspaceSetting(key, value, userValueOf): boolean`(`schema.ts`) — 작업공간 레이어의 이 값을 버려야 하는가. 로깅 그룹(`WORKSPACE_BLOCKED_LOGGING_KEYS`) · 화면 전용 키(`WORKSPACE_USER_ONLY_SHELL_KEYS`) · `profiles`(`WORKSPACE_USER_ONLY_CONNECTION_KEYS`)는 언제나 버리고, `activeProfileId` 는 사용자가 이미 가진 프로필일 때만 허용하며, 레지스트리에 `escalationGuard` 가 있는 키는 `workspaceEscalationReason` 이 사유를 내면 버린다. `userValueOf(key)` 는 사용자(전역) 레이어의 값이다.
- `function isWorkspaceGuardedSetting(key): boolean`(`schema.ts`) — 위 판정이 보는 키인가. 아니면 작업공간 값은 언제나 그대로다.
- `function partitionWorkspaceSettings(workspaceLayer, userLayer?)`(`schema.ts`) — 데스크톱 읽기 경로. 두 레이어를 합치기 **전에** `rejectsWorkspaceSetting` 으로 `{ allowed, ignored }` 를 나눈다(무시한 키 이름은 진단에 보인다).
- `function workspaceEscalationReason(descriptor, value, userValue): string | undefined`(`settingsRegistry.ts`) — 방향 판정. **형식이 틀린 값은 완화로 본다(fail-closed, 5차 H2)**: 알 수 없는 권한 모드 · 실행 모드 값(`permissionMode` · `operationMode` 가드, 예: `"bogus"`), 문자열 목록이 아닌 거부 목록(`denyListShrink`), boolean 이 아닌 스위치(`workspaceMayOnlyEnable` · `workspaceMayOnlyDisable`). 종전에는 "판정할 수 없다" 를 "완화가 아니다" 로 읽어 통과시켰고 로더가 그 값을 엉뚱하게 해석했다(`confirmCritical: 0` → 무승인, `defaultMode: "bogus"` → 기본값으로 바뀌며 readOnly 사용자의 권한이 올라감). 쓰기 경로는 이 판정 전에 형식 검사(`settingValueProblem`)로 거절하므로 바뀌지 않는다.
- `function guardWorkspaceEscalation(config: InspectableConfiguration): SettingsSource`(`workspaceGuardedConfiguration.ts`) — VS Code 확장의 읽기 경로(`SidebarChatProvider` 가 `Settings.load(guardWorkspaceEscalation(getConfiguration("connectCode")))`). 가드 키가 아니면 `get()` 의 병합 값을 그대로 준다. 가드 키는 `inspect()` 로 층을 나눠 **폴더 → 작업공간 → 사용자** 순으로 처음 나오는 버리지 않는 값을 쓴다(5차 L1 — 종전에는 폴더 값이 완화면 곧장 사용자 값으로 가서, 작업공간이 더 엄격하게 정한 값이 사라졌다). 버리지 않는 값이 맨 위 층이면 병합 값 그대로다. 이 함수가 돌려주는 `SettingsSource` 는 `isExplicit(key)` 도 구현한다(Plan 167 F-05) — `inspect()` 의 전역 값이 있으면 참이고, 폴더 · 작업공간 값은 위 가드가 버리지 않는 것만 "정한 것" 으로 친다. `contextWindow.serverProbe` 는 레지스트리 가드 `workspaceMayOnlyDisable` 이라 작업공간은 끄기만 할 수 있다(켜면 저장소가 인증 헤더를 단 추가 요청을 만들게 된다).

**로직 설명**: 레지스트리의 `scopes` 는 쓰기만 막으므로(AGENTS.md §8.3.3), 저장소가 IPC 를 거치지 않고 파일을 두는 경로는 읽기 시점의 이 판정이 유일한 방어선이다. VS Code 는 종전에 병합 값을 그대로 읽어 `.vscode/settings.json` 의 `run.confirmScriptExecution: false` · `run.confirmCritical: false` · `permissions.defaultMode: "dangerFullAccess"` 가 clone 만으로 확인을 껐다. 그 뒤 가드는 레지스트리의 `escalationGuard` 만 보아 데스크톱이 막는 `profiles` · `activeProfileId`(사용자의 API 키가 저장소가 적은 주소로 감) · 로깅 그룹을 놓쳤고, 이제 같은 `rejectsWorkspaceSetting` 을 쓴다. `package.json` 의 `capabilities.untrustedWorkspaces.restrictedConfigurations` 는 쓰지 않는다 — `supported: "limited"` 일 때만 효력이 있고, 그렇게 선언하면 지금 꺼지는 제한 모드에서 확장이 새로 켜진다. 형식이 틀린 값이 가드를 지나 로더에 닿는 경로는 `Settings.load` 의 `guardedFlag` 가 한 번 더 막는다.

### `src/config/SettingsPortability.ts`

**역할**: VS Code에 의존하지 않는 순수 함수로 구현된 설정 export/import 로직. `package.json`의 `contributes.configuration`을 스캔해 백업 대상 키를 자동으로 열거하므로, 새 설정이 추가돼도 이 파일을 수정할 필요가 없다.

**주요 export**:
- `SETTINGS_BACKUP_TYPE = "connect-code-settings"` — 백업 파일 식별 태그.
- `interface SettingsBackup { type, version, exportedAt, settings: Record<string, unknown> }` — `settings`는 `connectCode.` 접두사를 뺀 키 맵.
- `collectSettingKeys(packageJson: unknown): string[]` — `contributes.configuration`(배열 또는 단일 객체 모두 허용)의 `properties`에서 `connectCode.`로 시작하는 키를 모아 접두사를 뗀 목록을 반환.
- `buildSettingsBackup(keys, readValue: (key) => unknown, version, now?: Date): SettingsBackup` — 각 키를 `readValue`로 읽어, 비밀값 패턴에 매치되거나 값이 `undefined`인 키는 제외하고 나머지만 담은 백업 객체를 생성.
- `selectApplicableSettings(parsed: unknown, knownKeys: string[]): { entries: Array<[string, unknown]>; skipped: string[]; rejected: Array<{ key: string; reason: string }> }` — 파싱된 백업 파일을 검증(`type`/`settings` 형태가 아니면 throw)하고, 알려지지 않았거나 비밀값 패턴에 걸리는 키는 `skipped`로, 값이 레지스트리 판정(`settingValueProblem` — type · min · max · enum · integer)에 걸리는 키는 `rejected`(이유 포함)로, 나머지는 `entries`로 분리. 범위 밖 값은 잘라 적용하지 않고 건너뛴다. 레지스트리에 없는 manifest 키는 판정 근거가 없어 종전처럼 적용(QA 2026-10-22, V-BUG-005 — 가져오기가 99/999 상한을 우회하던 길). 셋째 인자 `currentValue?: (key) => unknown` 은 지금 값 읽기다(VS Code 호스트는 사용자 전역 값, 없으면 기본값 — 병합 값이 아니다). `importSecurityProblem` 이 남이 준 백업 파일을 clone 한 저장소의 작업공간 설정과 같은 위협으로 보고 판정한다(독립 검토 review18-ui · 출시 판정 리뷰 review20-final):
  0. 가져올 값이 **지금 값과 같으면**(`sameSettingValue`, 키 순서 무관) 실행 · 경로 키라도 통과 — 바뀌는 것이 없다. 같은 기계 왕복(15개)이 3개만 적용되던 퇴행을 막는다.
  1. `profiles` — 들어오는 프로필마다 지금 목록에 같은 **id · 엔진 · 주소(baseUrl) · 키 참조(apiKeyRef)** 가 있어야 통과(`profilesKeepConnections`; 이름 · 모델 · 창 크기는 바뀌어도 된다). 새 주소 · 새 id · 다른 키 참조는 거부. 근거: 악성 백업 하나로 활성 프로필 주소가 바뀌면 사용자의 API 키가 그 주소로 간다. "프로필 이동이 주 용도" 와의 절충 — 연결 대상은 설정 화면에서 만들고, 백업은 그 연결의 나머지 값만 옮긴다.
  2. 작업공간 판정 **그대로** `rejectsWorkspaceSetting`(schema.ts — 활성 프로필 · 로깅 · `escalationGuard`). 이유를 성격으로 나눈다: 활성 프로필 → 연결, 방향이 있는 가드(권한 · 모드 · 거부 목록 · `workspaceMayOnly*`) → "권한 · 확인을 지금보다 푸는 값", `workspaceForbidden` · 로깅 → "실행 · 경로 · 정책 설정". 엄격한 값(예: `permissions.nonInteractive.defaultAction: "deny"`)을 "권한 완화" 라고 말하지 않는다.
  3. 가져오기에만 더하는 것(작업공간 판정에 없는 키): 이름 끝이 endpoint · host · url · ref(서버 주소 · 비밀 참조)면 연결, command · path · paths · directory 면 실행 · 경로, `IMPORT_RISKY_TOGGLES`(loadMcp · loadCommands · embeddedMcp · pythonRepl · plugins · allowLoopback · allowNonGit · requireConfirmationForForce)는 안전한 값이 아니면 실행.
  이유는 모두 "설정 화면에서 직접 바꾸세요" 로 끝난다. opt-in 으로 거부 항목을 승인하는 버튼은 두지 않았다. 남은 범위: 작업공간 판정(`rejectsWorkspaceSetting`)에는 3번의 키들이 없다 — 저장소의 `.vscode/settings.json` 은 여전히 그 키를 정할 수 있다(별도 결정 필요).

**로직 설명**: 비밀값 유출 방지를 위해 `SECRET_KEY_RE = /(^|\.)(api[_-]?key|token|secret|password|credential)s?($|\.)/i` 정규식으로 키 이름 자체를 검사한다. API 키는 이미 SecretStore에 저장되고 일반 설정 키에는 이 패턴이 거의 매치되지 않으므로, 이는 향후 비밀값 성격의 설정이 추가되더라도 실수로 백업에 포함되지 않도록 하는 방어적 가드다. export/import 양쪽 모두 이 정규식을 통과한 키만 다룬다. `selectApplicableSettings`는 파일이 CONNECT Code 백업 형식이 아니면 Error를 던져, 사용자가 엉뚱한 JSON을 import하는 것을 막는다.

### `src/config/SecretStore.ts`

**역할**: API 키/인증정보 저장소의 인터페이스(`ApiKeyStore`)와, VS Code에 의존하지 않는 인메모리+환경변수 구현체(`EnvSecretStore`, 주로 CLI에서 사용).

**주요 export**:
- `type AuthCredential = { type: "api-key"; value: string } | { type: "bearer"; value: string }`
- `interface ApiKeyStore { getApiKey(ref): Promise<string|undefined>; setApiKey(ref, value): Promise<void>; deleteApiKey(ref): Promise<void>; getAuthCredential?(profile): Promise<AuthCredential|undefined> }`
- `defaultSecretRef(profile: ServerProfile): string` — `profile.apiKeyRef`가 있으면 그것, 없으면 엔진별 기본 키(`connectCode.anthropicApiKey` 또는 `connectCode.openaiCompatApiKey`).
- `class EnvSecretStore implements ApiKeyStore`
  - 내부 `Map<string,string>` 캐시로 `getApiKey`/`setApiKey`/`deleteApiKey` 구현.
  - `getAuthCredential(profile): Promise<AuthCredential|undefined>` — anthropic 엔진이면 먼저 `CONNECT_CODE_ANTHROPIC_BEARER` 환경변수를 bearer 토큰으로 사용하고, 없으면 일반 API 키 조회로 폴백.

**로직 설명**: `getApiKey`는 메모리 캐시 → `process.env[ref]` → (ref가 openai-compat/anthropic 기본 키일 때만) 전역 `CONNECT_CODE_API_KEY` 순서로 조회한다(`allowsGlobalApiKeyFallback` 헬퍼가 이 조건을 판정). CLI 환경에서 `.env`나 셸 환경변수만으로 동작하도록 설계된 가벼운 구현체다.

### `src/config/VsCodeSecretStore.ts`

**역할**: `ApiKeyStore`의 VS Code `SecretStorage` 기반 구현체 — 확장(VSIX) 런타임에서 사용.

**주요 export**:
- `class VsCodeSecretStore implements ApiKeyStore`
  - `constructor(private readonly secrets: vscode.SecretStorage)`
  - `getApiKey(ref): Promise<string|undefined>` — `secrets.get(ref)`로 위임.
  - `setApiKey(ref, value): Promise<void>` — `secrets.store(ref, value)`.
  - `deleteApiKey(ref): Promise<void>` — `secrets.delete(ref)`.
  - `getAuthCredential(profile): Promise<AuthCredential|undefined>` — `defaultSecretRef(profile)`로 얻은 ref를 조회해 값이 있으면 `{type:"api-key", value}`.

**로직 설명**: 모든 메서드가 VS Code SecretStorage API로의 얇은 위임(wrapper)이다. `EnvSecretStore`와 달리 환경변수 폴백이 없다.

## Goal/Plan 설정 상한

`runtime.maxIterations`도 1–999(기본 198)로 정규화한다. `scripts/verify-vsix-settings.ps1 -VsixPath vsix/connect-code-1.6.45.vsix`는 실제 VSIX를 임시 폴더에 풀고 격리된 VS Code Extension Host에서 네 상한의 user/workspace 저장 및 `Settings.load` 재로드를 검증한다. 사용자 설정 파일은 건드리지 않으며 숫자 결과만 `LOG/vsix-settings-1.6.45.json`에 기록한다.

`Settings.load()`는 `plan.phaseMaxIterations`를 1–999(기본 40 — 2026-10-17 에 12 에서 올렸다. 문서 단계 하나가 도구 턴 13개 이상을 써서 단계마다 상한에 닿았다. 저장된 값은 그대로 존중한다. 진척 중에 이 상한에 닿은 단계는 같은 단계 안에서 최대 3번 새 예산으로 이어 간다 — `PlanOrchestrator.PHASE_BUDGET_MAX_EXTENSIONS`, 설정 키 아님), `goal.maxConsecutiveFailures`를 1–999(기본 3), `plan.maxConsecutivePhasePauses`를 1–99(기본 3)으로 정규화한다(2026-10-21 상한 100→999, 50→99 — 아래 "최대 상한 한도" 참조). Manifest와 생성 레지스트리가 같은 상한으로 쓰기를 검증한다. `goal.maxVerifierFailures`는 독립 설정이며 상한은 99다(2026-10-21 에 로더 20 → 99, manifest 에도 명시). `goal.maxIterations` 는 1–999(기본 12 — 같은 날 manifest 1000 · 로더 200 의 어긋남을 999 로 맞췄다). Phase 실행은 전역 `runtime.maxIterations`와 phase 설정 중 작은 값을 사용한다.

검증: `test/schema.test.ts`의 상한·초과값 정규화 시험, `test/settings-registry.test.ts`의 상한 허용·초과 거부 시험, `test/smart-router.test.ts`의 CLI flag/env phase 상한 시험.

## Goal/Plan 토큰 예산 — 0 = 무제한

`connectCode.goal.tokenBudget`(기본 262144, 최대 2,000,000)과 `connectCode.plan.planTokenBudget`(기본 262144, 최대 10,000,000)은 모든 반복 · 단계의 입력+출력 토큰 누적 예산이다. 두 키에서 **`0` 은 무제한**이다. `Settings.load` 의 `tokenBudgetSetting()` 이 읽는다(`Settings.ts`, 로드 직전에 `coerceIntegerRead` 가 모든 읽기를 정수로 맞춘다 — BUG-008).

| 입력 | 읽은 값 |
|---|---|
| `0` | `0`(무제한) |
| 1 ~ 9,999 (0 과 1 사이 소수 포함) | 10000 |
| 10,000 ~ 최대 | 그대로 |
| 최대 초과 | 최대(2,000,000 / 10,000,000) |
| 음수 · NaN · ±Infinity · 문자열 · null · 없음 | 기본 262144 |
| `-0.4` | -0 을 거쳐 `0`(무제한) |

`-0.4` 는 손으로 편집한 설정 파일에서만 닿는다(쓰기 경로는 레지스트리 검증이 음수를 거절한다). 소수는 프로젝트 공통 규칙 그대로라 0.4 는 10000 이 되고 소수가 무제한이 되는 일은 없다. 위 표는 문서 작업자가 컴파일된 `Settings.load` 로 값을 넣어 확인했다.

- **배선:** VS Code 매니페스트 `minimum` 10000 → 0(가드 없음, 설명 ko/en 은 "0 = 무제한 · 1~9999 는 10000 으로 올림 · 진행 중 goal 은 `/goal configure` 로 다시 적용"), 생성 레지스트리 `min` 0(키 수 283 그대로 — 데스크톱 `validateSettingWrite` 가 user · workspace 모두 0 을 받고 `SettingControl` 이 min 을 레지스트리에서 읽는다), CLI 는 전용 환경변수 · 플래그가 없고 `--config` 가 레지스트리 검증을 거쳐 0 을 받는다. VS2022 옵션 생성기(`generate-vs2022-options.mjs`)의 `GROUPS` 에 goal · plan 키가 없어 해당 없다. 데스크톱 `agent.tokenBudget`(`schemas.ts` zod min 1000)은 goal · plan 런타임이 읽지 않는 별개 필드라 범위 밖이다.
- **verify:** goal 의 verifier(`verifierCommand`)는 셸 명령이라 토큰을 쓰지 않고, 별도 토큰 예산 키가 없다. autopilot · ralph 의 검증 단계 goal 은 `settings.goal.tokenBudget` 을 복사하므로(`SlashCommandRegistry.ts`) 0 이면 함께 무제한이다. 구현 보고: `/verify` 슬래시 명령은 없다.
- 런타임(`GoalRuntime` · `PlanOrchestrator`)의 소진 판정은 이미 `tokenBudget > 0` 일 때만 돈다 — 설정만 0 을 통과시키면 된다. 상속 · 재개 증액 · 표시 규칙은 `06-engine-runtime/03-plan-goal.md` 의 "토큰 예산 0 = 무제한" 절과 `14-ui-webview.md` 를 본다.
- 시험: `test/qa-token-budget-unlimited.test.ts`(23건, `explan/16-tests.md`).

## 최대 상한 한도 (2026-10-21)

사용자 요구: 최대가 한 자리/두 자리로 정해진 **횟수·반복·동시 수** 설정은 최대 99, 세 자리로 정해진 설정은 최대 999. 후속 결정으로 manifest(1000)와 로더(200)가 어긋나 있던 `goal.maxIterations` 를 999 로 맞추고, manifest 에 maximum 이 없어 로더만 묶던 세 키에 99 를 명시했다. 최솟값·기본값은 바꾸지 않았다.

| 새 최대 | 키 (옛 최대) |
| --- | --- |
| 99 | `ambiguityGate.maxRounds`(6) · `ambiguityGate.autonomousMaxRounds`(6) · `retry.maxAttempts`(6) · `plan.noToolRetryAttempts`(5) · `completionVerification.maxVerificationRetries`(10) · `plan.maxConsecutivePhasePauses`(50) · `plan.decomposeMaxIterations`(20) · `multiEdit.maxConsecutiveAgentFailures`(10) · `multiEdit.maxReviewRounds`(10) · `integrations.webSearch.maxResults`(20) · `backgroundTasks.defaultConcurrency`(64) · `multiEdit.maxAgents`(16) · `plan.maxPhases`(로더 50) · `goal.maxVerifierFailures`(로더 20) · `secondBrain.retrieval.maxNotes`(로더 20) |
| 999 | `logging.execution.retentionDays`(365) · `runtime.max*CallsPerRun` 11개와 `runtime.maxToolCallsPerRunDefault`(모두 500) · `goal.maxAutoContinues`(500) · `goal.maxConsecutiveFailures`(100) · `undo.maxCheckpoints`(200) · `goal.maxIterations`(manifest 1000 · 로더 200) |

한 키의 범위가 적힌 곳은 다섯 층이다 — 하나라도 옛 값이면 화면은 새 값을 저장하는데 실행은 조용히 옛 값으로 깎인다(§8.3.3 "저장만 되고 아무도 읽지 않는 설정"의 변형). `goal.maxIterations` 가 그 실례였다: manifest 는 1000 까지 받는데 로더가 200 으로 묶어, `goal.maxAutoContinues` · `goal.maxConsecutiveFailures` 의 200 초과 값이 닿지 않았다(둘 다 같은 `goal.iteration` 과 비교하고, 최대 반복이 먼저 끊는다).

1. `package.json` `maximum`(단일 출처)과 설명에 범위를 적은 `package.nls*.json`(`(5–999)`, `max 99`).
2. 생성물 `settingsRegistry.generated.ts`(`npm run settings:registry`)와 VS2022 `ToolSettings.generated.cs`(`npm run vs2022:options`) — 데스크톱 설정 화면 입력 범위와 `validateSettingWrite` 가 여기서 나온다.
3. `Settings.load()` 의 `clampNumber(…, min, max, fallback)`.
4. CLI 환경변수 clamp(`CliSettings.ts`: `CONNECT_CODE_AMBIGUITY_GATE_{MAX_ROUNDS,AUTONOMOUS_MAX_ROUNDS}` · `CONNECT_CODE_EXEC_LOG_RETENTION_DAYS` · `CONNECT_CODE_PLAN_DECOMPOSE_MAX_ITERATIONS` · `CONNECT_CODE_MULTI_EDIT_MAX_AGENTS` · `CONNECT_CODE_UNDO_MAX_CHECKPOINTS`). 후속 4키는 CLI 통로가 없다.
5. 소비 지점의 하드 상한 — `runAmbiguityGate` 의 `Math.min(99, …)`(옛 6), `runWebSearch` 의 `Math.min(99, …)`(옛 20; 로더·CLI 가 이 키를 묶지 않으므로 유일한 상한). 후속 4키의 소비 지점에는 하드 상수가 없다.

`goal.maxVerifierFailures` 는 값이 없으면 `goal.maxConsecutiveFailures` 를 빌려 오고, 빌린 값도 상한 99 로 묶인다. manifest 최소는 0, 로더 최소는 1 이다(그대로 — 0 을 저장하면 1 로 읽힌다).

함께 바꾼 안전장치:

- `ToolExecutor` 의 도구 재시도 대기를 `min(baseDelayMs × 2^(n-1), 30000)` 로 묶었다(공급자 재시도 `RetryPolicy` 와 같은 30초). 상한이 없으면 `retry.maxAttempts` 18 이상에서 대기가 setTimeout 한계를 넘어 1 ms 로 바뀐다. `baseDelayMs` 가 1875 를 넘으면 옛 범위(n≤5)의 마지막 대기도 30초로 깎인다(기본 500 은 500…8000 그대로).
- `ToolExecutor` · `RetryPolicy` 는 `baseDelayMs` 가 유한한 수가 아니면 500 을 쓴다(`Math.max(0, NaN)` 이 NaN 이라 대기가 사라졌다).

용량: `undo.maxTotalBytes`(기본 50 MiB)는 실행(체크포인트) 1개당 캡처 상한이고 저장소 전체 총량 상한은 없다 — 최악 ≈ `undo.maxCheckpoints × undo.maxTotalBytes`(999 × 50 MiB ≈ 49 GiB, 옛 200 일 때 ≈ 9.8 GiB). `secondBrain.retrieval.maxNotes` 는 주입 블록의 바이트 예산(3000 B)이 먼저 막으므로 프롬프트 길이를 늘리지 않는다.

제외: 비율·확률·점수 척도(`generation.temperature` 0–2, `generation.topP` · `ambiguityGate.threshold` · `goal/plan.decisionScoreThreshold` 0–1, `contextWindow.warnThresholdRatio` 0.1–1, `contextWindow.compaction.targetRatio` 0.1–0.9)와 이미 네 자리 이상인 상한(시간 ms · 토큰 · 바이트 · `requestTimeout` 3600 · `runtime.maxAutoContinues` 1000 · 포트 등), Cowork 셸 키(보관 일수 365 · 개정 수 500).

검증: `test/setting-maximums-99-999.test.ts` — 32 키 표 하나로 manifest · 레지스트리 · `validateSettingWrite` · `Settings.load` · CLI 환경변수 · VS2022 생성물 · 소비 지점(명확화 게이트 라운드, 웹 검색 결과 수, goal 반복 상한, maxVerifierFailures 폴백) · 도구 재시도 대기(상한 · 작은 n 회귀 · NaN)를 함께 묶고, 제외 목록과 최솟값·기본값이 바뀌지 않았음을 단언한다.

## Plan 167 — 새 설정 키 넷과 창 명시 여부 (2026-10-23)

| 키 | 형 | 기본 | 값 | 가드 | 읽는 곳 |
| --- | --- | --- | --- | --- | --- |
| `connectCode.contextWindow.serverProbe` | boolean | `true` | true · false | `workspaceMayOnlyDisable` | `createRuntimeEnvironment`(탐침 입구를 만들지), CLI `doctor` 의 `serverProbe:` 줄 |
| `connectCode.contextWindow.preSendGate` | enum | `enforce` | `enforce` · `warn` | 없음 | `ConversationRuntime`(송신 전 게이트 모드), CLI `doctor` 의 `preSendGate:` 줄 |
| `connectCode.contextWindow.compaction.protectLastMessages` | integer | `4` | 0 ~ 16 | 없음 | `ContextCompactor.splitSnapshot`(꼬리 최소 메시지 수) |
| `connectCode.generation.splitInlineThink` | enum | `auto` | `auto` · `off` | 없음 | `ProviderFactory` → `OpenAICompatProvider` |

- **등록**: `package.json` 의 `contributes.configuration`, `package.nls.json` · `package.nls.ko.json`(무엇을 하는지 · 끄면 무엇이 달라지는지), `scripts/settings-registry-overrides.json`(셋 다 category `model`, tier `advanced`; `serverProbe` 는 `escalationGuard: workspaceMayOnlyDisable` + 사유), 생성물 `src/config/settingsRegistry.generated.ts`(279 → 283키; `test/r14-fixes.test.ts` 가 개수를 지킨다). `preSendGate` 에 가드가 없는 이유: 권한 · 보안 설정이 아니다(`warn` 이면 차단 대신 보내고 서버가 거절할 뿐이다). 또 `workspaceMayOnly*` 가드는 boolean 전용이라 enum 에는 쓸 수 없다. 그래서 작업공간도 정할 수 있다.
- **CLI 읽기**(`buildCliSettings`): `serverProbe` 는 설정 파일 > 환경변수 `CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE`(`"false"` 만 끔) > 기본(켬). `splitInlineThink` 는 파일 > 환경변수 `CONNECT_CODE_GENERATION_SPLIT_INLINE_THINK` > 기본(`auto`)이고 플래그는 없다(끄는 일이 드문 호환 스위치라서). `preSendGate` 는 파일 > 환경변수 `CONNECT_CODE_CONTEXT_WINDOW_PRE_SEND_GATE`(`"warn"` 만 warn) > 기본(`enforce`)이다. `protectLastMessages` 는 파일(`fileHas`) > 환경변수 `CONNECT_CODE_CONTEXT_WINDOW_PROTECT_LAST_MESSAGES`(`/^\d+$/` 이고 0~16 일 때만) > 기본 4 이며 `contextWindow.compaction` 절 안에 들어간다(독립 리뷰 M-14). VS2022 는 CLI 엔진이라 `--config` 로 읽는다.
- **하위 작업자 전달**: `SubagentRunner.subagentPacingEnv` 가 부모가 서버 계측을 껐을 때만 자식 CLI 에 `CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE=false` 를, 부모가 `preSendGate` 를 `warn` 으로 두었을 때만 `CONNECT_CODE_CONTEXT_WINDOW_PRE_SEND_GATE=warn` 을 싣고, 부모가 `generation.splitInlineThink` 를 `off` 로 뒀을 때만 `CONNECT_CODE_GENERATION_SPLIT_INLINE_THINK=off` 를, `protectLastMessages` 가 기본 4 와 다를 때만 `CONNECT_CODE_CONTEXT_WINDOW_PROTECT_LAST_MESSAGES=<n>` 을 싣는다(기본이면 싣지 않아 종전과 같다. 선두 `<think>` 분리와 꼬리 하한이 하위 작업자에서 부모와 달라지던 것 — 독립 리뷰 L-13(2) · M-14).
- **`maxTokensExplicit` 의 호스트별 출처**: VSIX 는 `guardWorkspaceEscalation` 이 돌려주는 소스의 `isExplicit`(`inspect` 의 전역 · 작업공간 · 폴더 값, 가드가 버리는 값 제외). CLI 는 `CONNECT_CODE_CONTEXT_TOKENS` 환경변수나 `--context-tokens` 플래그(`contextTokens`)가 있거나 설정 파일에 `contextWindow.maxTokens` 가 있을 때(`fileHas`). 데스크톱은 사용자 · 작업공간 레이어를 합친 평평한 맵이라 `get(key) !== undefined` 로 판정한다.
- **계획과 다르게**: 계획 §5 의 `contextWindow.compaction.protectLastMessages`(F-07)는 처음 구현에서 키 없이 상수로 두었다가 독립 리뷰 M-14 로 키가 되었다. **범위는 계획의 0~99 가 아니라 0~16 으로 정정했다**(정정 이유는 코드 주석에 적혀 있지 않다. 상한은 매니페스트 · 로더 · CLI · 압축기가 같은 `PROTECT_LAST_MESSAGES_MAX`). 가드는 없다. 상수 `PROTECT_LAST_MESSAGES = 4`(`ContextCompactor.ts`)는 값이 없거나 범위 밖일 때의 기본으로 남았다. `MIN_ANSWER_TOKENS`(1024) · `TRIGGER_HEADROOM` · 보정 클램프 · 탐침 타임아웃은 계획대로 설정으로 노출하지 않았다.

## Plan 168 — 컨텍스트 저장소 키 넷 (2026-10-23)

| 키 | 형 | 기본 | 값 | 가드 | 읽는 곳 |
| --- | --- | --- | --- | --- | --- |
| `connectCode.contextStore.enabled` | boolean | `false`(라이브러리) · 설치 기본 `true` | true · false | `workspaceForbidden`, `scope: machine` | `createRuntimeEnvironment.contextStoreHandleFor`(꺼져 있으면 손잡이를 만들지 않는다), `/context-store`, CLI `doctor` |
| `connectCode.contextStore.directory` | string | `""` | 빈 값 = `<작업공간>/.connect-code/context-store`, 명시는 **절대 경로만** | `workspaceForbidden`, `scope: machine` | `ContextStore.open`(명시하면 다중 프로젝트 DB · 이동 판정 없음 · 링크 검사 면제, 상대 경로는 `open-failed/directory-not-absolute`) |
| `connectCode.contextStore.maxTotalMiB` | integer | `2048` | 64 ~ 65536 | `workspaceForbidden`, `scope: machine` | `ContextStore.reserve`(DB + WAL + SHM + blob, 넘으면 새 원본 저장만 멈춤 — 지우지 않는다) |
| `connectCode.contextStore.inlineMessageMaxKiB` | integer | `64` | 4 ~ 128 | 없음 | `MessageLedger`(이보다 큰 저장본은 blob 으로) |

- **스키마**: `ContextStoreSettings`, 범위 상수 `CONTEXT_STORE_MAX_TOTAL_MIB` · `CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB`, `defaultContextStoreSettings()`. `ConnectSettings.contextStore` 는 선택 필드이고 `createDefaultSettings` 가 채운다.
- **VS Code 로더**(`Settings.load`): `enabled` 는 `=== true` 일 때만 켬(문자열 `"true"` 는 꺼짐), `directory` 는 문자열이면 trim, 숫자 둘은 `clampNumber`.
- **등록**: `package.json`(`enabled` · `directory` · `maxTotalMiB` 는 `"scope": "machine"` → 생성기가 `scopes: ['user']`), `package.nls.json` · `package.nls.ko.json`, `scripts/settings-registry-overrides.json`(`byPrefix` 에 `contextStore.` = category `model` · tier `advanced`, 앞의 세 키는 `byKey` 에 `workspaceForbidden` + 사유), 생성물 `settingsRegistry.generated.ts`(283 → 287키; `test/r14-fixes.test.ts` 가 개수를 지킨다).
- **작업공간 차단은 추가 배선이 없다** — VSIX · 데스크톱의 실효 설정 읽기가 escalationGuard 가 있는 키의 작업공간 값을 이미 버린다(`rejectsWorkspaceSetting`). 무시한 키 이름은 진단 화면에 보인다.
- **CLI**: 플래그 밖 절이라 `--config` 파일이 `contextStore` 절을 말하면 그 절이 통째로 이긴다(`applyFileOnlySections`). 환경변수는 만들지 않았다(계획 §11 — "필요해지면"). 플래그 `--context-store-disabled` 는 설정이 아니라 작업자 run 용 끄기다(`SubagentRunner` 가 자식에 붙인다 → `disabled-by-setting/cli-flag-off`).
- **VS2022**: 같은 설정 파일을 `ConfigFile.ContextStoreEnabled` 가 읽어(접두 점 · 무접두 점 · 중첩 표기, 파일 없음 · 읽기 실패 · 키 없음은 생성 상수 `ToolSettings.ContextStoreEnabledDefault` — 2026-10-29, 종전에는 꺼짐) Node 선택에만 쓴다 — 켜져 있으면 `node:sqlite` 가 되는 Node 를 고른다(Plan 143 D-2 "PATH 우선" 의 유일한 예외).

## Plan 169 — 도구 출력 게이트 키 넷 + 도구 키 둘 (2026-10-24)

| 키 | 형 | 기본 | 값 | 가드 | 읽는 곳 |
| --- | --- | --- | --- | --- | --- |
| `connectCode.toolOutput.gate.enabled` | boolean | `false`(라이브러리) · 설치 기본 `true` | true · false | 없음 | `ToolExecutor`(게이트 생성) · `createRuntimeEnvironment`(read_file `byteOffset` 스키마 · 저장소 손잡이) · `SubagentRunner.subagentPacingEnv` |
| `connectCode.toolOutput.profile` | enum | `auto` | `auto` · `minimal-32k` · `balanced-64k` · `research-128k` | 없음 | `resolveToolOutputProfile` |
| `connectCode.toolOutput.maxRawArtifactMiB` | integer | `100` | 1 ~ 4096 | `workspaceForbidden`, `scope: machine` | `ToolOutputGate.createSink`(`MemoryArtifactSink` 상한) |
| `connectCode.toolOutput.storeSmallSuccess` | boolean | `false` | true · false | `workspaceForbidden`, `scope: machine` | `ToolOutputGate`(줄이지 않은 성공도 보관) |
| `connectCode.tools.grep.maxMatches` | integer | `500` | 1 ~ 99999 | 없음 | grep 도구(게이트와 무관 — 기본으로 동작, D-14 예외) |
| `connectCode.tools.readFile.maxBytes` | integer | `0` | 0(= 프로파일 16/32/64 KiB) 또는 4,096 ~ 1,048,576 | 없음 | `ToolOutputGate.readFileMaxBytes` → read_file(게이트 켜짐 때만) |

- **스키마**: `ToolOutputSettings` · `ToolOutputProfileSetting`, 상수 `TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB` · `TOOLS_GREP_MAX_MATCHES` · `TOOLS_READ_FILE_MAX_BYTES` · `TOOL_OUTPUT_PROFILES`, `defaultToolOutputSettings()` · `normalizeToolOutputProfile()`. `ConnectSettings.toolOutput` · `ToolFeatureSettings.grep` · `.readFile` 는 선택 필드(손으로 만든 설정 객체를 깨지 않게)이고 로더 · `createDefaultSettings` 가 채운다.
- **로더**(`Settings.load`): `gate.enabled` · `storeSmallSuccess` 는 `=== true` 만, 프로파일은 목록 밖이면 `auto`, `readFile.maxBytes` 는 0 이하 · 숫자 아님 → 0, 그 밖은 4,096 ~ 1,048,576 로 자름.
- **등록**: `package.json`(두 가드 키에 `"scope": "machine"`), nls 영/한, overrides(`byPrefix` 에 `toolOutput.` = `model` · `advanced`, 가드 둘은 `byKey` 에 `workspaceForbidden` + 사유), 레지스트리 287 → 293키. VS2022 옵션 페이지에는 `tools.*` 둘만 나타난다(`npm run vs2022:options` — 28키).
- **CLI**: `toolOutput` 은 플래그 밖 절이라 `--config` 가 통째로 이긴다. 환경변수 `CONNECT_CODE_TOOL_OUTPUT_GATE`(`"true"` 만 참) · `CONNECT_CODE_TOOL_OUTPUT_PROFILE` — 원문 보관을 넓히는 두 키는 환경변수로 열지 않는다. 하위 작업자는 부모가 켰을 때 이 둘을 받는다.

## Plan 170 — 컨텍스트 저장소 검색 · 색인 · 복원 키 일곱 (2026-10-24)

| 키 | 형 | 기본 | 범위 · 값 | 가드 |
| --- | --- | --- | --- | --- |
| `contextStore.search.maxTotalTokens` | integer | 2400 | 200~20000 | 없음 |
| `contextStore.search.topK` | integer | 4 | 1~20 | 없음 |
| `contextStore.search.maxQueries` | integer | 5 | 1~10 | 없음 |
| `contextStore.search.stalePolicy` | enum | `mark` | `mark` · `reject` · `reindex` | 없음 |
| `contextStore.index.readFiles` | boolean | true | — | workspaceForbidden · machine |
| `contextStore.index.messages` | boolean | true | — | workspaceForbidden · machine |
| `contextStore.restore.maxBytes` | integer | 16384 | 1024~262144 | 없음 |

- 타입 `ContextStoreSettings.search?` · `index?` · `restore?`(없으면 기본값 — 168 · 169 의 시험 · 호스트가 넷짜리 객체를 넘겨도 된다), 범위 상수
  `CONTEXT_STORE_SEARCH_*` · `CONTEXT_STORE_RESTORE_MAX_BYTES`, `normalizeStalePolicy`. 로더 `Settings.ts` 가 읽고 CLI 는 `--config` 의 `contextStore` 절로만.
- 색인 키 둘은 작업공간이 켜지 못하게 막았다(계획은 가드를 정하지 않았다 — 색인은 읽은 파일 · 대화 글을 검색 색인에 저장하므로 원문 보관 범위를 넓히는 값이다).
- ~~`recall.onTurn` · `recall.maxBytes` 는 §8.7(선택, 171 뒤)을 구현하지 않아 등록하지 않았다~~ — 171 착지와 같은 작업에서 §8.7 을 구현하며 등록했다(아래).
- 레지스트리 293 → 300.

**(Plan 171 §8 · Plan 170 §8.7)** 세션 이벤트 저널 · 재개 스냅샷 · 턴 경계 회상(저장소가 켜졌을 때만 의미가 있다):

| 키 | 형 | 기본 | 범위 · 값 | 가드 |
| --- | --- | --- | --- | --- |
| `contextStore.journal.enabled` | boolean | false(라이브러리) · 설치 기본 true | — | workspaceForbidden · machine |
| `contextStore.journal.extractRules` | boolean | true | — | 없음 |
| `contextStore.resume.inject` | boolean | true | — | 없음 |
| `contextStore.resume.maxBytes` | integer | 3072 | 1024~16384(UTF-8 바이트) | 없음 |
| `contextStore.recall.onTurn` | boolean | false | — | 없음 |
| `contextStore.recall.maxBytes` | integer | 1536 | 256~16384(UTF-8 바이트) | 없음 |

- 타입 `ContextStoreSettings.journal?` · `resume?` · `recall?`, 범위 상수 `CONTEXT_STORE_RESUME_MAX_BYTES` · `CONTEXT_STORE_RECALL_MAX_BYTES`, 로더 `Settings.ts`. 읽는 곳: `ContextStoreHandle.journalEnabled` · `journal()`, `ConversationRuntime`(주입 · 회상), `/context-store`. 레지스트리 300 → 306.

## Plan 172 — 압축 블록 키 일곱 (2026-10-24)

| 키(`connectCode.` 생략) | 형 | 기본 | 범위 | 가드 | 읽는 곳 |
| --- | --- | --- | --- | --- | --- |
| `contextWindow.compaction.blocks` | enum | `off`(라이브러리) · 설치 기본 `auto` | `off` · `auto` | workspaceForbidden · machine | `blockCompactionPortFor`(off 면 포트 없음 — D-14), 적재 뒤 조정 · 저장 뒤 결합, 검색 원천 `blocks` |
| `contextWindow.compaction.qualityGate` | enum | `shadow` | `shadow` · `enforce` | 없음 | 품질 게이트(가중 점수만 — 필수 검사는 언제나 강제) |
| `contextWindow.compaction.minQualityScore` | number | `0.9` | 0.5 ~ 1 | 없음 | `enforce` 의 점수 하한 |
| `contextWindow.compaction.maxSummaryRetries` | integer | `2` | 0 ~ 5 | 없음 | semantic 재시도(기존 60초 · 8호출 한도 안) |
| `contextWindow.compaction.maxTier` | integer | `3` | 1 ~ 3 | 없음 | 승격 상한 |
| `contextWindow.compaction.promoteAfterBlocks` | integer | `6` | 2 ~ 99 | 없음 | 승격 시작(활성 하위 블록 수) |
| `contextWindow.compaction.minRangeTokens` | integer | `4000` | 500 ~ 99999 | 없음 | 블록 하나의 최소 범위 |

- **등록**: `package.json`(`blocks` 는 `"scope": "machine"`), `package.nls.json` · `package.nls.ko.json`, `scripts/settings-registry-overrides.json`(`blocks` 는 `byKey` workspaceForbidden + 사유, 나머지 category `model` · tier `advanced`), `src/config/schema.ts`(`ContextCompactionSettings` 선택 필드 · `COMPACTION_*` 범위 상수 · 기본값), `Settings.ts`(enum · clamp), 생성물 306 → 313(`test/r14-fixes.test.ts` 는 계획별 키 목록으로 센다). VS2022 옵션 생성물은 바뀌지 않았다.
- **활성 조건**: 저장소 · 저널이 켜져 있어야 한다(저널 꺼짐이면 강등 — 상태 문구), 데스크톱은 run lease(`DesktopSessionLease`) 아래에서만 블록 모드 — lease 없는 호출은 강등(2026-10-25 이후).

## Plan 173 — 저장소 운영 키 둘 (2026-10-24)

| 키(`connectCode.` 생략) | 형 | 기본 | 범위 | 가드 | 읽는 곳 |
| --- | --- | --- | --- | --- | --- |
| `contextStore.retentionDays` | integer | `60` | 0 ~ 999(0 = 무기한) | workspaceForbidden · machine | 열기 옵션 `retentionDays` → 유휴 정리의 `runRetention`(참조 없는 도구 출력 아티팩트만, 첫 계산은 계획만), doctor `context-store.retention` |
| `contextStore.mcp.allowIndex` | boolean | `false` | — | workspaceForbidden · machine | `/context-store mcp` 가 보여 주는 연결 명령의 `--allow-index`. 사이드카 자신은 설정을 읽지 않는다 — 켜는 것은 시작 인자다 |

- 타입: `ContextStoreSettings.retentionDays?` · `mcp?: { allowIndex }`. 범위 상수는 `CONTEXT_STORE_RETENTION_DAYS {0, 999, 60}` 이다. 로더(`Settings.load`)는 범위 밖 값을 경계로 바꾸고, 형식이 틀리면 기본값을 쓴다. `allowIndex` 는 실제 `true` 일 때만 켜진다.
- 작업공간 차단:
  - 데스크톱은 `partitionWorkspaceSettings`, VS Code 는 `guardWorkspaceEscalation` 으로 막는다. 끄는 쪽 값도 받지 않는다.
  - CLI · VS2022 는 작업공간 층이 없고 사용자 설정 파일(`--config`)만 읽는다.
  - 시험은 `test/qa173-settings.test.ts` 다.
- 레지스트리 313 → 315.

### QA1029 T4 (2026-10-29) — `FileSettingsSource` 중첩 표기 · 읽히지 않은 최상위 키

- **중첩 표기:** `collect` 는 최상위 `"connectCode": { … }` 객체를 `connectCode.` 가지로 편다. 전에는 `connectCode` 라는 남의 키로 남아 `profiles` 가 무시됐다(CLI-BUG-004).
- **물어본 키 기록:** `get(key)` 는 물어본 키를 기록한다. `ignoredTopLevelKeys()` 는 적재가 끝난 뒤 그 기록으로 판정해 `{ ignored, nothingApplied }` 를 돌려준다.
  - `ignored`: 아무도 읽지 않은 최상위 키 중 점 · 괄호가 없는 이름이다. 하나도 적용되지 않았으면 모든 키가 들어간다.
- **CLI 보고:** CLI 는 `reportIgnoredConfigKeys(source, path)` 로 이를 stderr 에 낸다(`src/cli/CliSettings.ts` `resolveBaseline`).

#### 2026-11-04 QA 묶음 A — `retry.budgetMs`

`RetrySettings.budgetMs` 는 설정 키가 아니라 CLI `--timeout` 이 채우는 실행 값이다. `RetryPolicy.decide(failure, attempt, hadOutput, elapsedMs)` 는 `elapsedMs + delayMs >= budgetMs` 면 재시도하지 않고, `ConversationRuntime` 의 유휴 복구도 같은 예산을 본다. 재시도 횟수는 바꾸지 않는다. 값이 없으면 시간으로 묶지 않는다.

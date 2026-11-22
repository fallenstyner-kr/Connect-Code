# UI 핵심 (src/ui/, commands/, quickpicks/, slashCommands/)

이 문서는 CONNECT Code VS Code 확장의 사이드바 챗 프로바이더, 커맨드/퀵픽 핸들러, 슬래시 커맨드 레지스트리를 다룹니다. Webview 쪽(HTML/CSS/JS/타입)은 `explan/14-ui-webview.md`를 참고하세요.

전체 그림: `extension.ts`가 `SidebarChatProvider`를 `connectCode.chatView`로 등록하면, 이 provider가 webview HTML을 렌더링하고 webview ↔ host 메시지(`WebviewToHost`/`HostToWebview`, 타입은 `webview/types.ts`)를 중계합니다. 사용자가 입력한 텍스트는 `runChatInput` → `runPromptLoop` → `runSinglePrompt`를 거쳐 슬래시 커맨드(`SlashCommandRegistry`)나 일반 대화 런타임(`ConversationRuntime`, `createRuntimeEnvironment`)으로 라우팅됩니다. VS Code 명령 팔레트 진입점(`commands/*.ts`)과 프로필/모델/모드 등 퀵픽(`quickpicks/*.ts`)은 모두 `SidebarChatProvider`의 공개 메서드를 호출하는 얇은 어댑터입니다.

---

### `src/ui/SidebarChatProvider.ts`

**역할**: VS Code 사이드바 웹뷰(`connectCode.chatView`)의 `WebviewViewProvider` 구현체. 세션/실행 루프/워크플로/undo/권한 승인/second brain 등 런타임 전체를 하나의 클래스에서 오케스트레이션하고, webview와의 메시지 프로토콜을 담당합니다. 1800줄이 넘는 이 저장소에서 가장 중심적인 UI 파일입니다.

**주요 export**:

- `class SidebarChatProvider implements vscode.WebviewViewProvider`
  - `static readonly viewId = "connectCode.chatView"` — `package.json`의 view 등록과 매칭되는 id.
  - `constructor(context: vscode.ExtensionContext, secrets: ApiKeyStore)` — `Settings.load()`로 초기 설정을 읽고 `RuntimeController`(실행 큐/abort 관리)를 만든다.
  - `setThinkMode(mode: unknown): Promise<void>` — (Plan 130) `#thinkModeSelect`의 `off/on/auto` 변경을 처리. 순서: mode 검증 → busy-guard(`controller.isRunning()`/`_isLooping`이면 저장 없이 `postThinkModeState()`만) → ON/AUTO는 `resolveThinkModeViewState`의 availability가 `supported`/`conditional`일 때만 허용 → `hooks.thinkMode.strategy`를 먼저 쓰고 `enabled`를 나중에 써서(부분 실패 시 OFF로 안전하게 남음) `refreshSettings()` 1회 → 모든 경로 끝에 `postThinkModeState()`로 authoritative 상태 재전송.
  - `postThinkModeState(): void` — (Plan 130) `settingsChanged` 메시지에 현재 `resolveThinkModeViewState(this.settings)`를 실어 재전송하는 헬퍼. 성공/거부/실패 모든 경로가 이걸 호출해 webview가 미확정 값을 들고 있지 않게 한다.
  - `private setMode(mode): Promise<void>` — 모드를 설정에 기록한다. (Plan 133) **`confirmAutoMode`를 먼저 통과해야** `updateConnectCodeConfig`에 닿는다. 모드를 바꾸는 세 경로(QuickPick 명령 · 웹뷰 드롭다운 `modeSelected` · 웹뷰 `pickMode` 메시지)가 모두 이 메서드로 모이므로 확인 절차를 여기 하나에 둔다.
  - `private confirmAutoMode(next): Promise<boolean>` — (Plan 133) AUTO로 **바뀌는 경우에만** modal 경고를 띄운다(이미 AUTO면 묻지 않는다 — 같은 값 재선택에 대화상자를 띄우는 것은 소음이다). 문구는 `autoModeWarning(currentUiLanguage(), permissions.defaultMode === "readOnly")`. 확인하지 않으면 설정을 쓰지 않고 `postHeaderState()`로 드롭다운을 실제 설정값으로 되돌린다 — 웹뷰 `<select>`는 사용자가 고른 순간 이미 AUTO를 가리키고 있어서, 되돌리지 않으면 화면만 AUTO인 유령 상태가 남는다.
  - `refreshSettings(): void` — VS Code 설정 변경 시 호출. 새 설정을 로드해 이전 값과 `diffSettings`로 비교하고, 헤더 상태(`settingsChanged`, `i18n:update`, `configNotice`)만 다시 post한다(대화 내용은 건드리지 않음 — `postInit()`을 다시 부르면 안 되는 이유가 주석에 명시됨: `restoreMessages`/`sessionRestored`를 재전송해 채팅이 리셋되어 보이기 때문).
  - `resolveWebviewView(view): Promise<void>` — webview 옵션/HTML을 세팅하고 메시지 리스너를 건다. 확장 호스트가 재시작된 뒤 남은 워크플로/goal/plan/multi-edit/agent 레코드를 **한 번만**(`hasReconciledStaleWorkflowsOnce`) 정리(`reconcileAllStale`, `reconcileStaleRunning`, `reconcileStaleInFlight`, `reconcileOrphaned`)하고, 그 배리어가 끝난 뒤 백그라운드 워커를 재구동(`rehydrateBackgroundTasks`)한다. 이 정리 배리어(`startupReconciliation`)는 이후 새 런이 자신의 running 레코드를 만들기 전에 반드시 기다린다(`runSinglePrompt` 참고).
  - `focusInput(): void` — webview에 `focusInput`을 post하고 `connectCode.chatView.focus` 명령을 실행.
  - `flushPendingBackgroundTasks(): Promise<void>` — 확장 `deactivate()`에서 호출되어 현재 런타임의 백그라운드 작업(예: Second Brain 캡처)이 끝나길 기다림.
  - `compilePendingBrainOnShutdown(deadlineMs = 4000): Promise<void>` — 종료 시 Second Brain의 미처리 raw 노트를 짧은 데드라인 안에서 최대한 컴파일 시도(타임아웃 시 `NotificationStore`에 기록).
  - `preserveInFlightTurnOnShutdown(deadlineMs = 2500): Promise<void>` — 확장 `deactivate()` 맨 앞에서 호출(2026-11-09 QA R3-006). 도는 턴(`inFlightTurn`)이 있으면 `requestUserStop` 으로 멈춰 실행이 자기 끝 경로로 사용자 글 · 부분 답 · 중단 표식을 한 번 저장하게 하고, 제한 시간 안에 끝나지 않으면 읽은 시점 대화 사본 + `{user: 입력}` + `appendRunInterruptionMarker` 를 `FileSessionStore.save` 로 저장한다(실행이 끝 저장을 시작했거나 끝났으면 쓰지 않음. 런타임이 이미 이 턴을 `session.messages` 에 넣었으면 — 턴 시작 때 없던 같은 글의 user 메시지로 판별 — 글을 다시 붙이지 않고, 완료된 턴이면 표식도 붙이지 않음. 실행의 끝 저장은 사본 쓰기(`shutdownSave`)가 끝난 뒤 덮는다). 도는 턴이 없으면 즉시 반환.
  - `resetChat(): Promise<void>` — 현재 세션을 히스토리로 아카이브하고 새 세션을 만든 뒤 webview에 `clearChat`/`restoreMessages`/`sessionRestored` post. 아카이브는 `preserveActiveBeforeReplacing("")`(best-effort) — 읽히지 않는 활성 파일도 `.corrupted.<ts>` 로 보관 · 복구한 뒤 덮는다(QA 2026-10-22, V-BUG-010).
  - `loadSessionById(sessionId): Promise<void>` — 세션 피커에서 과거 세션으로 전환. 실행 중이면 에러 메시지만 보내고 무시. 덮기 전에 `preserveActiveBeforeReplacing(sessionId)` — 읽히는 대화를 남기지 못하면 전환하지 않는다(V-BUG-010).
  - `private loadSession()` / `private announceSessionRecovery(store)` — 대화를 연 저장소의 `lastRecovery()` 를 읽어 `describeSessionRecovery` 한 줄로 알린다(손상 = 경고 팝업, 다른 작업 폴더 · 프로필 대화 이동 = 상태 표시줄 15초 — 여러 창이 같은 홈 `latest.json` 을 번갈아 쓰면 실행마다 일어나 팝업이면 소음이다). `postInit`(사이드바 열기) · `runSinglePrompt` · `resetChat` · `loadSessionById` 가 부른다(V-BUG-010). 기록 전환 실패 문구는 `session.switch.archiveFailed`(ko/en).
  - `private resolveContinuationPrompt(requested)` — Continue(`continuationResume` · `continueRun`)가 보낼 문구와 첨부. `setIncompleteRun` 이 실패한 실행의 질문 · 대화 id · 첨부 이미지(`IncompleteRunOrigin`)를 기억하고, 다음 실행이 쓸 대화의 id 가 **다를 때만**(프로필을 바꿔 새 대화로 넘어갔다) 질문을 첨부와 함께 다시 보낸다 — `continuationPromptFor`. 같은 대화면 종전 문구(합성 턴 · "지금 반영" 이 마지막이어도 질문을 또 쌓지 않는다 — 독립 검토 review18-ui). 실행 중이면 종전 문구(V-BUG-002).
  - `private setIncompleteRun(runId, stopReason, continuationPrompt, hint?)` — `incompleteRun` 을 보낸다. 실행의 마지막 오류가 모델 미설정이면(`isMissingModelError`) `hint: "modelMissing"` 을 실어 Continue 카드가 모델을 고르는 길을 말한다(V-BUG-003).
  - 슬래시 분기의 되돌리기: `/undo` · `/redo` 계열이면 실행 전 `session.messages` 배열과 이 명령의 `undo` 이벤트(체크포인트 id)를 잡아 두고, `undoRewindMessage` 가 세션이 **실제로** 되감겼을 때만 `sessionRestored{rewind}` 를 만든다 — `slashResult` 보다 **먼저** 보낸다(`list` · `show` · `dry-run` · 실패는 다시 그리지 않는다, V-BUG-004). 대화 런의 `finally` 는 `undoManager.commit` 이 돌려준 체크포인트 id 를 `streamEnd.checkpointId` 로 싣는다.
  - `importSettingsCommand` 는 지금 값 읽기(`config.inspect` 의 사용자 전역 값, 없으면 기본값 — 병합 값을 쓰면 저장소의 작업공간 값이 "같은 값" 으로 사용자 전역 설정에 옮겨 간다)를 넘겨 `selectApplicableSettings` 를 부르고, `rejected`(범위 밖 · 형식 오류 · 실행/경로 · 연결 · 권한 완화)를 적용하지 않는다. 확인 모달에는 `describeRejectedSettings(rejected, true)` 로 이유마다 한 줄("- 키, 키: 이유"), 결과 알림에는 한 줄로 이유별로 묶어 **키를 모두** 보고한다(V-BUG-005 · 독립 검토 · 출시 판정 리뷰).
  - Continue 기억(`activeIncompleteRunId` · `activeIncompleteInput` · `activeIncompleteHint`)은 `postInit`(웹뷰가 ready 를 다시 보낼 때)이 **덮지 않고** 같은 실행 · 안내로 다시 그리며, 세션에서 새로 세우는 것은 기억이 없을 때뿐이다. 실행이 끝을 보면(성공) 앞선 실패의 기억을 비운다(출시 판정 리뷰).
  - `exportChat(): Promise<void>` — `/export` 슬래시 명령을 내부적으로 실행.
  - `exportSettingsCommand(): Promise<void>` / `importSettingsCommand(): Promise<void>` — `SettingsPortability`(`collectSettingKeys`/`buildSettingsBackup`/`selectApplicableSettings`)로 `connectCode.*` 설정을 JSON 파일로 내보내고/불러온다. import는 대량 쓰기 동안 `_suppressSettingsRefresh`로 중간 refresh를 억제한 뒤 마지막에 한 번 `refreshSettings()`.
  - `sendPromptFromExtension(prompt): void` — 컨텍스트 메뉴(`explainSelection` 등)에서 온 프롬프트를 webview에 `injectPrompt`로 전달.
  - `pickEngineCommand`/`pickModeCommand`/`pickModelCommand`/`tuneParamsCommand`/`setApiKey`/`manageServersCommand`/`showIntegrationRoadmapCommand(): Promise<void>` — 각각 `quickpicks/*`의 피커를 열고 결과를 설정에 반영한 뒤 `refreshSettings()`.
  - `handleCommand(command: string): Promise<void>` — 구버전 호환용 명령 문자열 디스패처(`connectCode.focusChat` 등).
  - `runChatInput(input, mode = "queue", model?): Promise<string>` — **메인 진입점**. 이미 실행 중이면 `RuntimeController.submit`으로 큐에 넣고 반환. 아니면 `RunAdmissionCoordinator`로 세션 파일 기준 프로세스 간(리스) 잠금을 획득(다른 CLI/윈도우가 같은 세션을 돌리는 중이면 "Busy" 반환)하고, `DriveRecoveryLedger`를 새로 만들어 `runPromptLoop`를 실행한다.
  - `pickEngineCommand` 외 나머지는 위 표와 동일한 패턴.

**로직 설명**: `runChatInput`은 리스(lease)를 얻은 뒤 `_isLooping=true`로 표시하고 `runPromptLoop`를 호출한다. `runPromptLoop`는 `runSinglePrompt`를 반복 호출하는 while 루프로, 매 턴 뒤 다음 중 하나를 판단해 자동 이어달리기 여부를 결정한다: (1) 큐에 대기 중인 프롬프트가 있으면 그것을 다음 입력으로, (2) 직전 자동 이어달리기와 완전히 같은 답이 반복되면(no-progress) 최대 `MAX_NO_PROGRESS_RECOVERIES`회까지 회복 힌트를 주입, (3) 구조화된 `RuntimeContinuation`이나 continuation hint가 있고 `autoContinueUntilComplete`가 켜져 있으면 자동 이어감, (4) 마지막 런이 성공했으면 `runConfiguredCompletionVerifier`로 완료 검증 커맨드를 실행해 실패 시 재시도 프롬프트 주입, 성공/설정없음이면 루프 종료.

`runSinglePrompt`는 입력이 슬래시 명령(`registry.parse`) · 매직 키워드(`parseMagicKeyword`) · 미등록 워크플로 키워드(`detectUnregisteredWorkflowKeyword`) 중 하나에 해당하면 **슬래시 분기**로 들어간다: `TrustStore`를 새로 만들고 `registry.execute()`에 `SlashCommandContext`(session/stores/emit/abortSignal 등)를 넘겨 실행한 뒤, 결과가 `run` kind(순수 프롬프트 슬래시 명령의 본문)이면 `controller.queue.enqueueFront`로 되먹임한다. 그 외 일반 입력은 **런타임 분기**로 들어가 `createRuntimeEnvironment()`로 provider/tool executor/runtime을 조립하고 `environment.runtime.run()`을 실행하며, 스트리밍 이벤트를 `forwardRuntimeEvent()`로 webview에 전달한다. 두 분기 모두 종료 시 `postWorkflowStatus`로 워크플로 카드 갱신, `checkMultiEditStartNoOp`/`findUndrivenRunningPlan`으로 고아 상태 감지 후 자동 재주입, 메모리(`MemoryRecorder`) 기록, Second Brain 컴파일 트리거를 수행한다.

슬래시 `kind:"run"` 결과는 `pendingLiteralRunPrompt` 로 표시해 다음 차례에 슬래시로 다시 처리하지 않는다(BUG-001). 슬래시로 도는 실행(`slashDrivesAgentRun` — `plan-execute` · `goal` · `autopilot` · `ralph` · `ralplan` · `ultraqa`)은 `undoManager.startPrompt` 로 한 체크포인트를 열어 `mutationTracker` 로 넘기고, `finally` 에서 `commit` 해 `streamEnd.checkpointId` 로 보낸다(BUG-002).

실행 중 입력(2026-11-04 QA 묶음 B): `runChatInput` 이 `/cancel` 다음에 `answerWhileRunning(input)` 을 본다 — `/status` · `/plan-execute status` · `/goal status` 는 `activeRunSession` 을 읽어 바로 답하고(`slashResult.keepSending`), `/plan-execute pause` · `/goal pause` 는 `activeSlashDrive` 가 그 실행일 때만 `requestUserStop`, 아니면 `undefined`(대기열). `requestUserStop(reason)` 은 Stop · `cancelRun` · `/cancel` · pause 의 공통 길이다: `_userStopRequested` 를 세우고 중단한다. `runPromptLoop` 는 그 표시를 보면 `returnQueuedPromptsToInput()`(사람이 친 글을 `focusInput.restoreText` 로, 체계 항목은 버림) 뒤 루프를 끝낸다. 실패 · 중지한 실행은 저장 전에 `appendRunInterruptionMarker` 로 경계를 남긴다(자동 이어가기가 곧바로 돌면 남기지 않는다). lease 거부는 글을 `focusInput.restoreText` 로 되돌리고 TTL 을 말한다.

복구 안내(2026-11-06): 시작 정리의 store 인스턴스(`startupRecoveryStores`)의 안내도 읽고, 끊긴 실행은 체크포인트당 한 번(`noticeShownAt`) · 더 새 committed 가 없을 때만 말한다. `returnQueuedPromptsToInput` 은 Stop 시점 대기열(`_queuedAtStop`)만 되돌리고 뒤에 친 글은 그 드라이브가 실행한다. `runChatInput` 의 `typedText` 는 lease 거부 때 되돌릴 사용자 글이다.

복구 안내: `postInit` 이 활성화당 한 번 `announceInterruptedWork(session)` 을 부른다 — 시작 조정(`startupReconciliation`) 뒤 끊긴 계획 · 목표 · 끊긴 실행과 저장소 `takeRecoveryNotice` 를 `slashResult`(버튼 포함)로 보낸다. `announceSessionSaveRelocation(store)` 는 저장 뒤 `FileSessionStore.takeSaveRelocation()` 을 물어 경고한다(같은 파일 한 번, 정상 저장이면 잊는다). CLI(`CliHarness.noteSaveRelocation`)와 VS2022(웹뷰 `focusInput.notice`)도 같은 `takeSaveRelocation()` 을 읽는다(2026-11-09 R3-003). 대체 경로(`latest.json`)에 이미 있던 저장본은 물러나 쓰기 직전 `latest.json.backup.<시각>` 으로 복사돼 턴마다 덮어쓰이지 않는다(`Session.keepPriorRelocatedCopy`, 최근 5개). 세션 파일 읽기는 `AtomicFile.parseJsonStrippingBom` 으로 앞의 UTF-8 BOM 을 벗긴다(쓸 때는 BOM 없음).

`forwardRuntimeEvent(event)`는 `RuntimeEvent`의 각 타입(`text-delta`, `tool-call`, `permission-request`, `goal`, `plan`, `multi-edit`, `workflow` 등)을 `HostToWebview` 메시지로 1:1 매핑하는 큰 switch문이다(본체는 `host/RuntimeEventForwarder.ts`). QA 2026-10-22: `retry` 의 분모는 `retryTotal(attempt, message)` — 문구의 `(지금/최대)` 에서 최대를 읽고 모르면 비운다(V-BUG-006). 2026-10-22 후속(G-5(c)): 엔진의 `retry` 사건이 `maxAttempts`(RetryPolicy 결정 · ToolExecutor 의 도구 재시도)를 실으면 `retryTotalOf` 가 그것을 먼저 쓰고(현재 번호 이상인 정수일 때만), 문구 파싱은 그 필드가 없는 옛 사건의 폴백이다. 같은 날 `plan` 사건의 `detail` 은 `localizeRuntimeMessage(message, language)` 를 거친다 — 멈춤 안내(원인 · 설정 키 · `Next:` 명령)가 한국어 화면에서 영어뿐이었다(V-BUG-015). `recovery`(엔진이 받는 회복 명령)는 그대로 실려 웹뷰 `appendPlanRecoveryActions` 가 그 명령만 버튼으로 그린다. `failure.message` 도 `error` 처럼 `localizeRuntimeMessage` 로 옮겨 웹뷰가 같은 실패를 한 장으로 그린다(V-BUG-003). 순수 도우미: `host/WebviewState.ts` 의 `GENERIC_CONTINUATION_PROMPT` · `continuationPromptFor` · `isMissingModelError`, `host/SessionView.ts` 의 `undoRewindMessage` · `describeSessionRecovery`. `onWebviewMessage(message)`는 반대 방향(webview → host)의 `WebviewToHost` 메시지를 처리하는 switch/if 체인으로, prompt 전송·정지·재생성·권한/질문 응답·모드/모델 변경·세션 전환·설정 내보내기/가져오기 등을 담당한다.

권한 승인은 `createPermissionPrompter()`가 반환하는 `PermissionPrompter`를 통해 이뤄지며, webview가 보이지 않을 때는 VS Code `showQuickPick`으로 대체(둘 다 `CARD_WAIT_TIMEOUT_MS`=10분 타임아웃으로 무한 대기를 방지). 사용자 질문(`askUserQuestion`)도 동일한 패턴이다.

---

### `src/ui/VsCodeConfigWriter.ts`

**역할**: `connectCode.*` 설정을 쓸 때 실제로 적용되는 scope(user/workspace/workspaceFolder)를 자동으로 골라 쓰고, 실패 시 원인별 안내와 Workspace 설정으로의 폴백을 제공.

**주요 export**:
- `updateConnectCodeConfig(key: string, value: unknown, target?: ConfigurationScope): Promise<boolean>` — `vscode.workspace.getConfiguration("connectCode")`를 얻어 `updateVsCodeConfig`를 호출하는 래퍼.
- `updateVsCodeConfig(config, key, value, target?): Promise<boolean>` — `target`이 없으면 `autoWriteTarget(config, key)`로 현재 값이 실제로 적용되고 있는 scope를 골라 그곳에 쓴다(Plan 128 M-01: workspace가 같은 키를 정의하면 VS Code는 workspaceFolder > workspace > user 순으로 값을 해석하므로, 항상 Global에 쓰던 예전 동작은 workspace가 이미 값을 갖고 있으면 조용히 무시되는(no-op) 버그였음). 쓰기가 실패하면 에러 메시지로 "사용자 설정" 문제인지 판별해 자동으로 Workspace에 재시도(`shouldAutoWorkspaceFallback`)하고, 그래도 실패하면 `showConfigurationWriteError`로 사용자에게 선택지를 제시.
- `configurationWriteErrorMessage(key, error): string` — 사용자에게 보여줄 에러 문구 조립.

**로직 설명**: 내부 `autoWriteTarget`은 `config.inspect(key)`를 감싸 `resolveConfigWriteScope`(ConfigWriteScope.ts)에 위임하고, 알 수 없는 키/`inspect` 미지원 호스트에서는 예전 동작(Global)으로 폴백한다. 실패 원인 판별(`configurationWriteAdvice`, `shouldAutoWorkspaceFallback`)은 한국어/영어 VS Code 에러 메시지 문자열을 모두 매칭하도록 이중으로 검사한다.

---

### `src/ui/AutoModeWarning.ts`

**역할**: (Plan 133) AUTO 모드로 바꾸기 전에 보여 줄 경고 문구를 만든다. `vscode`를 import하지 않는다 — `ConfigWriteScope.ts`와 같은 이유로, 사용자가 되돌릴 수 없는 결정을 내리기 전에 읽는 유일한 설명이므로 단위 테스트로 고정할 수 있어야 한다.

**주요 export**:
- `interface AutoModeWarning { message, detail, confirmLabel }`
- `autoModeWarning(ui: UiLanguage, readOnly: boolean): AutoModeWarning` — 한국어/영어 두 벌. `detail`은 AUTO가 실제로 여는 것(파일 삭제·셸 명령·네트워크 요청·`.git`/`.env`/개인키 쓰기·작업공간 밖 명령)과 `/undo`로 되돌릴 수 **없는** 것(이미 실행된 명령·네트워크 요청), 그리고 AUTO에서도 살아 있는 안전장치(`toolAccess.disabledTools`·`/guard`·`/careful`)를 모두 적는다. `readOnly`가 true이면 "지금은 readOnly라 AUTO로 바꿔도 계속 막힌다"는 줄을 **본문 맨 앞에** 덧붙인다 — 뒤에 묻히면 없는 것과 같다.

**로직 설명**: 호출자(`SidebarChatProvider.confirmAutoMode`)가 `message`와 `detail`을 개행 둘로 이어 붙여 modal에 넘긴다. 이 저장소의 `@types/vscode`에 `MessageOptions.detail`이 없기 때문이다.

---

### `src/ui/ConfigWriteScope.ts`

**역할**: `WorkspaceConfiguration.inspect()` 결과에서 실제로 값을 써야 할 scope를 순수 함수로 결정. `vscode` 모듈에 의존하지 않아 단위 테스트가 가능하다.

**주요 export**:
- `type ConfigWriteScope = "workspaceFolder" | "workspace" | "global"`
- `interface ConfigInspection { defaultValue?; globalValue?; workspaceValue?; workspaceFolderValue? }`
- `resolveConfigWriteScope(inspection: ConfigInspection | undefined): ConfigWriteScope` — `workspaceFolderValue !== undefined` → `"workspaceFolder"`, 다음 `workspaceValue !== undefined` → `"workspace"`, 아니면 `"global"`. `defaultValue`는 의도적으로 무시(모든 선언된 키에 항상 존재하므로 이를 세면 모든 쓰기가 workspace로 갈 것). `false`/`0`/`""` 같은 falsy 값도 "설정됨"으로 취급하기 위해 `!==undefined` 비교를 사용.

---

### `src/ui/OptionalUiFeatureStatus.ts`

**역할**: 음성입력/Vim모드/이미지붙여넣기 같은 "선택적 UI 기능"이 현재 설정에서 어떤 상태(완전 동작/UI만/입력만/저하됨/비활성)인지 사람이 읽을 문장으로 계산.

**주요 export**:
- `type OptionalUiFeatureState = "disabled" | "ui_only" | "input_only" | "degraded"`
- `type OptionalUiFeatureId = "voice" | "vimMode" | "imagePaste"`
- `interface OptionalUiFeatureEntry { id; enabled; state; message }`
- `interface OptionalUiFeatureStatus { voice; vimMode; imagePaste }`
- `optionalUiFeatureStatus(settings: ConnectSettings): OptionalUiFeatureStatus` — voice는 활성 시 `"ui_only"`(호스트 UI가 음성을 텍스트로 변환해야만 런타임에 도달), vimMode는 `"input_only"`(입력 처리에만 영향), imagePaste는 `"degraded"`(설정은 켜져 있지만 provider content block이 아직 연결 안 됨)로 고정 매핑.
- `optionalUiFeatureStatusLines(settings): string[]` / `optionalUiFeatureStatusText(settings): string` — 세 항목을 줄 단위 문자열로 변환(`/ui` 슬래시 명령이 사용).

---

### `src/ui/commands/newChat.ts`

**역할**: VS Code 명령 `connectCode.newChat`의 핸들러.

**주요 export**:
- `newChat(provider: SidebarChatProvider): Promise<void>` — `provider.resetChat()`을 호출하는 5줄짜리 어댑터.

### `src/ui/commands/exportChat.ts`

**역할**: VS Code 명령 `connectCode.exportChat`의 핸들러.

**주요 export**:
- `exportChat(provider: SidebarChatProvider): Promise<void>` — `provider.exportChat()` 호출.

### `src/ui/commands/explainSelection.ts`

**역할**: 에디터에서 선택한 코드를 설명해달라는 프롬프트를 만들어 챗에 주입.

**주요 export**:
- `explainSelection(provider: SidebarChatProvider): void` — `vscode.window.activeTextEditor`에서 선택 영역 텍스트를 읽고(없거나 빈 문자열이면 조용히 return), 언어 id로 코드펜스를 만들어 `이 코드를 분석하고 설명해줘:\n\n\`\`\`lang\n...\n\`\`\`` 프롬프트를 `provider.sendPromptFromExtension()`으로 전달.

### `src/ui/commands/focusChat.ts`

**역할**: VS Code 명령 `connectCode.focusChat`의 핸들러.

**주요 export**:
- `focusChat(provider: SidebarChatProvider): void` — `provider.focusInput()` 호출.

---

### `src/ui/quickpicks/profilePicker.ts`

**역할**: 서버 프로필(엔진/URL/모델/API 키) 선택·추가·수정·삭제·관리 QuickPick 흐름 전체.

**주요 export**:
- `selectProfile(): Promise<ServerProfile | undefined>` — 현재 프로필 목록을 QuickPick으로 보여주고 고른 것을 `activeProfileId`로 저장.
- `addProfile(secrets?: ApiKeyStore): Promise<ServerProfile | undefined>` — 엔진(`openai-compat`/`anthropic`) 선택 → 이름/Base URL(`validateUrl`로 http/https만 허용)/모델 ID 입력 → (secrets 제공 시) API 키를 `secrets.setApiKey(ref, ...)`로 저장 → `profiles` 설정 배열에 추가하고 활성 프로필로 지정.
- `editProfile(secrets?: ApiKeyStore): Promise<ServerProfile | undefined>` — 기존 프로필을 골라 이름/URL/모델/API 키(선택)를 갱신.
- `removeProfile(): Promise<void>` — 최소 1개 프로필은 유지해야 하며, 삭제 대상이 활성 프로필이면 남은 첫 프로필로 전환.
- `manageProfiles(secrets?: ApiKeyStore): Promise<void>` — select/add/edit/remove 네 액션을 반복 QuickPick 루프로 노출(사용자가 Esc할 때까지).

**로직 설명**: 모든 쓰기는 `updateVsCodeConfig`/`updateConnectCodeConfig`(Plan 128 scope 자동 선택)를 거치며, 실패하면 `undefined`를 반환해 상위에서 성공 메시지를 건너뛴다. `makeId(label)`은 라벨을 슬러그화하고 `Date.now().toString(36)`을 붙여 고유 id를 만든다.

---

### `src/ui/quickpicks/modelPicker.ts`

**역할**: 활성 프로필의 사용 가능한 모델 목록을 provider에서 가져와 선택.

**주요 export**:
- `pickModel(secrets: ApiKeyStore): Promise<string | undefined>` — `ProviderFactory.create(settings, secrets)`로 provider를 만들어 `listModels()`를 호출. 실패하거나 빈 목록이면 `showInputBox`로 수동 입력을 받고, 성공하면 현재 모델을 기본 선택값으로 QuickPick 표시. 고른 모델은 `saveModel()`로 즉시 저장.

**로직 설명**: 내부 `saveModel(profile, model)`은 최신 설정을 다시 읽어(`Settings.load(cfg)`) 해당 프로필의 `model` 필드만 갱신한 배열을 `updateVsCodeConfig`로 쓴다.

---

### `src/ui/quickpicks/modePicker.ts`

**역할**: PLAN/EDIT/MULTI-EDIT/RUN/AUTO 다섯 가지 운영 모드를 고르는 QuickPick. AUTO 항목만 `$(warning)` 아이콘을 달아 목록에서 구분된다(Plan 133).

**주요 export**:
- `pickMode(current: OperationMode): Promise<OperationMode | undefined>` — 각 모드에 대해 라벨+설명(i18n)을 붙인 QuickPick을 열고 고른 `mode`를 반환(취소 시 undefined). 실제 설정 반영은 호출자(`SidebarChatProvider.pickModeCommand` → `setMode`)의 몫.

---

### `src/ui/quickpicks/paramTuner.ts`

**역할**: 생성 파라미터(temperature/topP/topK)를 QuickPick+InputBox로 조정.

**주요 export**:
- `tuneParams(): Promise<void>` — 현재 `settings.generation` 값을 보여주는 3개 항목 중 하나를 고르게 하고, 선택한 파라미터의 min/max 범위 안에서 숫자를 입력받아(`validateInput`으로 즉시 검증) `updateConnectCodeConfig(pick.key, Number(value))`로 저장.

---

### `src/ui/quickpicks/integrationRoadmap.ts`

**역할**: 통합 기능(Telegram/OAuth/OTel 등) 상태를 QuickPick으로 보여주고 전체 로드맵 마크다운을 새 문서로 연다.

**주요 export**:
- `showIntegrationRoadmap(): Promise<void>` — `integrationCapabilities()`(from `integrations/IntegrationRoadmap.js`) 각 항목을 라벨/상태/단계/요약으로 나열하는 QuickPick을 보여준 뒤, 아무 항목이나 고르면 `integrationRoadmapMarkdown()` 전체를 markdown 미리보기 문서로 연다(선택한 항목 자체는 필터링에 쓰이지 않고 단순히 "보겠다"는 확인 트리거 역할).

---

### `src/ui/quickpicks/locale.ts`

**역할**: UI 언어(ko/en) 판정과 간단한 2언어 문자열 선택 헬퍼. Webview가 아닌 QuickPick/InputBox 쪽 텍스트에 쓰인다.

**주요 export**:
- `type UiLanguage = "ko" | "en"`
- `currentUiLanguage(): UiLanguage` — `Settings.load().language`가 `"ko"`/`"en"`이면 그대로, `"auto"`면 `process.env.VSCODE_NLS_CONFIG`의 `locale`을 파싱해 `ko`로 시작하면 한국어, 아니면 영어.
- `t(ui: UiLanguage, en: string, ko: string): string` — 현재 언어에 맞는 문자열을 고르는 3항 헬퍼.
- `enabledText(ui, enabled: boolean): string` — "enabled"/"disabled" 또는 "활성화"/"비활성화".

---

### `src/ui/slashCommands/SlashCommandRegistry.ts`

**역할**: 슬래시 명령(`/foo`)과 자연어 매직 키워드(`autopilot: ...`, `ralph: ...` 등)를 실제 핸들러로 라우팅하는 레지스트리. 5500줄이 넘는 이 저장소 최대 파일로, base/session/goal/plan/extension/optional/skill 7개 카테고리에 걸쳐 90개 가까운 명령(동적 skill 루프 포함)을 등록한다. **아래는 구조 개요와 명령 일람이며, 거대 루프 핸들러(autopilot/goal/plan-execute/multi-edit) 내부는 의도적으로 다루지 않습니다 — `explan/loops/*.md`를 참고하세요.**

#### 매처와 타입

- `interface SlashCommandContext` — 핸들러에 전달되는 실행 컨텍스트. `settings`, `session`, `sessions`(FileSessionStore), `goalStore`, `planStore`, 선택적 `multiEditStore`/`workflowStore`/`undoStore`/`undoManager`/`trustStore`/`secrets`, `prompter`(PermissionPrompter), `questionHandler`, `emit`(RuntimeEvent 콜백), `abortSignal`, `cliPath`, `autonomous`(비대화형 파이프라인 여부 — 켜지면 애매성 게이트가 대화형 질문을 건너뜀), `driveLedger`(DriveRecoveryLedger).
- `type SlashCommandResult = {kind:"text";text} | {kind:"event";event:RuntimeEvent} | {kind:"run";prompt} | {kind:"error";message}` — `"run"`은 호출자가 그 프롬프트를 다시 일반 런타임에 먹이도록 하는 위임 결과.
- `type SlashCommandHandler = (args: string, context: SlashCommandContext) => Promise<SlashCommandResult> | SlashCommandResult`
- `interface SlashCommand { name; aliases?; description; usage; category; availability:{vsix;cli}; handler }`
- `colonKeyword(keyword, build)` / `spaceKeyword(aliases, build)` — `MagicKeywordSpec["match"]`를 만드는 팩토리. 각각 `키워드: 목표` 형태와 `키워드 작업` (공백) 형태를 정규식으로 매칭.
- `isKeywordSanitized(input): boolean` — 코드펜스/인라인코드/따옴표/HTML태그/URL/경로로 시작하는 입력은 매직 키워드 후보에서 제외(붙여넣은 콘텐츠 오인식 방지).
- `const MAGIC_KEYWORDS: MagicKeywordSpec[]` — `cancel`, `ralph:`, `autopilot:`, `ultrawork`(공백+콜론 두 형태; QA v60부터 짧은 별칭 `ulw`/`uw`도 두 형태 모두 — 종전에는 콜론 형태가 라우팅도 미등록 경고도 없이 채팅으로 샜다), `ralplan:`, `ultraqa:`, `ultragoal:`, `prd:`, `goal:`, `plan-execute:` 우선순위 순 배열. 각 spec은 `spawn: boolean`(루프/에이전트를 새로 띄우는지)을 가지며, 워커 컨텍스트(`CONNECT_CODE_AGENT_DEPTH>0`)에서는 `spawn` 키워드가 재귀 실행되지 않도록 건너뛴다.
- `parseMagicKeyword(input, opts?): {name;args} | undefined` — 위 매칭을 순서대로 시도하는 공개 함수.
- `const WORKFLOW_KEYWORD_PREFIXES = ["ultra","ral","autopilot","prd","omc"]` — 이 접두어로 시작하는 `word:` 형태인데 실제 매직 키워드/슬래시 명령에 해당하지 않으면 "등록되지 않은 워크플로 키워드"로 간주.
- `detectUnregisteredWorkflowKeyword(input, opts?): string | undefined` — 위 접두어 매칭 + `parseMagicKeyword`가 실패하는 경우에만 값을 반환. 일반 문장("note: ...", "참고: ...")과 구분하기 위해 접두어 목록을 의도적으로 좁게 유지.
- `unregisteredWorkflowKeywordMessage(word): string` — 등록된 모든 키워드/슬래시 명령을 안내하는 에러 문구.
- `class SlashCommandRegistry`
  - `register(command: SlashCommand): void` — `commands` Map에 이름+별칭 모두로 등록.
  - `list(): SlashCommand[]` — 이름순 정렬된 유니크 목록.
  - `parse(input): {name;args} | undefined` — `/`로 시작하는 입력만 파싱.
  - `execute(input, context, opts?): Promise<SlashCommandResult | undefined>` — `parse` 또는 `parseMagicKeyword`로 매칭 실패 시(그리고 `skipUnregisteredKeywordCheck`가 아니면) 미등록 키워드 에러를 반환. 매칭된 이름이 등록 안 돼 있으면 `.claude/commands/<name>.md`(Claude Code 호환) 파일을 시도(`tryClaudeCompatCommand`). 실행 시간을 재서 `auditSlashCommand`로 감사 로그를 남긴다(`/logs` 자체는 재귀 방지로 제외).
- `createDefaultSlashCommandRegistry(): SlashCommandRegistry` — 아래 표의 모든 명령을 등록하고 반환하는 팩토리. `SidebarChatProvider`와 CLI 하네스가 모두 호출.

#### 등록된 슬래시 명령 (카테고리별, 한 줄 요약)

**base**
- `/help` — 명령 목록/사용법 출력(`--source`/`availability` 옵션으로 vsix/cli 가용성 표시).
- `/status` — 버전/세션/프로필/모드/권한모드 + 활성 워크플로 개수 요약.
- `/version` — 버전 문자열 출력.
- `/doctor [omo-preview]` — 진단 실행(마이그레이션 미리보기 옵션).
- `/permissions [list|trust <tool> [prefix]]` — 권한 모드와 신뢰 규칙 조회.
- `/plan-first <status|approve|clear>` — 변경 전 필수 계획 게이트 상태 조회/승인/해제.
- `/omc-bench run|save|compare` — 워크플로 벤치마크 실행/기준 저장/비교.
- `/omc-setup preview|apply|status` — OMC 임포트 소스 감지/기록/상태.
- `/omc-doctor` — 읽기 전용 진단(임포트 소스, .omc 호환 상태, RUN/권한 자율성).

**session**
- `/clear` — 활성 세션 초기화.
- `/compact` — 현재 세션 컨텍스트 압축.
- `/export` — 현재 세션 내보내기.
- `/session status|list|export` — 세션 관리.
- `/undo` (별칭 `revert-run`) — 직전 AI 실행 이전으로 워크스페이스/세션 복원. 담지 못한 파일(상한 초과 등)이 끼어 있으면 복원할 수 있는 파일만 복원하고 못 한 파일을 이름과 이유로 말한다(부분 복원, 2026-10-22 QA 후속 C-BUG-002 — 종전에는 실행 전체가 빈 목록의 "blocked by conflicts:" 로 막혔다). 막는 것은 충돌뿐이고 `--force` 는 충돌(과 검증할 수 없는 파일)만 덮는다. "session restored" 는 실제로 한 일이다. 끝나지 못한(강제 종료된) 실행은 `/undo list` 에 `interrupted` 로 보이고 `/undo <id>` 로 파일을 되돌린다 — 대화는 되돌리지 않는다(C-BUG-005). 확인할 수 없는 파일(쓰다 만 파일 등)이 끼어 있으면 기본 `/undo <id>` 는 아무것도 바꾸지 않고 두 길을 안내한다: `--force` 는 그 파일까지 원본으로 덮고, `--skip-unverified` 는 나머지만 되돌린다(그 뒤 체크포인트가 `undone` 이라 건너뛴 파일은 다시 되돌릴 수 없다).
- `/undo-history` — **읽기 전용** `/undo list` 다(Plan/49 §Alias, 2026-10-22 QA 후속 C-BUG-007 — 종전에는 `/undo` 의 별칭이라 실제 되돌리기를 실행했다). 레지스트리에는 `undo` 의 별칭으로 남아 있고(호스트들이 별칭을 본래 명령으로 분류한다) `undoHandler` 가 호출된 이름(`SlashCommandHandler` 의 세 번째 인자 `invokedAs`)으로 가른다. 인자는 받지 않는다.
- `/redo` (별칭 `redo-run`) — 가장 최근에 undo한 실행을 재적용.

**goal** *(대부분 goal-family 루프 명령 — 세부 로직은 `explan/loops/*.md` 참고)*
- `/goal` — 목표를 만들고 완료까지 실행(또는 status/pause/resume/clear [goalId]/list). → **핸들러 `goalHandler`는 여기서 깊이 다루지 않음.** (Plan 131 F-11) `goalHandler`는 인자 문자열 **전체**를 하나의 커맨드 토큰으로 본다(`/goal <objective>`가 그렇게 동작한다) — 그래서 `clear <id>`는 목록에 추가하는 방식으로는 넣을 수 없고, 정확히 그 형태만 정규식으로 가로챈다. 나머지 입력의 라우팅은 그대로다.
- `/ralph` — 목표를 검증될 때까지 반복하는 영속 루프(`goal create-and-run`의 별칭, `ralph:` 키워드로도 트리거).
- `/cancel`(별칭 `cancelomc`) — 활성 자율 워크플로를 정지: goal/plan-execute/multi-edit는 `paused`(재개 가능), OMC workflow drive는 라이브(`active`+`paused`)를 모두 `cancelled`로 종료(`cancelActive`) — paused drive가 `startExclusive`를 `busy`로 막는 deadlock을 해제.
- `/ultragoal` — 루프 없이 체크포인트/핸드오프/증거만 기록하는 아티팩트 전용 goal 원장.
- `/ultraqa` — 품질 커맨드를 실행하고 결과를 증거로 캡처, 통과할 때까지(제한 횟수) 재실행. QA v60: `status` 외 하위 명령은 readOnly에서 거부한다 — 이웃 열한 개와 달리 이 표면만 막히지 않아, readOnly에서 verifier 셸 명령이 워크스페이스에 파일을 썼다(실측). `runVerifier` 자체는 그대로다(goal/plan 완료 검증기가 같은 runner를 쓰고 그 드라이브는 readOnly에서 도는 것이 설계).
- `/prd` — Ralph PRD 트래커(스토리+수용 기준, 작성자/리뷰어 분리). QA v61: 시작 시 회수(`reconcileStaleActive`)가 문서형을 건드리지 않는다 — 종전에는 CLI 호출을 넘길 때마다 PRD가 `failed`가 되어 `/prd add`부터 "No active PRD"였다(설치본 실측). QA v60: 레코드 kind가 `prd`다 — 종전에는 `ralph`를 빌려 써 `/workflow restart`가 끝난 PRD를 goal 루프로 재개했고, 조회 표면 일곱 곳이 PRD를 `ralph`로 불렀다. 디스크의 옛 레코드(`ralph`+`meta.stories`)는 계속 읽고 restart도 goal로 새지 않는다.
- `/ralplan` — 합의형 플래닝(후보안 제안→비평 라운드 채점→최선안 승인, 기각안도 기록).
- `/team` — 팀 파이프라인(team-plan→team-prd→team-exec→team-verify→team-fix).
- `/workflow resume <id>|restart <id>|list` — 워크플로 관리(같은 실행 재개 vs 새 실행).

**plan**
- `/plan-execute` — 계획을 만들고 완료까지 실행(status/list/pause/resume/clear [planId]/graph). → **핸들러 `planHandler`(`/plan-execute`)는 여기서 깊이 다루지 않음.** (Plan 131 F-11) `list`는 `knownCommand`에 없어서 **plan 생성 분기로 새고 있었다** — objective가 문자열 `"list"`인 계획이 만들어져 실행됐다. 이제 read-only 분기로 처리되며 세션의 record 목록과 비종결 누적 경고를 낸다.
- `/autopilot` — intake→ralplan→execution→ralph→ultraqa→report 전 구간 자율 파이프라인(`autopilot:` 키워드로도 트리거). → **핸들러 `autopilotHandler`는 여기서 깊이 다루지 않음.**
- `/multi-edit` — multi-edit 오케스트레이션 관리(focused/parallel 모드 포함). → **핸들러 `multiEditHandler`는 여기서 깊이 다루지 않음.**
- `/ultrawork` — 목표에 대해 multi-edit 오케스트레이션을 시작(ultrawork 키워드의 슬래시 형태 — 내부적으로 동일한 `multiEditHandler` 경로).

**extension**
- `/hud` — 모드/프로필·모델/권한·RUN/활성 goal·plan·multi-edit·OMC 워크플로 압축 상태줄.
- `/omc` — `/omc <sub> [args]`로 OMC 하위 명령 디스패치(인자 없으면 하위 명령 목록).
- `/skill` — 생성된 skill 리뷰 아티팩트: add/learn/list/inspect/promote/disable(자동 활성화되지 않음). QA v60: 이름 정규화가 유니코드 글자·숫자를 남긴다(`\p{L}\p{N}`, NFC) — 종전 `[^a-z0-9]`는 순수 한글 이름을 거부하고 `배포-check`를 조용히 `check`로 저장했다. 정규화로 이름이 실제로 바뀌면 그 사실을 응답에 적는다.
- `/skillify` — 재사용 패턴을 생성-skill 리뷰 아티팩트로 캡처(`/skill add`의 별칭).
- `/notepad` — 압축-내성 메모리: read/priority/working/manual/prune/stats.
- `/project-memory` — 영속 프로젝트 메모리: read/note/directive/stats.
- `/trace` — 워크플로 증거 트레이스: summary/timeline.
- `/logs` — 실행 로그: tail/search/run/stats/prune.
- `/notify` — 알림: list/emit/dispatch/clear.
- `/state` — 워크플로 상태 어댑터: list-active/status/read/clear.
- `/shared-memory` — 범위별 key-value 저장소: write/read/list/delete/cleanup.
- `/release` — 릴리스 헬퍼: draft(체크리스트+체인지로그)/lint(커밋 트레일러 조언). 파괴적 배포는 하지 않음.
- `/deepinit` — 에이전트 문서(AGENTS.md 등) 재생성 추적: status/track/check.
- `/code-check` — 경량 코드 품질 체크: comments/task-size.
- `/wiki` — 로컬 마크다운 위키: ingest/query/lint.
- `/session-search` — 세션 트랜스크립트에서 검색어로 세션+발췌 검색.
- `/rate-limit` — 레이트리밋 대기: check/wait/status/resume/cancel.
- `/hooks` — OMC 훅 라이프사이클(11개 이벤트): list/active/fire. QA v60: 상태 표기가 카탈로그의 자기 정의("디스패치 AND 등록된 훅 1개 이상")를 따른다 — 등록이 0인 `PreToolUse`·`PostToolUseFailure`가 `partial`로 내려가 `active`는 8→6. `fire`의 문구도 알림 로그 기록 여부를 말하는 것임을 분명히 한다(배선 상태로 읽히던 오독).
- `/omc-agents` — OMC 에이전트 카탈로그(29개 역할): list/category/tier.
- `/brain` — Second Brain 위키: status/save/search/vsearch/wikify/cleanup/reindex/list/topology/graph.

**optional** *(기본 OFF)*
- `/ccg` — 합의형 어드바이저(복수 advisor 병렬 질의 + 합성 아티팩트 기록). QA v60: Windows에서 `.cmd` 심으로 깔린 어드바이저 CLI를 찾지 못하던 것을 고쳤다. QA v61: 그 폴백이 한글 질문을 깨뜨려, 메타문자가 없으면 Node가 직접 `cmd.exe /c`를 띄우고(UTF-16 전달) 메타문자가 있으면 안전한 PowerShell 경로로 돌아간다. 없는 명령 판정은 PATH+PATHEXT 직접 탐색이다.
- `/ask` — 단일 provider 어드바이저(레닥션된 요청 아티팩트 기록, 외부 실행은 옵트인).
- `/python` — 워크스페이스 안에서 코드 실행(timeout/output 상한 있는 Python REPL).
- `/ui` — 선택적 UI 기능 상태 표시(voice/vimMode/imagePaste — `OptionalUiFeatureStatus.ts` 사용).
- `/telegram`, `/otel`, `/oauth` — 각 통합의 상태 표시.

**skill** *(gstack 통합, `registerGstackSkillCommands`가 동적으로 등록)*
- `/gstack status|list` — 로드된 gstack skill과 통합 상태.
- `/careful [on|off|status]` — 셸 액션에 대해 careful 권한 프롬프트 활성화.
- `/freeze <path>` — 이번 세션의 Edit/Write 도구를 특정 경로로 제한.
- `/unfreeze` — 세션 freeze 범위 해제.
- `/guard [path]` — careful + freeze를 함께 켜는 단축 명령.
- `PURE_PROMPT_SKILLS` 배열(office-hours, plan-ceo-review, plan-eng-review, plan-design-review, review, investigate, document-release, design-consultation, retro) — 각각 `/이름` 슬래시 명령으로 등록되어 gstack skill 프롬프트를 실행.
- `BROWSE_BACKED_SKILLS` 배열(browse, qa, qa-only, benchmark, canary, design-review, setup-browser-cookies) — browse 지원이 있을 때만 동작하는 선택적 skill.
- `DEPLOY_SKILLS` 배열(ship, land-and-deploy, setup-deploy) — 선택적 릴리스 skill.
- `/upgrade`(별칭 `gstack-upgrade`) — 명시적으로 켰을 때만 동작하는 업그레이드 skill.

#### 거대 루프 핸들러 (포인터만)

- `autopilotHandler` (2240~2631행 부근) — intake/ralplan/execution/ralph/ultraqa/report 스테이지 전체를 구동하는 상태 머신. **`explan/loops/autopilot.md`에서 상세히 다룹니다.**
- `goalHandler` (1232행~) — `/goal`의 create/status/pause/resume/approve/clear/list 서브커맨드와 goal 루프 시작. **`explan/loops/*.md`를 참고하세요.**
- `planHandler` (`/plan-execute`, 4123행~) 및 `runPlanLoop`(4524행~) — 계획 생성/단계 실행/승인 게이트. **`explan/loops/*.md`를 참고하세요.**
- `multiEditHandler` (`/multi-edit`, `/ultrawork`, 4918행~) — 서브에이전트 병렬 오케스트레이션 시작/상태/재시도. **`explan/loops/*.md`를 참고하세요.**

(같은 급의 다른 goal-family 핸들러 — `ralphHandler`, `ultragoalHandler`, `ultraqaHandler`, `prdHandler`, `ralplanHandler`, `teamHandler`, `workflowManagementHandler` — 도 위 표의 한 줄 설명 이상으로는 다루지 않습니다.)

#### 소규모 재사용 유틸 (직접 문서화)

- `applyAmbiguityGate(objective, scope: "plan"|"goal", context): Promise<{objective; proceed}>` — `/plan-execute`·`/goal`이 분해(decompose)하기 전에 애매성 확인 게이트(또는 게이트가 꺼져 있으면 레거시 `confirmDecomposition` 확인)를 적용. 판단 불가능한 모든 경로(게이트 비활성/범위 불일치/비대화형인데 `skipOnNonInteractive`/secrets 없음)는 **fail open** — 항상 진행할 objective를 반환해 파이프라인이 멈추지 않게 한다. 자율 컨텍스트(`context.autonomous`)에서는 `allowAutonomousInterview`가 허용하지 않는 한 즉시 통과.
- `checkMultiEditStartNoOp(store, sessionId, settings): Promise<string | undefined>` — 방금 끝난 턴이 multi-edit 시작 턴(`pendingStartCheck`)인데 태스크를 0개 띄웠다면(내레이션만 하고 실제 도구 호출 없음) 첫 실패는 강제 도구 호출 재시도 프롬프트를 반환하고, 두 번째도 실패하면 plan을 `failed`로 표시. `SidebarChatProvider.runSinglePrompt`가 매 턴 뒤 호출.
- `planAutoResumeGate(plan: PlanRecord): SlashCommandResult | undefined` — 자동 재개 경로(`/workflow resume`, 시작 시 재조정 드라이브)에서 리뷰 대기 단계나 `pendingGate`(비재실행 가능 kind)가 있으면 에러를 반환해 무단 재실행을 막는다. 재실행 가능한 kind(예: `unknown-after-crash`)는 게이트를 지우고 통과.
- `goalResumeGate(goal): SlashCommandResult | undefined` / `goalPauseReasonToGateKind(reason, pendingReviewApproval): PendingGateKind` — goal 쪽의 동일한 재개-게이트 로직. `decideGateTransition`(공유 리듀서)으로 plan 쪽과 동일한 규칙을 재사용.
- `workflowProgressEmitter(wf, store, base?, throttleMs?, onPlanCreated?): (event: RuntimeEvent) => void` — 오래 걸리는 실행/ralph 스테이지 동안 워크플로 카드가 멈춘 것처럼 보이지 않도록, 모든 이벤트를 그대로 전달하면서 `plan`/`goal`/`status`/권한·질문 대기 이벤트를 `wf.meta.currentDetail`+`heartbeatAt`에 스로틀 저장(5초)하는 데코레이터.
- `planWasStoppedByUser(plan)` / `goalWasStoppedByUser(goal)` — paused 상태가 사용자 취소인지 실행 오류인지 이벤트 로그에서 판별.
- `classifyAutopilotExecution(plan): "completed"|"paused"|"failed"` — paused를 기본적으로 재개 가능으로 분류하되, 연속 pause 캡을 소진했으면 failed로 강등.
- `autopilotFailureSuggestsGitInit(plan): boolean` — 실패 이벤트에 git/worktree/delegate 관련 문구가 있을 때만 "git init" 힌트를 붙이도록 제한.
- `repeatedAutopilotFailureMessage(store, sessionId, objective): Promise<string | undefined>` — 같은 objective가 같은 실패 지문(fingerprint)으로 2회 이상 연속 실패하면 재시작을 멈추고 원인을 요약.
- `selectFreshlyCreatedPlan(plansAfter, sessionId, beforeIds)` / `planIdFromHandlerResult(result)` / `goalIdFromHandlerResult(result)` — 파이프라인이 "방금 만든" plan/goal을 세션의 최신 것이 아니라 정확히 이번 실행이 만든 것으로 특정하기 위한 헬퍼.
- `slashHelpText(commands, opts)` — `/help` 출력 조립(카테고리별 그룹, `--source` 옵션으로 vsix/cli 가용성 표시).
- `stripQuotes`, `redactSecrets`, `truncateText`, `extractByFlag`, `normalizeScore`, `resolveWorkflowStore`, `auditSlashCommand` — 각 핸들러가 공유하는 소규모 문자열/스토어 헬퍼(따옴표 제거, 시크릿 마스킹, 텍스트 자르기, `--by=` 같은 플래그 추출, 점수 문자열 정규화, 컨텍스트에 workflowStore가 없을 때 워크스페이스 기준 기본 스토어 생성, 슬래시 명령 실행 감사 로그).

### QA1029 T4 (2026-10-29) — 모드 출처 · 복원 표시

- **`ConfigWriteScope.effectiveSettingSource(inspection, effective)`:** 효력 값과 같은 층을 위에서부터 찾는다. 결과는 `{ source: workspaceFolder|workspace|user|default, workspaceIgnored }` 다.
  - `workspaceIgnored`: 작업공간 값이 있지만 효력 값과 다르다(가드가 버렸다).
- **`workspaceWriteNotice(key)`:** 작업공간 층에 실제로 썼을 때 알리는 문구다.
- **`SidebarChatProvider.setMode`:** 쓰기가 거절되면 `postHeaderState()` 로 효력 값을 다시 보낸다(VSCODE-BUG-003). 작업공간 층에 쓰면 위 알림을 띄운다. `modeState` · `init` · `settingsChanged` 는 `modeSource` 를 싣는다.
- **lease 상실:** 콜백은 `controller.abort(error)` 로 사유를 싣는다(VSCODE-BUG-002, T1 인계).
- **`host/SessionView.displayMessages`:** 대기열 묶음(`QueuedPromptContext.QUEUED_BATCH_HEADER`)은 `queuedPromptBatchItems` 로 사람이 친 지시들로 되살린다. 도구 호출은 `{ role: "tool", content: 이름, toolStatus }` 한 줄씩 남긴다(VSCODE-BUG-009). 결말은 같은 id 의 `tool` 결과로 판정한다: 실패는 `{error, result?}` 모양, 결과 없음은 `interrupted`.
- **`host/SessionView.planTranscriptMessages(input, event)` · `appendPlanTranscript(store, sessionId, input, event)` (QA1029 VSCODE-R2-002):** 슬래시 결과가 계획 사건(`type: "plan"`, `phases` 있음)이면 사람이 친 명령(user)과 결말 요약(assistant: `Plan <status> — <목표>`, `1) [status] 제목` 최대 20줄, 마지막 안내) 두 줄을 만든다. `appendPlanTranscript` 는 **저장본을 다시 읽어**(`store.load()`) 같은 대화 id 일 때만 덧붙여 저장하고, 실패는 `false`. `SidebarChatProvider` 의 슬래시 갈래가 `slash.kind === "event"` 일 때 부른다 — 슬래시 갈래는 그 전까지 대화 파일에 아무것도 남기지 않아 다시 연 창에서 계획 실행이 사라졌다(1.7.3 부터 같음).
- **`host/RuntimeEventForwarder.toolErrorWasNotRun(event)` (QA1029 VSCODE-R2-001 · VSCODE-BUG-011):** `tool-error` 가 구조화 결과 없이 `policyDenied` 이거나 실행 전 문구(`Tool '…' was not run:` · 실행 프로필 · `CAPABILITY_NOT_AVAILABLE:` · `Tool pre-hook failed:` · Plan First · `Invalid … input:`)면 참 — 번역 전 원문으로 본다. 참이면 `toolEnd.result.refused: true`.

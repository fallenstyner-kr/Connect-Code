# Entrypoints

VS Code 확장과 CLI가 실제로 초기화되는 두 진입점 구현 파일(`src/extension.ts`, `src/cli.ts`)을 다룬다. 루트의 `extension.ts`/`cli.ts`는 이 파일들을 재-export/재-import하는 shim일 뿐이며, 그 문서는 `01-root-files.md`에서 다룬다.

### `src/extension.ts`

**역할**: VS Code 확장의 실제 activate/deactivate 진입점 구현. 사이드바 웹뷰 프로바이더 등록, `connectCode.*` 커맨드 핸들러 연결, 설정 변경 감지, 확장 종료 시 백그라운드 작업 정리를 담당한다.

**주요 export**:
- `activate(context: vscode.ExtensionContext): void` — `VsCodeSecretStore`와 `SidebarChatProvider`를 생성해 모듈 스코프 `provider` 변수에 저장하고, `vscode.window.registerWebviewViewProvider(SidebarChatProvider.viewId, provider, { webviewOptions: { retainContextWhenHidden: true } })`로 웹뷰를 등록한다. 이어서 `connectCode.newChat`/`exportChat`/`explainSelection`/`focusChat`/`pickMode`/`pickEngine`/`pickModel`/`tuneParams`/`setApiKey`/`manageServers`/`showIntegrationRoadmap`/`selectSecondBrainFolder`/`selectConfigPath`/`exportSettings`/`importSettings` 15개 커맨드를 `vscode.commands.registerCommand`로 등록한다. `newChat`/`exportChat`/`explainSelection`/`focusChat`는 `ui/commands/*`의 전용 핸들러 함수(각각 `newChat(provider)` 등)를 호출하고, 나머지는 `provider`의 대응 메서드(`pickModeCommand`, `pickEngineCommand`, `pickModelCommand`, `tuneParamsCommand`, `setApiKey`, `manageServersCommand`, `showIntegrationRoadmapCommand`, `selectSecondBrainFolder`, `selectConfigPath(path, kind)`, `exportSettingsCommand`, `importSettingsCommand`)를 호출한다. `vscode.workspace.onDidChangeConfiguration` 리스너가 `event.affectsConfiguration("connectCode")`를 감지하면 `provider?.refreshSettings()`를 호출한다. 모든 disposable은 `context.subscriptions`에 push된다.
- `deactivate(): Promise<void>` — 확장 host가 내려가기 전 순서대로 3단계 정리를 수행한다: (1) `provider?.flushPendingBackgroundTasks()`로 Second Brain raw capture 등 진행 중이던 best-effort 백그라운드 작업이 끝나도록 대기(Plan 108 P2-3 주석), (2) `provider?.compilePendingBrainOnShutdown()`으로 방금 flush된 raw note를 컴파일 시도(Plan 110/111 B-5/P2-1 주석 — 내부적으로 시간이 제한되어 teardown을 지연시키지 않으며, 끝나지 못한 작업은 다음 시작 시 재개됨), (3) `flushBashChildRegistry({ includeRunning: true })`로 bash 도구가 spawn한 잔여 자식 프로세스를 reap(Plan 109/111 Z-A/Z-5 주석). `includeRunning` 은 deactivate 가 실행을 중단하지 않고 내려가 아직 도는 명령의 timeout/abort 경로가 더는 돌지 않기 때문이다 — 그때도 뿌리 PID 는 생성 시각이 맞을 때만 죽인다(종합 QA 2026-10-17, H-3 · 07-tools 참고). 마지막에 모듈 스코프 `provider`를 `undefined`로 리셋한다.
  - 2026-11-09 QA R3-006: 위 3단계보다 **먼저** `provider?.preserveInFlightTurnOnShutdown()` 을 부른다(도는 턴이 없으면 즉시 반환, 있으면 최대 2.5초). 턴을 멈춰 그 사용자 글 · 중단 표식을 세션에 남기고, 끝나지 않으면 사본을 저장한다 — 창을 닫을 때 진행 중이던 입력이 사라지던 것(BUG-016 의 정상 종료판)을 막는다. 상세는 13-ui-core.
- `loadSettingsForTests(): ReturnType<typeof Settings.load>` — 테스트 전용 헬퍼로 `Settings.load()`를 그대로 호출해 반환한다.

**로직 설명**: 모듈 스코프에 단일 `let provider: SidebarChatProvider | undefined`를 두어 activate와 deactivate 사이의 유일한 상태로 사용한다(멀티 인스턴스를 가정하지 않음). 커맨드 콜백은 대부분 `provider &&` 또는 `provider?.` optional chaining으로 activate 이전/deactivate 이후의 호출을 방어적으로 처리한다. 이 파일 자체는 얇은 배선(wiring) 계층이며, 실제 채팅/설정/명령 로직은 `SidebarChatProvider`와 `ui/commands/*`에 위임되어 있다.

### `src/cli.ts`

**역할**: CLI 프로세스의 실제 진입점. `src/cli/main.ts`의 `main()`을 호출하고, 그 Promise가 reject되면 최상위 오류를 stderr로 출력한 뒤 종료 코드를 설정하는 최종 안전망 역할을 한다.

**주요 export**: 없음(모듈이지만 명시적 export 없이 실행 시 부수효과만 있음).

**로직 설명**: `main(process.argv.slice(2))`를 호출해 커맨드라인 인자(`node`/스크립트 경로 2개를 제외한 나머지)를 그대로 넘긴다. Promise가 reject되면 `.catch((error) => { ... })`에서 `error instanceof Error ? error.message : String(error)`를 `process.stderr.write`로 출력하고 `process.exitCode = 1`을 설정한다. `main()` 내부에서 개별 커맨드 실패 시 이미 `process.exitCode`를 설정하는 정상 경로와는 별개로, `main()` 자체가 throw/reject하는 처리되지 않은 예외(인자 파싱 이전 단계의 치명적 오류 등)를 잡아내는 최종 catch-all이다.

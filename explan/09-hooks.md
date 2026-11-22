# Engine Hooks (src/engine/hooks/)

`src/engine/hooks/`는 대화 실행 루프(`ConversationRuntime`)와 도구 실행기(`ToolExecutor`)가 정해진 지점마다 호출하는 확장점(hook) 파이프라인이다. 라이프사이클은 크게 네 가지 "핵심" 이벤트 — 사용자 프롬프트 제출 시(`userPromptSubmit`), 도구 호출 직전(`preToolUse`)/직후(`postToolUse`), 한 run이 끝날 때(`stop`) — 와 여섯 가지 "확장" 이벤트(`sessionStart`/`sessionEnd`/`postToolUseFailure`/`subagentStart`/`subagentStop`/`preCompact`, Plan 55 §6)로 나뉜다. 각 hook은 컨텍스트 주입(`inject`), 도구 결과 치환(`replaceResult`), 재시도 예산이 있는 구조화된 continuation 중 하나 이상을 `HookResult`로 반환할 수 있고, `HookRegistry`가 등록/비활성화 여부를 관리하며 `HookExecutor`가 개별 타임아웃과(확장 이벤트의 경우) 바이트 상한·aggregate deadline을 적용해 실제로 실행한다. hook은 모두 best-effort다 — 개별 hook이 던진 예외나 타임아웃은 `HookExecutor`가 잡아 상태 이벤트로만 남기고, 나머지 hook과 run 자체는 계속 진행된다.

## Root Files

### `src/engine/hooks/types.ts`

**역할**: 모든 hook의 계약(이벤트 종류, 컨텍스트 shape, 실행 결과 타입)을 정의하는 타입 전용 모듈.

**주요 export**:
- `type HookEventType` — `"userPromptSubmit" | "preToolUse" | "postToolUse" | "stop"` 4개 핵심 이벤트와, Plan 55 §6에서 추가된 확장 이벤트 `"sessionStart" | "sessionEnd" | "postToolUseFailure" | "subagentStart" | "subagentStop" | "preCompact"`.
- `interface HookContext { runId, settings }` — 모든 컨텍스트의 베이스.
- `interface UserPromptSubmitContext extends HookContext { prompt, messages, runPurpose?, sessionId? }` — `runPurpose`(Plan 69)는 plan-decomposition/plan-phase 같은 오케스트레이션 내부 run을 hook이 건너뛸 수 있게 하고, `sessionId`(Plan 115)는 `RunHistoryContextHook`이 "같은 세션의 직전 run"을 우선하게 한다.
- `interface PreToolUseContext extends HookContext { toolName, toolInput, toolCallId? }`
- `interface PostToolUseContext extends HookContext { toolName, toolInput, result, ok, toolCallId?, permission? }` — (Plan 171 §7) `toolCallId` 는 그 도구 호출, `permission` 은 이 호출에 승인이 있었을 때 `{ decision, source }`(`user` · `stored-rule` · `auto-policy`).
- `interface StopContext extends HookContext { prompt, continuation?, stopReason, text, sessionMessages, sessionId?, summarize?, registerBackgroundTask?, runPurpose?, emit? }` — `summarize`는 런타임이 제공하는 선택적 LLM 요약기(Second Brain capture용), `registerBackgroundTask`는 stop hook이 run 종료를 기다리지 않고 fire-and-forget 작업을 등록하는 sink(없으면 호출부가 inline await), `emit`은 hook이 캡처/스킵/실패 상태를 스트리밍으로 알릴 수 있는 콜백(Plan 108 P1-1).
- `interface LifecycleHookContext extends HookContext { event, detail?, workspaceRoot? }` — sessionStart/sessionEnd/preCompact 등 확장 이벤트용 범용 컨텍스트. `workspaceRoot`는 sessionStart hook이 `NotificationStore`에 기록할 때 필요(Plan 108 P1-2).
- `type HookInjectKind = "retrieval" | "memory" | "other"`, `interface HookInjectItem { hookId; kind; text; protected? }` — (Plan 167 F-03) userPromptSubmit 주입의 **항목**. 송신 전 예산 게이트가 넘칠 때 `retrieval` → `memory` 순으로 항목 하나씩만 뺄 수 있게 종류를 붙인다. `other`(규칙 · 프로젝트 지시 · thinking 지시 등)와 `protected` 는 빼지 않는다.
- `interface HookResult { inject?, injectKind?, injectProtected?, continuation?, replaceResult? }` — `injectKind`/`injectProtected`(Plan 167 F-03)는 `inject` 의 종류와 비축소 표시다(없으면 `other`). 그 밖에: `inject`는 다음 메시지에 붙일 텍스트, `continuation`은 재시도 예산이 있는 구조화된 상태(`RuntimeContinuation`), `replaceResult`는 postToolUse에서만 의미 있는 tool 결과 치환.
- `interface ConnectHook<T extends HookContext = HookContext> { readonly id, readonly event, run(context: T): Promise<HookResult | undefined> }` — 모든 hook 구현체가 만족해야 하는 최소 인터페이스.

**로직 설명**: 타입만 있고 로직은 없다. `HookResult`의 세 필드(inject/continuation/replaceResult)가 이 모듈의 핵심 계약이며, 어떤 이벤트에서 어떤 필드가 실제로 의미를 갖는지는 `HookExecutor`의 각 실행 메서드가 결정한다(예: `replaceResult`는 `runPostToolUse`만 읽고 다른 메서드는 무시).

### `src/engine/hooks/HookRegistry.ts`

**역할**: hook 인스턴스를 등록하고, 이벤트별로 조회하며, 사용자가 개별 hook을 비활성화했는지 판정하는 단순 저장소.

**주요 export**:
- `class HookRegistry`
  - `register(hook: ConnectHook): void` — 내부 배열에 push. 등록 순서가 곧 실행 순서(별도 우선순위 개념 없음).
  - `getByEvent<T extends HookContext>(event: HookEventType): ConnectHook<T>[]` — `event` 필드로 필터링.
  - `isDisabled(hookId: string, settings: ConnectSettings): boolean` — `settings.hooks.disabled` 배열에 정확히 그 `hookId`가 있거나, 와일드카드 `"*"`(전체 비활성화 sentinel)가 있으면 true.
  - `runLifecycle(event, context: LifecycleHookContext): Promise<HookResult[]>` — 해당 이벤트의 비활성화 아닌 hook을 등록 순서대로 순차 `await`하며 결과를 수집.
  - `count(): number`

**로직 설명**: `isDisabled`는 하드코딩된 두 조건(정확한 ID 매치 또는 `"*"`)만 검사하는 단순 `includes` 체크다. `runLifecycle`은 타임아웃/aggregate deadline/byte cap이 전혀 없는 가장 단순한 dispatch 루프이며, `test/hooks.test.ts`가 이 메서드를 직접 호출해 레지스트리 자체를 단위 테스트한다. 다만 프로덕션 호출부(`ConversationRuntime`, `index.ts`의 `runSessionLifecycle`)는 전부 `HookExecutor.runLifecycle`을 사용하고, `HookExecutor.runLifecycle`은 `HookRegistry.runLifecycle`을 호출하는 대신 `getByEvent`/`isDisabled` 원시 연산 위에 타임아웃·상한 로직을 더해 자체 재구현한다(아래 HookExecutor 항목 참고) — 즉 `HookRegistry.runLifecycle`은 실제 런타임 실행 경로에서는 쓰이지 않고, 테스트 전용 경량 버전으로 남아 있다.

### `src/engine/hooks/HookExecutor.ts`

**역할**: 4개 핵심 라이프사이클 이벤트(userPromptSubmit/preToolUse/postToolUse/stop)와 확장 라이프사이클 이벤트를 실제로 hook에 dispatch하는 실행기. 개별 hook 타임아웃, 도구 실패 시 `postToolUseFailure` 부가 dispatch, 그리고 Plan 121 §3.8(RC-23)의 hook별 바이트 상한/aggregate deadline을 담당한다.

**주요 export**:
- `interface PostToolUseResult { replaceResult?, injects: string[] }`
- `interface StopHookResult { injects: string[], continuations: NonNullable<HookResult["continuation"]>[] }`
- `interface HookContribution { hookId, contributionId, digest, content, classification: "auxiliary" }` — Plan 121 §3.8(RC-23)에서 추가. `runLifecycle` 결과의 각 항목이 익명 문자열이 아니라 어느 hook이 만들었는지(`hookId`), 내용 해시(`digest`, sha256 앞 16 hex), 그리고 항상 `"auxiliary"`로 고정된 `classification`(이 내용은 배경 컨텍스트일 뿐 사용자 지시가 아니다, Plan 120 §8.1)을 함께 지닌다.
- `class HookExecutor`
  - `constructor(private readonly registry: HookRegistry)`
  - `runUserPromptSubmit(ctx: UserPromptSubmitContext, emit): Promise<HookInjectItem[]>` — 활성화된 모든 userPromptSubmit hook을 순차 실행, 각각 hook 타임아웃(`hookTimeoutMs`) 내에 끝나야 하며 `inject`만 모아 **항목 배열**(`{ hookId: hook.id, kind: injectKind ?? "other", text, protected? }`)로 반환(Plan 167 F-03 — 종전엔 `string[]`). 종류를 말하는 훅은 Second Brain 컨텍스트 훅 · RunHistory 컨텍스트 훅(`retrieval`)과 MemoryContext 훅(`memory`)뿐이다. 예외/타임아웃은 `emit`으로 `[hook:${id}] ...` status 이벤트를 보내고 다음 hook으로 계속 진행.
  - `runPreToolUse(ctx: PreToolUseContext, emit): Promise<void>` — 반환값 없음(주석: cannot affect PermissionPolicy outcome). 부수효과 전용.
  - `runPostToolUse(ctx: PostToolUseContext, emit): Promise<PostToolUseResult>` — inject 수집 + 마지막으로 `replaceResult`를 반환한 hook의 값으로 덮어씀(여러 hook이 replaceResult를 주면 나중 hook이 이김). `ctx.ok === false`이면 추가로 `postToolUseFailure` 라이프사이클 이벤트를 별도 dispatch(Plan 55 §6) — 기본 등록된 hook이 없어 현재는 no-op이지만 확장 지점으로 존재.
  - `runStop(ctx: StopContext, emit): Promise<StopHookResult>` — inject와 `continuation` 둘 다 수집(여러 stop hook이 각자 다른 `kind`의 continuation을 동시에 반환할 수 있다).
  - `runLifecycle(ctx: LifecycleHookContext, emit): Promise<HookContribution[]>` — 확장 이벤트 dispatch. 두 겹 방어가 있다: ① 개별 hook의 inject가 `MAX_CONTRIBUTION_BYTES`(16 KiB)를 넘으면 잘라내지 않고 통째로 drop(hook-ID를 포함한 진단 emit); ② dispatch 전체에 `perHookTimeoutMs * 4`(`LIFECYCLE_AGGREGATE_TIMEOUT_MULTIPLIER`)의 aggregate deadline을 걸어, 데드라인을 이미 넘긴 뒤에 시작하려는 hook은 실행 자체를 skip한다(개별 hook의 `withTimeout`은 유지하되 "남은 시간"과 `perHookTimeoutMs` 중 작은 값을 씀).
- `withTimeout<T>(promise, ms): Promise<T>` (비export) — `Promise.race`로 시간 초과 시 reject하는 헬퍼.
- `contributionDigest(content): string` (비export) — sha256 앞 16 hex.
- `hookTimeoutMs(ctx): number` (비export) — `ctx.settings.hooks.timeoutMs`가 유한한 양수면 그 값, 아니면 `DEFAULT_HOOK_TIMEOUT_MS`(5000ms).

**로직 설명**: 네 개의 핵심 실행 메서드(`runUserPromptSubmit`/`runPreToolUse`/`runPostToolUse`/`runStop`)는 모두 같은 패턴을 반복한다 — `registry.getByEvent(event)`로 후보를 가져오고, `registry.isDisabled(hook.id, settings)`로 걸러내고, `withTimeout(hook.run(ctx), timeoutMs)`으로 실행하고, 실패하면 `emit`으로만 알리고 다음 hook으로 넘어간다(한 hook의 실패/타임아웃이 나머지 hook이나 run 자체를 막지 않는다). `runPostToolUse`는 도구 실패 시 추가로 `postToolUseFailure` 라이프사이클을 dispatch하는 유일한 메서드다. `runLifecycle`은 이 패턴에 두 가지 상한(byte cap, aggregate deadline)을 더 얹은 버전으로, `HookRegistry`가 노출하는 `getByEvent`/`isDisabled` 원시 연산 위에 독자적으로 재구현되어 있다(`HookRegistry.runLifecycle`을 호출하지 않는다). `ConversationRuntime.runPreCompactHook()`(호출부, hooks/ 폴더 밖)이 `preCompact` 이벤트로 이 메서드를 호출한 뒤 반환된 `HookContribution[]`에서 `.content`만 `.map()`으로 뽑아 기존 `ContextCompactor`의 `auxiliaryContext: string[]` 계약을 그대로 유지한다(Plan 121 §3.8 주석: hook 반환 shape이 넓어졌다고 compactor의 요청 shape까지 넓히지 않고 호출부에서 flatten).

### `src/engine/hooks/index.ts`

**역할**: 기본 hook 레지스트리 조립(어떤 hook을 어떤 설정 조건에서 등록할지)과, 세션 시작/종료 시점에 라이프사이클 이벤트를 발화하는 헬퍼 함수 제공. `HookRegistry`/`HookExecutor`와 `types.ts`의 타입들을 이 폴더의 공개 진입점으로 재노출한다.

**주요 export**:
- (재노출) `HookRegistry`, `HookExecutor`, `HookEventType`, `HookContext`, `UserPromptSubmitContext`, `PreToolUseContext`, `PostToolUseContext`, `StopContext`, `LifecycleHookContext`, `HookResult`, `ConnectHook`.
- `createDefaultHookRegistry(settings: ConnectSettings, workspaceRoot: string): HookRegistry` — 아래 로직 설명 참고.
- `runSessionLifecycle(workspaceRoot, settings, event: "sessionStart" | "sessionEnd", runId = "session", sessionId?, journal = { contextStoreHost?, workspaceExplicit? }): Promise<void>` — (Plan 171 §6.3) `sessionId` 가 있고 저장소 · 저널이 켜져 있으면 `sessionEnd` 가 session-end 체크포인트를 만든다(상태가 직전과 같으면 만들지 않는다, 작업자 `--context-store-disabled` 면 아무것도 하지 않는다). 데스크톱도 이제 대화를 열고 · 바꾸고 · 끝낼 때 부른다. 호스트 진입점(VSIX activate/deactivate, CLI 세션 시작/종료)에서 세션 라이프사이클 hook을 발화하는 헬퍼. 내부에서 새 레지스트리를 만들고 `HookExecutor.runLifecycle`을 호출한 뒤, `event === "sessionEnd"`면 `NotificationStore`에 "session ended"를 기록한다. 전체가 `try/catch`로 감싸여 있어 절대 throw하지 않는다(주석: "Lifecycle dispatch must never break the host session").

**로직 설명**: `createDefaultHookRegistry`는 12개 hook 구현체를 조건부로 `register()`하는 조립 함수이고, 등록 순서가 곧 실행 순서다(HookRegistry가 등록 순서 그대로 순회하므로): ① `hooks.contextInjection.enabled`(기본 false)면 `context-injection`과 `rules-injector`를 함께 등록(하나의 설정으로 둘 다 게이팅), ② `hooks.toolOutputTruncator.enabled`(기본 true)면 `tool-output-truncator`, ③ `edit-error-recovery`/`todo-continuation`/`empty-response-recovery`/`incomplete-response-recovery`는 설정과 무관하게 항상 등록(각 hook이 내부에서 자기 설정을 읽어 스스로 게이팅 — 예: `todo-continuation`/`empty-response-recovery`는 기본 false, `incomplete-response-recovery`만 기본 true), ④ `hooks.thinkMode.enabled`(기본 false)면 `think-mode`, ⑤ `memory-context`/`memory-precompact`는 항상 등록(메모리가 비어 있으면 hook 자체가 무동작을 반환하므로 always-on이어도 안전), ⑥ `secondBrain.enabled`(기본 false)면 4개의 Second Brain hook(context/capture/session-start/session-end) 모두 등록, ⑦ `memory.enabled && memory.recall.autoInjectEnabled`(둘 다 기본 true)면 `run-history-context`를 등록하고 이때만 `workspaceRoot`/`memoryPath`/`maxInjectBytes`를 옵션 객체로 조립해 넘긴다. 이 "항상 등록 후 hook 내부에서 자체 게이팅" 패턴은 Plan 106 R-1에서 정착된 것이다 — `settings.hooks.enabled`라는 상위 스위치는 이 레지스트리 자체가 아니라 호출부(`createRuntimeEnvironment.ts`)가 `HookExecutor`를 아예 만들지 여부만 결정하는 데 쓰이고, 그 호출부도 `secondBrain.enabled`가 true이면 `hooks.enabled`가 false여도 executor를 만든다(Second Brain은 hook 파이프라인의 하위 개념이 아니라 독립적인 마스터 스위치, `hookExecutor = settings.hooks.enabled || settings.secondBrain.enabled ? new HookExecutor(...) : undefined`).

## `impls/`

### `src/engine/hooks/impls/ContextInjectionHook.ts`

**역할**: postToolUse 시점에 방금 다룬 파일(`read_file`/`edit_file`/`write_file`/`glob`/`grep`)의 디렉터리 계층에서 `AGENTS.md`/`README.md`를 찾아 컨텍스트로 주입.

**주요 export**:
- `createContextInjectionHook(settings: ConnectSettings, workspaceRoot: string): ConnectHook<PostToolUseContext>` — `id: "context-injection"`, `event: "postToolUse"`. 도구 호출이 성공(`ctx.ok`)했고 대상 경로가 하나 이상 추출될 때만 동작.

**로직 설명**: 비export 헬퍼 `extractPaths(toolName, toolInput, result)`가 도구 종류별로 경로를 뽑는다 — `read_file`/`edit_file`/`write_file`(`FILE_TOOLS`)은 입력의 `path` 필드 하나, `glob`은 결과 배열(문자열 원소 또는 `{path}` 객체)에서 최대 20개, `grep`은 결과가 배열이거나 `{matches|results: [...]}` 형태일 때 각 항목의 `file`/`path` 필드를 `Set`으로 모아 최대 20개(중복 제거). 각 경로에 대해 `ContextInjectionCollector.collect()`를 호출해 얻은 `{path, content, type}` 목록을 `cfg.injectAgentsMd`/`cfg.injectReadme` 설정으로 필터링하고, `runId`별 `Set<string>`(`runCaches`)에 이미 주입한 파일 경로를 기록해 같은 run에서 같은 파일을 중복 주입하지 않는다. 각 항목은 `cfg.maxTotalChars`를 이미 초과했으면 개별적으로 건너뛴다(누적 문자수 기준, 항목마다 독립 판정이라 큰 항목 다음에 오는 더 작은 항목은 여전히 포함될 수 있다). `runCaches`가 100개 run을 넘으면 `Map` 순회상 가장 먼저 삽입된 항목 하나를 삭제해 무한 성장을 막는다(LRU가 아니라 단순 insertion-order 제거). 매칭되는 컨텍스트가 없으면 `undefined`를 반환한다.

### `src/engine/hooks/impls/ContextInjectionCollector.ts`

**역할**: 주어진 파일 경로에서 워크스페이스 루트까지 디렉터리를 거슬러 올라가며 `AGENTS.md`/`README.md`를 찾아 읽는 순수 수집기. hook이 아니라 `ContextInjectionHook`이 사용하는 헬퍼 클래스.

**주요 export**:
- `interface InjectedContext { path, content, type: "agents" | "readme" }`
- `class ContextInjectionCollector`
  - `constructor(private readonly workspaceRoot, private readonly maxCharsPerFile, private readonly includeReadme)`
  - `collect(filePath): Promise<InjectedContext[]>` — `resolveSafe`로 안전하게 절대경로화한 뒤 그 디렉터리부터 수집.
  - `private collectFromDir(startDir): InjectedContext[]` — `walkUpDirs`가 만든 각 디렉터리에서 AGENTS.md(항상)와 README.md(`includeReadme`일 때만, 최대 50줄)를 읽음.
  - `private walkUpDirs(startDir): string[]` — `startDir`부터 `workspaceRoot`까지 부모 방향으로 걷되, `workspaceRoot`를 벗어나기 전에 멈춘다.
  - `resolveSafe(filePath): Promise<string | null>` — `filePath`가 `/`로 시작하지 않으면 `workspaceRoot` 기준으로 resolve하고, `realpath()`로 symlink를 해석한 뒤 결과가 `workspaceRoot`로 시작하지 않으면 `null`(워크스페이스 탈출 차단).
  - `private readSafe(filePath, maxLines?): string | null` — null byte가 있으면(바이너리로 간주) null, `maxCharsPerFile` 초과 시 잘라내고 truncated 안내를 덧붙임.

**로직 설명**: `walkUpDirs`는 `current === workspaceRoot || current.startsWith(workspaceRoot)`인 동안 디렉터리를 배열에 쌓다가 `current === workspaceRoot`에 도달하면 멈추고, 부모가 `workspaceRoot`를 벗어나도 멈춘다 — 즉 파일이 있는 디렉터리부터 워크스페이스 루트까지 모든 조상 디렉터리를 후보로 검사한다(가장 안쪽 디렉터리가 배열 앞쪽). 존재 여부는 `existsSync`로 동기 확인 후 `readSafe`로 실제 읽기(둘 다 개별 try/catch로 실패를 삼킨다). `resolveSafe`의 realpath 검사는 symlink를 통한 워크스페이스 탈출을 막기 위한 것이며, 이 클래스가 유일하게 async 메서드(`collect`, `resolveSafe`)를 갖는 이유다.

### `src/engine/hooks/impls/RulesInjectorHook.ts`

**역할**: `.claude/rules/*.md`(`.mdc` 포함) 파일을 frontmatter(`alwaysApply`/`globs`)에 따라 조건부로 userPromptSubmit에 주입.

**주요 export**:
- `createRulesInjectorHook(workspaceRoot: string, maxCharsPerRule = 2000): ConnectHook<UserPromptSubmitContext>` — `id: "rules-injector"`, `event: "userPromptSubmit"`.

**로직 설명**: `.claude/rules/` 디렉터리가 없으면 즉시 undefined. 있으면 `.md`/`.mdc` 파일 목록을 읽고, `runId`별 `Set`(`runInjectedRules`, 100개 초과 시 가장 오래된 것 제거)으로 같은 run 안에서 같은 규칙 파일을 중복 주입하지 않는다. 각 규칙 파일의 frontmatter(`---`로 시작, 두 번째 `\n---`까지)를 `parseFrontmatter()`로 파싱해 `alwaysApply`(정규식), `description`, `globs`(인라인 배열 `[a, b]` 또는 YAML 리스트 `- pattern` 두 형식 모두 지원)를 뽑는다. `ruleApplies(fm, recentFiles, workspaceRoot)`는 `fm.alwaysApply`가 true면 무조건 적용하고, 아니면 `fm.globs`가 있고 최근 파일 중 하나라도 `matchesGlob`(단순 glob→정규식 변환, `**`→`.*`, `*`→`[^/]*`)에 매치해야 적용한다. "최근 파일"은 `ctx.messages`를 뒤에서부터 순회하며 `role === "tool"` 메시지 본문에서 따옴표로 감싸인 확장자 있는 경로 패턴(정규식 `["']([^"']+\.[a-z]{1,10})["']`)을 최대 20개 긁어모은 것이다(문자열 패턴 매칭이라 도구 출력 안의 우연한 문자열도 파일 경로로 오인될 수 있다). 매치된 규칙은 `maxCharsPerRule` 초과 시 잘라내고 `[truncated]`를 붙여, 모두 합쳐 하나의 inject로 반환한다.

### `src/engine/hooks/impls/MemoryContextHook.ts`

**역할**: `NotepadStore`와 `ProjectMemoryStore`의 현재 내용을 userPromptSubmit과 preCompact 두 시점에 주입하는 두 개의 always-on hook 팩토리.

**주요 export**:
- `createMemoryContextHook(workspaceRoot): ConnectHook<UserPromptSubmitContext>` — `id: "memory-context"`, `event: "userPromptSubmit"`.
- `createMemoryPreCompactHook(workspaceRoot): ConnectHook<LifecycleHookContext>` — `id: "memory-precompact"`, `event: "preCompact"`. 둘 다 내부적으로 같은 `buildMemoryInject()`를 호출한다.

**로직 설명**: `buildMemoryInject(workspaceRoot)`(비export)는 `new NotepadStore(workspaceRoot).render()`와 `new ProjectMemoryStore(workspaceRoot).render()`를 `Promise.all`로 병렬 호출(각각 개별 `.catch(() => null)`로 한쪽 실패가 다른 쪽을 막지 않음)한다. Notepad는 trim 후 비어있지 않으면 `## Notepad` 헤더와 함께 포함. ProjectMemory는 `render()`가 빈 섹션마다 `"- (none)"` 한 줄을 렌더링하는 스토어 특성 때문에, 단순히 "내용이 있으면"이 아니라 `"- "`로 시작하면서 정확히 `"- (none)"`은 아닌 줄이 하나라도 있는지(`hasMemoryContent`)로 판정한다 — directives만 있고 notes는 비어있는 부분적 상태도 여전히 주입되게 하려는 것. 두 파트를 합친 뒤 `MAX_INJECT_BYTES`(4000, 실제로는 문자수 기준 slice)를 넘으면 잘라내고 "…(memory truncated)"를 붙인다. 두 hook 모두 `index.ts`에서 항상 등록되며, 메모리가 비어 있으면 `buildMemoryInject`가 `undefined`를 반환해 자연스럽게 no-op이 된다.

### `src/engine/hooks/impls/ToolOutputTruncatorHook.ts`

**역할**: 지나치게 긴 tool 결과 문자열을 postToolUse에서 잘라 컨텍스트 낭비를 줄인다. 특정 도구는 보호 목록으로 제외.

**주요 export**:
- `createToolOutputTruncatorHook(settings: ConnectSettings): ConnectHook<PostToolUseContext>` — `id: "tool-output-truncator"`, `event: "postToolUse"`.

**로직 설명**: 실패한 도구 호출(`!ctx.ok`)이거나 `isProtected(ctx.toolName, cfg.protectedTools)`이면 손대지 않는다. `isProtected`는 정확한 이름 매치 외에, 목록 항목이 `_`로 끝나면 prefix 매치(`toolName.startsWith(entry)`)로, 그리고 특별히 `"session_"`/`"worker_task"` 두 항목은 명시적으로 prefix 매치로 취급한다(기본 보호 목록: `todo_write`, `plan_decompose`, `session_`, `worker_task`, `registry_status`, `ask_user_question`; 기본 설정은 `hooks.toolOutputTruncator.enabled: true`, `maxOutputChars: 20000`). 결과가 문자열이면 그대로, 아니면 `JSON.stringify`한 문자열 길이로 판단하고 `cfg.maxOutputChars` 이하면 손대지 않는다. 초과 시 앞부분만 남기고 `strategy=head`(원래 문자열이었을 때) 또는 `strategy=stringify-head`(직렬화된 객체였을 때) 메타 안내(`[output truncated: original N chars, showing first M, strategy=...]`)를 덧붙여 `replaceResult`로 반환한다.

**Plan 169 §5.8(구조 보존 — 게이트와 독립인 결함 수정, 기본 켜짐 · D-14 예외)**: 구조화 결과는 더 이상 `JSON.stringify(...).slice(0, max)` 로 자르지 않는다 — 그것은 깨진 JSON 문자열이었다(read_file · grep · web_fetch · `mcp_` 는 보호 목록 밖이라 20,000자를 넘으면 그렇게 잘렸다). `reduceStructured`(`tools/output/ToolResultEnvelope.ts`)로 문자열 필드는 앞 40% + `…[N chars omitted]…` + 뒤, 긴 배열은 앞 원소 + `"[N more items omitted]"` 로 줄여 상한(`maxOutputChars − 120`) 안의 **객체**를 `replaceResult` 로 돌려주고, 루트가 객체면 `outputTruncated: {originalChars, maxOutputChars, strategy:"structure"}` 를 덧붙인다. 문자열 결과는 종전 그대로(`strategy=head`). 도구 출력 게이트가 다룬 결과(`ctx.gateProcessed`)는 건너뛴다. `HookResult.replaceResult` · `PostToolUseResult.replaceResult` 의 형은 `unknown`(문자열 또는 구조화 값), `PostToolUseContext.gateProcessed?` 가 생겼다.

### `src/engine/hooks/impls/EditErrorRecoveryHook.ts`

**역할**: `edit_file`/`patch_file` 실패 시 에러 메시지 패턴에 따라 구체적인 복구 힌트를 postToolUse에서 주입.

**주요 export**:
- `editErrorRecoveryHook: ConnectHook<PostToolUseContext>` — 팩토리 함수가 아니라 이미 만들어진 상수 객체(다른 hook과 달리 설정을 받지 않는다). `id: "edit-error-recovery"`, `event: "postToolUse"`.

**로직 설명**: 도구가 성공했거나(`ctx.ok`) 대상이 `edit_file`/`patch_file`(`EDIT_TOOLS`)이 아니면 undefined. 실패 시 `extractErrorMessage(result)`로 문자열/`{error}`/`{message}`/JSON 앞 500자 중 하나를 뽑고, 정규식으로 4가지 패턴을 순서대로 검사한다 — ① `old_string not found|search text not found|no match` → "다시 읽고 정확한 검색어로 재시도" 힌트, ② `indent|whitespace|tab|space mismatch` → 들여쓰기 힌트, ③ `stale|conflict|out of date|modified since` → 파일이 동시 수정되었을 가능성 힌트, ④ `does not exist|not found|enoent` → glob으로 경로를 찾거나 write_file로 새로 만들라는 힌트. 어느 것도 매치하지 않으면 일반 폴백 힌트를 내는데, 이 폴백은 Plan 104 F-4로 의도적으로 수정된 부분이다 — "read_file로 확인 → 교정된 edit_file 재시도 → patch_file" 사다리를 제시하되, `write_file`(전체 재작성)은 폴백에서 더 이상 추천하지 않는다(주석: 반복 편집 실패 시 모델이 파일 전체를 기억에서 재구성해 덮어쓰는 "파일 손상"을 유발했던 경로를 차단). 전체 재작성은 "read_file 직후에만 쓰는 최후 수단"이라고만 언급된다.

### `src/engine/hooks/impls/EmptyResponseRecoveryHook.ts`

**역할**: run이 `final_answer`로 끝났는데 텍스트가 완전히 비어 있을 때, 최대 3회까지 "다시 한번 답해달라"는 continuation을 stop 시점에 발행. **트리거 조건은 "완전히 빈 응답"** — `IncompleteResponseRecoveryHook`(길이 제한으로 잘린 응답), `TodoContinuationHook`(할 일이 남아 응답 자체는 정상)과 구분된다.

**주요 export**:
- `createEmptyResponseRecoveryHook(): ConnectHook<StopContext>` — `id: "empty-response-recovery"`, `event: "stop"`. 기본 비활성화(`hooks.sessionRecovery.emptyResponseRecovery.enabled` 기본값 false).

**로직 설명**: 트리거 조건은 정확히 세 가지 AND다 — `stopReason === "final_answer"`, 설정에서 활성화됨, 그리고 `ctx.text.trim().length === 0`(완전히 빈 응답만 대상; 짧지만 비어있지 않은 응답은 이 hook의 대상이 아니다). 시도 횟수는 `ctx.continuation?.kind === "empty_response"`이면 그 `attempt`를 신뢰하고, 아니면 `recoveryAttempt(ctx.prompt)`로 이전 프롬프트 문자열에서 `[Empty Response Recovery] attempt N/M:` 패턴을 정규식으로 역파싱해 복구한다(구조화된 continuation이 유실된 경우의 폴백; 접두사만 있고 번호가 없는 레거시 형태는 attempt=1로 취급). `MAX_RECOVERY_RETRIES`(3)에 도달했으면 더 이상 재시도하지 않고 undefined. 그 외에는 attempt를 1 늘려 "attempt N/3" 안내 텍스트를 `inject`와 `continuation.prompt` 양쪽에 동일하게 채워 반환 — `continuation.kind: "empty_response"`로 다음 run에 예산이 이어진다.

### `src/engine/hooks/impls/IncompleteResponseRecoveryHook.ts`

**역할**: provider가 길이/토큰 제한으로 최종 응답을 중간에 잘랐을 때(`stopReason === "incomplete"`), 이미 성공한 tool 작업을 반복시키지 않고 짧은 마무리만 요청하는 continuation을 stop 시점에 발행. **트리거는 텍스트 유무가 아니라 오직 `stopReason === "incomplete"`** — `EmptyResponseRecoveryHook`은 텍스트가 비어야 발동하지만, 이 hook은 잘린 텍스트가 남아 있어도(직전 턴에 이미 성공한 tool 호출이 있어도) provider가 잘랐다는 신호만으로 발동한다는 점이 구분점이다.

**주요 export**:
- `createIncompleteResponseRecoveryHook(): ConnectHook<StopContext>` — `id: "incomplete-response-recovery"`, `event: "stop"`. 형제 hook들과 달리 **기본값 true**(`hooks.sessionRecovery.incompleteResponseRecovery.enabled`, Plan 100 F-3) — "incomplete"는 판단이 아니라 provider가 명시적으로 보고하는 명확한 사실이기 때문.

**로직 설명**: `EmptyResponseRecoveryHook`과 뼈대(시도 횟수 추적, 최대 3회, `inject`+`continuation` 동시 반환)는 같지만 트리거가 다르다. 시도 횟수 추적은 `continuation.kind === "incomplete_truncation"` 또는 프롬프트에서 `[Incomplete Response Recovery] attempt N/M:` 역파싱(Plan 102 F-4, `EmptyResponseRecoveryHook`과 대칭이지만 레거시 무번호 접두사 폴백은 없음 — 매치 안 되면 0). 주입 텍스트는 "이전 응답은 실수가 아니라 길이 제한으로 잘렸다. 위에 이미 나온 내용(예: 긴 파일 목록)을 반복하지 말고 지금 짧게 마무리하라"고 명시적으로 지시한다. 이 hook이 존재하는 이유는 주석에 명시되어 있다 — `PlanOrchestrator`가 실제로는 tool 작업이 성공했는데도 `!runResult.success`(stopReason이 `final_answer`가 아니라는 이유만으로)를 보고 phase를 "LLM turn incomplete"로 무조건 pause시키던 문제를 막기 위함.

### `src/engine/hooks/impls/ThinkModeHook.ts`

**역할**: 프롬프트 텍스트의 키워드 패턴에 따라 thinking budget을 결정해 파싱 가능한 마커 문자열로 주입.

**주요 export**:
- `const THINKING_BUDGET_MARKER = "__connect_thinking_budget__"` — 이 hook이 만드는 inject의 접두사(호출부가 `"${MARKER}: N"` 형태를 감지해 실제 thinking budget 파라미터로 변환하는 계약).
- `createThinkModeHook(settings: ConnectSettings): ConnectHook<UserPromptSubmitContext>` — `id: "think-mode"`, `event: "userPromptSubmit"`. `hooks.thinkMode.enabled`(기본 true)가 false면 아무것도 주입하지 않는다(화면의 Off). (105회차) 활성화된 경우 `strategy` 하나로 단계와 예산을 함께 고른다 — 프롬프트 내용은 보지 않는다.

**로직 설명**: `strategy` 를 표로 조회해 **단계와 예산을 나란히** 낸다 — auto·always→`high`/`alwaysBudget`, xhigh→`high`/`highBudget`, mid→`mid`/`mediumBudget`, low→`low`/`minimalBudget`. 표에 없는 값은 `auto` 로 읽는다(`Settings.load` 가 이미 다섯 중 하나로 접지만, 이 훅은 로더를 거치지 않은 설정 객체로도 만들어진다). 반환값은 `"__connect_thinking_budget__: {budget}
__connect_thinking_level__: {level}"` 두 줄이고, 예산은 토큰 수라 그것을 쓰는 엔진(Anthropic)에서만 뜻이 있는 반면 단계는 엔진 중립이라 각 provider 가 자기 방언(`reasoning_effort` · `chat_template_kwargs.enable_thinking`)으로 번역한다. Plan 130 의 프롬프트 패턴 선택(`patterns.*`·`defaultBudget`)은 105회차에 삭제됐다 — `auto` 의 뜻이 "최고 단계" 로 바뀌면서 도달 불가가 됐는데 설정만 두 화면에 남아 있었다(AGENTS §8.3.3).

### `src/engine/hooks/impls/RunHistoryContextHook.ts`

**역할**: 사용자가 명시적 run ID를 언급하거나 "아까 그거"/"이전 실행" 같은 회고 키워드로 물었을 때, `memory.md`+실행 로그에서 해당 run의 다이제스트를 찾아 userPromptSubmit에 자동 주입(Plan 115 R-3).

**주요 export**:
- `interface RunHistoryHookOptions { workspaceRoot, memoryPath, autoInjectEnabled, maxInjectBytes }`
- `createRunHistoryContextHook(options: RunHistoryHookOptions): ConnectHook<UserPromptSubmitContext>` — `id: "run-history-context"`, `event: "userPromptSubmit"`. `index.ts`가 `settings.memory.enabled && settings.memory.recall.autoInjectEnabled`(둘 다 기본 true)일 때만 등록하며, 그때만 이 옵션 객체를 조립해 넘긴다.

**로직 설명**: 감지는 두 단계다 — 먼저 `EXPLICIT_RUN_ID_RE`(`/\brun-[a-z0-9]+(?:-[a-z0-9]+)*\b/i`, `createId("run")`이 만드는 `run-xxxxxxxx` 형태와 매치)로 명시적 run ID를 찾고, 없으면 `RETROSPECTIVE_RE`(한국어 "이전 실행/아까/방금 한/방금 했던/중단된/중단됐/멈췄/끊겼/하다 말았"와 영어 "last run/previous run/earlier run/interrupted"를 포함하는 정규식)로 회고성 질문인지 본다. 명시적 ID가 있으면 회고 키워드가 같이 있어도 ID가 항상 이긴다(같은 프롬프트에 둘 다 있는 경우를 대비). 어느 쪽도 아니면 undefined. 이 hook은 `isOrchestrationInternalRun(ctx.runPurpose)`(`plan-decomposition`/`plan-phase`/`ambiguity-gate`/`goal-iteration`)일 때도 건너뛴다 — 이 판정 함수는 `SecondBrainHooks.ts`의 동명 로직과 의도적으로 중복 구현되어 있다(주석: 독립적으로 켜고 끌 수 있는 두 hook 사이에 기능 간 의존성을 만들지 않기 위해, cross-feature dependency 회피). 매치되면 `lookupRun({ workspaceRoot, memoryPath, runId: explicitMatch?.[0], wantLast: !explicitMatch, sessionId: ctx.sessionId, excludeRunId: ctx.runId })`(`RunHistoryService.ts`)을 호출한다 — `excludeRunId`로 현재 진행 중인 run 자신은 절대 조회 대상이 될 수 없게 막고(주석: "아직 끝나지 않았을 수 있다"), `wantLast`(ID가 없을 때)는 같은 세션의 가장 최근 run을 우선한다. 조회 실패(`.catch(() => undefined)`)나 `digest.source === "not-found"`면 undefined. 성공하면 `redactDigest()`로 시크릿을 마스킹한 뒤 `formatDigest()`로 사람이 읽을 수 있는 텍스트(runId/session/source/completeness/시작·종료 시각/stopReason/원 요청/최종 응답/에러/타임라인(부분)/note)로 직렬화하고, 이걸 "DATA일 뿐 새 지시가 아니다"라는 명시적 경고문과 `RUN_HISTORY_CONTEXT_HEADER`/`RUN_HISTORY_CONTEXT_END` 마커로 감싼 뒤 `capToByteBudget()`(문자 단위가 아니라 UTF-8 바이트 기준으로 `maxInjectBytes`에 맞춰 자르고 "[...truncated]" 부착, Plan 108 P1-3의 byte-cap 관례와 동일)로 잘라 반환한다. `completeness`가 "summary-only"/"partial"일 수 있다는 점을 경고문에서 직접 언급해, 모델이 롤업된 요약을 "완전한 기록"으로 오인하지 않게 한다.

### `src/engine/hooks/impls/SecondBrainHooks.ts`

**역할**: Second Brain(OKF vault) 기능의 4개 라이프사이클 hook — userPromptSubmit 컨텍스트 주입, stop 시점 원문 캡처, sessionStart 레거시 마이그레이션, sessionEnd 그래프 요약. 전부 `secondBrain.enabled`(기본 비활성화 — 사용자 허락 전까지 꺼둠, AGENTS.md 10.2 규칙)가 마스터 스위치.

**주요 export**:
- `stripInjectedBrainContext(text: string): string` — 답변 텍스트에서 이전에 주입된 brain-context 블록(`BRAIN_CONTEXT_HEADER`~`BRAIN_CONTEXT_END`)의 인용된 사본을 제거. 끝 마커를 못 찾으면(블록이 잘렸을 때) 다음 `##` 헤딩 시작 위치를 fallback 경계로 쓴다.
- `createSecondBrainContextHook(): ConnectHook<UserPromptSubmitContext>` — `id: "second-brain-context"`, `event: "userPromptSubmit"`.
- `createSecondBrainCaptureHook(): ConnectHook<StopContext>` — `id: "second-brain-capture"`, `event: "stop"`.
- `createSecondBrainSessionStartHook(): ConnectHook<LifecycleHookContext>` — `id: "second-brain-session-start"`, `event: "sessionStart"`.
- `createSecondBrainSessionEndHook(): ConnectHook<LifecycleHookContext>` — `id: "second-brain-session-end"`, `event: "sessionEnd"`.
- `extractReadFiles(messages: ChatMessage[]): Array<{ filePath, content }>` (비export) — 세션 중 `read_file`로 읽은 고유 파일들을 tool-call↔tool-result 매칭으로 복원.

**로직 설명**:
- **context hook**: `secondBrain.enabled && secondBrain.contextInjectEnabled`(둘 다 기본 true) 아니면 undefined. `isOrchestrationInternalRun(ctx.runPurpose)`(`plan-decomposition`/`plan-phase`/`ambiguity-gate`/`goal-iteration`, Plan 105 F-4로 `goal-iteration` 추가)면 건너뛴다 — 오케스트레이션 내부 턴에 과거 노트를 주입하면 약한 모델이 낡은 분해 결과를 새 목표에도 그대로 반복(parrot)하는 문제가 있었다. 그 외에는 `renderVaultContext(new OkfVaultStore(brain), ctx.prompt, brain.retrieval, MAX_INJECT_BYTES=3000)`을 호출하고 예외는 삼켜 undefined로 처리(never throws into the runtime path).
- **capture hook**: `secondBrain.enabled && secondBrain.captureTaskData`(기본 true) 아니면 undefined. 먼저 `stripInjectedBrainContext(ctx.text)`로 인용된 주입 블록을 제거한 뒤(F-5 Plan 105 — 이걸 length 게이트/저장 **이전에** 하는 게 핵심: 안 그러면 "주입→그대로 인용한 긴 답변→재캡처"가 자기강화 루프가 된다), `stopReason !== "final_answer"`이거나 제거 후 텍스트가 `MIN_CAPTURE_CHARS`(80자) 미만이면 undefined. 오케스트레이션 내부 run도 캡처하지 않는다. 그다음 `looksLikeOrchestrationNarration(answerText)`(`OkfVaultStore.ts`가 export하는 휴리스틱)로 한 번 더 걸러 — 이때는 "놀라운" 스킵이라 판단해(정상 스킵들과 달리 매 턴 발생하지 않으므로) `ctx.emit`으로 status 이벤트를 낸다(Plan 108 P1-1). 여기까지 통과하면 실제 저장은 클로저 `task()`로 감싸여 있고, `ctx.registerBackgroundTask`가 있으면 그걸로 fire-and-forget 등록(run 종료를 기다리지 않음), 없으면(예: 직접 테스트 호출) 그냥 await한다. `task()` 안에서는 `store.captureRaw({ answer, question: ctx.prompt, sessionId })`로 원문 Q&A를 RAW 레이어에 저장(LLM/벡터화 없음, session-end 배치가 나중에 처리)하고 성공/실패를 각각 `ctx.emit`으로 알린다(실패는 `process.stderr`에도 기록). `secondBrain.autoIndexUsedFiles`(기본 false)가 true이면 추가로 `extractReadFiles(ctx.sessionMessages)`(assistant의 `read_file` tool call을 `toolCallId`로 대응하는 tool 결과 메시지와 매칭, `JSON.parse` 후 문자열이 아니거나 빈 값이면 skip, `stripReadChunkHeader`로 페이징 헤더 제거)로 얻은 파일들 중 최대 `MAX_AUTO_INDEX_FILES`(10)개를 각각 별도 노트(`# 파일명` + 경로 + 코드블록)로 캡처한다(개별 실패는 무시하고 계속).
- **session-start hook**: `secondBrain.enabled`가 아니면 undefined. `OkfVaultStore.migrateToOkfVault()`(레거시 `notes/` → `concepts/`로 비파괴적/멱등 마이그레이션)를 호출해 매 세션 시작마다 실행해도 안전하며, 1개 이상 마이그레이션됐고 `ctx.workspaceRoot`가 있으면 `NotificationStore`에 "Second Brain: migrated N legacy note(s)..." 기록(VSIX 사용자는 stderr를 못 보므로, Plan 108 P1-2). 전체가 try/catch로 세션 시작을 절대 깨지 않는다.
- **session-end hook**: `secondBrain.enabled`가 아니면 undefined. `store.graphify({ semantic: false })`(링크 전용, 빠름)로 wiki-link 그래프를 만들고 노드가 있으면 `renderGraphSummary(graph)`로 요약해 `{brainPath}/graph-summary.md`에 타임스탬프와 함께 덮어쓴다. 역시 try/catch로 세션 종료를 절대 깨지 않는다.
- `isOrchestrationInternalRun`(Second Brain 버전)과 `RunHistoryContextHook.ts`의 동명 함수는 의도적으로 중복 정의되어 있다(주석 명시, cross-feature 의존성 회피).

### `src/engine/hooks/impls/TodoContinuationHook.ts`

**역할**: run이 끝났을 때 세션 메시지에서 가장 최근 `todo_write` 결과를 찾아 미완료 항목이 있으면 계속 진행하라는 continuation을 stop 시점에 발행.

**주요 export**:
- `createTodoContinuationHook(): ConnectHook<StopContext>` — `id: "todo-continuation"`, `event: "stop"`. 기본 비활성화(`hooks.sessionRecovery.todoContinuation.enabled` 기본 false).

**로직 설명**: 트리거는 `stopReason`이 `"final_answer"` 또는 `"max_iterations"`일 때만(다른 stopReason, 예: aborted/tool_error 등에서는 동작하지 않는다). 시도 횟수는 다른 recovery hook과 같은 패턴(`continuation.kind === "todo_continuation"` 우선, 아니면 프롬프트에서 `[Todo Continuation] attempt N/M:` 역파싱, `MAX_CONTINUATION_RETRIES`=3). 예산이 남아 있으면, 먼저 `ctx.sessionMessages`의 모든 assistant 메시지에서 `toolCallId → toolName` 맵을 만들고(`toolCallNames`), 메시지를 뒤에서부터 훑어 `role === "tool"`이면서 그 `toolCallId`가 `todo_write` 호출에 대응하는 첫 메시지를 찾는다. 그 결과를 `extractTodoItems()`(JSON 파싱 후 `parsed.content.items` 또는 `parsed.items` 중 배열인 쪽을 사용, 파싱 실패 시 빈 배열)로 항목 목록을 얻고, `status`가 `"pending"` 또는 `"in_progress"`인 것만 필터링한다. 하나라도 있으면 제목(`title` 없으면 `id`, 둘 다 없으면 `"unknown"`)을 콤마로 이어붙인 continuation 프롬프트를 만들어 반환하고, 없으면(가장 최근 todo_write가 전부 완료 상태) 루프를 `break`하고 undefined를 반환한다 — 즉 가장 최근 `todo_write` 결과 단 하나만 검사하며, 그보다 이전의 todo_write 기록은 보지 않는다.

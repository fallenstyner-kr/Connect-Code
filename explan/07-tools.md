# Engine Tools (src/engine/tools/)

이 디렉터리는 Connect Code 런타임이 모델에게 노출하는 모든 도구(tool)의 등록·검증·실행 파이프라인을 담당한다. `specs.ts`가 도구 계약(`ToolSpec`/`ToolImplementation`/`ToolExecutionContext`)과 기본 도구 9종(`BASE_TOOL_SPECS`)을 정의하고, `ToolRegistry`가 이름/alias 충돌을 거부하며 도구를 등록하고, `ToolExecutor`가 입력 정규화 → 스키마 검증 → Plan First 게이트 → 권한 정책 → hook → undo 스냅샷 → retry/watchdog을 거쳐 실제 `execute()`를 호출한다. `ToolVisibilityPolicy`는 registry/executor 자체는 손대지 않고 provider에게 보낼 tool schema 목록만 run purpose(plan-decomposition/goal-iteration)에 따라 축소한다. 실제 도구 구현은 `impls/`(파일 IO·bash·확장 도구) 및 그 하위 `Bash/`(플랫폼별 명령 실행/검증), `Lsp/`(언어 서버 연동), `AstGrep/`(구조적 코드 검색/치환) 네 그룹으로 나뉜다.

## 루트 (src/engine/tools/)

### `src/engine/tools/ToolRegistry.ts`

**역할**: 도구 구현체를 이름/alias 충돌 검사와 함께 등록하고, 이름(또는 alias)으로 조회하며, provider에게 보낼 스펙 목록을 제공한다.

**주요 export**:
- `class ToolRegistry`
  - `private readonly tools: Map<string, ToolImplementation>` / `private readonly aliases: Map<string, string>`
  - `register(tool: ToolImplementation): void` — `normalizeToolName(tool.spec.name)`으로 canonical 이름을 구한 뒤 이미 등록된 canonical 이름이거나 기존 alias와 겹치면 즉시 예외(`Tool already registered`/`Tool name conflicts with existing alias`)를 던진다. 스펙의 `aliases`를 정규화+중복 제거(`[...new Set(...)]`)한 뒤 각 alias가 (a) 이미 다른 도구의 canonical 이름이거나 (b) 이미 다른 canonical 이름을 가리키는 alias로 등록돼 있으면 `Tool alias conflicts with an existing tool`을 던진다 — 단 같은 canonical 이름을 가리키는 alias는 재등록을 허용한다. 통과하면 `spec.name`을 canonical 이름으로 덮어써 `tools`에 저장하고, canonical 이름과 다른 각 alias를 `aliases` 맵에 등록한다.
  - `get(name: string): ToolImplementation | undefined` — `normalizeToolName`으로 정규화한 뒤 `aliases.get(normalized) ?? normalized`로 canonical 이름을 찾아 조회한다.
  - `specs(): ToolSpec[]` — 등록된 모든 도구의 스펙 배열(provider 요청/`tool_search`가 사용).
  - `names(): string[]` — 등록된 canonical 이름을 정렬해 반환.
- `function assertBaseSpecsRegistered(registry: ToolRegistry): void` — `BASE_TOOL_SPECS`를 순회하며 `registry.get(spec.name)`이 없으면 `Base tool missing: <name>`을 던진다. 런타임 조립 시 기본 9종 도구가 실수로 누락되지 않았는지 확인하는 부트스트랩 가드다.

**로직 설명**: 등록 시점에 canonical 이름과 alias 네임스페이스를 하나의 맵 쌍으로 유지해, 플러그인/스킬이 추가하는 alias가 기존 canonical 도구나 다른 alias를 조용히 덮어쓰는 것을 막는다. 조회는 항상 alias→canonical 간접을 한 번 거치므로 `get()` 호출부는 canonical/alias 구분 없이 동일하게 동작한다.

### `src/engine/tools/ToolExecutor.ts`

**역할**: 실제 도구 실행을 조율하는 러너. 입력 정규화, 스키마 검증, Plan First 게이트, 권한 평가(trust store 단축 포함), pre/post hook, undo mutation 스냅샷, transient 오류 재시도, watchdog 타임아웃까지 한 호출 안에서 순서대로 처리한다.

**주요 export**:
- `interface ToolExecutorOptions` — `registry: ToolRegistry`, `runPurpose?: ToolRunPurpose`, `permissions: PermissionPolicy`, `prompter: PermissionPrompter`, `workspaceRoot: string`, `sessionId?`, `activeProfileId?`, `planStore?: PlanStore`, `trustStore?: TrustStore`, `planFirstGuard?: PlanFirstGuard`, `questionHandler?: UserQuestionHandler`, `retry?: RetrySettings`(transient 실패 재시도 정책), `settings?: ConnectSettings`, `secrets?: ApiKeyStore`, `cliPath?: string`(VSIX 환경 subagent worker용), `hookExecutor?: HookExecutor`, `mutationTracker?: RunMutationTracker`(undo 스냅샷), `mutationCheckpoint?: (event: MutationCheckpointEvent) => Promise<void>`, `emit(event: RuntimeEvent): void`.
- `class ToolExecutor`
  - `constructor(private readonly options: ToolExecutorOptions)`
  - `setEmitter(emit: (event: RuntimeEvent) => void): void` — 런타임 이벤트 emitter를 재바인딩(테스트/재사용 목적).
  - `setMutationTracker(tracker: RunMutationTracker | undefined): void` — 현재 런의 undo tracker를 부착/해제. `isProductRuntimePath` 는 `.connect-code/` 전체와 로그 폴더의 제품 파일 이름만 뺀다(Windows · macOS 대소문자 무시, 2026-11-06). 추적기는 설정과 무관하게 `isProductRuntimePath(relPosix, workspaceRoot)`(`.connect-code/` · `LOG/` · 작업공간 안의 사용자 지정 로그 폴더)를 담지 않는다(2026-11-04 QA BUG-003). `RunUndoManager.buildRestorePlan` 도 옛 기록의 그 항목을 건너뛴다.
  - `execute(runId: string, toolCallId: string, name: string, input: unknown, abortSignal?: AbortSignal): Promise<{ ok: boolean; result: unknown; message?: string; injects?: string[] }>` — 아래 "로직 설명" 참고.
  - `private emit(event): void` — `emitOverride ?? options.emit` 호출.
  - `private askUserQuestion(runId, toolCallId, input): Promise<{ok, result, message?}>` — `ask_user_question` 전용 경로. `user-question` 이벤트를 emit하고 `questionHandler.askUserQuestion(...)`(없으면 `{answered:false, reason:"User input required in noninteractive mode."}`)를 호출한 뒤 `user-answer` 이벤트로 응답을 알린다.
- 내부(비공개) 헬퍼: `raceWithWatchdog(promise, timeoutMs, toolName, onTimeout?)`(도구 실행을 watchdog 타임아웃과 경합), `toolResultMessage(content)`/`truncateHeadTail(text)`(결과를 head 2000/tail 1500자로 절단), `stringField(input, key)`, `patchTargets(input)`(unified patch에서 대상 경로 추출), `fileFingerprint(absolutePath)`(`withOperationDeadline` 15초 마감 안에서 `readFileFingerprint` 를 부른다 — 일반 파일의 `sha256:<hex>` 또는 큰 파일·읽기 실패 시 `stat:<size>:<mtimeMs>`, 없음·디렉터리·마감 초과는 undefined), `sleep(ms, signal?)`(retry backoff, abort 시 즉시 해제).
- 상수: `WATCHDOG_EXEMPT_TOOLS = Set(["agent","multi_agent","delegate_task"])`(sub-agent 오케스트레이션은 자체 staleness 복구가 있어 watchdog 예외), `FRESHNESS_HASH_MAX_BYTES = 1 MiB`(이보다 큰 파일은 내용 sha256 대신 크기+mtime 지문) · `FRESHNESS_FINGERPRINT_DEADLINE_MS = TOOL_PRECONDITION_DEADLINE_MS`(15초, 지문 읽기 마감), `TRANSIENT_TOOL_ERROR_RE`(ETIMEDOUT/ECONNRESET/네트워크 계열/502~504/429 등 재시도 대상 오류 패턴).

**로직 설명**: `execute()`는 다음 순서로 진행한다.
1. **정규화**: `normalizeToolName(name)`으로 canonical 이름을, `normalizeEditInput(normalizedName, normalizeToolInput(input))`으로 입력을 정규화한다. registry에서 도구를 찾지 못하면 `Unknown tool: <name>`으로 즉시 실패.
2. **`ask_user_question` 분기**: 다른 검증 전에 별도 경로(`askUserQuestion`)로 처리.
3. **스키마 검증**: `validateToolInput(tool.spec.inputSchema, normalizedInput)` 실패 시 오류 목록에 `describeSchemaShape()`가 렌더링한 "Expected shape: {...}" 힌트를 덧붙여 반환(Plan 125 R-03 — 약한 로컬 모델이 같은 malformed 호출을 반복하지 않도록).
4. **쓰기 신선도 가드**(Plan 104 F-4, 종합 QA 2026-10-17 개정): `write_file`이면 `checkWriteFreshness(input)`(async)가 권한 질문 전에 판정한다. 기억은 `WriteFreshnessMemory.ts`(아래 절)의 모듈 수준 맵(범위 키 → 경로(소문자 정규화) → 내용 지문)이고 범위는 `sessionId`가 있으면 `session:<id>`, 없거나 `isolatedWriteFreshness`(분리 사본 — 분해 턴 · 모호성 게이트)면 실행기 인스턴스(`executor:<n>`)다 — 단계마다 새 런타임을 만드는 plan-execute, 반복 예산 연장 런(새 runId), 턴마다 환경을 새로 만드는 데스크톱에서도 같은 대화 안에서는 이어진다. 프로세스를 넘어서는 세션 기록(`writeFreshness`)으로 이어진다(아래 `WriteFreshnessMemory.ts` 절의 "영속", 2026-10-22 QA 후속 C-BUG-004). 데스크톱의 기록 고치기(`withSessionMutation` — 되감기 · 기억 넣기 · 옮기기 · 지우기 · 이름 바꾸기)는 `forgetWriteFreshness(sessionId)`로 전부 잊고, 압축(`runContextPreflight`)은 `forgetWriteFreshness(sessionId, { keepCreated: true })`로 이 대화가 **만든** 파일(기억의 `created` — 첫 write_file 직전에 디스크에 없던 경로)만 남기고 나머지는 잊는다(1.6.48 회귀 — 압축 직후 자기가 만든 파일 넷이 차례로 막혀 단계가 멈췄다). 이미 있던 파일은 읽고 고쳤어도(edit · patch · 통째 쓰기) 잊는다 — 일부만 본 사용자 파일의 통째 덮어쓰기가 압축 뒤 통과하면 파일이 잘린다(독립 검토 HIGH, P1: 3,000줄 중 5줄 읽고 한 줄 고친 뒤 압축 → 3줄 본문 write_file 통과). 그런 파일은 압축 뒤 한 번 막히고, 그 거절은 예산을 쓰지 않는다. 남긴 기억도 지문으로 비교하므로 만든 뒤 다른 손이 바꾼 파일은 "바뀌었다"로 막힌다. 판정: 작업공간 밖이면 물러남(R53-F) → `fileFingerprint(실제 경로)`가 undefined(없음·디렉터리·마감 초과)면 통과(새 파일 · 모름) → 기억한 지문과 같으면 통과 → 본 적 없음이면 "…that has not been read in this conversation…", 본 뒤 바뀌었으면 "write_file would overwrite X, which changed on disk since you last read or wrote it…"로 `ok:false` + `softBlock: "write-freshness"`(실행 결과 타입의 필드 — `ConversationRuntime`이 이 표식을 보면 **경로마다 실행당 첫 거절**에 한해 이름 단위 · 연속 · test/build · 지문별 실패 예산과 `permissionDenials`를 쓰지 않고 일반 실패 안내도 붙이지 않으며 `tool-error` 이벤트에 `softBlock: true`를 싣는다(계획 오케스트레이터는 그것을 `toolErrorCount` · "Last tool failure"에 넣지 않는다). 같은 경로의 두 번째 거절부터는 보통 실패로 센다 — 파일을 계속 고치는 감시자 앞에서 호출 상한까지 공짜 거절이 이어지지 않게(검토 MEDIUM, P5). 정책 거부의 `policyDenied`("갈아타도 소용없다")와 달리 읽거나 재시도하면 풀리는 안내라서 따로 둔다 — 1.6.48 회귀). 막을 때 지금 지문을 기억해 재시도가 통과한다(soft block) — "읽음"이 아니라 "경고를 받음"이라 그 사이 디스크가 또 바뀌면 다시 막는다. 승인 카드를 띄운 `write_file`은 승인 직후 같은 검사를 한 번 더 한다(카드가 열린 동안의 사용자 편집). "본 것"의 기록은 도구 **성공 뒤** `recordSeenAfterSuccess(name, input)`가 한다: `read_file`(부분 읽기 포함 — 지문은 파일 전체) · `write_file` · `edit_file` · `patch_file`(`patchTargets`) · `move_path`(기억을 옮긴다 — `from`을 본 적이 있으면 그 지문과 `created`를 `to`로, 없으면 `to`도 잊는다). `created`는 `write_file`만 세운다: 도구가 쓰기 직전에 잰 `replacedExisting`이 없으면(`writeFileCreatedTarget` — 내장 결과 모양 `bytes`가 아니면 모름 = 안 세움) 이 쓰기가 만들었고, 이미 `created`인 파일을 다시 쓴 것도 만든 파일이다(쓰기 직전 신선도 검사가 지문 일치를 확인했다). `edit_file` · `patch_file`은 세우지 않는다(만든 파일을 고치면 표시가 지워진다 — 압축 뒤 한 번 막힐 뿐). 같은 지문의 "만든 것"을 뒤의 읽기 · 차단 경고가 덮지 않는다(만든 뒤 확인차 읽은 파일도 산출물이다). 그 밖 쓰기 도구는 기억을 건드리지 않는다(도구가 만든 내용은 모델이 본 내용이 아니다). 기록할 것이 없는 도구는 범위를 만들지 않는다. 실패한 호출은 기록하지 않는다(찾기 실패한 `edit_file` 뒤의 통째 다시 쓰기는 막힌다). 지문 비용: `write_file` 직전 1회(승인 카드를 띄웠으면 1회 더) + 성공한 `read_file`·`write_file`·`edit_file`·`patch_file` 직후 대상마다 1회, 일반 파일 · 작업공간 안만, 회당 15초 마감.
5. **Plan First 게이트**: RUN 자동 모드(`settings.mode==="run" && settings.run.autoApprove===true`)가 아니면 `planFirstGuard.assertToolAllowed(...)`를 통과해야 한다.
6. **권한 평가**: `permissions.evaluate(tool.spec, normalizedInput)` → `deny`면 즉시 실패, `ask`면 `tool-access:protected` 정책 태그가 없고 critical이 아닐 때만 `trustStore.isTrusted(scope, workspaceRoot)` 단축을 시도하고, 아니면 `permission-request`/`permission-result` 이벤트와 함께 `prompter.requestPermission(...)`으로 사용자 승인을 기다린다. 거부되면 `NotificationStore`에 `permission-blocked` 알림을 best-effort로 기록.
7. **pre-tool hook**: `hookExecutor.runPreToolUse(...)`.
8. **undo 스냅샷(before)**: `captureMutationBefore(name, input)` — `write_file`/`edit_file`은 `recordBefore(path, name)`, `patch_file`은 `patchTargets(input)`의 모든 경로에 대해, `bash`/`shell`은 `classifyBashCommand`의 lane이 `requiresPlanFirstForBashLane()`이고 `settings.undo.includeBashWorkspaceWrites`이면 `beginBashScan(scanRoots)`(범위는 `extractBashScanTargetDirs`로 축소), `agent`/`multi_agent`/`delegate_task`는 되돌릴 수 없는 백그라운드 작업으로 기록. `permission==="network"`인 도구는 별도로 non-reversible 네트워크 기록을 남긴다.
9. **retry 루프**: `retry.enabledForTools`이고 도구가 `mcp_`로 시작하지 않으며 `permission==="network"`이거나 이름이 `web_fetch`/`web_search`일 때만 재시도 대상(원격 상태를 변경할 수 있는 MCP 브리지 호출은 재전송하지 않음). 매 attempt는 독립된 `AbortController`(`attemptAbort`)를 만들어 외부 `abortSignal`과 watchdog 타임아웃 모두에 반응하게 하고, `tool.execute(...)`를 `watchdogApplies`면 `raceWithWatchdog`로 감싼다. 성공 시 `mutationCheckpoint`(permission이 write/execute/network/write-light/execute-light 계열일 때)와 post-tool hook(`replaceResult`/`injects`)을 거쳐 반환. 실패(soft-fail 또는 throw)가 `TRANSIENT_TOOL_ERROR_RE`에 매치하고 attempt가 남아 있으면 `retry` 이벤트를 emit하고 지수 백오프(`min(baseDelayMs * 2^(attempt-1), 30000)` — 30초 상한은 2026-10-21 에 `retry.maxAttempts` 상한이 99 로 열리면서 추가했다. 상한이 없으면 18번째 대기가 setTimeout 한계(2^31-1 ms)를 넘어 1 ms 로 바뀌어 남은 시도가 연달아 발화한다. `baseDelayMs` 가 1875 를 넘으면 옛 범위 n≤5 의 마지막 대기도 30초로 깎인다 — 기본 500 은 500…8000 ms 그대로. `baseDelayMs` 가 유한한 수가 아니면 500 을 쓴다 — `Math.max(0, NaN)` 이 NaN 이라 대기가 사라졌다) 후 재시도, abort되면 루프를 즉시 중단.
10. **undo 스냅샷(after)**: 성공/soft-fail/예외 모든 경로에서 `captureMutationAfter(...)`를 호출(예외 경로도 부분 변경을 best-effort로 기록). `bash`/`shell` 결과에는 undo 스캔 overhead(`overheadMs`)를 병합해, ToolExecutor 밖에서도 "왜 느린지"를 undo 스캔과 명령 자체로 구분할 수 있게 한다.
11. 모든 attempt 소진 시 마지막 soft-failure 또는 오류 메시지를 반환.

`raceWithWatchdog`는 `tool.execute()`가 절대 resolve되지 않는 버그(bash 자체가 겪었던 부류)를 방지하는 안전망으로, timeout 발생 시 `onTimeout?.()`(호출자가 tool의 AbortSignal을 abort하도록 연결— Plan 117 F-08)을 먼저 호출한 뒤 합성된 `ok:false` 결과로 resolve한다. `toolResultMessage`/`truncateHeadTail`은 도구 결과 전체에 대한 방어적 head+tail(2000/1500자) 절단으로, bash 자신의 stdout/stderr 절단과는 별개로 "다른 모든 도구"의 마지막 안전망 역할을 한다(Plan 104 F-1).

**Plan 169(도구 출력 게이트, 기본 꺼짐)**: `settings.toolOutput.gate.enabled` 면 생성자가 `ToolOutputGate` 를 만든다(없으면 아래 전부가 건너뛰어져 결과가 수정 전과 바이트 동일). 옵션 `contextStore?: ContextStoreHandle`(게이트가 켜졌을 때만 `createRuntimeEnvironment` 가 넘김). 시도마다 `MemoryArtifactSink` 와 `readFileMaxBytes` 를 도구 문맥(`artifactSink` · `readFileMaxBytes`)에 싣고, 결과가 정해진 직후(bash `overheadMs` 병합 뒤) `gate.process` — 모델 · postToolUse 훅(`gateProcessed: true` — 출력 절단 훅이 건너뜀) · 이벤트는 envelope 를, 쓰기 신선도 기억 · 재시도 판정(`toolResultMessage`)은 원래 결과를 쓴다. 게이트가 던지면 원래 결과(+ `trace-step` `tool-output-gate`/`process`). 반환 타입 `ToolExecutionOutcome` 에 `gateProcessed?` · `gateEvidence?`. `setRunContext({windowTokens?, visibleToolNames?, implicitIntent?})` · `outputGateEnabled`. 상세: [08-tool-output-gate.md](06-engine-runtime/08-tool-output-gate.md).

### `src/engine/tools/WriteFreshnessMemory.ts`

**역할**: 쓰기 신선도 가드의 기억 — 범위 키 → (경로 → `SeenFingerprint { fingerprint, created }`: 본 시점의 내용 지문과, 그 파일을 이 대화가 **만들었는지** — 첫 write_file 직전에 디스크에 없던 경로). 실행기 밖의 층(압축 · 데스크톱 기록 고치기)이 잊게 해야 해서 실행기와 따로 둔다(실행기를 import 하면 도구 구현까지 끌려온다). 대화 범위의 기억은 **세션 기록에 함께 저장된다**(2026-10-22 QA 후속, C-BUG-004 — CLI · VS2022 는 턴마다 새 프로세스라 직전 턴에 만든 파일도 "읽지 않았다" 로 막혔다, 7/7). 로그 없음.

**영속 (C-BUG-004)**: `FileSessionStore.save` 가 `exportWriteFreshness(session)` 을 `SessionRecord.writeFreshness`(선택 필드, `PersistedWriteFreshness { v: 1, root, messages, entries: [{ p, f, c? }] }`)에 싣고, `createRuntimeEnvironment` 가 `primeWriteFreshness(session)` 으로 프로세스마다 대화 하나에 한 번 되살린다(분리 사본 `isolatedWriteFreshness` 는 제외). `p` 는 작업공간 기준 상대 경로(소문자 · `/`), `f` 는 **내용 해시**(`sha256:<64hex>`)만 저장하고 믿는다(review19 L-4 — 1MiB 초과 파일의 `stat:<size>:<mtime>` 은 프로세스 사이에서 내용을 증명하지 못한다; 그런 파일은 다음 프로세스에서 한 번 막힌다), `c` 는 "이 대화가 만든 파일". 최근 500개(`MAX_PERSISTED_PATHS`). 장부(`primedScopes` · `pendingForgetByScope` · `compactionForgottenByScope`)도 각 200(`MAX_FRESHNESS_SCOPE_ENTRIES`)에서 가장 먼저 넣은 것부터 버린다(review19 L-5 — 되살림 표시를 버린 범위는 기억과 압축 표시도 함께 버린다), 크기는 `writeFreshnessBookkeepingSizes()`. 되살림 표시는 **사용 순서**를 따른다 — `seenFingerprintsFor` 가 기억을 LRU 로 갱신할 때 표시도 뒤로 옮긴다(rv20-2: 넣은 순서로만 줄 서 있어 쓰고 있는 대화가 다른 대화 200개의 되살림에 밀려 기억 · 영속 기록까지 지워졌다). `workspaceRoot` 가 문자열이 아닌 기록(구버전 · 손으로 고친 파일)은 `exportWriteFreshness` 가 `undefined`, `readPersisted` 가 빈 목록이다(rv20-1: `path.resolve` 예외로 `FileSessionStore.save` 가 실패하던 퇴행). **믿지 않는 경우**(던지지 않고 버린다 — 잃으면 한 번 더 막힐 뿐): 모르는 판 · 모양이 틀린 항목 · 작업공간 밖/절대 경로 · `root` 가 지금 작업공간과 다름(다른 작업공간으로 옮긴 기록) · 기록 길이가 저장 때 `messages` 보다 짧음(저장을 거치지 않은 되감기 — 데스크톱 `updateById` — 가 있었다 → 전부 잊는다). 되살리기 전에 들어온 잊기(`forgetWriteFreshness`)는 `pendingForgetByScope` 에 적어 두었다가 되살릴 때와 저장할 때 같은 규칙(전부 / 만든 것만)으로 적용한다. 안전 불변식은 그대로다 — 되살린 기억도 지금 디스크의 지문과 같을 때만 쓰기를 통과시킨다. 차단 예산(`softBlocksByPath`, 경로당 첫 거절 무예산)은 실행 단위라 저장하지 않는다. 시험 `test/qa1022-write-freshness-persist.test.ts`(자식 프로세스 둘).

**압축 문구 (V-BUG-011)**: `keepCreated` 가 지운 경로는 `compactionForgottenByScope` 에 남고(저장하지 않음), `wasForgottenByCompaction(scope, key)` 이면 `checkWriteFreshness` 의 거절 문구가 "…that was read earlier in this conversation, but that read was dropped from the context by compaction…" 이 된다. 차단 여부는 바뀌지 않는다(독립 검토 HIGH 설계).

**주요 export**:
- `interface SeenFingerprint { fingerprint: string; created: boolean }`.
- `sessionFreshnessScope(sessionId)` — `session:<id>`.
- `seenFingerprintsFor(scope)` — 범위의 맵(없으면 생성). 최근 사용 순으로 옮기고 범위가 200(`MAX_FRESHNESS_SCOPE_ENTRIES`)을 넘으면 가장 오래 안 쓴 범위부터 버린다.
- `rememberFingerprint(seen, key, fingerprint, created = false)` — 경로를 최근 순으로 넣고 범위당 2000(`MAX_FRESHNESS_PATHS_PER_SCOPE`)을 넘으면 오래된 경로부터 버린다. `created`는 호출자가 세운다. `created=false` 기록(읽기 · 차단 경고)은 같은 지문의 `created: true`를 덮지 않는다(지문이 다르면 덮는다).
- `forgetWriteFreshness(sessionId, { keepCreated? } = {})` — 옵션 없이: 그 대화의 범위를 지운다(호출처 `DesktopAgentRuntime.withSessionMutation`, 작업 성공 뒤 — 만든 사실 자체가 기록에서 사라질 수 있다). `keepCreated: true`: `created`가 아닌 기억만 지운다(호출처 `runContextPreflight`, 압축이 일어났을 때 — 종합 QA 2026-10-17, 1.6.48 회귀). 이미 있던 파일은 고쳤어도 잊는다 — 일부만 본 사용자 파일의 통째 덮어쓰기가 압축 뒤 통과하면 파일이 잘린다(독립 검토 HIGH, P1).

### `src/engine/tools/ToolVisibilityPolicy.ts`

**역할**: registry/executor는 그대로 둔 채, provider에게 실제로 전송되는 tool schema 목록만 run purpose별로 축소한다(Plan 122 RC-09 §5.6).

**주요 export**:
- `function providerVisibleSpecs(specs: ToolSpec[], runPurpose: ToolRunPurpose | undefined): ToolSpec[]` — `runPurpose==="plan-decomposition"`이면 `DECOMPOSITION_ALLOW = Set(["plan_decompose","ask_user_question"])`에 속한 스펙만 남기고(빈 배열이면 원본 반환 — forced tool choice에 빈 tool set을 보내지 않기 위한 안전장치), `runPurpose==="goal-iteration"`이면 `GOAL_ITERATION_DENY = Set(["plan_decompose","agent"])`에 속한 스펙을 제외한다(마찬가지로 전부 제거되면 원본 반환). 그 외 purpose는 무변경 반환.
- (2026-11-08 T1 · T1b) 세 번째 인자 `options: { disabledTools?: readonly string[]; keep?: string } = {}` 가 생겼다(`keep` 은 이름 지정 강제 도구 선택의 도구 — 어느 필터로도 빼지 않는다). 목적별 필터(내부 `purposeVisibleSpecs`, 위 규칙 그대로) 뒤에 **광고해도 쓸 수 없는 도구**를 뺀다 — `spec.unavailableReason` 이 있는 도구(LSP 브리지가 없는 런타임의 `lsp_*`)와 `disabledTools` 에 든 이름(실행 거부 `PermissionPolicy` 와 같은 정확 비교). 빼서 비면 목적의 목록을 그대로 돌려준다(강제 도구 선택 안전판). 레지스트리 · 실행기 · `tool_search` 는 그대로라 불리면 지금처럼 거절된다. 인자를 주지 않은 호출과 `unavailableReason` 이 없는 목록은 종전과 같은 배열을 돌려준다. 운영 모드(PLAN 등) · `readOnly` 는 보지 않는다(승인 카드 결정). 런타임 호출자는 `ConversationRuntime.providerSpecs()` 하나다.

**로직 설명**: `plan_decompose`만 실행하면 되는 decomposition 턴에 전체 base/extra/MCP/plugin 스펙을 다 보내던 낭비를 없애고, goal iteration에서는 `plan_decompose`(계획만 만들고 실행하지 않음)와 `agent`(pending 레코드만 만들고 `/agents start`가 필요)처럼 goal이 스스로 완결시키지 못하는 도구를 provider 스키마에서만 숨긴다(registry/executor 자체는 그대로라 `tool_search`나 직접 호출 경로는 남아 있고, `extraTools.ts`의 execute() 쪽에서 별도로 hard-deny한다 — 아래 extraTools.ts 참고). `multi_agent`는 실제로 작업을 실행하므로 숨기지 않는다.

### `src/engine/tools/specs.ts`

**역할**: 도구 계약 타입(`ToolSpec`/`ToolImplementation`/`ToolExecutionContext`/`ToolResult`)과 항상 등록되는 기본 도구 9종의 스펙(`BASE_TOOL_SPECS`)을 정의한다.

**주요 export**:
- `type JsonSchema = Record<string, unknown>`
- `type ToolPermissionRequirement = "read" | "write" | "execute" | "network" | "interactive" | "internal" | "write-light" | "execute-light"`
- `type ToolRunPurpose = "normal" | "plan-decomposition" | "plan-phase" | "ambiguity-gate" | "goal-iteration"`
- `interface ToolSpec { name, description, inputSchema: JsonSchema, permission: ToolPermissionRequirement, aliases?: string[], hostSupport: { vsix: boolean; cli: boolean }, unavailableReason?: string }` — `unavailableReason`(2026-11-08 T1)은 등록됐지만 이 런타임에서 동작할 수 없는 도구의 사유다. 있으면 `providerVisibleSpecs` 가 모델에게 보내는 목록에서 뺀다(레지스트리 · 실행기 · `tool_search` 는 그대로). provider 매핑(`toolMapping.ts`)은 이름 · 설명 · 스키마만 보내므로 이 칸은 서버로 나가지 않는다.
- `interface ToolImplementation { spec: ToolSpec; execute(input: unknown, context: ToolExecutionContext): Promise<ToolResult> }`
- `interface ToolExecutionContext { workspaceRoot, runPurpose?, sessionId?, activeProfileId?, planStore?, askUserQuestion?, emit?, runId?, settings?, secrets?, abortSignal?, cliPath? }`
- `interface ToolResult { ok: boolean; content: unknown }`
- `const BASE_TOOL_SPECS: ToolSpec[]` — 9개 스펙:
  - `read_file`(permission `read`, alias `readFile`) — `path`/`offset`/`limit` — 청크 단위 페이징 읽기, 잘렸을 때 다음 offset 힌트 제공. **Rust**(`engine/src/tools.rs`): `decode_file_bytes` 가 UTF-16LE/BE BOM 을 디코딩하고 UTF-8 BOM 을 벗긴다(2026-11-15 QA BUG-011 — PowerShell 5 의 `>` 로 만든 파일).
  - `write_file`(permission `write`, alias `writeFile`) — `path`/`content` 필수, 파일 생성/전체 교체.
  - `edit_file`(permission `write`, alias `edit`) — `path` 필수, `search`/`replace`/`replaceAll` 단일 편집 또는 `edits: [{search,replace,replaceAll?}]` 배치(원자적 all-or-nothing). 설명에 "search 는 그 줄을 read_file(offset/limit)로 새로 읽은 출력에서 그대로 — grep · 부분 셸 출력 · 기억 금지, 자기 편집 뒤엔 다시 읽기", "CRLF/LF 차이는 정확 일치 실패 때의 대체 일치로만 허용, 섞인 파일의 replaceAll 은 한 가지 줄 끝으로 맞는 사본만 바꿈, 여러 줄 · 사소하지 않은 replace 가 호출 전부터 search 자리에 있으면 alreadyApplied" 를 싣는다(2026-10-30, 독립 검토 후속).
  - `patch_file`(permission `write`) — `patch` 필수, unified diff 적용.
  - `glob`(permission `read`) — `pattern`/`offset`/`limit`, 페이징된 파일 목록(`truncated`/`nextOffset` 응답 필드로 이어 읽기).
  - `grep`(permission `read`) — `pattern` 필수, 워크스페이스 텍스트 검색.
  - `bash`(permission `execute`, alias `shell`) — `command` 필수, 선택적 `timeout`(초, 10~600)으로 기본 타임아웃 override.
  - `todo_write`(permission `write-light`, alias `todoWrite`) — `items` 배열, 작업 목록 갱신.
  - `ask_user_question`(permission `interactive`, alias `askUserQuestion`) — `question` 필수, `choices`/`defaultAnswer` 선택.

**로직 설명**: 이 파일 자체는 순수 타입/데이터 정의이며 실행 로직은 없다. `ToolExecutionContext`는 도구가 필요로 할 수 있는 모든 협력 객체(설정, 시크릿, plan store, abort signal 등)를 한 곳에 모아 각 도구 구현이 선택적으로 사용하게 한다 — 대부분의 필드가 optional인 이유는 CLI/VSIX/테스트 하니스마다 채워지는 context가 다르기 때문이다.

### `src/engine/tools/ToolName.ts`

**역할**: 도구 이름과 입력 키를 canonical snake_case 형태로 정규화한다.

**주요 export**:
- `const ALIASES: Record<string, string>` — `readFile→read_file`, `writeFile→write_file`, `edit→edit_file`, `shell→bash`, `todoWrite→todo_write`, `askUserQuestion→ask_user_question`, 그리고 완전 소문자 결합형(`readfile`, `writefile`, `editfile`, `patchfile`, `todowrite`, `askuserquestion`) — Plan 117 F-10: `toSnakeCase`는 대소문자 경계에서만 언더스코어를 넣으므로 대문자가 없는 이 형태들은 별도 매핑이 없으면 정규화되지 않아, 텍스트 tool-call 파서(`toolCallBridge.looksLikeToolName`)가 허용하는 형태와 executor의 조회가 어긋난다.
- `function toSnakeCase(value: string): string` — camelCase/kebab-case/공백 혼합 문자열을 snake_case로 변환(`[A-Z]`→`_`+소문자, `-`/공백 연속→`_`, 선행 `_` 제거).
- `function normalizeToolName(name: string): string` — `ALIASES[name] ?? ALIASES[toSnakeCase(name)] ?? toSnakeCase(name)` 순으로 조회.
- `function normalizeToolInput(input: unknown): unknown` — 객체(배열 아님)의 최상위 키를 전부 `toSnakeCase`로 변환. 객체가 아니면 그대로 반환.

**로직 설명**: `normalizeToolInput`이 최상위 키를 전부 snake_case로 강제하기 때문에, 스키마가 camelCase 필드(예: `plan_decompose`의 `maxPhases`)를 선언한 도구는 이 단계에서 필드명이 `max_phases`로 바뀌어 핸들러가 읽지 못하는 문제가 생길 수 있다 — 이 문제는 `EditInput.ts`의 도구별 alias 복원으로 보완된다(아래 참고).

### `src/engine/tools/EditInput.ts`

**역할**: `ToolName.normalizeToolInput`이 모든 키를 snake_case로 바꾼 뒤, 도구별로 필요한 별칭 복원과 관대한 입력 형태 강제 변환을 수행한다. `ToolExecutor.execute()`가 `normalizeEditInput(normalizedName, normalizeToolInput(input))` 순서로 호출한다.

**주요 export**:
- `function normalizeEditInput(toolName: string, input: unknown): unknown` — 객체가 아니면 그대로 반환. 도구별 분기:
  - `bash` → `alias(record, { cmd: "command", shell_command: "command" })`
  - `read_file`/`write_file` → `alias(record, { file_path: "path", filepath: "path" })`
  - `edit_file` → `alias(record, { file_path: "path", filepath: "path", old_string: "search", new_string: "replace" })`
  - `plan_decompose` → `coerceDecomposePhases(alias(record, { max_phases: "maxPhases" }))`(Plan 125 R-06: snake_case 강제로 사라진 `maxPhases`를 복원한 뒤 R-02의 phases 강제 변환 적용).
- `function coerceDecomposePhases(record: Record<string, unknown>): Record<string, unknown>` — `phases`가 이미 배열이거나 없으면 그대로 반환. 문자열이면 JSON.parse 시도 후 배열이면 채택, `{"phases":[...]}` 봉투면 내부 배열을 채택(파싱 실패/비배열이면 원본 유지 — 스키마 검증이 보고하게 둠). `phases`가 객체(id-keyed map)면 `Object.values(...)`가 전부 객체일 때 그 배열을 채택.
- `function alias(input: Record<string, unknown>, aliases: Record<string, string>): Record<string, unknown>` — 각 `from→to` 쌍에 대해 두 값이 모두 존재하고 서로 다르면 `Conflicting tool input aliases` 예외를 던진다(값이 조용히 버려지는 것을 방지). 아니면 `to`가 비어 있을 때만 `from`의 값을 `to`로 복사하고, 항상 `from` 키를 삭제한다.

**로직 설명**: 약한 로컬 모델이 흔히 내는 두 가지 입력 실수를 스키마 검증 이전 단계에서 흡수한다 — (1) 도구마다 다른 필드명 별칭(`file_path` vs `path` 등), (2) `plan_decompose`의 `phases`를 JSON 문자열이나 봉투 객체, id-keyed 맵으로 보내는 경우. 실제로 배열이 아니거나 파싱 불가능한 값은 그대로 통과시켜 `SchemaValidator`가 정상적으로 거부하게 한다 — 즉 이 파일은 "알려진 관대한 형태"만 흡수하고 진짜 잘못된 입력의 검증은 약화시키지 않는다.

### `src/engine/tools/UnifiedPatch.ts`

**역할**: unified diff 형식의 patch를 파싱하고 워크스페이스 파일에 적용한다(`patch_file` 도구의 실제 구현이자 `ToolExecutor`의 undo `patchTargets()` 파싱에도 재사용됨).

**주요 export**:
- `interface PatchApplyResult { files: string[]; hunks: number }`
- `async function applyUnifiedPatch(workspaceRoot: string, patch: string): Promise<PatchApplyResult>` — `parseUnifiedPatch(patch)`로 파일별 patch를 얻은 뒤, **먼저 지우지 않는 대상 전부를 검사한다**(2026-10-22 QA 후속, C-BUG-001): 경계(심링크 탈출)와 기존 파일의 UTF-8 유효성(`isValidUtf8`) — 하나라도 UTF-8 이 아니면 아무 파일도 쓰지 않고 `nonUtf8EditRefusal("patch_file", 경로)` 로 예외(앞 파일만 쓰인 반쪽 패치를 남기지 않는다). 그 다음 각각에 대해: `newPath`가 `/dev/null`로 정규화되면 삭제로 처리(대상 파일이 존재하면 `unlink`), 아니면 대상 경로의 부모 디렉터리까지 심링크 탈출 여부를 검증(`verifyNoEscapingSymlinksPatch`)하고 기존 realpath가 워크스페이스 밖이면 거부, 원본 내용을 읽어(없으면 빈 문자열) `applyFilePatch`로 hunk를 적용한 뒤 `mkdir(recursive)` + `writeFileAtomicPatch`로 원자적 저장. 변경된 상대경로 목록과 전체 hunk 수를 반환.
- `function parseUnifiedPatch(patch: string): FilePatch[]` — `\r\n`을 `\n`으로 정규화 후 줄 단위 파싱. `--- <oldPath>` 다음 줄이 `+++ <newPath>`가 아니면 예외. `@@ -oldStart,oldCount +newStart,newCount @@` 헤더를 정규식으로 파싱(카운트 생략 시 1)하고, 이어지는 본문 줄을 `+`(add)/`-`(remove)/` `(context)/`\ No newline`(무시)로 분류하며 다음 헤더나 파일 경계까지 수집. 빈 줄은 컨텍스트로만 허용되며 다른 형태는 `invalid hunk line` 예외. 파일이 하나도 없으면 `patch contains no file changes` 예외.
- 내부: `FilePatch { oldPath?, newPath?, hunks: Hunk[] }`, `Hunk { oldStart, oldCount, newStart, newCount, lines }`, `applyFilePatch(content, filePatch): string`(hunk마다 context/remove 줄이 실제 파일 내용과 일치하는지 검증하며 순차 적용, 불일치 시 `patch context/removal mismatch near line N` 예외; 트레일링 개행 보존), `verifyNoEscapingSymlinksPatch`/`isUnderRoot`(경로 컴포넌트별 realpath가 워크스페이스 루트 아래인지 검증), `writeFileAtomicPatch`(임시 파일 작성 후 `rename`, 실패 시 임시 파일 정리), `normalizePatchPath`(`a/`/`b/` 접두사 제거, `/dev/null`→undefined), `workspacePath`(워크스페이스 밖 경로 거부).

**로직 설명**: 지원하는 patch 형식은 표준 unified diff(`--- a/…` / `+++ b/…` / `@@ -l,c +l,c @@` 헤더 + `+`/`-`/` ` 본문)이며, `+++ /dev/null`은 파일 삭제로 해석된다. 적용은 순수 문자열/라인 배열 연산(외부 `patch`/`git apply` 바이너리에 의존하지 않음)이라 컨텍스트/삭제 라인이 파일과 정확히 일치해야 하며, 불일치는 부분 적용 없이 즉시 예외로 실패한다(파일별로 개별 처리되므로 한 파일의 실패가 다른 파일 적용을 막지는 않지만, 그 파일 자체는 원자적 all-or-nothing이다 — 쓰기는 `writeFileAtomicPatch`로 tmp→rename). 모든 대상 경로는 워크스페이스 루트 안에 있어야 하며 부모 디렉터리 체인의 심링크 탈출도 별도로 검증한다.

### `src/engine/tools/UserQuestion.ts`

**역할**: `ask_user_question` 도구의 입력/출력 타입과 파싱 로직을 정의한다.

**주요 export**:
- `interface UserQuestionPrompt { questionId, toolCallId, question, choices?: string[], defaultAnswer?, input }`
- `interface UserQuestionResult { answered: boolean; answer?: string; reason: string; source?: "user" | "cli-answer" | "host" | "auto-default" | "inferred" }`
- `interface UserQuestionHandler { askUserQuestion(prompt: UserQuestionPrompt): Promise<UserQuestionResult> }`
- `function parseUserQuestionInput(input: unknown): Pick<UserQuestionPrompt, "question" | "choices" | "defaultAnswer" | "input">` — `question`이 비어 있으면 `"Input required."`로 대체. `choices`는 문자열 배열 중 비어있지 않은 항목만 필터(결과가 비면 `undefined`). `defaultAnswer`는 `defaultAnswer` 또는 (구버전 호환) `default` 필드에서 읽는다.

**로직 설명**: 순수 파싱 헬퍼로 실행 로직은 없다. `ToolExecutor.askUserQuestion`과 `baseTools.ts`의 `ask_user_question` 구현이 모두 이 함수로 입력을 정규화한 뒤 `UserQuestionHandler`(호스트별 구현: CLI는 `CliQuestionHandler`, VSIX는 사이드바 UI)에 위임한다.

### `src/engine/tools/SchemaValidator.ts`

**역할**: `ToolSpec.inputSchema`(제한된 JSON Schema 서브셋)에 대해 도구 입력을 검증하고, 실패 시 모델에게 되돌려줄 스키마 요약을 렌더링한다.

**주요 export**:
- `interface SchemaValidationResult { ok: boolean; errors: string[] }`
- `function validateToolInput(schema: JsonSchema | undefined, input: unknown): SchemaValidationResult` — 스키마가 없거나 `type!=="object"`이면 무조건 통과. 입력이 객체가 아니면 `input must be an object`. `schema.required`의 각 키가 `undefined`면 `<key> is required`. `schema.properties`의 각 필드에 대해 입력값이 있으면 `validateValue`로 재귀 검증.
- `function describeSchemaShape(schema: JsonSchema | undefined): string` — `type!=="object"`면 빈 문자열. 각 속성을 `key: type (required)?` 형태로 나열해 `"Expected shape: { ... }"`를 반환(속성이 없으면 빈 문자열이라 호출부가 무조건 이어붙여도 안전) — Plan 125 R-03, `ToolExecutor`가 거부 메시지에 부착.
- 내부: `validateValue(value, schema, path, errors, depth=0)` — `type` 불일치 시 그 자리에서 중단(이후 enum/범위 검사는 무의미), `enum`/숫자 `minimum`/`maximum`/문자열 `minLength`/`maxLength`를 선언된 것만 검사. `depth>=2`면 더 내려가지 않고, 배열이면 `items` 스키마로 각 원소를(depth+1), 객체면 `properties`/`required`를 한 단계 더 재귀 검증(현재 모든 도구 스펙이 array-of-object 이상 중첩하지 않음을 전제).
- `function matchesType(value, type): boolean` — `array`/`object`/`number`(`Number.isFinite`)/`integer`(`Number.isInteger`)/`string`/`boolean` 판정, 그 외 타입 문자열은 무조건 false.

**로직 설명**: 모든 검사가 "스키마가 명시적으로 그 제약을 선언했을 때만" 동작하는 opt-in 방식이라, 제약이 없는 필드는 항상 통과하며 기존 도구 스펙에 대해 새로운 거부를 만들지 않는다(Plan 117 F-10). 중첩 허용 깊이를 2단계로 못박은 것은 현재 스펙 중 그 이상 중첩하는 사례가 없기 때문이며, 적대적 입력에 대한 병리적 재귀를 방지하는 효과도 있다.

## impls/

### `src/engine/tools/impls/baseTools.ts`

**역할**: 항상 등록되는 기본 9종 도구(`read_file`/`write_file`/`edit_file`/`patch_file`/`glob`/`grep`/`bash`/`todo_write`/`ask_user_question`)의 실제 구현. 파일 IO, 워크스페이스 트리 탐색, 그리고 플랫폼을 가리지 않는 안전한 프로세스 실행(bash)까지 이 파일에 몰려 있다.

**주요 export**:
- `function createBaseTools(): ToolImplementation[]` — `BASE_TOOL_SPECS`를 이름으로 찾아 각 스펙에 `execute()`를 결합한 9개 구현을 반환. 개별 동작:
  - **`read_file`**: `resolveWorkspaceRealPath(root, path, "read")`로 심링크까지 검증된 경로를 얻고(ENOENT면 `File not found: … glob으로 경로를 다시 찾으라`는 안내와 함께 `ok:false`), **바이트로 읽어** `isValidUtf8`(`src/engine/runtime/Utf8Text.ts`)이면 종전처럼 `chunkFileContent(decodeUtf8(bytes), offset, limit)`(BOM 유지). UTF-8 이 아니면(2026-10-22 QA 후속, C-BUG-001) 맨 앞에 `[read_file: <path> is not UTF-8 …]` 안내를 붙이고, EUC-KR(CP949)로 오류 없이 풀리면(`decodeLegacyKoreanForDisplay`) 그 글자로, 아니면 U+FFFD 대체 문자열로 보여 준다 — 읽기 전용이며 편집 도구가 그 파일을 거절한다는 사실을 함께 말한다. 결과는 `ok:true`. **UTF-16**(독립 검토 review18-data 6, `detectUtf16`: BOM `FF FE`/`FE FF`, 또는 BOM 이 없어도 앞 4 KiB · 16 바이트 이상에서 한쪽 자리의 90% 이상이 NUL 이고 다른 쪽 NUL 이 10% 이하)은 `[read_file: … is UTF-16 LE/BE, not UTF-8 …]` 안내와 함께 그 인코딩으로 풀어 보여 준다(`decodeUtf16ForDisplay`). 편집 도구(edit_file · patch_file 은 거절, write_file 은 통째 교체 + 경고)의 판정은 `isEditableUtf8Text`(유효한 UTF-8 이고 UTF-16 모양이 아님)다 — BOM 없는 UTF-16LE 의 ASCII 는 유효한 UTF-8 이기도 해서 종전에는 편집이 통과했다. NUL 이 몇 개 섞인 UTF-8 텍스트는 편집 가능하다(오탐 방지 시험). 거절 문구(`nonUtf8EditRefusal`)는 할 수 있는 길만 말한다(review18-data 5): 사용자 승인을 받아 셸 명령으로 UTF-8 로 변환한 뒤 다시 읽고 편집하거나, 사용자에게 고쳐 달라고 하기, 또는 통째로 바꿀 것이면 write_file(원본 바이트는 /undo 로 돌아온다 — review20-final 2). `read_file` 의 안내도 "edit_file and patch_file will refuse to edit it (write_file may still replace the whole file)" 로 말한다. "그래도 쓰기" 옵션은 두지 않았다(보안 판단 필요).
  - **`write_file`**: `content`가 문자열이 아니면 예외. 기존 파일 존재 여부(`stat`)를 먼저 확인하고, 기존 일반 파일이 UTF-8 텍스트가 아니면(`isEditableUtf8Text` 거짓) **통째 교체는 하되 결과에 `warning`("The original file was not UTF-8 text …; it was replaced and the new content is saved as UTF-8. /undo restores the original bytes." — 되돌리기가 꺼져 있으면 마지막 문장 없음)을 싣는다**(2026-10-22 QA 후속, 출시 판정 리뷰 review20-final 2 — 한때 거절했지만 HEAD 에서 되던 의도적 교체(PowerShell 5.1 `>` 가 만든 UTF-16 · CP949 파일을 새 UTF-8 로)를 막았다. 조용한 손상은 부분 편집에서 생기고 그 거절(edit_file · patch_file)은 그대로다. 되돌리기 저장소는 원본 바이트를 담는다. 먼저 읽기(신선도) 규칙은 실행기 그대로). 그 뒤 `mkdir`+`writeFileAtomic`으로 저장하고, 기존 파일을 덮어썼다면 `replacedExisting`/`bytesBefore`/`bytesAfter`를 결과에 포함(Plan 104 F-4 — 덮어쓰기 blast radius 가시화). `bytes` · `bytesAfter` 는 `Buffer.byteLength(content, "utf8")` 바이트다(2026-10-22 QA 후속, C-BUG-008 — 종전에는 UTF-16 문자 수라 `bytesBefore`(stat 바이트)와 단위가 달랐다).
  - **`edit_file`**: `parseEditOps(args)`로 단일 `{search,replace,replaceAll?}` 또는 배치 `edits[]`를 얻고, 원본을 **바이트로 읽어 UTF-8 이 아니면 `ok:false` + `nonUtf8EditRefusal`**(C-BUG-001 — 종전에는 utf8 문자열로 읽고 써서 CP949 한글이 전부 U+FFFD 가 됐는데 성공을 보고했다. 실측 60B → 102B), 맞으면 `decodeUtf8`(BOM · CRLF · 혼합 줄끝 그대로) 메모리 버퍼에서 각 op을 순서대로 적용한다 — 정확 일치(`indexOf`)는 종전과 바이트 단위로 같다. `replaceAll` 없이 다중 매칭이면 예외. 정확 일치가 없을 때만(2026-10-30, 사용자 보고) ① **줄 끝 정규화** `findEolNormalizedMatches(buffer, search, replace)`: search 에 `\n` 이 있으면 파일에 실제로 있는 줄 끝(`countLineEndings` — CRLF 수 · 홀 LF 수)마다 search 를 그 줄 끝으로 바꾼 갈래를 찾고, 맞은 자리에는 replace 도 그 줄 끝으로 바꿔(`withLineEnding`) 넣는다(`spliceEolMatches`). 섞인 파일은 두 갈래를 모두 찾으므로 "맞은 구역의 줄바꿈이 모두 한 가지"일 때만 맞는다. 일치의 시작이나 끝이 CRLF 쌍 가운데(`\r` 과 `\n` 사이)인 자리는 두 갈래 모두 버린다(`splitsCrlfPair`, 독립 검토 S4). 두 갈래 일치를 합쳐 둘 이상이면 종전 모호성 예외, replaceAll 이면 전부 바꾼다. 결과에 `eolNormalized: [i]`. ② **이미 적용 인식** `isEditAlreadyApplied(text, op)` — 호출 쪽은 **원본(호출 전 내용)과 지금 버퍼 둘 다**에서 참을 요구한다(같은 배치의 앞 op 가 만든 글은 아님, 독립 검토 S3): replace 가 공백뿐(삭제)이면 아님, 글자(문자 · 숫자)가 있는 줄 2줄 미만**이거나** 공백 아닌 글자 40자 미만이면 아님(독립 검토 S2 — 종전 OR), replace 가 (정확 + 정규화 합산) 정확히 한 번(replaceAll 이면 한 번 이상) 있어야 하고, **위치 확인**: search 의 첫 공백 아닌 줄과 `lineSimilarity` ≥ 0.8(`ALREADY_APPLIED_STALE_SIMILARITY`)인 줄이 replace 자리(± 2줄, `ALREADY_APPLIED_SPAN_SLACK_LINES`, `lineNumberAt` 로 계산) 밖에 그 안의 최고 유사도 이상으로 있으면 옛 대상이 남은 것이라 아님. 참이면 그 op 를 건너뛰고 결과에 `alreadyApplied: [i]` 와 `note`. 모든 op 가 이미 적용이면(적용 치환 0) **쓰지 않고** `ok:true` · `replacements: 0` 을 돌려준다 — 실행기의 되돌리기 추적은 전 · 후를 찍지만 해시가 같아 `entryChanged`/`unchangedByHash` 가 바뀐 파일로 남기지 않고, 신선도 기억(`ToolExecutor.recordSeenAfterSuccess`)은 `replacements: 0` 인 edit_file 을 **본 것으로 적지 않는다**(독립 검토 S3 — 이전 기억은 그대로). 런타임(`ConversationRuntime` 의 `wroteNothing`)은 이런 호출을 `runFileEdits` · `runSuccessfulMutations` · `mutatedFiles` · `mutationRevision` 어디에도 세지 않는다(두 성공 갈래 모두, 결과 모양에 기댐 — 훅 · 게이트가 `replacements` 를 가리면 종전처럼 센다). ③ 그래도 없으면 `findNearestLine()`으로 가장 유사한 라인 **±4줄**(`NEAR_MATCH_CONTEXT_LINES`, 줄당 240자 · 창 2,000자 상한)을 줄 번호와 함께 싣고 `rereadInstruction(line)` — 제 줄(`\nNext: …`)에서 시작하는 "read_file offset=<line-10> limit=30 으로 다시 읽고 그 출력을 그대로 search 로(창을 보였을 때만 'N: 접두어 빼고'), grep · 부분 셸 출력 · 기억에서 만들지 말 것, 앞선 편집이 바꾼 구역이면 먼저 다시 읽을 것" — 을 붙여 예외. 모든 op이 성공해야만 1회 `writeFileAtomic`(all-or-nothing, Plan 104 F-3). `patch_file`(`UnifiedPatch.ts`)에는 이 정규화 · 인식을 넣지 않았다(줄 단위 hunk 일치라 공유할 코드가 없다).
  - **`patch_file`**: `applyUnifiedPatch(workspaceRoot, patch)`에 위임(비UTF-8 대상은 쓰기 전에 전부 거절 — 아래 `UnifiedPatch.ts`).
  - **`glob`**: `context.settings?.tools.glob.maxResults`(기본 1000, 입력 `limit`이 override)와 `offset`으로 `walkWithMeta`를 호출, `paths`/`truncated`/`total`/`nextOffset`/`capped`를 반환.
  - **`grep`**: `walk(root, "")`로 전체 파일 목록을 얻고(최대 300개만 스캔, 넘으면 `truncated:true`) 이진 파일은 건너뛰며 라인 단위 substring 매칭.
  - **`bash`**: 아래 "로직 설명" 참고 — 가장 복잡한 구현.
  - **`todo_write`**: `{ items: objectInput(input).items ?? [] }`를 그대로 echo(상태는 런타임 다른 곳에서 관리).
  - **`ask_user_question`**: `context.askUserQuestion`이 있으면 위임, 없으면 `Host must handle interactive questions.`로 실패.
- `function stripReadChunkHeader(content: string): string` — `chunkFileContent`가 붙인 `[file truncated: ...]`/`[showing lines ...]`/`[read_file: offset ...]` 헤더를 제거(다운스트림 재인덱싱 소비자용).
- `function isShellCommandNotFound(viaShell: boolean, exitCode: number): boolean` — 셸을 경유했고 exitCode가 127(POSIX) 또는 9009(cmd.exe)이면 true. 셸이 "프로그램을 찾을 수 없음"을 자신의 종료 코드로 보고하는 경우를 판별해 fix-loop 피드백 예산을 잘못 소모하지 않게 한다(Plan 126.2 U-02).
- `async function flushBashChildRegistry(options?: { includeRunning?: boolean }): Promise<void>` — 즉시(스로틀 없이) bash 자손 프로세스를 소탕하고 소탕한 뿌리를 레지스트리에서 지운다. 확장 `deactivate()`/CLI 종료 시 호출(Plan 109/111 Z-A/Z-5). Windows 스냅숏 마감은 **30초**(`FLUSH_SNAPSHOT_TIMEOUT_MS`)로, 주기적 청소의 8초(`WINDOWS_SNAPSHOT_TIMEOUT_MS`)보다 길다 — 실측(24코어)으로 1.5배 과포화에서 17~25초가 걸렸다(2026-09-25). 첫 시도가 스냅숏을 못 얻으면 **20초**(`FLUSH_RETRY_SNAPSHOT_TIMEOUT_MS`)로 한 번만 더 하고, 그래도 실패하면 Windows 뿌리는 레지스트리에 **남긴다**(다음 주기 청소가 다시 본다 — 종료 최악 50초, 루프 없음, 종합 QA 2026-10-17 BUG-055). 기본은 **끝난** 명령의 뿌리(`endedAtMs` 있음)만 보고 실행 중인 뿌리는 지우지도 않는다(H-3). `includeRunning: true` 는 실행 경로가 더는 돌지 않는 호스트 종료 전용이다 — 확장 `deactivate()`(실행을 중단하지 않고 내려간다)와 CLI 종료(watchdog 이 포기한 도구, J-G). 그때도 뿌리 PID 는 생성 시각이 맞을 때만 죽는다(`killWindowsDescendants`).
- 모듈 상태 `recentBashRoots: Map<string, BashRootRecord>` — 키는 `` `${pid}:${spawnedAtMs}` ``(종합 QA 2026-10-17, J-G). PID 만 키로 쓰면 끝난 명령 A 의 PID 를 보존 기간(10분, 끝난 시각부터 셈) 안에 새 명령 B 가 받았을 때 B 의 등록이 A 의 기록을 덮어 A 의 고아를 다시 찾지 못했다. `BashRootRecord.endedAtMs` 는 도구 결과가 정해진 시각이며, 5분 주기 청소(`sweepBashDescendants`)는 끝난 뿌리만 본다 — 600초까지 허용되는 `npm test` 가 도는 중에 청소가 그 트리를 죽이던 것이 H-3 이다. POSIX 는 끝난 뿌리 PID 가 지금 살아 있으면(다른 프로세스가 재사용) 그룹 kill 을 하지 않는다. 시험 전용 `registerBashRootForTests(pid, platform, spawnedAtMs)` 가 실제 bash 없이 뿌리를 등록한다.

**로직 설명**:
- **경로 안전성**: `workspacePath()`가 `path.relative`로 워크스페이스 탈출(`..` 또는 절대경로화)을 거부하고, `resolveWorkspaceRealPath(root, value, mode)`가 심링크까지 realpath로 재검증한다(`"read"`는 대상이 존재해야 하고 대상+realpath 모두 워크스페이스 안, `"write"`는 아직 없어도 되지만 부모 디렉터리 체인을 `verifyNoEscapingSymlinks`로 검증).
- **glob/grep 트리 순회**: `collectMatches()`가 스택 기반 DFS로 워크스페이스를 순회하며 `DEFAULT_WALK_IGNORED_DIRS`(`.git`/`.connect-code`/`node_modules`/`__pycache__`/`.venv` 등)는 디렉터리 진입 자체를 건너뛰고(Plan 100), 심링크는 무시하며, 방문한 realpath를 추적해 순환을 방지한다. `WALK_HARD_CEILING`(100,000)에 도달하면 `capped:true`로 조기 종료. `walkWithMeta()`는 정렬된 전체 목록을 얻은 뒤 `offset`/`limit`로 페이지를 잘라 `nextOffset`을 계산 — 호출자가 `truncated`가 false가 될 때까지 반복하면 전체를 페이징해서 읽을 수 있다. `fileMatcher()`는 패턴에 glob 메타문자(`*?[]{}`)가 없으면 대소문자 무시 substring 매칭으로, 있으면 `globToRegex()`(`**`/`*`/`?`를 정규식으로 변환, 대소문자 무시)로 처리한다.
- **근접 매칭 힌트**: `findNearestLine()`은 `levenshtein()`/`lineSimilarity()`(0..1, `NEAR_MATCH_MAX_LINE_CHARS` 초과 라인은 0점)로 실패한 `search` 문자열과 가장 유사한 파일 라인을 찾되(`NEAR_MATCH_MAX_LINES_SCANNED=5000`까지만 스캔), 유사도가 0.5 미만이면 힌트를 주지 않는다(노이즈 방지).
- **bash 실행**: `command` 앞의 `cd <dir> &&` 접두사를 `extractCdPrefix()`로 분리해 `resolveCdTargetCandidates()`가 제시하는 후보 중 워크스페이스 안쪽으로 realpath 검증되는 첫 후보를 `effectiveCwd`로 채택한다(모델이 절대경로로 `cd && ...`를 즐겨 쓰는 습관에 대응). `classifyBashCommand()`로 lane을 분류하고 `laneEvent`를 emit한 뒤, `classifyAndTokenizeShellFreeCommand()`가 성공하면 shell 없이 `execFile`로 직접 실행(`resolveTokenizedCommand`), 실패(파이프/리다이렉트/`&&`/치명적 명령 등)하면 `resolveShellCommand()`로 플랫폼 셸(Windows PowerShell / POSIX sh)에 위임한다 — 셸 문자 자체를 차단하지 않고 안전 판단은 전부 `classifyBashCommand`의 `critical` 플래그(→ PermissionPolicy 승인)에 맡긴다(Plan 98). 실행은 `new Promise`로 감싸 다음을 조율한다: (1) soft timeout(`effectiveTimeoutMs`, 입력 `timeout`(초) 또는 `settings.tools.bash.timeoutMs` 또는 기본 120s) 도달 시 `killProcessTree(SIGTERM→3s 후 SIGKILL)`; (2) hard deadline(soft timeout + `BASH_HARD_DEADLINE_GRACE_MS=10s`)에서도 콜백이 안 오면 Windows는 `killWindowsDescendants`, POSIX는 강제 SIGKILL 후 합성 실패 결과로 `finish()`; (3) `abortSignal` 발생 시 즉시 SIGTERM→3초 후 SIGKILL escalation과 함께 `BASH_ABORT_DEADLINE_GRACE_MS=3s` 후 강제 종료(Stop이 원래 타임아웃까지 기다리지 않게); (4) 출력 바이트를 직접 추적해 `BASH_MAX_BUFFER`(10MB)를 넘으면 `killProcessTree`(execFile 자체 maxBuffer는 그 2배를 백스톱으로만 사용); (5) 성공적으로 완료된 명령이 남긴 백그라운드 자손은 POSIX는 `finish()`에서 즉시, Windows는 주기적 janitor(`sweepBashDescendants`, 5분 간격)가 나중에 정리(Plan 109/111 Z-1/Z-A). 출력은 `encoding:"buffer"`로 받아 `decodeShellOutput()`으로 디코딩(로컬라이즈드 Windows의 mojibake 대응)하고, `shapeStdout()`(head 1536/tail 2048자)·`shapeStderr()`(성공 시 마지막 5줄로 요약, 실패 시 tail 1024자)로 절단한다. 실패 시 `posixOnlyCommandHint`/`moduleNotFoundHint`/`watchModeCommandHint`(타임아웃일 때만) 순으로 힌트를 결합하고, `spawnFailed`(errno 문자열 코드 또는 `isShellCommandNotFound`)와 `timedOut`/`aborted` 플래그를 결과에 실어 "실행 후 실패"와 "실행 자체 불가"를 하류(fix-loop 예산 판정)가 구분하게 한다. 2026-10-29: PowerShell 에서 `Select-Object -First N`·`-Index` 단계가 앞 명령을 멈춰 -1(4294967295)로 끝난 결과(`pipelineStoppedBySelectFirst`)는 실패가 아니라 `ok: true`·`exitCode: null`·`exitCodeUnknown: true`·`note`(`SELECT_FIRST_EXIT_NOTE`)로 보고한다. 시간 초과·출력 상한·취소는 이 판정에서 빠져 그대로 실패다.
  - 셸을 거친 실행(`shell: "shell"`)의 결과에는 `shellKind`(`powershell` | `sh`)가 실린다(2026-10-30) — 런타임의 test/build 진전 판정(`isRealTestBuildPass`)이 출력 꼬리 파이프가 붙은 통과를 믿을지 정한다(PowerShell 래퍼는 네이티브 종료 코드를 지키고 POSIX 셸은 마지막 단계의 것을 낸다).

**Plan 169**: `createBaseTools(options?: { readFileByteOffset?: boolean })` — 켜면 read_file 스펙에 `byteOffset` 이 생긴다(게이트 켜짐 때만, `readFileSpecWithByteOffset`). read_file 은 `context.readFileMaxBytes` 가 있으면 `chunkFileContentCapped`(줄 경계에서 멈추고 다음 `offset`, 한 줄이 넘으면 코드포인트 경계에서 잘라 `lineContinues=true, nextByteOffset=N` — `[file truncated: …]` 머리말이라 `stripReadChunkHeader` 가 뗀다), 없으면 종전 `chunkFileContentByLines`. grep 은 일치 수 상한(`tools.grep.maxMatches`, 기본 `GREP_DEFAULT_MAX_MATCHES` 500 — 게이트와 무관한 결함 수정): 넘으면 `roundRobinByFile`(파일마다 돌아가며) + `totalMatches` · `matchesTruncated:true`, 게이트가 켜졌으면 전체 목록을 sink `result` 로. 상한 이하는 결과가 수정 전과 같다. bash 는 `artifactSink` 가 있을 때만 stdout · stderr 조각(참조)을 sink 로 흘리고(`decodeShellOutputDetailed` 디코더), 강제 결과(abort 유예 · 하드 데드라인)에 받은 부분을 넣고 `partialOutput:true`, 콜백 경로의 취소에 `aborted:true`, 10 MB 상한으로 실제로 끊겼을 때만 sink `truncatedRaw`.

### `src/engine/tools/impls/extraTools.ts`

**역할**: 기본 9종 이후의 확장 도구(웹/캘린더/텔레그램/OTel/OAuth 상태 조회, plan/goal/phase 신호 도구, Second Brain, sub-agent 위임 계열, worker task, skill lookup 등)를 생성한다. LSP/AstGrep 도구도 설정에 따라 이 파일에서 조건부로 합류시킨다.

**주요 export**:
- `const EXTRA_TOOL_SPECS: ToolSpec[]` — 25개 스펙: `web_fetch`(network), `web_search`(network), `agent_university_status`(network), `calendar_status`(network), `calendar_list_events`(network), `telegram_status`(network), `otel_status`(read), `oauth_status`(read), `lsp_query`(read, 실질적으로는 "언어 서버 없음" 고정 응답), `sandbox_probe`(execute-light), `doctor_report`(write), `plan_decompose`(internal), `goal_progress`(internal, goal-iteration 전용 등록), `phase_status`(internal, plan-phase 전용 등록), `brain_query`/`brain_read`(read)/`brain_write`(write-light), `agent`(write-light), `multi_agent`(write-light), `apply_agent_merge`(write-light), `skill_lookup`(read), `run_log_lookup`(read), `worker_task`/`worker_task_output`/`worker_task_stop`(write-light).
- `function createExtraTools(settings: ConnectSettings, secrets?: ApiKeyStore, skillIndex?: SkillIndex, agentCatalog?: AgentCatalog, lspAdapter?: LspAdapter, runPurpose?: ToolRunPurpose): ToolImplementation[]` — 메인 팩토리. `runPurpose==="plan-decomposition"`이면 `plan_decompose`의 `inputSchema`를 `required:["objective","phases"]` + `phases.items`가 `title`/`objective` 필수인 강화형으로 교체(그 외 purpose는 느슨한 스키마 유지). 호출 스코프의 `Set`으로 `rejectedUnderspecifiedObjectives`(objective당 1회만 모호함 경고)와 `phasesMissingOnDecomposeTurn`(decomposition 턴에서 phases 누락 1회만 재요청)을 추적한다. 조건부로 합류: `settings.tools.lsp.enabled`면 `createLspTools(lspAdapter)`, `settings.tools.astGrep.enabled`면 `createAstGrepTools(settings)`, `settings.secondBrain.enabled`면 `createBrainTools(settings)`, `settings.memory.enabled && settings.memory.recall.toolEnabled`면 `createRunHistoryTools(settings)`, 항상 `createDelegateTaskTool(agentCatalog)`와 `createBackgroundDelegationTools(settings)`, `skillIndex && settings.skills.embeddedMcp.enabled`면 `createSkillMcpTools(new SkillMcpManager(...))`, `runPurpose==="goal-iteration"`이면 `goal_progress`, `runPurpose==="plan-phase"`이면 `phase_status`.
- `function normalizePhase(raw: unknown, fallbackId: () => string): PhaseRecord | null`(export) — `title`도 `objective`도 없는 phantom phase는 `null`(호출자가 제거), 그 외 `id`/`kind`(`VALID_PHASE_KINDS`에 없으면 `"program"`)/`acceptance`/`dependsOn`을 정규화. `id` 와 `dependsOn` 은 `PlanStore.normalizePhaseId`/`normalizePhaseDependsOn` 으로 `[A-Za-z0-9._-]`(64자 이하)에 맞춘다 — 이미 안전한 id 는 그대로, 아니면 남은 글자 + 원문 sha1 6자리(같은 원문은 같은 id 라 의존이 따라가고, 글자를 지운 두 id 가 겹치지 않는다). 저장된 옛 기록은 다시 쓰지 않는다(종합 QA 2026-10-17, 검토 L-3). `salvagePhasesFromText` 도 같은 규칙.
- 비공개 팩토리: `createRunHistoryTools(settings)`(`run_log_lookup` — `RunHistoryService.lookupRun`으로 과거 run의 요청/타임라인/종료 사유/최종 응답을 조회, `runId` 형식을 정규식으로 사전 검증, `redactDigest()`로 민감정보 제거), `createBrainTools(settings)`(`brain_query`/`brain_read`/`brain_write` — `OkfVaultStore`로 Second Brain vault 질의/열람/저장, 본문은 `MAX_BODY=2000`자로 truncate).
- 헬퍼: `truncate`, `objectInput`, `looksUnderspecified(objective)`(12자 미만 또는 단어 3개 미만이면 true), `readString`/`stringField`, `safeWorkspacePath`(doctor_report용, 심링크 탈출 검증 포함), `normalizeMultiAgentTask`/`buildParallelAgentObjective`/`firstScopeOverlap`/`scopesOverlap`/`normalizeScope`, `stringFromAny`/`stringListFromAny`, `safeBranch`/`uniqueSlug`(브랜치/worktree slug 생성, 랜덤 접미사로 충돌 방지).

**로직 설명**: 개별 도구 중 특히 복잡한 것들.
- **`plan_decompose`**: `runPurpose==="plan-phase"`나 `"goal-iteration"`이면 execute() 레벨에서도 즉시 거부한다(`ToolVisibilityPolicy`의 provider-schema 숨김을 `tool_search`/직접 executor 우회까지 확장 — Plan 124 R-08/V-10). `settings.ambiguityGate.enabled`이고 scope가 `"goal"`이 아니며 `looksUnderspecified(objective)`이고 아직 이 objective로 거부한 적이 없으면 `ask_user_question`을 먼저 쓰라고 안내하며 거부(재시도는 통과). `runPurpose==="plan-decomposition"`이고 `phases`가 없으면 최초 1회 `phases[]`를 요구하며 거부(재시도는 통과, `plan` 이벤트로 워크플로 카드에도 노출). `planStore`가 있으면 현재 세션의 zero-progress 활성 plan(`isZeroProgress && isReusableLive`, 단 `paused` 상태는 재사용 대상에서 제외 — Plan 124 R-03/V-02)을 재사용하거나(objective/phases가 실제로 달라졌으면 그 자리에서 갱신), 없으면 `planStore.create(...)`로 새 plan을 만든다.
- **`agent`**: `create`/`list`/`status`/`cancel`/`start` 액션. `runPurpose==="goal-iteration"`이면 거부(`/agents start`가 필요한 pending-only 레코드는 goal이 완결시키지 못함). `start`는 `cliWorkerLifecycle` 또는(secrets/settings 없으면) `worktreeBackedLifecycle`로 `SubagentRunner`를 실행.
- **`multi_agent`**: 여러 task를 한 번에 생성/실행. `start!==true`인 goal-iteration 호출은 거부. `context.settings.mode==="multi-edit"`이면 `MultiEditStore`/`MultiEditOrchestrator`에도 미러링하고, 같은 objective의 최근 재실행 횟수나 재사용된 plan의 `launchCount`가 `MAX_MULTI_AGENT_LAUNCHES=3`(또는 세션 전체 재시작이 그 3배)을 넘으면 재실행을 멈추고 merge plan만 보고하도록 강제한다(재실행 루프 가드). `orchestration` 파라미터(또는 저장된 plan의 mode, 또는 `multiEdit.orchestrationMode`)에 따라 `runner.runManySupervised`(메인 에이전트가 각 결과를 리뷰하며 최대 `maxReviewRounds`까지 재실행)나 `runner.runMany`(완전 병렬, 리뷰 없음)로 분기하며, 병렬 모드는 `applyMergeOnAccept`가 켜져 있으면 `applyAgentBranchMerges`로 자동 병합, supervised 모드는 자동 병합하지 않고 `apply_agent_merge` 호출을 안내한다.
- **`apply_agent_merge`**: `task_ids` 또는 `all:true`로 완료된 agent task의 브랜치를 골라 `MergeCoordinator().plan(selected).mergeOrder`(의존성 순서)대로 `applyAgentBranchMerges`에 위임. 합치기 전에 `refuseAgentMerge` 를 거치고, 거절이면 `skipped` · `blocked:true` 로 돌려 같은 거절의 반복을 반복 방지가 멈춘다.
- **`refuseAgentMerge(context, branches)`** (묶음 F 결정 3): `context.confirmAgentMerge` 가 있을 때(`PermissionPolicy.requiresAgentMergeApproval` — PLAN · EDIT · MULTI-EDIT)만 묻는다. `previewAgentBranchMerges` 가 undefined(합칠 것 없음)면 카드도 없다. `multi_agent` parallel 자동 병합과 `apply_agent_merge` 가 부른다. `ToolExecutor.confirmAgentMerge` 는 `permission-request` · `permission-result` 를 내고 `critical:true` + `AGENT_MERGE_POLICY_TAG` 로 프롬프터에 묻는다. `apply_agent_merge` 의 거절은 `ok:false` + `reason: AGENT_MERGE_NOT_APPROVED`(`specs.ts`)이고, `ToolExecutor` 가 이 이유를 보고 `policyDenied:"user-denied"` 로 돌려주며 `captureMutationBefore` 가 남긴 경로 없는 쓰기 기록(`unpathedToolEffect`)을 거둔다. 그래서 카드는 "거부됨" 이고 추적 경고가 없으며, 되풀이는 거부 횟수 상한이 멈춘다. `multi_agent` 자동 병합의 거절은 위임이 실제로 돌았으므로 `ok:true` + `delivery.skipped` 그대로다.
- 그 외 `web_fetch`/`web_search`/`calendar_*`/`telegram_status`/`otel_status`/`oauth_status`/`doctor_report`/`worker_task*`/`skill_lookup`은 각각 대응하는 서비스/스토어를 얇게 감싼 단순 위임이다.

**Plan 169**: web_fetch 는 `context.artifactSink` 가 있으면(게이트 켜짐) 본문 전체를 sink `body`(content-type)로 흘리고, HTML 이면(`looksLikeHtml`) 원시 HTML 앞 20,000자 대신 `{status, url, title, tables, text}`(`extractHtmlDocument` — parse5, script · style 제외), 아니면 본문 전체 `text`(게이트가 줄인다). sink 가 없으면 종전 그대로.

### `src/engine/tools/impls/RegistryTools.ts`

**역할**: 현재 등록된 도구 registry, 스킬, provider/profile 상태를 모델이 조회할 수 있게 하는 읽기 전용 도구 3종을 만든다.

**주요 export**:
- `function createRegistryTools(registry: ToolRegistry, settings: ConnectSettings): ToolImplementation[]` — 3개 구현:
  - **`tool_search`**(permission `read`) — `query`(대소문자 무시)/`limit`(1~100, 기본 20). `registry.specs()`를 순회하며 `"<name> <description> <permission>"` 문자열에 query가 포함되는 스펙만 걸러 `{name, description, permission, inputSchema}`로 잘라 반환.
  - **`skill`**(permission `read`) — `action`(기본 `"list"`)/`name`. `GstackLoader(context.workspaceRoot)`를 매 호출마다 새로 생성해 `list()`(각 스킬의 `name`/`title`/`path`) 또는 `read`(`name` 필수, 없으면 `ok:false`)를 수행. 알 수 없는 action은 `ok:false`.
  - **`registry_status`**(permission `read`) — 인자 없음. `settings.activeProfileId`, `settings.profiles`를 시크릿 없이 요약(`id`/`label`/`engine`/`model`/`baseUrlConfigured`)하고 `registry.names()`를 함께 반환.
- 내부: `stringField(input, key)`/`numberField(input, key)` — 관대한 필드 추출 헬퍼.

**로직 설명**: 세 도구 모두 순수 조회이며 부수효과가 없다. `registry_status`는 이름 그대로 "시크릿 없는" 상태 리포트를 표방하므로 `baseUrlConfigured`처럼 존재 여부만 boolean으로 노출하고 실제 URL/키 값은 절대 포함하지 않는다. `skill` 도구는 매 호출마다 `GstackLoader`를 새로 만들기 때문에 파일시스템 변경(새 SKILL.md 추가 등)이 재시작 없이 곧바로 반영된다.

### `src/engine/tools/impls/WebSearch.ts`

**역할**: `web_search` 도구의 실제 검색 로직 — 설정된 provider(DuckDuckGo/Firecrawl)에 따라 분기하는 헬퍼 모듈. 이 파일 자체는 `ToolSpec`/`ToolImplementation`을 만들지 않으며, `extraTools.ts`의 `web_search` 스펙 구현이 `runWebSearch()`를 그대로 호출한다.

**주요 export**:
- `type WebSearchStatusCode = "disabled" | "duckduckgo_degraded" | "duckduckgo_configured" | "firecrawl_disabled" | "firecrawl_missing_key" | "firecrawl_configured"`
- `interface WebSearchToolResult { provider, query, status: WebSearchStatusCode, degraded: boolean, maxResults: number, results: Array<{title, url, snippet?}>, message: string }`
- `async function runWebSearch(settings: ConnectSettings, secrets: ApiKeyStore | undefined, query: string): Promise<{ ok: boolean; content: WebSearchToolResult }>` — `settings.integrations.webSearch.enabled`가 false면 `status:"disabled"`로 즉시 `ok:false`. `maxResults`는 `settings.integrations.webSearch.maxResults`를 1~99로 clamp(기본 5; 2026-10-21 에 20→99. 로더·CLI 는 이 값을 묶지 않으므로 이 줄이 유일한 상한이다. Firecrawl v1 `/search` 의 `limit` 허용 범위는 1~100). `provider==="firecrawl"`이면 `firecrawlSearch(...)`, 아니면 `duckduckgoSearch(...)`로 위임.
- `async function duckduckgoSearch(query, maxResults): Promise<{ok, content}>` — `new DuckDuckGoClient().search(query, maxResults)`. 결과가 0개면 `ok:false, status:"duckduckgo_degraded"`(Instant Answer API는 직답형 질의에 최적화돼 있어 일반 검색에 자주 빈 결과를 반환한다는 안내 메시지 포함, Firecrawl 전환을 제안). 예외 발생 시에도 같은 `degraded` 상태로 메시지만 오류 내용으로 교체.
- `async function firecrawlSearch(settings, secrets, query, maxResults): Promise<{ok, content}>` — `settings.optional.firecrawl.enabled`가 false면 `status:"firecrawl_disabled"`. `resolveFirecrawlApiKey(settings, secrets)`로 API 키를 못 구하면 `status:"firecrawl_missing_key"`(어떤 secret ref를 설정해야 하는지 안내). 있으면 `new FirecrawlClient().search(query, apiKey.value, maxResults)`; 성공 시 `ok:true, status:"firecrawl_configured"`, 예외 시 `ok:false`(같은 status, 메시지에 오류).

**로직 설명**: 두 provider 모두 "실패"를 두 종류로 구분해 반환한다 — 설정/키 자체가 없는 구성 오류(`*_disabled`/`*_missing_key`)와, 구성은 됐지만 이번 호출이 실패하거나 결과가 없는 런타임 열화(`*_degraded`/`firecrawl_configured`+메시지). 이 구분 덕분에 모델이 "다시 시도해야 하는 상황"과 "설정을 바꿔야 하는 상황"을 결과의 `status`만으로 구분할 수 있다.

### `src/engine/tools/impls/skillMcpTools.ts`

**역할**: 스킬(SKILL.md)에 내장된 MCP 서버를 나열/시작/중지하는 3개 도구를 `SkillMcpManager`에 위임해 생성한다.

**주요 export**:
- `const SKILL_MCP_LIST_SPEC: ToolSpec`(permission `read`, 인자 없음) / `SKILL_MCP_START_SPEC: ToolSpec`(permission `write`, `skillName` 필수) / `SKILL_MCP_STOP_SPEC: ToolSpec`(permission `write-light`, `skillName` 필수)
- `function createSkillMcpTools(manager: SkillMcpManager): ToolImplementation[]` — 3개 구현:
  - **`skill_mcp_list`**: `manager.listAll()`을 `{skillName, mcpName: e.config.name, transport, status}` 배열과 `total`로 매핑.
  - **`skill_mcp_start`**: `skillName`이 없으면 `ok:false`. `manager.start(skillName, context.workspaceRoot)`가 성공하면 `{serverId, message}`, 실패하면 `{reason: result.reason}`.
  - **`skill_mcp_stop`**: `skillName`이 없으면 `ok:false`. `manager.stop(skillName)` 성공/실패에 따라 동일한 형태로 응답.
- 내부: `getStr(input, key): string` — 관대한 문자열 추출(없으면 빈 문자열).

**로직 설명**: 이 파일은 상태를 직접 갖지 않고 전부 주입받은 `SkillMcpManager` 인스턴스(실제 서버 프로세스 시작/중지, 상태 추적)에 위임하는 얇은 어댑터다. `skill_mcp_start`가 `permission:"write"`(승인 필요)인 반면 `skill_mcp_stop`은 `"write-light"`인 것은 서버를 새로 실행하는 쪽이 정지시키는 쪽보다 더 신중한 승인을 요구한다는 정책을 반영한다.

### `src/engine/tools/impls/delegateTaskTool.ts`

**역할**: `AgentCatalog`의 카탈로그 에이전트(sisyphus/oracle/librarian/explore 등) 하나에게 단일 작업을 위임하는 `delegate_task` 도구. 포그라운드(즉시 대기) 실행과 백그라운드(태스크ID만 즉시 반환) 실행을 모두 지원한다.

**주요 export**:
- `const DELEGATE_TASK_SPEC: ToolSpec`(permission `write-light`) — `title`/`prompt` 필수, `category`/`agent_id`/`background`/`write_scope`/`depends_on`/`acceptance`/`verify_command` 선택.
- `function createDelegateTaskTool(catalog?: AgentCatalog): ToolImplementation` — `execute(input, context)`가 다음을 수행:
  - `title`/`prompt` 공백 검증, `settings.agents.catalog.enabled`/`disabledAgentIds` 확인.
  - `agentId`(직접 지정) 또는 `category`(delegatable한 첫 매치)로 `AgentCatalog`에서 descriptor를 조회 — 못 찾으면 delegatable 에이전트 목록과 함께 `ok:false`.
  - `checkWorktreeSourcePreflight(workspaceRoot)`로 워크스페이스에 커밋된 소스가 없으면(빈 worktree로 sub-agent가 실패할 것이므로) `blocked:true`로 즉시 보고(Plan 65 RA-3).
  - `depends_on`을 `ParallelAgentTaskStore`/`WorkerTaskStore`의 기존 task id 집합과 대조해 존재하지 않는 id가 있으면 `dangling_dependency`로 사전 거부(enqueue 전 검증, Plan 118 F-09).
  - `buildDelegateObjective()`로 에이전트 persona/작업 설명/depends_on/acceptance/verify_command를 하나의 objective 문자열로 합성.
  - `background:true`면 `ParallelAgentTaskStore.add()`로 agent record를, `WorkerTaskStore.create()`로 worker record를 만들고(worker 생성 실패 시 agent record를 `failed`로 보상 정리) 서로의 id를 역방향 링크한 뒤, `depends_on`이 미완료면 `blockedOnDeps`로 park(즉시 enqueue 안 함), 아니면 `enqueueBackgroundAgentWork(...)`로 큐에 등록하고 `{taskId, agentTaskId, status, queue:{capacity, inFlight, pending}}`를 즉시 반환.
  - `background`가 아니면 `SubagentRunner({lifecycle}).run(task, abortSignal)`로 동기 실행 후 결과(`agent`/`taskId`/`status`/`worktreePath`/`message`/`error`)를 반환.
- 내부: `buildDelegateObjective(displayName, systemPromptHint, prompt, {dependsOn, acceptance, verifyCommand})`, `stringFromAny`/`stringListFromAny`(다중 키 별칭에서 첫 값 채택), `safeBranch(value)`(브랜치/디렉터리 안전 slug화), `uniqueSlug(value)`(비-ASCII 제목 충돌 방지를 위한 랜덤 접미사 추가).

**로직 설명**: readonly 에이전트는 `effectiveSettings.permissions.defaultMode="readOnly"`로 강제되고 `writeScope`가 빈 배열로 고정된다. 실행 lifecycle은 `context.secrets`와 `effectiveSettings`가 모두 있으면 `cliWorkerLifecycle`(실제 CLI 워커를 별도 worktree에서 실행), 아니면 `worktreeBackedLifecycle`(worktree만 준비, 실제 AI 워커는 실행되지 않음)로 선택된다. 백그라운드 경로는 `ParallelAgentTask`(agent 관점 레코드)와 `WorkerTaskRecord`(worker 관점 레코드) 두 저장소를 항상 쌍으로 유지하며, 어느 한쪽 생성이 실패해도 고아 레코드가 남지 않도록 보상 정리를 수행한다.

### `src/engine/tools/impls/backgroundDelegationTools.ts`

**역할**: `delegate_task`/`multi_agent`(background) 등이 큐에 넣은 백그라운드 워커 작업의 상태를 조회(`background_output`)하고 취소(`background_cancel`)하는 2개 도구.

**주요 export**:
- `const BACKGROUND_OUTPUT_SPEC: ToolSpec`(permission `read`, `task_id` 필수) / `BACKGROUND_CANCEL_SPEC: ToolSpec`(permission `write-light`, `task_id` 필수)
- `function createBackgroundDelegationTools(settings?: ConnectSettings): ToolImplementation[]` — 2개 구현:
  - **`background_output`**: `WorkerTaskStore.evictStale()`로 오래된 레코드를 먼저 정리한 뒤 `store.findByEitherId(taskId)`(worker task id 또는 연결된 agent task id 둘 다 허용)로 조회. 못 찾으면 `task_not_found`. 상태별로 다른 필드를 덧붙인다 — `completed`는 `result`/`completedAt`, `staged`(Plan 117 F-09: 워크트리만 준비되고 AI 워커가 실제로 실행되지 않은 경우)는 완료된 작업이 아니라는 `note`, `failed`는 `error`, `cancelled`/`stopped`는 기본 필드만, 그 외(진행 중)는 `startedAt`/`output`.
  - **`background_cancel`**: `findByEitherId`로 조회 후 이미 `completed`/`staged`/`failed`면 `already_completed`로 거부. `backgroundCancellationRegistry.cancel(taskId, "background_cancel")`로 실제 in-flight `SubagentRunner`를 abort 시도하고, `store.cancel(existing.id)`로 레코드 상태를 갱신하며, 연결된 `agentTaskId`가 있으면 `ParallelAgentTaskStore`의 상태도 `cancelled`로 미러링. 응답에 `aborted`(실제로 in-flight 프로세스를 abort했는지) 여부를 포함.
- 내부: `getArgs(input)` — 관대한 객체 캐스팅. `task_id`/`taskId` 양쪽 키를 모두 허용.

**로직 설명**: 두 도구 모두 worker task id와 그것과 연결된 agent task id 중 어느 쪽으로 조회하든 동일하게 동작하도록 `findByEitherId`를 사용한다 — `delegate_task`의 응답이 `taskId`와 `agentTaskId`를 모두 노출하기 때문에, 모델이 둘 중 하나만 기억해도 상태 조회/취소가 가능해야 한다는 요구 때문이다. `background_cancel`은 저장소 상태 갱신과 실제 프로세스 취소(`backgroundCancellationRegistry`)를 별개로 수행하고 그 결과를 `aborted` 플래그로 구분해, "레코드는 취소로 표시됐지만 프로세스가 이미 끝나 있었다"는 경우도 정확히 보고한다.

## impls/Bash/

이 네 파일은 서로 협력해 bash 도구의 명령 분류·검증(BashValidation)·환경 해석(CommandEnvironment)·셸-프리 토큰화(ShellFreeCommand)·플랫폼별 실제 실행(PlatformCommandRunner)을 각각 담당한다.

### `src/engine/tools/impls/Bash/BashValidation.ts`

**역할**: 임의의 셸 명령 문자열을 lane(카테고리)으로 분류하고, 승인이 필요한 critical 명령을 판별한다. 이 분류는 bash 도구뿐 아니라 undo 스캔 필요 여부(`requiresPlanFirstForBashLane`)와 다른 검증 지점(Goal/Plan verifier)에서도 재사용된다.

**주요 export**:
- `type BashValidationLane = "read_only" | "workspace_write" | "test_build" | "network" | "destructive" | "outside_workspace" | "secret_risk" | "long_running" | "unknown"`
- `interface BashValidationResult { critical: boolean; lane: BashValidationLane; reason: string; opaqueEffects?: true; scriptFile?: true }` — `opaqueEffects`(인라인 코드 · 변수 경로, 종합 QA 2026-10-17 A2)와 `scriptFile`(스크립트 **파일** 실행, P2-7)은 `critical` 이 아닐 때만 붙는 표식이다. `scriptFile` 은 판정 · 사유를 바꾸지 않고, 엄격 모드(`run.confirmScriptExecution`)를 켠 RUN 자동 승인만 본다(`PermissionPolicy`).
- `const SCRIPT_FILE_REASON`(export) — 엄격 모드가 승인 카드에 덧붙이는 영어 사유. `runtimeMessages` 에 같은 문장의 한국어가 있다.
- `interface BashValidationOptions { workspaceRoot?: string; environment?: CommandEnvironment }`
- `function classifyBashCommand(command: string, options?: BashValidationOptions): BashValidationResult` — **순서가 중요한** 검사 체인(빈 명령 → `secret_risk` → `outside_workspace` → 특권상승(critical) → pipe-to-shell(critical) → 파괴적 명령(critical) → 파일 이동/삭제(critical) → `network` → `long_running` → `workspace_write` → `test_build` → `read_only` → `unknown`). 앞선 위험 검사가 뒤의 (비-critical) network 검사보다 먼저 평가되도록 고정돼 있다 — 예: `curl ... | sh`가 `network`로 오분류되지 않게 pipe-to-shell 검사가 network보다 먼저.
- `function requiresPlanFirstForBashLane(lane: BashValidationLane): boolean` — `workspace_write`/`destructive`/`outside_workspace`/`secret_risk`일 때 true(Plan First 게이트 및 undo bash-scan 대상).

**로직 설명**: 개별 판별 함수들은 정규식 기반이며 각각의 책임이 뚜렷하다.
- `isSecretRisk`: `token|api_key|secret|credential|password` 등의 단어 + `cat|echo|print|env|set|type|Get-Content` 등 출력 명령이 함께 있으면 critical.
- `referencesOutsideWorkspace`: 명령의 경로처럼 보이는 토큰(`pathLikeTokens`)마다 워크스페이스 기준으로 상대/절대 해석해 탈출 여부를 검사. Windows 절대경로/UNC/백슬래시 경로(`hasBackslashPathContext`)와 POSIX 절대경로를 구분 처리하며, `2>/dev/null` 같은 null-device 리다이렉트 대상이나 정규식 이스케이프(`\|`, `\(` 등)는 경로 후보에서 제외한다(Plan 124 F-10).
- `isPrivilegeEscalation`(`sudo`/`doas` — 정규식은 `(^|[\s;&|(])(sudo|doas)\s+\S`; 종전 앞쪽 `\s*` 는 공백 런의 시작 위치마다 런 끝까지 다시 훑어 64KB 공백에서 이차 시간이었고, 공백을 하나라도 먹었다면 마지막 공백이 앞 갈래 `[\s…]` 로 맞으므로 빼도 같은 문자열이 맞는다 — r7 M3), `isPipeToShell`(`curl ... | sh`, `bash <(curl ...)`, `eval "$(curl ...)"`, `python -c "$(curl ...)"` 등 원격코드실행 패턴, network 검사보다 먼저 평가돼야 함 — S-02), `isDestructive`(`rm -rf`, `git reset --hard`, `dd if=/of=`, `mkfs`, fork bomb 등), `isFileMutationCommand`(`FILE_MUTATION_VERBS`: rm/del/mv/rename 계열 — 복사(cp/copy/xcopy/robocopy)는 Plan 103 F-3으로 제외되어 `workspace_write`로 분류됨).
  - **QA v56: 동사는 명령 위치에서만 본다.** 명령 위치 = 문자열 처음 · 파이프/구분자 뒤 · `cmd /c`·`powershell -c` 래퍼 뒤 · `git`/`hg`/`svn`/`jj` 하위 명령 자리. 종전에는 `\b동사\b`로 명령 **전체 문자열**을 훑었는데, 목록의 `rd`(DOS `rmdir`)·`rm`·`mv`·`del`이 두세 글자이고 `-`·`/`·`.`·따옴표가 전부 단어 경계를 만들어 `cargo build -p rd-ui`(크레이트 이름)·`crates/rd-net/Cargo.toml`(경로)·`npm run build-del`·`node scripts/rm.test.js`·`grep -rn "move" src/`(검색어)가 모두 삭제 명령으로 분류됐다. 보고된 Rust 프로젝트는 크레이트가 전부 `rd-*`라 **모든 cargo 명령이** 승인 대기에 걸려 자율 실행이 계속 멈췄다. `git rm`/`git mv`는 Plan 95가 고정하므로 VCS 하위 명령 자리를 명령 위치에 포함한다. 재귀·강제 형태(`rm -rf`, `Remove-Item … -Recurse`)는 이 검사보다 먼저 도는 `isDestructive()`가 위치와 무관하게 계속 잡는다.
- `isNetwork`(curl/wget/각종 패키지매니저 install), `isLongRunning`(dev server/watch 계열 — 2026-10-29부터 따옴표 안 글과 경로 모양 토큰(`/`·`\` 포함)을 빼고 공백으로 나뉜 **낱말 전체**만 본다. 앞의 `-`(`--watch`)와 점으로 이은 조각(`http.server`·`server.js`)은 잡고, `server-core`·`test_server`처럼 `-`·`_`로 붙은 이름은 세지 않는다. 명령 자리의 경로는 마지막 칸만 본다. 따옴표로 감싼 래퍼 본문(`bash -c "npm run dev"`)은 `classifyBashCommandText`가 본문의 lane 으로 잡는다. 종전에는 `pytest tests/unit/server/rpc`가 경로의 `server` 때문에 long_running 이 되어 test_build 예산을 받지 못했다. 같은 날 독립 검토 후속: `.`과 함께 `:`로도 나누고(`npm run watch:css`), `interpretedScriptPath`가 인터프리터(`node`·`python`·`python3`·`py`·`tsx`·`ts-node`·`deno`/`bun` `run`·`nodemon`, 앞의 `npx`·`bunx`·`uv run`·`poetry run`·`pnpm exec`는 건너뜀)가 실행하는 **스크립트 자리**의 경로(값을 받는 `-X`·`-W`·`-r`·`--require`·`--import`·`--loader`·`--env-file` 뒤)를 돌려주면 그 마지막 칸도 본다. 모듈·식·시험·검사 모드(`-m`·`-c`·`-e`·`-p`·`--eval`·`--print`·`--test`·`--check`, `deno`/`bun`의 `test`·`check`·`lint`·`fmt`·`bench`·`compile`·`build`)면 스크립트가 없다(2차 검토 H-1: `python -m pytest tests/unit/server`·`node --test test/server`가 long_running이 되던 것). 스크립트 이름에 `test`/`spec` 낱말이 들면 제외(`contest.server.js`는 센다). `{ }`도 조각 경계다), `isWorkspaceWrite`(touch/mkdir/cp/sed/리다이렉트 등, `stripFdDupRedirects`로 `2>&1`류를 먼저 제거), `isTestBuild`(**중요**: npm/pnpm/yarn test·run, pytest, cargo/go test, tsc, jest/vitest 외에도 `node --test`, `deno/bun test`, `gradlew/gradle test|check|verify`, `mvn test|verify`, `dotnet test`, `make test|check|lint|verify`, `python -m pytest|unittest`, 그리고 파일명에 `test`/`spec`/`validate`/`validation`/`check`/`verify`/`lint`가 포함된 `node`/`python`/`tsx`/`ts-node`/`deno run`/`bun` 스크립트 실행까지 매칭 — Plan 126 S-01: 프로젝트 자체 검증 스크립트의 의도적 exit 1이 fix-loop의 정상 피드백이 아니라 "도구 고장"으로 오분류되어 수정 루프 2회차에 턴이 강제 종료되던 문제를 해결. 이 함수는 destructive/outside_workspace/secret_risk/network 검사 **뒤에** 평가되므로 목록을 넓혀도 안전 lane을 절대 가로채지 않는다), `isReadOnly`(플랫폼별 `POSIX_READ_ONLY`/`WINDOWS_READ_ONLY` 화이트리스트, 그리고 QA v63 의 `VERSION_PROBE` — `<도구> --version` 한 형태를 플랫폼과 무관하게 read_only 로 인정한다. 종전에는 `node`·`npm` 두 이름만 목록에 박혀 있어 `cmake`·`cl`·`git`·`cargo` 의 버전 탐침이 `unknown`("requires explicit review")으로 떨어졌고, 보고된 정지 전사에서 그 검토가 세 번 떴다. `isTestBuild` 와 같은 이유로 넓혀도 안전하다 — 파괴적·경계 밖·비밀·네트워크·쓰기 검사가 전부 먼저 평가되므로 `rm --version` 은 여전히 destructive 다. `-v`·`--help` 는 넓히지 않았다: `-v` 는 여러 도구에서 verbose 라 뜻이 갈린다).
  - **QA v56: 컴파일 명령 추가.** Plan 126 S-01이 고친 것과 같은 결함이 컴파일 쪽에 남아 있었다 — `cargo test`는 있는데 `cargo build`·`cargo check`·`cargo clippy`, `go build`·`go vet`, `dotnet build`, `msbuild`가 없어 lane이 `unknown`이었다. lane은 `ConversationRuntime`의 `isTestBuildCommand`가 재시도 예산을 가르는 기준이므로(피드백 3회+누적 8회 vs 고장 1회), Rust의 편집→빌드→오류 반복이 "도구가 고장났다"로 세어져 2회차에 멈췄다. Plan 126.1 T-02의 완화 장치(`workspaceChangedSinceLastFailure`)는 **명령 철자가 바뀌면 지문이 달라져 무효**다(실측: `Select-Object` 파이프 → `Select-String` 파이프). `cargo run`은 넣지 않았다 — 프로그램 실행이라 종료 코드의 뜻이 다르다.

**종합 QA 2026-10-17 (4~6차) — 셸 래퍼 · 실제 머리 · 상한**:
- **판정 상한**(5차 독립 검토 M1): `classifyBashCommand` 는 동기라 판정이 길면 에이전트 · 확장 호스트가 멈춘다. 명령이 `MAX_CLASSIFIED_COMMAND_LENGTH`(64KB)를 넘거나 래퍼 겹침이 `MAX_WRAPPER_DEPTH`(8)를 넘으면 읽지 않고 critical · `unknown` 이다(`"bash -c ".repeat(2000)` 하나가 35초를 썼다). 셸 없이 실행하는 경로는 4096자에서 이미 거절한다.
- **판정 메모와 글자 예산 `ClassifyScope`**(6차 독립 검토 H1, 7차 J-J): 래퍼 본문은 조각마다 세 문법으로 읽은 본문을 모두 다시 판정하고(`classifyBashCommandText` · `runsScriptFile` · `hasOpaqueFileEffects` 세 재귀), 문법마다 조각이 갈리는 꼬리(``\`; a \; b``)를 붙이면 겹마다 본문이 셋으로 갈려 같은 본문을 3^깊이 번 다시 읽었다(`"bash -c ".repeat(8)` + 꼬리 64KB 가 14.3초). `classifyBashCommand` 가 호출 한 번의 `ClassifyScope`(`memo` 맵 + `remaining` 글자 수)를 만들어 재귀 전체에 넘긴다. (1) `memoized(scope, kind, depth, text, charged, compute)` — (재귀 함수, 깊이, 본문)마다 **한 번만** 판정한다. (2) **래퍼 본문**을 새로 판정할 때만 그 글자 수를 예산에서 뺀다 — 예산은 `CLASSIFY_BUDGET_FACTOR(6) × max(원문 길이, CLASSIFY_BUDGET_FLOOR(16K))`, 넘으면 `ClassifyBudgetExceeded` 로 판정을 멈추고 **critical · `unknown`**("Command is too complex to classify; it requires explicit review.") — 깊이 8 · 64KB 상한과 같은 fail-closed. 원문 자체와 치환 · 묶음 본문(`$(…)` · `{…}` — 서로 겹치지 않는 가장 안쪽 짝이라 합이 원문 길이 이하)은 세지 않는다(세면 중괄호 많은 30KB heredoc 이 "너무 복잡" 이 됐다). 두 겹까지는 길이와 무관하게 종전대로 판정한다. 측정(원장): 64KB 8겹 14.3초 → 278–343ms, fuzz 64KB 최악 271ms. 16KB 넘는 깊은 래퍼는 묻는다.
- **셸 래퍼 인식**(4차 검토 H-4 · 5차 M5 · L5): `INLINE_SHELL`(POSIX 셸 · PowerShell)과 `INLINE_CMD`(cmd)가 결합 플래그(`bash -lc` · `sh -ec` · `-xec`), 값을 받는 플래그(`-o 값` · `--rcfile x` · `--init-file x`, PowerShell `-ExecutionPolicy Bypass`), `--command` · cmd 스위치(`/d` · `/s` · `/v:on`) 뒤의 `/c` · `/k`, 본문 앞의 `--` 를 안다. 종전에는 단독 `-c` 만 알아 같은 본문이 `bash -c` 로는 critical, `bash -lc` 로는 통과였다. 래퍼는 **명령 위치**에서만 찾는다(`shellWrapperBodies` — 커밋 메시지 속 `bash -c $CMD` 를 명령으로 읽던 오탐). 본문은 같은 판정으로 재귀한다.
- **조각 나누기**(5차 M3, `commandSegments`): 이스케이프 문자가 셸마다 달라(posix `\` · PowerShell 백틱 · cmd `^`) posix · PowerShell · cmd 세 문법으로 따로 나눈 조각의 **합집합**을 본다. 따옴표 밖 **단어 머리의 `#` 부터 줄 끝까지는 주석**(posix · PowerShell, `a#b` · `$#` · `http://x/#a` 는 아님, cmd 는 주석 없음), bash `$'…'` 안의 `\'` 는 따옴표를 닫지 않는다(6차 독립 검토 H2, 7차 J-J). 그래도 닫히지 않는 따옴표는 **조각을 버리지 않는다** — 종전에는 posix 는 그 줄부터 버리고 PowerShell 은 조각 없음으로 읽어, 주석 속 아포스트로피(`git status; bash -lc "rm a" # don't worry`)가 앞 조각까지 지워 `bash -lc "rm a"` · `xargs rm` · `find -delete` · `rimraf` · 엄격 모드의 `node build.js` 가 판정을 빠져나갔다(J-B 대비 회귀). 이제 그 문법의 조각은 그대로 두고, 따옴표가 열린 조각부터 따옴표를 글자로 보고(`literalQuotes`, 주석도 없다) 다시 나눈 조각을 **더한다**(과대 근사). cmd 는 닫히지 않은 따옴표가 끝까지 문자열. 실행할 셸이 따옴표를 닫지 못하면 `read_only` 가 아니다(fail-closed, `isReadOnly` 가 따로 한다). **PowerShell 블록 주석 `<# … #>`**(r7 M1, 8차 J-M)은 powershell 문법에서만 `#>` 다음까지 건너뛴다(닫히지 않으면 끝까지 주석) — `<#` 는 단어 머리가 아니어서 줄 주석으로 읽히지 않았고, 닫는 `#>` 의 `#` 가 줄 주석이 되어 `ls <# c #> ; bash -lc 'rm a'` 의 `; …` 까지 버려졌다. posix 에는 적용하지 않는다 — bash 에서 `<#` 는 문법 오류이고 세 문법 합집합이라 블록 안의 조각(`<# ; rm a #>`)은 posix 쪽이 그대로 본다(과대 근사). **위험 동사 정규식의 선형화**(r7 M3): `COMMAND_POSITION` 의 갈래 뒤 공백은 줄바꿈을 뺀 `[^\S\n]*` 로 본다 — 종전 `\s*` 는 줄바꿈 런의 `\n` 마다 런 끝까지 다시 훑어(`"node " + "\n".repeat(65536)` 4.4s) 이차였고, 공백 런에 줄바꿈이 있으면 그 마지막 `\n` 이 앞 갈래 `[|;&\n]` 로 맞으므로 맞는 문자열은 같다(동치 퍼즈 300만 건 차이 0, 64KB 공백/줄바꿈 3.7–7.6s → 17–61ms).
- **지수 되추적 방지**(5차 H1): `OPAQUE_LANGUAGE_INTERPRETER` 의 값 플래그 갈래가 값 자리에 `(?!-)` 를 갖는다 — 종전 `\S+` 는 `-r -r -r …` 를 두 갈래로 읽어 `"node " + "-r ".repeat(40) + "x"` 가 69.7초였다. 같은 겹침 · 이차 패턴을 `followsInSegment` · `followsInLine` · 머리 찾기의 꼬리 정규식에서도 훑었다. 셸이 here-string · heredoc · `<(…)` 으로 코드를 받는 것(`sh <<< "rm a"` · `bash <(…)`)과 `| sh` 도 opaque 다(M4).
- **실제 머리 찾기 `commandHeadTokens`**(4차 검토 H-2): 조각의 첫 단어가 아니라 실제로 실행될 명령을 본다 — 묶음 · 치환(`(…)` · `$(…)` · 백틱 · `{ …; }`)을 벗기고, 선행 환경 대입을 건너뛰고, 감싸기 명령(`COMMAND_WRAPPERS`: `env` · `time` · `nohup` · `nice` · `timeout` · `exec` · `xargs` · `watch` · `wsl` · `call` · `start` · `Start-Process` · `Invoke-Item` · `cross-env` · `dotenv` · `env-cmd` · 셸 예약어 `then`/`do` 등)과 그 플래그 · 숫자 인자를 건너뛰고, `find … -exec` 뒤로 가고, 실행기의 하위 명령(`COMMAND_RUNNERS`: `npx` · `bunx` · `uvx` · `npm exec` · `pnpm exec/dlx` · `yarn exec/dlx/node` · `uv run` · `poetry run` · `conda run` …)을 벗긴다. 이름 붙은 빌드 스크립트를 돌리는 하위 명령(`npm run` · `pnpm run` · `deno task`)은 실행기 목록에 넣지 않는다. 인자 목록 재분할(`Start-Process … -ArgumentList`)은 한 번만 한다(5차 M2, 이차 시간).
- **스크립트 파일 판정 `runsScriptFile` → `scriptFile`**(엄격 모드): 머리가 언어 인터프리터(`node` · `python` · `ruby` · `perl` · `php` · `bash` · `sh` …)면 플래그와 그 값을 건너뛴 첫 위치 인자, PowerShell 은 `-File`, `deno` 는 `run` 또는 확장자 있는 파일, `bun` 은 확장자 있는 인자. 그 밖에 `.` · `source`, 스크립트 확장자를 가진 맨 이름(`build.bat` · `gen.py` — `npm.cmd` 같은 도구 shim 은 제외), 확장자 없는 경로 머리(`./gradlew` · `bin/setup`, 가상환경 · `node_modules` 실행 파일 제외), 인터프리터에 파일을 표준 입력으로 주는 것(`node < x.js`). **스크립트로 보지 않는 것**: `python -m` + 알려진 도구 모듈(`PYTHON_TOOL_MODULES`: pytest · unittest · pip · venv · http · black · ruff · mypy …, 그 밖의 모듈은 작업 폴더의 패키지일 수 있어 스크립트), `node --test`(시험 실행기), `node --run`(package.json 스크립트), `bash -lc "…"` 의 본문(따로 재귀), 빌드 도구가 이름으로 돌리는 스크립트(`npm run` · `make` · `deno task`).
- **같은 머리 판정의 swept**: `isFileMutationCommand` 도 `commandHeadTokens` 로 머리를 본다 — `xargs rm` · `find -exec rm` · `(rm a)` · `echo $(rm a)` · `% { Remove-Item $_ }` 가 종전에는 삭제로 읽히지 않았다. 명령 위치의 `unlink` · `Clear-Content` · `rimraf` · `find … -delete`(5차 L2), 겹침 상한을 넘으면 변경으로 본다.
- **따옴표 밖 괄호 본문 `topLevelParenBodies(command, skipSubstitution?)`**(2026-10-29 QA1029 F, 독립 검토 후 최상위 짝으로 고침): PowerShell 은 인자 자리의 `( … )` · `@( … )` 도 실행한다. 따옴표를 건너뛰고 깊이를 세어 **최상위** 짝의 본문을 돌려주며(닫히지 않으면 끝까지), `isFileMutationCommand` · `runsScriptFile` · `commandStarts` 가 `{ … }` 와 같은 무게로 다시 읽고 안쪽 짝은 그 재귀가 맡는다. 첫 판의 `/\(([^()]*)\)/`(가장 안쪽 짝)는 `Write-Output (del (Join-Path . src) -Recurse)` 의 바깥 본문을 놓쳐 critical 아님이었다(검토가 실행으로 확인 — `src` 삭제).
- **`hasDynamicShellCode(command)`**(같은 날, `hasOpaqueFileEffects` 안): 글자로 효과를 증명할 수 없는 식을 opaque 로 — 따옴표 밖 메서드 호출(`).이름(` · `]::이름(`), `New-Object`, 큰따옴표 안 `$(…)`, 최상위 괄호 본문 안에 낱말 머리 `(` 가 또 있는 식 인자(`$( … )` 짝 제외 — `$((1+2))` 는 아님). `isNetwork` 에 `Invoke-RestMethod` · `iwr` 추가. 재검토: `FILE_MUTATION_NAMES`/`FILE_MUTATION_VERBS` 에 PowerShell 별칭 `ri` · `mi` · `rni` · `clc` · `rp` · `Remove-ItemProperty`(VERBS 는 `(?!-)` 로 `rd-core` 류 제외), `segmentMutatesFiles` 가 점 호출 `.` 뒤 명령을 다시 보고, `isDestructive` 가 명령 위치의 `SYSTEM_STOP_NAMES`(Stop-Process · spps · kill · Stop-Computer · Restart-Computer, 후속으로 taskkill · shutdown · 서비스 정지/재시작/삭제 · 디스크/파티션/포맷 · bcdedit · diskpart · Clear-RecycleBin · Set-ExecutionPolicy · Uninstall-Package/Module · Disable-NetAdapter · Remove-LocalUser)를 critical 로 본다 — `isSystemChangeStart` 가 (겹친) 점 호출 뒤 명령, `sc stop|config|delete` · `net stop` · `reg delete` · `wmic … call terminate|delete`, `HKLM:` 의 `Set-ItemProperty`/`sp` 도 본다(Suspend-Service · Set-Service · Disable-LocalUser 는 이름 목록). 점 호출 건너뛰기는 반복문이다(재귀는 30k자에서 스택 초과). `classifyBashCommand` 는 판정 중 예외를 던지지 않고 critical · `unknown` 으로 닫는다. `Format-Table`/`Format-List` 는 이름이 달라 해당 없다. 종전 `Write-Output (Remove-Item src)` 는 workspace_write · critical 아님이었다(단독 `Remove-Item src` 는 critical). `git commit -m "fix (rm x)"` 처럼 따옴표 안 괄호는 보지 않는다.
- **git 설정으로 명령을 실행하는 형태 `setsGitCommandOption`**(5차 L2 → 6차 독립 검토 M2, 7차 J-J): `git -c alias.x='!rm a' x` · `git -c core.pager='rm a' log` 는 동사가 `git log` 처럼 무해해 보여도 실제로 실행되는 것은 설정 값이다. 5차에는 키만 보고 **critical** 로 막았으나, 흔한 관용구 `git -c core.pager=cat log` · `-c core.editor=true rebase --continue` · `-c sequence.editor=: rebase -i` · `-c credential.helper= fetch` 까지 막아 무인 실행이 멈췄다. 지금은 `GIT_COMMAND_CONFIG_KEY`(`core.pager|editor|sshcommand|fsmonitor|hookspath|…`, `sequence.editor`, `diff.external`, `*.command|textconv`, `merge.*.driver`, `alias.*` 의 `!` 셸 별칭 등)에 드는 키여도 **값이 비었거나 명백히 무해**(`HARMLESS_GIT_COMMAND_VALUE` = 빈 값 · `cat` · `true` · `false` · `:` · `less` · `more` · `/dev/null`; 8차 J-M 부터 `less -R` · `less -FRX` 처럼 글자 플래그만 붙은 `less` 도 — 단 `o`/`O` 는 뺀다, `less -Ofile` 은 입력을 파일로 쓴다)하면 통과하고, 그 밖의 값은 critical 이 아니라 **opaque**(`opaqueEffects`)다 — 설정 값은 git 이 셸로 실행하는 인라인 코드라 `node -e` 와 같은 등급이다(RUN + `confirmCritical` 은 묻고, `dangerFullAccess` 는 묻지 않으며, `readOnly` 는 거부). 값은 따옴표를 벗긴 토큰이 아니라 **원문 토큰**으로 본다(머리 찾기가 벗긴 따옴표로는 `"less"` 와 공백에서 잘린 `"less && rm a"` 의 앞쪽을 구별할 수 없다). 같은 효과의 다른 형태도 같은 등급이다 — 환경 변수(`GIT_PAGER=… git log` · `$env:GIT_SSH_COMMAND=…` · `export …`, `GIT_COMMAND_ENV`)와 `git config <key> <값>` 쓰기(`gitConfigWriteRunsCommand`; `--get` · `--unset` · `--list` 등 읽기 · 지우기는 아님). 종전에는 이 둘 다 판정 밖이었다. 공백에서 잘린 따옴표 값(`core.pager='less -R'` 이 `core.pager='less` 와 `-R'` 두 토큰)은 `closeSplitQuote` 가 닫는 토큰까지 이어 붙여 판정하고, 끝까지 닫히지 않으면 따옴표가 남아 무해로 보지 않는다(fail-closed; 이어 붙이는 토큰에서만 따옴표를 찾아 길이에 선형). 묻는 사유도 명령 단위로는 공통 opaque 문구("인라인 코드 · 변수 경로") 대신 **`GIT_COMMAND_OPTION_REASON`**("Command sets a git option (config value or GIT_* variable) that git runs as a command, so what it runs cannot be checked against the workspace boundary.")으로 낸다(`classifyBashCommand` 가 `setsGitCommandOption` 이면 고름; 래퍼 본문 안의 git 설정은 공통 사유 그대로). `core.hooksPath` 는 계속 묻는다. `--config-env` 의 값은 환경 변수 이름이라 내용을 볼 수 없어 무해 판정을 하지 않는다. `.git/config` 에 이미 있는 설정은 이 판정의 범위가 아니다(남은 위험).
- 남은 통과 형태(원장): `cmd /c build`(확장자 없음) · `start "Title" x.bat` · `env -S` · `java`/`Rscript`/`lua`/`awk -f` · `ri`/`mi` 별칭 · `cross-env-shell`. 오탐: `echo "x; rm b"`(기존) · `grep "node -e"` 가 opaque · PowerShell `-co`/`-com` 약어 · 64KB 넘는 heredoc 은 critical.

### `src/engine/tools/impls/Bash/CommandEnvironment.ts`

**역할**: 사용자가 설정한 `tools.shell.os`(windows/mac/linux)를 실제 실행에 필요한 `{ os, platform, shell }`로 변환한다.

**주요 export**:
- `type ShellKind = "powershell" | "sh"`
- `interface CommandEnvironment { os: ShellOs; platform: "win32" | "posix"; shell: ShellKind }`
- `function describeEnvironment(os: ShellOs): CommandEnvironment` — `"windows"`→`{platform:"win32", shell:"powershell"}`, 그 외(`mac`/`linux`)→`{platform:"posix", shell:"sh"}`.
- `function resolveCommandEnvironment(settings?: { tools?: { shell?: { os?: unknown } } }): CommandEnvironment` — `normalizeShellOs(settings?.tools?.shell?.os)`(기본값 `"windows"`)를 `describeEnvironment`에 넘긴다. 구조적 타이핑이라 `tools.shell`이 없는 구버전 설정 객체도 안전하게 처리.

**로직 설명**: 이 파일은 순수 매핑이며, 호스트의 실제 `process.platform`이 아니라 **설정된** 환경(원격/컨테이너 대상 등)을 반환하는 것이 핵심이다 — bash 도구와 verifier 계열이 전부 이 값을 통해 lane 분류(`classifyBashCommand`의 read-only 명령셋 선택)와 실행 방식(`PlatformCommandRunner`)을 결정한다.

### `src/engine/tools/impls/Bash/ShellFreeCommand.ts`

**역할**: 셸을 거치지 않고 `execFile`로 직접 실행 가능한 형태(토큰 배열)로 명령을 분해하려 시도하고, 실패하면(파이프/리다이렉트/`&&`/치명적 패턴 등) 셸 경유가 필요한지, 혹은 여러 안전한 segment로 이루어진 `&&` 체인인지 판단한다.

**주요 export**:
- `type TokenizeResult = { ok: true; tokens: string[] } | { ok: false; reason: string }`
- `interface ShellFreeCommandOptions { allowPipeAndRedirect?; allowAndSequence?; platform?: "win32" | "posix" }`
- `function classifyAndTokenizeShellFreeCommand(command, workspaceRoot?, options?): TokenizeResult` — 길이 4096자 초과면 즉시 거부. `classifyBashCommand`가 critical이면 거부. `tokenizeShellFreeCommand`가 성공하면 그대로 반환. 실패 시 `options.allowAndSequence`이고 `shellAndSequenceIsSafe`면 `["sh","-c",command]`로 셸 위임 허용(모든 `&&` segment가 개별적으로 안전할 때만). `options.allowPipeAndRedirect`이고 `onlyPipeAndRedirectMetachars`면 마찬가지로 셸 위임 허용.
- `function shellFreeRefusalReason(command, workspaceRoot?): string | undefined` — 위 함수의 결과를 거부 사유 문자열로 변환.
- `function tokenizeShellFreeCommand(command, platform?): TokenizeResult` — 따옴표/이스케이프를 인식하는 수작업 토크나이저. Windows에서는 백슬래시를 경로 구분자로 취급(이스케이프 아님, 큰따옴표 안에서도 리터럴), POSIX에서는 이스케이프 문자로 취급. `;&|<>\`$` 중 하나를 만나면 거부(단 `&&`/`||`는 각각 전용 안내 메시지로 "단일 명령으로 재작성" 권고). 따옴표 안의 개행은 허용(데이터), 밖의 개행은 거부.
- `function onlyPipeAndRedirectMetachars(command, options?, platform?): boolean` — 명령에 파이프(최대 1개)와 fd-dup 리다이렉트(`2>&1` 류)만 있고 그 외 위험한 메타문자(백틱, `$( )`, 배경 실행 `&`, 중첩 파이프/`||` 등)가 없는지 검사(verifier류가 완화된 셸 위임을 허용할 때 사용).
- `interface CdPrefixResult { dir: string; rest: string }`
- `function extractCdPrefix(command): CdPrefixResult | undefined` — 선행 `cd <dir> && <rest>` 형태를 정규식으로 추출(따옴표 벗기기 포함). `dir` 안에 이스케이프되지 않은 셸 메타문자가 있으면 매치하지 않는다.
- `function shellAndSequenceIsSafe(command, workspaceRoot?, platform?): boolean` — `splitAndSequence`로 top-level `&&` segment들을 나눈 뒤, 모든 segment가 non-critical이고(각각 `tokenizeShellFreeCommand` 또는 `onlyPipeAndRedirectMetachars`로) 실행 가능해야 true.
- `function shellSequenceIsProbeSafe(command, workspaceRoot?, platform?): boolean` — verifier 프로브용으로 만들었으나 2026-10-29 grep 기준 `src`에 호출자가 없다(export만 남음), `;` 구분 segment 전부가 non-critical이고 `workspace_write`/`long_running` lane도 아니어야 true(실제 bash 실행용 `shellAndSequenceIsSafe`보다 더 엄격).
- `function extractBashScanTargetDirs(rawCommand, workspaceRoot, platform?): string[] | undefined` — undo bash-scan 범위를 명령의 경로 인자로 좁히는 best-effort 추출. `cd &&` 접두사를 먼저 벗기고, 셸 라우팅이 필요한 명령(파이프/리다이렉트/`&&` 등)이나 워크스페이스를 벗어나는 인자가 있으면 `undefined`(전체 워크스페이스 스캔으로 폴백). `closestExistingAncestorDir()`로 아직 생성되지 않은 대상(`mkdir foo/bar`)도 존재하는 가장 가까운 조상 디렉터리로 귀속시킨다.

**로직 설명**: `tokenizeShellFreeCommand`가 `execFile(shell:false)`로 직접 실행 가능한 안전한 형태를 우선 시도하고(진짜 shell injection 위험이 없음), 실패하면 상위 호출자(주로 `baseTools.ts`의 bash 구현)가 `resolveShellCommand`로 플랫폼 셸에 위임한다. 이 파일 자체는 셸 문자를 "차단"하지 않는다 — 차단/승인 판단은 전적으로 `BashValidation.classifyBashCommand`의 `critical` 플래그에 위임하고, 이 파일은 오직 "토큰화 가능한가/셸이 필요한가"만 판정한다(Plan 98 설계).

### `src/engine/tools/impls/Bash/PlatformCommandRunner.ts`

**역할**: 이미 승인/분류가 끝난 명령을 실제로 어떻게 launch할지(Windows PowerShell vs POSIX sh, 직접 execFile vs 셸 경유)를 결정하는 플랫폼 추상화 계층, 그리고 프로세스 트리 종료·출력 디코딩·실패 힌트 생성까지 포함한다. bash 도구·Goal/Plan verifier 등 명령을 실행하는 모든 지점이 공유한다.

**주요 export**:
- `type RunnerPlatform = "win32" | "posix"`
- `interface ResolvedCommand { file: string; args: string[]; viaShell: boolean }`
- `function currentPlatform(): RunnerPlatform` / `function currentEnvironment(): CommandEnvironment`(호스트 `process.platform` 기반 기본 환경)
- `function resolveShellCommand(command: string, env?: CommandEnvironment): ResolvedCommand` — `env.shell==="powershell"`이면 `powershell.exe`(env var `CONNECT_CODE_POWERSHELL_EXE`로 override 가능)에 `-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand <base64(UTF16LE)>`로 `powershellScript(command)`를 인코딩해 전달(임의 인용/메타문자 문제 회피). 아니면 `{file:"sh", args:["-c", command], viaShell:true}`.
  - **QA v55**: `powershellScript()` 가 명령을 `& { … } | Out-String -Stream` 으로 감싸 **명시적으로 글자로 만들어** 내보낸다(변수에 담지 않아 폭주하는 출력이 powershell.exe 메모리에 쌓이지 않는다). 종전에는 `exit` 가 PowerShell 의 포매터 버퍼보다 먼저 돌아 **작은 객체 출력이 통째로 사라졌다** (실측: `pwd` 가 10회 중 10회 빈 출력, 종료 코드는 0). `$?` 는 반드시 **스크립트블록 안에서** `$global:__connectOk` 로 잡는다 — 밖에서 읽으면 `& { }` 호출 자체의 성공 여부라 내부의 비종료 오류가 보이지 않고(Plan 102 F-1 재발), `Out-String` 뒤에서 읽으면 항상 참이다.
  - **2026-10-29 QA1029 G**: 별칭 제거 뒤, 명령 앞에서 세션 인코딩을 UTF-8 로 맞춘다 — `[Console]::OutputEncoding`(BOM 없는 UTF8Encoding, `try`), `$OutputEncoding`, `PYTHONIOENCODING`(비었을 때만 `utf-8`), `$PSDefaultParameterValues` 로 `Get-Content` 읽기 `UTF8`, `Out-File`(= `>`·`>>`)·`Set-Content`·`Add-Content` 쓰기 `utf8`. 종전에는 PowerShell 오류(CLIXML stderr)가 CP949 바이트라 Intl 로캘이 en 인 호스트(VS Code)에서 windows-1252 로 풀려 깨졌고, 이모지는 `??`, 네이티브 UTF-8 출력(node)은 CP949 로 읽혀 깨졌고, `>` 는 UTF-16LE BOM 파일을 만들었다. 5.1 의 `utf8` 쓰기는 **BOM 을 붙인다**(BOM 없는 쓰기는 5.1 `-Encoding` 으로 불가 — 결정과 사유는 소스 주석). 콘솔 인코딩은 되돌리지 않는다(아래 2차 · 최종 결정 — 콘솔을 함께 쓰는 CLI 터미널에서는 래퍼가 끝난 뒤 `chcp` 메시지가 영어로 바뀔 수 있다; 콘솔 없는 VS Code · 데스크톱에서 PowerShell 오류는 한국어 그대로다 — 1.7.4 재검증). 대가: BOM 없는 CP949 파일은 `Get-Content` 에서 깨져 읽힌다, ANSI 로 쓰는 다른 네이티브 도구(python 은 막음)의 한국어는 깨질 수 있다.
- `function translatePowerShellAndOr(command: string): string`(export) — Windows PowerShell 5.1에 없는 `&&`/`||`를 top-level에서만 분리(`splitTopLevelAndOr`)해 중첩 `if ($?) {...}`/`if (-not $?) {...}` 블록으로 번역(따옴표 인식).
- `function buildPowerShellCommandLine(tokens: string[]): string`(export) — 호출 연산자(`&`)로 토큰을 `quoteForPowerShell`(단일 인용, `'`는 두 배로 이스케이프) 적용해 조립. 원본 문자열이 아니라 **토큰 배열에서 재구성**하므로 단일 인용된 메타문자가 무해하게 유지된다.
- `function shellExecExtraOptions(resolved: ResolvedCommand, platform?: RunnerPlatform): { windowsVerbatimArguments?: boolean }`(export) — Windows에서 셸 경유 명령은 `windowsVerbatimArguments:true`가 필요(Node의 재인용이 `"initial commit"`류 인용된 인자를 깨뜨리는 문제 방지).
- `type ShellOutputBytes = Uint8Array & { toString(encoding?: string): string }`
- `function decodeShellOutput(data: ShellOutputBytes, platform?, locale?): string`(export) — UTF-8로 먼저 디코딩하고, Windows에서 대체문자(`�`)가 보이면 `LEGACY_CODEPAGE_BY_LANG`(로케일→레거시 코드페이지: 한국어→euc-kr, 일본어→shift_jis, 중국어→big5/gbk, 러시아어 등→windows-1251, 그 외→windows-1252)로 재디코딩.
- `function resolveCdTargetCandidates(workspaceRoot, dir, platform?): string[]`(export) — `cd <dir> && ...` 접두사의 후보 대상 디렉터리들을 우선순위대로 반환. 리터럴 해석이 항상 1순위이며, Windows에서 `dir`이 드라이브 없는 POSIX 스타일 절대경로(`/workspace/...`)면 워크스페이스 하위 경로로도 시도하고, 첫 세그먼트가 `WORKSPACE_ROOT_PLACEHOLDER_SEGMENTS`(`workspace`/`app`/`project`/`repo` 등)이면 그 세그먼트를 제거한 나머지도 후보에 추가.
- `const POWERSHELL_EQUIVALENTS: Record<string, string>`(export) — `head`/`tail`/`wc`/`grep`/`touch`/`which`/`sed`/`uniq`/`cut`의 PowerShell 대체 표현. **모든 문자열이 실제로 실행되는 회귀 테스트로 검증됨**(Plan 127.1 D-06 follow-up — 예: `wc`→`Measure-Object`는 파일을 직접 파이프하면 라인이 아니라 파일 개수를 세고 빈 줄도 무시하므로, 그 함정을 힌트 문구에 명시).
- `function posixOnlyCommandHint(command, platform?): string | undefined`(export) — Windows에서 실패한 명령이 POSIX 전용 유틸(`POSIX_ONLY_COMMANDS`: touch/grep/sed/awk/which/chmod/head/tail/wc 등, PowerShell alias가 있는 ls/cat/rm 등은 제외)을 쓰면 힌트 반환. `&&`/`||`/`;`로 나눈 **첫 statement의 모든 파이프 stage**를 검사(파이프는 단락평가되지 않으므로 — Plan 127 D-06, Plan 64 RC-2의 "첫 세그먼트만" 제한을 파이프 스테이지로 확장). QA v63: `CMD_ONLY_SYNTAX` 를 먼저 본다 — `set NAME=value` 는 **도구가 없는 것이 아니라 문법이 다른 것**이라 "설치하라" 고 말하면 사용자가 없는 패키지를 찾아 나선다. `$env:NAME = 'value'` 를 알려 준다.
- `function moduleNotFoundHint(command, stdout, stderr): string | undefined`(export) — `ModuleNotFoundError`/`No module named` 메시지에서 모듈명을 추출하거나, 출력이 전혀 없는 `python -m <module>`/`pytest`/`pip` 계열 실패를 "미설치"로 추정해 venv+pip 설치 커맨드를 제시.
- `function watchModeCommandHint(command): string | undefined`(export) — `npm run dev|start|watch|serve`, `vite/webpack/next/nodemon dev`, `--watch` 등 지속 실행형 명령이 타임아웃된 경우, 재시도 대신 백그라운드 실행이나 일회성 명령을 쓰라고 안내(Plan 108 T-5).
- `function pipelineStoppedBySelectFirst(command, exitCode, shell, stdout?): boolean`(export, 2026-10-29) — `shell === "powershell"`이고 종료 코드가 -1/4294967295이며, 따옴표·괄호 밖에서 `||`·`&&`·`;`·줄바꿈으로 나눈 **비지 않은 마지막 문장**의 단일 `|` 뒤 단계가 `Select-Object`/`select`(모듈 한정 이름 포함)에 `-First`(접두어 `-f`~`-first`, `-First:N`) 또는 `-Index`(`-ind`~`-index`; `-i`·`-in`은 `-InputObject`와 모호)를 가질 때 true. 그 단계에 `-Wait`(`-wai`~)가 있거나 첫 단계가 `(…)`·`$…`(먼저 끝까지 돈다)면 false. `stdout`(절단 전)이 주어지고 Select 가 마지막 단계이며 N 이 숫자면 줄 수가 N(`-Index`는 고른 번호 수) 이상일 때만 true — 끊겼다면 N 개를 받았고 한 개는 한 줄 이상이다(실측). 짝 상수 `SELECT_FIRST_EXIT_NOTE`는 모델에게 "종료 상태 모름 · 출력은 진짜 · 프로그램 자체 옵션이나 `-Last N`을 쓰라"고 알린다. 명령은 고치지 않는다(`-Wait`는 무한 생산자를 시간 초과까지 매단다).
- `function killProcessTree(pid: number | undefined, graceMs = 5000): void`(export) — Windows는 `taskkill /PID <pid> /T /F`, POSIX는 프로세스 그룹 킬(`-pid`, `detached:true`로 spawn된 경우만 유효) 후 `graceMs` 뒤 SIGKILL 에스컬레이션, 실패 시 단일 pid kill로 폴백.
- `interface WindowsProcessRoot { pid: number; spawnedAtMs: number; liveHandle?: boolean }`(export) — `liveHandle` 은 호출자가 이 뿌리의 `ChildProcess` 를 아직 쥐고 있고 Node 가 그 exit 를 보지 못했다는 뜻이다(종합 QA 2026-10-17, J-G). 부르는 그 순간 `holdsLiveChildHandle()` 로 판정해 넘기며, 끝난 뿌리 · 레지스트리 경로는 넘기지 않는다.
- `function holdsLiveChildHandle(child): boolean`(export) — `exitCode === null && signalCode === null` 이면 참. Windows 는 핸들이 열린 프로세스의 PID 를 재사용하지 않으므로 참인 동안 그 PID 는 확실히 우리 뿌리다.
- `const WINDOWS_SNAPSHOT_TIMEOUT_MS = 8000` / `WINDOWS_SNAPSHOT_RETRY_TIMEOUT_MS = 30_000`(export) — 주기 청소의 스냅숏 마감과, 첫 시도가 실패했을 때 한 번 더 시도하는 마감(BUG-055).
- `function setWindowsProcessSnapshotQueryForTests(query)`(export, 시험 전용) — 느리거나 실패하는 스냅숏을 흉내 낸다.
- `async function killWindowsDescendants(roots: WindowsProcessRoot[], options?: { snapshotTimeoutMs?: number; retry?: boolean }): Promise<boolean>`(export) — `Get-CimInstance Win32_Process`를 **한 번**의 PowerShell 호출로 스냅샷(pid/ppid/creationDate, FILETIME→Unix ms는 BigInt로 변환)한 뒤, 각 root부터 BFS로 자손을 재구성해 일괄 `taskkill /PID <pid> /F`. root 자신이 이미 죽었어도(ppid는 원래 부모를 계속 가리키므로) 자손을 찾을 수 있고, `spawnedAtMs`(±`PROCESS_CREATION_CLOCK_SKEW_MS=3s`)로 PID 재사용을 걸러낸다. 종합 QA 2026-10-17 에서 바뀐 것:
  - **반환값**(BUG-055): 스냅숏을 얻어 자손을 찾아 보았으면 `true`, 못 얻었으면 `false`(Windows 가 아니거나 root 가 비었으면 `true`). 종전에는 8초 마감을 넘긴 호출이 빈 목록을 받아 "죽일 것이 없다" 와 똑같이 조용히 돌아왔다. 첫 시도가 실패하면 30초 마감으로 **딱 한 번** 더 하고(`retry: false` 로 끈다), 그래도 실패하면 stderr 에 영어 한 줄 — 실패가 이어지는 동안 한 번만, 스냅숏이 한 번 성공하면 다시 알린다(LOW).
  - **뿌리 PID 자체**(H-3): 스냅숏의 생성 시각이 spawn 시각 ±3초 안일 때만 우리 뿌리로 보고 죽인다(생성 시각을 모르면 죽이지 않는다). 그 PID 를 다른 프로세스가 쥐고 있으면 그 프로세스보다 **먼저** 생긴 직계 자식만 따라간다.
  - **`liveHandle` 뿌리**(J-G): 생성 시각 확인 없이 `taskkill /PID <pid> /F` 를 스냅숏을 기다리기 **전에** 한 번 보낸다 — CIM 생성 시각을 못 읽거나 극부하 · AV 로 3초 넘게 늦게 찍히면 hung 뿌리를 죽이지 못했다. 하드 · 중단 데드라인(bash)과 CompletionVerifier · GoalRuntime · PlanOrchestrator 의 같은 자리가 넘긴다. **뿌리만 죽이고 `/T` 는 붙이지 않는다**(6차 독립 검토 L1, 7차 J-K) — `/T` 는 지금의 `ParentProcessId` 만 보고 트리를 걷는데 Windows 는 부모가 죽어도 자식의 그 값을 바꾸지 않아, 같은 PID 를 전에 쓴 프로세스가 남긴 고아까지 "자식" 으로 죽일 수 있었다. 자손은 스냅숏 경로가 죽인다 — 거기서 `liveHandle` 뿌리는 생성 시각과 무관하게 우리 것으로 보고(`holderIsRoot`) 그 직계 자식을 따라가되, 생성 시각이 `spawnedAtMs - 3s` 보다 앞선 자식(옛 주인의 고아)은 PID 재사용 가드가 그대로 건너뛴다. 단, 핸들은 **판정 순간에만** 쥔 것이다(7차 독립 검토 r7 L1, 8차 J-M) — 함수가 시작할 때 `liveJudgedAtMs` 를 잡고, 스냅숏을 기다리는 2–40초 사이에 뿌리가 끝나 Node 가 핸들을 닫아 PID 가 재사용됐다면(스냅숏의 주인 생성 시각이 `liveJudgedAtMs` 보다 **뒤**) 그 단축 경로(`liveHandleHolds`)를 쓰지 않고 생성 시각 판정으로 돌아간다(거기서도 맞지 않으면 남으로 본다). 생성 시각을 모르면(0) 종전대로 핸들을 믿는다. 스냅숏을 못 얻으면 자손이 남을 수 있다.
  - **single-flight**(M-11): 같은 마감의 스냅숏이 이미 돌고 있으면 그 결과를 함께 기다린다(마감값이 셋뿐이라 동시에 도는 PowerShell 도 많아야 셋). 끝난 결과는 보관하지 않는다.

**로직 설명**: 이 모듈의 경계는 명확하다 — 보안 게이트(lane 분류/승인)는 이미 끝난 뒤 "어떻게 실행할까"만 결정한다. `resolveTokenizedCommand(tokens, env)`는 Windows에서 `WINDOWS_CMD_BUILTINS`(dir/type/copy/del 등 cmd.exe 내장)나 `WINDOWS_SHIM_COMMANDS`(npm/npx/tsc/vitest 등 `.cmd`/`.bat` 셈)에 해당하면 `buildPowerShellCommandLine`으로 재포장해 `resolveShellCommand`를 거치고, 그 외는 `execFile`로 직접 실행한다(POSIX는 항상 직접 실행). **QA v55**에서 세 번째 집합 `WINDOWS_POWERSHELL_ALIASES`(pwd/ls/cat/clear/ps/rm/cp/mv/kill/sleep)가 추가됐다 — 이들은 Windows에 `.exe`가 없고 PowerShell **안에서만** 별칭으로 살아 있는데, 종전에는 "평범한 실행 파일"로 분류돼 힌트도 없이 `ENOENT`로 끝났다(VS2022 도구 창 실측: `spawn pwd ENOENT`). 개발 기계에서는 Git Bash가 PATH에 있으면 `pwd.exe`가 잡혀 **우연히** 동작해 잘 드러나지 않는다. `sort`는 진짜 `sort.exe`가 있어 제외했고, `diff`는 `Compare-Object`가 **인자를 문자열로** 비교해 내용을 보지도 않은 채 그럴듯한 답을 내므로 `POSIX_ONLY_COMMANDS`로 보내 힌트(`Compare-Object (Get-Content a) (Get-Content b)`)를 준다. `powershellScript()`가 명령 뒤에 붙이는 종료 코드 전파 로직(`$LASTEXITCODE` 우선, 없으면 `$?` 폴백)은 Plan 102 F-1의 핵심 수정 — 네이티브 실행 파일이 전혀 실행되지 않은 실패(단락된 `&&` 체인, cmdlet/alias 실패)를 성공(exit 0)으로 오판하던 문제를 없앤다. `killProcessTree`/`killWindowsDescendants`는 bash 도구(`baseTools.ts`)와 SubagentRunner, Goal/Plan/Completion verifier 모두가 공유하는 프로세스 종료 primitive다.

**2026-10-29 QA1029 F**: `resolveTokenizedCommand(tokens, env?, source?)` — 세 번째 인자로 원문을 받으면(bash 도구만 넘긴다), PowerShell 환경에서 머리가 cmdlet 이름 또는 `POWERSHELL_EXPRESSION_HEADS`(`WINDOWS_POWERSHELL_ALIASES` + echo/dir/type/copy/move/del/erase/ren/md/mkdir/rd/rmdir/cd)이고 `hasPowerShellArgumentSyntax(source)`(따옴표 밖, 둘째 낱말부터: 낱말 머리의 `(`·`{`·`@(`·`@{`·`-이름:값`, 낱말 안의 쉼표)가 참이면 토큰을 감싸지 않고 `resolveShellCommand(source)` 로 원문을 넘긴다. 종전에는 `Write-Output (1+2)` 가 `'(1+2)'` 로 감싸져 "(1+2)" · exit 0 이었다. `.cmd` shim(npm·npx …)과 실행 파일 기반 cmd 이름(where·findstr …), 낱말 가운데 괄호(`foo(1).txt`), 따옴표 안 글은 종전처럼 감싼다. 첫머리가 식인 명령(`(Get-Date).Year` · `[IO.File]::Delete(…)`)은 넘기지 않는다(종전처럼 ENOENT — 독립 검토 MEDIUM). 분류는 호출자가 같은 원문으로 끝냈고, 이 경로가 새로 평가하는 식이 닿는 분류기 빈틈은 `BashValidation` 의 `topLevelParenBodies` · `hasDynamicShellCode` 로 함께 막았다. 원문을 넘기지 않는 호출자(PlanOrchestrator·GoalRuntime·CompletionVerifier 검증 명령)는 종전 그대로다.

**2026-10-30 QA1029 2차**: `windowsAnsiEncoding()`(export) — `reg query …\Nls\CodePage /v ACP` 를 처음 한 번 동기(2초 상한)로 읽어 TextDecoder 라벨(949→euc-kr 등)로 캐시. `decodeShellOutputDetailed` 는 `locale` 인자가 없으면 이것을 Intl 추측보다 먼저 쓴다(VS Code 의 Intl en 이 CP949 를 windows-1252 로 풀던 VSCODE-R-002). `pipelineStoppedBySelectFirst(command, exitCode, shell, stdout?, stderr?)` 는 끝에서부터 `;` · 줄바꿈으로 이어진 `isPowerShellOnlyStage`(머리가 cmdlet · PowerShell 별칭, `( { $ &` 백틱 없음) 꼬리를 건너뛴 문장을 본다(`echo a; A | Select -First 2; echo b` 가 모름 — VSCODE-R-003). `&&`/`||` 꼬리는 건너뛰지 않고, 꼬리를 건너뛴 경우 stderr 가 비지 않았으면(꼬리 cmdlet 실패) false. 래퍼는 콘솔 인코딩을 **되돌리지 않는다**(2026-10-30 최종 결정) — `try { } finally { }` 복원은 오류 레코드를 복원 뒤 CP949 로 써 깨뜨렸고, 파이프라인 뒤 · 종료 이벤트 복원은 콘솔을 함께 쓰는 래퍼가 동시에 돌 때 다른 래퍼의 파이프 출력(`cmd /c echo 한글 | Write-Output`)을 깨뜨렸다(사본 4개 동시 실행 실측). 대가: CLI 터미널의 이후 콘솔 메시지가 영어로 바뀔 수 있다. `windowsAnsiEncoding()` 은 `%SystemRoot%\System32\reg.exe` 를 직접 부른다. bash 도구(`baseTools.ts`)는 Windows 에서 모든 자식에게 `PYTHONIOENCODING=utf-8`(비었을 때만)을 준다.

**Plan 169**: `decodeShellOutputDetailed(data, platform?, locale?) → { text, encoding }` — `decodeShellOutput` 과 같은 판정에 실제 쓴 디코더 라벨(한국어 로캘 레거시 코드페이지 `euc-kr`, 그 밖 `utf-8`)을 함께 돌려준다. `decodeShellOutput` 은 이것의 `text`(동작 불변).

## impls/cowork/

### `src/engine/tools/impls/cowork/documentTools.ts`

**역할**: Cowork 문서 도구(`cowork_document_read_outline` · `_read_nodes` · `_search` · `_create_proposal` · `_validate_proposal` · `_render_preview`)의 스펙(`COWORK_DOCUMENT_TOOL_SPECS`)과 구현(`createDocumentTools`).

**주요 export**: `COWORK_DOCUMENT_TOOL_SPECS`, `createDocumentTools(getDoc, createProposal?: DocumentProposalPort): ToolImplementation[]`.

**로직 설명**: `cowork_document_create_proposal` 은 호스트가 제안을 저장할 수 있을 때(`createProposal` 포트가 있을 때)만 등록된다(GUI_Plan 44 T2). **빈 제안은 만들지 않는다**(종합 QA 2026-10-17, 7차 J-L F4): `operations` 가 배열이 아니거나 비어 있으면 호스트 포트(저장 · 상태 전이 · 화면 알림)에 닿기 전에 `{ ok: false, content: { error } }` 를 돌려준다 — 종전에는 `Array.isArray(operations) ? operations : []` 로 빈 배열을 그대로 저장해 작업이 "검토 대기 · 제안 1" 이 되고 [모두 적용] 을 내밀었다(적용해도 아무것도 바뀌지 않는 검토를 사람에게 넘긴 것). 오류 문장은 "A proposal needs at least one operation. Nothing was created." 로 시작하고, 문서의 노드 ID 를 `cowork_document_read_outline` 으로 읽어 다시 호출하거나, 바꿀 것이 없으면 제안 대신 답으로 말하라고 안내해 다음 턴에 모델이 고치게 한다.

## impls/Lsp/

LSP(언어 서버) 기반 symbol/definition/reference/rename 도구와 그 adapter 계층. VS Code 확장에서만 실제로 동작하며(CLI에서는 `hostSupport.cli:false`), 어댑터가 없거나 CLI 환경이면 `LspDegradedAdapter`가 일관된 "unavailable" 오류를 준다.

### `src/engine/tools/impls/Lsp/LspAdapter.ts`

**역할**: LSP 기능에 대한 호스트 중립 계약(인터페이스)만 정의한다 — 실제 구현은 `LspVsCodeAdapter`/`LspDegradedAdapter`가 담당.

**주요 export**:
- `interface Position { line: number; character: number }`
- `interface LspRange { start: Position; end: Position }`
- `interface LspLocation { uri: string; range: LspRange }`
- `interface LspDiagnostic { uri: string; severity: "error" | "warning" | "info" | "hint"; message: string; range: LspRange; source?: string }`
- `interface LspSymbol { name: string; kind: string; range: LspRange; containerName?: string }`
- `interface FileEdit { uri: string; edits: Array<{ range: LspRange; newText: string }> }`
- `interface LspAdapter { getDiagnostics(uri?): Promise<LspDiagnostic[]>; getDefinition(uri, position): Promise<LspLocation[]>; getReferences(uri, position): Promise<LspLocation[]>; getSymbols(uri): Promise<LspSymbol[]>; prepareRename(uri, position): Promise<{ placeholder: string } | undefined>; rename(uri, position, newName): Promise<{ changes: FileEdit[] }> }`

**로직 설명**: 순수 타입 정의. VS Code의 `vscode.Location`/`vscode.Diagnostic` 등 구체 타입에 의존하지 않는 평면(plain) 자료구조로 설계돼, CLI처럼 `vscode` 모듈이 없는 호스트에서도 이 인터페이스를 구현/모킹할 수 있다.

### `src/engine/tools/impls/Lsp/LspDegradedAdapter.ts`

**역할**: 실제 언어 서버가 없는 호스트(CLI 등)를 위한 fallback 어댑터 — 모든 메서드가 동일한 "unavailable" 오류로 reject한다.

**주요 export**:
- `class LspDegradedAdapter implements LspAdapter` — `getDiagnostics`/`getDefinition`/`getReferences`/`getSymbols`/`prepareRename`/`rename` 전부 `Promise.reject({ ok: false, reason: "lsp_unavailable", suggestion: "LSP tools require the Connect-Code VS Code extension." })`.

**로직 설명**: `createLspTools()`의 기본 인자로 쓰여, VSIX가 아닌 환경에서 LSP 도구가 등록되더라도 호출 시 일관된 구조화 오류를 반환하게 한다.

### `src/engine/tools/impls/Lsp/LspVsCodeAdapter.ts`

**역할**: `LspAdapter` 계약을 실제 VS Code API(`vscode.languages`/`vscode.commands.executeCommand`)로 구현한다.

**주요 export**:
- `class LspVsCodeAdapter implements LspAdapter`
  - `constructor(private readonly vscode: typeof VsCode)` — 테스트에서 mock 주입 가능하도록 `vscode` 모듈을 생성자 파라미터로 받는다.
  - `getDiagnostics(uri?)` — `uri` 있으면 `vscode.languages.getDiagnostics(Uri)`, 없으면 전체(`vscode.languages.getDiagnostics()`)를 `mapDiag`로 변환.
  - `getDefinition(uri, position)` / `getReferences(uri, position)` — 각각 `vscode.executeDefinitionProvider`/`vscode.executeReferenceProvider` 커맨드를 실행해 `vscode.Location[]`을 `mapLocation`으로 변환.
  - `getSymbols(uri)` — `vscode.executeDocumentSymbolProvider`로 `DocumentSymbol[]`을 얻어 `kind`는 `VsCode.SymbolKind[s.kind]` 문자열로, `containerName`은 `s.detail`로 매핑.
  - `prepareRename(uri, position)` — `vscode.executePrepareRenameProvider` 결과(`{placeholder}` 또는 undefined) 그대로.
  - `rename(uri, position, newName)` — `vscode.executeDocumentRenameProvider`로 얻은 `WorkspaceEdit`의 `entries()`를 순회해 `FileEdit[]`로 변환.
  - private `mapDiag`/`mapRange`/`mapLocation` — VS Code 구체 타입을 `LspAdapter.ts`의 평면 타입으로 변환하는 어댑터 메서드.

**로직 설명**: 이 클래스 자체는 새 로직을 추가하지 않고 VS Code의 언어 기능 커맨드를 그대로 위임/타입 변환만 수행한다. severity 매핑은 VS Code의 `DiagnosticSeverity` enum(Error/Warning/Information/그 외→hint)을 4단계 문자열로 좁힌다.

### `src/engine/tools/impls/Lsp/lspTools.ts`

**역할**: `LspAdapter`를 6개의 `ToolImplementation`(`lsp_diagnostics`/`lsp_goto_definition`/`lsp_find_references`/`lsp_symbols`/`lsp_prepare_rename`/`lsp_rename`)으로 감싸 registry에 등록 가능한 형태로 만든다.

**주요 export**:
- `const LSP_SPECS: ToolSpec[]` — 6개 스펙, 전부 `hostSupport: { vsix: true, cli: false }`(CLI에는 노출되지 않음), `lsp_rename`만 `permission: "write"`이고 나머지는 `"read"`.
- `function createLspTools(adapter: LspAdapter = new LspDegradedAdapter()): ToolImplementation[]` — 각 스펙을 대응하는 adapter 메서드에 연결하고, 내부 `safeRun<T>(fn)` 헬퍼가 호출을 감싸 `reason==="lsp_unavailable"`인 reject는 `{ok:false, content: LSP_UNAVAILABLE}`로, 그 외 예외는 `{ok:false, content:{error: message}}`로 정규화한다. (2026-11-08 T1) 어댑터가 `LspDegradedAdapter`(인자를 주지 않은 경우 포함 — CLI · VS2022, VS Code 의 단계 · 목표 런타임)이면 각 스펙의 **사본**에 `unavailableReason: "lsp_unavailable"` 을 달아 `providerVisibleSpecs` 가 모델에게 보내는 목록에서 뺀다. 등록 · 호출 결과는 그대로다. 같은 프로세스에서 어댑터가 있는 런타임과 없는 런타임이 함께 돌므로 공유 `LSP_SPECS` 객체는 바꾸지 않는다.

**로직 설명**: `getInput()`으로 입력을 관대하게 객체로 캐스팅한 뒤 `uri`/`line`/`character`/`newName`을 각 adapter 메서드에 그대로 전달한다 — 이 파일은 입력 검증(스키마)과 결과 포맷팅만 하고, 실제 LSP 질의 로직은 전부 adapter 구현(`LspVsCodeAdapter`/`LspDegradedAdapter`)에 위임한다.

## impls/AstGrep/

ast-grep CLI 바이너리를 통한 구조적(AST) 코드 검색/치환 도구 그룹.

### `src/engine/tools/impls/AstGrep/AstGrepRunner.ts`

**역할**: `ast-grep` 바이너리를 찾아 검색(`search`)/치환(`replace`) 명령을 실행하고 결과를 파싱하는 저수준 러너.

**주요 export**:
- `interface AstGrepMatch { file: string; text: string; range: { byteOffset: {start,end}; start: {line,column}; end: {line,column} } }`
- `interface AstGrepResult { matches: AstGrepMatch[]; totalMatches: number; truncated: boolean; error?: string }`
- `interface AstGrepRunOptions { pattern: string; lang?: string; paths?: string[]; cwd?: string }`
- `class AstGrepRunner`
  - `constructor(private readonly configuredPath?: string)`
  - `async findBinary(workspaceRoot: string): Promise<string | null>` — 캐시된 `binaryPath`가 있으면 재사용. 우선순위: 생성자로 받은 `configuredPath` → `<workspaceRoot>/node_modules/.bin/ast-grep`(존재 확인) → PATH 상의 `"ast-grep"` → `"sg"`(각각 `--version` 실행으로 존재 검증). 전부 실패하면 `null`.
  - `async search(options: AstGrepRunOptions): Promise<AstGrepResult>` — 바이너리를 못 찾으면 설치 안내(`npm install -D @ast-grep/cli`) 메시지와 함께 빈 결과. `ast-grep run -p <pattern> --json=compact [--lang <lang>] <paths|.>`을 실행해 stdout을 JSON 파싱하고, `DEFAULT_MAX_MATCHES=200`을 넘으면 앞부분만 잘라 `truncated:true`. `ENOENT`면 캐시된 `binaryPath`를 초기화(다음 호출이 재탐색), `"No files found"` stderr는 정상적인 빈 결과로 처리.
  - `async replace(options: AstGrepRunOptions & { rewrite: string }): Promise<{ ok: boolean; error?: string }>` — `ast-grep run -p <pattern> -r <rewrite> --update-all [--lang] <paths|.>`을 실행해 파일에 직접 적용.

**로직 설명**: `execFileAsync()`(내부 헬퍼)가 Node의 콜백 기반 `execFile`을 Promise로 감싸며, 실패 시 `stdout`/`stderr`를 에러 객체에 병합해 호출자가 세부 사유(예: "No files found")를 구분할 수 있게 한다. 바이너리 탐색 결과는 인스턴스에 캐시되어 반복 호출 비용을 줄이지만, `ENOENT`(바이너리가 사라진 경우)를 만나면 캐시를 무효화해 다음 호출이 다시 탐색하게 한다.

### `src/engine/tools/impls/AstGrep/astGrepTools.ts`

**역할**: `AstGrepRunner`를 3개의 `ToolImplementation`(`ast_grep_search`/`ast_grep_preview`/`ast_grep_replace`)으로 감싼다.

**주요 export**:
- `const AST_GREP_SPECS: ToolSpec[]` — `ast_grep_search`(read, `pattern` 필수·`lang`/`paths` 선택), `ast_grep_preview`(read, dry-run — `pattern`/`rewrite` 필수), `ast_grep_replace`(write, `pattern`/`rewrite` 필수).
- `function createAstGrepTools(settings: ConnectSettings): ToolImplementation[]` — `new AstGrepRunner(settings.tools.astGrep.binaryPath)`를 하나 생성해 세 도구가 공유한다.
  - `ast_grep_search`: `runner.search(...)` 결과 중 매치가 0개이고 `error`가 있으면 `ok:false`, 아니면 결과 그대로 `ok:true`.
  - `ast_grep_preview`: 내부적으로 `runner.search(...)`만 호출(치환은 실제로 적용하지 않음)하고 `{dryRun:true, ...preview}`로 감싸 반환 — "미리보기"이지만 실제로는 `rewrite`를 실행하지 않고 매치 목록만 보여주는 형태다.
  - `ast_grep_replace`: `runner.replace(...)`가 성공하면 `{message:"Replacement applied successfully."}`, 실패하면 `{error}`.

**로직 설명**: 세 도구 모두 `getArgs()`로 입력을 관대한 객체로 캐스팅한 뒤 `pattern`/`lang`/`paths`/`rewrite`를 문자열/배열로 강제 캐스팅해 러너에 전달한다. `ast_grep_preview`가 실제로는 검색(`search`)만 수행하고 치환 dry-run 전용 ast-grep 커맨드(`--json` 없는 rewrite dry-run 등)를 쓰지 않는다는 점이 이름과 실제 동작 사이의 미묘한 차이이며, 사용자가 매치 대상을 확인하는 용도로는 충분하지만 실제 rewrite 결과 diff까지 보여주지는 않는다.

## Desktop capability gate와 Project Memory (2026-08-01)

데스크톱 utility process는 VS Code API가 없으므로 `DesktopAgentRuntime.settingsFor()`가
호스트 설정을 runtime에 넘기기 전에 `applyDesktopToolGates()`를 적용한다. 이 gate는
`tools.lsp.enabled`를 항상 false로 만들어 스텁 LSP가 활성 도구 목록에 남지 않게 한다.
실제 언어 서버 adapter는 VS Code extension 표면에서만 제공된다.

`src/agent/projectMemory.ts`의 `ProjectMemoryStore`는 후보·승인·거부 상태를 프로젝트
루트 경계에 저장한다. `injectableEntries()`가 비활성 store, candidate/rejected,
4KB 초과를 모두 제거하므로 runtime prompt에는 승인된 전체 항목만 들어간다. Desktop
agent는 Code의 `startCodeRun`과 Cowork의 `launchCoworkRuntime` 두 prompt 조립 지점에서
동일 helper를 호출한다. UI 검토 IPC는 main schema로 다시 제한되며 renderer가 임의의
absolute path나 secret을 전달하지 않는다.
### 2026-08-01 보안 경계 보강

Cowork Project Memory 주입은 Cowork 프로젝트 root 컨텍스트에서 승인된 항목에 한해 수행한다. Code workspace root와 혼동하지 않도록 `startCodeRun`에는 메모리를 주입하지 않는다. 또한 IPC와 storage 양쪽에서 Cowork ID를 ASCII opaque 식별자로 제한하고, artifact canonical entrypoint와 persisted index ID를 재검증한다.
# 2026-08-02 runtime safety addendum

`src/engine/tools/ToolExecutor.ts` now treats a tool invocation as a bounded
pipeline, not only a bounded `tool.execute()` call. `runBoundedStage()` links
the run cancellation signal to fixed stage budgets for plan-first, trust,
pre/post hooks, mutation snapshots, checkpoints, and mutation execution.

- Trust, plan, and required mutation errors remain fail-closed.
- Before/after capture, checkpoint, and post-hook timeouts are emitted as
  structured runtime status and degrade only where the existing feature
  contract is best-effort.
- This preserves the existing permission and retry behavior while ensuring a
  slow filesystem/hook stage cannot silently hold the tool state forever.

## output/ (Plan 169 — 도구 출력 게이트)

`ToolOutputGate` · `ArtifactSink` · `OutputClassifier` · `EvidenceExtractor` · `selectors/*` · `rankChunksInMemory` · `ToolResultEnvelope` — 모듈별 함수 · 순서 · 예산 · 민감 정책은 [06-engine-runtime/08-tool-output-gate.md](06-engine-runtime/08-tool-output-gate.md).

## Plan 170 — 저장소 도구 셋(`context_search` · `context_restore` · `context_status`) (2026-10-24)

`src/engine/tools/impls/contextStoreTools.ts`. `createContextStoreTools(handle, state, workspaceRoot)` 이 셋을 만들고, `createRuntimeEnvironment` 가
저장소 손잡이가 있고 `availability()` 가 available 일 때만 `createRegistryTools` 앞에 등록한다. 셋 다 `permission:"read"` · `hostSupport` 둘 다 참.

- `context_search(queries[], sources?, topK?, maxTotalTokens?, filters?)` → `searchContextStore`(`explan/06-engine-runtime/09-context-index-search.md`).
  `restore` 포인터는 `context_restore` 가 이번 요청의 도구 목록에 보일 때만 싣는다.
- `context_restore({artifactId[, lineStart, lineEnd] | artifactId, byteOffset[, maxBytes] | messageId | chunkId | cursor})` → `restoreFromContextStore`. 반환
  상한 = min(`contextStore.restore.maxBytes`, 프로파일 8/16/32 KiB, 남은 송신 예산).
- `context_status()` → 가용성 · 이 세션의 아티팩트 수 · 저장 바이트 · 게이트 raw/returned 합 · 색인 수 · 진행 중 · 마지막 오류 · 상한.
- 실행 문맥 `ContextToolRunState` — `ToolExecutor.setRunContext(context)` 가 게이트와 함께 채운다(`contextToolRunState` 옵션이 있을 때만,
  `contextToolsEnabled` getter). `GateRunContext` 에 `remainingInputBudgetTokens?` · `findEnvelopeGeneration?` 가 더해졌다(게이트는 읽지 않는다).
- 결과는 게이트의 `GATE_EXCLUDED_TOOLS` 라 축소 · 보관 · 색인되지 않는다(169 V-31).

**Plan 169 리뷰 수정(같은 날, Plan 169 §15.7):** 게이트가 절단 훅의 보호 목록(`isProtectedToolName` · `DEFAULT_TOOL_OUTPUT_PROTECTED_TOOLS` — 실행기가
`hooks.toolOutputTruncator.protectedTools` 를 넘긴다)을 "분류 · 지표만" 으로 다룬다. 게이트가 실패 결과로 물러설 때 `reduceStructured` 로 상한(20,000자)을
건다. `stripReadChunkHeader` 가 `showing line N bytes …` 머리말도 뗀다. `DEFAULT_WALK_IGNORED_DIRS` 를 export(폴더 색인이 같은 목록을 쓴다).

#### 2026-11-04 QA 묶음 A

- `edit_file` 정확 일치: replace 를 일치 자리의 줄 끝으로 맞춘다(`replaceWithLocalLineEnding`, replaceAll 은 자리마다). 줄바꿈 없는 search 는 그 자리가 든 줄의 끝(`lineEndingAt`), 줄바꿈이 든 search 는 그 search 의 줄 끝을 따른다 — 줄 수가 같으면 줄별로, 다르면 CRLF 유무로 하나를 고른다. search 와 replace 가 줄 끝만 다르면 줄 끝을 바꾸려는 편집이므로 보낸 바이트 그대로 쓴다.
- `normalizePhase`: `maxPasses` 가 1 이상의 정수가 아니면 필드를 뺀다(기본 1회). 상한 초과는 `validatePlanGraph` 가 거부한다.
- `UserQuestion.isQuestionExpiry` · `unansweredIfExpired`: 호스트가 예외로 알린 질문 만료를 판정 · "답 없음" 으로 바꾼다.

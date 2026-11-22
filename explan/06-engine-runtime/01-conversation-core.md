# Engine Runtime — Conversation Core

도구 실패 경계 시험: `test/plan129.test.ts`가 검증 실패 15회 후 완료/16번째 중단, 성공 없는 도구 실패 19회 후 완료/20번째 중단을 확인한다. `test/plan126.test.ts`, `qa56-build-command-lane.test.ts`, `permission-denial-loop.test.ts`는 독립 복구·검증 명령 분류·권한 거부 가드가 유지되는지 확인한다.

`src/engine/runtime/`는 78개 파일로 이루어진 큰 디렉터리이며, 이 문서는 그중에서도 "대화 실행 루프/세션 코어" 19개 파일을 다룬다. `ConversationRuntime`이 이 그룹 전체의 심장부로, LLM 스트리밍 요청 한 번과 tool call 실행, 온갖 정체/반복 감지·유계(bounded) 복구, 컨텍스트 압축 트리거를 하나의 `run()` 루프 안에서 처리한다. `RuntimeController`/`RuntimeContinuation`이 그 위에서 사용자 입력 큐잉과 자동 이어달리기(continuation) 예산을 관리하고, `Session`/`MessageTypes`가 세션·메시지·이벤트의 영구 데이터 구조를 정의하며, `SessionMutationCoordinator`/`RunLeaseSidecar`/`RunAdmissionCoordinator`가 파일 락 기반 동시성 제어(CAS, lease, heartbeat)를 담당한다. 이 런타임은 VSIX(VS Code 확장)와 CLI 두 호스트가 `createRuntimeEnvironment()`를 통해 동일하게 생성해 공유하는 **단일 엔진**이며, `ConversationRuntime`의 종료 조건(`stopReason`)과 실패 예산 로직은 이후 별도의 "loop 로직" 문서(`explan/loops/*.md`)에서도 인용될 예정이므로 이 문서에서 특히 상세히 다룬다.

---

### `src/engine/runtime/ConversationRuntime.ts`

**역할**: 대화 한 턴(run)을 관장하는 CONNECT Code의 핵심 실행 루프. 프롬프트 조립부터 provider 스트리밍, tool call 실행, 모든 종류의 정체/반복 감지와 유계 복구, run-start/mid-run/idle/overflow 4갈래 컨텍스트 압축 트리거, 최종 `RuntimeSummary` 조립까지 전부 `ConversationRuntime.run()` 메서드 하나 안에서 처리되는 약 1,960줄짜리 파일이다.

**주요 export**:
- `interface ConversationRuntimeOptions` — `provider`/`tools`/`toolExecutor`/`settings`/`session?`/`telemetry?`/`hookExecutor?`/`runPurpose?`/`contextWindowRegistry?`/`serverCapabilityProbe?`/`tokenCalibrationStore?`/`iterationDelayWaiter?`. `iterationDelayWaiter`(Plan 132)는 **테스트 전용 seam**이다 — production 조립(`createRuntimeEnvironment`)은 넘기지 않아 rate-limit backoff와 같은 abort-aware `sleep`을 쓰고, 회귀 테스트만 이걸 주입해 벽시계 대신 호출 횟수/인자로 검증한다. `runPurpose`(`ToolRunPurpose`)는 `plan-decomposition`/`plan-phase`/`goal-iteration` 등 오케스트레이션 turn 종류를 userPromptSubmit/stop 훅과 no-tool 판정, terminal-control 판정에 전달한다. `contextWindowRegistry`가 있으면 학습된 window 한도로 압축 크기를 조정하고 `context_overflow` 에러에서 새 한도를 학습한다(없으면 선언된 window만 사용). (Plan 167) `serverCapabilityProbe`(`ServerCapabilityProbe` — `createRuntimeEnvironment` 가 `contextWindow.serverProbe` 가 꺼지지 않았고 작업공간이 있을 때만 만든다)가 있으면 run 시작에 서버가 알린 창을 한 번 조회해 압축 창에 반영하고, `tokenCalibrationStore`(`TokenCalibrationStore`)가 있으면 응답마다 토큰 추정 보정 표본을 기록한다. 둘 다 없으면 종전 동작이다.
- `class ConversationRuntime`
  - `constructor(options: ConversationRuntimeOptions)` — 필드는 `options`만 보관, 나머지는 인스턴스 상태(`pendingSteers`, `backgroundTasks`)뿐이다.
  - `steer(text: string): void` — 실행 중인 run에 mid-run steering 텍스트를 큐잉(`pendingSteers` 배열). 큐가 `MAX_PENDING_STEERS`(32)를 넘으면 가장 오래된 항목을 버린다(misbehaving client로부터 무제한 증가 방지).
  - `run(request: ConversationRunRequest, onEvent: (event: RuntimeEvent) => void): Promise<RuntimeSummary>` — 아래 "로직 설명" 참고. CONNECT Code의 실질적인 "한 번의 LLM 왕복+도구 실행" 단위다.
  - `flushBackgroundTasks(timeoutMs = 35000): Promise<void>` — Second Brain 요약 등 run 종료 후에도 계속 진행 중인 fire-and-forget 백그라운드 작업을, 개별 작업 실패는 무시(swallow)하면서, 전체 타임아웃(`Promise.race`)으로 상한을 두고 대기한다. 테스트/호스트 종료 시 결정성 확보용.
  - `private drainSteer(): string | undefined` — `pendingSteers.shift()`.
  - `private providerSpecs(): ToolSpec[]`(2026-11-08 T1b) — 모델에게 보내는 도구 목록. `providerVisibleSpecs(registry.specs(), runPurpose, { disabledTools: settings.permissions.toolAccess.disabledTools })` 이고, 송신 · 사전 측정 · 보정 키 · 저장소 도구 가시성 · 시스템 프롬프트 판정 7곳이 모두 이것을 쓴다(같은 목록을 보게). `run` 이 시작할 때 이름 지정 강제 도구(`toolChoice: { name }`, 요청 또는 프롬프트 추론)를 `forcedToolName` 에 두고 `keep` 으로 넘긴다 — 꺼진 도구여도 목록에 남아 서버가 400 을 주지 않고, 불리면 실행 거부가 이유를 말한다.
  - 실제 송신 직전(`outbound` 를 만든 뒤, 2026-11-08) `logging.execution.level === "trace"` 이면 `findDuplicateReads(outbound)`(`DuplicateReadShadow.ts`)를 계산해 `traceStep("context-dedup-shadow", "read-file-duplicates")` 에 `duplicates=N savedBytes=M readResults=R readBytes=B ms=T` 를 남긴다. 요청 본문 · `messages` 는 바뀌지 않고, 다른 수준에서는 계산하지 않는다(새 설정 키 없음). 계산이 던지면(깨진 히스토리) 삼킨다 — 계측은 실행을 바꾸지 않는다.
  - `private bumpMutationRevisionIfMutating(toolName: string): boolean` — 아래 "mutationRevision" 문단 참고.
  - `private async runPreCompactHook(runId, emit, detail): Promise<string[]>` — `preCompact` lifecycle 훅을 압축 실행 **이전**(세션이 아직 온전할 때) 호출해 반환값(`HookContribution[]`)을 문자열 배열로 평탄화, 압축기의 `auxiliaryContext`로 전달한다.
  - `private async summarizeForBrain(prompt, answer, model?): Promise<string | undefined>` — Second Brain 캡처용 1회성 요약. tool 없는 별도 provider 요청 하나를 `BRAIN_SUMMARY_TIMEOUT_MS`(30s)로 abort-bound하고, 실패/타임아웃/빈 결과는 전부 `undefined`로 삼켜 stop-hook 경로에 예외를 전파하지 않는다. 입력은 `BRAIN_SUMMARY_INPUT_CAP`(12000자)로 절단.
- 모듈 레벨 헬퍼 함수 다수 — 핵심만 나열(모두 파일 하단부): `bashLoopKey(command)`, `toolBlockSignature(name, result)`, `isMutatingTool(permission)`, `isTerminalControlResult(runPurpose, toolName, result)`, `evictOldest(map, max)`, `flushAssistantMessage`/`captureUnflushedText`, `stopReasonFromToolError`/`isAgentRecoverablePolicyFailure`, `buildToolLoopRecoveryHint`/`buildRecoverableToolFailureHint`/`buildPolicyRecoveryHint`/`buildGenericNoToolRecoveryHint`/`buildResponseLoopHint`/`buildIdleAbortHint`, `inferToolChoiceForPrompt`/`buildToolUseSystemPrompt`/`buildOutputLanguageSystemMessage`, `summarizeAgentActivity`, `usageFrom`, `stableStringify`/`commonPrefixLength`. 용도는 아래 로직 설명에서 함께 다룬다.

**로직 설명**:

**1) 프롬프트/메시지 조립 (run 진입 직후)** — `baseMessages`는 `request.messages ?? session.messages`를 복사해 시작한다. 매 run마다 다음을 순서대로 정리한다: (a) 이전 run이 남긴 `__connect_output_language__` 시스템 메시지를 제거하고 현재 `settings.outputLanguage`(ko/en, auto면 생략) 기준으로 새로 맨 앞에 삽입 — 설정 변경이 다음 run에 즉시 반영되게 함. (b) `MULTI_EDIT_SYSTEM_MARKER`/`RUN_MODE_SYSTEM_MARKER`/`TOOL_USE_SYSTEM_MARKER`가 붙은 시스템 메시지를 전부 제거한 뒤 `buildToolUseSystemPrompt()`(로컬 파일/폴더/현재 모델 등 질문엔 반드시 도구를 쓰라는 고정 지시문)를 항상 새로 앞에 붙인다. (c) `mode === "multi-edit"`이면 `buildMultiEditSystemPrompt`를, `mode === "run"` && `run.autoApprove`면 RUN 모드 자율 지시문(승인 프롬프트 없이 진행하되 destructive/secret-risk는 `confirmCritical` 설정에 따라 여전히 확인, 엄격 모드 `run.confirmScriptExecution` 이 켜져 있고 confirmCritical 켜짐 · dangerFullAccess 아님이면 스크립트 파일 실행도 묻는다는 한 문장(종합 QA 2026-10-17 P2-7 후속 — 꺼져 있으면 문장이 바이트 단위로 같다), ambiguity gate가 켜져 있으면 `ask_user_question`으로 요청 자체의 모호성만 해소하라는 문구)을 붙인다. 세 마커 모두 세션에 영구 저장되므로, 모드가 바뀌면 이전 모드의 프롬프트가 누적되지 않도록 **항상 먼저 지우고 다시 삽입**하는 패턴이다.

**2) run-start 컨텍스트 preflight** — `session.lastFailureKind === "context_overflow"`이면 `forceCompactOnStart = true`로 이번 run에서 강제 압축하고, 그 값은 즉시 `undefined`로 소비(다음 run이 불필요하게 다시 강제 압축하지 않도록). `ContextWindowRegistry`에서 이 profile/model/config-digest 조합에 대해 학습된 한도(`learnedMaxTokens`)를 조회해 `resolveWindow()`로 이번 run 전체가 공유할 `resolvedCompactionWindow`를 확정한다. 문자/CJK 추정치 기반의 값싼 사전 게이트(`cheapThreshold = resolvedCompactionWindow * warnThresholdRatio * 0.9`)로 `preCompact` 훅을 부를 가치가 있는지만 먼저 거르고, 실제 트리거/타깃 판단은 항상 `runContextPreflight()`(별도 파일)가 최종 권한을 갖는다. 압축이 일어나면 `messages`를 교체하고 `clearEstimateCache()`로 토큰 추정 캐시를 무효화한다. 이어서 `contextWindow` 이벤트를 emit해 UI 하단 게이지를 갱신한다.

**2-1) 서버 창 · 보정 · 압축 계측 (Plan 167, 2026-10-23)** — run-start preflight 앞뒤에 다음이 붙는다.
- **서버 창**: `serverCapabilityProbe?.capabilitiesFor(compactionProfile, effectiveModel, request.abortSignal)` 를 run 당 한 번 부른다(캐시에 있으면 즉시, 없으면 최대 1.5초 기다리고 모르면 진행 — 예외는 삼킨다). 그 `windowTokens` 가 `serverWindowTokens` 이고, `resolveWindow(compactionProfile, effectiveModel, settings.contextWindow, windowLearnedMaxTokens, serverWindowTokens)` 의 전체 결과(`resolvedCompactionWindowInfo` — 창 · 출처 · 알려진 여부)를 쓴다. 학습 창은 둘로 나뉜다(독립 리뷰 M-9): `windowLearnedMaxTokens`(학습 창 레지스트리 · 이 run 의 overflow — 서버가 실제로 밝힌 한계)만 이 물리 창(게이트 · 게이지)이 되고, `learnedMaxTokens`(위 값 + prefill 끊김 휴리스틱 거절 크기 × 0.6)는 압축 목표에만 간다. run 중 overflow 가 더 작은 창을 밝히면 `adoptLearnedWindow` 가 창 · `runBudget` · `compactionTrigger` · 게이트 · 게이지를 다시 정하고 `contextWindow` 이벤트를 한 번 더 낸다(L-3). 캐시 출처 창은 2,048 미만이면 `resolveWindow` 가 무시한다. `serverWindowTokens` 는 run-start · mid-run · idle 2차 · overflow 네 preflight 호출 모두에 전달한다.
- **압축 시작점 정렬**: `compactionTrigger = computeBudget(resolvedCompactionWindowInfo, …, 0).trigger`(압축기가 쓰는 새 trigger)를 구하고, idle 2차 게이트를 `estimatedTokens ≥ min(window × IDLE_COMPACT_MIN_CONTEXT_RATIO, compactionTrigger)` 로 낮춘다. 값싼 사전 게이트 `cheapThreshold` 는 독립 리뷰 L-5 로 **없어졌다** — preflight 는 늘 부르고, preCompact 훅은 압축기가 진행할 때만 `preCompactLoader(detail)`(→ `auxiliaryContextLoader`)로 돈다(종전엔 압축이 F-02 시작 조건으로 보류돼도 반복마다 훅만 돌았다).
- **보정 조회**: `currentCalibration()` 이 판정 때마다 지금의 도구 스키마(`providerVisibleSpecs(tools.specs(), runPurpose)` 직렬화)와 대화의 문자 계열(`familyFromCounts(scriptCounts(messages, toolsJson))`, 독립 리뷰 H-2)로 키를 만들어 `tokenCalibrationStore.lookup` 한다(도구 목록이 run 중에 바뀔 수 있다). `calibration` 은 시작 조건이 있는 run-start · mid-run preflight 에만 넘긴다 — idle 2차 · overflow 는 강제 경로라 시작 조건을 받지 않는다.
- **압축 계측**: `noteCompaction(result, reason)` 이 압축이 일어날 때마다 `runLastCompactionAfterTokens`(직후 크기 — mid-run preflight 의 `lastCompactionAfterTokens`)와 대기 중인 계측(`reason`: `run-start` · `mid-run` · `idle-timeout` · `overflow`, `recovered = max(0, beforeTokens − afterTokens)`)을 기록하고, `flushCompactionMetric(promptTokens)` 가 직후 요청의 usage 에서(usage 를 주지 않는 서버면 정상 종료 직후 값 없이) `traceStep({ emit }, "context-compaction", "compaction-metrics", { category: "provider", status: "ok", detail: "reason=… recovered=… [prompt_tokens=…]", runId })` 를 낸다. 숫자와 경로 이름뿐이다(본문 없음). 서버의 `timings.prompt_n` 은 provider 가 아직 싣지 않는다.
- **게이지 분모**: `contextWindow` 이벤트(run 시작 · 실행 중 압축)의 `maxTokens` 는 위 `resolvedCompactionWindowInfo.tokens`, `windowSource`·`windowState` 가 함께 실린다(F-12). 종전의 설정 상한(`contextWindow.maxTokens`)이 아니다.

**2-2) 송신 전 예산 게이트 (Plan 167 F-01 · F-03, 2026-10-23)** — 판정 규칙과 순수 모듈은 `02-context-compaction.md` 의 `PreSendBudgetGate` 절이고, 여기서는 `run()` 안의 자리만 적는다.
- **훅 주입을 항목으로 든다**: `hookExecutor.runUserPromptSubmit()` 이 `HookInjectItem[]`(`hookId`·`kind`·`text`·`protected?`)를 돌려주고(문자열을 돌려주는 실행기 — 시험의 가짜 · 옛 호출부 — 는 `other` 항목으로 취급), 런타임은 이 배열(`hookInjectItems`)과 지금 블록 본문(`hookBlockContent`)을 run 메모리에 둔다. 블록 본문은 종전과 같은 바이트(`HOOK_CONTEXT_MARKER` + 항목 `text` 를 `\n\n` 으로 이음)라 본문에 항목 경계 표식을 넣지 않고, 게이트는 본문이 같은 `user` 메시지를 찾아 다시 만든다 — 축소가 없는 요청은 수정 전과 바이트 동일하다. `__connect_thinking_budget__`·`__connect_thinking_level__` 지시는 항목의 `text` 에서 읽는다.
- **`applyPreSendBudgetGate()`**: 반복마다 **한 번**, `preStreamSteer` 처리 뒤 · `do {` 진입 전 · 정지 감시 / 절대 상한 타이머 시작 전에 부른다. 결과는 `send { maxTokens, est, calibrationKey }`, `block { message }`, `aborted` 중 하나다. 판정은 서버 계수 → 훅 항목 축소 → 강제 압축(**일곱 번째 압축 진입점**, `reason:"pre-send-gate"`, 반복당 1회) → 재판정 순이다. 창이 `unknown` 이면 trace · 계산 없이 종전 설정값을 쓴다.
- **차단은 throw 하지 않는다**: `block` 이면 `stopReason = "context_budget_exceeded"` 로 루프를 끝내고 치명 `error` 이벤트 하나(`fatal: true`, 문장은 `formatBudgetExceeded`)를 낸다 — throw 하면 문장의 숫자나 낱말이 `FailureKind` 의 overflow 정규식에 걸려 `context_overflow` 로 오분류되고 계획 루프가 재시도 대기에 들어간다. 호스트는 이 `error` 이벤트를 원인(`cause`)으로 `describeRunStop` 에 넘긴다. `RuntimeSummary.diagnostic.failureKind` 도 `context_budget_exceeded` 로 남는다. 취소 신호가 서면(`aborted`) 본 요청을 보내지 않고 `stopReason = "aborted"` 로 끝낸다.
- **요청에 쓰이는 값**: `requestMaxTokens`(게이트가 정한 값 — 종전의 `generation.maxOutputTokens` 직접 사용을 대신한다), 그리고 F-04 표본의 `requestEstimate`/`requestCalibrationKey`. 무응답 2회차 압축과 overflow 압축 뒤에는 `requestBudgetAfterChange()` 가 두 값을 다시 정하고(`adoptRequestBudget`), vision 재시도는 `est` 만 다시 정한다.
- **상태 · 계측**: 상태 줄 `output-cap`(응답 한도를 줄였을 때), `context-compaction`(훅 항목을 뺐을 때 · 게이트 압축), `traceStep("context-budget","pre-send-gate")`(provider 범주, 판정 종류 · 숫자만).
- **독립 리뷰 수정(2026-10-23)**: 게이트 압축이 진척 없이 끝난 크기를 기억해 본문이 간격 하한만큼 자라기 전엔 압축 시도만 건너뛴다(M-8, `compact-skipped`), 출력 예약이 원인인 overflow 는 압축 없이 `max_tokens = 창 − 입력` 으로 한 번 재전송한다(M-1), provider 가 사고 재전송을 알린 뒤에는 실릴 사고를 게이트 추정 · 서버 계수 본문 · 표본 `est` 에 넣는다(M-6 일부), `output-cap` 재알림에 히스테리시스(L-7). 자세한 규칙은 `02-context-compaction.md` 의 `PreSendBudgetGate` 절 "독립 리뷰 수정 라운드".

**3) userPromptSubmit 훅 컨텍스트 주입** — `hookExecutor.runUserPromptSubmit()`이 반환하는 inject 문자열 중 `__connect_thinking_budget__:` 패턴은 `thinkingBudget`으로 파싱해 분리하고, 나머지는 `contextInjects`로 모은다. 주입 직전 `isHookContextMessage()`로 이전 턴이 남긴 동일 마커(`HOOK_CONTEXT_MARKER`) 블록을 먼저 제거한 뒤, 새 블록을 배열 끝에서 두 번째 위치(마지막 user 프롬프트 바로 앞)에 **`user` role**(로컬 chat template이 비-선두 system 메시지를 거부하는 문제 회피)로 스플라이스한다 — 이렇게 해야 "최신 1개만 유지"가 성립하고, 세션 영구 저장 시에도 이 블록은 제외된다(§9 참고). Anthropic + thinking 모드에서 `temperature !== 1`이면 강제로 1로 덮어쓴다는 사실만 상태 메시지로 알린다(실제 provider 호출 로직은 provider 쪽 책임).

**3-1) 보정 표본과 overflow 정확 표본 (Plan 167 F-04)** — 매 provider 시도(`attempt`)마다 `tokenCalibrationStore` 가 있으면 송신 전 게이트가 그 반복에서 잰 값(`requestEstimate` = 최종 송신 본문의 `ceil(estimateMessagesWeight + estimateTextWeight(도구 JSON))`)과 보정 키(`requestCalibrationKey`)를 `attemptRequestEstimate`·`attemptCalibrationKey` 로 쓴다(게이트가 생기기 전에는 이 자리에서 `outbound` 로 따로 계산했다). 압축으로 본문이 바뀐 재시도(무응답 2회차 · overflow)와 그림을 뺀 vision 재시도는 `requestBudgetAfterChange` 가 그 값을 다시 정한다. `usage` 이벤트에서 `attemptPromptTokens = inputTokens + cacheReadTokens + cacheWriteTokens`(Anthropic 의 `input_tokens` 는 캐시분을 빼고 세므로 더한다. openai-compat 의 `prompt_tokens` 는 캐시분을 이미 포함한다)를 얻고, 시도가 정상 종료(`attemptOutcome = "ok"`)했고 `attemptPromptTokens > 0` 이며 `stopReason !== "aborted"` 이고 요청 abort 신호가 서지 않았을 때만 `trackBackgroundTask(store.recordSample(key, prompt, est, false))` 로 기록한다(파일 쓰기는 백그라운드 — 실패는 무해). 압축 요약용 내부 호출의 usage 는 압축기가 직접 받으므로 이 경로를 지나지 않는다. 직전 서버 실측 `lastInputTokens` 는 `est` 에 섞지 않는다.

**3-2) 도구 호출 턴의 사고 보관 (Plan 167 F-15)** — `run()` 은 지역 지도 `reasoningByToolCallId`(도구 호출 id → 사고 글)를 든다. 시도(`attempt`)마다 `attemptReasoning` 을 비우고, provider 의 `reasoning-delta`(F-09 가 content 선두 `<think>` 에서 떼어 낸 사고 포함)를 누적한다 — 턴당 `MAX_ECHO_REASONING_CHARS`(64,000자)까지만 받아 넘치면 앞부분만 남는다. 도구 호출 턴의 assistant 메시지를 `messages` 에 넣는 두 지점(`rememberToolTurnReasoning(event.toolCall.id)`)에서 누적분을 그 도구 호출 id 에 붙이고, 지도는 `MAX_ECHO_REASONING_TURNS`(64)턴을 넘으면 오래된 것부터 지운다(`evictOldest`). 병렬 도구 호출은 같은 시도의 사고가 **모든** 도구 호출 id 에 같은 글로 매핑된다(독립 리뷰 L-1 — `rememberToolTurnReasoning` 이 누적분을 지우지 않는다. 종전에는 첫 호출에만 붙어 나머지 턴에는 사고가 빠졌다). 이 지도는 `provider.stream` 요청의 `assistantReasoning` 으로만 간다 — 메시지 · 세션 파일 · 압축 입력 · 토큰 추정 · 요약 요청에는 들어가지 않고 `ChatMessage` 에 칸도 없다(그래서 `ContextCompactor` 는 바뀌지 않았다). 대가는 run 메모리 전용이라는 점이다: run 이 바뀌면 이전 run 의 사고는 재전송할 수 없다. 실제로 싣는 쪽은 provider 다(`explan/05-providers.md` 의 "사고 재전송 학습(F-15)"). 송신 전 게이트의 추정에는 이 사고가 들어가지 않는다 — 런타임은 모델이 능력을 가졌는지 모르고, 서버 계수 요청도 사고 없이 센다.

**4) 실패 예산/루프 감지 상수 (파일 상단, 모두 run() 지역변수의 유계값)** — 이 런타임의 정체성이 되는 다층 방어선이다.
  - `MAX_TOOL_LOOP_RECOVERIES`(2) / `repeatCount > 3` — 동일 tool-call fingerprint가 4번째 반복되면 loop-recovery 힌트를 최대 2회 주입, 그래도 반복되면 `tool_error`.
  - `MAX_TOOL_FINGERPRINT_ENTRIES`(1000) — 모든 fingerprint 기반 Map(`repeatedToolCalls`, `toolLoopRecoveries`, `malformedToolRepairs`, `lastSuccessByFingerprint`, `toolFailureRecoveries`, `blockedToolSignatures`, `failureMutationMark`, `toolFailureCountByName`)을 `evictOldest()`로 캡 — 장시간 run에서 메모리 무한 증가 방지.
  - Response-text loop(R-01): `MAX_RESPONSE_LOOP_STREAK`(2, 연속 유사 프리픽스 횟수) / `MAX_RESPONSE_LOOP_RECOVERIES`(2, 힌트 주입 횟수) / `RESPONSE_LOOP_PREFIX_LEN`(300자) / `RESPONSE_LOOP_MATCH_MIN`(100자, 절대 공통 프리픽스) / `RESPONSE_LOOP_EXACT_MIN`(16자, 짧아도 90%+ 일치하면 루프로 간주 — "I'll analyze the structure" 같은 47자 서두 반복을 100자 게이트가 놓치는 문제 보완).
  - `MAX_TOOL_FAILURES_PER_NAME`(3, 일반 실패 — **성공 시 리셋**, 182회차) / `MAX_TEST_BUILD_FAILURE_RECOVERIES`(5, fingerprint당 test/build 실패) / `MAX_TEST_BUILD_FAILURE_TOTAL`(15, **마지막 진전 이후 누적** — Plan 129 R-01, 커맨드 꼬리를 매번 바꿔 fingerprint를 우회하는 fix-loop 방지) / `MAX_TEST_BUILD_FAILURE_ABSOLUTE`(60, 진전이 되돌리지 않는 절대 수 — 라운드면 단계 전체, 아니면 run() 하나; 2026-10-30) / `MAX_CONSECUTIVE_TOOL_FAILURES`(20, Plan 129 R-03 — 서로 다른 tool 이름 사이를 오가며 실패해도 성공 없이 연속되면 이 크로스툴 백스톱이 잡음, 성공 시 리셋).
  - **test/build 진전 시 초기화**(2026-10-30, 사용자 보고 · 독립 검토 후속 — `test/tbbudget-progress-reset.test.ts`): test/build 실패(`isTestBuildFeedback`)마다 `testBuildFailureTotal` · `testBuildFailureAbsolute` 를 올리고, 그때의 **편집 수** `runFileEdits` 를 전역 표시 `editsAtLastTestBuildFailure` 와 fingerprint 별 표시 `editsAtTestBuildFailureByFingerprint` 에 적는다(둘 다 run() 지역). `runFileEdits` 는 파일 쓰기 도구(권한 write/write-light) 성공과 lane 이 `workspace_write` 인 bash 성공만 센다 — `runSuccessfulMutations`(성공한 bash 전부, 작업 증거 · failureAfterWork)와 따로다. 통과 판정은 `isRealTestBuildPass`: 결과의 `exitCode === 0` 이고 `exitCodeUnknown` 이 아니며, 출력 꼬리 파이프(`bashLoopKey` 가 떼는 단계)가 붙었으면 결과의 `shellKind === "powershell"` 일 때만(PowerShell 래퍼는 네이티브 종료 코드를 지킨다; POSIX 셸 · 셸 종류 모름은 인정하지 않는다 — `shellKind` 는 baseTools bash 결과가 셸을 거칠 때 싣는다). 통과했을 때 전역 표시 이후 편집이 있었으면(표시가 없으면 이어받은 `testBuildFailureTotal > 0` 이고 이 run() 의 편집 > 0) `testBuildFailureTotal = 0`; 그 명령의 표시 이후 편집이 있었으면 그 fingerprint 의 `toolFailureRecoveries` 를 지운다. 절대 수는 그대로. 편집 없는 통과 · 통과 없는 반복 · 꼬리만 바꾼 재실행은 종전처럼 엄격하다. 셋 중 어느 상한에 닿았는지 `error`(fatal) 이벤트로 말한다 — `Test/build failures reached the limit: the same command failed N times without passing (limit 5 retries)…` · `… N failures since the last passing run after an edit (limit 15)…` · `… N test/build failures in this phase|one run (limit 60)…` + `; stopping so the failures can be reviewed.`(ko 규칙 · `RunStopDescription` 의 `RUN_TEST_BUILD_LIMIT`). **라운드 밖**(일반 채팅 · CLI · 자동 이어 가기)에서는 `roundCounters` 가 없어 절대 60 이 run() 하나의 수다 — 자동 이어 가기의 다음 run() 은 0 부터 센다.
  - **`ranProgram`인 실패는 이름 단위 누적(`nameFailureCount`)에 쌓이지 않는다**(182회차, `test/qa64-nonzero-exit-budget.test.ts`가 지킨다). `ranProgram`은 `exitCode`가 수이고 `spawnFailed`·`timedOut`이 아닌 것 — Plan 126.1 T-01이 만든 "프로그램이 실제로 돌았다" 신호다. `bash`는 `ok: !error`로 결과를 내고 Node `execFile`은 0이 아닌 종료를 언제나 `error`로 만들므로, `grep`·`findstr`·`rg`(찾는 것 없음), `git diff --quiet`(바뀐 것 있음), `where`(없음), `fc`(다름), `ctest`처럼 **0이 아닌 값이 정상 답**인 명령이 전부 실패로 왔다. 이름 단위 상한 3은 "한 도구가 계속 오작동한다"를 잡으려던 것이라 이런 결과가 쌓일 자리가 아니다. 실측(고치기 전): 서로 다른 0-아님 명령 **4회**에 `stopReason=tool_error`, 사이에 성공을 9회 끼워도 같았다(`toolFailureCountByName`이 초기화되지 않았다).
  - **쓰기 신선도 거절(`result.softBlock === "write-freshness"`)은 경로마다 실행당 첫 번째가 어느 예산도 쓰지 않는다**(종합 QA 2026-10-17, 1.6.48 회귀 — `test/write-freshness-soft-block.test.ts`). `softBlocksByPath`(`softBlockPathKey` — `\`→`/` · 앞 `./` · 소문자)로 세어 첫 거절이면 `tool-error` 이벤트에 `softBlock: true`를 싣고, 도구 결과 메시지(거절 문구 = 다음 행동)만 남기고 곧바로 다음 반복으로 간다. 같은 경로의 두 번째부터는 표식 없이 아래 보통 실패 셈으로 흐른다(검토 MEDIUM — 파일을 계속 고치는 감시자 앞에서 거절 120 · 요청 121 이 호출 상한까지 이어졌다) — 이름 단위 · 연속(R-03) · test/build · 지문별 복구 예산, `permissionDenials`, 일반 실패 안내("다른 방법을 찾고 같은 입력을 반복하지 말라" — 거절 문구의 "retry write_file"과 어긋난다)와 `recovery` 이벤트 모두 건너뛴다. 실측: 압축 직후 서로 다른 자기 파일 넷이 차례로 막히자(파일마다 첫 시도) 넷째에서 `nameFailureCount > 3`으로 `tool_error`, 단계가 "a tool kept failing"으로 멈췄다(사이의 `read_file` 성공은 같은 이름이 아니라 되돌리지 못한다). 무한 반복은 `repeatCount` · 도구별 호출 상한 · 반복 상한이 여전히 막는다.
  - 함께 고친 것: `toolFailureCountByName`을 성공 시 `delete`한다. 바로 옆 `consecutiveToolFailures`가 처음부터 쓰던 규율인데 이 맵만 빠져 있어, 상한이 "지금 실패가 이어지는 중"이 아니라 "이 실행 누적"을 세고 있었다.
  - **건드리지 않은 셋** — 전부 "0이 아님"이 아니라 **"진전이 없다"**를 잰다: `recoveries >= 1`(같은 명령을 사이에 아무것도 없이 두 번, Plan 92) · `repeatCount > 3`(같은 입력 반복, `ok`와 무관) · `MAX_CONSECUTIVE_TOOL_FAILURES`(성공이 하나도 없이 연속 20회, Plan 129 R-03). 182회차 첫 수정에서 이 셋까지 완화했다가 세 계약 시험(`base-gates` Plan 92 F-2 · `plan126` U-01 · `plan129` R-03)이 잡아 되돌렸다.
  - `MAX_SAME_TOOL_BLOCK_REPEATS`(3) — `ok:true`인데 `{ blocked:true, reason }`을 반환하는 결과(예: `multi_agent`/`delegate_task` preflight block)는 일반 실패 감지를 우회하므로 별도로 같은 tool+reason 반복을 센다.
  - `MAX_OVERFLOW_RECOVERIES`(3) — context_overflow 강제 압축 재시도 상한.
  - `TOOL_CALL_LIMITS`(`write_file`/`edit_file`/`patch_file`=120, `bash`/`shell`/`read_file`=100, `glob`/`grep`=60, `brain_query`/`brain_read`=16, `brain_write`=20) + `MAX_TOOL_CALLS_PER_NAME_DEFAULT`(40) — fingerprint와 무관하게 **이름 단위 총 호출 수**를 캡해 미세 변형(micro-variation)으로 fingerprint 감지를 회피하는 루프를 막는다. 이 값들은 사용자 요청(180회차)으로 종전의 정확히 2배다 — 함께 `runtime.maxIterations`도 99 → 198이 됐다. 루프 반복이 99에서 끝나면 늘린 호출 한도 상당수가 실제로는 닿지 않기 때문이다(한 iteration = 모델의 한 턴 + 도구 호출 1개).
  - **표의 모든 항목이 설정으로 오버라이드된다**(1.6.16, `test/tool-call-limit-settings.test.ts`가 지킨다). `effectiveToolCallLimits`는 각 도구를 `settings.runtime.<키> ?? TOOL_CALL_LIMITS.<도구>`로 덮고, 표에 없는 도구(MCP·커스텀)의 폴백도 `settings.runtime.maxToolCallsPerRunDefault ?? MAX_TOOL_CALLS_PER_NAME_DEFAULT`로 연다. 키는 `maxBashCallsPerRun`/`maxShellCallsPerRun`/`maxWriteFileCallsPerRun`/`maxEditFileCallsPerRun`/`maxPatchFileCallsPerRun`/`maxGlobCallsPerRun`/`maxGrepCallsPerRun`/`maxBrainQueryCallsPerRun`/`maxBrainReadCallsPerRun`/`maxBrainWriteCallsPerRun`/`maxToolCallsPerRunDefault`이고, `read_file`은 기존 `maxFileReadsPerRun`을 그대로 쓴다(이름 유지 — 이미 문서·nls·패널·테스트에 걸려 있다). `??` 체인의 끝이 상수 표인 이유는 CLI 경로(`CliSettings`)가 `runtime`의 대부분 필드를 넘기지 않기 때문이다(Plan 132 기록).
  - **plan-execute 라운드(단계 `step()` 하나)에서는 위 수 일부를 run() 들이 함께 센다**(2026-10-21, 사용자 요청 — `test/plan-phase-round-counters.test.ts`). `ConversationRunRequest.roundCounters?: RoundCounters`(`MessageTypes.ts`)가 오면 `toolCallCountByName`(이름별 호출 상한) · `toolFailureCountByName`(이름별 실패 3)은 그 Map 을 그대로 쓰고, `testBuildFailureTotal`(15) · `consecutiveToolFailures`(20)는 시작 시 읽어 `finally` 에서 되쓰며, 같은 `finally` 가 `iterationsBefore += iteration` 한다. 상태 표시는 `iteration ${iterationsBefore + iteration}: …`(형식 그대로) — 같은 단계의 연장 · no-tool 재시도 · 이어 쓰기 런이 1 로 되감기지 않는다. 이름별 호출 상한 문구는 라운드면 `called N times in this phase`, 아니면 종전 `in one run`(ko 규칙 둘 다 · `RunStopDescription` 의 `RUN_TOOL_CALL_LIMIT` 갈래도 둘 다 잡는다 — 놓치면 "되풀이" 갈래로 떨어진다). `lastToolStepFailed`(BUG-103)는 이 run() 몫의 연속 실패 수 `consecutiveToolFailuresThisRun > 0`(같은 자리에서 올리고 내린다) — 이어받은 연속 실패가 새 런의 산문을 "실패 뒤 설명" 으로 오인하지 않게(검토 LOW-2: 처음의 `anyToolActivityThisRun &&` 로는 신선도 거절만 한 런에서 여전히 오인했다). 같은 `RoundCounters` 를 두 run() 이 동시에 쥐면 `run()` 이 `RUNTIME_ROUND_COUNTERS_IN_USE` 로 거절한다(모듈 `WeakSet`, `run()` 의 finally 에서 놓는다 — 검토 LOW-1). **라운드에 넣지 않은 것**(런 지역): 반복 상한 `while (iteration < maxIterations)`(총량은 `phaseIterationCeiling`) · `repeatedToolCalls`/`toolLoopRecoveries` · `lastSuccessByFingerprint`(낡은 결과 재생 위험) · 복구 예산 · `permissionDenials` · `softBlocksByPath` · provider 재시도. 값이 없으면(일반 채팅 · CLI · /goal · 하위 에이전트) 종전과 완전히 같다. 실측(조사 프로브, maxGlobCallsPerRun 5 · 단계 상한 10): 고치기 전 한 단계에서 glob 20회(5×4 런) · 표시 1..10 네 번 → 고친 뒤 glob 5 · 표시 1..10, 11..12 · 6번째 glob 에서 "in this phase" 로 멈춤.
  - `WITHIN_ITER_CHECK_EVERY`(300자)/`WITHIN_ITER_PREFIX_LEN`(120자)/`WITHIN_ITER_REPEAT_LIMIT`(5) — 단일 스트림 안에서 같은 문장이 반복되는 경우(cross-iteration R-01과 별개) 감지.
  - `MAX_STEER_ROLLBACKS`(8) — mid-run steering이 주입될 때마다 iteration 카운터를 롤백해 steering이 반복 예산을 소모하지 않게 하되, 무한정은 아님.
  - `MAX_IDLE_ABORT_RECOVERIES`(2) / `IDLE_COMPACT_MIN_CONTEXT_RATIO`(0.6) — idle timeout 복구 상한과, 2번째 복구부터 압축을 시도할지 여부를 가르는 컨텍스트 비율 기준.
  - `MAX_SESSION_EVENTS`(500) — `session.events` 링버퍼 상한(`emit()`에서 splice).
  - `MAX_PENDING_STEERS`(32).

**5) 메인 루프 구조** — 바깥쪽은 `while (iteration < maxIterations)`(한 iteration = 모델의 한 턴: 텍스트 생성 + 선택적 정확히 1개의 tool call), 그 안에 `do { ... } while (retryProviderIteration)`(같은 iteration의 provider 요청 레벨 재시도 — idle-abort/overflow/네트워크 재시도가 소비하며 iteration 카운터는 늘리지 않음), 그 안에 `for await (const event of provider.stream(...))`(실제 스트림 이벤트 처리)라는 3중 구조다.

**5-1) iteration pacing gate (Plan 132)** — outer 루프 안, **mid-run preflight 뒤이면서 `iteration N/M: preparing` emit과 `do` 블록 앞**에 고정 대기가 있다. 위치가 양쪽 다 이유가 있다. 앞: semantic compaction은 스스로 provider를 호출할 수 있어서 그 앞에서 기다리면 main 요청 사이 간격이 벌어지지 않는다. 뒤: stall/first-token 감시 타이머는 `do` 블록 안에서 만들어지므로 그 안에서 기다리면 대기가 "backend silent" 경고/abort로 오인된다.

조건은 `iteration > 1`이 **아니라** 전용 boolean `primaryIterationStarted`다 — steering rollback이 `iteration -= 1`을 하므로 두 번째 실제 primary 요청이 여전히 `iteration === 1`일 수 있다. 대기 직후 `abortSignal.aborted`를 재확인하고 `stopReason = "aborted"`를 명시한 뒤 루프를 끝낸다(`sleep`이 abort에서 reject가 아니라 resolve하므로 재확인이 필수고, 단순 `break`는 초기값 `final_answer`가 뒤의 empty-response 정규화에 걸려 `empty_response`로 오분류된다). `delayMs === 0`이면 gate 블록 전체를 건너뛰어 status emit도 `sleep` 호출도 하지 않는다.

값은 `settings.runtime.iterationDelayMs ?? DEFAULT_RUNTIME_ITERATION_DELAY_MS`로 읽고 shared 상한으로 clamp한다 — `createDefaultSettings`가 `runtime`을 병합이 아니라 **전체 치환**하므로 부분 객체를 만드는 호출부(CLI)에서는 이 필드가 `undefined`로 도착하기 때문이다. inner retry와 Smart Router 후보 전환은 이 gate를 다시 통과하지 않으므로 기존 rate-limit backoff와 이중으로 겹치지 않는다.
  - **Stall watch**: `stallWarnMs`(기본 15000)/`idleAbortMs`(`streamIdleTimeoutMs || requestTimeoutMs`)/`firstTokenAbortMs`(`firstTokenTimeoutMs` 설정값 그대로, Plan 119 F-02로 더 이상 `idleAbortMs`와 `Math.max`로 부풀려지지 않는 owner deadline)를 기준으로 `setInterval`을 돌려, 아직 첫 이벤트 전이면 first-token 창을, 이후엔 idle 창을 적용해 침묵 시간이 넘으면 `iterAbortController.abort()`. tool이 실행 중일 때는 "backend silent"가 아니라 "tool ⟨name⟩ running Ns"로 표시(활동 중임을 구분).
  - **이벤트 분기**: `text-delta`(텍스트 누적 + within-iteration 반복 감지), `tool-call-error`(malformed call — fingerprint당 정확히 1회 repair 메시지 주입 후 재발하면 `tool_error`로 즉시 종료. repair는 `hadTool`과 동격인 `toolCallErrorRepaired` 플래그를 세워 이번 iteration이 `!hadTool` 종료 조건에 걸리지 않게 함), `activity`(숨은 스트리밍 heartbeat, `attemptHadOutput`은 세우지 않음 — 순수 활동 신호만 있고 실사용 출력은 없었던 것으로 취급), `usage`(누적 `usageLedger` 기록 + `lastInputTokens` 갱신 + prompt-cache 통계), `message-stop`(`reason==="length"/"max_tokens"`면 `stopReason="incomplete"`), `tool-call`(핵심 분기, 아래 6번).
  - **outer 루프 계속/종료 판단**: `if (stopReason !== "final_answer" || (!hadTool && !toolCallErrorRepaired)) break;` — 즉 stopReason이 여전히 `final_answer`이고 **도구 호출(또는 malformed-repair)이 있었을 때만** 다음 iteration으로 진행한다. 도구 호출 없이 산문만 낸 turn은(아래 no-tool 복구를 이미 소진했다면) 여기서 루프가 끝나 "모델이 최종 답변을 냈다"로 확정된다.

**6) tool-call 처리(가장 복잡한 분기)** — `exactFingerprint = "name:stableStringify(input)"`(캐시 replay/실제 실행 키로 항상 이것 사용)와, bash 전용 `fingerprint = "bash:" + bashLoopKey(command)`(출력 가공 파이프 꼬리 — `Select-Object`, `head`, `grep` 등 — 를 벗겨내 `tsc | Select-Object -First 30`과 `-First 20`을 같은 루프 예산으로 묶음, **캐시 replay·실행 자체는 절대 이 정규화 키를 쓰지 않음**)를 구분한다. 이름 단위 총 호출 캡(`TOOL_CALL_LIMITS`)을 먼저 확인하고, `repeatCount > 3`이면 loop-recovery 경로로 빠진다: `MAX_TOOL_LOOP_RECOVERIES`(2) 소진 시 `tool_error`; 아니면 이전에 **성공**한 적 있는 fingerprint는 `lastSuccessByFingerprint` 캐시를 실제 재실행 없이 재사용(F-2, Plan 104)하고, 실패만 있었던 fingerprint는 그사이 수정됐을 수 있으므로 실제로 재실행한다. 정상 경로(반복 아님)에서 성공하면: `lastSuccessByFingerprint`에 기록, `bumpMutationRevisionIfMutating()`으로 mutation이면 `runSuccessfulMutations`/`runMutatedFiles` 갱신(work-evidence, Plan 124), `toolBlockSignature()`로 block-repeat 가드(`MAX_SAME_TOOL_BLOCK_REPEATS`=3) 확인, `isTerminalControlResult()`(`plan-phase`의 `phase_status` 상태 `already_satisfied`/`blocked`, `goal-iteration`의 `goal_progress` 결정 `continue`/`blocked`/`ready_to_verify`)면 오케스트레이션 턴을 즉시 종료, `runPurpose==="plan-decomposition"`이고 `plan_decompose` 성공이면 `decomposeOneShotDone`으로 원샷 종료(RC-04, 후속 narration이 두 번째 decompose를 만들지 못하게 함). 실패하면: `consecutiveToolFailures`(크로스툴 백스톱, 20) 증가·초과 시 종료, `classifyBashCommand`(QA v62: **`workspaceRoot`를 넘긴다** — 종전에는 넘기지 않아 예산을 가르는 lane이 실제 검증의 lane과 달라질 수 있었다)로 test/build 피드백 여부 판정 — `ranProgram(spawnFailed 아님 && timedOut 아님 && 숫자 exitCode)`이고 (`isTestBuildCommand` **또는** `workspaceChangedSinceLastFailure`(Plan 126.2 U-01, 이 fingerprint가 마지막 실패했던 시점 이후 `runSuccessfulMutations`가 늘었는가 — 읽기 전용 필러 도구로는 예산을 늘릴 수 없음))이면 test/build 피드백으로 분류해 더 큰 예산(`MAX_TEST_BUILD_FAILURE_RECOVERIES`=5, 누적 상한 `MAX_TEST_BUILD_FAILURE_TOTAL`=15)을 적용하고 이름당 실패 카운트에서는 제외; 아니면 일반 실패로 `MAX_TOOL_FAILURES_PER_NAME`(3)에 카운트. `recoverableInRun`(`tool_error`/`awaiting_permission`만, `awaiting_input`은 즉시 종료)이고 예산이 남아 있으면 복구 힌트를 주입하고 계속하되, 소진되면 그 시점의 `classifiedStop`을 `stopReason`으로 확정한다.

**7) provider 예외(catch) 처리** — `stalledAborted`(stall watch가 abort시킨 경우)이면 idle-abort 복구: `MAX_IDLE_ABORT_RECOVERIES`(2) 소진 시 그대로 throw(바깥 catch가 `provider_error`로 처리); 1번째 복구는 프롬프트를 **그대로** 재전송(서버 prompt-cache prefix 보존, Plan 113 F-2); 2번째부터는 컨텍스트가 `resolvedCompactionWindow * IDLE_COMPACT_MIN_CONTEXT_RATIO`(0.6) 이상일 때만 강제 압축 후 재시도. `context_overflow`이면: 에러 메시지에서 `parseContextOverflowLimit()`으로 명확한 숫자 한도를 뽑아 `contextWindowRegistry.observe()`로 학습(fire-and-forget), `MAX_OVERFLOW_RECOVERIES`(3) 안에서 강제 압축→재시도, 소진되거나 압축이 실제로 페이로드를 줄이지 못하면 `session.lastFailureKind = "context_overflow"`로 마킹 후 throw(다음 run이 시작 시 강제 압축하도록, §2). 그 외 실패는 `RetryPolicy.decide()`에 위임 — 재시도 가능하면 backoff(장기 rate-limit 대기는 `RateLimitWaitStore`/`NotificationStore`에 자동 기록), 아니면 그대로 throw. **F-01 최종 방어**(Plan 119): `stalledAborted === true`인데 `stopReason`이 여전히 `"final_answer"`로 for-await 루프를 빠져나왔다면(= provider가 abort를 관측하지 못하고 스트림을 그냥 정상 종료한 경우) synthetic `Error`를 throw해 강제로 idle-abort 복구 경로에 편입시킨다 — 그렇지 않으면 이 stall이 완료된 턴(빈 응답이거나 no-tool)으로 조용히 읽혔을 것이다.

**8) `stopReason` 값의 의미** (`RuntimeStopReason`, `MessageTypes.ts`에 선언):
  - `final_answer` — 정상 완료(도구 호출 있었거나, no-tool 복구까지 거친 뒤 산문 답변으로 확정).
  - `awaiting_permission` — 권한/승인/Plan First 승인 등 **사람 게이트** 대기, 인런 복구 예산 소진 후 확정.
  - `max_iterations` — `iteration >= maxIterations` 도달(steer rollback 예산 소진까지 포함해 방어적으로 재확인).
  - `provider_error` — provider 스트림이 idle-abort/overflow가 아닌 사유로 실패하고 재시도 불가로 판정된 경우, 또는 바깥 catch에서 잡힌 그 외 모든 예외.
  - `tool_error` — 도구 루프/실패 예산 소진, malformed call 재발, response-text loop, block-repeat, 크로스툴 연속 실패, name-level 호출 캡 초과 등 이 파일의 거의 모든 하드 종료 경로.
  - `awaiting_input` — "user input required" 계열(다만 noninteractive 모드에서는 만족 불가능하므로 `tool_error`로 대체).
  - `aborted` — `request.abortSignal`에 의한 사용자/호스트 중단(stall로 인한 내부 abort와는 구분).
  - `steered` — mid-run steering 텍스트가 주입되어 이번 iteration을 마감(steerRollbacks가 `MAX_STEER_ROLLBACKS` 미만이면 iteration 카운터를 롤백해 예산을 소모하지 않음).
  - `incomplete` — provider가 `length`/`max_tokens`로 응답을 잘랐음.
  - `empty_response` — `final_answer`인데 최종 텍스트가 비어 있음(단, `terminalDecomposeSuccess`/`terminalControlSuccess`일 때는 예외 — 도구 호출 자체가 결과물이므로 재분류하지 않음, Plan 124 R-03/V-06).
  - `paused` — 타입 union에는 존재하지만, **이 파일의 `run()` 안에서는 어디서도 설정되지 않는다** — 다른 상위 소비자(오케스트레이터)가 사용하는 상태로 보이며 이 그룹 담당 파일 범위 밖이다.

**9) run 종료 후 마무리** — `stopReason`이 `final_answer`/`max_iterations`/`incomplete`/`tool_error`면 남은 델타 텍스트를 `messages`에 flush한다. `aborted`/`provider_error`는 기본으로 부분 답을 남기지 않지만, 호스트가 `keepInterruptedReply`(옵션, `createRuntimeEnvironment` 가 전달 — 데스크톱 Code · Home · 계획 단계만, CLI · VS Code 는 넘기지 않음)를 주면 받은 글을 `interrupted: true` assistant 로 남긴다(종합 QA 2026-10-17, P2-6). 규칙: 글은 `capturePartialReply` 로 만들며 도구 호출 마크업부터 뒤는 버린다(`cutAtTextToolCallMarkup`, 코드 펜스 · 인라인 백틱 안의 표식은 건너뜀). 기록 끝이 도구 호출 없는 assistant 면 그것은 이 실행이 멈추기 전에 넣은 부분 답(유휴 회복 · 오류 갈래 · 강제-도구 재시도)이므로 **새 assistant 를 넣지 않고 이어 붙여** 표시한다(4차 검토 M-2 — `assistant, assistant` 저장은 역할 교대를 강제하는 서버가 거절하고, 다시 열면 말풍선이 둘로 나뉘었다). 끝이 도구 호출 · 도구 결과 · 질문이면 뒤에 새로 넣는다. `finalAssistantText` 는 건드리지 않는다(정지 훅 · 요약이 멈춘 답을 완료된 답처럼 다루지 않게). `awaiting_permission` · `awaiting_input` · `empty_response` 는 남길 부분 답이 없어 대상이 아니다. `session`이 있으면 `session.messages`를 로컬 `messages`로 **전량 교체**하되 `isHookContextMessage()`인 항목은 제외(§3에서 주입한 훅 블록은 매 턴 재생성되므로 영구 저장에서 빠짐, F-2 Plan 105). `hookExecutor.runStop()`을 호출해 `continuationHints`/`continuation`(여러 후보 중 `kind==="empty_response"`를 우선, 없으면 첫 번째)을 얻는다. 이어서 `RuntimeAttemptDiagnostic`을 조립하는데, `failureKind` 판정 우선순위는 `aborted` → `empty`(stopReason이 empty_response) → `timeout`(런타임 자체 stall watch가 발동했으면 provider 에러 문구와 무관하게 timeout으로 간주) → 분류된 `timeout`/`network`/`context_overflow` → 그 외 분류된 실패는 `provider` → `no-tool`(Plan 127 D-03: `noToolRecoveryAttempts > 0`이고 최종 텍스트는 있는데 `!anyToolActivityThisRun`이거나 `endedNoToolAfterRecovery`인 경우 — 재촉해도 계속 산문으로 끝난 run을 "정상 완료"와 구분) 순이다. `routerCandidates`는 provider가 `isRouterFailoverSource`이면 `consumeRouterFailovers()`로 그 값을 **소비**해 담는다(소비하는 순간 소스 카운터가 리셋). 최종 `RuntimeSummary`는 `usageLedger`가 비어있지 않으면 그 누적 합계를(Plan 121 §3.2 RC-22, 마지막 iteration 값이 아니라 run 전체 총합), `lastInputTokens`는 반대로 마지막 iteration의 스냅샷을(phase-boundary telemetry용 프록시), `successfulMutationCount`/`mutatedFiles`/`failureAfterWork`(mutation은 있었는데 결국 실패로 끝난 run — blind 재시도 금지 신호)를 함께 반환한다.

---

### `src/engine/runtime/RuntimeController.ts`

**역할**: 호스트(VSIX/CLI)가 사용자 입력(TTY 라인, JSON 컨트롤 파일, 프로그램적 호출)을 `PromptQueue` 항목이나 mid-run steering으로 변환하고, run 레벨 `AbortController`의 단일 소유권을 관리하는 상위 조정자.

**주요 export**:
- `interface RuntimeControllerOptions` — `interruptMode?`/`queueControlFile?`/`queueControlInbox?`/`outputFormat?`("tty"|"json")/`onQueueEvent?`/`onTtyLineSetup?`(TTY를 `StdinArbiter`가 소유할 때 라인 핸들러를 위임받기 위한 훅).
- `type RuntimeQueueEvent` — `{ type:"queue"; action; item; size }` 형태의 판별 유니언(added/removed/drained/cleared/injected/abort-redirect/cancelled-all).
- `class RuntimeBusyError extends Error` — `code = "runtime-busy"`. Plan 122 RC-04: `startRun()`이 이미 활성 run이 있을 때 이전 `AbortController`를 덮어쓰는 대신 이 타입을 throw해, 재진입 버그가 실행 중 run의 Stop 제어권을 조용히 잃지 않게 한다.
- `class RuntimeController`
  - `readonly queue = new PromptQueue()`, `currentRunId?`.
  - `constructor(options)` — 큐의 4개 이벤트(added/removed/drained/cleared)를 `options.onQueueEvent`로 중계.
  - `startRun(onSteer?): AbortSignal` — `activeAbort`가 이미 있으면 `RuntimeBusyError` throw; 아니면 새 컨트롤러 생성.
  - `finishRun(): void` — `activeAbort`/`activeSteer`/`currentRunId` 초기화. 정상 호출부는 전부 `finally`에서 이와 짝을 이룬다.
  - `abort(): void`, `isRunning(): boolean`.
  - `enqueue`/`submit(text, mode, model?)` — `submit()`은 3가지 모드를 처리: `"inject"`이고 `activeSteer`가 있으면 큐를 거치지 않고 직접 steer 콜백 호출; `"abort-redirect"`이고 활성 run이 있으면 큐 맨 앞에 넣고 현재 run을 abort; 그 외(`"queue"`)는 일반 enqueue.
  - `cancelQueue(): number`, `startInputs()`/`stopInputs()`(outputFormat이 "json"이면 컨트롤 파일 폴링, 아니면 TTY 리더), `controlFilePath()`/`controlInboxPath()`.
  - `private drainControlFile()`/`drainControlInbox()` — 외부 writer와의 read/truncate 경쟁을 피하려고 **rename 후 read** 패턴 사용(파일을 `.{id}.json`으로 원자적 이동 후 읽음); 손상된 JSON은 버리지 않고 `.{id}.json` 백업으로 보존.
  - `private handleLine(line)` — `/cancel-queue`, `/q `, `/i `, `/r ` 접두사를 파싱, 그 외는 기본 모드로 제출.

**로직 설명**: `RuntimeController`는 `ConversationRuntime`을 직접 알지 못하며, 오직 "누가 지금 run을 실행 중인가"와 "다음/현재 프롬프트를 어떻게 전달할까"만 관리한다. `startRun`/`finishRun` 쌍은 반드시 `finally`로 짝지어 호출된다는 계약을 전제로, `RuntimeBusyError`는 그 계약이 깨진(재진입) 경우를 안전하게 표면화하기 위한 것이다(`runChatInput` 재진입 자체는 이미 `isRunning()`으로 별도 차단되므로 정상 흐름에는 영향 없음). TTY 모드와 JSON 컨트롤 파일 모드는 상호 배타적으로 선택되며, 컨트롤 파일/인박스 드레인은 손상 입력을 삼키지 않고 항상 백업 파일로 남긴다는 점이 특징이다.

---

### `src/engine/runtime/RuntimeContinuation.ts`

**역할**: 자동 continue(이어달리기) 시 "같은 답변을 반복"하는 무진전(no-progress) 상황을 감지하고 점점 강해지는 복구 힌트를 제공하며, 호스트가 소유하는 continuation 시도 횟수 가드를 제공하는 43줄짜리 순수 로직 파일.

**주요 export**:
- `NO_PROGRESS_RECOVERY_HINTS: readonly string[]` — 2개의 점증적 힌트 문자열(1차: 다른 접근을 시도하라, 2차: 완전히 다른 경로를 취하거나 무엇이 막혔는지 밝히고 멈추라).
- `MAX_NO_PROGRESS_RECOVERIES = NO_PROGRESS_RECOVERY_HINTS.length`(2).
- `noProgressRecoveryHint(attempt: number): string` — 0-based `attempt`를 `[0, length-1]`로 clamp해 해당 힌트를 반환(마지막 힌트로 수렴).
- `acceptRuntimeContinuation(continuation, seenAttempts: Map<string, number>): boolean` — `continuation.kind`/`prompt`가 비어있지 않고, `attempt`/`maxAttempts`가 정수이며 각각 ≥1, `maxAttempts ≤ MAX_HOST_CONTINUATION_ATTEMPTS`(20), `attempt ≤ maxAttempts`를 만족해야 한다. 그리고 `seenAttempts.get(kind)`보다 `attempt`가 **커야만** 수락되고, 수락 시 `seenAttempts`를 그 값으로 갱신한다 — 오직 전진(forward progress)만 인정.

**로직 설명**: `seenAttempts` 맵은 **호스트 소유**다 — 매 재시도가 새로운 `runtime`/`runId` 인스턴스를 만들어도(즉 `ConversationRuntime`은 stateless하게 매번 새로 생성돼도) 이 맵을 호스트가 계속 들고 있으면 "attempt 번호가 후퇴하거나 같은 값이 반복되는" continuation을 계속 거부할 수 있다. 이 파일 자체는 `ConversationRuntime`이나 `RuntimeController`를 import하지 않는 순수 함수 모음으로, `RuntimeSummary.continuation`(`MessageTypes.ts`)을 소비하는 상위 호스트 루프(플랜/오토파일럿 등, 이 그룹 범위 밖)가 사용한다.

---

### `src/engine/runtime/createRuntimeEnvironment.ts`

**역할**: VSIX와 CLI가 공유하는 단일 부트스트랩 함수. provider/도구 레지스트리/훅/권한/스토어를 전부 묶어 하나의 `ConversationRuntime` 인스턴스를 생성한다.

**주요 export**:
- `interface RuntimeHostOptions` — `settings`/`secrets`/`workspaceRoot`/`session?`/`prompter?`/`trustStore?`/`autoApprove?`/`questionHandler?`/`planStore?`/`runPurpose?`(라이프사이클 도구를 그 도구를 소유한 runtime에서만 보이게 제한)/`cliPath?`(서브에이전트 워커용, VSIX에서 `argv[1]`이 cli.js가 아니므로 필요)/`lspAdapter?`(VSIX 전용 실제 VS Code LSP 어댑터, CLI는 생략해 `lsp_*` 도구가 degraded 상태로 남음)/`mutationCheckpoint?`(오케스트레이션 run용 `ExecutionJournal` 체크포인트 콜백).
- `async function createRuntimeEnvironment(options): Promise<{ runtime, provider, tools, permissions, toolExecutor, trustStore, telemetry, skillIndex, planFirstGuard }>`.

**로직 설명**: 순서대로 (1) 워크스페이스가 git 저장소면 `.connect-code/`를 루트 `.gitignore`에 강제 등록(Plan 93, **의도적으로 await하지 않는 fire-and-forget** — 매 세션 부트스트랩마다 `git rev-parse` 지연을 주는 것을 피하려고). (2) `ContextWindowRegistry`를 provider 생성 **이전**에 로드해(Plan 122 §5.9) Smart Router에 "이 후보가 이미 검증된 window를 가졌는가"를 판단하는 `knownGoodCandidate` 프레디케이트를 제공. (3) `ProviderFactory.create()`. (4) `ToolRegistry` 구성 — `registerTool` 래퍼가 `runPurpose==="plan-phase"`일 때 `plan_decompose` 등록을 건너뛴다; base tools 등록 후 skill 경로 조립(설정 경로 + claude-compat skills dir + Plan 54의 promoted generated skills); claude-compat `.claude/agents/*.md`를 `AgentCatalog`에 병합; extra tools는 `runPurpose`를 받아 `plan_decompose` 스키마를 조여줌(Plan 119 F-08); `.claude/.mcp.json`이 있으면 `effectiveSettings`에 병합(claudeCompat.loadMcp); `runPurpose==="plan-phase"`/`"plan-decomposition"`이면 `effectiveSettings.runtime.maxIterations`를 각각 `plan.phaseMaxIterations`/`plan.decomposeMaxIterations`로 캡(Plan 114 R-2, decompose turn이 도구 1회 호출만이 목적인데 일반 8-iteration 예산으로 폭주하는 것 방지); `effectiveContextWindow()`로 profile의 `contextTokens`에 맞춰 컨텍스트 창 자동 조정(Plan 67); MCP 브리지/플러그인/레지스트리 도구 등록 후 `assertBaseSpecsRegistered()`로 sanity check. (5) `PermissionPolicy`/`PlanFirstGuard`(구조적으로 유효한 plan 파일이면 모든 모드에서 게이트를 자동 충족 — 사람의 수동 승인 클릭을 기다리지 않음) 구성. (6) `HookExecutor`는 `hooks.enabled || secondBrain.enabled`일 때 생성(F-1 Plan 105/R-1 Plan 106 — `secondBrain.enabled`가 진짜 마스터 스위치가 되도록, 일반 `hooks.enabled`가 꺼져 있어도 Second Brain 훅은 등록돼 실행됨). (7) `ToolExecutor`, 이어서 `ConversationRuntime` 생성. 헬퍼 `parseMcpJson(filePath)`는 `.mcp.json`의 `mcpServers`/`servers` 객체를 stdio transport `McpServerConfig[]`로 변환하며 어떤 파싱 에러든 빈 배열로 삼킨다.

**Plan 167 의 추가(2026-10-23)**: `ProviderFactory.create()` 앞에 `workspaceRoot` 가 있으면 `ServerCapabilityStore`(영속 계측 캐시 `.connect-code/server-capabilities.json`)를 만들어 provider 에 `ProviderBuildContext { serverCapabilityStore }` 로 넘기고(`stream_options` 거절 기억 · F-06), `settings.contextWindow.serverProbe !== false` 일 때만 `ServerCapabilityProbe`(키 조회 `options.secrets.getApiKey(defaultSecretRef(profile))`)를 만든다 — 꺼져 있으면 탐침 요청이 0건이다. 또 `TokenCalibrationStore` 를 만들어 `load()`(실패는 삼킴)한 뒤 둘을 `ConversationRuntime` 옵션 `serverCapabilityProbe` · `tokenCalibrationStore` 로 주입한다. 작업공간이 없으면 셋 다 만들지 않는다.

**Plan 168 의 추가(2026-10-23, 컨텍스트 저장소)**: `RuntimeHostOptions` 에 `workspaceExplicit?`(호스트가 작업공간을 실제로 가졌는가 — VSIX 는 `workspaceFolders` 가 비면 `false`) · `contextStoreHost?`(`{ host: "cli"|"vsix"|"desktop", disabledByCliFlag? }`)가 생겼다. export `contextStoreHandleFor(options)` 는 `settings.contextStore.enabled` 이고 플래그로 끄지 않았을 때만 `ContextStoreHandle` 을 만든다(이때도 열기는 첫 사용까지 미룬다). 손잡이는 `ConversationRuntime` 옵션 `contextStore` 로 주입되고 반환값에도 `contextStore` 로 실린다. 분리 사본(`isolatedWriteFreshness`)에는 넘기지 않는다. `ConversationRuntime` 쪽은 "runtime started" 직후 원장 포트를 얻어(열 수 없으면 `UNAVAILABLE_LEDGER`) 상태 문구를 `status`(`updateKey: "context-store"`)로 내고 `run-start` sync, 압축 진입점 다섯에 `ledgerCompactionOptions`, run 종료에서 세션 교체 직전 `run-end` sync → `recordRunLag` → `scheduleMaintenance()`. 건너뛴 sync 는 사유마다 run 당 1회 문구와 실행 로그 `context-store`/`ledger-sync`(버전 충돌은 `warn`). `contextLedger()` 는 `PlanOrchestrator` 의 단계 경계 압축이 같은 포트를 쓰게 한다. 세부는 [07-context-store.md](07-context-store.md).

---

### `src/engine/runtime/Session.ts`

**역할**: 세션(`SessionRecord`) 저장/로드/export/이력 관리를 담당하는 `FileSessionStore`와 관련 타입 정의.

**주요 export**:
- `interface SessionSummary` — `id`/`createdAt`/`reason`/`text` + Plan 120 continuity-capsule v2 필드(`schemaVersion`/`strategy`/`beforeTokens`/`afterTokens`/`targetTokens`/`sourceMessageCount`/`retainedMessageCount`/`windowSource`/`tokenCountSource`/`tokenCountConfidence`/`capsule`) — 구 버전 요약에는 없을 수 있다.
- `interface SessionHistoryItem` — `id`/`title`/`updatedAt`/`messageCount`/`active`(이력 피커 UI용).
- `interface SessionSkillControls { careful?; freezePaths?; }`.
- `interface SessionRecord` — `id`/`createdAt`/`updatedAt`/`workspaceRoot`/`activeProfileId`/`mode`/`messages`/`events`/`summaries`/`compactedFrom?`/`currentGoalId?`/`currentPlanId?`/`currentMultiEditId?`/`lastStopReason?`/`lastFailureKind?`("context_overflow"만, 다음 run 강제 압축 트리거)/`skillControls?`/`revision?`(Plan 121 §3.1, 매 저장마다 단조 증가, CAS 비교 기준)/`activeRunLease?`(`RunLease`)/`mutationRevision?`(Plan 121 §3.6, mutating tool 성공마다 증가 — 캡슐 verification의 신선도 판정 기준).
- `interface SessionCompactDeps` — `compact()`가 필요로 하는 provider/설정 의존성(스토어 자체엔 provider 접근권이 없음).
- `function createSessionRecord(workspaceRoot, activeProfileId, mode): SessionRecord`.
- `class FileSessionStore`
  - `constructor(filePath = defaultSessionPath())` — 경로 구분자나 `.json` 확장자가 없는 값은 "selector"(세션 id/basename)로 취급해 지연 해석.
  - `get path`/`async resolvePath()` — `path` getter는 selector 미해석 시 `defaultSessionPath()`를 반환하므로, `loadOrCreate` 전에 실제 파일 경로가 필요한 호출부(예: run lease 획득)는 반드시 `resolvePath()`를 써야 한다.
  - `async loadOrCreate(workspaceRoot, activeProfileId, mode)` — workspace+profile+mode가 모두 일치하면 그대로 사용; workspace+profile만 일치하면 mode를 그 자리에서 바꾸고 저장(대화 보존); 불일치하면 기존 파일을 `.backup.<ts>`로 아카이브 후 새 세션 생성; JSON 파싱 실패는 `.corrupted.<ts>`로 아카이브. 아카이브(`archiveCorruptedActive(raw)`)는 원본을 그대로 둔 채, 파일이 **끝이 열린 채 잘린** 경우 `salvageTruncatedSession` 으로 루트 · 최상위 배열 원소가 닫힌 자리까지 읽어 마지막 완결 턴(도구 호출 없는 assistant)까지의 메시지를 `<id>.json` 으로 목록에 올린다(`keepSalvaged` — 같은 id 의 더 온전한 사본이 있으면 덮지 않음). 알림 `SessionRecoveryNotice` 에 `sessionId` · `salvagedMessages` 를 싣는다. 원본 이름 바꾸기가 실패했으면 `archivedPath` 는 살린 사본이므로 `originalArchiveFailed: true` 로 표시한다(화면이 "원본을 보관했다" 고 말하지 않게). 앞의 UTF-8 BOM 은 떼고 판정하며, BOM 만 붙은 온전한 대화는 자르지 않고 통째로 목록에 올린다(`withSalvageDefaults`, 독립 검토 review18-ui). 활성 자리는 종전처럼 새 대화(QA 2026-10-22, V-BUG-010). `archiveAndStartNew` · `preserveActiveBeforeReplacing` 도 같은 경로를 탄다.
  - `load()`/`list()`/`archiveActive()`(Plan 96, 활성 세션을 `<id>.json`으로 보존, user turn 없거나 이미 타깃이면 스킵)/`loadById(id)`/`history(activeId?)`(id로 dedup, active 사본 우선, 최신순)/`removeArchive(id)`(latest.json은 절대 삭제 안 함).
  - `async save(session)` — 파일 락 안에서 `nextRevision()`으로 `revision`을 현재 디스크 값 이상으로 전진(Plan 121 §3.1 invariant 16). 내용 자체는 여전히 호출자가 이김(last-writer-wins) — CAS 거부가 아니라 카운터 정합성 확보용.
  - `acquireRunLease`/`renewRunLease`/`releaseRunLease` — `SessionMutationCoordinator`로 위임하는 얇은 델리게이트.
  - `clear(...)`.
  - `async compact(session, deps)` — Plan 120 §10.2. 수동 `/compact`가 자동 경로와 **동일한** 압축기를 강제(forceCompact) 호출. 압축이 실제로 일어난 경우 `commitSessionPatch()`로 CAS 커밋 시도: 충돌하면 디스크 최신 상태를 `session`에 `Object.assign`하고 `outcome:"conflict"`(계산된 candidate를 조용히 버리지 않고 재실행을 안내); 성공하면 `commit.record`에서 **오직 `revision`/`updatedAt`만** 채택(전체를 `Object.assign`하지 않음 — 디스크 읽기 시점 이후 메모리에서만 바뀐 필드, 예컨대 `mutationRevision`이 되레 되돌아가는 것을 막기 위한 Plan 121 수정).
  - `exportMarkdown(session)`.
  - `private resolveSelector(required=true)`.
- 모듈 함수: `listSessionsInDir`, `hasUserMessage`, `isDisplayMessage`, `countDisplayMessages`, `sessionTitle`(첫 user 메시지, 60자 트림+"…"), `defaultSessionPath(workspaceRoot?)`(작업공간을 알면 **작업공간마다** `~/.connect-code/sessions/latest-<key>.json` — QA1029 K; 모르면 종전대로 홈 `latest.json`, 없으면 cwd-local fallback), `workspaceSessionPath(workspaceRoot)`(export — 호스트가 같은 파일을 가리키게), `workspaceSessionKey`(정규화 경로 sha256 앞 16자; 끝 구분자 무시, Windows 대소문자 무시 — 1.8.0 S1 부터 `WorkspaceDataPaths.workspaceKey` 에 위임, 알고리즘 · 결과 동일), `legacyLeaseIsLive`. 인스턴스 메서드 `adoptLegacyActive()`는 `resolvePath`/`loadOrCreate`/`load` 첫머리에서 예전 단일 `latest.json`이 **이 작업공간의 대화이고** 그 lease가 살아 있지 않으면 저장 잠금 안에서 `latest-<key>.json`으로 이름을 바꾼다(복사 아님). 다른 작업공간의 것이면 그대로 둔다(같은 폴더라 목록·이력·loadById에 그대로 보인다). 옮기는 동안 옛 파일의 lease 사이드카를 옮기기 전용 digest로 잡고(`acquireSidecarLease` — 살아 있으면 busy라 이번에는 그 파일을 그대로 쓴다) 끝나면 놓아 지운다 — 늦게 돌아온 옛 주인은 renew-false를 받는다(독립 검토 MEDIUM 2). `loadOrCreate`의 같은 작업공간 판정도 같은 키로 한다(드라이브 대소문자 차이로 승격되지 않게, MEDIUM 1). `deleteById`/`removeArchive`는 살아 있는 lease 사이드카를 지우지 않는다(`leaseIsLive`), `isSessionSelector(value)`.

**로직 설명**: 세션 파일은 "현재 활성 세션 = `latest.json`"과 "이력용 아카이브 = `<id>.json`" 두 종류로 나뉘고, `FileSessionStore`가 selector(짧은 id 문자열)를 받으면 실제 경로를 지연 해석하는 이유는 "+ 새 채팅" 같은 UI 동작에서 아직 어떤 파일을 볼지 모른 채 스토어가 먼저 생성될 수 있기 때문이다. `save()`의 revision 전진과 `compact()`의 CAS 커밋은 `SessionMutationCoordinator`(다음 항목)와 짝을 이루는 한 쌍의 메커니즘이며, `compact()`가 conflict를 보고하는 유일한 경로다(그 외 `save()`는 항상 성공). **(9회차 R9-1)** 이 디렉터리에는 세션 파일만 있는 것이 아니다 — foreground run lease가 `<session>.run-lease.json`으로 바로 옆에 살고, primary 락을 못 쓸 때의 fallback lease는 `<digest>.run-lease.json`으로 `.connect-code/sessions/`에 떨어진다(`RunLeaseSidecar.ts`). 이 파일들은 JSON으로 정상 파싱되므로 `JSON.parse`를 감싼 `try/catch`("Ignore invalid session files")가 걸러 주지 못했고, `updatedAt`이 없는 채 정렬(`b.updatedAt.localeCompare`)에 들어가 `TypeError`로 터졌다 — 실측(2026-08-23) 이 저장소의 `*.json` 191개 중 190개가 lease였고, `sessions list`·`/session list`·`loadById`·`deleteById`·selector 해석이 전부 죽어 있었다. `listSessionsInDir`가 이제 `asSessionSummary(value, file)`로 **모양**(`id`·`updatedAt` 둘 다 string)을 확인하고 아니면 건너뛴다. 이름(`.run-lease.json`)이 아니라 모양으로 거르는 이유는 다음 sidecar가 생겨도 같은 방식으로 다시 터지지 않게 하기 위함이다. `FileSessionStore.list()`는 같은 코드를 복사해 갖고 있었으므로 이 함수에 위임하도록 바꿨고(동작 동일), `history()`도 기존 `!record.id` 가드를 같은 술어로 맞췄다(정렬이 실제로 읽는 필드까지 포함).

---

### `src/engine/runtime/MessageTypes.ts`

**역할**: 런타임 요청/이벤트/요약의 모든 타입 계약을 정의하는 155줄짜리 순수 타입 파일(런타임 로직 없음).

**주요 export**:
- `type RuntimeStopReason` — `"final_answer" | "awaiting_permission" | "max_iterations" | "provider_error" | "tool_error" | "awaiting_input" | "aborted" | "steered" | "incomplete" | "empty_response" | "paused" | "context_budget_exceeded"`(12종 — 마지막은 Plan 167 F-03 의 송신 전 게이트 차단이며 throw 가 아니라 종료 사유다, 의미는 위 `ConversationRuntime.ts` §8 참고).
- `interface RuntimeUsage { inputTokens?; outputTokens?; cacheReadTokens?; cacheWriteTokens?; }`.
- `interface RuntimeContinuation { kind; prompt; attempt; maxAttempts; }`.
- `interface RuntimeAttemptDiagnostic` — `providerId`/`effectiveModel?`/`providerAttempts`/`firstProviderEventSeen`/`terminalMarkerSeen`/`deadlineStage?`("connect"|"first-token"|"mid-stream"|"wall")/`effectiveDeadlineMs?`/`failureKind?`("timeout"|"network"|"provider"|"aborted"|"empty"|"no-tool"|"context_overflow"|"context_budget_exceeded")/`toolProtocolRepairs?`/`routerCandidates?` — Plan 119 F-03, 침묵/빈/실패 턴의 원인을 호스트에 노출하기 위한 진단 구조.
- `interface RuntimeSummary` — `runId`/`stopReason`/`success`/`text`/`iterations?`/`usage?`/`compactionUsage?`(Plan 120, 압축 자체의 토큰 비용은 본 생성 usage와 별도 집계)/`lastInputTokens?`(Plan 121 §3.9, 누적이 아니라 마지막 iteration 스냅샷)/`continuationHints?`/`continuation?`/`promptCacheStats?`/`diagnostic?`/`successfulMutationCount?`/`mutatedFiles?`/`failureAfterWork?`(Plan 124, mutation은 있었는데 실패로 끝난 run — blind 재시도 금지 신호)/`terminalToolSuccess?`(Plan 124, decompose one-shot 등 텍스트 없이도 성공인 턴).
- `type RuntimeEvent` — 매우 큰 판별 유니언. 주요 카테고리: 스트리밍(`text-delta`/`message-stop`/`usage`), 도구(`tool-call`/`tool-result`/`tool-error`), 권한/질문(`permission-request`/`permission-result`/`user-question`/`user-answer`), 복구(`retry`/`error`/`recovery`/`contextWindow` — Plan 167 F-12 부터 `maxTokens` 는 압축 판단과 같은 창이고 `windowSource?`·`windowState?` 를 싣는다), 세션/진행(`session`/`status`/`progress`), 멀티에이전트/오케스트레이션(`promptDelivery`/`failure`/`taskState`/`agentStatus`/`laneEvent`/`userMessage`/`goal`/`plan`/`multi-edit`/`undo`/`workflow-update`).
- `interface ConversationRunRequest` — `prompt`/`messages?`/`sessionId?`/`abortSignal?`/`continuation?`/`model?`/`toolChoice?`(Plan 71 I-1, 이번 run의 **첫 iteration만** tool 강제, 이후는 auto로 돌아가 최종 답변이 가능하게 함).

**로직 설명**: 이 파일은 로직이 없는 계약 정의뿐이지만, `RuntimeSummary`/`RuntimeAttemptDiagnostic`의 필드 대부분이 Plan 119~124에 걸쳐 "왜 이 run이 조용히/비어있게/실패로 끝났는가"를 사후에 재구성하기 위해 점진적으로 추가됐다는 점이 특징이다(모두 additive/optional — 기존 소비자를 깨지 않음). `RuntimeEvent`는 `ConversationRuntime`뿐 아니라 Plan/Goal/MultiEdit/Undo/Workflow 등 이 그룹 밖의 오케스트레이터들도 같은 이벤트 스트림에 실어 보내는 공용 버스 역할을 한다.

---

### `src/engine/runtime/SessionMutationCoordinator.ts`

**역할**: `lockedMutateJsonWithFallback` 원자적 파일 락 위에 구현한 세션 mutation 프리미티브 — 세션 **콘텐츠**에 대한 CAS 커밋과, 세션 레코드에 내장된 `activeRunLease` 필드에 대한 CAS 둘 다 제공한다.

**주요 export**:
- `interface SessionMutationPatch { messages?; summaries?; compactedFrom?; clearFailure?; }` — 압축 커밋이 소유할 수 있는 필드만 규정.
- `type CommitPatchResult = { outcome:"committed"; record } | { outcome:"conflict"; current }`.
- `async function commitSessionPatch(filePath, expectedRevision, patch): Promise<CommitPatchResult>` — 락 안에서 최신 레코드를 다시 읽어 `revision`이 `expectedRevision`과 다르면 conflict(파일은 원래 내용 그대로 재기록, 부작용 없는 no-op); 같으면 patch 소유 필드만 적용하고 `revision + 1`.
- `async function nextRevision(filePath, fallbackRevision): Promise<number>` — 현재 디스크 값+1, 읽기 실패 시 `fallbackRevision + 1`.
- `interface RunLease { ownerDigest; expiresAt; }`, `function isLeaseActive(lease, now?): boolean`.
- `type LeaseAcquireResult = { outcome:"acquired"; lease } | { outcome:"busy"; lease }`.
- `async function acquireRunLease(filePath, ownerDigest, ttlMs)` / `renewRunLease(...)` / `releaseRunLease(...)` — 세션 레코드의 `activeRunLease` 필드에 대한 CAS(매 연산이 `revision`도 함께 bump).

**로직 설명**: 이 파일이 제공하는 lease 헬퍼는 세션 콘텐츠 CAS와 **같은 revision 카운터**를 공유한다는 점이 문제였다 — 자세한 설명은 아래 `RunAdmissionCoordinator.ts` 항목 참고. `commitSessionPatch`는 `expectedRevision`이 어긋나면 무조건 "패배"로 처리하고 현재 디스크 레코드를 그대로 되돌려주므로, 호출자(`Session.compact()`)는 이미 계산된 압축 결과를 버리고 다시 시도하라고 안내할 수 있다.

---

### `src/engine/runtime/RunLeaseSidecar.ts`

**역할**: foreground run lease를 세션 콘텐츠 파일이 아니라 완전히 별도의 사이드카 파일(`<session>.run-lease.json`)에 두는 CAS 프리미티브(Plan 122 §5.2, RC-14).

**주요 export**:
- `interface SidecarLease extends RunLease { heartbeatAt: string; }`.
- `function sidecarLeasePath(sessionFilePath): string` — `${sessionFilePath}.run-lease.json`.
- `function fallbackSidecarPath(sidecarPath): string` — 1차 락이 쓰기 불가할 때의 fallback 경로를 `sha256(sidecarPath)` 앞 16자로 키잉(Plan 123 F-08 — 고정 파일명이었을 때 서로 다른 세션의 fallback lease가 하나로 합쳐져 false busy/소유권 경합이 났던 버그 수정).
- `async function acquireSidecarLease(sidecarPath, ownerDigest, ttlMs): Promise<LeaseAcquireResult>` / `renewSidecarLease(...): Promise<boolean>` / `releaseSidecarLease(...): Promise<void>`.

**로직 설명**: `readSidecar()`는 관대하게 읽는다 — 파일이 없거나 손상됐으면 "lease 없음"으로 취급해 첫 획득이 깨끗이 성공한다. 만료된 lease는 자유롭게 회수 가능(crash recovery, TTL 기반). `renewSidecarLease`는 **만료됐어도 아직 자기 digest면 갱신한다**(QA1029 CLI-BUG-012) — 다른 호스트는 만료를 보면 같은 잠금 아래에서 자기 digest를 써서 가져가므로, digest가 그대로라는 것은 아무도 그 사이에 이 세션을 몰지 않았다는 증거다. false는 digest가 다르거나 파일이 없을 때(가져갔다가 놓음)뿐이다. 권한 오류로 fallback 경로에 갔는데 거기 lease가 없으면 false가 아니라 오류로 던져 `renew-errors`(연속 2회) 판정을 받게 한다. 파일이 없을 때는 내부 표식(`LEASE_GONE`)으로 쓰기 없이 잠금을 빠져나와 false를 돌려준다(예전에는 `undefined`를 쓰려다 TypeError → `renew-errors`로 둔갑). 이 파일의 존재 이유는 정확히 하나다: `SessionMutationCoordinator`의 lease 헬퍼처럼 세션 콘텐츠의 `revision`을 갱신에 얽어매면, 순수한 heartbeat(단순 생존 신호)가 동시 진행 중인 `commitSessionPatch`의 CAS를 무효화할 수 있다 — 이 사이드카는 owner/expiry/heartbeat를 완전히 별도 파일·별도 락에 두어 그 간섭을 원천 차단한다.

---

### `src/engine/runtime/RunAdmissionCoordinator.ts`

**역할**: VSIX/CLI가 공유하는 foreground-run admission 게이트. 세션의 사이드카 lease를 획득하고 백그라운드 heartbeat로 갱신하며, lease 상실을 호스트에 통지한다(Plan 122 §5.2 RC-03).

**주요 export**:
- `type RunAdmissionOutcome = "acquired" | "busy"`.
- `type LeaseLostReason = "renew-false" | "renew-errors"`.
- `class LeaseLostError extends Error { readonly reason: LeaseLostReason; }`.
- `class RunAdmissionCoordinator`
  - `constructor(sessionFilePath, hostInstanceId, driveId, ttlMs=30000, heartbeatMs=10000, onLeaseLost?, maxConsecutiveRenewErrors=2)` — `ownerDigest = sha256(hostInstanceId:driveId)`(raw pid/path는 저장 안 함).
  - `async acquire(): Promise<RunAdmissionOutcome>` — 성공 시 heartbeat 인터벌 시작.
  - `get isLeaseLost(): boolean`.
  - `async release(): Promise<void>` — heartbeat 정지 + (이미 lease-lost가 아니면) lease 해제. 여러 번 호출해도 안전.
  - `private startHeartbeat()`/`declareLeaseLost(reason, message)`. `renew-false` 문구는 할 일(다른 실행을 끝내고 재개)을 말한다.
- `function leaseLostFromSignal(signal): LeaseLostError | undefined` — 호스트가 `RuntimeController.abort(leaseLostError)`로 사유를 실어 보낸 중단인지 판정(QA1029). plan-execute가 이것으로 `user_cancelled` 대신 `lease_lost`를 적는다.
- `function leaseLostPauseMessage("Plan" | "Phase", error): string` — `… paused: this run lost its session run lease (lease_lost, <reason>) — you did not cancel it. <message>.`

**로직 설명 — 세 모듈(`SessionMutationCoordinator`/`RunLeaseSidecar`/`RunAdmissionCoordinator`)의 관계**: `SessionMutationCoordinator`는 세션 **콘텐츠**(messages/summaries/…)에 대한 CAS(`commitSessionPatch`)와, 세션 레코드에 내장된 `activeRunLease` 필드에 대한 CAS(`acquireRunLease` 등)를 함께 제공하는데, 이 둘이 **같은 `revision` 카운터**를 공유한다는 점이 실질적 문제였다 — 단순 heartbeat(renew)조차 revision을 올려버려서, 동시에 진행 중인 semantic-compaction의 `commitSessionPatch`가 기대하는 `expectedRevision`을 무효화할 수 있었다. `RunLeaseSidecar`는 바로 이 문제를 풀기 위해 "실행 중(foreground run) lease"를 세션 파일이 아니라 완전히 별도의 사이드카 파일(`<session>.run-lease.json`, 자체 락)로 옮긴다 — 모양은 같은 CAS(owner/expiry)이지만, 여기서 갱신해도 세션 콘텐츠의 revision은 전혀 건드리지 않는다. `RunAdmissionCoordinator`는 이 사이드카 lease를 실제로 운용하는 상위 조정자다: 호스트가 foreground run을 시작할 때 `acquire()`로 사이드카 lease를 잡고, 이후 heartbeat 인터벌(기본 10초, TTL 30초 — 한 번의 renew 누락이 살아있는 lease를 잃지 않도록 TTL이 heartbeat 주기를 넉넉히 상회)로 tool 실행·권한/질문 대기·verifier 실행 내내 자동 갱신한다. owner는 `sha256(hostInstanceId:driveId)`라서 같은 세션에 다른 host 프로세스(두 번째 CLI, 또는 CLI+VSIX)가 붙으면 다른 owner가 되어 `busy`를 받는다. renew가 명시적으로 `false`를 반환하면(다른 owner로 재할당됐거나 만료 — 확실한 상실) 즉시, 연속 예외가 나면(디스크 I/O 실패 등, 우리가 여전히 lease를 쥐고 있는지 증명할 수 없음) `maxConsecutiveRenewErrors`(2)회째에 `onLeaseLost`를 **정확히 1회만** 호출하고 heartbeat를 스스로 멈춘다(`stopped` 플래그로, `release()` 이후 뒤늦게 도착한 renew 결과가 다음 drive를 잘못 abort하지 않도록 가드). 요약하면: `SessionMutationCoordinator`=세션 콘텐츠 CAS(진짜 데이터), `RunLeaseSidecar`=실행 소유권 lease의 순수 저장소(별도 파일이라 콘텐츠 CAS와 절대 간섭하지 않음), `RunAdmissionCoordinator`=그 lease를 실제 runtime 생명주기(heartbeat·소유권 상실 감지·release)에 연결하는 상위 조정자 — 3단 계층 구조다.

---

### `src/engine/runtime/PromptQueue.ts`

**역할**: 사용자 입력을 담는 순수 인메모리 FIFO(+선두 삽입) 큐. 이벤트 리스너로 added/removed/drained/cleared를 통지한다.

**주요 export**:
- `type QueuedPromptMode = "queue" | "inject" | "abort-redirect"`.
- `interface QueuedPrompt { id; text; enqueuedAt; mode; model?; skipKeywordGate?; }`.
- `class PromptQueue`
  - `enqueue(text, mode="queue", model?, skipKeywordGate=false): QueuedPrompt` / `enqueueFront(...)`(선두 삽입, abort-redirect용).
  - `cancel(id): boolean` / `clear(): number` / `list(): QueuedPrompt[]` / `drainNext(): QueuedPrompt | undefined`.
  - `on(event, fn)` — 리스너 등록. 내부 `emit()`은 리스너 예외를 잡아 stderr에만 기록(다른 리스너를 막지 않음).
  - `private enforceCap()` — `MAX_QUEUE_SIZE`(1000, A-L01) 초과 시 가장 오래된 항목을 드롭하며 "removed" 이벤트 발행.

**로직 설명**: 외부에서 컨트롤 파일을 무제한으로 폴링해 큐를 채워도 `enforceCap()`이 상한을 강제한다는 점이 유일한 안전장치이며, 나머지는 평범한 배열 기반 큐다. `id`는 `queued-<ts>-<seq>-<uuid8>` 형태로 충돌 없이 생성된다.

---

### `src/engine/runtime/QueuedPromptContext.ts`

**역할**: 큐에 쌓인 여러 프롬프트를 하나의 배치로 묶어 한 번의 run에 전달하기 위한 51줄짜리 헬퍼.

**주요 export**:
- `interface DrainedPromptBatch { items; text; model?; skipKeywordGate; }` — `skipKeywordGate`는 배치 내 **모든** 항목이 시스템 생성 continuation일 때만 true(Plan 102 F-3, 슬래시 `kind:"run"` 재enqueue처럼 사람이 타이핑하지 않은 것만 Plan 101의 미등록 워크플로 키워드 검사를 건너뜀).
- `function drainQueuedPromptBatch(queue: PromptQueue): DrainedPromptBatch | undefined` — 첫 항목을 드레인한 뒤, `canBatchQueuedPrompt()`가 참인 동안(둘 다 `mode==="queue"`, 둘 다 슬래시 커맨드가 아님, 같은 `model`) 계속 드레인해 묶는다.
- `function formatQueuedPromptBatch(items): string` — 항목이 2개 이상이면 "여러 지시를 순서대로 적용하고 충돌 시 나중 것을 우선하라"는 안내 + 번호 매긴 목록으로 합성.

**로직 설명**: `canBatchQueuedPrompt`는 `"inject"`/`"abort-redirect"` 모드나 슬래시 커맨드(`/`로 시작)는 절대 배치하지 않는다 — 이 둘은 즉시성/명령 성격이 강해 다른 큐 항목과 뒤섞이면 안 되기 때문이다. `RuntimeController.queue`가 이 함수의 소비 대상이다.

---

### `src/engine/runtime/AppliedSkillContext.ts`

**역할** (GUI_Plan 51 §4.3.3): 사용자가 이 런에 고른 스킬을, 모델이 읽는 자리에 놓는 한 벌. `HookContextMarker.ts`와 같은 성질의 **transient 컨텍스트**다 — 매 런 다시 만들고, 저장하지 않는다.

**주요 export**:
- `APPLIED_SKILL_MARKER = "__connect_applied_skill__"`
- `isAppliedSkillContextMessage(message)` — `role === "system"`이고 마커로 **시작**하는가. 시작 위치로 판정하므로 다른 본문에 마커 문자열이 우연히 섞여도 오탐하지 않는다.
- `buildAppliedSkillContext(skill: AppliedSkill): ChatMessage` — 마커 · `Applied skill: <JSON escape한 이름>` · 경계 문구 · `<skill_instructions>` 태그로 감싼 본문.

**로직 설명**: 이름을 `JSON.stringify`로 감싸는 이유는 그것이 사용자 파일의 frontmatter이기 때문이다. 줄바꿈이나 따옴표가 들어 있으면 그 아래 문단이 다른 지시처럼 보인다 — escape가 그것을 한 줄에 가둔다. 경계 문구("does not grant tools, change permissions, or override the host safety and evidence rules above")는 모델에 **의도를 설명**할 뿐 악성 프롬프트를 sandbox하지 않는다. 실제 차단은 workspace trust, ToolExecutor 권한, 승인 흐름, 경로·SSRF 검증이 집행한다.

`ConversationRuntime`에서 이 모듈은 세 곳에 쓰인다. (1) 런 시작 시 남아 있는 이전 컨텍스트를 떼어 내고, (2) 기존 host 계약(RUN/multi-edit/tool-use/output-language)을 모두 조립한 **뒤** `push`로 붙이며 — `MessageAdapter`가 system을 배열 순서대로 합치므로 이것이 곧 "host 규칙 뒤"라는 뜻이다 —, (3) `session.messages` 저장 시 `isHookContextMessage`와 나란히 제외한다. (3)이 선택 사항이 아닌 이유: 저장하면 칩을 끈 뒤에도 세션 재개가 스킬을 되살리고, 사용자 파일 전문이 세션 파일에 복제된다.

### `src/engine/runtime/HookContextMarker.ts`

**역할**: userPromptSubmit 훅이 주입하는 컨텍스트 블록(Second Brain 노트/notepad/README)을 식별하기 위한 마커 상수와 판별 헬퍼. 17줄.

**주요 export**:
- `const HOOK_CONTEXT_MARKER = "__connect_hook_context__"`.
- `function isHookContextMessage(message: Pick<ChatMessage, "role"|"content">): boolean` — `role==="user" && content.startsWith(HOOK_CONTEXT_MARKER)`.

**로직 설명**: Plan 108 P0-2에서 별도 모듈로 분리된 이유는 순수하게 순환 import 회피다 — `ConversationRuntime`(작업셋에서 이전 사본 제거·최신 1개만 유지, 세션 영구화에서 제외)과 `AutoCompact`(`buildUserAnchor`가 이 메시지를 건너뜀, 다른 파일이라 이 문서 범위 밖)가 동시에 이 마커를 참조해야 하는데, 만약 `ConversationRuntime`이 `AutoCompact`를 import하고 `AutoCompact`가 다시 `ConversationRuntime`을 import했다면 순환이 생겼을 것이다.

---

### `src/engine/runtime/AgentCancellationRegistry.ts`

**역할**: taskId별 `AbortController`를 보관하는 25줄짜리 범용 취소 레지스트리.

**주요 export**:
- `class AgentCancellationRegistry`
  - `create(taskId): AbortSignal` — 새 컨트롤러 생성·저장 후 signal 반환.
  - `signal(taskId): AbortSignal | undefined`.
  - `cancel(taskId, reason="cancelled"): boolean` — 컨트롤러가 있으면 abort 후 맵에서 삭제, 없으면 false.
  - `clear(taskId): void` — abort 없이 그냥 제거.

**로직 설명**: 이 파일은 싱글턴을 export하지 않는다 — `BackgroundCancellationRegistry`와 달리 호출부(`src/engine/runtime/SubagentRunner.ts`, 이 그룹 범위 밖)가 직접 인스턴스를 소유·생성한다. 하나의 taskId는 하나의 컨트롤러에만 매핑되는 단순 1:1 구조라는 점이 다음 항목(`BackgroundCancellationRegistry`의 1:다수 별칭 구조)과의 차이다.

---

### `src/engine/runtime/BackgroundCancellationRegistry.ts`

**역할**: 프로세스 전역 싱글턴으로 백그라운드 워커의 취소를 담당하는 46줄짜리 레지스트리. `background_cancel` 같은 사용자 취소 요청이 실제로 실행 중인 `SubagentRunner`를 중단시킬 수 있게 한다(단순히 영속 상태(`WorkerTaskRecord.status`)만 바꾸면, 여전히 실행 중인 워커가 완료 시 그 상태를 덮어써 버릴 수 있기 때문).

**주요 export**:
- `const backgroundCancellationRegistry: BackgroundCancellationRegistry`(싱글턴 인스턴스).
- `class BackgroundCancellationRegistry`(비공개 export, 위 인스턴스로만 사용)
  - `registerPair(workerTaskId, agentTaskId): AbortSignal` — 하나의 `AbortController`를 `WorkerTaskRecord.id`와 연결된 `ParallelAgentTask.id` **양쪽** 모두에 등록(둘 중 어느 식별자로 취소를 걸어도 동작하게).
  - `cancel(id, reason="background_cancel"): boolean` — 컨트롤러를 찾아 abort한 뒤, **같은 컨트롤러를 가리키는 모든 별칭 키**를 맵에서 제거(파트너 id로 두 번째 취소를 걸어도 "이미 취소됨"으로 읽히게, 폐기된 컨트롤러에 재발화하지 않게).
  - `clearPair(workerTaskId, agentTaskId): void`.
  - `isCancelled(id): boolean`.

**로직 설명**: `cancel()`이 값(컨트롤러 참조) 기준으로 맵을 순회해 양쪽 별칭을 함께 지우는 것이 이 파일의 핵심 트릭이다 — 단순히 `this.controllers.delete(id)`만 했다면 파트너 id는 여전히 폐기된 컨트롤러를 가리킨 채 남아, 그 id로 재취소가 들어오면 이미 abort된 컨트롤러에 다시 `abort()`를 호출하는 무해하지만 불필요한 경로가 생겼을 것이다.

---

### `src/engine/runtime/RunMutationTracker.ts`

**역할**: 하나의 AI run 동안 파일 시스템 변경 전/후 상태를 캡처해 `RunUndoManager`가 복원할 수 있게 하는 트래커.

**주요 export**:
- `interface MutationTrackerOptions { maxFileBytes; maxTotalBytes; excludeGlobs; bashScanMaxFiles; bashScanMaxMs; sharedBudget?: { capturedBytes: number }; onChange?: () => Promise<void> }` — `onChange`(2026-10-22 QA 후속, C-BUG-005)는 기록이 바뀔 때마다(`recordBefore` 가 전 상태를 담은 직후 · `recordAfter` 가 후 상태를 잰 직후 · `beginBashScan` 이 끝나 셸 명령이 돌기 직전(`hasPendingBashScan()` 이 참이 된다, review18-data 3) · `endBashScan` 이 끝난 직후(본체는 `diffBashScan`)) 기다려 부르는 알림이다 — `RunUndoManager` 가 열린 체크포인트를 디스크에 증분으로 쓴다. 실패는 삼킨다(`notifyChange`). `sharedBudget`(종합 QA 2026-10-17, M-7)은 한 체크포인트의 추적기들(실행 + 계획 단계마다)이 함께 세는 용량 예산이다. 없으면 이 추적기 혼자 센다 — 종전에는 단계마다 `maxTotalBytes` 를 통째로 가져 체크포인트 하나가 N 단계 × 상한을 담았다.
- `hasRecordedAfter(relPosix): boolean` — 이 경로의 후 상태를 실제로 쟀는가(M-6). 거짓이면 엔트리의 `after` 는 자리표시(`exists:false`)다.
- `async settlePendingAfters(laterBefore?: (relPosix) => UndoFileState | undefined): Promise<void>` — 후 상태를 재지 못한 엔트리를 채운다(종합 QA 2026-10-17, 독립 검토 r5 HIGH). 쓰기 전에 멈춘 도구는 `recordAfter` 를 부르지 않아 후 상태가 자리표시로 남고, 그것이 기록되면 다시 적용이 "실행 뒤에는 없었다" 로 읽어 실행이 지우지 않은 파일을 지웠다. `laterBefore` 가 준 상태(같은 경로를 **뒤에** 건드린 추적기의 전 상태 = 이 구간이 끝났을 때의 모양)가 있으면 그것, 없으면 지금 디스크를 `measureState` 로 잰다(존재 · 해시만 — `captureState` 와 같은 판정이되 블롭도 예산도 쓰지 않는다). **그 모양이 이 엔트리의 전 상태와 같을 때만(`sameFileState`) 후 상태로 채운다**(독립 검토 r6 H3, 7차 J-K) — 바뀐 것이 없다는 증명이라 전 상태를 그대로 쓴다. 다르면 그 차이가 이 도구의 것인지(쓰고 나서 멈췄다) 다른 무엇의 것인지(마감 전 사용자 편집 · 뒤 단계의 스캔하지 않는 명령) 가를 수 없다. 종전(6차)에는 그 차이를 실행 후로 담아, 되돌리기가 충돌 없이 사용자 편집을 덮고 1 단계 되돌리기가 2 단계 변경을 덮었다. 지금은 `{ exists: now?.exists ?? true, uncaptured: true }`(해시 없음) + 경고("Not restorable …") — 되돌리기 · 다시 적용 계획은 그 경로를 덮지도 지우지도 않고 막는다. 잴 수 없어도 같다. 한 번 채운 경로(`afterRecorded`)는 다시 재지 않는다.
- `class RunMutationTracker`
  - `retractUntrackedEffect(effect)` — 일어나지 않은 것으로 밝혀진 효과의 기록을 거둔다(같은 `kind` · `detail` 의 마지막 기록 하나와 그 카운터). 사람이 병합 카드를 거절한 경우에만 `ToolExecutor` 가 부른다.
  - `constructor(workspaceRoot, store: RunUndoStore, options)`.
  - `async recordBefore(targetPath, source)` — 경로별 **최초** before-state만 채택(같은 run 안에서 재기록 안 함).
  - `async recordAfter(targetPath)`.
  - `async beginBashScan(scanRoots?)` / `async endBashScan(command)` — bash 명령 전후 워크스페이스 스냅샷 diff(아래 로직 설명 참고).
  - `recordNonReversible(effect)` / `recordWarning(message)` / `hasChanges()` / `getEntries()` / `getWarnings()` / `getNonReversibleEffects()`.
  - `private normalizeRel`/`isExcluded`/`captureState`/`insideWorkspace`/`captureContentForBashPrescan`/`scanManifest`.
- `function matchGlob(relPosix, glob): boolean` — `*`(세그먼트 내)와 `**`(세그먼트 교차)만 지원하는 최소 glob 매처.
- `function isAbsolutePath(value): boolean` — POSIX(`/`) 또는 Windows(`C:\`/`C:/`) 절대 경로 판정.
- `function isProductLogName(rest): boolean`(export, 1.8.0 S2) — 로그 폴더 기준 상대 경로(`/`)가 제품이 쓰는 이름(`exec-*.jsonl` · `last-run.json` · `.prune-plan.json` · `notifications.log` · `.gitignore` · `evidence/*.jsonl`, `agents/<x>/` 최대 8단, `.lock` · `.tmp` 꼬리)인가. `isProductRuntimePath` 와 이주 모듈(`WorkspaceDataMigration` — `<ws>/LOG` 에서 제품 파일만 고름)이 같은 규칙을 쓰려고 export 했다. 동작 변화 없음.
- `function isGeneratedCachePath(relPosix): boolean`(export, 2026-11-08 N-1) — 잘 알려진 생성 캐시(경로 마디가 정확히 `__pycache__` · `.pytest_cache` · `.mypy_cache` · `.ruff_cache`, 또는 마지막 마디가 `*.pyc`)인가. Windows · macOS 는 대소문자 무시, 정규식 없이 마디를 한 번 훑는다. `isExcluded` 가 `isProductRuntimePath` 와 함께 설정과 무관한 바닥으로 쓰므로 bash 스캔 · 편집 도구 기록 모두 담지 않고(편집 도구 쓰기는 `getUntrackedPaths` 로 보고), `RunUndoManager` 가 옛 기록의 그 항목을 계획 · 복원에서 건너뛴다. 부작용: 되돌리기가 AI 가 만든 캐시를 지우지 않는다. `node_modules` · `dist` · `target` 은 범위 밖.
- `diffBashScan`(private, 2026-11-08 N-1) — 이미 추적 중인 경로(앞 편집 도구 · 앞 bash)가 이 명령에서 다시 바뀌면 처음 본 전 상태와 `source` 는 그대로 두고 **후 상태만** 지금 것으로 갱신한다. 종전에는 건너뛰어 후 상태가 앞 기록의 것으로 남았고, 실행 직후 `/undo` 가 AI 자신의 두 번째 쓰기를 "실행 뒤 변경" 충돌로 읽었다(1.7.7 VS Code `/plan-execute` 의 `__pycache__/*.pyc`). 갱신은 **이 명령이 시작될 때의 디스크가 마지막으로 잰 후 상태와 같을 때만** 한다(`afterRecorded` 이고 `uncaptured` 가 아니며 해시 · 존재가 일치 — 독립 검토 HIGH). 다르면(도구와 bash 사이의 사용자 편집, 후 상태를 재지 못하고 멈춘 도구) 종전대로 두어 충돌 검사 · `settlePendingAfters` 에 맡긴다. 대체되는 후 상태 블롭의 바이트는 공유 예산에서 돌려준다(같은 파일을 bash 마다 다시 써도 N × 크기가 쌓이지 않게).

**로직 설명**: 개별 도구(`write_file`/`edit_file`/`patch_file`)는 `recordBefore`/`recordAfter`로 정확한 단일 파일을 추적하지만, `bash`는 임의의 파일을 건드릴 수 있어 별도의 스캔 메커니즘이 필요하다. `beginBashScan()`은 (선택적으로 `scanRoots`로 범위를 좁혀) 워크스페이스를 훑어 각 파일의 sha256 해시 매니페스트를 만들고, 동시에 파일 내용을 **메모리에만** 보관한다(디스크 blob 쓰기는 `endBashScan`으로 지연 — Plan 109/111 L-D, 실제로 변경된 파일만 디스크 쓰기 비용을 치르게 함). 스캔이 `bashScanMaxFiles`/`bashScanMaxMs` 예산을 넘으면 `truncated:true`를 반환하고, 그 경우 이 명령은 "non-reversible"로 강등된다(Plan 109/111 L-B, undo 완전성보다 도구 응답성을 우선). `endBashScan()`은 전/후 해시가 다른 파일만 추려 그 파일의 pre-image blob을 이 시점에 실제로 기록하고 entry를 생성한다. 심볼릭 링크가 워크스페이스 밖을 가리키면(`insideWorkspace` 검사) 경고만 남기고 건너뛴다. **내용은 바이트로 담는다**(2026-10-22 QA 후속, C-BUG-001 — `captureState` · `measureState` · `scanManifest` 가 `readFile(abs)` 바이트를 읽고 해시도 바이트의 것이다. 유효한 UTF-8 파일의 해시는 종전 문자열 해시와 같다). 그래서 CP949 · 이진(NUL) 파일도 상한 안이면 담고 되돌린다(Plan/49 "size limit 안의 binary 는 Buffer blob 으로 저장한다" — 종전에는 이진 파일을 `uncaptured` 로 두었다). `maxFileBytes`/`maxTotalBytes` 예산 초과 · 읽기 실패 파일은 `uncaptured:true` + `uncapturedReason`(`"too-large"`/`"budget"`/`"unreadable"`, 마감이 채운 모름은 `"unknown-after"`)으로 표시되고, 읽을 수 있었으면 **해시도 남긴다**(C-BUG-002 — 실패한 편집처럼 전 · 후가 같은 파일을 "안 바뀜" 으로 증명해 되돌리기 대상에서 뺄 수 있다). 변경 자체는 추적되지만 내용은 복원 불가능하다.

---

### `src/engine/runtime/RunUndoManager.ts`

**역할**: run 단위 undo 체크포인트의 생명주기(연 뒤 추적 → 커밋 → 목록/조회 → undo/redo 계획·적용)를 관장하는 오케스트레이터.

**주요 export**:
- `interface RestoreFileAction { path; op:"write"|"delete"|"skip-uncaptured"|"noop"|"skip-unknown"; conflict; }` — `noop` 은 이미 목표와 같은 파일(종합 QA 2026-10-17, M-5 — 복원이 쓰고 나서 상태를 적기 전에 멈추면 다시 누를 때 반쯤 돌아간 파일이 "실행 뒤에 고친 파일" 로 읽혀 영영 막혔다). `skip-uncaptured` 는 목표 상태를 담지 못한 파일이다 — 이제 "후 상태가 `{ exists: false, uncaptured: true }`" 인 엔트리, 곧 마감 때 재 보니 전 상태와 달라 실행이 끝났을 때 이 경로가 어땠는지 증명되지 않은 경로(`settlePendingAfters`, r6 H3)도 이 길로 간다 — 쓰지도 지우지도 않고 `uncapturedTargets` 에 올라 `force` 로도 못 넘는다(경고 "Cannot undo/redo (the run's final state of this file was never recorded)"). `skip-unknown` 은 다시 적용의 목표가 기록되지 않은 **옛 기록**의 자리표시다(r5 HIGH) — `write_file` · `edit_file` 은 파일을 지우지 못하므로 있던 파일의 후 상태가 "없음" 이면 그 도구가 남긴 사실이 아니다(`redoTargetUnproven`). 경고와 함께 건너뛰고 `force` 로도 건드리지 않는다. **`UndoCheckpoint.afterSettled`(7차 J-K, r6 M1)가 `true` 인 기록에는 이 휴리스틱을 쓰지 않는다** — 출처는 그 경로를 **처음** 건드린 도구라, 같은 실행에서 `edit_file` 뒤에 `move_path` · 셸 `rm` 이 정말 지운 경로도 이 모양이 되어 다시 적용이 그 삭제를 건너뛰고 원본과 사본을 둘 다 남겼다. `commit` 이 후 상태를 모두 채운 뒤 `afterSettled = true` 를 달므로 새 기록은 빠지고, `skip-unknown` 은 이 표식이 없는 옛 기록에만 남는다. `patch_file` · `move_path` · 셸 스캔 출처의 옛 기록은 정말 지울 수 있어 가려내지 못한다(남은 위험).
- `interface RestorePlan { checkpoint; action:"undo"|"redo"; files; conflicts; uncaptured; restorable; sessionWillRestore; warnings; nonReversible; phaseId?; phaseOrderBlockers?; }` — `phaseId` 는 단계 하나만의 계획(P3-13). `phaseOrderBlockers`(M-8)는 먼저 되돌려야(되돌리기면 같은 파일을 건드린 **뒤의 적용된** 단계) 또는 먼저 다시 적용해야(다시 적용이면 같은 파일을 건드린 **앞의 되돌린** 단계) 하는 단계들이다. 비어 있지 않으면 `restorable` 은 거짓이고 `force` 로도 넘지 못한다.
- `RestoreFileAction` 의 선택 필드(2026-10-22 QA 후속, C-BUG-002): `unverifiable?: true` — 기대 상태에 해시가 없어 "실행 뒤에 안 바뀌었다" 를 증명할 수 없는 파일(목표 내용은 있다, `uncaptured` 목록에도 오른다). `reason?: string` — 복원하지 못하는(또는 `force` 없이는 하지 않는) 이유 문장(`uncapturedReasonText` — `UndoFileState.uncapturedReason`, 없으면 옛 기록의 경고 "Not restorable (…): 경로" 에서 찾는다).
- `interface UndoResult { checkpointId; action; status:"completed"|"blocked"|"failed"; filesRestored; filesDeleted; conflicts; message; untrackedEffects; sessionRestored; notRestored: Array<{ path; reason }>; }` — `sessionRestored`(C-BUG-002)는 실제로 대화를 되돌렸는가(화면의 "session restored" 는 계획이 아니라 이것을 말한다 — 종전에는 막힌 되돌리기에도 "yes" 였다). `notRestored` 는 되돌리지 못하고 남긴 파일과 이유다.
- `function isInterruptedCheckpoint(checkpoint): boolean`(export, 2026-10-22 QA 후속, C-BUG-005) — 강제 종료 · 충돌로 `commit` 이 돌지 못한 실행이다. `/undo list` 가 `[interrupted — /undo <id> restores it]` 로 표시하고 `selectTarget` 이 되돌리기 대상으로 받는다. 판정(독립 검토 review18-data 2 · 8): `status:"open"` 이 아니면 거짓 → `abandoned` 면 참(이 프로세스가 `commit` 에 실패해 끝내지 않는다) → `ownerHost` 가 이 호스트(`os.hostname()`)와 다르면 **거짓(판정 불가 = 살아 있음 — 네트워크 드라이브의 진행 중 실행을 되돌리지 않는다)** → `ownerPid` 가 우리 PID 면 `ownerInstance`(모듈을 읽을 때 만든 `randomUUID()`)가 기록돼 있고 우리 것과 다를 때만 참(같은 PID 를 받은 이전 프로세스 — 컨테이너 재시작) → 다른 PID 면 `process.kill(pid, 0)` 이 `ESRCH` 일 때만 참(`EPERM` · 판별 실패는 살아 있음). 필드가 없는 옛 `open` 기록은 PID 규칙만 쓴다. **한계**: 살아 있는 다른 PID 가 다른 프로그램의 재사용인지는 가를 수 없다 — 그 기록은 "still running" 으로 남는다.
- `const SHELL_IN_FLIGHT_WARNING`(export, review18-data 3) — 셸 명령 도중에 쓴 열린 기록의 경고 문장. `/undo list` 가 이 문장으로 "(stopped during a shell command — its file changes are not tracked)" 를 붙인다.
- `function mergeMutationTrackers(trackers)`(export) — 단계 추적기들을 실행 하나의 기록으로 합친다(경로마다 처음 본 전 상태와 마지막 후 상태). 뒤 추적기가 후 상태를 재지 못했으면(`hasRecordedAfter` 거짓) 앞의 진짜 후 상태를 남긴다(M-6). 체크포인트(`commit`)와 데스크톱 결과 카드가 같은 함수를 쓴다.
- `interface ActivePhase { phaseId; title?; tracker; requestedId? }`(export).
- `class RunUndoManager`
  - `constructor(workspaceRoot, store: RunUndoStore, settings: UndoSettings)`.
  - `get enabled(): boolean`.
  - `async startPrompt(prompt, session, mode, activeProfileId): Promise<RunMutationTracker | undefined>` — undo 비활성이면 `undefined`; 활성이면 세션 before-blob을 즉시 기록하고 새 `RunMutationTracker`를 반환(호스트가 `ToolExecutor`에 연결).
  - `get activeTracker(): RunMutationTracker | undefined`.
  - `startPhase(phaseId, title?): RunMutationTracker | undefined` — 열린 체크포인트 안에 단계 구간을 연다(종합 QA 2026-10-17, P3-13). 데스크톱 `/plan-execute` 만 부르고(CLI · VS Code 는 부르지 않음 — 종전과 같다), 단계 런타임에 이 추적기를 붙인다. 같은 단계가 바로 다시 돌면(재시도) 같은 구간을 이어 쓰고, 순서 밖 재시도(1 → 2 → 1)는 `phaseId~N` 새 구간이다(LOW — 앞 구간을 이어 쓰면 합치기 · 순서 검사가 시간을 거꾸로 읽는다). 추적기들은 `sharedBudget` 을 공유한다. `get activePhases` 가 결과 카드의 단계 요약 재료다.
  - `async settleActive(): Promise<void>` — 열린 체크포인트의 재지 못한 후 상태를 지금 채운다(r5 HIGH). `commit` 도 부르므로 따로 부를 필요는 없지만, 결과 카드를 `commit` 보다 먼저 만드는 데스크톱(`DesktopAgentRuntime`)이 카드에 자리표시("삭제됨")를 싣지 않게 부른다.
  - `async commit(session, runId?): Promise<UndoCheckpoint | undefined>` — 먼저 추적기들의 재지 못한 후 상태를 채운다(`settleTrackers` → 각 추적기의 `settlePendingAfters`, 뒤 추적기의 전 상태 또는 지금 디스크 — **그것이 우리 전 상태와 같을 때만** 채우고 다르면 `uncaptured`, 위 참고). 채운 뒤 체크포인트에 `afterSettled = true` 를 단다(`RunUndoStore.UndoCheckpoint.afterSettled?: boolean` — 이 필드가 생기기 전의 기록에는 없다). 단계 구간이 있으면 실행 전체는 `mergeMutationTrackers` 의 합이고, 바뀐 것이 없는 단계(실패한 편집 · 읽기만)는 `phases` 에 싣지 않는다. after-세션 스냅샷 캡처, 아무 변화 없으면(파일도 세션도 불변) 체크포인트를 저장하지 않고 `undefined` 반환. 새 커밋은 기존 "undone"(redo 가능) 체크포인트를 전부 "discarded"로 만든다(표준 undo/redo 스택 시맨틱).
  - **증분 기록**(2026-10-22 QA 후속, C-BUG-005): `startPrompt` · `startPhase` 가 만드는 추적기에 `onChange: () => persistOpen(id)` 를 준다. `persistOpen` 은 차례 고리(`persistChain`)에서 그 시점의 최신 모양(`openSnapshot` — 합친 엔트리, 후 상태를 아직 못 잰 경로는 `{ exists:true, uncaptured:true, uncapturedReason:"interrupted" }`, 잰 경로 중 안 바뀐 것은 뺌(단 단계가 바꾼 경로는 남김), `status:"open"`, `ownerPid` · `ownerHost` · `ownerInstance`, 셸 명령이 도는 중이면(`tracker.hasPendingBashScan()`) `untrackedEffects + 1` 과 `SHELL_IN_FLIGHT_WARNING`)을 **`store.saveOpen`** 으로 그 기록 자신의 파일(`undo/open/<id>.json`)에 쓴다 — 인덱스를 다시 쓰지 않는다(review18-data 4 — 종전 `store.save` 는 쓰기 도구마다 두 번 인덱스 전체를 다시 써서 체크포인트 999개에서 쓰기 1회 100 ms 였다. 바꾼 뒤 같은 측정 11–21 ms). 도구는 이것을 기다린 뒤 쓰므로 쓰기 도중 프로세스가 죽어도 원본이 기록돼 있다(종전: 체크포인트는 `commit` 때에만 저장돼, 죽은 실행의 쓰기는 남고 되돌릴 기록은 없었다). `commit` 은 먼저 `persistChain` 을 기다린다(늦은 증분이 커밋을 `open` 으로 덮지 않게). 커밋할 것이 없으면 증분 기록을 지운다(`dropPersistedOpen` → `RunUndoStore.remove`). 끝나지 못한 실행의 되돌리기는 **대화를 되돌리지 않는다**(`sessionWillRestore` 가 `status:"open"` 이면 거짓 — 그 턴은 세션에 저장된 적이 없고 뒤에 이어진 대화가 있을 수 있다).
  - `commit` 이 실패하면(던지면) 증분 기록을 `abandoned` 로 표시하고 다시 던진다(review18-data 8 — 종전에는 이 프로세스가 끝날 때까지 "still running" 이라 되돌릴 수 없었다). 본체는 `commitActive`.
  - `commit` 은 **바뀌지 않은 엔트리를 싣지 않는다**(2026-10-22 QA 후속, C-BUG-002 — `files` · 단계 `files` 모두 `entryChanged` 로 거른다). **단 어느 단계 구간이든 바꾼 경로(`phaseChangedPaths`)는 실행 `files` 에 남긴다**(독립 검토 review18-data 1 — 1 단계 A→B · 2 단계 B→A 면 순변화가 없어 빠졌고, 2 단계만 되돌려 B 가 된 뒤의 전체 되돌리기가 그 파일을 놓쳐 "0 restored" 로 B 를 남겼다. 전체 되돌리기 · `shapeAfterPhaseUndos` 는 실행 `files` 를 돈다). 실패한 도구(찾기 실패한 `edit_file`)도 전 · 후를 찍어 엔트리가 생기는데, 담지 못한 파일(상한 초과)이면 그것이 실행 전체의 되돌리기를 막았다. 아무 엔트리도 없고 대화도 그대로면 체크포인트를 남기지 않는다.
  - `discardActive(): void` — 호스트가 작업 전에 abort한 경우 등. 증분 기록도 거둔다(C-BUG-005, `persistChain` 에 붙여 실패는 삼킨다).
  - `list()` / `show(id)` / `clear()`.
  - `async planRestore(action, checkpointId?, sessionId?, phaseId?): Promise<RestorePlan | undefined>` — **적용하지 않고 계산만**. 각 파일 entry의 기대 상태와 현재 sha256을 비교해 conflict/uncaptured를 판정. `phaseId` 가 있으면 단계 계획(`planPhaseRestore`): 실행 전체가 적용된 상태(`committed` · `redone`)일 때만, 그 단계의 파일만, 대화는 되돌리지 않는다. 순서는 해시가 아니라 단계 표시로 강제한다(M-8 — 해시만 보면 A→B, B→C, C→B 처럼 되돌아온 파일에서 1 단계 되돌리기가 통과해 기록과 파일이 갈라졌다). 단계를 되돌린 뒤의 전체 되돌리기는 기대값을 남은 적용 단계로 다시 계산한다(`shapeAfterPhaseUndos`).
  - `async applyRestore(plan, session, force, options?: { partial?: boolean }): Promise<UndoResult>` — 실제 write/delete 수행. 내용은 `RunUndoStore.readBlobBytes` 의 **바이트**로 쓴다(C-BUG-001). **`partial`**(2026-10-22 QA 후속, C-BUG-002 — CLI/VS Code `/undo` 가 켠다, 데스크톱은 넘기지 않아 종전과 같다): 담지 못한 대상이 있어도 막지 않고 복원할 수 있는 파일은 복원하며, `skip-uncaptured` 는 언제나 · `unverifiable` 은 `force` 가 아니면 건너뛰어 `notRestored` 에 이름과 이유로 남긴다. 막는 것은 충돌(`force` 로 넘는다)과 "복원할 것이 하나도 없음"(H-01, 이름 · 이유와 함께 blocked, 체크포인트 그대로)뿐이다. **CLI · VS Code `/undo` 의 확인 단계(출시 판정 리뷰 review20-final 1)**: 계획에 `unverifiable` 파일(중단된 실행이 쓰던 도중의 파일 · 후 상태를 담지 못한 파일)이 있고 `--force` 도 `--skip-unverified` 도 없으면 `runUndoRedo` 가 **아무것도 바꾸지 않고** 둘 중 하나를 고르게 한다 — `/undo <id> --force`(원본으로 덮고 나머지도 복원) 또는 `/undo <id> --skip-unverified`(나머지만 복원, 그 뒤 체크포인트가 `undone` 이라 그 파일은 다시 되돌릴 수 없음). 종전에는 기본 `/undo` 가 그 파일을 건너뛰고 체크포인트를 `undone` 으로 바꿔, 안내한 `--force` 가 "No undoable checkpoint found" 였다. 담지 못한 파일(`skip-uncaptured`, 내용 없음)은 고를 것이 없어 그대로 건너뛴다. 데스크톱 `restoreRun` 은 `--force` 가 없어 엔진의 부분 복원(확인 불가 파일은 건너뜀)을 그대로 쓴다. **대화를 되감으면 쓰기 신선도 기억도 잊는다**(엔진 · CLI 레인 검토): `sessionRestored` 이면 `forgetWriteFreshness(session.id)` 와 `delete session.writeFreshness` — 되감긴 턴의 "읽었다" 가 오래 사는 호스트의 메모리에 남아 짧아진 메시지 수로 다시 저장되면, 되돌린 턴에서 읽기만 한 파일의 통째 덮어쓰기가 재시작 뒤에도 통과했다(데스크톱 되감기 L-3 와 같은 규칙). **현 동작(review18-data 9)**: 부분 복원도 대화는 계획대로 되돌리고(실행 전 스냅숏) 체크포인트는 `undone` 이 된다 — 그래서 대화는 실행 전인데 `notRestored` 파일은 실행 후 내용인 채로 끝난다. 결과 문장(`… The conversation was rewound to before the run, but the file(s) listed above still have the run's changes.`)과 CLI 의 `- warning:` 한 줄이 그 사실을 말한다. 대화만 남겨 두는 선택지는 두지 않았다(되돌린 체크포인트 상태와 대화가 어긋나는 또 다른 비일관이 된다). 아래는 `partial` 이 없을 때의 종전 규칙이다: `phaseOrderBlockers` 가 있으면 `force` 와 무관하게 blocked("뒤(앞) 단계부터"). `uncaptured` 대상이 있으면 `force`와 무관하게 무조건 blocked(원본 바이트가 애초에 없어 복원 불가). `noop` · `skip-unknown` 파일은 건드리지 않는다(`skip-uncaptured` 도 같다 — 마감 때 증명되지 않은 후 상태는 `force` 로도 못 넘는다). preflight 단계에서 모든 대상의 symlink 탈출 여부(realpath)를 먼저 검증하고, 하나라도 걸리면 전체를 중단. 끝난 뒤의 상태 기록은 `RunUndoStore.mutateCheckpoint` 로 **잠금 안의 최신 기록에서** 만든다(H-1) — 단계면 그 단계의 표시만, 전체면 실행 상태 + 모든 단계 표시 지움.
  - private: `selectTarget`/`isConflict`/`currentSha`/`insideWorkspace`/`resolvesInsideWorkspace`(TOCTOU 가드)/`blockedBySymlink`/`writeSessionBlob`/`restoreSession`.
- `const RESTORABLE_SESSION_FIELDS`(`messages`/`events`/`summaries`/`compactedFrom`/`currentGoalId`/`currentPlanId`/`currentMultiEditId`/`lastStopReason`/`skillControls`) — 세션의 정체성/호스트 필드(`id`/`workspaceRoot` 등)는 의도적으로 복원 대상에서 제외.

**로직 설명**: `applyRestore`는 3중 안전장치를 갖는다 — ① `uncaptured`(원본 미보존)는 `--force`로도 결코 우회 불가, ② 모든 write/delete 대상을 **먼저** preflight로 검증(경로가 심볼릭 링크로 워크스페이스를 탈출하지 않는지 `resolvesInsideWorkspace`로 확인)한 뒤에야 실제 쓰기를 시작해 "일부만 복원되고 중단"되는 상태를 막고, ③ preflight에서 모든 대상이 스킵돼(uncaptured/blob 누락) 실제로 쓸 것이 없으면 "0개 복원 완료"라는 오해의 소지가 있는 성공 대신 명시적으로 blocked를 반환한다(H-01 수정). `--force`는 오직 conflict(현재 파일이 기대 상태와 다름)만 우회할 뿐, uncaptured나 심볼릭 링크 탈출은 절대 우회하지 못한다는 구분이 이 파일의 핵심 계약이다.

---

### `src/engine/runtime/RunUndoStore.ts`

**역할**: `.connect-code/undo` 아래의 콘텐츠 주소 blob 스토어 + 체크포인트 인덱스. 동일 내용은 한 번만 저장되고(sha256 기준 dedupe), 체크포인트는 blob을 참조만 한다.

**주요 export**:
- `type UndoCheckpointStatus = "open"|"committed"|"undone"|"redone"|"discarded"`.
- `interface UndoBlobRef { sha256; bytes; encoding:"utf8"|"binary"; }` — `encoding` 은 정보용이다(2026-10-22 QA 후속, C-BUG-001): 블롭 파일은 언제나 원본 바이트 그대로이고 복원은 바이트로 한다. 옛 기록은 `"utf8"` 뿐이고 그 블롭 파일도 그 UTF-8 바이트 그대로라 새 코드가 같은 길로 읽는다(형식 호환 — 이름(sha256)도 바이트의 해시라 같다).
- `interface UndoFileState { exists; sha256?; bytes?; blob?; uncaptured?; uncapturedReason?: "too-large"|"budget"|"unreadable"|"unknown-after"|"interrupted"; }` — `uncapturedReason`(C-BUG-002)은 화면이 파일 이름과 함께 말할 이유다. 옛 기록에는 없다.
- `UndoCheckpoint.ownerPid?: number`(C-BUG-005) — 증분으로 쓴 `open` 기록을 쓴 프로세스. 커밋된 기록 · 옛 기록에는 없다.
- `interface UndoFileEntry { path; before; after; source:"write_file"|"edit_file"|"patch_file"|"bash-scan"|"agent-scope"|"session"; }`.
- `interface UndoNonReversibleEffect { kind:"bash"|"network"|"background-task"|"external"; detail; }`.
- `interface UndoCheckpoint { id; workspaceRoot; sessionId; runId?; prompt; mode; activeProfileId; status; createdAt; committedAt?; undoneAt?; redoneAt?; beforeSessionBlob?; afterSessionBlob?; files; warnings; nonReversibleEffects; }`.
- `class RunUndoStore`
  - `constructor(undoDir)`, `get directory()`.
  - `async writeBlob(content: string | Uint8Array): Promise<UndoBlobRef>` — 문자열은 그 UTF-8 바이트로, 바이트는 그대로 담는다(C-BUG-001). 이미 존재하면(sha256 기준) 쓰기 생략, temp-then-rename으로 원자적 쓰기.
  - `async readBlob(sha256): Promise<string | undefined>` — **텍스트 보기**(세션 스냅숏 · 데스크톱 비교 보기). 유효한 UTF-8 이 아니거나 NUL 이 든 블롭은 `undefined` 다(깨진 글자를 "원본" 처럼 보이지 않게, C-BUG-001). BOM 은 남긴다.
  - `async readBlobBytes(sha256): Promise<Buffer | undefined>` — 원본 바이트(C-BUG-001). 파일 복원은 이것을 쓴다.
  - `async readBlobInfo(sha256): Promise<{ bytes; nonText } | undefined>` — 크기와 "텍스트 보기 불가(CP949 · 이진 · NUL)" 여부(review18-data, 비교 보기용 추가 API). `readBlob` 의 `undefined` 가 "없음" 인지 "텍스트가 아님" 인지 가른다. 없으면 `undefined`.
  - `async saveOpen(checkpoint)` — **열린 기록**(`status:"open"`)을 인덱스가 아니라 `undo/open/<id>.json` 에 원자적으로 쓴다(review18-data 4, 크기 O(1)). 권한 오류면 종전처럼 인덱스에 쓴다. `list()` 는 인덱스 + 열린 기록 파일(인덱스에 같은 id 가 있으면 인덱스가 이긴다)을 합쳐 돌려주고, `mutate` 는 열린 기록 파일 출신(`fromOpenFile`)이 여전히 `open` 이면 그 파일에 남기고(바뀌었으면 다시 쓴다), 커밋 · 되돌림으로 상태가 바뀌었거나 빠졌으면 인덱스에 옮기고 그 파일을 지운다. 그 지우기가 실패해(Windows 백신 잠금 등) 남은 파일 — 인덱스에 이미 같은 id 가 있는 열린 기록 파일 — 은 다음 `mutate` 가 **인덱스를 바꾸기 전에** 잠금 안에서 지운다(출시 판정 리뷰 review20-final 3, `listOpen(index, stale)`). 안 그러면 나중에 prune 이 인덱스에서 그 id 를 지울 때 그 파일이 "interrupted" 로 되살아났다. 이 형식을 모르는 옛 판은 열린 기록을 보지 못할 뿐이다.
  - `async remove(id)` — 기록 하나를 지운다(C-BUG-005, 커밋하지 않고 끝난 실행의 증분 기록). 블롭은 다음 prune 이 정리한다.
  - `cleanupOrphanBlobs` 는 아무도 가리키지 않아도 **최근 10분(`ORPHAN_BLOB_GRACE_MS`) 안에 수정된 블롭은 지우지 않는다**(review18-data 7 — 실행 중인 추적기는 블롭을 먼저 쓰고 기록은 그 뒤라, 그 사이 다른 실행의 prune 이 지울 수 있었다).
- `UndoCheckpoint.ownerHost?` · `ownerInstance?` · `abandoned?: true`(review18-data 2 · 8) — 열린 기록을 쓴 호스트 · 프로세스 인스턴스, `commit` 실패로 버려진 기록. 옛 기록에는 없다.
  - `async list()` / `save(checkpoint)` / `update(id, patch)` / `replaceAll(checkpoints)`.
  - `async mutateCheckpoint(id, fn: (current) => Partial<UndoCheckpoint>)` — 잠금 안에서 **최신** 기록을 보고 바꿀 값을 계산한다(종합 QA 2026-10-17, 4차 독립 검토 H-1). `update` 의 patch 는 호출자가 잠금 밖에서 읽은 스냅숏으로 만들므로, 단계 복원 둘이 같은 스냅숏에서 `phases` 를 만들어 쓰면 뒤의 것이 앞의 단계 표시를 지웠다 — 파일은 되돌려졌는데 기록은 적용됨이라 그 뒤 모든 되돌리기가 `UNDO_CONFLICT` 였다. 지금 값에서 새 값을 만드는 변경은 이것을 쓴다.
  - `async prune(maxCheckpoints)` — 오래된 순으로 초과분 제거 + `cleanupOrphanBlobs()`(어느 체크포인트도 참조하지 않는 blob 삭제). 남길 목록은 잠금 안의 최신 기록으로 고른다(r5 LOW — 잠금 밖 목록으로 통째로 덮으면 그 사이 끝난 `mutateCheckpoint` 를 지웠다). 단계 구간의 전 · 후 블롭도 참조로 센다. 고아 블롭 정리 자체는 잠금 밖이다(기존, 남은 위험).
- `interface UndoPhaseSegment { phaseId; title?; files; untrackedEffects?; status? }` — 체크포인트의 `phases?` 항목(P3-13). `status: "undone"` 이면 그 단계만 되돌린 상태다.
  - private: `redirectToFallbackDir`/`checkpointsPath`/`blobPath`/`mutate`/`writeIndex`/`ensureDir`/`cleanupOrphanBlobs`.

**로직 설명**: 쓰기는 항상 `withFileLock` + `writeJsonAtomic`을 거치고, 1차 디렉터리가 권한 오류(읽기 전용)로 쓰기 불가하면 cwd-local fallback 디렉터리로 자동 리다이렉트한다(M-02 수정 — 이전에는 락 획득 단계의 권한 오류가 `writeIndex`의 자체 fallback을 우회했었다). `list()`가 인덱스 JSON 파싱에 실패하면 파일을 `.corrupted.<ts>`로 보존한 뒤 빈 배열을 반환해 사용자가 수동 복구할 여지를 남긴다.

---

### `src/engine/runtime/ExecutionJournal.ts`

**역할**: 프로세스가 중간에 멈추기 전 워크스페이스를 변경했을 수 있는 작업(주로 Plan/Goal 오케스트레이션 실행)에 대한 내구성 있는 실행 중 마커. 116줄.

**주요 export**:
- `type ExecutionJournalScope = "plan" | "goal"`.
- `interface ExecutionJournalRecord { id; scope; targetId; sessionId; phaseId?; iteration?; status:"running"; mutationCount; files; startedAt; updatedAt; }`.
- `interface MutationCheckpointEvent { toolName; input; }`.
- `class ExecutionJournal`
  - `constructor(workspaceRoot)` — 파일 경로는 `.connect-code/execution-journal.json`.
  - `async begin(input): Promise<string>` — 새 레코드 생성(같은 `targetId`+`scope`의 기존 레코드는 먼저 제거 — "한 target당 최신 1개"), id 반환.
  - `async recordMutation(id, event: MutationCheckpointEvent): Promise<void>` — `mutationCount` 증가, `event.input`에서 `path`/`file`/`filePath`/`filename` 키를 뽑아 `files`에 dedupe 누적(최대 100개로 절단).
  - `async complete(id): Promise<void>` — 레코드 제거(정상 종료).
  - `async open(scope, targetId): Promise<ExecutionJournalRecord | undefined>` — 진행 중이던 레코드 조회(재개/복구용).
  - private `read()`/`update(mutator)`.

**로직 설명**: `status`는 타입상 `"running"` 고정값이다 — 즉 이 저널에 레코드가 남아있다는 사실 자체가 "완료(`complete`) 처리되지 못한 채 프로세스가 죽었다"는 신호다. 쓰기는 파일 락(`withFileLock`) 안에서 이루어지고, 쓰기가 실패하면 휘발성 폴더(`volatileFallbackOrThrow`, 1.8.0 S3a — 예전 `localFallbackPath` = cwd)로 리다이렉트하고, 이미 휘발성이면 원래 오류를 던진다. (1.8.0 S3a) 파일은 `workspaceStatePaths(workspaceRoot).journal`(중앙), 선택 옵션 `{filePath}` · `ExecutionJournal.atPath(file)` · `path` getter. `storeJournalPath(storeFile, {journalPath?, workspaceRoot?})` 가 GoalStore · PlanStore 고아 정리의 저널 위치를 정한다(F5 — 상태 폴더 이름으로 루트를 거꾸로 계산하지 않음). 레코드 배열 전체를 최대 100개로 슬라이스해 무한 증가를 막는다.

---

### `src/engine/runtime/ExecutionLogStore.ts`

**역할**: `RuntimeEvent`와 슬래시커맨드 감사 기록을 일자별 회전(day-rotated) JSONL로 남기는 append-only 실행 로그(Plan 57 §3.1). 278줄.

**주요 export**:
- `function resolveLogsDir(workspaceRoot): string` — `CONNECT_CODE_LOG_DIR` 환경변수가 있으면 그 경로(서브에이전트 CLI 워커가 부모 워크스페이스의 `.connect-code/logs/agents/<taskId>`로 지정), 없으면 `<workspaceRoot>/.connect-code/logs`.
- `function logFilesForRun(workspaceRoot, startedAtIso, finishedAtIso): string[]` — 시작/종료 타임스탬프로부터 실제로 **존재하는** day-file만 workspace-relative 경로로 반환(Plan 115 R-1). 순수 채팅으로 로그 가능한 이벤트가 하나도 없는 run은 정당하게 빈 배열을 반환한다(가짜 포인터 생성 안 함).
- `type ExecutionLogKind` — `"run-start"|"run-end"|"tool-call"|"tool-result"|"tool-error"|"slash-command"|"permission"|"retry"|"recovery"|"workflow"|"provider-lane"|"drive-recovery"|"error"`.
- `interface ExecutionLogEntry { ts; runId?; sessionId?; kind; name?; status?; durationMs?; summary?; policyTags?; workflowId?; }`(`workflowId`는 Plan 122 RC-12, `workflow-update` 이벤트를 같은 로그의 provider/tool 이벤트와 상관짓기 위함).
- `interface LastRunCheckpoint { runId; sessionId?; promptSummary?; stopReason?; lastTool?; lastError?; finishedAt; }`.
- `function redactLogSecrets(text): string` — **(GUI_Plan 46 S10-A)** 규칙 본체는 `LogRedaction.ts`의 `redactSecrets()`로 이전했고 이 이름은 별칭으로 남는다(`RunHistoryService.ts:214`가 import하므로 이름을 바꾸면 호출부가 조용히 마스킹 없는 경로에 남는다). 종전 정규식 3개는 실제 비밀 형태 16종 중 3종만 잡았다 — 특히 `sk-ant-…`(Anthropic, 이 프로젝트가 지원하는 provider)와 `{"api_key":"…"}`(도구 입력이 `safeStringify` 후 실제로 취하는 형태)를 놓쳤다.
- `type ExecutionLogLevel = "action" | "detail" | "trace"` + `function levelAllows(configured, required): boolean` — **(GUI_Plan 46 S2)** 상세도. `action`은 GUI_Plan 46 이전 매핑과 동일한 집합(회귀 기준), `detail`이 기본, `trace`만 `trace-step`을 영속화한다. 필터는 **저장 시점**에 걸린다 — 발행을 막으면 같은 이벤트를 쓰는 UI 스트리밍이 깨진다.
- `const mapRuntimeEventForTest`(테스트 전용 export) — 내부 `mapRuntimeEvent()`의 노출.
- `class ExecutionLogStore`
  - `constructor(workspaceRoot, maxEntryBytes=2000, level="detail", writerId="p<pid>")` — **(GUI_Plan 46 S2)** 뒤 두 인자가 추가됐다. 기본값이 `detail`인 이유: 아직 갱신되지 않은 호출부가 종전에 기록하던 것을 계속 기록해야 한다(레벨은 `trace`를 **추가**하거나 `action`으로 **요청에 의해 축소**할 뿐이다). `writerId`는 두 프로세스가 같은 day-file에 append할 때 각자의 `seq`를 구분한다.
  - `get logLevel(): ExecutionLogLevel` — 비싼 요약을 만들기 전에 호출부가 레벨을 확인할 수 있게 하는 접근자.
  - `async flush(): Promise<void>` — fire-and-forget `recordEvent` 호출들이 실제로 디스크에 반영됐는지 대기(Plan 115 R-6).
  - `async record(entry, date=new Date()): Promise<ExecutionLogEntry>` — O(1) append(`appendFile`, 파일 락으로 보호) — 이전엔 매 기록마다 전체 파일을 읽고 다시 썼던 것을 O(1)로 개선.
  - `async readAll()` / `tail(limit=20)` / `search(term, limit=50)` / `byRun(runId)` / `stats()`.
  - `async pruneWithGrace(retentionDays, now=new Date()): Promise<PruneOutcome>` — **(GUI_Plan 46 S10-C)** 자동 보존 정책. **첫 계산은 아무것도 지우지 않는다**: 대상을 계산해 `.prune-plan.json` 마커와 `kind:"retention"` 로그 한 줄만 남기고 `{deleted:0, deferred:N}`을 반환한다. 두 번째 호출부터 실제로 지운다. 이유는 실측이다 — `retentionDays`(기본 7)는 자동 호출자가 없어 **한 번도 적용된 적이 없었고**(이 저장소에 59일치 47파일), 자동화를 켜는 순간 그 값이 처음 의미를 가지면서 40파일 8.67 MiB가 되돌릴 수 없이 사라진다. `retentionDays`가 바뀌면 유예가 재시작된다(새 값은 새 결정). 불변식: 오늘 파일 불가침(`retentionDays=1`·`0`·음수에서도), `exec-YYYY-MM-DD.jsonl`만, 회당 60개 상한, `logs/agents/**` 비대상.
  - `async readPrunePlan(): Promise<PrunePlan | undefined>` — `/logs stats`가 삭제 예정을 사용자에게 보여줄 때 쓴다. 마커와 로그 한 줄만으로는 볼 기회가 적고 삭제는 되돌릴 수 없다.
  - `async prune(retentionDays, now)` — **즉시 삭제(유예 없음)**. `/logs prune`이 쓰는 경로다. 사용자가 명령을 쳤고 결과를 보고 있으므로 유예를 넣으면 명령이 아무것도 하지 않은 것처럼 보인다.
  - **(GUI_Plan 46 S2)** `recordEvent`의 3번째 인자 `runIdOverride?`: desktop 호스트는 자신이 발급한 runId를 화면과 `run.started`에 쓰지만 `ConversationRuntime`이 내부에서 또 발급하므로, 이벤트의 runId를 그대로 기록하면 **화면의 runId로 `/logs run`을 찾을 수 없다**(G12). 런타임이 쓰는 id를 바꾸는 것은 동작 변경이므로 로깅 경로에서만 해소한다.
  - `async recordEvent(event: RuntimeEvent, sessionId?): Promise<ExecutionLogEntry | undefined>` — `mapRuntimeEvent()`가 로그할 가치가 있는 이벤트만 선별(`text-delta`/`usage`/`message-stop` 등 노이즈는 무시)하고, 내부 `appendQueue` 프라미스 체인에 태워 append 순서를 보장.
  - `async writeLastRun(checkpoint)` / `readLastRun()`.
  - `async prune(retentionDays, now=new Date()): Promise<number>` — day-file 이름에서 날짜를 파싱해 cutoff보다 오래된 파일과 그 `.lock`을 삭제.

  - **(GUI_Plan 46 §31.2)** 크기 회전. `constructor`의 5번째 인자 `segmentMaxBytes=SEGMENT_MAX_BYTES`(16 MiB)는 테스트가 수십 MiB를 쓰지 않고 같은 경로를 지나게 하는 주입점이며, 프로덕션에서는 아무도 다른 값을 넘기지 않는다.
    - `parseSegmentName(name)` — `exec-YYYY-MM-DD.jsonl`을 **segment 0**으로, `exec-YYYY-MM-DD.NNN.jsonl`을 N번으로 읽는다. 무접미 이름을 유지하는 것이 요건이다: 기존 설치의 파일이 전부 그 형태이고, 읽지 못하게 되는 순간 그것이 데이터 손실이다.
    - 정렬은 문자열이 아니라 `compareSegmentNames`로 한다. `.`(0x2E) < `j`(0x6A)이므로 문자열 정렬은 `exec-D.001.jsonl`을 `exec-D.jsonl`보다 **앞에** 둔다 — segment 0이 회전분 뒤로 가면 `readAll`의 순서와 quota의 삭제 순서가 함께 뒤집힌다.
    - `resolveActiveSegment(date)`는 크기를 **캐시하지 않고** 매번 `stat`한다. 다른 프로세스가 같은 segment에 쓰고 있을 수 있고, 캐시된 크기로 판단하면 두 프로세스가 각자 "아직 여유 있다"고 믿어 상한을 넘긴다. 회전은 날짜 lock(`exec-<날짜>.rotate.lock`) 안에서 마지막 번호를 다시 읽어 결정하고, append는 그 뒤 segment lock에서 한다. lock 순서는 항상 rotation → segment다(반대로 잡으면 교착).
  - `async enforceQuota(maxTotalMiB, date): Promise<QuotaOutcome>` — **(§31.3)** 총량 상한. 오래된 **닫힌** segment부터 지운다. 불변식: active segment 불가침(지금 쓰고 있는 파일), `last-run.json`·`.prune-plan.json`·`logs/agents/**` 비대상(`logFiles()`가 `exec-*`만 본다), 회당 60개 상한. 다 지워도 못 맞추면 **실패시키지 않고** `overBy`로 보고한다(§8.4의 `quota-blocked`). `retentionDays`와 대체 관계가 아니다 — 하나는 나이, 하나는 크기이며 둘 중 엄격한 쪽이 이긴다. `SEGMENT_MAX_BYTES ≤ MIN_TOTAL_MIB`는 지켜야 하는 부등식이다: 어긋나면 active 하나로 상한을 넘겨 "지울 수 있는 것이 없는 초과 상태"가 영구화된다.
  - `async reconcileOrphanRuns(options): Promise<OrphanReconciliation>` — **(§31.4)** 강제 종료된 런의 `run-end`를 뒤늦게 적는다. **이 함수의 위험 전부는 살아 있는 런을 죽었다고 적는 것**이고, 거짓 기록은 기록이 없는 것보다 나쁘다. 그래서 두 조건을 모두 만족할 때만 적는다: (1) `run-start`를 쓴 프로세스가 살아 있지 않다 — `process.kill(pid, 0)`(Windows `tasklist` 대비 실측 30,000배, §25 Q4), **`EPERM`은 살아 있음**(다른 사용자 소유), 판별 실패도 살아 있음(D-19). (2) grace 5분(`ORPHAN_GRACE_MS`)이 지났다 — pid 재사용·시계 흔들림의 2차 방어. 최근 2일 segment만 보고 열린 런 map에 10,000 상한을 둔다. 적는 요약에 `reconciledBy=<writerId>`를 넣는다: 판정이 틀렸을 때 추적할 수 있는 유일한 실마리다. **(§32.2)** `closed`는 **쓰기가 성공했을 때만** 증가하고 실패는 `failed`로 따로 센다 — 이 함수는 강제 종료 **직후** 시작 경로에서 도는데 그때 죽은 프로세스의 `.lock`이 아직 있고 `STALE_LOCK_MS`(30초) 전에는 깰 수 없어, "충돌 후 바로 재시작"이 정확히 실패 구간이다. 실패를 성공으로 세면 그 런은 다음 시작까지 열린 채 남는데 아무도 그 사실을 모른다.
  - `private staleAgentDirs(retentionDays, now)` — **(§32.3)** `logs/agents/<taskId>` 중 나이가 지난 것을 `pruneWithGrace`의 대상에 넣는다. 서브에이전트 CLI 워커는 `CONNECT_CODE_LOG_DIR`로 자기 디렉터리를 가리키고 거기에 정리 패스를 돌지만, 그 파일은 전부 **그날 것**이라 지울 것이 없고 같은 taskId로 다시 도는 프로세스는 없다. 부모의 `logFiles()`는 `exec-*`만 보고 재귀하지 않으므로 retention도 quota도 이 트리를 본 적이 없었다 — **어느 정책에도 닿지 않던 유일한 자리**다. quota가 아니라 나이로 다루는 이유: 지울 수 없는 바이트를 총량에 넣으면 상한을 맞추려고 부모 자신의 쓸모 있는 segment를 더 지우고, 부모가 서브에이전트의 active segment를 지우면 살아 있는 워커의 기록이 사라진다. 나이 기준은 그 위험이 **구조적으로** 없다: `retentionDays ≥ 1` 하한 때문에 오늘 만들어진 디렉터리는 후보가 될 수 없고 살아 있는 워커의 디렉터리는 항상 오늘 것이다(별도 분기가 아니라 계산의 결과). 심볼릭 링크는 `readdir`의 `isDirectory()`와 `lstat` 확인 두 겹으로 거른다 — 뒤에서 도는 것이 `rm -r`이므로 파괴적 연산에 대한 중복 확인은 비용보다 값이 크다.

**로직 설명**: `recordEvent`는 매 호출마다 `this.appendQueue = this.appendQueue.then(...).catch(() => undefined)`로 체이닝해 **기록 순서**를 보장한다 — 개별 `recordEvent` 호출부는 대부분 `void execLog.recordEvent(...)`로 await하지 않는 fire-and-forget이므로, 체이닝 없이는 여러 이벤트가 파일 락 경쟁으로 순서가 뒤바뀔 수 있었다. 실패한 쓰기가 있어도 체인은 `.catch(() => undefined)`로 계속 살아있어 이후 이벤트가 큐에 밀리지 않는다. `flush()`는 이 체인이 실제로 정착(settle)할 때까지 기다리는 유일한 방법이며, run 종료 직후 "무엇이 로깅됐는가"에 의존하는 호출부(예: `memory.md`의 로그 포인터)가 반드시 거쳐야 하는 관문이다.

---

## 요약

| 파일 | 핵심 역할 |
| --- | --- |
| `ConversationRuntime.ts` | 대화 한 턴의 스트리밍+tool-call+루프감지+압축트리거 실행 루프(`run()`) |
| `RuntimeController.ts` | 입력 큐잉 + run AbortController 소유권 |
| `RuntimeContinuation.ts` | 자동 continue의 무진전 감지·복구 힌트·호스트 소유 시도 가드 |
| `createRuntimeEnvironment.ts` | VSIX/CLI 공유 부트스트랩 (provider+tools+hooks+runtime 조립) |
| `Session.ts` | 세션 저장/로드/이력/압축(compact)/revision 관리 |
| `MessageTypes.ts` | 런타임 요청/이벤트/요약 타입 계약 |
| `SessionMutationCoordinator.ts` | 세션 콘텐츠 CAS 커밋 + 세션-내장 lease CAS |
| `RunLeaseSidecar.ts` | foreground run lease의 별도 사이드카 파일 저장 |
| `RunAdmissionCoordinator.ts` | 사이드카 lease 획득/heartbeat/lease-lost 통지 |
| `PromptQueue.ts` | 순수 인메모리 프롬프트 FIFO 큐 |
| `QueuedPromptContext.ts` | 큐 항목을 하나의 배치 프롬프트로 병합 |
| `HookContextMarker.ts` | 훅 컨텍스트 블록 식별 마커(순환 import 회피용 분리) |
| `AgentCancellationRegistry.ts` | taskId→AbortController 1:1 취소 레지스트리 |
| `BackgroundCancellationRegistry.ts` | 백그라운드 워커 취소 싱글턴(1:다수 별칭) |
| `RunMutationTracker.ts` | run 중 파일 전/후 상태 캡처(bash 스캔 포함) |
| `RunUndoManager.ts` | undo 체크포인트 생명주기 + undo/redo 계획·적용 |
| `RunUndoStore.ts` | 콘텐츠 주소 blob 스토어 + 체크포인트 인덱스 |
| `ExecutionJournal.ts` | plan/goal 실행 중 마커(crash 후 재개 판단용) |
| `ExecutionLogStore.ts` | 일자별 회전 JSONL 실행 로그 + last-run 체크포인트 |
| `LogRedaction.ts` | 실행 로그 문자열의 비밀 마스킹 (GUI_Plan 46 S10-A) |
| `RunExecutionLog.ts` | 세 호스트 공용 실행 로그 게이트 + run 경계 (GUI_Plan 46 S4) |
| `ExecutionTrace.ts` | 단위 기능 내부 단계 계측 통로 (GUI_Plan 46 S5) |

### `src/engine/runtime/LogRedaction.ts` (GUI_Plan 46 S10-A)

**역할**: 실행 로그에 쓰이기 직전의 문자열에서 비밀을 지운다. 이 모듈은 **1차 방어가 아니다** — 1차는 애초에 값을 로그에 넣지 않는 것이고(§2 D-6), 여기는 그래도 새어 들어온 것을 잡는 그물이다.

**주요 export**: `redactSecrets(text)`, `classifyName(name): "strong"|"weak"|"none"`, `nameSegments(name): string[]`, `REDACTED`, `REDACTION_RULE_IDS`, `REDACTION_KNOWN_GAPS`, `REDACTION_BUDGET_MS_PER_256KB`.

**로직 설명**: 순서는 URL 자격증명 → 이름 기반 → 형태 기반이다. 이름 기반이 먼저 값을 지워 두면 형태 기반이 다시 볼 것이 없고, 반대 순서면 어떤 규칙이 잡았는지 추적이 어려워진다.

이름 판정을 **정규식이 아니라 코드로** 하는 이유는 두 번의 실패에서 나왔다. (1) `\b(secret|token)\b`는 `_`가 낱말 문자라 `AWS_SECRET_ACCESS_KEY`를 놓쳤다 — 그런데 실제 로그의 이름은 대부분 이 접두사 형태다. (2) 접두·접미 조각을 `(?:[A-Za-z0-9]+[_.-])*`로 표현한 다음 구현은 중첩 수량자여서 파국적 백트래킹을 일으켰다(측정: 200 KB 입력에 **17초**). 모든 로그 쓰기가 이 함수를 지나므로 그것은 로그가 에이전트를 멈추게 하는 상태였다. 지금은 `nameSegments()`가 구분자와 camelCase 경계로 식별자를 쪼개고, `classifyName()`이 조각 단위 구(phrase) 일치로 판정한다.

등급이 둘인 이유도 측정이다. `token`은 비밀 이름이기도 하고 이 저장소가 로그에 싣는 사용량 카운터(`tokenBudget`, `tokenEstimateUsed`, `maxOutputTokens`)의 이름이기도 하다. 카운터를 지우면 비용·컨텍스트 분석이 불가능해지므로 `weak` 등급은 **값이 문자열일 때만** 지운다. 남는 한계는 `REDACTION_KNOWN_GAPS`에 적어 두었다 — 숫자만으로 된 비밀은 마스킹되지 않는다.

`delimited-field` 규칙의 `i` 플래그는 성능이 아니라 **정확성** 요건이다. 대소문자를 구분하면 `authorization: bearer abc123`에서 스킴 낱말이 매치에 포함되지 않고, 매치 전체를 `name:` + `[REDACTED]`로 바꾸는 순간 뒤에 남은 `abc123`이 그대로 로그에 남는다 — 마스킹한 것처럼 보이면서 토큰이 새는 형태다.

### `src/engine/runtime/RunExecutionLog.ts` (GUI_Plan 46 S4)

**역할**: 한 번의 실행에 붙는 실행 로그 sink를 세 호스트(CLI·VSIX·desktop)가 같은 방식으로 만들게 한다.

**주요 export**: `createRunExecutionLog(settings, workspaceRoot): ExecutionLogStore | undefined`, `recordRunBoundary(execLog, kind, fields): Promise<void>`, `releaseRunExecutionLog(store)`, `executionLogRuntimeHealth(): ExecutionLogRuntimeHealth`, `executionLogErrorCode(message)`.

**로직 설명**: 설정이 꺼져 있으면 `undefined`를 반환한다 — 그것이 정상 경로다. 온오프를 조건문이 아니라 **객체의 존재 여부**로 표현하는 것이 핵심이다: 나중에 조건을 빠뜨린 쓰기 경로가 생길 수 없고, 파일·디렉터리도 만들어지지 않는다.

조립을 한 곳에 둔 이유는 실측된 결함이다. 세 호스트가 각자 `new ExecutionLogStore(...)`를 조립하고 있었고, desktop은 조립 자체를 빠뜨려 **GUI에서 실행한 런이 아무 로그도 남기지 않았다**(G1). `recordRunBoundary`가 남기는 `run-start`/`run-end`는 `ExecutionLogKind`에 Plan 57부터 정의되어 있었지만 기록하는 호출자가 없어, 로그만 보고는 실행의 경계를 알 수 없었다(G2). 이 함수는 예외를 던지지 않는다 — 종료 경계는 `finally`에서 호출되므로 여기서 던지면 원래 오류를 덮어써 진단을 더 어렵게 만든다.

**프로세스 단위 health 누적 (GUI_Plan 46 §30.1, D-17)**: `ExecutionLogStore.healthSnapshot()`은 store **한 개**의 카운터인데, store는 런마다 만들어지고 런이 끝나면 사라진다. 사용자가 진단 화면을 여는 시점에 그 런은 이미 끝나 있으므로 store를 그대로 노출하면 "방금 무슨 일이 있었나"에 답할 수 없다. 그래서 이 모듈이 프로세스 단위로 누적한다.

- `createRunExecutionLog`가 `configured`(`enabled`/`disabled`/`unknown`)와 `level`을 관찰하고 store를 살아 있는 집합에 넣는다. **`unknown`은 `disabled`와 다른 값이다** — "껐다"와 "아직 런이 없어 모른다"를 같은 값으로 보고하면, 로그가 안 남는 이유를 찾는 사용자가 이미 켜 둔 설정을 다시 의심한다.
- `releaseRunExecutionLog(store)`는 런 종료 시 카운터를 누적으로 접는다. 반드시 `flush()` **이후**에 부른다 — 접는 시점의 값이 그대로 넘어가므로, flush 전에 접으면 마지막 쓰기의 성패가 진단에서 사라진다. 집합에서 실제로 제거된 경우에만 접으므로 두 번 불러도 두 배가 되지 않는다.
- `executionLogRuntimeHealth()`는 누적 + 진행 중 store의 합을 준다. 진행 중을 더하는 이유는 사용자가 진단을 여는 시점이 보통 런이 도는 중이기 때문이다. **이 함수는 로그를 쓰지 않는다** — 실패한 store에 실패를 기록하면 또 실패하거나, 성공해서 문제를 성공처럼 보이게 만든다.
- `executionLogErrorCode(message)`는 앞머리의 대문자 토큰만 취하고 형태가 맞지 않으면 `UNKNOWN`을 준다. **원문을 그대로 돌려주는 분기를 두지 않는다** — `lastError` 원문은 `EACCES: permission denied, open 'D:\Users\<이름>\...'` 형태라 계정명과 절대 경로를 담고, 이 값은 진단 화면과 지원 번들로 나간다. 실제로 관찰되는 두 형태(errno / `Could not acquire file lock: <경로>`)를 `test/execution-log-health.test.ts`가 직접 고정한다.
- `MAX_LIVE_STORES`(64)는 호스트가 release를 빠뜨렸을 때의 백스톱이다. 누락은 버그지만 그 대가가 장시간 실행되는 에이전트 프로세스의 메모리 누수여서는 안 된다. 넘치면 가장 오래된 것부터 접으므로 카운터는 잃지 않는다.

**시작 정리 패스 (GUI_Plan 46 §31.4)**: `createRunExecutionLog`가 로그 디렉터리당 한 번 `housekeeping()`을 fire-and-forget으로 돌린다. 순서에 이유가 있다.

1. **reconcile 먼저.** 죽은 런의 종료를 적는 일이고, 그 근거인 `run-start`가 아래 삭제 대상에 걸릴 수 있다. 지우기 전에 읽는다.
2. **retention(나이) 다음.** 오래된 것을 먼저 비우면 quota가 지울 것이 줄어든다.
3. **quota(크기) 마지막.** 나이 기준으로 지운 뒤에도 남은 초과분만 처리한다.

quota만 **런마다** 다시 확인한다. reconcile과 retention은 프로세스당 한 번이면 충분하다 — 죽은 런은 시작 시점에 이미 죽어 있었고 나이는 하루 단위로 변한다. 크기는 다르다: 데스크톱 에이전트 프로세스는 며칠씩 살아 있을 수 있고, 그동안 상한을 넘겨도 다음 재시작까지 아무도 보지 않는다. 비용은 `readdir` 한 번과 파일당 `stat`이다.

**`run-start`의 설정 스냅숏 (§31.5)**: `recordRunBoundary`가 `run-start`에만 `config level=… retentionDays=… maxEntryBytes=… maxTotalMiB=…`를 붙인다. "설정 파일에서 읽어야 한다"는 요구는 **읽혔는지 확인할 수 있어야** 비로소 검증 가능한 요구가 된다 — 설정 화면이 64를 보여주는 것과 그 런이 64로 돌았다는 것은 다른 사실이고, 뒤의 것은 로그에 남지 않으면 나중에 알 수 없다. 조립을 `WeakMap`으로 게이트에 두는 이유는 G1과 같다: 호스트마다 만들게 하면 호스트마다 빠뜨리거나 다르게 적는다.

### `src/engine/runtime/ExecutionTrace.ts` (GUI_Plan 46 S5)

**역할**: 단위 기능 **내부**의 단계를 남기는 공용 통로. 사용자 요구 "중간중간에 어떤 기능을 실행했고 어떤 문제가 생겼는지"에 대응한다.

**주요 export**: `traceStep(context, name, fn, options)`, `traced(context, name, fn, body, describe?)`, `interface TraceContext`.

**로직 설명**: 네 가지가 계약이다. (1) 반환형이 `void`이고 값을 만들지 않는다. (2) 발행 중 어떤 오류도 호출자에게 전파하지 않는다 — 계측이 도구를 실패시키면 계측이 결함이다. (3) `emit`이 없으면 조용히 no-op이다. (4) `detail`은 호출부가 만든 요약이며 파일 본문·프롬프트·자격증명을 넣지 않는다.

레벨은 여기서 걸지 않고 **항상 발행한다.** `trace-step`은 UI가 무시하고(모든 소비자 switch에 `default`가 있거나 fall-through), 영속화는 `ExecutionLogStore`가 `level === "trace"`일 때만 한다. 발행을 막으면 레벨을 올렸을 때 과거 이벤트가 없어 재현이 불가능해진다.

`traced()`가 따로 있는 이유는 **실패 경로에서 계측을 잊는 것이 가장 흔한 누락**이고, 그 누락은 정확히 분석이 필요한 순간에 로그를 비운다는 점이다. 예외는 다시 던져지므로 호출자의 동작은 바뀌지 않는다. 요약 생성기(`describe`)가 던져도 단계 기록 자체는 남는다.

**호출부(파일럿, §26.4 실사용 빈도 기준)**: `baseTools.ts`의 `bash`(`resolve-cwd`/`classify`/`spawn`)와 `edit_file`(`read-original`/`op[i]`/`write-atomic`). `bash`는 명령 문자열을 남기지 않고 길이·분류·실행 모드만 남긴다.

### `src/engine/runtime/DuplicateReadShadow.ts` (2026-11-08, 중복 `read_file` 그림자 측정)

**역할**: 보낼 메시지에서 같은 내용의 `read_file` 결과를 "참조로 바꿨다면" 줄었을 건수 · 바이트를 센다. **아무것도 바꾸지 않는 순수 함수**다 — 설계안 A(`Debug/qa-20261107-ctx-design/REPORT.md`)의 측정 단계이고, 실제 대체는 실사용 반복 비율을 본 뒤의 별도 단계다.

**주요 export**:
- `const DUPLICATE_READ_MIN_BYTES = 4096` — 이보다 작은 결과(tool 메시지 본문 UTF-8 바이트)는 대상이 아니다.
- `interface DuplicateReadCandidate { toolCallId; firstToolCallId; bytes; savedBytes }` — 참조가 됐을 tool 메시지(짝 id 그대로)와 원문을 담은 첫 사본.
- `interface DuplicateReadShadowResult { candidates; count; savedBytes; readResults; readBytes }` — `readResults` · `readBytes` 는 성공한 `read_file` 결과 전체(비율의 분모).
- `function duplicateReadReference(firstToolCallId, path): string` — 대체했다면 쓸 참조문(절약 바이트를 정확히 세는 데만 쓴다).
- `function findDuplicateReads(messages: readonly ChatMessage[]): DuplicateReadShadowResult`.

**로직 설명**: 메시지를 한 번 훑는다. assistant 의 `toolCalls` 로 id → (정규화한 이름, 입력)을 기억하고, `edit_file` · `write_file` 호출이 나오면 같은 경로(역슬래시 → `/`, 앞 `./` 제거, 대소문자 무시, 마디 경계 꼬리 일치 — `D:/w/src/a.ts` 와 `src/a.ts` 는 같은 파일)의 기억을 지운다(성공 · 실패 무관 — 편집 실패 뒤 재읽기는 언제나 원문). `patch_file` 이나 경로를 알 수 없는 편집은 기억 전체를 지운다. tool 메시지는 짝 호출이 `read_file` 이고, 본문이 `"` 로 시작하며(성공한 문자열 결과 — 실패는 `{"error":…}`), 범위 인자(`offset` · `limit` · `byteOffset`)도 범위 · 안내 머리말(`[showing …` · `[file truncated:` · `[read_file:`)도 없고, 4 KB 이상일 때만 본다. 같은 경로에 내용 문자열이 완전히 같은 앞 사본이 있으면 후보, 없으면 새 첫 사본이다. 비용은 O(보낼 tool 결과 바이트) — 증분 · 캐시는 두지 않는다(압축 · 되감기 · 재개 뒤에도 현재 뷰에서 다시 세므로 어긋나지 않는다). 호출부는 `ConversationRuntime` 의 실제 송신 지점 하나이고, 실행 로그 수준이 `trace` 일 때만 계산해 trace 에 요약(건수 · 바이트 · ms)만 남긴다. 경로 · 내용은 기록하지 않는다.

### `src/engine/runtime/WorkspaceDataPaths.ts` (1.8.0 중앙 데이터 폴더 S1)

**역할**: 작업공간별 앱 데이터를 `<data>/workspaces/<slug>-<key>/` 로 모으기 위한 **유일한 경로 계산 지점**. vscode/electron 을 import 하지 않는다. **어떤 디렉터리도 만들지 않는다** — 순수 계산과 비동기 · 실패 허용 · 부수효과 없는 읽기만 한다(만들기 · 이주는 S2). 동기 디스크 접근 없음(도달 불가 UNC 에서 동기 `mkdir` 이 3.3초 막혔다, S0). S1 시점에는 `Session.ts` 의 키 위임 말고 호출부가 없다 — store · 호스트 전환은 S3 이후.

**주요 export**:
- 상수: `DATA_DIR_ENV = "CONNECT_CODE_DATA_DIR"`, `WORKSPACE_DATA_DIR_ENV = "CONNECT_CODE_WORKSPACE_DATA_DIR"`, `DATA_DIR_NAME`, `LEGACY_LOGS_DIR_NAME`(= `ExecutionLogStore.LOGS_DIR_NAME`, 순환을 피하려고 import 하지 않고 시험이 고정), `WORKSPACES_DIR_NAME`, `WORKSPACE_MANIFEST_NAME = "workspace.json"`, `LONG_DATA_ROOT_CHARS = 100`, `DATA_DIR_LOOKUP_TIMEOUT_MS = 2000`.
- `parseAbsoluteDirValue(raw, platform)` → `unset | ok(path) | rejected(code)`(VS2022 C# 과 같은 계약). 미설정 · 빈 값 · 공백만은 `unset`(경고 없음), 앞뒤 공백은 잘라서 쓴다. NUL · 따옴표 · 값 어디든 `%…%` · `~` 시작 · 상대 · 루트 상대(`\x`) · 드라이브 상대(`D:x`) · 불완전한 UNC/장치 접두(`\\host`, `\\?\`, `\\.\…` → `env-incomplete-unc`) · 드라이브 문자 뒤가 아닌 `:`(`env-colon`)는 `rejected`. win32 절대 = `X:\…`, 완전한 UNC `\\server\share[\…]`, `\\?\X:\…`, `\\?\UNC\server\share\…`(`classifyWin32Absolute`). 존재 여부는 보지 않는다 — 없는 드라이브도 `ok` 라 기본 홈으로 **조용히 물러나지 않는다**(첫 쓰기 실패로 드러남, 결정 7).
- `resolveUserDataRoot(env, deps)` → `{ root, source: env|home|volatile, warnings }`, `userDataRoot(env, deps)`. 순서: env → `os.homedir()` + `.connect-code`(기존 store 의 `path.join` 과 글자까지 같음) → 홈이 던지거나(USERPROFILE="") 상대 · 빈 값이면 OS 임시 폴더의 `connect-code-volatile[-uid]`. 임시 폴더도 상대면 `WorkspaceDataPathError("data-root-unavailable")`. 경고는 `{code, variable?}` 뿐이고 값(경로)은 싣지 않는다.
- `normalizeWorkspaceRoot(root)`(키에 넣는 문자열 = manifest `normalizedRoot`), `workspaceKey(root)` — `Session.ts` 세션 키와 같은 알고리즘(`resolve → 끝 구분자 제거 → win32 소문자 → sha256 앞 16 hex`, `\\?\` 를 떼지 않음, realpath 없음).
- `workspaceSlug(root)` — 마지막 조각의 끝 점 · 공백 제거 → `\p{L}\p{N}._-` 외는 코드 포인트마다 `_` → 24 코드 포인트 → 끝 점 제거 → 비면 `ws` → 첫 점 앞 줄기가 예약어(`CON PRN AUX NUL COM1-9 LPT1-9` + 상위첨자 `COM¹²³ LPT¹²³`)면 그 끝에 `_`(`nul.txt` → `nul_.txt`). 공유 벡터 `test/fixtures/workspace-slug-vectors.json` 을 C# 과 함께 읽는다. `workspaceDirName(slug, key, suffix?)`.
- `resolveWorkspaceData(root, env, deps)` → `{ normalizedRoot, key, slug, dataRoot, dataRootSource, kind, dir, legacy, warnings }`, `workspaceDataDir(...)`. 우선순위: ① `CONNECT_CODE_WORKSPACE_DATA_DIR`(절대만, `kind: override`) ② 작업공간이 `<data>/workspaces/<a>/worktrees/<b>` 이거나 그 아래면 `<…>/<b>/.connect-code`(`worktree-in-place`) ③ `<data>/workspaces/<캐시된 이름 또는 slug-key>`(`central`). `legacy` 는 `{migrate:true}` 또는 `{migrate:false, reason: home-workspace|override|worktree}` — 작업공간의 `.connect-code` 가 데이터 루트 자체면(홈을 연 경우) 이주하지 않는다. 데이터 루트가 작업공간 안이면 `data-root-inside-workspace` 경고.
- `chooseWorkspaceDirName(slug, key, normalizedRoot, candidates, occupied?)` — 순수. 이름이 `-<key>` 또는 `-<key>-<n≥2>` 로 끝나는 후보 중 manifest 가 같은 루트(`existing-verified`) → manifest 없음 · 읽기 실패 · 형식 오류(`existing-unverified`, 같은 키이므로 채택) → 없으면 `new` → 다른 루트의 manifest 만 있거나 기본 이름 자리를 파일 · 링크가 차지했으면 비어 있는 가장 작은 `-n`(`collision`, `rejected` 에 manifest 가 다른 이름). 같은 등급에서는 기본 이름 → 작은 접미사 → 이름순.
- `findWorkspaceDataDir(root, env, deps)` — `workspaces/` 를 한 번 훑는다(링크 · 정션 · 파일은 후보 아님). 읽기 실패는 후보 없음, 제한 시간 초과 또는 manifest 하나라도 못 읽으면 `provisional: true` 로 캐시하지 않는다. 확정되면 프로세스 캐시에 넣어 동기 `workspaceDataDir` 도 같은 이름을 쓴다. **호출 규약:** 동기 `workspaceDataDir()` 는 이것이 확정하기 전에는 기본 이름만 알므로 store 를 만드는 쪽은 먼저 이것을 프로세스당 한 번 await 한다. 2초 시간 초과 뒤에도 `readdir` 는 스레드풀에서 계속 돌므로, 같은 프로세스의 동시 호출 · 재호출은 진행 중인 열거 하나(`scansInFlight`)를 공유하고 늦게 끝난 완전한 결과는 캐시에 들어간다. `resetWorkspaceDataDirCache()` 는 시험용(세대 번호를 올려 그 전 열거의 캐시 쓰기를 막는다).
- `statePathsForDataDir(dir)` / `workspaceStatePaths(root, env, deps)` — `goals` · `plans` · `multiEdit` · `agents` · `workerTasks` · `journal` · `undo` · `omc` · `logs` · `attachments` · `browser` · `comfy` · `worktrees` · `contextStore` · `memoryLog`(`memory.md`) · `tokenCalibration` · `serverCapabilities` · `contextWindows` · `backups` · `vs2022` · `skillsGenerated`(결정 8 D6) · `manifest`. 이름은 레거시 `<ws>/.connect-code/…` 와 같다.
- `legacyWorkspaceStateDir(root)` / `legacyLogsDir(root)` — 이주 모듈과 doctor 전용.
- `volatileFallbackDir(root, deps)` — `<OS 임시>/connect-code-volatile[-uid]/workspaces/<slug>-<key>`. 임시 폴더가 작업공간 안이면 `volatile-inside-workspace`, 상대면 `volatile-unavailable` 로 던진다(작업공간으로 되돌아가지 않는다).
- (1.8.0 S3a) `volatileUserDataRoot(deps)` — 휘발성 데이터 루트(`AtomicFile` 의 권한 오류 폴백이 데이터 루트 아래 상대 위치를 비춘다). `rememberPreparedWorkspaceDataDir(root, dir, env?, deps?)` · `forgetPreparedWorkspaceDataDir(root, …)` — `prepareWorkspaceData` 가 정한 폴더(휘발성 · 무저장 경로 포함)를 기록한다. **동기 `workspaceDataDir()`(→ `workspaceStatePaths()`)만** central 갈래에서 이 기록을 우선하고, `resolveWorkspaceData` · `findWorkspaceDataDir` 는 보지 않는다(다음 준비가 중앙으로 다시 이주하도록). `resetWorkspaceDataDirCache` 가 함께 비운다.

**시험**: `test/workspace-data-paths.test.ts`(26건) — 공유 slug 벡터, 정션 후보 제외, 동시 호출 공유, `..foo` 세그먼트 판정, 정적 게이트의 상수 · 변수 경유 탐지, 공유 키 벡터(`test/fixtures/workspace-key-vectors.json`: `match` 37 일치, `divergent` 10 · `csOnlyError` 5 는 TS 키 고정 + C# 차이를 알려진 차이로 고정, 상대 입력은 cwd 를 `relativeCwd` 로 고정), `Session` 위임 뒤 활성 대화 경로 동일, slug · env 거부 규칙 · homedir 던짐 모의 · 우선순위 · 워크트리 · 홈 작업공간 · `-2`/`-3` · 디스크 찾기 캐시 · 디렉터리 무생성 · 휘발성 폴더, 그리고 `scripts/run-tests.mjs` 의 env 전파(시험이 띄운 자식 포함) · 정리 · 종료 코드.

### `src/engine/runtime/WorkspaceDataMigration.ts` (1.8.0 중앙 데이터 폴더 S2)

**역할**: 모든 호스트가 store 를 만들기 **전에** 부르는 단일 진입점. 데이터 폴더와 `workspace.json` 을 준비하고, 처음 한 번 레거시 `<ws>/.connect-code` · `<ws>/LOG`(제품 파일) · `<ws>/memory.md` 를 중앙으로 **복사**한다(원본은 지우지도 고치지도 않는다). S2 시점에는 호출부가 없었다 — 연결은 S3(store 경로) · S10(알림 · `/storage`).

**호출 위치와 순서(S3b, DESIGN §3-1)**: store 를 만들기 **전에** 기다린다 — 늦으면 store 가 빈 중앙 파일을 먼저 만들고 이주가 그것을 덮지 않아 기존 기록이 보이지 않는다.
- `CliHarness.run` 맨 앞(세션 · 실행 로그 · 정리 · 슬래시보다 먼저). `prep.paths` 로 worker-tasks · agents · undo · goals · plans · multi-edit store 를 만든다. 알림은 `CliHarness.workspaceDataNotices` 에 보관(표시는 S10).
- CLI `ui-state`(VS2022 창 열기 — 워크플로 카드 읽기 전) · `ui-attach`(첨부 쓰기 전).
- `SidebarChatProvider.workspaceStatePaths(root)` — 시작 정리(`startupReconciliation` 첫 줄) · `runSinglePrompt` · 실행 중 `/status` · `announceInterruptedWork` · `postWorkflowStatus` 가 이것을 기다린 뒤 store 를 만든다. 알림은 `workspaceDataNotices` 에 보관.
- `createRuntimeEnvironment` 맨 앞(안전망 — 메모된 결과).
- 결과마다 `rememberPreparedWorkspaceDataDir(root, dataDir)` 로 해석기 레지스트리에 남긴다 → prepare 결과를 받지 못하는 동기 호출부(`SlashCommandRegistry` · `extraTools` · `delegateTaskTool` · `backgroundDelegationTools` · `BackgroundWorker`)가 `workspaceStatePaths(root)` 만으로 호스트와 같은 폴더를 본다(레지스트리는 `workspaceDataDir()` 에서만 적용 — `findWorkspaceDataDir` 는 보지 않는다). `writable === false`(잠금 대기 초과 등)의 `dataDir` 는 중앙이 아닌 비영속 경로이므로 그것도 남겨, 이주가 끝나지 않은 중앙 폴더에 아무도 store 를 만들지 않게 한다. 실패는 메모되지 않아 다음 준비가 다시 이주하고 레지스트리를 덮어쓴다.

**주요 export**:
- `prepareWorkspaceData(workspaceRoot, options?) → Promise<PrepareResult>` — 프로세스 · (데이터 루트 + 정규화 작업공간 + 작업자 env)당 한 번. 동시 호출은 같은 Promise. 던지지 않는다(내부 오류도 `unavailable(internal-error)`). `unavailable` 은 쓸 곳이 전혀 없는 경우(`no-writable-location`)만 메모하고 나머지(잠금 대기 초과 · 잠금 실패 · manifest 읽기/쓰기 실패 · 내부 오류)는 메모하지 않는다. **이주가 끝나지 않은 실패는 `writable: false` + 휘발성 경로**(`nonPersistentDir` — 중앙을 가리키지 않음, 검토 M2)이고, 복사 뒤 manifest 만 못 쓴 `manifest-write-failed` 만 중앙 + writable=true. 끝나면 S3b 블록이 결과 폴더를 해석기의 준비 레지스트리(`rememberPreparedWorkspaceDataDir`)에 남긴다. `options`: `env` · `deps`(해석기와 같은 끼움), `memoryLongTermPath`(기본값 `memory.md` 일 때만 memory 이주), `again`(수동 재이주 — 진행 중인 것이 끝난 뒤 메모를 건너뜀), `appVersion`, 시험 전용 `limits` · `testHooks`(`afterLockAcquired`, `copyFile`).
- `PrepareResult = { workspaceRoot, dataDir, paths(statePathsForDataDir), state, writable, unavailableReason?, migration?, notices }`. `state`: `ready`(이전에 끝남 — 빠른 경로) · `migrated` · `migrated-with-skips` · `none-needed`(원천 없음 · 홈 작업공간 · 중앙 워크트리 · 작업자 지정) · `volatile`(결정 7) · `unavailable`. `migration = { copied:[{name,files,bytes}], skipped:[{name,reason}], excluded:[{name,reason}], fingerprint, retryOnStart }` — `name` 은 작업공간 기준 원천(`.connect-code/undo`, `LOG`, `memory.md`, 항목 안이면 `.connect-code/undo/evil`).
- `Notice = { level: info|warn, code, message:{en,ko}, data? }` — 코드: `migrated` · `migrated-with-skips` · `migration-retry-pending` · `legacy-changed` · `legacy-link-ignored` · `data-root-unwritable` · `storage-unavailable` · `data-root-inside-workspace` · `identity-mismatch` · `migration-lock-timeout` · `migration-failed`. `data.location` 은 `displayDataPath` 로 홈을 `~` 로 줄인 표시용(실행 로그에 그대로 싣지 않는다).
- `displayDataPath(target, deps?)`, `isSafeMigrationName(name)`, `resetWorkspaceDataPreparation()`(시험 — 메모 + 해석기 캐시).
- 상수: `MIGRATION_TOTAL_MAX_BYTES`(512 MiB) · `MIGRATION_ITEM_MAX_BYTES`(256 MiB) · `MIGRATION_MAX_FILES`(5만) · `MIGRATION_MAX_DEPTH`(32) · `MIGRATION_LOCK_WAIT_MS`(60초) · `DATA_DIR_PROBE_TIMEOUT_MS`(3초) · `MIGRATION_MAX_START_RETRIES`(5) · `MIGRATION_LOCK_STALE_MS`(10분) · `MIGRATION_LOCK_HEARTBEAT_MS`(1분) · `MIGRATION_LOCK_NAME` · `MIGRATION_STAGING_PREFIX` · `LEGACY_SESSIONS_TARGET`(`sessions-legacy`) · `LEGACY_CONNECT_LOGS_TARGET` · `DEFAULT_MEMORY_LOG_PATH`. 설정 키가 아니다.

**로직 설명**:
1. `findWorkspaceDataDir` → 작업자 지정 · 중앙 워크트리면 그대로 `none-needed`(만들지 않음). 중앙이면 `mkdir` + `directoryIsWritable` 를 비동기 · 3초 제한으로 시험한다. 실패하면 `volatileFallbackDir`(쓸 수 있으면 `volatile` + 경고, 아니면 `unavailable`, writable=false). 작업공간에는 쓰지 않는다.
2. `ensureManifest` — 없으면 임시 파일 + `link`(대상이 있으면 EEXIST — 덮지 않음)로 만든다. 손상이면 `quarantineCorruptFile` 후 다시. `normalizedRoot` 가 다르면 그 폴더를 쓰지 않고 휘발성 + `identity-mismatch`.
3. `migration.state` 가 끝났고 `retryOnStart` 가 비었으면 `ready`. 이때 `legacyStamp`(항목 뿌리와 `LOG` · `sessions` 맨 위의 크기 · mtime 해시)가 기록과 다를 때만 `scanLegacy` 로 전체 지문을 다시 재고, 다르면 `legacy-changed` 안내.
4. 아니면 `acquireMigrationLock` — 매 바퀴 `breakStaleMigrationLock`(잠금의 pid 가 죽었거나, 이 프로세스 pid 인데 우리가 잡지 않았거나, **mtime 이 10분보다 오래됐으면** pid 가 살아 있어도 rename-claim 으로 넘겨받음 — 옮긴 내용이 판정한 내용과 다르면 되돌림; pid 를 아직 안 쓴 젊은 빈 잠금은 판정하지 않음) 뒤 `acquireFileLock`. 쥔 동안 1분마다 mtime 을 갱신한다(`touchLock`, unref 타이머). 기한이 지나면 `lock-timeout`. 잠금 안에서 manifest 를 다시 읽고(다른 프로세스가 끝냈으면 `ready`), 죽은 pid 의 `.migrating-*` 를 지운다.
5. `scanLegacy` — `buildItems` 의 허용 목록 순서(JSON 9종 → memory → sessions → omc → skills/generated → undo · backups · attachments · browser · comfy → LOG → 구 logs → context-store)로 `planItem`: 뿌리 lstat(링크 → `link`, 종류 불일치 → `unexpected-type`, 데이터 루트 안 → `data-root`), `walkTree`(직접 순회, 이름 정렬, `isSafeMigrationName` 실패 → `unsafe-name`, 일시 파일 무시, 링크 · 특수 파일 건너뜀, `LOG` 는 `isProductLogDir` · `isProductLogName` 만, sessions 는 맨 위 `latest*.json` 만, 깊이 · 파일 수 · 항목 크기 상한), attachments/browser/comfy 의 `nlink>1` 은 `hardlink`, 그 밖의 `nlink>1` 은 `<dev>:<ino>` 를 모아 스캔이 끝난 뒤 `rejectExternalHardlinks` 가 판정한다(복사 대상 안에서 본 수 < 링크 수면 바깥 링크 → 그 파일 `hardlink`, 단일 파일 · context-store 는 항목 전체), context-store 는 `hasLiveWriter`(읽기만 — `foreignMarkerState` + `kill(pid,0)`, 이 프로세스 pid · 판별 실패는 있음)면 `live-writer`. 파일이 없는 항목은 없는 것으로 친다. 전체 상한은 앞 항목부터 채운다. 지문은 받아들인 파일의 `id/rel · size · mtime` 해시.
6. `copyPlans` → `materialize` — 대상이 있으면 `targetMatchesPlan`(`sameContent`: 크기 + mtime 같으면 같음, mtime 만 다르면 64 MiB 이하에서 sha256)으로 원본과 같은지 보고, 같으면 `copied` 에 `alreadyPresent: true`(강제 종료 뒤 재실행), 다르면 `target-exists`. `again` 에서는 트리만 합치는데, 대상에 이미 있는 파일은 **복사하기 전에** 건너뛰고 없는 파일만 복사한다(단일 파일 · context-store 는 합치지 않음). `copyOne`: 직전 재-lstat(같은 ino 의 일반 파일인지), `COPYFILE_EXCL`, EBUSY/EACCES/EPERM 3회 재시도(40/120/300ms), 원천이 사라졌으면 그 파일만 빠짐, 읽기 전용 속성 해제, 원본 mtime 복원. 트리는 스테이징을 통째로 `renameWithRetry`, 파일은 `placeFileNoOverwrite`(`link` → 실패하면 없음 확인 뒤 `rename`). 실패한 항목은 스테이징을 지우고 사유 코드(`busy` · `access-denied` · `disk-full` · `changed` · `io-error`)만 남긴다(오류 원문 · 경로는 싣지 않음).
7. manifest 의 `migration`(`state` · `at` · `appVersion` · `runs` · `sourceFingerprint` · `sourceStamp` · `copied` · `skipped`(최대 200) · `excluded` · `retryOnStart`)을 `writeJsonAtomic` 으로 쓰고 잠금을 푼다. 재시도 회차(`retryOnStart` 만)는 처음 기록과 지문을 유지한다.

**의존**: `AtomicFile`(`acquireFileLock` · `directoryIsWritable` · `quarantineCorruptFile` · `renameWithRetry` · `writeJsonAtomic` — `localFallbackPath` 는 쓰지 않는다), `WorkspaceDataPaths`, `RunMutationTracker.isProductLogName`(S2 에서 export), `CompressionLedger.foreignMarkerState`.

**시험**: `test/workspace-data-migration.test.ts`(28건 — 형식이 어긋난 manifest 기록, 검토 M2 · M3 · M4 · M6 후속 포함) — 복사 매트릭스(정확한 파일 집합) · 세션 미채택 · trust 미복사 · 멱등 · 스테이징 + 방금 죽은 잠금 복구 · 젊은 산 잠금 → lock-timeout(writable=false + 휘발성 경로, 메모 안 함, 재시도는 중앙) · 3시간 된 잠금 + 살아 있는 무관한 pid → 즉시 이주 · 자식을 복사 도중 SIGKILL 한 뒤 재실행(오경보 없음) · `again` 복사 1회 · 바깥/안쪽 하드링크 · 자식 3개 동시(1회 복사) · 링크/정션/심볼릭 · `.connect-code` 정션 · LOG 사용자 파일 · memory 기본값 · 상한 · EBUSY/읽기 전용 · 홈 작업공간 · 중앙 워크트리 · 쓰기 불가(작업공간 트리 해시 동일) · 없는 드라이브 · 지문/`again` · context-store 작성자 · 악의적 트리 4종 · 이름/표시 도우미 · 정체성 불일치. `test/heavy/workspace-data-migration-heavy.test.ts` — 10만 개 파일(운영 상한). 도우미 `test/support/legacyWorkspaceFixture.ts`(`makeScratch` · `buildLegacyWorkspace` · `treeHash` · `listFiles` · `deadPid`).

## Plan 130 §12 C-03 — 목적별 forced tool-choice 추론 제한 (v8.3.9)

`ConversationRuntime.run`의 `inferredToolChoice` 계산이 `request.toolChoice ?? inferToolChoiceForPrompt(request.prompt)`에서, prompt 기반 추론을 `runPurpose === undefined || runPurpose === "normal"`일 때만 적용하도록 바뀌었다(`allowPromptToolChoiceInference`). 내부 orchestration run — `plan-decomposition`/`plan-phase`/`ambiguity-gate`/`goal-iteration` — 은 caller가 명시적으로 넘긴 `request.toolChoice`(예: plan_decompose의 named tool, plan-phase의 `forceProgramTool → "required"`)만 따르고, objective 텍스트에 삽입된 "프로젝트/상태/확인" 같은 단어로 forced `tool_choice`를 켜지 않는다. 이 암묵적 강제가 thinking-mode OpenAI-compatible 서버의 400을 유발하던 근본 원인이었다. VSIX/CLI 공유 runtime이라 두 호스트에 동일 정책이 적용된다.

## 9회차 R9-2 — lease 사이드카를 락 안에서 지운다 (2026-08-23)

**`AtomicFile.lockedDeleteWithFallback(state, decide, fallback)` (신규).** `decide`가 락 안에서
돌고, 참이면 **같은 락 안에서** `unlink`한다. 기존 `lockedMutateJsonWithFallback`은 쓰기로만
끝날 수 있어서, 파일을 없애려는 호출자는 락을 놓은 뒤 unlink해야 했다. 그 창이 문제다 —
run lease에서는 A가 해제, B가 획득, A의 뒤늦은 unlink가 B의 lease를 지우고, 다음 독자는
"lease 없음"을 보는데 B는 자기가 들고 있다고 믿는다. **두 호스트가 한 세션을 몬다.**
acquire·renew가 같은 락을 잡으므로 판정과 삭제를 그 안에서 하면 끼어들 자리가 없다.
없는 파일은 성공으로 친다(호출자가 원한 사후 상태가 "없음"이다). fallback 조건은 형제
함수와 동일 — **권한 오류만** 위치를 옮긴다("이 시도가 실패했다"와 "이 위치를 못 쓴다"의 구분).

**`releaseSidecarLease`가 파일을 지운다.** 읽는 쪽은 한 줄도 바뀌지 않는다: `readSidecar`가
ENOENT를 "lease 없음"으로 읽으므로 비운 파일이 뜻하던 것과 같은 값이다. 세션당 127바이트
파일이 영원히 남던 것이 사라진다(실측 2026-08-23: 진짜 세션 1개에 lease 파일 190개, 그리고
그 디렉터리가 `listSessionsInDir`가 훑는 바로 그 디렉터리다).

**`FileSessionStore.deleteById` / `removeArchive`가 사이드카를 함께 지운다.** 세션 파일이
사라지면 그 사이드카를 이름 부르는 코드가 더는 없고, release 경로는 **무언가 실행 중인**
세션의 lease만 지울 수 있다 — 그래서 삭제된 대화의 사이드카는 영구 고아가 됐다.
best-effort다: 사이드카를 못 지운다고 사용자가 이미 요청한 삭제를 실패시키지 않는다.

**R9-1의 가드는 그대로 둔다.** 이 변경이 그것을 대신하지 않는다 — 이미 쌓인 파일들과,
release 없이 죽은 런이 남기는 사이드카(TTL로 회수되지만 파일은 남는다)가 계속 있다.
새로 쌓이는 것을 멈추는 것이 이번 변경의 범위다.

**테스트가 고정하는 것.** `run-lease-sidecar.test.ts`가 release와 acquire를 `Promise.all`로
30회 경합시키고 **"B가 lease를 얻었다면 B의 lease가 디스크에 있다"**를 확인한다. 락 밖에서
지우는 설계와 안에서 지우는 설계를 가르는 유일한 불변식이며, 한 번에 재현되지 않는 경합이라
반복한다.

## Plan 167 독립 리뷰 후속 — 세션 · 압축 입구 · 하위 작업자 (2026-10-23)

- **`/compact` 와 계획 단계 경계 압축의 창(M-10)**: `FileSessionStore.compact` 의 `SessionCompactDeps` 에 선택 필드 `learnedMaxTokens` · `serverWindowTokens` 가 더해져 `runContextPreflight` 로 넘어간다. 값은 `lookupKnownWindowBounds`(`KnownWindowBounds.ts` — 캐시 조회만, 탐침 없음, `02-context-compaction.md`)가 채우고, 호출처는 `SlashCommandRegistry` 의 `/compact`(압축과 `contextWindow` 게이지 이벤트가 같은 창)와 `PlanOrchestrator` 의 단계 경계 압축(옵션 `secrets?: ApiKeyStore` 를 받아 캐시 키의 인증 지문을 만든다)이다. 종전에는 둘이 서버 값 없이 "window 200000" 으로 판단했다.
- **`isRealUserTurn` 과 goal 프롬프트(M-2)**: `GoalPrompt.ts` 가 `GOAL_PROMPT_HEADER`(회차 프롬프트의 첫 줄 표지)와 `isGoalIterationPrompt`(머리말 이전에 저장된 옛 `Goal: …` 모양도 인식 — 기존 세션 호환)를 내보내고 `SyntheticTurn.isRealUserTurn` 이 그것을 사람 턴에서 뺀다. 안 그러면 `/goal` · ralph 회차 프롬프트가 압축의 마지막 앵커 · 꼬리 보호에서 사람의 최신 지시로 오인됐다. `GoalRuntime` 은 사건 기록에는 예전처럼 `Goal:` 줄을 남긴다.
- **`Session.sessionTitle`(L-12)**: 이름이 없는 대화의 파생 제목이 첫 **사람의** 질문에서 나온다 — 엔진이 지은 user 턴(합성 · 훅 문맥 · 계획 단계 · goal 회차)은 건너뛰고, 압축 앵커면 머리말을 벗긴 원문을 쓴다(종전에는 `[Original request — …]` 가 제목이 됐다). `hasUserMessage` · `countDisplayMessages` 는 그대로다.
- **하위 CLI 작업자 env(`SubagentRunner.subagentPacingEnv`)**: 부모 설정이 기본과 다를 때만 싣는다 — `CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE=false`(서버 계측을 껐을 때), `CONNECT_CODE_CONTEXT_WINDOW_PRE_SEND_GATE=warn`(게이트를 warn 으로 뒀을 때), `CONNECT_CODE_GENERATION_SPLIT_INLINE_THINK=off`(선두 `<think>` 분리를 껐을 때, L-13(2)), `CONNECT_CODE_CONTEXT_WINDOW_PROTECT_LAST_MESSAGES=<n>`(꼬리 최소 메시지 수가 기본 4 와 다를 때, M-14). 기본이면 싣지 않아 종전과 같다.

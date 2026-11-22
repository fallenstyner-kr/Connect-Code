# Engine Runtime — Plan & Goal

`src/engine/runtime/`에서 `/plan-execute`와 `/goal` 슬래시 명령이 동작하는 기반이 되는 14개 파일을 다룬다. `PlanOrchestrator`는 `PlanStore`가 들고 있는 `PlanRecord.phases`를 한 번에 하나씩(`step()`) 실행하는 상태 기계이고, `PlanGraph`/`PlanGraphNodes`/`PlanGraphBackend`/`PlanGraphCheckpointer`가 그 phase 그래프의 조회·검증·스케줄링 백엔드 선택·체크포인트 영속화를 각각 나눠 맡는다. `GoalRuntime`은 phase 분해 없이 objective 하나를 iteration 단위로 반복 실행하는 goal의 등가 엔진이고, `PendingGate`는 두 엔진의 일시정지 사유별 approve/resume 허용 규칙을, `AmbiguityGate`는 plan/goal 생성 전 objective 모호성을 질문으로 보강하는 선행 게이트를 정의한다. `WorkflowStore`는 이 실행 객체들을 가리키는 상위 워크플로 레코드의 저장소다. phase/goal 루프 자체의 흐름도 수준 설명은 `explan/loops/plan-execute.md`·`explan/loops/goal.md`를 참고하고, 이 문서는 각 파일의 함수/클래스 API와 파일 내부 로직에 집중한다.

### `src/engine/runtime/PlanOrchestrator.ts`

**역할**: `/plan-execute`의 핵심 실행기. `step()` 호출 1회마다 계획의 준비된(ready) phase 하나를 골라 LLM 턴을 돌리고, 그 결과에 따라 phase/plan 상태를 `pending → running → completed/failed/paused`로 전이시킨다. plan 자체를 만들지는 않는다 — 분해(decompose)는 `PlanStore.decomposePlan`/`salvagePhasesFromText`나 `plan_decompose` 도구(범위 밖 `extraTools.ts`)가 만든 `PlanRecord`를 넘겨받아 실행만 담당한다.

**주요 export**:
- `DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES = 5` — `plan.maxConsecutivePhasePauses`가 없을 때(L-01) 쓰는 안전 기본 cap.
- `type PlanPauseKind = "recoverable" | "user-gate" | "budget"` — 이번 `step()` 호출이 왜 paused로 끝났는지 분류. `recoverable`은 드라이빙 루프(`runPlanLoop`, 범위 밖)가 cap 안에서 자동 재시도, `user-gate`/`budget`은 즉시 반환(사람의 개입 필요).
- `type PlanRetryDisposition = "retry-now" | "retry-later" | "user-gate" | "budget" | "none"` — `pauseKind="recoverable"`를 더 세분화(F-05, Plan119): 같은 드라이브에서 즉시 재시도할 가치가 있는지(`retry-now`)와 명시적 resume이 필요한지(`retry-later`)를 구분. `"none"`은 사용자 abort(일시정지 cap을 소모하지 않음).
- `interface PlanStepResult { plan: PlanRecord; phase?: PhaseRecord; message: string; pauseKind?: PlanPauseKind; retryDisposition?: PlanRetryDisposition }`
- `interface PlanRuntimeFactoryContext { runId: string; mutationCheckpoint: (event: MutationCheckpointEvent) => Promise<void> }`
- `type PlanRuntimeFactory = (context?: PlanRuntimeFactoryContext) => Promise<{ runtime: ConversationRuntime; session: SessionRecord }>`
- `interface PlanStepOptions { ... }` — `step()`의 동작을 구성하는 옵션 묶음. 핵심 필드: `workspaceRoot`, `emit`, `graphCheckpointPath`, `graphBackend: PlanGraphBackendStatus`, `allowUnverifiedAutoComplete`(기본 false — verifier 없으면 자동완료 대신 리뷰 대기), `runtimeFactory`, `executionJournal`, `approveReview`(명시적 `/plan-execute approve`), `abortSignal`, `requireUserReviewBeforeNextPhase`, `decisionPolicy: "auto"|"ask"|"always"`, `decisionScoreThreshold`(기본 0.65), `questionHandler`, `allowClarifyingQuestions`(Plan99, 라이브 질문 핸들러가 있을 때만), `model`, `graphTraceEvents`, `preferredPhaseId`(명시적 phase 지정 resume), `forceToolChoice`/`noToolRetryAttempts`(Plan71, program phase의 나레이션-only 재시도), `completionVerification`, `contextWindow`/`activeProfile`/`maxOutputTokens`(phase-boundary telemetry/압축용), `driveLedger?: DriveRecoveryLedger`.
- `class PlanOrchestrator`
  - `constructor(store: PlanStore, options: PlanStepOptions = {})`
  - `async step(plan: PlanRecord): Promise<PlanStepResult>` — 메인 진입점(아래 로직 설명).
  - (private) `emit(plan, phase, status, message): void` — `buildPlanRuntimeEvent()`로 감싸 `options.emit`에 전달.
  - (private) `warnGraphBackendFallback(plan): void` — `options.graphBackend?.degraded`가 참이고 아직 같은 메시지를 이벤트로 남기지 않았으면 1회 경고 이벤트 발행.
  - (private) `async runCompletionGate(plan, phase): Promise<PlanStepResult | undefined>` — 프로젝트 공통 completion verifier(`runConfiguredCompletionVerifier`)를 실행해 실패 시 phase failed/plan paused(`recoverable`)로 만든 `PlanStepResult`를 반환, 비활성/통과 시 `undefined`(호출자가 계속 진행).
- `function looksLikeRestatedObjective(objective: string, response: string): boolean` — `decision` phase가 objective를 거의 그대로 되풀이했는지 판정(R-3, Plan74). objective 앞 80% "stem"이 응답에 그대로 포함되고 응답 길이가 objective의 2.5배 이하일 때만 true(과탐 방지를 위한 보수적 기준).
- `function buildNoToolRetryPrompt(basePrompt, attempt, maxAttempts): string` — no-tool 재시도용 escalated 프롬프트("도구를 반드시 호출하라"만 덧붙임).
- module-private `function markInterruptedReplyBeforeRerun(session): void` — 단계 실행을 다시 보내기 **직전**, 기록 끝이 `interrupted: true` assistant(모델 서버 오류로 멈춘 단계의 받은 글 — 데스크톱이 단계 런타임에도 `keepInterruptedReply` 를 넘긴다)면 그 뒤에 `RUN_INTERRUPTION_MARKER_PREFIX` 로 시작하는 중단 표식(system)을 넣는다(종합 QA 2026-10-17, 4차 검토 M-4). 즉시 재시도(`retry-now`)와 이어 쓰기는 같은 단계 프롬프트를 곧바로 다시 보내 모델이 표식 없이 자기 잘린 답을 끝난 답처럼 읽었다. 보내기 직전에 넣어야 표식 바로 뒤가 그 프롬프트(user)라 어댑터가 표식을 제자리에 둔다. 옵션이 없는 호스트(CLI · VS Code)에서는 아무 일도 하지 않는다.
- Windows 에서 단계 검증기(`runVerifier`)가 하드 데드라인에 걸리면 `killWindowsDescendants([{ pid, spawnedAtMs, liveHandle: holdsLiveChildHandle(child) }])` 로 정리한다(종합 QA 2026-10-17, J-G — 아직 쥔 핸들의 뿌리는 생성 시각 확인 없이 `taskkill /PID <pid> /F` 로 뿌리만 kill(7차에서 `/T` 를 뺐다, 자손은 스냅숏 경로), 07-tools 참고). CompletionVerifier · GoalRuntime 도 같은 자리가 같다.
- 클래스 안에서만 쓰이는 module-private `async function runVerifier(command: string, workspaceRoot: string, threshold = 0.65): Promise<{ ok: boolean; output: string }>` — `phase.verifierCommand` 실행기(export되지 않음). **주의**: `GoalRuntime.ts`에도 이름이 같은 **exported** `runVerifier`(시그니처가 다름: `timeoutMs`/`maxOutputBytes`를 받고 `configured` 필드가 있는 결과 반환)가 있다 — 서로 다른 파일의 별개 함수이며 재사용 관계가 아니다.

**로직 설명**: `step()`은 다음 순서로 진행한다.
1. `warnGraphBackendFallback` → `plan.status !== "running"`이면 조기 반환 → `validatePlanGraph(plan)`이 invalid면 plan을 `failed`로 만들고 반환.
2. `plan.stepCount`를 증가시키고 `MAX_PLAN_STEPS`(=100, 비export 상수)를 넘으면 실패. `plan.tokenBudget` 소진 시 `pauseKind="budget"`으로 일시정지. `plan.consecutivePhasePauses`가 `plan.maxConsecutivePhasePauses ?? DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES`에 도달했으면 실패(무한 일시정지 루프 차단, L-01).
3. `PlanGraph`를 만들고 phase를 고른다: `options.preferredPhaseId`가 준비된 phase 중에 있으면 그것을, 아니면 `graphBackend.active==="langgraph"`면 `criticalPathPhase()`, 그 외엔 `nextReadyPhase()`. 준비된 phase가 하나도 없으면 — 미완료 phase가 남아있으면 의존성 교착으로 `paused`(`pauseKind="user-gate"`, 재시도해도 같은 결과이므로 자동재시도 대상 아님), 없으면 plan `completed`.
4. 선택된 phase가 이미 review 체크포인트 상태(`paused`+`pendingReviewApproval`)인 경우를 최우선 분기로 처리한다: `options.approveReview`가 true면 LLM 턴을 다시 돌리지 않고 phase를 바로 `completed`로 확정(Plan106 R-2, "phase-1 무한반복" 버그 방지); `approveReview`가 없으면 그대로 paused를 유지하며 `/plan-execute approve` 안내 메시지만 갱신. 다음으로 `phase.workEvidence?.failureAfterWork`(작업은 성공했는데 그 후 턴이 실패한 phase, Plan124 R-04/V-04)를 review 체크포인트로 전환한다(플래그를 1회 clear하고 `pendingReviewApproval=true`) — 이 두 분기에도 안 걸리면 phase를 `running`으로 되돌려 LLM 턴을 재실행한다.
5. `options.runtimeFactory`가 있으면 LLM 페이즈 턴을 실행한다. `buildPlanPrompt()`로 기본 프롬프트를 만들고, program phase에서 `forceToolChoice`가 켜져 있으면 `toolChoice:"required"`를 강제한다. 최대 `noToolRetryAttempts`(program phase만)회까지 "나레이션만 하고 도구를 안 부름"을 감지해 `buildNoToolRetryPrompt()`로 재시도한다. 매 attempt 안에서 런타임이 낸 continuation(빈 응답 등)을 최대 1회(`maxPhaseContinuationAttempts`, F-04 Plan119)만 추가로 받아들이되, `toolSuccessCount>0 && stopReason==="empty_response"`(성공적 tool 후 침묵, Plan75/124 F-06)면 continuation 없이 완료로 간주한다. `forwardRuntimeEvent`가 매 이벤트마다 `toolCallCount`/`toolSuccessCount`(`NON_IMPLEMENTATION_TOOLS`에 속한 읽기전용/신호 도구는 제외)/`toolErrorCount`(`softBlock: true`인 `tool-error` — 예산 밖의 쓰기 신선도 거절 — 은 계획 이벤트에만 남기고 `toolErrorCount` · `lastToolFailure`에 넣지 않는다, 1.6.48 회귀 · 검토 LOW-2)/`phaseSignal`(`phase_status` 결과의 already_satisfied\|blocked)/`lastToolFailure`/`permissionRefusalCount`(시도마다 0부터)를 누적한다. 프롬프트를 만든 직후 `phase.budgetExhausted`·`phase.budgetExtensions`를 지운다(재개 안내는 한 번만, 연장 횟수는 실행마다 새로).
5-1. **진척 기반 반복 예산 연장**(종합 QA 2026-10-17, 단계마다 멈춤): 런이 `stopReason==="max_iterations"`로 끝났고 그 런에서 구현 도구가 하나 이상 성공했고(진척) 거부가 없었으며 중단 신호가 없으면, 같은 런타임 · 같은 세션으로 `buildBudgetExtensionPrompt()`(`Continue phase: <id> - <title>` · `extension k/3` · `budgetContinuationLines(이미 바꾼 파일)`) 런을 하나 더 돌린다. 최대 `PHASE_BUDGET_MAX_EXTENSIONS`(3)회, 매번 `Phase <id>: iteration budget N reached with progress — continuing (extension k/3).` 이벤트와 `phase.budgetExtensions=k`를 남긴다. `consecutivePhasePauses`는 올리지 않는다. 이어 간 런들의 `successfulMutationCount`/`mutatedFiles`를 합쳐 `runResult`를 덮는다(마지막 런만 보면 앞 쓰기가 증거에서 빠진다). 마지막 런도 진척 중에 상한에 닿고 연장을 다 썼으면 `budgetExhausted=true` — 아래 ①에서 원인을 말하며 멈춘다. 런타임을 새로 만들지 않으므로 호스트의 단계별 추적기(데스크톱 `startPhase`)도 단계마다 하나 그대로다.
   독립 검토 후속(같은 날): (a) **진척 = 확인된 변경** — 첫 런은 바꾼 경로가 하나라도 있을 때, 연장 런은 단계의 변경 목록에 없던 경로를 바꿨거나 이미 바꾼 파일의 내용 지문(`digestFiles` — sha1, 200개 · 8MB 넘으면 크기+수정 시각)이 달라졌을 때만. 읽기 전용 bash · MCP · 캐시 재생 · 같은 내용 덮어쓰기 · 경로 없는 변경은 진척이 아니다. (b) 횟수는 `phase.budgetExtensions` 에서 이어 센다 — 명시적 재개 · retry-phase 만 지운다. (c) 연장 앞에서 `tokensUsed + 이번 단계 토큰 >= tokenBudget` 이면 더 잇지 않고 `tokenBudgetStop`(pauseKind `budget`, 문구가 `plan.planTokenBudget` 을 말한다). (d) `phaseSignal` 이 있으면 잇지 않는다. (e) 연장 런도 첫 런과 같은 `acceptContinuations(successBaseline)` 이어 쓰기 규칙을 쓴다. (f) 연장마다 `driveLedger.record("phaseRetries")` · 계획 저장(`store.save`) · 계획 `running` 이벤트(연장 문구) — 장시간 무정지 구간의 저장 · 가시성 경계다(세션 저장은 단계 경계와 마찬가지로 호스트가 명령 끝에서 한다). (h) **총량 상한**(1.6.48 회귀 측정 qa-b): `runtime.phaseIterationCeiling`(plan-phase 런타임에 `createRuntimeEnvironment`가 단계 상한으로 줄이기 **전**의 `runtime.maxIterations`를 싣는다)이 있으면 `phaseIterationsUsed`(처음 런 + 연장 런 `iterations` 합) + 다음 런 크기 > 그 값일 때 잇지 않고 `iterationCeilingStop` — `budgetExhausted=true`, 문구 `Phase paused while still making progress: the phase used N iterations in R run(s), and another run of up to B iterations would exceed runtime.maxIterations (M) — resume to continue with a fresh budget (/plan-execute resume <id>), or raise runtime.maxIterations / split the phase.`(대개 아직 닿지 않았고 "다음 런이 넘는다"가 사실이다 · `run`/`runs` 단복수 — 검토 LOW-1) 런타임에 부분 예산을 줄 수 없으므로 런 단위로 판단한다. 기본값(198 · 40)은 40×4=160이라 종전과 같고, 999 · 500 은 연장 없이 500에서 멈춘다(1.6.47과 같은 지점). 값을 모르는 런타임(시험의 가짜)은 횟수 상한만 본다. (g) 완료 판정의 "도구 성공 뒤 침묵"(Plan 75)과 빈 답 판정은 **마지막 런 자신의** 도구 성공(`lastRunToolSuccess`)으로 본다 — 연장 런이 아무것도 안 하고 빈 답으로 끝나면 완료가 아니라 failure-after-work 멈춤이다.
5-2. **라운드 카운터**(2026-10-21, 사용자 요청 — "라운드당 반복 · 도구 호출 회수로 적용", `test/plan-phase-round-counters.test.ts`): `step()` 이 런타임을 받은 직후 `RoundCounters` 하나(`toolCallCountByName` · `toolFailureCountByName` · `testBuildFailureTotal` · `testBuildFailureAbsolute`(2026-10-30) · `consecutiveToolFailures` · `iterationsBefore`)를 만들어 이 step 의 run() 호출 **전부**(첫 시도 · no-tool 재시도 · `acceptContinuations` 이어 쓰기 · 5-1 연장)에 `roundCounters` 로 넘긴다 — 도구별 호출 상한 · 실패 예산이 연장 횟수만큼 커지지 않고, 화면 반복 번호가 단계 안에서 이어진다(런타임 쪽은 `01-conversation-core.md`). 새 `step()` = 새 라운드: 다음 단계와 **retry-now**(같은 단계 즉시 재시도)는 0 부터 센다(결정 D3 — 이어받으면 상한에 걸린 단계가 재시도 첫 호출에서 다시 멈춘다; 무한 재시도는 `consecutivePhasePauses` · hardBound · `phase.recovery` 가 막는다). 계획 전체 안전장치(stepCount/stepBudget · consecutivePhasePauses · 토큰 · hardBound · budgetExtensions · recovery · passes · 반복 텍스트)와 세션 상태(쓰기 신선도 · mutationRevision · 승인 기억)는 건드리지 않는다. **D6**: `forwardRuntimeEvent` 가 `error` 이벤트 중 호출 상한 문장(`TOOL_CALL_LIMIT_STOP` — `in this phase` · `in one run`)을 `lastCallLimitStop{runId, message}` 로 기억하고, 그 run() 의 `tool_error` 멈춤이면 문구를 `Phase paused: LLM turn ended with tool_error (a tool reached its call limit — no tool failed and this is not a provider problem). <상한 문장 — 설정 키 포함>` 로 바꿔 계획 이벤트 · emit · step 반환 메시지에 싣는다(예전: lastToolFailure 가 비어 "a tool kept failing and its retry budget was exhausted"). 문장 끝에 ` Resume to continue with a fresh count (/plan-execute resume <id>).`. ko 규칙은 `runtimeMessages.ts`. **상한 멈춤은 이어 가기다**(독립 검토 HIGH-1): `callLimitStop` 이면 `workEvidence.failureAfterWork` 를 세우지 않고 `phase.budgetExhausted=true` — 반복 예산 소진과 같은 길이라 재개가 검토 게이트(4.의 failureAfterWork 분기, 런 0)가 아니라 이어 가기 프롬프트(`budgetContinuationLines` — "iteration budget or a tool-call limit")와 새 라운드로 돈다; `retryDisposition` 은 `runResult.failureAfterWork` 로 계산해 변경 뒤면 그대로 retry-later(즉시 반복 없음). 실패 예산(이름별 3 · 연속 20 · test/build 5/15/60)으로 멈춘 것은 진짜 실패라 지금처럼 검토 게이트로 간다. **test/build 상한 멈춤의 문구**(2026-10-30): `forwardRuntimeEvent` 가 `TEST_BUILD_LIMIT_STOP`(`^Test/build failures reached the limit:`) 문장을 `lastTestBuildLimitStop{runId, message}` 로 기억하고, 그 run() 의 `tool_error` 멈춤이면 `Phase paused: test/build commands kept failing and reached the test/build failure limit — this is not a provider problem. <런타임 문장><Last tool failure: …> Next: …` 로 말한다(`namesCause` 에 넣어 계획 기록 "last:" 와 step 반환 메시지에도 싣는다). 끝의 `Next: …` 는 retry-later(변경 뒤 — 사람을 기다림)일 때만이고, retry-now(변경 없음 — 엔진이 곧바로 다시 돎)면 ` No files were changed, so the phase is retried automatically.`(호출 상한 D1 관례). ko 규칙은 두 끝을 모두 받고, 도구 실패 원문 안의 " Next: " 에서 잘리지 않게 끝을 `Next: /plan-execute` 로 고정한다. 처분은 바꾸지 않는다 — `failureAfterWork` · retry-later · 이어 가기 표시 없음 그대로. **이어 가기 표시와 재개 문장은 사람을 기다릴 때만**(최종 VS Code QA D1): `callLimitWaitsForResume = callLimitStop && retryDisposition === "retry-later"`(= 파일을 바꾼 뒤의 멈춤)일 때만 `phase.budgetExhausted=true` · ` Resume to continue …`; 파일을 바꾸지 않은 상한 멈춤은 retry-now 라 엔진이 곧바로 새 step() = 새 라운드로 다시 돌므로 표시를 세우지 않고(웹뷰 · 데스크톱이 [이 단계 이어서]/[승인] 을 그리지 않는다) 문장 끝은 ` No files were changed, so the phase is retried automatically with a fresh count.`(ko 규칙 따로). 실측(검토 프로브, 기본 설정 · 읽기 300 · 쓰기 100 · bash 20 단계): 고치기 전 첫 드라이브가 `read_file` 101번째에서 멈춘 뒤 재개 두 번 모두 런 0 · "waiting for review approval" → 고친 뒤 재개가 이어 가 두 번째 재개에서 완료(대본 421 요청을 한 번씩만 씀 — 라운드 카운터 없는 옛 동작과 같은 지점).
6. LLM 턴이 끝난 뒤 여러 완료/일시정지 게이트를 **순서대로** 검사한다(먼저 매치하는 것이 승리): ① 빈/불완전 응답(`!success` 또는 성공 tool 없이 빈 텍스트, 단 tool-then-silent·signal-then-silent는 예외) → `pauseKind="recoverable"`, `retryDisposition`을 계산(사용자 abort→`none`, 연장까지 다 쓴 예산 소진(`budgetExhausted`)/first-token timeout/context-overflow/failure-after-work/반복되는 mid-stream timeout→`retry-later`, 그 외→`retry-now`)하고 `phase.workEvidence`/`phase.recovery`(`recordPhaseRecoveryAttempt`+`failureFingerprint`)를 갱신. `budgetExhausted`면 `workEvidence.failureAfterWork`를 세우지 않고(재개가 검토 게이트가 아니라 이어 가기가 되게) `phase.budgetExhausted=true`, 멈춤 문구(토큰 예산 → 총량 상한(5-1 (h)) → 아래 순으로 고른다) `Phase paused: the phase used its iteration budget (N × runs runs, plan.phaseMaxIterations) while still making progress — resume to continue with a fresh budget (/plan-execute resume <id>), or raise plan.phaseMaxIterations / split the phase.`를 계획 이벤트 · emit · step 반환 메시지에 모두 싣는다; ② `phaseSignal==="blocked"` → `user-gate`; ③ `phaseSignal==="already_satisfied"`인데 mutation도 verifier도 없음 → review 체크포인트로 일시정지; ④ program/documentation phase가 tool 성공 0회(나레이션-only, Plan68/74) → `recoverable`; ⑤ verification phase가 성공 0회인데 tool 실패는 있음(Plan127 D-01, "모든 체크가 실패했는데 검증됨" 차단) → `recoverable`; ⑥ program/documentation phase가 강제 재시도 후에도 tool 프로토콜을 이탈(`failureKind==="no-tool"`, Plan127 D-03) → `recoverable`; ⑦ decision phase가 objective를 되풀이(`looksLikeRestatedObjective`) → `recoverable`; ⑧ 연속 phase가 동일한 최종 텍스트를 반복(NA-2, `lastPhaseFinalText`/`repeatedPhaseTextCount`) → `recoverable`. 이 게이트들을 모두 통과하면 실제 완료 정책으로 넘어간다.
7. 완료 정책: `decisionPolicy==="always"`면 무조건 review 체크포인트로 일시정지; `phase.verifierCommand`가 있으면 module-private `runVerifier()`로 검증하고 실패 시 phase `failed`+plan `paused`, `policy==="ask"`면 `questionHandler`로 확인(거부/핸들러 없음 → `user-gate`); verifier도 없고 `!allowUnverifiedAutoComplete`면 review 체크포인트로 일시정지(Plan124 F-01, "이미 no-op 가드를 통과했으니 순수 승인 대기"). 이 phase가 완료되면 plan 전체가 끝나는 경우에만(`wouldCompletePlan`) `runCompletionGate()`(프로젝트 공통 verifier)를 추가로 통과시킨다 — 중간 phase마다 전체 빌드/테스트를 돌리면 정상적인 "일시적으로 깨진 중간 상태"에서 false failure가 나기 때문(Plan80 §11-G).
8. 성공 확정 시 phase `completed`, `consecutivePhasePauses` 리셋, `plan.currentPhaseId` 갱신, `PlanGraphCheckpointer`로 체크포인트 저장. `contextWindow`/`activeProfile`/`maxOutputTokens`가 설정돼 있고 이번 phase에서 LLM 턴이 돌았으면(`phaseSession` 존재) `computePhaseBoundaryTelemetry()`로 phase 경계 텔레메트리를 기록하고, `contextWindow.compaction.phaseBoundary`가 켜져 있으면 `runContextPreflight(..., forceCompact:true)`로 phase 경계 강제 압축을 수행한다(§3.9, Plan121). 모든 phase가 끝나면 plan `completed`, 아니면 `requireUserReviewBeforeNextPhase`가 켜져 있을 때만 다음 phase 전에 일시정지.

### `src/engine/runtime/PlanGraph.ts`

**역할**: 하나의 `PlanRecord`를 감싸 phase 그래프 위에서 "다음 실행할 phase"를 고르고 plan 상태를 재계산하는 얇은 파사드 클래스. 저수준 술어는 `PlanGraphNodes.ts`에 위임한다.

**주요 export**:
- `interface PlanGraphCheckpoint { id: string; currentPhaseId?: string; completedPhaseIds: string[] }`
- `class PlanGraph`
  - `constructor(private readonly plan: PlanRecord)` — `plan` 참조를 그대로 보관(복사하지 않음).
  - `nextReadyPhase(): PhaseRecord | undefined` — `readyPhases()[0]`(선언 순서 우선).
  - `readyPhases(): PhaseRecord[]` / `blockedPhases(): PhaseRecord[]` — `PlanGraphNodes`의 동명 함수에 위임.
  - `advance(): PlanRecord["status"]` — `nextPlanStatus(plan)`으로 `plan.status`를 재계산하고 `plan.currentPhaseId`를 다음 ready phase로 갱신한 뒤 새 status를 반환.
  - `checkpoint(): PlanGraphCheckpoint` — `checkpoint-<Date.now()>` id로 현재 진행 상태 스냅샷 생성.
  - `criticalPathPhase(): PhaseRecord | undefined` — LangGraph 백엔드 전용 스케줄링(§`PlanGraphBackend`). ready phase가 둘 이상이면, 완료 시 가장 많은 다운스트림 작업을 해제하는(transitive dependents 최다) phase를 고른다. 동률은 선언 순서(=`nextReadyPhase`와 동일 결과)로 결정. 선형 plan에서는 `nextReadyPhase()`와 완전히 같은 phase를 고른다 — 이득은 분기하는 DAG 형태의 plan에서만 나타난다.
  - `topology(): string` — 각 phase를 `id [kind:status] title <- dep1,dep2`(의존성 없으면 `start`) 한 줄씩으로 렌더링한 디버그용 문자열. plan에 phase가 없으면 `"(empty plan: no phases)"`.

**로직 설명**: `PlanGraph`는 자체 상태가 없는 뷰 — 생성자에 주입된 `plan` 참조를 그대로 공유하므로 `advance()`가 `plan.status`/`plan.currentPhaseId`를 직접 변형한다. `criticalPathPhase()`의 내부 `countDownstream(id)`는 각 phase id의 다운스트림 개수를 `downstream` Map에 메모이즈하며 재귀 계산하는데, `validatePlanGraph()`(PlanGraphNodes.ts)를 거치지 않고 호출된 경우를 대비해 `visiting` Set으로 순환을 조기 종료(그 지점에서 기여도 0)시켜 무한 재귀를 막는다.

### `src/engine/runtime/PlanGraphNodes.ts`

**역할**: `PlanRecord`/`PhaseRecord` 그래프에 대한 순수 함수(상태 없음, I/O 없음) 모음 — 검증, 준비 상태 판정, 다음 plan 상태 계산. `PlanGraph`와 `PlanOrchestrator`가 그대로 재사용하는 저수준 술어 계층이다.

**주요 export**:
- `interface PlanGraphValidation { ok: boolean; issues: string[] }`
- `function validatePlanGraph(plan: PlanRecord): PlanGraphValidation` — 각 phase의 `dependsOn`이 (1) 존재하는 phase id를 가리키는지, (2) 자기 자신을 가리키지 않는지 확인하고, DFS(`visit`, 상태 `"visiting"`\|`"done"`)로 의존성 순환을 탐지해 `Cycle detected: a -> b -> a` 형태의 issue를 만든다. `PlanOrchestrator.step()`이 매 호출 시작 시 호출해 invalid면 plan을 즉시 `failed` 처리한다.
- `function dependenciesSatisfied(plan: PlanRecord, phase: PhaseRecord): boolean` — `phase.dependsOn`의 모든 id가 plan 안에서 `status==="completed"`인지.
- `function readyPhases(plan: PlanRecord): PhaseRecord[]` — status가 `"pending"` 또는 `"paused"`(재시도 대상 포함 — `/plan-execute resume`이 수동 JSON 편집 없이 재실행할 수 있도록)이면서 의존성이 충족된 phase 목록.
- `function blockedPhases(plan: PlanRecord): PhaseRecord[]` — status `"pending"`인데 의존성이 미충족인 phase 목록.
- `function completedPhaseIds(plan: PlanRecord): string[]`
- `function nextPlanStatus(plan: PlanRecord): PlanRecord["status"]` — 우선순위: 어떤 phase든 `"failed"`면 `"paused"`; 전부 `completed`\|`skipped`면 `"completed"`; ready phase가 있으면 `"running"`; 그 외 `"paused"`.

**로직 설명**: `readyPhases`가 `"paused"` 상태도 포함하는 것이 핵심 설계다 — `PlanOrchestrator.step()`은 매 호출마다 `graph.nextReadyPhase()`(또는 `criticalPathPhase()`)로 phase를 고르므로, 실패 후 재시도 대상(`paused`) phase가 이 목록에 없으면 재실행 경로 자체가 사라진다. `validatePlanGraph`의 순환 탐지는 `visited` Map(`"visiting"`\|`"done"`)과 방문 스택(`stack`)으로 실제 순환 경로 문자열까지 issue에 담아, 어떤 phase들이 얽혀 있는지 바로 보이게 한다.

### `src/engine/runtime/PlanGraphBackend.ts`

**역할**: `settings.plan.graphBackend`(`native`\|`langgraph`) 설정을 해석해 실제 활성 백엔드와 상태 메시지를 만드는 독립적인 순수 함수 모듈. `PlanGraph.ts`/`PlanGraphNodes.ts`를 import하지 않는다 — 이름만 "PlanGraph" 계열을 공유할 뿐, 오직 `ConnectSettings["plan"]`만 읽는다.

**주요 export**:
- `interface PlanGraphBackendStatus { requested: ConnectSettings["plan"]["graphBackend"]; active: "native" | "langgraph"; degraded: boolean; message: string }`
- `function resolvePlanGraphBackend(settings: Pick<ConnectSettings, "plan">): PlanGraphBackendStatus` — `graphBackend==="langgraph"`면 `active="langgraph"`(critical-path 스케줄링 활성 메시지), 아니면 `active="native"`. 현재 구현에는 `degraded:true`가 되는 분기가 없다(항상 `false`) — `PlanOrchestrator.warnGraphBackendFallback()`은 향후 실제 폴백 시나리오(예: langgraph 의존성 부재)를 위한 훅으로 보인다.
- `function planGraphBackendLine(status: PlanGraphBackendStatus): string` — `graphBackend: requested=x active=y [degraded=true] - message` 한 줄 요약.

**로직 설명**: `PlanOrchestrator`는 `options.graphBackend?.active==="langgraph"`일 때만 `graph.criticalPathPhase()`를 쓰고, 그 외엔 `graph.nextReadyPhase()`(선언 순서)를 쓴다 — 이 모듈의 결과값이 phase 스케줄링 전략을 스위칭하는 유일한 지점이다.

### `src/engine/runtime/PlanGraphCheckpointer.ts`

**역할**: `PlanGraph.checkpoint()`가 만든 스냅샷을 로컬 JSON 파일에 영속화하는 저장소. plan 실행 자체와는 무관하게 그래프 진행 이력을 감사(audit)하기 위한 보조 로그다. `PlanGraph`의 체크포인트 타입만 참조할 뿐 `PlanGraphNodes`와는 직접 연관이 없다.

**주요 export**:
- `interface StoredPlanGraphCheckpoint extends PlanGraphCheckpoint { planId: string; sessionId: string; createdAt: string; topology?: string }`
- `class PlanGraphCheckpointer`
  - `constructor(private filePath = defaultCheckpointPath())`
  - `async save(plan: PlanRecord, checkpoint: PlanGraphCheckpoint, topology?: string): Promise<StoredPlanGraphCheckpoint>` — 파일 락(`${filePath}.lock`) 하에 동일 id의 기존 항목을 제거하고 새 체크포인트를 맨 앞에 추가, 최근 200개만 유지(atomic write). 기본 경로에 쓰기 권한이 없으면(`isPermissionError`) 휘발성 폴백 경로(`volatileFallbackOrThrow`, 1.8.0 S3a — 예전 cwd 의 `localFallbackPath`)로 전환하고 이후 `this.filePath`를 그 경로로 고정한다. 기본 경로는 `userDataRoot()/plan-graph-checkpoints.json`(cwd 쪽 파일을 먼저 고르던 갈래 제거).
  - `async list(planId?: string): Promise<StoredPlanGraphCheckpoint[]>` — 파일이 없으면 `[]`; JSON 파싱 실패 시 조용히 무시하지 않고 파일 경로를 포함해 throw(수동 복구가 가능하도록 fail-loud). `planId`가 주어지면 그 plan의 체크포인트만 필터.
  - `async latest(planId: string): Promise<StoredPlanGraphCheckpoint | undefined>` — `(await list(planId))[0]`.

**로직 설명**: `PlanOrchestrator.step()`은 phase가 완료될 때마다 `new PlanGraphCheckpointer(this.options.graphCheckpointPath).save(plan, checkpoint, graph.topology())`를 호출한다 — 매번 새 인스턴스를 만들며, 인스턴스 자체는 `filePath` 외에 아무 상태도 보유하지 않는다. 기본 경로는 `defaultCheckpointPath()`(로컬 폴백 파일이 이미 있으면 그것, 아니면 `~/.connect-code/plan-graph-checkpoints.json`).

### `src/engine/runtime/PlanStore.ts`

**역할**: `PlanRecord`/`PhaseRecord`의 영속 저장소이자, LLM 분해가 비활성화됐을 때 쓰는 정적 계획 템플릿·phase 의존성 정리·plan 런타임 이벤트 빌더까지 겸하는 파일. `PlanOrchestrator`가 소비하는 타입(`PhaseRecord`, `PlanRecord`)의 원천이다.

**주요 export**:
- `CURRENT_PLAN_SCHEMA_VERSION = 1`
- `interface PlanEvent { timestamp: string; message: string }`
- `interface PhaseRecord { id, title, kind: "program"|"decision"|"verification"|"documentation", status: "pending"|"running"|"paused"|"completed"|"failed"|"skipped", objective, acceptance: string[], verifierCommand?, dependsOn: string[], pendingReviewApproval?: boolean, recovery?: PhaseRecoveryState, workEvidence?: PhaseWorkEvidence, budgetExtensions?: number, budgetExhausted?: boolean }` — `budgetExtensions`: 마지막 실행이 진척 중 반복 예산 소진으로 같은 단계를 이어 간 횟수(없으면 0, 옛 기록 포함). `budgetExhausted`: 연장을 다 쓰고 멈춤 — 다음 실행 프롬프트가 이어 가기 안내를 싣고 지운다. `buildPlanRuntimeEvent`의 `phases[]` 스냅숏도 `budgetExhausted: true`를 실어 호스트가 [이 단계 이어서](`/plan-execute resume <id>`)를 고른다(종합 QA 2026-10-17). 스키마 버전은 그대로(선택 필드).
- **회복 명령 표 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015 · D-BUG-005)**: `PendingGate.planPhaseRecoveryActions(phase)` 가 멈춘 단계에서 엔진이 **받는** 명령을 정한다 — 승인 대기 `approve · retry-phase` / 예산 소진 `resume · approve` / 변경 뒤 멈춤(`workEvidence.failureAfterWork`) `approve · retry-phase` / 그 밖의 멈춤(진척 없는 반복 상한 등) `resume` / 실패 `retry-phase`. `planRecoveryOf(plan)`(paused · failed 계획만, 승인 대기 단계 → 현재 단계 → 첫 단계 순)이 `buildPlanRuntimeEvent().recovery = { phaseId, actions, retryNeedsConfirmation? }` 로 실리고(review19 L-1: `retryPhaseNeedsConfirmation(phase)` — 이미 변경한(`workEvidence.mutationCount > 0`) 또는 `effect: "mutating"` 단계의 retry-phase 는 대화형이면 묻고 비대화형이면 `force` 없이 거절된다; `/plan-execute retry-phase` 의 판정도 이 함수다. 안내 문장은 `planRecoveryCommandText` 로 `/plan-execute retry-phase <id> (already changed files — confirm, or add force)`, 웹뷰 버튼은 `plan.retryPhaseConfirm`), VS Code 웹뷰 `appendPlanRecoveryActions` · 데스크톱 `planPhaseCommandsOf(phases, recovery)` · CLI `/plan-execute status` 의 `next:` 줄 · `/plan-execute approve` 의 수락 판정이 모두 이 한 표를 쓴다(값이 없는 옛 사건만 호스트의 예전 판정). 그래서 `approve <id>` 가 변경 뒤 멈춘 단계도 바로 받는다(예전: "not waiting for review approval" — resume 이 검토 게이트를 연 뒤에만). 연속 멈춤 상한으로 `failed` 가 된 계획도 세션의 현재 계획이면 단계 지정 `resume <id>` · `approve <id>` · `retry-phase <id>` 를 받는다(예전: "No active plan.").
- **멈춤 문구 (같은 날)**: 원인 · 설정 키 · 다음 명령을 말하고 끝에 `Next: /plan-execute <action> <id> | …`(위 표)를 붙인다. 진척 없는 반복 상한: `Phase paused: the phase reached its iteration limit (N iterations, <key>) without changing any file — retrying automatically (pause p/cap). If it keeps stopping, raise <key> or split the phase.`(retry-now) / `… — no automatic retry (pause p/cap). Raise <key> or split the phase, then resume. Next: …`. `<key>` 는 쓴 반복이 `runtime.phaseIterationCeiling` 이상이면 `runtime.maxIterations`, 아니면 `plan.phaseMaxIterations`. 변경 뒤 반복 상한: `… after it had already applied changes — review them, then accept or redo the phase; raise <key> if it needs more iterations. Next: …`, 그 밖의 변경 뒤 멈춤: `Phase paused: LLM turn ended with <reason> after this phase already applied changes — review them, then accept or redo the phase. Next: …`(예전 "pausing for an explicit resume" 은 resume 이 검토 게이트로 빠지는 것을 숨겼다). 연속 멈춤 상한: `Plan failed: consecutive phase pauses cap reached (p/cap) at phase <id>[ — it kept reaching its iteration limit (<key>) without changing any file. Raise <key> or split the phase, then resume]. Next: …`(**가장 최근의 멈춤 흔적** — "Phase paused…" · "Phase <id> paused…" · "Phase <id> empty/incomplete turn diagnostic…" 중 마지막 — 이 진척 없는 상한 문장일 때만 원인 문장을 붙인다; rv20-3: "Phase paused" 만 찾으면 이번 구간의 멈춤이 원인 문장을 기록하지 않는 종류일 때 지난 사이클의 문장을 원인으로 썼다. 단계를 모르면 예전 문장). 토큰 예산(단계 시작): `Plan paused: token budget exhausted (U/B tokens, plan.planTokenBudget) — an explicit resume extends the budget, or raise plan.planTokenBudget. Next: /plan-execute resume`. 위 문장들은 계획 기록에도 남아(`namesCause`) `status` 의 `last:` 가 원인을 말한다. 상태 사건(`status`)은 `Phase <id> paused (<stopReason>).` 만 싣고 진단 원문(`stopReason=… model=… priorToolSuccess=…`)은 계획 기록에만 남긴다 — 호스트가 상태 사건을 카드 제목으로 그린다. ko 규칙은 `runtimeMessages.ts`, VS Code 는 `RuntimeEventForwarder` 가 계획 사건의 `detail` 을 화면 언어로 옮긴다. `/goal status` 의 `next:` 도 `goalPauseReasonToGateKind → decideGateTransition` 으로 받는 명령만 적는다. 시험 `test/qa1022-plan-stop-guidance.test.ts`.
- `interface PhaseWorkEvidence { mutationCount: number; files?: string[]; failureAfterWork: boolean; lastSuccessAt: string }` — phase 실행이 실제로 무엇을 바꿨는지(Plan124 R-04/V-04), resume이 blind 재실행 대신 이 증거를 참조할 수 있게 영속.
- `interface PlanRecord { id, sessionId, schemaVersion?, pendingGate?: PendingGate, objective, status: "draft"|"running"|"paused"|"completed"|"failed", createdAt, updatedAt, activeProfileId, phases: PhaseRecord[], currentPhaseId?, graphCheckpointId?, stepCount?, tokenBudget?, tokensUsed?, maxConsecutivePhasePauses?, consecutivePhasePauses?, completionVerificationBaseline?, events: PlanEvent[] }`
- `class PlanStore`
  - `constructor(private filePath = defaultPlanPath())`
  - `async list(): Promise<PlanRecord[]>` — 파일 없으면 `[]`; 있으면 파싱 후 각 레코드에 `migratePlanRecord`를 적용(멱등). 파싱 실패 시 파일 경로를 포함해 throw — 조용히 `[]`을 반환하면 다음 `save()`가 손상 파일을 덮어써 데이터가 유실되므로 fail-loud.
  - `async save(plan: PlanRecord): Promise<void>` — 파일 락 하에 동일 id 제거 후 맨 앞에 추가, 최근 50개만 유지(atomic write). `list()` 자체가 손상돼 있으면 `.corrupted.<timestamp>`로 백업(`pruneTimestampedBackups`로 오래된 백업 정리) 후 빈 배열로 계속 진행. 권한 오류 시 로컬 폴백 경로로 전환.
  - `async active(sessionId: string): Promise<PlanRecord | undefined>` — 세션의 `running`\|`paused`\|`draft` 중 첫 plan.
  - `async reconcileStaleRunning(): Promise<string[]>` — **시작 시 1회만** 호출되는 좀비 정리(F-4, Plan107). 여전히 `"running"`인(또는 `ExecutionJournal`에 열린 저널이 있는) plan은 살아있는 드라이브가 없는 고아이므로 `"paused"`로 강등하고 `pendingGate={kind:"unknown-after-crash", token: currentPhaseId}`를 남긴다(진행 중이던 phase도 `paused`로).
  - `async create(sessionId, activeProfileId, objective, maxPhases, options): Promise<PlanRecord>` — `options.phases`가 있으면 그대로, 없으면 `decomposePlan()` 정적 템플릿을 사용 → `sanitizePhaseDependencies()`로 정리 → 저장.
- `function migratePlanRecord(plan: PlanRecord): PlanRecord` — 이미 `CURRENT_PLAN_SCHEMA_VERSION`이면 그대로 반환. 레거시(`schemaVersion` 없음) `paused` plan 중 review-pending phase가 하나도 없으면 `pendingGate.kind="legacy-ambiguous"`로 표시(blind resume이 이미 끝난 작업을 재실행하지 못하게).
- `function findUndrivenRunningPlan(plans: PlanRecord[], sessionId: string): PlanRecord | undefined` — `stepCount`가 없는 `"running"` plan(=`plan_decompose`가 만들었지만 아무도 드라이브하지 않은 plan, Plan107 F-1) 탐지.
- `function isDocumentationObjective(objective: string): boolean` — objective가 소프트웨어 빌드가 아니라 문서 산출물을 요구하는지 판정. `demandsImplementationWork(objective)`가 참이면 항상 false(구현을 함께 요구하는 복합 objective를 문서 전용으로 오분류하지 않도록, Plan86 W-1).
- `function demandsImplementationWork(objective: string): boolean` — objective가 실제 구현/수정 작업을 요구하는지 판정하는 한국어/영어 다수 정규식 휴리스틱. "구현계획을 md 파일로 만들어줘"처럼 계획서 자체를 요청하는 문장이 "구현"이라는 단어 때문에 오탐되지 않도록, 검사 전 "구현/개발 계획(서)" 같은 문서-명사 표현을 먼저 "계획"으로 치환한 뒤 판정한다.
- `function sanitizePhaseDependencies(phases: PhaseRecord[]): { phases: PhaseRecord[]; notes: string[] }` — 존재하지 않는/자기 자신을 향한 `dependsOn` 참조 제거(Plan73) + Kahn 알고리즘으로 남은 그래프의 순환을 탐지해(F-8c, Plan104) 순환에 걸린 phase들만 원래 배열 순서 기반 순차 체인으로 강등. `validatePlanGraph`의 하드 실패를 예방하면서 원본 순서를 최대한 보존한다.
- `function decomposePlan(objective: string, maxPhases: number, defaultMode?: "program"|"decision"|"mixed"): PhaseRecord[]` — LLM 분해가 꺼져 있을 때 쓰는 정적 템플릿. `isDocumentationObjective`가 참이면 "문서를 작성하라"는 단일 `program` phase 하나만; 아니면 4단계(scaffolding→core→verification→polish, `defaultMode`에 따라 kind 조정) 중 `maxPhases`만큼 잘라 반환. 각 phase의 objective는 `templateObjective()`(280자 캡, Plan87 W-1)로 잘린 objective 요약을 재사용.
- `function salvagePhasesFromText(text: string, maxPhases: number): PhaseRecord[] | undefined` — 모델이 `plan_decompose`를 실제 도구 호출이 아니라 텍스트(JSON)로 낸 경우 복구(Plan71 I-3). `extractPhasesJsonObject()`로 텍스트 전체(코드펜스 우선, 없으면 원문)에서 **마지막** `phases` 키를 가진 JSON 객체를 찾아(모델이 계획을 다시 쓴 경우 최종본을 채택, Plan125 R-01 리뷰 수정) phase 배열로 정규화.
- `function pushPlanEvent(plan: PlanRecord, message: string): void` — 이벤트 append, 500개 초과 시 앞부분 자름.
- `function buildPlanRuntimeEvent(plan, phaseOrId, status, message): RuntimeEvent` — inner(`PlanOrchestrator.emit()`)/outer(호출자 반환 후) 이벤트가 공유하는 단일 `"plan"` RuntimeEvent 빌더(Plan119 F-09) — `planId`/`phaseId`/`phaseIndex`/`currentPhaseIndex`/`phaseCount`/`phases` 스냅샷과, 한 상태 전이의 모든 emission이 공유하는 `updateRevision`(=`plan.stepCount`, Plan124 R-10)을 포함해 호스트가 중복 카드를 하나로 합칠 수 있게 한다.

**로직 설명**: `PlanStore`는 순수 CRUD 저장소이자 "LLM 분해가 비활성화됐을 때의 폴백 플래너" 역할을 겸한다. `isDocumentationObjective`/`demandsImplementationWork`는 서로 보완하는 휴리스틱 쌍으로, "파이썬으로 구현 진행해줘"·"pytest가 통과하게 해라"·"README.md를 수정해줘"(문서 편집이지 구현이 아님) 같은 다양한 한국어/영어 표현을 놓치지 않기 위해 여러 정규식을 순차 적용한다. `extractPhasesJsonObject`/`lastPhasesObjectIn`/`balancedObjectEnd`는 중괄호 균형 스캔으로 JSON을 찾는 저수준 헬퍼 체인이며, 파싱 실패는 조용히 다음 후보로 넘어간다(전체를 throw하지 않음). `save()`/`list()`의 손상 복구 패턴(`.corrupted.<timestamp>` 백업, 로컬 폴백 경로 전환)은 `GoalStore.ts`/`WorkflowStore.ts`와 거의 동일하게 반복된다.

### `src/engine/runtime/PlanFirstGuard.ts`

**역할**: "코드 변경 전 계획 파일 작성/승인을 요구"하는 Plan First 정책 — 워크스페이스 안의 계획 마크다운 파일(`settings.plan.first.planPath`)의 존재·구조·승인 여부를 확인해 쓰기 계열 도구 호출을 막거나 허용한다. **`PlanOrchestrator`/`PlanStore`의 plan 실행과는 완전히 독립적인 별개 가드**다 — 이름의 "Plan"만 우연히 겹칠 뿐, `PlanRecord`/`PhaseRecord`를 전혀 참조하지 않는다.

**주요 export**:
- `interface PlanFirstStatus { enabled, requireApproval, planPath, templatePath, exists, templateExists, valid, approved, missingSections: string[], message }`
- `interface PlanFirstDecision { allowed: boolean; reason: string; status: PlanFirstStatus }`
- `class PlanFirstGuard`
  - `constructor(private readonly settings: PlanFirstSettings, private readonly workspaceRoot: string, private readonly autoApproveValidPlan: boolean = false)` — `autoApproveValidPlan=true`면 구조적으로 유효한 계획은 수동 `/plan-first approve` 없이 통과(런타임이 모든 모드에서 이 값을 true로 세팅해, 무인 실행이 승인 클릭으로 막히지 않게 함).
  - `async assertToolAllowed(spec: ToolSpec, input: unknown): Promise<PlanFirstDecision>` — 비활성화면 즉시 허용. 활성화 시 `requiresPlan(spec,input)`이 false면 허용(계획 파일 자체를 쓰는 도구 호출이거나 gate 대상 permission이 아님). 대상이면 "계획 파일 존재 → 구조 검증(`REQUIRED_SECTIONS`) → (승인 필요 시) 승인 여부" 순서로 거부 사유를 반환.
  - `async status(): Promise<PlanFirstStatus>` — 계획 파일을 읽어 필수 섹션 5개(`# 계획: [작업 제목]`, `## Context`, `## 변경 파일 목록`, `## 단계별 실행 계획`, `## 검증 방법`) 존재 여부와, `Approved: true` 플래그 + `Plan-Hash`가 현재 본문 해시(`planBodyHash`, 승인 블록 제외 후 SHA-256)와 일치하는지로 승인 상태를 판단.
  - `async approve(): Promise<PlanFirstStatus>` — 현재 본문 해시를 계산해 `## 승인 상태\n\nApproved: true\nPlan-Hash: <hash>\nApproved-At: <iso>` 블록을 파일 끝에 덧붙여 저장.
  - `async clear(): Promise<PlanFirstStatus>` — 계획 파일 삭제(존재하지 않아도 무시).
  - (private) `requiresPlan(spec, input): boolean` / `isPlanFileWrite(spec, input): boolean` / `isPlanFileWriteUnsafe(spec, input): boolean` / `safeWorkspacePath(value): string` / `disabledStatus(): Promise<PlanFirstStatus>`

**로직 설명**: `requiresPlan()`은 계획 파일 자체를 쓰는 호출(`isPlanFileWrite`)을 먼저 면제한 뒤, `spec.permission==="write"`, (`guardWriteLight` 설정이 켜졌을 때) `"write-light"`, `multi_agent`/`agent`의 실행-시작 인자(`start:true`/`action:"start"`), `delegate_task`, 그리고 `bash`는 `classifyBashCommand()`의 lane을 `requiresPlanFirstForBashLane()`으로 재판정해 gate 대상 여부를 정한다. `isPlanFileWriteUnsafe`는 `write_file`/`edit_file`은 대상 경로가 계획 파일과 동일한지, `patch_file`은 `parseUnifiedPatch()`로 얻은 모든 대상 파일(양쪽 `a/`/`b/` 접두어 제거, `/dev/null` 신규생성 허용)이 계획 파일 하나로만 귀결되는지 확인한다. `safeWorkspacePath()`는 심볼릭 링크/미존재 경로까지 고려해(`realpathWithMissingTail`) 워크스페이스 탈출을 차단하며, 예외가 나면 `isPlanFileWrite`가 이를 잡아 "계획 파일 아님"으로 안전하게 대체한다(워크스페이스 경계 오류 자체는 이후 일반 쓰기 가드/권한 흐름이 처리하도록 넘김).

### `src/engine/runtime/PlanPrompt.ts`

**역할**: phase 실행 LLM 턴에 보낼 프롬프트 문자열 하나를 조립하는 순수 함수 모듈.

**주요 export**:
- `interface PlanPromptOptions { includeCompleted?: boolean; includeEvents?: boolean; allowClarifyingQuestions?: boolean; workspaceRoot?: string }`
- `function buildPlanPrompt(plan: PlanRecord, phase?: PhaseRecord, options: PlanPromptOptions = {}): string` — objective/현재 phase/실행 계약(도구를 실제로 호출해야 함·`plan_decompose` 호출 금지·`phase_status`의 already_satisfied/blocked 예외·`allowClarifyingQuestions`면 `ask_user_question` 허용·`workspaceRoot`가 있으면 절대경로 `cd` 금지 지시·`hasClarificationBlock(plan.objective)`면 모호성 게이트 Q&A가 이미 확정된 요구사항임을 명시)와 phase 목록·현재 phase의 acceptance/verifier·최근 이벤트(최대 8개, `includeEvents`)를 하나의 텍스트로 합성. 현재 phase에 `budgetExhausted`가 서 있으면 acceptance 뒤에 `budgetContinuationLines(workEvidence.files)`를 붙인다.
- `function budgetContinuationLines(files: readonly string[] | undefined): string[]` — 같은 단계를 이어 가는 런의 안내 세 줄: 앞 런이 예산을 다 썼다 · 이미 바꾼 파일(최대 20개, 넘으면 `(+N more)`) · "Do not redo work that is already done … continue from where the earlier run stopped". 단계 안 자동 연장(`PlanOrchestrator`의 `buildBudgetExtensionPrompt`, 첫 줄 제외)과 재개 프롬프트가 같은 문장을 쓴다(종합 QA 2026-10-17).

**로직 설명**: `workspaceRoot`가 주어지면 프롬프트에 실제 워크스페이스 루트를 명시하고 "절대경로로 `cd` 하지 말라"는 지시를 추가한다 — 모델이 루트를 몰라 추측한 절대경로로 `cd`하면 bash 게이트가 그 명령 전체를 `outside_workspace` critical로 판정해(정탐이지만) 무인 실행이 승인 대기로 멈추는 문제(Plan125 R-04)를 막기 위함이다. `hasClarificationBlock`(`AmbiguityGate.ts`에서 import)이 참이면, 게이트의 Q&A가 이미 닫힌 요구사항이며 재평가/채점 JSON으로 응답하지 말라는 계약 줄을 추가한다(Plan127 D-04) — 게이트를 거치지 않은 objective의 프롬프트는 바이트 단위로 이전과 동일하다.

### `src/engine/runtime/GoalRuntime.ts`

> **Rust**(`engine/src/goal.rs::run`): 반환 JSON 에 `ok` 키 포함 — 워크플로 결과 카드(agent.rs)가 읽는 성패 필드(plan/multiedit 은 이미 있었음). max-iterations 도 정상 종료로 본다(2026-11-15 QA BUG-018: `failed`+`done` 동시 표시 원인).

**역할**: `/goal`의 자율 반복(iteration) 실행기. `iterate()` 호출 1회가 goal의 iteration 하나를 진행시켜 "LLM 턴 → (선택적) `goal_progress` 신호 판정 → verifier/completion-gate → 완료/일시정지/실패"를 결정한다. `PlanOrchestrator`의 phase 단위 실행과 대응되는, phase 분해 없는 goal 단위 등가물이다.

**주요 export**:
- `interface GoalRunResult { goal: GoalRecord; stopReason: RuntimeStopReason; message: string; pauseKind?: "recoverable"|"user-gate"|"budget" }`
- `interface GoalRuntimeFactoryContext { runId: string; mutationCheckpoint: (event: MutationCheckpointEvent) => Promise<void> }`
- `type GoalRuntimeFactory = (context?: GoalRuntimeFactoryContext) => Promise<{ runtime: ConversationRuntime; session: SessionRecord }>`
- `class GoalRuntime`
  - `constructor(private readonly store: GoalStore, private readonly workspaceRoot = process.cwd(), private readonly runtimeFactory?: GoalRuntimeFactory, private readonly decisionScoreThreshold = 0.65, private readonly completionVerification: CompletionVerificationSettings = DISABLED_COMPLETION_VERIFICATION, private readonly executionJournal?: ExecutionJournal)`
  - `async iterate(goal: GoalRecord, signal?: AbortSignal, onRuntimeEvent?: (event: RuntimeEvent) => void): Promise<GoalRunResult>` — 메인 진입점(아래 로직 설명).
  - (private) `async runCompletionGate(goal: GoalRecord, signal?: AbortSignal): Promise<GoalRunResult | undefined>` — 프로젝트 공통 completion verifier 실행, `PlanOrchestrator`의 동명 메서드와 대응.
- `async function runVerifier(command: string | undefined, workspaceRoot: string, timeoutMs: number, maxOutputBytes: number, scoreThreshold = 0.65): Promise<{ configured: boolean; ok: boolean; output: string }>` — `goal.verifierCommand` 실행기(export됨). `PlanOrchestrator.ts`의 module-private `runVerifier`와 이름은 같지만 시그니처가 다르다(이쪽은 `timeoutMs`/`maxOutputBytes`를 받고 `configured` 필드가 있는 결과를 반환하는 더 완전한 버전 — 서로 재사용 관계는 아니다). 명령이 없으면 `{configured:false}`; ENOENT는 "명령을 찾을 수 없음"으로 구분 안내; 출력에 성공/실패 신호 키워드가 있을 때만 `scoreThreshold`를 적용(`evaluateVerifierOutput` 위임). `execFile` + 자체 soft/hard 타임아웃(`killProcessTree`/`killWindowsDescendants`)으로 프로세스 트리 누수를 방지한다.

**로직 설명 — `iterate()`**: (1) goal이 `running`이 아니면 상태별 `stopReason`으로 즉시 반환. (2) `iteration>=maxIterations`면 `failed`(`max_iterations`). (3) `maxAutoContinues` 도달 시 `paused`(`pauseKind="user-gate"`) — `maxIterations`(하드 상한)와 별개로 "리뷰 없이 자동 재개될 수 있는 횟수"를 제한. (4) 토큰 예산 소진 시 `paused`(`budget`). (5) Plan124 R-07/V-09: `requireVerifierForComplete && !verifierCommand`(영원히 완료 불가능한 dead-end)를 iteration 증가·LLM 호출 **이전에** 걸러 모든 진입 경로(direct `/goal`, linked workflow resume 등)가 동일하게 실패하게 함(`/goal approve`로도 완료 불가). (6) iteration 증가, `pauseReason`/`pendingReviewApproval` 리셋(새 작업 iteration은 이전 pause 사유를 지운다). (7) no-regression 모드면 completion baseline 캡처. (8) `runtimeFactory`가 있으면 실제 LLM 턴 실행: `buildGoalPrompt(goal)`로 프롬프트 구성, `runtime.run()`을 돌리며 이벤트를 goal 이벤트 로그로 남긴다. 사용자 abort(`signal?.aborted || stopReason==="aborted"`)는 실패로 세지 않고 `paused`(`pauseReason="aborted"`)만; 그 외 비성공 `stopReason`은 `consecutiveFailures` 증가 후 cap 도달 시 `failed`, 아니면 `recoverable`로 `paused`. (9) 턴이 성공하면 `goal_progress` 도구 결과에서 `goalDecision`(`continue`\|`blocked`\|`ready_to_verify`)을 캡처(순수 control 신호라 `successfulRuntimeTools`에서는 제외, Plan124 R-06/V-08). `continue`면 status를 `"running"`으로 유지한 채(사용자에겐 안 보이는 내부 전이) 다음 iteration으로(`pauseKind="recoverable"`); `blocked`면 `user-gate`로 `paused`. (10) 신호가 없고(`goalDecision===undefined`) verifier도 없는데 실제 작업(`successfulRuntimeTools>0`)을 했다면 완료를 추측하지 않고 `progress-missing`으로 `paused` — 최초 1회는 `recoverable`(다음 iteration 재프롬프트), 2회 연속이면 `user-gate`(Plan124 R-06/V-08). (11) verifier가 설정돼 있으면 위 `runVerifier()` 실행 → 통과 시 `runCompletionGate` 경유 후 `completed`, 실패 시 `verifierFailures`/`consecutiveFailures` 누적 후 cap 도달이면 `failed`, 아니면 `recoverable`로 `paused`. (12) verifier가 없으면 `runCompletionGate` → `requireVerifierForComplete`면 dead-end `paused`(`user-gate`, approve 불가) → `autoCompleteWithoutVerifier && !requireUserReviewOnNoVerifier`면(단, 이번 턴에 성공한 tool이 하나도 없으면 예외적으로 `recoverable` paused) 바로 `completed` → 그 외에는 review 체크포인트로 `paused`(`pendingReviewApproval=true`, `/goal approve`로 완료 가능).

### `src/engine/runtime/GoalStore.ts`

**역할**: `GoalRecord`의 영속 저장소 — `PlanStore`와 대응되는 CRUD/좀비 정리/스키마 마이그레이션.

**주요 export**:
- `CURRENT_GOAL_SCHEMA_VERSION = 1`
- `interface GoalEvent { timestamp: string; message: string }`
- `interface GoalRecord { id, sessionId, schemaVersion?, title, objective, status: "running"|"paused"|"completed"|"failed", createdAt, updatedAt, activeProfileId, iteration, maxIterations, verifierCommand?, verifierTimeoutMs?, maxVerifierOutputBytes?, tokenBudget?, tokensUsed?, autoCompleteWithoutVerifier?, requireUserReviewOnNoVerifier?, requireVerifierForComplete?, maxAutoContinues?, maxConsecutiveFailures?, consecutiveFailures?, consecutiveProgressMissing?, maxVerifierFailures?, verifierFailures?, completionVerificationBaseline?, lastStopReason?, pauseReason?: GoalPauseReason, pendingReviewApproval?, events: GoalEvent[] }`
- `type GoalPauseReason = "review"|"strict-verifier-missing"|"budget"|"recoverable"|"in-progress"|"blocked"|"progress-missing"|"legacy-ambiguous"|"unknown-after-crash"|"aborted"`
- `class GoalStore`
  - `constructor(private filePath = defaultGoalPath())`
  - `async list(): Promise<GoalRecord[]>` — 각 레코드에 `migrateGoalRecord` 적용.
  - `async save(goal: GoalRecord): Promise<void>` — `PlanStore.save`와 동일한 패턴(파일 락, 손상 시 `.corrupted.<ts>` 백업 후 재시작, 최근 50개 유지, 권한 오류 시 로컬 폴백).
  - `async active(sessionId): Promise<GoalRecord | undefined>` — `running` 또는 `paused`인 첫 goal.
  - `async reconcileStaleRunning(): Promise<string[]>` — 시작 시 1회, 여전히 `running`인(또는 열린 `ExecutionJournal`이 있는) goal을 `paused`+`pauseReason="unknown-after-crash"`로 강등.
  - `async create(sessionId, activeProfileId, objective, maxIterations, options): Promise<GoalRecord>` — `options`로 verifier/토큰/자동완료 정책 관련 초기값 설정.
- `function migrateGoalRecord(goal: GoalRecord): GoalRecord` — 레거시(`schemaVersion` 없음) `paused`+`pauseReason` 없는 레코드를 `"legacy-ambiguous"`로 표시(자동 완료/맹목적 재실행 방지).
- `function pushGoalEvent(goal: GoalRecord, message: string): void` — 이벤트 append, 500개 캡.

**로직 설명**: `PlanStore`와 거의 동일한 저장소 패턴(파일 락 + atomic write + 손상 복구 + 로컬 폴백)을 공유하지만 도메인이 다르다 — plan은 phase 배열을, goal은 단일 iteration 카운터와 다양한 cap(`maxIterations`/`maxAutoContinues`/`maxConsecutiveFailures`/`maxVerifierFailures`/`tokenBudget`)을 추적한다. **주의**: `GoalRecord.pauseReason`의 타입 `GoalPauseReason`은 `PendingGate.ts`의 `PendingGateKind`를 import하지 않고 자체적으로 정의한 열거형이다(`"legacy-ambiguous"` 등 일부 이름은 겹치지만 리터럴 재사용일 뿐 타입 공유가 아님) — `PlanRecord.pendingGate: PendingGate`가 그 타입을 직접 참조하는 것과 다르다. `/goal approve`/`/goal resume`이 `decideGateTransition`(PendingGate.ts)을 재사용하려면 `GoalPauseReason → PendingGateKind` 매핑이 필요한데, 그 매핑은 이 14개 파일 범위 밖(슬래시 커맨드 레이어)에 있다.

### `src/engine/runtime/GoalPrompt.ts`

**역할**: goal iteration LLM 턴에 보낼 프롬프트 하나를 조립하는 순수 함수(`PlanPrompt.ts`의 goal 버전, 훨씬 짧다 — phase 분해가 없어 phase 목록/acceptance 섹션이 아예 없다).

**주요 export**:
- `function buildGoalPrompt(goal: GoalRecord): string` — objective/`iteration N/maxIterations`/status + "verifier 결과를 완료의 유일한 근거로 삼으라"는 지시 + (`hasClarificationBlock(goal.objective)`면) 게이트 Q&A가 이미 확정됐다는 계약 줄 + 매 턴 끝에 `goal_progress` 도구를 정확히 한 번 호출하라는 지시(`decision`: `continue`\|`blocked`\|`ready_to_verify`).

**로직 설명**: `PlanPrompt.ts`와 마찬가지로 `AmbiguityGate.ts`의 `hasClarificationBlock`을 재사용해 "이미 닫힌 인터뷰가 매 턴 열린 것처럼 보여 약한 모델이 채점 JSON으로 응답하는" 동일한 누출을 막는다(Plan127 D-04). goal은 phase 분해 없이 objective 하나를 반복 수행하는 모델이라 프롬프트가 `PlanPrompt`보다 훨씬 단순하다.

### `src/engine/runtime/PendingGate.ts`

**역할**: plan/goal이 공유하도록 설계된 "왜 일시정지됐는가" 타입과, `approve`/`resume` 커맨드가 그 사유에 대해 무엇을 할 수 있는지 정하는 순수 전이 테이블. Plan First/일반 실행 게이트가 아니라, **일시정지된 plan/goal에 대해 승인(approve)·재개(resume) 명령이 언제 개입 가능한지**를 정의한다 — `/plan-execute approve|resume`, `/goal approve|resume` 핸들러(둘 다 이 14개 파일 범위 밖)가 이 리듀서 하나만 참조하도록 설계된 single source of truth다.

**주요 export**:
- `type PendingGateKind = "review" | "recoverable" | "budget" | "blocked" | "unknown-after-crash" | "legacy-ambiguous"`
- `interface PendingGate { kind: PendingGateKind; createdAt: string; token?: string }`
- `type GateCommand = "approve" | "resume"`
- `type GateDecision = { action: "complete" } | { action: "rerun" } | { action: "reject"; reason: string }`
- `function decideGateTransition(kind: PendingGateKind, command: GateCommand): GateDecision` — `approve`는 `"review"`(작업 완료, 리뷰 승인 대기)와 `"legacy-ambiguous"`(사용자의 명시적 "이미 끝났다" 단언으로만)만 `complete`, 나머지(`recoverable`/`budget`/`blocked`/`unknown-after-crash`)는 사유 메시지와 함께 `reject`(진짜 실패/예산/미해결 입력을 승인 클릭으로 우회 금지). `resume`은 `recoverable`\|`budget`\|`blocked`\|`unknown-after-crash`만 `rerun`, `"review"`는 reject(approve를 쓰라고 안내 — 재실행하면 이미 적용된 작업을 중복 적용할 위험), `"legacy-ambiguous"`도 reject(진짜 원인을 알 수 없으므로 맹목적 재실행 대신 명시적 phase-타겟 커맨드로 유도).

**로직 설명**: 이 파일은 상태를 갖지 않는 순수 리듀서다. `PlanRecord.pendingGate`는 이 `PendingGate` 타입을 직접 import해 쓰지만(`PlanStore.ts` 참조), `GoalRecord.pauseReason: GoalPauseReason`은 자체 정의한 별개 열거형이라(GoalStore.ts 섹션 참조) 실제로 `decideGateTransition`을 호출하려면 goal 쪽에서 별도 매핑을 거쳐야 한다 — 이 매핑 자체는 14개 파일 범위 밖(슬래시 커맨드 레이어)에 있다. 핵심 불변식 두 가지: (1) approve는 `"review"` 외에는 결코 완료시키지 않는다(진짜 실패·예산 초과·미해결 입력 요청을 승인 클릭 하나로 우회할 수 없게), (2) resume은 `"review"`를 재실행하지 않는다(리뷰 체크포인트는 승인 전용). `"legacy-ambiguous"`는 두 커맨드에서 다르게 취급되는 유일한 kind — approve는 사용자의 명시적 단언으로 받아들여 `complete`하지만, resume은 진짜 원인을 알 수 없으므로 맹목적 재실행을 거부한다.

### `src/engine/runtime/AmbiguityGate.ts`

**역할**: plan/goal **생성 전**(실행 루프의 일부가 아니라 그 앞단에서 한 번) objective의 모호성을 점수화하고, 필요하면 `ask_user_question`으로 명확화 질문을 반복(최대 라운드 제한)해 objective를 보강하는 게이트. 어떤 슬래시 커맨드 핸들러(범위 밖)가 plan/goal 레코드를 만들기 전에 이 게이트를 호출하고, 그 결과 objective(질문/답변이 덧붙은 버전)를 `PlanStore.create()`/`GoalStore.create()`에 넘긴다 — 이후 `PlanPrompt`/`GoalPrompt`가 `hasClarificationBlock()`으로 그 흔적을 감지해 프롬프트를 조정한다.

**주요 export**:
- `type AmbiguityGateRuntimeFactory = () => Promise<{ runtime: ConversationRuntime; session: SessionRecord }>` — `GoalRuntimeFactory`와 같은 모양이지만 호출부가 `runPurpose="ambiguity-gate"`로 매번 새로 구성.
- `interface AmbiguityScore { goal: number; constraints: number; criteria: number; context?: number; weakestDimension: "goal"|"constraints"|"criteria"|"context"; gap: string; nextQuestion?: string }`
- `type AmbiguityGateStopReason = "below-threshold" | "no-question" | "max-rounds" | "unanswered" | "aborted" | "parse-failed"`
- `interface AmbiguityGateResult { objective: string; transcript: Array<{ q: string; a: string }>; finalScore?: AmbiguityScore; rounds: number; stopReason: AmbiguityGateStopReason }`
- `function allowAutonomousInterview(gate: AmbiguityGateSettings, hasQuestionHandler: boolean): boolean` — autopilot 등 자율 파이프라인 안에서도 인터뷰를 돌릴지(`enabled && autonomousInterview && hasQuestionHandler`, Plan99). 라이브 질문 핸들러가 없으면 무조건 false(카드가 타임아웃까지 멈추는 것을 방지).
- `function effectiveMaxRounds(gate: AmbiguityGateSettings, autonomous: boolean): number` — 자율 파이프라인 안에서는 매 라운드가 무인 LLM 왕복이므로 `min(gate.maxRounds, gate.autonomousMaxRounds)`로 더 타이트하게 캡(Plan114 R-3); 대화형 실행(`autonomous=false`)은 설정된 `maxRounds`를 그대로 사용.
- `CLARIFICATION_HEADING = "명확화된 요구사항:"` — 보강된 objective 안에서 게이트 Q&A 블록을 표시하는 헤딩.
- `function hasClarificationBlock(objective: string): boolean` — objective에 그 헤딩이 포함돼 있는지(`PlanPrompt`/`GoalPrompt`가 재사용).
- `async function runAmbiguityGate(objective, isBrownfield, settings: AmbiguityGateSettings, runtimeFactory, questionHandler: UserQuestionHandler, signal?, emit?): Promise<AmbiguityGateResult>` — 메인 루프(아래 로직 설명).
- `async function runConfirmDecompositionFallback(objective, questionHandler): Promise<{ proceed: boolean }>` — 레거시 `plan.confirmDecomposition` 설정용 최소 대체(점수화 없이 단일 yes/no 확인, 무응답 시 fail-open으로 진행).

**로직 설명 — `runAmbiguityGate`**: `maxRounds`를 1~99 범위로 clamp한 뒤(2026-10-21 에 하드 상한 6→99 — 설정 범위와 같게) 라운드마다 (1) abort 확인 → `aborted`로 즉시 종료; (2) LLM에 `buildScoringPrompt()`(objective + 지금까지의 Q&A 전사 + brownfield면 context 차원 지시 추가)를 보내 JSON 점수를 요청하고 `extractAmbiguityJson()`(코드펜스/잡담 안에서도 관용적으로 파싱, `goal`이 숫자가 아니면 무관한 JSON으로 간주해 거부)으로 받는다; (3) 파싱 실패는 `parse-failed`로 즉시 종료(불확실한 판정으로 정상 흐름을 막지 않는 fail-open 철학); (4) `computeAmbiguity()`로 가중합(greenfield: goal 40%/constraints 30%/criteria 30%, brownfield: 35/25/25/context 15%)을 계산해 `settings.threshold` 이하면 `below-threshold`로 즉시 종료; (5) 모델이 `nextQuestion`을 내지 않으면 `no-question`으로 종료; (6) 질문을 `questionHandler.askUserQuestion()`으로 사용자에게 보내고, 응답이 없으면(`!answer.answered`) `settings.inferOnTimeout`이 켜져 있을 때만 `inferAnswerForQuestion()`(모델 스스로 가장 그럴듯한 답을 추론하는 별도의 짧은 LLM 호출, Plan112 F-3)을 시도해 성공하면 전사에 "(에이전트 유추)" 표시와 함께 계속하고, 실패/비활성이면 `unanswered`로 종료; (7) 답변을 전사에 쌓고 다음 라운드로. `maxRounds`에 도달하면 `max-rounds`로 종료. **모든** 종료 경로가 `augmentObjective(objective, transcript)`로 지금까지 쌓인 Q&A를 objective에 `CLARIFICATION_HEADING` 아래 붙여 반환하므로, 중간에 어떤 사유로 멈추든 이미 답변된 내용은 보존된다.

### `src/engine/runtime/WorkflowStore.ts`

**역할**: plan/goal/multi-edit 등을 실행하는 상위 워크플로(autopilot/ralph/team/ralplan/ultraqa/ultragoal/ultrawork) 레코드와 그 근거(evidence) 로그의 영속 저장소. plan/goal을 직접 실행하지 않고, 그것들을 가리키는 상위 포인터(`WorkflowLinks`)와 단계(stage) 진행 상태만 추적한다.

**주요 export**:
- `function objectiveDigest(objective: string): string` — objective를 정규화(trim/공백압축/소문자화) 후 SHA-256 앞 16자로 다이제스트 — 같은 objective의 재발급 요청을 식별하는 데 사용(Plan122 §5.3 RC-05).
- `type WorkflowKind = "autopilot" | "ralph" | "team" | "ralplan" | "ultraqa" | "ultragoal" | "ultrawork" | "prd"` — QA v60에서 `prd`가 추가됐다. QA v61: `isPrdWorkflow(record)`와 `isDriveWorkflow(record)` 두 술어를 같은 모듈에서 export하고, `reconcileStaleActive`가 `isDriveWorkflow`로 거른다 — 회수는 **뒤에 프로세스가 있는 종류**(`autopilot`·`ralph`·`ultrawork`·`ultraqa`)에만 적용된다. 종전에는 `/prd`가 `ralph`를 빌려 썼고, `/workflow restart`가 kind로 분기하므로 **끝난 PRD를 되살리면 그 목표로 자율 goal 루프가 시작됐다**(실측). 읽기는 관대하다 — 디스크의 옛 PRD는 `ralph`+`meta.stories`이고 그 표식으로 계속 식별한다.
- `type WorkflowStatus = "active" | "paused" | "completed" | "failed" | "cancelled"`
- `type WorkflowStageStatus = "pending" | "running" | "paused" | "completed" | "skipped" | "failed"`
- `interface WorkflowStage { name: string; status: WorkflowStageStatus; startedAt?: string; completedAt?: string }`
- `interface WorkflowLinks { planId?; goalId?; multiEditId?; phaseId?; taskIds?: string[]; workerTaskIds?: string[]; agentTaskIds?: string[] }` — 워크플로가 실제로 구동한 실행 객체에 대한 영속 링크(Plan118 F-01) — 이전엔 자유형 `meta`만 있어 파이프라인과 그것이 돌린 plan/goal을 연결할 방법이 없었다.
- `interface WorkflowRecord { id, sessionId, kind: WorkflowKind, title, objective, status: WorkflowStatus, createdAt, updatedAt, stages: WorkflowStage[], evidenceCount: number, links?: WorkflowLinks, meta?: Record<string, unknown> }`
- `type StartExclusiveResult = { outcome: "created"; record } | { outcome: "reused"; record } | { outcome: "busy"; active }`
- `interface EvidenceEntry { timestamp; workflowId; kind; summary; detail? }`
- `class WorkflowStore`
  - `constructor(private workspaceRoot: string, private onUpdate?: (record: WorkflowRecord) => void)`
  - `async listBySession(sessionId): Promise<WorkflowRecord[]>` — 세션별 JSON 파일(`.connect-code/omc/workflows/<sessionId>.json`)에서 읽음.
  - `async active(sessionId): Promise<WorkflowRecord[]>` — `status==="active"`만.
  - `async get(sessionId, id): Promise<WorkflowRecord | undefined>`
  - `async reconcileStaleActive(sessionId): Promise<string[]>` — **시작 시 1회만**. 여전히 `"active"`인 워크플로를 좀비로 간주해 `"failed"`+`meta.stale=true`로 강등(진행 중이던 stage도 `failed`) — 단일 프로세스 안에서 워크플로/autopilot 핸들러가 동기적으로 실행되므로, 새 프로세스가 로드했을 때 여전히 active면 이전 프로세스가 죽은 채 남은 잔재다.
  - `async reconcileAllStale(): Promise<string[]>` — 세션을 특정할 수 없는 호스트 시작 시점에, `.connect-code/omc/workflows/` 아래 모든 세션 파일에 대해 `reconcileStaleActive`를 best-effort 반복.
  - `async save(record): Promise<void>` — 파일 락 하에 동일 id 교체, 최근 50개 유지, `onUpdate` 콜백 호출.
  - `async startExclusive(sessionId, kind, objective, options?: { driveId?; stageNames? }): Promise<StartExclusiveResult>` — 같은 kind의 라이브(`active`\|`paused`) 워크플로가 이미 있으면: objective 다이제스트가 같으면 `reused`, 다르면 `busy`(첫 번째 라이브 레코드를 `active`로 반환); 없으면 파일 락 안에서 read-decide-write로 원자 생성(`created`) — 두 레이스 스타트가 동시에 만들지 못하게 보장(Plan122 §5.3 RC-05).
  - `async create(sessionId, kind, objective, stageNames = []): Promise<WorkflowRecord>` — 배타성 검사 없이 항상 새로 생성(자체적으로 배타성을 관리하는 호출자용).
  - `async appendEvidence(record, kind, summary, detail?): Promise<EvidenceEntry>` — `.connect-code/logs/evidence/<id>.jsonl`(신규 경로, `resolveLogsDir` 기준)에 한 줄 append하고 `record.evidenceCount`를 증가시켜 저장. 레거시 `.connect-code/omc/evidence/<id>.jsonl` 경로에 파일이 있고 신규 경로에는 없으면, 그 내용을 신규 파일로 먼저 이어받은 뒤 append(Plan65 경로 이동 과도기 지원).
  - `async writePlanArtifact(slug, content): Promise<string>` — 승인된 실행계획 문서를 `.connect-code/omc/plans/<slug>.md`(slug을 안전한 파일명으로 정규화, 60자 캡)로 저장.
  - `async readEvidence(workflowId): Promise<EvidenceEntry[]>` — evidence 파일(신규 경로 우선, 없으면 레거시 경로)을 줄 단위 JSON 파싱.
  - `async cancelActive(sessionId): Promise<string[]>` — 세션의 모든 라이브(`active`+`paused`) 워크플로를 `cancelled`로 표시. `paused`도 포함하는 이유: paused drive는 `startExclusive`에 여전히 라이브라 다른 objective를 `busy`로 막고, busy 안내가 `/cancel`을 지시하므로 `/cancel`이 실제로 paused를 해제해야 함(안 그러면 `reconcileStaleActive`가 paused를 건너뛰어 재시작에도 남는 해제 불가 deadlock).

**로직 설명**: `startExclusive`는 이 파일에서 유일하게 "읽기-판단-쓰기"를 하나의 파일 락 안에서 수행하는 메서드로, 같은 objective의 재발급을 멱등하게 재사용하면서 다른 objective의 동시 드라이브는 명시적으로 거부한다(`create()`는 이 배타성 검사를 하지 않으므로 호출자가 직접 관리해야 함) — 리뷰 체크포인트로 일시정지(`paused`)된 워크플로도 여전히 "라이브"로 취급해, 같은 objective의 재발급이 같은 승인 게이트에 도달하는 경쟁 파이프라인을 새로 만들지 않고 그 paused 레코드를 재사용한다. evidence 로그는 두 경로 체계 사이의 과도기(Plan65 경로 이동)를 지원한다 — `appendEvidence`는 새 경로에 파일이 없고 레거시 경로에 있으면 그 내용을 새 파일로 이어받아 계속 append하고, `readEvidence`는 새 경로가 없을 때만 레거시로 폴백해 읽는다. `reconcileStaleActive`/`reconcileAllStale`은 프로세스 재시작 시 "실행 중"으로 남아있는 레코드가 실제로는 죽은 프로세스의 잔재임을 가정하고 정리하는 시작 전용 루틴 — `PlanStore.reconcileStaleRunning`/`GoalStore.reconcileStaleRunning`과 동일한 패턴을 워크플로 레벨에서 반복한다.

## Plan 130 §12 — 호환성 하드닝 (v8.3.9)

**`PlanOrchestrator.step` (C-02)**: empty/incomplete pause 판정에서 합성 `empty_response` 조건을
`runResult.success && emptyFinalResponse && toolSuccessCount===0`으로 좁혔다 — 이전엔 non-success
`provider_error`(빈 final text)까지 `empty_response`로 재라벨돼 retry-now 루프로 변질됐다. 이제 성공한
`final_answer` 턴의 빈 텍스트만 `empty_response`로 합성하고 실제 stopReason(provider_error 등)은 보존한다.
`isRequestIncompatible`(`stopReason==="provider_error" && diagnostic.failureKind==="request_incompatible"`)
분기를 `retryDisposition` 체인에 추가해 `retry-later`로 pause하고, pauseMessage로 "서버가 forced
tool_choice 거부(thinking mode) — 모델/프로바이더 변경 또는 서버 thinking off 후 resume"라는 실행 가능한
안내를 준다(즉시 같은 request 재전송 방지).

**`PlanStore` 정적 분해 (C-05)**: `isEvaluationObjective(objective)` — 평가/감사/점검 의도("현재 구현
상태 평가", "배포 가능 여부 감사", "assess deployment readiness")를 감지하되 `demandsImplementationWork`/
`isDocumentationObjective`로 먼저 걸러 복합 "평가하고 그 다음 구현" 요청은 build로 남긴다. `decomposePlan`은
documentation fast-path 다음에 evaluation 분기를 두어, LLM 분해가 불가/실패한 fallback에서도 평가 목적이면
**inspect(decision)→verify(verification)→judge(decision)→report(documentation)** read-first 템플릿을
쓴다 — `Project scaffolding`/`Core implementation` 같은 build phase를 만들지 않아, 평가만 요청한 run이 source
mutation으로 확대되지 않는다(inspect/judge는 `decision` kind라 NA-1 forced-write를 유발하지 않음).

## QA1029 — 필수 도구 미사용 · lease 잃음을 참 사유로 (T1)

- `isRequiredToolNotUsed = runResult.requiredToolNotUsed === true`(`ConversationRuntime`이 REQUIRED_TOOL_NOT_USED로 `tool_error`를 확정할 때만 세운다). 문구: `Phase paused: the model answered in text without calling a tool, even after being required to (REQUIRED_TOOL_NOT_USED) — no tool ran or failed, …` + 자동 재시도 여부. `retryDisposition`: 같은 지문의 두 번째(`previousNoProgressCount >= 1`)면 `retry-later` — runPlanLoop의 자동 재개가 연속 멈춤 상한(99)까지 곱해지지 않는다. `namesCause`에 들어가 계획 기록과 step 반환 메시지도 같은 문장이다.
- **종료 코드를 확인하지 못한 검증**(QA1029 1.7.4 DESKTOP-R-004): `forwardRuntimeEvent`가 명령 결과의 `exitCodeUnknown`/`exitCode === 0`을 센다(`commandExitOf`). 검증 단계에서 설정된 검증기가 없고 실제 0을 본 명령이 0개인데 "모름"이 1개 이상이면 `retry-later`로 멈춘다("verification result could not be confirmed …", ko "검증 결과를 확인할 수 없음 —…"). 0을 본 명령이 하나라도 있으면 종전과 같다.
- **품질 멈춤 상한**(T1 후속): 런은 성공했지만 결과가 요건을 못 채운 멈춤 넷 — 서술만(NA-1) · 검증 단계 전부 실패(D-01) · 도구 규약 비준수(D-03 no-tool) · 결정 복창(R-3) — 은 `boundQualityPause(phaseId, shape)`(인스턴스 Map, 드라이브 안에서만 셈)로 첫 번째는 자동 재시도(` Retrying once automatically.`), 두 번째부터 `retryDisposition: "retry-later"`(` Not retrying automatically …`)다. 예전에는 비어 있어 runPlanLoop 가 연속 멈춤 상한 99까지 돌렸다. 반복 감지(NA-2)는 첫 번째부터 retry-later. GoalRuntime 의 중단 문장도 `goalLeaseLostMessage`로 lease 잃음을 구분한다(`pauseReason`은 그대로 aborted).
- `isUserAbort`인데 `leaseLostFromSignal(this.options.abortSignal)`가 있으면 `leaseLostPauseMessage("Phase", …)`(`lease_lost`, "you did not cancel it")를 쓴다. `retryDisposition`은 그대로 `none`(다른 프로세스가 몰 수 있으니 자동 재시도하지 않는다).

## QA v62 — 거부를 "도구 고장" 으로 보고하던 자리

`isToolError` 갈래의 문구가 "a tool kept failing and its retry budget was exhausted" 였다.
그런데 `tool_error` 는 **권한 거부로 멈춘 경우도** 포함한다(`ConversationRuntime` 이
`MAX_PERMISSION_DENIALS` 에서 `stopReason = "tool_error"` 로 확정한다). 그 경우 이 문구는
사용자를 고장난 도구를 찾으러 보낸다 — 실제로 고칠 것은 **명령이나 권한 모드**다. 런타임
자신은 같은 자리에서 옳게 말하고 있었다: *"A refusal is a decision, not a tool failure —
retrying will not change it."*

`step()` 이 `permission-result`(`approved === false`) 이벤트로 마지막 거부를 기억하고, 그것이
마지막 도구 실패와 같은 도구이면 거부 전용 문구를 쓴다. `stopReason` 자체는 바꾸지 않았다 —
재개 의미론(`retryDisposition`)을 건드리지 않고 **말만 사실에 맞춘다.**

## 9회차 평가 — 일시정지 사유가 사실과 다르던 자리 (R9-6)

**`PlanOrchestrator.step`의 pauseMessage 체인**: `retryDisposition === "retry-later"`의 **기본
갈래**가 원인을 `(provider unavailable)`로 단정하고 있었다. 그 갈래에 도달하는 경우는 셋이다 —
first-token 타임아웃, 동일 fingerprint 반복 mid-stream 타임아웃, 그리고 `isFailureAfterWork`.
앞의 둘은 실제로 provider가 답하지 않은 것이지만, 세 번째는 **작업을 적용한 뒤 무엇 때문이든
턴이 끝난 것**이라 원인이 다양하다. 실측(2026-08-23)에서 `stopReason=max_iterations`로 멈춘
phase가 이 문구를 받았고, 그 시점 직전 4번의 provider 요청은 전부 성공(`/logs`에 `(ok) 2816ms`)
이었다 — 사용자를 존재하지 않는 서버 문제로 보내는 진단이다.

같은 파일 361–363행의 주석이 이 실수를 이미 기록하고 있다(Plan 126 S-04이 `tool_error`에 대해
고친 것). 남은 기본 갈래를 셋으로 나눴다.

```text
isProviderTimeout      → "(provider unavailable)"   ← 이 문구가 실측 사실인 유일한 경우
isFailureAfterWork     → "…ended with <stopReason> after this phase already applied changes —
                          pausing for an explicit resume so the applied work is reviewed
                          instead of redone."
그 외                   → "…ended with <stopReason> — pausing for an explicit resume instead of
                          an immediate retry."      ← 원인을 주장하지 않는다
```

`retryDisposition` 계산·pauseKind·재개 경로는 한 줄도 바뀌지 않는다. 바뀐 것은 **사용자가 읽는
사유**뿐이며, `test/plan126.test.ts`의 "도구 실패를 provider 탓하지 말 것" 계약은 그대로 통과한다.

## 9회차 평가 — status 명령이 상태를 말하지 않던 자리 (R9-4)

**`/plan-execute status`·`/goal status`(`SlashCommandRegistry.ts`)**: 두 핸들러가 이벤트를
`planRuntimeEvent(shown, shown.status, "Plan status.")` / `goalRuntimeEvent(active, …, "Goal status.")`
로 만들고 있었다. 이벤트의 **구조 필드**는 예전부터 완전하다(`buildPlanRuntimeEvent`가 objective·
phases·phaseCount·currentPhaseIndex를 싣는다) — VS Code 카드는 그것으로 그린다. 그래서 카드가 없는
호스트에서만 결함이 보였다: CLI의 plan 이벤트 렌더링은 `[plan] {status}: {message}` 한 줄이므로
출력 전체가 `[plan] paused: Plan status.`였고, 정지 안내는 스스로 "watch with /plan-execute status"
라고 가리키고 있었다.

`formatPlanStatus(plan)` / `formatGoalStatus(goal)`을 추가해 그 `message`에 요약을 싣는다.

- plan: `Plan <id> [<status>] · phase i/N — <objective 80자>`, 단계 목록(현재 단계에 `▶`,
  `STATUS_PHASE_LINES`=8줄까지, 초과분은 개수), `consecutivePhasePauses`(0이 아닐 때),
  마지막 이벤트 한 줄, `paused`면 다음 명령(`/plan-execute resume …`).
- goal: `Goal <id> [<status>] · iteration i/N — <objective>`, 토큰 줄(예산이 있으면 `tokens: N/M`, 예산 0 · 없음이면 `tokens: N (unlimited)` — 아래 "토큰 예산 0 = 무제한"),
  `pauseReason`, `paused`면 다음 명령.

결과의 `kind`("event")와 구조 필드는 불변이므로 `test/slash.test.ts`가 고정한 계약
(`planStatus.event.phases`/`phaseCount`)은 그대로다.

## Plan 167 F-03 — 송신 전 게이트로 멈춘 단계 (2026-10-23)

`PlanOrchestrator.step()` 의 일시정지 판정(`isContextOverflow`)은 종전의 `stopReason === "provider_error" && diagnostic.failureKind === "context_overflow"` 에 더해 `runResult.stopReason === "context_budget_exceeded"` 도 같은 경로로 본다 — 송신 전 예산 게이트가 보내지 않은 단계는 같은 본문을 곧바로 다시 보내면 같은 판정이 나므로 맹목 재시도하지 않고 `retry-later` 일시정지로 두고, 사용자가 범위 · 맥락을 줄이거나 `/compact` 한 뒤 재개한다. 시험은 `test/qa167-f01-f03-pre-send-gate.test.ts` 의 "PlanOrchestrator 는 context_budget_exceeded 를 context_overflow 와 같은 일시정지(retry-later)로".

## 토큰 예산 0 = 무제한 (2026-10-23)

`goal.tokenBudget` · `plan.planTokenBudget` 이 0 이면 그 루프는 토큰으로 멈추지 않는다(설정 읽기 규칙은 `04-config.md` "Goal/Plan 토큰 예산"). 런타임의 소진 판정은 종전부터 `tokenBudget > 0` 일 때만 돈다 — `GoalRuntime.iterate()` 의 반복 시작 검사와 턴 뒤 검사, `PlanOrchestrator.step()` 의 단계 시작 검사와 단계 안 턴 검사 · 사용량 이벤트 — 그래서 런타임은 바뀌지 않았고 아래 두 계산과 표시만 고쳤다.

- **계획 생성의 목표 예산 상속(`SlashCommandRegistry.ts` plan 핸들러, `plan.inheritGoalDefaults`).** 종전 `min(P, G)` 는 계획 설정 P=0 이고 목표 예산 G>0 일 때 0 이 되어 목표가 정한 상한이 사라졌다. 지금: G≤0(또는 활성 목표 없음)이면 P, G>0 이고 P=0 이면 G, 둘 다 양수면 `min`. (P,G) → (0,0)=0 · (0,50000)=50000 · (300000,0)=300000 · (300000,50000)=50000. `test/qa-token-budget-unlimited.test.ts` (c)가 네 조합을 고정한다.
- **명시적 재개의 예산 증액(`explicitResumeTokenIncrement` → `extendBudgetsForExplicitResume`).** 종전에는 계획 설정이 0 이면 증액량이 0 이라, 설정을 0 으로 바꾸기 전에 만든(또는 목표 예산을 물려받은) 예산 있는 계획이 재개해도 단계 시작 검사에서 같은 자리에 다시 멈췄다. 지금 설정이 0 이면 증액량은 기본값 `createDefaultSettings().plan.planTokenBudget`(262144)이다. `inheritGoalDefaults` 이면 목표에 남은 토큰(`goal.tokenBudget - tokensUsed`)을 넘지 않지만, 목표 예산이 0 · 없음이면 목표는 증액을 묶지 않는다. 예산이 0 인 계획은 `extendBudgetsForExplicitResume` 의 조건 `plan.tokenBudget > 0` 이 애초에 건너뛰고, 있는 예산을 0 으로 덮어쓰지도 않는다 — 기본 예산 한 번만큼 늘린다. 그래서 설정을 0 으로 바꿔도 예산이 이미 있는 옛 계획은 무제한이 되지 않고 재개 때마다 262144 씩 늘어난다(완전 무제한은 새 계획이나 새 goal 에서).
- **표시.** `/goal status`(`formatGoalStatus`)는 예산 0 · 없음이면 `tokens: N (unlimited)`, 양수면 `tokens: N/M` 을 적는다(종전에는 예산 0 이면 줄이 없었다). VS Code 웹뷰 카드는 `main.js` 의 `tokenMetaOf(event)` 로 예산 0 · 없음이면 `~5k/∞ tok`(종전 `~5k/0k tok`)을 그린다. 데스크톱 렌더러 · CLI `ttyRenderer` · `webviewRenderer` · `describeRunStop` 은 `tokenBudget` · `tokenEstimateUsed` 를 읽지 않아 바뀌지 않았다.
- **토큰 예산 0 이 끄지 않는 상한(무한 루프 안전장치).** goal: `maxIterations`(도달 시 `failed`), `maxAutoContinues`(`paused`, user-gate), `maxConsecutiveFailures`(`failed`), `maxVerifierFailures`. plan: `MAX_PLAN_STEPS`, `maxConsecutivePhasePauses`, 단계 연장 최대 `PHASE_BUDGET_MAX_EXTENSIONS`(3회), `phaseMaxIterations`, `runtime.maxIterations`. 이 이름들이 코드에 있음은 확인했고, `runPlanLoop` 드라이버 하드 바운드와 `maxVerifierFailures` · `maxConsecutivePhasePauses` 의 정확한 도달 동작은 이 문서 작업에서 열어 보지 않았다(구현 보고).
- 시험: `test/qa-token-budget-unlimited.test.ts` (23) — 예산 0 에 사용량 10억이어도 `GoalRuntime` · `PlanOrchestrator` 가 멈추지 않고, 양수 예산은 종전대로 `budget` 으로 멈춘다.

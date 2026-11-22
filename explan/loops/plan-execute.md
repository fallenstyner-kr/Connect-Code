# Plan-Execute 루프 로직 (/plan-execute)

## 개요

`/plan-execute`는 하나의 objective를 **여러 phase로 분해(decompose)한 뒤, 각 phase를 LLM 턴으로 실제 실행하고 검증하면서 plan 전체가 끝날 때까지 자동으로 구동**하는 루프 명령이다. 진입점(`planHandler`)이 plan을 만들고, 드라이버(`runPlanLoop`)가 `PlanOrchestrator.step()`을 반복 호출하며, 오케스트레이터가 phase 하나씩 `ConversationRuntime`을 돌려 완료/일시정지/실패를 판정한다. plan 그래프·상태는 `PlanStore`(plans.json)와 `PlanGraphCheckpointer`에 영속화되어 프로세스가 죽어도 재개(resume)할 수 있다.

핵심 파일:
- 진입/드라이버: `src/ui/slashCommands/SlashCommandRegistry.ts` (`planHandler`, `runPlanLoop`)
- 엔진: `src/engine/runtime/PlanOrchestrator.ts` (`step()`)
- 그래프: `PlanGraph.ts`, `PlanGraphNodes.ts`, `PlanGraphBackend.ts`, `PlanGraphCheckpointer.ts`
- 영속화/분해: `PlanStore.ts`
- 프롬프트: `PlanPrompt.ts`
- 완료 검증: `CompletionVerifier.ts`, `SemanticVerifier.ts`
- 변경 전 가드(옵트인): `PlanFirstGuard.ts`
- 런타임 조립: `createRuntimeEnvironment.ts`

---

## 진입점

1. **키워드/슬래시 매칭** — `SlashCommandRegistry.ts:186`에서 `plan-execute:` 콜론 키워드가 `{ id: "plan-execute", spawn: true, match: colonKeyword("plan-execute", ...) }`로 등록된다. 일반 슬래시 명령 등록은 `SlashCommandRegistry.ts:457-464` (`name: "plan-execute"`, `handler: planHandler`, `availability: { vsix: true, cli: true }`). 사용법 문자열: `/plan-execute <objective|status|pause|resume [phaseId]|approve [phaseId]|retry-phase <id>|clear|graph>`.

2. **핸들러 분기** — `planHandler` (`SlashCommandRegistry.ts:4123`)가 첫 토큰을 소문자화해 subcommand로 본다. 알려진 subcommand 집합은 `["status","pause","resume","clear","graph","retry-phase","approve"]` (`:4134`). `plan.enabled=false`면 status/list/graph 외에는 거부한다 (`:4135`).

3. **objective(생성-실행) 경로** — subcommand가 없거나 알려진 것이 아니면 전체 인자를 objective로 간주하고 "생성 후 즉시 실행"한다 (`:4139` 이후). 먼저 모호성 게이트를 거친다:
   - `applyAmbiguityGate(rawObjective, "plan", context)` (`:4141`, 정의는 `:3981`). 게이트는 `settings.ambiguityGate`가 켜져 있고 scope가 일치하며 secrets가 있을 때만 실제 인터뷰를 돌린다. 자율(autonomous) 컨텍스트에서는 `allowAutonomousInterview`를 통과하지 못하면 즉시 통과(fail-open)시킨다 (`:3992`). 게이트 세부는 goal 루프와 공유되므로 **explan/loops/goal.md 참고**.
   - 게이트에서 사용자가 거절하면 "Plan creation cancelled"로 종료 (`:4142`).

---

## Plan 생성/분해 단계

`planHandler`의 objective 경로는 세 가지 분해 방식을 순서대로 시도한다.

### 1) 문서형 objective → LLM 분해 건너뜀
`isDocumentationObjective(objective)` (`PlanStore.ts:242`)가 true면 `plan_decompose` LLM 턴을 아예 건너뛴다 (`SlashCommandRegistry.ts:4160`의 조건에서 제외). 문서 작성 요청("…md 파일로 만들어줘")을 구현 phase로 쪼개면 존재하지 않는 소스를 편집하려다 멈추기 때문(Plan 71 I-5, Plan 74 R-1). 이 경우 아래 static 템플릿이 **단일 "Write the document" program phase** 하나만 만든다(`PlanStore.ts:369-381`). 단, `demandsImplementationWork()`(`PlanStore.ts:265`)가 감지되는 복합 objective는 문서형에서 제외된다(Plan 86 W-1).

### 2) LLM 분해 (`plan_decompose` 턴) — 기본 경로
조건: `!isDocumentationObjective && settings.plan.llmDecomposition && context.secrets` (`SlashCommandRegistry.ts:4160`). `plan.llmDecomposition` 기본값은 `true` (`Settings.ts:155`). CLI에서는 `CONNECT_CODE_PLAN_LLM_DECOMPOSITION=false`로 끌 수 있다 (`CliSettings.ts:256-257`).

호출 체인:
1. **분해 프롬프트 구성** (`:4163-4184`) — "Call the plan_decompose tool EXACTLY ONCE ... then STOP", "Do NOT begin implementing"과 phase 제약(최대 `maxPhases`개, 작은 single-focus phase 선호, 각 phase는 새 산출물, 재확인/재문서화 phase 금지 등 Plan 100/74 규칙).
2. **분리된 세션 사본에서 실행** — `decomposeSession = { ...context.session, messages: [] }` (`:4191`, Plan 126.1 T-04). 분해 턴의 프롬프트/JSON이 이후 phase 실행 턴이 상속하는 대화 이력에 새지 않게 한다.
3. **전용 런타임** — `createRuntimeEnvironment({ ..., runPurpose: "plan-decomposition" })` (`:4192-4203`). 이 runPurpose는 `maxIterations`를 `plan.decomposeMaxIterations`(기본 3)로 좁힌다 (`createRuntimeEnvironment.ts:166-174`). `plan_decompose` 툴은 plan-phase 런타임에서는 제외되지만(`createRuntimeEnvironment.ts:95`) decomposition 런타임에는 있다.
4. **툴 강제 및 planId 포착** — `forceToolChoice`면 `toolChoice: { name: "plan_decompose" }` (`:4241`). tool-result에서 정확한 `planId`를 잡아둔다(`:4245-4247`, Plan 119 F-07). 이는 dedup 재사용으로 기존 zero-progress plan을 **갱신**했을 때 before/after ID diff만으로는 놓치는 경우를 막는다(RC-08).
5. **생성된 plan 선택 & 실행** — tool-result의 planId로, 없으면 `selectFreshlyCreatedPlan(...)`으로 이번 턴에 생긴 plan을 고른다 (`:4260-4264`, Plan 65 RC-1: 과거 objective의 stale plan을 재사용하지 않기 위함). plan이 있으면 `runPlanLoop(decomposed, context)` (`:4269`).
6. **텍스트 salvage** — 모델이 툴을 호출하지 않고 phase 계획을 텍스트로만 뱉었으면 `salvagePhasesFromText(decomposeText, maxPhases)` (`PlanStore.ts:444`)로 복구해 plan을 만들고 실행 (`:4278-4295`, Plan 71 I-3 / Plan 125 R-01: 누적 transcript 전체에서 마지막 phases JSON을 취함).

### 3) static 템플릿 폴백
LLM 분해가 plan을 못 만들었거나(`decompositionFallbackReason`), llmDecomposition이 꺼졌거나, secrets가 없으면 (`:4296-4303`) 정적 템플릿으로 생성한다: `PlanStore.create(...)` → 내부에서 `decomposePlan(objective, maxPhases, defaultMode)` (`PlanStore.ts:365`). mixed 모드 기본 4-phase(scaffolding → core → verification → documentation, `PlanStore.ts:395-432`).

### 공통 후처리 (PlanStore.create)
- `sanitizePhaseDependencies` (`PlanStore.ts:315`)가 존재하지 않는 `dependsOn` 참조를 제거하고, 의존 사이클을 원래 배열 순서의 순차 체인으로 강등한다(Plan 73 / Plan 104 F-8c). 이후 `validatePlanGraph`가 hard-fail하지 않게 하는 방어선이다.
- `PlanRecord` 생성: `status:"running"`, `schemaVersion`, `currentPhaseId = phases[0].id`, `tokenBudget`, `maxConsecutivePhasePauses`, `consecutivePhasePauses:0` (`PlanStore.ts:177-197`).

---

## 실행 루프 (runPlanLoop → PlanOrchestrator.step())

### 드라이버: runPlanLoop (`SlashCommandRegistry.ts:4524`)
- `resolveAutonomousExecutionSettings` (`:4530`)로 자율 실행 설정을 확정.
- **런타임 팩토리** (`:4544-4557`) — `createRuntimeEnvironment({ ..., runPurpose: "plan-phase", mutationCheckpoint })`를 반환하는 팩토리. 각 phase가 이 팩토리로 `ConversationRuntime`을 받아 실제 툴을 실행한다. runPurpose `"plan-phase"`는 `maxIterations`를 `plan.phaseMaxIterations`(기본 40, 2026-10-17 전에는 12 — 진척 중 소진 시 단계 안에서 최대 3회 연장)로 좁히고(`createRuntimeEnvironment.ts:153-160`), plan-phase 전용 `phase_status` 툴을 등록하며(`extraTools.ts:1058`), `plan_decompose`를 제외한다.
- **오케스트레이터 생성** (`:4558-4600`) — `new PlanOrchestrator(context.planStore, { runtimeFactory, emit, abortSignal, decisionPolicy, decisionScoreThreshold, allowUnverifiedAutoComplete: plan.autoCompleteWithoutVerifier, forceToolChoice, noToolRetryAttempts, completionVerification, executionJournal, ... })`. `autoCompleteWithoutVerifier` 기본 true (`Settings.ts:151`) — false면 verifier 없는 모든 phase가 수동 승인 대기로 멈춘다(정책 라인 경고, `:4518`).
- **바운드 루프** (`:4601-4655`) — `hardBound = maxPhases*2+1`. 매 반복에서 `orchestrator.step(plan)`. plan status가 `running`이면 계속. `paused && pauseKind==="recoverable"`이고 `retryDisposition`이 `retry-later`/`none`이 아니면, 실패한 phase를 `pending`으로 되살리고 status를 `running`으로 돌려 자동 재시도(`:4638-4653`, Plan 104 F-7 / Plan 119 F-05). 그 외 pause(user-gate/budget/retry-later/user-abort)는 루프 종료.
- **하드바운드 소진 처리** (`:4661-4674`) — 루프가 여전히 running인 채 hardBound를 소진하면 plan을 명시적으로 `paused`로 강등(Plan 117 F-11). 사용자 abort는 `user_cancelled`로 구분(Plan 118 F-14). 단 abort 신호에 `LeaseLostError`가 실려 있으면(`leaseLostFromSignal`) 사용자 취소가 아니라 `lease_lost` 문장(`leaseLostPauseMessage("Plan")`)으로 멈추고 끝낸다(QA1029 CLI-BUG-012).

### 오케스트레이터: PlanOrchestrator.step() (`PlanOrchestrator.ts:188`)
step()은 **한 번 호출에 ready phase 하나**를 처리한다.

1. **선행 가드** (`:190-228`) — status가 running이 아니면 no-op; `validatePlanGraph(plan)` 실패 시 plan `failed`(`:193`); `stepCount > MAX_PLAN_STEPS(100)` 실패(`:203`); 토큰 예산 초과 시 pause(`pauseKind:"budget"`, `:211`); `consecutivePhasePauses >= maxConsecutivePhasePauses`(기본 **3** — `Settings.ts:167`·`schema.ts:1243`, `:29/:221`)면 plan `failed`.
2. **phase 선택** (`:229-247`) — `preferredPhaseId` 우선, 아니면 langgraph 백엔드면 `criticalPathPhase()`, native면 `nextReadyPhase()`. ready phase 정의는 `readyPhases()`(`PlanGraphNodes.ts:44`): `pending`/`paused`이며 `dependsOn`이 모두 `completed`인 phase(paused를 포함하는 이유는 resume 재시도 경로). 남은 phase가 있으나 ready가 없으면 dependency deadlock으로 `pauseKind:"user-gate"`.
3. **리뷰 체크포인트 선처리** (`:255-293`):
   - `pendingReviewApproval && approveReview` → phase를 **직접 completed**(LLM 재실행 없음, Plan 106 R-2).
   - `pendingReviewApproval`만 → approve/retry-phase를 요구하며 `user-gate` pause(리뷰→resume→리뷰 무한루프 방지).
   - `workEvidence.failureAfterWork` → 이미 변경을 적용하고 실패한 phase는 blind 재실행 대신 리뷰 체크포인트로 라우팅(Plan 124 V-04).
4. **phase 실행** (`:296-760`) — phase를 `running`으로 전환, no-regression 완료 검증 baseline 캡처(`:300-307`), `runtimeFactory`가 있으면:
   - `buildPlanPrompt(plan, phase, ...)` (`PlanPrompt.ts:19`)로 실행 계약 프롬프트 구성. "실제 툴을 호출하라, phase_complete 같은 라이프사이클 툴을 만들지 마라, 이미 충족되면 `phase_status(state='already_satisfied')`를 호출하라" 등.
   - `runtime.run(...)`을 forceToolChoice/continuation 루프와 함께 실행하며 `toolCallCount`/`toolSuccessCount`/`toolErrorCount`/`phaseSignal`/`lastToolFailure`를 집계(`:349-498`). **`NON_IMPLEMENTATION_TOOLS`(`:35`)에 속한 read-only/meta 툴 성공은 "실제 작업 증거(toolSuccessCount)"로 세지 않는다** — 관찰만 하고 "구현했습니다"라고 서술하는 거짓 완료를 막는 핵심 장치(Plan 101 F-2). 프로그램 phase가 narration만 하면 `noToolRetryAttempts`만큼 강제-툴 프롬프트로 재시도(`:409-498`, Plan 71).

### PlanFirstGuard의 개입 (옵트인)
`PlanFirstGuard`(`PlanFirstGuard.ts:48`)는 **모든** 런타임 조립 시 `ToolExecutor`에 주입된다(`createRuntimeEnvironment.ts:200-207,230`). 따라서 plan-phase 실행 턴에서 변경(write 계열) 툴이 호출되면 그 전에 `assertToolAllowed`가 개입한다. 다만 `planFirst.enabled` 기본값은 **false**(`Settings.ts:394`)라 기본 구성에서는 사실상 no-op다. 켜져 있으면: 변경 툴은 plan 파일(`.connect-code/current-plan.md`)이 존재하고 필수 섹션(계획/Context/변경 파일 목록/단계별 실행 계획/검증 방법)을 모두 담아야 허용된다(`PlanFirstGuard.ts:29-35,60-73`). `createRuntimeEnvironment`가 `autoApproveValidPlan=true`로 만들기 때문에 **구조적으로 valid한 plan은 수동 `/plan-first approve` 없이 게이트를 통과**한다(파일 존재·섹션 완비는 여전히 요구). 이 기능은 plan-execute의 phase 분해와는 별개의 툴-레벨 변경 가드다.

---

## 완료 판정

"완료"는 여러 단계 가드를 모두 통과해야만 인정된다. 과거 버그(Plan 127: `/plan-execute`가 4 phase 모두 COMPLETE로 보고했지만 실제로는 컴파일 실패/테스트 실패/시작 크래시였음)를 막기 위한 가드가 커밋 `fa49c785 "feat: Plan 122-127 ... false-COMPLETE guards"`로 추가되었고, 현재 `PlanOrchestrator.step()`에 다음과 같이 구현돼 있다.

### phase 실행 결과 가드 (거짓 COMPLETE 방지, 순서대로)
1. **비-성공/빈 응답 pause** (`:532`) — `runResult.success`가 아니거나(aborted/provider_error/incomplete/max_iterations/tool_error) 성공 툴 없이 빈 최종 텍스트면 phase를 `paused`(`pauseKind:"recoverable"`, `retryDisposition` 세분화). 단 "성공 툴 실행 후 빈 응답(tool-then-silent)"과 "명시적 phase_status 신호 후 빈 응답(signalledThenSilent, `:531` Plan 127 D-02)"은 완료로 취급.
2. **narration-only no-op pause** (`:662`, Plan 68 NA-1 / Plan 74 R-3) — `program`/`documentation` phase가 `toolSuccessCount===0`이면(파일을 실제로 안 씀) `allowUnverifiedAutoComplete` 우회 **이전에** pause. 문서 phase도 산출물이 파일이므로 포함.
3. **verification 전량 실패 pause** (`:681`, Plan 127 D-01) — `verification` phase가 `toolSuccessCount===0 && toolErrorCount>0`이면(tsc/npm test가 전부 non-zero 종료했는데 verdict만 낸 경우) pause. "추론만으로 결론"과 "돌린 검사가 전부 실패"를 구분.
4. **tool-protocol 비준수 pause** (`:700`, Plan 127 D-03) — `program`/`documentation`이 강제-툴 재프롬프트 이후에도 산문으로만 끝나 `diagnostic.failureKind==="no-tool"`이면, 한 파일 쓰고 나머지를 서술한 경우라도 narration으로 보고 pause.
5. **decision 재진술 pause** (`:717`, Plan 74 R-3) — `decision` phase가 objective를 거의 그대로 되풀이하면(`looksLikeRestatedObjective`, `:965`) pause.
6. **동일 텍스트 반복 pause** (`:731`, Plan 68 NA-2) — 연속 phase가 40자 이상 동일 텍스트를 반환하면 looping으로 보고 pause.
7. **phase_status 신호 처리** (`:635-658`) — `blocked`면 user-gate pause; `already_satisfied` + 변경 없음 + verifier 없음이면 자동완료가 아니라 **리뷰 체크포인트**(approve/retry)로 라우팅(Plan 124 V-03).

### verifier / 정책 판정 (`:762-841`)
- `decisionPolicy==="always"` → 완료 전 항상 리뷰 pause(pendingReviewApproval).
- `phase.verifierCommand` 있음 → `runVerifier(...)`(`:984`)가 명령을 실행하고 `SemanticVerifier.evaluateVerifierOutput`(`SemanticVerifier.ts:15`)로 종료코드+출력 키워드(fail/error/pass/success 등)를 점수화, `decisionScoreThreshold`(기본 0.65) 이상이어야 통과. 실패 시 phase `failed`+plan `paused`.
- `decisionPolicy==="ask"` → verifier 통과 후 questionHandler로 사용자 확인(`:793`).
- verifier 없음 + `!allowUnverifiedAutoComplete` → **리뷰 체크포인트**로 pause(pendingReviewApproval, `:822-840`). approve가 재실행 없이 완료시킴(Plan 124 F-01, phase-1-loop 버그 방지).

### plan-완성 게이트 (`:842-850`)
이 phase가 완료되면 **plan 전체가 끝나는 경우에만**(`wouldCompletePlan`) `runCompletionGate`(`:929`)가 프로젝트 캐노니컬 verifier를 돌린다. 중간 phase마다 전체 빌드/테스트를 돌리면 아직 미완성인 상태에서 false failure가 나기 때문(Plan 80 §11-G). 게이트 내부:
- `runConfiguredCompletionVerifier`(`CompletionVerifier.ts:84`) → `detectCanonicalCommand`(`:33`)가 `npm test`(package.json scripts.test), `python -m pytest`, `cargo test`, `go test ./...`를 자동 탐지.
- `parseStructuredTestSummary`(`:252`)로 failed/passed 수를 파싱. `no-regression` 모드면 시작 시 캡처한 baseline과 비교해 실패 수가 늘지 않았을 때만 통과(`:96-102`).
- 실패면 phase `failed`+plan `paused`(`pauseKind:"recoverable"`). 이 게이트가 "컴파일/테스트 실패인데 COMPLETE" 보고를 최종적으로 차단한다.

phase가 모든 관문을 통과하면 `phase.status="completed"`, `consecutivePhasePauses=0`, 그래프 체크포인트 저장, 다음 ready phase로 진행(`:851-857`). 전 phase가 completed/skipped면 `plan.status="completed"`(`:900-905`).

> 완료 검증(CompletionVerifier/SemanticVerifier)의 상세 API·hook 연동은 **explan/06-engine-runtime/03-plan-goal.md** 및 **explan/09-hooks.md** 참고.

---

## 상태 영속화 및 resume

### 저장되는 것
- **PlanStore → plans.json** (`PlanStore.ts:90`, 경로 `PlanStore.ts:231` — 로컬 폴백 또는 `~/.connect-code/plans.json`). `PlanRecord`에 `phases[]`(각 PhaseRecord의 status/objective/acceptance/verifierCommand/dependsOn/**pendingReviewApproval**/**workEvidence**/recovery), `status`, `stepCount`, `tokensUsed`, `consecutivePhasePauses`, `completionVerificationBaseline`, `pendingGate`, `events[]`가 담긴다(`PlanStore.ts:24-88`). 원자적 쓰기+파일락, 최근 50개 유지(`:108-133`).
- **PlanGraphCheckpointer → plan-graph-checkpoints.json** (`PlanGraphCheckpointer.ts:16`) — phase 완료마다 `graph.checkpoint()`(currentPhaseId, completedPhaseIds)와 topology 문자열을 저장(`PlanOrchestrator.ts:855-857`). 최근 200개 유지.
- **ExecutionJournal** — phase 실행 시작 시 `begin`, 변경 툴마다 `recordMutation`(런타임 팩토리의 `mutationCheckpoint` 콜백 경유), 종료 시 `complete`(`PlanOrchestrator.ts:329-334,758`). 크래시-후-변경 감지에 사용.

### 재개(resume) 복원
- `readyPhases()`가 `paused` phase를 포함하므로 resume은 JSON 수동 편집 없이 재실행 가능(`PlanGraphNodes.ts:44-51`).
- `/plan-execute resume [phaseId]` (`SlashCommandRegistry.ts:4385-4488`) — 특정 phase resume은 의존성 검사 후 재실행; 일반 resume은 `consecutivePhasePauses`를 리셋하고 `failed`/`running` phase를 `pending`으로 되살려 전진시킨다(`:4482-4484`).
- `/plan-execute approve [phaseId]` (`:4394-4403`) — `pendingReviewApproval` phase를 `runPlanLoop(active, context, phase.id, true)`로 재실행 없이 완료.
- `/plan-execute retry-phase <id> [force]` (`SlashCommandRegistry.ts:4907`) — 멈춘 phase(`paused`/`failed`/stuck-`running`)를 `pending`으로 리셋하고 `pendingReviewApproval`을 내린 뒤, **그 자리에서 `runPlanLoop(active, context, phaseId)`로 구동한다**(`:5027-5028`). `completed`/`skipped`는 계속 거부한다. 이미 변경을 만든(또는 `effect:"mutating"`으로 선언된) phase는 재실행 전에 확인을 묻고, 물어볼 상대가 없으면 `force`를 안내하며 거부한다.
  - **불변식(QA v56):** `plan.status = "running"`으로 저장하는 명령은 그 호출 안에서 구동해야 한다. 종전에는 `retry-phase`가 상태만 바꾸고 반환해서, 화면은 `running`인데 뒤에 도는 것이 없는 좀비가 됐다 — 웹뷰의 [다시 시도]는 이 명령 하나만 보내고(`ui/webview/main.js`), `reconcileStaleRunning`(`PlanStore.ts:246`)은 startup 전용이라 세션 중에는 구제되지 않는다. `test/qa56-plan-retry-phase-drive.test.ts`가 거부 경로까지 함께 건다.
- **스타트업 좀비 정리** — `reconcileStaleRunning`(`PlanStore.ts:148`)이 프로세스 사망으로 여전히 `running`인 plan을 `paused`+`pendingGate:{kind:"unknown-after-crash"}`로 강등(startup에서만).
- **레거시 마이그레이션** — `migratePlanRecord`(`PlanStore.ts:217`)가 schemaVersion 없는 legacy `paused` plan에 `pendingGate:{kind:"legacy-ambiguous"}`를 붙여, 맹목적 `resume`이 이미 끝난 작업을 재실행(V-01)하지 못하게 하고 명시적 phase-타깃 명령을 요구(`SlashCommandRegistry.ts:4409-4421`).

---

## 관련 파일 참조

- 엔진 런타임 상세 API(PlanOrchestrator/PlanStore/PlanGraph/CompletionVerifier 시그니처): **explan/06-engine-runtime/03-plan-goal.md**
- CompletionVerifier/SemanticVerifier의 hook 연동(있다면): **explan/09-hooks.md**
- 모호성 게이트(`applyAmbiguityGate`/`runAmbiguityGate`), `ConversationRuntime`, 자율 실행 설정은 goal 루프와 공유 → **explan/loops/goal.md 참고** (여기서는 중복 설명하지 않음)
- `/autopilot`은 plan-execute의 decompose+execute 흐름을 그대로 사용(생성-실행 위임) → **explan/loops/autopilot.md 참고**
- 병렬 실행 엔진 → **explan/loops/ultrawork.md 참고**

---

## 실패/중단 시나리오

- **모호성 게이트 거절** — 사용자가 확인 프롬프트에서 거절 → "Plan creation cancelled" (`SlashCommandRegistry.ts:4142`).
- **분해 실패** — 모델이 `plan_decompose`를 호출 안 하고 salvage도 불가 → static 템플릿 폴백(`decompositionFallbackReason` 이벤트, `:4310-4315`).
- **plan 그래프 무효** — 사이클/미지 의존성 → `sanitizePhaseDependencies`가 1차 방어, 그래도 `validatePlanGraph` 실패 시 plan `failed`(`PlanOrchestrator.ts:193`).
- **narration-only / 거짓 완료** — 위 "완료 판정"의 가드들이 phase를 `paused`(recoverable)로 잡음. runPlanLoop이 자동 재시도하되 `maxConsecutivePhasePauses`(기본 5)로 상한.
- **provider 불가 / context overflow / failure-after-work** — `retryDisposition:"retry-later"`로 즉시 재시도 대신 명시적 resume 대기(`PlanOrchestrator.ts:589-599`).
- **verifier / 완료 게이트 실패** — phase `failed`+plan `paused`; 실제 테스트/빌드가 통과할 때까지 완료 불가(`:777-790`, `:929-951`).
- **연속 pause 상한 초과** — plan `failed`(`:222-228`).
- **step/토큰 예산 초과** — `MAX_PLAN_STEPS(100)` 초과 시 `failed`, 토큰 예산 초과 시 `paused(budget)`.
- **드라이버 하드바운드 소진** — running 상태로 hardBound 소진 시 `paused`(driver_hard_bound, `:4661-4674`).
- **필수 도구 미사용(REQUIRED_TOOL_NOT_USED)** — 런타임이 `summary.requiredToolNotUsed`를 세우면 `step()`은 "a tool kept failing" 대신 고유 문장으로 멈추고, 같은 지문의 두 번째(`previousNoProgressCount >= 1`)부터 `retry-later`로 즉시 재시도를 멈춘다(단계당 런 2회). QA1029 CLI-BUG-003: 예전에는 retry-now라 연속 멈춤 상한 99까지 돌아 스텁 204 요청/54초 → 고친 뒤 7 요청.
- **분해 턴의 도구 실행** — `plan-decomposition` 런은 `isToolAllowedForRunPurpose`가 실행 시점에 `plan_decompose`·`ask_user_question`만 허용한다(QA1029 DESKTOP-BUG-001). 모델이 지어낸 bash·write_file은 돌지 않고 "Call plan_decompose" 거절 결과를 받는다.
- **사용자 Stop(abort)** — `abortSignal`로 루프 중단, plan을 resumable `paused`(user_cancelled)로 유지(`:4613-4620,4666-4673`).
- **프로세스 크래시** — 재시작 시 `reconcileStaleRunning`이 `paused(unknown-after-crash)`로 정리, ExecutionJournal로 변경-후-크래시 여부 판단.
- **request_incompatible (Plan 130 §12 C-02, v8.3.9)** — 서버가 forced `tool_choice`를 thinking mode에서 400으로 거부(adapter 1회 downgrade도 실패)하면 `provider_error` + `diagnostic.failureKind==="request_incompatible"`가 상위로 전달된다. `step()`은 이를 합성 `empty_response`로 덮지 않고(성공 종료일 때만 합성) `retry-later`로 pause하며, pauseMessage로 모델/프로바이더 변경 또는 서버 thinking off를 안내한다 — 같은 request를 즉시 반복하지 않는다. 또한 forced tool-choice 추론이 `runPurpose="plan-phase"`/`"plan-decomposition"`에서 prompt로 켜지지 않아(C-03) 애초에 이 400을 덜 유발한다. LLM 분해 실패 시 평가/감사 objective는 read-first inspect→verify→judge→report 정적 fallback을 쓴다(C-05).

## 비종결 record 누적 (Plan 131 F-11, v8.4.1)

`PlanStore.create()`는 직전 record를 닫지 않고, `active()`는 세션의 첫 비종결 record 하나만 돌려준다(`save()`가 `unshift`하므로 = 가장 최근 것). 그래서 그 이전의 비종결 plan은 **여전히 시작 시 reconcile 대상이면서 어디에도 보이지 않는** 상태로 남는다(store는 50건에서 잘리므로 무한 증가는 아니다).

Plan 131 §17.3이 허용하는 처방은 두 가지뿐이며, 자동 supersede는 계속 금지다(TRAP-8 — 사용자가 닫으라고 한 적 없는 작업을 조용히 닫게 되고, 방치된 잔재와 재개하려던 계획을 구분할 방법이 없다).

- `/plan-execute list` — 세션의 record를 나열하고 도달 가능한(active) 것을 `*`로 표시, 비종결이 2건 이상이면 경고와 정리 방법을 덧붙인다. 이 서브커맨드는 원래 `knownCommand`에 없어 **plan 생성 분기로 빠져 objective가 `"list"`인 계획을 만들어 실행**했다(같은 파일의 feature gate와 legacy gate는 이미 read-only 취급 중이었다).
- `/plan-execute clear [planId]` — 인자 없으면 기존 동작(active를 완료 처리) 그대로, id를 주면 그 record만 닫는다. 조회·정리 모두 **세션 범위**다(Plan 118 F-03: id는 세션 간에 충돌하므로 범위를 넘으면 남의 record를 닫게 된다). 상태값은 `completed`를 재사용한다 — 새 status 값은 구버전 reader가 해석할 수 없는 스키마 변경(§19)이라, 이유는 event log에 남긴다.
- `/status` — 세션의 비종결 plan/goal이 2건 이상일 때만 개수를 알린다. 두 `list()` 호출은 corrupt store에서 의도적으로 throw하므로 catch한다: `/status`는 record 파일이 깨져도 원래 답하던 것은 계속 답해야 한다.

# Plan 131 자동 구동 보정 / v8.4.0

이 문서는 Plan 131 통합 remediation이 실제 소스에 반영된 상태를 기록한다.

## Plan/Goal

- `PlanStore.reconcileStaleRunning`와 `GoalStore.reconcileStaleRunning`는 terminal(`completed`/`failed`) 레코드의 고아 `ExecutionJournal`만 정리하고 결과 상태는 보존한다.
- `PlanOrchestrator`의 review approval은 `approveReview`와 `preferredPhaseId`가 모두 맞는 phase에만 적용된다.
- `PlanRecord.stepBudget`(기본 `DEFAULT_PLAN_STEP_BUDGET`=100, `PlanStore.ts`가 단일 출처이고 `PlanOrchestrator.MAX_PLAN_STEPS`가 이를 재-export)는 `stepCount`와 별개인 단조 증가 한도다. 확장은 `extendBudgetsForExplicitResume()`(2026-10-17 에 `extendStepBudgetForExplicitResume` 에서 이름을 바꿨다 — 같은 자리에서 다 쓴 계획 토큰 예산을 `max(budget, used) + plan.planTokenBudget` 으로 늘린다(설정이 0 = 무제한이면 기본 262144 만큼, 예산이 0 인 계획은 건드리지 않는다 — `03-plan-goal.md` 의 "토큰 예산 0 = 무제한"). 또한 끝나지 않은 단계의 반복 예산 연장 횟수 `budgetExtensions` 를 지운다)에서만 일어나며 호출부는 `/plan-execute approve`, `/plan-execute resume`, `/plan-execute retry-phase`, `/workflow resume`의 linked-plan 재진입이다. `runPlanLoop`은 autopilot execution stage와 objective 경로의 자동 드라이버이기도 하므로 여기서 확장하지 않는다(자동 상한이 스스로 자라는 것을 막음). `stepCount`/`updateRevision`은 어떤 경로에서도 초기화되지 않는다.
- Autopilot ralph goal은 사용자 goal 설정의 **안전 캡**(`maxConsecutiveFailures`, `maxVerifierFailures`, `maxAutoContinues`, `maxVerifierOutputBytes`, `tokenBudget`)을 스냅샷한다. 이 값들이 `undefined`면 `GoalRuntime`의 `maxX !== undefined &&` 가드가 영구히 false가 되어 캡이 무력화되기 때문이다. 반면 **정책** 두 개는 의도적으로 상속하지 않는다 — `requireVerifierForComplete=false`(verifier 없을 때 iteration 0에서 멈추는 dead-end 방지), `requireUserReviewOnNoVerifier=false`(무인 파이프라인이 사람 리뷰 게이트에 멈추는 것 방지), 그리고 `autoCompleteWithoutVerifier=true`.
- ralph 판정은 3분류다: 사용자 중단(`paused` workflow), **inconclusive**, 실패. inconclusive는 goal이 `paused`이거나 `lastStopReason === "max_iterations"`인 경우를 포함한다 — ralph의 `maxIterations`는 `min(설정, 3)`이라 소진은 "검증이 결론에 못 이름"이지 제품 실패가 아니다. inconclusive는 stage를 `skipped`로 두고 fingerprint를 남기지 않아 `repeatedAutopilotFailureMessage`의 재시작 차단을 유발하지 않는다.
- `preflightModelAvailable`은 읽기 전용이다. 단일 모델 서버에서 프로필이 낡았으면 `{ fallbackModel, target }`을 반환하고, `autopilotHandler`가 `settingsWithPreflightModel()`로 **파이프라인 전용 settings 복제본**에만 주입한다. 공유 `settings`/`profile` 객체는 변경되지 않으므로 대체가 이후 일반 채팅 턴으로 새지 않는다.
- workflow resume 계열(ralph goal 재진입, ultrawork multi-edit, ralph 재활성화)은 `finalizeWorkflowAfterThrow()`로 감싼다. throw 시 레코드가 `active`로 남는 좀비를 막고, 사용자 abort는 `failed`가 아니라 재개 가능한 `paused`로 기록한다. autopilot 파이프라인 자체의 catch도 같은 abort 분기를 갖는다.

## Multi-agent / cancellation

- `MultiAgentLaunchGuard.evaluateMultiAgentLaunchGuard`는 순수 projected-count 계산이며 cap 상수(`DEFAULT_MAX_MULTI_AGENT_LAUNCHES`)의 단일 출처다. `extraTools.ts`는 자체 상수를 두지 않는다.
- projection은 `MultiEditOrchestrator.getOrCreate()`의 실제 동작을 반영한다: getOrCreate는 objective와 무관하게 세션의 **활성 plan이 있으면 재사용**하므로, 재사용 launch는 plan 레코드를 늘리지 않고 `launchCount`만 올린다. 따라서 재사용 시 same-objective/recent-plan 집계에 +1을 하지 않는다(하면 두 캡이 한 launch 일찍 발화한다).
- `extraTools.ts`는 `ParallelAgentTaskStore.add()` 및 `MultiEditOrchestrator.recordLaunch()` **전에** guard를 실행하며, 이 위치가 유일한 guard다(구 post-mutation guard는 제거됨 — 같은 캡의 구현이 둘이면 임계가 갈린다). 차단 반환에는 `tasks` 필드가 **없다**(`tasks: []`는 "0개를 실행했다"로 읽히므로). durable store/worker spawn/git bootstrap을 변경하지 않는다.
- `SidebarChatProvider.runChatInput`는 활성 drive 중 `/cancel`, `/cancelomc`, `/stopomc`를 queue에 넣지 않고 즉시 abort하고 pending waiter를 해제한다.

## CLI / provider

- `CliArgs.parseCliArgs`는 enum, finite/range, missing value, unknown option을 검증하고 `--` terminator를 지원한다. `main`은 인자 오류를 exit code 2로 보고하며 help는 `multi-edit`를 포함한다.
- `SmartRoutingProvider`는 descriptor capability key(`capabilityKeyOf` = `providerConfigDigest|engine|effectiveModel`)가 같은 후보를 `request_incompatible` 이후 건너뛴다. `effectiveModel`이 키에 포함되는 이유는 digest가 프로필의 **설정된** model로 계산돼 요청이 model을 override하면 같은 digest가 다른 request shape가 될 수 있기 때문이다. 서로 다른 capability에 대해서만 한 번 failover하고, descriptor 없는 후보/두 번째 rejection/abort/timeout/이미 yield한 stream은 terminal이다.
- failover 후보 탐색은 **아직 시도하지 않은 뒤쪽 후보만** 본다(`ordered.slice(position + 1)`). 앞쪽 후보까지 세면 도달 불가능한 capability를 근거로 typed `request_incompatible`를 삼켜 generic "exhausted candidates"로 끝나고, Plan 130 C-02의 retry-later 처분을 잃는다. 같은 이유로 `failoverCount`는 도달 가능한 후보가 확정된 뒤에만 증가한다. ordered 목록은 요청 시작 시 한 번 고정한다(실패마다 캐시가 무효화되므로 루프 중 재조회하면 다른 배열을 볼 수 있음).

관련 테스트: `test/cli-args.test.ts`, `test/plan131-smart-router.test.ts`, `test/plan131-runtime.test.ts`(terminal journal, magic keyword 범위, ralph 판정, approveReview 범위), `test/extensions.test.ts`의 hermetic multi-agent guard 케이스.

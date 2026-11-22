# Autopilot 루프 로직 (/autopilot)

## 개요

Autopilot은 하나의 목표(objective)를 받아 계획 수립 → 실행 → 검증 → 리포트까지 사람 개입 없이
끝까지 밀어붙이는 최상위 자율 파이프라인이다. 자체 실행 엔진을 새로 갖는 것이 아니라, 이미 존재하는
하위 루프(plan-execute, goal, verifier)를 순서대로 오케스트레이션하고 그 전체 진행 상태를
`WorkflowStore`에 stage 단위로 영속화한다. 존재 이유는 "한 번의 명령으로 decompose+execute+verify를
묶고, 중간에 죽어도 재개 가능한 단일 추적 단위(workflow record)를 남기는 것"이다.

정의 위치: 핸들러 `autopilotHandler` — `src/ui/slashCommands/SlashCommandRegistry.ts:2240`.
6개 stage 상수: `AUTOPILOT_STAGES = ["intake", "ralplan", "execution", "ralph", "ultraqa", "report"]`
(`SlashCommandRegistry.ts:1877`).

## 진입점

`/autopilot`은 두 가지 형태로 진입하며 둘 다 같은 핸들러로 수렴한다.

1. 슬래시 명령: `registry.register({ name: "autopilot", ..., handler: autopilotHandler })`
   (`SlashCommandRegistry.ts:469-476`). VSIX/CLI 양쪽에서 사용 가능(`availability.vsix/cli: true`).
2. 매직 키워드(콜론형): `autopilot: <objective>`. `MAGIC_KEYWORDS`에
   `{ id: "autopilot", spawn: true, match: colonKeyword("autopilot", ...) }`로 등록
   (`SlashCommandRegistry.ts:168`). `parseMagicKeyword()`(`:208`)가 콜론형을
   `{ name: "autopilot", args: o }`로 변환해 같은 명령으로 라우팅한다.
   - `spawn: true`는 재귀 자기실행 방지 대상이라는 뜻이다. worker/sub-agent 컨텍스트
     (`CONNECT_CODE_AGENT_DEPTH > 0`)에서는 spawn 키워드가 무시된다(`:211-214`).
   - `/omc autopilot ...` 네임스페이스로도 진입 가능(`OMC_NAMESPACE`, `SlashCommandRegistry.ts:557`).

핸들러 진입 후 첫 분기(`SlashCommandRegistry.ts:2248`): 첫 토큰이
`AUTOPILOT_SUBCOMMANDS = {status, advance, skip, fail, report}`(`:1878`)에 없으면 "objective 경로"로
간주해 파이프라인 전체를 부트스트랩·구동한다. 서브커맨드면 이미 존재하는 workflow record를 찾아 stage
상태 기계만 수동으로 조작한다(`:2567` 이하).

### objective 경로 부트스트랩 전 프리플라이트 (`:2250-2283`)

- `readOnly` 모드: workflow state를 만들지 않기 위해 그냥 `planHandler`로 위임하고 끝(`:2250-2253`).
- `preflightModelAvailable(context)`(`:2035`): 설정된 모델이 서버 모델 목록에 없으면 즉시 에러로 종료.
  10초 타임아웃(`PREFLIGHT_MODEL_LIST_TIMEOUT_MS`)이며 불확실하면 fail-open(통과). 후보 모델이 정확히
  1개면 그걸로 대체하고 경고만 emit.
- `repeatedAutopilotFailureMessage(store, sessionId, trimmed)`(`:2143`): 같은 objective가 동일 원인
  fingerprint로 2회 이상 연속 실패했으면 재시작을 거부하고 안내 문구만 반환(무한 재시도 방지).
- `store.startExclusive(session.id, "autopilot", trimmed, { stageNames: AUTOPILOT_STAGES })`(`:2265`):
  objective 인지형 배타 시작.
  - `outcome === "busy"`: 같은 세션에 **다른** objective의 autopilot이 이미 라이브(활성 또는 일시정지) → 거부. paused도 라이브로 취급하므로, 해제는 `/cancel`(`cancelActive`가 active+paused를 모두 `cancelled` 종료)로 한다.
    안내 문구는 세 갈래(`/workflow list` · `/cancel` · `/workflow resume <id>`)를 글로 적고 `actions` 버튼으로도 낸다(VS Code 웹뷰와 VS2022 웹뷰가 그린다 — VS2022 는 `src/cli/webviewRenderer.ts` 의 `slash()` 가 `kind: "text"` 결과의 `actions` 를 웹뷰로 넘겨서 그려진다. 데스크톱 앱은 `/autopilot` 을 모델에게 보내 이 안내가 나오지 않는다).
    [기존 작업 이어서](`workflow.resumeDrive`)는 막는 드라이브가 **지금 돌고 있지 않을 때만**(`autopilotDriveMayBeLive` 거짓) 맨 앞에
    붙는다 — 돌고 있으면 버튼 없이 그 이유를 글로 말한다(종합 QA 2026-10-17, 사용자 요청). readOnly 는 objective 경로가 plan 으로
    빠지므로 이 안내에 오지 않는다.
  - `outcome === "reused"`: **같은** objective가 이미 실행/일시정지 중 → 재실행하지 않고 안내만 반환(멱등).
  - `outcome === "created"`: 새 record 생성 → 아래 stage 파이프라인 진입.

## Stage 흐름

전체 순서: `intake → ralplan → execution → ralph → ultraqa → report`.
stage 상태 전이는 로컬 헬퍼 `setStage(name, status)`(`:2285-2294`)로 기록하며, 시작 시 `startedAt`,
종료(pending/running/paused 이외) 시 `completedAt`를 찍는다. 전체 stage 파이프라인은 하나의
`try/catch`로 감싸여 있어(`:2325`, `:2549`) 예상치 못한 throw가 나면 실행 중이던 stage와 workflow를
`failed`로 마킹한다("zombie-workflow" 방지).

파이프라인 실행 컨텍스트(`pipelineContext`, `:2318-2322`)의 핵심:
- `emit: workflowProgressEmitter(wf, store, context.emit, undefined, onPlanCreated)`(`:2183`) —
  긴 단일 await 동안 plan/goal/status/permission 진행을 workflow record의
  `meta.currentDetail`/`meta.heartbeatAt`로 미러링(스로틀 저장)해서 카드가 멈춘 것처럼 보이지 않게 한다.
- `autonomous: true` — 해명(clarification) 게이트가 응답자 없는 질문을 기다리지 않도록 무인 실행 표시.

### Stage 1: intake

- 담당: `autopilotHandler` 내부(`SlashCommandRegistry.ts:2326`, `:2333`).
- 하는 일: 즉시 `setStage("intake", "completed")` 후 `store.appendEvidence(wf, "intake", "Objective: ...")`로
  목표를 evidence 원장에 기록. 별도 서브시스템 호출 없음(경량 부트스트랩 단계).
- 다음 조건: 무조건 ralplan 판정으로 진행.
- 실패 시: 없음(즉시 완료).

### Stage 2: ralplan (pre-plan 윈도우)

- 담당: `autopilotHandler`(`:2327-2332`, `:2304-2313`) + `onPlanCreated` 콜백.
- 하는 일: **여기서는 consensus 플래닝을 돌리지 않는다.** ralplan은 `planHandler`의 실행 전 윈도우
  (ambiguity gate 라운드 + `plan_decompose` LLM 턴)를 나타내는 stage로 재정의됐다.
  - `willAttemptDecompose = !isDocumentationObjective(trimmed) && settings.plan.llmDecomposition && !!secrets`
    (`:2327`). 이 조건이 참이면 `setStage("ralplan", "running")`, 거짓이면 `"skipped"` 후 곧바로
    execution을 running으로 올린다(`:2328`, `:2332`).
  - `onPlanCreated`(`:2305-2313`): `workflowProgressEmitter`가 `plan` 이벤트의 `status === "created"`를
    받으면 호출되어, ralplan을 `completed`로, execution을 `running`으로 정확한 시점에 전환한다.
- 다음 조건: decompose 턴이 plan을 만들어내는 순간(`onPlanCreated`) 또는 execution 판정 시점의 안전망
  (`:2368`)에서 해소.
- 실패 시: decompose 경로인데 plan이 끝내 생성되지 않으면 execution 판정과 동일한 결과로 마무리
  (paused/completed/failed, `:2368`).

### Stage 3: execution (plan decompose + run)

- 담당 호출: `planHandler(args, pipelineContext)`(`SlashCommandRegistry.ts:2336`).
  `planHandler`(`:4123`)는 내부적으로 `runPlanLoop`(`:4524`)을 통해 `PlanOrchestrator`
  (`src/engine/runtime/PlanOrchestrator.js`, `runPlanLoop` 4558행에서 인스턴스화)를 구동한다.
  - **plan-execute 루프의 상세 흐름은 `explan/loops/plan-execute.md` 참고.** 여기서는 autopilot이
    그 결과를 어떻게 판정하는지에만 집중한다.
- 결과 판정(`:2342-2369`):
  - `ranPlanId = planIdFromHandlerResult(planResult)`(`:3940`)로 방금 실행된 **바로 그** plan을 특정하고,
    `context.planStore.list()`에서 해당 record를 찾는다(오래된 완료 plan 오판 방지, Plan 65 RC-2).
  - `wf.links = { planId, phaseId }`로 workflow와 실제 구동한 plan을 durable 링크(`:2349-2352`).
  - `classifyAutopilotExecution(latestPlan)`(`:2111`)로 `"completed" | "paused" | "failed"` 판정.
    `paused`가 곧 재개 가능 상태이며, `PlanOrchestrator`가 진짜 종료(invalid graph, MAX_PLAN_STEPS,
    연속 pause 캡 초과)에만 `failed`를 쓴다는 계약에 기댄다. 단 `consecutivePhasePauses`가 캡 이상이면
    여기서도 `failed`로 강등(`:2121-2122`).
  - `setStage("execution", paused ? "paused" : ok ? "completed" : "failed")`(`:2369`).
- 다음 조건: `executionOk`(=completed)일 때만 ralph로 진행.
- 실패/일시정지 시(핸들러가 여기서 조기 return):
  - `executionPaused`(`:2372-2401`): `wf.status = "paused"`. 세부 3분기 —
    (a) `pendingReviewApproval` phase가 있으면 리뷰 승인 대기(`/plan-execute approve <phaseId>` 안내),
    (b) `planWasStoppedByUser`(`:2092`)면 사용자 중단, (c) 그 외 재개 가능 pause →
    `/workflow resume <wf.id>` 안내.
  - `!executionOk`(`:2403-2426`): `wf.status = "failed"`, `autopilotFailureFingerprint("execution", ...)`
    (`:2079`) 기록, `workflow-complete` 알림 dispatch. git 미초기화 워크스페이스면
    `autopilotFailureSuggestsGitInit`(`:2132`)로 `git init` 힌트, narration-without-tools면 tool-calling
    모델 사용 힌트를 덧붙인다.

### Stage 4: ralph (검증 goal — bounded, optional)

- 담당 호출: `runGoalLoop(ralphGoal, pipelineContext)`(`SlashCommandRegistry.ts:2448`).
  `runGoalLoop`(`:4043`)은 `GoalRuntime`(`src/engine/runtime/GoalRuntime.js`, 4075행 인스턴스화)을
  `maxIterations+1` 하드바운드로 반복 구동한다.
  - **ralph는 별도의 Ralph 오케스트레이터가 아니라 goal 루프를 재사용한다.** goal/ralph 루프의 상세
    흐름은 `explan/loops/goal.md` 참고.
- 하는 일(`:2433-2487`): `setStage("ralph", "running")` 후, `settings.goal.enabled && secrets`일 때만
  `context.goalStore.create(session.id, profileId, "verify completion: <objective>", min(maxIterations,3),
  { autoCompleteWithoutVerifier: true, verifierCommand, verifierTimeoutMs })`로 검증용 goal을 만들고
  `wf.links.goalId`로 링크(`:2446`). `runGoalLoop` 결과의 `goal.status === "completed"`면 통과.
- 다음 조건: `ralphOk`면 ultraqa로 진행. `goal.enabled=false` 또는 secrets 없음이면
  `setStage("ralph", "skipped")`(`:2484-2487`)로 건너뛰고 진행.
- 실패 시:
  - `goalWasStoppedByUser`(`:2136`)면 `wf.status="paused"` 후 `/workflow resume` 안내(`:2454-2465`).
  - 그 외 실패면 `wf.status="failed"`, fingerprint `ralph:<status>:<msg>` 기록, 알림 dispatch, 조기
    return(`:2466-2475`).
  - stage가 설정돼 있었는데 런타임 throw면 catch에서 `setStage("ralph","failed")` +
    `verificationErrors.push(...)` (skip과 구분; 성공 리포트 방지, `:2476-2483`).

### Stage 5: ultraqa (품질 verifier, optional)

- 담당 호출: `runVerifier(verifierCmd, workspaceRoot, timeout, maxOutputBytes)`(`SlashCommandRegistry.ts:2495`).
  `runVerifier`는 `src/engine/runtime/GoalRuntime.js`에서 import(`SlashCommandRegistry.ts:50`).
  - **여기서는 별도 QA 서브시스템이 아니라 단일 shell verifier 명령을 실행**한다. `/ultraqa` 슬래시 명령의
    사이클 루프와는 다른, 1회성 verifier 호출임에 유의. (`/ultraqa` 루프는 `explan/loops/ultrawork.md`
    또는 해당 loop 문서 참고.)
- 하는 일(`:2490-2521`): `setStage("ultraqa", "running")` 후 `settings.goal.verifierCommand`가 있을
  때만 실행. `verifierResult.ok`면 통과, evidence에 통과/실패 출력을 기록.
- 다음 조건: `qaOk`면 report로 진행. `verifierCommand` 미설정이면 `setStage("ultraqa","skipped")`
  (`:2518-2521`).
- 실패 시: verifier가 fail을 반환하면 `wf.status="failed"`, fingerprint `ultraqa:failed:<out>` 기록,
  알림 dispatch, 조기 return(`:2499-2509`). 런타임 throw는 ralph와 동일하게
  `setStage("ultraqa","failed")` + `verificationErrors.push`(skip과 구분, `:2510-2517`).

### Stage 6: report

- 담당: `autopilotHandler`(`SlashCommandRegistry.ts:2523-2548`).
- 하는 일: `setStage("report", "running")`. 먼저 `verificationErrors.length > 0`이면(ralph/ultraqa 중
  하나라도 런타임 오류로 실패했으면) report를 `failed`로, workflow를 `failed`로 마킹하고
  fingerprint `verify-runtime-error:...` 기록 후 조기 return(`:2529-2541`) — 검증이 통과한 것처럼
  "completed"로 보고하지 않기 위한 방어. 문제 없으면 `readEvidence`로 전체 evidence 수를 세어
  `report` evidence를 남기고 `setStage("report","completed")`, `wf.status = "completed"`,
  `workflow-complete` 알림 dispatch 후 최종 요약 텍스트 반환(`:2542-2548`).
- 다음 조건: 없음(파이프라인 종료).
- 실패 시: 위 verificationErrors 방어 분기.

## 상태 영속화

- 저장소: `WorkflowStore`(`src/engine/runtime/WorkflowStore.ts`). record는 세션별 JSON 파일
  `.connect-code/omc/workflows/<sessionId>.json`(`:85-87`)에 최근 50건까지 저장(`:182`). evidence 원장은
  append-only JSONL `logs/evidence/<workflowId>.jsonl`(`:92-94`).
- `WorkflowRecord`(`WorkflowStore.ts:47-62`) 주요 필드:
  - `kind`: `"autopilot"`. `status`: `active|paused|completed|failed|cancelled`.
  - `stages: WorkflowStage[]`: 각 `{ name, status, startedAt?, completedAt? }`
    (`status`: `pending|running|paused|completed|skipped|failed`).
  - `links: WorkflowLinks`(`:37-45`): `planId`(execution이 구동한 plan), `goalId`(ralph 검증 goal),
    `phaseId` 등 — resume이 같은 실행 객체로 재진입하기 위한 durable 링크.
  - `meta`: `errorMessage`, `autopilotFailureFingerprint`, `currentDetail`/`heartbeatAt`(진행 미러링),
    `objectiveDigest`, `supersededByResume`/`attempt`(재시작 체인), `stale`(좀비 정리 표시) 등 자유 형식.
- 배타 시작: `startExclusive`(`:196-247`)가 세션 파일 락 안에서 read→decide→write를 원자적으로 수행,
  같은 kind의 활성/일시정지 workflow가 있으면 objective digest 비교로 reused/busy를 판정(경쟁 시작으로 두
  drive가 동시에 생성되는 것 방지). objective 정규화 digest는 `objectiveDigest`(`:11-13`).
- 좀비 정리: 프로세스는 단일 프로세스 내 동기 구동이므로, 새 프로세스가 세션을 로드했을 때 아직 `active`인
  record는 죽은 프로세스의 잔재다. `reconcileStaleActive`(`:126-149`) / `reconcileAllStale`(`:153-168`)가
  **시작 시에만** 그런 record를 `failed`(+`meta.stale`)로 마킹해 `/workflow resume` 가능 상태로 만든다.

### resume / restart (재개 시 어느 stage부터)

`/workflow resume|restart <id>` → `workflowManagementHandler`(`SlashCommandRegistry.ts:1885`).

- **살아 있는가(종합 QA 2026-10-17)**: autopilot 은 레코드의 `active` 가 아니라 "지금 돌고 있는가" 로 가른다.
  모듈 수준 집합 `liveAutopilotDrives` 에 이 프로세스가 지금 몰고 있는 드라이브 id 가 있다 — 처음 시작 경로(`autopilotHandler`
  의 stage 파이프라인 try/finally)와 아래 연결 plan 재개 구간(`withLiveAutopilotDrive`)이 올리고 내린다. 시작 경로는
  `meta.drivePid` 에 자기 pid 를 남기고, `autopilotDriveMayBeLive(wf)` 는 집합에 있거나, `active` 이면서 그 pid 가 이 프로세스가
  아닌 살아 있는 프로세스(`process.kill(pid, 0)`, `EPERM` · 판별 실패도 살아 있음)면 참이다.
  - 살아 있으면 `already running — no action taken`(paused 라도 연결 plan 을 몰고 있으면 두 번째 드라이브를 만들지 않는다).
  - 살아 있지 않은 `active` autopilot 은 비정상으로 끝난 드라이브의 기록으로 보고 `paused`(running stage 도 paused)로 바로잡은 뒤
    (`meta.stale=true`, `meta.reconciledBy="workflow-resume"`, 증거 `resume-stale-active`) 아래 재개 경로로 보낸다. 같은 실행 중에
    남은 좀비는 시작 시 회수가 치우지 않으므로 이것이 그 레코드의 유일한 해제 경로다(`/cancel` 외).
  - ralph · ultrawork · ultraqa 등 다른 종류는 집합에 등록하지 않으며, `active` 면 지금처럼 `already active — no action taken`.

- **RESUME(같은 실행 재진입)**: autopilot이고 `links.planId`가 있으며 그 plan이 아직 `completed`가
  아니면, 새 파이프라인을 만들지 않고 **연결된 plan을 그대로 재구동**한다(`:1909-1950`).
  `planAutoResumeGate`(`:1197`)로 리뷰/모호성 게이트를 먼저 존중하고, 실패/멈춘 phase를 `pending`으로
  되살린 뒤 `runPlanLoop(linkedPlan, context)` 호출. 단, 이때 workflow를 `active`로 되돌리지는 않는다
  (이 핸들러 return 후 나머지 검증 stage를 구동할 주체가 없어 zombie가 되므로). plan이 완료되면
  "`/workflow restart`로 검증(ralph/ultraqa)만 다시 돌리라"고 안내(`:1945-1948`).
- **RESTART(신규 실행)** 또는 resume이지만 재개 가능한 linked plan이 없을 때: 기존 record를
  `cancelled`(+`supersededByResume`, `attempt+1`, `previousPlanId`) 처리해 활성 오염을 막고, 부모 id/
  attempt 체인을 보존한 채 `autopilotHandler(wf.objective, context)`로 **fresh 실행**을 재디스패치
  (`:1988-2000`) — 즉 intake부터 다시 시작.

## 관련 파일 참조

- 실행(execution) stage가 구동하는 plan-execute 루프의 상세: `explan/loops/plan-execute.md`
  (`planHandler`/`runPlanLoop`/`PlanOrchestrator.step()`).
- ralph stage가 재사용하는 goal 루프의 상세: `explan/loops/goal.md`
  (`runGoalLoop`/`GoalRuntime.iterate()`).
- 엔진 런타임 API 상세: `explan/06-engine-runtime/*.md`
  (`PlanOrchestrator`, `GoalRuntime`, `PlanStore`, `GoalStore`, `WorkflowStore`).
- 슬래시 명령 등록·디스패치: `explan/13-ui-core.md`(또는 slashCommands 문서),
  `src/ui/slashCommands/SlashCommandRegistry.ts`.
- `WorkflowStore` 자체 API: `src/engine/runtime/WorkflowStore.ts`.

## 실패/중단 시나리오 (사용자 개입 지점)

1. **프리플라이트 차단**: 모델이 서버에 없으면 시작 전 에러(`preflightModelAvailable`), 같은 objective가
   동일 원인으로 2회 이상 연속 실패면 재시작 거부(`repeatedAutopilotFailureMessage`). → 블로커를 먼저
   해결해야 함.
2. **배타 시작 거부**: 다른 objective의 autopilot이 라이브(활성 또는 일시정지)면 `busy`. → 끝내거나 `/cancel`(active+paused를 모두 `cancelled` 종료) 후 재시도,
   또는 그 드라이브가 지금 돌고 있지 않으면 [기존 작업 이어서](`/workflow resume <id>`)로 기존 작업을 마저 끝낸다.
3. **execution paused**: 리뷰 승인 대기(`/plan-execute approve <phaseId>`), 사용자 중단, 또는 재개 가능
   pause(`/workflow resume <id>`). workflow는 `paused`로 남는다.
4. **execution/ralph/ultraqa failed**: workflow `failed`, fingerprint 기록 + 알림. `/workflow resume`으로
   재시도(execution은 linked plan 재진입, 그 외는 fresh restart 성격).
5. **검증 런타임 오류(verificationErrors)**: ralph/ultraqa가 skip이 아니라 실제 throw로 실패하면 report
   단계에서 파이프라인을 `failed`로 확정(성공 오보 방지). → `/workflow resume` 재시도.
6. **예상치 못한 throw**: try/catch 가드가 실행 중 stage와 workflow를 `failed`로 마킹, `pipeline-error`
   evidence + 알림(zombie 방지).
7. **프로세스 중단(크래시/재로드)**: 재시작 시 `reconcileStaleActive`가 활성 좀비를 `failed`(+`stale`)로
   정리 → `/workflow resume`으로 이어감.

수동 stage 조작(서브커맨드 경로, `:2567-2609`): `/autopilot status|report`(읽기),
`/autopilot advance|skip|fail [note]`는 현재 running/pending stage를 닫고 다음 pending stage를 열거나
파이프라인을 완료/실패시킨다. `readOnly` 모드에서는 status/report만 허용(`:2569-2571`).

## Plan 130 §12 — thinking-mode forced tool_choice 재발 장애 대응 (v8.3.9)

감사된 autopilot 로그의 반복 실패(OpenAI-compatible thinking 서버가 forced `tool_choice`를 400으로 거부 →
`provider_error`가 `empty_response`로 덮여 phase가 5회 반복·실제 tool call 0건)를 근본 대응했다.
plan-execute와 공유하는 `PlanOrchestrator`/`ConversationRuntime`/provider 경로에 적용되므로 autopilot도
동일하게 개선된다: (C-03) plan-decomposition/phase run에서 prompt 기반 forced tool-choice 추론 비활성 →
400 발생 자체 감소, (C-01) adapter가 정확 서명 400에 1회 `tool_choice` 생략 재시도로 호환 서버 복구,
(C-02) 실패 시 원인(`request_incompatible`)을 보존하고 `retry-later`로 pause(즉시 반복 금지),
(C-04) Smart Router가 동등 candidate로 증폭하지 않음, (C-05) "구현 상태/배포 가능 여부 평가" objective는 LLM
분해 실패 시에도 read-first inspect→verify→judge→report로 분해돼 source mutation으로 확대되지 않음.

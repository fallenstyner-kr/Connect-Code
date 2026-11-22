# Goal / Ralph 루프 로직 (`/goal`, `/ralph`)

## 개요

`/goal`은 하나의 목표(objective)를 받아 "완료로 검증될 때까지" LLM 작업 턴을 자동으로 반복 실행하는 자율 루프다. 매 iteration마다 `ConversationRuntime`으로 한 번의 작업 턴을 돌리고, 선택적 verifier 명령이나 모델의 진행 신호(`goal_progress`)로 완료/실패/일시정지를 판정한다.

`/ralph`는 별도의 엔진이 아니라 **같은 `goalHandler` + `GoalRuntime`을 재사용하는 얇은 래퍼**다. 다만 (a) goal을 하나 만들어 구동한 뒤 그것을 추적 가능한 `ralph`-kind **워크플로 레코드**로 감싸 `/workflow list|resume`에 노출하고, (b) 그 워크플로를 **`/workflow resume`으로 되살릴 때** `autonomous: true`가 붙어 사용자 확인(모호성) 게이트를 우회한다는 점이 다르다. 즉 "ralph = goal의 지속·추적·무인(unattended) 재개 버전"이다.

> 중요(단서 보정): 흔한 오해와 달리, **직접 입력한 `/ralph <objective>`는 `autonomous: true`를 설정하지 않는다.** `autonomous: true`가 실제로 붙는 경로는 ① `/workflow resume <ralph-id>` 재개와 ② autopilot 파이프라인의 ralph stage 두 곳뿐이다. 그리고 이 플래그는 **모호성 게이트(AmbiguityGate)에만** 작용하고, 실행 루프(`GoalRuntime.iterate`) 자체의 동작은 바꾸지 않는다. 자세한 근거는 아래 "`/goal` vs `/ralph`의 차이" 절 참조.

관련 파일:
- `src/ui/slashCommands/SlashCommandRegistry.ts` — 명령 등록, `goalHandler`/`ralphHandler`, `runGoalLoop`, `applyAmbiguityGate`, 게이트 헬퍼
- `src/engine/runtime/GoalRuntime.ts` — 실제 반복 실행 엔진(`iterate`) + verifier 실행
- `src/engine/runtime/GoalStore.ts` — goal 영속화(`goals.json`)와 스키마/마이그레이션
- `src/engine/runtime/GoalPrompt.ts` — iteration마다 LLM에 주는 프롬프트 구성
- `src/engine/runtime/AmbiguityGate.ts` — 모호성 판정/딥 인터뷰 게이트
- `src/engine/runtime/PendingGate.ts` — 일시정지 goal의 approve/resume 전이 규칙(순수 리듀서)

---

## 진입점

### 슬래시 명령 등록

- `/goal` → `handler: goalHandler` (`SlashCommandRegistry.ts:449-456`)
- `/ralph` → `handler: ralphHandler` (`SlashCommandRegistry.ts:477-484`)

### 매직 키워드(슬래시 없는 `keyword: objective` 형태)

- `{ id: "ralph", spawn: true, match: colonKeyword("ralph", ...) }` (`:167`)
- `{ id: "goal", spawn: true, match: colonKeyword("goal", ...) }` (`:185`)

`colonKeyword`는 `^\s*<keyword>\s*:\s*(\S.*)$` 정규식으로 `ralph: 로그인 버그 고쳐줘` 같은 입력을 잡아 해당 핸들러 args로 넘긴다(`:142-148`). `spawn: true`는 이 명령이 백그라운드 워커로 분리 실행됨을 뜻하며, 워커 컨텍스트 안에서는 재귀적 자기 실행을 막기 위해 비활성화된다(`if (workerContext && spec.spawn) continue;`, `:213`).

### `/goal` 경로 (`goalHandler`, `:1232`)

`goalHandler(args, context)`는 args가 서브커맨드(`status|pause|resume|clear|list|approve|configure`)가 **아니면** 새 목표 생성으로 간주한다(`:1239`).

1. 데드엔드 사전 차단: `goal.requireVerifierForComplete=true`인데 `goal.verifierCommand`가 비어 있으면 생성 자체를 거부한다(영원히 완료 불가, `:1244-1251`).
2. `applyAmbiguityGate(rawObjective, "goal", context)`로 목표 명료성 게이트 통과 시도(`:1253`). 사용자가 확인 프롬프트에서 거절하면 생성 취소(`:1254-1256`).
3. `context.goalStore.create(...)`로 GoalRecord 생성 — 이때 `settings.goal.*`의 정책(verifier, 예산, 반복 상한, 리뷰 플래그 등)을 **스냅샷**해 넣는다(`:1258-1275`).
4. `context.session.currentGoalId` 갱신 후 **즉시 구동**: `runGoalLoop(goal, context)`로 완료까지 반복 실행한다(`:1276-1282`). (과거엔 생성 후 idle 상태로 두고 사용자가 `/goal resume`을 쳐야 했으나 지금은 create-and-run.)

여기서 `/goal`은 `context`를 **그대로** 넘기므로 `context.autonomous`는 설정되지 않는다(=대화형).

### `/ralph` 경로 (`ralphHandler`, `:1387`)

```
async function ralphHandler(args, context) {
  const first = args.trim().split(/\s+/)[0]?.toLowerCase() ?? "";
  if (!args.trim() || [status|pause|resume|clear|list|approve|configure].includes(first))
    return goalHandler(args, context);              // 서브커맨드는 그대로 위임 (:1389-1391)
  const objective = args.trim();
  const result = await goalHandler(objective, context);  // 새 목표: goalHandler 재사용 (:1393)
  ... // 아래에서 goal을 ralph 워크플로 레코드로 감쌈
}
```

- **서브커맨드**(`/ralph status` 등)는 손대지 않고 `goalHandler`로 그대로 흘려보낸다(`:1389-1391`).
- **새 목표**일 때는 `goalHandler(objective, context)`를 호출한다(`:1393`). 이 호출에도 `context.autonomous`는 붙지 않는다 — 즉 실제 goal 구동은 `/goal`과 동일하게 대화형으로 이뤄진다.
- 그 뒤 goal이 실제로 만들어졌을 때만(`goalIdFromHandlerResult`, `:1394-1397`) `WorkflowStore`에 `kind:"ralph"` 레코드를 만들어 `meta.ralphLoop=true`, `links.goalId`, `verify` stage를 채운다(`:1400-1411`). 이 워크플로 레코드가 ralph를 `/workflow list|resume`으로 추적·재개 가능하게 만드는 유일한 추가 요소다.

---

## `/goal` vs `/ralph`의 차이

두 명령은 **동일한 `goalHandler` → `runGoalLoop` → `GoalRuntime.iterate`** 파이프라인을 쓴다. 최초 생성·구동 시점에서 관측 가능한 차이는 딱 하나다:

| 항목 | `/goal <obj>` | `/ralph <obj>` |
|---|---|---|
| goal 생성·구동 | `goalHandler` → `runGoalLoop` | 동일 (`goalHandler` 재사용) |
| `context.autonomous` | 미설정(대화형) | 미설정(대화형) — **동일** |
| WorkflowStore 레코드 | 없음 | `kind:"ralph"`, `meta.ralphLoop`, `links.goalId` 생성 |
| `/workflow list|resume` 추적 | 불가 | 가능 |

즉 **최초 실행 흐름만 보면 `/goal`과 `/ralph`는 사실상 같고**, ralph는 "추적 가능한 워크플로로 감싼다"는 점만 다르다.

### `autonomous: true`는 어디서, 무엇을 바꾸나

`context.autonomous`는 "무인 파이프라인(사용자가 질문에 답할 사람이 없는 상황)"임을 표시하는 플래그다(`:94-97`). goal 경로에서 이 값이 **true로 설정되는 곳은 두 군데뿐**이다:

1. **`/workflow resume <ralph-id>`** — 워크플로 재개 시:
   ```
   if (wf.kind === "ralph") return goalHandler(wf.objective, { ...context, autonomous: true });  (:2014)
   ```
   재개된 ralph 루프는 무인이므로 대화형 명료화 게이트를 건너뛴다(주석 `:2013`). 이 경로는 `wf.objective`(평범한 목표 문자열)를 다시 `goalHandler`에 넣으므로, goalHandler는 이를 **새 goal 생성**으로 처리해 `applyAmbiguityGate`를 다시 거친다 — 하지만 `autonomous:true` 때문에 게이트가 즉시 fail-open된다(아래 참조). (WorkflowStore 레코드는 재활성화되고, GoalRecord는 새로 생성된다.)

2. **autopilot 파이프라인의 ralph stage** — `pipelineContext = { ...context, autonomous: true }`(`:2318-2321`)를 만든 뒤, goal을 `goalStore.create(...)`로 직접 만들고 `runGoalLoop(ralphGoal, pipelineContext)`로 구동한다(`:2437-2448`). 이 경로는 `goalHandler`를 거치지 않고 `runGoalLoop`을 직접 호출한다.

그리고 결정적으로, `context.autonomous`가 실제로 분기하는 지점은 **`applyAmbiguityGate` 하나뿐**이다(`:3981-4041`). `grep`으로 확인한 goal 경로의 `autonomous` 참조:

- `:3992` — `if (context.autonomous && !allowAutonomousInterview(gate, hasHandler)) return { objective, proceed: true };`
  → 자율 모드에서 "자율 인터뷰"가 허용되지 않으면 **게이트를 즉시 통과(fail-open)**시켜, 아무도 답하지 않을 질문 카드가 파이프라인을 (최대 10분 카드 타임아웃 동안) 멈추는 것을 막는다.
- `:4027` — `effectiveMaxRounds(gate, autonomous)`: 게이트가 실제로 돌더라도 자율 모드면 라운드 상한을 `min(maxRounds, autonomousMaxRounds)`로 더 조인다(`AmbiguityGate.ts:57-59`).
- `:4035` — 레거시 `confirmDecomposition` yes/no 폴백은 `!context.autonomous`일 때만 실행된다.

**반면 실행 루프 `runGoalLoop`(`:4043-4121`)과 `GoalRuntime.iterate`는 `context.autonomous`를 전혀 읽지 않는다.** `runGoalLoop` 내부에서 무인 질문 처리를 결정하는 것은 `context.autonomous`가 아니라 `allowAutonomousInterview(settings.ambiguityGate, hasHandler)`이다(`:4054-4056`). 따라서:

> **핵심 결론:** `autonomous: true`는 *반복 실행 방식*을 전혀 바꾸지 않는다. 오직 **목표 생성 직전의 모호성/확인 게이트를 우회(즉시 통과)**시켜, ralph 재개·autopilot 같은 무인 실행이 사용자 응답을 기다리다 멈추지 않게 할 뿐이다. `/goal`과 직접 `/ralph`(둘 다 non-autonomous)는 완전한 대화형 게이트를 거치고, `/workflow resume` ralph와 autopilot ralph stage(autonomous)는 그 게이트를 건너뛴다.

---

## 모호성/확인 게이트

goal 경로에는 성격이 다른 두 게이트가 있다. 하나는 **시작 전**(목표가 명확한가), 다른 하나는 **iteration 후**(일시정지된 goal을 어떻게 닫을까)이다.

### 1) 시작 전 — AmbiguityGate (`applyAmbiguityGate` → `runAmbiguityGate`)

`applyAmbiguityGate(objective, "goal", context)`(`:3981`)가 목표를 분해/실행하기 전에 명료성을 검사한다. 판정 흐름:

- **자율 fast-path**: `context.autonomous && !allowAutonomousInterview(...)`이면 게이트 없이 즉시 통과(`:3992`).
- 게이트가 실제로 도는 조건: `gate.enabled && (scope==="both"||scope==="goal") && context.secrets && !(질문핸들러없음 && skipOnNonInteractive)` (`:3996`).
- 실행 시 `runAmbiguityGate`(`AmbiguityGate.ts:181`)가 최대 `maxRounds`회 반복한다. 라운드마다:
  - LLM 1콜로 `goal/constraints/criteria`(brownfield면 `context`까지) 각 0~1 점수 + 다음 질문을 JSON으로 받는다(`buildScoringPrompt`, `:135-150`).
  - `ambiguity = 1 - 가중합`(greenfield 0.4/0.3/0.3, brownfield 0.35/0.25/0.25/0.15, `:66-75`). `ambiguity <= threshold`면 통과(`below-threshold`, `:228`).
  - 아직 모호하고 `nextQuestion`이 있으면 `questionHandler.askUserQuestion`으로 사용자에게 되묻는다(`:236`). 답이 안 오면 `inferOnTimeout` 설정 시 모델이 스스로 가정 답을 만들어 계속(`:248-256`), 아니면 `unanswered`로 종료.
- **모두 fail-open**: 파싱 실패/abort/무응답/게이트 비활성 등 "판정 불가" 경로는 전부 `proceed`를 반환해 정상 흐름을 막지 않는다(`AmbiguityGate.ts:172-179`, `:222-224`).
- 통과 후에는 확정된 Q&A를 목표 문자열에 `명확화된 요구사항:` 블록(`CLARIFICATION_HEADING`)으로 덧붙인다(`:159-170`). 이후 `GoalPrompt`가 이 블록을 감지하면 "이미 확정된 요구사항이니 재질문/재채점 금지"라는 지시를 프롬프트에 추가한다(`GoalPrompt.ts:11-15`).

브라운필드 여부는 워크스페이스 루트의 `package.json`/`.git`/`pyproject.toml`/`Cargo.toml`/`go.mod` 존재로 판정한다(`:3998-4000`).

### 2) iteration 후 — PendingGate (approve/resume 전이 규칙)

goal이 `paused`로 멈추면, 이를 사용자가 어떻게 닫을 수 있는지는 `GoalRecord.pauseReason`(타입 `GoalPauseReason`, `GoalStore.ts:81-92`)에 따라 결정된다. 규칙은 `PendingGate.ts`의 순수 리듀서 `decideGateTransition(kind, command)` 하나에 모여 있고(plan/goal 공용), goal 쪽은 `goalPauseReasonToGateKind`로 `pauseReason`을 `PendingGateKind`로 매핑한다(`:1170-1178`).

- `/goal approve`: `review`(작업 성공 후 리뷰 대기, `pendingReviewApproval=true`)나 `legacy-ambiguous`만 **추가 iteration 없이 즉시 완료**시킨다. `recoverable`/`budget`/`blocked`/`strict-verifier-missing`은 거부한다(`:1290-1322`, `PendingGate.ts:45-52`).
- `/goal resume`: `goalResumeGate`(`:1219-1230`)가 먼저 검사 — `review`/`legacy-ambiguous`는 resume을 거부(approve를 쓰라고 안내)하고, `recoverable`/`budget`/`blocked`/`unknown-after-crash`는 재실행을 허용한다(`PendingGate.ts:54-72`). 통과하면 상태를 `running`으로 돌리고 `runGoalLoop`을 다시 돈다(`:1370-1372`).
- `/goal configure`: 진행/이력을 보존한 채 현재 `settings.goal.*`를 활성 goal에 재적용한다(`:1329-1352`).

이 게이트는 `/workflow resume <ralph-id>` 경로에서도 동일하게 적용된다 — 링크된 goal에 대해 `goalResumeGate`를 거치기 때문이다(`:1958`).

---

## 실행 루프 (GoalRuntime)

### `runGoalLoop` — 드라이버 (`SlashCommandRegistry.ts:4043-4121`)

`GoalRuntime.iterate`는 **한 번의 iteration만** 돌고 반환하므로, 완료까지 반복하려면 드라이버가 필요하다. `runGoalLoop`이 그 역할을 한다.

- `resolveAutonomousExecutionSettings`로 필요 시 실행 모드를 조정한다(예: 커밋된 소스가 없는 워크스페이스에서 `multi-edit`→`edit` 다운그레이드, `:3959-3972`).
- `context.secrets`가 있으면 `GoalRuntimeFactory`를 만든다 — `createRuntimeEnvironment(..., runPurpose:"goal-iteration", ...)`로 매 iteration마다 새 `ConversationRuntime`+세션을 제공한다(`:4058-4074`). `runPurpose:"goal-iteration"`은 이 런이 오케스트레이션 내부용임을 표시해 Second Brain 훅 등이 건너뛰게 한다.
- `GoalRuntime`을 생성해(`:4075-4082`) `hardBound = maxIterations + 1`회까지 루프를 돈다(`:4086-4088`).
- 매 회 `runtime.iterate(goal, abortSignal, emit)` 호출 후 결과에 따라:
  - `status === "running"` → 계속(`:4093`).
  - `paused` + `pauseKind === "recoverable"` → 상태를 다시 `running`으로 뒤집고 재시도(`:4100-4103`). 이것이 "검증될 때까지 계속"이라는 ralph/goal 계약의 실체다.
  - 그 외(`completed`/`failed`/`user-gate`/`budget` paused) → break(`:4104`).
- 루프 종료 후 goal이 여전히 `running`이면(hardBound 소진/abort) 반드시 `paused`로 강등한다 — 뒤에 구동하는 드라이버가 없는 "좀비 running" goal이 startup 자동 재개로 되살아나는 것을 막기 위함(`:4106-4119`).

### `GoalRuntime.iterate` — 한 iteration (`GoalRuntime.ts:57-403`)

진입 시 순차 가드(모두 iteration 증가 **이전**):
1. `status !== "running"` → 현 상태에 맞는 stopReason 반환(`:58-64`).
2. `iteration >= maxIterations` → `failed`, `max_iterations`(`:65-71`).
3. `maxAutoContinues` 도달 → `paused`, `pauseReason:"budget"`, pauseKind `user-gate`(`:76-83`).
4. `tokenBudget` 소진 → `paused`, `budget`(`:89-96`).
5. `requireVerifierForComplete && !verifierCommand` → LLM 턴 전에 `paused`, `strict-verifier-missing`(완료 불가 데드엔드, `:105-113`).

그 다음 `iteration += 1`, 스테일 리뷰 플래그 클리어, 프롬프트 준비(`:117-121`). no-regression 완료검증 모드면 baseline 캡처(`:122-129`).

**LLM 작업 턴**(`runtimeFactory`가 있을 때, `:136-254`):
- `buildGoalPrompt(goal)`로 프롬프트를 만들어(`GoalPrompt.ts:4-20`) `runtime.run({ prompt, sessionId, abortSignal })`으로 한 턴 실행. 프롬프트는 목표/iteration/status와 함께, 턴 종료 시 `goal_progress` 툴을 1회 호출하라고 지시한다(`decision = continue|blocked|ready_to_verify`).
- 이벤트 콜백에서 `goal_progress` 결정을 포착하고, 그 외 성공한 툴 결과 수(`successfulRuntimeTools`)를 센다. `goal_progress`는 순수 제어신호이므로 작업 증거로 카운트하지 않는다(`:157-166`).
- abort → `paused`, `aborted`(연속실패로 세지 않음, `:200-207`). 비성공 종료 → `consecutiveFailures++`; 상한 도달 시 `failed`, 아니면 `paused`, `recoverable`(`:208-227`). 예외 throw도 유사(`:228-253`).

**진행 신호 처리**(LLM 턴 후, verifier 전, `:256-314`):
- `goal_progress = "continue"` → 상태 `running` 유지, `incomplete`/`in-progress`, pauseKind `recoverable` → 드라이버가 다음 iteration으로 계속(리뷰용 일시정지 없이 진행, `:266-281`).
- `"blocked"` → `paused`, `blocked`, pauseKind `user-gate`(`:282-289`).
- 신호 없음 + 작업은 함 + verifier 없음 → `progress-missing`: 1회차는 재프롬프트(recoverable), 연속 2회차는 사용자 주의 필요(user-gate)(`:300-314`). 완료를 추측하지 않는다.
- 신호 없음 + **도구 결과 0건** + verifier 없음 + `autoCompleteWithoutVerifier` → 연속 `MAX_CONSECUTIVE_NO_TOOL_TURNS`(3)회까지는 recoverable 재시도, 3연속이면 `progress-missing` · user-gate 로 멈추고(사유: "N회 연속으로 도구를 한 번도 쓰지 못하고 글로만 답했습니다 …") 계수를 0 으로 되돌린다(`GoalRecord.consecutiveNoToolTurns`, 2026-11-09 QA R3-005). 연속 실패 계수는 완료된 턴이 0 으로 되돌리므로 쓸 수 없었다 — 수정 전에는 `maxIterations`(999)까지 반복했다.

**Verifier 판정**(`:316-357`):
- `runVerifier(verifierCommand, ...)`(`:441-510`)가 명령을 shell-free 토크나이즈해 실행하고, 종료코드 + 출력의 의미 분석(`evaluateVerifierOutput`, 신뢰도 임계값 `decisionScoreThreshold`)으로 pass/fail을 낸다. 종료코드가 0이고 출력 전체 또는 마지막 줄이 `pass`(boolean)를 가진 JSON 객체면 낱말 분석 대신 그 값을 따른다.
- pass → completion gate 후 `completed`, `final_answer`(`:325-333`).
- fail → `verifierFailures++`/`consecutiveFailures++`; `maxVerifierFailures`/`maxConsecutiveFailures` 도달 시 `failed`, 아니면 `paused`, `recoverable`(다음 iteration이 고치고 재검증, `:335-356`).

**Verifier 미설정 시**(`:359-402`):
- 별도 `completionVerification`(설정된 경우)을 `runCompletionGate`로 검사(`:405-438`).
- `requireVerifierForComplete` → `paused`, `strict-verifier-missing`(`:367-374`).
- `autoCompleteWithoutVerifier && !requireUserReviewOnNoVerifier` → 성공 툴이 하나도 없으면 `paused`(recoverable), 있으면 `completed`(`:377-393`).
- 그 외(기본) → `paused`, `review`, `pendingReviewApproval=true`(=`/goal approve`로 닫을 수 있는 리뷰 체크포인트, `:394-402`).

### 종료 조건 요약

- **완료(`completed`)**: verifier pass, 완료검증 pass, `autoCompleteWithoutVerifier`, 또는 `/goal approve`.
- **실패(`failed`)**: `max_iterations`, `maxConsecutiveFailures`, `maxVerifierFailures` 도달.
- **재개형 일시정지(recoverable — 드라이버가 자동 재시도)**: 비성공 LLM 턴, 캡 이하 verifier/완료검증 실패, `goal_progress=continue`.
- **사용자/예산 대기 일시정지(user-gate·budget — 루프 정지)**: `review`, `blocked`, `progress-missing`(2연속), `strict-verifier-missing`, 토큰/auto-continue 예산 소진, 사용자 abort.

---

## 상태 영속화 및 resume

### GoalStore (`goals.json`)

- 저장 위치: 워크스페이스의 `.connect-code/goals.json` 또는 홈디렉토리 폴백(`GoalStore.ts:243-246`). 최근 50개만 유지(`:125`), 이벤트는 goal당 500개로 캡(`:238-241`).
- `create(...)`는 목표와 함께 `settings.goal.*` 정책(verifier 명령/타임아웃, 토큰 예산, 반복·연속실패·verifier실패 상한, 리뷰/자동완료 플래그)을 **스냅샷**해 GoalRecord에 박아 넣는다(`:167-218`). 생성 이후 설정을 바꿔도 기존 goal엔 반영되지 않으며, `/goal configure`로만 재적용된다.
- `active(sessionId)`는 `running` 또는 `paused` goal을 반환한다(`:136-138`).
- `reconcileStaleRunning()`은 **startup 전용**으로, 프로세스가 죽어 남은 `running` goal(또는 열린 ExecutionJournal)을 `paused` + `unknown-after-crash`로 강등한다(`:147-165`). 뒤에 구동 드라이버가 없는 좀비를 자동 재개가 되살리지 못하게 한다.
- 로드 시 모든 레코드를 `migrateGoalRecord`로 정규화한다 — 스키마 버전이 없는 레거시 paused goal 중 `pauseReason`이 없는 것은 `legacy-ambiguous`로 표시해, 이후 approve가 자동 완료하지 못하게 한다(`:228-236`).

### WorkflowStore (ralph 전용)

`/ralph <objective>`는 goal 위에 `kind:"ralph"` 워크플로 레코드를 얹는다(`:1400-1411`): `meta.ralphLoop=true`(QA v60 이전에 같은 kind를 쓰던 `/prd` 레코드와 구분 — 지금 `/prd`는 `prd` kind이고, 디스크의 옛 PRD만 이 구분에 기댄다), `links.goalId`(구동한 goal), `verify` stage(goal 결과를 미러링). goal이 `paused`면 워크플로는 `active`로 남아 `/workflow resume`으로 재개 가능하고, startup 조정(reconcileStaleActive)이 호스트 사망 시 회수한다(`:1405-1411`).

`/workflow resume <ralph-id>`는 워크플로를 `active`로 되돌리고 마지막 비종료 stage를 `pending`으로 리셋한 뒤, `goalHandler(wf.objective, { ...context, autonomous: true })`로 재구동한다(`:2005-2014`). 앞서 설명했듯 이때 `autonomous:true` 때문에 모호성 게이트를 건너뛴다.

---

## 관련 파일 참조

- 각 함수/클래스의 상세 API(시그니처·파라미터)는 엔진 런타임 문서를 참조: `explan/06-engine-runtime/03-plan-goal.md` (동일 문서화 프로젝트의 companion 문서; 아직 생성 전일 수 있음).
- goal의 verifier/완료검증 재시도·좀비 조정 등 신뢰성 로직: `explan/06-engine-runtime/05-recovery-reliability.md`.
- **autopilot은 ralph를 한 stage로 사용한다.** autopilot 파이프라인(`intake→ralplan→execution→ralph→ultraqa→report`)의 ralph stage가 `autonomous:true`인 `pipelineContext`로 `runGoalLoop`을 직접 호출하는 흐름은 `explan/loops/autopilot.md` 참조.
- plan-execute·ultrawork 등 다른 루프와 공유하는 하위 시스템(AmbiguityGate·PendingGate·ConversationRuntime)은 각 루프 문서에서 중복 설명하지 않고 위 엔진 문서로 링크한다.

---

## 실패/중단 시나리오

- **모호한 목표(대화형)**: `/goal`/직접 `/ralph`에서 AmbiguityGate가 임계값 초과로 판단하면 사용자에게 되묻는다. 무응답 시 `inferOnTimeout`이면 모델이 가정 답으로 진행, 아니면 통과(fail-open)해 목표 원문으로 진행.
- **모호한 목표(무인)**: `/workflow resume` ralph·autopilot ralph stage는 `autonomous:true`로 게이트를 즉시 우회 — 질문 카드로 파이프라인이 멈추지 않는다(자율 인터뷰를 명시적으로 켠 경우에만 라운드 축소하여 진행).
- **verifier 데드엔드**: `requireVerifierForComplete=true` + verifier 명령 없음 → 생성/재개 시점에 거부되거나(`:1244`, `:1358`), 우회해 진입해도 iteration 전에 `strict-verifier-missing`으로 정지(`GoalRuntime.ts:105`). `/goal approve`로 닫을 수 없다.
- **verifier가 계속 실패**: `maxVerifierFailures` 또는 `maxConsecutiveFailures` 도달 시 `failed`. 그 전까지는 recoverable로 자동 재시도.
- **LLM 턴이 작업 없이/비정상 종료**: 비성공 종료·예외는 recoverable(캡 이하)로 재시도되나 연속 상한 도달 시 `failed`. verifier 없이 작업했지만 `goal_progress` 신호가 없으면 `progress-missing`으로 재프롬프트 후 2연속이면 사용자 주의 대기.
- **예산 소진**: 토큰 예산 또는 `maxAutoContinues` 도달 시 `budget`으로 정지 — 자동 재개하지 않으며 예산 상향 또는 수동 resume이 필요.
- **사용자 중단(Stop/`/cancel`)**: abort는 연속실패로 세지 않고 `aborted`로 일시정지. `/cancel`은 세션의 모든 running goal/plan을 `paused`로 만들어 루프를 멈춘다(`:1421-1436`).
- **프로세스 크래시**: 재시작 시 `reconcileStaleRunning`이 좀비 running goal을 `unknown-after-crash`로 강등, 명시적 `/goal resume`으로만 재시도.

## 비종결 record 누적 (Plan 131 F-11, v8.4.1)

plan과 같은 구조다(`explan/loops/plan-execute.md` 참고). `/goal list`는 세션의 비종결 goal이 2건 이상이면 경고 줄을 덧붙이고, `/goal clear <goalId>`는 그 record만 닫는다.

`goalHandler`는 인자 문자열 **전체**를 하나의 커맨드로 본다(`/goal <objective>`가 그렇게 동작한다). 그래서 `clear <id>`를 알려진 서브커맨드 목록에 추가하는 방식은 쓸 수 없고 — 그렇게 하면 목적어 라우팅이 깨진다 — 정확히 `clear <토큰 하나>` 형태만 정규식으로 가로챈다. 나머지 입력은 기존 경로 그대로다.

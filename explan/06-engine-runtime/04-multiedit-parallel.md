# Engine Runtime — Multi-Edit & Parallel Agents

이 문서는 `/multi-edit`와 `/ultrawork` 명령이 사용하는 멀티 에이전트 병렬 실행 인프라 12개 파일의 함수/클래스 API를 다룬다. 이 시스템은 하나의 작업을 여러 독립된 서브에이전트 태스크로 나누고, 각 태스크를 격리된 git worktree(또는 non-git 폴백 디렉터리)에서 in-process로 실행하거나 별도 CLI 서브프로세스(`node cli.js run ...`)로 스폰한 뒤, write-scope 충돌을 계산해 병합 가능한 결과만 안전하게 워킹트리에 합치는 오케스트레이션 계층이다. 크게 (1) multi-edit plan 상태 머신(MultiEditOrchestrator/Store/Prompt), (2) 병렬 태스크 저장소와 백그라운드 큐/워커/CLI 스폰(ParallelAgentCoordinator, BackgroundTaskQueue/Worker, SubagentRunner), (3) 워커 생존 확인과 작업공간 격리(WorkerHeartbeat, WorkerTaskStore, WorktreeManager), (4) 결과 병합(MergeCoordinator) 네 영역으로 나뉜다. 이 문서는 각 파일의 export된 함수/클래스/타입 시그니처와 핵심 내부 로직 정리에 집중하며, plan 분해→위임→재시도→완료 판정으로 이어지는 전체 제어 흐름 자체는 `explan/loops/ultrawork.md`와 `explan/loops/autopilot.md`에서 다룬다.

### `src/engine/runtime/MultiEditOrchestrator.ts`

**역할**: multi-edit(수퍼바이즈드/병렬) 오케스트레이션의 상태 머신. plan 생성, 서브에이전트 태스크 기록, 병합 플랜 계산, 상태 전이(running→merging→verifying→paused→completed/failed)를 관장하는 이 그룹의 핵심 파일이다.

**주요 export**:
- `isMultiEditTaskSuccessful(status: MultiEditTaskStatus): boolean` — "completed" 또는 수퍼바이즈드 "accepted"만 진짜 성공으로 인정하는 단일 진실 소스(Plan 118 F-07). `launchableTasks`/`isAllTasksDone`/`buildMergePlan`이 모두 이 함수를 공유해 "accepted도 completed와 동등"이라는 계약이 세 곳에서 다시 어긋나지 않게 한다.
- `isMultiEditTaskTerminal(status: MultiEditTaskStatus): boolean` — 성공 상태에 `staged`/`cancelled`/`failed`를 더해 "사용자/메인에이전트 개입 없이는 더 안 바뀔" 상태를 판정.
- `sanitizeMultiEditDependencies(tasks: Array<{id: string; dependsOn: string[]}>): string[]` — 태스크 그래프를 영속하기 전에 정규화. self-dependency와 dangling 참조(존재하지 않는 id)를 제거하고, Kahn 알고리즘으로 위상정렬을 시도해 in-degree가 0으로 끝내 떨어지지 않는 노드(사이클의 일부)는 남은 의존성 엣지를 강제로 비운다. 각 태스크 객체의 `dependsOn`을 in-place로 mutate하고, 사람이 읽을 수 있는 조치 로그 문자열 배열을 반환한다.
- `interface MultiEditOrchestratorOptions { settings: MultiEditSettings; store: MultiEditStore; workspaceRoot: string; sessionId: string; emit?: (event: RuntimeEvent) => void }`
- `class MultiEditOrchestrator`
  - `constructor(options: MultiEditOrchestratorOptions)`
  - `getOrCreate(objective: string): Promise<MultiEditPlan>` — 세션에 active plan이 있으면 재사용, 없으면 `store.create(...)`.
  - `recordLaunch(objective, tasks): Promise<MultiEditPlan>` — `multi_agent` 도구가 만든 태스크들을 plan에 병합(이미 있는 id는 스킵), `sanitizeMultiEditDependencies`로 전체 그래프(신규+기존) 정규화, `launchCount` 증가(재사용된 paused plan이어도 카운트해 재-launch 루프 감지에 사용), status를 `running`으로 전이.
  - `recordResults(plan, results: Array<{id: string; status: ParallelAgentTask["status"]}>): Promise<MultiEditPlan>` — 병렬(비수퍼바이즈드) 모드 결과 반영. `completed`→completed, `worktree_ready`→`staged`(Plan 116 F-6/RC-6: 워크트리만 준비되고 실제 워커는 안 돈 경우, 완료로 오인되지 않게 구분), `cancelled`→cancelled, 그 외→failed(+consecutiveFailures 증가). `buildMergePlan` 실행 후 충돌/실패/staged 유무에 따라 paused 또는 completed로 정착.
  - `recordSupervisedResults(plan, results: Array<{id, status:"accepted"|"failed", rounds, report?, reviewNotes?}>): Promise<MultiEditPlan>` — 수퍼바이즈드 모드 결과 반영(리뷰 라운드 수·리포트·리뷰노트 포함). 실패 있으면 paused, 아니면 completed — 단 이 모드는 자동 병합을 하지 않고 "`apply_agent_merge`로 통합하라"는 안내만 남긴다(병렬 모드의 자동 병합과 대비되는 지점).
  - `addTask(plan, task: Omit<MultiEditTask,"id"|"status"|"consecutiveFailures">): Promise<MultiEditTask>` — `requireNonOverlappingScopes` 설정이 켜져 있으면 취소/실패 아닌 기존 태스크와 write-scope 겹침을 검사해 겹치면 throw, `maxAgents` 상한 초과 시 throw.
  - `updateTaskStatus(plan, taskId, status: MultiEditTaskStatus, error?): Promise<void>` — 단일 태스크 상태 갱신. 실패 누적이 `maxConsecutiveAgentFailures`를 넘으면 plan 전체를 paused.
  - `transitionToRunning(plan): Promise<void>` / `transitionToMerging(plan): Promise<void>` / `transitionToVerifying(plan): Promise<void>` — transitionToMerging은 `buildMergePlan`을 실행해 충돌이 있으면 즉시 paused로 강등.
  - `complete(plan, message?): Promise<void>` / `fail(plan, message): Promise<void>` / `pause(plan, reason): Promise<void>` / `resume(plan): Promise<void>` — 터미널/일시정지/재개 헬퍼, 모두 이벤트 로그 append + 저장 + emit.
  - `isAllTasksDone(plan): boolean` — 태스크가 1개 이상이고 전부 `isMultiEditTaskTerminal`일 때만 true.
  - `pendingTasks(plan): MultiEditTask[]` / `launchableTasks(plan): MultiEditTask[]` — launchable은 `dependsOn`이 비었거나 모든 의존 태스크가 `isMultiEditTaskSuccessful`인 pending 태스크만 필터.
  - private `buildMergePlan(plan): MultiEditPlan["mergePlan"]` — 성공 태스크를 `ParallelAgentTask` 셰이프(worktreePath는 빈 문자열, branchName은 `connect-medit/<taskId>`)로 변환해 `new MergeCoordinator().plan(...)`에 위임, 결과를 `ready`/`conflictsWith`/`conflictPaths`가 담긴 배열로 재구성하고 `mergeOrder`+`conflictGroups` 순서로 정렬해 반환.
  - private `emitMultiEditEvent(plan, message): void` — `RuntimeEvent(type:"multi-edit", runId:"medit-<planId>", ...)`를 `emit` 콜백으로 방출.
- (module-private, non-export) `scopesOverlap(a, b)` / `normalizeScope(scope)` — write-scope 경로 정규화(백슬래시→슬래시, 선행 슬래시/`./` 제거, `..` 처리) 후 동일하거나 한쪽이 다른 쪽의 하위 경로면 겹침으로 판정.

**로직 설명**: 이 파일은 순수 상태 전이 로직만 갖고 실제 실행(SubagentRunner)이나 저장(MultiEditStore) 세부사항은 각각 위임한다. 핵심 설계 결정은 Plan 118 F-07의 `isMultiEditTaskSuccessful`/`isMultiEditTaskTerminal` 공용 predicate로, 이전에는 "completed"만 성공으로 쳐서 수퍼바이즈드 모드의 "accepted"된 태스크에 의존하는 다음 태스크가 영원히 launchable이 되지 못하는 버그가 있었다. `recordResults`(병렬 모드)와 `recordSupervisedResults`(수퍼바이즈드 모드)는 병렬 구조가 거의 같지만 최종 분기가 다르다 — 병렬 모드는 성공 시 그대로 completed로 정착해 병합 플랜만 준비하는 반면, 수퍼바이즈드 모드는 completed 처리를 하되 "자동 병합 없음, `apply_agent_merge` 필요"를 명시적으로 안내한다(메인 에이전트가 각 브랜치를 검토 후 결정하는 것이 의도된 설계). `sanitizeMultiEditDependencies`는 `recordLaunch`가 호출될 때마다 신규+기존 태스크 전체 그래프에 다시 실행되므로, 여러 번의 launch 호출을 거치며 그래프가 오염되어도 매번 acyclic 상태로 복구된다.

### `src/engine/runtime/MultiEditStore.ts`

**역할**: multi-edit plan의 영속 저장소이자 관련 타입 정의 모듈. 파일 락 기반 원자적 read-modify-write로 `.connect-code/multi-edit.json`에 세션별 plan 배열을 저장한다.

**주요 export**:
- `normalizeOrchestrationMode(value: unknown): OrchestrationMode | undefined` — 사용자/도구가 준 값을 `"supervised"` 또는 `"parallel"`로 정규화. 공백/대소문자/구분자를 제거한 뒤 매칭하며, 한글 별칭(`"집중형"`→supervised, `"완전병렬"`→parallel)도 허용. 미인식 값은 undefined.
- `type MultiEditStatus = "planning" | "running" | "merging" | "verifying" | "paused" | "completed" | "failed"`
- `type MultiEditTaskStatus = "pending" | "assigned" | "running" | "reported" | "changes-requested" | "accepted" | "completed" | "staged" | "failed" | "cancelled"` — `"staged"`(Plan 116 F-6/RC-6)는 워크트리만 준비되고 실제 AI 워커는 돌지 않은 상태로, 병합 후보에서 제외된다.
- `interface SubAgentReport { taskId?: string; status: "completed"|"incomplete"|"failed"; summary: string; filesChanged: string[]; acceptanceResults: Array<{criterion, passed, detail?}>; selfCheck?: string; stopReason?: string; diagnostics?: string }` — 서브에이전트가 워크트리에 남기는 구조화 완료 보고서 계약.
- `interface MultiEditTask { id, title, objective, agentId?, category, writeScope, dependsOn, status, acceptance?, consecutiveFailures, worktreePath?, reviewRounds?, maxReviewRounds?, reviewNotes?, lastReport? }`
- `interface MultiEditEvent { timestamp: string; message: string }`
- `interface MergePlanEntry { taskId, ready: boolean, conflictsWith?: string[], conflictPaths?: string[] }`
- `interface MultiEditPlan { id, sessionId, objective, status, tasks, mergePlan?, verifierCommand?, orchestrationMode?, launchCount?, pendingStartCheck?, noOpRetryUsed?, events, createdAt, updatedAt }` — `pendingStartCheck`(Plan 107 F-3)는 `/multi-edit start`가 방금 오케스트레이션 프롬프트를 반환했음을 표시해, 다음 턴에 실제로 태스크가 launch됐는지(narration-only 여부) 확인하는 데 쓰인다. `noOpRetryUsed`는 그 강제 재시도가 이미 1회 소모됐음을 표시.
- `class MultiEditStore`
  - `constructor(private filePath = defaultMultiEditPath())`
  - `list(): Promise<MultiEditPlan[]>` — 파일 없으면 `[]`; JSON parse 실패 시 throw(Plan 118 F-08 — 조용히 `[]`을 반환하면 상태 손상이 "활성 orchestration 없음"으로 마스킹되고, 다음 `save()`가 복구 가능했던 파일을 덮어써 버리는 문제를 fail-loud로 방지).
  - private `listForWrite(): Promise<MultiEditPlan[]>` — `list()`가 throw하면 손상 파일을 `<path>.corrupted.<timestamp>`로 rename하고 `pruneTimestampedBackups`로 백업을 정리한 뒤 빈 배열로 새출발. 쓰기 경로만 진행을 보장하고, 읽기 경로는 여전히 fail-loud를 유지하는 비대칭 설계.
  - `active(sessionId): Promise<MultiEditPlan | undefined>` — 세션의 completed/failed가 아닌 plan.
  - `getById(sessionId, id): Promise<MultiEditPlan | undefined>` — completed/failed까지 포함해 전체에서 세션+id로 조회(Plan 118 F-07 — `active()`가 실패한 plan을 제외하기 때문에 `/multi-edit status|tasks|resume|retry|clear`가 실패 plan에 접근할 수 있게 별도 제공).
  - `reconcileStaleInFlight(): Promise<string[]>` — 시작 시 1회만 호출되는 좀비 정리. planning/running/merging/verifying로 남은 plan(살아있는 프로세스 없이 고아가 됨)을 paused로 강등(Plan 107 F-4).
  - `create(sessionId, objective, verifierCommand?, orchestrationMode?): Promise<MultiEditPlan>` — 파일 락 하에서 새 plan 생성 후 append.
  - `save(plan): Promise<void>` — 파일 락 하에서 id 매칭 시 갱신, 없으면 추가. `updatedAt` 자동 갱신.
  - private `saveAll(plans)` — `mkdir` + `writeJsonAtomic`; 권한 오류면 휘발성 폴더(`volatileFallbackOrThrow`, 1.8.0 S3a — 예전 cwd 의 `localFallbackPath`)로 전환해 재시도. 경로를 받지 않으면 기본은 `workspaceStatePaths(process.cwd()).multiEdit`.

**로직 설명**: 모든 쓰기는 `withFileLock`으로 직렬화되어 동시 호출 간 경쟁을 막는다. Plan 118 F-08 이후 "읽기는 fail-loud, 쓰기는 손상 파일을 백업하고 진행"이라는 비대칭 정책이 핵심으로, 상태 손상을 숨기지 않으면서도 쓰기 경로가 영구히 막히지 않게 한다. `defaultMultiEditPath()`(비-export 모듈 헬퍼)는 `process.cwd()/.connect-code/multi-edit.json`을 기본값으로 삼는다.

### `src/engine/runtime/MultiEditPrompt.ts`

**역할**: multi-edit 모드의 시스템 프롬프트/시작 프롬프트/상태 프롬프트를 조립하는 순수 문자열 빌더 모음. LLM에게 "오케스트레이터 전용" 역할과 오케스트레이션 모드별(수퍼바이즈드 vs 병렬) 병합 정책을 지시한다.

**주요 export**:
- `MULTI_EDIT_SYSTEM_MARKER = "__connect_multi_edit_mode__"` — 시스템 프롬프트에 심는 모드 감지 마커.
- `buildMultiEditSystemPrompt(settings?: MultiEditSettings): string` — `autoDelegate`(기본 true) 여부로 두 갈래. true면 "오케스트레이터 전용" 강제 계약(write_file/edit_file/patch_file/bash 직접 사용 금지 — PermissionPolicy가 실제로 차단하므로 프롬프트도 강한 명령형; 워크스페이스가 non-git이면 `git init`만 예외적으로 직접 실행 허용)과, 오케스트레이션 모드에 따라 달라지는 `mergeGuidance`(parallel이면 "충돌 없는 브랜치는 자동 병합되니 검증만 하라", supervised면 "브랜치는 격리된 채 남으니 각 리포트를 검토 후 `apply_agent_merge`를 호출하라")를 조립한다. false면 강제성이 낮은 권고형 지시문.
- `buildMultiEditStartPrompt(plan: MultiEditPlan, settings?: MultiEditSettings): string` — `buildMultiEditStatusPrompt` 결과 + 분해/위임 지시 + `maxAgents` 상한 + verifier 커맨드 안내를 조립.
- `buildMultiEditNoOpRetryPrompt(plan, settings?): string` — 직전 턴이 도구 호출 없이 서술만 하고 끝났을 때(Plan 107 F-3) 쓰는 강제 재시도 프롬프트. `buildMultiEditStartPrompt` 뒤에 "직전 응답은 설명만 하고 도구를 호출하지 않았다, 지금 바로 `multi_agent`나 `delegate_task`를 호출하라"는 문구를 덧붙인다.
- `buildMultiEditStatusPrompt(plan: MultiEditPlan): string` — objective/status/태스크별 `[status] title (scope: ...)` 목록 문자열.

**로직 설명**: 두 오케스트레이션 모드는 병합 배송 방식이 근본적으로 다르며, `mergeGuidance` 배열이 그 차이를 프롬프트 문구로 반영하는 지점이다 — parallel은 충돌 없는 브랜치가 이미 자동 병합되어 모델이 검증만 하면 되지만, supervised는 브랜치가 격리된 채로 남아 모델이 `apply_agent_merge`를 명시적으로 호출해야 한다(또한 병합 전에 `glob`/`bash`/`read_file`로 워킹트리를 미리 확인하지 말라는 경고도 포함 — 아직 파일이 거기 없기 때문). `git init` 예외는 서브에이전트가 git 워크트리를 필요로 하는데 워크스페이스가 non-git일 때 발생하는 부트스트랩 데드락(직접 편집도 금지, 위임도 실패)을 막기 위한 것이다.

### `src/engine/runtime/ParallelAgentCoordinator.ts`

**역할**: 병렬/백그라운드 서브에이전트 태스크(`ParallelAgentTask`)의 타입 정의와 파일 기반 저장소(`agents.json`). 순수 상태/타입 저장소로, 실행 로직은 전혀 갖지 않는다 — 실행은 `SubagentRunner`가, 스케줄링은 `BackgroundTaskQueue`/`BackgroundWorker`가 담당하고 이 파일은 그 상태(pending/running/completed/failed/cancelled/worktree_ready)와 liveness 필드, 의존성 차단(`blockedOnDeps`) 표식만 영속화한다.

**주요 export**:
- `interface ParallelAgentTask { id, title, objective, worktreePath, branchName, status, writeScope, parentSessionId, dependsOn?, workerTaskId?, blockedOnDeps?, createdAt?, updatedAt?, workerInstanceId?, pid?, startedAt?, lastProbeAt?, lastHeartbeatAt?, lastActivityAt?, livenessState?, failureReason? }` — `status`: `"pending"|"running"|"completed"|"worktree_ready"|"failed"|"cancelled"`. `workerTaskId`는 `WorkerTaskRecord`로의 역방향 링크(정방향은 `WorkerTaskRecord.agentTaskId`), `blockedOnDeps`는 아직 enqueue되지 않고 의존성 스케줄러 대기 중임을 표시(Plan 118 F-09). liveness 필드 그룹(`workerInstanceId`/`pid`/`lastHeartbeatAt`/`lastActivityAt`/`livenessState`/`failureReason`)은 `WorkerHeartbeat.ts` 타입을 그대로 재사용하며 CLI 워커 lifecycle이 도는 동안만 채워진다.
- `class ParallelAgentTaskStore`
  - `constructor(private filePath = defaultAgentPath())`
  - `list(): Promise<ParallelAgentTask[]>` — 파일 없으면 `[]`, 손상 시 throw.
  - `saveAll(tasks): Promise<void>` — 시딩/테스트용 전체 교체.
  - private `withTasks<T>(mutate): Promise<T>` — `lockedMutateJsonWithFallback` 기반 read-modify-write(A-H03). 읽기전용 디렉터리면 휘발성 폴더(`volatileFallbackFor`, 1.8.0 S3a)로 전환. 기본 경로는 `workspaceStatePaths(process.cwd()).agents`(cwd 쪽 파일을 먼저 고르던 갈래 제거).
  - `add(task: Omit<ParallelAgentTask,"id"|"status">): Promise<ParallelAgentTask>` — id 발급(`createId("agent")`), status="pending", createdAt/updatedAt 기록 후 append(스코프 오버랩은 merge 시점에 해결하므로 여기서는 검사하지 않음).
  - `recoverStaleAgents(staleTimeoutMs, now = new Date()): Promise<number>` — `updatedAt`/`lastHeartbeatAt`/`lastActivityAt` 중 **가장 최근** 값을 기준으로 staleness 판정(Plan 116 RC-4 — 이전에는 `updatedAt` 하나만 봐서, launch 시점과 최종 정착 시점에만 갱신되던 값이라 정상 진행 중인 장시간 워커가 오판되어 취소되는 버그가 있었다). `blockedOnDeps`가 있는 태스크는 스케줄러 소유이므로 스킵(대기가 아무리 길어도 정당할 수 있음). stale하면 cancelled로 전환.
  - `reconcileOrphaned(now = new Date()): Promise<number>` — 시작 시 1회, pid가 기록된 pending/running 태스크 중 `isPidAlive`로 "확실히 죽었다"고 확인되면 `failed`+`livenessState="orphaned"`+`failureReason="worker_abandoned"`로 정착. pid가 없거나(소유권 불확실) 살아있으면(재사용된 pid일 수도 있음) 손대지 않고 `recoverStaleAgents`의 타임스탬프 기반 판정에 맡긴다(Plan 116 F-8 — "확실히 죽은 것"만 여기서 처리, 애매하면 보수적으로 대기).
  - `cancel(id): Promise<ParallelAgentTask | undefined>`
  - `update(id, patch: Partial<ParallelAgentTask>): Promise<ParallelAgentTask | undefined>` — `Object.assign` + `updatedAt` 갱신.
  - `claimBlockedRelease(id): Promise<ParallelAgentTask | undefined>` — `blockedOnDeps`가 있으면 원자적으로 clear하고 그 태스크를 반환, 이미 비어있으면 undefined(Plan 118 F-09 CAS — 여러 releaser가 동시에 같은 태스크를 해제하려 해도 정확히 하나만 성공해 같은 워커를 두 번 enqueue하는 것을 막는다).
- `isPidAlive(pid: number): boolean` — `process.kill(pid, 0)` null-signal probe. `EPERM`은 "다른 소유자의 프로세스지만 존재는 함"으로 alive 취급, 그 외 에러(ESRCH 등)는 죽은 것으로 판정. Plan 117 F-01: rehydration이 재-spawn 여부를 결정할 때도 사용.

**로직 설명**: `defaultAgentPath()`(비-export)는 로컬 fallback 경로(`.connect-code/agents.json`)가 이미 존재하면 그것을, 없으면 `~/.connect-code/agents.json`을 기본값으로 삼는다. `blockedOnDeps` 플래그는 이 파일의 두 정리 로직(`recoverStaleAgents`, 그리고 암묵적으로 `reconcileOrphaned`의 대상에서도 제외되지는 않지만 pid 없는 케이스로 자연히 걸러짐) 모두가 존중해야 하는 "이 태스크의 생명주기는 스케줄러(BackgroundWorker.ts)가 소유한다"는 신호로, 타임스탬프/pid 기반 판정이 아직 시작도 안 한 정당한 대기를 죽은 워커로 오판하지 않게 한다.

### `src/engine/runtime/BackgroundTaskQueue.ts`

**역할**: 프로세스 내(in-process) fire-and-forget 백그라운드 작업 실행기. 도메인 지식이 전혀 없는 범용 동시성 큐로, 어떤 종류의 작업인지 모르고 그냥 `Promise`를 캐퍼시티 한도 내에서 실행할 뿐이다 — 실제로 무엇을 실행하는지(SubagentRunner 호출 등)는 `BackgroundWorker.ts`가 채워 넣는다.

**주요 export**:
- `type BackgroundWork = () => Promise<void>`
- `interface BackgroundTaskQueueOptions { capacity: number; onError?: (error: unknown) => void }`
- `class BackgroundTaskQueue`
  - `constructor(private readonly options: BackgroundTaskQueueOptions)` — `capacity`가 유한하지 않거나 1 미만이면 즉시 throw.
  - `enqueue(work: BackgroundWork): void` — `waiting` 배열에 push 후 `pump()`.
  - `get inFlight(): number` — 현재 실행 중인 작업 수.
  - `get pending(): number` — 대기 중(아직 시작 안 함) 작업 수.
  - private `pump(): void` — `active < capacity`인 동안 `waiting`에서 꺼내 `runOne` 실행(슬롯 없으면 대기).
  - private `runOne(work): Promise<void>` — 실행, 에러는 `onError`로 라우팅, `finally`에서 `active` 감소 후 재-`pump()`(다음 대기 작업 시작).
- `getBackgroundTaskQueue(workspaceRoot: string, capacity: number): BackgroundTaskQueue` — workspace별 싱글턴(module-level `Map` 캐시). 최초 생성 시 capacity가 고정되며 이후 호출은 요청한 capacity를 무시하고 기존 인스턴스를 재사용(런타임 재조정은 범위 밖). 기본 `onError`는 `process.stderr`에 에러 기록.

**로직 설명**: 순수 in-process 큐이므로 재시작 시 in-flight 실행 자체는 유실된다(다만 `WorkerTaskStore` 레코드는 영속되어 있어 `staleAt` 메커니즘으로 나중에 정리됨 — 이 파일 자체의 주석이 이 트레이드오프를 명시). `active`/`waiting` 두 상태만으로 슬롯 기반 FIFO 스케줄링을 구현하는 단순한 구조이며, capacity는 `settings.backgroundTasks.defaultConcurrency`에서 흘러온다.

### `src/engine/runtime/BackgroundWorker.ts`

**역할**: `BackgroundTaskQueue`(언제 실행할지)와 `SubagentRunner`(무엇을 실행할지)를 연결하고 그 결과를 `ParallelAgentTaskStore`/`WorkerTaskStore` 양쪽에 동기화하는 배선(wiring) 계층. 재시작 후 rehydrate와 의존성 스케줄러(dependency scheduler)도 이 파일에서 구현된다 — 실행 자체는 전적으로 `SubagentRunner`에 위임한다.

**주요 export**:
- `mapWorkerStatus(agentStatus: ParallelAgentTask["status"]): WorkerTaskRecord["status"]` — `completed`→completed, `worktree_ready`→`staged`(Plan 117 F-09 — 워크트리만 준비되고 실제 워커는 안 돈 상태를 완료로 오보하지 않기 위함), `cancelled`→cancelled, 그 외→failed.
- `interface BackgroundWorkerOptions { secrets?: ApiKeyStore; cliPath?: string }`
- `interface BackgroundWorkerDescriptor { id: string; readonly: boolean }`
- `enqueueBackgroundAgentWork(workspaceRoot, settings, workerTask, agentTask, descriptor, options = {}): void` — `descriptor.readonly`면 `permissions.defaultMode`를 `"readOnly"`로 오버라이드한 설정 사본 사용. `getBackgroundTaskQueue`로 workspace 큐 획득. `onProgress` 콜백이 워커 liveness 스냅샷을 (중복 억제 후) `agentStore.update`로 pid/heartbeat/활동시각/livenessState를 영속화. `options.secrets` 유무로 `cliWorkerLifecycle`(실 CLI 워커) 또는 `worktreeBackedLifecycle`(워크트리만 준비) 중 하나를 lifecycle로 선택. `backgroundCancellationRegistry.registerPair(workerTask.id, agentTask.id)`로 두 id 아무 쪽으로든 취소 가능한 공유 `AbortSignal` 등록. 큐에 넣는 work 본체: abort면 즉시 두 스토어 모두 cancelled로 반영하고 종료; 아니면 `new SubagentRunner({lifecycle}).run(agentTask, abortSignal)` 실행 → 완료 후 최신 `WorkerTaskRecord` 상태를 재조회해 이미 cancelled면 결과 쓰기를 스킵(사용자 취소가 나중에 온 결과로 덮이지 않게), 아니면 두 스토어에 outcome 반영; catch 시에도 동일한 취소-경쟁 재확인 후 failed 반영; `finally`에서 취소 레지스트리 정리 + `releaseReadyBackgroundDependents`를 fire-and-forget으로 호출(이 워커의 정착이 다른 대기 중인 dependent를 풀어줄 수 있으므로).
- (module-private, non-export) `type DepOutcome = "success" | "failed" | "pending"`, `agentDepOutcome(status)`, `workerDepOutcome(status)`, `resolveDepOutcome(depId, agents, workers)` — 의존성 스케줄러가 각 의존 id의 현재 상태를 3값으로 정규화하는 헬퍼. 참조 id가 두 스토어 어디에도 없으면 `"failed"`(영원히 대기시키지 않음).
- `releaseReadyBackgroundDependents(workspaceRoot, settings, options = {}): Promise<{released: number; failed: number}>` — Plan 118 F-09 의존성 스케줄러 본체. `blockedOnDeps`가 있는 pending 에이전트 태스크를 스캔, 각 태스크의 모든 의존성 outcome을 계산해: 하나라도 `"failed"`면 `claimBlockedRelease`(CAS)로 소유권 확보 후 해당 태스크와 연결된 워커 레코드를 실패 사유(어떤 의존성이 막았는지)와 함께 failed 처리; 전부 `"success"`면 `claimBlockedRelease` 후 링크된 워커 레코드를 찾아 `enqueueBackgroundAgentWork`를 재호출해 실제로 큐에 태움; 일부만 `"pending"`이면 이번 패스는 건너뛰고 다음 settle/rehydrate 때 재평가.
- `interface RehydrateResult { rehydrated: number; reaped: number; skipped: number }`
- `rehydrateBackgroundTasks(workspaceRoot, settings, options = {}): Promise<RehydrateResult>` — 호스트 재시작 후 `running`/`pending` 상태로 남은 모든 `WorkerTaskRecord`를 순회: rehydration 메타데이터(`agentTaskId`+`agentId`) 없으면 failed(reaped); forward link(`workerTask.agentTaskId`)로 찾지 못하면 reverse link(`agentTask.workerTaskId`가 이 워커를 가리키는 레코드)로 복구 시도(Plan 118 F-09, 반쯤 쓰인 링크 쌍 복구); 그래도 없으면 failed(reaped); `agentTask.blockedOnDeps`가 있으면 스케줄러 소유이므로 skip(이 루프가 아닌 `releaseReadyBackgroundDependents`가 처리); `agentTask`가 이미 terminal이면 워커 상태만 맞추고 reaped; `agentTask.pid`가 기록되어 있고 `isPidAlive`로 아직 살아있으면(POSIX detached 워커가 부모 재시작을 넘어 생존) 중복 스폰 방지로 skip; `tryClaimForRehydrate`로 lease 획득 실패(다른 호스트/겹치는 재시작 패스가 이미 claim)면 skip; 성공하면 `agentStore`를 running으로 되돌리고 `enqueueBackgroundAgentWork` 재실행(rehydrated). 루프 종료 후 `releaseReadyBackgroundDependents`를 1회 호출(호스트가 내려가 있는 동안 의존성이 이미 해소됐을 수 있으므로).

**로직 설명**: 이 파일은 자체 실행 로직을 갖지 않고 두 스토어(`ParallelAgentTaskStore`/`WorkerTaskStore`) 상태를 `SubagentRunner`/`BackgroundTaskQueue`와 동기화하는 데 집중한다. rehydrate와 dependency-release 경로 모두 "참조가 끊겼거나 판단 불가능하면 영원히 대기시키지 말고 명시적으로 failed 처리한다"는 원칙을 일관되게 따른다(참조 id가 어느 스토어에도 없으면 즉시 failed, 링크가 반쯤 끊겼으면 역방향으로 복구 시도 후에도 안 되면 failed). `pid` 생존 확인(`isPidAlive`)에 의한 rehydrate 스킵은 POSIX에서 detached 프로세스가 부모 호스트 재시작 이후에도 살아있을 수 있다는 전제 위에 있으며, 그 워커가 나중에 죽으면 `ParallelAgentTaskStore.recoverStaleAgents`의 타임스탬프 기반 경로가 결국 회수한다.

### `src/engine/runtime/SubagentRunner.ts`

**역할**: 이 그룹의 실제 실행 엔진. 하나의 `ParallelAgentTask`를 in-process teammate lifecycle로 돌리거나, 실제 별도 CLI 서브프로세스(`node <cli.js> run <objective> ...`)로 스폰해 실행하고, 수퍼바이즈드 리뷰 루프(리포트 확인→불충분하면 fix-note로 재실행)와 완료된 브랜치를 메인 워킹트리에 병합 적용하는 로직까지 포함한다. 이 그룹에서 가장 크고 복잡한 파일(약 1,000줄)이며 크게 "클래스 SubagentRunner(실행 오케스트레이션)"와 "CLI 워커 lifecycle(실제 프로세스 스폰과 liveness 모니터)" 두 절로 나뉜다.

**주요 export**:

*핵심 실행 클래스*
- `interface SubagentRunnerOptions { cancellations?: AgentCancellationRegistry; lifecycle?: TeammateLifecycle | ((task) => TeammateLifecycle); onLifecycle?: (event: "subagentStart"|"subagentStop", task) => void | Promise<void> }`
- `interface ParallelRunResult { results: TeammateTaskResult[]; merge: MergePlan }`
- `interface SupervisedOptions { maxReviewRounds: number; workspaceRoot: string; readReport?: (task) => Promise<SubAgentReport|undefined>; onReview?: (task, round, report, accepted) => void; supervisedTotalTimeoutMs?: number }` — `supervisedTotalTimeoutMs`(Plan 116 F-5)는 한 태스크의 **모든** 리뷰 라운드를 합친 총 예산.
- `interface SupervisedTaskResult { task, status: "accepted"|"failed", rounds: number, report?: SubAgentReport, reviewNotes: string[], message: string }`
- `interface SupervisedRunResult { results: SupervisedTaskResult[]; merge: MergePlan }`
- `subAgentReportInstruction(): string` — 서브에이전트 objective 끝에 붙여 `.connect-code/report.json`에 `{status, summary, filesChanged, acceptanceResults, selfCheck?, diagnostics?}` 형태의 구조화 리포트를 남기도록 지시하는 문자열. 워커 브리프와 수퍼바이즈드 루프가 같은 경로를 공유하도록 여기 한 곳에 정의.
- `class SubagentRunner`
  - `constructor(options: SubagentRunnerOptions | AgentCancellationRegistry = {})` — 인자가 `AgentCancellationRegistry` 인스턴스면 그것을 그대로 취소 레지스트리로 쓰고 lifecycle은 빈 객체(레거시 호출 호환). 아니면 옵션 객체에서 `cancellations`(기본 새 레지스트리)와 `lifecycle`(함수면 태스크별 팩토리로, 아니면 상수로 취급)을 추출.
  - private `fireLifecycle(event, task): Promise<void>` — `onLifecycle` 훅 호출, 예외는 삼킴(훅이 절대 실행을 깨면 안 됨, Plan 55 §6).
  - `run(task, externalSignal?): Promise<TeammateTaskResult>` — 태스크별 취소 신호 생성, `subagentStart`/`subagentStop` lifecycle 훅 발화, 실제 실행은 `new InProcessTeammateTask(task, this.lifecycleFor(task)).run(signal)`에 위임.
  - `runMany(tasks, externalSignal?): Promise<ParallelRunResult>` — `dependsOn`이 하나도 없으면 전체 `Promise.all`로 동시 실행, 있으면 `runWithDependencies`로 위임. 결과 태스크들로 `MergeCoordinator.plan()` 실행해 `merge` 포함 반환.
  - private `runWithDependencies(tasks, externalSignal?): Promise<TeammateTaskResult[]>` — launchable(의존 태스크가 모두 완료되고 실패하지 않은) 태스크를 배치로 반복 실행하는 웨이브 방식. 더 이상 launchable이 없는데 미완료 태스크가 남으면(사이클/선행 실패) 남은 전체를 "Dependency unmet"으로 failed 처리하고 종료.
  - `runManySupervised(tasks, opts: SupervisedOptions, externalSignal?): Promise<SupervisedRunResult>` — `runWithDependencies`와 같은 웨이브 방식이지만 완료 판정이 "failed가 아니면 됨"(accepted 또는 cancelled 모두 dependent를 막지 않음)으로 조금 더 관대. accepted된 태스크만으로 병합 플랜 계산.
  - `runSupervisedTask(task, opts, externalSignal?): Promise<SupervisedTaskResult>` — 한 태스크의 prepare→(execute→리포트 읽기→승인판정→[불충분하면 fix-note 추가 후 재실행])* 루프. 아래 로직 설명 참조.
  - private `hasCommittedWorktreeChanges(task): Promise<boolean>` — 구조화 리포트가 없을 때의 폴백 완료 증거(Plan 116 F-6): 태스크 브랜치의 최신 커밋 메시지에 `AGENT_RESULT_COMMIT_MARKER`가 있는지 확인.
  - private `runFinalize(lifecycle, task, outcome): Promise<void>` — `lifecycle.finalize` 호출(에러 무시).
  - private `readWorktreeReport(task, workspaceRoot): Promise<SubAgentReport | undefined>` — `<worktree>/.connect-code/report.json` 읽기, 없거나 파싱 실패면 undefined.
  - `cancel(taskId): boolean` — `this.cancellations.cancel(taskId)` 위임.

*워크트리 lifecycle 빌더*
- `interface WorktreeLifecycleOptions { allowNonGit?: boolean }`
- `worktreeBackedLifecycle(workspaceRoot, execute?: TeammateWorkFn, options = {}): TeammateLifecycle` — `WorktreeManager`로 prepare(워크트리 생성) + finalize(성공 아니면 워크트리 제거)를 구성. `execute`가 없으면 `defaultWorktreeExecute`(OBJECTIVE.md만 씀)를 쓰고 `successOutcome`을 `"worktree_ready"`로 설정(실제 AI 작업 없이 완료로 오인되지 않게); `execute`가 주어지면 `successOutcome="completed"`.

*CLI 워커 lifecycle (실제 서브프로세스 스폰)*
- `interface CliWorkerLifecycleOptions { secrets?: ApiKeyStore; workerTimeoutMs?: number; cliPath?: string; allowNonGit?: boolean; onProgress?: WorkerProgressCallback }`
- `cliWorkerLifecycle(workspaceRoot, settings: ConnectSettings, options = {}): TeammateLifecycle` — `worktreeBackedLifecycle`을 감싸되 real `execute`를 제공: 에이전트 깊이(`CONNECT_CODE_AGENT_DEPTH`)가 `MAX_AGENT_DEPTH`(1) 이상이면 재귀 스폰 거부; OBJECTIVE.md 작성; 시크릿 스토어에서 API 키 조회 후 자식 env에 주입; 자식 env에 `CONNECT_CODE_PLAN_FIRST_ENABLED=false`(서브에이전트는 이미 승인된 objective를 받으므로 Plan First 재실행 금지)와 `CONNECT_CODE_MULTI_EDIT_ENABLED=false`(자식이 부모의 multi-edit 모드를 상속해 자기 자신도 위임 전용이 되는 것 방지), `CONNECT_CODE_LOG_DIR`(부모 워크스페이스의 통합 로그 트리 아래로 라우팅), `GIT_AUTHOR_*`/`GIT_COMMITTER_*`(전역 git identity 없어도 커밋 가능하게) 설정; `runCliWorker`로 실제 프로세스 실행; 출력은 워크트리의 `agent-output.txt`에 저장; 마지막으로 `commitWorktreeChanges(task)`로 변경분을 태스크 브랜치에 커밋(변경이 있는데 커밋이 실패하면 throw — 빈 브랜치를 "병합 준비 완료"로 보고하지 않기 위함).

*브랜치 병합 적용*
- `interface AgentMergeResult { merged: string[]; failed: string[]; missing?: string[]; skipped?: string }`
- `applyAgentBranchMerges(workspaceRoot, branches): Promise<AgentMergeResult>` — 완료된 서브에이전트 작업을 실제 메인 워킹트리에 배송하는 함수(서브에이전트는 자기 브랜치에 커밋만 할 뿐 아무것도 적용하지 않으므로, 이게 없으면 오케스트레이터가 검증할 때 아무 변화도 못 보고 무한 재launch할 수 있음). 워크스페이스가 git repo가 아니면 skip; 워킹트리가 dirty(사용자 미커밋 변경 존재)면 전체 skip(병합이 사용자 작업을 덮어쓰지 않도록 안전장치); 브랜치별로 존재 여부(`rev-parse --verify`) 확인 후 없으면 `missing`; `git merge --no-ff --no-edit`로 병합 시도, 충돌/실패면 `merge --abort` 후 `failed`에 기록.

*모듈 상수/헬퍼(비-export)*
- `DEFAULT_CLI_WORKER_TIMEOUT_MS`(30분), `CLI_WORKER_MAX_BUFFER`(10MB), `AGENT_RESULT_COMMIT_MARKER`(`"connect-code agent result"` — `commitWorktreeChanges`의 커밋 메시지와 `hasCommittedWorktreeChanges`의 증거 확인이 이 상수 하나를 공유해 구조적으로 어긋나지 않음), `NON_RETRYABLE_WORKER_FAILURES`(`worker_never_started`/`worker_heartbeat_lost`/`worker_idle_hung`/`worker_abandoned` — 환경이 응답하지 않은 것이므로 재시도해도 소용없어 리뷰 라운드를 소모하지 않고 즉시 실패), `AGENT_DEPTH_ENV`/`MAX_AGENT_DEPTH`(재귀 스폰 1단계로 제한), `SUBAGENT_MAX_ITERATIONS`(기본 30, env override 가능 — 대화형 기본 8보다 훨씬 큼).
- `commitWorktreeChanges(task): Promise<void>` — non-git이면 no-op; `.connect-code/`(및 `.gitignore`) 제외한 실제 변경(`hasNonConnectChanges`)이 없으면 no-op; 있으면 `git add -A -- . :(exclude).connect-code :(exclude).connect-code/**` 후 인라인 identity/gpgsign/hooksPath 오버라이드로 커밋; 커밋 후 재확인해서 여전히 non-connect 변경이 남아있으면 throw(Plan 124 R-09/V-11 — CONNECT 자신의 런타임 아티팩트가 에이전트 브랜치의 payload가 되어 병합 시 사용자 워크스페이스에 세션 파일이 떨어지는 것 방지).
- `hasNonConnectChanges(porcelain): boolean` — `git status --porcelain` 출력에서 `.connect-code/`와 `.gitignore` 경로를 제외한 나머지 변경이 있는지 판정. `applyAgentBranchMerges`의 clean-tree 게이트와 `commitWorktreeChanges`의 커밋 여부 판정이 이 한 함수를 공유.
- `runGitWorker(cwd, args)` — `execFile("git", ...)` 프라미스 래퍼(WorktreeManager.ts의 동명 `runGit`과 별개 구현).

*경로/인자 빌더*
- `resolveCliPath(): string | undefined` — `CONNECT_CODE_CLI_PATH` env > `process.argv[1]`이 `cli.js`/`cli`로 끝나면 그것 순으로 cli.js 위치 해석. 둘 다 아니면 `undefined`(= 이 호스트에 워커 없음). 예전 마지막 후보 `<cwd>/out/cli.js` 는 **없앴다**(종합 QA 2026-10-22, D-BUG-001, S1): 클론한 저장소를 작업 디렉터리로 두고 데스크톱 앱을 켜면 다중 편집이 그 폴더의 코드를 승인 없이(`run … --yes`) 실행했다. VS Code 확장은 자기 `out/cli.js` 를 `cliPath` 로 명시해 넘기므로 영향이 없고, `cliWorkerLifecycle` 은 `undefined`·없는 파일을 같은 "worker entry point not found" 로 거절한다.
- `subagentCliArgs(profile, task, permissionMode, attemptId?): string[]` — 서브에이전트 CLI 인자 조립: `run <objective> --cwd <worktree> --session <워커 전용 세션 경로> --engine ... --server ... --permission-mode <상속> --mode edit --yes --auto-answer-default --max-iterations <SUBAGENT_MAX_ITERATIONS> --memory-log-disabled` (+모델 지정 시 `--model`). `--mode edit`(부모의 plan/multi-edit 모드를 상속하지 않음)과 `--yes`+`--auto-answer-default`(비대화형이므로 사람이 승인/질문에 답할 수 없음)가 핵심.
- `workerSessionPath(task, attemptId?): string` — `<worktree>/.connect-code/worker-<safeTaskId><-safeAttemptId?>.session.json`. Plan 124 F-08: 워커마다 전용 세션 파일을 줘서 CLI의 run-admission lease가 부모/형제 워커와 충돌하지 않게 함. Plan 124 R-09/V-11: `attemptId`를 포함하면 크래시 후 즉시 재시도가 이전 시도의 아직 잠긴 세션 파일과 충돌하지 않음.

*테스트 전용 export*
- `runCliWorkerForTest` — 비-export 핵심 함수 `runCliWorker`의 별칭.
- `commitWorktreeChangesForTest` — 비-export `commitWorktreeChanges`의 별칭.

**로직 설명**:

**`runSupervisedTask`의 리뷰 루프**: `round=0`에서 시작해 `execute()` 실행(`WorkerLivenessError`가 나면 그 `reason`을 기록) → 리포트 읽기(`readReport`) → 완료 증거 판정(`hasEvidence` = 구조화 리포트가 있거나 `hasCommittedWorktreeChanges`가 true — 둘 다 없으면 Plan 116 F-6/RC-9에 따라 exit 0이어도 자동 승인하지 않음) → `reportAcceptable(report)`(리포트가 없으면 관대하게 true, 있으면 status가 completed이고 모든 acceptanceResults가 통과해야 true) 셋을 모두 만족해야 accepted. 승인되면 즉시 반환. 실패한 경우 `lastFailureReason`이 `NON_RETRYABLE_WORKER_FAILURES`에 속하면(환경 자체가 응답 없음) 라운드를 소모하지 않고 즉시 실패 반환(Plan 116 F-5). 그 외에는 `round`를 증가시키고, `supervisedTotalTimeoutMs`를 넘겼으면 즉시 예산-소진 실패, `round > maxReviewRounds`면 루프 탈출 후 실패, 아니면 `buildFixNotes(report, lastError, round)`로 다음 라운드 objective에 붙일 구체적 수정 요청 노트를 쌓고(`buildSupervisedObjective`가 매 라운드 base objective + 리포트 지시문 + 누적 fix notes로 objective를 재구성) 같은 워크트리에서 재실행(사전 작업 보존). `finally`에서 `task.objective`를 원래 값으로 복원.

**`runCliWorker`(비-export, 이 파일의 핵심 중 핵심)**: `execFile(process.execPath, [cliPath, ...args], {detached: process.platform !== "win32", ...})`로 실제 자식 Node 프로세스를 스폰한다(POSIX에서 `detached:true`는 자식을 자신의 프로세스 그룹 리더로 만들어, 취소 시 `killProcessTree`가 그 자식이 만든 손자 프로세스(서버, 테스트 러너, 셸 파이프라인)까지 통째로 종료할 수 있게 함). 의도적으로 `execFile`의 내장 `timeout` 옵션을 쓰지 않는데, 그건 직계 자식만 SIGTERM하고 detached 손자는 흘려버리기 때문이다 — 대신 아래 liveness 모니터가 데드라인마다 `killProcessTree`를 호출한다.

이 함수는 4가지 데드라인을 각각 다른 `WorkerFailureReason`으로 감시하는 `probeTimer`(주기 = `liveness.heartbeatIntervalMs`, 최소 tick과 함께)를 돌린다: (1) `workerStartTimeoutMs` 안에 첫 heartbeat("ready")를 못 보면 `worker_never_started`; (2) 첫 heartbeat 이후 heartbeat가 `heartbeatTimeoutMs` 동안 "진행"(sequence 증가 또는 payload timestamp 전진 — Plan 117 F-02: 멎은 파일을 계속 fresh로 오인하지 않게 함)하지 않으면, 한 tick 유예(`heartbeatStaleSince`로 오탐 방지) 후 `worker_heartbeat_lost`; (3) 마지막 활동(`latestActivityMtime` — exec 로그/report.json mtime)로부터 `workerIdleTimeoutMs`가 지나면 `worker_idle_hung`(절반 지점에서 `alive-idle` 상태로 조기 신호); (4) 스폰 이후 `workerTimeoutMs`(총 wall-clock)를 넘으면 `worker_wall_timeout`. 이 중 하나라도, 또는 외부 `signal`의 abort(`worker_abandoned`)가 발동하면 `beginAbandon(reason, message)`가 실행되어: `killProcess()`(=`killProcessTree(pid)`) 호출 → 리비전된 liveness 스냅샷을 `onProgress`로 emit + `liveness-final.json`에 redacted 진단 기록 → `killGraceMs` 후에도 실제 exit 콜백이 안 왔으면 `livenessState="orphaned"`로 갱신하고 `WorkerLivenessError`로 **강제** reject한다. 이 이중 안전장치(kill 시도 + grace 후 무조건 정착) 덕분에, `killProcessTree`가 조용히 실패하더라도(과거 실제로 발생했던 RC-2 버그) 호출자의 await는 `killGraceMs` 안에 반드시 끝난다. `settleResolve`/`settleReject`는 `settled` 플래그로 단 한 번만 정착되도록 보장하며, exit 콜백이 abandon 발동 **이후**에 늦게 도착하면(`abandonReason`이 세팅돼 있으면) 원본 kill-유발 에러 대신 의미 있는 `WorkerLivenessError`를 우선시킨다. `logDir`이 없는 경우(하트비트 채널 자체가 없는 테스트/직접 호출)는 wall-clock 데드라인만 보는 단순 `probeTimer`로 폴백한다.

### `src/engine/runtime/InProcessTeammateTask.ts`

**역할**: 하나의 `ParallelAgentTask`를 prepare→execute→finalize 3단계 lifecycle로 실행하는 가장 작은 실행 단위. `SubagentRunner`가 이 클래스를 감싸 취소·재시도·liveness를 얹는다.

**주요 export**:
- `interface TeammateTaskResult { task: ParallelAgentTask; message: string; error?: string; report?: SubAgentReport }`
- `type TeammateWorkFn = (task: ParallelAgentTask, signal?: AbortSignal) => Promise<void>`
- `type TeammateSuccessOutcome = "completed" | "worktree_ready"`
- `type TeammateOutcome = TeammateSuccessOutcome | "failed" | "cancelled"`
- `interface TeammateLifecycle { prepare?: TeammateWorkFn; execute?: TeammateWorkFn; finalize?: (task, outcome) => Promise<void>; successOutcome?: TeammateSuccessOutcome }` — `successOutcome`은 `execute`가 정상 반환했을 때 사용할 결과값. 워크트리만 준비하고 실제 AI 작업이 없는 lifecycle은 이를 `"worktree_ready"`로 설정해 거짓 완료 보고를 막는다.
- `class InProcessTeammateTask`
  - `constructor(private readonly task: ParallelAgentTask, private readonly lifecycle: TeammateLifecycle = {})`
  - `run(signal?): Promise<TeammateTaskResult>` — signal이 이미 aborted면 즉시 cancelled. 아니면 `task.status="running"` → `lifecycle.prepare`(있으면, 직후 abort 재확인) → `lifecycle.execute ?? NOOP_EXECUTE`(직후 abort 재확인) → `finish(lifecycle.successOutcome ?? "completed")`. catch에서는 abort 여부로 cancelled/failed를 가른다.
  - private `finish(outcome, error?): Promise<TeammateTaskResult>` — `task.status=outcome` 설정, `lifecycle.finalize`(있으면, 예외는 무시하고 primary outcome을 절대 뒤집지 않음) 호출, outcome별 사람이 읽는 메시지(Completed/Prepared worktree for/Failed/Cancelled) 조립.

**로직 설명**: `run()`은 prepare/execute 각 단계 직후 `signal?.aborted`를 재확인해, 두 단계가 이미 성공적으로 끝났어도 그 사이 취소 요청이 왔으면 완료로 정착시키지 않는다. `NOOP_EXECUTE`는 `execute`가 없는 lifecycle(순수 워크트리 스테이징 등)을 위한 기본값이며, `finish`의 finalize 예외 무시는 "정리 단계의 실패가 실행 결과 판정을 오염시키지 않는다"는 명시적 설계다.

### `src/engine/runtime/WorktreeManager.ts`

**역할**: 서브에이전트별 격리 작업공간을 git worktree(또는 non-git 워크스페이스에서는 일반 디렉터리)로 생성/삭제하고, `.connect-code/` 런타임 디렉터리가 절대 커밋되지 않도록 하는 안전장치(gitignore 자동 작성)와, 서브에이전트에게 빈 워크트리를 주지 않기 위한 사전 점검(preflight) 함수들을 제공.

**주요 export**:
- `interface WorktreeResult { path, branchName, stdout, stderr, nonGitFallback? }`
- `interface WorktreeManagerOptions { allowNonGit?: boolean }`
- `class WorktreeManager`
  - `constructor(private readonly workspaceRoot: string, private readonly options: WorktreeManagerOptions = {})`
  - `create(task: ParallelAgentTask): Promise<WorktreeResult>` — 경로를 `safeWorktreePath`로 검증 → `verifyManagedRoot`로 심볼릭 링크 탈출 방지 → `useGit()` 판정 → git 사용 시 **커밋 이전에** `ensureConnectCodeGitignore` 먼저 실행 → non-git이면 빈 디렉터리만 생성하고 `nonGitFallback:true` 반환 → git이면 `ensureBaseCommit()`으로 HEAD 보장 → 기존 잔재 정리(`rm -rf` + `git worktree prune`, 재시도 idempotent) → `git worktree add -B <branch> <path> HEAD`.
  - private `ensureBaseCommit(): Promise<void>` — HEAD가 없으면 `user.email`/`user.name`/`commit.gpgsign=false`/`core.hooksPath`를 인라인 오버라이드한 `--allow-empty` 커밋 생성(전역 git 설정에 무의존). **절대 `git add -A`를 하지 않음**(사용자의 dirty/untracked 파일을 몰래 스테이징하지 않기 위한 명시적 결정) — 워크트리는 base ref만 있으면 되므로 빈 커밋으로 충분. 커밋 후 HEAD 재검증 실패 시 throw.
  - `remove(task): Promise<WorktreeResult>` — non-git이면 재귀 삭제, git이면 `git worktree remove`.
  - `safeWorktreePath(value: string): string` — `.connect-code/worktrees/` 하위로만 경로를 허용하는 경계 검사(`..` 탈출 차단, 관리 루트 자체도 거부 — 손상된 태스크 저장소가 루트를 가리키면 fallback cleanup이 모든 워크트리를 재귀 삭제할 위험 방지).
  - private `verifyManagedRoot(): Promise<void>` — `.connect-code`와 `.connect-code/worktrees`의 realpath가 워크스페이스 realpath 하위인지 확인(심볼릭 링크로 관리 루트를 밖으로 빼돌리는 조작 차단).
  - private `useGit(): Promise<boolean>` — `git rev-parse --show-toplevel` 성공이면 true; 실패 시 `allowNonGit`이면 false(디렉터리 폴백); 아니면 `git init`을 직접 실행해 부트스트랩 후 재확인, 그래도 실패하면 false(Plan 64 RC-1/RC-2 — non-git 워크스페이스가 MULTI-EDIT 모드를 "직접 편집도 금지, 위임도 실패"의 데드락에 빠뜨리지 않게).
- `disabledHooksPath(): string` — Windows는 `"NUL"`, 그 외는 `"/dev/null"`(git hooks를 이식 가능하게 비활성화하는 `core.hooksPath` 값).
- `ensureConnectCodeGitignore(workspaceRoot): Promise<void>` — `.connect-code/.gitignore`에 `*` 한 줄을 써서 디렉터리 전체를 자기-무시(self-ignoring)하게 만듦(Plan 89). 워크트리/커밋이 생기기 **전**에 호출되어야 이후 어떤 `git add .`도 `.connect-code/worktrees/*`를 embedded git repo로 스테이징(경고와 함께 merge/stash/subtree를 오염)하지 않는다. best-effort(절대 throw 안 함).
- `ensureRootGitignoreEntry(workspaceRoot): Promise<void>` — 워크스페이스 **루트** `.gitignore`에도 `.connect-code/` 항목을 보장(Plan 93). `ensureConnectCodeGitignore`(nested 자기무시)만으로는 놓치는 두 경우 — ① 워크트리 생성 전에 이미 여러 스토어가 세션/plan/undo 파일을 써서 nested guard 생기기 전에 커밋될 수 있음, ② 일부 도구는 루트 `.gitignore`만 읽음 — 를 보완. `CONNECT_CODE_WHOLE_DIR_RE`로 이미 전체-디렉터리 패턴이 있으면 스킵하는 idempotent 처리. best-effort.
- `isGitRepository(workspaceRoot): Promise<boolean>` — `git rev-parse --show-toplevel` 성공 여부.
- `workspaceLacksCommittedSource(workspaceRoot): Promise<boolean>` — non-git이거나, HEAD가 없거나, HEAD가 추적하는 파일이 0개면 true(Plan 65 RA-1). true면 `/plan-execute`/`/goal`이 MULTI-EDIT를 EDIT로 미리 강등해야 함(서브에이전트 워크트리가 전부 빈 상태로 생성되는 것을 예방).
- `interface WorktreeSourcePreflight { ok: boolean; reason?: "empty-head-with-untracked"; untrackedSample?: string[]; message?: string }`
- `checkWorktreeSourcePreflight(workspaceRoot): Promise<WorktreeSourcePreflight>` — "커밋된 소스 없음" 함정을 `multi_agent`/`delegate_task` 호출 **직전** 마지막으로 탐지(모델이 모드-레벨 체크를 우회해도 여기서 걸림, Plan 106 R-3). git이고 HEAD 추적 파일이 있으면 `ok:true`; 그 외(non-git/headless/0-tracked)는 untracked 파일 목록을 모아 하나라도 있으면 `ok:false`+상세 안내(git add/commit 또는 EDIT 모드 권고), untracked도 없으면(진짜 빈 워크스페이스, 처음부터 파일을 만드는 것은 정당) `ok:true`.

**로직 설명**: `create()`의 단계 순서(gitignore → base commit → 잔재 정리 → worktree add)는 각기 다른 실패 모드를 예방하도록 설계됐다 — gitignore가 커밋보다 먼저 있어야 이후 어떤 `git add .`도 워크트리를 오염시키지 않고, base commit이 없으면 `worktree add`가 참조할 ref가 없어 실패하며, 잔재 정리가 없으면 (태스크 제목에서 파생되는) 동일 브랜치/경로의 재시도가 "already exists"로 실패한다. `safeWorktreePath`/`verifyManagedRoot`는 손상된 태스크 저장소나 심볼릭 링크 조작이 삭제 로직을 워크스페이스 밖(또는 관리 루트 자체)까지 확장시키는 것을 막는 이중 방어다. `ensureConnectCodeGitignore`/`ensureRootGitignoreEntry`는 서로 보완적 — 전자는 `.connect-code/` 자신 안의 자기무시 파일(nested 도구에도 안전), 후자는 실제로 대부분의 도구/사람이 보는 루트 파일에 두 번째 커버리지를 더한다(둘 다 idempotent + best-effort). `checkWorktreeSourcePreflight`와 `workspaceLacksCommittedSource`는 같은 "빈 HEAD" 함정을 다른 시점에서 검사하는 짝이다 — 후자는 `/plan-execute`/`/goal`이 모드 자체를 미리 강등할지 판단하는 이른 체크, 전자는 그 체크를 우회한 직접 도구 호출까지 잡아내는 마지막 방어선이다.

### `src/engine/runtime/WorkerHeartbeat.ts`

**역할**: 부모(오케스트레이터)와 자식(CLI 서브에이전트 워커) 간 liveness(생존) 신호 프로토콜. 자식은 heartbeat 파일을 주기적으로 원자적 기록하고, 부모(`SubagentRunner.runCliWorker`)는 이를 읽어 워커가 실제로 살아있는지·진행 중인지 판단하는 상태 머신 어휘와 순수 유틸리티를 제공. 능동적 모니터링 루프 자체는 여기 없고 `SubagentRunner.ts`가 소비한다.

**주요 export**:
- `type WorkerHeartbeatState = "ready" | "running"`
- `interface WorkerHeartbeatFile { workerInstanceId, pid, parentPid?, state, sequence, timestamp }`
- `heartbeatPathFor(logDir: string): string` — `<logDir>/heartbeat.json`.
- `interface WorkerHeartbeatHandle { stop: () => void }`
- `startWorkerHeartbeat(env = process.env): WorkerHeartbeatHandle` — **자식 측** API, CLI 시작 근처에서 1회 호출. `CONNECT_CODE_WORKER_INSTANCE_ID`/`CONNECT_CODE_LOG_DIR` env가 없으면 no-op 핸들 반환(일반 CLI 실행에는 영향 없음 — 이 두 env는 `SubagentRunner.cliWorkerLifecycle`이 서브에이전트를 스폰할 때만 설정). 있으면 즉시 `"ready"` 1회 기록 후 `CONNECT_CODE_HEARTBEAT_INTERVAL_MS`(기본 20000ms) 간격으로 `"running"` 기록(임시파일+rename의 원자적 쓰기, unref된 타이머). `stop()`으로 타이머 정지.
- `readWorkerHeartbeat(logDir): Promise<WorkerHeartbeatFile | undefined>` — **부모 측** best-effort 읽기. 파일 없음/파싱 실패/필수 필드 없음이면 undefined(절대 throw 안 함 — 자식이 아직 안 썼거나 rename 도중인 것은 정상적인 일시 상태).
- `type WorkerLivenessState = "starting" | "running" | "alive-idle" | "suspected-hung" | "terminating" | "exited" | "orphaned" | "unknown"`
- `type WorkerFailureReason = "worker_never_started" | "worker_heartbeat_lost" | "worker_idle_hung" | "worker_wall_timeout" | "worker_abandoned" | "supervised_budget_exhausted"`
- `interface WorkerLivenessSnapshot { taskId, livenessState, pid?, workerInstanceId, startedAt?, lastProbeAt, lastHeartbeatAt?, lastActivityAt?, elapsedMs, failureReason?, detail? }`
- `type WorkerProgressCallback = (snapshot: WorkerLivenessSnapshot) => void`
- `class WorkerLivenessError extends Error` — `readonly reason: WorkerFailureReason` 필드를 추가해, 어떤 데드라인이 발동했는지 문자열 매칭 없이 타입으로 구분 가능하게 함(Plan 116 F-5가 이를 이용해 재시도 불가 사유를 판별).
- `interface WorkerLivenessOptions { workerStartTimeoutMs, heartbeatIntervalMs, heartbeatTimeoutMs, workerIdleTimeoutMs, workerTimeoutMs, killGraceMs }`
- `DEFAULT_WORKER_LIVENESS: WorkerLivenessOptions` — `{30000, 20000, 60000, 600000(10분), 1800000(30분), 15000}`.
- `latestActivityMtime(logDir, worktreePath): Promise<number | undefined>` — heartbeat 파일을 제외한 `exec-*.jsonl`들과 `<worktree>/.connect-code/report.json` 중 가장 최근 mtime. per-probe git diff보다 저렴한 "진행 있었나" 근사치.
- `formatLivenessSummary(snapshot): string` — `"running · heartbeat 8s ago · activity 42s ago · elapsed 3m"` 형태의 1줄 요약(+failureReason/detail 있으면 덧붙임). CLI `[agent]` 라인과 `agentStatus` 이벤트 `detail`에 쓰임.

**로직 설명**: 파일 상단 주석이 이 모듈의 존재 이유를 명시한다 — 이전에는 부모가 자식 워커의 생존을 OS 프로세스 존재 여부(불안정)나 실행 로그 기록(로깅이 꺼져 있거나 provider 호출이 길면 조용함)으로만 판단해, 멎었거나 죽은 워커가 정상적으로 오래 걸리는 워커와 구분되지 않았다. heartbeat 파일은 모델 출력/실행 로깅 설정과 완전히 독립적으로 자식이 직접 쓰므로 그런 설정에 좌우되지 않는 신뢰 가능한 신호다. 이 파일 자체는 프로토콜(파일 경로, 원자적 쓰기, 파싱)과 순수 유틸리티(포맷팅, mtime 조회)만 제공하고, 실제 판정 로직(probe timer, 데드라인별 상태 전이, `beginAbandon`)은 `SubagentRunner.ts`의 `runCliWorker`가 구현한다 — 즉 이 파일은 "어휘와 프로토콜", `SubagentRunner.ts`는 "그 어휘를 쓰는 상태 머신"이라는 역할 분담이다.

### `src/engine/runtime/WorkerTaskStore.ts`

**역할**: `delegate_task`(및 background 경로)가 만드는 `WorkerTaskRecord`의 영속 저장소(`worker-tasks.json`). 상태 갱신, rehydration lease, 오래된/고아 레코드 정리를 제공.

**주요 export**:
- `interface WorkerTaskOutput { timestamp, text }`
- `interface WorkerTaskRecord { id, title, prompt, status, createdAt, updatedAt, completedAt?, staleAt?, result?, error?, outputs, agentId?, agentTaskId?, rehydrateLeaseUntil? }` — `status`: `"pending"|"running"|"completed"|"staged"|"failed"|"stopped"|"cancelled"`. `"staged"`(Plan 117 F-09)는 워크트리만 준비되고 실제 워커는 안 돈 상태로, `MultiEditTaskStatus`의 동명 상태와 같은 의미. `agentTaskId`는 `ParallelAgentTask`로의 정방향 링크. `rehydrateLeaseUntil`은 A-H02 재구동 lease 만료 시각.
- `interface WorkerTaskCreateOptions { status?, staleTimeoutMs?, agentId?, initialOutput?, agentTaskId? }`
- `class WorkerTaskStore`
  - `constructor(private filePath = defaultWorkerPath())`
  - `list(): Promise<WorkerTaskRecord[]>` — 파일 없으면 `[]`, 손상 시 throw.
  - `create(title, prompt, options = {}): Promise<WorkerTaskRecord>` — id 발급, `staleTimeoutMs` 있으면 `staleAt` 계산, `initialOutput` 있으면 첫 output으로 시딩.
  - `appendOutput(id, text): Promise<WorkerTaskRecord | undefined>` — output push, status가 pending이면 running으로 승격.
  - `stop(id)` / `cancel(id)` — status만 전환.
  - `findByEitherId(id): Promise<WorkerTaskRecord | undefined>` — 기본 id(`worker-...`) 또는 링크된 `agentTaskId`(`agent-...`) 아무 쪽으로든 조회 — `delegate_task(background=true)`가 반환한 두 식별자 중 아무거나 받는 도구를 위함.
  - `getById(id): Promise<WorkerTaskRecord | undefined>`
  - `update(id, mutate: (task) => void): Promise<WorkerTaskRecord | undefined>` — 파일 락 하에서 mutate 콜백 실행 + `updatedAt` 갱신.
  - `tryClaimForRehydrate(id, leaseMs, now = new Date()): Promise<boolean>` — A-H02 CAS 스타일 lease: 활성 lease가 있으면 false, 없거나 만료됐으면 새 lease를 걸고 true. 파일 락 하에서 실행되어 여러 호스트/겹치는 재시작 패스가 같은 워커를 중복 재구동하지 못하게 한다.
  - `evictStale(now = new Date()): Promise<{failed, dropped, total}>` — `staleAt`이 지난 레코드 중 running/pending은 failed로 정착(reap 사유 기록), 이미 terminal이던 건 드롭.
  - `recoverOrphanedRunning(maxAgeMs, now = new Date(), agentStorePath?): Promise<number>` — `updatedAt`이 `maxAgeMs`보다 오래된 running/pending을 failed로 전환(호스트 재시작 복구용). `agentStorePath`가 주어지면 링크된 `ParallelAgentTask`도 failed로 동기화(순환 의존을 피하려 `ParallelAgentCoordinator.js`를 동적 import).
  - `saveTask(task): Promise<void>` — 같은 id의 기존 레코드를 제거 후 맨 앞에 unshift, 최근 200개로 절단(무한 성장 방지).
  - `saveAll(tasks): Promise<void>` — `writeJsonAtomic`, 권한 오류 시 휘발성 폴더(`volatileFallbackOrThrow`, 1.8.0 S3a)로 재시도. 기본 경로는 `workspaceStatePaths(process.cwd()).workerTasks`.

**로직 설명**: `tryClaimForRehydrate`(누가 지금 이 레코드를 재구동할지에 대한 원자적 합의)와 `evictStale`/`recoverOrphanedRunning`(시간 기준으로 죽은 레코드를 청소하는 스윕)은 역할이 명확히 다르다. `recoverOrphanedRunning`이 `ParallelAgentCoordinator.js`를 정적 import 대신 동적 import하는 것은 두 스토어 모듈 간 순환 의존을 피하기 위한 의도적 선택으로 보인다. 최근 200개 캡은 오래 쓰는 워크스페이스에서 파일이 무한히 커지는 것을 막는다.

### `src/engine/runtime/MergeCoordinator.ts`

**역할**: 완료된 병렬 서브에이전트 태스크들의 write-scope를 비교해 충돌 없이 병합 가능한 태스크(ready)와 충돌 그룹을 계산하고, 의존성을 존중하는 결정적 병합 순서를 산출하는 순수 계산 모듈. `MultiEditOrchestrator.buildMergePlan`, `SubagentRunner.runMany`/`runManySupervised` 세 호출부가 충돌 판정 로직을 공유하는 단일 지점이다.

**주요 export**:
- `interface MergeConflict { leftTaskId, rightTaskId, path }`
- `interface MergePlan { readyTaskIds: string[]; conflicts: MergeConflict[]; mergeOrder: string[]; conflictGroups: string[][] }` — `mergeOrder`는 ready 태스크에 대해 `dependsOn`을 존중하는 안정 위상정렬 결과(입력 순서를 tiebreak로 사용), `conflictGroups`는 겹치는 write-scope로 연결된 태스크들의 연결요소(각 그룹 내부는 입력 순서로 정렬) — 그룹별로 순차/수동 해결이 필요함을 나타낸다.
- `class MergeCoordinator`
  - `plan(tasks: ParallelAgentTask[]): MergePlan` — `status==="completed"`인 태스크만 대상으로 삼는다. 모든 쌍에 대해 write-scope 겹침(`firstOverlap`)을 검사해 겹치는 태스크 id 집합을 `conflicted`로 마킹 → 겹치지 않는 태스크가 `readyTaskIds` → ready 태스크는 `topoOrder`로 `mergeOrder` 산출 → conflicted 태스크는 `conflictComponents`(union-find)로 `conflictGroups` 산출.

**로직 설명**: 공개 API는 `plan()` 하나뿐이고 나머지(`topoOrder`, `conflictComponents`, `firstOverlap`)는 모듈 비공개 헬퍼다. `topoOrder`는 DFS 기반 안정 위상정렬로, `dependsOn`이 가리키는 대상이 주어진 태스크 집합 밖이면 무시하고(그 의존성은 병합 후보가 아니므로 순서에 영향 없음), 사이클이 있으면 무한루프 대신 `placed` 체크로 자연 종료(남은 입력 순서로 폴백)한다. `conflictComponents`는 경로압축 없는 단순 union-find로 겹치는 태스크들을 연결요소로 묶는다. `firstOverlap`은 두 write-scope 경로가 동일하거나 한쪽이 다른 쪽의 하위 경로(`a === b || a.startsWith(b+"/") || b.startsWith(a+"/")`)면 충돌로 보고 더 짧은(상위) 경로를 반환한다. 이 클래스는 `ParallelAgentTask` 셰이프만 입력받으므로, `MultiEditOrchestrator`는 자신의 `MultiEditTask`를 임시 `ParallelAgentTask`로 변환해 호출하고(worktreePath는 빈 문자열, branchName은 `connect-medit/<id>`), `SubagentRunner`는 실제 실행 결과 태스크를 그대로 넘긴다 — 두 호출부의 "완료"의 의미(각각 completed-or-accepted, completed-or-accepted-supervised)가 다르므로 호출 전에 이미 대상 필터링이 끝나 있어야 한다는 점에 유의.

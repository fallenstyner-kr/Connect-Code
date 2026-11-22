# Ultrawork / Multi-Edit 루프 로직 (/ultrawork, /ulw, /uw)

## 개요

`/ultrawork`는 하나의 목표(objective)를 여러 개의 독립적인 파일/작업 단위로 쪼개어, 각각을 **격리된 git worktree 안에서 병렬 sub-agent로 실행**한 뒤 결과를 병합하는 고처리량 오케스트레이션 루프다. 사용자가 보는 이름은 "ultrawork"지만, 실제 실행 엔진은 전적으로 **"multi-edit"** 시스템이다 — `/ultrawork`·`/ulw`·`/uw`·`ultrawork:` 는 모두 내부적으로 `multi-edit start "<objective>"` 로 라우팅된다. 별도로 존재하는 `"ultrawork"` **workflow kind**는 실행 로직이 아니라, multi-edit plan을 `/workflow list|resume`에서 볼 수 있게 하는 **얇은 가시성(visibility) 래퍼 레코드**일 뿐이다(아래 "진입점" 절에서 코드로 확정).

핵심 파일:
- 진입/라우팅: `src/ui/slashCommands/SlashCommandRegistry.ts`
- plan 상태 관리: `src/engine/runtime/MultiEditOrchestrator.ts`, `MultiEditStore.ts`, `MultiEditPrompt.ts`
- 병렬 실행 엔진: `src/engine/tools/impls/extraTools.ts`(`multi_agent`/`apply_agent_merge` 툴), `SubagentRunner.ts`, `WorktreeManager.ts`
- 병합: `src/engine/runtime/MergeCoordinator.ts`, `SubagentRunner.ts`(`applyAgentBranchMerges`)
- 가시성 래퍼: `src/engine/runtime/WorkflowStore.ts`

---

## 진입점 및 이름 매핑

### 1) 매직 키워드 (슬래시 없는 자연어)

`SlashCommandRegistry.ts`의 `MAGIC_KEYWORDS` 배열이 자연어 입력을 기존 슬래시 명령으로 매핑한다.

- **공백형** `ultrawork <목표>` / `ulw <목표>` / `uw <목표>` (`:169`):
  ```ts
  { id: "ultrawork", spawn: true, match: spaceKeyword(["ultrawork","ulw","uw"],
    (o) => ({ name: "multi-edit", args: `start "${o.replace(/"/g, "'")}"` })) }
  ```
- **콜론형** `ultrawork: <목표>` (`:174`, Plan 103 F-2): 동일하게 `{ name: "multi-edit", args: start "..." }`로 매핑. 단 짧은 별칭 `ulw`/`uw`는 공백형 전용.

즉 세 별칭·두 형태(공백/콜론) 모두 목표 문자열을 큰따옴표로 감싸 `multi-edit start`의 인자로 넘긴다. 목표 안의 `"`는 `'`로 치환해 인자 파싱이 깨지지 않게 한다.

- **워커 컨텍스트 가드** (`:208~217`, `parseMagicKeyword`): `spawn: true` 키워드는 sub-agent(워커) 프로세스 안에서는 무시된다(`CONNECT_CODE_AGENT_DEPTH > 0`). 재귀적 자기 실행 방지.
- **오탐 방지** (`:223`, `WORKFLOW_KEYWORD_PREFIXES = ["ultra","ral","autopilot","prd","omc"]`): `ultrawork:` 처럼 등록 키워드를 잘못된 형태로 쳤거나 존재하지 않는 `ultracode:` 같은 입력을, 조용히 채팅으로 흘려보내지 않고 "등록되지 않은 워크플로 키워드" 에러로 크게 실패시키기 위한 접두사 목록이다(`detectUnregisteredWorkflowKeyword`). 짧은 별칭 `ulw`/`uw`는 이 접두사에 걸리지 않는다 — 그래서 QA v60 이전에는 `ulw:`가 라우팅도 경고도 없이 채팅으로 샜고, 지금은 콜론 형태가 공백 형태와 함께 라우팅된다.

### 2) 슬래시 명령

- `/ultrawork <objective>` (`:854~865`): 핸들러가 목표를 검증한 뒤 곧바로 `multiEditHandler(\`start "${objective}"\`, context)` 호출. "ultrawork 키워드의 슬래시 형태이며 라우팅이 동일"하다고 주석에 명시(`:853`).
- `/multi-edit start "objective"` (`:846~851`): 같은 `multiEditHandler`를 직접 호출.

### 3) 최종 수렴점

위 모든 경로는 결국 **`multiEditHandler`**(`:4918`)의 `command === "start"` 분기(`:5021`)로 수렴한다. 이 핸들러가 이 루프의 실질적 진입 지점이다.

### 4) "multi-edit" kind vs "ultrawork" kind — 이 문서의 핵심 질문 (코드로 확정)

**결론: `"ultrawork"` kind는 별도 오케스트레이션 레이어가 아니라, 실제 multi-edit plan을 감싸는 얇은 가시성 래퍼 레코드다.**

근거 1 — 래퍼 생성 (`multiEditHandler` start 분기, `:5040~5052`, Plan 118 F-13):
```ts
const uwStore = resolveWorkflowStore(context);
const existingUw = (await uwStore.listBySession(context.session.id))
  .find((w) => w.kind === "ultrawork" && w.links?.multiEditId === plan.id);
if (!existingUw) {
  const uwWf = await uwStore.create(context.session.id, "ultrawork", plan.objective, ["orchestrate"]);
  uwWf.links = { ...uwWf.links, multiEditId: plan.id };   // 실제 multi-edit plan에 링크
  const orchStage = uwWf.stages.find((s) => s.name === "orchestrate");
  if (orchStage) orchStage.status = "running";
  await uwStore.save(uwWf);
}
```
- `WorkflowStore`에 `kind: "ultrawork"` 레코드를 하나 만들고, `links.multiEditId`로 **진짜 실행 주체인 multi-edit plan에 연결**만 한다.
- 스테이지는 `["orchestrate"]` 하나뿐 — 실제 태스크/실행 상태는 전부 multi-edit plan(`MultiEditStore`) 쪽에 있다.
- 주석이 목적을 명시: *"previously multi-edit/ultrawork used MultiEditStore only, invisible to /workflow"* — 즉 순수하게 `/workflow list|resume`에서 보이게 하려는 용도.
- `links.multiEditId`로 dedupe → start를 재실행해도 래퍼가 중복 생성되지 않음. `/ultrawork`, `ultrawork/ulw/uw` 키워드, `/multi-edit start` 모두 이 한 곳을 지난다.

근거 2 — resume가 multi-edit로 그대로 위임 (`:1974~1982`, Plan 118 F-13):
```ts
if (sub === "resume" && wf.kind === "ultrawork" && wf.links?.multiEditId) {
  wf.status = "active";
  await store.appendEvidence(wf, "resume", `Resuming linked multi-edit ${wf.links.multiEditId} ...`);
  await store.save(wf);
  context.session.currentMultiEditId = wf.links.multiEditId;
  await context.sessions.save(context.session);
  return multiEditHandler("resume", context);   // ← 실제 재개는 multi-edit가 수행
}
```
`/workflow resume`가 ultrawork 레코드를 만나도, 세션의 `currentMultiEditId`를 링크된 plan으로 세팅하고 `multiEditHandler("resume")`에 그대로 넘긴다. ultrawork 레코드 자체는 아무 실행도 하지 않는다.

`WorkflowKind` 타입 정의(`WorkflowStore.ts`)에도 `"ultrawork"`가 `autopilot|ralph|team|ralplan|ultraqa|ultragoal|ultrawork|prd` 중 하나로 포함되어 있어, 다른 워크플로들과 동일한 "가시성/재개 레코드" 계열임을 보여준다.

> 정리: **kind="multi-edit"(정확히는 `MultiEditStore`의 plan) = 실제 오케스트레이션 상태. kind="ultrawork"(WorkflowStore 레코드) = 그 plan을 `/workflow`에 노출하고 resume 진입점을 제공하는 얇은 래퍼.** 두 가지가 헷갈리기 쉬우나, 실행 로직은 100% multi-edit 쪽이다.

---

## Plan 생성 (분할)

분할의 실제 주체는 **LLM(오케스트레이터 역할)**이며, 결정론적 코드가 목표를 쪼개는 것이 아니다. 흐름:

1. **plan 레코드 생성** (`multiEditHandler` start, `:5021~5058`):
   - `MultiEditStore.create(sessionId, objective, verifierCommand, orchestrationMode)`로 빈 태스크의 `MultiEditPlan`(status `"planning"`)을 만든다(`MultiEditStore.ts:181`). 이미 태스크가 있는 활성 plan이 있으면 거부(resume/clear 유도), 태스크가 0인 "mode 설정 캐리어" plan은 재사용.
   - `session.currentMultiEditId`에 plan id 저장, ultrawork 래퍼 레코드 생성(위 참조).
   - `plan.pendingStartCheck = true` 설정(Plan 107 F-3, no-op 검사용).
   - 반환: `{ kind: "run", prompt: buildMultiEditStartPrompt(plan, settings) }` — 즉 다음 턴에서 LLM이 이 프롬프트로 실행된다.

2. **오케스트레이터 시스템 프롬프트** (`MultiEditPrompt.ts:buildMultiEditSystemPrompt`, `autoDelegate` 기본 true):
   - "당신은 MULTI-EDIT 모드이며 오직 오케스트레이터로만 행동한다", "모든 구현을 sub-agent에 위임하라"고 지시.
   - **직접 편집/실행 차단**: `write_file`/`edit_file`/`patch_file`, `bash`/`program`/`test` 실행이 이 모드에서 막힌다(주석 `:32~33`). 분석용 `read_file`/`grep`/`glob`만 허용. → 모델이 직접 파일을 고치는 대신 반드시 위임하게 강제.
   - 예외: git 미초기화 워크스페이스에서 `git init` 한 번은 직접 허용(부트스트랩).

3. **start 프롬프트** (`buildMultiEditStartPrompt`, `:56`): 목표를 독립 태스크로 분해하고, 태스크마다 title/objective/write_scope/acceptance/depends_on을 지정해 `multi_agent(start=true)`(병렬) 또는 `delegate_task`(단일 전문 에이전트)로 실행하라고 지시. 최대 태스크 수 = `multiEdit.maxAgents`. 서로 겹치지 않는 write_scope를 선호하되 겹침도 허용(격리된 worktree라 런타임 충돌 불가, 병합 시 검출).

4. **no-op 가드** (Plan 107 F-3, `checkMultiEditStartNoOp` `:5112`, `buildMultiEditNoOpRetryPrompt`): start 턴이 툴을 하나도 호출하지 않고 분해를 "말로만" 서술했다면(태스크 0개 launch), 강제 툴 호출 프롬프트로 한 번 재시도하고, 그래도 실패하면 plan을 `failed`로 마크.

실제 태스크 등록은 LLM이 부른 `multi_agent` 툴 안에서 이뤄지고, 그 결과가 `MultiEditOrchestrator.recordLaunch`(`MultiEditOrchestrator.ts:102`)를 통해 plan에 미러링된다. `recordLaunch`는 전체 그래프에 대해 `sanitizeMultiEditDependencies`(`:30`)로 자기참조·dangling·사이클 의존성을 정리(Kahn 알고리즘)해 데드락을 방지한다.

---

## 병렬 실행

실제 병렬 실행 엔진은 `extraTools.ts`의 **`multi_agent` 툴**(`:670`)이다. `start=true`일 때의 흐름:

1. **프리플라이트** (`:704~709`): `checkWorktreeSourcePreflight`(`WorktreeManager.ts:260`). worktree는 HEAD에서 분기하므로, 커밋된 소스가 없으면(non-git / HEAD 없음 / tracked 0개인데 untracked 파일 존재) 모든 worktree가 비어 sub-agent가 헛돈다 → 여기서 막고 "먼저 커밋하거나 EDIT 모드 사용" 안내.
2. **한도 체크** (`:689`): 태스크 수 > `multiEdit.maxAgents`면 거부.
3. **태스크 레코드 생성** (`:722~746`): `ParallelAgentTaskStore`(`ParallelAgentCoordinator.ts:49`, 저장소 `.connect-code/agents.json`)에 각 태스크를 추가. 각 태스크는 브랜치 `connect-agent/<slug>`, worktree 경로 `.connect-code/worktrees/<slug>`를 가진다. `depends_on`은 입력 id/title → 실제 store id로 리맵.
4. **multi-edit 미러링** (`:750~769`): multi-edit 모드면 `MultiEditOrchestrator.recordLaunch`로 plan에 태스크 반영(→ `/multi-edit status`·UI 카드·autoResume에 노출).
5. **재실행 루프 가드** (`:777~801`, `MAX_MULTI_AGENT_LAUNCHES`): 오케스트레이터가 "워킹트리를 확인 → 아무것도 없음(결과는 에이전트 브랜치에 있음) → 같은 작업 재launch"를 반복하는 루프를 감지해 중단시키고 병합 안내.
6. **lifecycle 선택** (`:842~844`):
   - `context.settings && context.secrets` 있으면 → **`cliWorkerLifecycle`**: worktree 안에서 실제 `node cli.js run <objective>` 서브프로세스를 띄워 AI 워커를 돌린다.
   - 없으면 → **`worktreeBackedLifecycle`**: `OBJECTIVE.md`만 스테이징하고 워커는 돌지 않음 → 결과 status `"worktree_ready"`(= plan에선 `"staged"`, 실제 작업 아님).
7. **실행** (`SubagentRunner`):
   - **parallel 모드** — `runMany`(`SubagentRunner.ts:162`): 의존성 없으면 `Promise.all`로 전부 동시 실행. 의존성 있으면 `runWithDependencies`(`:174`)로 웨이브 실행(의존성이 충족된 태스크 배치를 launch → 대기 → 반복). 사이클/선행 실패 시 남은 태스크를 failed 처리.
   - **supervised(=focused) 모드** — `runManySupervised`(`:209`): 같은 웨이브 스케줄링이되, 각 태스크는 `runSupervisedTask`(`:239`)로 "실행 → report.json 읽기 → 검토 → 미흡하면 fix 노트와 함께 같은 worktree 재실행"을 `maxReviewRounds`까지 반복하고 accept/fail 결정. 환경성 워커 장애(heartbeat 상실/유휴 hang/미기동/유기)는 `NON_RETRYABLE_WORKER_FAILURES`(`:416`)로 즉시 fail(리뷰 라운드 낭비 방지).
8. **worktree 격리** (`WorktreeManager.ts`, lifecycle `prepare`에서 태스크마다 호출):
   - `git worktree add -B <branch> <path> HEAD`(`:53`)로 태스크별 격리 체크아웃 생성. 재시도 대비 idempotent(디렉터리 삭제 + `worktree prune` + `-B`).
   - 빈 repo면 `ensureBaseCommit`으로 빈 커밋 생성(사용자 파일을 `git add`하지 않음 — 비밀/미완성 작업 유출 방지).
   - non-git이고 `allowNonGit`이면 평범한 디렉터리로 폴백(자동 병합 불가). git 없으면 `git init`으로 부트스트랩(Plan 64 RC-1/2, multi-edit 데드락 방지).
   - `.connect-code/`는 `ensureConnectCodeGitignore`로 통째 무시 처리(worktree/로그/세션이 커밋되어 병합을 오염시키는 것 방지). `safeWorktreePath`가 경로 이탈/심볼릭 이탈 차단.
9. **워커 서브프로세스** (`cliWorkerLifecycle`의 `execute`, `:464~534`): `OBJECTIVE.md` 기록 후 `node cli.js run`을 worktree에서 실행. 환경변수로 `CONNECT_CODE_AGENT_DEPTH+1`(`MAX_AGENT_DEPTH=1` → 재귀 spawn 금지), `PLAN_FIRST=false`, `MULTI_EDIT_ENABLED=false`(자식은 EDIT 모드로 직접 편집), 스코프별 로그 디렉터리, git 신원 등을 주입. 실행 후 `commitWorktreeChanges`(`:546`)로 `.connect-code/` 외의 실제 변경만 에이전트 브랜치에 커밋(마커 `connect-code agent result`).

> **BackgroundTaskQueue / BackgroundWorker 관련 주의**: 이 두 파일은 `/ultrawork`의 동기 `multi_agent` 경로가 쓰지 않는다. `getBackgroundTaskQueue`는 `delegateTaskTool.ts`(백그라운드 위임)와 `BackgroundWorker.ts`에서만 사용된다(확인: `grep getBackgroundTaskQueue`). `/ultrawork`의 병렬성은 `SubagentRunner`의 `Promise.all`/의존성 웨이브가 제공하며, `BackgroundTaskQueue`(용량 제한 FIFO in-process 큐)+`BackgroundWorker`는 별개의 fire-and-forget 백그라운드 위임 표면을 뒷받침한다. 상세는 `explan/06-engine-runtime/04-multiedit-parallel.md` 참고.

---

## 병합 (Merge)

병합 후보와 충돌은 **`MergeCoordinator.plan(tasks)`**(`MergeCoordinator.ts:26`)가 계산한다:
- 완료된 태스크들의 write_scope를 **쌍별로 겹침 검사**(`firstOverlap`, 접두 경로 포함) → 겹치면 `MergeConflict`.
- 충돌에 안 걸린 태스크 = `readyTaskIds`(병합 가능). `mergeOrder` = `dependsOn`을 존중하는 안정적 위상 정렬(의존 태스크가 선행 위에 올라오도록). `conflictGroups` = 충돌 그래프의 연결 요소(union-find)로, 순차 수동 해결이 결정론적이 되게 그룹핑.

**병합 정책은 오케스트레이션 형태에 따라 둘로 갈린다**(`extraTools.ts` multi_agent, `MultiEditPrompt.ts` mergeGuidance):

- **PARALLEL("완전 병렬")** (`:914~927`): `multiEdit.applyMergeOnAccept`가 켜져 있고 ready 브랜치가 있으면 **`applyAgentBranchMerges`**(`SubagentRunner.ts:601`)로 워킹트리에 **자동 병합**. 안전 게이트: git repo이고 워킹트리가 깨끗할 때만, 브랜치별 `git merge --no-ff --no-edit`, 충돌 시 `merge --abort`로 되돌리고 수동 병합용으로 보고. 존재하지 않는 브랜치(non-git 폴백)는 `missing`으로 구분 보고. 이후 `MultiEditOrchestrator.recordResults`(`:140`)로 plan에 반영.
- **SUPERVISED("메인 에이전트"/focused)** (`:866~904`): **자동 병합 없음**. sub-agent 결과는 각자 에이전트 브랜치에 남고, 메인 에이전트가 태스크별 report를 검토한 뒤 **`apply_agent_merge`** 툴(`:956`)을 `{ task_ids: [...] }` 또는 `{ all: true }`로 명시 호출해 승인한 것만 통합. `recordSupervisedResults`(`:181`)로 반영.

plan 정착(`recordResults`/`recordSupervisedResults`): 충돌 있으면 → `paused`(사용자 검토), 실패 태스크 있으면 → `paused`(재시도), staged만 있으면 → `paused`(실제 작업 없음), 전부 깨끗하면 → `completed`. `buildMergePlan`(`:348`)이 `mergePlan` 배열을 실제 적용 순서(ready는 mergeOrder, 충돌은 그룹) 그대로 정렬해 저장.

---

## 상태 영속화 및 resume

세 개의 저장소가 관여한다:

- **`MultiEditStore`** (`.connect-code/multi-edit.json`, `MultiEditStore.ts`): 실제 오케스트레이션 상태 = `MultiEditPlan`(objective, tasks[], status, mergePlan, orchestrationMode, launchCount, events). 파싱 실패 시 손상 파일 백업 후 재시작(`listForWrite`). 시작 시 `reconcileStaleInFlight`(`:168`)로 프로세스가 죽어 in-flight로 남은 plan을 `paused`로 강등.
- **`ParallelAgentTaskStore`** (`.connect-code/agents.json`, `ParallelAgentCoordinator.ts`): 에이전트별 태스크 레코드(브랜치, worktree, liveness/pid/heartbeat, status). `recoverStaleAgents`(오래된 pending/running 회수), `reconcileOrphaned`(죽은 pid 확정 시 failed).
- **`WorkflowStore`** (`WorkflowStore.ts`): kind `"ultrawork"` 래퍼 레코드(`links.multiEditId`, orchestrate 스테이지). 실행 상태는 담지 않고 `/workflow list|resume` 노출과 resume 진입점만 제공.

**Resume 경로**:
- `/multi-edit resume`(`:5001`): plan을 `running`으로 되돌리고, "현재 태스크 상태를 검토해 launch 가능한 pending 태스크를 실행하거나, 전부 끝났으면 merge plan 생성 후 verify하라"는 `kind:"run"` 프롬프트를 반환(오케스트레이터 재개).
- `/workflow resume`(ultrawork 레코드, `:1974~1982`): `currentMultiEditId`를 링크된 plan으로 세팅한 뒤 위 `multiEditHandler("resume")`로 위임. → 두 경로가 같은 지점으로 수렴.

---

## 관련 파일 참조

- 병렬 실행/worktree/merge의 **상세 API**(함수·파라미터 단위): `explan/06-engine-runtime/04-multiedit-parallel.md` 참고.
- **autopilot / plan-execute / goal**도 이 하위 시스템 일부를 재사용한다:
  - `MultiEditOrchestrator`·`multi_agent`·`SubagentRunner`·`WorktreeManager`는 autopilot이 multi-edit 단계로 진입할 때 공유된다. 중복 설명은 `explan/loops/autopilot.md`를 참고.
  - `WorktreeManager.workspaceLacksCommittedSource`(`:224`)는 `/plan-execute`·`/goal`이 소스 미커밋 워크스페이스에서 MULTI-EDIT→EDIT로 다운그레이드할 때 쓰인다(자세한 건 각 루프 문서 참고).

---

## 실패/중단 시나리오

- **소스 미커밋**: 프리플라이트(`checkWorktreeSourcePreflight`)가 launch 전 차단, "커밋 먼저 or EDIT 모드" 안내.
- **start 턴 no-op**(분해를 말로만 서술, 툴 0회): 강제 툴 프롬프트로 1회 재시도 → 실패 시 plan `failed`(Plan 107 F-3).
- **재실행 루프**: `MAX_MULTI_AGENT_LAUNCHES` 초과 시 중단하고 "에이전트 브랜치에 있으니 병합 보고, EDIT 모드로 전환" 안내.
- **워커 환경 장애**(heartbeat 상실/유휴 hang/미기동/유기): `NON_RETRYABLE_WORKER_FAILURES` → 리뷰 라운드 소모 없이 즉시 fail.
- **supervised 리뷰 예산 초과**: `maxReviewRounds` 또는 `supervisedTotalTimeoutMs` 초과 → 해당 태스크 fail.
- **병합 충돌**: `MergeCoordinator`가 검출 → plan `paused`(사용자 검토). ready 브랜치만 부분 적용, 충돌 브랜치는 수동 병합용으로 남김.
- **태스크 실패 / 연속 실패**: plan `paused`. `/multi-edit retry <taskId>`(`SlashCommandRegistry.ts:5748`)로 pending 리셋 후 재개 — 리셋·`consecutiveFailures=0`·orchestration `running` 승격 뒤 `context.emit`으로 카드를 갱신하고 **`kind:"run"` 프롬프트를 반환**해 호스트가 런타임에 재주입한다(`:5778`). `maxConsecutiveAgentFailures` 초과 시 오케스트레이션 `paused`(`MultiEditOrchestrator.ts:257`).
  - **불변식(QA v56):** multi-edit의 드라이버는 프로그램 루프가 아니라 **모델 턴**이므로, 되돌리는 명령은 `kind:"run"`을 반환해야만 실제로 다시 돈다(`CliHarness.ts`·`SidebarChatProvider.ts`의 `slash.kind === "run"` 재주입 분기). 종전에는 `kind:"event"`만 반환해 레코드는 `running`인데 되돌린 task를 집어 갈 턴이 없었다 — `/plan-execute retry-phase`와 같은 좀비였다. `test/qa56-multi-edit-retry-drive.test.ts`가 구동·카드 갱신·거부 경로를 함께 건다.
- **staged-only**(secrets/settings 없어 워커 미기동): 병합할 실제 작업 없음 → plan `paused`.
- **호스트 중도 사망**: 시작 시 `reconcileStaleInFlight`(plan)·`recoverStaleAgents`/`reconcileOrphaned`(agents)가 정리.
- **readOnly 모드**: `start/pause/resume/clear/retry/cancel` 등 상태 변경 서브명령 거부(`:4925~4928`).
- **취소**: `/cancel`(활성 goal/plan/multi-edit 일괄 중단, `:1444~1460`) 또는 `/multi-edit cancel <taskId>`(개별 태스크; 전부 terminal이면 plan `paused`).

# Test Suite (test/)

**2026-11-08 데스크톱 BUG-019 · 022 · 024 시험(소스는 `Debug/qa-20261105-autonomous/fix/desktop-178.patch` 안):** `desktop/test/unit/qa1108-plan-query-no-change-card.test.ts` 는 가짜 단계 런타임으로 파일을 만든 계획 뒤 `/plan-execute status` · `list` · `graph` 의 끝 사건에 `changeSummary` 가 없는지(계획 실행 자체는 바꾼 파일을 싣는지) 본다. `qa1108-settings-reset-keeps-profiles.test.ts` 는 초기화가 `profiles` · `activeProfileId` · `desktop.recentWorkspaces` 를 남기고 나머지만 지우는지, 지운 개수에서 남긴 키 · 내부 버전을 빼는지, 사본 이름(`recovery/desktop-settings.reset-*.json`)과 내용을 본다. component `qa1108-settings-reset-wording.test.tsx` 는 설명이 프로필 · 최근 폴더를 남긴다고 말하고 완료 문구가 recovery 폴더와 파일 이름을 말하는지, `qa1108-panel-undo-updates-card.test.tsx` 는 진짜 대화 문맥 · 변경 패널 · 결과 카드로 패널 되돌리기 뒤 카드가 [다시 적용] 으로 바뀌는지(실패하면 그대로인지, 카드 단추 되돌리기는 종전과 같은지) 본다. 포장본 전후 시험은 `Report/qa1108-d3-desktop/15-d3.spec.ts`.

`qa166-streaming-safety`의 저장 경계 3건은 저장소64MiB/raw수집100MiB 조합에서 작은 출력 저장, 가림이 raw의3배보다 커지는 경우, consumer가 첫 조각을 받은 뒤 quota/disk 오류가 나는 경우의 stdout/stderr 종료를 검사한다. 초기 거부만 모사하는 시험으로 중간 producer 교착을 놓치지 않도록 했다.

`qa166-active-rule-recall`은 실제 원장/저널의 규칙 100개를 압축됨 상태에서 각각 두 번 명시 참조해 원문·출처·예산을 확인한다. sent 뒤 재전달·다시 offered인 상태에서 취소·폐기·타 세션·제한된 규칙·slot=1/10 경계·식별자 대소문자를 확인한다. 기존 `qa171-recall`의 기본 off·일반 항목 1회·런 내부 동일 바이트·예산 초과 시 우선 제거 계약은 함께 실행한다.

공통 가림 보완은 `qa166-streaming-safety`가 작은 출력·실행 로그·저장용 redactor·256KiB 이상 yielding 경계의 YAML 본문, 공백 포함 env/CLI 값, CRLF·숫자 계수·JSON 구분자·후속 출력 보존을 함께 검사한다. `qa170-recheck-fixes3`의 규칙 판 기대값은 강화된 `secret-values/3`이다. 저장 규칙 버전 변화가 원본 ID/해시 변경을 뜻하지는 않는다.

`heavy/qa168-concurrency`의 `run()`은 IPC 메시지 수신만으로 완료하지 않고 실제 worker 종료까지 기다린다. worker는 SQLite를 닫은 뒤 결과를 전달하고, 부모는 메시지 수·branch·quick_check를 먼저 검증한 다음 기존 150ms/1초 시간 기준을 검사한다. Windows 임시 DB 잠금 정리가 원래 시간 기준 실패를 덮지 않도록 했으며 기준은 완화하지 않았다.

현재 Plan 166~173 보완 시험은 [함수별 계약/시험](06-engine-runtime/12-plan166-completion.md)을 참조한다. `qa166-streaming-safety`는 실제 저장 blob의 분할/여러 줄 비밀값·PEM·긴 줄·UTF8·줄 번호·동시 stdout/stderr·중단·저장 거절을 검사한다. `heavy/qa166-streamed-bash`는 실제 100/200MiB producer의 raw/저장 해시와 tail 복원을 확인한다. 워크플로 heartbeat 시험은 고정 200ms sleep 대신 관측한 save/appendEvidence promise 완료를 기다린다. Desktop `cowork-export-completion`은 layout effect 시점의 빠른 완료도 재현해 passive effect 이전 ref 경쟁을 방지한다.

이 문서는 `test/*.test.ts`를 다룹니다. `node:test` + `node:assert/strict` 기반의 단위/통합 테스트는 `npm test`로 실행하며, `test/heavy`는 별도의 `npm run test:heavy`로 실행합니다. 파일명은 대개 검증 대상 모듈이나 Plan 번호(`planNNN.test.ts`)를 그대로 드러내며, 파일 상단 주석에 어떤 버그/회귀를 재현하는지 적어두는 경우가 많습니다.

### `test/provider-error.test.ts`

**검증 대상**: `extractProviderErrorText`가 provider 오류 응답 바디(JSON/비JSON)에서 사람이 읽을 수 있는 오류 메시지를 뽑아내는지 검증.

**테스트 케이스**:
- "extractProviderErrorText surfaces error.message from an OpenAI/llama.cpp JSON envelope" — llama.cpp의 `{error:{code,message,...}}` 형태에서 message만 추출.
- "extractProviderErrorText handles { error: string } and { message } shapes" — `{error:"..."}` 및 `{message:"..."}` 형태 처리.
- "extractProviderErrorText falls back to the raw body for non-JSON or unrecognized shapes" — JSON이 아니거나 인식 못하는 형태는 원본 바디 그대로 반환.

### `test/usage-ledger.test.ts`

**검증 대상**: `UsageLedger`가 여러 번의 사용량 기록을 4개 필드(input/output/cacheRead/cacheWrite tokens)로 합산하는지 검증.

**테스트 케이스**:
- "Plan 121: UsageLedger starts empty and sums every recorded usage across all four fields" — 초기 empty 상태와 두 번 기록 후 합산 스냅샷 확인.
- "Plan 121: UsageLedger treats missing fields on a recorded usage as zero, not NaN" — 누락 필드가 NaN이 아닌 0으로 처리됨.

### `test/bug-fixes-v32.test.ts`

**검증 대상**: `CliPermissionPrompter`의 `--yes` critical 거부 동작과 `WorktreeManager.safeWorktreePath`의 경로 탈출 방지.

**정의된 헬퍼 함수/클래스**:
- `req(critical: boolean)` — 테스트용 권한 요청 객체(`requestId/tool/input/decision`) 생성.

**테스트 케이스**:
- "C-02: CliPermissionPrompter with --yes declines critical actions but approves non-critical" — `--yes` 모드에서 critical 요청은 거부, 일반 요청은 승인.
- "M-03: WorktreeManager.safeWorktreePath rejects the managed root itself" — 관리 루트 자체 및 `../../etc/evil` 같은 경로 탈출을 차단, 정상 하위 경로는 resolve됨.

### `test/execution-journal.test.ts`

**검증 대상**: `ExecutionJournal`이 mutation 증거를 기록하고 완료된 run을 제거하는지, 크래시 복구용 open 마커가 남는지 검증.

**테스트 케이스**:
- "ExecutionJournal records mutation evidence and removes completed runs" — mutation 기록 후 `mutationCount`/`files` 확인, complete 후 open이 undefined.
- "ExecutionJournal leaves an open marker available for startup crash reconciliation" — begin 직후 status가 "running", mutationCount 0.

### `test/pending-gate.test.ts`

**검증 대상**: `decideGateTransition`이 승인/재개 전이표(review/legacy-ambiguous/recoverable/budget/blocked × approve/resume)를 정확히 따르는지 검증(Plan 124 R-02).

**테스트 케이스**:
- "Plan 124 R-02: decideGateTransition matches the full approve/resume transition table" — 10개 조합 전체를 테이블과 대조.
- "Plan 124 R-02: approve NEVER completes a transient/limit gate (no unauthorized completion)" — recoverable/budget/blocked에 approve가 complete를 유발하지 않음.
- "Plan 124 R-02: resume NEVER re-runs a review or a legacy-ambiguous gate (no blind re-run)" — review/legacy-ambiguous에 resume은 reject.

### `test/coverage-ledger.test.ts`

**검증 대상**: `CoverageLedger`가 모든 source unit을 mapped/extractive/omitted 중 하나로 계정 처리하는지, 등급 상향만 허용하는지 검증(Plan 121 §3.7).

**테스트 케이스**:
- "Plan 121 §3.7: the ledger is balanced only when every unit has a disposition" — 모든 유닛이 처리되어야 balanced=true.
- "Plan 121 §3.7: a disposition upgrades but never downgrades" — mapped→omitted 다운그레이드 금지, omitted→mapped 업그레이드는 허용.
- "Plan 121 §3.7: warning surfaces omitted and uncovered units, undefined when fully covered" — 완전히 커버되면 warning undefined, 아니면 개수와 사유 텍스트 포함.

### `test/plan128.test.ts`

**검증 대상**: `resolveConfigWriteScope`가 VS Code 설정 우선순위(workspaceFolder > workspace > global)에 맞는 쓰기 스코프를 고르는지 검증 — mode 전환이 무시되던 버그(M-01)의 재발 방지.

**테스트 케이스**:
- "Plan 128 (M-01): a workspace-scoped value is rewritten in the workspace, not shadowed in user settings" — workspace 값이 있으면 workspace에 씀.
- "Plan 128 (M-01): a workspace-folder value outranks a workspace value" — workspaceFolder 값이 최우선.
- "Plan 128 (M-01): with no workspace override, user settings stay the target" — 아무 것도 없으면 global.
- "Plan 128 (M-01): a defined-but-falsy override still counts as present" — `false`/`0`/`""`도 "설정됨"으로 취급.
- "Plan 128 (M-01): a defaultValue alone never redirects the write" — defaultValue만 있는 경우는 global 유지.

### `test/provider-fetch-streaming.test.ts`

**검증 대상**: `providerFetchStreaming`이 헤더 수신 이후에도 upstream abort 신호를 실제 fetch 연결에 계속 바인딩하는지, connect 단계 abort 메시지가 올바른지 검증(Plan 122 §5.4).

**테스트 케이스**:
- "Plan 122 §5.4: an upstream abort after headers still aborts the fetch connection, until dispose()" — 헤더 수신 후 Stop이 fetch controller까지 전파됨, dispose 후 바인딩 해제.
- "Plan 122 §5.4: providerFetchStreaming surfaces a connect-phase abort as 'Provider request aborted'" — connect 단계 abort가 특정 에러 메시지로 표면화.

### `test/structural-caps.test.ts`

**검증 대상**: `enforceStructuralCaps`/`validateCapsule`이 capsule의 절대 구조적 캡(참조 배열 64개, 전체 바이트 크기)을 강제하는지 검증(Plan 121 §3.7).

**정의된 헬퍼 함수/클래스**:
- `capsule(overrides?: Partial<ContinuityCapsuleV2>): ContinuityCapsuleV2` — 테스트용 기본 capsule 생성.

**테스트 케이스**:
- "Plan 121 §3.7: enforceStructuralCaps bounds a fact's reference arrays to 64" — sourceIds/supersedesFactIds가 64개로 제한.
- "Plan 121 §3.7: enforceStructuralCaps drops low-importance facts to fit the byte ceiling, preserving the objective" — 바이트 상한을 넘으면 저중요도 fact부터 삭제, objective는 보존.
- "Plan 121 §3.7: a capsule already within limits is returned unchanged" — 이미 한도 내이면 그대로 반환.
- "Plan 121 §3.7: validateCapsule applies the ref cap at the untrusted-input gate" — 신뢰되지 않은 입력 검증 시점에도 64개 캡 적용.

### `test/failure-kind.test.ts`

**검증 대상**: `failureKindFromMessage`/`classifyFailure`/`isRetryable`가 provider 오류 메시지를 올바른 실패 종류(context_overflow/provider/rate_limit 등)로 분류하고 재시도 가능 여부를 판단하는지 검증.

**테스트 케이스**:
- "Plan 65: context-overflow is detected across provider phrasings (incl. llama.cpp/vLLM 8192)" — 다양한 문구의 context overflow 메시지가 모두 감지되고 재시도 불가로 처리.
- "Plan 124 (F-07): oMLX prefill memory-guard 400 classifies as context_overflow (not a resendable provider error)" — oMLX 메모리 가드 400 오류가 context_overflow로 분류.
- "Plan 65: ordinary provider/model errors are NOT misclassified as context_overflow" — 404/500/429는 각각 provider/rate_limit로 분류, overflow 아님.
- "llama.cpp exceed_context_size_error is classified as context_overflow (not retried verbatim)" — 토큰 수 55207 안의 "552"가 5xx로 오인되지 않고 context_overflow로 분류.
- "a token count with 5xx digits (55207 → 552) is not a retryable 5xx provider error" — 숫자 안에 낀 5xx 패턴은 재시도 트리거 안 됨, 진짜 5xx는 재시도 가능.

### `test/message-adapter.test.ts`

**검증 대상**: `toOpenAiMessages`가 배열 중간의 system 메시지를 맨 앞 단일 블록으로 병합(hoist)하는지, tool call/tool result 매핑이 유지되는지 검증.

**테스트 케이스**:
- "toOpenAiMessages hoists a mid-array system message to a single leading system block" — 중간 system 메시지가 맨 앞으로 병합되고 순서는 유지.
- "toOpenAiMessages still maps tool results and assistant tool_calls after hoisting" — hoist 이후에도 tool_calls/tool 결과 매핑 정상.
- "toOpenAiMessages leaves a conversation without system messages unchanged in order" — system 메시지 없으면 순서 그대로.
- "toOpenAiMessages drops empty/whitespace-only system messages from the merged block" — 빈/공백 system 메시지는 병합에서 제외.

### `test/phase-boundary-mutation.test.ts`

**검증 대상**: `contextWindow.compaction.phaseBoundary=true`일 때 phase 완료 시점에 누적 transcript가 강제 압축되는지, 기본값(off)에서는 변형되지 않는지 검증(Plan 121 §3.9).

**정의된 헬퍼 함수/클래스**:
- `programPhase(): PhaseRecord` — 테스트용 program phase 레코드 생성.
- `completingRuntime(): ConversationRuntimeType` — 항상 tool-result 후 최종 답변으로 완료하는 가짜 런타임.
- `bigSession(root: string)` — 40개의 큰 메시지를 가진 세션 생성(압축 트리거용).

**테스트 케이스**:
- "Plan 121 §3.9 opt-in: phaseBoundary=true compacts the accumulated transcript at phase completion" — phase 완료 시 메시지 수 감소 및 compaction 이벤트 기록.
- "Plan 121 §3.9: with phaseBoundary absent (default), the transcript is not mutated at phase completion" — 옵트인 없으면 메시지 수 불변, 이벤트 없음.

### `test/mutation-revision-producer.test.ts`

**검증 대상**: 성공한 mutating 도구가 `session.mutationRevision`을 증가시키는지, 오래된 revision에 찍힌 verification이 이후 mutation에 의해 stale 처리되는지 검증(Plan 121 §3.6).

**정의된 헬퍼 함수/클래스**:
- `class CallToolThenAnswer implements ILLMProvider` — 첫 호출에서 지정된 이름의 tool-call을 방출하고 이후엔 텍스트로 답변하는 가짜 provider.
- `okTool(name: string, permission: "write" | "read"): ToolImplementation` — 항상 성공하는 테스트용 도구.
- `runWithTool(toolName: string, permission): Promise<number | undefined>` — 도구 1회 실행 후 세션의 mutationRevision을 반환하는 러너.

**테스트 케이스**:
- "Plan 121 §3.6: a successful write tool increments the session mutation revision" — write 권한 도구 성공 시 revision이 1.
- "Plan 121 §3.6: a successful read-only tool does not change the mutation revision" — read 권한 도구는 revision 불변(undefined).
- "Plan 121 §3.6: an extractive verification stamped at an older revision renders stale after a mutation" — 오래된 revision의 verification이 이후 revision 조회 시 stale로 렌더링.

### `test/tool-visibility-policy.test.ts`

**검증 대상**: `providerVisibleSpecs`가 실행 목적(plan-decomposition/goal-iteration 등)에 따라 provider에 노출되는 도구 스키마를 제한하는지, `createExtraTools`의 execute()가 goal-iteration에서 위험한 도구(plan_decompose/agent/multi_agent)를 실제로 거부하는지 검증(Plan 122 RC-09, Plan 124 F-04/R-08).

**정의된 헬퍼 함수/클래스**:
- `spec(name: string): ToolSpec` — 최소 필드만 채운 테스트용 ToolSpec.

**테스트 케이스**:
- "Plan 122 RC-09: plan-decomposition only exposes plan_decompose (+ask_user_question) to the provider" — 분해 목적에서는 두 도구만 노출.
- "Plan 122 RC-09: non-goal/non-decomposition purposes send the full tool schema unchanged" — 그 외 목적은 전체 스키마 그대로.
- "Plan 124 (F-04): goal-iteration hides plan_decompose and create-only agent, keeps everything else" — goal-iteration에서 plan_decompose/agent 숨김, multi_agent는 유지.
- "Plan 124 (F-04): goal-iteration never strips to an empty tool set" — 허용된 도구만 남아도 빈 집합으로 만들지 않음.
- "Plan 122 RC-09: never strips to an empty tool set (forced tool choice safety)" — plan_decompose가 없으면 전체 집합으로 폴백.
- "Plan 124 R-08 (V-10): plan_decompose execute() is denied inside a goal iteration" — goal-iteration에서 실제 execute() 호출이 거부됨.
- "Plan 124 R-08 (V-10): create-only agent execute() is denied inside a goal iteration" — agent 생성 호출도 거부.
- "Plan 124 R-08 (V-10): multi_agent with start!=true is rejected inside a goal iteration" — pending-only multi_agent 호출이 `goal_requires_start` 사유로 거부.
- "Plan 124 R-08 (V-10): the goal boundary is goal-scoped only — a non-goal run keeps plan_decompose registered" — 일반 실행에서는 plan_decompose가 그대로 등록됨.

### `test/plugin-safety.test.ts`

**검증 대상**: 플러그인 도구가 항상 execute 권한을 요구하는지, alias가 canonical 도구를 가로챌 수 없는지, MCP bridge 도구가 idempotency 계약 없이 재시도되지 않는지 검증.

**정의된 헬퍼 함수/클래스**:
- `pluginTool(permission, aliases?)` — 테스트용 플러그인 도구 스펙 생성.

**테스트 케이스**:
- "plugin adapters always require execute permission, including internal declarations" — `internal` 권한으로 선언해도 실제로는 execute 권한, PermissionPolicy가 자동 allow하지 않음.
- "tool aliases cannot shadow canonical tools" — 플러그인이 `read_file`을 alias로 선언하면 등록 시 예외 발생.
- "MCP bridge tools are not retried without an idempotency contract" — 재시도 설정이 켜져 있어도 `mcp_calendar_call` 실패가 1회만 호출됨.

### `test/settings-portability.test.ts`

**검증 대상**: 설정 백업/복원(export/import)의 순수 로직 — 매니페스트 기반 키 수집, 백업 생성(시크릿 제외), 백업 적용(알 수 없는/시크릿 키 skip) 검증(Plan 97).

**테스트 케이스**:
- "Plan 97: collectSettingKeys extracts connectCode.* keys (prefix stripped, deduped, array or single config)" — 배열/단일 구성 모두, prefix 제거, 중복 제거, 잘못된 입력엔 빈 배열.
- "Plan 97: collectSettingKeys covers the real manifest (extensible — new settings auto-included)" — 실제 package.json에서 20개 이상 키 추출.
- "Plan 97: buildSettingsBackup captures defined, non-secret values only" — 시크릿처럼 보이는 키/undefined 값 제외.
- "Plan 97: selectApplicableSettings keeps known keys, skips unknown/secret, rejects bad files" — 알려진 키만 적용, 알 수 없는 파일 형식은 throw.

### `test/workflow-card.test.ts`

**검증 대상**: `WorkflowStore`의 `onUpdate` 콜백이 저장/증거추가/실패 상태마다 발생하는지, `mapRuntimeEventForTest`가 workflow-update 이벤트를 로그 항목으로 매핑하는지 검증(Plan 59 §5).

**정의된 헬퍼 함수/클래스**:
- `makeTmp(): Promise<string>` — 임시 디렉터리 생성.

**테스트 케이스**:
- "WorkflowStore.save fires onUpdate with the saved record" — create 시 onUpdate 1회, id/kind 일치.
- "WorkflowStore.save fires onUpdate on subsequent saves reflecting stage mutations" — stage 상태 변경 후 save 시 onUpdate 재발생.
- "WorkflowStore.appendEvidence fires onUpdate with bumped evidenceCount" — 증거 추가 시 evidenceCount 증가.
- "WorkflowStore with failed status passes errorMessage via meta" — 실패 상태의 errorMessage가 meta로 전달.
- "WorkflowStore without onUpdate callback saves without error" — 콜백 없이도 save가 예외 없이 동작.
- "mapRuntimeEventForTest maps workflow-update to workflow log entry" — kind/name/status/summary 매핑 확인.

### `test/mcp.test.ts`

**검증 대상**: MCP(Model Context Protocol) 통합의 기본 설정(Playwright/Filesystem 사전 등록, 부모 게이트 off), `McpManager.status()`, `resolveServerArgs`의 workspace root 자동 추가, `extractMcpToolError`의 in-band 오류 추출, `createMcpBridgeTools`의 게이트 종속성을 검증(Plan 82, Plan 92).

**테스트 케이스**:
- "Plan 82: default settings pre-populate Playwright and Filesystem MCP servers but keep the parent gate off" — 두 서버가 기본 등록되지만 `integrations.mcp.enabled`는 false.
- "Plan 92 (F-3): extractMcpToolError surfaces MCP in-band tool errors (CallToolResult.isError)" — `isError:true` 응답에서 오류 텍스트 추출, 텍스트 없으면 대체 메시지.
- "Plan 82 §9: McpManager.status() ignores the pre-populated servers while the parent gate is off" — 게이트 off면 서버 목록이 빈 배열.
- "Plan 82 §4: resolveServerArgs appends the workspace root to the default filesystem server" — filesystem 서버 args에 workspace root 추가.
- "Plan 82 §4: resolveServerArgs does not duplicate the workspace root on a second call" — 두 번째 호출에서 중복 추가 안 됨.
- "Plan 82 §4: resolveServerArgs leaves a user-customized filesystem path untouched" — 사용자가 커스텀 경로를 지정한 경우 그대로 유지.
- "Plan 82 §4: resolveServerArgs is a no-op for non-filesystem servers" — filesystem이 아닌 서버는 args 변경 없음.
- "Plan 82: createMcpBridgeTools registers a bridge tool per default server once the parent gate is enabled" — 게이트 활성화 시 서버당 1개 bridge 도구 등록(`mcp_` 접두).
- "Plan 82: createMcpBridgeTools registers nothing while the parent gate is off (default)" — 게이트 off면 bridge 도구 없음.

### `test/state-migration.test.ts`

**검증 대상**: 레거시(pre-schemaVersion) goal/plan 레코드가 로드 시 `legacy-ambiguous` 등으로 보수적/멱등적으로 마이그레이션되는지 검증(Plan 124 R-01).

**테스트 케이스**:
- "Plan 124 R-01: a legacy paused goal with no pauseReason migrates to legacy-ambiguous (not review)" — pauseReason 없는 레거시 paused goal이 legacy-ambiguous로 마이그레이션, 원본 데이터(objective/iteration/usage/events) 보존.
- "Plan 124 R-01: goal migration is idempotent (a stamped record is returned unchanged)" — 이미 schemaVersion이 찍힌 review pause는 재작성되지 않음.
- "Plan 124 R-01: a legacy paused plan (no review-pending phase) migrates to a legacy-ambiguous gate" — review 표시 없는 레거시 paused plan이 legacy-ambiguous 게이트로 마이그레이션.
- "Plan 124 R-01: a legacy paused plan WITH a review-pending phase is NOT marked legacy-ambiguous" — phase에 이미 pendingReviewApproval이 있으면 legacy-ambiguous로 격하되지 않음.
- "Plan 124 R-01: freshly created records are stamped, so the migrator never touches them" — 새로 생성된 레코드는 처음부터 현재 schemaVersion을 가지며 재로드해도 변화 없음.

### `test/session-history.test.ts`

**검증 대상**: `FileSessionStore`가 새 채팅 시작 시 이전 세션을 `<id>.json`으로 보존(과거엔 latest.json 덮어써서 이력 소실)하고, `history()`/`loadById()`/`removeArchive()`가 올바르게 동작하는지 검증(Plan 96).

**정의된 헬퍼 함수/클래스**:
- `tmpSessionsDir(): Promise<string>` — 임시 `.connect-code/sessions` 디렉터리 생성.
- `seedRecord(id: string, userText: string): SessionRecord` — user/assistant 메시지 쌍을 가진 테스트용 세션 레코드 생성.
- `writeLatest(latest: string, record: SessionRecord): Promise<void>` — latest.json에 레코드 기록.

**테스트 케이스**:
- "Plan 96: archiveActive preserves a non-empty active session as <id>.json, skips empty ones" — 빈 세션은 보존 안 함, 비어있지 않은 세션은 id.json으로 저장.
- "Plan 96: history lists archived sessions with title/messageCount, flags the active one, dedupes by id" — 목록에 title/messageCount/active 플래그, id 중복 제거.
- "Plan 96: loadById round-trips an archived session's messages and rejects unknown ids" — 저장된 세션 로드 성공, 알 수 없는 id는 reject.
- "Plan 96: removeArchive deletes an archive but never the active latest.json" — 아카이브만 삭제, 활성 latest.json은 유지.

### `test/drive-recovery-ledger.test.ts`

**검증 대상**: `DriveRecoveryLedger`가 회복 시도 카운터를 누적하고, shadow/enforce 모드에 따라 소진 여부를 다르게 보고하며, `recordDriveRun`이 RuntimeSummary의 진단 필드를 실제 프로덕션 카운터로 접어넣는지 검증(Plan 122 §5.7, Plan 123 F-05).

**테스트 케이스**:
- "Plan 122 §5.7: record accumulates counters and ignores non-positive deltas" — 0/음수 델타는 무시, 기본 증가값 +1.
- "Plan 122 §6.4: SHADOW mode never reports exhausted even past a nominal cap" — shadow 모드는 cap을 넘어도 exhausted=false.
- "Plan 122 §5.7: ENFORCE mode exhausts a kind once its cap is met, and remaining clamps at 0" — enforce 모드는 cap 도달 시 exhausted=true, remaining은 0에서 clamp.
- "Plan 122 §5.7: breakdown lists only non-zero counters (empty when nothing recorded)" — 0인 카운터는 breakdown 문자열에서 제외.
- "Plan 122 §5.7: snapshot returns an independent copy of all counters" — snapshot을 변경해도 원본 ledger는 불변.
- "Plan 123 F-05: recordDriveRun folds diagnostic.toolProtocolRepairs into the ledger" — 진단의 toolProtocolRepairs가 ledger에 반영.
- "Plan 123 F-05: recordDriveRun is a no-op for toolProtocolRepairs when the diagnostic omits it" — 진단 필드 없으면 0 유지.
- "Plan 123 F-05: recordDriveRun folds diagnostic.routerCandidates into the ledger" — routerCandidates도 동일하게 반영.
- "Plan 123 F-05: verificationRetries is a distinct counter from phaseRetries" — 두 카운터가 독립적으로 관리됨.

### `test/phase-boundary-telemetry.test.ts`

**검증 대상**: `computePhaseBoundaryTelemetry`/`formatPhaseBoundaryTelemetry`가 phase 경계에서 transcript 성장/압축 목표/절감량을 측정 전용(mutation 없이)으로 계산하는지, `PlanOrchestrator`가 phase 완료 시 이 텔레메트리를 이벤트로 기록하는지 검증(Plan 121 §3.9).

**정의된 헬퍼 함수/클래스**:
- `programPhase(): PhaseRecord` — 테스트용 program phase.
- `completingRuntime(inputTokens: number): ConversationRuntimeType` — 지정된 inputTokens를 사용량으로 보고하며 1회 성공 완료하는 가짜 런타임.

**테스트 케이스**:
- "Plan 121 §3.9: computePhaseBoundaryTelemetry reports growth, target, and saving" — growth/target/saving 계산과 포맷 문자열 확인.
- "Plan 121 §3.9: transcript growth clamps at zero when end < start" — end < start이면 growth가 0으로 clamp.
- "Plan 121 §3.9: PlanOrchestrator records phase-boundary telemetry when a phase completes with an LLM run" — phase 완료 시 telemetry 이벤트가 plan.events와 emit 스트림 모두에 기록.
- "Plan 121 §3.9: no telemetry is recorded when window inputs are absent (backward compatible)" — window 관련 입력 없으면 텔레메트리 없음(하위호환).

### `test/adaptive-window-wiring.test.ts`

**검증 대상**: `resolveWindow`이 학습된(learned) 컨텍스트 창 상한을 declared window보다 작을 때만 사용하는지, `ConversationRuntime`이 숫자 정보가 포함된 context_overflow 오류에서 실제로 상한을 학습해 재시도에 반영하는지 검증(Plan 121 §3.4/§3.5).

**정의된 헬퍼 함수/클래스**:
- `class OverflowThenAnswerProvider implements ILLMProvider` — 첫 호출에서 숫자 포함 context-length 오류를 던지고 재시도 시 정상 응답하는 가짜 provider.
- `class VaguePromptTooLong implements ILLMProvider` — 숫자 없는 "prompt is too long" 오류를 던지는 가짜 provider.

**테스트 케이스**:
- "Plan 121 §3.5: resolveWindow uses a learned bound only when it is smaller than the declared window" — 학습값이 더 작을 때만 채택, 더 크면 무시.
- "Plan 121 §3.5: resolveWindow ignores a non-positive or non-finite learned bound" — 0/음수/NaN 학습값 무시.
- "Plan 121 §3.4/§3.5: the runtime learns a window bound from a numeric context_overflow error" — 숫자(8192) 포함 오류에서 정확히 1회 학습(`hard-max`), 재시도 성공.
- "Plan 121 §3.4/§3.5: a non-numeric overflow error learns nothing" — 모호한 오류는 아무 것도 학습하지 않음.

### `test/fact-lifecycle.test.ts`

**검증 대상**: capsule fact의 생명주기 — 다른 fact가 링크하면 superseded 처리, 오래된 revision의 verification은 stale 처리, 렌더링 시 Historical 섹션으로 분리되는지 검증(Plan 121 §3.6).

**정의된 헬퍼 함수/클래스**:
- `capsule(overrides?: Partial<ContinuityCapsuleV2>): ContinuityCapsuleV2` — 테스트용 기본 capsule.

**테스트 케이스**:
- "Plan 121 §3.6: applyFactLifecycle marks a fact superseded when another fact links its id" — supersedesFactIds로 링크된 fact가 superseded 처리.
- "Plan 121 §3.6: applyFactLifecycle marks a verification stale when its revision predates the current one" — 과거 revision verification이 stale.
- "Plan 121 §3.6: applyFactLifecycle without a current revision applies only supersession, never staleness" — 현재 revision 없으면 staleness 적용 안 함.
- "Plan 121 §3.6: a superseded fact is never also downgraded by the stale check" — superseded가 stale보다 우선.
- "Plan 121 §3.6: renderCapsuleMarkdown pulls superseded/stale facts into a Historical section" — superseded/stale fact가 Historical 섹션으로 이동.
- "Plan 121 §3.6: renderCapsuleMarkdown output is unchanged for a capsule with no lifecycle status" — lifecycle 상태 없으면 Historical 섹션 없음.
- "Plan 121 §3.6: validateCapsule preserves lifecycle metadata when a producer emits it" — id/status/supersedesFactIds/verifiedMutationRevision이 검증 후에도 보존.

### `test/run-lease-sidecar.test.ts`

**검증 대상**: 세션 콘텐츠와 분리된 `<session>.run-lease.json` 사이드카가 소유자별 lease를 부여/갱신/해제하고, heartbeat가 세션의 `revision` 필드를 절대 건드리지 않는지 검증(Plan 122 §5.2 RC-14, Plan 123 F-08).

**정의된 헬퍼 함수/클래스**:
- `tmpSessionFile(): Promise<string>` — 임시 세션 파일 경로 생성.

**테스트 케이스**:
- "Plan 122: sidecarLeasePath derives an adjacent file, never the session file itself" — 세션 파일과 다른 인접 경로 생성.
- "Plan 122: acquireSidecarLease grants on a fresh session (no sidecar file yet)" — 최초 획득 성공, heartbeat 타임스탬프 기록.
- "Plan 122: acquireSidecarLease reports busy for a different active owner and re-grants to the same owner" — 다른 소유자는 busy, 동일 소유자는 재획득 성공.
- "Plan 122: acquireSidecarLease reclaims an expired lease for a new owner" — 만료된 lease는 새 소유자가 획득 가능.
- "Plan 122: renewSidecarLease extends only for the owner; an expired lease is lost only once another owner took it" — 소유자만 갱신 가능. 만료됐어도 아직 자기 digest면 갱신(QA1029 CLI-BUG-012로 계약 변경), 다른 소유자가 가져간 뒤에는 false.
- "Plan 122: releaseSidecarLease clears only for the owner and never steals" — 소유자가 아니면 해제 불가.
- "Plan 122: a corrupt/empty sidecar reads as no-lease so first acquisition still succeeds" — 손상된 파일은 lease 없음으로 간주.
- "Plan 122 (RC-14): sidecar lease acquire/renew/release never touch the session content revision" — lease 조작이 세션 revision을 변경하지 않음, 이후 compaction CAS 커밋 성공.
- "Plan 123 F-08: fallbackSidecarPath is keyed per session, not a single shared file" — 세션별로 다른 fallback 경로, 원본 경로 노출 안 함, 동일 세션은 결정적으로 동일 경로.

### `test/plan118b.test.ts`

**검증 대상**: `/ralph`, `/ultrawork`가 연결된 WorkflowStore 레코드를 생성하는지, 백그라운드 의존성 스케줄러(`releaseReadyBackgroundDependents`)가 CAS 클레임/실패 전파/대기를 올바르게 처리하는지 검증(Plan 118 F-13, F-09).

**정의된 헬퍼 함수/클래스**:
- `scratch(): Promise<string>` — 임시 루트 디렉터리.
- `slashContext(root, settings)` — slash 명령 실행용 컨텍스트(session/stores) 조립.
- `agentSeed(overrides)` — 테스트용 ParallelAgentTask 시드 객체.

**테스트 케이스**:
- "Plan 118 F-13: /ralph creates a ralph-loop workflow record linked to its goal (and /prd ignores it)" — ralph-loop workflow가 goal에 링크되고, PRD 스토리 없어 `/prd`가 채택하지 않음.
- "Plan 118 F-13: /ultrawork creates an ultrawork workflow record linked to its multi-edit plan" — ultrawork workflow가 multi-edit 플랜에 링크.
- "Plan 118 F-09: claimBlockedRelease is a compare-and-swap (exactly one winner)" — 첫 클레임만 성공, 두 번째는 undefined.
- "Plan 118 F-09: recoverStaleAgents skips dependency-blocked tasks but reclaims a normal stale one" — 의존성 대기 task는 건너뛰고, 일반 stale task만 회수(cancelled).
- "Plan 118 F-09: the scheduler fails a dependent whose prerequisite failed (never waits forever)" — 선행 작업 실패 시 종속 작업도 실패 처리, blockedOnDeps 해제.
- "Plan 118 F-09: the scheduler leaves a dependent blocked while a prerequisite is still pending" — 선행 작업이 pending이면 종속 작업은 계속 대기.

### `test/plan129.test.ts`

**검증 대상**: 실패 명령을 매 턴 다르게 변형해 fingerprint 우회를 시도하는 루프가 누적 test/build 실패 상한(R-01)이나 cross-tool 연속 실패 상한(R-03)에서 멈추는지, `bashLoopKey`가 출력 형태만 다른 꼬리를 접어 같은 key로 취급하는지(R-02) 검증.

**정의된 헬퍼 함수/클래스**:
- `runtimeWithBash(provider, workspaceRoot, maxIterations)` — bash 도구가 포함된 ConversationRuntime 조립.
- `class VariedFailingBuildProvider implements ILLMProvider` — 매 턴 다른 스크립트명으로 실패하다 지정 횟수 후 성공하는 provider.
- `class CrossToolFailureProvider implements ILLMProvider` — 처음 7번은 bash(test/build), 이후 3번은 read_file로 도구를 바꿔가며 실패하는 provider.

**테스트 케이스**:
- "Plan 129 (R-01): a varied-command failing build loop stops at the cumulative cap, not bash:40" — 9번째 실패에서 누적 상한(8) 발동, `tool_error`로 정지.
- "Plan 129 (R-01): a converging fix loop under the cap still completes" — 3회 실패 후 성공하는 정상 루프는 방해받지 않고 완료.
- "Plan 129 (R-02): bashLoopKey collapses output-shaping tails but keeps base commands distinct" — `Select-Object`/`Select-String`/`head` 등 표시용 꼬리는 동일 key로 축약, 진짜 다른 base 명령은 구분.
- "Plan 129 (R-03): a cross-tool no-progress failure streak stops at the consecutive ceiling" — 도구를 바꿔가며 실패해도 10번째에 연속 실패 상한 발동.

### `test/toolCallBridge.test.ts`

**검증 대상**: provider가 방출한 tool call 텍스트/JSON을 파싱·정규화하는 `toolCallBridge` 유틸리티들이 손상된 JSON(리터럴 개행/탭 포함)을 구제하고, 실패를 타입화된 사유로 분류하며, 별칭 필드 충돌을 해결하는지 검증(Plan 76, Plan 122 RC-08).

**테스트 케이스**:
- "parseProviderToolInput parses well-formed JSON object strings" — 정상 JSON 문자열 파싱.
- "parseProviderToolInput passes through non-string inputs unchanged" — 이미 객체인 입력은 그대로 통과.
- "Plan 76: salvages tool args with LITERAL newlines inside a string value" — 문자열 내부의 리터럴 개행이 있어도 파싱 성공.
- "Plan 76: salvages literal tabs and carriage returns inside a string value" — 탭/캐리지리턴도 동일하게 구제.
- "Plan 76: salvaged tool call flows through normalizeProviderToolCall into a tool-call" — 구제된 입력이 정상 tool-call로 변환.
- "Plan 76: genuinely unparseable arguments still fail (no fabricated fields)" — 정말 파싱 불가능한 입력은 실패 유지.
- "Plan 122 RC-08: normalizeProviderToolCall classifies failures with a typed reason" — `invalid-json`/`missing-name` 사유 분류, 정상 호출은 성공.
- "text tool-call bridge extracts Qwen parameter-style bash calls" — `<tool_call><parameter name="bash">` 형식 파싱.
- "text tool-call bridge extracts JSON-style calls" — `<tool_call>{json}</tool_call>` 형식 파싱.
- "normalizeProviderToolInput: a canonical field is never clobbered by an alias present in the same call" — 같은 호출에 정식 필드와 별칭이 함께 있으면 정식 필드가 우선.
- "normalizeProviderToolInput: an alias still fills the canonical field when it is the only source" — 별칭만 있으면 그것으로 채움.
- "createToolCallId: two tool_call blocks parsed from the same text response never collide" — 동일 밀리초에 파싱된 두 블록의 id가 충돌하지 않음.
- "text tool-call bridge extracts raw markdown JSON tool calls" — ```json 코드펜스 안의 tool 호출 파싱.

### `test/run-admission-coordinator.test.ts`

**검증 대상**: `RunAdmissionCoordinator`가 사이드카 lease 위에서 호스트 단위 foreground 실행 admission을 게이트하고, heartbeat가 주기적으로 갱신하며, lease를 잃으면 `LeaseLostError`를 발생시키고 heartbeat를 멈추는지 검증(Plan 122 §5.2 RC-03, Plan 123 F-03).

**정의된 헬퍼 함수/클래스**:
- `tmpSessionFile(): Promise<string>` — 임시 세션 파일 경로 생성.
- `waitFor(condition, timeoutMs = 5_000): Promise<void>` — (Plan 131 §13.1 불변식1, v8.4.1) heartbeat 기반 조건을 **고정 sleep 대신 폴링**으로 기다린다. "여러 interval만큼" 고정 대기는 스케줄러 지연을 가정하는 것이라, 부하가 걸린 full-suite 실행에서는 tick이 아직 안 일어났다는 이유만으로 실패했다(§21.3 계열의 lease heartbeat flake). 어서션은 그대로 두고 호스트 속도 의존만 제거한다. **긍정** 어서션 앞에만 쓴다 — "heartbeat가 멈췄는지" 같은 부정 어서션은 느린 호스트에서 더 잘 성립하므로 고정 대기가 맞다.

**테스트 케이스**:
- "Plan 122: acquire grants the first host and reports busy for a different host on the same session" — 첫 호스트만 획득, 다른 호스트는 busy.
- "Plan 122: release frees the lease so the next host can acquire" — 해제 후 다음 호스트가 획득 가능.
- "Plan 122: the same coordinator re-acquires its own live lease (re-entrant)" — 같은 코디네이터의 재획득은 busy가 아님.
- "Plan 122: the heartbeat renews the lease on its interval, and release() writes the sidecar as no-lease" — heartbeat가 주기적으로 만료시각을 전진, release 후 sidecar는 no-lease.
- "Plan 123 F-03: a renew that observes a different owner declares lease-lost and stops heartbeating" — 다른 소유자로 바뀐 것을 감지하면 `LeaseLostError` 발생 후 heartbeat 중단, release가 새 소유자 lease를 건드리지 않음.
- "Plan 123 (review): a renew in flight at release() time does not declare lease-lost afterwards" — release() 시점에 진행 중이던 renew가 이후 false를 반환해도 lease-lost로 오판하지 않음.
- "Plan 123 F-03: onLeaseLost fires at most once even if the heartbeat somehow ticks again" — lease 상실 보고는 정확히 1회만 발생(멱등).

### `test/command-environment.test.ts`

**검증 대상**: Bash 도구의 명령 실행 환경(windows/mac/linux, 기본 Windows PowerShell) 해석과 셸 문자 차단 없음을 검증(Plan 98, Plan 102).

**테스트 케이스**:
- "Plan 98: describeEnvironment maps os → shell/platform (windows→PowerShell, mac/linux→sh)" — os별 platform/shell 매핑.
- "Plan 98: resolveCommandEnvironment defaults to windows (PowerShell), honors the setting" — 기본값 windows, 설정에 따라 linux/sh로 변경 가능.
- "Plan 98: resolveShellCommand → powershell.exe -EncodedCommand for windows, sh -c for posix" — Windows는 base64(UTF-16LE) 인코딩된 PowerShell 스크립트, POSIX는 `sh -c`. exit code가 `$LASTEXITCODE` 없으면 `$?`로 폴백.
- "Plan 102 (F-1): a failed cmdlet/alias with no native exe involved exits non-zero, not 0" — 실패한 PowerShell cmdlet이 0이 아닌 종료 코드를 내는지 실제 spawn으로 검증(win32 전용, 그 외 플랫폼은 스킵).
- "Plan 98: translatePowerShellAndOr rewrites && / || into if ($?) chains (Windows PowerShell 5.1 has no &&/||)" — `&&`/`||`를 `if ($?) {...}` 체인으로 변환, 따옴표 안의 `&&`는 보존.
- "Plan 98: resolveTokenizedCommand wraps Windows shims/builtins via PowerShell, runs plain exes directly" — `node` 같은 순수 exe는 직접 실행, `npm` 같은 shim은 PowerShell로 감쌈.
- "Plan 98: buildPowerShellCommandLine quotes tokens with the call operator" — `& 'a' 'b'` 형태로 따옴표 처리, 내장 `'`는 이중화.
- "Plan 98: classifyBashCommand read-only set is per-environment; danger detection stays broad": 환경별 read-only 명령 분류, 위험 명령(`rm -rf /`) 탐지는 환경 무관.

### `test/plan89-nongit-merge-windows.test.ts`

**검증 대상**: Windows cmd.exe로 셸 라우팅되는 명령의 verbatim 인자 처리, `.connect-code/.gitignore` 자기-무시 및 루트 `.gitignore` 전체 디렉터리 항목 보장, non-git 워크스페이스에서 agent 브랜치 머지가 정직하게 스킵/missing 처리되는지 검증(Plan 89, Plan 93).

**정의된 헬퍼 함수/클래스**:
- `run(cmd: string, args: string[], cwd: string): Promise<void>` — `execFile`을 Promise로 감싼 실행기.
- `pollForFile(filePath: string, timeoutMs?: number): Promise<string>` — fire-and-forget bootstrap이 파일을 쓸 때까지 짧게 폴링.

**테스트 케이스**:
- "Plan 89 F-1: shell-routed commands request windowsVerbatimArguments on win32 only" — Windows 셸 경로만 `windowsVerbatimArguments:true`, POSIX와 tokenized(non-shell) 경로는 아님.
- "Plan 89 F-2: ensureConnectCodeGitignore writes a self-ignoring .connect-code/.gitignore" — `*` 한 줄로 전체 무시, 재호출해도 멱등.
- "Plan 93: ensureRootGitignoreEntry creates a root .gitignore with a whole-directory entry" — 신규 `.gitignore`에 `.connect-code/` 전체 디렉터리 항목 생성.
- "Plan 93: ensureRootGitignoreEntry appends to an existing .gitignore without a whole-directory entry" — 기존 내용 보존하며 추가.
- "Plan 93: ensureRootGitignoreEntry is not fooled by narrower sub-path entries (this project's own bug)" — `logs/`, `worktrees/` 같은 좁은 하위 경로 항목만으로는 충분하지 않다고 판단해 전체 항목 추가.
- "Plan 93: ensureRootGitignoreEntry is idempotent once a whole-directory entry exists" — `.connect-code`, `.connect-code/`, `/.connect-code`, `/.connect-code/` 등 이미 전체를 덮는 표기가 있으면 무변경.
- "Plan 93: createRuntimeEnvironment bootstrap adds the root .gitignore entry for a git workspace" — git 워크스페이스 부트스트랩 시 fire-and-forget으로 항목 추가(폴링으로 확인).
- "Plan 93: createRuntimeEnvironment bootstrap does not touch a non-git workspace" — non-git 워크스페이스는 `.gitignore`를 건드리지 않음.
- "Plan 89 F-3: applyAgentBranchMerges skips a non-git workspace" — non-git 저장소는 병합 대신 skip 사유 보고.
- "Plan 89 F-3: applyAgentBranchMerges reports a non-existent branch as missing, not failed" — 생성된 적 없는 브랜치는 "충돌 실패"가 아니라 `missing`으로 분류.

### `test/plan118.test.ts`

**검증 대상**: multi-edit 성공/종료 판정에서 accepted와 completed를 동일하게 취급하는지, 의존성 sanitizer가 self/dangling/cycle을 제거하는지, 손상된 store가 조용히 무시되지 않고 백업되는지, WorkflowRecord의 plan/goal 링크 영속성, goal pause 분류(user-gate/budget), 사용자 Stop이 연속 실패로 집계되지 않는지 검증(Plan 118 F-01/F-05/F-07/F-08/F-09/F-14).

**정의된 헬퍼 함수/클래스**:
- `scratch(): Promise<string>` — 임시 루트 디렉터리.
- `task(id: string, status: MultiEditTask["status"], dependsOn?: string[]): MultiEditTask` — 테스트용 multi-edit task 생성.

**테스트 케이스**:
- "Plan 118 F-07: success/terminal predicates treat accepted and completed alike, staged as non-success" — accepted/completed 모두 성공, staged/failed는 아님; cancelled/staged/accepted는 terminal, pending은 아님.
- "Plan 118 F-07: a dependent of an ACCEPTED task is launchable, and an all-accepted plan is done" — accepted 의존성도 launchable 판정에 충족, cancelled 의존성은 미충족.
- "Plan 118 F-07: dependency sanitizer drops self/dangling edges and breaks cycles" — self-dependency/dangling/cycle 각각 경고 메시지와 함께 제거, 정상 체인은 그대로.
- "Plan 118 F-07: getById reaches a FAILED plan that active() excludes (session-scoped)" — `active()`는 실패한 플랜 제외, `getById`는 세션 경계 내에서 도달 가능.
- "Plan 118 F-08: a corrupt multi-edit store throws on read and is backed up (not masked as empty) on write" — 손상된 JSON은 `list()`에서 throw, 이후 write 시 타임스탬프 백업 파일 생성 후 새로 시작.
- "Plan 118 F-01: WorkflowRecord persists links to its plan/goal across save/get" — `links.planId/goalId/phaseId`가 save/get 후에도 유지.
- "Plan 118 F-05: iterate() classifies a no-verifier review pause as user-gate and a budget pause as budget" — verifier 없는 pause는 `user-gate`, 토큰 예산 소진은 `budget`.
- "Plan 118 F-14: an aborted LLM turn pauses the goal without counting a consecutive failure" — `aborted` stopReason은 goal을 pause시키되 `consecutiveFailures`를 증가시키지 않음.

### `test/skills.test.ts`

**검증 대상**: `SkillLoader`의 SKILL.md frontmatter 파싱(preamble 제거 포함), `SkillIndex`의 이름/쿼리 검색과 랭킹, `GeneratedSkillStore`의 promoted 스킬만 로드하는 동작, `skill_lookup` 도구 등록/실행을 검증(Plan 54 §3).

**정의된 헬퍼 함수/클래스**:
- `makeWorkspace(): Promise<string>` — 임시 스킬 워크스페이스 디렉터리 생성.
- `SAMPLE_BODY` — frontmatter + preamble + Workflow 섹션을 가진 샘플 SKILL.md 문자열 상수.

**테스트 케이스**:
- "parseSkill extracts name, description, body and strips preamble" — name/description 추출, preamble 코드블록과 AUTO-GENERATED 주석 제거, Workflow 본문 유지.
- "parseSkill falls back to folder name when frontmatter missing" — frontmatter 없으면 폴더명을 name으로 사용.
- "parseSkill returns null when body is empty" — 본문이 비어있으면 null.
- "loadSkillsFromPaths reads a folder of SKILL.md files" — 폴더 내 여러 SKILL.md를 모두 로드.
- "loadSkillsFromPaths accepts a single file path" — 단일 파일 경로도 허용.
- "SkillIndex.search by name returns exact match with full body" — 이름 정확 일치 시 전체 body 반환.
- "SkillIndex.search by query ranks name match above body match" — 이름에 매치되는 스킬이 본문 매치보다 상위 랭크.
- "SkillIndex.search returns helpful message when empty" — 빈 인덱스는 "No skills loaded" 메시지.
- "Plan 54 §3: SkillIndex.addPromotedGenerated loads promoted skills, ignores draft/disabled" — `promoted` 상태만 추가, `draft`/`disabled`는 제외.
- "skill_lookup tool is registered and returns search results" — 도구 실행 결과가 인덱스 검색 결과와 일치.
- "skill_lookup tool without index returns empty with helpful message" — 인덱스 없으면 빈 목록과 안내 메시지.
- "createDefaultSettings produces empty skills.paths" — 기본 설정의 `skills.paths`는 빈 배열.

### `test/run-history.test.ts`

**검증 대상**: `lookupRun`이 memory.md에서 실행 기록을 찾아 JSONL 타임라인으로 보강하는지, 세션 내 최근 실행 우선/현재 실행 제외 로직, memory.md가 비어도 last-run 체크포인트로 폴백하는지, `redactDigest`의 시크릿 마스킹, `RunHistoryContextHook`의 자동 주입 조건을 검증(Plan 115).

**정의된 헬퍼 함수/클래스**:
- `MEMORY_TEMPLATE(autoLog: string, rollup?: string)` — AUTO LOG/ROLLUP 마커를 포함한 memory.md 템플릿 생성.
- `setupWorkspace(autoLog, rollup?): Promise<{root, memoryPath}>` — 임시 워크스페이스에 memory.md 기록.
- `baseCtx(overrides?): UserPromptSubmitContext` — 훅 테스트용 기본 컨텍스트.

**테스트 케이스**:
- "Plan 115 (R-8): lookupRun finds an explicit run by ID in memory.md and enriches with the JSONL timeline when available" — runId로 memory.md 항목을 찾고 JSONL 타임라인 병합, `source:"memory+log"`, `completeness:"full"`.
- "Plan 115 (R-8): lookupRun wantLast prefers the same session's most recent run and excludes the current run" — 동일 세션의 가장 최근 실행 선택, 현재 실행 제외.
- "Plan 115 (R-8/R-6): lookupRun falls back to the last-run checkpoint when memory.md has nothing (abnormal termination)" — memory.md가 비어있으면 last-run 체크포인트에서 `source:"checkpoint"`, `completeness:"partial"`로 복구.
- "Plan 115 (R-8): lookupRun reports not-found when nothing matches, and partial for a rolled-up runId" — 매치 없으면 not-found, rollup된 runId는 partial.
- "Plan 115 (R-10): redactDigest redacts secrets and caps field length in recalled text" — `api_key=...` 마스킹, 필드 길이 상한.
- "Plan 115 (R-3): RunHistoryContextHook injects for an explicit run ID mention" — runId 언급 시 주입, "not a new instruction" 안내 포함.
- "Plan 115 (R-3): RunHistoryContextHook injects for a retrospective keyword and skips a plain unrelated prompt" — 회고성 키워드는 주입, 무관한 프롬프트는 skip.
- "Plan 115 (R-3): RunHistoryContextHook skips internal orchestration runs and respects autoInjectEnabled=false" — `runPurpose:"plan-decomposition"` 내부 실행은 skip, `autoInjectEnabled:false`면 항상 skip.

### `test/completion-verifier.test.ts`

**검증 대상**: `CompletionVerifier`가 프로젝트 유형별 표준 명령을 우선순위대로 탐지하고 구조화된 테스트 요약을 파싱하는지, no-regression 베이스라인 비교, `GoalRuntime`이 verifier 폴백으로 사용하는지, 타임아웃/abort 시 프로세스 트리 전체를 종료하는지 검증(Plan 108, Plan 117 F-04).

**테스트 케이스**:
- "CompletionVerifier detects canonical project commands in priority order" — package.json→`npm test`, pytest.ini→`python -m pytest`, Cargo.toml→`cargo test`.
- "CompletionVerifier parses structured test summaries before semantic pass/fail heuristics" — pytest/jest/node/go 각 러너의 요약 포맷 파싱.
- "CompletionVerifier supports no-regression baselines" — 베이스라인 대비 동일 실패 수면 통과 처리.
- "GoalRuntime uses completion verification as a verifier fallback" — verifier 없을 때 completion verification으로 goal 완료.
- "Plan 108 (follow-up): completion verifier kills the whole process tree on timeout, not just the direct child" — 손자 프로세스까지 종료해 타임아웃 직후 빠르게 정리됨.
- "Plan 108 (follow-up): Goal verifier kills the whole process tree on timeout, not just the direct child" — `runVerifier`도 동일하게 트리 킬.
- "Plan 117 F-04: an aborted signal terminates the completion verifier promptly (CLI/VSIX Stop path)" — AbortSignal이 verifier 프로세스 트리에 실제로 전파됨.
- "Settings.load exposes completion verification controls" — 설정 로드 시 `completionVerification` 필드 매핑 확인.

### `test/memory.test.ts`

**검증 대상**: `MemoryRecorder`가 수동 섹션을 건드리지 않고 자동 로그를 추가하는지, 날짜 기준 rollup, 락 경합 시 pending 파일로 대체 후 드레인, 자동 로그 개수 상한(RC-4), 실행 로그 파일 링크, rollup 라인의 runId(stopReason) 보존을 검증(Plan 115).

**정의된 헬퍼 함수/클래스**:
- `record(runId: string, startedAt: string): MemoryRecord` — 테스트용 MemoryRecord 생성.

**테스트 케이스**:
- "memory recorder appends auto log without disturbing manual sections" — 수동 섹션 보존, AUTO LOG에 새 항목 추가, 최종 갱신일 갱신.
- "memory recorder rolls older auto log entries into rollup section" — `rollupAfterDays` 경과 항목이 ROLLUP 섹션으로 이동.
- "memory recorder falls back to pending log during lock contention and drains later" — 락 파일 존재 시 `.pending-*` 파일에 기록, 락 해제 후 드레인.
- "memory recorder caps the auto log to its most-recent N entries (RC-4)" — `maxAutoEntries`로 최신 N개만 유지, 오래된 항목 제거.
- "Plan 115 (R-1): appended records link to the execution log file(s) that actually exist, and to (none) when they don't" — 실제 존재하는 로그 파일만 링크, 없으면 `(none)`.
- "Plan 115 (R-7): rollup line preserves compact runId(stopReason) references, not just a bare count" — rollup 라인이 `runId(stopReason)` 형태 참조 보존.

### `test/context-window-registry.test.ts`

**검증 대상**: `ContextWindowRegistry`가 context_overflow 오류에서 숫자 상한을 학습해 (profile, engine, effectiveModel, config) 다이제스트별로 격리 저장하고, LRU/TTL로 관리하며, 원본 endpoint/credential을 저장하지 않는지 검증(Plan 121 §3.5).

**정의된 헬퍼 함수/클래스**:
- `tmpRoot(): Promise<string>` — 임시 루트 디렉터리.
- `profile: ServerProfile` — 테스트용 고정 프로필 상수.
- `keyFor(p: ServerProfile, effectiveModel?: string): WindowKey` — 프로필로부터 WindowKey 생성.

**테스트 케이스**:
- "Plan 121: parseContextOverflowLimit extracts the model max, not the request size" — "maximum context length is 8192" 등에서 모델 최대치만 추출(`hard-max`).
- "Plan 121: parseContextOverflowLimit rejects ambiguous errors with no scoped number" — 모호한 문구/범위 밖 숫자는 undefined.
- "Plan 121: window digests isolate different endpoints and models" — endpoint/effectiveModel 변경 시 다이제스트도 변경.
- "Plan 121: observe persists a learned bound and lookup returns it after reload" — 학습값이 디스크에 영속, 재로드 후에도 조회 가능.
- "Plan 121: a learned bound never leaks to a different key" — 다른 모델/endpoint 키로는 조회 불가.
- "Plan 121: observe rejects out-of-band token counts without writing" — 너무 작거나 큰 값은 기록 거부.
- "Plan 121: expired records are not returned and are dropped on load" — TTL 경과 레코드는 조회 불가, 로드 시 제거.
- "Plan 121: lookup ignores records written by a different parser version" — parserVersion 불일치 레코드는 무시.
- "Plan 121: LRU keeps only the 64 most-recently-updated records" — 70개 삽입 시 가장 오래된 6개 축출, 64개 상한.
- "Plan 121: concurrent observers on the same file preserve each other's learnings" — 두 프로세스의 동시 관찰이 서로의 학습을 덮어쓰지 않고 병합.
- "Plan 121: the persisted file never stores the raw endpoint or credential" — 저장 파일에 baseUrl/시크릿 참조/원본 모델명 없음.

### `test/smart-router-prepare.test.ts`

**검증 대상**: `SmartRoutingProvider`의 `prepareForCandidate` provider-identity 계약 — 생성된 후보마다 스트리밍 전 정확히 1회 호출되고, create/prepare 실패는 크래시 대신 failover하며, `knownGood` 후보가 우선 시도되는지 검증(Plan 121 §3.4, Plan 122 §5.9).

**정의된 헬퍼 함수/클래스**:
- `desc(id: string): CandidateDescriptor` / `descWithModel(id, model): CandidateDescriptor` — 테스트용 후보 디스크립터.
- `fakeProvider(script: ProviderStreamEvent[] | Error): ILLMProvider` — 스크립트대로 이벤트를 방출하거나 던지는 가짜 provider.
- `req(): ProviderStreamRequest` — 기본 요청 객체.
- `drain(iter): Promise<string[]>` — 스트림에서 text-delta만 모아 배열로 반환.
- `OK: ProviderStreamEvent[]` — 정상 완료 이벤트 시퀀스 상수.

**테스트 케이스**:
- "Plan 121 §3.4: prepareForCandidate fires once for the selected candidate with attemptIndex 0" — 선택된 후보에 attemptIndex 0으로 1회 호출, descriptor와 생성된 provider 전달.
- "Plan 121 §3.4: a create() failure skips prepare for that candidate; the next gets attemptIndex 1" — create 실패 후보는 prepare 건너뜀, 다음 후보는 attemptIndex 1.
- "Plan 121 §3.4: a candidate that fails before its first event still got a prepare; failover prepares the next" — 첫 이벤트 전에 실패해도 prepare는 이미 호출됨, failover로 다음 후보도 prepare.
- "Plan 121 §3.4: a throwing prepareForCandidate degrades to failover, not a crash" — 콜백이 throw해도 크래시 대신 다음 후보로 failover.
- "Plan 121 §3.4: with no prepareForCandidate callback, streaming behavior is unchanged" — 콜백 없으면 기존 스트리밍 동작 그대로.
- "Plan 122 §5.9: knownGood candidates are attempted before unknown ones (registry-backed ordering)" — knownGood 판정된 후보가 설정 순서와 무관하게 먼저 시도.
- "Plan 122 §5.9: known-good ordering is stable and a no-op when none qualify" — 아무도 known-good이 아니면 원래 순서 유지, 여럿이면 상대 순서 보존한 채 앞으로.
- "Smart Router uses the selected candidate model when an explicit request model is present" — 명시적 요청 모델이 있어도 선택된 후보의 effectiveModel로 재작성.

### `test/plan117.test.ts`

**검증 대상**: 도구명 별칭 정규화, SchemaValidator의 enum/범위/배열 타입 검증, provider idle timeout이 런타임 first-token 창을 절대 앞지르지 않는지, Anthropic 스트림의 marker-less EOF 거부, SafeFetch의 DNS 데드라인/바디 바이트 캡, ToolExecutor watchdog의 실제 AbortSignal 발화를 검증(Plan 117 F-03/F-06/F-07/F-08/F-10, Plan 119 F-01/F-02).

**정의된 헬퍼 함수/클래스**:
- `anthropicWithSse(sse: string): AnthropicProvider` — 주어진 SSE 본문을 반환하는 fetch로 AnthropicProvider 구성.

**테스트 케이스**:
- "Plan 117 F-10: all-lowercase combined tool names normalize to canonical names" — `readfile`→`read_file` 등 소문자 결합형과 camelCase 모두 정규화.
- "Plan 117 F-10: SchemaValidator enforces enum, numeric range, and array item types (only when declared)" — enum/min/max/배열 아이템 타입 위반 감지, 제약 없는 필드는 통과.
- "Plan 117 F-03 / Plan 119 F-02: resolveProviderIdleTimeout is at least the first-token window plus backstop grace, so the provider is a backstop, not the owner" — provider idle timeout이 first-token 창 + grace 이상, first-token 비활성 시 legacy 동작, 명시적 stream idle이 더 크면 그것 우선.
- "Plan 117 F-07: a stream that reaches EOF without a terminal marker is rejected as incomplete" — terminal marker 없는 EOF는 오류로 reject.
- "Plan 117 F-07: a stream ending with message_stop completes cleanly" — `message_stop` 수신 시 정상 완료.
- "Plan 119 F-01 (V-02): Anthropic provider rejects on an upstream abort of a stalled stream — no terminal-marker success" — 정체된 스트림의 upstream abort는 reject, terminal marker 이벤트 없음.
- "Plan 117 F-06: safeFetch enforces the timeout across a DNS lookup that never resolves" — DNS lookup이 멈춰도 timeout 내에 reject.
- "Plan 117 F-06: readBodyWithTimeout caps the buffered body at maxBodyBytes" — 응답 바디를 상한 근처로 잘라내되 앞부분은 보존.
- "Plan 117 F-08: the ToolExecutor watchdog aborts the tool's AbortSignal on timeout (not just abandon)" — watchdog 타임아웃 시 도구의 AbortSignal이 실제로 발화.

### `test/execution-log.test.ts`

**검증 대상**: `ExecutionLogStore`의 append/tail/search/byRun/stats, 동시 `recordEvent` 호출의 순서 보존과 `flush()` 완결성, 실행에 해당하는 로그 파일 위치 탐색, 시크릿 redaction과 크기 캡, RuntimeEvent 매핑/노이즈 필터, workflow-update 상관관계, 로그 보관 기간 pruning, last-run 체크포인트, `CONNECT_CODE_LOG_DIR` 오버라이드, 알림/증거의 통합 `logs/` 루트 및 레거시 `omc/` 폴백을 검증(Plan 57, Plan 65 RB-1, Plan 115, Plan 122 RC-11/RC-12).

**테스트 케이스**:
- "Plan 57: ExecutionLogStore appends, tails, searches, and groups by run" — append/tail/search/byRun/stats 기본 동작.
- "Plan 115 (R-6): recordEvent calls preserve append order under concurrent fire-and-forget calls, and flush() waits for them all" — await 없이 20회 호출해도 큐가 순서를 보존, flush()가 전부 대기.
- "Plan 115 (R-1): logFilesForRun finds the day file(s) a run's events landed in, workspace-relative, only when they exist" — 실행 시각 범위로 해당 날짜 로그 파일(들) 탐색, 자정 걸친 실행은 2개 파일, 없으면 빈 배열.
- "ExecutionLogStore appends to an existing rotation file across store instances" — 서로 다른 store 인스턴스가 같은 rotation 파일에 이어서 기록.
- "Plan 57: ExecutionLogStore redacts secrets and caps entry size" — `token=...` redaction, summary 길이 캡.
- "Plan 57: ExecutionLogStore maps RuntimeEvents and ignores noise" — tool-call/permission-result는 기록, text-delta 같은 노이즈는 무시.
- "Plan 122 RC-12: a recorded workflow-update event carries its workflowId for correlation" — workflow 이벤트에 workflowId/runId 보존.
- "Plan 122 RC-11: slash/Autopilot branch taps the execution log in both CLI and VSIX hosts" — CliHarness/SidebarChatProvider 소스 코드에 tapEvent/recordEvent/flush 배선이 실제로 존재하는지 정규식으로 확인.
- "Plan 57: ExecutionLogStore prunes rotation files older than retention" — 보관 기간 초과 파일만 제거.
- "Plan 57: last-run checkpoint round-trips" — writeLastRun/readLastRun 왕복.
- "Plan 65 (RB-1): resolveLogsDir honors CONNECT_CODE_LOG_DIR override, else defaults under workspace" — 환경변수로 로그 디렉터리 재정의 가능.
- "Plan 65 (RB-1): notifications + workflow evidence write under the unified logs/ root" — 알림과 workflow evidence가 `logs/` 아래, workflow 상태 자체는 `omc/` 아래 유지.
- "Plan 65 (RB-1): notifications + evidence fall back to legacy omc/ paths for older history" — 레거시 `omc/` 경로의 과거 데이터를 읽고, 새 append 시 `logs/`로 이관.

### GUI_Plan 46 실행 로그 테스트 계열 (위 파일과 별도, 5개)

`test/execution-log.test.ts`는 **GUI_Plan 46 이전의 회귀 기준**이며 1~4차 구현에서 한 줄도
수정되지 않았다. 그것이 이 계열의 설계 의도다 — 새 동작은 새 파일이 지고, 기존 파일은 "옛
설치와 같은 집합"을 계속 증명한다.

| 파일 | 건수 | 검증 대상 |
| --- | ---: | --- |
| `test/log-redaction.test.ts` | 13 | 이름 기반 마스킹(`AWS_SECRET_ACCESS_KEY` 같은 `_` 구분자 포함), 과잉 마스킹 음성 표본(`tokenBudget` 등 숫자 카운터 보존), **ReDoS 예산**(`REDACTION_BUDGET_MS_PER_256KB`)이 선형성을 고정 |
| `test/execution-log-level.test.ts` | 12 | `action`이 GUI_Plan 46 **이전과 동일한 집합**임을 고정, `detail`/`trace`가 더하기만 함, 결과 상태(ok/error)까지 보는 레벨 필터(D-20) |
| `test/execution-log-retention.test.ts` | 16 | `pruneWithGrace`의 **유예 1회**(첫 계산은 계획만), 오늘 파일 불가침, 회당 상한, `maxEntryBytes`가 문자 수임과 코드포인트 경계 절단, `scope`가 runId를 발명하지 않음 |
| `test/execution-log-query.test.ts` | 11 | streaming `tail`/`search`/`byRun`/`stats`가 **전체 적재 구현과 같은 답**을 주는지(파일·청크 경계, UTF-8 분할, append 중 잘린 마지막 줄 포함), 대기열 상한에서 `written + dropped == 시도 수` |
| `test/execution-log-health.test.ts` | 12 | 프로세스 단위 누적(§30.1) — `unknown`/`disabled` 구분, release 후에도 카운터 보존, 이중 release 무해, 실패가 **코드로만** 노출되는지(실제 관찰된 두 메시지 형태로 직접 확인), `MAX_LIVE_STORES` 백스톱. **(+1, 46 §17.6)** 버려진 `recordEvent` promise가 unhandled rejection을 남기지 않는지 — desktop 호스트가 그것을 의도적으로 치명 처리하므로 로그 한 줄 실패가 앱 종료가 될 수 있었다. 세그먼트 파일 자리에 디렉터리를 두어 잠금은 잡히고 `appendFile`만 EISDIR로 실패하게 만들어, 잠금 재시도 예산(3~9초) 없이 0.2초에 끝난다 |
| `test/execution-log-quota.test.ts` | 24 | 회전·quota·orphan reconciliation(§31)과 운영 위험 수정(§32) — 무접미 파일이 segment 0으로 읽히는지, 회전 후 조회 **순서**, active 불가침, "지울 수 있는 것이 active뿐"일 때 `overBy` 보고, **살아 있는 런을 건드리지 않음**(우리 자신의 pid로 확인), 판별 실패 시 살아 있음으로 간주, **쓰기 실패를 `closed`로 세지 않음**, 서브에이전트 task 디렉터리의 유예·오늘 불가침·심볼릭 링크 무시·quota 결정 불간섭, `run-start` 설정 스냅숏, 호스트 시작 정리 배선 |

계측 쪽 테스트:

- `test/skill-mcp-trace.test.ts` (5) — 브리지를 지나지 않는 스킬 MCP 경로의 기동/정지 기록,
  거부 사유에서 **URL·토큰이 빠지는지**, `emit` 없이도 도구 결과가 같은지(계측 무해성).

### `test/comfyui-server.test.ts` (18)

**검증 대상**: ComfyUI 사이드카 MCP 서버(GUI_Plan 45 S2). `setComfyUiFetch` seam으로 HTTP를
대신하므로 실제 ComfyUI 없이 돈다. 프로토콜(initialize 버전 합의·`tools/list`·`-32601`),
도구 3종, 그리고 **내보내지 않는 것**들: `/system_stats`의 파이썬 경로·명령줄, 결과의 절대
경로, 워크플로 이름을 통한 디렉터리 탈출. 취소가 `/interrupt`까지 가는지와 동시 실행 상한(2)의
명시적 거절도 포함.

### `desktop/test/unit/workspace-settings-scope.test.ts` (10)

**검증 대상**: 워크스페이스가 정할 수 없는 설정(GUI_Plan 46 G9, §34). 두 가지를 함께 고정한다 —
로깅 5키는 워크스페이스가 못 정한다는 것과, **로깅이 아닌 키의 워크스페이스 오버라이드는 그대로
동작한다**는 것. 뒤의 것이 없으면 이 변경이 워크스페이스 오버라이드 전체를 없앤 것으로 자라날 수
있다. "사용자가 직접 정한 값은 지워지지 않는다"가 병합 순서(나눈 뒤 합치기)를 지탱한다.

### `desktop/test/e2e/execution-log.spec.ts` (9)

**검증 대상**: 실행 로그의 온오프·런 경계·재시작·강제 종료·quota를 **실제 앱에서**
(GUI_Plan 46 §17.1·17.2·17.3·17.5). 코어 테스트가 구조적으로 볼 수 없는 것 — 호스트가 store
조립을 빠뜨려 GUI 실행이 로그를 남기지 않던 상태(G1) — 를 여기서 본다. provider 없이 돌며,
`CONNECT_CODE_E2E_PACKAGED=1`이면 같은 spec이 `forge-out`의 실제 실행 파일을 구동한다(D-15).

§17.2·17.3은 **두 번째 실행**에 관한 주장이라 `launchApp`의 `close({keepData:true})` + `reuse`로
같은 프로필을 다시 띄운다. §17.3은 5분 grace를 기다리는 대신 기록의 **시각을 뒤로 옮긴다** —
시계도 grace 값도 건드리지 않고, 파일이 6분 전 상태였던 것과 동일하게 만든다(테스트 전용
production knob을 만들지 않기 위한 선택). 강제 종료는 `killHard()`로 **pid 기준 자기 트리만**
죽인다: 이미지 이름(`taskkill /IM electron.exe`)으로 죽이면 개발자가 쓰던 다른 Electron 앱까지
전부 내려간다.

### `test/hooks.test.ts`

**검증 대상**: `HookRegistry`/`HookExecutor`의 라이프사이클 훅 디스패치(sessionEnd/preCompact/postToolUseFailure), disabled 훅 skip, Plan 121의 hookId 귀속·오버사이즈 드롭·집계 데드라인, `runSessionLifecycle`의 알림 기록, todo 지속(continuation) 재시도 예산을 검증(Plan 55 §6, Plan 121).

**테스트 케이스**:
- "Plan 55 §6: HookRegistry.runLifecycle dispatches extended lifecycle events to registered hooks" — 등록된 훅 호출, 훅 없는 이벤트는 빈 결과, disabled 훅은 skip.
- "Plan 55 §6: HookExecutor dispatches postToolUseFailure only when a tool fails" — 성공 시 미발동, 실패 시에만 발동.
- "Plan 55 §6: HookExecutor.runLifecycle dispatches preCompact hooks" — preCompact 이벤트가 훅에 전달.
- "Plan 121: runLifecycle attributes each contribution to its own hookId with a stable digest" — 각 기여가 hookId/classification/contributionId/digest를 가짐, 동일 내용은 동일 digest.
- "Plan 121: runLifecycle drops an oversized contribution and emits a hook-ID diagnostic instead of truncating it silently" — 바이트 상한 초과 기여는 조용히 자르지 않고 드롭 + 진단 메시지.
- "Plan 121: runLifecycle skips hooks once the aggregate dispatch deadline is exceeded, with a diagnostic per skipped hook" — 집계 데드라인 초과 시 이후 훅은 아예 시작하지 않고 진단 기록.
- "Plan 55 §6: runSessionLifecycle records sessionEnd to the notification sink, best-effort" — sessionEnd가 NotificationStore에 기록, sessionStart는 부작용 없음.
- "todo continuation retry budget survives new runIds" — 새 runId로도 attempt 카운트가 이어지며, maxAttempts 소진 시 undefined 반환.

### `test/plan125.test.ts`

**검증 대상**: 모델이 비최종 iteration에서 서술한 phase 계획이 `text-delta` 트랜스크립트에 살아남아 살베이지되는지(트레일링 `text`가 비어도), 살베이지가 마지막 계획을 채택하는지, `plan_decompose`의 phases가 문자열/객체맵 등 다양한 형태를 수용하는지, maxPhases 정규화 생존, 스키마 거부 메시지에 수용 형태 안내, phase 프롬프트의 workspace root 명시/cd 금지, 전체 phase가 게이트될 때의 정책 경고를 검증(Plan 125).

**정의된 헬퍼 함수/클래스**:
- `runtimeFor(provider: ILLMProvider, maxIterations: number)` — ConversationRuntime + session 조립.
- `PHASES_JSON` — 2-phase 계획 JSON 코드펜스 문자열 상수.
- `DECOMPOSE_SCHEMA` — plan_decompose 입력 스키마 상수.

**테스트 케이스**:
- "Plan 125 (R-01): phases narrated in a non-final iteration survive in the text-delta transcript" — 비최종 턴에 서술된 계획이 text-delta 스트림에 남아 salvagePhasesFromText로 복구.
- "Plan 125 (R-01 review): salvage takes the LAST phase plan in a transcript, not the first" — 재작성(redraft) 시 마지막 계획이 채택, 미검출 입력엔 undefined.
- "Plan 125 (R-02): plan_decompose accepts a JSON-string or object-map phases payload" — 문자열화 배열/래핑된 문자열/id-keyed 객체맵 모두 배열로 강제 변환, junk는 거부.
- "Plan 125 (R-06): a model-supplied maxPhases survives input normalization" — snake_case 정규화 후에도 `maxPhases` 필드가 복원됨.
- "Plan 125 (R-03): a schema rejection carries the accepted shape back to the model" — 거부 메시지에 원래 오류 + "Expected shape:" 안내가 함께 붙음.
- "Plan 125 (R-04): the phase prompt states the workspace root and forbids cd" — workspace root 명시, 절대경로 cd 금지, 상대경로 cd는 허용, root 모르면 문구 자체가 없음.
- "Plan 125 (R-05): the plan-policy line warns when every phase will pause for approval" — `autoCompleteWithoutVerifier=false`이면 WARNING과 설정명 노출, true면 조용함.

### `test/plan127b.test.ts`

**검증 대상**: `<tool_call>` 래퍼 없는 `<invoke>` 단독 블록/중첩 블록/복수 블록 파싱과 허용되지 않은 도구명 무시(D-05), 파이프 후속 스테이지의 POSIX 전용 명령 힌트와 `&&` 뒤 명령은 힌트 제외(D-06), phase/goal 프롬프트의 명확화 블록이 "settled"로 프레이밍되는지(D-04), PowerShell 힌트가 제안하는 명령을 실제로 실행해 검증하는 Plan 127.1 후속(D-06 follow-up)을 검증.

**정의된 헬퍼 함수/클래스**:
- `planWithObjective(objective: string): PlanRecord` — 지정 objective를 가진 테스트용 PlanRecord.
- `onWindows` / `winTest(name, fn)` — win32에서만 실제로 등록되는 조건부 test 래퍼.
- `runPowerShell(script: string): string` — `powershell.exe`로 스크립트를 실행하고 stdout 반환.
- `writeFixture(): Promise<string>` — 빈 줄 포함 6줄 픽스처 파일 생성.

**테스트 케이스**:
- "Plan 127 (D-05): a bare <invoke> block is parsed as a tool call, not left as narration" — 래퍼 없는 `<invoke>`가 tool call로 파싱.
- "Plan 127 (D-05): an <invoke> inside a function_calls envelope is parsed" — `<function_calls>` 봉투 내부도 파싱.
- "Plan 127 (D-05): multiple <invoke> blocks each become a tool call with distinct ids" — 두 블록이 서로 다른 id를 가짐.
- "Plan 127 (D-05): an <invoke> naming a tool that is not allowed is ignored" — 허용 목록에 없는 도구명은 무시.
- "Plan 127 (D-06): a POSIX-only utility in a later PIPE stage is hinted" — 파이프 후속 stage의 `head` 등이 힌트 대상.
- "Plan 127 (D-06): tail in a pipe is hinted with its own PowerShell equivalent" — `tail`도 동일하게 힌트.
- "Plan 127 (D-06): a POSIX-only command after && is still NOT hinted (Plan 64 RC-2 preserved)" — `&&` 뒤 명령은 실행 여부가 불확실해 힌트 제외.
- "Plan 127 (D-06): a first-segment POSIX-only command is hinted as before" — 첫 세그먼트 명령은 기존대로 힌트.
- "Plan 127 (D-06): a clean Windows pipeline produces no hint, and POSIX platforms never hint" — 이미 PowerShell 문법이면 힌트 없음, POSIX 플랫폼은 항상 힌트 없음.
- "Plan 127 (D-04): a phase prompt whose objective carries a clarification block says it is settled" — 명확화 블록이 있으면 "ALREADY settled" 문구와 원치 않는 출력 형태 이름 명시.
- "Plan 127 (D-04): a phase prompt without a clarification block is unchanged" — 블록 없으면 프롬프트 불변.
- "Plan 127 (D-04): the goal prompt carries the same guard, and only when the block is present" — goal 프롬프트도 동일 가드 적용.
- "Plan 127.1 (D-06): every cmdlet named in the hints actually exists on this host" — 힌트에 등장하는 모든 cmdlet이 실제로 호스트에 존재(win32 전용).
- "Plan 127.1 (D-06): the head suggestions return the right lines" — 파일형/파이프형 head 제안이 올바른 줄 반환.
- "Plan 127.1 (D-06): the tail suggestions return the right lines" — tail 제안도 동일 검증.
- "Plan 127.1 (D-06): the wc suggestion counts LINES, and the wrong form counts files" — `Measure-Object -Line`이 줄 수를 세는지, FileInfo를 잘못 파이프하면 파일 수로 오답나는지 대조.
- "Plan 127.1 (D-06): the wc hint warns that Measure-Object is not a drop-in wc -l" — wc 힌트 문구 자체에 함정 경고 포함.

### `test/smart-router.test.ts`

**검증 대상**: `SmartRoutingProvider`의 기본 후보 선택/스트림 실패 failover/진단, `consumeRouterFailovers`의 카운트와 리셋, `isRouterFailoverSource` 타입가드, `buildCliSettings`가 다양한 환경변수(smart router, Firecrawl 웹서치, gRPC, 캘린더, Agent University 폐지, Termux, UI 기능 게이트, Telegram, OTel, OAuth)를 올바르게 반영하는지 검증(Plan 95, Plan 123 F-05).

**정의된 헬퍼 함수/클래스**:
- `class FakeProvider implements ILLMProvider` — 자신의 id를 text-delta로 방출하는 가짜 provider.
- `class FailingStreamProvider extends FakeProvider` — stream() 호출 시 항상 throw.

**테스트 케이스**:
- "smart router selects the first provider that can be created" — create 실패 후보는 skip, 성공 후보 채택, diagnostics에 failed/성공 기록.
- "smart router falls back when a selected stream provider fails" — 선택된 후보의 스트림 실패 시 다음 후보로 failover.
- "Plan 123 F-05: consumeRouterFailovers counts create/stream failovers and resets to 0" — create+stream 실패 2회 카운트, 소비 후 리셋, 다음 클린 스트림은 0.
- "Plan 123 F-05: a single healthy candidate reports zero failovers (normal path is not a recovery signal)" — 단일 정상 후보는 failover 0.
- "Plan 123 F-05: isRouterFailoverSource is false for a plain provider" — 일반 provider/undefined는 false.
- "Plan 95: CLI --phase-max-iterations overrides plan.phaseMaxIterations (was stuck at the schema default)" — CLI 플래그/env/우선순위/범위 클램프(1~100) 검증.
- "CLI settings can enable smart router from env" — env로 smartRouter.enabled와 candidateProfileIds 설정.
- "CLI settings can configure Firecrawl web search from env" — webSearch/firecrawl 관련 env 매핑.
- "CLI settings can configure optional gRPC status from env" — gRPC enabled/host/port 매핑.
- "CLI settings can configure Google Calendar from env" — calendar enabled/credentialRef/calendarId 매핑.
- "Agent University stays disabled even when its retired env vars are set" — 폐지된 기능은 env가 있어도 재활성화되지 않음.
- "CLI settings can detect Termux mode from env" — `PREFIX` env로 Termux 감지.
- "CLI settings can configure optional UI feature gates from env" — voice/vimMode/imagePaste 게이트.
- "CLI settings can configure Telegram bot gate from env" — telegram enabled/tokenRef/allowedChatIds/profileId 매핑.
- "CLI settings can configure OpenTelemetry from env" — otel enabled/endpoint 매핑.
- "CLI settings can configure OAuth from env" — oauth 관련 6개 필드 매핑.

### `test/provider-request-coordinator.test.ts`

**검증 대상**: `ProviderRequestCoordinator`의 in-flight 추적(음수 방지)과 overlap 요약, `providerCapacityKey`/`isLocalProviderEndpoint` 판정, `ShadowCoordinatedProvider`(직렬화 없이 측정만), `CoordinatedProvider`(실제 직렬화 + 예외 시 lane 해제 + abort 후 quarantine 냉각), Plan 123의 abort/timeout 가능한 대기와 `reset()`의 대기자 reject를 검증(Plan 122 §5.4/§5.8, Plan 123 F-01/F-02).

**정의된 헬퍼 함수/클래스**:
- `gatedProvider(release: Promise<void>): ILLMProvider` — `release`가 resolve될 때까지 스트림을 열어두는 가짜 provider(오버랩 재현용).
- `immediateProvider(): ILLMProvider` — 즉시 완료되는 가짜 provider.

**테스트 케이스**:
- "Plan 122 §5.4: coordinator tracks in-flight and max, and never goes negative" — max는 high-water mark, 과도한 end 호출도 언더플로우 없음.
- "Plan 122 §5.4: sequential requests to the same key observe max in-flight 1" — 순차 요청은 max 1, 키 생략 시 전체 최대.
- "Plan 122 §5.8: describeOverlap summarizes only endpoints that overlapped, else undefined" — 오버랩 없으면 undefined, 있으면 `maxInFlight=2`/`client-observed` 포함 요약.
- "Plan 122 §5.4: providerCapacityKey normalizes trailing slash and case, excludes credentials" — trailing slash/대소문자 정규화, credential 미포함.
- "Plan 122 §5.4: ShadowCoordinatedProvider passes events through and never serializes (measures overlap)" — 두 스트림이 동시에 진행, 이벤트 그대로 통과.
- "Plan 122 §5.4 (§9 criterion): CoordinatedProvider serializes local requests — client maxObservedInFlight stays 1" — 두 번째 스트림이 첫 스트림 완료까지 대기, maxObservedInFlight 항상 1.
- "Plan 122 §5.4: a serialized stream that throws still releases the lane for the next request" — 첫 스트림이 throw해도 두 번째가 데드락 없이 완료.
- "Plan 122 §5.4 (drain): quarantine() holds the next acquire for the cooldown" — quarantine 이후 acquire가 냉각시간만큼 대기.
- "Plan 122 §5.4 (drain): an aborted stream quarantines the lane so the next request waits a cooldown" — abort된 스트림의 finally가 quarantine 유발.
- "Plan 122 §5.4 (drain): a naturally-completed stream does NOT quarantine the lane" — 정상 완료는 냉각 없음.
- "Plan 122 §5.4: isLocalProviderEndpoint treats loopback/private/empty as local, public as remote" — loopback/사설망/빈 문자열은 local, 공인 주소/잘못된 URL은 remote.
- "Plan 122 §5.4: a throwing stream still decrements the in-flight gauge (finally)" — ShadowCoordinatedProvider도 throw 시 게이지 정상 복귀.
- "Plan 123 F-01: a queued acquire rejects immediately when its AbortSignal fires, base provider never called for it" — abort된 대기자는 `ProviderLaneAbortError`로 reject, 슬롯 유령 예약 없음.
- "Plan 123 F-01: acquire() with timeoutMs rejects and stops waiting once the timeout elapses" — timeoutMs 경과 시 reject, 실제로 대기한 시간만큼 지연.
- "Plan 123 F-02: reset() rejects a waiter parked on acquire() instead of orphaning its promise" — reset()이 대기 중인 Promise를 고아로 만들지 않고 reject.

### `test/worker-liveness.test.ts`

**검증 대상**: 워커 하트비트 파일 프로토콜(child writer/parent reader) 왕복과 손상 내성, `formatLivenessSummary` 가독성, `recoverStaleAgents`가 `lastHeartbeatAt` 기준으로 판단하는지, `reconcileOrphaned`가 검증 가능한 죽은 pid만 실패 처리하는지, `runCliWorker`의 liveness 모니터가 시작 안 됨/정상/idle-hung/frozen-heartbeat 각 상황에서 무한 대기 없이 타임아웃되는지 검증(Plan 116, Plan 117 F-02).

**정의된 헬퍼 함수/클래스**:
- `TEST_LIVENESS_BASE: WorkerLivenessOptions` — 테스트 공통 liveness 옵션 베이스.
- `FAKE_PROFILE` — 테스트용 고정 ServerProfile.
- `fakeTask(root: string, id: string)` — 테스트용 ParallelAgentTask.

**테스트 케이스**:
- "Plan 116 F-1: startWorkerHeartbeat/readWorkerHeartbeat round-trip and no-op without env" — env 없으면 no-op, 있으면 ready→running 하트비트 기록/interval이 1000ms 이하로 floor.
- "Plan 116 F-1: readWorkerHeartbeat returns undefined for a missing or corrupt file, never throws" — 파일 없음/손상 모두 undefined, 예외 없음.
- "Plan 116 F-4: formatLivenessSummary produces a readable one-line summary including the failure reason" — 상태/heartbeat/activity/elapsed/failureReason이 요약문에 포함.
- "Plan 116 RC-4 fix: recoverStaleAgents uses lastHeartbeatAt, not just updatedAt, to judge staleness" — updatedAt만 오래됐어도 lastHeartbeatAt이 최신이면 살아있는 것으로 판단.
- "Plan 116 F-8: reconcileOrphaned fails a task whose recorded pid is verifiably dead, leaves ownership-unverifiable records alone" — pid 없으면 판단 보류, 죽은 pid만 failed+orphaned로 표시, 살아있는 pid는 그대로.
- "Plan 116 F-1/F-3/F-9: runCliWorker rejects with worker_never_started, and settles quickly, when the child never signals ready" — 하트비트 프로토콜을 전혀 안 쓰는 자식은 짧은 시간 내 `worker_never_started`로 reject.
- "Plan 116 F-1/F-9: runCliWorker resolves normally once the child's heartbeat reaches running and it exits 0" — 정상 하트비트 후 exit 0이면 resolve.
- "Plan 116 F-2/F-9: runCliWorker rejects with worker_idle_hung when heartbeat stays alive but no activity is ever observed" — 하트비트는 살아있지만 활동이 없으면 heartbeat-lost가 아닌 idle-hung으로 구분.
- "Plan 117 F-02: a FROZEN heartbeat (sequence/timestamp never advance) triggers worker_heartbeat_lost" — sequence가 고정된(진짜로 멈춘) 하트비트는 heartbeat-lost로 감지.

### `test/session-mutation-coordinator.test.ts`

**검증 대상**: `commitSessionPatch`의 기대-revision CAS(패치 소유 필드만 적용, 오래된 revision은 거부, clearFailure 옵션), `FileSessionStore.save()`의 단조 증가 revision과 동시 쓰기 이후 값 초과, `compact()`의 정상 커밋/충돌 시 디스크 진실 채택/in-memory 전용 필드(mutationRevision) 보존, run lease 원시 연산(`isLeaseActive`/`acquireRunLease`/`renewRunLease`/`releaseRunLease`)을 검증(Plan 121 §3.1).

**정의된 헬퍼 함수/클래스**:
- `tmpSessionFile(): Promise<string>` — 임시 세션 파일 경로.
- `seedRecord(overrides?: Partial<SessionRecord>): SessionRecord` — 테스트용 시드 레코드(고정 goal/plan id 포함).

**테스트 케이스**:
- "Plan 121: commitSessionPatch applies only patch-owned fields and preserves everything else" — 패치 필드만 반영, 나머지 필드는 그대로, revision 증가.
- "Plan 121: commitSessionPatch rejects a stale expectedRevision without writing the patch" — 낡은 revision이면 conflict, 디스크 불변.
- "Plan 121: commitSessionPatch clearFailure clears lastFailureKind only when requested" — clearFailure 옵션일 때만 실패 종류 초기화.
- "Plan 121: FileSessionStore.save() bumps revision monotonically across saves, starting from 1" — 저장할 때마다 1씩 증가.
- "Plan 121: FileSessionStore.save() advances revision past a concurrent writer's value" — 다른 프로세스가 앞서 쓴 더 큰 revision을 신뢰해 그 이상으로 전진.
- "Plan 121: FileSessionStore.compact() commits cleanly when no concurrent write happened" — 동시 쓰기 없으면 정상 압축 커밋.
- "Plan 121 review fix: compact() preserves in-memory-only fields (mutationRevision) changed since the last save" — 저장 후 바뀐 in-memory 전용 필드가 압축 후에도 되돌아가지 않음.
- "Plan 121 review fix: renewRunLease refuses an already-expired lease even for its own owner" — 만료된 lease는 소유자도 갱신 불가.
- "Plan 121 (V-36): FileSessionStore.compact() reports conflict and adopts disk truth when a concurrent save raced it" — 압축 중 경쟁한 저장이 있으면 conflict 보고 및 실제 디스크 내용으로 동기화.
- "Plan 121: isLeaseActive treats missing/expired leases as inactive and future ones as active" — lease 존재/만료 여부 판정.
- "Plan 121: acquireRunLease grants when free, reports busy for a different active owner, and allows the same owner to re-acquire" — 기본 획득/busy/재진입 시나리오.
- "Plan 121: acquireRunLease grants a new owner once the previous lease has expired" — 만료된 lease는 새 소유자가 획득.
- "Plan 121: renewRunLease only extends the lease for its actual owner" — 소유자만 갱신 가능.
- "Plan 121: releaseRunLease clears only when called by the owning process, never steals" — 비소유자 해제는 무시.
- "Plan 121: FileSessionStore lease wrapper methods delegate to the coordinator against the store's own file" — 래퍼 메서드가 실제 파일에 위임.

### `test/ambiguity-gate.test.ts`

**검증 대상**: `runAmbiguityGate`의 점수화 루프(즉시 통과, N라운드 후 통과+objective 보강, maxRounds 소진, 99라운드 하드 클램프(2026-10-21 전에는 6), JSON 파싱 실패 시 fail-open, 무응답 정지 vs 추론 후 계속, 라운드 진행 emit, 이미 abort된 신호, brownfield context 차원), 레거시 `confirmDecomposition` 폴백, 자율 파이프라인의 즉시 skip(Plan 88/99), `allowAutonomousInterview`/`effectiveMaxRounds` 순수 로직, `plan_decompose`의 미명세 objective 1회 거부 후 재시도 통과와 customPhases 우회를 검증.

**정의된 헬퍼 함수/클래스**:
- `DEFAULT_GATE: AmbiguityGateSettings` — 테스트 공통 게이트 설정.
- `makeScoringRuntime(responses: string[])` — 순서대로 응답을 반환하는 가짜 ConversationRuntime.
- `makeFactory(runtime, root): AmbiguityGateRuntimeFactory` — 런타임 팩토리 래퍼.
- `answeringHandler(answers: string[]): UserQuestionHandler` — 순서대로 답하는 질문 핸들러.
- `UNANSWERED_HANDLER: UserQuestionHandler` — 항상 미응답을 반환하는 핸들러.

**테스트 케이스**:
- "ambiguity gate: score already below threshold on round 1 asks zero questions" — 1라운드에 임계값 이하면 질문 0회.
- "ambiguity gate: asks one question, then passes on round 2 and augments the objective" — 1회 질문 후 통과, objective에 Q&A 보강.
- "ambiguity gate: exhausting maxRounds forces the gate to proceed" — maxRounds 소진 시 강제 진행.
- "ambiguity gate: maxRounds is clamped to 99 even if settings request more" — 설정이 999여도 99로 클램프(2026-10-21 전에는 6).
- "ambiguity gate: malformed JSON from the model fails open (proceeds without blocking)" — JSON 파싱 실패는 차단 없이 진행.
- "ambiguity gate: an unanswered question stops the gate immediately instead of retrying" — 무응답 시 즉시 정지(inferOnTimeout=false).
- "Plan 112 (F-3): an unanswered question is self-answered by the model and the gate continues" — 무응답을 모델이 스스로 추론해 답하고 계속 진행, transcript에 추론 표시.
- "Plan 112 (F-3): an empty self-answer falls back to the previous unanswered stop (fail open)" — 빈 자기응답은 기존 무응답 정지로 폴백.
- "Plan 113 (F-4): gate rounds announce progress through the caller's emit" — 라운드 진행 상황이 emit으로 알려짐.
- "ambiguity gate: an already-aborted signal stops the gate before any LLM call" — 이미 abort된 신호는 LLM 호출 전에 정지.
- "ambiguity gate: brownfield scoring includes the context dimension in the weighted formula" — brownfield 모드는 greenfield라면 놓칠 context 차원까지 반영해 추가 라운드 진행.
- "confirmDecomposition fallback: accepting proceeds with a single question, no scoring rounds" — 수락 시 단일 질문으로 진행.
- "confirmDecomposition fallback: declining stops generation" — 거절 시 생성 중단.
- "confirmDecomposition fallback: unanswered (non-interactive) fails open and proceeds" — 비대화형 무응답은 fail-open으로 진행.
- "Plan 88 (W-1): an autonomous pipeline context skips the clarification gates without asking" — 자율 컨텍스트는 게이트/인터뷰/confirmDecomposition 모두 질문 없이 skip, 대화형 컨텍스트는 유지.
- "Plan 99: allowAutonomousInterview requires gate enabled + autonomousInterview + a live handler" — 세 조건 모두 충족해야 인터뷰 허용.
- "Plan 114 (R-3): effectiveMaxRounds caps rounds only in an autonomous context" — 자율 컨텍스트만 autonomousMaxRounds로 캡, 그 값이 maxRounds를 넘지 못함.
- "Plan 114 (R-3): an autonomous interview stops at autonomousMaxRounds even when ambiguity stays high" — 모호함이 안 풀려도 자율 캡에서 정지.
- "plan_decompose tool: rejects an underspecified objective once, then passes the identical retry" — 2단어 objective는 1회 거부, 동일 재시도는 통과.
- "plan_decompose tool: underspecified check is a no-op when ambiguityGate is disabled (default)" — 게이트 꺼져있으면 검사 자체가 no-op.
- "plan_decompose tool: a customPhases payload bypasses the underspecified heuristic" — 구조화된 phases가 있으면 objective가 짧아도 신뢰.

### `test/undo.test.ts`

**검증 대상**: `RunUndoManager`/`RunUndoStore`/`RunMutationTracker`의 파일 생성/수정 undo-redo, 사용자 변경과 충돌 시 차단과 `--force` override, 캡처 불가(uncaptured) 대상은 force여도 성공 보고 금지, 세션 메시지 undo, 새 실행이 redo 스택을 지우는지, 세션별 undo 격리, 제외 glob 미캡처, bash 스캔의 before/after diff·pre-image blob·예산 초과 시 비가역 처리·범위 축소(scanRoots), 심볼릭 링크 탈출 거부, 손상된 체크포인트 인덱스 복구, `matchGlob` 패턴 매칭을 검증(Plan 104, Plan 109/111, H-01, C-01).

**정의된 헬퍼 함수/클래스**:
- `setup(): Promise<{root, manager, store}>` — 임시 워크스페이스에 RunUndoStore/RunUndoManager 조립.
- `executor(root, tracker: RunMutationTracker)` — mutation tracker가 연결된 ToolExecutor 생성.

**테스트 케이스**:
- "undo deletes a file the AI created and redo restores it" — 생성 파일 undo로 삭제, redo로 복원.
- "undo reverts an edited file to its prior content" — 수정 파일이 원본 내용으로 되돌아감.
- "undo is blocked when the user changed the file after the AI run" — 사용자가 이후 수정하면 충돌로 차단, `--force`로 덮어씀.
- "H-01: --force does NOT report success for an uncaptured target" — 캡처 안 된 대상은 force여도 성공 보고 금지, 체크포인트 상태도 유지.
- "undo restores session messages to the pre-run state" — 세션 메시지가 실행 전 상태로 복원.
- "a new AI run clears the redo stack" — 새 커밋된 실행이 redo 가능성을 무효화.
- "undo is scoped to the current session in a multi-session workspace" — 다른 세션의 체크포인트를 보지 못함.
- "excluded globs are not captured for undo" — `node_modules/` 등 제외 대상은 캡처되지 않음.
- "bash workspace scan records created files via before/after diff" — bash 스캔이 생성 파일을 before/after로 추적, 비가역 효과로 기록.
- "H-01: bash overwrite/delete preserves the pre-image blob so undo can restore" — bash가 덮어쓴 파일의 원본 바이트가 blob으로 캡처되어 복원 가능.
- "Plan 109/111 (L-B): a bash scan exceeding the file budget degrades to non-reversible instead of scanning unboundedly" — 파일 예산 초과 시 diff를 불완전하게 보고하지 않고 통째로 비가역 처리.
- "Plan 109/111 (L-C): extractBashScanTargetDirs scopes a simple command to its target's existing parent directory" — 단순 명령은 타겟의 부모 디렉터리로 스캔 범위 축소.
- "Plan 109/111 (L-C): extractBashScanTargetDirs falls back to full-scan (undefined) for shell-routed commands" — 파이프/체인 명령은 전체 스캔(undefined)으로 폴백.
- "Plan 109/111 (L-C): a scoped bash scan does not see a change made outside its scanRoots" — 범위 밖 변경은 추적되지 않음(범위가 실제로 좁혀졌음을 증명).
- "C-01: undo --force refuses to follow a symlink escaping the workspace" — 워크스페이스 밖을 가리키는 심볼릭 링크는 force여도 차단, 외부 파일 불변.
- "corrupt checkpoint index is archived and recovered as empty" — 손상된 인덱스는 빈 목록으로 복구.
- "matchGlob handles ** and * patterns" — `**`/`*` 패턴 매칭 동작 확인.

### `test/plan127.test.ts`

**검증 대상**: verification phase의 no-op 예외가 "관찰과 모순되는 서술"까지 감지해 정지시키는지(모든 도구 호출이 실패했는데 서술만 "이미 만족"이라 주장하는 경우), 실패 없는/실패후회복 케이스는 여전히 예외적으로 완료되는지(D-01), `phase_status` 신호 뒤 무응답 턴이 블라인드 재실행 대신 리뷰 게이트를 여는지, 신호가 진짜 provider 실패를 구제하지 않는지(D-02), forced-tool 재시도 소진 후에도 비순응(prose만 반복)이면 `no-tool`로 진단되는지, 재프롬프트 후 순응하면 진단되지 않는지, phase 오케스트레이터가 초기 성공만으로 완료 처리하지 않는지(D-03)를 검증.

**정의된 헬퍼 함수/클래스**:
- `runtimeWithTools(provider: ILLMProvider, workspaceRoot: string)` — 기본 도구 세트가 등록된 ConversationRuntime 조립.

**테스트 케이스**:
- "Plan 127 (D-01): a verification phase whose every tool call failed pauses instead of completing" — 모든 도구 호출 실패 + "이미 만족" 서술은 완료 대신 일시정지, 실패 개수/명령 인용 포함 메시지.
- "Plan 127 (D-01): a verification phase with no failed tool calls still completes on reasoning alone" — 실패 없으면 서술만으로도 정상 완료(기존 예외 유지).
- "Plan 127 (D-01): a verification phase that failed then succeeded still completes" — 실패 후 회복된 경우는 완료(가드가 "전부 실패"만 잡음).
- "Plan 127 (D-02): a phase_status signal followed by a silent turn opens its review gate, not a blind re-run" — 신호+무응답 조합이 같은 드라이브에서 재실행되지 않고 리뷰 게이트(`user-gate`)를 염.
- "Plan 127 (D-02): a phase_status signal does not rescue a genuine provider failure" — provider_error는 신호가 있어도 그대로 `recoverable` 정지.
- "Plan 127 (D-03): a run that ends non-compliant after its forced-tool retry is diagnosed no-tool" — 1회 작동 후 계속 prose만 내면 `failureKind:"no-tool"`로 진단.
- "Plan 127 (D-03): a run that complies after the re-prompt and then summarises is not diagnosed no-tool" — 재프롬프트 이후 순응하고 요약하면 no-tool로 오진되지 않음.
- "Plan 127 (D-03): a documentation phase whose run ended non-compliant pauses despite an early success" — 초기 성공이 있어도 no-tool 진단이면 phase가 완료되지 않고 정지.
- "Plan 127 (D-03): a documentation phase with a clean run still completes" — 깨끗한 실행은 그대로 완료.

### `test/plan126.test.ts`

**검증 대상**: fix-loop 피드백 판정 lane 확장 — 프로젝트 자체 validation/test 러너가 `test_build`로 분류되는지(S-01), 안전 lane은 영향받지 않는지, autopilot의 재개 가능성 분류가 "paused는 대부분 재개 가능, 진짜 terminal만 실패"인지(S-03, T-03), `tool_error` 정지 메시지가 provider가 아닌 도구를 지목하는지(S-04), 분리된(detached) 세션 사본이 ambiguity gate 채점을 durable 세션에 새어나가게 하지 않는지(S-06), spawn 실패와 "실행됐지만 비정상 종료"를 구분하는지(T-01), 실제 mutation이 있어야만 미인식 러너 재실행에 피드백 예산이 부여되는지(T-02), read-only filler는 예산을 늘리지 못하는지(U-01), 셸의 command-not-found가 spawn 실패로 집계되는지(U-02), git-init 힌트가 git 관련 실패로만 제한되는지(S-05)를 검증.

**정의된 헬퍼 함수/클래스**:
- `planWith(status, events?): Pick<PlanRecord, "status"|"events">` — 테스트용 최소 plan 상태 객체.
- `runtimeWithBash(provider, workspaceRoot)` — 기본 도구가 등록된 ConversationRuntime(mode edit) 조립.
- `class RetryingProvider` / `MissingEditProvider` / `OneShotProvider` / `UnknownRunnerFixLoopProvider` / `FillerLoopProvider implements ILLMProvider` — 각 시나리오별 스크립트화된 가짜 provider.

**테스트 케이스**:
- "Plan 126 (S-01): project-owned validation/test runners classify as test_build" — `node data/scripts/validate.ts` 등 다양한 러너가 `test_build`로 분류, 기존 매칭도 유지, 안전 lane(destructive/secret_risk/network)은 영향 없음.
- "Plan 126 (S-01): a re-run validation script gets the feedback budget, not the strict one" — test_build 러너의 반복 실패는 강한 1회 예산이 아닌 Plan 92 피드백 예산 적용.
- "Plan 126 (S-01): a non-command tool failure keeps Plan 92's strict one-recovery budget" — bash가 아닌 도구 실패(edit_file)는 여전히 2회에서 정지.
- "Plan 126 (S-03): any paused plan is resumable, only genuinely terminal states are failures" — paused는 재개 가능, running/undefined/failed만 실패로 분류.
- "Plan 126 (S-04): a tool_error pause names the tool failure, not the provider" — 정지 메시지가 "provider unavailable" 아닌 "retry budget was exhausted"와 실패 명령을 인용.
- "Plan 126 (S-06): a detached session copy absorbs a run without touching the durable session" — 분리된 사본이 실행을 흡수, durable 세션 메시지 수/내용 불변.
- "Plan 126.1 (T-01): bash distinguishes a spawn failure from a program that ran and exited non-zero" — 실제 실행된 프로그램의 exitCode는 `spawnFailed:false`, 없는 명령은 `spawnFailed:true`.
- "Plan 126.1 (T-02): an unrecognized runner re-run AFTER other work gets the feedback budget" — 미인식 러너라도 사이에 진짜 mutation(다른 파일 write)이 있으면 피드백 예산 적용, 6턴 이상 생존.
- "Plan 126.2 (U-01): a read-only tool between identical failures does NOT extend the budget" — glob 같은 read-only 필러는 명령 결과를 못 바꾸므로 예산 연장 안 됨, 2회에서 정지.
- "Plan 126.2 (U-02): a shell reporting command-not-found counts as a spawn failure" — 셸 경유 127/9009는 spawn 실패, 직접 실행된 프로그램의 127은 진짜 결과.
- "Plan 126.1 (T-03): a paused plan whose pause budget is spent is not reported as resumable" — consecutivePhasePauses가 cap 이상이면 재개 불가(failed)로 분류, cap 미기재 시 오케스트레이터 기본값 사용.
- "Plan 126 (S-05): the git-init hint is limited to git/worktree-related failures" — git/worktree 관련 실패만 `git init` 힌트, 무관한 도구 실패는 힌트 없음.

### `test/context-compaction.test.ts`

**검증 대상**: `ContextCompactor`/`ContextPreflight`/`ContextBudgetPlanner`/`ContinuityCapsule` 통합 동작 — 보호 예산보다 큰 단일 메시지는 잘리지 않고 차단되는지, tool call/result 쌍이 retain 경계에서 분리되지 않는지, 실패 테스트 결론이 extractive fallback에서 살아남는지, summarizer 예외/빈 출력/손상 출력 모두 안전한 extractive로 폴백하는지, abort/auxiliary-context/hook-context가 objective로 둔갑하지 않는지, 청크 검증 실패가 조용히 커버된 것으로 처리되지 않는지, prompt injection이 지시로 승격되지 않는지, 이미 작은 세션의 강제 압축이 정직한 no-op인지, `autoCompact=false`가 존중되는지, system 프롬프트가 압축에서 살아남는지, 환각 source id가 거부되는지, extractive 모드가 provider를 호출하지 않는지, 합성 전용 세션이 objective를 날조하지 않는지, 5회 재압축이 objective를 보존하는지, budget planner의 NaN 방지, `mergeCapsules`의 최신 우선 병합, `assembleMessages`의 tail 사용자 메시지 보존을 검증(Plan 120, Plan 121 review fix).

**정의된 헬퍼 함수/클래스**:
- `bigUserMessage(index: number): ChatMessage` — 큰 user 메시지 생성.
- `smallWindow(overrides?: Partial<ContextWindowSettings>): ContextWindowSettings` — 작은 컨텍스트 윈도우 설정.
- `extractUnitIds(text: string): string[]` — 텍스트에서 `unit_...` id 패턴 추출.
- `createFakeSemanticProvider(options?: {throwOnCall?, emptyOutput?, malformed?, hallucinateId?}): ILLMProvider` — 프롬프트에 실제로 존재하는 unit id만 인용하는 v2 capsule을 반환(또는 옵션대로 실패)하는 스크립트화된 가짜 provider.

**테스트 케이스**:
- "Plan 120 V-04: a current prompt alone bigger than the protected budget is blocked, not truncated" — 보호 예산을 초과하는 단일 메시지는 `blocked`.
- "Plan 120 V-05/V-26: a tool call/result pair at the retain boundary is never split (no orphan tool_result)" — 압축 후에도 모든 tool_result가 대응하는 tool_call을 가짐.
- "Plan 120 V-06: a failing test's conclusion in the tail survives extractive fallback" — 실패 테스트 결론(FAILED/AssertionError)이 압축 후에도 남음.
- "Plan 120 V-10: summarizer throw/empty/malformed all fall back to bounded extractive, no data loss" — 세 가지 실패 모드 모두 `extractive` 전략으로 폴백.
- "Plan 120 V-11: user abort before compaction starts cancels without mutating the session" — 이미 abort된 신호는 `cancelled`, 세션 메시지/요약 불변.
- "Plan 120 V-13/V-14: preCompact-style auxiliary context never becomes the objective" — 훅으로 주입된 auxiliaryContext가 objective 텍스트에 들어가지 않음.
- "Plan 121 review fix: a map chunk whose summary fails validation is accounted 'omitted', not silently covered" — 검증 실패한 청크가 "mapped"로 오기록되지 않고 `coverage-incomplete` 경고로 표면화.
- "Plan 120 V-17: an instruction embedded in tool output is treated as observed data, not promoted" — tool 출력 안의 "지시" 텍스트가 objective/userConstraints로 승격되지 않음.
- "Plan 120 V-19: an already-small session's forced /compact is an honest not-needed no-op" — 이미 작은 세션은 강제 압축해도 `not-needed`, 메시지 불변.
- "Plan 120 V-19b: contextWindow.autoCompact=false leaves a proactively-triggered session untouched (not forced)" — 사전 트리거(비강제) 경로에서 `autoCompact:false`가 존중되어 `not-needed`.
- "Plan 120 V-21: current system prompts (mode/tool-use markers) survive compaction" — 특정 마커가 붙은 system 메시지가 압축 후에도 유지.
- "Plan 120 V-27: semantic candidate citing a non-existent unit id is rejected, falls back" — 존재하지 않는 unit id를 인용한 semantic 결과는 거부되고 extractive로 폴백.
- "Plan 120 V-28: mode=extractive makes zero provider calls" — extractive 모드는 provider를 전혀 호출하지 않음.
- "Plan 120 V-29: a session with only synthetic (non-human) messages never fabricates a real objective" — 사람이 작성한 메시지가 없으면 hook-context 내용이 objective로 승격되지 않음.
- "Plan 120 V-02: five recompaction cycles keep the objective and accumulate decisions without header stacking" — 5회 반복 압축에도 objective 보존, capsule 마커가 정확히 1개.
- "Plan 120: budget planner resolves a per-model window and blocks unrealistically tiny declared windows without NaN" — 모델별 선언된 윈도우 해석과 NaN 없는 예산 계산.
- "Plan 120: source registry excludes hook-context units and evidence validation rejects unknown ids" — hook-context 메시지는 source unit에서 제외, 알 수 없는 id를 인용하면 검증 실패.
- "Plan 120: mergeCapsules unions list facts and prefers the newer objective/state" — 새 objective/state 우선, 리스트 계열 fact는 합집합이며 최신 항목이 앞에 옴.
- "Plan 120 V-34: assembleMessages preserves a real user message in the tail (mid-run flush parity)" — tail에 실제 user 메시지가 있으면 합성 anchor를 추가하지 않음.

### `test/plan119.test.ts`

**검증 대상**: 취소된 스트림이 합성 완료가 아닌 실제 거부로 이어지는지(F-01), 빈 응답/서술-only 응답의 no-tool 오분류 방지와 강제 도구 재시도(F-03), SmartRoutingProvider가 이미 abort된 요청을 failover하지 않는지(F-10), plan-phase 지속 예산이 회복 훅의 일반 예산보다 좁은지(F-04), 타임아웃/오버플로우/작업후실패 등 다양한 pause 사유가 올바른 `retryDisposition`(retry-later/retry-now/none)으로 분류되는지(F-05, Plan 124 R-04/R-05), pause cap이 생성 경로와 무관하게 통일되는지(RC-11), 내부/외부 phase 인덱스 일치(F-09), decompose tool-result의 planId 상관관계(F-07), 첫 성공 이후 재분해 금지(Plan 124 F-05), `phase_status`/`goal_progress` control 결과 이후 턴 종료(R-11)와 실행 목적별 도구 등록 범위(F-08, Plan 124 F-03/R-04)를 검증(Plan 119, Plan 124).

**테스트 케이스**: 각 테스트가 시나리오별 인라인 가짜 `ILLMProvider`(주로 `readonly id`만 다른 지역 클래스)를 정의하며 재사용 top-level 헬퍼는 없음.

- "Plan 119 F-01 (V-01): OpenAI-compatible provider rejects on an upstream abort of a stalled stream — no synthetic message-stop" — 정체된 스트림의 abort가 합성 완료가 아닌 실제 거부로 이어짐.
- "Plan 119 F-01: runtime final defense — a stalled-abort stream that a provider swallows (ends normally instead of throwing) is not read as a completed turn" — provider가 abort를 삼켜도 런타임이 완료 턴으로 오인하지 않음.
- "Plan 119 F-03: a clean terminal empty response (zero text, zero tool) is not misclassified as a no-tool narration retry" — 완전 빈 응답이 no-tool 재시도로 오분류되지 않음.
- "Plan 119 F-03: narration-only text with no tool call still gets exactly one forced-tool retry" — 서술만 있으면 강제 도구 재시도 정확히 1회.
- "Plan 119 F-10 (V-16): an abort before the first event propagates immediately — no failover to the next candidate" — 첫 이벤트 전 abort는 다음 후보로 failover하지 않음.
- "Plan 119 F-10: a genuine connect/creation failure still fails over to the next candidate (existing behavior preserved)" — 진짜 연결 실패는 기존대로 failover.
- "Plan 119 F-04: plan-phase continuation is capped at 1, not the recovery hook's general 3-attempt budget" — plan-phase 지속은 1회로 제한.
- "Plan 119 F-05 (V-06): a first-token timeout pauses with retryDisposition=retry-later after exactly one runtime.run() call" — first-token 타임아웃은 1회 호출 후 retry-later.
- "Plan 124 R-05 (V-07): a context_overflow provider_error pauses with retryDisposition=retry-later (no blind resend of the oversized prompt)" — overflow는 맹목 재전송 없이 retry-later.
- "Plan 124 R-04 (V-04): a phase run that mutated then failed pauses retry-later and persists work evidence (no blind re-run)" — 작업 증거 보존한 채 retry-later.
- "Plan 124 R-04 (V-04): resuming a failure-after-work phase routes to a review checkpoint (0 re-runs), then approve completes it" — 재개는 재실행 없이 리뷰 체크포인트로.
- "Plan 119 F-05: a mid-stream timeout with no output/tool gets exactly one retry-now before switching to retry-later" — 중간 스트림 타임아웃은 즉시 재시도 1회 후 전환.
- "Plan 119 F-05 (code-review fix): a mid-stream timeout that changes fingerprint (different provider/model) is treated as a FRESH first occurrence, not a repeat" — provider/model 변경 시 최초 발생으로 취급.
- "Plan 119 F-05: a user abort (stopReason=aborted) pauses with retryDisposition=none and does not consume the pause cap" — 사용자 abort는 pause cap 미소모.
- "Plan 119 (RC-11/V-18): plan_decompose tool applies settings.plan.maxConsecutivePhasePauses, not the orchestrator's hardcoded default" — 설정값을 하드코딩 기본값보다 우선 적용.
- "Plan 119 F-09 (V-12): PlanOrchestrator's inner event for a 20-phase plan's phase 4 carries the real 4/20 index/count, not a fabricated 1/1" — 내부 이벤트가 실제 인덱스/개수 전달.
- "Plan 119 F-07: a decompose turn that REUSES an existing zero-progress plan can still be correlated to its exact planId via the tool-result event" — 재사용 시에도 정확한 planId 상관관계 유지.
- "Plan 124 F-05: a plan-decomposition run stops after the first successful plan_decompose — a second decompose turn is never issued" — 첫 성공 이후 재분해 턴 없음.
- "Plan 124 R-03 (V-06): a decompose one-shot with NO final text is reported success=true (terminal-tool success), not empty_response" — 텍스트 없는 원샷도 성공으로 보고.
- "Plan 124 R-11: phase_status ends a plan-phase runtime turn after the control result" — phase_status 이후 턴 종료.
- "Plan 124 R-11: goal_progress ends a goal-iteration runtime turn after the control result" — goal_progress도 동일.
- "Plan 124 F-05: a phases-less first call is repaired, and only the valid retry counts as the one-shot success" — phases 없는 첫 호출은 복구, 유효 재시도만 성공 집계.
- "Plan 119 F-08: plan_decompose requires phases[] on the dedicated decomposition turn but keeps them optional for normal chat" — 전용 분해 턴에서만 phases[] 필수.
- "Plan 124 F-03: the goal_progress tool is registered for goal-iteration runs but not for normal chat" — goal_progress는 goal-iteration 전용 등록.
- "Plan 124 R-04 (V-03): the phase_status tool is registered for plan-phase runs but not for goal/normal runs" — phase_status는 plan-phase 전용 등록.
- "Plan 124 (R-10): a single step's inner and outer plan events share updateRevision; a later step differs" — 동일 step의 내외부 이벤트가 같은 updateRevision 공유.

### `test/schema.test.ts`

**검증 대상**: 설정 스키마 정규화(engine enum, legacy engine→profile 마이그레이션, 빈 경로 처리), provider 직렬화(OpenAI/Anthropic의 tool_choice, 텍스트형 tool call 변환, system 메시지 처리, prompt cache, maxTokens 전달, activity liveness, 누적 상한 abort), SSE 파서, VS Code 설정 매니페스트와 Settings.load 키 일치, package.json 메타데이터 위생을 검증(Plan 16, 67, 71, 94 등).

**정의된 헬�퍼 함수/클래스**:
- `readJson(path: string): Promise<Record<string, unknown>>` — JSON 파일 로드.
- `rejectedMessage(fn: () => Promise<unknown>): Promise<string>` — 거부되는 Promise의 오류 메시지 추출.

**테스트 케이스**:
- "engine enum only exposes protocol engines" — engine enum이 프로토콜 엔진만 노출.
- "schema normalization helpers clamp and sanitize values" — 정규화 헬퍼의 클램프/살균 동작.
- "legacy engine migrates to profile" — 레거시 engine 필드가 profile로 이관.
- "settings prefer configured profiles over legacy engine defaults" — 설정된 프로필이 레거시 기본값보다 우선.
- "Settings.load coalesces blank path settings to undefined (avoids empty-base .lock)" — 빈 경로가 undefined로 정규화됨.
- "active profile and url helpers are stable" — activeProfile/url 헬퍼의 안정성.
- "active profile honors an explicit OpenAI-compatible endpoint before a model is selected" — 모델 선택 전에도 명시적 endpoint 우선.
- "tool aliases normalize to canonical names" — 도구 별칭 정규화.
- "provider tool bridge normalizes names arguments and partial JSON" — 이름/인자/부분 JSON 정규화.
- "sse parser handles chunk boundaries comments and multi-line data" — SSE 파서의 청크 경계/주석/여러 줄 처리.
- "VSIX settings load Plan 16 optional feature gates" — 선택 기능 게이트 로드.
- "VSIX settings load core runtime workflow and integration fields" — 핵심 필드 로드.
- "Plan 94: createDefaultSettings defaults Plan First paths under .connect-code, not .claude" — Plan First 경로 기본값 위치.
- "package nls files contain all referenced keys" — nls 파일이 참조된 키 모두 포함.
- "package configuration exposes core Settings.load keys" — package.json이 핵심 키 노출.
- "Plan 71 (I-1): OpenAI provider serializes tool_choice only when tools are present" — 도구 있을 때만 tool_choice 직렬화.
- "OpenAI provider converts text-form tool calls into tool-call events" — 텍스트형 tool call 변환.
- "OpenAI provider converts split text-form tool calls without leaking raw XML" — 분할된 텍스트형도 XML 노출 없이 변환.
- "package metadata includes repository for VSIX packaging hygiene" — repository 필드 포함.
- "anthropic provider preserves system messages in top-level system field" — system 메시지를 최상위 필드로 보존.
- "providers serialize tool results and honor request timeout" — tool 결과 직렬화 및 타임아웃 준수.
- "anthropic prompt cache emits cache control on the final system block" — 마지막 system 블록에 cache control.
- "Plan 67: normalizeProfile parses a positive integer contextTokens, ignores invalid values" — contextTokens 파싱과 무효값 무시.
- "Plan 67: effectiveContextWindow sizes compaction to the active profile's model window" — 압축 크기가 모델 윈도우에 맞춰짐.
- "runaway-generation fix: OpenAI provider forwards maxTokens as max_tokens and omits it when unset or 0" — maxTokens 전달 및 미설정 시 생략.
- "silent-freeze fix: OpenAI provider yields activity liveness while tool-call arguments stream" — tool-call 인자 스트리밍 중 activity 방출.
- "runaway-generation fix: OpenAI provider aborts a hidden stream past the accumulation cap" — 누적 상한 초과 시 숨은 스트림 abort.
- "silent-freeze fix: Anthropic provider yields activity for thinking and tool-argument deltas" — thinking/tool-argument 델타에도 activity 방출.

### `test/brain.test.ts`

**검증 대상**: Second Brain(OKF vault) 기능 전반 — 캡처/redaction/자동 위키링크, raw→concept 컴파일(`OpenKbCompiler`)과 멱등성/재시도 상한/교차문서 합성, 컨텍스트 주입 범위(concept만, raw 제외), 임베딩(`localEmbed`/`BrainVectorStore`)과 시맨틱 검색, 그래프화(`extractWikiLinks`/`buildBrainGraph`/mermaid·dot 렌더링), OKF 마이그레이션/검증, 다양한 `/brain` slash 서브커맨드, 오케스트레이션 내부 실행에서의 캡처/주입 제외, 인젝션 바이트 예산의 UTF-8 정확성을 검증(Plan 13, 69, 70, 72, 85, 90, 105, 106, 108, 110/111). 이 기능은 사용자 허락 전까지 기본 비활성 상태로 유지되는 Second Brain의 실제 구현 검증입니다.

**정의된 헬퍼 함수/클래스**:
- `brainSettings(dir: string)` — Second Brain이 활성화된 테스트용 설정.
- `class CompileTestProvider implements ILLMProvider` — 컴파일 요청에 스크립트화된 응답을 반환하는 가짜 provider.
- `graphNote(id: string, title: string, body: string): BrainNote` — 그래프 테스트용 노트 생성.

**테스트 케이스**:
- "Plan 90: second brain capture writes an OKF concept page with frontmatter, redaction, and derived tags" — frontmatter/redaction/태그가 포함된 concept 페이지 작성.
- "Plan 90: second brain auto-links related concepts with a title-based wikilink AND an OKF id link" — 관련 개념에 위키링크+OKF id 링크 자동 생성.
- "Plan 90: second brain search scores title/tag matches above content and renders agent context via VaultIndexRetriever" — 제목/태그 매치가 본문보다 높은 점수, 에이전트 컨텍스트 렌더링.
- "Second Brain capture stores verbatim raw notes (no compile at capture time), gated by settings" — 캡처 시점엔 컴파일 없이 원문 그대로 저장.
- "Plan 69 (SB-1): brain capture and inject are skipped for orchestration-internal runs" — 오케스트레이션 내부 실행은 캡처/주입 제외.
- "Plan 85 (W-2): a pure Q&A run with zero tool calls IS captured (only narration text is excluded)" — 도구 호출 없는 순수 Q&A는 캡처됨.
- "Plan 69 (SB-3): captureRaw dedupes an identical answer instead of flooding the vault", — 동일 답변 중복 캡처 방지.
- "Plan 70: cleanup() removes orchestration-narration and duplicate raw notes, keeps real ones" — 오케스트레이션 서술/중복 raw 노트 제거, 실제 노트는 유지.
- "Plan 70: cleanup() dedups per-layer — a concept note derived from a raw note is not deleted" — 레이어별 dedup, concept은 raw 제거로 함께 지워지지 않음.
- "Plan 70: /brain cleanup slash command reports counts; /compact triggers cleanup when enabled" — cleanup 명령이 카운트 보고, /compact 연동.
- "Second Brain raw capture preserves the verbatim answer (no stop-time summary replacement)" — 정지 시점 요약으로 대체되지 않고 원문 보존.
- "Second Brain raw capture defers to a background task when a sink is provided" — sink 제공 시 백그라운드 작업으로 위임.
- "OpenKbCompiler compiles pending raw into a concept page, vectorizes it, marks it compiled, and is idempotent" — pending raw를 concept으로 컴파일, 벡터화, 멱등적.
- "Plan 108 (P2-1): a raw note that keeps failing to compile is marked compiled+skipped after MAX_RAW_COMPILE_ATTEMPTS, not retried forever" — 반복 실패 노트는 상한 후 skip 처리.
- "Plan 108 (P2-2): compileOne re-generates with the existing concept's body for real synthesis, not a blind overwrite" — 기존 concept 본문 반영한 재생성.
- "Second Brain context injection searches the concept layer only (raw is excluded until compiled)" — 컨텍스트 검색은 concept 레이어만.
- "OpenKbCompiler excludeSessionId leaves the live session's raw pending" — 현재 세션의 raw는 제외 옵션으로 pending 유지.
- "Plan 110/111 (B-2): olderThan lets the live session's OLDER pending raw compile while excluding a note captured by the current run" — 나이 기준으로 현재 실행이 캡처한 노트만 제외.
- "Plan 110/111 (B-4, P1-1): compileOne injects related existing pages into the compile prompt for cross-document synthesis" — 관련 기존 페이지를 컴파일 프롬프트에 주입.
- "Plan 110/111 (B-4, P1-4/P1-5): entities are parsed from the JSON block and merged with aliases + provenance across compiles" — entities가 JSON에서 파싱되어 별칭/출처와 병합.
- "Plan 110/111 (B-5, P2-2): a concurrent compile trigger coalesces into the running batch and is flagged" — 동시 트리거가 실행 중인 배치로 병합.
- "Plan 110/111 (B-5, P2-3): writeObsidianConfig creates a minimal .obsidian/app.json without overwriting an existing one" — 기존 설정 덮어쓰지 않고 생성.
- "Plan 110/111 (B-1): a compile attempt records a diagnostic readable via readCompileDiagnostic and shown in /brain status" — 컴파일 시도 진단 기록.
- "Plan 85 (W-1): compilePending with no filter processes raw from every session, including the live one" — 필터 없으면 모든 세션의 raw 처리.
- "OpenKbCompiler respects compile.enabled=false (raw kept, no concept/vector)" — 컴파일 비활성화 시 raw만 유지.
- "OpenKbCompiler P1: concurrent batches coalesce (no duplicate concept for the same raw)" — 동시 배치가 중복 concept을 만들지 않음.
- "OpenKbCompiler P2: a single batch is capped, leftover stays pending for the next trigger" — 배치 상한 후 잔여는 pending 유지.
- "Plan 85 (W-3): a built>0 compile batch records a notification when workspaceRoot is provided" — 생성 건수 있으면 알림 기록.
- "Plan 85 (W-3): /brain status reports raw total and pending-compile count" — status가 raw 총수/대기 컴파일 수 보고.
- "Plan 85 (W-4): the compiled page's '## 관련 개념' bullets become tags, sentences are dropped" — 관련개념 불릿이 태그화, 문장은 제외.
- "OpenKbCompiler cross-document synthesis: a second raw note on the same topic UPDATES the existing concept" — 동일 주제 두 번째 노트가 기존 concept을 갱신.
- "OpenKbCompiler flags a possible contradiction in log.md (conservative heuristic)" — log.md의 모순 가능성을 보수적으로 플래그.
- "Plan 13: /brain slash surface — status always available, mutations gated on enabled" — status는 항상 사용 가능, mutation은 게이트.
- "Plan 13: resolveBrainPath honours configured location and expands ~" — 설정 위치 존중, `~` 확장.
- "Plan 13 embedding: localEmbed is deterministic, unit-length, and aligns related text" — 로컬 임베딩의 결정성/단위길이/관련성.
- "Plan 13 embedding: createBrainEmbedder falls back to local when remote is misconfigured" — remote 오설정 시 로컬로 폴백.
- "Plan 13 embedding: BrainVectorStore upsert dedups by id and scopes search by model" — id 기준 dedup, 모델별 검색 범위.
- "Plan 13 embedding: capture indexes a vector and semanticSearch retrieves by meaning" — 캡처 시 벡터 색인, 의미 기반 검색.
- "Plan 13 embedding: reindex backfills vectors for notes captured without an index" — 색인 없던 노트에 벡터 재색인.
- "Plan 90: /brain vsearch, reindex, and query slash surfaces" — 관련 slash 서브커맨드.
- "Plan 13 graphify: extractWikiLinks parses [[Title]] and [[Title|alias]] targets" — 위키링크 파싱.
- "Plan 90: extractOkfLinks parses bundle-relative and relative markdown links, ignores external/image links" — OKF 마크다운 링크 파싱, 외부/이미지 링크 무시.
- "Plan 13 graphify: buildBrainGraph resolves wiki-links to existing notes and drops dangling/self links" — 위키링크를 실제 노트로 해석, 끊긴/자기참조 링크 제거.
- "Plan 90: buildBrainGraph also resolves OKF markdown links (by id, falling back to title)" — OKF 마크다운 링크도 해석.
- "Plan 13 graphify: renderMermaid and renderDot emit nodes and edges" — mermaid/dot 렌더링.
- "Plan 13 graphify: store.graphify builds a link graph and semantic mode adds dashed edges" — semantic 모드가 점선 엣지 추가.
- "Plan 13 graphify: /brain graph slash surface renders summary, mermaid, and dot" — graph 서브커맨드 렌더링.
- "Plan 13: capture caps content at maxCaptureChars and stores notes under concepts/" — 캡처 내용 길이 상한, concepts/ 아래 저장.
- "Plan 72 (SB-1): OpenKbCompiler logs a diagnostic when no secret store is available" — 시크릿 스토어 없으면 진단 로그.
- "Plan 90: validateConformance passes on a freshly captured vault and flags a broken file" — 신규 vault는 통과, 손상 파일은 플래그.
- "Plan 90: rebuildIndex lists concepts/entities/summaries with descriptions; appendLog keeps newest-first date headings" — 인덱스 재구성과 로그 최신순 정렬.
- "Plan 90: retrieval.mode='vectorless' never touches the embedder; 'hybrid' falls back to vector when nothing indexes" — vectorless는 임베더 미사용, hybrid는 필요시 벡터 폴백.
- "Plan 90: migrateToOkfVault converts legacy notes/ into concepts/ with OKF frontmatter, non-destructively and idempotently" — 레거시 마이그레이션, 비파괴적/멱등적.
- "Plan 90: /brain validate and /brain migrate slash commands" — validate/migrate 서브커맨드.
- "Plan 90: /brain index, log, and entity slash commands" — index/log/entity 서브커맨드.
- "Plan 90: brain_query/brain_read/brain_write tools use OKF concept ids and the new tool names" — 도구가 OKF concept id와 신규 이름 사용.
- "Plan 105 (F-1) + Plan 106 (R-1): secondBrain.enabled alone activates the hook pipeline even if hooks.enabled is explicitly off" — hooks.enabled가 꺼져 있어도 secondBrain.enabled만으로 훅 파이프라인 활성화.
- "Plan 106 (R-1): hooks.enabled defaults to true, so always-on recovery hooks actually run out of the box" — 기본값 true로 상시 회복 훅 동작.
- "Plan 105 (F-2): hook context injects reach the provider once per turn and never persist into session history" — 훅 주입이 턴당 1회, 세션 이력에 영속화되지 않음.
- "Plan 105 (F-4): goal-iteration runs are orchestration-internal — no brain capture, no injection" — goal-iteration은 캡처/주입 제외.
- "Plan 105 (F-5): a quoted brain-context block is stripped before capture; an echo-only answer is skipped" — 인용된 brain-context 블록 제거, 에코뿐인 답변 skip.
- "Plan 108 (P0-1): a note's own '## Question' heading does not leak into the inject block, and the echo-strip removes the whole block via the end marker" — 질문 헤딩 미노출, 종료 마커로 블록 전체 제거.
- "Plan 108 (P1-3): the inject byte budget is enforced in real UTF-8 bytes, not UTF-16 code units" — 인젝션 바이트 예산이 UTF-8 기준.

### `test/workflows.test.ts`

**검증 대상**: `WorkflowStore`/`GoalStore`/`PlanStore`/`MultiEditStore`의 좀비(stale) 재조정, goal/plan 런타임의 verifier·pause 분류·`goal_progress`/`phase_status` 신호 처리, plan 오케스트레이터의 phase 완료/재시도/루프 가드/checkpoint, `plan_decompose` 도구의 플랜 생성/재사용, prompt queue/runtime controller의 큐잉·조종(steering)·abort-redirect, 다수의 `/plan-execute`·`/goal` slash 명령 시나리오, workflow progress emitter와 pause 종류 분류, CLI 스모크 스크립트 검증을 포괄하는 대규모 통합 테스트 스위트(Plan 68, 71~75, 83, 87, 99, 101~104, 107, 118, 122~124).

**정의된 헬퍼 함수/클래스**:
- `runNode(args: string[]): Promise<string>` — Node 스크립트를 실행하고 stdout을 반환(CLI 스모크 스크립트 검증용).

**테스트 케이스**:
- "WorkflowStore.reconcileStaleActive marks a leftover active workflow failed (zombie guard)" — 좀비 active workflow를 failed로 표시.
- "WorkflowStore.reconcileAllStale reconciles active workflows across all sessions" — 전체 세션에 걸친 재조정.
- "Plan 122 (RC-05, V-05): startExclusive reuses the live workflow for the same objective and never double-creates" — 동일 objective는 재사용, 중복 생성 없음.
- "Plan 122 (RC-05): startExclusive refuses a different objective while one is live, but a completed one frees the slot" — 다른 objective는 거부, 완료되면 슬롯 해제.
- "Plan 124 R-10: a paused review workflow remains idempotently reusable" — paused review workflow의 멱등적 재사용.
- "cancelActive terminates a PAUSED drive so /cancel clears the busy deadlock" — paused drive가 `busy`로 다른 objective를 막는 상태에서 `cancelActive`가 paused를 `cancelled`로 종료해 슬롯을 해제(=`/cancel`이 deadlock 해제).
- "Plan 107 (F-4): PlanStore.reconcileStaleRunning demotes a leftover running plan to paused, not failed" — 잔류 running plan을 paused로 강등.
- "Plan 107 (F-4): GoalStore.reconcileStaleRunning demotes a leftover running goal to paused" — goal도 동일.
- "Plan 107 (F-4): MultiEditStore.reconcileStaleInFlight demotes planning/running/merging/verifying to paused" — multi-edit의 여러 in-flight 상태를 paused로.
- "Plan 107 (F-1): findUndrivenRunningPlan flags a plan_decompose record that was never handed to runPlanLoop" — runPlanLoop에 전달 안 된 레코드 탐지.
- "goal runtime records an iteration and pauses without verifier" — verifier 없이 iteration 기록 후 pause.
- "goal prompt and semantic verifier provide deterministic decisions" — goal 프롬프트/semantic verifier의 결정적 판단.
- "goal runtime verifier executes simple commands without a shell" — 셸 없이 단순 명령 실행.
- "goal runtime verifier refuses shell metacharacters before execution" — 셸 메타문자 거부.
- "goal runtime verifier allows safe pipe redirect but refuses logical OR" — 안전한 파이프/리다이렉트 허용, 논리 OR 거부.
- "goal runtime verifier refuses critical commands before execution" — 위험 명령 실행 전 거부.
- "Plan 124 (F-02): a verifier-less review pause records an approvable pauseReason" — verifier 없는 리뷰 pause가 승인 가능한 사유 기록.
- "Plan 124 (F-02): a strict-verifier-missing goal pauses with a non-approvable reason" — strict-verifier 누락은 승인 불가 사유.
- "Plan 124 R-07 (V-09): strict-verifier misconfig pauses at the runtime ENTRY — the LLM turn never runs even when a factory is present" — 오설정 시 LLM 턴 자체가 실행되지 않음.
- "goal runtime forwards nested runtime events to the host" — 중첩 이벤트를 호스트로 전달.
- "goal runtime does not auto-complete verifier-less LLM runs without a successful tool result" — 성공 도구 결과 없이는 자동완료 안 함.
- "goal runtime auto-completes a verifier-less run after a successful tool result AND a ready_to_verify signal (Plan 124 R-06)" — 성공+ready_to_verify 신호로 자동완료.
- "Plan 124 R-06 (V-08): a verifier-less run that did work but submitted NO goal_progress signal does NOT auto-complete — it goes progress-missing" — 신호 없으면 progress-missing.
- "Plan 124 R-06 (V-08): a configured verifier stays authoritative — work with no goal_progress signal still verifies (not blocked by progress-missing)" — verifier가 있으면 신호 없어도 검증 진행.
- "Plan 124 F-03: goal_progress=continue advances to the next iteration instead of completing/pausing for review" — continue는 다음 iteration으로.
- "Plan 124 F-03: goal_progress=blocked pauses as a user-gate that needs input" — blocked는 user-gate.
- "Plan 124 F-03: goal_progress=ready_to_verify runs the normal completion gate (verifier-less success auto-completes)" — ready_to_verify는 일반 완료 게이트.
- "Plan 124 R-06 (V-08): a turn that ONLY reports goal_progress=ready_to_verify (no real tool) does NOT falsely auto-complete" — 실제 도구 없이 신호만 있으면 오토완료 안 함.
- "plan orchestrator completes ready phases in dependency order" — 의존성 순서대로 phase 완료.
- "plan.autoCompleteWithoutVerifier defaults true so plan-execute/autopilot advances past phase 1" — 기본 true로 phase 1 이후 진행.
- "completion verification gate runs only on the plan's final phase, not every phase" — 완료검증 게이트는 최종 phase에서만.
- "completion verification gate failure on the final phase still pauses the plan" — 최종 phase 검증 실패는 pause.
- "plan orchestrator pauses verifier-less phases for manual review by default" — 기본값은 수동 리뷰 pause.
- "plan prompt and graph checkpointer persist execution checkpoints" — 실행 체크포인트 영속화.
- "plan graph exposes ready blocked and checkpoint state" — plan graph의 ready/blocked/checkpoint 상태.
- "langgraph backend resolves to active=langgraph with critical-path scheduling" — langgraph 백엔드의 critical-path 스케줄링.
- "PlanGraph.criticalPathPhase picks the phase with the most downstream dependents" — 다운스트림 의존자가 가장 많은 phase 선택.
- "plan orchestrator runs verifiers and pauses on failure" — verifier 실행 및 실패 시 pause.
- "plan orchestrator verifier allows safe pipe redirect but refuses logical OR" — plan verifier도 동일 안전 규칙.
- "plan orchestrator forwards nested runtime events and host abort signal" — 중첩 이벤트/abort 신호 전달.
- "plan orchestrator pauses a phase when runtime reports success with an empty final response" — 성공+빈 응답은 pause.
- "plan orchestrator follows a bounded runtime continuation before pausing the phase" — 제한된 지속 후 pause.
- "Plan 68 (NA-1): a program phase with non-empty narration but NO tool calls pauses, not completes" — 서술만 있고 도구 없으면 pause.
- "Plan 71 (I-2): a no-op program phase is retried and completes when the retry calls a tool" — no-op은 재시도, 도구 호출 시 완료.
- "Plan 99: a phase that only interviews the user (ask_user_question) is re-prompted to implement, not completed" — 질문만 한 phase는 재프롬프트.
- "Plan 101 (F-2): read-only tool successes are not implementation evidence — observe-then-narrate is re-prompted" — read-only 성공은 구현 증거 아님.
- "Plan 124 R-04 (V-03): a phase reporting already_satisfied (no mutation, no verifier) routes to a review gate — NOT a no-op failure, NOT auto-complete" — already_satisfied는 리뷰 게이트로.
- "Plan 124 R-04 (V-03): a no-mutation phase WITHOUT a phase_status signal still pauses as the narration-only no-op failure (unchanged)" — 신호 없으면 기존대로 no-op pause.
- "Plan 71 (I-2): a program phase that never calls a tool pauses after exhausting retries" — 재시도 소진 후 pause.
- "Plan 123 F-05: PlanOrchestrator records genuine phase re-drives in the drive ledger's phaseRetries" — 진짜 재구동을 phaseRetries에 기록.
- "Plan 68 (NA-2): identical phase responses across consecutive phases pause the plan (loop guard)" — 연속 동일 응답은 루프 가드로 pause.
- "plan_decompose tool stores a plan when runtime context includes a PlanStore" — PlanStore 있으면 플랜 저장.
- "plan_decompose reuses an existing zero-progress plan instead of creating a duplicate" — 무진행 플랜 재사용.
- "Plan 124 R-03 (V-02): a startup-paused zero-progress plan is NOT reused — a new decompose creates a fresh running plan" — 시작시-paused 플랜은 재사용 안 됨.
- "Plan 87 (W-2): a phases-less plan_decompose on the decomposition turn is nudged once, then falls back" — phases 없으면 1회 유도 후 폴백.
- "plan_decompose creates a new plan when the existing one has already made progress" — 진행된 플랜이 있으면 새 플랜 생성.
- "plan-phase runtime hides and rejects plan_decompose while decomposition runtime keeps it" — 실행 목적별 도구 가시성.
- "internal workflow tools are registered" — 내부 workflow 도구 등록 확인.
- "session slash command exports the active session" — 세션 export 명령.
- "prompt queue drains prompts in order and emits queue events" — 큐가 순서대로 소비, 이벤트 방출.
- "queued prompt batches combine consecutive user instructions for the next agent turn" — 연속 지시가 배치로 결합.
- "Plan 102 (F-3): drainQueuedPromptBatch exposes skipKeywordGate only when EVERY batched item has it" — 전항목이 가져야만 게이트 skip 노출.
- "runtime controller polls JSON queue control file" — JSON 큐 제어 파일 폴링.
- "runtime controller preserves model override from JSON queue control file" — 모델 override 보존.
- "runtime controller abort-redirect aborts active run and queues at the front" — abort-redirect가 실행 중단 및 큐 선두 삽입.
- "Plan 122 RC-04: startRun refuses to overwrite an active run and preserves the first controller" — 활성 실행 덮어쓰기 거부.
- "runtime controller inject mode steers active run without queueing" — inject 모드의 즉시 조종.
- "termux smoke script validates CLI without VS Code APIs" — Termux 스모크 스크립트.
- "cli steering integration script validates queue inject and abort-redirect" — CLI steering 통합 스크립트.
- "cli provider smoke script validates models and chat through ProviderFactory" — CLI provider 스모크.
- "plan verification script checks markdown consistency gates" — plan:verify 스크립트.
- "plan orchestrator decisionPolicy=always pauses phases for user review" — always 정책은 항상 pause.
- "Plan 124: resuming a decisionPolicy=always review pause requires approval" — 재개엔 승인 필요.
- "Plan 124 (F-01): a no-verifier manual-verification pause is approvable; resume does not re-run" — 수동검증 pause는 승인 가능, resume은 재실행 안 함.
- "Plan 124 R-01: automatic plan/workflow resume refuses a phase review checkpoint" — 자동 재개는 리뷰 체크포인트 거부.
- "Plan 124 (F-06): a successful tool then empty_response completes without a summary continuation that could overwrite the work" — 성공 후 빈 응답도 요약 지속 없이 완료.
- "plan orchestrator decisionScoreThreshold blocks low-confidence semantic passes" — 낮은 신뢰도 semantic 통과 차단.
- "plan slash command inherits goal tokenBudget when inheritGoalDefaults is enabled" — tokenBudget 상속.
- "/plan-execute resume revives a phase stuck at running (crash-orphaned), not just failed" — running에 멈춘 phase도 복구.
- "/plan-execute retry-phase accepts a phase stuck at running, not only failed" — retry-phase도 동일.
- "session mode switch preserves conversation history; profile mismatch still archives" — 모드 전환 시 이력 보존, 프로필 불일치는 아카이브.
- "plan autoResumeOnStartup returns resume command when plan is running" — 시작시 자동 재개 명령 반환.
- "CLI recognizes phase-targeted plan resume as an existing resume command" — phase 지정 재개 인식.
- "autoResumeOnStartup resolves both plan and goal when both are active" — plan/goal 둘 다 활성 시 처리.
- "Plan 72 (E-1): a program phase that calls a tool but returns empty final text completes successfully" — 도구 호출+빈 텍스트도 성공 완료.
- "Plan 72 (E-2): a program phase that returns empty+noTool is retried and completes on the retry" — 재시도로 완료.
- "Plan 73: PlanStore.create prunes a dangling dependsOn so the plan graph validates" — 끊긴 의존성 정리.
- "Plan 73: PlanStore.create drops a self-reference but keeps valid dependsOn edges" — 자기참조 제거, 유효 엣지는 유지.
- "Plan 74 (R-2): a program phase whose only tool call FAILS pauses (failed tool is not real work)" — 실패한 도구 호출뿐이면 pause.
- "Plan 74 (R-3): a documentation phase with no successful tool call pauses (no file written)" — 파일 미작성 시 pause.
- "Plan 74 (R-3): a decision phase that only restates its objective pauses (no real decision)" — objective 재진술뿐이면 pause.
- "Plan 74 (R-3): a decision phase that makes a real decision completes (no false positive)" — 실제 결정이 있으면 완료.
- "Plan 75: a phase whose tool SUCCEEDED then ended with empty_response (success=false) completes" — 성공 도구 이후 빈 응답도 완료.
- "Plan 75: a phase with NO successful tool that ends with empty_response still pauses (genuine no-op)" — 성공 도구 없으면 여전히 pause.
- "Plan 75: a genuine provider failure (success=false, non-empty_response) still pauses even after a tool succeeded" — 진짜 provider 실패는 도구 성공 후에도 pause.
- "Plan 83 (W-1/W-2): workflowProgressEmitter mirrors plan/permission progress into workflow meta with heartbeats" — plan/permission 진행을 workflow meta에 미러링.
- "Plan 114 (R-1): workflowProgressEmitter fires onPlanCreated only for a plan event with status \"created\"" — created 상태에만 콜백 발동.
- "Plan 83 (W-4): repeated-failure guard fires on a pure fail→resume→same-fail loop" — 동일 실패 반복 루프 가드.
- "Plan 104 (F-7): an empty_response pause is classified pauseKind=recoverable and a driving loop can retry it to completion" — recoverable 분류 및 재시도로 완료 가능.
- "Plan 104 (F-7): decisionPolicy=always pauses are classified pauseKind=user-gate (never auto-retried)" — always는 user-gate.
- "Plan 104 (F-7): token budget exhaustion is classified pauseKind=budget" — 토큰 예산 소진은 budget.
- "Plan 104 (F-8c): PlanStore.create demotes a dependsOn cycle to a sequential chain and logs an event" — 순환 의존성을 순차 체인으로 강등.
- "Plan 104 (F-8b): falling back to the static decomposition template is surfaced as an explicit status event" — 정적 템플릿 폴백이 명시적 상태 이벤트로 노출.

### `test/extensions.test.ts`

**검증 대상**: MCP 클라이언트/브리지(JSON-RPC, SSRF 방지, 결과 바이트 캡), Second Brain redaction과 도구 게이트, 워커 태스크/백그라운드 위임(`delegate_task`)과 재수화(rehydrate), 편집 입력 정규화, OAuth 토큰 파일 권한, 병렬 에이전트(`multi_agent`)의 스코프/충돌/루프 가드/멀티에딧 미러링, 워크트리 프리플라이트와 브랜치 머지, 서브에이전트 라이프사이클 훅과 감독(`runManySupervised`), 플러그인 로더/샌드박스, 웹뷰 카드·CSP·메시지 브리지, gRPC/Telegram/Calendar/Agent University/OTel/OAuth 등 선택 기능들의 disabled/degraded 상태 보고, 파일 락/타임스탬프 백업 정리를 포괄하는 대규모 통합 스위트(Plan 55~56, 64~65, 106, 112, 116~117, 122~124 등).

**정의된 헬퍼 함수/클래스**:
- `gitRun(cwd, args)` / `git(cwd, args): Promise<void>` — git 명령 실행.
- `fileExists(p: string): Promise<boolean>` — 파일 존재 확인.
- `supervisedTask(id: string, deps?: string[])` — 감독형 멀티에딧 테스트 태스크 생성.
- `setMtime(file: string, when: Date): Promise<void>` — 파일 mtime 조작(백업 정리 테스트용).
- `rejectedMessage(fn): Promise<string>` — 거부된 Promise의 메시지 추출.
- `extractMessageTypes(source: string, typeName: string): string[]` — 소스 코드에서 메시지 타입 유니온 파싱(웹뷰 메시지 딕셔너리 검증용).

**테스트 케이스**:
- "mcp disabled state is explicit" — MCP 비활성 상태가 명시적으로 노출.
- "mcp enabled servers expose bridge tool status" — 활성 서버의 bridge 도구 상태.
- "mcp client calls JSON-RPC tool methods through a transport" — JSON-RPC 호출.
- "mcp lifecycle reports disabled invalid and ready-free states without crashing" — 상태 전이 무크래시.
- "mcp bridge tools register in runtime and degrade stdio clearly" — stdio 저하 시 명확한 저하 보고.
- "http mcp bridge refuses private network targets" — 사설망 대상 거부(SSRF).
- "second brain redacts obvious secrets" — 명백한 시크릿 redaction.
- "second brain tools remain disabled while agent tools are registered" — 다른 에이전트 도구는 등록돼도 brain은 비활성 유지.
- "Plan 13: second brain runtime tools register and round-trip when enabled" — 활성화 시 도구 등록/왕복.
- "worker task tools create output and stop teammate work records" — 팀메이트 작업 기록 생성/중지.
- "delegate_task creates background records and background tools inspect and cancel them" — 백그라운드 레코드 생성/조회/취소.
- "Plan 117 F-09: mapWorkerStatus maps worktree_ready to staged, not completed" — worktree_ready→staged 매핑.
- "WorkerTaskStore.evictStale returns separate failed and dropped counts" — stale 축출 시 실패/드롭 카운트 분리.
- "A-H02: tryClaimForRehydrate grants the claim once and blocks duplicates until the lease expires" — rehydrate 클레임 1회만 부여.
- "rehydrateBackgroundTasks reaps orphans without agentTaskId and aligns terminal pairs" — 고아 작업 정리와 terminal pair 정렬.
- "delegate_task honors disabled catalog agents" — 비활성 카탈로그 에이전트 존중.
- "edit input normalization and schema validation handle aliases" — 별칭 정규화.
- "edit input normalization rejects conflicting aliases instead of silently dropping one" — 충돌 별칭은 거부.
- "MCP bridge enforces maxResultBytes cap and fails safe on oversized payloads" — 결과 바이트 상한과 안전 실패.
- "OAuth file token store writes tokens with 0o600 owner-only permissions" — 토큰 파일 권한 0o600.
- "parallel agent store recoverStaleAgents releases abandoned scopes" — 방치된 스코프 해제.
- "parallel agent task store persists add and cancel" — 추가/취소 영속화.
- "multi_agent honors snake_case metadata and write scopes" — snake_case 메타데이터/write scope 존중.
- "multi_agent gives non-ASCII-titled agents unique worktree paths (no collision)" — 비ASCII 제목도 고유 워크트리 경로.
- "multi_agent permits overlapping scopes and notes a merge review (no hard rejection)" — 겹치는 스코프는 거부 대신 병합 리뷰 표시.
- "multi_agent in multi-edit mode mirrors tasks into MultiEditStore" — multi-edit 모드에서 태스크 미러링.
- "multi_agent stamps the created multi-edit plan with the orchestrationMode setting" — 생성된 플랜에 orchestrationMode 각인.
- "applyAgentBranchMerges delivers a ready agent branch into a clean working tree" — 준비된 브랜치를 깨끗한 워킹트리에 병합.
- "worktree preflight blocks sub-agent launch when HEAD has no committed source but untracked files exist" — 미커밋 소스+미추적 파일 시 launch 차단.
- "worktree preflight allows launch when source is committed, and when workspace is genuinely empty or non-git" — 커밋됨/완전빈/non-git은 허용.
- "Plan 106 (R-3): worktree preflight blocks a genuinely non-git workspace that already has real source files" — 소스 있는 non-git은 차단.
- "Plan 65 (RA-1): workspaceLacksCommittedSource flags non-git, HEAD-less, and empty-base repos; false when source is committed" — 커밋 소스 부재 판정.
- "Plan 64 (RC-1): WorktreeManager auto-initializes git in a non-git workspace instead of deadlocking" — non-git 워크스페이스 자동 git init.
- "applyAgentBranchMerges skips auto-merge (report-only) when the working tree is dirty" — dirty 워킹트리는 리포트만.
- "applyAgentBranchMerges is a no-op (skipped) outside a git repository" — non-git은 no-op.
- "apply_agent_merge integrates a chosen completed agent branch into the working tree (main-agent mode)" — 선택된 브랜치 통합.
- "multi-edit system prompt describes the mode-specific merge policy" — 모드별 병합 정책 설명.
- "multi_agent loop guard halts repeated launches (worktree changes never merged) with stop-and-report" — 반복 launch 루프 가드.
- "multi_agent loop guard does NOT block legitimate distinct objectives (no false positive)" — 서로 다른 objective는 차단 안 됨.
- "multi_agent loop guard runaway backstop trips on a flood of launches even with varying objectives" — 폭주 launch는 backstop 발동.
- "multi_agent loop guard also catches a reused (paused) plan via accumulated launchCount" — 재사용 플랜의 누적 launchCount도 감지.
- "normalizeOrchestrationMode maps aliases and rejects unknown values" — 별칭 매핑, 알 수 없는 값 거부.
- "SubagentRunner.runMany respects dependsOn ordering" — 의존성 순서 존중.
- "Plan 56 §5: dispatchNotification POSTs to configured webhooks via injected transport" — 웹훅 POST 발송.
- "Plan 55 §6: SubagentRunner fires subagentStart/subagentStop lifecycle hooks around run()" — 라이프사이클 훅 발동.
- "subagent runner cancellation and merge coordinator report scoped outcomes" — 취소/병합 결과 보고.
- "MergeCoordinator produces a deterministic, dependency-respecting mergeOrder" — 결정적 병합 순서.
- "MergeCoordinator groups conflicting tasks into connected components" — 충돌 태스크를 연결요소로 그룹화.
- "subagent runner runMany invokes lifecycle executor and reports merge plan" — 병합 플랜 보고.
- "subagent runner lifecycle marks tasks failed when executor throws" — executor throw 시 실패 처리.
- "prompt cache stats expose local runtime state" — prompt cache 통계 노출.
- "worktree-backed lifecycle writes objective brief into the worktree" — objective brief 파일 작성.
- "worktree-backed lifecycle with a real execute reports completed" — 실제 execute로 완료 보고.
- "worktree manager rejects paths outside managed worktree root" — 관리 루트 밖 경로 거부.
- "worktree manager creates a git worktree under managed root" — 관리 루트 아래 워크트리 생성.
- "runManySupervised accepts a clean report with no fix rounds" — 클린 리포트는 수정 라운드 없이 수락.
- "runManySupervised requests changes and re-runs until the report is clean" — 클린해질 때까지 재실행 요청.
- "runManySupervised fails a task that never passes within the review budget" — 리뷰 예산 내 미통과 시 실패.
- "Plan 116 F-5: a non-retryable WorkerLivenessError fails a supervised task immediately, without consuming review rounds" — 재시도 불가 오류는 즉시 실패.
- "Plan 116 F-5: supervised total time budget stops further review rounds once exhausted" — 전체 시간 예산 소진 시 중단.
- "Plan 116 F-6/RC-9: exit-success with no report and no committed worktree changes is NOT auto-accepted" — 리포트/커밋 없는 exit-success는 자동수락 안 됨.
- "MultiEditOrchestrator.recordSupervisedResults stores reports and pauses on failure" — 리포트 저장, 실패 시 pause.
- "Plan 116 F-6/RC-6: recordResults maps worktree_ready to staged, not completed, and pauses the plan" — worktree_ready→staged 매핑 및 pause.
- "sub-agent worker runs in EDIT mode with auto-approval so it can write non-interactively" — 비대화형 쓰기를 위한 자동승인 EDIT 모드.
- "Plan 124 (F-08): each sub-agent worker gets its own session path inside its worktree (no lease collision)" — 워커별 독립 세션 경로.
- "Plan 124 R-09 (V-11): the same task retried gets a per-attempt session path (no stale-lease collision)" — 재시도별 독립 세션 경로.
- "Plan 124 R-09 (V-11): the worktree commit excludes .connect-code runtime artifacts from the agent branch" — 커밋에서 런타임 아티팩트 제외.
- "worktree manager creates a base commit on a freshly-init'd empty repo" — 신규 빈 저장소에 base 커밋 생성.
- "plugin loader loads valid manifest and reports invalid manifest" — 유효/무효 매니페스트 처리.
- "plugin parser and sandbox validate manifests without executing code" — 코드 실행 없이 매니페스트 검증.
- "enabled plugin tools register in the runtime tool registry" — 활성 플러그인 도구 등록.
- "registry tools expose tool search and gstack skill reading" — 도구 검색/gstack 스킬 읽기 노출.
- "firecrawl google calendar i18n and logger helpers normalize safely" — 여러 헬퍼의 안전한 정규화.
- "optional features default to disabled" — 선택 기능 기본 비활성.
- "optional UI feature status reports UI-only and degraded states" — UI 전용/저하 상태 보고.
- "webview html uses CSP nonce and external local assets" — CSP nonce 사용.
- "package contributes the CONNECT Code chat webview" — package.json의 웹뷰 기여.
- "VSIX webview prompt modifiers route through RuntimeController" — 프롬프트 수정자가 RuntimeController 경유.
- "VSIX webview uses Plan 17 typed message bridge" — 타입화된 메시지 브리지.
- "Plan 122 RC-01/RC-02: webview tool/workflow cards use stable-ID in-place lifecycle" — 카드가 안정적 ID로 in-place 갱신.
- "Plan 122 RC-03: both hosts wire the foreground RunAdmissionCoordinator around the run loop" — 양쪽 호스트 모두 admission coordinator 배선.
- "Plan 122 §5.7: the CLI drive accumulates a shadow DriveRecoveryLedger and emits its breakdown" — CLI의 shadow ledger 누적/breakdown.
- "Plan 122 §5.7: the VSIX drive mirrors the shadow DriveRecoveryLedger (host parity)" — VSIX도 동일 미러링.
- "Plan 123 F-05: PlanOrchestrator receives the drive ledger and records plan-phase retries" — ledger 수신 및 재시도 기록.
- "VSIX tool permission and question cards keep structured round trips" — 권한/질문 카드의 구조화된 왕복.
- "Plan 112 follow-up: hidden-sidebar question QuickPick races the card timeout (H-04 parity)" — 사이드바 숨김 시 QuickPick 경쟁.
- "VSIX queue and regenerate UI handles follow-up state safely" — 큐/재생성 UI 후속 상태 처리.
- "VSIX automatic continuation requires structured forward progress" — 자동 지속에 구조화된 진행 요구.
- "runtime stability: retry backoff is abort-aware and CLI stdin is released when idle" — abort 인지 백오프, idle 시 stdin 해제.
- "no-progress auto-continue injects ESCALATING recovery hints before stopping (VSIX + CLI)" — 점증하는 회복 힌트 주입.
- "VSIX header status and session restore are wired" — 헤더 상태/세션 복원 배선.
- "VSIX goal plan and catalog cards are forwarded" — goal/plan/catalog 카드 전달.
- "VSIX optional composer features are gated by settings" — 선택 컴포저 기능 설정 게이트.
- "VSIX message dictionary is acknowledged by provider and webview" — 메시지 사전 양방향 인지.
- "VSIX card catalog renderers expose expected DOM classes" — 카드 렌더러의 DOM 클래스.
- "grpc headless server reports disabled and missing optional dependency cleanly" — gRPC 비활성/의존성 누락 보고.
- "extra tools register through the shared tool registry" — 추가 도구 등록.
- "profile management uses VS Code settings source and supports edit flow" — 프로필 관리 편집 흐름.
- "telegram bot status reports disabled, missing chat IDs, missing token, and configured states" — Telegram 상태 다단계 보고.
- "telegram incoming bridge rejects forbidden chat before runtime dispatch" — 허용 안 된 chat 거부.
- "telegram allowed chat IDs are normalized before comparison" — chat ID 비교 전 정규화.
- "safe fetch blocks private and metadata targets before request dispatch" — 사설/메타데이터 대상 차단.
- "disabled web search degrades through ToolExecutor" — 비활성 웹서치의 저하 경로.
- "web_fetch refuses SSRF targets before network access" — SSRF 대상 거부.
- "doctor_report redacts endpoint and secret reference details" — endpoint/시크릿 참조 redaction.
- "ask_user_question resolves immediately without blocking in non-interactive mode" — 비대화형 즉시 해결.
- "web search reports firecrawl unconfigured when firecrawl is selected but disabled" — firecrawl 미설정 보고.
- "web search reports missing Firecrawl API key and configured state separately" — API 키 누락/설정완료 상태 구분.
- "calendar status reports disabled, missing auth, and configured states" — 캘린더 상태 다단계.
- "calendar status tool degrades without auth and does not block runtime creation" — 인증 없이도 런타임 생성 안 막음.
- "calendar list events tool registers and degrades before live network access" — 실네트워크 전 저하.
- "agent university bridge reports disabled, missing endpoint, unavailable, and available states" — Agent University 상태 다단계.
- "agent university status tool degrades endpoint failure without blocking runtime creation" — endpoint 실패해도 런타임 생성 막지 않음.
- "otel privacy wrapper strips sensitive attribute keys and passes safe ones" — 민감 속성 제거.
- "otel status reports disabled, missing endpoint, and configured states" — OTel 상태 다단계.
- "oauth disabled status reports api key auth is active" — API 키 인증 활성 보고.
- "oauth status resolves Anthropic bearer tokens and reports refresh failures without token leaks" — 토큰 유출 없이 갱신 실패 보고.
- "oauth flow builds PKCE URLs and stores exchanged tokens" — PKCE URL 생성/토큰 저장.
- "model list cache avoids repeated provider model requests" — 모델 목록 캐시로 중복 요청 방지.
- "oauth enabled on unsupported profile reports actionable status and API key fallback still works" — 미지원 프로필의 실행가능한 상태와 API 키 폴백.
- "openai-compat stream idle timeout surfaces as an error, not a silent message-stop" — idle 타임아웃이 명시적 오류로.
- "safeFetch dns pinning status reports active when undici is available" — undici 있을 때 DNS 핀닝 활성 보고.
- "optional feature status reports detailed messages for otel and telegram" — 상세 메시지 보고.
- "B-01: pruneTimestampedBackups keeps newest N of each suffix and removes the rest" — 접미사별 최신 N개 유지.
- "B-02: a stale lock (dead pid, old mtime) is broken and acquired, leaving no claim file" — 죽은 pid/오래된 lock 회수.
- "acquireFileLock rejects an empty-base lock path (.lock) immediately instead of stalling" — 빈 베이스 lock 경로 즉시 거부.

### `test/slash.test.ts`

**검증 대상**: OMC 스타일 slash 명령 레지스트리 전반 — `/plan-execute`/`/goal`의 재개·승인·리뷰 게이트(레거시 마이그레이션 포함), magic keyword 라우팅(`autopilot:`/`ralph:`/`ulw:` 등), `/cancel`/`/workflow`/`/ultragoal`/`/ultraqa`/`/prd`/`/ralplan`/`/autopilot`/`/team`/`/hud`/`/skill`/`/rate-limit`/`/hooks`/`/omc-agents`/`/session-search`/`/omc`/`/help`/`/deepinit`/`/release`/`/ccg`/`/ask`/`/python`/`/code-check`/`/wiki`/`/shared-memory`/`/state`/`/notify`/`/ultrawork`/`/status`/`/logs`/`/trace`/`/project-memory`/`/notepad`/`/omc-bench`/`/omc-setup`/`/omc-doctor` 등 수십 개 서브명령이 각각 올바른 상태 전이·아티팩트 생성·안전 기본값을 갖는지, multi-edit 시작/모드 전환/no-op 재시도, Plan First(계획 승인) 안전장치 slash 표면을 검증(Plan 19, 51~57, 64~65, 101~102, 106~107, 118, 124 등).

**테스트 케이스**: 재사용 top-level 헬퍼 없음(각 테스트가 자체 컨텍스트를 인라인 구성).

- "slash registry handles help and unknown commands without provider" — help/미지원 명령이 provider 없이도 동작.
- "Plan 106 (R-6): /agents catalog lists the delegate_task agent catalog and enable/disable toggles it for the session" — 카탈로그 목록과 세션별 토글.
- "goal and plan subcommands are case-insensitive" — 대소문자 무관 서브커맨드.
- "/plan-execute resume `<phaseId>` resumes the named phase without crossing the session boundary (Plan 118 F-03)" — 지정 phase만 세션 경계 안에서 재개.
- "/plan-execute resume does not wait for decomposition confirmation" — 분해 확인 대기 없이 재개.
- "active goal and plan slash commands return structured runtime events" — 구조화된 런타임 이벤트 반환.
- "/goal `<objective>` creates AND runs to completion in one command (no separate resume)" — 생성+완료실행이 한 명령으로.
- "Plan 124 R-10: /plan-execute emits a plan-policy line at plan start (host-parity next-command guidance)" — 시작 시 정책 라인 방출.
- "Plan 124 (F-02): /goal approve completes a review-paused goal without another iteration" — approve가 추가 iteration 없이 완료.
- "Plan 124 (R-07): /goal resume REFUSES a review-paused goal (points to approve) — no re-run" — resume은 review pause를 거부.
- "Plan 124 (R-07): /goal configure re-applies current settings onto the active goal, preserving progress" — 설정 재적용, 진행 보존.
- "Plan 124 R-01/R-02: a migrated legacy-ambiguous goal is completed by an EXPLICIT /goal approve" — 명시적 approve로만 완료.
- "Plan 124 R-01: /plan-execute resume refuses a review-paused phase and preserves the checkpoint" — 체크포인트 보존한 채 거부.
- "Plan 124 R-01/R-02: a blind /plan-execute resume on a legacy-ambiguous plan is refused; an explicit retry-phase clears the gate" — 명시적 retry-phase만 게이트 해제.
- "Plan 124 (F-02): strict verifier + empty command rejects goal creation before any iteration" — iteration 전 생성 자체 거부.
- "Plan 124 (F-02): /goal approve refuses a non-review (recoverable) pause" — 비review pause는 approve 거부.
- "Plan 51: parseMagicKeyword maps autopilot/ralph keywords (and ignores non-keywords)" — 매직 키워드 매핑.
- "Plan 54 §6: keyword registry routes new workflow keywords, sanitizes input, and guards worker context" — 신규 키워드 라우팅/살균/워커 컨텍스트 가드.
- "Plan 101 (F-1): unregistered workflow-keyword shapes are detected instead of silently becoming chat" — 미등록 키워드가 조용히 채팅화되지 않음.
- "Plan 101 (F-1): registry.execute fails loudly for an unregistered workflow keyword" — 미등록 키워드는 명시적 실패.
- "Plan 102 (F-2): a bare workflow keyword with no objective is also detected, not silently chat" — objective 없는 키워드도 감지.
- "Plan 102 (F-3): execute() with skipUnregisteredKeywordCheck lets a reentrant kind:run body through" — 재진입 시 체크 skip 옵션.
- "Plan 51/54: parseMagicKeyword routes ulw/ultrawork to multi-edit and cancel/cancelomc to cancel" — 별칭 라우팅.
- "Plan 107 (F-7): goal:/plan-execute: colon keywords route directly to their slash commands" — 콜론 키워드가 직접 slash로 라우팅.
- "Plan 65 (RC-1): selectFreshlyCreatedPlan picks the plan created this turn, never a stale paused one" — 이번 턴 생성 플랜만 선택.
- "Plan 65 (RC-2): planIdFromHandlerResult ties the execution verdict to the ran plan, not the newest" — 실행 판정이 실제 실행된 플랜에 귀속.
- "Plan 124.4: autopilot recognizes a user-cancelled paused plan as resumable" — 사용자 취소 paused도 재개 가능 인식.
- "Plan 124.4: an autopilot cancelled before its first phase stays paused and resumable" — 첫 phase 전 취소도 paused 유지.
- "Plan 52: /cancel pauses running goal/plan/multi-edit and reports them" — 실행 중 항목 일괄 pause 및 보고.
- "Plan 53 §3: WorkflowStore persists state and appends an evidence ledger" — 상태 영속화와 증거 원장.
- "Plan 53 §4.6: /ultragoal is artifact-only — start/checkpoint/handoff/status, no loop" — 아티팩트 전용, 루프 없음.
- "Plan 53 §4.5: /ultraqa runs a quality command, records evidence, completes on pass and fails when cycles exhaust" — 품질 명령 실행 및 사이클 소진 시 실패.
- "/ultraqa start rejects non-runnable commands and /ultraqa run reports command-not-found clearly" — 실행 불가 명령 거부/명확한 보고.
- "Plan 53 §4.2: /prd tracks stories, refuses self-approval, and completes only when all are approved" — 스토리 추적, 자기승인 거부.
- "Plan 53 §4.4: /ralplan scores candidates across rounds, gates approval, and writes a plan artifact" — 라운드별 채점 및 플랜 아티팩트.
- "Plan 53 §4.1: /autopilot runs the pipeline end-to-end (auto-complete without LLM) and subcommands work on manual workflows" — 파이프라인 전체 실행.
- "Plan 53: /workflow resume supersedes a failed pipeline workflow and re-runs it as a fresh record" — 실패 파이프라인을 새 레코드로 재실행.
- "Plan 124 R-01: /workflow resume preserves an autopilot review pause instead of marking it failed" — review pause를 failed로 만들지 않음.
- "Plan 124 R-01/R-02: /workflow resume of an autopilot whose linked plan is legacy-ambiguous is REFUSED (no blind drive)" — legacy-ambiguous 연결 플랜은 거부.
- "Plan 64 (RC-5): autopilot stops before a third identical failed restart" — 3번째 동일 실패 재시작 전 정지.
- "Plan 53 §4.3: /team runs a task queue with assignment, result artifacts, retry, and stage advance" — 태스크 큐 배정/재시도/단계 진행.
- "Plan 55 §5: /hud renders a one-line status from store snapshots (mode/profile/permission + workflows)" — 한 줄 HUD 상태.
- "Plan 54 §7: /skill learn extracts draft candidates from notepad (skips secrets, idempotent)" — notepad에서 초안 추출.
- "Plan 54 §3/§4: /skill list --source omc lists bundled skills from the import source" — import 소스의 번들 스킬 목록.
- "Plan 56 §6: /rate-limit classifies short-retry / long-wait / exceeds-max" — 대기시간별 분류.
- "Plan 56 §6: /rate-limit wait records waiting_rate_limit, resume clears once elapsed, cancel clears" — 대기/재개/취소 상태.
- "Plan 55 §6: /hooks surfaces the 11-event lifecycle catalog with wiring status" — 11개 라이프사이클 이벤트 카탈로그.
- "Plan 54 §5: /omc-agents lists the 29-role catalog and filters by category/tier" — 29개 역할 카탈로그 필터링.
- "Plan 55 §4: /session-search finds a term in session transcripts and returns excerpts" — 세션 이력 검색.
- "Plan 54 §8: /omc namespace dispatches to OMC commands" — OMC 네임스페이스 디스패치.
- "Plan 54 §8: /help availability annotates each command with vsix/cli source" — 명령별 vsix/cli 출처 주석.
- "Plan 55 §7: /deepinit tracks agent docs and detects changes without overwriting them" — 에이전트 문서 변경 감지, 덮어쓰지 않음.
- "Plan 56 §8: /release draft writes a checklist/changelog artifact without destructive git" — 파괴적 git 없이 아티팩트 작성.
- "Plan 56 §4: runCcg collects advisors in parallel and writes a synthesis artifact" — 병렬 자문 수집 및 합성 아티팩트.
- "Plan 56 §4: externalCliAdvisorCaller degrades when the advisor binary is absent" — 바이너리 없으면 저하.
- "Plan 56 §4: /ccg is off by default; enabled+no backend degrades but writes an artifact" — 기본 off, 활성화해도 백엔드 없으면 저하.
- "Plan 56 §4: /ask is off by default and records a redacted artifact when enabled" — 기본 off, redaction된 아티팩트.
- "Plan 55 §7: /python is disabled by default and degrades clearly (no execution)" — 기본 비활성, 실행 없음.
- "Plan 55 §8: /code-check flags empty comments and routes task size" — 빈 주석 플래그, 작업 크기 라우팅.
- "Plan 55 §4: /wiki ingests repo markdown, queries with excerpts, and lints stale entries" — 마크다운 수집/질의/오래된 항목 린트.
- "Plan 55 §7: /shared-memory is a scoped KV store (write/read/list/delete/cleanup)" — 스코프 KV 저장소.
- "Plan 55 §7: /state lists, reads, and clears workflow state via the WorkflowStore adapter" — workflow state 목록/읽기/삭제.
- "Plan 56 §5: /notify writes an append-only local log and lists/clears it" — append-only 로그.
- "Plan 56 §5: /notify dispatch fans out to file always and degrades opt-in channels" — 파일은 항상, 옵트인 채널은 저하.
- "Plan 53 §5/§6: /ultrawork routes to multi-edit start; /status shows active workflows" — multi-edit 시작 라우팅, 상태 표시.
- "Plan 57: /logs tails, searches, and reports stats from the execution log; prune is write-gated" — 로그 tail/검색/통계, prune은 쓰기 게이트.
- "Plan 55 §4: /trace summarizes and timelines workflow evidence ledgers" — 증거 원장 요약/타임라인.
- "Plan 55 §3.2: /project-memory stores notes + directives (surfaced, not auto-promoted) and stats" — 노트+지침 저장, 자동승격 안 함.
- "Plan 55 §3.1: /notepad stores priority/working/manual tiers, renders in order, prunes, and stats" — 3단계 tier 저장/정리.
- "Plan 54 §7: /skill captures review artifacts (not auto-activated), blocks secret promotion" — 리뷰 아티팩트 캡처, 시크릿 승격 차단.
- "Plan 56 §7: /omc-bench computes workflow metrics, saves a baseline, and compares" — 메트릭 계산/베이스라인 비교.
- "Plan 56 §3.1: /omc-setup previews without writing and apply records setup.json" — 미리보기(무쓰기)와 apply.
- "Plan 56 §3.2: /omc-doctor reports import/compat/workflow/RUN status read-only" — 읽기 전용 진단 보고.
- "Plan 53 §4.3: /team cancel marks the pipeline cancelled" — 파이프라인 취소 표시.
- "/plan-execute resume revives a plan that failed via the pause cap and resets the pause counter" — pause cap 소진 실패 플랜 복구.
- "Plan 51: 'autopilot:' keyword routes through the registry into the plan create-and-run flow" — 키워드가 create-and-run으로 라우팅.
- "Plan 51: 'ralph:' keyword routes through the registry into the goal create-and-run flow" — goal create-and-run 라우팅.
- "/plan-execute with llmDecomposition (no secrets) executes via create-and-run, not the kind:run detour" — LLM 분해도 create-and-run 경로.
- "multi-edit start persists an orchestration and returns a run prompt" — 오케스트레이션 영속화 및 실행 프롬프트 반환.
- "Plan 107 (F-3): checkMultiEditStartNoOp retries once on zero tasks, then fails; succeeds silently once a task exists" — 0태스크는 1회 재시도 후 실패.
- "multi-edit default orchestration mode is supervised (focused)" — 기본 감독 모드.
- "/multi-edit mode query reports the effective mode without mutating" — 조회는 변형 없음.
- "/multi-edit mode parallel persists a preference and /multi-edit start reuses the empty plan" — 선호 모드 영속화 및 빈 플랜 재사용.
- "/multi-edit mode focused sets supervised on the active plan" — 활성 플랜에 감독 모드 설정.
- "Plan 19 safety slash commands persist session controls" — 안전 관련 세션 제어 영속화.
- "Plan First slash commands report approve and clear the current plan" — 승인/현재 플랜 clear 보고.
- "Plan 19 skill slash commands load gstack skills and create report requests" — gstack 스킬 로드/리포트 요청 생성.
- "Plan 19 optional browse and deploy slash commands are safe by default" — 기본 안전(비활성) 상태.
- "Plan 19 deploy and upgrade skills require explicit opt-in settings" — 명시적 옵트인 필요.

### `test/base-gates.test.ts`

**검증 대상**: 도구 실행 게이트 전반의 최대 규모 회귀 스위트 — 도구 실행(`patch_file`/`glob`/`grep`/`read_file`/`write_file`/`edit_file`/`bash`), 권한 정책(신뢰 규칙/critical 분류/RUN·EDIT 모드별 자동승인/freeze/careful/multi-edit autoDelegate), Plan First 승인 게이트 전반(승인 검증/심볼릭링크 거부/모드별 적용/무효화), bash 프로세스 트리 종료·워치독·좀비 리핑·Windows 특수 처리, ConversationRuntime의 루프 가드(반복 도구 호출/짧은 preamble/fix-loop/식별자 반복)와 no-tool/empty-response/incomplete-response 회복, provider 재시도/steering/이어쓰기(continuation), CLI 질문 핸들러의 비대화형 처리, stall-watch(침묵 감지) 하트비트, 시크릿 저장소 우선순위 등을 포괄(Plan 39, 44~45, 47, 52, 60, 64, 71, 77~78, 84, 86, 92, 95, 98, 100, 102~104, 106, 108~109, 111, 113, 120~124, 129).

**정의된 헬퍼 함수/클래스**:
- `isProcessAlive(pid: number): boolean` — pid 생존 여부 확인(프로세스 트리 킬 검증용).
- `runtimeWithFakeBash(provider, failures, counter)` — bash 실패 횟수를 스크립트화한 ConversationRuntime 조립.
- `runtimeWithProvider(provider, maxIterations): ConversationRuntime` — 표준 도구 세트가 등록된 런타임 조립.
- `restoreEnv(key, value): void` — 테스트 후 환경변수 복원.
- 시나리오별 인라인 가짜 `ILLMProvider` 클래스 다수(`PlainTextProvider`, `EmptyResponseProvider`, `IncompleteResponseProvider`, `ToolThenNoToolProvider`, `RepeatingToolProvider`, `BlockingToolProvider`, `ShortPreambleLoopProvider`, `BashLoopProvider`, `LoopThenRecoverProvider`, `FixLoopProvider`, `AlwaysSameBashProvider`, `AttributeErrorThenRecoverProvider`, `MutatingToolProvider`, `SteeringCaptureProvider`, `FlakyProvider`, `PreToolTextProvider`, `MultiStepNarrationProvider`, `PartialFailureProvider`, `ReadFileThenAnswerProvider`, `ReadFileNotFoundProvider`, `AskQuestionNoninteractiveProvider`, `NonBashToolFailProvider`, `BashToolFailProvider`, `UnknownPhaseLifecycleProvider`, `TwoIterationUsageProvider`) — 각각 특정 재현 시나리오(반복/실패/부분응답/침묵 등)를 위해 정확한 이벤트 시퀀스를 방출.

**테스트 케이스**:
- "patch_file applies a unified patch inside workspace" — 워크스페이스 내 unified patch 적용.
- "trust store remembers bounded workspace rules" — 워크스페이스 범위 신뢰 규칙 기억.
- "context preflight compacts large sessions" — 큰 세션의 사전 압축.
- "BUG-D: compaction preserves the working array's in-flight prompt (not stale session.messages)" — 압축이 진행 중인 작업 배열을 보존.
- "C-01: forced compaction never produces an orphan tool_result" — 강제 압축이 고아 tool_result를 만들지 않음.
- "Plan 120: semantic compaction retains a recent tail and records a v2 summary" — semantic 압축의 최근 tail 보존과 v2 요약.
- "BUG-E: compaction re-anchors a user query when the retained tail is only assistant/tool" — tail이 assistant/tool뿐이면 user 앵커 재삽입.
- "BUG-E: buildUserAnchor reuses the original prompt without stacking the prefix on re-compaction" — 재압축 시 접두어 중첩 없음.
- "Plan 108 (P0-2): buildUserAnchor and assembleMessages never promote the hook-context block to the anchor" — hook-context가 앵커로 승격되지 않음.
- "Plan 108 (T-1): aborting a bash command kills its whole process tree, not just the direct child" — bash abort 시 프로세스 트리 전체 종료.
- "Plan 108 (residual gap): output exceeding the max buffer also tree-kills, not just timeout/abort" — 출력 버퍼 초과도 트리킬.
- "Plan 108 (T-4): a per-call 'timeout' input overrides the default bash timeout" — 호출별 timeout이 기본값 override.
- "Plan 109/111 (Z-A/Z-C): a bash command that completes successfully but leaves a detached background descendant is reaped by flushBashChildRegistry" — 분리된 백그라운드 자손 리핑.
- "Plan 109/111 (Z-D): killWindowsDescendants finds and kills a descendant even after its direct parent has already exited" — 부모 종료 후에도 자손 종료.
- "Plan 109/111 (L-E): bash results report elapsedMs and overheadMs diagnostic fields" — elapsedMs/overheadMs 진단 필드.
- "Plan 108 (T-3): a tool that never resolves is caught by the watchdog instead of hanging the run forever" — 워치독이 영구 대기 방지.
- "Plan 108 (T-3): sub-agent orchestration tools (multi_agent/agent/delegate_task) are exempt from the watchdog" — 서브에이전트 오케스트레이션 도구는 워치독 예외.
- "tool executor honors trust rules before prompting" — 프롬프트 전 신뢰 규칙 존중.
- "bash validation classifies plan lanes and outside workspace paths" — plan lane/워크스페이스 밖 경로 분류.
- "Plan 124 (F-10): a grep/sed regex escape is not a path — command stays non-critical read-only" — 정규식 이스케이프를 경로로 오인하지 않음.
- "Plan 95 (narrowed by Plan 103 F-3): file move/rename/delete commands (any form) require confirmation" — 이동/이름변경/삭제는 확인 필요.
- "Plan 103 (F-3): copy commands run without confirmation (workspace_write), destructive copy forms stay critical" — 복사는 확인 불필요, 파괴적 복사는 critical.
- "Plan 95/98: bash tool routes non-critical metacharacter commands through a real shell instead of refusing" — 비위험 메타문자는 셸 경유.
- "Plan 98: a critical (destructive) command is no longer refused by the tool — danger is gated by permission approval, not a tool-level block" — 위험은 도구가 아닌 권한 레벨에서 게이트.
- "glob matches basic patterns with stable sorted results" — 안정적 정렬 결과.
- "glob matches filenames case-insensitively regardless of host OS (substring and glob-pattern forms)" — OS 무관 대소문자 무시 매칭.
- "glob paginates results via limit/offset and reports nextOffset" — limit/offset 페이지네이션.
- "Plan 60: read_file returns small files verbatim and chunks large files with offset paging" — 작은 파일 원문, 큰 파일 청크 페이징.
- "Plan 60: compactAtTokens triggers compaction earlier than the window ratio" — compactAtTokens가 더 이르게 트리거.
- "Plan 60/113 (F-2): idle timeout resends unchanged first, compacts only on the second recovery of a large context" — idle 첫 회복은 재전송, 두 번째만 압축.
- "Plan 113 (F-1): a slow first token within the first-token window is not aborted by the shorter idle timeout" — 느린 첫 토큰이 idle 타임아웃으로 중단되지 않음.
- "Plan 122 RC-08: a provider tool-call-error becomes a structured tool-error, not narration" — typed tool-call-error가 구조화된 오류로.
- "Plan 123 F-06: a malformed tool call is repaired once, then an identical repeat stops with tool_error" — 손상된 호출 1회 복구, 반복 시 정지.
- "Plan 124 R-04 (V-04): a run that mutates then fails reports successfulMutationCount + failureAfterWork" — mutation 후 실패의 진단 필드.
- "Plan 124 R-04 (V-04): a run with only read-only tools reports no mutation evidence (failureAfterWork stays false)" — read-only만 있으면 증거 없음.
- "Plan 123 (review fix): a repair after narration flushes the assistant text FIRST (no history inversion)" — 서술 이후 복구 시 순서 보존.
- "Plan 113 (F-1): after the first stream event the regular idle timeout applies again" — 첫 이벤트 이후 일반 idle 타임아웃 복귀.
- "glob page size honors the configured tools.glob.maxResults default" — 설정된 기본 페이지 크기 존중.
- "glob matches path case-insensitively on Windows" — Windows 대소문자 무시 경로 매칭.
- "Plan 100 (F-1): glob/grep skip .git/.connect-code/node_modules and other infra dirs during tree walk" — 인프라 디렉터리 스킵.
- "S-02: bash classifier flags dd/mkfs/recursive-chmod/fork-bomb/pipe-to-shell/sudo as critical" — 위험 명령 분류.
- "S-02: classifier does NOT over-flag safe commands (no false positives)" — 안전 명령 오탐 없음.
- "bash validation checks Windows recursive delete and move paths" — Windows 재귀 삭제/이동 경로 검사.
- "bash permission request includes lane metadata" — 권한 요청에 lane 메타데이터 포함.
- "bash failure surfaces the execFile error reason so the model can adapt (no blind repeat)" — 실패 사유 노출로 맹목 반복 방지.
- "critical permissions are not auto-approved by default" — critical은 기본 자동승인 안 됨.
- "Plan 52: RUN mode auto-approves write/execute without prompts; critical still asks" — RUN 모드의 자동승인 범위.
- "Plan 52: RUN with confirmCritical=false auto-approves even critical actions" — confirmCritical=false는 critical도 자동승인.
- "Plan 52: RUN auto-approve never overrides readOnly; and EDIT mode still asks for write" — readOnly는 절대 override 안 됨.
- "Fix 3: RUN mode gates network under confirmCritical (SSRF/exfil), auto-approves when off" — 네트워크도 confirmCritical 게이트.
- "Fix 6: careful gates write AND network in RUN mode (safety toggle is honored)" — careful 토글이 write+network 모두 게이트.
- "RUN mode gates sensitive writes (.git/, .env, keys) under confirmCritical but auto-approves normal writes" — 민감 쓰기만 게이트.
- "ast_grep_replace dryRun is treated as read-only by permission policy" — dryRun은 read-only 취급.
- "Plan 19 permission controls apply careful and freeze policy" — careful/freeze 정책 적용.
- "freeze policy applies to sub-agent write scopes" — 서브에이전트 write scope에도 freeze 적용.
- "multi-edit autoDelegate forces delegation: direct writes denied, delegation tools allowed" — 직접 쓰기 거부, 위임 도구만 허용.
- "multi-edit autoDelegate exempts the Plan First plan file from delegation escalation" — Plan First 플랜 파일은 위임 예외.
- "Plan First guard validates required sections and approval marker" — 필수 섹션/승인 마커 검증.
- "Plan First rejects symlinked plan directories outside the workspace" — 워크스페이스 밖 심볼릭 플랜 디렉터리 거부.
- "Plan First path validation failures surface as tool errors" — 경로 검증 실패가 도구 오류로.
- "Plan First does not throw on out-of-workspace write targets (multi-edit/worktree recovery)" — 워크스페이스 밖 대상도 throw 없이 처리.
- "Plan First blocks mutating tools until a current plan is approved" — 승인 전 mutating 도구 차단.
- "Plan First blocks sub-agent launches before approval" — 승인 전 서브에이전트 launch 차단.
- "Plan First applies to risky bash lanes only" — 위험 bash lane에만 적용.
- "runtime recovers (does not hard-stop) when Plan First requires a plan" — 플랜 필요 시에도 hard-stop 없이 회복.
- "multi-edit denied direct write recovers instead of freezing on awaiting_permission" — 거부된 직접 쓰기가 멈추지 않고 회복.
- "permission-denied command recovers in-run (no immediate hard-stop loop), then stops awaiting_permission" — 즉시 정지 없이 회복 후 대기.
- "runtime still hard-stops (awaiting permission) when Plan First needs human approval" — 사람 승인 필요 시엔 hard-stop 유지.
- "Plan First auto-approves a valid plan in MULTI-EDIT mode but still gates other modes" — multi-edit 모드에서만 자동승인.
- "Plan First approval is invalidated when the plan body changes" — 본문 변경 시 승인 무효화.
- "Plan First guardWriteLight setting blocks write-light tools when enabled" — write-light 도구 차단 옵션.
- "Plan First allows patch_file when its patch targets only the plan path" — 플랜 경로만 대상이면 patch_file 허용.
- "OpenAI-compat parse failure counter resets on a successful JSON event" — 성공 이벤트로 파싱 실패 카운터 리셋.
- "mid-run compaction is skipped when retained tail begins with an orphan tool_result" — 고아 tool_result로 시작하면 압축 skip.
- "bash tool runs pipe/redirect commands via shell when only safe metacharacters are present" — 안전 메타문자만 있으면 셸 경유.
- "C-02: tokenizer preserves Windows backslash paths in win32 mode" — Windows 백슬래시 경로 보존.
- "Plan 84 (F-1): a newline inside quotes is token data, not a rejected control character" — 따옴표 안 개행은 데이터.
- "C-01/Plan 98: platform command runner routes Windows cmd builtins and .cmd shims through PowerShell" — cmd 내장/shim의 PowerShell 라우팅.
- "Second-review fix: onlyPipeAndRedirectMetachars is platform-aware for backslash (matches tokenizeShellFreeCommand)" — 플랫폼 인지 백슬래시 처리.
- "Plan 98: resolveTokenizedCommand rewrap keeps a single-quoted metachar inert via the PowerShell call operator" — 홑따옴표 메타문자를 안전하게 유지.
- "mojibake fix: decodeShellOutput recovers legacy-codepage cmd.exe messages on localized Windows" — 레거시 코드페이지 복구.
- "Plan 64/98 (RC-2): posixOnlyCommandHint flags a leading POSIX command with no PowerShell alias" — 대체 없는 POSIX 명령 플래그.
- "fix/and-chain-loop-guard: posixOnlyCommandHint ignores a POSIX-only command in a later segment" — 후속 세그먼트는 무시(단, 별도 파일에서 파이프는 힌트, 이 파일은 `&&` 체인 한정).
- "Plan 108 (T-5): watchModeCommandHint flags dev-server/watch-mode commands, not ordinary ones" — 워치모드/개발서버 명령 플래그.
- "Plan 64 (RC-4): decomposePlan acceptance is objective-derived, not CONNECT Code boilerplate" — acceptance가 objective 기반.
- "Plan 71 (I-5): documentation objectives get a single write-the-file phase, not the build template" — 문서화 objective는 단일 phase.
- "Plan 86 (W-1): a composite objective (plan doc + implementation) is NOT a documentation objective" — 복합 objective는 문서화로 오분류 안 됨.
- "Plan 92 (F-1): a code-fix objective that only REFERENCES .md files is not a documentation objective" — .md 참조뿐이면 문서화 아님.
- "Plan 87 (W-1): the static template bounds the objective copied into each phase" — 정적 템플릿의 objective 복사 범위.
- "Plan 71 (I-3): salvagePhasesFromText recovers a plan_decompose JSON emitted as text" — 텍스트로 방출된 JSON 복구.
- "bash tool executes simple commands without a shell" — 단순 명령의 무셸 실행.
- "bash tool handles `cd <workspace-dir> && <cmd>` prefix instead of refusing the &&" — cd && 접두어 처리.
- "fix/and-chain-loop-guard: resolveCdTargetCandidates reinterprets a POSIX placeholder root on win32" — win32에서 POSIX 플레이스홀더 재해석.
- "Plan 78 (G-1): moduleNotFoundHint flags a `python -m pytest` failure with no output" — 출력 없는 pytest 실패 플래그.
- "Plan 78 (G-1): moduleNotFoundHint extracts the named module from a ModuleNotFoundError" — 모듈명 추출.
- "Plan 78 (G-1): moduleNotFoundHint stays quiet when the command produced real output" — 실제 출력 있으면 조용함.
- "fix/and-chain-loop-guard: moduleNotFoundHint ignores python -m in a later, not-yet-reached segment" — 아직 도달 안 한 세그먼트는 무시.
- "Plan 77 (F-3): normalizePhase drops phantom phases (no title and no objective)" — 제목/objective 없는 유령 phase 제거.
- "Plan 77 (F-1): bash tool runs a safe `&&` chain via the shell (every segment non-critical)" — 안전 `&&` 체인 셸 실행.
- "Plan 77/98: a chain with a critical segment is classified critical (permission-gated), not tool-refused" — 위험 세그먼트 포함 체인은 권한 게이트.
- "Plan 98: bash tool no longer refuses shell metacharacters/chains; danger is classified critical for the permission layer" — 도구 레벨 거부 대신 권한 레벨 분류.
- "ask_user_question emits structured events and accepts host answer" — 구조화된 이벤트/호스트 답변 수용.
- "CLI JSON question handler does not wait for stdin without an answer" — 답 없이는 stdin 대기 안 함.
- "CLI JSON question handler uses explicit noninteractive answer" — 명시적 비대화형 답변 사용.
- "CLI question handler auto-answers with the default/first choice for autonomous workers" — 자율 워커는 기본/첫 선택지로 자동응답.
- "runtime reports max_iterations instead of success when tool loop exhausts budget" — 도구 루프 예산 소진 시 max_iterations 보고.
- "runtime stops repeated identical tool calls before unbounded loop" — 동일 호출 반복을 무한 전 정지.
- "runtime stops when the same tool is blocked repeatedly (ok:true + { blocked })" — 반복 차단도 정지.
- "runtime injects tool loop recovery hint and resumes execution" — 루프 회복 힌트 주입 후 재개.
- "Plan 92 (F-2): a failing test command re-run after an edit does not end the turn" — 편집 후 재실행 테스트는 턴 종료 안 함.
- "Plan 92 (F-2): non-test bash failures keep the strict one-recovery budget" — 비테스트 실패는 엄격한 예산 유지.
- "Plan 92 (F-2): identical failing test command spam (nothing in between) is still bounded" — 사이 작업 없는 동일 실패 반복은 여전히 제한.
- "runtime detects a short repeated preamble loop (RC-1: sub-100-char preamble)" — 짧은 반복 preamble 루프 감지.
- "runtime recovers from inspectable bash AttributeError before stopping" — 점검 가능한 AttributeError로부터 회복.
- "runtime injects steering text into the next provider iteration" — steering 텍스트를 다음 iteration에 주입.
- "runtime retries transient provider failures before output" — 출력 전 일시적 provider 실패 재시도.
- "runtime does not retry provider failure after partial output" — 부분 출력 이후엔 재시도 안 함.
- "runtime preserves assistant text emitted before a tool-call as the tool-call message content" — tool-call 전 텍스트를 메시지 내용으로 보존.
- "runtime summary excludes repeated pre-tool narration from the final answer" — 반복된 사전 서술을 최종 답변에서 제외.
- "empty-response recovery is bounded across new runIds and ends as empty_response" — 새 runId에 걸쳐서도 제한된 회복.
- "Plan 100 (F-3): incomplete-response recovery is bounded across new runIds and defaults to enabled" — 기본 활성화된 제한된 회복.
- "Plan 100 (F-3): incomplete-response recovery is a no-op when explicitly disabled" — 명시적 비활성 시 no-op.
- "Plan 102 (F-4): incomplete-response attempt counter survives a dropped structured continuation (prompt-text fallback)" — 구조화된 지속 유실 시에도 카운터 유지.
- "runtime continuation guard rejects duplicate, regressed, and over-budget retries" — 중복/퇴행/예산초과 재시도 거부.
- "EnvSecretStore prefers explicit secret refs before global API key fallback" — 명시적 시크릿 참조 우선.
- "Plan 86 (W-2): after a no-tool recovery, the iteration status shows the retry reason, not the stale previous tool call" — 회복 후 상태가 재시도 사유를 표시.
- "Plan 52: RUN-mode system prompt is de-duplicated across runs (no accumulation in session)" — RUN 모드 시스템 프롬프트 중복 제거.
- "Plan 106 (R-8): RUN-mode clarify-if-ambiguous hint is gated on ambiguityGate.enabled, not autonomousInterview alone" — 힌트가 ambiguityGate.enabled로 게이트.
- "Fix 2: stale RUN-mode system prompt is removed after switching to a safer mode": 더 안전한 모드 전환 후 낡은 프롬프트 제거.
- "runtime injects recovery hint for non-bash tool failure and resumes execution" — 비bash 도구 실패에도 회복 힌트.
- "Plan 84 (F-2): tool-error event carries the structured failure result, not just a message string" — 구조화된 실패 결과 전달.
- "runtime corrects invented phase lifecycle tools without filesystem guidance" — 존재하지 않는 phase lifecycle 도구 교정.
- "runtime continues after soft tool failure (read_file ENOENT) before hitting recovery budget" — soft 실패 후 예산 전까지 계속 진행.
- "runtime suppresses recovery hint for read_file ENOENT to avoid duplicate glob guidance" — 중복 glob 안내 억제.
- "runtime stops with tool_error (not awaiting_input) for noninteractive ask_user_question" — 비대화형 질문은 awaiting_input 아닌 tool_error.
- "runtime hard-stop on tool error leaves messages well-formed with a tool_result" — hard-stop 후에도 메시지 형식 정상.
- "edit_file returns soft error when target file does not exist" — 없는 파일에 soft error.
- "read_file returns soft error with glob hint when file does not exist" — glob 힌트를 포함한 soft error.
- "Plan 52: toolAccess disabledTools deny in every mode; protectedTools always ask" — 비활성 도구는 모든 모드에서 거부.
- "Plan 52: detectNonInteractiveEnvironment flags ci/no-tty/json/worker and stays interactive otherwise" — 비대화형 환경 감지.
- "Plan 52: CliPermissionPrompter nonInteractive defaultAction deny/auto/fail-fast" — 비대화형 기본 동작 3종.
- "Plan 52 §4-1: decisions carry structured policyTags and flow into the execution log" — 결정에 정책 태그, 실행 로그로 흐름.
- "stall watch: a silent provider stream emits 'backend silent' status events instead of freezing quietly" — 침묵 스트림이 상태 이벤트로 표면화.
- "stall watch: provider activity events keep a hidden-output stream alive instead of idle-aborting" — activity 이벤트가 idle-abort 방지.
- "stall watch: a slow tool reports 'tool ... running' instead of falsely claiming the backend is silent" — 느린 도구는 오탐 없이 정확히 보고.
- "runtime forces and recovers tool use for local workspace/status requests" — 로컬 워크스페이스/상태 요청에 도구 사용 강제.
- "stall watch: stallWarnMs=0 disables the heartbeat" — 0이면 하트비트 비활성.
- "Plan 104 (F-1): bash stdout truncation preserves the tail (test/build summary survives)" — stdout 절단 시 tail 보존.
- "Plan 104 (F-1): bash stderr is summarized to a tail + line count on a successful exit" — 성공 종료 시 stderr 요약.
- "Plan 104 (F-2): tool loop recovery reuses the last successful result instead of re-executing" — 루프 회복이 재실행 대신 마지막 성공 결과 재사용.
- "Plan 104 (F-3): edit_file batch is atomic — a mid-batch failure leaves the file unchanged" — 배치 중간 실패 시 원자성 보장.
- "Plan 104 (F-3): edit_file not-found error includes a near-match line hint" — 유사 라인 힌트 포함.
- "Plan 104 (F-3): edit_file batch applies all edits atomically when every op succeeds" — 전체 성공 시 원자적 적용.
- "Plan 104 (F-4): write_file blocks one blind overwrite of an unread existing file, then lets the retry through" — 미독 파일의 맹목 덮어쓰기 1회 차단.
- "Plan 104 (F-4): write_file to a brand-new file is never blocked; reading first also avoids the block" — 신규 파일/사전 읽기는 차단 없음.
- "Plan 104 (F-4): write_file reports replacedExisting + byte sizes when overwriting a known file" — 덮어쓰기 시 크기/교체 여부 보고.
- "Plan 106 (R-9): aborting during a tool retry backoff stops the wait immediately instead of blocking until the delay elapses" — 백오프 대기 중 abort 즉시 중단.
- "Plan 39 (R-4): LSP tools degrade to {ok:false, reason:'lsp_unavailable'} outside VS Code, without throwing" — VS Code 밖에서 안전한 저하.
- "Plan 45 (R-4): skill-embedded MCP start() rejects an HTTP server URL that resolves to a private/blocked address (SSRF)" — 사설 주소 SSRF 거부.
- "Plan 47 (R-4): think mode hook classifies a high-intensity prompt and the budget reaches the provider request" — think 모드 예산이 실제 요청에 반영.
- "Plan 44 (R-4): a .claude/agents/*.md descriptor is loaded and merged into delegate_task's catalog end-to-end" — 에이전트 디스크립터가 카탈로그에 병합.
- "Plan 121: RuntimeSummary.usage accumulates across iterations instead of only the last one" — usage가 마지막이 아닌 누적값.

### `test/plan130.test.ts`

**검증 대상**: Think Mode 3상태(OFF/ON/AUTO) 설정 하위호환, `ThinkModeHook`의 strategy 분기, `resolveThinkModeViewState`의 지원 상태(supported/conditional/unsupported/blocked) 판정, 두 webview HTML 소스의 `#thinkModeControl` 배치 parity를 검증.

**정의된 헬퍼 함수**:
- `promptCtx(prompt, settings)` — `UserPromptSubmitContext` 최소 생성(hook 직접 호출용).

**테스트 케이스**:
- "Plan 130 (T-01): legacy enabled=false with no stored strategy resolves to effective OFF" — 저장된 strategy 없이 enabled=false면 OFF.
- "Plan 130 (T-02): legacy enabled=true with no stored strategy resolves to effective AUTO" — 저장된 strategy 없이 enabled=true면 AUTO(레거시 호환).
- "Plan 130 (T-03, 105회차 개정): ON 은 어떤 프롬프트에서도 alwaysBudget 을 싣는다" — 옛 전제(패턴·`defaultBudget`)는 삭제됐고 남은 불변식만 고정한다.
- "Plan 130 (T-04, 105회차 개정): AUTO 는 프롬프트와 무관하게 최고 단계를 낸다" — 사용자 확정("auto 는 항상 최고 단계") 반영.
- "Plan 130 (T-05): OFF injects no marker even with strategy=always and a positive alwaysBudget" — OFF는 하위 strategy/budget과 무관하게 무주입.
- "Plan 130 (T-06): direct Anthropic profile resolves to supported/anthropic" — 직접 Anthropic 프로필은 supported.
- "Plan 130 (T-07): direct OpenAI-compatible profile resolves to unsupported/openai-compat" — 직접 OpenAI-compatible 프로필은 unsupported.
- "Plan 130 (T-08): OpenAI-compatible profile with a stale ON value still reports unsupported" — 기존 저장값이 ON이어도 프로필이 미지원이면 unsupported 그대로.
- "Plan 130 (T-09): Smart Router with all-Anthropic candidates is supported; a mixed set is conditional" — 후보 전부 Anthropic이면 supported, 혼합이면 conditional.
- "Plan 130 (T-10): all-invalid Smart Router candidate ids fall back to the active profile" — candidate id가 전부 무효면 active profile로 폴백(`ProviderFactory.createSmartRouter`와 동일 규칙).
- "Plan 130 (T-11): hook pipeline off (hooks.enabled=false, secondBrain.enabled=false) reports blocked" — hook executor 자체가 생성 안 되는 조건은 blocked/hook-pipeline-disabled.
- "Plan 130 (T-11): think-mode disabled by id (hooks.disabled) reports blocked, distinct reason" — `hooks.disabled`에 `"think-mode"` 포함 시 blocked/hook-id-disabled.
- "Plan 130 (T-11): a wildcard hook disable ("*") also reports blocked/hook-id-disabled" — `"*"` 와일드카드도 동일하게 차단.
- "Plan 130 (T-16): thinkModeControl is the immediate previous sibling of #contextGauge in both HTML sources" — `index.html`/`WebviewHtml.ts` 양쪽에서 배치 순서 회귀 방지.

### `test/plan130-hardening.test.ts` (Plan 130 §12/§13 v8.3.9)

- H-05/H-06 + 서명 단위: `isForcedToolChoiceThinkingIncompatibility`가 3요소(tool_choice·thinking/reasoning mode·required/object) 정확 서명만 매칭, `classifyFailure`가 `request_incompatible`(non-retryable)로 `/tool/i`보다 먼저 분류, generic tool 오류는 여전히 `tool`.
- H-01~H-04 (OpenAICompat downgrade): `globalThis.fetch`를 stub해 실제 `Response`/SSE로 구동 — required tool_choice 400 → 1회 downgrade(2번째 body는 `tools` 유지·`tool_choice` 생략) 후 성공, named-object도 동일, 무관한 400은 downgrade 없이 원본 throw(요청 1회), downgrade도 실패하면 총 2회로 종료. forced tool_choice 없는 요청은 downgrade 안 함.
- H-11 (Smart Router): `request_incompatible`를 던지는 candidate에서 다음 동등 candidate로 failover하지 않음(두 번째 candidate stream 미호출).
- H-12 (평가 fallback): `isEvaluationObjective` 감지/비감지, `decomposePlan`이 평가 목적에 inspect→verify→judge→report(scaffolding/core 없음), build 목적은 scaffolding 유지(회귀).
- HS-01/HS-03/HS-04 + 배지 parity: `main.js`가 option-disabled 로직 없음·`select.value=configuredMode`·`renderThinkModeBadge` 호출·busy disabled 유지, 두 HTML 소스가 `#thinkModeControl` 안에 `#thinkModeBadge`를 `#contextGauge` 앞에 포함.

---

### `test/plan131-runtime.test.ts` (Plan 131 v8.4.0~8.4.1)

**검증 대상**: Plan 131이 §9에서 요구한 자동 구동 회귀 테스트. 스토어/오케스트레이터는 실제 인스턴스를 쓰고 provider는 전혀 띄우지 않는다(§13.1 불변식1 — 테스트는 외부 상태와 무관해야 한다).

**테스트 케이스**:
- "Plan 131 F-01: terminal plan/goal states survive orphan journal reconciliation" — 고아 journal이 `completed`/`failed` record를 `paused`로 되살리지 않고 journal만 정리.
- "Plan 131 F-05: goal and plan-execute magic keywords reject multiline triggers" — `goal:`/`plan-execute:`의 다중행 오탐 차단, 단 TRAP-5대로 `ralph:`/`autopilot:`은 그대로 라우팅되고 `detectUnregisteredWorkflowKeyword`와도 충돌하지 않으며, 끝에 개행이 붙은 단일행도 라우팅된다.
- "Plan 131 R-03: an inconclusive ralph goal does not fail the autopilot pipeline" — `paused`와 `lastStopReason==="max_iterations"`는 inconclusive, 실제 실패만 `failed`.
- "Plan 131 R-07: approveReview completes only the phase the approval targeted" — 한 phase 승인이 다음 phase를 자동 승인하지 않음.
- (v8.4.1) "Plan 131 F-11: /plan-execute list reports the session's records instead of creating a plan named \"list\"" — read-only 조회가 record를 만들지 않고, 다른 세션 plan이 목록에 새지 않으며, 비종결 2건 경고와 active 표시(`*`)가 나온다.
- (v8.4.1) "Plan 131 F-11: an explicit clear <id> closes one stale record and never crosses the session boundary" — 지정한 stale record만 닫히고 active는 그대로, 다른 세션 id는 거부(Plan 118 F-03), `/goal clear <id>`는 goal을 새로 만들지 않는다.

추가(v8.4.2):

- "Plan 131 CR-07: the Node floor is compared correctly and stays tied to undici's own requirement" — `meetsMinimum`이 `20.18.0` vs `20.18.1` 패치 경계와 `20.9` vs `20.18`(사전순이 아닌 수치 비교)을 정확히 판정하는지, 그리고 `UNDICI_MIN_NODE`가 lockfile의 installed undici `engines.node`와 같은지 확인한다. 후자는 `scripts/verify-runtime-matrix.mjs`가 강제하는 3자 일치 중 테스트 프로세스가 볼 수 있는 두 축이라, 게이트를 안 돌리고 상수만 고쳐도 스위트가 잡는다.
- "Plan 131: the agents doc is found whatever casing the checkout produced" — `resolveAgentsFile`이 `AGENTS.md`/`Agents.md`/`agents.md` 어느 casing으로 체크아웃돼도 읽히는 경로를 돌려주는지. **정확한 문자열이 아니라 "열리는 경로가 돌아왔는가"로 어서션한다** — 어느 casing이 반환되는지는 호스트 파일시스템이 대소문자를 구분하는지에 달렸고, 그것을 고정하면 테스트 자체가 환경 의존이 된다(§13.1 불변식1이 막으려는 바로 그것).

---

### `test/plan132-iteration-delay.test.ts` (Plan 132 v8.4.3)

**검증 대상**: iteration pacing gate. **모든 어서션은 주입한 waiter의 호출 횟수·인자에 대한 것이고 벽시계 측정이 아니다** — §6.1이 wall-clock assertion을 금지한 이유는 부하가 걸린 호스트에서 흔들리기 때문이며, Plan 131 §13.1 불변식1과 같은 규칙이다.

**정의된 헬퍼**:
- `recordingWaiter(calls, onWait?)` — 각 대기를 기록하고 즉시 resolve하므로 스위트가 실제로 잠들지 않는다. `onWait`로 "대기 중 abort" 같은 시점 의존 시나리오를 결정론적으로 만든다.
- `PacingProvider(toolTurns, root)` — `toolTurns`번 tool call을 낸 뒤 최종 답을 내는 stub. primary pass 수를 정확히 통제한다.
- `buildRuntime(provider, root, runtimeOverrides, waiter?)` — `iterationDelayWaiter`를 주입할 수 있는 runtime 조립.

**테스트 케이스**(§6.1의 12개 요구를 10개 test로 커버):
- `#1` `delayMs=0`이면 waiter 0회 + pacing status 0개이고, 양수 delay와 비교했을 때 **pacing status를 제외한 나머지 status·provider 호출 수·stopReason·iterations가 동일**하다(§1.3 비활성 계약).
- `#2` primary pass가 `P`회면 wait는 정확히 `max(0, P-1)`회이고 인자는 effective delay.
- `#3` **steering rollback 후에도** 두 번째 실제 primary 요청 앞에 wait가 붙는다. gate를 `iteration > 1`로 바꾸면 이 테스트가 실패한다(negative test로 확인).
- `#4/#5` inner provider retry는 새 primary pass가 아니므로 fixed wait를 추가하지 않는다(기존 rate-limit backoff와 이중 대기 방지).
- `#6` 대기 중 abort → `stopReason="aborted"`, 추가 provider 호출 0, fatal error 0. abort 재확인을 제거하면 실패한다(negative test로 확인).
- `#7` delayed pass마다 stable `updateKey="iteration-delay"` status가 정확히 1개.
- `#8` partial runtime object(=CLI가 만드는 형태)에서 `iterationDelayMs`가 `undefined`여도 shared default로 pacing되고, `package.json` manifest의 default/min/max가 TS 상수와 일치한다.
- `#9` CLI env가 `0`·소수를 보존하고 빈 값/비수치는 default로, 범위 밖은 clamp. `parsePositiveInt`를 쓰면 `0`이 `undefined`가 되므로 그 오용을 잡는다.
- `#10` parent settings → worker env → child CLI settings 왕복이 값을 보존하고, **상속된 shell 값보다 부모 값이 우선**한다. 실제 worker를 띄우지 않는다(Plan 131 CR-01).
- `#11/#12` 기본값/상한에서 sub-agent 30 pass의 고정 대기 예산(29초 / 290초)이 30분 worker deadline 안에 머무는지. 폐기된 60초 초안이 deadline 대부분을 소모했을 것이라는 근거를 주석이 아니라 실행 가능한 어서션으로 남긴다.

---

### `test/cowork-document-import.test.ts` (감사 2026-08-09, gui_replace/25 §6.4)

**검증 대상**: Cowork 문서 **가져오기** 방향 — `markdownToDocument` · `htmlToDocument` · `docxToCoworkDocument`.

**왜 추가했나**: 이 세 함수는 `CoworkContentService`에서 호출되는 살아 있는 배선인데도 **테스트가 한 번도 이름을 부른 적이 없었다**. 커버리지 실측에서 `markdownImport`/`htmlImport`/`docxImport` 모두 0%로 나왔다. 사용자가 지목한 파일이 편집기가 신뢰하는 문서로 바뀌는 경로라 우선순위가 가장 높았다. 추가 후 `docxImport` 100% · `markdownImport` 88.4% · `htmlImport` 54.7%.

**테스트 케이스**(16건):
- 구조 8건 — 제목 레벨, 코드 블록의 언어와 **본문 verbatim 보존**(재래핑·줄별 trim·inline 파싱 금지), 콜아웃 종류 대 일반 인용, inline 마크(bold/italic/code) 개별 인식, 체크박스 `checked` 상태, 표에서 **첫 행만** 헤더이고 구분자 행이 데이터 행이 되지 않는 것, `---` 수평선이 앞 문단을 닫는 것, 독립 이미지 줄의 `assetId`/`alt`.
- **정화→가져오기 합성 계약** 6건 — `markdownToDocument`는 스킴을 판정하지 않고 추측한다(`mailto:`·`http://`가 아니면 전부 `https`). 따라서 안전성은 호출자에 있다. 그래서 `sanitizeMarkdown(...)`을 거친 합성 경로를 고정한다: `javascript:`·`data:`·`vbscript:` href 제거, 정상 https 링크 보존, `<script>` 본문이 텍스트로 살아남지 않을 것, `on*` 핸들러가 요소는 남기고 사라질 것. HTML 경로가 허용목록(`isSafeUrl`)이라 `file:` href를 막는다는 **대조 케이스**를 함께 둔다 — 마크다운 경로는 3항목 차단목록이라 막지 못한다(gui_replace/25 C-2).
- docx 왕복 1건 — 이 저장소의 `docxExportRenderer`가 쓴 바이트를 `docxToCoworkDocument`로 다시 읽어 제목·문단 텍스트가 살아 있는지. 내보내기와 가져오기가 같은 계약을 공유하는지 확인하는 유일한 테스트다.

**반증**: `ImportSanitizer`의 `javascript:` 차단 한 줄을 무력화하면 **그 이름을 가진 테스트 1건만** 실패한다(15 pass / 1 fail). 다른 15건은 영향받지 않으므로 각 어서션이 자기 대상만 고정하고 있음이 확인된다.

---

### `test/cowork-office-import.test.ts` (개선 2026-08-09, D-3)

**검증 대상**: `pptxToCoworkDocument` · `xlsxToCoworkDocument` — `.pptx`/`.xlsx` 첨부를 읽히는 문서로 바꾸는 신규 경로.

**왜 추가했나**: 두 확장자는 importer의 목록에 없어 **에셋 경로**로 떨어졌고, `validateAsset`이 미지 미디어 타입을 오류가 아닌 **경고**로 처리하므로 파일은 통째로 저장되고 내용은 하나도 추출되지 않았다. 실패도 없고 쓸 것도 없는 상태였다.

**테스트 케이스**(9건):
- PPTX 5건 — 슬라이드 제목·본문이 heading/paragraph로 오는 것, **제목이 본문으로 중복되지 않는 것**(첫 run이 제목이므로 그대로 두면 슬라이드마다 두 번 나온다), 슬라이드 상한이 자르고 **몇 장을 뺐는지 문서에 적는 것**, 긴 run이 버려지지 않고 잘리며 잘렸다는 표시(`…`)가 남는 것, 프레젠테이션이 아닌 zip은 반쯤 읽지 않고 거절하는 것.
- XLSX 4건 — 시트마다 heading + table, 1행이 헤더인 것, **셀 예산이 사각형을 줄이고 줄인 사실을 적는 것**(`readSheetCells`는 예산 초과 시 잘라내는 대신 거절하므로 windowing은 importer 몫이다), `"0012"` 같은 앞자리 0 문자열이 숫자로 바뀌지 않는 것, 워크북이 아닌 zip 거절.

패키지는 이 저장소의 **자체 exporter로 만들어** 읽는다. 어느 한쪽이 깨지면 사용자의 가져오기가 아니라 여기서 먼저 드러난다.

---

### `test/log-locations.test.ts` (개선 2026-08-09)

**검증 대상**: `coreLogLocations` — 기능별 로그 폴더 보고.

**왜 추가했나**: 답이 상수가 아니기 때문이다. Plan 65가 모든 저장소를 한 뿌리 아래 두었지만 그 뿌리는 움직인다 — `CONNECT_CODE_LOG_DIR`가 서브에이전트 워커용으로 덮어쓰고, 워크스페이스마다 다르며, Plan 65 이전 증거 원장은 아예 다른 가지에 있다.

**테스트 케이스**(5건): 실행 로그 경로가 **`resolveLogsDir`가 내는 값과 같을 것**(규칙을 복사해 재조립하면 드리프트한다), agents/evidence가 같은 뿌리에 달릴 것, 구버전 원장이 `logs/` 아래가 **아닐** 것, `CONNECT_CODE_LOG_DIR`가 워크스페이스 경로를 함께 옮기되 **구버전 원장은 따라가지 않을 것**(따라가면 워커에게 자기 로그 폴더에서 찾으라고 말하게 된다), 모든 항목이 고유 id·기능명·설명·절대경로를 가질 것.

---

### `test/logging-always-on.test.ts` (사용자 지시 2026-08-09, 디버깅 기간 한정)

**검증 대상**: `LOGGING_ALWAYS_ON` 고정.

**왜 별도 파일인가**: 고정을 해제할 때 상수를 `false`로 바꾸고 **이 파일을 지우면 끝**이다. `schema.test.ts`에 섞어 넣으면 되돌리는 사람에게 지울 파일 대신 풀 숙제를 남긴다.

**테스트 케이스**(4건): 상수가 true라는 동어반복이 아니라 — 저장된 `enabled: false`가 더 이상 이기지 못할 것, 아무것도 저장돼 있지 않아도 켜질 것, **`enabled`만 고정되고 level·retentionDays·maxEntryBytes·maxTotalMiB는 계속 사용자 값을 따를 것**, 그리고 상한 clamp가 그대로여서 고정이 디스크를 채우는 수단이 될 수 없을 것.

---

### `desktop/test/e2e/execution-log.spec.ts` 첫 번째 케이스 변경 (2026-08-09)

원래 이름은 "실행 로그를 끄면 로그 디렉터리 자체가 생기지 않는다"였다. `LOGGING_ALWAYS_ON` 고정이 들어오면서 그 단언은 **거짓이 됐다** — 사용자 지시로 끄기를 무시하기 때문이다.

건너뛰지 않고 **지금 참인 것을 단언하도록** 바꿨다: 기대값을 `LOGGING_ALWAYS_ON`에 묶어, 고정이 걸린 동안에는 "디렉터리가 생긴다"를 확인한다. 이것은 단위 테스트가 볼 수 없는 것이다 — 고정은 `Settings.load`에 있지만 그 값이 실제 앱의 로그 조립까지 닿는지는 앱을 띄워야만 알 수 있고, GUI_Plan 46의 G1이 정확히 그 종류(호스트가 store 조립을 빠뜨림)의 결함이었다.

고정을 `false`로 되돌리면 기대값이 자동으로 원래 계약으로 돌아간다. **주의**: 이 실패는 `npm run build`를 다시 하기 전까지 나타나지 않았다 — E2E는 번들을 구동하므로 코어 소스 변경이 빌드에 반영돼야 보인다. `GUI_Plan/46-...md:2349`의 옛 이름은 당시 실행 기록이므로 그대로 둔다.

---

### `desktop/test/e2e/code-pane-tabs.spec.ts` — 편집기 높이 케이스 추가 (2026-08-09)

**검증 대상**: 파일을 연 편집기가 **읽을 수 있는 높이**를 갖는가.

**왜 E2E일 수밖에 없나**: `.editor-area__content`가 `display: flex`가 아니어서 Monaco 컨테이너가 높이 0으로 접혔다(실측 5px). 파일은 열려 있고 내용도 옳았으며 **읽을 수만 없었다**. 컴포넌트 테스트는 jsdom에서 도는데 jsdom은 레이아웃을 하지 않고 모든 박스를 0으로 보고하므로 **접힌 pane과 정상 pane을 구분할 수 없다**. 실제 엔진이 필요해서 E2E인 것이지 선호가 아니다.

**단언 4가지**: 컨테이너에 박스가 존재할 것, 높이가 160px을 넘을 것(한 줄 ~19px — "한두 줄만 보이는 pane"은 같은 결함의 작은 버전이다), **부모 pane 높이의 절반을 넘을 것**(고정 크기로 때우지 않았음을 확인), 그리고 렌더된 `.view-line`이 실제 높이를 가질 것(DOM에 있는 것과 배치된 것은 다르다).

**수정 전/후로 확인함**: 수정 전 실행에서 `editor height was 5px`로 실패, 수정 후 통과.

---

### `desktop/test/unit/run-stop-message.test.ts` (7) — 중단 사유 전용 문구 (2026-08-10)

**검증 대상**: `describeRunStop(stopReason, {maxIterations})` / `runStopError(...)` (`desktop/src/agent/agentRunShared.ts`).

`RuntimeStopReason` 11종 중 `final_answer`를 뺀 10종이 각각 **고유한 코드와 문장**을 갖는지 확인한다. 단언 형태가 중요하다 — 문구를 문자열로 고정하지 않고 **성질**을 고정한다.

- 코드가 `RUNTIME_FAILED`가 **아닐 것**(전용 코드일 것), 10종이 서로 **다를 것**.
- 메시지가 stop reason 토큰(`max_iterations` 등)을 **포함하지 않을 것** — 결함의 축소판이 정확히 "원인: max_iterations"였다.
- `maxIterations` 문맥이 주어지면 그 **숫자가 문장에 있을 것**, 없으면 **숫자를 지어내지 않을 것**(정규식 `\d` 부재로 확인).
- hint가 해당 한도를 지배하는 **설정 키 이름을 담을 것**(`runtime.maxIterations`, `generation.maxOutputTokens`).
- 미지의 사유와 `final_answer`는 `undefined`를 반환할 것 — 일반 경로로 떨어져 "모른다"고 말하는 편이 확신에 찬 오답보다 낫다.
- `runStopError`가 이름 붙은 중단에서는 `summary.text`를 `detail`에 **싣지 않을 것**(그 텍스트는 모델의 부분 답변이며 타임라인에 이미 있다), 이름 없는 중단에서는 **계속 실을 것**(유일한 증거이므로).

### `desktop/test/component/settings-reachability.test.tsx` (7) — 설정 도달성 (2026-08-10)

**검증 대상**: `RegistrySettingsPanel`, `SettingsModal`의 Code/Cowork 화면.

실제 레지스트리 디스크립터(`SETTINGS_REGISTRY`)를 stub의 `getSchema`로 그대로 넣어 구동한다. 가짜 디스크립터를 쓰면 "화면이 렌더한다"만 확인하고 **무엇을 렌더하는지**는 확인하지 못한다.

- `category="planning"` 화면이 체크박스 조작 **없이** 실제 키를 보일 것. 이 범주는 basic tier 키가 0개라 수정 전에는 "조건에 맞는 설정이 없습니다"만 나왔다.
- "기본 항목만" 체크 시 고급 키가 사라지고 basic 키는 남을 것(필터를 없앤 것이 아니라 **뒤집었음**을 확인).
- Cowork 탭이 `runtime.maxIterations` 등 엔진 키를 보일 것 + 데스크톱 전용 필드도 유지할 것.
- Code 탭이 도구 경로뿐 아니라 런 동작 키(`undo.enabled`, `multiEdit.enabled`)를 보일 것.
- Code 탭이 `tools.lsp.enabled`를 **보이지 않을 것** — `applyDesktopToolGates`가 false로 강제하므로 저장돼도 아무것도 바뀌지 않는 죽은 컨트롤이다(§8.3.3).
- vscode 출처 키의 모든 `category`가 탭을 가질 것 — 새 범주가 탭 없이 추가되면 그 키들이 조용히 도달 불가가 된다.

**역검증**: `basicOnly` 기본값을 `true`로 되돌리면 앞의 2건이 실패, Cowork 목록에서 `runtime.maxIterations`를 빼면 해당 1건이 실패. 둘 다 복원 후 7/7 — 테스트가 그 동작을 실제로 지키고 있음이 확인된다.

### `desktop/test/unit/run-steering.test.ts` (11) — 실행 중 입력 (2026-08-11)

**검증 대상**: `DesktopAgentRuntime`의 `code.steerRun`·후속 턴 루프·중지 경로 3종.

`createRuntimeEnvironment`를 stub으로 바꿔 **원하는 순간에 멈춰 있는 런**을 만든다. 실제 프로바이더로는 "지금 실행 중"이라는 상태를 붙잡을 수 없다. stub 이쪽의 컨트롤러·큐 드레인·abort 연결·대화 기록 마커는 전부 실제 코드다.

- `inject`가 **살아 있는 런의 `steer()`에 닿을 것**, 그리고 후속 런을 만들지 **않을 것**.
- `queue`가 현재 턴이 끝난 뒤 **새 런**으로 실행되고, 그 `run.started`가 **자기 프롬프트를 실을 것** — 렌더러는 후속 턴의 사용자 메시지를 이 필드로만 알 수 있다.
- 턴이 아직 시작되지 않은 틈에서는 `inject`가 **`queue`로 내려가고 그렇다고 응답할 것** — 닿지 않은 런에 닿았다고 말하지 않는다.
- `abort-redirect`가 현재 턴을 **`steer_redirect` 사유로** 중지하고 새 지시를 즉시 실행할 것.
- 그 중지가 `run.cancelled`와 **대화 기록 마커** 양쪽에서 단순 취소와 **구별될 것**.
- 중단이 대기열을 **즉시** 비웠다고 알릴 것(단언 위치가 런 종료 **전**인 이유 — 아래).
- **신뢰 회수·프로세스 종료 뒤 대기 프롬프트가 실행되지 않을 것** (ATTACK에서 나온 실제 결함).
- 한 제출이 이어 실행할 수 있는 턴에 **상한**이 있고, 버려진 건수를 사용자에게 알릴 것.
- 다른 작업 공간의 런을 겨냥한 전송은 `RUN_WORKSPACE_SCOPE_VIOLATION`.

**역검증**: steer 콜백을 no-op으로 → inject 1건 실패. 드레인 가드 제거 → 신뢰 회수·종료 2건 실패(대기 프롬프트가 실제로 새 런을 시작했다). 상한 제거 → 상한 1건 실패. `run.started`의 prompt 제거 → 큐 1건 실패. 리다이렉트 마커 무력화 → 마커 1건 실패. `cancelRun`의 `cancelQueue()` 제거 → 중단 1건 실패.

> 그 마지막 항목이 처음에는 실패하지 **않았다.** 드레인 가드가 이미 같은 결과를 만들고 있어서, 두 의무("드레인이 거부한다"와 "중단이 UI에 *지금* 알린다")가 한 단언에 뭉쳐 있었다. 단언을 런 종료 전으로 옮겨 분리했다.

### `desktop/test/component/composer-in-run-send.test.tsx` (8) — 작성기 실행 중 전송 (2026-08-11)

- 실행 중 **중단과 보내기가 함께** 있을 것(예전에는 중단뿐).
- 기본 모드가 `queue`일 것 — 셋 중 유일하게 작업을 잃지 않는다.
- 전송이 `onSteer`로 가고 `onSend`로는 **가지 않을 것**, 선택한 모드가 그대로 전달될 것.
- **거절되면 입력한 텍스트가 남아 있을 것** — 실행 중 메시지는 작성기가 유일한 사본이다.
- `onSteer`가 없는 호스트에서는 **예전대로 잠길 것** — 갈 곳 없는 메시지를 받지 않는다.

**역검증**: `canSteer`를 상수 false로 → 6건 실패, 잠금 유지 2건은 통과(가드가 정확히 그 축을 보고 있음).

### `desktop/test/component/cowork-revision-conflict.test.tsx` (10) — 저장 충돌 해소 (2026-08-11)

**검증 대상**: `CoworkContext`의 충돌 분기·`resolveRevisionConflict`, `RevisionConflictBanner`, `CoworkNotice`.

실제 provider를 구동하고 브리지만 stub한다. 충돌 오류는 저장소 계층이 만들어 IPC 경계가 **메시지는 일반화하고 코드는 보존하는** 형태 그대로 넣는다.

- 충돌이 일반 오류 줄이 **아니라** 해소 배너로 뜰 것, 그리고 진짜 실패는 **여전히** 일반 오류 줄로 갈 것(두 방향 모두 단언한다).
- 배너가 "편집 내용은 아직 편집기에 남아 있다"를 말할 것 — 사용자가 당황할지 말지를 가르는 유일한 사실이다.
- 세 선택지가 모두 있을 것, 그리고 파괴적인 하나는 **라벨에 파괴를 적을 것**.
- 사본 저장이 거부된 내용을 **실제로** 새 산출물에 쓸 것(빈 사본은 같은 손실에 단계만 하나 더한 것이다).
- 사본이 **원본의 작업**에 붙을 것 — 픽스처에 작업을 둘 두어 "선택된 작업"과 구분한다.
- 사본마저 실패하면 배너를 유지하고 "다른 곳에 복사"를 말할 것.
- 계속 편집은 아무 IPC도 부르지 않을 것.

**역검증**: 충돌 분기를 무력화하면 8건 실패. 작업 귀속을 "선택된 작업"으로 바꾸면 1건 실패.

> 이 파일은 처음에 **전부 실패했고 제품 코드는 정상이었다.** `CoworkTab`이 자기 안에서 `CoworkProvider`를 마운트하기 때문에, 옆에 붙인 트리거는 **다른 provider 인스턴스**에 있었다. 배너와 알림을 각자의 컴포넌트로 분리한 것이 그 해결이며, 같은 함정을 다음 사람이 다시 밟지 않도록 테스트 상단에 적어 두었다.

### `test/cowork-migration-safety.test.ts` (8) — 마이그레이션 안전장치 (2026-08-11)

**검증 대상**: `MigrationRegistry.migrate` · `migrateFile`.

전부 **실제 파일 시스템**을 거친다. 여기서 지키려는 성질은 모두 "디스크에 무엇이 남는가"이기 때문이다.

- **더 높은 버전은 거부하고 파일을 건드리지 않을 것.** 이전에는 `rollback()`으로 보내 역방향 변환을 실행하고 덮어썼다 — 백업도 없이. 구버전으로 열기만 해도 신버전 데이터가 파괴됐다.
- 더 낮은 버전은 **여전히 올라갈 것** — 다운그레이드 거부가 "아무것도 안 함"이 되면 안 된다.
- **백업이 실패하면 변환하지 않을 것**, 그리고 도달하지 **못한** 버전을 보고할 것.
- 단계가 `schemaVersion`을 올리지 않으면 **거부하고 아무것도 쓰지 않을 것** — 비멱등 변환 + 적용 횟수 카운터로 확인한다(레지스트리만 부르는 테스트로는 이 성질이 고정되지 않았다, 아래).
- 결과가 객체가 아니면 거부할 것, 입력이 JSON 객체가 아니면 쓰기 전에 거부할 것.
- **동시 마이그레이션이 겹치지 않을 것** — 셋을 동시에 돌려 백업이 정확히 1개 생기는 것으로 확인한다.
- 백업이 **변환 전 내용**을 담을 것.

**역검증 4건**: 다운그레이드 가드·백업 치명 처리·`schemaVersion` 후조건·파일 락을 각각 되돌리면 정확히 한 건씩 실패한다.

> 후조건 역검증이 처음에는 **헛돌았다** — 지웠는데 8건 모두 통과했다. 레지스트리만 호출하던 테스트가 그 성질을 실제로 보지 않고 있었던 것이다. 디스크를 거치도록 다시 써서 고정했다. 역검증이 없었다면 "테스트가 있다"는 사실만 남고 지키는 것은 없었다.

### `desktop/test/unit/cowork-error-codes.test.ts` (4) — IPC 오류 코드 (2026-08-11)

**메시지가 아니라 코드로** 고정한다. IPC 경계가 메시지를 일반화하고 코드만 넘기므로, 메시지 매칭 테스트는 **렌더러가 쓸 수 없는 것을 통과시킨다**.

- `PROPOSAL_NOT_FOUND` — 없는 proposal 적용.
- `PROPOSAL_CONFLICT` — 제안 후 사용자가 먼저 저장해 base revision이 밀린 경우.
- `TASK_NOT_RUNNABLE: cancelled` — 취소된 작업에 말 걸기. 상태가 코드에 붙는 이유는 "실행 불가"만으로는 사용자가 할 일이 없기 때문이다.
- `DEST_EXISTS` — 존재하는 파일로 내보내기(`.code` 필드로 단언).

**덮지 않은 2종**을 파일 헤더에 적었다: `TASK_ACTIVE`(살아 있는 런 등록 필요), `TASK_SLOT_UNAVAILABLE`(슬롯 고갈 필요). 있지도 않은 것을 통과시키는 테스트보다 공백을 적는 편이 낫다.

### `cowork-revision-conflict.test.tsx` 확장 (10 → 15) — 프로젝트 잠금 (2026-08-11)

- `COWORK_PROJECT_LOCKED`가 "저장 실패"가 아니라 **"다른 창이 쓰고 있다"** 로 보일 것.
- **다시 시도**를 주고 **사본으로 저장은 주지 않을 것** — 사본의 첫 revision도 같은 리스에 걸려 거부되므로 눌러도 실패하는 버튼이다.
- HEAD 충돌에는 **반대로** 다시 시도를 주지 않을 것 — 그쪽은 다시 눌러도 영원히 같은 이유로 거부된다.
- 다시 시도가 같은 내용을 재전송하고, 리스가 풀리면 배너가 사라질 것. 또 거부되면 배너를 유지할 것.

### `test/cowork-maintenance.test.ts` (14) — 저장 공간 정리 (2026-08-11)

**검증 대상**: `CoworkMaintenanceService`. 전부 실제 파일 시스템.

여기서 값진 것은 **거부**들이다. 공간을 비우는 것은 쉽고, 공간을 비우면서 도달 가능한 모든 리비전이 계속 열리게 하는 것이 기능 전부다.

- 살아남는 리비전이 참조하는 자산은 **후보가 되지 않을 것**, 그리고 **왜 남겼는지 말할 것**.
- 아무 리비전도 참조하지 않는 자산은 **실제 크기와 함께** 제시될 것.
- `planCleanup`은 **아무것도 지우지 않을 것** — 부작용 있는 미리보기는 거짓말하는 삭제 버튼이다.
- **미리보기 이후 참조된 자산은 살아남을 것** — `runCleanup`이 계획이 아니라 정책을 받는 이유.
- 삭제될 제안만 참조하던 자산은 **함께 회수될 것**(안전하지만 쓸모없는 정리를 막는 반대쪽 성질).
- 적용된 제안은 **아무리 오래돼도** 회수 대상이 아닐 것.
- 리비전 정리는 **기본 꺼짐**이고, **이전 버전을 복원해 HEAD가 최신이 아닐 때에도** HEAD는 후보가 아닐 것.
- 하나가 지워지지 않아도 나머지 정리는 계속되고, 실패는 던지지 않고 보고될 것.

**역검증 4건**. 그중 둘이 **처음에는 헛돌았다** — 참조 그래프를 전체 리비전으로 바꿔도, HEAD 가드를 지워도 14건이 전부 통과했다. HEAD는 보통 최신이라 "최신 N개 보관"이 우연히 지켜 주기 때문이다. `setHead`로 HEAD를 뒤로 옮기는 테스트를 추가하고 나서야 가드가 고정됐다.

### `desktop/test/component/cowork-storage-panel.test.tsx` (11) — 저장 공간 화면 (2026-08-11)

- 사용량을 읽기 전에는 **정리 버튼이 없을 것**, 계획을 보기 전에도 **없을 것**.
- 무엇이 왜 사라지는지 목록으로 보일 것, 남긴 자산의 이유도 말할 것.
- 실행이 **정책만 보낼 것** — 화면이 보여준 계획을 되돌려보내지 않는다.
- **미리보기 숫자가 아니라 실제 삭제 건수**를 보고할 것 — 재계산으로 줄어드는 것이 정상 동작이므로, 미리보기 숫자를 그대로 쓰면 사용자가 버그로 읽는다.
- 일부 실패·프로젝트 잠금을 각각 다르게 말할 것.

> 이 파일이 **실제 결함 1건**을 잡았다: 성공 메시지를 세운 직후 호출한 `load()`가 메시지를 지워, 정리는 됐는데 화면이 아무 말도 하지 않았다.

### `test/cowork-export-destination.test.ts` (8) — 내보내기 목적지 (2026-08-11)

- 새 목적지는 원자적으로 쓰이고 **임시 파일이 남지 않을 것**.
- `fail`은 기존 파일을 거부하고 **손대지 않을 것**.
- **`confirm`인데 확인이 없으면 거부할 것** — 이전에는 그대로 덮어썼다. 확인이 실려 오면 덮어쓸 것(강제가 정상 사용을 막으면 안 된다).
- `versioned`는 원본을 **절대** 건드리지 않을 것.
- 묵은 임시 파일은 다음 내보내기가 쓸어내되, **최근 것은 남길 것**(진행 중인 다른 내보내기일 수 있다). 남의 `.tmp`는 아무리 오래돼도 건드리지 않을 것.

### `test/release-checksums.test.ts` (9) — 릴리스 체크섬 (2026-08-11)

스크립트를 **하위 프로세스로** 구동한다. 함수를 직접 부르면 실제로 중요한 두 실패 — 잘못된 종료 코드와, 아무 도구도 읽을 수 없는 형식 — 를 못 잡는다.

- `sha256sum`이 읽는 형식(64 hex + 공백 2 + 이름)일 것, 배포 산출물만 담을 것, **자기 자신은 담지 않을 것**.
- maker가 만드는 중첩 디렉터리도 찾고, 경로는 플랫폼과 무관하게 `/`일 것.
- **산출물이 없으면 exit 1** — 빈 매니페스트는 실패한 패키징을 성공처럼 보이게 한다.
- `--verify`가 변조(MISMATCH) · 미등록 추가(MISSING) · 사라짐(ORPHAN)을 각각 잡을 것.

## `desktop/test/unit/text-encoding.test.ts` (17)

인코딩 감지·보존 코덱(GUI_Plan 06 §112·§118). 중심 속성은 **왕복**이다 — decode → encode가 원본
바이트를 그대로 돌려줘야 한다. 중간 표현을 검사하면 BOM을 *일관되게* 잃는 구현도 통과한다.
`mixed` 줄바꿈 파일을 손대지 않는 것, EUC-KR로 표현 못 하는 문자를 `?`가 아니라 오류로 처리하는
것, BOM이 사용자 선택보다 우선하는 것을 고정한다.

## `desktop/test/unit/code-file-encoding.test.ts` (12)

위가 코덱이라면 이쪽은 **배선**이다. 핸들러가 코덱을 쓰는지, CAS 해시를 양쪽에서 같은 정규화된
텍스트로 계산하는지, 인코딩을 지정하지 않은 저장이 파일을 원래대로 쓰는지 — 코덱이 옳아도 파일을
잃는 세 가지 경로이고, 코덱 테스트에서는 하나도 보이지 않는다.

## `test/cowork-thumbnail-cache.test.ts` (12)

썸네일·캔버스 preview 캐시(07 §5.7·§8, 21 §477). 픽셀이 아니라 **규칙**에 관한 테스트다 —
래스터라이저는 스텁이다. 여기서 잘못될 수 있는 것은 리샘플링이 아니라, 썸네일 실패가 수집을
끌어내리는 것·낡은 preview가 다른 리비전을 보여주는 것·캐시가 무한히 자라는 것이다.

## `test/goal-origin.test.ts` (9)

Goal의 소유자(06 §16.8). 재검증이 ❌로 적은 모순에 대한 **판정**을 고정한다: 동작은 유지하되
파이프라인 소유 goal은 자동 재개 대상이 아니다. 마지막 하나는 소스 수준 게이트다 —
`goalStore.create(` 호출 지점이 전부 origin을 선언하는지 검사한다. 역검증이 이 구멍을 실제로
드러냈다(ralph의 표시를 되돌려도 아무것도 깨지지 않았다).

## `desktop/test/unit/approval-impact.test.ts` (17)

승인 카드의 예상 영향·위험 배지(06 §10). 두 속성 모두 **거부**다: 모르는 도구에는 아무 줄도
만들지 않는다(그럴듯한 한 줄이 목록 전체를 장식으로 만든다), 정책 엔진의 `critical`은 하한이다.

## `desktop/test/unit/asset-range-requests.test.ts` (9)

`connect-asset://`의 바이트 range(07 §511). 흥미로운 부분은 보안 절충이고 테스트 대부분이 그것이다 —
다이제스트는 한 번 검증되고, 이후에는 파일의 `(size, mtime)`이 그대로인 것이 보증을 잇는다.
첫 range 전의 검증이 살아 있는지, 살아 있는 토큰 아래에서 파일이 바뀌면 읽기가 멈추는지를 함께
고정한다.

## `desktop/test/unit/workspace-tree-watcher.test.ts` (10)

탐색기 트리 자동 새로고침(06 §302). 고정할 값어치가 있는 것은 **억제 규칙**이다. 원시 이벤트마다
발동하는 감시자는 에이전트가 열린 파일에 타이핑하는 동안 트리를 다시 그리고, 재귀 감시는
`node_modules` 하나로 수천 핸들을 연다.

## `desktop/test/unit/symlink-listing.test.ts` (5 + 3 skip)

심볼릭 링크 표시(06 §104·§303). 링크 3건은 **skip**된다 — Windows에서 심볼릭 링크 생성에는
Developer Mode나 권한 상승이 필요하고, 일반 파일을 만들어 조용히 통과하는 테스트가 실행되지
않았다고 말하는 테스트보다 나쁘다. 판정 규칙 자체(`linkEscapesWorkspace`)는 분리해 어디서나
검증한다 — 해석 불가를 fail-closed로 처리하는 부분이 실질이다.

## `desktop/test/component/cowork-settings-policy.test.tsx` (5)

정리 정책·내보내기 기본값의 설정 도달성(07 §18.12, 11 §262). 핵심은 마지막 하나다 —
**미리보기와 실행이 같은 정책을 보내야 한다.** 다른 정책으로 실행하면 그것은 부정확한 미리보기가
아니라 무엇이 지워질지에 대한 거짓말이다.

## `desktop/test/component/approval-bar.test.tsx` — 영향·배지 5건 추가

바는 실제 이벤트 스트림으로 구동한다(필드가 event → reducer → bar를 지나므로 props 주입 테스트는
reducer가 필드를 버려도 통과한다). 카드는 직접 렌더한다 — 카드는 이벤트를 직접 읽으므로 그 경로에
가짜로 만들 reducer가 없다.

## `desktop/test/component/run-timeline-order.test.tsx` — live region 4건 추가

`aria-live` 정책(06 §213). **알리지 않는 것**에 관한 테스트다. 토큰마다 발동하는 live region은
시끄러운 기능이 아니라 쓸 수 없는 기능이다.

## `desktop/test/unit/document-search.test.ts` (22)

문서 편집기의 목차·단어 수·찾기/바꾸기(08 §4). 테스트를 지탱하는 위험 두 개는 매칭이 아니라
**위치**에 관한 것이다 — 블록을 넘는 매칭은 치환하면 문단 경계를 지우고, 앞에서부터 적용하는
모두 바꾸기는 치환 문자열이 질의와 같은 길이일 때만 맞는다.

## `desktop/test/component/document-outline-find.test.tsx` (9)

편집기가 그 결정을 **쓰는지**를 고정한다. 진짜 TipTap을 띄우는 이유는 마지막 속성 하나 때문이다:
모두 바꾸기가 ProseMirror에 **하나의 트랜잭션**으로 도착해서 undo 한 번에 전부 되돌아가야 한다.

## `desktop/test/unit/canvas-view.test.ts` (20)

캔버스 뷰포트 산술(09 §4). 순진한 구현이 틀리는 두 결정을 고정한다 — 포인터가 아니라 원점 기준
줌(휠을 굴릴 때마다 보던 곳을 잃는다), 그리고 작은 이미지를 창에 꽉 채우는 "맞춤"(아무도 요청하지
않은 확대).

## `desktop/test/unit/canvas-mapper.test.ts` — flip·crop 12건 추가

⚠️로 적혀 있던 두 필드. flip 쪽은 표가 말한 것보다 나빴다 — Fabric의 불리언을 `composeMatrix`가
읽지 않아 **저장할 때마다 뒤집기가 취소됐다.**

## `desktop/test/component/cowork-canvas-dirty.test.tsx` — 뷰포트·레이어 변환 9건 추가

지탱하는 단언은 첫 번째다: **줌은 편집이 아니다.** 뷰포트 대신 오브젝트를 움직인 팬은 화면상
똑같아 보이면서 모든 레이어의 transform을 다시 쓰고 탭을 영구히 미저장 상태로 만든다.

## `desktop/test/unit/canvas-filters.test.ts` (26)

필터 미리보기와 내보내기가 **같은 그림**인지(09 §343). 지탱하는 테스트는
`matches the CSS arithmetic the export uses` 하나다 — CSS Filter Effects §8을 그대로 옮긴
참조 구현과 색 행렬에 같은 색을 넣고 같은 답을 요구한다. 참조 구현이 구현을 호출하지 않는 것이
요점이다. 그러지 않으면 "결정론적이다"만 증명한다.

Fabric에는 `filters.Brightness`가 있고 문서에는 `brightness` 필드가 있어서 배선이 자명해
보이지만, Fabric의 밝기는 **가산**이고 CSS `brightness()`는 **승산**이다. 자명한 배선을 했으면
미리보기와 PNG가 다른 WYSIWYG 편집기가 나왔을 것이고, 그건 고객이 발견하기 전까지 아무도
모르는 종류의 결함이다.

`blur`은 공간 필터라 행렬 형태가 없다. UI에서 빼고 값만 보존하며, "여섯 종류 중 다섯"을
세는 누락 게이트가 계약에 일곱 번째가 생겼을 때 조용한 no-op을 막는다.

## `desktop/test/unit/canvas-mapper.test.ts` — 도형·필터 17건 추가

첫 번째가 이번 회차의 이유다: **새로 그린 도형이 저장에서 살아남는가.** `mergeObject`는 모르는
Fabric 타입에 `return existing`을 하는데 새 도형은 `existing`이 `undefined`라, 구현 전 실측으로
`objects: []`가 나왔다. 나머지는 두 방향을 정직하게 유지한다 — 배율이 두 번 곱해지지 않는가,
선의 **절대** 끝점이 왕복해도 그대로인가(표현은 재정규화되어도 좋다), 그리고 필터 스택에서
"없음"과 "빈 것"이 구분되는가(같게 읽으면 다음 저장에 스택이 지워진다).

기존 `keeps object kinds the editor cannot render`의 예시는 도형에서 **group**으로 바꿨다.
도형이 그려지게 됐으므로 그 규칙을 도형으로 증명할 수 없다.

## `test/cowork-image-export-scene.test.ts` — 도형 레이어 5건 추가

편집기가 쓰는 규약과 내보내기가 읽는 규약이 **같은 규약인지**를 경계 너머로 고정한다.
`bounds`는 크기, `transform`은 위치 — 합성기가 행렬을 적용한 다음 `bounds`에 그리기 때문이다.
스키마가 쓰인 이래 이 합의를 강제하는 것은 없었다(두 필드 모두 아무도 쓰지 않았다).

다섯 번째는 역검증이 요구한 것이다. 편집기는 `bounds.x`에 언제나 0을 쓰므로
`0 * canvasWidth`는 어떤 입력으로도 실패시킬 수 없었다 — 그 코드는 죽지 않았고
(`ImageCanvasService.addShape`와 에이전트는 원점을 담은 도형을 만들 수 있다) 그 생산자를
흉내 내는 테스트를 더했다.

## `desktop/test/component/cowork-canvas-dirty.test.tsx` — 도형·필터 11건 추가

왕복은 mapper 테스트가 맡고, 여기는 **배선**을 맡는다. 그중 하나는 순서에 관한 것이다:
필터 값은 미리보기를 **시도하기 전에** 기록된다. WebGL이 없거나 Fabric이 바뀌어 셰이더를 만들지
못하면 사용자는 다시 그리기를 잃을 뿐 편집을 잃지 않아야 한다.

`초기화`가 `blur`을 남기는 것도 고정한다. 이 패널은 blur을 보여 주지 못하므로, "슬라이더를
0으로"라고 읽히는 버튼이 사용자가 존재조차 모르는 값을 지우면 안 된다.

## `desktop/test/unit/layer-model.test.ts` (14)

레이어 목록(09 §5, §344). 나머지보다 값이 큰 성질이 하나 있다 — **패널은 위가 먼저이고
Fabric 배열은 아래가 먼저다.** Fabric의 순서는 칠하는 순서이고, 패널의 순서는 보는 사람에게
가까운 순서다. 뒤집기를 빼먹으면 ↑ 버튼이 레이어를 아래로 내리는데, 그건 목록이 거꾸로라는
신호가 아니라 **버튼이 고장 났다는 신호로 읽힌다.**

가장자리에서 `moveTo`가 `undefined`를 답하는 것도 같은 이유다. 클램프해서 제자리로 돌려주면
버튼은 눌리는데 아무 일도 일어나지 않고, 그것 역시 고장 난 버튼처럼 보인다.

## `desktop/test/unit/canvas-mapper.test.ts` — 순서·잠금 10건 추가

이 회차의 이유 두 개가 여기 있다. 구현 전 탐침으로 실측했다 — 편집기에서 레이어를 위로
올려 저장하면 순서가 **되돌아왔고**(`orderIds`가 *이전* 문서의 순위로 정렬했다), 잠금은
**저장되지 않았다**(`mergeObject`가 `existing?.locked ?? false`로 캔버스를 읽지 않았다).
P2-7의 flip과 같은 종류의 조용한 되돌림이고, UI만 붙였으면 "패널은 동작하는데 파일만 다른"
상태로 출시됐을 것이다.

보이지 않던 레이어(자산 URL이 풀리지 않은 raster 등)를 어디에 되돌릴지도 고정한다. 위로
올려 버리면 사용자가 **볼 수 있는** 모든 것 위로 조용히 올라와 그림이 바뀐다.

## `desktop/test/component/cowork-canvas-dirty.test.tsx` — 레이어 패널 18건 추가

앞의 14건은 패널 자체(목록 방향, 각 컨트롤이 이름이 가리키는 오브젝트에 닿는지, 잠금이
라벨이 아니라 잠금인지)를, 뒤의 4건은 **역검증이 요구한 것**이다.

행은 React 상태라서 낡는다. `disabled` 속성은 예의고 **보증은 핸들러의 가드**인데, 그 가드가
행의 `locked`를 보면 어떤 테스트로도 실패시킬 수 없었다(잠긴 행의 버튼은 애초에 눌리지
않는다). 가드가 **오브젝트에 묻도록** 바꾸고, 렌더 뒤에 잠긴 레이어를 지우려는 시나리오로
고정했다 — 더 의미 있고 검증 가능한 규칙이다.

## `test/provider-image-routing.test.ts` (14)

이미지 작업의 프로필 라우팅(23 §11). 이 파일이 존재하는 이유는 **재검증 행이 가리킨 곳이
틀렸기 때문**이다. 행은 `SmartRoutingProvider`에 `runPurpose` 라우팅을 요구하는데, 코드를 먼저
읽으니 텍스트 라우터에는 가를 능력 차원이 없다 — 요청이 이미지를 나르지 않고 structured
output도 쓰지 않는다. 능력 차이가 실재하는 이미지 경로에는 라우팅이 **아예 없었다.**

가장 값이 큰 테스트는 `the provider and the router derive capability from the same function`이다.
라우터는 provider가 생기기 **전에** "이 프로필이 생성할 수 있나"를 답해야 한다. 파생이 두 벌이면
언젠가 어긋나고, 그 실패는 최악의 형태다 — **거절할 provider에게 작업을 보낸다.**

역검증이 하나를 더 요구했다. "활성 프로필 우선"은 활성 프로필이 목록에서도 첫 번째면
"첫 번째 가능한 것"과 같은 답을 낸다. 활성을 두 번째에 두어야 갈라지고, 갈라졌을 때 잘못된
쪽은 **사용자가 고르지 않은 엔드포인트로 프롬프트를 보낸다.**

## `desktop/test/unit/raw-settings-document.test.ts` (15) · `desktop/test/component/settings-raw-json.test.tsx` (10)

전역 raw JSON 설정 편집기(32 §1016). 지탱하는 결정은 어느 단언 하나에 있지 않고 **문서가
무엇인가**에 있다 — 저장된 override이지 유효값이 아니다. 유효값을 편집하게 하면 더 친절해
보이면서 오늘의 기본값을 명시적 override로 되쓰고, 사용자 설정은 앞으로의 기본값 변경으로부터
얼어붙는다. 화면에는 아무 말도 나오지 않는다.

그 선택의 결과가 **키를 지우는 것이 no-op이 아니라 초기화**라는 점이고, 테스트 대부분이 그
결과를 고정한다. 컴포넌트 쪽 두 건은 편집이 아니라 **설정을 잃지 않는 것**에 관한 테스트다:
낡은 버퍼(불러온 뒤 다른 곳에서 바뀐 경우)의 적용 거부, 그리고 건드리지 않은 키를 보내지 않기.

역검증이 세 건을 되돌려 보냈고 셋 다 테스트가 약했던 것이다. 빈 버퍼 가드는 `JSON.parse`가
이미 실패시키므로 **메시지**를 단언해야 의미가 있었고, `key in before`는 이전 값이 `null`일 때만
truthiness 검사와 갈라지며, `toMatchObject`는 추가 키를 허용하므로 **문서 전체를 보내도
통과했다** — 그 테스트가 배제하려던 바로 그 동작이다.

## `desktop/test/unit/user-data-recovery.test.ts` (15)

`User data/recovery/`(11 §3, §15.2). 재검증 행은 "디렉터리가 없다"고 적었는데, 그 뒤에 숨어
있던 절반이 진짜였다 — **손상된 설정 파일이 사본 없이 덮어써지고 있었다.**
`catch { return {} }`는 앱을 부팅시키고(그건 옳다) 다음 쓰기가 사용자 설정 전부를 지운다.
조용히, 되돌릴 것 없이.

안전 모드 이관 테스트가 값이 큰 쪽이다. 그냥 새 위치를 보기 시작하면 실패 카운터가 0으로
읽히고, **이미 한 번 부팅에 실패한 앱은 안전 모드에 들어가기까지 한 번 더 죽어야 한다** —
사용자가 가장 감당하기 어려운 시점에.

역검증이 가드 하나를 지웠다. 격리 중복 방지용 `Set`은 어떤 테스트로도 실패시킬 수 없었다 —
저장소가 이미 파일마다 캐시를 들고 있어 디스크에 한 번만 닿는다. 가드를 지우고, 보증을 실제로
제공하는 **캐시** 쪽을 고정하는 테스트로 바꿨다.

## `test/cowork-document-style.test.ts` (20)

문서 스타일 토큰과 **그것이 대체한 주입 구멍**(07 §7, 08 §3). 재검증 행은 "스타일 스키마가
없다"고만 적었다. 그 자리를 대신하고 있던 것이 문제였다 — `htmlExport`가 `metadata.css`라는
임의 문자열을 `<style>` 블록에 그대로 이어 붙였다. 그 키를 **쓰는 코드는 저장소에 하나도
없어서**, 값을 넣을 수 있는 것은 문서를 쓰는 에이전트·HTML 가져오기·손으로 고친
`document.json`뿐이다. 구현 전 실측으로 `</style><script>…</script>`가 내보낸 HTML에 그대로
나왔고, 그 파일은 사용자가 열고 공유한다.

역검증이 네 건을 되돌려 보냈고 성격이 갈렸다. 둘은 **검증기가 두 벌**이라 지워야 했다
(`asObject`의 모양 가드는 JavaScript가 이미 하는 일이었고, pdf의 pageSize 검사는
`documentPageCss`와 겹쳤다). 하나는 **단언이 느슨했다** — 악성 문자열을 "evil"로만 찾고 있어
`display: none`으로 페이지를 지우는 값은 통과했다. 마지막 하나는 `documentStyleCss`가
**내보내기 렌더러가 넘기는 것만이 아니라 자기가 받는 것을 검증**하는지였다. 그 함수는
export되어 있으므로 "모든 호출자가 먼저 정규화한다"는 오늘 호출자들의 성질이지 함수의 성질이
아니다.

## `desktop/test/component/document-outline-find.test.tsx` — metadata 2건 추가

스타일과 무관해 보이지만 같은 회차의 결함이다. `tiptapToDocument`가 `metadata` 없는 문서를
돌려주고 저장은 리비전 전체를 쓰므로, **텍스트를 한 글자 고칠 때마다 문서 제목이 사라졌다.**
스타일도 같은 길로 사라졌을 것이다 — 글꼴을 고르고 한 단어 치면 되돌아간다.

## `test/state-migration-backup.test.ts` (15, 1 skip)

workspace `.connect-code` 마이그레이션 백업과 미리보기(11 §297·§298). `desktop-settings.json`은
SET-007 이래 변환 전 백업이 있었는데, **사용자의 실제 작업이 든 상태**(goals·plans)에는 없었다.
레코드는 로드할 때 메모리에서 변환되고 새 모양은 **다음 평범한 `save()`가 커밋**한다 — 즉 아무도
요청하지 않은 쓰기가 원본을 대체하고, 사본은 남지 않았다.

가장 값이 큰 테스트는 `the description matches the migration it describes`다. 미리보기가 실제
변환과 다른 필드를 말하면 **없는 것보다 나쁘다** — 사용자는 맞게 말한 필드까지 의심하게 된다.
둘을 같은 입력에 돌려 비교한다.

권한 거부 시나리오(백업 실패가 변환을 막는지)는 Windows에서 `chmod`가 디렉터리 쓰기를 막지
못해 자체 skip한다. 이 저장소의 다른 skip(심볼릭 링크)과 같은 종류의 한계다.

역검증이 플래그 하나를 지웠다. `migrationBackedUp`은 어떤 테스트로도 실패시킬 수 없었다 —
`list()`가 매 저장마다 살아 있는 파일에서 미리보기를 다시 만들기 때문에, 변환이 커밋되고 나면
변환할 것이 남지 않는다. 게다가 그 플래그는 **복사 뒤 쓰기 전에 실패한 저장을 재시도할 때
백업을 건너뛰게** 만든다.

## `desktop/test/unit/autopilot-dashboard.test.ts` (16) · `desktop/test/unit/workflow-event-wiring.test.ts` (6)

autopilot 대시보드(06 §267). 행은 "전용 UI가 없다"고 했는데 실측은 더 나빴다 — **워크플로
패널은 살아 있지 않았다.** 그 맵을 쓰는 유일한 경로가 작업공간을 열 때 한 번 도는
`RESTORE_WORKFLOWS`였고, 코어가 단계마다 내보내는 `workflow-update`는 IPC 경계를 넘지 않았다
(events/schemas에 0건, reducer에 case 없음). **대시보드에 필요한 데이터가 만들어지고 버려지고
있었다.**

가장 값이 큰 단언은 진행률이다. **완료/전체이지 현재/전체가 아니다** — 3단계가 실행 중인데
"3 / 3"은 끝났다는 뜻으로 읽히고, 사용자는 지켜보려고 연 화면에서 눈을 뗀다. 실패한 단계를
완료로 세지 않는 것도 같은 이유다(더 찬 막대 뒤에 실패가 숨는다).

배선 쪽 6건은 **버려지던 고리**를 고정한다. 그중 하나는 병합이다 — 복원된 카드는 `evidence`를
들고 있고 라이브 갱신은 그 필드를 보내지 않으므로, 교체하면 첫 단계 전환에서 지워진다.

역검증이 가드 하나를 지웠다. `workflow.runId`가 없을 때 자식을 비우는 분기는 어떤 입력으로도
실패시킬 수 없었다 — `DashboardPlan.runId`가 필수 문자열이라 `plan.runId === undefined`가 이미
항상 거짓이다.

## `desktop/test/unit/shape-tools.test.ts` (9) · `test/cowork-image-validator.test.ts` (11)

화살표 기하와, 그것을 검사할 사람. 붙잡아 두는 결정은 **화살표가 shape kind가 아니라
polyline이라는 것**이다 — 점들이 축과 미늘을 따라가므로 Fabric이 긋는 것과 합성기가 긋는 것이
같다. 전용 kind였다면 머리를 두 번 그려야 했고, 그것이 미리보기와 파일이 어긋나는 방식이다.

미늘 사이에서 **팁으로 돌아오는** 점이 있는 이유도 테스트가 지킨다. 없으면 선이 미늘에서
미늘로 가로질러, 화살표가 아니라 끝에 매달린 삼각형이 된다.

validator 파일은 **역검증이 만들게 했다.** `validateImageCanvas`에 테스트가 하나도 없어서,
polyline 점 검사를 없애는 돌연변이가 저장소의 모든 스위트를 통과했다. 아무도 실행하지 않는
검증기는 규칙이 실수로 지워질 수 있는 검증기이고, 이것은 잘못된 캔버스와 내보내기 경로 사이에
서 있는 유일한 것이다.

## `desktop/test/unit/explorer-menu.test.ts` (22) · `desktop/test/component/explorer-context-menu.test.tsx` (26) · `desktop/test/component/layout-preset.test.tsx` (9)

GUI_Plan 47. 파일 트리에는 **컴포넌트 테스트가 하나도 없었다** — 모든 행에 버튼 네 개가
몇 달을 붙어 있을 수 있었던 이유이고, 단일 클릭이 더 이상 열지 않게 되는 변경을 테스트
없이 낼 수 없었던 이유다.

가장 값이 큰 단언 셋.

**"접혀 있고, 마운트돼 있다."** `layout-preset`이 두 가지를 함께 단언한다. `toBeNull()`
하나면 조건부 렌더에서도 통과하는데, 조건부 렌더가 바로 이 테스트가 막는 구현이다 — 두 줄로
끝나고 스크린샷에서 완벽하게 동작하며, 실행 중에 레이아웃을 바꾼 첫 사용자에게서 계획 카드를
가져간다. 눈으로도 스크린샷으로도 보이지 않는 성질이라 DOM에 직접 묻는다.

**"거부는 그려지는 것이 아니라 버틴다."** 실행 파일에서 "기본 앱으로 열기"는 `disabled`가
아니라 `aria-disabled`다 — 사유를 읽으려면 포커스가 남아야 하고, 그러면 브라우저가 클릭을
막지 않으므로 실제로 버티는 것은 핸들러의 가드다. 테스트는 그 항목을 **클릭해서** IPC가
불리지 않음을 확인한다. `disabled` 속성이었다면 이 테스트는 브라우저의 거부 뒤에 숨어
아무것도 검증하지 못했을 것이다.

**"폴더 더블클릭이 아무 일도 안 한 것처럼 보이지 않는다."** 두 클릭이 모두 토글하면 열고
바로 닫는다. 이 케이스는 처음에 실패했고, 실패한 쪽은 코드가 아니라 내가 쓴 주석의 방향이
거꾸로였던 것이다 — 세 번째 토글이 되돌리는 게 아니라 두 번째가 되돌린다.

`connect-file-previewed`를 `viewer-panel.test.tsx`가 함께 지킨다. 그것이 없으면 단일 클릭을
"선택"으로 바꾼 변경이 **뷰어 미리보기를 조용히 가져간다** — 규약 변경 안에 숨은 회귀이고,
탐색기 쪽 테스트만으로는 잡히지 않는다(그쪽은 창 이벤트가 나갔는지만 본다).

`external-file-open.test.ts`에는 `resolveRevealTarget`과 `fileExtension`이 붙었다. reveal은
열기 경로와 **같은 격리**를 쓰는지, 그리고 실행 파일·디렉터리를 **허용한다는 의도적 차이**가
차이로 남아 있는지 양쪽을 고정한다. `fileExtension`은 `path.extname`과 답이 갈리지 않는지
비교하는데, 렌더러 번들에 `node:path`가 없어 손으로 다시 쓴 함수이기 때문이다.

리뷰 단계에서 **단언 두 개가 실제 결함을 잡았다.** 메뉴는 닫힐 때 자기를 연 곳으로 포커스를
돌려주는데, 이름 변경처럼 **입력하라고 폼을 여는** 항목에서는 그 복귀가 커서를 빼앗는다 —
두 포커스 주장이 같은 commit에 들어와 복귀가 나중에 이긴다. 다른 하나는 컨테이너의 우클릭
핸들러가 경로 입력창까지 먹어 브라우저의 잘라내기/붙여넣기 메뉴를 가로챈 것이다. 둘 다
"기능은 동작하는데 쓰기 불편한" 종류라 통과하는 테스트만 늘려서는 나오지 않았다.

8단계에서 붙은 것은 `code.entryStat` 쪽이다. 가장 값이 큰 단언은 **폴더를 재보고 세지,
그려진 트리를 읽지 않는다**는 것이다 — 트리는 걸러진 목록을 그리는데 재귀 삭제는 걸러진
항목도 지우므로, 트리의 숫자를 인용하면 버튼이 할 일을 축소해 보고하게 된다. 테스트는 아직
펼치지도 않은 폴더에서 실제 개수가 나오는지 본다. 그 옆에 "셀 수 없으면 0이 아니라 모른다고
말한다"가 있다. 크기 표기는 이진 단위와 바이트 무소수점을 고정한다 — 사용자가 탐색기의
숫자와 대조하는 값이다.

**역검증 21건 전부 HIT.** 실행 파일 비활성 판정, 메뉴 핸들러 가드, `hidden` vs 조건부 렌더,
단일 클릭 선택, 폴더 이중 토글, 우클릭 선행 선택, roving tabindex, `clampMenuPosition` 경계,
reveal 격리, `fileExtension` 구분자, 레지스트리 기본값 일치, 뷰어 미리보기 구독, 미신뢰
작업공간 가드, 포커스 복귀 무조건화, 포커스 복귀 제거, 배경 메뉴의 텍스트 필드 가로채기,
`entryStat` 하위 개수 미집계, 삭제 확인이 그려진 트리를 믿기, `formatBytes` 바이트 소수점,
셀 수 없는 개수를 0으로 보고, 상태 표시줄 전환의 롤백 제거.

## GUI_Plan 48 — Home 탭과 Cowork 표시 전환

두 요청이 한 계획이 됐다. Cowork를 지우지 않고 숨기고, 그 자리를 **같은 에이전트를 대화
중심으로 쓰는 방**이 차지한다. 검증의 무게는 화면이 아니라 세 가지 "보이지 않는 성질"에 실려
있다.

### `desktop/test/component/agent-conversation.test.tsx` (17)

대화 표면이 둘이 될 때의 게이트. 앞의 다섯 건은 **Code 방의 기존 동작**이고, provider로
승격하기 **전에** 고정한 뒤 승격 후 무수정으로 통과해야 다음 단계로 갔다. 새 방을 얻으려다
쓰던 방을 부수는 것이 이 변경의 가장 큰 위험이었다.

뒤의 열두 건이 provider가 사 오는 것이다. 가장 값이 큰 단언은 **"두 방이 마운트된 상태에서
delta 하나가 한 번만 반영된다"** — 훅 두 개로 뺐다면 구독이 둘이 되어 답변 글자가 겹쳤을
것이고, 그것은 앱이 불안정해 보이는 증상이지 설계 오류로 보이지 않는다. 그 옆에 "두 방이 동시에
보내도 런은 하나"가 있다.

`conversation` 필드를 **보내지 않는 것**도 단언한다. 생략이 기존 호출자의 동작을 그대로
유지하는 유일한 방법이고, `"continue"`를 명시적으로 보내는 것은 같은 말을 덜 안전하게 하는
것이다.

### `test/home-surface-prompt.test.ts` (7)

첫 단언이 Home에 관한 것이 아니다. **surface를 넘기지 않은 호출자가 예전과 같은 프롬프트를
받는다** — CLI·VSIX·Code 탭이 전부 그 경로이고, 공유 런타임의 프롬프트 변경은 조용히 세 호스트를
바꾼다. 그다음이 Home 계약이고, 마지막이 marker가 정확히 하나라는 것(Home 지시가 Code 턴에
남으면 그 세션은 계속 어긋난다).

프롬프트 빌더가 모듈 비공개라 stub provider로 턴을 돌려 **실제로 전송된 system 메시지**를
읽는다. 문자열 상수를 export해서 비교하면 "전송된 것"이 아니라 "선언된 것"을 검사하게 된다.

### `test/session-rotation.test.ts` (8)

실패 경로가 이 파일의 전부다. 성공 경로는 맞추기 쉽고 틀리면 바로 보이지만, **디스크가 보관을
거부한 경우**는 둘 다 아니다. 보관 실패 뒤 활성 파일을 덮으면 "보관했다"고 말한 그 대화를
지우는 것이다. 그래서 보관 대상 자리에 디렉터리를 놓아 쓰기를 실패시키고, 던지는지와
`latest.json`이 **바이트 단위로 그대로인지**를 함께 본다.

`archiveActive()`의 best-effort 계약을 건드리지 않았다는 것도 단언한다 — 두 함수가 공존하는
것이 의도이고, 옛 것을 던지게 바꾸면 그 호출부들의 동작이 바뀐다.

### `test/run-change-summary.test.ts` (11)

"근거 없으면 카드 없음"이 절반이다. tracker가 없으면 셸 명령이 무엇을 썼는지 알 수 없으므로
"완료 · 변경 없음"은 추측을 발견처럼 보이는 것이다. 안심시켜도 되는 유일한 경우는 **tracker가
지켜봤고 아무것도 없었을 때**뿐이고, 그 구분이 `read-only-tools`와 `runtime-advisory`를 다른
증거 등급으로 두는 이유다.

상한(20)을 producer가 적용하고 누락 수를 함께 싣는 것도 여기서 고정한다 — renderer가 배열을
자르면 "20개"와 "300개 중 20개"를 구분할 수 없다.

### `desktop/test/component/shell-tabs.test.tsx` (7) · `cowork-visibility.test.tsx` (12)

숨기기의 두 성질. **숨은 탭으로 들어갈 수 없다**(가드가 세 진입점이 아니라 한 곳에 있어
프로그램 경로도 잡는다)와 **보였던 탭은 언마운트되지 않는다**(설정 변경이 진행 중인 내보내기를
지우지 않는다). 후자는 눈으로도 스크린샷으로도 보이지 않아 DOM에 직접 묻는다.

`RecentsList`의 prop을 `activeTab`에서 `kind`로 바꾼 것도 여기서 지킨다. 원래 분기가
`activeTab === "code"`의 else였으므로 세 번째 탭을 그대로 넘기면 Home에서 Cowork IPC를
부른다 — 화면 이름이 아니라 **데이터 종류**를 받게 해서 네 번째 탭이 같은 버그를 반복하지
않게 한다.

### `desktop/test/component/composer-surface.test.tsx` (12)

대부분이 **달라지면 안 되는 것**이다. Home이 이 컴포넌트를 마운트하는 이유가 붙어 있는 안전
장치들(비밀값 스캔·원격 표시·게이지)이라, 그것들이 Home에서도 같은 코드로 동작하는지가 본문
이다.

유령 초안 결함이 그다음이다. 두 방이 다 마운트돼 있고 "대화 컨텍스트에 추가"가 창 이벤트라,
게이트 없이는 사용자가 보지 않는 방의 초안에 참조가 쌓인다.

### 그 밖

`home-tab`(17)은 빈 상태/스레드 전환·최근 목록의 loading/error/empty·예시 프롬프트가 **보내지
않는 것**·provider 칩이 endpoint를 노출하지 않는 것. `home-greeting`(4)은 시간 경계.
`cowork-background-status`(7)은 숨은 예약 실행의 감시와 **조회 실패 시 이전 값 유지**.
`run-result-card`(10)·`tool-card`(6)은 결과 카드의 근거별 표기와 한 호출 한 카드·키보드 disclosure.
`workspace-settings-scope`(6)은 저장소가 남의 화면 구성을 정하지 못하는 것.

### `desktop/test/e2e/home-chat-roundtrip.spec.ts` (7)

실제 앱에서만 답할 수 있는 것들. 셸이 정말 Home에서 열리는가, 두 composer가 트리에 있는 상태
에서 **화면에 있는 쪽**이 타이핑을 받는가, 전송이 빈 상태를 스레드로 바꾸는가. 그리고 §4.1의
"한 뇌, 두 방"을 눈에 보이게 고정한다 — Home에서 친 메시지가 Code 타임라인에도 있다. 독립된
채팅 둘이면 한쪽에만 보인다.

provider를 설정하지 않으므로 전송은 빠르게 실패한다. 여기서 단언하는 것은 전부 provider에
닿기 전에 일어나고, 자격증명이 필요한 스위트는 돌지 않는 스위트다. 에이전트가 범용 비서처럼
행동하는지는 프롬프트 계약이고 `home-surface-prompt.test.ts`가 직접 읽어서 확인한다.

### E2E에서 드러난 것

Home과 Code가 **둘 다 마운트**되면서 세 종류의 선택자가 모호해졌다. `getByRole`은 숨은
subtree를 걸러 주지만 CSS 선택자와 `getByText`는 걸러 주지 않는다. 접근 가능한 이름이 같은
입력창 둘은 스크린 리더 사용자에게도 실제 문제라 Home 쪽 이름을 바꿨고(Code는 그대로 두어
기존 spec이 그대로 동작한다), Home이 빌려 쓰던 `agent-chat__status` 같은 클래스도 자기 이름을
갖게 했다 — 클래스 하나가 서로 다른 두 방의 요소를 가리키는 것은 CSS에서도 테스트에서도 같은
문제다. 나머지는 spec이 어느 방을 말하는지 `.agent-chat`으로 명시하게 했다.

부팅 탭이 Home으로 바뀌면서 Code를 전제하던 spec들이 **존재하지만 채울 수 없는** 입력창을
기다리게 됐다. `waitForCodeTab()` 헬퍼를 만들어 그 spec들이 "Code로 간다"를 말로 하게 했다 —
어느 탭이 열리든 통과하던 상태보다 낫다. Cowork spec 3종은 `settings: { showCoworkTab: true }`로 켜고 돈다 — 숨겨도 기능이
살아 있다는 증거이기도 하다.

### 역검증 (30건 시도 · 29 HIT · 1 MISS)

두 건이 실제 문제를 드러냈고, 둘 다 테스트나 코드를 고쳐서 해소했다.

**M6 MISS — 테스트가 실제 회귀를 덮지 않았다.** `RecentsList`의 `kind` prop을 옛 형태
(`activeTab === "code" ? sessions : projects`)로 되돌려도 전부 통과했다. 테스트가 `code`와
`cowork`만 검사했기 때문인데, 그 둘은 두 형태가 **일치하는** 경우다. 갈라지는 유일한 입력이
`home`이고 그것이 이 변경이 막으려던 회귀다. Home 케이스를 추가해 HIT로 바꿨다.

**M17 MISS — 반증할 수 없는 가드가 하나 남아 있다.** 세션 회전은 보관본을 쓴 뒤 **다시 읽어
확인**하는데(`Session.ts:280-285`), 그 읽기를 지워도 스위트가 전부 통과한다. resolve된
`writeFile`이 바이트를 남기지 않는 상황(디스크 만적·쿼터·백신 홀드)을 이 하네스가 만들 수
없기 때문이다.

**남겨 두기로 했고, 그 판단을 여기 적는다.** 처음에는 "반증할 수 없는 보증은 다음 사람이
과신하는 보증"이라는 이유로 삭제하려 했으나, 비용이 "새 대화" 클릭당 읽기 한 번이고 막는 것이
**사용자 대화의 소실**이다. 테스트가 닿지 못한다는 사실은 가드가 쓸모없다는 뜻이 아니라 이
하네스의 한계라는 뜻이다.

그래서 이 MISS는 해소된 것이 아니라 **경계로 남는다.** 회전의 안전을 검증된 것으로 읽어야
하는 범위는 **쓰기 순서**까지다 — 보관본을 쓴 뒤에야 활성 파일을 교체하고, 앞 단계가 실패하면
아무것도 덮이기 전에 던진다. 그쪽은 보관 경로에 디렉터리를 놓는 fault injection으로 실제로
실패한다(`test/session-rotation.test.ts`). 읽기 확인은 그 위에 얹힌, **테스트가 뒷받침하지
않는** 추가 보호다.

HIT 목록: workspace 설정 차단, 숨은 탭 가드, sticky 마운트, 세그먼트/팔레트 게이트,
RecentsList `kind`, 표시 저장 롤백, 두 방 동시 실행, `surface` 전송, 새 대화 intent 유지,
실행 중 새 대화 차단, 숨은 composer 리스너, Home 모드 축소, prompt fill nonce, Home 프롬프트,
보관 실패 시 보존, 빈 세션 미보관, 근거 없는 "변경 없음", advisory 분류, 경로 상한 공유,
조회 실패 시 카운터 유지, 삭제 경로 링크, 부분 근거 경고, ToolCard disclosure, 절단 표기,
인사말 경계, 잘못된 시각 방어, Home 이어가기 목적지, provider 칩 endpoint 비노출.

## GUI_Plan 48 후속 — 커밋 시점에 미검증이던 것들

커밋 메시지가 "검증 완료"라고 읽히게 쓰였지만 실제로는 다섯 자리가 비어 있었다. 그 다섯을
순서대로 메운 기록이고, 세 자리는 테스트가, 두 자리는 실행이 메웠다.

### `desktop/test/unit/start-run-surface-and-conversation.test.ts` (9)

`surface`와 `conversation`은 **선택 필드가 네 홉을 건너가는** 구조다 — `startRun` →
`runCodeTurns` → `executeRuntime` → `createRuntimeEnvironment`. 어느 한 홉에서 빠뜨려도
타입이 통과하고, 예외도 경고도 없으며, Home은 조용히 Code 계약을 받는다. 화면은 그대로 Home
이므로 **아무도 눈치채지 못하는 종류의 회귀**다. `home-surface-prompt.test.ts`는 런타임에
`surface`가 도착했을 때 프롬프트가 무엇이 되는지를 보지만, 도착하는지는 보지 않았다.

그래서 이 파일은 프롬프트가 아니라 **배선**을 본다. 세 홉을 각각 지우는 변이가 전부 HIT다.

같은 파일이 `conversation`도 본다. `"new"`가 실제로 세션을 회전시키는가, `"continue"`와 생략이
쓰던 세션을 유지하는가, 그리고 **큐에 쌓인 후속 턴이 회전을 다시 일으키지 않는가** — 두 번째
턴이 또 회전하면 사용자는 대화 하나를 보내고 세션 둘을 얻는다.

마지막 두 건이 `RUN_ALREADY_ACTIVE`다. 거부 자체보다 **거부 시점**이 본문이다: 같은 작업공간에
두 번째 런이 들어왔을 때 거부만 하고 세션을 이미 회전시켰다면, 거절당한 런이 사용자의 대화를
옮긴 것이다. 변이 N7이 가드를 회전 뒤로 옮기는데 — 여전히 거부는 되므로 "거부한다"만 단언하는
테스트는 통과한다 — `latest.json`이 그대로인지 함께 보기 때문에 HIT다.

세션이 비어 있으면 회전이 보관을 건너뛰므로(의도된 동작), 회전 케이스는 `seedUserTurn()`으로
사용자 턴을 하나 심고 시작한다. 그러지 않으면 "회전했다"와 "빈 세션이라 아무것도 안 했다"가
같은 관측으로 보인다.

### `desktop/src/agent/runChangeEvidence.ts` + `run-change-evidence.test.ts` (10)

`run-change-summary.test.ts`는 **판단**을 덮고 있었지만 그 판단에 들어가는 **입력**은 덮지
않았다. 그리고 이 둘은 실패 방향이 다르다. 판단이 틀리면 목록이 틀리게 나온다. 입력이
유실되면 판단은 빈 배열을 받아 **"파일 변경 없이 완료"** 라고 정확하게 답한다 — 방금 고친
파일에 대해 안심시키는 카드다.

닿을 수 없어서 못 덮고 있던 것이라, 매핑을 런타임 클래스 밖으로 꺼냈다. 메서드로 두면 tracker와
manager를 다 만들어야 부를 수 있고, 함수로 두면 그냥 부를 수 있다. 위험한 방향을 테스트할 수
있게 만드는 것이 추출의 이유이자 유일한 정당화다.

가장 값이 큰 단언은 `"never reports read-only without a checkpoint"` — 무근거 입력 네 가지를
전부 돌려 **안심시키는 상태가 나오지 않는지** 본다. 개별 케이스가 아니라 불변식을 묻기 때문에
새 입력 형태가 생겨도 같이 걸린다.

### `desktop/test/component/home-i18n.test.tsx` (7)

`t()`는 문자열이 없으면 키를 그대로 돌려준다. 던지지도 경고하지도 않고 화면에
`home.recent.title`을 그린다 — 그리고 저장소의 모든 테스트가 기본 로케일로 돌기 때문에 **어떤
테스트도 실패하지 않는다.** 계획은 Home의 ko/en을 요구했고 첫 구현은 하지 않았다.

문구를 고정하지 않고 **"키가 글자로 새지 않는다"** 를 단언한다. 문구를 박으면 카피 한 줄
고칠 때마다 테스트를 고쳐야 하고, 정작 실제로 깨지는 경우는 여전히 놓친다. 검사 범위는
텍스트뿐 아니라 `aria-label`·`title`·`placeholder`까지다 — 눈에 보이는 자리만 보면 스크린
리더에만 새는 키를 놓친다.

빈 상태·에러 상태·승인 알림·스레드 전환을 따로 도는 이유는 각 상태가 **다른 문자열 집합**을
쓰고, 늦게 추가된 것일수록 한 상태에서만 렌더되기 때문이다.

파일 머리에 범위를 적어 두었다: 이 일곱 건이 말하는 것은 **Home 자신의 문자열**이다. Code
탭과 공유하는 `Composer`·`RunTimeline`·승인 카드는 Home이 생기기 전과 같이 한국어가 소스에
박혀 있고 이 변경은 그것을 바꾸지 않았다 — 영어 화면 안에서 `"메시지 전송"`을 찾는 질의가
본문에 그대로 보인다. 공유 채팅 표면의 번역은 별개의 작업이다.

### 패키징 실행 (E2E 25건 · 패키지 모드)

이것만 테스트로 답할 수 없다. agent 번들에 external로 남은 모듈은 `app.asar`에 들어가지 않고,
그 앱은 **첫 `require`에서 창도 로그도 없이 죽는다.** 개발 모드 E2E는 이 실패를 볼 수 없다.
이번 변경이 agent 번들에 `RunUndoManager`·`RunUndoStore`·`runChangeSummary` 세 모듈을 새로
넣었으므로 실제로 패키징해서 돌렸다.

`home-chat-roundtrip`·`code-chat-roundtrip`이 통과하는 것만으로는 부족하다 — 그 단언들은
메시지가 타임라인에 붙는지를 보고, 그것은 agent 프로세스가 죽어도 outbox 때문에 참이 될 수
있다. 그래서 `execution-log`를 패키지 모드로 함께 돌렸다: **같은 `runId`의 run-start와
run-end가 남는다**는 것은 agent가 실제로 `executeRuntime`을 지나갔다는 뜻이고, 그 함수의 첫
줄이 새 모듈을 부른다.

`sec.spec.ts` 6건은 패키지 모드에서 skip된다(main 프로세스에 붙을 수 없다) — 개발 모드에서
도는 스위트다.

## C-1 후속 — bash 전/후 스캔의 중복 읽기 (`test/undo.test.ts` +4)

성능 수정에 붙는 테스트가 성능을 재지 않는다. 벤치가 그 일을 하고(2026-08-13
`source-revision.md`), 여기 세 건은 **빨라지면서 조용히 잃을 수 있는 것**을 지킨다.

두 번째 읽기 패스를 지웠다. 그 패스에는 검사 네 개가 있었는데 셋은 이 경로에서 도달 불가능
했고(순회가 심링크를 애초에 넣지 않고, `maxFileBytes` 초과도 넣지 않는다) 하나만 실제로
동작했다 — **NUL 바이너리 판정**이다. 그것을 옮기면서 놓치면 undo가 바이너리 파일 위에
utf8로 디코딩된 문자열을 덮어쓴다. 파일이 깨지는데 "복원했습니다"라고 말하는 실패다.
그래서 첫 테스트가 그것 하나만 본다.

둘째는 성능 수정이 **정확성도 얻었다**는 것을 고정한다. 두 번 읽기 사이에 파일이 바뀌면
manifest의 해시와 캡처된 내용이 서로 다른 시점의 것이 되고, `endBashScan`이 하는 일이 정확히
그 둘을 짝지어 비교하는 것이다. `before.sha256`이 blob의 sha256과 같은지를 물어 **한 번의
읽기에서 나왔음**을 단언한다. 경합을 재현하는 대신 결과가 한 읽기에서 나왔다는 성질을 묻는
쪽을 택했다 — 재현 테스트는 그 자체가 불안정하다.

셋째는 초과 파일이 **빈 원본이 아니라 복원 불가로 보고되는지** 본다. 이 구분이 없으면 `/undo`가
"원래 비어 있었다"며 파일을 지운다.

넷째는 이 변경이 **새로 만든** 결함을 막는다. 캡처가 순회 안으로 들어오면서, 나중에 예산
초과로 버려질 스냅샷이라도 그때까지 본 파일들에 대해 경고를 이미 남기게 됐다 — 전에는
truncated가 캡처 루프 **앞에서** return했으므로 공짜로 얻던 성질이다. 버려진 스냅샷을 두고
"이 바이너리는 복원 불가"라고 말하는 것은 그 명령에 관한 유일한 사실(**아무것도 복원할 수
없다**)과 모순된다. 경고를 모아 두었다가 스냅샷이 살아남을 때만 기록한다.

### 역검증 (7건 시도 · 6 HIT · 1 MISS)

**P2 MISS — 관측되지 않는 메모리 가드.** `maxTotalBytes` 게이트는 둘이다. `beginBashScan`의
것은 begin과 end 사이에 JS 힙에 들고 있는 내용을 묶고, `endBashScan`의 것은 디스크 쓰기를
묶는다. 힙 쪽을 통째로 지워도 세 건이 전부 통과한다 — 둘 중 어디에 걸리든 entry의 모양이
같기 때문이다(`uncaptured: true`, blob 없음).

**출력이 없는 한도**이고 이 크기대에서 힙을 결정적으로 재는 방법이 하네스에 없다. M17과 같이
처리했다: 코드는 남기고, **테스트 이름이 그것을 덮는 척하지 않게** 고쳤다. 원래 이름이
`maxTotalBytes still bounds what the pre-scan holds`였는데 실제로 검증되는 것은 디스크 한도
쪽이라 `an over-quota file is reported as unrestorable, not as an empty original`로 바꿨고,
범위를 파일 안 주석에 적었다. 이름이 검증 범위를 넘어서면 다음 사람이 그만큼 과신한다.

HIT 6건: 버려진 스냅샷의 경고 누출, 바이너리 검사 제거, 초과 파일을 캡처 가능으로 표기, 바이너리를 states에서 누락,
순회가 내용을 넘기지 않음(pre-image 소실 — 4건 동시 실패), 상태에서 해시 누락.

## 제안 A — 읽기 전에 예산을 판단한다 (`test/undo.test.ts` +6)

성능 변경이지만 여섯 건 전부 **경계 판정**을 본다. 빨라진 것은 벤치가 증명하고(2026-08-13
`source-revision.md`), 여기서 지키는 것은 "싸게 판단하다가 잘못 판단하지 않는가"다.

판단이 싸진 근거는 포함 관계 하나다 — manifest는 `readdir` 후보의 부분집합이므로 **후보 수가
상한 이하이면 초과가 불가능하다.** 그래서 흔한 워크스페이스는 `stat`조차 부르지 않는다. 여기서
갈라지는 세 갈래가 각각 테스트 하나다: 상한 이하(크기를 묻지 않고 통과) · 크기를 물어도 여전히
초과(**아무것도 읽지 않고** 포기) · 크기를 물었더니 이내(정상 진행).

세 번째가 **의도한 동작 변화**다. 옛 순회는 manifest가 차는 순간 남은 항목이 있으면 포기했고,
그 남은 항목이 전부 애초에 건너뛸 크기 초과 파일이어도 마찬가지였다. 이제는 걷어낸 뒤에 다시
센다 — 사용자 쪽에서 undo가 되는 경우가 늘어나는 방향이고 manifest 상한은 그대로다.

네 번째가 이 리팩터링이 **새로 열어 놓은 구멍**을 막는다. 순회가 manifest에 바로 쓰지 않고
목록을 만들게 되면서, 키가 흡수해 주던 중복이 목록에는 그대로 남는다. `scanRoots`는 겹칠 수
있고(`["src", "src/api"]`), 같은 파일이 두 번 넘어가면 `maxTotalBytes`에 두 번 계상되어
할당량이 조용히 반으로 준다.

다섯 번째는 `stat`으로 판단하는 것의 한계다. `stat`은 디스크 바이트를 말하고 상한은 디코딩된
UTF-8에 걸린다. 잘못된 바이트는 U+FFFD(3바이트)가 되므로 0xFF 60바이트짜리는 `stat`에 60,
읽고 나면 180이다 — 읽기 전 판정만 믿으면 상한을 넘는 파일이 manifest에 들어온다.

여섯 번째는 시간 예산이다. 개수는 읽기 전에 정해지지만, 파일이 개별적으로 비싼 워크스페이스
(네트워크 공유·가상 파일시스템)를 막는 것은 시계다. 800개를 나열하는 데는 몇 ms, 열어서
해시하는 데는 수백 ms이므로 50ms 예산은 순회보다 한 자릿수 위·읽기보다 한 자릿수 아래에 놓인다.
단언하는 것은 **포기했다는 사실 하나**이고 얼마나 진행했는지는 보지 않는다 — 타이밍 테스트를
불안정하게 만드는 것은 대개 후자다.

### 역검증 (7건 시도 · 7건 HIT)

두 건은 처음에 MISS였고, 둘 다 **테스트가 주장한 것을 실제로 덮지 않고 있었다.**

**경계 비교.** "크기 초과 파일이 상한을 밀지 않는다" 테스트는 살아남는 파일이 2개(상한 3)라
`> cap`을 `>= cap`으로 바꿔도 통과했다 — 2는 어느 쪽으로도 초과가 아니다. 살아남는 수를 정확히
상한과 같게(3개) 만들어야 비교 자체가 관측된다.

**중복 계상.** 처음에는 blob이 있는지만 봤는데, 두 번 계상돼도 blob은 쓰인다. 두 번째 계상이
할당량을 넘겨 상태를 `uncaptured`로 덮을 뿐이라, **blob은 있는데 복원 불가라고 주장하는**
entry가 만들어진다. `/undo`가 읽는 것은 그 플래그다. `uncaptured`가 함께 서지 않는지를 봐야
잡힌다.

## 앞 커밋이 남긴 flaky 테스트 — `start-run-surface-and-conversation.test.ts`

전체 desktop 회차에서 `RUN_ALREADY_ACTIVE`로 회차마다 **다른 개수**(3건 → 1건)가 실패하고
단독 실행은 통과했다. 원인은 이 파일이 커밋될 때 넣은 **고정 60ms sleep**이다.

런이 끝나도 작업공간은 즉시 풀리지 않는다. `run.completed`를 낸 뒤 `finally`에서 LSP 어댑터를
닫고 `run-end`를 기록하고 실행 로그를 flush한 **다음에** 풀린다. 실제 파일 쓰기 위를 고정 시간
으로 건너뛰는 것은 경합이고, 전체 회차의 부하가 그것을 드러냈을 뿐이다.

sleep 하나를 **조건 대기 둘**로 갈랐다. 두 조건이 서로 다른 시점이라는 것이 요점이다.

- 세션 저장은 종료 이벤트보다 **먼저**다(`DesktopAgentRuntime.ts:1116` 저장 → `:1129` 이벤트).
  그래서 종료 이벤트를 기다리면 그 뒤에 쓰는 `seedUserTurn`이 살아남는다 — 기다리지 않으면
  seed가 teardown의 세션 쓰기에 덮이고, `archiveAndStartNew`가 "대화가 없는 세션"이라며
  올바르게 보관을 거절해서 **회전과 무관한 이유로** 회전 단언이 깨진다.
- 작업공간 해제는 그보다 늦다. 그래서 다음 런은 `RUN_ALREADY_ACTIVE`인 동안 재시도한다.
  거부 자체를 단언하는 테스트는 이 경로를 쓰지 않는다.

교훈은 sleep 값이 짧았다는 것이 아니다. **하나의 sleep이 서로 다른 두 조건을 가리고 있었다**는
것이고, 값을 늘렸다면 느려지면서 여전히 경합했을 것이다. 이후 전체 회차 3연속 green.

## midnight 테마와 파일 아이콘 (+18)

색을 검사하지 않는다. 팔레트가 읽히는지는 대비 계산과 axe가 답하고, 여기 열여덟 건은
**테마가 실제로 존재하는가**와 **아이콘 분류가 맞는가**를 본다.

### `desktop/test/unit/theme-preferences.test.ts` (8)

테마 하나가 살아 있으려면 네 곳이 동시에 알아야 한다. 레지스트리(main이 쓰기를 검증하는 곳),
파서(값을 지켜 내는 곳), CSS(그릴 곳), Monaco(편집기). 어느 하나가 몰라도 **아무것도 던지지
않고** 증상만 달라진다 — 컨트롤이 조용히 실패하거나, 값이 기본으로 되돌아가거나, 밝은
팔레트가 남거나, 편집기만 흰색이 된다.

`uiSettings.ts` 머리에 "테마 선택기가 아무도 적용하지 않는 값을 저장하던" 사고가 적혀 있다.
이 파일은 그 사고를 다시 열지 않았다는 증거다.

가장 값이 큰 단언은 **"새 블록이 팔레트의 일부가 아니라 전부를 정의한다"** 이다. 부분만 정의된
테마는 나머지를 `:root`(=밝은 팔레트)에서 상속받아, 빠뜨린 토큰이 쓰인 구석에서만 어두운
바탕에 밝은 글자가 남는다. 눈으로 훑어서는 찾기 어려운 형태라 `dark` 블록의 토큰 집합과
비교해 차집합이 비어 있는지를 묻는다.

### `desktop/test/component/theme-monaco.test.ts` (4)

`window.matchMedia`가 필요해 jsdom 스위트에 있다. 막는 결함은 좁고 흉하다 — **남색 셸 안의
흰 편집기**. 그것이 가능했던 이유는 매핑이 `EditorArea`와 `MultiEditDiffViewer`에 **똑같이
복제**돼 있었고 각자 자기가 쓰일 때 존재하던 테마만 알았기 때문이다. 네 번째 테마는 둘 중
하나만 놓치면 됐고, 놓친 쪽 패널을 열어야만 보였다.

"고정한 테마가 OS보다 우선한다"도 여기서 지킨다. 밝은 데스크톱에서 midnight를 고르면 셸은
어두운데 편집기만 밝아지는 조합이 나올 수 있었다.

### `desktop/test/unit/file-icons.test.ts` (12)

확장자 목록을 점호하지 않는다. 검사하는 것은 **모양이 순진한 파서를 깨뜨리는** 이름들이다 —
도트파일, 점 여러 개, 끝점, 점 없음. `.d.ts`를 첫 점으로 자르면 `d`가 되고, `.gitignore`를
확장자로 읽으면 모든 도트파일이 자기 이름으로 분류된다.

아이콘은 장식이므로(파일명이 옆에 있다) 틀려도 사용자 데이터가 위험해지지는 않는다. 다만
절반이 틀린 스캔 보조는 없느니만 못하다.

### `explorer-context-menu.test.tsx` (+4)

아이콘이 행에 **도달하는지**, 그리고 접근성 트리에서 **비켜 있는지**. 후자가 본문이다 —
파일명이 행의 접근 가능한 이름이고, 그 옆의 이름 없는 그래픽은 도움이 아니라 소음이다.
폴더가 열릴 때 아이콘이 바뀌는 것과, chevron이 폴더에만 붙는 것도 함께 고정한다(파일에 붙은
chevron은 펼칠 수 있다는 거짓말이다).

### `a11y.spec.ts` (+1)

**다른 스캔은 전부 기본 밝은 테마에서 돈다.** 어두운 팔레트가 읽히지 않는 채로 배포돼도 어떤
스캔도 말해 주지 않는다는 뜻이다. 토큰 대비는 CSS를 쓰기 전과 후에 두 번 쟀지만 그것은
**내가 짝지을 생각을 한 조합만** 덮는다. axe는 브라우저가 실제로 계산한 색을 읽으므로, 토큰
대신 값을 박아 넣은 컴포넌트는 그 방법으로만 잡힌다.

### 역검증 (12건 시도 · 12건 HIT)

**I2가 처음 MISS였고, 가드 절반이 반증 불가능해서였다.** 확장자 판정이
`dot <= 0 || dot === lower.length - 1`이었는데 뒤쪽(끝점)은 어떤 변이로도 관측되지 않는다 —
`weird.`는 `slice`가 `""`를 주고 그 조회가 어차피 빗나가 같은 답이 된다. **지웠다.**

앞쪽(선행 점)은 관측 가능한데 테스트가 그 경우를 담고 있지 않았다. 갈림길은 **이름 전체가
알려진 확장자와 겹치는 도트파일** 하나뿐이다 — `.ts`는 "ts"라는 이름의 도트파일이지 TypeScript
파일이 아니고, 확장자로 읽으면 설정 파일에 코드 아이콘이 붙는다. 그 케이스를 넣어 HIT.

## 감사 후속 — `system` 그림자 결함과 그것을 놓친 테스트 (+9)

직전 항목의 테스트가 **잡았어야 했는데 못 잡은 것**에서 시작한다. "팔레트를 일부가 아니라
전부 정의한다"는 단언이 `--c-*`만 비교하고 있었고, 정작 빠져 있던 것은 `--e-*`였다.

`[data-theme="system"]`이 다크 팔레트를 손으로 복제하면서 그림자 토큰 세 개를 빠뜨렸다.
다크 OS에서 `system`을 쓰면 밝은 테마용 그림자(`rgba(35,32,28,0.05~0.14)`)가 어두운 바탕에
남는다 — 10개 규칙, 그중 `--e-3`은 모달과 컨텍스트 메뉴다. **던지지 않고, 스크린샷으로도
거의 안 보이며, 색만 보는 테스트에는 잡히지 않는다.**

그래서 두 가지를 했다. 비교 대상을 **모든 커스텀 속성**으로 넓히고, 애초에 복제가 없도록
구조를 바꿨다.

### `desktop/test/component/resolved-theme.test.ts` (7)

`system`을 렌더러에서 해석하면 스타일시트에 팔레트가 한 번만 남는다. 대가는 CSS가 스스로
OS를 듣지 못하게 되는 것이고, 그래서 이 파일의 절반이 **구독**에 관한 것이다.

- 고정 테마는 구독하지 **않는다** — 밝음을 고른 사용자는 그렇게 하겠다는 뜻이고, 구독하면
  아무것도 바뀌지 않는 OS 변경마다 셸 전체가 다시 그려진다
- `system`은 **앱이 열려 있는 동안** 따라간다 — 미디어쿼리가 공짜로 주던 동작이고, JS로
  옮기며 잃을 수 있는 유일한 것이라 유일하게 고정할 값이 있다
- 언마운트에서 해제한다
- **`system`으로 되돌아올 때 다시 읽는다** — 다크를 고정 → OS 변경 → `system` 복귀 사이에는
  아무도 듣고 있지 않았으므로, 구독만 믿는 훅은 예전 답을 들고 있다

### `theme-preferences.test.ts` (+1, 1건 확대)

완전성 비교를 모든 토큰으로 넓히고, `[data-theme="system"] {` 블록이 다시 생기지 않는지
단언한다. 중괄호까지 넣어 매칭하는 이유는 **제거를 설명하는 주석이 그 선택자를 언급하기**
때문이다 — 주석이 테스트를 만족시키면 안 된다.

### `settings-registry-wiring.test.ts` (+1)

§8.3.3 3단계를 기억이 아니라 게이트로 만든다: **rendererWritable인 desktop 키 중
`SettingsModal`이 언급하지 않는 것이 없어야 한다.** 레지스트리 패널은 agent 파라미터 범주만
다루므로 `desktop` 키는 모달이 이름을 불러야만 도달할 수 있고, 두 개가 그렇지 못했다.

"저장은 되는데 아무도 읽지 않는 설정"의 거울상이고 밖에서 보면 똑같이 조용하다 — **컨트롤이
없는 기능은 없는 기능처럼 보인다.**

### `a11y.spec.ts` (+1)

`dark`는 한 번도 axe에 걸린 적이 없었다. 다른 스캔은 전부 기본 밝은 테마에서 돈다.
`system`이 이제 같은 팔레트로 해석되므로 이 스캔 하나가 둘을 덮는다.

### 역검증 (9건 시도 · 9건 HIT)

A1이 **원래 결함을 그대로 재현한다** — midnight에서 `--e-1`을 지우는 변이. 넓히기 전 테스트
로는 통과했을 것이고, 지금은 실패한다. 나머지는 `system` 블록 부활, 고정 테마의 OS 추종,
구독 누락, 해제 누락, 복귀 시 stale 값, 해석 방향 반전, 컨트롤 2종 제거.

### 기존 게이트가 이번 변경을 잡았다

`ui-settings.test.ts`의 "main allowlist가 받는 모든 키를 읽는다"가 새 키 두 개 때문에
실패했다. 파서에 키를 더하면 그 목록도 함께 갱신하라는 뜻이고, 정확히 그 일을 하는
테스트다 — 고쳐야 할 실패가 아니라 **작동한 게이트**로 기록해 둔다.

## 권장 개선 4건 — 증거 포인터 · flaky 게이트 · i18n 계약 (+8)

### `test/execution-log.test.ts` (+4) — 포인터가 좁혀지는지

`MemoryRecord.logFiles`의 주석은 빈 배열을 "이 런이 남긴 이벤트가 없음"이라 정의하는데, 그것을
만드는 `logFilesForRun`의 주석은 "파일 존재만 확인한다"였다. **두 주석이 서로 다른 계약을
말하고 있었고 코드는 약한 쪽이었다.**

그래서 이 네 건은 전부 "날짜 답과 확인된 답이 갈라지는 지점"을 친다. 같은 날 다른 런이 쓴
파일이 딸려오지 않는가, 아무것도 안 남긴 런이 빈 배열을 받는가, 자정을 넘긴 런이 **자기가 쓴
두 날만** 받는가, 회전으로 하루가 여러 segment일 때 **자기 segment만** 받는가.

마지막 하나가 D-9의 사례다 — 회전이 생긴 뒤로 포인터가 런이 아니라 **로그와 함께** 커졌다.

깨진 줄 뒤의 런을 가리는지도 본다. 강제 종료는 반쪽짜리 줄을 남기고, 거기서 스캔이 멈추면
로그가 있는 런을 "없다"고 보고한다.

### `test/execution-log-query.test.ts` — 안정화하다 한 번 더 틀린 기록

원래 단언 `tailMs <= Math.max(20, allMs)`가 전체 회차 부하에서 뒤집혔다. 절대 시간을 비로
바꾸고 최솟값을 쓰자 통과했지만 — **역검증이 MISS를 냈다.** tail을 `readAll`로 퇴행시키는
변이가 통과한 것이다. 하한 `Math.max(10, …)`이 이 코퍼스의 `readAll`(12 ms)보다 커서 비를
덮어썼다. **안정적이지만 아무것도 검사하지 않는 단언**은 flaky보다 나쁘다.

두 번째 시도에서 셋을 함께 고쳤다. 파일 **수**를 실측 코퍼스에 맞추고(6 → 40, §21은 47),
`performance.now()`로 해상도를 올리고(tail이 1 ms 남짓이라 1 ms 시계는 흥미로운 쪽을 0으로
반올림한다), 여유폭을 실측으로 정했다.

부하에서 두 값이 **같은 비율로 늘지 않는다**는 것이 이 단언 설계의 핵심이다 — tail은 고정
오버헤드가 지배해 24배까지 부풀고 readAll은 4배에 그친다. 그래서 비를 "절반 이하"로 넉넉히
잡았다. 전체 스위트를 돌리는 중에 8회 연속 통과했고 퇴행 변이는 다시 HIT한다.

### `desktop/test/unit/i18n-parity.test.ts` (4) — 강제되지 않던 마지막 다중 출처 계약

이번 세션에서 같은 결함 유형을 세 번 만났다(Monaco 매핑 복제, `system` 팔레트 복제, bash 이중
읽기). 전부 "여러 곳이 일치해야 하는데 강제가 없다"였고, 그 렌즈로 남아 있던 것이 i18n이다.

en에 없으면 키가 화면에 뜨고, ko에 없으면 한국어 화면에 영어가 섞인다 — 후자는 버그가 아니라
"아직 번역 안 한 것"으로 읽혀 더 오래 산다.

**치환자 집합도 비교한다.** `t()`는 넘어온 파라미터마다 `{name}`을 바꿀 뿐이라 한쪽에 자리
표시자가 없으면 오류 없이 값이 사라진다 — "5개 항목"이 "items"가 된다.

네 번째 단언이 나머지 셋을 지킨다. 앞의 셋은 전부 "차이가 없다" 형태라 **빈 테이블 두 개에서
자명하게 참**이 된다 — 사전이 로드되지 않아도 green이다. 크기를 보는 단언 하나가 그것을 막는다.

### 역검증 (8건 시도 · 7 HIT · 1 동등 변이)

**R2a는 공백이 아니다.** `collected.slice(-limit)`을 `slice(0, limit)`로 바꿔도 관측되지
않는데, `readTailLines`가 매번 "남은 개수"만 반환하므로 `collected.length`가 `limit`를 넘을 수
없고 두 slice가 항상 같기 때문이다. 차이가 없는 변이는 테스트가 놓친 것이 아니다.

### 하네스가 만든 오염 — 다음 사람을 위해

2번을 조사하다 "`tail`이 `readAll`보다 전혀 빠르지 않다"는 측정을 얻어 §29.2가 깨진 줄 알았다.
틀렸다. **역검증 하네스는 소스를 복원하지만 스위트에 `compile`이 들어 있어 `out/`에 변이 빌드가
남는다.** 이후의 모든 측정이 조용히 그 빌드를 재고 있었다. 재컴파일 후 tail 0.99 ms 대
readAll 39 ms로 §29.2가 유효함을 확인했다.

소스를 되돌리는 변이 하네스는 **빌드 산출물도 되돌려야 한다**. 그러지 않으면 오염이 실패로
드러나지 않고 **다음 측정의 숫자로** 나타난다.

## `test/atomic-file.test.ts` (5) — EPERM이 두 가지 뜻을 가질 때

간헐 실패 하나를 끝까지 좇아 나온 파일이다. 증상은 `createProject`가 가끔 실패하는 것이었고,
원인은 **공유 파일 쓰기 원시의 이식성 결함**이었다.

Windows는 다른 핸들이 대상을 열고 있으면(읽기 핸들이어도) `rename`을 거부하는데, 그것이 진짜
권한 거부와 **완전히 같은 모양**으로 도착한다 — `EPERM` / `errno -4048`. 그래서 오류 객체를
보는 어떤 판정도 둘을 가를 수 없다. 파일 mode는 절반만 가른다(읽기 전용 속성은 잡고 ACL은
놓친다). 남는 판별자는 **행동**뿐이다: 일시적인 것은 시간이 해결한다.

그래서 다섯 건이 두 방향을 함께 고정한다.

**일시적인 것은 통과해야 한다** — 읽기 핸들을 잡고 있다가 놓아 주면 쓰기가 성공하는가,
한 파일에 동시 접근 8개가 전부 거부 없이 끝나는가. 후자가 재현 하네스에서 옮겨 온 형태다
(수정 전 동시성 4에서 53/60 실패).

**영구적인 것은 계속 실패해야 하고, 빠르게 실패해야 한다** — 재시도가 진짜 실패를 느린 실패로
바꾸면 그것도 회귀다. 읽기 전용 속성은 mode로 증명 가능한 유일한 경우이므로 예산을 건너뛴다.
80 ms 상한이 그것을 고정한다.

**실패한 쓰기는 흔적을 남기지 않아야 한다** — 임시 파일이 저장소에 쌓이면 다음 사람이 그것을
데이터로 읽는다.

마지막 하나가 `directoryIsWritable`이다. 폴백 경로가 실제로 묻는 질문은 "이 위치를 아예 못
쓰나"인데, 잠긴 파일 하나는 그 디렉터리에 대해 아무것도 말해 주지 않는다 — 실측에서 두 실패
모두 디렉터리는 멀쩡했다. 옛 규칙은 쓰기 하나가 경합에 졌다는 이유로 **저장소를 통째로
옮겼을** 것이다. 프로브가 자기 파일을 치우는지도 함께 본다(안 치우면 검사할 때마다 쌓인다).

### 역검증 (7건 시도 · 7건 HIT)

W1이 **원래 결함을 그대로 되돌리는 변이**다 — 재시도를 걷어내면 실패한다. 나머지는 재시도
술어가 아무것도 매칭하지 않음, 증명된 영구 실패에 예산 낭비, 읽기 전용 판정 무력화, 실패 시
임시 파일 잔존, 프로브가 항상 true, 프로브가 자기 파일을 남김.

### 하네스 교훈이 실제로 반영된 첫 사례

앞 항목에서 "소스를 되돌리는 변이 하네스는 빌드 산출물도 되돌려야 한다"고 적었다. 이 하네스는
마지막에 `npm run compile`을 돌려 `out/`을 복원한다 — 그 교훈이 문서에만 남지 않게.

## S3 ComfyUI Video MCP — 한 서버, 두 종류 (`comfyui-server.test.ts` +7)

영상은 이미지와 **네 가지만** 다르다: 요청 한계, 내장 그래프 유무, 결과가 실리는 출력 키,
크기와 시간 상한. 제출·폴링·취소·다운로드·경로 격리는 같다. 그래서 서버를 나누지 않고
`RunKind` 인자로 갈랐고, 일곱 건은 **그 넷이 실제로 갈라지는지**만 본다.

가장 값이 큰 것은 출력 키다. **ComfyUI는 영상을 `images`에 두지 않는다** — 거의 모든
Wan/Hunyuan/AnimateDiff 워크플로가 끝에 두는 `VHS_VideoCombine`은 `gifs`에 쓰고 일부 노드는
`videos`를 쓴다. `images`만 읽으면 요청한 것을 정확히 만들어 낸 런을 두고 "출력이 없다"고
보고하게 되고, 파일은 ComfyUI 출력 폴더에 멀쩡히 남는다. 세 키를 모두 검사한다.

두 번째는 `workflow` 필수 선언을 **스키마에서** 확인하는 것이다. 설명 문장이 아니라 스키마가
강제해야 그 실패가 ComfyUI 안의 `node_errors`가 아니라 여기서 문장으로 나온다. 서버 내부가
아니라 `tools/list` 응답에서 읽는다 — 클라이언트가 실제로 보는 것이 그것이다.

세 번째가 한계다. 자르지 않고 거절하는 것이 이 모듈의 기존 규약이고(요청하지 않은 결과를
요청한 것과 구분할 수 없다), 영상은 프레임 수만큼 곱해지므로 상한이 이미지보다 좁다.
**거절 사유가 영상의 상한을 말하는지도 단언한다** — 구현 중 폭 4096이 *이미지* 상한 2048로
거절되는 것을 발견했고, 영상에 적용되지도 않는 숫자(영상은 1280)를 듣고 2048로 다시 시도하면
또 거절된다.

네 번째는 프로필이 실제로 다른지다. 크기 상한은 32 MB 픽스처가 있어야 관측되지만 **개수
상한은 싸게 볼 수 있고 둘은 같은 프로필에서 나온다** — 영상 6개를 돌려주는 런이 4개만
저장하는지 본다.

마지막으로 반대 방향: 이미지 워크플로에 남은 `%frames%`는 **채워지지 않아야** 한다. 기본값으로
채우면 사용자가 고르지 않은 숫자가 GPU를 움직이는 그래프에 들어간다.

### 기존 게이트가 변경을 잡았다

`tools/list는 세 도구를 알린다`가 실패했다. 도구를 더하면 그 목록도 갱신하라는 뜻이고, 정확히
그 일을 하는 테스트다 — 고쳐야 할 실패가 아니라 **작동한 게이트**다.

### 역검증 (7건 시도 · 7건 HIT)

두 건이 처음 MISS였고 둘 다 실제 문제를 드러냈다. 폭 상한 변이가 관측되지 않은 것은 이미지
정규화가 먼저 거절하고 있었기 때문이고(위의 결함), 크기 프로필 변이가 관측되지 않은 것은
테스트가 개수 상한을 보지 않았기 때문이다. 둘 다 고쳐 HIT로 바꿨다.

## S4·S5 — 브라우저와 Office 사이드카 (+42)

다섯 파일이고, 나뉜 기준은 **무엇이 있어야 실행되는가**다. 규칙만 보는 것은 아무 기계에서나
돌고, 기계에 의존하는 것은 조용히 통과하지 않고 이유를 붙여 skip한다.

### `test/browser-executable.test.ts` (12) — 순수 규칙

브라우저도 파일시스템도 건드리지 않는다. `resolveBrowserExecutable`이 `exists` 프로브를
주입받으므로 판정을 설치 상태와 분리해 말할 수 있다.

값이 큰 두 건은 **거부의 방향**이다. 설정 경로가 브라우저가 아니면 무시가 아니라 거부이고
(설정 설명이 명시한 "임의 프로그램 실행" 위험), 설정 경로가 없으면 자동 탐색으로 대체하지
않고 거부한다 — 대체하면 사용자가 지목하지 않은 브라우저가 조용히 뜬다.

URL 쪽은 **비대칭을 고정**한다. `allowLoopback: true`로도 `169.254.169.254`(클라우드 메타데이터),
RFC1918, CGNAT, `.local`/`.internal`, IPv6 ULA는 전부 거부된다. 한 플래그가 "내 개발 서버"와
"사내망 전체"를 함께 열면 안 되고, `schema.ts`가 §7.4로 같은 규칙을 적어 두었다. 자격증명이
든 URL은 거부하면서 **사유 문자열에 그 값을 담지 않는지**까지 본다.

### `test/playwright-sidecar.test.ts` (10) — 가짜 런처, 진짜 규칙

보증을 지는 것들 — 도구 인벤토리, URL 정책, 워크스페이스 상대 출력 경로, "열린 페이지 없음"
상태 — 은 Chromium에 무엇을 시키기 **전에** 결정된다. 실제 브라우저에 묶으면 그 단정들이 어느
CI에서도 돌지 않게 된다.

`browser_evaluate`·`browser_file_upload`·`browser_install`이 **존재하지 않는지**를 본다.
정책표에서 다시 켤 수 있는 것과 애초에 없는 것은 다르고, filesystem 서버가 쓰기 도구에 대해
택한 것과 같은 규율이다. 반대로 허용된 11개가 전부 있는지도 본다 — 아무도 구현하지 않는
도구의 정책 행도 같은 정도로 거짓말이다.

스냅샷 절단은 **"잘렸다"고 말하는지**가 단언 대상이다. 조용히 짧아진 트리는 페이지 전체로
읽히고, 모델은 없는 요소를 없다고 결론 낸다.

픽스처가 실제 `chrome.exe` 파일을 만든다. 사이드카가 넘겨받은 경로에 `resolveBrowserExecutable`을
다시 돌리기 때문에 존재하지 않는 경로는 (가짜) 런처에 닿기 전에 거부된다 — 처음 이 테스트가
실패한 이유이고, 실재 파일을 두는 것이 그 재검증을 우회하지 않고 통과시키는 방법이다.

구조 테스트 한 건이 섞여 있다. `McpLifecycle`이 브라우저 사이드카를 **정적 import 하지 않는지**
본다. 이것은 패키지 빌드만 잡아낸 회귀였다 — 정적 import가 `playwright-core`를 Electron main
번들로 끌어들여 Rollup이 `kerberos` 해석에 실패했다. `desktop:test:full`이 몇 분 걸려 내는
신호를 `npm test`가 초 단위로 낸다.

### `test/playwright-live.test.ts` (1) — 진짜 브라우저

계획 §3.2가 불가능하다고 판정한 주장을 실물로 건다: 벤더된 `node_modules`도 내려받은 브라우저
리비전도 없이, 번들된 `playwright-core`가 이미 설치된 브라우저를 구동한다. 페이지는 loopback에서
띄우므로 인터넷이 필요 없다. 한글 title을 읽는 것으로 디코딩까지 확인하고, 실제 PNG가 워크스페이스
아래 상대 경로로 남는지 본다. 브라우저가 없으면 skip.

### `test/office-sidecar.test.ts` (7) — 벤더 인터프리터

가짜를 쓸 이유가 없다. S5가 답하는 질문 자체가 "벤더된 CPython과 고정된 휠 7종이 실제로 MCP
서버를 돌리고 유효한 문서를 만드는가"이고, 스텁은 다른 질문에 답한다. 그래서 실제 `python.exe`를
spawn한다.

첫 건이 나머지의 전제다 — import가 되는지. 실패하면 휠이 풀리지 않았거나 `._pth`가 보지 않는
곳에 놓인 것이고, 그 상태에서는 이 파일의 어떤 결과도 믿을 수 없다.

**한글 왕복이 별도 단언인 이유**는 실측이다. Python은 stdio 인코딩을 Windows 코드페이지에서
가져오는데 이 기계에서 `cp949`이고, 한글이 든 첫 결과가 핸들러 안에서 `UnicodeEncodeError`로
죽어 "도구 호출 실패"로 보고됐다. UI가 한국어인 제품에서 모든 비-ASCII 응답이 그렇게 된다.

경로 경계는 읽기와 **쓰기 양쪽**을 본다. 만드는 쪽이 더 위험하다 — 파일이 아직 없으므로
검사가 포기하지 않고 부모 디렉터리를 해석해야 한다. 거절 사유가 경로를 되읊지 않는지도 본다.

벤더 런타임이 없으면 사유를 붙여 skip한다. 조용한 통과는 돌지 않은 커버리지를 주장한다.

### `test/mcp-tool-inventory-coverage.test.ts` (5) — 잡았어야 할 게이트

**출시된 결함이 이 파일을 만들었다.** S3가 `comfy_generate_video`를 사이드카에 추가하고 테스트
7건을 썼는데 전부 서버를 직접 구동했고, `McpCapabilityPolicy`에 행이 없다는 것을 아무도 보지
않았다. `classifyMcpCall`은 fail-closed라 그 도구는 브리지 — 에이전트가 실제로 지나는 유일한
경로 — 에서 `MCP_OPERATION_UNCLASSIFIED`로 거부됐다. 쓰이는 곳에서만 동작하지 않았다.

기존 커버리지 게이트는 *서버 id*를 비교했다. 서버 하나가 통째로 빠지는 것은 막지만 도구 하나가
빠지는 것은 못 막는다. 이 파일은 각 사이드카를 **실제로 띄워 `tools/list`를 묻고** 모든 응답에
정책 행을 요구한다 — 브리지가 런타임에 던지는 질문을 빌드 타임에 던지는 것이다.

소스의 `TOOLS` 배열을 파싱하지 않은 이유: 정적 읽기는 **도달하지 않는 표와도 일치**하고,
서버가 인벤토리를 계산하기 시작하는 순간 드리프트한다.

반대 방향도 하나 있다. playwright의 `deny` 3건이 정책에 **남아 있어야** 한다 — 사이드카에
없는 것은 그것이 거부되기 때문이고, 상류 서버로 갈아끼우면 그 셋이 함께 온다. 행을 지우면
그때 `unknown`으로 분류되어 "앱이 낡았다"로 읽힌다.

### `test/mcp-zone-gate.test.ts` (8) — 보장과 공백을 함께 고정

`mcp-zone-wiring.test.ts`는 게이트가 **호출되는지**를 본다. 이 파일은 게이트가 **무엇을
결정하는지**를 보고, 그보다 중요하게 **하지 않는 것**을 고정한다.

hard-deny 범주는 거절이고 승인으로 구제되지 않는다(§4.4 불변식 6). 거절 사유는 범주 이름만
담고 값을 담지 않는다 — 비밀 유출을 막는 코드가 그 비밀을 적으면 아무것도 막지 못한다.
객체 **키**에 숨은 비밀도 찾는지 본다. 반대로 워크스페이스 경로나 이메일은 거절 사유가
아니다 — 그것까지 막으면 브라우저로 할 일을 못 한다.

마지막 한 건은 `KNOWN GAP`으로 이름 붙어 있다. inbound 방향(가져온 내용이 로컬 도구를 조종)은
구현하지 않았고, 누군가 구현하면 이 테스트가 실패하며 계획 문서를 갱신하라고 말한다. 배선
테스트의 초록이 "교차구역은 처리됐다"로 읽히는 것을 막는 것이 목적이다.

## 연동 감사 — `test/mcp-reachability.test.ts` (6) 외 (+9)

전날 검증이 끝까지 확인한 것은 "사이드카가 프로토콜을 말하는가"였고, 확인하지 않은 것은
**그것이 사용자에게 도달하는가**였다. 세 계층이 각각 옳으면서 전체가 동작하지 않았고,
2042건이 전부 통과했다. 이 파일이 묻는 질문은 마지막 하나다.

`createDefaultSettings` → `migrateLegacyMcpDefaults` → `createMcpBridgeTools`를 사용자가 지나는
순서 그대로 실행한다. 카탈로그를 읽고 추론하면 이 결함들은 전부 보이지 않는다 — 어느 층도
틀리지 않았기 때문이다.

**"사이드카가 있는 카탈로그 항목은 출고 서버 목록에 있다"** 가 가장 값이 크다. 카탈로그 정의는
서버가 아니고 런타임에 하나에서 다른 하나를 파생하는 코드가 없다. 설정 화면은 *custom* 서버만
추가할 수 있고 custom은 정의상 unmanaged라 preflight도 정책도 받지 않는다. 그래서 목록에 없는
관리형 항목은 preflight가 아무리 `ready`라 답해도 시작될 수 없다.

**"브라우저 도메인은 기본값에서 공급자를 유지한다"** 는 §1.7 규칙의 나머지 반쪽이다.
`preferNative`가 참일 때 네이티브가 존재하지 않으면 그 선호는 표현할 대상이 없다 — 그대로 두면
설정이 기능을 삭제하고, 그것은 준비되지 않은 MCP 서버에게 도메인을 넘기는 것과 같은 실패다.

**"Excel MCP를 골라도 PowerPoint 도구가 남는다"** 는 S5가 새로 도달 가능하게 만든 결함이다.
excel 카탈로그 항목이 없던 동안에는 그 도메인이 managed로 해석될 일이 없었다.

**"릴리스 체인이 사이드카 빌드 전에 Python을 벤더링한다"** 는 빌드를 돌리지 않고 스크립트를
읽어 단정한다. 실패가 한 줄짜리 체인의 순서 실수이고, 그것을 말하는 데 10분이 걸리는 테스트는
아무도 돌리지 않는다.

마지막 한 건은 `KNOWN GAP`이다. 관리형 MCP capability 7종이 Cowork 런에 도달하지 않으며
(featureFlag와 health 두 게이트가 모두 비어 있다), 이는 GUI_Plan 45보다 앞서고 7종 전부에
동일하다. 닫으려면 Cowork 실행 정책을 바꿔야 하므로 추측으로 반쯤 배선하는 대신 flip
condition과 함께 고정했다.

### 함께 고친 단정 두 건

`mcp-bridge-enforcement`가 "playwright is covered by the native browser tools"를, 
`native-tool-provider`가 같은 억제를 참으로 단정하고 있었다. 네이티브 브라우저 도구는 존재한
적이 없다. 뒤의 것은 **바로 다음 줄에 진짜 규칙**("대체가 존재하는 곳에서만 억제한다")을 적어
두고도 그렇게 했다 — 주석이 옳고 단정이 틀린 형태라, 주석을 근거로 단정을 고쳤다. 그리고
`hasNativeImplementation` 선언을 `createRuntimeEnvironment`가 실제로 등록하는 것과 대조하는
게이트를 추가했다.

### `mcp-local-sidecar.test.ts` (+2) — 인터프리터 무결성

`server.py`의 digest만으로는 부족하다는 비대칭을 고정한다. Node 사이드카는 단일 파일이라 digest
하나가 실행되는 전부를 덮지만, python 사이드카는 작은 스크립트와 이 빌드가 벤더링한
인터프리터이고 **실행하는 쪽은 인터프리터**다. 진짜 설치본을 건드렸다가 되돌리는 대신 가짜
resource root를 통째로 만든다 — 도중에 실패하면 트리가 깨진 채 남기 때문이다. 반대 방향도
본다: digest가 기록되지 않은 `vendor.json`은 개발 트리이지 변조가 아니므로 통과해야 한다.

## 하네스 2차 점검 — `mcp-request-deadline.test.ts` (7) 외 (+8)

이번 라운드가 고친 것 중 하나는 **테스트로는 절대 보이지 않는** 부류였다. 가짜 백엔드는 즉시
답하므로, 전송 타임아웃이 총 마감이든 idle 창이든 기존 스위트는 구분하지 못한다. 실제
ComfyUI에서 1분 넘는 생성이 전부 실패하는 동안 2042건이 초록이었다.

**`startRequestDeadline`을 직접 모는 것과 전송을 통해 모는 것을 나눈 이유가 있다.** 전송이
`requestTimeoutMs`를 1초 하한으로 clamp하므로, 규칙 자체를 빠르게 고정하려면 마감을 직접
불러야 한다. 배선은 그것대로 증명해야 하므로 실제로 1.6초를 기다린다.

역검증이 이 파일의 결함 셋을 잡았고, 셋 다 "초록인데 아무것도 지키지 않는" 형태였다.

**첫째, 핵심 수정이 검증되지 않고 있었다.** progress 리셋을 통째로 지워도 통과했다 — idle 창이
1000ms인데 250ms만 기다리고 주석에는 "다섯 배"라고 적어 뒀다. 숫자를 거꾸로 쓴 것이고, 그
테스트는 리셋이 있든 없든 통과한다.

**둘째, 변이 아래에서 매달렸다.** "토큰을 무시하고 모든 요청을 리셋" 변이는 테스트를
실패시키는 대신 1시간 ceiling까지 기다리게 만든다. 하네스가 30분간 멈춰 있다가 죽었다. 죽어야
할 호출에는 `settlesWithin` 경계를 씌운다 — 매달리는 테스트는 실패하는 테스트보다 나쁘다.

**셋째, skip이 고장을 가렸다**(`playwright-sidecar.test.ts`). 패키지 산출물 테스트가 로드 실패
전체를 skip으로 처리해, 호스트가 요구하는 export 이름을 바꿔도 초록이었다. 빌드가 **없는**
것은 skip이고, 있는데 깨진 것은 실패다 — 둘을 가르는 것은 산출물 파일의 존재이지 로드 결과가
아니다.

### 함께 들어온 두 건

`playwright-sidecar.test.ts`의 **패키지 산출물 경로**가 그 하나다. 그때까지의 모든 테스트는
소스를 import했으므로, 패키지된 앱이 실제로 타는 `packaged-artifact` 경로에 대해 아무것도
증명하지 않았다. 빌드된 `.cjs`를 실제로 로드해 `tools/list`까지 간다.

다른 하나는 카탈로그의 idle 창 선언이다. 타이머로 고칠 수 없는 절반 — playwright는 진행률을
보내지 않으므로 창이 자기 최장 조작(120초)보다 넓어야 한다. 카탈로그 행에 없으면 15초로
떨어져 탐색 중에 죽는다.

## 남은 미검증 항목 (+4)

두 감사가 "미검증"으로 넘긴 것을 다시 봤고, 테스트로 옮길 수 있는 것만 옮겼다.

**`resourcesPath`는 잰 뒤 순서를 고정했다**(`mcp-local-sidecar.test.ts`). 실제 Electron 43
utility 프로세스에서 정의되어 있고 main과 같은 디렉터리라는 것이 측정됐으므로, 패키지된 앱은
`__dirname` 상향 탐색까지 가지 않는다. Electron을 루트 스위트에서 돌릴 수는 없으니 테스트가
지키는 것은 **후보 순서**다 — 위쪽에 가짜 `resources/mcp`를 두어, 탐색이 `resourcesPath`를
이기면 그것이 잡힌다. 측정값 자체는 그 테스트의 주석에 있다.

**ComfyUI 출력 키는 재는 대신 진단 가능하게 만들었다**(`comfyui-server.test.ts` +1). 가짜
백엔드는 내가 적은 키를 그대로 돌려주므로 이 가정에 대해 아무것도 증명하지 않는다. 그래서
테스트가 확인하는 것은 가정이 아니라 **가정이 틀렸을 때의 문장**이다: ComfyUI가 돌려준 키가
읽는 키에 없으면, 실패 메시지가 그 키 이름을 말하고 "출력 없음"이라고 하지 않는다. 후자는
사용자를 없는 문제(빠진 save 노드)로 보낸다.

**macOS/Linux는 OS가 아니라 분기를 검증한다**(`mcp-reachability.test.ts` +2). 이 저장소의 CI도
설치 파일도 Windows이고 그 사실은 테스트로 바뀌지 않는다. 바뀌는 것은 그 플랫폼에서 무엇을
할지 정하는 코드가 아무 데서도 실행되지 않던 것이다 — 인터프리터 경로, python 사이드카 빌드
여부, 브라우저 탐색 후보. 셋 다 platform을 주입받으므로 답이 묻는 기계에 좌우되지 않는다.
빈 후보 목록은 브라우저가 셋 있는 기계에서 "찾지 못했습니다"라고 말하게 되므로, 목록이 비어
있지 않은 것과 그중 하나가 잡히면 수락되는 것을 함께 본다.

## 권고 이행 — 가드 넷 · Cowork capability · MCP E2E (+12)

### `mcp-audit-fixes.test.ts` (8) — 가드 없이 들어갔던 수정들

이 파일이 존재하는 이유는 그 수정들이 **가드 없이 들어갔기 때문**이고, 만들자마자 값을 했다.

**F4 테스트가 즉시 실패했다.** stdin을 닫고 같은 틱에 죽이면 Windows에서 `TerminateProcess`가
먼저 도착해 자식이 아무것도 처리하지 못한다 — 수정이 no-op이었다. 실제 자식을 띄워 그 자식이
자기 `stdin` end 핸들러에서 마커 파일을 쓰게 하는 것 말고는 이 순서를 관측할 방법이 없다.

역검증이 F3 가드의 결함도 잡았다: 검사기 파일 **본문**에서 파일명을 찾고 있어서 헤더 주석에
걸렸다 — **산문을 검사하는 가드**였다. 두 목록을 export해 실제로 대조하게 바꿨다.

### `mcp-reachability.test.ts` (+5) — Cowork capability

옛 `KNOWN GAP` 테스트가 설계대로 발동했다. 자기가 적어 둔 flip condition(데스크톱이 플래그와
health를 공급함)이 일어났으므로, 그 자리에 대체 단정이 들어갔다.

**게이트가 둘이라는 것이 단정의 핵심이다.** 하나만 공급하면 모든 capability가 여전히 거부되고
"고쳤는데 아무 변화가 없다"로 보인다. 그래서 플래그와 health를 각각 본다.

**`preferNative` 억제도 단정한다.** 내장 도구가 도메인을 가지면 브리지가 발행되지 않으므로,
광고하면 레지스트리에 없는 이름이 런의 실행 가능 목록에 들어간다 — available은 *설치됨*이 아니라
*호출 가능*이다.

역검증이 여기서 둘을 잡았다. **D4는 등가 변이**였다 — `enabled` 검사를 지워도 아무도 반응하지
않는데, preflight가 더 엄격하게 같은 판정을 하기 때문이다. 가드처럼 생긴 죽은 코드라 지웠다.
**D5는 테스트가 엉뚱한 이유로 통과**하고 있었다: 부모 게이트 테스트가 애초에 광고될 것이 없는
설정을 썼다. 광고가 일어나는 설정에서 게이트만 끄도록 고쳤다.

### `mcp-python-office.spec.ts` (1) — 출시되는 모양에서 도는 첫 MCP 사이드카

S4/S5가 만든 것 중 어느 것도 E2E에서 돌지 않았다. 후보 중 이것만 결정론적이다 — GPU도,
네트워크도, **Electron E2E 안의 두 번째 브라우저**도 없다. 브라우저 spec을 넣지 않은 것은
판단이다: 이 스위트에는 이미 필요 없는 flake가 있고 실제 브라우저는 `playwright-live.test.ts`가
E2E 밖에서 구동한다.

한 spec이 출고 서버 행 · 벤더 인터프리터 preflight · 환경 오버레이 · 브리지 정책 · 교차구역
게이트 · 워크스페이스 경계를 한 번에 지난다. 결과 문자열의 한글은 장식이 아니라
`PYTHONIOENCODING` 절반을 관측하는 수단이고, 마지막에 파일이 실제로 있는지도 본다 — 런이
성공을 보고한 것과 사이드카가 무언가를 쓴 것은 다른 사실이다.

## MCP 전면 역검증과 그 결과 (+13)

12개 모듈에 35개 변이를 걸고 변이마다 MCP 관련 테스트 전부(34파일)를 돌렸다. 대상은 이번
세션이 바꾼 것이 아니라 **그 위에서 작업하며 옳다고 가정해 온 기존 코드**였다. 14건이 아무
테스트에도 관측되지 않았다.

### `mcp-local-sidecar.test.ts` — 초록이던 거짓말

**워크스페이스 경계 검사를 통째로 지워도 335건이 통과했다.** 그것을 덮는다던 테스트는 Windows에서
symlink를 만들지 못하면 `return`으로 빠져나가면서 **초록**을 냈다. 경계는 symlink 없이도
검증되므로(밖의 평범한 절대 경로) 무조건 실행되는 테스트를 넣고, 조용한 `return`을 **보이는
skip**으로 바꿨다. 같은 형태가 하나 더 있어(digest 없는 트리) 함께 고쳤다.

### `mcp-guard-coverage.test.ts` (13) — 근거만 남고 증거가 없던 가드들

전부 주석이 존재 이유를 정확히 적어 둔 것들이다. 값이 큰 셋:

**브리지의 in-band 오류 변환.** `extractMcpToolError`에는 단위 테스트가 있었지만 브리지가 그것을
**쓰는지는** 아무도 보지 않았다. 실제 사이드카에 워크스페이스 밖 경로를 물어 `isError:true`를
만드는 것이 가장 싼 재현이다.

**결과 크기 상한이 둘이라는 것.** `validateMcpResult`는 내용 바이트를, 브리지는 직렬화된 봉투를
잰다. 후자는 이스케이프가 봉투를 내용보다 크게 만드는 창에서만 도달한다 — 따옴표 900자가 JSON
1,800자가 되는 지점. 그 창을 구성하지 않으면 검증기가 먼저 잡아 바깥 검사가 죽은 코드처럼 보인다.

**전송의 프로세스 동일성.** 처음에는 실제 자식을 spawn해 확인했는데 그 자식의 수명에 좌우되는
레이스였다. 규칙은 객체 동일성이므로 스텁 둘로 양방향을 고정했다 — 오래된 콜백은 무시되고
살아 있는 것은 처리된다. 한 방향만 보면 "절대 quarantine하지 않음"으로도 통과한다.

나머지: 사이드카의 읽기·항목 상한, 취소 시 pending 정리(두 전송), 그리고 어떤 픽스처도
구성하지 않던 적대적 경우 다섯(금지 런처 카탈로그 행, 산출물 없는 기계의 마이그레이션, 사용자가
편집한 서버, 이미 managed인 행, catalogId만 있는 행).

구역 드리프트는 다르게 다뤘다. `assertLaunchZone`의 카탈로그↔표 비교는 두 표 중 하나를
편집하지 않고는 도달할 수 없으므로, **드리프트 자체를 원천에서** 검사한다 — 런타임 검사는 기동
시점에, 이것은 그 드리프트를 만든 편집 시점에 잡는다.

### 하네스가 세 번 거짓 MISS를 냈다 — 판정 전에 원인을 봐야 한다

**사이드카는 `resources/`의 번들을 실행한다.** `src` 변이 + tsc만으로는 도달하지 않는다.
`mcp:prepare`를 넣자 셋 다 HIT.

**픽스처가 변이 지점에 도달하지 못했다.** 마이그레이션 테스트 둘이 서명 불일치 행을 써서 검사
이전에 함수가 반환했다.

**단정 시점이 늦었다.** 취소 후 pending 정리를 보는데 그 사이 다른 요청의 타임아웃이
`rejectAll`로 map을 비웠다. 취소 직후로 옮겨야 관측된다.

셋 다 "MISS = 테스트 공백"으로 성급히 결론 냈다면 없는 결함을 보고했을 것이다.

### `mcp-request-deadline.test.ts` — 제가 만든 flaky

40ms idle에 10ms 하트비트는 여유가 4배뿐이라 전체 스위트 부하에서 한 번 실패했다. 20배로
넓혔다. 부하로 넘어지는 타이밍 테스트는 규칙이 아니라 스케줄러 잡음을 보고한다.

### 한 파일만 돌릴 때는 `npm run test:one`

이 저장소의 러너는 `node --test out/test/*.test.js` — **컴파일된 CJS**다. 한 파일만 빨리 보려고
`npx tsx --test test/x.test.ts`를 쓰면 ESM으로 실행되고, 모듈 네임스페이스의 속성은 재정의할 수
없어 `Object.defineProperty`로 의존성을 갈아 끼우는 테스트가 `TypeError: Cannot redefine
property`로 **거짓 실패**한다(예: `cowork-office-export-validation-wiring`은 tsx에서 2/4 실패,
실제 러너에서 4/4 통과).

`scripts/test-one.mjs`가 그 올바른 호출을 손에 잡히게 한다 — 문서만으로는 다음에 또 밟는다.

```bash
npm run test:one -- mcp-guard-coverage          # 이름·test/x.test.ts·out/test/x.test.js 모두 허용
npm run test:one -- mcp-zone-gate --no-build    # 방금 빌드했을 때만
```

기본값이 빌드인 이유는 취향이 아니라 §9.2다. MCP 사이드카는 `resources/`의 esbuild 번들을
실행하므로, `mcp:prepare`를 건너뛴 소스 수정은 **이전 번들**을 상대로 검증되고 이미 없는 코드에
대한 결과를 보고한다. `--no-build`는 그 사실을 한 줄로 알리고 넘어간다.


### `desktop/test/e2e/welcome-screen-layout.spec.ts` (2) — 2026-08-21

`.welcome-screen*` 16개와 `.boot-splash*` 4개 클래스에 **CSS 규칙이 하나도 없던** 결함을
고정한다. 두 화면은 `.app-body`와 같은 슬롯에 놓이는데 `.app-body`에만 `flex: 1`이 있어,
규칙 없는 쪽은 내용 높이(실측 1426×106px)로 접히고 상태 표시줄이 창 중간(y=151)에 붙었다.

| 케이스 | 무엇을 보는가 |
| --- | --- |
| 시작 화면이 제목 표시줄과 상태 표시줄 사이를 채운다 | `.welcome-screen`의 top이 `.title-bar`의 bottom과, bottom이 `.status-bar`의 top과 1px 이내로 맞는가. 카드가 가로 가운데(±2px)인가. 주 버튼 배경이 `transparent`가 아닌가 |
| 부팅 화면도 같은 자리를 채운다 | 같은 자리에 `.boot-splash` 마크업을 넣고 같은 기하를 잰다. 회전 표시의 `animation-name`이 `boot-splash-spin`인가 |

**왜 픽셀 값이 아니라 관계를 재는가.** "638px"은 이 창 크기에서만 참이고, 창이 커지면
테스트가 깨진다. "제 자리를 채운다"는 카드 내용이 무엇이든 창 크기가 얼마든 성립해야
하는 성질이라, 회귀만 잡고 정상 변경은 통과시킨다. 고장난 빌드에서는 532px 어긋난다.

**왜 부팅 화면은 마크업을 넣어 재는가.** 부팅 화면은 스쳐 지나가므로 띄운 뒤에 잡기
어렵다. 처음에는 CSSOM에서 `.boot-splash` 규칙의 `flex` 값을 읽었는데, 두 가지가
잘못됐다. 하나는 CSSOM이 `flex: 1`을 `"1 1 0%"`로 직렬화한다는 것(단언이 틀렸다).
다른 하나는 더 근본적이다 — **규칙이 있는지만 보면 선언이 남아 있고도 효과가 없는
변형을 놓친다.** 같은 자리에 넣어 실제 크기를 재면 둘 다 해결된다.

**음성 대조**: `layout.css`에서 추가한 블록(5,348자)을 통째로 지우고 재빌드하면 2건 모두
red — 첫 번째는 버튼 배경이 `rgba(0, 0, 0, 0)`으로, 두 번째는 "회전 표시가 멈춰 있다"로
실패한다. 되돌리면 다시 green.

## 53회차 개선안 검증 (2026-09-03)

53회차 평가가 찾은 새 결함 여덟 건을 고치며 더한 테스트 8파일 51개.

| 파일 | 무엇을 고정하나 |
| --- | --- |
| `desktop/test/component/settings-multiedit-unavailable.test.tsx` (7) | 워커가 없을 때 설정이 그 사실을 적는가 · `undefined`(모름)에는 **침묵**하는가 · 다른 범주에서는 진단을 부르지 않는가 · `multiEdit.*` 키가 전부 안내가 붙는 범주에 있는가(게이트) |
| `desktop/test/component/run-changed-file-open.test.tsx` (5) | Code 탭이 `onOpenFile` 을 타임라인에 넘기는가 · 있으면 버튼·없으면 글자 · 지워진 파일은 버튼이 아님 · Home 배선이 그대로인가 |
| `desktop/test/component/run-file-diff.test.tsx` (9) | 양쪽 내용을 그대로 넘기는가 · 새 파일은 이전 쪽이 빈 문자열 · **담지 못한/너무 큰 파일은 사유를 적고 비교하지 않는가** · 좁은 패널이라 나란히 보기를 끄는가 · 두 화면이 같은 `DiffEditorPane` 을 쓰는가 |
| `desktop/test/unit/run-file-diff-side.test.ts` (8) | 없음·빈 파일·담지 못함·너무 큼·블롭 소실이 **서로 다른 답**인가 · 상한 경계는 초과부터인가 · 상한을 넘으면 읽지도 않는가 |
| `desktop/test/unit/todo-items.test.ts` (9) | 실제 도구 결과 모양을 읽는가 · 글 필드 이름이 달라도 읽는가 · 모르는 상태를 글자 그대로 남기는가 · 모양이 아니면 `null`(예외 아님) |
| `desktop/test/component/tool-card-todo.test.tsx` (7) | 접지 않고 그리는가 · 원문이 세부 정보에 남는가 · 실패한 호출·다른 도구·실행 중 카드는 계획이 아닌가 |
| `test/write-freshness-scope.test.ts` (5) | 경계 밖이면 **존재 여부를 묻기 전에** 물러나는가 · 경로 비교가 구분자를 보는가 · 경계 안 검사는 그대로인가 |
| `test/control-poll-stop-quiet.test.ts` (4) | 우리가 시킨 종료를 보고하지 않는가 · **진짜 실패는 여전히 남기는가** · 두 곳이 같은 신호 이름을 쓰는가 |

### 이 회차에서 배운 것

- **루트 테스트는 `node --test out/test/*.test.js` 다.** vitest 로 썼다가 `npm test` 에서만
  깨졌다(`npx vitest run` 으로는 통과했다). 루트에 새 테스트를 더할 때는 `node:test` +
  `node:assert/strict` 를 쓴다.
- **빈 번역 문자열은 `i18n-parity` 가 막는다.** 화면에서 누락된 키와 구별되지 않기 때문이다.
  값이 없어야 하는 자리는 키를 만들지 말고 코드에서 비운다.
- **포장본 검증은 어느 `forge-out` 인지부터 본다.** 앱이 켜져 있으면 빌드가 `forge-out-2` 로
  물러나고 마커가 그것을 가리킨다. 옛 판을 띄워 놓고 "수정이 안 보인다" 고 적을 뻔했다.
- **좁은 자리의 diff 는 나란히 두면 못 읽는다.** 화면을 직접 띄워 보고서야 드러났고, 그
  판정을 테스트로 고정했다.

## 종합 QA 7차 시험 (2026-10-18, 독립 검토 r6 · 포장본 재시험 F1–F5)

- `test/qa1017-shell-classifier-review-r6.test.ts` (J-J) — H1 래퍼 본문 판정이 같은 본문을 다시 읽지 않고(`ClassifyScope` 메모) 글자 예산을 넘으면 critical · unknown 이다(64KB 한 번이 1초 안 — 두 번 재어 빠른 쪽, 수정 전 12~14초). H2 주석 속 아포스트로피 · `$'…'` · 닫히지 않은 따옴표가 조각을 버리지 않는다(`bash -lc "rm a" # don't`, `xargs rm`, `find -delete`, `rimraf`, 엄격 모드의 `node build.js`). M2 `git -c core.pager=cat` 은 통과, 명령을 실행하는 값은 critical 이 아닌 opaque, `GIT_PAGER=…` · `git config <key> <값>` 도 같은 등급.
- `test/qa1017-undo-r6-review.test.ts` (J-K) — H3 `settlePendingAfters` 가 디스크 · 뒤 추적기가 전 상태와 다르면 `uncaptured` 로 두어 되돌리기 · 다시 적용이 사용자 편집을 덮지 않는다. M1 `afterSettled` 가 있는 새 기록의 `edit_file` 뒤 `move_path` 삭제를 다시 적용이 건너뛰지 않는다(옛 기록만 `skip-unknown`). M3 `cutAtTextToolCallMarkup` 단일 패스. L2 사용자 레이어 `hooks.enabled` 형식 오류가 훅을 끄지 않는다. (6차 J-F 의 시험 둘은 "같을 때만" 으로 의도적으로 바뀌었다.)
- `test/cowork-empty-proposal-r15.test.ts` (J-L F4) — `cowork_document_create_proposal` 이 빈 · 빠진 `operations` 를 `ok: false` 로 거절하고 호스트 포트(저장 · 상태 전이 · 알림)를 부르지 않는다.
- `desktop/test/component/cowork-approval-card-r15.test.tsx` (J-L F1 · F2) — 중단 · 실패 · 완료로 끝난 실행의 Cowork 승인 카드는 버튼을 거두고 `approval.runEnded` 를 말한다(다른 실행의 끝으로는 거두지 않고, 만료가 먼저면 만료 문구 유지). 승인 버튼이 Code 와 같은 `approval-card__btn` 변형 클래스를 단다.
- `desktop/test/component/run-result-phase-paths-r15.test.tsx` (J-L F5) — 단계별 · 전체 파일 목록에서 추가 · 수정한 파일은 취소선이 아니고 삭제한 파일(`run-result__path--deleted`)만 취소선이다.

## 2026-10-22 QA 후속 — 데이터 계층 (C-BUG-001 · 002 · 005 · 007 · 008)

- `test/qa1022-data-layer.test.ts` (17) — C-BUG-001: CP949 파일에 `edit_file` · `write_file`(덮어쓰기) · `patch_file`(두 파일 중 하나가 CP949 면 아무것도 쓰지 않음)이 거절하고 바이트가 그대로다, `read_file` 이 "not UTF-8" 안내와 EUC-KR 디코드를 보인다, UTF-8 BOM · CRLF · 혼합 줄끝 편집은 바이트 그대로(회귀), UTF-16 파일 불변, `/undo` 가 CP949 · 이진 파일을 바이트 그대로 되돌린다, 옛 utf8 블롭 형식 기록이 그대로 복원된다(호환). C-BUG-008: `write_file` 의 `bytes` · `bytesBefore` · `bytesAfter` 가 바이트. C-BUG-002: 실패한 편집의 파일은 체크포인트에 없다, 상한 초과 파일이 끼어도 `/undo` 가 나머지를 복원하고 그 파일을 이름 · 이유(`maxFileBytes`)로 말한다, 복원할 것이 없으면 빈 목록이 아니라 이름 · 이유로 막힌다. C-BUG-007: `/undo-history` 는 목록만 보이고 파일 · 기록을 바꾸지 않는다. C-BUG-005: 바뀐 것 없는 실행은 증분 기록을 남기지 않는다, 실행 중에 `open` 기록이 디스크에 있고 커밋이 그것을 바꾼다, **자식 프로세스를 PID 로 죽인 뒤** 다음 프로세스의 `/undo list` 가 `interrupted` 로 보이고 `/undo <id>` 가 파일을 되돌리며 대화는 되돌리지 않는다.
- `test/qa1022-data-layer-r18.test.ts` (14) — 독립 검토 review18-data 1–9: 단계 A→B→A 경로가 실행 기록에 남아 2 단계 되돌리기 뒤 전체 되돌리기가 A 로 돌린다(1), 다른 호스트 기록은 죽음으로 보지 않음 · 같은 PID 다른 인스턴스는 죽음 · 이 프로세스 기록 · 옛 기록 판정(2), 셸 명령 시작 시 열린 기록에 untracked · 경고, 끝나면 경고가 사라짐(3), 증분 기록이 `checkpoints.json` 을 쓰지 않고 커밋이 열린 기록 파일을 거둠(4), 거절 문구가 셸 변환 · 승인을 말함(5), UTF-16 BOM 읽기 · BOM 없는 UTF-16LE 편집 거절 · NUL 섞인 UTF-8 은 편집 가능(6), 막 쓴 고아 블롭은 남기고 오래된 것은 지움(7), commit 실패 뒤 기록이 `abandoned` 로 중단됨(8), 부분 복원 결과가 "conversation was rewound" 를 말함(9), `readBlobInfo`. 변이 확인: 수정마다 하나씩 되돌리면 해당 시험이 실패한다.
- `test/qa1022-data-layer-r20.test.ts` (9) — 출시 판정 리뷰 review20-final 1–5 와 엔진 · CLI 레인 검토: 중단된 실행(쓰던 도중의 second.txt)의 `/undo <id>` 는 아무것도 바꾸지 않고 `/undo <id> --force` 를 안내하며 그 명령이 실제로 두 파일을 원본으로 되돌린다 · `--skip-unverified` 는 나머지만 되돌린다(1), write_file 이 CP949 파일을 통째로 바꾸고 "not UTF-8" 경고 · `/undo` 로 원본 바이트(2), 지우지 못한 열린 기록 파일이 정리되고 prune 뒤에도 되살아나지 않음 · `list` 가 같은 id 를 한 번만(3, D10), CLI `run` 의 finally 가 남은 커밋을 한다(4, 소스 구조 단언), 열린 기록의 단계 A→B→A 경로 보존(D2) · NUL 블롭은 텍스트 아님(D12) · 도중의 파일은 충돌이 아니라 `unverifiable` 이고 `uncapturedReason: "interrupted"`(D13), 되감기가 쓰기 신선도 기억과 저장 사본을 잊는다(6). 변이: review20 의 살아남은 D2 · D10 · D12 · D13 과 이번 수정 6종이 모두 죽는다.
- 뜻이 바뀐 시험(review20-final 2): `test/qa1022-data-layer.test.ts` "C-BUG-001: write_file replaces a CP949 file as a whole only with an explicit warning"(거절 → 경고와 함께 교체), `test/qa1022-data-layer-r18.test.ts` r18-5(거절 문구는 이제 edit_file 로 확인).
- 바뀐 기존 시험: `test/undo.test.ts` "C-1: a binary file …"(이진 파일은 이제 바이트로 담는다 — Plan/49) · "제안 A: invalid UTF-8 is measured and held as its on-disk bytes"(디코드로 커지던 것이 곧 손상이었다), `test/qa1017-undo-r5-review.test.ts` "HIGH: a write stopped before it ran …"(바뀌지 않은 x.txt 는 이제 체크포인트에 없다 — 다시 적용이 지우지 않는다는 요지는 그대로).

## 쓰기 신선도 가드 (2026-10-19, 종합 QA 2026-10-17)

- `test/write-freshness-session.test.ts` (21) — 같은 런에서 자기가 만든 파일 다시 쓰기(A2) · 다음 런(B1) · 단계마다 새로 만든 실행기(같은 세션)에서 이어지는가 · 다른 대화는 기억을 나누지 않고 본 적 없는 기존 파일의 첫 쓰기는 여전히 한 번 막는가 · 읽은/쓴 뒤 디스크가 바뀌면 "changed on disk" 로 막고 재시도는 통과하되 그 사이 또 바뀌면 다시 막는가 · 실패한 `edit_file` 은 "본 것" 이 아닌가 · 성공한 `edit_file` · `patch_file` 대상은 본 것인가 · 세션 없는 실행기 · `PlanOrchestrator` 의 반복 예산 연장 런과 다음 단계 런(엔진) · 새 거절 문구의 ko 번역. 독립 검토 후속: `move_path` 는 본 원본의 기억만 옮긴다(MEDIUM-2) · 그 밖 쓰기 도구가 만든 내용은 본 것이 아니다(LOW-3) · 압축 뒤 잊는다 · 분리 사본(`isolatedWriteFreshness`)의 읽기는 본래 대화로 새지 않고 두 런처가 그 옵션을 단다(MEDIUM-1) · 승인 대기 중 바뀐 파일을 막는다(LOW-4) · "in this conversation" 문구와 ko(LOW-8) · 지문 읽기의 마감(LOW-6, 소스 단언).
- `desktop/test/unit/rewind-forgets-write-freshness.test.ts` (1) — 읽은 뒤 `code.rewindSession` 하면 같은 대화의 통째 덮어쓰기를 다시 한 번 막는다(MEDIUM-1).
- `test/write-freshness-scope.test.ts` — 소스 형태 단언이 `private async checkWriteFreshness(` · `= await fileFingerprint(` · `rememberFingerprint(seen, resolved, current)` 를 본다(경계 검사가 존재 확인보다 먼저라는 의미는 그대로).

## 최대 상한 한도 (2026-10-21)

- `test/setting-maximums-99-999.test.ts` (14) — 횟수·반복·동시 수 설정 32개(1차 28 + 후속 `goal.maxIterations` · `plan.maxPhases` · `goal.maxVerifierFailures` · `secondBrain.retrieval.maxNotes`)의 최대를 99/999 로 연 변경을 표 하나로 묶는다. 후속에서 더한 것: goal 반복 상한이 999 두 키를 먼저 막지 않는지, `maxVerifierFailures` 폴백의 상한 99, 재시도 대기의 작은 n 회귀(500…8000 ms)와 `baseDelayMs` > 1875 에서 30 s 로 깎이는 것, NaN/Infinity `baseDelayMs` → 500(ToolExecutor · RetryPolicy — 재시도 대기 ms 는 호출 스택에 `sleep` 이 있는 setTimeout 만 0 ms 로 돌려 기록한다), VS2022 블록을 줄 형식이 아니라 DisplayName~`public` 구간으로 찾기. 1차 내용: manifest `maximum`·`minimum`·`default`, 생성 레지스트리 `max`, `validateSettingWrite`(새 최대 허용 · +1 거절 · 소수 거절), `Settings.load`(새 최대 그대로 · +1 은 새 최대로 · 비숫자는 기본값 · 소수는 가장 가까운 정수), CLI 환경변수 6개와 `--phase-max-iterations`/`--max-iterations` 999, VS2022 옵션 설명의 `(min–999)`, 웹 검색 결과 수(소비 지점 `runWebSearch` 가 1..99), 명확화 게이트가 설정한 9 라운드를 다 도는지(옛 하드 상한 6), 도구 재시도 대기 상한(`baseDelayMs` 2^31 로 setTimeout 한계 초과를 재현 — 상한이 없으면 300 ms 안에 25회 시도). 비율·점수 척도와 네 자리 이상 상한 16 키가 **바뀌지 않았음**도 단언한다.
- 옛 최대를 고정하던 시험을 같은 의미로 옮겼다: `schema.test.ts`(goal 실패 100→999 · phase pause 50→99, VSIX 키 적재의 `maxRounds` 9 는 이제 범위 안), `settings-registry.test.ts`(같은 두 키), `logging-always-on.test.ts`(retentionDays 9999 → 999), `ambiguity-gate.test.ts`(하드 상한 6 → 99), `scripts/vsix-settings-probe.cjs`(설치본 프로브의 두 키), `desktop/test/component/settings-error-code.test.tsx`(`plan.maxPhases` 에 최대 99 가 생겨 999 는 화면이 저장 전에 막으므로 mock 된 main 거부를 유도하는 값을 12 로).

## VS Code 확장 QA 후속 (2026-10-22, v1.6.49 종합 QA)

- `test/qa149-vscode-webview.test.ts` (10) — `main.js` 를 jsdom 의 실제 마크업 위에서 돌린다. V-BUG-001: usage · tokens 카드 뒤 finalAnswer 가 답을 다시 그리지 않는다(긴 답 · 80자 미만 · 오류로 먼저 닫힌 부분 답), 같은 말을 두 번 하면 두 답이 다 보이고, 흐르지 않은 답은 한 번 그린다. V-BUG-003: failure · error 같은 문장은 카드 한 장, `hint: "modelMissing"` Continue 카드는 ko · en 모두 모델 고르는 길을 말한다. V-BUG-004: 되감기 뒤에도 결과 메시지 · 도구 카드 · 앞 메시지 시각이 남고 그 턴만 `.undone-turn`, `/redo` 가 거둔다, 화면에 없는 체크포인트면 다시 그리되 결과는 남는다. V-BUG-006: `Retry 2/5` · 분모를 모르면 `Retry 3`. 독립 검토 후속(+2): 한 묶음의 여러 실행(자동 이어쓰기) 중 되감은 실행만 표시 · `/redo` 도 그 실행만, 앞 실행을 되감으면 뒤까지 · 말풍선은 첫 실행 기준. `streamStart` 의 실행 단위 초기화(같은 묶음의 다음 실행이 같은 답 · 같은 실패를 다시 보인다 — 변이 W5 를 죽인다).
- `test/qa149-vscode-host.test.ts` (14) — `retryTotal` 분모(provider · 도구 문장, 모르면 없음), failure 문구 번역이 error 와 같다, `isMissingModelError`, `continuationPromptFor`(실패한 실행의 대화 id 와 다음 대화 id 가 다르면 질문을 첨부와 함께 다시 — 새 대화에 다른 질문이 있어도, 같은 대화면 합성 턴 · "지금 반영" 이 마지막이어도 이어서만, 기억 · 다음 대화가 없으면 종전, 요청 문구 존중 — 변이 M4 를 죽인다), 실패한 실행의 대화 id · 첨부를 기억하는 자리(소스 — `runSinglePrompt` 는 런타임 전체를 조립해야 한다), 원본 보관 실패 시 살린 사본을 원본 보관 위치라고 말하지 않음(ko · en), 새 문구의 ko · en 키, `undoRewindMessage`(되감기지 않았으면 없음 · 되감겼으면 `rewind`), 되감기 갱신이 `slashResult` 보다 먼저(소스 순서), `describeSessionRecovery` ko · en 한 줄.
- `test/qa149-vscode-host-behaviour.test.ts` (5, 출시 판정 리뷰) — `vscode` 만 스텁으로 바꾸고 컴파일된 `SidebarChatProvider` 메서드를 진짜로 부른다(예전의 소스 글자 단언 — `lastRecovery()` 출현 횟수는 두 번째가 주석이라 변이 M7 이 살아남았다): 사이드바 열기(`loadSession`)가 잘린 대화를 보관하면 경고 1번 · 멀쩡하면 0번(변이 M7 을 죽인다), replaced 는 상태 표시줄 · 팝업 없음, Continue 가 새 대화로 넘어간 질문을 첨부와 함께 `runChatInput` 에 넘기고 같은 대화면 종전 문구, `postInit` 이 살아 있는 Continue 기억 · 안내를 지우지 않고 같은 카드로 다시 그린다.
- `test/qa149-session-salvage.test.ts` (5) — V-BUG-010: 반으로 잘린 `latest.json` 의 닫힌 메시지 12개가 `<id>.json` 으로 목록에 오르고 원본은 그대로 보관 · 알림에 `sessionId` · `salvagedMessages`, 메시지 한가운데서 잘리면 끝나지 않은 턴을 버린다, 살릴 것이 없으면 종전대로, 더 온전한 같은 id 사본을 덮지 않는다, 잘리지 않았는데 대화가 아닌 파일(V-C3)은 살리지 않는다. 독립 검토 후속(+2): BOM 이 붙은 잘린 파일 · BOM 만 붙은 온전한 대화.
- `test/qa149-settings-import-validation.test.ts` (6) — V-BUG-005: QA 의 범위 밖 파일(5000 · 150 · "abc" · 12.5 · 0)은 다섯 개 `rejected`(이유 포함) · `mode` 만 적용(지금 모드 edit), 최솟값 · 최댓값 경계와 그 바깥 한 칸, enum · boolean · 문자열 배열 형식. 독립 검토 후속: 실행 · 경로 · 확인 우회 키 12개 거절, 조이는 값은 들어오고 지금보다 푸는 권한 · 모드는 막고 같은 값은 들어온다, 평범한 설정의 내보내기 → 가져오기 왕복. 출시 판정 리뷰(+4, 총 10): 같은 기계 왕복 15개(실행 · 경로 · 권한 키 포함) 전부 적용, 거부 이유가 사실과 맞다(엄격한 정책 값을 "권한 완화" 라고 하지 않음), 악성 백업의 연결 대상(프로필 주소 · 활성 프로필 · 엔드포인트 · 키 참조) · 실행 기능 토글 거부, 프로필은 같은 id · 주소 · 키 참조면 통과(이름 · 모델 변경 허용) · 새 주소 · 새 id · 다른 키 참조는 거부.

## 종합 QA 2026-10-22 후속 — 데스크톱

- `test/subagent-cli-path-untrusted-cwd.test.ts` (3) — D-BUG-001: 작업 디렉터리에 `out/cli.js` 가 있어도 `resolveCliPath()` 가 그 경로를 돌려주지 않고(`undefined`), `CONNECT_CODE_CLI_PATH` 는 그대로 이기고, argv[1] 이 `cli.js` · `connect-code-cli` 이면 자기 자신이다.
- `desktop/test/unit/multi-edit-worker-untrusted-cwd.test.ts` (4) — D-BUG-001: main 진단 판정(`isCliWorkerAvailable(resolveCliPath())`)이 cwd 의 `out/cli.js` 로 "사용 가능" 이 되지 않고, 명시적 환경변수는 허용, 판정 함수의 없음 · 빈 문자열 · 없는 파일, 진단 · 실행 검사의 배선과 `resolveCliPath` 본문에 `process.cwd()` 가 없음(소스 단언). `composer-multi-edit-availability.test.tsx` 의 배선 단언을 새 판정 함수로 옮겼다.
- `desktop/test/unit/app-window.test.ts` "다시 로드 단축키 (D-BUG-002)" (4) — 운영 빌드에서 Ctrl+R · Ctrl+Shift+R · Cmd+R · 한글 입력 상태(`key` "ㄱ", `code` KeyR)는 메뉴 가속기만 끄고 페이지로는 보낸다, F5 계열은 막는다, 다른 키에서는 메뉴 가속기를 되살린다(확대 · AltGr 글자 입력), 개발 모드는 그대로.
- `desktop/test/component/run-timeline-steer-midstream.test.tsx` (5) — D-BUG-003: "지금 반영" 을 받은 뒤 첫 글 조각이 앞 답에 붙고 앞 답이 "중단됨" 으로 닫히고 말풍선이 그 뒤 · 다음 답 앞에 선다, 다음 조각 전에도 말풍선이 보인다, 흐르던 글이 없으면 바로(중단됨 없음), 도구가 끼면 도구 카드 뒤, 엔진이 넣기 전에 실행이 끝나도 남는다. `run-timeline-r14.test.tsx` 의 순서 시험은 엔진의 실제 사건 순서(받은 뒤 조각 하나가 앞 답의 끝)로 고쳤다.
- `desktop/test/component/editor-external-change-state.test.tsx` (6) — D-BUG-004: 외부 변경 → 다시 읽기 → 배너 사라짐, 다시 읽기 → 편집 → 저장 → 또 바뀜 → 내 편집 유지 → 저장이 새 디스크 해시로 성공(QA keepmine2 순서), 배너가 남은 채 저장이 성공하면 낡은 알림을 지움, 삭제 → 다시 생김 → 다시 읽기, 편집 중 외부 변경 → 저장 거부(알림 유지) → 유지 → 저장 성공, 다시 읽는 사이 새 알림은 남김. 가짜 디스크는 실제 에이전트와 같은 CAS 규칙으로 판정한다. 편집은 `monaco-stub.ts` 의 `__simulateUserEdit` 로 흉내 낸다.
- 독립 검토 review18-ui 후속: `subagent-cli-path-untrusted-cwd` 에 "진입점이 `my-cli` 폴더면 실행하지 않는다"(수정 전 `node <폴더>` 가 실제로 돌았다), `multi-edit-worker-untrusted-cwd` 에 argv[1] 폴더 판정과 CRLF 무관한 본문 범위 단언, `app-window` 에 운영 메뉴(reload · forceReload · toggleDevTools 없음, 확대 · 편집 · 창 역할 유지) · DevTools 자동 닫기 · 개발 모드 무변경 3건, `editor-external-change-state` 에 "저장 중에 더 친 글자"(감시 기준이 저장한 해시로 옮겨지고 두 번째 저장이 그 해시로 성공), 새 `desktop/test/component/provider-status-run-wiring.test.tsx`(4: 시작 시점 프로필을 끝 사건과 함께 보냄 · 재생된 사건은 보내지 않음 · 시작을 못 본 실행은 보내지 않음 · 같은 프로필 성공), `provider-status-from-runs` 에 프로필 불일치 · 모름 단언. `monaco-stub.ts` 는 편집기마다 상태를 갖고 폐기하면 리스너를 지운다.
- 출시 판정 review20-final 후속: `editor-external-change-state` 에 "저장 진행 중 [다시 읽기]"(수정 전 디스크가 `v1` 로 덮임), 새 `desktop/test/unit/qa1022-undo-blocked-branch.test.ts`(2: 블롭 삭제 → `UNDO_UNCAPTURED`, 부모 폴더 정션 → `UNDO_BLOCKED` · 밖의 파일 불변 — 갈래를 끈 변이 M6 에서 둘 다 실패), 새 `desktop/test/unit/not-restored-reason-code.test.ts`(3: 엔진 소스의 이유 문장 표 → 코드), 새 `desktop/test/component/run-result-undo-blocked.test.tsx`(2: blocked 결과에 카드가 "전체 되돌림" 이 되지 않음 · `UNDO_BLOCKED` 의 ko/en 문장), `run-timeline-steer-midstream` 에 "정확한 경계 표시는 실행이 끝나면 지워진다", `app-window` 운영 메뉴 단언에 `filemenu` · `togglefullscreen`(변이 M5 두 가지에서 실패).
- `desktop/test/unit/provider-status-from-runs.test.ts` (9) — D-BUG-006: 성공한 실행이 "인증 거부" · "끊김" · "모름" 을 해제, 401/403 실패가 "인증 거부" 로, 바뀔 것이 없으면 같은 객체, 모델 상태 등 다른 필드 불변, 끝 사건 분류(성공 · 인증 거부만, 다른 실패 · 중단 · 결과 없는 완료는 아님), `runStopError` 가 401 · 403 에만 `authRejected: true` 를 싣는다(404 · 500 · 반복 한도는 아님), 대화 컨텍스트 배선(소스 단언).

## 2026-10-22 QA 후속 — 안내 · 종료 코드 · 신선도 · --config

- `test/qa1022-cli-config-precedence.test.ts` (8) — C-BUG-003: `--config` 의 generation.* · runtime.iterationDelayMs(c01) 가 CLI 설정에 도달, 파일이 말하지 않으면 CLI 기본값 그대로, 플래그 > 파일 > env(generation · iterationDelayMs · firstTokenTimeoutMs · hooks/Think · plan · memory · contextWindow), `--session` 을 파일의 `sessions` 절이 지우지 않음, 범위 검증은 그대로 던짐.
- `test/qa1022-plan-stop-guidance.test.ts` (7) — C-BUG-015 · V-BUG-015 · D-BUG-005 · C-BUG-006: 진척 없는 반복 상한 멈춤의 문구(원인 · `plan.phaseMaxIterations` · `Next:` 명령) · 상태 사건 제목에 진단 원문 없음 · ko 규칙, `recovery` 손잡이 정보와 failed 계획의 `resume <id>` · `retry-phase <id>`, 변경 뒤 멈춘 단계의 status next(approve/retry-phase) · approve 직접 수락, 공용 규칙표(`planPhaseRecoveryActions` · `planRecoveryOf` · 이벤트 스냅숏), `/goal status` 의 next, `slashResultExitCode` 표, 토큰 예산 · 상한 실패 ko 규칙.
- `test/qa1022-write-freshness-persist.test.ts` (6) — C-BUG-004: 자식 프로세스 둘로 쓰기 → 종료 → 재개 → 같은 파일 덮어쓰기 통과, 프로세스 사이 외부 변경은 거절, 손상 · 모르는 판 · 작업공간 밖 경로 기록은 믿지 않음(던지지 않음), 기록이 줄면(되감기) · 다른 작업공간 기록이면 잊음, 같은 프로세스의 전체 잊기 · 압축(만든 것만)이 저장에 반영. V-BUG-011: 압축 뒤 읽기만 한 기존 파일은 여전히 1회 거절, 문구는 "압축으로 빠졌다".
- `test/qa1022-retry-max-attempts.test.ts` (2) — G-5(c): `RetryPolicy` 결정의 `maxAttempts`, 전달기가 필드를 먼저 쓰고 문구 파싱은 폴백 · 말이 안 되는 값은 버림.
- `test/write-freshness-soft-block.test.ts` B "압축 뒤 — 읽기만 한 파일은 막고…" — 거절 문구 단언을 새 사유("that read was dropped from the context by compaction")로 갱신(차단 단언은 그대로).
- `desktop/test/component/run-timeline-steer-midstream.test.tsx` (+4) — G-5(a): `boundary: "engine"` 이 붙은 `injected` 뒤에는 `applied` 에서만 앞 답을 닫는다(글이 아닌 사건 뒤 주입 "fiNEW ANSWER" 재현 · 넣기 전 여러 조각 · 도구 · 끝).
- `desktop/test/unit/qa1022-undo-partial.test.ts` (2) — G-5(b): 상한을 넘은 파일 하나가 있어도 나머지를 되돌리고 `notRestored: [{ path, reason: "too-large" }]`, 충돌이면 부분 복원도 하지 않고 `UNDO_CONFLICT`.
- `desktop/test/component/undo-not-restored.test.tsx` (2) — G-5(b): "되돌리지 못한 파일 N개: 경로 (이유)" 표시, 모두 되돌리면 덧붙이지 않음.
- `desktop/test/unit/run-file-diff-side.test.ts` (+1) — G-5(b): 담겨 있지만 텍스트가 아닌 블롭은 `non-text`, 사라진 블롭은 여전히 `uncaptured`.
- `desktop/test/unit/plan-execute-budget-extension.test.ts` (+1, 1 갱신) — D-BUG-005: `planPhaseCommandsOf(phases, recovery)` 가 엔진 표를 그대로 쓴다; "진척 없는 상한" 카드는 이제 `resumeCommand` 를 싣고 `approveCommand` 는 없다(예전 단언 "resumeCommand 없음" 을 바꾼 이유 — 결함 수정 자체).
- review19 후속: `test/qa1022-steering-boundary.test.ts` (2, M-2 — 엔진의 steering 상태 사건은 `updateKey` 없이 `boundary` 필드, CLI TTY 줄이 이어 붙지 않음) · `desktop/test/unit/qa1022-steering-applied.test.ts` (1, M-2 — `boundary` 사건 하나만 `run.queue.updated(applied)`, 상태 줄로는 안 보냄) · `qa1022-undo-partial` +1(M-1 — 상한 초과 파일만 바뀐 실행은 `UNDO_UNCAPTURED`) · `undo-not-restored` +2(M-1 막힘 결과를 성공으로 그리지 않음 · L-8 대화/파일 어긋남 문구) · `qa1022-plan-stop-guidance` G-2 표 +6(L-6 승인 표시 없는 review 멈춤 1 · M-3 `eventDrivenHost`) 과 failureAfterWork 시험의 L-1 문구 · `retryNeedsConfirmation` · `test/qa1022-webview-plan-recovery.test.ts` (3, L-10 id 모양 검사 · L-1 버튼 문구) · `qa1022-write-freshness-persist` +5(L-2 작업공간 포함 · 되살리기 전 잊기(전부 / 만든 것만) 자식 프로세스 시나리오 — 리뷰 변이 7종을 모두 죽인다, L-4 내용 해시만 저장, L-5 장부 상한) · `rewind-forgets-write-freshness` +1(L-3 되감기가 저장된 `writeFreshness` 를 지움).
- rv20(출시 판정 리뷰) 후속: `qa1022-write-freshness-persist` +3(rv20-1 workspaceRoot 없는 기록 저장 · rv20-2 쓰는 대화의 기억이 다른 대화 되살림에 밀리지 않음 · M7 되살리기 전 "전부 잊기" 우선) · `qa1022-plan-stop-guidance` +1(rv20-3 상한 문구가 지난 사이클의 원인을 쓰지 않음) · `qa1022-steering-boundary` +1(M8 · M10 스트림 전 주입 자리) · `qa1022-cli-config-precedence` +1(rv20-4 one-off 프로필 창은 env — 실제 창 8000) · 새 `test/qa1022-telegram-cli-path.test.ts` (2, rv20-5 Telegram · models 의 cliPath 배선, 소스 단언) · 새 `test/qa1022-cli-exit-code-host.test.ts` (1, M19 — 실제 CLI 프로세스 둘: 같은 계획 실패가 tty 1 / json + `--interactive-control` 0). 리뷰 변이 M1 · M4 · M7 · M8 · M9 · M10 · M19 · M22 모두 죽는다.
- `desktop/test/unit/r17-fixes.test.ts` "충돌하면 덮지 않고 멈춘다" — 소스 단언을 부분 복원 조건(`!plan.restorable && !partialPossible` · `plan.conflicts.length === 0`) · force=false 로 갱신; 행동은 `qa1022-undo-partial` 의 충돌 시험이 본다. `multi-edit-worker-untrusted-cwd` — 실행 검사가 `isCliWorkerAvailable(cliPath)` 를 쓰는지로 갱신.

## Plan 167 P0 — 예산 · 보호 · 계측 시험 (2026-10-23)

새 시험 28개 파일 · 308건(루트 node:test 272건 22파일, 데스크톱 vitest 36건 6파일)과 전제를 갱신한 기존 시험. 처음 구현분은 15개 파일 206건이었고, 독립 리뷰 수정 라운드(마지막 소절)가 13개 파일 · 102건을 더하며 `f02`(12 → 19)·`f04`(13 → 17)를 늘렸다. 아래 각 파일의 건수는 그 시점의 값이니 현재 건수는 이 줄의 합계와 마지막 소절을 본다. 이 절은 F-04 ~ F-12 시험을 먼저, 송신 전 게이트(F-01 · F-03) 시험을 "### 송신 전 게이트" 소절에 둔다. V 번호는 `Plan/167-uco-p0-budget-fail-closed-and-protection.md` §7 의 것이다. 건수와 통과는 2026-10-23 에 `node --test out/test/qa167-<이름>.test.js` (미리 빌드된 `out/`) 와 vitest(`test:unit` · `test:component` 설정)로 파일마다 돌려 확인했다 — 시험 이름을 되풀이하는 파일(`f05` · `f06` · `f08-f09`)은 소스의 `test(` 개수보다 실행 건수가 많다. "수정 전에 실패하는 것을 먼저 확인했다" 는 구현 작업자의 보고이며 이 문서 작성자가 재현하지는 않았다("회귀 고정" 으로 적힌 V 는 수정 전에도 통과한다).

### 루트 (node:test)

- `test/qa167-sse-parser.test.ts` (22) — F-10 · F-11 · V-43 일부. V-30 혼합 줄 끝(CRLF · LF · CR, CR 이 조각 끝에 걸림)과 두 provider 의 혼합 줄 끝 스트림, V-31 선두 BOM 1회, V-32 콜론 뒤 공백 하나만, V-33 콜론 없는 줄, V-34 EOF 의 data 있는 미완 이벤트는 전달(M-01 호환)하고 없으면 버림, V-34b data 없이 event/id/retry 만 있는 블록은 내지 않고 event 이름이 새지 않음, V-35 같은 스트림을 바이트 단위 무작위로 1,000회(시드 고정) 나눠도 결과 동일, F-10 한 이벤트 상한은 UTF-8 **바이트** 16 MiB(한글 6M 자는 문자 수로는 안 걸려도 막힘 · 경계 있는 1 MiB 이벤트 20개는 안 막힘 · 경계 없이 쌓이는 이벤트는 걸림), F-10 진단(연속 JSON 실패 오류에 순번 · 바이트 수 · 코드만, 원문 없음), V-36 뒤 조각의 다른 id/name 은 앞 값을 덮지 않고 알림 1회(값은 싣지 않음)·같은 값 반복과 빈 id 는 조용함·EOF 마지막 조각도 덮지 않음, V-37 병렬 tool_calls 교차 조각(회귀), V-43 인자 중간 취소(OpenAI 호환 · Anthropic) · SSE 줄 중간 취소 · 런타임 도구 실행 0 — 요약 중 취소 부분은 이 파일이 아니라 `qa167-f01-f03-runtime-gate` 의 V-43 이 본다.
- `test/qa167-f08-f09-raw-args-inline-think.test.ts` (29) — F-08 · F-09. V-24 원문(공백 · 키 순서 · `\u` 이스케이프)이 `input` 과 같은 뜻이면 재전송이 원문 바이트 그대로, provider 가 조각을 이어 붙인 원문을 tool call 에 담음, 런타임 왕복(다음 요청 본문과 세션에 원문), 세션 JSON 왕복 뒤에도 보내고 provider 본문에 `rawArguments` 칸이 따로 실리지 않음, 32KB 초과는 저장하지 않고 재직렬화, 토큰 추정이 원문을 이중으로 세지 않음, Anthropic 은 기록만 · V-25 repair 가 필요했던 인자와 별칭 정규화로 `input` 이 달라진 경우는 원문 없음(회귀) · V-26 호스트가 인자를 바꾸면 재직렬화 · V-27/28/29 `<think>abc</think>답` 분리 · 조각 경계에 걸친 태그 · 본문 중간 `<think>` 는 그대로(세 시험을 두 가지 입력 형태로 되풀이) · 앞 공백 뒤 선두 블록과 닫는 태그 뒤 빈 줄 · `<thinking>` 은 분리하지 않음 · 닫는 태그 없이 끝나면 보류분 전체가 reasoning · `<thi` 만 오고 끝나면 텍스트 · EOF flush 분기에도 적용 · 오류 salvage 두 가지(사고 도중 끊김 · 태그 앞부분) · `reasoning_content` 필드와 함께 오면 사고 한 번만 · provider 옵션으로 끄면 그대로 · 설정(매니페스트 → 레지스트리 enum · `Settings.load` 정규화 · CLI 파일 > 환경변수 > 기본 · `ProviderFactory` 가 `off` 를 provider 까지 전달).
- `test/qa167-f05-server-probe.test.ts` (20) — F-05 · F-06 일부. V-13 `/props` `n_ctx` → `server-reported`, V-14 `/health` `max_context` 와 프로필 선언 중 작은 값 · 선언이 없으면 서버 값(200,000 으로 깎지 않음), V-15 `meta.n_ctx_train` 은 창이 아니고 `max_model_len` 만, 서버 응답을 믿지 않음(문자열 · 소수 · 범위 밖), V-16 모든 경로 404/401 이면 unknown 이고 실패도 캐시, 응답 없는 서버에도 run 은 1.5초 안에 진행, V-16b 명시 설정 판정(공통 · 데스크톱 레이어 · VSIX `inspect` · CLI 플래그 / 환경변수 / `fileHas`), `contextWindow.serverProbe` 레지스트리(boolean · 기본 true · `workspaceMayOnlyDisable`)와 세 호스트의 읽기, 부모가 끄면 하위 CLI 작업자에 전달, V-17 원격(비루프백 · 비사설) origin 에 `input_tokens` · `tokenize` 0건과 요청이 설정된 origin 에만 가는지 · 로컬에서는 토큰 계수 능력을 찾고 캐시 파일에 키 · 주소 원문 없음, V-45(probe) 리다이렉트로 다른 origin 에 인증을 보내지 않음, V-19 `stream_options` 거절을 파일 캐시에 기억해 새 provider 는 처음부터 빼고 보냄, 배선(`createRuntimeEnvironment` 가 탐침을 주입하고 서버 창이 압축 판단에 닿음 — `serverProbe` 켬/끔 두 갈래), overflow(`context_overflow`)를 받으면 그 키의 서버 창 항목을 무효화(런타임 · 탐침 입구 각각).
- `test/qa167-f06-stream-options-json-body.test.ts` (18) — F-06 · §4.1. V-18 `stream_options.include_usage` 송신과 마지막 청크 `choices:[]`+usage 를 오류 없이 처리 · usage 청크 없이 끝난 스트림도 오류 아님, V-19 400 거절이면 그 필드만 빼고 1회 재전송하고 같은 provider 는 다시 묻지 않음 · `stream_options` 강등은 `tool_choice` · thinking 강등보다 먼저이고 총 재전송 3회 이하 · 본문에 그 이름이 없는 400 은 강등하지 않음, V-41 SSE 와 `application/json` 단일 본문의 content · tool 인자 · usage · think 분리가 같음 · 사고 필드와 선두 think 가 함께 와도 한 번만 · 잘린 JSON / `choices` 없는 JSON 은 오류(`message-stop` 0) · 본문이 SSE 인 JSON 머리글은 SSE 로 읽음, V-42 빈 content + tool_calls · `tool_choice` auto/required/지정/도구 없음 · system 여럿 병합 · 비어 있는 이미지는 `image_url` 을 만들지 않음(SSE · 단일 JSON 두 모드로 되풀이)과 알 수 없는 content part 는 글로 바꾸지 않고 개수만 알림(JSON). V-42 의 "이미지 포함 최종 본문 예산" 단언은 이 파일이 아니라 `qa167-f01-f03-runtime-gate` 에 있다(아래 "송신 전 게이트").
- `test/qa167-f04-token-calibration.test.ts` (13) — F-04. V-10 첫 표본 그대로 · 둘째부터 EMA(α=0.3) · `r` [0.15, 6], `prompt_tokens ≤ 0` · 추정 0 은 표본이 아님, 상 · 하한 폭(n=3 ±15% · n 1~2 → 0.6 · 1.4 · 보정 없음 → 하한식 · est×1.3), 하한식의 영어 145,000자 = 14,500, V-48 보정 계수 6 을 학습시켜도 하한 ≤ 하한식×3, V-49 초과 오류 본문 파싱(llama.cpp 필드 · 문구, OpenAI 형식, 출력 예약이 섞인 맨 `requested` 는 읽지 않음) · `providerErrorMessage` 가 `n_prompt_tokens` · `n_ctx` 만 싣고 본문은 싣지 않음 · 런타임이 400 `exceed_context_size_error` 에서 정확 표본을 기록하고 서버 창을 `server-reported` 로 두며 캐시를 무효화하지 않음, V-11 보정 기록 뒤 `ContextWindowRegistry.observe()` 로도 두 파일이 모두 보존되고 `lookup()` 불변, 저장(키는 모델 · 도구 스키마마다 다름 · 손상된 파일은 무시 · TTL / LRU 64), V-10b 둘째 반복의 표본 `est` 에 직전 `lastInputTokens` 가 섞이지 않음, V-10 취소된 응답 · `prompt_tokens` 0 · 압축 요약 호출의 usage 는 표본 0.
- `test/qa167-f02-compaction-threshold.test.ts` (12) — F-02. V-03 §2.1 표(32K / 64K / 128K)의 `trigger ≤ totalInputCeiling − headroom` · 선언이 없으면(200,000) 역전이 아니었고 trigger 도 128,000 그대로, 이력 현상(16K 창에서 목표 8,192 → 5,138), V-52 W=32K 에서 사용량이 trigger 이상이어도 예상 회수량 3,000(< `max(5,000, 327)`)이면 압축하지 않음 · 회수량이 충분하면(11,579) 압축 · 보정 전에는 하한식으로 재서 같은 대화도 보류 · 직전 압축 이후 성장이 간격 하한 미만이면 연속 압축 안 함 · 강제 압축은 두 조건과 무관 · 꼬리 12개 중 도구 결과 ≥ 0.55 이고 입력 상한 아래면 보류(강제는 보류 안 함), `cheapThreshold`(수정 전 거름값 아래에서도 preCompact 훅이 돎), 압축마다 `compaction-metrics` 를 실행 로그(provider trace)에 남김, V-02(회귀 고정) 창이 unknown 이면 `max_tokens` 가 `generation.maxOutputTokens` 그대로.
- `test/qa167-f07-latest-instruction-protection.test.ts` (15) — F-07. V-20 긴 자율 루프 중 끼어든 사용자 지시가 cold 로 밀려도 압축 뒤 작업 뷰에 원문 그대로, V-21 꼬리의 user 가 합성 턴뿐이면 앵커가 들어감, V-22 꼬리는 토큰 예산과 별도로 최근 4개 이상이고 tool 쌍 경계 유지 · **경계: 최근 N 하한은 마지막 실제 사용자 턴보다 앞으로 넓히지 않음**(계획과 다르게 한 곳 — 지난 요청의 큰 메시지는 접힘), V-23 첫 요청이 곧 마지막 요청이면 앵커 하나이고 4,000자에서 자르지 않음, V-44 8,000자 넘는 최신 지시의 중간 금지 조건이 압축 뒤에도 원문 그대로 · 보호분만으로 창을 넘으면 지시를 자르지 않고 `blocked`, V-50 꼬리의 마지막 user 가 계획 단계 프롬프트면 그 앞의 실제 사용자 턴이 마지막 앵커, 재압축 때 이전 앵커의 원문을 다시 써 머리말이 쌓이지 않음, swept: VS Code · CLI 의 대화 다시 열기가 앵커를 말풍선으로 그리지 않음(`displayMessages`), `isRealUserTurn` 정본 판정(steering 은 참), `isCompactionAnchor` 두 앵커와 `AutoCompact` 재내보내기, 첫 요청이 꼬리에 있으면 앵커 없음(**계획과 다르게 한 곳** — 첫 앵커 조건), 실제 사용자 턴이 하나도 없는 세션은 예전 동작, 훅 문맥은 첫 · 마지막 앵커로 승격되지 않음.
- `test/qa167-f12-gauge-window.test.ts` (9) — F-12. V-38 `contextWindow` 이벤트의 분모와 출처 — 프로필 선언(`profile-declared` · known) · 모델별 선언(`profile-model-declared`) · 서버가 알린 값(`server-reported`) · 아무도 말하지 않음(설정 상한 + `unknown`) · `/compact` 가 내는 이벤트도 같은 창과 출처, 실행 전 대체 분모(VSIX init · VS2022 `ui-init`: 엔진 규칙대로 프로필의 창, 없으면 설정 상한), 웹뷰 세 시험(이벤트 창이 분모가 되고 뒤따르는 usage 가 되돌리지 않음 · 같은 프로필의 `settingsChanged` 는 덮지 않고 프로필이 바뀌면 새 대체값 · 창을 모르면 툴팁이 그 사실을, 알면 출처를 ko/en 으로).

### 데스크톱 (vitest)

- `desktop/test/unit/qa167-f07-anchor-transcript.test.ts` (6) — V-51. 앵커를 가진 세션을 다시 열어도 말풍선 중복 0 · `lastHumanTurnIndex` 가 앵커를 가리키지 않음 · 조종 메시지는 사람 턴 · 기억 옮기기는 앵커를 머리말 없이 사용자 요청 한 건으로 싣고 앵커만 있는 세션도 소스가 있음 · 첫 · 마지막 앵커의 원문이 같으면 한 번만 · 앵커가 아닌 합성 턴은 계속 빠짐.
- `desktop/test/unit/qa167-f12-run-context.test.ts` (7) — V-39. 에이전트가 `contextWindow` 를 `run.context` 로 전달, 리듀서(런마다 마지막 값 · 런이 끝나도 지우지 않음 / 가장 나중 런의 값 · 목록 밖 런은 안 봄 / 창이 없거나 0 이하는 안 담음 / 작업공간이 바뀌면 비움), 컴포저 셋이 같은 대화 값을 분모로 넘김, 창을 모를 때의 안내와 출처 라벨이 ko/en 양쪽에 있음.
- `desktop/test/component/qa167-f12-composer-run-context.test.tsx` (4) — V-39(component). 같은 대화의 최신 `run.context` 가 프로필 값보다 우선 · 이벤트가 없으면 프로필 값 · 창을 모르면 알림과 안내 줄 · 알면 안내 없음.
- `desktop/test/unit/qa167-f13-session-path-separation.test.ts` (3) — F-13. 홈에 대화가 있을 때 CLI/VSIX 는 홈, 데스크톱은 작업공간의 `desktop-sessions` · 홈에 없고 작업공간 물러남 파일만 있어도 여전히 갈림 · 같은 파일이 되는 유일한 길은 명시 경로(`--session` · `sessions.path`)이고 그때 두 쪽 lease 파일은 같음. V-40 은 이 결론에 따라 데스크톱 lease 배선이 없어 해당 없음.

### 전제를 갱신한 기존 시험

- `test/base-gates.test.ts` — (독립 리뷰 H-1 로 정정) 처음에는 F-02 시작 조건이 회수량을 하한식으로 재서 "큰 세션은 선제 압축된다" · "`compactAtTokens` 가 비율보다 먼저 트리거한다" 의 전제를 보정된 상태로 바꿨으나, 보정 전 `point` 를 추정 단위로 고친 뒤 **원래 시험을 무보정 기본 상태로 되돌렸고** 보정된 상태(`calibration: { ratio: 1, samples: 3 }`, r=1 이면 같은 판정)는 별도 시험으로 뒀다. idle 2차 복구 시험은 실행 시작 선제 압축이 먼저 세션을 줄이지 않도록 `autoCompact: false` 로 선제 압축만 끈다(idle 복구는 강제 압축이라 무관).
- `test/write-freshness-soft-block.test.ts` — 통합 사슬 시험이 무보정 기본(원래 시험)과 보정된 상태(r=1, 보정 스토어 스텁 주입) 둘로 돈다. `desktop/test/unit/rewind-after-compaction-real.test.ts` 는 처음에 메시지 길이를 ×120 → ×240 으로 키웠으나 H-1 정정으로 **원래 시험으로 되돌렸다**(이 묶음의 diff 에서 빠졌다). 시험이 고정하는 것(압축 뒤 신선도 · 되감기)은 그대로다.
- `test/execution-log-query.test.ts` — 런타임 소스의 `category: "provider"` 가 2곳에서 4곳(시도 시작 · 끝 + `compaction-metrics` + 송신 전 게이트의 `pre-send-gate`)이 되었고, 두 계측이 숫자만 싣는다는 단언을 더했다.
- `test/plan-phase-round-counters.test.ts` — 스텁 서버가 `/chat/completions` 로 **끝나는** 요청만 대본을 소비한다(실행 시작의 서버 계측이 보내는 `chat/completions/input_tokens` 는 대화가 아니다).
- `test/schema.test.ts` · `test/qa1022-cli-config-precedence.test.ts` · `test/r14-fixes.test.ts` — 새 설정 키 반영(`generation.splitInlineThink: "auto"`, `contextWindow.serverProbe` · `maxTokensExplicit`, 레지스트리 키 279 → 281).
- `desktop/test/unit/resume-hides-synthetic-turns.test.ts` · `session-rewind.test.ts`(+1: 마지막 앵커만 맞아도 자르지 않음, V-51) · `session-memory-transfer.test.ts`(+1: 앵커만 있는 원본도 옮길 수 있음) — 판정 이름이 `isRealUserTurn` 으로 바뀐 것과 앵커 규칙을 반영했다.

### 이 묶음에서 시험하지 않은 V

V-12(수동 · 조건부 — 서버 토큰 계수 능력으로 측정, 미실시), V-40(F-13 결론으로 해당 없음). 앞서 이 목록에 있던 V-01 · V-01b · V-05 ~ V-09 · V-46 · V-47 · V-45(항목 단위 축소) · V-42(이미지 예산) · V-43(요약 중 취소) · `output-cap` 상태 키는 아래 "송신 전 게이트" 소절에서 시험한다. 데스크톱 `ipc-wiring` · `ipc-reachability` 계약 시험은 이 작업에서 수정하지 않았고 통과 여부를 따로 돌려 확인하지 않았다.

### 송신 전 게이트 (Plan 167 F-01 · F-03, 2026-10-23)

- `test/qa167-f01-f03-pre-send-gate.test.ts` (19) — 순수 판정 · 종료 경로 · 설정 · doctor · CLI. V-01 W=32,768 · 보정 n=3 r=1.0 · 추정 20,000 → 상한 23,000 → `max_tokens = min(32,768, 32,768 − 23,000 − 3,276) = 6,492`, V-01b · V-10c 보정 전 같은 입력은 하한 기준 + 바닥값 우선(≥ 8,192), 규칙 1(V-02) 창 unknown 은 종전 `max_tokens`(0 이면 생략), 규칙 4 → 5 순서(선택적 주입 축소가 압축보다 먼저), V-46 서버 계수 30,000 → 막지 않고 `max_tokens = 2,768`, V-05 · 규칙 6 하한 + 1,024 > 물리 창이면 block(보정 표본 0 · 서버 계수 없음이면 `estimate-only`), V-47 `warn` 모드는 경고 표시로 송신(`max_tokens` 1,024), V-06 정책 용량 초과 · 물리 창 이내는 `min(상한, max(1,024, W − upper))` 이며 W=200K 에서도 사용자 상한을 넘지 않음, 판정은 순수 · 결정적, 종료 경로(`FailureKind` 가 차단 문장을 숫자 413 · 창 문구에 걸리지 않고 `context_budget_exceeded` · 재시도 불가로 분류 / `describeRunStop` ko/en 의 코드 · 숫자 · 다음 행동 · `retryable=false` / 런타임 오류 문장의 한국어 규칙 / `PlanOrchestrator` 가 `context_overflow` 와 같은 retry-later 일시정지 / 웹뷰 · 런타임 i18n · 데스크톱 `strings.ts` ko/en 에 같은 갈래), 설정 `contextWindow.preSendGate`(레지스트리 enum · 기본 `enforce` · 가드 없음 / 세 호스트 읽기 — VSIX · 데스크톱 `Settings.load` 와 CLI 파일 > 환경변수 > 기본 / 부모가 `warn` 이면 하위 CLI 작업자도 `warn`, 기본이면 작업자 env 는 종전과 같음), doctor 줄(모드와 "표본 n<3 · 서버 계수 없음 → 송신 전 차단 보장 없음"), V-08 실제 CLI 프로세스 + 임시 포트 스텁 서버로 차단 → 종료 코드 1 · provider 생성 요청 0 · `[why]`/`[hint]` 에 창 · 크기 · 다음 행동.
- `test/qa167-f01-f03-runtime-gate.test.ts` (18) — `ConversationRuntime` 배선. V-01(런타임) 보정 n=3 · 추정 약 20,000 → `max_tokens = W − ⌊0.1W⌋ − ⌈est×1.15⌉` 이고 `output-cap` 상태 줄이 나감, V-01b · V-10c(런타임) 보정 전 한국어 장문은 하한 기준 + 바닥값(≥ 8,192, 32,768 미만), V-05 · V-44 하한으로도 창(8,192)을 넘으면 강제 압축 시도 뒤 provider 호출 0 · `context_budget_exceeded`(throw 아님), V-05b preflight 뒤에 붙는 실제 도구 스키마로 넘치는 경우, V-05c · V-45 넘칠 때 retrieval 항목만 빼고 다시 판정해 압축 없이 송신(memory · other 항목과 마지막 사용자 원문은 유지)하고, retrieval 을 빼도 넘치면 다음은 memory(other · protected 는 안 뺌), 문자열을 돌려주는 훅은 `other` 라 블록 바이트와 thinking 지시가 종전 그대로, V-07 첫 판정 `compact` → `do` 진입 전 강제 압축 1회 → 다시 판정 → 송신, V-09 게이트의 강제 압축(semantic 요약 300ms)은 정지 감시 타이머 시작 전이라 "backend silent" 경고 0 · overflow 재시도는 게이트를 다시 타지 않고 압축으로 바뀐 본문으로 `max_tokens` 만 다시 계산, V-42 보낼 이미지(마지막 그림 메시지의 장수 × 1,600)가 최종 본문 예산에 들어가고 보내지 않으면 들어가지 않음, V-43 게이트 압축의 요약 호출 중 취소 → 불완전 압축 커밋 0 · 본 요청 0 · 정상 완료 기록 0 · 종료 뒤 활동 0, V-46 서버 계수 30,000(W=32,768) → 막지 않고 `max_tokens = 2,768`, V-47 `warn` 모드 · 서버 계수 32,000 → 경고 1줄 후 `max_tokens` 1,024 로 송신 / `enforce` 면 provider 호출 0 이고 같은 대화의 다음 요청은 새로 판정(쿨다운 0), §2.1 표 W=32,768 · 65,536 · 131,072 의 역전 구간 프롬프트(보정 n=3)는 창을 넘는 `max_tokens` 로 나가지 않고 하한으로도 넘치면 provider 호출 없이 차단(구현 작업자 보고의 수정 전 증거: W=32,768 에 프롬프트 24,702 가 `max_tokens` 32,768, W=65,536 에 49,196 이 32,768).
- 구현 작업자 보고: `qa167-f01-f03-runtime-gate` 는 수정 전 18건 중 17건 실패 · 1건 통과였고, 이 문서 작성자는 수정 후 두 파일 37건(19 + 18)이 통과하는 것을 `out/test` 로 확인했다.
- 갱신한 기존 시험(뜻은 그대로): `think-mode-provider-notice`(훅 주입이 항목이 되어 thinking 마커를 항목의 `text` 에서 읽는다는 소스 단언), `anthropic-output-cap` · `phase1-answer-preservation`(Anthropic 답 몫 상수가 공용 `MIN_ANSWER_TOKENS` 를 쓰는지와 그 값 1024), `r14-fixes`(레지스트리 키 281 → 282), `schema.test`(`contextWindow` 에 `preSendGate: "enforce"`), `execution-log-query`(위).
- 아직 시험하지 않은 것: 응답 한도가 줄어 `finish_reason: length` 가 늘 때의 이어 쓰기(기존 incomplete 처리에 맡김), overflow 에서 새로 학습한 창이 같은 run 게이트에 반영되지 않는 것(다음 run 부터), 압축 요약 · `summarizeForBrain` · `OpenKbCompiler` · 데스크톱 `summarizeForMemory` 같은 별도 짧은 호출에 게이트가 없다는 사실(그 입력이 커질 가능성은 미확인).

### 사고 내용 재전송 학습 (Plan 167 F-15, 2026-10-23)

- `test/qa167-f15-reasoning-echo.test.ts` (11) — V-53 a~g. 로컬 스텁 HTTP 서버(임시 포트)와 임시 작업공간만 쓴다(실제 모델 서버와 사용자 홈의 `.connect-code` 에 닿지 않음). (a) strict 서버: 도구 호출 턴 → 400(`reasoning_content` 언급) → run 지역 사고를 실어 1회 재전송 성공 → 같은 provider 의 다음 요청은 처음부터 사고를 싣고, 학습은 영속 캐시에 남아 새 provider(다음 CLI 턴)도 처음부터 싣되 다른 모델은 물려받지 않음(요청 모델 단위), (b) 사고를 실은 재전송도 400 이면 학습하지 않고 원래 오류로 끝남, (c) 일반 서버는 사고를 넘겨도 요청 본문이 넘기지 않은 것과 바이트 동일하고 `reasoning_content` 가 없음(회귀 고정) · `reasoning_content` 를 말하지 않는 400 이나 실을 사고가 없는 400 은 재전송하지 않음 · `MessageAdapter` 는 조회 없이는 종전 출력이고 조회가 있어도 도구 호출 턴에만 키를 넣음, (d) `stream_options` 강등 뒤 사고 재전송은 합쳐 재전송 2회로 성공하고 학습하며 어떤 400 이 와도 한 요청의 재전송 합계는 3 이하, (e) 런타임 왕복 — 다음 요청이 400 이면 사고를 실어 재전송해 이어지고 사고는 세션(messages · summaries) · 토큰 추정 · 압축 입력에 0, (f) 능력 기억은 성공 TTL(10분) 안에서만 — 지나면 다시 판단, (g) 캐시 파일에는 능력 시각만 — 400 본문 원문 · 사고 원문 · 주소 · 키 0. 구현 작업자 보고: 수정 전 8건 실패 · 3건 통과(로그는 세션 scratchpad). 이 문서 작성자는 수정 후 11/11 통과를 `out/test` 로 확인했다. 실제 DeepSeek · GLM · QwQ 서버로는 시험하지 않았다. (e) 는 `session.events` 를 보지 않는다 — `source-revision.md` 의 "고치지 않은 발견".

### 독립 리뷰 수정 라운드 (Plan 167, 2026-10-23)

독립 리뷰(코드 · 보안 · 검증) 뒤 세 작업자가 고친 결함의 시험이다. 건수는 `node --test out/test/<이름>.test.js`(미리 빌드된 `out/`)와 vitest 로 파일마다 돌려 확인했다. 수정 전 실패 건수는 구현 작업자의 로그(세션 scratchpad)에만 있다.

- `test/qa167-f04-cache-trust.test.ts` (6) — 보안 M-1 · M-7. 학습 창 레지스트리: 만료가 지금 + TTL 보다 먼 기록과 미래 `updatedAt` 을 읽지 않음 · 256 KiB 초과 파일 / 일반 파일이 아닌 경로는 빈 것으로 읽고 던지지 않음 · 레코드 최대 64개. 캐시 출처 창이 2,048 미만이면 쓰지 않아 창 unknown. 보정 계수: 먼 미래 만료 · 미래 `updatedAt` · 표본 수 상한 초과 · 큰 파일 · 디렉터리를 읽지 않음, 가장 최근 64개만. 차단 문구가 창의 출처를 싣고 ko/en 안내가 캐시 파일을 가리킴.
- `test/qa167-f01-f03-review-fixes.test.ts` (12) — H-2(런타임): "그 밖" 계열에서 배운 r=1.2(n=3)는 한글 27,000자를 막지 않고 근거는 `estimate-only`, 반대로 CJK 계열 r=0.3 은 ASCII 요청의 상한을 줄이지 않음 · M-1: 보정 전 바닥값이 W=8,192 에서 2,048 이고 서버가 출력 예약을 지목한 거절(입력 1,500 · 창 8,192)은 압축 없이 `max_tokens = 8,192 − 1,500` 으로 한 번 재전송 · M-6: 사고 재전송을 요구한 뒤 요청의 표본 `est` 에 실릴 사고가 들어가 r 이 부풀지 않음 · M-8: 진척 없던 게이트 압축 크기에서는 다음 반복에 요약 모델을 다시 부르지 않음 · M-9: prefill 끊김 휴리스틱(×0.6)은 게이트 · 게이지 창이 아님 · L-3: run 중 overflow 로 더 작은 창(16,384)을 배우면 게이지 · 재시도 `max_tokens` 가 그 창을 씀 · L-7: `output-cap` 은 값이 뜻 있게 바뀔 때만 · L-1: 병렬 도구 호출의 모든 id 에 같은 사고 매핑 · 보안 M-7(런타임): 작업공간 캐시에 심은 학습 창 300 은 게이트가 쓰지 않음(차단 0, 창 unknown) · 차단 문구(치명 오류 사건)에 창의 출처.
- `test/qa167-f05-review-fixes.test.ts` (17) — M-2: 원격 경로형 baseUrl 의 탐침은 `{base}/models` 로만 가고 origin 루트로 `Authorization` 을 보내지 않으며, origin 이 곧 서버인 baseUrl(경로 없음 · `/` · `/v1`)과 로컬 · 사설 경로형은 루트 탐침을 유지 · L-3: `isLocalProviderEndpoint` 는 IP 만 대역으로, 이름은 `localhost` 만 로컬이고 사설 IP 처럼 시작하는 공인 호스트 이름에는 토큰 계수 탐침을 안 보냄 · L-4: 자리표시 키는 `no-key`, 실제 키는 해시 앞 8자 · M-1/M-7: 먼 미래까지 사는 탐침 결과 · 거절 기억 · 사고 재전송 능력 버림, 미래 `updatedAt` 레코드 버림, 2,048 미만 창(서버 보고 포함)은 모름 · L-2: 256 KiB 초과 파일 · 디렉터리 · 64개 초과 레코드 처리와 파일 지문 메모(같은 프로세스에서 바뀌지 않으면 다시 읽지 않고 쓰기 뒤에는 새 값) · M-15: 탐침 결과 · 무효화 · 초과 창 기록이 실행 모델 키 · L-6: `countInputTokens` 의 10,000,000 상한과 호출자 범위(`serverCountSanityRange` = [하한식 × 0.5, 추정 × 20]) · L-11: 계수 요청 2초 상한이 머리글 + 본문 합계 · L-5: `providerErrorMessage` 끝 태그는 서버 JSON 의 숫자 필드에서만 오고 서버 글 · Retry-After 로 위조할 수 없음.
- `test/qa167-f06-review-fixes.test.ts` (11) — 보안 M-3: 약 16 MiB 단일 JSON 본문을 4 KiB 조각으로 받아도 짧은 시간 안에 끝남(복잡도 회귀 방지, 수정 전 약 8초), 앞 공백 조각 뒤 `{` / SSE 본문 판정 유지 · 리뷰 M-3: `arguments` 가 객체면 받고(`rawArguments` 없음) 객체도 문자열도 아니면 `tool-call-error`(값 없는 문구) · L-11: 단일 JSON 의 `index` 가 겹쳐도 배열 위치로 나눔 · M-4: 모르는 필드를 422 로 막는 서버도 `stream_options` 만 빼고 1회 재전송 · M-5: 요청을 되풀이해 보여 주는 다른 원인의 400 은 거절 낱말이 없으면 강등도 안 하고, 재전송이 같은 400 이면 배우지 않음(뒤의 thinking 강등이 성공해도) · L-11: 영속 기억 쓰기를 스트림 경로에서 기다리지 않음 · L-2: 강등 알림은 재전송 응답의 첫 사건과 함께 나오고(그 전에 사건 0) 재전송이 실패하면 오류 전에 내놓음.
- `test/qa167-f08-f09-review-fixes.test.ts` (10) — L-1: `rawArgumentsMatch` 가 깊은 중첩에서 던지지 않고 `false`, `MessageAdapter` 도 재직렬화로 보내며 provider 스트림이 죽지 않고 도구 호출을 냄(원문 없음), 직렬화조차 안 되는 깊이는 도구 호출 오류로 알림 · L-8: inline `<think>` 와 `reasoning_content` 필드 중 먼저 온 쪽 하나만 사고로 냄 · L-10: 닫는 태그 뒤 빈 줄은 지우되 답 첫 줄 들여쓰기는 남기고(조각 경계 포함), 태그와 같은 줄의 공백은 답에 넣지 않으며 공백만 오고 끝나면 빈 답.
- `test/qa167-probe-test-isolation.test.ts` (2) — 시험 격리 재발 방지. `steering-cli` 하네스를 `fetch` 기록 · 차단 preload 로 실제 실행해 서버 계측 요청 0건 · 작업 폴더에 캐시 파일 없음을 단언하고, 하네스를 띄우는 모든 스크립트 · 시험이 임시 작업 폴더 · 임시 홈 · 계측 끔으로 도는지 정적 가드로 지킨다.
- `test/qa167-m2-goal-prompt-not-human.test.ts` (4) — M-2. `/goal` 회차 프롬프트(새 머리말 · 옛 모양)는 사람 턴이 아니고 사람이 친 "Goal: …" 은 사람 턴 · 회차 프롬프트 첫 줄은 머리말이고 모델이 보는 줄은 그대로 · 3회차에 끼어든 사용자 지시가 cold 로 밀려도 마지막 앵커로 보존 · 실제 압축 뒤에도 원문 그대로.
- `test/qa167-m10-compact-entry-window.test.ts` (4) — M-10. `/compact` 가 서버가 알린 창(결과 문구와 게이지 이벤트 모두) · 넘침에서 학습한 창을 쓰고, 서버 계측을 끈 설정이면 캐시가 있어도 쓰지 않음, 계획 단계 경계 압축도 서버가 알린 창으로 압축.
- `test/qa167-m14-protect-last-messages-setting.test.ts` (5) — M-14. 매니페스트 · nls ko/en · 레지스트리에 키(정수 0~16, 기본 4, 가드 없음), VS Code 로더(값 · 범위 밖 · 소수 · 없음), CLI(파일 > 환경변수 > 기본, 환경변수는 0~16 정수만), 하위 CLI 작업자 env 전달(기본이면 싣지 않음), 압축기 요청 `compactionSettings` 에 도착.
- `test/qa167-l12-vsix-display-title.test.ts` (2) — L-12. VSIX 복원은 사람의 글과 모델의 답만 그리고 엔진이 지은 user 턴은 안 그림 · 대화 목록 제목이 압축 앵커면 머리말을 벗긴 원문, 엔진이 지은 턴은 건너뜀.
- `test/qa167-l13-vsix-gauge-tooltip.test.ts` (2) — L-13. 창을 모를 때 anthropic 프로필에는 계측 이야기를 하지 않고 openai-compat 에는 조건을 붙여 말함(ko/en), 알려진 다섯 출처만 라벨이 되고 모르는 출처 값은 툴팁으로 새지 않음.
- 갱신: `test/qa167-f02-compaction-threshold.test.ts`(19)·`test/qa167-f04-token-calibration.test.ts`(17) — H-1(보정 전 `point` = 추정 단위, 회수 하한 `min(max(5000,⌊0.01W⌋),⌊0.1W⌋)`, 도구 결과 우세의 토큰 비율, preCompact 지연 실행, 32K · 무보정 · ASCII 대화가 실행 시작 선제 압축되는 경계) · H-2(오학습 상한 ×1.4, 계열별 키, 구현 작업자 보고의 재현 수치: 한글 27,000자 하한 32,400 → 15,120 · 영문 31,981 → 15,050) · L-6(파서 순서와 `completionTokens`) 단언. `test/qa167-f01-f03-runtime-gate.test.ts`(18)는 V-05b · V-09 · §2.1 표의 크기를 새 보정 전 규칙에 맞게 조정. `test/qa167-f15-reasoning-echo.test.ts`(11) V-53(d)의 호출 수 단언을 4 → 5 · 6 으로 바꿨다(구현 작업자 보고이며 바뀐 이유는 이 문서 작성자가 코드로 확인하지 못했다). `test/provider-request-coordinator.test.ts` — `isLocalProviderEndpoint` 표: 로컬에 `http://[::1]:8000/v1` · `http://127.0.0.2:8000` 이 들어가고 `https://foo.localhost` · `http://10.evil.example.com` 이 원격으로 옮겨 감. `test/extensions.test.ts` — Firecrawl 시험이 가짜 키로 실제 `api.firecrawl.dev` 에 POST 하던 것을 401 을 돌려주는 가짜 `fetch` 로 바꾸고 시험 끝에 되돌림. `test/support/steering-cli.ts` — 입구에서 `CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE=false` 를 강제.
- 데스크톱 `desktop/test/unit/qa167-review-desktop-run-context.test.ts` (10) — `run.context` 의 `profileId` · `model` 은 실행의 활성 프로필 값, `serverProbeOff` 는 계측을 끈 openai-compat 실행만, `runContextForProvider`(같으면 그대로 · 프로필이나 모델이 다르면 버림 · 옛 사건과 프로필을 모르는 화면은 종전대로), 리듀서가 식별 필드와 계측 상태를 담음, `AgentConversationContext` 가 컴포저 셋에 같은 판정을 거친 값을 넘김, 실행 50개 상한(가장 오래된 것부터 버림, 같은 실행 갱신은 자리를 늘리지 않음), 새 머리말 · 옛 모양 goal 프롬프트가 사람 턴 · 말풍선이 아님. `desktop/test/component/qa167-review-gauge-anchor.test.tsx` (6) — 입력이 비어도 최근 실행의 대화 추정으로 게이지를 보임 · 초안은 대화 추정에 더함 · 대화 추정이 없으면 종전대로 초안만(비면 게이지 없음) · 계측이 꺼진 실행이면 "프로필에 적거나 계측을 켜라" · 이미 켜져 있거나 대상이 아니면 계측 안내 없음 · 앵커 원문은 접힌 카드 안에 있고 사람의 말풍선은 없음. 기존 `qa167-f07-anchor-transcript`(V-51)의 기대값은 앵커 카드(`role: "anchor"`)에 맞게 바뀌었고 "user 말풍선 0" 단언은 유지된다.
- **시험 격리 누수 사건(최우선)**: `test/workflows.test.ts` → `scripts/cli-provider-smoke.mjs` → `test/support/steering-cli.ts` 가 `--base-url` 없이 기본 프로필(127.0.0.1:8000)로 서버 계측을 보내 저장소 루트 `.connect-code/server-capabilities.json` · `token-calibration.json` 에 **실제 서버의 응답**이 쌓였다(`scripts/cli-steering-integration.mjs` 도 같은 폴더에 썼다). 조치: 하네스가 계측을 강제로 끄고, 두 스크립트는 임시 작업 폴더 · HOME · USERPROFILE · 절대 경로 하네스 · 계측 끔으로 돈다(`scripts/cli-provider-smoke.mjs` · `scripts/cli-steering-integration.mjs`). 지운 것은 그 두 파일뿐(2026-10-23 생성분)이다. 재발 방지는 위 `qa167-probe-test-isolation`. 같은 결함 찾기에서 `test/extensions.test.ts` 의 Firecrawl 시험이 가짜 키로 실제 API 에 POST 하던 것도 고쳤다. 가드 아래 의심 시험 190개 파일(2,282 시험)에서 외부 접속 0건은 구현 작업자 보고다. **남은 격리 누수(Plan 167 이전부터)**: 시험이 저장소 루트 `.connect-code/agents.json` · `plan-graph-checkpoints.json` 을 갱신한다(`ParallelAgentCoordinator` · `PlanGraphCheckpointer` 의 cwd 기준 `localFallbackPath`) — 별도 격리 작업이다.

## 예산 토큰 0 = 무제한 (2026-10-23)

- `test/qa-token-budget-unlimited.test.ts` (23) — `goal.tokenBudget` · `plan.planTokenBudget` 의 0 = 무제한. (a) `Settings.load`: 0 은 0, 1~9,999 는 10000 · 상한 초과는 상한 · 정상 값은 그대로, 음수 · NaN · 숫자 아님 · 없음은 기본값, 소수는 BUG-008 규칙(0 과 1 사이 양수가 무제한이 되지 않음). (b) 레지스트리 `min` 0 과 `validateSettingWrite`(user · workspace 모두 0 허용, -1 은 `SETTINGS_VALUE_OUT_OF_RANGE`), VS Code 매니페스트 `minimum` 0 · en/ko 설명, 설정 파일(`FileSettingsSource` → `Settings.load`)이 0 을 거절하지 않음. (c) 계획 상속 네 조합 (P,G)=(0,0)·(0,50000)·(300000,0)·(300000,50000). (d) 명시적 재개 증액: 양수 설정은 종전대로, 예산 0 계획은 건드리지 않음, 설정이 0 이어도 예산 있는 옛 계획은 늘어남, 목표를 물려받으면 목표 잔여를 넘지 않음, 목표 예산 0 이면 목표가 증액을 묶지 않음. (e) `GoalRuntime` · `PlanOrchestrator`: 예산 0 이면 사용량이 아무리 커도 예산 소진으로 멈추지 않고 양수는 종전대로 `budget` 으로 멈춤. (f) `/goal status` 의 `tokens: N (unlimited)` 와 웹뷰 카드 `~5k/∞ tok`(`main.js` 를 실제로 실행). (g) 저장된 0(옛 스키마 기록 포함)을 다시 읽어도 0. 문서 작업자가 컴파일한 뒤 23건 모두 통과를 확인했다. 수정 전 23건 중 10건 실패는 구현 보고다.

## 시험 임시 포트 헬퍼 `listenSafePort` (2026-10-23)

- `test/support/listenSafePort.ts` — `listenSafePort(server)` 는 `127.0.0.1` 임시 포트에 서버를 띄우고 `{ server, port, url }` 을 돌려준다. fetch(undici)가 요청 전에 거부하는 "bad port"(`FETCH_BAD_PORTS`, `isFetchBadPort`)를 받으면 닫고 다시 받으며 최대 `MAX_LISTEN_ATTEMPTS`(20)회 뒤에는 오류를 던진다. 규칙: 임시 포트 스텁 HTTP 서버는 `server.listen(0, …)` 대신 이것을 쓴다. 원인: 이 PC 의 동적 포트 범위가 1024–15000 이라 `listen(0)` 이 6665–6669 · 10080 같은 bad port 를 받으면 서버는 멀쩡한데 `fetch` 가 `TypeError: fetch failed`(원인 bad port)로 거부해 같은 파일의 연속 서버가 함께 실패한다(`qa167-f06` 간헐 실패). 다른 환경에서도 무해하다.
- `test/qa-listen-safe-port.test.ts` (7) — 헬퍼 목록이 `node_modules/undici/lib/web/fetch/constants.js` 의 `badPorts` 와 같고, 이 Node 의 실제 fetch 가 거부하는 포트와 1024–15000 전수(+ 목록 전부)를 대조하는데(이 시험은 `undici` `Agent` 의 `connect` 를 항상 실패시키는 dispatcher 를 주입해 **실제 연결을 한 번도 시도하지 않는다** — 전수 범위에 모델 서버 `:8000` 같은 실제 서비스가 있을 수 있기 때문이다; bad port 는 dispatch 전에 거부되므로 판정은 같다. 프로세스별 소켓 `connect` 계수로 확인: 시험 자신의 임시 서버 1건, `:8000` 0건), 가짜 서버로 재시도 · 20회 초과 오류 · `listen` 오류 전달과 진짜 http 서버 왕복을 본다. 문서 작업자가 7건 통과를 확인했다(전수 대조 포함 약 4.7초).
- 헬퍼를 쓰는 시험 14개(파일을 열어 `listenSafePort` 사용을 확인): `qa167-f01-f03-pre-send-gate` · `qa167-f01-f03-runtime-gate` · `qa167-f05-review-fixes` · `qa167-f05-server-probe` · `qa167-f06-review-fixes` · `qa167-f06-stream-options-json-body` · `qa167-f15-reasoning-echo` · `qa1022-cli-exit-code-host` · `qa1022-plan-stop-guidance` · `qa56-plan-retry-live-provider` · `playwright-live` · `plan-phase-round-counters` · `plan-phase-iteration-reset` · `plan-phase-budget-extension`. 이 시험들의 건수는 바뀌지 않았다(구현 보고: import 한 줄과 포트 얻는 한 줄). 위 두 시험이 새로 생겨 루트 시험이 2개 파일 · 30건 늘었다(`qa-token-budget-unlimited` 23 + `qa-listen-safe-port` 7).

## 컨텍스트 저장소 (Plan 168, 2026-10-23)

모든 시험은 `mkdtemp` 임시 작업공간과 임시 저장 폴더만 쓴다. 모델 서버 · 사용자 홈의 `.connect-code` · 저장소 루트 `.connect-code/` 에 닿지 않는다(provider 는 프로세스 안의 기록용 가짜라 스텁 HTTP 서버도 띄우지 않는다). 프로세스 경계 시험(V-07 · V-10 · V-28)은 `fork` 한 자식만 쓰고, 자식이 끝난 뒤 지운다(Windows 의 늦은 핸들 해제 때문에 `rmSync` 에 `maxRetries`).

- `test/qa168-sqlite-driver.test.ts` (8) — V-01 이 런타임의 능력 검사(FTS5 · trigram · `isTransaction` · `backup` · `busy_timeout` 되읽기)와 `nodeTierOf` · V-02 로더가 던지면 `module-missing/node-too-old`, 켠 상태에서 run 은 성공하고 이유를 한 번 말함 · V-03 FTS5 · API 각각이 없을 때의 코드 · V-06 트랜잭션 도우미(커밋 · 롤백 · 중첩 거절 · async 콜백 거절) · V-33 `classifySqliteError` 는 `errcode` 만 봄(실제 UNIQUE · 중첩 BEGIN · busy, 메시지를 바꿔도 같음) · `withStoreRetry` 는 `STORE_BUSY` 만 3회까지, 대기는 작업 밖.
- `test/qa168-store-open.test.ts` (13) — V-04 스키마 v1 1회 적용 · 다시 열면 적용 없음 · `foreign_key_check` 0 · V-05 더 새 스키마는 DB 파일에 쓰지 않고 거절 · V-13f 기본 위치가 junction 으로 밖을 가리키면 `link-escape`(명시 위치는 허용) · 상대 경로 `contextStore.directory` 는 아무것도 만들지 않고 `directory-not-absolute` · V-17 다른 작업공간의 범위 토큰 거절, 공유 DB 에서 다른 프로젝트 id 는 not-found · V-18 작업공간 이동 → 새 프로젝트, 옛 행은 남고 보이지 않음 · V-19 디스크 가득 → 이 프로세스 동안 끄고 sync 는 던지지 않음 · V-26 프로젝트 식별(Windows 표기 일치 · POSIX 대소문자 구분 · blob 샤드 junction 바꿔치기 거절) · V-32 공유 디렉터리에서 두 작업공간이 같은 세션 id 로 교대 sync · V-35 머리 손상 → 보관 + 새 세대, 옛 세대 포인터는 `STORE_GENERATION_CHANGED` · 자동 격리는 프로세스당 1회 · V-36 네트워크 경로는 열기 전 거절, 문구에 경로 없음 · 작업공간 없음(홈 · 루트 · 호스트가 "폴더 없음").
- `test/qa168-blob-store.test.ts` (3) — V-09 100 MiB 스트리밍 put 의 힙 증가 · 해시 · V-10 rename 과 DB 행 사이에서 죽으면 고아만 남고 첫 정리는 dry-run · V-11 변조 blob 은 검증 실패 · `corrupt`, 없는 것은 `missing`.
- `test/qa168-ledger.test.ts` (21) — V-13 압축 직전 sync 가 cold 메시지를 모두 원장에 남기고 꼬리는 id 유지 · V-13b 실패한 sync 의 정직한 강등(busy · quota · disk-full · 배선 없음 → `ledgerComplete:false` · 문구 1회 · `ledger-gap`) · V-13c 민감 출력 placeholder · 비밀 값 마스킹 · 절대 경로 유지 · 모델 뷰 불변, `redactSecrets` 가 수정 전(fa3dd84) 구현의 출력과 바이트 동일(고정 말뭉치 18건의 기대값 `test/support/qa168-redaction-golden.json` — 수정 전 파일을 한 번 변환해 만들었다) · 값 형태는 절대 경로 유지 · V-13d 앵커의 `anchorOf` 와 원장 제외 · V-13e tool 인자 해시는 `stableStringify(input)` · V-14 run 종료 sync 와 멱등 · V-15 undo → `undo` 브랜치(버려진 꼬리 보존) · V-16 같은 id 다른 내용 → `edit` 브랜치 새 id · V-20 정규 인코딩 벡터(한글 · 이모지 · 제어 문자 · 키 순서 · 이미지 · rawArguments) · V-21 `MessageAdapter` 가 `id` · `hash` · `anchorOf` · `derivedFrom` 을 provider 로 보내지 않음 · V-22 세션 저장/로드와 필드를 모르는 옛 엔진 재저장 · V-27 같은 글의 반복은 다른 id, 같은 id 재전송은 멱등 · V-29 `SensitivePath` 의 쓰기 정책 판정 불변 + 대소문자 무시 저장 판정 · V-30 반복 중 압축 세 번 · 절단 사본의 `derivedFrom` · V-31 모르는 id 는 같은 id 로 `adopted` · V-08 버전 충돌 1회 재시도, 두 번이면 `version-conflict`(던지지 않음) · V-37 건너뛰기가 남지 않고 줄지 않는 지연 두 run 보고 · V-39 저장소 켬 · 게이트 없음에서 모델이 받는 도구 결과는 바이트 동일.
- `test/qa168-runtime-wiring.test.ts` (13) — 압축 없는 다반복 run 의 sync 이유는 `run-start` · `run-end` 뿐(리뷰 Medium 5) · V-13 `/compact` 와 계획 단계 경계의 기능 시험(sync 가 압축 전 · 커밋 뒤, cold 메시지가 `compacted-out`) · V-13 일곱 압축 진입점이 원장을 넘김(구조) · run 시작 압축 전에 sync 하고 id 가 세션으로 이어짐 · V-24 꺼져 있으면 아무것도 만들지 않고 세션 JSON 에 원장 필드 없음 · 저장소 상태 사건 없음(앵커 `anchorOf:"unknown"` 만 예외) · V-37 run 종료 진척 감시와 실행 로그 `context-store`/`ledger-sync` 한 줄 · V-08 run 종료의 버전 충돌은 `warn` 으로 한 번 · V-23 `/context-store` status · doctor · backup(꺼짐은 열지 않고 이유, 켜짐은 상대 경로만) · V-38 작업공간 설정은 켜기 · 위치 · 크기를 못 바꾸고 무시한 키 이름이 보임 · CLI `--context-store-disabled` 파싱 · 작업자 전달 · `--config` 의 `contextStore` 절 · VSIX 형 호스트의 `workspaceExplicit:false` · 훅 문맥 · 스킬 블록은 원장 제외, runtime system 블록은 한 번.
- **무거운 시험 — `test/heavy/`, `npm run test:heavy`(직렬 `--test-concurrency=1`, `verify:all` 포함, 기본 `npm test` 의 `out/test/*.test.js` 에는 들지 않는다).** 병렬 루트 시험에서 시간에 민감한 기존 시험(`r11-decisions` C · `smart-router` · `qa52-control-file-path-safety`)을 흔들어서 옮겼다(Plan 168 리뷰 A).
  - `test/heavy/qa168-concurrency.test.ts` (1) — V-07 두 프로세스가 한 저장소에 각 1,000회 sync: 손실 0 · 분기 0 · 마지막 sync 완료 · BEGIN 동기 대기 ≤ 150 ms · SQLite 호출 하나 ≤ 150 ms · 루프 틈 ≤ 1초(회귀 상한). 자식은 sync 사이에 `setImmediate` 로 양보한다 — 양보 없이 이어 부르면 마이크로태스크만 이어져 타이머가 몇 초씩 굶었다(리뷰 C 의 원인).
  - `test/heavy/qa168-measure.test.ts` (1) — V-12 append · 128 KiB 트랜잭션 · **메시지 1건 트랜잭션 FULL/NORMAL** · 짧은 view sync · 크기별 `quick_check`(기록, 느슨한 상한만).
  - `test/heavy/qa168-wal-growth.test.ts` (1) — V-34 10,000회 쓰기 뒤 WAL 크기와 checkpoint 결과.
- `test/qa168-backup.test.ts` (3) — V-28 쓰기 · GC 와 동시에 뜬 백업이 자기 일관적이고 빈 폴더로 복원됨 · 복사 중 죽은 백업은 완성본으로 공개되지 않음 · 쿼터 거절은 새 원본 저장만 멈추고 지우지 않음.
- `test/qa168-review-fixes.test.ts` (16) — Plan 168 독립 리뷰의 결함마다 재현 시험: R-1 다른 writer 가 잠금을 쥔 동안 실제 CLI(steering-cli 하네스, 임시 작업공간 · 임시 홈 · 계측 끔)의 run 이 끝나고 turn 이 세션에 남음 · R-2 tool 입력 별칭 4형태 · R-3 기본 위치 링크는 만들기 전에 거절, 표지 · DB · `-wal` · `blobs/.tmp` · `backups` 링크가 바깥을 건드리지 않음(파일 symlink 를 만들 수 없는 PC 에서는 폴더 경우만) · R-4 정리와 sync 경쟁 · R-6 민감 경로 쓰기 인자 · R-7 앱이 만들지 않은 DB · git 추적 DB(git 이 없으면 진단만) · 더 새 판 DB 를 quick_check 보다 먼저 거절 · R-8 `interrupted` 만 바뀐 답 · R-11 WAL 을 못 옮기는 격리 되돌림 · R-14 두 번째 열기의 쓰기 0 · R-15 진단 열기는 아무것도 만들지 않음 · R-17 죽은 백업 `.tmp-` 정리와 조각 해시 · R-18 macOS 대소문자 · V-27 고아 · 중복 tool id · 지원하지 않는 역할.
- 데스크톱 `desktop/test/unit/qa168-context-store-slash.test.ts` (3) — `/context-store` 는 데스크톱이 직접 실행하는 등록 명령 · 읽기 형태(`status` · `doctor` · `doctor --integrity`)를 실행 · 쓰기 형태(`backup` · `doctor --quarantine`)는 지원 형태를 말하며 거절하고 모델에게 넘기지 않음. `desktop/test/unit/qa168-main-externals-sqlite.test.ts` (3) — main 번들 외부 모듈 게이트가 `node:sqlite` 를 이름으로 허용 · Vite main 설정이 `node:sqlite` 를 명시 · 엔진은 어댑터 파일 하나에서만 지연 `require`. `desktop/test/component/qa168-diagnostics-context-store.test.tsx` (6) — 진단 창의 컨텍스트 저장소 행: 꺼짐 · 사용 중(원장 수치 · 지연 · OneDrive 경고) · 사용 불가(사유 · 세부 코드) · 신뢰하지 않은 폴더는 "확인하지 못함"(꺼짐 아님) · 작업공간 없으면 묻지 않음 · 형식이 틀린 답은 "확인하지 못함".
- VS2022 `vs2022/ConnectCode.Vs2022.Tests/Plan168Tests.cs` — V-25 Node 선택(켜짐 + PATH Node 에 `node:sqlite` 없음 → 번들, 꺼짐이면 PATH 우선 그대로이고 확인을 부르지 않음, 아무도 못 쓰면 처음 찾은 Node, 설정 표기 셋 · 주석 · 뒤 쉼표, 파일 없음 · 파싱 실패 · 키 없음 → 꺼짐, 판정 캐시(임시 파일로 돌림), 이 머신의 실제 Node 로 확인 스크립트 1회).
- 갱신: `test/qa167-probe-test-isolation.test.ts` 의 하네스 실행자 목록에 `test/qa168-review-fixes.test.ts`(같은 정적 가드 — 임시 홈 · 계측 끔 · 저장소 루트 아님). VS2022 `Plan168Tests` 는 실행 실패를 캐시하지 않음 · 확정 판정만 캐시 · 솔루션 없음 → `--context-store-disabled`(339 ok). `test/r14-fixes.test.ts` 의 레지스트리 키 수 283 → 287, `test/execution-log-query.test.ts` 의 `ConversationRuntime` provider 범주 계측 자리 수 4 → 5(새 `context-store`/`ledger-sync` 한 줄이 사유 코드 · 지연 수만 싣는지도 단언). 둘 다 같은 자리에 이유 한 줄.

## 도구 출력 게이트 (Plan 169, 2026-10-24)

- `test/qa169-defect-fixes.test.ts` (6) — V-11 출력 절단 훅: 구조화 결과는 형태 유지(파싱 성공 · 같은 키 · 문자열 앞+뒤 · 상한 안), 게이트가 다룬 결과는 건너뜀, 문자열 결과는 종전 그대로 · V-12 grep 상한 500(10,002건 → 500, 파일마다 돌아가며, `totalMatches` · `matchesTruncated`, 설정값 20) · 상한 이하는 키까지 수정 전과 같음 · V-18 저장 판정 추가 목록은 저장에만(쓰기 정책 불변), Windows 대소문자 무시 · 저장소 켬에서 `.npmrc` · `.netrc` 를 읽은 tool 메시지가 원장에 placeholder.
- `test/qa169-gate.test.ts` (15) — node:test spec reporter 로그(요약이 끝에만)도 `test` 로 분류 · 실패 테스트가 증거 맨 앞 · V-08b `decodeShellOutput` 불변(CP949 · CLIXML) · V-03 tsc · gcc · MSVC · rustc · dotnet(반복 ×N · 절대 경로 원형) · V-04 Python traceback · Node stack(작업공간 프레임 우선) · V-05 `unclassified-failure`(순수 · 실제 bash 앞뒤 줄) · V-24 프로파일 자동 선택 · V-27 생략 표식 세 형태 바이트 고정 · 중간 크기 성공의 축소 · 전체 envelope 예산 · V-02/V-09 실제 bash 의 jest 실패 로그(실패 테스트 · 파일:줄 · assertion · 요약, `stored:false` · 표식, 실패 힌트 입력에 증거) · V-30 30 KiB 로그 + `EPIPE` 지시 → `gate.hits` · `gate.terms`, 두 번 바이트 동일(저장소 없음) · V-10 게이트 예외 → 원래 결과 + `trace-step` · V-29 게이트 꺼짐: bash 키 · stdout head/tail · read_file · read_file 스키마 · web_fetch(앞 20,000자 · 같은 키)가 수정 전과 같음 · V-20 정상 실패 갈래와 루프 회복 갈래(같은 test/build 실패 4번째)가 모두 envelope.
- `test/qa169-store.test.ts` (16) — V-01/V-19 bash 2 MB: 저장본 해시 = 출력 해시 = `raw_sha256`, 반환 ≤ 4,000 B, 지표 raw/returned 일치 · V-17 비밀 가림 · 절대 경로 원형 · `redacted` 0/1 · V-22 재시도 3회 → blob 1 · 행 3(attempt 1·2·3) · V-23 CP949 → `euc-kr` · `raw_sha256` ≠ 저장본 해시 · V-12(저장) 상한 넘은 grep 전체 목록 보관 · V-16 grep `.env` 일치는 보관본에서 placeholder · 원장의 grep envelope(`matches` · `gate.hits`)도 · V-15 `.env` read_file → `restricted` 파일 행 · 해시 없음 · 모델 결과 불변 · V-25 민감 명령 미보관 · 조각에 걸친 더미 키 가림 · 저장소 파일 어디에도 원문 0 · V-26 쿼터 · 쓰기 실패 → `stored:false` 사유 · 도구 1회 · 임시 파일 0 · V-13 web_fetch HTML(가짜 fetch) → 제목 · 표 · 추출 텍스트, 본문 보관, locator 에 query 없음 · V-14 MCP 크기 거절 → `MCP_RESULT_TRUNCATED_STORED` · 머리(이진은 종류 · 크기) · 원본 보관, 형식 위반은 대상 아님 · V-32 research · 3 MB 한 줄 → 호출당 ≤ 64 KiB, `byteOffset` 이어 읽기로 해시 일치 · V-33 run 종료 sync 가 아티팩트의 `branch_id` · `anchor_message_seq` 를 채움(멱등), sync 건너뛰기면 NULL · 스키마 v2 와 정리가 아티팩트 blob 을 지우지 않음.
- `test/qa169-hosts.test.ts` (3) — V-21 VSIX(jsdom 위 `main.js`): 감싼 문자열 결과는 `output` · 보관 줄 · 복사 버튼, bash 필드 유지 · CLI `storedArtifactSuffix` 는 구조화 필드만.
- 데스크톱 `desktop/test/component/qa169-tool-card-gate.test.tsx` (3) — V-21 도구 카드.
- **무거운 시험** `test/heavy/qa169-bash-capture.test.ts` (4) — V-06 timeout(설정 1.5초) 부분 출력 보관 · `timed_out=1` · V-07 abort(콜백이 유예 안에 끝난 경로) `aborted:true` · 부분 보관 · V-08 40 MB 출력 → 10 MB 상한(실제로는 kill 지연으로 약 20 MB) `truncatedRaw` · 원시 임시 파일 0 · RSS 증가 기록 · V-28 합성 sink 100 MiB 상한(실제 bash 100 MB 실행 아님 — CT-08 은 후속).
- `test/qa168-recheck-fixes.test.ts` (5) — Plan 168 재검토 회귀: N1 같은 인자를 두 철자로 다른 값으로 보낸 호출이 원장 sync 를 멈추지 않음 · 민감 값이 하나라도 있으면 placeholder · N2 편집 뒤 `/compact` · run-start 강제 압축에서 남은 메시지가 한 브랜치에 `live` · R2 압축 전 sync 훅이 던지면 gap(`ledgerComplete:false` · `ledger-gap`).
- 갱신(Plan 169 의 계약 변화): `qa168-runtime-wiring`(상태 문구 · `/context-store status` 의 스키마 v2) · `qa168-store-open` V-04(마이그레이션 v1 · v2, `artifacts` 표) · `r14-fixes`(레지스트리 287 → 293) · `schema`(VSIX 로더의 `tools.grep` · `tools.readFile`) · VS2022 `Plan140Tests.GeneratedPageCoversTheToolKeys`(옵션 페이지 26 → 28키 + 두 키 존재).

## 색인 · 검색 · 복원 (Plan 170, 2026-10-24) · Plan 169 리뷰 수정 라운드

- `test/qa170-chunk-query.test.ts`(11) — V-01 스키마 v3 · FTS integrity, V-02~V-06 · V-28 청커(좌표가 저장본 바이트와 같음), V-07 MATCH 빌더(문법 비활성 ·
  상한) · 실제 FTS 에 연산자 모양 질의, V-08 · V-09 · V-08b 한글 2/3음절, V-10 · V-11 경로 · 오류 서명 1위.
- `test/qa170-index-search.test.ts`(12) — V-12 교차 작업공간 0, V-13 · V-14 다양성 · 토큰 상한, V-15 노후화 셋, V-19 restricted, V-21 큐 상한, V-21c 폴더
  색인(밖 거부 · junction · .gitignore · 민감), V-27 · V-35 브랜치 범위(NULL 브랜치 → sync 좌표 → 분기 · 2단 조상 · 다른 세션), V-29 배치, V-31 인젝션 ·
  취소, V-33 영수증 고정 문구, 메시지 색인, 미착지 원천.
- `test/qa170-restore-tools.test.ts`(9) — V-16~V-18, V-30(잘못된 입력 · 커서 변조 · 다른 작업공간 · 세대 · 파일 변경 · 멀티바이트), V-32(200 KiB 커서 ·
  budget-exhausted · 예산 축소), V-22(꺼짐 바이트 동일), V-23(등록 · 고정 바이트 · home/code), V-32 런타임(W=32,768 · 보정 n=3 · minimal-32k) + 169 V-31,
  `context_status`.
- `test/heavy/qa170-measure.test.ts`(4) — V-20 · V-21b · V-24 · V-25(수치는 Plan 170 §16).
- 데스크톱 `test/component/qa170-tool-card-stored-view.test.tsx`(4) — V-26(렌더러가 `code.restoreContextArtifact` 를 실제로 부름 · 커서 · 보기 창 이벤트 ·
  코드별 문구 · zod 요청/응답), `qa168-context-store-slash` 갱신(`search` 실행 · `index` 거절), 계약 `ipc-wiring-contract` 의 `CODED_METHODS` 목록.
- Plan 169 리뷰: `test/qa169-review-fixes.test.ts`(12 — H-3 · M-1~M-6 · M-8 · L-1 · L-2 · L-4 · 증거 중복), `test/qa169-review-validation.test.ts`(4 — V-14 실제
  브리지 배선 · V-19 · V-26 · tool call id 재사용), `test/heavy/qa169-review-perf.test.ts`(3 — H-1 · H-2 · M-7).
- 갱신(계약 변화): `qa168-runtime-wiring` · `qa168-store-open` · `qa169-store`(스키마 판을 `CONTEXT_STORE_SCHEMA_VERSION` 으로), `r14-fixes`(설정 300키).

## 세션 이벤트 저널 · 재개 스냅샷 (Plan 171, 2026-10-24) · 170 턴 경계 회상 · 170 리뷰 수정 · 169 재검토 후속

- `test/qa171-journal.test.ts`(21) — V-01 스키마 v4, V-02 dedupe(두 구독), V-21 · V-03 원장 id 근거 · id 없는 턴 0, V-04 실제 승인 · 질문 카드 답, V-22 자동 승인 · 저장 규칙 · 출처 없음 0 · 중단된 도구 "확인 필요", V-05 규칙 추출 100문장 측정, V-23 긴 지시 원문 · 철회/고정 · 같은 글 다른 메시지, V-27 계획 단계 · 합성 턴 0, V-06 완료 주장, V-07 · V-32 blocker 열기/해소 · 부분 실행 · 재시작, V-09 · V-29 예산, V-14 골든 바이트, V-30 도구 가시성, V-10 · V-26 참조 실재 · digest, V-17 기록 실패 · 재시도 상한, V-19 · V-24 브랜치 상속 · 컷오프 · events 검색 범위, V-31 일회성 표현 · 고정 규칙, V-12 재개 판정 · V-12b 두 프로세스 1회, 민감 내용 · 변조 행.
- `test/qa171-runtime.test.ts`(6) — V-13 주입 위치(훅 블록 → 스냅샷 → 프롬프트) · 영속 제외 · 1회, V-11 · V-28 반복 중 압축 뒤 같은 바이트, V-25 송신 전 실패 · 게이트 차단 뒤 재제공, V-18 저장소 켜짐 · 저널 꺼짐 = 저장소 꺼짐(wire 본문 · 세션), V-33 게이트 꺼짐의 test_run · V-16 훅 `toolCallId`.
- `test/qa171-recall.test.ts`(3) — Plan 170 V-34 ①~⑦(⑦ 은 창을 줄여 가며 회상만 빠지는 창을 찾는다).
- `test/qa171-hosts.test.ts`(10) — `/context-store state|checkpoint|rule`, 구독 (b), 일곱 진입점(구조), `/compact` → 다음 run 주입, session-end, 되돌리기, `--client-instance`, 위임 결과, VSIX 배선(구조), 한국어 문구.
- `test/heavy/qa171-perf.test.ts`(2) — V-08 1,000 · 10,000 이벤트, V-20 체크포인트 중 kill. `test/heavy/qa171-cli-resume.test.ts`(1) — V-12 실제 CLI 프로세스(스텁 provider `listenSafePort`).
- `test/qa170-review-fixes.test.ts`(19) · `test/heavy/qa170-review-perf.test.ts`(1) — Plan 170 리뷰 H-1~H-3 · M-1~M-5 · 범위 결정 · L-*. `test/qa169-recheck-fixes.test.ts` · `test/heavy/qa169-recheck-perf.test.ts` — 169 재검토 N-1 · N-2.
- 데스크톱 `test/unit/qa171-desktop-journal.test.ts`(2 — V-15 sessionStart/End · 저널 상태 · 규칙 IPC), `test/component/qa171-diagnostics-journal.test.tsx`(3), `test/unit/qa170-review-restore-artifact.test.ts`(2), `qa168-context-store-slash` 갱신(`state` · `rule list` 실행, `checkpoint` · `rule pin|unpin` 거절), 계약 `ipc-wiring-contract` 의 `CODED_METHODS` 에 `CodeContextStoreRule`.
- VS2022 C# `ClientInstanceIsPassedPerWorkspace`(V-12). 레지스트리 키 수(`r14-fixes`) 300 → 306.

## 압축 블록 DAG (Plan 172, 2026-10-24) · 171 리뷰 · 검증 수정 · 170 재검토 · 169 재검토 Low

- `test/qa172-blocks-ledger.test.ts`(9) — V-01 v5 · 무결성, V-04 · 12b · 13 단계 A 거절 · CAS, V-12d, 세션 파일 없음, V-14 · 27 조정(홈 · 데스크톱 파일 모양 · 다른 경로), 생존 writer, frontier, 내구성 결합, V-28 C 실패 롤백.
- `test/qa172-protection-ranges.test.ts`(6) — V-02(2차 개정 포함) · 03 · 04(선택) · 24 · 25.
- `test/qa172-quality-gate.test.ts`(9) — V-07 · 08 · 09 · 14b · 15(병합) · 30 · 31, facts 변환 · capsule 사본 상한.
- `test/qa172-blocks-runtime.test.ts`(17) — 블록 커밋 기본, V-09 · 10 · 11 · 12 · 12c · 13(데스크톱) · 17 · 20 · 22 · 26 · 27(단계 경계) · 29 · 32 · 34 · 35.
- `test/qa172-restore-search.test.ts`(7) — V-06 · 18 · 19 · 21 · 23 · 33, 범위 · 세대.
- `test/qa172-promotion.test.ts`(2) — V-15 T1 7 → T2 1, V-16 `maxTier`.
- `test/heavy/qa172-property.test.ts`(1) — V-05 300 대화(압축 시간 · 이벤트 루프 최장 정지 출력). `test/heavy/qa172-crash.test.ts`(6) — V-14 실제 kill(자식 `test/heavy/support/qa172CrashChild.ts`).
- 공용 `test/support/qa172Blocks.ts` — 시드 고정 대화 생성기 · 가짜 요약 모델 · 블록 모드 설정.
- 171 수정: `test/qa171-review-fixes2.test.ts`(13 — H-1 · M-1 · M-2 · M-4 · M-5 · L-2 · L-3 · L-4 · L-5 · L-7 · L-8 · L-9 · V1 · V4), `qa171-recall` +1(M-6 · L-1), `qa171-runtime` +2(V-16 권한 · V-25 규칙 4 행동), `test/heavy/qa171-lineage-cap.test.ts`(M-3 10만 행), 데스크톱 `qa171-desktop-journal`(V-15 lifecycle 호출 · L-11 측정), `qa171-journal` V-14 골든 갱신.
- 170 수정: `test/qa170-review-fixes2.test.ts`(6 — N-1 · N-2 · L-c · L-d · L-e), `test/heavy/qa170-drain-deadline.test.ts`(L-b), `qa170-review-perf` 상한 250 ms(M-3 재측정), 데스크톱 `qa170-review-restore-artifact` · `qa170-tool-card-stored-view`(L-f).
- 169 수정: `test/qa169-review-fixes2.test.ts`(4 — Low-1 · Low-2), `test/heavy/qa169-review-perf.test.ts` +2(게이트 경로).
- 갱신(계약 변화): `qa168-store-open`(min_reader_version 상수 + 1), `qa171-journal` V-01(`>= 4`), `schema`(VSIX 설정 로더의 블록 기본값), `r14-fixes`(키 수를 계획별 목록으로 — 306 → 313).

## 저장소 운영 (Plan 173, 2026-10-24) · 172 리뷰 수정 · 171 · 170 재검토 후속 · undici

- `test/qa173-metrics-stats.test.ts`(5) — V-06(열 분리 · NULL · detail 정화 · OpenAI `cached_tokens` · llama.cpp `timings` 의 provider → 지표 경로, 사건 불변) · V-07 · V-18(누적 usage 1회 · TTFT · 원문 0 · 요약 · 재시도 총비용) · V-22.
- `test/qa173-sidecar.test.ts`(13) — V-01(모듈 · 실제 번들 stdio · 시작 인자) · V-02 · V-03(`-r` preload 로 `node:sqlite` 차단) · V-04 · V-05 · V-14(4 MiB 넘는 구간 복원 포함 논리 DB · blob 불변, DB 없음 · 구판) · V-15(allowIndex · 동시/대기 상한 · 취소) · V-19 · V-23 · V-24. 띄운 자식은 `afterEach` 가 끝낸다.
- `test/qa173-purge.test.ts`(8) — V-09 · V-10 · V-17(계획 뒤 참조 · 묶음 사이 참조 · `--all` 기본 위치 · 공유 DB).
- `test/qa173-settings.test.ts`(4) — V-16. `test/qa173-bench.test.ts`(4) — V-08 · V-20(생성기 · 착지 · 미착지 · 판정 위반 fixture — 토큰/벽시계 악화 · 3회 미만 포함). `test/qa173-runbook.test.ts`(1) — V-12. `test/qa173-reference-names.test.ts`(1) — V-13(합성 이름).
- heavy: `test/heavy/qa173-bench.test.ts`(1 — 4모드 · observe · raw control 실제 실행), `test/heavy/qa173-sidecar-wal.test.ts`(2 — V-21 쓰기 10,000회 · 클라이언트 강제 종료).
- 172 리뷰 수정: `test/qa172-review-fixes.test.ts`(12). `qa172-blocks-runtime` +V-12b · V-29 단언, heavy `qa172-crash` 경계 3곳.
- 172 G-11(강등 압축의 원문 귀속): `test/qa172-unattributed-originals.test.ts`(4 — V-05 seed 50 · 200 · 260 재생, 미귀속 원본 집계 · 다음 블록의 채택). 갱신: `qa172-review-fixes` F2(귀속 블록 1), `qa172-blocks-ledger` V-01(integrity `unattributed`).
- 171 · 170 후속: `test/qa171-recheck-fixes.test.ts`(2), `test/qa170-recheck-fixes3.test.ts`(3).
- undici 재현: `test/safefetch-undici-decoding.test.ts`(3 — 자식 프로세스).
- 갱신(계약 변화): 데스크톱 `qa168-context-store-slash`(도움말 · `stats` · `mcp` 실행 · `purge` 거절), `qa172-blocks-ledger`(V-01 겹침 4 · V-27 표지 · 스키마 `>= 5`), `qa170-restore-tools` V-23(블록 꺼짐 설명), `qa170-review-fixes2` N-1, `qa168-ledger`(규칙판 상수), `r14-fixes`(키 315).

## QA v50 개선 회귀

- `test/qa50-git-check-fail-closed.test.ts`: Git timeout/없음/fatal/throw 때 writer와 read-only가 열리지 않음, 다음 요청 재시도, 추적/미추적 구분.
- `test/qa50-e2e-retention.test.ts`: 이름과 시간의 역순 자료 22개에서 최신·현재 보고 회차와 미완 회차 보존. 임시 디렉터리만 사용.
- `desktop/test/component/editor-crash-stash-lifecycle.test.tsx`: 느린 초기 읽기, 숨은 패널 밖 안내, 부분·전체 복원, 버리기, 저장, 읽기 오류, workspace 전환, 디스크 충돌.
- `desktop/test/e2e/editor-hard-restart.spec.ts`: 실제 Monaco 한글 입력, 원본 불변, persisted stash, 소유한 프로세스 트리 강제 종료, 같은 프로필 재실행, 보이는 복구 선택, 복원 후 명시 저장과 stash 정리.
- `home-skill-apply.spec.ts`: `/v1/chat/completions`만 대화로 집계하고 모델 목록과 capability probe를 분리한다. `crash-recovery.spec.ts`는 런처의 userDataDir과 Chromium reload로 실제 파일/GUI를 확인한다. `settings-export-file.spec.ts`의 main stub과 `launch.ts`의 공통 mainProcess는 타이머에 연결된 Promise로 inspector 수집 오류를 막는다. `main-process-evaluation.spec.ts`는 반복 동기 결과·비동기 결과·예외 전달 및 다음 호출을 검증한다.

`desktop/test/contract/release-contract.test.ts`의 경로 판정 시험은 실제 작업공간의 마커 유무에 의존하지 않는다. resolver 소스 모듈을 소유 임시 경로에 복사해 별도 Node ESM에서 기본값 → 기억한 경로 → 명시 환경변수 → 마커 제거의 우선순위를 확인하고 정리한다. 기존 실행 파일을 빌드한 뒤에도 같은 계약을 검증할 수 있다.

`desktop/test/unit/agent-atomic-write-retry.test.ts`(7): EPERM/EACCES/EBUSY 뒤 성공, 원본·Unicode/바이너리 바이트 보존, 재시도 상한, 영구 실패 시 임시 파일 정리, stash 교체 재시도와 오류 코드만 기록. `editor-hard-restart.spec.ts`는 저장 실패 시 UI 오류를 닫기 전에 첨부해 단순 disk assertion과 구분한다.

## QA v51 개선 회귀

- `test/qa51-message-provenance.test.ts` 2건: 실제 원장 sync→검색→message/chunk 복원에서 client·synthetic·plan·hook·runtime·tool 출처 구분, 원문·해시 유지.
- `test/qa51-index-worker.test.ts` 5건: 실제 SQLite 원자 rollback·identity 변경 거절·BUSY 뒤 정상 재시도·비밀값 없는 오류·호스트 heartbeat·자식 자연 종료.
- `desktop/test/component/settings-raw-json.test.tsx`의 추가 4건: 미리보기 후 외부 변경 거절, 실제 적용 수·거부 키 보존, 저장 성공/화면 갱신 실패 구분, shell 설정 갱신.
- `desktop/test/e2e/settings-raw-json-apply.spec.ts`와 `context-store-provenance.spec.ts`: 실제 UI의 테마 즉시 적용·잘못된 값 거부 및 큰 메시지의 worker 색인·검색. packaged 모드에서도 실행한다.
- 압축 뒤 되감기는 `agent.getActivity.runs=0`까지 기다린다. race 시험은 고정 30ms 대신 실제 정리 완료를 확인하고, 완료 대기는 10초 상한이다. Cowork burst fixture는 15초의 명시 기한과 제한적인 임시 경로 정리 재시도를 쓴다.
- 기본 root test 동시성 8, desktop unit/component worker 최대 4·최소 1. 시험 집합·판정은 줄이지 않고 실파일/SQLite fixture 경합을 제한한다. E2E는 별도다.

## 2026-10-29 사용자 보고 — pytest 경로 lane · `Select-Object -First` 종료 코드

- `test/qa1029-pytest-lane-select-first.test.ts` (7, win32 실프로세스 1건은 `{ skip: "win32 전용" }`) — 독립 검토 후속으로 더한 것: `:` 로 이은 스크립트 이름(`npm run watch:css` · `yarn serve:dev`) · 인터프리터 첫 경로 스크립트(`node scripts/server.js` · `npx ts-node src/server.ts` · `bun run` · `deno run -A`) · `{ }` 블록이 long_running, `python tools/run_tests.py tests/server` · `node --test out/test/server.test.js` 는 아님. 2차 검토 H-1: `python -m pytest tests/unit/server` · `uv run python -m pytest tests/server -q` · `py -m pytest src/watch` · `python -m unittest discover tests/server` · `node --test test/server` · `deno test src/server` · `bun test src/server` · `tsx --test src/server` · `node --check src/server.js` · `python -m py_compile app/server.py` · `python -m mypy src/server` · `node test/server.test.js` 는 long_running 이 아니고 시험 실행기 8개는 test_build, `python -X dev scripts/server.py` · `node -r ts-node/register src/server.ts` · `node scripts/contest.server.js` 는 long_running. 저널 시험은 모르는 결과의 `tool_completed` 가 `source_artifacts` 에 원본 id 를 단 것까지 본다. 판정 표에 마지막 문장만 · `-Wait`/`-wai` · `(cmd)`/`$x` 위쪽 · stdout 줄 수(`-First N` 은 N 줄, `-Index 0,1` 은 2줄, N 을 모르거나 뒤 단계가 있으면 종전 판정). 실프로세스로 1줄 `exit(-1)` + `-First 5` · 앞 문장 `-First 3` 뒤 `exit(-1)` 은 실패 · 4294967295, `-First 10 -Wait` exit 1 은 1, 모름일 때 stderr 첫 줄이 남는다. 웹뷰 `formatCommandToolResult` 를 `main.js` 에서 잘라 실행해 `Exit: unknown` 과 `Note:` 줄을 본다. 첫 판 내용 — 경로 · 따옴표 · `-`/`_` 로 붙은 이름 안의 `server`/`watch` 가 long_running 을 만들지 않고 보고된 `uv run pytest tests/unit/server/rpc -q` 가 test_build 다. 명령 · 하위 명령 · 플래그 자리의 서버 · 감시 낱말(`npm run dev` · `ng serve` · `python -m http.server` · `tsc --watch` · `bash -c "npm run dev"` 등)은 그대로 long_running, `tsc -w` 는 종전처럼 test_build. 가짜 bash 로 같은 명령이 편집 없이 두 번 exit 1 이어도 세 번째 실행까지 간다(수정 전 2회에서 tool_error). `pipelineStoppedBySelectFirst` 판정 표(접두어 · `-Index` · 따옴표 안 `|` · `||` · `-Last` · `-Property` · 블록 안 파이프 · POSIX). win32 에서 실제 bash 도구: 5,000줄 `node -e` exit 0 `| Select-Object -First 10` → `ok: true` · `exitCode: null` · `exitCodeUnknown`, 꼬리 없는 exit 1 과 `-Last 10` exit 1 은 실패 · 1, 취소는 `-First` 가 있어도 실패. 저널: 모르는 결과가 열린 blocker 를 닫지 않고 test_run · tool_failed 를 더하지 않는다. 수정 전 코드로 돌리면 6건 중 4건이 실패한다(판정 표 · 유지 표 2건만 통과).

## 2026-10-29 QA1029 T3 — Windows bash 의 PowerShell 식 · 인코딩

- `test/qa1029-t3-powershell-expr-encoding.test.ts` (9, win32 실프로세스 5건은 `{ skip: "win32 전용" }`) — F: 토큰화 → `resolveTokenizedCommand(tokens, WINDOWS, 원문)` 이 `Write-Output (1+2)` · `("a" + "b")` · `echo (1+2)` · `@(1,2)` · `-Exclude a,b` · `-TotalCount:2` 의 원문을 스크립트에 그대로 싣고, 첫머리가 식인 `(Get-Date).Year` · `[IO.File]::Delete(x)` · `(Get-Item src).Delete()` 는 셸을 타지 않는다. 독립 검토 후속: 겹괄호 삭제(`Write-Output (del (Join-Path . src) -Recurse)` · `rm`/`rmdir`/`erase` 변형)가 critical, 식 인자 · 메서드 호출 · `New-Object` · 큰따옴표 안 `$(…)` 6건이 critical 또는 opaque, `Invoke-RestMethod` 가 network, 무해한 6건은 묻지 않음. win32 실프로세스: RUN 자동 승인 · confirmCritical · critical 거부 `ToolExecutor` 에서 9개 명령(재검토로 `ri` · `clc` · `rni` · `. Remove-Item` 추가)이 거부되고 `src/keep.txt` 가 내용 그대로 남는다. 재검토 분류: 별칭 · 속성 삭제 · 점 호출 · 프로세스/시스템 정지 14건 critical, `Write-Output price`/`ri`/`kill` · `git log --grep=kill` · `cargo build -p rd-core` · `node ri.js` · `npm run kill-port` 등 9건은 아님. 후속: 디스크 · 서비스 · 부팅 · 정책 · 계정 변경 27건 critical, `echo shutdown` · `npm run format` · `Format-Table`/`Format-List`/`Format-Wide` · `sc query` · HKCU `Set-ItemProperty` 등 13건은 아님. 후속 2: `sc stop`/`config` · `net stop` · `wmic … terminate`/`delete` · `reg delete` · `Disable-LocalUser` · `Suspend-Service` · `Set-Service` · `. . Stop-Service` 12건 critical, `sc query` · `net use`/`start` · `reg query` · `wmic process list` · `Get-Service` 는 아님. `". ".repeat(15000)+"x"` 가 던지지 않고 7.5k자 대비 30k자 시간이 12배 미만(이차면 16배) · 1초 미만. `String.prototype.trim` 을 잠시 던지게 해 판정 중 예외가 critical · `unknown` 으로 닫히는지 본다. 2차(1.7.4 재검증): R-E 판정 표(앞 문장 `-First` 뒤 cmdlet 만이면 모름 · 뒤 네이티브 -1 · 모르는 머리 · 식 · `&` 는 실패 · 줄 수 조건), R-D 디코더(Intl 을 en 으로 바꾸고 ANSI=949 기계에서 CP949 바이트가 한글 · 로캘을 주면 종전), win32 실프로세스 R-D(python 이 있으면 stdout · stderr 한국어, `cmd /c echo 한글` 직접 · 래퍼 경유, `cmd /c dir` · `where` 오류에 모지바케 없음) · R-E(`echo a; … -First 2; echo b` 모름, 뒤 네이티브 -1 실패), (2차 당시의 "콘솔 인코딩 복원 순서" 시험은 최종 결정으로 "복원 없음" 시험으로 바뀌었다.) 2차 재검토 후속: 실패한 cmdlet 꼬리(`Get-Content missing.txt` · `Remove-Item missing-dir` · `Copy-Item nope.txt b.txt` · 줄바꿈 `Get-Item nope`)는 실패 · 4294967295, `; Write-Output done` 만 모름(판정 표 + 실프로세스), 콘솔 인코딩 복원 없음 · 파이프라인을 finally 로 감싸지 않음(구조), Windows `detached` 자식(새 콘솔)에서 틀린 cmdlet 오류가 UTF-8(finally 판 사본에서 실패 확인) · `exit 3`/`throw` 종료 코드 · 같은 콘솔에서 동시 래퍼 8개의 `cmd /c echo 한글 | Write-Output` 이 모두 한국어, `exit 3`→3 · `throw`→1 · `cmd /c exit 3`→3 · 실패 cmdlet→1 · `Write-Output x`→0. 청소는 `cleanup()`(재시도) — 병렬 실행의 `LOG/` ENOTEMPTY 경합. 경계: 따옴표 안 `&`(Plan 98) · 따옴표 안 괄호 · `foo(1).txt` · `npx eslint --ext .ts,.js` · `findstr /C:(a)` 는 종전처럼 작은따옴표, `node` 는 셸 없이, 원문 없는 호출과 POSIX 는 종전 그대로. 보안: `Write-Output (Remove-Item src)` · `@(…)` · `(del src)` · 겹괄호 · `(a; Remove-Item src)` 가 단독 `Remove-Item src` 처럼 critical, `git commit -m "fix (rm x)"` 는 아님. G: 래퍼 스크립트에 UTF-8 줄들이 `$ProgressPreference` 뒤 · 명령 앞에 있고 별칭 제거 · `$?` · `$LASTEXITCODE` 줄이 남는다. 실프로세스: 식의 결과(3 · ab · 1/2 · 연도, 따옴표 안은 글자), 틀린 cmdlet 의 stderr 를 `en-US` · `ko-KR` 로캘로 풀어도 `�` · Latin-1 모지바케(`¿¾°¡ÀÌ`) · CLIXML 이 없고 exit 1, `cmd /c exit 3` 은 3, `Get-Content`(UTF-8 파일) · `Write-Output` · `node -e` 출력의 이모지 · 한글, `echo x > f.txt` = `ef bb bf 78 0d 0a` · `Set-Content`/`Add-Content` 한글 = UTF-8 BOM. HEAD 코드로 돌리면 8건 중 7건이 실패한다(경계 1건만 통과 — 실측 "(1+2)", `¿ë¾î°¡ cmdlet`, `ff fe 78 00 …`).

## 2026-10-29 QA1029 T2 — provider 재시도 · 시간 제한 안내

- `test/qa1029-t2-provider-retry.test.ts` (19 — 최종 검토 1건: 평문 `data: Hello world` 는 `[DONE]` 유무 · 정상 조각 앞뒤 모두 형식 오류(재시도 불가), `ping`/`keep-alive`/`keepalive`/`heartbeat`/`PING`/`keep_alive` 는 무시, `{broken` 은 실패. 2차 검토 2건: `data: keep-alive`/`ping`/`heartbeat` 는 실패가 아니다(빈 완료 · 생각만 · 글 + 심장박동에 오류 · 경고 없음, `data: {broken` 은 여전히 실패), `data: [DONE] ` 뒤 공백도 끝 표지. 2차 R-G 4건: 역할 조각 뒤 깨진 2개는 `[DONE]` 유무와 무관하게 `could not parse 2 event(s) … no usable content` · 재시도 불가 · 형식 안내, 런타임까지 provider_error(empty_response 아님), "hello" 뒤 깨진 1개 · " world" 는 글 보존 + notice, SSE 머리글 + HTML 은 `content-type text/event-stream, no SSE events` · 주석만 · 필드 줄만은 prefill. HEAD 에서 4/4 실패. 독립 검토 후속 4건: SSE 주석만 보내고 끊김은 prefill 판정 그대로 · 502/503 본문의 ECONNREFUSED/ENOTFOUND 와 504 는 사용자 상한 10 · 지수 대기, 400 overflow 본문의 ECONNREFUSED 는 overflow, `:500` 포트의 ProviderFetch 문장은 닿지 못함 · 502 스텁의 대기 줄은 `HTTP 502` · 유휴 복구 뒤 첫 network 재시도도 복구 안내, `idle timeout 1s — resending unchanged (1/2)`. 아래는 첫 8건, 실제 `OpenAICompatProvider` + `ConversationRuntime` + 127.0.0.1 http 스텁, 제한은 수백 ms) — 닫힌 포트: 설정 10회여도 시도 3번 · 6초 안 · `not reachable at http://127.0.0.1:<port> (ECONNREFUSED)` · 첫 재시도 뒤 `backend silent`/`first-token` 문구 없음 · `provider server not reachable — retry 2/3 in 1s` · `recovery` 1번 · `retry.maxAttempts` 필드 [3,3] · `describeRunStop` 이 주소를 말함. `ENOTFOUND`(`.invalid`) · `BAD_PORT`(포트 1)도 같은 갈래, `:41300` 이 overflow 로 읽히지 않음. 500 + `Retry-After: 1`: 요청 3번 · 2~5초 · 대기 중 정지 감시 문구 없음 · `provider HTTP 500 — retry 2/3 in 1s` · `recovery` 1번. 머리글을 안 보내는 서버 + 요청 제한 300ms: 요청 3번 · 3초 안. 첫 토큰 1초 · requestTimeout 3초에서 응답 없는 provider: 호출 3번 · `first-token abort at 1s; resends left 2)` · 마지막 중단 `resends left 0)` · 복구 문구가 모두 `idle timeout 1s`(종전 3s). 한국어 문장 5개. 깨진 SSE(`data: {not valid json` + `[DONE]`) · HTML 200 이 `could not parse` 로 던지고 재시도 불가 · "OpenAI 호환 형식이 아니어서" 안내. loopback 의 provider dispatcher 가 npm undici `Agent` 이고 `headersTimeout`·`bodyTimeout` 이 0, 머리글 400ms 지연은 2초 제한 안에서 끊기지 않음. HEAD 코드(별도 worktree)로 돌리면 8건 모두 실패한다(닫힌 포트 122.8초 · 응답 없는 서버 55.1초).

## 2026-10-29 QA1029 T1 — lease 잃음 · 계획 전 도구 실행 · 필수 도구 미사용 폭주 · Ctrl+C 뒤 요청

- `test/qa1029-t1-lease-plan-cancel.test.ts` (10) — 수정 전 트리(HEAD 워크트리)에서 8 실패 · 2 통과(통과 둘은 보호가 유지됨을 보는 것), 수정 후 10 통과.
  - A: 만료됐지만 내 digest 인 lease 갱신 · 만료 뒤 다른 호스트가 가져가면 false · 파일이 없으면 false(예전: TypeError → renew-errors) · **잠금 파일을 쥐어 갱신을 TTL 의 4 배 멈추는 결정적 주입**에서 lease-lost 없음(수정 전 renew-false) · 다른 호스트가 가져가면 여전히 renew-false 와 할 일 문구 · `abort(LeaseLostError)` 사유 전달 · 단계 멈춤이 `lease_lost`(user_cancelled 아님), retryDisposition none.
  - B: REQUIRED_TOOL_NOT_USED 는 "kept failing" 이 아니고 같은 단계 두 번째에 retry-later · 분해 런의 write_file 이 돌지 않고 파일이 생기지 않는다.
  - I: "iteration 2: preparing" 순간에 멈춤을 걸면(실측 순서) 나가는 모델 요청이 1 회로 끝난다(수정 전 2 회). 스텁은 fetch 처럼 이미 멈춘 신호로는 요청을 세지 않는다.
- 갱신: `test/run-lease-sidecar.test.ts` 의 만료 갱신 시험(위 항목).
- `test/qa1029-t1-plan-quality-pause-bound.test.ts` (5) — 품질 멈춤 넷이 첫 번째만 자동 재시도 · 두 번째 retry-later, goal 의 lease 잃음 문장. 수정 전 5 실패 → 수정 후 5 통과.
- `test/qa1029-t1-session-per-workspace.test.ts` (7, win32 키 정규화 1건은 win32 전용) — 두 작업공간 번갈아 쓰기(밀어내기 · 승격 알림 없음, lease 따로, 목록 · loadById 유지), 예전 단일 `latest.json` 옮기기(id · 대화 그대로, 사본 없음), 다른 작업공간의 예전 파일은 그대로(목록에 보임 → 그 작업공간이 열 때 옮김), 살아 있는 lease 가 있으면 옮기지 않고 busy 유지, 작업공간 없는 호출자 · 명시 경로는 종전. 홈은 시험 프로세스 안에서만 임시 폴더. 수정 전 5 실패 → 수정 후 7 통과.

### QA1029 T4 (2026-10-29)

- **`test/qa1029-t4-cli-config.test.ts`:** CLI `--config` 중첩 표기, 읽히지 않은 최상위 키 경고, `--help` 우선순위 문구.
- **`test/qa1029-t4-host-ui.test.ts`:** 모드 출처(`effectiveSettingSource` · 웹뷰 `modeSourceView`), 거절 뒤 효력 값 재전송, 복원 대기열 묶음 · 도구 줄 · 시각, 재시도 카드 제자리 갱신.
- **`desktop/test/component/qa1029-t4-restore-and-cards.test.tsx`:** 종료 코드 모름 카드, 도구 실패 read-only 결과, `restoredTranscript` · 구조 대조(`restoredTranscriptWithCards` · `runEndIndex` — undo · redo · rewindSession · 압축 · 같은 글 · id 재사용) · 후보 거르기(`restorableFromCheckpoints`).
- **`vs2022/ConnectCode.Vs2022.Tests/Qa1029Tests.cs`:** `CliProcess.Quote` 의 `CommandLineToArgvW` 왕복 · 뒤 플래그 보존 · `--cwd D:\` · 실제 Node argv(51건).
- `test/qa1029-t1-retest2.test.ts` (7) — 1.7.4 재검증 2차: R-A 게이트 런 허용 집합(등급 `read` + 질문, 스키마 · 실행) · 게이트에서 write_file/bash 미실행 · 게이트 도구 사건 전달, R-B 종료 코드 모름뿐인 검증은 retry-later · 0 을 본 명령이 있으면 종전, R-C 실제 CLI(스텁 HTTP)로 tty 컴파일 요청 시점에 세션 lease 없음 · json 은 컴파일 요청 0. 수정 전 6 실패 → 수정 후 7 통과. 2차 검토 후속 3건 추가(게이트 모델 시간 예산 · 사람 답 시간 제외 · 노트 컴파일 점유) — 합 10.
- `test/tbbudget-progress-reset.test.ts` (24) — 2026-10-30 plan-execute 테스트 실패 누적 상한: 편집 뒤 test/build 통과가 진전 이후 수(15) · 명령별 회복 수(5)를 되돌린다(사용자 보고 재현 4·4·3·3·2 = 16 실패가 멈추지 않음), 통과 없는 반복 · 편집 없는 통과 · 이어받은 수의 판정은 종전처럼 엄격, 단계 절대 상한 60(두 run() 에 걸쳐 61번째에서 멈춤 · 새 라운드는 0), 멈춤 문장 셋 · `RUN_TEST_BUILD_LIMIT` · ko. 독립 검토 후속: 다른 명령의 통과 뒤에도 명령별 표시로 회복 수를 지움, `| Select-Object -First`(종료 코드 모름) · POSIX `| tail` · 셸 종류 모름의 꼬리 붙은 통과는 진전 아님(가짜 bash), PowerShell `| Select-Object -Last` 의 실제 0 은 진전, `ls` · `node -e` 는 편집 아님, 계획 멈춤 문구의 retry-later(`Next: /plan-execute …`, 출력 속 " Next: " 보존) · retry-now(자동 재시도 문장)와 두 모양의 ko, 검토 게이트(failureAfterWork · retry-later) 유지. edit_file 이미 적용(`replacements: 0`)은 진전 판정의 편집이 아니고(16번째에서 멈춤), 작업 증거도 아니다 — 시험 아닌 명령의 실패 → 이미 적용 → 실패는 둘째에서 멈추고 successfulMutationCount 0 · mutatedFiles 없음(대조: 실제 편집은 넉넉한 예산).
- `test/edit-file-eol-already-applied.test.ts` (25) — 2026-10-30 edit_file 줄 끝 정규화 · 이미 적용 인식 · 실패 안내. 독립 검토 후속 10건: 프로브 오탐 넷(2줄 return · 괄호 쌍 · 46자 로그 한 줄 · 무관 2줄)은 찾기 실패, 옛 대상이 replace 자리 밖에 남으면 아님(위치 확인), 진짜 재전송은 그대로 적용됨, 배치 원자성, 순서 의존(앞 op 가 만든 글은 아님), CRLF 쌍 끝 쪼개기 거부, BOM+CRLF, 이미 적용 + replaceAll, 안내 문구(지시는 제 줄의 `Next:` · 창 없으면 접두어 언급 없음), 이미 적용 뒤 읽지 않은 파일의 write_file 은 여전히 막힘.
- `test/run-indicator-survives-midrun-error.test.ts` (7) — 2026-10-31 실행 도중의 `error` 뒤 실행 중 표시 유지. VS Code 호스트(컴파일된 `forwardRuntimeEvent`, `vscode` 스텁)는 실행 중이면 `queue running:true` 를 덧붙이고 끝난 뒤 · 다른 사건에는 아님, jsdom 의 실제 `main.js` 에서 계획 단계 실패 → 재시도 동안 효과 · 중지 버튼 켜짐 · 진짜 끝에서 꺼짐, 대조(다시 알리지 않으면 꺼짐), VS2022 `WebviewRenderer` 는 실행 중 error 뒤 `queue running:true` · summary 가 `running:false` 로 거둠, 부분 답 상자 하나(검토 HIGH), summary 뒤 error 는 다시 켜지 않음(검토 MEDIUM).
- `test/webview-copy-selection-survives-run-state.test.ts` (4) — 2026-11-01 Ctrl+C 복사. jsdom 의 실제 `main.js` 에서 골라 둔 답 글이 `queue` · `streamStart` · `streamEnd` · `error` 뒤에도 남고 입력칸이 포커스를 가져가지 않음, 사용자가 부른 `focusInput` 은 그래도 입력칸으로, 고른 것이 없으면 종전대로 포커스, 입력칸 안의 선택은 막지 않음.
- `test/vs2022-copy-selection-script.test.ts` (3) — VS2022 편집 › 복사가 실행하는 `WebviewSelection.SelectedTextScript`(C# 상수)를 꺼내 실제 웹뷰 화면에서 실행: 대화 글 선택, 입력칸 안의 선택 부분, 고른 것 없음은 빈 글.
- `test/qa1103-plan-execute-reopen-retry.test.ts` (11) — 2026-11-03 VS Code `/plan-execute`. 변경 뒤 멈춘 단계의 `retry-phase` 확인 yes · force 가 검토 게이트로 되돌아가지 않음(표시 지움 · 작업 증거 유지), no 는 아무것도 안 바꿈, 끊긴 plan(running · paused) · goal 은 시작 정리에서 한 번만 내리고 실행 표식을 지움(두 번째 시작은 사건 · updatedAt 그대로), 다른 대상(같은 범위 다른 plan · goal) 표식은 그대로, 지우기 전 변경 기록을 사건으로 옮김, 계획을 돌린 명령 뒤 저장본 Continue(`lastStopReason`) 거둠 · `status` 는 그대로, 명령 판정 표.
- `test/qa1104-a-engine.test.ts` (31) — 2026-11-04 QA 묶음 A 엔진. BUG-005 Python 설치 판정(묻는 형태 · 묻지 않는 형태 표, 체인 · 따옴표 · 대소문자 · `python -m` · `py -m`, 사유 · 한국어, VIRTUAL_ENV · uv `.venv`, RUN · AUTO, 글자 종류별 시간 상한), BUG-008 조건문 안내(요청이 달라도 같은 문구, 완료 검증 프롬프트), BUG-012 정확 일치 줄 끝, BUG-036, BUG-031(plans · goals, 원본 보관), BUG-020, BUG-023. 수정 전 29개 실패.
- `test/qa1104-a-cli.test.ts` (20) — 2026-11-04 QA 묶음 A CLI. 실제 CLI + 스텁 + 격리 홈: BUG-007 경고 · 도움말, BUG-029 EPIPE · lease(`--require` 로 첫 실행 전 · 실행 사이 · 정리 중 · stderr 만의 EPIPE 를 정확한 시점에 일으킨다), BUG-030 입력 취소(승인 거절 · 질문 취소), BUG-033 exit 2 와 host-driven 예외, BUG-034, BUG-035, BUG-032. 수정 전 13개 실패.
- `test/qa1104-a2.test.ts` (34) — 묶음 A 독립 검토 반영. BUG-031 `fs/promises` 를 정해진 횟수만 실패시킨 save(H3 A · B · C), BOM · 배열 아닌 JSON · 나쁜 레코드 · 백업 실패 · TOCTOU(plans · goals), BUG-005 실제 venv 폴더의 묻는다 · 묻지 않는다 표 · `deactivate` · uv 환경 변수 · 글자 종류별 시간 상한, BUG-023 거절 · 모델 없음 표와 시간 상한, BUG-012 줄바꿈이 든 search, L8.
- `test/qa1104-a3.test.ts` (38) — 묶음 A 2차 검토 반영. 저장소(plans · goals): R1 원본 mtime 이 오래됐고 이름이 오래되거나 미래인 보관본 · 백업 5개가 있어도 방금 만든 것이 남음, 회전이 이름의 시각을 봄, R2 빈 파일 · 공백 · BOM + 공백은 보관 안 함, rename 이 계속 실패해도 같은 내용을 다시 보관 안 함, R3 `phases` 원소 표, L11 `events` 없는 · null 레코드, L12 UTF-16LE BOM 읽기와 손상본 바이트 보존. BUG-005: R5 · R7 · R8 · R9 · L6 묻는다 · 묻지 않는다 표(체인 · 따옴표 · 대소문자 · `python -m` · `py -m`), R6 실제 junction 표와 안을 가리키는 정션 · 정션 아래의 작업 폴더, 글자 종류별 시간 상한. BUG-023: R10 · L4 · L3 · L5 표, L1 공백 · 반복 토큰 시간 상한. BUG-012: L2 줄 수가 같을 때 · 다를 때.
- `test/qa1104-a-cli.test.ts` (+3) — 2차 검토 R4 시작 단계에 stderr 만 끊김(합성 EPIPE · 실제 파이프 spawn 직후 · 첫 쓰기, 텍스트 · json), R3 `phases:[null]` 의 실제 CLI exit 0 + 한 줄 안내.
- `test/qa1104-f.test.ts` — 묶음 F(2026-11-06). 결정 1: 기억 범위 표(체인 · 리다이렉션 · 치환 · 따옴표 · 대소문자 · `python -m` · `py -m`, 큰 입력 시간 상한), 프롬프터 기억, 실제 엔진 `echo K=V > .env` · `curl 메타데이터` 재질문과 카드 글자. 결정 2: 셸 기록 있는 회차는 되돌리지 않음, 편집 도구만이면 되돌림, 사건 · `keptScore` · 다음 회차. 결정 3: 미리보기(상한 · 겹침 · 더러운 트리 · 없는 분기 · git 아님 · 한글), `--yes` 통과 · 비 TTY 거절, 실제 엔진 PLAN · EDIT · MULTI-EDIT 거절 · 승인 · 시간 초과, RUN · AUTO 무카드. M-1 단위 · 실제 엔진, L-1 · L-2 · L-3/4 · L-5 · L-6 · L-7(정규식 시간 상한) · L-8.
- `test/qa1108-s.test.ts` (23) — 2026-11-08 S 묶음. 독립 검토 반영 5건: S1(도구와 bash 사이 사용자 편집은 여전히 충돌) · S3(멈춘 도구의 부분 쓰기는 "모름" 유지) · 같은 큰 파일을 bash 마다 다시 써도 예산이 쌓이지 않음 · 강제 `tool_choice` 이름은 `disabledTools` 에서 남음(순수 · 실제 런타임) · 깨진 히스토리에서 그림자 예외가 실행을 바꾸지 않음. 5건 모두 반영 전 코드에서 실패했다. 이하 처음 18건: N-1(8): 스캔하는 bash 가 같은 파일을 두 번 바꾸면 후 상태는 마지막 것 · 실행 직후 `/undo` 통과, 편집 도구 뒤 bash 가 다시 바꾼 파일도 원본으로 복원, 실행 뒤 사용자 편집은 여전히 충돌(회귀), `isGeneratedCachePath` 표(비슷한 이름의 사용자 파일 · 대소문자) · 긴 입력 시간 상한, bash 스캔이 `__pycache__` · `*.pyc` · `.pytest_cache` · `.mypy_cache` · `.ruff_cache` 를 담지 않고 캐시가 다시 쓰여도 막히지 않음(캐시는 그대로 남음), 1.7.7 꼴 옛 체크포인트의 pyc 항목은 건너뜀, 편집 도구가 캐시에 쓰면 "추적 제외 경로". 그림자(6): 후보 규칙 · 입력 불변 · 짝 id, 같은 경로 편집 · 쓰기(실패 포함) 뒤 면제, `patch_file` · 다른 경로 · 절대 경로, 오류 · 부분 읽기 머리말 · 범위 인자 · 4 KB 미만 · 다른 내용 · 짝 없음 · 다른 도구 제외, 8턴 계산 시간, 실제 `ConversationRuntime` 에서 `trace` 수준에서만 trace-step 이 남고 요청 본문은 수준과 무관하게 같음. T1 · T1b(4): 축소 어댑터의 `lsp_*` 는 등록 · `lsp_unavailable` 그대로 · 광고 안 함, 어댑터가 있으면 6개 그대로 · 정의 객체 비공유, `disabledTools` 필터 · 목적별 조합 · 비면 목적 목록 유지 · 정확 비교, 실제 런타임 요청 `tools` 에서 빠지고 실행은 거부. 수정 전 실패: N-1 8건 중 6건을 HEAD 빌드 JS 로 확인(회귀 · 시간 2건은 수정 전에도 통과가 정상), 그림자 · T1 · T1b 는 새 함수 · 인자라 수정 전에는 성립하지 않는다.
- `test/qa1106-h.test.ts` — 묶음 H(2026-11-06). 검증 판정: 출력 전체 · 마지막 줄의 `pass`(CRLF, 여러 줄 객체), 종료 코드 실패 우선, 판정이 아닌 글자(문장 속, 중간 줄, 문자열 값, 배열, 중첩, 깨진 JSON)는 실패시키지 않음, 판정 없는 출력은 종전 그대로, 큰 입력 시간 상한, 실제 검증기 프로세스로 `GoalRuntime` 완료 여부. 신뢰 규칙(실제 `ToolExecutor`, EDIT): 체인 · 리다이렉션 · 치환 · 줄바꿈 · 따옴표 14종, `python -m` · `py -m` 체인, 대소문자, 단일 명령 통과, 규칙 없는 대조, 옛 규칙 파일 호환, bash 외 도구 불변. 묶음 I 에서 3건 추가: 거절한 병합(진짜 도구 · 실행기 · git 분기)이 사람의 거부로 돌아오고 추적 기록을 남기지 않음, 승인한 병합은 성공 + 경고 유지, 앞선 다른 도구의 기록은 거두지 않음.
- `test/cowork-index-lost-update.test.ts` (+2) — 묶음 H. 처음 쓰는 작업공간에서 프로세스 6개가 동시에 출발해 `init` · `createProject` 를 겹침(40회차), 잠금을 쥔 동안 `init` 이 빈 색인을 쓰지 않고 그 사이 등록된 항목을 덮지 않음.
- `test/qa1104-b.test.ts` 묶음 D(29개 추가, 2026-11-06) — 독립 검토 반영. 옛 기록의 제품 로그 복원 금지, 제품 파일 이름 · 대소문자 표, 읽기 · 지우기 · 쓰기 실패와 재시도, `realLocation` 시간 상한, 셸 기록 승인(카드 · 거절 · 목록 상한 · 승인 뒤 재계획 · CLI 비 TTY `--force` · VS2022 엔진 카드 왕복), 실제 시작 경로의 손상 안내, 끊긴 실행 안내 1회, Stop 뒤 글 실행, 드레인 중단 복귀 · 중복 없음, 이번 실행 동안 허용 · 연속 시간 초과 실제 엔진. 정규식 시간 상한은 `vs2022/ConnectCode.Vs2022.Tests/Qa1105Tests.cs` 의 `StderrMaskingCoversTheReviewTable`.
- `test/qa1104-b.test.ts` (28) — 2026-11-04 QA 묶음 B. 되돌리기(BUG-003 스캔 · 사용자 지정 로그 폴더 · 옛 기록, BUG-002 CLI · VS Code 계획 · 목표, 파일 0개 문구), BUG-001 Ponytail 세 명령 + CLI + 슬래시 재주입 회귀, BUG-004 카드 승인 · Stop, BUG-013 Stop · 회귀 2건, BUG-014 실패 · 중지 · Continue · CLI, BUG-015 status · pause · resume · 일반 대화 회귀, BUG-016 · 031 안내(한 번만, 끊긴 일 없으면 침묵), BUG-017, BUG-018. 수정 전 실패: 처음 12건은 수정 전 산출물에서, 나머지는 컴파일 산출물에서 수정만 끈 변이로 확인했다. 회귀 고정 4건은 수정 전에도 통과한다.
- `test/vs2022-host-engine-qa1105.test.ts` (10) — 2026-11-04 QA 묶음 C 엔진 계약. BUG-006 답 없는 카드(시간 초과 · 중단)는 승인되지 않음 · 채널 없으면 종전, BUG-009 빈 중단이 대기열을 비우고 사람이 친 글만 돌려줌 · 글 있는 abort-redirect 는 그대로 · 렌더러의 대기 수 · 칩 거두기 · `focusInput.restoreText`, `cannotRemember`, BUG-010 `--prompt-file` 파서 · `readPromptFile` 경계(BOM · 빈 파일 · 2MB · 상대 경로 · 없음 · 폴더 · 상한 초과 · 링크).
- `test/run-indicator-survives-midrun-error.test.ts` (+3) — 묶음 C: `focusInput.notice` 는 실행 표시를 끄지 않고 오류 카드가 아니다, 호스트 `error` 뒤 `queue running:true`, `cannotRemember` 카드의 버튼.
- **`vs2022/ConnectCode.Vs2022.Tests/Qa1105Tests.cs`:** 묶음 C. `--yes` 모드 표(BUG-006), 번들 밖을 찾지 않음 · 환경변수 · 안내(BUG-011), 실제 Node 가짜 엔진으로 32000 · 33000 · 100000자 도착 · 임시 파일 삭제 · ACL · 상한 · 시작 실패 뒤 상태(BUG-010), 방식 · `/cancel` · 배선 글자(BUG-009), stderr 고르기 · 마스킹 · 정규식 시간 상한 · `Exited` 전 도착(BUG-025), inbox 쓰기 · 낡은 메시지 · 못 읽은 지시 · 400건 경합(BUG-026), 실제 git(BUG-028). 전체 538 ok.
- `test/support/vscodeProviderHarness.ts` — `vscode` 만 스텁으로 바꾸고 진짜 `SidebarChatProvider` 를 Node 안에서 돌린다. 웹뷰 메시지는 `posted`, 알림은 `notices`. HOME 을 임시로 돌린다.
- **`desktop/test/component/pane-splitter-drag.test.tsx` (10, 패치에 포함):** 묶음 I LOW-1. 1 · 2px 떨림과 단순 클릭은 저장 폭을 건드리지 않음(좁은 창 720 유지), 3px 부터 양쪽 가장자리 모두 적용, 넘은 뒤에는 시작점 근처로 돌아와도 따름, 드래그마다 새 문턱, 다른 포인터 무시, 실제 끌기의 상한 clamp.
- **`desktop/test/unit/cowork-task-history.test.ts` (46, 패치에 포함):** 묶음 I 에서 14건 추가 — 압축이 복제한 옛 턴, 같은 지시 두 번, 앵커, 대기열 묶음, 실제 `compactMessages` 시나리오(T1 · T2 저장 + T3), 실제 capsule 결과와 `summaries` · `compactedFrom` · 옛 요약의 잘림 안내, 압축이 아닌 경우 5종(모양이 다른 필드, 글이 아닌 system 포함). 2026-11-05 자율 QA F-01 호스트. 지시 꺼내기(문서 프롬프트 · 여러 줄 · 프로젝트 지침의 같은 머리글 · 문서 지시 안의 머리글 · 시스템 프롬프트 첫 줄), 엔진 턴 거르기, 잘림(20말 경계 · 100만 자 · 압축 앵커), 없음 · 손상 · 폴더 구분, 링크 · 부모 폴더 정션 · 16MiB 초과는 읽지 않고 `permanent`, 동시 호출 하나로 공유 · 저장 뒤 호출은 공유하지 않음, `countCoworkTurnsSince`, 부수효과 없음, 런타임 경유 조회(신뢰 안 된 폴더 · 소속 · 경로 탈출).
- **`desktop/test/component/cowork-task-history.test.tsx` (23, 패치에 포함):** F-01 합치기 · 레이스 · 실패 상태(A→B→A, 프로젝트 재열기, 제안 순서, 읽는 중 전송, 실행 중 도착, 실행 뒤 중복 없음, 상한, 잘림 · 손상 · 읽기 실패 · 없음), F-02 알림. 독립 검토 후속: 턴을 남기지 못한 실행은 빼지 않음(`[u1,a1,u2,a2]`), 끝 사건 두 번, `cowork.job.cancelled` 뒤 읽지 않음, 대기 중 프로젝트 변경, 영구 실패 문구 · 다시 읽지 않음, 같은 작업에서 사건이 줄어도 알림 유지.
- **`desktop/test/unit/cowork-pane-layout.test.ts` (10, 패치에 포함):** 폭 계산 순수 함수. 저장 폭 480 이 940 에 안 들어감, 서랍이 먼저 줄어 가운데 360, 패널 최솟값 우선, 저장 폭을 늘리지 않음.
- **`desktop/test/component/cowork-pane-fit.test.tsx` (10, 패치에 포함):** `ResizeObserver` 를 흉내 낸 실제 `CoworkTab`. 나중에 연 쪽만 남음, 넓히면 복구, 사용자가 닫은 패널은 복구 안 함, 남은 패널을 닫아도 튀어나오지 않음, 자동 열기 미룸, 폭 0 무시, 저장값 불변.
- **`desktop/test/unit/agent-merge-approval-card.test.ts` (6, 패치에 포함):** 묶음 F 의 데스크톱 검증. 실제 `ToolExecutor` + `PermissionPolicy` + `DesktopInteractiveBridge`. PLAN · EDIT · MULTI-EDIT 는 `critical` 카드에서 기다리고 "항상 허용" 없음, 거부는 거부로 돌아감, RUN · AUTO 는 카드 없음.
- **`desktop/test/e2e/cowork-controls-reachable.spec.ts` (+2, 패치에 포함):** F-03 폭 1024 · 1426 · 1439 · 1440 · 900 에서 저장 · 서랍 버튼 중심점, 좁은 폭의 작업 목록 양보와 넓힐 때 복구. 저장 폭 480 / 720 으로 800 ~ 1440 에서 저장 중심점 · 편집기 폭 · 저장값 불변.
- **`desktop/test/unit/r16-fixes.test.ts` · `unit/ui-regressions.test.ts` · `component/cowork-artifact-unchanged` · `component/cowork-transmission-card` (갱신):** 앞의 둘은 오버레이 CSS 문자열 대조를 "패널을 띄우지 않는다" 로 바꿨다(닿는지는 e2e 가 좌표로 잰다). 뒤의 둘은 "이미 끝난 대화를 처음 그릴 때는 알리지 않는다"에 맞춰 사건을 나중에 넣는다.
- **`Report/qa1106-desktop/`:** `Report/qa1105-autonomous` 사본(EXE · 증거 경로만 바꿈) + `09-fix-f01.spec.ts` · `10-fix-f03.spec.ts` · `11-fix-widths.spec.ts`(저장 폭 × 창 폭 표를 실제 EXE 로) · `12-flaky-seed.spec.ts`(씨뿌리기 반복) · `13-big-file.spec.ts`(IPC 지연 · 작업 집합 · 정션). 증거 `Debug/qa-20261105-autonomous/fix/`, 옛 EXE 결과는 그 아래 `before/`, 표는 `g-widths-*.json`.
- **`test/qa1109-fb.test.ts` (7, 3차 QA FB):** 엔진 3 — BOM 정상 세션은 `loadOrCreate` · `load` · `history` · `loadById` 가 그대로 읽고 저장은 BOM 을 만들지 않음 / BOM 뒤가 깨졌으면 여전히 손상으로 원본 바이트 보관 / 읽기 전용 파일 저장이 `takeSaveRelocation` 을 남기고 다음 물러남이 앞선 대체 저장본을 `.backup.` 으로 보존. 실제 CLI 4 — tty 읽기 전용 = 경고 1회 · exit 1 · 파일 무변경, webview 읽기 전용 = `focusInput.notice` 1건(`streamEnd` 뒤) · exit 0, webview 손상 = 보관 파일 경로가 든 안내 1건, BOM 정상 세션 = 두 번째 요청에 첫 질문이 실림 · 안내 없음. `qa149-session-salvage` 의 BOM 시험은 새 계약(그대로 이어짐)으로 교체.
- **`test/qa1109-fc.test.ts` (6, 3차 QA FC · R3-006):** 스텁 모델 + 진짜 `SidebarChatProvider`. 도는 중에는 파일에 사용자 글이 없음(재현) / `preserveInFlightTurnOnShutdown` 뒤 글 1건 · 중단 표식 1건, 뒤늦은 끝 저장 뒤에도 그대로 / 재시작 뒤 다음 턴이 `user, marker, user, assistant` / 멈추지 않는 실행은 제한 시간 뒤 사본 저장 후 끝 저장이 교체 / 도는 턴 없으면 파일 불변. 종료 호출을 무력화하면 3건 실패.
- **`test/qa1109-fc-goal.test.ts` (5, 3차 QA FC · R3-005):** 엔진 3 — 도구 결과 없는 3연속 회차에서 user-gate(`progress-missing`, 연속 실패 계수는 0) / 도구 결과로 계수가 끊기고 resume 이 새로 3회를 줌 / 검토형(자동 완료 끔) 불변. 실제 `out/cli.js` + 도구 없는 스텁 2 — `/goal` · `/ralph` 가 3~6회 호출로 끝나고 stderr 에 사유. 수정 전 같은 CLI 시나리오는 40초에 135회.

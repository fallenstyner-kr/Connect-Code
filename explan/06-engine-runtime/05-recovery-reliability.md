# Engine Runtime — 복구/신뢰성 (Recovery & Reliability)

이 섹션은 LLM/도구 실행 실패를 분류하고(FailureKind), 재시도 여부·지연을 결정하며(RetryPolicy, RecoveryRecipes), phase 단위와 drive 단위 두 레벨에서 복구 시도 이력을 누적하고(RecoveryLedger, DriveRecoveryLedger), 자율 실행의 "완료" 판정을 실제 커맨드 실행과 텍스트 휴리스틱으로 검증하며(CompletionVerifier, SemanticVerifier), 과거 실행 이력을 조회하는(RunHistoryService) 8개 파일을 다룬다. `RecoveryLedger`(phase 단위)와 `DriveRecoveryLedger`(drive 전체 단위)는 서로 다른 레벨의 복구 추적이므로 혼동하지 말 것 — 전자는 하나의 plan phase가 재시도 레이어 간에 공유하는 장부이고, 후자는 CLI prompt loop나 Autopilot pipeline 전체에 걸친 부모 장부다.

### `src/engine/runtime/FailureKind.ts`

**역할**: LLM/런타임 실행 중 발생한 오류를 재시도 로직이 이해할 수 있는 종류(kind)로 분류하고, HTTP 상태·Retry-After 지연·재시도 가능 여부를 함께 뽑아내는 실패 분류기.

**주요 export**:
- (Plan 167 F-03) `FailureKind` 에 `"context_budget_exceeded"` 가 더해졌다 — 송신 전 예산 게이트가 하한으로도 창을 넘는 요청을 보내지 않았다는 뜻이며 provider 가 낸 적이 없는 코드다. `isRetryable` 은 `context_overflow` 와 함께 `false` 다(같은 본문은 같은 판정). `failureKindFromMessage` 는 문장에 `CONTEXT_BUDGET_EXCEEDED` 가 있으면 다른 어떤 정규식보다 **먼저** 이 종류로 돌려준다 — 문장 속 숫자(예: 41300 의 "413")나 낱말이 아래 overflow 정규식에 걸려 `context_overflow` 로 오분류되면 계획 루프가 재시도 대기에 들어가기 때문이다. 아래 줄의 유니온 정의는 이 값을 뺀 옛 목록이다.
- `type FailureKind = "aborted" | "timeout" | "rate_limit" | "network" | "context_overflow" | "provider" | "tool" | "permission" | "input" | "unknown"`
- `interface ClassifiedFailure { kind, message, source?, retryable, createdAt, httpStatus?, retryAfterMs? }` — 표준화된 실패 레코드.
- `classifyFailure(error: unknown, source = "runtime"): ClassifiedFailure` — 에러 메시지에서 HTTP status를 추출하고, kind를 판별하고, retryable 여부와 Retry-After를 계산해 하나의 `ClassifiedFailure`로 조립한다.
- `extractRetryAfterMs(message: string): number | undefined` — 메시지에 박힌 `[retry-after=<seconds|http-date>]` 태그를 파싱해 ms로 변환(초 단위 숫자 또는 HTTP-date 둘 다 지원, 최대 120초로 캡).
- `failureKindFromMessage(message: string | undefined, httpStatus?: number): FailureKind` — 정규식 패턴 매칭으로 kind를 결정. `timeout` → `aborted` → `context_overflow` → `rate_limit` → `network` → `permission` → `input` → `tool` → `provider`(5xx) 순서로 검사하며, 아무것도 매치하지 않으면 `unknown`.
- `extractHttpStatus(message: string): number | undefined` — 메시지에서 4xx/5xx 상태 코드를 정규식으로 추출.
- `isRetryable(kind: FailureKind, message = "", httpStatus?: number): boolean` — kind별 재시도 가능 여부.
- (QA1029 T2) `isServerUnreachable(message, httpStatus?): boolean` — 메시지 **맨 앞**의 `ProviderFetch` 문장(`Provider server not reachable at <origin>`), 또는 HTTP 상태가 **없을 때만** `ECONNREFUSED` · `ENOTFOUND` · `EAI_AGAIN` · `EHOSTUNREACH` · `ENETUNREACH` 코드(502 게이트웨이 본문의 ECONNREFUSED 는 서버가 답한 것 — 독립 검토 MEDIUM 2). `failureKindFromMessage` 는 이것을 `CONTEXT_BUDGET_EXCEEDED` 다음, 다른 모든 정규식보다 먼저 `network` 로 본다(origin 의 포트 숫자 `:41300` 의 "413" 이 overflow 로 읽히지 않게). `RetryPolicy` 와 `ConversationRuntime` 의 재시도 대기 문구가 쓴다.

**로직 설명**: `context_overflow` 매칭 정규식은 Plan 65/124를 거치며 계속 넓어졌다 — Anthropic의 "prompt is too long", OpenAI의 413, llama.cpp의 "exceed_context_size_error"/"context size", oMLX/MLX의 "prefill memory guard rejected"/"reduce context length" 등 로컬 서버마다 프롬프트 초과를 다른 문구로 보고하기 때문이다. 이 패턴들을 못 잡으면 오류가 generic `provider`로 떨어져 동일한 초대형 프롬프트를 그대로 재전송(retryable로 오분류)하게 되므로, `ConversationRuntime`의 bounded forced-compact 복구 경로로 수렴시키기 위해 `context_overflow`는 `isRetryable`에서 항상 `false`다(재시도해도 같은 오류가 반복되기 때문). `provider` 판정의 `\b5\d\d\b` 정규식은 5xx **상태 코드**만 매치하도록 단어 경계를 강제하는데, 이는 "55207" 같은 토큰 수치가 부분 문자열 "552"로 오탐되어 400 context-overflow가 재시도 가능한 provider 오류로 잘못 분류되던 버그를 막기 위함(주석에 명시). `isRetryable`은 `timeout`/`rate_limit`/`network`는 무조건 true, `provider`는 httpStatus가 5xx이거나 메시지에 "temporary/unavailable/overload/before [DONE]" 키워드가 있을 때만 true — 나머지 kind(permission/input/tool/unknown)는 전부 false.

### `src/engine/runtime/RetryPolicy.ts`

**역할**: `ClassifiedFailure`를 받아 재시도 여부·backoff 지연·rate-limit 처리 방식을 최종 결정하는 정책 클래스, 그리고 긴 rate-limit 대기를 짧은 재시도/긴 대기/예산 초과 세 갈래로 분류하는 순수 함수.

**주요 export**:
- `interface RetryDecision { retry: boolean; nextAttempt: number; message: string; delayMs?: number; rateLimitMode?: RateLimitWaitMode }`
- `type RateLimitWaitMode = "short-retry" | "long-wait" | "exceeds-max"`
- `interface RateLimitWaitDecision { mode: RateLimitWaitMode; waitMs: number; message: string }`
- `const LONG_WAIT_THRESHOLD_MS = 30000`
- `classifyRateLimitWait(retryAfterMs: number, maxWaitMs = 300000): RateLimitWaitDecision` — 서버가 요청한 대기시간을 세 구간으로 분류: `LONG_WAIT_THRESHOLD_MS`(30초) 이하는 짧은 재시도로 일반 backoff 경로에 맡기고, 그보다 길면 `waiting_rate_limit` 상태로 추적하는 "긴 대기"이며, `maxWaitMs`를 넘으면 무한정 블로킹 대신 fail-fast하는 "예산 초과".
- `class RetryPolicy`
  - `constructor(settings: RetrySettings)` — `maxAttempts`(최소 1로 클램프), `enabledForLLM`, `baseDelayMs`(기본 500 — 유한한 수가 아니어도 500. 2026-10-21 전에는 NaN 이 그대로 들어가 backoff 가 NaN, 즉 대기 없음이 됐다)를 로드.
  - `decide(failure: ClassifiedFailure, currentAttempt: number, hadOutput: boolean): RetryDecision` — 재시도 여부를 최종 결정.
- (QA1029 T2) `UNREACHABLE_MAX_ATTEMPTS = 3` · `UNREACHABLE_MAX_DELAY_MS = 1000` · `TIMEOUT_MAX_ATTEMPTS = 3` — 실패 종류별 총 시도 상한. 게이트 ④의 상한은 이제 `cap` 이다: 닿지 못한 서버는 `min(maxAttempts, 3)`(대기 1초 이하), HTTP 상태가 없는 `timeout` 은 `min(maxAttempts, 3)`(504 Gateway Timeout 은 아님. 한 번이 사용자가 정한 제한만큼 걸리므로 — 런타임의 첫 토큰 · 유휴 중단 복구 상한 2회와 같은 수), 5xx · 429 · 그 밖은 `retry.maxAttempts` 그대로(지수 대기 30초 캡 · Retry-After 존중). 결정의 `message` 분모와 `maxAttempts` 필드도 `cap` 이라 화면의 "재시도 n/N" 이 실제 상한과 같다.

**로직 설명**: `decide()`는 순서대로 게이트를 통과해야만 재시도가 승인된다 — ① `enabledForLLM` 설정이 꺼져 있으면 무조건 거부, ② `hadOutput`(이미 스트리밍으로 부분 응답을 냈으면) 무조건 거부(재시도 시 중복 텍스트/도구 호출이 생기는 것을 막기 위해), ③ `failure.retryable`이 false면 거부, ④ `nextAttempt`가 `maxAttempts`를 넘으면 예산 소진으로 거부, ⑤ rate-limit 대기가 `exceeds-max`이면 거부. 모든 게이트를 통과하면 `baseDelayMs * 2^(currentAttempt-1)`의 exponential backoff(30초 캡)를 계산하고, 서버가 `retryAfterMs`(Retry-After)를 지정했으면 backoff와 서버 지정값 중 **더 큰 값**을 채택한다 — 이는 서버의 rate-limit 창보다 먼저 재시도해 재시도 예산을 확정적으로 실패할 요청에 낭비하지 않기 위함(M-02 코멘트).

### `src/engine/runtime/RecoveryRecipes.ts`

**역할**: `ClassifiedFailure`의 kind별로 사용자에게 보여줄 한 줄짜리 복구 안내 문구를 매핑하는 순수 조회 함수.

**주요 export**:
- `interface RecoveryRecipe { tool?: string; errorSummary: string }`
- `recoveryRecipeForFailure(failure: ClassifiedFailure): RecoveryRecipe` — `timeout`/`rate_limit`/`network`/`provider`/`permission`/`input` 6개 kind에 대해 고정된 안내 문구를 반환하고, 나머지는 원본 `failure.message`를 그대로 사용.

**로직 설명**: switch 하나로 이루어진 얇은 표현(presentation) 계층 — kind별로 "재시도가 도움될 수 있다", "권한 승인이 필요하다" 같은 행동 지침 문장으로 원인을 번역한다. `tool` 필드는 인터페이스에 선언되어 있지만 어떤 case에서도 채워지지 않아 현재는 항상 `undefined`다.

### `src/engine/runtime/RecoveryLedger.ts`

**역할**: `PlanOrchestrator`가 관리하는 **하나의 phase**에 대해, 그 phase를 재시도할 수 있는 여러 레이어(런타임 continuation, no-tool retry, recoverable auto-retry)가 공유하는 phase 단위 복구 상태를 추적한다. 한 레이어가 이미 시도한 것을 다른 레이어가 모른 채 다시 재시도하는 것을 막기 위한 공유 장부.

**주요 export**:
- `interface PhaseRecoveryState { driveAttempt: number; providerAttempts: number; continuationAttempts: number; identicalNoProgressCount: number; lastFailureFingerprint?: string; firstFailureAt?: string; lastProgressAt?: string }`
- `failureFingerprint(diagnostic: RuntimeAttemptDiagnostic | undefined): string | undefined` — `providerId:effectiveModel:failureKind:deadlineStage` 형태의 redacted 지문(엔드포인트/API 키는 포함하지 않음). `diagnostic.failureKind`가 없으면(즉 실패로 분류된 시도가 아니면) `undefined`.
- `recordPhaseRecoveryAttempt(state: PhaseRecoveryState | undefined, input: { providerAttempts: number; continuationAttempts: number; madeProgress: boolean; fingerprint?: string }): PhaseRecoveryState` — 한 번의 drive(`step()` 호출 1회, 그 안의 모든 continuation/no-tool retry 포함) 종료 후 장부를 갱신해 새 상태를 반환.

**로직 설명**: `madeProgress=true`(비어있지 않은 텍스트, 도구 활동, 성공적 종료 등 진전 신호 중 하나)면 무진전 스트릭(`identicalNoProgressCount`)을 0으로 리셋하고 `lastFailureFingerprint`를 지운다. `madeProgress=false`인 경우 새 `fingerprint`가 직전 실패와 **동일할 때만** 스트릭을 증가시키고, 다르면 1로 리셋한다 — 즉 "같은 원인으로 계속 실패"와 "매번 다른 이유로 실패"를 구분해 전자만 반복 카운트를 쌓는다. `firstFailureAt`은 최초 실패 시 한 번만 채워지고 이후로는 보존된다(진전이 있기 전까지). 이 구조체는 옵셔널/하위 호환 설계 — `PhaseRecord`에 `recovery` 필드가 없는(즉 `state`가 `undefined`인) phase에서도 `recordPhaseRecoveryAttempt`가 옵셔널 체이닝으로 안전하게 새 상태를 만들어내므로 기존 phase 레코드와 완전히 동일하게 동작한다.

### `src/engine/runtime/DriveRecoveryLedger.ts`

**역할**: `RecoveryLedger`가 phase 하나만 보는 것과 달리, CLI prompt loop나 Autopilot pipeline 같은 **drive 전체**(최초 실행 + auto-continue + verifier 재시도 + phase/router 재시도)에 걸친 복구 신호를 9개 카운터로 한곳에 누적하는 부모 장부. 여러 재시도 루프가 서로의 소비량을 모른 채 같은 근본 원인을 독립적으로 계속 재구동하는 것을 막기 위한 상위 계측 계층이며, §6.4 rollout 방침에 따라 기본은 SHADOW 모드(카운트만 하고 절대 차단하지 않음)다.

**주요 export**:
- `type DriveRecoveryKind = "providerRequests" | "idleAborts" | "networkRetries" | "toolProtocolRepairs" | "continuations" | "noToolRetries" | "phaseRetries" | "verificationRetries" | "routerCandidates"`
- `const DRIVE_RECOVERY_KINDS: readonly DriveRecoveryKind[]`
- `type DriveRecoveryBudget = Partial<Record<DriveRecoveryKind, number>>` / `type DriveRecoveryCounts = Record<DriveRecoveryKind, number>`
- `class DriveRecoveryLedger`
  - `constructor(mode: "shadow" | "enforce" = "shadow", budget: DriveRecoveryBudget = {})`
  - `record(kind: DriveRecoveryKind, n = 1): void` — `n<=0`이면 무시하고, 그 외엔 카운터에 누적.
  - `get(kind: DriveRecoveryKind): number`
  - `remaining(kind: DriveRecoveryKind): number | undefined` — 그 kind에 cap이 설정되지 않았으면 `undefined`, 있으면 `max(0, cap - count)`.
  - `exhausted(kind: DriveRecoveryKind): boolean` — `mode !== "enforce"`이면 항상 `false`; enforce 모드에서만 cap 도달 여부를 검사.
  - `anyExhausted(): boolean` — 설정된 예산 중 하나라도 소진되었는지(enforce 모드에서만 의미 있음).
  - `snapshot(): DriveRecoveryCounts` — 카운터의 얕은 복사본.
  - `breakdown(): string` — 0보다 큰 카운터만 `kind=n` 형태로 공백 구분 join. 아무것도 기록되지 않았으면 빈 문자열(호출자가 "복구가 전혀 필요 없었던 drive"는 로깅을 건너뛸 수 있게).
- `recordDriveRun(ledger: DriveRecoveryLedger, summary: RuntimeSummary): void` — 완료된 run 하나의 `summary.diagnostic`을 장부에 접어 넣는 헬퍼.

**로직 설명**: `recordDriveRun`은 모든 run을 최소 `providerRequests=1`로 계산하고(diagnostic의 실제 `providerAttempts`가 더 크면 그 값을 사용), `toolProtocolRepairs`/`routerCandidates`는 diagnostic에 기록된 값을 그대로 더한 뒤, `diagnostic.failureKind`에 따라 `timeout`→`idleAborts`, `network`→`networkRetries`, `no-tool`/`empty`→`noToolRetries` 버킷에 1을 추가한다. diagnostic이 그 run의 **마지막 시도**만 반영하는 스냅샷이므로 이는 "근사(approximate) shadow 회계"라고 주석에 명시되어 있다 — 정확한 전수 회계가 아니라 §6.4 사전 데이터 수집에 충분한 수준. `phaseRetries`/`verificationRetries`는 `recordDriveRun`을 거치지 않고 `PlanOrchestrator`(실제 phase 재시도 시점)와 completion verifier 재시도 지점에서 각각 `ledger.record()`로 직접 기록된다(이 파일 자체에는 그 호출부가 없고, `code-map.md`에 따르면 `PlanOrchestratorOptions.driveLedger`를 통해 관통시켜 배선됨). CLI(`CliHarness`)와 VSIX(`SidebarChatProvider`)는 각각 drive 시작 시 새 shadow ledger를 만들어 main run·auto-continue·verifier·phase 재시도를 이 장부 하나로 fold하고, drive 종료 시 `breakdown()` 결과를 실행 로그(`drive-recovery`)에 남긴다. enforce 모드+budget 적용 자체는 코드상 이미 동작하지만, 실제 프로덕션 배선은 shadow 전용이며 enforce로 전환하는 것은 이 클래스의 소비자 쪽 결정이다(§6.4 정책상 "shadow 데이터로 안전한 cap이 확인된 뒤"로 보류 중).

### `src/engine/runtime/CompletionVerifier.ts`

**역할**: 자율 실행(Plan/Goal) phase의 완료 판정을 위해 설정된 검증 커맨드(테스트 러너 등)를 실제 프로세스로 실행하고, 그 출력에서 pass/fail 카운트를 구조적으로 파싱하는 완료 검증기. `CompletionVerifier`와 `SemanticVerifier`는 둘 다 "완료" 판정을 함부로 승인하지 않는 가드 — 이 파일은 **실제 커맨드를 실행해 얻은 숫자**(exit code, failed/passed count)로 판정하고, no-regression 모드에서는 실행 전 baseline과 비교해 "실패 수가 늘지 않았는가"를 완료 조건으로 삼는다.

**주요 export**:
- `interface StructuredTestSummary { runner: "pytest" | "jest" | "go" | "node" | "unknown"; failed?: number; passed?: number }`
- `interface CompletionVerificationSnapshot { command: string; failed?: number; passed?: number; exitOk: boolean; output: string; runnable: boolean }`
- `interface CompletionVerificationResult extends CompletionVerificationSnapshot { configured: boolean; ok: boolean; summary: StructuredTestSummary }`
- `detectCanonicalCommand(workspaceRoot: string, configuredCommand?: string): string | undefined` — 명시된 커맨드가 있으면 그것을 우선 사용하고, 없으면 `package.json`의 `scripts.test`(있으면 `"npm test"`) → pytest 설정 파일(`pytest.ini`/`pyproject.toml`/`setup.cfg`)+`.py` 파일 존재 시 `python -m pytest <testsDir>` → `Cargo.toml` 존재 시 `cargo test` → `go.mod` 존재 시 `go test ./...` 순으로 자동 감지. 아무것도 못 찾으면 `undefined`.
- `captureCompletionBaseline(settings, workspaceRoot, maxOutputBytes = 4000): Promise<CompletionVerificationSnapshot | undefined>` — `mode === "no-regression"`일 때만 작업 시작 전 baseline 스냅샷을 찍는다.
- `runConfiguredCompletionVerifier(settings, workspaceRoot, baseline?, maxOutputBytes = 4000, signal?): Promise<CompletionVerificationResult>` — 커맨드를 감지해 실행한 뒤, no-regression 모드이고 baseline이 같은 command로 찍혔으면 실패 수를 비교해 `ok`를 재계산한다.
- `runCompletionVerifier(command, workspaceRoot, settings, maxOutputBytes = 4000, signal?): Promise<CompletionVerificationResult>` — 실제 프로세스 실행 담당(shell-free 토큰화 후 `execFile`), soft timeout(프로세스 트리 kill) + hard deadline(그래도 안 죽으면 강제 정착) + `AbortSignal` 배선(Stop 시 즉시 kill)까지 갖춘 유계 실행기.
- `parseStructuredTestSummary(output: string, command = ""): StructuredTestSummary` — pytest/jest(vitest 포함)/go test/node `--test` 4개 러너의 출력 패턴에서 pass/fail 수를 정규식으로 추출.
- `normalizeVerifierCommand(command?: string): string` — 공백 정규화 + 소문자화(커맨드 동일성 비교용).

**로직 설명**: `runCompletionVerifier`가 이 파일의 핵심 — 반환 Promise 내부의 `finish()`가 `settled` 플래그로 한 번만 resolve되도록 가드하며, 정상 종료 콜백/soft timeout/hard deadline/abort 4가지 경로 모두 `finish`를 호출할 수 있다. `settings.timeoutMs`가 지나면 soft timeout이 `killProcessTree`로 프로세스 트리를 죽이려 시도하고, 그로부터 `VERIFIER_HARD_DEADLINE_GRACE_MS`(10초) 뒤에도 프로세스가 죽지 않으면 hard deadline이 무조건 실패 결과로 정착시킨다(Windows에서는 `killWindowsDescendants`로 CIM ppid 스냅샷 기반 한 번 더 시도 — 직접 자식이 트리킬 전에 이미 죽고 손자 프로세스가 파이프를 쥔 채 살아남는 경우를 커버). `AbortSignal`(Stop 버튼/Ctrl+C)이 오면 `onAbort`가 즉시 kill을 시도하고 3초 grace 후 강제 정착한다 — 자율 goal/plan 루프에서 검증기가 반복 실행되므로, Stop 이후에도 검증기가 좀비 프로세스로 남거나 전체 커맨드 타임아웃만큼 대기하는 것을 막는 목적(Plan 117 F-04). 결과의 `ok`는 `failed`가 파싱되었으면 `failed === 0 && exitOk`, 파싱되지 않았으면 `exitOk`만 본다. no-regression 모드는 baseline이 **같은 command**로 찍혔을 때만 비교하며, 실패 수가 늘었으면 output에 회귀 메시지를 덧붙이고 `ok`를 `false`로 덮어쓴다 — "완전히 통과"가 아니라 "이전보다 나빠지지 않았음"을 완료 조건으로 인정하는 설계다.

### `src/engine/runtime/SemanticVerifier.ts`

**역할**: `CompletionVerifier`가 실행한 검증 커맨드의 **원문 출력**을 정규식 키워드 매칭으로 훑어, 구조적 파싱(`StructuredTestSummary`)이 실패하거나 지원하지 않는 러너에 대해서도 pass/fail 신호와 신뢰도(confidence)를 함께 판정하는 경량 휴리스틱 보조 검증기.

**주요 export**:
- `interface SemanticVerifierInput { exitOk: boolean; output: string }`
- `interface SemanticVerifierResult { ok: boolean; confidence: number; reason: string }`
- `evaluateVerifierOutput(input: SemanticVerifierInput): SemanticVerifierResult` — `exitOk=false`면 즉시 실패(confidence 0.95)로 확정. 그 외에는 실패 키워드(`fail(?:ed|ure)?|error|exception|traceback|assertion|timed out|refused`)와 성공 키워드(`pass(?:ed)?|success|ok|completed|all tests passed`)의 매치 횟수를 세어 판정한다.

**로직 설명**: 실패 키워드만 있으면 실패로 판정하되 신뢰도는 매치 수에 비례해 0.65~0.95(최대 4회까지만 반영), 성공 키워드만 있으면 성공으로 0.75~0.95. 둘 다 있으면(`successHits>0 && failureHits>0`) 매치 수가 더 많은 쪽을 채택하되, `margin = |successHits - failureHits| / (successHits + failureHits)`로 신뢰도를 0.5~0.8 사이에서 조정한다 — margin이 0에 가까울수록(팽팽하게 섞여 있을수록) 신뢰도가 0.55에 가까워지고, 한쪽이 압도적일수록 0.8에 근접한다. 아무 키워드도 매치하지 않으면 `exitOk`만 신뢰해 성공으로 판정(confidence 0.6). 즉 "출력이 애매하게 섞여 있으면 확신을 낮추라"는 설계 의도가 신뢰도 계산 전체에 일관되게 반영되어 있다.

### `src/engine/runtime/RunHistoryService.ts`

**역할**: "run X에 무슨 일이 있었나 / 마지막 run은 어땠나"라는 질문에 답하기 위한 단일 조회 계층. memory.md의 상세 로그+rollup 압축 참조를 파싱하고, 아직 보존 기간(기본 7일) 내인 실행 로그 JSONL로 보강하며, 그마저 없으면 `last-run.json` 연속성 체크포인트로 폴백한다. `run_log_lookup` 도구와 `RunHistoryContextHook`이 이 서비스를 공유해 각자 memory.md 정규식을 재발명하지 않는다.

**주요 export**:
- `interface RunHistoryTimelineEntry { ts: string; kind: string; name?: string; status?: string; summary?: string }`
- `interface RunHistoryDigest { runId, sessionId?, source: "memory" | "memory+log" | "checkpoint" | "not-found", completeness: "full" | "summary-only" | "partial" | "not-found", startedAt?, finishedAt?, stopReason?, promptPreview?, resultPreview?, error?, toolCounts?, logFiles?, timeline?, note? }` — `completeness`는 "이 digest가 얼마나 완전한 그림인지"를 명시해, 호출자가 `summary-only`/`partial`을 `full`처럼 취급하지 않게 하는 Plan 115 R-9 불확실성 레이어.
- `interface RunHistoryLookupOptions { workspaceRoot, memoryPath, runId?, wantLast?, sessionId?, excludeRunId?, maxTimelineEntries? }`
- `lookupRun(opts: RunHistoryLookupOptions): Promise<RunHistoryDigest>` — 단일 조회 진입점.
- `redactDigest(digest: RunHistoryDigest, maxFieldBytes = 800): RunHistoryDigest` — 자유 텍스트 필드(promptPreview/resultPreview/error/note/timeline의 summary)를 `redactLogSecrets`로 마스킹하고 길이를 캡.

**로직 설명**: 내부 `parseMemoryRecords`가 memory.md를 두 구획으로 나눠 파싱한다 — `<!-- BEGIN/END AUTO LOG -->` 안의 상세 레코드(날짜 헤딩 `## YYYY-MM-DD` → `### HH:MM:SS - runId` 헤더 → `- **Field:** value` 라인들, 그중 `Logs` 필드에서 세션 ID와 로그 파일 목록까지 추출)와, `<!-- BEGIN/END ROLLUP -->` 안의 압축된 `runId(stopReason)` 참조 맵(오래된 run은 상세 정보가 rollup으로 축약되어 stopReason만 남는다). `lookupRun`은 `runId`가 지정되면 상세 레코드에서 먼저 찾고, 없으면 rollup map에서 stopReason만이라도 반환한다(completeness=`"partial"`, "상세 로그가 만료되었을 수 있다"는 note 포함). `wantLast=true`면 날짜+시간 내림차순으로 정렬한 뒤 (`sessionId` 필터가 있으면 그 세션의 최신을, 없으면 전체 최신을) 선택하며, memory.md에 레코드가 전혀 없으면 `ExecutionLogStore.readLastRun()`의 연속성 체크포인트로 폴백한다 — 이는 정상 종료가 memory.md 기록 전에 중단되어 아무 레코드도 남기지 못한 run을 커버하기 위함. `buildTimeline`은 JSONL에서 앞쪽(`headCount = min(5, ceil(maxEntries/4))`)과 뒤쪽을 우선 추출해 "무엇을 시작했는지"와 "어떻게 끝났는지"를 모두 보여주면서, 보통 반복적인 중간 구간은 생략하는 방식으로 bounded 타임라인을 만든다.

## Plan 130 §12 — `request_incompatible` 실패 종류 (v8.3.9, `FailureKind.ts`)

- `type FailureKind`에 `request_incompatible` 추가 — 결정적이고 재시도 불가한 request-shape 거부(예: thinking/reasoning mode 서버가 forced `tool_choice`를 거부). generic `tool`(실행 실패)이나 재시도 가능한 `provider`(일시 장애)와 구분해, 상위 plan loop가 원인을 보존한 채 retry-later로 pause하도록 한다.
- `function isForcedToolChoiceThinkingIncompatibility(message?): boolean` — 오류 메시지가 `tool_choice`·(`thinking mode`/`thinking is enabled`/`reasoning mode`/`reasoning is enabled`)·(`required`/`object`) 세 요소를 모두 포함할 때만 true. 좁게 매칭해 무관한 400을 오탐하지 않으며, `OpenAICompatProvider`의 1회 downgrade 판정과 서명을 공유한다.
- `failureKindFromMessage`가 이 서명을 `/tool/i` 규칙보다 **먼저** 판정한다 — 오류 문자열에 `tool_choice`가 있어 그대로 두면 generic `tool`로 오분류되기 때문. `isRetryable`은 `request_incompatible`을 재시도 대상 4종(timeout/rate_limit/network/5xx provider)에 포함하지 않아 기본 `false`.

# Runtime stability hardening (2026-08-02)

## Scope

This document records the Windows GUI runtime-safety boundary added after the
runtime stability audit. The goal is to settle callers, retain a usable UI, and
prevent a late completion from corrupting a newer operation. A deadline cannot
interrupt an arbitrary OS filesystem call; where that is true the caller must
either keep the operation isolated or refuse a conflicting next operation.

## Common deadline primitive

`src/engine/runtime/OperationDeadline.ts`

- `withOperationDeadline({ stage, timeoutMs, signal, onTimeout }, work)` links
  the caller signal to a new `AbortController`, rejects with the typed
  `OperationDeadlineError` on expiry, and observes late work rejections.
- Parent cancellation preserves `signal.reason`; it is not reclassified as a
  timeout.
- Used for finite renderer, storage-read, tool-stage, startup, and shutdown
  operations. Persistent atomic writes are not blindly raced unless late write
  completion is harmless.

## Runtime and tool execution

`ConversationRuntime.run()` adds two independent limits:

- `runtime.absoluteProviderAttemptTimeoutMs` (default 30 minutes, clamped
  1 minute–2 hours) stops a stream that keeps producing tiny valid deltas.
- `runtime.maxRunDurationMs` (default 4 hours, clamped 5 minutes–24 hours)
  bounds the entire run. If non-cooperative work remains after this deadline,
  `overdueRunDrain` blocks a conflicting new run on the same runtime until the
  old work settles, preventing late session mutations from overwriting newer
  state.

`ToolExecutor` applies stage deadlines to planning, trust checks, hooks,
mutation snapshots, checkpoints, and post-hooks. Required security stages
fail closed; optional diagnostic/checkpoint stages emit a status and degrade
without hiding the timeout.

## Desktop process and UI

- `agent/main.ts` sends a 10-second `agent.heartbeat` with a secret-free
  runtime activity snapshot, handles SIGINT/SIGTERM cooperatively, and exits
  after a fatal unhandled failure without writing to a possibly closed pipe.
- `AgentProcessSupervisor` declares ready only after `agent.status=ready`,
  recycles a missing 30-second handshake or heartbeat, and recycles after
  three consecutive IPC request timeouts. Generation guards prevent an old
  child exit from clearing a replacement's heartbeat timer.
- `DesktopAgentRuntime` bounds session loading, attachment-context construction
  and session persistence. Attachment failures omit context with a safe
  user-facing message rather than exposing local filesystem details.
- `AgentChat` coalesces output deltas per animation frame and flushes terminal
  events first, reducing React/layout pressure while preserving ordered text.
- `main.ts` has a caught bootstrap/fatal boundary and bounded shutdown stages
  for scheduler, terminal, agent, and editor stash.

## Cowork, subprocesses, and scheduling

- `SchedulerService` has single-flight ticking, active execution tracking and
  immediate cooperative cancellation. `IpcRouter` maps scheduled executions to
  their run IDs and cancels them on the scheduler deadline/cancel path.
- PDF/image export stages use linked deadlines and destroy hidden Chromium
  windows after cancel/timeout. Core export atomic stages are bounded where
  late completion is isolated; terminal job retention is capped.
- `StandaloneLspAdapter` caps headers/frames/buffer, retains a bounded stderr
  tail, and retires the server after a request timeout or malformed frame.
- `McpStdioTransport` quarantines a process after timeout, rejects all pending
  calls, and uses a TDZ-safe terminate grace timer.
- `SubagentRunner`, `WorkerHeartbeat`, and `RunAdmissionCoordinator` use
  single-flight interval work; SubagentRunner has an independent wall timer so
  a stuck probe cannot disable abandonment.
- `CoworkProjectRepository.create()` atomically reserves the project directory
  with non-recursive `mkdir` and caps collisions at 1,000 attempts; this avoids
  both an unbounded collision loop and an exists-to-create race.
- `UpdateService` serializes event-driven checks and returns `error` after a
  60-second missing-event watchdog; changing channels does not duplicate
  updater listeners.

## Verification

## 2026-08-03 follow-up implementation

- `src/engine/runtime/StreamWriteDeadline.ts` bounds child/stdin writes and provides a shutdown-safe diagnostic sink. MCP stdio notifications now quarantine a server when the write callback errors or exceeds 15 seconds.
- `desktop/src/agent/StandaloneLspAdapter.ts` awaits document notifications, bounds initialize/exit/response writes, listens for stdin errors, and retires a server on a late write failure.
- `src/providers/ProviderRequestCoordinator.ts` gives the opt-in local serialization lane a bounded wait (the active profile request timeout is passed by `ProviderFactory`).
- `desktop/src/main/SchedulerService.ts` rejects new mutations after dispose, caps queued mutations, bounds each mutation and execution, tracks active abort controllers, cancels active work on delete/quit, and logs previously silent tick/arm failures.
- `src/engine/runtime/BackgroundTaskQueue.ts` caps the FIFO backlog, rejects work after dispose/full, exposes stopping state, and provides bounded drain. `BackgroundWorker` persists queue-full tasks as failed instead of leaving them pending forever.
- `desktop/src/main/WorkspaceFileWatcher.ts` bounds file reads and observes debounced evaluation failures. `RuntimeController` bounds control-file polling, aborts the active poll on stop, and uses safe diagnostics writes.
- `desktop/src/main/TerminalService.ts` converts PTY write failures into a typed error and logs the session id without allowing an EPIPE to escape the IPC boundary.
- `src/engine/runtime/StreamWriteDeadline.ts` now clamps invalid/non-finite write deadlines to a finite 1 ms–10 minute range. This prevents a malformed setting from creating an unbounded timer or an accidental `NaN` immediate timeout.
- `desktop/src/main/SchedulerService.ts` retains the actual mutation promise in the per-workspace queue after the caller deadline expires. A timed-out IPC request therefore cannot release the queue while its filesystem mutation is still running; cancellation intent is persisted as a terminal `cancelled` result and does not enter retry.
- `desktop/src/main/IpcRouter.ts` races scheduled-run terminal observation against the caller abort signal, removes the terminal waiter/timer/listener in every path, and forwards cancellation before and after a run id is allocated.
- `src/providers/ProviderRequestCoordinator.ts` preserves an active lane state during reset so a late stream release cannot create an overlapping replacement slot.
- `src/engine/runtime/RuntimeController.ts` and `desktop/src/main/WorkspaceFileWatcher.ts` use generation/abort guards so non-cooperative filesystem calls cannot submit stale prompts or stale file events after stop/workspace change.
- `src/engine/runtime/BackgroundTaskQueue.ts` drops queued work through durable `onDrop` callbacks and keeps a timed-out stopping singleton quarantined. `src/cli/CliHarness.ts` now invokes the queue shutdown hook in its outer `finally`, preventing delegated workers from surviving a CLI exit.
- `src/engine/mcp/McpStdioTransport.ts` verifies child identity before quarantine and sends SIGTERM before its bounded SIGKILL escalation, preventing an old child callback from retiring a replacement process.
- `src/engine/mcp/McpStdioTransport.ts` also ignores a delayed write callback once that request has already received a response; only a still-pending request can retire the child.
- `desktop/src/main/IpcRouter.ts` handles an already-aborted signal during waiter listener installation, closing the abort/listener race before the four-hour terminal fallback can be armed.
- `desktop/src/main/SchedulerService.ts` marks every `inFlight` schedule (including the pre-`assertTarget` phase) on shutdown and project deletion, aborts its controller, and only sends agent cancellation once an execution record exists.
- `src/engine/runtime/RuntimeController.ts` starts control-file draining inside `withOperationDeadline` with the deadline-owned signal, while retaining the physical-drain owner until the underlying filesystem promise settles. This gives both cooperative abort propagation and no-overlap late-completion safety.
- `src/engine/runtime/BackgroundTaskQueue.ts` exposes `disposeAllBackgroundTaskQueues`; `desktop/src/agent/DesktopAgentRuntime.ts` invokes it during utility-process shutdown, and the CLI continues to drain its workspace queue in the outer `finally`.
- Runtime diagnostics in SafeFetch, MemoryRecorder, SecondBrain hooks, OpenKB compilation, SidebarChatProvider, OAuth, and slash-command reporting now use `safeDiagnosticWrite` so a closed stderr pipe cannot become an uncaught shutdown exception.

- `npm run typecheck`
- `npm run desktop:typecheck`
- `npm run compile`
- `node --test out/test/operation-deadline.test.js out/test/plan119.test.js`
- `npm run test:unit --workspace=desktop -- agent-supervisor scheduler-service standalone-lsp update-service`

The Node/Vitest worker processes require normal Windows execution permission
in this environment; their successful results are recorded in the completion
report.

## Final verification snapshot (2026-08-03)

- Root, Cowork core, and desktop Cowork typechecks PASS.
- `npm run cowork:test`: 101/101 PASS.
- Desktop regression gate: unit 560/560, component 64/64, contract 20/20, security 5/5 PASS.
- `git diff --check` PASS; only repository-wide LF→CRLF normalization warnings are emitted by Git on Windows.
- Packaged launch remains an environment gate: `gui:verify:launch` requires a generated Forge executable and was not run against a missing artifact.

---

## 2026-08-02 감사 후속 — 남은 6건 (F-1 ~ F-6)

`Report/runtime-stability-audit-2026-08-02.md`가 위 작업 이후에도 남아 있다고 지목한
항목들. 공통 방침은 **새 감시 계층을 세우지 않고 이미 있는 통로에 빠진 신호를 채우는
것**이다.

### F-1 승인 대기 가시화 — `src/engine/runtime/ConversationRuntime.ts`

- `run()` 스코프에 `awaitingApprovalSince: number | undefined` 추가. `emit` 클로저가
  `permission-request`에서 설정하고, **`status` 이외의 모든 이벤트**에서 해제한다.
- 짝(`permission-result`)을 신뢰하지 않는 이유: 승인이 만료되면 `PERMISSION_EXPIRED`가
  `ToolExecutor.execute()` 밖으로 throw되어 짝이 발신되지 않는다. 짝에 의존하면 플래그가
  영구히 남아 stall 감시가 남은 run 내내 꺼진다 — 메우려던 구멍보다 나쁘다.
- stall 타이머의 `if (activeToolCall)` 분기에서 승인 대기 중이면 경과 초와 대상 도구명을
  주기적으로 `status`(`updateKey: "stall"`)로 알린다. 임계값은 새 노브를 만들지 않고
  `runtime.stallWarnMs`를 따르며, 경고가 꺼져 있을 때만 `APPROVAL_WAIT_NOTICE_MS`(5초).
- **타임아웃은 줄이지 않았다.** 고친 것은 무음이지 대기 자체가 아니다.
- 계약: `test/approval-wait-visibility.test.ts` 3건. 반증 확인 — 분기를 무력화하면
  첫 번째 테스트가 실패한다.

### F-1 후속 (2026-08-24 결정 C) — 조용하지 않은데 오래 걸리는 응답

같은 stall 타이머의 **반대편 구멍**이다. 위 F-1이 "도구가 도는 동안의 무음"을 메웠고,
그 아래 두 갈래가 "백엔드 무음"을 다룬다. 어느 쪽도 **서버가 쉬지 않고 보내는 동안**은
말하지 않았다 — `lastProviderEventAt`이 매 delta마다 갱신되므로 `silentMs`가 0으로 돌아간다.

실측(11회차 R11-3): `requestTimeout: 120` 설정에서 한 번의 provider 호출이 **251초**.
그동안 화면에는 이모지만 흘렀고 경과도 상한도 아무도 말하지 않았다.

- 시도 시작 시각 `attemptWallStartedAt`을 stall 타이머보다 **먼저** 잡고,
  `absoluteAttemptStartedAt`이 그 값을 받아 쓴다 — 두 번 재면 알림이 말하는 경과와 상한이
  실제로 재는 경과와 어긋난다.
- stall 타이머의 무음 갈래들 **뒤에** `else if (warnStalls)`를 붙여
  `backend responding for Ns (attempt limit Ms)`를 낸다. 두 갈래는 배타적이다: 어느 순간이든
  스트림은 조용하거나 흐르거나 둘 중 하나다.
- `updateKey: "stall"`로 같은 카드를 갱신한다. 임계값 겸 주기는 `runtime.stallWarnMs`
  — F-1과 같은 근거로 같은 노브를 재사용한다.
- **상한은 그대로 30분이다**(`runtime.absoluteProviderAttemptTimeoutMs`, 사용자 결정).
  정당하게 오래 걸리는 작업을 죽이지 않기 위해서다. 고친 것은 무음이지 대기가 아니다 — F-1과
  같은 원칙.
- 한국어: `runtimeMessages.ts`에 규칙 한 줄. 숨은 출력용
  `backend streaming … for Ns`의 "보이는 텍스트" 짝이다.
- 계약: `test/r11-decisions.test.ts`의 C 2건. 반증 확인 — 조건을 죽이면 첫 번째만 실패하고
  "상한 기본값은 30분" 쪽은 그대로 통과한다.

### F-2 터미널 자식 종료 확인 — `desktop/src/main/TerminalService.ts`

- `dispose()`가 `void` → `Promise<void>`. 세션별 `onExit`를 기다리고,
  `TERMINAL_EXIT_WAIT_MS`(2초) 후 `SIGKILL`, `TERMINAL_KILL_GRACE_MS`(300ms) 후 종료.
- 세션들은 `Promise.allSettled`로 동시에 닫는다 — 한 셸이 종료 경로 전체를 잡지 못한다.
- 부수 효과: 호출부 `main.ts`의 `await attempt("terminal", …)` 데드라인이 **이제서야
  의미를 갖는다**(동기 함수였을 때는 무의미했다).
- 계약: `desktop/test/unit/shutdown-liveness.test.ts` 4건.

### F-3 / F-5 종료 예산·표시·미완료 기록 — `desktop/src/main/main.ts`

- `SHUTDOWN_TOTAL_BUDGET_MS`(15초)로 4단계 전체를 감싼다. 단계별 데드라인은 각각을
  묶을 뿐 합계를 묶지 않았고, 사용자가 겪는 것은 합계다(최악 30초 → 15초).
- `SHUTDOWN_NOTICE_MS`(3초) 후 창 제목에 "종료 중…" 표기. 표시가 없으면 사용자는 멈춘
  줄 알고 강제 종료하고, 그러면 stash·PTY 정리가 유실된다.
- 끝나지 않은 단계를 `unfinished[]`로 모아 파일 로그에 남긴다. `withOperationDeadline`은
  **취소하지 못하고 대기만 포기**하므로, 무엇이 아직 돌고 있었는지가 다음 실행의 유일한
  단서다.

### F-4 진행 신호 — `desktop/src/agent/DesktopAgentRuntime.ts`, `main/AgentProcessSupervisor.ts`

- `AgentHealthSnapshot`에 `progressTick`/`currentStage`/`msSinceProgress`/
  `awaitingUserSince` 추가. `forwardRuntimeEvent`(모든 런타임 이벤트의 단일 통로)가
  `markProgress()`를 호출한다.
- `currentStage`는 **도구 이름까지만** 싣는다. 인자값은 로깅 금지 대상이다.
- `awaitingUserSince`는 `DesktopInteractiveBridge.awaitingUserSince()`에서 온다 —
  승인/질문 대기는 정지가 아니라 사람 대기이며, 둘을 같게 보고하면 안 된다.
- supervisor의 `observeProgress()`가 `STALL_WARN_MS`(60초) 무진행을 **1회** 보고한다
  (`stallReported` 래치). **죽이지 않는다** — heartbeat 워치독이 이미 무응답 프로세스를
  recycle하고, 그쪽이 오탐 비용이 큰 검사다. 정지는 반대 모양(루프는 한가, 일은 정지)이고
  올바른 대응은 사용자가 보고 취소하게 두는 것(APP-012와 같은 전제).
- 계약: `desktop/test/unit/agent-stall-observation.test.ts` 8건. 그중 3건이 금지 조건
  (사용자 대기 중 침묵 / 무실행 중 침묵 / 정지로 recycle 금지).

### F-6 상호작용 타이머 unref — `desktop/src/agent/DesktopAgentRuntime.ts`

- 승인·질문 5분 타이머에 `unref()`. 사람을 기다리는 것이 프로세스 생존 이유가 되지 않는다.

### 계약 테스트 정정

`agent.heartbeat`를 `desktop/test/contract/ipc-event-contract.test.ts`의
`MAIN_ONLY_EVENTS`에 추가했다. supervisor가 소비하고 `return`하므로 렌더러에 도달하지
않으며, `IpcEventType`에 선언하면 "렌더러가 받는다"는 거짓 주장이 된다 — 이 테스트가
막으려는 drift의 반대 방향이다.

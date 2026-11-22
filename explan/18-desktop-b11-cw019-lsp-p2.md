# Desktop B-11 / CW-019 / LSP / P2 implementation map

## Native terminal (B-11)

`desktop/src/main/TerminalService.ts` is the privileged ConPTY owner. It
spawns `node-pty` with `shell:false` semantics at the native layer, a fixed
workspace cwd, an environment allow-list, four-session limit, bounded input
and output, resize, exit, and kill handling. `IpcRouter` performs the trust and
workspace checks; the renderer sees only opaque `sessionId` values and
`terminal.*` events. `TerminalPanel` is intentionally a line-oriented UI so a
future xterm renderer can replace it without changing the IPC contract.

PTY 출력은 **화면 모델**을 거친다(2026-08-23, 6회차 평가 Z-1·Z-3·Z-4).
`terminalScreen.ts`가 경계 있는 격자(cols×rows)와 스크롤백을 갖고 ANSI를 해석한다.
전에는 `<pre>`에 바이트를 그대로 이어 붙였고, 해석이 없어 `[?25l`·`[2J`·`[93m` 같은
글자가 화면에 남았다(오염 14%). ConPTY 시작 시의 빈 줄 31개 때문에 프롬프트가
처음부터 접힌 곳 아래 있었고, `cls`는 길이를 늘렸다.

| 함수 | 하는 일 |
| --- | --- |
| `createScreen(cols, rows)` | 격자·스크롤백·커서를 만든다 |
| `writeToScreen(screen, chunk)` | 청크 하나를 반영. 잘린 시퀀스는 `pending`에 남겨 다음 청크와 잇는다 |
| `resizeScreen(screen, cols, rows)` | 크기만 바꾸고 내용은 유지(셸이 다시 그린다) |
| `renderScreen(screen)` | 스크롤백+격자에서 **뒤쪽 빈 줄을 걷어낸** 문자열 |

전각 문자(한글·한자·가나·이모지)는 **칸 두 개**를 차지한다(2026-08-23). 격자의 모든
연산이 `col`을 문자열 인덱스로 쓰므로, 글자 뒤에 채우기 표식을 함께 넣어 칸 수와
인덱스를 같게 유지한다 — 그래서 `clearLineRange`·CUP 같은 나머지 코드는 바뀌지
않았다. 표식은 렌더 시점에만 걷어낸다. `ESC[?1049h/l`(대체 화면)은 갈아끼는 동안
따로 그리고 돌아올 때 주 화면을 되돌린다 — 전체 화면 TUI를 **지원하지는 않지만**
주 버퍼를 망가뜨리지도 않는다(CODE-018이 범위 밖이라고 적는 그대로).
회귀는 `terminal-screen-width.test.ts`(17건)가 잠그다.

칸은 `{ ch, sgr }` 객체다(2026-08-23, 색 추가). 속성을 **나란한 배열**로 두면
`clearLineRange`·`@`·`P`·`L`·`M` 등 스물몇 곳이 두 배열을 똑같이 고쳐야 하고 한 곳만
빠뜨려도 색이 글자와 어긋난다. 속성이 글자와 함께 다니면 그 자리가 없어지고, 인덱스
산술은 문자열일 때와 같아 연산의 모양도 바뀌지 않는다. 전각 문자의 둘째 칸은
`ch: ""`이라 이어 붙이면 저절로 사라진다.

`renderScreen()`은 **글자만** 낸다 — 색은 `renderScreenRuns()`라는 별도 출구로만
나간다. 그래서 색을 넣는 리팩터링 뒤에도 기존 테스트 40건이 한 줄도 바뀌지 않고
오라클로 남았다. 화면은 `<pre>`를 유지하고 안에 span만 깔아 `textContent`가 변하지
않게 한다(E2E 검사와 복사·붙여넣기가 그것을 읽는다). 전경색만 담고 배경색·굵기는
읽고 버리며, 256색은 앞 16색만 쓰고 나머지는 기본색으로 접는다.
색 클래스는 동적 이름이라 렌더러 클래스 정적 게이트가 보지 못한다 — 실행 확인이 대신한다.

SGR은 이제 읽는다. 사설 모드·OSC는 버린다 — 6회차 권고가 "최소한 제어열을 걷어내고 그린다,
색까지 원하면 그때"였고, 색은 `<pre>` 안에 span을 깔아야 해 DOM 구조가 바뀐다.
`TerminalPanel`은 출력이 자랄 때 **직전에 잰 `scrollHeight`** 기준으로 끝에 있었는지
판단해 따라 내려간다(Z-3). "지금 거리"나 `onScroll` 이벤트로 판단하면 각각 배치
시점과 이벤트 비동기성 때문에 틀린다 — 둘 다 실제로 틀렸다.
회귀는 `desktop/test/unit/terminal-screen.test.ts`(23건)가 잠근다.

명령 기록은 **렌더러가 갖는다**(2026-08-23, 6회차 평가 Z-2). ↑/↓는 PTY로 나가지
않고 `TerminalPanel`의 `historyRef`가 입력칸을 채운다. 전에는 `ESC[A`/`ESC[B`를
그대로 보냈는데, 셸의 줄 버퍼만 채워지고 입력칸은 비어 있어서 두 상태가 어긋났고
**다음에 친 명령이 셸 버퍼 뒤에 붙어** 엉뚱한 명령이 실행됐다(실측:
`echo MARKER-BETA` → `echo MARKER-ALPHAecho MARKER-BETA`). 줄 단위 UI라는 위 성격상
이 표면은 대화형 TUI를 어차피 다루지 못하므로, 화살표를 PTY로 보내는 것은 얻는 것
없이 오염 경로만 만들고 있었다. `Ctrl+C`(``)는 그대로 PTY로 나간다.

| 함수 | 하는 일 |
| --- | --- |
| `submit()` | 명령을 보내고, **성공한 뒤에만** 기록에 넣는다(연속 중복 1회, 상한 `MAX_HISTORY`=200) |
| `recall(-1 \| +1)` | 기록을 걷는다. 탐색 시작 시 초안을 보관하고, ↓로 끝을 넘으면 되돌린다. 가장 오래된 것에서 멈춘다 |

회귀 테스트는 `desktop/test/component/terminal-history.test.tsx`(9건)가 갖는다 —
↑/↓가 PTY로 아무것도 보내지 않을 것, ↑가 입력칸을 채울 것, 기록이 보낸 명령만
가질 것.

`node-pty` is a pinned desktop runtime dependency. `stage-native-dependencies.mjs`
copies its native payload into the desktop package and Forge unpacks it from
asar. `verify-main-externals.mjs` allows this one documented external because a
native `.node` cannot be bundled by Rollup.
The packaged launch verifier exercises that staged payload with a one-shot
ConPTY command; a clean-VM installer rehearsal and a renderer-driven IPC smoke
remain release-environment checks rather than source-level behavior claims.

## Local scheduler (CW-019)

`src/cowork/scheduler/CoworkScheduler.ts` owns the versioned model, strict
runtime manifest validation, interval/once/five-field cron validation, IANA
timezone calculation, retry bounds, and execution records. `desktop/src/main/SchedulerService.ts`
persists atomically to `.connect-code/cowork/schedules.json`, validates that the
persisted workspace/project/task still belongs to the trusted workspace, and
serializes mutations with per-workspace/schedule single-flight guards. It runs
only while the app is open, supports cancellation, run-now, explicit
approve/reject, and bounded retry, and never registers Windows Task Scheduler
or requests elevation. `auto-safe` is accepted only in a trusted workspace;
`manual` schedules pause with an approval-required record instead of silently
running unattended.

### 16회차 평가 이후 (2026-08-25 · Cowork 0.6.0)

| 함수 | 파일 | 하는 일 |
| --- | --- | --- |
| `projectFingerprint(workspace, projectId)` | `SchedulerService.ts` | 프로젝트의 `artifactId:headRevisionId:개정본수` 를 정렬해 한 문자열로. 실행 **전후**를 비교해 아무것도 만들지 않은 실행을 가려낸다. 읽기 실패는 `undefined` — 성공을 격하하지 않는다 |
| `withMutation(workspaceId, op, deadlineMs?)` | `SchedulerService.ts` | 세 번째 인자가 추가됐다. 실행을 품는 네 경로는 `EXECUTION_MUTATION_TIMEOUT_MS` 를 쓴다 |
| `scheduleErrorText(t, error, fallbackKey)` | `SchedulerPanel.tsx` | `ipcErrorCode` 로 벗긴 코드 17종을 문장으로. `CODED_METHODS` 에 예약 IPC 를 넣은 반대쪽 |
| `wallClockToUtc(wall, timeZone)` / `utcToWallClock(iso, timeZone)` | `SchedulerPanel.tsx` | `datetime-local` 의 벽시계 값 ↔ UTC 순간. DST 경계를 위해 오프셋을 두 번 잰다 |
| `compileCadence(cadence, form)` | `SchedulerPanel.tsx` | 매일/매주/매월/한 번만/직접 입력 → 저장 형식(once·interval·cron) |
| `describeCadence(t, schedule, locale)` | `SchedulerPanel.tsx` | 저장된 cron 을 "매주 월요일 오전 9:00" 으로 되읽는다. 우리가 만든 모양만 되돌리고 복잡한 식은 원문을 보인다 |
| `formatClock(hour, minute, locale)` | `SchedulerPanel.tsx` | cron 의 시·분을 그대로 표시. **`timeZone: "UTC"` 필수** — 없으면 지역 오프셋만큼 밀린다 |
| `formatMoment(iso, locale, timeZone)` | `SchedulerPanel.tsx` | 다음 실행·마지막 실행·실행 기록의 시각 표기 |

상태값이 하나 늘었다: `succeeded-empty` (끝났지만 아무것도 만들어지지 않음). `succeeded` 와
같은 종단 상태이고 일정을 다음 회차로 넘긴다.

테스트: `desktop/test/unit/r16-fixes.test.ts` (17건 — R16-1 지문 판정 3건, R16-2 배치·코드
분기 5건, R16-3 번역 2건, R16-4 요일·지역시각·시계 3건, R16-5 1건, R16-6 1건, R16-7 1건,
R16-8 마감 1건), `desktop/test/unit/scheduler-service.test.ts`,
`desktop/test/component/cowork-background-status.test.tsx`.

## Standalone LSP

`desktop/src/agent/StandaloneLspAdapter.ts` is a configured stdio JSON-RPC
adapter. It validates an explicit executable, starts it with `shell:false`,
initializes with the workspace root, bounds request timeouts, parses
Content-Length framing, responds to common server->client configuration
requests, filters returned locations/edits to `file:` URIs inside the workspace,
and sends the LSP shutdown/exit sequence before closing/rejecting pending
requests.
The host gate enables LSP only when `code.lspEnabled`, a server path, and a
trusted workspace are all present. No server is downloaded automatically.

## P2 UX

`FocusTrap` loops Tab/Shift+Tab, consumes Escape, and restores the opener for
Settings, Scheduler, and Command Palette. `CommandPalette` is globally
available via Ctrl+Shift+P with arrow/Home/End/Enter navigation and ARIA
selection state. The integrations panel edits MCP server definitions through
the registry-backed `settings.updateMany` path; strict ID/args/URL validation,
child environment allow-listing, and Windows shim argument escaping prevent
secret leakage and command injection; secrets never enter the editor.

## Final remediation notes (2026-08-01)

The scheduler-to-agent boundary is terminal-state aware. `IpcRouter` correlates
the `runId` returned by `cowork.startTask` with the main-process event relay and
keeps a bounded terminal-event cache to cover the short-run race. Scheduler
execution therefore resolves only on `run.completed`; failed/cancelled runs
reject into the configured retry/backoff policy, and a 24-hour watchdog prevents
an orphaned waiter from living forever. On the next app-open, persisted
`running` executions are converted to `SCHEDULE_INTERRUPTED` failures and fed
back through the same bounded retry policy, preventing silent loss after a
crash or user exit.

The LSP adapter uses a single-flight startup promise, rejects pending requests
on spawn error/exit, resets framing and diagnostics state on restart, registers
the pending request before writing stdin, and rejects all inbound/outbound URIs
outside the workspace. Pull diagnostics accept document reports (`uri/items`)
as well as flat items, and rename accepts both array fixtures and the standard
`WorkspaceEdit.changes` URI map. Windows `.cmd` servers are launched through
an encoded PowerShell wrapper with an explicit environment allow-list.

MCP stdio transport clamps request timeouts at construction and keeps stderr
only for main diagnostics; timeout errors do not copy stderr to the agent or
renderer. Windows shim argv is reconstructed from JSON in an encoded PowerShell
launcher and embedded quotes are escaped for Windows PowerShell 5.1 native
argument parsing. The Code tab reads `terminalEnabled` before exposing its
terminal action, keeping the settings gate and capability surface consistent.

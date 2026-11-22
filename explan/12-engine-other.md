# 엔진 기타 모듈 (Agents / Memory / Net)

이 문서는 `src/engine/agents/`(내장 sub-agent 카탈로그와 타입), `src/engine/memory/`(대화/작업 기록을 memory.md에 남기는 MemoryRecorder), `src/engine/net/`(SSRF 방지·타임아웃이 적용된 안전한 fetch 래퍼 SafeFetch)를 다룬다.

### `src/engine/agents/types.ts`

**역할**: 내장 sub-agent를 기술하는 타입 정의만 담은 파일.

**주요 export**:
- `type AgentCategory = "orchestrator" | "readonly-advisor" | "research" | "search" | "media" | "planner" | "reviewer" | "executor"`
- `interface AgentDescriptor { id, displayName, description, category: AgentCategory, readonly: boolean, delegatable: boolean, preferredModel?, systemPromptHint }`

**로직 설명**: 로직 없는 순수 타입 파일이다.

### `src/engine/agents/AgentCatalog.ts`

**역할**: 내장 sub-agent 9종의 정적 목록(`AGENT_CATALOG`)과, 설정(disabledAgentIds/overrides)을 반영해 필터링·오버라이드된 카탈로그를 조회하는 `AgentCatalog` 클래스.

**주요 export**:
- `AGENT_CATALOG: AgentDescriptor[]` — 9개 내장 에이전트: `sisyphus`(orchestrator, 쓰기 가능, 위임 불가 — 메인 오케스트레이터, todo 기반 작업 관리), `oracle`(readonly-advisor, 읽기전용 — 아키텍처 자문/코드리뷰), `librarian`(research, 읽기전용 — 멀티레포 문서 리서치), `explore`(search, 읽기전용 — 빠른 코드 탐색), `multimodal-looker`(media, 읽기전용 — 이미지/PDF 분석), `prometheus`(planner, 쓰기 가능 — `plan_decompose`로 전략 계획 수립), `metis`(planner, 쓰기 가능 — 실행 전 요구사항 분석/전략 제안), `momus`(reviewer, 읽기전용 — 계획 비평), `atlas`(executor, 쓰기 가능 — 명확한 계획에 따른 구체적 구현 실행). 각 항목은 `id`/`displayName`/`category`/`readonly`/`delegatable`/`description`/`systemPromptHint`를 갖는다(`preferredModel`은 기본값에는 없고 오버라이드로만 채워짐).
- `class AgentCatalog`
  - `constructor(private readonly agents: AgentDescriptor[] = AGENT_CATALOG)`
  - `getAll(settings?: ConnectSettings): AgentDescriptor[]` — `settings.agents.catalog.disabledAgentIds`에 없는 에이전트만, 각각 `preferredModel` 오버라이드를 적용해 반환.
  - `getById(id: string, settings?: ConnectSettings): AgentDescriptor | undefined` — 비활성화된 경우 `undefined`.
  - `getByCategory(category: AgentCategory, settings?: ConnectSettings): AgentDescriptor[]` — `getAll` 결과를 category로 필터.
  - `isDisabled(id: string, settings: ConnectSettings): boolean` — `catalog.enabled`가 false이거나 `disabledAgentIds`에 포함되면 true.

**로직 설명**: 비export(private) 메서드 `withOverride`는 `settings.agents.catalog.overrides[agent.id].preferredModel`이 있으면 그 값으로 `preferredModel`을 덮어쓴 새 객체를 반환한다(원본 배열 항목은 불변, 매번 얕은 복사). `settings`가 없으면(테스트 등) 필터링·오버라이드 없이 전체 카탈로그를 그대로 반환한다.

### `src/engine/memory/MemoryRecorder.ts`

**역할**: 한 번의 실행(run)이 끝날 때마다 `memory.md`(기본 경로) 안의 `AUTO LOG` 섹션에 실행 요약을 append하고, 오래된 일자는 `ROLLUP` 섹션으로 압축하며, 크로스 프로세스 동시쓰기를 파일 락으로 보호하는 장기 기록 시스템.

**주요 export**:
- `interface MemoryRecord { runId, startedAt, finishedAt, profileLabel, engine, model, mode, permissionMode, promptPreview, stopReason, iterations, usage?, toolCounts, steering, resultPreview, error?, sessionId?, logFiles? }` — 실행 1건의 요약. `logFiles`(Plan 115 R-1)는 실제 존재하는 실행 로그 JSONL 파일 목록으로, `undefined`(계산 안 됨)와 `[]`(계산했지만 없음)를 명확히 구분해 허위 정보를 만들지 않는다.
- `interface RecordContext { profileLabel, engine, model, mode, permissionMode, prompt, startedAt?, sessionId? }` — 실행 시작 시점에 넘기는 컨텍스트.
- `interface RecordHandle { event(event: RuntimeEvent): void; finish(summary, steering?): MemoryRecord }` — 실행 도중 이벤트를 누적하다가 종료 시 `MemoryRecord`로 마감.
- `class MemoryRecorder`
  - `constructor(private readonly filePath: string, options?: { rollupAfterDays?, maxAutoEntries?, workspaceRoot? })`
  - `observe(emitter, ctx: RecordContext): RecordHandle` — emitter의 `"event"`에 자동 구독해 handle을 채워주는 편의 메서드.
  - `createHandle(ctx: RecordContext): RecordHandle` — 구독 없이 handle만 생성(호출자가 직접 이벤트를 넘길 때 사용).
  - `append(record: MemoryRecord): Promise<void>` — **메인 쓰기 함수**(아래 로직 설명).
  - `rollupIfNeeded(today: string): Promise<void>` — append 없이 롤업만 단독으로 실행하고 싶을 때 사용.

**로직 설명**: `append()`는 먼저 `record.logFiles`가 이미 채워져 있지 않으면 `logFilesForRun(workspaceRoot, startedAt, finishedAt)`(`../runtime/ExecutionLogStore.js`)으로 실제 실행 로그 파일 경로를 계산해 채운다(허위 포인터 방지 — 실제 존재하는 로그만 가리킴). 그다음 `${filePath}.lock` 파일 락(`acquireLock`, 최대 5회(`LOCK_RETRIES`) 재시도·100ms(`LOCK_DELAY_MS`) 간격, 60초(`STALE_LOCK_MS`) 이상 오래된 락은 소유 PID가 죽었으면 `tryBreakStaleLock`이 강제로 깨뜨림)을 잡고, 락 대기 중 실패했던 이전 기록들(`drainPending`으로 `<file>.pending-<pid>-<id>.log`에서 회수)까지 합쳐 memory.md 본문에 삽입한다. 락 획득에 실패하면(계속 잡혀있으면) 기록을 즉시 디스크에 쓰지 않고 `writePending`으로 pending 파일에 남겨 다음 성공한 append가 회수하게 한다(데이터 유실 방지, stderr에 경고 출력). 문서 조립 순서는: `ensureDocument`(헤더/AUTO LOG/ROLLUP 마커가 없으면 생성) → 각 pending+신규 레코드를 `insertRecord`로 오늘 날짜(`## YYYY-MM-DD`) 섹션 맨 위에 삽입 → `updateLastModified` → `rollupIfNeeded`(기본 7일 지난 날짜 섹션을 하나의 롤업 라인으로 압축; Plan 115 R-7: 롤업되어도 `runId(stopReason)` 압축 참조를 최대 30개까지 미리보기로 나열해 오래된 run ID도 검색 가능하게 유지, 초과분은 개수만 표시) → `capAutoLogEntries`(AUTO LOG 전체 항목 수를 기본 40개(`DEFAULT_MAX_AUTO_ENTRIES`)로 상한 — 문서는 최신이 맨 앞에 오는 순서이므로 앞에서부터 `maxEntries`개만 남기고 오래된 초과분을 버림) → 마지막에 임시파일+rename으로 원자적 쓰기(`writeFileAtomic`). `formatRecord`는 각 레코드를 마크다운 불릿 목록(Profile/Mode/Prompt/Stop/Tools/Steering/Result/Logs)으로 렌더링하며, `logFiles`가 계산된 적이 있거나(`!== undefined`) `sessionId`가 있을 때만 "Logs:" 줄을 추가한다(계산 자체가 안 된 레거시 레코드는 이 줄을 아예 생략해 거짓 정보를 만들지 않음). 락 관련 헬퍼(`acquireLock`/`tryBreakStaleLock`/`processIsAlive`)는 lock 파일에 `{pid, acquiredAt}`을 적어두고, 다른 프로세스가 이미 죽었는지(`process.kill(pid, 0)`의 예외 코드로 판별)까지 확인한 뒤에만 오래된 락을 삭제한다. 이 밖에 `createRecordHandle`(이벤트 누적), `splitDaySections`/`splitEntries`(날짜·항목 단위 파싱), `insertRollup`, `preview`/`escapeInline`/`formatUsage`/`formatTools`/`formatSteering`/`isoDate`/`isoTime` 등은 모두 비export 포맷팅·파싱 헬퍼다.

### `src/engine/net/SafeFetch.ts`

**역할**: SSRF(사설 IP/루프백 접근) 방지, DNS 리바인딩 방지(DNS pinning), 요청/응답 타임아웃, 응답 바디 크기 상한을 모두 적용한 fetch 래퍼. MCP HTTP transport, web_fetch 등 외부 네트워크 호출의 공통 관문이다.

**주요 export**:
- `type SafeFetchLookup = (hostname: string) => Promise<string[]>`, `type SafeFetchImpl = (input, init?) => Promise<Response>` — 테스트에서 DNS/fetch를 주입하기 위한 타입.
- `interface SafeFetchOptions { timeoutMs?; lookup?; fetchImpl? }`
- `safeFetch(rawUrl: string, init?: RequestInit, options?: SafeFetchOptions): Promise<Response>` — **메인 export**(아래 로직 설명).
- `interface SafeFetchDnsPinningStatus { state: "active"|"unavailable"|"uninitialized"; message }`
- `safeFetchDnsPinningStatus(): Promise<SafeFetchDnsPinningStatus>` — undici `Agent` 로드 성공 여부로 DNS pinning 활성 상태를 진단.
- `UNDICI_MIN_NODE: string` / `runtimeBelowUndiciMinimum(): boolean` / `meetsMinimum(actual, minimum): boolean` — (Plan 131 CR-07 A) undici의 최소 Node를 프로그램이 **스스로 비교**할 수 있게 상수로 둔다. VSIX는 런타임에 `package.json`을 신뢰성 있게 읽을 수 없어서 상수가 필요하고, 그 상수가 거짓말하지 않도록 `scripts/verify-runtime-matrix.mjs`가 lockfile·`package.json.engines.node`·이 상수의 3자 일치를 강제한다. `safeFetchDnsPinningStatus()`는 `unavailable`일 때 호스트가 최소치 미만이면 그 사실을 메시지에 명시한다 — 선언한 `engines.vscode` 하한이 너무 낮은 것으로 밝혀져도 조용히 degrade되지 않는다. `meetsMinimum`은 `20.18.0` vs `20.18.1` 패치 경계를 구분해야 하므로 숫자 3요소 비교다(테스트용 export).
- `safeFetchRuntimeDescriptor(): string` — (Plan 131 CR-07) 위 상태를 만든 런타임을 `node <ver> [/ electron <ver>] (<platform>-<arch>)`로 보고. `unavailable`만으로는 조치할 수 없고 undici의 최소 Node가 첫 번째 용의자인데, extension host는 CLI가 아니라 번들된 Electron Node로 돈다. 두 doctor 표면이 이 줄을 pinning 상태 **바로 앞**에 출력해 둘을 함께 읽게 한다. 이 함수 자체는 보고만 하고, 최소치 판정은 `safeFetchDnsPinningStatus()`가 `UNDICI_MIN_NODE`로 수행한다(그 상수의 정확성은 주석이 아니라 `verify:runtime` 게이트가 보장).
- `readBodyWithTimeout(response: Response, timeoutMs?, signal?: AbortSignal, maxBodyBytes?): Promise<string>` — 스트리밍 바디를 타임아웃/abort/바이트 상한(기본 8MB) 하에서 문자열로 읽음.
- `parseSafeFetchUrl(rawUrl: string): URL` — http(s)만 허용, 자격증명(userinfo) 포함 URL 거부, hostname 필수.
- `resolveHostAddresses(hostname: string, resolver?): Promise<string[]>` — localhost/IP 리터럴은 즉시 반환, 그 외는 DNS 조회.
- `isBlockedNetworkAddress(address: string): boolean` — 사설/루프백/링크로컬/멀티캐스트 등 차단 대상 IPv4/IPv6 판정.

**로직 설명**: `safeFetch`의 핵심 순서는(Plan 117 F-06 이후) ① `parseSafeFetchUrl`로 URL 검증 → ② **DNS 조회 이전에** `AbortController`+타이머부터 만들어 데드라인을 선점한다(이전 버그: 컨트롤러 생성이 DNS await 이후라서 응답 없는 리졸버가 타임아웃 없이 무한 대기했음) → ③ 비export `raceAgainstSignal`로 DNS 조회(`resolveHostAddresses`)를 그 데드라인과 경합시켜, 리졸버가 멈춰도 호출자는 `timeoutMs` 안에 reject된다(백그라운드에서 조회 자체는 계속 진행될 수 있음) → ④ 조회된 모든 IP를 `isBlockedNetworkAddress`로 검사, 하나라도 차단 대상이면 throw → ⑤ undici `Agent`가 로드 가능하면(비export `loadUndiciAgentCtor`) 이미 검증한 IP로 커넥션을 고정하는 dispatcher를 만들어(비export `tryCreatePinnedDispatcher`) DNS 리바인딩(검증 시점엔 공개 IP, 연결 시점엔 사설 IP로 바뀌는 공격)을 방지 → ⑥ `redirect:"manual"`로 실제 fetch를 수행(리다이렉트를 자동으로 따라가지 않아 재검증 없는 우회를 막음). **(2026-10-24, undici GHSA-xjj6-f33q-929c — 사용자 결정 "7.30.1 갱신 + safeFetch 보강")** 요청 함수는 npm undici 를 불러올 수 있으면 **그 판의 `fetch`**(비export `undiciFetch`)다 — 응답 해석(content-encoding 디코딩)은 dispatcher 가 아니라 fetch 구현이 하므로, 예전처럼 전역(호스트 내장) fetch 에 Agent 만 넘기면 호스트 내장 undici(Node 24.15 = 7.24.4, 취약)가 디코딩해 겹친 content-encoding + 본문 전 끊김에서 프로세스가 죽었다(`test/safefetch-undici-decoding.test.ts` 가 자식 프로세스 생존으로 고정). 불러올 수 없으면 전역 fetch 로 물러서고 `safeFetchDnsPinningStatus().message` 가 "responses decoded by the host's built-in fetch" 를 함께 말한다. `safeFetchResponseDecoder()`(export) = `npm-undici` | `host-fetch` | `uninitialized` → 항상 `finally`에서 타이머 해제, abort 리스너 해제, pinned dispatcher를 graceful close(비export `closeDispatcher`, fire-and-forget)한다. undici를 불러올 수 없는 구형 Node에서는 pinning 없이 진행되며 `safeFetchDnsPinningStatus()`로 이 상태를 조회할 수 있다. `readBodyWithTimeout`은 `ReadableStream`을 청크 단위로 읽으며 타임아웃/upstream abort 시 `reader.cancel()`로 스트림을 취소하고, 타임아웃/abort는 항상 에러로 던진다; 바이트 상한 초과는 에러가 아니라 그 청크 안에서 정확히 상한까지만 디코드하고 잘라낸 문자열을 반환한다(`capExceeded` 플래그로 catch 블록에서도 정상 반환 처리). 차단 IP 판정은 비export `isBlockedIpv4`(0/10/127로 시작, 169.254(link-local), 172.16-31(private), 192.168(private), 100.64-127(CGNAT), 192.0, 198.18-19(benchmark), 224 이상(멀티캐스트/예약))와 비export `isBlockedIpv6`(`::`, `::1`, 전체-0 계열, `fe80:`(link-local), `fc`/`fd`로 시작(ULA), IPv4-매핑 주소는 내부 IPv4 규칙으로 재귀 위임)로 나뉘어 있다. DNS 조회 결과는 비export `dnsLookupAll`이 30초(`DNS_CACHE_TTL_MS`) TTL·최대 256개(`DNS_CACHE_MAX_ENTRIES`) 엔트리 캐시(`dnsCache`)로 재사용한다.

## `src/engine/runtime/workspaceFootprint.ts` (2026-08-24 신규)

이 앱이 사용자 폴더에 **남기는 것**을 사람 말로 보고한다. 두 doctor 표면이 공유한다.

| export | 내는 줄 |
| --- | --- |
| `managedGitignoreLine(root, memoryLogPath?)` | `gitignore: managed by Connect Code — .connect-code/ LOG/ memory.md` · 저장소가 아니거나 파일이 없으면 그렇게 말하고, 줄이 없으면 "다음 실행에 추가된다". 세 번째 인자는 2026-08-24 결정 D로 추가됐다 — 기억 로그 경로는 설정 가능하므로(`memory.longTerm.path`) 호출부가 넘긴다 |
| `memoryLogLine(root, settings)` | `memory log: memory.md (exists) — NOT gitignored; …` · 설정이 꺼져 있으면 꺼진 키 이름을 낸다 |
| `workspaceFootprintLines(root, settings)` | 위 둘을 순서대로. 호스트가 순서를 다시 정하지 않게 한다. 기억 로그 경로를 settings에서 뽑아 `managedGitignoreLine`에 넘긴다 |

### 2026-08-24 결정 D — `memory.md`도 관리 대상이 됐다

9회차 C-6은 "사용자 대신 결정하지 않는다"며 경고만 하기로 했고, 사용자가 그것을 뒤집었다.
`ensureRootGitignoreEntry`가 이제 세 번째 줄로 기억 로그를 넣는다.

`memoryLogLine`은 **그대로 남는다.** 관리 줄이 닿지 않는 경우가 여전히 있기 때문이다:
git 저장소가 아닌 작업공간, 첫 실행 전, 그리고 **이미 추적 중인 `memory.md`** — git은
tracked 파일에 `.gitignore`를 적용하지 않으므로 이 저장소처럼 일부러 커밋해 온 곳에서는
여전히 커밋된다. 그 사실을 말하는 것이 그 줄의 일이다.

### 왜 두 doctor가 아니라 여기인가

두 줄 다 처음에는 `CliHarness`의 doctor 안에 있었고 그것이 결함이었다.
`SlashCommandRegistry.doctorText`는 자기 줄 목록을 따로 갖고 있어 둘이 없었고, **데스크톱
앱과 VS Code 확장 사용자는 영영 못 봤다** — `.gitignore`가 조용히 편집되고 `memory.md`가
생기는 것을 겪는 사람이 정작 그 둘인데.

`OptionalFeatureStatus`가 이미 그 형태이므로(두 doctor가 같은 모듈을 부른다) 같은 자리에 뒀다.

### 재발 방지

`test/doctor-footprint-parity.test.ts`. `safeFetchDnsPinningStatus`를 부르는 파일을 doctor
출력을 조립하는 파일로 보고(두 표면 모두 그 줄을 낸다) 그 파일이 `workspaceFootprintLines`도
부르는지 확인한다. **판정을 파일 이름이 아니라 내용으로** 하는 것이 요점이다 — 세 번째
표면이 어떤 이름을 갖든 걸린다.

면제는 하나다: `SafeFetch.ts`(그 함수를 **정의**하는 파일). 사유와 함께 등재했고, 그 파일이
진단을 조립하기 시작하면 두 번째 검사가 실패한다.

읽기만 한다. 실패는 전부 "모른다"로 접힌다 — 진단 한 줄이 진단 전체를 실패시키면 안 된다.

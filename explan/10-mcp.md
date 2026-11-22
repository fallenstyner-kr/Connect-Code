# MCP (Model Context Protocol) 연동

`src/engine/mcp/`는 외부 MCP 서버(stdio/HTTP)를 설정에서 읽어 연결하고, 그 도구들을 Connect Code의 도구 레지스트리에 브리지하는 계층이다. `McpClient`가 프로토콜 클라이언트, `McpStdioTransport`/`McpHttpTransport`가 전송 구현체, `McpLifecycle`이 서버 연결의 생명주기, `McpManager`가 설정 기반 정적 상태 조회, `McpBridgeTools`가 실제 런타임 도구(`ToolImplementation`)로의 연결과 프로세스 캐싱을 담당한다.

### `src/engine/mcp/McpManager.ts`

**역할**: 설정(`ConnectSettings.integrations.mcp`)만 보고 각 MCP 서버의 정적 상태(비활성/설정됨/유효하지 않음)를 계산하는 조회 전용 클래스 — 실제 프로세스/연결은 만들지 않는다.

**주요 export**:
- `interface McpStatus { enabled: boolean; servers: Array<{id, label, enabled, status: "disabled"|"configured"|"invalid", message, bridgeTool?}> }`
- `class McpManager`
  - `constructor(private readonly settings: ConnectSettings)`
  - `status(): McpStatus` — 전체 MCP 통합이 꺼져 있으면 `{enabled:false, servers:[]}`, 켜져 있으면 서버별 상태 목록.

**로직 설명**: 비export 헬퍼 `statusForServer`가 서버 자체가 비활성이면 `"disabled"`, stdio인데 command가 없거나 http인데 url이 없으면 `"invalid"`, 그 외는 `"configured"`로 판정하고 `mcpToolName(server.id)`(McpBridgeTools.ts에서 가져옴)를 `bridgeTool`로 붙인다. 실제 연결 시도나 tool 목록 조회는 하지 않는 가벼운 상태 요약 전용 클래스다.

### `src/engine/mcp/McpClient.ts`

**역할**: transport(stdio 또는 http)를 추상화한 위에서 동작하는 MCP 프로토콜 클라이언트 — initialize/tools-list/tools-call/close 네 가지 RPC만 알면 된다.

**주요 export**:
- `interface McpTransport { request(method, params?): Promise<unknown>; close?(): Promise<void> }` — transport가 구현해야 하는 최소 계약.
- `interface McpTool { name: string; description?: string; inputSchema?: unknown }`
- `class McpClient`
  - `constructor(private readonly transport: McpTransport)`
  - `initialize(clientName = "connect-code", version = "0.0.0"): Promise<unknown>` — `initialize` RPC(`protocolVersion: "2024-11-05"`) 호출.
  - `listTools(): Promise<McpTool[]>` — `tools/list` 호출 후 결과에서 유효한 `McpTool`(이름이 문자열인 항목, `isMcpTool`로 판정) 항목만 필터링.
  - `callTool(name, args): Promise<unknown>` — `tools/call` 호출.
  - `close(): Promise<void>` — transport의 close가 있으면 위임, 없으면 즉시 resolve.

**로직 설명**: 순수 프로토콜 래퍼로, 재시도/타임아웃/프로세스 관리 등은 각 transport 구현체의 책임이다. `listTools`는 응답이 객체가 아니거나 `tools` 필드가 배열이 아니면 빈 배열을 반환하는 방어적 처리를 한다.

### `src/engine/mcp/McpHttpTransport.ts`

**역할**: HTTP(POST) 기반 MCP transport. `SafeFetch`의 `safeFetch`/`readBodyWithTimeout`을 사용해 SSRF 방지·타임아웃이 적용된 요청을 보낸다.

**주요 export**:
- `class McpHttpTransport implements McpTransport`
  - `constructor(private readonly url: string, private readonly timeoutMs?: number)`
  - `request(method, params?): Promise<unknown>` — JSON-RPC 2.0 봉투(`{jsonrpc, id, method, params}`)를 POST하고, 응답 본문을 파싱해 `result` 또는 원본을 반환. HTTP 오류거나 payload에 `error`가 있으면 throw.

**로직 설명**: 요청 ID는 인스턴스 내부 카운터(`++this.id`)로 증가시킨다. 응답 파싱(비export `parseJson`)이 실패하면 원문 텍스트를 그대로 반환해 상위에서 에러 메시지에 활용할 수 있게 한다. 자체 타임아웃 처리는 하지 않고 `safeFetch`/`readBodyWithTimeout`에 위임한다.

### `src/engine/mcp/McpLifecycle.ts`

**역할**: 설정에 정의된 MCP 서버들을 순회하며 실제로 연결(client 생성 → initialize → listTools)하고, 서버별 상태(ready/failed/invalid/disabled)와 tool 목록을 관리하는 생명주기 관리자.

**주요 export**:
- `type McpLifecycleStatus = "disabled" | "invalid" | "ready" | "failed"`
- `interface McpLifecycleServerState { id, label, status, message, tools: McpTool[] }`
- `class McpLifecycle`
  - `constructor(settings: ConnectSettings, clientVersion = "0.0.0", workspaceRoot = process.cwd())`
  - `start(): Promise<McpLifecycleServerState[]>` — 먼저 `stop()`으로 기존 연결을 정리한 뒤, 통합이 꺼져 있으면 빈 배열, 아니면 서버마다 검증 → 클라이언트 생성 → initialize → listTools 순으로 시도하고 실패 시 에러 메시지와 함께 `"failed"` 기록.
  - `status(): McpLifecycleServerState[]` — 현재까지 기록된 상태 스냅샷.
  - `call(serverId, toolName, args): Promise<unknown>` — 해당 서버 client가 준비돼 있어야 하며 없으면 throw.
  - `stop(): Promise<void>` — 모든 client를 병렬로 close(실패 무시)하고 내부 맵 초기화.

**로직 설명**: `start()`는 서버별로 독립적으로 실패를 흡수한다 — 한 서버의 initialize/listTools가 던지면 해당 client를 close 시도 후 맵에서 제거하고 `"failed"` 상태만 기록하며, 나머지 서버는 계속 진행한다. 비export `createClient`는 transport 종류에 따라 `McpHttpTransport` 또는 `McpStdioTransport`를 생성하며, `requestTimeoutMs`는 서버별 설정이 우선이고 없으면 `defaultRequestTimeoutMs`를 쓴다. 비export `validateServer`는 stdio인데 command가 없거나 http인데 url이 없으면 검증 오류 메시지를 반환해 연결 시도 자체를 건너뛰게 한다.

### `src/engine/mcp/McpStdioTransport.ts`

**역할**: 자식 프로세스를 spawn해 stdin/stdout으로 JSON-RPC 메시지를 주고받는 stdio MCP transport. Windows npx/npm 등 `.cmd` shim 실행, graceful shutdown, 요청 타임아웃을 처리한다.

**주요 export**:
- `class McpStdioTransport implements McpTransport`
  - `constructor(private readonly command: string, args: string[] = [], cwd = process.cwd(), requestTimeoutMs = 30000)`
  - `request(method, params?): Promise<unknown>` — 프로세스를 필요시 시작(`ensureStarted`)하고 JSON-RPC 메시지를 stdin에 쓴 뒤, 요청 id별 Promise로 응답을 기다린다. `requestTimeoutMs` 경과 시 stderr 마지막 256자를 힌트로 붙여 reject.
  - `close(): Promise<void>` — readline 인터페이스 종료, 대기 중인 모든 요청 reject, 자식 프로세스에 SIGTERM 후 실제 종료(`exit` 이벤트)를 최대 3초 대기하고 여전히 살아있으면 SIGKILL로 에스컬레이션(Plan 117 F-05).
  - `getStderrTail(): string` — 최근 stderr 출력(최대 2048자) 조회.

**로직 설명**: `ensureStarted`는 프로세스가 없을 때만 비export `resolveMcpLauncher`로 실제 spawn 커맨드를 계산한다 — Windows에서 `npx`/`npm`/`pnpm`/`yarn`/`bun`/`tsx`/`ts-node`/`node-gyp`(`WINDOWS_SHIM_LAUNCHERS`) 같은 `.cmd`/`.bat` shim은 `shell:false`로 직접 실행할 수 없으므로 `cmd.exe /d /s /c <command> <args...>`로 우회한다(M-08). 자식 프로세스의 `error`/`exit` 이벤트에서 `this.process`를 즉시 `undefined`로 되돌려, 죽은 프로세스에 다시 쓰기를 시도하지 않고 다음 요청이 새로 spawn하게 한다(같은 이유의 M-08 코멘트). 응답 라인은 readline의 `line` 이벤트로 받아 비export `handleLine`이 JSON 파싱 후 id로 pending Map(`PendingRequest`: resolve/reject/timer)에서 찾아 resolve/reject한다. `close()`의 종료 시퀀스는 SIGTERM → `exit` 이벤트 또는 3초 그레이스 타임아웃 중 먼저 오는 것 → (그레이스 타임아웃이면) SIGKILL 후 500ms 추가 대기 → 항상 resolve로 끝나 호출자가 무한 대기하지 않도록 보장한다.

### `src/engine/mcp/McpBridgeTools.ts`

**역할**: 설정된 MCP 서버들을 실제 `ToolImplementation`(Connect Code 런타임 도구)으로 변환하는 핵심 브리지. 모듈 스코프 캐시로 여러 런타임 실행(대화/세션) 사이에 동일 MCP 프로세스를 재사용하고, idle 상태가 되면 자동 정리한다.

**주요 export**:
- `resolveServerArgs(server: McpServerConfig, workspaceRoot: string): string[]` — 기본 제공 `filesystem` 서버(command `npx`, 기본 args 길이 2)에만 workspaceRoot를 추가 인자로 append(사용자가 이미 커스텀 경로를 넣었으면 건드리지 않음).
- `createMcpBridgeTools(settings: ConnectSettings, workspaceRoot = process.cwd()): ToolImplementation[]` — **메인 export**. mcp 통합이 꺼져 있으면 빈 배열. 활성 서버마다 `mcp_<id>_call` 도구 스펙을 만들고, 실행 시 캐시된 `McpLifecycle`을 얻어 `tool`/`input`을 그 서버로 전달한다.
- `extractMcpToolError(result: unknown): string | undefined` — MCP `CallToolResult`가 `isError:true`이면 그 안의 텍스트 content를 이어붙여(최대 2000자) 반환하고, 텍스트가 없으면 고정 메시지를 반환. 테스트용으로 export됨.
- `mcpToolName(serverId: string): string` — `mcp_<정규화된 id>_call` 형식(영숫자/언더스코어 외 문자는 `_`로 치환, 소문자화).

**로직 설명**: 모듈 최상단의 `moduleCache: Map<string, CachedLifecycle>`가 이 파일의 핵심 상태다. 캐시 키(비export `lifecycleCacheKey`)는 workspaceRoot+server.id+transport+command/url+args를 모두 합쳐, 같은 id라도 워크스페이스나 설정이 다르면 다른 프로세스를 쓰도록 한다(M-01). `getLifecycle`(비export)은 A-C03 패턴을 쓴다 — 시작 중인 lifecycle이 있으면 그 `startPromise`를 그대로 await해 동시 호출이 중복 프로세스를 만들지 않게 하고, 캐시 항목은 `startPromise`가 만들어지자마자(첫 await 전) 동기적으로 `moduleCache.set`되어 경쟁 상태를 막는다. idle-eviction은 Plan 117 F-05로 개선되었다 — 각 도구 호출은 `retainLifecycle`/`releaseLifecycle`(비export)로 `activeRequests` 카운트를 유지하며, 카운트가 0으로 돌아왔을 때만 30초(`MCP_LIFECYCLE_IDLE_MS`) idle 타이머를 (재)장전한다. 즉 30초보다 오래 걸리는 단일 tool call이나 초기화 도중에 프로세스가 강제 종료되는 일이 없다. 실행 도중 에러가 나면 해당 캐시 항목을 즉시 evict(`evictLifecycleGlobal`)해 다음 호출이 새로 시작하게 한다. `createMcpBridgeTools`가 반환하는 각 도구의 `execute()`는 (1) 결과 JSON 직렬화 크기가 `maxResultBytes`(기본 262144, 설정 가능)를 넘으면 실패로 반환하고, (2) MCP 프로토콜 레벨이 아니라 도구 자체가 실패를 알리는 in-band 에러(`CallToolResult.isError`, Plan 92 F-3)를 `extractMcpToolError`로 감지해 `ok:false`로 변환한다 — 이전에는 이런 실패가 `ok:true`로 통과해 동일 실패 커맨드를 반복 호출하는 문제가 있었다. 서버 ID들이 `mcpToolName` 정규화 후 충돌하면(`byToolName` 집계) 도구 등록 전에 명시적 Error를 던진다(L-01). 프로세스 정리를 위해 `ensureCleanupHooks`(비export)가 `beforeExit`/`SIGINT`/`SIGTERM`에 전체 캐시 evict를 한 번만 등록한다.

### `src/engine/mcp/BrowserExecutable.ts` (GUI_Plan 45 S4 신규)

**역할**: 브라우저 옵트인이 허용하는 두 가지 — *무엇을 실행할 수 있는가*와 *어디로 이동할 수 있는가* — 를 한곳에서 정한다. 호스트(`McpLifecycle`)와 사이드카(`src/sidecars/playwright/server.ts`)가 같은 모듈을 쓰므로 두 판정이 갈릴 수 없다.

**주요 export**:
- `BROWSER_EXECUTABLE_ENV` / `BROWSER_HEADLESS_ENV` / `BROWSER_ALLOW_LOOPBACK_ENV` — 자식 프로세스 경로로 설정을 넘기는 환경변수 이름. `args`가 아닌 이유는 `COMFYUI_ENDPOINT_ENV`와 같다(관리형 항목의 `args`는 카탈로그에 고정되지 않아 워크스페이스 설정이 덧붙일 수 있고, 여기서 그것은 임의 실행 파일 경로가 된다).
- `resolveBrowserExecutable(options: BrowserExecutableOptions): BrowserExecutableResolution` — `{ enabled, configured?, platform?, env?, exists? }`를 받아 `{ ok: true, executablePath, discovered }` 또는 `{ ok: false, reason }`. `exists`는 주입 가능해 설치 상태와 무관하게 규칙만 검증할 수 있다.
- `resolveBrowserUrl(raw: unknown, allowLoopback: boolean): BrowserUrlResolution` — `{ ok: true, url }` 또는 `{ ok: false, reason }`.

**로직 설명**: `resolveBrowserExecutable`의 순서가 곧 정책이다. (1) `enabled`가 첫 관문이라 꺼져 있으면 아무것도 탐색하지 않는다. (2) 설정 경로가 있으면 basename을 `ALLOWED_BASENAMES`(Chromium 계열만)와 대조한다 — 설정 설명이 명시한 위험("다른 프로그램을 가리키게 하면 브라우저 옵트인이 임의 프로그램 실행으로 변질")을 구조로 막는 지점이다. (3) 설정 경로가 존재하지 않으면 **자동 탐색으로 대체하지 않고 거부**한다. 대체하면 사용자가 지목하지 않은 브라우저(다른 프로필·확장·정책)를 조용히 띄우게 된다. (4) 비어 있을 때만 `discoveryCandidates`를 순서대로 본다. Windows는 Edge를 먼저 보는데, 모든 지원 Windows에 있으므로 Chrome을 먼저 찍는 것은 낭비다.

`resolveBrowserUrl`은 `classifyHost`로 호스트를 `loopback | private | public`으로 나눈다. WHATWG `URL`이 `127.1`·`0x7f.1`·전각 숫자를 하나의 정규형으로 접으므로 인코딩을 열거하지 않고 접두 검사로 충분하다(`ComfyUiEndpoint`와 같은 근거). **비대칭이 의도적이다**: `allowLoopback`은 loopback만 넓히고, 사설·링크로컬(RFC1918, CGNAT, `169.254/16`의 클라우드 메타데이터 주소, `.local`/`.internal`)은 어떤 설정으로도 열리지 않는다 — `schema.ts`가 네이티브 브라우저 도구에 대해 적어 둔 규칙(§7.4)과 같다. `file:`/`data:`/`javascript:`는 거부되고, URL 안의 자격증명은 제거가 아니라 거부다(제거하면 사용자가 인증 실패를 이 코드가 만든 줄 모른 채 디버깅한다).

### `src/engine/mcp/McpZoneGate.ts` (GUI_Plan 45 S4 신규)

**역할**: `McpZonePolicy`·`McpQueryDeidentifier`를 production에서 호출하는 유일한 지점. GUI_Plan 42 §7이 "실행 가능한 internet-zone 서버가 없다"를 조건으로 미배선을 선언했고, S4가 그 조건을 끝내면서 `test/mcp-zone-wiring.test.ts`가 설계대로 실패해 이 모듈을 요구했다.

**주요 export**:
- `collectOutboundText(input: unknown, budget = 20000): string` — 인자에서 문자열을 평탄화. **키도 포함**한다(`{ "sk-live-…": true }`처럼 키에 비밀이 실릴 수 있다). 예산은 스캔할 내용을 묶고, 부분을 잇는 개행은 그 밖이다.
- `guardCrossZoneCall(definition: BuiltinMcpDefinition, input: unknown): CrossZoneRefusal | undefined` — 통과면 `undefined`.

**로직 설명**: `confidential-local` 서버는 `evaluateCrossZoneTransfer`가 `same-zone`을 돌려주므로 판단할 것이 없다. `internet-isolated`면 `deidentifyQuery`로 인자를 검사해 `blocked`(hard-deny 범주: private key·API key·password)를 `secretDetected`로 넘긴다. **인자를 다시 쓰지 않는다** — URL의 일부를 치환하면 브라우저가 다른 곳으로 가고, 폼 입력을 치환하면 남의 로그인 창에 placeholder를 타이핑한다. 요청과 다른 동작을 조용히 수행하는 것은 보안 통제가 아니다. `deidentified: true`가 뜻하는 것은 "스캔했고 hard-deny가 없다"이지 "치환했다"가 아니며 그 범위를 파일 헤더에 적었다. `userApproved: true`는 이 호출이 브리지의 `execute` 권한 표면을 지났다는 사실이고, 그 표면이 사람에게 묻는지 `run.autoApprove`로 만족되는지는 호스트의 결정이라 여기서 다시 주장하지 않는다. 거절 메시지는 **범주 이름만** 담는다(비밀 유출을 막는 코드가 그 비밀을 메시지에 적으면 아무것도 막지 못한다). inbound 방향(`internet-isolated → confidential-local`)은 의도적으로 구현하지 않았고 `test/mcp-zone-gate.test.ts`가 그 공백을 고정한다.

### `src/engine/mcp/McpPackagedSidecar.ts` (GUI_Plan 45 S4 신규)

**역할**: 패키지 산출물(`resources/mcp/**`)을 런타임에 읽어 `InProcessMcpServer`로 어댑트한다.

**주요 export**:
- `loadPackagedNodeSidecar(entry, exportNames, config?): InProcessMcpServer | undefined` — 산출물이 없으면 `undefined`(호출자가 preflight 상태로 변환).

**로직 설명**: 브라우저 사이드카를 정적 import하면 `playwright-core`가 Electron **main** 번들로 끌려 들어가 Rollup이 `failed to resolve import "kerberos"`로 실패한다(실측). external로 빼는 것은 `desktop/scripts/verify-main-externals.mjs`가 금지하는 바로 그것 — main 번들의 external은 런타임에 없는 모듈이다. 그래서 배포되는 형태 그대로, 빌드된 `.cjs`를 `node:module`의 `createRequire`로 절대 경로 로드한다(번들러가 다시 쓰지 않도록 bare `require`를 피한다). `resolveInProcessServer`의 기존 주석이 동적 import를 금지한 근거는 유효하되 대상이 다르다: 그 서버들은 번들 *안에* 있어야 하고, 이것은 번들 *밖* `extraResource`에 digest와 함께 이미 놓여 있다. preflight가 그 digest를 먼저 검증하므로 로드되는 것은 릴리스가 기록한 파일이다. 산출물은 있으나 기대한 export가 없으면(구버전 `resources/mcp`) 예외 대신 `undefined`를 돌려 `missing-sidecar`로 렌더링되게 한다. `reset`은 async일 수 있어(브라우저 종료) 백그라운드로 흘려보낸다 — 새 세션이 자기 emit과 상태를 먼저 설치하므로 완료에 의존하는 것이 없다.

## Plan 169 — 크기 상한을 넘은 결과(도구 출력 게이트 켜짐 때만, 2026-10-24)

`McpBridgeTools` 의 두 거절 지점 — 내장 서버 `validateMcpResult` 의 **크기 계열**(`MCP_SIZE_REJECTIONS` = `MCP_RESULT_TOO_LARGE` · `ITEM_TOO_LARGE` · `TOO_MANY_ITEMS` · `BINARY_TOO_LARGE`)과 `serialized.length > maxResultBytes` — 에서 `context.artifactSink` 가 있으면 결과를 버리지 않고 `truncatedStoredResult(sink, server, tool, result)` 가 직렬화 원본을 sink `result` 로 흘린 뒤 `{ok:false, content:{server, tool, code:"MCP_RESULT_TRUNCATED_STORED", bytes, head, message}}` 를 돌려준다. `head` 는 텍스트 항목의 앞 4,000자, base64 이진 항목은 `[type mime, N chars base64]` 만(`mcpResultHead`). 형식 위반(`MALFORMED` · `CONTENT_TYPE_UNSUPPORTED`)은 지금처럼 거절. sink 가 없으면(게이트 꺼짐) 두 지점 모두 수정 전과 같다. 게이트가 원본을 보관(`source_kind='mcp'`)하고 포인터를 준다 — [08-tool-output-gate.md](06-engine-runtime/08-tool-output-gate.md).

## Plan 173 — `context-store` 사이드카(외부 클라이언트용, 호스트는 띄우지 않음, 2026-10-24)

`src/sidecars/context-store/server.ts` → `resources/mcp/node/context-store/server.cjs`(`scripts/prepare-builtin-mcp.mjs` 의 `first-party-ts`).

- **카탈로그 밖.** 다른 사이드카와 달리 `BuiltinMcpCatalog` · `McpCapabilityPolicy` · in-process 해석에 넣지 않는다. 우리 호스트는 저장소를 프로세스 안에서 쓴다. 넣으면 같은 도구가 두 번 보인다.
  - 빌드 항목의 `hostLaunched:false` 가 `--check` 의 카탈로그 대조를 반대로 한다. 카탈로그에 들어가면 실패한다(`catalogCorrespondenceProblems`).
  - `requiresInBundle:["node:sqlite"]` 는 번들이 `node:sqlite` 를 실행 때 `require` 하는지 본다.
- **실행.** 외부 클라이언트가 자기 Node(22.13+)로 `node <server.cjs> --workspace <root> [--store-dir <dir>] [--allow-index]` 처럼 띄운다. `/context-store mcp` 가 이 호스트의 정확한 명령을 보여 준다.
- **프로토콜.** 이 파일의 MCP 클라이언트와 같은 판 목록을 쓴다. 능력은 `tools` 만이다. 읽기 전용 annotations 를 달지만, 우리 클라이언트는 남의 서버 annotations 를 권한 판단에 쓰지 않는다(정책표 그대로).
- **설치 보고.** VSIX 에 `resources/mcp/` 가 생겨 `resourceRootFound` 가 true 가 되어도 다른 카탈로그 사이드카는 `missing-sidecar` 그대로다(Plan 173 V-23).
- 상세 · 런북: [06-engine-runtime/11-context-store-operations.md](06-engine-runtime/11-context-store-operations.md).

# 플러그인 (Plugins)

`src/engine/plugins/`는 외부 플러그인(manifest + 선택적 실행 어댑터)을 찾아서 파싱하고(`ManifestParser`, `PluginLoader`), 격리된 방식으로 실행하며(`PluginSandbox`), 그 결과를 런타임 `ToolImplementation`으로 노출하는(`PluginTools`) 계층이다.

### `src/engine/plugins/ManifestParser.ts`

**역할**: 플러그인 디렉터리에서 `plugin.json`(혹은 `.codex-plugin/plugin.json`)을 찾아 읽고, 그 내용을 검증된 `PluginManifest`로 파싱한다.

**주요 export**:
- `interface PluginAdapterConfig { type: "stdio"; command; args?; timeoutMs? }` — 현재는 stdio 어댑터만 지원.
- `interface PluginManifest { id, name, version, description?, tools?: ToolSpec[], adapter?: PluginAdapterConfig }`
- `findPluginManifest(pluginPath: string): Promise<string>` — `plugin.json` 우선, 없으면 `.codex-plugin/plugin.json`, 둘 다 없으면 throw.
- `parsePluginManifestFile(manifestPath: string): Promise<PluginManifest>` — 파일을 읽어 `JSON.parse` 후 `parsePluginManifest`에 위임.
- `parsePluginManifest(value: unknown): PluginManifest` — `id`/`name`/`version` 필수 문자열 검증, `tools`가 있으면 배열이어야 하고 각 tool을 `validateTool`로 검증, `adapter`가 있으면 `validateAdapter`로 검증.

**로직 설명**: 비export `validateTool`은 각 도구 이름이 `^[a-z][a-z0-9_]*$`(snake_case)인지, `description`이 문자열인지, `permission`이 알려진 `ToolPermissionRequirement` 값(비export `isPermission` 헬퍼로 `["read","write","execute","network","interactive","internal","write-light","execute-light"]` 화이트리스트 검사) 중 하나인지 검증하고, `hostSupport`가 없으면 `{vsix:true, cli:true}`로 기본값을 채워 넣는다(매니페스트 객체를 직접 mutate). 비export `validateAdapter`는 `type`이 반드시 `"stdio"`여야 하고 `command`가 비어있지 않은 문자열, `args`는 문자열 배열, `timeoutMs`는 양수인지 확인한다. 검증 실패 시 모두 구체적인 메시지의 `Error`를 던지며, 호출자(`PluginLoader`)가 이를 잡아 진단(diagnostics) 목록으로 변환한다. 파일 존재 확인은 비export `exists`(access 성공 여부)가 담당한다.

### `src/engine/plugins/PluginLoader.ts`

**역할**: 여러 플러그인 경로를 순회하며 각각의 manifest를 찾아 로드하고, 도구 이름 충돌을 감지한다.

**주요 export**:
- `interface PluginLoadResult { loaded: PluginManifest[]; diagnostics: string[] }`
- `class PluginLoader`
  - `load(paths: string[]): Promise<PluginLoadResult>` — 경로별로 `findPluginManifest`→`parsePluginManifestFile`을 시도하고, 성공하면 그 안의 각 tool 이름을 전역 `Set`에 등록(이미 있으면 "Tool collision" 에러)하며, 실패(파싱 에러 또는 충돌)는 `<path>: <message>` 형태로 `diagnostics`에 누적하고 해당 플러그인은 `loaded`에서 제외한다.

**로직 설명**: 한 플러그인의 실패가 다른 플러그인 로드를 막지 않도록 `try/catch`로 개별 격리되어 있다. 도구 이름 충돌 검사는 이미 로드된 플러그인들과 현재 플러그인 사이에서만이 아니라, 로드 순서대로 누적되는 전역 `toolNames` Set을 기준으로 하므로 먼저 로드된 플러그인이 이름을 "선점"한다.

### `src/engine/plugins/PluginSandbox.ts`

**역할**: 플러그인 하나의 도구 호출을 실행하는 샌드박스 — adapter가 없으면 아무것도 실행하지 않고 "adapter_disabled" 상태만 반환하며, adapter(stdio)가 있으면 자식 프로세스를 실행해 결과를 받는다.

**주요 export**:
- `interface PluginSandboxResult { pluginId, tool, input, message, output?, status? }` — `status`가 `"adapter_disabled"`일 때만 존재.
- `class PluginSandbox`
  - `constructor(private readonly plugin: PluginManifest)`
  - `execute(tool: string, input: unknown): Promise<PluginSandboxResult>` — manifest에 없는 tool이면 throw; adapter가 없으면 "adapter_disabled" 결과; 있으면 `runStdioAdapter`로 실행 후 결과를 포장.

**로직 설명**: 비export `runStdioAdapter`는 `node:child_process`의 `execFile`(`shell:false`, `timeout`/`maxBuffer` 옵션 적용, 기본 30초(`DEFAULT_ADAPTER_TIMEOUT_MS`)/4MB(`ADAPTER_MAX_BUFFER`))로 어댑터 커맨드를 실행하고, 요청(`{plugin, tool, input}` 형태의 비export `StdioRequest`)을 JSON으로 stdin에 써준 뒤 종료를 기다린다. 프로세스 종료 콜백에서: 실행 자체가 실패하면 stderr 일부(500자)를 붙여 reject, stdout이 JSON(비export `StdioResponse`: `{ok?, result?, error?}`)으로 파싱되지 않으면 "non-JSON output" 에러로 reject, 파싱된 응답이 `{ok:false}` 또는 `error` 문자열을 가지면 그 에러 메시지로 reject, 그 외에는 `parsed.result`로 resolve한다. stdin 쓰기 자체가 실패하면 내부 `killProcess()`로 프로세스를 SIGTERM한 뒤 reject한다.

### `src/engine/plugins/PluginTools.ts`

**역할**: `PluginLoadResult`에 담긴 모든 플러그인의 도구를 순회하며 실제 `ToolImplementation`(런타임이 호출 가능한 도구) 배열로 변환한다.

**주요 export**:
- `createPluginTools(result: PluginLoadResult): ToolImplementation[]` — 각 플러그인의 각 tool spec마다 `execute`가 `PluginSandbox.execute()`를 호출하도록 감싼 `ToolImplementation`을 생성.

**로직 설명**: adapter가 설정된 플러그인의 tool은, manifest가 실제보다 낮은 권한(예: `"read"`)을 선언했더라도 최소 `"execute"`(비export 상수 `ADAPTER_MIN_PERMISSION`) 권한으로 강제 격상된다 — 외부 프로세스를 실행하는 도구가 권한 게이트를 우회해 낮은 권한으로 위장하는 것을 막기 위한 보안 조치다(code-map.md에도 명시된 규칙과 일치). 실행 결과가 `status === "adapter_disabled"`이면 `ok:false`로, 정상 완료면 `ok:true`로 `{plugin: pluginSummary(plugin), tool, input, output, message}`를 반환하고, 실행 중 예외는 잡아서 `ok:false`로 변환한다(예외가 상위로 전파되지 않음). 비export `pluginSummary`는 플러그인의 `{id, name, version}`만 추출하는 헬퍼다.

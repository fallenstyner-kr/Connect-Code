# Feature Modules

이 문서는 `src/features/`, `src/context/`, `src/skills/`, `src/integrations/`, `src/auth/`, `src/grpc/`, `src/i18n/`, `src/telemetry/`, `src/types/`를 다룬다. 대부분 "부가 기능(옵션 기능)의 상태(status)/설정 판정 + 실제 클라이언트/로더" 조합으로, 각 서브시스템(OAuth, Telegram, Google Calendar, Firecrawl, DuckDuckGo, Agent University, gRPC, OTel)이 `disabled → missing_xxx → configured` 형태의 동일한 상태 패턴을 반복한다. 이 패턴들은 서로 다른 파일에서 독립적으로 구현되어 있고(공유 베이스 클래스 없음), 최종적으로 `OptionalFeatureStatus.ts`가 이들을 한 번에 모아 사람이 읽는 텍스트로 합성한다. `skills/`는 `.claude`/Gstack 등 여러 출처의 스킬 문서를 로드·검색하는 별도 하위 시스템이고, `i18n/`·`types/`는 문자열 테이블/타입 shim으로 로직이 거의 없다.

## features/

### `src/features/ClaudeCompatDetector.ts`

**역할**: 워크스페이스와 `~/.claude`에서 Claude Code 호환 파일(agents/commands/skills/.mcp.json) 경로를 스캔만 하는 읽기 전용 탐지기.

**주요 export**:
- `interface ClaudeCompatPaths { agentsDir?, commandsDir?, skillsDir?, mcpJson? }`
- `detectClaudeCompatPaths(workspaceRoot: string): ClaudeCompatPaths` — 워크스페이스 `.claude/{agents,commands,skills,.mcp.json}`를 먼저 확인하고, `agentsDir`/`commandsDir`/`skillsDir` 셋 중 워크스페이스에 없는 항목만 `~/.claude/{agents,commands,skills}`로 폴백한다. `mcpJson`은 워크스페이스 레벨만 확인하며 홈 디렉터리 폴백이 없다.

**로직 설명**: 파일/디렉터리 존재 여부(`existsSync`)만 검사하는 순수 조회 함수로, 쓰기나 프로세스 스폰이 전혀 없다. 워크스페이스 우선, 사용자 홈 디렉터리는 개별 항목 단위로만 보충한다.

### `src/features/ClaudeAgentLoader.ts`

**역할**: `.claude/agents/*.md` 파일을 파싱해 기존 에이전트 카탈로그와 충돌하지 않는 것만 `AgentDescriptor`로 변환한다. 카탈로그에 직접 반영하지는 않는(읽기 전용) 로더.

**주요 export**:
- `interface ClaudeAgentLoadResult { loaded: AgentDescriptor[]; conflicts: string[] }`
- `loadClaudeAgents(agentsDir: string, existingIds: ReadonlySet<string>): Promise<ClaudeAgentLoadResult>` — `agentsDir`가 없으면 빈 결과. `*.md` 파일만 대상으로, 파일명(확장자 제거, 소문자, 비영숫자는 `-`)을 id로 사용한다. `existingIds`에 이미 있는 id는 덮어쓰지 않고 `conflicts`에만 기록한다. 신규 id는 파일 내용의 frontmatter(`description`, `model`)를 파싱해 `AgentDescriptor`(`category: "executor"`, `readonly: false`, `delegatable: true`, `systemPromptHint`)를 만든다.

**로직 설명**: 내부 `parseFrontmatter(raw)`는 첫 줄이 `---`일 때만 동작하는 최소 frontmatter 파서로 `description`/`model` 키만 뽑아낸다. `systemPromptHint`는 frontmatter를 제거하지 않은 **원문 전체**를 2000자로 자른 값이다(즉 frontmatter 블록도 힌트에 포함될 수 있음). `existingIds`와 충돌하는 항목은 조용히 무시되는 게 아니라 `conflicts` 배열로 호출자에게 보고되어, 호출자가 사용자에게 "이 이름은 이미 있어서 건너뜀"을 알릴 수 있게 한다.

### `src/features/SkillMcpManager.ts`

**역할**: 스킬 frontmatter에 선언된 MCP 서버(`SkillMcpConfig`, `skills/SkillLoader.ts` 정의)를 스킬 단위로 시작/중지하는 생명주기 관리자. 내부적으로 `McpLifecycle`(`engine/mcp/`)을 스킬마다 하나씩 감싼다.

**주요 export**:
- `interface SkillMcpEntry { skillName, config: SkillMcpConfig, status: "stopped"|"running" }`
- `class SkillMcpManager`
  - `constructor(settings: ConnectSettings, skillIndex: SkillIndex)`
  - `getConfig(skillName): SkillMcpConfig | undefined` — `skillIndex.list()`에서 이름이 일치하는 레코드의 `.mcp`를 반환.
  - `listAll(): SkillMcpEntry[]` — `.mcp`가 있는 스킬 전부를, 내부 `Map<string, McpLifecycle>`에 해당 이름이 있는지로 running/stopped 표시.
  - `async start(skillName, workspaceRoot): { ok, serverId?, reason? }` — 이미 실행 중이면 그대로 성공 반환(멱등). config가 없으면 실패. transport가 `"http"`이면 시작 전에 SSRF 검사(호스트명 → 주소 해석 → `isBlockedNetworkAddress`)를 수행해 사설/차단 주소면 거부한다. 검사를 통과하면 이 스킬 하나만 등록된 `McpServerConfig`로 새 `McpLifecycle`을 만들어 시작하고, 상태가 `"ready"`가 아니면 즉시 정지 후 실패를 반환, 성공하면 `lifecycles` 맵에 저장.
  - `async stop(skillName): { ok, reason? }` — 실행 중이 아니면 `reason: "not_running"`, 아니면 lifecycle을 정지(에러는 무시)하고 맵에서 제거.

**로직 설명**: `start()`가 조립하는 `McpServerConfig`는 `id/label/transport/command/args/url/enabled`만 채우며, `SkillMcpConfig.env`(스킬 frontmatter에서 파싱 가능한 필드)는 애초에 `McpServerConfig` 타입 자체에 `env` 필드가 없어 전달되지 않는다 — 즉 스킬 MCP 설정에 환경변수를 적어도 이 관리자를 통해서는 반영되지 않는다. HTTP transport의 SSRF 검사는 URL 파싱 실패나 사설 주소 해석 시 사람이 읽을 수 있는 `reason` 문자열로 거부하며, 서버 시작 자체는 개별 스킬 이름을 키로 하는 독립된 `McpLifecycle` 인스턴스이므로 한 스킬의 MCP 서버 실패가 다른 스킬에 영향을 주지 않는다.

### `src/features/OmoDetector.ts`

**역할**: 워크스페이스에서 OMO(oh-my-opencode)/Claude Code 관련 파일을 스캔하는 읽기 전용 탐지기(쓰기·프로세스 스폰 없음). `OmoMigrationPreview.ts`의 입력을 만든다.

**주요 export**:
- `type OmoFileType = "oh-my-opencode-config" | "opencode-config" | "claude-commands" | "claude-skills" | "claude-agents" | "claude-settings" | "claude-mcp" | "claude-compat"`
- `interface OmoDetectedFile { path, type, importable, unsupported?, unsafe?, count? }`
- `detectOmoFiles(workspaceRoot: string): Promise<OmoDetectedFile[]>` — 다음을 순서대로 검사: `oh-my-opencode.json(c)`(비지원), `.opencode/config.json(c)`/`background-tasks.json`(비지원), `.claude/commands/`(`*.md` 개수와 함께 임포트 가능), `.claude/skills/`(평면 `*.md` + `SKILL.md`를 담은 하위 폴더 개수 합산, 임포트 가능), `.claude/agents/`(`*.md` 개수, 임포트 가능), `.claude/settings.json`(비지원 + "API 키가 있을 수 있어 내용 미표시" 경고), 워크스페이스 루트 `.mcp.json`, `.claude/.mcp.json`(둘 다 각각 별도 `claude-mcp` 항목으로 검출될 수 있음).

**로직 설명**: 모든 판정은 파일/디렉터리 존재 여부와 디렉터리 목록만으로 이루어지며 파일 내용은 전혀 읽지 않는다(`claude-settings`의 경우 존재만 확인하고 내용은 절대 열어보지 않음 — 주석에도 "contents not shown"으로 명시). `.claude/skills/`의 카운트는 평면 `*.md` 파일과, `SKILL.md`를 포함한 하위 디렉터리(스킬 팩 관례) 두 형태를 모두 더한 값이다.

### `src/features/OmoMigrationPreview.ts`

**역할**: `OmoDetector`가 찾은 파일 목록을 실제 마이그레이션 액션(`applied`/`ignored`/`unsupported`/`unsafe`)으로 분류하는 순수 함수. 파일 쓰기나 부수효과가 없다.

**주요 export**:
- `type MigrationAction = "applied" | "ignored" | "unsupported" | "unsafe"`
- `interface MigrationItem { file, action, reason }`
- `buildMigrationPreview(detected: OmoDetectedFile[], settings: ConnectSettings): MigrationItem[]` — 우선순위: `f.unsafe`가 있으면 `"unsafe"`(최우선), 아니면 `!f.importable || f.unsupported`면 `"unsupported"`, 아니면 `settings.compatibility.claudeCompat.enabled`가 꺼져 있으면 `"ignored"`(플래그를 켜라는 안내), 그 외엔 `"applied"`.

**로직 설명**: 내부 `describeApplied(f)`는 파일 타입별로 사람이 읽는 설명을 붙이는데, `"claude-commands"` 분기의 실제 코드는 `` `Registered as /${"{filename}"} slash commands` `` — 즉 템플릿 안에 문자열 리터럴 `"{filename}"`을 그대로 보간하고 있어, 실제 파일명이 치환되지 않고 모든 `claude-commands` 항목이 문자 그대로 `Registered as /{filename} slash commands`라는 동일한 텍스트를 갖는다(코드에서 관찰되는 그대로의 동작). `claude-skills`는 "Loaded as additional skill paths", `claude-agents`는 "Registered in agent catalog", `claude-mcp`는 "Loaded as MCP server configs (manual start required)", 그 외 기본값은 "Imported".

## context/

### `src/context/SecondBrain.ts`

**역할**: `~/.connect-code/brain.json`에 사용자/세션/goal/plan/tool 출처의 메모 항목(`BrainEntry`)을 저장·검색하는 워크스페이스 메모리 저장소. Agents.md 정책상 Second Brain 기능 자체는 사용자 허락 전까지 비활성화 상태로 유지되도록 되어 있으며, 이 클래스 자체에는 활성화 여부를 검사하는 내부 게이트가 없다 — 호출되면 무조건 읽고 쓰며, on/off 게이팅은 설정(`secondBrain.enabled`)을 확인하는 호출부의 책임이다.

**주요 export**:
- `interface BrainEntry { id, createdAt, updatedAt, source: "user"|"session"|"goal"|"plan"|"tool", title, content, tags: string[] }`
- `class SecondBrain`
  - `constructor(filePath = ~/.connect-code/brain.json)`
  - `list(): Promise<BrainEntry[]>` — 파일이 없으면 `[]`, 있으면 JSON 배열 파싱.
  - `search(query): Promise<BrainEntry[]>` — `title\ncontent\ntags.join(" ")`를 대상으로 대소문자 무시 부분일치.
  - `reinforce(text, tags=["reinforcement"]): Promise<BrainEntry>` — `redactSecrets(text)`로 비밀값을 지운 뒤, id `brain-${Date.now()}`, `title`을 그 텍스트 앞 80자(비어있으면 "Reinforcement note")로 하는 새 항목을 맨 앞에 추가하고, 최신 500개만 남겨 파일에 다시 씀(부모 디렉터리는 필요 시 생성).
  - `topology(): Promise<string>` — 태그별 등장 횟수를 `"tag: count"` 줄로 나열, 항목이 없으면 "No brain entries."
- `redactSecrets(value: string): string` — Bearer 토큰, `api_key`/`token`/`secret`/`password`/`bearer`/`authorization` 형태의 `key=value`/`key: value`, `sk-`/`sk-ant-` 접두 키, JWT(`eyJ`/`eyK` 3-파트), PEM 개인키 블록, AWS 액세스 키(`AKIA...`), GitHub PAT(`ghp_...`)를 순서대로 정규식 치환해 마스킹.

**로직 설명**: `reinforce()`가 저장 전에 항상 `redactSecrets`를 거치므로, 사용자가 실수로 비밀값이 섞인 텍스트를 강화 메모로 남겨도 파일에는 마스킹된 버전만 남는다. `list()`/`search()`는 순수 조회이고, 파일이 500개를 넘으면 오래된 항목이 조용히 잘려나간다(별도 아카이브 없음).

## skills/

네 파일은 하나의 파이프라인을 이룬다: `SkillLoader.ts`(파일 → `SkillRecord[]` 파싱), `SkillIndex.ts`(로드된 레코드 위에 검색/증분 병합 계층), `skillCatalog.ts`(어느 폴더를 볼지 정하고 적용 가능한 스킬 전체를 돌려주는 단일 정의), `GstackLoader.ts`(`Skill/Gstack/` 전용의 완전히 독립된 별도 로더 — `SkillIndex`가 사용하는 `skills.paths` 기반 일반 로더와는 별개의 경로).

### `src/skills/SkillLoader.ts`

**역할**: `SKILL.md`(또는 지정 경로의 `.md`) 파일들을 읽어 frontmatter(name/description/mcp)와 본문을 `SkillRecord`로 파싱하는 로더. Gstack 스타일 preamble 섹션 제거, 본문 크기 상한, MCP 서브블록 파싱까지 담당.

**주요 export**:
- `interface SkillMcpConfig { name, transport: "stdio"|"http", command?, args?, url?, env? }`
- `interface SkillRecord { name, description, body, path, mcp? }`
- `loadSkillsFromPaths(paths: string[]): Promise<SkillRecord[]>` — 각 경로가 파일이면 `.md`일 때만, 디렉터리면 `<dir>/SKILL.md`(그 디렉터리 자체가 스킬인 경우) **및** 바로 아래 하위 디렉터리들의 `SKILL.md`/평면 `skill.md` 둘 다 스캔한다. 절대경로 기준으로 중복 제거, 이름순 정렬.
- `parseSkill(raw: string, file: string): SkillRecord | null` — `---`/`---` frontmatter를 파싱해 `name`(없으면 부모 디렉터리명 폴백), `description`, `mcp`를 얻고, 본문에서 `## Preamble (run first)` 섹션과 `<!-- AUTO-GENERATED ... -->` 주석을 제거한 뒤 trim. name이나 최종 body가 비면 `null`. 본문이 `MAX_BODY_BYTES`(16KB)를 넘으면 UTF-8 경계를 지켜 잘라내고 `[...truncated, source: ...]`를 붙인다.

**로직 설명**: 내부 `parseFrontmatter(lines)`는 `key: value`/`key: |`(리터럴 블록)/들여쓰기 블록(`mcp:`)을 다루는 손수 작성한 최소 YAML 서브셋 파서다. `mcp:` 키는 값이 없을 때만 인접한 들여쓰기 블록을 모아 `parseMcpBlock()`으로 넘긴다. `assignFrontmatter`는 오직 `name`/`description` 두 키만 실제로 채우므로, frontmatter에 다른 키(예: `tools`, `model`)가 있어도 스캔은 되지만 버려진다. `parseMcpBlock`은 `args`를 인라인 JSON 배열(`["-y", "pkg"]`) 또는 멀티라인 YAML 리스트(`- "-y"`) 둘 다 지원하며, `name`이 없으면 전체 mcp 설정을 `undefined`로 버린다(잘못된 mcp 블록이 있어도 스킬 자체는 로드되고 mcp만 없어짐). `stripPreamble`은 `## Preamble (run first)` 제목을 찾아 다음 `##` 제목 전까지를 통째로 제거한다.

### `src/skills/RuntimeSkillCatalog.ts`

**역할** (GUI_Plan 51 §4.2.1): "이 작업공간에서 쓸 수 있는 스킬"의 단일 조립점. 스킬을 **고르는 곳**(데스크톱 Home의 스킬 버튼), **적용하는 곳**(런 시작 시 ID → 본문 해석), **모델이 스스로 찾는 곳**(`skill_lookup`의 색인)이 서로 다른 폴더를 보면 "목록에는 있는데 적용은 안 되는" 스킬이 생기므로, 조립 규칙을 여기 하나로 둔다.

**주요 export**:
- `type SkillSource = "settings" | "claude-compat" | "generated"` — 경로가 아니라 화면 배지.
- `interface RuntimeSkillSummary { id, name, description, source, bytes, hasMcp, secretSuspected }` — 렌더러가 받는 전부. **본문도 절대 경로도 없다.** `name`은 128자, `description`은 512자로 자른다.
- `type AppliedSkill = Readonly<{ id, name, body, source, bytes }>` — 호스트가 ID를 해석해 만든, 런 하나에 고정된 snapshot.
- `resolveSkillPaths(settings, workspaceRoot): Array<{path, source}>` — `settings.skills.paths`(모두 `settings`) 뒤에, `compatibility.claudeCompat`이 켜져 있고 `loadSkills`면 `claudeCompat.skillsPath ?? detectClaudeCompatPaths(workspaceRoot).skillsDir`를 `claude-compat`으로 덧붙인다. 순서가 우선순위다.
- `loadRuntimeSkillCatalog({settings, workspaceRoot}): Promise<RuntimeSkillCatalog>` — 출처별로 `loadSkillsFromPaths`를 돌려 요약을 만들고, `SkillIndex.addPromotedGenerated`가 더한 레코드만 `generated`로 편입한다. 반환값의 `resolve(id)`가 `{summary, record}`를 준다.

**로직 설명**: ID는 `sha256(source + " " + 정규화 경로 + " " + name)`의 hex에 `skill_` 접두사를 붙인 것이다. 재시작해도 같고(선택을 다시 확인할 수 있다) 경로로 되돌아갈 수는 없다(렌더러가 경로를 알게 되는 통로가 아니다). 대소문자는 낮추지 않는다 — 대소문자를 구분하는 파일시스템에서 `Review.md`와 `review.md`는 다른 파일이고, 뭉개면 서로를 가린다. 같은 digest가 두 번 나오면 어느 쪽인지 정할 수 없으므로 **둘 다 감추고**(fail closed) `SKILL_ID_COLLISION` 진단을 남긴다. 상한은 요약 500·진단 50이고, 넘으면 `SKILL_LIST_TRUNCATED`를 남긴다. 출처 하나가 읽히지 않아도 던지지 않고 `SKILL_SOURCE_UNREADABLE`/`SKILL_SOURCE_EMPTY` 진단만 남긴다 — 경로 하나가 사라졌다고 나머지 스킬을 못 쓰게 되는 편이 나쁘다. `status`는 `unconfigured`(출처 없음) → `empty`(출처는 있으나 0개) → `partial`(일부 진단) → `ready` 순으로 판정한다. 진단에는 경로도 원문 fs 오류도 담지 않는다.

색인 구성은 `createRuntimeEnvironment`에서 이 함수로 대체됐지만, 스킬이 0개일 때 `index`를 **주지 않는** 성질은 그대로 유지된다. 그 `undefined`가 스킬 MCP 도구의 등록을 막기 때문이다(`extraTools.ts`의 `skillIndex && settings.skills.embeddedMcp.enabled`).

### `src/skills/GstackLoader.ts`

**역할**: `<root>/Skill/Gstack/*/SKILL.md` 관례(Gstack 브랜드 스킬 팩)만을 위한, `SkillLoader.ts`와 완전히 분리된 별도의 소형 로더.

**주요 export**:
- `interface GstackSkill { name, title, path, body }`
- `class GstackLoader`
  - `constructor(root = process.cwd())`
  - `list(): Promise<GstackSkill[]>` — `Skill/Gstack/` 아래 1단계 하위 디렉터리 중 `SKILL.md`가 있는 것만 대상. `name`은 폴더명에서 `gstack`/`gstack-`/`gstack_` 접두어를 떼고 비영숫자를 `-`로 정규화한 값, `title`은 본문의 첫 `# ` 제목 줄(없으면 폴더명). 이름순 정렬.
  - `get(name): Promise<GstackSkill | undefined>` — 같은 정규화 규칙으로 이름을 맞춰 `list()`에서 찾음.

**로직 설명**: `Skill/` 폴더 자체가 없으면 `list()`는 빈 배열을 반환한다(에러 아님). `SkillIndex`가 사용하는 `skills.paths` 기반 로딩과는 독립적으로 동작하므로, 두 로더의 결과를 함께 쓰려면 호출부가 별도로 병합해야 한다(이 파일 자체는 병합 로직을 갖지 않음).

### `src/skills/SkillIndex.ts`

> **Rust**(`engine/src/p11_runtime.rs::SkillIndex`) — 2026-11-16 p2 구현: 위 명세 규칙을 반영했다. `search_input(name, query, limit)` — 이름×3/설명×2/본문×1 가중치, 0점 초과만 내림차순, 이름 전용 기본 1·그 외 기본 5(1~20 clamp), **이름 정확 일치 + 결과 정확히 1개일 때만 전체 본문**(그 외 4KB 발췌), 빈 인덱스면 "No skills loaded" 메시지. `add_promoted_generated(workspace)` — promoted 항목만, 이름 미충돌 시, 기존 스킬 우선, 본문 없으면 설명으로 대체. 실행 경로 배선: `tools.rs::skill_lookup` → `load_skills_directory`(워크스페이스) + generated 병합.

**역할**: `SkillLoader.loadSkillsFromPaths`로 얻은 레코드 위에 이름/키워드 검색, 자동 생성 스킬(`GeneratedSkillStore`) 병합 기능을 얹은 인메모리 인덱스.

**주요 export**:
- `interface SkillSearchInput { name?, query?, limit? }` / `interface SkillSearchResult { skills, total, truncated, message? }`
- `class SkillIndex`
  - `static fromPaths(paths): Promise<SkillIndex>` — 생성 후 `reload(paths)`.
  - `reload(paths): Promise<void>` — `loadedPaths`를 교체하고 `loadSkillsFromPaths(paths)`로 `records`를 다시 채움.
  - `addPromotedGenerated(workspaceRoot): Promise<number>` — `GeneratedSkillStore`(`.connect-code/skills/generated`)에서 `status === "promoted"`인 항목만(초안/비활성 제외) 이름 미충돌 시 인덱스에 추가(기존 스킬이 항상 우선). 본문이 없으면 설명으로 대체. 추가된 개수를 반환.
  - `get count` / `get pathCount` — 레코드 수 / 로드된 경로 수.
  - `list(): SkillRecord[]` — 얕은 복사본.
  - `search(input): SkillSearchResult` — 아래 로직 참고.

**로직 설명**: 레코드가 하나도 없으면 "No skills loaded..." 안내 메시지가 담긴 빈 결과를 즉시 반환한다. `name`이 주어지면 먼저 대소문자 무시 정확히 일치하는 레코드를 찾고(있으면 그 하나로 풀을 좁히고 `exactByName=true`), 없으면 이름이 그 문자열로 시작하는 레코드들로 좁힌다. `query`가 있으면 `scoreSkill`(이름 일치 ×3, 설명 ×2, 본문 ×1 가중치의 부분일치 횟수)로 점수를 매겨 0점 초과만 내림차순 정렬해 풀을 대체한다. 결과 개수 상한(`limit`)은 name만 있고 query가 없으면 기본 1, 그 외 기본 5(1~20으로 clamp). **정확히 이름이 일치하고 결과가 정확히 1개일 때만** 본문 전체(`fullBody`)를 반환하고, 그 외의 모든 경우(접두어 매치, 키워드 검색, 다중 결과)는 4KB(`BODY_EXCERPT_BYTES`)로 잘린 발췌본만 반환한다 — 전체 본문이 필요하면 호출자가 정확한 이름으로 다시 조회해야 한다.

## integrations/

각 서비스는 대체로 "상태 판정 모듈(`*Status.ts`/`*Bridge.ts`의 config status 함수)"과 "실제 HTTP 클라이언트"로 나뉘어 있고, 전부 `engine/net/SafeFetch.js`의 `safeFetch`/`readBodyWithTimeout`(SSRF 가드 포함 fetch 래퍼)을 통해서만 외부로 나간다.

### `src/integrations/DuckDuckGoClient.ts`

**역할**: API 키 없이 쓸 수 있는 기본 웹 검색 백엔드(DuckDuckGo Instant Answer API) 클라이언트.

**주요 export**:
- `DEFAULT_DUCKDUCKGO_API_URL = "https://api.duckduckgo.com/"`
- `interface DuckDuckGoResult { title, url, snippet? }`
- `class DuckDuckGoClient`
  - `constructor(apiUrl = DEFAULT_DUCKDUCKGO_API_URL)`
  - `search(query, limit): Promise<DuckDuckGoResult[]>` — `format=json&no_html=1&skip_disambig=1&no_redirect=1`로 GET, `safeFetch`+`readBodyWithTimeout`으로 응답을 읽고, 비-2xx나 JSON 파싱 실패 시 응답 본문 앞부분을 포함한 에러를 던진다. `normalizeDuckDuckGoResults`에 위임.
- `normalizeDuckDuckGoResults(value, limit): DuckDuckGoResult[]` — ① `AbstractURL`+`AbstractText`가 둘 다 있으면 그것을 최상단 결과로, ② `RelatedTopics`, ③ `Results`를 각각 `flattenTopics`로 평탄화해 이어붙이고, URL 기준 중복 제거(첫 등장 우선) 후 `limit`(0 이상으로 clamp)만큼 자른다.

**로직 설명**: 내부 `flattenTopics(topics)`는 DuckDuckGo 응답 특성상 `RelatedTopics` 배열에 "동음이의어 분류 헤더"(자기 자신은 `FirstURL`이 없고 `Topics`만 있는 노드)와 실제 리프 결과(`FirstURL` 있음)가 섞여 있는 것을 재귀적으로 걸러 리프만 남긴다.

### `src/integrations/GoogleCalendarClient.ts`

**역할**: Google Calendar API v3의 이벤트 목록 조회만 구현한 얇은 클라이언트. 자격증명 참조/기본 캘린더 id는 `CalendarStatus.ts`에 위임한다.

**주요 export**:
- `interface GoogleCalendarEvent { id, summary, start?, end?, htmlLink? }`
- `class GoogleCalendarClient`
  - `constructor(baseUrl = "https://www.googleapis.com/calendar/v3")`
  - `listEvents(calendarId, accessToken, options: {maxResults?, timeMin?, timeMax?}): Promise<GoogleCalendarEvent[]>` — `singleEvents=true&orderBy=startTime` 고정, `maxResults`는 1~50으로 clamp(기본 10), Bearer 인증 헤더. 비-2xx면 에러.
- `resolveGoogleCalendarAccessToken(settings, secrets?): Promise<{ref, value?}>` — `calendarCredentialRef(settings)`로 얻은 ref의 비밀값을 읽어 `parseAccessToken`으로 정규화.
- `googleCalendarId(settings): string` — `settings.integrations.calendar.calendarId ?? DEFAULT_CALENDAR_ID`.
- `normalizeGoogleCalendarEvents(value): GoogleCalendarEvent[]` — `{items:[...]}` 형태를 기대하고 각 항목을 `normalizeEvent`로 변환/필터.

**로직 설명**: `parseAccessToken(raw)`은 저장된 비밀값이 순수 토큰 문자열일 수도, `{access_token}`/`{token}` 구조의 JSON 블롭일 수도 있다고 가정해 JSON 파싱을 시도하고 실패하거나 필드가 없으면 원문을 그대로 토큰으로 쓴다. `normalizeEvent`는 `id`가 없는 항목은 버리고, `summary`는 "(no title)"로 폴백, `start`/`end`는 `dateTime`(시간 지정 이벤트) 또는 `date`(종일 이벤트) 중 있는 쪽을 사용한다.

### `src/integrations/TelegramBotBridge.ts`

**역할**: 텔레그램에서 들어온 텍스트 메시지 한 건을 CLI/VSIX와 동일한 `createRuntimeEnvironment` 런타임으로 흘려보내는 진입점. 텔레그램 API 자체(폴링/웹훅/메시지 전송)와의 통신은 이 파일에 없다 — 이 파일은 "런타임 쪽 절반"만 구현한다(`IntegrationRoadmap.ts`도 `telegram-bridge`를 `"planned"`로 분류).

**주요 export**:
- `type TelegramMessageState = "not_configured" | "forbidden_chat" | "delivered"`
- `interface TelegramIncomingTextOptions { settings, secrets, workspaceRoot, chatId, text, sessionPath? }`
- `interface TelegramIncomingTextResult { ok, state, status: TelegramBotStatus, text?, stopReason?, message }`
- `runTelegramTextMessage(options): Promise<TelegramIncomingTextResult>` — ①`telegramStatus()`로 설정+토큰 확인(미구성이면 `not_configured`로 즉시 반환), ②`isTelegramChatAllowed()`로 허용 채팅인지 확인(아니면 `forbidden_chat`), ③`resolveTelegramProfile()`로 실행할 프로필 결정, ④해당 프로필로 `activeProfileId`를 고정한 설정 사본을 만들어 `FileSessionStore`로 세션을 로드/생성, ⑤`createRuntimeEnvironment`로 런타임을 구성해 `runtime.run({prompt: text, sessionId})` 실행, `text-delta` 이벤트를 청크로 모아둠, ⑥세션 저장 후 결과 반환.

**로직 설명**: 반환값의 `state: "delivered"`는 "메시지가 런타임까지 전달됐다"는 의미일 뿐 실행 성공 여부와는 무관하다 — 실제 성공/실패는 `ok`(=`summary.success`)와 `stopReason`으로 별도 판단해야 한다. `text`는 `summary.text`를 우선하고 비어 있으면 수동으로 모은 `chunks`로 대체한다.

### `src/integrations/TelegramBotStatus.ts`

**역할**: 텔레그램 봇 통합의 설정/토큰 상태를 판정하는 모듈. `TelegramBotBridge.ts`와 `OptionalFeatureStatus.ts`가 공용으로 사용.

**주요 export**:
- `DEFAULT_TELEGRAM_TOKEN_REF = "CONNECT_CODE_TELEGRAM_BOT_TOKEN"`
- `type TelegramBotState = "disabled" | "missing_chat_ids" | "missing_token" | "invalid_profile" | "configured"`
- `interface TelegramBotStatus { enabled, state, tokenRef?, allowedChatIds, profileId, message }`
- `telegramConfigStatus(settings): TelegramBotStatus` — 동기, 비밀값 조회 없이 설정만으로 판정(따라서 `"configured"`까지는 갈 수 있어도 토큰 자체 존재 확인은 안 함).
- `telegramStatus(settings, secrets?): Promise<TelegramBotStatus>` — 위 동기 상태가 `"configured"`가 아니면 그대로, 맞으면 실제로 토큰 비밀값을 조회해 없으면 `missing_token`으로 승격.
- `telegramStatusText(status): string`
- `isTelegramChatAllowed(settings, chatId): boolean` — 후보/허용 목록 모두 trim+선행 `+` 제거 후 문자열 일치 또는 숫자 일치로 비교.
- `resolveTelegramProfile(settings): ServerProfile | undefined` — `optional.telegram.profileId ?? activeProfileId`로 프로필 조회.

**로직 설명**: 내부 `buildTelegramStatus(settings, authChecked)`는 `disabled → invalid_profile(설정된 profileId가 profiles에 없음) → missing_chat_ids(허용 목록 비어있음) → configured` 순으로 판정하는 상태 머신이다. `authChecked` 플래그는 상태값 자체는 바꾸지 않고 `"configured"`일 때의 메시지 문구만("토큰은 /doctor에서 확인" vs "토큰이 확인됨") 달라지게 한다.

### `src/integrations/AgentUniversityBridge.ts`

**역할**: 외부 "Agent University" 엔드포인트의 설정 상태 확인 + 가용성 프로브(HTTP GET)를 구현한 모듈.

**주요 export**:
- `type AgentUniversityStatusCode = "disabled" | "missing_endpoint" | "configured" | "unavailable" | "available"`
- `interface AgentUniversityStatusResult { enabled, state, endpoint?, message }`
- `interface AgentUniversityProbe { probe(endpoint): Promise<boolean> }`
- `agentUniversityConfigStatus(settings): AgentUniversityStatusResult` — 동기, 설정만으로 `disabled`/`missing_endpoint`/`configured` 판정.
- `agentUniversityStatus(settings, probe = defaultProbe): Promise<AgentUniversityStatusResult>` — 설정 상태가 `"configured"`가 아니면 네트워크 호출 없이 그대로 반환, 맞으면 `probe.probe(endpoint)`를 호출해 `available`/`unavailable`을 판정(예외는 `unavailable`로 흡수).
- `defaultProbe` — `safeFetch(endpoint, {method:"GET"})`의 `response.ok`로 판정.

**로직 설명 및 상태 참고사항**: 이 파일 자체의 로직(설정 판정 + 실제 프로브)은 온전히 동작하도록 구현되어 있다. 다만 `src/config/Settings.ts`(이 문서의 담당 범위 밖)에서 `optional.agentUniversity`는 소스 설정값과 무관하게 항상 `{ enabled: false }`로 고정된다 — 해당 코드의 주석에 따르면 2026-07-09 사용자 요청으로 Agent University 브리지가 설정 화면에서 영구적으로 비활성화되었고, 어떤 VS Code 설정이나 환경변수로도 켤 수 없으며, 브리지/도구 코드 자체(이 파일과 `agent_university_status` 도구)는 그대로 남아 항상 `"disabled"`만 보고한다.

### `src/integrations/IntegrationRoadmap.ts`

**역할**: 통합/기능 목록을 사람이 관리하는 정적 카탈로그로 나열하는 문서/상태 참고용 모듈(실시간 검사가 아님).

**주요 export**:
- `type IntegrationStatus = "available" | "planned"`
- `interface IntegrationCapability { id, label, phase, status, summary, entryPoints: string[], guardrail }`
- `integrationCapabilities(): IntegrationCapability[]` — phase1~3에 걸친 12개 항목(profile-based-provider, anthropic-prompt-cache, mcp-bridge, plugin-host, smart-router, second-brain, parallel-agents, goal-ralph-loop, plan-execute, web-search, telegram-bridge, oauth)을 하드코딩. `telegram-bridge`와 `oauth`만 `"planned"`, 나머지는 `"available"`.
- `integrationRoadmapMarkdown(): string` — 위 목록을 `## label` 단위 Markdown으로 렌더링(상태/phase/요약/가드레일/엔트리포인트).

**로직 설명**: 각 항목의 `status`는 코드가 실제로 그렇게 동작하는지 자동으로 검증하지 않는 수기 관리 값이라 실제 구현 상태와 어긋날 수 있다 — 예컨대 `telegram-bridge`는 여기서 `"planned"`이지만 `TelegramBotBridge.ts`/`TelegramBotStatus.ts`에는 이미 상태 판정과 런타임 디스패치 경로가 구현되어 있다(텔레그램 API 자체 연동만 미완성).

### `src/integrations/FirecrawlClient.ts`

**역할**: API 키가 필요한 웹 검색 백엔드(Firecrawl) 클라이언트 — `DuckDuckGoClient`의 유료/키 기반 대안.

**주요 export**:
- `DEFAULT_FIRECRAWL_API_URL = "https://api.firecrawl.dev/v1/search"`, `DEFAULT_FIRECRAWL_KEY_REF = "CONNECT_CODE_FIRECRAWL_API_KEY"`
- `interface FirecrawlSearchResult { title, url, snippet? }`
- `class FirecrawlClient`
  - `constructor(apiUrl = DEFAULT_FIRECRAWL_API_URL)`
  - `search(query, apiKey, limit): Promise<FirecrawlSearchResult[]>` — `{query, limit}`을 JSON POST, Bearer 인증. 비-2xx면 에러.
- `resolveFirecrawlApiKey(settings, secrets?): Promise<{ref, value?}>` — ref는 `settings.optional.firecrawl.apiKeyRef ?? DEFAULT_FIRECRAWL_KEY_REF`.
- `normalizeFirecrawlResults(value, limit=5): FirecrawlSearchResult[]` — 응답의 `.data` 또는 `.results` 배열 형태 모두 수용.

**로직 설명**: `normalizeResult`는 `url`(또는 `link`)이 없는 항목은 버리고, `title`은 url로 폴백, `snippet`은 `description → snippet → markdown` 순으로 첫 값을 사용한다.

### `src/integrations/CalendarStatus.ts`

**역할**: Google Calendar 통합의 자격증명 참조/기본 캘린더 id 상수와 설정 상태 판정을 제공하는 공용 모듈. `GoogleCalendarClient.ts`와 `OptionalFeatureStatus.ts`가 함께 참조한다.

**주요 export**:
- `type CalendarStatusCode = "disabled" | "missing_auth" | "configured"`
- `interface CalendarStatusResult { enabled, state, credentialRef, calendarId, provider: "google-calendar", message }`
- `DEFAULT_CALENDAR_CREDENTIAL_REF = "CONNECT_CODE_GOOGLE_CALENDAR_CREDENTIALS"`, `DEFAULT_CALENDAR_ID = "primary"`
- `calendarConfigStatus(settings): CalendarStatusResult` — 동기, 비밀값을 확인하지 않으므로 `disabled`/`missing_auth`까지만 판정 가능.
- `calendarStatus(settings, secrets?): Promise<CalendarStatusResult>` — 실제로 자격증명 비밀값 존재 여부를 확인해 `configured` 여부까지 판정.
- `calendarCredentialRef(settings): string`

**로직 설명**: 두 함수 모두 최종적으로 `statusResult`/`messageFor` 내부 헬퍼로 수렴하며, 동기 버전은 항상 `hasCredential=false`를 가정해 최선의 상태(`missing_auth`)까지만 보고한다.

### `src/integrations/OptionalFeatureStatus.ts`

**역할**: grpc/otel/oauth/smartRouter/telegram/calendar/agentUniversity/termux/firecrawl과(외부 `src/ui/OptionalUiFeatureStatus.ts`의 추가 줄까지) 모든 부가 기능의 상태를 한 번에 모아 사람이 읽는 여러 줄 텍스트로 합성하는 조합 모듈.

**주요 export**:
- `optionalFeatureStatus(settings): string` — grpc → otel → oauth → smartRouter(인라인) → `optionalUiFeatureStatusLines(settings)`(외부 모듈 결과 스플라이스) → telegram → calendar → agentUniversity → termux(인라인) → firecrawl 순서로 줄바꿈 결합.

**로직 설명**: 내부 `oauthLine`/`grpcLine`/`otelLine`/`telegramLine`/`calendarLine`/`agentUniversityLine`/`firecrawlLine`은 각각 해당 서브시스템의 `*ConfigStatus`/`*Status` 함수(전부 동기 버전 — 비밀값 조회 없이 즉시 텍스트를 만들 수 있는 쪽)를 호출해 한 줄로 변환한다. `smartRouter`와 `termux`는 전용 상태 모듈이 없어 단순 불리언 체크만 인라인으로 처리한다. 실제 호출부(범위 밖 확인): `CliHarness.ts`의 doctor 출력과 `SlashCommandRegistry.ts`의 ToolRegistry 상태 텍스트(도구 목록 안내)에서 사용되며, `SlashCommandRegistry.ts`의 `doctorText()`는 이 함수를 호출하지 않고 grpc/calendar/agentUniversity/telegram/otel/oauth의 상태 함수를 자체적으로 다시 조합한다 — 즉 이 파일의 합성 텍스트와 `doctorText()`의 합성 텍스트는 겹치는 정보를 담고 있지만 서로 다른 두 개의 조합 경로다.

## auth/

`OAuthFlow.ts`(PKCE 흐름 실행) → `TokenStore.ts`(토큰 영속화 백엔드) → `OAuthStatus.ts`(설정/토큰 상태 판정 + provider가 실제로 쓰는 자격증명 해석) 순서로 계층을 이룬다. 현재는 Anthropic 엔진 프로필에만 지원된다.

### `src/auth/OAuthFlow.ts`

**역할**: PKCE(Proof Key for Code Exchange) 기반 OAuth authorization-code 흐름의 URL 생성, 코드 교환, 리프레시를 구현하는 클라이언트.

**주요 export**:
- `interface OAuthPkceSession { verifier, challenge, state, authorizationUrl }`
- `interface OAuthFlowOptions { authorizationEndpoint, tokenEndpoint, clientId, redirectUri, scope?, fetcher?, timeoutMs?, signal? }`
- `DEFAULT_TIMEOUT_MS = 30000`
- `class OAuthFlow`
  - `constructor(options: OAuthFlowOptions, store?: OAuthTokenStore)`
  - `start(state = randomUrlSafe(24)): Promise<OAuthPkceSession>` — 64바이트 랜덤 verifier 생성 → SHA-256 S256 challenge 계산 → `response_type=code`/`client_id`/`redirect_uri`/`code_challenge(+method)`/`state`(+선택적 `scope`)가 담긴 authorization URL을 조립. 네트워크 호출은 하지 않는다(브라우저로 열 URL만 준비).
  - `exchangeCode(code, verifier): Promise<OAuthTokenSet>` — `authorization_code` grant로 토큰 요청, `store`가 있으면 결과를 저장.
  - `refresh(refreshToken): Promise<OAuthTokenSet>` — `refresh_token` grant로 동일하게 처리.
  - `private tokenRequest(params): Promise<OAuthTokenSet>` — 아래 로직 참고.

**로직 설명**: `tokenRequest`는 자체 타임아웃 타이머와 상위(`options.signal`) abort를 하나의 `AbortController`로 합성한다(상위가 이미 abort 상태면 즉시 abort, 아니면 `once` 리스너로 연결). fetch 실패 시 컨트롤러가 abort 상태이면 "OAuth token request aborted or timed out after Nms"로 일반화하고, 아니면 원본 에러를 그대로 던진다. 응답 본문은 `readBodyText`(ProviderFetch.ts와 공유)로 같은 타임아웃/시그널을 적용해 읽는다. 실패 응답이면 `CONNECT_CODE_DEBUG=1`일 때만 `redactOAuthErrorBody`로 마스킹된 본문을 stderr에 남기고, 던지는 에러 자체에는 상태 코드만 포함한다(본문 노출은 디버그 모드 한정). 성공 시 `access_token`이 없으면 에러, `expires_in`이 있으면 `expiresAt`을 `Date.now() + expires_in*1000`으로 계산한다.

### `src/auth/OAuthStatus.ts`

**역할**: Anthropic OAuth의 설정/토큰 상태 판정과, provider 계층이 요청마다 실제로 사용할 자격증명을 해석하는 함수(`resolveAnthropicAuthCredential`)를 제공.

**주요 export**:
- `DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF`/`DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF`
- `type OAuthStatusState = "disabled" | "invalid_profile" | "unsupported_profile" | "missing_access_token" | "missing_refresh_token" | "refresh_required" | "refresh_failed" | "configured"`
- `interface OAuthStatusResult { enabled, state, profileId?, accessTokenRef?, refreshTokenRef?, expiresAt?, message }`
- `oauthConfigStatus(settings): OAuthStatusResult` — 동기, 비밀값 조회 없이 `disabled`/`invalid_profile`/`unsupported_profile`/`refresh_failed`(설정에 저장된 `lastRefreshError` 기반)/`configured`까지 판정.
- `oauthStatus(settings, secrets?): Promise<OAuthStatusResult>` — 위 상태가 `"configured"`이고 `secrets`가 있을 때만 실제 토큰까지 검사(`statusWithSecrets`).
- `oauthStatusText(status): string`
- `resolveAnthropicAuthCredential(settings, profile, secrets): Promise<AuthCredential | undefined>` — 아래 로직 참고.

**로직 설명**: `resolveAnthropicAuthCredential`은 `optional.oauth.enabled`이고, 이 프로필이 OAuth 대상 프로필(`isOAuthTargetProfile`)이며, 엔진이 `"anthropic"`일 때만 OAuth 경로를 탄다 — 상태가 `"configured"`면 액세스 토큰을 읽어 `{type:"bearer", value}`로 반환하고, `"refresh_required"`면 **의도적으로 `undefined`를 반환**한다(주석: 만료된 토큰을 그대로 흘려보내 조용한 401을 만들지 말고 호출자가 정식 인증 오류를 내도록 함). OAuth가 적용되지 않는 모든 경우엔 `secrets.getAuthCredential`(있으면) 또는 `defaultSecretRef(profile)` 기반 일반 API 키 조회로 폴백한다. 내부 `buildOAuthConfigStatus`/`statusWithSecrets`는 각각 `disabled→invalid_profile→unsupported_profile(anthropic 외 엔진)→refresh_failed→configured`, `missing_access_token→configured(미만료)→missing_refresh_token→refresh_required(만료+리프레시 토큰 있음)` 순서의 상태 머신이다. `isExpired`는 `expiresAt`이 없거나 파싱 불가하면 "만료 아님"으로 처리(불필요한 리프레시를 강제하지 않는 쪽으로 fail-open). `redactSecretText`는 상태 메시지에 원본 리프레시 에러를 그대로 노출하기 전에 Bearer/`sk-`/일반 장문 토큰 패턴을 마스킹한다.

### `src/auth/TokenStore.ts`

**역할**: OAuth 토큰 영속화의 인터페이스와 두 구현체(비밀 저장소 기반, 파일 기반)를 제공.

**주요 export**:
- `interface OAuthTokenSet { accessToken, refreshToken?, tokenType?, expiresAt?, scope? }`
- `interface OAuthTokenStore { load(), save(tokens), clear() }`
- `class SecretOAuthTokenStore implements OAuthTokenStore` — `ApiKeyStore` 기반.
  - `constructor(secrets, accessTokenRef, refreshTokenRef, metadata?: {expiresAt?, scope?, tokenType?})`
  - `load()` — 액세스 토큰 비밀값이 없으면 `undefined`, 있으면 리프레시 토큰도 읽어 생성자 `metadata`(비밀이 아닌 부가 정보)와 합쳐 반환.
  - `save(tokens)` — 액세스 토큰은 항상 저장, 리프레시 토큰은 있을 때만(응답에 새 리프레시 토큰이 없으면 기존 값을 건드리지 않음).
  - `clear()` — 두 비밀값 모두 삭제.
- `class FileOAuthTokenStore implements OAuthTokenStore` — 평문 JSON 파일 기반(SecretStorage가 없는 환경용).
  - `constructor(filePath)`
  - `load()` — 파일이 없으면 `undefined`, `accessToken`이 비어있지 않은 문자열일 때만 유효로 간주.
  - `save(tokens)` — 부모 디렉터리 생성 후 `writeJsonAtomic(filePath, tokens, {mode: 0o600})`로 소유자 전용 권한으로 원자적 저장(주석: 기본 umask면 다른 사용자도 읽을 수 있어 의도적으로 제한).
  - `clear()` — 파일 삭제(없어도 에러 무시).

## grpc/

### `src/grpc/GrpcHeadlessServer.ts`

**역할**: gRPC 헤드리스 서버의 활성화 상태/의존성 존재 여부를 보고하는 상태 관리자 — **이 파일 안에는 실제 gRPC 리스너를 여는 코드가 없다**(소켓 바인딩, `@grpc/grpc-js` 서버 생성 없음). `start()`/`stop()`은 인메모리 불리언만 토글하는 자리표시자(placeholder) 성격의 상태 머신이다.

**주요 export**:
- `type GrpcServerState = "disabled" | "missing_dependency" | "stopped" | "running"`
- `interface GrpcServerStatus { enabled, state, dependency: {name:"@grpc/grpc-js", available}, host, port, activeProfileId, engine, runtime: "ConversationRuntime", message }`
- `interface GrpcHeadlessServerOptions { dependencyAvailable?: () => boolean }` — 테스트에서 의존성 유무를 주입하기 위한 시드.
- `class GrpcHeadlessServer`
  - `constructor(settings, options = {})`
  - `status(): GrpcServerStatus` — `disabled`(기능 꺼짐) → `missing_dependency`(켜졌지만 `@grpc/grpc-js` 미설치) → `stopped`/`running`(내부 `running` 플래그 기준). 활성 프로필의 id/engine도 항상 포함.
  - `start(): Promise<GrpcServerStatus>` — 현재 `stopped`면 `running=true`로 바꾸고 재계산된 상태 반환(그 외 상태에서 호출해도 안전한 no-op).
  - `stop(): Promise<GrpcServerStatus>` — 무조건 `running=false`.
- `grpcStatus(settings): GrpcServerStatus` — `new GrpcHeadlessServer(settings).status()` 편의 함수.

**로직 설명**: `dependencyAvailable()`은 `require.resolve("@grpc/grpc-js")`가 성공하는지로 판정하며(옵션으로 override 가능), 시작/중지가 실제 프로세스/소켓에 영향을 주지 않으므로 이 클래스는 "설정 화면에 보여줄 상태"만 정직하게 계산하는 얇은 계층이다. `IntegrationRoadmap.ts`의 12개 카탈로그 항목에도 grpc는 포함되어 있지 않다.

## i18n/

`en.ts`/`ko.ts`는 데이터(문자열 테이블)만 담고 로직이 없다. `index.ts`는 웹뷰 UI용 **정적** 문자열 번들을 언어에 따라 통째로 바꿔 끼우는 선택 로직이고, `runtimeMessages.ts`는 완전히 별개의 메커니즘으로 런타임이 이미 영어로 보간해 emit한 **동적** 상태/오류 메시지를 정규식으로 사후 번역한다 — 서로 en.ts/ko.ts 테이블을 참조하지 않는다.

**(12회차 R12-4)** `runtimeMessages.ts`의 규칙 목록에 provider 계층이 **네트워크 이전에** 던지는 설정 오류 셋이 추가됐다(`… requires a model` ×2, `Unsupported provider engine: X`). 그전까지 이 모듈은 런타임이 emit하는 상태·복구 문구만 다뤘고, provider가 `throw new Error(…)`로 던진 문자열은 목록에 없어 데스크톱의 "원인:" 줄로 그대로 흘러갔다 — R9-7이 그 윗줄(`publicLine`)을 한국어로 고쳤을 때 이 줄은 그대로 뒀기 때문이다. **HTTP 오류(`… failed: 401 …`)는 일부러 넣지 않았다**: 그 본문은 서버 자신의 말이고 곧 증거이며, 증거를 옮겨 적으면 지어내는 것이 된다. 그 경우 "무엇을 해야 하나"는 `describeRunStop`의 한국어 카드가 답한다(R12-1).

**(12회차 R12-7)** 두 축이 갈리는 문제도 여기서 온다. 웹뷰는 이 번들로 문자열을 고르면서 날짜·시각은 `Intl` 기본값(= OS 로캘)으로 지어, 한국어 Windows + 영어 VS Code에서 한 줄 안에 두 언어가 섞였다. 이제 `i18n:update` 메시지가 번들과 함께 **해석된 로캘**을 실어 보낸다(`WebviewMessage`의 선택 필드 `locale`).

### `src/i18n/index.ts`

**역할**: 웹뷰가 쓸 `I18nBundle`(문자열 사전)을 언어 설정에 따라 조립하는 진입점. `runtimeMessages.ts`의 함수를 재노출.

**주요 export**:
- `export { localizeRuntimeMessage } from "./runtimeMessages.js"`
- `type I18nBundle = Record<string, string>`
- `webviewI18nBundle(language: LanguageSetting|OutputLanguageSetting = "auto"): I18nBundle` — `language === "ko"`면 `{...en, ...ko}`(ko가 모든 키를 덮어씀 — 현재 ko.ts가 en.ts와 동일한 키셋이라 사실상 전부 한국어), 그 외(“auto” 포함 무엇이든)는 `{...en}`.

**로직 설명**: `"auto"`는 이 함수 안에서 실제 로케일로 해석되지 않는다 — 즉 `"auto"`는 이 계층에서 `"en"`과 동일하게 동작하며, 사용자 로케일 판정은 호출자가 이미 끝내고 `"ko"`/그 외 값으로 넘겨줘야 한다.

### `src/i18n/en.ts`

**역할**: 웹뷰 UI의 기본(영어) 문자열 테이블 — 시스템에 존재하는 모든 i18n 키가 여기 처음 정의된다.

**주요 export**: `const en = {...} as const` — `app.name`, `welcome.title`/`subtitle`, `placeholder.input`, `hint.input`, `action.*`(설정/내보내기/새 채팅/닫기/스킬/첨부/중지/전송/재생성 등 버튼 라벨), `sessions.*`(채팅 목록 관련 문자열), `settings.*`, `label.you`/`label.assistant`, `notice.configChanged`, `error.generic` — 총 26개 키.

### `src/i18n/ko.ts`

**역할**: `en.ts`와 동일한 키셋의 한국어 번역 테이블.

**주요 export**: `const ko = {...} as const` — en.ts와 정확히 동일한 26개 키를 한국어로 번역. `webviewI18nBundle`의 `{...en, ...ko}` 스프레드로만 소비되므로 원래는 재정의하고 싶은 키만 넣어도 되지만, 현재는 모든 키를 재정의하고 있다(en.ts와 완전히 동일한 키 커버리지).

### `src/i18n/runtimeMessages.ts`

**역할**: `ConversationRuntime`/스톨 감시/루프 감지/복구 로직이 이미 영어로 보간해 emit한 상태·오류 메시지를, 각 호스트의 렌더링 경계(CLI `ttyRenderer`, VSIX `forwardRuntimeEvent`)에서 정규식 매칭으로 사후 번역하는 별도 메커니즘.

**주요 export**:
- `RULES: Array<{re: RegExp; ko: string}>` (비공개) — 약 29개의 "정확한 영어 메시지 형태를 앵커링한 정규식 → 한국어 템플릿" 쌍. 반복/타임아웃/카운트 등 동적 부분은 캡처 그룹으로 잡아 한국어 템플릿의 `$1`/`$2` 등 백레퍼런스로 그대로 재삽입한다.
- `localizeRuntimeMessage(message: string, language: LanguageSetting|OutputLanguageSetting = "auto"): string` — `language !== "ko"`이거나 메시지가 빈 문자열이면 그대로 반환(`webviewI18nBundle`과 동일하게 정확히 `"ko"`가 아니면 전부 영어 취급). 그 외엔 `RULES`를 순서대로 시도해 첫 매치의 `.replace()` 결과를 반환하고, 아무것도 매치되지 않으면 원문(영어)을 그대로 반환한다(실패가 아니라 "번역 대상 아님"으로 취급하는 우아한 폴백).

**(19회차 R19-1)** `RecoveryRecipes.ts`의 여섯 문장과 `ProviderFetch`의 타임아웃 문장이 추가됐다(규칙 7개). 그전까지 이 목록에 **재시도 안내가 하나도 없어서**, 재시도가 일어나는 모든 경로(네트워크·타임아웃·레이트리밋·provider·권한·입력)가 한국어 화면에 영어로 떴다. 배선은 처음부터 옳았다 — `DesktopAgentRuntime`은 `localizeRuntimeMessage`를 부르고 있었고, 위 "로직 설명"의 (3)번 성질(커버되지 않으면 조용히 영어로 남는다)이 그대로 화면이 된 것이다. 이 결함 형태를 테스트가 잡도록 `test/r19-fixes.test.ts`는 `FailureKind`를 **목록으로 돌며** recipe마다 번역 여부를 확인한다 — 새 kind에 recipe만 넣고 번역을 빠뜨리는 것이 원래 결함이기 때문이다. timeout 문장이 권하는 `requestTimeout`·`max tokens`는 실제로 사용자가 바꿀 수 있는 설정이므로(둘 다 `rendererWritable`·tier `basic`) 조언을 지우지 않고 그 값이 있는 화면 이름(`설정 › 모델·생성`)을 한국어 문구에 붙였다. `fetch failed`는 Node의 문자열이라 **넣지 않는다** — R12-4가 HTTP 본문에 대해 세운 것과 같은 기준(증거는 옮기지 않는다)이다.

**로직 설명**: 파일 상단 주석이 설계 의도를 설명한다 — 런타임 루프 깊숙한 여러 emit 지점마다 i18n 키를 새로 꿰매 넣는 대신(변경 빈도가 높고 "하드닝된" 루프 로직을 건드리는 위험이 크다는 이유), 이미 보간된 영어 문자열을 정규식으로 역-매칭해 딱 하나의 렌더링 경계에서만 번역한다. 이 설계의 결과: (1) `RULES`가 커버하는 ~29개 템플릿만 번역된다, (2) 런타임의 emit 지점에서 영어 문구를 조금이라도 바꾸면 이 파일의 해당 정규식이 컴파일 타임 연결 없이 조용히 깨진다(둘 사이에 타입/참조로 강제되는 연결이 없음), (3) 커버되지 않는 메시지는 에러 없이 그냥 영어로 남는다.

## telemetry/

### `src/telemetry/otel/OtelWrapper.ts`

**역할**: OpenTelemetry 활성화 상태 판정과, 민감 정보가 span 속성에 섞이지 않도록 필터링하는 span 기록 래퍼. **실제 OTLP 익스포터/네트워크 전송 코드는 이 파일에 없다** — `GrpcHeadlessServer.ts`와 같은 "자리표시자" 성격으로, span은 오직 인메모리 배열에 쌓이고 `recordedSpans()`로 다시 읽힐 뿐 어디로도 실제 전송되지 않는다.

**주요 export**:
- `interface OtelSpan { name, attributes: Record<string, string|number|boolean> }`
- `type OtelStatusState = "disabled" | "missing_endpoint" | "configured"`
- `interface OtelStatus { enabled, state, message }`
- `isSafeAttributeKey(key: string): boolean` — `SENSITIVE_PATTERNS`(`prompt`/`message`/`content`/`secret`/`api[_-]?key`/`token`/`password`/`file`, 모두 대소문자 무시 부분일치) 중 하나도 매치되지 않아야 true. 의도적으로 넓게 잡혀 있어 예컨대 `file`이 포함된 이름은 실제 파일 내용이 아니어도 전부 차단된다.
- `otelStatus(settings): OtelStatus` — `disabled` → `missing_endpoint`(켜졌지만 endpoint 없음) → `configured`.
- `otelStatusText(status): string`
- `class OtelWrapper`
  - `constructor(settings)`
  - `isEnabled(): boolean` — `otelStatus(settings).state === "configured"`.
  - `status(): string`
  - `span(name, safeAttributes={}): OtelSpan` — 주어진 속성을 `isSafeAttributeKey`로 걸러 안전한 것만 담아 span 객체를 만든다(속성 전체가 아니라 개별 키만 드롭됨).
  - `recordSpan(name, safeAttributes={}): OtelSpan` — `span()`으로 필터링된 span을 만들고, `isEnabled()`일 때만 내부 배열에 push(항상 span 객체 자체는 반환).
  - `recordedSpans(): OtelSpan[]` — 지금까지 기록된 span들의 복사본.

**로직 설명**: span *생성*(필터링 포함)은 활성화 여부와 무관하게 항상 일어나지만, 배열에 *보관*되는지는 `isEnabled()`로 게이트된다. 클래스 자체에 실제 SDK/exporter 연동이 없으므로, 이 래퍼가 보장하는 것은 "민감 키 필터링 규칙"과 "활성화 상태 판정"뿐이고, 실제 텔레메트리 전송은 (있다면) 이 파일 밖에서 이루어져야 한다.

## types/

### `src/types/vscode-shim.d.ts`

**역할**: 실제 `@types/vscode` 패키지나 확장 호스트 없이도(CLI/`node:test` 환경에서) 코드가 타입체크되도록, `vscode` 모듈의 필요한 부분만 손으로 선언한 앰비언트 타입 파일. 런타임 코드는 없다.

**요약**: `Thenable<T>`, `SecretStorage`, `ExtensionContext`(subscriptions/globalState/workspaceState/secrets/extensionUri/extension.packageJSON), `Uri`, `Webview`/`WebviewView`/`WebviewViewProvider`, `TextDocument`/`Selection`/`TextEditor`, `QuickPickItem`/`InputBoxOptions`/`QuickPickOptions`, `commands`(registerCommand/executeCommand), `window`(showInformationMessage/showWarningMessage 2개 오버로드/showErrorMessage/showQuickPick 4개 오버로드/showInputBox/showOpenDialog/showSaveDialog/registerWebviewViewProvider/activeTextEditor/showTextDocument), `ConfigurationTarget` enum, `workspace`(getConfiguration의 get/inspect/update, workspaceFolders, onDidChangeConfiguration, openTextDocument, fs.readFile/writeFile), `Uri` 정적 헬퍼(joinPath/parse/file), `Position`/`Range`/`Location`, `DiagnosticSeverity` enum과 `Diagnostic`, `DocumentSymbol`/`SymbolKind`(LSP 스타일 전체 심볼 종류), `TextEdit`/`WorkspaceEdit`, `languages`(getDiagnostics, `Uri` 유무 오버로드). 실제 `vscode` 타입 전체가 아니라 `src/` 안에서 실제로 쓰이는 형태만 모델링한 부분 집합이다(예: `TreeView`, `StatusBarItem`, `Terminal`, `Task` API는 없음).

### `src/types/node-shim.d.ts`

**역할**: 전체 `@types/node` 없이 최소 CLI 타깃으로 타입체크할 수 있도록, Node.js 내장 모듈의 필요한 부분만 손으로 선언한 앰비언트 타입 파일.

**요약**: 축소된 전역 `process`(argv/execPath/pid/platform/env/cwd/kill/exitCode/on/once, `stdin`은 isTTY/setEncoding/on/off(2개 오버로드)/once/resume/pause, `stdout`/`stderr`는 write만), 전역 `require`/`require.resolve`, 전역 `Buffer`(byteLength, `from` 2개 오버로드), 전역 `TextEncoder`/`TextDecoder`. 모듈 선언: `node:fs/promises`(FileHandle, mkdir/mkdtemp/open/readFile/rename/symlink/unlink/rm/chmod/writeFile 2개 오버로드/appendFile/readdir 2개 오버로드/stat/realpath/access), `node:fs`(existsSync/readFileSync/readdirSync/realpathSync — 동기 버전), `node:path`(join/resolve/relative/dirname/basename/isAbsolute/sep, `posix`/`win32` 서브 객체), `node:os`(homedir/tmpdir/EOL), `node:child_process`(NodeReadable/ChildProcess/ChildProcessWithoutNullStreams, `execFile` 2개 오버로드 — buffer 인코딩 우선 오버로드가 코드페이지 인식 디코딩을 위해 먼저 오는 이유가 주석으로 설명됨 —, `spawn`, `spawnSync`), `node:readline`(Interface/createInterface), `node:dns/promises`(`lookup`, `{all:true}`), `node:crypto`(`randomUUID`, `Hash`/`createHash`), `node:assert/strict`(equal/notEqual/deepEqual/throws/rejects/ok/match/doesNotMatch, default export), `node:test`(default `test(name, fn)`). `vscode-shim.d.ts`와 마찬가지로 `src/`/`test/`가 실제로 쓰는 것만 선언한 의도적 부분 집합이다.

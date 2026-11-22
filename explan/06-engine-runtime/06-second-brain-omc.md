# Engine Runtime — Second Brain / OMC 통합

이 섹션은 두 그룹을 다룬다. 하나는 Second Brain(OKF 볼트 기반 개인 지식베이스)의 저장→임베딩/그래프→컴파일→검색 파이프라인(`OkfVaultStore`, `BrainEmbedder`, `BrainVectorStore`, `BrainGraph`, `OpenKbCompiler`, `VaultIndexRetriever`)이고, 다른 하나는 OMC(oh-my-claudecode) 호환 레이어 — 메모리 저장소(개인 노트패드/프로젝트 메모리/공유 메모리), 정적 카탈로그(에이전트/스킬/훅), 그리고 알림/rate-limit/ccg 유틸리티다. **Second Brain 기능은 `secondBrain.enabled` 기본값이 `false`(schema.ts, Agents.md §10.2 정책)** 이므로 아래 코드는 실제 소스 그대로 문서화하되, 사용자가 명시적으로 켜기 전까지는 호출되지 않는 비활성 경로임을 유의해야 한다(이 문서화 작업 자체가 활성화를 의미하지 않음).

## Second Brain 파이프라인

### `src/engine/runtime/OkfVaultStore.ts`

**역할**: Second Brain의 저장소 계층 — OKF(Open Knowledge Format) **v0.2**(2026-10-15부터, 그 전에는 v0.1) 번들이자 Obsidian 볼트로 구조화된 노트를 파일시스템에 저장/조회/검색한다. concept/entity/summary/raw 4개 레이어 + index.md/log.md 두 예약 파일로 구성되며, 파이프라인의 "저장" 단계로서 `OpenKbCompiler`(컴파일)와 `VaultIndexRetriever`(검색)가 공통으로 의존하는 기반 스토어다.

**주요 export**:
- `type BrainNoteType = "concept" | "entity" | "summary"`
- `const OKF_VERSION = "0.2"` — 이 스토어가 쓰는 판. `/brain validate`·`/brain migrate` 문구도 이것을 쓴다.
- `interface BrainSource { id, resource }` — OKF v0.2 `sources[]` 항목(§5.1). 컴파일된 페이지는 원본 raw 노트를 `/raw/<id>`(번들 경로)로 가리킨다.
- `interface BrainNote { id, type, title, description?, tags, source, createdAt, updatedAt, body, file, generatedBy?, sources? }` — `id`는 vault-relative 경로에서 `.md`를 뗀 OKF concept ID(예: `concepts/cache-invalidation`). `generatedBy`는 v0.2 `generated.by`.
- `interface BrainSearchHit { note, score, snippet }` / `interface BrainSemanticHit { note, score, snippet }`
- `interface BrainCaptureInput { content, question?, title?, description?, tags?, source?, type?, sources? }`
- `interface BrainRawNote { id, sessionId, createdAt, compiled, question, answer, compileAttempts, compileSkipped?, file, generatedBy? }` — raw 레이어(원문 Q&A, 절대 임베딩·검색되지 않는 영구 아카이브)의 레코드.
- `interface BrainRawCaptureInput { answer, question?, sessionId? }` / `interface BrainRawFilter { sessionId?, excludeSessionId?, olderThan? }`
- `interface BrainCleanupResult { removedNarration, removedDuplicates, scanned }`
- `interface OkfConformanceIssue { file, reason }` / `interface OkfConformanceResult { ok, scanned, issues, legacyV01 }` — `legacyV01`은 v0.1 필드(`timestamp`)만 있는 파일 수. 적합(§11은 관대)이므로 이슈가 아니다.
- `interface OkfV02MigrationResult { migrated, skipped }`
- `const MAX_RAW_COMPILE_ATTEMPTS = 3` — export되어 `OpenKbCompiler`가 로그 메시지에서 재사용.
- `looksLikeOrchestrationNarration(text: string): boolean` — plan/phase 실행 프롬프트가 그대로 캡처된 오염 노트를 탐지(epoch 단위 phase id 하나만으로도 확정, 아니면 구조 마커 2개 이상 필요).
- `resolveBrainPath(settings: Pick<SecondBrainSettings, "path">): string` — `secondBrain.path` 미설정 시 `~/.connect-code/brain`.
- `class OkfVaultStore`
  - `constructor(settings, embedder?)` — embedding 기본 활성화(로컬 오프라인), `obsidian.emitWikilinks` 기본 true, `writeObsidianConfig` 기본 false.
  - `conceptsDir() / entitiesDir() / summariesDir() / rawDir() / indexFile() / logFile(): string`
  - `captureRaw(input: BrainRawCaptureInput): Promise<BrainRawNote>` — 원문 저장. 최근 50개(`DEDUP_SCAN_LIMIT`) 안에 동일 정규화 내용이 있으면 새로 쓰지 않고 기존 것을 반환.
  - `listRaw(filter?) / listPendingRaw(filter?): Promise<BrainRawNote[]>`
  - `markRawCompiled(id): Promise<void>` / `recordRawCompileAttempt(id): Promise<number>` — 컴파일 실패 시 시도 횟수를 누적하고, `MAX_RAW_COMPILE_ATTEMPTS` 도달 시 강제로 `compiled=true, compileSkipped=true`.
  - `cleanup(): Promise<BrainCleanupResult>` — 전 레이어에서 orchestration 내레이션과 레이어 내 중복을 제거, 필요 시 벡터 재색인 + index.md 재생성.
  - `capture(input: BrainCaptureInput): Promise<BrainNote>` — 콘텐츠를 concept/entity/summary 노트로 저장(같은 type+title 기존 노트는 덮어써서 갱신), 관련 노트 링크 섹션 추가, 벡터 색인, index.md/log.md 갱신까지 한 번에 수행.
  - `semanticSearch(query, limit=5): Promise<BrainSemanticHit[]>` / `hybridSearch(query, limit=5): Promise<BrainSearchHit[]>` — hybrid는 lexical 50% + semantic 50% 블렌드(semantic이 비면 lexical만).
  - `reindex(): Promise<number>` / `vectorCount(): Promise<number>`
  - `list(limit=500, type?): Promise<BrainNote[]>` — 최신 수정 순.
  - `search(query, limit=5): Promise<BrainSearchHit[]>` — 토큰 스코어링(title×3, tags×2, body×1, 최대 5회 캡).
  - `graphify(opts?: { semantic?, threshold?, topK? }): Promise<BrainGraph>` — 링크 그래프(+옵션 semantic edge).
  - `topology(): Promise<string>` — 태그 빈도 요약.
  - `rebuildIndex(): Promise<void>` — index.md 전체 재생성(부분 패치가 아닌 항상 전체 재구성). 루트 index이므로 `okf_version: "0.2"` 하나만 frontmatter로 둔다(§8·§12).
  - `appendLog(entries: string[]): Promise<void>` — log.md에 날짜별 append(최신 날짜가 파일 위쪽에 오도록 삽입). `capture()`는 관례 라벨 `**Creation**`/`**Update**`를 붙인다.
  - `validateConformance(): Promise<OkfConformanceResult>` — OKF v0.2 conformance 체크: 비예약 `.md`의 파싱 가능한 frontmatter와 `type`, 루트 index.md는 `okf_version`만, log.md 날짜 머리글 `YYYY-MM-DD`, `generated`가 있으면 `by` 필수.
  - `migrateToOkfVault(): Promise<{ migrated: number }>` — 구 `notes/` 레이아웃을 `concepts/`로 1회성 비파괴 마이그레이션.
  - `migrateToOkfV02(): Promise<OkfV02MigrationResult>` — v0.1 frontmatter를 v0.2로 제자리 이식. `timestamp:` 한 줄을 `generated: { by, at }`로 바꾸고(같은 자리·같은 줄 끝) 나머지는 바이트 그대로, 임시 파일+rename, 재실행 무해. 세션 시작 훅과 `/brain migrate`가 부른다.
- `parseRawNote(content, file): BrainRawNote | undefined` / `parseNote(raw, file, fallbackType?): BrainNote | undefined` — frontmatter 파서(둘 다 export되어 다른 모듈에서 재사용).
- `resolveBrainEmbedder(brain, secrets?): Promise<BrainEmbedder>` — remote 설정+키가 있으면 remote, 아니면 local 임베더로 폴백.

**로직 설명**: `capture()`는 "같은 type+title 노트가 이미 있으면 새 파일을 만들지 않고 그 파일을 덮어쓴다"는 cross-document synthesis 규칙으로 재컴파일마다 중복 페이지가 쌓이지 않게 한다(`createdAt`은 기존 값 보존, `updatedAt`만 갱신). `findRelatedConcepts()`는 새 콘텐츠에 기존 노트 제목 토큰의 절반 이상이 등장하면 관련 노트로 채택해 "## 관련 개념" 섹션에 OKF 링크(항상)와 wikilink(설정 시)를 함께 적는다 — 두 링크 형식이 서로 다른 방식(id 기반 vs title 기반)으로 같은 노드를 가리키므로 `BrainGraph`가 둘 중 하나만 있어도 해석 가능하고 Obsidian 앱이 아예 없어도 무방하다. `captureRaw()`의 중복 탐지는 narration 루프가 동일 텍스트를 반복 캡처해 vault가 폭증하는 것을 막는 방어(Plan 69 SB-3). `cleanup()`은 narration을 먼저 지우고(구조적 마커 기반) 그다음 레이어별 중복을 지우는데, 레이어별로 분리한 이유는 raw 노트에서 파생된 concept 노트가 "raw의 중복"으로 오인 삭제되지 않게 하기 위함이다. `rebuildIndex()`는 항상 전량 재생성(볼트가 ~500 노트로 유계라 비용 감당 가능)이라 증분 패치 버그로 index.md가 실제 노트와 어긋날 수 없다.

**OKF v0.2 (2026-10-15)**: 스펙 `GoogleCloudPlatform/knowledge-catalog/okf/SPEC.md` v0.2 §13 의 breaking 변경 — `timestamp` → `generated: { by, at }` — 과 additive 필드 `sources`·root `okf_version` 을 따른다. 노트 frontmatter 순서는 `type, title, description?, tags, generated, sources?, id, source, createdAt, updatedAt` 이다. 앞의 여섯이 OKF 필드이고, 뒤의 넷은 이 스토어의 extension key 다(스펙이 허용한다). actor(§7)는 앱·에이전트가 만든 내용이면 `connect-code/<버전>`, 사람이 `/brain save` 로 친 내용이면 `human:local-user` 다(스펙의 MUST). OS 계정명은 쓰지 않는다 — 동기화·공유될 수 있는 볼트의 모든 노트에 개인 식별자가 실린다. v0.1 에서 옮긴 노트는 만든 버전이 기록된 적이 없으므로 `connect-code/unknown` 이다. 값에 YAML 특수 문자(`: ` 등)가 들면 JSON 문자열(YAML 큰따옴표 스칼라)로 써서 frontmatter 가 실제 YAML 파서로도 읽히게 한다 — v0.1 시절 작성기는 `title: Cache: x` 같은 깨진 YAML 을 낼 수 있었다. 읽기 쪽은 `generated.at` → `timestamp` 순으로 되돌아가 v0.1·v0.2 노트를 모두 읽고, CRLF(Windows 의 Obsidian) 노트도 읽는다(전에는 조용히 목록에서 빠졌다). 독자는 셋이다.
- `FRONTMATTER_RE` 는 모든 독자와 이식이 함께 쓰는 블록 경계다.
- `readFrontmatterMap` 은 한 단계 블록 컬렉션(`tags:\n  - a`, `generated:\n  by: …`)을 flow 로 접어 읽는다.
- `unquoteYamlScalar` 는 JSON 문자열 하나일 때만 따옴표를 푼다. v0.1 이 날것으로 쓴 `"a" and "b"` 제목의 뜻을 바꾸지 않기 위해서다.

`v02PortPlan` 은 `validateConformance.legacyV01` 과 `migrateToOkfV02` 가 같은 규칙으로 세게 한다. 이식하지 않는 경우는 둘이다. 빈 `generated:` 는 날짜를 잃지 않게 사람이 고친다. raw 가 아니면서 `source` 가 없는 손노트에는 기계 actor 를 찍지 않는다. `replaceIfUnchanged` 는 rename 직전에 다시 읽어 끼어든 쓰기를 덮지 않는다.

### `src/engine/runtime/BrainEmbedder.ts`

**역할**: Second Brain 노트를 검색 가능한 고정 벡터 공간으로 임베딩하는 두 구현체(로컬 해시 기반 오프라인 임베더, 원격 OpenAI-호환 `/v1/embeddings` 임베더)와 그 선택 팩토리.

**주요 export**:
- `interface BrainEmbedder { readonly model: string; embed(text: string): Promise<number[]> }` — `model` 라벨은 임베딩 공간을 식별(검색 시 같은 model끼리만 비교).
- `localEmbed(text: string, dim = 256): number[]` — feature hashing(FNV-1a) 기반 결정론적 벡터 생성.
- `cosineSimilarity(a: number[], b: number[]): number` — 두 벡터가 단위 길이라는 전제하에 내적으로 계산.
- `interface BrainEmbeddingConfig { enabled, mode: "local" | "remote", dim, model?, endpoint? }`
- `createBrainEmbedder(config?: BrainEmbeddingConfig, apiKey?: string, timeoutMs = 30000): BrainEmbedder` — `mode==="remote" && endpoint && model` 조건 미충족 시 local로 폴백(자격 없는 remote 설정도 capture를 절대 깨지 않음).

**로직 설명**: `embedTokens`는 라틴/숫자 단어에서는 단어 자체와 경계 패딩된 3-gram(형태 변형 정렬을 위한 subword feature)을 뽑고, CJK 문자에는 문자 bigram(한국어/중국어 정렬에 유리)을 뽑는다. `localEmbed`는 각 토큰을 FNV-1a 해시 후 `%dim`으로 버킷에 매핑하고 sublinear TF(`1 + log(tf)`)를 더해 반복 토큰의 영향을 완화한 뒤 L2 정규화한다. **부호 없는(항상 양수) 가중치**를 의도적으로 사용해 서로 다른 토큰이 우연히 반대 부호로 상쇄되는 일이 없게 하며, 이는 코사인 유사도가 "공유 피처가 많을수록 항상 커진다"는 단조성을 보장하기 위한 설계라고 주석에 명시되어 있다. `RemoteBrainEmbedder`는 응답 벡터를 자체적으로 L2 정규화해 공급자 스케일링과 무관하게 `cosineSimilarity`가 내적으로 성립하게 만든다. 모든 벡터 레코드가 `model` 라벨을 갖는 이유는 로컬↔원격 임베딩 공간이 서로 호환되지 않기 때문 — 설정을 바꾸면 `reindex()` 전까지 새 벡터만 검색되고 기존 벡터는 무시된다.

### `src/engine/runtime/BrainVectorStore.ts`

**역할**: 노트 하나당 임베딩 벡터 하나를 JSONL로 영속하는 Second Brain 벡터 인덱스. 코사인 검색은 같은 embedding model의 레코드로만 스코프된다.

**주요 export**:
- `interface BrainVectorRecord { id, title, model, vector, updatedAt }`
- `interface BrainVectorHit { id, title, score }`
- `class BrainVectorStore`
  - `constructor(basePath: string)`
  - `all(): Promise<BrainVectorRecord[]>` — JSONL 라인 파싱, 손상된 라인은 스킵.
  - `upsert(record: BrainVectorRecord): Promise<void>` — 파일 락 하에 같은 id를 필터링한 뒤 append(사실상 전체 재작성).
  - `replaceAll(records: BrainVectorRecord[]): Promise<void>` — `reindex()`용 전체 교체.
  - `remove(id: string): Promise<void>`
  - `search(queryVector: number[], model: string, limit = 5): Promise<BrainVectorHit[]>` — `model`과 벡터 길이가 모두 일치하는 레코드만 비교, `score > 0`인 것만 반환.
  - `count(): Promise<number>`

**로직 설명**: 볼트가 ~500 노트로 유계라는 전제하에 `upsert`/`replaceAll` 모두 "전체를 읽고 전체를 다시 쓰는" 단순한 전략을 택했다(append-only log의 컴팩션 로직이 불필요). 모든 쓰기는 `withFileLock`으로 감싸 동시 쓰기 경쟁을 막는다. `search()`는 `rec.model !== model || rec.vector.length !== queryVector.length`인 레코드를 건너뛰어 임베딩 공간이 다른 벡터끼리 비교되는 것을 원천 차단한다.

### `src/engine/runtime/BrainGraph.ts`

**역할**: 볼트 노트를 노드로, `[[wikilink]]`와 OKF 번들-상대 마크다운 링크(그리고 선택적 semantic 유사도)를 엣지로 하는 지식 그래프를 순수 인메모리로 구성하고, 텍스트/Mermaid/Graphviz DOT 세 가지 형식으로 렌더링한다.

**주요 export**:
- `interface BrainGraphNode { id, title, tags, degree }` / `interface BrainGraphEdge { from, to, kind: "link" | "semantic" }` / `interface BrainGraph { nodes, edges }`
- `interface BrainGraphMetrics { nodeCount, edgeCount, linkEdges, semanticEdges, hubs, orphans, components }`
- `extractWikiLinks(body: string): string[]` — `[[Title|alias]]`에서 target(`|` 앞부분)을 추출.
- `extractOkfLinks(body: string): Array<{ text, href }>` — `[text](/concepts/id)` 형태(이미지 임베드 `!`는 제외, 외부 `http(s)://` 링크 제외)에서 href를 concept-id 형태로 정규화.
- `buildBrainGraph(notes: BrainNote[]): BrainGraph` — 두 링크 형식을 모두 해석(title/id 매칭, 실패 시 dangling으로 드롭)해 방향 엣지를 만들고 degree는 무방향으로 집계.
- `applyDegrees(nodes: Map<string, BrainGraphNode>, edges: BrainGraphEdge[]): void` — 엣지 리스트로부터 degree를 재계산(export되어 semantic edge 추가 후 재계산에도 재사용됨).
- `graphMetrics(graph: BrainGraph, hubLimit = 5): BrainGraphMetrics` — union-find(path compression)로 연결 컴포넌트 수를 계산, hub(degree 내림차순)/orphan(degree=0) 목록 산출.
- `renderGraphSummary(graph) / renderMermaid(graph) / renderDot(graph): string`

**로직 설명**: `OKF_LINK_RE`는 negative lookbehind(`(?<!!)`)로 이미지 임베드를 제외하고, href가 `/`로 시작하거나 `.md`로 끝나되 `http(s)://`는 아닌 것만 매치해 외부 링크를 개념 링크로 오인하지 않는다. `buildBrainGraph`는 wikilink는 title(소문자 비교)로, OKF 링크는 id 우선 후 실패 시 링크 텍스트가 title과 일치하는지로 매칭하며, 매칭 실패(dangling)나 자기 자신 링크는 조용히 버린다. `renderMermaid`/`renderDot` 모두 semantic 엣지를 점선(`-.->` / `style=dashed`)으로 link 엣지와 시각적으로 구분한다.

### `src/engine/runtime/OpenKbCompiler.ts`

**역할**: 세션 종료 시점 배치 작업 — 미컴파일 raw Q&A 노트들을 LLM 한 번씩 호출해 OKF concept/entity/summary 페이지로 변환한다(OpenKB 스타일: 기존 동일 제목 페이지가 있으면 갱신, 없으면 신규 생성 + 교차 문서 종합). 파이프라인의 "컴파일" 단계로, 라이프사이클 훅에는 provider 접근 권한이 없어 자체 provider를 `ProviderFactory`로 만들어 쓴다.

**주요 export**:
- `interface OpenKbCompileResult { built, pending, contradictions, skipped, coalesced? }`
- `type CompileDiagnosticOutcome = "disabled" | "no-pending" | "provider-unavailable" | "no-secrets" | "completed"`
- `interface CompileDiagnostic { at, outcome, pendingBefore, built, pendingAfter, skipped }`
- `readCompileDiagnostic(brain: ConnectSettings["secondBrain"]): Promise<CompileDiagnostic | undefined>` — 마지막 컴파일 시도 결과 조회(`/brain status`가 사용).
- `class OpenKbCompiler`
  - `constructor(settings, secrets?, providerOverride?, workspaceRoot?)`
  - `compilePending(filter?: BrainRawFilter, opts?: { limit? }): Promise<OpenKbCompileResult>` — vault 경로별 single-flight(같은 vault에 대해 이미 배치가 실행 중이면 그 결과를 join하고 `coalesced: true`로 표시).
- `interface CompiledEntity { name, aliases, tags }`
- `buildEntityBody(existingBody, conceptTitle, rawId, newAliases): { body, aliases }` — export되어 entity 페이지가 컴파일마다 별칭/출처를 누적(merge)하도록 함.

**로직 설명**: `compilePending()`은 `secondBrain.enabled`가 꺼져 있으면 즉시 빈 결과(진단 기록 없이), `compile.enabled===false`면 "disabled" 진단을 남기고 반환한다. single-flight는 vault 경로를 키로 하는 모듈 전역 `Map`(`inFlightByPath`)으로 구현되어, VSIX가 매 `sessionStart`마다 `compilePending`을 호출해도 중복 컴파일이 없다. `runBatch`는 provider를 얻지 못하면(비밀 저장소 없음 또는 `ProviderFactory` 생성 실패) "provider-unavailable"/"no-secrets" 진단을 남기고 pending을 그대로 둔 채 반환한다(다음 트리거에 재시도). 배치는 `MAX_COMPILE_PER_BATCH`(20)로 캡되어 대량 backlog가 한 번에 무제한 LLM 호출을 만들지 않는다. `compileOne()`은 먼저 관련 컨텍스트(`gatherRelatedContext`, lexical search 4건)를 모아 1차 생성을 하고, 생성된 제목이 기존 concept과 충돌하면(동일 제목) 기존 body를 프롬프트에 추가로 넣어 **2차 생성**으로 실제 병합을 수행한다 — 제목 충돌이 없으면 LLM을 두 번 호출하지 않는다. `looksContradictory()`는 부정 표현(`no longer/not required/deprecated/...`)이 있고 기존 body와 4자 이상 토큰이 3개 이상 겹칠 때만 모순으로 플래그하는 보수적 휴리스틱(NLI 모델이 아님). 엔티티는 LLM이 낸 JSON 블록(`parseEntitiesJsonBlock`)을 우선 파싱하고 없으면 `## 참여 항목` 마크다운 불릿으로 폴백한다 — 약한 로컬 모델이 JSON 지시를 무시해도 엔티티 추출이 완전히 실패하지 않는 이중 경로. 실패한 raw 노트는 `OkfVaultStore.recordRawCompileAttempt`로 시도 횟수를 늘리고 `MAX_RAW_COMPILE_ATTEMPTS`(3)에 도달하면 skipped로 강제 종료되어, 영구히 실패하는 노트가 매 트리거마다 ~60초짜리 LLM 호출을 소비하는 것을 막는다.

### `src/engine/runtime/VaultIndexRetriever.ts`

**역할**: 임베딩 없이 index.md와 동일한 메타데이터(title/description/tags)만으로 vault 노트를 프롬프트와 매칭하는 "vectorless-first" 검색기(OpenKB PageIndex 스타일) — 파이프라인의 "검색" 단계이자 Second Brain 자동 컨텍스트 주입의 진입점.

**주요 export**:
- `interface VaultRetrievalHit { note, score, snippet }`
- `indexGuidedSearch(store: OkfVaultStore, prompt: string, limit: number): Promise<VaultRetrievalHit[]>` — 메타데이터만으로 스코어링(title×3, description×2, tags×1), 매칭된 노트만 full body에서 스니펫을 읽는다.
- `const BRAIN_CONTEXT_HEADER = "## Second Brain (relevant notes)"` / `const BRAIN_CONTEXT_END = "<!-- /second-brain-context -->"` — 주입 블록의 시작/끝 마커. 캡처 훅이 모델 응답에 echo된 블록을 잘라내는 데 사용.
- `renderVaultContext(store, prompt, retrieval: BrainRetrievalSettings, maxBytes = 3000): Promise<string | undefined>` — `retrieval.mode`(vectorless/vector/hybrid)에 따라 인덱스-검색/의미 검색/어휘 검색을 조합해 주입 블록 문자열을 만들거나, 관련 노트가 없으면 `undefined`.

**로직 설명**: `tokenMatches()`는 ASCII 토큰엔 단어 경계 정규식을, CJK 토큰엔 부분 문자열 매칭을 쓴다 — 예전엔 순수 `.includes()`라 "no"가 "Notes" 안에서 매치되는 식으로 짧고 흔한 단어가 무관한 노트를 끌어오는 문제가 있었다고 주석에 명시되어 있다. `renderVaultContext`는 모드별로: `"vectorless"`(기본)는 `indexGuidedSearch`만 쓰고 `injectFloor` 미만이면 아무것도 주입하지 않고, `"vector"`는 항상 `semanticSearch`(0.2 고정 floor), `"hybrid"`는 vectorless를 먼저 시도하고 floor를 못 넘으면 semantic으로, 그것도 없으면 lexical(`store.search`)로 순차 폴백한다. `formatHits()`가 실제 주입 텍스트를 만들 때 `truncateToByteBudget`으로 **UTF-8 바이트** 기준 절단을 하는데, 이는 JS 문자열의 `.slice()`가 UTF-16 코드 유닛 기준이라 CJK 텍스트(문자당 2~3바이트)에서 설정한 바이트 예산의 최대 3배까지 부풀 수 있었던 버그를 수정한 것이다(Plan 108 P1-3). `sanitizeSnippetForInject()`는 스니펫 안의 마크다운 헤딩 마커(`#`)를 제거해, 노트 본문의 "## Question/## Answer" 구조가 주입 블록 안에서 실제 문서 구조처럼 오인되지 않게 한다.

## 메모리 저장소 (개인 / 프로젝트 / 공유)

### `src/engine/runtime/NotepadStore.ts`

**역할**: 압축(compaction) 저항형 **개인 스크래치 노트** — priority/working/manual 3개 tier로 나뉜 짧은 텍스트 엔트리를 워크스페이스별로 저장한다. `ProjectMemoryStore`(프로젝트 전체 지속 메모리)나 `SharedMemoryStore`(워커 간 공유 KV)와 달리, 이 스토어는 compaction 시 주입되는 개인용 스크래치패드다.

**주요 export**:
- `type NotepadTier = "priority" | "working" | "manual"` / `const NOTEPAD_TIERS: NotepadTier[]`
- `interface NotepadEntry { text, ts }`
- `class NotepadStore`
  - `constructor(workspaceRoot: string)`
  - `write(tier: NotepadTier, text: string): Promise<NotepadEntry>` — tier별 최대 `DEFAULT_CAP`(50)개만 보존(초과분은 오래된 것부터 제거).
  - `prune(tier: NotepadTier | "all", keep: number): Promise<number>` — 지정 tier(들)를 최근 `keep`개만 남기고 잘라내며 제거된 수를 반환.
  - `stats(): Promise<Record<NotepadTier, number>>`
  - `render(): Promise<string>` — JSON을 마크다운으로 렌더링, `.omc/notepad.md`(OMC 호환, 읽기 전용)가 있으면 그 내용을 뒤에 이어붙인다.

**로직 설명**: 저장 위치는 `.connect-code/omc/notepad.json`(source of truth)과 `.connect-code/omc/notepad.md`(사람이 읽는 렌더 산출물) 두 파일이며, `write`/`prune` 모두 파일 락(`withFileLock`) 하에 JSON을 원자적으로 갱신한 뒤 md를 재렌더링한다. `render()`의 tier 순서(priority→working→manual)는 compaction 주입 순서와 동일하다고 주석에 명시되어 있어, 우선순위가 높은 내용이 컨텍스트 상단에 오도록 보장한다. `.omc/notepad.md`는 이 스토어가 쓰는 파일이 아니라 OMC(oh-my-claudecode) 쪽에서 온 것으로, 읽기만 하고 절대 쓰지 않는 호환 표면이다.

### `src/engine/runtime/ProjectMemoryStore.ts`

**역할**: **프로젝트 범위**의 지속 메모리 — notes(참고용 메모)와 directives(정책 후보) 두 종류로 나뉘며, directives는 컨텍스트에 명확히 노출되지만 사용자 승인 없이는 자동으로 정책화되지 않는다. `NotepadStore`(개인, 3-tier)와 `SharedMemoryStore`(워커 간 공유, scope별 KV)의 중간 격 — 워크스페이스 전체가 대상이지만 여전히 notes/directives 2종류뿐인 단순 구조다.

**주요 export**:
- `interface ProjectMemoryEntry { text, ts }`
- `class ProjectMemoryStore`
  - `constructor(workspaceRoot: string)`
  - `load(): Promise<{ notes: ProjectMemoryEntry[]; directives: ProjectMemoryEntry[] }>`
  - `addNote(text): Promise<ProjectMemoryEntry>` / `addDirective(text): Promise<ProjectMemoryEntry>` — 둘 다 내부 `add(kind, text)`를 공유, 종류별 `CAP`(100)로 오래된 것부터 잘림.
  - `stats(): Promise<{ notes: number; directives: number }>`
  - `render(): Promise<string>` — "Directives (active — not auto-promoted to policy)" 섹션을 Notes보다 먼저 보여준다.

**로직 설명**: `NotepadStore`와 저장 위치(`.connect-code/omc/`)·파일 락 패턴은 동일하지만, tier가 3개가 아니라 notes/directives 2종류이고 md 파일을 별도로 캐싱하지 않고 `render()`가 호출될 때마다 문자열을 조립한다. "directives는 노출되지만 자동 승격되지 않는다"는 정책은 코드로 강제되는 것이 아니라 `render()`의 안내 문구로만 표현된다 — 즉 이 스토어 자체는 directives를 실제 정책 적용 로직과 연결하지 않으며, 소비자(프롬프트 조립 코드)가 이 문구를 신뢰해 자동 반영하지 않는 구조다.

### `src/engine/runtime/SharedMemoryStore.ts`

**역할**: 병렬 워커/팀 간 **공유 key-value 저장소** — 임의의 scope(팀 이름, workflow id 등)로 네임스페이스가 나뉘어 병렬 작업자들이 충돌 없이 값을 교환한다. `NotepadStore`(개인)·`ProjectMemoryStore`(프로젝트 전체)와 달리 이 스토어만 scope 단위로 격리된다.

**주요 export**:
- `interface SharedMemoryValue { value, ts }`
- `class SharedMemoryStore`
  - `constructor(workspaceRoot: string)`
  - `write(scope, key, value): Promise<SharedMemoryValue>`
  - `read(scope, key): Promise<SharedMemoryValue | undefined>`
  - `list(scope): Promise<{ key, value }[]>`
  - `delete(scope, key): Promise<boolean>` — 존재 여부를 반환, 해당 scope의 마지막 키를 삭제하면 scope 자체도 함께 정리.
  - `cleanup(scope): Promise<number>` — scope 전체를 삭제, 제거된 키 개수를 반환.

**로직 설명**: 데이터 모양이 `Record<scope, Record<key, SharedMemoryValue>>`인 2단계 맵이며, 모든 쓰기 오퍼레이션(write/delete/cleanup)이 `mutate()` 헬퍼를 통해 파일 락 하나로 직렬화된다(load → 콜백으로 변형 → 원자적 저장). `delete()`는 scope의 마지막 키가 사라지면 빈 객체를 남기지 않고 scope 자체를 지워, 파일이 죽은 scope로 계속 자라지 않게 한다.

## OMC 카탈로그 / 레지스트리

### `src/engine/runtime/OmcAgentCatalog.ts`

**역할**: OMC(oh-my-claudecode) 호환 에이전트 역할/티어를 CONNECT 자체 에이전트 카테고리에 매핑한 정적 조회 카탈로그(29개 역할). 라우팅 힌트일 뿐 엔진의 1급 값은 아니다.

**주요 export**:
- `type AgentTier = "low" | "medium" | "high" | "none"`
- `interface OmcAgentRole { role, category, tier, note }`
- `const OMC_AGENT_CATALOG: OmcAgentRole[]` — `explore`/`analyst`/`planner`/`architect-low|medium|high`/`critic`/`executor-low|medium|high`/`verifier`/`tracer`/`security-reviewer-low|high`/`code-reviewer`/`test-engineer`/`debugger`/`designer-low|medium|high`/`writer`/`document-specialist`/`qa-tester`/`scientist`/`scientist-high`/`git-master`/`code-simplifier`/`vision` 등 29개 고정 엔트리.

**로직 설명**: 순수 데이터 상수 하나뿐 — 함수 로직 없음. 각 역할은 `category`(search/planner/readonly-advisor/reviewer/executor/media/research)로 그룹화되고 `tier`는 모델 강도 힌트(low/medium/high/none)다. 이 카탈로그를 소비하는 실제 배선(에이전트 스폰 로직)은 이 파일 밖에 있으며, 여기서는 "무엇이 존재하는지"만 선언한다.

### `src/engine/runtime/OmcSkillRegistry.ts`

**역할**: OMC가 번들로 제공하는 스킬(`Import/oh-my-claudecode-main/skills/<name>/SKILL.md`)을 읽기 전용으로 나열하는 레지스트리 — 순수 프롬프트 후보로만 노출되고 런타임 스킬 로더에 자동 연결되지 않는다.

**주요 export**:
- `interface OmcBundledSkill { name, description }`
- `class OmcSkillRegistry`
  - `constructor(workspaceRoot: string)`
  - `list(): Promise<OmcBundledSkill[]>` — `Import/oh-my-claudecode-main/skills/` 아래 디렉터리를 순회, 각 폴더의 `SKILL.md` frontmatter에서 `description:` 라인을 정규식으로 추출.

**로직 설명**: 디렉터리가 없거나 `readdir`이 실패하면 조용히 빈 배열을 반환한다(throw 없음). description 추출은 YAML 파서가 아니라 `^description:\s*(.+)$` 한 줄짜리 정규식이라 멀티라인 description이나 따옴표로 감싼 값은 그대로(따옴표 포함) 반환될 수 있다. 결과는 이름 알파벳순으로 정렬된다.

### `src/engine/runtime/OmcHookCatalog.ts`

**역할**: OMC 호환 11개 훅 이벤트의 현재 CONNECT 배선 상태(active/partial/planned)를 선언하는 정적 카탈로그.

**주요 export**:
- `type HookStatus = "active" | "partial" | "planned"`
- `interface OmcHookEvent { event, status, note }`
- `const OMC_HOOK_CATALOG: OmcHookEvent[]` — `UserPromptSubmit`/`SessionStart`/`PreToolUse`/`PermissionRequest`/`PostToolUse`/`PostToolUseFailure`/`SubagentStart`/`SubagentStop`/`PreCompact`/`Stop`/`SessionEnd`, 각각 status+note 포함.

**로직 설명**: 데이터 상수뿐. 파일 상단 주석에 상태 정의가 명확하다 — `active`=핫패스에서 실제로 디스패치되고 등록된 훅이 동작함, `partial`=핫패스 디스패치는 있지만 등록된 side-effect가 불완전함(예: `SubagentStart`/`SubagentStop`은 `SubagentRunner.fireLifecycle`에서 발화되지만 기본 등록된 side-effect 훅이 없음), `planned`=아직 런타임에서 디스패치되지 않음. 현재 카탈로그의 11개 항목 중 `planned` 상태인 것은 없다(전부 `active` 또는 `partial`) — 즉 코드 기준으로 "아직 훅 파이프라인에 전혀 배선 안 된" 이벤트는 없다는 뜻이다. QA v60: 그 정의를 표가 실제로 지키는지 처음 재어 보았고 두 항목이 어긋나 있었다 — `PreToolUse`(`ToolExecutor`가 디스패치)와 `PostToolUseFailure`(`HookExecutor`가 `ok=false`에 디스패치)는 `src/engine/hooks/impls/` 어디에서도 등록하지 않으므로 `active`가 아니라 `partial`이다(`active` 8→6). 값을 고치는 것만으로는 다시 어긋나므로 `test/qa60-omc-verification-fixes.test.ts`가 **기본 훅 레지스트리에서 유도해** 이 표를 검사한다 — 훅이 등록되거나 사라지면 그 시험이 깨지고 표를 함께 고치게 된다.

### `src/engine/runtime/GeneratedSkillStore.ts`

**역할**: `/skillify` 등으로 생성된 스킬 후보를 리뷰 아티팩트로 저장하는 스토어 — draft/promoted/disabled 상태만 관리할 뿐, 이 스토어의 산출물은 런타임 스킬 로더에 자동 연결되지 않는다(승격은 상태 플래그만 바꿈, by design).

**주요 export**:
- `type GeneratedSkillStatus = "draft" | "promoted" | "disabled"`
- `interface GeneratedSkillEntry { name, description, status, generated }`
- `looksLikeSecret(text: string): boolean` — `sk-`/`ghp_` 토큰, `api_key:`/`password:`류 키:값 패턴, PEM 개인키 블록을 정규식으로 탐지(승격 차단용 가드).
- `class GeneratedSkillStore`
  - `constructor(workspaceRoot: string)`
  - `list(): Promise<GeneratedSkillEntry[]>`
  - `get(name): Promise<GeneratedSkillEntry | undefined>` / `read(name): Promise<string | undefined>` — SKILL.md 원문 반환.
  - `create(rawName, description): Promise<GeneratedSkillEntry>` — 이름 중복 시 throw, `.connect-code/skills/generated/<name>/SKILL.md` 생성.
  - `setStatus(name, status): Promise<GeneratedSkillEntry | undefined>`

**로직 설명**: `index.json`(이름/상태 메타데이터)과 각 스킬의 `SKILL.md`(실제 프롬프트 문서, frontmatter+체크리스트) 두 계층으로 나뉘고, 둘 다 `create`/`setStatus`에서 파일 락 하에 함께 갱신된다. `sanitizeName`이 이름을 소문자+**유니코드 글자·숫자**-하이픈으로 정규화(NFC, 60자 캡)해 파일시스템 경로로 안전하게 만든다. QA v60 이전에는 `[^a-z0-9]`였고, 한국어 우선 제품에서 그 결과가 둘이었다 — 순수 한글 이름(`배포점검`)은 빈 문자열이 되어 거부됐고 섞인 이름(`배포-check`)은 조용히 `check`로 저장됐다. `\p{L}\p{N}`은 경로 구분자·상위 경로·제어문자·와일드카드를 그대로 배제하므로 traversal 여지는 없다. 정규화로 이름이 실제로 바뀌는 경우를 호출부가 알릴 수 있게 `generatedSkillStoredName(rawName)`을 함께 export한다. `looksLikeSecret`은 이 스토어 안에서는 호출되지 않고(export만 됨) — 승격 로직(다른 곳, 예: 슬래시 커맨드 핸들러)이 promote 실행 전에 이 가드를 호출해 비밀값이 포함된 후보의 승격을 막는 용도로 보인다.

### `src/engine/runtime/WikiStore.ts`

**역할**: 저장소 안의 마크다운 파일을 훑어 만드는 로컬 위키 인덱스 — 전체 문서를 읽지 않고 제목/경로/짧은 발췌로 검색하고, 인덱스가 실제 파일과 어긋났는지(stale/empty) 점검한다.

**주요 export**:
- `interface WikiEntry { path, title, bytes }`
- `class WikiStore`
  - `constructor(workspaceRoot: string)`
  - `load(): Promise<WikiEntry[]>`
  - `ingest(): Promise<number>` — 워크스페이스를 재귀 탐색(`MAX_FILES=1000`, `MAX_DEPTH=12`로 유계, `.git`/`node_modules`/`.connect-code`/`out`/`dist`/`.venv`/`Import` 등 `SKIP_DIRS` 제외)해 `.md` 파일마다 첫 `# ` 헤딩(없으면 파일명)을 제목으로 기록.
  - `query(term, limit=10): Promise<{ path, title, excerpt }[]>` — 제목/경로 매칭 우선, 본문 매칭 시 앞뒤 문맥 발췌(파일당 `MAX_SCAN_BYTES`=200KB까지만 읽음).
  - `lint(): Promise<{ stale: string[]; empty: string[] }>` — 인덱스엔 있지만 파일이 사라졌거나(stale) 0바이트인(empty) 엔트리를 보고.

**로직 설명**: `ingest()`의 `walk()`는 심볼릭 링크를 따라가지 않는 `readdir(withFileTypes)`를 쓰기 때문에 순환 참조가 구조적으로 불가능하다고 주석에 명시되어 있다(그래서 방문 집합 없이 depth+개수 캡만으로 충분). 인덱스는 `.connect-code/omc/wiki-index.json`에 저장되고 항상 전체 재구성(증분 갱신 없음)이다. `query()`는 메타데이터(title/path)에 검색어가 있으면 무조건 결과에 포함하고, 본문에서 찾았을 때만 그 위치 앞뒤 50~60자를 발췌하며, 메타 매치인데 본문에 검색어가 없으면 파일 앞부분 100자를 발췌로 대체한다.

## 알림 / Rate-limit / CCG 유틸리티

### `src/engine/runtime/NotificationStore.ts`

**역할**: 항상 사용 가능한 로컬 알림 로그(append-only) 저장/조회와, 외부 채널(Discord/Slack 웹훅)까지 포함한 통합 알림 디스패치 함수.

**주요 export**:
- `const NOTIFICATION_EVENTS = ["session-end", "workflow-complete", "permission-blocked", "rate-limit-wait", "background-task-complete"] as const` / `type NotificationEvent`
- `interface NotificationEntry { ts, event, message, tags? }`
- `class NotificationStore`
  - `constructor(workspaceRoot: string)`
  - `record(event, message, tags?): Promise<NotificationEntry>` — 통합 로그 루트(`resolveLogsDir`) 아래 `notifications.log`에 JSON 라인 append.
  - `read(limit?): Promise<NotificationEntry[]>` — 신규 경로가 없으면 legacy(`.connect-code/omc/notifications.log`) 경로로 폴백해 읽음.
  - `clear(): Promise<void>` — 신규+legacy 경로 둘 다(존재할 때만) 비움.
- `interface NotificationChannelConfig { discord?, slack? }` / `interface WebhookPostResult { ok, status }` / `interface NotificationDispatchDeps { resolveWebhook?, post? }`
- `dispatchNotification(workspaceRoot, channels, event, message, deps = {}): Promise<string[]>` — 로컬 파일 기록은 항상 실행되고, discord/slack은 `enabled`+webhookRef 해석 성공 시에만 POST.

**로직 설명**: `file()` 경로가 Plan 65에서 `.connect-code/omc/`에서 통합 로그 루트로 이전되었는데, `read()`는 새 경로가 없을 때만 legacy 경로를 보아 과거 버전이 남긴 이력도 계속 조회 가능하게 하고, `clear()`는 두 경로를 모두 지워서 legacy 이력이 "지운 뒤에도 read()의 폴백으로 되살아나는" 상황을 막는다. `dispatchNotification()`은 채널별로 4가지 결과 문자열 중 하나를 만든다: "delivered"(성공), "delivery failed"(webhook이 non-ok 응답), "webhook ref unresolved"(`resolveWebhook`이 `undefined` 반환), "enabled but no webhook configured"(webhookRef 자체가 없음). 기본 POST 구현은 `SafeFetch`(SSRF 가드)를 동적 import해서 쓰고, 테스트를 위해 `post`/`resolveWebhook`을 주입할 수 있다.

### `src/engine/runtime/RateLimitWaitStore.ts`

**역할**: 인라인 재시도로 감당하기엔 너무 긴 rate-limit 대기를 `waiting_rate_limit` 상태로 디스크에 기록하고, 대기 창이 지나면 자동으로 "준비됨"으로 판정하는 대기/재개 상태 머신(`RetryPolicy.ts`의 `classifyRateLimitWait`가 만드는 "long-wait" 판정을 실제로 기록/조회하는 영속 계층).

**주요 export**:
- `interface RateLimitWaitState { waitingUntil, reason }`
- `class RateLimitWaitStore`
  - `constructor(workspaceRoot: string)`
  - `get(): Promise<RateLimitWaitState | undefined>`
  - `record(waitMs, reason, now = new Date()): Promise<RateLimitWaitState>` — `waitingUntil = now + waitMs`.
  - `isReady(now = new Date()): Promise<boolean>` — 대기 상태가 없거나 `waitingUntil`을 이미 지났으면 true.
  - `clear(): Promise<void>` — 상태 파일 삭제(대기 시간과 무관하게 무조건 취소).

**로직 설명**: 상태는 파일(`.connect-code/omc/rate-limit-wait.json`) 하나에 원자적으로 쓰인다. 이 스토어 자체는 타이머/데몬을 돌리지 않는다 — "resume-within-budget" 패턴은 호출자가 매 실행 시작 시 `isReady()`를 체크하는 폴링 방식으로 구현되도록 설계되었다. `get()`이 `JSON.parse`에 실패하면 예외를 던지지 않고 `undefined`를 반환한다(손상된 상태 파일이 있어도 "대기 없음"으로 안전하게 취급).

### `src/engine/runtime/CcgAdvisor.ts`

**역할**: 여러 외부 어드바이저(예: gemini, codex CLI)에게 동일 질문을 병렬로 묻고, 응답+synthesis 섹션을 마크다운 아티팩트로 남기는 ccg(consensus) 오케스트레이션. 어드바이저 호출자가 주입식이라 실제 외부 CLI 배선은 opt-in이고 결정론적으로 테스트 가능하다.

**주요 export**:
- `type AdvisorCaller = (advisor: string, question: string) => Promise<string>`
- `interface CcgResponse { advisor, ok, text }` / `interface CcgResult { artifactPath, responses }`
- `const unavailableAdvisorCaller: AdvisorCaller` — 기본 caller. 이 빌드에는 외부 어드바이저 백엔드가 배선되어 있지 않으므로 항상 "advisor not available" 오류를 던진다.
- `externalCliAdvisorCaller(timeoutMs = 60000): AdvisorCaller` — opt-in 팩토리. `execFile`로 어드바이저 CLI를 셸 없이 실행(질문이 단일 인자로 전달되어 인젝션 표면이 없음), `ENOENT`는 "CLI not found"로 구분된 오류 메시지.
- `runCcg(workspaceRoot, question, advisors, caller = unavailableAdvisorCaller): Promise<CcgResult>` — `Promise.allSettled`로 모든 어드바이저를 병렬 호출하고, `.connect-code/omc/artifacts/ask/ccg-<slug>-<ts>.md`에 저장.

**로직 설명**: `runCcg`는 실패한 어드바이저도 `CcgResponse`(`ok: false`, `text`=에러 메시지)로 남겨 "몇 명 중 몇 명이 응답했는지"가 항상 드러나게 한다. synthesis 섹션은 이 함수 자체가 LLM을 호출하지 않고 "Synthesize the N response(s) above with the active provider."라는 지시 문구만 남긴다 — 실제 종합(synthesis)은 이 아티팩트를 읽는 호출자(활성 provider와의 대화)가 수행하도록 설계되어 있다. 기본 caller(`unavailableAdvisorCaller`)를 쓰면 모든 어드바이저가 실패로 기록되고 synthesis 섹션도 "설정하고 재시도하라"는 안내 문구로 대체된다.

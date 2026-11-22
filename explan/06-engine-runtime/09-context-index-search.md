# Engine Runtime — 컨텍스트 저장소의 색인 · 검색 · 복원 (Plan 170, UCO P3)

현재 보완 계약은 [Plan 166 이후 보완 구현](12-plan166-completion.md)을 함께 본다. 최근 N 하한, Desktop 실제 lease, 파일 변경/재읽기, 요청 수명 메모리, 선택적 strict echo cache, 대용량 디스크 스트리밍, 현재 계획 교차검증과 VS Code 결과 보기를 다룬다.

게이트(Plan 169)가 보관한 원본과 원장(Plan 168)의 메시지를 **청크로 나눠 FTS5 로 색인**하고, 모델이 `context_search` 로 찾고
`context_restore` 로 정확한 구간을 되돌려 받게 한다. 모든 질의는 현재 작업공간(INV-07)과 현재 세션 · 브랜치 범위로 한정된다.

- **켜는 법:** `contextStore.enabled` 하나(라이브러리 기본 꺼짐, 1.7.3 설치 기본 켜짐). 꺼져 있으면 도구 셋 · system 문장 · 색인이 모두 없고 요청 본문이 수정 전과 같다(V-22).
  게이트(`toolOutput.gate.enabled`)가 꺼져 있으면 아티팩트가 생기지 않으므로 원장 메시지만 색인된다(Plan 166 §7 규칙 13).
- **선택 경로 §8.7(턴 경계 회상)** 은 Plan 171 착지와 같은 작업에서 구현했다(`contextStore.recall.onTurn`, 기본 꺼짐 — 설치 기본값 99개에 들지 않는다) — [10-session-journal-resume.md](10-session-journal-resume.md) 의 "회상".
- **Plan 171 이 더한 원천:** 저널이 켜져 있으면 P1 · P2 이벤트(restricted 제외)가 `source_type='event'` 로 색인되고 `sources:["events"]` 로 찾는다 — 범위는 브랜치의 `fork_after_event_seq`(`evt_cutoff`).

**2026-10-29 후속 개선(갭 보고서 3.4)**:

- (a) 해시가 없는 큰 파일(게이트 해시 상한 16 MiB 초과)의 부분 읽기는 문맥에서 BEGIN/END 를 찾지 못하면 키 본문 모양의 줄을 1줄부터 가린다(`redactUnverifiedKeyLines(redactKeyBodyRuns(…, 1))`). 종전 4줄 덩어리 규칙만으로는 1~3줄 읽기의 키 본문이 색인 · 검색에 남았다. 이미 색인된 청크는 스키마 v7 이 제자리에서 다시 가린다([07-context-store.md](07-context-store.md)).
- (c) 이어 쓰기 판정이 `representation` 을 비교한다 — 내용이 같은 원천의 옛 `decoded-utf8` 세대를 다시 게시하지 않는다.

## 파일

| 파일 | 순수? | 역할 |
| --- | --- | --- |
| `src/engine/contextStore/ContextStoreSchema.ts` | — | 스키마 v3: `content_chunks`(+ `ix_chunks_scope`), `chunk_fts`(unicode61, `prefix='2 3'`), `chunk_trigram`(trigram), 트리거 셋, `artifact_line_index`, `recall_deliveries`, `artifacts.read_line_start` · `read_line_end` |
| `src/engine/contextStore/Chunker.ts` | 예 | `chunkText(input)` — markdown(헤딩 · 펜스 보존) · code(언어별 경계 + 80/10 줄 창) · log(실패 묶음 · 빈 줄 · 타임스탬프 + 120/10) · json(JSON Pointer) · csv(헤더 반복 · 인용 개행) · html(원시 HTML 좌표 · 태그 걷은 본문) · message(문단). `lineTable` · `utf8Length` · `contentTypeForPath` · `contentTypeForClassification` |
| `src/engine/contextStore/FtsQueryBuilder.ts` | 예 | `buildFtsQuery(query)` — 항 분해 · 분류(경로 · 심볼 · 오류 서명 · 한글 1/2/3+ · 단어) → phrase 만 쓴 MATCH 식, `rewriteForRecall`, `QueryTooLargeError`(2 KiB · 64항) |
| `src/engine/contextStore/ContextIndexer.ts` | 아니오 | 색인기(저장소 · 범위당 하나): 동기 색인(≤64 KiB) · 큐(DB `index_state` 가 진실) · 세대 교체 · 재큐잉 · 128 KiB 배치 · 진행률 · `reindexFileArtifact` · `counts` · `updateChunkBranchCoordinates`(원장 ② 트랜잭션용) |
| `src/engine/contextStore/IndexBatchWriter.ts` | 예 | 큰 FTS INSERT·청크 정리 트랜잭션을 전용 worker에서 실행. 저장소 identity·세대를 확인하고 FULL commit·연결 닫기 뒤 ACK. 유휴 worker는 unref, 실패는 코드만 전달 |
| `src/engine/contextStore/FolderIndexer.ts` | 아니오 | `/context-store index <경로>` — `listIndexableFiles`(git ls-files 스트림 · 상한 · 물러섬) · `indexWorkspaceFolder` |
| `src/engine/contextStore/ContextSearch.ts` | 아니오 | `searchContextStore(request, ctx)` — `QueryScope` · 범위 CTE · RRF · 다양성 · 노후화 · 예산 · 영수증 · 고정 문구 |
| `src/engine/contextStore/ContextRestore.ts` | 아니오 | `restoreFromContextStore(input, ctx)` — 입력 다섯 형태 · 줄/바이트 구간 · 커서(HMAC) · 예산 · 검증 · 세대 |
| `src/engine/tools/impls/contextStoreTools.ts` | 아니오 | `createContextStoreTools(handle, state, root)` 셋 · `ContextToolRunState` · 고정 설명 · `CONTEXT_STORE_TOOLS_SYSTEM_SENTENCE` · `envelopeGenerationOf` · `contextStoreStatus` |

## 데이터 흐름

```text
게이트가 원본 보관(storeText / recordFile) ──► ContextIndexer.afterArtifactStored(id, 저장본 글, {evidence | firstLine})
                                                  ≤64 KiB: 0~3 을 트랜잭션 하나 / 크면: 큐 → drain(128 KiB 배치 + 양보)
원장 sync 가 append ──► MessageLedger 가 existingIndexer().afterLedgerSync(session) ─► pending user·assistant 메시지 큐
원장 sync ② 배치 트랜잭션 ──► fillArtifactBranchCoordinates + updateChunkBranchCoordinates(같은 자리 · 같은 트랜잭션)
CLI finally ──► drainAllContextIndexers(3,000 ms)        VSIX · 데스크톱 ──► unref 타이머로 유휴 시점에 계속
모델 ──► context_search ──► searchContextStore(… ContextToolRunState.remainingInputBudgetTokens …)
     ──► context_restore ──► restoreFromContextStore(… 프로파일 상한 · 남은 송신 예산 · envelope 세대 조회 …)
```

## 좌표 규칙(§5.1)

- 줄은 1부터 · 끝 포함, 줄 끝은 **LF 하나**(CRLF 의 CR 은 그 줄에 붙고 단독 CR 은 줄을 끊지 않는다). 169 의 `countLines` · `chunkLines`(리뷰
  M-8 뒤) · read_file 과 같은 규칙이라 `gate.hits` 의 줄 범위로 그대로 복원된다.
- 바이트는 0부터 · 끝 제외 · 저장본(디코딩 → `redactSecretValues` → UTF-8) 기준. 청크 `body` 는 그 바이트 구간의 글 그대로(html 만 태그를
  걷어낸 글 — 좌표는 원시 HTML). 6 KiB 를 넘는 한 줄은 코드포인트 경계에서 조각(`continuation`).

## 세대 교체(§6.0)

(독립 리뷰 수정 — [Plan 170 §16.7](../../Plan/170-uco-index-search-restore.md)) **게시 판정은 `chunk_publications`** 다 — 원천마다 게시 세대 하나를 가리키는 행(v4)이고, 게시는 그 행 하나의 UPSERT(원자적)다. 검색 · 복원 · 수 세기는 `PUBLISHED_CHUNK_CONDITION`(그 표와의 EXISTS)으로 본다. 행의 `published` 표시 · 브랜치 좌표 맞추기 · 옛 세대 지우기는 게시 뒤 64행 배치 + 양보. 원천별 프로세스 내 잠금, 세대 번호는 미완 행 포함 최댓값 + 1, 게시 전 그 세대의 행 수가 청크 수와 다르면 게시하지 않는다. 강제가 아닌 큰 색인은 남은 미완 세대를 이어 쓴다(CLI 3초 비우기를 여러 번 걸쳐도 게시된다). 청크 본문 · 제목은 넣기 직전에 `redactSecretValues`(좌표는 원문 기준, `content_chunks.redacted`).

아래는 처음 구현의 순서다(게시 표시만 위로 바뀌었다).

`indexNow(job)`: 0 같은 원천의 `published=0` 삭제 → 1 `MAX(generation)+1` → 2 새 세대 INSERT(`published=0`, 128 KiB 배치) → 3 원천 행의 지금
좌표 복사 · `published=1` · 이전 세대 삭제 · 원천 `indexed`. 3 전까지 이전 세대가 검색된다. 도중에 죽으면 원천은 `pending` 으로 남고 다음 실행의
0 이 미완 세대를 지운다(heavy V-21b). 게시 UPDATE 가 0행이면(다른 프로세스가 지움) 게시하지 않고 실패로 남는다.

## 검색(§7)

메시지 출처는 `types.messageSourceLabel(role, origin)`을 검색·복원이 함께 사용한다. 실제 client user만 `user message`이며 합성·계획·훅 등은 `synthetic user message`·`plan user message`처럼 구분한다. 원장·검색 ID·원문·범위를 바꾸지 않는다. origin을 알 수 없으면 `unknown user message`로 표시한다.

1. 질의마다 `buildFtsQuery` → unicode61 / trigram / (한글 1자 단독이면) LIKE 목록 각각 `k_candidates = topK×4` 개.
2. 범위: `buildQueryScope` 가 원장의 `sessions.head_branch` · `branches` 로 (세션, 브랜치, 컷오프) 행을 만들고(조상 32단 · 다른 세션 20개),
   SQL 은 `WITH scope(...) AS (VALUES (?,?,?,?), …)` 자리표시자만 쓴다. NULL 브랜치 청크는 **현재 세션**에서만 `b0IsHead` 로 보인다.
3. RRF(k=60) + exact 0.05 + evidence 0.03, 결정적 정렬, 원천당 2 · 같은 해시 1, 0건이면 재작성 1회.
4. 파일 기반 후보는 `stat` → 수정 시각이 다르면 SHA-256(2 MiB 이하, 1분 캐시) → `stale`. `mark` · `reject` · `reindex`.
5. 예산: `min(요청, 설정, 남은 송신 예산)` — 결과 JSON 전체를 추정식으로 재고 뒤 hit 부터 뺀다(`truncated`).
6. 영수증: `scope` · `candidates` · `indexedThrough` · `pendingIndex` · `skipped` · 고정 `notes`.

### FTS 배치와 호스트 응답성

`ContextStore.writeIndexBatch(sql, rows, writes)`는 이미 검증된 DB의 inode·store_id·generation으로 `IndexBatchWriter`를 지연 생성해 공유한다. 큰 INSERT와 `inBatches` 정리는 이 통로로 실행된다. 파라미터 바인딩·트랜잭션·128KiB 상한·원자 게시·기존 이어 쓰기는 유지한다. 작은 원천의 원자 트랜잭션은 기존 연결에서 실행한다.

worker 소스는 고정 문자열이며 Node 내장 모듈만 사용해 VSIX CJS와 Electron 단일 agent 번들에서 같은 코드를 실행한다. 작업마다 보조 연결을 열고 identity를 재확인하고 FULL commit 또는 rollback 후 닫아 ACK한다. index의 주기적 PASSIVE checkpoint도 worker에서 실행된다. pending 최대 16건·요청당 10초이며, close/error/exit/timeout 때 대기를 거절한다. main의 원본·저널 쓰기와 scope 검사는 기존 경로를 유지한다. `closeNow()`는 worker를 닫고, 유휴 worker는 앱 종료·파일 정리를 붙잡지 않는다.

회귀: `qa51-message-provenance`는 실제 원장→검색→복원의 출처와 원문·해시 불변, `qa51-index-worker`는 실제 SQLite rollback·identity·BUSY 후 재시도·호스트 heartbeat·자식 자연 종료를 확인한다. 기존 170/173의 크래시·WAL·범위·읽기 전용 시험도 함께 실행한다.

## 복원(§8.2)

- 입력은 정확히 하나: `{artifactId[, lineStart, lineEnd]}` · `{artifactId, byteOffset[, maxBytes]}` · `{messageId}` · `{chunkId}` · `{cursor}`.
- 1회 반환 = `min(restore.maxBytes, 프로파일 상한 8/16/32 KiB, 남은 송신 예산 − 300토큰)` — 예산은 반환 글에 `estimateTextWeight` 를 그대로
  적용해 맞춘다. 0 이면 `budget-exhausted` + 같은 자리 커서.
- 4 MiB 이하 blob 은 전체 해시 검증(`full`), 그보다 크면 범위 읽기 + `artifact_line_index`(1,000줄마다, 처음 필요할 때) — `partial`.
- 커서 = base64url(JSON{원천 · SHA12 · 오프셋 · 끝 · 저장소 세대}) + HMAC(`store_meta.store_id` + project_id). 변조 · 다른 작업공간 ·
  다른 저장본은 `CURSOR_INVALID`, 다른 저장소 세대는 `STORE_GENERATION_CHANGED`.
- 파일 기반 원본은 지금 파일 해시가 읽은 때와 같을 때만 그 줄 구간을 준다 — 다르면 `FILE_CHANGED`(지금 파일로 바꿔 주지 않는다).
- restricted → `RESTRICTED`(내용 없음), redacted → `redacted:true`.
- (리뷰 결정) **복원도 검색과 같은 범위 규칙**이다 — 현재 세션 · 현재 브랜치와 조상 접두부(세션 없는 폴더 색인 포함) 밖은 `includeHistorical:true` 일 때만(`OUT_OF_SCOPE`). 커서에 만든 세션과 historical 여부를 넣어 HMAC 으로 묶는다. 사람의 보기(데스크톱 아티팩트 보기)는 작업공간 신뢰 확인 뒤 범위를 보지 않는다(`scopeMode:"any"`).

## 등록 · 가시성(§8.4)

- `createRuntimeEnvironment` 가 `createRegistryTools` 앞에서, 손잡이가 있고 `availability()` 가 available 일 때만 셋을 등록한다(이때 저장소를
  연다). `ToolVisibilityPolicy` 는 그대로 — cowork · plan-decomposition 에서는 숨는다.
- `ToolExecutor.setRunContext` 가 게이트와 `ContextToolRunState` 둘 다 채운다. `ConversationRuntime` 은 요청마다 창 · 보이는 도구 · 남은 송신
  예산(`W − safetyReserve − promptUpper − MIN_ANSWER_TOKENS`, 창을 모르면 없음) · envelope 세대 조회 함수를 넘긴다.
- system 문장은 도구가 등록된 경우에만 `home` · `code` 둘 다 끝에 한 줄.
- 결과는 게이트를 다시 지나지 않는다(`GATE_EXCLUDED_TOOLS`) — 새 아티팩트 · 새 청크 0(169 V-31, `qa170-restore-tools`).

## 호스트

- 슬래시 `/context-store search <질의>`(읽기) · `index [경로]`(쓰기). 데스크톱은 `search` 만 실행하고 `index` 는 `backup` 처럼 거절한다.
- 데스크톱 `code.restoreContextArtifact`(IPC 네 층 + zod 요청 · 응답 + `CODED_METHODS`) — 도구 카드의 [저장된 출력 보기] 가 부르고, 받은 글을 오른쪽
  보기 창에 읽기 전용 탭(`connect-file-previewed`, `virtual` · `reveal`)으로 띄운다.
- CLI 는 종료 직전 색인 큐를 최대 3초 비운다(`CliHarness` finally). `doctor` 가 색인 수 · `ftsIntegrity` 를 보인다.

## 시험

`test/qa170-chunk-query`(V-01~V-11 · V-08b · V-28) · `qa170-index-search`(V-12~V-15 · V-19 · V-21 · V-21c · V-27 · V-29 · V-31 · V-33 · V-35 · 메시지 ·
미착지 원천) · `qa170-restore-tools`(V-16~V-18 · V-22 · V-23 · V-30 · V-32 · 169 V-31 · status), `test/heavy/qa170-measure`(V-20 · V-21b · V-24 ·
V-25), 데스크톱 `qa170-tool-card-stored-view`(V-26) · `qa168-context-store-slash`(분류). 측정값은 Plan 170 §16.

## 170 재검토 수정 · Plan 172 가 더한 것 (2026-10-24)

- **파일 원천의 저장 표현(재검토 N-1 · N-2)**: read_file 동기 색인 · 폴더 색인 · 재색인 · 재시작 뒤 다시 읽기(네 경로 모두 `ContextIndexer.textOf` 의 파일 갈래)는 나누기 **전에** 글 전체를 가린다 — `redactFileText`(PEM 블록을 줄 끝은 남기고 `[REDACTED]` 로, 나머지는 `redactSecretValuesYielding`, 줄 수가 바뀌면 줄마다). 파일을 다시 읽을 수 있고 읽은 구간이 이 글과 같으면 파일 전체 문맥으로 가린 뒤 자른다(`fileSourceText`, 4 MiB 이하 — 키 한가운데서 시작한 구간도 가린다). 청크 행은 `representation='redacted-utf8'`. 줄 수가 보존되어 줄 번호는 파일 줄 번호 그대로이고 바이트 좌표는 가린 표현의 것이다. 복원의 파일 갈래도 같은 `fileSourceText` 로 같은 표현을 만든 뒤 자르고 바뀐 곳이 있으면 `redacted:true`.
- **게시 뒤 정리(재검토 L-b · L-c)**: 새 세대 표시 · 옛 세대 지우기도 마감(CLI 종료 비우기) · 대체 표시를 지킨다. 남은 행(퇴역 세대 · 표시 미정리 · 원천 행 없음 · 색인 대상이 아닌 원천의 미게시 세대)은 저장소를 처음 쓸 때 `cleanupLeftovers` 가 원천 단위로 · 원천 잠금 안에서 · 500 ms 상한으로 치운다. `pending` 원천의 미완 세대(이어 쓰기)와 `indexed` 원천의 미게시 세대(진행 중일 수 있는 재색인)는 두고 doctor 가 수만 보인다.
- **큐(재검토 L-d · L-e)**: 재색인에 대체된 작업은 `unchanged` 로 끝나 비우기 루프를 멈추지 않는다. 미완 세대 이어 쓰기는 마지막 행의 `byte_end` · `chunk_sha256` 이 이번 청킹과 같을 때만.
- **블록 원천(Plan 172)**: 원천 종류 `block` — 단계 C 가 `active` 로 바꾼 블록의 summary · facts 문자열을 색인한다(`afterBlocksActivated`, 미완 · 거절 · 고아는 색인하지 않는다). 검색 원천 `blocks`(블록 모드일 때만, 활성 · superseded) hit 의 복원 포인터는 `{blockId}`. 복원 `context_restore({blockId, depth, expand})` — 기본 응답은 자식 목록 · 미리보기 200자 · 펼침 힌트, 펼친 자식은 원장 원문(해시 대조), 커서 종류 `b`.
- **데스크톱 보기(재검토 L-f)**: 신뢰하지 않은 작업공간은 `WORKSPACE_UNTRUSTED_READ_ONLY`(도구 카드의 전용 문구).

- **재검토 후속(Plan 170 §16.7.2, Plan 173 작업 중)**:
  - 4 MiB 를 넘는 파일의 부분 읽기는 구간 앞뒤 256줄 문맥까지 가린 뒤 자른다.
  - 그래도 표식이 없는 키 본문은 덩어리 규칙(`LogRedaction.redactKeyBodyRuns`, 48자 이상 base64 줄 4줄 이상)으로 가린다. 규칙판은 `secret-values/2` 다. 로그 경로(`redactSecrets`)는 바뀌지 않았다.
  - 큰 원천은 마지막 조각에서 이어 자른다(`resumeChunks`).
  - 스키마 v6 이 기존 `decoded-utf8` 파일 원천을 다시 색인 대기로 돌린다.
  - 색인 drain 은 `index` 지표를 남긴다(Plan 173).
- **외부 MCP 사이드카(Plan 173)**: 같은 `searchContextStore` · `restoreFromContextStore` 를 읽기 전용 연결로 부른다. 범위 규칙도 같다. [11-context-store-operations.md](11-context-store-operations.md) §1.

# Engine Runtime — 도구 출력 게이트 (Plan 169, UCO P2)

현재 보완 계약은 [Plan 166 이후 보완 구현](12-plan166-completion.md)을 함께 본다. 최근 N 하한, Desktop 실제 lease, 파일 변경/재읽기, 요청 수명 메모리, 선택적 strict echo cache, 대용량 디스크 스트리밍, 현재 계획 교차검증과 VS Code 결과 보기를 다룬다.

도구 결과가 모델로 가는 **단일 지점**이다. 큰 출력을 잘라서 버리던 것을, 출력 전체에서 뽑은 **증거**(종료 코드 · 실패한 테스트 · 파일:줄이 있는 오류 · 예외와 프레임)와 이번 지시와 맞는 **발췌**, 앞뒤 부분으로 바꾸고, 저장소가 켜져 있으면 원본을 보관해 **포인터**를 준다.

- **라이브러리 기본 꺼짐, 1.7.3 설치 기본 켜짐**(`connectCode.toolOutput.gate.enabled` — 2026-10-29 사용자 결정, 실모델 벤치 전). 꺼져 있으면 도구 결과 · read_file 입력 스키마가 수정 전과 바이트 동일하다(Plan 166 D-14, V-29). 게이트와 독립인 결함 수정 둘만 기본으로 동작한다 — 출력 절단 훅의 구조 보존, grep 일치 수 상한 500.
- 저장소(`contextStore.enabled`)와 독립이다(Plan 166 §7 규칙 13): 게이트만 켜면 분류 · 증거 · head/tail · 발췌만, 둘 다 켜면 원본 보관 · 포인터까지. 저장소만 켜면 원장만 기록하고 도구 결과는 지금 경로.
- 하위 작업자는 부모 설정대로 `CONNECT_CODE_TOOL_OUTPUT_GATE` 를 언제나 `"true"`/`"false"` 로 명시해 받고(`subagentPacingEnv`, 2026-10-29 — 종전에는 부모가 켰을 때만 실어 부모가 끈 경우 자식이 설치 기본값으로 켜졌다), 켜졌으면 `_PROFILE` 로 같은 프로파일을 받는다(저장소는 끈다 — D-15). 작업자가 물려받는 부모 환경에서는 전역 키 `CONNECT_CODE_API_KEY` 를 뺀다.

## 파일

| 파일 | 순수? | 역할 |
| --- | --- | --- |
| `src/engine/tools/output/ToolOutputGate.ts` | 아니오 | 게이트 본체 · 프로파일 · run 문맥 · 보관 · 지표 |
| `src/engine/tools/output/ArtifactSink.ts` | 메모리만 | 도구가 원본 바이트를 흘리는 통로(`MemoryArtifactSink`) |
| `src/engine/tools/output/OutputClassifier.ts` | 예 | 출력 종류 판정(Plan 171 저널도 직접 부른다) |
| `src/engine/tools/output/EvidenceExtractor.ts` | 예 | 종류별 선택기 진입점, `unclassified-failure` |
| `src/engine/tools/output/selectors/*.ts` | 예 | `testLog` · `compileLog` · `stackTrace` · `json` · `csv` · `markdown` · `html`(+ parse5 본문 추출 `extractHtmlDocument`) · `plain` · `common` |
| `src/engine/tools/output/rankChunksInMemory.ts` | 예 | 암묵 의도 발췌용 메모리 BM25 · 구별어 |
| `src/engine/tools/output/ToolResultEnvelope.ts` | 예 | envelope 조립 · 생략 표식 상수 · 구조 보존 축소(`reduceStructured`) |
| `src/engine/contextStore/ArtifactRepository.ts` | 아니오 | `artifacts` 행(스키마 v2) · blob · 지표 · 브랜치 좌표 채우기 |

## 프로파일(§4) — `resolveToolOutputProfile(setting, windowTokens)`

| 프로파일 | 창 W | inline | 자동 보관 시작(170 색인 기준) | 반환 총량 | 증거 줄 | read_file 호출당 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `minimal-32k` | ≤ 40,000 | 2 KiB | 8 KiB | 500 토큰 = 2,000 B | 20 | 16 KiB |
| `balanced-64k` | ≤ 96,000(창 모름 포함) | 4 KiB | 16 KiB | 1,000 토큰 = 4,000 B | 40 | 32 KiB |
| `research-128k` | 그보다 큼 | 8 KiB | 32 KiB | 2,000 토큰 = 8,000 B | 80 | 64 KiB |

반환 총량은 **전체 JSON envelope 의 UTF-8 바이트**다(토큰 × 4 — 보수적 환산). `toolOutput.profile` 이 `auto` 가 아니면 그 값.

## 처리 순서 — `ToolOutputGate.process(input)`

`ToolExecutor` 가 시도마다(재시도 회차는 `attempt`) 도구 결과가 정해진 그 자리에서 부른다. 모델 · 훅 · 화면은 게이트가 만든 envelope 를 받고, 쓰기 신선도 기억 · 재시도 판정은 도구의 원래 결과로 한다. 게이트가 던지면 원래 결과를 그대로 보낸다(`trace-step` `tool-output-gate`/`process` status `error`).

1. **제외**: 결과 없음(던진 도구) · `context_search` · `context_restore` · `context_status`(Plan 170 — 축소 · 보관 · 색인하지 않음)는 그대로, 지표만.
2. **read_file**: 결과는 문자열 그대로(감싸지 않음). 저장소가 있으면 파일 기반 행(`source_kind='file'`, 상대 경로 · 읽은 바이트 · 파일 sha256(16 MiB 이하) · mtime). 민감 경로면 `restricted` · 해시 없음.
3. **민감도**(§6): bash 명령 토큰 중 민감 경로(`isSensitiveTarget` = `isSensitiveForStorage`)가 있으면 보관 · 발췌 · 증거 없이 결과 그대로 + `gate.original:{stored:false, reason:"sensitive path"}`.
4. **원본(디코딩본)**: sink 가 붙잡은 스트림(bash stdout/stderr — 코드페이지 · CLIXML 판정 `decodeShellOutputDetailed`, 상한 넘은 grep 전체 목록, web 본문, 상한 넘은 MCP 결과). 없으면 직렬화 결과 하나(bash 는 결과의 stdout · stderr 필드). bash 의 빈 스트림은 원본이 아니다.
5. **줄이는가**: 원본 UTF-8 이 inline 상한을 넘거나, 도구가 이미 원본보다 적게 돌려줬다(sink 원본 > 전달 바이트 — 상한 넘은 grep · MCP 머리 · HTML 추출).
6. **분류 · 증거**(`classifyOutput` → `extractEvidence`, 원본 전체에서). 냄새 표본은 앞 64 KiB **와 뒤 64 KiB**(`sniffSample` — 러너 요약은 끝에 있다). 구조화 결과는 문자열 잎을 줄바꿈으로 이은 글을 읽는다(JSON 직렬화는 줄바꿈이 이스케이프된다). grep 은 `path:line:text` 줄.
7. **보관**(저장소가 있고 줄이거나 · 실패이거나 · `storeSmallSuccess`): 저장본 = (grep 민감 파일 일치 · bash `<경로>:` 줄 placeholder) → `redactSecretValues`(경로 축약 없음) → UTF-8. `ArtifactRepository.storeText` — 쿼터 예약 → `blobs.exclusive` 안에서 put → 같은 트랜잭션에 `blobs` · `artifacts` 행. 실패는 `stored:false` 사유(`context store quota exceeded` · `context store write failed`)로 정직하게. 도구를 다시 실행하지 않는다.
8. **암묵 의도 발췌**(줄일 때만, 민감 결과 제외): 질의 = run 의 마지막 실제 사용자 턴(`isRealUserTurn`, 4,000자) + 이 호출의 명령 · 인자 요약(`callSummary` — bash 명령, grep 패턴, web_fetch URL 경로, MCP 도구명). 모델 전달본(web_fetch 는 추출 텍스트)을 줄 경계 청크(20줄 · 4,000자)로 나눠 BM25 상위 통째 청크 3개(`gate.hits` — `{stream, lineStart, lineEnd, text}`, 청크는 스트림마다 나눠 줄 번호가 그 스트림의 것)와 구별어 12개(`gate.terms`). 성능을 위해 질의 항(영어 기능어 제외)이 부분 문자열로라도 든 청크만 토큰화하고 길이 정규화는 글자 수로 한다.
9. **envelope**(`buildEnvelope`) · **지표**(`metrics` operation `tool-gate`: raw 바이트 · 전체 envelope 바이트 · 소요 · 성공, detail 은 도구명 · 분류 · 보관 수 · 축소 여부 · 회차).

## envelope(§5.7)

- 작은 성공은 손대지 않는다. 작은 실패(구조화 결과)는 `gate: {classification, evidence}` 만 덧붙인다(문자열은 감싸지 않음).
- 줄일 때: 기존 필드는 그대로 두고 `gate` 를 덧붙인다 — `{classification, evidence, hits?, terms?, original, others?, restore?, evidenceOmitted?}`. 문자열 결과는 `{ output, gate }`. bash 는 stdout · stderr 를 **원본 전체**에서 앞 40% · 뒤 60% 로 다시 만든다(실패면 stderr 가중 0.4, 성공 0.2). web_fetch 는 `text`.
- 예산 순서: 기존 필드(종료 코드 · timedOut/aborted) · `gate.original`(보관 상태) → 증거(넘치면 뒤에서 덜고 `evidenceOmitted`) → 발췌(남은 예산에 통째로 들어가는 청크만) → 구별어 → head/tail. 스트림 없는 객체는 구조 보존 축소(문자열 앞+뒤, 긴 배열은 앞 원소 + 생략 표시)로 맞춘다.
- `gate.original`: 보관했으면 `{artifactId, stream, bytes, lines, sha256(앞 12자), generation, stored:true, redacted?, truncatedRaw?}`, 아니면 `{stored:false, reason}`.
- `gate.restore` = `context_restore({"artifactId":…,"lineStart":1,"lineEnd":…})` — `context_restore` 가 이번 요청의 도구 목록에 보일 때만.
- 생략 표식(고정 상수, V-27): `[N bytes omitted. Full output: context_restore({"artifactId":"<id>"})]` · `[N bytes omitted (kept in the context store)]` · `[N bytes omitted (not stored: <사유 코드>)]`(`context-store-unavailable` · `sensitive-path` · `quota-exceeded` · `store-failed`).
- 권위는 구조화 필드다 — 호스트 표시 · 압축 잘림 표시는 `gate.original.artifactId`(`stored:true`, ID 모양 검사)만 본다.
- (재검토 후속 N-1 · N-2, Plan 169 §15.7) 출력이 분석 창(앞 · 뒤 2 MiB)보다 크면 가운데는 버리지 않고 **문제 줄만** 싸게 훑는다(실패 · 오류 표지 줄 + 뒤 4줄, 1 MiB 조각마다 양보, 3초 · 256 KiB · 2,000 조각 상한) — 그 조각이 증거 · 발췌 후보에 들어간다. 그때 `gate.analysis: {headBytes, tailBytes, skippedBytes, middleScanned, middleExcerptCapped?}` 를 싣는다. 인라인 상한으로 만든 envelope 가 반환 예산을 넘으면 줄이기 경로로 다시 만든다(생략 표식 자리도 예산에서 먼저 뺀다).

## 배선

| 자리 | 변경 |
| --- | --- |
| `ToolExecutor` | `settings.toolOutput.gate.enabled` 면 게이트를 만든다. 시도마다 `MemoryArtifactSink` 와 `readFileMaxBytes` 를 도구 문맥에 싣고, 결과 직후 `process`. 반환에 `gateProcessed` · `gateEvidence`. `setRunContext({windowTokens, visibleToolNames, implicitIntent})` · `outputGateEnabled` |
| `ConversationRuntime` | run 시작 sync 뒤 마지막 실제 사용자 턴을 정하고, 요청마다 `setRunContext`(창이 알려졌을 때만 `windowTokens`). 루프 회복 갈래(`repeatCount > 3`)가 게이트가 다룬 실패를 정상 실패 갈래와 같은 `{error:"tool_failed", result}` 로(V-20). 실패 힌트 입력(`toolFailureDetails`) 앞에 `gateEvidence` |
| `createRuntimeEnvironment` | 게이트가 켜졌을 때만 `ToolExecutor` 에 저장소 손잡이, `createBaseTools({ readFileByteOffset })` |
| postToolUse 훅 문맥 | `gateProcessed` — 출력 절단 훅이 건너뛴다 |
| `AutoCompact.truncateOversizedToolMessages` | 80,000자 잘림 표시에 envelope 의 `artifactId`(있을 때만) |
| `MessageLedger` ② 배치 | `fillArtifactBranchCoordinates` — 같은 tool id 의 아티팩트 좌표(멱등) |

## 도구별(§5.4)

| 도구 | 게이트 켜짐일 때 |
| --- | --- |
| bash | 비민감 명령 + 사용 가능한 저장소는 spawn/StreamingArtifactSink(공유 maxRawArtifactMiB 상한, 디스크 backpressure), 나머지는 기존 execFile/메모리. 강제 결과도 부분 출력을 보관하며 취소/시간 초과/상한 초과를 구분한다. 원본이 잘리면 truncatedRaw |
| grep | 일치 수 상한(게이트와 무관, 기본 500, 파일마다 돌아가며 고름, `totalMatches` · `matchesTruncated`). 게이트가 켜졌으면 상한을 넘은 전체 목록을 sink 로 |
| read_file | 호출당 바이트 상한(`tools.readFile.maxBytes`, 0 = 프로파일). 줄 경계에서 멈추고 다음 `offset`, 한 줄이 넘으면 코드포인트 경계에서 자르고 `lineContinues=true, nextByteOffset=N` — 입력 `byteOffset` 으로 이어 읽는다. 머리말은 기존 `[file truncated: …]` 형식이라 `stripReadChunkHeader` 가 뗀다 |
| web_fetch | 본문 전체(최대 8 MB)를 sink 로, HTML 이면 원시 HTML 앞 20,000자 대신 `title` · `tables` · 추출 `text` |
| MCP | 크기 계열 거절(`MCP_RESULT_TOO_LARGE` · `ITEM_TOO_LARGE` · `TOO_MANY_ITEMS` · `BINARY_TOO_LARGE`, 그리고 `maxResultBytes` 초과)을 버리지 않고 직렬화 원본을 sink 로, 결과는 `ok:false, code:"MCP_RESULT_TRUNCATED_STORED"` + `bytes` + `head`(이진 항목은 종류 · 크기만). 형식 위반은 지금처럼 거절 |

## 민감 정책(§6)

| 대상 | 보관 | 모델 결과 |
| --- | --- | --- |
| 민감 경로(`.env*` · `.git/` · 키 · 인증서 + 저장 판정용 추가 목록 `*.kdbx` · `.npmrc` · `.pypirc` · `.netrc` · `.git-credentials` · `credentials*.json` · `*.keystore`, Windows · macOS 는 대소문자 무시) | 안 함(read_file 은 `restricted` 파일 행만) | 지금처럼 + `gate.original` 사유(구조화 결과) |
| grep 혼합 결과 | 민감 파일의 일치는 그 파일당 placeholder | 지금처럼 |
| 비밀 모양 값 | `redactSecretValues` 적용본, 실제로 바꿨을 때만 `redacted:true` | 지금처럼 |

원시 바이트는 디스크(임시 파일 포함)에 먼저 쓰지 않는다. 작은 출력/일반 도구는 메모리 sink이고, 비민감 대형 bash는 증분 디코딩·줄 단위 가림 뒤의 조각만 임시 blob으로 흘린다. URL locator 는 query · fragment 를 뗀다.

## 로그 계약

- 게이트: 저장소가 있으면 호출마다 `metrics` 한 행(`tool-gate`). 원문 · 경로 · 명령은 싣지 않는다. 저장소가 없으면 기록하지 않는다. 실행 로그에는 게이트 실패만 `trace-step`(tool 범주 → `trace` 레벨) — 오류 이름만.
- `ArtifactSink` · 분류기 · 선택기 · 발췌 · envelope: 계측 없음(순수 / 메모리).
- 실패는 무해하다 — 보관 실패는 `stored:false` 사유, 지표 실패는 삼킨다, 게이트 예외는 원래 결과.

## 측정(이 PC, 2026-10-24)

| 항목 | 값 |
| --- | --- |
| bash 40 MB 출력(10 MB 상한 — Windows 에서 kill 이 늦어 execFile 방어선 20 MB 근처에서 끊김) | 원본 21,037,056 B 보관 · `truncatedRaw` · RSS 최고 증가 124 MiB(`test/heavy/qa169-bash-capture`, 기록용 상한 400 MiB) |
| 합성 sink 101 MiB → 100 MiB 상한 | 100 MiB 붙잡음 · `truncatedRaw`(합성 시험이며 실제 bash 수집은 별도의 heavy qa166-streamed-bash 100/200MiB 시험으로 확인) |
| 암묵 의도 발췌(`chunkLines` + BM25 + 구별어, 질의 항이 거의 모든 청크에 든 최악의 합성 로그) | 1 MiB 49 ms · 4 MiB 163 ms · 16 MiB 517 ms — 선형(약 32 ms/MiB). 처음 구현(모든 청크 토큰화)은 16 MiB 6.4 초였다 |
| read_file 3 MB 한 줄 · research | 호출당 ≤ 64 KiB, 48회 이상으로 전체 재조립 · 해시 일치, 시험 전체 약 1.7 초 |

## Plan 169 리뷰 수정 · Plan 170 연동 (2026-10-24)

- 보관 직후 색인: `storeOriginal` 이 `indexer().afterArtifactStored(id, 저장본, { evidence })`, read_file 은 `readFileSpan(content)` 로 읽은 구간(머리말 제거 · 시작 줄)을
  `recordFile` 의 `readLineStart/End` 와 함께 색인한다.
- 리뷰 수정(Plan 169 §15.7): 보호 도구 패스스루(H-3), 선택기 줄 2,000자 상한 · 선형 `LOCATION` · 선형 html 훑기(H-1 · H-2), 분석용 글 앞 · 뒤 2 MiB(`analysisText` ·
  `analysisChunks`) · 조각 redaction(`redactSecretValuesYielding`) · parse5 1 MiB(M-7), 작은 bash 의 sink 전문(M-2), 잘린 grep 원본의 민감 경로(M-3), grep 파일별
  대표 일치 + `matchesPerFile`(M-6), 구조화 결과 hits `stream:"display"` · `chunkLines` LF 만(M-8), MCP 원본 JSON 풀기(L-4), web_fetch 증거는 parse5 추출본.

- (Plan 173) 조각 redaction `redactSecretValuesYielding` · `REDACTION_PIECE_CHARS` 는 `src/engine/runtime/LogRedaction.ts` 로 옮겼다. `ToolOutputGate` 는 같은 이름을 다시 내보낸다. 이유는 외부 MCP 사이드카 번들이 게이트를 거쳐 HTML 파서를 끌어오지 않게 하려는 것이다. 조각 경계는 키 본문 덩어리 가운데서 자르지 않는다(`keyBodyContinues`, 170 §16.7.2).
- (2026-10-24) 선택기의 생략 줄은 `[… N more matching lines omitted …]` 로 생략한 수를 말한다(`omittedProblemLines`). 머리 · 꼬리를 남기는 `headTailWithOmission` 은 그 줄을 포함해도 상한을 넘지 않는다.

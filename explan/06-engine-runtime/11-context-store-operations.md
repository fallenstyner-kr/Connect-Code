# Engine Runtime — 컨텍스트 저장소 운영: MCP 사이드카 · 관측 · 정리 · 벤치 · 런북 (Plan 173, UCO P7·P8)

현재 보완 계약은 [Plan 166 이후 보완 구현](12-plan166-completion.md)을 함께 본다. 최근 N 하한, Desktop 실제 lease, 파일 변경/재읽기, 요청 수명 메모리, 선택적 strict echo cache, 대용량 디스크 스트리밍, 현재 계획 교차검증과 VS Code 결과 보기를 다룬다.

UCO 묶음(Plan 166~173)의 마지막 단계다. 저장소(168) · 도구 출력 게이트(169) · 검색/복원(170) · 저널(171) · 블록(172)을 **운영**하는 표면을 다룬다.

- 외부 MCP 클라이언트용 **읽기 전용 사이드카**(`context-store`) — 우리 호스트는 띄우지 않는다.
- **관측**: `metrics` 표의 기록 지점과 `/context-store stats`. 바이트와 토큰, 추정과 서버 보고를 섞지 않는다.
- **정리 · 보존**: `/context-store purge`(dry-run 이 기본)와 보존 일수.
- **구조 벤치**: `npm run bench:context`. 4모드와 raw control, observe 를 돌린다.
- **런북**: 증상 → 먼저 볼 출력 → 조치.

모든 기능은 저장소가 켜져 있을 때만 동작한다(`contextStore.enabled` — 라이브러리 기본 꺼짐, 1.7.3 설치 기본 켜짐). 꺼져 있으면 지표 기록도 정리도 없다. 이 단계가 더한 설정 키 두 개도 기본값이면 동작을 바꾸지 않는다(D-14).

## 파일

| 파일 | 역할 |
| --- | --- |
| `src/sidecars/context-store/server.ts` | 사이드카 — 자체 JSON-RPC(stdio), 도구 3개 + (`--allow-index` 일 때) `context_index` |
| `src/engine/contextStore/ContextStore.ts` | `ContextStore.openReadOnly(...)` — 읽기 전용 연결(사이드카 전용), 보존 일수 · 연 범위 · `otherWriterAlive()` |
| `src/engine/contextStore/ContextMetrics.ts` | 지표 기록(`recordContextMetric`) · detail 정화(2026-10-29: model id 의 `/` 허용) · 90일 보존(현재 project 범위만 지운다) · 통계(`buildContextStoreStats`) · 문구(`formatContextStoreStats`) |
| `src/engine/contextStore/ContextStorePurge.ts` | `planPurge`(dry-run) · `executePurge` · `runRetention` |
| `src/engine/contextStore/ContextStoreDoctor.ts` | doctor 항목 추가 — 저널 소비 · 지표 실패 · blob 회수 · 보존 |
| `src/ui/slashCommands/SlashCommandRegistry.ts` | `/context-store stats [--project]` · `purge …` · `mcp` |
| `scripts/prepare-builtin-mcp.mjs` | 사이드카 번들(`first-party-ts`, `hostLaunched:false`, `requiresInBundle:["node:sqlite"]`) |
| `test/support/contextBench.ts` · `scripts/bench-context.mjs` | 구조 벤치 러너 · 진입 스크립트(배포물 밖) |
| `scripts/verify-reference-names.mjs` | 출시 전 점검 — 참조 프로젝트 이름 · 링크가 저장소에 0건(이름은 저장소 밖 파일에서 읽는다) |

## 1. MCP 사이드카 `context-store`

엔진은 저장소를 프로세스 안에서 쓴다(Plan 166 D-01). 사이드카는 **다른 에이전트 · IDE** 가 이 작업공간의 저장소를 검색 · 복원하는 통로다. 그래서 `BuiltinMcpCatalog` · `McpCapabilityPolicy` · in-process 해석에 넣지 않는다. 넣으면 같은 도구가 두 번 보인다.

- 실행: 외부 클라이언트가 **자기 Node(22.13 이상)** 로 띄운다.

  ```text
  node <server.cjs> --workspace <작업공간 루트> [--store-dir <dir>] [--allow-index]
  ```

  모르는 인자는 거절한다(종료 코드 2, stderr 에 사용법).
- 도구:

  | 이름 | 입력 | 비고 |
  | --- | --- | --- |
  | `context_search` | Plan 170 §8.1 과 같음 + `sessionId` | 읽기 전용 annotations |
  | `context_restore` | Plan 170 §8.2 / 172 §12 + `sessionId` | 읽기 전용 annotations |
  | `context_status` | 없음 | 가용성 · 스키마 · 세대 · 건수 · 색인 |
  | `context_index` | `{ path }` | `--allow-index` 일 때만. 쓰기 도구 |

  실행 · 네트워크 가져오기 · 압축 · 세션 변경 도구는 없다.
- `--allow-index` 는 시작 인자로만 켠다. 요청 인자나 작업공간 파일로는 켤 수 없다. 사용자 설정 `contextStore.mcp.allowIndex`(machine, 작업공간 금지)는 `/context-store mcp` 가 보여 주는 연결 명령에 이 인자를 붙일지만 정한다.
- 세션: `sessionId` 를 주면 이 프로젝트의 세션인지 확인한다. 안 주면 가장 최근에 갱신된 세션이다. 범위 규칙은 엔진 도구와 같다. 다른 세션까지 보려면 `filters.sessionOnly:false`, 이력까지 보려면 `includeHistorical:true`.
- 읽기 전용(§2.4): 요청마다 `ContextStore.openReadOnly` 로 열고 요청이 끝나면 닫는다. 기본 위치의 git 추적 판정은 프로세스 안에서 1분 캐시한다(요청마다 `git` 을 띄우지 않으려는 것).
  - 생성 · 마이그레이션 · `quick_check` · 격리 · checkpoint · `open.<pid>` 표지 · 줄 색인 캐시 쓰기를 하지 않는다.
  - DB 가 없으면 `not-created-yet`, 구판이면 `schema-older`, 신판이면 `schema-newer` 로 답한다. 모두 unavailable 이다.
  - 연결을 오래 쥐지 않으므로 엔진의 WAL checkpoint 를 막지 않는다(V-21).
- 범위(INV-07): `--workspace` 로 계산한 `project_id` 만 본다. `--store-dir` 다중 프로젝트 DB 에서도 다른 프로젝트 행은 검색 · 복원 · 상태 어디에도 나오지 않는다.
- 내용: 엔진 도구와 같은 저장본(redacted)만 돌려준다. `restricted` 원천은 placeholder 다.
- 자원:
  - 프레임 1 MiB. 넘으면 `-32600 frame-too-large`, JSON 이 아니면 `-32700`.
  - 동시 4건, 대기 32건. 넘으면 `-32000 busy`.
  - 요청당 30초 — 대기열에서 기다린 시간을 포함한다(2026-10-29). 기한을 넘기면 `TIMEOUT` 오류로 답한다. `notifications/cancelled` 로 취소하며 대기 중인 요청도 취소된다. 취소된 요청과 stdin 종료로 끝난 요청에는 응답하지 않는다.
  - 과대 프레임은 남은 바이트를 다음 프레임 머리로 잇지 않고 버린다. stdout EPIPE(클라이언트가 먼저 끊음)는 처리기가 받아 stderr 에 코드만 남긴다.
  - stdin EOF 면 진행 중인 요청을 최대 5초 기다린 뒤 끝난다. 클라이언트가 죽어 파이프가 끊겨도 같다.
- 출력: stdout 은 프로토콜 프레임만 싣는다. stderr 는 고정 코드만(시작 줄 · 거절 코드) 싣고, 경로 · 질의 · 원문 오류는 싣지 않는다.
- `node:sqlite` 가 없는 Node(20 등)에서도 `initialize` 는 성공한다. 모든 도구가 `CONTEXT_STORE_UNAVAILABLE`(reason `module-missing`, detailCode `node-too-old`)을 답한다.
- 협상 판: 2025-11-25 · 2025-06-18 · 2025-03-26 · 2024-11-05. 능력은 `tools` 만 있고 resources · prompts · 훅은 없다. 자동 tool before/after · compact 훅은 외부 클라이언트에서 **미지원**이다.

### 1.1 호스트별 `server.cjs` 위치와 Node

| 설치 형태 | 위치 | Node |
| --- | --- | --- |
| 데스크톱(Squirrel) | `%LOCALAPPDATA%\CONNECTCode\app-<버전>\resources\mcp\node\context-store\server.cjs` — 업데이트마다 `app-<버전>` 이 바뀌므로 클라이언트 설정을 다시 맞춘다 | 클라이언트의 Node 22.13+. `CONNECTCode.exe` 는 Node 로 쓸 수 없다(`RunAsNode` 꺼짐) |
| VS Code VSIX | 확장 폴더(이름에 버전 포함) 아래 `resources/mcp/node/context-store/server.cjs` | 클라이언트의 Node 22.13+ |
| VS2022 VSIX | 확장 설치 폴더 아래 `resources\mcp\node\context-store\server.cjs`(csproj Target `ConnectCollectContextStoreSidecar`) | 번들 `Runtime\node.exe`(담긴 빌드에서만) 또는 클라이언트의 Node 22.13+ |
| CLI · 소스 체크아웃 | `<저장소>/resources/mcp/node/context-store/server.cjs`(`npm run mcp:prepare` 뒤) | 클라이언트의 Node 22.13+ |

`/context-store mcp` 가 이 호스트에서의 정확한 명령을 보여 준다(`context-store.mcp: node "…server.cjs" --workspace "…"`).

배포 경로는 다음과 같다.

- VSIX 는 `package.json` `files` 에 두 파일(`server.cjs` · `LICENSE.txt`)만 넣는다.
- `npm run package` 는 `mcp:verify` 를 먼저 돌린다. 낡았거나 없는 산출물로 VSIX 를 만들지 않으려는 것이다. `scripts/build-vsix-win.mjs` 도 vsce 전에 `--check` 를 돌린다.
- 데스크톱은 `resources/mcp` 전체를 `extraResource` 로 싣는다.

VSIX 에 `resources/mcp/` 가 생기면 설치 보고의 `resourceRootFound` 가 true 가 된다. 그래도 다른 카탈로그 사이드카의 preflight · 상태는 그대로 `missing-sidecar` 이다(V-23).

## 2. 관측 — `metrics` 표와 `/context-store stats`

지표는 저장소가 켜졌을 때 이 프로젝트의 `metrics` 행으로 기록된다. 기록은 최선의 노력이다(실패해도 던지지 않는다). 읽기 전용 연결에서는 기록하지 않는다. 90일이 지난 행은 유휴 정리가 지운다.

| operation | 기록 지점 | 열 · detail |
| --- | --- | --- |
| `tool-gate` | 도구 출력 게이트(169) | raw/returned 바이트, classification |
| `request` | `ConversationRuntime` 시도마다(finally) | 아래 참고 |
| `request`(purpose `summary`) | 압축 요약 호출의 usage | 서버 보고 입력, outputTokens |
| `compaction` | 블록 압축(172) | 블록 ID · 점수 등 |
| `search` · `restore` | 모델 도구(`contextStoreTools`) | 지연, 히트 · 바이트 |
| `index` | 색인기 drain | 청크 수 · 지연 · 큐 길이 |
| `ledger-gap` | 원장 sync 누락(168) | 누락 수 |

`request` 행의 열은 다음과 같다.

- 추정 입력(`estimated_input_tokens`): 송신 전 게이트가 잰 값이다. 창을 모르고 보정 저장소도 없으면 NULL 이다.
- 서버 보고 입력(`provider_input_tokens`) = input + cacheRead + cacheWrite 이다(F-04 정의).
- 캐시 적중(`provider_cached_tokens`)도 따로 기록한다. Anthropic 은 `cacheReadTokens` 이고, OpenAI 호환은 `prompt_tokens_details.cached_tokens` 다. 후자는 입력에 이미 포함된 수라 합계에 더하지 않는다.
- llama.cpp 계열 서버의 `timings` 는 detail 의 `serverPromptMs` · `serverPromptN` · `serverCacheN` 이 된다. 이 관측 값들은 provider 의 usage 사건에만 실려 오고, 런타임 `usage` 사건 · 세션에는 싣지 않는다(D-14).
- detail: runId · iteration · attempt · purpose · model · usageReceived · outputTokens · ttftMs · window · outcome. 2026-10-29: `purpose`(`main` · `summary` · `probe`)와 `attemptId` 를 실제로 기록하고, 재시도 attempt 번호가 밀리던 것을 고쳤다.

시도 하나는 한 행이다. 누적 usage 청크가 여러 번 와도 마지막 값 하나만 남는다. 서버가 usage 를 주지 않으면 서버 열은 NULL 이다. 0 이 아니다.

- detail 정화(`sanitizeMetricDetail`): 키는 식별자 모양, 값은 수 · 불리언 · null · 짧은 식별자 문자열(공백 · 경로 · 64자 초과 제외)만 남긴다. 본문 · 프롬프트 · 경로 · 비밀은 들어가지 않는다.
- `/context-store stats [--project]` 의 줄:
  - `context-store.stats.toolOutput` — 게이트가 **처리한** 호출에 대해서만 `1 − Σreturned/Σraw` 다. 보호 도구 · 결과 없음 · read_file 기록은 빠진다. 처리한 호출이 0 이면 `no activity to measure` 다. 문구는 "tool output bytes reduced N%" 이고, 토큰 절감은 말하지 않는다.
  - `context-store.stats.retained` — 보관량(원본 · 원장 · 이벤트 · 블록 · 청크)을 보인다. 같은 `raw_sha256` 은 한 번만 센다. 끝에 `(kept, not a saving)` 를 붙인다.
  - `context-store.stats.requests` — 추정 토큰과 서버 보고 토큰, 추정 오차를 보인다. 서버가 주지 않으면 `server-reported tokens not reported by the server` 다.
  - `context-store.stats.cache` — 캐시 적중 비율과 미스 원인(새 내용 / 압축 직후 / 모델 전환 / 불명)을 보인다. 서버가 주지 않으면 그렇다고 말한다.
  - `context-store.stats.compaction` — 확정 · 거절 · 평균 점수, 재-prefill 비용 · 요청당 절감 · 손익분기를 보인다. purge 로 블록이 사라졌으면 그 블록은 세지 않는다.
  - `context-store.stats.search` · `restore` · `index` — 횟수와 p50/p95 지연이다. `ledgerGaps` 도 있다.

## 3. 정리 · 보존 — `/context-store purge`

```text
/context-store purge (--session <id> | --artifacts-older-than <일> | --unreferenced | --all) [--yes [--plan <id>]]
```

- `--yes` 가 없으면 **계획만** 보인다(dry-run, 삭제 0). 계획에는 다음이 들어 있다.
  - 계획 ID
  - 대상 수와 바이트
  - 예시 ID 10개
  - 다른 세션의 블록 중 복원 불가가 되는 수
  - 참조 중이라 뺀 수
  - 포함하지 않는 것(백업 · 세션 파일 · 첨부 · WAL — 안전 소거가 아니다)
- `--yes --plan <id>` 는 그 계획 그대로일 때만 지운다. 그 사이 대상이 바뀌었으면 `not run (plan-changed)` 와 새 계획을 보인다. `--yes` 만 주면 지우지 않고 `plan-required` 와 지금 계획을 보인다(2026-10-29 — 종전에는 계획 대조 없이 지웠다).
- 지우기 직전 트랜잭션(원천 200개 단위)마다 참조를 다시 본다. 그 사이 작업 뷰 · 살아 있는 블록 · 저널 · 백업 pin 이 가리키게 된 아티팩트는 건너뛰고 수를 보고한다.
- 원천 행과 그 파생 행(`content_chunks` · `chunk_publications` · `recall_deliveries` · `artifact_line_index` · `compression_children`)은 같은 트랜잭션에서 지운다. blob 파일은 다음 유휴 정리가 지운다(첫 계산은 계획만, 유예 10분). 다른 프로젝트나 백업이 참조하는 blob 은 남는다.
- `--all`:
  - 기본 위치에서는 다른 살아 있는 writer 가 없을 때만 실행한다. 있으면 `writer-alive` 로 거절한다.
  - 연결을 닫고 DB · WAL · SHM · `blobs/` 를 지운다. `backups/` 는 남기고 그렇다고 말한다. 다음 실행이 새 저장소를 만든다.
  - 명시 위치(`contextStore.directory`, 다중 프로젝트) DB 에서는 이 `project_id` 의 행만 지운다. DB 파일과 다른 프로젝트의 blob 은 남는다.
- 열려 있는 이 대화 자신의 세션은 지우지 않는다(`current-session`). 새 대화에서 지운다.
- 데스크톱 채팅 입력에서 `purge` 는 막혀 있다(읽기 전용 명령만 허용). CLI · VS Code 에서 실행한다.
- 보존(`contextStore.retentionDays`, 기본 60, 0=무기한, 0~999, machine · 작업공간 금지):
  - 어디서도 참조하지 않는 **도구 출력 아티팩트**만 대상이다.
  - 유휴 정리마다 한 번 계산한다. 첫 계산은 계획(`store_meta.retention_plan:<project>`)만 남긴다. 계획 시각에서 `RETENTION_GRACE_MS`(24시간, 벽시계 기준) 뒤의 계산에서 그 계획에 있고 여전히 참조가 없는 것만 지운다.
  - 0(무기한)으로 바꾸면 남은 계획 행도 지운다. 다시 켜면 첫 계산은 계획만이고 유예가 처음부터 돈다(M3). 계획을 세운 때와 기간이 다르면 그 계획을 버리고 새로 세운다.
  - 원장 메시지 · 블록 · 저널은 자동으로 지우지 않는다(INV-01).
  - `doctor` 의 `context-store.retention` 줄이 다음 정리의 계획 수를 보인다.

## 4. 구조 벤치 — `npm run bench:context`

```text
npm run bench:context -- [--modes baseline,tool-only,conversation-only,hybrid] [--seed 173] [--scale ci|large] [--window 12000] [--observe] [--raw-control] [--out <dir>]
```

- 스텁 모델이 고정 시나리오를 재생한다. 시나리오는 9턴이다: 규칙 문장 2개, 테스트 · 컴파일 로그, 큰 JSON · CSV, 한국어 문서, 복원 1회, 다른 작업공간 비밀 검색 1회.
- 도구 출력은 시드 고정 생성기(`context-bench-gen/1`)가 만든 픽스처를 실제 bash 도구에 `node emit.js <file>` 로 흘린다. 큰 픽스처는 커밋하지 않는다. 보고서에 시드 · 판 · digest 를 남긴다.
- 모드 ↔ 플래그는 Plan 173 §5.1 표와 같다. 압축은 결정적(추출) 모드로만 한다. 모델 품질은 재지 않는다.
- 모드마다 별도 임시 루트를 쓴다(작업공간 · 저장소 · 보정 · 창 학습 · 세션 파일). baseline 은 저장소를 만들지 않는다. 호스트처럼 세션 파일 적재 뒤 조정과 run 뒤 저장 · 내구성 결합을 한다.
- `baseline` 은 지금 제품 그대로다(capsule 압축 켬). 보고서에 `baselinePolicy: current-product` 를 적는다.
- `--raw-control` 은 게이트 · 압축을 모두 끈 실행이다. 4모드 표에 섞지 않는다. 창을 넘으면 `failed` 로 기록하고 우회하지 않는다.
- `--observe` 는 baseline 을 한 번 더 보낸다. 본문 digest 가 baseline 과 같아야 한다. 실행 루트 경로 · bash 소요 시간 필드 · capsule 의 무작위 단위 ID 만 지우고 비교한다. 같은 픽스처의 tool-only 판단은 별도 복사본에서 재생해 예상치로만 보인다.
- 블록 모드가 한 번도 블록을 쓰지 못하고 기존 capsule 로만 압축했으면 그 모드는 `degraded` 다. 블록 모드 결과로 세지 않는다.
- 산출물은 `--out`(기본 OS 임시 폴더 `connect-context-bench-reports/`) 아래의 `bench-YYYYMMDD-HHmm.json` 과 `.md` 다. 필드는 Plan 173 §5.4 와 같고, 실행별 행 · 무결성 · 미측정 목록이 더해진다.
- 판정(`benchVerdict`)은 바꿀 후보 모드에 다음 사유가 하나라도 있으면 기본값 전환을 막는다.
  - 제약 유실 · 환각 결정 · 도구 쌍 고아 · 교차 누출 · 해시/원본 오류
  - 격리 위반, observe 본문 불일치, 강등, 성공률 하락
  - **서버 보고 토큰 없음**(`token-saving-unproven`). 구조 벤치는 스텁이라 언제나 이 사유가 붙는다.
- 측정 안 된 조건(과제 0개 · 벽시계 · 환각 수 null · baseline 미측정)은 통과가 아니라 거부 사유다(`*-not-measured`). 회차 값은 중앙값으로 비교한다(M2).
- 전환 판단은 실모델 벤치로 한다: `node scripts/bench-context.mjs --live --endpoint <url> --model <id> [--api-key-env NAME] [--runs 3..20] [--timeout-ms N] [--modes a,b] [--dry-run] [--live-allow-any-tool]`.
  - 기본 끝점 · 모델은 없다. 키는 `--api-key-env` 가 가리키는 환경변수에서만 읽는다(`--api-key` 와 자격증명 · 쿼리가 든 끝점은 거절).
  - 모델의 도구 호출은 신뢰하지 않는다 — 기본은 벤치 자신의 emit 명령과 읽기 전용 `context_*` 도구만, 나머지는 거절하고 `refusedToolCalls` 로 센다. `--live-allow-any-tool` 은 임시 작업공간에서 모든 도구를 자동 승인한다.
  - 모드 실행이 `provider_error` · `aborted` 로 끝나면 종료 코드 1, 잘못된 인자는 2.
  - **실모델로는 아직 실행하지 않았다.** 1.7.3 설치 기본값의 UCO 4키 ON 은 사용자 결정이고 아래 §5 의 조건은 미충족이다.

## 5. 기본값 전환 절차(Plan 173 §9)

> 2026-10-29: 1.7.3 설치 기본값에서 아래 단계 2~4 의 기본값을 사용자 결정으로 한꺼번에 켰다. 표의 실모델 벤치 조건은 충족하지 않았다(남은 위험). 되돌리기는 표 아래 그대로다.

| 단계 | 조건 | 바꾸는 기본값 |
| --- | --- | --- |
| 2 | 168~170 착지 + 구조 벤치 통과 + 실사용 QA + 실모델 벤치에서 `tool-only` 가 baseline 대비 과제 성공률 · 과제당 총 입력 토큰(서버 보고) 중앙값 · 벽시계 중앙값 모두 나빠지지 않음 | `contextStore.enabled`, `toolOutput.gate.enabled` → true(VS2022 C# "키 없음" 기본값도 함께) |
| 3 | 171 착지 + QA | `contextStore.journal.enabled` → true |
| 4 | 172 착지 + 실모델 벤치에서 `hybrid` 가 같은 세 조건 | `contextWindow.compaction.blocks` → `auto` |

각 전환은 별도 커밋으로 한다. 버전 상향 폭은 사용자가 정한다. 서버가 usage 를 주지 않아 토큰 조건을 입증할 수 없으면 전환하지 않고 사용자 결정으로 넘긴다.

되돌릴 때는 enabled 키를 false 로, `blocks` 를 `off` 로 둔다. 저장소 데이터는 남고 동작만 이전으로 돌아간다. **이 계획 시점에는 어느 단계도 실행하지 않았다**(실모델 벤치 미실행).

## 6. 런북

"확인할 출력" 열의 이름은 실제 출력 줄의 머리다. `test/qa173-runbook.test.ts` 가 각 이름이 지금 출력에 있는지 확인한다(V-12).

| 증상 | 먼저 확인 | 확인할 출력 | 조치 |
| --- | --- | --- | --- |
| "컨텍스트 저장소를 쓸 수 없습니다" | `/context-store doctor` 첫 줄의 이유(module-missing · fts5-missing · open-failed · disk-full · corrupt · schema-newer · schema-older) | `context-store` | Node 22.13+ 런타임(VS2022 는 번들 Node), 권한, 디스크, 백업에서 복원 |
| 송신 전 차단(`CONTEXT_BUDGET_EXCEEDED`) | 창 · 출처, 보정 표본(CLI `doctor`) | `preSendGate` | `/compact`, 새 대화, 큰 창 모델, 첨부 줄이기, 프로필 창 선언. 급하면 `contextWindow.preSendGate=warn` |
| 서버 템플릿 400("System message must be at the beginning") | 요청의 system 수 | — | 단일 system 병합 회귀 확인(Plan 167 시험) |
| 검색 결과 0 | 색인 진행 · 대상 여부(restricted) | `context-store.index` | `/context-store status`. 질의를 3음절 이상 · 경로 · 오류 코드로 |
| 과거 결정이 사라짐 | 저널(이벤트) · 블록 · 거절 이력 | `context-store.state` · `context-store.journal` · `context-store.blocks` | `/context-store state`, `context_search sources=events` |
| 압축 후에도 넘침 | 보정 오차 · 보호 범위 · 블록 거절 | `context-store.blocks` · `context-store.stats.compaction` | 품질 게이트 거절 사유, 결정적 블록 동작 여부 |
| 원문 복원 실패 | blob 상태(missing/corrupt) | `context-store.orphans` · `context-store.integrityCheck` | `/context-store doctor --integrity`, 백업 |
| DB locked(`STORE_BUSY`, `store-busy`) | 다른 프로세스 · 긴 트랜잭션 · 열린 사이드카 읽기 | `context-store.walCheckpoint` | busy_timeout, 동시 프로세스 확인. 사이드카는 요청마다 열고 닫는다 |
| 디스크 사용 큼 | 크기 · 회수 가능 blob · 보존 | `context-store.size` · `context-store.blobReclaim` · `context-store.retention` · `context-store.stats.retained` | `purge --unreferenced`, 보존 일수 |
| 블록/저장소를 끈 뒤 긴 대화가 넘침 | 작업 뷰의 블록 렌더 수 | `context-store.blocks` | `/compact` 1회(기존 capsule 로 병합), 그래도 넘치면 새 대화 |
| 스트림은 연결되나 응답 없음 | 서버 timings · 첫 토큰 지연 · 게이트 차단 | `context-store.stats.requests` | 기존 idle 타임아웃 · 재시도 경로, 서버 로그 |
| 통계가 이상함(바이트와 토큰 혼동) | stats 의 단위 라벨 | `context-store.stats.toolOutput` · `context-store.stats.requests` | 바이트 감소와 토큰 수를 따로 읽는다 |
| 검색 · 복원 도구가 두 번 보임 | 이 호스트의 MCP 서버 목록 | `mcp` · `context-store.mcp.note` | 그 항목을 지운다(엔진은 저장소를 프로세스 안에서 쓴다) |
| 외부 클라이언트에서 사이드카가 뜨지 않거나 `CONTEXT_STORE_UNAVAILABLE` | 클라이언트 Node 판, `.cjs` 경로, `--workspace` · `--store-dir`, detailCode | `context-store.mcp` · `context-store.mcp.node` | §1.1 표대로 경로 · Node 를 맞춘다. `CONNECTCode.exe` 를 Node 로 쓰지 않는다 |
| 정리가 아무것도 지우지 않음 | 계획 · 참조 중 제외 · 다음 정리 | `context-store.purge.plan` · `context-store.purge.kept` · `context-store.retention` | `--yes --plan <id>` 로 실행, 참조(작업 뷰 · 블록 · 저널 · 백업)를 확인 |

**CONNECT Code 자신의 MCP 설정에 context-store 사이드카를 추가하지 말 것.** 내장 도구와 같은 기능이 두 번 보인다.

## 7. 출처 미기록 점검(V-13, Plan 166 Q-4)

```text
node scripts/verify-reference-names.mjs --names-file <저장소 밖 파일> [--urls]
node scripts/verify-reference-names.mjs --blueprint <청사진 문서>
```

- 이름은 저장소 밖 파일에서 읽는다. 스크립트 · 시험 · 문서에는 실제 이름이 없다.
- 이름 파일이 저장소 안에 있으면 실행하지 않는다.
- 검사 대상은 추적 파일과 무시되지 않은 새 파일이다. 대소문자는 구분하지 않고, 더 긴 단어의 일부는 맞지 않는다.
- 보고는 파일:줄만 적고 맞은 글은 적지 않는다.
- `--urls` 는 바뀐 파일 · 새 파일의 외부 URL 목록을 사람이 검토하도록 덧붙인다.
- 종료 코드: 0 = 0건, 1 = 발견, 2 = NOT RUN(이름 없음).

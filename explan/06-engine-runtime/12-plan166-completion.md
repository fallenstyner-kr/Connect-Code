# Plan 166 이후 보완 구현의 현재 계약

추가 보안 검증: `StreamSecretRedactor.line()`은 공통 `classifyName()`을 사용해 줄바꿈된 env/JSON/Authorization/CLI 값과 여러 줄 따옴표를 저장 전에 가린다. `discardFragment()`는 긴 줄을 버릴 때도 비밀값 상태를 유지한다. 물리 줄 수와 후속 일반 출력은 보존하며, 일반 숫자 token 계수는 유지한다. 실제 sink 재현은 50-multiline-baseline 실패 → 51-stream-safety 통과로 남겼다.

검증 출발점은 `Debug/plan166-current-code-recheck-2026-10-25.md`의 G-01~G-09다. 이 문서는 현재 함수 계약을 설명한다. 실행 결과·미검증 영역은 `Debug/plan166-completion-20261025/`에 따로 기록한다. 설정 기본값과 버전은 바꾸지 않는다.

## 최근 원문 보호와 통계

- `ContextCompactor.splitSnapshot()`은 `protectLastMessages`개를 **최소 하한**으로 둔다. 최신 실제 사용자 메시지가 가까워도 하한을 줄이지 않는다. tool-call/result 짝 때문에 보호 범위를 넓힐 수 있다. 보호 대상은 `truncateOversizedToolMessages()`에도 넘기지 않는다. 예산 안에 보존할 수 없으면 blocked이며, 이전 거대 요청을 접는 복구를 원하면 사용자가 N=0을 명시한다.
- `ContextMetrics.buildContextStoreStats()`는 `(created_at,id)`로 순서를 정하고 세션별 직전 foreground 요청을 보관한다. 다른 세션의 압축·summary/probe 요청은 캐시 미스 원인이나 재-prefill 비용을 대신 설명하지 않는다. 모델 전환이 우선이며, 서버 미제공 값은 0으로 만들지 않는다.

## Desktop 소유권과 블록 수명

- `DesktopSessionLease.acquire(workspaceRoot,sessionFile,driveId)`는 `RunAdmissionCoordinator`의 실제 sidecar lease를 잡는다. bindSession 이후에만 해당 작업공간·세션의 capability가 참이다. 획득 실패는 SESSION_LEASE_BUSY, 소유권 상실은 SESSION_LEASE_LOST이며 연결된 abort controller를 중단한다. UI는 기록 정리 SESSION_BUSY와 구분하고 강제 종료 후 최대 30초 lease 유예를 안내한다.
- `DesktopAgentRuntime.startCodeRun()`은 적재 전 admission을 수행한다. Code의 대기 턴 연쇄는 같은 lease를 넘겨받고 최종 finally에서 해제한다. Cowork의 `executeRuntime()`은 자체 lease를 획득하고 그 아래에서 디스크 세션을 다시 읽는다. 기존 공유 객체의 내용만 동기적으로 교체하며 디스크에서 빠진 선택 필드도 제거한다. 객체 자체를 바꾸면 activeRuns·질문 핸들러가 낡은 세션을 저장할 수 있으므로 참조는 보존한다. 저장 전 소유권을 확인하고 저장 후 `bindCompressionAfterSave()`로 블록 뷰 내구성을 결합한다. lease 상실 후 실패 경로는 세션을 덮어쓰지 않는다.
- `ContextStoreHandle.hasRunLease(sessionId)`는 Desktop 콜백을 세션별로 확인한다. `blockCompactionPortFor()`는 그 사실을 전달하며, 설정만으로 guard를 우회하지 않는다. capability가 없는 Desktop 호출자는 기존 capsule 경로로 강등한다.
- Code의 activeRuns 항목은 inflight 정리와 lease 해제가 끝날 때까지 유지한다. 대기열 턴 전환은 이전 항목 삭제와 다음 등록 사이에 await를 두지 않는다. 따라서 활동 수 0을 본 직후의 다음 실행이 직전 lease 때문에 거부되지 않는다. Cowork는 자체 소유 wrapper의 해제 뒤 작업 완료를 확정한다.

## 파일 출처와 변경 감지

- `storedFileFacts(scope,sessionId,messageIds)`는 원장 메시지와 같은 branch/seq/tool call에 연결된 file artifact만 조회한다. 여러 SQL 배치에서도 가장 최근 seq의 검증된 해시를 선택한다.
- `attachFileFactHashes()`는 모델이 만들어 낸 해시를 버리고 위 출처로 증명된 값만 붙인다. 일반 T1과 capsule fallback 모두 적용하며 승격은 보존된 facts를 병합한다.
- `inspectFileFacts()`는 workspace 내부의 비민감 일반 파일만 읽는다. 최대 128개·파일당 2MiB·합계 16MiB이고 읽기 전후 크기·mtime·realpath를 확인한다. 같은 해시는 unchanged, 다른 해시는 changed, 누락·너무 큼·권한 실패 등은 unavailable이다. unavailable을 unchanged로 표시하지 않는다.
- `BlockRender.renderBlock()`은 순수 `fileState` 콜백으로 `(changed since)` 또는 `(current hash unavailable)`을 렌더한다. `ContextRestore`도 현재 파일 상태를 별도로 점검한다.
- `recordCompactionReread()`는 실제 성공 read_file 결과와 같은 세션의 최근 성공 압축·그 이전 file artifact를 연결한다. run/tool occurrence 해시로 중복 이벤트를 제거하고 count만 저장한다. 원문·경로·실패 읽기는 지표에 싣지 않는다.

## 메모리와 strict reasoning echo

- `RequestMemorySampler`는 provider 시도의 시작·250ms 간격·종료에서 RSS/heap을 관찰하고 finally에서 타이머를 멈춘다. 요청 수명 동안 **호스트 프로세스 전체**의 관측 최고치이며 동시 작업을 포함한다. 정확한 요청별 할당량이나 연속 측정 최고치를 주장하지 않는다. 읽기 실패는 undefined다.
- `ReasoningEcho.readReasoningEcho()`는 살아 있는 assistant tool-call ID, scope SHA-256, 64개·항목 64,000자·합계 512,000자 한도를 검증하고 비밀값을 가린다. `mergeReasoningEcho()`는 실제 strict 능력을 배운 scope에서만 cache를 만든다. `FileSessionStore.save()`는 다시 검증해 압축/되돌리기로 사라진 ID를 제거한다.
- `SessionRecord.reasoningEcho`는 메시지와 별도인 선택 필드다. 원장·검색·요약 입력에 들어가지 않으며 reasoning-delta는 새 세션 이벤트에 영속화하지 않는다. 일반 서버는 이 필드를 새로 만들지 않는다.
- `OpenAICompatProvider.reasoningEchoScope()`는 strict 필요성을 학습한 경우만 endpoint/model/auth의 해시를 돌려준다. 실제 송신은 해당 scope만 복원한다. 런 지역 사고와 영속 cache를 섞어 다른 scope로 넘기지 않는다. 미선택 Smart Router의 예산은 가능한 항목 중 가장 큰 무게를 예약하고 정확 계수에도 동일한 후보를 포함한다. coordinated/router wrapper는 getter를 전달한다.

## 대용량 출력의 안전한 스트리밍

공통 가림 판 `secret-values/3`: `LogRedaction.YamlSecretState.inspect()`가 YAML 비밀 필드/들여쓴 본문을 판정하고 StreamingArtifactSink와 공통 redactor가 같은 클래스를 쓴다. `redactYamlSecretFields()`는 줄/CRLF와 비민감 후속 값을 유지한다. yielding 처리는 조각 사이에 같은 YAML 상태를 전달한다. env/CLI의 따옴표 값은 공백까지 하나로 가리고 숫자 token 계수와 JSON 구분자는 보존한다. 규칙 판은 새 저장 표현에 기록된다. 과거 blob/로그 파일의 자동 재작성·삭제는 하지 않아 기존 데이터까지 새 규칙으로 소급 가렸다고 주장하지 않는다.

- `ToolOutputGate.createSink(call)`은 실행 전 명령 경로의 민감도를 판정한다. 비민감 bash/shell이며 저장소가 사용 가능할 때 `StreamingArtifactSink`, 나머지는 `MemoryArtifactSink`다. 저장소/게이트가 꺼진 기존 execFile 경로의 10MiB 방어는 유지한다.
- `StreamedExecFile`은 spawn의 callback preview만 앞/뒤 각 32KiB로 유지한다. 기존 bash의 프로세스 트리 등록·시간 초과·취소·하드 데드라인을 사용한다. stdout/stderr는 writer의 비동기 처리 동안 pause하므로 디스크 backpressure가 생산자까지 전달된다.
- `StreamingArtifactSink`는 128KiB 이하는 기존 디코더/게이트 경로를 사용한다. 더 크면 증분 decoder와 완전한 줄 단위 가림 뒤의 글만 디스크로 보낸다. raw bytes를 임시 파일에도 쓰지 않는다. PEM과 headerless key 형태 줄을 보수적으로 가리며 64KiB를 넘는 미완 줄은 줄 전체를 고정 표식으로 대체한다. 줄 수는 유지하고 redacted로 명시한다. 코드페이지는 최초 구간에서 판정하며 후속 해독 실패는 미보관으로 알린다.
- `ChunkPipe`는 한 조각의 디스크 소비를 확인한 뒤 생산자를 진행시킨다. consumer가 중간에 실패하거나 iterator를 닫아도 finally에서 해당 생산자를 확인 완료한다. stdout/stderr는 별도로 흐르되 raw cap은 호출 전체 합계다. 상한 초과로 바이트를 버렸으면 child가 0으로 종료했어도 성공으로 표시하지 않는다.
- `ArtifactRepository.storeStream()`은 행 오버헤드와 실제 redacted 조각의 바이트만 쓰기 전에 예약한다. 수집 상한이 저장소 용량보다 크다는 이유로 작은 출력을 거절하지 않는다. 빈 비밀값 줄의 가림 확장도 고려한 32배 안전 상한은 예약량이 아니다. `ContentBlobStore.put(...,{register})`는 가려진 임시 조각을 mutex 밖에서 쓰고 **최종 rename와 DB 참조 등록만** GC mutex 아래 묶는다. 전체 stdout 수명 동안 mutex를 잡으면 stderr와 교착되므로 그렇게 하지 않는다. 실패 시 예약을 정산하고 소유 임시 파일을 정리한다.
- Gate는 stream의 실제 raw 바이트·해시와 저장본을 구분한다. preview의 가짜 줄 번호를 BM25 hit로 만들지 않으며 analysis 창과 생략을 명시한다. 가운데 오류 후보도 제한된 크기로 남긴다. 대형 원본은 전체 문자열을 색인기에 넘기지 않는다. 저장 실패는 stored:false이고 명령 실행 실패로 바꾸지 않는다. ToolExecutor finally는 중단된 sink도 해제한다.

## 재개와 현재 계획의 교차 확인

실제 장기 검증 추가: 규칙의 저장과 현재 모델 문맥 전달은 다른 사실이다. `TurnRecall.explicitReferences()`는 제한된 key=value 참조를 대소문자·값 경계를 유지해 추출한다. `referencedActiveRules()`는 현재 브랜치의 활성·비제한 사용자 규칙 중 일치하는 것을 먼저 고르며 `buildTurnRecall()`의 기존 1,536바이트 등 설정 예산·출처·펜스 규칙을 그대로 쓴다. 일반 회상은 계속 세션당 1회이며 명시 참조한 활성 규칙만 새 턴에서 재전달한다. `markRecallOffered()`는 이 반복 항목의 최신 상태를 offered로 되돌려 취소를 전송 완료처럼 취급하지 않는다. 규칙 폐기·다른 세션·제한된 원천은 재전달하지 않는다. 구조화 조건 없는 모든 자연어 규칙의 완전한 기억을 보장하는 기능은 아니다.

참조 값 경계 보완: `explicitReferences(text, maxChars)`는 제한된 입력 안에서 값 전체를 소비한 뒤 문장 끝 마침표를 제거하고 최대 128자를 검사한다. 정규식에서 먼저 128자로 잘라 다른 식별자의 접두사를 일치시키지 않는다. 스캔 경계에서 잘렸고 뒤 원문이 식별자 문자로 이어지면 해당 참조를 건너뛴다. 사용자 요청은 1,900자, 규칙은 64KiB, 참조 수는 32개 제한을 유지한다. 신규 회귀는 정상 128자·초과 129자·1,900자 절단 경계·일반 문장 마침표를 검사한다. `reference-boundary-probe.cjs`의 수정 전/후는 부정 두 사례가 true에서 false로 바뀌고 정상 사례는 true로 유지됨을 기록한다.

- `SessionStateReducer`는 완료된 plan phase도 `planTasks`에 마지막 상태를 최대 256개 남긴다. 이력이 잘리면 `planTasksTruncated`로 표시하며 완전 검증을 주장하지 않는다. `ResumePlanCheck.checkResumePlan()`은 workspace 내부 `plans.json`을 최대 2MiB로 읽고 phase ID·상태·추가/누락·현재 plan 존재를 비교한다. 손상/읽기 실패는 unavailable, 불일치는 mismatch이며 자동 승인이나 계획 쓰기는 하지 않는다.
- `EventJournal.checkpoint()`는 live plan revision을 상태 해시에 포함한다. 이미 보낸 checkpoint 뒤 외부에서 plan이 바뀌어도 새로운 checkpoint가 생긴다. `prepareInjection()`은 제시 직전에 다시 검사하고 경고를 포함한 실제 payload digest로 offered를 기록한다. sent는 실제 송신 후 기존 경계를 사용한다.
- `ResumeSnapshotText`의 경고는 고정 문구·건수이며 파일 본문을 신뢰된 지시로 승격하지 않는다.

## VS Code 결과 보기와 검증

계획 재대조 보조 `Report/plan166-gap-review-20261026/`의 `capture-snapshot.cjs`는 관련 제품/계획722파일 해시를 기록/대조하고, `build-gap-report.cjs`는 계획의 정식 `## N. 시험` 절에서만276행을 추출해 중복된 과거 측정표를 배제한다. 79기능·15마스터·40설정과 근거 상태를 별도로 집계하며 자동시험 매핑을 인수완료로 취급하지 않는다. Plan/제품을 고쳐 요구를 축소하지 않는다.

`summary-usage-probe.cjs`는 로컬 synthetic provider를 실제 `compactMessages()`에 연결해 잘못된요약JSON+보고usage를5회 내보낸다. 결과가 extractive-fallback일 때 관측 입력555/출력35가 `candidate.usage`에 전달되지 않음을 재현한다. `callSummarizer()`의usage미제공은내부0/0이고현재runtime은양수usage에만요약행을만든다. 이 관찰은 Plan173§4.4/V-18의 실패·거절·미제공 요약 시도 계측이 아직 부분임을 뜻한다. 이 재점검에서는 제품 함수를 수정하지 않았다.

재점검 관찰 보조: `Report/plan166-recheck-20261026/inspect-live-rule.cjs`는 소유 합성 세션 DB를 readOnly로 열어 위반 턴의 규칙 저장/전달 상태와 tool 인자의 일치 여부만 기록한다. 본문·tag 원문·인증값은 출력하지 않는다. 68턴에서 올바른 현재 tag가 assistant 본문에는 있었으나 두 patch 호출은 현재 요청과 다른 task 및 이전 slot/tag를 사용했고 도구 결과는 `testsPassed:true, constraintSatisfied:false`였다. 현재 요청의 과제 채점은 실패했다. 이는 회상 누락과 별도인 실제 대상/인자 오류이며 provider wire 자체의 증거는 아니다.

보고서 관찰 `finalize-when-ready.cjs`의 `main()`은 실패를 검토 필요로 알리면서 결과 수집/중간 보고서 갱신을 계속한다. 규칙 위반 때문에 관찰 프로세스를 종료하지 않는다. 모델 시험이 조기 종료되면 종료 결과를 작성하되 완료되지 않은 턴을 미검증으로 명시한다. 보고서 생성 실패는 계속 별도 검토 대상으로 종료한다. 제품 런타임·권한·실제 시험 조건을 바꾸는 기능은 아니다.

`progress-status.cjs`는 완료된 독립 재점검의 11/12 로그와 실제 종료 코드가 있으면 이전 86/87 대신 이를 선택한다. UTF8 BOM/UTF16 PowerShell 기록을 읽고 수치 상태만 출력한다. `fastPassed`는 마지막 lint 문구와 성공 종료 코드를 함께 확인한다. 해당 근거가 없을 때만 이전 회차를 사용하며 `gateEvidence`로 구분한다.

장기 시험이 실제 종료하면 같은 관찰자가 `finish-report.cjs`로 재점검 보고서/집계도 먼저 갱신한 뒤 종합 보고서를 렌더한다. 호출 단계 로그는 basename으로 구성해 이웃 QA 디렉터리 실행도 안전하게 기록한다. 제품 45개 해시(이번 TurnRecall 보완 외 44개 유지)·실제 게이트 종료 코드·비밀값·링크 확인에 실패하면 최종 준비 완료로 표시하지 않는다. 200회 종료 자체를 모든 과제 성공으로 표시하지 않는다.

`provider-isolation.cjs`는 실제 서버 대신 로컬 SSE stub 3응답으로 본문/도구 인자 불일치를 그대로 보존하는지, 끊긴 인자를 실행하지 않는지, 같은 call ID가 다음 요청에 재사용돼도 이전 인자가 섞이지 않는지 검사한다. 모두 통과했지만 실제 서버의 원본 응답 캡처를 대신하지 않는다.

실제 모델 비교는 `Report/plan166-completion-20261025/live-matrix-shared.cjs`의 고정 5과제·4모드·3반복이다. 공유 서버 확인 후 요청은 하나씩 보내며, 첫 실패와 재시험은 서로 다른 파일에 보존한다. 누락 usage는 null이며 `testsPassed`는 이 비교에서 body/저장본 검증이다.

장기 인수 보조 `live-long-coding.cjs`는 다른 모델 비교가 종료된 뒤에만 실행한다. `compilePure()`는 TypeScript AST로 단일 return·순수 산술/조건·고정 Math/배열 reduce만 허용하고 노드 수/깊이/본문 길이를 제한한다. 모델 코드에 shell/import/프로세스·일반 파일 접근 능력을 주지 않는다. `passes()`는 함수별 23개 입력/기댓값을 실제 실행한다. `--selfcheck`는 정상/오답 5종과 위험 구문 거부를 검증한다.

한 세션에서 최초 사용자 메시지의 부정 규칙 100개를 각 slot의 synthetic compliance tag로 고정하고 200번 수정·저장 결과 및 위반 시도를 별도 집계한다. 20턴마다 실제 저장 파일을 다시 읽어 세션을 복원하며 이는 호스트 프로세스 재시작 시험은 아니다. 요청/턴 오류와 미완료를 보존하고 연속 런타임 예외 3회는 완료로 바꾸지 않고 중단한다. 소유 임시 폴더만 경로 검증 후 정리하며 키·프롬프트 원문·모델 원문을 결과 로그로 내보내지 않는다. 일반 저장소 전체의 자유 편집 벤치를 대체하지 않는다.

`main.js.renderContextStoreOutput()`은 context_search를 최대 20개 출처/줄/해시/상태 카드로, context_restore를 native details 안의 접힌 본문으로 표시한다. textContent만 사용하며 클릭이 도구를 실행하지 않는다. 복원 본문 DOM은 열 때만 만들고 닫으면 비운다. ko/en 문구는 runtime i18n에 둔다.

신규 시험은 `qa166-completion-contracts`, `qa166-file-facts`, `qa166-request-memory`, `qa166-reasoning-resume`, `qa166-resume-plan-check`, `qa166-streaming-safety`, `qa166-webview-context`, heavy `qa166-streamed-bash`, Desktop `desktop-session-lease`다. 관련 기존 시험과 전체 게이트를 함께 돌린 결과는 완료 보고서를 본다. 실제 모델·OS/IDE 수동 시험을 스텁 시험으로 대체했다고 쓰지 않는다.

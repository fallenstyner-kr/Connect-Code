# Plan 166~173 잔여 차이 보완

## 요약 시도 계측

`SummaryRequestMetrics.ts`의 `SummaryRequestAttempt`는 request/attempt/compaction ID, 모델의 opaque hash, 알려진 입력/출력/캐시 토큰, transport 상태, TTFT, 소요, host-process 표본을 담는다. 본문·자격증명·경로는 받지 않는다. `summaryMetricDetail()`은 정해진 필드만 구성하고 `ContextMetrics`의 최종 sanitizer를 사용한다.

`callSummarizer()`는 실제 호출의 마지막 누적 usage를 채택하고 실패·취소·timeout의 finally에서도 관측치를 전달한다. 미제공 토큰은 observation에서 undefined이며 DB에서는 NULL이다. 기존 내부 반환의 숫자0 sentinel과 서버보고0을 섞지 않는다. sampler는 finally에서 중지하며 observer 예외는 결과/제어 흐름을 바꾸지 않는다.

`compactMessages()`는 기존 prepare 구현을 감싸 모델 호출 상한 내의 metadata만 모은다. 성공 후보뿐 아니라 실패/거절/취소 경로도 관측되며 `compactionOutcome`을 붙인다. fallback 후보의 `usage`와 `modelCalls`도 실제 시도로 보정한다. `ContextPreflight`가 모든 진입점에서 원장 포트 `recordSummaryAttempt()`로 전달하고, Runtime은 같은 관측으로 run 총비용만 계산한다. 성공 후보의 비용을 다시 행에 기록하지 않아 중복 합산을 방지한다. 수동/단계 경계도 같은 포트를 사용한다.

## 요약 실패 보호

`BlockCompactor`는 semantic 검증 실패 뒤 입력 예산 이내면 rejected 기록만 남기고 원래 뷰를 유지한다. 같은 범위 재시도의 실패 기억도 capsule 강등으로 우회하지 못한다. 실제 `beforeTokens > budget.totalInputCeiling`에서만 기존 필수 검사/효용을 통과한 결정적 fallback을 허용한다. 수동 force는 자체 허용 사유가 아니다. V-10 및 §7.2/7.3은 이 구분으로 정리한다.

## 검색 비교

`SearchContext.rankingExperiment`는 내부 비교용이며 모델 입력/설정에 노출하지 않는다. 미지정/rrf는 기존 점수와 바이트를 유지한다. source-weighted는 사용자1.5·assistant1.0·도구출력0.6을 같은 범위/질의/예산에 적용한다. 실험이 다음 기본 질의에 영향을 주지 않음을 검사한다. 고정20질의는 artifact와 같은 내용의 user/assistant 원천을 함께 넣어 실제 원천 가중을 비교한다. prefix 유무의 결과뿐 아니라 EXPLAIN과 반복 시간도 기록한다. 작은 fixture 수치는 속도 보장으로 쓰지 않는다.

## 검증

`ConversationRuntime`은 호출자가 명시한 `toolChoice:auto`를 유지하고, 명시 required/지정 도구가 복구 요청 후에도 사용되지 않으면 `REQUIRED_TOOL_NOT_USED`·`tool_error`로 종료한다. 요청한 등록 도구의 호출을 관측한 후에는 완료 산문을 허용해 성공한 동작을 다시 실행시키지 않는다. 일반 질문과 프롬프트에서 추론한 도구 요청의 기존 완료 경로는 유지한다. `qa166-required-tool-completion`이 도구 없는 네 조합 및 실제 required/지정 도구 후의 정상 완료 두 조합을 검사한다.

`StoredContentPrivacy.inspectStoredContent()`는 원문을 재작성하지 않고 노출 가능 여부를 판정한다. 증분 UTF-8 디코딩·줄 간 StreamSecretRedactor 상태·PEM/연속 키 본문 검사와 긴 물리 줄의 256KiB 창/512자 겹침을 사용한다. 알려진 마커는 허용하되 마커 옆의 실제 비밀을 허용하지 않는다. 디코딩 실패는 unreviewable, 취소는 전파한다. `ContentBlobStore.privacyVerdict()`는 64KiB씩 읽고 안전한 전체 읽기의 SHA도 확인하며 파일 dev/ino/size/mtime/ctime 변경 시 캐시를 무효화한다(상한256). descriptor는 finally에서 닫는다.

`ContextSearch`는 전체 원본 검사 후 안전하지 않은 저장본의 snippet을 고정 안내로 바꾸고 복원 포인터를 제거한다. 안전한 snippet도 현재 공통 가림을 거친다. 메시지와 blob 모두 처리하므로 헤더가 다른 청크에 있는 YAML 비밀을 일부 본문으로 노출하지 않는다. `ContextRestore`는 안전하지 않은 과거 원본을 RESTRICTED로 안내하며 원본·해시·커서 좌표를 보존한다. `ExecutionLogStore`의 JSONL 두 읽기 통로는 현재 가림으로 summary를 투영하며 tail/search/byRun/readAll에 일관되게 적용한다. 로그 파일은 재작성하지 않는다. `ContextStoreDoctor.privacyPolicy`는 가림 판 미기록 행 수를 보여주며, 안전해서 변경되지 않은 새 행도 포함한다는 점을 명시한다. 실제 전체 데이터 감사와 다르다.

`qa166-legacy-privacy`는 가림/미가림 값·한국어/emoji·긴 줄·경계에 걸린 비밀·검색/복원/로그 네 조회·파일 변경 캐시 무효화·과거 blob 바이트 보존을 검사한다. 256KiB가 넘는 일반 줄도 읽을 수 있어 원본 복원 기능을 불필요하게 제한하지 않는다.

`ByteSource.privacyCheck`는 응답의 입력 예산이 양수임을 확인한 뒤 본문을 꺼내기 직전에 실행한다. 예산0에는 전체 blob 감사 IO를 추가하지 않는다. 검색의 전체 원본 검사에는 `SearchContext.signal`을 전달하고 각 hit 전후의 취소도 확인한다. 감사 도중 취소 결과를 부분 검색 성공으로 바꾸지 않으며 캐시를 새 검색에 오염시키지 않는다.

과거 `sourceLocator`도 비밀값을 담을 수 있다. 검색과 복원은 전체 locator에 공통 가림을 적용한 뒤 표시 길이를 자른다. 원래 locator를 사용하는 파일 해석·해시/좌표·저장된 metadata는 유지한다. 정상 본문에 비밀이 없어도 출처 명령/URL에서 값이 나가는 재현을 먼저 남겼고, 명령 플래그·URL·긴 따옴표 값의 세 변형을 `qa166-legacy-privacy`에 추가했다. 현재 `ToolOutputGate.locatorOf()` 쓰기 경로는 이미 먼저 가림을 적용하므로 변경하지 않았다.

`LogRedaction.NAME_RULES`의 `url-parameter`는 다른 이름 규칙보다 먼저 실행된다. 바깥 `https:` 매치가 URL 전체를 비민감 값으로 소비해 안쪽 query를 건너뛰는 원인을 제거한다. query/fragment의 이름만 bounded 디코딩해 분류하고 값은 인용 여부를 유지해 가린다. JSON/HTML의 인용부호와 query 경계를 보존하며 이미 가린 마커도 멱등적이다. 모호한 숫자 token 카운터의 기존 정책을 유지한다. 현재 판은 `secret-values/4`, 이전 /3의 YAML/따옴표 강화는 그대로다. 기존 저장본은 가림 판 stamp와 실제 현재 읽기 감사로 구분하며 자동 변환하지 않는다. `log-redaction`의 URI/인코딩/JSON/멱등성 회귀와 기존 streaming·ledger·복원 회귀를 함께 실행한다.

- `qa166-summary-attempts`: 실제 원장 행·fallback 비용·미제공NULL·반복usage·stream실패·취소/timeout·observer실패·실제 Runtime 중복합산 방지·예산이내/반복 요약실패 뷰 보호.
- `qa166-ranking-experiment`: 혼합 역할 우선순위와 기본RRF 불변·실험 후 상태 오염 없음.
- 기존 `qa172-blocks-runtime`, `qa173-metrics-stats`, `qa170-chunk-query`, heavy `qa170-measure`도 함께 확인한다.
- 실제 Linux WSL 첫 관련 회귀는31/32였다. Windows 플랫폼 주입 시 native path.resolve가 UNC 표기를 지워 진단이 달라지는 문제를 확인해, 지정 플랫폼으로 절대경로 판정하고 원래 표기를 해석한 뒤 canonical 경로를 검사하도록 수정했다. 재시험 결과는 작업 로그에 남긴다.

진행 근거는 `Debug/plan166-gap-closure-20261026/`에 남긴다. 전체 완료/실제 모델/패키지 인수는 최종 결과로만 판단한다.

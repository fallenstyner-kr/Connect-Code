# Engine Runtime — 컨텍스트 저장소 (Plan 168, UCO P1)

현재 보완 계약은 [Plan 166 이후 보완 구현](12-plan166-completion.md)을 함께 본다. 최근 N 하한, Desktop 실제 lease, 파일 변경/재읽기, 요청 수명 메모리, 선택적 strict echo cache, 대용량 디스크 스트리밍, 현재 계획 교차검증과 VS Code 결과 보기를 다룬다.

색인의 큰 FTS 쓰기·청크 정리는 `ContextStore.writeIndexBatch`가 저장소별 `IndexBatchWriter`로 보낸다. 주 연결은 원장·저널·범위 검사를 유지하고 보조 연결은 worker의 한 작업 동안만 존재한다. DB identity·세대 검사, FULL commit/rollback, ACK 전 연결 닫기, worker의 주기적 PASSIVE checkpoint로 호스트 이벤트 루프를 보호한다. `closeNow`는 대기 요청을 거절하고 worker를 종료한다. 읽기 전용 저장소에서는 이 통로를 사용할 수 없다. 자세한 계약과 시험은 [색인·검색·복원](09-context-index-search.md)에 있다.

압축이 작업 뷰(세션 JSON)를 줄여도 **원본 메시지가 남게** 하는 작업공간별 저장소다. `node:sqlite`(Node 22.16 이상, 이 PC 실측 24.15+) 위에 메시지 원장(영구 ID · SHA-256 · 브랜치), content-addressed blob, 백업 · 진단을 둔다. 모델이 보는 내용은 바뀌지 않는다 — 원본을 다시 쓰는 것은 Plan 170(검색 · 복원)과 Plan 172(블록)다.

- **라이브러리 기본 꺼짐, 1.7.3 설치 기본 켜짐**(`connectCode.contextStore.enabled` — 엔진 `defaultContextStoreSettings()` · `Settings.load` 누락값은 false, 제품 호스트는 `Settings.loadInstallation` 으로 true 를 받는다. 2026-10-29 사용자 결정, 실모델 벤치 전). 꺼져 있으면 아무것도 열거나 쓰지 않고 모델 요청 · 세션 파일 · 화면이 수정 전과 같다. 유일한 예외는 압축 앵커의 `anchorOf` 필드(Plan 166 D-14 예외 표).
- `node:sqlite` 가 없는 런타임(Node 20, 옛 확장 호스트)에서는 기능만 꺼지고 이유가 상태 사건 · `doctor` · `/context-store status` 에 나온다. 대화는 기존 방식으로 계속된다.
- 위치: `<작업공간>/.connect-code/context-store/` — `store.sqlite`(+`-wal`/`-shm`), `blobs/<sha 앞 2자>/<sha256>`, `backups/<YYYYMMDD-HHmmss>/`, 연 프로세스의 `open.<pid>` 표지. `contextStore.directory` 로 다른 로컬 절대 경로를 **명시**하면 여러 작업공간이 함께 쓰는 DB 가 된다(행마다 `project_id`).

**2026-10-29 후속 개선**:

- `doctor` 무결성 검사 등급: 청크 `FTS_INTEGRITY_AUTO_MAX_CHUNKS`(20,000) 이하면 FTS integrity-check 를 저절로, `FTS_CONTENT_CHECK_AUTO_MAX_CHUNKS`(5,000) 이하면 청크 표 대조까지 한다. 그 위는 `--integrity` 때만.
- `/context-store doctor --rebuild-fts`: 두 FTS(unicode61 · trigram, external content)를 `content_chunks` 에서 다시 만든다. 쓰기 잠금을 쥔 채 청크 수에 비례하므로 `FTS_REBUILD_CONFIRM_CHUNKS`(20,000)를 넘으면 `--yes` 를 요구하고 예상을 말한다. 실측(Windows, 부하 중): 2만 24초 · 5만 74초 · 10만 159초.
- 스키마 v7: 해시 없는 부분 읽기 파일 청크(`file_sha256 IS NULL`)를 1줄 키 본문 규칙으로 제자리에서 다시 가린다. 배포 전 개발 판의 v7 은 그 청크를 지우는 정의였다 — 그 판이 적용된 DB 는 청크가 이미 없고 남은 비밀은 없다. 한계: 해시가 있지만 색인 당시 파일이 이미 바뀌어 예전 규칙으로 색인된 청크는 다시 가리지 않는다.
- 열기 표지 `open.<pid>` 에 호스트 식별(`host`)을 싣고 주인 프로세스가 1시간마다 다시 쓴다 — 판정은 [02-context-compaction.md](02-context-compaction.md) 의 F3.
- VS2022 `ConfigFile.ContextStoreEnabled` 의 '키 없음 · 읽기 실패' 기본값은 생성 상수 `ToolSettings.ContextStoreEnabledDefault` 다(package.json 에서 생성). `NodeLocator` · `CliProcess` 가 같은 조건으로 `node:sqlite` 가 되는 Node 를 고른다.
- 수용 시험 `test/heavy/qa-uco-acceptance`(가짜 모델): 30턴 + 강제 압축 2회 → 강제 종료 3회 → 재개(원장 완전 · 무결성 · 미귀속 0), 긴 빌드 로그 → `context_search`, 재개, 약 100턴 블록 압축. 계획의 강제 종료 10회 · 실모델은 아니다.

## 파일

| 파일 | 순수? | 역할 |
| --- | --- | --- |
| `src/engine/contextStore/SqliteDriver.ts` | 아니오 | 주 연결의 능력 검사 · 연결 · PRAGMA · 트랜잭션 · 재시도 · 오류 분류 · 백업. 큰 색인 쓰기의 보조 연결은 `IndexBatchWriter`가 담당 |
| `src/engine/contextStore/ContextStoreSchema.ts` | SQL 만 | 마이그레이션 v1 · v2(Plan 169 `artifacts`)와 적용 |
| `src/engine/contextStore/ContextStore.ts` | 아니오 | 열기 · 분류 · 레지스트리 · 격리 · 세대 · 쿼터 · 정리 · 백업 · 범위 토큰 |
| `src/engine/contextStore/ProjectIdentity.ts` | 예 | 루트 → `project_id` |
| `src/engine/contextStore/CanonicalMessage.ts` | 예 | 정규화 인코딩 · 해시 |
| `src/engine/contextStore/SortableId.ts` | 예 | 시간순 ID |
| `src/engine/contextStore/LedgerRedaction.ts` | 예 | 원장 저장본(민감 경로 · 비밀 값) |
| `src/engine/contextStore/MessageLedger.ts` | 아니오 | 원장 sync · 조회 |
| `src/engine/contextStore/ContentBlobStore.ts` | 아니오 | blob 쓰기 · 검증 · 정리 |
| `src/engine/contextStore/ContextStoreHost.ts` | 아니오 | 호스트 손잡이 · 상태 문구 |
| `src/engine/contextStore/ContextStoreDoctor.ts` | 아니오(읽기만) | 상태 · 진단 보고 |
| `src/engine/contextStore/ArtifactRepository.ts` | 아니오 | (Plan 169) 도구 출력 아티팩트 행 · blob · `tool-gate` 지표 · 브랜치 좌표 채우기 |
| `src/engine/contextStore/types.ts` · `index.ts` | 예 | 공개 타입 · 진입점 |
| `src/engine/permissions/SensitivePath.ts` | 예 | `isSensitiveRelativePath`(쓰기 정책) · `isSensitiveForStorage`(Plan 169 — 저장 판정용 추가 목록 + Windows · macOS 대소문자 무시) |
| `src/engine/runtime/StableStringify.ts` | 예 | `stableStringify` |

## 기본 DB의 Git 경계

`mayHaveGitMetadata`는 상위 경로의 .git 파일/폴더·bare HEAD와 Git 경로 환경변수를 확인한다. 메타데이터가 확실히 없는 일반 폴더는 Git 프로세스를 띄우지 않는다. 읽기 권한 오류는 확인 필요로 처리한다. `trackedByGit`는 후보 폴더에서만 `git ls-files --error-unmatch`를 셸 없이 3초 상한으로 실행한다. 성공(0)은 tracked, 미일치(1)와 C 로케일의 명시적인 비저장소 오류만 untracked다. 시간 초과·신호·실행 실패·그 밖 fatal은 unknown이며 writer와 `openReadOnly` 모두 SQLite를 열기 전에 `open-failed / git-check-failed`를 돌려준다. 원문 stderr는 노출하지 않는다. `trackedByGitCached`는 확정 결과만 1분 보관하여 일시 실패의 다음 요청은 재시도한다. 명시한 공유 저장 경로는 기존 정책대로 이 workspace 기본 위치 검사 대상이 아니다. 기존 대화는 저장소 없이 계속된다.

시험: `test/qa50-git-check-fail-closed.test.ts` — timeout·Git 없음·fatal·throw, writer/read-only, 재시도 및 tracked/untracked 구분.

## `SqliteDriver.ts`

- `probeSqlite(): StoreAvailability` — 메모리 DB 로 FTS5(`fts5(x)`) · trigram(`tokenize='trigram'`) · `isTransaction` 이 boolean · `backup` 함수 존재 · `PRAGMA busy_timeout=100` 되읽기를 본다. 프로세스당 1회 캐시. `available` 이면 `sqliteVersion` · `trigram` · `nodeVersion` · `nodeTier`(`verified` ≥ 24.15 / `supported-unverified`). 실패는 `module-missing/node-too-old` · `fts5-missing/sqlite-without-fts5` · `api-missing/no-is-transaction|no-backup|busy-timeout-not-applied`.
- `setSqliteLoaderForTests(loader?)` — 시험이 로더를 바꾼다(V-02 · V-03).
- `nodeTierOf(version)`, `readPragma(db, name)`.
- `openDatabase(file, { readOnly?, newFile?, deferJournalPragmas? })` — 생성자 옵션 `timeout:100` · `enableForeignKeyConstraints` · `defensive`, 그리고 `busy_timeout=100` · `foreign_keys=ON` · `trusted_schema=OFF`. 파일에 쓰는 PRAGMA(`applyJournalPragmas` — 새 DB 면 `auto_vacuum=INCREMENTAL`, `journal_mode=WAL`, `journal_size_limit=8 MiB`, `synchronous=FULL`)는 `deferJournalPragmas` 로 미룰 수 있다(무결성 · 스키마 판을 쓰기 없이 먼저 보려고).
- `withImmediateTransaction(db, fn, { beginBusyTimeoutMs? })` — `BEGIN IMMEDIATE` … `COMMIT`. 중첩은 `NESTED_TRANSACTION`, `fn` 이 Promise 를 돌려주면 롤백 후 던진다. `beginBusyTimeoutMs` 는 그 BEGIN 의 동기 busy 대기만 줄이고 끝나면 100 으로 되돌린다(원장 쓰기는 `LEDGER_BEGIN_BUSY_TIMEOUT_MS = 20`).
- `withStoreRetry(op, { delaysMs?, sleep? })` — `STORE_BUSY` 만 50 · 100 · 200ms + 지터로 최대 3회 다시 한다. 대기는 트랜잭션 밖 await. 대기 타이머는 `unref` 하지 **않는다** — 다른 핸들이 없는 CLI · VS2022 엔진에서 unref 된 타이머만 남으면 Node 가 대기 중에 exit 0 으로 끝나 run 종료 sync 뒤의 세션 저장이 사라졌다(Plan 168 리뷰 Critical).
- `classifySqliteError(error)` — `errcode & 0xff` 로만: 5/6 `STORE_BUSY`, 13 `DISK_FULL`, 11/26 `CORRUPT`, 14 `OPEN_FAILED(cannot-open)`, 3/8/23 `OPEN_FAILED(permission-denied)`, 19 `CONSTRAINT`, 그 밖 `UNKNOWN`. 파일계 `ENOSPC` · `EDQUOT` · `EACCES` · `EPERM` · `EBUSY` 도 분류. `message` · `errstr` 는 보지 않는다.
- `backupDatabase(db, target)` — `node:sqlite` 온라인 백업.

**왜 BEGIN 의 대기를 줄였나(실측).** SQLite 의 busy 처리기는 1 · 2 · 5 · 10 · 15 · 20 · 25ms… 를 자는데 Windows `Sleep` 의 해상도(15.6ms) 때문에 `busy_timeout=100` 이 실제로는 최대 185ms 동안 이벤트 루프를 막았다(두 프로세스 각 1,000회 sync). 원장 쓰기의 BEGIN 을 20ms 로 하자 최대 84ms 였다. 긴 대기는 `withStoreRetry` 가 await 로 맡는다.

## `ContextStore.ts`

- `ContextStore.open(options): ContextStoreOpenResult` — 동기. 순서:
  1. `probeSqlite()` → 작업공간 분류 `classifyWorkspace(root, workspaceExplicit)`(`workspaceExplicit === false` → `no-workspace-folder`, 홈 → `home-root`, 드라이브 · 파일시스템 루트 → `filesystem-root`).
  2. 저장 경로 결정(명시 `directory` 는 절대 경로만 — 상대 경로는 프로세스 cwd 에 붙으므로 아무것도 만들지 않고 `open-failed/directory-not-absolute`) → `classifyStorePath`(UNC · `\\wsl$` · `\\wsl.localhost` → `network-fs`, 드라이브 문자가 `realpath.native` 로 UNC 로 풀리면 `mapped-network-drive`, Linux `statfs` 의 NFS/SMB/CIFS 매직 → `posix-network-fs`, OneDrive 아래면 경고).
  3. 기본 위치면 **만들기 전에** 가장 가까운 기존 조상의 `realpath` 가 작업공간 안인지 본다(링크를 따라 바깥에 폴더를 만들지 않게). `createIfMissing:false`(진단)인데 DB 가 없으면 아무것도 만들지 않고 `open-failed/not-created-yet`. 폴더 생성(POSIX 0700) → 만든 뒤 한 번 더 `realpath` 확인(`link-escape`). 저장소가 여는 항목 — `blobs` · `backups` · `store.sqlite` · `-wal` · `-shm` · `-journal` — 은 하나하나 링크가 아니고 실제 위치가 저장소 안이어야 한다(`assertNotLinkedOut`, lstat + realpath).
  4. 레지스트리(같은 경로는 프로세스에 연결 하나) — 있으면 그 연결로 범위만 만든다.
  5. 기존 DB 면: 기본 위치에서 그 DB 가 작업공간의 git 에 추적되면(`git ls-files --error-unmatch`, 셸 없음 · 3초 상한, git 이 없으면 판단 안 함) 열지 않는다(`tracked-by-git`). `deferJournalPragmas` 로 열어 **판 확인을 먼저**(`schema-newer` 면 무결성 검사 없이 닫는다 — 이 SQLite 가 모르는 형식을 손상으로 오판해 옮기지 않게) → 이 앱이 만든 표식(`store_meta.store_id`)이 없고 표가 있으면 `foreign-database`(열지도 옮기지도 않는다) → `quick_check`(256 MiB 초과는 생략) → 손상 계열(26 · 11 · 결과 ≠ ok)이면 `quarantine()`: 살아 있는 다른 writer(`open.<pid>` 를 `process.kill(pid,0)` — `EPERM` · 판별 실패는 살아 있음)가 없을 때만 DB · WAL · SHM 을 `store.sqlite.corrupt-<시각>` 으로 **옮기고**(삭제 없음 — 하나라도 못 옮기면 옮긴 것을 되돌리고 `corrupt-quarantine-failed`) 새 세대(`max(이전+1, 보관 파일 수+1)`)로 연다. 프로세스당 같은 경로 1회.
  6. 스키마 판 확인 → 파일 PRAGMA → 마이그레이션(첫 판과 **같은 트랜잭션**에 `store_meta` 의 store_id · created_at · generation — 표식 없는 DB 가 남지 않게) → 열 때 `wal_checkpoint(TRUNCATE)`(실패 무시) → `open.<pid>` 표지(이미 있는 항목은 링크든 파일이든 그 항목을 지우고 `wx` 로 새로 — 링크를 따라 바깥 파일에 쓰지 않는다).
  7. `scopeFor(root)` — 프로젝트 행을 보장하고, 기본 위치 DB 의 첫 프로젝트(`store_meta.project_id`)와 다르면 이동(`movedFromOtherRoot`) — 옛 행은 그대로 두고 보이지 않는다.
  열기 중의 짧은 쓰기는 busy 면 3회까지 다시 한다(`retryWhenBusySync` — 두 프로세스가 동시에 처음 열 때).
- `ProjectScope` — 모듈 밖에서 만들 수 없는 범위 토큰(`projectId` · `displayName` · `movedFromOtherRoot`). 모든 조회가 이것을 받고 SQL 이 `project_id` 를 바인딩한다.
- `ledgerFor(scope): MessageLedger` — 범위마다 원장 하나(세션별 sync 직렬화가 그 안에 있다).
- `artifactsFor(scope): ArtifactRepository`(Plan 169) — 범위마다 하나. 손잡이는 `ContextStoreHandle.artifacts()`.
- `availability()` · `noteFailure(error)` — 디스크 가득 · 운영 중 손상은 이 프로세스 수명 동안 끈다(격리는 다음 열기에서).
- `noteWrites(n)` — 200회마다 `wal_checkpoint(PASSIVE)`, 결과(`busy/log/checkpointed`)를 `lastCheckpoint` 에.
- `usedBytes()` · `reserve(bytes)` · `settleReservation(reserved, written)` — DB + WAL + SHM + blob 바이트로 `maxTotalMiB` 를 지킨다. 넘으면 새 원본 저장만 멈춘다.
- `scheduleMaintenance()` · `runMaintenance()` — run 종료 2초 뒤(타이머는 프로세스를 붙잡지 않는다) 고아 정리(첫 회 dry-run, `store_meta.gc_planned_at` · `gc_unreferenced_plan`) · `incremental_vacuum`(128 KiB 분) · PASSIVE checkpoint. "참조 없는 blob" 은 원장 메시지 **와 아티팩트(v2)** 가 모두 참조하지 않는 것이다(`artifactRefClause` — `artifacts` 표가 없는 옛 판 DB 에서는 원장만).
- `backup()` — `backups` 가 링크면 거절 → `backups/backup.lock` 으로 직렬화 → 남은 `.tmp-…`(죽은 백업)를 지움 → `.tmp-…` 에 온라인 DB 복사 → **복사본**이 참조하는 blob 목록(원장 메시지 + 아티팩트)을 정리에서 보호(`pins`) → 원본 해시 검증 뒤 하드링크(실패 시 복사), 누락 · 손상은 manifest 에 → `manifest.json`(DB sha256 — 1 MiB 조각으로 읽어 잰다 · blob 목록 · 세대 · 프로젝트 · "백업에 없는 것") → rename 으로 공개. 반환 경로는 상대 표기.
- `quarantineByRequest()` — `/context-store doctor --quarantine`. 연결을 닫고 같은 옮기기 절차.
- `statusSnapshot()` · `sizes()` · `relativeLocation()` — 화면용(경로는 `.connect-code/context-store` 또는 `<custom>`).
- `closeAllContextStores()` — VSIX `deactivate` 가 부른다. 프로세스 `exit` 에도 닫는다.

## `MessageLedger.ts` — 원장 sync(§8.3)

입력은 `session.messages` 가 아니라 **그 시점에 모델로 보낼 run 지역 배열(view)** 이다. sync 는 view 원소에 `id` · `hash` 를 제자리에서 채워, 뒤따르는 복사(압축 후보 · run 종료 교체)가 물려받게 한다.

- 제외(`isLedgerExcluded`): 압축 요약 system(capsule · 옛 요약), 압축 앵커, 훅 문맥, 적용 스킬. 그리고 지원하지 않는 역할(`function` 등 — 스키마 CHECK 밖) · 문자열이 아닌 content 는 후보가 되지 않는다(넣으면 sync 전체가 CHECK 위반으로 실패했다).
- 런타임 표시(`interrupted`)만 바뀐 같은 답은 편집이 아니다 — 원장은 처음 원문을 유지하고 분기하지 않는다.
- blob 을 쓰는 sync 는 ① put 부터 ② 행 등록까지 `ContentBlobStore.exclusive` 안에서 돈다 — 같은 프로세스의 정리(GC)가 그 사이에 끼어들어 다시 쓰인 blob 을 지우지 않게.
- 출처(`originOf`): user 는 실제 사람 턴만 `client`, 계획 · goal 회차 프롬프트는 `plan`, 합성 턴 · 앵커 대체 문장(`ANCHOR_FALLBACK_TEXT`)은 `synthetic`, assistant 는 `client`, tool 은 `tool`, system 은 `runtime`.
- `runtime` 행은 같은 세션에 같은 내용(해시)이 있으면 그 행을 재사용하고 분기 판정에서 뺀다.
- 규칙 표: id 없음 → 부여 · 같은 id 같은 해시 → 무시 · 같은 id 다른 해시 + `derivedFrom` → 무시(원문 유지) · 같은 id 다른 해시 → `edit` 분기(새 id) · 이 프로젝트에 없는 id → 같은 id `adopted` · 다른 세션(또는 이 세션의 버려진 브랜치)에 있는 id → 새 id `adopted`.
- 분기: head 계보(조상은 분기점까지)의 non-runtime 행과 view 를 비교 — view 앞부분이 계보 순서대로인 기존 원소들(공통 접두부)이고 그 뒤가 전부 새 원소이며 계보의 live 꼬리가 view 에 다 있으면 같은 브랜치에 붙인다. 아니면(되돌아간 꼬리 · 끼워 넣기 · 순서 바뀜 · 편집) 접두부 끝(`fork_after_seq`)에서 `b<n+1>` 을 만든다. 사유는 편집이면 `edit`, 호스트가 `branchHint` 를 주면 `undo`/`rewind`, 아니면 `divergence`. 앞쪽에서 빠진 live 행은 분기가 아니라 `compacted-out`(압축 커밋 sync 를 놓친 경우의 따라잡기), view 에 돌아온 `compacted-out` 행은 `live`.
- 쓰기: ① 인라인 상한(`inlineMessageMaxKiB`)을 넘는 저장본을 트랜잭션 밖에서 blob 으로 → ② 128 KiB 배치마다 `INSERT … ON CONFLICT DO NOTHING`(첫 배치 첫머리에 프로젝트 · 세션 · 뿌리/새 브랜치 행 보장, 배치 사이 `setImmediate`) → ③ **마지막 배치의 트랜잭션에서** head 전환 · `view_state` · 진척 열(`ledger_synced_through` · `view_digest`) · 버전 CAS(`UPDATE … WHERE version = ?`, 바뀐 것이 없으면 버전 그대로). 작은 sync 는 트랜잭션 하나다. CAS 충돌은 다시 읽고 1회 재시도, 그래도 충돌이면 `version-conflict` 로 건너뛴다.
- 빠른 길: view 의 (id, 해시) 목록 지문이 마지막 완료 sync 의 `view_digest` 와 같으면 아무것도 읽지 · 쓰지 않는다.
- `SyncResult { complete, version, appended, adopted, branchedTo?, skipped?, lag }` — 건너뛰기(`store-unavailable` · `store-busy` · `quota-exceeded` · `disk-full` · `version-conflict`)는 그 호출의 결과일 뿐 다음 sync 를 막지 않는다. `CONSTRAINT` 는 버그라 던진다.
- `recordRunLag({sessionId, lag})` — run 종료의 진척 감시. `lag > 0` 이고 직전보다 줄지 않으면 `ledger_lag_runs + 1`, 아니면 0. 버전을 올리지 않는다.
- `recordLedgerGap({sessionId, missing, reason})` — 압축 강등의 `metrics` 행(`operation='ledger-gap'`, `detail_json = {missing, reason}`).
- 조회: `get(scope, id, { pointerGeneration? })`(저장본 해시 검증, blob 이면 blob 해시도 · 이전 세대 포인터는 `STORE_GENERATION_CHANGED` + 보관 파일 상대 경로) · `range` · `lineage` · `stats` · `laggingSessions`. 반환은 저장본(redacted)뿐이고 `restoreCapable` · `unavailableReason`(`redacted` · `sensitive-placeholder` · `image-bytes-not-kept`)을 단다.
- `index_state` 초기값: `restricted` 행은 `restricted`, user · assistant 는 `pending`, tool · system 은 `skipped`.
- (Plan 169) ② 배치 트랜잭션마다 `fillArtifactBranchCoordinates(db, projectId, sessionId, head)` — 같은 세션의 `branch_id IS NULL` 아티팩트를 같은 tool id 의 tool 메시지 행 `(branch_id, seq)`(head 브랜치 우선, 없으면 가장 뒤)로 채운다. 멱등이고, sync 가 건너뛰어지면 NULL 로 남는다(오류 아님).
- `UNAVAILABLE_LEDGER` — 켜졌으나 열 수 없는 저장소의 포트(언제나 `store-unavailable`). 압축 강등의 사유가 "배선 누락" 이 아니라 그것으로 남는다.

## 저장본 — `LedgerRedaction.ts` · `CanonicalMessage.ts`

- 정규형 `{v:1, role, content, toolCallId?, toolCalls?[{id,name,arguments}], images?[{path,mime,bytes}], interrupted?}` 을 키 사전순 · 공백 없이 인코딩. tool 인자는 `stableStringify(input)` — `rawArguments` 의 유무 · 키 순서가 해시를 바꾸지 않는다. `ChatMessage.hash` = 원본(redaction 전) 해시.
- tool 메시지: 같은 `toolCallId` 의 호출 입력을 실행기와 같은 `normalizeToolCall` 로 맞춘 뒤(`file_path` · `filePath` · `cmd` · `Command` 별칭 · 대소문자 — `normalizedCalls`. 같은 인자를 두 철자로 **다른 값**으로 보낸 호출은 `normalizeToolCall` 이 던지므로 잡고, 별칭 표의 철자마다 값 하나씩 입력 변형을 만들어 모두 판정한다 — 재검토 N1) 대상 경로를 얻는다(`read_file` · `read_media_file` · `file_info` · `list_dir` 의 `path`/`paths`, `bash`/`shell` 의 명령 토큰). 대상이 하나라도 민감(win32 · macOS 는 대소문자 무시)하면 content 를 `{"placeholder":"sensitive tool output not stored","reason":"sensitive path","originalSha256":…}` 로 저장하고 `restricted`. `grep` 은 구조화 결과의 `matches[].path`, `bash` 는 출력 줄 머리의 `<경로>:` 로 파일당 `[sensitive file match omitted: <상대경로>]` 한 줄(다른 파일의 일치는 남는다, `restricted` 아님). JSON 으로 읽히지 않는 grep 결과가 민감 경로를 하나라도 말하면 전체를 placeholder 로. 게이트 envelope(Plan 169)의 grep 결과는 `gate`(증거 · 발췌의 `path:line:text` 줄)에도 같은 줄 규칙을 건다. 판정은 `isSensitiveTarget` = `isSensitiveForStorage`(저장 판정용 추가 목록 `.npmrc` · `.netrc` · `*.kdbx` … 포함 — Plan 169 §6.1).
- 짝 호출이 view 에 없는 tool 결과(고아)는 대상을 판정할 수 없다 — 비밀 값만 가려 남기고 `restricted` + `orphan-tool-result/1`, 조회는 `unavailableReason:"read-only-archive"`(복원 불가).
- assistant 의 tool 호출 가운데 쓰기 대상(`PermissionPolicy.writeTargetsOf` — `path` · `from` · `to` · `paths` · patch 머리)이 민감하면 그 호출의 arguments 를 `{"placeholder":"sensitive tool arguments not stored","reason":"sensitive path","originalSha256":…}`(원래 인자 문자열의 해시)로 저장하고 행은 `restricted`.
- 모든 content 와 tool 인자는 `redactSecretValues`(URL 자격증명 · 이름 규칙 · 형태 규칙, **절대 경로 축약 없음**). 실제로 바꾼 경우만 `redacted=1` · `redaction_rules`(`sensitive-path/1` · `sensitive-file-match/1` · `secret-values/1`).
- 모델에게 가는 결과는 바꾸지 않는다(Plan 166 Q-2).

## 런타임 배선

- `createRuntimeEnvironment` — `contextStoreHandleFor(options)`: `contextStore.enabled` 이고 `contextStoreHost.disabledByCliFlag` 가 아니면 `ContextStoreHandle` 을 만들어 `ConversationRuntime` 에 넘기고 반환값(`contextStore`)에도 싣는다. 분리 사본(`isolatedWriteFreshness`)에는 넘기지 않는다.
- `ConversationRuntime.runWithinDeadline` — "runtime started" 직후 손잡이에서 원장 포트를 얻고(열 수 없으면 `UNAVAILABLE_LEDGER`) 상태 문구(`takeNotices`)를 `status`(`updateKey: "context-store"`)로 낸 뒤 `run-start` sync. 압축 진입점 다섯(run 시작 · 송신 게이트 강제 압축 · 반복 중 · 무응답 · 넘침)에 `ledgerCompactionOptions`(`ledger` · `ledgerRequired` · `onLedgerStatus` · `runId`). run 종료에는 세션 교체 직전 `run-end` sync → `recordRunLag`(두 run 이상 줄지 않으면 "context store ledger is behind by N messages …") → `scheduleMaintenance()`. 건너뛰기는 사유마다 run 당 한 번 알린다(열 수 없는 저장소는 가용성 문구가 이미 말했으므로 생략).
- `ConversationRuntime.contextLedger()` — `PlanOrchestrator` 의 단계 경계 압축이 같은 포트를 쓴다.
- `runContextPreflight` — 원장이 걸려 있으면 압축이 **실제로 진행될 때만** `pre-compaction` sync(`CompactionRequest.beforeProceed` — 압축기가 진행을 정한 자리에서 부르고, 채운 id · hash 를 작업 사본으로 옮긴다. 절단 사본은 `derivedFrom`). 압축이 필요 없는 반복에서는 sync 하지 않는다(예전에는 반복마다 했다 — Plan 168 리뷰). 압축이 커밋되면 완전했을 때 `compaction-commit` sync(`removedByCompaction` = 입력 id − 후보 id), 완전하지 않았으면 강등: 요약 `ledgerComplete:false` · `onLedgerStatus("original messages not kept …")` 1회 · `recordLedgerGap`. 커밋되지 않은 압축은 잃은 것이 없으므로 기록하지 않는다. 기본은 gap 이다 — 훅이 던지거나 불리지 않은 채 커밋되면 강등으로 기록한다(재검토 R2). 압축기의 `carryLedgerIdentity` 는 원본 id 가 작업 사본과 **다르면** 덮어쓴다(sync 가 편집 · 중복 id 로 id 를 바꾼 경우 — 재검토 N2).
- `FileSessionStore.compact`(`/compact`) — `SessionCompactDeps.ledger` · `ledgerRequired` · `onLedgerStatus`. 슬래시 `/compact` 가 손잡이에서 원장을 넘기고 강등 문구를 결과에 덧붙인다.
- 압축 앵커(`AutoCompact.buildUserAnchors` · `buildUserAnchor`)는 `anchorOf`(원래 메시지의 원장 id, 없으면 `"unknown"`)를 언제나 달고, 원장 id 가 있을 때만 `derivedFrom:"anchor"`. 절단 사본(`truncateOversizedToolMessages`)은 id 를 유지하고 id 가 있을 때만 `derivedFrom:"compaction-truncation"`.

## 호스트

| 호스트 | 판정 | 문구 |
| --- | --- | --- |
| CLI · VS2022 | `--cwd`(없으면 cwd), 홈 · 파일시스템 루트면 `no-workspace`. `--context-store-disabled` 면 손잡이 없음(작업자 · VS2022 솔루션 없음). `doctor` 는 저장소가 없으면 만들지 않는다(`not-created-yet`) | Node 하한(22.16, 실측 24.15+) |
| VSIX | `workspaceFolders` 가 비면 `workspaceExplicit:false` → `no-workspace`(cwd 폴백을 저장소에 쓰지 않음). `deactivate` 가 연결을 닫는다 | "이 VS Code 확장 호스트(Node x)에서는 사용할 수 없습니다" |
| 데스크톱 | 에이전트 utilityProcess 에서만 연다(`workspaceExplicit:true`). main 은 열지 않는다. 상태는 `code.contextStoreStatus` → 진단 창 | "이 앱의 런타임(Node x)…" |

슬래시 `/context-store`: `status`(기본) · `doctor [--integrity]` · `backup` · `doctor --quarantine`. 꺼져 있으면 열지 않고 "꺼짐(이유)" 와 이 Node 의 능력만 말한다. 데스크톱은 `status` · `doctor` 만 실행하고 쓰기 형태는 거절한다(모델에게 넘기지 않음).

## 로그 계약

새 파일 모두 실행 로그에 쓰지 않는다(계측 없음). 실행 로그에 남는 것은 `ConversationRuntime` 의 한 줄뿐이다 — 원장 sync 를 건너뛰면 사유마다 run 당 1회 `trace-step` `context-store`/`ledger-sync`(provider 범주 → `detail` 레벨에서 영속, status 는 버전 충돌이면 `warn` — lease 우회 탐지 — 그 밖은 `skipped`, detail 은 `reason=… skipped=… lag=N` 뿐). 상태는 `status` 사건(`context-store`) · `/context-store` · `doctor` · 데스크톱 진단으로만 나가며 사유 · 세부 코드(열거형) · 숫자 · 상대 위치만 싣는다(원문 오류 · 절대 경로 · 메시지 본문 없음). 압축 강등은 저장소 `metrics` 의 `ledger-gap` 행(누락 수 · 사유 코드)으로 남는다. 저장소 실패는 run 을 멈추지 않는다.

## 측정(이 PC, 2026-10-23 — `test/heavy/qa168-measure.test.ts` · `qa168-concurrency.test.ts`, `npm run test:heavy`)

| 항목 | 값 |
| --- | --- |
| append 1,000회(sync 1회에 1개, view 가 1,000개까지 자람, `synchronous=FULL`) | 평균 8.8~13.2 ms, p95 14~18 ms(qa168 파일들과 함께) · 혼자 평균 10.0 ms · 루트 전체 시험 중 평균 11.45~15.39 ms, p95 17.07~23.93 ms(처음 100회 6.32~9.24 · 마지막 100회 15.55~21.95) |
| 128 KiB 트랜잭션 하나 | 중앙값 4~6.9 ms, 최대 6~12.2 ms |
| 열 때 `quick_check` | 2.4 MiB 7~11 ms · 16 MiB 17~33 ms · 64.6 MiB 51~91 ms · 루트 전체 시험 중에는 22.8~39.8 · 39.1~54.9 · 114.2~170.1 ms |
| WAL(쓰기 10,000회 뒤) | 2.8 MiB(2,933,472 B, `journal_size_limit` 8 MiB 안) |
| 100 MiB blob 스트리밍 put | 힙 증가 0.5~0.8 MiB |
| 두 프로세스 각 1,000회 sync | 손실 0 · 분기 0(단언) · 건너뛰기 0(기록), BEGIN 동기 대기 최대 79~86 ms, sync 사이에 양보할 때 루프의 가장 긴 틈 92 ms(그 안의 SQLite 89~90 ms) |
| 메시지 1건 INSERT 트랜잭션(계획의 목표 단위) | FULL 평균 2.144 ms · p95 2.427 ms(목표 ≤ 2 ms 를 조금 넘음) · NORMAL 평균 0.024 ms — FULL 유지(Plan 168 §22.3-B) |
| 새 세션마다 view 2개 sync(원장 고정 비용) | 평균 3.045 ms = 1.52 ms/메시지 |

append 값은 view 전체(최대 1,000개)를 해시하고 계보를 읽는 sync 한 번의 시간이라 계획의 목표 단위와 다르다 — 목표 단위는 "메시지 1건 INSERT 트랜잭션" 행이다. 무거운 측정 · 부하 시험은 기본 `npm test` 에 들어가지 않고 `npm run test:heavy`(직렬, `verify:all` 포함)가 돈다.

## Plan 170 이 더한 것

- 스키마 v3(`content_chunks` · FTS 두 벌 · 트리거 · `artifact_line_index` · `recall_deliveries` · `artifacts.read_line_*`). `CONTEXT_STORE_SCHEMA_VERSION = 3`.
- `ContextStore.indexerFor(scope, config)` · `existingIndexer(projectId)` · `indexersForDrain()`, 모듈 함수 `drainAllContextIndexers(ms)`.
- `ContextStoreHandle.indexer()` — `ledger()` · `artifacts()` 도 색인기를 함께 둔다(원장 sync 직후의 메시지 색인 알림을 받게). 장수 호스트(VSIX · 데스크톱)만 백그라운드 처리.
- `MessageLedger`: ② 배치 트랜잭션에서 `updateChunkBranchCoordinates`, append 가 있었던 완전 sync 뒤 `afterLedgerSync`.
- `ContextStoreDoctor`: `index`(청크 · pending · restricted · skipped) · `ftsIntegrity`.
- 상세: [09-context-index-search.md](09-context-index-search.md).

## Plan 171 이 더한 것 (그리고 170 리뷰 수정)

- 스키마 v4: `session_events`(색인 셋 — 세션 · 브랜치 · seq / 색인 상태 / 실행), `branches.fork_after_event_seq`, `checkpoints`, `snapshot_consumptions`, `client_runs`. 같은 판에 170 리뷰 수정의 `content_chunks.redacted` · `chunk_publications`(게시 세대 포인터 — v3 DB 는 마이그레이션이 채운다). `CONTEXT_STORE_SCHEMA_VERSION = 4`.
- `ContextStore.journalFor(scope)`(저장소 · 범위당 저널 하나, 기록 직후 색인 알림 `afterEventsRecorded`) · `journalsForFlush()`, 모듈 함수 `flushAllContextJournals(ms)`. 닫을 때 저널 타이머를 멈춘다.
- `ContextStoreHandle`: `journalEnabled` · `settings` · `clientInstanceId` 게터, `journal()`(저널이 꺼져 있으면 열지 않는다) · `resolvedClientInstanceId()`(호스트 값 검증 → 없으면 `cli:<store_id>`).
- 상세: [10-session-journal-resume.md](10-session-journal-resume.md).

## Plan 172 가 더한 것 (그리고 171 리뷰 · 170 재검토 수정)

- 스키마 v5: `compression_blocks`(블록 행 — 상태 `pending · active · superseded · rejected · orphaned`, `view_durability`, 범위 seq, 원천 · 요약 digest, `facts_json` · `quality_json`, writer ID, 세션 파일 키, 색인 상태)와 `compression_children`(다형 자식 `message` · `block`, `position` 순서). 색인 넷(`ix_blocks_range` · `ix_blocks_reconcile` · `ix_blocks_index` · `ix_children_child`).
- `ContextStore.compressionFor(scope)` · 손잡이 `compression()` — `CompressionLedger`(단계 A `stageFold` · 단계 C `finalizeFold` · `reconcile` · `bindDurable` · `integrity`). 블록 원장은 원장 메시지를 가리킬 뿐 지우지 않는다. 이벤트는 저널의 `flush()` → `BEGIN IMMEDIATE` → `appendInTransaction` 순서(171 계약).
- doctor: `context-store.blocks: active N (memory M), pending · superseded · rejected · orphaned`, `context-store.blockIntegrity:`(없는 자식 · 활성 겹침 · 순환 · (G-11) 블록 미귀속 원본 — 블록을 쓴 세션에서 작업 뷰 밖으로 나갔으나 어느 활성 블록에도 닿지 않는 원본 수), 블록 모드가 강등되면 `context-store.blocks-disabled: <사유>`, (170 재검토 L-c) 남은 청크가 있으면 `context-store.chunkLeftovers:`.
- (171 리뷰) 저널: 계보 상한은 최신을 남기고(읽지 않은 수 `truncatedEvents` → 스냅샷 note), 체크포인트 · 차가운 상태는 직전 온전한 체크포인트에서 이어 줄인다(축약은 쓰기 잠금 밖), 손상된 최신 체크포인트는 그 이전으로, 손실 · 저하는 세션별, 버퍼는 id 로 비운다, 보존 상한(브랜치당 체크포인트 50 · 프로젝트당 `client_runs` 200).
- 상세: [02-context-compaction.md](02-context-compaction.md) 의 `BlockCompactor` 절, [09-context-index-search.md](09-context-index-search.md), [10-session-journal-resume.md](10-session-journal-resume.md).

## Plan 173 이 더한 것 (2026-10-24)

- `ContextStore.openReadOnly({workspaceRoot, workspaceExplicit?, directory?})` — 외부 MCP 사이드카 전용 읽기 연결이다(§5.5).
  - 생성 · 마이그레이션 · `quick_check` · 격리 · checkpoint · `open.<pid>` 표지를 하지 않는다.
  - 없는 DB 는 `not-created-yet`, 구판은 새 detailCode `schema-older`, 신판은 `schema-newer` 로 답한다. 남의 DB · git 추적 · 링크 탈출은 일반 열기와 같은 판정이다. git 추적 판정은 요청마다 연다는 점 때문에 1분 캐시한다.
  - 레지스트리 밖(`readonly:<uuid>`)이라 엔진의 저장소와 섞이지 않는다.
  - 읽기 전용 저장소는 다음을 하지 않는다: 색인기 생성(던진다), `noteWrites` · 정리 예약, 닫을 때 checkpoint · 표지 정리. 복원의 줄 색인 캐시도 쓰지 않는다(`ContextRestore`). 검색의 색인 수는 `indexCountsOf` 로 센다.
- 스키마 v6(Plan 170 §16.7.2) — `decoded-utf8` 파일 원천 아티팩트를 `pending` 으로 되돌리고 그 게시를 지운다. 키 본문 규칙(`secret-values/2`)으로 다시 색인하기 위해서다.
- `runMaintenance` 가 연 범위(`openedScopes`)마다 보존 정리(`runRetention` — 첫 계산은 계획만)를 돌리고, 지표를 90일로 정리한다. 열기 옵션 `retentionDays`(호스트 설정 `contextStore.retentionDays`) · `otherWriterAlive()`(다른 프로세스의 `open.<pid>` 표지 생존).
- doctor 줄 넷이 더해졌다: `context-store.journalConsumptions`, `metricFailures`, `blobReclaim`, `retention`. 색인 줄에는 `queued` 가 붙는다.
- 상세(사이드카 · 지표 · purge · 벤치 · 런북): [11-context-store-operations.md](11-context-store-operations.md).

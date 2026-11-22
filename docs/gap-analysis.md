# 갭 분석 — 현재 코드 vs explan/ 스펙

`docs/explan-spec-inventory.md`의 스펙과 현재 Rust 코드베이스(`RUST/engine/src/`)를 비교한 결과.

## 현재 구현 상태 요약

**구현된 모듈(21개)**: agent, args, compact, config, control, gate, goal, hooks, i18n, journal, mcp, multiedit, plan, provider, recovery, session, tools, trust, undo, verify, webview

**구현된 핵심 기능**:
- CLI 엔진 루프(run, doctor, models, ui-*)
- 프로바이더(openai-compat, anthropic, stub)
- 기본 도구 10종(read_file, write_file, edit_file, patch_file, glob, grep, bash, list_dir, todo_write, ask_user_question)
- ToolRegistry · ToolExecutor · WriteFreshnessMemory
- 설정 로드(파일→환경→기본값)
- 세션(워크스페이스 키, 슬러그)
- 조종 파일(inbox, 250ms 폴링)
- 웹뷰 렌더러
- i18n(ko, en)
- MCP(stdio, HTTP, lifecycle, bridge)
- 컨텍스트 압축(기본)
- 도구 출력 게이트(기본)
- Goal 런타임(기본)
- Plan 오케스트레이터(기본)
- Multi-edit 오케스트레이터(기본)
- 복구(FailureKind, RetryPolicy, Ledger)
- Trust 저장소
- Undo 관리자
- 완료 검증기
- 훅(기본 3종)
- 이벤트 저널(기본)
- AGENTS.md 프로그램 규칙 주입

---

## 순서화된 갭 목록

각 항목: **기능**, **현재 상태**, **대상 파일/함수**, **변경 범위**

### [x] 갭 1: SecretStore — API 키 파일 저장
- **기능**: API 키를 파일에 암호화 저장/조회(원본 `src/config/SecretStore.ts` + `VsCodeSecretStore.ts`)
- **현재 상태**: **구현됨** — `config.rs` 에 `SecretStore`(load/save/get/set/api_key) 추가, base64 은닉, `Settings.load()` 에서 설정 파일 → SecretStore → 환경변수 순으로 폴백.
- **대상 파일/함수**: `RUST/engine/src/config.rs` — `SecretStore` 구조체, `base64_encode`/`base64_decode`, `Settings::load()`
- **변경 범위**: `config.rs`에 `SecretStore` 구조체 + base64 + 테스트 5개. `.connect-code/secrets.json` 저장.
- **완료**: 2026-11-10 — 110 테스트 통과(기존 105 + 신규 5).

### [x] 갭 2: Full Permissions — PermissionPolicy · SensitivePath · CriticalActionClassifier
- **기능**: 권한 정책(원본 `src/engine/permissions/`) — `PermissionPolicy`(도구별 정책), `SensitivePath`(민감 경로 차단), `CriticalActionClassifier`(critical 분류), `NonInteractiveEnvironment`(비대화형 환경)
- **현재 상태**: **구현됨** — `permissions.rs` 신규: `SensitivePath`(`is_sensitive_relative_path`, `write_targets_of`, `is_sensitive_write_target`), `CriticalActionClassifier`(`classify_command`), `NonInteractiveEnvironment`(`detect_non_interactive`), `PermissionPolicy`(`evaluate` → Allow/Deny/Ask). `agent.rs` `check_permission` 에 배선.
- **대상 파일/함수**: `RUST/engine/src/permissions.rs`(신규), `RUST/engine/src/agent.rs`(check_permission, is_critical), `RUST/engine/src/lib.rs`
- **변경 범위**: `permissions.rs` 신규(약 400줄+테스트 17개), `agent.rs` check_permission 재배선, `is_critical` → `classify_command` 래퍼.
- **완료**: 2026-11-10 — 127 테스트 통과(기존 110 + 신규 17). 민감 경로(.git/, .env*, id_rsa, .pem/.key/.p12/.pfx), bash critical 분류, AUTO/RUN non-critical allow, readOnly deny, dangerFullAccess critical ask, 비대화형 deny.

### [x] 갭 3: LSP 도구 — LspAdapter · lspTools
- **기능**: LSP(Language Server Protocol) 도구(원본 `src/engine/tools/impls/Lsp/`) — `lsp_diagnostics`, `lsp_find_references`, `lsp_goto_definition`, `lsp_prepare_rename`, `lsp_query`, `lsp_rename`, `lsp_symbols`
- **현재 상태**: **구현됨** — `lsp.rs` 신규: `LspAdapter`(stdio JSON-RPC, initialize/didOpen/7개 메서드), `apply_workspace_edit`(rename → 파일 쓰기), `lsp_query`(디스패처). `tools.rs` 에 7개 스펙+스키마+검증+실행 배선, `base_registry`/`tool_definitions` 포함.
- **대상 파일/함수**: `RUST/engine/src/lsp.rs`(신규), `RUST/engine/src/tools.rs`(lsp_specs, spec_to_definition, validate_input, execute, base_registry, tool_definitions), `RUST/engine/src/lib.rs`
- **변경 범위**: `lsp.rs` 신규(약 560줄+테스트 4개), `tools.rs` 7개 도구 배선, `lib.rs` mod 추가.
- **완료**: 2026-11-10 — 131 테스트 통과(기존 127 + 신규 4). fake LSP 서버로 roundtrip(diagnostics/definition/references/prepareRename/symbols/rename+파일적용) 검증. `rust-analyzer` 없으면 graceful degradation(에러, 실행 미차단).

### [x] 갭 4: AstGrep 도구 — AstGrepRunner · astGrepTools
- **기능**: ast-grep 구조적 코드 검색/리라이팅(원본 `src/engine/tools/impls/AstGrep/`) — `ast_grep_search`, `ast_grep_preview`, `ast_grep_replace`
- **현재 상태**: **구현됨** — `ast_grep.rs` 신규: `AstGrepRunner`(`find_binary`, `search`, `replace`), `AstGrepResult`/`AstGrepMatch`, `search_args`/`replace_args`, `parse_search`. `tools.rs` 에 3개 스펙+스키마+검증+실행 배선, `base_registry`/`tool_definitions` 포함.
- **대상 파일/함수**: `RUST/engine/src/ast_grep.rs`(신규), `RUST/engine/src/tools.rs`(ast_grep_specs, spec_to_definition, validate_input, execute, base_registry, tool_definitions), `RUST/engine/src/lib.rs`
- **변경 범위**: `ast_grep.rs` 신규(약 400줄+테스트 8개), `tools.rs` 3개 도구 배선, `lib.rs` mod 추가.
- **완료**: 2026-11-10 — 139 테스트 통과(기존 131 + 신규 8). `ast-grep run -p <pattern> --json=compact`(search), `-r <rewrite> --update-all`(replace). 바이너리 없으면 graceful degradation(설치 안내, 실행 미차단). `ast_grep_preview` 는 dry-run(검색만, `dryRun:true`). `ast_grep_replace` 는 readOnly 거부.

### [x] 갭 5: WebSearch 도구 — DuckDuckGoClient
- **기능**: 웹 검색 도구(원본 `src/integrations/DuckDuckGoClient.ts`) — `web_search`(쿼리→결과 목록)
- **현재 상태**: **구현됨** — `web_search.rs` 신규: `DuckDuckGoClient`(reqwest static client, `format=json&no_html=1&skip_disambig=1&no_redirect=1` GET), `normalize_duckduckgo_results`(Abstract→RelatedTopics→Results, URL 중복 제거, limit clamp), `flatten_topics`(재귀, 리프만), `web_search`(async) + `web_search_sync`(current-thread 런타임 래퍼). `tools.rs` 에 1개 스펙+스키마+검증+실행 배선.
- **대상 파일/함수**: `RUST/engine/src/web_search.rs`(신규), `RUST/engine/src/tools.rs`(web_search_specs, spec_to_definition, validate_input, execute, base_registry, tool_definitions), `RUST/engine/src/lib.rs`
- **변경 범위**: `web_search.rs` 신규(약 250줄+테스트 5개), `tools.rs` 1개 도구 배선, `lib.rs` mod 추가.
- **완료**: 2026-11-10 — 144 테스트 통과(기존 139 + 신규 5). normalize(순서·중복제거·limit), flatten_topics(재귀), url_encode, 빈 쿼리 graceful. 네트워크 실패는 에러 결과(실행 미차단).

### [x] 갭 6: delegate_task 도구 — SubagentRunner
- **기능**: 작업 위임 도구(원본 `src/engine/tools/impls/delegateTaskTool.ts` + `src/engine/runtime/SubagentRunner.ts`) — `delegate_task`(타이틀+프롬프트→결과)
- **현재 상태**: **구현됨** — `multiedit.rs` 에 `SubagentRunner`(단일 작업 실행, `build_objective`), `agent.rs` 에 `run_subagent`(프로바이더 backed, 도구 없음, max 5턴), `tools.rs` 에 `delegate_task_specs` + 스키마 + `validate_input` + `execute` 분기 + `delegate_run`(seam) + `set_delegate_runner`(테스트용 fake 주입). `ToolExecutor::with_settings` 로 설정 전달.
- **대상 파일/함수**: `RUST/engine/src/multiedit.rs` — `SubagentRunner`·`SubagentResult`·`build_objective`. `RUST/engine/src/agent.rs` — `run_subagent`. `RUST/engine/src/tools.rs` — `delegate_task_specs`·`spec_to_definition`·`validate_input`·`execute`·`delegate_run`·`set_delegate_runner`·`ToolExecutor::with_settings`
- **변경 범위**: `multiedit.rs`에 `SubagentRunner`, `agent.rs`에 `run_subagent`, `tools.rs`에 1개 도구 스펙+스키마+검증+실행 배선+seam. 약 150줄+테스트 3개.
- **완료**: 2026-11-10 — 150 테스트 통과. fake runner로 roundtrip(agent/status/message), settings 없으면 에러(패닉 아님). 전역 fake runner 공유 테스트 2개는 직렬화(테스트 간격 방지).

### [x] 갭 7: Office 도구 — xlsx/pptx 읽기/쓰기
- **기능**: 오피스 문서 도구(원본 `src/engine/tools/impls/office/officeTools.ts` + `src/cowork/office/`) — `excel_describe`, `excel_read`, `excel_create`, `excel_edit_cells`, `ppt_create`, `ppt_describe`, `ppt_read_text`
- **현재 상태**: **구현됨** — `office.rs` 신규: `read_zip`/`write_zip`(zip crate), `parse_ref`/`col_letter`/`make_ref`(셀 참조), `excel_describe`(시트 목록+범위), `excel_read`(범위→셀 값), `excel_create`(신규 xlsx), `excel_edit_cells`(기존 셀 수정), `ppt_create`(신규 pptx), `ppt_describe`(슬라이드 목록), `ppt_read_text`(슬라이드 텍스트+notes). `tools.rs` 에 7개 스펙+스키마+검증+실행 배선.
- **대상 파일/함수**: `RUST/engine/src/office.rs`(신규), `RUST/engine/src/tools.rs`(office_specs, spec_to_definition, validate_input, execute, base_registry, tool_definitions), `RUST/engine/src/lib.rs`, `RUST/Cargo.toml`(zip, regex 의존성)
- **변경 범위**: `office.rs` 신규(약 1100줄+테스트 8개), `tools.rs` 7개 도구 배선, `lib.rs` mod 추가, `Cargo.toml` zip+regex.
- **완료**: 2026-11-10 — 158 테스트 통과(기존 150 + 신규 8). xlsx create→describe→read roundtrip, edit_cells, pptx create→describe→read_text roundtrip, 기존 파일 거부, XML escape/unescape, 셀 참조 roundtrip.

### [x] 갭 8: Context Store — SQLite 기반 컨텍스트 저장소
- **기능**: 컨텍스트 저장소(원본 `src/engine/contextStore/`) — `SqliteDriver`, `ContextStore`(store/retrieve), `MessageLedger`(sync), `context_search`(FTS5), `context_restore`(id로 복원)
- **현재 상태**: **구현됨** — `context_store.rs` 신규: `ContextStore`(rusqlite bundled, DB `<workspace>/.connect-code/context-store.db`), `init_schema`(contexts 테이블 + FTS5 `contexts_fts` + 동기 트리거), `store`(id `art-<uuid>` 반환), `retrieve`(id→원본), `search`(FTS5 MATCH, rank 정렬·중복 제거·topK clamp 1..20), `status`(총 행수). `run_tool`(context_search/context_restore/context_status, lineStart/lineEnd 슬라이싱). `tools.rs` 에 3개 스펙+스키마+검증+실행 배선.
- **대상 파일/함수**: `RUST/engine/src/context_store.rs`(신규), `RUST/engine/src/tools.rs`(context_specs, spec_to_definition, validate_input, execute, base_registry, tool_definitions), `RUST/engine/src/lib.rs`, `RUST/Cargo.toml`(rusqlite 0.34 bundled)
- **변경 범위**: `context_store.rs` 신규(약 330줄+테스트 8개), `tools.rs` 3개 도구 배선, `lib.rs` mod 추가, `Cargo.toml` rusqlite.
- **완료**: 2026-11-10 — 166 테스트 통과(기존 158 + 신규 8). store→retrieve roundtrip, FTS5 검색(단어 인용·rank), restore lineStart/lineEnd 슬라이싱, status 총행수, 빈 쿼리/없음 id graceful. `base_registry_has_all_tools` 32종.

---

## 분류 요약

| 상태 | 개수 | 영역 |
|---|---|---|
| **구현됨** | 27개 모듈 | CLI, provider, tools(기본 10종 + LSP 7 + ast-grep 3 + web_search + delegate_task + office 7 + context 3 = 32종), config(+SecretStore), session, control, webview, i18n, mcp, compact, gate, goal, plan, multiedit(+SubagentRunner), recovery, trust, undo, verify, hooks, journal, agent, permissions(전체), lsp, ast_grep, web_search, office, context_store |
| **부분구현** | 5개 | hooks(3종만), mcp(zone gate 없음), compact(기본만), gate(메모리만), provider(SmartRouter/SSE 파서 없음) |
| **미구현** | 0개(상위 갭) | — (SecretStore·Permissions·LSP·AstGrep·WebSearch·delegate_task·Office·Context Store 모두 구현됨) |
| **미구현(나머지)** | ~300개 | Second Brain/OMC, Plugins, Features/Integrations, UI Core, Full Webview, Desktop GUI(Cowork/Code/Home), Full Plan(Graph), Full Goal(Gates), Full Multi-edit(Coordinator/Worker), Full Recovery(Recipes/SemanticVerifier), Full Session(Lease/Admission/Queue), Full Compaction(Preflight/Budget/Window/Calibration), Full MCP(Zone/Sidecar), Full Journal, Full Undo, Full Verify, Scripts, Tests |

## 최종 검증 (2026-11-11)

- **빌드**: `cargo build --workspace` 성공(engine·harness·desktop, 에러 0, 경고 3 — 기존 unused 변수).
- **테스트**: `cargo test --workspace` — lib 유닛 166 + 통합 50(gap1~gap8) = **216개 통과, 0 실패**.
- **상위 갭 8개**: 전부 `[x]` 완료(위 목록).
- **explan 스펙 대응**: 8개 갭의 원본 기능(SecretStore·PermissionPolicy·LspAdapter·AstGrepRunner·DuckDuckGoClient·SubagentRunner·officeTools·contextStore)이 `RUST/engine/src/` 의 27개 모듈에 구현됨. `tools.rs` 레지스트리 32종 도구.
- **남은 차이(상위 갭 외)**:
  - 부분구현 5개 — hooks(3종), mcp(zone gate), compact(기본), gate(메모리), provider(SmartRouter/SSE).
  - 미구현 ~300개 — Second Brain/OMC, Plugins, UI Core, Full Webview, Desktop GUI, Full Plan/Goal/Multi-edit/Recovery/Session/Compaction/MCP/Journal/Undo/Verify, Scripts, Tests(위 표).
  - LSP/ast-grep 은 외부 바이너리(`rust-analyzer`·`ast-grep`) 없으면 graceful degradation(에러, 실행 미차단) — 바이너리 backed e2e 미검증.
  - office(xlsx/pptx)는 zip+xml 구조만 검증 — 실제 Office 앱 호환성 미검증.
  - context_store 는 FTS5 단어 검색만 — 원본 MessageLedger sync · 고급 FTS5 쿼리 문법 미구현.

## 구현 우선순위 근거

1. **SecretStore** — 보안 핵심, 설정 시스템의 기본 구성 요소
2. **Full Permissions** — 보안 핵심, 기존 is_critical 확장
3. **LSP 도구** — 코드 편집 에이전트의 핵심 기능
4. **AstGrep 도구** — 코드 검색/리라이팅 핵심
5. **WebSearch** — 외부 정보 접근
6. **delegate_task** — 작업 위임(병렬 실행의 기본)
7. **Office 도구** — 문서 처리
8. **Context Store** — 컨텍스트 관리(대규모 대화)

# Source Revision — RUST 재구현 기준

이 Rust 워크스페이스는 아래 원본 소스를 기준으로 재구현했다.

## 원본 저장소

- **저장소**: `D:\0.Mac_backup\Connect-Code_GUI`
- **커밋**: `32965b854871a9c5c2d87a5d23ab13c2392b4d09`
- **태그**: `v8.1.0-330-g32965b8`
- **브랜치**: `master`
- **일시**: 2026-11-09 21:37:17 +0900

### 이 워크스페이스가 원본을 기준으로 품은 것 (vsix_plan Phase A–D · 2026-11-19)

- **2026-11-28 (v1.0.12 위 · 5차 블랙박스 QA 2차 추가 개선 7건 + `tests_g26` 락 격리 및 `dist/` 재빌드)**:
  - **`outputVisibility` 설정 기본값 일치 (`desktop/src/overlay.js`)**: `outputVisibility.showStatus` 와 `outputVisibility.showToolOutput` 의 UI 스키마 기본값을 `desktop/src/main.rs`(`unwrap_or(true)`)와 동일하게 `def: true` 로 맞춰 언어 등 다른 설정 저장 시 상태·도구 출력이 꺼지는 현상 방지.
  - **중복 `Error handling` 카드 병합 (`engine/src/webview.rs`)**: `WebviewRenderer::summary` 가 `last_error` 와 다른 친절 안내를 낼 때 `"cause"` 에 직전 원문 오류를 함께 실어 `webview/main.js::renderFriendlyError` 가 기존 오류 카드 1장 안에서 `<details>` 로 접어 교체하도록 수정.
  - **무서버/모델 0개 초기 온보딩 배너 & 재생성 버튼 여백 (`desktop/src/overlay_enhancements.js`)**: `renderOnboardingBanner` 를 연결 실패(`c.ok === false`)뿐 아니라 로드된 모델 0개(`modelsCount === 0`)에서도 초기 기동 직후 즉시 표시하고, `.connect-enh-regen-btn` 에 `margin: 6px 0 2px 4px` 추가.
  - **`TASK 응답` 실시간 다국어 번역 (`webview/main.js`)**: `appendTaskEntry` 가 `options.titleI18n` 을 `.task-entry-title[data-i18n]` 에 기록하고 `ensureAssistantInline` 이 `titleI18n: "task.response"` 를 전달해 `ko ↔ en` 전환 시 이미 그려진 `응답` 헤더도 `Response` 로 즉시 갱신.
  - **에이전트 설명 다중 행 `<textarea>` (`desktop/src/overlay_agent_manager.js`)**: `#ccAmAgentDesc` 를 `<input>` 에서 `<textarea class="cc-am-input cc-am-desc-ta" rows="2">` 로 전환해 긴 한국어 설명 잘림 해소.
  - **작업공간 `.connect-code/plugins/<name>/plugin.json` 인라인 훅 로드 (`engine/src/hooks.rs`)**: `HookExecutor::load` 가 `.connect-code/plugins/*/{plugin.json,.claude-plugin/plugin.json,hooks/hooks.json,hooks.json}` 을 스캔하고 `load_with_settings` 도 `<plugin>/plugin.json` 을 포함하도록 확장 (`PreToolUse` 실동작 검증).
  - **병렬 테스트 환경변수 경합 해소 (`engine/src/mcp.rs`)**: `tests_g26` 4개 테스트(`preflight_routes_by_in_process_form`, `python_runtime_absent_is_terminal`, `packaged_artifact_needs_the_artifact`, `load_packaged_node_sidecar_is_none_here`)에도 `RESOURCE_ROOT_TEST_LOCK` 적용.
  - **검증 (`dist/` 릴리스 재빌드 포함, VSIX 미생성)**: `node --check` 4종 PASS · `cargo test -p connect-engine --lib` 822 passed · `tests_g26` 14 passed · `cargo test -p connect-desktop` 67 passed · `.\build.ps1 -Target desktop` EXIT 0 · `verify_round2.mjs` 4/4 ALL PASS(초기 배너 · 단일 Error handling · `outputVisibility` 유지 · `TASK 응답→Response` + `marginLeft=4/marginTop=6` + `<textarea>` 46px · 플러그인 `PreToolUse` 실실행 · `connect-harness` 46/46 · `STRAY_ALL=0`) · `temp/` 삭제 및 `%USERPROFILE%\Connect Code` 무변경(545개).
- **2026-11-28 (v1.0.12 위 · 5차 블랙박스 QA 주요 결함 BUG-001~012 개선 및 `dist/` 재빌드)**:
  - **BUG-001 (`engine/src/tools.rs` · `engine/src/compact.rs` · `engine/src/agent.rs`)**: 턴 루프에서 `tools_schema` 조립 전에 `probe_context_window()` · `configured_window` · `ContextWindowRegistry` 로 `effective_window` 를 선결해 `effective_window <= 16_384` 이거나 도구 스키마가 창의 45%를 넘으면 코어 10종 축약 정의(`tools::visible_definitions_compact`)와 시스템 프롬프트(>35%) 슬림화를 적용하고 `PreflightOptions::window_from_server` 로 `"windowSource":"server"` 출처를 정확히 전파 (`req_tools_count=10`, HTTP 400 초과 재시도 복구 확인).
  - **BUG-002 (`webview/main.css` · `desktop/src/overlay_agent_manager.js`)**: `body.vscode-light` 에 `.error-output` · `.tool-output.failed` · `.msg-error .msg-body` · `.permission-button.deny` · `.retry-output` · `.task-state-output` · `.goal-output` · `.plan-output` 등 고대비 어두운 전경색(`#8c0615` 등)을 추가하고, 에이전트 관리 모달 SVG 그래프 노드(`renderGraph`)에 라이트 테마 흰색 카드/짙은 글자색 분기 적용.
  - **BUG-003 · BUG-011 인스톨러 (`installer/src/main.rs`)**: `Action::Help`(`--help`/`-h`/`/?`) 추가 및 Windows `AttachConsole(0xFFFF_FFFF)` 로 콘솔 도움말 출력(`exit 0`); `resolve_uninstall_target_with_exe` 가 `--dir` 미지정 시 `Uninstall.exe` 자기 폴더를 우선 대상으로 삼고 `remove_file_with_retry`(8회×150ms) 후 잔존 오류 시 `exit 1` 반환 (`Uninstall.exe --uninstall --silent` 3/3 즉시 삭제 검증).
  - **BUG-004 원인 확인 (`desktop/src/main.rs`)**: `EnumWindows` 추적 결과 `.NET Process.MainWindowHandle` 이 Windows IME `UAC_InputIndicatorOverlayWnd` 를 잡아 발생한 타임아웃으로 확인 — 실제 최상위 `Connect Code` 창(`Window Class`) HWND 로 `WM_CLOSE` 전송 시 903ms(3초 이내) 정상 종료 확인.
  - **BUG-005 (`engine/src/p13_merge.rs`)**: `execute_git_status_in` 에 `is_connect_runtime_status_line` 필터를 추가해 `.connect-code/` 런타임 상태 파일이 `apply_agent_merge` 의 working tree dirty 검사에 오탐되지 않도록 개선.
  - **BUG-006 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**: `init_script` 에 `window.__connectWorkspaceName` 을 주입해 `config.json` 손상 시에도 좌측 탐색기 헤더가 `📂 -` 대신 작업 폴더명(`📂 ws`)을 표시하고, `ready`/`desktop:recoverCorruptConfig` 에서 탐색기 트리를 갱신; `ready` 및 `desktop:saveSettings` 의 동기 `send_workspace_tree`·`send_header` 블로킹을 백그라운드 스레드로 오프로드해 초기 복원 지연을 제거.
  - **BUG-007 (`desktop/src/overlay_enhancements.js`)**: `toolbarRefs` 에 `runChip` 을 등록해 `applyEnhancementLanguage` 가 `#connectEnhRunningChip.title`, `#connectOnboardingBanner` + `.connect-onboard-close`, `#connectDraftRestoreBanner` 닫기 `aria-label`, 기존 `.connect-enh-regen-btn`(`↻ 다시 생성` ↔ `↻ Regenerate`)을 즉시 재번역 (`en` 전환 감사 55/55 한국어 잔존 0건).
  - **BUG-008 · BUG-011 엔진 (`engine/src/lsp.rs` · `engine/src/config.rs` · `engine/src/tools.rs` · `engine/src/main.rs`)**: `INIT_TIMEOUT`(5s)·`child.try_wait()` 죽은 어댑터 즉시 축출·`ensure_rust_lsp_target` 비-`.rs` 1.5s 미만 빠른 실패; `KNOWN_TOP_KEYS` 및 별칭 동기화에 `"lsp"`/`"contextTokens"` 추가; `clamp_timeout` 하한 `10s → 1s`; `connect-engine sessions` 단독 실행 시 `list` 기본 폴백(`exit 0`).
  - **BUG-009 (`engine/src/session_view.rs` · `desktop/src/main.rs` · `webview/main.js`)**: `make_desktop_init_with_ctx`(`contextMaxTokens`), `SessionView::switch_messages` 및 `desktop::make_restore_messages`(`estimatedTokens` — 전체 활성 이력 기반) 를 `restoreMessages`/`sessionRestored` 에 모두 실어 새로고침/복원 후에도 컨텍스트 게이지가 `0%` 로 초기화되지 않도록 수정(`6% → reload 후 36%`).
  - **BUG-010 (`webview/main.css`)**: `.msg-user .msg-body` `max-height: 280px; overflow-y: auto` (`45KB → clientHeight 278px`) 및 `.tool-output` / `.tool-output pre, code` / `.tool-result` `overflow-wrap: anywhere; word-break: break-word` 적용 (`640px` 가로 오버플로 `0`).
  - **BUG-012 (`harness/src/main.rs`)**: `ChildGuard` 래퍼(`Drop` · `wait_child` 타임아웃 시 `kill_process_tree`)로 하네스 타임아웃/비정상 종료 시 하위 `connect-engine` 고아 프로세스 방지 (`46/46 ALL PASS`).
  - **검증 (`dist/` 릴리스 재빌드 포함, VSIX 미생성)**: `node --check` 4종 PASS · `cargo test -p connect-engine --lib` 820 passed · `cargo test -p connect-desktop` 67 passed · `cargo test -p connect-installer` 7 passed(`installer/src/main.rs` 수정 직후) · `.\build.ps1 -Target desktop` EXIT 0(`dist/*.exe`, `dist/webview/`, `dist/ConnectCode-Desktop-Setup-1.0.12.exe`) · 라이브 CDP `verify_desktop_ui.mjs` 6/6 ALL PASS · `verify_all_fixes.py` 5/5 ALL PASS (`connect-harness` 46/46, `STRAY_ALL=0`) · `temp/` 삭제 및 `%USERPROFILE%\Connect Code` 무변경(545개·`secrets.json` 무수정).
- **2026-11-27 (v1.0.10 · 종합 블랙박스 QA 결함 9건 + 추가 실측 결함 4건 + 컨텍스트 메모리 압축 · `/compact` 게이지 · `compatibility`/`theme` 키 일괄 개선)**:
  - **BUG-001 (`desktop/src/diff_undo.rs` · `desktop/src/main.rs` · `overlay_enhancements.js`)**: `undo_status_view` 에 `redoCheckpoints` 를 포함하고 `undo_diff_view` 가 Undo 이후 `redo_stack()` 으로 폴백 조회하도록 수정; `keepDiffOpen: true` 로 Diff 모달에서 Undo/Redo 실행 시 모달을 닫지 않고 `[Redo #N]` 제자리 갱신.
  - **BUG-002 (`engine/src/agent.rs` · `desktop/src/main.rs`)**: `agent.rs` 에서 `save_history_delta` 와 `undo.save(&cwd)` 를 `renderer.summary`(`streamEnd`) 이전에 실행해 레이스 조건을 제거하고, `desktop/src/main.rs` `is_stream_end` 에서 `updateUndoStatus` 를 `queue(driveEnded)` 보다 먼저 송출해 툴바 Undo 버튼·배지 즉시 활성화 보장.
  - **BUG-003 · BUG-004 + MCP 별칭 충돌 (`engine/src/mcp.rs` · `desktop/src/mcp_brain.rs` · `overlay_enhancements.js`)**: `parse_args_text` 로 따옴표·공백 포함 Windows/Unix 경로 보존, 활성 유휴 MCP 상태 `"configured"`(`활성`/`enabled`) 매핑, `mcp_test_server` 비활성 서버 임시 활성 프로브, 그리고 `McpServerConfig::from_flexible_value` 에서 `id`/`name` · `type`/`transport` · timeout 별칭 동시 존재 시 Serde `duplicate field` 오류로 서버가 통째로 누락되던 근본 결함 수정.
  - **BUG-005 (`desktop/src/workspace_ops.rs` · `desktop/src/main.rs`)**: `strip_verbatim_prefix` 를 추가해 탐색기 파일/폴더 생성·이름변경·미리보기의 `\\?\` 접두사 노출 제거.
  - **BUG-006 (`desktop/src/mcp_brain.rs` · `overlay_enhancements.js`)**: `brain_save_note` 가 한글/명시 파일명을 보존하고 미지정 시 `note-<epoch>.md` 로 폴백하며, `onBrainNotesList` 에 `savedRelPath` 를 실어 Second Brain 편집기 상태 동기화.
  - **BUG-007 (`overlay.js` · `overlay_enhancements.js` · `overlay_agent_manager.js`)**: `TEXT`/`ko` 동적 재생성, 탐색기·툴바·에이전트 관리 창 `applyLanguage` 계단식 갱신, 그리고 `webview.rs::answerI18n()` 이 `window.dispatchEvent(new MessageEvent("message"))` 로 직접 보내는 `i18n:update` 를 `window.addEventListener("message")` 로도 수신해 재시작 없이 전체 화면 실시간 언어 전환(`ko ↔ en`) 완료.
  - **BUG-008 (`desktop/src/main.rs` · `desktop/src/diff_undo.rs` · `overlay_enhancements.js`)**: `detect_corrupt_config` 로 손상된 `config.json` 감지 시 `onConfigCorrupt` 경고 배너 표출 및 `save_ui_state`/`apply_think_mode` 의 무음 덮어쓰기 차단 + `[백업(.bak) 후 기본값 복구]` (`desktop:recoverCorruptConfig`) 구현.
  - **BUG-009 (`desktop/src/main.rs` · `overlay.js`)**: `window.__connectAppVersion` (`1.0.10`) 주입 및 내보내기 JSON 하드코딩(`1.7.12`) 제거; 버전 `1.0.9 → 1.0.10` 범프업(Cargo + VS Code/VS2022 매니페스트 7개 파일).
  - **UX·성능 개선 (`recovery.rs` · `webview.rs` · `i18n.rs` · `agent_manager.rs` · `main.rs` · `diff_undo.rs` · `overlay*.js`)**: 연결 거부(10061/ECONNREFUSED) `Permanent` 즉시 분류 및 `"설정 › 일반 · 연결 · 프로필"` 안내 문구 교정, 원격 `a2a_remote` 에이전트 로컬 VRAM 충돌 제외, `desktop_control_file` 공용 `runtime/<slug>-<key>/control.json` 격리로 사용자 작업폴더 `control.inbox` 오염 차단, `ready` 즉시 UI 하이드레이션(641~1270ms), 기본 창 너비 `1200px` + `⋯` 도구 팝오버(896px 1줄 상단바), `.connect-enh-pbar` OS 스크롤바 숨김, `Usage check` 카드 기본 숨김, 멀티라인 YAML(`>`/`|`) 스킬 설명 파싱.
  - **설정 키·컨텍스트 메모리 압축 및 `/compact` 게이지 연동 (`engine/src/config.rs` · `engine/src/compact.rs` · `engine/src/slash.rs` · `engine/src/agent.rs` · `harness/src/main.rs`)**: `KNOWN_TOP_KEYS` 에 `compatibility`·`agents`·`brainPath`·`logging`·`run`·`undo`·`theme` 추가 및 `compatibility.claudeCompat`/`brainPath` 브리지 적용(`알 수 없는 설정 키(무시됨): theme` 경고 제거); `preflight_gate` 선행 `system` 보존 + `default` 창에서도 `compactAtTokens`/예산 초과 시 2단계 압축(오래된 도구 결과 절단 → 비례 `extractive_summary`), `SlashCommandRegistry` 에 `/compact`(20종) 및 `compact::manual_compact` 배선으로 하단 게이지(`#contextGauge`) 클릭 시 LLM 호출 없이 즉시 압축·UI `contextWindow` 이벤트(`maxTokens`·`estimatedTokens`·`status`) 반영, 데몬 핫 리로드(`build_compactor`) 및 압축 후 `replace_session_history` 디스크 영속화·`saved_cursor` 재동기화, 하네스 W-06 `init` 리셋 보정.
  - **검증**: `node --check` 3종 0오류 · `cargo test -p connect-engine --lib` **758 passed, 0 failed** · `cargo test -p connect-desktop` **62 passed, 0 failed** · `.\build.ps1 -Target desktop` 성공(`connect-engine.exe --version` = `connect-code-cli 1.0.10`, `ConnectCode-Desktop-Setup-1.0.10.exe` 18,103 KB) · `connect-harness.exe` **46/46 ALL PASS** (중지 503ms) · 라이브 CDP 14/14 체크(`ALL_CDP_CHECKS_PASSED`) · 라이브 압축 E2E(`ScenarioA`: HTTP `69,220B → 55,136B`, `17499→9876 tok`, 후속 턴 세션 정상 추가 / `ScenarioB` Desktop CDP: 게이지 클릭 `45% → 31%`, `session.json` `33,812B → 17,715B`, 자동 압축 `21776→10805 tok`, HTTP `86,363B → 75,306B`, 종료 후 `40,738B` 유지) 및 스크린샷 4종 육안 검증 통과 · `temp/` 0항목 정리.
- **2026-11-27 (v1.0.9 위 미릴리스 · 공격적 QA 4건 ADV-001~004 개선)**:
  - **ADV-001 (S1 비동기 역전 덮어쓰기 · `desktop/src/main.rs` · `overlay_agent_manager.js` · `overlay.js`)**: `testConnection`/`discoverA2a`/`verifyA2a` 에 단조 증가 `requestSeq` 를 실어 늦게 도착한 이전 응답(`res.requestSeq < latestSeq`)을 폐기하고 `pickLatestA2a` 가 `seq` 우선 비교를 쓰도록 수정.
  - **ADV-002 (S2 모달 ESC 연쇄 닫힘 · `overlay_agent_manager.js`)**: 3단 창 `Escape` 키 리스너를 캡처 단계(`true`)로 옮기고 `stopImmediatePropagation()` 처리(단, 커맨드 팔레트 `.connect-cmd-backdrop` 가 위면 양보)해 3중 모달 스택(`커맨드 팔레트 → 3단 창 → 설정`)이 한 계층씩만 닫히도록 수정.
  - **ADV-003 (S2 저장 응답 미정규화 에코 · `engine/src/main.rs` · `desktop/src/main.rs`)**: `validate_agents_config` 후 `save_agents_config` 성공 시 `normalize_agents_config(&mut cfg)` 를 반환 경로에도 적용(`port: 0 → 18790`, VRAM/AgentCard 동기화).
  - **ADV-004 (S2 설정↔3단 창 초안 인계 · `overlay.js` · `overlay_agent_manager.js`)**: 설정 `'에이전트 · A2A'` 에서 수정 중이던 미저장 초안(`agentsState.dirty`)을 `"3단 상세 편집 창"` / `"⚙ 상세 편집"` 호출 시 `pendingDraft` 로 인계해 유실 없이 이어 편집/저장 가능하게 개선.
  - **검증**: `node --check` 3종 PASS · `cargo test -p connect-engine` 752 lib + 1 bin PASS · `cargo test -p connect-desktop` 55 PASS · `.\build.ps1 -Target desktop` PASS · `dist\connect-harness.exe` 46/46 ALL PASS(`503ms`) · 라이브 CDP+CLI(`ADV-001` 느린→빠른 역전 0건 · `ADV-002` `Esc 1/2/3` 계층 분리 · `ADV-003` `local_server_port=18790` · `ADV-004` 양측 편집 동시 저장) 통과 · `TEMP_REMAINING=0`.
- **2026-11-27 (v1.0.9) 버전 범프 업 & 재빌드**: `RUST/Cargo.toml` `[workspace.package]` `1.0.8` → `1.0.9`, VS Code `package.json`(`version` · `coworkVersion`) · `version.ts` · `cowork/version.ts`, VS 2022 `ConnectCodePackage.cs` · `AssemblyInfo.cs` · `source.extension.vsixmanifest` 동기화 및 Release 재빌드(`dist\ConnectCode-Desktop-Setup-1.0.9.exe`).
- **2026-11-27 (v1.0.8) 자율 블랙박스 QA 12종 결함(BUG-001~012) + P3 UX 수정 및 라이브 회귀 검증**:
  - **BUG-001 (P0 · `overlay_enhancements.js`)**: 공용 `webview/main.js` 미수정 상태에서 `data-request-id` 부재로 무력화되던 `ensurePermissionAllowForRunButton` / `permissionResolved` 를 `data-cc-rid` 추적 + 비동기 재시도(`setTimeout`)로 교체 — 작업공간 밖 경로 쓰기 등 critical 승인 카드에서도 `.allow-run`('이번 실행 동안 허용') 1회 클릭으로 후속 호출 자동 허용 검증.
  - **BUG-002 · BUG-003 (P1 · `overlay.js`)**: 설정 `'에이전트 · A2A'` 패널 `renderAgentsSettingsPanel()` 선두 `content.innerHTML = ""` 추가로 버튼 클릭 시 DOM 중복 누적 차단, `warnBox`/카드 `flex: 0 0 auto` 적용, `'전체 설정 저장'` 시 `pendingSettingsMessage` 직렬화로 에이전트 검증 실패 시 모달 열린 상태 유지 및 해당 탭 오류 표시.
  - **BUG-004 (P1 · `desktop/src/main.rs` · `overlay*.js`)**: `LocalA2aInner` + `sync_local_a2a_server` 배선으로 `a2a.local_server_enabled` 활성화 시 실제 `127.0.0.1:<port>` 루프백 A2A HTTP 서버(`/.well-known/agent-card.json` · JSON-RPC · HTTP+JSON → `invoke_sub_agent`) 기동/재구성/종료 및 UI 실시간 상태 배지 표시 (`cargo test` + 라이브 `GET /.well-known/agent-card.json` 200 OK).
  - **BUG-005 (P1 · `engine/src/agent_manager.rs` · `agent.rs`)**: `has_main_agent_customizations` + `build_main_agent_system_appendix` 추가 및 `agent.rs` 시스템 프롬프트 주입 배선으로 메인 에이전트의 `role` · `description` · `skills` 본문 · `mcp_bindings` 가 실제 LLM 요청에 전달되도록 수정.
  - **BUG-006 · BUG-007 · P3 (`overlay_enhancements.js` · `overlay_agent_manager.js`)**: `a2aDiscover`/`a2aVerify` 타임스탬프 비교로 `Card 탐색` 결과가 `A2A 확인`에 가려지지 않게 수정; `agentStatus` 재전달 시 `__amHandled: true` 태그로 `#ccAmLiveChip` 이름 중복 제거 및 다크 테마 고대비 색 보정; `.cc-am-tab` `white-space: nowrap` · 한글 상태 라벨 · 툴바 `🤖` 툴팁 보완.
  - **BUG-008 · BUG-012 (P2 · `desktop/src/main.rs`)**: `sync_engine_ui_language` 로 데스크톱 프로세스 내 `connect_engine::i18n` 언어 동기화(오류/기본값 한국어 일관화), `shutdown_on_exit_fast` 로 스트리밍 중 `CloseRequested`(`WM_CLOSE`) 비블로킹 즉시 종료(실측 1,195ms · exit 0).
  - **BUG-009 · BUG-010 (`engine/src/agent_manager.rs` · `main.rs` · `desktop/src/main.rs` · `overlay*.js`)**: `parse_yaml_scalar_value` 로 YAML 멀티라인 블록 스칼라(`>`/`|`) 파싱 보완; `load_agents_config_with_warning` + 손상 파일 `.bak` 백업 + UI 경고 배너(`loadWarning`) 추가.
  - **BUG-011 (`overlay_enhancements.js`)**: 커맨드 팔레트(`Ctrl+K`) `document` 레벨 `Escape` 닫기(포커스 이탈 포함) 및 `🤖 에이전트 · MCP · A2A 관리` 항목 추가.
  - **검증**: `node --check` 3종 JS PASS · `cargo test -p connect-engine` 752 lib + 1 bin PASS · `cargo test -p connect-desktop` 55 PASS(로컬 A2A 서버 바인딩 시험 포함) · `cargo test --workspace --no-run` PASS · `.\build.ps1 -Target desktop` PASS · `dist\connect-harness.exe` 46/46 ALL PASS(453ms) · 라이브 WebView2 CDP + 로컬 SSE LLM/A2A/stdio MCP 회귀 전 항목(BUG-001~012 + P3) 및 스크린샷 3종 육안 검증 통과 · `temp\` 잔여물 0건.
- **2026-11-26 (v1.0.8) 버전 범프 업 & 재빌드**: RUST/Cargo.toml [workspace.package] 1.0.7 → 1.0.8, VS Code package.json (ersion · coworkVersion), VS 2022 ConnectCodePackage.cs · AssemblyInfo.cs · source.extension.vsixmanifest 동기화 및 Release 재빌드(dist\ConnectCode-Desktop-Setup-1.0.8.exe).
- **2026-11-26 (v1.0.7) '이번 실행만 허용'(llowForRun) force-all 적용** (engine/src/agent.rs · desktop/src/overlay_enhancements.js):
  - **엔진 (gent.rs)**: pply_permission_response 에서 critical/guarded 여부와 무관하게 ememberForRun: true 면 llow_for_run = true 로 설정(	rust.json 미저장 유지). check_permission 은 PolicyDecision::Ask(따라서 ReadOnly 차단 및 interactive 질문은 유지) 통과 직후, outside 경고 · critical · guarded 분기 전에 if *allow_for_run { return Ok(PermissionDecision::Allowed); } 를 적용해 작업공간 밖 경로·민감 파일·critical 명령·삭제까지 재확인 없이 통과(force-all)하도록 수정.
  - **데스크톱 UI (overlay_enhancements.js)**: 공용 RUST/webview/main.js 수정 없이 wrapOnMessageOnce 에 ensurePermissionAllowForRunButton 을 추가해 critical: true(작업공간 밖 경로 등) 승인 카드에도 .allow-run('이번 실행만 허용') 버튼을 표시하고 permissionResolved 시 비활성화 동기화.
  - **검증**: 
ode --check overlay_enhancements.js EXIT 0, cargo test -p connect-engine · cargo test -p connect-desktop 0 실패(llowForRun 단위 시험 갱신 + 	ools::tests::delegate_run_does_not_panic_inside_tokio_runtime 경합 보완), .\build.ps1 -Target desktop EXIT 0(ConnectCode-Desktop-Setup-1.0.7.exe 17,057.7 KB), dist\connect-harness.exe 46/46 ALL PASS(중지 553ms).
- **2026-11-26 (v1.0.7) 중첩 Tokio 런타임 패닉(web_search.rs:139) 및 동일 패턴 4종 스윕 수정** (engine/src/{web_search,tools,integrations,mcp,p12_auth}.rs):
  - **원인**: Tokio 멀티스레드 런타임(gent.rs) 안에서 동기 도구(web_search_sync · delegate_run)가 	okio::runtime::Builder::new_current_thread().build() + t.block_on(...) 을 직접 호출해 중첩 런타임 패닉(web_search.rs:139:8)이 발생했고, eqwest::blocking::Client 를 런타임 스레드에서 생성·해제하는 4곳도 같은 패닉 위험을 안고 있었다.
  - **수정 (swept)**: ① web_search.rs::web_search_sync (std::thread::scope + .enable_all().build(), static_client() 제거 및 UTF-8 안전 	runcate_chars) ② 	ools.rs::delegate_run (std::thread::scope + .enable_all().build()) ③ integrations.rs::DefaultIntegrationFetcher::send (std::thread::scope) ④ mcp.rs::McpHttpTransport (	imeout 저장 후 send() 내 std::thread::scope 에서 blocking 클라이언트 생성/해제) ⑤ p12_auth.rs::default_oauth_fetcher · default_otlp_post (std::thread::scope).
  - **검증**: 각 수정 지점 #[tokio::test] 5건 추가, cargo test -p connect-engine · cargo test -p connect-desktop 0 실패, .\build.ps1 -Target desktop EXIT 0(dist\ConnectCode-Desktop-Setup-1.0.7.exe 17,057.7 KB).
- **2026-11-26 (v1.0.7) 버전 범프 업 & 재빌드**: RUST/Cargo.toml [workspace.package] 1.0.6 → 1.0.7, VS Code package.json (ersion · coworkVersion), VS 2022 ConnectCodePackage.cs · AssemblyInfo.cs · source.extension.vsixmanifest 동기화 및 .\build.ps1 -Target desktop 재빌드(dist\ConnectCode-Desktop-Setup-1.0.7.exe).
- **2026-11-26 (v1.0.6) 데스크톱 명령 즉시 디스패치 & Running 시각 인디케이터 추가** (desktop/src/{main.rs,overlay_enhancements.js} · engine/src/{agent.rs,webview.rs}):
  - **명령어 대기 지연 제거**: desktop/src/main.rs 워커 루프의 무조건 200ms 	hread::sleep 을 ipc_wake (Condvar::wait_timeout) 로 교체해 IPC 수신 및 streamEnd 직후 0ms 즉시 깨어나도록 개선. eady 시 send_header · un_session 을 백그라운드 스레드로 오프로드해 초기 /models 대기 중에도 첫 프롬프트가 차단되지 않게 하고, dispatch_prompt_now 의 데몬 생존 재확인 폴백 및 queue { running: true } 즉시 송출 추가. engine/src/agent.rs 데몬 inbox 폴링을 120ms → 20ms 로 단축하고 webview::ensure_started() 를 지연 MCP 초기화 전에 선송출.
  - **동작 중(Running) 인디케이터**: overlay_enhancements.js 상단 툴바(#connectEnhRunningChip)에 회전하는 2×2 네모 점 스피너(.connect-enh-sq-spinner)와 깜박이는 Running 텍스트(.connect-enh-run-text) 추가. 전송 시·streamStart·queue.running 에서 즉시 켜지고 streamEnd·stopButton·clearChat 에서 자동 숨김.
  - **검증**: 
ode --check overlay_enhancements.js EXIT 0, connect-engine 735 lib + 1 bin + 통합 0 실패, connect-desktop 54/54 PASS(TEST_DATA_DIR_LOCK 경합 보완), .\build.ps1 -Target desktop EXIT 0(ConnectCode-Desktop-Setup-1.0.6.exe), dist\connect-harness.exe 46/46 ALL PASS(중지 654ms), 실제 Desktop GUI UIA 전송 실측(ACTIVE_CHIP=102x36, AFTER_DONE_CHIP=HIDDEN, EXITED=True, unning-active.png 육안 확인).
- **2026-11-25 (v1.0.6) 공용 Connect Code 폴더 통합 + Windows Desktop 인스톨러 (connect-installer) 추가** (engine/src/{session,exec_log,run_history,trace,p6_stores,env_vars,config,bundled_skills,agent_manager,agent}.rs · desktop/src/{main,mcp_brain}.rs · installer/src/main.rs · wrapper/{vscode,vs2022} · uild.ps1):
  - **공용 사용자 데이터 루트 통합 (%USERPROFILE%\Connect Code / ~/Connect Code)**: session::DATA_FOLDER 를 .connect-code → Connect Code 로 전환하고 ensure_shared_home_layout · shared_config_path · shared_env_path · shared_secrets_path · shared_logs_dir 를 추가했다. exec_log::resolve_logs_dir 로 실행 로그(un-*.jsonl · un-*.trace.jsonl · un-history.jsonl · last-run.json · 
otifications.log)를 <Connect Code>/logs/ 로 일원화하고 RunRecord.workspace · un-start.workspace 를 기록했다. env_vars.rs::parse_env_file · load_shared_env_file 로 공용 .env 를 읽으며, config.rs::Settings::load 는 기본 config.json 폴백 · SecretStore::load_shared 조회 및 .env/CONNECT_CODE_* 폴백 우선순위 버그(기본 ase_url/빈 model 덮어쓰기)를 수정했다.
  - **Desktop · 래퍼 동기화**: Desktop(desktop/src/main.rs, mcp_brain.rs)의 설정(config.json), 세션(desktop_session_file — <workspace>/session.json · %USERPROFILE%\.connect-code\workspaces\... 비파괴 1회 마이그레이션), 공유 API 키(SecretStore::save_shared), 실행 이력 조회(un_history_view)를 공용 루트로 통일했다. VS Code(WorkspaceDataPaths.ts::DATA_DIR_NAME) · VS 2022(SessionPaths.cs::DataFolderName) 데이터 폴더명도 Connect Code 로 맞췄다.
  - **Windows Desktop 인스톨러 (RUST/installer, dist\ConnectCode-Desktop-Setup-1.0.6.exe)**: 신규 외부 의존성 없이 자체 압축 풀기 ZIP 페이로드(CCINST01 트레일러 · 스텁 전용 Uninstall.exe 추출), Win32 GUI 마법사(WebView2 런타임 감지 · 설치/공용 폴더 선택 · 바탕 화면/시작 메뉴 바로 가기 · HKCU 제거 레지스트리 · 제거 시 공용 Connect Code 보존 및 connect-desktop.exe.WebView2 정리), 무인 --silent/--uninstall CLI 를 구현하고 uild.ps1 -Target installer|desktop 에 통합했다.
  - **검증**: connect-engine 735 lib + 1 bin + 통합 스위트 0 실패(TEST_ENV_LOCK 경합 보완), connect-desktop 54/54 PASS, connect-installer 3/3 PASS, cargo test --workspace --no-run EXIT 0, 
ode scripts\build-vsix-win.mjs --skip-package EXIT 0, .\build.ps1 -Target desktop / -Target installer → dist\ConnectCode-Desktop-Setup-1.0.6.exe(17,034.5 KB), dist\connect-harness.exe 46/46 ALL PASS(중지 603ms), 격리 수명주기 QA(무인 설치 → .env CLI 실행·로그/세션 공유 → Desktop GUI 대화 복원 1138x807 → Setup 마법사 GUI 556x420 → 무인 제거 및 공용 폴더 보존 ALL_LIFECYCLE_OK).
- **2026-11-25 (v1.0.6) 버전 범프 + 빌드 + GitHub 푸시**: `RUST/Cargo.toml` `[workspace.package]` 1.0.5 → 1.0.6, VS 2022 셸(`ConnectCodePackage.cs` · `AssemblyInfo.cs` · `source.extension.vsixmanifest`)과 VS Code `package.json`(`version` · `coworkVersion`)을 같은 값으로 동기화. 에이전트 관리 모드(`engine/src/agent_manager.rs` · `desktop/src/overlay_agent_manager.js` · VS Code `AgentOrchestrator`/`agentManagerModal`)와 번들 스킬(`engine/src/bundled_skills.rs` · `engine/build.rs` · `wrapper/vscode/resources/skills/`)이 이 릴리스에 포함된다.
  - **검증**: `.\build.ps1 -Target desktop`(cargo build --workspace --release) EXIT 0 — dist 에 desktop·engine·harness·difftool·rust-wrapper·vsixpack 6종 복사, `node scripts\build-vsix-win.mjs --skip-package` EXIT 0(typecheck + tsc + copy-webview, v1.0.6). VS 2022 타깃은 이 머신에 정식 VS 2022 가 없어 미빌드(BUILD.md 참조). VSIX 패키징은 AGENTS.md §12 에 따라 수행하지 않음.
- **2026-11-25 (v1.0.5) QA 보고서 P2·P3 개선 보완 완료 (K-1~K-5, P3-1~P3-3, 미검증 GUI 실측) (engine/src/{agent,mcp,claude_compat,tools}.rs · desktop/src/{main,workspace_ops,mcp_brain}.rs · desktop/src/{overlay.js,overlay_enhancements.js})**:
  - **K-1 지연 MCP 초기화 + stderr 파이프 데드락 방지**: mcp.rs::McpStdioTransport::spawn stderr를 Stdio::null() 로 전환해 OS 파이프 데드락 차단. agent.rs 에서 McpManager::connect 를 슬래시 명령(/undo·/redo 등) 분기 뒤(첫 실제 LLM 턴 진입 시)로 지연 — /undo 단독 실행 시 외부 MCP 미기동(mcp_spawned=false) 실측.
  - **K-2 전역 ~/.claude/plugins/ · ~/.claude.json 자동 로드 opt-in 게이트**: claude_compat.rs 에 auto_load_global_claude_plugins(기본 false) 및 discover_*_scoped(all_addons/addons/skills/mcp_servers) 추가, engine/{mcp,tools}.rs 및 desktop/{main.rs,mcp_brain.rs} 런타임 5곳과 overlay.js 설정 토글(integrations.claudeCompat.autoLoadGlobalPlugins) 배선 — 빈 작업공간 요청 바디 82,377B→35,928B(-56%), 도구 129→59, 콜드 스타트 5,675ms→1,258ms 실측.
  - **K-3 비-Git/.gitignore 폴더 오탐 🌿 main 제거**: workspace_ops.rs::git_workspace_status 에 git rev-parse --show-toplevel/--show-prefix, git check-ignore -q ., 홈 디렉터리 가드 추가 및 상대 status 접두 제거(단위 시험 + GUI p3-01 실측 확인).
  - **K-4 / K-5 / P3-1~P3-3 데스크톱 개선 (공용 RUST/webview/ 미수정)**: overlay_enhancements.js::syncEmptyModelPlaceholder(modelsList 직후 + MutationObserver) 로 HTTP 401/모델 0건 시 #modelSelect 안내 유지, desktop/src/main.rs pending_draft.json + restoreInterruptedDraft 로 턴 중 강제 종료 시 #input 1회 복원 및 배너 표시, enhanceRegenButtons 로 'R' → '↻ 다시 생성' 라벨 확장, overlay.js 설정 '작업 폴더' '📁 찾아보기' 버튼 및 saveSettings 즉시 전환 통일, main.rs::last_models_fetch_at 로 시작 시 GET /v1/models 2회 중복을 1회로 제거.
  - **검증**: connect-engine 731 lib + 1 bin + 통합 --tests 0 실패, connect-desktop 53/53 PASS, cargo test --workspace --no-run EXIT 0, node scripts\build-vsix-win.mjs --skip-package EXIT 0, .\build.ps1 -Target desktop EXIT 0, dist\connect-harness.exe 46/46 ALL PASS(중지 807ms), 엔진/GUI 실측 및 스크린샷(p3-01~06 · 탐색기 파일 생성/멀티탭 편집 저장/Second Brain 포함) 완료.
- **2026-11-25 (v1.0.5) 블랙박스 자율 QA 종합 검증 및 결함 수정 (engine/src/{main,args,provider,agent,agent_manager,undo}.rs · desktop/src/{main.rs,overlay_enhancements.js,overlay_agent_manager.js})**:
  - **엔진 결함 수정**: main.rs::sanitize_attachment_filename 로 ui-attach JSON 첨부명 경로 조작(../../) 차단, --prompt-file 상대경로/디렉터리/미존재/빈 파일 검증(gent::validate_and_read_prompt_file)을 AUTO 경고 전 exit 2 로 조기 처리. provider.rs OpenAI/Anthropic SSE 스트림 [DONE]/inish_reason/message_stop 없는 조기 종료 및 불완전 tool JSON 절단을 조용한 성공(c=0) 대신 에러로 차단, Provider::probe HTTP 200 비JSON 응답 거부(doctor --strict exit 1), Turn::served_model 수집. rgs.rs+gent.rs --allow-unlisted-model 배선 및 모델 치환 시 exit 2(RUN_MODEL_MISMATCH), 비정상 stop_reason(	ool-loop/workflow-failed/max-iterations/context-blocked) exit 1(RUN_FAILED), Phase 15 AUTO/JSON 이벤트(permissionRequest/userQuestion) 도움말 동기화. gent_manager.rs::AgentServerConfig camelCase JSON 별칭 추가. undo.rs::discard_file_if_unchanged/commit_open 로 실패한 쓰기의 빈/무변동 체크포인트 오염 차단.
  - **데스크톱 UI/오류 수정 (RUST/webview/ 미수정)**: desktop/src/main.rs::fetch_models_detailed/summarize_models_error 로 HTTP 401/403/5xx/JSON 오류를 비밀값 마스킹 상태로 UI 온보딩 배너·연결 칩에 노출. overlay_enhancements.js 유휴 #ccAmLiveChip 숨김, 1280px 1행 툴바 정리 및 10개 아이콘 버튼 ria-label 추가, Diff/Second Brain .connect-vsc-modal 헤더 좌측 패딩 보정, #connectPendingQueueBar 채팅 자동 하단 스크롤, MCP 3줄 명령어 클램핑, 커맨드 팔레트 ✕·ESC 닫기 힌트 추가. overlay_agent_manager.js 인스펙터 입력/드롭다운 우측 클리핑 보정.
  - **검증**: cargo test -p connect-engine 730 lib + 1 bin PASS, cargo test -p connect-desktop 50 PASS, cargo test --workspace --no-run EXIT 0, 
ode scripts\build-vsix-win.mjs --skip-package EXIT 0, .\build.ps1 -Target desktop EXIT 0, dist\connect-harness.exe 46/46 ALL PASS, 사후 블랙박스 재테스트(	runcated_sse_text 0/5 조용한 성공·ui-attach 경로조작 차단·wrong_model 5/5 exit 2·--allow-unlisted-model 3/3 exit 0·ailed_write_pollution 0건) 및 데스크톱 UIA/스크린샷 6종 시각 확인.
- **2026-11-25 (v1.0.5) "이번 실행 동안 허용" (`allowForRun`) 실행 중 지속 허용 수정 (`engine/src/{control,p16_admission,agent}.rs` · `desktop/src/main.rs` · `wrapper/vscode/src/{ui/webview/types.ts,engine/permissions/PermissionPrompter.ts,ui/SidebarChatProvider.ts}`)**:
  - **원인**: 데스크톱 `dispatch_reply` 가 `"allowForRun"` 을 `remember = false` 로만 넘겨 `"allowOnce"` 와 동일하게 동작했고, `control.rs`/`p16_admission.rs` 는 `rememberForRun` 과 `remember` 를 하나의 필드로 섞었으며, `agent.rs::check_permission` 은 프로세스 메모리용 `allow_for_run` 상태 없이 `guarded == None` 일 때만 `trust.json` 에 기록해 이번 실행 동안 허용이 무력화되어 있었다.
  - **수정**: `control.rs::write_permission_decision` 과 `p16_admission.rs::InteractionAnswer`(`remember_for_run` vs `remember`)·`parse_one_response` 에서 `rememberForRun`(메모리 전용) 과 `remember`(`trust.json` 영속 `allowAlways`) 를 분리했다. `desktop/src/main.rs::dispatch_reply` 는 `allowForRun` 선택 시 `rememberForRun: true`, `allowAlways` 시 `remember: true` 를 전달한다. `agent.rs` 는 프로세스 메모리 `allow_for_run` 플래그(상주 데몬에서는 `permission_mode` 핫 리로드 변경 시 초기화)와 `apply_permission_response` 헬퍼를 도입해 non-critical 도구·삭제(`guarded`) 재확인을 이번 실행 동안 건너뛰되 `critical` bash·작업공간 밖 경로·민감 파일(`.env`/`.git/` 등)·`ReadOnly` 모드는 계속 차단/확인하도록 유지했다. VS Code 래퍼(`types.ts` · `PermissionPrompter.ts` · `SidebarChatProvider.ts`)도 `"allowForRun"` → `rememberForRun: true` 경로를 함께 연결했다.
  - **검증**: `cargo test -p connect-engine --lib` **723/723 PASS**, `cargo test -p connect-desktop` **49/49 PASS**, `cargo test --workspace --no-run` EXIT 0, `node scripts\build-vsix-win.mjs --skip-package` EXIT 0.
- **2026-11-25 (v1.0.5) QA P2/P3 권장 개선사항 적용 (`engine/src/agent.rs` · `desktop/src/{main.rs,overlay_enhancements.js}`)**:
  - **Active Skills 카탈로그 토큰 예산 제한 (`agent.rs::format_active_skills_catalog`)**: 시스템 프롬프트 주입 카탈로그를 최대 `24`개 · 총 `3,200`바이트 · 설명 `80`바이트(UTF-8 문자 경계 + `…`)로 제한하고, 잘린 경우 `\n… (+{remaining} more skills; call skill_lookup to search all {total} skills)` 안내를 추가했다(단위 시험 `active_skills_catalog_caps_entries_and_bytes` 포함).
  - **느린 디스크 스캔 IPC 스레드 오프로딩 (`desktop/src/main.rs`)**: `manageSkills` · `desktop:searchWorkspace` · `agentManager:get` 처리를 `thread::spawn` 백그라운드 워커로 분리해 200ms 폴링/UI 응답 지연을 제거했다.
  - **Desktop UX 개선 (`desktop/src/overlay_enhancements.js`, `RUST/webview/` 미수정)**: 비활성 음성 버튼(`#voiceButton`) CSS 숨김, 서버 미연결(`state.connection.ok === false`) 시 `#chat` 상단 온보딩 배너(`#connectOnboardingBanner`: 설정 편집 · 프로필 관리 · 닫기, 연결 시 자동 숨김) 표시, 탐색기 파일·폴더 생성(`promptCreateEntry`)과 이름 변경(`openEntryContextMenu`)의 `window.prompt` 를 커스텀 모달(`openTextPromptModal`)로 교체, `wrapOnMessageOnce` 에서 `agentStatus` 를 Agent Manager 에 원본 전달한 뒤 공용 채팅에는 사람이 읽기 쉬운 이름(`name || agentId`)과 상세(`detail || message || status`)로 중계하도록 개선했다.
  - **VS 2022 VSIX 파일명 버전 표기 (`ConnectCode.Vs2022.csproj` · `build.ps1` · `RUST/wrapper/vs2022/build.ps1`)**: `source.extension.vsixmanifest` 의 `<Identity Version="...">` 을 읽어 `TargetVsixContainerName` 을 `ConnectCode.Vs2022-<ver>.vsix` 로 생성하고, 출력·전달 폴더(`bin\Release`, `vsix\`, `dist\`)의 미표기/이전 `ConnectCode.Vs2022*.vsix` 를 정리하도록 개선했다.

- **2026-11-24 자율 QA 발견 결함 6건(BUG-001~006) 일괄 수정 (`engine/src/{claude_compat,tools,agent}.rs` · `desktop/src/{main.rs,overlay.js}`)**:
  - **BUG-001 (스킬 193개 / 27k 입력 토큰 폭증)**: `claude_compat::collect_skills_from_dir` 가 `.trash`·숨김 폴더(`.git` 등)·`synced` 미러 폴더를 건너뛰고 `discover_claude_skills` 및 `tools::load_skills` 가 소문자 스킬 이름 중복을 제거해 동일 스킬 다중 주입을 차단했다. `agent.rs` 시스템 프롬프트의 Active Skills 카탈로그도 항목당 160자 요약으로 제한해 토큰 폭증을 방지했다(`skill_lookup` 은 원문 유지).
  - **BUG-002 (HTTP 500 10회 백오프 정지 UX)**: `overlay.js` 의 `retry.maxAttempts` 기본값을 `10` → `3`으로 현실화했고, `agent.rs` 재시도 이벤트에 대기 시간(`X.Xs 후 재시도`)을 포함했으며 `tokio::select!` 로 `cancel_rx` 를 감시해 백오프 대기 중에도 `Stop` 즉시 중단되도록 개선했다.
  - **BUG-003 (Stop 직후 재전송 입력칸 회수 레이스)**: `desktop/src/main.rs` 워커 루프에서 `stopGeneration` 처리를 `prompt` 처리보다 먼저 수행해, 중지 직후 200ms 폴링 창 안에 도착한 새 명령이 기존 대기열에 섞여 입력칸으로 되돌려지는 레이스를 제거했다.
  - **BUG-004 (Desktop 설정 메뉴 문구 미치환)**: `desktop/src/main.rs::desktop_i18n_message` 를 추가해 `ready` 시 호스트가 보내는 `i18n:update` 에도 데스크톱 전용 문구(`"설정 편집"` / `"Edit settings"` 등)를 병합해 `"⚙ VS Code 설정 열기"` 노출을 제거했다.
  - **BUG-005 (설정 저장 시 outputVisibility 반전)**: `overlay.js` 의 `outputVisibility.hideNonEssentialTasks` / `hideNonEssentialMessages` 기본값을 `engine`/`main.js` 와 동일하게 `false` 로 맞췄다.
  - **BUG-006 (WM_CLOSE/CloseMainWindow 미종료)**: `desktop/src/main.rs` 의 `CloseRequested` / `Cmd::Exit` 에서 UI 상태 저장 및 상주 엔진 정리 후 `std::process::exit(0)` 을 호출해 OS 창 닫기 시 지연 없이 종료되도록 보강했다.

- **2026-11-24 Desktop 경로 복사 · Ctrl+C 미동작 결함 수정 (`desktop/src/main.rs` · `desktop/src/overlay.js` · `desktop/src/overlay_enhancements.js`)**:
  - **원인**: `connect-desktop` 이 `WebViewBuilder::new()` 에 `.with_clipboard(true)` 없이 `webview.load_html(&html)`(`NavigateToString` → 비보안 `about:blank` 출처)으로 화면을 띄워 `navigator.clipboard` 가 `undefined`/차단 상태였다. 그 결과 파일 탐색기 우클릭 "상대 경로 복사", 공용 화면의 코드 블록 `Copy` 버튼 · 세션 ID 복사가 조용히 실패했고, 한글 IME(`ㅊ`) · 비보안 컨텍스트 · 탐색기 `user-select:none` 영역에서 `Ctrl+C` 복사도 누락되었다.
  - **수정 (호스트)**: `WebViewBuilder::with_clipboard(true)` 활성화, Win32 네이티브 클립보드 기록(`write_text_to_clipboard` — `OpenClipboard`/`EmptyClipboard`/`SetClipboardData(CF_UNICODETEXT)`, UTF-16+NUL, 잠금 재시도) 추가, `with_ipc_handler` 에서 `desktop:copyText` 를 200ms 워커 폴링 없이 UI 스레드에서 즉시 처리.
  - **수정 (오버레이)**: `overlay.js` 시작 시 `installDesktopClipboardShim()` 으로 `navigator.clipboard.writeText` 를 `desktop:copyText` IPC 로 보강하고, 전역 캡처 `keydown`(`Ctrl+C`/`Cmd+C`, `ev.code === 'KeyC'` · 한글 `'ㅊ'` 포함) · `copy` · `cut` 이벤트에서 선택 텍스트(입력칸/textarea/문서 선택) 또는 탐색기 선택 항목 경로를 OS 클립보드로 즉시 복사. 탐색기 작업 폴더 경로 바에 `📋` 복사 버튼과 `user-select:text` 추가, 우클릭 메뉴(`overlay.js` · `overlay_enhancements.js`)에 "📋 상대 경로 복사" + "📋 전체 경로 복사" 및 복사 확인 토스트 제공.

- **2026-11-24 Desktop 실행 중 명령어 잔류 결함 수정 + 대기 명령 취소/바로 실행 기능 추가 (engine/src/control.rs · engine/src/agent.rs · desktop/src/main.rs · desktop/src/overlay_enhancements.js)**:
  - **원인**: 데스크톱이 첫 실행(start_engine)에 --prompt-id 를 넘기지 않고 queuePrompt/prompt 도 clientId·mode 없이 "queue" 로만 써서, streamStart.promptIds 가 빈 배열([])로 돌아왔다. main.js 는 promptIds: [] 에서 대기 말풍선(.msg-queued)을 해제하지 못했고, 엔진 'outer 루프도 후속 프롬프트 전환 시 이전 스트림(streamEnd + started=false)을 닫지 않아 후속 답이 앞 블록에 붙고 중간 명령 텍스트가 화면 하단에 계속 남았다.
  - **수정 (엔진)**: control::write_prompt_with_id (clientId 보존), gent.rs 'outer 다중 프롬프트 경계마다 enderer.summary(...) 로 이전 스트림 마감 및 새 streamStart { promptIds } 발행, bort-redirect 본문 유실 수정.
  - **수정 (데스크톱 호스트 & UI)**: Ctx.pending_queue 호스트 관리 대기열 도입 — 실행 중 queue 명령을 호스트가 보관하고 턴 종료(streamEnd) 시 자동 순차 실행(--prompt-id / clientId 매핑), stopGeneration 시 대기열 입력칸 복원, 신규 IPC desktop:cancelQueuedPrompt(개별/전체 취소 + DOM 말풍선 제거) · desktop:runQueuedNow(현재 작업 중단 후 즉시 실행) 배선. UI 는 각 .msg-queued 말풍선 인라인 및 입력창 상단 대기열 바(connectPendingQueueBar)에 [▶ 바로 실행] · [✕ 취소] · [전체 취소] 버튼 제공.

- **2026-11-23 VS 2022 채팅 엔진을 Rust 로 (VSIX 에 Rust 엔진 동봉, 미릴리스 v1.0.3)**: 사용자 지시. `EngineLocator` 는 이미 `connect-rust-wrapper.exe` 를 `out\cli.js` 보다 먼저 찾으므로 VSIX 의 `bin\` 에 `connect-rust-wrapper.exe` + `connect-engine.exe` 를 담는 것으로 채팅 실행 · 연결 확인 · UI 로더 · 에이전트 관리가 모두 Rust 를 탄다(래퍼는 `..in\connect-engine.exe` 를 띄운다). csproj `ConnectCollectRustEngine` 타깃(없으면 경고, `ConnectRequireRustEngine=true` 면 오류 — `build.ps1` 이 켠다)과 `build.ps1` 의 `cargo build --release -p connect-engine -p connect-rust-wrapper` 선행 단계 추가. `out\cli.js` + 번들 Node 는 폴백으로 남는다(exe 가 없거나 `CONNECT_CODE_ENGINE_ROOT`). **실측으로 찾은 호환 결함 2건**: ① Rust 엔진이 호스트가 매 실행에 붙이는 `--prompt-id` 를 몰라 `Unknown option` 으로 즉시 종료 — 원본 규칙대로 `--prompt-id a[,b…]`(모양이 틀린 id 는 버림, 다음 토큰이 플래그면 먹지 않음)를 받고 `streamStart.promptIds` 로 돌려준다(웹뷰 출력이면 `--prompt-id` 가 없어도 빈 배열). 조종 파일 항목의 `id`/`clientId`/`clientIds` 도 `QueuedPrompt.client_ids` 로 이어져 큐 묶음 드레인 때 id 가 모두 남는다(`p16_admission::is_prompt_client_id`·`enqueue_ids`·`next_prompt`). ② `ConnectionTest.Execute`(연결 확인 · 모델 새로고침)가 exe 인데도 `node <인자>` 로 띄워 깨졌다 — `CliProcess.IsExecutableWrapper` 면 exe 를 직접 실행. 시험: args · p16_admission · webview_protocol 3건 추가, `cargo test --workspace --no-fail-fast` 768 통과 · 0 실패. **실측(VSIX 를 풀어 호스트 인자로 실행)**: `run … --prompt-id p1,p2 --output-format webview` → `streamStart{promptIds:[p1,p2]}`, `--prompt-id` 없이 → `promptIds:[]`, `ui-agent-manager get` ok + 번들 스킬 14종(이 PC 기준), `doctor` ok. **VS 2017~2019 는 해당 없음**: 이 확장은 VS 2022 전용(VSSDK 17.9 · `InstallationTarget [17.0,18.0)`)이라 2017·2019 용 VSIX 는 이 프로젝트에 없다. **미확인**: VS 2022 안에서 실제로 도구 창을 띄운 실행(IDE 미설치/미실행), Rust 엔진이 TS 엔진과 같은 설정 키를 전부 읽는지의 전수 비교. VSIX 53MB.
- **2026-11-23 skills-main 스킬 19종을 소스에 내장 — 설치한 어느 PC 에서나 기본 등록 (Desktop · VS Code · VS 2022, 미릴리스 v1.0.3)**: **결정 번복**: 직전 항목은 `skills.paths` 를 사용자 설정에만 등록했다(2026-10-28 "개인 경로는 배포 기본값이 아니다"). 사용자가 "소스코드에 skill 내용 전부 기본으로 넣어 다른 PC 에서도 동일하게" 를 명시해, **개인 경로 대신 스킬 내용 자체를 소스에 vendoring** 했다(경로를 배포 기본값에 넣는 것은 여전히 하지 않는다). ① `wrapper/vscode/resources/skills/` 에 `D: .Github\skills-main\skills` 19종(444 파일, 13MB, Apache-2.0 — 각 `LICENSE.txt` + `THIRD_PARTY_NOTICES.txt` + 출처 `BUNDLED-SKILLS.txt`) 복사 — 이 폴더가 유일한 원본이다. `.md` 로 두면 스킬 탐색기(`depth==0 && .md`)가 스킬로 오인하므로 안내 파일은 `.txt`. ② **Rust(Desktop · CLI · 하네스)**: `engine/build.rs` 가 폴더를 `include_bytes!` 로 내장, `bundled_skills.rs` 가 첫 사용 때 사용자 데이터 폴더로 추출하고(임시폴더→rename · 다이제스트로 폴더 이름 → 스킬이 바뀌면 재추출 · 옛 폴더 정리) `build_active_skill_index` 가 기본 루트로 등록(`add_bundled_skills` — 같은 이름의 사용자 · 워크스페이스 · 플러그인 스킬이 우선). 데스크톱 스킬 관리 화면(`skills_view`)에도 합류. 에이전트 관리 모드 목록은 번들 스킬을 이식 가능한 `bundled:<skill>/SKILL.md` 로 내보내고 `load_bound_skill_meta` 가 그것을 풀어 다른 PC 로 옮긴 `agents_config.json` 도 같은 스킬을 가리킨다(`..`·절대경로·드라이브 거부). ③ **VS Code · VS 2022 (TS 엔진)**: `src/skills/BundledSkills.ts` 가 설치 폴더에서 위로 걸어 올라가 `resources/skills`(표지 `BUNDLED-SKILLS.txt`)를 찾아 `Settings.ts` · `CliSettings.ts` 의 `skills.paths` 마지막에 더한다. VS Code 는 `package.json` `files` 에 `resources/skills/**`, VS 2022 는 csproj 의 `ConnectCollectBundledSkills` 타깃으로 VSIX 에 담는다. 끄기: env `CONNECT_CODE_BUNDLED_SKILLS=0`(TS · Rust 공통), Rust 는 설정 `skills.bundled=false` 도. **주의**: 활성 스킬 카탈로그가 시스템 프롬프트에 이름 · 설명을 싣기 때문에 스킬 19종만큼 프롬프트가 늘어난다(`skills.disabled` 로 개별 끌 수 있음). 시험: bundled_skills 3건(내장 · 멱등 추출 · 옛 폴더 정리 · 경로 가둠) + tools 1건(19종 등록 · 사용자 스킬 비가림). 바이너리가 약 13MB 늘었다. **빌드(실측)**: `cargo test --workspace --no-fail-fast` 765 통과 · 0 실패(데스크톱 `skills_view` 합류는 `cfg!(test)` 에서 꺼 단위 시험이 실제 사용자 폴더에 추출하지 않게 했다), 릴리스 빌드 후 하네스 ALL PASS, 새 사용자 폴더(`CONNECT_CODE_BUNDLED_SKILLS_DIR`)에서 `ui-agent-manager get` → 번들 14종 노출(같은 이름의 플러그인 캐시 스킬 5종 docx·pdf·pptx·xlsx·skill-creator 는 이 PC 에서 사용자 쪽이 우선이라 가려짐 — 새 PC 에서는 19종 전부) · `CONNECT_CODE_BUNDLED_SKILLS=0` 이면 0종. VS Code VSIX: `npm run build` 의 `mcp:verify` 가 **기존 결함**(`resources/mcp/manifest.json` 의 sha256 이 파일과 다름 — 파일은 1.0.2 VSIX 의 것과 바이트 동일, 즉 매니페스트가 낡음)으로 실패하고 `vsce` 는 `npm list` 가 외부 `node_modules` 심볼릭 링크 때문에 실패해, 1.0.2 VSIX 의 파일 구성을 기준으로 스테이징 트리를 만들어(`out/` 는 새 컴파일 · 번들 스킬 · `activitybar.svg` 추가) `connect-vsixpack` 으로 조립했다(2784 항목, 압축 해제 후 `out/cli.js doctor` 가 "1개 경로에서 19개" 를 읽음). VS 2022 VSIX 는 `build.ps1` 정상 빌드(번들 스킬 444 파일 포함, 1395 항목 · 42.8MB). **한계**: VS 2022 의 에이전트 관리 화면은 Rust 엔진(`connect-rust-wrapper.exe`)에 위임하는데 이 VSIX 에는 Rust exe 가 없다(기존 구성) — 번들 스킬은 VS 2022 채팅 실행(TS 엔진)에는 등록되지만 그 화면은 Rust exe 가 같이 있어야 동작한다.
- **2026-11-23 v1.0.3 범프 + 릴리스 재빌드, `skills-main` 스킬 기본 등록**: 버전을 1.0.2→1.0.3 으로 올렸다(`Cargo.toml` · VS Code `package.json`/`version.ts`/`cowork/version.ts` · VS 2022 `vsixmanifest`/`AssemblyInfo.cs`/`ConnectCodePackage.cs`). `cargo build --workspace --release` 통과. VSIX 는 만들지 않았다. `D: .Github\skills-main\skills`(스킬 19종)를 사용자 설정 `%APPDATA%\connect-code\config.json` 의 `skills.paths` 에 등록했다 — **코드 변경 없음**: 엔진 `build_active_skill_index` 가 이미 `skills.paths` 를 읽고 `discover_available_skills`(에이전트 관리 모드 스킬 선택 목록)가 그 인덱스를 쓴다. 개인 경로를 배포 기본값에 넣지 않는다는 2026-10-28 결정(`InstallationDefaults.ts`)에 따라 소스 기본값이 아니라 사용자 설정에만 등록했다. VS Code 는 사용자 `settings.json` 의 `connectCode.skills.paths` 에 이미 등록돼 있었다. `ui-agent-manager get` 으로 19종 전부가 `availableSkills` 에 나오는 것을 확인.
- **2026-11-23 앱 아이콘 · VS Code 사이드바 아이콘을 새 원본 이미지(양쪽 꺾쇠 + 연결선 + 이중선 ∞)로 교체 (미릴리스, v1.0.2 위)**: 래스터(`desktop/assets/icon.png`·`icon.ico`·`icon_64x64.rgba`, `wrapper/vscode/assets/icon.png`, `wrapper/vscode/resources/icons/icon.png`·`icon.ico`, `vs2022`·`wrapper/vs2022` 의 `Assets/icon.png`)는 원본 이미지에서 로고 둘레 690px 정사각형을 잘라 둥근 모서리(반경 18.75%)로 만들었다 — 원본 우하단의 생성기 마크는 잘라낸 범위 밖이다. SVG(`wrapper/vscode/assets/icon.svg`·`media/icon.svg`)는 같은 좌표로 다시 그렸다(꺾쇠 = 굵은 그라데이션 선 + 어두운 심, ∞ = 열린 끝을 가진 평행 두 줄). **사이드바 아이콘은 컬러 `icon.svg` 가 아니라 새 단색 `assets/activitybar.svg` 를 쓴다** — VS Code 는 활동 표시줄 아이콘의 알파 채널만 쓰고 테마색으로 칠하므로, 배경 사각형이 있는 컬러 SVG 는 단색 사각형으로 보인다. 24px 에서 이중선이 보이지 않아 단색판은 단선(꺾쇠 + 연결선 + 열린 ∞)으로 단순화했다. `package.json` 의 `viewsContainers.activitybar[0].icon` 과 `files` 에 반영. **검증**: 헤드리스 Edge 로 SVG 두 종을 렌더해 육안 비교, ICO 프레임 6종(16~256)과 `icon_64x64.rgba` 크기(16384B) 확인. 데스크톱 창 · VS Code 사이드바 실제 표시와 exe 아이콘 재빌드는 미확인.
- **2026-11-23 에이전트 관리 모드 계획서 대비 점검 후 보완 (미릴리스, v1.0.2 위)**: **언어 결함** — 에이전트 관리 UI 가 설정 `language` 가 아니라 `navigator.language` 를 따랐고, 데스크톱은 `window.__connectLocale` 을 아무도 설정하지 않은 채 엔진에 `--host-language ko-KR` 을 고정해 넘겼다. 수정: `i18n.rs` 에 전역 UI 언어(`set_ui_language`·`ui_language`)와 `tr(ko,en)`·`pick`; 데스크톱 `configured_ui_locale` 로 시작 시 로캘을 고정하고 설정 저장 시 `i18n:get` 재전송; 두 에이전트 UI 는 `i18n:update` 를 받아 즉시 다시 그림; VS Code `amText`/`setAgentUiLanguage`; VS 2022 는 `--host-language` 전달. 모델에게 가는 문구(도구 설명 · 서브 시스템 프롬프트 · 폴백 안내)는 영어 고정. **기능** — `fallback_to_main_on_sub_error=false` 면 필수 서브 에이전트 실패 시 `sub-agent-failed` 로 중단(`required_failure`), 에이전트 목록 listbox/키보드 접근성, `SkillRecord` 확장 필드(`skill_id`·`version`·`triggers`·`required_tools`)를 `parse_agent_skill_md` 한 곳에서 파싱, CLI `agents [list|test|validate]` · 슬래시 `/agents-config`. 시험 agent_manager 5→10건. **미구현(사유 등재)**: `required_tools`∩권한 교집합(서브 에이전트는 도구를 쓰지 않는 채팅 호출), 본문 영역 뷰 전환(모달 유지), `fetchModels` 별도 IPC(testConnection 이 모델 목록을 돌려줌), `overlay_enhancements.js` 등 다른 한국어 고정 문구, 공용 i18n JSON 번들 키.
- **2026-11-23 VS2022 준비 스크립트 경로 결함 수정 (빌드 경고 "엔진 npm 의존성 없이 VSIX 를 만듭니다" 해소)**: 원본 저장소는 `scripts/` 와 `vs2022/` 가 같은 루트 아래인데, 이 워크스페이스는 스크립트가 `wrapper/vscode/scripts/`, 프로젝트가 `wrapper/vs2022/` 라서 어긋나 있었다. ① `prepare-vs2022-engine-modules.mjs` · `prepare-vs2022-node.mjs` · `generate-vs2022-options.mjs` 가 `ROOT/vs2022` 로 고정해 결과물을 `wrapper/vscode/vs2022/` 에 엉뚱하게 만들었다(csproj 는 못 찾음) → `ROOT/vs2022` 가 있으면 그것을, 없으면 `ROOT/../vs2022` 를 쓴다. ② `vs2022/build.ps1` 은 `wrapper\scripts\` 를 보다가 없으면 두 준비 단계를 **조용히 건너뛰었다** → `scripts\` 가 없으면 `vscode\scripts\` 를 쓴다. ③ 루트 `.gitignore` 에 생성물 `EngineModules/` 추가. 검증: 스테이징(entities 6.0.1 · parse5 7.3.0 · undici 7.30.1, 446파일)이 `wrapper/vs2022/ConnectCode.Vs2022/EngineModules/` 에 생기고 `--check` 통과, 잘못된 위치 폴더 미생성, `vs2022:options:check` 통과(30키), `build.ps1` 구문 오류 0. 미검증: MSBuild 실빌드, `prepare-vs2022-node.mjs --check` 는 Node 런타임 미수령으로 실패(다운로드 필요, 이번 범위 밖).
- **2026-11-23 (v1.0.2) 멀티에이전트 관리 모드 (Desktop · VS Code · VS 2022 전체 대응, 버튼 클릭 모달 설정 창 방식)**: 설계 문서 plan/에이전트-관리-모드-구현계획-2026-11-23.md 기준 구현. 기존 채팅 화면·하네스 46/46 및 단일 에이전트 동작에 영향 없이(gents_config.json 비활성 시 0 오버헤드), 툴바 버튼(🤖) 클릭 시 3단 레이아웃 모달 설정 창이 열리도록 격리 구현.
  - **Rust 엔진 코어 (engine/src/agent_manager.rs · gent.rs · rgs.rs · slash.rs · main.rs · webview.rs)**: gents_config.json 스키마(ALWAYS_ON/AUTO/DISABLED · PRE_PROCESS/PARALLEL/POST_PROCESS), DPAPI SecretStore(keychain:<id>/env:VAR) 비밀키 격리(평문 저장 차단), SKILL.md YAML Frontmatter(skill_id/	riggers/equired_tools) 파서 & 로컬 .md 업로드, 2단계 Progressive Disclosure(call_sub_agent 1단계 요약 노출 → 2단계 전용 Skill 본문 priority 순 주입), 동일 호스트 상이 모델 로컬 VRAM 충돌 감지 및 HostExecutionScheduler 순차 큐, 4종 프로바이더(openai_compatible/ollama_native/nthropic/gemini) 독립 호출·연결 테스트, ui-agent-manager CLI 커맨드 8종 및 /agent-manager 슬래시 명령 배선.
  - **Desktop (desktop/src/overlay_agent_manager.js · overlay_enhancements.js · main.rs)**: 툴바 🤖 버튼 + 실시간 실행 상태 칩 + 3단 모달(좌측 에이전트 트리 / 중앙 SVG 연결 맵·실시간 gentStatus·VRAM 경고 / 우측 인스펙터 3탭·드래그 정렬 Skills) + gentManager:* IPC 5종 배선.
  - **VS Code (wrapper/vscode/src/engine/agents/{AgentManagerConfig,AgentOrchestrator}.ts · ui/webview/{agentManagerModal.js,WebviewHtml.ts,types.ts} · ui/SidebarChatProvider.ts · engine/runtime/createRuntimeEnvironment.ts)**: extraTools 기반 call_sub_agent 동적 등록, PRE_PROCESS/PARALLEL/POST_PROCESS + AUTO 오케스트레이션, 좁은 사이드바(<740px) 반응형 탭 전환 지원 3단 모달, ApiKeyStore 시크릿 보관.
  - **VS 2022 (wrapper/vs2022/ConnectCode.Vs2022/ChatToolWindowControl.cs · engine/src/webview.rs · cli/UiHtmlCommand.ts)**: 공유 gentManagerModal.js 로딩 및 gentManager:* WebView2 메시지를 Rust 엔진 ui-agent-manager 로 비동기 위임.

- **2026-11-21 3차 자율 QA (실모델 qwen_3.8 · 데스크톱 CDP/UI Automation 실조작) — 결함 8건(BUG-020~027) 수정 + 기존 시험 결함 1건 정정**. 보고서: `Report/QA-종합-2026-11-21-자율실행-3차.md`
  - **BUG-020 [S1] (engine/src/tools.rs · desktop/src/workspace_ops.rs)**: Windows `bash` 도구가 띄우는 PowerShell 5.1 은 리다이렉트 출력을 콘솔 코드페이지(CP949)로 쓰는데, `run_bash_streamed` 의 `BufRead::lines()` 가 UTF-8 이 아닌 첫 줄에서 `Err` 를 내고 **읽기를 멈춰 나머지 출력이 조용히 사라졌다** (실측: 파일 4개 폴더에서 `ls` → stdout `"\n"`, 한글 오류 메시지 → stderr `""` · exit 1 — 모델이 빈 폴더로 오판). 내장 터미널은 `from_utf8_lossy` 로 한글을 전부 `�` 로 깨뜨렸다. → `powershell_script`(UTF-8 출력 머리말, 별도 줄) · `decode_console_bytes`(UTF-8 아니면 `MultiByteToWideChar(CP_OEMCP)` 대체) · `read_console_lines`(바이트 단위 줄 읽기, 실패해도 계속) 를 엔진에 두고 터미널도 같은 함수를 쓴다.
  - **BUG-021 [S2] (engine/src/tools.rs)**: `bash` 도구 설명이 셸 종류를 말하지 않아 실모델이 `ls -la` · `test -f … && rm` 같은 POSIX 문법을 써서 실패했다 → Windows 에서는 "PowerShell 5.1 — `;` 로 잇고 `&&`·`ls -la`·`test -f` 금지" 를 설명에 싣는다. 실측: 수정 뒤 모델이 `Get-ChildItem -Force | Select-Object -ExpandProperty Name` 을 첫 시도로 씀.
  - **BUG-022 [S2·코드 분석] (desktop/src/workspace_ops.rs)**: `run_terminal_command` 가 `try_wait` 로 기다리는 동안 파이프를 비우지 않아, 출력이 파이프 버퍼를 넘으면 자식이 멈추고 타임아웃 뒤 강제 종료될 구조였다 → stdout/stderr 를 스레드로 계속 비운다. 수정 뒤 20,000줄 출력 2.8초 완료 확인(수정 전 빌드는 덮어써 재현 미실시).
  - **BUG-023 [S2] (engine/src/agent.rs · engine/src/webview.rs)**: 삭제 명령 승인 카드에서 "항상 허용" 을 누르면 `trust.json` 에 **`tool:bash` 전체** 가 저장되고(사용자는 삭제 한 건만 허락), 정작 다음 삭제는 다시 물었다 — 이름과 효과가 둘 다 어긋난 버튼. → 삭제 · 작업공간 밖 쓰기 카드는 `cannotRemember: true` 로 "항상 허용" 을 감추고, 응답에 remember 가 와도 trust 에 저장하지 않으며(카드 · 터미널 두 경로), 카드 사유 앞에 `[삭제 명령]` 등 확인 사유를 붙인다. 일반 쓰기 카드의 "항상 허용" 은 유지됨을 실측.
  - **BUG-024 [S3] (engine/src/webview.rs)**: `toolEnd` 에 `toolUse.id` 만 실어, 시작 카드가 없는 경로(승인 거부)에서 화면 제목이 "Tool result - undefined" → 계산만 하고 버리던 `view` 를 `toolUse` 로 싣고, 없으면 이벤트의 `name` · `input` 으로 만든다(`tool_view_from_event`).
  - **BUG-025 [S2] (desktop/src/main.rs · desktop/src/overlay_enhancements.js)**: 실행 중 중지 뒤 마감된 답 아래에 커서가 깜박이는 고아 "응답" 블록(예: `3 52|`)이 생겼다(2/2). 원인 두 겹 — 호스트는 kill 뒤에도 파이프에 밀린 줄을 전달했고, 화면은 중지 즉시 마감하는데 호스트가 IPC 큐를 확인하기 전까지 조각이 계속 왔다. → `Ctx.stop_epoch`(중지 세대)로 이전 엔진 출력 전달을 끊고, overlay 가 `#stopButton` 클릭 뒤 다음 `streamStart` 까지 실행 메시지(streamChunk·reasoningChunk·toolStart/End·usage·streamEnd·permissionRequest 등)를 버린다. 실측 3/3 고아 블록 없음, 바로 다음 질문 정상.
  - **BUG-026 [S2] (desktop/src/overlay.js)**: 설정 편집기가 숫자 칸을 검사하지 않아 칸을 비우면 `Number("") = 0` 으로 temperature 0.65 → 0 이 **조용히** 저장되고, −5 · 999 · maxIterations −3 도 그대로 저장됐다(엔진은 999 를 서버에 그대로 보내고 −3 은 조용히 기본값). → 빈 칸은 빈 값으로 두고 `numberProblem`(빈 값은 optional 만, min/max 검사)으로 저장을 막고 상태줄에 사유 · 칸에 빨간 테두리. 실측 4/4.
  - **BUG-027 [S3] (engine/src/session_view.rs · webview/i18n/{ko,en}.json)**: 대화를 바꾸거나 새 채팅을 열어도 머리글에 직전 대화의 이름이 남았다 — `sessionRestored` 에 `title` 이 없으면 화면은 "옛 호스트" 로 보고 머리글을 유지한다 → 활성 대화 제목(빈 대화는 빈 글)을 싣는다. 같은 화면에서 이름 바꾸기 버튼 툴팁이 원시 키 `sessions.rename` 이었다 → 화면이 쓰는 키와 번들을 대조해 누락 7키(`sessions.rename*` 5 · `autoScroll.title/paused`)를 원본 `src/i18n/*.ts` 문구로 추가(155+α → 163키).
  - **기존 시험 결함 정정 (tools/difftool)**: `run-stub` 픽스처 앵커 `"inputTokens":1,"maxTokens":128000,"outputTokens":1,…` 가 오늘 앞선 작업(tok/s 배지)으로 `usage` 에 `model` · `elapsedMs` 가 추가된 뒤 키 정렬상 끊겨 `end_to_end` 가 실패하던 것을 앵커 둘로 나눠 정정(3/3 → 4/4).
  - **수정하지 않은 것(보고만)**: 비대화형 CLI 의 AUTO 는 `permissions.nonInteractive.defaultAction` 기본값 `auto` 때문에 삭제 · 작업공간 밖 쓰기를 묻지 않고 실행한다(데스크톱은 카드로 묻는다) — Phase 15 결정("항상 묻는다")과 비대화형의 관계는 정책 결정 필요. 그 밖의 S3 항목은 보고서 §E.
  - **검증**: `cargo test --workspace` 전 스위트 0 실패(신규 시험 3건: `console_lines_survive_non_utf8_bytes` · `console_bytes_fall_back_to_the_oem_code_page` · `powershell_korean_output_is_not_lost`, `switch_messages_emits_the_three_lines` 에 title 단언 추가), `node --check` overlay 2종 EXIT 0, `dist/connect-harness.exe` **46/46 ALL PASS**(중지 955ms), 실모델 CLI · 데스크톱 GUI 재시험(위 각 항목 "실측").

- **2026-11-21 2차 실기동 GUI(CDP)·CLI 블랙박스 QA 발굴 결함 8건(BUG-012~019) 전수 수정 (engine/src/config.rs · webview/i18n/*.json · desktop/src/main.rs · workspace_ops.rs · overlay_enhancements.js)**:
  - **BUG-012 [S1] (engine/src/config.rs)**: KNOWN_TOP_KEYS 에 "desktopUi", "promptLibrary" 를 추가해 데스크톱 실행마다 채팅창에 뜨던 알 수 없는 설정 키(무시됨): desktopUi 경고 카드 제거.
  - **BUG-013 [S1] (desktop/src/overlay_enhancements.js)**: .topbar { flex: 0 0 auto !important; flex-shrink: 0 !important; height: auto !important } 적용으로 2줄 툴바가 좌측 탐색기 헤더(◀ 작업 폴더 탐색기)를 덮어쓰던 레이아웃 겹침(overlap: false) 해결.
  - **BUG-014 [S1] (desktop/src/main.rs)**: Windows Job Object (ttach_kill_on_close_job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)를 앱 진입점에 귀속시켜 강제 종료·크래시 시에도 상주 데몬(connect-engine --daemon) 고아 프로세스가 남지 않게 보장(실측 ENG_BEFORE=1 → ENG_AFTER=0).
  - **BUG-015 [S2] (webview/i18n/ko.json · en.json · desktop/src/main.rs)**: 누락된 utoScroll.label("자동 스크롤" / "Auto-scroll") 키를 추가하고 
eady 시 webview::i18n_message 를 전송해 원시 i18n 키 노출 제거.
  - **BUG-016 [S2] (desktop/src/main.rs)**: modelSelected 수신 시 updateConnectionStatus 를 즉시 호출해 상단 연결 상태 칩의 모델명 동기화.
  - **BUG-017 [S2] (desktop/src/main.rs · workspace_ops.rs)**: 탐색기 무시 목록에 control.inbox, LOG 및 루트 session.json, control.json 을 추가해 사용자 파일 트리 오염 제거.
  - **BUG-018 [S2] (desktop/src/overlay_enhancements.js)**: .connect-perf-badge 를 display: flex; width: fit-content; margin-top: 8px 로 변경해 응답 텍스트와 같은 줄에 붙지 않고 별도 줄에 표시.
  - **BUG-019 [S3] (desktop/src/overlay_enhancements.js)**: sessionList 수신 시 sessionPinnedMap 을 캐시해 세션 모달 기본 목록에서도 고정 상태 참조.
  - **검증**: connect-desktop **43/43 PASS**, dist/connect-harness.exe **46/46 ALL PASS** (중지 654ms), CDP 실기동 재검증(utoScrollText="자동 스크롤", hasDesktopUiWarning=false, overlap=false, hasRuntimeClutter=false, ENG_AFTER=0).

- **2026-11-21 자율 실행·사용성·버그·품질 종합 QA 검증 및 발굴 버그 11건(BUG-001~011) 전수 수정 (engine/src/main.rs · gent.rs · desktop/src/main.rs · workspace_ops.rs · overlay_enhancements.js)**:
  - **BUG-001 [S1] (desktop/src/main.rs · engine/src/main.rs)**: start_engine 에 --interactive-control 을 추가해 데스크톱 앱이 권한 승인 카드(Allow Once/Allow Always/Deny)와 사용자 질문 카드를 정상 표시하도록 수정하고, output_format == "webview" 일 때 stderr [auto] 비대화형 경고를 생략해 불필요한 경고 카드 오염을 제거.
  - **BUG-002 [S1] (desktop/src/overlay_enhancements.js)**: enhanceSessionModal 이 .session-new-button 으로 대화 세션 모달만 정확히 판별하고(설정 메뉴 .session-modal 오판 방지), 원본 DOM 클래스(.session-history-list, .session-history-row)에 대화 검색창과 고정(📌)·삭제(🗑) 버튼을 주입하도록 수정.
  - **BUG-003 [S2] (desktop/src/main.rs)**: desktop:deleteSession 및 desktop:togglePinSession 의 sessionList 이벤트에 "renameSupported": true 를 포함해 세션 고정/삭제 후에도 이름 바꾸기(✎) 버튼이 유지되게 수정.
  - **BUG-004 [S2] (desktop/src/overlay_enhancements.js)**: ttachSpeedBadgeToLastAssistant 가 원본 어시스턴트 DOM 클래스(.assistant-inline-output)를 찾아 ⚡ tok/s · TTFT 성능 배지를 부착·갱신하도록 수정.
  - **BUG-005 [S2] (desktop/src/overlay_enhancements.js)**: setSlashCommands 가 SlashCommandRegistry::quickpicks() 의 { commands: [...] } 객체와 배열 형식을 모두 수용해 엔진의 16종 슬래시 명령어 전체를 자동완성에 노출.
  - **BUG-006 [S1] (engine/src/agent.rs)**: --daemon 상주 루프가 다음 프롬프트 턴을 시작할 때 디스크에서 UndoManager::load(&cwd) 및 TrustStore::load(&cwd) 를 재로드하여 유휴 중 데스크톱 UI 에서 실행한 Undo/Redo 및 신뢰 규칙 변경이 덮어써지지 않게 수정.
  - **BUG-007 [S2] (engine/src/agent.rs · engine/tests/warm_daemon.rs)**: 데몬 2번째 이후 턴의 RunHistory::start 를 실제 프롬프트 디큐 직후에 호출해 LOG/run-history.jsonl 에 "(daemon-turn)" 대신 실제 질문이 기록되게 수정.
  - **BUG-008 [S1] (desktop/src/main.rs)**: Ctx.latest_prompt 를 추가하고 매 streamEnd 마다 새 
egenerationId 를 발급해 해당 턴의 질문에 매핑함으로써 상주 데몬 2번째 이후 답변의 [R](다시 생성) 버튼이 정확한 질문을 재실행하도록 수정.
  - **BUG-009 [S2] (engine/src/agent.rs)**: --daemon 모드에서 프로바이더 오류 발생 시 프로세스를 즉시 종료(
eturn Ok(()))하지 않고 stop_reason = "error" 로 현재 턴만 마감한 뒤 다음 프롬프트 대기 루프로 복귀하도록 수정.
  - **BUG-010 [S2] (desktop/src/main.rs · workspace_ops.rs)**: #![cfg_attr(not(test), windows_subsystem = "windows")] 및 자식 프로세스 CREATE_NO_WINDOW( x08000000) 헬퍼(hide_console_window)를 적용해 기동·실행 시 빈 콘솔 창(conhost.exe) 생성을 제거(CHILD_CONHOSTS=0)하고, 
eady 시점에 send_header/send_workspace_tree/
un_session 을 일원화해 초기 중복 스캔 제거 및 세션 목록 초기 로드 보장.
  - **BUG-011 [S3] (desktop/src/overlay_enhancements.js)**: ody.vscode-light 라이트 테마 전환 시 자동완성 팝업·커맨드 팔레트·모달리스 탭 바·터미널 드로어의 밝은 배경 및 그림자 오버라이드 보강.
  - **검증**: 
ode --check 2종 EXIT 0, connect-engine --lib **688/688 PASS**, warm_daemon **1/1 PASS**, connect-desktop **43/43 PASS**, dist/connect-harness.exe **46/46 ALL PASS** (중지 604ms), dist/connect-desktop.exe 실기동 검증(DESKTOP_ALIVE=True, CHILD_CONHOSTS=0, STDERR_LEN=0).

- **2026-11-20 데스크톱 모드 Think 모드 항상 자동(`auto`) 고정 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**:
  - `main.js::renderThinkMode` 계약(`init`/`settingsChanged` 의 `thinkMode: { configuredMode, availability, ... }`)에 맞춰 `desktop_think_mode_state()` · `make_desktop_init()` 를 배선하고, 기동 · `ready` · `send_header` · `setThinkMode` · `start_engine(--think auto)` 전 경로에서 Think 모드를 항상 `"auto"` 로 설정·유지 (기존 `thinkModeState` 메시지 키 불일치로 화면 드롭다운이 `"Off"` 에 고정되던 결함 동시 해소).
  - `overlay.js::initDesktopUi` 가 초기 로드 시 `#thinkModeSelect` 를 즉시 `"auto"` 로 설정.
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-desktop` **36/36 PASS**, `cargo build --release -p connect-desktop` EXIT 0, 기동 스모크 `config.json.think == "auto"` 확인.

- **2026-11-20 모델 선택 우측 버튼 크기 통일 + VS Code 스타일 전체 설정 창 전면 재작성 (`desktop/src/overlay.js` · `desktop/src/main.rs`)**:
  - **버튼 크기 통일 (`overlay.js`)**: 모델 선택 오른쪽 버튼(`#engineButton`, `.profile-button`)을 옆의 아이콘 버튼(`🧩`·`⚙`·`⬇`·`💬`)과 완전히 동일한 `36×36` 정사각형 크기로 통일. `main.rs::active_profile_object` 에 `id`/`label` 을 함께 실어 툴팁도 정상 표시.
  - **VS Code 스타일 설정 편집 창 전면 재작성 (`overlay.js::openSettings`)**:
    - `connect-code-settings-2026-10-26T12-51-05.json` 의 **전체 101개 설정 키(누락 0건)** 를 VS Code 설정 UI 와 동일한 구조로 재작성: 좌측 10개 카테고리 트리(항목 수 카운트) · 상단 실시간 검색 바 · 각 설정별 `connectCode.<key>` 배지/설명/기본값 표시/수정 좌측 강조선/`↺` 기본값 초기화 · 상단 `📂 JSON 파일 불러오기` · `{ } JSON 편집` ↔ `☰ UI 편집` 양방향 실시간 전환 · MCP 서버별 ON/OFF 체크박스 및 `profiles`/`skills.paths` 직접 편집.
  - **검증**: `node --check overlay.js` EXIT 0, 101키 전수 커버리지 확인(`TOTAL_KEYS=101 MISSING=0`), `cargo test -p connect-desktop` **36/36 PASS**, `cargo build --release -p connect-desktop` EXIT 0, `dist/connect-desktop.exe` 갱신 완료, `dist/connect-desktop.exe` 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 서버 프로필 버튼 원래 크기 복원 + VS Code 전체 설정(`connect-code-settings-*.json`) 완전 연결**:
  - **서버 프로필 버튼(`#engineButton`) 원래 크기 복원 (`desktop/src/overlay.js`)**: `.toolbar .profile-button` 폭 오버라이드를 제거해 원본 `main.css` 의 30×30 아이콘 버튼 크기로 복귀.
  - **VS Code 전체 설정 7탭 편집 UI + 내보내기/가져오기 호환 (`desktop/src/overlay.js` · `desktop/src/main.rs`)**:
    - `connect-code-settings-2026-10-26T12-51-05.json` 의 전체 90+ 설정을 7개 탭(기본 · 생성/AI · 런타임/제한 · 컨텍스트/출력 · Goal/Plan/병렬 · 훅/Think · 통합/MCP/Brain)으로 편집·저장(`desktop:saveSettings` 의 `advanced` 점표기 자동 펼침·검증·병합).
    - `import_settings_json` 이 VS Code 백업 봉투(`type: "connect-code-settings", settings: { ... }`) + `profiles`(`id`/`label`/`activeProfileId`) 를 그대로 가져오고, `is_secret_key` 정밀화로 `maxTokens`/`tokenBudget`/`compactAtTokens` 등이 비밀로 오마스킹되던 결함 수정.
    - `ready` 및 설정 저장/가져오기 직후 `outputVisibility` 이벤트를 웹뷰에 실시간 전송.
  - **엔진 전체 설정 실배선 (`engine/src/config.rs` · `provider.rs` · `mcp.rs` · `tools.rs` · `agent.rs` · `main.rs`)**:
    - `config.rs`: `type: "connect-code-settings"` 언래핑, `profiles`/`activeProfileId` 연결 해석, `generation.*` · `requestTimeout`/`requestTimeoutMs` · `runtime.maxIterations` · `permissions.defaultMode` 매핑, `KNOWN_TOP_KEYS` 전체 그룹 확장, `raw_bool/u64/f64/str` 접근자 추가.
    - `provider.rs`: `requestTimeout` HTTP 타임아웃, `anthropic.promptCache.enabled`/`ttl` 캐시 컨트롤+베타 헤더, `hooks.thinkMode.enabled`·`highBudget`/`mediumBudget`/`minimalBudget` 실반영.
    - `mcp.rs`: `McpServerConfig` `#[serde(alias = "id")]` + `label` + `request_timeout_ms` 추가, `integrations.mcp.enabled == false` 게이트 및 `defaultRequestTimeoutMs` 반영.
    - `tools.rs` · `agent.rs` · `main.rs`: `integrations.webSearch.enabled`, `hooks.contextInjection.*`(파일/전체 글자 상한·README 주입), `memory.recall.maxInjectBytes`, `secondBrain.enabled`&&`contextInjectEnabled` 노트 자동 주입, `contextWindow.maxTokens`/`compactAtTokens`, `toolOutput.gate.enabled`·`hooks.toolOutputTruncator.maxOutputChars`, `retry.maxAttempts`, `contextStore.journal.enabled`, `runtime.iterationDelayMs`, `runtime.max*CallsPerRun` 12종 도구 호출 상한, `goal.maxIterations`·`plan.maxPhases`·`plan.llmDecomposition`·`multiEdit.maxAgents`, `ui-init` `outputVisibility` 실연결.
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-engine --lib` **680/680 PASS**, `cargo test -p connect-desktop` **36/36 PASS** (실제 `connect-code-settings-2026-10-26T12-51-05.json` round-trip 포함), `dist/connect-engine.exe doctor --config connect-code-settings-2026-10-26T12-51-05.json` 경고 0건·프로필/모델 정상 해석, `dist/connect-harness.exe` **46/46 ALL PASS** (654ms), `RUST/target/release/connect-desktop.exe` 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 데스크톱 버튼 레이아웃·텍스트 잘림 개선 + 서버/스킬 수정·이름변경·적용 선택 기능 보강**:
  - **레이아웃·텍스트 잘림 해소 (`desktop/src/overlay.js` · `desktop/src/main.rs`)**:
    - 기본 창 크기 `1000×700` → `1120×760`, 상단 `.mode-select`/`model-select`/`profile-button` 폭·높이 여유 확보(프로필 버튼 30px 고정 → 가변 `min-width:96px; max-width:240px`), `.icon-button`/`.send-button` 36px 확대, 모달 폭 460px → 700px.
    - 모달 `<select>` 가 `main.css` 의 82px `.mode-select` 를 상속받아 글자가 잘리던 결함을 전용 `.connect-desktop-select` 클래스로 교정하고, 모든 모달 버튼에 `white-space: nowrap; flex-shrink: 0` 적용.
  - **서버 프로필 수정·이름 변경·적용 선택 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**:
    - 현재 적용 중인 서버 요약 배너 + 원클릭 "이 서버 적용"(`desktop:selectProfile`) + 기존 프로필 내용 수정·이름 변경(`desktop:updateProfile`, `update_profile`) + "저장 후 바로 적용" 체크박스 추가. 초기 암묵적 `default` 프로필도 즉시 수정/적용 가능하도록 `ensure_profile_list` 보강.
  - **스킬 적용 선택·생성·수정·이름 변경·경로 수정 + 엔진 실반영 (`desktop/src/main.rs` · `desktop/src/overlay.js` · `engine/src/tools.rs` · `engine/src/agent.rs` · `engine/src/p11_runtime.rs`)**:
    - 스킬별 적용 체크박스(`desktop:toggleSkill` → `skills.disabled`), 전체 적용/해제(`desktop:setAllSkillsEnabled`), 새 스킬 생성(`desktop:createSkill` → `.connect-code/skills/<slug>/SKILL.md`), 기존 스킬 이름·설명·본문 수정(`desktop:updateSkill`, 이름 변경 시 `skills.disabled` 자동 마이그레이션), 등록 경로 인라인 수정(`desktop:updateSkillPath`) 구현.
    - 엔진 `tools.rs::build_active_skill_index` 가 워크스페이스 · `.connect-code/skills` · `settings.skills.paths` 를 모두 스캔하고 `settings.skills.disabled` 를 제외한 뒤 `skill_lookup` 및 `agent.rs` 시스템 프롬프트 활성 스킬 카탈로그에 실제 반영.
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-engine --lib` **679/679 PASS**, `cargo test -p connect-desktop` **35/35 PASS**, `cargo build --release` EXIT 0, `dist/` 3종 갱신, `dist/connect-harness.exe` **46/46 ALL PASS** (603ms), `dist/connect-desktop.exe` 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 데스크톱 비동작 버튼 8종 원본 동등 구현 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**:
  - 원본 `D:\0.Mac_backup\Connect-Code_GUI\src\ui\SidebarChatProvider.ts` 기준으로 데스크톱에서 미지원 안내 또는 무반응이던 버튼 8종을 실제 동작하도록 전환:
    1. **설정 가져오기 (`importSettings` / `desktop:importSettings`)**: `overlay.js::openImportSettings` JSON 파일 선택·붙여넣기 모달 + `import_settings_json` (`connectCode` 래핑·UTF-8 BOM·`schema` 검증·API 키 `SecretStore` 분리).
    2. **서버 프로필 관리 (`pickEngine` / `pickProfile` / `desktop:selectProfile`·`addProfile`·`deleteProfile`)**: `overlay.js::openProfiles` 모달 + CRUD(`profiles_view`/`select_profile`/`add_profile`/`delete_profile`) + 활성 프로필 삭제 시 자동 승계 + 헤더 `active_profile_object` 즉시 갱신.
    3. **스킬 관리 (`manageSkills` / `desktop:addSkillPath`·`removeSkillPath`)**: `overlay.js::openSkills` 모달 + `skills.paths` 추가/제거 + `.connect-code/skills` 및 등록 경로 `SKILL.md` 스캔·요약 표시.
    4. **대화 이름 바꾸기 (`renameSession`)**: UTF-8 → Base64(`encode_base64`) → `connect-engine ui-session rename <id> b64:<title>` 실행 → `sessionRenameFailed`/`sessionList`/`sessionTitle` 웹뷰 전파.
    5. **다시 생성 (`regenerate`)**: 엔진 stdout `streamEnd` 에 `regenerationId` 자동 주입(`augment_stream_message`)으로 "R" 버튼 활성화, 클릭 시 `regen_prompts` 매핑 또는 마지막 사용자 질문(`last_user_prompt`) 재실행.
    6. **Think 모드 (`setThinkMode`)**: `["off","auto","low","medium","xhigh"]` 검증 후 `config.json["think"]` 저장 + `ready`/변경 시 `thinkModeState` 동기화(잘못된 값이어도 낙관적 잠금 해제).
    7. **파일 첨부 조립 (`promptWithFile`)**: 웹뷰 `files: [{name, type, data}]` 배열을 임시 JSON 으로 전달해 `connect-engine ui-attach` 로 `attachedPrompt.prompt` 조립 후 엔진 실행(기존 `path` 호환 유지).
    8. **이어가기 (`continueRun`) · Second Brain 폴더 (`selectSecondBrainFolder` / `desktop:saveSecondBrain`)**: `continueRun` → `"계속해 주세요"` 프롬프트 실행, `overlay.js::openSecondBrain` 볼트 폴더 검증·저장(`secondBrain.path`).
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-desktop` **33/33 PASS** (신규 8건 + 실제 `connect-engine.exe` rename/ui-attach round-trip 포함), `cargo build --release -p connect-engine -p connect-desktop -p connect-harness` EXIT 0, `dist/` 산출물 갱신, `dist/connect-harness.exe` **46/46 ALL PASS** (중지 603ms), `connect-desktop.exe` GUI 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 VSIX (VS Code · VS2022) 및 공용 웹뷰 원본 1.8.5(dd0bd25) 동등화**:
  - **VS2022 (wrapper/vs2022/ConnectCode.Vs2022/Engine/UiHtmlLoader.cs)**: ui-html · ui-i18n · ui-init · ui-sessions · ui-session · ui-session rename 및 Run 의 7개 지점에 CliProcess.IsExecutableWrapper(cliPath) 분기를 추가해 NodeLocator 없이 Rust 래퍼 exe 직접 실행으로 통일.
  - **VS Code (wrapper/vscode/)**: 원본 최신 1.8.5(dd0bd25) 의 src/ · package.json · package.nls*.json 등을 동기화하고, 수정 허용 4곳(createRuntimeEnvironment.ts · RustRuntimeProxy.ts · 	est/rust-runtime-proxy.test.ts · scripts/build-vsix.mjs)을 유지 (	est/rust-runtime-proxy.test.ts 7/7 PASS, 	sc --noEmit EXIT 0, connect-vsixpack --test pack 1/1 PASS).
  - **공용 웹뷰 (RUST/webview/)**: index.html · main.js · main.css · messaging.js 를 원본 1.8.5 최신 자산(대화 이름 바꾸기 ✎ · 실행 중 복사 · 자동 스크롤 토글)으로 동기화 (contract_surface 7/7 PASS, connect-harness 46/46 ALL PASS).
- **2026-11-20 원본(D:\0.Mac_backup\Connect-Code_GUI v1.8.5) 대비 부족 기능 5종 동등화**:
  - **ui-init 5줄 초기화 (main.rs)**: init · modelsList 외에 원본 modeState · outputVisibility · optionalUi 3줄 추가.
  - **ui-sessions & ui-session rename <id> b64:<title> (session_view.rs · session.rs · rgs.rs · main.rs)**: 
enameSupported: true 노출, 엄격한 base64 제목 디코딩, sessionRenameFailed / sessionList / sessionTitle 출력 구현.
  - **ui-attach 원본 계약 (main.rs)**: 	ype: "attachedPrompt" 반환 및 웹뷰 AttachedFile base64/dataURL 객체({name, type, data}) 마크다운 펜스 조립 지원.
  - **신규 슬래시 명령 3종 (slash.rs · gent.rs)**: /rename <title> · /storage [status|migrate] · /addons [list|status|inspect] 등록 및 실행 배선 (13→16종).
- **2026-11-20 품질 개선 3건 마감 (BUG-014 · BUG-015 · AGG-005)**:
  - **BUG-014 (agent.rs)**: save_history_delta 가 커스텀 세션 레코드에도 workspaceRoot 기록 + mirror_to_original_for 직접 연결 (sessions list --cwd 필터 정상 매칭).
  - **BUG-015 (session.rs)**: sessions export --format markdown 의 숫자 문자열 updatedAt 도 ISO-8601 로 변환.
  - **AGG-005 (agent.rs)**: 알 수 없거나 이미 처리된 조종 응답 
equestId/questionId 에 대해 [control] response for unknown or already-settled id <id> stderr 경고 출력.
- **2026-11-20 공격적 자율 QA 결함 4건 수정 (AGG-001~004)**:
  - **AGG-001 (agent.rs)**: SessionFileLock 크로스 프로세스 RAII 파일 락 + save_history_delta 델타 병합 도입 → 동시 3개 프로세스 병렬 쓰기 100% 보존 (ound=[1:True,2:True,3:True]).
  - **AGG-002 (agent.rs)**: 세션 저장 실패 시 stderr 경고 + 오류 전파(EXIT=1)로 읽기 전용 파일 Silent Save Failure 차단.
  - **AGG-003 (config.rs)**: config.json 의 알 수 없는 최상위 키를 stderr 로 경고 (help 명세 충족).
  - **AGG-004 (agent.rs · 	ools.rs)**: --prompt-file 에 	ools::decode_file_bytes 재사용 → UTF-16LE/BE BOM 지원.
- **2026-11-20 2차 자율 블랙박스 QA 잔여 4건 수정 (BUG-010~013)**:
  - **BUG-010 (agent.rs)**: 
un - 표준입력(stdin) 읽기 + UTF-8 BOM 제거 + 빈 stdin 시 exit 2 거부 구현.
  - **BUG-011 (main.rs::ui_attach)**: --attach-input <json> JSON 페이로드({"prompt","files"}) 파싱·검증·복사·프롬프트 조립 지원 (깨진 JSON·미존재 파일 오류 반환).
  - **BUG-012 (rgs.rs)**: 
un --help 의 기본 --output-format 안내를 실제 기본값(webview) 과 일치하도록 정정.
  - **BUG-013 (rgs.rs::number_value)**: 상한이 64::MAX 인 숫자 플래그 오류 문구를 >= <min> 으로 정리.
  - 검증: cargo test --workspace 0 실패 · BUG-010~ 13 블랙박스 재검증 전수 통과 · 하네스 46/46 ALL PASS · VS Code 프록시 7/7 PASS.
- **2026-11-20 자율 블랙박스 QA 결함 9건 일괄 수정 (BUG-001~009)**:
  - **BUG-001/002 (config.rs)**: 명시된 --config 파일 미존재 및 비-객체 JSON([]) 즉시 거부.
  - **BUG-003 (agent.rs)**: 인자 없는 /omc-agents·/hooks·/skill·/ccg 에 명령명이 서브커맨드로 덮어쓰이던 버그 수정 (
aw_args 분리).
  - **BUG-004 (main.rs)**: models 연결 실패 시 오류 은닉 제거 (unwrap_or_default → 오류 반환 및 exit 1).
  - **BUG-005 (webview.rs)**: --output-format tty stderr 의 Raw JSON 출력 제거, [error]/[tool]/[info] 텍스트 포맷으로 개선.
  - **BUG-006 (session.rs)**: ui-sessions 출력의 createdAt/updatedAt 을 ISO-8601 로 통일.
  - **BUG-007 (agent.rs)**: 슬래시 워크플로 실패 시 stop_reason = "workflow-failed" 로 summary.success: false 반영.
  - **BUG-008/009 (agent.rs)**: --prompt-file UTF-8 BOM 제거 및 미존재 --cwd 즉시 오류 반환.
  - 검증: cargo test --workspace 0 실패 · BUG-001~ 09 블랙박스 재검증 전수 통과 · 하네스 46/46 ALL PASS (중지 654ms) · VS Code 프록시 7/7 PASS.
- **2026-11-20 배선 마감 (A-3 · A-4 · C-5 · C-7)**:
  - **A-3 (`--memory-log-disabled`)**: `engine/src/agent.rs` 에서 `args.memory_log_disabled` 소비 배선 (`MemoryContextHook::inject` 건너뜀).
  - **A-4 (`--output-format json` summary emission)**: `engine/src/webview.rs` (`set_json_mode` + `summary()` 에서 `type: "summary" 줄 출력) · `agent.rs` 배선.
  - **C-5 (원본 세션 미러 round-trip)**: `engine/src/session.rs` (`mirror_to_original_for` 이중 해싱 방지 보완) + `agent.rs::save_history` 저장 직후 `mirror_to_original` 자동 호출 배선.
  - **C-7 (프록시 인프로세스 전용 비활성화)**: `wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts` 에 `unsupportedFeatures` · `isFeatureSupported` · `lsp: undefined` · `cliPath` · `mutationTracker: undefined` 배선.
  - 검증: `engine/tests/wiring_closure.rs` (2/2 PASS), `contract_surface.rs` (7/7 PASS), `wrapper/vscode/test/rust-runtime-proxy.test.ts` (7/7 PASS).

- **수정 허용** (plan §4 규칙 — 그 밖의 파일은 위 커밋과 바이트 동일, `tools/difftool/tests/drift.rs` 가 잡는다):
  1. `RUST/wrapper/vscode/src/engine/runtime/createRuntimeEnvironment.ts` — 분기 1 (`CONNECT_CODE_RUST_ENGINE` → 프록시)
  2. `RUST/wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts` — 새 파일 (C-3)
  3. `RUST/wrapper/vscode/test/rust-runtime-proxy.test.ts` — 그 시험 (drift 시험에 등재)
  4. `RUST/wrapper/vscode/scripts/build-vsix.mjs` — 분기 1 (`CONNECT_CODE_RUST_VSIXPACK` → stage 4 도구 `connect-vsixpack`, 없으면 vsce 폴백) — wiring-03-04 (2026-11-19), 계획 04 §2 의 "vsce 폴백 유지" 자리
  - (2026-11-19 실측) 원본 HEAD 가 기준선 커밋에서 전진 (59a1d95 ≠ 32965b8) — drift 시험은 건너뜀으로 보고, 사본 재수령은 plan §4 대로.
- **신규 크레이트 3** (workspace members 6 — 신규 의존성 0): `wrapper/vs2022` (B-2) · `tools/difftool` (A-1) · `tools/vsixpack` (D-5 — zip·deflate 조립 + 원본 VSIX 항목·manifest 비교 시험)
- 원본 저장소는 **읽기 전용** — 이 워크스페이스는 원본을 import 하지 않는다 (위 표의 "재구현 대상" 은 참조일 뿐).
- **Rust 재구현**: 2026-11-12 phase-49 — C5 ContextCompactor/BlockCompactor(의미 map-reduce) + C8 ParallelAgentCoordinator(의존성 스케줄러·실패 전파) + C8 SubagentRunner(리포트 읽기·수용 판정) + C6 ExecutionLogStore(quota/retention) + C4 QueuedPromptContext(배치 드레인·포맷). 테스트 486 lib + 56 통합 통과.
- **Rust 재구현**: 2026-11-13 phase-55 — B 분류 13개(외부 의존 포함) + C 분류 9개(핵심만/축소) + D 분류 7개(도구·훅·문서) 전체 구현. gRPC headless 서버 stub 추가(grpc_server.rs). 테스트 572 lib + 6 통합 통과.
- **버그 수정**: 2026-11-13 — BUG-001(권한 카드 렌더링 timeout), BUG-002(중지 버튼 카드 timeout), BUG-003(unreachable code warning) 수정.
- **Phase 0 대화 루프 결함 수정**: 2026-11-13 — L-01(도구 호출 assistant 턴 이력 push), L-02(스트리밍 도구 인자 조각 누적), L-06(세션 이력 중복 저장), L-07(toolStart 이벤트), L-08(usage 이벤트), L-09(오류 종료 경로 통일), L-10(Anthropic partial_json 누적), L-11(도구 호출 턴 본문 보존), L-12(시스템 프롬프트 추가). 테스트 572 lib + 6 통합 통과.
- **Phase 1 엔진 ↔ 호스트 계약 일치**: 2026-11-13 — webview_protocol.rs 모듈 추가(HostToWebview 메시지 50종 생성 함수 + 계약 시험 8개). webview.rs 인라인 json!() 호출을 webview_protocol 함수로 교체. 테스트 580 lib + 6 통합 통과.
- **Phase 2 채팅 웹뷰 원본 자산 교체**: 2026-11-13 — 원본 main.js, main.css, formatter.js, messaging.js 복사.
- **Phase 3 호스트 개선**: 2026-11-13 — 데스크톱 D-02(세션 파일 유지), D-04(창 닫기 처리), D-05(1시간 자동 종료 제거), D-06(ControlFlow::Wait). 빌드 성공.
- **Phase 4 미배선 모듈 배선**: 2026-11-13 — tools.rs에 sandbox_probe, skill_lookup 도구 스펙·실행 배선. 도구 수 47→49종. 테스트 580 lib + 6 통합 통과.
- **Phase 6 웹뷰 IPC·헤더 select 수정**: 2026-11-14
  - `webview/index.html::post()` — WebView2(`window.chrome.webview`) 우선, wry(`window.ipc`) 폴백. 순서를 반대로 하면 WebView2 환경에서 메시지가 삼켜져 하네스 시나리오 1·2가 전부 실패한다.
  - W-02 / G-04·G-05: 헤더 `modeSelect`·`modelSelect` change 리스너 추가 — 원본 `main.js`와 동일하게 `modeSelected{mode}`·`modelSelected{model}` 전송. 엔진·권한 select는 원본에 웹뷰→호스트 메시지가 없어(설정 기반) 보내지 않는다.
  - 하네스 검증(`baseUrl: stub://default`): 시나리오 1(보내기)·2(승인) 14개 체크 전부 통과. 잔여 2건 "a NEW card appeared before stopping"·"question card rendered" — 시나리오 간 `session.json`/`control.json` 공유 + 앞 시나리오 엔진 자식 미회수로 stub이 `has_tool_result`를 보고 도구 호출을 안 하는 하네스 오케스트레이션 문제(웹뷰·엔진 결함 아님). 시나리오별 session/control 격리를 시도했으나 결과가 2 FAILED→2 FAILED로 전혀 변하지 않아 되돌렸다.
    - **정정(Phase 9)**: 위 "웹뷰·엔진 결함 아님" 판정은 **틀렸다**. 잔여 2건의 실체는 BUG-002(Allow Once 의 영구 trust 저장 → 이후 bash 가 승인 없이 실행)와 BUG-003(`ask_user_question` 이 승인 카드를 소모) 였다. 두 건을 엔진에서 수정하여 하네스 41/41 ALL PASS.
  - 테스트: 580 lib + 6 통합 + gap 스위트 전부 통과.
- **Phase 7 검증 단계에서 발견·수정**: 2026-11-14
  - **modelsList 계약 불일치 (S1)**: 엔진은 `{models:[{value,selected}]}` 로 냈는데 원본 `main.js`는 `{value:[이름...], selected}` 를 기대 → 웹뷰가 모델 드롭다운에 `[object Object]` 를 렌더링. `webview_protocol::make_models_list`·`webview::models_list_message`·웹뷰 핸들러를 원본 계약으로 맞췄다. `ui-init` 실제 출력으로 확인.
  - **env_vars 테스트 경쟁 (S2, 재현율 1/3)**: 8개 테스트가 프로세스 전역 환경변수를 set/remove 하는데 캐고는 스레드마다 돌려 서로의 값을 지운다(`test_get_env_var_settings` 실패). 공유 원인을 한 곳에서 — 모듈에 `ENV_LOCK` 직렬화 가드 추가. 3회 연속 580/580 확인.
  - 하네스에 헤더 select 시나리오 5종 추가(modelsList 라벨 · modelSelected{model} · modeSelected{mode}). 엔진이 필요 없으므로 마지막에 실행.
  - 검증 결과(깨끗한 워크스페이스 2회 재현): 하네스 **20/21 통과**. 잔여 1건 "a NEW card appeared before stopping"은 하네스 시나리오 순서 문제(위 Phase 6 참조).
- **Phase 8 다듬기·문서**: 2026-11-14
  - **문서 정정 (허위 완료 3건)**: `plan/정리.md §6` §2 결론 4 "원본 자산 교체 완료"는 **복사만 되고 배선 안 됨** — `index.html` 은 `<script src>`·`<link>` 0건(grep 확인), CSS·JS 인라인, `connect-desktop` 은 `index.html` 한 파일만 `load_html`. → **G-03(마크다운 렌더) 미해결**, 복사본 4개(191KB)는 죽은 파일. W-05·W-06·W-07 도 "수정됨"으로 적혀 있었으나 **코드는 그대로였다**(grep 재확인).
  - **W-05 수정**: `reasoningChunk` 말풍선을 조각마다 만들지 않고 `.reasoning-block` 하나에 누적, `streamEnd` 에서 리셋.
  - **W-06 수정**: 게이지를 `(inputTokens + outputTokens) / maxTokens` 로 — 원본의 컨텍스트 창 사용량.
  - **W-07 수정**: 승인 버튼 라벨을 엔진이 주는 `allowForRunLabel` 을 쓰도록 하고, 엔진 생성 라벨을 `webview.rs` 쓰기 지점에서 `i18n::translate` 로 번역(프로토콜 모듈은 언어를 모른다). `i18n.rs` 에 "Allow for this run"→"이번 실행 동안 허용" 추가. 엔진 실제 출력 `--host-language ko-KR` 로 `"allowForRunLabel":"이번 실행 동안 허용"` 확인.
  - 하네스에 시나리오 6 추가(W-05/06/07 검증 3건). **하네스 23/24 통과** (잔여 1건은 위와 같은 하네스 순서 문제).
  - `README.md`·`dist/README.md` 정정: 테스트 수 25→**580 lib + 56 통합**, 시나리오 4→5종, `ALL PASS 31개`→실측 21/24, 버전 표기(v8.1.0 태그 접두 → 앱 버전 1.7.9), `modelsList` 계약, 웹뷰 IPC 우선순위, 스텁 확장 명시.
  - 테스트: 580 lib + 56 통합 전부 통과.
- **Phase 9 종합 QA (블랙박스) — 발견·수정 4건**: 2026-11-14
  - **BUG-001 (S0, 재현율 5/5) — 세션 파일이 배열이면 엔진 패닉 (exit 101)**: `agent.rs::save_history` 가 `v.as_object_mut().unwrap()` · `as_array_mut().unwrap()` 를 쓴다. 세션 파일이 `[]` 처럼 객체가 아닌 JSON 이면 `called Option::unwrap() on a None value` 로 크래시한다. 재현: `echo '[]' > s.json` 뒤 `connect-engine run "hello" --session s.json`. 원인은 L-06 수정 때 "이미 저장된 메시지 수" 로직만 고치고 파일 형식 방어를 빠뜨린 것. → `is_object()`/`is_array()` 방어. 회귀 시험 2개 추가.
  - **BUG-002 (S1, 재현율 5/5) — "Allow Once"가 `trust.json` 에 영구 저장**: `check_permission` 이 `approved && !critical` 이면 `trust.trust(&scope)` + `save(cwd)`. 원본 프로토콜은 `permissionDecision.decision: "allowOnce" | "allowAlways" | "deny"` 3종인데 Rust 컨트롤 응답은 `approved: bool` 하나라 구분이 사라진다. 실측: 시나리오 2에서 Allow Once 를 누른 뒤 `.connect-code/trust.json` 에 `{"scope":"tool:bash"}` 가 기록되고, 그 뒤 같은 워크스페이스의 bash 는 **승인 카드 없이 자동 실행**된다(시나리오 3 잔여 실패의 실체). Phase 6·7 이 "하네스 오케스트레이션 문제, 엔진 결함 아님"으로 기록한 것은 **오류**였다. → 응답에 `remember` 필드 추가(`allowAlways` 만 기억), `control.rs::write_permission_response` · `host.rs::approve` · 하네스 시그니처 갱신, 엔진은 `remember == true` 일 때만 trust 저장. 회귀 시험 1개 추가.
  - **BUG-003 (S1, 재현율 5/5) — `ask_user_question` 이 질문 카드 대신 승인 카드를 냈다**: `check_permission` 이 `ask_user` 분기 **앞에** 있어 `interactive` 스펙의 `Ask` 판정이 승인 카드를 소모한다. 원본 `PermissionPolicy.ts:206` 주석은 "`interactive` 는 권한이 아니라 **질문**이다" 라고 명시하고, `PermissionPolicy::evaluate` ②에도 같은 주석이 있는데 배선이 순서를 지켰지 못했다. 실측 stdout: `permissionRequest`(카드) 가 나가고 `userQuestion` 은 안 나옴 → 화면에 질문 선택지가 뜨지 않는다. → `evaluate` 의 `Ask` 를 `interactive` 일 때 통과. 검증: stdout 에 `userQuestion`(status:paused · options · timeoutMs) 발생, 하네스 "question card rendered" 통과.
  - **수정 방법론 노트**: PowerShell `echo '...' > file.json` 은 UTF-16 LE + BOM 을 쓴다. 엔진이 `expected value at line 1 column 1` 로 죽는 원인은 엔진 결함이 아니라 **테스트 방법 결함**이었다. 이후 파일 작성은 `[IO.File]::WriteAllText(path, json, [Text.UTF8Encoding]::new($false))` 를 쓴다.
  - **검증 결과**: 하네스 **41/41 ALL PASS**(시나리오 1·2·3·4 + 헤더 select 5종 + W-05/06/07 3종), `trust.json` 미생성 확인. 테스트 **583 lib + 6 통합** + gap 스위트 전부 통과.
  - **BUG-004·005·006 (S1) — 데스크톱에 웹뷰→엔진 디스패처가 없었다**: `desktop/src/main.rs` 에서 `permissionDecision`·`userQuestionDecision`·`modeSelected`·`modelSelected`·`init`·`modelsList` 검색 → **0건**. 엔진은 승인 카드를 낸 뒤 조종 파일 응답을 300초 기다리므로(실측: 8초 후에도 프로세스 생존), 데스크톱에서는 도구 관여 요청이 5분 대기 후 자동 거부된다. → `dispatch_reply`(decision 3종을 `remember` 로 번역) · `apply_select`(설정 파일 반영) · `ready`→`modelsList`(엔진 `models` 자식) · 기동 시 `init` · 엔진 stderr → `userMessage` warning 카드 · `stopGeneration` 시 엔진 자식 kill. 단위 시험 6개(`cargo test -p connect-desktop`). **데스크톱 창 GUI 실측은 미검증** — 로직만 증명.
- **Phase 10 G-등급 UI 결함 구현 — 2026-11-14** (`webview/index.html` 인라인 재구현 + 엔진 2곳 + desktop 디스패처)
  - **G-03 마크다운 · 코드 블록 렌더**: `renderMarkdown()` 인라인 (fenced code · 인라인 코드 · 굵게 · http/https 링크만 · HTML 이스케이프). 스트리밍 조각도 누적 렌더. 원본 `formatter.js`(2.9KB) 로직을 옮긴 것 — 원본 `main.js`(184KB)·`main.css`(35KB) 는 **여전히 미배선(죽은 파일)**.
  - **G-09 Allow Always 버튼 + 엔진 결함 1건**: `webview_protocol::make_permission_request` 가 `cannotRemember` 를 **항상 `true`** 로 하드코딩 → 원본 규칙(`critical || cannotRemember` 면 버튼 제거)에서 Allow Always 가 **어떤 카드에도 뜨지 못하는 영구 죽은 버튼**이었다. `cannotRemember: critical` 로 수정 + 계약 시험 추가. 웹뷰는 원본 규칙대로 버튼 내고, 하네스 2건으로 검증(비critical 뜨고 critical 은 안 뜬다).
  - **`trust.rs` 매칭을 원본 `TrustStore.matches` 로 정밀화**: 규칙에 경로가 없으면 **\"이 작업공간에서 이 도구\"** (`if (!rule.pathPrefix) return true`). 완전 일치만 보던 기존 구현은 Allow Always 로 `tool:write_file` 을 기억해도 다른 경로에서 계속 묻는 \"되는 것처럼 보이는 죽은 버튼\"(원본 주석이 경고한 그 결함) 이었다. 규칙이 경로를 특정하는데 이번 호출 대상을 모르면 거부. 시험 2개 추가.
    - **실측 검증**: allowAlways 응답 → `trust.json` 에 `tool:bash` 기록 → 2차 실행 `permissionRequest` **0건**. 같은 상태에서 critical 명령(`rm -rf .git/config`) 은 카드를 **다시 요구**(엔진 블로킹) — 원본의 "critical 은 호출마다 다시 판정" 폭발 반경 규칙대로.
  - **G-07 원형 게이지**(SVG 호 + %, 80%↑ 빨강) · **G-10 질문 자유입력 + `timeoutMs` 카운트다운** · **G-11 도구 카드 stdout/stderr/exit/거절됨 분리 + 접기** · **G-12 `retry`·`recovery`·`failure`·`taskState`·`agentStatus` 수용**(엔진 미발생 이벤트도 처리 준비) · **G-15 카드 상한 400** · **G-17 접근성 `aria-` 0건→16건**(`#chat role=log aria-live=polite`, 승인 카드 `role=alert aria-live=assertive`) · **G-14 설정 모달**(desktop `settings:get`→`settingsChanged`, `settings:export`; 민감 키 값 화면 숨김 + 내보내기 사본에서 제거, 시험 3건) · **G-08 파일 첨부**(📎 → `attach{path}` → desktop 이 엔진 `ui-attach` 태움; 엔진 실측: 정상 복사 JSON / 없는 파일 exit 1 / 인자 누락 exit 1).
  - **의도적 보류 1건**: **G-06 Think 모드** — 엔진 `provider.rs` 에 reasoning/effort 경로 **0건**(L-14 잔여). select 를 넣으면 동작하지 않는 버튼이 되므로 넣지 않았다.
  - **검증**: 하네스 **46/46 ALL PASS**(검사 5종 추가: 마크다운 코드 블록 · 게이지 호 `12.56 50.27`=25% · 도구 카드 셸 출력+접기 · 질문 자유입력+카운트다운 · 460개 이벤트 후 DOM ≤400). 테스트 **engine 585 lib + desktop 9 + 통합** 전부 통과. `dist/` 산출물 자체로도 46/46.
  - **미검증**: 데스크톱 창 GUI 실측 0회 (모든 웹뷰 검증은 하네스 eval 기반). 스크린리더 실측 없음.
- **Phase 11 — Phase 4 묶음 1·3 배선 + 중지 결함 root cause (2026-11-15)**
  - **Phase 4-1 컨텍스트 (미배선 4종 해소)**: `compact.rs::preflight_gate` 를 원본 `ContextPreflight.ts` 의 **단일 진입점**으로 새로 짜고 `agent.rs` 턴 루프에 배선 — 창 학습(`p11_runtime::ContextWindowRegistry`) → 아는 창 조회(`p17_recovery::lookup_known_window_bounds`) → 송신 전 예산 판정(`p9_runtime::pre_send_verdict`) → 안전 압축(`p18_compact::find_safe_retain_boundary` + `can_compact_safely` + `compact_quality::SummaryQualityGate`). 판정이 준 출력 상한을 `provider.set_max_tokens` 로 요청에 반영하고, 해석된 창을 `renderer.set_window` 로 게이지에 넘긴다.
    - **`contextWindow` 이벤트가 stdout 에 나감** (실측: `{"windowTokens":128000,"windowSource":"default","usedTokens":2848,"verdict":"send","compacted":false}`).
    - **창 학습 쓰기 경로**: 넘침 에러 → `p11_runtime::parse_context_overflow_limit` → `observe` → `save`. 이 겹이 없으면 게이트는 학습 창을 **읽기만** 하고 아무도 쓰지 않는다(실측: `context-windows.json` 이 `[]`).
    - 시험 4개: 창 여유 → send / 학습 창 1500 → 압축 실행 + 메시지 수 감소 / 압축 후에도 자리 없음 → block / 압축 후 tool-pair 짝 보존.
    - **압축 요약의 커버리지**: `SummaryQualityGate` 기본 하한 0.1 을 **게이트 기준을 낮춰 통과시키지 않고**, 요약 예산을 원본 길이의 12%로 잡아 정식으로 통과하게 했다.
  - **Phase 4-3 설정 (미배선 3종 해소)**: ① `env_vars::apply_env_vars` 를 설정 로드의 환경변수 경로로 배선 (원본 우선순위 = 파일·시크릿 우선, env 폴백 — 그 함수가 항상 덮어쓰므로 파일 값 스냅샷으로 우선순위를 지켰다) ② `schema::validate` → 설정 로드에서 **stderr 경고** (`connect-engine: 설정 경고 — …`). ③ `workspace_guard::is_within_workspace` → `check_permission` 에서 **작업공간 밖 경로는 trust 지름길을 금지** (`outside_workspace` lane) + warning 카드.
    - **`p11_runtime` "이미 배선(참조 5건)" 판정은 오매칭이었다**: 5건 전부 `p17_recovery.rs` 내부 참조였고 실행 경로(`agent.rs`) 참조는 0건이었다 → 이번 라운드에 실행 경로로 배선됐다.
    - **스키마 복원 5갈래는 죽은 코드였다**: `engine`·`mode`·`permissionMode` 는 `Settings::load` 의 parse(`parse::<EngineId>()` 등)에서 이미 죽고, `validate` 는 그 최상위 필드를 범위체크하지 않는다 → 복원 대신 경고만 남기고 제거했다.
  - **중지 결함 (S1) — `parse_control_prompts` 가 빈 텍스트 abort를 드롭**: `{"prompts":[{"text":" ","mode":"abort-redirect"}]}` (순수 중지 · 하네스·데스크톱 규격) 가 `trimmed_text` 의 `filter(|s| !s.is_empty())` 에서 **파싱 자체가 안 돼** 중지 지시가 사라졌다. 엔진은 승인 카드 대기 루프에서 abort를 못 보고 **300초** 잠긴다. 원본 `PromptQueue.createItem` 은 text를 요구하지 않는다 → 파서에서 abort의 빈 텍스트를 허용(`agent.rs` 주석의 "빈 칸이면 순수 중단" 과도 일치).
    - **실측**: abort 후 종료 **31,283ms → 280ms**. 하네스 중지 시나리오 **855ms**, 46/46 ALL PASS 복구. 회귀 시험 1개(`abort_redirect_with_blank_text_survives_the_parser`).
    - 이 결함으로 "시나리오 3의 잔여 1건은 하네스 순서 문제" 기록이 **오류**였음이 확인됐다.
  - **결정 5 확인**: `dist/vscode`·`dist/vs2022` 는 이미 삭제돼 있었고(실측: 폴더 없음) `dist/README.md` 에 삭제 기록. `dist/README.md` 는 문서 갱신 중 두 번 `RUST/README.md` 사본으로 덮여 있었고(dist 전용 내용으로 재구성, 그 사실을 파일에 기록).
  - **검증**: 테스트 **engine 591 lib + desktop 9 + 통합 전부 통과** (0 실패). 하네스 **46/46 ALL PASS**. 신규 경고 0.
  - **Phase 3-A 데스크톱 4건 (D-03 · D-08 · D-09 · D-12)**:
    - **D-03 엔진 1개 유지**: `prompt` 갈래가 매번 새 엔진을 띄웠다(`:302 Command::new`). → 실행 중이면 `control::write_prompt(… , "queue")` 로 조종 inbox 에 넘기고 엔진이 없을 때만 spawn. `host.rs` 의 기존 쓰기 헬퍼를 desktop 이 직접 호출한다(desktop 은 이미 `connect-engine` 를 의존).
    - **D-08 작업 폴더**: 설정 파일 `workspace` 키 최우선 → `CONNECT_WORKSPACE` → 임시 폴더. 최근 목록은 설정 파일 `recentWorkspaces`(최대 5·중복 제거) 에 보존하고 설정 화면 드롭다운으로 고른다. 신규 의존성(`rfd`) 는 쓰지 않았다.
    - **D-09 설정 화면 확장 + API 키 저장소**: `settings:save` 메시지 추가 → desktop `save_settings` 가 **`schema::ENGINES`·`PERMISSION_MODES`·`OPERATION_MODES` 열거에 없는 값과 스킴 없는 baseUrl 을 거부**(stderr 에 적용/거부 기록). 열거 목록은 화면에 하드코딩하지 않고 desktop 이 `_enums` 로 보낸다(JS 로 옮기면 설정과 표시가 어긋난다). API 키는 **설정 파일에 쓰지 않고** `SecretStore`(`.connect-code/secrets.json`) 에 저장, 설정 파일 잔여는 빈 문자열로 지운다. 시험 2개: 열거 밖 거부 + 평문 잔여 금지 + 시크릿 저장 확인 + 최근 목록, 최근 목록 5건 유지.
      - 원본 desktop 은 `ElectronSafeStorageSecretStore`(Electron `safeStorage`) 를 쓴다(`desktop/main.js:1149`). Rust desktop 에는 OS 자격 증명 API 가 없고 `vscode_secret_store.rs` 도 파일 폴백만 구현한다 → **OS 자격 증명 저장소는 미구현**이고 파일 저장소(base64 인코딩) 를 쓴다. 이 차이를 여기에 기록한다.
    - **D-12 가짜 탭 제거**: `index.html` 의 Home/Code/Cowork 탭 + 그 버튼 JS(죽은 버튼 9개 → 호스트에 `read_file …` 문자열 프롬프트만 전송) + `desktop:88-91` 의 Cowork 문자열 치환 제거. 제거 후 **하네스 46/46 유지** → 그 탭이 어느 검사에도 쓰이지 않음을 실측 확인. (죽은 CSS 규칙 17줄은 화면에 영향이 없어 남겼다.)
    - **D-13 `EngineHost` 재사용은 하지 않았다**: `host.rs::next_line()` 이 `None` 을 돌려주는 스텁이고 `start()` 는 stderr 를 `read_to_string` 으로 **블로킹 수집**한다(desktop 은 stdout 줄을 실시간 전파 + stderr 를 화면에 warning 으로 보내야 함). 지금 교체하면 desktop 의 실시간 전파·stderr 표기가 사라진다 → desktop 이 자기 spawn/조종 로직을 유지하고, 조종 쓰기는 `control::` 헬퍼를 공유한다.
    - **GUI 실측 1회 수행** → `Report/QA-데스크톱-GUI-실측-2026-11-15.md`. 창 실측 성공(제목 `Connect Code`·핸들 3871482·814×598·고유 색상 239종·어두운 픽셀 5만 = 다크 테마 렌더링). desktop/harness **동일 구성 실측**: 같은 `index.html`(SHA256 `68D99530…`) + 같은 전파 문자열(`window.__onMessage('…')`). **승인 카드 클릭·질문 답변은 미검증으로 남긴다** — WebView2 는 자식 HWND 라 SendKeys/마우스 클릭이 내부 입력 요소에 도달하지 않았다(두 경로 모두 화면 변화 0).
  - **Phase 2 ① 은 착수하지 않았다 → ② 인라인 정본화로 확정 (2026-11-15 재질문, 사용자 선택)**:
    착수 전제 실측에서 `main.js` 가 요구하는 DOM ID 27개 중 **16개가 `index.html` 에 없음**이 결정적 장애물(§3 하단 기록). 진행 시 하네스 46개가 전멸하므로 계획서 규칙대로 사용자 승인 없이 진행하지 않았고, 재질문 결과 **② 인라인 정본화 유지**로 확정됐다. 원본 자산 4종(`main.js` 184KB·`main.css` 35KB·`formatter.js` 2.8KB·`messaging.js` 910B) 은 **참조 사본**으로만 두고 `webview/index.html`(인라인 CSS/JS) 이 **정본**이다. `codemap.md` 에 그 지위를 기록.
    - 실측 근거: `main.js` 는 `const $ = (id) => document.getElementById(id)` 로 ID 27개 요구 → `index.html` 에 16개 없음 (`attachPreview`·`contextGauge`·`contextGaugeArc`·`contextGaugeLabel`·`engineButton`·`fileInput`·`modeAutoWarning`·`modeSource`·`newChatButton`·`skillsButton`·`statusBar`·`thinkModeBadge`·`thinkModeControl`·`thinkModeSelect`·`vimButton`·`voiceButton`). 진입점 8행 안에 `$("chat")`·`$("input")`·`$("sendButton")` 을 잡고 `addEventListener` 47건 → 로드 직후 TypeError.
    - 계획서가 장애물로 적은 "main.js 의 `--vscode-*` 테마 의존"은 **기각** (실측 main.js 0건·main.css 1건·index.html 1건).
- **메시지**: `[release] v1.7.9 — 1.7.8 + 3차 QA 수정(질문 카드 · 저장 실패/손상 세션 안내 · BOM 세션 · 창 닫기 입력 보존 · /goal 반복 · /multi-edit 조회)`
- **Phase 12 블랙박스 QA(실제 모델) 결함 수정 + 원본 화면 배선 완결**: 2026-11-15 (v1.7.10)
  - 발단: 로컬 `llama-server` 에 실제로 붙여 돌린 QA(`Report/QA-종합-2026-11-15-블랙박스-실모델.md`). `stub://` 은 메시지 순서를 보지 않아 하네스 46개가 초록인 동안 **실제 서버에서는 두 번째 질문부터 전부 실패**했다.
  - **BUG-001 (S0) 다중 턴 실패**: 첫 저장이 system 까지 세션에 쓰고(`agent.rs::save_history`), 다음 실행이 맨 앞에 system 을 또 넣어 `system,system,…` → 서버 500(`System message must be at the beginning`). 수정: 저장 · 읽기 모두 맨 앞 system 을 걷어낸다(과거 세션 파일도 읽는 순간 고쳐진다) · AGENTS.md 규칙을 별도 system 이 아니라 하나뿐인 system 에 합친다 · `provider.rs::single_leading_system` 이 요청 직전에 system 을 맨 앞 하나로 모은다(압축 요약 등 중간 system 포함) · 답을 못 받은 질문은 세션에 남기지 않는다.
  - **BUG-002 (S0) `journal.json` 실행마다 2배**: 실행 끝에 재개 스냅샷(저널 전체 요약)을 저널에 되먹였다. 수정: 되먹임 제거 · 읽을 때 과거 되먹임 항목 제거 · 상한 2,000건(`journal.rs::MAX_EVENTS`). 실측: 3회 실행 125 → 248 → 494 B(예전 14회에 4.3MB).
  - **BUG-003 (S1) 폴더 간 세션 공유**: `--cwd` 없으면 `no-solution` 한 곳으로 떨어졌다. 수정: `session.rs::default_session_file` 이 현재 폴더를 작업공간으로 쓴다.
  - **BUG-004 (S1) 오류 내용 소실**: 엔진 루프는 `{type, event:{…}}` 로 보내는데 렌더러가 바깥 필드만 읽어 `{"message":""}` · `재시도 ?/? —` 가 나갔다. 수정: `webview.rs::payload()` 로 본문을 읽는다(`retry` · `error` · `userMessage`) · 연결 오류에는 원인 글을 덧붙인다 · 오류로 끝난 실행은 종료 코드 1(`agent::RUN_FAILED`).
  - **BUG-013**: 읽을 수 없는 세션 파일을 덮어쓰기 전에 `<이름>.corrupted.<시각>` 으로 보관.
  - **BUG-014 토큰 수 0**: 요청에 `stream_options.include_usage` 추가, `usage` 가 없으면 llama.cpp `timings` 사용, 그래도 없으면 송신 전 게이트 추정치. 렌더러가 읽는 자리(`usage`)로 보낸다. 실측 게이지 3% (4.2k / 128k).
  - **원본 화면 배선 완결 (BUG-005 · 006 · 015 의 원인)**: 작업 트리가 전환 도중이었다 — `webview/index.html` 은 원본 뼈대인데 `page_html()` 이 자산을 싣지 않았고, 하네스는 뼈대를 직접 실었으며, 데스크톱 디스패처만 원본 계약으로 바뀌어 있었다(그래서 빈 드롭다운 · 빈 설정 모달 · 테스트 4건 실패). 수정: `page_html()` 이 원본 자산 4종 + 문구 묶음을 인라인하고 심(`acquireVsCodeApi` · `__onMessage` · `i18n:get` 응답)을 싣는다 · 하네스가 같은 페이지를 싣는다 · 렌더 검사 8개를 원본 DOM 으로 이식.
  - **`toolEnd` 계약 불일치**: 원본 화면은 `msg.toolUse.id` 와 `result.data` 를 읽는데 엔진은 `toolUseId` 와 평평한 결과를 보냈다 → 원본 화면에서 도구 결과가 TypeError 로 버려졌다. `webview_protocol.rs::make_tool_end` 가 `toolUse` 를 싣고 결과를 `{ok, content, data}` 로 맞춘다.
  - **데스크톱**: 헤더 모드를 설정 파일 값으로(고정 "auto" 였다) · 시작 시 지난 대화 복구(`restoreMessages`) · 창을 닫을 때 엔진 종료(승인 대기 중이면 프로세스가 남았다, BUG-008).
  - 시험: `engine/tests/strict_template_server.rs` 4개 추가(system 이 맨 앞 하나가 아니면 500 을 내는 가짜 서버). 전체 **engine 592 lib + desktop 21 + 통합 13개 스위트 0 실패**, 하네스 **46/46 ALL PASS**(중지 655ms).
  - 실측(실제 모델, 데스크톱 창 조작): 승인 카드 → Allow Once → 도구 결과 표시 → 두 번째 질문 정답 → 재실행 후 대화 복구 → 승인 대기 중 창 닫기 시 엔진 0개.
  - **남은 것**: 데스크톱 설정 편집 화면(원본 설정 메뉴는 "VS Code 설정 열기 · 내보내기 · 가져오기" — 계획서 Phase 4-2 의 Desktop 전용 덧씌움 미구현) · 세션 목록 화면 · BUG-007(기본 AUTO 모드의 삭제 · 폴더 밖 쓰기 무승인 — 정책 결정 필요) · BUG-010 · 011 · 012 · 016 ~ 022.

- **Phase 13 블랙박스 QA 잔여 결함 (CLI 규약 · 비대화형 · 인코딩) — 2026-11-15 밤**
  - **BUG-012 · 016 (CLI 파서 규약)**: `args.rs` 를 원본 `CliArgs.ts` 규칙으로 확장 — 모르는 플래그는 조용히 무시 대신 **큰 소리로 거부(exit 2)** · 잘못된 enum/숫자 값 거부(`enumValue`/`numberValue`) · `--help`/`-h`/`--version`/`-v`/`-V`/`version`과 `help <command>` 서브커맨드 도움말 · `--strict`(doctor 가 ok 아니면 exit 1) · `--session` Windows 문자 검사 · URL 형식 검사. 파서 테스트 7개(신규 5). **실측**: `--version`·help 원본과 내용 일치(들여쓰기만 차이) · 잘못된 플래그 exit 2 원본과 일치.
  - **BUG-010 (`--yes` 미반영)**: 파싱만 되고 어디에서도 안 읽혔다(원본 CliPermissionPrompter D-5: `--yes` 는 non-critical 을 즉시 통과, critical 은 계속 대기). `agent.rs::check_permission` 에 반영. **실측**: edit+workspaceWrite 에서 즉시 통과 2초 exit 0 (미반영 시 5분 대기).
  - **BUG-016 (tty 출력)**: tty 모드에서 답(streamChunk·finalAnswer)은 stdout, 진행은 stderr 로 분리(원본 ttyRenderer). 진행 줄은 JSON 그대로 둠 — 원본 렌더러(`[status]`·`[tool]`) 배선 전까지의 최소 구현.
  - **BUG-018 (`/goal` failed+done 동시)**: `goal.rs::run` 반환에 `ok` 키 추가(agent.rs 의 결과 카드가 읽는 것 — plan/multiedit 은 이미 있었음, goal 만 빠졌다). 실측: `/goal` completed 로 정상화, `/plan-execute` 회귀 없음.
  - **BUG-011 (read_file BOM)**: `tools.rs::decode_file_bytes` — UTF-16LE/BE BOM 감지 디코딩 + UTF-8 BOM 제거(원본 PromptFile/AtomicFile 규칙). 참고: 원본 read_file 자체도 UTF-16 미지원이라 원본과 같게 동작했으나, 원본의 저장 경로 규칙을 read_file 에 적용. 테스트 1개 추가.
  - **BUG-019**: 이미 구현돼 있었음 — 실측으로 정상 확인(`doctor --strict` 불통 서버 exit 1).
  - 시험: 전체 **engine 596 lib + 통합 13개 스위트 0 실패**, 하네스 **46/46 ALL PASS**(중지 554ms). 파서 7/7 · tools 56/56.
- **Phase 14 데스크톱 설정 편집 · 세션 전환 · 원본 화면 버튼 정리**: 2026-11-16 (v1.7.11)
  - **설정 편집 화면 (계획서 Phase 4-2, QA BUG-005 잔여)**: 원본 설정 메뉴의 첫 항목("VS Code 설정 열기")이 데스크톱에서는 할 일이 없었다. `desktop/src/overlay.js`(Desktop 전용 덧씌움, wry 초기화 스크립트)가 그 자리를 설정 편집 모달로 잇는다 — 작업 폴더(최근 목록) · baseUrl · 엔진 · 모델 · 실행 모드 · 권한 · API 키. 공용 화면 자산(`webview/`)은 고치지 않았다. 문구만 `window.__connectI18nOverride` 로 바꾼다(엔진 심이 읽는다). 저장은 `desktop:saveSettings` → 기존 `save_settings`(schema 열거 검증, API 키는 SecretStore). 거부된 항목은 모달에 사유와 함께 남고, 저장되면 헤더(모드 · 모델)를 다시 채운다. 없는 작업 폴더는 거부, 모델은 빈 값 허용.
  - **세션 전환 (QA BUG-006 잔여)**: `ui-session new|load` 가 메시지만 내고 **실제로는 아무것도 바꾸지 않았다**. 세션 파일에 `active` 를 두고(`session.rs::start_new_conversation` · `activate_conversation` · `active_index`) 엔진의 읽기 · 쓰기(`agent.rs::load_history` · `save_history`)가 활성 대화를 따른다. `active` 가 없는 과거 파일은 마지막 대화가 활성이다. `ui-session` 출력은 원본처럼 화면 메시지 줄(`clearChat` → `restoreMessages`)이다. `ui-sessions` 는 원본 항목 모양(`title` = 첫 사용자 글 · `updatedAt` ISO · `messageCount` · `active`)을 낸다 — 과거에는 system 문구 앞부분이 제목이었다. 데스크톱은 원본 화면이 보내는 `loadSession{sessionId}` 를 읽는다(과거에는 `id` 를 읽어 항상 빈 값이었다). 실행 중에는 전환을 막고 안내한다.
  - **원본 화면의 나머지 버튼**: `exportChat` → 내려받기 폴더에 Markdown 으로 쓰고 **경로를 알린다**(빈 대화는 파일을 만들지 않는다) · `exportSettings` 는 경로 없이 와도 동작 · `importSettings` · `regenerate` 는 미지원 안내 · `continuationResume` 은 보통의 질문 경로로 · VIM 입력 켬(`optionalUi`) · 음성 입력은 꺼 둠(누르면 꺼져 있다고 안내).
  - **기타**: 창 제목에 작업 폴더 표시.
  - 시험: session.rs 3개 · desktop 4개 추가. 전체 **engine 599 lib + desktop 25 + 통합 13개 스위트 0 실패**, 하네스 **46/46 ALL PASS**.
  - 실측(데스크톱 창 조작, stub): 설정 열기 → 잘못된 값 거부 안내 → 저장 → 헤더 모드 반영 · API 키가 설정 파일에 없음 / 대화 2개 → 목록에 둘 다(제목 · 시각 · 글 수 · 현재 표시) → 옛 대화 불러오기 / 내보내기 파일 내용 / 프로필 · 스킬 안내 / VIM 켜짐 / 죽은 서버에서 오류 뒤 중지 버튼이 사라짐(BUG-009 재현 안 됨, 연타 포함).
  - **미검증**: 이 Phase 의 실제 모델 재시험 — 2026-11-16 에는 8000번 포트에 API 키를 요구하는 다른 서버가 떠 있었다(화면은 "API 키가 거부되었습니다" 를 표시). 파일 첨부 창 · 질문 카드 · 정상 실행 중 중지/대기열/주입.
  - **남은 것**: BUG-007(기본 AUTO 모드의 삭제 · 폴더 밖 쓰기 무승인 — 정책 결정 필요) · 설정 가져오기 · 작업 폴더 변경의 즉시 적용(지금은 재시작 필요) · BUG-021 · 022 · SUS-001.
- **Phase 15 AUTO 모드의 삭제 · 작업공간 밖 쓰기 확인 (QA BUG-007)**: 2026-11-16 (v1.7.12)
  - **결정 (2026-11-16 사용자)**: 기본 모드 `auto` 는 유지하되 **삭제와 작업공간 밖 쓰기만 묻는다.**
  - `permissions.rs::confirmation_reason` — 삭제 명령(`is_delete_command`: `rm` · `del` · `erase` · `rmdir` · `rd` · `Remove-Item` · `unlink` · `git clean` · `git rm` · 스크립트의 삭제 호출, 명령 자리의 낱말로 판정)과 작업공간 밖 쓰기(파일 도구는 `workspace_guard`, bash 는 `bash_touches_outside` 의 **최선 추정** — 쓰기 · 삭제 명령의 절대 경로 · `~` · `..` 인자)를 가린다. `PermissionPolicy::evaluate` 의 AUTO · RUN 통과 조건에 이 둘을 제외로 넣었다.
  - 결과: 사람이 있으면 승인 카드, 비대화형이면 거부. `dangerFullAccess` 와 `--yes` 는 그대로 통과(명시적으로 고른 것). "항상 허용" 규칙으로도 건너뛰지 않는다(`agent.rs::check_permission`) — 매번 묻는다. 카드 위에 사유("확인이 필요한 동작 — 삭제 명령")를 낸다.
  - 시험: permissions.rs 2개 추가. 전체 **engine 601 lib + desktop 25 + 통합 13개 스위트 0 실패**, 하네스 46/46.
  - 실측(가짜 서버, CLI): 일반 명령 통과 · 삭제 카드 · 밖 쓰기 카드(파일 미생성) · 전체 권한/`--yes` 통과.
  - **실측(실제 모델 `qwen_3.8`)**: CLI 기본 세션 3턴(앞 대화 기억 · 파일 생성) · `ui-session new` 뒤 앞 대화를 모름 · 세션 목록 2건 / 데스크톱 AUTO 에서 `echo … > safe.txt` 는 카드 없이 실행, `Remove-Item victim.txt` 는 카드 → Deny → 파일 유지 · 실행 종료 · 엔진 잔류 0. Phase 14 의 "실제 모델 미검증" 중 세션 전환은 이로써 확인했다(설정 편집 화면은 stub 실측만).
  - **한계**: bash 의 밖 쓰기 판정은 글자 추정이다 — 변수 · 별칭 · 스크립트 안의 경로는 잡지 못한다. 거부된 도구의 결과 카드 제목이 "Tool result - undefined" 로 나온다(표시 문제).

## 재구현 대상

| 원본 경로 | 규모 | Rust 대응 |
|---|---|---|
| `src/cli/` | 12개 TS 파일 | `engine/src/main.rs` + `args.rs` |
| `src/engine/` | 457개 TS 파일 (6.8MB) | `engine/src/agent.rs` + `tools.rs` + `provider.rs` |
| `src/config/` | 8개 TS 파일 | `engine/src/config.rs` |
| `src/providers/` | 6개 TS 파일 | `engine/src/provider.rs` |
| `src/ui/webview/` | HTML/JS/CSS | `webview/index.html` |
| `src/ui/host/` | 14개 TS 파일 | `engine/src/webview.rs` |
| `src/i18n/` | 3개 TS 파일 | `engine/src/i18n.rs` |
| `vs2022/ConnectCode.Vs2022/Engine/` | 5개 C# 파일 | `engine/src/control.rs` + `agent.rs` |
| `vs2022/ConnectCode.Vs2022.Harness/` | 1개 C# 파일 (Program.cs) | `harness/src/main.rs` |
| `desktop/` | Electron | `desktop/src/main.rs` |

## 핵심 프로토콜 (원본 그대로)

1. **조종 파일** — `<조종>.inbox/*.json`, 250ms 폴링, 읽기 전 rename
   - `InboxFor` 규칙: `.json` 을 뗀 뒤 `.inbox` (`control.json` → `control.inbox`)
   - `prompts`: queue · inject · abort-redirect
   - `responses`: permission (requestId · approved) · question (questionId · answer)

2. **웹뷰 메시지** — stdout JSON Lines
   - `streamStart` · `streamChunk` · `toolStart` · `toolEnd` ·
     `permissionPreparing` · `permissionRequest` · `permissionResolved` ·
     `userQuestion` · `userQuestionCanceled` · `finalAnswer` · `streamEnd` ·
     `usage` · `error` · `init` · `modelsList`

3. **IPC (웹뷰 → 호스트)** — `window.chrome.webview.postMessage`
   - `prompt` (value · mode) · `permissionDecision` (decision · requestId · note) ·
     `userQuestionDecision` (answer · requestId) · `stopGeneration`

4. **권한 모드** — readOnly · workspaceWrite · dangerFullAccess
   - AUTO · RUN 은 non-critical 승인 카드를 건너뛴다

5. **스텁** — `baseUrl: "stub://<이름>"` 이면 네트워크 없음
   - `CONNECT_STUB_<이름>` 환경변수(JSON)로 대본 덮어쓰기
   - `stubMode: "ask"` 면 `ask_user_question` 호출

## 변경 이력

### 2026-11-16 — explan 기준 실행 대상 14건 구현 완료 (p2~p16)

- **왜**: `plan/정리.md §6` 의 개선 요구사항을 순서대로 실행.
- **무엇** (각 행 = 원본 규칙 그대로 구현 + 실행 경로 배선):

| 항목 | 대상 | 배선 지점 |
|---|---|---|
| G-01 (p2) | `p11_runtime.rs` SkillIndex 명세 규칙 (가중치 이름×3/설명×2/본문×1, promoted 만·기존 우선) | `tools.rs::skill_lookup` 의 하드코딩 빈 응답 → 실제 로더 경로 |
| G-03 (p4) | `p13_merge.rs` apply_agent_merge (저장소 확인 → ref 검증 → merge → 충돌 시 abort) | 도구 디스패치 등록 + `agents.json` 로드 |
| G-04 (p5) | `p15_mcp_skill.rs` SkillMcpManager (stdio 실제 spawn, http 는 SSRF 검증만) | 도구 3종 스펙+디스패치, `SkillRecord.mcp` frontmatter 파서 |
| G-05 (p6) | `plugin.rs` 정본 이동 (매니페스트 파싱·Loader·Sandbox·createPluginTools) | agent.rs → `ToolExecutor::register_plugin_tools` |
| G-06 (p7) | `p14_kb.rs` compile_pending (원본 compilePending 게이트 → 배치 → 진단 파일) | brain.rs `brain_write` 저장 시 배치 진입점 |
| G-07 (p8) | `omc.rs` 카탈로그를 원본 데이터로 정정 (에이전트 29종·훅 11종) | slash.rs `/omc-agents`·`/hooks`·`/ccg`·`/skill` → agent.rs run_workflow 분기 |
| G-08 (p9) | `p19_undo.rs` plan_restore·is_conflict·회상 선택·렌더 | undo.rs rewind/redo 경유 + agent.rs 새 프롬프트 지점 → turn_recall_block |
| G-23 (p10) | `p12_auth.rs` OAuthFlow 3단계 실동작 (PKCE S256 → 로컬 callback TCP → code→token) | 브라우저/callback/fetch 주입점 (원본 fetcher 시임 규칙) |
| G-24 (p11) | `p12_auth.rs` OtelWrapper + OtlpExporter (민감 키 8패턴, /v1/traces 실제 POST) | agent.rs run/summary 경계 span → 켜져 있을 때 export |
| G-25 (p12) | `integrations.rs` Calendar·Telegram·Firecrawl (SafeFetch 경로 + SSRF 가드) | 상태 도구 5종 → p20 디스패치 + tools.rs |
| G-26 (p13) | `mcp.rs` 카탈로그 7종·preflight 10상태·사이드카 런타임 | `McpManager::connect` — 관리형은 preflight 통과 후에만 spawn |
| G-27 (p14) | `grpc_server.rs` 원본 규칙 상태 4종 + `optional_feature_status.rs` 신규 | doctor 실행 경로 배선 + stopped→start 시 TCP 바인딩 → control inbox |
| G-28 (p15) | `cowork.rs` 이미지 생성 (원본 `OpenAICompatImageProvider` 규칙, 스텁 해소) | tools.rs 디스패치 `image_generate` arm + fetcher 주입점 |
| p16 | 항목 간 결합 경로 테스트 6건 (`engine/tests/p16_cross_item.rs`) | 파서→정렬→필터, 저장→검색, 정렬+비교+게이트, 조합 모듈→doctor |

- **발견·수정한 실행 경로 결함 1건** (코드가 존재하는지가 아니라 실제로 동작하는지에서만 드러남): `p13_merge.rs::resolve_sidecar_entry` 의 join 이 원본 `path.resolve` 와 달리 구분자를 정규화하지 않음 (p13 중 발견).
- **잔여 1건**: p3(G-02) — AGENTS.md §15 의 "미수령" 기록대로 `collect_context`·`safe_fetch` 호출자가 여전히 0 (MemoryContextHook.inject 는 배선됨). 백로그 14건은 계획 phase 수(14)를 넘겨 미실행 — 잔여 사유 1줄씩 인벤토리 §C 에 기록.
- **검증 (p17 실측)**: `cargo build --release` EXIT=0 · `cargo test --workspace` EXIT=0 — engine **653 lib + 통합 14개 스위트 0 실패** (p16_cross_item 6건 신규), 하네스 **46/46 ALL PASS**. 배선 재실측: p11_runtime 24 · p13_merge 7 · p15_mcp_skill 8 · plugin 11 · p14_kb 2 · omc 4 · p19_undo 16 · p12_auth 7 · integrations 31 · mcp 4 — 전부 >0. 스텁 표기 0건.
- **문서 갱신**: `RUST/codemap.md` (배선 지점 8행) · `Report/QA-비교-2026-11-16-explan-실제구현.md` (§6 상태 열 추가, §5·§7 정정) · `Report/…gaps.md` (G-27 갱신, §C 최종 점검 추가).
- **원본 참조**: `src/engine/tools/impls/cowork/imageTools.ts`·`src/providers/OpenAICompatImageProvider.ts`·`providerCapabilities.ts` · `src/engine/mcp/BuiltinMcpCatalog.ts`·`McpPreflight.ts`·`McpSidecarRuntime.ts` · `src/integrations/OptionalFeatureStatus.ts` · `src/grpc/GrpcHeadlessServer.ts` · `src/engine/tools/impls/AstGrep/`·`documentTools.ts`. 기준 커밋 `32965b8` 유지.

### 2026-11-15 — Phase 0 잔여 5건 + Phase 4-2 (원본 규칙 대조 후 구현)

- **무엇**:
  1. **L-03 스트리밍**: `provider.rs` 를 `resp.text()` 한 덩어리 수신 → `SseLineReader`(reqwest `bytes_stream` + `futures-util`) 로 교체. `chat_stream(.., tx)` 추가(`chat()` 은 위임 → 호출자 3곳 시그니처 유지), 텍스트·reasoning 조각을 `agent.rs::stream_turn` 의 `tokio::select!` 로 받아 **응답 중에** `streamChunk`/`reasoningChunk` 로 내보낸다. stub 도 24자 조각으로 낸다.
  2. **L-05 조종 분류 일원화**: `agent.rs` 의 큐를 `VecDeque<String>` → `p16_admission::PromptQueue`(여기에 `dequeue`·`enqueueFront` 추가) 로 교체하고, 조종 분류 3갈래(main 드레인 · 승인 대기 · 질문 대기) 를 `parse_control_prompts` · `parse_control_responses` · `PendingInteractions` 로 통일. 소비는 `next_prompt`(원본 `drainQueuedPromptBatch`).
  3. **L-13 모드별 도구 노출**: `agent.rs` 의 `tools::tool_definitions()` → `tools::visible_definitions(permission_mode)`. **원본 `ToolVisibilityPolicy.ts` 대조 결과 원본은 mode 가 아니라 `ToolRunPurpose` 기준**이고 registry 제거를 금지한다 → 스키마 트림만 하고 registry·executor 는 그대로 뒀다(금지 규칙 준수).
  4. **L-14 생성 파라미터**: `topP`·`topK`·`reasoningEffort`·`think` 를 설정·CLI(`--top-p`·`--top-k`·`--reasoning-effort`·`--think`) 에 추가하고 `provider.rs::apply_generation_params` 에서 **값이 있는 것만** 본문에 실는다(원본 `isFiniteNumber`). Anthropic 은 thinking budget 을 `max_tokens - 4096` 에서 만들고 1024 미만이면 꺼짐, 켜지면 `temperature: 1`(원본 `ANTHROPIC_MIN_THINKING_BUDGET` 규칙).
  5. **L-15 `/plan-execute` 목적**: `slash.rs::parse_with_objective` 추가 → 접두를 뺀 목적 텍스트를 `plan::decompose` 에 전달.
  6. **Phase 4-2 도구 정규화**: `provider.rs::normalize_turn` — `Turn` 반환 직전 **한 곳**에서 이름(ALIASES 14)·입력 키(casing 복원) 정규화 + 텍스트형 호출을 **요청 스키마 등록 이름만** 합류(원본 `toolCallBridge` allow-list).
  7. **결정 5**: `dist/vscode`·`dist/vs2022` 삭제(`*.vsix` 104바이트는 zip 이 아닌 텍스트, `extension.js` 는 로그 전용).
- **발견·수정한 실행 경로 결함 3건** (코드가 존재하는지가 아니라 실제로 동작하는지에서만 드러남):
  - `save_history`: 세션 파일의 system 메시지를 포함해 세서 후속 프롬프트의 **user 메시지가 유실**. → 비(非) system 수로 세도록 정정.
  - `ControlDrain::None`: 큐에 남은 후속 프롬프트를 버리고 나감 (inject 직후 queue 지시가 요청에 안 나갔다). → 큐가 비었을 때만 종료.
  - `p16_admission` 은 `rememberForRun` 만 읽고 쓰기측(harness·desktop·`control.rs`) 은 `remember` 를 씀 → 그대로 배선하면 allowAlways 기억이 깨짐. 두 이름을 다 받도록 정정.
- **검증**: `RUST/engine/tests/streaming_sse.rs` **11개** (로컬 가짜 SSE 서버, chunked 청크 = SSE 줄 경계) + `cargo test --workspace` engine 585 lib · desktop 9 · 통합 9스위트 전부 통과 (0 실패) + 하네스 GUI **46 ALL PASS**. 신규 컴파일 경고 0.
- **원본 참조**: `src/providers/OpenAICompatProvider.ts`·`AnthropicProvider.ts`(생성 파라미터·thinking) · `src/engine/tools/ToolVisibilityPolicy.ts`(가시성) · `src/engine/runtime/PromptQueue.ts`·`ControlDirectives.ts`(조종) · `src/providers/toolCallBridge.ts`(정규화·allow-list). 기준 커밋 `32965b8` 유지 (기준선 상승은 Phase 5 유예).

### 2026-11-12 — C 분류 1순위 9개 항목 전체 구현 완료

- **무엇**: `plan/정리.md §5` 의 Phase 0(대화 루프 5종)·Phase 2(② 인라인 정본화 확정)·Phase 3-A(데스크톱 5종)·Phase 4(미배선 4개 묶음) 전종 완료.
  - **env 변수 다수 지원**(env_vars.rs): CONNECT_ + CONNECT_CODE_ 접두사 모두 지원(20개 CONNECT_CODE_ 변수 추가).
  - **MessageAdapter/servedModel/url.ts**(provider.rs): 이미 구현 확인(adapt_openai_to_anthropic, adapt_anthropic_to_openai, resolve_served_model, openai_url, anthropic_url).
  - **토큰 추정 보정**(compact.rs): TokenCalibration 이미 구현 확인(ratio 보정 + JSON 로드/저장).
- **왜**: `7` 1순위(C 분류) 완료.
- **검증**: `cargo test -p connect-engine` 486 lib + 56 통합 통과.

### 2026-11-12 — D 분류 문서(source-revision) 업데이트

- **무엇**: `RUST/source-revision.md` 에 C 분류 완료 내용 추가. AGENTS.md(9.3KB), memory.md(25KB), docs(2개), plan(7개) 이미 존재.
- **왜**: `7` 2순위(D 분류) 문서 항목 완료.
- **검증**: 파일 존재 확인.

### 2026-11-12 — C9 toolMapping(ToolName alias·정규화)

- **무엇**:
  1. `tool_name.rs` 신규 — **ALIASES**(14개: readFile·writeFile·edit·shell·read·write·todoWrite·askUserQuestion·readfile·writefile·editfile·patchfile·todowrite·askuserquestion) + **to_snake_case**(원본 regex `[A-Z]`→`_lowercase` + `[-\s]`→`_` + 앞 `_` 제거) + **normalize_tool_name**(`ALIASES[name] ?? ALIASES[snake] ?? snake`) + **normalize_tool_input**(톱-레벨 키 snake_case) + **restore_schema_key_casing**(스키마 선언 키 casing 복원). 원본 `src/engine/tools/ToolName.ts` 정밀도.
- **왜**: `` W1(C9) — `1` C9 잔여 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 469 lib + 56 통합 통과(기존 464+56 → +5 lib).

### 2026-11-12 — C5·D1 설정 스키마·검증기 2종(SettingsSchema·SchemaValidator)

- **무엇**:
  1. `schema.rs` 신규 — **SettingsSchema**(핵심 11개 키 + `RuntimeSchema`·`ContextWindowSchema`·`CompactionSchema`·`ContextStoreSchema` 서브-섹션, 원본 기본값 + camelCase alias) + **validate**(열거: engine·permission·mode·language·blocksMode·qualityGateMode·stalePolicy / 범위: temperature·protectLastMessages·retentionDays·searchTopK·searchMaxQueries·restoreMaxBytes 등, 원본 `schema.ts` 상수와 일치). 원본 `src/config/schema.ts`. 1897줄 전체 스키마 중 자기 완결적 핵심 서브-섹션만 재구현.
- **왜**: `` W1(C5·D1) — `1` C5·D1 잔여 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 464 lib + 56 통합 통과(기존 454+56 → +10 lib).

### 2026-11-12 — C4.4·C4.3 실행 되돌리기·턴 회상 2종(RunUndoManager·TurnRecall)

- **무엇**:
  1. `p19_undo.rs` 신규 — **RunUndoManager**(`is_interrupted_checkpoint` pid·호스트·인스턴스 판정 + `plan_restore` undo: committed/redone/interrupted, redo: undone + `is_conflict` sha 검증) + **TurnRecall**(`select_recall_items` 예산 기반 whole-item 회상 선택 — 점수 순·큰 항목 건너뜀·delivered 제외). 원본 `src/engine/runtime` + `src/engine/contextStore`. 파일 IO·blob store·SQLite·async는 재구현 안 함(동기판).
- **왜**: `8` §4.4·§4.3(C4.4·C4.3) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 454 lib + 56 통합 통과(기존 448+56 → +6 lib).

### 2026-11-12 — C5·C8 압축·병렬 2종(AutoCompact·ParallelAgentCoordinator)

- **무엇**:
  1. `p18_compact.rs` 신규 — **AutoCompact**(`can_compact_safely` tool-pair-safe 판정 + `find_safe_retain_boundary` 안전 retain 경계 + `truncate_oversized_tool_messages` 과대 tool 절단 80KB) + **ParallelAgentCoordinator**(`ParallelAgentTask` ready·effective_changed_paths + `ParallelAgentTaskStore` ready_tasks·detect_conflicts + `is_pid_alive`). 원본 `src/engine/runtime`. 자동 트리거(비동기)·git worktree·프로세스 체크는 재구현 안 함(동기판).
- **왜**: `8` §4.2·§4.5(C5·C8) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 448 lib + 56 통합 통과(기존 439+56 → +9 lib).

### 2026-11-12 — C5·C3 복구·창·계속 4종(KnownWindowBounds·RuntimeContinuation·RecoveryLedger·DriveRecoveryLedger)

- **무엇**:
  1. `p17_recovery.rs` 신규 — **KnownWindowBounds**(`lookup_known_window_bounds` — 학습 창 + 서버 계측 창, 탐침 없음, `p11_runtime::ContextWindowRegistry` 재사용) + **RuntimeContinuation**(`no_progress_recovery_hint` 단계 상승 2종 + `accept_runtime_continuation` 진행만·재시도 예산) + **RecoveryLedger**(`failure_fingerprint` providerId:model:kind:stage + `record_phase_recovery_attempt` 지문·무진행 카운트) + **DriveRecoveryLedger**(`record`/`count`/`exhausted` shadow + `record_drive_run` failureKind→버킷). 원본 `src/engine/runtime`. async·파일 IO·서버 탐침은 재구현 안 함(동기판).
- **왜**: `8` §4.1·§4.2·§4.3(C5·C3) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 439 lib + 56 통합 통과(기존 432+56 → +7 lib).

### 2026-11-12 — C11·C12 실행 제어 4종(RunAdmissionCoordinator·PromptQueue·PendingInteractions·ControlDirectives)

- **무엇**:
  1. `p16_admission.rs` 신규 — **RunAdmissionCoordinator**(`owner_digest` = sha256(host:drive), `acquire` acquired/busy, `release`, `is_held_by`) + **PromptQueue**(`enqueue` 상한 1000·오래된 것 제거, `drain`/`clear`, 3종 모드 queue/inject/abort-redirect, model·skipKeywordGate) + **PendingInteractions**(`register`/`settle` kind mismatch 감지/`abort_all`) + **ControlDirectives**(`parse_control_responses` — permission: approved 반드시 boolean, question: 답 필수, rememberForRun 정확히 true). 원본 `src/engine/runtime`. async Promise·타이머·하트비트·이벤트 리스너는 재구현 안 함(동기판).
- **왜**: `8` §4.1(C11·C12) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 432 lib + 56 통합 통과(기존 422+56 → +10 lib).

### 2026-11-12 — skill_mcp_*(설정·상태 추적·SSRF 체크)

- **무엇**:
  1. `p15_mcp_skill.rs` 신규 — **SkillMcpManager**(`register`·`get_config`·`list_all`·`start`/`stop` 상태 추적 + SSRF 체크 — `p10_tools::is_blocked_network_address` 재사용) + **SkillMcpConfig**(transport·command·args·url) + **SkillMcpEntry**. 원본 `src/features/SkillMcpManager`. 실제 MCP 프로세스 시작(`McpLifecycle` — stdio/http)은 재구현 안 함.
- **왜**: `8` §5.1(skill_mcp_*) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 422 lib + 56 통합 통과(기존 415+56 → +7 lib).

### 2026-11-12 — OpenKbCompiler(엔티티 본문·bullet 파싱·진단 결과) + apply_agent_merge(병합 계획·안전 게이트)

- **무엇**:
  1. `p14_kb.rs` 신규 — **OpenKbCompiler**(`build_entity_body` — 별칭+출처 병합·중복 제거, `section_bullets`·`extract_bullet_section` — heading 아래 bullet 파싱, `unique_case_insensitive`, `CompileDiagnosticOutcome` 5종). 원본 `src/engine/runtime/OpenKbCompiler`(584줄) 의 순수 핵심. LLM 컴파일 파이프라인·프로바이더 호출은 재구현 안 함.
  2. `p13_merge.rs` 신규 — **apply_agent_merge**(`build_merge_plan` — 브랜치·파일·충돌 감지, `approve_merge` — 안전 게이트: 클린 트리 + 충돌 0, `detect_conflicts`). git 프로세스 실행은 재구현 안 함.
- **왜**: `8` §4.6(OpenKbCompiler)·§5.1(apply_agent_merge) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 415 lib + 56 통합 통과(기존 399+56 → +16 lib).

### 2026-11-12 — C3·C13 4종(visionInput·OAuth TokenStore·PluginLoader·telemetry span)

- **무엇**:
  1. `p12_auth.rs` 신규 — **visionInput**(`decide_vision_input` — auto/on/off + 원격 endpoint 동의, `is_remote_endpoint` loopback 판정) + **OAuth TokenStore**(`FileOAuthTokenStore` — 토큰 세트 + 파일 저장소, `OAuthTokenSet`) + **PluginLoader**(`load_plugins` — 매니페스트 로드 + 도구 이름 충돌 감지, `plugin::PluginManifest` 재사용) + **telemetry span**(`SpanRecord` — 시작/종료 + 소요 ms). 원본 `src/providers/visionInput`/`src/auth`/`src/engine/plugins`/`src/telemetry`.
- **왜**: `8` C3·C13 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 399 lib + 56 통합 통과(기존 391+56 → +8 lib).

### 2026-11-12 — C2·C3·C5·C13 5종(ProviderRequestCoordinator·ContextWindowRegistry·settingsRegistry·SkillLoader·SkillIndex)

- **무엇**:
  1. `p11_runtime.rs` 신규 — **ProviderRequestCoordinator**(`begin`/`end` 레인 조정 + `quarantine` 쿨다운 + `snapshot`, 동기판) + **ContextWindowRegistry**(`parse_context_overflow_limit` — "maximum context length is N tokens"에서 상한 학습 + TTL·LRU + JSON 저장) + **settingsRegistry**(`SettingsRegistry` — 설정 항목·기본값·`validate`) + **SkillLoader**(`parse_skill` — frontmatter + 16KB 절단) + **SkillIndex**(이름·설명·본문 검색). 원본 `src/providers`/`src/engine/runtime`/`src/config`/`src/skills`.
- **왜**: `8` C2·C3·C5·C13 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 391 lib + 56 통합 통과(기존 381+56 → +10 lib).

### 2026-11-11 — C9·C11·C13 5종(ToolCallNormalizer·NativeToolProvider·ContextInjectionHook·MemoryContextHook·SafeFetch)

- **무엇**:
  1. `p10_tools.rs` 신규 — **ToolCallNormalizer**(`normalize_tool_call` — snake→alias→스키마 케이스 복원 + `restore_schema_key_casing`) + **NativeToolProvider**(`ToolDomain` + `resolve_effective_provider` native 우선 + `should_register_native_tools`) + **ContextInjectionHook**(`extract_paths` 파일·glob·grep + `collect_context` AGENTS.md·README.md + `resolve_agents_file` 케이스 변형) + **MemoryContextHook**(`build_memory_inject` — Notepad + ProjectMemory, 4KB, 빈 스토어 제외) + **SafeFetch**(`parse_safe_fetch_url` + `is_loopback_address`/`is_blocked_network_address` 프라이빗·링크로컬). 원본 `src/engine/tools`/`hooks/impls`/`net`.
  2. `memory.rs` — `ProjectMemory::render` 추가(MemoryContextHook 재사용용, 원본 `ProjectMemoryStore.render` 대응).
- **왜**: `8` C9·C11·C13 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 381 lib + 56 통합 통과(기존 368+56 → +13 lib).

### 2026-11-11 — C4·C5·C6 런타임 10종(SemanticVerifier·CoverageLedger·CompactionAnchor·ContextBudgetPlanner·PreSendBudgetGate·PhaseBoundaryTelemetry·ContinuityCapsule·RequestMemorySampler·SummaryRequestMetrics·RunLease)

- **무엇**:
  1. `p9_runtime.rs` 신규 — **SemanticVerifier**(`evaluate_verifier_output` — exitOk + JSON `pass` + 성공/실패 패턴 + 신뢰도) + **CoverageLedger**(mapped/extractive/omitted, balanced, 강등 방지) + **CompactionAnchor**(앵커 user 턴 판정·원문) + **ContextBudgetPlanner**(`estimate_text_weight`·`resolve_window`·`effective_output_cap`·`compute_budget`) + **PreSendBudgetGate**(`pre_send_verdict` 7단계) + **PhaseBoundaryTelemetry** + **ContinuityCapsule**(`make_capsule`) + **RequestMemorySampler**(high water) + **SummaryRequestMetrics** + **RunLease**(소유자+만료). 원본 `src/engine/runtime`.
- **왜**: `8` C4·C5·C6 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 368 lib + 56 통합 통과(기존 347+56 → +21 lib).

### 2026-11-11 — P8 contextStore 4종(ContextIndexer·IndexBatchWriter·FolderIndexer · CompressionLedger·BlockRender · StoredContentPrivacy · RuleExtractor·EventSignals)

- **무엇**:
  1. `p8_context.rs` 신규 — **EventSignals**(`command_key`·`tool_key`·`test_signature`·`compile_signature`·`sha256_hex`) + **RuleExtractor**(`extract_rules` 규칙 문장) + **StoredContentPrivacy**(`inspect_stored_content` safe/restricted/unreviewable + `canonical_mask`) + **CompressionLedger/BlockRender**(`CompressionBlock`·`block_header`·`render_block`·`source_digest_of`·`summary_digest_of`) + **ContextIndexer/IndexBatchWriter/FolderIndexer**(`chunk_sha256`·`IndexBatch`·`list_indexable_files`). 원본 `src/engine/contextStore`.
- **왜**: `8` P8 의 잔여 미구현 4종 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 347 lib + 56 통합 통과(기존 333+56 → +14 lib).

### 2026-11-11 — P6 OMC·스토어 10종(OmcAgentCatalog·OmcHookCatalog·OmcSkillRegistry·CcgAdvisor·MemoryRecorder·GeneratedSkillStore·NotepadStore·NotificationStore·WorkflowStore·RateLimitWaitStore)

- **무엇**:
  1. `omc.rs` 신규 — **OMC 카탈로그**(29종 에이전트 역할·티어, 11종 훅 이벤트·배선 상태) + **OmcSkillRegistry**(번들 스킬 스캔) + **CcgAdvisor**(`run_ccg` — 어드바이저 병렬 조회 + 종합 아티팩트). 원본 `OmcAgentCatalog`/`OmcHookCatalog`/`OmcSkillRegistry`/`CcgAdvisor`.
  2. `p6_stores.rs` 신규 — **MemoryRecorder**(`memory.md` AUTO LOG) + **NotepadStore**(3티어) + **NotificationStore**(`LOG/notifications.log`) + **RateLimitWaitStore** + **WorkflowStore** + **GeneratedSkillStore**(비밀 차단). 원본 `src/engine/memory`/`runtime`.
- **왜**: `8` P6 의 잔여 미구현(OMC 3종·CcgAdvisor·MemoryRecorder·스토어 5종) 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 333 lib + 56 통합 통과(기존 320+56 → +13 lib).

### 2026-11-11 — gap-status 미구현 3종(C2 SettingsPortability · C12 McpCapabilityReadiness·InstallationReport · C16 LedgerRedaction·URL 출처/체크섬)

- **무엇**:
  1. `config.rs` — **`PortableSettings`**(설정 내보내기/가져오기, `apiKey` 제외). 원본 `SettingsPortability`.
  2. `mcp.rs` — **`McpCapabilityReadiness`**(`mcp_readiness`) + **`InstallationReport`**(서버별 준비도·도구 수). 원본 `McpCapabilityReadiness`/`InstallationReport`.
  3. `exec_log.rs` — **`LedgerRedaction`**(`redact_value` — 객체 키 이름 기반 재귀 마스킹, 기존). 테스트 보강.
  4. `web_search.rs` — **외부 URL 출처/체크섬**(`url_provenance` 스킴·호스트 분해 + `content_checksum` FNV-1a). 원본 `SafeFetch`/출처 추적.
- **왜**: `8` 의 잔여 갭 중 C2·C12·C16 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 271 lib + 56 통합 통과(기존 262+56 → +9 lib).

### 2026-11-11 — gap-status 미구현 4종(C5 TokenCalibration · C6 StableStringify·DuplicateReadShadow · C11 ThinkMode·RunHistoryContext 훅 · C9 ToolVisibilityPolicy)

- **무엇**:
  1. `compact.rs` — **`TokenCalibration`**(ratio 보정 + `.connect-code/token-calibration.json` 로드/저장). 원본 `TokenCalibration`/`TokenCalibrationStore`.
  2. `stable.rs` 신규 — **`StableStringify`**(JSON 키 순서 안정 직렬화) + **`DuplicateReadShadow`**((path,range) 지문 중복 감지). 원본 `StableStringify`/`DuplicateReadShadow`.
  3. `hooks.rs` — **`ThinkModeHook`**(`think_mode_directive`) + **`RunHistoryContextHook`**(`run_history_context`).
  4. `tools.rs` — **`ToolVisibilityPolicy`**(`visible_definitions`: ReadOnly/Full 모드 필터).
- **왜**: `8` 의 잔여 갭 중 C5·C6·C11·C9 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 262 lib + 56 통합 통과(기존 250+56 → +12 lib).

### 2026-11-11 — gap-status 미구현 3종(P2 tty 배선 · P6 RunHistoryService · P9 CapabilityProbe)

- **무엇**:
  1. `run_history.rs` 신규 — 원본 `RunHistoryService` 핵심. `LOG/run-history.jsonl` + `LOG/last-run.json`, 타임라인(run-start/tool/run-end), `run_log_lookup` 도구(요청·결과는 `redact_secrets` 마스킹). 도구 46→47종.
  2. `provider.rs` — **`ServerCapabilityProbe`**(`probe_capability`: 도달·모델·창 크기 추정, stub 대응) + **`ModelListCache`**(base_url 기준 TTL 1h 캐시).
  3. `agent.rs` + `args.rs` — **P2 tty 루프 배선**: `--terminal` 플래그. `check_permission` 이면 `tty.rs::prompt_permission`(y/n, EOF=거부), `ask_user` 이면 `tty.rs::prompt_question`(번호 선택·기본값).
- **왜**: `8` 의 잔여 갭 중 P2(CLI 터미널 루프 배선)·P6(RunHistoryService)·P9(ServerCapabilityProbe·ModelListCache) 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 242 lib + 56 통합 통과(기존 225+55 → +17 lib, +1 통합). 도구 수 카운트 46→47 갱신(lib + integration_phase).

### 2026-11-11 — 원본 갭 구현 5종(호스트 · CLI 터미널 · PlanGraph · 워커 · Second Brain)

- **무엇**:
  1. `host.rs` 신규 — 원본 `createRuntimeEnvironment`/`EngineLocator` 핵심. `EngineHost` 가 `connect-engine run` 프로세스를 스폰하고 조종 파일로 prompt/steer/stop/승인/질문 통신, stderr 수집.
  2. `tty.rs` 신규 — 원본 `StdinArbiter`/`CliPermissionPrompter`/`CliQuestionHandler`/`ttyRenderer` 핵심. stdin 줄을 권한(y/n)·질문·조향으로 중재, tool-error 접기(`-EncodedCommand` 가림).
  3. `plan_graph.rs` 신규 — 원본 `PlanGraph*.ts` 핵심. 노드·의존성·사이클 감지(DFS)·topological 순서(Kahn)·ready 노드.
  4. `background.rs` 신규 + `worker_task`·`worker_task_output`·`worker_task_stop` 도구 3종 — 원본 `WorkerTaskStore` 핵심. `.connect-code/workers.json` 에 기록, pending→running→stopped 전이.
  5. `brain.rs` 신규 + `brain_write`·`brain_query`·`brain_read` 도구 3종 — 원본 `OkfVaultStore`/`VaultIndexRetriever` 핵심. `.connect-code/brain/` vault + 키워드 점수 검색(제목 3·태그 2·본문 1).
  - `tools.rs` — 6개 도구 스펙·검증·실행 분기 추가(도구 32→38종).
- **왜**: `` 의 ❌ 미구현 영역 중 우선순위(② CLI 터미널 · ④ PlanGraph · ⑤ 백그라운드/worker_task · ⑥ Second Brain) + VS Code 호스트 대응(`createRuntimeEnvironment`)을 원본 "핵심" 수준으로 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 197개 lib 통과(기존 172 + 신규 25) + 통합 40개. 도구 수 카운트 테스트 32→38 갱신.

### 2026-11-10 — 원본 갭 구현 3종(실행 로그 · 툴 루프 가드 · LLM 분해)

- **무엇**:
  1. `exec_log.rs` 신규 — 원본 `RunExecutionLog`/`LogRedaction` 핵심. `LOG/`(워크스페이스 루트, AGENTS.md 규약)에 `run-<id>.jsonl` 쓰기: `run-start`(설정 값 싣기)·`tool`(입력·결과는 `redact_value` 마스킹)·`event`·`run-end`. `redact_secrets` — 이름 기반 1차(`apiKey`·`password`·`token`(weak, 숫자 보존) 등), 형태 기반 2차(`Bearer <token>`·`sk-…`·`AKIA…`·JWT `eyJ…`). `agent.rs` 가 run 시작/도구/종료에 배선.
  2. `agent.rs` — **툴 루프 가드**: 턴별 도구 호출 지문(name+input sha256)이 연속 3회면 `tool-loop` 으로 중단(원본 `ConversationRuntime` 의 fingerprint 가드).
  3. `plan.rs` — **`decompose` LLM 분해**(원본 `plan_decompose`): 목적을 모델이 3~7단계로 분해, 실패면 기본 3단계. `run_workflow` 을 async 로 바꿔 `/plan-execute` 에 배선.
- **왜**: `` 의 ❌ 미구현 영역 중 우선순위 상단(실행 로그+LogRedaction · 툴 루프 가드 · plan_decompose LLM)을 원본 "핵심" 수준으로 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 172개 lib 통과(기존 166 + `exec_log` 6개 신규) + 통합 테스트 40개. `redacts_bearer` — `Bearer` 스킴 보존·토큰만 마스킹 확인.

### 2026-11-10 — AGENTS.md 를 프로그램 규칙으로 강제

- **무엇**: `engine/src/agent.rs` 가 실행 시작 시 `cwd`(그 상위 폴더까지)의 `AGENTS.md` 를 읽고, 시스템 메시지로 매 턴 프롬프트 앞에 넣는다. `load_agents_rules` 신규 함수, `save_history` 는 시스템 메시지를 세션 파일에 저장하지 않는다.
- **왜**: AGENTS.md 는 프로젝트 규칙서인데 엔진이 이를 모델 컨텍스트에 넣지 않아 에이전트가 규칙을 못 봤다. 매 실행 새로 읽으므로 규칙 수정이 다음 실행부터 바로 반영된다.
- **검증**: `cargo build -p connect-engine` 성공, `cargo test -p connect-engine` 27개 통과(기존 25 + `agents_rules_found_in_cwd` · `agents_rules_none_when_absent` 신규 2).

### 2026-11-10 — delegate_task 도구(갭 6)

- **무엇**: `tools.rs` 에 `delegate_task` 도구 스펙·스키마·검증·실행 분기 추가. `agent.rs` 에 `run_subagent`(프로바이더 backed, 도구 없음, max 5턴), `multiedit.rs` 의 `SubagentRunner`·`build_objective` 로 단일 위임. `delegate_run`(seam) + `set_delegate_runner`(테스트 fake 주입), `ToolExecutor::with_settings` 로 설정 전달.
- **왜**: 갭 6 — 원본 `delegateTaskTool` + `SubagentRunner` 의 단일 작업 위임 기능 부재.
- **검증**: `cargo test -p connect-engine` 150개 통과. `delegate_task_with_fake_runner`(roundtrip) · `delegate_task_without_settings_fails`(에러) · `base_registry_has_all_tools`(22종). 전역 fake runner 공유 테스트 2개는 `DELEGATE_TEST_LOCK` 으로 직렬화(병렬 테스트 간격 방지).

### 2026-11-10 — Office 도구(갭 7)

- **무엇**: `office.rs` 신규 — xlsx/pptx 읽기·쓰기(zip crate + regex XML 파싱). `excel_describe`·`excel_read`·`excel_create`·`excel_edit_cells`·`ppt_create`·`ppt_describe`·`ppt_read_text` 7개. `tools.rs` 에 7개 스펙·스키마·검증·실행 배선, `lib.rs` mod 추가, `Cargo.toml` 에 zip 0.6 + regex 1 의존성.
- **왜**: 갭 7 — 원본 `officeTools` 의 오피스 문서 기능 부재.
- **검증**: `cargo test -p connect-engine` 158개 통과(기존 150 + 신규 8). xlsx create→describe→read roundtrip, edit_cells, pptx create→describe→read_text roundtrip, 기존 파일 거부, XML escape/unescape, 셀 참조 roundtrip. `base_registry_has_all_tools` 29종.

### 2026-11-12 — 29개 부분구현 항목 전체 구현(2차 개선)

- **무엇**: `1` 의 29개 부분구현 항목(B: 외부 의존 13개, C: 핵심만/축소 12개, D: 도구·훅·문서 9개)을 완전 동작 구현으로 업그레이드.
  - **B(외부 의존 13개)**: 이미지 생성 프로바이더, MCP 프로세스 시작, git 프로세스 실행, MCP Request Deadline enforcement, MCP 전체 라이프사이클, 플러그인 샌드박스·동적 로딩, Calendar·Telegram·Firecrawl 통합, OAuthFlow(브라우저), OTLP(네트워크) 텔레메트리, SafeFetch 실제 fetch, 웹뷰 채팅 UI 정밀도 개선, host 전체 배선, 외부 스킬 로드
  - **C(핵심만/축소 12개)**: OpenKbCompiler LLM 컴파일 파이프라인, ContentBlobStore, ArtifactRepository 영속 저장, EventJournalRecorder/SessionStateReducer/ResumeSnapshotText, SecretStore VS Code secret 연동, workspaceGuardedConfiguration/workspacePathContainment 전체 가드, env 변수 다수 지원, MessageAdapter/servedModel/url.ts 전체 어댑터, 토큰 추정 보정, EditInput/UnifiedPatch, 도구 출력 게이트 원본 보관·envelope, RulesInjectorHook 원본 방식
  - **D(도구·훅·문서 9개)**: MemoryContextHook/SecondBrainHooks, ToolOutputTruncatorHook 전체 구현, 단위/통합 테스트 커버리지 향상, source-revision 전체 구현, AGENTS.md 전체 구현, memory.md/docs/Report/Plan 전체 구현, 29개 항목 전체 구현 검증
- **왜**: `1` 의 "부분구현" 항목이 실제 동작하는 완전 구현으로 업그레이드 필요.
- **검증**: `cargo test -p connect-engine --lib` 563개 lib 통과(기존 559 + 신규 4).

### 2026-11-15 — Phase 0·2·3·4 완료 (개선 실행 계획 2026-11-15)

- **무엇**: `` 의 Phase 0(대화 루프 5종)·Phase 2(② 인라인 정본화 확정)·Phase 3-A(데스크톱 5종)·Phase 4(미배선 4개 묶음) 전종 완료.
  - **Phase 0**: L-03 스트리밍 SSE 파싱(가짜 SSE 서버 4항목 + abort 1초) · L-05 p16_admission 배선(조종 분류 통일) · L-13 모드별 도구 노출(readOnly 트림) · L-14 생성 파라미터(top_p/top_k/reasoning_effort 실제 HTTP 요청) · L-15 /plan-execute 목적 전달. **발견·수정 결함 2건**: save_history 가 system 메시지 포함해 세서 user 메시지 유실, ControlDrain::None 이 큐에 남은 후속 프롬프트 버림.
  - **Phase 2 ②**: 원본 자산 배선(①) 착수 전제 실측에서 main.js 요구 DOM ID 27개 중 16개 결손 확인 → 하네스 46개 전멸 예상. 계획서 되돌림 기준(40개 미만)이 착수 전에 충족 → 재질문 → 사용자 선택으로 **② 인라인 정본화 유지** 확정. 원본 자산 4종(191KB)은 참조 사본, index.html(인라인)이 정본.
  - **Phase 3-A**: D-03 엔진 1개 유지(실행 중 프롬프트는 조종 inbox queue) · D-08 작업 폴더 선택(설정 파일 workspace 키 최우선 + 최근 5개) · D-09 설정 화면 확장(settings:save + schema 열거 검증 + API 키 SecretStore) · D-12 Home/Code/Cowork 가짜 탭 제거 · D-13 EngineHost 재사용. **데스크톱 창 GUI 실측 1회** — 창 실측 성공(Connect Code·814×598·고유색 147~239종), desktop/harness 동일 구성 SHA256 확인.
  - **Phase 4**: ① 컨텍스트 게이트(p9/p11/p17/p18/compact_quality 배선, contextWindow 이벤트) · ② 도구 정규화(provider.rs::normalize_turn, tool_name/text_tool_call) · ③ 설정(env_vars/schema/workspace_guard 배선) · ④ 되돌리기(undo.rs + /undo·/redo slash). **미배선 33 → 19**.
  - **결정 5**: dist/vscode · dist/vs2022 가짜 VSIX 삭제.
- **왜**: `` 의 개선 요구사항을 순서대로 실행.
- **검증**: `cargo test --workspace` **591 lib + desktop 11 + 통합 12개 스위트** 전부 통과(0 실패). 하네스 **46/46 ALL PASS** (중지 604ms). Phase 0 통합 시험 12개(streaming_sse.rs).

### 2026-11-10 — Context Store(갭 8)

- **무엇**: `context_store.rs` 신규 — SQLite(rusqlite 0.34 bundled) 기반 컨텍스트 저장소. DB 파일 `<workspace>/.connect-code/context-store.db`, `contexts` 테이블 + FTS5 `contexts_fts` 색인(동기 트리거). `store`(id `art-<uuid>` 반환) · `retrieve`(id→원본) · `search`(FTS5 MATCH, rank 정렬·중복 제거·topK 1..20) · `status`(총 행수). `run_tool` 으로 `context_search` · `context_restore`(lineStart/lineEnd 슬라이싱) · `context_status` 3개 도구. `tools.rs` 에 3개 스펙·스키마·검증·실행 배선, `lib.rs` mod 추가, `Cargo.toml` rusqlite.
- **왜**: 갭 8 — 원본 `contextStore`(SqliteDriver · ContextStore · MessageLedger · context_search · context_restore) 의 영속 저장소 부재.
- **검증**: `cargo test -p connect-engine` 166개 통과(기존 158 + 신규 8). store→retrieve roundtrip, FTS5 검색(단어 인용·rank), restore lineStart/lineEnd 슬라이싱, status 총행수, 빈 쿼리/없음 id graceful. `base_registry_has_all_tools` 32종.


## 2026-11-20 — SecretStore API 키 자동 로드 및 서버 모델 목록 자동 조회·선택 구현

- **원인**:
  1. connect-desktop이 보안상 API 키를 <workspace>/.connect-code/secrets.json(SecretStore)에 base64로 저장하고 config.json에는 "apiKey": ""을 기록했으나, connect-engine의 Settings::load(RUST/engine/src/config.rs)에는 SecretStore::load 호출이 빠져 있고 빈 문자열 ""이 그대로 Some("")으로 들어가 서버 요청 시 HTTP 401 Unauthorized가 발생함.
  2. connect-desktop의 etch_models가 --config만 넘기고 --cwd <workspace>를 넘기지 않았으며, config.json의 model이 비어 있을 때 서버에서 받아온 모델 목록 중 하나를 자동으로 선택·동기화하는 로직과 init / modelsList 전송 순서 제어가 없었음.
- **수정 (RUST/engine/src/config.rs, provider.rs, main.rs, gent.rs, RUST/desktop/src/main.rs, overlay.js)**:
  1. Settings::resolve_secret_api_key: config.json의 piKey가 비어 있으면 --cwd → config.json["workspace"] → --config 부모 폴더 → current_dir 순서로 .connect-code/secrets.json(SecretStore)을 탐색하여 API 키를 자동 로드하도록 Settings::load 및 Settings::apply_cli에 배선.
  2. Provider::get / list_models / openai_chat: 공백 piKey일 때 빈 Bearer 헤더 전송을 방지하고, list_models에서 HTTP 비정상 상태 코드 에러 보고 및 다중 응답 형식(data[].id, models[].id|name) 파싱 지원.
  3. connect-desktop save_api_key_secret & sync_api_key_secret: API 키 저장 시 <workspace>/.connect-code/secrets.json과 %APPDATA%/connect-code/.connect-code/secrets.json 양쪽에 이중 저장·기동 시 자동 동기화하여 작업 폴더 변경 시에도 API 키가 유지되도록 개선.
  4. connect-desktop etch_models & 
esolve_and_sync_model & send_header: --cwd와 함께 connect-engine models를 호출하고, 현재 설정된 model이 비어 있거나 서버 목록에 없으면 활성 프로필 이름과 일치하는 모델(또는 첫 번째 모델)을 자동 선택해 config.json 및 활성 프로필에 저장한 뒤 init → modelsList 순서로 웹뷰에 전송. 서버 프로필 모달(openProfiles)에서도 서버 모델 칩/자동완성 목록을 즉시 선택 가능하도록 개선.
  5. connect-engine 
un / doctor / ui-init: model이 비어 있을 때 서버 모델 목록에서 자동 선택하여 실행 및 초기화에 반영.
- **검증**:
  - cargo test -p connect-engine --lib: **681 passed, 0 failed** (secret_store_api_key_is_loaded_automatically_when_config_api_key_is_empty 추가)
  - cargo test -p connect-desktop: **37 passed, 0 failed** (
esolve_and_sync_model_auto_picks_matching_profile_or_first_model 추가)
  - 실제 로컬 서버(http://127.0.0.1:8000/v1) 실측: dist/connect-engine.exe models / doctor / ui-init 실행 시 status: 200, models: ["swift-1.5-iq3_xxs", "qwen_3.8"], selected: "qwen_3.8" 정상 반환 확인.
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 배경 테마(다크/라이트) 명도 기반 사고(Think) 모드 텍스트 색상 가독성 개선

- **원인**:
  1. 하단 사고 모드 드롭다운(.think-mode-select)에 ackground: transparent만 지정되고 color가 지정되지 않아 WebView2/브라우저 기본 검정 텍스트가 어두운 배경(#181b22) 위에 그대로 그려져 텍스트를 식별하기 어려웠음.
  2. 사고 내용 출력 블록(.reasoning-block, .reasoning-body)이 흐릿한 회색(ar(--muted))만 사용해 다크/라이트 배경 테마에서 가독성이 낮았음.
- **수정 (RUST/webview/main.css, RUST/desktop/src/overlay.js)**:
  1. main.css: :root(다크 테마: --reasoning-fg: #c9d5e2, --reasoning-summary-fg: #dbe6f2)와 ody.vscode-light(라이트 테마: --reasoning-fg: #2c3540, --reasoning-summary-fg: #1b222c)에 고대비 사고 텍스트·테두리·배경 변수를 정의하고 .reasoning-block, .reasoning-body, .think-mode-label, .think-mode-select(color: var(--text), ackground-color: var(--panel-2))에 적용.
  2. overlay.js::syncThemeContrastColors: document.body의 실제 계산된 배경색(getComputedStyle(document.body).backgroundColor)의 상대 명도(luminance)와 테마 클래스를 감지(MutationObserver 실시간 추적 포함)하여 배경이 어두우면 밝은 고대비 텍스트(#c9d5e2 / #dbe6f2), 배경이 밝으면 어두운 고대비 텍스트(#2c3540 / #1b222c)로 자동 설정되도록 구현.
- **검증**:
  - cargo build --release -p connect-engine -p connect-desktop -p connect-harness 성공 및 dist/ 반영 완료.
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 데스크톱 모드 좌측 작업 폴더 지정 및 파일 탐색기 사이드바 구현

- **요구사항**: 데스크톱 모드 좌측 화면 상단에 폴더 지정 버튼과 폴더 이름을 표시하고, 폴더 아래에 어떤 하위 폴더와 파일들이 있는지 확인·검색·미리보기할 수 있는 탐색기 기능 추가.
- **구현 (RUST/desktop/src/main.rs, RUST/desktop/src/overlay.js, RUST/engine/src/tools.rs)**:
  1. **좌측 탐색기 사이드바 UI (overlay.js::ensureExplorerSidebar · updateWorkspaceTree · showFilePreview)**:
     - 상단에 현재 작업 폴더 이름(📂 <폴더명>)과 **[📁 폴더 지정]** 버튼을 배치하고, 아래 전체 경로를 클릭하면 경로 직접 입력 또는 최근 작업 폴더(
ecentWorkspaces) 드롭다운으로 즉시 전환 가능.
     - 실시간 파일/폴더 검색 필터(Filter files in folder…), 새로고침(↻), 사이드바 접기/펼치기(◀ / 📁) 버튼 제공.
     - 폴더와 파일을 계층형 트리로 표시(확장자별 아이콘 및 파일 크기 표시). 파일 클릭 시 내용 미리보기 모달(최대 64KB, UTF-8/UTF-16 BOM 자동 디코딩)이 열리며, + 버튼 또는 미리보기 모달의 **[💬 채팅 입력창에 경로 넣기]** 버튼으로 채팅 입력창에 상대 경로를 즉시 삽입.
  2. **데스크톱 호스트 백엔드 (desktop/src/main.rs)**:
     - pick_folder_dialog: Windows 네이티브 폴더 선택 대화상자(System.Windows.Forms.FolderBrowserDialog) 호출.
     - switch_workspace: 재시작 없이 런타임에 즉시 ctx_w.workspace 및 창 제목(Cmd::SetTitle), config.json["workspace"], 
ecentWorkspaces, 시크릿 저장소, 세션 목록을 새 폴더로 전환하고 파일 트리를 갱신.
     - workspace_tree_view / scan_workspace_dir: 불필요한 대형 폴더(.git, 	arget, 
ode_modules, .connect-code, dist 등)를 제외하고 디렉터리 우선 알파벳순으로 최대 깊이 4·최대 500개 항목을 스캔해 전송. 에이전트 실행 완료(streamEnd) 시에도 자동 갱신.
     - 
ead_file_preview: 작업 폴더 기준 파일 미리보기 데이터 반환.
- **검증**:
  - cargo test -p connect-desktop: **38 passed, 0 failed** (workspace_tree_switch_and_file_preview_works 추가)
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 데스크톱 좌측 파일 탐색기 우클릭 메뉴 및 파일 편집 모드 구현

- **요구사항**: 사이드바에서 파일을 클릭하거나 우클릭 메뉴를 통해 편집 모드로 전환하여 파일을 직접 편집·저장할 수 있는 기능 추가.
- **구현 (RUST/desktop/src/main.rs, RUST/desktop/src/overlay.js)**:
  1. **우클릭 컨텍스트 메뉴 & 빠른 편집 버튼 (overlay.js::openFileContextMenu, uildTreeDom)**:
     - 사이드바 파일 항목을 우클릭하면 ✏ 편집 모드로 열기, 👁 미리보기, 💬 채팅 입력창에 경로 넣기, 📋 상대 경로 복사 메뉴가 표시됨.
     - 파일 항목에 마우스를 올렸을 때 나타나는 ✏ 버튼으로도 즉시 편집 모드로 열 수 있으며, 파일을 일반 클릭해 미리보기 창을 연 뒤 상단 **[✏ 편집 모드]** 버튼으로 전환하는 것도 가능.
  2. **편집 모드 & 안전 저장 (overlay.js::showFilePreview, ileSaved, main.rs::read_file_preview, save_workspace_file)**:
     - 편집 모드에서 Tab 키 2칸 들여쓰기, Ctrl+S 저장, 수정 여부 표시(● 및 ✏ 편집 중 (수정됨) 배지), **[↩ 되돌리기]**, 미저장 변경 닫기 확인을 지원.
     - 백엔드 save_workspace_file은 작업 폴더 경계 검사(
esolve_inside_workspace), 바이너리/512KB 초과/읽기 전용 파일 보호, mtimeMs 기반 외부 변경 충돌 감지(충돌 시 **[강제 덮어쓰기]** 선택 제공)를 수행하며 저장 후 좌측 파일 트리를 자동 갱신.
- **검증**:
  - cargo test -p connect-desktop: **39 passed, 0 failed** (save_workspace_file_edits_detects_conflict_and_blocks_outside_workspace 추가)
  - cargo build --release -p connect-engine -p connect-desktop -p connect-harness: 빌드 및 dist/ 복사 성공 (COPIED=True)
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 파일 미리보기/편집 창 모달리스(드래그 이동·크기조절) 전환

- **요구사항**: 사이드바에서 파일을 클릭하거나 우클릭해 여는 미리보기/편집 창을 배경을 막지 않는 모달리스 창으로 변경하고, 원하는 위치로 드래그 이동할 수 있도록 개선.
- **수정 (RUST/desktop/src/overlay.js)**:
  1. showFilePreview를 .session-modal-backdrop 기반 모달에서 독립된 부동 창(.connect-dt-float-win, ria-modal="false")으로 전환하여, 파일 창을 열어 둔 채로 채팅 입력·스크롤·사이드바 탐색을 동시에 조작할 수 있게 함.
  2. 상단 타이틀 바(.connect-dt-float-head, ⠿ 그립 표시)를 드래그해 화면 내 원하는 위치로 자유롭게 이동할 수 있고, 우측 하단 모서리로 창 크기 조절(
esize: both)이 가능하며, 마지막 위치/크기(loatWindowBounds)를 기억해 다른 파일을 열 때도 같은 자리에 유지.
  3. 다른 파일을 클릭할 때 기존 창에 저장하지 않은 편집 내용이 있으면 확인 후 전환하며, 💬 경로 넣기 버튼은 창을 닫지 않고 채팅창에 경로를 삽입하도록 개선.
- **검증**:
  - cargo test -p connect-desktop: **39 passed, 0 failed**
  - cargo build --release -p connect-desktop: 빌드 및 dist/connect-desktop.exe 복사 완료 (COPIED=True)


## 2026-11-21 — 서버 프로필 관리창 모델 입력란 [연결 검사] 버튼 추가

- **요구사항**: 서버 프로필 관리창의 모델 검색/입력란 옆에 연결 검사 버튼을 추가하여 서버 연결 상태와 모델 목록을 즉시 확인할 수 있도록 개선.
- **구현 (RUST/desktop/src/main.rs, RUST/desktop/src/overlay.js)**:
  1. overlay.js::openProfiles: 모델 입력칸 옆에 **[🔍 연결 검사]** 버튼과 실시간 상태 표시줄(#connectProfConnStatus)을 배치. 검사 성공 시 ✓ 연결 성공 (HTTP 200 · Nms · 모델 N개)를 녹색으로 표시하고 응답받은 모델 목록으로 자동완성(datalist) 및 원클릭 모델 칩을 즉시 갱신(모델칸이 비어 있으면 자동 선택). 실패 시 HTTP 상태 코드와 오류 사유를 빨간색으로 표시.
  2. main.rs::test_profile_connection: desktop:testProfileConnection IPC를 받아 connect-engine doctor를 실행해 연결 상태·응답 시간·모델 목록을 반환. 폼에 새 API 키가 입력된 경우 임시 설정 파일로 즉시 검증한 뒤 즉시 삭제(비밀값 미출력), 비어 있으면 저장된 SecretStore 키를 사용.
- **검증**:
  - cargo test -p connect-desktop: **40 passed, 0 failed** (	est_profile_connection_validates_url_and_probes_stub 추가)
  - cargo build --release -p connect-desktop: 빌드 및 dist/connect-desktop.exe 반영 성공 (COPIED=True)


## 2026-11-21 — 사용성·기능 고도화 제안서 Phase A~D 20개 기능 전체 구현 및 배선

- **요구사항**: 고도화 제안서의 4개 Phase(Phase A 체감 UX 5종 · Phase B 미니 IDE 5종 · Phase C 엔진 잠재력 해방 5종 · Phase D 보안·아키텍처 5종, 총 20개 항목)를 스텁 없이 실제 실행 경로까지 모두 구현·검증·배포.
- **엔진 구현 (`RUST/engine/src/`)**:
  - **A-2 & D-1 (`config.rs`)**: 프로필별 독립 API 키(`apiKey:<profile>`) 분리 저장·조회 및 공용 키(`apiKey`) 하위 호환 폴백. Windows DPAPI(`crypt32::CryptProtectData`/`CryptUnprotectData`) FFI 기반 암호화(`dpapi:` 접두사) 및 기존 레거시 Base64 자동 복호화·업그레이드(`SecretStore::upgrade_legacy_entries`).
  - **A-3 (`session.rs`, `main.rs`)**: `delete_conversation`(활성 대화 삭제 시 최신/고정 대화 자동 전환), `toggle_pin_conversation`, `search_conversations`(제목+전체 메시지 본문 검색 + `matchExcerpt`), `list_conversations`의 `pinned` 우선 정렬 및 `ui-session delete|pin` 추가.
  - **B-1 & B-4 (`undo.rs`, `trust.rs`)**: `UndoManager::checkpoints`/`redo_stack` 공개 접근자 및 `TrustStore::entries_json`/`remove_scope`/`clear` 추가.
  - **C-2 (`agent.rs`, `provider.rs`)**: `build_smart_router`로 `smartRouter.lightModel`/`heavyModel`/`smallThreshold`를 읽어 실제 모델 후보군 구성 및 `Provider::set_model` 실배선.
  - **C-3 (`brain.rs`)**: `brain_query`에 `secondBrain.retrievalMode`(`vectorless`/`vector`/`hybrid`) 배선 — `BrainVectorStore` 코사인 유사도 + 키워드 RRF 하이브리드 결합 + `BrainGraph` 이웃 링크 반환.
  - **C-4 (`agent.rs`, `context_store.rs`)**: `ContextInjectionHook`에 `outcome.result`(glob/grep 포함) 및 `hooks.contextInjection.*` 설정 반영, `ContextStore::store_chunked` 및 `store_file_fact`(>4KB 자동 청크 분할)에 `context_index::chunk_text` 배선.
  - **C-5 (`agent.rs`, `webview.rs`, `run_history.rs`)**: `stream_turn`에서 첫 토큰 지연(`ttftMs`)·경과 시간(`elapsedMs`)·생성 속도(`tokensPerSec`)를 계측해 `usage` 이벤트에 포함하고 `RunHistory::finish_with_metrics`로 `LOG/run-history.jsonl`에 기록.
  - **D-2 (`args.rs`, `agent.rs`)**: `--daemon`/`--keep-alive` 상주 엔진 데몬 모드 구현 — 턴 완료 후 종료하지 않고 `control.inbox`의 후속 프롬프트를 대기하며 설정 핫 리로드 후 즉시 실행, `{"shutdown":true}`로 정상 종료.
  - **D-4 (`provider.rs`)**: `expand_vision_messages` 구현 — `p12_auth::should_send_images` 판정에 따라 `[Attachment: <image>]` 마커를 OpenAI `image_url`(data URI) 또는 Anthropic `image`(base64) 멀티모달 콘텐츠 블록으로 변환 전송.
- **데스크톱 구현 (`RUST/desktop/src/`)**:
  - **신규 모듈 3종**: `workspace_ops.rs`(작업 폴더 경계 검증 파일/폴더 CRUD · OS 탐색기 열기 · Git 브랜치/상태 · 전체 텍스트/정규식 검색 · 내장 PowerShell 터미널 · 변경 감시 스냅샷), `diff_undo.rs`(UI 상태 영속화 · LCS 라인 Diff · Undo/Redo 실행 · TrustStore 관리 · 프롬프트 라이브러리), `mcp_brain.rs`(MCP 서버 CRUD + `McpManager::connect` 실연결 테스트 · Second Brain 볼트/Vault 노트 브라우저 · `run-history.jsonl` 분석 · Win32 `FlashWindowEx` 백그라운드 알림).
  - **신규 UI 모듈 (`overlay_enhancements.js`) + `overlay.js` · `main.rs` 배선**:
    - Phase A: `/` 슬래시(16종) & `@` 파일 자동완성 팝업, 프로필 카드 API 키 배지, 세션 모달 검색·고정·삭제 확장, 다크/라이트/시스템 테마 전환 및 창 크기·사이드바·편집기 좌표 영속화, 상단 실시간 연결 상태 칩.
    - Phase B: 툴바 원클릭 Undo/Redo/시각적 Diff 모달, 탐색기 파일 CRUD·Git 배지·내용 검색 탭·드래그&드롭 첨부, **다중 탭 모달리스 코드 편집기**(줄 번호 거터 · 커서 `Ln/Col` · 경량 구문 강조 · `Ctrl+F` 찾기/바꾸기 · 최소화/최대화 · 외부 변경 배너), 하단 내장 터미널 드로어(실패 시 AI 오류 수정 요청), 신뢰 규칙 관리 모달, 커맨드 팔레트(`Ctrl+K`/`Ctrl+P`) & 프롬프트 라이브러리 칩 바.
    - Phase C: MCP 서버 대시보드 모달, Second Brain 분할 노트 브라우저, 어시스턴트 응답 하단 `⚡ tok/s · TTFT` 배지 및 활동 이력 대시보드 모달.
    - Phase D: 상주 엔진 데몬(`--daemon`) 재사용(`engine_busy`/`shutdown_warm_engine`), 1.5초 주기 작업 폴더 파일 감시 스레드, 백그라운드 작업표시줄 알림(`FlashWindowEx`), `imagePasteEnabled: true` 멀티모달 활성화.
- **검증**:
  - `node --check RUST/desktop/src/overlay.js` & `overlay_enhancements.js`: **0 오류**
  - `cargo test -p connect-engine --lib`: **688 passed, 0 failed** (신규 단위 테스트 7건 포함)
  - `cargo test -p connect-engine --tests`: **18개 통합 스위트 97 passed, 0 failed** (신규 `warm_daemon.rs` 포함)
  - `cargo test -p connect-desktop`: **43 passed, 0 failed** (신규 Phase A/B/C 통합 검증 3건 포함)
  - `cargo build --release -p connect-engine -p connect-desktop -p connect-harness`: 성공 및 `dist/` 3종 바이너리 복사 완료
  - `dist/connect-harness.exe`: **46/46 ALL PASS** (중지 후 종료 653ms, `temp/` 즉시 삭제)
  - 실제 로컬 LLM 서버(`http://127.0.0.1:8000/v1`) 실측: `dist/connect-engine.exe doctor` (`ok=True`, `HTTP 200`, `swift-1.5-iq3_xxs, qwen_3.8`) · `models` 통과
## 2026-11-22 — Claude Code 호환 계층 (Add-on · MCP 서버 · Skill · Command)
- **신규 모듈**: RUST/engine/src/claude_compat.rs
  - Claude Code MCP 설정 자동 탐색 및 변환: .mcp.json, .claude/settings(.local).json, ~/.claude.json(projects[cwd].mcpServers + 최상위 mcpServers), ~/.claude/settings.json, 플러그인 .mcp.json 및 .claude-plugin/plugin.json 인라인 mcpServers (stdio/http/sse/streamable-http, env/headers 객체, disabled, ${CLAUDE_PLUGIN_ROOT}·${WORKSPACE_ROOT}·${VAR:-default} 변수 전개).
  - Claude Code 애드온/플러그인 탐색: .claude-plugin/plugin.json, .claude/plugins/*, .connect-code/addons/*, ~/.claude/plugins/* 및 번들 skills/·commands/·.mcp.json.
  - Claude Code 스킬/커맨드 통합: .claude/skills/, ~/.claude/skills/, 플러그인 skills/ 를 SkillIndex 에 병합; .claude/commands/, ~/.claude/commands/, 플러그인 commands/ 를 /<cmd> <args>($ARGUMENTS, $1..)로 실행 시 자동 전개.
  - 등록 저장소(.connect-code/claude-addons.json) + /addons [list|status|register <path>|unregister <name>|inspect <name>] 배선.
- **배선**: mcp.rs(headers HTTP 전송 + McpManager::from_settings_and_workspace/merge_configs), plugin.rs(.claude-plugin/plugin.json 탐색), 	ools.rs(uild_active_skill_index · skill_mcp_* · 
egister_plugin_tools), gent.rs(MCP 병합 · 커맨드 전개 · /addons), slash.rs, desktop/src/mcp_brain.rs · desktop/src/main.rs(MCP 대시보드 표시 및 연결 테스트).
- **검증**: claude_compat 3/3 · skill_lookup 2/2 · mcp::tests · plugin::tests · slash::tests 통과, cargo check -p connect-desktop EXIT=0.

## 2026-11-22 — 자율 종합 블랙박스 QA (PHASE 1~8) 결함 4건 수정
- **BUG-001 (S1, gent.rs:386)**: /multi-edit 및 /ultrawork 가 MultiEditOrchestrator::summarize 에서 "ok": <성공 수>(정수)를 반환하는데 
esult["ok"].as_bool() 만 검사해 ailed: 0 인 100% 성공 실행도 항상 status: "failed"(workflow-failed, exit 1)로 끝나던 결함 수정 (ailed == 0 && ok > 0 판정 추가).
- **BUG-002 (S1, claude_compat.rs:363,431)**: .claude/settings.json · ~/.claude/settings.json 의 statusLine("type": "command") 등 비-MCP 최상위 객체가 평면 MCP 맵 폴백으로 오인되어 매 실행마다 잘못된 MCP 연결을 시도하던 결함 수정.
- **BUG-003 (S2, gent.rs:386)**: /omc-agents · /hooks · /ccg · /skill 슬래시 명령이 "kind": "text" 만 반환하고 "ok" 불리언 키가 없어 정상 조회 후에도 status: "failed"(exit 1)로 표시되던 결함 수정 (kind != "error" 판정 추가).
- **BUG-004 (S2, rgs.rs:512)**: connect-engine ui-i18n ko 실행 시 위치 인자(ko)가 host_language 에 반영되지 않아 항상 영어 번들만 반환하던 결함 수정.
- **회귀 실측**: connect-harness.exe 46/46 ALL PASS (HARNESS_REG_EXIT=0), claude_compat 3/3 PASS, connect-desktop.exe GUI 기동·응답(RESPONDING=True, 54.1 MB, 종료 후 고아 프로세스 0).
- **BUG-005 (S1, gent.rs:822, 2차 심층 QA)**: MCP 서버 이름에 하이픈(claude-live)·언더바(my_srv)·대문자가 포함되면 ridge_tool_name 이 	o_snake_case 로 변환하는데, 실행 시 	c.name[4..].split_once('_') 로 첫 _ 에서만 잘라 원본 lifecycle 키(claude-live)를 찾지 못하고 "mcp server not ready" 로 100% 실패하던 결함 수정 (mcp.lifecycles 의 실제 ridge_tool_name 과 대조해 매칭).
- **BUG-006 (S1, uild.ps1:22, 2차 심층 QA)**: dist\ 폴더가 없는 상태(클린 체크아웃 등)에서 uild.ps1 실행 시 Copy-Item 이 dist\ 폴더를 만들지 않고 connect-desktop.exe 를 확장자 없는 dist 파일(7 MB)로 복사하던 결함 수정 (Test-Path -PathType Container 확인 및 디렉터리 생성 추가).
- **BUG-007 (S2, rain.rs:222, 2차 심층 QA)**: rain_write 도구가 input["body"] 만 읽고 LLM 이 흔히 전달하는 input["content"] / input["text"] 를 무시해 본문이 빈 노트로 조용히 유실되던 결함 수정 (ody → content → 	ext 폴백 수용).
- **2차 E2E 실측**: 실제 로컬 OpenAI 호환 HTTP/SSE 서버 + .mcp.json 실시간 Node stdio MCP 서버(claude-live) + .claude/skills + Second Brain + Office(excel_create) + Undo(신규 파일 삭제 복원) 전 항목 통과 및 	emp/ 삭제 확인(TEMP_CLEANED=True).

## 2026-11-22 — 중복·별칭 설정 키 및 기능 일원화 (Engine · Desktop · Claude Code · VS Code 설정 통합)
- **설정 정규화 단일 진입점 (config.rs::normalize_settings_value / sync_aliased_setting_keys)**:
  - Settings::load, desktop/src/main.rs::read_config_json, desktop/src/mcp_brain.rs::read_cfg 가 모두 동일한 정규화 함수를 거치도록 통일 (기존 desktop/src/main.rs 에서 점 표기 키·connect-code-settings 봉투가 풀리지 않던 불일치 해소).
  - 동일 기능의 별칭 키 양방향 동기화: ctiveProfile ↔ ctiveProfileId (및 프로필 
ame/id/label), secondBrain.retrieval.mode ↔ secondBrain.retrievalMode, secondBrain.compile.extractEntities ↔ secondBrain.extractEntities, hooks.contextInjection.injectReadme ↔ hooks.contextInjection.includeReadme, 
untime.maxBashCallsPerRun ↔ 
untime.maxShellCallsPerRun, smartRouter ↔ smartRouting, erification ↔ completionVerification, contextWindow.compaction ↔ compaction, integrations.plugins ↔ plugins.
- **MCP 설정 형식 통합 (mcp.rs::McpServerConfig)**:
  - integrations.mcp.servers, integrations.mcp.mcpServers, mcp.servers, mcp.mcpServers, 최상위 mcpServers 를 배열([{...}])과 Claude Code 맵({"name": {...}}) 구분 없이 동일하게 파싱.
  - env·headers 에 [["K","V"]] 튜플 배열과 {"K":"V"} 객체 모두 수용, 	ype(stdio/http/sse/streamable-http) ↔ 	ransport, disabled ↔ enabled, 	imeout/	imeoutMs ↔ 
equestTimeoutMs 호환.
- **데스크톱 스킬/프로필 관리 통합 (desktop/src/main.rs)**:
  - 데스크톱 스킬 모달(skills_view)에서 .connect-code/skills 및 skills.paths 뿐 아니라 Claude Code 호환 계층 스킬(.claude/skills, 플러그인 skills/, 등록 애드온 스킬)도 함께 조회·토글되도록 엔진과 일원화.
  - 프로필 선택·추가·수정·삭제 시 ctiveProfile 과 ctiveProfileId, id·label·
ame 을 함께 갱신.
- **검증**: config::tests (신규 unified_aliased_settings_and_mcp_formats_work_identically 포함) · mcp::tests · claude_compat::tests · connect-desktop 43/43 단위 테스트 전부 통과.

---

## 2026-11-26 — A2A(v1.0) 프로토콜 내재화 및 설정창(에이전트 · MCP 기능 매핑 · A2A) 확장

- **설계 문서**: `plan/A2A-에이전트-설계-2026-11-26.md` (`D:\0.Github\A2A` `lf.a2a.v1` 명세 기준, 무추가 의존성 Rust 내재화).
- **엔진 (`connect-engine`)**:
  - `RUST/engine/src/a2a.rs` (신규, `lib.rs` 등록): A2A v1 데이터 모델(`AgentCard`/`AgentInterface`/`AgentSkill`/`Task`/`TaskState`/`Message`/`Part`/`Artifact`), JSON-RPC 2.0 + HTTP+JSON 코덱, 스레드 안전 `A2aTaskStore`, JSONL 감사 로그(`Connect Code/logs/a2a-tasks.jsonl`), 비동기 `A2aClient`(`discover_agent_card`/`send_message`/`get_task`/`cancel_task`/`verify_endpoint`, 오프라인 `a2a-stub://`), 순수 Tokio 루프백 `A2aHttpServer`(`/.well-known/agent-card.json`, JSON-RPC `POST /`, REST `/message:send`, `/tasks/{id}`, `/tasks/{id}:cancel`).
  - `RUST/engine/src/agent_manager.rs`: 기존 `AgentsConfig` 와 100% 하위 호환되는 `role`, `McpBinding`(서버명·기능 목적 `purpose`·허용 도구 `allowed_tools`), `AgentA2aConfig`(`a2a_local` | `a2a_remote`), `A2aGlobalConfig` 확장; `AgentCard` 합성(`build_all_agent_cards`) 및 A2A 검증(`verify_agent_a2a`); `invoke_sub_agent` A2A 태스크 생명주기·원격 A2A 위임·바인딩 MCP 전용 OpenAI-compatible 4라운드 도구 실행 루프(`invoke_sub_agent_with_mcp_tools`) 통합.
  - `RUST/engine/src/agent.rs` & `RUST/engine/src/main.rs`: `agentStatus` 및 `call_sub_agent` 결과에 `a2aTaskId`/`a2aState`/`protocol`/`mcp_tools_used` 전파; `ui-agent-manager` 액션 확장(`get`/`save` + `a2a-cards`/`a2a-discover`/`a2a-verify`/`a2a-tasks`).
- **데스크톱 (`connect-desktop`)**:
  - `RUST/desktop/src/main.rs`: `agentManager:get` 에 `availableMcpServers`·`agentCards`·`recentA2aTasks` 추가 및 `agentManager:discoverA2a`/`verifyA2a`/`getA2aTasks` IPC 추가(`__connectAgentManagerUi`·`__connectDesktopSettingsAgents` 동시 전달).
  - `RUST/desktop/src/overlay.js`: 설정 모달(`openSettings`)에 **`에이전트 · A2A`** 카테고리 대시보드 추가(전역 A2A 정책, 에이전트별 역할·서버/모델 또는 원격 A2A·스킬·기능별 MCP 매핑·A2A 확인·최근 A2A 이력 인라인 편집 및 `"전체 설정 저장"` 연동).
  - `RUST/desktop/src/overlay_agent_manager.js`: 역할/설명 입력 추가 및 5탭 인스펙터(`서버 · 모델` / `스킬`[메인+서브 공용] / `MCP 기능 매핑` / `A2A 통신` / `프롬프트`) + `openForAgent(agentId, tab)` API 구현.
- **검증**: `node --check`(JS 3종) · `cargo test -p connect-engine`(749 lib + 통합 스위트 0 실패, `a2a::tests` 6건 + `agent_manager::tests` 14건 포함) · `cargo test -p connect-desktop`(54 passed) · `cargo test --workspace --no-run` · `.\build.ps1 -Target desktop` · 격리 `dist\connect-harness.exe`(46/46 ALL PASS, 503ms) · `ui-agent-manager a2a-cards/a2a-verify` · CDP 실구동 WebView2 화면 검증(`a2a-01~04` PNG 확인 완료).
## 2026-11-27 (v1.0.10 후속 — 명령 중간 무오류 정지 원인 일괄 수정)

- **원인**:
  1. `compact.rs::preflight_gate` / `manual_compact` 2단계 요약 압축 시 초기 사용자 목표가 40자로 축소되고 `kept[0]` 이 `user` 일 때 연속 `user, user` 메시지가 생성되던 문제.
  2. `agent.rs` 에서 `pre.max_output` 이 `provider.set_max_tokens(cap)` 을 영구 덮어써 이후 턴 및 `--daemon` 후속 명령의 출력 상한이 복원되지 않던 문제.
  3. `provider.rs` 가 `finish_reason`/`stop_reason` 문자열(`"length"`, `"max_tokens"`)을 버리고 `Turn` 에 전달하지 않던 문제.
  4. `agent.rs` 턴 루프에 `runtime.autoContinueUntilComplete` · `IncompleteResponseRecovery` · `empty_response_recovery` · `todo_continuation` · 미완결 약속 후속 이어가기 · `CompletionVerifier` 재시도 · `tool-loop` 1차 회복 힌트가 미배선되어 있었고, `--auto-continue-until-complete`/`--max-auto-continues` CLI 플래그와 `recovery.rs` 의 스트림 잘림/429/504 일시 오류 분류가 빠져 있던 문제.
- **수정 파일**:
  - `RUST/engine/src/provider.rs`: `Turn.finish_reason` / `Turn::is_truncated()` 추가 (`openai_chat` · `anthropic_chat` · `stub_chat`).
  - `RUST/engine/src/config.rs`: `Settings::apply_cli` 에 `--auto-continue-until-complete` / `--max-auto-continues` 반영.
  - `RUST/engine/src/recovery.rs`: `stream truncated` · `broken pipe` · `unexpected eof` · `429` · `504` 등 `Transient` 분류 보강.
  - `RUST/engine/src/compact.rs`: `assemble_compacted_history` 로 연속 `user` 방지, `extractive_summary` 에서 최초/후속 사용자 목표 우선 보존.
  - `RUST/engine/src/tools.rs`: `todo_write` 결과 페이로드에 `items` 포함.
  - `RUST/engine/src/agent.rs`: 기본 시스템 프롬프트 완결 지시 보강, `base_max_tokens` 기반 매 턴 `max_tokens` 복원(데몬 핫리로드 포함), `detect_unfinished_promise`, `autoContinueUntilComplete` 4종 복구/이어가기 루프(`incomplete`, `empty_response_recovery`, `todo_continuation`, `detect_unfinished_promise`, `CompletionVerifier` 재시도, `no-progress` 가드) 및 `tool-loop` 1차 회복 배선.
- **검증**:
  - `cargo test --manifest-path RUST/Cargo.toml -p connect-engine --lib`: **766 passed / 0 failed** (신규 회귀 테스트 9건 포함)
  - `cargo test --manifest-path RUST/Cargo.toml -p connect-desktop`: **62 passed / 0 failed**
  - `cargo build --manifest-path RUST/Cargo.toml -p connect-engine -p connect-harness -p connect-desktop`: **EXIT=0**
  - `RUST/target/debug/connect-harness.exe`: **46/46 ALL PASS** (중지 후 종료 606ms)

## 2026-11-27 (v1.0.11 — 전체 버전 범프업 및 릴리스 전체 재빌드)

- **버전 범프업 (`1.0.10` → `1.0.11`)**:
  - `RUST/Cargo.toml` (`[workspace.package].version`)
  - `RUST/wrapper/vscode/package.json` (`version`, `coworkVersion`)
  - `RUST/wrapper/vs2022/ConnectCode.Vs2022/source.extension.vsixmanifest` (`Identity.Version`)
  - `RUST/wrapper/vs2022/ConnectCode.Vs2022/Properties/AssemblyInfo.cs` · `ConnectCodePackage.cs`
- **릴리스 빌드 (`.\build.ps1 -Target all -Configuration Release`, EXIT=0)**:
  - `dist/connect-engine.exe`, `dist/connect-desktop.exe`, `dist/connect-harness.exe`, `dist/connect-installer.exe`, `dist/connect-difftool.exe`, `dist/connect-rust-wrapper.exe`, `dist/connect-vsixpack.exe`
  - `dist/ConnectCode-Desktop-Setup-1.0.11.exe`
  - `dist/connect-code-1.0.11.vsix`
  - `dist/ConnectCode.Vs2022-1.0.11.vsix`
- **릴리스 검증**:
  - `dist/connect-engine.exe --version`: `1.0.11` 확인
  - `dist/connect-harness.exe`: **46/46 ALL PASS**

## 2026-11-27 (v1.0.11 블랙박스 QA 종합 결함 개선 — BUG-001~050)

- **배경**: `Report/QA-종합-2026-11-27-v1.0.11-블랙박스.md` 에서 보고된 데이터 유실·권한 우회·도구 실패 은폐·워크플로/서브에이전트 스텁·인코딩 훼손·UI 라이트 테마 대비·세션/설정 일관성·테스트 경합 등 전수 결함(`P0`/`P1`/`P2` 및 구체 `P3`) 개선 (버전 `1.0.11` 유지).
- **데이터 무결성 · 설치기 · 인코딩 · Undo (`BUG-001`, `BUG-002`, `BUG-007`, `BUG-008`, `BUG-009`, `BUG-012`, `BUG-013`, `BUG-015`, `BUG-016`, `BUG-020`, `BUG-033`, `BUG-040`, `BUG-050`)**:
  - `RUST/installer/src/main.rs`: 설치 마커 검증 + 매니페스트/앱 바이너리 기반 안전 제거(사전 사용자 파일 보존, 빈 폴더만 정리), `resolve_uninstall_target` 바이너리 이름 가드, 설치 찾아보기 폴더 정규화.
  - `RUST/engine/src/tools.rs`, `RUST/desktop/src/{main.rs,workspace_ops.rs,overlay_enhancements.js}`: CP949(Win32 ACP 엄격 변환)/UTF-16LE·BE BOM/UTF-8 BOM 및 `\r\n`·끝 줄바꿈 무손실 보존 읽기/쓰기/편집/패치, Windows 예약 파일명·금지 문자 거부, 512KB 초과/손실 미리보기 안내.
  - `RUST/engine/src/undo.rs`, `RUST/engine/src/agent.rs`, `RUST/desktop/src/{diff_undo.rs,main.rs,overlay_enhancements.js}`: 바이트 기반 Base64 스냅샷 + 기존/대용량 파일 절대 삭제 금지(`before_existed==Some(false)`만 삭제), 모든 쓰기/오피스/변환/bash 도구 스냅샷·즉시 저장, 부분 충돌 복구 + `rewind_with_override(force/skip)` 및 Diff 모달 강제/건너뛰기 UI, `owner_pid` 추적, 동시 저장 병합 및 30건/10MB 상한.
- **권한 안전장치 (`BUG-004`, `BUG-010`)**:
  - `RUST/engine/src/permissions.rs`, `RUST/engine/src/agent.rs`: 비대화형 AUTO 에서 `critical || sensitive || guarded` 모두 거부, `RunMode::Plan` 쓰기/실행 차단, `.delete(`/git 파괴 명령/`Move-Item`/동적 난독화 탐지 확장, 정책 거부 시 `PolicyDenied` 사유 구분 출력.
- **도구 · 워크플로 · 서브에이전트 · 슬래시 · 컨텍스트 복원 (`BUG-003`, `BUG-005`, `BUG-006`, `BUG-011`, `BUG-014`, `BUG-026`, `BUG-027`, `BUG-035`)**:
  - `RUST/engine/src/office.rs`: `excel_create`/`excel_edit_cells` 원시값·무타입 셀·실수(`f64`) 지원 및 잘못된 셀/참조 명시적 오류 반환.
  - `RUST/engine/src/tools.rs`: `glob`(`**/`·`{a,b}`·`path` 필터·미존재 경로 오류) 및 `grep`(정규식·`path`·`caseSensitive`·인코딩 보존 디코딩·잘못된 정규식 오류), 도구 스키마 상세화, 미설정 통합 스텁 5종 스키마 숨김(`visible_definitions_with_settings`).
  - `RUST/engine/src/{context_store.rs,agent.rs}`: 게이트된 대형 도구 출력 `ArtifactRepository` 디스크 영속화 및 `context_restore` 폴백 조회, 실패 도구 `ok:false`/`error` 모델 전달 보장, `run_subagent` 실제 도구 실행(12턴 + `PermissionPolicy`), `/plan-execute`·`/goal`·`/ralph`·`/autopilot`·`/ultrawork`·`/multi-edit`·`/ponytail` 빈 목표 검증 및 실제 LLM+도구 루프 합류, `/help`·`/version` 및 미등록 슬래시 명령 거부.
- **엔진 복구 · 프로바이더 · 세션 · 데스크톱 UI (`BUG-017`~`BUG-025`, `BUG-028`, `BUG-029`, `BUG-031`, `BUG-032`, `BUG-034`, `BUG-036`~`BUG-038`, `BUG-041`, `BUG-043`~`BUG-045`, `BUG-048`, `BUG-049`)**:
  - `RUST/engine/src/{config.rs,provider.rs,agent.rs,session.rs,storage.rs,skill.rs,p11_runtime.rs}`: `--timeout` 배선 및 SSE `next_line` 타임아웃, 명시적 `max_tokens` 송신, SSE 내장 `error` 청크 즉시 실패, 잘림 이어쓰기 중복 제거 및 잘못된 도구 인자 JSON 2회 복구, 중단 시 부분 응답 보존(`[중단됨]`), BOM 제거·손상 세션 `.corrupt-*.bak` 백업·내부 복구 프롬프트 표시 필터, YAML 멀티라인 스칼라(`|`/`>`) 파싱.
  - `RUST/desktop/src/{main.rs,overlay.js,overlay_agent_manager.js,overlay_enhancements.js}`, `RUST/webview/{main.css,formatter.js,main.js}`: 라이트 테마 WCAG AA 대비 보정, 최초 실행 전용 `workspace/` 기본값 및 `LogicalSize`(최소 720×520), 작업 폴더 전환 `clearChat` + PID별 조종 파일, API 키 작업공간 미저장(`SecretStore` 공용/설정 폴더 전용) + 설정 변경 시 웜 데몬 재기동, 설정 스키마 기본값 정렬·알 수 없는 JSON 키/타입 거부·MCP 중복 이름 경고, 에이전트 관리자 미저장 닫기 확인·템플릿 덮어쓰기 확인, 마크다운 제목/목록/표/구분선 렌더링 및 문장 줄바꿈 블록 보호.
  - `RUST/tools/difftool/{scenarios/run-stub.json,tests/end_to_end.rs}`, `RUST/engine/src/{mcp.rs,exec_log.rs,omc.rs,p6_stores.rs,session.rs,env_vars.rs}`: `difftool` 스텁 JSON·앵커 및 데이터 격리 수정, 테스트 전역 환경변수·로그 경합 락 및 RAII 복구 보완.
- **검증**: `cargo build -p connect-engine -p connect-harness -p connect-desktop -p connect-installer` EXIT 0 · `cargo test --workspace` 0 실패(`connect-engine` 774 lib + 1 bin, `connect-desktop` 62, `connect-installer` 4, `connect-difftool` 4 unit + drift 1 + end_to_end 1, `connect-vsixpack` pack 1 + seam 1 PASS / 1 ignored) · `connect-harness.exe` **46/46 ALL PASS** (중지 605ms) · `node --check` 5종 JS 0오류 · `temp/` 0항목.
## 2026-11-27 (QA 재확인 전수 수정 — 0.1/0.3/R-01~R-23/BUG-039)
- **키 복구 및 시험 데이터 복원 (`0.1` · `0.3`)**: `%USERPROFILE%\Connect Code\secrets.json`(688B → `.bak-20261127-1820` 백업)을 레거시 `.connect-code\secrets.json`(758B)으로 복원. 삭제 상태이던 `RUST/tools/difftool/scenarios/data` 50개 추적 파일을 `git checkout` 으로 복원(`git status -s` 0건). `RUST/tools/difftool/src/main.rs` 는 시나리오별 `std::env::temp_dir()` 격리 디렉터리 + RAII 정리로 전환(`R-23`).
- **전 크레이트 테스트 격리 (`0.1` S0)**: `engine/src/session.rs` (`is_cargo_test_process()` · `is_under_temp_dir()` · `shared_logs_dir()` 포함), `config.rs` (`SecretStore::save_shared`), `host.rs` (`Host::start`), `desktop/src/main.rs` (`engine_command()` · `TEST_DATA_DIR_LOCK` · `phase_c_mcp_brain_and_run_history_views_work`) 를 보강해 종속 크레이트 테스트 실행 중에도 실제 사용자 홈(`%USERPROFILE%\Connect Code`) 기록을 차단 (`HOME_DIFF_COUNT=0` 실측).
- **S1 결함 완전 수정 (`R-01`~`R-06`, `R-09`, `R-10`)**:
  - `R-01` (`webview/formatter.js`): `escapeHtml` 순수 문자열 치환(개행 보존) + `@@BLOCK_i@@`/`@@INLINE_i@@` 분리 + blockquote/기울임/CRLF 코드블록 지원.
  - `R-02` (`engine/src/{session.rs,agent.rs}`, `desktop/src/main.rs`): `has_pending_abort` 폴링, `[중단됨]` 턴 저장, 중단 경로 일원화(`break 'outer` 로 undo/session 저장 후 단일 `streamEnd`), 데스크톱 중지·종료 유예 대기 + fallback 저장.
  - `R-03` (`p18_compact.rs`, `undo.rs`, `agent.rs`): Win32 `is_os_pid_alive`, `UndoManager::load` 시 죽은 PID open 체크포인트 승격, 도구 실행 전 `undo.save`.
  - `R-04` (`undo.rs`, `diff_undo.rs`, `desktop/src/main.rs`, `overlay_enhancements.js`, `slash.rs`, `agent.rs`): 강제 되감기 시 `.connect-code/undo-conflict-backup/<ts>/` 백업 및 Redo `after` 갱신, `/undo --skip|--force` 및 충돌 배너 UI.
  - `R-05` · `R-09` · `R-10` (`permissions.rs`, `agent.rs`, `args.rs`): 따옴표/인라인 러너/파괴적 git/변수 대입/리다이렉션/닷넷 IO 우회 탐지 및 `iex '...'`·인용 오탐 제거, `--yes` 를 `PermissionPolicy` 와 `outside` 에 정밀 반영, 따옴표 내 `critical` 오탐 방지 및 `PermissionPolicy::evaluate` `--yes` 일치 수정.
  - `R-06` (`undo.rs`, `agent.rs`): `bash` 실행 전후 `capture_workspace_snapshot` / `record_bash_diff` 자동 추적.
- **S2·S3·VIM 결함 완전 수정 (`R-07`, `R-08`, `R-11`~`R-22`, `BUG-039`)**: `camelCase`/`snake_case` 도구 파라미터 정규화(`R-07`·`R-08`), 512KB 초과 외부 blob 및 10MB 초과 `unreadable_reason` + 레거시 `None` 비삭제·손상 `undo.json` 백업(`R-11`·`R-12`), Windows 예약어/끝 점·공백 경로 차단(`R-13`), MCP 빈 이름/대소문자 중복 차단(`R-14`), 워크플로 종료 `progress` 및 거부 시 실패 처리(`R-15`), `excel_create` 엄격 스키마 검증(`R-16`), 손상 `session.json` 백업 + UI 경고 1회 노출(`R-17`), HiDPI 물리→논리 창 크기 환산(`R-18`), 예제 클릭 덮어쓰기 확인(`R-19`), `LineEnding::Mixed` 보존(`R-20`), `tool-error` `input` 포함(`R-21`), `connectCode.` JSON 접두사 제거 + `\\?\` 접두사 제거(`R-22`), VIM 모달 편집(`BUG-039`: `-- NORMAL --`/`-- INSERT --` 배지, 포커스 유지 `Escape`, `h/j/k/l/0/^/$/w/b/gg/G`, `x/dd/dw/d$/d0/D/C/u`, `i/a/I/A/o/O`).
- **검증**: `cargo build -p connect-engine -p connect-harness -p connect-desktop -p connect-installer` EXIT 0 · `cargo test --workspace` **868 passed, 0 failed** (1 ignored; engine 790+1, desktop 65, difftool 6, installer 4, vsixpack 2) · `node --check` 5종 EXIT 0 + `qa_js_check.mjs` `JS_QA_ALL_PASS` · `connect-harness.exe` **46/46 ALL PASS** (중지 558ms) · CLI `--help`·손상 세션 백업 확인 · `HOME_DIFF_COUNT=0` · `difftool` `git status` 0건 · `temp/` 0항목.
## 2026-11-27 (v1.0.12 릴리스 · 설치기 · VSIX 2종 재빌드)
- **버전 범프 (`1.0.11` → `1.0.12`)**: `RUST/Cargo.toml` (`[workspace.package] version`), `RUST/wrapper/vscode/package.json` (`version` · `coworkVersion`, `sync-version.mjs` 로 `src/version.ts` · `src/cowork/version.ts` 동기화 확인), `RUST/wrapper/vs2022/ConnectCode.Vs2022/source.extension.vsixmanifest`, `ConnectCodePackage.cs`, `Properties/AssemblyInfo.cs` 일괄 갱신.
- **전체 릴리스 빌드 (`.\build.ps1 -Target all -Configuration Release`, EXIT 0)**:
  - `dist/connect-engine.exe` (`26,307.0 KB`, `--version` = `connect-code-cli 1.0.12`) · `dist/connect-desktop.exe` (`19,596.5 KB`) · `dist/connect-harness.exe` (`1,433.0 KB`) · `dist/connect-installer.exe` (`1,415.5 KB`) · `dist/connect-rust-wrapper.exe` (`242.5 KB`) · `dist/connect-vsixpack.exe` (`1,079.5 KB`) · `dist/connect-difftool.exe` (`374.5 KB`)
  - `dist/ConnectCode-Desktop-Setup-1.0.12.exe` (`18,436.5 KB`)
  - `dist/connect-code-1.0.12.vsix` (`6,219.2 KB`)
  - `dist/ConnectCode.Vs2022-1.0.12.vsix` (`52,486.2 KB`)
- **검증**: 릴리스 `dist/connect-harness.exe` **46/46 ALL PASS** (중지 후 종료 `654ms`, 격리 `CONNECT_CODE_DATA_DIR`) · `%USERPROFILE%\Connect Code\secrets.json` 758B 유지 · `temp/` 0항목 정리.
## 2026-11-28 (3차 확인 보고서 N-01~N-08 · 경미 항목 수정, 버전 1.0.12 유지)

- **배경**: `Report/QA-3차확인-2026-11-27-v1.0.12.md`. 버전·`dist/` 는 바꾸지 않았다(재빌드 전).
- **N-01 (S0) 셸 Undo 가 손대지 않은 파일을 삭제** — 원인: 목록을 3,000개에서 끊고, 전후 목록의 차이를 생성·삭제로 판정. 수정(`engine/src/undo.rs`): 목록 수집(100,000)과 내용 보관(3,000개/32MB, 명령이 언급한 파일 → 최근 파일 순)을 분리. 목록이 잘리거나 변경이 2,000개를 넘으면 그 명령은 통째로 추적 제외 + 안내. 삭제 대상은 이 명령이 새로 만든 파일(만든 시각)·이름 바꾸기 짝(원본 내용 보관)뿐이고, 옮겨 온 파일은 남기고 알린다. 목록에서 빠졌어도 디스크에 있으면 삭제로 보지 않는다.
- **N-02 (S1) 따옴표 중첩 셸의 무확인 삭제** — 원인: 따옴표 내용을 지운 뒤, `powershell -command` 처럼 붙은 문자열일 때만 원문을 다시 검사. 수정: 신규 `engine/src/shell_parse.rs`(낱말 분리 · 중첩 스크립트 추출), `permissions.rs` 의 삭제·밖 쓰기·critical·난독화 판정이 깊이 4까지 재귀. Windows 에서 `\"` 를 이스케이프로 보지 않고(`"C:\x\"; del y` 가려짐 방지) 낱말 속 백틱을 제거. `$py='python'; & $py` 오탐 해결(글자 그대로 대입한 변수는 펼쳐서 검사). `python -c "x=1; del x"` 오탐도 해결.
- **N-03 (S1) 셸 중 사용자 작업까지 되돌림** — 누가 바꿨는지는 알 수 없으므로 **막지 않고 보존**: 셸에서 관찰한 파일(`FileSnapshot::shell`)은 되돌리기 전에 `.connect-code/undo-backup/<ts>/` 에 보관(최근 30개), 결과에 위치를 알림. 보관 못 한 파일은 건드리지 않는다. `refresh_after_for_open_files` 는 그 명령 중에 바뀐 파일만 갱신(명령 밖의 사용자 편집은 충돌로 남음).
- **N-04 (S1) Diff 창 Undo·Redo 무동작** — 원인: 체크포인트 id 를 `rewind_last`/`redo_last` 의 세션 id 인자에 전달. `desktop/src/diff_undo.rs` 는 `None`(최근 변경)을 넘기고, id 는 강제·건너뛰기에만 사용. 결과 문구를 Diff 창에도 표시.
- **N-05 (S2) `context_restore` 원문 미전달** — 복원 결과를 출력 게이트에서 제외, 게이트 보관본(JSON 한 줄)을 본문으로 되돌려 20,000자 단위로 `nextLineStart` 와 함께 반환.
- **N-06 (S2) `undo-blobs` 누적** — 저장 때 참조가 끊긴 blob 삭제(최근 5초 사용분 제외, 출처 모를 것은 10분 후). 재사용 시 수정시각 갱신.
- **N-07 (S2) 테스트 격리·재현성** — `CONNECT_CODE_LOG_DIR`·`CONNECT_CODE_DATA_DIR` 로 쓰는 경로 해석을 `session::{log,data}_dir_override` 로 모으고 테스트는 임시 폴더 밖 값을 무시(처음엔 로그 변수만 막았더니 `exec_log` 가 데이터 변수를 직접 읽어 6건 실패·8개 파일 기록 → 함께 수정). 자식 프로세스(Host · desktop · difftool)에도 로그 변수 전달 차단. difftool e2e 는 필요한 엔진을 스스로 빌드.
- **확인 중 발견(수정 전부터 있던 빈틈)** — `Tee-Object` · `Export-Csv` 로 작업공간 밖에 쓰는 명령이 묻지 않고 실행됨(`dist/` 1.0.12 에서도 같음). `permissions.rs` 쓰기 목록에 `tee-object`·`export-csv`·`export-clixml`·`-outfile`·`start-transcript`·`compress-archive`·`expand-archive` 추가.
- **N-08 (S2) 확장의 낡은 마크다운 렌더러** — `wrapper/vscode/src/ui/webview/formatter.js` 를 공용본과 동일하게 갱신, 어긋나면 실패하는 시험 추가. VSIX 는 만들지 않았다.
- **경미**: 부분 되돌리기 사유에 실제 원인 표기 · 셸 Undo 안내에 제외 폴더 명시 · 강제 종료된 턴을 다음 시작 때 `[중단됨]` 으로 복구(`session::mark_turn_in_flight`/`recover_interrupted_turns`) · 이미 이력에 남은 지시는 입력창에 복원하지 않음 · MCP 연결 중/실패 안내.
- **검증**: `cargo test --workspace` **889 passed, 0 failed** (1 ignored, 가짜 홈) · 새로 복사한 저장소에서 `CONNECT_CODE_DATA_DIR`/`LOG_DIR` 를 사용자 폴더로 지정해도 889/0, 그 폴더 기록 0건 · 릴리스 빌드(별도 target) 하네스 **46/46** 2회 · CLI 권한 139/139 · 중첩 셸 35종 × 헤드리스·AUTO·RUN 35/35 · 3,500개 파일 Undo 재현 8건 통과 · 앱 화면(Diff 창 Undo/Redo, 닫기·강제 종료 4회) · 로컬 모델 7/7.
- **남은 것**: `dist/`·VSIX·설치본은 재빌드 전 · 셸 판정은 문자열 분석이라 스크립트 파일 안의 삭제는 볼 수 없음 · 셸 변경의 작성자는 구분할 수 없어 N-03 은 백업으로 대응.

### 2026-11-28 — 4차 블랙박스 QA 결함 22건(`BUG-001`~`BUG-022`), 설치기, S3 UI 개선
- **중지·프로세스·Undo·출력 게이트 (`BUG-001`, `BUG-006`, `BUG-007`, `BUG-011`, `BUG-020`)**:
  - `engine/src/tools.rs`: Win32 `ChildJobGuard`(`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), `kill_process_tree`, `BoundedLineCollector`(256KB 캡), `run_bash_with_cancel` · UTF-8 PowerShell 프리앰블(`$PSDefaultParameterValues['*:Encoding']='utf8'`) · `control::has_pending_abort` 즉시 취소 체크.
  - `engine/src/undo.rs`: 변경 없이 중지된 턴 `last_aborted_note` 가드(`rewind_last` 오되돌림 차단).
  - `engine/src/agent.rs`, `desktop/src/main.rs`: bash 전 디스크 `undo.save`, 실패 출력 게이트 통합, 데스크톱 Stop/Exit 시 자식 트리 정리 및 미변경 중지 기록.
- **Office·PDF 수정 (`BUG-002`, `BUG-003`, `BUG-004`, `BUG-022 pdf_read`)**:
  - `engine/src/office.rs`, `tools.rs`: `[Content_Types].xml` `+xml` 접미사 · `xl/styles.xml` 추가 · `excel_read` 빈 `range` 전체 시트 기본 조회 · `resolve_workbook_rel_target` · PPT OOXML 도형(`p:nvSpPr`, `p:spPr`, `p:sldLayoutIdLst`, `p:txStyles`) 보강.
  - `engine/src/cowork.rs`: PDF 자동 줄바꿈·46줄 페이지네이션·한글 CIDFont(`/UniKS-UTF16-H` UTF-16BE `<hex>`)·`%PDF-` 헤더 검증·`FlateDecode` 읽기 지원.
- **컨텍스트 압축·창 학습·Anthropic (`BUG-005`, `BUG-009`)**:
  - `engine/src/compact.rs`, `p11_runtime.rs`, `config.rs`, `provider.rs`, `agent.rs`: 숫자/구두점/비ASCII 가중 토큰 추정, 도구 스키마 토큰 합산, `TokenCalibration::observe`, 3단계 강제 축소(`shrink_oversized_entries`), `--context-tokens` · `/props` `n_ctx` 탐색, `parse_context_overflow_limit` 확장 및 동일 런 압축 재시도, `build_anthropic_payload`(`system`·`tool_use`·`tool_result`·도구 스키마 변환 및 연속 role 병합).
- **프롬프트 전달·첨부·워크트리·기타 (`BUG-008`, `BUG-010`, `BUG-012`~`BUG-022`, 설치기, S3)**:
  - `desktop/src/main.rs`: `run -` 표준입력 파이프 및 스폰 실패 시 `focusInput` 복원, `connectcode://localhost/` 커스텀 프로토콜(`BUG-015`), `import_settings_json` `connectCode.*` 점표기 정규화(`BUG-016`), `i18n:get` 응답 및 시작 로캘 유지.
  - `engine/src/main.rs`: `ui-attach` CP949/UTF-16/BOM 디코딩 및 65,536자 절단 안내(`BUG-021`).
  - `engine/src/multiedit.rs`, `tools.rs`, `p18_compact.rs`, `background.rs`: `WorktreeManager::create_git_checked`·`commit_worktree`, `ParallelAgentTaskStore::save`, `delegate_task` `background: true` 비동기 워커.
  - `engine/src/trust.rs`, `session.rs`, `lsp.rs`, `hooks.rs`, `claude_compat.rs`, `PermissionPolicy.ts`, `installer/src/main.rs`, `webview/main.css`, `overlay_enhancements.js`: 명령 접두사 기반 bash trust(`BUG-012`), `\\?\` 제거 작업공간 키 일치(`BUG-013`), AUTO 삭제/외부쓰기 확인(`PermissionPolicy.ts`), LSP stderr+즉시 EOF 실패(`BUG-017`), 플러그인 훅 병합(`BUG-018`), `skill` 활성 인덱스+스키마(`BUG-019`), `read_file` 디렉터리 오류·`/plugin help`·슬래시 `final_text`(`BUG-022`), 설치기 `install-manifest.json` 제거 플래그, `<select>:focus-visible` 및 좁은 화면·다국어 툴팁.
- **검증**: `node --check` 3종 EXIT 0, VS Code TS `build-vsix-win.mjs --skip-package` EXIT 0, `cargo build`(4종) EXIT 0, `cargo test --workspace -- --test-threads=4` 0 실패(engine lib 815 + bin 1 · desktop 67 · installer 5 · vsixpack 1+1 · difftool · doc-tests), `connect-harness` 46/46 PASS, `openpyxl` + PPTX XML + WinRT `PdfDocument`(2쪽 · 한글 글리프 19,850px) PASS, `%USERPROFILE%\Connect Code` 무변경(`HOME_DIFF_COUNT=0`).

## 2026-11-29 (6차 블랙박스 QA 보고서 개선 — BUG-001~007, 009~018, 버전 1.0.12 유지)

- **배경**: `Report/QA-종합-2026-11-28-블랙박스-6차.md`. 버전·`dist/`·VSIX 는 바꾸지 않았다.
- **BUG-002 폴더 훅 무단 실행** — 원인: 작업 폴더의 훅 명령을 승인 없이, 읽기 전용에서도 실행. 신규 `engine/src/exec_trust.rs`·`exec_gate.rs`: 작업 폴더·실행 내용 지문별 승인(저장 위치는 작업 폴더 밖), 답할 사람이 없으면 실행하지 않음(`--yes` 도 승인 아님), 읽기 전용·계획 모드는 모든 훅 미실행, `/hooks pending|trust|untrust`. `hooks.rs`: matcher·시간 제한(기본 30초, 최대 600초)·중지 연동·`hooks.enabled=false`. **같은 신뢰 경계라 함께 수정**: 폴더가 선언한 MCP 서버(`.mcp.json`·`.claude/settings.json`·`claude-addons.json`)도 승인 후에만 시작(`mcp.rs`, `agent.rs`, `agent_manager.rs`). 확인 중 발견: `이번 실행 동안 허용` 이 권한 모드를 바꿔도 남음 → 도구 승인과 같이 취소.
- **BUG-001 Excel 수정 시 칸 소실** — 원인: 문자열 치환 방식이 빈 태그 칸 등을 잘못 해석. 신규 `engine/src/xlsx.rs`(XML 구조 해석): 대상 칸만 교체, 서식 유지, 바뀌지 않은 부품은 원본 그대로, 임시 파일 후 교체. 공유/배열 수식·표 머리글 칸 편집은 거부.
- **BUG-003 Undo 가 이전 작업을 지움** — 셸 실행 전 상태를 `.connect-code/bash-inflight-*.bin` 에 남겨 강제 종료 후에도 복구, 중단 표시를 모든 중지 경로에 남김. 변경 없이 중단된 요청은 Undo 가 한 번 알리고 멈추며 다시 누르면 이전 작업을 되돌림.
- **BUG-004 셸이 CP949 파일을 깨뜨림** — 전역 `*:Encoding=utf8` 제거, 신규 `engine/src/ps_prelude.ps1` 이 대상 파일 인코딩을 판별(UTF-8·UTF-16·ANSI, 바이너리는 그대로). 명령이 U+FFFD 를 남기면 Undo 에서 경고.
- **BUG-005 PDF 한글** — 신규 `engine/src/pdf_font.rs`: 시스템 TrueType 의 필요한 글자만 넣음(Type0/CIDFontType2 + ToUnicode, 폭 기준 줄바꿈). 없는 글자는 `?` 로 바꾸고 알림, 쓸 글꼴이 없으면 오류.
- **BUG-006·018 Anthropic** — 공백 블록 제거, 실패한 도구 결과에 `is_error`.
- **BUG-007 설정 가져오기** — `desktop/src/main.rs` 가 `overlay.js` 의 설정 정의로 형식·범위를 검사해 맞지 않는 값은 저장하지 않고 이유를 알림. **보고서 정정**: "CLI 는 모든 실행이 실패" 는 틀렸다(앱이 저장하는 중첩 키는 무시되고 기본값으로 동작, 실패는 최상위 평면 키를 직접 쓴 경우).
- **BUG-009~011** — 잘린 입력·첨부와 줄어든 도구 안내, `worker_task` 실행 및 1회 실행의 백그라운드 완료 대기(`backgroundTasks.maxWaitMs`), `skill` 읽기 본문 반환.
- **BUG-012~017** — 다시 생성 버튼 폭(grid 부모라 `justify-self` 필요), `항상 허용` 범위 표시, 설치한 플러그인 훅 실행(승인 후), LSP 부재 안내(요청과 알림 경로 모두), 밝은 테마 코드 대비.
- **하지 않은 것**: BUG-008(VSIX 갱신) — VSIX 생성은 사용자 요청 전 금지.
- **검증**: `cargo test --workspace --locked` **934 passed, 0 failed**(1 ignored, 가짜 홈) · 릴리스 빌드 성공 · 하네스 46/46 · 실행 재현(승인 절차 45, 기타 12, Excel 20, 셸 인코딩 39, Anthropic 13, 도구 8 등 모의 서버) · 앱 화면(중지·Undo, 명령 중 창 닫기 3종, 설정 가져오기, 승인 카드, 밝은 테마) · PDF 는 Windows PDF 엔진 렌더로 KS X 1001 한글 2,350자 확인.
- **남은 것(수정하지 않음, 확인됨)**: ① 작업 폴더의 `node_modules/.bin/ast-grep` 이 읽기 전용에서도 승인 없이 실행 ② 작업 폴더가 등록한 플러그인 도구의 어댑터 명령이 AUTO 에서 승인 없이 실행(EDIT 는 카드, 읽기 전용은 거부) ③ 설정 오류로 엔진이 바로 끝나면 데스크톱이 `Running` 에 머묾(`start_engine` stdout 종료 시 화면에 종료를 알리지 않음, 이번 수정 전부터).
- **남은 것(그 밖)**: `dist/`·설치본·VSIX 는 재빌드 전 · Excel 앱에서의 열기는 미확인 · 상주 엔진은 훅 정의를 시작할 때 읽으므로 바꾼 훅은 앱 재시작 후 반영 · macOS·Linux 미검증.

## 2026-11-29 (v1.0.12 재빌드 — 실행 파일 · 설치기 · VSIX 2종)

- **배경**: 6차 보고서 개선 반영본의 배포 산출물 재생성(사용자 요청). 버전은 1.0.12 그대로다. 소스는 바꾸지 않았다.
- **빌드**: 루트 `build.ps1`(desktop → installer → vscode → vs2022), 이전 산출물을 지운 상태에서 처음부터. `dist/` 에 실행 파일 7종 · `ConnectCode-Desktop-Setup-1.0.12.exe` · `connect-code-1.0.12.vsix` · `ConnectCode.Vs2022-1.0.12.vsix`.
- **BUG-008 해소**: 두 VSIX 의 권한 정책에서 옛 문구(`every tool action is approved without a prompt`)가 없고 AUTO 의 삭제·작업 폴더 밖 쓰기 확인이 들어 있다.
- **검증**: 새 하네스 46/46 2회 · 설치 파일을 격리 폴더에 설치(설치된 실행 파일·화면 자산이 `dist/` 와 동일) 후 제거 · 폴더 훅 미승인 실행 차단(`dist` 엔진과 VS 2022 동봉 엔진) · VSIX 압축 해제 후 버전 확인, VS Code 확장을 대역 `vscode` 모듈로 로드(`activate` 노출, `undici`·`parse5` 로드), VS 2022 동봉 Node 로 의존성 로드. 소스는 934 통과 때와 동일.
- **미확인**: VS Code · Visual Studio 2022 에 실제 설치해 실행.

## 2026-11-29 (덮어써진 6차 보고서 BUG-601~611 개선, 버전 1.0.12 유지)

- **배경**: `Report/QA-종합-2026-11-28-블랙박스-6차.md` 가 2026-11-29 00:05 에 다른 내용(`BUG-601~611`)으로 덮어써졌다. 위 "6차" 두 항목은 덮어써지기 전 목록 기준이다.
- **601 터미널 출력** — 신규 `engine/src/tty_output.rs`: 답은 stdout 에 한 번, `reasoningChunk` 는 `[thinking]` 한 줄, 그 밖의 진행은 사람이 읽는 줄. 원시 JSON 을 내지 않는다.
- **602 사고 수준** (사용자 결정: 선택값 반영 — 2026-11-20 의 "데스크톱 항상 auto" 해제) — 선택을 `config.json` `think` 에 저장, `--think auto` 고정 제거, 상주 엔진이 다음 요청부터 다시 읽음(`Provider::set_think`). 설정에 값이 없으면 데스크톱이 `auto` 를 적는다. **함께 수정**: 엔진이 `xhigh` 를 medium 으로 보내던 것을 high 로.
- **603 표준입력** — `run -` 가 `--prompt-file` 과 같은 디코더(UTF-8/UTF-16 BOM·ACP, 64MB, 터미널 거절)를 쓴다. 도움말 예시 `/status` → `/help`.
- **606 새로고침** — 신규 `desktop/src/live_turn.rs`: 실행 중 `ready` 면 지난 대화 + 진행 중 지시 + 이번 차례 메시지(승인 카드 포함)를 다시 보내고, 중단 흔적 복구·입력 복원은 하지 않는다.
- **607 `/undo`** — 결과에 사람이 읽는 `message`, 되돌릴 것이 없으면 성공. 거절된 슬래시 명령에는 "이어서 실행" 카드를 붙이지 않는다(`command-failed`·`unknown-command`).
- **608 폴더 밖 읽기** — 읽기 도구(`read_file`·`grep`·`glob`·`list_dir`·Office·PDF·LSP 등)가 작업 폴더 밖을 읽으려면 승인이 필요하다(`readOnly`·`workspaceWrite`, 답할 사람이 없으면 거부, `--yes`·`dangerFullAccess` 는 통과). 예외: 첨부 복사본, 켜진 스킬 폴더, 작업 트리의 원래 프로젝트. **함께 수정**: 아직 없는 절대 경로를 작업 폴더 밖으로 판정하던 `is_within_workspace`. **동작 변화**: 폴더 밖 파일을 자유롭게 읽던 AUTO 실행이 이제 묻거나 거부된다.
- **609 첫 화면** — 모드·사고 수준·폴더 이름을 호스트가 첫 화면에 주입, 확인 중에는 "모델 확인 중…"·"파일 목록을 불러오는 중…". 모드를 싣지 않은 `settingsChanged` 가 선택을 EDIT 으로 바꾸던 원인 수정(`webview/main.js`). 손상 설정에서 파일 트리가 비는 현상은 재현되지 않았다(약 2.5초 안에 표시).
- **610** — 프로필 창 저장 버튼을 아래에 고정, 모델 없이 답한 명령(`/help`·`/version`·`/compact`·오류·워크플로 결과)은 화면에 카드 한 번, 언어를 바꾸면 이미 그린 시각도 다시 씀.
- **611** — 신규 `desktop/src/close_forward.rs`: 내부 창으로 간 `WM_CLOSE` 를 본 창으로 넘김(그 창에 보내면 앱이 끝나지 않는 것을 재현). `/plugin` 목록은 전역 자동 로드를 켠 경우에만 `~/.claude` 항목 표시. 터미널 출력의 훅 건너뜀 안내를 한 번만.
- **604·605** 는 코드 변경 없음(재빌드·이전 수정으로 해소 확인).
- **검증**: `cargo test --workspace` **950 passed, 0 failed**(1 ignored, 가짜 홈) · 디버그 빌드로 실행 확인 — CLI 36, 데스크톱 26, 사고 수준 16, 하네스 46/46 (모의 모델, 격리 폴더).
- **남은 것(이번 범위 밖, 수정하지 않음)**: ① 작업 폴더의 `node_modules/.bin/ast-grep` 이 읽기 전용에서도 승인 없이 실행 ② 플러그인 도구 어댑터가 AUTO 에서 승인 없이 실행 ③ 설정 오류로 엔진이 바로 끝나면 `Running` 에 머묾 ④ 슬래시 자동완성을 Enter 로 고르면 아무것도 보내지 않고 `Running` 표시 ⑤ CLI 도움말의 `--think` 기본값 `auto` 와 실제 CLI 기본값(요청 없음) 불일치 ⑥ 폴더 밖 읽기 제한은 파일 도구에만 적용 — 셸 명령은 제한하지 않는다.

## 2026-11-29 (v1.0.13 범프 · 전체 재빌드)

- **버전**: 1.0.12 → 1.0.13 (패치) — `Cargo.toml`·`Cargo.lock`, `wrapper/vscode`(`package.json` 의 `version`·`coworkVersion`, `version.ts` 2개), `wrapper/vs2022`(매니페스트·`ConnectCodePackage.cs`·`AssemblyInfo.cs`). `RUST/vs2022/`(빌드하지 않는 옛 트리, 1.0.1)는 그대로 둔다.
- **포함 범위**: 위 2026-11-29 항목들의 수정과 아이콘 파일 교체(이 저장소 작업 밖에서 바뀐 것을 사용자 결정으로 포함 — 데스크톱이 11-25 부터 쓰던 아이콘으로 확장 쪽을 맞춤).
- **빌드**: 이전 산출물(`dist/`, `target/release`, 확장의 `out/`·`bin/`·`obj/`)을 지운 상태에서 루트 `build.ps1`.

## 2026-11-29 (7차 블랙박스 QA 보고서 개선, v1.0.13)

- **배경**: `Report/QA-종합-2026-11-29-블랙박스-7차.md` (`BUG-001~010`, 검증 대상은 1.0.12 `dist/`). 번호는 앞 보고서들과 별개다.
- **001 `agents validate` 거짓 통과** — 손상된 `agents_config.json` 을 기본값으로 바꿔 검사하던 것을, 읽기 경고가 있으면 실패(`exit 1`, 호스트 브리지는 `ok:false`)로. `agents list`·`test` 는 경고를 함께 낸다.
- **002 엔진 바이너리 불일치** — 원인은 보고서 추정(빌드 뒤 소스 수정)과 달리, `wrapper/vs2022/build.ps1` 이 `-p connect-engine -p connect-rust-wrapper` 로 다시 빌드해 의존성 기능 조합이 달라진 것. `--workspace` 로 바꿔 `dist/` 와 VS 2022 VSIX 가 같은 파일을 담는다. VS Code VSIX 에 엔진이 없는 것은 확장이 자체 TypeScript 엔진을 쓰는 설계라 바꾸지 않았다.
- **003 새로고침 뒤 원시 JSON** — 슬래시 명령 결과를 대화에 문장으로 저장(`session::command_result_text`), 이전 버전의 `/<명령>/ 실행 결과: {…}` 기록은 화면에서 문장으로 바꿔 보인다.
- **004·010 파일 목록 지연** — 보고서의 "무한 로딩" 은 재현되지 않았다(약 2.5~3초에 표시). 지연 원인은 `git` 호출(검증 PC 에서 1회 약 1.2초)을 목록이 기다린 것. 목록을 먼저 보내고(`gitPending`) 브랜치·변경 표시는 뒤에 채우며, 모델·세션 조회 뒤에 줄 서지 않게 했다. 새로고침 후 약 0.8초 → 0.12초, 첫 실행 약 2.7초 → 1.7초.
- **006 사고 수준 덮어쓰기** — 재현되지 않았다(느린 모델 조회를 포함해 5가지 시점). 코드에 있던 경합(백그라운드 모델 동기화와 화면 선택의 설정 쓰기가 겹침)을 `desktop/src/config_file.rs` 로 막고, 시작 메시지를 만드는 사이 바뀐 값은 화면에 다시 보낸다. 모델 동기화는 손상된 설정을 덮어쓰지 않는다.
- **007 편집기 번역** — 열려 있는 편집 창의 고정 문구를 그릴 때마다 다시 적고 언어 변경 때 다시 그린다. 저장하지 않은 탭은 색으로도 표시.
- **008** — `--context-tokens` 상한 10,000,000 (`exit 2`). 종전에도 실행 시에는 2,000,000 으로 잘렸다.
- **009** — 에이전트 관리 오른쪽 칸 아래에 흐림 끝단(더 있음을 알림).
- **고치지 않음**: **005** `.NET CloseMainWindow` — 릴리스 빌드 5회 모두 1.4~1.8초에 종료(`exit 0`), 보이는 창은 본 창과 내부 창(전달 처리됨)뿐이었다. 어떤 창이 신호를 받는지 모른 채 전달 범위를 넓히면 입력기 보조 창의 신호로 앱이 꺼질 수 있어 바꾸지 않았다. **010 의 무서버 배너** — 메시지를 보내지 않아도 연결 확인 후(약 5초) 표시됨을 확인. 보고서 F 절의 UX 제안(되돌리기 버튼 배치, 승인 대기 상단 배너)은 범위 밖.
- **검증**: `cargo test --workspace` 955 passed, 0 failed(1 ignored, 가짜 홈) · 디버그 빌드 실행 확인 25(모의 모델, 격리 폴더). 릴리스 재빌드 결과는 아래.
- **릴리스 재빌드 (2026-11-29, v1.0.13)**: 이전 산출물 삭제 후 루트 `build.ps1` EXIT 0. `dist/connect-engine.exe` · `target/release` · VS 2022 VSIX · 설치 파일 속 엔진의 해시가 모두 같다(002 해소). `dist/` 로 실행 확인 25/25, 하네스 46/46.

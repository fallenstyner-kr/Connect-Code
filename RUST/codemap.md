# Code Map — RUST
# RUST Code Map — Connect Code 재구현

## 구조

```
RUST/
├── engine/          # connect-engine (주요 CLI 엔진)
├── harness/         # connect-harness (WebView2 검증 하네스)
├── desktop/         # connect-desktop (tao/wry 데스크톱 앱)
├── installer/       # connect-installer (Windows 자체 압축 풀기 Desktop 인스톨러 / Uninstall.exe)
├── webview/         # 웹뷰 UI (index.html + assets)
├── tests/           # 통합 테스트
├── tools/difftool/  # A-1 차분 도구 — 시나리오(입력)+기대출력 앵커는 scenarios/*.json
├── tools/vsixpack/  # D-5 패키징 도구 — 스테이징 트리 → .vsix (zip + manifest 2종) + 원본 비교 시험
├── wrapper/vs2022/  # B-2 Rust 래퍼 exe (+ out/cli.js 673 B JS 폴백)
├── wrapper/vscode/  # Phase C — 원본 TS 확장 사본 (수정 허용 2곳: createRuntimeEnvironment 분기 + RustRuntimeProxy.ts)
└── Cargo.toml       # 워크스페이스 정의 (members 7)
```

## 모듈별 책임

### engine/src/ — connect-engine

| 파일 | 책임 |
|------|------|
| `main.rs` | CLI 진입점, args 파싱, 실행 모드 분기 — help/version 처리, 파싱 실패·`--prompt-file` 검증 실패(`validate_and_read_prompt_file` — AUTO 경고 이전)·모델 치환(`RUN_MODEL_MISMATCH`) exit 2 · `sessions` 단독 호출 시 `list` 기본 폴백 · 커맨드 11종 arm (`ui-i18n`, `ui-session delete|pin`, `ui-attach` `sanitize_attachment_filename` 경로 조작 차단, **`ui-agent-manager get|save|save-secret|test|models|import-skill|validate|export|a2a-cards|a2a-discover|a2a-verify|a2a-tasks`** 포함) · 미지원 커맨드는 stderr+help+exit 1 (원본 `main.ts:504`) |
| `args.rs` | CLI 인자 파싱 — 원본 규약(모르는 플래그·잘못된 값은 거부 → exit 2), help/version/strict/**`--allow-unlisted-model`**/**`--daemon`/`--keep-alive`(상주 데몬 모드)** · `ui-agent-manager` 액션/페이로드 파싱 · Phase 15 AUTO 확인 규칙 및 JSON 이벤트(`permissionRequest`/`userQuestion`) 도움말 동기화 |
| `a2a.rs` | **A2A (Agent2Agent v1, `lf.a2a.v1`) 프로토콜 코어** — `AgentCard`/`AgentInterface`/`AgentSkill`/`Task`/`TaskState`/`Message`/`Part`/`Artifact` · JSON-RPC 2.0 + HTTP+JSON 코덱(`Transfer-Encoding: chunked` 디코딩 + 30초 읽기 타임아웃 408) · 스레드 안전 `A2aTaskStore` & `logs/a2a-tasks.jsonl` 영속 로그 · 비동기 `A2aClient`(`discover_agent_card`/`send_message`/`get_task`/`cancel_task`/`verify_endpoint`, `a2a-stub://` 지원) · Tokio 루프백 `A2aHttpServer`(`/.well-known/agent-card.json`, JSON-RPC `POST /`, `/message:send`, `/tasks/{id}`) · **보호**(BUG-112): Origin 헤더가 있는데(브라우저) 이 서버 자신이 아니면 403, `require_token`이 켜져 있으면(desktop이 `Arc<Mutex<Option<String>>>`로 실시간 전달) discovery 외 모든 요청에 `Authorization: Bearer` 일치 요구(401) |
| `agent.rs` | 에이전트 루프(`build_system_prompt` 초기·데몬 2턴차+ 공용 시스템 프롬프트 조립 및 `format_active_skills_catalog` 예산 상한 · 재시도 백오프 `borrow_and_update`+`wait_for` 즉시 중단 및 대기 시간 표시), 도구 호출, **지연 MCP 초기화**(`mcp_opt` — `/undo`·`/redo`·`/compact` 등 슬래시 명령 전용 턴은 외부 MCP를 띄우지 않고 첫 실제 LLM 턴 진입 시 1회 연결), 권한 요청(**메모리 전용 `allow_for_run` 으로 `allowForRun` 을 현재 실행에 한해 non-critical 재확인 생략 + `apply_permission_response` 로 `allowAlways` `trust.json` 영속과 분리**), **`SmartRouter` 설정 기반 모델 라우팅**, `ContextInjectionHook`(glob/grep·`maxTotalChars` 누적 상한 포함) + `secondBrain.autoIndexUsedFiles` 자동 색인, **멀티에이전트 오케스트레이터(`PRE_PROCESS`/`PARALLEL`/`AUTO` 2단계 로딩 `call_sub_agent`/`POST_PROCESS` + `AbortOnDrop` 누수 방지·`cancel_rx` 전파 + `agentStatus` 실시간 이벤트 및 `a2aTaskId`/`a2aState`/`protocol`/`mcp_tools_used` 전파)**, **워크플로 실실행/영속화(`/goal` `GoalStore` 반복·예산·`finalize_running_goal_if_any` 조기 오류/한도 마감 루프, `/plan-execute`·`/autopilot` `PlanStore` + `decompose` 취소 전파 + `plan.confirmDecomposition`·`interactive_control_timeout_ms`, `/multi-edit`·`/ultrawork` `multiEdit.maxAgents`, 슬래시 명령 `user`+`assistant` 짝 유지, `/rename` `--session` 대상 반영)**, **실시간 TTFT·`tok/s` 계측 + `RunHistory` 기록**, **`--daemon` 상주 루프**(control.inbox 대기·`history[0]` 시스템 프롬프트/`saved_cursor`/`hooks`/`executor`/`server_window_probed` 턴 경계 재동기화·`prune_finished_background_jobs`·shutdown 종료), `/compact` 즉시 압축 및 `contextWindow`(`warnThresholdRatio`·`summaryMaxTokens`·`maxTokens`/`estimatedTokens`/`status`) 게이지 동기화, `streamEnd` 이전 `save_history_delta`·`undo.save` 디스크 동기화 및 압축 시 `replace_session_history`/`saved_cursor` 재동기화, `validate_and_read_prompt_file` · `models_equivalent` (`RUN_MODEL_MISMATCH`) · 비정상 `stop_reason`(`tool-loop`/`workflow-failed`/`max-iterations`/`context-blocked`) `RUN_FAILED` exit 1 · 실패 쓰기 `undo.discard_file_if_unchanged` — 권한 분류는 실행기 레지스트리 조회(`ToolExecutor::registry()`) |
| `agent_manager.rs` | `discover_available_skills()`(2026-12-04, S-RT-06A 수정) — 보조 디렉터리 직접 스캔(`extra_files`)도 `skills.disabled` 재필터링 · `slugify_id()`(S-RT-06B 수정) — ASCII 영숫자가 없는(순수 한글 등) 이름은 해시 폴백(`skill_xxxxxxxx`) · **멀티에이전트 · 기능별 MCP · A2A 코어** — `agents_config.json` 스키마(`ALWAYS_ON`/`AUTO`/`DISABLED` · `PRE_PROCESS`/`PARALLEL`/`POST_PROCESS`, `role`, `McpBinding`, `AgentA2aConfig`, `A2aGlobalConfig`), `load_agents_config_with_warning` & 손상 설정 `.bak` 백업, `AgentServerConfig` snake_case/camelCase 별칭 역직렬화, DPAPI `SecretStore`(`keychain:<id>`/`env:VAR`) 비밀키 격리, `SKILL.md` YAML Frontmatter 파서(멀티라인 블록 스칼라 `>`/`|` 포함) & 로컬 `.md` 업로드, 메인/서브 프롬프트 결합(`build_main_agent_system_appendix`, `build_auto_routing_tool_def`, `build_sub_agent_system_prompt`), `AgentCard` 합성(`build_all_agent_cards`) & A2A 검증(`verify_agent_a2a`), 바인딩된 MCP 서버/허용 도구만 연결하는 OpenAI-compatible 4라운드 도구 실행 루프(`invoke_sub_agent_with_mcp_tools`) 및 `a2a_remote`/`a2a_local` Task 생명주기 + 감사 로그, 로컬 VRAM 충돌 감지 & `HostExecutionScheduler` 순차 큐(`acquire_if_contested_with_cancel`/`invoke_sub_agent_with_cancel`/`run_stage_sub_agents_with_cancel` 취소 전파), `/agent-manager` 슬래시 핸들러 |
| `bundled_skills.rs` · `build.rs` | **번들 기본 스킬** — `wrapper/vscode/resources/skills/`(skills-main 19종, Apache-2.0)를 `build.rs` 가 `include_bytes!` 로 내장(`BUNDLED_FILES` · 내용 FNV 다이제스트 `BUNDLED_DIGEST`), 첫 사용 때 `<사용자 데이터>/connect-code/bundled-skills/<digest>/` 로 임시폴더→rename 방식 추출(`extract_into`, 옛 다이제스트 폴더 정리) 후 기본 스킬 루트로 등록(`tools::add_bundled_skills` — 같은 이름의 사용자 스킬이 우선). 끄기: env `CONNECT_CODE_BUNDLED_SKILLS=0` · 설정 `skills.bundled=false` · 개별은 `skills.disabled`. 에이전트 바인딩은 이식 가능한 `bundled:<skill>/SKILL.md` (`resolve_spec_in`/`to_spec_in`, `..`·절대경로·드라이브 거부). 유닛 시험(cfg test)에서는 사용자 폴더를 건드리지 않도록 꺼져 있다 |
| `xlsx.rs` | xlsx XML 해석·편집 — 요소 구조 해석(접두사·빈 태그·숫자 엔티티·CDATA), 칸 읽기(암시적 위치 포함), `edit_sheet`(대상 칸만 교체·서식 속성 유지·새 칸은 행/열 서식 상속·행/칸 오름차순·`dimension` 갱신, 공유/배열 수식·표 머리글은 거부), `force_full_calculation` |
| `pdf_font.rs` | TrueType(`.ttf`/`.ttc`) 읽기(cmap 4·12, OS/2 넣기 허가 확인)와 글리프 번호를 유지하는 부분집합, 시스템 글꼴 후보(`system_font_candidates`) |
| `ps_prelude.ps1` | `powershell_script` 머리말 — UTF-8 콘솔 출력, `Get/Set/Add-Content`·`Import/Export-Csv` 가 대상 파일 인코딩(UTF-8·UTF-16·ANSI)을 판별해 그대로 읽고 쓰게 함, 새 파일은 UTF-8 |
| `tools.rs` | 도구 레지스트리 (MCP·플러그인 동적 등록은 여기에만 오른다 → `registry()` accessor), 51종 도구 핸들러 + 소형 창 대응 `visible_definitions_compact`(코어 10종 축약 스키마) · `clamp_timeout`(`1..=600`s) — `decode_file_bytes`(UTF-16LE/BE·UTF-8 BOM 디코딩), 셸 출력 디코딩(`powershell_script`: `ps_prelude.ps1` 머리말 · `decode_console_bytes`: UTF-8 아니면 OEM 코드페이지 대체 · `read_console_lines`: 디코딩 실패 줄에서 멈추지 않는 줄 읽기 · 파이프 EOF 후 `try_wait()` 타임아웃/취소 감시 — `run_bash_streamed` 와 데스크톱 터미널이 공유), `apply_agent_merge`(p4), 글자 중간에서 자르지 않는 파일 앞부분 `text_prefix`, `kill_process_tree`(Windows 는 `process_tree`), 백그라운드 위임(`spawn_background_delegate` · `BACKGROUND_CANCELS`/`cancel_background_job`/`cancel_all_background_jobs`/`prune_finished_background_jobs` · `backgroundTasks.defaultConcurrency`/`parallelAgents.allowNonGit` 적용 · 커밋 후 `WorktreeManager::remove` 정리 — `delegate_task background`·`worker_task`, 실행 종료 전 `finish_background_jobs` 로 대기), `skill_lookup`(p2), `skill_mcp_list/start/stop`(p5) · **파일 형식 보존** — `keeps_own_line_endings`/`restore_line_endings`(혼합·`\r` 파일은 손대지 않은 줄의 줄바꿈 유지, 데스크톱 편집기 저장도 사용), 원래 코드 페이지로 쓸 수 없는 글은 쓰지 않고 거절(`encode_or_refuse`) · `build_active_skill_index()`(2026-12-04) — `skills.paths` 상대경로를 `resolve(cwd,p)`로 품(S-RT-04), `claudeCompat.enabled`+`loadSkills` 게이트 추가(S-RT-06C) · `"skill"` action:list(S-RT-03 수정) — `GstackLoader`가 돌려주는 배열을 객체로 잘못 다뤄 Gstack 스킬 전체를 버리던 결함 수정 |
| `process_tree.rs` | (Windows) `taskkill` 없이 프로세스와 그 자손 종료 — Toolhelp 스냅샷 · 부모보다 먼저 생긴 프로세스(pid 재사용) 제외 · 종료 확인 대기 |
| `provider.rs` | LLM 프로바이더, OpenAI/Anthropic 어댑터 (`GET /models` 인증 헤더·다중 응답 형식 파싱, `probe()` HTTP 200 JSON 무결성 검증, SSE `[DONE]`/`finish_reason`/`message_stop` 절단 및 불완전 tool JSON 오류 반환, `wait_cancelled`(`borrow_and_update`로 데몬 재활성 시 가짜 중단 방지) · `runtime.firstTokenTimeoutMs` 첫 토큰 대기 상한, `Turn::served_model` 추적, `set_model`, **멀티모달 Vision API `expand_vision_messages`** — `p12_auth::should_send_images` 기반 OpenAI `image_url`/Anthropic base64 `image` 블록 변환) · `normalize_turn()`(2026-12-04, M-RT-02 수정) — `mcp_<server>_<tool>` 브리지 호출 이름/인자는 내장 도구 별칭/snake_case 정규화를 건너뛴다(하이픈 서버명이 깨지는 걸 막음) |
| `config.rs` | 설정 로드/검증 (`shared_config_path()` `<Connect Code>/config.json` 기본 폴백, `SecretStore` 작업공간 `.connect-code/secrets.json` · 공유 `<Connect Code>/secrets.json` **프로필별 독립 API 키 `apiKey:<profile>` + 공용 폴백**, **Windows DPAPI 암호화(`dpapi:`) 및 레거시 Base64 자동 마이그레이션**, `--cwd`·`workspace`·`config_dir`·`current_dir` 다단계 탐색, `KNOWN_TOP_KEYS` 에 `compatibility`·`agents`·`brainPath`·`logging`·`run`·`undo`·`theme`·`lsp`·`contextTokens` 포함, **`normalize_settings_value` / `sync_aliased_setting_keys` 로 VS Code 봉투·점 표기 키·`compatibility.claudeCompat`·`brainPath`·`contextTokens`↔`contextWindow.maxTokens` 동일 기능 별칭 설정 키 양방향 통합**) · `select_profile`(`--profile`/`CONNECT_CODE_PROFILE` 로 서버 프로필 적용, 없는 이름의 `--profile` 은 오류) |
| `webview.rs` | 웹뷰 렌더러, 이벤트 → 메시지 번역 (`usage` 에 `ttftMs`/`elapsedMs`/`tokensPerSec`/`model` 전파, 파이프 끊김 강제 종료 시 `cleanup_before_forced_exit` 백그라운드·스킬 MCP 정리) — tty 모드는 `tty_output` 에 위임. 모델 없이 답한 명령은 `command_reply`/`reply_shown` 으로 화면에 한 번만 냄 |
| `tty_output.rs` | `--output-format tty` 출력기(`TtyOutput`) — 답은 stdout(조각은 이어 쓰고 `finalAnswer` 중복 생략), 진행·도구·승인·오류는 사람이 읽는 줄로 stderr. 모르는 메시지는 출력하지 않음. stdout 이 터미널이 아니면 답을 그 시도가 받아들여진 뒤에 쓰고 재시도하면 버림 |
| `control.rs` | 조종 파일 처리, inbox 폴링 (`write_prompt_with_id` 로 화면 지시 `clientId` 전달, `write_permission_decision` 으로 `remember` vs `rememberForRun` 분리 전달) |
| `i18n.rs` | 국제화 (ko-KR, en-US) — 정규식 키 1종 (`Unknown command: …`) 분기로 보유 (원본 runtimeMessages.ts:565). 전역 UI 언어 `set_ui_language`/`ui_language` + 사전 키 없는 동적 문구용 `tr(ko,en)`/`pick` |
| `mcp.rs` | MCP 프로토콜, stdio(`McpStdioTransport` stderr→null로 파이프 버퍼 교착 차단)/HTTP 전송 (`headers` 지원, `McpServerConfig::from_flexible_value` 별칭 키(`id`/`name` · `type`/`transport` · timeout) 충돌 정규화, `McpManager::from_settings_and_workspace`/`merge_configs` 로 Claude Code 호환 MCP 서버 병합 — 전역 홈 발견은 `auto_load_global_claude_plugins` 게이트 따름) · `McpManager::connect` 는 `mcp_host` 통로가 있으면 프로세스를 띄우지 않고 그 연결을 붙인다 · stdio 서버는 콘솔 창 없이 띄우고 끝낼 때 프로세스 트리째 종료 · HTTP 전송은 `text/event-stream`(SSE) 응답도 `data:` 줄에서 읽는다(`parse_mcp_http_response_body`, streamable-http) · `tools/list` 는 `nextCursor` 페이지 매김을 전부 따라간다 · **취소**(BUG-111): `McpLifecycle.client: Option<Arc<McpClient>>` — `execute_bridge_tool_cancellable`이 `tokio::task::spawn_blocking` + `tokio::select!`로 호출을 띄우고, 중지 신호가 오면 `Transport::abort()`(stdio는 대기 중인 `pending` 응답 채널에 바로 `Err(Aborted)`를 보내 연결은 안 끊고 즉시 깨움, 그 외 전송은 결과를 기다리지 않고 포기)로 서버 응답이나 강제 종료 대기 없이 끝낸다. `cancel_rx`는 매 호출마다 새로 `clone()`하므로 반드시 `borrow_and_update()`로 "지금 값까지 봤다"로 맞춘 뒤에만 `changed()`를 쓴다(안 그러면 이전 턴의 `send()` 이력 때문에 전혀 중지하지 않았는데도 즉시 "중단"된다 — 실제로 겪은 결함) · `McpLifecycle::attach_client()`(2026-12-04, pub(crate)) — 호출부가 전역 락 밖에서 이미 `initialize`+`list_tools`까지 끝낸 `Arc<McpClient>`를 그대로 등록(`p15_mcp_skill.rs::start_cancellable`이 씀) · `McpHttpTransport::new_unchecked()`(pub(crate)) — 호출부가 이미 자체 SSRF 검사(퍼블릭 허용·LAN/루프백만 차단)를 끝냈을 때 쓰는, `new`/`new_with_headers`(localhost 전용)와는 다른 정책의 생성자 · `McpManager::merge_from()`(2026-12-04, M-RT-05 수정) — 다른 매니저의 새 서버만 합류(기존 연결 안 건드림), `workspace_items` 승인 항목도 같이 넘긴다 · `host_str()`/`mcp_zone()`(M-RT-03 수정) — `[::1]` 대괄호 벗기기, 상태 코드를 본문 파싱보다 먼저 확인 |
| `mcp_host.rs` | **앱이 띄워 두는 MCP 서버.** 호스트 `McpHost` — 설정 · 작업 폴더에 맞춰 달라진 서버만 연결(`sync`), 상태(`connecting`·`ready`·`failed`·`approval`·`disabled`) 발행, 프로세스 종료 감지, 작업 폴더 서버 승인 · 다시 연결. `serve` 는 읽기 실패 재시도(5회) 후 stem id 기반 오류 응답을 써 호출자 타임아웃 행을 막고, `answer` 는 `manager` 락을 해제한 뒤 `client.call_tool()` 을 실행한다. 엔진은 `--host-mcp <폴더>` 로 `catalog.json` 을 읽고 도구 호출을 `requests/`·`responses/` 파일로 맡긴다(네트워크 포트 없음). 다른 호스트(CLI·확장)는 종전대로 직접 띄운다 |
| `claude_compat.rs` | **Claude Code 호환 계층** — `.mcp.json` · `.claude/settings*.json` · `~/.claude.json` · `.claude-plugin/{plugin,marketplace}.json` · `~/.claude/plugins/{installed_plugins,known_marketplaces}.json` · `~/.claude/plugins/cache/` · `skills/`(숨김/`.trash`/`synced` 제외 + 이름 중복 제거) · `commands/` · `agents/` 자동 탐색(`discover_*_scoped` + `auto_load_global_claude_plugins`로 전역 `~/.claude` 로드 기본 비활성·opt-in 제어), `${CLAUDE_PLUGIN_ROOT}` 치환 및 `CLAUDE_PLUGIN_ROOT` env 주입, `.connect-code/claude-addons.json` 등록·활성 토글 저장소, `/plugin` · `/addons` (`list|status|install|uninstall|enable|disable|search|marketplace|inspect`) 및 `/<cmd>` 커맨드 `$ARGUMENTS` 전개 |
| `compact.rs` | 컨텍스트 압축, 토큰 보정, **`preflight_gate` = 송신 전 컨텍스트 게이트 단일 진입점** (`PreflightOptions::window_from_server` 서버 탐지 출처 전파 + 선행 `system` 보존 + 기본 창에서도 `compactAtTokens`/예산 초과 시 1단계 도구 결과 절단·2단계 비례 추출 요약 압축 + p9 판정 + p11 창 학습 + p17 아는 창 + p18 안전 경계 + 품질 게이트) · **`manual_compact`**(`/compact`·게이지 클릭 즉시 수동 압축) |
| `journal.rs` | 이벤트 저널, 세션 리듀서 |
| `gate.rs` | 도구 출력 게이트, 원본 보관 |
| `hooks.rs` | 훅 시스템 (`RulesInjector`, `MemoryContext`) — 작업 폴더의 `.connect-code/hooks.json` · `.claude/{hooks.json,settings.json,settings.local.json}` · `.connect-code/plugins/*` · 등록 목록(`claude-addons.json`)의 플러그인과 `integrations.plugins.paths` 훅 수집(`HookOrigin` 으로 작업 폴더/사용자 구분, matcher 적용, `hooks.timeoutMs` 기본 제한 시간 반영). 한 훅 실행 `run_one`(기본 30초·최대 600초 제한, 중지 연동, 자식 프로세스 정리). `hooks.enabled=false` 면 아무것도 읽지 않음 |
| `exec_trust.rs` · `exec_gate.rs` | **작업 폴더 실행 항목(훅 명령·MCP 서버) 승인** — 승인 저장소 `<데이터 루트>/exec-trust.json`(작업 폴더·실행 내용 지문별, 작업 폴더 안에는 저장하지 않음) / `ExecGate`: 대화형 화면은 `workspace_hook`·`workspace_mcp_server`(그 밖의 종류는 `workspace_exec.rs`: `workspace_program`·`workspace_language_server`·`workspace_plugin_tool`·`workspace_skill_mcp_server`·`workspace_agents_config`) 권한 카드, 터미널은 y/N, 답할 수 없으면 실행하지 않고 안내(`--yes` 도 승인 안 함), 읽기 전용·계획 모드는 새로 묻지 않음(`run_hooks` 는 그 모드에서 모든 훅 미실행) · `/hooks pending|trust|untrust` |
| `workspace_exec.rs` | 작업 폴더가 가져온 **실행 · 외부 전송 항목**의 판정 — ast-grep 실행 파일/`sgconfig` `customLanguages`, rust-analyzer(폴더당 한 번), 플러그인 어댑터, 스킬 MCP 서버, 대화·자격 증명을 다른 곳으로 보내는 `agents_config.json`. 승인은 `exec_gate` · `exec_trust` 를 거친다 |
| `safe_git.rs` | 프로그램이 git 을 부를 때의 단일 진입점(`SafeGit`) — 저장소 설정의 훅 · `fsmonitor` · 필터 · 병합 드라이버 · 서명 프로그램을 끈다. 데스크톱 상태 표시 · 병합 · multi-edit 이 사용 |
| `p6_stores.rs` | Notepad, ProjectMemory, ContentBlobStore |
| `p8_context.rs` | 컨텍스트 관리, sha256 |
| `p10_tools.rs` | ToolCallNormalizer, NativeToolProvider, SafeFetch |
| `p11_runtime.rs` | ContextWindowRegistry(창 학습 · `agent.rs` 배선), ProviderRequestCoordinator, SkillLoader · `parse_skill()`(2026-12-04, S-RT-01 수정) — UTF-8 BOM 선두를 벗긴다 · `parse_mcp_block()`(M-RT-04B 수정) — `name`/`transport`/`command`/`url` 단일 값의 둘러싼 따옴표를 벗긴다 · `sync_from_index()`(`p15_mcp_skill.rs`, S-RT-02 수정) — 인덱스에서 사라진 스킬은 제거·정지한다 |
| `p12_auth.rs` | visionInput, OAuth, PluginLoader, `PluginSandbox`(stdio 파이프 연결·줄 단위 읽기·15초 타임아웃), telemetry span |
| `p13_merge.rs` | apply_agent_merge, git 프로세스 실행 |
| `p14_kb.rs` | OpenKbCompiler, LLM 컴파일 파이프라인 |
| `p15_mcp_skill.rs` | skill_mcp_list/start/stop/**call**(2026-12-04 신규), `SkillMcpManager`가 `mcp.rs::McpLifecycle`를 재사용해 실제 JSON-RPC 통신까지 담당 — stdio는 `McpLifecycle::connect()`(실제 handshake 성공해야 running), http는 `McpLifecycle::attach()`(handshake 생략, 호출 시점에만 트래픽) + `McpHttpTransport::new_unchecked`(퍼블릭 URL 허용·LAN/루프백만 차단 — 일반 MCP 커넥터의 localhost-only 정책과 다름) · `stop_all`(엔진 종료 전 떠 있는 자식 전부 정리, `main.rs`의 유일한 정상 종료 지점에서 호출) · **`start_cancellable`/`call_cancellable`**(2026-12-04, F-1 수정) — `agent.rs`의 메인 턴 루프 전용 async 경로, 전역 `shared_manager()` Mutex 를 설정 읽기/결과 등록에만 짧게 쓰고 실제 블로킹 핸드셰이크/호출은 락 밖에서 `spawn_blocking`+`cancel_rx` 경합으로 수행(중지 시 `McpClient::abort()`+`shutdown()`) |
| `grpc_server.rs` | gRPC headless 서버 — 원본 규칙 상태 4종(disabled→missing_dependency→stopped/running) + 의존성 주입 시임; 이 빌드만 stopped→start 시 TCP 바인딩 후 요청을 control inbox 로 전달 |
| `integrations.rs` | Calendar, Telegram, Firecrawl — 상태 도구 5종 배선됨 (p20 디스패치 + tools.rs), secrets 는 파일 저장소, 실제 나감은 SafeFetch 경로 |
| `optional_feature_status.rs` | 원본 `OptionalFeatureStatus.ts` 조합 모듈 — 12줄 순서 그대로 + `DOCTOR_LINES_ALREADY_PRINTED` 5종 필터 (실행 배선: doctor.rs) |
| `web_search.rs` | DuckDuckGo 웹 검색 |
| `plugin.rs` | 플러그인 매니페스트 파싱(`plugin.json` · `.claude-plugin/{plugin,marketplace}.json` · `.codex-plugin/plugin.json`) + Loader/Sandbox/Tools (`skill_paths`/`command_paths`/`agent_paths`/`mcp_config_paths` 수집) — 실행 배선: `tools.rs::build_active_skill_index` · `register_plugin_tools` · `mcp.rs` |
| `memory.rs` | ProjectMemory |
| `slash.rs` | 슬래시 명령 레지스트리 |
| `env_vars.rs` | CONNECT_ 환경 변수 및 공용 `<Connect Code>/.env` 파싱(`parse_env_file` · `load_shared_env_file` · `CONNECT_CODE_DATA_DIR` · `CONNECT_CODE_LOG_DIR`) — `Settings::load` 의 env 경로 (파일·시크릿·프로세스 env 우선, `.env` 폴백) |
| `vscode_secret_store.rs` | VS Code secret 연동 |
| `workspace_guard.rs` | workspaceGuardedConfiguration — `is_within_workspace`(링크·`..`·아직 없는 경로까지 실제 위치로 비교). `check_permission` 의 작업공간 밖 trust 지름길 차단과 `permissions::reads_outside`(작업 폴더 밖 읽기는 `dangerFullAccess`·`--yes` 가 아니면 승인 필요, 예외는 `tools::outside_read_roots`: 첨부 복사본·켜진 스킬·작업 트리의 원래 프로젝트) 가 사용 |
| `contract.rs` | **계약 표 단일 모듈** (D-1) — 플래그 18 · env 2 · RuntimeEvent 29 · 웹뷰↔호스트 19/19 · VS2022 전용 9 + 옛 화면 7. 이름만 담고 생성 함수는 `webview_protocol.rs` 에 둔다. `lib.rs` 에서 재export, 대조 시험 `tests/contract_surface.rs` |
| `storage.rs` | **스토리지/IO 어댑터 계층** (07-PhaseA §6 "storage 포트") — 루트 단일 지점(`root`/`path`, 그 전엔 17개 인라인) + 형식별 어댑터 3종: `JsonFile`·`JsonLines`·`BlobDir`, 공통 포트 `StorageAdapter`(read/write/delete). plan·goal·undo·trust·p6_stores·session 경로가 여기에서 나온다 · `ignore_generated_state` — 앱이 만드는 상태 파일을 `.connect-code/.gitignore` 에 등록(있으면 고치지 않음) · 사용자 폴더(`skills/` · `plugins/` · `commands/`)는 예외 규칙으로 git 에 남고, 앱이 만든 글 그대로인 `.gitignore` 만 갱신 · `atomic_write`(코드감사 2026-12-01, DL-04) — 같은 디렉터리에 임시 파일로 쓰고 `rename`(Windows 재시도 포함)으로 바꿔 치우는 공용 원자적 쓰기, `JsonFile::write`/`run_history.rs`/`config.rs::SecretStore`가 쓴다 |
| `model.rs` | **공용 타입 파일** (06-계약표 §5 데이터 명세) — 세션 파일 형식 타입 4종(`SessionStore`·`SessionConversation`·`SessionMessage`·`SessionEcho`, 키는 전부 코드 실측) + 나머지 엔티티(plan/goal/undo/trust/p16/args/config) **재수출**. 선언만 담고 session.rs 는 기존 `Value` 경로 그대로 쓴다. `lib.rs` 에서 재export, 시험 `model::tests` 2건 |

### harness/src/ — connect-harness

| 파일 | 책임 |
|------|------|
| `main.rs` | WebView2 하네스, 6개 시나리오 · 46개 검사 (question-config 없이 40개). 화면은 데스크톱과 같은 `connect_engine::webview::page_html()` 을 싣는다 (엔진 라이브러리 의존) |

### desktop/src/ — connect-desktop

| 파일 | 책임 |
|------|------|
| `main.rs` | 데스크톱 앱 진입점(`windows_subsystem = "windows"`) — 화면 문구는 `tr!(ko, en)` 매크로(파일 상단, 하위 모듈 공용), 옛 최상위 생성 키 → `generation.*`/`runtime.*` 이전(`adopt_legacy_generation_keys`), `sync_engine_ui_language` UI/엔진 언어 동기화, **화면 지시 루프에 느린 작업을 두지 않음**(파일 목록 `spawn_workspace_tree` — 같은 폴더의 직전 `git` 표시(`LAST_GIT`)로 먼저 보내고 가장 늦은 요청(`TREE_REQUEST`)만 반영, 서버 연결 검사·모델 재조회는 별도 스레드), 상단 연결 상태 `send_connection_status`(설정을 읽지 못하면 `configError`/`configPath` 동봉)·`send_i18n`(설정 오류에도 메뉴 문구 전송), **내장 로컬 A2A HTTP 서버(`LocalA2aInner` · `sync_local_a2a_server` — `/.well-known/agent-card.json` 및 JSONRPC/HTTP+JSON 디스패치, `require_token`(BUG-112) 켜면 `ensure_a2a_local_token`이 `SecretStore`(`a2a-local-token`)에서 토큰을 읽거나 새로 만들어 `live_token: Arc<Mutex<Option<String>>>`로 서버에 실시간 전달 — 재시작 없이 켜고 끌 수 있다, 설정 창에 토큰 표시·복사 버튼)**, 원본 웹뷰 IPC 전종 디스패치(`permissionDecision` 의 `allowForRun` → `rememberForRun: true` 및 `allowAlways` → `remember: true` 분리 전달, VS Code 전체 설정 7탭 저장·내보내기/가져오기(저장 전 `setting_rules`(`overlay.js` 의 설정 정의를 읽음)·`drop_invalid_settings` 로 형식·범위가 맞지 않는 값은 저장하지 않고 항목별 이유를 알림)·`outputVisibility` 실전파, 잘린 첨부 안내(`attach_and_notify`), `desktop_i18n_message` 데스크톱 전용 i18n 문구 유지, `manageSkills`·`desktop:searchWorkspace`·`agentManager:get` 백그라운드 `thread::spawn` 오프로딩, **프로필별 `SecretStore` DPAPI 저장·동기화·마이그레이션**, `fetch_models_detailed`/`summarize_models_error`(401/403/5xx·JSON 오류 UI 전파 및 비밀값 마스킹)·`fetch_models`/`resolve_and_sync_model`/`test_profile_connection`, **상주 엔진 데몬(`--daemon --interactive-control`) 생명주기 관리(`engine_busy`/`shutdown_warm_engine`/`stop_epoch` 중지 세대, `stopGeneration` 우선 처리로 `Stop→즉시전송` 경합 방지, 호스트 관리 대기열 `pending_queue` + `--prompt-id`/`clientId` 전달 + `desktop:cancelQueuedPrompt`/`desktop:runQueuedNow`, `engine_crash_recovering`(BUG-001, 12차 QA 2026-12-01): 엔진이 `streamEnd` 없이 죽으면 `engine_is_generating`을 복구가 끝날 때까지 강제로 "생성 중"으로 묶어 둔다 — 죽은 프로세스만으로는 `engine_busy` 값과 무관하게 바로 "idle"로 보여, 워커의 200ms 폴링이 `recover_from_unexpected_engine_exit`의 대기열 비우기보다 먼저 다음 프롬프트를 집어가 버리는 경쟁이 있었다)**, **`regenerationId`(BUG-110)**: `dispatch_prompt_now`가 프롬프트를 디스패치하는 순간(스트림이 끝나는 순간이 아니라) `current_prompt_id`에 그 턴 자신의 안정적인 id를 정하고 그대로 `regen_prompts`에 적어 둔다 — 상주 엔진의 리더 스레드는 `streamEnd`마다 새 uuid를 뽑지 않고 이 값을 그대로 쓴다(자동 이어쓰기로 같은 글묶음이 `streamEnd`를 여러 번 내도 id가 안 바뀌어 "다시 생성"이 드리프트하지 않는다). `resolve_regenerate_target`은 id가 주어졌는데 못 찾으면 최신 질문으로 바꿔치기하지 않고 안내만 한다, **WebView2 `with_clipboard(true)` + UI 스레드 즉시 실행 Win32 `CF_UNICODETEXT` 클립보드 IPC(`desktop:copyText`, `write_text_to_clipboard`)**, `shutdown_on_exit_fast`(`CloseRequested`/`Cmd::Exit` 비블로킹 즉시 종료), **1.5초 주기 작업 폴더 파일 감시 스레드 + 외부 변경 알림**(알림을 `git` 목록 갱신보다 먼저 보냄), 창 크기 복원/저장, 좌측 작업 폴더/Git 상태 포함 파일 트리·미리보기·편집 저장, 세션 삭제/고정/검색(`renameSupported: true` 유지), Diff/Undo/Redo, 터미널·신뢰 규칙, 프롬프트 라이브러리, MCP 대시보드, Second Brain 브라우저, 활동 이력, 멀티모달 이미지 붙여넣기 `imagePasteEnabled: true`) · **작업 폴더**(`choose_workspace` — 설정된 폴더가 없으면 만들지 않고 기본 폴더를 열어 알림, 설정은 유지 · 실행 중 사라지면 지시를 보내지 않음 · 전환 후 갱신 `after_workspace_switch`) · **편집기 상태**(`desktop:unsaved` 를 IPC 처리기에서 바로 받아 창 닫기·폴더 전환 전에 네이티브 확인 `confirm_dialog`) · **편집기 저장**(`SaveOptions` — 줄바꿈 보존, UTF-8 변환은 동의 후, 없어진 파일은 `missing` → `recreate`) · **터미널**(`TerminalState` — 한 번에 한 명령, 작업 폴더별 `cd` 위치, 중지) · **입력 초안**(`desktop:draft` → 세션 파일 옆 `input-draft.txt`) · **WebView 생성 재시도**(`WEBVIEW_ATTEMPTS`, 실패 시 안내 창 후 exit 1) · 프로필 추가는 같은 이름을 거절하고 삭제·재사용 시 전용 키를 지움(`forget_profile_key`) · 화면은 앱 주소(`is_app_page`) 밖으로 이동·새 창을 열 수 없고 IPC 도 그 주소의 말만 듣는다. 외부 웹 링크는 확인 후 기본 브라우저(`Cmd::OpenLink`) · 닫기 확인은 편집 파일과 저장 전 창(`unsaved_windows`)을 함께 묻는다 · 편집기 저장은 수정 시각과 내용 지문(`diskHash`)으로 외부 변경을 가린다 · `start_mcp_host` — 실행과 함께 MCP 연결, 설정 · `.mcp.json` · 승인 기록 · 작업 폴더가 바뀌면 다시 맞춤, 종료 때 끝냄 |
| `config_file.rs` | 설정 파일 "읽고 고쳐 쓰기" 의 직렬화(`lock`)와 임시 파일 교체(`replace`) — 백그라운드 모델 동기화와 화면 선택(모델·모드·사고 수준·UI 상태·작업 폴더)이 사용 |
| `live_turn.rs` | 진행 중인 차례의 화면 메시지 보관(`LiveTurn`) — 실행 중 새로고침한 화면에 `main.rs::replay_live_turn` 이 지난 대화·진행 중 지시·승인 카드를 다시 보냄 |
| `close_forward.rs` | (Windows) 본 창 대신 보조 창(`Tao Thread Event Target` · `UAC_InputIndicatorOverlayWnd`)으로 간 `WM_CLOSE` 를 본 창으로 넘기는 tao 메시지 훅(같은 스레드 창만 해당) + `spawn_ime_overlay_guard`(BUG-001, 2026-11-30 → 12차 QA `BUG-003` 보강, 2026-12-01): 본 창과 다른 스레드에서 만들어지는 보조 창(입력기 표시 창 등)은 그 훅이 못 받으므로, 50ms 마다 `EnumWindows` 로 "본 창이 아닌, 같은 프로세스의 소유자 없는 최상위 창"을 전부 찾아 본 창을 소유자로 지정(`GWLP_HWNDPARENT`)해 `.NET Process.MainWindowHandle`/`CloseMainWindow` 후보에서 원천적으로 뺀다 — 특정 클래스 이름 하나만 쫓던 이전 방식(500ms 주기)이 12차 QA에서 다시 타임아웃을 냈다 |
| `workspace_ops.rs` | 작업 폴더 경계 검증 기반 파일/폴더 CRUD(`create`/`rename`/`delete`), OS 탐색기 열기(`explorer /select`), Git 브랜치·파일별 변경 상태(`M`/`A`/`D`/`?`), 작업 폴더 전체 텍스트/정규식 검색(`search_in_workspace`), 내장 실행 터미널(`run_terminal_command` — 기다리는 동안 stdout/stderr 를 스레드로 비우고, 엔진 `tools::powershell_script`/`decode_console_bytes` 로 한글 출력 보존), 작업 폴더 전체 파일 이름 검색(`find_files` — 파일 20만 개까지, 목록을 5초 재사용), 변경 감시용 파일 스냅샷(`workspace_file_snapshot`)과 바뀐 파일의 새 크기·수정 시각 목록(`modified_files`), Windows 자식 프로세스 콘솔 숨김 헬퍼(`hide_console_window`, `CREATE_NO_WINDOW`) · 새 이름 검증 `validate_new_name`(생성·이름 변경 공용) · 삭제는 휴지통(`move_to_recycle_bin`, 휴지통이 받지 못하는 이름은 바로 삭제) · 내용 검색은 깊이 제한 없이 4MB·파일 3만·일치 1만·8초 한도이며 생략을 결과에 표시 · 터미널은 제한·중지 때 프로세스 트리 종료, `cd` 위치 반환, 긴 출력은 앞과 끝 유지 · 삭제된 파일도 변경 목록에 보고(감시 600개) · `..` 은 폴더 마디일 때만 거절(`climbs_up`) |
| `diff_undo.rs` | UI 상태(`desktopUi`: 테마·창 크기·사이드바·모달리스 좌표) 영속화, LCS 라인 단위 통합 Diff 계산(`compute_line_diff`), `UndoManager` 기반 체크포인트 조회·Undo/Redo 실행, `TrustStore`(`trust.json`) 조회/개별 제거/초기화, 프롬프트 라이브러리 CRUD |
| `mcp_brain.rs` | MCP 서버 설정 CRUD 및 `McpManager::connect` 실연결·도구 조회 테스트(`mcp_test_server`, 2026-12-04 D-RT-03 보안 수정 — 연결 전 `mgr.workspace_items()`에서 찾은 항목을 `ExecTrust::is_trusted()`로 확인, CLI(`agent.rs`)와 같은 승인 집합·저장소 — 작업 폴더 밖 앱 설정으로 추가한 서버는 그대로 승인 없이 테스트됨), Second Brain 볼트 Markdown+Vault 개념 노트 탐색/검색/읽기/편집/생성, `LOG/run-history.jsonl` 실행 이력·성능(`tok/s`) 집계, Win32 `FlashWindowEx` 백그라운드 작업표시줄 알림 · 노트 저장 거절은 `saveError` 로 창에도 전달 · `TEST_DATA_DIR_LOCK`(`pub(crate)`, `#[cfg(test)]`) — `CONNECT_CODE_DATA_DIR` 를 건드리는 테스트가 공유하는 락(`main.rs::tests` 도 같은 걸 씀) |
| `overlay.js` | Desktop 기본 덧씌움 — **네이티브 클립보드 심(`installDesktopClipboardShim`)**, 버튼·드롭다운 크기 보정, 배경 명도 기반 사고 모드 고대비 동기화(`syncThemeContrastColors`), 좌측 작업 폴더 & 파일 탐색기 사이드바, 파일 이름 검색(`searchFiles` — 화면 목록이 폴더 전부가 아니면 호스트의 `desktop:findFiles` 에 맡김)·폭 640px 이하에서 탐색기 자동 접기·대화 영역을 감싸는 `.connect-dt-split` 의 `flex-basis:0`(없으면 긴 대화가 입력 때마다 다시 배치됨), VS Code 호환 설정 모달(**`에이전트 · A2A` 카테고리 대시보드** 및 미적용 호환 키 명시 태그 포함: 역할·서버/모델·스킬·기능별 MCP 매핑·로컬 A2A 서버 상태·손상 설정 경고·A2A 확인/이력 인라인 편집 및 `전체 설정 저장` 직렬 오류 보존)·가져오기/프로필/스킬 모달(프로필 창을 요청한 뒤 도착 전에 다른 창을 열거나 Esc 를 누르면 버림 — `profileRequest`) 및 `window.__connectDesktopInternal` 공유 브리지(`requestCloseModal`/`setCloseGuard`) · 변경이 있는 설정/스킬 창은 닫기 전에 확인(`closeGuard`/`requestClose`/`skillDirty`) · 정수 칸 검사 · 프로필 삭제 확인 · 스킬 창은 읽는 중 표시 후 채움(`skillsWait` — 닫은 창에는 늦은 답을 버림) · 저장 전 창은 `window.__connectUnsavedWindows` 로 알린다 · 설정 편집 창은 저장해도 닫지 않고 저장한 값을 기준으로 삼음 · 스킬 적용 변경은 창을 다시 만들지 않음 · 같은 제목의 창을 다시 그리면 스크롤 위치 유지 |
| `overlay_enhancements.js` | Desktop 고도화 UI 모듈 — `/` 슬래시·`@` 파일 플로팅 자동완성, 세션 모달 검색·고정·삭제 확장, 툴바 실시간 연결 상태 칩(401 인증 필요/오류 사유 툴팁·1280px 단일 행 툴바·아이콘 `aria-label`·유휴 `#ccAmLiveChip` 숨김)·테마 전환(`dark`/`light`/`system`)·Undo/Redo/Diff(Diff/Second Brain `.connect-vsc-modal` 헤더 패딩 보정)·터미널·**에이전트 관리 버튼(`🤖`) & 실시간 상태 칩**·MCP(긴 실행 명령 3줄 클램핑)·활동 이력·신뢰 규칙·커맨드 팔레트(`Ctrl+K`/`Ctrl+P`, `document` `Escape` 닫기·에이전트 관리 진입 항목·닫기 `✕`/`ESC 닫기` 힌트), **비활성 `#voiceButton` 숨김 · 미연결/인증 실패(`ok===false`) 온보딩 배너(`#connectOnboardingBanner` + HTTP 오류 사유 · 설정 파일 값 오류는 서버 오류와 구분)**, **critical/외부 경로 승인 카드 `allow-run`(`이번 실행 동안 허용`) 버튼 보강(`data-cc-rid`)**, 탐색기 CRUD(상대/전체 경로 네이티브 복사 · **생성/이름변경 커스텀 모달 `openTextPromptModal`**)·내용 검색 탭, **다중 탭 모달리스 코드 편집기**(줄 번호·커서 좌표·구문 강조·`Ctrl+F` 찾기/바꾸기·최소/최대화·외부 변경 배너(탭이 담은 판과 크기·수정 시각이 다를 때만) · 충돌한 파일은 `강제 덮어쓰기`/`다시 불러오기` 전에는 덮어쓰지 않음 · 좁은 창에서는 화면 안으로 크기·위치 보정(`keepEditorInView`) · 상태 줄은 언어 전환을 따름(`setMtStatus`)), 시각적 Diff 뷰어, 하단 내장 터미널 드로어(실패 시 AI 오류 수정 요청), 프롬프트 라이브러리 칩 바, **대기 중인 명령어 인라인(`[▶ 바로 실행]`/`[✕ 취소]`) 및 입력창 상단 대기열 바(`connectPendingQueueBar` + 채팅 자동 하단 스크롤)**, MCP 대시보드, Second Brain 분할 노트 브라우저(미저장 변경 닫기 가드 `setCloseGuard`/`noteDirty`), 실시간 `⚡ tok/s · TTFT` 배지 및 활동 이력 대시보드, `window.__onMessage` 감싸기(중지 버튼 뒤 다음 `streamStart` 까지 늦게 온 실행 메시지 폐기 + `agentStatus` 원본 전달 후 `__amHandled` 중복 방지 및 채팅 표시명/한글 상태 치환) · 편집기 탭은 이름 변경·삭제·폴더 전환을 따름(`onEntryRenamed`/`onEntryDeleted`/`closeEditor`)·미저장 목록 보고(`reportUnsaved`)·저장 거절 시 확인 후 재전송 · 터미널 실행 표시·중지 · Esc 로 터미널·도구 메뉴 닫기 · 입력 초안 보내기/되돌리기(`useDraft`) · `desktop:unsaved` 는 파일과 창 이름을 함께 보낸다 · 폴더를 옮기면 입력칸을 새 폴더의 초안으로 바꾼다 · 읽기 전용 이유 표시 · MCP 창의 연결 상태 목록(`onMcpStatus`)과 🔗 버튼의 연결 수 |
| `overlay_agent_manager.js` | **Desktop 멀티에이전트 · MCP · A2A 3단 모달 편집기** — 좌측 계층 트리(메인·서브 동적 추가/복제/삭제, `A2A`/`A2A-R`·스킬·MCP 배지), 중앙 SVG 비주얼 연결 맵·실시간 노드 상태·VRAM 충돌 경고, 상단 정책 바에 **전역 A2A 설정(`ccAmPolLocalSrv` 로컬 서버 켜기·`ccAmPolLocalPort` 포트·`ccAmPolRecordLog` 통신 이력 기록·`ccAmPolToken` 토큰 보호)** — `overlay.js::renderAgentsSettingsPanel` 의 구 설정 탭과 같은 `cfg.a2a` 를 공유(BUG-114, 2026-11-30: 전용 모달에만 없어 사실상 안 보이던 것을 추가), 우측 5탭(`white-space: nowrap`) 인스펙터(`서버 · 모델` / `스킬`[메인+서브 공용, 드래그 정렬·`.md` 업로드] / `MCP 기능 매핑`[서버·목적·허용 도구] / `A2A 통신`[`a2a_local`/`a2a_remote`·`JSONRPC`/`HTTP+JSON`·로컬 A2A 서버 상태(켜져 있고 토큰이 있으면 `ccAmLocalSrvToken` 값 표시 + 복사 버튼)·최신 타임스탬프 기반 Card 탐색/통신 확인·AgentCard JSON 미리보기·최근 태스크 이력] / `프롬프트`) 및 `openForAgent(agentId, tab)` API · 저장 전 변경이 있으면 `window.__connectUnsavedWindows` 로 알려 앱 닫기 때 확인 |
| `../build.rs` · `../assets/` | Windows PE 실행 파일 아이콘(`icon.ico` + `app.rc` → `rc.exe`) 및 창 타이틀바/작업표시줄 아이콘(`icon_64x64.rgba` · `icon.png`). VS Code 확장 아이콘은 `wrapper/vscode/assets/` (`icon.png` · 컬러 `icon.svg` · 활동 표시줄용 단색 `activitybar.svg`) |

### tools/vsixpack/ — connect-vsixpack (D-5)

| 파일 | 책임 |
|------|------|
| `src/lib.rs` | 스테이징 → `.vsix` 조립 (zip·deflate — 엔진이 이미 쓰는 dep 재사용, 신규 0) · `[Content_Types].xml`+`extension.vsixmanifest` 루트 2종 · 원본 VSIX 항목 목록·manifest 비교 (바이트 비교 아님 — 계획 §2 리스크 명시) |
| `src/main.rs` | CLI 얇은 진입점 (`--stage/--out`, `compare --mine/--against`) — 05 §3 시그니처 정본. `cli(argv)` 는 **param 을 쓴다** (2026-11-19 wiring-04-05: env::args() 재읽기 결함 정정 — 호출 지점이 시그니처를 따르게) |
| **call site (stage4 → stage5)** | `RUST/wrapper/vscode/scripts/build-vsix.mjs` L170-171 — `CONNECT_CODE_RUST_VSIXPACK` 켜지면 `connect-vsixpack --stage . --out <vsix>`, 없으면 vsce 폴백 (계획 04 §2). 시름 시험: `tests/seam.rs` (2/0 실측) |
| `tests/pack.rs` | D-5 시험: 만든 `.vsix` ↔ 원본 VSIX 항목 목록·manifest — 허용 차이 명시 (C-10 허용 2곳의 번들 산출물 · 대/소문자 드리프트 · 사본-최신 드리프트 · vsce Tags 파생 1건) |
| `tests/seam.rs` | **wiring-03-04 시름 시험** — stage 3 문서 엔트리포인트(`scripts/build-vsix.mjs`) 가 스위치 켜진 상태에서 stage 4 도구를 실제로 부르는가 (실측 통과 · 무거워 `#[ignore]`). 폴백(vsce) 은 텍스트 고정 |

### wrapper/vscode/ — Phase C TS 셸 (원본 사본)

원본 `src/` 사본 + 확장 기능: **`resources/skills/` = 번들 기본 스킬의 유일한 원본(엔진 `build.rs` 도 여기서 내장) · `src/skills/BundledSkills.ts` 가 설치 폴더에서 위로 걸어 올라가 이 폴더를 찾아 `settings.skills.paths`(Settings.ts · CliSettings.ts)에 마지막으로 더한다(끄기 `CONNECT_CODE_BUNDLED_SKILLS=0`)**, ① `src/engine/runtime/createRuntimeEnvironment.ts` 분기 (`CONNECT_CODE_RUST_ENGINE` + `extraTools` 주입) ② `src/engine/runtime/RustRuntimeProxy.ts` ③ `scripts/build-vsix.mjs` (`CONNECT_CODE_RUST_VSIXPACK` → `connect-vsixpack`) ④ Claude Code 플러그인/마켓플레이스 호환(`PluginLoader.ts` · `ManifestParser.ts` · `RuntimeSkillCatalog.ts`) ⑤ **멀티에이전트 관리 모드**: `src/engine/agents/AgentManagerConfig.ts` · `src/engine/agents/AgentOrchestrator.ts` · `src/ui/webview/agentManagerModal.js` · `WebviewHtml.ts`(`#agentManagerButton`) · `SidebarChatProvider.ts`(`agentManager:*` IPC + 3단계 오케스트레이션).

### wrapper/vs2022/ — connect-rust-wrapper

| 파일 | 책임 |
|------|------|
| `src/main.rs` | **래퍼 exe (B-2)** — 05-Rust-구현상세 §2.2 의 7단계 그대로: 인자 패스스루 · 엔진 경로(env → `../bin/connect-engine.exe`) · stdout/stderr **자기 throughput**(§2.4 권장안 A 의 래퍼 측 절반) · 종료코드 전달 · spawn 실패 시 stderr+exit 1. 의존성 0 (std 만). 기존 JS 래퍼 `out/cli.js` 673 B 는 폴백으로 유지 |
| `ConnectCode.Vs2022/` · `ConnectCode.Vs2022.Tests/` · `ConnectCode.Vs2022.Harness/` | **VS2022 C# 셸 사본 + B-3 배선** — `EngineLocator.cs` 가 `connect-rust-wrapper.exe` 를 최우선 탐색하고, `CliProcess.cs` · `AttachmentBuilder.cs` 가 `.exe` 래퍼일 때 `NodeLocator` 없이 직접 실행 (`out/cli.js` 폴백 유지). `ChatToolWindowControl.cs` 가 `agentManager:*` 메시지를 `ui-agent-manager` 로 비동기 위임하고 공유 `agentManagerModal.js` 3단 모달과 연동 |
| **VSIX 동봉 (2026-11-23)** | `ConnectCode.Vs2022.csproj` 의 `ConnectCollectRustEngine` 가 `target/release/connect-rust-wrapper.exe` · `connect-engine.exe` 를 VSIX `bin\` 에 담는다 → `EngineLocator` 가 래퍼를 먼저 찾아 채팅 엔진이 Rust. `build.ps1` 이 cargo 릴리스 빌드를 먼저 돌리고 `ConnectRequireRustEngine=true`. `ConnectionTest.Execute` 도 exe 면 Node 없이 직접 실행. `TargetVsixContainerName` 으로 버전 포함 파일명(`ConnectCode.Vs2022-<ver>.vsix`)을 생성·전달하고 이전 파일은 정리한다 |
| `tests/wrapper.rs` | 05 §6 시험 표 2건 (`wrapper doctor` == `connect-engine doctor` 필드 단위 · 강제종료 후 2초 내 엔진 소멸은 엔진 측 `engine/tests/orphan_exit.rs`) + 패스스루/경로 규칙 |

### webview/

| 파일 | 책임 |
|------|------|
| `index.html` | **원본** 화면 뼈대 (자리 표시 `__NONCE__` · `__CSP_SOURCE__` · `__STYLE_URI__` · `__*_URI__`) |
| `main.js` · `main.css` · `formatter.js` · `messaging.js` | **원본 자산 — 실행 경로에 배선됨.** `engine/src/webview.rs::page_html()` 이 한 장으로 인라인한다(`asset_base` 가 있으면 URI 참조) · `formatter.js` 는 중첩 목록 · `_기울임_` · `~~취소선~~` 을 그리고 그림 문법은 내려받지 않는 링크로 보인다(확장 사본과 같아야 한다) · `formatToolResult()`(2026-12-04, F-1 수정) — `content`가 빈 문자열이면(`webview_protocol.rs::tool_result_view()`가 `content`/`data` 없는 일반 객체 결과를 `{content:"",data:원본}`으로 감싼다) `data`로 폴백한다(셸 도구 분기는 이미 `result.content \|\| ""`로 이렇게 했는데 일반 분기만 `typeof==="string"`만 봐서 빈 문자열을 "진짜 결과"로 그려버렸다 — `skill_lookup` 등 content 없는 도구 전부가 영향받았다) |
| `i18n/en.json` · `i18n/ko.json` | 화면 문구 묶음 — 원본 `src/i18n/{en,ko}.ts` 를 옮긴 사본. 인라인 페이지가 함께 싣고 `i18n:get` 에 스스로 답한다 |

화면 ↔ 호스트 이음매는 `page_html()` 이 싣는 심 하나다: `acquireVsCodeApi`(화면 → 호스트, wry `window.ipc` / WebView2 `chrome.webview`) 와 `window.__onMessage`(호스트 → 화면, `message` 이벤트로 변환).

## 핵심 프로토콜

1. **조종 파일**: `<조종>.inbox/*.json`(이름 순) 다음에 `--queue-control-file` 경로 자체 — 둘 다 한 번 읽고 지운다(`control::pending_message_files`), 250ms 폴링. 호스트 셋은 inbox 에 쓴다
2. **웹뷰 메시지**: stdout JSON Lines
3. **IPC**: `window.chrome.webview.postMessage`
4. **권한 모드**: readOnly · workspaceWrite · dangerFullAccess

TypeScript/C# 원본과 Rust 재구현의 파일 대응.

## engine/ — CLI 엔진

| Rust 파일 | 원본 | 내용 |
|---|---|---|
| `src/main.rs` | `src/cli/main.ts` | 진입점 — run · doctor · models · sessions · ui-html · ui-init(5줄: init·modelsList·modeState·outputVisibility·optionalUi) · ui-sessions(`renameSupported: true`) · ui-session(new·load·restore·**rename `<id> b64:<title>`**) · ui-attach(`attachedPrompt` + base64 `AttachedFile` 객체 지원) · **ui-i18n** (10종) |
| `src/args.rs` | `src/cli/CliArgs.ts` | CLI 인자 파싱 — 플래그 우선순위 |
| `src/config.rs` | `src/config/schema.ts` | 설정 — engine · baseUrl · model · mode · permissionMode · stubMode · **점 표기 키 펼치기**(`expand_dotted_keys`, help 가 광고한 경로 — `"connectCode.maxIterations": 30` 같은 평면 키) · 로딩 실패 메시지는 파일 경로+이유를 함께 낸다 |
| `src/provider.rs` | `src/providers/` | 프로바이더 — openai-compat · anthropic · stub |
| `src/agent.rs` | `src/engine/agent/` + `vs2022/.../Engine/` | 에이전트 루프 — 도구 · 권한 · 질문 · 조종 파일 폴링 · AGENTS.md 시스템 주입 · **사전 창 크기 탐지(`effective_window <= 16_384` 시 코어 도구 축약 및 시스템 프롬프트 슬림화)** · `run_subagent` · **툴 루프 가드**(동일 지문 3회 반복 중단) · **실행 로그 배선** · slash 워크플로(/plan-execute · /goal · /ultrawork) |
| `src/exec_log.rs` | `src/engine/runtime` `RunExecutionLog`/`LogRedaction` | 실행 로그 — `LOG/` JSONL(run-start/end · tool · event) + 비밀 마스킹(이름 1차 · 형태 2차) |
| `src/host.rs` | `src/engine/runtime/createRuntimeEnvironment.ts` + `EngineLocator` | 호스트 환경 — 엔진 프로세스 스폰·관제, 조종 파일(prompt/steer/stop/승인/질문) 통신, stderr 수집(백그라운드 스레드). **실사용 호출자 0건**(자체 테스트만) — 데스크톱은 `desktop/src/main.rs` 가 엔진을 직접 띄운다. 연결 대비 예비 계층 |
| `src/tty.rs` | `src/cli` `StdinArbiter`/`CliPermissionPrompter`/`CliQuestionHandler`/`ttyRenderer` | CLI 터미널 인터랙션 — stdin 줄 중재(권한 y/n · 질문 · 조향), tool-error 접기 |
| `src/plan_graph.rs` | `src/engine/runtime` `PlanGraph*.ts`/`PlanGraphNodes.ts` | 계획 그래프 — 노드·의존성·사이클 감지·topological 순서·ready 노드 |
| `src/background.rs` | `src/engine/runtime` `WorkerTaskStore`/`InProcessTeammateTask` | 워커 작업 저장소 — `worker_task`·`worker_task_output`·`worker_task_stop` 도구 3종(pending→running→stopped) |
| `src/brain.rs` | `src/engine/runtime` `OkfVaultStore`/`VaultIndexRetriever` | Second Brain — 개념 vault(`.connect-code/brain/`) + `secondBrain.retrievalMode`(`vectorless`/`vector`/`hybrid`) 기반 키워드·`BrainVectorStore` 코사인 유사도·`BrainGraph` 하이브리드 검색, `brain_write`·`brain_query`·`brain_read` 도구 3종 |
| `src/run_history.rs` | `src/engine/runtime` `RunHistoryService` | 실행 이력 — `LOG/run-history.jsonl` + `LOG/last-run.json` (`model`·토큰·`ttftMs`·`elapsedMs`·`tokensPerSec` 포함), 타임라인 + `run_log_lookup` 도구(비밀 마스킹) |
| `src/stable.rs` | `src/engine/runtime` `StableStringify`/`DuplicateReadShadow` | 안정 직렬화(JSON 키 순서) + 중복 읽기 지문 감지 |
| `src/plan.rs` | `src/engine/runtime` `PlanOrchestrator`/`PlanStore` | 계획 — phase 저장/실행 + **`decompose` LLM 분해(`cancel_rx` 즉시 취소 지원**, 실패면 기본 3단계) |
| `src/goal.rs` | `src/engine/runtime` `GoalRuntime`/`GoalStore` | 목표 — 반복 실행(최대 N회) + 저장소 — 결과에 `ok` 키(agent.rs 결과 카드가 읽는다) |
| `src/multiedit.rs` | `src/engine/runtime` `MultiEditOrchestrator`/`SubagentRunner` | 멀티-편집 — 병렬 task + `SubagentRunner`(리포트 읽기·수용 판정) + worktree |
| `src/compact.rs` | `src/engine/runtime` `ContextCompactor`/`BlockCompactor` | 토큰 예산 초과 시 오래된 도구 결과 압축 + 의미 map-reduce(semantic/extractive/truncate) + 블록 압축 |
| `src/gate.rs` | `src/engine/runtime` `ToolOutputGate`/`ArtifactSink` | 큰 도구 출력 → envelope + 메모리 artifact |
| `src/journal.rs` | `src/engine/runtime` `EventJournal`/`ResumeSnapshot` | 세션 저널 — 결정·규칙·오류 이벤트 + 재개 스냅샷 |
| `src/recovery.rs` | `src/engine/runtime` `FailureKind`/`RetryPolicy`/`RecoveryLedger` | transient 에러 재시도 정책 |
| `src/verify.rs` | `src/engine/runtime` `CompletionVerifier` | 완료 검증 명령 실행 |
| `src/undo.rs` | `src/engine/runtime` `RunUndoManager`/`RunUndoStore` | 쓰기 도구 before/after 스냅샷 undo, 실패 쓰기 정리(`discard_file_if_unchanged` · `commit_open` 무변동 체크포인트 제거). **중단 복구**: 셸 명령 전에 실행 전 상태를 `.connect-code/bash-inflight-<체크포인트>.bin` 에 남기고(`persist_bash_inflight`), 프로세스가 죽었으면 다음 `load` 가 그 명령의 변경을 복구(`recover_bash_inflight`, 명령 시간 제한 뒤의 변경은 제외). 변경 없이 중단된 요청은 다음 Undo 가 한 번 알리고 멈춤(다시 실행하면 이전 작업을 되돌림). 명령이 깨진 글자(U+FFFD)를 남기면 경고. **셸 변경 추적**: `capture_workspace_snapshot(명령)` → `record_bash_diff` (`BashTrackLimits`: 목록 100,000 · 내용 보관 3,000개/32MB · 기록 2,000개. 목록이 잘리거나 변경이 많으면 통째로 제외, 이 명령이 만든 파일·이름 바꾸기 짝만 삭제 대상). 셸에서 관찰한 파일(`FileSnapshot::shell`)은 되돌리기 전에 `.connect-code/undo-backup/` 에 보관. 저장 시 참조 끊긴 `undo-blobs` 정리 |
| `src/permissions.rs` | `src/engine/permissions/` | 권한 정책 — 3모드 · critical 분류 · sensitive path · non-interactive · AUTO 에서도 묻는 동작(삭제 · 작업공간 밖 쓰기 · 난독화). 판정 4종은 `shell_parse` 가 찾은 중첩 스크립트까지 재귀(깊이 4) · 삭제에는 따옴표로 부른 cmdlet(`& 'Remove-Item'`), `robocopy /MIR·/PURGE·/MOV·/MOVE`, `git read-tree -u`·`checkout-index -f` 포함 |
| `src/shell_parse.rs` | (신규) | 따옴표를 이해하는 낱말 분리 · 다른 셸/인터프리터에 문자열로 넘긴 스크립트 추출(`cmd /c` · `powershell -Command` · `bash -c` · `Start-Process` · `[scriptblock]::Create` · `python -c` 등) · 글자 그대로 대입한 `& $변수` 펼치기 |
| `src/trust.rs` | `src/engine/permissions` `TrustStore` | 도구별 승인 신뢰 저장소 · `&` · 점 원본 · 셸 · 인터프리터 · 실행 대행 낱말로 시작하는 명령은 접두사 규칙을 만들지 않는다(정확히 같은 명령만) |
| `src/mcp.rs` | `src/engine/mcp` | MCP — stdio/http + bridge 도구(`mcp_<server>_call`) |
| `src/lsp.rs` | `src/engine/tools/impls/Lsp/` | LSP 도구 7종 — 단조 증가 요청 ID·서버→클라이언트 요청 null 응답·`32MB` 프레이밍 상한·`INIT_TIMEOUT`(5s) 타임아웃, `try_wait()` 죽은 어댑터 즉시 축출, `ensure_open` 변경 시 `didChange` 통지, `ensure_rust_lsp_target` 비-`.rs` 빠른 실패 |
| `src/ast_grep.rs` | `src/engine/tools/impls/AstGrep/` | ast-grep 도구 3종 |
| `src/web_search.rs` | `src/integrations/DuckDuckGoClient.ts` | web_search 도구 |
| `src/tools.rs` | `src/engine/tools/` | 도구 정의 — 기본 10종 + LSP 7종 + ast-grep 3종 + web_search + **delegate_task**(SubagentRunner 배선) + **office 7종**(xlsx/pptx) |
| `src/office.rs` | `src/engine/tools/impls/office/` | 오피스 문서 — xlsx/pptx 읽기·쓰기(zip+xml), 7개 도구. xlsx 해석·편집은 `xlsx.rs`, 편집 저장은 바뀐 부품만 새로 쓰고 임시 파일을 원본에 바꿔 놓음(`rewrite_zip`) |
| `src/exec_trust.rs` · `src/exec_gate.rs` | (신규) | 작업 폴더가 가져온 실행 항목(훅 명령·MCP 서버·실행 파일·언어 서버·플러그인·스킬 MCP·에이전트 서버)의 승인 저장과 절차. MCP 는 `McpManager::workspace_items`/`block`, 하위 에이전트는 `block_unapproved` |
| `src/workspace_exec.rs` · `src/safe_git.rs` | (신규) | 작업 폴더 실행 항목 판정 · 저장소 설정의 명령을 끈 git 호출 |
| `src/xlsx.rs` · `src/pdf_font.rs` · `src/ps_prelude.ps1` | (신규) | xlsx XML 편집 · PDF 에 넣는 글꼴 부분집합 · PowerShell 인코딩 머리말 |
| `src/omc.rs` | `src/engine/runtime` `OmcAgentCatalog`/`OmcHookCatalog`/`OmcSkillRegistry`/`CcgAdvisor` | OMC — 29종 에이전트·11종 훅 카탈로그 + 번들 스킬 + CCG(어드바이저 병렬 + 종합). **배선**: slash.rs `/omc-agents`·`/hooks`·`/ccg`·`/skill` → agent.rs run_workflow 분기 (p8) |
| `src/p6_stores.rs` | `src/engine/memory`/`runtime` `MemoryRecorder`/`NotepadStore`/`NotificationStore`/`WorkflowStore`/`RateLimitWaitStore`/`GeneratedSkillStore` | P6 스토어 — memory.md + 5개 저장소(JSON) |
| `src/p8_context.rs` | `src/engine/contextStore` `ContextIndexer`/`IndexBatchWriter`/`FolderIndexer`/`CompressionLedger`/`BlockRender`/`StoredContentPrivacy`/`RuleExtractor`/`EventSignals` | P8 contextStore — 신호 키·규칙 추출·비밀 판정·압축 블록·인덱스 |
| `src/p9_runtime.rs` | `src/engine/runtime` `SemanticVerifier`/`CoverageLedger`/`CompactionAnchor`/`ContextBudgetPlanner`/`PreSendBudgetGate`/`PhaseBoundaryTelemetry`/`ContinuityCapsule`/`RequestMemorySampler`/`SummaryRequestMetrics`/`RunLease` | C4·C5·C6 런타임 — 검증기·커버리지·앵커·예산·송신 게이트·캡슐·리스 |
| `src/p10_tools.rs` | `src/engine/tools` `ToolCallNormalizer`/`NativeToolProvider` · `hooks/impls` `ContextInjectionHook`/`MemoryContextHook` · `net` `SafeFetch` | C9·C11·C13 — 호출 정규화·프로바이더 해석·컨텍스트 주입·메모리 주입·URL/주소 판정 |
| `src/p11_runtime.rs` | `src/providers` `ProviderRequestCoordinator` · `src/engine/runtime` `ContextWindowRegistry` · `src/config` `settingsRegistry` · `src/skills` `SkillLoader`/`SkillIndex` | C2·C3·C5·C13 — 레인 조정·창 학습·설정 레지스트리·스킬 파싱/검색 |
| `src/p12_auth.rs` | `src/providers` `visionInput` · `src/auth` `TokenStore` · `src/engine/plugins` `PluginLoader` · `src/telemetry` `Span` | C3·C13 — 비전 판정·OAuth 토큰·플러그인 로드·스팬 측정. **배선**: agent.rs run/summary 경계 span → OtlpExporter.export (켜져 있을 때만), OAuth 3단계 실동작, doctor 의 oauth_status/otel_status |
| `src/p13_merge.rs` | `apply_agent_merge` — 병합 계획·안전 게이트 | apply_agent_merge — 브랜치·파일·충돌 감지 + 클린 트리 판정(`execute_git_status_in` `.connect-code/` 런타임 폴더 예외 필터). **배선**: 도구 디스패치 등록 (p4) — 저장소 확인 → ref 검증 → merge → 충돌 시 abort |
| `src/p14_kb.rs` | `src/engine/runtime` `OpenKbCompiler` | OpenKbCompiler — 엔티티 본문 구성·bullet 파싱·진단 결과. **배선**: brain.rs `brain_write` 저장 시 배치 진입점 (p7) |
| `src/p15_mcp_skill.rs` | `src/features` `SkillMcpManager`(+ `skill_mcp_call`은 원본에 없는 2026-12-04 신규 기능) | skill_mcp_* — 스킬 MCP 설정·상태 추적·SSRF 체크 + (신규) `mcp.rs::McpLifecycle` 재사용 실제 JSON-RPC 통신. **배선**: 도구 4종 디스패치 등록 (p5 list/start/stop, 2026-12-04 call), shared_manager |
| `src/p16_admission.rs` | `src/engine/runtime` `RunAdmissionCoordinator`/`PromptQueue`/`PendingInteractions`/`ControlDirectives` | C11·C12 실행 제어 — 승인 게이트·프롬프트 큐·대기소·조종 응답 파싱(`rememberForRun` 과 `remember` 분리 파싱) |
| `src/p17_recovery.rs` | `src/engine/runtime` `KnownWindowBounds`/`RuntimeContinuation`/`RecoveryLedger`/`DriveRecoveryLedger` | C5·C3 복구·창·계속 — 창 조회·무진행 힌트·지문 원장·드라이브 shadow |
| `src/p18_compact.rs` | `src/engine/runtime` `AutoCompact`/`ParallelAgentCoordinator` | C5·C8 압축·병렬 — tool-pair-safe·retain 경계·과대 tool 절단·task store·충돌 감지·의존성 스케줄러·실패 전파 |
| `src/p19_undo.rs` | `src/engine/runtime` `RunUndoManager` + `src/engine/contextStore` `TurnRecall` | C4.4·C4.3 실행 되돌리기·턴 회상 — 중단 판정·plan_restore·충돌·예산 기반 회상. **배선**: undo.rs rewind/redo 가 plan_restore 경유 (p9), agent.rs 새 프롬프트 지점 → turn_recall_block |
| `src/schema.rs` | `src/config` `schema.ts` | C5·D1 설정 스키마·검증기 — 전체 스키마·기본값·camelCase alias·열거/범위 검증 |
| `src/tool_name.rs` | `src/engine/tools` `ToolName.ts` | C9 toolMapping — ALIASES·to_snake_case·normalize_tool_name·normalize_tool_input·restore_schema_key_casing |
| `src/context_store.rs` | `src/engine/contextStore/` | 컨텍스트 저장소 — SQLite(rusqlite bundled) + FTS5, context_search · context_restore · context_status. `context_restore` 는 게이트 보관본을 본문으로 되돌려 `RESTORE_MAX_CHARS`(20,000자) 단위로 나눠 준다 (출력 게이트 제외) |
| `src/control.rs` | `vs2022/.../Engine/ControlFile.cs` | 조종 파일 쓰기 — prompts · responses · inbox |
| `src/webview.rs` | `src/cli/webviewRenderer.ts` + `src/ui/host/RuntimeEventForwarder.ts` | 웹뷰 렌더러 — 에이전트 이벤트 → 웹뷰 메시지 번역 (`summary` 실패 시 `last_error` 를 `"cause"` 로 첨부해 중복 오류 카드 방지) |
| `src/session.rs` | `src/engine/session/` · `runtime/Session.ts` | 세션·공용 데이터 루트 — `%USERPROFILE%/Connect Code`(`DATA_DIR_VAR = CONNECT_CODE_DATA_DIR` · `ensure_shared_home_layout` · 레거시 마이그레이션) · slug · 경로 · **대화 전환**(`active` · 새 대화 · 불러오기 · 목록 · 화면용 글 목록, `session_view.rs` `restoreMessages`/`sessionRestored` `estimatedTokens` 포함) · **실행 중인 턴의 흔적**(`mark_turn_in_flight` → 저장 시 삭제, 죽은 프로세스의 것은 `recover_interrupted_turns` 가 `[중단됨]` 으로 복구) · `log_dir_override`(로그 폴더 환경변수의 단일 진입점) · 흔적에는 저장 전 메시지(도구 호출 · 결과, `save_turn_progress`)와 흘러오는 답(`.partial` 곁 파일)이 있고, 복구는 결과 없는 호출을 '결과 알 수 없음'으로 닫고 시작한 도구를 `[중단됨]` 뒤에 적는다 |
| `src/i18n.rs` | `src/i18n/` | 다국어 — ko · en |
| `src/agents.rs` | `src/engine/runtime` `AgentCatalog` | 에이전트 카탈로그 — 9종 + `delegate_task` 유효성 |
| `src/brain_vec.rs` | `src/engine/runtime` `BrainEmbedder`/`BrainVectorStore`/`BrainGraph` | Second Brain 벡터 — 토큰 빈도 임베딩 + 코사인 + 태그 그래프 |
| `src/compact_quality.rs` | `src/engine/runtime` `SummaryQualityGate`/`ProtectionSet`/`RangeSelector` | 압축 품질 게이트 + 보호 세트 + 범위 선택 |
| `src/context_index.rs` | `src/engine/contextStore` `Chunker`/`FtsQueryBuilder` | 컨텍스트 청크 + FTS5 쿼리 빌더 |
| `src/cowork.rs` | `src/cowork/` | Cowork — 문서·이미지·오피스. PDF: ASCII 문서는 Helvetica, 그 밖은 시스템 글꼴의 필요한 글자를 넣음(Type0/CIDFontType2 + ToUnicode, 폭 기준 줄바꿈, 없는 글자는 `?` 로 바꾸고 알림), `pdf_read` 는 ToUnicode 해석. 이미지 생성은 원본 `OpenAICompatImageProvider` 규칙 (생성 능력 판정 먼저, b64_json 만 후보, URL-only 거부) — 디스패치 arm 배선 |
| `src/doctor.rs` | `src/cli/doctor.ts` | 프로바이더 연결 진단 |
| `src/file_fact.rs` | `src/engine/runtime` `FileFactTracking`/`ResumePlanCheck` | 파일 사실 추적 + 재개 계획 검사 |
| `src/ledger.rs` | `src/engine/runtime` `MessageLedger`/`Doctor`/`Purge` | 메시지 원장 + 정리 |
| `src/memory.rs` | `src/engine/runtime` `ProjectMemoryStore`/`SharedMemoryStore`/`WikiStore` | 메모리 저장소 3종(JSON 파일) |
| `src/plugin.rs` | `src/engine/plugins` `ManifestParser`·`PluginLoader`·`PluginSandbox`·`PluginTools` | 플러그인 매니페스트 파싱·검증 + 로더(경로 목록·충돌 선점) + 샌드박스(stdio 어댑터) + 도구 변환 (p6) |
| `src/reasoning_echo.rs` | `src/engine/runtime` `ReasoningEcho` | 추론 추출 + `<thinking>` 블록 + `reasoning-echo` 이벤트 |
| `src/skill.rs` | `src/engine/tools/impls/skillTools` | 스킬 — `SKILL.md` 스캔 + 이름·설명·본문 검색 |
| `src/slash.rs` | `src/cli` slash 워크플로 | slash 명령 — /plan-execute · /goal · /ultrawork · /omc-agents · /hooks · /ccg · /skill · /undo · /redo · **/compact** · **/rename** · **/storage** · **/addons** · **/plugin** · **/agent-manager** (20종) |
| `src/smart_routing.rs` | `src/providers` `SmartRoutingProvider` | 프롬프트 복잡도→모델 라우팅 |
| `src/text_tool_call.rs` | `src/providers` `sseParser` text fallback | 텍스트 function-call 파싱(`tool_call` 블록 + `name({...})`) |
| `src/trace.rs` | `src/engine/runtime` `ExecutionTrace`/`RecoveryRecipes` | 실행 트레이스 + 복구 레시피 |
| `src/vscode_host.rs` | `vs2022/.../Engine/` (C#) | VS Code C# 호스트 — EngineLocator · ControlFile · WebviewAssets |
| `src/worker_heartbeat.rs` | `src/engine/runtime` `WorkerHeartbeat` | 워커 하트비트 — liveness + stale 감지 |
| `src/webview_state.rs` | `src/webview` `ThinkModeViewState`/`AutoModeWarning`/`ConfigWriteScope` | 웹뷰 상태 — think 상태 + AUTO 경고 + 설정 쓰기 범위 |

## harness/ — WebView2 검증 호스트

| Rust 파일 | 원본 | 내용 |
|---|---|---|
| `src/main.rs` | `vs2022/ConnectCode.Vs2022.Harness/Program.cs` | 6개 시나리오 · 46개 검사 — send · permission · stop · question + `ChildGuard` 타임아웃/Drop 시 `kill_process_tree` 로 하위 `connect-engine` 즉시 정리 |

## desktop/ — 데스크톱 앱

| Rust 파일 | 원본 | 내용 |
|---|---|---|
| `src/main.rs` · `src/overlay.js` · `src/overlay_enhancements.js` | `desktop/` · `src/ui/SidebarChatProvider.ts` | WebView2 창(`__connectAppVersion` · `__connectWorkspaceName` 프리로드 주입 · `ready` · `saveSettings` 백그라운드 탐색기/헤더 오프로딩 · `desktop:pickWorkspaceFolder` 별도 스레드 오프로딩 · `run_session`/`run_attach`/`fetch_models_detailed`/`test_profile_connection` 제한 시간 실행 · `live_turn` 락 해제 후 UI 응답 대기 · `stop_engine` `kill_process_tree`) + `desktop_control_file`(공유 `runtime/<slug>-<key>/control.json` 격리) + 손상 설정 탐지/`.bak` 복구(`detect_corrupt_config`/`desktop:recoverCorruptConfig`) + 설정(`📁 찾아보기`·즉시 적용·미적용 VS Code 호환 키 21종 라벨·`autoLoadGlobalPlugins` 토글·`outputVisibility` `showStatus`/`showToolOutput` 기본 `true`)/가져오기/프로필/스킬(멀티라인 YAML `>`/`|` 파싱)/Second Brain/Diff·MCP·활동 이력·신뢰 규칙·에이전트 관리 모달(`renderGraph` 라이트/다크 대응 · `#ccAmAgentDesc` `<textarea>`) + `⋯` 도구 팝오버(896px 1줄 상단바) + `window.addEventListener("message")` `i18n:update` 전 오버레이(`toolbarRefs.runChip` · `#connectDraftRestoreBanner` 포함) 및 공용 `appendTaskEntry` `titleI18n` 실시간 언어 전환 + `make_desktop_init_with_ctx`(`contextMaxTokens`) · `make_restore_messages`(`estimatedTokens`) 컨텍스트 게이지 복원 + 무서버/모델 0개 초기 `#connectOnboardingBanner` · `Usage check` 기본 숨김 + 대화 이름 바꾸기·다시 생성(`↻ 다시 생성` 확장 라벨 + 여백)·Think·파일 첨부·미연결 `#modelSelect` 플레이스홀더(`syncEmptyModelPlaceholder`)·시작 시 `getModels` 중복 제거(`last_models_fetch_at`)·크래시 미완료 입력 복원(`pending_draft.json` ↔ `restoreInterruptedDraft`) + 인프로세스 엔진 |
| `src/workspace_ops.rs` · `src/mcp_brain.rs` · `src/diff_undo.rs` | 데스크톱 작업공간·MCP·Brain·Undo 보조 | 파일 탐색기 CRUD·`strip_verbatim_prefix`(`\\?\` 제거)·검색·터미널 실행·`run_command_with_timeout`(타임아웃+프로세스 트리 정리 공용)·`git_workspace_status` (`SafeGit` + 5초 제한 `--show-toplevel`/`--show-prefix`/`check-ignore` 및 홈 디렉터리 가드로 비-Git/`.gitignore` 폴더 오탐 차단), MCP 대시보드(`parse_args_text` 공백 경로/따옴표 보존 · 활성 상태 `"configured"` · 비활성 서버 임시 프로브) · Second Brain 노트 브라우저(유니코드/명시 파일명 보존 · `savedRelPath` 반환) · `run_history_view`(공유 `resolve_logs_dir` 및 레거시 폴백 조회) · `diff_undo`(기본 창 너비 1200 · 손상 설정 보존 · `redoCheckpoints` 및 `keepDiffOpen` 제자리 Undo/Redo) |

## installer/ — Windows Desktop 인스톨러

| 파일 | 역할 | 내용 |
|---|---|---|
| `src/main.rs` | 자체 압축 풀기 Setup / Uninstaller | `--pack` 페이로드 조립(`CCINST01` 트레일러 · `Uninstall.exe` 스텁 분리 추출), `--help`/`-h`/`/?` 부모 콘솔 어태치 출력(`exit 0`), Win32 GUI 마법사(`PerMonitorV2` · WebView2 탐지 · 바탕 화면/시작 메뉴 바로 가기 · HKCU 제거 레지스트리), 무인 설치/제거(`--silent` · `--dir`/`--dir=` · `--data-dir`/`--data-dir=` · `--uninstall` + `resolve_uninstall_target_with_exe` 자기 폴더 우선 · `remove_file_with_retry` 8회 재시도, 잠금·거부 실패에는 앱 종료 안내 `file_error`), 공용 `%USERPROFILE%/Connect Code`(`logs/` · `workspaces/` · `.env` · `config.json`) 초기화 및 제거 시 보존 |
| `build.rs` · `assets/installer.manifest` | Windows 리소스·매니페스트 | `rc.exe` 로 아이콘·버전 정보(`VERSIONINFO`)·Common Controls v6·`PerMonitorV2` DPI 매니페스트 내장 |

## webview/ — 공용 채팅 화면

| 파일 | 원본 | 내용 |
|---|---|---|
| `index.html` · `main.js` · `main.css` · `formatter.js` · `messaging.js` | `src/ui/webview/` | 채팅 UI — 입력 · 카드 · 조향 (원본 그대로) |
| `i18n/*.json` | `src/i18n/en.ts` · `ko.ts` | 화면 문구 |

## engine/tests/ — 실행 경로 시험

| 파일 | 내용 |
|---|---|
| `streaming_sse.rs` | 가짜 SSE 서버 — 스트리밍 · 도구 인자 조각 · 조종 · system 위치 검사(`strict_system` → 500)로 2턴 회귀 |
| `strict_template_server.rs` | **system 은 맨 앞 하나만** 받는 가짜 서버 — 다중 턴 · 과거 세션 파일 · 저널 증가량 · 오류 표시와 종료 코드 · 폴더별 기본 세션 |
| `contract_surface.rs` | **계약 표 ↔ 코드 대조** (7) — 플래그/env 는 `.ref/surface.json` 과 순서까지, 메시지 표 화면 자산 `webview/main.js` 대조, 인라인 재구현 4종 폐기 확인 |
| `orphan_exit.rs` | **A-6 엔진 측 절반** — 수신자 없는 stdout 쓰기에서 엔진이 **2초 안에 스스로 끝난다** (exit 1). 래퍼가 엔진 stdout 를 자기-through 간다 (05 §2.2) |
| `boundary.rs` | **엔진 → UI 경계 규칙** (2) — 엔진 의존성에 UI 크레이트 (connect-harness · connect-desktop · wry · tao) 0건, 엔진 코드의 UI 심볼 import 0건. 반대 방향 (UI → 엔진) 은 정상으로 확인 |
| `wiring_closure.rs` | **A-3 · A-4 · C-5 배선 마감 시험** (2) — `--memory-log-disabled` 소비 · `--output-format json` 의 `summary` 이벤트 출력 · `sessions/latest-<key>.json` 원본 세션 미러 round-trip |
| `qa4_cli.rs` | **실행 QA 4차 CLI 시험** (3) — 실제 바이너리를 샌드박스(데이터 · 로그 · 홈 임시 폴더)로 띄운다: 조종 파일 없는 `--interactive-control` · 폴더인 `--session` 은 모델 호출 전 exit 2, 답하지 않는 서버에 `models` 는 약 20초에 "timed out" 으로 exit 1 |

## 프로토콜 흐름

```
[웹뷰] ──postMessage(IPC)──> [호스트] ──조종 파일(.inbox)──> [엔진]
  ^                                                                        |
  |                                                                        |
  └──────────── stdout JSON Lines (웹뷰 렌더러) <──────────────────────────┘
```

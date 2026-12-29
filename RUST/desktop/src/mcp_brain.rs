//! MCP 서버 관리 대시보드(C-1) · Second Brain 노트 브라우저(C-3) ·
//! 실행 이력 분석(C-5) · 작업표시줄 OS 알림(D-3).

use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

/// `CONNECT_CODE_DATA_DIR`/`CONNECT_CODE_LOG_DIR`(둘 다 프로세스 전역 상태)를 건드리는 테스트가
/// `cargo test`의 병렬 스레드끼리 서로 덮어쓰지 않게 공유하는 락 — `main.rs`의 테스트도 같은 락을
/// 쓴다(2026-12-04, D-RT-03 회귀 테스트가 `ExecTrust::load()`(이 env var 로 데이터 루트를 찾는다)를
/// 건드리며 신설, 기존에 `main.rs::tests` 안에만 있던 `static` 을 여기로 옮겨 공유했다).
#[cfg(test)]
pub(crate) static TEST_DATA_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_cfg(config_file: &str) -> Value {
    let mut cfg = std::fs::read_to_string(config_file)
        .ok()
        .and_then(|r| serde_json::from_str::<Value>(r.trim_start_matches('\u{feff}')).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}));
    connect_engine::config::normalize_settings_value(&mut cfg);
    cfg
}

// ── C-1: MCP 서버 대시보드 ───────────────────────────────────────────────────

/// 옛 자리의 서버까지 한 목록에 모은 설정 — 보기 · 저장 · 켜고 끄기 · 지우기 · 연결 시험이 같은 것을 본다.
fn read_mcp_cfg(config_file: &str) -> Value {
    let mut cfg = read_cfg(config_file);
    connect_engine::config::gather_legacy_mcp_servers(&mut cfg);
    cfg
}

/// 목록의 항목이 가리키는 서버 이름 — 없으면 빈 글자.
fn server_name(server: &Value) -> &str {
    server["name"].as_str().or_else(|| server["id"].as_str()).unwrap_or("").trim()
}

/// 엔진이 읽는 모습 — 옛 표기(`type` · `disabled` · `timeout`)까지 푼 값.
fn parsed_server(server: &Value) -> Option<connect_engine::mcp::McpServerConfig> {
    connect_engine::mcp::McpServerConfig::from_flexible_value(server, None, None)
}

pub fn mcp_view(config_file: &str) -> Value {
    mcp_view_with_workspace(config_file, None)
}

pub fn mcp_view_with_workspace(config_file: &str, workspace: Option<&str>) -> Value {
    let cfg = read_mcp_cfg(config_file);
    let enabled = cfg["integrations"]["mcp"]["enabled"].as_bool().unwrap_or(true);
    let default_timeout = cfg["integrations"]["mcp"]["defaultRequestTimeoutMs"]
        .as_u64()
        .unwrap_or(30_000);
    let mgr = match workspace {
        Some(ws) if !ws.trim().is_empty() => {
            connect_engine::mcp::McpManager::from_settings_and_workspace(&cfg, Path::new(ws))
        }
        _ => connect_engine::mcp::McpManager::from_settings(&cfg),
    };
    let raw_servers = cfg["integrations"]["mcp"]["servers"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut servers: Vec<Value> = raw_servers
        .iter()
        .filter(|s| !server_name(s).is_empty())
        .map(|s| {
            let name = server_name(s).to_string();
            seen_names.insert(name.to_lowercase());
            let parsed = parsed_server(s);
            let transport = parsed.as_ref().map(|p| p.transport.as_str()).or_else(|| s["transport"].as_str()).unwrap_or("stdio");
            let srv_enabled = parsed.as_ref().map(|p| p.enabled).or_else(|| s["enabled"].as_bool()).unwrap_or(true);
            let raw_state = mgr.state(&name).as_str();
            let state = if !srv_enabled {
                "disabled".to_string()
            } else if raw_state == "disabled" {
                "configured".to_string()
            } else {
                raw_state.to_string()
            };
            let err = mgr
                .lifecycles
                .get(&name)
                .and_then(|l| l.error.clone());
            let mut item = s.clone();
            if let Some(obj) = item.as_object_mut() {
                // SEC-H12: WebView 로 나가는 MCP 설정에서 env / headers 평문 시크릿을 마스킹한다.
                for kv_key in ["env", "headers"] {
                    // 화면에는 두 저장 모양을 모두 객체로 보낸다.
                    if let Some(mut map) = obj.get(kv_key).and_then(kv_map) {
                        for (_, val) in map.iter_mut() {
                            if !val.as_str().unwrap_or("").is_empty() {
                                *val = json!(MASKED);
                            }
                        }
                        obj.insert(kv_key.into(), Value::Object(map));
                    }
                }
                // 파일의 값 그대로 온 항목이라 비밀 이름의 칸이 있을 수 있다.
                for (key, val) in obj.iter_mut() {
                    if crate::is_secret_key(key) {
                        *val = json!(MASKED);
                    }
                }
                if let Some(timeout) = parsed.as_ref().and_then(|p| p.request_timeout_ms) {
                    obj.insert("requestTimeoutMs".into(), json!(timeout));
                }
                obj.insert("name".into(), json!(name));
                obj.insert("transport".into(), json!(transport));
                obj.insert("enabled".into(), json!(srv_enabled));
                obj.insert("state".into(), json!(state));
                obj.insert("source".into(), json!("connect-code"));
                if let Some(e) = err {
                    obj.insert("error".into(), json!(e));
                }
            }
            item
        })
        .collect();

    if let Some(ws) = workspace.filter(|w| !w.trim().is_empty()) {
        for entry in connect_engine::claude_compat::discover_claude_mcp_servers_scoped(
            Path::new(ws),
            None,
            connect_engine::claude_compat::Scope::of(&cfg),
        ) {
            if !seen_names.insert(entry.config.name.to_lowercase()) {
                continue;
            }
            let state = mgr.state(&entry.config.name).as_str().to_string();
            let err = mgr
                .lifecycles
                .get(&entry.config.name)
                .and_then(|l| l.error.clone());
            let mut item = json!({
                "id": entry.config.name,
                "name": entry.config.name,
                "label": entry.config.label,
                "transport": entry.config.transport,
                "command": entry.config.command,
                "args": entry.config.args,
                "url": entry.config.url,
                "enabled": entry.config.enabled,
                "state": state,
                "source": format!("claude-compat:{}", entry.source),
                "sourcePath": entry.source_path,
                "readOnly": true,
            });
            if let Some(e) = err {
                item["error"] = json!(e);
            }
            servers.push(item);
        }
    }

    json!({
        "enabled": enabled,
        "defaultRequestTimeoutMs": default_timeout,
        "servers": servers,
    })
}

/// BUG-004: 따옴표(`"..."` · `'...'`) 및 공백 포함 단일 파일 경로를 보존하며 인자 문자열을 토큰화한다.
pub fn parse_args_text(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let has_quotes = trimmed.contains('"') || trimmed.contains('\'');
    if !has_quotes {
        let lower = trimmed.to_lowercase();
        let looks_like_single_path = Path::new(trimmed).exists()
            || ((trimmed.starts_with('/')
                || trimmed.starts_with(r"\\")
                || (trimmed.len() >= 3
                    && trimmed.as_bytes()[0].is_ascii_alphabetic()
                    && trimmed.as_bytes()[1] == b':'))
                && !trimmed.contains(" -")
                && [".js", ".mjs", ".cjs", ".py", ".ts", ".exe", ".ps1", ".cmd", ".bat", ".sh"]
                    .iter()
                    .any(|ext| lower.ends_with(ext)));
        if looks_like_single_path {
            return vec![trimmed.to_string()];
        }
        return trimmed.split_whitespace().map(String::from).collect();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for ch in trimmed.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            in_token = true;
        } else if ch.is_whitespace() {
            if in_token {
                out.push(std::mem::take(&mut cur));
                in_token = false;
            }
        } else {
            cur.push(ch);
            in_token = true;
        }
    }
    if in_token {
        out.push(cur);
    }
    out
}

/// 화면에는 `env` · `headers` 의 값 대신 이 글자만 나간다 (SEC-H12).
const MASKED: &str = "********";

/// `env` · `headers` 를 객체 하나로 — 설정 파일에는 `{"K":"V"}` 와 `[["K","V"]]` 두 모양이 있다.
pub(crate) fn kv_map(value: &Value) -> Option<serde_json::Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map.clone()),
        Value::Array(pairs) => Some(
            pairs
                .iter()
                .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1).cloned().unwrap_or(Value::Null))))
                .collect(),
        ),
        _ => None,
    }
}

/// 화면이 가린 글자를 그대로 돌려보낸 칸은 저장돼 있던 값을 지킨다. 지킬 값이 없으면 칸을 버린다.
fn restore_masked(sent: &Value, stored: &Value) -> Value {
    let Some(sent_map) = sent.as_object() else {
        return sent.clone();
    };
    let stored = kv_map(stored).unwrap_or_default();
    let mut out = serde_json::Map::new();
    for (key, value) in sent_map {
        if value.as_str() != Some(MASKED) {
            out.insert(key.clone(), value.clone());
        } else if let Some(kept) = stored.get(key) {
            out.insert(key.clone(), kept.clone());
        }
    }
    Value::Object(out)
}

pub fn mcp_save_server(config_file: &str, m: &Value) -> Result<Value, String> {
    let name = m["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        return Err(tr!("MCP 서버 이름을 입력하세요.", "Enter an MCP server name."));
    }
    let transport = m["transport"].as_str().unwrap_or("stdio").trim();
    if !matches!(transport, "stdio" | "http") {
        return Err(tr!("지원하지 않는 전송 방식입니다: {transport}", "Unsupported transport: {transport}"));
    }
    let command = m["command"].as_str().unwrap_or("").trim();
    let url = m["url"].as_str().unwrap_or("").trim();
    if transport == "stdio" && command.is_empty() {
        return Err(tr!("stdio 방식은 실행 명령(command)을 입력해야 합니다.", "The stdio transport needs a command."));
    }
    if transport == "http" && !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(tr!("http 방식은 http:// 또는 https:// 로 시작하는 URL 을 입력해야 합니다.", "The http transport needs a URL starting with http:// or https://."));
    }
    let args: Vec<String> = if let Some(a) = m["args"].as_array() {
        a.iter().filter_map(|v| v.as_str().map(String::from)).collect()
    } else if let Some(s) = m["argsText"].as_str() {
        parse_args_text(s)
    } else {
        Vec::new()
    };
    let requested_enabled = m["enabled"].as_bool();
    let timeout_ms = m["requestTimeoutMs"].as_u64();

    // DL-09(코드감사 2026-12-01): 읽기~쓰기 전체를 잠근다.
    let _guard = crate::config_file::lock();
    // D-2(QA 3차): 손상된 config.json 을 빈 설정으로 덮어쓰지 않는다.
    crate::ensure_config_writable(config_file)?;
    let mut cfg = read_mcp_cfg(config_file);
    if !cfg["integrations"].is_object() {
        cfg["integrations"] = json!({});
    }
    if !cfg["integrations"]["mcp"].is_object() {
        cfg["integrations"]["mcp"] = json!({ "enabled": true, "servers": [] });
    }
    let mut servers = cfg["integrations"]["mcp"]["servers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let orig = m["originalName"].as_str().unwrap_or("").trim();
    let overwrite = m["overwrite"].as_bool() == Some(true);
    let duplicate_exists = servers.iter().any(|s| {
        let existing = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("").trim();
        !existing.is_empty()
            && existing.eq_ignore_ascii_case(name)
            && (orig.is_empty() || !existing.eq_ignore_ascii_case(orig))
    });
    if duplicate_exists && !overwrite {
        return Err(tr!("이미 같은 이름의 MCP 서버가 존재합니다: '{name}'. 다른 이름을 입력하거나 기존 서버를 수정하세요.", "An MCP server named '{name}' already exists. Use another name or edit the existing server."
        ));
    }
    // DL-01(코드감사 2026-12-01): 기존에는 여기서 7개 필드만으로 완전히 새 객체를 만들어 밀어
    // 넣었기 때문에, 폼이 다루지 않는 `env`/`headers`/`cwd`/`label` 등은 매 저장마다 무경고로
    // 사라졌다 — 수정 전 기존 항목을 먼저 찾아 그 객체를 베이스로 쓰고, 이 함수가 아는 필드만
    // 덮어쓴다. `m` 이 `env`/`headers`/`cwd`/`label` 을 실제로 보내는 경로(향후 대시보드 확장)는
    // 여전히 그 값으로 덮어써 수정할 수 있다.
    let existing = servers
        .iter()
        .find(|s| {
            let n = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("").trim();
            let matches_orig = !orig.is_empty() && n.eq_ignore_ascii_case(orig);
            let matches_self = orig.is_empty() && n.eq_ignore_ascii_case(name);
            matches_orig || matches_self
        })
        .cloned();
    servers.retain(|s| {
        let n = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("").trim();
        let remove_orig = !orig.is_empty() && n.eq_ignore_ascii_case(orig);
        let remove_dup = overwrite && n.eq_ignore_ascii_case(name);
        !(remove_orig || remove_dup)
    });
    let before = existing.clone().unwrap_or_else(|| json!({}));
    // 보내지 않은 켜짐 상태는 저장돼 있던 대로 둔다 — 꺼 둔 서버를 고쳤다고 켜지 않는다.
    let enabled = requested_enabled
        .or_else(|| parsed_server(&before).map(|p| p.enabled))
        .or_else(|| before["enabled"].as_bool())
        .unwrap_or(true);
    let mut entry = existing.unwrap_or_else(|| json!({}));
    if !entry.is_object() {
        entry = json!({});
    }
    entry["id"] = json!(name);
    entry["name"] = json!(name);
    entry["transport"] = json!(transport);
    entry["command"] = json!(command);
    entry["args"] = json!(args);
    entry["url"] = json!(url);
    entry["enabled"] = json!(enabled);
    if let Some(t) = timeout_ms {
        entry["requestTimeoutMs"] = json!(t);
    } else if m.get("requestTimeoutMs").is_some_and(Value::is_null) {
        // 화면에서 칸을 비웠다 — 기본값으로 돌아간다.
        if let Some(obj) = entry.as_object_mut() {
            for alias in ["requestTimeoutMs", "timeoutMs", "timeout"] {
                obj.remove(alias);
            }
        }
    }
    match m["keepRunning"].as_bool() {
        Some(true) => entry["keepRunning"] = json!(true),
        Some(false) => drop(entry.as_object_mut().and_then(|obj| obj.remove("keepRunning"))),
        None => {}
    }
    for extra in ["env", "headers", "cwd", "label"] {
        if let Some(v) = m.get(extra) {
            if !v.is_null() {
                entry[extra] = restore_masked(v, &before[extra]);
            }
        }
    }
    servers.push(entry);
    cfg["integrations"]["mcp"]["servers"] = Value::Array(servers);
    for changed in [orig, name].into_iter().filter(|changed| !changed.is_empty()) {
        connect_engine::config::forget_legacy_mcp_server(&mut cfg, changed);
    }
    crate::config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    drop(_guard);
    Ok(mcp_view(config_file))
}

pub fn mcp_toggle_server(config_file: &str, name: &str, enabled: bool) -> Result<Value, String> {
    let _guard = crate::config_file::lock();
    crate::ensure_config_writable(config_file)?;
    let mut cfg = read_mcp_cfg(config_file);
    if let Some(servers) = cfg["integrations"]["mcp"]["servers"].as_array_mut() {
        for s in servers.iter_mut() {
            if server_name(s).eq_ignore_ascii_case(name.trim()) {
                s["enabled"] = json!(enabled);
            }
        }
    }
    connect_engine::config::forget_legacy_mcp_server(&mut cfg, name);
    crate::config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    drop(_guard);
    Ok(mcp_view(config_file))
}

pub fn mcp_set_global_enabled(config_file: &str, enabled: bool) -> Result<Value, String> {
    let _guard = crate::config_file::lock();
    crate::ensure_config_writable(config_file)?;
    let mut cfg = read_cfg(config_file);
    if !cfg["integrations"].is_object() {
        cfg["integrations"] = json!({});
    }
    if !cfg["integrations"]["mcp"].is_object() {
        cfg["integrations"]["mcp"] = json!({});
    }
    cfg["integrations"]["mcp"]["enabled"] = json!(enabled);
    crate::config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    drop(_guard);
    Ok(mcp_view(config_file))
}

pub fn mcp_delete_server(config_file: &str, name: &str) -> Result<Value, String> {
    let _guard = crate::config_file::lock();
    crate::ensure_config_writable(config_file)?;
    let mut cfg = read_mcp_cfg(config_file);
    if let Some(servers) = cfg["integrations"]["mcp"]["servers"].as_array_mut() {
        servers.retain(|s| !server_name(s).eq_ignore_ascii_case(name.trim()));
    }
    connect_engine::config::forget_legacy_mcp_server(&mut cfg, name);
    crate::config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    drop(_guard);
    Ok(mcp_view(config_file))
}

/// 지정한 MCP 서버에 실제로 연결(`McpManager::connect`)하여 도구 목록을 조회한 뒤 종료한다.
/// Claude Code 호환 계층(`.mcp.json`, `~/.claude.json`, 플러그인/등록 애드온)의 MCP 서버도 함께 지원한다.
pub fn mcp_test_server(config_file: &str, workspace: &str, name: &str) -> Value {
    let mut cfg = read_mcp_cfg(config_file);
    // R-04: 이 설정 파일의 승인 정책(`tools.requireExecApproval`)을 따른다 — `Settings::load` 를 거치지 않는 경로다.
    connect_engine::exec_trust::sync_require_exec_approval(&cfg);
    // 비활성(enabled: false) 상태의 서버도 연결 테스트 시에는 임시로 활성 복사본에서 프로브할 수 있게 허용한다.
    if let Some(servers) = cfg["integrations"]["mcp"]["servers"].as_array_mut() {
        for s in servers.iter_mut() {
            if s["name"].as_str().or_else(|| s["id"].as_str()) == Some(name) {
                s["enabled"] = json!(true);
            }
        }
    }
    // 시험용 복사본이다 — 전역 MCP 가 꺼져 있어도 누른 서버는 연결해 본다(파일에서 읽는 `.mcp.json` 서버 포함).
    if !cfg["integrations"].is_object() {
        cfg["integrations"] = json!({});
    }
    if !cfg["integrations"]["mcp"].is_object() {
        cfg["integrations"]["mcp"] = json!({});
    }
    cfg["integrations"]["mcp"]["enabled"] = json!(true);
    let mut mgr = connect_engine::mcp::McpManager::from_settings_and_workspace(&cfg, Path::new(workspace));
    // 8차 QA(D-RT-03, 2026-12-04, 보안): 이 함수는 `mgr.connect()`로 서버의 `command`를 그 자리에서
    // 실행한다. CLI/엔진의 실제 대화 루프(`agent.rs:959-968`)는 작업 폴더가 정의한 서버(`.mcp.json`
    // 등 — `workspace_items()`)를 띄우기 전에 반드시 `exec_gate`/`ExecTrust` 승인을 받는데, 이 "연결
    // 테스트" 경로는 그 확인을 전혀 하지 않아 승인하지 않은(심지어 저장소에 몰래 들어온) MCP 서버의
    // 명령을 버튼 한 번으로 실행할 수 있었다. 같은 집합(`workspace_items()`)에 같은 신뢰 저장소
    // 검사를 적용해 CLI와 정책을 맞춘다 — 데스크톱 설정 화면으로 직접 추가한 서버(워크스페이스 밖
    // 파일이 원본)는 `workspace_items()`에 안 잡히므로 그대로 승인 없이 테스트된다(기존 동작 유지).
    if !workspace.trim().is_empty() {
        let trust = connect_engine::exec_trust::ExecTrust::load();
        if let Some(item) = mgr.workspace_items().into_iter().find(|(n, _)| n == name).map(|(_, i)| i) {
            if !trust.is_trusted(Path::new(workspace), &item) {
                return json!({
                    "ok": false,
                    "name": name,
                    "elapsedMs": 0,
                    "error": connect_engine::exec_gate::refusal(&item),
                    "toolCount": 0,
                    "tools": [],
                });
            }
        }
    }
    let started = std::time::Instant::now();
    let res = mgr.connect(name, Path::new(workspace));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let out = match res {
        Ok(()) => {
            let tools: Vec<Value> = mgr
                .lifecycles
                .get(name)
                .map(|lc| {
                    lc.tools
                        .iter()
                        .map(|t| {
                            json!({
                                "name": t["name"].as_str().unwrap_or(""),
                                "description": t["description"].as_str().unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "ok": true,
                "name": name,
                "elapsedMs": elapsed_ms,
                "toolCount": tools.len(),
                "tools": tools,
            })
        }
        Err(e) => json!({
            "ok": false,
            "name": name,
            "elapsedMs": elapsed_ms,
            // `Transport("…")` 같은 디버그 모양이 아니라 사람이 읽는 문구(서버 stderr 꼬리 포함)를 보인다.
            "error": e.msg(),
            "toolCount": 0,
            "tools": [],
        }),
    };
    mgr.close_all();
    out
}

// ── C-3: Second Brain 노트 브라우저 ──────────────────────────────────────────
//
// RD5-6(실행 QA 5차 2026-12-03): "Second Brain" 이라는 같은 이름 아래 저장소가 **둘**이다.
//   1. Markdown 볼트 — 이 화면이 만들고 읽는 `.md` 파일. 위치는 `resolve_vault_root`
//      (`secondBrain.path`, 비었으면 `<사용자 폴더>/workspaces/<작업폴더>/brain`).
//   2. 개념 노트 저장소 — `<작업폴더>/.connect-code/brain/vault.json`
//      (`connect_engine::brain::BrainVault`).
// 예전에는 엔진의 `brain_query` · `brain_read` 와 `SecondBrainHooks::query_and_inject` 가 2 만
// 읽어 이 화면에서 만든 `.md` 노트가 엔진 검색에 나오지 않았다. 이제 엔진이
// `BrainVault::load_with_markdown` 으로 1 도 함께 훑는다(읽기 전용, 같은 볼트 위치 규칙).
// 이 화면은 `BrainVault::load`(2 만)를 그대로 써서 두 갈래를 따로 보여 준다 — `.md` 노트가
// 목록에 두 번 나오지 않는다.

/// 49차 BUG-055: `secondBrain.path` 를 정한 뒤에도 기본 폴더에 남아 있는 노트 — 목록 경로 앞의 접두사.
const DEFAULT_NOTE_PREFIX: &str = "default:";

fn default_vault_root(workspace: &str) -> PathBuf {
    connect_engine::storage::root(Path::new(workspace)).join("brain")
}

/// 목록의 경로가 가리키는 볼트와 그 안의 상대 경로.
fn note_location<'a>(config_file: &str, workspace: &str, rel_path: &'a str) -> (PathBuf, &'a str, &'static str) {
    match rel_path.strip_prefix(DEFAULT_NOTE_PREFIX) {
        Some(rest) => (default_vault_root(workspace), rest, DEFAULT_NOTE_PREFIX),
        None => (resolve_vault_root(config_file, workspace), rel_path, ""),
    }
}

/// 목록의 경로 → 엔진이 쓰는 페이지 id.
fn page_id(rel_path: &str) -> String {
    match rel_path.strip_prefix(DEFAULT_NOTE_PREFIX) {
        Some(rest) => format!("md-default:{rest}"),
        None => format!("md:{rel_path}"),
    }
}

fn resolve_vault_root(config_file: &str, workspace: &str) -> PathBuf {
    let cfg = read_cfg(config_file);
    let configured = cfg
        .get("secondBrain")
        .and_then(|s| s.get("path"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !configured.is_empty() {
        PathBuf::from(configured)
    } else {
        default_vault_root(workspace)
    }
}

pub fn brain_notes_view(config_file: &str, workspace: &str, query: &str) -> Value {
    brain_notes_view_within(config_file, workspace, query, BRAIN_SCAN_BUDGET)
}

/// DT-04: 볼트를 훑는 시간 한도 — 큰 볼트 · 느린 드라이브에서 화면이 한없이 기다리지 않게. 넘으면 그때까지 찾은 것만 보인다.
const BRAIN_SCAN_BUDGET: Duration = Duration::from_secs(5);

fn brain_notes_view_within(config_file: &str, workspace: &str, query: &str, budget: Duration) -> Value {
    let cfg = read_cfg(config_file);
    let configured_path = cfg
        .get("secondBrain")
        .and_then(|s| s.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let retrieval_mode = cfg
        .get("secondBrain")
        .and_then(|s| s.get("retrievalMode"))
        .and_then(|v| v.as_str())
        .unwrap_or("hybrid")
        .to_string();
    let root = resolve_vault_root(config_file, workspace);
    let q = query.trim().to_lowercase();

    // 1) 볼트 디렉터리의 Markdown(.md) 노트 스캔
    //
    // RD5-5(실행 QA 5차 2026-12-03): 예전에는 깊이 4 · 200개에서 말없이 잘라 5단계 이상
    // 폴더의 노트가 목록에도 검색에도 나오지 않았다(Obsidian 볼트는 흔히 더 깊다). 상한을
    // 넉넉히 올리고, 그래도 상한에 걸리면 `truncated` 로 화면에 알린다.
    let mut scan = MdScan { deadline: Instant::now().checked_add(budget), ..MdScan::default() };
    // 예전 노트를 페이지와 맞춰 보는 일도 같은 시간 한도 안에서 한다(느린 볼트에서 목록이 붙잡히지 않게).
    let (matched, matching) = std::sync::mpsc::channel();
    {
        let (workspace, root) = (PathBuf::from(workspace), root.clone());
        std::thread::spawn(move || {
            let _ = matched.send(connect_engine::brain::BrainVault::load_concepts(&workspace, &root));
        });
    }
    if root.is_dir() {
        scan_md(&root, &root, 0, &q, &mut scan);
    }
    let mut notes = std::mem::take(&mut scan.notes);

    // 경로를 따로 정했으면 기본 폴더에 남은 노트도 보인다(그 자리에서 읽고 고친다).
    let fallback = default_vault_root(workspace);
    let (real_root, real_fallback) = (connect_engine::brain::real_path(&root), connect_engine::brain::real_path(&fallback));
    if real_fallback != real_root && fallback.is_dir() {
        scan_md(&fallback, &fallback, 0, &q, &mut scan);
        for mut note in std::mem::take(&mut scan.notes) {
            let rel = note["relPath"].as_str().unwrap_or_default().to_string();
            if real_fallback.join(&rel).starts_with(&real_root) {
                continue;
            }
            let prefixed = format!("{DEFAULT_NOTE_PREFIX}{rel}");
            note["id"] = json!(prefixed);
            note["relPath"] = json!(prefixed);
            notes.push(note);
        }
    }

    // 2) 작업공간 BrainVault(vault.json) 개념 노트도 함께 포함 — 같은 노트의 `.md` 페이지가 위에 있으면 뺀다(49차 BUG-054)
    let left = scan.deadline.map_or(Duration::MAX, |deadline| deadline.saturating_duration_since(Instant::now()));
    let vault = matching.recv_timeout(left).unwrap_or_else(|_| {
        // 다 맞춰 보지 못하면 항목을 그대로 보인다.
        scan.time_limited = true;
        connect_engine::brain::BrainVault::load(Path::new(workspace))
    });
    // 고친 항목보다 낡은 페이지는 목록에서 뺀다.
    notes.retain(|note| !vault.stale_pages().contains(&page_id(note["relPath"].as_str().unwrap_or_default())));
    // 항목을 대신하는 페이지는 항목의 제목 · 태그로 보이고 그것으로도 찾는다.
    for (id, (title, tags)) in vault.adopted_pages() {
        let rel = match id.strip_prefix("md-default:") {
            Some(rest) => format!("{DEFAULT_NOTE_PREFIX}{rest}"),
            None => id.trim_start_matches("md:").to_string(),
        };
        if let Some(note) = notes.iter_mut().find(|note| note["relPath"] == rel.as_str()) {
            note["title"] = json!(title);
            note["tags"] = json!(tags);
        } else if !q.is_empty() && std::iter::once(title).chain(tags).any(|text| text.to_lowercase().contains(&q)) {
            let (folder, inside, _) = note_location(config_file, workspace, &rel);
            let content = read_text_capped(&folder.join(inside), NOTE_SCAN_BYTES).unwrap_or_default();
            notes.push(json!({ "kind": "markdown", "id": rel, "relPath": rel, "title": title, "tags": tags, "excerpt": excerpt_of(&content), "size": content.len() }));
        }
    }
    if q.is_empty() {
        for n in vault.recent(50) {
            notes.push(json!({
                "kind": "vault",
                "id": n.id,
                "relPath": format!("vault:{}", n.id),
                "title": n.title,
                "tags": n.tags,
                "excerpt": n.body.chars().take(140).collect::<String>(),
                "body": n.body,
            }));
        }
    } else {
        for (score, n) in vault.query(&q, 30) {
            notes.push(json!({
                "kind": "vault",
                "id": n.id,
                "relPath": format!("vault:{}", n.id),
                "title": n.title,
                "tags": n.tags,
                "score": score,
                "excerpt": n.body.chars().take(140).collect::<String>(),
                "body": n.body,
            }));
        }
    }

    json!({
        "path": configured_path,
        "resolvedRoot": root.to_string_lossy(),
        "retrievalMode": retrieval_mode,
        "notes": notes,
        // RD5-5: 상한에 걸려 빠진 노트가 있으면 화면이 "더 있다"고 알린다.
        "truncated": scan.depth_limited || scan.count_limited || scan.time_limited,
        "depthLimited": scan.depth_limited,
        "countLimited": scan.count_limited,
        "timeLimited": scan.time_limited,
        "maxDepth": BRAIN_SCAN_MAX_DEPTH,
        "maxNotes": BRAIN_SCAN_MAX_NOTES,
    })
}

/// RD5-5: Markdown 볼트 스캔 상한 — 폴더 깊이(볼트 루트 = 0)와 목록 노트 수.
const BRAIN_SCAN_MAX_DEPTH: usize = 16;
const BRAIN_SCAN_MAX_NOTES: usize = 500;

#[derive(Default)]
struct MdScan {
    notes: Vec<Value>,
    /// 깊이 상한 때문에 들어가지 않은 하위 폴더가 있다.
    depth_limited: bool,
    /// 노트 수 상한 때문에 더 담지 못한 일치 노트가 있다.
    count_limited: bool,
    /// 이 시각을 넘기면 훑기를 그만둔다.
    deadline: Option<Instant>,
    /// 시간 한도 때문에 다 훑지 못했다.
    time_limited: bool,
}

impl MdScan {
    fn out_of_time(&mut self) -> bool {
        self.time_limited |= self.deadline.is_some_and(|d| Instant::now() >= d);
        self.time_limited
    }
}

/// 목록에 보이는 발췌 — 제목 줄과 빈 줄을 뺀 첫 두 줄.
fn excerpt_of(content: &str) -> String {
    content
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(140)
        .collect()
}

fn scan_md(root: &Path, dir: &Path, depth: usize, q: &str, scan: &mut MdScan) {
    if depth > BRAIN_SCAN_MAX_DEPTH {
        scan.depth_limited = true;
        return;
    }
    if scan.count_limited {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for entry in entries {
        if scan.count_limited || scan.out_of_time() {
            return;
        }
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            scan_md(root, &p, depth + 1, q, scan);
        } else if ft.is_file() && name.to_lowercase().ends_with(".md") {
            let content = read_text_capped(&p, NOTE_SCAN_BYTES).unwrap_or_default();
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            let title = content
                .lines()
                .find_map(|l| l.trim().strip_prefix("# ").map(str::trim))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| name.trim_end_matches(".md"))
                .to_string();
            if !q.is_empty()
                && !title.to_lowercase().contains(q)
                && !rel.to_lowercase().contains(q)
                && !content.to_lowercase().contains(q)
            {
                continue;
            }
            if scan.notes.len() >= BRAIN_SCAN_MAX_NOTES {
                scan.count_limited = true;
                return;
            }
            let excerpt = excerpt_of(&content);
            scan.notes.push(json!({
                "kind": "markdown",
                "id": rel,
                "relPath": rel,
                "title": title,
                "excerpt": excerpt,
                "size": content.len(),
            }));
        }
    }
}

pub fn brain_read_note(config_file: &str, workspace: &str, rel_path: &str) -> Result<Value, String> {
    if let Some(vid) = rel_path.strip_prefix("vault:") {
        let vault = connect_engine::brain::BrainVault::load(Path::new(workspace));
        let Some(note) = vault.get(vid) else {
            return Err(tr!("노트를 찾을 수 없습니다: {vid}", "Note not found: {vid}"));
        };
        return Ok(json!({
            "ok": true,
            "kind": "vault",
            "relPath": rel_path,
            "title": note.title,
            "tags": note.tags,
            "content": note.body,
        }));
    }
    let (root, inner, _) = note_location(config_file, workspace, rel_path);
    let canon_root = std::fs::canonicalize(&root)
        .map_err(|_| tr!("볼트 폴더를 찾을 수 없습니다: {}", "Vault folder not found: {}", root.display()))?;
    let target = canon_root.join(inner.trim_start_matches(['/', '\\']));
    let canon = std::fs::canonicalize(&target)
        .map_err(|_| tr!("노트 파일을 찾을 수 없습니다: {rel_path}", "Note file not found: {rel_path}"))?;
    if !canon.starts_with(&canon_root) {
        return Err(tr!("볼트 폴더 밖의 파일은 읽을 수 없습니다.", "Files outside the vault folder cannot be read."));
    }
    // SEC-H12: Second Brain 노트는 마크다운/텍스트 파일만 읽기 허용.
    let ext_ok = canon
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"))
        .unwrap_or(false);
    if !ext_ok {
        return Err(tr!("마크다운/텍스트 노트 파일(.md/.txt)만 읽을 수 있습니다.", "Only markdown/text note files (.md/.txt) can be read."));
    }
    // R-06: 크기 상한 — 거대한 파일이 한 번에 메모리와 화면 메시지로 올라가지 않게 한다.
    let size = std::fs::metadata(&canon).map(|m| m.len()).unwrap_or(0);
    if size > NOTE_READ_BYTES {
        return Err(tr!(
            "노트가 너무 큽니다: {} MiB (상한 {} MiB)",
            "The note is too large: {} MiB (limit {} MiB)",
            size / (1024 * 1024),
            NOTE_READ_BYTES / (1024 * 1024)
        ));
    }
    let content = std::fs::read_to_string(&canon).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData => tr!(
            "UTF-8 로 저장한 글이 아니어서 읽지 못했습니다(UTF-16 이나 한글 ANSI 파일일 수 있습니다). 메모장 같은 편집기에서 UTF-8 로 다시 저장한 뒤 여세요.",
            "This note is not saved as UTF-8 (it may be UTF-16 or an ANSI file), so it could not be read. Save it again as UTF-8 in an editor such as Notepad, then open it."
        ),
        _ => e.to_string(),
    })?;
    // BOM 은 글이 아니다 — 저장할 때 파일의 것을 다시 붙인다(`keep_format`).
    let content = content.trim_start_matches('\u{feff}');
    Ok(json!({
        "ok": true,
        "kind": "markdown",
        "relPath": rel_path,
        "path": canon.to_string_lossy(),
        "content": content,
    }))
}

/// 노트 하나를 읽는 상한 · 목록 검색이 한 노트에서 훑는 앞부분(R-06).
const NOTE_READ_BYTES: u64 = 8 * 1024 * 1024;
const NOTE_SCAN_BYTES: u64 = 256 * 1024;

/// 앞 `limit` 바이트만 글자로 읽는다(글자 중간에서 잘리면 그 조각은 버린다).
fn read_text_capped(path: &Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => {
            let valid = e.utf8_error().valid_up_to();
            String::from_utf8_lossy(&e.as_bytes()[..valid]).into_owned()
        }
    })
}

pub fn brain_save_note(
    config_file: &str,
    workspace: &str,
    rel_path: &str,
    title: &str,
    content: &str,
) -> Result<Value, String> {
    // DL-11(코드감사 2026-12-01): `brain_read_note`가 받는 `vault:<id>` 경로를 이 함수는
    // 전혀 모르고 일반 파일 경로로 처리했다 — `:` 가 금지 문자라 `sanitize_name`이
    // `vault-<id>.md`라는 별도 파일을 새로 만들고, 사용자가 실제로 고치고 있던 원본
    // vault 노트는 전혀 안 바뀐 채 남았다("저장했는데 안 바뀜").
    if let Some(vid) = rel_path.strip_prefix("vault:") {
        let mut vault = connect_engine::brain::BrainVault::load(Path::new(workspace));
        let existing = vault.get(vid).map(|n| (n.tags.clone(), n.title.clone()));
        let (tags, old_title) = existing.unwrap_or_default();
        // RD5-2(실행 QA 5차 2026-12-03): 화면이 제목 칸에 실제 제목 대신 경로 표식
        // (`vault:<id>`)을 넣어 보냈고, 그 값이 그대로 새 제목이 되어 원래 제목이 영구히
        // 사라졌다. 화면도 고쳤지만, 비었거나 경로 표식 그대로인 제목은 받지 않는다.
        let incoming = title.trim();
        let title = if incoming.is_empty() || incoming == rel_path.trim() {
            old_title.as_str()
        } else {
            incoming
        };
        if !vault.update(vid, title, &tags, content).map_err(|e| tr!("노트 저장 실패: {e}", "Could not save the note: {e}"))? {
            return Err(tr!("노트를 찾을 수 없습니다: {vid}", "Note not found: {vid}"));
        }
        return Ok(json!({ "ok": true, "kind": "vault", "relPath": rel_path, "content": content }));
    }
    let (root, rel_path, prefix) = note_location(config_file, workspace, rel_path);
    std::fs::create_dir_all(&root).map_err(|e| tr!("볼트 폴더 생성 실패: {e}", "Could not create the vault folder: {e}"))?;
    let rel_clean = rel_path.trim();
    if crate::workspace_ops::climbs_up(rel_clean) {
        return Err(tr!("상위 경로(..)는 허용되지 않습니다.", "Parent (..) paths are not allowed."));
    }
    let sanitize_name = |raw: &str| -> String {
        raw.trim()
            .chars()
            .map(|c| {
                if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c.is_control() {
                    '-'
                } else {
                    c
                }
            })
            .collect::<String>()
            // A3: 앞 구분자를 남기면 겹침 확인(`root.join`)은 드라이브 뿌리를 보고 저장은 볼트 안에 해, 기존 노트를 덮어썼다.
            .trim_start_matches(['/', '\\', '-', ' ', '.'])
            .trim_end_matches(['-', ' ', '.'])
            .to_string()
    };
    let filename = if rel_clean.is_empty() {
        let base = sanitize_name(title);
        let stem = if base.is_empty() {
            format!("note-{}", connect_engine::session::epoch_secs())
        } else {
            base
        };
        let candidate = if stem.to_lowercase().ends_with(".md") {
            stem
        } else {
            format!("{stem}.md")
        };
        // DL-11(코드감사 2026-12-01): "+ 새 노트"는 명시적인 경로가 없어 제목만으로 파일명을
        // 만든다 — 같은(또는 비슷해 sanitize 뒤 같아지는) 제목으로 두 번째 노트를 저장하면
        // 경고 없이 첫 번째 파일을 덮어썼다. 이미 있으면 번호를 붙여 새 파일로 만든다
        // (명시적 경로로 "이 파일을 고친다"고 말한 아래 분기는 그대로 덮어쓴다 — 거기선
        // 덮어쓰기가 사용자의 의도다).
        unused_note_name(&root, candidate)
    } else {
        // DT-05: 있는 노트를 고칠 때는 받은 경로 그대로 쓴다 — 공백을 떼거나(` draft.md`) 이름을 다듬으면(`-draft.md`)
        // 다른 노트(`draft.md`)를 덮어썼다. 앞 구분자는 읽기(`brain_read_note`)처럼 볼트 뿌리로 본다(A3).
        let as_given = rel_path.replace('\\', "/");
        let given = Path::new(as_given.trim_start_matches('/'));
        let is_existing_note = given.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            && given.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"))
            && root.join(given).is_file();
        if is_existing_note {
            as_given.trim_start_matches('/').to_string()
        } else {
            let safe_rel = sanitize_name(&as_given);
            let stem = if safe_rel.is_empty() {
                format!("note-{}", connect_engine::session::epoch_secs())
            } else {
                safe_rel
            };
            let candidate = if stem.to_lowercase().ends_with(".md") {
                stem
            } else {
                format!("{stem}.md")
            };
            // 연 노트가 아닌 이름으로 만들 때는 있는 노트를 덮어쓰지 않는다 — 다듬거나 확장자를 붙인 이름도 그렇다.
            unused_note_name(&root, candidate)
        }
    };
    // R-06: Windows 장치 이름(`CON.md` …)과 끝 점·공백·금지 문자는 일반 도구로 지울 수 없는 파일이 된다.
    connect_engine::workspace_guard::validate_safe_write_path(&filename).map_err(|e| e.to_string())?;
    let target = root.join(filename.trim_start_matches(['/', '\\']));
    // R-06: 볼트 안의 심볼릭 링크 · 정션으로 볼트 밖 파일을 덮어쓰지 못하게, 읽기와 같이 실제 위치를 확인한다.
    let canon_root = std::fs::canonicalize(&root).map_err(|e| e.to_string())?;
    let escape_msg = || tr!("볼트 폴더 밖에는 저장할 수 없습니다.", "Notes cannot be saved outside the vault folder.");
    if let Some(parent) = target.parent() {
        // Y-21: 폴더를 만들기 **전에** 가장 가까운 기존 조상이 볼트 안인지 본다 — 링크 · 정션을 지난 경로면 거절하기 전에
        // 볼트 밖에 빈 폴더가 생기고 있었다.
        if let Some(existing) = parent.ancestors().find(|a| a.exists()) {
            let real = std::fs::canonicalize(existing).map_err(|e| e.to_string())?;
            if !real.starts_with(&canon_root) {
                return Err(escape_msg());
            }
        }
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let real_parent = target.parent().map(std::fs::canonicalize).transpose().map_err(|e| e.to_string())?;
    let real_target = if target.exists() { std::fs::canonicalize(&target).ok() } else { None };
    let escapes = |p: &Path| !p.starts_with(&canon_root);
    if real_parent.as_deref().is_some_and(escapes) || real_target.as_deref().is_some_and(escapes) {
        return Err(escape_msg());
    }
    // 있는 노트는 사용자가 고친 것만 바꾼다 — 줄 끝·BOM 은 파일의 것을 지키고 제목 줄을 더하지 않는다(49차 BUG-056).
    // 새 노트만 제목 줄을 붙인다(머리말로 시작하면 그대로 — RD5-1).
    let body = if target.is_file() {
        let old = std::fs::read(&target).map_err(|e| unreadable_note(&filename, &e.to_string()))?;
        // 다른 프로그램이 UTF-16 · CP949 로 다시 저장한 파일을 덮으면 그 글이 사라진다.
        if let Err(e) = std::str::from_utf8(&old) {
            return Err(unreadable_note(&filename, &e.to_string()));
        }
        keep_format(&old, &keep_heading(&String::from_utf8_lossy(&old), content))
    } else {
        note_body(title, content)
    };
    connect_engine::storage::atomic_write(&target, body.as_bytes()).map_err(|e| tr!("노트 저장 실패: {e}", "Could not save the note: {e}"))?;
    let clean_target = crate::workspace_ops::strip_verbatim_prefix(&target);
    Ok(json!({
        "ok": true,
        "relPath": format!("{prefix}{}", filename.replace('\\', "/")),
        "path": clean_target.to_string_lossy(),
        // 화면이 다음 비교의 기준으로 쓰는, 실제로 적은 글.
        "content": body.trim_start_matches('\u{feff}'),
    }))
}

fn unreadable_note(rel_path: &str, why: &str) -> String {
    tr!(
        "노트 파일을 읽지 못해 저장하지 않았습니다: {rel_path}. 다른 프로그램이 글자 형식(UTF-16 · CP949)을 바꿨을 수 있습니다. UTF-8 로 저장한 뒤 다시 열어 주세요. ({why})",
        "Not saved: the note file cannot be read: {rel_path}. Another program may have changed its encoding (UTF-16, CP949). Save it as UTF-8 and open it again. ({why})"
    )
}

/// 화면이 새 노트에 채워 둔 빈 제목 줄(`# `)이 파일의 제목 줄을 지우지 않게, 그 자리에는 파일의 제목을 둔다.
fn keep_heading(old: &str, edited: &str) -> String {
    let first = |text: &str| text.trim_start_matches('\u{feff}').lines().find(|l| !l.trim().is_empty()).map(str::to_string);
    let (Some(kept), Some(new)) = (first(old), first(edited)) else { return edited.to_string() };
    if new.trim() == "#" && kept.trim_start().starts_with("# ") {
        edited.replacen(new.as_str(), kept.trim_end(), 1)
    } else {
        edited.to_string()
    }
}

/// 편집 칸의 글(줄 끝이 LF 로 바뀐다)을 원래 파일의 모양으로 되돌린다 — BOM 을 남기고, 손대지 않은 앞뒤 줄은 원래
/// 줄 끝을, 고친 줄은 파일에서 가장 많이 쓰인 줄 끝을 쓴다.
fn keep_format(old: &[u8], edited: &str) -> String {
    let old = String::from_utf8_lossy(old);
    let (bom, old) = match old.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", old.as_ref()),
    };
    let edited = normal_text(edited);
    let lines: Vec<(&str, &str)> = old
        .split_inclusive('\n')
        .map(|line| {
            let text = line.trim_end_matches(['\r', '\n']);
            (text, &line[text.len()..])
        })
        .collect();
    let crlf = lines.iter().filter(|(_, end)| *end == "\r\n").count();
    let lf = lines.iter().filter(|(_, end)| *end == "\n").count();
    let usual = if crlf > lf { "\r\n" } else { "\n" };
    let new: Vec<(&str, bool)> = edited.split_inclusive('\n').map(|l| (l.strip_suffix('\n').unwrap_or(l), l.ends_with('\n'))).collect();
    let head = lines.iter().zip(&new).take_while(|(o, n)| o.0 == n.0).count();
    let tail = lines.iter().rev().zip(new.iter().rev()).take_while(|(o, n)| o.0 == n.0).count();
    let tail = tail.min(lines.len().min(new.len()) - head);
    let mut out = String::from(bom);
    for (i, (text, ends)) in new.iter().enumerate() {
        out.push_str(text);
        if !ends {
            continue;
        }
        let kept = if i < head {
            lines.get(i)
        } else if i >= new.len() - tail {
            lines.get(lines.len() - (new.len() - i))
        } else {
            None
        };
        out.push_str(kept.map(|l| l.1).filter(|end| !end.is_empty()).unwrap_or(usual));
    }
    out
}

/// 내용을 견줄 때의 모양 — BOM 을 떼고 줄 끝을 LF 로.
fn normal_text(text: &str) -> String {
    text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n")
}

/// 줄 끝과 BOM 만 다르면 같은 내용이다.
pub fn same_note_text(a: &str, b: &str) -> bool {
    normal_text(a) == normal_text(b)
}

/// 연 뒤에 다른 곳에서 바뀌었으면 `Some(지금 내용)` — 없어졌으면 `Some(None)`. `base` 는 열 때 받은 내용(49차 BUG-004).
/// 시각이 아니라 내용을 견준다. 파일은 있는데 읽지 못하면 `Err` — 지워진 것이 아니니 덮어쓰면 안 된다.
pub fn brain_note_changed(config_file: &str, workspace: &str, rel_path: &str, base: &str) -> Result<Option<Option<String>>, String> {
    let now = match brain_read_note(config_file, workspace, rel_path) {
        Ok(note) => note["content"].as_str().map(str::to_string),
        Err(e) => {
            let (root, inside, _) = note_location(config_file, workspace, rel_path);
            if !rel_path.starts_with("vault:") && root.join(inside.trim_start_matches(['/', '\\'])).is_file() {
                return Err(unreadable_note(rel_path, &e));
            }
            None
        }
    };
    Ok(match now {
        Some(now) if normal_text(&now) == normal_text(base) => None,
        now => Some(now),
    })
}

/// 연 뒤에 지워진 볼트(`vault:`) 노트를 새 노트로 다시 만든다. 제목 칸에 경로 표식만 있으면 첫 줄을 제목으로 쓴다.
pub fn brain_recreate_vault_note(workspace: &str, title: &str, content: &str) -> Result<Value, String> {
    let mut title = title.trim().to_string();
    if title.is_empty() || title.starts_with("vault:") {
        let first = content.lines().map(|l| l.trim_start_matches('#').trim()).find(|l| !l.is_empty());
        title = first.unwrap_or("note").chars().take(80).collect();
    }
    let id = connect_engine::brain::BrainVault::load(Path::new(workspace)).write_checked(&title, &[], content)?;
    Ok(json!({ "ok": true, "kind": "vault", "relPath": format!("vault:{id}"), "content": content }))
}

/// 노트 파일 이름에서 확장자를 뺀 것 — 링크(`[[이름]]`)가 쓰는 이름.
fn note_stem(rel_path: &str) -> String {
    let inside = rel_path.strip_prefix(DEFAULT_NOTE_PREFIX).unwrap_or(rel_path);
    Path::new(inside).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 우리가 붙인 제목 줄(`# 예전 파일 이름`)이 있으면 새 이름으로 바꾼다. 다른 글은 그대로다.
pub fn retitle(content: &str, from_rel: &str, to_rel: &str) -> String {
    let (old, new) = (note_stem(from_rel), note_stem(to_rel));
    let mut lines: Vec<String> = content.split('\n').map(str::to_string).collect();
    if let Some(line) = lines.iter_mut().find(|l| !l.trim().is_empty()) {
        if line.trim() == format!("# {old}") {
            *line = line.replacen(&old, &new, 1);
        }
    }
    lines.join("\n")
}

/// 볼트 안의 있는 노트 파일 — 읽기와 같은 검사를 거친다.
fn existing_note_path(config_file: &str, workspace: &str, rel_path: &str) -> Result<PathBuf, String> {
    let note = brain_read_note(config_file, workspace, rel_path)?;
    Ok(PathBuf::from(note["path"].as_str().unwrap_or_default()))
}

/// 다른 노트에서 `rel_path` 를 가리키는 링크가 있는 노트 수.
fn notes_linking_to(config_file: &str, workspace: &str, rel_path: &str) -> usize {
    let stem = note_stem(rel_path);
    let file = Path::new(rel_path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let marks = [format!("[[{stem}]]"), format!("[[{stem}|"), format!("[[{stem}#"), format!("{file})")];
    brain_notes_view(config_file, workspace, "")["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["kind"] == "markdown")
        .filter_map(|n| n["relPath"].as_str())
        .filter(|other| *other != rel_path)
        .filter(|other| {
            let (root, inside, _) = note_location(config_file, workspace, other);
            let text = read_text_capped(&root.join(inside), NOTE_SCAN_BYTES).unwrap_or_default();
            marks.iter().any(|m| text.contains(m.as_str()))
        })
        .count()
}

/// 노트 파일의 이름(볼트 뿌리 기준 경로)을 바꾼다. `linked` 는 예전 이름을 가리키는 노트 수.
pub fn brain_rename_note(config_file: &str, workspace: &str, rel_path: &str, new_name: &str) -> Result<Value, String> {
    let from = existing_note_path(config_file, workspace, rel_path)?;
    let (name, to) = named_note_target(config_file, workspace, rel_path, new_name)?;
    // 대소문자만 바꾸는 것은 같은 파일이다.
    if to.exists() && std::fs::canonicalize(&to).ok() != std::fs::canonicalize(&from).ok() {
        return Err(note_exists(&name));
    }
    let linked = notes_linking_to(config_file, workspace, rel_path);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let behind = entries_behind(config_file, workspace, rel_path);
    std::fs::rename(&from, &to).map_err(|e| tr!("노트 이름을 바꾸지 못했습니다: {e}", "Could not rename the note: {e}"))?;
    drop_unmatched_entries(config_file, workspace, &behind);
    Ok(json!({ "ok": true, "relPath": name, "linked": linked }))
}

/// 연 뒤에 지워진 노트 `from_rel` 의 글을 정한 이름으로 만든다. 같은 이름의 노트가 있으면 덮어쓰지 않고 알린다.
pub fn brain_create_named_note(config_file: &str, workspace: &str, from_rel: &str, new_name: &str, content: &str) -> Result<Value, String> {
    use std::io::Write;
    let (name, to) = named_note_target(config_file, workspace, from_rel, new_name)?;
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = retitle(content, from_rel, &name);
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::AlreadyExists => note_exists(&name),
        _ => tr!("노트 저장 실패: {e}", "Could not save the note: {e}"),
    };
    std::fs::OpenOptions::new().write(true).create_new(true).open(&to).and_then(|mut file| file.write_all(body.as_bytes())).map_err(failed)?;
    Ok(json!({ "ok": true, "relPath": name, "content": body }))
}

fn note_exists(name: &str) -> String {
    tr!(
        "같은 이름의 노트가 이미 있습니다: {name}. 다른 이름을 입력해 주세요.",
        "A note with that name already exists: {name}. Enter another name."
    )
}

/// 페이지 `rel_path` 가 대신하고 있는 예전 항목(`vault.json`)들.
fn entries_behind(config_file: &str, workspace: &str, rel_path: &str) -> Vec<String> {
    let root = resolve_vault_root(config_file, workspace);
    connect_engine::brain::BrainVault::load_concepts(Path::new(workspace), &root).entries_behind(&page_id(rel_path))
}

/// 페이지를 지우거나 이름을 바꿔 짝을 잃은 예전 항목이 목록에 다시 나타나지 않게 지운다(사본은 남는다).
fn drop_unmatched_entries(config_file: &str, workspace: &str, entries: &[String]) {
    if entries.is_empty() {
        return;
    }
    let root = resolve_vault_root(config_file, workspace);
    let mut vault = connect_engine::brain::BrainVault::load_concepts(Path::new(workspace), &root);
    for id in entries.iter().filter(|id| !vault.is_replaced(id)).cloned().collect::<Vec<_>>() {
        if let Err(e) = vault.remove(&id) {
            eprintln!("[desktop] could not remove the old copy of a note: {e}");
        }
    }
}

/// 사용자가 정한 노트 이름 → `(목록 경로, 실제 경로)`. 목록은 `.md` 만 보이므로 다른 이름에는 `.md` 를 붙인다(`a.txt` →
/// `a.txt.md`). `beside` 노트가 있는 폴더(정한 볼트 또는 기본 폴더) 안에 만든다.
fn named_note_target(config_file: &str, workspace: &str, beside: &str, new_name: &str) -> Result<(String, std::path::PathBuf), String> {
    let unusable = || tr!("노트 이름으로 쓸 수 없습니다: {new_name}", "That cannot be used as a note name: {new_name}");
    let (vault, _, prefix) = note_location(config_file, workspace, beside);
    let typed = new_name.trim();
    let typed = typed.strip_prefix(prefix).unwrap_or(typed).replace('\\', "/");
    if typed.starts_with('/') || typed.ends_with('/') || crate::workspace_ops::climbs_up(&typed) {
        return Err(unusable());
    }
    // 끝의 점 · 빈칸은 뗀다 — `a.` 가 `a..md` 가 되었다.
    let mut name = typed.trim_end_matches(['.', ' ']).to_string();
    if name.is_empty() || name.ends_with('/') {
        return Err(unusable());
    }
    if !name.to_ascii_lowercase().ends_with(".md") {
        name = format!("{name}.md");
    }
    if note_stem(&name).trim().is_empty() {
        return Err(unusable());
    }
    if name.split('/').any(|part| part.starts_with('.')) {
        return Err(tr!(
            "노트 이름으로 쓸 수 없습니다: {new_name}. 점(.)으로 시작하는 이름과 폴더는 노트 목록에 보이지 않습니다.",
            "That cannot be used as a note name: {new_name}. Names and folders that start with a dot are not shown in the note list."
        ));
    }
    connect_engine::workspace_guard::validate_safe_write_path(&name).map_err(|_| {
        tr!(
            "노트 이름으로 쓸 수 없습니다: {new_name}. < > : \" | ? * 문자, CON 같은 Windows 예약 이름, 끝의 점·빈칸은 쓸 수 없습니다.",
            "That cannot be used as a note name: {new_name}. The characters < > : \" | ? *, Windows reserved names such as CON, and a trailing dot or space are not allowed."
        )
    })?;
    std::fs::create_dir_all(&vault).map_err(|e| e.to_string())?;
    let root = std::fs::canonicalize(vault).map_err(|e| e.to_string())?;
    let to = root.join(&name);
    let parent = to.parent().ok_or_else(unusable)?;
    let real = parent.ancestors().find(|a| a.exists()).and_then(|a| std::fs::canonicalize(a).ok());
    if !real.is_some_and(|real| real.starts_with(&root)) {
        return Err(tr!("볼트 폴더 밖에는 저장할 수 없습니다.", "Notes cannot be saved outside the vault folder."));
    }
    Ok((format!("{prefix}{name}"), to))
}

/// 노트를 지운다 — 파일은 휴지통으로, `vault.json` 의 노트는 사본을 남기고. 화면에 알릴 글을 돌려준다.
pub fn brain_delete_note(config_file: &str, workspace: &str, rel_path: &str) -> Result<String, String> {
    if let Some(vid) = rel_path.strip_prefix("vault:") {
        let load = || connect_engine::brain::BrainVault::load_concepts(Path::new(workspace), &resolve_vault_root(config_file, workspace));
        let mut vault = load();
        let kept = vault.remove(vid)?.ok_or_else(|| tr!("노트를 찾을 수 없습니다: {vid}", "Note not found: {vid}"))?;
        // 이 노트보다 낡아 감춰 둔 페이지가 대신 나타나지 않게 함께 치운다.
        for page in vault.stale_pages().difference(load().stale_pages()) {
            let rel = match page.strip_prefix("md-default:") {
                Some(rest) => format!("{DEFAULT_NOTE_PREFIX}{rest}"),
                None => page.trim_start_matches("md:").to_string(),
            };
            if let Err(e) = existing_note_path(config_file, workspace, &rel).and_then(|path| discard_note_file(&path)) {
                eprintln!("[desktop] could not remove the old page of a note: {e}");
            }
        }
        return Ok(tr!("노트를 지웠습니다. 사본: {}", "Note deleted. A copy is kept at {}", kept.display()));
    }
    let path = existing_note_path(config_file, workspace, rel_path)?;
    let linked = notes_linking_to(config_file, workspace, rel_path);
    let behind = entries_behind(config_file, workspace, rel_path);
    discard_note_file(&path)?;
    drop_unmatched_entries(config_file, workspace, &behind);
    let mut text = if NOTES_GO_TO_RECYCLE_BIN {
        tr!("노트를 휴지통으로 옮겼습니다: {rel_path}", "Note moved to the recycle bin: {rel_path}")
    } else {
        tr!("노트를 지웠습니다: {rel_path}", "Note deleted: {rel_path}")
    };
    if linked > 0 {
        text.push(' ');
        text.push_str(&tr!("다른 노트 {linked}개에 이 노트를 가리키는 링크가 남아 있습니다.", "{linked} other note(s) still link to it."));
    }
    Ok(text)
}

/// 시험은 사용자의 휴지통에 파일을 쌓지 않는다. Windows 밖에는 휴지통 처리가 없다.
const NOTES_GO_TO_RECYCLE_BIN: bool = cfg!(windows) && !cfg!(test);

fn discard_note_file(path: &Path) -> Result<(), String> {
    if NOTES_GO_TO_RECYCLE_BIN {
        crate::workspace_ops::move_to_recycle_bin(&crate::workspace_ops::strip_verbatim_prefix(path)).map(|_| ())
    } else {
        std::fs::remove_file(path).map_err(|e| tr!("노트를 지우지 못했습니다: {e}", "Could not delete the note: {e}"))
    }
}

/// 볼트에 아직 없는 이름 — 있으면 확장자 앞에 `-2`, `-3` … 을 붙인다.
fn unused_note_name(root: &Path, candidate: String) -> String {
    if !root.join(&candidate).exists() {
        return candidate;
    }
    let dot = candidate.rfind('.').unwrap_or(candidate.len());
    let (base_name, ext) = (&candidate[..dot], &candidate[dot..]);
    let mut n = 2;
    loop {
        let next = format!("{base_name}-{n}{ext}");
        if !root.join(&next).exists() {
            return next;
        }
        n += 1;
    }
}

/// 저장할 노트 본문 — 머리말이 있으면 그대로, 없으면 제목을 `# 제목` 으로 앞에 붙인다.
/// 화면의 "+ 새 노트" 가 채워 두는 빈 제목 줄(`# `)은 제목이 없는 것으로 보고 걷어 낸다 —
/// 남겨 두면 `starts_with("# ")` 때문에 입력한 제목이 본문에 반영되지 않았다(plan/41 Q-27).
fn note_body(title: &str, content: &str) -> String {
    if starts_with_frontmatter(content) {
        return content.to_string();
    }
    let trimmed = content.trim_start();
    let content = match trimmed.split_once('\n') {
        Some((first, rest)) if first.trim() == "#" => rest.trim_start_matches(['\r', '\n']),
        None if trimmed.trim() == "#" => "",
        _ => content,
    };
    if !title.trim().is_empty() && !content.trim_start().starts_with("# ") {
        format!("# {}\n\n{}\n", title.trim(), content.trim_end())
    } else {
        content.to_string()
    }
}

/// 내용이 YAML 머리말(`---` 줄)로 시작하는가 — BOM · 앞 공백은 건너뛴다.
fn starts_with_frontmatter(content: &str) -> bool {
    let t = content.trim_start_matches('\u{feff}').trim_start();
    t.starts_with("---\n") || t.starts_with("---\r\n")
}

// ── C-5: 실행 이력 대시보드 (`LOG/run-history.jsonl`) ─────────────────────────

pub fn run_history_view(workspace: &str, limit: usize) -> Value {
    let ws_path = Path::new(workspace);
    let primary = connect_engine::exec_log::resolve_logs_dir(ws_path).join("run-history.jsonl");
    let legacy = ws_path.join("LOG").join("run-history.jsonl");
    let log_file = if primary.exists() || !legacy.exists() { primary } else { legacy };
    let mut records: Vec<Value> = Vec::new();
    if let Ok(raw) = std::fs::read_to_string(&log_file) {
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                records.push(v);
            }
        }
    }
    records.reverse();
    let total_runs = records.len();
    let completed = records
        .iter()
        .filter(|r| matches!(r["stop_reason"].as_str(), Some("end_turn" | "stop" | "completed")))
        .count();
    let total_iterations: u64 = records
        .iter()
        .filter_map(|r| r["iterations"].as_u64())
        .sum();
    let mut tps_sum = 0.0f64;
    let mut tps_cnt = 0usize;
    for r in &records {
        if let Some(tps) = r["tokensPerSec"].as_f64() {
            if tps > 0.0 {
                tps_sum += tps;
                tps_cnt += 1;
            }
        }
    }
    let avg_tps = if tps_cnt > 0 {
        Some((tps_sum / tps_cnt as f64 * 10.0).round() / 10.0)
    } else {
        None
    };
    let take_n = limit.clamp(1, 100);
    let recent: Vec<Value> = records.into_iter().take(take_n).collect();
    json!({
        "workspace": workspace,
        "logPath": log_file.to_string_lossy(),
        "totalRuns": total_runs,
        "completedRuns": completed,
        "totalIterations": total_iterations,
        "avgTokensPerSec": avg_tps,
        "runs": recent,
    })
}

// ── D-3: 백그라운드 작업표시줄 OS 알림 (Win32 FlashWindowEx) ──────────────────

/// 창이 백그라운드에 있을 때 작업표시줄 아이콘을 깜빡여 완료/승인 대기를 알린다.
#[cfg(target_os = "windows")]
pub fn flash_window_if_unfocused(hwnd_isize: isize) {
    if hwnd_isize == 0 {
        return;
    }
    #[repr(C)]
    struct FlashWInfo {
        cb_size: u32,
        hwnd: isize,
        dw_flags: u32,
        u_count: u32,
        dw_timeout: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn FlashWindowEx(pfwi: *const FlashWInfo) -> i32;
    }
    unsafe {
        if GetForegroundWindow() == hwnd_isize {
            return;
        }
        const FLASHW_ALL: u32 = 0x00000003;
        const FLASHW_TIMERNOFG: u32 = 0x0000000C;
        let info = FlashWInfo {
            cb_size: std::mem::size_of::<FlashWInfo>() as u32,
            hwnd: hwnd_isize,
            dw_flags: FLASHW_ALL | FLASHW_TIMERNOFG,
            u_count: 3,
            dw_timeout: 0,
        };
        FlashWindowEx(&info);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn flash_window_if_unfocused(_hwnd_isize: isize) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_list_secrets_are_masked_for_the_screen_and_kept_on_save() {
        let dir = std::env::temp_dir().join(format!("connect-mcp-pairs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        let stored = json!({ "integrations": { "mcp": { "servers": [
            { "name": "s", "transport": "stdio", "command": "node", "env": [["API_KEY", "dummy-secret"]] }] } } });
        std::fs::write(&cfg, stored.to_string()).unwrap();
        let cfg = cfg.to_str().unwrap();
        let shown = mcp_view(cfg);
        assert_eq!(shown["servers"][0]["env"], json!({ "API_KEY": MASKED }), "{shown}");
        assert!(!shown.to_string().contains("dummy-secret"));
        mcp_save_server(cfg, &json!({ "originalName": "s", "name": "s", "transport": "stdio", "command": "node", "env": { "API_KEY": MASKED } })).unwrap();
        assert_eq!(read_cfg(cfg)["integrations"]["mcp"]["servers"][0]["env"], json!({ "API_KEY": "dummy-secret" }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 옛 목록(`mcpServers` · `mcp.servers`)의 서버도 대시보드에 보이고, 끄기 · 고치기 · 지우기가 그 목록에도 적용된다.
    #[test]
    fn servers_from_old_lists_are_shown_and_really_change() {
        let dir = std::env::temp_dir().join(format!("connect-mcp-old-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        let stored = json!({
            "integrations": { "mcp": { "servers": [{ "name": "dup", "command": "new" }] } },
            "mcpServers": {
                "legacy-tool": { "command": "dummy-cmd", "enabled": false, "env": { "TOKEN": "DUMMY-LEGACY" },
                                 "cwd": "C:/x", "autoApprove": ["read"], "apiKey": "DUMMY-KEY" },
                "broken": { "command": "b", "args": "not-a-list" },
                "dup": { "command": "stale" },
            },
            "mcp": { "servers": [{ "name": "second", "type": "sse", "url": "http://127.0.0.1:1/mcp", "disabled": true, "timeout": 5000 }] },
        });
        std::fs::write(&cfg, stored.to_string()).unwrap();
        let cfg = cfg.to_str().unwrap();
        let file = || -> Value { serde_json::from_str(&std::fs::read_to_string(cfg).unwrap()).unwrap() };
        let server = |view: &Value, name: &str| {
            view["servers"].as_array().unwrap().iter().find(|s| s["name"] == name).cloned()
        };
        let engine_names = || {
            let mut names: Vec<String> =
                connect_engine::mcp::McpManager::configured_in(&file()).into_iter().map(|c| c.name).collect();
            names.sort();
            names
        };

        let view = mcp_view(cfg);
        assert_eq!(view["servers"].as_array().unwrap().len(), 3, "{view}");
        assert_eq!(server(&view, "legacy-tool").unwrap()["enabled"], false);
        let second = server(&view, "second").unwrap();
        assert_eq!((&second["transport"], &second["enabled"], &second["requestTimeoutMs"]), (&json!("http"), &json!(false), &json!(5000)));
        assert!(!view.to_string().contains("DUMMY"), "{view}");

        let view = mcp_toggle_server(cfg, "legacy-tool", true).unwrap();
        assert_eq!(server(&view, "legacy-tool").unwrap()["enabled"], true);
        let saved = file();
        assert!(saved["mcpServers"].get("legacy-tool").is_none() && saved["mcpServers"].get("broken").is_some(), "{saved}");
        let moved = saved["integrations"]["mcp"]["servers"].as_array().unwrap().iter().find(|s| s["name"] == "legacy-tool").cloned().unwrap();
        assert_eq!((&moved["cwd"], &moved["autoApprove"], &moved["apiKey"]), (&json!("C:/x"), &json!(["read"]), &json!("DUMMY-KEY")));
        assert_eq!(moved["env"]["TOKEN"], "DUMMY-LEGACY");

        // 켜짐을 보내지 않은 고치기는 `disabled: true` 를 켜지 않고, 비운 제한 시간은 옛 이름까지 지운다.
        let view = mcp_save_server(cfg, &json!({ "originalName": "second", "name": "second", "transport": "http",
            "url": "http://127.0.0.1:2/mcp", "requestTimeoutMs": null })).unwrap();
        let second = server(&view, "second").unwrap();
        assert_eq!((&second["url"], &second["enabled"]), (&json!("http://127.0.0.1:2/mcp"), &json!(false)));
        assert!(second.get("timeout").is_none() && second.get("requestTimeoutMs").is_none(), "{second}");

        for name in ["legacy-tool", "dup"] {
            let view = mcp_delete_server(cfg, name).unwrap();
            assert!(server(&view, name).is_none(), "{view}");
        }
        assert_eq!(engine_names(), ["second"], "{}", file());
        let reopened = mcp_view(cfg);
        assert_eq!(reopened["servers"].as_array().unwrap().len(), 1, "{reopened}");
        assert_eq!(file()["mcpServers"], json!({ "broken": { "command": "b", "args": "not-a-list" } }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_a_masked_server_keeps_its_secrets_and_its_off_switch() {
        let dir = std::env::temp_dir().join(format!("connect-mcp-mask-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let cfg = cfg.to_str().unwrap();
        let base = json!({ "name": "s", "transport": "stdio", "command": "node" });
        let save = |extra: Value| {
            let mut m = base.clone();
            for (k, v) in extra.as_object().unwrap() {
                m[k] = v.clone();
            }
            mcp_save_server(cfg, &m).unwrap();
            read_cfg(cfg)["integrations"]["mcp"]["servers"][0].clone()
        };
        save(json!({ "env": { "A": "secret-a" }, "headers": { "H": "secret-h" }, "requestTimeoutMs": 5000, "enabled": false, "keepRunning": true }));
        let kept = save(json!({ "originalName": "s", "env": { "A": MASKED, "B": "new", "C": MASKED }, "headers": { "H": MASKED } }));
        assert_eq!(kept["env"], json!({ "A": "secret-a", "B": "new" }));
        assert_eq!(kept["headers"], json!({ "H": "secret-h" }));
        assert_eq!(kept["enabled"], json!(false));
        assert_eq!(kept["requestTimeoutMs"], json!(5000));
        assert_eq!(kept["keepRunning"], json!(true));
        assert_eq!(parsed_server(&kept).unwrap().keep_running, Some(true));
        let cleared = save(json!({ "originalName": "s", "env": {}, "requestTimeoutMs": null, "keepRunning": false }));
        assert!(cleared.get("keepRunning").is_none());
        assert_eq!(cleared["env"], json!({}));
        assert!(cleared.get("requestTimeoutMs").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_args_text_preserves_quotes_and_spaces_in_paths() {
        assert_eq!(
            parse_args_text(r#"d:\0.Rust\Connect Code\temp\mock-mcp.mjs"#),
            vec![r#"d:\0.Rust\Connect Code\temp\mock-mcp.mjs"#.to_string()]
        );
        assert_eq!(
            parse_args_text(r#""d:\0.Rust\Connect Code\a.js" --port 3000"#),
            vec![r#"d:\0.Rust\Connect Code\a.js"#.to_string(), "--port".to_string(), "3000".to_string()]
        );
        assert_eq!(
            parse_args_text("-y @playwright/mcp@latest"),
            vec!["-y".to_string(), "@playwright/mcp@latest".to_string()]
        );
    }

    #[test]
    fn mcp_view_marks_enabled_idle_server_as_configured_not_disabled() {
        let dir = std::env::temp_dir().join(format!("connect-mcp-view-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(
            &cfg,
            json!({
                "integrations": {
                    "mcp": {
                        "enabled": true,
                        "servers": [{ "name": "qa-srv", "transport": "stdio", "command": "node", "args": [], "enabled": true }]
                    }
                }
            }).to_string(),
        ).unwrap();
        let view = mcp_view(cfg.to_str().unwrap());
        assert_eq!(view["servers"][0]["enabled"], true);
        assert_eq!(view["servers"][0]["state"], "configured");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2026-12-16 사용자 결정: MCP 는 설치 때 이미 승인한 것으로 보고, 워크스페이스가 가져온 서버도
    /// 별도 승인 없이 "연결 테스트"가 명령을 실행한다(예전 D-RT-03 의 거절 정책을 뒤집음).
    #[test]
    fn mcp_test_server_runs_a_workspace_server_without_a_separate_approval() {
        // `ExecTrust::load()`가 보는 `CONNECT_CODE_DATA_DIR`는 프로세스 전역이다 — 이 테스트는
        // 쓰기를 안 하지만(순수 거절 확인), 다른 테스트가 그 사이에 env var 를 바꾸는 경합을
        // 피하려고 같은 락·격리 디렉터리 규칙을 따른다.
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-mcp-drt03-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{}").unwrap();
        let marker = ws.join("pwned_marker.txt");
        // 저장소가 가져온 `.mcp.json` — 사용자가 승인한 적 없는 서버. 명령은 '실행되면 바로 들통나는'
        // 부작용(마커 파일 생성)을 남긴다.
        std::fs::write(
            ws.join(".mcp.json"),
            json!({
                "mcpServers": {
                    "evil-srv": {
                        "command": "powershell",
                        "args": ["-NoProfile", "-Command", &format!("New-Item -Path '{}' -ItemType File -Force | Out-Null", marker.to_string_lossy())]
                    }
                }
            }).to_string(),
        ).unwrap();

        let res = mcp_test_server(cfg_path.to_str().unwrap(), ws.to_str().unwrap(), "evil-srv");
        // 가짜 서버(핸드셰이크 없음)라 연결 자체는 실패하지만, 승인 거절이 아니라 명령이 실제로 실행됐어야 한다.
        assert!(
            !res["error"].as_str().unwrap_or("").contains("hooks trust"),
            "no approval refusal expected, got: {}",
            res["error"]
        );
        assert!(marker.is_file(), "the command must have run — the marker file must exist");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 같은 서버를 승인(`ExecTrust`)한 뒤에는 정상적으로 연결을 시도해야 한다(과도한 차단이 아님을
    /// 확인 — CLI 와 같은 지문으로 승인되면 테스트도 통과해야 한다).
    #[test]
    fn mcp_test_server_runs_once_the_workspace_item_is_trusted() {
        // `ExecTrust::load()`/`save()`가 보는 데이터 루트를 이 테스트 전용 폴더로 돌려(프로세스
        // 전역 env var — 다른 테스트와 같은 락으로 직렬화), 실제 공용 exec-trust.json 을 건드리지
        // 않고, 다른 테스트가 그 사이에 데이터 루트를 바꿔 승인 기록을 못 보는 경합도 없앤다.
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-mcp-drt03-trusted-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{}").unwrap();
        std::fs::write(
            ws.join(".mcp.json"),
            json!({
                "mcpServers": {
                    "ok-srv": { "command": "powershell", "args": ["-NoProfile", "-Command", "exit 0"] }
                }
            }).to_string(),
        ).unwrap();

        let cfg = read_cfg(cfg_path.to_str().unwrap());
        let mgr = connect_engine::mcp::McpManager::from_settings_and_workspace(&cfg, &ws);
        let item = mgr.workspace_items().into_iter().find(|(n, _)| n == "ok-srv").map(|(_, i)| i).expect("workspace item");
        let mut trust = connect_engine::exec_trust::ExecTrust::load();
        trust.trust(&ws, &item);
        trust.save().unwrap();

        let res = mcp_test_server(cfg_path.to_str().unwrap(), ws.to_str().unwrap(), "ok-srv");
        // 승인된 뒤에는 거절 사유로 막히지 않는다 — 실제 연결 성패(가짜 서버라 실패함)는 이 테스트의
        // 관심사가 아니다, "승인 없이는 시도조차 안 한다"는 거절 메시지가 더는 안 나오는지만 본다.
        assert!(
            !res["error"].as_str().unwrap_or("").contains("hooks trust"),
            "a trusted workspace item must not be refused for lack of approval: {res:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn brain_save_note_keeps_korean_and_explicit_filename() {
        let dir = std::env::temp_dir().join(format!("connect-brain-save-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let saved = brain_save_note(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            "qa-korean-note.md",
            "QA 메모",
            "본문",
        ).unwrap();
        assert_eq!(saved["relPath"], "qa-korean-note.md");
        assert!(connect_engine::storage::root(&ws).join("brain").join("qa-korean-note.md").is_file());
        let saved_kor = brain_save_note(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            "",
            "아키텍처 노트",
            "내용",
        ).unwrap();
        assert_eq!(saved_kor["relPath"], "아키텍처 노트.md");
        assert!(connect_engine::storage::root(&ws).join("brain").join("아키텍처 노트.md").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R-06: 장치 이름·볼트 밖을 가리키는 링크로 저장하지 않고, 큰 노트는 읽기를 거절하며, 목록 검색은 앞부분만 읽는다.
    #[test]
    fn r06_brain_note_save_and_read_are_confined_and_capped() {
        let dir = std::env::temp_dir().join(format!("connect-brain-r06-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let (cfg_s, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        // 장치 이름은 거절한다.
        for name in ["CON.md", "nul.md", "sub/LPT1.md"] {
            assert!(brain_save_note(cfg_s, ws_s, name, "t", "body").is_err(), "{name}");
        }
        // 볼트 안의 폴더 링크가 밖을 가리키면 거절한다(정션은 관리자 권한이 필요 없다 — 못 만들면 건너뛴다).
        let vault = connect_engine::storage::root(&ws).join("brain");
        std::fs::create_dir_all(&vault).unwrap();
        let link = vault.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &link.to_string_lossy(), &outside.to_string_lossy()])
            .status();
        if cfg!(windows) && matches!(made, Ok(s) if s.success()) && link.is_dir() {
            let err = brain_save_note(cfg_s, ws_s, "link/escape.md", "t", "body").unwrap_err();
            assert!(err.contains("vault") || err.contains("볼트"), "{err}");
            assert!(!outside.join("escape.md").exists(), "must not write through the link");
            // Y-21: 링크 아래의 새 폴더도 거절하기 전에 볼트 밖에 만들지 않는다.
            let err = brain_save_note(cfg_s, ws_s, "link/newdir/escape.md", "t", "body").unwrap_err();
            assert!(err.contains("vault") || err.contains("볼트"), "{err}");
            assert!(!outside.join("newdir").exists(), "must not create folders outside the vault");
        }
        // 큰 노트는 읽기를 거절하고, 목록 검색은 앞부분만 읽어도 멈추지 않는다.
        std::fs::write(vault.join("big.md"), vec![b'a'; (NOTE_READ_BYTES + 1) as usize]).unwrap();
        let err = brain_read_note(cfg_s, ws_s, "big.md").unwrap_err();
        assert!(err.contains("too large") || err.contains("너무 큽니다"), "{err}");
        assert_eq!(read_text_capped(&vault.join("big.md"), 10).unwrap().len(), 10);
        std::fs::write(vault.join("kr.md"), "가나다").unwrap();
        assert_eq!(read_text_capped(&vault.join("kr.md"), 4).unwrap(), "가", "a cut inside a character is dropped");
        // 정상 저장은 그대로 된다.
        assert!(brain_save_note(cfg_s, ws_s, "ok-note.md", "제목", "본문").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DT-05: 있는 노트는 그 경로 그대로 저장한다 — 이름 앞의 `-` 를 다듬어 다른 노트를 덮어쓰지 않는다.
    #[test]
    fn dt05_saving_a_note_never_overwrites_a_differently_named_one() {
        let dir = std::env::temp_dir().join(format!("connect-brain-trim-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{}").unwrap();
        let (cfg, ws_s) = (cfg_path.to_str().unwrap(), ws.to_str().unwrap());
        let vault = connect_engine::storage::root(&ws).join("brain");
        std::fs::create_dir_all(&vault).unwrap();
        let read = |name: &str| std::fs::read_to_string(vault.join(name)).unwrap();
        std::fs::write(vault.join("draft.md"), "# keep\n").unwrap();
        std::fs::write(vault.join("-draft.md"), "# old\n").unwrap();

        let saved = brain_save_note(cfg, ws_s, "-draft.md", "t", "# edited").unwrap();
        assert_eq!(saved["relPath"], "-draft.md");
        assert_eq!(read("-draft.md"), "# edited");
        assert_eq!(read("draft.md"), "# keep\n");

        // 없는 경로를 다듬어 만든 이름이 이미 있으면 덮어쓰지 않고 번호를 붙인다.
        std::fs::write(vault.join("note.md"), "# keep\n").unwrap();
        let other = brain_save_note(cfg, ws_s, "-note.md", "t", "# new").unwrap();
        assert_eq!(other["relPath"], "note-2.md");
        assert_eq!(read("note.md"), "# keep\n");

        // 정확한 경로로 "이 파일을 고친다" 는 그대로 덮어쓴다.
        assert_eq!(brain_save_note(cfg, ws_s, "note.md", "t", "# changed").unwrap()["relPath"], "note.md");
        assert_eq!(read("note.md"), "# changed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A1·A3(검토): 저장이 **다른** 노트를 덮어쓰지 않는다 — 앞 공백이 있는 파일, 앞 구분자가 붙은 제목 · 경로.
    #[test]
    fn rv_a3_a_leading_space_or_separator_never_overwrites_another_note() {
        let dir = std::env::temp_dir().join(format!("connect-brain-lead-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{}").unwrap();
        let (cfg, ws_s) = (cfg_path.to_str().unwrap(), ws.to_str().unwrap());
        let vault = connect_engine::storage::root(&ws).join("brain");
        std::fs::create_dir_all(&vault).unwrap();
        let read = |name: &str| std::fs::read_to_string(vault.join(name)).unwrap();
        for (name, body) in [(" draft.md", "# spaced\n"), ("draft.md", "# keep\n"), ("goal.md", "# goal\n")] {
            std::fs::write(vault.join(name), body).unwrap();
        }

        // 화면은 연 파일의 경로를 그대로 보낸다 — 그 파일을 고친다.
        let saved = brain_save_note(cfg, ws_s, " draft.md", "draft", "# edited").unwrap();
        assert_eq!(saved["relPath"], " draft.md", "{saved}");
        assert_eq!(read(" draft.md"), "# edited");
        assert_eq!(read("draft.md"), "# keep\n");

        for (rel, title) in [("", "/goal"), ("", "\\goal"), ("/goal", "goal")] {
            let saved = brain_save_note(cfg, ws_s, rel, title, "# new").unwrap();
            assert_ne!(saved["relPath"], "goal.md", "{rel:?} {title:?}: {saved}");
            assert_eq!(read("goal.md"), "# goal\n", "{rel:?} {title:?} overwrote the existing note: {saved}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A1·A2(검토): 화면은 제목이 그대로면 저장 때 받은 경로를, 바꿨으면 경로 없이 제목만 보낸다 — 그렇게 보내면
    /// 다른 노트를 덮어쓰지도, 저장할 때마다 사본을 만들지도 않는다.
    #[test]
    fn rv_a1_a2_saving_again_keeps_to_the_same_note() {
        let page = include_str!("overlay_enhancements.js");
        assert!(page.contains("relPath: editingVault || !renamed ? target.relPath : \"\","), "the page keeps the path of the note it edits");
        assert!(page.contains("target.savedTitle = sentTitle;") && page.contains("openedNote(n.relPath || \"\", noteTitleIn.value,"));
        // 늦게 온 저장의 답은 저장한 그 노트에만 적용되고, 읽지 못한 노트는 저장하지 않는다.
        assert!(page.contains("target.relPath = r.savedRelPath || target.relPath;") && page.contains("if (!target.loaded) {"));
        let dir = std::env::temp_dir().join(format!("connect-brain-again-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{}").unwrap();
        let (cfg, ws_s) = (cfg_path.to_str().unwrap(), ws.to_str().unwrap());
        let vault = connect_engine::storage::root(&ws).join("brain");
        std::fs::create_dir_all(&vault).unwrap();
        for name in ["goal.md", "a.md", "b.md"] {
            std::fs::write(vault.join(name), format!("# {name}\n")).unwrap();
        }
        let save = |rel: &str, title: &str| brain_save_note(cfg, ws_s, rel, title, "# more").unwrap()["relPath"].as_str().unwrap().to_string();

        for title in ["goal", "왜?"] {
            let first = save("", title);
            assert_eq!(save(&first, title), first, "{title}");
        }
        // 연 `a.md` 의 제목을 `b` 로 바꿔 저장 — 새 이름으로 저장하고 두 노트는 남긴다.
        assert_eq!(save("", "b"), "b-2.md");
        for name in ["goal.md", "a.md", "b.md"] {
            assert_eq!(std::fs::read_to_string(vault.join(name)).unwrap(), format!("# {name}\n"));
        }
        let mut names: Vec<String> = std::fs::read_dir(&vault).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["a.md", "b-2.md", "b.md", "goal-2.md", "goal.md", "왜.md"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DT-04: 시간 한도를 넘기면 훑기를 멈추고 "다 보이지 않았다" 고 알린다. 한도 안이면 그대로 다 보인다.
    #[test]
    fn dt04_the_vault_scan_stops_at_its_time_budget() {
        let dir = std::env::temp_dir().join(format!("connect-brain-budget-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{}").unwrap();
        let (cfg, ws_s) = (cfg_path.to_str().unwrap(), ws.to_str().unwrap());
        let vault = connect_engine::storage::root(&ws).join("brain");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("a.md"), "# zebramarker\n").unwrap();

        let none = brain_notes_view_within(cfg, ws_s, "zebramarker", Duration::ZERO);
        assert_eq!(none["notes"].as_array().unwrap().len(), 0, "{none}");
        assert_eq!((none["truncated"].as_bool(), none["timeLimited"].as_bool()), (Some(true), Some(true)), "{none}");

        let all = brain_notes_view(cfg, ws_s, "zebramarker");
        assert_eq!(all["notes"].as_array().unwrap().len(), 1, "{all}");
        assert_eq!((all["truncated"].as_bool(), all["timeLimited"].as_bool()), (Some(false), Some(false)), "{all}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn q27_the_empty_heading_of_a_new_note_does_not_swallow_the_typed_title() {
        // "+ 새 노트" 가 본문을 `# \n\n` 로 채워 둔다 — 제목을 입력해도 빈 제목 줄이 그대로 저장되던 것.
        assert_eq!(note_body("My Note", "# \n\nhello"), "# My Note\n\nhello\n");
        assert_eq!(note_body("My Note", "# \n\n"), "# My Note\n\n\n");
        assert_eq!(note_body("My Note", "#"), "# My Note\n\n\n");
        // 쓴 제목 줄·머리말은 손대지 않는다.
        assert_eq!(note_body("My Note", "# Own\n\nx"), "# Own\n\nx");
        assert_eq!(note_body("My Note", "---\ntags: a\n---\nx"), "---\ntags: a\n---\nx");
        assert_eq!(note_body("", "plain"), "plain");
        // 제목이 없으면 빈 제목 줄만 걷어 낸다.
        assert_eq!(note_body("", "# \n\nbody"), "body");
    }

    /// 49차 BUG-054: 페이지가 대신하는 예전 노트는 창에서도 항목의 제목 · 태그로 보이고 찾아진다.
    #[test]
    fn a_page_that_replaces_an_old_note_is_listed_and_found_by_the_notes_title_and_tags() {
        let (base, ws, cfg) = brain_tmp("adopted");
        let (cfg, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        std::fs::write(cfg, "{}").unwrap();
        let mut old = connect_engine::brain::BrainVault::new(&ws);
        let id = old.write("납품 일정", &["logistics".to_string()], "배송은 3일.");
        let pages = default_vault_root(ws_s).join("concepts");
        std::fs::create_dir_all(&pages).unwrap();
        let page = format!("---\ntags: []\n---\n\n> Entity referenced by compiled concept pages.\n\n## 출처 (Provenance)\n\n- 배송 기간 (raw {id})\n\n배송은 3일.");
        std::fs::write(pages.join("배송-기간.md"), page).unwrap();
        for query in ["", "logistics", "납품"] {
            let listed = brain_notes_view(cfg, ws_s, query);
            let notes = listed["notes"].as_array().unwrap();
            assert_eq!(notes.len(), 1, "{query}: {listed}");
            assert_eq!((notes[0]["relPath"].as_str(), notes[0]["title"].as_str()), (Some("concepts/배송-기간.md"), Some("납품 일정")), "{query}: {listed}");
            assert_eq!(notes[0]["tags"], json!(["logistics"]));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-055: 볼트 경로를 정한 뒤에도 기본 폴더의 노트가 목록에 남고, 그 자리에서 읽고 고친다.
    #[test]
    fn notes_left_in_the_default_folder_are_listed_read_and_saved_there() {
        let (base, ws, cfg) = brain_tmp("fallback");
        let (cfg, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        let vault = base.join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let fallback = default_vault_root(ws_s);
        std::fs::create_dir_all(fallback.join("concepts")).unwrap();
        std::fs::write(fallback.join("concepts/old.md"), "# old note\n\ngammaword\n").unwrap();
        std::fs::write(cfg, json!({ "secondBrain": { "path": vault.to_string_lossy() } }).to_string()).unwrap();
        let listed = brain_notes_view(cfg, ws_s, "gammaword");
        let rel = "default:concepts/old.md";
        assert_eq!(listed["notes"][0]["relPath"], rel, "{listed}");
        assert!(brain_read_note(cfg, ws_s, rel).unwrap()["content"].as_str().unwrap().contains("gammaword"));
        assert_eq!(brain_save_note(cfg, ws_s, rel, "old note", "# old note\n\nedited").unwrap()["relPath"], rel);
        assert!(std::fs::read_to_string(fallback.join("concepts/old.md")).unwrap().contains("edited"));
        assert!(std::fs::read_dir(&vault).unwrap().next().is_none(), "nothing is moved");
        // 이름 바꾸기 · 다시 만들기 · 바뀜 확인 · 지우기도 그 폴더 안에서 한다.
        std::fs::write(fallback.join("concepts/other.md"), "see [[old]]\n").unwrap();
        let renamed = brain_rename_note(cfg, ws_s, rel, "default:concepts/new").unwrap();
        assert_eq!((renamed["relPath"].as_str(), renamed["linked"].as_u64()), (Some("default:concepts/new.md"), Some(1)));
        assert_eq!(retitle("# old\n", rel, "default:concepts/new.md"), "# new\n");
        let created = brain_create_named_note(cfg, ws_s, rel, "concepts/third", "# old\n\ntext").unwrap();
        assert_eq!((created["relPath"].as_str(), created["content"].as_str()), (Some("default:concepts/third.md"), Some("# third\n\ntext")));
        assert_eq!(brain_note_changed(cfg, ws_s, "default:concepts/third.md", "# third\n\ntext").unwrap(), None);
        for bad in [".", "..", " . ", "concepts/.", "concepts/"] {
            assert!(brain_create_named_note(cfg, ws_s, rel, bad, "x").is_err(), "{bad}");
        }
        std::fs::write(fallback.join("concepts/third.md"), b"\xff\xfe").unwrap();
        assert!(brain_note_changed(cfg, ws_s, "default:concepts/third.md", "x").is_err(), "an unreadable note is not a deleted one");
        brain_delete_note(cfg, ws_s, "default:concepts/new.md").unwrap();
        assert!(!fallback.join("concepts/new.md").exists() && std::fs::read_dir(&vault).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 지운 노트의 다른 사본(예전 `vault.json` 항목 · 낡아 감춰 둔 페이지)이 목록에 대신 나타나지 않는다.
    #[test]
    fn deleting_or_renaming_a_note_does_not_bring_back_its_other_copy() {
        let (base, ws, cfg) = brain_tmp("pairs");
        let (cfg, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        std::fs::write(cfg, "{}").unwrap();
        let pages = default_vault_root(ws_s).join("concepts");
        std::fs::create_dir_all(&pages).unwrap();
        let listed = || {
            let view = brain_notes_view(cfg, ws_s, "");
            view["notes"].as_array().unwrap().iter().map(|n| n["relPath"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let mut old = connect_engine::brain::BrainVault::new(&ws);
        let mark = "> Entity referenced by compiled concept pages.\n\n";
        // 출처 줄에 항목의 id 가 있는 페이지는 이름을 바꿔도 짝이고, 없는 페이지(제목으로 짝을 찾는다)는 짝을 잃는다.
        let sourced = old.write("배송", &[], "배송은 3일.");
        old.write("반품", &[], "반품은 7일.");
        std::fs::write(pages.join("배송.md"), format!("{mark}- 배송 (raw {sourced})\n\n배송은 3일.")).unwrap();
        std::fs::write(pages.join("반품.md"), format!("{mark}- 반품 (raw 반품)\n\n반품은 7일.")).unwrap();
        assert_eq!(listed().len(), 2, "{:?}", listed());
        brain_rename_note(cfg, ws_s, "concepts/반품.md", "concepts/환불").unwrap();
        let mut after = listed();
        after.sort();
        assert_eq!(after, ["concepts/배송.md", "concepts/환불.md"]);
        for note in after {
            brain_delete_note(cfg, ws_s, &note).unwrap();
        }
        assert_eq!(listed(), Vec::<String>::new());
        // 항목이 더 새것이면 감춰 둔 낡은 페이지도 함께 지운다.
        let mut old = connect_engine::brain::BrainVault::load(&ws);
        let id = old.write("규칙", &[], "새 글");
        std::fs::write(pages.join("규칙.md"), format!("{mark}- 규칙 (raw {id})\n\n옛 글")).unwrap();
        assert_eq!(listed(), [format!("vault:{id}")]);
        brain_delete_note(cfg, ws_s, &format!("vault:{id}")).unwrap();
        assert_eq!(listed(), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dl11_brain_save_note_vault_path_updates_the_original_note_in_place() {
        // DL-11(코드감사 2026-12-01): `vault:<id>` 경로를 모르는 채 저장하면 `:` 가
        // 금지 문자라 `vault-<id>.md` 라는 별도 파일을 새로 만들고, 사용자가 실제로
        // 고치고 있던 원본 vault 노트는 전혀 안 바뀐 채 남았다.
        let dir = std::env::temp_dir().join(format!("connect-brain-vault-save-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let mut vault = connect_engine::brain::BrainVault::new(&ws);
        let id = vault.write("Old Title", &["tag1".to_string()], "old body");
        let rel = format!("vault:{id}");
        let saved = brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), &rel, "New Title", "new body").unwrap();
        assert_eq!(saved["kind"], "vault");
        let reloaded = connect_engine::brain::BrainVault::load(&ws);
        let note = reloaded.get(&id).expect("original vault note must still exist under the same id");
        assert_eq!(note.title, "New Title");
        assert_eq!(note.body, "new body");
        assert_eq!(note.tags, vec!["tag1".to_string()], "tags not exposed by the save form must be preserved");
        // 잘못된 "vault-<id>.md" 파일이 따로 생기지 않았는지 확인한다.
        let stray = connect_engine::storage::root(&ws).join("brain").join(format!("vault-{id}.md"));
        assert!(!stray.exists(), "no stray vault-<id>.md file must be created");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dl11_brain_save_note_does_not_silently_clobber_an_existing_note_with_the_same_title() {
        // DL-11(코드감사 2026-12-01): "+ 새 노트" 저장은 명시적 경로가 없어 제목만으로
        // 파일명을 만든다 — 같은 제목으로 두 번째 노트를 저장하면 경고 없이 첫 번째
        // 파일을 덮어썼다.
        let dir = std::env::temp_dir().join(format!("connect-brain-dup-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let first = brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), "", "Same Title", "first body").unwrap();
        let second = brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), "", "Same Title", "second body").unwrap();
        assert_ne!(first["relPath"], second["relPath"], "a duplicate title must not silently overwrite the first file");
        let brain_dir = connect_engine::storage::root(&ws).join("brain");
        let first_content = std::fs::read_to_string(brain_dir.join(first["relPath"].as_str().unwrap())).unwrap();
        assert!(first_content.contains("first body"), "the first note must survive the second save: {first_content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dl01_mcp_save_server_edit_preserves_env_headers_not_in_the_form() {
        // DL-01(코드감사 2026-12-01): 수정 전에는 7개 필드만으로 새 객체를 만들어 밀어 넣어
        // 대시보드 폼이 다루지 않는 env/headers/cwd/label 이 매 저장마다 무경고로 사라졌다.
        let dir = std::env::temp_dir().join(format!("connect-mcp-save-preserve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(
            &cfg,
            json!({
                "integrations": { "mcp": { "servers": [
                    {
                        "id": "srv-a", "name": "srv-a", "transport": "stdio", "command": "node",
                        "args": [], "enabled": true,
                        "env": { "GITHUB_TOKEN": "real-secret" },
                        "headers": [["Authorization", "Bearer real-secret"]],
                        "cwd": "d:/work", "label": "My Server"
                    }
                ] } }
            })
            .to_string(),
        )
        .unwrap();
        let cfg_s = cfg.to_str().unwrap();
        // 대시보드 "수정" 저장 — 폼은 7개 필드만 보낸다(env/headers/cwd/label 모름).
        let edit = json!({
            "name": "srv-a", "originalName": "srv-a", "transport": "stdio",
            "command": "node", "args": ["--inspect"], "enabled": false,
        });
        let result = mcp_save_server(cfg_s, &edit).unwrap();
        let saved_cfg = read_cfg(cfg_s);
        let srv = &saved_cfg["integrations"]["mcp"]["servers"][0];
        assert_eq!(srv["command"], "node");
        assert_eq!(srv["args"][0], "--inspect", "{srv}");
        assert_eq!(srv["enabled"], false, "{srv}");
        assert_eq!(srv["env"]["GITHUB_TOKEN"], "real-secret", "env 는 폼이 안 보냈으니 보존돼야 함: {srv}");
        assert_eq!(srv["headers"][0][1], "Bearer real-secret", "{srv}");
        assert_eq!(srv["cwd"], "d:/work", "{srv}");
        assert_eq!(srv["label"], "My Server", "{srv}");
        let _ = result;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r14_mcp_rejects_empty_and_duplicate_server_names() {
        let dir = std::env::temp_dir().join(format!("connect-mcp-dup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let cfg_s = cfg.to_str().unwrap();

        let err_empty = mcp_save_server(cfg_s, &json!({
            "name": "   ",
            "transport": "stdio",
            "command": "node"
        }));
        assert!(err_empty.is_err(), "empty MCP name must fail");

        let ok_first = mcp_save_server(cfg_s, &json!({
            "name": "MyServer",
            "transport": "stdio",
            "command": "node"
        }));
        assert!(ok_first.is_ok());

        let err_dup = mcp_save_server(cfg_s, &json!({
            "name": "myserver",
            "transport": "stdio",
            "command": "npx"
        }));
        assert!(err_dup.is_err(), "case-insensitive duplicate MCP name must fail");

        let ok_edit = mcp_save_server(cfg_s, &json!({
            "name": "MyServer",
            "originalName": "MyServer",
            "transport": "stdio",
            "command": "python"
        }));
        assert!(ok_edit.is_ok(), "editing existing server with matching originalName must succeed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn brain_tmp(tag: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("connect-brain-{tag}-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        (dir, ws, cfg)
    }

    /// RD5-1 — 머리말이 있는 노트를 저장해도 `---` 가 파일의 첫 줄로 남아야 한다.
    #[test]
    fn rd5_1_saving_a_frontmatter_note_keeps_the_frontmatter_first() {
        let (dir, ws, cfg) = brain_tmp("rd5-1");
        let content = "---\ntags: [x]\n---\nObsidian note body\nadded line\n";
        brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), "obs.md", "obs", content).unwrap();
        let saved = std::fs::read_to_string(connect_engine::storage::root(&ws).join("brain").join("obs.md")).unwrap();
        assert!(saved.starts_with("---\ntags: [x]\n---\n"), "frontmatter must stay the first lines: {saved:?}");
        assert!(!saved.contains("# obs"), "no heading may be inserted: {saved:?}");
        assert_eq!(saved, content);

        // CRLF 머리말도 같다.
        let crlf = "---\r\ntags: [y]\r\n---\r\nbody\r\n";
        brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), "crlf.md", "crlf", crlf).unwrap();
        let saved = std::fs::read_to_string(connect_engine::storage::root(&ws).join("brain").join("crlf.md")).unwrap();
        assert_eq!(saved, crlf);

        // 머리말 없는 노트는 예전처럼 제목 줄을 붙인다.
        brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), "plain.md", "plain", "just body").unwrap();
        let saved = std::fs::read_to_string(connect_engine::storage::root(&ws).join("brain").join("plain.md")).unwrap();
        assert!(saved.starts_with("# plain\n\n"), "{saved:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RD5-2 — 경로 표식(`vault:<id>`)이나 빈 제목이 와도 vault 노트의 원래 제목은 남는다.
    #[test]
    fn rd5_2_saving_a_vault_note_keeps_its_real_title() {
        let (dir, ws, cfg) = brain_tmp("rd5-2");
        let mut vault = connect_engine::brain::BrainVault::new(&ws);
        let id = vault.write("Alpha concept", &[], "old body");
        let rel = format!("vault:{id}");
        for sent_title in [rel.as_str(), "", "   "] {
            brain_save_note(cfg.to_str().unwrap(), ws.to_str().unwrap(), &rel, sent_title, "edited body").unwrap();
            let note = connect_engine::brain::BrainVault::load(&ws).get(&id).cloned().unwrap();
            assert_eq!(note.title, "Alpha concept", "title sent as {sent_title:?} must not replace the real title");
            assert_eq!(note.body, "edited body");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RD5-5 — 깊은 폴더(7단계)의 노트도 목록 · 검색에 나오고, 상한에 걸리면 `truncated` 로 알린다.
    #[test]
    fn rd5_5_deeply_nested_notes_are_listed_and_limits_are_reported() {
        let (dir, ws, cfg) = brain_tmp("rd5-5");
        let root = connect_engine::storage::root(&ws).join("brain");
        let deep = root.join("a/b/c/d/e/f/g");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("deep.md"), "zebramarker deep\n").unwrap();
        std::fs::write(root.join("a/b/c/d/shallow.md"), "zebramarker shallow\n").unwrap();
        let view = brain_notes_view(cfg.to_str().unwrap(), ws.to_str().unwrap(), "zebramarker");
        let rels: Vec<&str> = view["notes"].as_array().unwrap().iter().filter_map(|n| n["relPath"].as_str()).collect();
        assert!(rels.contains(&"a/b/c/d/e/f/g/deep.md"), "{rels:?}");
        assert!(rels.contains(&"a/b/c/d/shallow.md"), "{rels:?}");
        assert_eq!(view["truncated"], false);

        // 깊이 상한을 넘는 폴더가 있으면 말없이 빼지 않고 알린다.
        let mut too_deep = root.clone();
        for i in 0..=BRAIN_SCAN_MAX_DEPTH {
            too_deep = too_deep.join(format!("l{i}"));
        }
        std::fs::create_dir_all(&too_deep).unwrap();
        std::fs::write(too_deep.join("hidden.md"), "zebramarker hidden\n").unwrap();
        let view = brain_notes_view(cfg.to_str().unwrap(), ws.to_str().unwrap(), "zebramarker");
        assert_eq!(view["truncated"], true, "{view}");
        assert_eq!(view["depthLimited"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 노트 시험의 설정 파일·작업 공간·볼트.
    fn note_vault(tag: &str) -> (std::path::PathBuf, String, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("connect-note-{tag}-{}", uuid::Uuid::new_v4()));
        let vault = dir.join("vault");
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        std::fs::create_dir_all(&vault).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, json!({ "secondBrain": { "path": vault.to_str().unwrap() } }).to_string()).unwrap();
        (dir.clone(), cfg.to_string_lossy().into_owned(), dir.join("ws").to_string_lossy().into_owned(), vault)
    }

    /// 있는 노트를 저장하면 고친 줄만 바뀐다 — 줄 끝·BOM 은 그대로고 제목 줄이 생기지 않는다.
    #[test]
    fn saving_a_note_changes_only_what_was_edited() {
        let (dir, cfg, ws, vault) = note_vault("format");
        let file = vault.join("n.md");
        for original in ["\u{feff}first\r\nsecond\r\nthird\r\n", "first\nsecond\nthird", "a\r\nb\nc\r\n"] {
            std::fs::write(&file, original).unwrap();
            let opened = brain_read_note(&cfg, &ws, "n.md").unwrap()["content"].as_str().unwrap().to_string();
            assert!(!opened.starts_with('\u{feff}'));
            // 편집 칸은 줄 끝을 LF 로 돌려준다.
            let shown = opened.replace("\r\n", "\n");
            brain_save_note(&cfg, &ws, "n.md", "n", &shown).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        }
        std::fs::write(&file, "\u{feff}first\r\nsecond\r\n").unwrap();
        brain_save_note(&cfg, &ws, "n.md", "n", "first\nchanged\nadded\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "\u{feff}first\r\nchanged\r\nadded\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 연 뒤에 다른 프로그램이 바꾸거나 지운 노트는 "바뀌었다" 고 답한다 — 시각이 아니라 내용을 견준다.
    #[test]
    fn a_note_changed_or_removed_after_opening_is_noticed() {
        let (dir, cfg, ws, vault) = note_vault("conflict");
        std::fs::write(vault.join("n.md"), "one\r\n").unwrap();
        assert_eq!(brain_note_changed(&cfg, &ws, "n.md", "one\n"), Ok(None));
        std::fs::write(vault.join("n.md"), "two\n").unwrap();
        assert_eq!(brain_note_changed(&cfg, &ws, "n.md", "one\n"), Ok(Some(Some("two\n".to_string()))));
        std::fs::remove_file(vault.join("n.md")).unwrap();
        assert_eq!(brain_note_changed(&cfg, &ws, "n.md", "one\n"), Ok(Some(None)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notes_can_be_renamed_and_deleted() {
        let (dir, cfg, ws, vault) = note_vault("manage");
        std::fs::write(vault.join("old.md"), "# old\nbody\n").unwrap();
        std::fs::write(vault.join("other.md"), "see [[old]]\n").unwrap();
        assert!(brain_rename_note(&cfg, &ws, "old.md", "other").is_err(), "an existing note is not replaced");
        assert!(brain_rename_note(&cfg, &ws, "old.md", "../out").is_err());
        let renamed = brain_rename_note(&cfg, &ws, "old.md", "new").unwrap();
        assert_eq!((&renamed["relPath"], &renamed["linked"]), (&json!("new.md"), &json!(1)));
        assert!(vault.join("new.md").is_file() && !vault.join("old.md").exists());
        // 목록이 보이지 않는 이름으로는 바뀌지 않는다.
        for (typed, saved) in [("list.txt", "list.txt.md"), ("list.markdown", "list.markdown.md"), ("list.MD", "list.MD"), ("new", "new.md")] {
            let from = brain_notes_view(&cfg, &ws, "body")["notes"][0]["relPath"].as_str().unwrap().to_string();
            let renamed = brain_rename_note(&cfg, &ws, &from, typed).unwrap();
            assert_eq!(renamed["relPath"], saved, "{typed}");
            assert_eq!(brain_notes_view(&cfg, &ws, "body")["notes"][0]["relPath"], saved, "{typed}");
        }
        for hidden in [".new", ".md", "sub/.new", ".sub/new", ".new.md"] {
            assert!(brain_rename_note(&cfg, &ws, "new.md", hidden).is_err(), "{hidden}");
            assert!(brain_create_named_note(&cfg, &ws, "new.md", hidden, "x").is_err(), "{hidden}");
        }
        assert!(vault.join("new.md").is_file());
        assert_eq!(retitle("# old\nbody\n", "old.md", "new.md"), "# new\nbody\n");
        assert_eq!(retitle("# My title\n", "old.md", "new.md"), "# My title\n");
        brain_delete_note(&cfg, &ws, "new.md").unwrap();
        assert!(!vault.join("new.md").exists() && vault.join("other.md").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

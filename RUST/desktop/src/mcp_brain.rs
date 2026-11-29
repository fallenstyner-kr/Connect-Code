//! MCP 서버 관리 대시보드(C-1) · Second Brain 노트 브라우저(C-3) ·
//! 실행 이력 분석(C-5) · 작업표시줄 OS 알림(D-3).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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

pub fn mcp_view(config_file: &str) -> Value {
    mcp_view_with_workspace(config_file, None)
}

pub fn mcp_view_with_workspace(config_file: &str, workspace: Option<&str>) -> Value {
    let cfg = read_cfg(config_file);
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
        .map(|s| {
            let name = s["name"]
                .as_str()
                .or_else(|| s["id"].as_str())
                .unwrap_or("")
                .to_string();
            seen_names.insert(name.to_lowercase());
            let transport = s["transport"].as_str().unwrap_or("stdio");
            let srv_enabled = s["enabled"].as_bool().unwrap_or(true);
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
        let include_global = connect_engine::claude_compat::auto_load_global_claude_plugins(&cfg);
        for entry in connect_engine::claude_compat::discover_claude_mcp_servers_scoped(
            Path::new(ws),
            None,
            include_global,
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

pub fn mcp_save_server(config_file: &str, m: &Value) -> Result<Value, String> {
    let name = m["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        return Err("MCP 서버 이름을 입력하세요.".to_string());
    }
    let transport = m["transport"].as_str().unwrap_or("stdio").trim();
    if !matches!(transport, "stdio" | "http") {
        return Err(format!("지원하지 않는 전송 방식입니다: {transport}"));
    }
    let command = m["command"].as_str().unwrap_or("").trim();
    let url = m["url"].as_str().unwrap_or("").trim();
    if transport == "stdio" && command.is_empty() {
        return Err("stdio 방식은 실행 명령(command)을 입력해야 합니다.".to_string());
    }
    if transport == "http" && !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("http 방식은 http:// 또는 https:// 로 시작하는 URL 을 입력해야 합니다.".to_string());
    }
    let args: Vec<String> = if let Some(a) = m["args"].as_array() {
        a.iter().filter_map(|v| v.as_str().map(String::from)).collect()
    } else if let Some(s) = m["argsText"].as_str() {
        parse_args_text(s)
    } else {
        Vec::new()
    };
    let enabled = m["enabled"].as_bool().unwrap_or(true);
    let timeout_ms = m["requestTimeoutMs"].as_u64();

    let mut cfg = read_cfg(config_file);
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
        return Err(format!(
            "이미 같은 이름의 MCP 서버가 존재합니다: '{name}'. 다른 이름을 입력하거나 기존 서버를 수정하세요."
        ));
    }
    servers.retain(|s| {
        let n = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("").trim();
        let remove_orig = !orig.is_empty() && n.eq_ignore_ascii_case(orig);
        let remove_dup = overwrite && n.eq_ignore_ascii_case(name);
        !(remove_orig || remove_dup)
    });
    let mut entry = json!({
        "id": name,
        "name": name,
        "transport": transport,
        "command": command,
        "args": args,
        "url": url,
        "enabled": enabled,
    });
    if let Some(t) = timeout_ms {
        entry["requestTimeoutMs"] = json!(t);
    }
    servers.push(entry);
    cfg["integrations"]["mcp"]["servers"] = Value::Array(servers);
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(mcp_view(config_file))
}

pub fn mcp_toggle_server(config_file: &str, name: &str, enabled: bool) -> Result<Value, String> {
    let mut cfg = read_cfg(config_file);
    if let Some(servers) = cfg["integrations"]["mcp"]["servers"].as_array_mut() {
        for s in servers.iter_mut() {
            let n = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("");
            if n == name {
                s["enabled"] = json!(enabled);
            }
        }
    }
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(mcp_view(config_file))
}

pub fn mcp_set_global_enabled(config_file: &str, enabled: bool) -> Result<Value, String> {
    let mut cfg = read_cfg(config_file);
    if !cfg["integrations"].is_object() {
        cfg["integrations"] = json!({});
    }
    if !cfg["integrations"]["mcp"].is_object() {
        cfg["integrations"]["mcp"] = json!({});
    }
    cfg["integrations"]["mcp"]["enabled"] = json!(enabled);
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(mcp_view(config_file))
}

pub fn mcp_delete_server(config_file: &str, name: &str) -> Result<Value, String> {
    let mut cfg = read_cfg(config_file);
    if let Some(servers) = cfg["integrations"]["mcp"]["servers"].as_array_mut() {
        servers.retain(|s| {
            let n = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("");
            n != name
        });
    }
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(mcp_view(config_file))
}

/// 지정한 MCP 서버에 실제로 연결(`McpManager::connect`)하여 도구 목록을 조회한 뒤 종료한다.
/// Claude Code 호환 계층(`.mcp.json`, `~/.claude.json`, 플러그인/등록 애드온)의 MCP 서버도 함께 지원한다.
pub fn mcp_test_server(config_file: &str, workspace: &str, name: &str) -> Value {
    let mut cfg = read_cfg(config_file);
    // 비활성(enabled: false) 상태의 서버도 연결 테스트 시에는 임시로 활성 복사본에서 프로브할 수 있게 허용한다.
    let mut found_in_cfg = false;
    if let Some(servers) = cfg["integrations"]["mcp"]["servers"].as_array_mut() {
        for s in servers.iter_mut() {
            let n = s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or("");
            if n == name {
                found_in_cfg = true;
                s["enabled"] = json!(true);
            }
        }
    }
    if found_in_cfg {
        if !cfg["integrations"]["mcp"].is_object() {
            cfg["integrations"]["mcp"] = json!({});
        }
        cfg["integrations"]["mcp"]["enabled"] = json!(true);
    }
    let mut mgr = connect_engine::mcp::McpManager::from_settings_and_workspace(&cfg, Path::new(workspace));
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
            "error": format!("{e:?}"),
            "toolCount": 0,
            "tools": [],
        }),
    };
    mgr.close_all();
    out
}

// ── C-3: Second Brain 노트 브라우저 ──────────────────────────────────────────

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
        Path::new(workspace).join(".connect-code").join("brain")
    }
}

pub fn brain_notes_view(config_file: &str, workspace: &str, query: &str) -> Value {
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
    let mut notes = Vec::new();

    // 1) 볼트 디렉터리의 Markdown(.md) 노트 스캔
    if root.is_dir() {
        fn scan_md(root: &Path, dir: &Path, depth: usize, q: &str, out: &mut Vec<Value>) {
            if depth > 4 || out.len() >= 200 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
            for entry in entries {
                if out.len() >= 200 {
                    break;
                }
                let p = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() {
                    scan_md(root, &p, depth + 1, q, out);
                } else if ft.is_file() && name.to_lowercase().ends_with(".md") {
                    let content = std::fs::read_to_string(&p).unwrap_or_default();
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
                    let excerpt: String = content
                        .lines()
                        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(140)
                        .collect();
                    out.push(json!({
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
        scan_md(&root, &root, 0, &q, &mut notes);
    }

    // 2) 작업공간 BrainVault(vault.json) 개념 노트도 함께 포함
    let vault = connect_engine::brain::BrainVault::load(Path::new(workspace));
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
    })
}

pub fn brain_read_note(config_file: &str, workspace: &str, rel_path: &str) -> Result<Value, String> {
    if let Some(vid) = rel_path.strip_prefix("vault:") {
        let vault = connect_engine::brain::BrainVault::load(Path::new(workspace));
        let Some(note) = vault.get(vid) else {
            return Err(format!("노트를 찾을 수 없습니다: {vid}"));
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
    let root = resolve_vault_root(config_file, workspace);
    let canon_root = std::fs::canonicalize(&root)
        .map_err(|_| format!("볼트 폴더를 찾을 수 없습니다: {}", root.display()))?;
    let target = canon_root.join(rel_path.trim_start_matches(['/', '\\']));
    let canon = std::fs::canonicalize(&target)
        .map_err(|_| format!("노트 파일을 찾을 수 없습니다: {rel_path}"))?;
    if !canon.starts_with(&canon_root) {
        return Err("볼트 폴더 밖의 파일은 읽을 수 없습니다.".to_string());
    }
    let content = std::fs::read_to_string(&canon).map_err(|e| e.to_string())?;
    Ok(json!({
        "ok": true,
        "kind": "markdown",
        "relPath": rel_path,
        "path": canon.to_string_lossy(),
        "content": content,
    }))
}

pub fn brain_save_note(
    config_file: &str,
    workspace: &str,
    rel_path: &str,
    title: &str,
    content: &str,
) -> Result<Value, String> {
    let root = resolve_vault_root(config_file, workspace);
    std::fs::create_dir_all(&root).map_err(|e| format!("볼트 폴더 생성 실패: {e}"))?;
    let rel_clean = rel_path.trim();
    if rel_clean.contains("..") {
        return Err("상위 경로(..)는 허용되지 않습니다.".to_string());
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
            .trim_matches(['-', ' ', '.'])
            .to_string()
    };
    let filename = if rel_clean.is_empty() {
        let base = sanitize_name(title);
        let stem = if base.is_empty() {
            format!("note-{}", connect_engine::session::epoch_secs())
        } else {
            base
        };
        if stem.to_lowercase().ends_with(".md") {
            stem
        } else {
            format!("{stem}.md")
        }
    } else {
        let safe_rel = sanitize_name(rel_clean).replace('\\', "/");
        let stem = if safe_rel.is_empty() {
            format!("note-{}", connect_engine::session::epoch_secs())
        } else {
            safe_rel
        };
        if stem.to_lowercase().ends_with(".md") {
            stem
        } else {
            format!("{stem}.md")
        }
    };
    let target = root.join(filename.trim_start_matches(['/', '\\']));
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = if !title.trim().is_empty() && !content.trim_start().starts_with("# ") {
        format!("# {}\n\n{}\n", title.trim(), content.trim_end())
    } else {
        content.to_string()
    };
    std::fs::write(&target, body.as_bytes()).map_err(|e| format!("노트 저장 실패: {e}"))?;
    let clean_target = crate::workspace_ops::strip_verbatim_prefix(&target);
    Ok(json!({
        "ok": true,
        "relPath": filename.replace('\\', "/"),
        "path": clean_target.to_string_lossy(),
    }))
}

// ── C-5: 실행 이력 대시보드 (`LOG/run-history.jsonl`) ─────────────────────────

pub fn run_history_view(workspace: &str, limit: usize) -> Value {
    let ws_path = Path::new(workspace);
    let primary = connect_engine::exec_log::resolve_logs_dir(ws_path).join("run-history.jsonl");
    let legacy = ws_path.join("LOG").join("run-history.jsonl");
    let log_file = if primary.exists() { primary } else { legacy };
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
        .filter(|r| matches!(r["stop_reason"].as_str(), Some("end_turn" | "stop" | "completed" | "")))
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
        assert!(ws.join(".connect-code").join("brain").join("qa-korean-note.md").is_file());
        let saved_kor = brain_save_note(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            "",
            "아키텍처 노트",
            "내용",
        ).unwrap();
        assert_eq!(saved_kor["relPath"], "아키텍처 노트.md");
        assert!(ws.join(".connect-code").join("brain").join("아키텍처 노트.md").is_file());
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
}

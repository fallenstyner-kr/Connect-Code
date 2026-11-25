//! 세션 · 데이터 경로 — 사용자 공유 폴더(`<USERPROFILE>/Connect Code`) 기준.
//!
//! 데이터 루트: `CONNECT_CODE_DATA_DIR`(절대 경로) → `USERPROFILE`/`HOME` 아래 `Connect Code` → 임시 폴더.
//! 루트 아래:
//! - `config.json` · `.env` · `secrets.json` · `agents_config.json`
//! - `logs/` (실행 로그 · 실행 이력 `run-history.jsonl` · 트레이스 · 알림 로그)
//! - `workspaces/<slug>-<key>/session.json` · `sessions/latest-<key>.json`

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const DATA_DIR_VAR: &str = "CONNECT_CODE_DATA_DIR";
pub const LOG_DIR_VAR: &str = "CONNECT_CODE_LOG_DIR";
const DATA_FOLDER: &str = "Connect Code";
const LEGACY_DATA_FOLDER: &str = ".connect-code";

/// 데이터 루트. 디스크를 건드리지 않는다(원본과 같은 동기 probe 금지).
pub fn data_root() -> PathBuf {
    if let Ok(v) = std::env::var(DATA_DIR_VAR) {
        let v = v.trim();
        if !v.is_empty() && Path::new(v).is_absolute() {
            return PathBuf::from(v);
        }
    }
    if let Some(home) = home_dir() {
        return home.join(DATA_FOLDER);
    }
    std::env::temp_dir().join("connect-code-volatile")
}

/// 이전 버전 호환용 레거시 사용자 폴더(`%USERPROFILE%\.connect-code`).
pub fn legacy_data_root() -> Option<PathBuf> {
    home_dir().map(|h| h.join(LEGACY_DATA_FOLDER))
}

/// 모든 호스트가 공유하는 설정 파일 경로(`<data_root>/config.json`).
pub fn shared_config_path() -> PathBuf {
    data_root().join("config.json")
}

/// 모든 호스트가 공유하는 환경 변수 파일 경로(`<data_root>/.env`).
pub fn shared_env_path() -> PathBuf {
    data_root().join(".env")
}

/// 모든 호스트가 공유하는 시크릿 저장소 경로(`<data_root>/secrets.json`).
pub fn shared_secrets_path() -> PathBuf {
    data_root().join("secrets.json")
}

/// 모든 호스트가 공유하는 통합 로그 디렉터리(`CONNECT_CODE_LOG_DIR` 우선 → `<data_root>/logs`).
pub fn shared_logs_dir() -> PathBuf {
    if let Ok(v) = std::env::var(LOG_DIR_VAR) {
        let v = v.trim();
        if !v.is_empty() && Path::new(v).is_absolute() {
            return PathBuf::from(v);
        }
    }
    data_root().join("logs")
}

/// 사용자 공유 폴더(`<data_root>/{logs,workspaces}`, `.env` 템플릿)를 초기화하고,
/// `CONNECT_CODE_DATA_DIR` 미설정 시 레거시 `%APPDATA%/connect-code/` 의 설정/시크릿을 1회 비파괴 이관한다.
pub fn ensure_shared_home_layout() -> PathBuf {
    let root = data_root();
    let _ = std::fs::create_dir_all(&root);
    let _ = std::fs::create_dir_all(root.join("logs"));
    let _ = std::fs::create_dir_all(root.join("workspaces"));

    let env_path = root.join(".env");
    if !env_path.exists() {
        let template = concat!(
            "# Connect Code shared environment variables (CLI / Desktop / IDE)\n",
            "# Uncomment and edit values as needed. Process environment variables take precedence.\n",
            "# CONNECT_BASE_URL=http://127.0.0.1:8000/v1\n",
            "# CONNECT_MODEL=\n",
            "# CONNECT_MODE=auto\n",
            "# CONNECT_PERMISSION_MODE=workspaceWrite\n",
            "# CONNECT_API_KEY=\n",
        );
        let _ = std::fs::write(&env_path, template);
    }

    // 격리 데이터 루트 오버라이드가 없을 때만 레거시 APPDATA 설정을 1회 비파괴 복사한다.
    let has_override = std::env::var(DATA_DIR_VAR)
        .ok()
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    if !has_override {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let legacy_app = Path::new(&appdata).join("connect-code");
            let dst_cfg = root.join("config.json");
            let src_cfg = legacy_app.join("config.json");
            if !dst_cfg.exists() && src_cfg.is_file() {
                let _ = std::fs::copy(&src_cfg, &dst_cfg);
            }
            let dst_sec = root.join("secrets.json");
            let src_sec = legacy_app.join(".connect-code").join("secrets.json");
            if !dst_sec.exists() && src_sec.is_file() {
                let _ = std::fs::copy(&src_sec, &dst_sec);
            }
        }
    }

    root
}

fn home_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("USERPROFILE") {
        if !p.trim().is_empty() && Path::new(&p).is_absolute() {
            return Some(PathBuf::from(p));
        }
    }
    if let Ok(p) = std::env::var("HOME") {
        if !p.trim().is_empty() && Path::new(&p).is_absolute() {
            return Some(PathBuf::from(p));
        }
    }
    None
}

/// 작업공간 키 — 원본 `workspaceSessionKey`: 정규 경로 → 끝 구분자 제거 → 소문자 → sha256 앞 16 hex.
pub fn workspace_key(workspace_path: &str) -> String {
    let normalized = normalized_workspace_path(workspace_path);
    digest16(&normalized)
}

/// 정규화 — 원본 `NormalizedWorkspacePath`.
pub fn normalized_workspace_path(workspace_path: &str) -> String {
    let p = std::fs::canonicalize(workspace_path)
        .unwrap_or_else(|_| PathBuf::from(workspace_path));
    p.to_string_lossy().to_lowercase()
}

/// 폴더 이름 슬러그 — 원본 `WorkspaceSlug` 의 핵심(글자·숫자·`._-` 만, 최대 24자, 비면 `ws`).
pub fn workspace_slug(workspace_path: &str) -> String {
    let name = base_name(workspace_path);
    let mut slug = String::new();
    for c in name.chars().take(24) {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            slug.push(c);
        } else {
            slug.push('_');
        }
    }
    let slug = slug.trim_end_matches(['.', ' ']).to_string();
    if slug.is_empty() {
        "ws".to_string()
    } else {
        slug
    }
}

fn base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rsplit(['\\', '/']).next() {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => String::new(),
    }
}

/// 이 작업공간의 세션 파일 경로.
pub fn session_file_for(workspace: &Option<PathBuf>) -> PathBuf {
    let ws = workspace
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| data_root().join("no-solution").to_string_lossy().into_owned());
    let key = workspace_key(&ws);
    let slug = workspace_slug(&ws);
    data_root()
        .join("workspaces")
        .join(format!("{slug}-{key}"))
        .join("session.json")
}

/// `--session` 이 없으면 쓰는 기본 세션 파일.
///
/// `--cwd` 가 없으면 **현재 폴더**를 작업공간으로 본다. 예전에는 `no-solution`
/// 한 곳으로 떨어져서 모든 폴더가 세션 하나를 나눠 썼다 (QA BUG-003).
pub fn default_session_file(cwd: &Option<PathBuf>) -> PathBuf {
    session_file_for(&Some(effective_cwd(cwd)))
}

/// `--cwd` 가 없으면 현재 작업 디렉터리.
pub fn effective_cwd(cwd: &Option<PathBuf>) -> PathBuf {
    cwd.clone().unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// sha256 앞 16 hex — 원본 `Digest`.
pub fn digest16(value: &str) -> String {
    let mut h = Sha256::new();
    h.update(value.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(16);
    for b in out.iter().take(8) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// 재개 스냅샷 클라이언트 식별자 — 원본 `ClientInstanceFor`.
pub fn client_instance(workspace_root: &Option<PathBuf>) -> Option<String> {
    let root = workspace_root.as_ref()?;
    let normalized = normalized_workspace_path(&root.to_string_lossy());
    Some(format!("rust:{}", digest16(&normalized)))
}

// ---------------------------------------------------------------- 대화 전환 (ui-session · ui-sessions)
//
// 세션 파일은 `{ "active": "<id>", "conversations": [ { id, createdAt, updatedAt, messages } ] }`.
// `active` 가 없거나 가리키는 대화가 없으면 **마지막 대화**가 활성이다 (과거 판 파일과 호환).

use crate::storage::StorageAdapter;
use serde_json::{json, Value};

fn read_store(session_file: &Path) -> Value {
    // 어댑터 경유 (storage::StorageAdapter::read) — 파일 없거나 파싱 불가면 None,
    // 그 아래 기본값은 그대로 (과거 판 파일과 호환 규약).
    let v = crate::storage::JsonFile::at(session_file.to_path_buf())
        .read()
        .unwrap_or(Value::Null);
    if v.is_object() && v["conversations"].is_array() {
        v
    } else {
        json!({ "conversations": [] })
    }
}

fn write_store(session_file: &Path, v: &Value) -> std::io::Result<()> {
    crate::storage::JsonFile::at(session_file.to_path_buf()).write(v)
}

/// 활성 대화의 위치 — `active` id 가 가리키는 것, 없으면 마지막.
pub fn active_index(store: &Value) -> Option<usize> {
    let convs = store["conversations"].as_array()?;
    if convs.is_empty() {
        return None;
    }
    let by_id = store["active"]
        .as_str()
        .and_then(|id| convs.iter().position(|c| c["id"] == id));
    Some(by_id.unwrap_or(convs.len() - 1))
}

/// 화면에 그릴 글만 — 사용자 글과 비서의 답. system · 도구 원문 · 빈 글은 뺀다.
fn display_messages_of(conv: &Value) -> Vec<Value> {
    conv["messages"]
        .as_array()
        .map(|msgs| {
            msgs.iter()
                .filter_map(|m| {
                    let role = m["role"].as_str()?;
                    let text = m["content"].as_str()?.trim();
                    if text.is_empty() || !(role == "user" || role == "assistant") {
                        return None;
                    }
                    Some(json!({ "role": role, "content": text }))
                })
                .collect()
        })
        .unwrap_or_default()
}


/// 활성 대화의 추론 에코 캐시 — 원본 `Session.save` + `mergeReasoningEcho`.
/// 이번 턴 항목(scope·map)을 기존에 합쳐 규칙대로 다시 쓰고, 아무것도 남지 않으면
/// **필드를 지운다**. 경계·검증·마스크는 `reasoning_echo::read_reasoning_echo` 가 판정한다.
pub fn merge_reasoning_echo(
    session_file: &Path,
    scope: &str,
    entries: &[(String, String)],
) -> std::io::Result<usize> {
    let mut store = read_store(session_file);
    let Some(i) = active_index(&store) else {
        return Ok(0);
    };
    let conv = &mut store["conversations"][i];
    let messages = conv["messages"].as_array().cloned().unwrap_or_default();
    let mut merged: Vec<Value> = conv["reasoningEcho"].as_array().cloned().unwrap_or_default();
    merged.extend(
        entries
            .iter()
            .map(|(tool_call_id, text)| json!({ "scope": scope, "toolCallId": tool_call_id, "text": text })),
    );
    let kept = crate::reasoning_echo::read_reasoning_echo(&json!(merged), &messages);
    if kept.is_empty() {
        conv.as_object_mut().unwrap().remove("reasoningEcho");
    } else {
        conv["reasoningEcho"] = json!(kept
            .iter()
            .map(|r| json!({ "scope": r.scope, "toolCallId": r.tool_call_id, "text": r.text }))
            .collect::<Vec<_>>());
    }
    write_store(session_file, &store)?;
    Ok(kept.len())
}

/// 원본 저장소 미러 — 원본 확장(C#/TS)이 읽는 자리: `~/.connect-code/sessions/latest-<key>.json`, 레코드 최상위 `id`+`updatedAt` 필수 (asSessionSummary 가 그 두 필드 없는 항목을 조용히 제외 — 실측 왕복 "No sessions"). Rust 규약(session.json) 을 쓰고 **그 결과를 원본 자리에도** 쓴다 (C-5 완료 기준: 원본 확장이 Rust 엔진 세션을 목록에 띄우고 연다).
pub fn original_session_file(workspace: &str) -> PathBuf {
    data_root().join("sessions").join(format!("latest-{}.json", workspace_key(workspace)))
}

/// 세션 파일의 활성 대화 레코드를 원본 규약으로 복사 (C-5) — 경로·필드 둘 다 원본 기준.
pub fn mirror_to_original(session_file: &Path) -> std::io::Result<()> {
    mirror_to_original_for(session_file, None)
}

/// 작업공간 경로를 명시해 원본 규약(`sessions/latest-<key>.json`)으로 복사 (C-5).
pub fn mirror_to_original_for(session_file: &Path, workspace_root: Option<&Path>) -> std::io::Result<()> {
    let store = read_store(session_file);
    let Some(i) = active_index(&store) else {
        return Ok(()); // 미러할 대화가 없다
    };
    let conv = &store["conversations"][i];
    let (workspace_label, dest) = if let Some(ws) = workspace_root {
        let ws_str = ws.to_string_lossy().into_owned();
        let dest = original_session_file(&ws_str);
        (ws_str, dest)
    } else {
        let folder = session_file
            .parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        // `<slug>-<16hex>` 구조면 이미 계산된 workspace key 를 재사용한다 (이중 해싱 방지).
        let dest = match folder.rsplit_once('-') {
            Some((_, hex)) if hex.len() == 16 && hex.chars().all(|c| c.is_ascii_hexdigit()) => {
                data_root().join("sessions").join(format!("latest-{hex}.json"))
            }
            _ => original_session_file(&folder),
        };
        (folder, dest)
    };
    let record = json!({
        "id": conv["id"],
        "createdAt": conv.get("createdAt").cloned().unwrap_or(Value::Null),
        "updatedAt": conv.get("updatedAt").cloned().unwrap_or(Value::Null),
        "workspaceRoot": workspace_label,
        "messages": conv["messages"].clone(),
    });
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    crate::storage::JsonFile::at(dest).write(&record)
}

/// 활성 대화에 남은 캐시 항목 — 시작 시 프로바이더에 준다 (원본 `persistedReasoning`).
pub fn reasoning_echo_records(session_file: &Path) -> Vec<crate::reasoning_echo::EchoRecord> {
    let store = read_store(session_file);
    match active_index(&store) {
        Some(i) => {
            let conv = &store["conversations"][i];
            let messages = conv["messages"].as_array().cloned().unwrap_or_default();
            crate::reasoning_echo::read_reasoning_echo(&conv["reasoningEcho"], &messages)
        }
        None => Vec::new(),
    }
}

/// 단독 정제 — `merge_reasoning_echo(file, "", &empty)` 와 같다 (빈 맵이면 합칠 것이 없다).
pub fn prune_reasoning_echo(session_file: &Path) -> std::io::Result<usize> {
    merge_reasoning_echo(session_file, "", &[])
}

/// 활성 대화의 화면용 글 목록 — 원본 `restoreMessages` 의 `value`.
pub fn active_display_messages(session_file: &Path) -> Vec<Value> {
    let store = read_store(session_file);
    match active_index(&store) {
        Some(i) => display_messages_of(&store["conversations"][i]),
        None => Vec::new(),
    }
}

/// 새 대화를 연다 — 지금 대화는 목록에 남는다(보관). 지금 대화가 비어 있으면 그것을 그대로 쓴다
/// (빈 대화가 목록에 쌓이지 않게).
pub fn start_new_conversation(session_file: &Path) -> std::io::Result<String> {
    let mut store = read_store(session_file);
    if let Some(i) = active_index(&store) {
        let conv = &store["conversations"][i];
        if display_messages_of(conv).is_empty() {
            let id = conv["id"].as_str().unwrap_or("").to_string();
            if !id.is_empty() {
                store["active"] = json!(id);
                write_store(session_file, &store)?;
                return Ok(id);
            }
        }
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let now = epoch_secs().to_string();
    if let Some(convs) = store["conversations"].as_array_mut() {
        convs.push(json!({ "id": id, "createdAt": now, "updatedAt": now, "messages": [] }));
    }
    store["active"] = json!(id);
    write_store(session_file, &store)?;
    Ok(id)
}

/// 고른 대화를 활성으로 올린다. 그런 id 가 없으면 `false` (파일은 그대로).
pub fn activate_conversation(session_file: &Path, id: &str) -> std::io::Result<bool> {
    let mut store = read_store(session_file);
    let found = store["conversations"]
        .as_array()
        .map(|a| a.iter().any(|c| c["id"] == id))
        .unwrap_or(false);
    if !found {
        return Ok(false);
    }
    store["active"] = json!(id);
    write_store(session_file, &store)?;
    Ok(true)
}

/// 세션 목록 — 원본 `sessionList` 의 항목 모양(`id · title · updatedAt · messageCount · active`).
/// 최근 것이 위. 빈 대화는 활성일 때만 보인다.
/// 지금 대화(active) 의 id — 원본 세션 선택기가 전환 메시지를 그릴 때 쓴다.
pub fn active_conversation_id(session_file: &Path) -> Option<String> {
    let store = read_store(session_file);
    active_index(&store)
        .and_then(|i| store["conversations"][i]["id"].as_str().map(|s| s.to_string()))
}

/// 활성 대화의 제목 (원본 `sessionTitle(active)`).
pub fn active_conversation_title(session_file: &Path) -> Option<String> {
    let store = read_store(session_file);
    let i = active_index(&store)?;
    let c = &store["conversations"][i];
    let t = conversation_title(c);
    if t.is_empty() { None } else { Some(t) }
}

/// 대화 제목 계산 — 사용자 지정 `title` 필드가 있으면 최우선, 없으면 첫 사용자 글 앞 60자.
fn conversation_title(c: &Value) -> String {
    if let Some(custom) = c.get("title").and_then(|v| v.as_str()).map(|s| s.trim()) {
        if !custom.is_empty() {
            return custom.chars().take(120).collect();
        }
    }
    display_messages_of(c)
        .iter()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|s| s.chars().take(60).collect())
        .unwrap_or_default()
}

/// 대화 이름 바꾸기 (`ui-session rename <id> b64:<title>` — 원본 `store.renameById`).
pub fn rename_conversation(session_file: &Path, id: &str, new_title: &str) -> std::io::Result<bool> {
    let mut store = read_store(session_file);
    let Some(convs) = store["conversations"].as_array_mut() else {
        return Ok(false);
    };
    let Some(conv) = convs.iter_mut().find(|c| c["id"].as_str() == Some(id)) else {
        return Ok(false);
    };
    let trimmed = new_title.trim();
    if trimmed.is_empty() {
        if let Some(obj) = conv.as_object_mut() {
            obj.remove("title");
        }
    } else {
        conv["title"] = json!(trimmed);
    }
    write_store(session_file, &store)?;
    let _ = mirror_to_original(session_file);
    Ok(true)
}

/// 대화 삭제 (`ui-session delete <id>`). 삭제된 대화가 활성이었으면 다음 최신 대화로 자동 전환한다.
pub fn delete_conversation(session_file: &Path, id: &str) -> std::io::Result<bool> {
    let mut store = read_store(session_file);
    let was_active = store["active"].as_str() == Some(id);
    let Some(convs) = store["conversations"].as_array_mut() else {
        return Ok(false);
    };
    let before = convs.len();
    convs.retain(|c| c["id"].as_str() != Some(id));
    if convs.len() == before {
        return Ok(false);
    }
    if was_active {
        let next_id = convs
            .iter()
            .max_by_key(|c| {
                (
                    c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false) as u8,
                    epoch_field(c, "updatedAt").or_else(|| epoch_field(c, "createdAt")).unwrap_or(0),
                )
            })
            .and_then(|c| c["id"].as_str())
            .map(String::from);
        match next_id {
            Some(nid) => store["active"] = json!(nid),
            None => {
                if let Some(obj) = store.as_object_mut() {
                    obj.remove("active");
                }
            }
        }
    }
    write_store(session_file, &store)?;
    let _ = mirror_to_original(session_file);
    Ok(true)
}

/// 대화 상단 고정 토글 (`ui-session pin <id>`). 변경된 `pinned` 상태를 반환.
pub fn toggle_pin_conversation(session_file: &Path, id: &str) -> std::io::Result<Option<bool>> {
    let mut store = read_store(session_file);
    let Some(convs) = store["conversations"].as_array_mut() else {
        return Ok(None);
    };
    let Some(conv) = convs.iter_mut().find(|c| c["id"].as_str() == Some(id)) else {
        return Ok(None);
    };
    let next = !conv.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
    conv["pinned"] = json!(next);
    write_store(session_file, &store)?;
    Ok(Some(next))
}

/// 대화 제목 및 전체 메시지 본문 키워드 검색.
pub fn search_conversations(session_file: &Path, query: &str) -> Vec<Value> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return list_conversations(session_file);
    }
    let store = read_store(session_file);
    let active = active_index(&store);
    let Some(convs) = store["conversations"].as_array() else {
        return Vec::new();
    };
    let mut rows: Vec<(bool, u64, Value)> = Vec::new();
    for (i, c) in convs.iter().enumerate() {
        let shown = display_messages_of(c);
        let is_active = Some(i) == active;
        if shown.is_empty() && !is_active {
            continue;
        }
        let title = conversation_title(c);
        let title_hit = title.to_lowercase().contains(&q);
        let body_hit = shown.iter().find_map(|m| {
            let txt = m["content"].as_str()?;
            let lower = txt.to_lowercase();
            let pos = lower.find(&q)?;
            let char_idx = txt[..pos].chars().count();
            let start = char_idx.saturating_sub(24);
            let excerpt: String = txt.chars().skip(start).take(120).collect();
            Some(excerpt.split_whitespace().collect::<Vec<_>>().join(" "))
        });
        if !title_hit && body_hit.is_none() {
            continue;
        }
        let pinned = c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
        let updated = epoch_field(c, "updatedAt").or_else(|| epoch_field(c, "createdAt")).unwrap_or(0);
        let created = epoch_field(c, "createdAt").unwrap_or(updated);
        rows.push((
            pinned,
            updated,
            json!({
                "id": c["id"],
                "title": title,
                "createdAt": epoch_to_iso(created),
                "updatedAt": epoch_to_iso(updated),
                "messageCount": shown.len(),
                "active": is_active,
                "pinned": pinned,
                "matchExcerpt": body_hit.unwrap_or_default(),
            }),
        ));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    rows.into_iter().map(|(_, _, v)| v).collect()
}

/// 활성 대화 이름 바꾸기 (`/rename <title>` 슬래시 명령).
pub fn rename_active_conversation(session_file: &Path, new_title: &str) -> std::io::Result<bool> {
    let Some(id) = active_conversation_id(session_file) else {
        return Ok(false);
    };
    rename_conversation(session_file, &id, new_title)
}

pub fn list_conversations(session_file: &Path) -> Vec<Value> {
    let store = read_store(session_file);
    let active = active_index(&store);
    let Some(convs) = store["conversations"].as_array() else { return Vec::new() };
    let mut rows: Vec<(bool, u64, Value)> = convs
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let shown = display_messages_of(c);
            let is_active = Some(i) == active;
            if shown.is_empty() && !is_active {
                return None;
            }
            let title = conversation_title(c);
            let pinned = c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
            let updated = epoch_field(c, "updatedAt").or_else(|| epoch_field(c, "createdAt")).unwrap_or(0);
            let created = epoch_field(c, "createdAt").unwrap_or(updated);
            let snippet: String = shown
                .iter()
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(360)
                .collect();
            let mut row = json!({
                "id": c["id"],
                "title": title,
                "createdAt": epoch_to_iso(created),
                "updatedAt": epoch_to_iso(updated),
                "messageCount": shown.len(),
                "active": is_active,
                "pinned": pinned,
                "snippet": snippet,
            });
            if let Some(ws) = c.get("workspaceRoot").and_then(|v| v.as_str()) {
                if !ws.is_empty() {
                    row["workspaceRoot"] = json!(ws);
                }
            }
            Some((pinned, updated, row))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    rows.into_iter().map(|(_, _, v)| v).collect()
}

/// `sessions export` — 원본 `FileSessionStore.load` 의 Rust 대응. 파일이 없거나 읽을 수
/// 없거나 형식이 깨지면 `None` — 부르는 쪽이 사람의 말로 말한다 (QA v47 BUG-006).
pub fn export_record(session_file: &Path) -> Option<Value> {
    if !session_file.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(session_file).ok()?;
    let store: Value = serde_json::from_str(&raw).ok()?;
    let i = active_index(&store)?;
    store["conversations"][i].as_object().map(|c| Value::Object(c.clone()))
}

/// 원본 `exportMarkdown` — 세션 파일은 건드리지 않는다 (여기서 지우면 대화를 이어갈 수 없고,
/// 내보내기가 **데이터를 바꾸는** 명령이 된다). 바꾸는 것은 보여 주는 방식뿐이다.
pub fn export_markdown(record: &Value) -> String {
    // 원본은 system 을 뺀 모든 메시지를 그대로 옮긴다 (도구 결과 포함).
    let body: Vec<String> = record["messages"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter(|m| m.get("role").and_then(|v| v.as_str()) != Some("system"))
                .map(|m| {
                    format!(
                        "## {}\n\n{}",
                        m.get("role").and_then(|v| v.as_str()).unwrap_or(""),
                        m.get("content").and_then(|v| v.as_str()).unwrap_or("")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let field = |k: &str| record.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    // BUG-015: updatedAt 이 숫자 문자열(epoch 초)로 저장된 경우도 ISO-8601 로 변환한다.
    let updated = record
        .get("updatedAt")
        .and_then(|v| match v {
            Value::String(s) => Some(s.parse::<u64>().map(epoch_to_iso).unwrap_or_else(|_| s.clone())),
            Value::Number(n) => n.as_u64().map(epoch_to_iso),
            _ => None,
        })
        .unwrap_or_default();
    format!(
        "# Connect Code Session {}\n\n- Profile: {}\n- Mode: {}\n- Updated: {}\n\n{}\n",
        field("id"),
        field("activeProfileId"),
        field("mode"),
        updated,
        body.join("\n\n")
    )
}

fn epoch_field(conv: &Value, key: &str) -> Option<u64> {
    match &conv[key] {
        Value::String(s) => s.trim().parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

pub fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// epoch 초 → `YYYY-MM-DDTHH:MM:SSZ` (UTC). 화면이 `Date.parse` 로 읽는다.
pub fn epoch_to_iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // civil-from-days (Howard Hinnant) — 1970-01-01 기준 일수를 그레고리력으로.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_session(tag: &str, body: &Value) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-sess-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        std::fs::write(&file, body.to_string()).unwrap();
        file
    }

    #[test]
    fn epoch_to_iso_known_dates() {
        assert_eq!(epoch_to_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(epoch_to_iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(epoch_to_iso(1_794_748_758), "2026-11-15T13:19:18Z");
    }

    #[test]
    fn active_falls_back_to_last_conversation() {
        let store = json!({ "conversations": [ { "id": "a" }, { "id": "b" } ] });
        assert_eq!(active_index(&store), Some(1));
        let store = json!({ "active": "a", "conversations": [ { "id": "a" }, { "id": "b" } ] });
        assert_eq!(active_index(&store), Some(0));
        let store = json!({ "active": "gone", "conversations": [ { "id": "a" } ] });
        assert_eq!(active_index(&store), Some(0));
        assert_eq!(active_index(&json!({ "conversations": [] })), None);
    }

    #[test]
    fn new_conversation_keeps_the_old_one_and_lists_both() {
        let file = tmp_session("new", &json!({ "conversations": [ { "id": "old", "createdAt": "100", "messages": [
            { "role": "system", "content": "sys" },
            { "role": "user", "content": "first   question\nhere" },
            { "role": "assistant", "content": "", "tool_calls": [] },
            { "role": "tool", "content": "raw" },
            { "role": "assistant", "content": "answer" }
        ] } ] }));
        let id = start_new_conversation(&file).unwrap();
        assert_ne!(id, "old");
        // 새 대화는 비어 있다 — 화면은 환영 상태.
        assert!(active_display_messages(&file).is_empty());
        // 한 번 더 눌러도 빈 대화가 쌓이지 않는다.
        assert_eq!(start_new_conversation(&file).unwrap(), id);

        let list = list_conversations(&file);
        assert_eq!(list.len(), 2);
        let old = list.iter().find(|s| s["id"] == "old").unwrap();
        assert_eq!(old["title"], "first question here");
        assert_eq!(old["messageCount"], 2);
        assert_eq!(old["active"], false);
        assert_eq!(old["updatedAt"], "1970-01-01T00:01:40Z");
        assert_eq!(list.iter().find(|s| s["id"] == id.as_str()).unwrap()["active"], true);

        // 옛 대화로 돌아간다.
        assert!(activate_conversation(&file, "old").unwrap());
        let shown = active_display_messages(&file);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1]["content"], "answer");
        // 비어 있는 새 대화는 활성이 아니면 목록에서 빠진다.
        assert_eq!(list_conversations(&file).len(), 1);
        assert!(!activate_conversation(&file, "nope").unwrap());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn workspace_key_is_stable_hex() {
        let k = workspace_key("/tmp/ws");
        assert_eq!(k.len(), 16);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(k, workspace_key("/tmp/ws"));
    }

    #[test]
    fn slug_is_bounded() {
        // 24자 제한 — "very-long-folder-name-he" 가 24자.
        assert_eq!(workspace_slug("/tmp/very-long-folder-name-here"), "very-long-folder-name-he");
        // 빈 베이스 이름(루트) 은 `ws`.
        assert_eq!(workspace_slug("/"), "ws");
    }

    #[test]
    fn digest16_shape() {
        assert_eq!(digest16("abc").len(), 16);
        assert_ne!(digest16("abc"), digest16("abd"));
    }

    #[test]
    fn delete_pin_and_search_conversations_work() {
        let file = tmp_session("dps", &json!({
            "active": "c2",
            "conversations": [
                {
                    "id": "c1",
                    "title": "Older Auth Chat",
                    "createdAt": "100",
                    "updatedAt": "100",
                    "messages": [
                        { "role": "user", "content": "How to implement OAuth PKCE?" },
                        { "role": "assistant", "content": "Use S256 code_challenge." }
                    ]
                },
                {
                    "id": "c2",
                    "createdAt": "200",
                    "updatedAt": "200",
                    "messages": [
                        { "role": "user", "content": "Build Rust desktop app" },
                        { "role": "assistant", "content": "Use tao and wry." }
                    ]
                }
            ]
        }));

        // 1) pin 토글 → c1 이 상단으로 정렬되어야 한다.
        assert_eq!(toggle_pin_conversation(&file, "c1").unwrap(), Some(true));
        let listed = list_conversations(&file);
        assert_eq!(listed[0]["id"], "c1");
        assert_eq!(listed[0]["pinned"], true);
        assert_eq!(listed[1]["id"], "c2");
        assert_eq!(listed[1]["pinned"], false);

        // 2) 본문 키워드 검색 ("PKCE" / "wry")
        let hits1 = search_conversations(&file, "pkce");
        assert_eq!(hits1.len(), 1);
        assert_eq!(hits1[0]["id"], "c1");
        assert!(hits1[0]["matchExcerpt"].as_str().unwrap_or("").contains("PKCE"));

        let hits2 = search_conversations(&file, "wry");
        assert_eq!(hits2.len(), 1);
        assert_eq!(hits2[0]["id"], "c2");

        // 3) 활성 대화(c2) 삭제 시 남은 c1 으로 자동 전환.
        assert!(delete_conversation(&file, "c2").unwrap());
        assert_eq!(active_conversation_id(&file).as_deref(), Some("c1"));
        assert!(!delete_conversation(&file, "missing").unwrap());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn shared_data_root_layout_and_paths_work() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("connect-shared-root-{}", uuid::Uuid::new_v4().simple()));
        let custom_root = base.join("Connect Code");
        let prev = std::env::var_os(DATA_DIR_VAR);
        std::env::set_var(DATA_DIR_VAR, &custom_root);

        let root = ensure_shared_home_layout();
        assert_eq!(root, custom_root);
        assert!(root.join("logs").is_dir());
        assert!(root.join("workspaces").is_dir());
        assert!(shared_env_path().is_file());
        assert_eq!(shared_config_path(), root.join("config.json"));
        assert_eq!(shared_secrets_path(), root.join("secrets.json"));
        assert_eq!(shared_logs_dir(), root.join("logs"));

        match prev {
            Some(v) => std::env::set_var(DATA_DIR_VAR, v),
            None => std::env::remove_var(DATA_DIR_VAR),
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

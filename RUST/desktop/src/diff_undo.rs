//! 데스크톱 UI 상태 영속화(A-4) · 시각적 Diff & Undo/Redo(B-1) · 신뢰 규칙(B-4) · 프롬프트 라이브러리(B-5).

use serde_json::{json, Value};
use std::path::Path;

fn read_cfg(config_file: &str) -> Value {
    std::fs::read_to_string(config_file)
        .ok()
        .and_then(|r| serde_json::from_str::<Value>(r.trim_start_matches('\u{feff}')).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

// ── A-4: 테마 · 창 크기 · UI 레이아웃 영속화 ─────────────────────────────────

/// 저장된 UI 상태(`theme`, `windowWidth`, `windowHeight`, `sidebarCollapsed`, `floatBounds`)를 읽는다.
pub fn read_ui_state(config_file: &str) -> Value {
    let cfg = read_cfg(config_file);
    let ui = cfg.get("desktopUi").cloned().unwrap_or_else(|| json!({}));
    let theme = ui["theme"]
        .as_str()
        .filter(|t| matches!(*t, "dark" | "light" | "system"))
        .unwrap_or("dark");
    let width = ui["windowWidth"].as_u64().unwrap_or(1120).clamp(720, 3840);
    let height = ui["windowHeight"].as_u64().unwrap_or(760).clamp(520, 2160);
    let sidebar_collapsed = ui["sidebarCollapsed"].as_bool().unwrap_or(false);
    let float_bounds = ui.get("floatBounds").cloned().unwrap_or(Value::Null);
    json!({
        "theme": theme,
        "windowWidth": width,
        "windowHeight": height,
        "sidebarCollapsed": sidebar_collapsed,
        "floatBounds": float_bounds,
    })
}

/// UI 상태 부분 패치를 `config.json["desktopUi"]` 에 병합 저장한다.
pub fn save_ui_state(config_file: &str, patch: &Value) -> Value {
    let mut cfg = read_cfg(config_file);
    if !cfg["desktopUi"].is_object() {
        cfg["desktopUi"] = json!({});
    }
    let ui = cfg["desktopUi"].as_object_mut().unwrap();
    if let Some(t) = patch["theme"].as_str() {
        if matches!(t, "dark" | "light" | "system") {
            ui.insert("theme".into(), json!(t));
        }
    }
    if let Some(w) = patch["windowWidth"].as_u64() {
        ui.insert("windowWidth".into(), json!(w.clamp(720, 3840)));
    }
    if let Some(h) = patch["windowHeight"].as_u64() {
        ui.insert("windowHeight".into(), json!(h.clamp(520, 2160)));
    }
    if let Some(c) = patch["sidebarCollapsed"].as_bool() {
        ui.insert("sidebarCollapsed".into(), json!(c));
    }
    if let Some(fb) = patch.get("floatBounds") {
        if fb.is_object() || fb.is_null() {
            ui.insert("floatBounds".into(), fb.clone());
        }
    }
    let _ = std::fs::write(config_file, cfg.to_string());
    read_ui_state(config_file)
}

// ── B-1: 시각적 Diff 계산 & Undo/Redo 체크포인트 관리 ─────────────────────────

/// 두 텍스트의 라인 단위 통합 Diff(LCS 기반)를 계산한다.
/// 큰 파일(>1500줄)에서는 안전하게 단순 비교로 폴백해 지연을 방지한다.
pub fn compute_line_diff(before: &str, after: &str) -> Vec<Value> {
    let a: Vec<&str> = if before.is_empty() { Vec::new() } else { before.lines().collect() };
    let b: Vec<&str> = if after.is_empty() { Vec::new() } else { after.lines().collect() };
    let m = a.len();
    let n = b.len();

    if m * n > 250_000 {
        // 큰 파일은 단순 prefix/suffix 축약 비교
        let mut prefix = 0usize;
        while prefix < m && prefix < n && a[prefix] == b[prefix] {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix + prefix < m && suffix + prefix < n && a[m - 1 - suffix] == b[n - 1 - suffix] {
            suffix += 1;
        }
        let mut out = Vec::new();
        for i in 0..prefix.min(3) {
            out.push(json!({ "op": "ctx", "oldLine": i + 1, "newLine": i + 1, "text": a[i] }));
        }
        for i in prefix..(m - suffix) {
            out.push(json!({ "op": "del", "oldLine": i + 1, "newLine": Value::Null, "text": a[i] }));
        }
        for j in prefix..(n - suffix) {
            out.push(json!({ "op": "add", "oldLine": Value::Null, "newLine": j + 1, "text": b[j] }));
        }
        let tail_start_a = m - suffix;
        let tail_start_b = n - suffix;
        for k in 0..suffix.min(3) {
            out.push(json!({
                "op": "ctx",
                "oldLine": tail_start_a + k + 1,
                "newLine": tail_start_b + k + 1,
                "text": a[tail_start_a + k],
            }));
        }
        return out;
    }

    // 표준 DP LCS 테이블
    let mut dp = vec![vec![0u32; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if a[i] == b[j] {
            out.push(json!({ "op": "ctx", "oldLine": i + 1, "newLine": j + 1, "text": a[i] }));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(json!({ "op": "del", "oldLine": i + 1, "newLine": Value::Null, "text": a[i] }));
            i += 1;
        } else {
            out.push(json!({ "op": "add", "oldLine": Value::Null, "newLine": j + 1, "text": b[j] }));
            j += 1;
        }
    }
    while i < m {
        out.push(json!({ "op": "del", "oldLine": i + 1, "newLine": Value::Null, "text": a[i] }));
        i += 1;
    }
    while j < n {
        out.push(json!({ "op": "add", "oldLine": Value::Null, "newLine": j + 1, "text": b[j] }));
        j += 1;
    }
    out
}

/// 현재 작업 폴더의 Undo/Redo 체크포인트 요약 목록.
pub fn undo_status_view(workspace: &str) -> Value {
    let um = connect_engine::undo::UndoManager::load(Path::new(workspace));
    let cps: Vec<Value> = um
        .checkpoints()
        .iter()
        .rev()
        .filter(|c| !c.files.is_empty())
        .map(|c| {
            let files: Vec<Value> = c
                .files
                .iter()
                .map(|f| {
                    let kind = match (&f.before, &f.after) {
                        (None, Some(_)) => "created",
                        (Some(_), None) => "deleted",
                        _ => "modified",
                    };
                    json!({ "path": f.path, "kind": kind })
                })
                .collect();
            json!({
                "id": c.id,
                "createdAt": c.createdAt,
                "status": c.status,
                "fileCount": files.len(),
                "files": files,
            })
        })
        .collect();
    let redo_count = um.redo_stack().iter().filter(|c| !c.files.is_empty()).count();
    json!({
        "undoCount": cps.len(),
        "redoCount": redo_count,
        "checkpoints": cps,
    })
}

/// 특정 체크포인트(비어 있으면 가장 최근 체크포인트)의 파일별 Diff 목록을 계산한다.
pub fn undo_diff_view(workspace: &str, checkpoint_id: &str) -> Value {
    let um = connect_engine::undo::UndoManager::load(Path::new(workspace));
    let target = if checkpoint_id.trim().is_empty() {
        um.checkpoints().iter().rev().find(|c| !c.files.is_empty())
    } else {
        um.checkpoints()
            .iter()
            .chain(um.redo_stack().iter())
            .find(|c| c.id == checkpoint_id)
    };
    let Some(cp) = target else {
        return json!({
            "ok": false,
            "error": "표시할 변경 체크포인트가 없습니다.",
            "files": [],
        });
    };
    let mut files = Vec::new();
    for f in &cp.files {
        let before = f.before.as_deref().unwrap_or("");
        let after = f.after.as_deref().unwrap_or("");
        let lines = compute_line_diff(before, after);
        let added = lines.iter().filter(|l| l["op"] == "add").count();
        let removed = lines.iter().filter(|l| l["op"] == "del").count();
        let kind = match (&f.before, &f.after) {
            (None, Some(_)) => "created",
            (Some(_), None) => "deleted",
            _ => "modified",
        };
        files.push(json!({
            "path": f.path,
            "kind": kind,
            "added": added,
            "removed": removed,
            "lines": lines,
        }));
    }
    json!({
        "ok": true,
        "checkpointId": cp.id,
        "createdAt": cp.createdAt,
        "status": cp.status,
        "files": files,
    })
}

/// 작업 폴더의 Undo 또는 Redo 를 실행하고 저장한다.
pub fn run_undo_action(workspace: &str, redo: bool) -> Value {
    let ws = Path::new(workspace);
    let mut um = connect_engine::undo::UndoManager::load(ws);
    let res = if redo {
        um.redo_last(None)
    } else {
        um.rewind_last(None)
    };
    match res {
        Ok(restored) => {
            let _ = um.save(ws);
            let action = if redo { "다시 적용(Redo)" } else { "되돌리기(Undo)" };
            let msg = if restored.is_empty() {
                format!("{action} 할 파일 변경이 없습니다.")
            } else {
                format!("{action} 완료: {}개 파일 ({})", restored.len(), restored.join(", "))
            };
            json!({
                "ok": !restored.is_empty(),
                "action": if redo { "redo" } else { "undo" },
                "restored": restored,
                "message": msg,
                "status": undo_status_view(workspace),
            })
        }
        Err(block) => {
            let reason = block["reason"]
                .as_str()
                .unwrap_or("파일이 이후에 외부에서 수정되어 되돌릴 수 없습니다.");
            json!({
                "ok": false,
                "blocked": true,
                "message": reason,
                "status": undo_status_view(workspace),
            })
        }
    }
}

// ── B-4: 신뢰 규칙(trust.json) 관리 ──────────────────────────────────────────

pub fn trust_rules_view(workspace: &str) -> Value {
    let store = connect_engine::trust::TrustStore::load(Path::new(workspace));
    json!({
        "workspace": workspace,
        "rules": store.entries_json(),
    })
}

pub fn remove_trust_rule(workspace: &str, scope: &str) -> Value {
    let ws = Path::new(workspace);
    let mut store = connect_engine::trust::TrustStore::load(ws);
    let removed = store.remove_scope(scope);
    if removed {
        let _ = store.save(ws);
    }
    json!({
        "ok": removed,
        "workspace": workspace,
        "rules": store.entries_json(),
    })
}

pub fn clear_trust_rules(workspace: &str) -> Value {
    let ws = Path::new(workspace);
    let mut store = connect_engine::trust::TrustStore::load(ws);
    store.clear();
    let _ = store.save(ws);
    json!({
        "ok": true,
        "workspace": workspace,
        "rules": store.entries_json(),
    })
}

// ── B-5: 프롬프트 라이브러리(즐겨찾기 템플릿) ────────────────────────────────

fn default_prompt_library() -> Vec<Value> {
    vec![
        json!({
            "id": "builtin-review",
            "title": "코드 리뷰",
            "prompt": "현재 작업 폴더의 최근 변경 사항이나 핵심 파일을 분석하고 버그 위험·개선점을 정리해줘."
        }),
        json!({
            "id": "builtin-test",
            "title": "테스트 작성",
            "prompt": "핵심 로직에 대한 단위 테스트를 작성하고 실제로 실행해 통과 여부를 검증해줘."
        }),
        json!({
            "id": "builtin-explain",
            "title": "구조 설명",
            "prompt": "이 프로젝트의 디렉터리 구조와 핵심 데이터 흐름을 초보자도 이해하기 쉽게 요약해줘."
        }),
        json!({
            "id": "builtin-fix",
            "title": "빌드 오류 해결",
            "prompt": "빌드 또는 테스트를 실행해서 실패 원인을 찾고 최소 범위로 수정한 뒤 다시 검증해줘."
        }),
    ]
}

pub fn prompt_library_view(config_file: &str) -> Value {
    let cfg = read_cfg(config_file);
    let items = cfg
        .get("promptLibrary")
        .and_then(|v| v.as_array())
        .cloned()
        .filter(|a| !a.is_empty())
        .unwrap_or_else(default_prompt_library);
    json!({ "items": items })
}

pub fn save_prompt_library(config_file: &str, items: &Value) -> Result<Value, String> {
    let Some(arr) = items.as_array() else {
        return Err("프롬프트 목록 형식이 올바르지 않습니다.".to_string());
    };
    let cleaned: Vec<Value> = arr
        .iter()
        .filter_map(|it| {
            let title = it["title"].as_str().map(str::trim).unwrap_or("");
            let prompt = it["prompt"].as_str().map(str::trim).unwrap_or("");
            if title.is_empty() || prompt.is_empty() {
                return None;
            }
            let id = it["id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("p-{}", uuid::Uuid::new_v4().simple()));
            Some(json!({ "id": id, "title": title, "prompt": prompt }))
        })
        .collect();
    let mut cfg = read_cfg(config_file);
    cfg["promptLibrary"] = Value::Array(cleaned.clone());
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "items": cleaned }))
}

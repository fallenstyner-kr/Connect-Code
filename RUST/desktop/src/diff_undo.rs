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

/// 저장된 UI 상태(`theme`, `windowWidth`, `windowHeight`, `windowX`, `windowY`,
/// `sidebarCollapsed`, `floatBounds`)를 읽는다. `windowX`/`windowY`(전체점검 QA item11)는 저장된
/// 적이 없으면 `null` — 호출부가 "복원할 위치 없음"과 "저장된 좌표 0,0"을 구분한다.
pub fn read_ui_state(config_file: &str) -> Value {
    let cfg = read_cfg(config_file);
    let ui = cfg.get("desktopUi").cloned().unwrap_or_else(|| json!({}));
    let theme = ui["theme"]
        .as_str()
        .filter(|t| matches!(*t, "dark" | "light" | "system"))
        .unwrap_or("dark");
    let width = ui["windowWidth"].as_u64().unwrap_or(1200).clamp(720, 3840);
    let height = ui["windowHeight"].as_u64().unwrap_or(760).clamp(520, 2160);
    let pos_x = ui.get("windowX").and_then(|v| v.as_i64());
    let pos_y = ui.get("windowY").and_then(|v| v.as_i64());
    let sidebar_collapsed = ui["sidebarCollapsed"].as_bool().unwrap_or(false);
    let float_bounds = ui.get("floatBounds").cloned().unwrap_or(Value::Null);
    json!({
        "theme": theme,
        "windowWidth": width,
        "windowHeight": height,
        "windowX": pos_x,
        "windowY": pos_y,
        "sidebarCollapsed": sidebar_collapsed,
        "floatBounds": float_bounds,
    })
}

/// UI 상태 부분 패치를 `config.json["desktopUi"]` 에 병합 저장한다.
/// 기존 `config.json` 이 존재하지만 손상된 JSON 인 경우 무음 덮어쓰기로 원본이 유실되지 않게 건너뛴다.
pub fn save_ui_state(config_file: &str, patch: &Value) -> Value {
    // X-06: 잠금 안에서 검사한다(검사와 쓰기 사이에 다른 저장이 끼지 않게). 손상됐거나 객체가 아닌(`[]` 등) 설정은
    // `read_cfg` 가 `{}` 로 바꿔 통째로 덮어쓰게 되므로 그대로 둔다.
    let guard = crate::config_file::lock();
    if let Ok(raw) = std::fs::read_to_string(config_file) {
        let trimmed = raw.trim_start_matches('\u{feff}').trim();
        if !trimmed.is_empty() && !serde_json::from_str::<Value>(trimmed).is_ok_and(|v| v.is_object()) {
            return read_ui_state(config_file);
        }
    }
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
    // 전체점검 QA item11: 위치는 음수일 수 있다(두 번째 모니터가 주 모니터 왼쪽/위에 있을 때) — i64 로 받는다.
    if let Some(x) = patch["windowX"].as_i64() {
        ui.insert("windowX".into(), json!(x));
    }
    if let Some(y) = patch["windowY"].as_i64() {
        ui.insert("windowY".into(), json!(y));
    }
    if let Some(c) = patch["sidebarCollapsed"].as_bool() {
        ui.insert("sidebarCollapsed".into(), json!(c));
    }
    if let Some(fb) = patch.get("floatBounds") {
        if fb.is_object() || fb.is_null() {
            ui.insert("floatBounds".into(), fb.clone());
        }
    }
    let _ = crate::config_file::replace(config_file, &cfg.to_string());
    drop(guard);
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

/// RD5-10(실행 QA 5차 2026-12-03): 엔진의 `redo_last` 가 다음에 고를 체크포인트 — redo 스택에서
/// 가장 늦게 쌓인 `undone` 항목(엔진과 같은 규칙).
fn next_redo_target(um: &connect_engine::undo::UndoManager) -> Option<&connect_engine::undo::Checkpoint> {
    um.redo_stack().iter().rev().find(|c| c.status == "undone")
}

/// RD5-10: 이 redo 체크포인트가 되돌린 파일을, 그보다 **나중에 만든** 체크포인트(되돌린 뒤 AI 가
/// 다음 턴에 쓴 것)가 다시 바꿨는가. 그렇다면 그 Redo 는 이미 갈라진 기록이라 성공할 수 없다 —
/// 보통의 undo/redo 처럼 새 변경이 redo 를 무효로 만든다.
///
/// 엔진(`connect_engine::undo`)은 새 체크포인트를 기록할 때 redo 스택을 비우지 않는다. 그 근본
/// 수정은 엔진 쪽 일이라, 데스크톱은 무효가 된 Redo 를 배지 · 버튼에 내놓지 않고 눌러도 "외부에서
/// 변경" 이라는 잘못된 사유 대신 실제 사유를 알린다.
fn redo_superseded(um: &connect_engine::undo::UndoManager, redo: &connect_engine::undo::Checkpoint) -> bool {
    let Ok(redo_at) = redo.createdAt.trim().parse::<u64>() else {
        return false;
    };
    let redo_paths: std::collections::HashSet<&str> = redo.files.iter().map(|f| f.path.as_str()).collect();
    um.checkpoints().iter().any(|c| {
        c.status != "undone"
            && c.status != "discarded"
            && c.createdAt.trim().parse::<u64>().map_or(false, |t| t > redo_at)
            && c.files.iter().any(|f| redo_paths.contains(f.path.as_str()))
    })
}

/// 현재 작업 폴더의 Undo/Redo 체크포인트 요약 목록.
pub fn undo_status_view(workspace: &str) -> Value {
    let um = connect_engine::undo::UndoManager::load(Path::new(workspace));
    // RD5-10: 다음 Redo 가 이미 무효(이후 AI 변경이 같은 파일을 다시 씀)면 Redo 는 없는 것으로 보인다 —
    // 엔진은 항상 맨 위 항목부터 되살리므로 그 아래 항목도 버튼으로는 닿지 않는다.
    let redo_blocked = next_redo_target(&um).map_or(false, |cp| redo_superseded(&um, cp));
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
                    let kind = match (f.had_before(), f.had_after()) {
                        (false, true) => "created",
                        (true, false) => "deleted",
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
    let redo_cps: Vec<Value> = um
        .redo_stack()
        .iter()
        .rev()
        .filter(|c| !redo_blocked && !c.files.is_empty())
        .map(|c| {
            let files: Vec<Value> = c
                .files
                .iter()
                .map(|f| {
                    let kind = match (f.had_before(), f.had_after()) {
                        (false, true) => "created",
                        (true, false) => "deleted",
                        _ => "modified",
                    };
                    json!({ "path": f.path, "kind": kind })
                })
                .collect();
            json!({
                "id": c.id,
                "createdAt": c.createdAt,
                "status": "undone",
                "fileCount": files.len(),
                "files": files,
            })
        })
        .collect();
    let redo_count = redo_cps.len();
    json!({
        "undoCount": cps.len(),
        "redoCount": redo_count,
        "checkpoints": cps,
        "redoCheckpoints": redo_cps,
    })
}

/// 특정 체크포인트(비어 있으면 가장 최근 체크포인트 또는 Undo 직후 redo 스택 최상단)의 파일별 Diff 목록을 계산한다.
pub fn undo_diff_view(workspace: &str, checkpoint_id: &str) -> Value {
    let um = connect_engine::undo::UndoManager::load(Path::new(workspace));
    let target = if checkpoint_id.trim().is_empty() {
        um.checkpoints()
            .iter()
            .rev()
            .find(|c| !c.files.is_empty())
            .or_else(|| um.redo_stack().iter().rev().find(|c| !c.files.is_empty()))
    } else {
        um.checkpoints()
            .iter()
            .chain(um.redo_stack().iter())
            .find(|c| c.id == checkpoint_id)
    };
    let Some(cp) = target else {
        return json!({
            "ok": false,
            "error": tr!("표시할 변경 체크포인트가 없습니다.", "There is no change checkpoint to show."),
            "files": [],
        });
    };
    let mut files = Vec::new();
    for f in &cp.files {
        let before = f.before_display_in(Path::new(workspace));
        let after = f.after_display_in(Path::new(workspace));
        let lines = compute_line_diff(&before, &after);
        let added = lines.iter().filter(|l| l["op"] == "add").count();
        let removed = lines.iter().filter(|l| l["op"] == "del").count();
        let kind = match (f.had_before(), f.had_after()) {
            (false, true) => "created",
            (true, false) => "deleted",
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
    run_undo_action_with_options(workspace, redo, None, false, false)
}

/// 체크포인트 ID / 충돌 강제 덮어쓰기(force) / 충돌 파일 건너뛰기(skip) 옵션 포함 Undo/Redo 실행.
pub fn run_undo_action_with_options(
    workspace: &str,
    redo: bool,
    checkpoint_id: Option<&str>,
    force: bool,
    skip: bool,
) -> Value {
    let ws = Path::new(workspace);
    let mut um = connect_engine::undo::UndoManager::load(ws);
    let cp_opt = checkpoint_id.map(str::trim).filter(|s| !s.is_empty());
    let mut backup_dir: Option<String> = None;
    // 일반 Undo·Redo 는 "가장 최근 변경" 이다. `rewind_last`·`redo_last` 의 인자는 **세션 id** 라서
    // 체크포인트 id 를 넘기면 대상이 0개가 된다(N-04). 체크포인트 id 는 강제·건너뛰기에만 쓴다.
    // RD5-10: 무효가 된 Redo 는 엔진에 맡기지 않는다 — 엔진은 "외부에서 변경되어" 라고 막고
    // Diff 창이 강제 되돌리기(새 AI 결과를 옛 내용으로 덮어쓰기)를 권했다.
    if redo {
        if let Some(cp) = next_redo_target(&um).filter(|cp| redo_superseded(&um, cp)) {
            let files: Vec<&str> = cp.files.iter().map(|f| f.path.as_str()).collect();
            return json!({
                "ok": false,
                "action": "redo",
                "blocked": false,
                "superseded": true,
                "checkpointId": cp.id,
                "message": tr!(
                    "되돌린 뒤 AI 가 다음 작업에서 같은 파일({})을 다시 바꿨습니다 — 이 Redo 는 더 이상 적용할 수 없어 현재 내용을 그대로 둡니다.",
                    "After the undo, a later AI turn changed the same file(s) ({}) again — this redo no longer applies, so the current content is kept.",
                    files.join(", ")
                ),
                "status": undo_status_view(workspace),
            });
        }
    }
    let res = if redo {
        um.redo_last(None)
    } else if force || skip {
        um.rewind_with_override_detail(cp_opt, force, skip).map(|(files, bak)| {
            backup_dir = bak;
            files
        })
    } else {
        um.rewind_last(None)
    };
    let undo_notice = um.take_undo_notice();
    // DT-06: 저장 실패를 버리면 화면은 성공이라 말하는데 목록은 예전 그대로였다.
    let save_error = um.save(ws).err().map(|e| {
        tr!("되돌리기 기록(undo.json)을 저장하지 못했습니다 — 목록이 실제 파일과 다를 수 있습니다: {e}", "Could not save the undo record (undo.json) — the list may not match the files: {e}")
    });
    let with_notice = |msg: String| {
        [undo_notice.as_deref(), save_error.as_deref()]
            .into_iter()
            .flatten()
            .fold(msg, |msg, extra| format!("{msg} — {extra}"))
    };
    match res {
        Ok(restored) => {
            let action = if redo { &tr!("다시 적용(Redo)", "Redo") } else { &tr!("되돌리기(Undo)", "Undo") };
            let mut msg = if skip && restored.is_empty() {
                // 충돌만이 아니라 잠긴 파일도 건너뛴다 — 까닭은 엔진 안내(undo_notice)가 덧붙는다.
                tr!("체크포인트를 건너뛰었습니다 — 파일은 지금 내용 그대로입니다. 이전 체크포인트를 되돌리려면 Undo 를 다시 누르세요.", "Skipped the checkpoint — the files keep their current content. Press Undo again to revert the previous one.")
            } else if restored.is_empty() {
                tr!("{action} 할 파일 변경이 없습니다.", "{action}: there are no file changes.")
            } else {
                tr!("{action} 완료: {}개 파일 ({})", "{action} done: {} file(s) ({})", restored.len(), restored.join(", "))
            };
            if let Some(ref bdir) = backup_dir {
                msg.push_str(&tr!(" — 사용자 수정본은 {bdir} 에 백업했습니다.", " — your edited copies were backed up to {bdir}."));
            }
            json!({
                "ok": !restored.is_empty() || skip,
                "action": if redo { "redo" } else { "undo" },
                "restored": restored,
                "skipped": skip,
                "backupDir": backup_dir,
                "saveError": save_error,
                "message": with_notice(msg),
                "status": undo_status_view(workspace),
            })
        }
        Err(block) => {
            let reason = block["reason"]
                .as_str()
                .map(str::to_string)
            .unwrap_or_else(|| tr!("파일이 이후에 외부에서 수정되어 되돌릴 수 없습니다.", "The file was changed outside the app afterwards, so it cannot be undone."));
            // 중단 보호 안내는 충돌이 아니다 — 글로만 알린다. 복원 실패(TOOL-03, 잠긴 파일)는 Undo 에만 배너를 띄워
            // "건너뛰기" 로 지나갈 수 있게 한다(화면은 강제를 보이지 않는다). Redo 의 실패는 글로만 알린다.
            let guard = block["abortedTurnGuard"].as_bool().unwrap_or(false);
            let restore_failed = block["restoreFailed"].as_bool().unwrap_or(false);
            json!({
                "ok": false,
                // Y-16: 화면의 충돌 배너가 Undo 용 "건너뛰기 · 강제" 를 Redo 충돌에는 보이지 않게 어느 동작인지 싣는다.
                "action": if redo { "redo" } else { "undo" },
                "blocked": !guard && !(restore_failed && redo),
                "abortedTurnGuard": guard,
                "restoreFailed": restore_failed,
                "checkpointId": block["checkpointId"],
                "conflictedFiles": block["conflictedFiles"],
                "saveError": save_error,
                "message": with_notice(reason.to_string()),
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

/// D-4(QA 3차): 저장에 실패하면 `Err` 를 돌려준다. 예전에는 실패를 버리고 메모리에서 지운 목록으로
/// 화면을 다시 그려, 규칙이 사라진 것처럼 보였지만 `trust.json` 에는 남아 계속 자동 승인됐다.
pub fn remove_trust_rule(workspace: &str, scope: &str) -> Result<Value, String> {
    let ws = Path::new(workspace);
    let mut store = connect_engine::trust::TrustStore::load(ws);
    let removed = store.remove_scope(scope);
    if removed {
        store
            .save(ws)
            .map_err(|e| tr!("신뢰 규칙을 지우지 못했습니다 — 규칙은 아직 적용 중입니다: {e}", "Could not remove the trust rule — it is still in effect: {e}"))?;
    }
    Ok(json!({
        "ok": removed,
        "workspace": workspace,
        "rules": store.entries_json(),
    }))
}

/// D-4(QA 3차): `remove_trust_rule` 과 같다 — 저장 실패를 성공으로 보이지 않는다.
pub fn clear_trust_rules(workspace: &str) -> Result<Value, String> {
    let ws = Path::new(workspace);
    let mut store = connect_engine::trust::TrustStore::load(ws);
    store.clear();
    store
        .save(ws)
        .map_err(|e| tr!("신뢰 규칙을 모두 지우지 못했습니다 — 규칙은 아직 적용 중입니다: {e}", "Could not clear the trust rules — they are still in effect: {e}"))?;
    Ok(json!({
        "ok": true,
        "workspace": workspace,
        "rules": store.entries_json(),
    }))
}

// ── B-5: 프롬프트 라이브러리(즐겨찾기 템플릿) ────────────────────────────────

fn default_prompt_library() -> Vec<Value> {
    vec![
        json!({
            "id": "builtin-review",
            "title": tr!("코드 리뷰", "Code review"),
            "prompt": tr!("현재 작업 폴더의 최근 변경 사항이나 핵심 파일을 분석하고 버그 위험·개선점을 정리해줘.", "Review the recent changes or key files in this work folder and list bug risks and improvements.")
        }),
        json!({
            "id": "builtin-test",
            "title": tr!("테스트 작성", "Write tests"),
            "prompt": tr!("핵심 로직에 대한 단위 테스트를 작성하고 실제로 실행해 통과 여부를 검증해줘.", "Write unit tests for the core logic, run them, and confirm whether they pass.")
        }),
        json!({
            "id": "builtin-explain",
            "title": tr!("구조 설명", "Explain structure"),
            "prompt": tr!("이 프로젝트의 디렉터리 구조와 핵심 데이터 흐름을 초보자도 이해하기 쉽게 요약해줘.", "Summarize the directory structure and main data flow of this project so a newcomer can follow it.")
        }),
        json!({
            "id": "builtin-fix",
            "title": tr!("빌드 오류 해결", "Fix build errors"),
            "prompt": tr!("빌드 또는 테스트를 실행해서 실패 원인을 찾고 최소 범위로 수정한 뒤 다시 검증해줘.", "Run the build or tests, find why they fail, make the smallest fix, and verify again.")
        }),
    ]
}

/// RD5-8(실행 QA 5차 2026-12-03): 키가 **없을 때만** 기본 템플릿 4개를 보인다. 예전에는 빈 배열도
/// "설정 없음"으로 보고 기본값을 채워, 사용자가 전부 지운 목록(`"promptLibrary": []`)이 앱을 다시
/// 켜면 되살아났다(디스크는 `[]` 그대로).
pub fn prompt_library_view(config_file: &str) -> Value {
    let cfg = read_cfg(config_file);
    let items = cfg
        .get("promptLibrary")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_else(default_prompt_library);
    json!({ "items": items })
}

pub fn save_prompt_library(config_file: &str, items: &Value) -> Result<Value, String> {
    // RD-1(실행 QA 4차 2026-12-03): D-2 가 고친 16곳에 이 경로가 빠져 있었다 — 손상된
    // config.json 이 `{"promptLibrary":[...]}` 하나만 남은 파일로 통째로 바뀌어 프로필·MCP·
    // 생성 설정이 경고 없이 사라졌다.
    crate::ensure_config_writable(config_file)?;
    let Some(arr) = items.as_array() else {
        return Err(tr!("프롬프트 목록 형식이 올바르지 않습니다.", "The prompt list is not in the expected format."));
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
    // DL-09(코드감사 2026-12-01): 읽기~쓰기 전체를 잠근다.
    let _guard = crate::config_file::lock();
    let mut cfg = read_cfg(config_file);
    cfg["promptLibrary"] = Value::Array(cleaned.clone());
    crate::config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "items": cleaned }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_diff_view_falls_back_to_redo_stack_after_undo() {
        let dir = std::env::temp_dir().join(format!("connect-diff-redo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fpath = dir.join("created.txt");
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id = um.start_prompt();
        um.record_before("created.txt");
        std::fs::write(&fpath, "hello\n").unwrap();
        um.record_after("created.txt");
        um.commit(&id);
        um.save(&dir).unwrap();

        let undo_res = run_undo_action(dir.to_str().unwrap(), false);
        assert_eq!(undo_res["ok"], true);
        assert!(!fpath.exists());
        assert_eq!(undo_res["status"]["redoCount"], 1);
        assert_eq!(undo_res["status"]["redoCheckpoints"].as_array().unwrap().len(), 1);

        let view = undo_diff_view(dir.to_str().unwrap(), "");
        assert_eq!(view["ok"], true);
        assert_eq!(view["files"][0]["path"], "created.txt");

        let redo_res = run_undo_action(dir.to_str().unwrap(), true);
        assert_eq!(redo_res["ok"], true);
        assert!(fpath.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-04 — Diff 창의 Undo·Redo 는 선택된 체크포인트 id 를 함께 보낸다. 그 id 를 세션 id 자리에
    /// 넘기면 "되돌릴 파일 변경이 없습니다" 가 되어 버튼이 동작하지 않았다.
    #[test]
    fn diff_window_undo_and_redo_with_checkpoint_id_act_on_latest_change() {
        let dir = std::env::temp_dir().join(format!("connect-diff-btn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fpath = dir.join("a.txt");
        std::fs::write(&fpath, "one\n").unwrap();
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&fpath, "two\n").unwrap();
        um.record_after("a.txt");
        um.commit(&id);
        um.save(&dir).unwrap();
        let ws = dir.to_str().unwrap();

        let undo = run_undo_action_with_options(ws, false, Some(id.as_str()), false, false);
        assert_eq!(undo["ok"], true, "{undo}");
        assert_eq!(std::fs::read_to_string(&fpath).unwrap(), "one\n");

        let redo = run_undo_action_with_options(ws, true, Some(id.as_str()), false, false);
        assert_eq!(redo["ok"], true, "{redo}");
        assert_eq!(std::fs::read_to_string(&fpath).unwrap(), "two\n");

        // 충돌이면 막고, 그 체크포인트 id 를 돌려줘 배너의 건너뛰기·강제가 쓸 수 있어야 한다.
        std::fs::write(&fpath, "user\n").unwrap();
        let blocked = run_undo_action_with_options(ws, false, Some(id.as_str()), false, false);
        assert_eq!(blocked["blocked"], true, "{blocked}");
        assert_eq!(blocked["checkpointId"], json!(id));
        assert_eq!(std::fs::read_to_string(&fpath).unwrap(), "user\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Y-16: Redo 가 외부 변경으로 막히면 응답이 `action: "redo"` 를 싣는다(Undo 막힘은 `"undo"`).
    #[test]
    fn y16_blocked_redo_reports_its_action() {
        let dir = std::env::temp_dir().join(format!("connect-y16-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fpath = dir.join("a.txt");
        std::fs::write(&fpath, "one\n").unwrap();
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&fpath, "two\n").unwrap();
        um.record_after("a.txt");
        um.commit(&id);
        um.save(&dir).unwrap();
        let ws = dir.to_str().unwrap();
        assert_eq!(run_undo_action(ws, false)["ok"], true);
        // 되돌린 파일을 사용자가 직접 고치면 Redo 는 막힌다.
        std::fs::write(&fpath, "user\n").unwrap();
        let blocked = run_undo_action(ws, true);
        assert_eq!(blocked["blocked"], true, "{blocked}");
        assert_eq!(blocked["action"], "redo", "{blocked}");
        assert_eq!(std::fs::read_to_string(&fpath).unwrap(), "user\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// TOOL-03: 잠긴 파일이라 되돌리지 못하면 아무것도 바꾸지 않고 배너로 알린다(강제는 보이지 않는다 — 화면이
    /// `restoreFailed` 로 거른다). 잠금을 풀면 그대로 다시 되돌릴 수 있다.
    #[test]
    fn a_locked_file_keeps_the_checkpoint_until_it_is_unlocked() {
        fn set_readonly(path: &Path, on: bool) {
            let mut perm = std::fs::metadata(path).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(path, perm).unwrap();
        }
        let dir = std::env::temp_dir().join(format!("connect-undo-locked-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fpath = dir.join("a.txt");
        std::fs::write(&fpath, "one\n").unwrap();
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&fpath, "two\n").unwrap();
        um.record_after("a.txt");
        um.commit(&id);
        um.save(&dir).unwrap();
        let ws = dir.to_str().unwrap();

        set_readonly(&fpath, true);
        let res = run_undo_action(ws, false);
        set_readonly(&fpath, false);
        assert_eq!((&res["ok"], &res["blocked"], &res["restoreFailed"]), (&json!(false), &json!(true), &json!(true)), "{res}");
        let message = res["message"].as_str().unwrap_or_default();
        assert_eq!(message.matches("a.txt").count(), 1, "the file is named once: {res}");
        assert_eq!(res["status"]["checkpoints"].as_array().map(Vec::len), Some(1), "{res}");

        assert_eq!(run_undo_action(ws, false)["ok"], true);
        assert_eq!(std::fs::read_to_string(&fpath).unwrap(), "one\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A6(검토): 잠긴 파일 때문에 막힌 Undo 는 "건너뛰기" 로 지나갈 수 있고, 결과 문구가 충돌이라고 말하지 않는다.
    /// Redo 의 실패는 글로만 알린다.
    #[test]
    fn rv_a6_a_locked_file_offers_a_skip_that_says_what_it_did() {
        fn set_readonly(path: &Path, on: bool) {
            let mut perm = std::fs::metadata(path).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(path, perm).unwrap();
        }
        let dir = std::env::temp_dir().join(format!("connect-undo-skip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fpath = dir.join("a.txt");
        std::fs::write(&fpath, "one\n").unwrap();
        let turn = |body: &str| {
            let mut um = connect_engine::undo::UndoManager::load(&dir);
            let id = um.start_prompt();
            um.record_before("a.txt");
            std::fs::write(&fpath, body).unwrap();
            um.record_after("a.txt");
            um.commit(&id);
            um.save(&dir).unwrap();
        };
        let ws = dir.to_str().unwrap();

        turn("two\n");
        set_readonly(&fpath, true);
        let blocked = run_undo_action(ws, false);
        assert_eq!((&blocked["blocked"], &blocked["restoreFailed"], &blocked["action"]), (&json!(true), &json!(true), &json!("undo")), "{blocked}");
        let skipped = run_undo_action_with_options(ws, false, blocked["checkpointId"].as_str(), false, true);
        set_readonly(&fpath, false);
        assert_eq!(skipped["ok"], true, "{skipped}");
        let message = skipped["message"].as_str().unwrap_or_default();
        assert!(!message.contains("충돌") && !message.contains("conflicting"), "a locked file is not a conflict: {message}");
        assert_eq!(skipped["status"]["checkpoints"].as_array().map(Vec::len), Some(0), "{skipped}");

        turn("three\n");
        assert_eq!(run_undo_action(ws, false)["ok"], true);
        set_readonly(&fpath, true);
        let redo = run_undo_action(ws, true);
        set_readonly(&fpath, false);
        assert_eq!((&redo["ok"], &redo["blocked"]), (&json!(false), &json!(false)), "{redo}");
        // 배너는 복원 실패에 "강제" 를 보이지 않는다.
        assert!(include_str!("overlay_enhancements.js").contains("if (!restoreFailed) actRow.appendChild(forceB);"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DT-06: `undo.json` 을 쓰지 못하면 성공만 말하지 않고 실패를 함께 알린다.
    #[cfg(windows)]
    #[test]
    fn dt06_a_failed_undo_state_save_is_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("connect-undo-save-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fpath = dir.join("a.txt");
        std::fs::write(&fpath, "one\n").unwrap();
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&fpath, "two\n").unwrap();
        um.record_after("a.txt");
        um.commit(&id);
        um.save(&dir).unwrap();
        // 읽기만 함께 허용해 연다 — 바꿔 치우기(rename)가 실패한다.
        const FILE_SHARE_READ: u32 = 1;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(connect_engine::storage::path(&dir, "undo.json"))
            .unwrap();

        let res = run_undo_action(dir.to_str().unwrap(), false);
        drop(held);
        assert_eq!(std::fs::read_to_string(&fpath).unwrap(), "one\n", "{res}");
        let reason = res["saveError"].as_str().unwrap_or_default();
        assert!(!reason.is_empty(), "{res}");
        assert!(res["message"].as_str().unwrap_or_default().contains(reason), "{res}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_ui_state_does_not_overwrite_corrupt_config() {
        let dir = std::env::temp_dir().join(format!("connect-corrupt-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        let broken = "{\"baseUrl\": \"http://127.0.0.1";
        std::fs::write(&cfg, broken).unwrap();
        let _ = save_ui_state(cfg.to_str().unwrap(), &json!({ "theme": "light" }));
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), broken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// X-06: 유효하지만 객체가 아닌 JSON(`[]`)도 `{}` 로 바꿔 덮어쓰지 않는다.
    #[test]
    fn x06_save_ui_state_does_not_overwrite_a_non_object_config() {
        let dir = std::env::temp_dir().join(format!("connect-x06-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "[1, 2]").unwrap();
        let _ = save_ui_state(cfg.to_str().unwrap(), &json!({ "theme": "light" }));
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "[1, 2]");
        // 정상 객체 설정과 빈 파일은 그대로 저장된다.
        std::fs::write(&cfg, "{\"model\":\"m\"}").unwrap();
        assert_eq!(save_ui_state(cfg.to_str().unwrap(), &json!({ "theme": "light" }))["theme"], "light");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(saved["model"], "m");
        assert_eq!(saved["desktopUi"]["theme"], "light");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RD5-8 — 일부러 비운 목록(`[]`)은 비어 있어야 하고, 키가 없을 때만 기본 템플릿을 보인다.
    #[test]
    fn rd5_8_emptied_prompt_library_stays_empty_but_missing_key_shows_defaults() {
        let dir = std::env::temp_dir().join(format!("connect-plib-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");

        std::fs::write(&cfg, r#"{"model":"m"}"#).unwrap();
        assert_eq!(prompt_library_view(cfg.to_str().unwrap())["items"].as_array().unwrap().len(), 4);

        // 화면에서 전부 지운 결과 — 앱을 다시 켜도(다시 읽어도) 비어 있어야 한다.
        save_prompt_library(cfg.to_str().unwrap(), &json!([])).unwrap();
        let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(on_disk["promptLibrary"], json!([]));
        assert_eq!(prompt_library_view(cfg.to_str().unwrap())["items"], json!([]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RD5-10 — Undo 뒤 AI 의 다음 턴이 같은 파일을 다시 쓰면 그 Redo 는 무효다: 배지에서 빠지고,
    /// 눌러도 "외부에서 변경" 이 아닌 실제 사유를 알리며 새 내용을 건드리지 않는다(강제 선택지 없음).
    #[test]
    fn rd5_10_new_ai_change_after_undo_invalidates_the_stale_redo() {
        let dir = std::env::temp_dir().join(format!("connect-redo-stale-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_str().unwrap();
        let b = dir.join("b.txt");

        // 턴 1: b.txt 생성.
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id1 = um.start_prompt();
        um.record_before("b.txt");
        std::fs::write(&b, "B v1\n").unwrap();
        um.record_after("b.txt");
        um.commit(&id1);
        um.save(&dir).unwrap();
        // 체크포인트 시각은 초 단위다 — 같은 초에 겹치지 않게 턴 1 을 과거로 옮긴다.
        let undo_json = connect_engine::storage::path(&dir, "undo.json");
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&undo_json).unwrap()).unwrap();
        doc["checkpoints"][0]["createdAt"] = json!("1000");
        std::fs::write(&undo_json, doc.to_string()).unwrap();

        let undo = run_undo_action(ws, false);
        assert_eq!(undo["ok"], true, "{undo}");
        assert!(!b.exists());
        assert_eq!(undo["status"]["redoCount"], 1);

        // 다른 파일만 바꾼 다음 턴은 b.txt 의 Redo 를 막지 않는다.
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id_other = um.start_prompt();
        um.record_before("c.txt");
        std::fs::write(dir.join("c.txt"), "C\n").unwrap();
        um.record_after("c.txt");
        um.commit(&id_other);
        um.save(&dir).unwrap();
        assert_eq!(undo_status_view(ws)["redoCount"], 1, "an unrelated change must not hide the redo");

        // 턴 2: AI 가 b.txt 를 새로 쓴다.
        let mut um = connect_engine::undo::UndoManager::load(&dir);
        let id2 = um.start_prompt();
        um.record_before("b.txt");
        std::fs::write(&b, "B NEW\n").unwrap();
        um.record_after("b.txt");
        um.commit(&id2);
        um.save(&dir).unwrap();

        let status = undo_status_view(ws);
        assert_eq!(status["redoCount"], 0, "the stale redo must no longer be offered: {status}");
        assert_eq!(status["redoCheckpoints"], json!([]));

        let redo = run_undo_action(ws, true);
        assert_eq!(redo["ok"], false, "{redo}");
        assert_eq!(redo["blocked"], false, "no force-overwrite path may be offered: {redo}");
        assert_eq!(redo["superseded"], true, "{redo}");
        let msg = redo["message"].as_str().unwrap();
        assert!(!msg.contains("외부") && !msg.contains("outside"), "must not blame an external program: {msg}");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "B NEW\n", "the newer AI content must be kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

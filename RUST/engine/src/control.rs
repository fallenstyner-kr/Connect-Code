//! 조종 파일 — 원본 `vs2022/ConnectCode.Vs2022/Engine/ControlFile.cs` 의 핵심.
//!
//! 엔진으로 들어가는 유일한 통로. 엔진은 실행 중에 250ms마다
//! `<조종 파일>.inbox/*.json` 을 이름 순으로 폴링하고, 읽기 전에 rename 으로
//! 옮긴 뒤 읽고 지운다. 이 모듈은 **쓰기** 쪽(호스트)이다.
//!
//! 형식 두 가지:
//!   { "prompts":   [ { "text": "...", "mode": "queue|inject|abort-redirect" } ] }
//!   { "responses": [ { "kind": "permission", "requestId": "...", "approved": true } ] }

use serde_json::json;
use std::path::{Path, PathBuf};

static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 조종 파일 이름에서 `.json` 을 뗀 뒤 `.inbox` — 원본 `InboxFor`.
pub fn inbox_for(control_file: &Path) -> PathBuf {
    let dir = control_file.parent().unwrap_or_else(|| Path::new("."));
    let name = control_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    dir.join(format!("{stem}.inbox"))
}

fn write_json(control_file: &Path, payload: serde_json::Value) -> std::io::Result<()> {
    if control_file.as_os_str().is_empty() {
        return Ok(());
    }
    let inbox = inbox_for(control_file);
    std::fs::create_dir_all(&inbox)?;
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!("{ts:020}-{:010}-{}.json", seq, uuid::Uuid::new_v4().simple());
    let target = inbox.join(&name);
    let temp = target.with_extension("json.tmp");
    // UTF-8 without BOM — 원본과 같은 이유(BOM 이 있으면 엔진의 JSON.parse 가 깨진다).
    std::fs::write(&temp, payload.to_string())?;
    std::fs::rename(&temp, &target)?;
    Ok(())
}

/// 프롬프트 하나 — 원본 `WritePrompt`.
pub fn write_prompt(control_file: &Path, text: &str, mode: &str) -> std::io::Result<()> {
    write_json(
        control_file,
        json!({ "prompts": [ { "text": text, "mode": mode } ] }),
    )
}

/// 웹뷰 조향 값을 엔진이 아는 셋으로 — 원본 `NormalizePromptMode`.
pub fn normalize_prompt_mode(mode: &str) -> &'static str {
    match mode {
        "inject" => "inject",
        "abort-redirect" => "abort-redirect",
        _ => "queue",
    }
}

/// 실행 중에 친 `/cancel` 인지 — 원본 `IsStopCommand`.
pub fn is_stop_command(text: &str) -> bool {
    let word = text.trim().to_lowercase();
    let word = word.strip_prefix('/').unwrap_or(&word);
    matches!(word, "cancel" | "cancelomc" | "stopomc")
}

/// 멈춤 — 원본 `WriteAbort`. 빈 텍스트로는 큐에 안 들어가므로 한 칸을 준다.
pub fn write_abort(control_file: &Path) -> std::io::Result<()> {
    write_prompt(control_file, " ", "abort-redirect")
}

/// 승인 응답 — 원본 `WritePermissionResponse`. `approved` 는 반드시 boolean.
/// `remember` — 원본 `permissionDecision.decision` 의 `allowAlways`(true) · `allowOnce`(false).
/// allowOnce 는 이번 호출만 허용하고 신뢰 저장소에 남기지 않는다.
pub fn write_permission_response(
    control_file: &Path,
    request_id: &str,
    approved: bool,
    reason: &str,
    remember: bool,
) -> std::io::Result<()> {
    write_json(
        control_file,
        json!({
            "responses": [ {
                "kind": "permission",
                "requestId": request_id,
                "approved": approved,
                "reason": reason,
                "remember": remember,
            } ]
        }),
    )
}

/// 질문 응답 — 원본 `WriteQuestionResponse`.
pub fn write_question_response(
    control_file: &Path,
    question_id: &str,
    answer: &str,
) -> std::io::Result<()> {
    write_json(
        control_file,
        json!({
            "responses": [ {
                "kind": "question",
                "questionId": question_id,
                "answer": answer,
            } ]
        }),
    )
}

/// 실행 시작 직전에 낡은 파일을 지운다 — 원본 `ClearStale`.
pub fn clear_stale(control_file: &Path) {
    let _ = std::fs::remove_file(control_file);
    let inbox = inbox_for(control_file);
    if let Ok(entries) = std::fs::read_dir(&inbox) {
        for e in entries.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 시험이 형식을 글자 그대로 확인할 수 있도록 직렬화만 따로 뗀다 — 원본 `SerializePrompt`.
pub fn serialize_prompt(text: &str, mode: &str) -> String {
    json!({ "prompts": [ { "text": text, "mode": mode } ] }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_shape() {
        let s = serialize_prompt("hello", "queue");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["prompts"][0]["text"], "hello");
        assert_eq!(v["prompts"][0]["mode"], "queue");
    }

    #[test]
    fn normalize_mode() {
        assert_eq!(normalize_prompt_mode("inject"), "inject");
        assert_eq!(normalize_prompt_mode("abort-redirect"), "abort-redirect");
        assert_eq!(normalize_prompt_mode("bogus"), "queue");
        assert_eq!(normalize_prompt_mode(""), "queue");
    }

    #[test]
    fn stop_command() {
        assert!(is_stop_command("/cancel"));
        assert!(is_stop_command("CANCEL"));
        assert!(!is_stop_command("cancel me"));
        assert!(!is_stop_command(""));
    }

    #[test]
    fn inbox_name() {
        let p = PathBuf::from("/tmp/vs2022-control.json");
        assert_eq!(inbox_for(&p), PathBuf::from("/tmp/vs2022-control.inbox"));
    }

    /// BUG-002 회귀 — `remember` 가 응답에 실려야 엔진이 allowOnce 를 기억하지 않는다.
    #[test]
    fn permission_response_carries_remember() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-remember-{}", uuid::Uuid::new_v4()));
        let ctrl = dir.join("control.json");
        write_permission_response(&ctrl, "req-1", true, "note", false).unwrap();
        let file = std::fs::read_dir(inbox_for(&ctrl))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .next()
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["responses"][0]["remember"], false);
        assert_eq!(v["responses"][0]["approved"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_read_back() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-{}", uuid::Uuid::new_v4()));
        let ctrl = dir.join("control.json");
        write_prompt(&ctrl, "hi", "queue").unwrap();
        let inbox = inbox_for(&ctrl);
        let files: Vec<_> = std::fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(files.len(), 1);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
        assert_eq!(v["prompts"][0]["text"], "hi");
        clear_stale(&ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

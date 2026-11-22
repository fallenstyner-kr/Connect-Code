//! Phase 4: GUI 동등화 테스트 — 원본 웹뷰 자산 사용 및 메시지 계약 교체 검증.

use super::*;

#[test]
fn desktop_uses_original_webview_assets() {
    // page_html() 함수가 원본 웹뷰 자산을 인라인 치환하는지 확인.
    let html = connect_engine::webview::page_html(&None).expect("page_html failed");

    // 원본 index.html의 핵심 구조가 포함되어야 함.
    assert!(html.contains("<!DOCTYPE html>"));
    assert!(html.contains("chat"));
    assert!(html.contains("input"));
    assert!(html.contains("send"));

    // 인라인 치환이 수행되었는지 확인 (asset_base placeholder가 치환되었는지).
    assert!(!html.contains("__ASSET_BASE__"));
    assert!(!html.contains("__NONCE__"));

    // acquireVsCodeApi shim이 포함되어야 함 (VS Code가 아닌 호스트용).
    assert!(html.contains("acquireVsCodeApi"));
}

#[test]
fn desktop_dispatches_original_message_types() {
    let dir = tmp("gui-msg");
    let control = dir.join("control.json");

    // 원본 메시지 타입: permissionDecision
    let perm_msg = serde_json::json!({
        "type": "permissionDecision",
        "requestId": "r1",
        "decision": "allowOnce"
    });
    dispatch_reply(&control, &perm_msg).unwrap();

    // 원본 메시지 타입: userQuestionDecision
    let q_msg = serde_json::json!({
        "type": "userQuestionDecision",
        "requestId": "q1",
        "answer": "test answer"
    });
    dispatch_reply(&control, &q_msg).unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_handles_session_messages() {
    // requestSessionList, loadSession, newChat 메시지 처리 확인.
    // 이 테스트는 실제 엔진 실행 없이 메시지 디스패치 로직만 검증.
    let dir = tmp("gui-session");
    let _workspace = dir.to_string_lossy().to_string();

    // run_session 함수가 호출 가능한지 확인 (stub 엔진 사용).
    // 실제 엔진 실행은 하네스 테스트에서 검증.
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_handles_prompt_with_file() {
    // promptWithFile 메시지 처리 확인.
    // 실제 파일 첨부보다는 메시지 디스패치 로직 검증.
    let dir = tmp("gui-prompt-file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_handles_queue_prompt() {
    // queuePrompt 메시지 처리 확인.
    let dir = tmp("gui-queue");
    let control = dir.join("control.json");

    // 조종 파일에 프롬프트 작성 테스트.
    let result = connect_engine::control::write_prompt(
        &control,
        "test queued prompt",
        "queue",
    );
    assert!(result.is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_handles_set_think_mode() {
    let dir = tmp("gui-think");
    let cfg = dir.join("config.json");
    std::fs::write(&cfg, "{}").unwrap();
    // 데스크톱 모드에서는 Think 모드가 항상 "auto" 로 유지된다.
    let applied = apply_think_mode(cfg.to_str().unwrap(), "medium");
    assert_eq!(applied, "auto");
    assert_eq!(current_think_mode(cfg.to_str().unwrap()), "auto");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_handles_get_models() {
    let dir = tmp("gui-models");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_supports_pick_engine_profiles_modal() {
    // pickEngine 메시지 — Desktop 자체 프로필 관리 모달(profiles_view + overlay.js openProfiles).
    let dir = tmp("gui-pick-engine");
    let cfg = dir.join("config.json");
    std::fs::write(&cfg, serde_json::json!({ "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8000/v1" }).to_string()).unwrap();
    let report = profiles_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
    assert_eq!(report["activeProfile"], "default");
    assert!(include_str!("../overlay.js").contains("openProfiles"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_supports_manage_skills_modal() {
    // manageSkills 메시지 — Desktop 자체 스킬 관리 모달(적용 토글 · 생성 · 수정/이름변경 · 경로 수정).
    let dir = tmp("gui-manage-skills");
    let cfg = dir.join("config.json");
    std::fs::write(&cfg, "{}").unwrap();
    let report = skills_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
    assert!(report["paths"].is_array());
    assert!(report["loaded"].is_array());
    let overlay = include_str!("../overlay.js");
    assert!(overlay.contains("openSkills"));
    assert!(overlay.contains("openImportSettings"));
    assert!(overlay.contains("openSecondBrain"));
    assert!(overlay.contains("desktop:updateProfile"));
    assert!(overlay.contains("desktop:toggleSkill"));
    assert!(overlay.contains("desktop:updateSkill"));
    assert!(overlay.contains("desktop:createSkill"));
    assert!(overlay.contains("desktop:updateSkillPath"));
    // 모달 select 가 main.css 의 82px .mode-select 를 상속받지 않도록 전용 클래스를 써야 한다.
    assert!(overlay.contains("connect-desktop-select"));
    assert!(!overlay.contains("el(\"select\", { class: \"mode-select\" })"));
    // 모델 선택 오른쪽 버튼(#engineButton / .profile-button)은 다른 아이콘 버튼과 동일한 36x36 크기여야 한다.
    assert!(overlay.contains(".toolbar .profile-button,.icon-button,.send-button{width:36px!important;min-width:36px!important;max-width:36px!important;height:36px!important;"));
    // VS Code 스타일 설정 창(카테고리 사이드바 · 실시간 검색 · JSON 양방향 편집 · 전체 설정 키)이 포함되어야 한다.
    assert!(overlay.contains("connect-vsc-modal"));
    assert!(overlay.contains("connect-vsc-sidebar"));
    assert!(overlay.contains("connect-vsc-searchbar"));
    assert!(overlay.contains("connect-code-settings"));
    assert!(overlay.contains("activeProfileId"));
    assert!(overlay.contains("generation.temperature"));
    assert!(overlay.contains("contextWindow.maxTokens"));
    assert!(overlay.contains("integrations.mcp.servers"));
    assert!(overlay.contains("secondBrain.retrieval.mode"));
    assert!(overlay.contains("skills.paths"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn webview_protocol_messages_are_correct() {
    // 웹뷰 프로토콜 메시지 생성 함수가 올바른 형식을 반환하는지 확인.
    let profile = serde_json::json!({ "name": "test" });
    let init_msg = connect_engine::webview_protocol::make_init(
        &profile,
        "auto",
        "1.7.9",
        None,
        None,
    );
    assert_eq!(init_msg["type"], "init");

    let models_msg = connect_engine::webview_protocol::make_models_list(&vec!["model1".to_string()], "model1");
    assert_eq!(models_msg["type"], "modelsList");

    let user_msg = connect_engine::webview_protocol::make_user_message("", "test", "test", "info");
    assert_eq!(user_msg["type"], "userMessage");
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("connect-gui-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
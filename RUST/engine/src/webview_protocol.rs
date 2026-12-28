//! 웹뷰 프로토콜 계약 — 원본 `src/ui/webview/types.ts`(`HostToWebview`) 와 일치.
//!
//! 이 모듈은 엔진이 내보내는 모든 웹뷰 메시지 타입을 정의하고,
//! 각 타입의 필드 모양이 원본과 일치하는지 검증하는 시험을 제공한다.
//!
//! 원본 기준: `D:\0.Mac_backup\Connect-Code_GUI\src\ui\webview\types.ts`
//! (커밋 444e4cb, v8.1.0-336, 2026-11-12)

use serde_json::{json, Value};

/// HostToWebview 메시지 타입 — 원본과 1:1 대응.
pub fn make_stream_start() -> Value {
    json!({ "type": "streamStart" })
}

/// `streamStart` + 이번 차례가 처리하는 화면 지시 id (원본 `webviewRenderer` — `turnPromptIds` 가 있을 때만 싣는다).
pub fn make_stream_start_with_ids(prompt_ids: Option<&[String]>) -> Value {
    match prompt_ids {
        Some(ids) => json!({ "type": "streamStart", "promptIds": ids }),
        None => make_stream_start(),
    }
}

pub fn make_stream_chunk(value: &str) -> Value {
    json!({ "type": "streamChunk", "value": value })
}

pub fn make_reasoning_chunk(value: &str) -> Value {
    json!({ "type": "reasoningChunk", "value": value })
}

pub fn make_usage(input: u64, output: u64, max: u64) -> Value {
    json!({
        "type": "usage",
        "inputTokens": input,
        "outputTokens": output,
        "maxTokens": max,
    })
}

pub fn make_tool_start(id: &str, name: &str, input: &Value) -> Value {
    json!({
        "type": "toolStart",
        "toolUse": { "id": id, "name": name, "input": input },
    })
}

/// 도구 결과 — 원본 `main.js` 계약: `renderToolEnd(msg.toolUse, msg.result)`.
///
/// 원본 화면은 `msg.toolUse.id` 로 시작 카드를 찾고 `result.data`(명령 · stdout · stderr ·
/// exitCode)와 `result.content` 를 읽는다. `toolUse` 가 없으면 화면이 TypeError 로
/// 그 메시지를 버려서 도구 결과가 아예 보이지 않는다. `toolUseId` 는 기존 소비자용으로 남긴다.
pub fn make_tool_end(id: &str, ok: bool, result: &Value) -> Value {
    json!({
        "type": "toolEnd",
        "toolUseId": id,
        "toolUse": { "id": id },
        "ok": ok,
        "result": tool_result_view(ok, result),
    })
}

/// 엔진의 도구 결과를 원본 화면이 읽는 모양(`{ ok, content, data }`)으로 맞춘다.
/// 이미 `content` 나 `data` 가 있으면 그대로 두고 `ok` 만 채운다.
fn tool_result_view(ok: bool, result: &Value) -> Value {
    match result {
        Value::Object(map) if map.contains_key("content") || map.contains_key("data") => {
            let mut v = result.clone();
            if v.get("ok").is_none() {
                v["ok"] = json!(ok);
            }
            v
        }
        Value::Object(_) => json!({ "ok": ok, "content": "", "data": result }),
        Value::String(s) => json!({ "ok": ok, "content": s }),
        Value::Null => json!({ "ok": ok, "content": "" }),
        other => json!({ "ok": ok, "content": other.to_string() }),
    }
}

pub fn make_tool_error(id: &str, name: &str, message: &str) -> Value {
    json!({
        "type": "toolEnd",
        "toolUseId": id,
        "toolUse": { "id": id, "name": name },
        "ok": false,
        "name": name,
        "result": json!({ "ok": false, "content": message, "error": message }),
    })
}

pub fn make_permission_preparing(request_id: &str) -> Value {
    json!({ "type": "permissionPreparing", "requestId": request_id })
}

pub fn make_permission_request(
    request_id: &str,
    reason: &str,
    detail: &str,
    critical: bool,
    tool_name: &str,
    tool_input: &Value,
) -> Value {
    let scope = crate::trust::tool_scope_for_input(tool_name, tool_input);
    let bash_unbounded = tool_name == "bash"
        && crate::trust::bash_command_prefix(tool_input["command"].as_str().unwrap_or("")).is_none();
    json!({
        "type": "permissionRequest",
        "request": {
            "requestId": request_id,
            "reason": reason,
            "detail": detail,
            "critical": critical,
            // 원본 `main.js` 는 critical || cannotRemember 일 때 Allow Always 를 뺀다.
            "cannotRemember": critical || bash_unbounded,
            "allowAlwaysScope": scope,
            "allowForRunLabel": "Allow everything for this run",
            "toolUse": { "id": request_id, "name": tool_name, "input": tool_input },
        }
    })
}

pub fn make_permission_resolved(request_id: &str, decision: &str) -> Value {
    json!({
        "type": "permissionResolved",
        "requestId": request_id,
        "decision": decision,
    })
}

pub fn make_permission_denied(tool_name: &str, tool_input: &Value, reason: &str) -> Value {
    json!({
        "type": "permissionDenied",
        "toolUse": { "id": "", "name": tool_name, "input": tool_input },
        "reason": reason,
    })
}

pub fn make_permission_canceled(request_id: &str) -> Value {
    json!({ "type": "permissionCanceled", "requestId": request_id })
}

pub fn make_user_question(
    request_id: &str,
    question: &str,
    options: &[&str],
    default_answer: Option<&str>,
) -> Value {
    json!({
        "type": "userQuestion",
        "event": {
            "requestId": request_id,
            "question": question,
            "options": options,
            "defaultAnswer": default_answer,
            "timeoutMs": 300_000,
            "status": "paused",
        }
    })
}

pub fn make_user_question_canceled(request_id: &str) -> Value {
    json!({ "type": "userQuestionCanceled", "requestId": request_id })
}

pub fn make_retry(attempt: u32, total: u32, error: &str) -> Value {
    json!({
        "type": "retry",
        "event": {
            "attempt": attempt,
            "total": total,
            "errorSummary": error,
        }
    })
}

pub fn make_recovery(event: &Value) -> Value {
    json!({ "type": "recovery", "event": event })
}

pub fn make_failure(event: &Value) -> Value {
    json!({ "type": "failure", "event": event })
}

pub fn make_agent_status(event: &Value) -> Value {
    json!({ "type": "agentStatus", "event": event })
}

pub fn make_lane_event(event: &Value) -> Value {
    json!({ "type": "laneEvent", "event": event })
}

pub fn make_slash_result(result: &Value) -> Value {
    json!({ "type": "slashResult", "result": result })
}

pub fn make_final_answer(value: &str) -> Value {
    json!({ "type": "finalAnswer", "value": value })
}

pub fn make_stream_end() -> Value {
    json!({ "type": "streamEnd" })
}

pub fn make_queue(running: bool, queued: u32) -> Value {
    json!({ "type": "queue", "running": running, "queued": queued })
}

pub fn make_focus_input(notice: &str) -> Value {
    json!({ "type": "focusInput", "notice": notice })
}

pub fn make_incomplete_run(run_id: &str, stop_reason: &str) -> Value {
    json!({
        "type": "incompleteRun",
        "runId": run_id,
        "stopReason": stop_reason,
    })
}

pub fn make_attachment(path: &str, name: &str, size: u64) -> Value {
    json!({
        "type": "attachment",
        "path": path,
        "name": name,
        "size": size,
    })
}

pub fn make_error(message: &str) -> Value {
    json!({ "type": "error", "message": message })
}

pub fn make_progress(task_id: &str, stage: &str, title: &str, status: &str, update_key: Option<&str>) -> Value {
    let mut msg = json!({
        "type": "progress",
        "event": {
            "taskId": task_id,
            "stage": stage,
            "title": title,
            "status": status,
        }
    });
    if let Some(k) = update_key {
        msg["event"]["updateKey"] = json!(k);
    }
    msg
}

pub fn make_task_state(item_type: &str, id: &str, action: &str, status: &str, detail: &str) -> Value {
    json!({
        "type": "taskState",
        "event": {
            "itemType": item_type,
            "id": id,
            "action": action,
            "status": status,
            "detail": detail,
        }
    })
}

pub fn make_user_message(run_id: &str, message: &str, title: &str, level: &str) -> Value {
    json!({
        "type": "userMessage",
        "event": {
            "runId": run_id,
            "message": message,
            "title": title,
            "level": level,
        }
    })
}

// === Phase 1: 호스트가 내는 메시지 (엔진이 처리해야 함) ===

pub fn make_init(
    active_profile: &Value,
    mode: &str,
    version: &str,
    context_max_tokens: Option<u64>,
    think_mode: Option<&Value>,
) -> Value {
    let mut msg = json!({
        "type": "init",
        "activeProfile": active_profile,
        "mode": mode,
        "version": version,
    });
    if let Some(t) = context_max_tokens {
        msg["contextMaxTokens"] = json!(t);
    }
    if let Some(t) = think_mode {
        msg["thinkMode"] = t.clone();
    }
    msg
}

/// 원본 `main.js` 의 `modelsList` 계약: `{ value: [모델이름...], selected }`.
/// 객체 배열로 내보내면 웹뷰가 `[object Object]` 를 렌더링한다.
pub fn make_models_list(models: &[String], selected: &str) -> Value {
    json!({ "type": "modelsList", "value": models, "selected": selected })
}

pub fn make_goal(event: &Value) -> Value {
    json!({ "type": "goal", "event": event })
}

pub fn make_plan(event: &Value) -> Value {
    json!({ "type": "plan", "event": event })
}

pub fn make_workflow(event: &Value) -> Value {
    json!({ "type": "workflow", "event": event })
}

pub fn make_context_window(event: &Value) -> Value {
    json!({ "type": "contextWindow", "event": event })
}

pub fn make_prompt_delivery(event: &Value) -> Value {
    json!({ "type": "promptDelivery", "event": event })
}

pub fn make_settings_changed(event: &Value) -> Value {
    json!({ "type": "settingsChanged", "event": event })
}

pub fn make_config_notice(event: &Value) -> Value {
    json!({ "type": "configNotice", "event": event })
}

pub fn make_runtime_event(event: &Value) -> Value {
    json!({ "type": "runtimeEvent", "event": event })
}

pub fn make_session_list(sessions: &[Value]) -> Value {
    json!({ "type": "sessionList", "sessions": sessions })
}

pub fn make_session_restored(session_id: &str, messages: &[Value]) -> Value {
    json!({ "type": "sessionRestored", "sessionId": session_id, "messages": messages })
}

pub fn make_restore_messages(messages: &[Value]) -> Value {
    json!({ "type": "restoreMessages", "messages": messages })
}

pub fn make_clear_chat() -> Value {
    json!({ "type": "clearChat" })
}

pub fn make_inject_prompt(text: &str) -> Value {
    json!({ "type": "injectPrompt", "text": text })
}

pub fn make_output_visibility(visible: bool) -> Value {
    json!({ "type": "outputVisibility", "visible": visible })
}

pub fn make_optional_ui(event: &Value) -> Value {
    json!({ "type": "optionalUi", "event": event })
}

pub fn make_i18n_update(bundle: &Value) -> Value {
    json!({ "type": "i18n:update", "bundle": bundle })
}

pub fn make_status(event: &Value) -> Value {
    json!({ "type": "status", "event": event })
}

pub fn make_stream_replace(text: &str) -> Value {
    json!({ "type": "streamReplace", "text": text })
}

// === 계약 시험 ===

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_start_carries_prompt_ids_only_when_given() {
        assert_eq!(make_stream_start_with_ids(None), json!({ "type": "streamStart" }));
        assert_eq!(make_stream_start_with_ids(Some(&[])), json!({ "type": "streamStart", "promptIds": [] }));
        assert_eq!(
            make_stream_start_with_ids(Some(&["a1".to_string(), "b-2".to_string()])),
            json!({ "type": "streamStart", "promptIds": ["a1", "b-2"] })
        );
    }

    #[test]
    fn stream_start_shape() {
        let msg = make_stream_start();
        assert_eq!(msg["type"], "streamStart");
    }

    #[test]
    fn stream_chunk_shape() {
        let msg = make_stream_chunk("hello");
        assert_eq!(msg["type"], "streamChunk");
        assert_eq!(msg["value"], "hello");
    }

    #[test]
    fn usage_shape() {
        let msg = make_usage(100, 50, 1000);
        assert_eq!(msg["type"], "usage");
        assert_eq!(msg["inputTokens"], 100);
        assert_eq!(msg["outputTokens"], 50);
        assert_eq!(msg["maxTokens"], 1000);
    }

    #[test]
    fn tool_start_shape() {
        let msg = make_tool_start("tc-1", "read_file", &json!({ "path": "f.txt" }));
        assert_eq!(msg["type"], "toolStart");
        assert_eq!(msg["toolUse"]["id"], "tc-1");
        assert_eq!(msg["toolUse"]["name"], "read_file");
    }

    #[test]
    fn permission_request_shape() {
        let msg = make_permission_request("req-1", "test", "detail", true, "bash", &json!({}));
        assert_eq!(msg["type"], "permissionRequest");
        assert_eq!(msg["request"]["requestId"], "req-1");
        assert_eq!(msg["request"]["cannotRemember"], true);
        // critical 이 아닌 카드는 Allow Always 를 낼 수 있어야 한다.
        let ok = make_permission_request("req-2", "test", "detail", false, "write_file", &json!({}));
        assert_eq!(ok["request"]["cannotRemember"], false);
        assert_eq!(msg["request"]["allowForRunLabel"], "Allow everything for this run");
    }

    #[test]
    fn user_question_shape() {
        let msg = make_user_question("q-1", "question?", &["yes", "no"], Some("yes"));
        assert_eq!(msg["type"], "userQuestion");
        assert_eq!(msg["event"]["requestId"], "q-1");
        assert_eq!(msg["event"]["timeoutMs"], 300_000);
        assert_eq!(msg["event"]["status"], "paused");
    }

    #[test]
    fn init_shape() {
        let profile = json!({ "id": "default", "label": "Default", "engine": "openai", "model": "gpt-4" });
        let msg = make_init(&profile, "edit", "1.7.9", Some(128000), None);
        assert_eq!(msg["type"], "init");
        assert_eq!(msg["activeProfile"]["id"], "default");
        assert_eq!(msg["mode"], "edit");
        assert_eq!(msg["version"], "1.7.9");
        assert_eq!(msg["contextMaxTokens"], 128000);
    }

    #[test]
    fn models_list_shape() {
        let models = vec!["gpt-4".to_string(), "gpt-3.5".to_string()];
        let msg = make_models_list(&models, "gpt-4");
        assert_eq!(msg["type"], "modelsList");
        assert_eq!(msg["value"].as_array().unwrap().len(), 2);
        assert_eq!(msg["value"][0], "gpt-4");
        assert_eq!(msg["selected"], "gpt-4");
    }
}
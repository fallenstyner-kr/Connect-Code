//! 웹뷰 렌더러 — 원본 `src/cli/webviewRenderer.ts` + `src/ui/host/RuntimeEventForwarder.ts` 의 핵심.
//!
//! 엔진 이벤트를 **웹뷰 프로토콜 메시지**로 번역해서 stdout 에 JSON Lines 로 낸다.
//! 호스트(하네스 · 데스크톱)는 줄을 **그대로** WebView2 에 넣기만 한다 — 번역은
//! 여기서 한 번만 한다(원본의 "하나의 엔진" 규율).
//!
//! 웹뷰가 기대하는 메시지 형식(`HostToWebview`):
//!   streamStart · streamChunk · reasoningChunk · usage · toolStart · toolEnd ·
//!   permissionPreparing · permissionRequest · permissionResolved · userQuestion ·
//!   userQuestionCanceled · retry · progress · recovery · contextWindow ·
//!   promptDelivery · failure · taskState · agentStatus · laneEvent · userMessage ·
//!   error · goal · plan · multi-edit · slashResult · finalAnswer · streamEnd ·
//!   queue · focusInput · incompleteRun · attachment

use crate::config::{Language, Settings};
use crate::i18n;
use crate::tty_output::TtyOutput;
use serde_json::{json, Value};
use std::collections::HashMap;

/// 시험용 — `run_command` 안의 화면 메시지를 그 실행을 돌리는 스레드 것만 모은다.
#[cfg(test)]
pub(crate) static RUN_EVENTS: std::sync::Mutex<Option<(std::thread::ThreadId, Vec<Value>)>> = std::sync::Mutex::new(None);

/// 웹뷰로 내보내는 렌더러.
pub struct WebviewRenderer {
    language: Language,
    max_tokens: u32,
    /// 도구 호출 id → 이미 보인 도구(원본 `activeToolUses`).
    active_tool_uses: HashMap<String, Value>,
    started: bool,
    last_error: Option<String>,
    relit: bool,
    card_wait_timeout_ms: u64,
    /// `--output-format tty` 일 때만 `Some`.
    tty: Option<TtyOutput>,
    /// --output-format json 모드 여부 (A-4): 종료 시 원본 `RuntimeSummary` (`type: "summary" ) 줄을 함께 낸다.
    json_mode: bool,
    /// 카드로 이미 보인 명령의 답.
    shown_reply: Option<String>,
    /// 지금 요청 중인 모델 호출이 화면에 흘린 답 — 다시 요청하면 이만큼을 거둔다 (43차 QA).
    attempt_text: String,
    /// 이번 차례가 처리하는 호스트 화면 지시 id (원본 `turnPromptIds`). `Some` 이면 `streamStart` 에 `promptIds` 로 싣는다 —
    /// 웹뷰 출력 전용(빈 배열도 싣는다: 화면이 "id 를 아는 엔진" 임을 구분하는 표지).
    turn_prompt_ids: Option<Vec<String>>,
    /// 이번 `streamEnd` 뒤에도 같은 실행이 이어진다 — [`Self::continue_after_summary`].
    continues: bool,
    #[cfg(test)]
    pub(crate) captured: Option<Vec<Value>>,
}

fn cleanup_before_forced_exit() {
    crate::tools::cancel_all_background_jobs();
    crate::mcp_pool::shared_pool().shutdown_all();
    crate::model_server::shutdown_all();
    if let Ok(mut mgr) = crate::p15_mcp_skill::shared_manager().try_lock() {
        mgr.stop_all();
    }
}

/// 실패한 하위 에이전트를 알리는 한 줄. 실패가 아닌 상태면 `None`.
fn agent_failure_line(event: &Value) -> Option<String> {
    let status = event["status"].as_str()?;
    if !matches!(status, "error" | "failed" | "fallback") {
        return None;
    }
    let name = event["name"].as_str().or_else(|| event["agentId"].as_str()).unwrap_or("?");
    let reason = event["message"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    // 병렬 · 후처리의 결과는 메인이 답을 끝낸 뒤에 나온다 — 대신 처리할 메인이 없다(plan/49 M-15).
    let main_is_done = matches!(event["stage"].as_str(), Some("PARALLEL" | "POST_PROCESS"));
    let next = if status == "fallback" && !main_is_done {
        i18n::tr(" 메인 에이전트가 대신 처리합니다.", " The main agent handles it instead.")
    } else {
        String::new()
    };
    Some(i18n::tr(
        &format!("connect-engine: 하위 에이전트 '{name}' 실패: {reason}{next}"),
        &format!("connect-engine: sub-agent '{name}' failed: {reason}{next}"),
    ))
}

impl WebviewRenderer {
    pub fn new(settings: &Settings, host_language: &Option<String>) -> Self {
        let locale: String = host_language
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| std::env::var("LANG").unwrap_or_default());
        let language = i18n::resolve_language(settings.language, &locale);
        WebviewRenderer {
            language,
            max_tokens: settings.max_tokens,
            active_tool_uses: HashMap::new(),
            started: false,
            last_error: None,
            relit: false,
            card_wait_timeout_ms: 300_000,
            tty: None,
            json_mode: false,
            shown_reply: None,
            attempt_text: String::new(),
            turn_prompt_ids: None,
            continues: false,
            #[cfg(test)]
            captured: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_capturing(settings: &Settings) -> Self {
        let mut r = Self::new(settings, &Some("en".into()));
        r.captured = Some(Vec::new());
        r
    }

    /// 상주 엔진이 설정을 다시 읽었을 때 — 카드 문구의 언어와 토큰 한도를 새 설정에 맞춘다.
    pub fn refresh_settings(&mut self, settings: &Settings, host_language: &Option<String>) {
        let locale: String = host_language
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| std::env::var("LANG").unwrap_or_default());
        self.language = i18n::resolve_language(settings.language, &locale);
        self.max_tokens = settings.max_tokens;
    }

    /// 이번 차례의 호스트 화면 지시 id — `None` 이면 `streamStart` 에 싣지 않는다.
    pub fn set_turn_prompt_ids(&mut self, ids: Option<Vec<String>>) {
        self.turn_prompt_ids = ids;
    }

    /// --output-format json 모드 설정 (A-4).
    pub fn set_json_mode(&mut self, json_mode: bool) {
        self.json_mode = json_mode;
    }

    /// 터미널 출력인가 — 이때 안내는 사람이 읽는 줄로 stderr 에 나간다.
    pub fn is_tty(&self) -> bool {
        self.tty.is_some()
    }

    /// 원본 `ttyRenderer` 는 답을 stdout, 진행을 stderr 로 낸다 — 출력 규칙은 [`TtyOutput`].
    pub fn set_tty(&mut self, tty: bool) {
        // 파이프 · 파일로 받는 stdout 은 지울 수 없는 실패 시도를 남기지 않게 차례가 끝날 때 쓴다.
        self.tty = tty.then(|| TtyOutput::new(!std::io::IsTerminal::is_terminal(&std::io::stdout())));
    }

    fn write(&mut self, message: Value) {
        #[cfg(test)]
        if let Some(buf) = &mut self.captured {
            buf.push(message);
            return;
        }
        #[cfg(test)]
        if let Some((thread, buf)) = RUN_EVENTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            if *thread == std::thread::current().id() {
                buf.push(message);
                return;
            }
        }
        if let Some(tty) = &mut self.tty {
            if tty
                .render(&message, &mut std::io::stdout(), &mut std::io::stderr())
                .is_err()
            {
                // 받는 쪽(파이프)이 닫혔다 — 아래 JSON 경로와 같이 정리 후 끝낸다.
                cleanup_before_forced_exit();
                std::process::exit(1);
            }
            return;
        }
        let line = message.to_string();
        if Self::write_stdout_line(&line).is_err() {
            // 이 쓰기가 실패했다는 것은 이 줄을 받아 옮길 래퍼가 죽었다는 뜻이다 (Plan A-6 ·
            // 05-Rust-구현상세 §2.4 권장안). 조용히 살아있지 않고 스스로 끝난다 — Windows 는
            // 자식을 강제종료하지 않으면 자식이 살아남는다.
            // shortcut: 다음 이벤트를 쓸 때 검출한다 — 이벤트 없는 유휴 런은 검출이 지연된다.
            // 지연이 문제면 PID 폴링(B 안) 으로 승격.
            // eprintln 은 stderr 가 죽으면 패닉 — 여기선 그 경로이므로 조용히 끝난다 (exit code 가 신호).
            cleanup_before_forced_exit();
            std::process::exit(1);
        }
    }

    /// stdout 에 한 줄 — 실패를 돌려준다 (호출자가 종료 판단을 하게). 기존 `let _ =` 는 이 판단을 삼켰다.
    fn write_stdout_line(line: &str) -> std::io::Result<()> {
        use std::io::Write;
        let mut out = std::io::stdout();
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
        out.flush()
    }

    /// 엔진 이벤트 한 개를 웹뷰 메시지로.
    /// 게이지(W-06)의 기준을 **컨텍스트 창**으로 정한다 — `settings.max_tokens` 는 출력 상한이라
    /// 그 값으로 나누면 눈금이 부풀어 오른다. 송신 전 게이트가 해석한 창을 여기서 넘긴다.
    pub fn set_window(&mut self, window_tokens: u32) {
        if window_tokens > 0 {
            self.max_tokens = window_tokens;
        }
    }

    /// 실제 턴 진입 시 아직 `streamStart` 를 내지 않았다면 즉시 1회 송출한다.
    pub fn ensure_started(&mut self) {
        if !self.started {
            self.started = true;
            let msg = crate::webview_protocol::make_stream_start_with_ids(self.turn_prompt_ids.as_deref());
            self.write(msg);
        }
    }

    /// 곧 낼 `streamEnd` 에 `continues` 를 싣는다 — 대기하던 지시로 같은 실행이 이어져, 호스트는 끝으로 읽지 않는다.
    pub fn continue_after_summary(&mut self) {
        self.continues = true;
    }

    pub fn event(&mut self, event: &Value) {
        let typ = event["type"].as_str().unwrap_or("");
        let was_started = self.started;
        self.ensure_started();
        // 명령줄에서는 하위 에이전트의 실패를 stderr 에도 적는다 — 화면 호스트는 에이전트 카드로 보인다.
        if typ == "agentStatus" && (self.json_mode || self.tty.is_some()) {
            if let Some(line) = agent_failure_line(event) {
                eprintln!("{line}");
            }
        }
        match typ {
            "text-delta" => {
                let text = event["text"].as_str().or(event["delta"].as_str()).unwrap_or("");
                self.attempt_text.push_str(text);
                let msg = crate::webview_protocol::make_stream_chunk(text);
                self.write(msg);
            }
            "reasoning-delta" => {
                let text = event["text"].as_str().unwrap_or("");
                let msg = crate::webview_protocol::make_reasoning_chunk(text);
                self.write(msg);
            }
            "message-stop" => {} // 원본과 같이 아무것도 안 낸다.
            "usage" => {
                let input = event["usage"]["inputTokens"].as_u64().unwrap_or(0);
                let output = event["usage"]["outputTokens"].as_u64().unwrap_or(0);
                // RC5-13(실행 QA 5차): 엔진이 이벤트에 실은 컨텍스트 창(`maxTokens`)을 기준으로 쓴다.
                // 예전엔 턴 루프의 `set_window` 를 거치지 않는 슬래시 명령 경로(`/compact` 등)에서
                // 출력 상한(`settings.max_tokens`)으로 나눠 게이지가 100% 를 넘었다.
                if let Some(window) = event["usage"]["maxTokens"].as_u64().filter(|w| *w > 0) {
                    self.set_window(window.min(u32::MAX as u64) as u32);
                }
                let mut msg = crate::webview_protocol::make_usage(input, output, self.max_tokens as u64);
                if let Some(val) = msg.as_object_mut() {
                    for k in ["ttftMs", "elapsedMs", "tokensPerSec", "model"] {
                        if let Some(v) = event["usage"].get(k).filter(|v| !v.is_null()) {
                            val.insert(k.into(), v.clone());
                        }
                    }
                }
                self.write(msg);
            }
            "tool-call" => {
                let id = event["toolCallId"].as_str().unwrap_or("").to_string();
                let name = event["name"].as_str().unwrap_or("").to_string();
                let input = event.get("input").cloned().unwrap_or(json!({}));
                let view = json!({ "id": id, "name": name, "input": input });
                self.active_tool_uses.insert(id.clone(), view.clone());
                let msg = crate::webview_protocol::make_tool_start(&id, &name, &input);
                self.write(msg);
            }
            "tool-result" => {
                let id = event["toolCallId"].as_str().unwrap_or("").to_string();
                let view = self
                    .active_tool_uses
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| tool_view_from_event(&id, event));
                let result = event.get("result").cloned().unwrap_or(json!(null));
                let mut msg = crate::webview_protocol::make_tool_end(&id, true, &result);
                msg["toolUse"] = view;
                self.write(msg);
            }
            "tool-error" => {
                let id = event["toolCallId"].as_str().unwrap_or("").to_string();
                let view = self
                    .active_tool_uses
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| tool_view_from_event(&id, event));
                let msg = i18n::translate(event["message"].as_str().unwrap_or(""), self.language);
                let result = event.get("result").cloned().unwrap_or(json!({ "message": msg }));
                let refused = tool_error_was_not_run(event);
                // 엔진이 붙인 안내(큰 파일 나눠 읽기) — 카드에는 이것을 오류 색 없이 보이고, 원문은 `data.message` 에 남긴다.
                let notice = event["notice"].as_str();
                let mut r = json!({
                    "ok": false,
                    "content": notice.unwrap_or(&msg),
                    "data": result,
                });
                if notice.is_some() {
                    r["guided"] = json!(true);
                } else if refused {
                    r["refused"] = json!(true);
                }
                let mut msg = crate::webview_protocol::make_tool_end(&id, false, &r);
                // 화면은 `toolUse.name` 으로 카드 제목을 만든다 — id 만 실으면 시작 카드가 없는
                // 경로(승인 거부 등)에서 "Tool result - undefined" 가 된다 (QA 2026-11-21 BUG-024).
                msg["toolUse"] = view;
                self.write(msg);
            }
            "permission-request" => {
                let request_id = event["requestId"].as_str().unwrap_or("").to_string();
                let reason = i18n::translate(
                    event["reason"].as_str().unwrap_or(""),
                    self.language,
                );
                let input = event.get("input").cloned().unwrap_or(json!({}));
                let critical = event["critical"].as_bool().unwrap_or(false);
                let msg = crate::webview_protocol::make_permission_preparing(&request_id);
                self.write(msg);
                let tool_name = event["tool"].as_str().unwrap_or("");
                let mut msg = crate::webview_protocol::make_permission_request(
                    &request_id, &reason, &stringify(&input), critical, tool_name, &input,
                );
                // 엔진이 "기억할 수 없음" 을 따로 알려 주면 그것을 쓴다 (삭제 · 작업공간 밖 쓰기).
                if let Some(cannot) = event["cannotRemember"].as_bool() {
                    msg["request"]["cannotRemember"] = json!(cannot || critical);
                }
                // 엔진이 정한 기억 범위(작업 폴더 훅·MCP 승인 등)가 있으면 카드에 그것을 보인다.
                if let Some(scope) = event["allowAlwaysScope"].as_str() {
                    msg["request"]["allowAlwaysScope"] = json!(scope);
                }
                // 응답 대기 상한 — 카드가 남은 시간을 센다 (N-6).
                if let Some(ms) = event["timeoutMs"].as_u64().filter(|m| *m > 0) {
                    msg["request"]["timeoutMs"] = json!(ms);
                }
                // W-07: 버튼 글자는 원본이 엔진이 준 라벨을 그대로 쓰기 때문에,
                // 언어를 아는 여기서 번역한다(프로토콜 모듈은 언어를 모른다).
                if let Some(label) = msg["request"]["allowForRunLabel"].as_str() {
                    let t = i18n::translate(label, self.language);
                    msg["request"]["allowForRunLabel"] = json!(t);
                }
                // 화면 전송 동의 카드 — 허용은 곧 "이번 실행 동안"이라 화면이 버튼 하나를 그렇게 적는다.
                if event["runScoped"] == true {
                    msg["request"]["runScoped"] = json!(true);
                    if let Some(obj) = msg["request"].as_object_mut() {
                        obj.remove("allowForRunLabel");
                    }
                }
                // plan_skydive: 데스크톱 입력 카드 — 화면이 단계·창·미리보기를 그린다. "이번 실행 허용" 라벨은 지운다.
                if let Some(desktop) = event.get("desktop") {
                    msg["request"]["desktop"] = desktop.clone();
                    if let Some(obj) = msg["request"].as_object_mut() {
                        obj.remove("allowForRunLabel");
                    }
                }
                self.write(msg);
            }
            // plan_skydive: 화면 제어 중 표시 — 호스트가 캡처 제외·Esc 중지를 켜고 끈다.
            "desktop-session" => {
                let mut message = json!({ "type": "desktopSession", "active": event["active"].as_bool().unwrap_or(false) });
                if event["fold"] == true {
                    message["fold"] = json!(true);
                }
                // P4-8: 백그라운드면 대상 앱 이름 — 표시 문구가 달라진다.
                if let Some(app) = event["background"].as_str() {
                    message["background"] = json!(app);
                }
                self.write(message);
            }
            // P4-4: 비상 정지 — 화면이 배너를 띄우고 호스트가 대기 중인 지시를 입력칸으로 되돌린다.
            "desktop-emergency-stop" => {
                self.write(json!({ "type": "desktopEmergencyStop", "hooksLost": event["hooksLost"].as_bool().unwrap_or(false) }));
            }
            // P4-1: 화면 표시 — 호스트의 덧씌움 창이 그린다.
            "desktop-mark" => {
                self.write(json!({ "type": "desktopMark", "marks": event["marks"].clone(), "display": event["display"].clone(), "ttlMs": event["ttlMs"].clone() }));
            }
            // P4-9: Dry-run 미리보기 — 화면에만 그린다(누를 것이 없다).
            "desktop-dry-run-preview" => {
                self.write(json!({
                    "type": "desktopDryRunPreview",
                    "desktop": event["desktop"].clone(),
                    "wouldNeedApproval": event["wouldNeedApproval"].as_bool().unwrap_or(false),
                }));
            }
            "permission-result" => {
                let request_id = event["requestId"].as_str().unwrap_or("").to_string();
                let decision = if event["approved"].as_bool().unwrap_or(false) {
                    "allowOnce"
                } else {
                    "deny"
                };
                let msg = crate::webview_protocol::make_permission_resolved(&request_id, decision);
                self.write(msg);
            }
            "user-question" => {
                let request_id = event["questionId"].as_str().unwrap_or("").to_string();
                let question = event["question"].as_str().unwrap_or("").to_string();
                let options: Vec<&str> = event["choices"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|o| o.as_str()).collect())
                    .unwrap_or_default();
                let default_answer = event["defaultAnswer"].as_str();
                let mut msg = crate::webview_protocol::make_user_question(
                    &request_id, &question, &options, default_answer,
                );
                // 카드의 남은 시간은 엔진이 실제로 기다리는 시간이다(LOOP-7) — 없으면 기본 300초.
                if let Some(ms) = event["timeoutMs"].as_u64().filter(|ms| *ms > 0) {
                    msg["event"]["timeoutMs"] = json!(ms);
                }
                self.write(msg);
            }
            "user-answer" => {
                // W-1(코드감사 2026-12-03): 답변 확인(answered:true)에도 빈 질문 모양의
                // `make_user_question`을 썼더니 새 질문과 구분이 안 돼 호스트가 또 물었다.
                // 답변/취소 둘 다 "이 질문은 끝났다"는 신호일 뿐이라 같은 settle 이벤트를
                // 쓴다 — 웹뷰는 이미 답변 순간 카드를 settled 로 표시해 뒤늦은 settle 은
                // 무시한다(`isQuestionSettled` 가드, `webview/main.js`).
                let request_id = event["questionId"].as_str().unwrap_or("").to_string();
                let msg = crate::webview_protocol::make_user_question_canceled(&request_id);
                self.write(msg);
            }
            "retry" => {
                // 엔진 루프는 값을 `event` 안에 담아 보낸다(`attempt`·`total`·`errorSummary`).
                // 바깥 필드만 읽으면 화면에 `재시도 ?/? —` 로 나온다 (QA BUG-004).
                let e = payload(event);
                let attempt = e["attempt"].as_u64().unwrap_or(0) as u32;
                let total = e["total"].as_u64().or(e["maxAttempts"].as_u64()).unwrap_or(0) as u32;
                let error = i18n::translate(
                    e["errorSummary"].as_str().or(e["message"].as_str()).unwrap_or(""),
                    self.language,
                );
                let msg = crate::webview_protocol::make_retry(attempt, total, &error);
                self.write(msg);
            }
            "progress" | "contextWindow" | "promptDelivery" | "taskState" | "agentStatus" | "laneEvent" | "userMessage" | "goal" | "plan" | "multi-edit" | "streamReplace" | "injectPrompt" | "settingsChanged" | "configNotice" | "runtimeEvent" | "optionalUi" | "outputVisibility" | "i18nUpdate" => {
                let mut v = event.clone();
                v["createdAt"] = event.get("timestamp").cloned().unwrap_or(Value::Null);
                let msg = match typ {
                    // 엔진이 보낸 필드를 **그대로** 전달한다 — 원본 `main.js` 의
                    // `renderProgress` 는 `event.stage` 가 없으면 카드를 아예 그리지
                    // 않는다 (빈 문자열로 채우면 진행 알림이 화면에서 사라진다).
                    "progress" => {
                        let e = event.get("event").cloned().unwrap_or(Value::Null);
                        let mut msg = crate::webview_protocol::make_progress(
                            e["taskId"].as_str().unwrap_or(""),
                            e["stage"].as_str().unwrap_or(""),
                            e["title"].as_str().unwrap_or(""),
                            e["status"].as_str().unwrap_or(""),
                            e["updateKey"].as_str(),
                        );
                        // 원본이 읽는 나머지 필드 (출력 · 계속 제안 · 중지 사유).
                        if let Some(d) = e.get("detail").or_else(|| e.get("result")) {
                            msg["event"]["detail"] = d.clone();
                        }
                        for key in ["continuationPrompt", "stopReason"] {
                            if let Some(v) = e.get(key) {
                                msg["event"][key] = v.clone();
                            }
                        }
                        msg
                    }
                    "contextWindow" => crate::webview_protocol::make_context_window(&v),
                    "promptDelivery" => crate::webview_protocol::make_prompt_delivery(&v),
                    // Q-33: 다섯 칸을 모두 빈 문자열로 버리지 않고 이벤트의 값을 싣는다.
                    "taskState" => {
                        let e = payload(event);
                        let field = |k: &str| e[k].as_str().unwrap_or("").to_string();
                        crate::webview_protocol::make_task_state(
                            &field("itemType"),
                            &field("id"),
                            &field("action"),
                            &field("status"),
                            &field("detail"),
                        )
                    }
                    "agentStatus" => crate::webview_protocol::make_agent_status(&v),
                    "laneEvent" => crate::webview_protocol::make_lane_event(&v),
                    // 내용을 버리지 않는다 — 빈 값으로 채우면 안내가 빈 카드가 된다 (QA BUG-021).
                    "userMessage" => {
                        let e = payload(event);
                        crate::webview_protocol::make_user_message(
                            e["runId"].as_str().unwrap_or(""),
                            &i18n::translate(e["message"].as_str().unwrap_or(""), self.language),
                            e["title"].as_str().unwrap_or(""),
                            e["level"].as_str().unwrap_or("info"),
                        )
                    }
                    "goal" => crate::webview_protocol::make_goal(&v),
                    "plan" => crate::webview_protocol::make_plan(&v),
                    "multi-edit" => crate::webview_protocol::make_workflow(&v),
                    _ => json!({ "type": typ, "event": v }),
                };
                self.write(msg);
            }
            "recovery" => {
                let mut v = event.clone();
                if let Some(e) = v.get_mut("errorSummary").and_then(|x| x.as_str()) {
                    v["errorSummary"] = json!(i18n::translate(e, self.language));
                }
                let msg = crate::webview_protocol::make_recovery(&v);
                self.write(msg);
            }
            "failure" => {
                let mut v = event.clone();
                if let Some(f) = v.get_mut("failure").and_then(|x| x.as_object_mut()) {
                    if let Some(m) = f.get("message").and_then(|x| x.as_str()) {
                        f["message"] = json!(i18n::translate(m, self.language));
                    }
                }
                let msg = crate::webview_protocol::make_failure(&v);
                self.write(msg);
            }
            "status" => {
                let msg = i18n::translate(event["message"].as_str().unwrap_or(""), self.language);
                let task_id = event["runId"].as_str().unwrap_or("");
                let update_key = event["updateKey"].as_str();
                let p = crate::webview_protocol::make_progress(task_id, &msg, &msg, "running", update_key);
                self.write(p);
            }
            "session" => {
                let id = event["sessionId"].as_str().unwrap_or("");
                let action = event["action"].as_str().unwrap_or("");
                let ts = crate::webview_protocol::make_task_state("session", id, action, "completed", action);
                self.write(ts);
            }
            "error" => {
                // 사유는 `event.message` 에 온다 — 바깥만 읽으면 빈 `오류` 가 된다 (QA BUG-004).
                let raw = payload(event)["message"].as_str().unwrap_or("").to_string();
                let msg = i18n::translate(&raw, self.language);
                // 사유가 비면 여기서는 내지 않는다 — 실행 끝의 `summary()` 가 일반 문구를 낸다.
                self.last_error = if msg.trim().is_empty() { None } else { Some(msg.clone()) };
                if self.last_error.is_some() {
                    let msg2 = crate::webview_protocol::make_error(&msg);
                    self.write(msg2);
                }
                // 원본과 같이: 이미 실행 중이던 `error` 뒤에는 실행 중을 다시 켠다.
                if was_started {
                    self.relit = true;
                    let q = crate::webview_protocol::make_queue(true, 0);
                    self.write(q);
                }
            }
            "undo" => {
                let level = if matches!(event["status"].as_str(), Some("blocked") | Some("failed")) {
                    "warning"
                } else {
                    "info"
                };
                let run_id = event["runId"].as_str().unwrap_or("");
                let message = event["message"].as_str().unwrap_or("");
                let title = format!("undo:{}", event["action"].as_str().unwrap_or(""));
                let msg = crate::webview_protocol::make_user_message(run_id, message, &title, level);
                self.write(msg);
            }
            // 17차 QA(2026-12-04, BUG-1): 머리글 갱신용 웹뷰 프로토콜 메시지 — `progress` 등 위의
            // "엔진 이벤트" 번역 목록에 없어 `_ => {}` 로 조용히 버려졌다(대화창 `/rename` 뒤
            // `#chatTitle` 미갱신). `ui-session rename` CLI 브리지(`main.rs`)가 직접 찍는 것과
            // 같은 꼴을 그대로 전달한다 — 번역할 "엔진 이벤트" 필드가 따로 없다.
            "sessionTitle" => {
                let msg = json!({ "type": "sessionTitle", "title": event["title"].as_str().unwrap_or("") });
                self.write(msg);
            }
            _ => {}
        }
    }

    /// 모델 없이 답한 명령의 글 — 화면에 한 번만 보인다 (BUG-610). 터미널의 성공 답은
    /// `summary()` 가 stdout 에 쓴다.
    pub fn command_reply(&mut self, message: &str, failed: bool) {
        self.ensure_started();
        if self.tty.is_some() && !failed {
            return;
        }
        self.event(&json!({
            "type": "userMessage",
            "event": { "message": message, "level": if failed { "error" } else { "info" } },
        }));
        self.reply_shown(message, failed);
    }

    /// 이 답은 카드로 이미 보였다 — `summary()` 가 답으로 다시 내지 않는다.
    /// JSON 출력은 읽는 프로그램을 위해 항상 `finalAnswer` 를 낸다.
    pub fn reply_shown(&mut self, text: &str, failed: bool) {
        if !self.json_mode && (self.tty.is_none() || failed) {
            self.shown_reply = Some(text.to_string());
        }
    }

    /// 슬래시 명령 결과 — 원본 `slash()`.
    pub fn slash(&mut self, result: &Value) {
        self.settle_relit();
        if let Some(text) = result["text"].as_str() {
            let mut r = json!({ "kind": "text", "text": text });
            if let Some(actions) = result["actions"].as_array() {
                if !actions.is_empty() {
                    r["actions"] = json!(actions);
                }
            }
            let msg = crate::webview_protocol::make_slash_result(&r);
            self.write(msg);
        } else {
            let json_result = json!({ "kind": "json", "value": result });
            let msg = crate::webview_protocol::make_slash_result(&json_result);
            self.write(msg);
        }
    }

    /// 모델 호출 하나를 시작한다 — `discard_attempt` 가 거둘 범위의 시작점.
    pub fn begin_attempt(&mut self) {
        self.attempt_text.clear();
    }

    /// 지금 시도가 화면에 낸 글 (49차 BUG-032).
    pub fn attempt_text(&self) -> &str {
        &self.attempt_text
    }

    /// 같은 답을 다시 요청하기 전에, 실패한 시도가 흘린 부분 답을 화면에서 거둔다. 거두지 않으면 끊긴 글과
    /// 다시 받은 글이 나란히 남았다 (43차 QA). 중단·최종 실패 때는 부르지 않는다 — 부분 답이 남아야 한다.
    pub fn discard_attempt(&mut self) {
        let partial = std::mem::take(&mut self.attempt_text);
        if !partial.is_empty() {
            self.write(json!({ "type": "streamReplace", "rawText": partial, "replacement": "" }));
        }
    }

    /// 호스트 안내 — 원본 `notice()`.
    pub fn notice(&mut self, text: &str) {
        let msg = crate::webview_protocol::make_focus_input(text);
        self.write(msg);
    }

    /// 대기열 — 원본 `queue()`.
    pub fn queue(&mut self, size: usize, cancelled_all: bool, returned: &[String]) {
        if cancelled_all && !returned.is_empty() {
            let notice = match self.language {
                Language::Ko => format!(
                    "실행을 멈췄습니다. 대기 중이던 글 {}개는 실행하지 않고 입력칸으로 되돌렸습니다.",
                    returned.len()
                ),
                _ => format!(
                    "Stopped. {} queued message(s) were not run and are back in the input box.",
                    returned.len()
                ),
            };
            self.write(json!({
                "type": "focusInput",
                "restoreText": returned.join("\n\n"),
                "notice": notice,
            }));
        }
        self.relit = true;
        let q = crate::webview_protocol::make_queue(true, size as u32);
        self.write(q);
    }

    /// 실행의 끝 — 원본 `summary()`.
    pub fn summary(&mut self, text: &str, success: bool, stop_reason: &str) {
        let repeated = self.shown_reply.take().as_deref() == Some(text);
        if !text.is_empty() && !repeated {
            let msg = crate::webview_protocol::make_final_answer(text);
            self.write(msg);
        }
        if !success {
            if let Some(desc) = describe_run_stop(stop_reason, self.last_error.as_deref(), self.language) {
                // 방금 낸 사유와 같은 글이면 다시 내지 않는다.
                if self.last_error.as_deref() != Some(desc.as_str()) {
                    let mut msg = crate::webview_protocol::make_error(&desc);
                    if let Some(cause) = self.last_error.as_deref() {
                        msg["cause"] = json!(cause);
                    }
                    // 사용자가 멈춘 것은 오류가 아니다 — 화면이 "오류" 대신 "중지됨" 카드로 그리게 알린다 (36차 QA).
                    if stop_reason == "aborted" {
                        msg["stopReason"] = json!("aborted");
                    }
                    // 반복 한도는 오류가 아니라 이어 갈 수 있는 일시 중지다 — "오류" 카드로 그리지 않게 알린다.
                    if stop_reason == "max-iterations" {
                        msg["stopReason"] = json!("max-iterations");
                    }
                    self.write(msg);
                }
            }
        }
        self.settle_relit();
        let mut msg = crate::webview_protocol::make_stream_end();
        if std::mem::take(&mut self.continues) {
            msg["continues"] = json!(true);
        }
        self.write(msg);
        if self.json_mode {
            let mut line = json!({
                "type": "summary",
                "success": success,
                "stopReason": stop_reason,
                "text": text,
            });
            // 실패한 실행의 요약만 읽는 프로그램도 사유를 알게 한다 — 예전엔 `text` 가 비어 있고 사유는
            // 앞의 `error` 줄에만 있었다 (37차 QA BUG-1210-010). `text` 는 답 그대로 둔다.
            if !success {
                let reason = self
                    .last_error
                    .clone()
                    .or_else(|| describe_run_stop(stop_reason, None, self.language));
                if let Some(reason) = reason.filter(|r| !r.trim().is_empty()) {
                    line["error"] = json!(reason);
                }
            }
            self.write(line);
        }
        self.started = false;
        self.last_error = None;
    }

    /// 실행이 끝을 못 봤다 — 원본 `offerContinue()`.
    pub fn offer_continue(&mut self, run_id: &str, stop_reason: &str, continuation_prompt: &str) {
        let msg = crate::webview_protocol::make_incomplete_run(run_id, stop_reason);
        self.write(msg);
        self.write(json!({
            "type": "progress",
            "event": {
                "taskId": run_id,
                "stage": "incomplete",
                "title": crate::i18n::tr("실행이 끝나지 않았습니다", "Run incomplete"),
                "status": "paused",
                "stopReason": stop_reason,
                "continuationPrompt": continuation_prompt,
            }
        }));
    }

    fn settle_relit(&mut self) {
        if self.relit {
            self.relit = false;
            let q = crate::webview_protocol::make_queue(false, 0);
            self.write(q);
        }
    }
}

/// 이벤트의 본문 — 엔진 루프는 `{type, event:{…}}` 로, 일부 호출자는 평평하게 보낸다.
fn payload(event: &Value) -> &Value {
    match event.get("event") {
        Some(e) if e.is_object() => e,
        _ => event,
    }
}

/// 시작 이벤트(`tool-call`)를 보지 못한 도구의 화면용 `toolUse` — 이벤트의 `name` · `input` 을 쓴다.
fn tool_view_from_event(id: &str, event: &Value) -> Value {
    json!({
        "id": id,
        "name": event["name"].as_str().unwrap_or("tool"),
        "input": event.get("input").cloned().unwrap_or(json!({})),
    })
}

/// 원본 `toolErrorWasNotRun` — 실행 전 거절인가.
fn tool_error_was_not_run(event: &Value) -> bool {
    if event.get("result").is_some() && event["result"] != Value::Null {
        return false;
    }
    if event.get("policyDenied").map(|v| v.is_string()).unwrap_or(false) {
        return true;
    }
    let msg = event["message"].as_str().unwrap_or("");
    msg.starts_with("Tool '") && msg.contains("was not run")
}

/// 원본 `stringify` — 문자열은 그대로, 나머지는 pretty JSON.
fn stringify(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

/// 서버가 돌려준 상태 코드에 맞는 한 줄 안내 — 원문(`provider 413 ...`)만 보이면 무엇을 해야 하는지 알 수 없다(QA BUG-007).
/// `provider `·`http ` 뒤의 코드만 본다(토큰 수 같은 숫자에 걸리지 않게).
fn http_status_hint(err: &str, is_en: bool) -> &'static str {
    let m = err.to_lowercase();
    let status = |code: &str| ["provider ", "http "].iter().any(|p| m.contains(&format!("{p}{code}")));
    match (status("404"), status("413"), status("429") || status("503") || status("529")) {
        (true, _, _) => if is_en { "Check that baseUrl ends with /v1 and that the model name exists on the server." } else { "서버 주소가 /v1 로 끝나는지, 모델 이름이 서버에 있는지 확인하세요." },
        (_, true, _) => if is_en { "The request is too large for the server. Compact the chat (/compact) or start a new one." } else { "요청이 서버 한도보다 큽니다. /compact 로 대화를 줄이거나 새 대화를 시작하세요." },
        (_, _, true) => if is_en { "The server is busy. Wait a moment and try again." } else { "서버가 바쁩니다. 잠시 뒤 다시 시도하세요." },
        _ => "",
    }
}

/// `provider 500 Internal Server Error: …` 에서 모델 서버가 돌려준 상태 코드. 오류 글 속의 다른 숫자(`Used 39401`)는 보지 않는다.
fn provider_status(err: &str) -> Option<u16> {
    let rest = err.to_lowercase();
    let at = rest.find("provider ")? + "provider ".len();
    let digits: String = rest[at..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok().filter(|_| digits.len() == 3)
}

/// 모델 서버가 5xx 나 429(바쁨)를 돌려준 오류의 상태 코드.
pub(crate) fn server_error_status(err: &str) -> Option<u16> {
    provider_status(err).filter(|code| *code == 429 || (500..600).contains(code))
}

/// 실행이 오류로 끝날 때 요약이 보일 설명 — 터미널이 원문보다 먼저 같은 글을 쓴다.
pub(crate) fn explain_error(err: &str) -> Option<String> {
    let lang = if crate::i18n::tr("ko", "en") == "ko" { Language::Ko } else { Language::En };
    describe_run_stop("error", Some(err), lang)
}

/// 원본 `describeRunStop` 의 핵심 — 설정 오류와 연결 오류를 가른다.
fn describe_run_stop(stop_reason: &str, last_error: Option<&str>, lang: Language) -> Option<String> {
    let err = last_error.unwrap_or("");
    let is_en = lang == Language::En;
    let status = provider_status(err);
    let (message, hint) = if matches!(status, Some(401 | 403)) {
        // 서버가 적은 이유(`model not allowed` 등)도 보인다 — 키 문제가 아닐 수 있다.
        return Some(if is_en {
            format!("API key was rejected.\nCheck the API key: Settings › Profiles in the app, or `set-api-key` / CONNECT_CODE_API_KEY for the command line.\n({err})")
        } else {
            format!("API 키가 거부되었습니다.\nAPI 키를 확인하세요 (앱: 설정 › 프로필 / 명령줄: `set-api-key` 또는 환경변수 CONNECT_CODE_API_KEY).\n({err})")
        });
    } else if err.contains("error decoding response body") {
        // reqwest 가 스트림 중간에 끊긴 소켓(RST 등)을 이 문구로 낸다. 서버는 응답을 시작했으므로
        // 주소·키 문제가 아니다 — "연결할 수 없음"으로 안내하면 엉뚱한 설정을 뒤진다 (F-8).
        return Some(if is_en {
            format!("The model server closed the connection while answering, so the reply is incomplete.\nThe server answered, so baseUrl and the API key are fine — it may have crashed, run out of memory, or been restarted. Check the server log and try again.\n({err})")
        } else {
            format!("모델 서버가 답하는 도중 연결을 끊어 답이 중간에서 끊겼습니다.\n서버가 응답을 시작했으므로 주소·API 키 문제는 아닙니다. 서버가 종료되었거나 메모리가 부족했을 수 있으니 서버 로그를 확인한 뒤 다시 시도하세요.\n({err})")
        });
    } else if err.contains(crate::provider::CONNECTION_CLOSED) {
        // 연결은 됐는데 답이 없었다. https 서버를 http 로 적었을 때도 그렇다.
        let text = if is_en {
            "The model server closed the connection without answering.\nThe address is reachable, so the server may have crashed on this request, run out of memory, or been restarted. Check the server log and try again. If it happens on every request, check http/https and the port in baseUrl."
        } else {
            "모델 서버가 답을 보내지 않고 연결을 끊었습니다.\n주소에는 연결됐으므로, 서버가 이 요청을 처리하다 종료되었거나 메모리가 부족했을 수 있습니다. 서버 로그를 확인한 뒤 다시 시도하세요. 요청마다 그러면 baseUrl 의 http/https 와 포트를 확인하세요."
        };
        return Some(if err.starts_with(text) { err.to_string() } else { format!("{text}\n({err})") });
    } else if status.is_none() && ["fetch failed", "connection", "error sending request", "(baseUrl)"].iter().any(|sign| err.contains(sign)) {
        // 원인 글도 함께 보인다 — 주소 오타인지 서버가 꺼졌는지 구분할 수 있어야 한다.
        return Some(if is_en {
            format!(
                "Stopped because the model server could not be reached.\nCheck baseUrl, model, and API key in Settings › General · Connection · Profiles (or 🔌 Profiles).\n({err})"
            )
        } else {
            format!(
                "모델 서버와 통신하지 못해 실행이 멈췄습니다.\n설정 › 일반 · 연결 · 프로필 (또는 상단 🔌 프로필)에서 주소·모델 이름·API 키를 확인하세요.\n({err})"
            )
        });
    } else if stop_reason == "max-iterations" {
        if is_en {
            (
                "Paused at the iteration limit (each model reply or /goal round counts once). A progress summary is shown above when the model could write one.",
                "Press Continue to resume from it, or raise maxIterations in Settings if long tasks hit this often.",
            )
        } else {
            (
                "반복 한도에 도달해 작업을 일시 중지했습니다(모델 응답 한 번, /goal 한 번이 각각 1회입니다). 진행 상황 정리가 있으면 위에 나와 있습니다.",
                "'이어서 진행'을 누르면 거기서 이어 갑니다. 긴 작업에서 자주 닿으면 설정의 maxIterations 를 높이세요.",
            )
        }
    } else if stop_reason == "aborted" {
        if is_en {
            ("Run was stopped by the user.", "")
        } else {
            ("사용자가 실행을 중지했습니다.", "")
        }
    } else if stop_reason == "error" {
        // 서버가 5xx 를 돌려줬다 — 영어 원문만 보이지 않게 현재 언어로 먼저 알리고 원문은 괄호로 남긴다(48차 BUG-008).
        if let Some(status) = server_error_status(err) {
            let lead = match (matches!(status, 429 | 503 | 529), is_en) {
                (true, true) => format!("The model server is busy (HTTP {status}). Wait a moment, then continue."),
                (true, false) => format!("모델 서버가 바쁩니다(HTTP {status}). 잠시 뒤 이어서 진행하세요."),
                (false, true) => format!("The model server returned an error (HTTP {status}). Check the server log, then continue."),
                (false, false) => format!("모델 서버가 오류(HTTP {status})를 돌려줬습니다. 서버 로그를 확인한 뒤 이어서 진행하세요."),
            };
            return Some(format!("{lead}\n({err})"));
        }
        (
            if err.is_empty() {
                if is_en { "An error occurred during the run." } else { "실행 중 오류가 발생했습니다." }
            } else {
                err
            },
            http_status_hint(err, is_en),
        )
    } else {
        return None;
    };
    if hint.is_empty() {
        Some(message.to_string())
    } else {
        Some(format!("{message}\n{hint}"))
    }
}

// ---------------------------------------------------------------- 웹뷰 페이지 · 초기 메시지

/// 웹뷰 페이지 HTML — 원본 `ui-html` 의 출력.
///
/// 원본 자산 4종(`index.html` · `main.css` · `messaging.js` · `formatter.js` · `main.js`)을
/// 한 장으로 만든다. 자리 표시(`__NONCE__` · `__CSP_SOURCE__` · `__STYLE_URI__` ·
/// `__MESSAGING_URI__` · `__FORMATTER_URI__` · `__MAIN_URI__`)는 원본 `WebviewHtml.ts` 와 같다.
///
/// - `asset_base` 없음 (데스크톱 · 하네스): CSS/JS 를 **본문에 인라인**한다. 외부 로드 0.
/// - `asset_base` 있음 (VS 2022 등 자산을 직접 서빙하는 호스트): 그 주소를 가리키는 URI 를 쓴다.
///
/// 두 경우 모두 `acquireVsCodeApi` 심을 맨 앞에 싣는다 — `messaging.js` 가 그것을 부른다.
pub fn page_html(asset_base: &Option<String>) -> anyhow::Result<String> {
    let mut html = include_str!("../../webview/index.html").to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let shim_tag = format!("<script nonce=\"{nonce}\">{ACQUIRE_API_SHIM}</script>");

    match asset_base.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        Some(base) => {
            let base = if base.ends_with('/') { base.to_string() } else { format!("{base}/") };
            html = html.replace("__CSP_SOURCE__", &base);
            html = html.replace("__STYLE_URI__", &format!("{base}main.css"));
            // 심은 첫 스크립트 앞에 한 번만.
            html = html.replacen(
                "<script nonce=\"__NONCE__\" src=\"__MESSAGING_URI__\">",
                &format!("{shim_tag}\n  <script nonce=\"__NONCE__\" src=\"__MESSAGING_URI__\">"),
                1,
            );
            html = html.replace("__MESSAGING_URI__", &format!("{base}messaging.js"));
            html = html.replace("__FORMATTER_URI__", &format!("{base}formatter.js"));
            html = html.replace(
                "<script nonce=\"__NONCE__\" src=\"__MAIN_URI__\"></script>",
                &format!(
                    "<script nonce=\"__NONCE__\" src=\"{base}main.js\"></script>\n  <script nonce=\"__NONCE__\" src=\"{base}agentManagerModal.js\"></script>"
                ),
            );
            html = html.replace("__MAIN_URI__", &format!("{base}main.js"));
            // 외부 스크립트는 nonce 만으로는 주소 허용이 안 되는 호스트가 있어 출처도 연다.
            html = html.replace(
                "script-src 'nonce-__NONCE__'",
                &format!("script-src 'nonce-__NONCE__' {base}"),
            );
        }
        None => {
            html = html.replace("__CSP_SOURCE__", "'self'");
            html = html.replace(
                "<link rel=\"stylesheet\" href=\"__STYLE_URI__\">",
                &format!("<style>{}</style>", include_str!("../../webview/main.css")),
            );
            let inline = |src: &str| format!("<script nonce=\"{nonce}\">{}</script>", escape_inline_script(src));
            // 문구 묶음 — 원본 `src/i18n/{en,ko}.ts` 를 JSON 으로 옮긴 사본.
            let i18n = format!(
                "window.__connectI18n = {{ en: {}, ko: {} }};",
                include_str!("../../webview/i18n/en.json").trim(),
                include_str!("../../webview/i18n/ko.json").trim(),
            );
            html = html.replace(
                "<script nonce=\"__NONCE__\" src=\"__MESSAGING_URI__\"></script>",
                &format!(
                    "{}\n  {shim_tag}\n  {}",
                    inline(&i18n),
                    inline(include_str!("../../webview/messaging.js"))
                ),
            );
            html = html.replace(
                "<script nonce=\"__NONCE__\" src=\"__FORMATTER_URI__\"></script>",
                &inline(include_str!("../../webview/formatter.js")),
            );
            html = html.replace(
                "<script nonce=\"__NONCE__\" src=\"__MAIN_URI__\"></script>",
                &inline(include_str!("../../webview/main.js")),
            );
        }
    }
    html = html.replace("__NONCE__", &nonce);
    Ok(html)
}

/// 인라인 `<script>` 안에서 HTML 파서가 스크립트를 일찍 닫지 않게 한다 (SEC-M02: 대소문자 무관).
fn escape_inline_script(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 8 <= bytes.len() && bytes[i..i + 8].eq_ignore_ascii_case(b"</script") {
            out.push_str("<\\/");
            out.push_str(&src[i + 2..i + 8]);
            i += 8;
        } else if i + 4 <= bytes.len() && &bytes[i..i + 4] == b"<!--" {
            out.push_str("<\\!--");
            i += 4;
        } else if let Some(ch) = src[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// `acquireVsCodeApi` 심 — VS Code 가 아닌 호스트(wry · WebView2)에서 원본 `messaging.js` 가 돈다.
/// wry 는 `window.ipc.postMessage(문자열)`, WebView2 는 `chrome.webview.postMessage(객체)`.
const ACQUIRE_API_SHIM: &str = r#"
(function () {
  if (typeof window.acquireVsCodeApi === "function") return;
  var state = null;
  // 화면 문구 — 인라인 페이지는 문구 묶음을 함께 싣고 `i18n:get` 에 스스로 답한다.
  // (VS Code 는 확장이 답한다. 데스크톱 · 하네스에는 그 답을 해 줄 호스트 코드가 없어서
  //  답이 없으면 화면에 `label.you` 같은 키 이름이 그대로 보인다.)
  function answerI18n() {
    var all = window.__connectI18n;
    if (!all) return false;
    var locale = (window.__connectLocale || navigator.language || "en");
    var ko = String(locale).toLowerCase().indexOf("ko") === 0;
    var bundle = {};
    var k;
    for (k in all.en) bundle[k] = all.en[k];
    if (ko) for (k in all.ko) bundle[k] = all.ko[k];
    // 호스트가 자기에게 맞지 않는 문구를 바꿀 수 있다 (예: 데스크톱의 "VS Code 설정 열기").
    var over = window.__connectI18nOverride;
    if (over) {
      for (k in (over.en || {})) bundle[k] = over.en[k];
      if (ko) for (k in (over.ko || {})) bundle[k] = over.ko[k];
    }
    setTimeout(function () {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "i18n:update", bundle: bundle, locale: ko ? "ko-KR" : "en-US" }
      }));
    }, 0);
    return true;
  }
  function send(msg) {
    if (msg && msg.type === "i18n:get" && answerI18n()) return;
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(msg));
    } else if (window.chrome && window.chrome.webview) {
      window.chrome.webview.postMessage(msg);
    }
  }
  window.acquireVsCodeApi = function () {
    return {
      getState: function () { return state; },
      setState: function (s) { state = s; return s; },
      postMessage: send
    };
  };
  // 호스트 → 화면: 데스크톱 · 하네스는 `window.__onMessage('<json>')` 로 넣는다.
  // 원본 화면은 `message` 이벤트를 듣는다 — 그 사이를 잇는다.
  window.__onMessage = function (raw) {
    var data = raw;
    if (typeof raw === "string") {
      try { data = JSON.parse(raw); } catch (e) { return false; }
    }
    window.dispatchEvent(new MessageEvent("message", { data: data }));
    return true;
  };
})();
"#;

/// `init` 메시지 — 원본 `ui-init` 의 첫 줄.
pub fn init_message(settings: &Settings) -> Value {
    json!({
        "type": "init",
        "settings": {
            "engine": settings.engine.as_str(),
            "baseUrl": settings.base_url,
            "model": settings.model,
            "mode": settings.mode.as_str(),
            "permissionMode": settings.permission_mode.as_str(),
            "outputLanguage": settings.output_language.as_str(),
            "language": settings.language.as_str(),
            "maxIterations": settings.max_iterations,
            "maxTokens": settings.max_tokens,
        },
        "modes": crate::schema::OPERATION_MODES, // plan/43 R-22: 하드코딩 목록에는 `auto` 가 빠져 있었다
        "permissionModes": ["readOnly", "workspaceWrite", "dangerFullAccess"],
        "engines": ["openai-compat", "anthropic"],
        "slashCommands": crate::slash::SlashCommandRegistry::new().quickpicks(),
        // W-3(코드감사 2026-12-03): 웹뷰(`main.js`)는 `init`/`settingsChanged`의
        // `msg.thinkMode`가 있을 때만 Think 선택기 낙관적 잠금을 푼다. 이 줄이 없으면
        // (VS2022 호스트가 CLI `ui-init`을 그대로 띄워 쓰는 경로) 선택기를 한 번만
        // 바꿔도 다시 열기 전까지 영원히 잠긴다. 데스크톱의 `desktop_think_mode_state`와
        // 같은 모양으로 맞춘다.
        "thinkMode": think_mode_state(&settings.think),
    })
}

/// `thinkMode` 상태 — `init`/`settingsChanged`가 공유하는 모양(데스크톱 `desktop_think_mode_state`와 동일).
fn think_mode_state(configured: &str) -> Value {
    json!({
        "configuredMode": if configured.is_empty() { "auto" } else { configured },
        "alwaysBudget": 32768,
        "availability": "supported",
        "reason": "configured",
        "appliesTo": "next-run",
    })
}

/// `i18n:update` 페이로드 — 원본 `UiHtmlCommand.ts::renderUiI18n` (help 가 광고하는 `ui-i18n` 커맨드,
/// 원본 C# `UiHtmlLoader.LoadI18n` 이 이 커맨드를 부른다). 반환 형태는 원본과 같게 `{type,bundle,locale}`.
///
/// shortcut: 번들 사본(`webview/i18n/{en,ko}.json`, 155키) 은 원본(227키) 보다 작다 —
/// plan/정리.md L1709 "원본 ko/en 번들을 옮기고" 가 🟡 로 이미 등재한 자리. 여기는 커맨드 배선만.
pub fn i18n_message(settings: &Settings, host_language: &Option<String>) -> Value {
    let locale = i18n::resolve_language(settings.language, host_language.as_deref().unwrap_or(""));
    let en: Value =
        serde_json::from_str(include_str!("../../webview/i18n/en.json").trim()).unwrap_or(json!({}));
    let bundle = if locale == Language::Ko {
        // 원본 `webviewI18nBundle`: ko 는 `{ ...en, ...ko }`.
        let ko: Value =
            serde_json::from_str(include_str!("../../webview/i18n/ko.json").trim()).unwrap_or(json!({}));
        let mut merged = en;
        if let (Some(m), Some(k)) = (merged.as_object_mut(), ko.as_object()) {
            for (k, v) in k {
                m.insert(k.clone(), v.clone());
            }
        }
        merged
    } else {
        en
    };
    json!({ "type": "i18n:update", "bundle": bundle, "locale": locale.as_str() })
}

/// `modelsList` 메시지 — 원본 `ui-init` 의 두 번째 줄.
/// 원본 `main.js` 계약은 `{ value: [모델이름...], selected }` 이다.
pub fn models_list_message(settings: &Settings) -> Value {
    let selected = settings.model.clone();
    json!({ "type": "modelsList", "value": [], "selected": selected })
}

/// 새 대화 — 원본 `ui-session new`.
pub fn session_new_message() -> Value {
    json!({ "type": "session", "action": "new", "sessionId": null })
}

/// 지금 대화를 다시 그림 — 원본 `ui-session restore`.
pub fn session_restore_message(_session_file: &std::path::Path) -> Value {
    json!({ "type": "session", "action": "restore" })
}

/// 대화 열기 — 원본 `ui-session load <id>`.
pub fn session_load_message(session_file: &std::path::Path, id: &str) -> Value {
    let history = read_session_history(session_file, id);
    json!({
        "type": "session",
        "action": "load",
        "sessionId": id,
        "history": history,
    })
}

/// 세션 파일에서 대화 이력을 읽는다.
fn read_session_history(session_file: &std::path::Path, id: &str) -> Vec<Value> {
    let raw = match std::fs::read_to_string(session_file) {
        Ok(r) => r,
        Err(_) => return vec![],
    };
    let v: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    v["conversations"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["id"] == id))
        .map(crate::session::transcript_of)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    /// N-08 — VS Code 확장은 같은 렌더러의 사본을 따로 싣는다. 한쪽만 고치면 확장에는 수정이
    /// 빠진 채 패키징되므로, 두 파일이 달라지면 여기서 드러난다 (줄바꿈 차이는 무시).
    #[test]
    fn extension_formatter_matches_the_shared_webview_formatter() {
        let shared = include_str!("../../webview/formatter.js").replace("\r\n", "\n");
        let extension = include_str!("../../wrapper/vscode/src/ui/webview/formatter.js").replace("\r\n", "\n");
        assert!(
            shared == extension,
            "wrapper/vscode/src/ui/webview/formatter.js 를 webview/formatter.js 와 같게 맞춰야 한다"
        );
    }

    #[test]
    fn i18n_message_shape_matches_the_original() {
        // 원본 renderUiI18n 의 반환 필드 3개 + ko 는 {...en, ...ko}.
        let s = Settings::default();
        let en = i18n_message(&s, &None);
        assert_eq!(en["type"], json!("i18n:update"));
        assert_eq!(en["locale"], json!("en"), "원본은 호스트 값이 없으면 영어로 떨어뜨린다");
        let ko = i18n_message(&s, &Some("ko-KR".into()));
        assert_eq!(ko["locale"], json!("ko"));
        assert!(ko["bundle"].as_object().unwrap().len() >= en["bundle"].as_object().unwrap().len());
        assert_eq!(en["bundle"]["app.name"], json!("Connect Code"));
    }

    #[test]
    fn init_message_shape() {
        let s = Settings::default();
        let m = init_message(&s);
        assert_eq!(m["type"], "init");
        assert_eq!(m["settings"]["engine"], "openai-compat");
        assert!(m["modes"].as_array().unwrap().len() == 5);
        assert!(m["modes"].as_array().unwrap().iter().any(|v| v == "auto"), "plan/43 R-22");
    }

    #[test]
    fn w3_init_message_carries_think_mode_so_the_selector_does_not_lock_forever() {
        let mut s = Settings::default();
        s.think = "low".to_string();
        let m = init_message(&s);
        assert_eq!(m["thinkMode"]["configuredMode"], "low");
        let mut s2 = Settings::default();
        s2.think = String::new();
        assert_eq!(init_message(&s2)["thinkMode"]["configuredMode"], "auto");
    }

    #[test]
    fn page_has_asset_base() {
        let html = page_html(&Some("https://connect-code.invalid/".into())).unwrap();
        assert!(html.contains("https://connect-code.invalid/"));
        assert!(html.contains("<!DOCTYPE html>"));
    }

    #[test]
    fn page_has_session_picker() {
        // U1 — 원본 화면: 세션 목록을 요청하고(`requestSessionList`), 받은 목록을
        // 그리며(`sessionList`), 고른 세션을 연다(`loadSession`).
        let html = page_html(&None).unwrap();
        assert!(html.contains("requestSessionList"));
        assert!(html.contains("case \"sessionList\""));
        assert!(html.contains("loadSession"));
    }

    #[test]
    fn page_has_export() {
        // U2 — 원본 화면: 내보내기 버튼이 호스트에 `exportChat` 을 보낸다.
        let html = page_html(&None).unwrap();
        assert!(html.contains("exportButton"));
        assert!(html.contains("exportChat"));
    }

    #[test]
    fn inline_page_is_self_contained() {
        // 자리 표시가 남지 않고, 외부 자산을 가리키지 않으며, 심이 messaging.js 보다 앞에 있다.
        let html = page_html(&None).unwrap();
        for p in ["__NONCE__", "__CSP_SOURCE__", "__STYLE_URI__", "__MESSAGING_URI__", "__FORMATTER_URI__", "__MAIN_URI__"] {
            assert!(!html.contains(p), "placeholder left: {p}");
        }
        assert!(!html.contains(" src=\""), "inline page must not load external scripts");
        let shim = html.find("window.acquireVsCodeApi = function").expect("shim");
        let messaging = html.find("window.ConnectMessaging =").expect("messaging.js");
        assert!(shim < messaging);
        assert!(html.contains("window.__onMessage"));
        // 모든 스크립트가 CSP 가 허용하는 같은 nonce 를 단다.
        let nonce = html.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap().to_string();
        assert_eq!(html.matches("<script").count(), html.matches(&format!("<script nonce=\"{nonce}\">")).count());
    }
    #[test]
    fn session_load_message_carries_history() {
        // `ui-session load` 가 이력을 실어 웹뷰에 넘긴다.
        let dir = std::env::temp_dir().join(format!("connect-wv-sess-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");
        std::fs::write(
            &file,
            r#"{ "conversations": [ { "id": "c1", "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "hello" }
            ] } ] }"#,
        )
        .unwrap();
        let m = session_load_message(&file, "c1");
        assert_eq!(m["action"], "load");
        let h = m["history"].as_array().unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0]["role"], "user");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn describe_stop_adds_a_hint_for_known_http_statuses_only() {
        let d = |e: &str| describe_run_stop("error", Some(e), Language::Ko).unwrap();
        assert!(d("provider 404 Not Found: x").contains("/v1"));
        assert!(d("provider 413 Payload Too Large: x").contains("/compact"));
        assert!(d("provider 503 Service Unavailable: x").contains("바쁩니다"));
        // 토큰 수 속 숫자(40413)나 다른 상태(400)에는 안내를 붙이지 않는다.
        assert_eq!(d("provider 400 Bad Request: 40413 tokens"), "provider 400 Bad Request: 40413 tokens");
    }

    #[test]
    fn a_reloaded_setting_changes_the_language_the_renderer_uses() {
        // plan/43 R-10: 상주 엔진이 설정을 다시 읽어도 렌더러는 시작 때의 언어에 고정돼 있었다.
        let mut settings = Settings::default();
        settings.language = Language::En;
        let mut r = WebviewRenderer::new(&settings, &Some("ko".into()));
        assert_eq!(r.language, Language::En);
        settings.language = Language::Ko;
        r.refresh_settings(&settings, &Some("ko".into()));
        assert_eq!(r.language, Language::Ko);
        settings.max_tokens = 1234;
        r.refresh_settings(&settings, &None);
        assert_eq!(r.max_tokens, 1234);
    }

    #[test]
    fn describe_stop_explains_a_server_error_in_the_ui_language_and_keeps_the_original() {
        let ko = describe_run_stop("error", Some("provider 500 Internal Server Error: boom"), Language::Ko).unwrap();
        assert!(ko.starts_with("모델 서버가 오류(HTTP 500)"), "{ko}");
        assert!(ko.ends_with("(provider 500 Internal Server Error: boom)"), "{ko}");
        let en = describe_run_stop("error", Some("provider 502 Bad Gateway: x"), Language::En).unwrap();
        assert!(en.starts_with("The model server returned an error (HTTP 502)"), "{en}");
        let busy = describe_run_stop("error", Some("provider 429 Too Many Requests: slow"), Language::Ko).unwrap();
        assert!(busy.starts_with("모델 서버가 바쁩니다(HTTP 429)") && busy.ends_with("(provider 429 Too Many Requests: slow)"), "{busy}");
        // 429 말고 400 번대는 그대로 둔다(기존 시험).
        assert_eq!(server_error_status("provider 400 Bad Request: x"), None);
        assert_eq!(server_error_status("provider 5000 x"), None);
        assert_eq!(server_error_status("no status here"), None);
        // 오류 글 속의 숫자나 낱말이 아니라 상태 코드로 가른다.
        for (error, status) in [
            ("provider 429 Too Many Requests: Limit 40000, Used 39401", 429),
            ("provider 503 Service Unavailable: upstream connect error, reset reason: connection failure", 503),
            ("provider 529 Overloaded: request id 7f403", 529),
        ] {
            let text = describe_run_stop("error", Some(error), Language::Ko).unwrap();
            assert!(text.starts_with(&format!("모델 서버가 바쁩니다(HTTP {status})")), "{text}");
        }
        let key = describe_run_stop("error", Some("provider 401 Unauthorized: connection refused"), Language::Ko).unwrap();
        assert!(key.starts_with("API 키가 거부") && key.ends_with("(provider 401 Unauthorized: connection refused)"), "{key}");
        // 주소 속의 숫자는 상태 코드가 아니다.
        let off = describe_run_stop("error", Some("connection refused: http://127.0.0.1:4010/401/v1"), Language::Ko).unwrap();
        assert!(off.contains("통신하지 못해"), "{off}");
    }

    #[test]
    fn describe_stop_connection() {
        let d = describe_run_stop("error", Some("fetch failed"), Language::Ko).unwrap();
        assert!(d.contains("통신하지 못해"));
    }

    /// QA 20차 BUG-DESK-RST: 네트워크가 스트림 중간에 끊기면(RST 등) reqwest가
    /// "error sending request"가 아니라 "error decoding response body"를 낸다 — 이
    /// 패턴이 빠져 있어 데스크톱에 원문 그대로 노출됐다. 친절 메시지로 바뀌되, F-8 이후로는 "연결할 수 없음"
    /// 이 아니라 "답하는 도중 끊김"으로 안내한다(서버는 응답을 시작했으므로 주소·키 문제가 아니다).
    #[test]
    fn describe_stop_mid_stream_reset_says_the_reply_was_cut_not_unreachable() {
        let d = describe_run_stop("error", Some("error decoding response body"), Language::Ko).unwrap();
        assert!(d.contains("도중 연결을 끊어") && !d.contains("통신하지 못해"), "원문 그대로 노출되면 안 된다: {d}");
    }

    #[test]
    fn describe_stop_closed_without_an_answer_says_so_once() {
        let raw = format!("error sending request for url (http://127.0.0.1:1/v1) ({})", crate::provider::CONNECTION_CLOSED);
        let d = describe_run_stop("error", Some(&raw), Language::Ko).unwrap();
        assert!(d.starts_with("모델 서버가 답을 보내지 않고") && d.ends_with(&format!("({raw})")) && !d.contains("통신하지 못해"), "{d}");
        assert_eq!(describe_run_stop("error", Some(&d), Language::Ko).unwrap(), d, "already explained");
    }

    #[test]
    fn describe_stop_aborted() {
        let d = describe_run_stop("aborted", None, Language::Ko).unwrap();
        assert!(d.contains("중지"));
    }

    /// RC5-13(실행 QA 5차): 슬래시 명령 뒤의 usage 이벤트는 출력 상한(8192)이 아니라 이벤트가
    /// 실은 컨텍스트 창을 분모로 쓴다.
    #[test]
    fn rc5_13_usage_denominator_is_the_context_window_not_the_output_cap() {
        let mut settings = Settings::default();
        settings.max_tokens = 8192;
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "usage",
            "usage": { "inputTokens": 9247, "outputTokens": 0, "totalTokens": 9247, "maxTokens": 128000 },
        }));
        // 창을 싣지 않은 이벤트도 앞서 알게 된 창을 유지한다.
        renderer.event(&json!({ "type": "usage", "usage": { "inputTokens": 10, "outputTokens": 1 } }));
        let out = renderer.captured.expect("capture enabled");
        let usage: Vec<&Value> = out.iter().filter(|m| m["type"] == "usage").collect();
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0]["maxTokens"], 128000, "{:?}", usage[0]);
        assert_eq!(usage[1]["maxTokens"], 128000, "{:?}", usage[1]);
    }

    /// 질문 카드의 남은 시간은 엔진이 실제로 기다리는 한도다 — 이벤트에 없으면 기본값.
    #[test]
    fn a_question_card_shows_the_wait_the_engine_uses() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({ "type": "user-question", "questionId": "q1", "question": "?", "timeoutMs": 45_000 }));
        renderer.event(&json!({ "type": "user-question", "questionId": "q2", "question": "?" }));
        let out = renderer.captured.expect("capture enabled");
        let waits: Vec<u64> = out.iter().filter(|m| m["type"] == "userQuestion").filter_map(|m| m["event"]["timeoutMs"].as_u64()).collect();
        assert_eq!(waits, [45_000, 300_000]);
    }

    /// Q-33: `taskState` 의 다섯 칸이 빈 문자열로 버려지지 않는다.
    #[test]
    fn task_state_event_keeps_its_fields() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "taskState",
            "event": { "itemType": "worker", "id": "w1", "action": "stop", "status": "failed", "detail": "boom" },
        }));
        let out = renderer.captured.expect("capture enabled");
        let msg = out.iter().find(|m| m["type"] == "taskState").expect("taskState emitted");
        assert_eq!(msg["event"]["id"], "w1", "{msg}");
        assert_eq!(msg["event"]["status"], "failed", "{msg}");
        assert_eq!(msg["event"]["detail"], "boom", "{msg}");
    }

    #[test]
    fn r21_tool_error_without_tool_call_preserves_input() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "tool-error",
            "toolCallId": "call_r21",
            "name": "bash",
            "input": { "command": "rm foo" },
            "message": "Permission denied by user.",
            "policyDenied": "user",
        }));
        let out = renderer.captured.expect("capture enabled");
        let end_msg = out.iter().find(|m| m["type"] == "toolEnd").expect("toolEnd emitted");
        assert_eq!(end_msg["toolUse"]["id"], "call_r21");
        assert_eq!(end_msg["toolUse"]["name"], "bash");
        assert_eq!(end_msg["toolUse"]["input"]["command"], "rm foo");
    }

    /// 큰 파일 읽기를 막은 훅은 카드에 안내로 보인다 — 거절 표시(🚫)를 붙이지 않고 원문은 `data` 에 남긴다.
    #[test]
    fn a_guided_tool_error_shows_the_notice_instead_of_a_refusal() {
        let settings = Settings::default();
        let end = |notice: Value| {
            let mut renderer = WebviewRenderer::new_capturing(&settings);
            renderer.event(&json!({
                "type": "tool-error",
                "toolCallId": "call_big",
                "name": "read_file",
                "input": { "path": "PLAN.md" },
                "message": "blocked: over the one-read limit",
                "notice": notice,
                "policyDenied": "hook",
            }));
            let out = renderer.captured.expect("capture enabled");
            out.into_iter().find(|m| m["type"] == "toolEnd").expect("toolEnd emitted")["result"].clone()
        };
        let guided = end(json!("read it in parts: PLAN.md"));
        assert_eq!((&guided["content"], &guided["guided"]), (&json!("read it in parts: PLAN.md"), &json!(true)));
        assert!(guided["refused"].is_null() && guided["ok"] == false);
        assert_eq!(guided["data"]["message"], "blocked: over the one-read limit");
        let refused = end(Value::Null);
        assert_eq!((&refused["content"], &refused["refused"]), (&json!("blocked: over the one-read limit"), &json!(true)));
        assert!(refused["guided"].is_null());
    }

    #[test]
    fn summary_error_attaches_last_error_as_cause() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "error",
            "message": "fetch failed: connection refused",
        }));
        renderer.summary("", false, "error");
        let out = renderer.captured.expect("capture enabled");
        let errors: Vec<&Value> = out.iter().filter(|m| m["type"] == "error").collect();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[1]["cause"], "fetch failed: connection refused");
    }

    /// 37차 QA BUG-1210-010: JSON 출력의 실패 요약 줄은 사유를 `error` 에 싣는다. 성공 요약엔 없다.
    #[test]
    fn a_failed_json_summary_carries_the_reason() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.set_json_mode(true);
        renderer.event(&json!({ "type": "error", "message": "model request exceeded --timeout 5s" }));
        renderer.summary("", false, "error");
        renderer.summary("done", true, "completed");
        let out = renderer.captured.expect("capture enabled");
        let summaries: Vec<&Value> = out.iter().filter(|m| m["type"] == "summary").collect();
        assert_eq!(summaries.len(), 2);
        assert!(summaries[0]["error"].as_str().unwrap_or("").contains("timeout"), "{}", summaries[0]);
        assert!(summaries[1].get("error").is_none(), "{}", summaries[1]);
    }

    #[test]
    fn a_turn_that_goes_on_marks_only_that_stream_end() {
        let mut renderer = WebviewRenderer::new_capturing(&Settings::default());
        renderer.continue_after_summary();
        renderer.summary("", true, "completed");
        renderer.summary("", true, "completed");
        let messages = renderer.captured.take().unwrap();
        let seen: Vec<bool> = messages.iter().filter(|m| m["type"] == "streamEnd").map(|m| m["continues"] == true).collect();
        assert_eq!(seen, [true, false]);
    }

    #[test]
    fn w1_answered_user_question_settles_instead_of_asking_again() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "user-answer",
            "questionId": "q-w1",
            "answered": true,
        }));
        let out = renderer.captured.expect("capture enabled");
        assert!(out.iter().all(|m| m["type"] != "userQuestion"), "answered ack must not be re-asked as a fresh question");
        let settle = out.iter().find(|m| m["type"] == "userQuestionCanceled").expect("settle event emitted");
        assert_eq!(settle["requestId"], "q-w1");
    }

    #[test]
    fn desktop_card_carries_desktop_payload_and_no_allow_for_run() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "permission-request",
            "requestId": "card-1",
            "tool": "desktop_act",
            "reason": "Desktop input, 1 step(s)",
            "input": { "steps": 1 },
            "critical": true,
            "cannotRemember": true,
            "timeoutMs": 24000,
            "desktop": { "window": { "title": "Untitled", "exe": "notepad.exe" }, "steps": [{ "index": 1, "label": "Click", "detail": "(10, 20)", "kind": null }] },
        }));
        let out = renderer.captured.expect("capture enabled");
        let card = out.iter().find(|m| m["type"] == "permissionRequest").expect("card emitted");
        assert_eq!(card["request"]["desktop"]["window"]["exe"], "notepad.exe");
        assert_eq!(card["request"]["desktop"]["steps"][0]["label"], "Click");
        assert!(card["request"].get("allowForRunLabel").is_none(), "{card}");
        assert_eq!(card["request"]["cannotRemember"], true);
    }

    #[test]
    fn a_run_scoped_consent_card_says_so_and_has_one_allow_button() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "permission-request", "requestId": "s", "tool": "desktop_screenshot", "reason": "screen",
            "input": {}, "critical": false, "cannotRemember": true, "runScoped": true,
        }));
        let out = renderer.captured.expect("capture enabled");
        let card = out.iter().find(|m| m["type"] == "permissionRequest").expect("card emitted");
        assert_eq!(card["request"]["runScoped"], true, "{card}");
        assert!(card["request"].get("allowForRunLabel").is_none(), "{card}");
    }

    #[test]
    fn ordinary_permission_card_has_no_desktop_payload() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({
            "type": "permission-request", "requestId": "c", "tool": "bash", "reason": "run",
            "input": { "command": "ls" }, "critical": false,
        }));
        let out = renderer.captured.expect("capture enabled");
        let card = out.iter().find(|m| m["type"] == "permissionRequest").expect("card emitted");
        assert!(card["request"].get("desktop").is_none(), "{card}");
    }

    #[test]
    fn desktop_session_event_is_forwarded() {
        let settings = Settings::default();
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        renderer.event(&json!({ "type": "desktop-session", "active": true }));
        renderer.event(&json!({ "type": "desktop-session", "active": false }));
        renderer.event(&json!({ "type": "desktop-emergency-stop", "hooksLost": true }));
        let out = renderer.captured.expect("capture enabled");
        let sessions: Vec<&Value> = out.iter().filter(|m| m["type"] == "desktopSession").collect();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0]["active"], true);
        assert_eq!(sessions[1]["active"], false);
    }
}

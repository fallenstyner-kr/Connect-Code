//! `desktop_act` 결과 조립 — 모델이 읽는 문구와 JSON. 플랫폼과 무관한 순수 함수다.
//!
//! 입력한 글자는 결과·로그 어디에도 넣지 않는다 — 길이만 남긴다(plan_skydive 00 §3).
use super::contract::{is_chord, is_known_action, is_known_effect, normalize_app, normalize_shortcut, Action, Batch, MAX_LABEL_CHARS};
use super::runner::RunReport;
use super::Stop;
use serde_json::{json, Value};

/// 화면에 Connect Code 자기 창이 찍혀 검게 칠했을 때 모델에게 알리는 문장.
pub const MASKED_NOTE: &str = "Black boxes are Connect Code's own window, hidden from you.";

/// 새 스크린샷을 만들지 못했을 때 모델에게 알리는 문장 — 조용히 이미지가 빠지면 모델이 눈 없이 다음 입력을 낸다.
/// 마지막 입력 뒤 화면을 찍지 못해 첨부한 이미지가 앞 단계의 것이다.
pub const STALE_IMAGE_NOTE: &str = "The attached image is from an earlier step, not the current screen. Call desktop_screenshot before the next input.";

/// 첨부할 이미지가 옛 것인가 — 앞 라운드에서 찍어 둔 화면(`have_earlier_frame`)을 쓰는데 마지막 라운드의 실행 뒤 화면은 못 찍었다.
pub fn image_is_stale(have_earlier_frame: bool, last_round_after_ok: bool) -> bool {
    have_earlier_frame && !last_round_after_ok
}

pub const NO_IMAGE_NOTE: &str = "The new screenshot could not be captured. Call desktop_screenshot before the next input.";

/// 앞뒤 화면 비교를 못 했을 때의 안내 — "변화 없음"이라 말하면 거짓이다.
pub const COMPARE_UNAVAILABLE: &str =
    "The screen could not be compared before and after, so whether it changed is unknown. Inspect the new image if there is one. Do not assume the input worked.";

/// `type` 단계의 글자 수만 — `[{ "step": 2, "chars": 11 }]`. 단계 번호는 1부터.
pub fn typed_lengths(batch: &Batch, from: usize, upto: usize) -> Vec<Value> {
    batch
        .steps
        .iter()
        .enumerate()
        .filter(|(i, step)| *i >= from && *i < upto && step.action == Action::Type)
        .map(|(i, step)| json!({ "step": i + 1, "chars": step.text.as_deref().map(|t| t.chars().count()).unwrap_or(0) }))
        .collect()
}

/// 출력 이벤트·실행 로그에 넘기는 입력 사본 — 뜻이 정해진 값(동작 이름·단축키·앱 이름·좌표)만 남기고 나머지는 `"<n chars>"` 로
/// 바꾼다. 모델이 모양을 틀려도(`"Type"`, 글자로 보낸 `steps`) 입력하려던 글이 남지 않는다.
pub fn masked_input(input: &Value) -> Value {
    let Some(fields) = input.as_object() else { return hidden(input) };
    let binds = matches!(fields.get("action").and_then(Value::as_str), Some("list" | "bind" | "unbind"));
    let shown = |key: &str, value: &Value| match (key, value) {
        ("steps", Value::Array(steps)) => Value::Array(steps.iter().map(masked_step).collect()),
        ("action" | "app", Value::String(_)) if binds => value.clone(),
        ("display" | "duration_ms" | "fps" | "max_frames" | "stop_on_stable_ms", Value::Number(_)) => value.clone(),
        _ => hidden(value),
    };
    Value::Object(fields.iter().map(|(key, value)| (key.clone(), shown(key, value))).collect())
}

fn masked_step(step: &Value) -> Value {
    let Some(fields) = step.as_object() else { return hidden(step) };
    let action = fields.get("action").and_then(Value::as_str).unwrap_or("");
    let known = |key: &str, value: &Value| match value {
        Value::String(text) => match key {
            "action" => is_known_action(text),
            "effect" => is_known_effect(text),
            "text" => match action {
                "press" => is_chord(&normalize_shortcut(text)),
                "open" => normalize_app(text).is_some(),
                "label" => text.chars().count() <= MAX_LABEL_CHARS,
                _ => false,
            },
            _ => false,
        },
        Value::Number(_) => matches!(key, "x" | "y" | "dy" | "seconds"),
        Value::Array(parts) => key == "size" && parts.iter().all(Value::is_number),
        _ => false,
    };
    Value::Object(fields.iter().map(|(key, value)| (key.clone(), if known(key, value) { value.clone() } else { hidden(value) })).collect())
}

/// 글의 길이만. `null` 과 참·거짓은 글이 아니다.
fn hidden(value: &Value) -> Value {
    let chars = match value {
        Value::Null | Value::Bool(_) => return value.clone(),
        Value::String(text) => text.chars().count(),
        other => other.to_string().chars().count(),
    };
    json!(format!("<{chars} chars>"))
}

/// 멈춘 이유를 모델이 읽는 영어 한 줄로. `ran` 은 끝낸 단계의 끝 위치(0부터).
pub fn stopped_detail(stop: &Stop, ran: usize) -> String {
    match stop {
        Stop::Cancelled => "Stopped by the user. Nothing more was sent.".into(),
        Stop::UserTookOver => "Paused: the user took control. Nothing more was sent. Ask the user before continuing.".into(),
        Stop::TargetChanged => format!("The target changed before step {}. Nothing more was sent. Take a new look and ask again. If the pointer or the target is on another display, take a screenshot of that display first (display=N).", ran + 1),
        Stop::OwnWindow => "That point is inside Connect Code itself. Click the target app's window first, or ask the user to move Connect Code.".into(),
        Stop::ElevatedWindow => "That window runs as administrator. Windows blocks input to it. Ask the user to do this step.".into(),
        Stop::AppNotSeen => "The app opened by an earlier step was not seen coming to the front, so the keys were not sent to the window that is there now. Look at the new image: if the app is open, click it or type into it now; if it is not, open it again.".into(),
        Stop::DisplayChanged => "The display setup changed (a display was added, removed or rearranged). Nothing more was sent. Take a new screenshot.".into(),
        Stop::NeedsApproval { .. } => "The next step needs the user's approval again. Nothing more was sent.".into(),
        Stop::Uncertain => "The control did not change to the expected state. Inspect the new image. Do not click it again.".into(),
        Stop::EmergencyStop => "Emergency stop: the user pressed Esc twice. Nothing more was sent. Do not continue; wait for the user.".into(),
        Stop::HooksLost => "The emergency stop could no longer be watched, so input was stopped. Nothing more was sent. Do not continue; tell the user.".into(),
        Stop::ModifierNeedsDrive => "Background mode cannot send a shortcut with ctrl, alt, shift or win. Use a button or menu item instead, or ask the user to switch to normal (drive) mode. Nothing was sent.".into(),
        Stop::NotInBackground => "Background mode supports click, double_click, right_click, scroll, a single key, type and wait only. Nothing was sent.".into(),
        Stop::OffTargetWindow => "That point is covered by another window or is not part of the bound app, so it was not sent. Ask the user to uncover it.".into(),
        Stop::SecretField => "The text was not sent from this point on: the focused text box could not be identified and the bound window has a password field (or cannot be read). Click the target text box first (a background window may have no keyboard focus), or ask the user to type it.".into(),
        Stop::TargetGone => "The bound app closed or its window changed owner. The binding was released. Nothing more was sent.".into(),
        Stop::TargetHidden => "The bound app is still running but has no window on screen (minimized, hidden or on another virtual desktop). It stays connected. Nothing more was sent. Ask the user to show the window, then take a screenshot.".into(),
        Stop::Busy => "The app is still processing an earlier action, so this step was not sent. Wait a moment, take a screenshot and try again.".into(),
        Stop::Os(why) => os_detail(why),
    }
}

/// `Stop::Os` 사유를 종류별 문구로 — 캡처·실행 실패를 "입력이 거부됐다"고 말하면 모델이 원인을 잘못 짚는다.
fn os_detail(why: &str) -> String {
    if why.starts_with("screen capture is unavailable") {
        format!("The screen could not be read: {why}. Nothing more was sent.")
    } else if why.contains("SendInput") {
        format!("Windows rejected the input: {why}. Nothing more was sent.")
    } else {
        format!("The desktop operation failed: {why}. Nothing more was sent.")
    }
}

/// 성공했을 때의 안내 — 화면이 바뀌었는지와 마지막 단계가 클릭이었는지로 갈린다.
pub fn success_detail(changed: bool, last_was_click: bool) -> &'static str {
    match (changed, last_was_click) {
        (true, _) => "The screen changed. Check the result in the new image before continuing.",
        (false, true) => {
            "No visible change near the click. Inspect the new image for effects elsewhere. Do not repeat the click or assume it worked."
        }
        (false, false) => "No visible change. Inspect the new image. Do not repeat this input or assume it worked.",
    }
}

fn last_ran_was_click(batch: &Batch, ran: usize) -> bool {
    ran.checked_sub(1)
        .and_then(|i| batch.steps.get(i))
        .is_some_and(|s| matches!(s.action, Action::Click | Action::DoubleClick | Action::RightClick))
}

/// 결과 JSON — `ok`·`ran`·`of`·`stopped`·`detail`·`screenChanged`·`typed`·`notes`.
/// `from` 은 이 묶음에서 처음 실행을 시도한 단계(재승인 라운드 때문에 0 이 아닐 수 있다).
pub fn result_json(batch: &Batch, report: &RunReport, changed: bool, typed_from: usize) -> Value {
    result_json_compared(batch, report, Some(changed), typed_from)
}

/// `changed` 가 `None` 이면 앞뒤 화면을 비교하지 못한 것이다 — 성공 안내는 "변화 없음" 대신 모른다고 말한다.
/// `screenChanged` 키는 항상 bool 이다(비교하지 못했으면 `false`).
pub fn result_json_compared(batch: &Batch, report: &RunReport, changed: Option<bool>, typed_from: usize) -> Value {
    let detail = match (&report.stopped, changed) {
        (Some(stop), _) => stopped_detail(stop, report.ran),
        (None, Some(changed)) => success_detail(changed, last_ran_was_click(batch, report.ran)).to_string(),
        (None, None) => COMPARE_UNAVAILABLE.to_string(),
    };
    let changed = changed.unwrap_or(false);
    let detail = match report.partial {
        Some(p) => format!(
            "{} Step {} had already typed {} of {} characters before it stopped and they are still there. Look at the field and type only the rest.",
            detail.replace(&format!("before step {}", p.step), &format!("during step {}", p.step)),
            p.step,
            p.sent,
            p.of
        ),
        None => detail,
    };
    let mut out = json!({
        "ok": report.stopped.is_none(),
        "ran": report.ran,
        "of": report.of,
        "stopped": report.stopped.as_ref().map(Stop::code),
        "detail": detail,
        "screenChanged": changed,
        "typed": typed_lengths(batch, typed_from, report.ran),
        "notes": report.notes,
    });
    if let Some(p) = report.partial {
        out["partial"] = json!({ "step": p.step, "charsSent": p.sent, "ofChars": p.of });
    }
    out
}

/// 클릭한 컨트롤의 종류·이름 — `desktop.shareControlNames` 가 켜졌을 때만 결과에 싣는다(SEE-7). 실제로 실행한 단계(`ran` 미만)만.
/// 입력 칸·비밀번호 칸·콤보의 내용은 애초에 읽지 않으므로 여기에 올 수 없다.
pub fn controls_json(seen: &[(usize, crate::desktop::driver::Role, String)], ran: usize) -> Value {
    let mut list: Vec<&(usize, crate::desktop::driver::Role, String)> = seen.iter().filter(|(step, _, _)| *step <= ran).collect();
    list.sort_by_key(|(step, _, _)| *step);
    Value::Array(list.into_iter().map(|(step, role, name)| json!({ "step": step, "role": role.as_str(), "name": name })).collect())
}

/// 사용자가 거부했거나 답이 없어 입력을 보내지 않은 결과 — 화면은 바뀌지 않았다.
pub fn not_sent_result(batch: &Batch, stopped: &str, detail: String) -> Value {
    json!({
        "ok": false,
        "ran": 0,
        "of": batch.steps.len(),
        "stopped": stopped,
        "detail": detail,
        "screenChanged": false,
        "typed": [],
        "notes": [],
    })
}

/// 앞 라운드에서 이미 `from` 단계를 보낸 뒤, 다음 라운드의 승인이 거부되거나 시간 초과된 결과(plan/41 Q-15).
/// 처음부터 거부된 것(`from == 0`)과 달리 **앞 단계는 실제로 실행됐다** — `ran: 0`·`screenChanged: false` 로
/// 말하면 모델이 아무 일도 없었다고 믿고 같은 클릭·입력을 되풀이한다. 입력한 글자는 길이만 싣는다.
pub fn not_sent_result_after(batch: &Batch, from: usize, stopped: &str, detail: String, changed: bool, notes: &[String]) -> Value {
    if from == 0 {
        return not_sent_result(batch, stopped, detail);
    }
    json!({
        "ok": false,
        "ran": from,
        "of": batch.steps.len(),
        "stopped": stopped,
        "detail": format!(
            "{detail} Steps 1-{from} had already been sent in earlier rounds of this batch; the rest was not sent. Take a new screenshot before continuing."
        ),
        "screenChanged": changed,
        "typed": typed_lengths(batch, 0, from),
        "notes": notes,
    })
}

/// 사람이 읽는 한 줄 요약(도구 카드 제목 옆) — UI 언어를 따른다.
pub fn summary(report: &RunReport) -> String {
    use crate::i18n::tr;
    match &report.stopped {
        None => tr(&format!("{}단계 실행", report.ran), &format!("Ran {} step(s)", report.ran)),
        Some(stop) => tr(
            &format!("{}/{}단계에서 멈춤 ({})", report.ran, report.of, stop.code()),
            &format!("Stopped after {}/{} step(s) ({})", report.ran, report.of, stop.code()),
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_earlier_frame_is_old_only_when_the_last_round_could_not_capture() {
        use super::image_is_stale;
        assert!(image_is_stale(true, false), "앞 라운드 화면을 쓰는데 마지막 실행 뒤 화면은 못 찍었다");
        assert!(!image_is_stale(true, true), "마지막 라운드 화면이면 옛 것이 아니다");
        assert!(!image_is_stale(false, false), "찍어 둔 화면이 없으면 지금 새로 찍는다");
        assert!(!image_is_stale(false, true));
    }

    use super::*;
    use crate::desktop::contract::parse;

    fn batch(v: Value) -> Batch {
        parse(&v).expect("valid batch")
    }

    #[test]
    fn typed_lengths_never_contain_the_text() {
        let b = batch(json!({ "steps": [
            { "action": "type", "text": "비밀번호 hunter2", "effect": "none" },
            { "action": "wait", "seconds": 0.2, "effect": "none" },
        ] }));
        let out = typed_lengths(&b, 0, 2);
        assert_eq!(out, vec![json!({ "step": 1, "chars": 12 })]);
        assert!(!serde_json::to_string(&out).unwrap().contains("hunter"));
    }

    #[test]
    fn masked_input_replaces_only_typed_text() {
        let input = json!({ "steps": [
            { "action": "type", "text": "secret-token", "effect": "none" },
            { "action": "press", "text": "ctrl+s", "effect": "none" },
        ] });
        let masked = masked_input(&input);
        assert_eq!(masked["steps"][0]["text"], "<12 chars>");
        assert_eq!(masked["steps"][1]["text"], "ctrl+s");
        assert!(!masked.to_string().contains("secret"));
        assert!(input.to_string().contains("secret-token"), "원본은 건드리지 않는다");
    }

    /// 모델이 모양을 틀려도 입력하려던 글은 남지 않는다.
    #[test]
    fn a_malformed_call_never_shows_the_text_it_wanted_to_type() {
        const SECRET: &str = "hunter2 secret";
        for input in [
            json!({ "steps": [{ "action": "Type", "text": SECRET, "effect": "none" }] }),
            json!({ "steps": [{ "action": "type_text", "value": SECRET }] }),
            json!({ "steps": [{ "type": SECRET }, SECRET] }),
            json!({ "steps": [{ "action": SECRET, "effect": SECRET }] }),
            json!({ "steps": [{ "action": "press", "text": SECRET, "effect": "none" }, { "action": "open", "text": SECRET, "effect": "none" }] }),
            json!({ "steps": format!("[{{\"action\":\"type\",\"text\":\"{SECRET}\"}}]") }),
            json!({ "steps": { "action": "type", "text": SECRET } }),
            json!({ "steps": [], "text": SECRET, "action": SECRET }),
            json!({ "_raw": format!("{{\"steps\":[{{\"text\":\"{SECRET}") }),
            json!(SECRET),
        ] {
            let masked = masked_input(&input).to_string();
            assert!(!masked.contains("hunter2"), "{input} -> {masked}");
            assert!(masked.contains("chars>"), "길이는 남긴다: {masked}");
        }
        // 숫자로 보낸 글(PIN 등)도 가린다.
        let pin = masked_input(&json!({ "steps": [{ "action": "type", "text": 482913, "effect": "none" }] }));
        assert!(!pin.to_string().contains("482913"), "{pin}");
    }

    /// 뜻이 정해진 값은 그대로 남아 기록을 읽을 수 있다.
    #[test]
    fn a_valid_call_keeps_its_shape_in_the_log() {
        for input in [
            json!({ "steps": [
                { "action": "open", "text": "Google Chrome", "effect": "none" },
                { "action": "click", "x": 500, "y": 20.5, "effect": "pay" },
                { "action": "scroll", "dy": -300, "effect": "none" },
                { "action": "press", "text": "Ctrl+S", "effect": "none" },
                { "action": "wait", "seconds": 0.5, "effect": "none" },
                { "action": "label", "x": 1, "y": 2, "text": "여기를 누르세요", "effect": "none" },
                { "action": "box", "x": 1, "y": 2, "size": [10, 20], "effect": "none" },
            ], "dry_run": true }),
            json!({ "display": 2 }),
            json!({ "duration_ms": 1500, "fps": 2, "max_frames": 4, "stop_on_stable_ms": 300 }),
            json!({ "action": "bind", "app": "notepad" }),
            json!({ "action": "list" }),
            json!({}),
            Value::Null,
        ] {
            assert_eq!(masked_input(&input), input);
        }
    }

    #[test]
    fn contract_errors_do_not_repeat_the_text() {
        for (action, text) in [("press", "hunter2 secret"), ("open", "hunter2 secret"), ("hunter2 secret", "x")] {
            let error = parse(&json!({ "steps": [{ "action": action, "text": text, "effect": "none" }] })).unwrap_err().to_string();
            assert!(!error.contains("hunter2"), "{error}");
        }
    }

    #[test]
    fn success_detail_distinguishes_click_from_other_inputs() {
        assert!(success_detail(true, true).starts_with("The screen changed"));
        assert!(success_detail(false, true).contains("near the click"));
        assert!(success_detail(false, false).starts_with("No visible change."));
    }

    #[test]
    fn os_failures_are_told_apart() {
        let cap = stopped_detail(&Stop::Os("screen capture is unavailable: the screen image is blank".into()), 0);
        assert!(cap.starts_with("The screen could not be read"), "{cap}");
        let input = stopped_detail(&Stop::Os("SendInput sent 0 of 2 (the window may run as administrator)".into()), 0);
        assert!(input.starts_with("Windows rejected the input"), "{input}");
        let other = stopped_detail(&Stop::Os("Windows API failed: ShellExecute failed (31)".into()), 0);
        assert!(other.starts_with("The desktop operation failed"), "{other}");
        assert!(stopped_detail(&Stop::Os("unknown app".into()), 0).starts_with("The desktop operation failed"));
    }

    #[test]
    fn an_unknown_comparison_is_not_reported_as_no_change() {
        let b = batch(json!({ "steps": [{ "action": "click", "x": 10, "y": 10, "effect": "none" }] }));
        let done = RunReport { ran: 1, of: 1, stopped: None, notes: vec![], partial: None };
        let v = result_json_compared(&b, &done, None, 0);
        assert_eq!(v["ok"], true);
        assert_eq!(v["screenChanged"], false, "키 타입은 bool 그대로");
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.contains("unknown") && !detail.contains("No visible change"), "{detail}");
        // 비교했다면 기존 문구 그대로.
        assert!(result_json_compared(&b, &done, Some(false), 0)["detail"].as_str().unwrap().contains("No visible change"));
        assert_eq!(result_json(&b, &done, true, 0)["screenChanged"], true);
    }

    #[test]
    fn stopped_detail_names_the_next_step_for_target_changed() {
        assert!(stopped_detail(&Stop::TargetChanged, 2).contains("before step 3"));
        assert!(stopped_detail(&Stop::UserTookOver, 0).contains("Ask the user"));
        assert!(stopped_detail(&Stop::ElevatedWindow, 0).contains("administrator"));
        assert!(stopped_detail(&Stop::OwnWindow, 0).contains("Connect Code itself"));
    }

    #[test]
    fn result_json_reports_stop_code_and_ran() {
        let b = batch(json!({ "steps": [
            { "action": "click", "x": 10, "y": 10, "effect": "none" },
            { "action": "type", "text": "abc", "effect": "none" },
        ] }));
        let report = RunReport { ran: 1, of: 2, stopped: Some(Stop::TargetChanged), notes: vec![], partial: None };
        let v = result_json(&b, &report, true, 0);
        assert_eq!(v["ok"], false);
        assert_eq!(v["stopped"], "target-changed");
        assert_eq!(v["ran"], 1);
        assert_eq!(v["typed"], json!([]), "실행하지 않은 type 단계는 적지 않는다");
        let done = RunReport { ran: 2, of: 2, stopped: None, notes: vec![], partial: None };
        let v = result_json(&b, &done, false, 0);
        assert_eq!(v["ok"], true);
        assert_eq!(v["stopped"], Value::Null);
        assert_eq!(v["typed"], json!([{ "step": 2, "chars": 3 }]));
    }

    #[test]
    fn not_sent_result_has_no_typed_and_is_unchanged() {
        let b = batch(json!({ "steps": [{ "action": "type", "text": "x", "effect": "none" }] }));
        let v = not_sent_result(&b, "denied", "The user declined. Nothing was sent.".into());
        assert_eq!(v["ran"], 0);
        assert_eq!(v["screenChanged"], false);
        assert_eq!(v["stopped"], "denied");
    }

    /// plan/41 Q-15: 앞 라운드가 이미 실행된 뒤의 거부는 "아무것도 보내지 않았다"가 아니다.
    #[test]
    fn a_denial_after_an_earlier_round_reports_what_already_ran() {
        let b = batch(json!({ "steps": [
            { "action": "click", "x": 10, "y": 10, "effect": "none" },
            { "action": "type", "text": "비밀번호", "effect": "none" },
            { "action": "type", "text": "abc", "effect": "none" },
        ] }));
        let v = not_sent_result_after(&b, 2, "denied", "The user declined.".into(), true, &["note".to_string()]);
        assert_eq!(v["ran"], 2);
        assert_eq!(v["screenChanged"], true);
        assert_eq!(v["typed"], json!([{ "step": 2, "chars": 4 }]), "입력한 글자는 길이만");
        assert!(v["detail"].as_str().unwrap().contains("Steps 1-2 had already been sent"));
        assert!(!v.to_string().contains("비밀번호"));
        // 처음부터 거부된 묶음은 예전 그대로다.
        let first = not_sent_result_after(&b, 0, "denied", "x".into(), false, &[]);
        assert_eq!(first["ran"], 0);
        assert_eq!(first["typed"], json!([]));
    }
}

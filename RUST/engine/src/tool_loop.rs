//! 같은 도구 호출의 반복 감지와, 막힌 호출을 모델·실행 로그에 알리는 글.
//!
//! 한 턴의 호출 묶음이 똑같이 [`TOOL_LOOP_LIMIT`]번 이어지면 그 턴은 실행하지 않는다. 처음
//! [`MAX_RECOVERIES`]번은 안내와 함께 직전 결과를 돌려주고, 그 뒤에는 실행을 멈춘다. 서로 다른 호출이
//! [`PROGRESS_CALLS`]가지 쌓이면 진행한 것으로 보고 안내 횟수를 다시 채운다 — 채우지 않으면 수백 단계짜리
//! 실행은 띄엄띄엄 생긴 반복 세 번만으로 멈춘다.

use crate::provider::ToolCall;
use serde_json::{json, Value};
use std::collections::HashSet;

/// 같은 호출이 이만큼 이어지면 실행하지 않는다.
pub const TOOL_LOOP_LIMIT: u32 = 3;
/// 멈추기 전에 안내하는 횟수.
pub const MAX_RECOVERIES: u32 = 2;
/// 안내 횟수를 다시 채우는 데 필요한 서로 다른 호출 묶음의 수.
const PROGRESS_CALLS: usize = 10;
/// 안내에 싣는 직전 결과의 한 턴 합계 상한(글자).
const RECAP_CHARS: usize = 16_000;
/// 안내에 싣는 호출 인자의 상한(글자).
const ARGS_CHARS: usize = 300;

/// 이번 턴을 어떻게 할지.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Run,
    /// 실행하지 않고 안내한다 — 몇 번째 안내인지.
    Recover(u32),
    /// 실행을 멈춘다 — 이어진 횟수.
    Stop(u32),
}

#[derive(Debug, Default)]
pub struct ToolLoopGuard {
    last: Option<String>,
    streak: u32,
    recoveries: u32,
    since_recovery: HashSet<String>,
}

impl ToolLoopGuard {
    /// 이번 턴의 호출을 센다. `can_recover` 가 거짓이면 안내 없이 바로 멈춘다(자동 이어가기 꺼짐·한도 소진).
    pub fn observe(&mut self, calls: &[ToolCall], can_recover: bool) -> Verdict {
        let fp = fingerprint(calls);
        if self.last.as_ref() == Some(&fp) {
            self.streak += 1;
        } else {
            self.streak = 1;
            self.last = Some(fp.clone());
            if self.recoveries > 0 {
                self.since_recovery.insert(fp);
                if self.since_recovery.len() >= PROGRESS_CALLS {
                    self.recoveries = 0;
                    self.since_recovery.clear();
                }
            }
        }
        if self.streak < TOOL_LOOP_LIMIT {
            return Verdict::Run;
        }
        if !can_recover || self.recoveries >= MAX_RECOVERIES {
            return Verdict::Stop(self.streak);
        }
        self.recoveries += 1;
        self.streak = 0;
        self.last = None;
        self.since_recovery.clear();
        Verdict::Recover(self.recoveries)
    }
}

impl ToolLoopGuard {
    /// 아직 도는 백그라운드 작업을 실제로 기다린 턴은 반복으로 세지 않는다 — 같은 호출을 다시 보내는 것이 기다리는 방법이다.
    /// 끝난 작업을 자꾸 묻는 호출은 기다리지 않으므로 그대로 센다. `results` 는 이 턴의 도구 결과다.
    pub fn forgive_waits(&mut self, calls: &[ToolCall], results: &[Value]) {
        let waited = |tc: &ToolCall| {
            crate::tools::normalize_tool_name(&loggable_call(tc).0) == "background_output"
                && results
                    .iter()
                    .filter(|m| m["tool_call_id"] == tc.id.as_str())
                    .filter_map(|m| m["content"].as_str())
                    .any(|text| first_json(text).is_some_and(|v| v["waited"] == true))
        };
        if calls.iter().any(waited) {
            self.streak = 0;
            self.last = None;
        }
    }
}

fn fingerprint(calls: &[ToolCall]) -> String {
    use sha2::{Digest, Sha256};
    calls
        .iter()
        .map(|tc| {
            let mut h = Sha256::new();
            h.update(tc.name.as_bytes());
            h.update(tc.input.to_string().as_bytes());
            let hex: String = h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect();
            format!("{}:{hex}", tc.name)
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// 실행하지 않은 호출들의 도구 결과 — 어떤 호출이 반복됐는지와 그 호출의 직전 결과를 싣는다.
/// `history` 의 마지막 assistant 메시지가 이 `calls` 다.
pub fn recovery_results(history: &[Value], calls: &[ToolCall], attempt: u32) -> Vec<Value> {
    let cap = RECAP_CHARS / calls.len().max(1);
    calls.iter().map(|tc| recovery_result(history, tc, attempt, cap)).collect()
}

fn recovery_result(history: &[Value], tc: &ToolCall, attempt: u32, cap: usize) -> Value {
    let (name, input) = loggable_call(tc);
    let args = clip(&input.to_string(), ARGS_CHARS);
    let head = format!(
        "[Tool Loop Recovery] attempt {attempt}/{MAX_RECOVERIES}: `{name}` {args} was sent {TOOL_LOOP_LIMIT} times in a row with identical arguments, so this call was not run."
    );
    let Some(text) = previous_result(history, tc) else {
        return json!({ "ok": false, "error": format!("{head} Change your arguments or approach, verify what is missing, and move on to the next step.") });
    };
    let advice = if failed(&text) {
        "It did not succeed before (see previous_result) and the same arguments will most likely fail again. Follow what that message says: change the arguments or use a different tool."
    } else {
        "You already have its result: it is repeated in previous_result. Use it and take the next step instead of sending this call again. If you are waiting for it to change, do something else first."
    };
    let whole = text.chars().count() <= cap;
    let previous = if whole {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    } else {
        Value::String(clip(&text, cap))
    };
    let cut = if whole { "" } else { " previous_result is only its beginning; ask for a smaller part if you need the rest." };
    json!({ "ok": false, "error": format!("{head} {advice}{cut}"), "previous_result": previous })
}

/// 같은 이름·인자로 부른 가장 최근의 실제 결과. "바뀌지 않음" 응답과 반복 안내는 내용이 없으니 건너뛴다.
fn previous_result(history: &[Value], tc: &ToolCall) -> Option<String> {
    for (at, msg) in history.iter().enumerate().rev() {
        let Some(calls) = msg["tool_calls"].as_array() else { continue };
        for call in calls {
            if call["function"]["name"].as_str() != Some(tc.name.as_str()) || !same_arguments(&call["function"]["arguments"], &tc.input) {
                continue;
            }
            // id 는 턴마다 다시 쓰일 수 있다 — 그 호출 바로 뒤의 도구 결과에서만 찾는다.
            let result = history[at + 1..]
                .iter()
                .take_while(|m| m["role"] == "tool")
                .find(|m| m["tool_call_id"] == call["id"])
                .and_then(|m| m["content"].as_str());
            if let Some(text) = result.filter(|t| !is_placeholder(t)) {
                return Some(crate::desktop::image_store::strip_markers(text));
            }
        }
    }
    None
}

fn same_arguments(sent: &Value, input: &Value) -> bool {
    match sent.as_str() {
        Some(text) => serde_json::from_str::<Value>(text).is_ok_and(|v| &v == input),
        None => sent == input,
    }
}

fn is_placeholder(text: &str) -> bool {
    let Some(value) = first_json(text) else { return false };
    value["unchanged"] == true || value["error"].as_str().is_some_and(|e| e.starts_with("[Tool Loop"))
}

fn failed(text: &str) -> bool {
    first_json(text).is_some_and(|v| v["ok"] == false)
}

/// 결과 뒤에 스킬 안내 같은 글이 붙어 있을 수 있어 앞의 JSON 하나만 읽는다.
fn first_json(text: &str) -> Option<Value> {
    serde_json::Deserializer::from_str(text).into_iter::<Value>().next()?.ok()
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// 로그·안내에 적을 이름과 인자 — 지연 도구 브리지는 실제 대상으로 풀고, 데스크톱 입력은 글자 대신 길이만 남긴다.
fn loggable_call(tc: &ToolCall) -> (String, Value) {
    let target = crate::agent::bridged_call(tc);
    let tc = target.as_ref().unwrap_or(tc);
    let input = if crate::desktop::is_desktop_tool(&tc.name) {
        crate::desktop::report::masked_input(&tc.input)
    } else {
        tc.input.clone()
    };
    (tc.name.clone(), input)
}

/// 실행 전에 끝난 호출(훅·권한·반복 감지가 막은 것, 엔진이 직접 답한 것)을 실행 로그에 남긴다.
/// `logged` 는 이미 기록한 호출의 순번, `results` 는 이 턴의 도구 결과다.
pub fn log_unlogged_calls(log: &mut crate::exec_log::RunExecutionLog, calls: &[ToolCall], logged: &HashSet<usize>, results: &[Value], turn: u32) {
    for (idx, tc) in calls.iter().enumerate().filter(|(idx, _)| !logged.contains(idx)) {
        // 한 턴에 같은 id 가 둘이면 순서로 맞춘다.
        let nth = calls[..idx].iter().filter(|c| c.id == tc.id).count();
        let Some(result) = results
            .iter()
            .filter(|m| m["role"] == "tool" && m["tool_call_id"].as_str() == Some(tc.id.as_str()))
            .nth(nth)
            .and_then(|m| m["content"].as_str())
        else {
            continue;
        };
        let value = first_json(result).unwrap_or(Value::Null);
        let ok = value["ok"] != false;
        let message = if ok { String::new() } else { clip(value["error"].as_str().unwrap_or(""), 500) };
        let (name, input) = loggable_call(tc);
        log.tool(&name, &input, ok, &message, turn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str, input: Value) -> ToolCall {
        ToolCall { id: id.into(), name: name.into(), input }
    }
    fn read(path: &str) -> Vec<ToolCall> {
        vec![call("r", "read_file", json!({ "path": path }))]
    }
    fn sent(tc: &ToolCall) -> Value {
        json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": tc.id, "function": { "name": tc.name, "arguments": tc.input.to_string() } }] })
    }
    fn result(id: &str, body: Value) -> Value {
        json!({ "role": "tool", "tool_call_id": id, "content": body.to_string() })
    }

    #[test]
    fn an_endless_loop_still_stops_after_two_recoveries() {
        let mut guard = ToolLoopGuard::default();
        let seen: Vec<Verdict> = (0..9).map(|_| guard.observe(&read("a"), true)).collect();
        use Verdict::*;
        assert_eq!(seen, [Run, Run, Recover(1), Run, Run, Recover(2), Run, Run, Stop(3)]);
        let mut off = ToolLoopGuard::default();
        assert_eq!((0..3).map(|_| off.observe(&read("a"), false)).last(), Some(Stop(3)));
    }

    /// plan/49 M-06: 도는 작업을 기다리는 같은 호출은 반복이 아니다. 끝난 작업을 자꾸 묻는 것은 반복이다.
    #[test]
    fn waiting_for_a_running_background_task_is_not_a_loop() {
        let ask = vec![call("b", "background_output", json!({ "id": "w1" }))];
        let mut guard = ToolLoopGuard::default();
        for turn in 0..12 {
            assert_eq!(guard.observe(&ask, true), Verdict::Run, "turn {turn}");
            guard.forgive_waits(&ask, &[result("b", json!({ "status": "running", "waited": true }))]);
        }
        let mut guard = ToolLoopGuard::default();
        let seen: Vec<Verdict> = (0..9)
            .map(|_| {
                let verdict = guard.observe(&ask, true);
                guard.forgive_waits(&ask, &[result("b", json!({ "status": "completed" }))]);
                verdict
            })
            .collect();
        assert_eq!(seen.last(), Some(&Verdict::Stop(3)), "{seen:?}");
        // 다른 도구의 결과에 같은 표시가 들어 있어도 봐주지 않는다.
        let mut guard = ToolLoopGuard::default();
        for _ in 0..2 {
            guard.observe(&read("a"), true);
            guard.forgive_waits(&read("a"), &[result("r", json!({ "waited": true }))]);
        }
        assert_eq!(guard.observe(&read("a"), true), Verdict::Recover(1));
    }

    #[test]
    fn progress_refills_the_recoveries_but_a_short_detour_does_not() {
        let lap = |guard: &mut ToolLoopGuard, others: usize, lap: usize| {
            for i in 0..others {
                assert_eq!(guard.observe(&read(&format!("{lap}-{i}")), true), Verdict::Run);
            }
            (0..3).map(|_| guard.observe(&read("a"), true)).last().unwrap()
        };
        let mut guard = ToolLoopGuard::default();
        for n in 0..5 {
            assert_eq!(lap(&mut guard, PROGRESS_CALLS, n), Verdict::Recover(1), "lap {n}");
        }
        let mut guard = ToolLoopGuard::default();
        assert_eq!(lap(&mut guard, 3, 0), Verdict::Recover(1));
        assert_eq!(lap(&mut guard, 3, 1), Verdict::Recover(2));
        assert_eq!(lap(&mut guard, 3, 2), Verdict::Stop(3));
        // 두 호출만 번갈아 부르는 것은 진행이 아니다.
        let mut guard = ToolLoopGuard::default();
        assert_eq!(lap(&mut guard, 0, 0), Verdict::Recover(1));
        for i in 0..40 {
            guard.observe(&read(if i % 2 == 0 { "x" } else { "y" }), true);
        }
        assert_eq!(lap(&mut guard, 0, 1), Verdict::Recover(2));
    }

    #[test]
    fn the_recovery_names_the_call_and_repeats_its_real_result() {
        let tc = &read("a.txt")[0];
        let history = [
            sent(tc),
            result("r", json!({ "content": "BODY" })),
            sent(tc),
            result("r", json!({ "path": "a.txt", "unchanged": true })),
            sent(tc),
        ];
        let out = &recovery_results(&history, std::slice::from_ref(tc), 1)[0];
        let text = out["error"].as_str().unwrap();
        assert!(text.starts_with("[Tool Loop Recovery] attempt 1/2: `read_file` {\"path\":\"a.txt\"}"), "{text}");
        assert!(text.contains("already have its result"));
        assert_eq!(out["previous_result"]["content"], "BODY");

        // 다음 안내도 앞 안내가 아니라 실제 결과를 싣는다.
        let mut later = history.to_vec();
        later.push(result("r", out.clone()));
        later.push(sent(tc));
        assert_eq!(recovery_results(&later, std::slice::from_ref(tc), 2)[0]["previous_result"]["content"], "BODY");
    }

    #[test]
    fn a_blocked_call_is_told_to_change_and_long_results_are_cut() {
        let tc = &read("big.txt")[0];
        let blocked = [sent(tc), result("r", json!({ "ok": false, "error": "hook: use offset/limit" })), sent(tc)];
        let out = &recovery_results(&blocked, std::slice::from_ref(tc), 1)[0];
        assert!(out["error"].as_str().unwrap().contains("did not succeed"));
        assert_eq!(out["previous_result"]["error"], "hook: use offset/limit");

        let long = [sent(tc), result("r", json!({ "content": "가".repeat(50_000) })), sent(tc)];
        let out = &recovery_results(&long, std::slice::from_ref(tc), 1)[0];
        assert_eq!(out["previous_result"].as_str().unwrap().chars().count(), RECAP_CHARS + 1);
        assert!(out["error"].as_str().unwrap().contains("only its beginning"));

        // 압축으로 결과가 사라졌으면 예전 안내로 물러선다.
        let gone = &recovery_results(&[sent(tc)], std::slice::from_ref(tc), 1)[0];
        assert!(gone["previous_result"].is_null() && gone["error"].as_str().unwrap().contains("Change your arguments"));
    }

    #[test]
    fn typed_desktop_text_is_never_named_even_through_the_bridge() {
        let act = json!({ "steps": [{ "action": "type", "text": "hunter2" }] });
        for tc in [
            call("d", "desktop_act", act.clone()),
            call("d", "call_deferred_tool", json!({ "name": "desktop_act", "arguments": act })),
        ] {
            let (name, input) = loggable_call(&tc);
            assert_eq!(name, "desktop_act");
            assert!(!input.to_string().contains("hunter2"), "{input}");
            assert!(!recovery_results(&[sent(&tc)], &[tc], 1)[0].to_string().contains("hunter2"));
        }
    }

    #[test]
    fn calls_that_never_ran_reach_the_run_log() {
        let dir = std::env::temp_dir().join(format!("connect-loop-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut log = crate::exec_log::RunExecutionLog::open(&dir, &format!("loop-{}", uuid::Uuid::new_v4()));
        log.run_start("file", &json!({}));
        let calls = [
            call("same", "read_file", json!({ "path": "a" })),
            call("same", "read_file", json!({ "path": "b" })),
            call("q", "ask_user_question", json!({ "question": "?" })),
        ];
        let results = [
            result("same", json!({ "content": "A" })),
            result("same", json!({ "ok": false, "error": "blocked by hook" })),
            result("q", json!({ "ok": true })),
        ];
        log_unlogged_calls(&mut log, &calls, &HashSet::from([0]), &results, 7);
        let lines: Vec<Value> = std::fs::read_to_string(log.path()).unwrap().lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!((&lines[0]["input"]["path"], &lines[0]["ok"], &lines[0]["message"]), (&json!("b"), &json!(false), &json!("blocked by hook")));
        assert_eq!((&lines[1]["tool"], &lines[1]["ok"], &lines[1]["turn"]), (&json!("ask_user_question"), &json!(true), &json!(7)));
        let _ = std::fs::remove_file(log.path());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

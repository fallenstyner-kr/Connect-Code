//! `--output-format tty` — 답은 stdout, 진행은 사람이 읽는 줄로 stderr.
//!
//! 스트리밍 조각은 줄바꿈 없이 이어 쓰고, 이미 흘려 보낸 답은 `finalAnswer` 에서 다시 쓰지 않는다.
//! 모르는 메시지는 원시 JSON 으로 쏟지 않고 조용히 넘긴다.

use serde_json::Value;
use std::collections::HashSet;
use std::io::{self, Write};

/// 한 실행의 터미널 출력 상태.
#[derive(Default)]
pub struct TtyOutput {
    /// 이번 차례에 stdout 으로 이미 보낸 글.
    streamed: String,
    /// stdout 의 마지막 글자가 줄바꿈이 아닌가.
    line_open: bool,
    thinking_noted: bool,
    /// 같은 진행·오류 줄을 두 번 쓰지 않기 위한 기억 (차례가 끝나면 비운다).
    noted: HashSet<String>,
    /// 흘러오는 답을 모았다가 그 시도가 받아들여진 뒤에 쓴다 (stdout 이 터미널이 아닐 때).
    deferred: bool,
    /// 아직 쓰지 않은 이번 시도의 글.
    pending: String,
}

impl TtyOutput {
    pub fn new(deferred: bool) -> Self {
        TtyOutput {
            deferred,
            ..Default::default()
        }
    }

    /// 웹뷰 메시지 한 개를 터미널에 쓴다.
    pub fn render(
        &mut self,
        message: &Value,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> io::Result<()> {
        let event = &message["event"];
        let kind = message["type"].as_str().unwrap_or("");
        if matches!(
            kind,
            "toolStart" | "finalAnswer" | "slashResult" | "streamEnd" | "permissionRequest" | "userQuestion"
        ) {
            let accepted = std::mem::take(&mut self.pending);
            self.answer(&accepted, out)?;
        }
        match kind {
            "streamChunk" => {
                self.thinking_noted = false;
                if self.deferred {
                    self.pending.push_str(text_of(&message["value"]));
                } else {
                    self.answer(text_of(&message["value"]), out)?;
                }
            }
            "reasoningChunk" => {
                if !self.thinking_noted {
                    self.thinking_noted = true;
                    self.note("[thinking]", err)?;
                }
            }
            "streamReplace" => {
                // 이미 쓴 글은 지울 수 없다 — 중복 판정 기준만 바꾼다.
                let replaced = message["text"].as_str().or_else(|| event["text"].as_str());
                if let Some(t) = replaced {
                    self.streamed = t.to_string();
                }
            }
            "finalAnswer" => {
                let text = text_of(&message["value"]);
                if !self.already_written(text) {
                    self.close_line(out)?;
                    self.answer(text, out)?;
                }
                self.close_line(out)?;
            }
            "slashResult" => {
                let result = &message["result"];
                let text = match result["text"].as_str() {
                    Some(t) => t.to_string(),
                    None => serde_json::to_string_pretty(&result["value"]).unwrap_or_default(),
                };
                self.close_line(out)?;
                self.answer(&text, out)?;
                self.close_line(out)?;
            }
            "streamEnd" => {
                self.close_line(out)?;
                self.streamed.clear();
                self.noted.clear();
                self.thinking_noted = false;
            }
            "toolStart" => {
                self.close_line(out)?;
                self.thinking_noted = false;
                let name = message["toolUse"]["name"].as_str().unwrap_or("tool");
                self.note(&format!("[tool] {name}"), err)?;
            }
            "toolEnd" => {
                let name = message["toolUse"]["name"].as_str().unwrap_or("tool");
                let ok = message["ok"].as_bool().unwrap_or(false);
                let line = if ok {
                    format!("[tool] {name} ok")
                } else {
                    let reason = first_line(text_of(&message["result"]["content"]));
                    let failed = if message["result"]["guided"] == true { "" } else { " failed" };
                    format!("[tool] {name}{failed}: {reason}")
                };
                self.note(&line, err)?;
            }
            "error" => {
                // 요약(`cause` 가 있다)이 같은 오류를 설명과 함께 다시 보낸다 — 처음부터 그 글로 쓰면 원문이 따로 나오지 않는다.
                let text = text_of(&message["message"]);
                let explained = Some(text).filter(|t| !t.is_empty() && message["cause"].is_null()).and_then(crate::webview::explain_error);
                self.once("error", explained.as_deref().unwrap_or(text), err)?
            }
            "failure" => self.once("error", text_of(&event["failure"]["message"]), err)?,
            "userMessage" => {
                let text = event["message"].as_str().or_else(|| message["message"].as_str());
                let level = event["level"].as_str().unwrap_or("info");
                self.once(level, text.unwrap_or(""), err)?;
            }
            "focusInput" => self.once("info", text_of(&message["notice"]), err)?,
            "progress" => {
                // 미완료 안내는 `incompleteRun` 한 줄로 충분하다.
                let stage = event["stage"].as_str().unwrap_or("");
                if matches!(stage, "model-wait" | "tool-wait") {
                    // 대기 안내(10초마다 갱신)는 터미널에서는 첫 줄만 쓴다 — 갱신 때마다 줄이 쌓이지 않게.
                    // 끝나면(done) 다시 낼 수 있게 표식을 지운다.
                    let marker = format!("\u{0}wait:{stage}");
                    if event["status"].as_str() == Some("running") {
                        if self.noted.insert(marker) {
                            self.note(&format!("[status] {}", text_of(&event["title"])), err)?;
                        }
                    } else {
                        self.noted.remove(&marker);
                    }
                } else if stage != "incomplete" {
                    self.once("status", text_of(&event["title"]), err)?;
                    if event["status"].as_str() == Some("failed") {
                        self.once("error", text_of(&event["detail"]), err)?;
                    }
                }
            }
            "retry" => {
                let line = format!(
                    "[retry] {}/{} {}",
                    event["attempt"].as_u64().unwrap_or(0),
                    event["total"].as_u64().unwrap_or(0),
                    text_of(&event["errorSummary"]),
                );
                // 다시 받을 답이다 — 실패한 시도의 글은 쓰지 않는다.
                self.pending.clear();
                self.close_line(out)?;
                self.note(&line, err)?;
            }
            "recovery" => {
                let text = event["errorSummary"].as_str().or_else(|| event["message"].as_str());
                self.once("recovery", text.unwrap_or(""), err)?;
            }
            "permissionRequest" => {
                let request = &message["request"];
                let name = request["toolUse"]["name"].as_str().unwrap_or("tool");
                self.close_line(out)?;
                self.note(
                    &format!("[permission] {name}: {}", text_of(&request["reason"])),
                    err,
                )?;
            }
            "permissionResolved" => {
                if message["decision"].as_str() == Some("deny") {
                    self.note("[permission] denied", err)?;
                }
            }
            "userQuestion" => {
                let question = text_of(&event["question"]);
                if !question.is_empty() {
                    let options: Vec<&str> = event["options"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    self.close_line(out)?;
                    let line = if options.is_empty() {
                        format!("[question] {question}")
                    } else {
                        format!("[question] {question} ({})", options.join(" / "))
                    };
                    self.note(&line, err)?;
                }
            }
            "incompleteRun" => {
                let reason = text_of(&message["stopReason"]);
                let plain = plain_stop_reason(&reason);
                self.once("incomplete", &plain, err)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn answer(&mut self, text: &str, out: &mut dyn Write) -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        out.write_all(text.as_bytes())?;
        out.flush()?;
        self.streamed.push_str(text);
        self.line_open = !text.ends_with('\n');
        Ok(())
    }

    fn close_line(&mut self, out: &mut dyn Write) -> io::Result<()> {
        if self.line_open {
            self.line_open = false;
            out.write_all(b"\n")?;
            out.flush()?;
        }
        Ok(())
    }

    /// 최종 답이 이미 흘려 보낸 글 안에 있는가 — 도구 앞뒤의 글을 이어 붙인 답은
    /// 줄바꿈만 다를 수 있어 공백을 빼고 비교한다.
    fn already_written(&self, text: &str) -> bool {
        let wanted = squeeze(text);
        wanted.is_empty() || squeeze(&self.streamed).contains(&wanted)
    }

    fn once(&mut self, label: &str, text: &str, err: &mut dyn Write) -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if !self.noted.insert(text.to_string()) {
            return Ok(());
        }
        self.note(&format!("[{label}] {text}"), err)
    }

    fn note(&mut self, line: &str, err: &mut dyn Write) -> io::Result<()> {
        writeln!(err, "{line}")?;
        err.flush()
    }
}

fn text_of(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(messages: &[Value]) -> (String, String) {
        let mut tty = TtyOutput::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        for m in messages {
            tty.render(m, &mut out, &mut err).unwrap();
        }
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn streamed_answer_is_written_once() {
        let (out, _) = run(&[
            json!({"type": "streamChunk", "value": "ANSWER-"}),
            json!({"type": "streamChunk", "value": "42"}),
            json!({"type": "finalAnswer", "value": "ANSWER-42"}),
            json!({"type": "streamEnd"}),
        ]);
        assert_eq!(out, "ANSWER-42\n");
    }

    #[test]
    fn joined_final_text_across_a_tool_call_is_not_repeated() {
        let (out, err) = run(&[
            json!({"type": "streamChunk", "value": "reading"}),
            json!({"type": "toolStart", "toolUse": {"name": "read_file"}}),
            json!({"type": "toolEnd", "toolUse": {"name": "read_file"}, "ok": true}),
            json!({"type": "streamChunk", "value": "done"}),
            json!({"type": "finalAnswer", "value": "reading\n\ndone"}),
        ]);
        assert_eq!(out, "reading\ndone\n");
        assert_eq!(err, "[tool] read_file\n[tool] read_file ok\n");
    }

    #[test]
    fn a_guided_read_is_not_called_a_failure() {
        let end = |guided: bool| json!({"type": "toolEnd", "toolUse": {"name": "read_file"}, "ok": false, "result": {"content": "read it in parts", "guided": guided}});
        assert_eq!(run(&[end(true)]).1, "[tool] read_file: read it in parts\n");
        assert_eq!(run(&[end(false)]).1, "[tool] read_file failed: read it in parts\n");
    }

    #[test]
    fn answer_that_was_never_streamed_is_written() {
        let (out, _) = run(&[json!({"type": "finalAnswer", "value": "only here"})]);
        assert_eq!(out, "only here\n");
    }

    #[test]
    fn same_answer_in_a_later_turn_is_written_again() {
        let (out, _) = run(&[
            json!({"type": "streamChunk", "value": "ok"}),
            json!({"type": "finalAnswer", "value": "ok"}),
            json!({"type": "streamEnd"}),
            json!({"type": "finalAnswer", "value": "ok"}),
        ]);
        assert_eq!(out, "ok\nok\n");
    }

    #[test]
    fn reasoning_and_unknown_messages_never_print_json() {
        let (out, err) = run(&[
            json!({"type": "reasoningChunk", "value": "The"}),
            json!({"type": "reasoningChunk", "value": " user"}),
            json!({"type": "contextWindow", "event": {}}),
            json!({"type": "agentStatus", "event": {"x": 1}}),
        ]);
        assert!(out.is_empty());
        assert_eq!(err, "[thinking]\n");
    }

    /// 49차 재시험: 한국어 화면에도 `[error] provider 429 …` 원문이 먼저 나왔다.
    #[test]
    fn a_server_error_is_explained_once() {
        let raw = "provider 429 Too Many Requests: slow down";
        let explained = crate::webview::explain_error(raw).unwrap();
        let (_, err) = run(&[json!({"type": "error", "message": raw}), json!({"type": "error", "message": explained, "cause": raw})]);
        assert_eq!(err, format!("[error] {explained}\n"));
        assert!(!explained.starts_with(raw) && explained.contains(raw), "{explained}");
    }

    #[test]
    fn a_piped_answer_keeps_only_the_attempt_that_was_not_retried() {
        let retry = json!({"type": "retry", "event": {"attempt": 1, "total": 3}});
        let part = json!({"type": "streamChunk", "value": "partial"});
        let messages = [
            part.clone(),
            retry.clone(),
            part.clone(),
            retry,
            part,
            json!({"type": "error", "message": "stream ended early"}),
            json!({"type": "streamEnd"}),
        ];
        let mut piped = TtyOutput::new(true);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        for (i, m) in messages.iter().enumerate() {
            piped.render(m, &mut out, &mut err).unwrap();
            assert!(i + 1 == messages.len() || out.is_empty(), "message {i} wrote early");
        }
        assert_eq!(out, b"partial\n");
        // 터미널은 지금처럼 흘려 쓴다.
        assert_eq!(run(&messages).0, "partial\npartial\npartial\n");
    }

    #[test]
    fn a_piped_answer_is_written_before_the_tool_that_follows_it() {
        let mut piped = TtyOutput::new(true);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        for m in [
            json!({"type": "streamChunk", "value": "reading"}),
            json!({"type": "toolStart", "toolUse": {"name": "read_file"}}),
            json!({"type": "streamChunk", "value": "done"}),
            json!({"type": "finalAnswer", "value": "reading\n\ndone"}),
        ] {
            piped.render(&m, &mut out, &mut err).unwrap();
        }
        assert_eq!(out, b"reading\ndone\n");
    }

    #[test]
    fn slash_result_goes_to_stdout_once() {
        let (out, _) = run(&[
            json!({"type": "slashResult", "result": {"kind": "text", "text": "help text"}}),
            json!({"type": "finalAnswer", "value": "help text"}),
        ]);
        assert_eq!(out, "help text\n");
    }
}

/// 끝까지 가지 못한 이유를 사람이 읽는 문장으로 — 내부 코드(`empty-response`)만 보이면 무엇을 해야 할지 모른다.
fn plain_stop_reason(reason: &str) -> String {
    let said = match reason {
        "empty-response" => crate::i18n::tr(
            "모델이 빈 응답을 보내 작업을 마치지 못했습니다. 다시 실행하거나 모델·서버 상태를 확인하세요.",
            "The model returned an empty reply, so the work did not finish. Run it again or check the model and server.",
        ),
        "incomplete" | "length" => crate::i18n::tr(
            "응답이 길이 제한에 걸려 끝까지 오지 못했습니다. 이어서 실행하거나 더 작게 나눠 요청하세요.",
            "The reply hit the length limit before finishing. Continue the run or ask for smaller steps.",
        ),
        "max-iterations" => crate::i18n::tr(
            "반복 한도에 도달해 일시 중지했습니다. 위 정리를 보고 이어서 실행하거나 --max-iterations 로 늘리세요.",
            "Paused at the iteration limit. Continue from the summary above or raise --max-iterations.",
        ),
        "context-blocked" => crate::i18n::tr(
            "입력이 모델의 컨텍스트 창보다 커서 보내지 못했습니다. 입력을 줄이거나 파일로 나눠 읽게 하세요.",
            "The input is larger than the model's context window and was not sent. Shorten it or let the agent read it from files.",
        ),
        _ => return reason.to_string(),
    };
    format!("{said} ({reason})")
}

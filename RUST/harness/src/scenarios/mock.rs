//! 하네스 안의 모의 모델 서버 — 엔진이 실제 HTTP·SSE 경로를 지나게 한다(plan/46 K-20).
//!
//! `stub://` 는 요청을 보내지 않아 스트림 끝·종료 사유·도구 결과 되돌림 같은 결함이 드러나지 않는다.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::webview::lock;

/// 요청 본문 상한(16 MiB).
const MAX_BODY: usize = 16 * 1024 * 1024;

/// 모델의 답 한 번.
pub struct Reply {
    pub text: &'static str,
    /// 도구 호출(이름, 인자) — 있으면 `finish_reason` 은 `tool_calls`.
    pub call: Option<(&'static str, Value)>,
    pub finish: &'static str,
}

impl Reply {
    pub fn text(text: &'static str) -> Self {
        Reply { text, call: None, finish: "stop" }
    }

    pub fn call(name: &'static str, input: Value) -> Self {
        Reply { text: "", call: Some((name, input)), finish: "tool_calls" }
    }

    fn tool_calls(&self) -> Option<Value> {
        self.call.as_ref().map(|(name, input)| {
            json!([{ "index": 0, "id": "mock-call-1", "type": "function",
                     "function": { "name": name, "arguments": input.to_string() } }])
        })
    }

    /// (content-type, 본문)
    fn encode(&self, stream: bool) -> (&'static str, String) {
        let usage = json!({ "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 });
        if !stream {
            let mut message = json!({ "role": "assistant", "content": self.text });
            if let Some(calls) = self.tool_calls() {
                message["tool_calls"] = calls;
            }
            let body = json!({ "choices": [{ "index": 0, "message": message, "finish_reason": self.finish }], "usage": usage });
            return ("application/json", body.to_string());
        }
        let mut out = String::new();
        let mut push = |v: Value| {
            out.push_str("data: ");
            out.push_str(&v.to_string());
            out.push_str("\n\n");
        };
        if !self.text.is_empty() {
            push(json!({ "choices": [{ "index": 0, "delta": { "content": self.text } }] }));
        }
        if let Some(calls) = self.tool_calls() {
            push(json!({ "choices": [{ "index": 0, "delta": { "tool_calls": calls } }] }));
        }
        push(json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": self.finish }], "usage": usage }));
        out.push_str("data: [DONE]\n\n");
        ("text/event-stream", out)
    }
}

type Script = dyn Fn(&Value) -> Reply + Send + Sync;

pub struct Mock {
    pub url: String,
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
}

impl Mock {
    /// 빈 포트에 서버를 연다. `script` 는 채팅 요청 본문을 보고 답을 고른다.
    pub fn start(script: impl Fn(&Value) -> Reply + Send + Sync + 'static) -> std::io::Result<Mock> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let script: Arc<Script> = Arc::new(script);
        let (seen, stopped) = (requests.clone(), stop.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (script, seen) = (script.clone(), seen.clone());
                thread::spawn(move || {
                    let _ = serve(stream, &*script, &seen);
                });
            }
        });
        Ok(Mock { url: format!("http://{addr}/v1"), addr, requests, stop })
    }

    /// 받은 채팅 요청 본문 — 도착 순서.
    pub fn requests(&self) -> Vec<Value> {
        lock(&self.requests).clone()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 막혀 있는 accept 를 깨운다.
        let _ = TcpStream::connect(self.addr);
    }
}

fn serve(mut stream: TcpStream, script: &Script, seen: &Mutex<Vec<Value>>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length.min(MAX_BODY)];
    reader.read_exact(&mut body)?;

    let (content_type, answer) = match serde_json::from_slice::<Value>(&body) {
        Ok(request) if request_line.contains("/chat/completions") => {
            lock(seen).push(request.clone());
            script(&request).encode(request["stream"] == true)
        }
        _ => ("application/json", json!({ "data": [{ "id": "mock" }, { "id": "mock-sub" }] }).to_string()),
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    )?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_encoded_for_both_request_kinds() {
        let call = Reply::call("tool_search", json!({ "query": "x" }));
        let (kind, sse) = call.encode(true);
        assert_eq!(kind, "text/event-stream");
        assert!(sse.contains("tool_search") && sse.contains("\"finish_reason\":\"tool_calls\"") && sse.ends_with("data: [DONE]\n\n"), "{sse}");
        let (kind, whole) = Reply::text("done").encode(false);
        assert_eq!(kind, "application/json");
        let v: Value = serde_json::from_str(&whole).unwrap();
        assert_eq!(v["choices"][0]["message"]["content"], "done");
        assert_eq!(v["choices"][0]["finish_reason"], "stop");
    }
}

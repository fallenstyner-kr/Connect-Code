//! IDE 브리지 — 창 없이 데스크톱 호스트를 돌린다 (`connect-desktop --bridge <vscode|vs2022>`).
//!
//! VS Code · VS2022 확장은 화면과 호스트 로직을 따로 구현하지 않고, 이 프로세스가 주는 **데스크톱 화면**을
//! 띄우고 메시지만 옮긴다. 그래서 기능을 데스크톱에 한 번 넣으면 세 곳에 같이 나온다.
//!
//! 프로토콜 (한 줄에 JSON 하나)
//! - 확장 → 브리지(stdin): 화면이 `window.ipc.postMessage` 로 보낸 문자열 그대로.
//! - 브리지 → 확장(stdout):
//!   - `{"bridge":"page","html":…}`  맨 처음 한 번. 그대로 웹뷰에 싣는다.
//!   - `{"bridge":"eval","js":…}`    화면에서 실행할 스크립트.
//!   - `{"bridge":"openLink","url":…}` 확장이 사용자에게 확인하고 연다.
//!
//! stdin 이 닫히면(확장 종료) 데스크톱의 창 닫기와 같은 정리를 하고 끝난다.

use super::*;
use std::io::{BufRead, Write};

/// 확장 종류 — 화면이 호스트로 말을 보내는 방법만 다르다.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IdeHost {
    VsCode,
    Vs2022,
}

impl IdeHost {
    pub fn parse(raw: &str) -> Option<IdeHost> {
        match raw {
            "vscode" => Some(IdeHost::VsCode),
            "vs2022" => Some(IdeHost::Vs2022),
            _ => None,
        }
    }
}

/// VS Code 웹뷰: 진짜 `acquireVsCodeApi` 를 한 번 잡아 `window.ipc` 로 감싸고, 공용 화면의 심이
/// 데스크톱처럼 동작하게 한다. 호스트가 보낸 스크립트는 `eval` 없이 nonce 를 단 `<script>` 로 실행한다.
/// VS Code 웹뷰는 `confirm()` 창을 띄우지 못하고 늘 거짓을 돌려줘 삭제 같은 동작이 막힌다 —
/// 같은 질문을 8초 안에 다시 받으면 확인한 것으로 본다.
const VSCODE_SHIM: &str = r#"
(function () {
  var api = acquireVsCodeApi();
  try { window.acquireVsCodeApi = undefined; } catch (e) {}
  window.ipc = { postMessage: function (s) { api.postMessage({ __ipc: String(s) }); } };
  // VS Code 가 웹뷰 body 에 주는 기본 여백을 없앤다 — 데스크톱 화면은 가장자리까지 쓴다.
  var reset = document.createElement("style");
  reset.textContent = "body{padding:0!important;margin:0!important}";
  (document.head || document.documentElement).appendChild(reset);
  window.addEventListener("message", function (event) {
    // SEC-M02: VS Code 웹뷰 호스트 출처 외의 postMessage 는 무시한다.
    var orig = String(event.origin || "");
    if (orig !== "" && orig !== window.location.origin && orig.indexOf("vscode-webview://") !== 0) return;
    var m = event.data;
    if (!m || typeof m.__eval !== "string") return;
    var tag = document.createElement("script");
    tag.nonce = "__BRIDGE_NONCE__";
    tag.textContent = m.__eval;
    document.documentElement.appendChild(tag);
    tag.remove();
  });
  var asked = { text: "", at: 0 };
  window.confirm = function (text) {
    var now = Date.now();
    if (asked.text === text && now - asked.at < 8000) { asked = { text: "", at: 0 }; return true; }
    asked = { text: text, at: now };
    var old = document.getElementById("connectBridgeConfirm");
    if (old) old.remove();
    var box = document.createElement("div");
    box.id = "connectBridgeConfirm";
    box.setAttribute("role", "alert");
    box.style.cssText = "position:fixed;left:50%;bottom:20px;transform:translateX(-50%);z-index:2147483647;max-width:90%;padding:10px 14px;border-radius:8px;background:#3a2a0c;color:#ffd98a;border:1px solid #b7791f;font-size:12.5px;white-space:pre-wrap";
    var ko = String(window.__connectLocale || navigator.language || "").toLowerCase().indexOf("ko") === 0;
    box.textContent = text + (ko ? "\n→ 진행하려면 같은 동작을 한 번 더 하세요." : "\n→ Do the same action again to proceed.");
    (document.body || document.documentElement).appendChild(box);
    setTimeout(function () { box.remove(); }, 8000);
    return false;
  };
})();
"#;

/// WebView2: 문자열로 보내면 확장이 그대로 stdin 에 쓴다.
const VS2022_SHIM: &str = r#"
window.ipc = { postMessage: function (s) { window.chrome.webview.postMessage(String(s)); } };
"#;

/// 데스크톱 화면 한 장: 공용 페이지 + 호스트 심 + 데스크톱 덧씌움(창에서는 초기화 스크립트로 들어가는 것).
pub fn bridge_page(html: &str, init_script: &str, host: IdeHost) -> Result<String, String> {
    let nonce = html
        .split("'nonce-")
        .nth(1)
        .and_then(|rest| rest.split('\'').next())
        .ok_or("page has no CSP nonce")?
        .to_string();
    let shim = match host {
        IdeHost::VsCode => VSCODE_SHIM.replace("__BRIDGE_NONCE__", &nonce),
        IdeHost::Vs2022 => VS2022_SHIM.to_string(),
    };
    let inline = |src: &str| {
        let safe = escape_inline_script_ci(src);
        format!("<script nonce=\"{nonce}\">{safe}</script>\n")
    };
    let at = html.find("</head>").ok_or("page has no </head>")?;
    Ok(format!("{}{}{}{}", &html[..at], inline(&shim), inline(init_script), &html[at..]))
}

/// SEC-M02: 대소문자 구분 없이 `</script` 와 `<!--` 를 이스케이프해 인라인 `<script>` 조기 탈출을 막는다.
fn escape_inline_script_ci(src: &str) -> String {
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

/// 부모 IDE 로 한 줄을 보낸다. 쓰기에 실패하면(파이프가 끊겼다) `false` — 호출한 쪽이 종료한다 (V-11).
fn emit(message: Value) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{message}").is_ok() && out.flush().is_ok()
}

/// V-11: 화면이 보내는 한 줄(IPC)의 최대 크기. 이보다 긴 줄은 버린다.
const MAX_IPC_LINE_BYTES: usize = 16 * 1024 * 1024;

enum StdinLine {
    Eof,
    Text(String),
    TooLong,
}

/// 줄 하나를 `max` 바이트까지만 읽는다. 넘으면 그 줄의 나머지를 읽어 버리고 `TooLong`.
fn read_line_capped(reader: &mut impl BufRead, max: usize) -> std::io::Result<StdinLine> {
    use std::io::Read;
    let mut buf = Vec::new();
    let n = reader.by_ref().take(max as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(StdinLine::Eof);
    }
    if buf.last() == Some(&b'\n') || buf.len() <= max {
        return Ok(StdinLine::Text(String::from_utf8_lossy(&buf).into_owned()));
    }
    loop {
        let mut sink = Vec::new();
        let m = reader.by_ref().take(64 * 1024).read_until(b'\n', &mut sink)?;
        if m == 0 || sink.last() == Some(&b'\n') {
            return Ok(StdinLine::TooLong);
        }
    }
}

pub fn run_bridge(ctx: &Ctx, ipc_inbox: IpcInbox, host: IdeHost) {
    let mut builder = EventLoopBuilder::<Cmd>::with_user_event();
    let event_loop: EventLoop<Cmd> = builder.build();
    let proxy = event_loop.create_proxy();

    let html = connect_engine::webview::page_html(&None).expect("webview page html failed");
    match bridge_page(&html, &page_init_script(ctx), host) {
        Ok(page) => {
            let _ = emit(serde_json::json!({ "bridge": "page", "html": page, "version": env!("CARGO_PKG_VERSION") }));
        }
        Err(error) => {
            eprintln!("[bridge] {error}");
            std::process::exit(1);
        }
    }

    // 여기에는 나눠 쓰는 화면 프로세스가 없다 — 바로 작업에 들어가 띄우는 것이 함께 끝나게 한다.
    let _job_guard = attach_kill_on_close_job();
    start_host_threads(ctx, &proxy, ipc_inbox);

    let page = PageInbox::new(ctx, proxy.clone());
    let exit = proxy.clone();
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            match read_line_capped(&mut stdin, MAX_IPC_LINE_BYTES) {
                Ok(StdinLine::Text(line)) => {
                    if let Ok(message) = serde_json::from_str::<Value>(line.trim().trim_start_matches('\u{feff}')) {
                        page.accept(message);
                    }
                }
                Ok(StdinLine::TooLong) => eprintln!("[bridge] dropped an IPC line over {MAX_IPC_LINE_BYTES} bytes"),
                Ok(StdinLine::Eof) | Err(_) => break,
            }
        }
        let _ = exit.send_event(Cmd::Exit);
    });
    let exit_on_broken_pipe = proxy.clone();

    let ctx_exit = ctx.clone();
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Cmd::Eval(js, reply)) => {
                let sent = emit(serde_json::json!({ "bridge": "eval", "js": js }));
                let _ = reply.send("null".to_string());
                if !sent {
                    let _ = exit_on_broken_pipe.send_event(Cmd::Exit);
                }
            }
            Event::UserEvent(Cmd::EvalFireAndForget(js)) => {
                if !emit(serde_json::json!({ "bridge": "eval", "js": js })) {
                    let _ = exit_on_broken_pipe.send_event(Cmd::Exit);
                }
            }
            Event::UserEvent(Cmd::OpenLink(url)) => {
                if !emit(serde_json::json!({ "bridge": "openLink", "url": url })) {
                    let _ = exit_on_broken_pipe.send_event(Cmd::Exit);
                }
            }
            Event::UserEvent(Cmd::SetTitle(_)) => {}
            Event::UserEvent(Cmd::Exit) => {
                flush_input_drafts();
                if let Some(mcp) = ctx_exit.mcp_host.get() {
                    mcp.shutdown();
                }
                // 창이 없다 — 크기 잠금을 쥔 채 불러, 데스크톱 앱의 창 크기 설정을 덮어쓰지 않는다.
                let _no_window = ctx_exit.window_size.lock();
                shutdown_on_exit_fast(
                    &ctx_exit.window_size,
                    &ctx_exit.window_position,
                    &ctx_exit.config_file,
                    &ctx_exit.workspace_shared,
                    &ctx_exit.engine,
                    &ctx_exit.engine_busy,
                    &ctx_exit.local_a2a,
                );
                *flow = ControlFlow::Exit;
                std::process::exit(0);
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// V-11: 상한을 넘는 줄은 버려지고, 그 줄의 나머지와 뒤따르는 정상 줄은 영향을 받지 않는다.
    #[test]
    fn read_line_capped_drops_only_the_oversized_line() {
        let input = format!("ok1\n{}\nok2\nlast", "x".repeat(300_000));
        let mut r = std::io::Cursor::new(input.into_bytes());
        let mut seen = Vec::new();
        loop {
            match read_line_capped(&mut r, 1000).unwrap() {
                StdinLine::Text(t) => seen.push(t.trim().to_string()),
                StdinLine::TooLong => seen.push("<too long>".to_string()),
                StdinLine::Eof => break,
            }
        }
        assert_eq!(seen, ["ok1", "<too long>", "ok2", "last"]);
    }

    #[test]
    fn the_bridge_page_is_the_desktop_page_with_the_host_shim_before_the_overlays() {
        let html = connect_engine::webview::page_html(&None).unwrap();
        let overlay = "window.__overlayMarker = '</script>';";
        for (host, marker) in [(IdeHost::VsCode, "acquireVsCodeApi();"), (IdeHost::Vs2022, "chrome.webview.postMessage")] {
            let page = bridge_page(&html, overlay, host).unwrap();
            let head = &page[..page.find("</head>").unwrap()];
            let (shim, over) = (head.find(marker).unwrap(), head.find("__overlayMarker").unwrap());
            assert!(shim < over, "{host:?}: 심이 덧씌움보다 먼저");
            assert!(head.contains("<\\/script>'"), "덧씌움 안의 닫는 태그는 이스케이프");
            assert!(!page.contains("__BRIDGE_NONCE__"));
        }
        assert!(IdeHost::parse("vscode").is_some() && IdeHost::parse("vim").is_none());
    }
}

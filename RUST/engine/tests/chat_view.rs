//! 49차: 대화 화면의 순수 함수를 Node 로 그대로 불러 본다. 표는 `chat_markdown.js` · `chat_view.js`.

use std::path::Path;
use std::process::Command;

fn run_node(script: &str, args: &[&str]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node 가 없어 화면 시험을 건너뜁니다: {script}");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("node")
        .arg(root.join("tests").join(script))
        .args(args.iter().map(|a| root.join(a)))
        .output()
        .expect("node 실행");
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// BUG-062: 화면의 마크다운이 강조가 아닌 `*` · `_` 를 삼키지 않는다.
#[test]
fn the_chat_view_keeps_every_asterisk_and_underscore_that_is_not_emphasis() {
    run_node("chat_markdown.js", &["../webview/formatter.js"]);
}

/// BUG-081 · 085: 되살린 첨부는 이름만, 끝 사유는 모두 우리말로.
#[test]
fn the_chat_view_names_attachments_and_stop_reasons_in_words() {
    run_node("chat_view.js", &["../webview/main.js", "../webview/i18n/ko.json", "src/agent.rs"]);
}

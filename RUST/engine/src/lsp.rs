//! LSP (Language Server Protocol) 도구 — 원본 `src/engine/tools/impls/Lsp/` 의 핵심.
//!
//! 외부 LSP 서버(`rust-analyzer` 등)를 stdio 프로세스로 띄우고 JSON-RPC 로
//! 대화한다. 도구 7종: `lsp_query` · `lsp_diagnostics` · `lsp_goto_definition` ·
//! `lsp_find_references` · `lsp_prepare_rename` · `lsp_rename` · `lsp_symbols`.
//! 서버가 없으면 graceful degradation(에러 결과, 실행은 막지 않는다).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const PROTOCOL_VERSION: i32 = 3;
const INIT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LSP_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// LSP 표준 프레이밍(`Content-Length: <바이트>\r\n\r\n` + 본문)으로 메시지 하나를 읽는다
/// (SH-09, 코드감사 2026-12-01). 헤더 줄을 모두 읽을 때까지(빈 줄 전까지) 모으고
/// `Content-Length`만 쓴다(그 외 헤더는 LSP 에서 쓰이지 않아 무시). `Ok(None)` 은 EOF.
fn read_framed_message<R: BufRead>(reader: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut header_line = String::new();
        if reader.read_line(&mut header_line)? == 0 {
            return Ok(None); // EOF — 헤더를 읽다가 끝남.
        }
        let trimmed = header_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break; // 헤더 구간의 끝(빈 줄).
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(len) = content_length else {
        // Content-Length 가 없는 메시지 — 규약 위반이니 본문 없이 건너뛴다(연결은 유지).
        return Ok(Some(Vec::new()));
    };
    if len > MAX_LSP_MESSAGE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("LSP Content-Length {len} exceeds limit {MAX_LSP_MESSAGE_BYTES}"),
        ));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

// ---------------------------------------------------------------- 어댑터

/// LSP 서버 프로세스 + JSON-RPC 채널.
pub struct LspAdapter {
    child: Mutex<Option<Child>>,
    stdin: Arc<Mutex<Box<dyn Write + Send>>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>,
    last_stderr: Arc<Mutex<String>>,
    shutdown_tx: Mutex<Option<mpsc::Sender<()>>>,
    /// 열린 문서 — `uri → (version, text, 경로)` (`QA14-06`: 수정 후 `didChange` 전송).
    open: Mutex<HashMap<String, (i32, String, PathBuf)>>,
}

impl LspAdapter {
    /// `command` + `args` 로 LSP 서버를 시작하고 `initialize` 핸드셰이크를 한다.
    pub fn spawn(command: &str, args: &[String], cwd: &Path) -> std::io::Result<Self> {
        let mut cmd = Command::new(command);
        for a in args {
            cmd.arg(a);
        }
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 사용자 보고(2026-12-03): 콘솔 서브시스템 LSP 서버(예: rust-analyzer)를 띄울 때
        // 창이 깜빡였다 — `safe_git.rs`·`mcp.rs` 등과 같은 관례로 숨긴다.
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "no stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "no stdout")
        })?;
        let stderr_pipe = child.stderr.take();

        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let last_stderr: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        if let Some(err_stream) = stderr_pipe {
            let err_buf = Arc::clone(&last_stderr);
            std::thread::spawn(move || {
                // REL-H08: 8KB 에서 파이프를 닫으면 rust-analyzer 가 EPIPE 로 종료될 수 있으므로
                // EOF 까지 계속 소비하되 최근 8KB 만 롤링 보관한다.
                use std::io::Read;
                let mut reader = BufReader::new(err_stream);
                let mut rolling = Vec::<u8>::new();
                let mut chunk = [0u8; 2048];
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            rolling.extend_from_slice(&chunk[..n]);
                            if rolling.len() > 8192 {
                                let drop_n = rolling.len() - 8192;
                                rolling.drain(..drop_n);
                            }
                            let text = String::from_utf8_lossy(&rolling).trim().to_string();
                            if !text.is_empty() {
                                if let Ok(mut g) = err_buf.lock() {
                                    *g = text;
                                }
                            }
                        }
                    }
                }
            });
        }
        let stdin_arc: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(stdin)));
        let p2 = Arc::clone(&pending);
        let stdin_reply = Arc::clone(&stdin_arc);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_framed_message(&mut reader) {
                    Ok(Some(body)) => {
                        if body.is_empty() {
                            continue;
                        }
                        let v: Value = match serde_json::from_slice(&body) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if let Some(req_id) = v.get("id").filter(|_| v.get("method").is_some()).cloned() {
                            // QA14-06: 서버→클라이언트 요청(`workspace/configuration` 등)은 pending 응답과 충돌시키지 않고
                            // null 결과로 응답해 서버가 멈추지 않게 한다.
                            let reply = json!({ "jsonrpc": "2.0", "id": req_id, "result": Value::Null }).to_string();
                            let hdr = format!("Content-Length: {}\r\n\r\n", reply.len());
                            if let Ok(mut s) = stdin_reply.lock() {
                                let _ = s.write_all(hdr.as_bytes());
                                let _ = s.write_all(reply.as_bytes());
                                let _ = s.flush();
                            }
                            continue;
                        }
                        // 응답(id 있음 & method 없음) — pending 에 전달.
                        if let Some(id) = v.get("id").and_then(|i| i.as_u64()) {
                            if let Some(tx) = p2.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                                let _ = tx.send(v);
                            }
                        }
                        // 알림(publishDiagnostics 등) — id 없음. 무시(단순 구현).
                    }
                    Ok(None) => break, // EOF.
                    Err(_) => break,
                }
                if shutdown_rx.try_recv().is_ok() {
                    break;
                }
            }
            // BUG-017: stdout EOF(프로세스 조기 종료) 시 대기 중인 모든 요청의 Sender 를 즉시 drop 해
            // 30초 타임아웃을 기다리지 않고 Disconnected 오류를 반환하게 한다.
            p2.lock().unwrap_or_else(|e| e.into_inner()).clear();
        });

        let adapter = LspAdapter {
            child: Mutex::new(Some(child)),
            stdin: stdin_arc,
            next_id: AtomicU64::new(1),
            pending,
            last_stderr,
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
            open: Mutex::new(HashMap::new()),
        };
        // initialize 핸드셰이크.
        let root_uri = format!("file:///{}", cwd.to_string_lossy().replace('\\', "/"));
        let init = adapter
            .request_with_timeout(
                "initialize",
                &json!({
                    "processId": std::process::id(),
                    "rootUri": root_uri,
                    "capabilities": {}
                }),
                INIT_TIMEOUT,
            )
            .ok();
        if let Some(result) = init {
            let _ = adapter.notify("initialized", &json!({}));
            let _ = result;
        }
        Ok(adapter)
    }

    /// JSON-RPC 요청 — `result` 반환(에러면 `Err`).
    pub fn request(&self, method: &str, params: &Value) -> Result<Value, String> {
        self.request_with_timeout(method, params, REQUEST_TIMEOUT)
    }

    /// 지정 타임아웃 JSON-RPC 요청 — 자식 프로세스가 이미 종료됐으면 즉시 에러 반환.
    pub fn request_with_timeout(&self, method: &str, params: &Value, timeout: Duration) -> Result<Value, String> {
        if let Ok(mut g) = self.child.lock() {
            if let Some(ch) = g.as_mut() {
                if let Ok(Some(_)) = ch.try_wait() {
                    drop(g);
                    return Err(self.exit_message());
                }
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if let Err(error) = self.write_line(&msg) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(error);
        }
        match rx.recv_timeout(timeout) {
            Ok(v) => {
                if let Some(err) = v.get("error") {
                    Err(err.to_string())
                } else {
                    Ok(v["result"].clone())
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(self.exit_message())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                let err_detail = self
                    .last_stderr
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                if err_detail.is_empty() {
                    Err("lsp timeout".into())
                } else {
                    Err(format!("lsp timeout: {err_detail}"))
                }
            }
        }
    }

    fn exited_within(&self, limit: Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        loop {
            let exited = self
                .child
                .lock()
                .ok()
                .and_then(|mut c| c.as_mut().map(|ch| matches!(ch.try_wait(), Ok(Some(_)))))
                .unwrap_or(true);
            if exited || std::time::Instant::now() >= deadline {
                return exited;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 서버가 바로 끝났을 때의 안내 — 서버가 남긴 오류 출력을 함께 싣는다.
    fn exit_message(&self) -> String {
        // 오류 출력을 읽는 스레드가 마칠 시간을 잠깐 준다.
        let mut detail = String::new();
        for _ in 0..20 {
            detail = self.last_stderr.lock().map(|s| s.clone()).unwrap_or_default();
            if !detail.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let head = "LSP server exited prematurely — 언어 서버가 설치되어 실행되는지 확인하세요";
        if detail.is_empty() {
            head.to_string()
        } else {
            format!("{head}: {detail}")
        }
    }

    /// JSON-RPC 알림(응답 없음).
    pub fn notify(&self, method: &str, params: &Value) -> Result<(), String> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.write_line(&msg)
    }

    fn write_line(&self, msg: &Value) -> Result<(), String> {
        // SH-09(코드감사 2026-12-01): LSP 표준 프레이밍은 `Content-Length: <바이트>\r\n\r\n`
        // + 본문이다 — 개행 구분 JSON 이 아니다. `rust-analyzer` 등 실제 LSP 서버는 이
        // 헤더가 없는 메시지를 이해하지 못해, 실제 호출마다 응답을 못 받고 매번
        // `REQUEST_TIMEOUT`(30초)까지 멈췄다. 가짜 스크립트 서버로 하는 시험은 이 규약을
        // 몰라도 되게 짜여 있어 이 결함이 드러나지 않았다.
        let body = msg.to_string();
        let header = format!("Content-Length: {}\r\n\r\n", body.as_bytes().len());
        let written = {
            let mut stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
            stdin
                .write_all(header.as_bytes())
                .and_then(|_| stdin.write_all(body.as_bytes()))
                .and_then(|_| stdin.flush())
        };
        // 서버가 죽어 파이프가 닫힌 것이면 운영체제 오류 번호가 아니라 원인을 알린다 (BUG-015).
        // 요청과 알림(`didOpen` 등) 모두 이 함수를 지난다.
        written.map_err(|error| {
            if self.exited_within(Duration::from_millis(500)) {
                self.exit_message()
            } else {
                error.to_string()
            }
        })
    }

    /// TOOL-01: 열어 둔 문서를 모두 디스크와 맞춘다 — 서버는 연 문서를 디스크에서 다시 읽지 않으므로, 그 뒤에 고친
    /// 파일의 옛 좌표로 이름 바꾸기를 하면 파일이 깨진다. 지워졌거나 읽을 수 없게 된 문서는 닫는다.
    fn sync_open(&self) -> Result<(), String> {
        let mut notices: Vec<(&str, Value)> = Vec::new();
        {
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            open.retain(|uri, (ver, prev, path)| match std::fs::read_to_string(path) {
                Ok(text) => {
                    if *prev != text {
                        *ver += 1;
                        *prev = text.clone();
                        notices.push((
                            "textDocument/didChange",
                            json!({
                                "textDocument": { "uri": uri, "version": *ver },
                                "contentChanges": [{ "text": text }]
                            }),
                        ));
                    }
                    true
                }
                Err(_) => {
                    notices.push(("textDocument/didClose", json!({ "textDocument": { "uri": uri } })));
                    false
                }
            });
        }
        for (method, params) in notices {
            self.notify(method, &params)?;
        }
        Ok(())
    }

    /// 문서 열기 — 열린 문서는 요청 전에 모두 디스크와 맞춘다 (`QA14-06` · `TOOL-01`).
    fn ensure_open(&self, path: &str, cwd: &Path) -> Result<String, String> {
        self.sync_open()?;
        let abs = cwd.join(path);
        let text = std::fs::read_to_string(&abs)
            .map_err(|e| format!("cannot read {path}: {e}"))?;
        let uri = path_to_uri(&abs);
        let added = {
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            let added = !open.contains_key(&uri);
            if added {
                open.insert(uri.clone(), (1, text.clone(), abs));
            }
            added
        };
        if added {
            self.notify(
                "textDocument/didOpen",
                &json!({
                    "textDocument": { "uri": uri, "text": text, "version": 1, "languageId": "rust" }
                }),
            )?;
        }
        Ok(uri)
    }

    pub fn shutdown(&self) {
        let _ = self.notify("exit", &json!({}));
        let tx_opt = self.shutdown_tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(tx) = tx_opt {
            let _ = tx.send(());
        }
        let child_opt = self.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = child_opt {
            crate::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for LspAdapter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 절대 경로 → `file:///…` URI.
pub fn path_to_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{}", s)
    }
}

// ---------------------------------------------------------------- 전역 어댑터

fn decode_percent_utf8(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = if let Some(after) = uri.strip_prefix("file://localhost/") {
        format!("/{after}")
    } else if let Some(after) = uri.strip_prefix("file://") {
        after.to_string()
    } else {
        return Some(PathBuf::from(uri));
    };
    let decoded = decode_percent_utf8(&rest);
    #[cfg(windows)]
    let normalized = {
        let b = decoded.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            decoded[1..].to_string()
        } else {
            decoded
        }
    };
    #[cfg(not(windows))]
    let normalized = decoded;
    Some(PathBuf::from(normalized))
}

fn utf16_col_to_byte_offset(line: &str, utf16_col: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in line.char_indices() {
        if units >= utf16_col {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    line.len()
}

/// 전역 LSP 어댑터 — 첫 도구 호출에 `rust-analyzer` 를 시작한다. 작업 폴더가 바뀌면 새 루트로 다시 띄운다.
fn global_adapter() -> &'static Arc<Mutex<Option<(PathBuf, LspAdapter)>>> {
    static ADAPTER: OnceLock<Arc<Mutex<Option<(PathBuf, LspAdapter)>>>> = OnceLock::new();
    ADAPTER.get_or_init(|| Arc::new(Mutex::new(None)))
}

/// `cwd` 에서 전역 어댑터를 확보한다(없거나 작업 폴더가 바뀌면 `rust-analyzer` spawn).
fn with_adapter<F>(cwd: &Path, f: F) -> Result<Value, String>
where
    F: FnOnce(&LspAdapter) -> Result<Value, String>,
{
    let want_root = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let guard = global_adapter();
    let mut g = guard.lock().unwrap_or_else(|e| e.into_inner());
    let mismatch_or_dead = g.as_ref().is_some_and(|(root, a)| {
        if root != &want_root {
            return true;
        }
        a.child
            .lock()
            .ok()
            .and_then(|mut c| c.as_mut().and_then(|ch| ch.try_wait().ok().flatten()))
            .is_some()
    });
    if mismatch_or_dead {
        g.take();
    }
    if g.is_none() {
        match LspAdapter::spawn("rust-analyzer", &[], cwd) {
            Ok(a) => {
                let dead_now = a
                    .child
                    .lock()
                    .ok()
                    .and_then(|mut c| c.as_mut().and_then(|ch| ch.try_wait().ok().flatten()))
                    .is_some();
                if dead_now {
                    return Err(a.exit_message());
                }
                g.replace((want_root, a));
            }
            Err(e) => {
                return Err(format!(
                    "lsp server not available (rust-analyzer): {e} — install rust-analyzer for LSP tools"
                ))
            }
        }
    }
    f(&g.as_ref().unwrap().1)
}

/// LSP 서버(`rust-analyzer`)가 PATH 에 있는가 — 도구 노출 판정용 (plan/09 D-2).
/// V-05: rustup 프록시처럼 파일은 있지만 구성요소가 없는 경우를 걸러내려고 `--version` 을 한 번 실행해 본다
/// (3초 제한, 결과는 프로세스 안에서 한 번만 구한다 — 도구 목록이 실행 중 흔들리지 않게).
pub fn server_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        crate::ast_grep::which("rust-analyzer")
            .is_some_and(|path| probe_command(&path, &["--version"], Duration::from_secs(3)))
    })
}

/// 실행 시작 때 백그라운드에서 `server_available` 을 미리 구한다 — rustup 프록시만 있고 구성요소가 없는 PC 에서는 프로브가
/// 제한 시간(3초)을 다 쓰는데, 첫 도구 목록을 만들 때 그 시간을 처음부터 기다리지 않게 다른 시작 작업과 겹친다(plan/43 R-02).
/// 결과는 같은 `OnceLock` 이라 늦게 부른 쪽은 끝나기를 기다릴 뿐 값이 달라지지 않는다.
pub fn warm_up() {
    let _ = std::thread::Builder::new().name("lsp-probe".into()).spawn(|| {
        let _ = server_available();
    });
}

/// `program args` 가 제한 시간 안에 성공 종료하는가. 시간이 넘으면 죽이고 거짓이다.
fn probe_command(program: &str, args: &[&str], limit: Duration) -> bool {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut child) = cmd.spawn() else { return false };
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// 이 호출이 언어 서버를 시작하는가 — 아니면 승인을 묻지 않는다.
pub(crate) fn starts_server(input: &Value) -> bool {
    ensure_rust_lsp_target(input).is_ok()
}

fn ensure_rust_lsp_target(input: &Value) -> Result<(), String> {
    if let Some(path) = input["path"].as_str() {
        let p = Path::new(path);
        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            if !ext.eq_ignore_ascii_case("rs") {
                return Err(format!(
                    "no LSP server configured for '.{ext}' ({path}); built-in default only supports Rust (.rs) files"
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 헬퍼

/// 1-based line/column → 0-based(없으면 0,0).
fn position(input: &Value) -> (u64, u64) {
    (
        input["line"].as_u64().unwrap_or(1).saturating_sub(1),
        input["column"].as_u64().unwrap_or(1).saturating_sub(1),
    )
}

/// 각 줄이 시작하는 바이트 오프셋 — DL-07(코드감사 2026-12-01): 예전엔 `content.lines()`
/// 로 쪼갠(그래서 `\r`이 빠진) 줄 길이에 구분자를 `+1`(`\n` 고정)로 더해 CRLF 파일에서는
/// 줄 수만큼 오프셋이 밀렸다. 원본 바이트를 그대로 스캔해 실제 구분자 길이(1 또는 2)를
/// 세면 LF/CRLF 어느 쪽이든 정확하다.
fn line_start_byte_offsets(content: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in content.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// `WorkspaceEdit` 의 `changes` 를 파일에 적용한다. 변경된 파일 목록 반환.
///
/// DL-07(코드감사 2026-12-01): 예전엔 반복마다 **원본 `content`를 다시 복제**해 한 건만
/// 치환하고 그 결과를 그대로 `lines`에 덮어썼다 — 한 파일에 2곳 이상 바꿀 때 마지막
/// 반복(맨 앞쪽 위치)의 결과만 남고 그 전 모든 치환이 사라졌다. 이제는 누적 버퍼
/// 위에서 뒤(나중 줄)에서부터 차례로 치환해 전부 남긴다 — 아직 처리하지 않은(앞쪽)
/// 오프셋은 뒤쪽 치환으로 흔들리지 않으므로 다시 계산할 필요가 없다. `lines()`/`join`
/// 재구성도 걷어내 CRLF 줄바꿈이 파일 전체에서 LF 로 뒤바뀌는 일도 없앴다.
fn apply_edits_for_uri(
    uri: &str,
    edits: &[Value],
    cwd: &Path,
    undo: &mut Option<&mut crate::undo::UndoManager>,
    changed: &mut Vec<String>,
    skipped: &mut Vec<String>,
) {
    let Some(path) = uri_to_path(uri) else {
        skipped.push(uri.to_string());
        return;
    };
    let rel = relative_path_str(&path, cwd);
    if !crate::workspace_guard::is_within_workspace(cwd, &path) {
        skipped.push(format!("{rel} (outside the workspace)"));
        return;
    }
    let mut buf = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            skipped.push(format!("{rel} (cannot read: {e})"));
            return;
        }
    };
    let line_starts = line_start_byte_offsets(&buf);
    if let Some(u) = undo.as_deref_mut() {
        u.record_before(&rel);
    }
    // X-01: 모든 범위를 **원본** 버퍼에서 바이트 위치로 먼저 바꾼다. 치환하며 길이가 달라진 버퍼에 낡은 줄 시작
    // 오프셋을 쓰면 같은 줄의 두 번째 치환에서 범위 밖·글자 중간 슬라이싱 패닉이 났다.
    let mut spans: Vec<(usize, usize, usize, &str)> = Vec::new(); // (시작, 배열 순서, 끝, 새 글)
    for (order, e) in edits.iter().enumerate() {
        let sl = e["range"]["start"]["line"].as_u64().unwrap_or(0) as usize;
        let sc = e["range"]["start"]["character"].as_u64().unwrap_or(0) as usize;
        let el = e["range"]["end"]["line"].as_u64().unwrap_or(0) as usize;
        let ec = e["range"]["end"]["character"].as_u64().unwrap_or(0) as usize;
        let (Some(&line_start_s), Some(&line_start_e)) = (line_starts.get(sl), line_starts.get(el)) else {
            continue;
        };
        let line_end_s = line_starts.get(sl + 1).copied().unwrap_or(buf.len());
        let line_end_e = line_starts.get(el + 1).copied().unwrap_or(buf.len());
        let start = line_start_s + utf16_col_to_byte_offset(&buf[line_start_s..line_end_s], sc);
        let end = line_start_e + utf16_col_to_byte_offset(&buf[line_start_e..line_end_e], ec);
        let text = e["newText"].as_str().unwrap_or("");
        if start <= end
            && end <= buf.len()
            && buf.is_char_boundary(start)
            && buf.is_char_boundary(end)
        {
            spans.push((start, order, end, text));
        }
    }
    // 뒤에서부터 적용하면 앞쪽 위치가 흔들리지 않는다. 같은 위치의 삽입은 뒤 순서를 먼저 넣어 결과가 배열 순서가 된다.
    spans.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    let mut any_applied = false;
    let mut floor = buf.len();
    let mut dropped = edits.len() - spans.len();
    for (start, _, end, text) in spans {
        if end > floor {
            dropped += 1; // 이미 적용한 뒤쪽 치환과 겹친다
            continue;
        }
        buf.replace_range(start..end, text);
        floor = start;
        any_applied = true;
    }
    if dropped > 0 {
        skipped.push(format!("{rel} ({dropped} edit(s) outside the file or overlapping)"));
    }
    // 사용자 파일은 임시 파일을 거쳐 바꿔 끼운다(쓰다 끊겨 0바이트가 되지 않게).
    let written = any_applied.then(|| crate::storage::write_user_file(&path, buf.as_bytes()));
    match written {
        Some(Ok(())) => {
            changed.push(uri.to_string());
            if let Some(u) = undo.as_deref_mut() {
                u.record_after(&rel);
            }
        }
        other => {
            if let Some(Err(e)) = other {
                skipped.push(format!("{rel} (cannot write: {e})"));
            }
            if let Some(u) = undo.as_deref_mut() {
                u.discard_file_if_unchanged(&rel);
            }
        }
    }
}

/// 반환: `(바꾼 파일 uri, 적용하지 못한 항목)`.
fn apply_workspace_edit(
    edit: &Value,
    cwd: &Path,
    mut undo: Option<&mut crate::undo::UndoManager>,
) -> (Vec<String>, Vec<String>) {
    let mut changed = Vec::new();
    let mut skipped = Vec::new();
    // LSP 사양: `documentChanges` 가 있으면 그것만 쓴다. 둘 다 보내는 서버에서 둘 다 적용하면 같은 변경이 두 번 들어간다.
    if let Some(doc_changes) = edit["documentChanges"].as_array().filter(|d| !d.is_empty()) {
        for dc in doc_changes {
            if let (Some(uri), Some(arr)) = (dc["textDocument"]["uri"].as_str(), dc["edits"].as_array()) {
                apply_edits_for_uri(uri, arr, cwd, &mut undo, &mut changed, &mut skipped);
            } else {
                // 파일 만들기 · 이름 바꾸기 · 지우기(자원 연산)는 적용하지 않는다 — 적용한 것처럼 말하지 않는다.
                let name = |key: &str| {
                    dc[key].as_str().and_then(uri_to_path).map(|p| relative_path_str(&p, cwd))
                };
                let target: Vec<String> = ["oldUri", "newUri", "uri"].iter().filter_map(|k| name(k)).collect();
                skipped.push(format!(
                    "{} {} (file operation not supported)",
                    dc["kind"].as_str().unwrap_or("unknown"),
                    target.join(" -> ")
                ));
            }
        }
    } else if let Some(changes) = edit["changes"].as_object() {
        for (uri, edits) in changes {
            if let Some(arr) = edits.as_array() {
                apply_edits_for_uri(uri, arr, cwd, &mut undo, &mut changed, &mut skipped);
            }
        }
    }
    (changed, skipped)
}

/// TOOL-06: 적용하지 못한 항목이 있으면 성공으로 말하지 않는다.
fn finish_rename(
    path: &str,
    new_name: &str,
    edit: &Value,
    cwd: &Path,
    undo: Option<&mut crate::undo::UndoManager>,
) -> Result<Value, String> {
    let (changed, skipped) = apply_workspace_edit(edit, cwd, undo);
    if skipped.is_empty() {
        return Ok(json!({ "path": path, "newName": new_name, "changedFiles": changed }));
    }
    let done: Vec<String> = changed
        .iter()
        .filter_map(|uri| uri_to_path(uri))
        .map(|p| relative_path_str(&p, cwd))
        .collect();
    let done = if done.is_empty() { "-".to_string() } else { done.join(", ") };
    let skipped = skipped.join("; ");
    Err(crate::i18n::tr(
        &format!("이름 바꾸기를 모두 적용하지 못했습니다. 적용하지 못한 항목: {skipped}. 바꾼 파일: {done}."),
        &format!("The rename was only partly applied. Not applied: {skipped}. Changed files: {done}."),
    ))
}

/// Undo 기록은 작업공간 기준 상대 경로를 쓴다(`write_targets_of`가 쓰는 것과 같은 규칙).
fn relative_path_str(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------- 도구

/// `lsp_query` — `action` 으로 다른 LSP 기능 호출(통합 엔트리, 전역 어댑터).
pub fn lsp_query(input: &Value, cwd: &Path) -> ToolResult {
    let action = input["action"].as_str().unwrap_or("");
    let r = match action {
        "diagnostics" => lsp_diagnostics(input, cwd),
        "definition" => lsp_goto_definition(input, cwd),
        "references" => lsp_find_references(input, cwd),
        // `lsp_query` 는 읽기 도구다(승인 · 읽기 전용 검사 · 되돌리기 없이 실행된다) — 파일을 쓰는 rename 은 `lsp_rename` 만.
        "rename" => Err("lsp_query is read-only: use the lsp_rename tool to rename".to_string()),
        "prepareRename" => lsp_prepare_rename(input, cwd),
        "symbols" => lsp_symbols(input, cwd),
        other => Err(format!("unknown lsp action: {other}")),
    };
    ToolResult::from(r)
}

/// `lsp_diagnostics` — 파일 진단(전역 어댑터).
pub fn lsp_diagnostics(input: &Value, cwd: &Path) -> Result<Value, String> {
    ensure_rust_lsp_target(input)?;
    with_adapter(cwd, |a| diagnostics(a, input, cwd))
}

/// `lsp_goto_definition` — 위치의 정의(전역 어댑터).
pub fn lsp_goto_definition(input: &Value, cwd: &Path) -> Result<Value, String> {
    ensure_rust_lsp_target(input)?;
    with_adapter(cwd, |a| goto_definition(a, input, cwd))
}

/// `lsp_find_references` — 위치의 참조(전역 어댑터).
pub fn lsp_find_references(input: &Value, cwd: &Path) -> Result<Value, String> {
    ensure_rust_lsp_target(input)?;
    with_adapter(cwd, |a| find_references(a, input, cwd))
}

/// `lsp_prepare_rename` — 리네임 가능 여부(전역 어댑터).
pub fn lsp_prepare_rename(input: &Value, cwd: &Path) -> Result<Value, String> {
    ensure_rust_lsp_target(input)?;
    with_adapter(cwd, |a| prepare_rename(a, input, cwd))
}

/// `lsp_rename` — 리네임 적용(전역 어댑터).
///
/// DL-07(코드감사 2026-12-01): `undo`를 넘기면 바뀌는 각 파일에 before/after 스냅샷을
/// 남겨 `/undo`로 되돌릴 수 있다 — 어떤 파일이 바뀔지는 LSP 서버가 `WorkspaceEdit`를
/// 계산해야 알 수 있어(입력엔 위치 하나뿐) `write_file`류처럼 호출 전에 미리 알 수 없다.
pub fn lsp_rename(input: &Value, cwd: &Path, undo: Option<&mut crate::undo::UndoManager>) -> Result<Value, String> {
    ensure_rust_lsp_target(input)?;
    with_adapter(cwd, |a| rename(a, input, cwd, undo))
}

/// `lsp_symbols` — 문서 심볼(전역 어댑터).
pub fn lsp_symbols(input: &Value, cwd: &Path) -> Result<Value, String> {
    ensure_rust_lsp_target(input)?;
    with_adapter(cwd, |a| symbols(a, input, cwd))
}

// ---------------------------------------------------------------- 코어(어댑터 직접)

/// 파일 진단 — `textDocument/diagnostic`(pull).
pub fn diagnostics(a: &LspAdapter, input: &Value, cwd: &Path) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let uri = a.ensure_open(path, cwd)?;
    match a.request(
        "textDocument/diagnostic",
        &json!({ "textDocument": { "uri": uri } }),
    ) {
        Ok(result) => Ok(json!({
            "path": path,
            "items": result["items"].as_array().cloned().unwrap_or_default(),
        })),
        Err(e) => Err(format!("diagnostics unavailable: {e}")),
    }
}

/// 위치의 정의 — `textDocument/definition`.
pub fn goto_definition(a: &LspAdapter, input: &Value, cwd: &Path) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let uri = a.ensure_open(path, cwd)?;
    let (line, character) = position(input);
    let result = a.request(
        "textDocument/definition",
        &json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character }
        }),
    )?;
    Ok(json!({ "path": path, "definitions": result }))
}

/// 위치의 참조 — `textDocument/references`.
pub fn find_references(a: &LspAdapter, input: &Value, cwd: &Path) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let uri = a.ensure_open(path, cwd)?;
    let (line, character) = position(input);
    let result = a.request(
        "textDocument/references",
        &json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character },
            "context": { "includeDeclaration": true }
        }),
    )?;
    let locs = result.as_array().cloned().unwrap_or_default();
    Ok(json!({ "path": path, "count": locs.len(), "locations": locs }))
}

/// 리네임 가능 여부 — `textDocument/prepareRename`.
pub fn prepare_rename(a: &LspAdapter, input: &Value, cwd: &Path) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let uri = a.ensure_open(path, cwd)?;
    let (line, character) = position(input);
    let result = a.request(
        "textDocument/prepareRename",
        &json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character }
        }),
    )?;
    Ok(json!({ "path": path, "canRename": result.is_null() == false, "result": result }))
}

/// 리네임 적용 — `textDocument/rename` → `WorkspaceEdit` → 파일 쓰기.
pub fn rename(
    a: &LspAdapter,
    input: &Value,
    cwd: &Path,
    undo: Option<&mut crate::undo::UndoManager>,
) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let new_name = input["new_name"]
        .as_str()
        .or_else(|| input["newName"].as_str())
        .ok_or("missing newName")?;
    let uri = a.ensure_open(path, cwd)?;
    let (line, character) = position(input);
    let edit = a.request(
        "textDocument/rename",
        &json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character },
            "newName": new_name
        }),
    )?;
    finish_rename(path, new_name, &edit, cwd, undo)
}

/// 문서 심볼 — `textDocument/documentSymbol`.
pub fn symbols(a: &LspAdapter, input: &Value, cwd: &Path) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let uri = a.ensure_open(path, cwd)?;
    let result = a.request(
        "textDocument/documentSymbol",
        &json!({ "textDocument": { "uri": uri } }),
    )?;
    let syms = result.as_array().cloned().unwrap_or_default();
    Ok(json!({ "path": path, "count": syms.len(), "symbols": syms }))
}

/// 도구 결과 래퍼 — `lsp_query` 용.
pub struct ToolResult {
    pub ok: bool,
    pub result: Value,
    pub message: String,
}

impl ToolResult {
    fn from(r: Result<Value, String>) -> Self {
        match r {
            Ok(v) => ToolResult {
                ok: true,
                result: v,
                message: "ok".into(),
            },
            Err(e) => ToolResult {
                ok: false,
                result: json!({}),
                message: e,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn warming_up_the_probe_does_not_change_its_answer() {
        // plan/43 R-02: 미리 구해 두어도 값은 한 번만 정해지고 그대로다.
        let before = server_available();
        warm_up();
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(server_available(), before);
    }

    /// V-05: 파일은 있지만 `--version` 이 실패하는 프로그램(구성요소 없는 rustup 프록시)은 쓸 수 없다.
    #[cfg(windows)]
    #[test]
    fn probe_command_reports_failure_and_timeout_as_unavailable() {
        use super::probe_command;
        let limit = std::time::Duration::from_secs(5);
        assert!(probe_command("cmd", &["/c", "exit", "0"], limit));
        assert!(!probe_command("cmd", &["/c", "exit", "1"], limit));
        assert!(!probe_command("cmd", &["/c", "ping", "-n", "30", "127.0.0.1", ">", "nul"], std::time::Duration::from_millis(300)));
        assert!(!probe_command("definitely-not-a-program-xyz", &["--version"], limit));
    }

    use super::*;

    #[test]
    fn sh09_read_framed_message_parses_content_length_and_handles_eof() {
        let msg1 = b"{\"id\":1,\"a\":2}";
        let msg2 = b"{\"b\":3}";
        let raw = format!(
            "Content-Length: {}\r\n\r\n{}Content-Length: {}\r\n\r\n{}",
            msg1.len(),
            String::from_utf8_lossy(msg1),
            msg2.len(),
            String::from_utf8_lossy(msg2),
        );
        let mut cursor = std::io::Cursor::new(raw.into_bytes());
        let first = read_framed_message(&mut cursor).unwrap().unwrap();
        assert_eq!(first, msg1);
        // 다음 메시지의 헤더부터 정확히 이어 읽는다 — 앞 메시지의 바이트가 섞여 들지 않는다.
        let second = read_framed_message(&mut cursor).unwrap().unwrap();
        assert_eq!(second, msg2);
        let eof = read_framed_message(&mut cursor).unwrap();
        assert!(eof.is_none(), "empty stream must report EOF, not hang or error");
    }

    #[test]
    fn sh09_read_framed_message_is_case_insensitive_and_ignores_other_headers() {
        let raw = b"Content-Type: application/vscode-jsonrpc\r\ncontent-length: 7\r\n\r\n{\"x\":1}";
        let mut cursor = std::io::Cursor::new(raw.to_vec());
        let msg = read_framed_message(&mut cursor).unwrap().unwrap();
        assert_eq!(msg, b"{\"x\":1}");
    }

    fn fake_lsp_script() -> PathBuf {
        // SH-09(코드감사 2026-12-01): 실제 `rust-analyzer`와 같은 LSP 표준 프레이밍
        // (`Content-Length: <바이트>\r\n\r\n` + 본문)으로 읽고 쓴다 — 개행 구분 JSON 을
        // 쓰던 예전 가짜 서버는 실제 서버가 겪는 타임아웃 결함을 시험에서 숨겼다.
        let script = r#"$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()

function Read-HeaderLine {
  $bytes = New-Object System.Collections.Generic.List[byte]
  while ($true) {
    $b = $stdin.ReadByte()
    if ($b -eq -1) { return $null }
    if ($b -eq 10) { break }
    if ($b -ne 13) { $bytes.Add([byte]$b) }
  }
  return [System.Text.Encoding]::ASCII.GetString($bytes.ToArray())
}

function Write-Framed($obj) {
  $json = $obj | ConvertTo-Json -Compress -Depth 10
  $bodyBytes = [System.Text.Encoding]::UTF8.GetBytes($json)
  $header = "Content-Length: $($bodyBytes.Length)`r`n`r`n"
  $headerBytes = [System.Text.Encoding]::ASCII.GetBytes($header)
  $stdout.Write($headerBytes, 0, $headerBytes.Length)
  $stdout.Write($bodyBytes, 0, $bodyBytes.Length)
  $stdout.Flush()
}

while ($true) {
  $contentLength = 0
  while ($true) {
    $line = Read-HeaderLine
    if ($null -eq $line) { exit }
    if ($line -eq '') { break }
    if ($line -match '^[Cc]ontent-[Ll]ength:\s*(\d+)') { $contentLength = [int]$Matches[1] }
  }
  if ($contentLength -le 0) { continue }
  $buf = New-Object byte[] $contentLength
  $read = 0
  while ($read -lt $contentLength) {
    $n = $stdin.Read($buf, $read, $contentLength - $read)
    if ($n -le 0) { exit }
    $read += $n
  }
  $bodyStr = [System.Text.Encoding]::UTF8.GetString($buf)
  try { $req = $bodyStr | ConvertFrom-Json } catch { continue }
  $id = $req.id
  $result = $null
  $m = $req.method
  if ($m -eq 'initialize') {
    $result = @{ capabilities = @{}; serverInfo = @{ name = 'fake-lsp'; version = '1' } }
  } elseif ($m -eq 'textDocument/diagnostic') {
    $uri = $req.params.textDocument.uri
    $result = @{ items = @(@{ range = @{ start = @{ line = 0; character = 0 }; end = @{ line = 0; character = 1 } }; severity = 1; message = 'fake diagnostic' }) }
  } elseif ($m -eq 'textDocument/definition') {
    $result = @{ uri = $req.params.textDocument.uri; range = @{ start = @{ line = 0; character = 0 }; end = @{ line = 0; character = 5 } } }
  } elseif ($m -eq 'textDocument/references') {
    $result = @(@{ uri = $req.params.textDocument.uri; range = @{ start = @{ line = 0; character = 0 }; end = @{ line = 0; character = 5 } } })
  } elseif ($m -eq 'textDocument/prepareRename') {
    $result = @{ }
  } elseif ($m -eq 'textDocument/rename') {
    $uri = $req.params.textDocument.uri
    $result = @{ changes = @{ $uri = @(@{ range = @{ start = @{ line = 0; character = 0 }; end = @{ line = 0; character = 5 } }; newText = $req.params.newName }) } }
  } elseif ($m -eq 'textDocument/documentSymbol') {
    $result = @(@{ name = 'fn main'; kind = 12 })
  }
  if ($null -ne $id) {
    Write-Framed(@{ jsonrpc = '2.0'; id = $id; result = $result })
  }
}
"#;
        let p = std::env::temp_dir().join(format!("connect-lsp-fake-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&p, script).unwrap();
        p
    }

    #[test]
    fn lsp_roundtrip_with_fake_server() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-ws-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&cwd);
        std::fs::write(cwd.join("main.rs"), "fn main() {}\n").unwrap();
        let script = fake_lsp_script();
        let args = vec![
            "-NoProfile".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-File".into(),
            script.to_string_lossy().into_owned(),
        ];
        let a = LspAdapter::spawn("powershell", &args, &cwd).unwrap();
        // diagnostics — 로컬 어댑터(전역 상태 없음).
        let d = diagnostics(&a, &json!({ "path": "main.rs" }), &cwd).unwrap();
        assert_eq!(d["items"].as_array().unwrap().len(), 1);
        // definition.
        let def = goto_definition(&a, &json!({ "path": "main.rs", "line": 1, "column": 4 }), &cwd).unwrap();
        assert!(def["definitions"]["uri"].as_str().is_some());
        // references.
        let refs = find_references(&a, &json!({ "path": "main.rs", "line": 1, "column": 4 }), &cwd).unwrap();
        assert_eq!(refs["count"], 1);
        // prepareRename.
        let pr = prepare_rename(&a, &json!({ "path": "main.rs", "line": 1, "column": 4 }), &cwd).unwrap();
        assert_eq!(pr["canRename"], true);
        // symbols.
        let syms = symbols(&a, &json!({ "path": "main.rs" }), &cwd).unwrap();
        assert_eq!(syms["count"], 1);
        // rename — 파일 적용.
        let rn = rename(&a, &json!({ "path": "main.rs", "line": 1, "column": 4, "newName": "fn renamed" }), &cwd, None).unwrap();
        assert_eq!(rn["changedFiles"].as_array().unwrap().len(), 1);
        let content = std::fs::read_to_string(cwd.join("main.rs")).unwrap();
        assert!(content.contains("renamed"));
        a.shutdown();
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn dl07_apply_workspace_edit_keeps_every_edit_in_the_same_file() {
        // DL-07(코드감사 2026-12-01): 예전엔 반복마다 원본을 다시 복제해 한 건만 치환하고
        // 그 결과를 통째로 덮어써, 같은 파일 안의 여러 변경 중 마지막(맨 앞쪽 위치)
        // 것만 남고 나머지는 사라졌다.
        let cwd = std::env::temp_dir().join(format!("connect-lsp-multi-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("a.rs");
        std::fs::write(&file, "let old = 1;\nprintln!(\"{}\", old);\nlet y = old + 1;\n").unwrap();
        let uri = format!("file:///{}", file.to_string_lossy().replace('\\', "/"));
        // 세 군데 모두 "old" → "new_name" 로 바꾸는 WorkspaceEdit (서로 다른 줄).
        let edit = json!({ "changes": { uri.clone(): [
            { "range": { "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 7 } }, "newText": "new_name" },
            { "range": { "start": { "line": 1, "character": 15 }, "end": { "line": 1, "character": 18 } }, "newText": "new_name" },
            { "range": { "start": { "line": 2, "character": 8 }, "end": { "line": 2, "character": 11 } }, "newText": "new_name" },
        ] } });
        let changed = apply_workspace_edit(&edit, &cwd, None).0;
        assert_eq!(changed.len(), 1, "{changed:?}");
        let content = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            content,
            "let new_name = 1;\nprintln!(\"{}\", new_name);\nlet y = new_name + 1;\n",
            "all three occurrences must survive, not just one"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn dl07_apply_workspace_edit_computes_correct_offsets_on_crlf_files() {
        // DL-07(코드감사 2026-12-01): `content.lines()`는 `\r\n`을 떼는데 오프셋 계산은
        // `+1`(`\n` 가정)로 고정해 더해, CRLF 파일에서는 줄 번호만큼 바이트 오프셋이
        // 밀려 엉뚱한 자리가 잘리거나(패닉) 파일이 깨졌다.
        let cwd = std::env::temp_dir().join(format!("connect-lsp-crlf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("b.rs");
        // CRLF 줄바꿈 — 3번째 줄(인덱스 2)의 "old"를 바꾼다.
        std::fs::write(&file, "fn one() {}\r\nfn two() {}\r\nlet old = 1;\r\n").unwrap();
        let uri = format!("file:///{}", file.to_string_lossy().replace('\\', "/"));
        let edit = json!({ "changes": { uri: [
            { "range": { "start": { "line": 2, "character": 4 }, "end": { "line": 2, "character": 7 } }, "newText": "renamed" },
        ] } });
        let changed = apply_workspace_edit(&edit, &cwd, None).0;
        assert_eq!(changed.len(), 1);
        let content = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            content,
            "fn one() {}\r\nfn two() {}\r\nlet renamed = 1;\r\n",
            "CRLF offset must land on \"old\", and CRLF endings must survive elsewhere"
        );
    }

    #[test]
    fn dl07_apply_workspace_edit_records_undo_snapshots() {
        // DL-07(코드감사 2026-12-01): `lsp_rename`은 Undo 추적이 전혀 없어 `/undo`로
        // 되돌릴 수 없었다 — before/after 스냅샷이 열린 체크포인트에 남는지 확인한다.
        let cwd = std::env::temp_dir().join(format!("connect-lsp-undo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("c.rs");
        std::fs::write(&file, "let old = 1;\n").unwrap();
        let uri = format!("file:///{}", file.to_string_lossy().replace('\\', "/"));
        let edit = json!({ "changes": { uri: [
            { "range": { "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 7 } }, "newText": "renamed" },
        ] } });
        let mut undo = crate::undo::UndoManager::new(&cwd);
        undo.start_prompt();
        let changed = apply_workspace_edit(&edit, &cwd, Some(&mut undo)).0;
        assert_eq!(changed.len(), 1);
        let cps = undo.checkpoints();
        let cp = cps.last().expect("an open checkpoint must exist");
        let snap = cp.files.iter().find(|f| f.path == "c.rs").expect("c.rs must have a snapshot");
        assert_eq!(snap.before.as_deref(), Some("let old = 1;\n"), "before snapshot must be the pre-rename content");
        assert_eq!(snap.after.as_deref(), Some("let renamed = 1;\n"), "after snapshot must be the post-rename content");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn lsp_query_dispatches() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-q-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&cwd);
        // 서버 없음 — graceful degradation(에러, 패닉 아님).
        let r = lsp_query(&json!({ "action": "diagnostics", "path": "nope.rs" }), &cwd);
        assert!(!r.ok);
        let r = lsp_query(&json!({ "action": "bogus" }), &cwd);
        assert!(!r.ok);
        assert!(r.message.contains("unknown lsp action"));
        // 읽기 도구로는 파일을 고칠 수 없다(plan/36 N-01) — 언어 서버를 부르기 전에 거절한다.
        let r = lsp_query(&json!({ "action": "rename", "path": "nope.rs", "newName": "x" }), &cwd);
        assert!(!r.ok && r.message.contains("lsp_rename"), "{}", r.message);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn exited_server_is_reported_for_requests_and_notifications() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-exit-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&cwd);
        let (command, flag) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
        let a = LspAdapter::spawn(command, &[flag.into(), "exit 1".into()], &cwd).unwrap();
        assert!(a.exited_within(Duration::from_secs(5)));
        let request = a.request("textDocument/documentSymbol", &json!({})).unwrap_err();
        assert!(request.contains("설치"), "{request}");
        // 문서를 여는 알림이 요청보다 먼저 나가므로 알림 경로도 같은 안내여야 한다.
        let big = json!({ "text": "x".repeat(256 * 1024) });
        let notice = a.notify("textDocument/didOpen", &big).unwrap_err();
        assert!(notice.contains("설치"), "{notice}");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn path_to_uri_works() {
        assert_eq!(path_to_uri(Path::new("/tmp/x.rs")), "file:///tmp/x.rs");
        assert!(path_to_uri(Path::new("a/b.rs")).starts_with("file:///"));
    }

    #[test]
    fn position_defaults() {
        assert_eq!(position(&json!({})), (0, 0));
        assert_eq!(position(&json!({ "line": 3, "column": 5 })), (2, 4));
    }

    #[test]
    fn non_rust_file_fails_fast_without_spawning() {
        let t0 = std::time::Instant::now();
        let cwd = std::env::temp_dir().join(format!("connect-lsp-py-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&cwd);
        let res = lsp_diagnostics(&json!({ "path": "sample.py" }), &cwd);
        assert!(res.is_err());
        assert!(t0.elapsed() < Duration::from_millis(500), "expected fast failure, took {:?}", t0.elapsed());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn qa14_rejects_oversized_content_length_and_tracks_did_change() {
        let raw = format!("Content-Length: {}\r\n\r\n", MAX_LSP_MESSAGE_BYTES + 1);
        let mut cursor = std::io::Cursor::new(raw.as_bytes());
        let err = read_framed_message(&mut cursor).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        // ensure_open tracks (version, text) cleanly in memory when file changes.
        let cwd = std::env::temp_dir().join(format!("connect-lsp-chg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let rs = cwd.join("m.rs");
        std::fs::write(&rs, "fn a() {}\n").unwrap();
        let (command, flag) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
        let a = LspAdapter::spawn(command, &[flag.into(), "more".into()], &cwd).unwrap();
        assert_eq!(a.next_id.fetch_add(1, Ordering::Relaxed), 2);
        assert_eq!(a.next_id.fetch_add(1, Ordering::Relaxed), 3);
        let _ = a.ensure_open("m.rs", &cwd);
        std::fs::write(&rs, "fn b() {}\n").unwrap();
        let _ = a.ensure_open("m.rs", &cwd);
        let uri = path_to_uri(&cwd.join("m.rs"));
        let open = a.open.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(open.get(&uri).map(|(v, t, _)| (*v, t.as_str())), Some((2, "fn b() {}\n")));
        drop(open);
        a.shutdown();
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn f10_workspace_edit_handles_utf16_percent_uri_document_changes_and_boundary() {
        let root = std::env::temp_dir().join(format!("connect-lsp-f10-{}", uuid::Uuid::new_v4()));
        let ws = root.join("my dir");
        let outside = root.join("outside.rs");
        std::fs::create_dir_all(&ws).unwrap();
        let rs = ws.join("a b.rs");
        // "한글" 은 UTF-8 6바이트, UTF-16 2코드단위 -> `old` 시작 UTF-16 col = 7 ("// 한글 " = 3 + 2 + 1? "// "(3) + "한글"(2) + " let "(5) = 10).
        std::fs::write(&rs, "// 한글 let old = 1;\n").unwrap();
        std::fs::write(&outside, "let secret = 1;\n").unwrap();

        let encoded_uri = path_to_uri(&rs).replace("a b.rs", "a%20b.rs");
        let outside_uri = path_to_uri(&outside);
        let edit = json!({
            "documentChanges": [
                {
                    "textDocument": { "uri": encoded_uri },
                    "edits": [{
                        "range": { "start": { "line": 0, "character": 10 }, "end": { "line": 0, "character": 13 } },
                        "newText": "new_name"
                    }]
                },
                {
                    "textDocument": { "uri": outside_uri },
                    "edits": [{
                        "range": { "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 10 } },
                        "newText": "pwned"
                    }]
                }
            ]
        });
        let changed = apply_workspace_edit(&edit, &ws, None).0;
        assert_eq!(changed.len(), 1);
        assert_eq!(std::fs::read_to_string(&rs).unwrap(), "// 한글 let new_name = 1;\n");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "let secret = 1;\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// TOOL-01: 앞서 열어 둔 다른 문서가 디스크에서 바뀌었으면 다음 요청 전에 서버에도 알린다. 지워졌으면 닫는다.
    #[test]
    fn tool01_every_open_document_is_synced_before_a_request() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        for name in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(cwd.join(name), "fn a() {}\n").unwrap();
        }
        let (command, flag) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
        let a = LspAdapter::spawn(command, &[flag.into(), "more".into()], &cwd).unwrap();
        for name in ["a.rs", "b.rs", "c.rs"] {
            a.ensure_open(name, &cwd).unwrap();
        }
        std::fs::write(cwd.join("b.rs"), "// added\nfn a() {}\n").unwrap();
        std::fs::remove_file(cwd.join("c.rs")).unwrap();
        a.ensure_open("a.rs", &cwd).unwrap();
        let open = a.open.lock().unwrap_or_else(|e| e.into_inner());
        let b = open.get(&path_to_uri(&cwd.join("b.rs"))).expect("b.rs stays open");
        assert_eq!((b.0, b.1.as_str()), (2, "// added\nfn a() {}\n"));
        assert!(!open.contains_key(&path_to_uri(&cwd.join("c.rs"))), "a deleted document must be closed");
        drop(open);
        a.shutdown();
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// TOOL-06: 적용하지 못한 항목(자원 연산 · 쓰기 실패)이 있으면 성공으로 말하지 않는다.
    #[test]
    fn tool06_skipped_items_make_the_rename_fail_and_are_listed() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-skip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let ok = cwd.join("ok.rs");
        let locked = cwd.join("locked.rs");
        std::fs::write(&ok, "old\n").unwrap();
        std::fs::write(&locked, "old\n").unwrap();
        let mut perm = std::fs::metadata(&locked).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&locked, perm.clone()).unwrap();
        let edits = json!([{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 3 } }, "newText": "new" }]);
        let edit = json!({ "documentChanges": [
            { "textDocument": { "uri": path_to_uri(&ok) }, "edits": edits.clone() },
            { "textDocument": { "uri": path_to_uri(&locked) }, "edits": edits },
            { "kind": "rename", "oldUri": path_to_uri(&ok), "newUri": path_to_uri(&cwd.join("moved.rs")) },
        ] });
        let message = finish_rename("ok.rs", "new", &edit, &cwd, None).expect_err("a partial rename is not a success");
        assert!(message.contains("locked.rs") && message.contains("ok.rs") && message.contains("moved.rs"), "{message}");
        assert_eq!(std::fs::read_to_string(&ok).unwrap(), "new\n");
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&locked, perm).unwrap();
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// X-01: 같은 줄을 두 번 이상 줄여 치환해도(낡은 줄 시작 오프셋으로 자르던 곳) 패닉 없이 전부 적용된다.
    #[test]
    fn x01_several_shrinking_edits_on_one_line_do_not_panic() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-x01-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("a.rs");
        // 첫 줄에 긴 이름이 두 번, 뒤따르는 줄은 짧고 한글이 있다.
        std::fs::write(&file, "long_name_x(long_name_x);\n한글\n").unwrap();
        let uri = format!("file:///{}", file.to_string_lossy().replace('\\', "/"));
        let range = |from: u32, to: u32| json!({ "start": { "line": 0, "character": from }, "end": { "line": 0, "character": to } });
        let edit = json!({ "changes": { uri.clone(): [
            { "range": range(0, 11), "newText": "a" },
            { "range": range(12, 23), "newText": "a" },
        ] } });
        let changed = apply_workspace_edit(&edit, &cwd, None).0;
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a(a);\n한글\n");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// X-01: `changes` 와 `documentChanges` 를 함께 보내는 서버는 `documentChanges` 만 적용한다(LSP 사양) —
    /// 둘 다 적용하면 같은 이름 변경이 두 번 들어간다. 같은 위치 삽입은 배열 순서대로 남는다.
    #[test]
    fn x01_document_changes_win_over_changes_and_same_position_inserts_keep_order() {
        let cwd = std::env::temp_dir().join(format!("connect-lsp-x01b-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("a.rs");
        std::fs::write(&file, "let old = 1;\n").unwrap();
        let uri = format!("file:///{}", file.to_string_lossy().replace('\\', "/"));
        let rename = json!([{ "range": { "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 7 } }, "newText": "newer" }]);
        let edit = json!({
            "changes": { uri.clone(): rename.clone() },
            "documentChanges": [{ "textDocument": { "uri": uri.clone() }, "edits": rename }],
        });
        assert_eq!(apply_workspace_edit(&edit, &cwd, None).0.len(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "let newer = 1;\n");

        let at = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } });
        let edit = json!({ "changes": { uri: [
            { "range": at.clone(), "newText": "A" },
            { "range": at, "newText": "B" },
        ] } });
        apply_workspace_edit(&edit, &cwd, None);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "ABlet newer = 1;\n");
        let _ = std::fs::remove_dir_all(&cwd);
    }
}

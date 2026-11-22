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
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const PROTOCOL_VERSION: i32 = 3;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- 어댑터

/// LSP 서버 프로세스 + JSON-RPC 채널.
pub struct LspAdapter {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Box<dyn Write + Send>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>,
    shutdown_tx: Mutex<Option<mpsc::Sender<()>>>,
    /// 열린 문서 — `uri → text`.
    open: Mutex<HashMap<String, String>>,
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
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "no stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "no stdout")
        })?;

        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let p2 = Arc::clone(&pending);
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        let line = line.trim().to_string();
                        if line.is_empty() {
                            continue;
                        }
                        let v: Value = match serde_json::from_str(&line) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        // 응답(id 있음) — pending 에 전달.
                        if let Some(id) = v.get("id").and_then(|i| i.as_u64()) {
                            if let Some(tx) = p2.lock().unwrap().remove(&id) {
                                let _ = tx.send(v);
                            }
                        }
                        // 알림(publishDiagnostics 등) — id 없음. 무시(단순 구현).
                    }
                    Err(_) => break,
                }
                if shutdown_rx.try_recv().is_ok() {
                    break;
                }
            }
        });

        let adapter = LspAdapter {
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Box::new(stdin)),
            pending,
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
            open: Mutex::new(HashMap::new()),
        };
        // initialize 핸드셰이크.
        let root_uri = format!("file:///{}", cwd.to_string_lossy().replace('\\', "/"));
        let init = adapter
            .request(
                "initialize",
                &json!({
                    "processId": std::process::id(),
                    "rootUri": root_uri,
                    "capabilities": {}
                }),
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
        let id = {
            let mut p = self.pending.lock().unwrap();
            let id = p.len() as u64 + 1;
            id
        };
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.write_line(&msg)?;
        match rx.recv_timeout(REQUEST_TIMEOUT) {
            Ok(v) => {
                if let Some(err) = v.get("error") {
                    Err(err.to_string())
                } else {
                    Ok(v["result"].clone())
                }
            }
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err("lsp timeout".into())
            }
        }
    }

    /// JSON-RPC 알림(응답 없음).
    pub fn notify(&self, method: &str, params: &Value) -> Result<(), String> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.write_line(&msg)
    }

    fn write_line(&self, msg: &Value) -> Result<(), String> {
        let mut stdin = self.stdin.lock().unwrap();
        let line = msg.to_string();
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| e.to_string())
    }

    /// 문서 열기 — `didOpen`(첫 요청 전에).
    fn ensure_open(&self, path: &str, cwd: &Path) -> Result<String, String> {
        let abs = cwd.join(path);
        let text = std::fs::read_to_string(&abs)
            .map_err(|e| format!("cannot read {path}: {e}"))?;
        let uri = path_to_uri(&abs);
        let mut open = self.open.lock().unwrap();
        if !open.contains_key(&uri) {
            open.insert(uri.clone(), text.clone());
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
        if let Some(tx) = self.shutdown_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(mut child) = self.child.lock().unwrap().take() {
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

/// 전역 LSP 어댑터 — 첫 도구 호출에 `rust-analyzer` 를 시작한다.
/// 서버가 없으면 `None`(도구는 graceful degradation).
fn global_adapter() -> &'static Arc<Mutex<Option<LspAdapter>>> {
    static ADAPTER: OnceLock<Arc<Mutex<Option<LspAdapter>>>> = OnceLock::new();
    ADAPTER.get_or_init(|| Arc::new(Mutex::new(None)))
}

/// `cwd` 에서 전역 어댑터를 확보한다(없으면 `rust-analyzer` spawn).
fn with_adapter<F>(cwd: &Path, f: F) -> Result<Value, String>
where
    F: FnOnce(&LspAdapter) -> Result<Value, String>,
{
    let guard = global_adapter();
    let mut g = guard.lock().unwrap();
    if g.is_none() {
        match LspAdapter::spawn("rust-analyzer", &[], cwd) {
            Ok(a) => {
                g.replace(a);
            }
            Err(e) => {
                return Err(format!(
                    "lsp server not available (rust-analyzer): {e} — install rust-analyzer for LSP tools"
                ))
            }
        }
    }
    f(g.as_ref().unwrap())
}

// ---------------------------------------------------------------- 헬퍼

/// 1-based line/column → 0-based(없으면 0,0).
fn position(input: &Value) -> (u64, u64) {
    (
        input["line"].as_u64().unwrap_or(1).saturating_sub(1),
        input["column"].as_u64().unwrap_or(1).saturating_sub(1),
    )
}

/// `WorkspaceEdit` 의 `changes` 를 파일에 적용한다. 변경된 파일 목록 반환.
fn apply_workspace_edit(edit: &Value, cwd: &Path) -> Vec<String> {
    let mut changed = Vec::new();
    if let Some(changes) = edit["changes"].as_object() {
        for (uri, edits) in changes {
            let p = uri
                .strip_prefix("file:///")
                .or_else(|| uri.strip_prefix("file://"))
                .unwrap_or(uri);
            let path = PathBuf::from(p);
            let content = match std::fs::read_to_string(&path) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
            // 위치 내림차순 — 앞 변경이 뒤 위치를 흐리지 않게.
            let mut sorted: Vec<&Value> = edits.as_array().map(|a| a.iter().collect()).unwrap_or_default();
            sorted.sort_by(|a, b| {
                b["range"]["start"]["line"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&a["range"]["start"]["line"].as_u64().unwrap_or(0))
            });
            for e in sorted {
                let sl = e["range"]["start"]["line"].as_u64().unwrap_or(0) as usize;
                let sc = e["range"]["start"]["character"].as_u64().unwrap_or(0) as usize;
                let el = e["range"]["end"]["line"].as_u64().unwrap_or(0) as usize;
                let ec = e["range"]["end"]["character"].as_u64().unwrap_or(0) as usize;
                if sl >= lines.len() {
                    continue;
                }
                let start = lines[..sl].iter().map(|l| l.len() + 1).sum::<usize>() + sc;
                let end = lines[..el].iter().map(|l| l.len() + 1).sum::<usize>() + ec;
                let text = e["newText"].as_str().unwrap_or("");
                if start <= content.len() && end <= content.len() && start <= end {
                    let mut new = content.clone();
                    new.replace_range(start..end, text);
                    lines = new.lines().map(|s| s.to_string()).collect();
                }
            }
            if std::fs::write(&path, lines.join("\n")).is_ok() {
                changed.push(uri.clone());
            }
        }
    }
    let _ = cwd;
    changed
}

// ---------------------------------------------------------------- 도구

/// `lsp_query` — `action` 으로 다른 LSP 기능 호출(통합 엔트리, 전역 어댑터).
pub fn lsp_query(input: &Value, cwd: &Path) -> ToolResult {
    let action = input["action"].as_str().unwrap_or("");
    let r = match action {
        "diagnostics" => lsp_diagnostics(input, cwd),
        "definition" => lsp_goto_definition(input, cwd),
        "references" => lsp_find_references(input, cwd),
        "rename" => lsp_rename(input, cwd),
        "prepareRename" => lsp_prepare_rename(input, cwd),
        "symbols" => lsp_symbols(input, cwd),
        other => Err(format!("unknown lsp action: {other}")),
    };
    ToolResult::from(r)
}

/// `lsp_diagnostics` — 파일 진단(전역 어댑터).
pub fn lsp_diagnostics(input: &Value, cwd: &Path) -> Result<Value, String> {
    with_adapter(cwd, |a| diagnostics(a, input, cwd))
}

/// `lsp_goto_definition` — 위치의 정의(전역 어댑터).
pub fn lsp_goto_definition(input: &Value, cwd: &Path) -> Result<Value, String> {
    with_adapter(cwd, |a| goto_definition(a, input, cwd))
}

/// `lsp_find_references` — 위치의 참조(전역 어댑터).
pub fn lsp_find_references(input: &Value, cwd: &Path) -> Result<Value, String> {
    with_adapter(cwd, |a| find_references(a, input, cwd))
}

/// `lsp_prepare_rename` — 리네임 가능 여부(전역 어댑터).
pub fn lsp_prepare_rename(input: &Value, cwd: &Path) -> Result<Value, String> {
    with_adapter(cwd, |a| prepare_rename(a, input, cwd))
}

/// `lsp_rename` — 리네임 적용(전역 어댑터).
pub fn lsp_rename(input: &Value, cwd: &Path) -> Result<Value, String> {
    with_adapter(cwd, |a| rename(a, input, cwd))
}

/// `lsp_symbols` — 문서 심볼(전역 어댑터).
pub fn lsp_symbols(input: &Value, cwd: &Path) -> Result<Value, String> {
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
pub fn rename(a: &LspAdapter, input: &Value, cwd: &Path) -> Result<Value, String> {
    let path = input["path"].as_str().ok_or("missing path")?;
    let new_name = input["newName"].as_str().ok_or("missing newName")?;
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
    let changed = apply_workspace_edit(&edit, cwd);
    Ok(json!({ "path": path, "newName": new_name, "changedFiles": changed }))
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
    use super::*;

    fn fake_lsp_script() -> PathBuf {
        let script = r#"$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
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
    $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 10
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
    $stdout.Write($bytes, 0, $bytes.Length)
    $stdout.Flush()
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
        let rn = rename(&a, &json!({ "path": "main.rs", "line": 1, "column": 4, "newName": "fn renamed" }), &cwd).unwrap();
        assert_eq!(rn["changedFiles"].as_array().unwrap().len(), 1);
        let content = std::fs::read_to_string(cwd.join("main.rs")).unwrap();
        assert!(content.contains("renamed"));
        a.shutdown();
        let _ = std::fs::remove_file(&script);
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
}

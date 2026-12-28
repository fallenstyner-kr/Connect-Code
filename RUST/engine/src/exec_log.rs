//! 실행 로그 · 비밀 마스킹 — 원본 `src/engine/runtime` 의 `RunExecutionLog`/`LogRedaction` 핵심.
//!
//! - `redact_secrets` — 로그에 쓰이는 문자열의 비밀 마스킹. **이름 기반이 1차, 형태 기반이 2차**.
//!   (원본 `LogRedaction` 의 16종 중 핵심을 재구현 — 이름 판정은 정규식 수량자가 아니라 코드로.)
//! - `RunExecutionLog` — 세 호스트가 공유하는 실행 로그. 사용자 공유 폴더 `<Connect Code>/logs/` 에
//!   JSON Lines 로 쓴다(`CONNECT_CODE_LOG_DIR` / `CONNECT_CODE_DATA_DIR` 로 재정의 가능).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 로그 디렉터리 이름 — AGENTS.md · 원본 `ExecutionLogStore.LOGS_DIR_NAME`.
pub const LOGS_DIR_NAME: &str = "LOG";

/// 통합 실행 로그 디렉터리를 해석한다.
/// 우선순위: `CONNECT_CODE_LOG_DIR` > `CONNECT_CODE_DATA_DIR/logs` > (단위 테스트 격리 시 `<workspace>/LOG`) > `%USERPROFILE%/Connect Code/logs`.
pub fn resolve_logs_dir(workspace: &Path) -> PathBuf {
    if let Some(p) = crate::session::log_dir_override() {
        return p;
    }
    if let Some(p) = crate::session::data_dir_override() {
        return p.join("logs");
    }
    if cfg!(test) {
        return workspace.join(LOGS_DIR_NAME);
    }
    crate::session::shared_logs_dir()
}

/// 비밀 값 규칙 버전 — 원본 `SECRET_VALUE_RULES_VERSION`.
pub const SECRET_VALUE_RULES_VERSION: &str = "redact/1";

/// 이름 기반 판정 — 키 이름이 비밀을 가리키면(값 형태 무관) `strong`,
/// `token` 은 문자열 값만(숫자 카운터 `tokenBudget`·`maxOutputTokens` 보존) `weak`.
fn classify_name(key: &str) -> Option<&'static str> {
    let k = key.to_lowercase();
    let seg: Vec<&str> = k.split(['_', '-', '.']).collect();
    let strong = ["key", "secret", "password", "passwd", "passwd", "token", "api", "auth", "credential", "cert", "private"];
    let strong_exact = ["apikey", "api_key", "secret", "password", "passwd", "token", "auth", "credential", "certificate", "privatekey", "authorization"];
    if strong_exact.iter().any(|s| k == *s || k.ends_with(&format!("_{s}")) || k.ends_with(&format!("-{s}"))) {
        return Some("strong");
    }
    // `token` 은 weak — 숫자 카운터 보존.
    if seg.contains(&"token") {
        return Some("weak");
    }
    // `api`+`key` 조합, `secret` 접미.
    if (seg.contains(&"api") && seg.contains(&"key")) || k.contains("secret") || k.contains("password") {
        return Some("strong");
    }
    let _ = &strong;
    None
}

/// 한 줄/문자열의 비밀을 마스킹한다.
/// - `key: value` / `"key": "value"` / `key=value` 형태 — 이름 기반.
/// - 알려진 키 형태(`sk-…`, `Bearer …`, JWT, AWS) — 형태 기반 2차.
pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    // 1차 — 이름 기반. `key`/`"key"` 뒤에 `: ` 또는 `=` 와 값.
    out = mask_named(&out);
    // 2차 — 형태 기반.
    out = mask_bearer(&out);
    out = mask_sk(&out);
    out = mask_aws(&out);
    out = mask_jwt(&out);
    out = mask_github(&out);
    out = mask_slack(&out);
    out = mask_google(&out);
    out = mask_pem(&out);
    out
}

/// `name: value` · `name=value` · `"name": "value"` 의 값을 마스킹.
fn mask_named(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let chars: Vec<char> = text.chars().collect();
    while i < chars.len() {
        // 키 시작 후보 — 알파벳/밑줄.
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '-' || chars[i] == '.') {
                i += 1;
            }
            let key: String = chars[start..i].iter().collect();
            // SEC-H01: JSON 따옴표 키(`"apiKey": "..."`)의 닫는 따옴표도 건너뛴다.
            let mut j = i;
            if j < chars.len() && (chars[j] == '"' || chars[j] == '\'') {
                j += 1;
            }
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            if j < chars.len() && (chars[j] == ':' || chars[j] == '=') {
                if let Some(level) = classify_name(&key) {
                    // 값 시작 — `:`/`=` 다음 공백 스킵, 인용부호 포함.
                    let mut v = j + 1;
                    while v < chars.len() && chars[v] == ' ' {
                        v += 1;
                    }
                    let quote = chars.get(v).copied().filter(|c| *c == '"' || *c == '\'');
                    if let Some(q) = quote {
                        v += 1;
                        let val_start = v;
                        // Q-11: `\"` · `\\` 이스케이프는 값의 끝이 아니다 — 예전엔 이스케이프 따옴표에서 멈춰 그 뒤의 비밀이 평문으로 남았다.
                        while v < chars.len() && chars[v] != q {
                            if chars[v] == '\\' && v + 1 < chars.len() {
                                v += 1;
                            }
                            v += 1;
                        }
                        let val: String = chars[val_start..v].iter().collect();
                        if !val.trim().is_empty() {
                            out.push_str(&chars[start..=j].iter().collect::<String>());
                            if let Some(q) = quote {
                                out.push(q);
                            }
                            out.push_str(&mask_value(&val, level));
                            if let Some(q) = quote {
                                out.push(q);
                            }
                            i = v + 1;
                            continue;
                        }
                    } else {
                        // 무인용 — 줄 끝/강 구분자까지(공백 포함 — `Bearer <token>` 같은
                        // 두 단어 값을 통째로 마스킹해야 토큰이 안 새나간다).
                        let val_start = v;
                        while v < chars.len() && !matches!(chars[v], '\n' | ',' | '}' | ']') {
                            v += 1;
                        }
                        let val: String = chars[val_start..v].iter().collect();
                        if !val.trim().is_empty() {
                            out.push_str(&chars[start..=j].iter().collect::<String>());
                            out.push_str(&mask_value(&val, level));
                            i = v;
                            continue;
                        }
                    }
                }
            }
            out.push_str(&chars[start..i].iter().collect::<String>());
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `/hooks` 목록처럼 명령줄을 보일 때 — 값을 띄어 쓴 옵션까지 가린다. 일반 글(실행 이력 · 도구 출력)에는
/// 쓰지 않는다: `PASS=12` · `-u app:app` 같은 글까지 가려진다.
pub fn redact_command_line(text: &str) -> String {
    mask_spaced(&redact_secrets(text))
}

/// 49차 BUG-021: `--password x` · `-u user:pass` · 주소 속 `user:pass@` · `SSH_KEY=x` — 명령줄에서 `:`/`=` 판정이 놓치는 모양.
fn mask_spaced(text: &str) -> String {
    use regex::{Captures, Regex};
    use std::sync::OnceLock;
    fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
        cell.get_or_init(|| Regex::new(pattern).expect("fixed pattern"))
    }
    static FLAG: OnceLock<Regex> = OnceLock::new();
    static USER: OnceLock<Regex> = OnceLock::new();
    static URL: OnceLock<Regex> = OnceLock::new();
    static ENV: OnceLock<Regex> = OnceLock::new();
    let quoted = |value: &str, level: &str| match value.chars().next() {
        Some(q @ ('"' | '\'')) if value.len() > 1 => format!("{q}{}{q}", mask_value(&value[1..value.len() - 1], level)),
        _ => mask_value(value, level),
    };
    // 비밀을 가리킬 수 있는 이름만 잡는다 — 모든 옵션을 잡으면 `-c "tool --password x"` 의 안쪽을 건너뛴다.
    let flag = re(&FLAG, r#"(^|[\s"'])(--?(?i:[a-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|private[_-]?key|auth|credential|certificate)[a-z0-9_-]*))([ \t]+)("[^"\n]*"|'[^'\n]*'|[^\s"'<>|&;-][^\s"']*)"#);
    let out = flag.replace_all(text, |c: &Captures| {
        let name = c[2].trim_start_matches('-').to_ascii_lowercase();
        // `--password-stdin` · `--token-file` 뒤의 말은 비밀이 아니다.
        let not_a_value = ["-stdin", "-file", "-path"].iter().any(|s| name.ends_with(s));
        match classify_name(&name).filter(|_| !not_a_value) {
            Some(level) => format!("{}{}{}{}", &c[1], &c[2], &c[3], quoted(&c[4], level)),
            None => c[0].to_string(),
        }
    });
    let user = re(&USER, r#"(^|\s)(-u|--user|--proxy-user)([ \t]+["']?[^\s:"']+:)([^\s"']+)"#);
    let out = user.replace_all(&out, |c: &Captures| {
        // `-u 1000:1000` 은 사용자 · 그룹 번호다.
        if c[4].chars().all(|ch| ch.is_ascii_digit()) {
            return c[0].to_string();
        }
        format!("{}{}{}{}", &c[1], &c[2], &c[3], mask_value(&c[4], "strong"))
    });
    let url = re(&URL, r#"(://[^\s/@:"']*:)([^\s/@"']+)@"#);
    let out = url.replace_all(&out, |c: &Captures| format!("{}{}@", &c[1], mask_value(&c[2], "strong")));
    let env = re(&ENV, r#"\b([A-Z0-9]+(?:_[A-Z0-9]+)*_(?:KEY|PASS|PWD)|KEY|PASS)=("[^"\n]*"|'[^'\n]*'|[^\s"';&|]+)"#);
    env.replace_all(&out, |c: &Captures| {
        // 이름 판정이 이미 가린 값은 그대로 둔다.
        if classify_name(&c[1]).is_some() {
            return c[0].to_string();
        }
        format!("{}={}", &c[1], quoted(&c[2], "strong"))
    })
    .into_owned()
}

fn mask_value(val: &str, level: &str) -> String {
    let v = val.trim();
    if v.is_empty() {
        return v.to_string();
    }
    // weak(token) 은 숫자만 보존.
    if level == "weak" && v.chars().all(|c| c.is_ascii_digit()) {
        return v.to_string();
    }
    // `Bearer <token>` — 스킴은 보존, 토큰만 마스킹(로그 가독성).
    if let Some(rest) = v.strip_prefix("Bearer ") {
        if !rest.trim().is_empty() {
            return format!("Bearer {}", mask_value(rest, level));
        }
    }
    let n = v.chars().count();
    if n <= 4 {
        return "****".to_string();
    }
    let head: String = v.chars().take(4).collect();
    format!("{head}…[redacted:{n}]")
}

/// `Bearer <token>` 형태 — `bearer ` 다음 토큰을 모두 마스킹 (SEC-H01: 원문 토큰 잔존 수정).
fn mask_bearer(text: &str) -> String {
    let needle = "bearer ";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.to_ascii_lowercase().find(needle) {
        let before = &rest[..idx];
        let after = &rest[idx + needle.len()..];
        let mut token_bytes = 0usize;
        let mut token_chars = 0usize;
        for ch in after.chars() {
            if ch.is_whitespace() || ch == '"' || ch == '\'' || ch == ',' || ch == ';' {
                break;
            }
            token_bytes += ch.len_utf8();
            token_chars += 1;
        }
        out.push_str(before);
        out.push_str("Bearer ");
        if token_chars > 0 {
            out.push_str(&format!("**[redacted:{token_chars}]"));
            rest = &after[token_bytes..];
        } else {
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `sk-…` (OpenAI/Anthropic 스타일) · `sk-ant-…`.
fn mask_sk(text: &str) -> String {
    re_mask(text, |t: &str| t.starts_with("sk-"))
}

/// AWS `AKIA…`.
fn mask_aws(text: &str) -> String {
    re_mask(text, |t: &str| t.starts_with("AKIA"))
}

/// JWT `eyJ…`.
fn mask_jwt(text: &str) -> String {
    re_mask(text, |t: &str| t.starts_with("eyJ"))
}

/// GitHub 토큰 `ghp_…` · `gho_…` · `ghs_…` · `ghr_…`.
fn mask_github(text: &str) -> String {
    re_mask(text, |t: &str| {
        t.starts_with("ghp_")
            || t.starts_with("gho_")
            || t.starts_with("ghs_")
            || t.starts_with("ghr_")
    })
}

/// Slack 토큰 `xoxb-…` · `xoxp-…` · `xoxa-…` · `xoxr-…`.
fn mask_slack(text: &str) -> String {
    re_mask(text, |t: &str| {
        t.starts_with("xoxb-")
            || t.starts_with("xoxp-")
            || t.starts_with("xoxa-")
            || t.starts_with("xoxr-")
    })
}

/// Google API 키 `AIza…`.
fn mask_google(text: &str) -> String {
    re_mask(text, |t: &str| t.starts_with("AIza"))
}

/// PEM 프라이빗 키 `-----BEGIN … PRIVATE KEY----- … -----END … PRIVATE KEY-----` 블록 전체 마스킹 (SEC-H01).
fn mask_pem(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN") {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        if let Some(end_tag) = tail.find("-----END") {
            let after_end = &tail[end_tag..];
            let block_end = after_end
                .find("-----")
                .and_then(|_| after_end[8..].find("-----").map(|k| end_tag + 8 + k + 5))
                .unwrap_or(tail.len());
            out.push_str(&format!("**[redacted:{block_end}]"));
            rest = &tail[block_end..];
        } else {
            let line_end = tail.find('\n').unwrap_or(tail.len());
            out.push_str(&format!("**[redacted:{line_end}]"));
            rest = &tail[line_end..];
        }
    }
    out.push_str(rest);
    out
}

/// 토큰(공백/인용부호/구두점으로 끊기는 연속) 중 `pred` 를 만족하는 것만 마스킹 —
/// 구분자는 그대로 보존.
fn re_mask(text: &str, pred: impl Fn(&str) -> bool) -> String {
    let is_delim = |c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ']' | ')' | '{' | '}' | ':' | '=' | '[')
    };
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if is_delim(chars[i]) {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !is_delim(chars[i]) {
            i += 1;
        }
        let tok: String = chars[start..i].iter().collect();
        if pred(&tok) && tok.chars().count() > 6 {
            let n = tok.chars().count();
            let head: String = tok.chars().take(4).collect();
            out.push_str(&format!("{head}…[redacted:{n}]"));
        } else {
            out.push_str(&tok);
        }
    }
    out
}

/// 실행 로그 설정 — quota/retention.
#[derive(Debug, Clone)]
pub struct ExecutionLogConfig {
    /// 최대 로그 파일 수 — 초과 시 오래된 파일 삭제.
    pub max_files: usize,
    /// 최대 파일 크기(byte) — 초과 시 로테이션.
    pub max_file_size: u64,
    /// 로그 디렉터리 이름.
    pub logs_dir_name: String,
}

impl Default for ExecutionLogConfig {
    fn default() -> Self {
        ExecutionLogConfig {
            max_files: 100,
            max_file_size: 10 * 1024 * 1024, // 10MB
            logs_dir_name: LOGS_DIR_NAME.to_string(),
        }
    }
}

/// 실행 로그 — `<shared_logs>/run-<id>.jsonl`.
pub struct RunExecutionLog {
    path: std::path::PathBuf,
    run_id: String,
    workspace: String,
    started: bool,
    config: ExecutionLogConfig,
    /// 실행 이력(`run_log_lookup`)에 옮길 도구 기록 `(글, 턴)` — 최근 것만.
    recent_tools: std::collections::VecDeque<(String, u32)>,
}

/// 실행 이력 한 건에 남기는 도구 기록의 상한.
pub const MAX_HISTORY_TOOL_ENTRIES: usize = 100;

impl RunExecutionLog {
    /// 공유 로그 폴더(`resolve_logs_dir`)에 런 로그를 연다.
    pub fn open(workspace: &Path, run_id: &str) -> Self {
        Self::open_with_config(workspace, run_id, ExecutionLogConfig::default())
    }

    /// 설정과 함께 런 로그를 연다.
    pub fn open_with_config(workspace: &Path, run_id: &str, config: ExecutionLogConfig) -> Self {
        let dir = if config.logs_dir_name == LOGS_DIR_NAME {
            resolve_logs_dir(workspace)
        } else {
            workspace.join(&config.logs_dir_name)
        };
        let _ = std::fs::create_dir_all(&dir);
        RunExecutionLog {
            path: dir.join(format!("run-{run_id}.jsonl")),
            run_id: run_id.to_string(),
            workspace: workspace.to_string_lossy().into_owned(),
            started: false,
            config,
            recent_tools: Default::default(),
        }
    }

    /// retention — 오래된 로그 파일 삭제(quota).
    /// `max_files` 초과 시 수정 시각이 가장 오래된 파일부터 삭제.
    ///
    /// plan/11 N-6(사용자 승인 2026-12-09): `run_start` 가 부른다. 지우는 것은 **실행 로그 `run-*.jsonl`** 뿐이다 —
    /// 같은 폴더의 `run-history.jsonl`(실행 이력)·`last-run.json`·이 실행 자신의 로그는 후보에서 뺀다.
    pub fn retain(&self) -> Result<usize, String> {
        let dir = self.path.parent().ok_or("no parent")?;
        let mut files = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name == crate::run_history::HISTORY_FILE || path == self.path || !name.starts_with("run-") {
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                    if let Ok(meta) = path.metadata() {
                        if let Ok(modified) = meta.modified() {
                            files.push((path, modified));
                        }
                    }
                }
            }
        }
        // 수정 시각 오름차순(오래된 것 먼저).
        files.sort_by(|a, b| a.1.cmp(&b.1));
        let mut removed = 0;
        // 이 실행의 로그(후보에서 뺐다)도 한도에 들어간다.
        let own = usize::from(self.path.exists());
        while files.len() + own > self.config.max_files && !files.is_empty() {
            let (path, _) = files.remove(0);
            if let Ok(_) = std::fs::remove_file(&path) {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// 현재 로그 디렉터리의 파일 수.
    pub fn file_count(&self) -> usize {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        let mut count = 0;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|e| e.to_str()) == Some("jsonl") {
                    count += 1;
                }
            }
        }
        count
    }

    /// 파일 크기 초과 여부 — 로테이션 필요.
    pub fn needs_rotation(&self) -> bool {
        if let Ok(meta) = self.path.metadata() {
            return meta.len() > self.config.max_file_size;
        }
        false
    }

    /// `run-start` 경계 — 설정 값을 싣는다(설정 화면의 값과 런이 쓴 값은 다른 사실).
    pub fn run_start(&mut self, config_level: &str, settings: &Value) {
        if self.started {
            return;
        }
        self.started = true;
        self.write(json!({
            "event": "run-start",
            "runId": self.run_id,
            "workspace": self.workspace,
            "at": now_iso(),
            "configLevel": config_level,
            "settings": redact_value(settings),
            "redactionVersion": SECRET_VALUE_RULES_VERSION,
        }));
        // plan/11 N-6: 실행 로그가 무한히 쌓이지 않게 오래된 것부터 한도까지만 남긴다.
        let _ = self.retain();
    }

    /// 도구 호출 기록 — 입력·결과는 마스킹.
    pub fn tool(&mut self, name: &str, input: &Value, ok: bool, message: &str, turn: u32) {
        let mut text = format!("{name} {} {}", if ok { "ok" } else { "failed" }, redact_value(input));
        if !ok {
            text.push_str(&format!(" — {}", redact_secrets(message)));
        }
        if self.recent_tools.len() >= MAX_HISTORY_TOOL_ENTRIES {
            self.recent_tools.pop_front();
        }
        self.recent_tools.push_back((text.chars().take(300).collect(), turn));
        self.write(json!({
            "event": "tool",
            "runId": self.run_id,
            "turn": turn,
            "tool": name,
            "ok": ok,
            "input": redact_value(input),
            "message": redact_secrets(message),
            "at": now_iso(),
        }));
    }

    /// 모아 둔 도구 기록을 꺼낸다.
    pub fn take_recent_tools(&mut self) -> Vec<(String, u32)> {
        std::mem::take(&mut self.recent_tools).into()
    }

    /// 일반 이벤트.
    pub fn event(&mut self, kind: &str, detail: &str, turn: u32) {
        self.write(json!({
            "event": kind,
            "runId": self.run_id,
            "turn": turn,
            "detail": redact_secrets(detail),
            "at": now_iso(),
        }));
    }

    /// `run-end` 경계 — `finally` 에서 호출, 예외를 던지지 않는다.
    pub fn run_end(&mut self, stop_reason: &str, iterations: u32) {
        if !self.started {
            return;
        }
        self.started = false;
        self.write(json!({
            "event": "run-end",
            "runId": self.run_id,
            "stopReason": stop_reason,
            "iterations": iterations,
            "at": now_iso(),
        }));
    }

    fn write(&self, v: Value) {
        // 한 실행의 로그도 한도를 넘으면 `.1.jsonl` 하나로 돌린다(보존 정리 대상에 함께 든다).
        if self.needs_rotation() {
            let _ = std::fs::rename(&self.path, self.path.with_extension("1.jsonl"));
        }
        if let Ok(raw) = serde_json::to_string(&v) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
            {
                let _ = f.write_all(raw.as_bytes());
                let _ = f.write_all(b"\n");
            }
        }
    }

    /// 로그 경로 — 테스트/진단.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 값 재귀 마스킹 — 객체의 키 이름 기반.
pub fn redact_value(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = serde_json::Map::new();
            for (k, val) in m {
                out.insert(k.clone(), match classify_name(k) {
                    Some(level) if level == "strong" => Value::String("****[redacted]".into()),
                    Some("weak") => match val {
                        Value::String(s) if s.chars().all(|c| c.is_ascii_digit()) => val.clone(),
                        _ => Value::String("****[redacted]".into()),
                    },
                    _ => redact_value(val),
                });
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(redact_value).collect()),
        Value::String(s) => Value::String(redact_secrets(s)),
        other => other.clone(),
    }
}

fn now_iso() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_secrets_are_masked() {
        for command in [
            "curl -H \"Authorization: Bearer DUMMYSECRET123\" https://example.invalid/",
            "curl https://example.invalid/?token=DUMMYSECRET123",
            "tool --password DUMMYSECRET123 run",
            "powershell -c \"tool --password DUMMYSECRET123\"",
            "tool --api-key \"DUMMYSECRET123\"",
            "Send-It -Token 'DUMMYSECRET123'",
            "curl -u someone:DUMMYSECRET123 https://example.invalid/",
            "git clone https://someone:DUMMYSECRET123@example.invalid/repo.git",
            "SSH_KEY=DUMMYSECRET123 deploy.sh",
            "DB_PASS='DUMMYSECRET123' deploy.sh",
            "set PASSWORD=DUMMYSECRET123&& deploy.cmd",
            "$env:MY_TOKEN='DUMMYSECRET123'",
        ] {
            let out = redact_command_line(command);
            assert!(!out.contains("SECRET123"), "{command} -> {out}");
        }
        for plain in [
            "git push -u origin main",
            "docker run -u 1000:1000 image",
            "docker login --password-stdin registry.example.invalid",
            "gen --max-tokens 4096 --key-file key.pem",
            "PWD=/tmp MONKEY=banana make",
        ] {
            assert_eq!(redact_command_line(plain), plain);
        }
        // 실행 이력 · 하위 에이전트의 검사 출력은 예전 그대로다.
        for plain in ["PASS=12", "KEY=F5", "docker run -u app:app image", "serve --auth none", "gh --secret-name abc"] {
            assert_eq!(redact_secrets(plain), plain);
        }
        assert!(!redact_secrets("token=ghp_abc123def456ghi789").contains("def456"));
    }

    #[test]
    fn oversized_run_log_rotates_into_one_backup() {
        let dir = std::env::temp_dir().join(format!("connect-rotate-{}", uuid::Uuid::new_v4()));
        let mut log = RunExecutionLog::open_with_config(
            &dir,
            "r1",
            ExecutionLogConfig { max_file_size: 200, logs_dir_name: "own-logs".into(), ..Default::default() },
        );
        log.run_start("test", &json!({}));
        for turn in 0..20 {
            log.event("tick", &"x".repeat(50), turn);
        }
        let size = |name: &str| std::fs::metadata(dir.join("own-logs").join(name)).map(|m| m.len()).unwrap_or(0);
        assert!(size("run-r1.1.jsonl") > 0, "이전 분량은 백업에 남는다");
        assert!(size("run-r1.jsonl") > 0 && size("run-r1.jsonl") <= 200 + 200, "현재 파일은 한도 근처를 넘지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Q-11 — JSON 이스케이프 따옴표가 든 비밀 값도 끝까지 가린다.
    #[test]
    fn q11_masks_values_containing_escaped_quotes() {
        let out = redact_secrets(r#"{"apiKey": "ab\"cd-SECRETTAIL-1234567890", "note": "ok"}"#);
        assert!(!out.contains("SECRETTAIL"), "{out}");
        assert!(out.contains("note"), "{out}");
    }

    #[test]
    fn redacts_named_api_key() {
        let out = redact_secrets(r#"{"apiKey": "sk-abc123456789"}"#);
        assert!(!out.contains("sk-abc123456789"));
        assert!(out.contains("redacted"));
    }

    #[test]
    fn redacts_bearer() {
        let out = redact_secrets("Authorization: Bearer abcdef123456789");
        assert!(!out.contains("abcdef123456789"));
        assert!(out.to_lowercase().contains("bearer"));
    }

    #[test]
    fn preserves_numeric_token_counter() {
        // weak(token) — 숫자 카운터 보존.
        let out = redact_secrets("tokenBudget: 8000");
        assert!(out.contains("8000"));
    }

    #[test]
    fn redacts_provider_token_formats() {
        // GitHub.
        let out = redact_secrets("token=ghp_abc123def456ghi789");
        assert!(!out.contains("ghp_abc123def456ghi789"));
        // Slack.
        let out2 = redact_secrets("xoxb-1234-5678-9012-abcdef");
        assert!(!out2.contains("xoxb-1234-5678-9012-abcdef"));
        // Google.
        let out3 = redact_secrets("key=AIzaSyA1234567890abcdefghijklmnop");
        assert!(!out3.contains("AIzaSyA1234567890abcdefghijklmnop"));
        // PEM.
        let out4 = redact_secrets("-----BEGIN RSA PRIVATE KEY-----");
        assert!(!out4.contains("BEGIN RSA PRIVATE KEY"));
    }

    #[test]
    fn redact_value_masks_object_keys() {
        let v = json!({ "apiKey": "secret123", "count": 5, "nested": { "password": "pw" } });
        let out = redact_value(&v);
        assert_eq!(out["apiKey"], "****[redacted]");
        assert_eq!(out["count"], 5);
        assert_eq!(out["nested"]["password"], "****[redacted]");
    }

    #[test]
    fn redact_value_preserves_non_secret_strings() {
        // LedgerRedaction — 비밀이 아닌 문자열은 그대로(형태 기반 2차만 적용).
        let v = json!({ "path": "a/b.txt", "note": "hello world" });
        let out = redact_value(&v);
        assert_eq!(out["path"], "a/b.txt");
        assert_eq!(out["note"], "hello world");
    }

    #[test]
    fn redact_value_masks_bearer_in_string() {
        // 문자열 필드 안의 Bearer 토큰 — 형태 기반 마스킹.
        let v = json!({ "header": "Authorization: Bearer abcdef123456789" });
        let out = redact_value(&v);
        assert!(!out["header"].as_str().unwrap().contains("abcdef123456789"));
    }

    #[test]
    fn run_log_writes_to_log_dir() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-execlog-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut log = RunExecutionLog::open(&dir, "test-run");
        assert!(log.path().starts_with(dir.join(LOGS_DIR_NAME)));
        log.run_start("file", &json!({ "model": "m" }));
        log.tool("bash", &json!({ "command": "echo hi" }), true, "ok", 1);
        log.run_end("completed", 1);
        let raw = std::fs::read_to_string(log.path()).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("run-start"));
        assert!(lines[1].contains("\"tool\""));
        assert!(lines[2].contains("run-end"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_log_redacts_tool_input() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-execlog2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut log = RunExecutionLog::open(&dir, "r2");
        log.run_start("env", &json!({}));
        log.tool("bash", &json!({ "apiKey": "leak123456" }), true, "ok", 1);
        let raw = std::fs::read_to_string(log.path()).unwrap();
        assert!(!raw.contains("leak123456"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execution_log_config_default() {
        let cfg = ExecutionLogConfig::default();
        assert_eq!(cfg.max_files, 100);
        assert_eq!(cfg.logs_dir_name, LOGS_DIR_NAME);
    }

    #[test]
    fn retain_removes_old_files() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-execlog3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let config = ExecutionLogConfig {
            max_files: 2,
            ..Default::default()
        };
        // Create 4 log files in the LOG subdirectory.
        let log_dir = dir.join(LOGS_DIR_NAME);
        let _ = std::fs::create_dir_all(&log_dir);
        for i in 0..4 {
            let path = log_dir.join(format!("run-test{}.jsonl", i));
            std::fs::write(&path, "test").unwrap();
        }
        let log = RunExecutionLog::open_with_config(&dir, "test", config);
        let removed = log.retain().unwrap();
        assert_eq!(removed, 2);
        assert_eq!(log.file_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/11 N-6: 보존 정리는 실행 로그만 지운다 — 이력 파일과 이 실행의 로그는 남는다.
    #[test]
    fn run_start_prunes_old_run_logs_but_keeps_history_and_own_log() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-execlog-prune-{}", uuid::Uuid::new_v4()));
        let log_dir = dir.join(LOGS_DIR_NAME);
        std::fs::create_dir_all(&log_dir).unwrap();
        std::fs::write(log_dir.join(crate::run_history::HISTORY_FILE), "{}
").unwrap();
        std::fs::write(log_dir.join("last-run.json"), "{}").unwrap();
        for i in 0..6 {
            std::fs::write(log_dir.join(format!("run-old{i}.jsonl")), "x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let config = ExecutionLogConfig { max_files: 3, ..Default::default() };
        let mut log = RunExecutionLog::open_with_config(&dir, "mine", config);
        log.run_start("test", &json!({}));
        assert!(log.path().exists(), "자기 로그는 남는다");
        assert!(log_dir.join(crate::run_history::HISTORY_FILE).exists(), "이력 파일은 남는다");
        assert!(log_dir.join("last-run.json").exists());
        let runs = std::fs::read_dir(&log_dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("run-") && n != crate::run_history::HISTORY_FILE
            })
            .count();
        assert_eq!(runs, 3, "한도(3)까지만 남는다");
        assert!(!log_dir.join("run-old0.jsonl").exists(), "가장 오래된 것부터 지운다");
        assert!(log_dir.join("run-old5.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_count_counts_jsonl() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-execlog4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let log_dir = dir.join(LOGS_DIR_NAME);
        let _ = std::fs::create_dir_all(&log_dir);
        std::fs::write(log_dir.join("run-1.jsonl"), "test").unwrap();
        std::fs::write(log_dir.join("run-2.jsonl"), "test").unwrap();
        std::fs::write(log_dir.join("other.txt"), "test").unwrap();
        let log = RunExecutionLog::open(&dir, "test");
        assert_eq!(log.file_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_logs_dir_routes_exec_history_and_trace_with_data_dir() {
        let _ag = crate::agent::tests::AGENT_RUN_MUTEX.lock().await;
        let base = std::env::temp_dir().join(format!("connect-shared-logs-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("ws-alpha");
        let data_dir = base.join("Connect Code");
        std::fs::create_dir_all(&ws).unwrap();
        // 환경변수 대신 이 스레드만의 재정의 — 동시에 도는 시험의 데이터 루트를 건드리지 않는다.
        let _root = crate::session::TestRootGuard::set(&data_dir);

        let mut log = RunExecutionLog::open(&ws, "r-shared");
        log.run_start("file", &json!({}));
        let mut hist = crate::run_history::RunHistory::new(&ws);
        hist.start("r-shared", "hi");
        hist.finish("r-shared", "completed", "ok", 1);
        let mut tr = crate::trace::ExecutionTrace::open(&ws, "r-shared");
        tr.step("chat", "ok", 1);

        let shared_logs = data_dir.join("logs");
        assert!(shared_logs.join("run-r-shared.jsonl").is_file());
        assert!(shared_logs.join("run-history.jsonl").is_file());
        assert!(shared_logs.join("last-run.json").is_file());
        assert!(shared_logs.join("run-r-shared.trace.jsonl").is_file());
        assert!(!ws.join("LOG").exists(), "workspace LOG must stay unused when shared data dir active");
        let hist_raw = std::fs::read_to_string(shared_logs.join("run-history.jsonl")).unwrap();
        assert!(hist_raw.contains("ws-alpha"));

        drop(_root);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sec_h01_redact_secrets_masks_bearer_json_named_and_multiline_pem() {
        let bearer = redact_secrets("Authorization: Bearer secret_token_123456 and Bearer another_secret_987654");
        assert!(!bearer.contains("secret_token_123456"), "Bearer plaintext leaked: {bearer}");
        assert!(!bearer.contains("another_secret_987654"), "Second Bearer leaked: {bearer}");

        let json_key = redact_secrets(r#"{"api_key":"sk_live_verysecret999","password":"my_super_secret_pw"}"#);
        assert!(!json_key.contains("sk_live_verysecret999"), "JSON api_key leaked: {json_key}");
        assert!(!json_key.contains("my_super_secret_pw"), "JSON password leaked: {json_key}");

        let pem = redact_secrets("before\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcw\n-----END PRIVATE KEY-----\nafter");
        assert!(!pem.contains("MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcw"), "PEM body leaked: {pem}");
        assert!(pem.contains("before") && pem.contains("after"), "surrounding text lost: {pem}");
    }
}

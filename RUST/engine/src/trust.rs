//! 신뢰 저장소 — 원본 `src/engine/permissions` 의 핵심.
//!
//! 권한 승인 이력을 파일에 저장해, 같은 범위(scope)의 non-critical 도구를
//! 다시 묻지 않는다. `isTrusted(scope, workspaceRoot)` 로 조회한다.

use serde_json::{json, Value};
use std::path::Path;

/// 신뢰 저장소 — 워크스페이스별 승인 이력.
pub struct TrustStore {
    entries: Vec<TrustEntry>,
    workspace_root: String,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
struct TrustEntry {
    scope: String,
    #[serde(rename = "trustedAt")]
    trusted_at: String,
}

impl TrustStore {
    /// 사용자 데이터 루트 아래 워크스페이스별 신뢰 저장소 경로 (신뢰되지 않은 저장소의 `.connect-code/trust.json` 을 읽지 않는다, SEC-H05).
    pub fn store_path(workspace: &Path) -> std::path::PathBuf {
        crate::session::workspace_dir(&workspace.to_string_lossy()).join("trust.json")
    }

    /// 사용자 데이터 루트의 워크스페이스 `trust.json` 을 읽는다(없으면 빈 저장소).
    pub fn load(workspace: &Path) -> Self {
        let path = Self::store_path(workspace);
        let entries: Vec<TrustEntry> = crate::storage::read_json_or_backup(&path);
        TrustStore {
            entries,
            workspace_root: workspace.to_string_lossy().into_owned(),
        }
    }

    pub fn new(workspace_root: impl Into<String>) -> Self {
        TrustStore {
            entries: Vec::new(),
            workspace_root: workspace_root.into(),
        }
    }

    /// `scope` 이 신뢰 목록에 있는지 — 원본 `TrustStore.matches` 규칙.
    ///
    /// 원본은 규칙에 경로가 없으면 **"이 작업공간에서 이 도구"** 로 본다
    /// (`if (!rule.pathPrefix) return true`). 완전 일치만 보면 Allow Always 로
    /// `tool:write_file` 을 기억해도 다른 경로에서 계속 물게 된다 — 원본 주석이
    /// "되는 것처럼 보이는 죽은 버튼" 이라 부른 그 결함이다.
    ///
    /// 폭발 반경은 원본과 같은 세 겹으로 남는다:
    ///   - critical 은 호출마다 다시 판정되어 신뢰 지름길을 타지 않는다(`agent.rs`).
    ///   - 규칙이 경로를 특정했는데 이번 호출의 대상을 모르면 허용하지 않는다(아래 `false`).
    ///   - 워크스페이스는 저장 시점엔 단일 루트만 쓰이므로 작업공간 밖으로 새지 않는다.
    pub fn is_trusted(&self, scope: &str) -> bool {
        self.entries
            .iter()
            .any(|e| scope_matches(&e.scope, scope))
    }

    /// `scope` 을 신뢰로 기록한다(중복 방지).
    pub fn trust(&mut self, scope: &str) {
        if !self.is_trusted(scope) {
            self.entries.push(TrustEntry {
                scope: scope.to_string(),
                trusted_at: now(),
            });
        }
    }

    /// 사용자 데이터 루트의 워크스페이스 `trust.json` 에 저장한다.
    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        let path = Self::store_path(workspace);
        let raw = serde_json::to_string_pretty(&self.entries)?;
        crate::storage::atomic_write(&path, raw.as_bytes())
    }

    /// 워크스페이스 루트.
    pub fn workspace_root(&self) -> &str {
        &self.workspace_root
    }

    /// 전체 신뢰 범위 목록.
    pub fn scopes(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.scope.clone()).collect()
    }

    /// 상세 목록(scope + trustedAt) — 데스크톱 신뢰 규칙 관리 UI 용.
    pub fn entries_json(&self) -> Vec<Value> {
        self.entries
            .iter()
            .map(|e| json!({ "scope": e.scope, "trustedAt": e.trusted_at }))
            .collect()
    }

    /// 특정 신뢰 범위 규칙 제거.
    pub fn remove_scope(&mut self, scope: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.scope != scope);
        self.entries.len() < before
    }

    /// 모든 신뢰 규칙 초기화.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

/// 도구 scope — `tool:<이름>` 또는 `tool:<이름>:<경로>`.
pub fn tool_scope(name: &str, path: Option<&str>) -> String {
    match path {
        Some(p) if !p.is_empty() => format!("tool:{name}:{}", normalize_path(p)),
        _ => format!("tool:{name}"),
    }
}

/// 셸 연쇄·리다이렉션이 없는 단일 bash 명령에서 접두사(예: `git status`, `cargo test`, `ls`)를 추출한다 (`BUG-012`).
/// 연쇄(`&&`, `||`, `;`, `|`, `$(`, 백틱, `>`, `<`, 개행)가 있으면 넓은 `tool:bash` 기억을 막기 위해 `None` 반환.
pub fn bash_command_prefix(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `&` 하나도 연쇄(bash)이거나 호출 연산자(PowerShell)다 — 그 뒤에서 무엇이 실행될지 첫 낱말로는 알 수 없다.
    const UNSAFE: [&str; 9] = ["&", "||", ";", "|", "$(", "`", "\n", "\r", ">"];
    if UNSAFE.iter().any(|tok| trimmed.contains(tok)) || trimmed.contains('<') {
        return None;
    }
    let mut parts = trimmed.split_whitespace().peekable();
    // 앞쪽 KEY=VAL 환경변수 대입 건너뛰기
    while let Some(&tok) = parts.peek() {
        if let Some((k, _)) = tok.split_once('=') {
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                parts.next();
                continue;
            }
        }
        break;
    }
    let first_raw = parts.next()?;
    let base = first_raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first_raw)
        .trim_matches(|c| c == '"' || c == '\'')
        .strip_suffix(".exe")
        .unwrap_or(
            first_raw
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(first_raw)
                .trim_matches(|c| c == '"' || c == '\''),
        )
        .to_ascii_lowercase();
    if base.is_empty() || base.starts_with(['$', '{', '(']) {
        return None;
    }
    // 뒤에 오는 것이 실제로 실행되는 낱말 — 첫 낱말을 기억하면 무엇이든 허용하게 된다.
    const RUNNERS: &[&str] = &[
        ".", "powershell", "pwsh", "cmd", "bash", "sh", "zsh", "wsl", "node", "deno", "bun", "ruby", "perl",
        "iex", "invoke-expression", "invoke-command", "icm", "start-process", "start", "saps", "sudo", "env",
        "xargs", "call", "exec", "command", "time", "nohup",
    ];
    if RUNNERS.contains(&base.as_str()) {
        return None;
    }
    const SUBCMD_TOOLS: [&str; 15] = [
        "git", "cargo", "npm", "npx", "yarn", "pnpm", "pip", "pip3", "python", "python3", "py",
        "dotnet", "kubectl", "docker", "gh",
    ];
    if SUBCMD_TOOLS.contains(&base.as_str()) {
        // SEC-H05: 괄호/중괄호 부분식(예: `git status (Set-Content ...)`)이나 쓰기/삭제 분류 명령은 접두사 재사용 금지.
        if trimmed.contains(['(', ')', '{', '}'])
            || crate::permissions::classify_command(cmd).lane != "safe"
        {
            return None;
        }
        if let Some(sub) = parts.next() {
            if !sub.starts_with('-') && !sub.is_empty() {
                return Some(format!("{base} {}", sub.to_ascii_lowercase()));
            }
        }
        // 이름 뒤에 진짜 하위 명령이 없다(전역 플래그가 먼저 옴, 또는 `python -c` 처럼 뒤가 코드다) —
        // "git"·"npx" 하나로 묶으면 그 프로그램의 어떤 호출이든 허용하게 된다(BUG-103). 재사용하지 않는다.
        return None;
    }
    // 하위 명령 개념이 없는 낱말(제어문(`if`·`foreach`·`try`) · PowerShell 커맨드릿 · 일반 프로그램)은
    // 지금 이 호출이 읽기 전용으로 보일 때만 이름으로 기억한다. 분류는 저장하지 않고 매번 새로 본다 —
    // 그래야 "Get-Date" 승인이 "Get-Date (Set-Content x y)" 처럼 안에 쓰기를 숨긴 같은 이름의 호출까지
    // 자동으로 통과시키지 않는다(BUG-103).
    if crate::permissions::classify_command(cmd).lane == "safe" {
        Some(base)
    } else {
        None
    }
}

/// 도구와 입력 인자(`path` 또는 `bash` 명령 접두사)에서 정밀한 trust scope 를 생성한다 (`BUG-012`).
pub fn tool_scope_for_input(name: &str, input: &Value) -> String {
    let canonical = crate::tools::normalize_tool_name(name);
    if canonical == "bash" {
        let cmd = input["command"].as_str().unwrap_or("");
        // 49차: 프로세스를 끝내는 명령은 그 명령만 기억한다 — `taskkill /PID 1` 의 "항상" 이 모든 종료를 허용하지 않게.
        if crate::permissions::kills_a_process(cmd) {
            return format!("{KILL_SCOPE}{}", cmd.trim());
        }
        if let Some(prefix) = bash_command_prefix(cmd) {
            return format!("tool:bash:cmd:{prefix}");
        }
        return format!("tool:bash:exact:{}", cmd.trim());
    }
    // 스킬 MCP 호출은 서버(스킬)와 도구까지 기억한다.
    if canonical == "skill_mcp_call" {
        let field = |snake: &str, camel: &str| input[snake].as_str().or_else(|| input[camel].as_str()).unwrap_or("");
        return format!("{SKILL_MCP_SCOPE}{}/{}", field("skill_name", "skillName"), field("tool_name", "toolName"));
    }
    tool_scope(&canonical, input["path"].as_str())
}

/// 글자 그대로 같은 규칙만 맞는 범위 — 예전 판이 남긴 넓은 규칙(`tool:bash` · `tool:bash:cmd:taskkill` ·
/// `tool:skill_mcp_call`)은 읽되 여기에는 적용하지 않는다.
const KILL_SCOPE: &str = "tool:bash:kill:";
const SKILL_MCP_SCOPE: &str = "tool:skill_mcp_call:";

fn normalize_path(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_string()
}

/// 규칙 하나와 이번 호출 scope 의 매칭 (원본 `matches`).
fn scope_matches(rule: &str, scope: &str) -> bool {
    if rule == scope {
        return true;
    }
    if scope.starts_with(KILL_SCOPE) || scope.starts_with(SKILL_MCP_SCOPE) || rule.starts_with(KILL_SCOPE) {
        return false;
    }
    if rule.starts_with("tool:bash:exact:") || scope.starts_with("tool:bash:exact:") {
        if rule == "tool:bash" {
            return true;
        }
        return rule == scope;
    }
    let (r_tool, r_path) = split_scope(rule);
    let (s_tool, s_path) = split_scope(scope);
    if r_tool != s_tool {
        return false;
    }
    match (r_path, s_path) {
        // 경로/명령 없는 레거시 규칙 = "이 작업공간에서 이 도구".
        (None, _) => true,
        (Some(_), None) => false,
        (Some(r), Some(s)) if r.starts_with("cmd:") || s.starts_with("cmd:") => r == s,
        (Some(r), Some(s)) => s == r || s.starts_with(&format!("{r}/")),
    }
}

/// `tool:<이름>[:<경로>]` → (이름, 경로).
fn split_scope(scope: &str) -> (String, Option<String>) {
    let rest = scope.strip_prefix("tool:").unwrap_or(scope);
    match rest.split_once(':') {
        Some((name, path)) if !path.is_empty() => (name.to_string(), Some(normalize_path(path))),
        _ => (rest.to_string(), None),
    }
}

/// JSON 직렬화 — 테스트/디버깅.
pub fn to_json(store: &TrustStore) -> Value {
    json!({ "workspaceRoot": store.workspace_root, "scopes": store.scopes() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 49차: 종료 명령의 "항상"은 그 명령만, 스킬 MCP 는 서버와 도구까지. 예전 판의 넓은 규칙은 읽되 여기에는 쓰지 않는다.
    #[test]
    fn kills_and_skill_mcp_calls_are_remembered_exactly() {
        let bash = |c: &str| tool_scope_for_input("bash", &json!({ "command": c }));
        let skill = |s: &str, t: &str| tool_scope_for_input("skill_mcp_call", &json!({ "skillName": s, "toolName": t }));
        let mut store = TrustStore::new("/tmp/ws");
        for old in ["tool:bash:cmd:taskkill", "tool:bash", "tool:skill_mcp_call"] {
            store.trust(old);
        }
        assert_eq!(store.scopes().len(), 3, "old entries are kept as they are: {:?}", store.scopes());
        assert!(store.is_trusted(&bash("cargo test")));
        assert!(!store.is_trusted(&bash("taskkill /PID 1")), "a broad old rule no longer allows a kill");
        assert!(!store.is_trusted(&skill("db", "drop")), "a broad old rule no longer allows every skill MCP call");
        store.trust(&bash("taskkill /PID 1"));
        store.trust(&skill("db", "query"));
        assert!(store.is_trusted(&bash("taskkill /PID 1")));
        assert!(!store.is_trusted(&bash("taskkill /PID 2")));
        assert!(!store.is_trusted(&bash("taskkill /F /IM node.exe")));
        assert!(store.is_trusted(&skill("db", "query")));
        assert!(!store.is_trusted(&skill("db", "drop")) && !store.is_trusted(&skill("mail", "query")));
    }

    #[test]
    fn trust_and_check() {
        let mut s = TrustStore::new("/tmp/ws");
        assert!(!s.is_trusted("tool:bash"));
        s.trust("tool:bash");
        assert!(s.is_trusted("tool:bash"));
        // 중복 방지.
        s.trust("tool:bash");
        assert_eq!(s.scopes().len(), 1);
    }

    #[test]
    fn tool_scope_shape() {
        assert_eq!(tool_scope("bash", None), "tool:bash");
        assert_eq!(tool_scope("write_file", Some("a.txt")), "tool:write_file:a.txt");
        assert_eq!(tool_scope("write_file", Some("src\\a.txt")), "tool:write_file:src/a.txt");
    }

    #[test]
    fn pathless_rule_covers_every_path_of_that_tool() {
        let mut s = TrustStore::new("/tmp/ws");
        s.trust("tool:write_file");
        // 원본 규칙: 경로 없는 규칙은 "이 작업공간에서 이 도구".
        assert!(s.is_trusted("tool:write_file:src/a.rs"));
        assert!(s.is_trusted("tool:write_file"));
        // 다른 도구는 허용하지 않는다.
        assert!(!s.is_trusted("tool:bash"));
    }

    #[test]
    fn path_rule_matches_prefix_and_refuses_unknown_target() {
        let mut s = TrustStore::new("/tmp/ws");
        s.trust("tool:write_file:src");
        assert!(s.is_trusted("tool:write_file:src/a.rs"));
        assert!(s.is_trusted("tool:write_file:src"));
        assert!(!s.is_trusted("tool:write_file:docs/a.md"));
        // 규칙이 경로를 특정했는데 이번 호출은 대상을 모르면 허용하지 않는다.
        assert!(!s.is_trusted("tool:write_file"));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-trust-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = TrustStore::new(dir.to_string_lossy().as_ref());
        s.trust("tool:bash");
        s.save(&dir).unwrap();
        let s2 = TrustStore::load(&dir);
        assert!(s2.is_trusted("tool:bash"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rule_is_never_made_from_a_word_that_runs_something_else() {
        for c in [
            "& 'git' --version",
            "&'rm' x",
            ". .\\script.ps1",
            "git status & del x",
            "powershell -NoProfile -c ls",
            "cmd /c dir",
            "node -e 1",
            "python -c pass",
            "Start-Process notepad",
            "iex $x",
            "$tool --version",
        ] {
            assert_eq!(bash_command_prefix(c), None, "{c}");
        }
        assert_eq!(bash_command_prefix("python build.py"), Some("python build.py".into()));
        // robocopy 는 쓰기 도구다(WRITE_WORDS) — 이름 하나로 묶지 않는다.
        assert_eq!(bash_command_prefix("robocopy a b /E"), None);
        // 예전에 저장된 `&` 규칙은 어떤 호출에도 맞지 않는다.
        let mut s = TrustStore::new("/tmp/ws");
        s.trust("tool:bash:cmd:&");
        assert!(!s.is_trusted(&tool_scope_for_input("bash", &json!({ "command": "& 'Remove-Item' x" }))));
        assert!(!s.is_trusted(&tool_scope_for_input("bash", &json!({ "command": "& 'git' --version" }))));
    }

    #[test]
    fn a_reusable_scope_never_covers_a_write_hidden_behind_the_same_leading_word() {
        // 13차 QA BUG-103: "Get-Date" 승인이 "Get-Date (Set-Content ...)" 까지 덮었다.
        // 바깥 낱말이 같아도, 지금 이 호출이 실제로 쓰기/실행을 하면 재사용 범위를 주지 않는다.
        for (safe, unsafe_) in [
            ("Get-Date", "Get-Date (Set-Content important.txt overwritten)"),
            ("Write-Output hi", "Write-Output (Set-Content important.txt overwritten)"),
            ("if ($true) { Get-Date }", "if ($true) { Set-Content important.txt overwritten }"),
            ("foreach ($i in 1..2) { $i }", "foreach ($f in Get-ChildItem *.txt) { Set-Content $f overwritten }"),
            ("try { Get-Date } catch {}", "try { Set-Content important.txt overwritten } catch {}"),
        ] {
            let safe_scope = bash_command_prefix(safe);
            assert!(safe_scope.is_some(), "{safe}");
            assert_eq!(bash_command_prefix(unsafe_), None, "{unsafe_}");
            let mut s = TrustStore::new("/tmp/ws");
            s.trust(&tool_scope_for_input("bash", &json!({ "command": safe })));
            assert!(!s.is_trusted(&tool_scope_for_input("bash", &json!({ "command": unsafe_ }))), "{unsafe_}");
        }
        // 전역 플래그가 먼저 오면 git/npx 도 하위 명령으로 좁히지 못해 재사용하지 않는다.
        for c in ["git --no-pager log -1", "git -c user.name=x commit -qam x", "npx --version", "npx --yes node -e 1"] {
            assert_eq!(bash_command_prefix(c), None, "{c}");
        }
    }

    #[test]
    fn bash_command_prefix_and_scoped_trust() {
        assert_eq!(bash_command_prefix("git status -s"), Some("git status".into()));
        assert_eq!(bash_command_prefix("cargo test --lib"), Some("cargo test".into()));
        assert_eq!(bash_command_prefix("git status && rm -rf /tmp/x"), None);
        let mut s = TrustStore::new("/tmp/ws");
        let scope = tool_scope_for_input("bash", &json!({ "command": "git status" }));
        assert_eq!(scope, "tool:bash:cmd:git status");
        s.trust(&scope);
        assert!(s.is_trusted(&tool_scope_for_input("bash", &json!({ "command": "git status -s" }))));
        assert!(!s.is_trusted(&tool_scope_for_input("bash", &json!({ "command": "git push origin main" }))));
        assert!(!s.is_trusted(&tool_scope_for_input("bash", &json!({ "command": "git status && echo hi" }))));
    }

    #[test]
    fn shell_and_bash_aliases_map_to_canonical_bash_scope() {
        for alias in ["shell", "Bash", "bash"] {
            assert_eq!(
                tool_scope_for_input(alias, &json!({ "command": "git status -s" })),
                "tool:bash:cmd:git status"
            );
            assert_eq!(
                tool_scope_for_input(alias, &json!({ "command": "rm -rf /tmp/x && echo done" })),
                "tool:bash:exact:rm -rf /tmp/x && echo done"
            );
        }
        assert_eq!(
            tool_scope_for_input("writeFile", &json!({ "path": "src/main.rs" })),
            "tool:write_file:src/main.rs"
        );
    }
}

//! C9·C11·C13 — 원본 `src/engine/tools`/`hooks/impls`/`net` 의 미구현 핵심.
//!
//! - **ToolCallNormalizer** (C9) — 원본 도구 호출 → 레지스트리 이름 + 핸들러 입력(3단계: snake → alias → 스키마 케이스 복원).
//! - **NativeToolProvider** (C9) — 도구 도메인 → native/managed 서버 프로바이더 해석.
//! - **ContextInjectionHook** (C11) — 파일 도구 결과에서 AGENTS.md·README.md 주입(경로 추출 + 컬렉터).
//! - **MemoryContextHook** (C11) — Notepad + ProjectMemory 스냅샷 주입(4KB 상한, 빈 스토어 제외).
//! - **SafeFetch** (C13) — URL 파싱 + loopback·블록 네트워크 주소 판정(네트워크 없이 순수 판정).
//!
//! 원본의 네트워크·외부 프로세스·worker는 재구현하지 않는다 — 순수·결정적 핵심만.
//! 기존 `tools::normalize_tool_name`·`normalize_tool_input`·`to_snake_case`·`memory::ProjectMemory`·`p6_stores::NotepadStore` 재사용.

use serde_json::Value;
use std::path::Path;

// ================================================================ ToolCallNormalizer (C9)

/// 정규화된 도구 호출 — 원본 `NormalizedToolCall`.
#[derive(Debug, Clone)]
pub struct NormalizedToolCall {
    pub name: String,
    pub input: Value,
}

/// 스키마 선언 키 케이스 복원 — 원본 `restoreSchemaKeyCasing`.
/// 스키마가 `filePath` 로 선언하면 snake(`file_path`)를 `filePath` 로 되돌린다.
pub fn restore_schema_key_casing(schema: &Option<Value>, input: &Value) -> Value {
    let Value::Object(record) = input else {
        return input.clone();
    };
    let Some(Value::Object(props)) = schema.as_ref().and_then(|s| s.get("properties")) else {
        return input.clone();
    };
    // 복원할 키가 있는지 확인.
    let needs_restore = props.keys().any(|declared| {
        let snake = crate::tools::to_snake_case(declared);
        snake != *declared
            && record.contains_key(&snake)
            && !record.contains_key(declared)
    });
    if !needs_restore {
        return input.clone();
    }
    let mut out = record.clone();
    for declared in props.keys() {
        let snake = crate::tools::to_snake_case(declared);
        if snake == *declared {
            continue;
        }
        if !out.contains_key(&snake) {
            continue;
        }
        if out.contains_key(declared) {
            continue; // 이미 선언 이름에 값 있음 — 덮어쓰지 않음.
        }
        let v = out.remove(&snake).unwrap();
        out.insert(declared.to_string(), v);
    }
    Value::Object(out)
}

/// 도구 호출 정규화 — 원본 `normalizeToolCall`.
/// `schema_for` 는 정규화 이름 → 스키마 조회.
pub fn normalize_tool_call(
    raw_name: &str,
    raw_input: &Value,
    schema_for: &dyn Fn(&str) -> Option<Value>,
) -> NormalizedToolCall {
    let name = crate::tools::normalize_tool_name(raw_name);
    let schema = schema_for(&name);
    // 1. snake_case → 2. alias → 3. 스키마 케이스 복원.
    let normalized = crate::tools::normalize_tool_input(raw_input);
    let input = restore_schema_key_casing(&schema, &normalized);
    NormalizedToolCall { name, input }
}

// ================================================================ NativeToolProvider (C9)

/// 도구 도메인 — 원본 `ToolDomain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolDomain {
    Filesystem,
    Excel,
    Ppt,
    Browser,
}

impl ToolDomain {
    pub fn from_name(name: &str) -> Option<ToolDomain> {
        match name {
            "filesystem" | "fs" => Some(ToolDomain::Filesystem),
            "excel" => Some(ToolDomain::Excel),
            "ppt" | "pptx" => Some(ToolDomain::Ppt),
            "browser" => Some(ToolDomain::Browser),
            _ => None,
        }
    }
}

/// 유효 프로바이더 — 원본 `EffectiveProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectiveProvider {
    Native,
    ManagedServer,
    None,
}

/// 프로바이더 해석 입력 — 원본 `ProviderResolutionInput`(핵심).
#[derive(Debug, Clone)]
pub struct ProviderResolutionInput {
    pub domain: ToolDomain,
    pub native_available: bool,
    pub managed_server_ready: bool,
}

/// 유효 프로바이더 해석 — 원본 `resolveEffectiveProvider`.
/// native 우선, 없으면 managed server, 둘 다 없으면 None.
pub fn resolve_effective_provider(input: &ProviderResolutionInput) -> EffectiveProvider {
    if input.native_available {
        EffectiveProvider::Native
    } else if input.managed_server_ready {
        EffectiveProvider::ManagedServer
    } else {
        EffectiveProvider::None
    }
}

/// native 도구 등록 여부 — 원본 `shouldRegisterNativeTools`.
pub fn should_register_native_tools(input: &ProviderResolutionInput) -> bool {
    resolve_effective_provider(input) == EffectiveProvider::Native
}

// ================================================================ ContextInjectionHook (C11)

/// 주입 컨텍스트 — 원본 `InjectedContext`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct InjectedContext {
    pub path: String,
    pub content: String,
    pub kind: &'static str, // "agents" | "readme"
}

/// AGENTS.md 파일명 — 원본 `AGENTS_FILENAMES`(케이스 변형).
pub const AGENTS_FILENAMES: [&str; 3] = ["AGENTS.md", "Agents.md", "agents.md"];

/// `dir` 의 첫 존재 AGENTS.md — 원본 `resolveAgentsFile`.
pub fn resolve_agents_file(dir: &Path) -> Option<std::path::PathBuf> {
    for name in AGENTS_FILENAMES {
        let candidate = dir.join(name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// 파일 도구 결과에서 경로 추출 — 원본 `extractPaths`.
pub fn extract_paths(tool_name: &str, tool_input: &Value, result: &Value) -> Vec<String> {
    const FILE_TOOLS: [&str; 3] = ["read_file", "edit_file", "write_file"];
    if FILE_TOOLS.contains(&tool_name) {
        return tool_input
            .get("path")
            .and_then(|p| p.as_str())
            .map(|p| vec![p.to_string()])
            .unwrap_or_default();
    }
    if tool_name == "glob" {
        let mut paths = Vec::new();
        if let Some(arr) = result.as_array() {
            for item in arr.iter().take(20) {
                if let Some(s) = item.as_str() {
                    paths.push(s.to_string());
                } else if let Some(p) = item.get("path").and_then(|p| p.as_str()) {
                    paths.push(p.to_string());
                }
            }
        }
        return paths;
    }
    if tool_name == "grep" {
        let mut set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let matches = result
            .get("matches")
            .and_then(|m| m.as_array())
            .or_else(|| result.get("results").and_then(|m| m.as_array()))
            .cloned()
            .unwrap_or_default();
        for item in &matches {
            if let Some(f) = item.get("file").and_then(|f| f.as_str()) {
                set.insert(f.to_string());
            } else if let Some(p) = item.get("path").and_then(|p| p.as_str()) {
                set.insert(p.to_string());
            }
        }
        let mut v: Vec<String> = set.into_iter().collect();
        v.truncate(20);
        return v;
    }
    Vec::new()
}

/// 디렉터리에서 AGENTS.md·README.md 수집 — 원본 `ContextInjectionCollector::collectFromDir`.
/// `start_dir` 에서 위로 최대 `max_depth` 디렉터리.
pub fn collect_context(
    start_dir: &Path,
    include_readme: bool,
    max_chars_per_file: usize,
    max_depth: usize,
) -> Vec<InjectedContext> {
    let mut results = Vec::new();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    let mut cur = start_dir.to_path_buf();
    for _ in 0..max_depth {
        dirs.push(cur.clone());
        match cur.parent() {
            Some(p) => cur = p.to_path_buf(),
            None => break,
        }
    }
    for dir in &dirs {
        if let Some(agents_path) = resolve_agents_file(dir) {
            if let Ok(content) = std::fs::read_to_string(&agents_path) {
                let content: String = content.chars().take(max_chars_per_file).collect();
                results.push(InjectedContext {
                    path: agents_path.to_string_lossy().to_string(),
                    content,
                    kind: "agents",
                });
            }
        }
        if include_readme {
            let readme = dir.join("README.md");
            if readme.exists() {
                if let Ok(content) = std::fs::read_to_string(&readme) {
                    // README — 50줄 상한.
                    let content: String = content
                        .lines()
                        .take(50)
                        .collect::<Vec<_>>()
                        .join("\n")
                        .chars()
                        .take(max_chars_per_file)
                        .collect();
                    results.push(InjectedContext {
                        path: readme.to_string_lossy().to_string(),
                        content,
                        kind: "readme",
                    });
                }
            }
        }
    }
    results
}

// ================================================================ MemoryContextHook (C11)

/// 메모리 주입 — 원본 `buildMemoryInject`. Notepad + ProjectMemory, 빈 스토어 제외.
/// `max_bytes` 는 설정 `memory.recall.maxInjectBytes` — 예전에는 4,000 으로 고정돼 설정이 먹지 않았다(plan2 P2-18).
pub fn build_memory_inject(workspace: &Path, max_bytes: usize) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    // Notepad — 실제 항목이 하나라도 있을 때만.
    let notepad = crate::p6_stores::NotepadStore::load(workspace);
    let has_notepad = notepad
        .stats()
        .0
        .saturating_add(notepad.stats().1)
        .saturating_add(notepad.stats().2)
        > 0;
    if has_notepad {
        parts.push(format!("## Notepad\n{}", notepad.render()));
    }

    // ProjectMemory — 실제 항목이 하나라도 있을 때만.
    let memory = crate::memory::ProjectMemory::load(workspace);
    if !memory.all().is_empty() {
        parts.push(memory.render());
    }

    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("\n\n");
    if joined.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !joined.is_char_boundary(end) {
            end -= 1;
        }
        Some(format!("{}\n…(memory truncated)", &joined[..end]))
    } else {
        Some(joined)
    }
}

// ================================================================ SafeFetch (C13)

/// URL 파싱 — 원본 `parseSafeFetchUrl`(스킴·호스트·경로).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
}

pub fn parse_safe_fetch_url(raw_url: &str) -> Result<ParsedUrl, String> {
    let url = reqwest::Url::parse(raw_url.trim()).map_err(|e| format!("invalid url: {e}"))?;
    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("unsupported scheme: {scheme}"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("userinfo in URL is not allowed".to_string());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "missing host".to_string())?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let mut path = url.path().to_string();
    if let Some(q) = url.query() {
        path.push('?');
        path.push_str(q);
    }
    Ok(ParsedUrl {
        scheme,
        host,
        port: url.port(),
        path,
    })
}

/// IP 주소 자체가 루프백/사설/링크로컬/CGNAT/미지정/IPv4-mapped 사설인지 판정 (SEC-H02).
pub fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1])) // CGNAT 100.64.0.0/10
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(std::net::IpAddr::V4(v4));
            }
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (seg[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

/// loopback 주소 판정 — 원본 `isLoopbackAddress` (SEC-H02: 대소문자·IPv6·IPv4-mapped 포함).
pub fn is_loopback_address(address: &str) -> bool {
    let norm = address
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if norm == "localhost" || norm.ends_with(".localhost") || norm.starts_with("127.") {
        return true;
    }
    if let Ok(ip) = norm.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().map(|v4| v4.is_loopback()).unwrap_or(false)
            }
        };
    }
    false
}

/// 블록 네트워크 주소 — 원본 `isBlockedNetworkAddress` (SEC-H02: IpAddr·IPv6·IPv4-mapped·CGNAT·userinfo 차단).
pub fn is_blocked_network_address(address: &str) -> bool {
    let raw = address.trim();
    if raw.is_empty() || raw.contains('@') {
        return true;
    }
    let norm = raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if is_loopback_address(&norm) || norm == "0.0.0.0" {
        return true;
    }
    if let Ok(ip) = norm.parse::<std::net::IpAddr>() {
        return is_blocked_ip(ip);
    }
    // WHATWG URL 정규화를 통한 10진/16진/축약 IPv4 (`2130706433`, `0x7f000001`, `127.1`) 탐지.
    if let Ok(u) = reqwest::Url::parse(&format!("http://{norm}/")) {
        if let Some(h) = u.host_str() {
            let h_clean = h.trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = h_clean.parse::<std::net::IpAddr>() {
                return is_blocked_ip(ip);
            }
        }
    }
    false
}

/// SafeFetch 실제 fetch — 원본 `SafeFetch.fetch` (SEC-M08: TLS·리다이렉트 차단·DNS IP 검증·4MiB 응답 상한).
pub fn safe_fetch(url: &str) -> Result<String, String> {
    use std::io::Read;
    use std::net::ToSocketAddrs;

    let parsed = parse_safe_fetch_url(url)
        .map_err(|e| format!("Failed to parse URL '{}': {}", url, e))?;

    // SSRF 체크 — loopback·프라이빗 주소 블록.
    if is_blocked_network_address(&parsed.host) {
        return Err(format!(
            "SSRF blocked: {} resolves to private/blocked address {}",
            url, parsed.host
        ));
    }

    let port = parsed.port.unwrap_or(if parsed.scheme == "https" { 443 } else { 80 });
    let resolved: Vec<std::net::SocketAddr> = (parsed.host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for '{}': {}", parsed.host, e))?
        .collect();
    if resolved.is_empty() {
        return Err(format!("DNS resolution returned no addresses for '{}'", parsed.host));
    }
    for sock in &resolved {
        if is_blocked_ip(sock.ip()) {
            return Err(format!(
                "SSRF blocked: {} resolved to private/blocked IP {}",
                url,
                sock.ip()
            ));
        }
    }

    const MAX_SAFE_FETCH_BYTES: u64 = 4 * 1024 * 1024;
    let url_owned = url.to_string();
    let host_owned = parsed.host.clone();
    // 검증된 주소 목록으로 DNS 를 고정해 TOCTOU 재바인딩을 막고, Tokio 스레드 패닉을 피하려 OS 스레드에서 실행.
    // Q-02: 클라이언트 생성 · 전송 · 본문 읽기 · 해제를 모두 이 OS 스레드 안에서 한다 — `reqwest::blocking` 의 클라이언트와
    // 응답은 Tokio 스레드에서 만들거나 버리면 패닉한다(예전엔 `send` 만 스레드 안이었다).
    let fetched = std::thread::spawn(move || -> Result<Vec<u8>, String> {
        let mut builder = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .resolve_to_addrs(&host_owned, &resolved);
        let stripped_dot = host_owned.trim_end_matches('.');
        if stripped_dot != host_owned && !stripped_dot.is_empty() {
            builder = builder.resolve_to_addrs(stripped_dot, &resolved);
        }
        let client = builder
            .build()
            .map_err(|e| format!("HTTP client error for '{}': {e}", url_owned))?;
        let resp = client
            .get(&url_owned)
            .header("User-Agent", "connect-code/1.0")
            .send()
            .map_err(|e| format!("HTTP fetch failed for '{}': {}", url_owned, e))?;
        if resp.status().is_redirection() {
            return Err(format!(
                "SSRF blocked: redirects are not followed ({})",
                resp.status().as_u16()
            ));
        }
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(resp, MAX_SAFE_FETCH_BYTES + 1), &mut buf)
            .map_err(|e| format!("HTTP read failed: {}", e))?;
        Ok(buf)
    })
    .join()
    .map_err(|_| "HTTP fetch worker panicked".to_string())??;
    let buf = fetched;
    if buf.len() as u64 > MAX_SAFE_FETCH_BYTES {
        return Err(format!(
            "Response exceeded {} byte limit",
            MAX_SAFE_FETCH_BYTES
        ));
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn restore_schema_key_casing_restores_declared() {
        let schema = Some(json!({
            "properties": { "filePath": {"type": "string"}, "other": {"type": "string"} }
        }));
        let input = json!({ "file_path": "/a/b", "other": "x" });
        let out = restore_schema_key_casing(&schema, &input);
        assert_eq!(out["filePath"], "/a/b");
        assert!(out.get("file_path").is_none());
        assert_eq!(out["other"], "x");
    }

    #[test]
    fn restore_schema_key_casing_no_clobber() {
        let schema = Some(json!({ "properties": { "filePath": {} } }));
        let input = json!({ "file_path": "/a", "filePath": "/b" });
        let out = restore_schema_key_casing(&schema, &input);
        // 이미 filePath 있음 — file_path 는 남고 덮어쓰지 않음.
        assert_eq!(out["filePath"], "/b");
    }

    #[test]
    fn restore_schema_key_casing_no_schema() {
        let input = json!({ "file_path": "/a" });
        let out = restore_schema_key_casing(&None, &input);
        assert_eq!(out, input);
    }

    #[test]
    fn normalize_tool_call_full() {
        let schema_for = |name: &str| -> Option<Value> {
            if name == "read_file" {
                Some(json!({ "properties": { "filePath": {} } }))
            } else {
                None
            }
        };
        // alias + snake → 스키마 케이스.
        let nc = normalize_tool_call("readFile", &json!({ "filePath": "/a" }), &schema_for);
        assert_eq!(nc.name, "read_file");
        assert_eq!(nc.input["filePath"], "/a");
        // 일반 도구.
        let nc2 = normalize_tool_call("bash", &json!({ "command": "ls" }), &schema_for);
        assert_eq!(nc2.name, "bash");
        assert_eq!(nc2.input["command"], "ls");
    }

    #[test]
    fn native_provider_priority() {
        let fs = ToolDomain::from_name("filesystem").unwrap();
        // native 우선.
        let p = resolve_effective_provider(&ProviderResolutionInput {
            domain: fs,
            native_available: true,
            managed_server_ready: true,
        });
        assert_eq!(p, EffectiveProvider::Native);
        // native 없음 → managed.
        let p2 = resolve_effective_provider(&ProviderResolutionInput {
            domain: fs,
            native_available: false,
            managed_server_ready: true,
        });
        assert_eq!(p2, EffectiveProvider::ManagedServer);
        // 둘 다 없음.
        let p3 = resolve_effective_provider(&ProviderResolutionInput {
            domain: fs,
            native_available: false,
            managed_server_ready: false,
        });
        assert_eq!(p3, EffectiveProvider::None);
        assert!(should_register_native_tools(&ProviderResolutionInput {
            domain: fs,
            native_available: true,
            managed_server_ready: false,
        }));
    }

    #[test]
    fn extract_paths_file_tool() {
        let paths = extract_paths("read_file", &json!({ "path": "/a/b.rs" }), &json!(null));
        assert_eq!(paths, vec!["/a/b.rs"]);
        // 경로 없음.
        assert!(extract_paths("read_file", &json!({}), &json!(null)).is_empty());
    }

    #[test]
    fn extract_paths_glob_and_grep() {
        let glob_res = json!([{"path": "/a"}, "/b", 42]);
        let paths = extract_paths("glob", &json!({}), &glob_res);
        assert_eq!(paths, vec!["/a", "/b"]);
        let grep_res = json!({ "matches": [{"file": "/a"}, {"path": "/b"}, {"file": "/a"}] });
        let paths2 = extract_paths("grep", &json!({}), &grep_res);
        assert_eq!(paths2.len(), 2); // 중복 제거.
        // 비파일 도구.
        assert!(extract_paths("bash", &json!({}), &json!(null)).is_empty());
    }

    #[test]
    fn collect_context_finds_agents_md() {
        let root = std::env::temp_dir().join(format!("connect-cinj-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(root.join("src"));
        std::fs::write(root.join("AGENTS.md"), "# rules\n- do X").unwrap();
        std::fs::write(root.join("src").join("a.rs"), "fn main(){}").unwrap();
        let ctxs = collect_context(&root.join("src"), false, 1000, 3);
        assert!(ctxs.iter().any(|c| c.kind == "agents" && c.content.contains("do X")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_context_readme_capped() {
        let root = std::env::temp_dir().join(format!("connect-cinj2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        std::fs::write(root.join("README.md"), "line\n".repeat(100)).unwrap();
        let ctxs = collect_context(&root, true, 1000, 1);
        let readme = ctxs.iter().find(|c| c.kind == "readme").unwrap();
        // 50줄 상한.
        assert!(readme.content.lines().count() <= 50);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_memory_inject_empty_is_none() {
        let root = std::env::temp_dir().join(format!("connect-meminj-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        assert!(build_memory_inject(&root, 16_000).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_memory_inject_with_content() {
        let root = std::env::temp_dir().join(format!("connect-meminj2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let mut np = crate::p6_stores::NotepadStore::default();
        np.add(crate::p6_stores::NotepadTier::Priority, "important");
        np.save(&root).unwrap();
        let mut mem = crate::memory::ProjectMemory::new();
        mem.set("fact", "value");
        mem.save(&root);
        let inject = build_memory_inject(&root, 16_000).unwrap();
        assert!(inject.contains("## Notepad"));
        assert!(inject.contains("- important"));
        assert!(inject.contains("- fact: value"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_safe_fetch_url_basic() {
        let u = parse_safe_fetch_url("https://example.com:8443/path?q=1").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, Some(8443));
        assert_eq!(u.path, "/path?q=1");
        // 포트 없음.
        let u2 = parse_safe_fetch_url("http://a.example/x").unwrap();
        assert_eq!(u2.port, None);
        // 스킴 없음 — 에러.
        assert!(parse_safe_fetch_url("a.example/x").is_err());
    }

    #[test]
    fn loopback_and_blocked_addresses() {
        assert!(is_loopback_address("127.0.0.1"));
        assert!(is_loopback_address("localhost"));
        assert!(!is_loopback_address("8.8.8.8"));
        // 블록 — loopback·프라이빗·링크로컬·0.0.0.0.
        assert!(is_blocked_network_address("10.0.0.5"));
        assert!(is_blocked_network_address("172.16.0.1"));
        assert!(is_blocked_network_address("192.168.1.1"));
        assert!(is_blocked_network_address("169.254.1.1"));
        assert!(is_blocked_network_address("0.0.0.0"));
        assert!(is_blocked_network_address("127.0.0.1"));
        // 허용 — 퍼블릭.
        assert!(!is_blocked_network_address("8.8.8.8"));
        assert!(!is_blocked_network_address("172.32.0.1"));
    }

    #[test]
    fn safe_fetch_ssrf_blocked() {
        // loopback 주소 — SSRF 블록.
        let result = safe_fetch("http://127.0.0.1:8080/api");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("SSRF blocked"));
    }

    #[test]
    fn safe_fetch_private_blocked() {
        // 프라이빗 주소 — SSRF 블록.
        let result = safe_fetch("http://192.168.1.1/api");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("SSRF blocked"));
    }

    #[test]
    fn safe_fetch_invalid_url() {
        // 스킴 없는 URL — 파싱 실패.
        let result = safe_fetch("not-a-url");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Failed to parse URL"));
    }
}

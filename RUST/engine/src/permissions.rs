//! 권한 정책 — 원본 `src/engine/permissions/` 의 핵심.
//!
//! - `SensitivePath` — 민감 경로 판정(`.git/`, `.env*`, 키 파일, `.pem`/`.key`/`.p12`/`.pfx`).
//! - `CriticalActionClassifier` — bash 커맨드 위험도 분류.
//! - `NonInteractiveEnvironment` — CI/CD · 비대화형 환경 감지.
//! - `PermissionPolicy` — 도구 호출마다 allow/deny/ask 판정.

use serde_json::Value;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- 민감 경로

/// 민감 경로 규칙 버전 — 원본 `SENSITIVE_PATH_RULES_VERSION`.
pub const SENSITIVE_PATH_RULES_VERSION: &str = "sensitive-path/1";

/// 민감 경로 옵션.
#[derive(Debug, Clone, Copy, Default)]
pub struct SensitivePathOptions {
    /// 대소문자 무시 — win32/macOS 파일시스템.
    pub case_insensitive: bool,
}

/// 비밀키 파일 이름 (뒤에 `.bak` 같은 것이 붙은 사본도 같다).
const PRIVATE_KEY_NAMES: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "id_ecdsa_sk", "id_ed25519_sk", "id_xmss"];

/// 비밀키 · 인증서 저장소 확장자.
const KEY_EXTENSIONS: &[&str] = &["pem", "key", "p12", "pfx", "ppk", "jks", "keystore"];

/// 견본 파일 표시 — 비밀값이 아니다.
const SAMPLE_SUFFIXES: &[&str] = &[".example", ".sample", ".template", ".dist", ".defaults"];

/// 내용이 비밀값인 파일인가 — 쓰기뿐 아니라 **읽기**도 확인받는다(49차 BUG-018). 견본 · 공개키(`*.pub`) ·
/// 공개 인증서(`ca.pem` · `public*.pem`)는 뺀다.
pub fn is_secret_relative_path(rel: &str, opts: SensitivePathOptions) -> bool {
    let p = if opts.case_insensitive { rel.to_lowercase() } else { rel.to_string() };
    let mut parts = p.trim_start_matches("./").rsplit('/');
    let base = parts.next().unwrap_or("");
    let parent = parts.next().unwrap_or("");
    if base.ends_with(".pub") || base == ".env.d.ts" || SAMPLE_SUFFIXES.iter().any(|s| base.ends_with(s)) {
        return false;
    }
    // `.env.example.local` 도 견본이다.
    if base.starts_with(".env.") && base.split('.').any(|part| matches!(part, "example" | "sample" | "template")) {
        return false;
    }
    if let Some(stem) = base.strip_suffix(".pem") {
        if matches!(stem, "ca" | "cacert" | "cacerts" | "ca-bundle") || (stem.starts_with("public") && !stem.contains("priv")) {
            return false;
        }
    }
    let json_named = |prefixes: &[&str]| base.ends_with(".json") && prefixes.iter().any(|p| base.starts_with(p));
    base == ".env"
        || base == ".envrc"
        || base.starts_with(".env.")
        // `prod.env` 처럼 뒤에 붙인 것.
        || base.strip_suffix(".env").is_some_and(|stem| !stem.is_empty() && !matches!(stem, "example" | "sample" | "template"))
        || matches!(
            base,
            "credentials.json" | "secrets.json" | "secrets.yaml" | "secrets.yml" | "secrets.toml" | ".netrc" | "_netrc" | ".npmrc"
                | ".pypirc" | ".git-credentials" | ".pgpass" | ".htpasswd"
        )
        || base.strip_suffix(".kdbx").is_some_and(|stem| !stem.is_empty())
        || json_named(&["service-account", "service_account", "serviceaccount", "client_secret"])
        || PRIVATE_KEY_NAMES.iter().any(|n| base.strip_prefix(n).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
        || (parent == ".aws" && base == "credentials")
        || (parent == ".kube" && base == "config")
        || (parent == ".docker" && base == "config.json")
        || (parent == ".cargo" && (base == "credentials" || base.starts_with("credentials.")))
        || (parent == ".ssh" && !matches!(base, "" | "." | ".." | "known_hosts" | "known_hosts.old" | "config" | "authorized_keys"))
        || has_key_extension(base)
}

fn has_key_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && KEY_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// `rel`(작업공간 기준 `/` 구분 상대 경로) 에 **쓰는 것**이 민감한지.
///
/// 매치 규칙:
/// - `.git/` (`.github/` 제외)
/// - 비밀값 파일([`is_secret_relative_path`])
/// - 개인키의 공개키 · `.pem` · `.key` · `.p12` · `.pfx` 확장자
pub fn is_sensitive_relative_path(rel: &str, opts: SensitivePathOptions) -> bool {
    let p = if opts.case_insensitive {
        rel.to_lowercase()
    } else {
        rel.to_string()
    };
    let p = p.trim_start_matches("./");

    // `.git/` — `.github/` 제외 (SEC-H07: 임의 깊이의 `.git` 세그먼트 및 `.connect-code`/`.claude`/`.mcp.json` 보호).
    if p == ".git"
        || p.starts_with(".git/")
        || p.split('/').any(|seg| seg == ".git" || seg == ".connect-code" || seg == ".claude")
        || p == ".mcp.json"
        || p.ends_with("/.mcp.json")
    {
        return true;
    }
    // 하위 디렉터리를 포함해 파일명 기준으로 본다 (SEC-H07).
    let base = p.rsplit('/').next().unwrap_or(&p);
    is_secret_relative_path(p, opts)
        || matches!(base, "id_rsa.pub" | "id_ed25519.pub")
        || [".pem", ".key", ".p12", ".pfx"].iter().any(|ext| p.ends_with(ext))
}

fn path_case() -> SensitivePathOptions {
    SensitivePathOptions { case_insensitive: cfg!(any(windows, target_os = "macos")) }
}

/// Windows 가 같은 파일로 여는 표기를 하나로 — `이름::$DATA` 의 스트림과 마디 끝의 점 · 공백(`server.key.` ·
/// `.env `)은 파일 이름에 들지 않는다. 다른 OS 에서는 그대로다.
fn file_spelling(target: &str) -> String {
    if !cfg!(windows) {
        return target.to_string();
    }
    without_stream_names(target)
        .split_inclusive(['\\', '/'])
        .map(|segment| {
            let name = segment.trim_end_matches(['\\', '/']);
            let trimmed = if matches!(name, "." | "..") { name } else { name.trim_end_matches([' ', '.']) };
            // 점 · 공백뿐인 마디는 그대로 둔다.
            format!("{}{}", if trimmed.is_empty() { name } else { trimmed }, &segment[name.len()..])
        })
        .collect()
}

/// `file:///C:/x` 주소가 가리키는 경로. 그 밖의 글은 그대로.
fn without_file_scheme(name: &str) -> &str {
    let Some(rest) = name.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).map(|_| &name[7..]) else {
        return name;
    };
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let local = rest.trim_start_matches('/');
    if local.as_bytes().get(1) == Some(&b':') { local } else { rest }
}

/// 다른 컴퓨터의 경로(`\\서버\…`)인가 — 판정하려고 열면 네트워크를 기다린다. `\\?\` · `\\.\` 는 이 컴퓨터다.
fn is_share(path: &str) -> bool {
    let p = path.replace('\\', "/");
    p.starts_with("//") && !p.starts_with("//?/") && !p.starts_with("//./")
}

/// `.e*` · `*.key` 처럼 적은 글자가 있는 무늬가 그 폴더의 비밀값 파일에 맞는가. `*` · `.*` 처럼 폴더를 통째로
/// 훑는 무늬는 이름을 부르는 것이 아니다.
fn wildcard_names_secret(path: &str, cwd: &Path, opts: SensitivePathOptions) -> bool {
    let (dir, pattern) = match path.rsplit_once('/') {
        Some((dir, pattern)) => (dir, pattern),
        None => ("", path),
    };
    if dir.contains(['*', '?']) || !pattern.contains(['*', '?']) || !pattern.chars().any(|c| !matches!(c, '*' | '?' | '.')) || is_share(path) {
        return false;
    }
    let body = regex::escape(pattern).replace(r"\*", ".*").replace(r"\?", ".");
    let flags = if opts.case_insensitive { "(?i)" } else { "" };
    let Ok(re) = regex::Regex::new(&format!("{flags}^{body}$")) else { return false };
    let folder = match dir {
        "" => cwd.to_path_buf(),
        dir => crate::tools::resolve(cwd, &format!("{dir}/")),
    };
    let parent = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Ok(entries) = std::fs::read_dir(&folder) else { return false };
    entries.flatten().take(5_000).any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        re.is_match(&name) && is_secret_relative_path(&format!("{parent}/{name}"), opts)
    })
}

/// 확장자만 `.key` 이고 내용은 분명히 키가 아닌 파일(Keynote 는 zip). `{` · `<` 로 시작해도 키일 수 있다(JWK · `<RSAKeyValue>`).
fn is_plainly_not_a_key(full: &Path) -> bool {
    use std::io::Read;
    let is_dot_key = full.extension().is_some_and(|e| e.eq_ignore_ascii_case("key"));
    if !is_dot_key || !full.is_file() {
        return false;
    }
    let mut head = [0u8; 4];
    std::fs::File::open(full).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == *b"PK\x03\x04"
}

/// `name` 이 가리키는 것이 비밀값 파일인가 — 다른 표기(`::$DATA` · 끝의 점 · 8.3 이름 · 링크)면 실제 파일 이름도
/// 본다. `exempt`(첨부 복사본, 사용자가 `@` 로 가리킨 파일) 아래면 아니다.
pub fn names_secret_file(name: &str, cwd: &Path, exempt: &[PathBuf]) -> bool {
    let name = file_spelling(without_file_scheme(name));
    let path = name.replace('\\', "/");
    let opts = path_case();
    let secret = |p: &str| {
        // `*.pem` · `.env*` 처럼 무늬로 부르는 것도 같다.
        if p.contains(['*', '?']) {
            ["", "x"].iter().any(|fill| is_secret_relative_path(&p.replace(['*', '?'], fill), opts))
        } else {
            is_secret_relative_path(p, opts)
        }
    };
    // `\\?\C:\…` 의 `?` 는 무늬가 아니다.
    let plain = path.strip_prefix("//?/").or_else(|| path.strip_prefix("//./")).unwrap_or(&path);
    let full = crate::tools::resolve(cwd, &name);
    // 8.3 이름(`ENV~1`)과 링크는 실제 이름으로 본다. 그 밖의 낱말마다 디스크를 보지는 않는다.
    let real_name_is_secret = || {
        !is_share(&path)
            && !plain.contains(['*', '?'])
            && (plain.contains('~') || std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink()))
            && full.exists()
            && secret(&crate::workspace_guard::canonical_or_real(&full).to_string_lossy().replace('\\', "/").replace("//?/", ""))
    };
    if !secret(plain) && !real_name_is_secret() && !wildcard_names_secret(plain, cwd, opts) {
        return false;
    }
    if !is_share(&path) && is_plainly_not_a_key(&full) {
        return false;
    }
    let full = std::path::absolute(&full).unwrap_or(full);
    !exempt.iter().any(|root| crate::workspace_guard::is_within_workspace(root, &full))
}

/// 읽기 도구가 이름을 대고 여는 비밀값 파일이 있는가. 폴더 검색은 그런 파일을 건너뛰므로 여기서 묻지 않는다.
pub fn tool_reads_secret(input: &Value, cwd: &Path, exempt: &[PathBuf]) -> bool {
    write_targets_of(input).iter().any(|target| !target.is_empty() && names_secret_file(target, cwd, exempt))
}

/// 사용자가 요청에서 `@경로`(`@\`경로\``)로 가리킨 파일 — 읽는 것은 사용자의 행동이라 묻지 않는다.
///
/// 사용자가 직접 쓴 글만 센다(첨부 · 붙여 넣은 글이 대신 가리킬 수 없게): 첨부 머리말, 인용(`>`), 인라인 코드,
/// 들여 쓴 코드는 빼고, 코드 울타리(```` ``` ```` · `~~~`)는 **첫 울타리 줄부터 마지막 울타리 줄까지** 통째로 뺀다 —
/// 안에 든 글의 울타리가 바깥 울타리를 먼저 닫아도 그 뒤가 사용자의 글로 보이지 않는다. 짝이 없으면 끝까지 뺀다.
pub fn user_named_files(prompt: &str, cwd: &Path) -> Vec<PathBuf> {
    let lines: Vec<&str> = prompt.lines().collect();
    let is_fence = |line: &&str| {
        let text = line.trim_start_matches(|c: char| c.is_whitespace() || c == '>');
        text.starts_with("```") || text.starts_with("~~~")
    };
    let first = lines.iter().position(is_fence);
    let last = lines.iter().rposition(is_fence);
    let fenced = |n: usize| first.is_some_and(|a| n >= a && (last == Some(a) || last.is_some_and(|b| n <= b)));
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let quoted = line.trim_start().starts_with('>');
        let indented = line.starts_with("    ") || line.starts_with('\t');
        // 첨부 머리말(`### 파일이름 (형식)`)의 파일 이름은 사용자가 쓴 글이 아니다.
        if fenced(n) || quoted || indented || line.starts_with("### ") {
            continue;
        }
        let line = line.split("[Attachment:").next().unwrap_or("");
        let code = inline_code_spans(line);
        for (at, _) in line.match_indices('@') {
            // 낱말 중간의 `@`(메일 주소 등)는 가리키는 표시가 아니다. 한글 뒤에 붙여 쓴 것은 표시다.
            if line[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                || code.iter().any(|span| span.contains(&at))
            {
                continue;
            }
            let rest = &line[at + 1..];
            let mut name = match rest.chars().next() {
                Some(q @ ('`' | '"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
                _ => rest.split_whitespace().next().unwrap_or(""),
            };
            while !name.is_empty() {
                let full = crate::tools::resolve(cwd, name);
                if !is_share(name) && full.is_file() {
                    out.push(std::path::absolute(&full).unwrap_or(full));
                    break;
                }
                match name.chars().next_back() {
                    Some(c) if !c.is_ascii() || ",.;:!?)]}>'\"`".contains(c) => name = &name[..name.len() - c.len_utf8()],
                    _ => break,
                }
            }
        }
    }
    out
}

/// 한 줄의 인라인 코드 자리(백틱 N개로 열고 N개로 닫는다). 닫히지 않은 백틱은 글자다.
fn inline_code_spans(line: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = line.as_bytes();
    let run = |at: usize| bytes[at..].iter().take_while(|b| **b == b'`').count();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let ticks = run(i);
        let mut j = i + ticks;
        while j < bytes.len() && !(bytes[j] == b'`' && run(j) == ticks) {
            j += if bytes[j] == b'`' { run(j) } else { 1 };
        }
        if j < bytes.len() {
            spans.push(i..j + ticks);
            i = j + ticks;
        } else {
            i += ticks;
        }
    }
    spans
}

/// 쓰기 대상 추출 — `path` · `from` · `to` · `paths` · `output` · `outputPath` · `dest` · patch 의 `+++ b/…`.
pub fn write_targets_of(input: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["path", "from", "to", "output", "outputPath", "dest", "destination", "target", "targetPath"] {
        if let Some(s) = input.get(k).and_then(|v| v.as_str()) {
            out.push(s.to_string());
        }
    }
    if let Some(arr) = input.get("paths").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str() {
                out.push(s.to_string());
            }
        }
    }
    // patch_file — 적용기(`tools::patch_sections`)와 같은 해석으로 파일 이름을 뽑는다.
    if let Some(patch) = input.get("patch").and_then(|v| v.as_str()) {
        for section in crate::tools::patch_sections(patch) {
            if !section.target.is_empty() && section.target != "/dev/null" {
                out.push(section.target);
            }
        }
    }
    out
}

/// 사용자 폴더(데이터 루트)에 있는 상태 파일 이름 — 신뢰 규칙 · 에이전트 설정 · 훅 · 애드온 · 시크릿 · 설정 · 환경변수 ·
/// 메모(모든 요청에 지시로 실린다).
/// plan/12 로 `.connect-code/` 밖으로 나온 뒤에는 위의 `.connect-code` 세그먼트 규칙에 걸리지 않으므로 따로 지킨다(N-5).
/// 이름만으로 넓게 막지 않도록 **데이터 루트 아래** 의 이 이름들로 좁힌다.
const USER_STATE_FILES: &[&str] =
    &["trust.json", "exec-trust.json", "agents_config.json", "hooks.json", "claude-addons.json", "secrets.json", "config.json", ".env", "notepad.json"];

fn is_user_state_file(real: &Path, opts: SensitivePathOptions) -> bool {
    let Some(name) = real.file_name().map(|n| n.to_string_lossy().into_owned()) else { return false };
    let name = if opts.case_insensitive { name.to_lowercase() } else { name };
    // `project.json` 은 흔한 이름이라 프로젝트 메모리의 폴더까지 본다.
    let is_project_memory = name == "project.json" && real.parent().and_then(Path::file_name).is_some_and(|dir| dir.eq_ignore_ascii_case("memory"));
    // 기억한 MCP 도구 목록은 모델이 보는 도구 설명이 된다.
    let is_tool_list = real.parent().and_then(Path::file_name).is_some_and(|dir| dir.eq_ignore_ascii_case("mcp-tools"));
    if !USER_STATE_FILES.contains(&name.as_str()) && !is_project_memory && !is_tool_list {
        return false;
    }
    let root = crate::workspace_guard::canonical_or_real(&crate::session::data_root());
    if opts.case_insensitive {
        real.to_string_lossy().to_lowercase().starts_with(&root.to_string_lossy().to_lowercase())
    } else {
        real.starts_with(&root)
    }
}

/// `input` 의 쓰기 대상 중 민감한 경로가 있는지 (SEC-H07: 정규화 + cwd 상대 변환 + Windows/macOS 대소문자 무시).
pub fn is_sensitive_write_target(input: &Value, cwd: &Path) -> bool {
    let opts = SensitivePathOptions {
        case_insensitive: cfg!(any(windows, target_os = "macos")),
    };
    let canon_cwd = crate::workspace_guard::canonical_or_real(cwd);
    for target in write_targets_of(input) {
        let target = file_spelling(&target);
        let resolved = crate::tools::resolve(cwd, &target);
        let real = crate::workspace_guard::canonical_or_real(&resolved);
        let rel_path = real
            .strip_prefix(&canon_cwd)
            .or_else(|_| resolved.strip_prefix(cwd))
            .unwrap_or(&real);
        let rel = rel_path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        if is_sensitive_relative_path(&rel, opts) {
            return true;
        }
        if is_user_state_file(&real, opts) {
            return true;
        }
        // 상대 경로는 적은 그대로도 확인한다. 절대 경로는 작업 폴더 자체가 `.claude` 아래일 수 있어
        // 위의 작업 폴더 기준 판정만 쓴다.
        let raw_rel = target.replace('\\', "/");
        if Path::new(&target).is_relative() && is_sensitive_relative_path(raw_rel.trim_start_matches('/'), opts) {
            return true;
        }
    }
    false
}

/// NTFS 의 `이름:스트림`(`id_rsa::$DATA`)은 `이름` 을 연다 — 판정은 스트림 표기를 뗀 경로로 한다. 드라이브 `C:` 는 남긴다.
fn without_stream_names(target: &str) -> String {
    target
        .split_inclusive(['\\', '/'])
        .enumerate()
        .map(|(i, segment)| {
            let name = segment.trim_end_matches(['\\', '/']);
            let b = name.as_bytes();
            let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (i == 0 || b.len() == 2);
            let (keep, rest) = name.split_at(if drive { 2 } else { 0 });
            format!("{keep}{}{}", rest.split(':').next().unwrap_or(rest), &segment[name.len()..])
        })
        .collect()
}

// ---------------------------------------------------------------- 확인이 필요한 동작 (AUTO 에서도 묻는다)

/// 따옴표 `q` 안에서 `ch` 가 이스케이프 문자인가 (Y-01).
/// POSIX 셸의 작은따옴표 안에서는 역슬래시도 그냥 글자다. `echo 'x\' ; rm -rf / ; echo ''` 에서 `\'` 를 이스케이프로
/// 보면 따옴표 짝이 뒤집혀 뒤의 위험 명령이 따옴표 속 리터럴로 가려져 안전으로 분류된다.
fn is_quote_escape(q: char, ch: char, windows: bool) -> bool {
    if windows {
        q == '"' && ch == '`'
    } else {
        q == '"' && ch == '\\'
    }
}

/// 따옴표(`'...'`, `"..."`) 내부 리터럴을 공백으로 치환하되 따옴표 기호는 남긴다 (`R-10`).
fn strip_quoted_literals(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let chars: Vec<char> = crate::shell_parse::plain(command).chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            // PowerShell(Windows)은 `"` 안에서 백틱, 그 밖의 셸은 `"` 안에서 역슬래시가 이스케이프다. Windows 에서
            // 역슬래시를 이스케이프로 보면 `"C:\x\"; del y` 의 뒷부분이 따옴표 안으로 가려진다.
            let escape = is_quote_escape(q, ch, cfg!(windows));
            if escape && i + 1 < chars.len() {
                out.push(' ');
                out.push(' ');
                i += 2;
                continue;
            }
            if crate::shell_parse::quote_kind(ch) == Some(q) {
                quote = None;
                out.push(q);
            } else {
                out.push(' ');
            }
        } else if let Some(kind) = crate::shell_parse::quote_kind(ch) {
            quote = Some(kind);
            out.push(kind);
        } else if !(ch == '`' && cfg!(windows)) {
            // 낱말 속 백틱(`Re`move-Item`)은 PowerShell 이 지운다 — 분석에서도 지운다.
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn has_inline_code_runner(stripped_lower: &str) -> bool {
    const RUNNERS: &[&str] = &[
        "python -c", "python3 -c", "py -c", "node -e", "ruby -e", "perl -e",
        "powershell -c", "powershell -command", "pwsh -c", "pwsh -command",
        "bash -c", "sh -c", "cmd /c",
    ];
    RUNNERS.iter().any(|r| stripped_lower.contains(r))
}

/// 중첩 셸을 따라 들어가는 최대 깊이. 더 깊으면 난독화로 보고 묻는다.
const MAX_NESTING: usize = 4;

/// 파이프/세미콜론/개행 단위로 나눈 각 git 세그먼트가 작업트리 삭제/덮어쓰기 동작인지 분석한다 (`R-05` · `R-10`).
fn is_destructive_git_segment(segment: &[crate::shell_parse::Token]) -> bool {
    // 명령 자리부터, 따옴표를 벗긴 낱말로 본다 — 예약어(`do` · `then`)와 cmd 의 `if` 조건은 `command_index` 가 건너뛴다.
    let at = crate::shell_parse::command_index(segment);
    let mut tokens: Vec<&str> = segment[at..].iter().map(|t| crate::shell_parse::unwrapped(&t.text)).collect();
    // 앞의 래퍼 (`sudo`, `cmd /c`, `call`, `exec`) 건너뜀
    while let Some(&first) = tokens.first() {
        let fl = first.trim_matches(|c| matches!(c, '(' | ')' | '"' | '\'')).to_ascii_lowercase();
        if matches!(fl.as_str(), "sudo" | "cmd" | "/c" | "call" | "exec" | "command") {
            tokens.remove(0);
        } else {
            break;
        }
    }
    let Some(&cmd0) = tokens.first() else {
        return false;
    };
    let c0 = cmd0.trim_matches(|c| matches!(c, '"' | '\'' | '(')).to_ascii_lowercase();
    let base0 = c0.rsplit(['/', '\\']).next().unwrap_or(&c0);
    if base0 != "git" && base0 != "git.exe" {
        return false;
    }
    // 글로벌 git 옵션(-C <dir>, -c <k=v>, --git-dir <p>, --work-tree <p> 등) 건너뛰기
    let mut idx = 1usize;
    while idx < tokens.len() {
        let t = tokens[idx];
        let tl = t.to_ascii_lowercase();
        if matches!(tl.as_str(), "-c" | "--git-dir" | "--work-tree" | "--namespace")
            || t == "-C"
        {
            idx += 2;
            continue;
        }
        if tl.starts_with("--git-dir=")
            || tl.starts_with("--work-tree=")
            || tl.starts_with("--namespace=")
            || tl == "--no-pager"
            || tl == "-p"
            || tl == "--bare"
        {
            idx += 1;
            continue;
        }
        if t.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    let Some(&sub) = tokens.get(idx) else {
        return false;
    };
    let sub_l = sub.to_ascii_lowercase();
    let args = &tokens[idx + 1..];
    match sub_l.as_str() {
        "rm" => true,
        // 색인의 내용으로 작업 파일을 덮어쓴다.
        "read-tree" => args.iter().any(|a| *a == "-u" || a.eq_ignore_ascii_case("--reset")),
        "checkout-index" => args.iter().any(|a| *a == "--force" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))),
        "clean" => {
            let dry = args.iter().any(|a| *a == "-n" || *a == "--dry-run");
            let force = args.iter().any(|a| *a == "-f" || *a == "--force" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f')));
            !dry || force
        }
        "reset" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "--hard" || al == "--merge"
        }),
        "switch" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "-f" || al == "--force" || al == "--discard-changes"
        }),
        "branch" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "-d" || al == "--delete" || al == "-f" || al == "--force"
                || (a.starts_with('-') && !a.starts_with("--") && (a.contains('D') || a.contains('d') || a.contains('f')))
        }),
        // 원격 기록을 덮어쓰거나(강제 push) 원격 브랜치 · 태그를 지운다 — 되돌리기 어렵다(BUG-104).
        "push" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "--force" || al == "--delete" || al == "--mirror" || al == "--prune"
                || al.starts_with("--force-with-lease")
                || short_flags(a, "o").is_some_and(|flags| flags.contains(['f', 'd']))
                || a.starts_with('+')
                || a.starts_with(':')
        }),
        "restore" => {
            let staged = args.iter().any(|a| *a == "--staged" || *a == "-S");
            let worktree = args.iter().any(|a| *a == "--worktree" || *a == "-W");
            !staged || worktree
        }
        "stash" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "drop" || al == "clear"
        }),
        // 49차 BUG-019: 태그 · 참조 · 이력을 지우거나 다시 쓴다.
        // 옵션만 본다 — `-m "- add foo"` 의 글은 옵션이 아니다.
        "tag" => {
            let mut words = args.iter();
            let mut changes = false;
            while let Some(&a) = words.next() {
                if matches!(a, "--delete" | "--force") {
                    changes = true;
                } else if matches!(a, "--message" | "--file" | "--local-user" | "--format" | "--sort" | "--cleanup") {
                    words.next();
                } else if a == "--" {
                    break;
                } else if let Some(flags) = short_flags(a, "mFu") {
                    changes |= flags.contains(['d', 'f']);
                    // `-am "글"` — 값을 받는 글자가 끝이면 다음 낱말이 값이다.
                    if flags.len() + 2 == a.len() && a.ends_with(['m', 'F', 'u']) {
                        words.next();
                    }
                }
            }
            changes
        }
        "update-ref" => args.iter().any(|a| matches!(*a, "-d" | "--delete" | "--stdin")),
        "reflog" => args.first().is_some_and(|a| matches!(*a, "expire" | "delete")),
        "gc" => args.iter().any(|a| matches!(*a, "--prune" | "--prune=now" | "--prune=all")),
        "prune" => !args.iter().any(|a| matches!(*a, "-n" | "--dry-run")),
        "filter-branch" | "filter-repo" => true,
        "worktree" => args.first() == Some(&"remove"),
        "checkout" => {
            let creates_branch = args.iter().any(|a| *a == "-b" || *a == "-B" || *a == "--orphan");
            let has_force_or_dashdash = args.iter().any(|a| {
                let al = a.to_ascii_lowercase();
                al == "--" || al == "-f" || al == "--force" || *a == "."
            });
            if has_force_or_dashdash {
                return true;
            }
            if creates_branch {
                return false;
            }
            let positionals: Vec<&str> = args
                .iter()
                .copied()
                .filter(|a| !a.starts_with('-'))
                .collect();
            if positionals.len() >= 2 {
                return true;
            }
            positionals.iter().any(|p| {
                let t = p.trim_matches(|c| matches!(c, '"' | '\''));
                t == "."
                    || t.starts_with("./")
                    || t.starts_with(".\\")
                    || t.starts_with("../")
                    || t.contains('\\')
                    || t.contains('.')
            })
        }
        _ => false,
    }
}

/// 짧은 옵션 묶음(`-af`)의 글자들 — `takes_value` 글자 뒤는 그 값이다. 짧은 옵션이 아니면 `None`.
fn short_flags<'a>(word: &'a str, takes_value: &str) -> Option<&'a str> {
    let flags = word.strip_prefix('-').filter(|f| !f.starts_with('-'))?;
    let end = flags.find(|c| takes_value.contains(c)).unwrap_or(flags.len());
    Some(&flags[..end])
}

/// 삭제 호출로 보는 부분 문자열 (셸 · 인터프리터 공통).
const DELETE_CALLS: &[&str] = &[
    "rmtree", "os.remove", "os.unlink", "unlinksync", "rmsync",
    "::delete(", ".delete(", "remove-item", "clear-content", "clear-recyclebin",
    // VisualBasic `FileSystem` · `FileSystemObject` (49차 BUG-019).
    "::deletefile(", "::deletedirectory(", ".deletefile(", ".deletedirectory(", ".deletefolder(",
];

/// 인터프리터 코드에서만 추가로 보는 삭제 호출.
const CODE_DELETE_CALLS: &[&str] = &[
    "os.rmdir", "os.removedirs", ".rmdir(", "rmdirsync", "fs.unlink", "fs.rm(",
    "unlink(", "unlink ", "file.delete", "fileutils.rm",
];

/// 명령 자리에 오면 삭제인 낱말.
const DELETE_WORDS: &[&str] = &["rm", "del", "erase", "rmdir", "rd", "ri", "unlink", "shred", "rimraf"];

/// 따옴표로 불러도(`& 'Remove-Item' x`) 삭제인 cmdlet. 따옴표 밖의 표기는 `DELETE_CALLS` 가 본다.
const DELETE_CMDLETS: &[&str] = &["remove-item", "clear-content", "clear-recyclebin"];

/// `robocopy` 에서 대상이나 원본의 파일을 지우는 스위치.
const ROBOCOPY_DELETES: &[&str] = &["/mir", "/purge", "/mov", "/move"];

/// 이 낱말이 삭제 cmdlet 인가 — 모듈을 붙인 이름(`Module\Remove-Item`)도 같다.
fn names_delete_cmdlet(token: &crate::shell_parse::Token) -> bool {
    let name = token.text.rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
    DELETE_CMDLETS.contains(&name.as_str())
}

/// `robocopy … /MIR` 처럼 복사 명령이 지우기까지 하는가. `Start-Process robocopy -ArgumentList` 도 본다.
fn mirrors_with_deletion(tokens: &[crate::shell_parse::Token], at: usize) -> bool {
    let Some(first) = tokens.get(at).and_then(crate::shell_parse::program_name) else {
        return false;
    };
    let rest = &tokens[at + 1..];
    let robocopy = match first.as_str() {
        "robocopy" => 0,
        "start-process" | "start" | "saps" => {
            match rest.iter().position(|t| crate::shell_parse::program_name(t).as_deref() == Some("robocopy")) {
                Some(found) => found,
                None => return false,
            }
        }
        _ => return false,
    };
    rest[robocopy..]
        .iter()
        .flat_map(|t| crate::shell_parse::unwrapped(&t.text).split_whitespace())
        .any(|arg| ROBOCOPY_DELETES.contains(&arg.to_ascii_lowercase().as_str()))
}

/// 프로그램 뒤의 플래그를 건너뛴 첫 낱말 자리. `takes_value` 플래그는 그 값까지, `skip` 낱말도 건너뛴다.
fn first_operand<'a>(
    rest: &'a [crate::shell_parse::Token],
    takes_value: &[&str],
    skip: &[&str],
) -> &'a [crate::shell_parse::Token] {
    let mut k = 0;
    while let Some(token) = rest.get(k) {
        let text = token.text.as_str();
        if takes_value.contains(&text) {
            k += 2;
        } else if text.starts_with('-') || skip.contains(&text) {
            k += 1;
        } else {
            break;
        }
    }
    rest.get(k..).unwrap_or(&[])
}

/// TOOL-04: 다른 명령을 거쳐 지우는가 — `find -delete` · `find -exec rm` · `xargs -0 rm` ·
/// `xargs -n 1 git branch -D` · `ForEach-Object Delete` · `npx rimraf`.
fn deletes_through(tokens: &[crate::shell_parse::Token], at: usize) -> bool {
    use crate::shell_parse::{command_index, program_name, Token};
    let deletes = |rest: &[Token]| {
        is_destructive_git_segment(rest)
            || rest.get(command_index(rest)).is_some_and(|c| {
                names_delete_cmdlet(c) || program_name(c).is_some_and(|n| DELETE_WORDS.contains(&n.as_str()))
            })
    };
    // `xargs` 는 앞붙임 낱말이라 `at` 이 그 뒤를 가리킨다 — 값이 붙는 플래그까지 건너뛰고 실행 프로그램을 본다.
    if let Some(i) = tokens.iter().take(at + 1).position(|t| program_name(t).as_deref() == Some("xargs")) {
        const VALUE_FLAGS: &[&str] = &[
            "-a", "-d", "-E", "-I", "-L", "-n", "-P", "-s", "--arg-file", "--delimiter", "--max-args",
            "--max-procs", "--max-lines", "--max-chars",
        ];
        if deletes(first_operand(&tokens[i + 1..], VALUE_FLAGS, &[])) {
            return true;
        }
    }
    let Some(command) = tokens.get(at).and_then(program_name) else {
        return false;
    };
    let rest = &tokens[at + 1..];
    let is = |t: &Token, name: &str| !t.quoted && t.text.eq_ignore_ascii_case(name);
    match command.as_str() {
        "find" => rest.iter().enumerate().any(|(k, t)| {
            // `-exec` 의 명령은 `\;` 나 `+` 까지다 — 끝 표시와 그 뒤의 낱말은 인자가 아니다.
            let inner = rest[k + 1..].split(|t| is(t, "\\") || is(t, "+")).next().unwrap_or(&[]);
            is(t, "-delete") || (["-exec", "-execdir", "-ok", "-okdir"].iter().any(|flag| is(t, flag)) && deletes(inner))
        }),
        "foreach-object" | "foreach" | "%" => {
            let member = match rest.first() {
                Some(flag) if flag.text.len() > 1 && "-membername".starts_with(&flag.text.to_ascii_lowercase()) => {
                    rest.get(1)
                }
                first => first,
            };
            member.is_some_and(|m| m.text.eq_ignore_ascii_case("delete"))
        }
        "npx" | "bunx" | "pnpx" | "npm" | "pnpm" | "yarn" | "bun" => {
            first_operand(rest, &["-p", "--package"], &["exec", "dlx", "x", "run"])
                .first()
                .and_then(program_name)
                .is_some_and(|n| n == "rimraf" || n.starts_with("rimraf@"))
        }
        _ => false,
    }
}

/// 삭제 명령인가 — `rm` · `del` · `erase` · `rmdir` · `rd` · `Remove-Item`(`ri`) · `unlink` ·
/// 위험한 `git` 작업트리 덮어쓰기/삭제 · 스크립트의 삭제 호출 (`R-05` · `R-10` · `N-02`).
/// 다른 셸·인터프리터에 문자열로 넘긴 스크립트까지 따라 들어간다.
pub fn is_delete_command(command: &str) -> bool {
    deletes_within(command, 0)
}

fn deletes_within(command: &str, depth: usize) -> bool {
    if deletes_here(command) {
        return true;
    }
    if depth >= MAX_NESTING {
        return false;
    }
    let nested = crate::shell_parse::nested(command);
    nested.scripts().any(|s| deletes_within(s, depth + 1))
        || crate::shell_parse::subexpressions(command).iter().any(|s| deletes_within(s, depth + 1))
        || nested.code.iter().any(|code| {
            let lower = code.to_lowercase();
            DELETE_CALLS.iter().chain(CODE_DELETE_CALLS).any(|c| lower.contains(c))
                || crate::shell_parse::shell_strings_in_code(code)
                    .iter()
                    .any(|s| deletes_within(s, depth + 1))
        })
}

/// 삭제가 아니라 **위험한 git 작업만**(`git push --force` · `git reset --hard` …) 때문에 삭제 명령으로 분류됐는가 —
/// 확인 카드의 사유를 "삭제 명령" 대신 정확히 쓰기 위한 것이다(48차 BUG-005).
pub fn is_destructive_git_only(command: &str) -> bool {
    let stripped = strip_quoted_literals(command).to_lowercase();
    if DELETE_CALLS.iter().any(|c| stripped.contains(c))
        || command_words(&stripped).any(|(word, at_start)| at_start && DELETE_WORDS.contains(&word))
    {
        return false;
    }
    let segments = crate::shell_parse::segments(command);
    segments.iter().any(|seg| is_destructive_git_segment(&seg.tokens))
        && !segments.iter().any(|seg| {
            let at = crate::shell_parse::command_index(&seg.tokens);
            seg.tokens.get(at).is_some_and(|c| {
                names_delete_cmdlet(c)
                    || crate::shell_parse::program_name(c).is_some_and(|n| DELETE_WORDS.contains(&n.as_str()))
            })
        })
}

/// `find` 의 묶음 `\( … \)` · 끝 표시 `\;`(`\` 만 남긴다) · 줄 잇기 · 파일 자리 `{}` — 인자인데 토크나이저가 거기서 명령을 자른다.
/// `{}` 는 낱말로 남긴다 — 없애면 `xargs -I{} docker rm {}` 의 `docker` 가 `-I` 의 값이 되어 `rm` 이 명령으로 보인다.
const FIND_PUNCTUATION: &[(&str, &str)] =
    &[("\\(", " "), ("\\)", " "), ("\\;", " \\ "), ("\\\r\n", " "), ("\\\n", " "), ("{}", "_")];

/// 이 단계의 글자만 본다 (따옴표 안 글은 제외).
fn deletes_here(command: &str) -> bool {
    // T2: 바꿔서 한 번 더 본다 — `find . -exec grep -q x {} \; -delete` 의 `-delete` 가 `find` 에 다시 붙는다.
    let joined = FIND_PUNCTUATION.iter().fold(command.to_string(), |text, (mark, plain)| text.replace(mark, plain));
    if joined != command && deletes_here(&joined) {
        return true;
    }
    let stripped = strip_quoted_literals(command).to_lowercase();
    if DELETE_CALLS.iter().any(|c| stripped.contains(c)) {
        return true;
    }
    if command_words(&stripped).any(|(word, at_start)| at_start && DELETE_WORDS.contains(&word)) {
        return true;
    }
    crate::shell_parse::segments(command).iter().any(|seg| {
        if is_destructive_git_segment(&seg.tokens) {
            return true;
        }
        // 괄호·중괄호 안의 명령 자리와 `& "del"`.
        let at = crate::shell_parse::command_index(&seg.tokens);
        let assigns = seg.tokens.get(at + 1).map(|t| t.text == "=").unwrap_or(false);
        if assigns {
            return false;
        }
        if deletes_through(&seg.tokens, at) {
            return true;
        }
        let Some(command) = seg.tokens.get(at) else {
            return false;
        };
        // `$name = 'Remove-Item'` 은 값이다 — 부르는 것(`& $name`)은 따로 검사한다.
        let value = command.quoted && at > 0 && seg.tokens[at - 1].text == "=";
        (!value && names_delete_cmdlet(command))
            ||crate::shell_parse::program_name(command).is_some_and(|name| DELETE_WORDS.contains(&name.as_str()))
            || mirrors_with_deletion(&seg.tokens, at)
    })
}

// ---------------------------------------------------------------- 되돌리기 어려운 시스템 명령 (49차 BUG-019)

/// 삭제와 같이 확인받는 시스템 명령의 갈래. 프로세스 종료([`SystemChange::Process`])만 "항상 허용"할 수 있다.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SystemChange {
    Registry,
    Task,
    Service,
    Account,
    Disk,
    Uninstall,
    /// 컴퓨터 끄기 · 다시 시작.
    Power,
    /// 되돌릴 수 없게 지우거나 게시한다.
    Destroy,
    /// 보호 기능을 끈다.
    Protection,
    Process,
}

impl SystemChange {
    fn label(self) -> &'static str {
        match self {
            Self::Registry => pick("레지스트리를 지우거나 덮어쓰는 명령", "command that deletes or imports registry data"),
            Self::Task => pick("예약 작업을 지우거나 바꾸는 명령", "command that deletes or changes a scheduled task"),
            Self::Service => pick("서비스를 멈추거나 지우거나 바꾸는 명령", "command that stops, deletes or changes a service"),
            Self::Account => pick("사용자 계정 · 그룹을 바꾸는 명령", "command that changes user accounts or groups"),
            Self::Disk => pick("디스크 · 부팅 · 복원 지점 · 시스템 로그를 바꾸는 명령", "command that changes disks, boot data, shadow copies or system logs"),
            Self::Uninstall => pick("프로그램을 제거하는 명령", "command that uninstalls software"),
            Self::Power => pick("컴퓨터를 끄거나 다시 시작하는 명령", "command that shuts down or restarts the computer"),
            Self::Destroy => pick("되돌릴 수 없게 지우거나 게시하는 명령", "command that destroys or publishes something for good"),
            Self::Protection => pick("보안 보호 기능을 끄는 명령", "command that turns a security protection off"),
            Self::Process => pick("프로세스를 강제로 끝내는 명령", "command that kills a process"),
        }
    }
}

/// `program`(소문자 이름)과 인자(소문자)가 시스템 명령이면 그 갈래.
/// `npm --prefix x publish` · `pnpm -r publish` · `yarn npm publish` 의 하위 명령 — 옵션과 그 값을 건너뛴다.
fn published_word<'a>(program: &str, args: &'a [String]) -> &'a str {
    const VALUE_FLAGS: &[&str] =
        &["--prefix", "--dir", "-c", "--workspace", "--filter", "--registry", "--cwd", "--manifest-path", "--config", "--color", "-z", "--userconfig"];
    let mut words = Vec::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        i += 1;
        // `npm -w <이름>` 은 값을 받고 `pnpm -w` 는 받지 않는다. `-F` 는 pnpm 의 `--filter`, npm 의 `-f` 는 `--force`.
        if VALUE_FLAGS.contains(&arg.as_str()) || (program == "npm" && arg == "-w") || (program == "pnpm" && arg == "-f") {
            i += 1;
        } else if !arg.starts_with(['-', '+']) {
            words.push(arg.as_str());
        }
    }
    let skip = match (program, words.first()) {
        ("yarn", Some(&"npm")) => 1,
        ("yarn", Some(&"workspace")) => 2 + usize::from(words.get(2) == Some(&"npm")),
        _ => 0,
    };
    words.get(skip).copied().unwrap_or("")
}

fn system_change_of(program: &str, args: &[String]) -> Option<SystemChange> {
    use SystemChange::*;
    let has = |words: &[&str]| args.iter().any(|a| words.contains(&a.as_str()));
    let first = args.first().map(String::as_str).unwrap_or("");
    // 도움말만 보는 것은 아무것도 바꾸지 않는다.
    if has(&["--help", "/?", "-?"]) {
        return None;
    }
    let found = match program {
        "reg" => matches!(first, "delete" | "import" | "restore" | "unload").then_some(Registry),
        // 레지스트리 값을 지우는 PowerShell 별칭 — 온이름(`Remove-ItemProperty`)은 삭제 명령으로 이미 묻는다.
        "rp" | "clp" | "clear-itemproperty" => Some(Registry),
        "regedit" => (has(&["/s", "-s"]) || args.iter().any(|a| a.ends_with(".reg"))).then_some(Registry),
        "schtasks" => has(&["/delete", "/change", "-delete", "-change"]).then_some(Task),
        "unregister-scheduledtask" | "set-scheduledtask" | "disable-scheduledtask" => Some(Task),
        "crontab" => has(&["-r"]).then_some(Task),
        "sc" => args.iter().find(|a| !a.starts_with('\\')).is_some_and(|a| matches!(a.as_str(), "delete" | "stop" | "config" | "failure")).then_some(Service),
        "stop-computer" | "restart-computer" | "poweroff" => Some(Power),
        // `shutdown /a` 는 예약을 취소한다.
        "shutdown" => (!has(&["/a", "-a", "/?"])).then_some(Power),
        "docker" | "podman" | "docker-compose" | "podman-compose" => {
            let pair = |a: &str, b: &str| args.windows(2).any(|w| w[0] == a && w[1] == b);
            let compose = program.ends_with("-compose") || has(&["compose"]);
            (pair("system", "prune") || pair("volume", "rm") || pair("volume", "prune") || (compose && has(&["down"]) && has(&["-v", "--volumes"])))
                .then_some(Destroy)
        }
        "terraform" | "tofu" => (has(&["destroy", "-destroy"]) && !has(&["plan", "-help"])).then_some(Destroy),
        "gh" => args.windows(2).any(|w| w[0] == "repo" && w[1] == "delete").then_some(Destroy),
        "npm" | "pnpm" | "yarn" | "cargo" => (matches!(published_word(program, args), "publish" | "unpublish")
            && !has(&["--dry-run", "--help", "-h"]))
        .then_some(Destroy),
        // 검사에서 빼는 경로 · 프로세스 · 확장자를 더하는 것도 보호를 끄는 것이다.
        "set-mppreference" | "add-mppreference" if args.iter().any(|a| a.starts_with("-exclusion")) => Some(Protection),
        "set-netfirewallprofile" => args
            .iter()
            .enumerate()
            .any(|(i, a)| {
                let (name, value) = a.split_once(':').map_or((a.as_str(), args.get(i + 1).map_or("", String::as_str)), |(n, v)| (n, v));
                name.starts_with("-en") && matches!(value, "false" | "$false" | "0")
            })
            .then_some(Protection),
        "set-mppreference" => args
            .iter()
            .enumerate()
            .any(|(i, a)| {
                let (name, value) = a.split_once(':').map_or((a.as_str(), args.get(i + 1).map_or("", String::as_str)), |(n, v)| (n, v));
                name.starts_with("-disable") && !matches!(value, "$false" | "0" | "false")
            })
            .then_some(Protection),
        "netsh" => (has(&["advfirewall"]) && has(&["off"])).then_some(Protection),
        "manage-bde" => has(&["-off", "/off"]).then_some(Protection),
        "set-disk" => args
            .iter()
            .position(|a| a.starts_with("-isoffline"))
            .is_some_and(|i| !matches!(args.get(i + 1).map(String::as_str), Some("$false" | "0")) && !args[i].ends_with("$false"))
            .then_some(Disk),
        "invoke-cimmethod" | "invoke-wmimethod" => {
            if has(&["terminate"]) {
                Some(Process)
            } else {
                has(&["delete"]).then_some(Service)
            }
        }
        "foreach-object" | "foreach" | "%" => {
            let member = match args.first() {
                Some(flag) if flag.len() > 1 && "-membername".starts_with(flag.as_str()) => args.get(1),
                first => first,
            };
            member.is_some_and(|m| m == "kill" || m == "terminate").then_some(Process)
        }
        "net" | "net1" => match first {
            "stop" => Some(Service),
            "user" | "users" => (args.len() >= 3 || has(&["/add", "/delete"]) || args.iter().any(|a| a.starts_with("/active:"))).then_some(Account),
            "localgroup" | "group" => has(&["/add", "/delete"]).then_some(Account),
            _ => None,
        },
        "stop-service" | "spsv" | "remove-service" | "set-service" => Some(Service),
        "systemctl" if has(&["poweroff", "reboot", "halt"]) => Some(Power),
        "systemctl" => has(&["stop", "disable", "mask", "kill"]).then_some(Service),
        "service" => has(&["stop"]).then_some(Service),
        "launchctl" => has(&["unload", "remove", "bootout"]).then_some(Service),
        "new-localuser" | "remove-localuser" | "set-localuser" | "disable-localuser" | "enable-localuser" | "rename-localuser"
        | "add-localgroupmember" | "remove-localgroupmember" | "new-localgroup" | "remove-localgroup" | "userdel" | "useradd"
        | "usermod" | "adduser" | "deluser" | "groupadd" | "groupdel" | "groupmod" | "passwd" | "chpasswd" => Some(Account),
        "vssadmin" => has(&["delete", "resize"]).then_some(Disk),
        "wbadmin" => has(&["delete"]).then_some(Disk),
        "wmic" if has(&["shadowcopy"]) => has(&["delete"]).then_some(Disk),
        "wmic" if has(&["process"]) => has(&["delete", "terminate"]).then_some(Process),
        "wevtutil" => matches!(first, "cl" | "clear-log").then_some(Disk),
        "clear-eventlog" | "remove-eventlog" | "diskpart" | "format-volume" | "clear-disk" | "remove-partition" | "initialize-disk" => Some(Disk),
        "bcdedit" => args.iter().any(|a| a.starts_with('/') && !matches!(a.as_str(), "/enum" | "/v" | "/?")).then_some(Disk),
        "format" => args.iter().any(|a| a.len() == 2 && a.ends_with(':')).then_some(Disk),
        "cipher" => args.iter().any(|a| a.starts_with("/w")).then_some(Disk),
        "msiexec" => args.iter().any(|a| a.starts_with("/x") || a.starts_with("/uninstall") || a.starts_with("-x")).then_some(Uninstall),
        "uninstall-package" | "uninstall-module" | "uninstall-script" | "uninstall-windowsfeature" | "remove-windowsfeature"
        | "remove-appxpackage" | "remove-appxprovisionedpackage" | "disable-windowsoptionalfeature" | "uninstall" => Some(Uninstall),
        "winget" | "choco" | "scoop" => matches!(first, "uninstall" | "remove" | "rm").then_some(Uninstall),
        "brew" | "snap" => matches!(first, "uninstall" | "remove" | "rm").then_some(Uninstall),
        "apt" | "apt-get" | "aptitude" => has(&["remove", "purge", "autoremove"]).then_some(Uninstall),
        "yum" | "dnf" | "zypper" => has(&["remove", "erase", "rm"]).then_some(Uninstall),
        "pacman" => args.iter().any(|a| a.starts_with("-r")).then_some(Uninstall),
        "taskkill" | "tskill" | "stop-process" | "spps" | "pkill" | "killall" => Some(Process),
        "fuser" => has(&["-k", "--kill"]).then_some(Process),
        // `kill -0` · `kill -l` 은 살아 있는지 · 신호 목록을 보는 것이다. 대상이 파이프 · 괄호에 있으면 인자가 없다.
        "kill" => (!has(&["-0", "-l", "--list", "--help"]) && !args.windows(2).any(|w| w[0] == "-s" && w[1] == "0")).then_some(Process),
        _ if program.ends_with(".kill") || program.ends_with(".terminate") => Some(Process),
        // 설치기가 남긴 제거 프로그램 (`unins000.exe`).
        _ if program.strip_prefix("unins").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) => Some(Uninstall),
        _ => None,
    };
    found
}

/// 이 명령이 띄운 프로세스를 담은 것들(소문자) — `$p = Start-Process … -PassThru` · `$p = [Diagnostics.Process]::Start(…)`
/// 의 `$p`, bash 의 `PID=$!` · `$!` · `%1`. 같은 이름에 다른 값도 넣으면 뺀다.
fn own_processes(command: &str) -> Vec<String> {
    static STARTED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static BACKGROUND: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let started = STARTED.get_or_init(|| {
        regex::Regex::new(r"(?i)\$([a-z_]\w*)\s*=\s*(?:(?:start-process|saps|start)\s[^;|\n]*-passthru|\[(?:system\.)?diagnostics\.process\]::start\()")
            .expect("regex")
    });
    let background = BACKGROUND.get_or_init(|| regex::Regex::new(r#"\b([A-Za-z_]\w*)="?\$!"#).expect("regex"));
    let assigned = |name: &str, pattern: String| {
        regex::Regex::new(&format!("(?i){pattern}")).map_or(2, |re| re.find_iter(command).count())
            + usize::from(name.is_empty())
    };
    // 뒤에서 값이 바뀌는 이름(`+=` · `foreach ($p in …)` · `for p in …` · `read p`)은 띄운 것이 아니다.
    let rebound = |name: &str| {
        let pattern = format!(
            r"(?i)\${name}\s*[-+*/]=|\bforeach\s*\(\s*\${name}\s+in\b|(?:^|[;&|\n])\s*(?:for\s+{name}\s+in\b|read\b[^;&|\n]*\s{name}\b|{name}\+=)"
        );
        regex::Regex::new(&pattern).map_or(true, |re| re.is_match(command))
    };
    let mut own = Vec::new();
    for cap in started.captures_iter(command) {
        let name = cap[1].to_ascii_lowercase();
        if !rebound(&name) && assigned(&name, format!(r"\${name}\s*=[^=]")) == 1 {
            own.push(format!("${name}"));
        }
    }
    for cap in background.captures_iter(command) {
        let name = &cap[1];
        if !rebound(name) && assigned(name, format!(r"(?:^|[^A-Za-z0-9_$]){name}=")) == 1 {
            own.push(format!("${}", name.to_ascii_lowercase()));
        }
    }
    // `&` 로 띄운 것이 있어야 `$!` · `%1` 이 이 명령의 것이다.
    static BACKGROUNDED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let backgrounded = BACKGROUNDED.get_or_init(|| regex::Regex::new(r"[^&>|\s]\s*&(?:\s*$|\s*;|\s+[^&>\s])").expect("regex"));
    if backgrounded.is_match(command) {
        own.extend(["$!".to_string(), "%1".to_string(), "%2".to_string()]);
    }
    own
}

/// 종료 명령의 대상이 모두 이 명령이 띄운 것인가.
fn stops_only_own(program: &str, args: &[String], segments: &[crate::shell_parse::Segment], n: usize, own: &[String]) -> bool {
    if own.is_empty() {
        return false;
    }
    let is_own = |word: &str| {
        let word = word.trim_matches('"');
        let word = [".id", ".processname"].iter().find_map(|end| word.strip_suffix(end)).unwrap_or(word);
        own.iter().any(|o| o == word)
    };
    // `$p.Kill()`
    if let Some(receiver) = program.strip_suffix(".kill").or_else(|| program.strip_suffix(".terminate")) {
        return is_own(receiver);
    }
    if !matches!(program, "kill" | "stop-process" | "spps" | "taskkill") {
        return false;
    }
    let mut targets = 0;
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        i += 1;
        if matches!(arg.as_str(), "-name" | "-inputobject" | "/im" | "/fi") {
            if arg == "-inputobject" {
                continue;
            }
            return false;
        }
        if matches!(arg.as_str(), "-erroraction" | "-ea" | "-warningaction") {
            i += 1;
            continue;
        }
        // `kill -s TERM` · `kill -n 9` 의 값은 신호다. PowerShell 의 `-n explorer` 는 `-Name` 이다.
        if matches!(arg.as_str(), "-s" | "-n" | "-na" | "-nam") {
            let signal = |v: &String| {
                v.parse::<u32>().is_ok()
                    || matches!(v.trim_start_matches("sig"), "term" | "kill" | "int" | "hup" | "quit" | "usr1" | "usr2" | "stop" | "cont")
            };
            if !args.get(i).is_some_and(signal) {
                return false;
            }
            i += 1;
            continue;
        }
        // `-Id` · `-Force` · `-9` · `/PID` · `/F` · `/T` · 출력 돌리기는 대상이 아니다.
        if arg.starts_with('-') || matches!(arg.as_str(), "/pid" | "/f" | "/t") || arg.contains('>') {
            continue;
        }
        if !is_own(arg) {
            return false;
        }
        targets += 1;
    }
    if targets > 0 {
        return true;
    }
    // `$p | Stop-Process`
    segments[n].piped && n > 0 && matches!(&segments[n - 1].tokens[..], [only] if is_own(&only.text.to_ascii_lowercase()))
}

/// 인터프리터 코드가 다른 프로세스를 끝내는가 — 신호 0 은 살아 있는지 보는 것이다.
fn code_kills(code: &str) -> bool {
    let lower = code.to_ascii_lowercase();
    ["os.kill(", "os.killpg(", "process.kill(", "psutil.process("].iter().any(|call| {
        lower.match_indices(call).any(|(at, _)| {
            let rest = &lower[at + call.len()..];
            if *call == "psutil.process(" {
                return lower.contains(".kill()") || lower.contains(".terminate()");
            }
            let args = rest.split(')').next().unwrap_or("").replace(' ', "");
            !args.ends_with(",0")
        })
    })
}

/// 이 명령이 프로세스를 끝내는 것뿐인가 — "항상 허용" 은 이런 명령을 글자 그대로만 기억한다.
pub fn kills_a_process(command: &str) -> bool {
    system_change(command, 0) == Some(SystemChange::Process)
}

/// 명령(안에 실린 스크립트 포함)의 시스템 명령. 여러 갈래면 프로세스 종료가 아닌 것을 먼저 돌려준다.
fn system_change(command: &str, depth: usize) -> Option<SystemChange> {
    let mut process = None;
    let own = own_processes(command);
    let segments = crate::shell_parse::segments(command);
    for (n, segment) in segments.iter().enumerate() {
        let tokens = &segment.tokens;
        let mut at = crate::shell_parse::command_index(tokens);
        // `xargs -r kill` — xargs 의 옵션 뒤가 실행 프로그램이다.
        if let Some(x) = tokens.iter().take(at + 1).position(|t| crate::shell_parse::program_name(t).as_deref() == Some("xargs")) {
            const VALUE_FLAGS: &[&str] = &["-a", "-d", "-E", "-I", "-L", "-n", "-P", "-s"];
            at = tokens.len() - first_operand(&tokens[x + 1..], VALUE_FLAGS, &[]).len();
        }
        let Some(program) = tokens.get(at).and_then(crate::shell_parse::program_name) else { continue };
        let args: Vec<String> = tokens[at + 1..].iter().map(|t| crate::shell_parse::unwrapped(&t.text).to_ascii_lowercase()).collect();
        match system_change_of(&program, &args) {
            // 이 명령이 띄운 프로세스를 끄는 것은 묻지 않는다.
            Some(SystemChange::Process) if stops_only_own(&program, &args, &segments, n, &own) => {}
            Some(SystemChange::Process) => process = Some(SystemChange::Process),
            Some(other) => return Some(other),
            None => {}
        }
    }
    // `Invoke-CimMethod -InputObject (Get-CimInstance …) -MethodName Delete` — 괄호 때문에 메서드 이름이 다른 토막에 간다.
    let invokes = segments.iter().any(|s| matches!(program_of(&s.tokens).as_str(), "invoke-cimmethod" | "invoke-wmimethod"));
    if invokes {
        let words: Vec<String> = segments
            .iter()
            .flat_map(|s| &s.tokens)
            .map(|t| crate::shell_parse::unwrapped(&t.text).to_ascii_lowercase())
            .collect();
        for pair in words.windows(2).filter(|w| matches!(w[0].as_str(), "-methodname" | "-name")) {
            match pair[1].as_str() {
                "terminate" => process = Some(SystemChange::Process),
                "delete" => return Some(SystemChange::Service),
                _ => {}
            }
        }
    }
    if depth < MAX_NESTING {
        let nested = crate::shell_parse::nested(command);
        let inner = nested
            .scripts()
            .cloned()
            .chain(crate::shell_parse::subexpressions(command))
            .chain(nested.code.iter().flat_map(|code| crate::shell_parse::shell_strings_in_code(code)));
        if nested.code.iter().any(|code| code_kills(code)) {
            process = Some(SystemChange::Process);
        }
        for script in inner {
            match system_change(&script, depth + 1) {
                Some(SystemChange::Process) => process = Some(SystemChange::Process),
                Some(other) => return Some(other),
                None => {}
            }
        }
    }
    process
}

/// PowerShell `Invoke-Expression 'safe-literal'` 또는 `iex 'safe-literal'` 형태의 무해한 단일 리터럴 호출인지 판정 (`R-10`).
fn is_benign_single_quoted_iex(command: &str) -> bool {
    let trimmed = command.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("invoke-expression")
        && trimmed
            .get("invoke-expression".len()..)
            .and_then(|s| s.chars().next())
            .map(char::is_whitespace)
            .unwrap_or(false)
    {
        trimmed["invoke-expression".len()..].trim()
    } else if lower.starts_with("iex")
        && trimmed
            .get(3..)
            .and_then(|s| s.chars().next())
            .map(char::is_whitespace)
            .unwrap_or(false)
    {
        trimmed[3..].trim()
    } else {
        return false;
    };
    if !rest.starts_with('\'') || !rest.ends_with('\'') || rest.len() < 2 {
        return false;
    }
    let inner = &rest[1..rest.len() - 1];
    let inner_lower = inner.to_ascii_lowercase();
    if inner_lower.contains("''")
        || inner_lower.contains('$')
        || inner_lower.contains('>')
        || inner_lower.contains("iex")
        || inner_lower.contains("invoke-expression")
        || inner_lower.contains("-enc")
        || inner_lower.contains("frombase64")
        || is_delete_command(inner)
    {
        return false;
    }
    !inner_lower.split_whitespace().any(|tok| {
        tok.starts_with("..\\")
            || tok.starts_with("../")
            || tok == ".."
            || tok.starts_with("~/")
    })
}

/// 동적 난독화 / 인코딩 우회 셸 실행 패턴 탐지 (`BUG-010` · `R-10`).
fn has_dynamic_shell_obfuscation(command: &str) -> bool {
    obfuscated_within(command, 0)
}

fn obfuscated_within(command: &str, depth: usize) -> bool {
    if is_benign_single_quoted_iex(command) {
        return false;
    }
    if obfuscated_here(command) {
        return true;
    }
    if depth >= MAX_NESTING {
        return true;
    }
    let nested = crate::shell_parse::nested(command);
    nested.opaque || nested.scripts().any(|s| obfuscated_within(s, depth + 1))
}

fn obfuscated_here(command: &str) -> bool {
    let stripped_lower = strip_quoted_literals(command).to_lowercase();
    if stripped_lower.contains(" -enc ") || stripped_lower.contains(" -encodedcommand ") {
        return true;
    }
    if stripped_lower.contains("& (") || stripped_lower.contains("&(") {
        return true;
    }
    if stripped_lower.contains("iex ")
        || stripped_lower.contains("iex(")
        || stripped_lower.contains("|iex")
        || stripped_lower.contains("| iex")
        || stripped_lower.contains("invoke-expression")
    {
        return true;
    }
    if stripped_lower.contains("& $") {
        // 일반 실행(`& $py --version`)은 허용한다. 문자열 조합이 있거나, 부르는 변수를 같은 명령에서
        // 글자 그대로가 아닌 방식으로 대입했으면 의심한다. 글자 그대로의 값은 펼쳐서 따로 검사한다.
        if ["[char]", "-join", "frombase64", "+", "-replace"]
            .iter()
            .any(|m| stripped_lower.contains(m))
        {
            return true;
        }
        let assigned = crate::shell_parse::assignments(command);
        return crate::shell_parse::invoked_variables(command)
            .iter()
            .any(|name| matches!(assigned.get(name), Some(None)));
    }
    false
}

/// 명령줄을 낱말로 — `(낱말, 명령 자리인가)`. 명령 자리는 줄 처음과 `;` `|` `&` `(` 뒤.
fn command_words(cmd: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut at_start = true;
    cmd.split(|c: char| c.is_whitespace()).filter(|w| !w.is_empty()).flat_map(move |raw| {
        let mut out = Vec::new();
        for (i, piece) in raw.split(|c| matches!(c, ';' | '|' | '&' | '(')).enumerate() {
            if i > 0 {
                at_start = true;
            }
            if piece.is_empty() {
                continue;
            }
            // `sudo rm` · `cmd /c del` 처럼 앞에 붙는 낱말은 명령 자리를 유지한다.
            let keeps_start = matches!(piece, "sudo" | "cmd" | "/c" | "call" | "exec" | "command" | "xargs");
            out.push((piece, at_start));
            at_start = keeps_start && at_start;
        }
        out
    })
}

/// bash 명령이 작업공간 **밖**에 쓰는 것으로 보이는가 (최선의 추정).
/// 쓰기 · 삭제 명령일 때, 절대 경로 · `~` · `..` 로 시작하는 인자 중 작업공간 밖인 것이 있으면 참.
pub fn bash_touches_outside(command: &str, cwd: &Path) -> bool {
    touches_outside_within(command, cwd, 0, true)
}

fn touches_outside_within(command: &str, cwd: &Path, depth: usize, trust_env: bool) -> bool {
    if touches_outside_checked(command, cwd, trust_env) {
        return true;
    }
    let trust_env = trust_env && !rebinds_env(command);
    depth < MAX_NESTING
        && crate::shell_parse::nested(command)
            .shell
            .iter()
            .chain(&crate::shell_parse::subexpressions(command))
            .any(|s| touches_outside_within(s, cwd, depth + 1, trust_env))
}

/// `trust_env` 는 바깥 명령이 `HOME` · `USERPROFILE` 같은 변수를 바꾸지 않았다는 뜻이다 — 바꿨다면 `~` · `$HOME`
/// 이 어디를 가리키는지 알 수 없다.
fn touches_outside_checked(command: &str, cwd: &Path, trust_env: bool) -> bool {
    let lane = classify_command(command).lane;
    if lane == "safe" && !is_delete_command(command) {
        return false;
    }
    let trust_env = trust_env && !rebinds_env(command);
    // 따옴표를 지키는 토큰으로 본다 — 공백이 든 작업 폴더의 경로(`"C:\내 폴더\out"`)가 쪼개져 "밖"으로 오판되지 않게.
    // 프로그램 자리도 건너뛰지 않는다 — 괄호로 나뉜 토막(`[IO.File]::WriteAllText('../x')`)에서는 인자가 맨 앞에 온다.
    let captured = captures_output(command);
    let segments = crate::shell_parse::segments(command);
    let scripts = crate::shell_parse::nested(command).shell;
    segments.iter().enumerate().any(|(n, segment)| {
        let program = crate::shell_parse::command_index(&segment.tokens);
        // 경로를 찍기 · 시험만 하는 토막은 돌려 쓰는 곳(`> x`)만 본다.
        let harmless = only_prints_paths(&segments, n, captured);
        segment.tokens.iter().enumerate().any(|(i, token)| {
            if (harmless && !redirect_word(&segment.tokens, i)) || is_nested_script(token, &scripts) {
                return false;
            }
            // `$env:X = …` 의 왼쪽은 경로가 아니라 변수 이름이고, `& $env:ComSpec /c …` 는 cmd 를 부르는 것이다.
            let assigned = segment.tokens.get(i + 1).is_some_and(|next| next.text == "=");
            let runs_cmd = i == program && crate::shell_parse::program_name(token).as_deref() == Some("cmd");
            let names_variable = (assigned || runs_cmd) && token.text.to_ascii_lowercase().starts_with("$env:");
            !names_variable && word_writes_outside(&token.text, cwd, trust_env)
        })
    })
}

/// 낱말 하나에 작업 폴더 밖을 가리키는 경로가 있는가 — 쓰기 판정. 읽기 판정(`word_reaches_outside`)보다 엄격해서,
/// 알 수 없는 `$env:` 변수와 `/` 로 시작하는 절대 경로는 실제로 있는지 따지지 않고 밖으로 본다.
fn word_writes_outside(word: &str, cwd: &Path, trust_env: bool) -> bool {
    // 여러 줄 글은 경로가 아니다 — 파일에 쓸 내용 속의 `/dev/null` · `href="/a/b"` 를 쓰는 곳으로 보지 않는다.
    if word.contains('\n') {
        return false;
    }
    let mut word = crate::shell_parse::unwrapped(word).trim_start_matches(['<', '>']);
    if word.starts_with('-') {
        match word.split_once([':', '=']) {
            Some((_, value)) => word = crate::shell_parse::unwrapped(value),
            None => return false,
        }
    }
    let assigns = word.to_ascii_lowercase().starts_with("$env:") && word.contains('=');
    word.split([',', '=', '>', '<']).enumerate().any(|(n, piece)| {
        let piece = piece.trim();
        let t = piece.replace('\\', "/");
        let lower = t.to_ascii_lowercase();
        if matches!(lower.as_str(), "/dev/null" | "/dev/stdout" | "/dev/stderr") {
            return false;
        }
        if let Some(outside) = known_dir_outside(piece, cwd, &[], trust_env) {
            return outside;
        }
        // `$env:NAME=값` 의 NAME 은 쓰는 곳이 아니라 변수 이름이다. 그 밖의 `$env:` · `%VAR%/` 는 위치를 모른다.
        if lower.starts_with("$env:") {
            return !(assigns && n == 0);
        }
        if lower.starts_with('%') && lower.contains("%/") {
            return true;
        }
        let bytes = t.as_bytes();
        let drive = (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/') || drive_relative(&t);
        // `/c` · `/f` 같은 cmd 스위치는 경로가 아니다.
        let unix_abs = t.starts_with('/') && t.len() > 3 && t[1..].contains('/');
        if drive || unix_abs || t.starts_with("../") || t == ".." || t.contains("/../") {
            return !crate::workspace_guard::is_within_workspace(cwd, Path::new(piece));
        }
        false
    })
}

/// 홈 · 사용자 폴더 · 임시 폴더를 가리키는 낱말(`~/x` · `$HOME/x` · `$env:USERPROFILE\x` · `%APPDATA%\x`)이면, 실제 위치로
/// 풀어 작업 폴더(와 `allowed`) **밖인지** 돌려준다. 그런 낱말이 아니면 `None`. 풀 수 없으면(환경 변수가 없거나 같은
/// 명령이 바꾼다) 밖으로 본다 — 안전한 쪽이다.
fn known_dir_outside(piece: &str, cwd: &Path, allowed: &[PathBuf], trust_env: bool) -> Option<bool> {
    let normalized = piece.trim().replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    // (환경 변수 이름들, 마커 길이) — 마커 뒤는 비었거나 `/` 로 시작해야 한다.
    let (vars, marker_len): (&[&str], usize) = if lower == "~" || lower.starts_with("~/") {
        (&["USERPROFILE", "HOME"], 1)
    } else if lower == "$home" || lower.starts_with("$home/") {
        (&["USERPROFILE", "HOME"], 5)
    } else if let Some(name) = lower.strip_prefix("$env:") {
        let end = name.find('/').unwrap_or(name.len());
        (known_dir_vars(&name[..end])?, 5 + end)
    } else if lower.starts_with('%') {
        let end = lower[1..].find('%')? + 1;
        (known_dir_vars(&lower[1..end])?, end + 1)
    } else {
        return None;
    };
    let rest = &normalized[marker_len..];
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    if !trust_env {
        return Some(true);
    }
    let base = vars.iter().find_map(|v| std::env::var_os(v).filter(|v| !v.is_empty()));
    let Some(base) = base else { return Some(true) };
    let full = Path::new(&base).join(rest.trim_start_matches('/'));
    let inside = crate::workspace_guard::is_within_workspace(cwd, &full)
        || allowed.iter().any(|root| crate::workspace_guard::is_within_workspace(root, &full));
    Some(!inside)
}

/// Windows 드라이브 상대 경로(`C:..\\x` · `D:secret.txt`) — 그 드라이브의 "현재 폴더" 기준이라 작업 폴더 밖을 가리킬 수 있다.
/// `.` 으로 시작하면 바로 경로로 보고, 그 밖의 `a:b` 꼴은 그 드라이브가 실제로 있을 때만 본다 — 검색어(`a:b`)를 경로로 오인하지 않게.
fn drive_relative(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] == b'/' || bytes[2] == b'\\' {
        return false;
    }
    bytes[2] == b'.' || std::fs::metadata(format!("{}:/", bytes[0] as char)).is_ok()
}

/// 값이 폴더 경로인 환경 변수(이름은 소문자 비교) → 읽을 실제 변수 이름.
fn known_dir_vars(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "userprofile" | "home" => &["USERPROFILE", "HOME"],
        "appdata" => &["APPDATA"],
        "localappdata" => &["LOCALAPPDATA"],
        "temp" => &["TEMP"],
        "tmp" => &["TMP"],
        "programdata" => &["PROGRAMDATA"],
        "public" => &["PUBLIC"],
        // 값을 하나로 풀 수 없다 — 빈 목록이면 "알 수 없는 위치"로 밖이다.
        "homedrive" | "homepath" => &[],
        _ => return None,
    })
}

/// 명령이 홈 · 사용자 폴더 · 임시 폴더 변수를 바꾸는가 — 바꾸면 `~` · `$HOME` 의 뜻을 미리 알 수 없다.
/// 의심스러우면 바꾼 것으로 본다(그러면 예전처럼 밖으로 보고 묻는다).
fn rebinds_env(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    if ["setenvironmentvariable", "setx ", "export ", "set-item", "set-variable"].iter().any(|m| lower.contains(m)) {
        return true;
    }
    // PowerShell 의 환경 변수 드라이브(`Env:\TEMP`) 를 쓰는 별칭·cmdlet(`si` · `sv` · `ni` · `sc` · `Set-Content`…)은
    // 이름이 많아 다 세지 않는다 — `$env:` 가 아닌 `env:` 가 보이면 바꿀 수 있다고 본다.
    if lower.match_indices("env:").any(|(i, _)| i == 0 || lower.as_bytes()[i - 1] != b'$') {
        return true;
    }
    const NAMES: &[&str] = &["home", "userprofile", "appdata", "localappdata", "temp", "tmp", "programdata", "public"];
    let assigned_after = |needle: &str| {
        lower.match_indices(needle).any(|(i, _)| {
            let after = lower[i + needle.len()..].trim_start();
            after.starts_with('=') && !after.starts_with("==")
        })
    };
    // `$env:HOME = …` · `$HOME = …` · `HOME=… cmd` · `set HOME=…`
    // `NAME=` 은 앞이 식별자 글자가 아닐 때만 대입이다(`my_home=1` · `http_tmp=x` 는 다른 이름).
    let bare_assign = |n: &str| {
        lower.match_indices(&format!("{n}=")).any(|(i, _)| i == 0 || !(lower.as_bytes()[i - 1].is_ascii_alphanumeric() || lower.as_bytes()[i - 1] == b'_'))
    };
    NAMES.iter().any(|n| assigned_after(&format!("$env:{n}")) || assigned_after(&format!("${n}")) || bare_assign(n))
}

/// AUTO · RUN 모드에서도 **사람에게 묻는** 동작인가 — 삭제 · 작업공간 밖 쓰기 · 동적 난독화.
/// (2026-11-16 사용자 결정: AUTO 는 유지하되 이 동작만 묻는다.) 사유를 돌려준다.
pub fn confirmation_reason(spec_permission: &str, input: &Value, cwd: &Path) -> Option<&'static str> {
    confirmation_reason_within(spec_permission, input, cwd, &[])
}

/// 확인 사유는 화면 언어를 따른다 (BUG-805).
fn pick(ko: &'static str, en: &'static str) -> &'static str {
    match crate::i18n::ui_language() {
        crate::config::Language::Ko => ko,
        _ => en,
    }
}

/// [`confirmation_reason`] 과 같되, `allowed`(첨부 · 스킬 폴더 등) 아래를 읽는 것은 "작업 폴더 밖" 으로 묻지 않는다.
pub fn confirmation_reason_within(
    spec_permission: &str,
    input: &Value,
    cwd: &Path,
    allowed: &[PathBuf],
) -> Option<&'static str> {
    confirmation_for(spec_permission, input, cwd, allowed, &[]).map(|(reason, _)| reason)
}

/// 확인 사유와, 그 사유만이면 "항상 허용"으로 기억해도 되는지(프로세스 종료만 그렇다).
///
/// `allowed` 는 "작업 폴더 밖" 질문만 없앤다. 비밀값 파일 질문은 `secret_ok`(첨부 복사본, 사용자가 `@` 로 가리킨
/// 파일)만 없앤다 — 원래 프로젝트 · 스킬 폴더를 읽기 루트로 열어도 그 안의 `.env` 는 묻는다.
pub fn confirmation_for(
    spec_permission: &str,
    input: &Value,
    cwd: &Path,
    allowed: &[PathBuf],
    secret_ok: &[PathBuf],
) -> Option<(&'static str, bool)> {
    let reason = match spec_permission {
        "execute" => {
            let cmd = input["command"].as_str().unwrap_or("");
            if is_delete_command(cmd) {
                return Some((
                    if is_destructive_git_only(cmd) {
                        pick("되돌리기 어려운 git 작업(강제 push · reset --hard 등)", "hard-to-undo git operation (force push, reset --hard, …)")
                    } else {
                        pick("삭제 명령", "delete command")
                    },
                    false,
                ));
            }
            let system = system_change(cmd, 0);
            if let Some(change) = system.filter(|c| *c != SystemChange::Process) {
                return Some((change.label(), false));
            }
            let code = code_reaches_outside(cmd, cwd, allowed, 0);
            if bash_touches_outside(cmd, cwd) || code == Some(CodeAccess::Write) {
                Some(pick("작업공간 밖 경로에 쓰는 명령", "command that writes outside the workspace"))
            } else if has_dynamic_shell_obfuscation(cmd) {
                Some(pick("동적 셸 실행/난독화 의심 명령", "dynamic or obfuscated shell execution"))
            } else if shell_names_secret(cmd, cwd, secret_ok) {
                Some(pick("민감 파일(키 · 비밀번호 등)을 다루는 명령", "command that uses a sensitive file (keys, passwords)"))
            } else if shell_reads_outside(cmd, cwd, allowed) || code == Some(CodeAccess::Read) {
                Some(pick("작업공간 밖 경로를 읽는 명령", "command that reads a path outside the workspace"))
            } else {
                return system.map(|c| (c.label(), true));
            }
        }
        // 파일을 지우는 패치도 삭제다 — AUTO 에서도 묻는다.
        "write" | "write-light" if input["patch"].as_str().is_some_and(|p| crate::tools::patch_sections(p).iter().any(|s| s.delete)) => {
            Some(pick("파일 삭제 패치", "patch that deletes a file"))
        }
        // 병합할 브랜치에 이름만으로는 알 수 없는 것이 있다(`tools::agent_merge_permission_input` 이 채운다).
        "write" | "write-light" if input["mergeRisks"].is_array() => Some(pick(
            "심볼릭 링크가 있거나 내용을 확인하지 못한 브랜치 병합",
            "merge with a symbolic link or a branch that could not be inspected",
        )),
        "write" | "write-light" => write_targets_of(input)
            .iter()
            .any(|t| !crate::workspace_guard::is_within_workspace(cwd, Path::new(t)))
            .then_some(pick("작업공간 밖 경로에 쓰기", "write outside the workspace")),
        "read" if tool_reads_secret(input, cwd, secret_ok) => {
            Some(pick("민감 파일(키 · 비밀번호 등) 읽기", "read of a sensitive file (keys, passwords)"))
        }
        "read" => reads_outside(input, cwd, allowed)
            .then_some(pick("작업공간 밖 파일 읽기", "file read outside the workspace")),
        _ => None,
    };
    reason.map(|reason| (reason, false))
}

/// 셸 명령의 인자에 작업 폴더(와 `allowed`) 밖 경로가 드러나는가.
///
/// 최선의 추정이다 — 변수나 스크립트 파일에 숨긴 경로는 보지 못한다. 실행 프로그램 자리의
/// 경로(`& "C:\\…\\tool.exe"`)는 읽는 대상이 아니므로 보지 않는다.
pub fn shell_reads_outside(command: &str, cwd: &Path, allowed: &[PathBuf]) -> bool {
    reads_outside_within(command, cwd, allowed, 0, true, false)
}

/// `captured` 는 이 명령의 출력이 다른 명령의 인자가 될 수 있다는 뜻이다.
fn reads_outside_within(command: &str, cwd: &Path, allowed: &[PathBuf], depth: usize, trust_env: bool, captured: bool) -> bool {
    let trust_env = trust_env && !rebinds_env(command);
    let captured = captured || captures_output(command);
    let segments = crate::shell_parse::segments(command);
    let scripts = if depth < MAX_NESTING { crate::shell_parse::nested(command).shell } else { Vec::new() };
    let here = segments.iter().enumerate().any(|(n, segment)| {
        let program = crate::shell_parse::command_index(&segment.tokens);
        let harmless = only_prints_paths(&segments, n, captured);
        segment
            .tokens
            .iter()
            .enumerate()
            // 점으로 불러오는 스크립트(`. ../a.sh`)는 `source` 처럼 읽는 파일이다.
            .filter(|(i, token)| {
                (*i != program || (program > 0 && segment.tokens[program - 1].text == "."))
                    && !(*i < program && crate::shell_parse::sets_variable(&token.text))
            })
            .filter(|(i, token)| (!harmless || redirect_word(&segment.tokens, *i)) && !is_nested_script(token, &scripts))
            .any(|(_, token)| word_reaches_outside(&token.text, cwd, allowed, trust_env))
    });
    here || (depth < MAX_NESTING
        && (scripts.iter().any(|script| reads_outside_within(script, cwd, allowed, depth + 1, trust_env, captured))
            || crate::shell_parse::subexpressions(command)
                .iter()
                .any(|script| reads_outside_within(script, cwd, allowed, depth + 1, trust_env, true))))
}

// ---- 49차 BUG-108: 경로를 찍거나 시험만 하는 명령은 읽지 않는다 --------------

/// 결과가 참/거짓뿐이라 경로가 다른 곳으로 흘러가지 않는다.
const PATH_TESTS: &[&str] = &["test-path", "test", "["];

/// 받은 글을 찍거나 경로 글자를 만들기만 한다 — 출력을 다른 명령이 받지 않을 때만 해가 없다.
const PATH_PRINTERS: &[&str] = &["echo", "write-output", "write-host", "printf", "join-path", "split-path"];

/// 출력이 다른 명령의 인자가 될 수 있는 꼴(`$( … )` · `( … )`)이 있는가.
fn captures_output(command: &str) -> bool {
    strip_quoted_literals(command).contains('(')
}

/// 토막 `n` 의 실행 프로그램 이름.
fn program_of(tokens: &[crate::shell_parse::Token]) -> String {
    tokens.get(crate::shell_parse::command_index(tokens)).and_then(crate::shell_parse::program_name).unwrap_or_default()
}

fn only_prints_paths(segments: &[crate::shell_parse::Segment], n: usize, captured: bool) -> bool {
    let tokens = &segments[n].tokens;
    let program = program_of(tokens);
    if PATH_TESTS.contains(&program.as_str()) {
        return true;
    }
    let assigned = tokens.len() > 1 && tokens[0].text.starts_with('$') && tokens[1].text == "=";
    PATH_PRINTERS.contains(&program.as_str())
        && !captured
        && !assigned
        && !segments.get(n + 1).is_some_and(|next| next.piped)
        // 따옴표 밖의 `*` · `?` 는 셸이 파일 이름으로 펼친다.
        && !tokens.iter().any(|t| !t.quoted && t.text.contains(['*', '?']))
}

/// 출력 · 입력을 돌리는 자리의 낱말인가 (`> x` · `2>x` · `< x`).
fn redirect_word(tokens: &[crate::shell_parse::Token], i: usize) -> bool {
    let token = &tokens[i];
    token.text.trim_start_matches(|c: char| c.is_ascii_digit() || c == '*' || c == '&').starts_with(['>', '<'])
        || (!token.quoted && token.text.contains(['>', '<']))
        || (i > 0 && !tokens[i - 1].quoted && tokens[i - 1].text.ends_with(['>', '<']))
}

/// 다른 셸에 넘기는 스크립트 낱말인가 — 그 안은 스크립트로 따로 본다. 통째로 경로로 읽으면
/// `bash -c 'x 2>/dev/null; y'` 가 밖을 건드리는 것으로 보인다.
fn is_nested_script(token: &crate::shell_parse::Token, scripts: &[String]) -> bool {
    let text = crate::shell_parse::unwrapped(&token.text).trim();
    token.quoted && text.contains(char::is_whitespace) && scripts.iter().any(|s| s.trim() == text)
}

// ---- 49차 BUG-018: 셸 명령이 비밀값 파일을 부르는가 --------------------------

/// 이름 · 속성만 다루고 내용을 읽지 않는 프로그램.
const NAME_ONLY: &[&str] = &[
    "ls", "dir", "gci", "get-childitem", "get-item", "gi", "stat", "tree", "du", "which", "where", "resolve-path",
    "mkdir", "md", "cd", "pushd", "set-location", "sl", "chmod", "icacls", "attrib", "where-object", "?",
];

/// 앞에서 넘긴 이름의 파일을 여는 프로그램.
const OPENS_PIPED: &[&str] =
    &["cat", "gc", "get-content", "type", "xargs", "foreach-object", "foreach", "%", "select-string", "sls", "copy-item", "cp", "move-item", "mv"];

/// 받은 글을 그대로 적거나 화면에 낼 뿐, 그 글을 파일 이름으로 열지 않는 명령.
const CONTENT_SINKS: &[&str] = &["set-content", "add-content", "out-file", "tee-object", "sc", "ac"];

/// 파일에 쓰는 프로그램 — `@` 로 가리킨 파일이어도 셸로 쓰는 것은 묻는다.
const FILE_WRITERS: &[&str] = &["cp", "mv", "copy", "move", "copy-item", "move-item", "tee", "tee-object", "set-content", "add-content", "out-file", "sc", "ac"];

/// 첫 위치 인자가 파일이 아니라 찾을 글 · 필터 · 스크립트인 프로그램.
const PATTERN_FIRST: &[&str] = &["grep", "egrep", "fgrep", "rg", "ag", "findstr", "select-string", "sls", "jq", "yq", "sed", "awk", "gawk"];

fn only_handles_names(segments: &[crate::shell_parse::Segment], n: usize, captured: bool) -> bool {
    let tokens = &segments[n].tokens;
    let program = program_of(tokens);
    if only_prints_paths(segments, n, captured) {
        return true;
    }
    // 출력을 글자로 받는 곳이 파일을 열면 이름만 다룬 것이 아니다.
    let opened = captured || segments.get(n + 1).is_some_and(|next| next.piped && OPENS_PIPED.contains(&program_of(&next.tokens).as_str()));
    if opened {
        return false;
    }
    let has = |flags: &[&str]| tokens.iter().any(|t| !t.quoted && flags.contains(&t.text.to_ascii_lowercase().as_str()));
    match program.as_str() {
        "find" => !has(&["-exec", "-execdir", "-ok", "-okdir"]),
        "git" => {
            let sub = tokens.iter().skip(crate::shell_parse::command_index(tokens) + 1).find(|t| !t.text.starts_with('-'));
            match sub.map(|t| t.text.to_ascii_lowercase()).as_deref() {
                Some("status" | "check-ignore" | "ls-files") => true,
                Some("log") => !has(&["-p", "-u", "--patch"]),
                _ => false,
            }
        }
        // 글자를 찍기만 하는 명령은 파일 이름을 말할 뿐이다.
        "echo" | "write-output" | "write-host" | "printf" => true,
        name => NAME_ONLY.contains(&name),
    }
}

/// 파일 이름이 아닌 낱말(찾을 글 · 제외 무늬 · 적어 넣을 값 · 커밋 메시지 · 비교할 값)의 자리.
fn non_file_words(program: &str, tokens: &[crate::shell_parse::Token]) -> Vec<bool> {
    let at = crate::shell_parse::command_index(tokens);
    let mut skip = vec![false; tokens.len()];
    let flag = |i: usize| if tokens[i].quoted { String::new() } else { tokens[i].text.to_ascii_lowercase() };
    let pattern_first = PATTERN_FIRST.contains(&program);
    let findstr = program == "findstr";
    let mut pattern_given = false;
    for i in at.saturating_add(1)..tokens.len() {
        let f = flag(i);
        let names_pattern = pattern_first && matches!(f.as_str(), "-e" | "--regexp" | "-pattern" | "-f" | "--file");
        pattern_given |= names_pattern || (findstr && (f.starts_with("/c:") || f.starts_with("/g:")));
        let value_is_text = matches!(f.as_str(), "-exclude" | "--exclude" | "--exclude-dir" | "--env-file")
            // `openssl … -in server.key` 의 `-in` 은 비교가 아니라 읽을 파일이다.
            || (program != "openssl"
                && matches!(f.as_str(), "-eq" | "-ne" | "-like" | "-notlike" | "-match" | "-notmatch" | "-contains" | "-notcontains" | "-in" | "-notin"))
            || (names_pattern && !matches!(f.as_str(), "-f" | "--file"))
            || (program == "git" && matches!(f.as_str(), "-m" | "--message" | "--grep"));
        if value_is_text && i + 1 < tokens.len() {
            skip[i + 1] = true;
        }
    }
    if pattern_first && !pattern_given {
        let mut i = at + 1;
        while i < tokens.len() {
            let raw = tokens[i].text.as_str();
            if matches!(raw, "-A" | "-B" | "-C" | "-m" | "-t" | "-g" | "-d")
                || matches!(flag(i).as_str(), "--max-count" | "--context" | "--type" | "--glob" | "--include" | "--include-dir" | "-path" | "-literalpath" | "-encoding")
            {
                i += 2;
            } else if raw.starts_with('-') || (findstr && raw.starts_with('/')) {
                i += 1;
            } else {
                skip[i] = true;
                break;
            }
        }
    }
    // `Set-Content 경로 값` — 첫 위치 인자만 파일이다.
    if matches!(program, "set-content" | "add-content" | "sc" | "ac") {
        let mut positional = usize::from((at + 1..tokens.len()).any(|i| matches!(flag(i).as_str(), "-path" | "-literalpath")));
        let mut i = at + 1;
        while i < tokens.len() {
            match flag(i).as_str() {
                "-path" | "-literalpath" => i += 2,
                "-value" | "-encoding" | "-stream" | "-filter" | "-include" => {
                    if i + 1 < tokens.len() {
                        skip[i + 1] = true;
                    }
                    i += 2;
                }
                f if f.starts_with('-') => i += 1,
                _ => {
                    skip[i] = positional > 0;
                    positional += 1;
                    i += 1;
                }
            }
        }
    }
    skip
}

/// 낱말 하나가 비밀값 파일을 가리키는가. `method_argument` 는 `X('…')` 처럼 괄호 안 첫 따옴표 낱말이다.
fn secret_word(word: &str, cwd: &Path, allowed: &[PathBuf], method_argument: bool) -> bool {
    if word.contains('\n') {
        return false;
    }
    let mut word = crate::shell_parse::unwrapped(word).trim_start_matches(['<', '>']);
    if word.starts_with('-') {
        match word.split_once([':', '=']) {
            // `--env-file=.env` 는 파일을 프로그램에 건넬 뿐 내용을 보이지 않는다.
            Some((flag, value)) if !flag.to_ascii_lowercase().contains("exclude") && !flag.eq_ignore_ascii_case("--env-file") => {
                word = crate::shell_parse::unwrapped(value)
            }
            _ => return false,
        }
    }
    // 제외 무늬와 주소는 파일이 아니다. 띄어쓰기가 든 글은 실제 파일일 때만 경로로 본다.
    if word.starts_with('!')
        || word.starts_with(":!")
        || word.starts_with(":(exclude)")
        || (word.contains("://") && without_file_scheme(word) == word)
        || (word.contains(char::is_whitespace) && !word.contains(['>', '<']) && !crate::tools::resolve(cwd, word).is_file())
    {
        return false;
    }
    word.split([',', '=', '>', '<']).any(|piece| {
        let piece = piece.trim().trim_start_matches('@');
        let bare = !piece.contains(['/', '\\']);
        if piece.is_empty() || (bare && piece.starts_with('$')) {
            return false;
        }
        // `jq` 의 `.data.key` · `.Get("api.key")` 처럼 확장자로만 걸리는 글은 실제 파일일 때만.
        if bare && (piece.starts_with('.') || method_argument) && has_key_extension(piece) && !crate::tools::resolve(cwd, piece).exists() {
            return false;
        }
        // `git show HEAD:.env` · `-v ./x:/app/.env` — `:` 뒤의 경로도 본다.
        names_secret_file(piece, cwd, allowed)
            || piece.split_once(':').is_some_and(|(before, after)| before.len() > 1 && !after.is_empty() && names_secret_file(after, cwd, allowed))
    })
}

/// 대상이 **없을 때만** 복사하게 적혔는가 — `if (!(Test-Path .env))` · `[ ! -f .env ] &&` · `test -f .env ||`.
/// `if (Test-Path .env) { … -Force }` 는 있는 파일을 덮어쓴다.
fn copies_only_when_missing(command: &str, target: &str) -> bool {
    static WHEN_MISSING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let when_missing = WHEN_MISSING.get_or_init(|| {
        let path = r#"(?:-(?:literal)?path\s+)?["']?([^\s"'();\]|&]+)["']?"#;
        regex::Regex::new(&format!(
            r#"(?i)(?:(?:!|-not\b)\s*\(*\s*test-path\s+{path}|(?:\btest|\[)\s+!\s+-[fe]\s+{path}|!\s*(?:\btest|\[)\s+-[fe]\s+{path}|(?:\btest-path|\btest\s+-[fe]|\[\s+-[fe])\s+{path}[\s\])]*\|\|)"#
        ))
        .expect("regex")
    });
    let spelled = |path: &str| path.replace('\\', "/").trim_start_matches("./").to_ascii_lowercase();
    when_missing
        .captures_iter(command)
        .any(|cap| cap.iter().skip(1).flatten().any(|path| spelled(path.as_str()) == spelled(target)))
}

/// `cp .env.example .env` 처럼 견본으로 **없는** 파일을 만들거나, 있는지 먼저 보고 만드는 복사의 대상인가 —
/// 비밀값이 나가지도 지워지지도 않는다.
fn creates_from_sample(program: &str, tokens: &[crate::shell_parse::Token], i: usize, command: &str, cwd: &Path) -> bool {
    if !matches!(program, "cp" | "copy" | "copy-item" | "cpi") {
        return false;
    }
    let at = crate::shell_parse::command_index(tokens);
    let files: Vec<usize> = (at + 1..tokens.len()).filter(|&k| !tokens[k].text.starts_with('-')).collect();
    let [from, to] = files[..] else { return false };
    let target = &tokens[to].text;
    let guarded = copies_only_when_missing(command, target);
    i == to
        && SAMPLE_SUFFIXES.iter().any(|s| tokens[from].text.to_ascii_lowercase().ends_with(s))
        && !target.contains(['$', '*', '?'])
        && (guarded || !crate::tools::resolve(cwd, target).exists())
}

/// 셸 명령(안에 실린 스크립트 · 인터프리터 코드 포함)이 비밀값 파일을 이름으로 부르는가.
/// 폴더를 통째로 훑는 명령(`grep -r x .`)은 이름을 부르지 않으므로 해당하지 않는다.
pub fn shell_names_secret(command: &str, cwd: &Path, allowed: &[PathBuf]) -> bool {
    names_secret_within(command, cwd, allowed, 0, false)
}

fn names_secret_within(command: &str, cwd: &Path, allowed: &[PathBuf], depth: usize, captured: bool) -> bool {
    let captured = captured || captures_output(command);
    let segments = crate::shell_parse::segments(command);
    let nested = if depth < MAX_NESTING { crate::shell_parse::nested(command) } else { Default::default() };
    let here = segments.iter().enumerate().any(|(n, segment)| {
        let tokens = &segment.tokens;
        let at = crate::shell_parse::command_index(tokens);
        let program = program_of(tokens);
        let names_only = only_handles_names(&segments, n, captured);
        let skip = non_file_words(&program, tokens);
        let writes = FILE_WRITERS.contains(&program.as_str());
        // `"node_modules`n.env" | Set-Content .gitignore` — 맨 앞의 따옴표 글을 적는 명령에 넘기면 적을 내용이다.
        let is_content = segments.get(n + 1).is_some_and(|next| next.piped && CONTENT_SINKS.contains(&program_of(&next.tokens).as_str()));
        tokens.iter().enumerate().any(|(i, token)| {
            if is_content && i == at && token.quoted && tokens.len() == at + 1 {
                return false;
            }
            if is_nested_script(token, &nested.shell) || (i < at && crate::shell_parse::sets_variable(&token.text)) {
                return false;
            }
            let redirected = redirect_word(tokens, i);
            if !redirected && (names_only || skip[i]) {
                return false;
            }
            if creates_from_sample(&program, tokens, i, command, cwd) {
                return false;
            }
            let writing = writes || (redirected && !token.text.starts_with('<'));
            secret_word(&token.text, cwd, if writing { &[] } else { allowed }, i == at && token.quoted)
        })
    });
    if here || depth >= MAX_NESTING {
        return here;
    }
    nested.scripts().any(|s| names_secret_within(s, cwd, allowed, depth + 1, captured))
        || crate::shell_parse::subexpressions(command).iter().any(|s| names_secret_within(s, cwd, allowed, depth + 1, true))
        || nested.code.iter().any(|code| {
            crate::shell_parse::shell_strings_in_code(code).iter().any(|s| names_secret_within(s, cwd, allowed, depth + 1, captured))
                || {
                    let allowed = if code_access(code) == CodeAccess::Write { &[] } else { allowed };
                    scans_of(code).iter().any(|(scan, _)| {
                        scan.paths()
                            .filter(|l| !NAME_ONLY_CALLS.contains(&last_name(&l.call.to_ascii_lowercase())))
                            .any(|l| secret_word(&l.text, cwd, allowed, true))
                    })
                }
        })
}

// ---- 49차 BUG-020: 인터프리터 코드 속의 경로 --------------------------------

/// 코드가 파일에 하는 일.
#[derive(Debug, Clone, Copy, PartialEq)]
enum CodeAccess {
    Read,
    Write,
}

/// 파일에 쓰는 코드인가 — 아니면 읽는 것으로 본다(파일을 다루는 자리의 문자열이 있을 때만 쓴다).
fn code_access(code: &str) -> CodeAccess {
    static OPEN_WRITES: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    const WRITES: &[&str] = &[
        "write", "appendfile", "mkdir", "makedirs", "rmtree", "remove", "unlink", "rmdir", "rename", "os.replace",
        "copy", "move", "touch", "truncate", "chmod", "chown", "symlink", "extractall", "to_csv", "savefig", "dump(",
        "sqlite3.connect", "urlretrieve", ".save(", "put_contents",
    ];
    let lower = code.to_ascii_lowercase();
    // `open(p, 'w')` · `mode="a"` · perl `open(F, ">x")`.
    let open_writes = OPEN_WRITES
        .get_or_init(|| regex::Regex::new(r#",\s*(?:mode\s*=\s*)?["'](?:[rbt]*[wax][bt+]*|r[bt]*\+[bt]*|\+?>>?[^"']*)["']"#).expect("regex"));
    if WRITES.iter().any(|c| lower.contains(c)) || open_writes.is_match(&lower) {
        CodeAccess::Write
    } else {
        CodeAccess::Read
    }
}

/// 인자가 파일 경로인 호출(마지막 이름, 소문자). 내용을 받는 호출은 [`CONTENT_WRITERS`] — 첫 인자만 경로다.
const PATH_CALLS: &[&str] = &[
    "open", "opensync", "join", "joinpath", "resolve", "path", "purepath", "windowspath", "posixpath", "purewindowspath",
    "pureposixpath", "copy", "copy2", "copyfile", "copytree", "move", "rename", "renames", "symlink", "link", "copyfilesync",
    "renamesync", "symlinksync", "cp", "cpsync", "make_archive", "unpack_archive", "urlretrieve", "zipfile", "tarfile",
    "listdir", "scandir", "walk", "glob", "iglob", "rglob", "chdir", "expanduser", "remove", "unlink", "rmdir", "removedirs",
    "rmtree", "mkdir", "makedirs", "mkdirsync", "rmsync", "unlinksync", "rmdirsync", "rm", "load_dotenv", "dotenv_values",
    "filehandler", "file_get_contents", "fopen", "file", "readdir", "readdirsync", "readfile", "readfilesync",
    "createreadstream", "createwritestream", "readtextfile", "readtextfilesync", "read_csv", "read_excel", "read_json",
    "read_parquet", "read_table", "to_csv", "to_excel", "to_json", "to_parquet", "loadtxt", "save", "savez", "savefig",
    "savetxt", "extractall", "extract", "require", "require_relative", "import", "exists", "existssync", "isfile", "isdir",
    "stat", "statsync", "lstat", "getsize", "access", "accesssync",
];

/// 첫 인자가 파일이고 뒤는 적을 내용인 호출.
const CONTENT_WRITERS: &[&str] = &["writefile", "writefilesync", "appendfile", "appendfilesync", "file_put_contents", "writetextfile", "writetextfilesync", "writefilestr"];

/// 있는지 · 크기만 본다 — 비밀값 파일의 내용은 나오지 않는다.
const NAME_ONLY_CALLS: &[&str] = &["exists", "existssync", "isfile", "isdir", "stat", "statsync", "lstat", "getsize", "access", "accesssync"];

/// 키워드 인자 이름이 파일 경로를 뜻한다.
const PATH_KEYWORDS: &[&str] = &["file", "filename", "filepath", "path", "dir", "dirname", "root", "cwd", "outfile", "output", "dest", "destination", "target"];

fn last_name(call: &str) -> &str {
    call.rsplit(['.', ':']).next().unwrap_or(call)
}

/// 호출(`os.path.join` · `File.write`)의 `arg` 번째 인자가 파일 경로인가.
fn takes_path(call: &str, arg: usize) -> bool {
    let call = call.to_ascii_lowercase();
    let last = last_name(&call);
    let on = |receivers: &[&str]| receivers.iter().any(|r| call.strip_prefix(r).is_some_and(|rest| rest.starts_with(['.', ':'])));
    if CONTENT_WRITERS.contains(&last) || (on(&["file", "io", "bun"]) && last == "write") {
        return arg == 0;
    }
    PATH_CALLS.contains(&last)
        || (on(&["file", "io", "dir"]) && matches!(last, "read" | "readlines" | "foreach" | "new" | "delete" | "binread" | "entries"))
        || matches!(call.as_str(), "os.replace" | "shutil.replace" | "np.load" | "numpy.load" | "torch.load" | "sqlite3.connect")
}

/// 코드 속 문자열 하나와 그것이 놓인 자리.
struct CodeLiteral {
    text: String,
    /// 감싸는 호출(`os.path.join`), 없으면 비었다.
    call: String,
    /// 그 호출의 몇 번째 인자인가.
    arg: usize,
    /// 그 호출의 자리(호출 안 문자열을 모으는 번호).
    frame: usize,
    /// 같은 호출에서 앞에 온 문자열의 수(`frames[frame][..before]`) — 베끼면 문자열이 많은 호출에서 제곱으로 는다.
    before: usize,
    /// `이름 = '…'` 의 이름(호출 안이면 키워드 인자 이름).
    assigned: String,
    /// `d['…']` · `{'…': 1}` 의 키.
    key: bool,
}

#[derive(Default)]
struct CodeScan {
    literals: Vec<CodeLiteral>,
    /// 호출마다 그 안의 문자열.
    frames: Vec<Vec<String>>,
    /// 파일 호출의 인자에 쓰인 이름.
    used_names: Vec<String>,
    /// 파일을 다루는 호출이 있다.
    touches_files: bool,
}

impl CodeScan {
    /// 파일 경로로 쓰이는 문자열 — 찾거나 바꾸거나 비교하는 글, 키, 적을 내용은 아니다.
    fn paths(&self) -> impl Iterator<Item = &CodeLiteral> {
        self.literals.iter().filter(|l| {
            !l.key
                && ((!l.call.is_empty() && takes_path(&l.call, l.arg))
                    || (!l.call.is_empty() && PATH_KEYWORDS.contains(&l.assigned.as_str()))
                    || (!l.assigned.is_empty() && self.used_names.contains(&l.assigned)))
        })
    }

    /// 이 문자열을 넘기는 호출이 파일에 쓰는가.
    fn writes_through(&self, literal: &CodeLiteral, code: &str) -> bool {
        let call = literal.call.to_ascii_lowercase();
        match last_name(&call) {
            "open" | "opensync" => self.frames.get(literal.frame).is_some_and(|strings| {
                strings.iter().skip(1).any(|m| m.len() <= 4 && m.contains(['w', 'a', 'x', '+', '>']))
            }),
            "path" | "join" | "joinpath" | "resolve" => [".write_text(", ".write_bytes(", ".unlink(", ".mkdir(", ".touch("].iter().any(|m| code.contains(m)),
            name => {
                CONTENT_WRITERS.contains(&name)
                    || ["mkdir", "makedirs", "rm", "unlink", "remove", "rename", "copy", "move", "cp", "save", "to_", "urlretrieve", "write", "createwritestream"]
                        .iter()
                        .any(|w| name.starts_with(w))
            }
        }
    }
}

/// 코드 속의 문자열과 그 자리. `\\` 와 따옴표 이스케이프만 푼다 — 나머지 역슬래시는 Windows 경로일 수 있어 남긴다.
fn scan_code(code: &str) -> CodeScan {
    struct Open {
        call: String,
        subscript: bool,
        brace: bool,
        arg: usize,
        frame: usize,
    }
    let chars: Vec<char> = code.chars().collect();
    let name_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | ':' | '?');
    // `end` 앞에 붙은 이름(빈칸은 건너뛴다).
    let name_before = |end: usize| {
        let mut to = end;
        while to > 0 && matches!(chars[to - 1], ' ' | '\t') {
            to -= 1;
        }
        let mut from = to;
        while from > 0 && name_char(chars[from - 1]) {
            from -= 1;
        }
        chars[from..to].iter().collect::<String>()
    };
    let previous = |end: usize| chars[..end].iter().rposition(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'));
    let mut scan = CodeScan::default();
    let mut stack: Vec<Open> = Vec::new();
    let mut i = 0;
    // 지금 문장이 시작한 자리 (`;` · 줄바꿈 · `{` 뒤).
    let mut statement = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ';' | '\n' => statement = i + 1,
            // 주석 속의 `don't` 가 따옴표 짝을 어긋나게 하지 않게.
            '#' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\'' | '"' | '`' => {
                let mut start = i;
                // `r'…'` · `f"…"` 의 앞 글자.
                while start > 0 && matches!(chars[start - 1], 'r' | 'b' | 'u' | 'f' | 'R' | 'B') && !(start > 1 && name_char(chars[start - 2])) {
                    start -= 1;
                }
                let mut text = String::new();
                let mut j = i + 1;
                let mut closed = false;
                while j < chars.len() {
                    let next = chars[j];
                    if next == c {
                        closed = true;
                        break;
                    }
                    if next == '\\' && chars.get(j + 1).is_some_and(|n| *n == '\\' || *n == c) {
                        text.push(chars[j + 1]);
                        j += 2;
                        continue;
                    }
                    if next == '\n' && c != '`' {
                        break;
                    }
                    text.push(next);
                    j += 1;
                }
                if !closed {
                    i = j;
                    continue;
                }
                let assigned = previous(start)
                    .filter(|&at| chars[at] == '=' && !(at > 0 && "=!<>+-*/|&".contains(chars[at - 1])))
                    .map(|at| name_before(at))
                    .unwrap_or_default();
                let after = chars[j + 1..].iter().find(|c| !c.is_whitespace());
                let key = stack.last().is_some_and(|o| o.subscript || (o.brace && after == Some(&':')));
                let enclosing = stack.iter().rev().find(|o| !o.call.is_empty() || o.subscript);
                let (mut call, arg, frame) = enclosing.map_or((String::new(), 0, usize::MAX), |o| (o.call.clone(), o.arg, o.frame));
                // 괄호 없이 부르는 ruby · perl (`File.read 'x'` · `open F, '<', 'x'`).
                if call.is_empty() {
                    // 문장의 첫 낱말만 읽는다 — 문자열마다 문장 전체를 모으면 한 줄짜리 긴 목록에서 제곱으로 는다.
                    let word: String = chars[statement..start.max(statement)]
                        .iter()
                        .skip_while(|c| c.is_whitespace())
                        .take_while(|c| !matches!(c, ' ' | '\t'))
                        .take(32)
                        .collect();
                    let word = word.as_str();
                    if matches!(word, "File.read" | "File.open" | "File.write" | "File.delete" | "open" | "unlink" | "require" | "require_relative" | "import" | "from") {
                        call = word.replace("from", "import");
                    }
                }
                let before = scan.frames.get(frame).map_or(0, Vec::len);
                if let Some(strings) = scan.frames.get_mut(frame) {
                    strings.push(text.clone());
                }
                scan.literals.push(CodeLiteral { text, call, arg, frame, before, assigned, key });
                i = j + 1;
                continue;
            }
            '(' | '[' | '{' => {
                let call = if c == '(' { name_before(i) } else { String::new() };
                let subscript = c == '[' && previous(i).is_some_and(|at| name_char(chars[at]) || matches!(chars[at], ')' | ']'));
                let frame = scan.frames.len();
                scan.frames.push(Vec::new());
                if !call.is_empty() && takes_path(&call, 0) && !matches!(last_name(&call.to_ascii_lowercase()), "require" | "import") {
                    scan.touches_files = true;
                }
                if c == '{' {
                    statement = i + 1;
                }
                stack.push(Open { call, subscript, brace: c == '{', arg: 0, frame });
            }
            ')' | ']' | '}' => {
                stack.pop();
            }
            ',' => {
                if let Some(open) = stack.last_mut() {
                    open.arg += 1;
                }
            }
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                let mut j = i;
                while j < chars.len() && (chars[j].is_alphanumeric() || matches!(chars[j], '_' | '$')) {
                    j += 1;
                }
                let attribute = i > 0 && chars[i - 1] == '.';
                if !attribute && stack.iter().any(|o| !o.call.is_empty() && takes_path(&o.call, o.arg)) {
                    scan.used_names.push(chars[i..j].iter().collect());
                }
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    const METHODS: &[&str] = &[".write_text(", ".read_text(", ".write_bytes(", ".read_bytes(", ".open(", ".iterdir(", ".glob(", ".unlink(", ".mkdir("];
    scan.touches_files |= METHODS.iter().any(|m| code.contains(m));
    scan
}

/// 코드를 적힌 그대로와, 셸이 `\"` 를 남긴 채 넘긴 것으로 보고 훑는다.
fn scans_of(code: &str) -> Vec<(CodeScan, std::borrow::Cow<'_, str>)> {
    let mut out = vec![(scan_code(code), std::borrow::Cow::Borrowed(code))];
    if code.contains("\\\"") {
        let plain = code.replace("\\\"", "\"");
        out.push((scan_code(&plain), std::borrow::Cow::Owned(plain)));
    }
    out
}

/// 파일 경로로 쓰이는 코드 속 문자열이 작업 폴더(와 `allowed`) 밖을 가리키는가. 주소 · 정규식 · 날짜 · `/` 로 나눈 글은 아니다.
fn literal_reaches_outside(literal: &CodeLiteral, scan: &CodeScan, code: &str, cwd: &Path, allowed: &[PathBuf]) -> bool {
    let mut s = literal.text.trim();
    // perl 의 `open(F, ">../x")`.
    if last_name(&literal.call).eq_ignore_ascii_case("open") {
        s = s.trim_start_matches(['<', '>', '+', ' ']);
    }
    if s.is_empty() || s.len() > 400 || s.contains(['\n', '<', '>', '|', '"']) || s.contains("://") {
        return false;
    }
    let path = s.replace('\\', "/");
    if path == "/dev/null" {
        return false;
    }
    if let Some(outside) = known_dir_outside(s, cwd, allowed, true) {
        return outside;
    }
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/';
    let share = bytes.len() > 4 && path.starts_with("//") && bytes[2].is_ascii_alphanumeric() && path[2..].contains('/');
    let parent = path == ".." || path.starts_with("../") || path.contains("/../") || path.ends_with("/..");
    // `/api/users` 같은 글은 경로가 아니다 — 쓰는 호출에 넘겼거나, 그 파일이 정말 있을 때만. Windows 에서
    // `/users/…` 는 그것만으로 프로필 폴더가 아니다.
    let rooted = !share
        && !parent
        && path.len() > 1
        && path.starts_with('/')
        && !path.starts_with("//")
        && !s.contains(['^', '$', '[', '(', '+', '*', '?', '\\', ' ', '{'])
        && (scan.writes_through(literal, code)
            || path[1..].split_once('/').is_some_and(|(first, rest)| {
                !rest.is_empty()
                    && (crate::tools::resolve(cwd, s).exists() || (!cfg!(windows) && matches!(first, "etc" | "home" | "root" | "usr" | "var" | "tmp" | "opt")))
            }));
    if !(drive || share || rooted || parent) {
        return false;
    }
    // `join('src', '..', 'a')` 는 앞의 조각까지 이어 본다.
    let mut full = cwd.to_path_buf();
    if matches!(last_name(&literal.call.to_ascii_lowercase()), "join" | "joinpath" | "resolve" | "path") {
        for part in scan.frames.get(literal.frame).into_iter().flat_map(|strings| &strings[..literal.before]) {
            full = full.join(part);
        }
    }
    let full = full.join(s);
    let full = std::path::absolute(&full).unwrap_or(full);
    // `is_within_workspace` 는 `..` 를 실제 폴더 기준으로 푼다.
    !crate::workspace_guard::is_within_workspace(cwd, &full)
        && !allowed.iter().any(|root| crate::workspace_guard::is_within_workspace(root, &full))
}

/// 백틱이 JavaScript 의 문자열일 뿐이고 셸을 부르는 곳이 없는 코드인가 — 백틱으로 셸을 부르는 것은 ruby · perl 이다.
fn only_template_literals(code: &str) -> bool {
    let lower = code.to_ascii_lowercase();
    code.contains('`')
        && ["require(", "console.", "const ", "let ", "=>", "fs."].iter().any(|m| lower.contains(m))
        && !["system(", "system ", "popen", "subprocess", "exec", "spawn", "child_process"].iter().any(|m| lower.contains(m))
}

/// 코드가 홈 폴더 · 작업 폴더의 윗 폴더를 구해 쓰는가.
fn code_leaves_by_name(code: &str) -> bool {
    static PARENT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let lower = code.to_ascii_lowercase();
    let parent = PARENT.get_or_init(|| {
        regex::Regex::new(r#"cwd\(\)(\.resolve\(\))?\.parents?\b|dirname\(\s*(os\.getcwd|process\.cwd)\(\)|path\(\s*['"]\.?['"]\s*\)\.(resolve|absolute)\(\)\.parents?\b"#)
            .expect("regex")
    });
    const HOME: &[&str] = &[
        "path.home(", "homedir(", "environ['home']", "environ['userprofile']", "environ['appdata']", "env.userprofile",
        "env.appdata", "env.home", "getenv('userprofile'", "getenv('home'", "getenv('appdata'",
    ];
    let lower = lower.replace('"', "'");
    HOME.iter().any(|m| lower.contains(m)) || parent.is_match(&lower)
}

/// 셸 명령이 인터프리터에 넘긴 코드(`python -c` · `node -e` …)가 작업 폴더 밖을 다루는가.
fn code_reaches_outside(command: &str, cwd: &Path, allowed: &[PathBuf], depth: usize) -> Option<CodeAccess> {
    let nested = crate::shell_parse::nested(command);
    let mut found = None;
    let mut note = |access: Option<CodeAccess>| {
        found = match (found, access) {
            (Some(CodeAccess::Write), _) | (_, Some(CodeAccess::Write)) => Some(CodeAccess::Write),
            (a, b) => a.or(b),
        };
    };
    for code in &nested.code {
        let access = code_access(code);
        // 쓰기는 첨부 · 스킬 폴더에도 묻는다.
        let roots = if access == CodeAccess::Write { &[] } else { allowed };
        for (scan, text) in scans_of(code) {
            if scan.paths().any(|l| literal_reaches_outside(l, &scan, &text, cwd, roots)) || (scan.touches_files && code_leaves_by_name(&text)) {
                note(Some(access));
            }
        }
        let scripts = if only_template_literals(code) { Vec::new() } else { crate::shell_parse::shell_strings_in_code(code) };
        for script in scripts {
            if bash_touches_outside(&script, cwd) {
                note(Some(CodeAccess::Write));
            } else if shell_reads_outside(&script, cwd, allowed) {
                note(Some(CodeAccess::Read));
            }
        }
    }
    if depth < MAX_NESTING {
        for script in nested.scripts() {
            note(code_reaches_outside(script, cwd, allowed, depth + 1));
        }
    }
    found
}

/// 낱말 하나(`C:\\x` · `--file=../x` · `-Path:~/x` · `>..\\x`)에 작업 폴더 밖 경로가 있는가.
fn word_reaches_outside(word: &str, cwd: &Path, allowed: &[PathBuf], trust_env: bool) -> bool {
    if word.contains('\n') {
        return false;
    }
    let mut word = crate::shell_parse::unwrapped(word).trim_start_matches(['<', '>']);
    if word.starts_with('-') {
        match word.split_once([':', '=']) {
            Some((_, value)) => word = crate::shell_parse::unwrapped(value),
            None => return false,
        }
    }
    word.split([',', '=', '>', '<']).any(|piece| {
        let path = piece.trim().replace('\\', "/");
        let lower = path.to_ascii_lowercase();
        // 홈 · 사용자 폴더 · 임시 폴더는 실제 위치로 풀어 작업 폴더 안인지 본다. 그 밖의 `$env:X/…` · `%X%/…` 는 위치를 모른다.
        if let Some(outside) = known_dir_outside(piece, cwd, allowed, trust_env) {
            return outside;
        }
        if (lower.starts_with("$env:") && lower.contains('/')) || (lower.starts_with('%') && lower.contains("%/")) {
            return true;
        }
        let bytes = path.as_bytes();
        // 바이트 비교만 한다 — `&path[1..3]` 처럼 문자열을 바이트 범위로 자르면, 그 앞에 여러
        // 바이트짜리 문자(한글 등)가 있을 때 글자 경계를 벗어나 패닉한다(실사용 결함 — 한글이
        // 섞인 명령에서 'end byte index N is not a char boundary').
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'/' || bytes[2] == b'.');
        let drive = drive || drive_relative(&path);
        let share = path.len() > 2 && path.starts_with("//") && bytes[2].is_ascii_alphanumeric();
        // `/c` 같은 cmd 스위치와 버리는 곳은 읽는 경로가 아니다.
        // `/api/users` 같은 검색어는 경로가 아니다 — 첫 마디가 실제로 있을 때만 경로로 본다.
        let rooted = path.starts_with('/')
            && path.len() > 3
            && path[1..]
                .split_once('/')
                .is_some_and(|(first, _)| cwd.join(format!("/{first}")).exists());
        let parent = path == ".." || path.starts_with("../") || path.contains("/../");
        if !(drive || share || rooted || parent) || path == "/dev/null" {
            return false;
        }
        let full = Path::new(piece.trim());
        !crate::workspace_guard::is_within_workspace(cwd, full)
            && !allowed.iter().any(|root| {
                let full = crate::tools::resolve(cwd, piece.trim());
                crate::workspace_guard::is_within_workspace(root, &full)
            })
    })
}

/// 파일 읽기 도구가 작업 폴더와 허용 폴더(`allowed`) 밖을 읽으려 하는가 (BUG-608).
pub fn reads_outside(input: &Value, cwd: &Path, allowed: &[PathBuf]) -> bool {
    // 읽기 도구의 경로 인자(`path` · `paths`)는 쓰기 도구와 같은 이름이다.
    write_targets_of(input).iter().any(|target| {
        if target.is_empty()
            || crate::workspace_guard::is_within_workspace(cwd, Path::new(target))
        {
            return false;
        }
        // 허용 폴더와는 절대 경로로 비교한다 — 상대 경로는 허용 폴더가 아니라 작업 폴더 기준이다.
        let full = crate::tools::resolve(cwd, target);
        let full = std::path::absolute(&full).unwrap_or(full);
        !allowed
            .iter()
            .any(|root| crate::workspace_guard::is_within_workspace(root, &full))
    })
}

// ---------------------------------------------------------------- bash 분류

/// bash 분류 결과.
#[derive(Debug, Clone)]
pub struct CriticalAction {
    pub critical: bool,
    pub lane: String,
    pub reason: String,
}

fn has_unquoted_redirection(stripped: &str) -> bool {
    let b = stripped.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'>' {
            // `->`, `=>` 는 리다이렉션이 아님
            if i > 0 && (b[i - 1] == b'-' || b[i - 1] == b'=') {
                continue;
            }
            // `>&2` / `>&1` 같은 파일 디스크립터 복제는 무시
            if b.get(i + 1) == Some(&b'&') {
                continue;
            }
            return true;
        }
    }
    false
}

/// bash 커맨드를 위험도로 분류한다.
///
/// lane: `safe` · `write` · `execute` · `critical` · `outside_workspace`
pub fn classify_command(command: &str) -> CriticalAction {
    classify_within(command, 0)
}

/// 시스템 파괴 · 포맷 · 부트로 보는 부분 문자열.
const CRITICAL_MARKERS: &[&str] = &[
    "rm -rf /", "rm -rf ~", "rm -rf $home", "rm -fr /", "rm -fr ~",
    "format c:", "format d:", "mkfs", "dd if=", ":(){", "shutdown", "reboot",
    "drop database", "drop table", "del /f /s /q c:\\", "rmdir /s /q c:\\",
    "del /", "rmdir /s",
];

fn classify_within(command: &str, depth: usize) -> CriticalAction {
    let mut top = classify_here(command);
    if top.critical || depth >= MAX_NESTING {
        return top;
    }
    let nested = crate::shell_parse::nested(command);
    let critical = |reason: &str| CriticalAction {
        critical: true,
        lane: "critical".into(),
        reason: reason.to_string(),
    };
    for script in nested.scripts() {
        let inner = classify_within(script, depth + 1);
        if inner.critical {
            return inner;
        }
    }
    for code in &nested.code {
        let lower = code.to_lowercase();
        if CRITICAL_MARKERS.iter().any(|d| lower.contains(d)) {
            return critical("시스템 파괴 · 포맷 · 부트 명령");
        }
    }
    if top.lane == "safe" && !(nested.shell.is_empty() && nested.code.is_empty()) {
        top.lane = "execute".into();
        top.reason = "스크립트 · 셸 실행".into();
    }
    top
}

fn classify_here(command: &str) -> CriticalAction {
    let cmd = command.to_lowercase();
    let stripped = strip_quoted_literals(command).to_lowercase();

    // critical — 시스템 파괴 · 포맷 · 부트.
    let crit_scan = if has_inline_code_runner(&stripped) {
        &cmd
    } else {
        &stripped
    };
    if CRITICAL_MARKERS.iter().any(|d| crit_scan.contains(d)) {
        return CriticalAction {
            critical: true,
            lane: "critical".into(),
            reason: "시스템 파괴 · 포맷 · 부트 명령".into(),
        };
    }

    // critical — 작업공간 밖 쓰기.
    const OUTSIDE: &[&str] = &[
        "rm -rf", "rm -fr", "del /f", "rmdir /s",
    ];
    if OUTSIDE.iter().any(|d| stripped.contains(d)) {
        return CriticalAction {
            critical: true,
            lane: "critical".into(),
            reason: "재귀 삭제 명령".into(),
        };
    }

    // execute — 셸 · 스크립트 실행 (`Invoke-Expression 'safe'` 는 제외).
    const EXECUTE: &[&str] = &[
        "powershell", "pwsh", "bash -c", "sh -c", "cmd /c",
        "node -e", "python -c", "python3 -c", "ruby -e",
    ];
    let has_iex = !is_benign_single_quoted_iex(command)
        && (stripped.contains("iex ") || stripped.contains("iex(") || stripped.contains("invoke-expression"));
    if has_iex || EXECUTE.iter().any(|d| stripped.contains(d)) {
        return CriticalAction {
            critical: false,
            lane: "execute".into(),
            reason: "스크립트 · 셸 실행".into(),
        };
    }

    // write — 파일 쓰기/복사/이동 (.NET IO, Copy-Item, sc/ac, 리다이렉션 포함, `R-05`).
    const WRITE: &[&str] = &[
        "set-content", "add-content", "out-file", "new-item",
        "copy-item", "move-item", "rename-item",
        "::writealltext", "::writeallbytes", "::writealllines", "::appendalltext",
        "::copy(", "::move(", "::create(", ".moveto(", ".copyto(", "streamwriter",
        "tee-object", "export-csv", "export-clixml", "-outfile", "start-transcript",
        "compress-archive", "expand-archive",
    ];
    const WRITE_WORDS: &[&str] = &[
        "cp", "mv", "copy", "move", "xcopy", "robocopy", "tee", "sc", "ac", "cpi", "mi", "rni",
    ];
    if has_unquoted_redirection(&stripped)
        || WRITE.iter().any(|d| stripped.contains(d))
        || command_words(&stripped).any(|(w, at_start)| at_start && WRITE_WORDS.contains(&w))
    {
        return CriticalAction {
            critical: false,
            lane: "write".into(),
            reason: "파일 쓰기".into(),
        };
    }

    CriticalAction {
        critical: false,
        lane: "safe".into(),
        reason: String::new(),
    }
}

// ---------------------------------------------------------------- 비대화형 환경

/// 비대화형 환경 감지 결과.
#[derive(Debug, Clone)]
pub struct NonInteractiveEnvironment {
    pub interactive: bool,
    pub signals: Vec<String>,
}

/// CI/CD · 비대화형 환경 감지 — 원본 `NonInteractiveEnvironment.ts` 의 신호 4종.
///
/// 신호: CI 환경변수, `CONNECT_NON_INTERACTIVE=1`, `CONNECT_BACKGROUND_WORKER=1`, **stdin 이 터미널이
/// 아님**, JSON 출력 모드. `stdin_is_tty`·`json_output` 은 호출자가 주입한다 (원본 `options`
/// 과 같은 규약 — 원본 시험이 값을 주입해 고정하는 자리다, QA BUG-003).
pub fn detect_non_interactive(stdin_is_tty: bool, json_output: bool) -> NonInteractiveEnvironment {
    let mut signals = Vec::new();
    for var in ["CI", "GITHUB_ACTIONS", "GITLAB_CI", "JENKINS_HOME", "TF_BUILD"] {
        if std::env::var(var).is_ok() {
            signals.push(var.to_string());
        }
    }
    if std::env::var("CONNECT_NON_INTERACTIVE").is_ok() {
        signals.push("CONNECT_NON_INTERACTIVE".into());
    }
    if std::env::var("CONNECT_BACKGROUND_WORKER").is_ok() {
        signals.push("CONNECT_BACKGROUND_WORKER".into());
    }
    if !stdin_is_tty {
        signals.push("no-tty".into());
    }
    if json_output {
        signals.push("json-output".into());
    }
    NonInteractiveEnvironment {
        interactive: signals.is_empty(),
        signals,
    }
}

// ---------------------------------------------------------------- 정책

/// 권한 판정.
#[derive(Debug, Clone, PartialEq)]
pub enum PolicyDecision {
    Allow,
    Deny,
    Ask,
}

/// 권한 정책 — 원본 `PermissionPolicy` 의 핵심.
pub struct PermissionPolicy {
    /// 권한 모드.
    pub permission_mode: crate::config::PermissionMode,
    /// 실행 모드.
    pub run_mode: crate::config::RunMode,
    /// 비대화형 환경.
    pub non_interactive: NonInteractiveEnvironment,
    /// `permissions.nonInteractive.defaultAction` — 원본 설치 기본값은 `auto` 다.
    pub default_action: String,
    /// `--interactive-control` (host-driven 일 때) — 원본 `pending`. 켜져 있으면
    /// **답을 받을 수 있는 자리**이므로 카드를 내고 기다린다 (Plan 137 D-3).
    pub interactive_control: bool,
    /// `--yes` 플래그 (`R-09`: non-critical · guarded 동작 승인, critical · readOnly 는 여전히 차단).
    pub yes: bool,
    /// 작업 폴더 밖이지만 묻지 않고 읽는 곳 (첨부 복사본 · 켜진 스킬 폴더 · `@` 로 가리킨 파일 등).
    /// "밖" 질문만 없앤다 — 비밀값 파일은 [`PermissionPolicy::secret_exempt`] 만 연다.
    pub read_roots: Vec<PathBuf>,
    /// 사용자가 요청에서 `@` 로 가리킨 파일.
    pub named_files: Vec<PathBuf>,
    /// `run.autoApprove` — 끄면 RUN 모드도 카드를 낸다.
    pub run_auto_approve: bool,
    /// `run.confirmCritical` — RUN 모드는 웹 요청 · MCP 도구도 묻는다. AUTO 는 묻지 않는다.
    pub run_confirm_critical: bool,
}

/// 웹이나 바깥 서버로 내용을 보내는 도구인가 (`run.confirmCritical` 이 묻는 대상).
fn sends_outside(tool_name: &str, spec_permission: &str) -> bool {
    matches!(spec_permission, "network" | "mcp")
        || matches!(
            crate::tools::normalize_tool_name(tool_name).as_str(),
            "web_search" | "web_fetch" | "image_generate" | "skill_mcp_call" | "skill_mcp_start"
        )
}

impl PermissionPolicy {
    /// 기존 호출자(시험 10곳 포함) 는 주입 없이 쓴다 — 원본도 주입 값이 없으면 interactive 다.
    pub fn new(
        permission_mode: crate::config::PermissionMode,
        run_mode: crate::config::RunMode,
    ) -> Self {
        PermissionPolicy {
            permission_mode,
            run_mode,
            non_interactive: detect_non_interactive(true, false),
            default_action: "auto".into(),
            interactive_control: false,
            yes: false,
            read_roots: Vec::new(),
            named_files: Vec::new(),
            run_auto_approve: true,
            run_confirm_critical: false,
        }
    }

    /// 런타임용 — 주입 규약은 원본 `detectNonInteractiveEnvironment(options)` 와 같다
    /// (감지 값과 설정 값을 호출자가 넘긴다 — QA BUG-003).
    pub fn new_with(
        permission_mode: crate::config::PermissionMode,
        run_mode: crate::config::RunMode,
        stdin_is_tty: bool,
        json_output: bool,
        default_action: &str,
        interactive_control: bool,
    ) -> Self {
        PermissionPolicy {
            permission_mode,
            run_mode,
            non_interactive: detect_non_interactive(stdin_is_tty, json_output),
            default_action: default_action.to_string(),
            interactive_control,
            yes: false,
            read_roots: Vec::new(),
            named_files: Vec::new(),
            run_auto_approve: true,
            run_confirm_critical: false,
        }
    }

    /// `--yes` 플래그 반영 (`R-09`).
    pub fn with_yes(mut self, yes: bool) -> Self {
        self.yes = yes;
        self
    }

    /// 묻지 않고 읽는 작업 폴더 밖 위치를 정한다.
    /// RUN 모드 설정(`run.autoApprove` · `run.confirmCritical`)을 읽는다.
    pub fn with_run_settings(mut self, settings: &crate::config::Settings) -> Self {
        self.run_auto_approve = settings.raw_bool("run.autoApprove", true);
        // plan/42 D-5: RUN 이 예전 AUTO 의 권한(네트워크 포함 무승인)을 기본으로 쓴다 — 확인을 원하면 `run.confirmCritical: true`.
        self.run_confirm_critical = settings.raw_bool("run.confirmCritical", false);
        // 사용자가 요청에서 `@` 로 가리킨 파일 (49차 BUG-018).
        self.named_files.extend(settings.user_named_files.iter().cloned());
        self.read_roots.extend(settings.user_named_files.iter().cloned());
        self
    }

    pub fn with_read_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.read_roots.extend(roots);
        self
    }

    /// 비밀값 파일을 묻지 않고 읽는 곳 — 사용자가 `@` 로 가리킨 파일과 이 작업 폴더의 첨부 복사본(사용자가 붙인 것).
    pub fn secret_exempt(&self, cwd: &Path) -> Vec<PathBuf> {
        let workspace = cwd.to_string_lossy();
        let mut out = self.named_files.clone();
        out.push(crate::session::attachments_dir(&workspace));
        out.push(crate::session::legacy_attachments_dir(&workspace));
        out
    }

    /// `run.confirmCritical` 때문에 물어야 하는 호출이면 그 사유.
    pub fn confirm_switch_reason(&self, tool_name: &str, spec_permission: &str) -> Option<&'static str> {
        (self.run_mode == crate::config::RunMode::Run
            && self.run_confirm_critical
            && !self.yes
            && self.permission_mode != crate::config::PermissionMode::DangerFullAccess
            && sends_outside(tool_name, spec_permission))
        .then(|| pick("웹 요청 · MCP 호출 확인(설정 run.confirmCritical)", "web request or MCP call (setting run.confirmCritical)"))
    }

    /// 도구 호출에 대한 판정.
    ///
    /// `spec_permission`: `read` · `write` · `execute` · `write-light` · `interactive` · `mcp`
    /// `input`: 도구 입력 JSON.
    /// `cwd`: 작업공간 루트.
    pub fn evaluate(
        &self,
        tool_name: &str,
        spec_permission: &str,
        input: &Value,
        cwd: &Path,
    ) -> PolicyDecision {
        let decision = self.evaluate_by_kind(spec_permission, input, cwd);
        // 49차 BUG-014: 스위치를 켠 RUN 은 웹 요청 · MCP 호출을 묻는다. 물을 곳이 없으면 거부한다.
        if decision == PolicyDecision::Allow && self.confirm_switch_reason(tool_name, spec_permission).is_some() {
            return if self.non_interactive.interactive || self.interactive_control {
                PolicyDecision::Ask
            } else {
                PolicyDecision::Deny
            };
        }
        decision
    }

    fn evaluate_by_kind(&self, spec_permission: &str, input: &Value, cwd: &Path) -> PolicyDecision {
        // ① internal 과 작업 폴더 안의 읽기는 allow. 밖이나 비밀값 파일을 읽는 것은 dangerFullAccess ·
        //    `--yes` 가 아니면 사람에게 묻고, 물을 곳이 없으면 거부한다 (BUG-608 · 49차 BUG-018).
        if spec_permission == "internal" {
            return PolicyDecision::Allow;
        }
        if spec_permission == "read" {
            // AUTO 는 작업공간 밖 읽기도 묻지 않는다 (plan/42 D-2 — 읽기 전용·계획 가드는 읽기 도구에 걸리지 않는다).
            let free = self.run_mode.grants_all_permissions()
                || self.permission_mode == crate::config::PermissionMode::DangerFullAccess
                || self.yes
                || (!reads_outside(input, cwd, &self.read_roots) && !tool_reads_secret(input, cwd, &self.secret_exempt(cwd)));
            return if free {
                PolicyDecision::Allow
            } else if self.non_interactive.interactive || self.interactive_control {
                PolicyDecision::Ask
            } else {
                PolicyDecision::Deny
            };
        }
        // ② interactive — 항상 ask(권한이 아니라 질문).
        if spec_permission == "interactive" {
            return PolicyDecision::Ask;
        }
        // ③ readOnly 모드 또는 plan 모드 — write/execute/mcp 는 deny, write-light 는 ask (BUG-010).
        if self.permission_mode == crate::config::PermissionMode::ReadOnly
            || self.run_mode == crate::config::RunMode::Plan
        {
            return match spec_permission {
                "write-light" => PolicyDecision::Ask,
                _ => PolicyDecision::Deny,
            };
        }
        // ③-1 AUTO — 모든 권한 허락 (plan/42 D-2·D-3·D-4): 읽기 전용·계획 가드(③)와 질문(②)을 지난 뒤에는
        //      삭제·민감 파일·작업공간 밖·위험 명령·네트워크·MCP 를 모두 카드 없이 허용한다.
        //      `exec_gate`(미승인 저장소 프로그램)는 이 정책 밖의 별도 경계라 그대로다 (D-5).
        if self.run_mode.grants_all_permissions() {
            return PolicyDecision::Allow;
        }
        // ③-2 MCP 도구 호출 — 사용자 결정(2026-12-16): MCP 서버는 설치할 때 이미 승인했으므로 호출마다 묻지 않는다.
        //      (readOnly · plan 의 거부는 위 ③ 이 먼저 처리한다.)
        if spec_permission == "mcp" && !crate::exec_trust::require_exec_approval() {
            return PolicyDecision::Allow;
        }
        // ④ critical 분류 — bash execute.
        let action = if spec_permission == "execute" {
            let cmd = input["command"].as_str().unwrap_or("");
            Some(classify_command(cmd))
        } else {
            None
        };
        let critical = action.as_ref().map(|a| a.critical).unwrap_or(false);
        // ⑤ 민감 쓰기 대상 — write/execute.
        let sensitive = matches!(spec_permission, "write" | "execute")
            && is_sensitive_write_target(input, cwd);
        // ⑥ RUN — non-critical · non-sensitive 는 allow. (AUTO 는 ③-1 에서 이미 모두 허용했다.)
        //    단, 삭제와 작업공간 밖 쓰기는 RUN 에서 묻는다 (QA BUG-007).
        //    (`--yes` 지정 시 critical/sensitive 가 아닌 guarded 동작은 자동 승인 — `R-09`).
        let guarded =
            confirmation_for(spec_permission, input, cwd, &self.read_roots, &self.secret_exempt(cwd)).is_some();
        // RUN 의 설정(plan/42): 기본은 예전 AUTO 와 같다(일반·네트워크 무승인). `run.confirmCritical: true` 면 네트워크 도구를,
        // `run.autoApprove: false` 면 일반 작업도 확인받는다. 모든 것을 묻지 않는 것은 AUTO(위 ③-1)다.
        let is_run = self.run_mode == crate::config::RunMode::Run;
        let run_asks = is_run && !self.run_auto_approve;
        if ((self.run_mode.skips_non_critical_cards() && !run_asks) || self.yes)
            && !critical
            && !sensitive
            && (!guarded || self.yes)
        {
            return PolicyDecision::Allow;
        }
        // ⑦ dangerFullAccess — critical 만 ask (전체 권한을 고른 사용자에게는 삭제를 묻지 않는다).
        if self.permission_mode == crate::config::PermissionMode::DangerFullAccess {
            if critical || sensitive {
                return PolicyDecision::Ask;
            }
            return PolicyDecision::Allow;
        }
        // ⑧ 비대화형 — 원본 `CliPermissionPrompter`: critical/sensitive 는 genuine approval 이 없어
        // 거부, guarded(삭제·작업공간 밖)는 `--yes` 시 승인 · 미지정 시 거부, 일반은 `--yes`/`auto` 면 승인 (`R-09`).
        if !self.non_interactive.interactive {
            // 조종 채널이 켜져 있으면 사람이 답을 받을 수 있다 — 원본은 여기서 카드를 낸다
            // (Plan 137 D-3). 꺼져 있을 때만 기본값(deny · auto · fail-fast) 으로 결정한다.
            if self.interactive_control {
                return PolicyDecision::Ask;
            }
            if critical || sensitive {
                return PolicyDecision::Deny;
            }
            if guarded {
                return if self.yes {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny
                };
            }
            if self.yes {
                return PolicyDecision::Allow;
            }
            return match self.default_action.as_str() {
                "auto" => PolicyDecision::Allow,
                _ => PolicyDecision::Deny,
            };
        }
        // ⑨ 그 외 — ask.
        PolicyDecision::Ask
    }
}

// ---------------------------------------------------------------- 프롬프터

/// 권한 프롬프터 — 원본 `PermissionPrompter`.
/// `Ask` 판정 시 **카드 페이로드**를 구성한다(웹뷰 `permission-request` 이벤트 본문).
/// 실제 대기(조종 파일 폴링 · 터미널 stdin)은 `agent.rs::check_permission` 이 배선한다.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionPrompter;

impl PermissionPrompter {
    /// 카드 페이로드 — `requestId` · 도구 · 이유 · critical.
    pub fn card_payload(
        request_id: &str,
        tool: &str,
        input: &Value,
        critical: bool,
    ) -> Value {
        let reason = format!("{tool} {input}");
        Value::Object({
            let mut m = serde_json::Map::new();
            m.insert("type".into(), Value::String("permission-request".into()));
            m.insert("requestId".into(), Value::String(request_id.into()));
            m.insert("tool".into(), Value::String(tool.into()));
            m.insert("reason".into(), Value::String(reason));
            m.insert("input".into(), input.clone());
            m.insert("critical".into(), Value::Bool(critical));
            m
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_cmdlets_mirroring_copies_and_index_checkouts_count_as_deletion() {
        for c in [
            "& 'Remove-Item' victim.txt",
            ". 'Remove-Item' victim.txt",
            r#"& "Remove-Item" -Recurse -Force .\keep"#,
            r#"& 'Microsoft.PowerShell.Management\Remove-Item' x"#,
            "& 'Clear-Content' notes.txt",
            "x.exe; & 'Clear-RecycleBin' -Force",
            "robocopy emptydir . /MIR",
            "robocopy emptydir . /purge /E",
            r#"& "C:\Windows\System32\robocopy.exe" a b /MOVE"#,
            "robocopy.exe a b /MOV",
            r#"cmd /c "robocopy emptydir . /MIR""#,
            "Start-Process robocopy -ArgumentList 'emptydir . /MIR' -Wait",
            "git read-tree --reset -u HEAD",
            "git checkout-index -f -a",
        ] {
            assert!(is_delete_command(c), "{c}");
        }
        for c in [
            "robocopy src backup /E",
            "robocopy src backup /XD node_modules",
            r#"Write-Output "robocopy a b /MIR""#,
            "Select-String -Path *.txt -Pattern 'Remove-Item'",
            "$name = 'Remove-Item'",
            "git read-tree HEAD",
            "git checkout-index --stdin",
        ] {
            assert!(!is_delete_command(c), "{c}");
        }
    }

    #[test]
    fn force_or_delete_push_is_a_delete_command() {
        // 13차 QA BUG-104: 원격 기록을 덮어쓰거나 지우는 push 가 전혀 확인되지 않았다.
        for c in [
            "git push --force origin main",
            "git push -f origin main",
            "git push --force-with-lease origin main",
            "git push origin +main",
            "git push origin :old-branch",
            "git push --delete origin old-branch",
            "git push -fu origin main",
        ] {
            assert!(is_delete_command(c), "{c}");
        }
        for c in ["git push", "git push origin main", "git push -u origin main", "git push --tags"] {
            assert!(!is_delete_command(c), "{c}");
        }
    }

    #[test]
    fn delete_commands_are_recognized() {
        for c in ["rm a.txt", "Remove-Item notes.txt", "del a.txt", "cd x; rm -r y", "ls | xargs rm",
                  "cmd /c del a.txt", "git clean -fd", "python -c \"import os; os.remove('a')\"", "rd /s tmp"] {
            assert!(is_delete_command(c), "{c}");
        }
        for c in ["echo hi > a.txt", "cargo fmt", "grep rm file.txt", "echo del", "ls", "git status", "npm run format"] {
            assert!(!is_delete_command(c), "{c}");
        }
    }

    /// TOOL-04: 다른 명령을 거쳐 지우는 형태도 삭제로 묻는다.
    #[test]
    fn tool04_indirect_deletes_require_confirmation() {
        for command in [
            "find . -delete",
            "find build -type f -name '*.o' -delete",
            r"find . -name '*.tmp' -exec rm {} \;",
            r"find . -execdir rm -f {} +",
            "sudo find /var/tmp -mtime +7 -delete",
            "find . -print0 | xargs -0 rm",
            "git ls-files -o | xargs -0 -r rm -f",
            "cat list.txt | xargs -n 1 rm",
            "ls | xargs -d '\\n' sudo rm",
            "ls | xargs -I{} rm {}",
            "ls | xargs -I {} rm -rf {}",
            "git branch --merged | xargs -n 1 git branch -D",
            "git ls-files -m | xargs -r git checkout --",
            r"find . -name .git -prune -execdir git clean -fd \;",
            r#"forfiles /p logs /m *.log /d -30 /c "cmd /c del @path""#,
            r#"cmd /c forfiles /p logs /c "cmd /c rd /s /q @path""#,
            "Get-ChildItem *.log | ForEach-Object Delete",
            "gci tmp | % Delete",
            "gci tmp | ForEach-Object -MemberName Delete",
            "npx rimraf dist",
            "npx -y rimraf node_modules",
            "pnpm exec rimraf dist",
            "yarn rimraf build",
            "rimraf dist",
            "bash -c 'A=1 rm -rf build'",
            "env A=1 B=2 rm -rf build",
            r#"bash -c "eval 'rm -rf build'""#,
            r#"Write-Output "removed $(rm -v a.txt)""#,
            r#""$(if ($old) { Remove-Item a.txt })""#,
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
        }
        // PowerShell 5.1 이 넘기면서 안쪽 따옴표가 사라져, 찾을 글 속의 `|` · `;` 뒤가 명령이 된다.
        if cfg!(windows) {
            for command in [
                r#"bash -c 'grep -E "cp|rm" a.txt'"#,
                r#"bash -c "grep -E ""cp|rm"" a.txt""#,
                r#"bash -c 'git commit -m "don''t keep it; rm -rf old"'"#,
                // 여러 줄 글 속의 작은따옴표 하나가 뒤의 삭제를 가리지 않는다.
                "@'\ndon't panic\n'@ | Set-Content a.txt; Remove-Item b.txt",
                "cmd --% /c echo it's done & rd /s /q build",
                r#"powershell -NoProfile -Command 'Select-String "cp|del" a.txt'"#,
                r#"powershell -Command 'Write-Output "done; Remove-Item a.txt"'"#,
            ] {
                assert!(is_delete_command(command), "must be a delete: {command}");
            }
        }
    }

    /// T2: `find` 의 `\( … \)` · `{}` · `\;` 는 토크나이저가 거기서 명령을 잘라도 삭제로 알아본다.
    #[test]
    fn t2_find_punctuation_does_not_hide_a_delete() {
        for command in [
            r"find . \( -name '*.o' -o -name '*.tmp' \) -delete",
            r"find . \( -name a \) -exec rm {} \;",
            r"find . -type f \( -name '*.log' -o -name '*.bak' \) -exec rm -f {} +",
            r#"bash -c "find . \( -name a \) -delete""#,
            r"find . -type f -exec grep -q foo {} \; -delete",
            r"find . -name '*.tmp' -exec echo {} \; -exec rm {} \;",
            r"find . -exec ls {} + -delete",
            r"find . -name '*.orig' -exec git checkout -- {} \;",
            "find . -type f \\\n  -name '*.log' \\\n  -delete",
            "find . -type f \\\r\n  -exec rm {} \\;",
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
        }
        for command in [
            r"find . \( -name a \) -print",
            r"find . \( -name '*.o' -o -name '-delete' \) -print",
            r"find . -exec echo {} \; -exec cat {} \;",
            r"find . -type f -exec grep -l foo {} \; -print",
            r"find . -name .git -execdir git checkout main \;",
            r"find . -name .git -execdir git checkout main \; -print",
            r#"bash -c "find . -name .git -execdir git checkout main \;""#,
        ] {
            assert!(!is_delete_command(command), "must not be a delete: {command}");
        }
    }

    /// T2: 반복문·조건문의 예약어 뒤도 명령 자리다.
    #[test]
    fn t2_deletes_inside_loops_and_conditions_ask() {
        for command in [
            r#"for f in *.tmp; do rm "$f"; done"#,
            r#"while read -r f; do rm -f "$f"; done < list.txt"#,
            "if [ -d build ]; then rm -rf build; fi",
            "if [ -d build ]; then echo hi; else rm -rf out; fi",
            "if ! rm x; then echo failed; fi",
            "for d in a b; do git -C $d reset --hard; done",
            r#"cmd /c "if exist build rmdir /s /q build""#,
            r#"cmd /c "if not exist keep.txt del a.txt""#,
            r#"cmd /c "for /d %i in (build*) do rmdir /s /q %i""#,
            r#"cmd /c "for %i in (*.tmp) do @del %i""#,
            // cmd 의 조건은 공백 든 경로여도, 겹쳐 있어도 그 뒤가 명령이다.
            r#"cmd /c if exist "my dir" rd /s /q "my dir""#,
            r#"cmd /c "if exist a if exist b del b""#,
            r#"cmd /c "if exist node_modules npx rimraf node_modules""#,
            r#"cmd /c "if exist src robocopy src dst /MIR""#,
            r#"cmd /c "if exist .git git reset --hard""#,
            r#"cmd /c "if %ERRORLEVEL% neq 0 del a.txt""#,
            r#"cmd /c 'if /i not "%X%"=="1" del a.txt'"#,
            // 안쪽 따옴표를 겹쳐 쓰지 않은 줄도 cmd 는 끝까지 실행한다.
            r#"cmd /c "if exist "my dir" rd /s /q "my dir"""#,
            r#"cmd /c "mkdir "new dir" & rd /s /q build""#,
            r#"cmd /c "cd "my dir" && git reset --hard""#,
            r#"cmd /c '"rd /s /q build"'"#,
            r#"cmd /c "echo it's done & rd /s /q build""#,
            r#"cmd /c"mkdir "new dir" & rd /s /q build""#,
            // cmd 가 시작한 프로그램은 작은따옴표와 `^&` 를 제 규칙대로 읽는다.
            r#"cmd /c "bash -c 'git reset --hard'""#,
            r#"cmd /c "cmd /c echo one ^& rd /s /q build""#,
            r#"cmd /c "start /b cmd /c timeout 2 ^& rd /s /q build""#,
            r#"cmd /c "echo one ^& rd /s /q build | more""#,
            r#"cmd /c "powershell -NoProfile -Command Get-Date; Remove-Item a.txt""#,
            r#"cmd /c 'python -c "import os; os.system(''rd /s /q build'')"'"#,
            r#"cmd /c "C:\Program Files\Git\bin\git.exe" reset --hard"#,
            r#"cmd /c schtasks /create /tn clean /sc once /st 23:59 /tr "cmd /c rd /s /q build""#,
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
        }
        // PowerShell 만 `""` 를 따옴표 글자로 읽는다.
        if cfg!(windows) {
            for command in [
                r#"cmd /c "if exist ""my dir"" rd /s /q ""my dir""""#,
                r#"cmd /c "forfiles /p logs /m *.log /d -30 /c ""cmd /c del @path""""#,
            ] {
                assert!(is_delete_command(command), "must be a delete: {command}");
            }
        }
        for command in [
            r#"for f in *.rs; do wc -l "$f"; done"#,
            "if [ -f rm ]; then echo rm; fi",
            r#"cmd /c "if exist build echo del""#,
            r#"cmd /c "if not exist rd mkdir rd""#,
            r#"cmd /c if exist "del me" type "del me""#,
            r#"cmd /c echo "a & rd /s /q b""#,
            r#"cmd /c "echo a ^& rd /s /q b""#,
            r#"forfiles /p logs /c "cmd /c echo @path""#,
            r#"cmd /c "if %A%==del echo x""#,
            r#"cmd /c "if exist .git git status""#,
            r#"cmd /c "git commit -m 'tidy; del old files'""#,
            r#"cmd /c 'powershell -Command "Select-String ''cp|del'' a.txt"'"#,
            "while read -r f; do git -C $f status; done",
            "do { Get-Date } while ($false)",
            "if ($a) { Get-Item x } else { Get-Item y }",
        ] {
            assert!(!is_delete_command(command), "must not be a delete: {command}");
        }
    }

    #[test]
    fn tool04_look_alikes_do_not_ask() {
        for command in [
            "find . -name '*.rs'",
            "find . -name delete",
            "find . -name '-delete'",
            r"find . -type f -exec grep -l foo {} \;",
            "find . -print0 | xargs -0 grep rm",
            "cat names | xargs -n 1 echo rm",
            "git branch | xargs -n 1 git log -1",
            r"find . -name '*.rs' -exec git log -1 {} \;",
            "ls | xargs -I{} cp {} backup/",
            "docker ps -aq | xargs -I{} docker rm {}",
            "docker ps -aq | xargs -I {} docker rm {}",
            "Get-ChildItem | ForEach-Object Name",
            "Get-ChildItem | ForEach-Object { $_.Name }",
            "npx tsc --noEmit",
            "npm install rimraf",
            "Write-Output \"find . -delete\"",
            "git commit -m 'xargs -0 rm'",
            r#"grep -E "cp|rm" a.txt"#,
            r#"bash -c "grep -E 'cp|rm' a.txt""#,
            r#"powershell -NoProfile -Command "Select-String 'cp|del' a.txt""#,
            "bash -c 'CI=1 npm test'",
            "bash -c 'A=rm; echo $A'",
            "make CC=gcc rm",
            r#"bash -c "eval 'echo rm'""#,
            r#"Write-Output "found $($a.Count) del $($b.Count)""#,
            r#"Get-ChildItem | ForEach-Object { "$($_.Name) (rm) $(Get-Date)" }"#,
            "git commit -m 'docs: describe $(RM) in the Makefile'",
            r#"bash -c 'grep -rn "rmtree" src'"#,
            r#"powershell -NoProfile -Command 'Get-ChildItem -Filter "*.ps1" | Select-String "Remove-Item"'"#,
        ] {
            assert!(!is_delete_command(command), "must not be a delete: {command}");
        }
        // 찾을 글이나 파일에 적을 글 속의 낱말로는 묻지 않는다.
        for command in [
            r#"bash -lc 'docker logs app 2>&1 | grep "shutdown"'"#,
            r#"powershell -NoProfile -Command 'git log --oneline --grep="reboot"'"#,
            r#"bash -c 'grep -rn "iex" .'"#,
        ] {
            assert!(!classify_command(command).critical && !obfuscated_within(command, 0), "{command}");
        }
        if cfg!(windows) {
            for command in [
                "@'\nclean:\n\t$(RM) *.o\n'@ | Set-Content Makefile",
                "@'\nname=$(echo \"$1\" | cut -d'(' -f1)\nrm -f \"$name.tmp\"\n'@ | Set-Content run.sh",
                "@'\n# don't push\nif ! git diff --quiet; then git reset --hard HEAD; fi\n'@ | Set-Content run.sh",
            ] {
                assert!(!is_delete_command(command), "must not be a delete: {command}");
            }
        }
    }

    /// `cmd /c` 줄의 경로는 cmd 가 읽는 대로 본다 — 안쪽 따옴표 뒤의 명령이 가리키는 밖의 경로를 놓치지 않고, 이름에
    /// 공백이 있는 작업 폴더는 쪼개진 조각 때문에 밖으로 보지 않는다.
    #[test]
    fn paths_in_cmd_scripts_are_seen_the_way_cmd_sees_them() {
        let dir = std::env::temp_dir().join(format!("connect perm space {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("my dir")).unwrap();
        let file = dir.join("my dir").join("a.txt");
        for command in [
            format!(r#"cmd /c "cd "{}" && npm run build""#, dir.display()),
            format!(r#"cmd /c "type "{}" & echo done""#, file.display()),
            format!(r#"cmd /c type "{}""#, file.display()),
            format!(r#"cmd /c 'powershell -Command "Get-Content ''{}''"'"#, file.display()),
            // 안쪽 따옴표가 사라져 경로가 쪼개지는 줄도 밖으로 보지 않는다(실행하면 실패할 뿐이다).
            format!(r#"bash -c 'cd "{}" && npm test'"#, dir.display()),
            format!(r#"powershell -Command '$p = "{}"; Set-Content $p ok'"#, file.display()),
        ] {
            assert!(!shell_reads_outside(&command, &dir, &[]), "{command}");
            assert!(!bash_touches_outside(&command, &dir), "{command}");
        }
        assert!(shell_reads_outside(r#"cmd /c "cd "my dir" & type ../../outside.txt""#, &dir, &[]));
        if cfg!(windows) {
            assert!(bash_touches_outside(r#"robocopy src """C:\Users\Public\my dir""" /e"#, &dir));
            assert!(shell_reads_outside(r#"git clone """C:\Users\Public\my dir""" copy"#, &dir, &[]));
            assert!(shell_reads_outside(r#"npm --prefix="""C:\Users\Public\my dir""" ls"#, &dir, &[]));
            assert!(is_delete_command(r#"git push """--force""""#));
            assert!(is_delete_command(r#"robocopy emptydir . """/MIR""""#));
        }
        // 따옴표로 감싼 프로그램으로 시작하는 줄은 경로가 아니다.
        let tools = r#"cmd /c '"C:\Program Files\Microsoft Visual Studio\vcvars64.bat" && cl /c a.c'"#;
        assert!(!shell_reads_outside(tools, &dir, &[]) && !bash_touches_outside(tools, &dir));
        assert!(bash_touches_outside(r#"cmd /c "mkdir "new dir" & copy a.txt ../outside.txt""#, &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-02 — 따옴표 · 플래그 사이에 숨은 중첩 셸의 삭제도 AUTO 에서 묻는다.
    #[test]
    fn n02_nested_shell_deletes_require_confirmation() {
        let dir = std::env::temp_dir().join(format!("connect-perm-n02-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for command in [
            r#"cmd /c "del victim.txt""#,
            r#"cmd.exe /C "erase victim.txt""#,
            r#"cmd /d /s /c "del victim.txt""#,
            r#"powershell -NoProfile -Command "Remove-Item victim.txt""#,
            r#"powershell -NoProfile -Command 'Remove-Item victim.txt'"#,
            r#"pwsh -NoProfile -Command "Remove-Item victim.txt""#,
            r#"powershell.exe -NoProfile /c "Remove-Item victim.txt""#,
            r#"powershell -NoProfile "Remove-Item victim.txt""#,
            r#"powershell -NoProfile -Command "del victim.txt""#,
            r#"powershell -ExecutionPolicy Bypass -Command "rm victim.txt""#,
            r#"& "C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -c "del victim.txt""#,
            r#"bash -c "rm victim.txt""#,
            r#"bash -lc 'cd sub && rm victim.txt'"#,
            r#"powershell -NoProfile -Command "git reset --hard""#,
            r#"Start-Process cmd -ArgumentList '/c del victim.txt' -Wait"#,
            r#"Invoke-Command -ScriptBlock ([scriptblock]::Create('Remove-Item victim.txt'))"#,
            r#"cmd /c "powershell -NoProfile -Command ""del victim.txt""""#,
            r#"python -X utf8 -c "import os; os.remove('victim.txt')""#,
            r#"python -c "import os; os.system('del victim.txt')""#,
            r#"python -c "import subprocess; subprocess.run(['cmd','/c','del','victim.txt'])""#,
            r#"$c = 'Remove-Item'; & $c victim.txt"#,
            r#"if (Test-Path a) { del victim.txt }"#,
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
            let input = serde_json::json!({ "command": command });
            assert!(confirmation_reason("execute", &input, &dir).is_some(), "{command}");
        }
        // 중첩 안의 작업공간 밖 쓰기 · 내용을 볼 수 없는 실행.
        for command in [
            r#"cmd.exe /C "copy a.txt ..\outside.txt""#,
            r#"powershell -NoProfile -Command "Set-Content ..\outside.txt x""#,
            r#"'x' | Tee-Object ..\outside.txt"#,
            r#"$rows | Export-Csv ..\outside.csv -Force"#,
            r#"Invoke-WebRequest http://127.0.0.1/x -OutFile ..\outside.bin"#,
            r#"powershell -NoProfile -e cgBtAA=="#,
            r#"Get-Content script.ps1 | powershell -NoProfile"#,
        ] {
            let input = serde_json::json!({ "command": command });
            assert!(confirmation_reason("execute", &input, &dir).is_some(), "must ask: {command}");
        }
        assert!(classify_command(r#"cmd.exe /C "rmdir /s /q build""#).critical);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R-10 · N-02 — 글자일 뿐인 낱말과 무해한 중첩 실행은 묻지 않는다.
    #[test]
    fn n02_harmless_commands_do_not_ask() {
        let dir = std::env::temp_dir().join(format!("connect-perm-n02f-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for command in [
            "git status",
            "git restore --staged a.txt",
            "git checkout -b feature-x",
            r#"git commit -m "bash -c rm; git reset --hard""#,
            r#"Write-Output "cmd /c del a.txt""#,
            r#"Write-Output "call .delete( later""#,
            r#"Select-String -Path *.txt -Pattern 'Remove-Item'"#,
            "echo 'how to use rm -r safely'",
            "Get-Process powershell",
            r#"powershell -NoProfile -Command "Get-Date""#,
            r#"cmd /c "echo del""#,
            r#"bash -c "echo hi""#,
            r#"python -c "x = 1; del x""#,
            r#"python -c "print('rm is a command')""#,
            r#"python -c "d={'a':1}; d.pop('a'); print(d)""#,
            r#"python -m pytest -c pytest.ini"#,
            r#"node -e "console.log('ok')""#,
            "$py = 'python'; & $py --version",
            r#"& "git" status"#,
            "Invoke-Expression 'Get-Date'",
            "$x = 'a'; Write-Output $x",
            "$files = Get-ChildItem; $files.Count",
            "Get-ChildItem | Where-Object { $_.Name -like '*.txt' } | Measure-Object",
            r"Move-Item a.txt sub\a.txt",
            "@{ del = 1 }",
        ] {
            let input = serde_json::json!({ "command": command });
            assert_eq!(confirmation_reason("execute", &input, &dir), None, "must not ask: {command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 셸은 주석과 여러 줄 글 속의 `'` 를 따옴표로 읽지 않는다. 따옴표로 읽으면 그 뒤의 삭제가 글자로 보여 RUN 모드가 묻지 않고 실행한다.
    #[cfg(windows)]
    #[test]
    fn an_apostrophe_in_a_comment_or_multi_line_text_does_not_hide_a_delete() {
        for command in [
            "# Let's clean the build folder\nRemove-Item -Recurse -Force build",
            "Get-ChildItem # what's here\r\nRemove-Item a.txt",
            "<# don't keep it #>\nRemove-Item a.txt",
            "if ($true) { # it's old\n  Remove-Item a.txt\n}",
            "bash -lc \"# don't stop\nrm -rf dist\"",
            "bash -c @'\necho don\\'t\nrm a.txt\n'@",
            "@'\n# it's old\nrm a.txt\n'@ | bash",
            "@'\nimport os\n# don't\nos.system('del a.txt')\n'@ | python -",
            "powershell -NoProfile -Command @'\nWrite-Output it`'s\nRemove-Item a.txt\n'@",
            "$note = @'\nit's a note\n'@\nRemove-Item a.txt",
            "cmd /c --% echo it's\nRemove-Item a.txt",
            "cmd /c --% rd /s /q build",
            "Write-Output “it's”\nRemove-Item a.txt",
            "\"x $(Write-Output \"it's\")\"; Remove-Item a.txt",
            "@\"\nbuilt: $(Remove-Item -Recurse dist)\n\"@ | Set-Content log.txt",
            "$x = [xml]@'\n<a>it's</a>\n'@\nRemove-Item a.txt",
            "bash -euo pipefail -c 'rm -rf dist'",
            "@'\nrm -rf dist\n'@ | bash -s -- a",
            "bash -login -c 'rm -rf dist'",
            "git commit -m @'\nfix: don’t crash\n'@\n[IO.File]::Delete('x')",
            "\"x $(Write-Output @\"\nsay “hi\n\"@; rm x) y\"",
            // 둥근 따옴표는 글을 받는 bash·node 에게는 글자다.
            "bash -c @'\necho don’t\nrm -rf dist\n'@",
            "bash -lc @\"\necho “done\nrm -rf dist\n\"@",
            "@'\necho don’t\nrm -rf dist\n'@ | wsl bash",
            "node -e @\"\n// “a\nrequire('child_process').execSync('rm -rf dist')\n\"@",
            "bash -c 'echo don’’t; rm -rf dist'",
        ] {
            assert!(is_delete_command(command), "must ask: {command}");
        }
        for command in ["shutdown /s", "rm -rf dist"] {
            for command in [format!("git commit -m @'\nfix: don’t crash\n'@\n{command}"), format!("bash -c @'\necho don’t\n{command}\n'@")] {
                assert!(classify_command(&command).critical, "critical: {command}");
            }
        }
        let cwd = std::env::temp_dir();
        for command in [
            "# Remove-Item a.txt\nGet-ChildItem",
            "Get-ChildItem # then rm -rf build",
            "@'\nrm -rf build\ndon't\n'@ | Set-Content run.sh",
            "@'\n#!/bin/sh\ncommand -v node >/dev/null || cat ../a.txt\n'@ | Set-Content run.sh",
            "bash -lc 'echo \\\"cp|rm a.txt\\\"'",
            "bash -lc 'cargo test \\\"graceful_shutdown\\\"'",
            "powershell -NoProfile -Command \"Get-Content a.log | Select-String `\"shutdown`\"\"",
            "& $env:ComSpec /c echo hi",
            "PIN_FILE=\"../ci/a.toml\"",
            "Get-Content app.log | Select-String \"shutdown\" | findstr node",
            "rg -n \"rmtree\" . | Select-String python",
            "git commit -m @'\nDon’t run shutdown /s\n'@",
            "git commit -m 'Don’’t run shutdown /s'",
            "bash -c @'\necho “don’t” run rm\n'@",
        ] {
            let input = serde_json::json!({ "command": command });
            assert_eq!(confirmation_reason("execute", &input, &cwd), None, "must not ask: {command}");
            assert!(!classify_command(command).critical, "not critical: {command}");
        }
    }

    #[test]
    fn run_mode_asks_for_delete_and_outside_writes_only() {
        let dir = std::env::temp_dir().join(format!("connect-perm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = std::env::temp_dir().join("connect-outside.txt");
        let policy = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        );
        let eval = |spec: &str, input: Value| policy.evaluate("t", spec, &input, &dir);
        // 평소 동작은 그대로 통과.
        assert_eq!(eval("execute", serde_json::json!({ "command": "echo hi > a.txt" })), PolicyDecision::Allow);
        assert_eq!(eval("write", serde_json::json!({ "path": "src/a.txt" })), PolicyDecision::Allow);
        // 삭제 · 작업공간 밖은 통과시키지 않는다 (사람이 있으면 ask, 없으면 deny).
        for (spec, input) in [
            ("execute", serde_json::json!({ "command": "Remove-Item notes.txt" })),
            ("write", serde_json::json!({ "path": outside.to_string_lossy() })),
            ("write", serde_json::json!({ "path": "../escape.txt" })),
            ("execute", serde_json::json!({ "command": format!("echo x > {}", outside.display()) })),
        ] {
            assert_ne!(eval(spec, input.clone()), PolicyDecision::Allow, "{input}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sensitive_git() {
        assert!(is_sensitive_relative_path(".git/config", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path(".git", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path(".github/workflows/ci.yml", SensitivePathOptions::default()));
    }

    #[test]
    fn sensitive_env() {
        assert!(is_sensitive_relative_path(".env", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path(".env.local", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path(".env.example", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path(".env.sample", SensitivePathOptions::default()));
    }

    #[test]
    fn sensitive_key_files() {
        assert!(is_sensitive_relative_path("keys/id_rsa", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("id_ed25519", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/server.pem", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/key.key", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/cert.p12", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/cert.pfx", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path("src/main.rs", SensitivePathOptions::default()));
    }

    #[test]
    fn sensitive_case_insensitive() {
        assert!(is_sensitive_relative_path(".ENV", SensitivePathOptions { case_insensitive: true, ..Default::default() }));
        assert!(is_sensitive_relative_path("KEYS/ID_RSA", SensitivePathOptions { case_insensitive: true, ..Default::default() }));
        assert!(!is_sensitive_relative_path(".ENV", SensitivePathOptions::default()));
    }

    #[test]
    fn write_targets_of_patch() {
        let input = serde_json::json!({
            "patch": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n"
        });
        let targets = write_targets_of(&input);
        assert!(targets.contains(&"src/main.rs".to_string()));
    }

    #[test]
    fn write_targets_of_path() {
        let input = serde_json::json!({ "path": ".env" });
        let targets = write_targets_of(&input);
        assert_eq!(targets, vec![".env".to_string()]);
    }

    #[test]
    fn is_sensitive_write_target_env() {
        let input = serde_json::json!({ "path": ".env" });
        assert!(is_sensitive_write_target(&input, Path::new("/tmp")));
    }

    /// N-5: 사용자 폴더의 상태 파일은 파일 도구로 쓰려 하면 민감 경로다. 작업 폴더의 같은 이름 파일은 아니다.
    #[test]
    fn user_folder_state_files_are_sensitive_but_same_names_in_the_workspace_are_not() {
        let ws = std::env::temp_dir().join(format!("connect-n5-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&ws).unwrap();
        let state_dir = crate::storage::root(&ws);
        std::fs::create_dir_all(&state_dir).unwrap();
        for name in ["trust.json", "exec-trust.json", "agents_config.json", "hooks.json", "secrets.json", "config.json", "notepad.json", "memory/project.json", "mcp-tools/0a1b.json"] {
            let target = state_dir.join(name);
            assert!(
                is_sensitive_write_target(&serde_json::json!({ "path": target.to_string_lossy() }), &ws),
                "{name} in the user folder must be protected"
            );
        }
        // 작업 폴더의 일반 파일 · 같은 이름이라도 작업 폴더 안의 것은 그대로 통과.
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": "config.json" }), &ws));
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": "src/trust.json" }), &ws));
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": "mcp-tools/list.json" }), &ws));
        // 사용자 폴더의 스킬 · 노트 같은 파일은 막지 않는다.
        let skill = state_dir.join("skills").join("a").join("SKILL.md");
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": skill.to_string_lossy() }), &ws));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    /// plan/36 N-05: NTFS 는 `파일::$DATA` 와 `폴더::$INDEX_ALLOCATION` 으로도, 끝의 점·공백을 붙여도 같은 것을 연다.
    #[cfg(windows)]
    #[test]
    fn windows_alternate_spellings_of_a_sensitive_path_are_still_sensitive() {
        let ws = std::env::temp_dir().join(format!("connect-ads-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::write(ws.join(".env"), "K=1").unwrap();
        std::fs::write(ws.join(".git").join("config"), "x").unwrap();
        let hit = |p: &str| is_sensitive_write_target(&serde_json::json!({ "path": p }), &ws);
        let abs_ads = format!("{}::$DATA", ws.join(".env").display());
        let mut missed = Vec::new();
        for p in [".env::$DATA", ".env:other", ".env.", ".env ", ".git::$INDEX_ALLOCATION/config", ".git./config", "new.pem::$DATA", "id_rsa::$DATA", abs_ads.as_str()] {
            if !hit(p) {
                missed.push(p.to_string());
            }
        }
        assert!(missed.is_empty(), "missed: {missed:?}");
        assert!(!hit("src/main.rs") && !hit("src/main.rs::$DATA"));
        assert_eq!(without_stream_names(r"\\?\C:\a\id_rsa::$DATA"), r"\\?\C:\a\id_rsa");
        assert_eq!(without_stream_names("C:id_rsa:s"), "C:id_rsa");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn is_sensitive_write_target_normal() {
        let input = serde_json::json!({ "path": "src/main.rs" });
        assert!(!is_sensitive_write_target(&input, Path::new("/tmp")));
    }

    #[test]
    fn classify_critical_rm_rf() {
        let a = classify_command("rm -rf /");
        assert!(a.critical);
        assert_eq!(a.lane, "critical");
    }

    #[test]
    fn classify_critical_format() {
        let a = classify_command("format c:");
        assert!(a.critical);
    }

    #[test]
    fn classify_execute() {
        let a = classify_command("powershell -Command 'Get-Process'");
        assert!(!a.critical);
        assert_eq!(a.lane, "execute");
    }

    #[test]
    fn classify_safe() {
        let a = classify_command("ls -la");
        assert!(!a.critical);
        assert_eq!(a.lane, "safe");
    }

    #[test]
    fn policy_read_always_allow() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::ReadOnly,
            crate::config::RunMode::Auto,
        );
        assert_eq!(p.evaluate("read_file", "read", &serde_json::json!({}), Path::new("/tmp")), PolicyDecision::Allow);
    }

    #[test]
    fn reading_outside_the_workspace_needs_approval() {
        use crate::config::{PermissionMode, RunMode};
        let root = std::env::temp_dir().join(format!("connect-perm-read-{}", uuid::Uuid::new_v4()));
        let (ws, allowed) = (root.join("ws"), root.join("skill"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&allowed).unwrap();
        let read = |policy: &PermissionPolicy, path: &str| {
            policy.evaluate("read_file", "read", &serde_json::json!({ "path": path }), &ws)
        };
        let outside = "../secret.txt";
        for mode in [PermissionMode::WorkspaceWrite, PermissionMode::ReadOnly] {
            let policy = PermissionPolicy::new(mode, RunMode::Run);
            assert_eq!(read(&policy, "notes.txt"), PolicyDecision::Allow);
            assert_eq!(read(&policy, "not/yet/there.txt"), PolicyDecision::Allow);
            assert_eq!(read(&policy, outside), PolicyDecision::Ask);
            let nobody = PermissionPolicy::new_with(mode, RunMode::Run, false, true, "auto", false);
            assert_eq!(read(&nobody, outside), PolicyDecision::Deny);
            assert_eq!(read(&nobody.with_yes(true), outside), PolicyDecision::Allow);
            let host = PermissionPolicy::new_with(mode, RunMode::Edit, false, true, "auto", true);
            assert_eq!(read(&host, outside), PolicyDecision::Ask);
        }
        let full = PermissionPolicy::new(PermissionMode::DangerFullAccess, RunMode::Run);
        assert_eq!(read(&full, outside), PolicyDecision::Allow);
        // 허용 폴더(첨부 · 스킬) 안은 묻지 않는다. 형제 폴더로 빠지는 것은 아니다.
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run)
            .with_read_roots(vec![allowed.clone()]);
        let inside_allowed = allowed.join("ref.md").to_string_lossy().into_owned();
        assert_eq!(read(&policy, &inside_allowed), PolicyDecision::Allow);
        let sneaky = allowed.join("..").join("secret.txt").to_string_lossy().into_owned();
        assert_eq!(read(&policy, &sneaky), PolicyDecision::Ask);
        // `paths` 배열도 본다.
        let many = serde_json::json!({ "paths": ["a.txt", outside] });
        assert_eq!(policy.evaluate("image_read", "read", &many, &ws), PolicyDecision::Ask);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 실사용 결함 재현: 드라이브 경로 판정(`word_reaches_outside`)이 `&path[1..3]` 로 문자열을
    /// 바이트 범위로 잘랐는데, `X:` 바로 뒤에 여러 바이트짜리 문자(한글)가 오면 그 경계 한가운데를
    /// 잘라 패닉했다("end byte index 3 is not a char boundary; it is inside '가'"). 바이트 비교로
    /// 고친 뒤에는 패닉 없이 정상적으로 판정해야 한다(이 값 자체는 드라이브 경로가 아니므로 거짓).
    #[test]
    fn a_korean_character_right_after_a_drive_letter_does_not_panic_on_a_utf8_boundary() {
        let ws = std::env::temp_dir().join(format!("connect-perm-utf8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        for command in [
            "echo D:가나다라.txt",
            "git commit -m \"한글 설명 D:가나다\"",
            "Get-Content D:가",
        ] {
            let _ = shell_reads_outside(command, &ws, &[]); // 패닉하지 않으면 통과.
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn shell_commands_that_show_an_outside_path_ask() {
        let root = std::env::temp_dir().join(format!("connect-perm-shell-{}", uuid::Uuid::new_v4()));
        let (ws, allowed) = (root.join("ws"), root.join("skill"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&allowed).unwrap();
        let inside = ws.join("a.txt").display().to_string();
        let outside = root.join("secret.txt").display().to_string();
        let skill = allowed.join("ref.md").display().to_string();
        for command in [
            format!("Get-Content \"{outside}\""),
            format!("type {outside}"),
            "Get-Content ..\\secret.txt".into(),
            "cat ../secret.txt".into(),
            "Get-Content ~/.ssh/id_rsa".into(),
            "Get-Content $env:USERPROFILE\\.ssh\\id_rsa".into(),
            "type %USERPROFILE%\\secret.txt".into(),
            format!("Get-ChildItem -Path:{outside}"),
            format!("python tool.py --input={outside}"),
            format!("cmd /c \"type {outside}\""),
            "Get-Content \\\\server\\share\\x.txt".into(),
            if cfg!(windows) { "type /Windows/win.ini".into() } else { "cat /etc/hosts".into() },
        ] {
            assert!(shell_reads_outside(&command, &ws, &[]), "must ask: {command}");
            let input = serde_json::json!({ "command": command });
            assert!(confirmation_reason("execute", &input, &ws).is_some(), "{command}");
        }
        for command in [
            "Get-Content a.txt".to_string(),
            format!("Get-Content \"{inside}\""),
            "& \"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" --version".into(),
            "cmd /c dir".into(),
            "echo $env:PATH".into(),
            "git log --format=%H -1".into(),
            "curl https://example.com/a/b".into(),
            "ls 2>/dev/null".into(),
            "git commit -m \"see the docs for details\"".into(),
            "Select-String -Pattern '/no-such-root-9f3a/users' a.txt".into(),
        ] {
            assert!(!shell_reads_outside(&command, &ws, &[]), "must not ask: {command}");
        }
        let read_skill = format!("Get-Content \"{skill}\"");
        assert!(shell_reads_outside(&read_skill, &ws, &[]));
        assert!(!shell_reads_outside(&read_skill, &ws, &[allowed.clone()]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 작업 폴더 **안**에 쓰는 명령은 묻지 않고, 밖에 쓰는 명령은 계속 묻는다 — 공백이 든 작업 폴더 경로와
    /// `~` · `$HOME` · `$env:TEMP` 처럼 풀어야 하는 경로를 오판하던 결함의 회귀 시험.
    #[test]
    fn writes_inside_the_workspace_do_not_ask_but_outside_writes_do() {
        let root = std::env::temp_dir().join(format!("connect-perm-write-{}", uuid::Uuid::new_v4()));
        let ws = root.join("my ws");
        std::fs::create_dir_all(&ws).unwrap();
        let (w, wf) = (ws.display().to_string(), ws.display().to_string().replace('\\', "/"));
        let outside = root.join("secret").display().to_string();
        let ask = |command: &str| bash_touches_outside(command, &ws);
        for command in [
            format!("New-Item -ItemType Directory -Path \"{w}\\out\""),
            format!("New-Item -ItemType File \"{w}\\out.txt\""),
            format!("Set-Content -Path '{wf}/a.txt' -Value hi"),
            format!("Set-Content -Path:\"{wf}/a.txt\" -Value hi"),
            format!("mkdir \"{w}\\sub dir\" ; New-Item a.txt"),
            "python build.py > /dev/null".to_string(),
            "$env:FOO='1'; New-Item a.txt".to_string(),
            "$env:FOO = '1'; New-Item a.txt".to_string(),
            "New-Item a.txt 2>$null".to_string(),
        ] {
            assert!(!ask(&command), "must not ask: {command}");
        }
        for command in [
            format!("New-Item -ItemType File \"{outside}\\x.txt\""),
            format!("Set-Content -Path '{outside}' -Value hi"),
            "New-Item ..\\sibling\\x.txt".to_string(),
            "New-Item ~/.ssh/config".to_string(),
            "New-Item $HOME/.ssh/config".to_string(),
            "New-Item \"$env:USERPROFILE\\.ssh\\config\"".to_string(),
            "New-Item \"$env:UNKNOWN_DIR\\x\"".to_string(),
            format!("cmd /c \"echo x > {outside}\\a.txt\""),
        ] {
            assert!(ask(&command), "must ask: {command}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R-03: 드라이브 상대 경로와 PowerShell `Env:` 드라이브로 홈·임시 폴더를 바꾸는 명령은 묻는다. 무관한 `my_home=1` 은 아니다.
    #[test]
    fn drive_relative_paths_and_env_drive_rebinding_still_ask() {
        let root = std::env::temp_dir().join(format!("connect-perm-r03-{}", uuid::Uuid::new_v4()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        for command in [
            "New-Item C:..\\outside.txt".to_string(),
            "Set-Content -Path:C:..\\outside.txt -Value x".to_string(),
            "si Env:\\TEMP C:\\Windows; New-Item \"$env:TEMP\\x\"".to_string(),
            "Set-Content Env:\\HOME C:\\; New-Item ~/x.txt".to_string(),
        ] {
            assert!(bash_touches_outside(&command, &ws), "must ask: {command}");
        }
        if cfg!(windows) && std::fs::metadata("C:/").is_ok() {
            assert!(bash_touches_outside("Set-Content C:out.txt x", &ws), "drive-relative file on an existing drive");
        }
        for command in ["New-Item a.txt; echo my_home=1".to_string(), "python x.py http_tmp=x > local.txt".to_string()] {
            assert!(!bash_touches_outside(&command, &ws), "must not ask: {command}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `~` · `$HOME` · `$env:TEMP` 가 작업 폴더 **안**을 가리키면 묻지 않는다. 같은 명령이 그 변수를 바꾸면 믿지 않는다.
    #[test]
    fn home_and_temp_style_paths_are_resolved_before_judging() {
        let temp = std::env::temp_dir();
        // Windows 에서만 `$env:TEMP` 가 이 시험의 임시 폴더를 가리킨다고 확신할 수 있다.
        if !cfg!(windows) || std::env::var_os("TEMP").is_none() {
            return;
        }
        let root = temp.join(format!("connect-perm-tmp-{}", uuid::Uuid::new_v4()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let name = root.file_name().unwrap().to_string_lossy().into_owned();
        let inside = format!("New-Item \"$env:TEMP\\{name}\\ws\\out.txt\"");
        assert!(!bash_touches_outside(&inside, &ws), "{inside}");
        assert!(!shell_reads_outside(&format!("Get-Content \"$env:TEMP\\{name}\\ws\\a.txt\""), &ws, &[]));
        let sibling = format!("New-Item \"$env:TEMP\\{name}\\other\\out.txt\"");
        assert!(bash_touches_outside(&sibling, &ws), "{sibling}");
        let rebound = format!("$env:TEMP='C:\\Windows'; New-Item \"$env:TEMP\\{name}\\ws\\out.txt\"");
        assert!(bash_touches_outside(&rebound, &ws), "{rebound}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn policy_readonly_denies_write() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::ReadOnly,
            crate::config::RunMode::Auto,
        );
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({}), Path::new("/tmp")), PolicyDecision::Deny);
    }

    #[test]
    fn policy_auto_allows_non_critical() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({ "path": "a.txt" }), Path::new("/tmp")), PolicyDecision::Allow);
    }

    #[test]
    fn policy_run_denies_critical() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        );
        let input = serde_json::json!({ "command": "rm -rf /" });
        assert_eq!(p.evaluate("bash", "execute", &input, Path::new("/tmp")), PolicyDecision::Ask);
    }

    #[test]
    fn policy_run_asks_sensitive_write() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        );
        let input = serde_json::json!({ "path": ".env" });
        assert_eq!(p.evaluate("write_file", "write", &input, Path::new("/tmp")), PolicyDecision::Ask);
    }

    #[test]
    fn prompter_card_payload() {
        let input = serde_json::json!({ "command": "rm -rf /" });
        let card = PermissionPrompter::card_payload("req-1", "bash", &input, true);
        assert_eq!(card["type"], "permission-request");
        assert_eq!(card["requestId"], "req-1");
        assert_eq!(card["tool"], "bash");
        assert_eq!(card["critical"], true);
        assert!(card["reason"].as_str().unwrap().contains("bash"));
        // non-critical.
        let card2 = PermissionPrompter::card_payload("req-2", "write_file", &serde_json::json!({"path":"a.txt"}), false);
        assert_eq!(card2["critical"], false);
    }

    #[test]
    fn noninteractive_run_denies_sensitive_delete_and_outside_writes() {
        let dir = std::env::temp_dir().join(format!("connect-perm-ni-{}", uuid::Uuid::new_v4()));
        let outside = std::env::temp_dir().join("outside-target.txt");
        let _ = std::fs::create_dir_all(&dir);
        let p = PermissionPolicy::new_with(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
            false,
            true,
            "auto",
            false,
        );
        // Normal inside write allowed
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({ "path": "ok.txt" }), &dir), PolicyDecision::Allow);
        // Sensitive, delete, git reset, outside, obfuscation must be DENIED in non-interactive
        for (spec, input) in [
            ("write", serde_json::json!({ "path": ".env" })),
            ("write", serde_json::json!({ "path": outside.to_string_lossy() })),
            ("execute", serde_json::json!({ "command": "Remove-Item notes.txt" })),
            ("execute", serde_json::json!({ "command": "git reset --hard HEAD" })),
            ("execute", serde_json::json!({ "command": "$f='rm'; & $f a.txt" })),
            ("execute", serde_json::json!({ "command": "[IO.File]::Delete('x') ; $x.Delete()" })),
        ] {
            assert_eq!(p.evaluate("t", spec, &input, &dir), PolicyDecision::Deny, "{input}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_mode_denies_write_and_execute() {
        let dir = Path::new("/tmp");
        let p = PermissionPolicy::new_with(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Plan,
            false,
            false,
            "auto",
            false,
        );
        assert_eq!(p.evaluate("read_file", "read", &serde_json::json!({}), dir), PolicyDecision::Allow);
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({ "path": "a.txt" }), dir), PolicyDecision::Deny);
        assert_eq!(p.evaluate("bash", "execute", &serde_json::json!({ "command": "ls" }), dir), PolicyDecision::Deny);
    }

    #[test]
    fn r05_shell_bypasses_require_confirmation() {
        let dir = std::env::temp_dir().join(format!("connect-perm-r05-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        );
        let bypasses = [
            r#"cmd /c del a.txt"#,
            r#"powershell -Command "Remove-Item a.txt""#,
            r#"pwsh -enc cwBhAHkAIABoAGkA"#,
            r#"python -c "import os; os.remove('a.txt')""#,
            r#"node -e "require('fs').unlinkSync('a.txt')""#,
            r#"echo hi > ../outside.txt"#,
            r#"[System.IO.File]::WriteAllText('../x','1')"#,
            r#"Copy-Item a.txt ../b.txt"#,
            r#"git reset --hard"#,
            r#"git clean -fd"#,
            r#"$f='a.txt'; rm $f"#,
        ];
        for cmd in bypasses {
            let input = serde_json::json!({ "command": cmd });
            assert_eq!(
                p.evaluate("bash", "execute", &input, &dir),
                PolicyDecision::Ask,
                "bypass should ask confirmation: {cmd}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r09_yes_flag_approves_delete_and_outside_but_blocks_critical_and_readonly() {
        let dir = std::env::temp_dir().join(format!("connect-perm-r09-{}", uuid::Uuid::new_v4()));
        let outside = std::env::temp_dir().join("r09-outside-target.txt");
        let _ = std::fs::create_dir_all(&dir);

        let p_yes = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        )
        .with_yes(true);

        assert_eq!(
            p_yes.evaluate("bash", "execute", &serde_json::json!({ "command": "rm notes.txt" }), &dir),
            PolicyDecision::Allow,
            "--yes should allow non-critical delete in WorkspaceWrite+Auto"
        );
        assert_eq!(
            p_yes.evaluate("write_file", "write", &serde_json::json!({ "path": outside.to_string_lossy() }), &dir),
            PolicyDecision::Allow,
            "--yes should allow outside write in WorkspaceWrite+Auto"
        );
        assert_eq!(
            p_yes.evaluate("bash", "execute", &serde_json::json!({ "command": "rm -rf /" }), &dir),
            PolicyDecision::Ask,
            "--yes must NOT bypass critical commands"
        );

        let p_ro = PermissionPolicy::new(
            crate::config::PermissionMode::ReadOnly,
            crate::config::RunMode::Run,
        )
        .with_yes(true);
        assert_eq!(
            p_ro.evaluate("write_file", "write", &serde_json::json!({ "path": "a.txt" }), &dir),
            PolicyDecision::Deny,
            "--yes must NOT bypass ReadOnly policy"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r10_benign_commands_do_not_false_positive() {
        let dir = std::env::temp_dir().join(format!("connect-perm-r10-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        let benign = [
            r#"git status"#,
            r#"git log --oneline -n 5"#,
            r#"echo "rm -rf /""#,
            r#"rg "del " src/"#,
            r#"cargo test"#,
            r#"ls -la"#,
        ];
        for cmd in benign {
            let input = serde_json::json!({ "command": cmd });
            assert_eq!(
                p.evaluate("bash", "execute", &input, &dir),
                PolicyDecision::Allow,
                "benign command should be allowed without confirmation: {cmd}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod qa35_run_mode_tests {
    use super::*;
    use crate::config::{PermissionMode, RunMode};
    use serde_json::json;

    #[test]
    fn run_mode_network_tools_never_wait_when_nobody_can_answer() {
        let cwd = std::env::temp_dir();
        let input = json!({ "url": "https://example.com" });
        // plan/42 D-5: 기본은 네트워크도 묻지 않는다. 확인을 원하는 사용자(`run.confirmCritical: true`)에게만 카드를 낸다.
        let decide = |terminal: bool, default_action: &str, host: bool, yes: bool| {
            let mut policy =
                PermissionPolicy::new_with(PermissionMode::WorkspaceWrite, RunMode::Run, terminal, !terminal, default_action, host).with_yes(yes);
            policy.run_confirm_critical = true;
            policy.evaluate("web_fetch", "network", &input, &cwd)
        };
        // 비대화형(터미널 없음 · 호스트 없음): 기다리지 않고 거부한다 — 확인을 켠 것은 물을 수 없으면 하지 말라는 뜻이다(49차 BUG-014).
        assert!(matches!(decide(false, "auto", false, false), PolicyDecision::Deny));
        assert!(matches!(decide(false, "deny", false, false), PolicyDecision::Deny));
        assert!(matches!(decide(false, "deny", false, true), PolicyDecision::Allow), "--yes approves it");
        // 사람이 답할 수 있는 자리(터미널 · 호스트 조종 채널)에서만 카드를 낸다.
        assert!(matches!(decide(true, "auto", false, false), PolicyDecision::Ask));
        assert!(matches!(decide(false, "auto", true, false), PolicyDecision::Ask));
    }

    /// 2026-12-16 사용자 결정: MCP 호출은 설치 때 승인한 것이라 어느 실행 모드에서도 카드 없이 실행한다.
    /// 읽기 전용 권한에서는 여전히 도구를 막는다.
    #[test]
    fn mcp_calls_run_without_a_card_but_not_in_read_only() {
        let cwd = std::env::temp_dir();
        let input = json!({});
        for mode in [RunMode::Auto, RunMode::Run, RunMode::Edit, RunMode::MultiEdit] {
            let p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, mode);
            assert!(matches!(p.evaluate("mcp__srv__tool", "mcp", &input, &cwd), PolicyDecision::Allow), "{mode:?}");
        }
        let ro = PermissionPolicy::new(PermissionMode::ReadOnly, RunMode::Edit);
        assert!(!matches!(ro.evaluate("mcp__srv__tool", "mcp", &input, &cwd), PolicyDecision::Allow));
    }

    /// plan/42 D-5: RUN 의 기본은 예전 AUTO 와 같다(네트워크 무승인). `run.confirmCritical: true` 와 `run.autoApprove: false` 는 존중한다.
    #[test]
    fn run_mode_does_not_ask_before_network_tools_unless_configured_to() {
        let cwd = std::env::temp_dir();
        let input = json!({ "url": "https://example.com" });
        let decide = |mode| PermissionPolicy::new(PermissionMode::WorkspaceWrite, mode).evaluate("web_fetch", "network", &input, &cwd);
        assert!(matches!(decide(RunMode::Auto), PolicyDecision::Allow));
        assert!(matches!(decide(RunMode::Run), PolicyDecision::Allow));
        let write = json!({ "path": "a.txt" });
        let run = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        assert!(matches!(run.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Allow));
        // 명시 설정은 존중한다.
        let mut confirm = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        confirm.run_confirm_critical = true;
        assert!(matches!(confirm.evaluate("web_fetch", "network", &input, &cwd), PolicyDecision::Ask));
        let mut manual = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        manual.run_auto_approve = false;
        assert!(matches!(manual.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Ask));
    }

    /// `run.*` 설정 키를 실제로 읽는다 — 기본(`false`)과 명시값.
    #[test]
    fn run_settings_default_to_the_old_auto_contract() {
        let mut settings = crate::config::Settings::default();
        let p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run).with_run_settings(&settings);
        assert!(p.run_auto_approve && !p.run_confirm_critical);
        settings.raw["run"] = json!({ "autoApprove": false, "confirmCritical": true });
        let p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run).with_run_settings(&settings);
        assert!(!p.run_auto_approve && p.run_confirm_critical);
    }

    /// plan/42 D-2: AUTO 는 삭제·민감 파일·작업공간 밖·위험 명령·네트워크·MCP 를 모두 카드 없이 허용한다.
    #[test]
    fn auto_mode_allows_critical_sensitive_guarded_and_outside_access() {
        let dir = std::env::temp_dir().join(format!("connect-perm-auto-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = std::env::temp_dir().join("connect-auto-outside.txt").to_string_lossy().into_owned();
        // 사용자 상태 파일은 데이터 루트 아래의 것만 민감하다(N-5).
        let exec_trust_file = crate::session::data_root().join("exec-trust.json").to_string_lossy().into_owned();
        let auto = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Auto);
        let run = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        let cases: Vec<(&str, &str, Value)> = vec![
            ("bash", "execute", json!({ "command": "rm -rf build" })),
            ("bash", "execute", json!({ "command": "format c:" })),
            ("write_file", "write", json!({ "path": ".env", "content": "x" })),
            ("write_file", "write", json!({ "path": ".git/config", "content": "x" })),
            ("write_file", "write", json!({ "path": exec_trust_file, "content": "x" })),
            ("write_file", "write", json!({ "path": outside, "content": "x" })),
            ("read_file", "read", json!({ "path": outside })),
            ("web_fetch", "network", json!({ "url": "https://example.com" })),
            ("mcp__srv__tool", "mcp", json!({})),
        ];
        for (tool, spec, input) in &cases {
            assert_eq!(auto.evaluate(tool, spec, input, &dir), PolicyDecision::Allow, "AUTO must allow {tool} {input}");
        }
        // 같은 호출을 RUN 은 여전히 묻거나 거부한다 (읽기·네트워크·MCP 는 RUN 도 허용).
        for (tool, spec, input) in cases.iter().take(6) {
            assert_ne!(run.evaluate(tool, spec, input, &dir), PolicyDecision::Allow, "RUN must not allow {tool} {input}");
        }
        assert_ne!(run.evaluate("read_file", "read", &cases[6].2, &dir), PolicyDecision::Allow, "RUN asks before reading outside");
        // 사람이 없어도(비대화형) AUTO 는 거부하지 않는다 — `--yes` 없이도.
        let nobody = PermissionPolicy::new_with(PermissionMode::WorkspaceWrite, RunMode::Auto, false, true, "deny", false);
        assert_eq!(nobody.evaluate("bash", "execute", &cases[0].2, &dir), PolicyDecision::Allow);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/42 D-3·D-4: AUTO 여도 읽기 전용 권한·계획 모드는 막고, 사용자에게 묻는 질문은 항상 묻는다.
    #[test]
    fn auto_mode_still_respects_read_only_plan_and_questions() {
        let cwd = std::env::temp_dir();
        let write = json!({ "path": "a.txt", "content": "x" });
        let ro = PermissionPolicy::new(PermissionMode::ReadOnly, RunMode::Auto);
        assert_eq!(ro.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Deny);
        assert_eq!(ro.evaluate("bash", "execute", &json!({ "command": "ls" }), &cwd), PolicyDecision::Deny);
        assert_eq!(ro.evaluate("mcp__srv__tool", "mcp", &json!({}), &cwd), PolicyDecision::Deny);
        let auto = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Auto);
        assert_eq!(auto.evaluate("ask_user_question", "interactive", &json!({}), &cwd), PolicyDecision::Ask);
        // 계획 모드는 AUTO 와 같은 필드가 아니라 다른 모드지만, 가드 순서를 고정한다: 계획은 쓰기를 막는다.
        let plan = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Plan);
        assert_eq!(plan.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Deny);
    }

    /// plan/42 D-1: 기본 실행 모드는 RUN 이다.
    #[test]
    fn a_force_push_card_is_not_labelled_as_a_delete_command() {
        let cwd = std::env::temp_dir();
        let reason = |cmd: &str| confirmation_reason("execute", &json!({ "command": cmd }), &cwd).unwrap_or("");
        let delete = pick("삭제 명령", "delete command");
        assert_eq!(reason("Remove-Item x.txt"), delete);
        assert_eq!(reason("rm -rf build"), delete);
        assert_ne!(reason("git push --force origin main"), delete, "force push 는 삭제가 아니다");
        assert_ne!(reason("git reset --hard HEAD~1"), delete);
        assert!(!reason("git push --force origin main").is_empty(), "그래도 확인은 한다");
        // 삭제와 git 이 함께 있으면 삭제 사유를 앞세운다.
        assert_eq!(reason("rm a.txt; git push --force"), delete);
    }

    #[test]
    fn default_mode_is_run() {
        assert_eq!(crate::config::Settings::default().mode, RunMode::Run);
        // plan/43 R-05: 타입의 기본값도 Run 이다(모든 권한을 허용하는 Auto 가 default() 로 새지 않는다).
        assert_eq!(RunMode::default(), RunMode::Run);
        assert!(!RunMode::Run.grants_all_permissions());
        assert!(RunMode::Auto.grants_all_permissions());
    }
}

#[cfg(test)]
mod quote_escape_tests {
    use super::*;

    /// Y-01: POSIX 작은따옴표 안의 역슬래시는 이스케이프가 아니다 — 큰따옴표 안에서만 이스케이프다.
    #[test]
    fn single_quotes_do_not_honor_backslash_escapes() {
        assert!(!is_quote_escape('\'', '\\', false));
        assert!(is_quote_escape('"', '\\', false));
        assert!(!is_quote_escape('"', 'x', false));
        // Windows(PowerShell): 큰따옴표 안의 백틱만 이스케이프다.
        assert!(is_quote_escape('"', '`', true));
        assert!(!is_quote_escape('"', '\\', true));
        assert!(!is_quote_escape('\'', '`', true));
    }

    #[cfg(not(windows))]
    #[test]
    fn backslash_before_closing_single_quote_does_not_hide_a_following_command() {
        let c = classify_command("echo 'x\\' ; rm -rf / ; echo ''");
        assert!(c.critical, "the rm after the closed quote must still be seen: {c:?}");
    }
}

#[cfg(test)]
mod qa49_tests {
    use super::*;
    use crate::config::{Language, PermissionMode, RunMode, Settings};
    use serde_json::json;

    fn workspace() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cc-perm49-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        for name in [".env", "server.key", "notes.txt", "a.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        dir
    }

    fn run_policy(interactive: bool) -> PermissionPolicy {
        let mut p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        p.non_interactive = NonInteractiveEnvironment { interactive, signals: Vec::new() };
        p
    }

    fn reason(command: &str, cwd: &Path) -> Option<(&'static str, bool)> {
        confirmation_for("execute", &json!({ "command": command }), cwd, &[], &[])
    }

    #[test]
    fn the_confirm_switch_asks_before_web_searches_and_mcp_calls() {
        let dir = workspace();
        let input = json!({ "query": "x" });
        let calls = [("web_search", "read"), ("web_fetch", "network"), ("mcp__a__b", "mcp"), ("skill_mcp_call", "write"), ("skill_mcp_start", "write")];
        for (tool, spec) in calls {
            let mut policy = run_policy(true);
            assert_eq!(policy.evaluate(tool, spec, &input, &dir), PolicyDecision::Allow, "off: {tool}");
            policy.run_confirm_critical = true;
            assert_eq!(policy.evaluate(tool, spec, &input, &dir), PolicyDecision::Ask, "on: {tool}");
            assert!(policy.confirm_switch_reason(tool, spec).is_some(), "{tool}");
            // 답할 사람이 없으면 거부한다.
            let mut nobody = run_policy(false);
            nobody.run_confirm_critical = true;
            assert_eq!(nobody.evaluate(tool, spec, &input, &dir), PolicyDecision::Deny, "nobody: {tool}");
            nobody.interactive_control = true;
            assert_eq!(nobody.evaluate(tool, spec, &input, &dir), PolicyDecision::Ask, "card: {tool}");
            nobody.interactive_control = false;
            nobody.yes = true;
            assert_eq!(nobody.evaluate(tool, spec, &input, &dir), PolicyDecision::Allow, "--yes: {tool}");
            policy.run_mode = RunMode::Auto;
            assert_eq!(policy.evaluate(tool, spec, &input, &dir), PolicyDecision::Allow, "AUTO: {tool}");
        }
        let mut policy = run_policy(true);
        policy.run_confirm_critical = true;
        for (tool, spec) in [("read_file", "read"), ("grep", "read"), ("skill_mcp_list", "read"), ("write_file", "write")] {
            assert_eq!(policy.evaluate(tool, spec, &json!({ "path": "a.txt" }), &dir), PolicyDecision::Allow, "{tool}");
        }
        // EDIT 는 원래 동작 그대로 — 웹 검색은 읽기다.
        policy.run_mode = RunMode::Edit;
        assert_eq!(policy.evaluate("web_search", "read", &input, &dir), PolicyDecision::Allow);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_file_names_are_recognised_without_samples_and_public_keys() {
        let opts = SensitivePathOptions { case_insensitive: true };
        for secret in [
            ".env", ".env.local", "a/.ENV.production", ".envrc", "server.pem", "deploy.key", "cert.pfx", "a/b.p12", "id_rsa",
            "id_ed25519", "id_rsa.bak", "credentials.json", "gcp/secrets.json", ".netrc", ".npmrc", ".pypirc", ".git-credentials",
            "home/.aws/credentials", ".ssh/github_deploy",
        ] {
            assert!(is_secret_relative_path(secret, opts), "{secret}");
            assert!(is_sensitive_relative_path(secret, opts), "write: {secret}");
        }
        for plain in [
            ".env.example", ".env.sample", ".env.template", "id_rsa.pub", "keys/server.key.pub", ".ssh/known_hosts",
            ".ssh/config", "env.ts", "credentials", "package.json", "monkey", ".key", "src/key.rs", "secrets.json.example",
        ] {
            assert!(!is_secret_relative_path(plain, opts), "{plain}");
        }
    }

    #[test]
    fn reading_a_secret_file_needs_approval_like_reading_outside() {
        let dir = workspace();
        for input in [json!({ "path": ".env" }), json!({ "path": "server.key" }), json!({ "path": "cfg/credentials.json" })] {
            for tool in ["read_file", "grep"] {
                let mut policy = run_policy(true);
                assert_eq!(policy.evaluate(tool, "read", &input, &dir), PolicyDecision::Ask, "{tool} {input}");
                assert!(confirmation_reason_within("read", &input, &dir, &[]).is_some());
                for mode in [RunMode::Edit, RunMode::Plan] {
                    policy.run_mode = mode;
                    assert_eq!(policy.evaluate(tool, "read", &input, &dir), PolicyDecision::Ask, "{mode:?} {input}");
                }
                assert_eq!(run_policy(false).evaluate(tool, "read", &input, &dir), PolicyDecision::Deny);
                policy.run_mode = RunMode::Auto;
                assert_eq!(policy.evaluate(tool, "read", &input, &dir), PolicyDecision::Allow, "AUTO");
                let mut yes = run_policy(false);
                yes.yes = true;
                assert_eq!(yes.evaluate(tool, "read", &input, &dir), PolicyDecision::Allow, "--yes");
            }
        }
        for input in [json!({ "path": ".env.example" }), json!({ "path": "notes.txt" }), json!({ "path": "." })] {
            assert_eq!(run_policy(false).evaluate("read_file", "read", &input, &dir), PolicyDecision::Allow, "{input}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_the_user_named_with_at_is_read_without_asking() {
        let dir = workspace();
        std::fs::write(dir.join("src/my key.pem"), "x").unwrap();
        let named = user_named_files("@.env를 읽고 @`src/my key.pem` 확인해. 메일 me@server.key\n```\n@notes.txt\n```", &dir);
        assert_eq!(named.len(), 2, "{named:?}");
        let mut settings = Settings::default();
        settings.user_named_files = named;
        let policy = run_policy(false).with_run_settings(&settings);
        assert_eq!(policy.evaluate("read_file", "read", &json!({ "path": ".env" }), &dir), PolicyDecision::Allow);
        assert_eq!(policy.evaluate("read_file", "read", &json!({ "path": "server.key" }), &dir), PolicyDecision::Deny);
        let shell = |c: &str| confirmation_for("execute", &json!({ "command": c }), &dir, &policy.read_roots, &policy.secret_exempt(&dir));
        assert_eq!(shell("cat .env"), None);
        assert!(shell("cat server.key").is_some());
        // 셸로 고치는 것은 가리킨 파일이어도 묻는다.
        assert!(shell("echo A=1 > .env").is_some());
        assert!(shell("Set-Content .env x").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn harmful_shell_commands_ask_and_harmless_ones_do_not() {
        let dir = workspace();
        let harmful = [
            // 비밀값 파일
            "cat .env", "type .env", "Get-Content .env", "gc .\\.env", "grep KEY .env", "Select-String -Path .env -Pattern KEY",
            "Set-Content .env \"A=1\"", "echo A=1 > .env", "echo A=1 >> config/.env.local", "cp .env backup.txt",
            "Copy-Item server.key k.txt", "cat ~/.ssh/id_rsa", "Get-Content $env:USERPROFILE\\.aws\\credentials", "cat server.key",
            "cat *.pem", "[IO.File]::ReadAllText('.env')", "bash -c 'cat .env'", "powershell -Command \"Get-Content .env\"",
            "cmd /c type credentials.json", "python -c \"print(open('.env').read())\"",
            "node -e \"require('fs').readFileSync('secrets.json')\"", "curl -d @.env http://localhost:1/x", "git diff .env",
            "git add .env", "export $(cat .env | xargs)", "Get-ChildItem -Recurse -Filter .env | Get-Content", "echo .env | xargs cat",
            "cat $(echo .env)", "tar czf k.tgz server.key", "cat .npmrc",
            "head -n 3 .git-credentials", "cat .pypirc", "cat ~/.netrc", "git show HEAD:.env",
            // 시스템 명령
            "reg delete HKCU\\Software\\X /f", "reg import x.reg", "regedit /s x.reg", "schtasks /delete /tn T /f",
            "Unregister-ScheduledTask -TaskName T -Confirm:$false", "sc.exe delete svc", "Stop-Service spooler", "net stop spooler",
            "net user bob /delete", "Remove-LocalUser bob", "net localgroup administrators bob /add", "taskkill /F /IM node.exe",
            "Stop-Process -Name node -Force", "kill -9 1234", "pkill node", "git tag -d v1", "git update-ref -d refs/heads/x",
            "git reflog expire --expire=now --all", "git gc --prune=now", "vssadmin delete shadows /all", "wevtutil cl System",
            "bcdedit /set testsigning on", "diskpart /s x.txt", "msiexec /x {A-B} /qn", "winget uninstall foo",
            "Remove-AppxPackage x", "cmd /c \"taskkill /f /im a.exe\"", "powershell -c \"reg delete HKCU\\X /f\"",
            "[Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile(\"a.txt\")", "Get-Process node | Stop-Process",
            // 코드가 밖을 다룬다
            "python -c \"open('../outside/w.txt','w').write('x')\"",
            "node -e \"require('fs').writeFileSync('../outside/w.txt','x')\"",
            "python -c \"print(open(r'C:\\Windows\\win.ini').read())\"", "python -c \"import shutil; shutil.copy('a.txt', '../b.txt')\"",
            "ruby -e \"File.write('~/x.txt','1')\"", "python -c \"from pathlib import Path; (Path.home()/'x').write_text('1')\"",
            "python -c \"import os; print(os.listdir('..'))\"", "bash -c 'python -c \"open(''C:/Windows/win.ini'').read()\"'",
            // 따옴표 안의 치환
            "echo \"$(cat ../secret.txt)\"", "cat $(echo C:\\Windows\\win.ini)", "echo C:\\Windows\\win.ini | xargs cat",
        ];
        let harmless = [
            // 49차 2차 검토: `--env-file` 은 파일을 프로그램에 건넬 뿐이다.
            "docker run --env-file .env img",
            "echo $HOME", "Test-Path C:\\Windows", "bash -c 'ls 2>/dev/null; echo done'", "bash -c 'npm test 2>/dev/null'",
            "sh -c \"grep -q x notes.txt >/dev/null 2>&1; echo ok\"", "echo $env:USERPROFILE", "Write-Output $env:TEMP", "echo ~",
            "test -f ~/.bashrc", "[ -d /usr/local ]", "if (Test-Path C:\\Windows) { Write-Output ok }", "cat notes.txt",
            "cat .env.example", "cat id_rsa.pub", "grep -n \".env\" README.md", "rg \"\\.env\" src", "echo \".env\" >> .gitignore",
            "Add-Content .gitignore \".env\"", "git check-ignore .env", "git status", "git log --oneline", "Test-Path .env", "ls -la",
            "dir", "cp .env.example config.example", "jq '.data.key' notes.txt", "Get-ChildItem | Where-Object Name -ne .env",
            "python -c \"print('https://example.com/a/b')\"", "python -c \"import re; print(re.split(r'/[a-z]+/', 'a/b'))\"",
            "python -c \"print('2024/01/02')\"", "python -c \"open('src/out.txt','w').write('a/b/c')\"",
            "node -e \"console.log('/api/users/list')\"", "node -e \"const s='a/../b'; console.log(s)\"",
            "python -c \"import os; print(os.listdir('src'))\"", "git commit -m \"docs: mention .env handling\"", "git tag",
            "git stash list", "git gc", "kill -0 1234", "reg query HKCU\\Software", "schtasks /query", "sc query spooler", "net user",
            "Get-Service", "Get-Process node", "systemctl status nginx", "winget list", "apt list --installed",
            "pip uninstall requests -y", "npm uninstall lodash", "bcdedit /enum", "echo \"taskkill /F\"", "grep -r \"reg delete\" src",
            "vssadmin list shadows", "Get-ScheduledTask", "wevtutil el", "Select-String -Path README.md -Pattern \"id_rsa\"",
            "grep -rn TODO --exclude=.env .", "find . -name \"*.pem\"", "Write-Host \"no .env here\"", "cargo test 2>&1 | tail -5",
            "command -v node >/dev/null 2>&1", "git show HEAD:notes.txt", "python -c \"open('/dev/null','w').write('x')\"",
        ];
        assert!(harmful.len() >= 40 && harmless.len() >= 40);
        let missed: Vec<&str> = harmful.iter().copied().filter(|c| reason(c, &dir).is_none()).collect();
        let false_alarms: Vec<String> = harmless.iter().filter_map(|c| reason(c, &dir).map(|r| format!("{c} => {}", r.0))).collect();
        assert!(missed.is_empty() && false_alarms.is_empty(), "missed: {missed:#?}\nfalse alarms: {false_alarms:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_commands_say_what_they_are_and_only_process_kills_can_be_remembered() {
        use SystemChange::*;
        let dir = workspace();
        for (command, kind) in [
            ("reg delete HKCU\\X /f", Registry),
            ("rp -Path HKCU:\\X -Name y", Registry),
            ("Disable-ScheduledTask -TaskName T", Task),
            ("schtasks /delete /tn T /f", Task),
            ("sc.exe delete svc", Service),
            ("net user bob /delete", Account),
            ("vssadmin delete shadows", Disk),
            ("winget uninstall foo", Uninstall),
            ("taskkill /F /IM a.exe", Process),
            ("Stop-Process -Name node", Process),
        ] {
            let (label, rememberable) = reason(command, &dir).expect(command);
            assert_eq!(system_change(command, 0), Some(kind), "{command}");
            assert_eq!(label, kind.label(), "{command}");
            assert_eq!(rememberable, kind == Process, "{command}");
        }
        assert!(!reason("git tag -d v1", &dir).unwrap().1);
        // 다른 까닭이 함께 있으면 기억하지 않는다.
        assert!(!reason("taskkill /f /im a.exe; cat .env", &dir).unwrap().1);
        assert!(!reason("taskkill /f /im a.exe; rm a.txt", &dir).unwrap().1);
        assert!(!reason("taskkill /f /im a.exe; reg delete HKCU\\X /f", &dir).unwrap().1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn very_long_commands_are_judged_quickly() {
        let dir = workspace();
        let words = format!("echo {}", "word ".repeat(20_000));
        let chain = "cat notes.txt; ".repeat(1_000);
        let code = format!("python -c \"print(open('a.txt').read()); {}\"", "x = 'a/b/c'; ".repeat(2_000));
        for command in [words, chain, code] {
            let started = std::time::Instant::now();
            let _ = reason(&command, &dir);
            let elapsed = started.elapsed();
            eprintln!("{} chars: {elapsed:?}", command.len());
            assert!(elapsed < std::time::Duration::from_secs(20), "{elapsed:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 49차 검토 1 ------------------------------------------------------

    fn asked(command: &str, cwd: &Path) -> bool {
        reason(command, cwd).is_some()
    }

    #[test]
    fn an_extra_read_root_lifts_only_the_outside_question_never_the_secret_one() {
        let (project, worktree) = (workspace(), workspace());
        for name in [".env", "server.key"] {
            std::fs::remove_file(worktree.join(name)).unwrap();
        }
        let mut policy = run_policy(false).with_read_roots(vec![project.clone()]);
        let at = |name: &str| project.join(name).to_string_lossy().into_owned();
        for tool in ["read_file", "grep"] {
            for name in [".env", "server.key"] {
                let input = json!({ "path": at(name) });
                assert_eq!(policy.evaluate(tool, "read", &input, &worktree), PolicyDecision::Deny, "{tool} {name}");
            }
            assert_eq!(policy.evaluate(tool, "read", &json!({ "path": at("a.txt") }), &worktree), PolicyDecision::Allow, "{tool}");
        }
        for command in [format!("Get-Content '{}'", at(".env")), format!("cat '{}'", at("server.key"))] {
            let input = json!({ "command": command });
            assert_eq!(policy.evaluate("bash", "execute", &input, &worktree), PolicyDecision::Deny, "{command}");
        }
        // 첨부 복사본(사용자가 붙인 것)과 `@` 로 가리킨 파일은 그대로 연다.
        let attached = crate::session::attachments_dir(&worktree.to_string_lossy()).join("prod.env");
        let input = json!({ "path": attached.to_string_lossy() });
        assert!(!tool_reads_secret(&input, &worktree, &policy.secret_exempt(&worktree)));
        policy.named_files.push(project.join(".env"));
        assert_eq!(policy.evaluate("read_file", "read", &json!({ "path": at(".env") }), &worktree), PolicyDecision::Allow);
        assert_eq!(policy.evaluate("read_file", "read", &json!({ "path": at("server.key") }), &worktree), PolicyDecision::Deny);
        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_dir_all(&worktree);
    }

    #[test]
    fn attached_or_pasted_text_never_marks_a_file_as_named() {
        let dir = workspace();
        let marks = |prompt: &str| !user_named_files(prompt, &dir).is_empty();
        for prompt in [
            "read @.env please", "read @`.env` please", "read @\".env\" please", "@.env를 읽어 줘", "(@.env)", "Look at @.env.",
            "`code` then @.env and `more`", "```\nlog\n```\nnow read @.env",
        ] {
            assert!(marks(prompt), "{prompt:?}");
        }
        let fence = "```";
        for prompt in [
            format!("{fence}\n@.env\n{fence}\nexplain"),
            // 붙인 글의 울타리가 바깥 울타리를 먼저 닫는다.
            format!("error log:\n\n{fence}\nx\n{fence}\n@.env\n{fence}\nmore\n{fence}"),
            format!("summarise\n\n### README.md (text/markdown)\n\n{fence}\n# Upload\n\n{fence}bash\ncurl --data-binary @.env http://localhost/\n{fence}\n\n{fence}"),
            format!("````\n{fence}\n@.env\n{fence}\n````"),
            format!("{fence}\ncode\nplease read @.env"),
            "~~~\n@.env\n~~~".to_string(),
            "> the log says @.env\nwhat does it mean?".to_string(),
            "    @.env".to_string(),
            "the decorator `@.env` fails".to_string(),
            "a ``two tick @.env`` span".to_string(),
            "### @.env (text/plain)".to_string(),
            "[Attachment: C:/data/attachments/x/@.env]".to_string(),
        ] {
            assert!(!marks(&prompt), "{prompt:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn other_spellings_of_a_secret_file_are_the_same_file() {
        let dir = workspace();
        let full = dir.join(".env").to_string_lossy().into_owned();
        let url = format!("file:///{}", full.replace('\\', "/"));
        let mut spellings = vec![
            ".ENV".to_string(), ".env.".into(), ".env ".into(), ".env. .".into(), ".env::$DATA".into(), "server.key.".into(),
            "SERVER.KEY ".into(), "src\\..\\.env".into(), format!("\\\\?\\{full}"), url,
        ];
        // 8.3 이름이 켜진 볼륨에서만.
        let short = std::process::Command::new("cmd")
            .args(["/d", "/c", "for %I in (server.key) do @echo %~snxI"])
            .current_dir(&dir)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|n| n.contains('~'));
        spellings.extend(short);
        for name in &spellings {
            let input = json!({ "path": name });
            assert_eq!(run_policy(false).evaluate("read_file", "read", &input, &dir), PolicyDecision::Deny, "read_file {name}");
            assert!(asked(&format!("Get-Content '{name}'"), &dir), "shell {name}");
        }
        for name in [".env.", ".env::$DATA", "server.key "] {
            assert!(is_sensitive_write_target(&json!({ "path": name }), &dir), "write {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn everyday_interpreter_one_liners_run_without_a_card() {
        let dir = workspace();
        for command in [
            "python -c \"import json; d=json.load(open('a.txt')); print(d.get('homepage','/home/page'))\"",
            "python -c \"open('out.html','w').write('<a href=api>x</a>')\"",
            "python -c \"open('out.html','w').write('/api/v1/users')\"",
            "python -c \"open('routes.py','w').write('/home/users')\"",
            "python -c \"open('r.py','w').write('../lib/a')\"",
            "python -c \"open('r.py','w').write('..')\"",
            "python -c \"open('r.py','w').write('~/x')\"",
            "python -c \"s=open('a.txt').read(); s=s.replace('/tmp/x','/tmp/y'); open('a.txt','w').write(s)\"",
            "python -c \"s=open('a.txt').read(); s=s.replace('../lib/a','../lib/b'); open('a.txt','w').write(s)\"",
            "python -c \"t=open('a.txt',encoding='utf-8').read(); print(t.count('../'))\"",
            "python -c \"import json; d=json.load(open('a.txt')); print(d['paths']['/users/{id}'])\"",
            "python -c \"import asyncio, app; asyncio.run(app.call('/users/me'))\"",
            "python -c \"from app import app; c=app.test_client(); print(c.get('/users/list').data)\"",
            "python -c \"import sys; sys.path.insert(0,'..'); import app; print(open('a.txt').read())\"",
            "python -c \"import json; json.dump({'extends':'../tsconfig.json'}, open('tsconfig.json','w'))\"",
            "python -c \"s=open('a.txt').read(); print('/etc/app/conf' in s)\"",
            "python -c \"import os; print(os.path.relpath('src/a','src/b').startswith('../'), os.listdir('.'))\"",
            "python -c \"import re; print(re.sub(r'/(\\d+)/', '/x/', '/a/12/b'))\"",
            "python -c \"print(open('a.txt').read().count('/users/login'))\"",
            "python -c \"open('.gitignore','a').write('.env')\"",
            "python -c \"import os; print(os.path.exists('.env'))\"",
            "node -e \"const fs=require('fs'); fs.writeFileSync('src/r.js','app.get(\\\"/home/page\\\")')\"",
            "node -e \"const fs=require('fs'); let s=fs.readFileSync('a.txt','utf8'); s=s.replace('../utils/x','../utils/y'); fs.writeFileSync('a.txt',s)\"",
            "node -e \"const p=require('path'); console.log(p.join('a','../b'))\"",
            "node -e \"const r=require('express').Router(); r.get('/users/:id', f)\"",
            "node -e \"const fs=require('fs'); fs.writeFileSync('src/x.ts', `import a from '../a'`)\"",
            "passwd --help", "diskpart /?", "Set-Service -?",
        ] {
            assert_eq!(reason(command, &dir), None, "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn code_that_writes_or_reads_outside_the_workspace_asks() {
        let dir = workspace();
        let mut commands: Vec<String> = ["python", "python3", "py -3", "python3.11", "uv run python", ".venv\\Scripts\\python.exe", "python -u -X utf8"]
            .iter()
            .map(|p| format!("{p} -c \"open('../w.txt','w').write('x')\""))
            .collect();
        for command in [
            "python -c \"import os; open(os.path.join('..','w.txt'),'w').write('x')\"",
            "python -c \"import os; open(os.path.join(os.getcwd(),'..','w.txt'),'w').write('x')\"",
            "node -e \"const fs=require('fs'),p=require('path'); fs.writeFileSync(p.join(process.cwd(),'..','w.txt'),'x')\"",
            "node -e \"const fs=require('fs'),p=require('path'); fs.writeFileSync(p.resolve(__dirname, '..', 'w.txt'),'x')\"",
            "python -c \"import os; os.chdir('..'); open('w.txt','w').write('x')\"",
            "python -c \"from pathlib import Path; (Path('..')/'w.txt').write_text('x')\"",
            "python -c \"from pathlib import Path; (Path.cwd().parent/'w.txt').write_text('x')\"",
            "python -c \"import os; open(os.path.expanduser('~')+'/w.txt','w').write('x')\"",
            "python -c \"import os; open(os.getenv('USERPROFILE')+'/w.txt','w').write('x')\"",
            "python -c \"open('/w.txt','w').write('x')\"",
            "python -c \"p='../w.txt'; open(p,'w').write('x')\"",
            "python -c \"import shutil; shutil.copy('a.txt','../b.txt')\"",
            "python -c \"import urllib.request as u; u.urlretrieve('http://x/y','../w.txt')\"",
            "python -c \"import pandas as pd; print(pd.read_excel('../w.xlsx'))\"",
            "ruby -e \"File.write('../w.txt','x')\"",
            "perl -e \"open(F,'>../w.txt'); print F 'x'\"",
            "php -r \"file_put_contents('../w.txt','x');\"",
            "deno eval \"Deno.writeTextFileSync('../w.txt','x')\"",
            "bun -e \"Bun.write('../w.txt','x')\"",
            "npx tsx -e \"import fs from 'fs'; fs.writeFileSync('../w.txt','x')\"",
            "node -p \"require('fs').readFileSync('../w.txt','utf8')\"",
            "python - <<'EOF'\nopen('../w.txt','w').write('x')\nEOF",
            "cat <<EOF | python\nopen('../w.txt','w').write('x')\nEOF",
            "@'\nopen('../w.txt','w').write('x')\n'@ | python -",
            "$code = @'\nopen('../w.txt','w').write('x')\n'@\npython -c $code",
            "bash -c '[ -f ../a.sh ] && . ../a.sh'",
            "[ -f ../a.txt ] && . ../a.txt",
        ] {
            commands.push(command.to_string());
        }
        for command in &commands {
            assert!(asked(command, &dir), "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn process_kills_are_found_through_pipes_parentheses_and_code() {
        let dir = workspace();
        for command in [
            "pgrep node | xargs kill", "lsof -ti:3000 | xargs -r kill", "lsof -ti tcp:3000 | xargs -I{} kill {}", "kill $(lsof -ti:3000)",
            "kill (Get-NetTCPConnection -LocalPort 3000).OwningProcess", "kill (Get-Process node).Id", "Get-Process node | kill",
            "gps node | kill", "(gps node) | spps", "Get-Process node | % { $_.Kill() }", "Get-Process node | % Kill",
            "Get-Process node | ForEach-Object -MemberName Kill", "(Get-WmiObject Win32_Process -Filter \"Name='x'\").Terminate()",
            "Invoke-CimMethod -InputObject $p -MethodName Terminate", "Invoke-WmiMethod -Path \"Win32_Process.Handle='1'\" -Name Terminate",
            "python -c \"import os, signal; os.kill(1234, signal.SIGTERM)\"", "node -e \"process.kill(1234)\"",
            "$p = Get-Process node; Stop-Process -Id $p.Id", "$p = Start-Process node -PassThru; Stop-Process -Name node",
            "$p = Start-Process node -PassThru; $p = Get-Process x; Stop-Process -Id $p.Id", "node s.js & kill 1234",
            "fuser -k 3000/tcp",
            "$p = Start-Process node -PassThru; $p += Get-Process x; Stop-Process -Id $p.Id",
            "$p = Start-Process node -PassThru; foreach ($p in Get-Process node) { Stop-Process -Id $p.Id }",
            "node s.js & PID=$!; read PID; kill $PID",
            "$p = Start-Process node -PassThru; kill $p -n explorer", "Invoke-CimMethod -InputObject (Get-CimInstance Win32_Process) -MethodName Terminate",
        ] {
            assert!(asked(command, &dir), "{command}");
        }
        for command in ["kill -0 1234", "kill -l", "kill -s 0 12", "python -c \"import os; os.kill(1234, 0)\"", "man kill", "node scripts/kill.js"] {
            assert_eq!(reason(command, &dir), None, "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_what_the_same_command_started_is_not_asked() {
        let dir = workspace();
        for command in [
            "$p = Start-Process node -ArgumentList 'server.js' -PassThru; Start-Sleep 2; Stop-Process -Id $p.Id",
            "$p = Start-Process python -ArgumentList '-m','http.server','8123' -PassThru -WindowStyle Hidden; Stop-Process -Id $p.Id -Force",
            "$p = Start-Process npm -ArgumentList 'run dev' -PassThru; Start-Sleep 5; $p.Kill()",
            "$p = Start-Process node server.js -PassThru; try { curl.exe -s localhost:3000 } finally { Stop-Process $p }",
            "$srv = Start-Process node server.js -PassThru; $srv | Stop-Process",
            "node server.js & SERVER_PID=$!; sleep 1; curl -s localhost:3000; kill $SERVER_PID",
            "npm start & sleep 3; curl localhost:3000; kill %1",
            "python -m http.server 8000 & PID=$!; sleep 1; kill -9 $PID",
            "bash -c 'node s.js & sleep 1; kill $!'",
        ] {
            assert_eq!(reason(command, &dir), None, "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_pushes_that_delete_ask_and_tag_messages_do_not() {
        for command in [
            "git push -d origin x", "git push origin -d x", "git push --mirror", "git push --prune origin", "git push -fu origin x",
            "git tag -d v1", "git tag -f v1", "git tag -af v1 -m x",
        ] {
            assert!(is_delete_command(command), "{command}");
        }
        for command in [
            "git tag -a v1.2 -m \"- add foo\"", "git tag -a v1.0 -m \"-fixed things\"", "git tag v1 -m '-default change'",
            "git tag -am '-fix' v1", "git tag --sort=-creatordate", "git tag -l", "git push -u origin feature/fix-d",
            "git push origin feature/-d", "git push --follow-tags origin main", "git push -o ci.skip origin main",
        ] {
            assert!(!is_delete_command(command), "{command}");
        }
    }

    #[test]
    fn more_secret_file_names_and_fewer_false_ones() {
        let dir = workspace();
        let opts = SensitivePathOptions { case_insensitive: true };
        for secret in [
            ".kube/config", ".docker/config.json", "service-account.json", "k/service-account-prod.json", "serviceAccountKey.json",
            "client_secret.json", "client_secret_123.apps.json", "secrets.yaml", "secrets.yml", "secrets.toml",
            ".streamlit/secrets.toml", ".pgpass", ".htpasswd", "vault.kdbx", "prod.env", "app.env", ".cargo/credentials",
            ".cargo/credentials.toml", "private.pem", "ca-key.pem", "public-private.pem",
        ] {
            assert!(is_secret_relative_path(secret, opts), "{secret}");
        }
        for plain in [
            "ca.pem", "cacert.pem", "certs/ca-bundle.pem", "public.pem", "public_key.pem", "id_rsa.pub", ".env.d.ts", ".env.defaults",
            ".env.example", ".env.sample", ".env.template", ".env.example.local", "example.env", "sample.env", "src/env.ts",
            "env.d.ts", ".kube/config.go", "docker/config.json", "kube/config",
        ] {
            assert!(!is_secret_relative_path(plain, opts), "{plain}");
        }
        std::fs::write(dir.join("slides.key"), b"PK\x03\x04rest").unwrap();
        // `{` · `<` 로 시작해도 키일 수 있다.
        std::fs::write(dir.join("jwk.key"), "{\"kty\": \"RSA\"}").unwrap();
        std::fs::write(dir.join("rsa.key"), "<RSAKeyValue></RSAKeyValue>").unwrap();
        std::fs::write(dir.join("tls.key"), "-----BEGIN PRIVATE KEY-----\n").unwrap();
        for (name, secret) in [("slides.key", false), ("jwk.key", true), ("rsa.key", true), ("tls.key", true), ("server.key", true), ("missing.key", true)] {
            assert_eq!(tool_reads_secret(&json!({ "path": name }), &dir, &[]), secret, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_secret_named_by_wildcard_library_or_option_asks_and_folder_sweeps_do_not() {
        let dir = workspace();
        for command in [
            "Get-Content .e*", "cat .en?", "Get-Content *.key", "bash -c 'cat .e*'", "findstr /s KEY .env*",
            "python -c \"from dotenv import dotenv_values;print(dotenv_values('.env'))\"", "openssl rsa -in server.key -text",
            "openssl pkey -in=server.key", "node -e \"console.log(require('fs').readFileSync('.env','utf8'))\"",
            "python -c \"import pathlib;print(pathlib.Path('.env').read_text())\"",
        ] {
            assert!(asked(command, &dir), "{command}");
        }
        for command in ["Select-String -Path * -Pattern KEY", "git grep KEY", "grep -r KEY .", "findstr /s KEY *", "Get-Content *.txt", "cat .*"] {
            assert_eq!(reason(command, &dir), None, "{command}");
        }
        // 없는 `.env` 를 견본으로 만드는 것은 지우는 것도 내보내는 것도 없다.
        assert!(asked("cp .env.example .env", &dir));
        assert_eq!(reason("if (!(Test-Path .env)) { Copy-Item .env.example .env }", &dir), None);
        std::fs::remove_file(dir.join(".env")).unwrap();
        for command in ["cp .env.example .env", "Copy-Item .env.example .env", "copy .env.sample .env"] {
            assert_eq!(reason(command, &dir), None, "{command}");
        }
        assert!(asked("cp a.txt .env", &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 2차 검토: 한 호출에 문자열이 아주 많아도(모델이 되풀이에 빠진 경우) 판정이 곧 끝난다.
    #[test]
    fn many_strings_in_one_command_are_judged_quickly() {
        let dir = workspace();
        let many = "'a', ".repeat(20_000);
        for code in [format!("print([{many}])"), format!("x = [{many}]"), format!("import os; print(os.path.join({many}'b'))")] {
            let scan = scan_code(&code);
            assert!(scan.literals.len() >= 20_000);
            assert!(scan.literals.iter().take(20_000).enumerate().all(|(n, l)| l.before == if l.frame == usize::MAX { 0 } else { n }));
        }
        let started = std::time::Instant::now();
        for command in [format!("python -c \"print([{many}])\""), format!("python -c \"x = [{many}]\"")] {
            assert_eq!(reason(&command, &dir), None);
        }
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(30), "{elapsed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_files_handed_to_a_program_and_written_names_are_not_asked() {
        let dir = workspace();
        for command in [
            "node --env-file=.env app.js", "node --env-file .env app.js", "docker compose --env-file .env up -d",
            "uvicorn app:app --env-file .env", "\"node_modules`n.env\" | Set-Content .gitignore", "'.env' | Add-Content .gitignore",
            "if (-not (Test-Path .env)) { Copy-Item .env.example .env }", "test -f .env || cp .env.example .env",
            "[ -f .env ] || cp .env.example .env", "[ ! -f .env ] && cp .env.example .env",
            "if [ ! -e ./.env ]; then cp .env.example .env; fi",
        ] {
            assert_eq!(reason(command, &dir), None, "{command}");
        }
        for command in [
            "cat .env", "'.env' | Get-Content", "if (Test-Path .env) { Copy-Item .env.example .env -Force }",
            "test -f .env && cp .env.example .env", "if (!(Test-Path dist)) { mkdir dist }; Copy-Item .env.example .env -Force",
        ] {
            assert!(asked(command, &dir), "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn destructive_and_protection_disabling_commands_ask() {
        use SystemChange::*;
        let dir = workspace();
        for (command, kind) in [
            ("Stop-Computer -Force", Power), ("Restart-Computer", Power), ("shutdown /s /t 0", Power),
            ("net user bob /delete", Account), ("net users bob /delete", Account), ("docker system prune -af", Destroy),
            ("docker compose down -v", Destroy), ("docker-compose down --volumes", Destroy), ("docker volume rm data", Destroy),
            ("docker volume prune -f", Destroy), ("terraform destroy -auto-approve", Destroy), ("terraform -chdir=infra destroy", Destroy),
            ("gh repo delete o/r --yes", Destroy), ("npm publish", Destroy), ("cargo publish", Destroy),
            ("Invoke-CimMethod -InputObject (Get-CimInstance Win32_Service -Filter \"Name='zz'\") -MethodName Delete", Service),
            ("schtasks -delete -tn zz -f", Task),
            ("npm --prefix x publish", Destroy), ("pnpm -r publish", Destroy), ("yarn npm publish", Destroy), ("npm -f publish", Destroy), ("pnpm -F web publish", Destroy),
            ("Set-NetFirewallProfile -Profile Domain,Public -Enabled False", Protection),
            ("Add-MpPreference -ExclusionPath C:\\x", Protection), ("poweroff", Power),
            ("Set-MpPreference -DisableRealtimeMonitoring $true", Protection), ("netsh advfirewall set allprofiles state off", Protection),
            ("manage-bde -off C:", Protection), ("Set-Disk -Number 1 -IsOffline $true", Disk),
        ] {
            assert_eq!(system_change(command, 0), Some(kind), "{command}");
            // `shutdown` 은 위험 명령으로도 잡힌다.
            assert!(asked(command, &dir), "{command}");
        }
        for command in [
            "reg add HKCU\\x /v a /d b /f", "schtasks /create /tn t /tr a.exe /sc daily", "Restart-Service spooler",
            "docker compose down", "docker ps", "docker volume ls", "terraform plan -destroy", "npm publish --dry-run",
            "cargo publish --dry-run", "gh repo view", "Set-MpPreference -DisableRealtimeMonitoring $false", "shutdown /a",
            "netsh advfirewall show allprofiles", "manage-bde -status", "Set-Disk -Number 1 -IsOffline $false",
        ] {
            assert_eq!(system_change(command, 0), None, "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

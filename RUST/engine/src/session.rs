//! 세션 · 데이터 경로 — 사용자 공유 폴더(`<USERPROFILE>/Connect Code`) 기준.
//!
//! 데이터 루트: `CONNECT_CODE_DATA_DIR`(절대 경로) → `USERPROFILE`/`HOME` 아래 `Connect Code` → 임시 폴더.
//! 루트 아래:
//! - `config.json` · `.env` · `secrets.json` · `agents_config.json`
//! - `logs/` (실행 로그 · 실행 이력 `run-history.jsonl` · 트레이스 · 알림 로그)
//! - `workspaces/<slug>-<key>/session.json` · `sessions/latest-<key>.json`

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const DATA_DIR_VAR: &str = "CONNECT_CODE_DATA_DIR";
pub const LOG_DIR_VAR: &str = "CONNECT_CODE_LOG_DIR";
const DATA_FOLDER: &str = "Connect Code";
const LEGACY_DATA_FOLDER: &str = ".connect-code";

/// 이 프로세스가 시험 실행 파일인가 — 시험은 사용자의 실제 폴더를 쓰지 않는다.
/// 이 crate 를 쓰는 쪽(데스크톱·통합 시험)에서는 `cfg!(test)` 가 거짓이라 실행 파일로 가린다. `CARGO_*` 환경 변수는
/// `cargo test` 로 돌릴 때만 있어서 믿지 않는다 — 시험 파일을 직접 실행하면 실제 폴더에 썼다(2026-12-24).
pub(crate) fn is_cargo_test_process() -> bool {
    static TEST_EXE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(test) || *TEST_EXE.get_or_init(|| std::env::current_exe().is_ok_and(|p| is_cargo_test_exe(&p)))
}

/// cargo 가 시험 실행 파일을 두는 자리와 이름: `<target>/<profile>/deps/<이름>-<16자리 hex>[.exe]`.
fn is_cargo_test_exe(exe: &Path) -> bool {
    let in_deps = exe.parent().and_then(Path::file_name).is_some_and(|dir| dir == "deps");
    let hash = exe.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit_once('-')).map_or("", |(_, hash)| hash);
    in_deps && hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn is_under_temp_dir(p: &Path) -> bool {
    let norm = |path: &Path| -> String {
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let s = abs.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s
        }
    };
    let tmp = norm(&std::env::temp_dir());
    let cand = norm(p);
    cand == tmp || cand.starts_with(&format!("{tmp}\\")) || cand.starts_with(&format!("{tmp}/"))
}

pub(crate) fn test_default_data_root() -> PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        std::env::temp_dir().join(format!("connect-code-test-home-{}", std::process::id()))
    })
    .clone()
}

/// 설치기가 설치 폴더에 남기는 기록 파일 (`installer` 의 `MANIFEST_NAME`).
const INSTALL_MANIFEST: &str = ".connect-desktop-install.json";

/// 설치 기록의 `dataDir` — 설치 때 고른 데이터 폴더.
fn data_dir_from_manifest(install_dir: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(install_dir.join(INSTALL_MANIFEST)).ok()?;
    let manifest: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let dir = PathBuf::from(manifest["dataDir"].as_str()?.trim());
    dir.is_absolute().then_some(dir)
}

/// 실행 파일이 설치 폴더에 있으면 그 설치가 고른 데이터 폴더. 프로세스에서 한 번만 읽는다.
fn installed_data_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| data_dir_from_manifest(std::env::current_exe().ok()?.parent()?))
        .clone()
}

#[cfg(test)]
thread_local! {
    /// 시험이 이 스레드의 데이터 루트를 바꿀 때 쓴다 — `TestRootGuard` 가 되돌린다.
    pub(crate) static TEST_ROOT_OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// 시험 전용 — 이 스레드가 데이터 루트를 격리해 두었는가(`TestRootGuard`).
#[cfg(test)]
pub(crate) fn test_root_overridden() -> bool {
    TEST_ROOT_OVERRIDE.with(|c| c.borrow().is_some())
}

/// 시험 전용 — 현재 스레드의 데이터 루트를 `root` 로 바꾸고, 떨어질 때 되돌린다.
#[cfg(test)]
pub(crate) struct TestRootGuard(Option<PathBuf>);

#[cfg(test)]
impl TestRootGuard {
    pub(crate) fn set(root: &Path) -> Self {
        Self(TEST_ROOT_OVERRIDE.with(|c| c.replace(Some(root.to_path_buf()))))
    }
}

#[cfg(test)]
impl Drop for TestRootGuard {
    fn drop(&mut self) {
        TEST_ROOT_OVERRIDE.with(|c| *c.borrow_mut() = self.0.take());
    }
}

/// 데이터 루트. 환경변수 → 설치 때 고른 폴더 → 사용자 홈. 디스크 탐색은 설치 기록 한 번뿐이다.
/// 사용자 데이터 폴더에 쓸 수 있는지 한 번 확인한다(B-09). 쓸 수 없으면 도구를 실행한 뒤에야
/// 세션 저장 실패로 끝나는 대신 시작할 때 사유와 함께 알린다.
pub fn check_data_root_writable() -> Result<(), String> {
    let root = data_root();
    let probe = root.join(format!(".write-check-{}", std::process::id()));
    std::fs::create_dir_all(&root)
        .and_then(|()| std::fs::write(&probe, b""))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| format!("{}: {e}", root.display()))
}

pub fn data_root() -> PathBuf {
    // 시험 전용: 이 스레드에서만 데이터 루트를 바꾼다(환경변수는 프로세스 전체라 동시에 도는 시험의 위치를 흔든다).
    #[cfg(test)]
    if let Some(p) = TEST_ROOT_OVERRIDE.with(|c| c.borrow().clone()) {
        return p;
    }
    let in_test = is_cargo_test_process();
    if let Ok(v) = std::env::var(DATA_DIR_VAR) {
        let v = v.trim();
        if !v.is_empty() && Path::new(v).is_absolute() {
            let p = PathBuf::from(v);
            if in_test {
                if is_under_temp_dir(&p) {
                    return p;
                }
                return test_default_data_root();
            }
            return p;
        }
    }
    // 설치 때 고른 폴더 — 읽지 않으면 바로 가기로 다시 켰을 때 설정·대화가 사라진 것처럼 보인다(35차 BUG-007).
    if !in_test {
        if let Some(dir) = installed_data_dir() {
            return dir;
        }
    }
    if let Some(home) = home_dir() {
        if in_test {
            if is_under_temp_dir(&home) {
                return home.join(DATA_FOLDER);
            }
            return test_default_data_root();
        }
        return home.join(DATA_FOLDER);
    }
    if in_test {
        return test_default_data_root();
    }
    std::env::temp_dir().join("connect-code-volatile")
}

/// 이전 버전 호환용 레거시 사용자 폴더(`%USERPROFILE%\.connect-code`).
pub fn legacy_data_root() -> Option<PathBuf> {
    home_dir().map(|h| h.join(LEGACY_DATA_FOLDER))
}

/// 모든 호스트가 공유하는 설정 파일 경로(`<data_root>/config.json`).
pub fn shared_config_path() -> PathBuf {
    data_root().join("config.json")
}

/// 모든 호스트가 공유하는 환경 변수 파일 경로(`<data_root>/.env`).
pub fn shared_env_path() -> PathBuf {
    data_root().join(".env")
}

/// 모든 호스트가 공유하는 시크릿 저장소 경로(`<data_root>/secrets.json`).
pub fn shared_secrets_path() -> PathBuf {
    data_root().join("secrets.json")
}

/// 폴더 재정의 환경 변수(절대 경로). 테스트 프로세스는 임시 폴더 밖의 값을 무시한다 —
/// 개발자가 지정해 둔 실제 폴더에 시험이 쓰지 않게 한다 (`N-07`). 경로를 **쓰는** 곳은
/// 변수를 직접 읽지 말고 이 함수들을 거친다.
fn dir_override(var: &str) -> Option<PathBuf> {
    usable_dir(&std::env::var(var).ok()?)
}

fn usable_dir(value: &str) -> Option<PathBuf> {
    let p = PathBuf::from(value.trim());
    if !p.is_absolute() || (is_cargo_test_process() && !is_under_temp_dir(&p)) {
        return None;
    }
    Some(p)
}

/// `CONNECT_CODE_DATA_DIR` 재정의.
pub(crate) fn data_dir_override() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(p) = TEST_ROOT_OVERRIDE.with(|c| c.borrow().clone()) {
        return Some(p);
    }
    dir_override(DATA_DIR_VAR)
}

/// `CONNECT_CODE_LOG_DIR` 재정의 — 진짜 환경 변수, 없으면 공유 `.env` 에 적은 전체 경로.
pub(crate) fn log_dir_override() -> Option<PathBuf> {
    dir_override(LOG_DIR_VAR).or_else(|| {
        let written = crate::env_vars::load_shared_env_file().remove(LOG_DIR_VAR)?;
        usable_dir(&written)
    })
}

/// 모든 호스트가 공유하는 통합 로그 디렉터리(`CONNECT_CODE_LOG_DIR` 우선 → `<data_root>/logs`).
pub fn shared_logs_dir() -> PathBuf {
    log_dir_override().unwrap_or_else(|| data_root().join("logs"))
}

/// 사용자 공유 폴더(`<data_root>/{logs,workspaces}`, `.env` 템플릿)를 초기화하고,
/// `CONNECT_CODE_DATA_DIR` 미설정 시 레거시 `%APPDATA%/connect-code/` 의 설정/시크릿을 1회 비파괴 이관한다.
pub fn ensure_shared_home_layout() -> PathBuf {
    let root = data_root();
    let _ = std::fs::create_dir_all(&root);
    let _ = std::fs::create_dir_all(root.join("logs"));
    let _ = std::fs::create_dir_all(root.join("workspaces"));

    let env_path = root.join(".env");
    if !env_path.exists() {
        let template = concat!(
            "# Connect Code shared environment variables (CLI / Desktop / IDE)\n",
            "# Uncomment and edit values as needed. Process environment variables take precedence.\n",
            "# CONNECT_BASE_URL=http://127.0.0.1:8000/v1\n",
            "# CONNECT_MODEL=\n",
            "# CONNECT_MODE=run\n",
            "# CONNECT_PERMISSION_MODE=workspaceWrite\n",
            "# CONNECT_API_KEY=\n",
            "# CONNECT_CODE_LOG_DIR=   (full path of the log folder)\n",
            "# The data folder cannot be moved from this file, which lies inside it:\n",
            "# set CONNECT_CODE_DATA_DIR as a real environment variable instead.\n",
        );
        let _ = std::fs::write(&env_path, template);
    }

    // 격리 데이터 루트 오버라이드가 없을 때만 레거시 APPDATA 설정을 1회 비파괴 복사한다.
    let has_override = std::env::var(DATA_DIR_VAR)
        .ok()
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    if !has_override && !is_cargo_test_process() {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let legacy_app = Path::new(&appdata).join("connect-code");
            let dst_cfg = root.join("config.json");
            let src_cfg = legacy_app.join("config.json");
            if !dst_cfg.exists() && src_cfg.is_file() {
                let _ = std::fs::copy(&src_cfg, &dst_cfg);
            }
            let dst_sec = root.join("secrets.json");
            let src_sec = legacy_app.join(".connect-code").join("secrets.json");
            if !dst_sec.exists() && src_sec.is_file() {
                let _ = std::fs::copy(&src_sec, &dst_sec);
            }
        }
    }

    root
}

fn home_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("USERPROFILE") {
        if !p.trim().is_empty() && Path::new(&p).is_absolute() {
            return Some(PathBuf::from(p));
        }
    }
    if let Ok(p) = std::env::var("HOME") {
        if !p.trim().is_empty() && Path::new(&p).is_absolute() {
            return Some(PathBuf::from(p));
        }
    }
    None
}

/// 작업공간 키 — 원본 `workspaceSessionKey`: 정규 경로 → 끝 구분자 제거 → 소문자 → sha256 앞 16 hex.
pub fn workspace_key(workspace_path: &str) -> String {
    let normalized = normalized_workspace_path(workspace_path);
    digest16(&normalized)
}

/// 정규화 — 원본 `WorkspaceDataPaths.ts::normalizeWorkspaceRoot` 와 동일한 계약 (`BUG-013`).
/// `\\?\` · `\\?\UNC\` verbatim 접두사와 끝 구분자(`\`, `/`)를 제거하고, Windows 에서는 소문자로 정규화한다.
pub fn normalized_workspace_path(workspace_path: &str) -> String {
    let p = PathBuf::from(workspace_path);
    let abs = if p.is_absolute() {
        p
    } else if let Ok(cd) = std::env::current_dir() {
        cd.join(p)
    } else {
        p
    };
    let mut comps = std::path::PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                comps.pop();
            }
            other => comps.push(other.as_os_str()),
        }
    }
    let mut s = comps.to_string_lossy().into_owned();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    let s = s.trim_end_matches(['\\', '/']);
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.to_string()
    }
}

/// 폴더 이름 슬러그 — 원본 `WorkspaceSlug` 의 핵심(유니코드 글자·숫자·`._-`, 최대 24자, 비면 `ws`).
pub fn workspace_slug(workspace_path: &str) -> String {
    let name = base_name(workspace_path);
    let mut slug = String::new();
    for c in name.chars().take(24) {
        if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
            slug.push(c);
        } else {
            slug.push('_');
        }
    }
    let slug = slug.trim_end_matches(['.', ' ']).to_string();
    if slug.is_empty() {
        "ws".to_string()
    } else {
        slug
    }
}

fn base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rsplit(['\\', '/']).next() {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => String::new(),
    }
}

/// 이 작업공간의 사용자 공용 상태 디렉터리(`%USERPROFILE%/Connect Code/workspaces/<slug>-<key>`).
pub fn workspace_dir(workspace_path: &str) -> PathBuf {
    let key = workspace_key(workspace_path);
    let slug = workspace_slug(workspace_path);
    data_root()
        .join("workspaces")
        .join(format!("{slug}-{key}"))
}

/// 이 작업공간의 세션 파일 경로.
pub fn session_file_for(workspace: &Option<PathBuf>) -> PathBuf {
    let ws = workspace
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| data_root().join("no-solution").to_string_lossy().into_owned());
    workspace_dir(&ws).join("session.json")
}

/// `--session` 이 없으면 쓰는 기본 세션 파일.
///
/// `--cwd` 가 없으면 **현재 폴더**를 작업공간으로 본다. 예전에는 `no-solution`
/// 한 곳으로 떨어져서 모든 폴더가 세션 하나를 나눠 썼다 (QA BUG-003).
pub fn default_session_file(cwd: &Option<PathBuf>) -> PathBuf {
    session_file_for(&Some(effective_cwd(cwd)))
}

/// `--cwd` 가 없으면 현재 작업 디렉터리.
pub fn effective_cwd(cwd: &Option<PathBuf>) -> PathBuf {
    cwd.clone().unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// 이 작업 폴더의 첨부 복사본이 놓이는 곳 — `ui-attach` 가 쓰고, 읽기 권한 판정이 허용한다.
pub fn attachments_dir(workspace_path: &str) -> PathBuf {
    // 폴더 이름만 쓰면 이름이 같은 다른 프로젝트의 첨부를 덮어쓴다(35차 BUG-028) — 세션 폴더와 같은 키.
    data_root()
        .join("workspaces")
        .join(format!("{}-{}", workspace_slug(workspace_path), workspace_key(workspace_path)))
        .join("attachments")
}

/// 예전 버전이 첨부를 놓던 곳(작업 폴더 이름만으로 정한 폴더) — 읽기 권한에서 계속 허용한다.
pub fn legacy_attachments_dir(workspace_path: &str) -> PathBuf {
    data_root().join("workspaces").join(workspace_slug(workspace_path)).join("attachments")
}

/// 첨부를 놓을 경로 — 같은 이름의 **다른** 내용이 있으면 번호를 붙인다.
pub fn attachment_target(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    pick_attachment_target(dir, name, |existing| {
        // 길이가 다르면 내용을 읽지 않는다(M-03).
        std::fs::metadata(existing).is_ok_and(|m| m.len() == bytes.len() as u64)
            && std::fs::read(existing).ok().as_deref() == Some(bytes)
    })
}

/// [`attachment_target`] 과 같되 내용이 파일에 있다 — 통째로 메모리에 올리지 않고 길이 → 조각 단위로 비교한다(M-03).
pub fn attachment_target_for_file(dir: &Path, name: &str, source: &Path) -> PathBuf {
    pick_attachment_target(dir, name, |existing| files_have_same_content(existing, source))
}

/// 두 파일의 내용이 같은가 — 길이가 다르면 바로 아니고, 같으면 64KiB 조각으로 비교한다.
pub fn files_have_same_content(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let Ok(na) = fa.read(&mut ba) else { return false };
        if na == 0 {
            return true;
        }
        if fb.read_exact(&mut bb[..na]).is_err() || ba[..na] != bb[..na] {
            return false;
        }
    }
}

fn pick_attachment_target(dir: &Path, name: &str, same_content: impl Fn(&Path) -> bool) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    let mut target = dir.join(name);
    let mut n = 2;
    while target.exists() && !same_content(&target) {
        target = dir.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }
    target
}

/// sha256 앞 16 hex — 원본 `Digest`.
pub fn digest16(value: &str) -> String {
    let mut h = Sha256::new();
    h.update(value.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(16);
    for b in out.iter().take(8) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// 재개 스냅샷 클라이언트 식별자 — 원본 `ClientInstanceFor`.
pub fn client_instance(workspace_root: &Option<PathBuf>) -> Option<String> {
    let root = workspace_root.as_ref()?;
    let normalized = normalized_workspace_path(&root.to_string_lossy());
    Some(format!("rust:{}", digest16(&normalized)))
}

// ---------------------------------------------------------------- 대화 전환 (ui-session · ui-sessions)
//
// 세션 파일은 `{ "active": "<id>", "conversations": [ { id, createdAt, updatedAt, messages } ] }`.
// `active` 가 없거나 가리키는 대화가 없으면 **마지막 대화**가 활성이다 (과거 판 파일과 호환).

use crate::storage::StorageAdapter;
use serde_json::{json, Value};

static CORRUPT_NOTICES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, String>>> =
    std::sync::OnceLock::new();

fn corrupt_notice_map() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, String>> {
    CORRUPT_NOTICES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn record_corrupt_notice(session_file: &Path, msg: String) {
    if let Ok(mut map) = corrupt_notice_map().lock() {
        map.insert(session_file.to_path_buf(), msg.clone());
        if let Ok(canon) = std::fs::canonicalize(session_file) {
            map.insert(canon, msg);
        }
    }
}

/// 손상 세션 백업 시 기록된 사용자 안내 문구를 1회 꺼낸다 (`BUG-034` / `R-17`).
pub fn take_corrupt_notice(session_file: &Path) -> Option<String> {
    let msg = take_recorded_notice(session_file)?;
    // 빈 파일은 보관할 것이 없다 — 알린 뒤 빈 저장소로 바꿔 다시 알리지 않게 한다 (49차 BUG-042).
    let _lock = SessionFileLock::acquire_blocking(session_file);
    if std::fs::read(session_file).is_ok_and(|bytes| crate::storage::is_blank_state(&bytes)) {
        let _ = write_store(session_file, &json!({ "conversations": [] }));
    }
    Some(msg)
}

fn take_recorded_notice(session_file: &Path) -> Option<String> {
    let mut map = corrupt_notice_map().lock().ok()?;
    if let Some(msg) = map.remove(session_file) {
        if let Ok(canon) = std::fs::canonicalize(session_file) {
            map.remove(&canon);
        }
        return Some(msg);
    }
    if let Ok(canon) = std::fs::canonicalize(session_file) {
        return map.remove(&canon);
    }
    None
}

/// 중단 Fallback 등에서 대화 턴 `(user, assistant)` 를 세션에 안전히 추가한다 (`R-02`).
pub fn append_aborted_turn(session_file: &Path, user_prompt: &str, assistant_text: &str) -> std::io::Result<()> {
    append_aborted_turn_in(session_file, None, user_prompt, assistant_text)
}

/// 화면의 되돌리기 · 다시 적용 버튼을 터미널의 `/undo` · `/redo` 와 같은 두 줄로 활성 대화에 남긴다 — 그래야
/// 모델이 파일이 되돌아간 것을 안다 (49차 BUG-028). 대화가 비었으면 남기지 않는다. 다른 실행이 이 대화를 쓰는
/// 중이라 끼워 넣지 못했으면 `false`.
pub fn append_command_turn(session_file: &Path, command: &str, result: &str) -> std::io::Result<bool> {
    if any_turn_in_flight(session_file) {
        return Ok(false);
    }
    // 답 없이 끝난 앞 턴 뒤에 그대로 붙이면 `user,user` 가 되어 엄격한 서버가 거절한다.
    close_unfinished_turn(session_file);
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store(session_file);
    let Some(idx) = active_index(&store) else {
        return Ok(true);
    };
    let conv = &mut store["conversations"][idx];
    let Some(msgs) = conv["messages"].as_array_mut().filter(|m| m.iter().any(|m| m["role"] != "system")) else {
        return Ok(true);
    };
    msgs.push(json!({ "role": "user", "content": command }));
    msgs.push(json!({ "role": "assistant", "content": result }));
    conv["updatedAt"] = json!(epoch_secs().to_string());
    write_store(session_file, &store)?;
    let _ = mirror_to_original(session_file);
    Ok(true)
}

/// `conversation` 이 있으면 그 대화, 없거나 사라졌으면 활성 대화(없으면 새로 만든다). `messages` 는 배열이다.
fn conversation_index(store: &mut Value, conversation: Option<&str>, now: &str) -> usize {
    if !store["conversations"].is_array() {
        store["conversations"] = json!([]);
    }
    let named = conversation.and_then(|id| {
        store["conversations"]
            .as_array()
            .and_then(|list| list.iter().position(|c| c["id"].as_str() == Some(id)))
    });
    let idx = match named.or_else(|| active_index(store)) {
        Some(i) => i,
        None => {
            let id = uuid::Uuid::new_v4().simple().to_string();
            store["active"] = json!(id);
            let list = store["conversations"].as_array_mut().unwrap();
            list.push(json!({ "id": id, "createdAt": now, "updatedAt": now, "messages": [] }));
            list.len() - 1
        }
    };
    if !store["conversations"][idx]["messages"].is_array() {
        store["conversations"][idx]["messages"] = json!([]);
    }
    idx
}

/// 모든 도구 호출 바로 뒤에 그 결과가 오게 한다 — 응답이 빠진 호출이 있으면 서버가 다음 요청을 거절한다.
///
/// `unknown_reason` 이 있으면(BUG-111: 사용자가 먼저 중지를 눌러 조종 파일에 abort 를 써 둔 뒤 복구하는
/// 경우) 결과가 빠진 호출에 그 문구를 쓴다 — 바쉬 도구 중지와 달리 MCP 호출은 즉시 취소할 수 없어 결과를
/// 못 남기고 죽는데, 이 경로가 아니면 "앱이 종료되어 결과를 알 수 없습니다"(진짜 비정상 종료용 문구)가
/// 붙어 모델에 "강제 종료로 복구함"처럼 전달됐다. 없으면(진짜 비정상 종료 복구) 원래 문구를 쓴다.
fn close_tool_calls(messages: Vec<Value>, unknown_reason: Option<&str>) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < messages.len() {
        let message = &messages[i];
        i += 1;
        let calls = message["tool_calls"].as_array().filter(|_| message["role"] == "assistant");
        let Some(calls) = calls else {
            // 호출 없는 결과는 버린다.
            if message["role"] != "tool" {
                out.push(message.clone());
            }
            continue;
        };
        out.push(message.clone());
        let end = messages[i..].iter().position(|m| m["role"] == "assistant").map_or(messages.len(), |n| i + n);
        let following = &messages[i..end];
        for call in calls {
            let id = &call["id"];
            let result = following.iter().find(|m| m["role"] == "tool" && &m["tool_call_id"] == id);
            out.push(result.cloned().unwrap_or_else(|| {
                let unknown = unknown_reason.map(str::to_string).unwrap_or_else(|| {
                    crate::i18n::tr(
                        "앱이 종료되어 결과를 알 수 없습니다. 이미 실행됐을 수 있으니 다시 실행하기 전에 상태를 확인하세요.",
                        "The app exited, so the result is unknown. It may already have run; check the state before running it again.",
                    )
                });
                json!({ "role": "tool", "tool_call_id": id, "content": json!({ "ok": false, "aborted": true, "error": unknown }).to_string() })
            }));
        }
        out.extend(following.iter().filter(|m| m["role"] != "tool").cloned());
        i = end;
    }
    out
}

/// 결과가 빠진 도구 호출이 남은 활성 대화를 고쳐 저장한다 — 그대로 이어 보내면 서버가 이후 요청을 모두
/// 거절한다(1.3.2 까지는 도구 반복으로 멈춘 실행이 이런 대화를 남겼다). 온전한 대화는 건드리지 않는다.
pub fn repair_unanswered_tool_calls(session_file: &Path) -> bool {
    if any_turn_in_flight(session_file) {
        return false;
    }
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store(session_file);
    let Some(idx) = active_index(&store) else {
        return false;
    };
    let conv = &mut store["conversations"][idx];
    let Some(msgs) = conv["messages"].as_array().cloned() else {
        return false;
    };
    let reason = crate::i18n::tr(
        "이 호출의 결과가 저장되지 않았습니다. 다시 실행하기 전에 상태를 확인하세요.",
        "The result of this call was not saved. Check the state before running it again.",
    );
    let closed = close_tool_calls(msgs.clone(), Some(&reason));
    if !closed.iter().any(|m| m["role"] == "tool" && !msgs.contains(m)) {
        return false;
    }
    conv["messages"] = Value::Array(closed);
    if write_store(session_file, &store).is_err() {
        return false;
    }
    let _ = mirror_to_original(session_file);
    true
}

/// 끊기기 전에 시작한 도구들 — 복원 화면에는 도구 카드가 없으므로 글로 남긴다.
fn started_tools(messages: &[Value]) -> Vec<String> {
    let calls = messages.iter().filter_map(|m| m["tool_calls"].as_array()).flatten();
    calls
        .map(|call| {
            let name = call["function"]["name"].as_str().unwrap_or("?");
            let arguments: Value = call["function"]["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or(Value::Null);
            let target = arguments["command"].as_str().or_else(|| arguments["path"].as_str()).unwrap_or("");
            let short: String = target.replace(['\r', '\n'], " ").chars().take(80).collect();
            if short.is_empty() { name.to_string() } else { format!("{name}: {short}") }
        })
        .collect()
}

/// 사용자가 지운 대화의 id 몇 개를 적어 두는가 — 지울 때 켜져 있던 실행만 보면 되므로 적은 수로 충분하다.
const DELETED_CHATS_KEPT: usize = 20;

/// 사용자가 지운 대화인가 — 파일이 손상돼 사라진 대화와는 다르다. 같은 id 로 다시 생긴 대화(실행이 제 id 로 만든다)는 아니다.
pub(crate) fn is_deleted(store: &Value, chat: &str) -> bool {
    store["deletedChats"].as_array().is_some_and(|ids| ids.iter().any(|id| id == chat))
        && !store["conversations"].as_array().is_some_and(|list| list.iter().any(|c| c["id"] == chat))
}

pub fn was_deleted(session_file: &Path, chat: &str) -> bool {
    is_deleted(&read_store(session_file), chat)
}

fn note_deleted(store: &mut Value, chat: &str) {
    let mut ids = store["deletedChats"].as_array().cloned().unwrap_or_default();
    ids.push(json!(chat));
    let extra = ids.len().saturating_sub(DELETED_CHATS_KEPT);
    store["deletedChats"] = json!(ids[extra..]);
}

/// 지운 대화에 넣으려고 기다리던 문답을 버린다 — 켜져 있는 다른 프로세스(뒤에서 하위 에이전트가 일하는 엔진)의 것도.
fn forget_kept_turns_of(session_file: &Path, chat: &str) {
    let (Some(prefix), Some(dir)) = (inflight_prefix(session_file), session_file.parent()) else {
        return;
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !name.ends_with(".json") {
            continue;
        }
        let trace = std::fs::read(entry.path()).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()).unwrap_or(Value::Null);
        if trace["finished"] == true && trace["conversation"] == chat {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 끊긴 턴의 메시지(지시 · 도구 호출 · 결과)를 그대로 이력에 넣고 `[중단됨]` 으로 닫는다.
fn append_interrupted_messages(
    session_file: &Path,
    conversation: Option<&str>,
    turn: &[Value],
    partial: &str,
    unknown_reason: Option<&str>,
    finished: bool,
    kept: Option<&str>,
) -> std::io::Result<()> {
    let _lock = SessionFileLock::acquire_blocking(session_file).require()?;
    let mut store = read_store_for_write(session_file)?;
    // 지운 대화에서 끊긴 턴은 버린다. 다 받은 답은 지울 때 이미 버렸으므로(`forget_kept_turns_of`) 지금 있는 것은 그
    // 뒤에 받은 것이다 — 지금 열린 대화에 넣는다.
    if !finished && conversation.is_some_and(|id| is_deleted(&store, id)) {
        return Ok(());
    }
    // 저장까지 하고 흔적을 지우기 전에 끊겼다 — 이미 들어간 답을 한 번 더 넣지 않는다.
    if let Some(turn_id) = kept {
        if store["conversations"].as_array().is_some_and(|list| list.iter().any(|c| c["keptTurn"] == turn_id)) {
            return Ok(());
        }
    }
    let now = epoch_secs().to_string();
    let idx = conversation_index(&mut store, conversation, &now);
    let conv = &mut store["conversations"][idx];
    let mut msgs = conv["messages"].as_array().cloned().unwrap_or_default();
    // 압축 전에 이미 보관분에 들어간 지시를 이 기록이 한 번 더 싣지 않는다 — 화면에 두 번 보인다.
    let already_archived = turn.first().filter(|m| m["role"] == "user").is_some_and(|prompt| {
        conv["archived"].as_array().and_then(|a| a.iter().rev().find(|m| m["role"] == "user")).is_some_and(|m| m["content"] == prompt["content"])
    });
    let turn: Vec<Value> = if already_archived { turn[1..].to_vec() } else { turn.to_vec() };
    let turn = &turn[..];
    // 호스트가 먼저 "지시 + [중단됨]" 을 넣었으면 더 자세한 이 기록으로 바꾼다.
    if let Some(prompt) = turn.first().filter(|m| m["role"] == "user") {
        let same = |m: &Value| m["role"] == "user" && m["content"] == prompt["content"];
        let n = msgs.len();
        if n >= 2 && same(&msgs[n - 2]) && msgs[n - 1]["content"].as_str().unwrap_or("").contains("[중단됨]") {
            msgs.truncate(n - 2);
        } else if msgs.last().is_some_and(same) {
            msgs.pop();
        }
    }
    clamp_archive_coverage(conv, msgs.len());
    msgs.extend(turn.iter().filter(|m| m["role"] != "system").cloned());
    // 끝까지 받은 답인데 저장만 못 한 턴 — `[중단됨]` 을 붙이지 않고 그대로 넣는다.
    if finished {
        conv["messages"] = Value::Array(msgs);
        conv["updatedAt"] = json!(now);
        if let Some(turn_id) = kept {
            conv["keptTurn"] = json!(turn_id);
        }
        write_store(session_file, &store)?;
        let _ = mirror_to_original(session_file);
        return Ok(());
    }
    let mut msgs = close_tool_calls(msgs, unknown_reason);
    let mut closing = partial.trim_end().to_string();
    if !closing.is_empty() {
        closing.push_str("\n\n");
    }
    closing.push_str("[중단됨]");
    let started = started_tools(turn);
    if !started.is_empty() {
        let head = crate::i18n::tr("중단 전에 시작한 작업", "Started before the interruption");
        closing.push_str(&format!("\n\n{head}:\n- {}", started.join("\n- ")));
    }
    match msgs.last_mut() {
        Some(last) if last["role"] == "assistant" && last["tool_calls"].is_null() => {
            let text = last["content"].as_str().unwrap_or("").trim_end().to_string();
            last["content"] = json!(if text.is_empty() { closing } else { format!("{text}\n\n{closing}") });
        }
        _ => msgs.push(json!({ "role": "assistant", "content": closing })),
    }
    conv["messages"] = Value::Array(msgs);
    conv["updatedAt"] = json!(now);
    write_store(session_file, &store)?;
    let _ = mirror_to_original(session_file);
    Ok(())
}

/// `conversation` 이 있으면 그 대화에, 없거나 사라졌으면 활성 대화에 넣는다. 사용자가 지운 대화의 것은 버린다.
fn append_aborted_turn_in(
    session_file: &Path,
    conversation: Option<&str>,
    user_prompt: &str,
    assistant_text: &str,
) -> std::io::Result<()> {
    let user_t = user_prompt.trim();
    if user_t.is_empty() {
        return Ok(());
    }
    let _lock = SessionFileLock::acquire_blocking(session_file).require()?;
    let mut store = read_store_for_write(session_file)?;
    if conversation.is_some_and(|id| is_deleted(&store, id)) {
        return Ok(());
    }
    let now = epoch_secs().to_string();
    let idx = conversation_index(&mut store, conversation, &now);
    let conv = &mut store["conversations"][idx];
    let msgs = conv["messages"].as_array_mut().unwrap();
    let last_is_same_user = msgs
        .last()
        .map(|m| m["role"] == "user" && m["content"].as_str() == Some(user_t))
        .unwrap_or(false);
    let last_pair_already_saved = msgs.len() >= 2
        && msgs[msgs.len() - 2]["role"] == "user"
        && msgs[msgs.len() - 2]["content"].as_str() == Some(user_t)
        && msgs[msgs.len() - 1]["role"] == "assistant"
        && msgs[msgs.len() - 1]["content"].as_str().unwrap_or("").contains("[중단됨]");
    if last_pair_already_saved {
        return Ok(());
    }
    if !last_is_same_user {
        msgs.push(json!({ "role": "user", "content": user_t }));
    }
    let asst = if assistant_text.trim().is_empty() {
        "[중단됨]".to_string()
    } else if assistant_text.contains("[중단됨]") {
        assistant_text.to_string()
    } else {
        format!("{}\n\n[중단됨]", assistant_text.trim_end())
    };
    msgs.push(json!({ "role": "assistant", "content": asst }));
    conv["updatedAt"] = json!(now);
    write_store(session_file, &store)?;
    let _ = mirror_to_original(session_file);
    Ok(())
}

// ---------------------------------------------------------------- 실행 중인 턴의 흔적
//
// 대화 이력은 턴이 끝날 때 한 번에 저장한다(동시 실행이 섞이지 않게). 그래서 강제 종료되면 그 턴이
// 사라진다. 실행 중에는 `<세션파일>.inflight-<pid>.json` 에 지시를 적어 두고, 저장하면 지운다.
// 남아 있고 그 프로세스가 죽었으면 다음 시작 때 "지시 + [중단됨]" 으로 이력에 넣는다.

fn inflight_prefix(session_file: &Path) -> Option<String> {
    Some(format!("{}.inflight-", session_file.file_name()?.to_string_lossy()))
}

fn inflight_path(session_file: &Path, pid: u32) -> Option<PathBuf> {
    Some(session_file.with_file_name(format!("{}{pid}.json", inflight_prefix(session_file)?)))
}

/// 흘러오는 답은 따로 적는다 — 0.5초마다 큰 이력(첨부 이미지 등)을 다시 쓰지 않는다.
fn partial_path(inflight: &Path) -> PathBuf {
    inflight.with_extension("partial")
}

/// 이 프로세스의 흔적 문서. 없으면 지금의 활성 대화를 가리키는 빈 문서.
fn inflight_doc(session_file: &Path, path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|v| v["prompts"].is_array())
        .unwrap_or_else(|| {
            let conversation = std::fs::read_to_string(session_file)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .and_then(|v| active_index(&v).map(|i| v["conversations"][i]["id"].clone()))
                .unwrap_or(Value::Null);
            json!({ "conversation": conversation, "prompts": [] })
        })
}

/// 쓰다가 죽어도 이전 내용이 남게 임시 파일을 거쳐 바꾼다.
fn write_inflight(path: &Path, doc: &Value) -> std::io::Result<()> {
    crate::storage::atomic_write(path, doc.to_string().as_bytes())
}

/// 흔적은 이 실행이 들고 있는 대화로 돌아가야 한다 — 현재 대화는 다른 실행의 것일 수 있다.
fn follow_bound(session_file: &Path, doc: &mut Value) {
    if let Some(id) = bound_chat(session_file) {
        doc["conversation"] = json!(id);
    }
}

/// 흔적에 새 내용을 더한다 — 앞서 "다 받았다"고 적은 표시와 번호는 새 내용에는 맞지 않는다.
fn reopen_trace(doc: &mut Value) {
    if let Some(o) = doc.as_object_mut() {
        o.remove("finished");
        o.remove("turn");
    }
}

/// 모델에게 보내기 직전의 사용자 지시를 적어 둔다. 실패해도 실행은 계속한다.
pub fn mark_turn_in_flight(session_file: &Path, prompt: &str) {
    let Some(path) = inflight_path(session_file, std::process::id()) else {
        return;
    };
    let mut doc = inflight_doc(session_file, &path);
    reopen_trace(&mut doc);
    if let Some(list) = doc["prompts"].as_array_mut() {
        list.push(json!(prompt));
    }
    if let Some(list) = doc["messages"].as_array_mut() {
        list.push(json!({ "role": "user", "content": prompt }));
    }
    follow_bound(session_file, &mut doc);
    let _ = write_inflight(&path, &doc);
}

/// 아직 세션에 넣지 않은 메시지(지시 · 도구 호출 · 결과)를 적어 둔다 — 죽으면 그대로 이력에 넣는다.
pub fn save_turn_progress(session_file: &Path, unsaved: &[Value]) {
    if unsaved.is_empty() {
        return;
    }
    let Some(path) = inflight_path(session_file, std::process::id()) else {
        return;
    };
    let mut doc = inflight_doc(session_file, &path);
    reopen_trace(&mut doc);
    doc["messages"] = json!(unsaved);
    follow_bound(session_file, &mut doc);
    let _ = write_inflight(&path, &doc);
    // 지금까지의 답은 위 메시지에 들어 있다.
    let _ = std::fs::remove_file(partial_path(&path));
}

/// 흘러오는 답을 적어 둔다 — 프로세스가 죽으면 `[중단됨]` 표시와 함께 이력에 남는다(BUG-018).
pub fn save_turn_partial(session_file: &Path, text: &str) {
    let Some(path) = inflight_path(session_file, std::process::id()) else {
        return;
    };
    if path.is_file() {
        let _ = crate::storage::atomic_write(&partial_path(&path), text.as_bytes());
    }
}

/// 끝까지 받았지만 대화 파일에 아직 넣지 못한 턴을 적어 둔다 — 다음에 저장하거나 다음 시작 때 넣는다.
/// 돌려주는 번호는 저장할 때 대화에 함께 적는다(같은 턴을 두 번 넣지 않게). 적지 못하면 `Err`.
pub fn keep_unsaved_turn(session_file: &Path, unsaved: &[Value]) -> std::io::Result<String> {
    let Some(path) = inflight_path(session_file, std::process::id()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let mut doc = inflight_doc(session_file, &path);
    let turn_id = uuid::Uuid::new_v4().simple().to_string();
    doc["messages"] = json!(unsaved);
    doc["finished"] = json!(true);
    doc["turn"] = json!(turn_id);
    follow_bound(session_file, &mut doc);
    write_inflight(&path, &doc)?;
    let _ = std::fs::remove_file(partial_path(&path));
    Ok(turn_id)
}

/// 이 프로세스가 저장하지 못한 턴이 있으면 지금 넣는다. 남아 있으면 `false`.
pub fn flush_unsaved_turn(session_file: &Path) -> bool {
    let Some(path) = inflight_path(session_file, std::process::id()) else {
        return true;
    };
    let Some(doc) = std::fs::read_to_string(&path).ok().and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) else {
        return true;
    };
    let Some(turn) = doc["messages"].as_array().filter(|_| doc["finished"] == true) else {
        return true;
    };
    let saved = append_interrupted_messages(session_file, doc["conversation"].as_str(), turn, "", None, true, doc["turn"].as_str()).is_ok();
    if saved {
        let _ = std::fs::remove_file(path);
    }
    saved
}

/// 다 받았지만 아직 대화 파일에 넣지 못한 턴이 있는가 — 어느 프로세스의 것이든. 그것을 빼고 화면을 다시 그리면 답이 사라져 보인다.
pub fn has_kept_turn(session_file: &Path) -> bool {
    let (Some(prefix), Some(dir)) = (inflight_prefix(session_file), session_file.parent()) else {
        return false;
    };
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.starts_with(&prefix)
            && name.ends_with(".json")
            && std::fs::read(entry.path()).is_ok_and(|raw| serde_json::from_slice::<Value>(&raw).is_ok_and(|doc| doc["finished"] == true))
    })
}

/// 이 프로세스의 턴이 세션 파일에 반영됐다.
pub fn clear_turns_in_flight(session_file: &Path) {
    if let Some(path) = inflight_path(session_file, std::process::id()) {
        let _ = std::fs::remove_file(partial_path(&path));
        let _ = std::fs::remove_file(path);
    }
}

/// 죽은 프로세스가 남긴 턴을 이력에 `[중단됨]` 으로 넣는다. 넣은 턴 수를 돌려준다.
pub fn recover_interrupted_turns(session_file: &Path) -> usize {
    recover_interrupted_turns_with_reason(session_file, crate::p18_compact::is_os_pid_alive, None)
}

/// BUG-111: 호출자가 "지금 막 사용자가 중지를 눌러 조종 파일에 abort 를 쓴 뒤 강제 종료했다"는 것을 이미
/// 알 때 쓴다(데스크톱 `stop_current_and_return_queue`) — 결과가 빠진 MCP 도구 호출 등에 진짜 비정상
/// 종료 문구가 아니라 "사용자가 실행을 중지했습니다." 를 남긴다.
pub fn recover_interrupted_turns_after_user_stop(session_file: &Path) -> usize {
    let reason = crate::i18n::tr("사용자가 실행을 중지했습니다.", "The user stopped the run.");
    recover_interrupted_turns_with_reason(session_file, crate::p18_compact::is_os_pid_alive, Some(&reason))
}

#[cfg(test)]
fn recover_interrupted_turns_with(session_file: &Path, alive: impl Fn(u32) -> bool) -> usize {
    recover_interrupted_turns_with_reason(session_file, alive, None)
}

fn recover_interrupted_turns_with_reason(session_file: &Path, alive: impl Fn(u32) -> bool, unknown_reason: Option<&str>) -> usize {
    let (Some(prefix), Some(dir)) = (inflight_prefix(session_file), session_file.parent()) else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut recovered = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // 쓰다가 강제 종료된 프로세스의 `atomic_write` 임시 파일(`<이름>.tmp-<pid>-<seq>`) — 주인이 없으면 지운다 (F-9).
        if let Some(pid) = name
            .rsplit_once(".tmp-")
            .and_then(|(_, rest)| rest.split_once('-'))
            .and_then(|(pid, seq)| seq.chars().all(|c| c.is_ascii_digit()).then_some(pid))
            .and_then(|pid| pid.parse::<u32>().ok())
        {
            if pid != std::process::id() && !alive(pid) {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }
        let Some(pid) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".json"))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() || alive(pid) {
            continue;
        }
        // 이름을 바꿔 먼저 차지한 쪽만 복구한다 (동시에 시작한 두 프로세스).
        let claimed = entry.path().with_extension("recovering");
        if std::fs::rename(entry.path(), &claimed).is_err() {
            continue;
        }
        let doc = std::fs::read_to_string(&claimed)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or(Value::Null);
        let conversation = doc["conversation"].as_str();
        let partial_file = partial_path(&entry.path());
        let partial = std::fs::read_to_string(&partial_file).unwrap_or_default();
        let prompts: Vec<&str> = doc["prompts"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let mut failed = false;
        match doc["messages"].as_array().filter(|m| !m.is_empty()) {
            Some(turn) => {
                let finished = doc["finished"] == true;
                if append_interrupted_messages(session_file, conversation, turn, &partial, unknown_reason, finished, doc["turn"].as_str()).is_ok() {
                    recovered += prompts.len().max(1);
                } else {
                    failed = true;
                }
            }
            None => {
                for (i, prompt) in prompts.iter().enumerate() {
                    // 흘러오던 답은 마지막 지시의 것이다.
                    let partial = if i + 1 == prompts.len() { partial.as_str() } else { "" };
                    if append_aborted_turn_in(session_file, conversation, prompt, partial).is_ok() {
                        recovered += 1;
                    } else {
                        failed = true;
                    }
                }
            }
        }
        // 대화 파일에 넣지 못했으면 흔적을 남겨 다음에 다시 넣는다.
        if failed {
            let _ = std::fs::rename(&claimed, entry.path());
            continue;
        }
        let _ = std::fs::remove_file(partial_file);
        let _ = std::fs::remove_file(claimed);
    }
    recovered
}

/// 현재 대화를 바꾸거나 지우기 전에 부른다 — 아직 대화에 넣지 못한 턴의 자리를 지금 정한다. 파일이 잡혀 있는 동안
/// 적은 흔적에는 어느 대화인지가 비어 있어, 그대로 두면 새로 연 대화에 들어간다.
fn settle_unsaved_turns(session_file: &Path) {
    recover_interrupted_turns(session_file);
    flush_unsaved_turn(session_file);
    let (Some(prefix), Some(dir)) = (inflight_prefix(session_file), session_file.parent()) else {
        return;
    };
    // 남은 것은 실행 중인 프로세스의 흔적이다 — 비어 있는 자리에 지금 대화를 적어 준다.
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !name.ends_with(".json") {
            continue;
        }
        let trace = std::fs::read_to_string(entry.path()).ok().and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        if let (Some(mut doc), Some(active)) = (trace.filter(|doc| doc["conversation"].is_null()), active_id(session_file)) {
            if doc.is_object() {
                doc["conversation"] = json!(active);
                let _ = write_inflight(&entry.path(), &doc);
            }
        }
    }
}

/// 다른 프로세스가 아직 이 세션으로 실행 중인가 — 그 프로세스의 흔적 파일이 남아 있다.
fn any_turn_in_flight(session_file: &Path) -> bool {
    let (Some(prefix), Some(dir)) = (inflight_prefix(session_file), session_file.parent()) else {
        return false;
    };
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(&prefix) && (name.ends_with(".json") || name.ends_with(".recovering"))
        })
    })
}

/// 활성 대화가 답 없이 끝나 있으면(마지막이 사용자 지시 · 도구 호출 · 도구 결과) `[중단됨]` 답으로 닫는다.
/// 닫았으면 `true`.
///
/// 실행 중 앱이 강제로 끝나면, 흔적 파일이 이미 지워진 뒤(도구 차례마다 이력을 저장한다)라 위의
/// 흔적 복구가 아무것도 넣지 못한다. 그러면 다시 열었을 때 마지막 지시만 덩그러니 남아 무슨 일이
/// 있었는지 알 수 없고, 다음 요청은 `user,user` 로 이어져 엄격한 서버가 거절한다 (39차 QA BUG-007).
/// 다른 프로세스가 이 세션으로 실행 중이면(흔적 파일이 있으면) 건드리지 않는다 — 호스트는 자기 엔진이
/// 실행 중이 아닐 때만 부른다.
pub fn close_unfinished_turn(session_file: &Path) -> bool {
    close_unfinished_turn_with_reason(session_file, None)
}

/// 사용자가 끊은 실행의 턴을 닫는다 — "앱이 종료되어" 가 아니라 사용자가 중지했다고 남긴다.
pub fn close_unfinished_turn_after_user_stop(session_file: &Path) -> bool {
    let reason = crate::i18n::tr("사용자가 실행을 중지했습니다.", "The user stopped the run.");
    close_unfinished_turn_with_reason(session_file, Some(&reason))
}

fn close_unfinished_turn_with_reason(session_file: &Path, stop_reason: Option<&str>) -> bool {
    if any_turn_in_flight(session_file) {
        return false;
    }
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store(session_file);
    let Some(idx) = active_index(&store) else {
        return false;
    };
    let conv = &mut store["conversations"][idx];
    let Some(msgs) = conv["messages"].as_array().cloned() else {
        return false;
    };
    let unfinished = msgs.last().is_some_and(|m| {
        m["role"] == "user"
            || m["role"] == "tool"
            || (m["role"] == "assistant" && m["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty()))
    });
    if !unfinished {
        return false;
    }
    let mut msgs = close_tool_calls(msgs, stop_reason);
    let note = match stop_reason {
        Some(reason) => format!("{reason} {}", crate::i18n::tr("이어서 하려면 다시 요청하세요.", "Ask again to continue.")),
        None => crate::i18n::tr(
            "이전 실행이 끝나기 전에 앱이 종료되어 이 요청의 답을 받지 못했습니다. 이어서 하려면 다시 요청하세요.",
            "The app closed before the previous run finished, so this request got no answer. Ask again to continue.",
        ),
    };
    msgs.push(json!({ "role": "assistant", "content": format!("[중단됨]\n\n{note}") }));
    conv["messages"] = Value::Array(msgs);
    conv["updatedAt"] = json!(epoch_secs().to_string());
    if write_store(session_file, &store).is_err() {
        return false;
    }
    let _ = mirror_to_original(session_file);
    true
}

/// DL-04(코드감사 2026-12-01): 파일이 분명히 있는데 읽기가 실패하면(백신·인덱서·동시
/// 실행 중인 다른 CLI 의 일시 공유 잠금 — `ERROR_SHARING_VIOLATION`) 몇 번 재시도한다.
/// 재시도 전에는 "파일이 없다"와 "있는데 못 읽는다"를 구분하지 않아, 있는데 못 읽을
/// 때도 곧장 빈 스토어로 덮어써 대화 목록 전체가 증발했다.
fn read_to_string_retrying(path: &Path) -> std::io::Result<String> {
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::read_to_string(path) {
            Ok(s) => return Ok(s),
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("read_to_string_retrying: no attempt made")))
}

/// 같은 내용의 백업이 이미 있으면 그 경로 — 읽을 때마다 백업이 쌓이지 않게 한다.
fn existing_backup(session_file: &Path, raw: &str) -> Option<PathBuf> {
    let stem = session_file.file_stem()?.to_string_lossy().into_owned();
    std::fs::read_dir(session_file.parent()?).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with(&format!("{stem}.corrupt-")) && n.ends_with(".bak")
        }) && std::fs::read_to_string(p).is_ok_and(|old| old == raw)
    })
}

/// 읽을 수 없는 세션 파일의 내용을 `<이름>.corrupt-<초>.bak` 로 옆에 보관한다. 같은 내용의 백업이 이미
/// 있으면 새로 만들지 않는다 — 읽기 경로와 저장 경로가 같은 파일을 각각 백업해 같은 내용이 두 벌 생겼다
/// (36차 QA BUG-129-006). 빈 내용은 보관하지 않는다.
pub(crate) fn back_up_corrupt_session(session_file: &Path, raw: &str) {
    if crate::storage::is_blank_state(raw.as_bytes()) {
        let path = session_file.display();
        record_corrupt_notice(
            session_file,
            crate::i18n::tr(
                &format!("대화 기록 파일이 비어 있습니다(저장이 중간에 끊긴 것으로 보입니다). 이 작업 폴더의 이전 대화는 복구할 수 없어 새 대화로 시작합니다. 파일: {path}"),
                &format!("The conversation file is empty (a save was probably interrupted). The earlier chats of this work folder cannot be recovered, so a new chat starts. File: {path}"),
            ),
        );
        return;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (bak, created_new) = match existing_backup(session_file, raw) {
        Some(existing) => (existing, false),
        None => {
            let bak = session_file.with_extension(format!("corrupt-{ts}.bak"));
            if let Err(e) = std::fs::write(&bak, raw) {
                // 없는 백업을 말하지 않는다 (49차 BUG-083).
                let path = session_file.display();
                record_corrupt_notice(
                    session_file,
                    crate::i18n::tr(
                        &format!("대화 기록 파일이 손상되어 읽지 못했고, 원본도 따로 보관하지 못했습니다({e}). 저장되기 전에 이 파일을 다른 곳에 복사해 두세요: {path}"),
                        &format!("The conversation file is damaged and no copy of it could be kept ({e}). Copy this file elsewhere before it is overwritten: {path}"),
                    ),
                );
                return;
            }
            (bak, true)
        }
    };
    let kept = bak.display();
    record_corrupt_notice(
        session_file,
        crate::i18n::tr(
            &format!("대화 기록 파일이 손상되어 읽지 못했습니다. 원본은 {kept} 에 보관했고 새 대화로 시작합니다. 복구하려면 앱을 끈 뒤 그 파일을 고쳐 session.json 으로 되돌리세요."),
            &format!("The conversation file is damaged and could not be read. The original was kept as {kept} and a new chat starts. To recover it, close the app, repair that file and put it back as session.json."),
        ),
    );
    if created_new {
        eprintln!(
            "[session] backed up non-object or unparsable session file to {}",
            bak.display()
        );
    }
}

pub(crate) fn read_store(session_file: &Path) -> Value {
    read_store_for_write(session_file).unwrap_or_else(|e| {
        report_unreadable_once(session_file, &e);
        json!({ "conversations": [] })
    })
}

/// 읽어서 다시 쓰는 곳용 — 파일이 있는데 못 읽으면 `Err`. 빈 저장소로 여기고 쓰면 대화가 통째로 사라진다
/// (DL-04 · 49차 BUG-083). 손상·빈 파일은 안내를 남기고 빈 저장소를 준다.
pub(crate) fn read_store_for_write(session_file: &Path) -> std::io::Result<Value> {
    if !session_file.exists() {
        return Ok(json!({ "conversations": [] }));
    }
    let raw = read_to_string_retrying(session_file).or_else(|e| match e.kind() {
        // 글자가 아닌 바이트 — 잠긴 것이 아니라 손상이다.
        std::io::ErrorKind::InvalidData => std::fs::read(session_file).map(|b| String::from_utf8_lossy(&b).into_owned()),
        std::io::ErrorKind::NotFound => Ok(String::from("{\"conversations\":[]}")),
        _ => Err(e),
    })?;
    if let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
        if v.is_object() && v["conversations"].is_array() {
            return Ok(v);
        }
    }
    back_up_corrupt_session(session_file, &raw);
    Ok(json!({ "conversations": [] }))
}

/// 못 읽는 대화 파일을 파일마다 한 번 알린다. 다시 읽히면 [`is_readable`] 이 기록을 지운다.
fn report_unreadable_once(session_file: &Path, e: &std::io::Error) {
    let first = unreadable_reported().lock().map(|mut set| set.insert(session_file.to_path_buf())).unwrap_or(true);
    if first {
        let path = session_file.display();
        eprintln!(
            "[session] {}",
            crate::i18n::tr(
                &format!("대화 기록 파일을 읽지 못했습니다. 다른 프로그램이 잠그고 있는지 확인하세요. 파일은 바꾸지 않았습니다: {path} ({e})"),
                &format!("Could not read the conversation file. Check whether another program is holding it. The file was not changed: {path} ({e})"),
            )
        );
    }
}

fn unreadable_reported() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// 다른 프로그램이 대화 파일을 잡고 있을 때 저장을 포기하기 전에 기다리는 시간 (49차 BUG-083).
pub const LOCKED_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 3 } else { 20 });

/// 지금 읽을 수 있는가(없는 파일은 읽을 수 있는 것으로 본다).
pub fn is_readable(session_file: &Path) -> bool {
    match std::fs::File::open(session_file).and_then(|mut f| std::io::Read::read(&mut f, &mut [0u8; 1])) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => false,
        _ => {
            if let Ok(mut set) = unreadable_reported().lock() {
                set.remove(session_file);
            }
            true
        }
    }
}

/// 읽기·쓰기가 막힌 까닭.
#[derive(Debug, PartialEq, Eq)]
pub enum Blocked {
    /// 다른 프로그램(백신·편집기·동기화)이 잡고 있다 — 기다리면 풀린다.
    Held,
    /// 접근이 거부됐는데 잡은 쪽이 보이지 않는다 — 몇 번만 더 해 본다.
    Unsure,
    /// 읽기 전용·권한 없음처럼 기다려도 같은 것.
    Permanent,
}

/// 파일을 잡고 있어 난 공유 위반 — Windows 에만 있다.
fn is_sharing_violation(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// 이름을 바꿔 치울 수 있게(삭제 권한으로) 열어 본다. 잡혀 있으면 공유 위반이 난다.
#[cfg(windows)]
fn probe_replace(path: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    std::fs::OpenOptions::new().access_mode(DELETE).share_mode(7).open(path).map(|_| ())
}

#[cfg(not(windows))]
fn probe_replace(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn why_blocked(session_file: &Path, e: &std::io::Error) -> Blocked {
    if is_sharing_violation(e) {
        return Blocked::Held;
    }
    // unix 는 열린 파일도 바꿔 치우므로 접근 거부는 권한 문제다.
    if !cfg!(windows) || e.kind() != std::io::ErrorKind::PermissionDenied {
        return Blocked::Permanent;
    }
    if std::fs::metadata(session_file).is_ok_and(|m| m.permissions().readonly()) {
        return Blocked::Permanent;
    }
    match probe_replace(session_file) {
        // 잡힌 파일로 이름 바꾸기는 공유 위반이 아니라 접근 거부(5)로 온다.
        Err(p) if is_sharing_violation(&p) => Blocked::Held,
        Err(p) if p.kind() != std::io::ErrorKind::NotFound => Blocked::Permanent,
        _ => Blocked::Unsure,
    }
}

/// 지금 다른 프로그램이 잡고 있어 읽을 수 없는가 — 이때만 기다린다.
pub fn is_held_now(session_file: &Path) -> bool {
    !is_readable(session_file) && std::fs::File::open(session_file).is_err_and(|e| is_sharing_violation(&e))
}

/// 대화 파일을 바꾸지 못한 까닭이 다른 프로그램이 잡고 있어서면 그렇게 말하는 글 — 읽을 수는 있어도 바꿔 치우지 못하게
/// 잡은 것도 그렇다.
pub fn held_reason(session_file: &Path, error: &std::io::Error) -> Option<String> {
    (is_held_now(session_file) || matches!(why_blocked(session_file, error), Blocked::Held)).then(|| {
        crate::i18n::tr(
            "다른 프로그램(백업 · 백신 등)이 대화 기록 파일을 잡고 있습니다. 바뀐 것은 없습니다. 잠시 뒤 다시 하세요.",
            "Another program (a backup or antivirus, for example) is holding the conversation file. Nothing was changed. Try again in a moment.",
        )
    })
}

/// 다른 창이 갈라져 나가며 현재 대화를 바꾼 것인가 — `chat` 을 들고 있는 쪽의 대화는 그대로다.
/// 사용자가 대화를 고르면 표시가 지워진다.
pub fn moved_by_fork(session_file: &Path, chat: &str) -> bool {
    let store = read_store(session_file);
    let mark = &store["forkedActive"];
    mark["from"] == chat && mark["chat"] == store["active"]
}

/// 이 프로세스가 메모리에 들고 있는 대화 — 세션 파일 → 대화 id. 저장은 현재 대화가 아니라 이 대화로 간다:
/// 그 사이 다른 실행이 대화를 바꾸거나(`sessions new`) 따로 저장하게 돼도 섞이지 않는다 (49차 BUG-030).
fn bound_chats() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, String>> {
    static BOUND: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, String>>> = std::sync::OnceLock::new();
    BOUND.get_or_init(Default::default)
}

pub fn bind_chat(session_file: &Path, chat: Option<&str>) {
    if let Ok(mut map) = bound_chats().lock() {
        match chat {
            Some(id) => map.insert(session_file.to_path_buf(), id.to_string()),
            None => map.remove(session_file),
        };
    }
}

/// 지금의 현재 대화를 들고 있다고 적는다.
pub fn bind_active_chat(session_file: &Path) {
    bind_chat(session_file, active_id(session_file).as_deref());
}

pub fn bound_chat(session_file: &Path) -> Option<String> {
    bound_chats().lock().ok()?.get(session_file).cloned()
}

/// AGG-001: 크로스 프로세스 세션 파일 락 (RAII — Drop 시 자동 해제). 세션 파일을 읽고 다시 쓰는 곳은
/// 모두 잡는다 — 잠금 없이 이름을 바꾸면 그 사이 저장된 새 메시지가 사라진다(CTX-07).
/// 5초 안에 못 잡으면 잠금 없이 진행한다(저장을 버리지 않는다). 죽은 프로세스의 잠금과 15초 넘은 잠금은 회수한다.
///
/// 잠금 파일에는 `<pid> <임의 값>` 을 적는다 — 내 것일 때만 지운다. 예전 형식(빈 파일)은 시간 규칙만 본다.
pub struct SessionFileLock {
    path: PathBuf,
    /// 내가 잡았을 때 적은 내용.
    owner: Option<String>,
}

/// 잠근 프로세스가 끝났다고 확실히 말할 수 있는가.
fn lock_holder_is_dead(content: &str) -> bool {
    let pid = content.split_whitespace().next().and_then(|p| p.parse::<u32>().ok());
    pid.is_some_and(|pid| !crate::p18_compact::is_os_pid_alive(pid))
}

impl SessionFileLock {
    fn try_take(path: &Path) -> Option<String> {
        let create = || {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).ok()?;
            let owner = format!("{} {}", std::process::id(), uuid::Uuid::new_v4().simple());
            // 적지 못하면 예전 형식(빈 파일)처럼 시간 규칙으로 회수된다.
            let _ = std::io::Write::write_all(&mut file, owner.as_bytes());
            Some(owner)
        };
        if let Some(owner) = create() {
            return Some(owner);
        }
        let held = std::fs::read_to_string(path).unwrap_or_default();
        let dead = lock_holder_is_dead(&held);
        let old = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() > std::time::Duration::from_secs(15));
        // 지우기 직전에 다시 읽는다 — 그 사이 다른 프로세스가 회수해 새로 잡았으면 그대로 둔다.
        if (dead || old) && std::fs::read_to_string(path).unwrap_or_default() == held {
            let _ = std::fs::remove_file(path);
            return create();
        }
        None
    }

    fn prepare(session_file: &Path) -> (PathBuf, std::time::Instant) {
        let path = session_file.with_extension("json.lock");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        (path, std::time::Instant::now() + std::time::Duration::from_secs(5))
    }

    /// 한 번만 해 본다 — 저장은 잠금 없이 하지 않으므로, 못 잡으면 부른 쪽이 쉬었다 다시 온다.
    pub fn try_now(session_file: &Path) -> Option<Self> {
        let (path, _) = Self::prepare(session_file);
        Self::try_take(&path).map(|owner| Self { path, owner: Some(owner) })
    }

    /// 다른 저장이 잠금을 쥐고 있는가(잠금 파일이 있다).
    pub fn is_taken(session_file: &Path) -> bool {
        session_file.with_extension("json.lock").exists()
    }

    /// `acquire` 가 끝내 못 잡았으면 `false`.
    pub fn held(&self) -> bool {
        self.owner.is_some()
    }

    fn require(self) -> std::io::Result<Self> {
        if self.held() {
            Ok(self)
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "the conversation file is being saved by another run"))
        }
    }

    /// 비동기 경로용 — 기다리는 동안 tokio 워커를 양보한다(plan/01 §3.3).
    pub async fn acquire(session_file: &Path) -> Self {
        let (path, deadline) = Self::prepare(session_file);
        loop {
            let owner = Self::try_take(&path);
            if owner.is_some() || std::time::Instant::now() >= deadline {
                return Self { path, owner };
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// 잠금을 실제로 잡았는가 — 5초 안에 못 잡으면 `false`.
    pub fn is_held(&self) -> bool {
        self.owner.is_some()
    }

    pub fn acquire_blocking(session_file: &Path) -> Self {
        let (path, deadline) = Self::prepare(session_file);
        loop {
            let owner = Self::try_take(&path);
            if owner.is_some() || std::time::Instant::now() >= deadline {
                return Self { path, owner };
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// 여러 프로세스가 함께 고치는 상태 파일(`agents.json` · `workers.json`)의 잠금 — 쥔 채로 다시 읽고 고쳐 쓴다.
/// 5초 안에 못 잡으면 알리고 잠금 없이 이어 간다(기록을 버리지 않는다).
pub(crate) fn lock_shared_state(file: &Path) -> SessionFileLock {
    let lock = SessionFileLock::acquire_blocking(file);
    if !lock.held() {
        eprintln!("[state] {} is locked by another process; saving without the lock", file.display());
    }
    lock
}

impl Drop for SessionFileLock {
    fn drop(&mut self) {
        // 오래 걸려 회수당했으면 지금의 잠금은 남의 것이다.
        if self.owner.as_deref().is_some_and(|mine| std::fs::read_to_string(&self.path).is_ok_and(|now| now == mine)) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn write_store(session_file: &Path, v: &Value) -> std::io::Result<()> {
    crate::storage::JsonFile::at(session_file.to_path_buf()).write(v)
}

/// 활성 대화의 위치 — `active` id 가 가리키는 것, 없으면 마지막.
pub fn active_index(store: &Value) -> Option<usize> {
    let convs = store["conversations"].as_array()?;
    if convs.is_empty() {
        return None;
    }
    let by_id = store["active"]
        .as_str()
        .and_then(|id| convs.iter().position(|c| c["id"] == id));
    Some(by_id.unwrap_or(convs.len() - 1))
}

/// 활성 대화의 id — 다른 대화로 바뀌었는지 알아보는 데 쓴다.
pub fn active_id(session_file: &Path) -> Option<String> {
    let store = read_store(session_file);
    store["conversations"][active_index(&store)?]["id"].as_str().map(str::to_string)
}

/// 승인 카드에 사용자가 적은 메모를 모델에게 전달하는 user 메시지의 머리말 (BUG-001).
/// 사용자의 말이므로 화면 복원에서 숨기지 않는다.
pub const PERMISSION_NOTE_PREFIX: &str = "[User note attached to tool approval]";

/// 엔진이 `role: user` 로 대화에 넣는 내부 메시지 — 복원·제목·검색·내보내기에서 숨긴다.
#[cfg(test)]
pub(crate) fn is_internal_synthetic_prompt_for_tests(text: &str) -> bool {
    is_internal_synthetic_prompt(text)
}

pub(crate) fn is_internal_synthetic_prompt(text: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "[Incomplete Response Recovery]",
        "[Empty Response Recovery]",
        "[Todo Continuation]",
        "[Tool Loop Recovery]",
        "[Tool Arguments Recovery]",
        "[No Progress Recovery]",
        "[Context Injection]",
        "[Memory Context]",
        // 39차 QA BUG-002 — 아래는 엔진이 넣지만 빠져 있던 것.
        "[Auto Continue]",
        // 1.2.23 이 저장한 반복 한도 마무리 안내(지금은 대화에 남기지 않지만 이미 저장된 세션을 위해 숨긴다).
        "[Iteration limit reached]",
        "[Completion Verification Failed]",
        "[Context: ",
        // `/goal` 이 다음 반복에 넣는 안내.
        "[/goal 반복 ",
        "편집 실패",
    ];
    let text = text.trim_start();
    PREFIXES.iter().any(|p| text.starts_with(p))
        || crate::p17_recovery::NO_PROGRESS_RECOVERY_HINTS.contains(&text.trim_end())
}

/// 화면에 그릴 글만 — 사용자 글과 비서의 답. system · 도구 원문 · 내부 복구 프롬프트 · 빈 글은 뺀다 (`BUG-031`).
/// 슬래시 명령 결과를 대화에 남기는 글 — 결과 JSON 이 아니라 사람이 읽는 문장이다 (BUG-003).
/// 머리말은 UI 언어를 따른다 (39차 QA BUG-005).
pub fn command_result_text(command: &str, result: &Value, ok: bool) -> String {
    command_result_text_in(crate::i18n::ui_language(), command, result, ok)
}

pub fn command_result_text_in(lang: crate::config::Language, command: &str, result: &Value, ok: bool) -> String {
    let said = ["text", "message", "error", "reason"]
        .iter()
        .find_map(|key| result[*key].as_str().filter(|s| !s.trim().is_empty()));
    let fallback = match (ok, lang) {
        (true, crate::config::Language::Ko) => "완료",
        (false, crate::config::Language::Ko) => "실패",
        (true, _) => "done",
        (false, _) => "failed",
    };
    let summary = said.unwrap_or(fallback);
    match lang {
        crate::config::Language::Ko => format!("/{command} 실행 결과: {summary}"),
        _ => format!("/{command} result: {summary}"),
    }
}

/// 이전 버전이 남긴 `/undo/ 실행 결과: {…}` 를 화면에서는 문장으로 보인다.
fn readable_command_result(text: &str) -> Option<String> {
    let (command, raw) = text.strip_prefix('/')?.split_once("/ 실행 결과: ")?;
    if command.is_empty() || command.contains(char::is_whitespace) {
        return None;
    }
    let result: Value = serde_json::from_str(raw).ok()?;
    let ok = result["ok"].as_bool().unwrap_or(true);
    Some(command_result_text(command, &result, ok))
}

/// 압축 전 대화까지 합친 전체 기록 — 화면 · 제목 · 검색 · 내보내기용. 모델에 보내는 것은 `messages` 다.
pub fn transcript_of(conv: &Value) -> Vec<Value> {
    let mut all = raw_transcript(conv);
    let omitted = conv["archivedOmitted"].as_u64().unwrap_or(0);
    if omitted > 0 {
        all.insert(
            0,
            json!({ "role": "assistant", "content": format!("[보관 한도를 넘어 더 오래된 대화 {omitted}건은 생략되었습니다]") }),
        );
    }
    all
}

/// 보관분 + 압축본 뒤쪽 — 생략 표시는 넣지 않는다(다시 보관할 때 표시가 쌓이지 않게).
fn raw_transcript(conv: &Value) -> Vec<Value> {
    let messages = conv["messages"].as_array().cloned().unwrap_or_default();
    match conv["archived"].as_array() {
        Some(archived) => {
            let covered = conv["archivedCovers"].as_u64().unwrap_or(0) as usize;
            archived.iter().cloned().chain(messages.into_iter().skip(covered)).collect()
        }
        None => messages,
    }
}

/// 보관분에서 긴 글 하나의 상한 — 도구 출력은 화면에 보이지 않으니 더 짧게.
const ARCHIVE_TOOL_CHARS: usize = 2_000;
const ARCHIVE_TEXT_CHARS: usize = 20_000;
/// 보관분 전체의 상한(직렬화 바이트). 넘으면 가장 오래된 것부터 버리고 개수를 `archivedOmitted` 에 센다.
const ARCHIVE_TOTAL_BYTES: usize = 4_000_000;

fn shorten_for_archive(text: &str, limit: usize) -> Option<String> {
    let total = text.chars().count();
    (total > limit).then(|| {
        let head: String = text.chars().take(limit).collect();
        format!("{head}…[원본 {total}자 중 앞 {limit}자만 보관]")
    })
}

/// 보관분이 끝없이 커지지 않게 긴 글을 줄이고 전체 크기를 묶는다. 줄이고 버린 사실은 표시로 남긴다.
fn bound_archive(mut full: Vec<Value>) -> (Vec<Value>, u64) {
    for m in full.iter_mut() {
        let limit = if m["role"] == "tool" { ARCHIVE_TOOL_CHARS } else { ARCHIVE_TEXT_CHARS };
        if let Some(short) = m["content"].as_str().and_then(|t| shorten_for_archive(t, limit)) {
            m["content"] = json!(short);
        }
        if let Some(calls) = m["tool_calls"].as_array_mut() {
            for call in calls {
                if let Some(short) = call["function"]["arguments"].as_str().and_then(|t| shorten_for_archive(t, ARCHIVE_TOOL_CHARS)) {
                    call["function"]["arguments"] = json!(short);
                }
            }
        }
    }
    let size = |m: &Value| m.to_string().len();
    let mut total: usize = full.iter().map(size).sum();
    let mut drop_count = 0usize;
    while total > ARCHIVE_TOTAL_BYTES && drop_count + 1 < full.len() {
        total -= size(&full[drop_count]);
        drop_count += 1;
    }
    full.drain(..drop_count);
    (full, drop_count as u64)
}

/// `messages` 를 압축본으로 바꾸기 **직전에** 부른다. `compacted_len` 은 압축본의 길이로,
/// 그만큼은 `archived` 가 이미 담고 있다는 뜻이다.
pub fn archive_before_compaction(conv: &mut Value, compacted_len: usize) {
    let mut full = raw_transcript(conv);
    full.retain(|m| m["role"] != "system");
    let (full, dropped) = bound_archive(full);
    conv["archived"] = Value::Array(full);
    conv["archivedCovers"] = json!(compacted_len);
    if dropped > 0 {
        let before = conv["archivedOmitted"].as_u64().unwrap_or(0);
        conv["archivedOmitted"] = json!(before + dropped);
    }
}

/// 창을 넘겨 보내지 못한 입력을 활성 대화의 보관분에서 뺀다 — **방금** 보관된 것(보관분의 마지막 사용자 글)일 때만.
/// 호출자는 세션 파일 잠금을 잡고 부른다(`agent::drop_archived_prompt_locked`).
pub fn drop_archived_prompt(session_file: &Path, prompt: &str) -> std::io::Result<()> {
    let mut store = read_store(session_file);
    let Some(i) = active_index(&store) else { return Ok(()) };
    let Some(archived) = store["conversations"][i]["archived"].as_array_mut() else { return Ok(()) };
    let Some(last) = archived.last() else { return Ok(()) };
    // 보관분에는 긴 글이 줄어 들어가 있다 — 같은 규칙으로 줄인 것과 비교한다.
    let stored = shorten_for_archive(prompt, ARCHIVE_TEXT_CHARS).unwrap_or_else(|| prompt.to_string());
    if last["role"] != "user" || last["content"] != stored.as_str() {
        return Ok(());
    }
    archived.pop();
    write_store(session_file, &store)
}

/// 내보내기용 — 보관분을 순서대로 합친 깨끗한 대화 하나. `archived` · `archivedCovers` · `archivedOmitted` 는 뺀다.
pub fn export_clean_record(record: &Value) -> Value {
    let mut clean = record.clone();
    let transcript = transcript_of(record);
    if let Some(obj) = clean.as_object_mut() {
        obj.remove("archived");
        obj.remove("archivedCovers");
        obj.remove("archivedOmitted");
        obj.insert("messages".into(), Value::Array(transcript));
    }
    clean
}

/// `messages` 가 줄었을 때 — 보관분이 덮는 구간도 줄여야 새 메시지가 화면에서 빠지지 않는다.
pub fn clamp_archive_coverage(conv: &mut Value, len: usize) {
    if conv["archivedCovers"].as_u64().is_some_and(|c| c as usize > len) {
        conv["archivedCovers"] = json!(len);
    }
}

/// 소문자로 바꿔 찾되 **원문의 글자 위치**를 돌려준다. `to_lowercase()` 결과의 바이트 위치로 원문을 자르면
/// `İ` · 켈빈 기호처럼 소문자가 다른 길이가 되는 글자에서 글자 중간을 잘라 패닉한다.
fn lowercase_match_char_index(text: &str, query_lower: &str) -> Option<usize> {
    let needle: Vec<char> = query_lower.chars().collect();
    if needle.is_empty() {
        return Some(0);
    }
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).find(|&start| {
        let mut want = needle.iter();
        for c in &chars[start..] {
            for low in c.to_lowercase() {
                match want.next() {
                    Some(w) if *w == low => {}
                    Some(_) => return false,
                    None => return true,
                }
            }
            if want.len() == 0 {
                return true;
            }
        }
        false
    })
}

/// 한 턴의 화면 표지·`[Context: …]` 와 사용자가 카드에 적은 메모는 한 메시지에 모인다. 그 메시지에서 메모 부분 — 메모는 늘 뒤에 붙는다.
fn card_note_after_engine_text(text: &str) -> Option<&str> {
    let start = text.trim_start();
    if !crate::desktop::image_store::starts_with_marker(start) && !start.starts_with("[Context: ") {
        return None;
    }
    text.rfind(&format!("\n\n{PERMISSION_NOTE_PREFIX}\n")).map(|at| &text[at + 2..])
}

/// 압축 요약 머리말 · 동적 `<system-reminder>` · `PRE_PROCESS` 서브 에이전트 주입 블록을 걷어낸
/// 순수 사용자 입력 글 — 화면 복원(`restoreMessages`) · 자동 제목 · 대화 검색 · Markdown 내보내기용.
/// 모델 컨텍스트(`conv["messages"]` · `load_history`)는 원본 그대로 유지한다. 보일 글이 없으면 `None`.
fn without_compaction_preamble(text: &str) -> Option<&str> {
    let text = card_note_after_engine_text(text).unwrap_or(text);
    let mut rest = if let Some(original) = text.strip_prefix(crate::p9_runtime::LATEST_ANCHOR_PREFIX) {
        original
    } else if text.starts_with(crate::p9_runtime::ANCHOR_PREFIX.trim_end()) {
        text.split_once("\n\n---\n")?.1
    } else {
        text
    };
    rest = rest.trim_start();
    // `attach_turn_reminders_to_user_prompt` 가 앞에 붙인 `<system-reminder>...</system-reminder>` 제거
    while let Some(after_open) = rest.strip_prefix("<system-reminder>") {
        if let Some((_, tail)) = after_open.split_once("</system-reminder>") {
            rest = tail.trim_start();
        } else {
            break;
        }
    }
    // 뒤에 붙은 `<system-reminder>` 및 `[Sub-Agent Pre-Process Results]` 블록 제거 (UX-002)
    rest = rest.split("\n\n<system-reminder>").next().unwrap_or(rest);
    rest = rest.split("\n\n[Sub-Agent Pre-Process Results]\n").next().unwrap_or(rest);
    // plan_skydive P0: 스크린샷 표지·생략 문구는 엔진이 붙인 것 — 사용자 글이 아니다. 표지는 병합 메시지의 끝 쪽에 붙는다.
    // P4-3: 도구 이미지 표지(`[Tool Image …]`)도 같다.
    let prefixes = [crate::desktop::image_store::ANY_PREFIX, crate::desktop::image_store::ANY_TOOL_PREFIX];
    if prefixes.iter().any(|p| rest.starts_with(p)) {
        return None;
    }
    if let Some(pos) = prefixes.iter().filter_map(|p| rest.find(&format!("\n\n{p}"))).min() {
        rest = &rest[..pos];
    }
    if rest.starts_with("[Sub-Agent Pre-Process Results]\n") || rest == "[Sub-Agent Pre-Process Results]" {
        return None;
    }
    let rest = rest.trim();
    (!rest.is_empty()).then_some(rest)
}

/// `/goal` 같은 워크플로는 모델에게 줄 지시문으로 바뀌어 저장된다 — 화면 · 제목 · 내보내기에는 사용자가 친 명령으로 보인다.
fn workflow_as_typed(text: &str) -> Option<String> {
    let (name, rest) = text.strip_prefix("[워크플로 /")?.split_once("] 목표: ")?;
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    // 지시문은 글의 끝에 붙는다 — 끝에서부터 찾는다. 사용자가 쓴 글에도 "실행 단계: …" 같은 줄이 있을 수 있다.
    // (지시문의 마지막 줄, 그 앞에 함께 붙는 줄)
    const INSTRUCTIONS: [(&str, Option<&str>); 4] = [
        ("\n위 단계를 순서대로", Some("\n실행 단계: ")),
        ("\nPLAN 모드이므로 실행하지 말고", Some("\n계획 단계: ")),
        ("\n불필요한 변경을 피하고", None),
        ("\n도구를 사용해 작업을 실행하고", None),
    ];
    let (last, before) = INSTRUCTIONS.iter().filter_map(|(line, before)| Some((rest.rfind(line)?, *before))).max_by_key(|(at, _)| *at)?;
    let before = before.or_else(|| matches!(name, "multi-edit" | "ultrawork").then_some("\n서로 다른 파일에서 독립된 부분은"));
    let end = before.and_then(|line| rest[..last].rfind(line)).unwrap_or(last);
    Some(format!("/{name} {}", rest[..end].trim()).trim_end().to_string())
}

/// 화면에 보일 답의 `[중단됨]` 표식을 UI 언어에 맞춘다 (저장 값은 바꾸지 않는다).
pub(crate) fn localize_interrupt_marker(text: &str, korean: bool) -> String {
    if korean { text.to_string() } else { text.replace("[중단됨]", "[Interrupted]") }
}

/// `sessions export` 사본의 답에 있는 `[중단됨]` 표식을 영어로 바꾼다 — 저장 파일은 그대로 둔다.
pub fn localize_interrupt_markers(record: &mut Value) {
    for m in record["messages"].as_array_mut().into_iter().flatten() {
        if m["role"] != "assistant" {
            continue;
        }
        if let Some(text) = m["content"].as_str().map(|t| localize_interrupt_marker(t, false)) {
            m["content"] = json!(text);
        }
    }
}

fn display_messages_of(conv: &Value) -> Vec<Value> {
    let mut shown: Vec<Value> = Vec::new();
    // 길이 제한으로 끊겨 이어 쓴 답은 말풍선 하나다 — 조각 사이의 복구 프롬프트는 숨기고 글을 붙인다.
    // 예전엔 문장 중간에서 말풍선이 나뉘었다 (42차 QA). `last_raw` 는 앞 조각의 공백까지 지닌 원문.
    let mut continuing = false;
    let mut last_raw = String::new();
    for m in transcript_of(conv).iter() {
        let (Some(role), Some(raw)) = (m["role"].as_str(), m["content"].as_str()) else {
            continue;
        };
        if role == "user" && raw.trim_start().starts_with("[Incomplete Response Recovery]") {
            continuing = true;
            continue;
        }
        let mut text = raw.trim();
        if role == "user" {
            let Some(rest) = without_compaction_preamble(text) else {
                continue;
            };
            text = rest;
        }
        if text.is_empty() || !(role == "user" || role == "assistant") {
            continue;
        }
        if role == "user" && is_internal_synthetic_prompt(text) {
            continue;
        }
        let readable = if role == "assistant" { readable_command_result(text) } else { workflow_as_typed(text) };
        if continuing && role == "assistant" {
            if let Some(prev) = shown.last_mut().filter(|p| p["role"] == "assistant") {
                crate::agent::append_dedup_overlap(&mut last_raw, raw);
                prev["content"] = json!(last_raw.trim());
                continuing = false;
                continue;
            }
        }
        continuing = false;
        last_raw = raw.to_string();
        let content = readable.as_deref().unwrap_or(text);
        // BUG-001(46차 QA): 저장된 `[중단됨]` 은 코드가 찾는 고정 표식이라 그대로 두고, 화면에 보일 때만 UI 언어로 바꾼다.
        let content = if role == "assistant" {
            localize_interrupt_marker(content, crate::i18n::ui_language() == crate::config::Language::Ko)
        } else {
            content.to_string()
        };
        shown.push(json!({ "role": role, "content": content }));
    }
    shown
}


/// 활성 대화의 추론 에코 캐시 — 원본 `Session.save` + `mergeReasoningEcho`.
/// 이번 턴 항목(scope·map)을 기존에 합쳐 규칙대로 다시 쓰고, 아무것도 남지 않으면
/// **필드를 지운다**. 경계·검증·마스크는 `reasoning_echo::read_reasoning_echo` 가 판정한다.
pub fn merge_reasoning_echo(
    session_file: &Path,
    scope: &str,
    entries: &[(String, String)],
) -> std::io::Result<usize> {
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store(session_file);
    let Some(i) = active_index(&store) else {
        return Ok(0);
    };
    let conv = &mut store["conversations"][i];
    let messages = conv["messages"].as_array().cloned().unwrap_or_default();
    let mut merged: Vec<Value> = conv["reasoningEcho"].as_array().cloned().unwrap_or_default();
    merged.extend(
        entries
            .iter()
            .map(|(tool_call_id, text)| json!({ "scope": scope, "toolCallId": tool_call_id, "text": text })),
    );
    let kept = crate::reasoning_echo::read_reasoning_echo(&json!(merged), &messages);
    if kept.is_empty() {
        conv.as_object_mut().unwrap().remove("reasoningEcho");
    } else {
        conv["reasoningEcho"] = json!(kept
            .iter()
            .map(|r| json!({ "scope": r.scope, "toolCallId": r.tool_call_id, "text": r.text }))
            .collect::<Vec<_>>());
    }
    write_store(session_file, &store)?;
    Ok(kept.len())
}

/// 원본 저장소 미러 — 원본 확장(C#/TS)이 읽는 자리: `~/.connect-code/sessions/latest-<key>.json`, 레코드 최상위 `id`+`updatedAt` 필수 (asSessionSummary 가 그 두 필드 없는 항목을 조용히 제외 — 실측 왕복 "No sessions"). Rust 규약(session.json) 을 쓰고 **그 결과를 원본 자리에도** 쓴다 (C-5 완료 기준: 원본 확장이 Rust 엔진 세션을 목록에 띄우고 연다).
pub fn original_session_file(workspace: &str) -> PathBuf {
    data_root().join("sessions").join(format!("latest-{}.json", workspace_key(workspace)))
}

/// 세션 파일의 활성 대화 레코드를 원본 규약으로 복사 (C-5) — 경로·필드 둘 다 원본 기준.
pub fn mirror_to_original(session_file: &Path) -> std::io::Result<()> {
    mirror_to_original_for(session_file, None)
}

/// 작업공간 경로를 명시해 원본 규약(`sessions/latest-<key>.json`)으로 복사 (C-5).
pub fn mirror_to_original_for(session_file: &Path, workspace_root: Option<&Path>) -> std::io::Result<()> {
    mirror_store_to_original(&read_store(session_file), session_file, workspace_root)
}

/// 방금 쓴 내용을 들고 있을 때의 미러 — 세션 파일을 다시 읽지 않는다.
pub fn mirror_store_to_original(store: &Value, session_file: &Path, workspace_root: Option<&Path>) -> std::io::Result<()> {
    let Some(i) = active_index(store) else {
        return Ok(()); // 미러할 대화가 없다
    };
    let conv = &store["conversations"][i];
    let (workspace_label, dest) = if let Some(ws) = workspace_root {
        let ws_str = ws.to_string_lossy().into_owned();
        let dest = original_session_file(&ws_str);
        (ws_str, dest)
    } else {
        let folder = session_file
            .parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        // `<slug>-<16hex>` 구조면 이미 계산된 workspace key 를 재사용한다 (이중 해싱 방지).
        let dest = match folder.rsplit_once('-') {
            Some((_, hex)) if hex.len() == 16 && hex.chars().all(|c| c.is_ascii_hexdigit()) => {
                data_root().join("sessions").join(format!("latest-{hex}.json"))
            }
            _ => original_session_file(&folder),
        };
        (folder, dest)
    };
    /// 대화 본문을 복사하지 않고 빌려 쓴다.
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Mirror<'a> {
        created_at: &'a Value,
        id: &'a Value,
        messages: &'a Value,
        updated_at: &'a Value,
        workspace_root: String,
    }
    let record = Mirror {
        created_at: &conv["createdAt"],
        id: &conv["id"],
        messages: &conv["messages"],
        updated_at: &conv["updatedAt"],
        workspace_root: workspace_label,
    };
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    crate::storage::atomic_write_with(&dest, |w| Ok(serde_json::to_writer_pretty(w, &record)?)).map(|_| ())
}

/// 활성 대화에 남은 캐시 항목 — 시작 시 프로바이더에 준다 (원본 `persistedReasoning`).
pub fn reasoning_echo_records(session_file: &Path) -> Vec<crate::reasoning_echo::EchoRecord> {
    let store = read_store(session_file);
    match active_index(&store) {
        Some(i) => {
            let conv = &store["conversations"][i];
            let messages = conv["messages"].as_array().cloned().unwrap_or_default();
            crate::reasoning_echo::read_reasoning_echo(&conv["reasoningEcho"], &messages)
        }
        None => Vec::new(),
    }
}

/// 단독 정제 — `merge_reasoning_echo(file, "", &empty)` 와 같다 (빈 맵이면 합칠 것이 없다).
pub fn prune_reasoning_echo(session_file: &Path) -> std::io::Result<usize> {
    merge_reasoning_echo(session_file, "", &[])
}

/// 활성 대화의 화면용 글 목록 — 원본 `restoreMessages` 의 `value`.
pub fn active_display_messages(session_file: &Path) -> Vec<Value> {
    let store = read_store(session_file);
    match active_index(&store) {
        Some(i) => display_messages_of(&store["conversations"][i]),
        None => Vec::new(),
    }
}

/// 새 대화를 연다 — 지금 대화는 목록에 남는다(보관). 지금 대화가 비어 있으면 그것을 그대로 쓴다
/// (빈 대화가 목록에 쌓이지 않게).
pub fn start_new_conversation(session_file: &Path) -> std::io::Result<String> {
    settle_unsaved_turns(session_file);
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store_for_write(session_file)?;
    // 사용자가 대화를 골랐다 — 따로 저장하며 남긴 표시는 끝났다.
    store.as_object_mut().map(|o| o.remove("forkedActive"));
    if let Some(i) = active_index(&store) {
        let conv = &store["conversations"][i];
        if display_messages_of(conv).is_empty() {
            let id = conv["id"].as_str().unwrap_or("").to_string();
            if !id.is_empty() {
                store["active"] = json!(id);
                write_store(session_file, &store)?;
                return Ok(id);
            }
        }
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let now = epoch_secs().to_string();
    if let Some(convs) = store["conversations"].as_array_mut() {
        convs.push(json!({ "id": id, "createdAt": now, "updatedAt": now, "messages": [] }));
    }
    store["active"] = json!(id);
    write_store(session_file, &store)?;
    Ok(id)
}

/// 고른 대화를 활성으로 올린다. 그런 id 가 없으면 `false` (파일은 그대로).
pub fn activate_conversation(session_file: &Path, id: &str) -> std::io::Result<bool> {
    settle_unsaved_turns(session_file);
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store_for_write(session_file)?;
    let found = store["conversations"]
        .as_array()
        .map(|a| a.iter().any(|c| c["id"] == id))
        .unwrap_or(false);
    if !found {
        return Ok(false);
    }
    store.as_object_mut().map(|o| o.remove("forkedActive"));
    store["active"] = json!(id);
    write_store(session_file, &store)?;
    Ok(true)
}

/// 세션 목록 — 원본 `sessionList` 의 항목 모양(`id · title · updatedAt · messageCount · active`).
/// 최근 것이 위. 빈 대화는 활성일 때만 보인다.
/// 지금 대화(active) 의 id — 원본 세션 선택기가 전환 메시지를 그릴 때 쓴다.
pub fn active_conversation_id(session_file: &Path) -> Option<String> {
    let store = read_store(session_file);
    active_index(&store)
        .and_then(|i| store["conversations"][i]["id"].as_str().map(|s| s.to_string()))
}

/// 활성 대화의 제목 (원본 `sessionTitle(active)`).
pub fn active_conversation_title(session_file: &Path) -> Option<String> {
    let store = read_store(session_file);
    let i = active_index(&store)?;
    let c = &store["conversations"][i];
    let t = conversation_title(c);
    if t.is_empty() { None } else { Some(t) }
}

/// 동시에 실행해 따로 저장하는 대화의 제목 — 저장된 다른 대화와 겹치지 않게 번호를 붙인다.
pub(crate) fn fork_title(original: &Value, stored: &[Value]) -> String {
    let label = crate::i18n::tr("동시에 실행한 대화", "run at the same time");
    let title = conversation_title(original);
    // 갈라진 대화가 또 갈라져도 표시는 하나다.
    let base: String = title.split(&format!("({label}")).next().unwrap_or("").trim_end().chars().take(90).collect();
    let taken: Vec<String> = stored.iter().map(conversation_title).collect();
    let mut number = 1;
    loop {
        let mark = if number == 1 { format!("({label})") } else { format!("({label} {number})") };
        let title = format!("{base} {mark}").trim().to_string();
        if !taken.contains(&title) {
            return title;
        }
        number += 1;
    }
}

/// 대화 제목 계산 — 사용자 지정 `title` 필드가 있으면 최우선, 없으면 첫 사용자 글 앞 60자.
pub(crate) fn conversation_title(c: &Value) -> String {
    if let Some(custom) = c.get("title").and_then(|v| v.as_str()).map(|s| s.trim()) {
        if !custom.is_empty() {
            return custom.chars().take(120).collect();
        }
    }
    display_messages_of(c)
        .iter()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|s| s.chars().take(60).collect())
        .unwrap_or_default()
}

/// 대화 이름 바꾸기 (`ui-session rename <id> b64:<title>` — 원본 `store.renameById`).
pub fn rename_conversation(session_file: &Path, id: &str, new_title: &str) -> std::io::Result<bool> {
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store_for_write(session_file)?;
    let Some(convs) = store["conversations"].as_array_mut() else {
        return Ok(false);
    };
    let Some(conv) = convs.iter_mut().find(|c| c["id"].as_str() == Some(id)) else {
        return Ok(false);
    };
    let trimmed = new_title.trim();
    if trimmed.is_empty() {
        if let Some(obj) = conv.as_object_mut() {
            obj.remove("title");
        }
    } else {
        conv["title"] = json!(trimmed);
    }
    write_store(session_file, &store)?;
    let _ = mirror_to_original(session_file);
    Ok(true)
}

/// 대화 삭제 (`ui-session delete <id>`). 삭제된 대화가 활성이었으면 다음 최신 대화로 자동 전환한다.
pub fn delete_conversation(session_file: &Path, id: &str) -> std::io::Result<bool> {
    settle_unsaved_turns(session_file);
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store_for_write(session_file)?;
    let was_active = store["active"].as_str() == Some(id);
    let Some(convs) = store["conversations"].as_array_mut() else {
        return Ok(false);
    };
    let before = convs.len();
    convs.retain(|c| c["id"].as_str() != Some(id));
    if convs.len() == before {
        return Ok(false);
    }
    if was_active {
        let next_id = convs
            .iter()
            .max_by_key(|c| {
                (
                    c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false) as u8,
                    epoch_field(c, "updatedAt").or_else(|| epoch_field(c, "createdAt")).unwrap_or(0),
                )
            })
            .and_then(|c| c["id"].as_str())
            .map(String::from);
        match next_id {
            Some(nid) => store["active"] = json!(nid),
            None => {
                if let Some(obj) = store.as_object_mut() {
                    obj.remove("active");
                }
            }
        }
    }
    note_deleted(&mut store, id);
    write_store(session_file, &store)?;
    forget_kept_turns_of(session_file, id);
    let _ = mirror_to_original(session_file);
    Ok(true)
}

/// 대화 상단 고정 토글 (`ui-session pin <id>`). 변경된 `pinned` 상태를 반환.
pub fn toggle_pin_conversation(session_file: &Path, id: &str) -> std::io::Result<Option<bool>> {
    let _lock = SessionFileLock::acquire_blocking(session_file);
    let mut store = read_store_for_write(session_file)?;
    let Some(convs) = store["conversations"].as_array_mut() else {
        return Ok(None);
    };
    let Some(conv) = convs.iter_mut().find(|c| c["id"].as_str() == Some(id)) else {
        return Ok(None);
    };
    let next = !conv.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
    conv["pinned"] = json!(next);
    write_store(session_file, &store)?;
    Ok(Some(next))
}

/// 대화 제목 및 전체 메시지 본문 키워드 검색.
pub fn search_conversations(session_file: &Path, query: &str) -> Vec<Value> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return list_conversations(session_file);
    }
    let store = read_store(session_file);
    let active = active_index(&store);
    let Some(convs) = store["conversations"].as_array() else {
        return Vec::new();
    };
    let mut rows: Vec<(bool, u64, Value)> = Vec::new();
    for (i, c) in convs.iter().enumerate() {
        let shown = display_messages_of(c);
        let is_active = Some(i) == active;
        if shown.is_empty() && !is_active {
            continue;
        }
        let title = conversation_title(c);
        let title_hit = title.to_lowercase().contains(&q);
        let body_hit = shown.iter().find_map(|m| {
            let txt = m["content"].as_str()?;
            let char_idx = lowercase_match_char_index(txt, &q)?;
            let start = char_idx.saturating_sub(24);
            let excerpt: String = txt.chars().skip(start).take(120).collect();
            Some(excerpt.split_whitespace().collect::<Vec<_>>().join(" "))
        });
        if !title_hit && body_hit.is_none() {
            continue;
        }
        let pinned = c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
        let updated = epoch_field(c, "updatedAt").or_else(|| epoch_field(c, "createdAt")).unwrap_or(0);
        let created = epoch_field(c, "createdAt").unwrap_or(updated);
        rows.push((
            pinned,
            updated,
            json!({
                "id": c["id"],
                "title": title,
                "createdAt": epoch_to_iso(created),
                "updatedAt": epoch_to_iso(updated),
                "messageCount": shown.len(),
                "active": is_active,
                "pinned": pinned,
                "matchExcerpt": body_hit.unwrap_or_default(),
            }),
        ));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    rows.into_iter().map(|(_, _, v)| v).collect()
}

/// 활성 대화 이름 바꾸기 (`/rename <title>` 슬래시 명령).
pub fn rename_active_conversation(session_file: &Path, new_title: &str) -> std::io::Result<bool> {
    let Some(id) = active_conversation_id(session_file) else {
        return Ok(false);
    };
    rename_conversation(session_file, &id, new_title)
}

pub fn list_conversations(session_file: &Path) -> Vec<Value> {
    let store = read_store(session_file);
    let active = active_index(&store);
    let Some(convs) = store["conversations"].as_array() else { return Vec::new() };
    let mut rows: Vec<(bool, u64, Value)> = convs
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let shown = display_messages_of(c);
            let is_active = Some(i) == active;
            if shown.is_empty() && !is_active {
                return None;
            }
            let title = conversation_title(c);
            let pinned = c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
            let updated = epoch_field(c, "updatedAt").or_else(|| epoch_field(c, "createdAt")).unwrap_or(0);
            let created = epoch_field(c, "createdAt").unwrap_or(updated);
            let snippet: String = shown
                .iter()
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(360)
                .collect();
            let mut row = json!({
                "id": c["id"],
                "title": title,
                "createdAt": epoch_to_iso(created),
                "updatedAt": epoch_to_iso(updated),
                "messageCount": shown.len(),
                "active": is_active,
                "pinned": pinned,
                "snippet": snippet,
            });
            if let Some(ws) = c.get("workspaceRoot").and_then(|v| v.as_str()) {
                if !ws.is_empty() {
                    row["workspaceRoot"] = json!(ws);
                }
            }
            Some((pinned, updated, row))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    rows.into_iter().map(|(_, _, v)| v).collect()
}

/// `sessions export` — 원본 `FileSessionStore.load` 의 Rust 대응. 파일이 없거나 읽을 수
/// 없거나 형식이 깨지면 `None` — 부르는 쪽이 사람의 말로 말한다 (QA v47 BUG-006).
pub fn export_record(session_file: &Path) -> Option<Value> {
    if !session_file.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(session_file).ok()?;
    // B-6: 메모장 등이 붙인 UTF-8 BOM 때문에 내보내기가 조용히 실패하지 않게 한다.
    let store: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let i = active_index(&store)?;
    store["conversations"][i].as_object().map(|c| Value::Object(c.clone()))
}

/// 원본 `exportMarkdown` — 세션 파일은 건드리지 않는다 (여기서 지우면 대화를 이어갈 수 없고,
/// 내보내기가 **데이터를 바꾸는** 명령이 된다). 바꾸는 것은 보여 주는 방식뿐이다.
pub fn export_markdown(record: &Value) -> String {
    // 원본은 system 을 뺀 모든 메시지를 그대로 옮긴다 (도구 결과 포함).
    // 길이 제한으로 이어 쓴 답은 화면 복원과 같이 한 절로 합친다 (43차 QA).
    let mut body: Vec<String> = Vec::new();
    let mut continuing = false;
    for m in transcript_of(record).iter() {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let raw = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
        if role == "system" {
            continue;
        }
        let shown = if role == "user" {
            let raw = card_note_after_engine_text(raw).unwrap_or(raw);
            if is_internal_synthetic_prompt(raw.trim()) {
                continuing |= raw.trim_start().starts_with("[Incomplete Response Recovery]");
                continue;
            }
            let Some(rest) = without_compaction_preamble(raw) else {
                continue;
            };
            rest
        } else {
            raw
        };
        if std::mem::take(&mut continuing) && role == "assistant" {
            if let Some(prev) = body.last_mut().filter(|p| p.starts_with("## assistant\n")) {
                crate::agent::append_dedup_overlap(prev, shown);
                continue;
            }
        }
        let typed = (role == "user").then(|| workflow_as_typed(shown)).flatten();
        body.push(format!("## {role}\n\n{}", typed.as_deref().unwrap_or(shown)));
    }
    let field = |k: &str| record.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    // BUG-015: updatedAt 이 숫자 문자열(epoch 초)로 저장된 경우도 ISO-8601 로 변환한다.
    let updated = record
        .get("updatedAt")
        .and_then(|v| match v {
            Value::String(s) => Some(s.parse::<u64>().map(epoch_to_iso).unwrap_or_else(|_| s.clone())),
            Value::Number(n) => n.as_u64().map(epoch_to_iso),
            _ => None,
        })
        .unwrap_or_default();
    // 전체점검 QA item10: json 내보내기는 레코드를 그대로 찍어 `/rename` 이 바꾼 title 을 반영하지만,
    // markdown 쪽은 헤더를 직접 조립하면서 title 필드를 아예 참조하지 않아 이름을 바꿔도 그대로였다.
    // 값이 없는 항목은 빈 칸으로 두지 않고 줄째 뺀다 (F-5 QA BUG-005).
    let header: String = [
        ("Title", field("title")),
        ("Profile", field("activeProfileId")),
        ("Mode", field("mode")),
        ("Updated", updated),
    ]
    .iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(k, v)| format!("- {k}: {v}\n"))
    .collect();
    format!("# Connect Code Session {}\n\n{header}\n{}\n", field("id"), body.join("\n\n"))
}

fn epoch_field(conv: &Value, key: &str) -> Option<u64> {
    match &conv[key] {
        Value::String(s) => s.trim().parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

/// 활성 대화를 마지막으로 저장한 시각(에포크 초). 모르면 0.
pub fn active_updated_at(session_file: &Path) -> u64 {
    let store = read_store(session_file);
    active_index(&store)
        .and_then(|i| epoch_field(&store["conversations"][i], "updatedAt"))
        .unwrap_or(0)
}

pub fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// epoch 초 → `YYYY-MM-DDTHH:MM:SSZ` (UTC). 화면이 `Date.parse` 로 읽는다.
pub fn epoch_to_iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // civil-from-days (Howard Hinnant) — 1970-01-01 기준 일수를 그레고리력으로.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    fn lane_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 49차 BUG-042: 0바이트 대화 파일은 "아직 없음" 이 아니라 손상이다 — 한 번 알리고 빈 백업은 만들지 않는다.
    #[test]
    fn an_empty_chat_file_is_reported_once_without_a_backup() {
        let dir = lane_dir("empty-chat");
        let file = dir.join("session.json");
        std::fs::write(&file, "  \n").unwrap();
        assert_eq!(read_store(&file)["conversations"], json!([]));
        let notice = take_corrupt_notice(&file).expect("told once");
        assert!(notice.contains("session.json"), "{notice}");
        assert_eq!(read_store(&file)["conversations"], json!([]));
        assert!(take_corrupt_notice(&file).is_none(), "not told twice");
        assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".bak")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-083: 잠긴 대화 파일을 빈 대화로 여기고 쓰지 않는다.
    #[cfg(windows)]
    #[test]
    fn a_locked_chat_file_is_not_rewritten_as_empty() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = lane_dir("locked-chat");
        let file = dir.join("session.json");
        append_aborted_turn(&file, "keep me", "").unwrap();
        let before = std::fs::read(&file).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        assert!(!is_readable(&file));
        assert!(read_store_for_write(&file).is_err());
        assert!(start_new_conversation(&file).is_err());
        assert!(append_aborted_turn(&file, "another", "").is_err());
        assert!(rename_conversation(&file, "x", "new name").is_err(), "not \"no such chat\"");
        assert!(activate_conversation(&file, "x").is_err() && delete_conversation(&file, "x").is_err());
        let error = toggle_pin_conversation(&file, "x").unwrap_err();
        assert!(held_reason(&file, &error).is_some());
        assert!(take_corrupt_notice(&file).is_none(), "no backup is claimed");
        drop(held);
        assert!(held_reason(&file, &std::io::Error::other("disk full")).is_none());
        // 읽는 것은 허락하고 바꿔 치우는 것만 막는 프로그램.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
        assert!(is_readable(&file));
        let error = start_new_conversation(&file).unwrap_err();
        assert!(held_reason(&file, &error).is_some(), "{error}");
        drop(held);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-083: 파일이 잡힌 동안 받아 둔 답은 어느 대화의 것인지 적혀 있지 않다 — 대화를 바꾸기 전에 그 대화에 넣는다.
    #[test]
    fn an_answer_kept_without_a_chat_goes_to_the_chat_open_before_a_switch() {
        let dir = lane_dir("kept-then-switched");
        let file = dir.join("session.json");
        let said = |id: &str| -> Vec<String> {
            let store = read_store(&file);
            let chat = store["conversations"].as_array().unwrap().iter().find(|c| c["id"] == id).cloned().unwrap_or_default();
            chat["messages"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_str().map(String::from)).collect()
        };
        let keep = |question: &str, pid: u32| {
            let turn = [json!({ "role": "user", "content": question }), json!({ "role": "assistant", "content": "late answer" })];
            let doc = json!({ "conversation": null, "prompts": [question], "messages": turn, "finished": true, "turn": question });
            write_inflight(&inflight_path(&file, pid).unwrap(), &doc).unwrap();
        };
        let store = json!({ "active": "a", "conversations": [
            { "id": "a", "messages": [{ "role": "user", "content": "first" }, { "role": "assistant", "content": "ok" }] },
            { "id": "b", "messages": [{ "role": "user", "content": "other" }, { "role": "assistant", "content": "ok" }] },
        ] });
        std::fs::write(&file, store.to_string()).unwrap();

        keep("before new", 4_000_000);
        let new = start_new_conversation(&file).unwrap();
        assert_eq!(said("a"), ["first", "ok", "before new", "late answer"]);
        assert!(said(&new).is_empty());

        assert!(activate_conversation(&file, "b").unwrap());
        // 이 프로세스가 들고 있던 것도 같다.
        keep("before choosing", std::process::id());
        assert!(activate_conversation(&file, "a").unwrap());
        assert_eq!(said("b"), ["other", "ok", "before choosing", "late answer"]);
        assert_eq!(said("a").len(), 4);

        keep("before deleting", 4_000_000);
        assert!(delete_conversation(&file, "a").unwrap());
        assert_eq!(said("b").len(), 4, "it belonged to the deleted chat");

        // 아직 실행 중인 프로세스의 흔적에는 자리만 적어 준다.
        let open = active_id(&file).unwrap();
        let live = inflight_path(&file, std::process::id()).unwrap();
        write_inflight(&live, &json!({ "conversation": null, "prompts": ["running"] })).unwrap();
        start_new_conversation(&file).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&live).unwrap()).unwrap();
        assert_eq!(doc["conversation"], open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 켜져 있는 엔진이 들고 있던 문답은 그 대화를 지우면 함께 사라진다 — 다음에 열린 대화에 들어가 모델에게도 갔다.
    #[test]
    fn an_answer_kept_for_a_deleted_chat_goes_into_no_other_chat() {
        let dir = lane_dir("kept-then-deleted");
        let file = dir.join("session.json");
        let chat = |id: &str| json!({ "id": id, "messages": [{ "role": "user", "content": id }, { "role": "assistant", "content": "ok" }] });
        std::fs::write(&file, json!({ "active": "a", "conversations": [chat("a"), chat("b")] }).to_string()).unwrap();
        let turn = [json!({ "role": "user", "content": "secret" }), json!({ "role": "assistant", "content": "late" })];
        let finished = json!({ "conversation": "a", "prompts": ["secret"], "messages": turn, "finished": true, "turn": "t" });
        // 다른 프로그램이 돌리는 엔진 대신, 늘 켜져 있는 프로세스의 번호를 쓴다.
        let live = inflight_path(&file, if cfg!(windows) { 4 } else { 1 }).unwrap();
        write_inflight(&live, &finished).unwrap();
        assert!(has_kept_turn(&file));
        assert!(delete_conversation(&file, "a").unwrap());
        assert!(!live.exists() && !has_kept_turn(&file));
        // 죽은 실행이 그 대화에서 하던 것도 넣지 않는다.
        write_inflight(&inflight_path(&file, 4_000_000).unwrap(), &json!({ "conversation": "a", "prompts": ["secret"] })).unwrap();
        recover_interrupted_turns_with(&file, |_| false);
        assert!(was_deleted(&file, "a") && !was_deleted(&file, "b"));
        assert_eq!(read_store(&file)["conversations"], json!([chat("b")]));
        // 지운 **뒤에** 받은 답은 잃지 않는다 — 엔진이 잠긴 파일을 다시 읽지 못해 아직 지운 대화를 들고 있을 때다.
        write_inflight(&inflight_path(&file, std::process::id()).unwrap(), &finished).unwrap();
        assert!(flush_unsaved_turn(&file) && !has_kept_turn(&file));
        assert_eq!(read_store(&file)["conversations"][0]["messages"][3]["content"], "late");
        // 같은 id 로 다시 생긴 대화는 지운 대화가 아니다.
        let mut store = read_store(&file);
        store["conversations"].as_array_mut().unwrap().push(chat("a"));
        write_store(&file, &store).unwrap();
        assert!(!was_deleted(&file, "a"));
        assert!(delete_conversation(&file, "a").unwrap() && was_deleted(&file, "a"));
        for n in 0..30 {
            note_deleted_for_test(&file, &format!("x{n}"));
        }
        assert_eq!(read_store(&file)["deletedChats"].as_array().unwrap().len(), DELETED_CHATS_KEPT);
        assert!(was_deleted(&file, "x29") && !was_deleted(&file, "a"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn note_deleted_for_test(file: &Path, chat: &str) {
        let mut store = read_store(file);
        note_deleted(&mut store, chat);
        write_store(file, &store).unwrap();
    }

    /// 49차 BUG-083: 저장만 못 한 답은 다음에 `[중단됨]` 표시 없이 넣는다 — 같은 프로세스에서도, 다시 켠 뒤에도.
    #[test]
    fn an_answer_that_could_not_be_saved_is_added_later_as_it_was() {
        let dir = lane_dir("unsaved-turn");
        let file = dir.join("session.json");
        let turn = |q: &str| [json!({ "role": "user", "content": q }), json!({ "role": "assistant", "content": "full answer" })];
        mark_turn_in_flight(&file, "same process");
        assert!(!has_kept_turn(&file), "아직 답을 받는 중이다");
        keep_unsaved_turn(&file, &turn("same process")).unwrap();
        assert!(has_kept_turn(&file));
        assert!(flush_unsaved_turn(&file));
        assert!(!has_kept_turn(&file));
        keep_unsaved_turn(&file, &turn("after restart")).unwrap();
        let own = inflight_path(&file, std::process::id()).unwrap();
        std::fs::rename(&own, inflight_path(&file, 999_999).unwrap()).unwrap();
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 1);
        let store = read_store(&file);
        let said: Vec<&str> = store["conversations"][0]["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect();
        assert_eq!(said, ["same process", "full answer", "after restart", "full answer"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    /// 따로 적어 두지 못했으면 그렇게 알 수 있어야 한다 — "다음에 넣는다"고 말할 수 없다.
    #[test]
    fn keeping_a_turn_reports_a_folder_that_cannot_be_written() {
        let dir = lane_dir("keep-fails");
        std::fs::write(dir.join("not-a-folder"), b"x").unwrap();
        let file = dir.join("not-a-folder").join("session.json");
        assert!(keep_unsaved_turn(&file, &[json!({ "role": "user", "content": "q" })]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-030: 따로 저장 중인 실행이 죽으면 그 지시는 현재 대화가 아니라 따로 만든 대화에 남는다.
    #[test]
    fn a_crash_after_a_fork_is_recovered_into_the_forked_chat() {
        let dir = lane_dir("fork-trace");
        let file = dir.join("session.json");
        let store = json!({ "active": "a", "conversations": [{ "id": "a", "messages": [] }, { "id": "b", "messages": [] }] });
        std::fs::write(&file, store.to_string()).unwrap();
        bind_chat(&file, Some("b"));
        mark_turn_in_flight(&file, "from the second run");
        let own = inflight_path(&file, std::process::id()).unwrap();
        std::fs::rename(&own, inflight_path(&file, 999_999).unwrap()).unwrap();
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 1);
        let store = read_store(&file);
        assert_eq!(store["conversations"][0]["messages"], json!([]));
        assert_eq!(store["conversations"][1]["messages"][0]["content"], json!("from the second run"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B-09: 데이터 폴더가 파일이면 실행 전에 사유와 함께 실패하고, 쓸 수 있으면 흔적을 남기지 않는다.
    #[test]
    fn data_root_writability_check_reports_a_blocked_root_and_leaves_no_probe() {
        let base = std::env::temp_dir().join(format!("connect-b09-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let ok_root = base.join("ok");
        {
            let _g = TestRootGuard::set(&ok_root);
            assert!(check_data_root_writable().is_ok());
            let left: Vec<_> = std::fs::read_dir(&ok_root).unwrap().flatten().collect();
            assert!(left.is_empty(), "probe file must be removed");
        }
        let blocked = base.join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let _g = TestRootGuard::set(&blocked);
        let err = check_data_root_writable().unwrap_err();
        assert!(err.contains("blocked"), "{err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn command_results_are_stored_and_shown_as_sentences() {
        use crate::config::Language::{En, Ko};
        let undo = json!({ "ok": true, "message": "되돌리기 완료: 1개 파일 (a.txt)", "restored": ["a.txt"] });
        assert_eq!(command_result_text_in(Ko, "undo", &undo, true), "/undo 실행 결과: 되돌리기 완료: 1개 파일 (a.txt)");
        assert_eq!(command_result_text_in(Ko, "goal", &json!({ "status": "done" }), true), "/goal 실행 결과: 완료");
        assert_eq!(command_result_text_in(Ko, "goal", &json!({}), false), "/goal 실행 결과: 실패");
        // 39차 BUG-005 — 영문 UI.
        assert_eq!(command_result_text_in(En, "goal", &json!({}), false), "/goal result: failed");
        assert_eq!(command_result_text_in(En, "status", &json!({ "text": "x" }), true), "/status result: x");
        // 이전 버전의 기록 — 화면 언어의 머리말로 다시 쓴다.
        let old = format!("/undo/ 실행 결과: {undo}");
        assert_eq!(readable_command_result(&old), Some(command_result_text("undo", &undo, true)));
        for other in ["/usr/bin/ 실행 결과: 없음", "그냥 답", "/a b/ 실행 결과: {}"] {
            assert_eq!(readable_command_result(other), None, "{other}");
        }
        let conv = json!({ "messages": [
            { "role": "assistant", "content": old },
            { "role": "user", "content": "/undo/ 실행 결과: {}" },
        ] });
        let shown = display_messages_of(&conv);
        assert_eq!(shown[0]["content"], command_result_text("undo", &undo, true));
        assert_eq!(shown[1]["content"], "/undo/ 실행 결과: {}", "사용자가 친 글은 그대로");
    }

    fn tmp_session(tag: &str, body: &Value) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-sess-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        std::fs::write(&file, body.to_string()).unwrap();
        file
    }

    /// 39차 QA BUG-007 — 강제 종료로 답 없이 남은 차례(지시 · 도구 호출 · 결과로 끝남)를 `[중단됨]` 답으로
    /// 닫는다. 끝난 대화와 다른 프로세스가 실행 중인 대화(흔적 파일)는 건드리지 않는다.
    #[test]
    fn unanswered_tool_calls_in_the_middle_of_a_saved_conversation_are_closed_once() {
        let call = json!({ "id": "c1", "type": "function", "function": { "name": "read_file", "arguments": "{}" } });
        let dir = std::env::temp_dir().join(format!("cc-unanswered-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let messages = json!([
            { "role": "user", "content": "a" },
            { "role": "assistant", "content": "", "tool_calls": [call] },
            { "role": "user", "content": "b" },
            { "role": "assistant", "content": "done" },
        ]);
        std::fs::write(&file, json!({ "conversations": [{ "messages": messages }] }).to_string()).unwrap();
        assert!(repair_unanswered_tool_calls(&file));
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let msgs = saved["conversations"][0]["messages"].as_array().unwrap();
        assert_eq!((msgs.len(), msgs[2]["tool_call_id"].as_str(), msgs[3]["content"].as_str()), (5, Some("c1"), Some("b")));
        assert!(!repair_unanswered_tool_calls(&file), "온전한 대화는 다시 쓰지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unfinished_turns_left_by_a_crash_are_closed_once() {
        let call = json!({ "id": "c1", "type": "function", "function": { "name": "write_file", "arguments": "{}" } });
        let file = tmp_session("unfinished", &json!({ "conversations": [{ "id": "a", "messages": [
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "done" },
            { "role": "user", "content": "make big file" },
            { "role": "assistant", "content": "", "tool_calls": [call] },
        ] }] }));
        assert!(close_unfinished_turn(&file));
        let msgs = read_store(&file)["conversations"][0]["messages"].as_array().unwrap().clone();
        let roles: Vec<&str> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "user", "assistant", "tool", "assistant"], "{msgs:?}");
        assert!(msgs[5]["content"].as_str().unwrap().starts_with("[중단됨]"));
        let shown = active_display_messages(&file);
        assert!(shown.last().unwrap()["content"].as_str().map(|c| c.contains("[중단됨]") || c.contains("[Interrupted]")).unwrap());
        // 두 번째 호출은 아무것도 하지 않는다.
        assert!(!close_unfinished_turn(&file));

        // 사용자 지시만 남은 경우도 닫는다 — 다음 요청이 user,user 가 되지 않게.
        let only_user = tmp_session("unfinished-user", &json!({ "conversations": [{ "id": "a", "messages": [
            { "role": "user", "content": "lonely" },
        ] }] }));
        assert!(close_unfinished_turn(&only_user));
        assert_eq!(read_store(&only_user)["conversations"][0]["messages"][1]["role"], "assistant");

        // 사용자가 끊은 실행이면 도구 결과 자리와 닫는 글 모두 앱 종료가 아니라 중지라고 적는다.
        let stopped = tmp_session("unfinished-stopped", &json!({ "conversations": [{ "id": "a", "messages": [
            { "role": "user", "content": "run it" },
            { "role": "assistant", "content": "", "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }] },
        ] }] }));
        assert!(close_unfinished_turn_after_user_stop(&stopped));
        let msgs = read_store(&stopped)["conversations"][0]["messages"].as_array().unwrap().clone();
        for m in &msgs[2..] {
            let text = m["content"].as_str().unwrap();
            assert!(text.contains("중지") || text.contains("stopped the run"), "{text}");
            assert!(!text.contains("앱이 종료") && !text.contains("The app"), "{text}");
        }

        // 다른 프로세스가 실행 중이면(흔적 파일) 건드리지 않는다.
        let busy = tmp_session("unfinished-busy", &json!({ "conversations": [{ "id": "a", "messages": [
            { "role": "user", "content": "running elsewhere" },
        ] }] }));
        std::fs::write(inflight_path(&busy, 4_000_000_001).unwrap(), "{\"prompts\":[]}").unwrap();
        assert!(!close_unfinished_turn(&busy));
        assert_eq!(read_store(&busy)["conversations"][0]["messages"].as_array().unwrap().len(), 1);
        for f in [&file, &only_user, &stopped, &busy] {
            let _ = std::fs::remove_dir_all(f.parent().unwrap());
        }
    }

    #[test]
    fn epoch_to_iso_known_dates() {
        assert_eq!(epoch_to_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(epoch_to_iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(epoch_to_iso(1_794_748_758), "2026-11-15T13:19:18Z");
    }

    /// 전체점검 QA item10: `sessions export --format json` 은 레코드를 그대로 찍어 `/rename` 이
    /// 바꾼 title 을 반영하지만, markdown 쪽은 헤더를 직접 조립하며 title 을 전혀 참조하지
    /// 않아 이름을 바꿔도 예전 이름(또는 공백)이 나왔다.
    /// B-6: UTF-8 BOM 이 붙은 세션 파일도 내보낼 수 있다.
    #[test]
    fn localize_interrupt_markers_changes_only_the_answers() {
        let mut rec = json!({ "messages": [
            { "role": "user", "content": "[중단됨] 이 뭐야?" },
            { "role": "assistant", "content": "step0\n\n[중단됨]" },
        ] });
        localize_interrupt_markers(&mut rec);
        assert_eq!(rec["messages"][0]["content"], "[중단됨] 이 뭐야?");
        assert_eq!(rec["messages"][1]["content"], "step0\n\n[Interrupted]");
    }

    #[test]
    fn export_record_tolerates_a_utf8_bom() {
        let file = tmp_session(
            "bom-export",
            &json!({ "active": "s1", "conversations": [
                { "id": "s1", "title": "T", "updatedAt": "0", "messages": [ { "role": "user", "content": "hi" } ] },
            ] }),
        );
        let raw = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("\u{feff}{raw}")).unwrap();
        let rec = export_record(&file).expect("BOM 이 있어도 내보내기가 돼야 한다");
        assert_eq!(rec["title"], "T");
    }

    #[test]
    fn export_markdown_leaves_out_header_lines_that_have_no_value() {
        let md = export_markdown(&json!({ "id": "c1", "title": "Hello", "messages": [] }));
        assert!(md.contains("- Title: Hello"), "{md}");
        assert!(!md.contains("- Profile:") && !md.contains("- Mode:") && !md.contains("- Updated:"), "{md}");
    }

    #[test]
    fn export_markdown_reflects_a_renamed_session_title_like_the_json_export_does() {
        let file = tmp_session(
            "rename-export",
            &json!({ "active": "s1", "conversations": [
                { "id": "s1", "title": "Old Title", "updatedAt": "0", "messages": [
                    { "role": "user", "content": "hi" },
                ] },
            ] }),
        );
        assert!(rename_active_conversation(&file, "New Title").unwrap());

        let rec = export_record(&file).expect("record");
        assert_eq!(rec["title"], "New Title");

        let md = export_markdown(&rec);
        assert!(md.contains("New Title"), "markdown export must show the renamed title: {md}");
        assert!(!md.contains("Old Title"), "{md}");

        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn active_falls_back_to_last_conversation() {
        let store = json!({ "conversations": [ { "id": "a" }, { "id": "b" } ] });
        assert_eq!(active_index(&store), Some(1));
        let store = json!({ "active": "a", "conversations": [ { "id": "a" }, { "id": "b" } ] });
        assert_eq!(active_index(&store), Some(0));
        let store = json!({ "active": "gone", "conversations": [ { "id": "a" } ] });
        assert_eq!(active_index(&store), Some(0));
        assert_eq!(active_index(&json!({ "conversations": [] })), None);
    }

    #[test]
    fn new_conversation_keeps_the_old_one_and_lists_both() {
        let file = tmp_session("new", &json!({ "conversations": [ { "id": "old", "createdAt": "100", "messages": [
            { "role": "system", "content": "sys" },
            { "role": "user", "content": "first   question\nhere" },
            { "role": "assistant", "content": "", "tool_calls": [] },
            { "role": "tool", "content": "raw" },
            { "role": "assistant", "content": "answer" }
        ] } ] }));
        let id = start_new_conversation(&file).unwrap();
        assert_ne!(id, "old");
        // 새 대화는 비어 있다 — 화면은 환영 상태.
        assert!(active_display_messages(&file).is_empty());
        // 한 번 더 눌러도 빈 대화가 쌓이지 않는다.
        assert_eq!(start_new_conversation(&file).unwrap(), id);

        let list = list_conversations(&file);
        assert_eq!(list.len(), 2);
        let old = list.iter().find(|s| s["id"] == "old").unwrap();
        assert_eq!(old["title"], "first question here");
        assert_eq!(old["messageCount"], 2);
        assert_eq!(old["active"], false);
        assert_eq!(old["updatedAt"], "1970-01-01T00:01:40Z");
        assert_eq!(list.iter().find(|s| s["id"] == id.as_str()).unwrap()["active"], true);

        // 옛 대화로 돌아간다.
        assert!(activate_conversation(&file, "old").unwrap());
        let shown = active_display_messages(&file);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1]["content"], "answer");
        // 비어 있는 새 대화는 활성이 아니면 목록에서 빠진다.
        assert_eq!(list_conversations(&file).len(), 1);
        assert!(!activate_conversation(&file, "nope").unwrap());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn workspace_key_is_stable_hex() {
        let k = workspace_key("/tmp/ws");
        assert_eq!(k.len(), 16);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(k, workspace_key("/tmp/ws"));
        #[cfg(windows)]
        {
            assert_eq!(
                normalized_workspace_path(r"\\?\D:\Temp\TestWs\"),
                r"d:\temp\testws"
            );
            assert_eq!(
                workspace_key(r"D:\Temp\TestWs\"),
                workspace_key(r"\\?\d:\temp\testws")
            );
        }
    }

    #[test]
    fn slug_is_bounded() {
        // 24자 제한 — "very-long-folder-name-he" 가 24자.
        assert_eq!(workspace_slug("/tmp/very-long-folder-name-here"), "very-long-folder-name-he");
        // 빈 베이스 이름(루트) 은 `ws`.
        assert_eq!(workspace_slug("/"), "ws");
    }

    #[test]
    fn digest16_shape() {
        assert_eq!(digest16("abc").len(), 16);
        assert_ne!(digest16("abc"), digest16("abd"));
    }

    /// CTX-07: 이름 바꾸기·고정은 저장 잠금을 기다린다 — 그 사이 저장된 메시지를 덮어쓰지 않는다.
    #[test]
    fn renaming_and_pinning_wait_for_the_session_lock() {
        let file = tmp_session("lock", &json!({ "conversations": [ { "id": "c1", "messages": [] } ] }));
        for pin in [false, true] {
            let lock = SessionFileLock::acquire_blocking(&file);
            let path = file.clone();
            let writer = std::thread::spawn(move || {
                if pin {
                    toggle_pin_conversation(&path, "c1").unwrap();
                } else {
                    rename_conversation(&path, "c1", "new name").unwrap();
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(!writer.is_finished());
            // 잠금을 쥔 쪽이 저장한 것은 뒤의 쓰기에도 남아야 한다.
            let mut store = read_store(&file);
            store["conversations"][0]["messages"] = json!([ { "role": "user", "content": format!("saved {pin}") } ]);
            write_store(&file, &store).unwrap();
            drop(lock);
            writer.join().unwrap();
            assert_eq!(read_store(&file)["conversations"][0]["messages"][0]["content"], format!("saved {pin}"));
        }
        assert_eq!(read_store(&file)["conversations"][0]["title"], "new name");
        assert_eq!(read_store(&file)["conversations"][0]["pinned"], true);
    }

    /// L11: 죽은 프로세스의 잠금은 바로 회수하고, 내 것이 아닌 잠금은 지우지 않는다. 빈 잠금(예전 형식)은 시간 규칙.
    #[test]
    fn the_session_lock_names_its_owner() {
        use std::time::{Duration, Instant, SystemTime};
        let file = tmp_session("lockowner", &json!({ "conversations": [] }));
        let lock_path = file.with_extension("json.lock");

        // 끝난 프로세스의 잠금 — 15초를 기다리지 않고 바로 가져온다.
        let mut child = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap()
        } else {
            std::process::Command::new("true").spawn().unwrap()
        };
        let dead = child.id();
        child.wait().unwrap();
        std::fs::write(&lock_path, format!("{dead} left-behind")).unwrap();
        let started = Instant::now();
        let lock = SessionFileLock::acquire_blocking(&file);
        assert!(lock.owner.is_some() && started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());

        // 그 사이 다른 프로세스가 회수해 새로 잡았다 — 놓을 때 남의 잠금을 지우지 않는다.
        let other = format!("{} someone-else", std::process::id());
        std::fs::write(&lock_path, &other).unwrap();
        drop(lock);
        assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), other);
        // 살아 있는 프로세스의 새 잠금은 존중한다.
        assert!(SessionFileLock::try_take(&lock_path).is_none() && lock_path.exists());

        // 예전 형식(빈 파일)은 15초가 지나야 회수한다.
        std::fs::write(&lock_path, "").unwrap();
        assert!(SessionFileLock::try_take(&lock_path).is_none() && lock_path.exists());
        let stale = SystemTime::now() - Duration::from_secs(20);
        std::fs::File::options().write(true).open(&lock_path).unwrap().set_modified(stale).unwrap();
        assert!(SessionFileLock::try_take(&lock_path).is_some());

        // 내 잠금은 놓으면 사라진다.
        let _ = std::fs::remove_file(&lock_path);
        drop(SessionFileLock::acquire_blocking(&file));
        assert!(!lock_path.exists());
    }

    #[test]
    fn delete_pin_and_search_conversations_work() {
        let file = tmp_session("dps", &json!({
            "active": "c2",
            "conversations": [
                {
                    "id": "c1",
                    "title": "Older Auth Chat",
                    "createdAt": "100",
                    "updatedAt": "100",
                    "messages": [
                        { "role": "user", "content": "How to implement OAuth PKCE?" },
                        { "role": "assistant", "content": "Use S256 code_challenge." }
                    ]
                },
                {
                    "id": "c2",
                    "createdAt": "200",
                    "updatedAt": "200",
                    "messages": [
                        { "role": "user", "content": "Build Rust desktop app" },
                        { "role": "assistant", "content": "Use tao and wry." }
                    ]
                }
            ]
        }));

        // 1) pin 토글 → c1 이 상단으로 정렬되어야 한다.
        assert_eq!(toggle_pin_conversation(&file, "c1").unwrap(), Some(true));
        let listed = list_conversations(&file);
        assert_eq!(listed[0]["id"], "c1");
        assert_eq!(listed[0]["pinned"], true);
        assert_eq!(listed[1]["id"], "c2");
        assert_eq!(listed[1]["pinned"], false);

        // 2) 본문 키워드 검색 ("PKCE" / "wry")
        let hits1 = search_conversations(&file, "pkce");
        assert_eq!(hits1.len(), 1);
        assert_eq!(hits1[0]["id"], "c1");
        assert!(hits1[0]["matchExcerpt"].as_str().unwrap_or("").contains("PKCE"));

        let hits2 = search_conversations(&file, "wry");
        assert_eq!(hits2.len(), 1);
        assert_eq!(hits2[0]["id"], "c2");

        // 3) 활성 대화(c2) 삭제 시 남은 c1 으로 자동 전환.
        assert!(delete_conversation(&file, "c2").unwrap());
        assert_eq!(active_conversation_id(&file).as_deref(), Some("c1"));
        assert!(!delete_conversation(&file, "missing").unwrap());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    /// 공용 데이터 폴더의 배치. 프로세스 전역 `CONNECT_CODE_DATA_DIR` 을 바꾸지 않는다 — 바꾸면 그 폴더에 기대는
    /// 동시 시험(되돌리기·저장소)의 위치가 시험 도중 바뀐다. 시험 프로세스의 기본 루트(임시 폴더)로 확인한다.
    #[test]
    fn shared_data_root_layout_and_paths_work() {
        let root = ensure_shared_home_layout();
        assert_eq!(root, data_root());
        assert!(is_under_temp_dir(&root), "시험은 임시 폴더만 쓴다: {}", root.display());
        assert!(root.join("logs").is_dir());
        assert!(root.join("workspaces").is_dir());
        assert!(shared_env_path().is_file());
        let template = std::fs::read_to_string(shared_env_path()).unwrap();
        assert!(!template.contains("CONNECT_MODE=auto"), "본보기는 모든 권한을 묻지 않는 모드를 권하지 않는다");
        assert_eq!(shared_config_path(), root.join("config.json"));
        assert_eq!(shared_secrets_path(), root.join("secrets.json"));
        assert_eq!(shared_logs_dir(), root.join("logs"));
    }

    /// N-9: 시험이 프로세스 전역 `CONNECT_CODE_DATA_DIR` 을 바꾸면 동시에 도는 시험(되돌리기·저장소)의 저장 위치가
    /// 시험 도중 바뀌어 가끔 실패한다. 이 폴더를 바꿔야 하면 `TestRootGuard`(스레드 전용)를 쓴다 —
    /// 위의 `test_data_root_refuses_real_user_home` 만 예외(값이 시험 기본 루트와 같은 곳으로 풀린다).
    #[test]
    fn tests_do_not_change_the_process_wide_data_dir() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&src).unwrap().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name == "session.rs" {
                continue;
            }
            let body = std::fs::read_to_string(&path).unwrap_or_default();
            for (i, line) in body.lines().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") {
                    continue;
                }
                if t.contains("set_var(") && (t.contains("DATA_DIR_VAR") || t.contains("\"CONNECT_CODE_DATA_DIR\"")) {
                    offenders.push(format!("{name}:{}", i + 1));
                }
            }
        }
        assert!(offenders.is_empty(), "전역 데이터 폴더 환경변수를 바꾸는 코드: {offenders:?} — session::TestRootGuard 를 쓰세요");
    }

    /// 시험 실행 파일만 가려낸다 — 배포한 앱을 시험으로 오인하면 대화와 설정이 임시 폴더로 가 버린다.
    #[test]
    fn only_cargo_test_executables_count_as_tests() {
        let yes = ["target/debug/deps/connect_desktop-74b13346d212a009.exe", "target/release/deps/qa4_cli-f9c5edf233771a27"];
        let no = [
            "Programs/Connect Code/connect-desktop.exe",
            "target/debug/connect-engine.exe",
            "target/debug/deps/connect_engine.exe",
            "target/debug/deps/connect-engine-1.4.8.exe",
            "dist/connect_desktop-74b13346d212a009.exe",
            "connect-desktop.exe",
        ];
        for p in yes {
            assert!(is_cargo_test_exe(Path::new(p)), "{p}");
        }
        for p in no {
            assert!(!is_cargo_test_exe(Path::new(p)), "{p}");
        }
        let me = std::env::current_exe().unwrap();
        assert!(is_cargo_test_exe(&me), "cargo 의 시험 파일 자리나 이름이 바뀌었다: {}", me.display());
    }

    #[test]
    fn test_data_root_refuses_real_user_home() {
        struct Reset(Option<std::ffi::OsString>);
        impl Drop for Reset {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => std::env::set_var(DATA_DIR_VAR, v),
                    None => std::env::remove_var(DATA_DIR_VAR),
                }
            }
        }
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = Reset(std::env::var_os(DATA_DIR_VAR));
        let fake_home = if cfg!(windows) {
            r"C:\Users\some_real_user\Connect Code"
        } else {
            "/home/some_real_user/Connect Code"
        };
        std::env::set_var(DATA_DIR_VAR, fake_home);
        let root = data_root();
        assert_eq!(root, test_default_data_root());
        assert!(is_under_temp_dir(&root));
    }

    #[test]
    fn corrupt_session_records_take_corrupt_notice() {
        let dir = std::env::temp_dir().join(format!("connect-corrupt-sess-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        std::fs::write(&file, "{invalid json").unwrap();

        let store = read_store(&file);
        assert_eq!(store["conversations"].as_array().unwrap().len(), 0);

        let has_bak = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(has_bak, "corrupt session.json must create a .corrupt-*.bak backup");

        let notice1 = take_corrupt_notice(&file);
        assert!(notice1.is_some(), "take_corrupt_notice must return backup message once");
        assert!(take_corrupt_notice(&file).is_none(), "second take_corrupt_notice must be None");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F-9: 죽은 프로세스가 쓰다 남긴 `.tmp-<pid>-<seq>` 는 시작 때 지우고, 살아 있는 프로세스의 것은 둔다.
    #[test]
    fn orphan_atomic_write_temp_files_of_dead_processes_are_swept() {
        let dir = std::env::temp_dir().join(format!("connect-tmpsweep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let dead = dir.join("session.json.inflight-7.json.tmp-7-3");
        let live = dir.join("journal.json.tmp-8-1");
        let keep = dir.join("notes.tmpl");
        for f in [&dead, &live, &keep] {
            std::fs::write(f, "x").unwrap();
        }
        recover_interrupted_turns_with(&file, |pid| pid == 8);
        assert!(!dead.exists() && live.exists() && keep.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_turn_of_dead_process_is_recovered_once() {
        let dir = std::env::temp_dir().join(format!("connect-inflight-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        append_aborted_turn(&file, "earlier", "done").unwrap();
        mark_turn_in_flight(&file, "killed while running");

        // 살아 있는 프로세스(자기 자신 포함)의 것은 건드리지 않는다.
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 0);
        // 같은 내용을 죽은 pid 의 것으로 옮긴다.
        let mine = inflight_path(&file, std::process::id()).unwrap();
        let dead = inflight_path(&file, 4_000_000).unwrap();
        std::fs::rename(&mine, &dead).unwrap();
        assert_eq!(recover_interrupted_turns_with(&file, |_| true), 0);
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 1);
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 0);
        let messages = active_display_messages(&file);
        let n = messages.len();
        assert_eq!(messages[n - 2]["content"], "killed while running");
        // 화면에는 UI 언어의 표식이 보인다 (BUG-001) — 저장 값은 `[중단됨]` 그대로.
        assert!(messages[n - 1]["content"].as_str().map(|c| c.contains("[중단됨]") || c.contains("[Interrupted]")).unwrap());

        // 흘러오던 답은 중단 표시와 함께 남는다.
        mark_turn_in_flight(&file, "first of two");
        mark_turn_in_flight(&file, "second of two");
        save_turn_partial(&file, "half an ans");
        std::fs::rename(&mine, &dead).unwrap();
        std::fs::rename(partial_path(&mine), partial_path(&dead)).unwrap();
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 2);
        let messages = active_display_messages(&file);
        let texts: Vec<&str> = messages.iter().filter_map(|m| m["content"].as_str()).collect();
        let tail = &texts[texts.len() - 4..];
        assert!(!tail[1].contains("half an ans") && tail[3].contains("half an ans") && (tail[3].contains("[중단됨]") || tail[3].contains("[Interrupted]")), "{tail:?}");

        // 정상 저장 경로는 흔적을 남기지 않는다.
        mark_turn_in_flight(&file, "saved normally");
        clear_turns_in_flight(&file);
        assert!(!mine.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-001: 화면에 보일 때만 영어 UI 의 `[중단됨]` 이 `[Interrupted]` 로 바뀐다 (한국어 UI · 저장 값은 그대로).
    #[test]
    fn bug001_interrupt_marker_is_localized_for_display_only() {
        assert_eq!(localize_interrupt_marker("half\n\n[중단됨]", true), "half\n\n[중단됨]");
        assert_eq!(localize_interrupt_marker("half\n\n[중단됨]", false), "half\n\n[Interrupted]");
        assert_eq!(localize_interrupt_marker("no marker", false), "no marker");
    }

    #[test]
    fn a_killed_turn_keeps_its_tool_calls_and_results() {
        let dir = std::env::temp_dir().join(format!("connect-killed-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let mine = inflight_path(&file, std::process::id()).unwrap();
        let dead = inflight_path(&file, 4_000_000).unwrap();
        append_aborted_turn(&file, "earlier", "done").unwrap();
        mark_turn_in_flight(&file, "append once");
        let call = |id: &str, cmd: &str| json!({ "id": id, "type": "function", "function": { "name": "bash", "arguments": json!({ "command": cmd }).to_string() } });
        save_turn_progress(&file, &[
            json!({ "role": "user", "content": "append once" }),
            json!({ "role": "assistant", "content": "appending", "tool_calls": [call("a", "Add-Content log.txt x")] }),
            json!({ "role": "tool", "tool_call_id": "a", "content": "{\"ok\":true}" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [call("b", "Start-Sleep 40")] }),
        ]);
        save_turn_partial(&file, "half");
        // 호스트가 먼저 적은 "지시 + [중단됨]" 은 겹쳐 남지 않는다.
        append_aborted_turn(&file, "append once", "").unwrap();
        std::fs::rename(&mine, &dead).unwrap();
        std::fs::rename(partial_path(&mine), partial_path(&dead)).unwrap();
        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 1);
        assert!(!partial_path(&dead).exists());

        let store = read_store(&file);
        let msgs = store["conversations"][0]["messages"].as_array().unwrap();
        let roles: Vec<&str> = msgs.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(roles, ["user", "assistant", "user", "assistant", "tool", "assistant", "tool", "assistant"], "{msgs:?}");
        assert_eq!(msgs[4]["tool_call_id"], "a");
        assert!(msgs[6]["content"].as_str().unwrap().contains("aborted"));
        let closing = msgs[7]["content"].as_str().unwrap();
        assert!(closing.starts_with("half") && closing.contains("[중단됨]") && closing.contains("Add-Content log.txt x"), "{closing}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_stop_recovery_uses_the_clean_stop_text_not_the_crash_placeholder() {
        // BUG-111: MCP 호출처럼 즉시 취소되지 않는 도구 호출이 끊겼을 때, 데스크톱이 방금 자기가 abort 를
        // 써서 이 종료를 일으켰다는 걸 알리면(reason 있음) "앱이 종료되어 결과를 알 수 없습니다" 가 아니라
        // "사용자가 실행을 중지했습니다." 가 남아야 한다 — 바쉬 도구의 자체 중지 문구와 같은 급이어야 한다.
        let dir = std::env::temp_dir().join(format!("connect-userstop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let mine = inflight_path(&file, std::process::id()).unwrap();
        let dead = inflight_path(&file, 4_000_000).unwrap();
        let call = |id: &str| json!({ "id": id, "type": "function", "function": { "name": "mcp_srv_slow_tool", "arguments": "{}" } });
        mark_turn_in_flight(&file, "call the slow mcp tool");
        save_turn_progress(&file, &[
            json!({ "role": "user", "content": "call the slow mcp tool" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [call("m1")] }),
        ]);
        std::fs::rename(&mine, &dead).unwrap();

        let stop_reason = crate::i18n::tr("사용자가 실행을 중지했습니다.", "The user stopped the run.");
        let crash_text = crate::i18n::tr(
            "앱이 종료되어 결과를 알 수 없습니다. 이미 실행됐을 수 있으니 다시 실행하기 전에 상태를 확인하세요.",
            "The app exited, so the result is unknown. It may already have run; check the state before running it again.",
        );
        assert_eq!(recover_interrupted_turns_with_reason(&file, |_| false, Some(&stop_reason)), 1);
        let store = read_store(&file);
        let msgs = store["conversations"][0]["messages"].as_array().unwrap();
        let tool_msg = msgs.iter().find(|m| m["role"] == "tool").unwrap();
        let content = tool_msg["content"].as_str().unwrap();
        assert!(content.contains(&stop_reason), "{content}");
        assert!(!content.contains(&crash_text), "{content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_recovery_without_a_reason_keeps_the_original_unknown_text() {
        let dir = std::env::temp_dir().join(format!("connect-crash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let mine = inflight_path(&file, std::process::id()).unwrap();
        let dead = inflight_path(&file, 4_000_000).unwrap();
        let call = |id: &str| json!({ "id": id, "type": "function", "function": { "name": "mcp_srv_slow_tool", "arguments": "{}" } });
        mark_turn_in_flight(&file, "call the slow mcp tool");
        save_turn_progress(&file, &[
            json!({ "role": "user", "content": "call the slow mcp tool" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [call("m1")] }),
        ]);
        std::fs::rename(&mine, &dead).unwrap();

        assert_eq!(recover_interrupted_turns_with(&file, |_| false), 1);
        let store = read_store(&file);
        let msgs = store["conversations"][0]["messages"].as_array().unwrap();
        let tool_msg = msgs.iter().find(|m| m["role"] == "tool").unwrap();
        let content = tool_msg["content"].as_str().unwrap();
        let crash_text = crate::i18n::tr(
            "앱이 종료되어 결과를 알 수 없습니다. 이미 실행됐을 수 있으니 다시 실행하기 전에 상태를 확인하세요.",
            "The app exited, so the result is unknown. It may already have run; check the state before running it again.",
        );
        let stop_text = crate::i18n::tr("사용자가 실행을 중지했습니다.", "The user stopped the run.");
        assert!(content.contains(&crash_text), "{content}");
        assert!(!content.contains(&stop_text), "{content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_button_undo_is_written_like_the_typed_command_only_into_a_conversation() {
        let dir = std::env::temp_dir().join(format!("connect-cmd-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        assert!(append_command_turn(&file, "/undo", "done").unwrap());
        assert!(!file.exists(), "an empty chat gets no note");
        append_aborted_turn(&file, "make a.txt", "made").unwrap();
        assert!(append_command_turn(&file, "/undo", "/undo result: restored a.txt").unwrap());
        let messages = active_display_messages(&file);
        let tail: Vec<&str> = messages[messages.len() - 2..].iter().filter_map(|m| m["content"].as_str()).collect();
        assert_eq!(tail, ["/undo", "/undo result: restored a.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_aborted_turn_appends_user_and_aborted_marker() {
        let dir = std::env::temp_dir().join(format!("connect-abort-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");

        append_aborted_turn(&file, "run partial job", "halfway output").unwrap();
        let store = read_store(&file);
        let hist = store["conversations"][0]["messages"].as_array().unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0]["role"], "user");
        assert_eq!(hist[0]["content"], "run partial job");
        assert_eq!(hist[1]["role"], "assistant");
        let asst = hist[1]["content"].as_str().unwrap_or("");
        assert!(asst.contains("halfway output"));
        assert!(asst.contains("[중단됨]"));

        // Re-invoking with the same aborted turn is idempotent.
        append_aborted_turn(&file, "run partial job", "halfway output").unwrap();
        assert_eq!(
            read_store(&file)["conversations"][0]["messages"].as_array().unwrap().len(),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod qa35_transcript_tests {
    use super::*;

    #[test]
    fn compaction_keeps_the_earlier_conversation_for_display() {
        let mut conv = json!({ "messages": [
            { "role": "user", "content": "first request" },
            { "role": "assistant", "content": "first answer" },
            { "role": "user", "content": "second request" },
        ] });
        let summary = format!("{}summary…", crate::p9_runtime::ANCHOR_PREFIX);
        let compacted = vec![json!({ "role": "user", "content": format!("{summary}\n\n---\nsecond request") })];
        archive_before_compaction(&mut conv, compacted.len());
        conv["messages"] = Value::Array(compacted);
        conv["messages"].as_array_mut().unwrap().push(json!({ "role": "assistant", "content": "second answer" }));
        let shown: Vec<String> = display_messages_of(&conv).iter().map(|m| m["content"].as_str().unwrap().to_string()).collect();
        assert_eq!(shown, ["first request", "first answer", "second request", "second answer"]);
        assert_eq!(conversation_title(&conv), "first request");
        // 두 번째 압축에도 앞이 남는다.
        archive_before_compaction(&mut conv, 1);
        conv["messages"] = json!([{ "role": "user", "content": summary }]);
        assert_eq!(display_messages_of(&conv).len(), 4);
    }

    #[test]
    fn old_compacted_sessions_hide_the_summary_preamble() {
        let conv = json!({ "messages": [
            { "role": "user", "content": format!("{}x\n\n---\n실제 질문", crate::p9_runtime::ANCHOR_PREFIX) },
            { "role": "user", "content": format!("{}only summary", crate::p9_runtime::ANCHOR_PREFIX) },
            { "role": "assistant", "content": "답" },
        ] });
        let shown = display_messages_of(&conv);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0]["content"], "실제 질문");
    }

    /// 42차 QA — 길이 제한으로 끊겨 이어 쓴 답은 다시 열어도 말풍선 하나다.
    #[test]
    fn a_continued_answer_is_restored_as_one_message() {
        let conv = json!({ "messages": [
            { "role": "user", "content": "설치법" },
            { "role": "assistant", "content": "의존성을 설치" },
            { "role": "user", "content": "[Incomplete Response Recovery] attempt 1" },
            { "role": "assistant", "content": "합니다. 앱을 " },
            { "role": "user", "content": "[Incomplete Response Recovery] attempt 2" },
            { "role": "assistant", "content": "실행합니다. 겹쳐서 다시 적은 긴 꼬리 부분입니다" },
            { "role": "user", "content": "[Incomplete Response Recovery] attempt 3" },
            { "role": "assistant", "content": "겹쳐서 다시 적은 긴 꼬리 부분입니다 끝." },
            { "role": "user", "content": "다음" },
            { "role": "assistant", "content": "답" },
        ]});
        let shown = display_messages_of(&conv);
        let texts: Vec<&str> = shown.iter().filter_map(|m| m["content"].as_str()).collect();
        let whole = "의존성을 설치합니다. 앱을 실행합니다. 겹쳐서 다시 적은 긴 꼬리 부분입니다 끝.";
        assert_eq!(texts, ["설치법", whole, "다음", "답"]);
        let exported = export_markdown(&conv);
        assert!(exported.contains(whole), "{exported}");
        assert_eq!(exported.matches("## assistant").count(), 2, "{exported}");
    }

    /// 39차 QA BUG-002 — 엔진이 user 역할로 넣는 내부 메시지가 복원·제목·내보내기에 보이지 않는다.
    /// 승인 메모(사용자의 말)는 보인다.
    #[test]
    fn engine_injected_user_messages_are_hidden_but_permission_notes_are_not() {
        let note = format!("{PERMISSION_NOTE_PREFIX}\n- bash: 로그 폴더는 건드리지 마");
        let conv = json!({ "messages": [
            { "role": "user", "content": "[Auto Continue] attempt 1/2: You described the next step" },
            { "role": "user", "content": "실제 요청" },
            { "role": "assistant", "content": "작업 중" },
            { "role": "user", "content": "[Completion Verification Failed] attempt 1/2: Verification failed" },
            { "role": "user", "content": "[Context: src/AGENTS.md]\nrules" },
            { "role": "user", "content": "편집 실패: EIO disk full" },
            { "role": "user", "content": crate::p17_recovery::NO_PROGRESS_RECOVERY_HINTS[0] },
            { "role": "user", "content": note },
            { "role": "assistant", "content": "끝" },
        ] });
        let shown: Vec<String> = display_messages_of(&conv)
            .iter()
            .map(|m| m["content"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(shown, vec!["실제 요청".to_string(), "작업 중".to_string(), note.clone(), "끝".to_string()]);
        assert_eq!(conversation_title(&conv), "실제 요청");
        let md = export_markdown(&conv);
        for hidden in ["[Auto Continue]", "[Completion Verification Failed]", "[Context: ", "편집 실패", "repeated your previous answer"] {
            assert!(!md.contains(hidden), "export leaked {hidden}: {md}");
        }
        assert!(md.contains("로그 폴더는 건드리지 마"));
    }
}

#[cfg(test)]
mod qa35_data_tests {
    use super::*;

    fn ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cc-qa35s-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn installer_manifest_supplies_the_data_folder() {
        let install = ws("install");
        assert!(data_dir_from_manifest(&install).is_none());
        let chosen = install.join("my data");
        std::fs::write(install.join(INSTALL_MANIFEST), json!({ "dataDir": chosen.to_string_lossy() }).to_string()).unwrap();
        assert_eq!(data_dir_from_manifest(&install), Some(chosen));
        std::fs::write(install.join(INSTALL_MANIFEST), r#"{"dataDir":"relative"}"#).unwrap();
        assert!(data_dir_from_manifest(&install).is_none());
        let _ = std::fs::remove_dir_all(&install);
    }

    #[test]
    fn attachments_do_not_collide_across_projects_or_names() {
        let root = ws("attach");
        let a = attachments_dir(&root.join("A").join("ws").to_string_lossy());
        let b = attachments_dir(&root.join("B").join("ws").to_string_lossy());
        assert_ne!(a, b);
        std::fs::write(root.join("doc.docx"), "one").unwrap();
        assert_eq!(attachment_target(&root, "doc.docx", b"one"), root.join("doc.docx"));
        assert_eq!(attachment_target(&root, "doc.docx", b"two"), root.join("doc-2.docx"));
        // 파일 원본 — 같은 내용은 같은 경로, 다른 내용(같은 길이 포함)은 번호.
        std::fs::write(root.join("src-same"), "one").unwrap();
        std::fs::write(root.join("src-other"), "uno").unwrap();
        std::fs::write(root.join("src-long"), "one!").unwrap();
        assert_eq!(attachment_target_for_file(&root, "doc.docx", &root.join("src-same")), root.join("doc.docx"));
        assert_eq!(attachment_target_for_file(&root, "doc.docx", &root.join("src-other")), root.join("doc-2.docx"));
        assert_eq!(attachment_target_for_file(&root, "doc.docx", &root.join("src-long")), root.join("doc-2.docx"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn attachments_saved_by_older_versions_stay_in_the_read_roots() {
        let ws = std::env::temp_dir().join(format!("cc-qa35-legacy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        let settings = crate::config::Settings::default();
        let roots = crate::tools::outside_read_roots(&ws, &settings);
        let name = ws.to_string_lossy().into_owned();
        assert!(roots.contains(&attachments_dir(&name)));
        assert!(roots.contains(&legacy_attachments_dir(&name)), "old attachments must remain readable");
        assert_ne!(attachments_dir(&name), legacy_attachments_dir(&name));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn corrupt_session_is_backed_up_once_and_reported() {
        let dir = ws("corrupt");
        let file = dir.join("session.json");
        std::fs::write(&file, "{ not json").unwrap();
        for _ in 0..3 {
            read_store(&file);
        }
        let backups = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".bak")).count();
        assert_eq!(backups, 1);
        assert!(take_corrupt_notice(&file).is_some_and(|m| m.contains("session.corrupt-")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod qa35_archive_tests {
    use super::*;

    #[test]
    fn archive_is_bounded_and_marks_what_it_dropped() {
        let big = "x".repeat(30_000);
        let mut conv = json!({ "messages": [
            { "role": "user", "content": "q" },
            { "role": "tool", "tool_call_id": "t", "content": big.clone() },
            { "role": "assistant", "content": big.clone() },
        ] });
        archive_before_compaction(&mut conv, 1);
        let archived = conv["archived"].as_array().unwrap();
        assert!(archived[1]["content"].as_str().unwrap().contains("원본 30000자 중 앞 2000자만 보관"));
        assert!(archived[2]["content"].as_str().unwrap().chars().count() < 20_100);
        // 총량 상한 — 오래된 것부터 버리고 개수를 센다.
        let mut many: Vec<Value> = (0..400).map(|i| json!({ "role": "assistant", "content": format!("{i}{}", "y".repeat(19_000)) })).collect();
        many.push(json!({ "role": "user", "content": "last" }));
        let mut conv = json!({ "messages": many });
        archive_before_compaction(&mut conv, 1);
        let kept = conv["archived"].as_array().unwrap().len();
        assert!(kept < 401 && conv["archivedOmitted"].as_u64().unwrap() == 401 - kept as u64);
        let shown = transcript_of(&conv);
        assert!(shown[0]["content"].as_str().unwrap().contains("생략되었습니다"));
        assert_eq!(shown.last().unwrap()["content"], "last");
    }

    #[test]
    fn only_the_just_archived_prompt_is_dropped_and_export_is_clean() {
        let dir = std::env::temp_dir().join(format!("cc-qa35-arch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let store = json!({ "conversations": [{ "id": "c", "messages": [{ "role": "user", "content": "compacted" }], "archivedCovers": 1, "archived": [
            { "role": "user", "content": "same" }, { "role": "assistant", "content": "a" }, { "role": "user", "content": "same" },
        ] }] });
        std::fs::write(&file, store.to_string()).unwrap();
        drop_archived_prompt(&file, "same").unwrap();
        let after = read_store(&file);
        assert_eq!(after["conversations"][0]["archived"].as_array().unwrap().len(), 2, "only the trailing copy goes");
        drop_archived_prompt(&file, "same").unwrap();
        assert_eq!(read_store(&file)["conversations"][0]["archived"].as_array().unwrap().len(), 2, "no longer trailing: untouched");
        let clean = export_clean_record(&read_store(&file)["conversations"][0]);
        assert!(clean.get("archived").is_none() && clean.get("archivedCovers").is_none());
        let roles: Vec<&str> = clean["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect();
        assert_eq!(roles, ["same", "a"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interrupted_turn_does_not_repeat_a_prompt_already_in_the_archive() {
        let dir = std::env::temp_dir().join(format!("cc-qa35-intr-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let store = json!({ "conversations": [{ "id": "c", "messages": [{ "role": "user", "content": "summary --- the prompt" }], "archivedCovers": 1,
            "archived": [{ "role": "user", "content": "the prompt" }] }] });
        std::fs::write(&file, store.to_string()).unwrap();
        append_interrupted_messages(&file, None, &[json!({ "role": "user", "content": "the prompt" })], "partial", None, false, None).unwrap();
        let conv = &read_store(&file)["conversations"][0];
        let shown: Vec<String> = display_messages_of(conv).iter().map(|m| m["content"].as_str().unwrap().to_string()).collect();
        assert_eq!(shown.iter().filter(|t| t.as_str() == "the prompt").count(), 1, "{shown:?}");
        assert!(shown.last().map(|c| c.contains("[중단됨]") || c.contains("[Interrupted]")).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_workflow_prompt_is_shown_as_the_command_the_user_typed() {
        let conv = json!({ "id": "c1", "messages": [
            { "role": "user", "content": "[워크플로 /goal] 목표: 로그인 고치기\n둘째 줄\n도구를 사용해 작업을 실행하고 테스트/검증으로 목표 완결을 확인하세요. 목표가 완전히 끝나면 마지막에 GOAL_COMPLETE 를 포함하세요." },
            { "role": "assistant", "content": "일부 완료" },
            { "role": "user", "content": "[/goal 반복 2/5] 목표가 아직 완료 표식(GOAL_COMPLETE)에 도달하지 않았습니다. 계속하세요." },
            { "role": "assistant", "content": "GOAL_COMPLETE" },
            { "role": "user", "content": "[워크플로 /plan-execute] 목표: a\n실행 단계: 1 → 2\n위 단계를 순서대로 수행하세요." },
            { "role": "user", "content": "[워크플로 이야기] 는 내가 쓴 글" },
            { "role": "user", "content": "[워크플로 /goal] 목표: 문서 고치기\n실행 단계: 1 → 2 줄을 지워\n도구를 사용해 작업을 실행하고 라는 줄도\n둘 다\n도구를 사용해 작업을 실행하고 테스트/검증으로 목표 완결을 확인하세요." },
            { "role": "user", "content": "[워크플로 /plan-execute] 목표: b\n실행 단계: 는 내 글\n실행 단계: 분석 → 구현\n위 단계를 순서대로 실제 도구로 수행·검증하고 최종 결과만 보고하세요." },
            { "role": "user", "content": "[워크플로 /plan-execute] 목표: c\n계획 단계: 분석\nPLAN 모드이므로 실행하지 말고, 필요한 파일을 읽으세요." },
            { "role": "user", "content": "[워크플로 /multi-edit] 목표: d\n서로 다른 파일에서 독립된 부분은 부분마다 맡기세요.\n도구를 사용해 작업을 실행하고 확인하세요." },
        ] });
        let shown: Vec<String> =
            display_messages_of(&conv).iter().filter(|m| m["role"] == "user").map(|m| m["content"].as_str().unwrap().to_string()).collect();
        assert_eq!(shown, [
            "/goal 로그인 고치기\n둘째 줄",
            "/plan-execute a",
            "[워크플로 이야기] 는 내가 쓴 글",
            "/goal 문서 고치기\n실행 단계: 1 → 2 줄을 지워\n도구를 사용해 작업을 실행하고 라는 줄도\n둘 다",
            "/plan-execute b\n실행 단계: 는 내 글",
            "/plan-execute c",
            "/multi-edit d",
        ]);
        assert_eq!(conversation_title(&conv), "/goal 로그인 고치기 둘째 줄");
        let exported = export_markdown(&conv);
        assert!(exported.contains("## user\n\n/goal 로그인 고치기\n둘째 줄\n\n"), "{exported}");
        assert!(!exported.contains("목표 완결을") && !exported.contains("반복 2/5"), "{exported}");
    }

    #[test]
    fn search_handles_letters_whose_lowercase_changes_length() {
        for text in ["İstanbul 도시 hello", "the K sign Kelvin", "ǅ mixed"] {
            let _ = lowercase_match_char_index(text, "hello");
        }
        assert_eq!(lowercase_match_char_index("İstanbul hello", "hello"), Some(9));
        assert_eq!(lowercase_match_char_index("abc", "zzz"), None);
        assert_eq!(lowercase_match_char_index("Hello World", "world"), Some(6));
    }

    #[test]
    fn pre_process_sub_agent_and_system_reminder_blocks_are_hidden_from_display_title_search_and_markdown_export() {
        let dir = std::env::temp_dir().join(format!("cc-ux002-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let injected_user = "<system-reminder>\n[SecondBrain] secret_internal_fact\n</system-reminder>\n\n로그인 버그를 고쳐줘\n\n[Sub-Agent Pre-Process Results]\n### [Sub-Agent Fallback Notice: 도우미 (helper) failed — empty] The main agent must handle this part directly.";
        let store = json!({
            "active": "c1",
            "conversations": [{
                "id": "c1",
                "createdAt": "1700000000",
                "updatedAt": "1700000001",
                "messages": [
                    { "role": "user", "content": injected_user },
                    { "role": "assistant", "content": "수정했습니다." }
                ]
            }]
        });
        std::fs::write(&file, store.to_string()).unwrap();

        // 1. UI 복원용 메시지는 순수 사용자 입력만 보여야 한다
        let shown = active_display_messages(&file);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0]["content"], "로그인 버그를 고쳐줘");
        // 2. 자동 대화 제목도 내부 태그 없이 깨끗해야 한다
        assert_eq!(active_conversation_title(&file).as_deref(), Some("로그인 버그를 고쳐줘"));
        // 3. 검색은 내부 서브에이전트/리마인더 문자열에 거짓 매칭되지 않아야 한다
        assert!(search_conversations(&file, "Fallback Notice").is_empty());
        assert!(search_conversations(&file, "secret_internal_fact").is_empty());
        assert_eq!(search_conversations(&file, "로그인 버그").len(), 1);
        // 4. Markdown 내보내기에서도 내부 주입 블록은 숨겨야 한다
        let rec = export_record(&file).unwrap();
        let md = export_markdown(&rec);
        assert!(md.contains("## user\n\n로그인 버그를 고쳐줘"), "{md}");
        assert!(!md.contains("Sub-Agent Pre-Process Results"), "{md}");
        assert!(!md.contains("system-reminder"), "{md}");
        // 5. 그러나 LLM 컨텍스트(원본 messages 저장소)에는 원본 주입 블록이 그대로 보존되어야 한다
        let saved = read_store(&file);
        let hist = saved["conversations"][0]["messages"].as_array().unwrap();
        assert!(hist[0]["content"].as_str().unwrap().contains("[Sub-Agent Pre-Process Results]"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── plan_skydive P0: 스크린샷 표지는 화면·제목·검색·내보내기에 보이지 않고, 모델 컨텍스트에는 남는다 ──
    fn screenshot_session(user_after_tool: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("cc-skydive-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let store = json!({
            "active": "c1",
            "conversations": [{
                "id": "c1",
                "createdAt": "1700000000",
                "updatedAt": "1700000001",
                "messages": [
                    { "role": "user", "content": "화면을 보고 알려줘" },
                    { "role": "assistant", "content": null, "tool_calls": [
                        { "id": "t1", "type": "function", "function": { "name": "desktop_screenshot", "arguments": "{}" } } ] },
                    { "role": "tool", "tool_call_id": "t1", "content": "{\"ok\":true}" },
                    { "role": "user", "content": user_after_tool },
                    { "role": "assistant", "content": "보입니다." }
                ]
            }]
        });
        std::fs::write(&file, store.to_string()).unwrap();
        (dir, file)
    }

    #[test]
    fn screenshot_marker_only_message_is_hidden() {
        let marker = crate::desktop::image_store::marker("abc123", 1440, 810);
        let (dir, file) = screenshot_session(&marker);
        let shown = active_display_messages(&file);
        let all = serde_json::to_string(&shown).unwrap();
        assert!(!all.contains("Desktop Screenshot"), "{all}");
        assert!(all.contains("보입니다."), "답은 그대로 보인다: {all}");
        assert!(search_conversations(&file, "Desktop Screenshot").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 화면과 한 메시지에 모인 승인 메모는 사용자의 말이라 보이고, 표지는 숨는다.
    #[test]
    fn a_card_note_sent_with_a_screen_is_still_shown() {
        for engine_text in [crate::desktop::image_store::marker("abc123", 1440, 810), crate::desktop::image_store::RETIRED.to_string(), "[Context: a.rs]\nrules".to_string()] {
            let (dir, file) = screenshot_session(&format!("{engine_text}\n\n{PERMISSION_NOTE_PREFIX}\n- desktop_act: 왼쪽 창만"));
            let all = serde_json::to_string(&active_display_messages(&file)).unwrap();
            let md = export_markdown(&export_record(&file).unwrap());
            for text in [&all, &md] {
                assert!(text.contains("왼쪽 창만"), "{text}");
                assert!(!text.contains("Desktop Screenshot") && !text.contains("[Context: "), "{text}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn retired_marker_only_message_is_hidden() {
        let (dir, file) = screenshot_session(crate::desktop::image_store::RETIRED);
        let all = serde_json::to_string(&active_display_messages(&file)).unwrap();
        assert!(!all.contains("Desktop Screenshot"), "{all}");
        assert!(search_conversations(&file, "omitted").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn markdown_export_has_no_screenshot_marker_and_model_history_keeps_it() {
        let marker = crate::desktop::image_store::marker("abc123", 1440, 810);
        let (dir, file) = screenshot_session(&format!("body\n\n{marker}"));
        let md = export_markdown(&export_record(&file).unwrap());
        assert!(!md.contains("Desktop Screenshot"), "{md}");
        assert!(md.contains("body"), "{md}");
        // 모델 컨텍스트(원본 messages 저장소)에는 표지가 그대로 남는다.
        let saved = read_store(&file);
        let msgs = saved["conversations"][0]["messages"].as_array().unwrap();
        assert!(msgs[3]["content"].as_str().unwrap().contains(&marker));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

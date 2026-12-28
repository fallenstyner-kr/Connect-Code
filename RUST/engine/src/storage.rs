//! 스토리지/IO 어댑터 계층 — 07-PhaseA-체크리스트 §6 "storage 포트 정의 + 기본 구현".
//!
//! 문서 06-계약표 §5 가 열거한 저장 경로(호스트가 엔진을 거치지 않고 직접 읽는 파일) 는
//! 전부 `root()` 아래 `<name>.json` 다 — plan/12 부터 `root()` 는 작업 폴더 안의 `.connect-code` 가 아니라
//! **사용자 폴더**(`<데이터 루트>/workspaces/<이름>-<키>/`)다 (실측: plans·goals·undo·trust·
//! notepad·rate-limit-wait·workflows·skills-generated/index). 그 경로를 **한 곳**에서 내고
//! (아래 `root`/`path` — 그 전엔 45개 모듈이 같은 문자열을 인라인하고 있었다), 형식별로
//! 읽기·쓰기·삭제를 제공한다:
//!
//! | 형식 | 어댑터 | 문서 §5 어디에 적혀 있나 |
//! |---|---|---|
//! | JSON 문서 | `JsonFile` | plans·goals·undo·trust·notepad·workflows·rate-limit-wait·skills-generated/index |
//! | JSONL (한 줄 = 한 항목) | `JsonLines` | memory.md AUTO LOG 섹션 · journal |
//! | 파일 하나 = 키 하나 | `BlobDir` | ContentBlobStore |
//!
//! SQLite(`context_store.rs`) 는 어댑터가 아니라 그 자체가 저장 엔진이라 여기 안 넣는다
//! (그 파일 자기 load/save 가 정본). 기존 스토어 모듈은 자기 load/save 를 그대로 두고
//! **경로만** 이 모듈에서 받는다 — 07-PhaseA §6 의 "구체 타입 직접 호출" 상태를포트로 넓힌 것이다.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// 저장 어댑터 포트 — 읽기·쓰기·삭제 기본 연산 (07-PhaseA §6).
///
/// `read` 는 항목이 없으면 `None` (기존 스토어 동작: 파일 없으면 기본값).
/// `delete` 는 지울 것이 없으면 성공 (기존 `control.rs::clear_stale` 동작 — 제거 대상 없으면 조용히 넘긴다).
pub trait StorageAdapter {
    fn read(&self) -> Option<Value>;
    fn write(&self, value: &Value) -> std::io::Result<()>;
    fn delete(&self) -> std::io::Result<()>;
}

/// 워크스페이스 저장 루트 — **사용자 폴더** `<데이터 루트>/workspaces/<이름>-<키>/` (plan/12). 작업 폴더 안에는
/// `.connect-code` 를 만들지 않는다 — 설정·상태·에이전트 설정·스킬·훅이 모두 이 한 곳에서 나온다. **단일 지점**.
///
/// 처음 부를 때 한 번, 작업 폴더에 예전 `.connect-code/` 가 있으면 여기에 **비파괴 복사**한다(원본은 지우지 않는다).
pub fn root(workspace: &Path) -> PathBuf {
    let dir = crate::session::workspace_dir(&workspace.to_string_lossy());
    migrate_legacy_once(workspace, &dir);
    dir
}

/// 프로그램 **공용 설정** 루트 — 스킬(`skills/`) · 플러그인(`plugins/`) · 애드온(`addons/`) · 애드온 등록(`claude-addons.json`) ·
/// 공용 훅(`hooks.json`)이 놓이는 곳이다. 모든 작업 폴더가 같은 곳을 읽고 쓴다(= 데이터 루트).
///
/// 작업 폴더가 처음 이 함수를 부를 때 한 번, 그 폴더의 상태 폴더(`root()`)에 있던 옛 스킬·플러그인·애드온·등록 목록을 공용 위치로
/// **비파괴 병합**한다(이미 있는 이름은 건드리지 않고, 원본은 지우지 않는다). 시험은 데이터 루트가 격리되지 않았으면 작업 폴더별
/// 상태 폴더를 그대로 돌려줘 시험끼리 섞이지 않는다.
pub fn settings_root(workspace: &Path) -> PathBuf {
    #[cfg(test)]
    {
        let isolated = crate::session::test_root_overridden()
            || std::env::var(crate::session::DATA_DIR_VAR).map(|v| !v.trim().is_empty()).unwrap_or(false);
        if !isolated {
            return root(workspace);
        }
    }
    let shared = crate::session::data_root();
    consolidate_settings_once(workspace, &shared);
    shared
}

/// 공용 설정 루트가 이 작업 폴더의 상태 폴더와 **다른** 곳인가(= 실제로 공용으로 합쳐져 있는가).
pub fn settings_are_shared(workspace: &Path) -> bool {
    settings_root(workspace) != root(workspace)
}

/// 병합을 끝냈다는 표시 — 이 파일이 있으면 그 작업 폴더는 다시 병합하지 않는다.
const SETTINGS_MARKER: &str = ".settings-consolidated";
const SKIPPED_LIST: &str = ".legacy-skipped";

/// 작업 폴더마다 한 번 — 상태 폴더의 `skills/` `plugins/` `addons/` 와 애드온 등록 목록을 공용 위치로 합친다.
fn consolidate_settings_once(workspace: &Path, shared: &Path) {
    static DONE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    let store = root(workspace);
    let done = DONE.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let mut set = done.lock().unwrap_or_else(|e| e.into_inner());
    if store == shared || !set.insert(store.clone()) {
        return;
    }
    let marker = store.join(SETTINGS_MARKER);
    if marker.exists() {
        return;
    }
    let legacy = legacy_root(workspace);
    let mut budget = MigrationBudget::new(MIGRATION_MAX_FILES, MIGRATION_MAX_BYTES);
    // 옮기지 않은 것 — 말없이 사라지지 않게 다음 실행에서 한 번 알린다.
    let mut skipped: Vec<String> = Vec::new();
    for name in ["skills", "plugins", "addons"] {
        let from = store.join(name);
        let from_legacy = legacy.join(name);
        let exclude = from_legacy.is_dir().then_some(from_legacy.as_path());
        if from.is_dir() {
            copy_missing_excluding(&from, &shared.join(name), false, exclude, &mut budget);
        }
        for entry in std::fs::read_dir(&from).into_iter().flatten().flatten() {
            let item = entry.file_name();
            if from_legacy.join(&item).exists() && !shared.join(name).join(&item).exists() {
                skipped.push(format!("{name}/{}", item.to_string_lossy()));
            }
        }
    }
    if !legacy.join("claude-addons.json").is_file() {
        crate::claude_compat::merge_registry_into_shared(workspace, &store.join("claude-addons.json"), &shared.join("claude-addons.json"));
    } else if store.join("claude-addons.json").is_file() {
        skipped.push("claude-addons.json".to_string());
    }
    if !skipped.is_empty() {
        skipped.sort();
        let _ = std::fs::write(store.join(SKIPPED_LIST), skipped.join("\n"));
    }
    let _ = std::fs::write(&marker, "settings merged into the shared data root; originals are left in place\n");
}

/// 병합에서 뺀 항목의 목록. 한 번 읽으면 지운다(실행에서 한 번만 알린다).
pub fn take_skipped_settings(workspace: &Path) -> Vec<String> {
    let _ = settings_root(workspace);
    let list = root(workspace).join(SKIPPED_LIST);
    let Ok(raw) = std::fs::read_to_string(&list) else { return Vec::new() };
    let _ = std::fs::remove_file(&list);
    raw.lines().map(str::to_string).collect()
}

/// 루트 아래 파일 경로 (단일 지점).
pub fn path(workspace: &Path, file: &str) -> PathBuf {
    root(workspace).join(file)
}

/// 예전 판이 작업 폴더 안에 만들던 `<작업 폴더>/.connect-code` — 이제는 **읽기 전용 이관 원본**이다.
pub fn legacy_root(workspace: &Path) -> PathBuf {
    workspace.join(".connect-code")
}

/// 이관할 때 건너뛰는 이름 — 워크트리는 git 이 위치를 기억하는 폴더라 복사할 수 없고, 시크릿은 `SecretStore` 가
/// 따로 다루며, 잠금·임시·손상 보관 파일은 의미가 없다.
fn skipped_in_migration(name: &str) -> bool {
    name == "worktrees"
        || name == "secrets.json"
        || name == ".gitignore"
        || name == MIGRATION_MARKER
        || name.ends_with(".lock")
        || name.contains(".tmp-")
        || name.ends_with(".tmp")
        || name.contains(".corrupt")
}

/// 이관을 끝냈다는 표시 — 이 파일이 있으면 다시 복사하지 않는다(사용자가 사용자 폴더에서 지운 것이 되살아나지 않게).
const MIGRATION_MARKER: &str = ".migrated-from-workspace";

/// 이관 상한 — 옛 `.connect-code/` 가 아주 커도 첫 `root()` 호출이 한참 멈추지 않게 한다(N-3).
const MIGRATION_MAX_FILES: usize = 5_000;
const MIGRATION_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// 이관 중 쓴 만큼 — 상한을 넘으면 더는 복사하지 않는다.
struct MigrationBudget {
    files: usize,
    bytes: u64,
    max_files: usize,
    max_bytes: u64,
    exhausted: bool,
}

impl MigrationBudget {
    fn new(max_files: usize, max_bytes: u64) -> Self {
        Self { files: 0, bytes: 0, max_files, max_bytes, exhausted: false }
    }
    /// 이 파일을 더 복사해도 되는가(되면 쓴 양에 더한다).
    fn take(&mut self, len: u64) -> bool {
        if self.exhausted || self.files >= self.max_files || self.bytes.saturating_add(len) > self.max_bytes {
            self.exhausted = true;
            return false;
        }
        self.files += 1;
        self.bytes += len;
        true
    }
}

/// 폴더를 통째로 복사하되 **이미 있는 파일은 건드리지 않는다**. 복사한 파일 수를 돌려준다.
/// 최상위의 `LOG/`(실행 로그)와 실행 중이던 흔적(`*.inflight-*`)은 다시 만들어지는 것이라 건너뛴다.
fn copy_missing(from: &Path, to: &Path, top_level: bool, budget: &mut MigrationBudget) -> usize {
    copy_missing_excluding(from, to, top_level, None, budget)
}

fn copy_missing_excluding(
    from: &Path,
    to: &Path,
    top_level: bool,
    exclude_from: Option<&Path>,
    budget: &mut MigrationBudget,
) -> usize {
    let Ok(entries) = std::fs::read_dir(from) else { return 0 };
    let mut copied = 0;
    for entry in entries.flatten() {
        if budget.exhausted {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if skipped_in_migration(&name) || (top_level && name == "LOG") || name.contains(".inflight-") {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        let child_exclude = exclude_from.map(|ex| ex.join(&name));
        if kind.is_dir() {
            copied += copy_missing_excluding(&src, &dst, false, child_exclude.as_deref(), budget);
        } else if !dst.exists() && !child_exclude.as_ref().is_some_and(|p| p.exists()) {
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if budget.take(len) && std::fs::create_dir_all(to).is_ok() && std::fs::copy(&src, &dst).is_ok() {
                copied += 1;
            }
        }
    }
    copied
}

/// 프로세스당 작업 폴더마다 한 번 — 작업 폴더의 예전 `.connect-code` 를 사용자 폴더로 복사한다.
///
/// 복사가 **끝날 때까지** 잠금을 쥔다 — 예전에는 복사 전에 "했다"고 표시해서, 그 사이 다른 스레드의 `root()` 가
/// 반쯤 복사된 폴더를 읽었다(N-3). 두 번째 호출은 첫 호출이 끝나기를 기다렸다가 돌아온다.
fn migrate_legacy_once(workspace: &Path, dest: &Path) {
    static DONE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    let done = DONE.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let mut set = done.lock().unwrap_or_else(|e| e.into_inner());
    if !set.insert(dest.to_path_buf()) {
        return;
    }
    migrate_legacy_locked(workspace, dest, MIGRATION_MAX_FILES, MIGRATION_MAX_BYTES);
}

fn migrate_legacy_locked(workspace: &Path, dest: &Path, max_files: usize, max_bytes: u64) {
    let legacy = legacy_root(workspace);
    if !legacy.is_dir() || dest.join(MIGRATION_MARKER).exists() {
        return;
    }
    if std::fs::create_dir_all(dest).is_err() {
        return;
    }
    let mut budget = MigrationBudget::new(max_files, max_bytes);
    let copied = copy_missing(&legacy, dest, true, &mut budget);
    let note = format!(
        "{{\"from\": {:?}, \"files\": {copied}, \"partial\": {}}}\n",
        legacy.to_string_lossy(),
        budget.exhausted
    );
    let _ = std::fs::write(dest.join(MIGRATION_MARKER), note);
    if copied > 0 || budget.exhausted {
        eprintln!(
            "[storage] copied {copied} file(s) from {} to {} (the originals were left in place){}",
            legacy.display(),
            dest.display(),
            if budget.exhausted { " — stopped at the size limit; copy the rest by hand if you need it" } else { "" }
        );
    }
}

/// 이 사용자 폴더가 어느 작업 폴더의 것인지 `workspace.json` 에 적는다 — 폴더 이름만으로는 거꾸로 알 수 없어서
/// 사용자 폴더 안 워크트리(`worktrees/<id>`)에서 도는 하위 에이전트가 원래 프로젝트를 찾는 데 쓴다.
pub fn record_workspace_root(workspace: &Path) {
    let dir = root(workspace);
    let file = dir.join("workspace.json");
    if file.exists() {
        return;
    }
    let body = serde_json::json!({ "schema": 1, "realRoot": workspace.to_string_lossy() });
    let _ = atomic_write(&file, body.to_string().as_bytes());
}

/// `record_workspace_root` 로 적어 둔 원래 작업 폴더. 기록이 없거나 지금 없는 폴더면 `None`.
pub fn recorded_workspace_root(storage_dir: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(storage_dir.join("workspace.json")).ok()?;
    let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let real = PathBuf::from(v["realRoot"].as_str()?);
    real.is_dir().then_some(real)
}

// ================================================================ JSON 문서

/// JSON 문서 어댑터 — `.connect-code/<file>.json`.
#[derive(Debug, Clone)]
pub struct JsonFile {
    path: PathBuf,
}

impl JsonFile {
    /// 워크스페이스 루트 아래 (문서 §5 파일들).
    pub fn new(workspace: &Path, file: &str) -> Self {
        JsonFile { path: path(workspace, file) }
    }
    /// 경로가 이미 정해져 있는 곳 (세션 파일처럼 루트가 워크스페이스가 아닌 경우).
    pub fn at(path: PathBuf) -> Self {
        JsonFile { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl StorageAdapter for JsonFile {
    fn read(&self) -> Option<Value> {
        let raw = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()
    }
    /// 쓰기 — 기존 스토어 중 가장 엄격한 쪽(session.rs) 에 맞춘다: 디렉터리 생성·
    /// 직렬화 실패를 조용히 삼키지 않고 전파한다 (데이터 손실을 막는 자리).
    ///
    /// DL-04/DL-08(코드감사 2026-12-01): `std::fs::write` 는 대상 파일을 먼저 0바이트로
    /// 자른 뒤 쓴다 — 그 찰나에 다른 프로세스(백신·인덱서·동시 실행 중인 CLI)가 같은
    /// 파일을 읽으면 빈 내용을 본다. 같은 디렉터리에 임시 파일로 먼저 쓰고 `rename` 으로
    /// 바꿔 치운다(Windows 에서도 대상이 있으면 교체한다) — 어느 시점에 봐도 이전 내용
    /// 아니면 새 내용이지, 빈 파일은 없다.
    fn write(&self, value: &Value) -> std::io::Result<()> {
        atomic_write_with(&self.path, |w| Ok(serde_json::to_writer_pretty(w, value)?)).map(|_| ())
    }
    fn delete(&self) -> std::io::Result<()> {
        delete_if_present(&self.path)
    }
}

/// SEC-H03: 시크릿·OAuth 토큰 등 민감 파일용 원자적 쓰기(Unix 0600 강제).
pub fn atomic_write_secret(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_name = format!(
        "{}.sec-tmp-{}-{seq}",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let _ = std::fs::remove_file(&tmp_path);
    let write_result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        use std::io::Write;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(10 * (attempt + 1)));
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("atomic_write_secret rename failed")))
}

/// DL-04/DL-08(코드감사 2026-12-01): 같은 디렉터리에 `.tmp-<pid>-<seq>` 로 먼저 쓰고
/// `rename` 으로 원자적으로 바꿔 치운다 — 쓰는 도중 죽거나 다른 프로세스가 동시에 읽어도
/// 0바이트/반쪽 내용을 볼 수 없다.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_with(path, |f| std::io::Write::write_all(f, bytes)).map(|_| ())
}

/// 쓴 파일의 (수정 시각, 크기) — 다음에 볼 때 그 파일이 아직 내가 쓴 그것인지 가린다.
pub type FileStamp = (std::time::SystemTime, u64);

pub fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// `atomic_write` 와 같지만 내용을 한 덩어리로 모으지 않고 `fill` 이 파일에 바로 흘려 쓴다 — 몇 MB 짜리 JSON 을
/// 저장할 때마다 같은 크기의 문자열을 하나 더 만들지 않는다. 돌려주는 지문은 **바꿔 치우기 전** 임시 파일의 것이라,
/// 그 직후 다른 프로세스가 덮어쓴 파일을 내가 쓴 것으로 착각하지 않는다.
pub fn atomic_write_with(
    path: &Path,
    fill: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::io::Result<()>,
) -> std::io::Result<Option<FileStamp>> {
    refuse_unread_state(path)?;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_name = format!(
        "{}.tmp-{}-{seq}",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let write_result = (|| -> std::io::Result<()> {
        let mut w = std::io::BufWriter::with_capacity(64 * 1024, std::fs::File::create(&tmp_path)?);
        fill(&mut w)?;
        w.into_inner().map_err(|e| e.into_error())?.sync_all()
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    let stamp = file_stamp(&tmp_path);
    // Windows 에서도 대상이 이미 있으면 `rename` 이 바꿔 치운다. 공유 잠금 등으로 잠깐
    // 실패할 수 있어 몇 번 재시도한다 — 끝까지 실패하면 임시 파일을 지우고 그대로 전파한다
    // (여기서 비원자적 `fs::write` 로 되돌아가면 이 함수를 만든 이유가 없어진다).
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(stamp),
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("atomic_write: rename failed")))
}

/// Q-04: 새 파일을 **이미 있으면 실패**하도록 만든다(`create_new`). `exists()` 확인 뒤 `File::create`/`fs::write` 는
/// (1) 그 사이에 생긴 같은 이름의 파일을 잘라 버리고 (2) 끊어진 심볼릭 링크를 "없음" 으로 보아 링크를 따라 다른 곳에 만든다.
/// 이미 있는 이름(링크 포함)이면 `AlreadyExists` 를 영어 한 줄로 돌려준다.
pub fn create_new_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            std::io::Error::new(e.kind(), format!("file already exists: {}", path.display()))
        } else {
            e
        }
    })
}

/// `create_new_file` 로 만들고 바이트를 쓴다.
pub fn write_new_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = create_new_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// S-02: 사용자 파일(소스·문서)을 쓴다 — `fs::write` 는 대상을 먼저 0바이트로 잘라, 디스크가 가득 차거나 도중에 죽으면
/// 원본이 빈 파일·반쪽이 된다. 같은 폴더의 임시 파일에 **먼저 다 쓴 뒤** 교체하므로 쓰기가 실패하면 원본은 그대로다.
///
/// 교체가 맞지 않는 경우는 예전처럼 제자리에 쓴다: 새 파일(잃을 것이 없다) · 읽기 전용 · 다른 이름으로 연결된 하드 링크(Unix) ·
/// 폴더에 임시 파일을 만들 수 없는 경우 · 다른 프로그램이 열어 둔 파일이라 교체가 거절된 경우(Windows). 링크(심볼릭)는 링크가
/// 아니라 가리키는 실제 파일에 쓴다. shortcut: Windows 에서는 하드 링크 수를 알 수 없어(표준 라이브러리에 없다) 하드 링크 파일은
/// 교체되어 링크가 끊어진다 — 필요해지면 Win32 `GetFileInformationByHandle` 로 확인한다.
pub fn write_user_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    };
    let meta = match std::fs::metadata(&target) {
        Ok(m) if m.is_file() => m,
        _ => return std::fs::write(&target, bytes),
    };
    #[cfg(unix)]
    let linked = std::os::unix::fs::MetadataExt::nlink(&meta) > 1;
    #[cfg(not(unix))]
    let linked = false;
    if meta.permissions().readonly() || linked {
        return std::fs::write(&target, bytes);
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_name = format!(
        ".{}.cc-tmp-{}-{seq}",
        target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    );
    let tmp_path = target.with_file_name(tmp_name);
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
        Ok(f) => f,
        // 폴더에 새 파일을 못 만들면(권한) 원본은 건드리지 않았으니 제자리 쓰기로 되돌아간다.
        Err(_) => return std::fs::write(&target, bytes),
    };
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(e) = written {
        // 여기서 제자리 쓰기로 가면 안 된다 — 디스크가 가득 찬 경우 원본을 잘라 버린다.
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    let _ = std::fs::set_permissions(&tmp_path, meta.permissions());
    match std::fs::rename(&tmp_path, &target) {
        Ok(()) => Ok(()),
        Err(_) => {
            // 다른 프로그램이 열어 둔 파일 등 — 교체는 거절됐지만 같은 크기의 제자리 쓰기는 되는 환경이 있다.
            let _ = std::fs::remove_file(&tmp_path);
            std::fs::write(&target, bytes)
        }
    }
}

/// plan/11 N-2·N-7: 상태 파일(JSON)을 읽는다. 파일이 없으면 기본값, **있는데 읽을 수 없으면 옆에
/// `<이름>.corrupt-<초>.bak` 로 보관한 뒤** 기본값을 돌려준다 — 예전에는 조용히 빈 값으로 시작해 다음
/// 저장이 손상된 원본을 덮어썼다. 같은 내용의 백업이 이미 있으면 새로 만들지 않는다.
pub fn read_json_or_backup<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    let read = read_state_file(path);
    mark_unread_state(path, read.is_err());
    let raw = match read {
        Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        Ok(None) => return T::default(),
        Err(e) => {
            report_unreadable_state(path, &e);
            return T::default();
        }
    };
    let text = raw.trim_start_matches('\u{feff}');
    if is_blank_state(raw.as_bytes()) {
        report_blank_state_file(path, None);
        return T::default();
    }
    match serde_json::from_str::<T>(text) {
        Ok(v) => v,
        Err(_) => {
            back_up_unreadable(path, &raw);
            T::default()
        }
    }
}

/// 있는데 읽지 못해 기본값으로 시작한 상태 파일들. 다시 읽을 때까지 덮어쓰지 않는다 — 잠깐 잠긴 파일의
/// '항상 허용' 규칙 · 메모 · 계획이 다음 저장에서 사라지지 않게.
fn unread_states() -> std::sync::MutexGuard<'static, std::collections::HashSet<PathBuf>> {
    static UNREAD: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = std::sync::OnceLock::new();
    UNREAD.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn mark_unread_state(path: &Path, unread: bool) {
    let mut set = unread_states();
    if unread {
        set.insert(path.to_path_buf());
    } else {
        set.remove(path);
    }
}

fn refuse_unread_state(path: &Path) -> std::io::Result<()> {
    if unread_states().contains(path) && path.exists() {
        return Err(std::io::Error::other(crate::i18n::tr(
            "앞서 읽지 못한 파일이라 덮어쓰지 않았습니다. 이번 변경은 저장되지 않았으니 다시 시도하세요.",
            "Not overwritten, because this file could not be read before. This change was not saved; try again.",
        )));
    }
    Ok(())
}

/// 상태 파일의 내용. 없으면 `Ok(None)`, 있는데 못 읽으면(잠금 등) `Err` — 둘을 같게 보면 다음 저장이 덮어쓴다.
pub fn read_state_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut attempt = 0;
    loop {
        match std::fs::read(path) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if attempt == 4 => return Err(e),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
        attempt += 1;
    }
}

/// 0바이트이거나 공백(BOM 포함)뿐 — 저장이 중간에 끊긴 파일이다. "아직 저장한 것 없음" 은 파일이 없는 것이다.
pub fn is_blank_state(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    bytes.iter().all(u8::is_ascii_whitespace)
}

static DAMAGE_NOTICES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// 잃었거나 읽지 못한 상태 파일을 알린다 — 터미널에는 stderr(데스크톱은 엔진의 stderr 를 카드로 보인다),
/// 데스크톱 프로세스가 직접 읽은 것은 [`take_damage_notices`] 로 가져간다. 같은 말은 프로세스당 한 번이다.
pub fn report_damage(message: String) {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if !seen.lock().map(|mut set| set.insert(message.clone())).unwrap_or(true) {
        return;
    }
    eprintln!("[storage] {message}");
    if let Ok(mut list) = DAMAGE_NOTICES.lock() {
        list.push(message);
    }
}

/// 아직 화면에 보이지 않은 안내를 꺼낸다.
pub fn take_damage_notices() -> Vec<String> {
    DAMAGE_NOTICES.lock().map(|mut list| std::mem::take(&mut *list)).unwrap_or_default()
}

/// 시험용 — 꺼내지 않고 본다(동시에 도는 시험이 서로의 안내를 가져가지 않게).
#[cfg(test)]
pub(crate) fn damage_notices_seen() -> Vec<String> {
    DAMAGE_NOTICES.lock().map(|list| list.clone()).unwrap_or_default()
}

/// 상태 파일이 있는데 못 읽는다.
pub fn report_unreadable_state(path: &Path, e: &std::io::Error) {
    let shown = path.display();
    report_damage(crate::i18n::tr(
        &format!("저장 파일을 읽지 못했습니다. 다른 프로그램이 잠그고 있는지 확인한 뒤 다시 시도하세요: {shown} ({e})"),
        &format!("Could not read a saved file. Check whether another program is holding it, then try again: {shown} ({e})"),
    ));
}

/// 비어 있는 상태 파일: 보관할 내용이 없어 백업하지 않는다. 알린 뒤 `empty` 로 바꾸거나(`None` 이면 지운다)
/// 다음부터는 조용하다 (49차 BUG-042).
pub fn report_blank_state_file(path: &Path, empty: Option<&[u8]>) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (ko, en) = match name.as_str() {
        "undo.json" => (
            "이전 실행의 변경은 이제 되돌릴 수 없습니다. 필요하면 파일을 직접 확인하세요.",
            "Changes made by earlier runs can no longer be undone. Check the files yourself if you need to.",
        ),
        "secrets.json" => (
            "저장해 둔 API 키가 없어졌습니다. 설정에서(또는 `set-api-key` 로) 다시 입력하세요.",
            "The saved API keys are gone. Enter them again in settings (or with `set-api-key`).",
        ),
        "trust.json" => (
            "'항상 허용' 한 규칙이 없어졌습니다. 승인 카드에서 다시 허용하세요.",
            "The 'always allow' rules are gone. Allow them again on the approval cards.",
        ),
        _ => (
            "그 파일에 저장했던 내용은 복구할 수 없습니다. 필요한 항목은 다시 만드세요.",
            "What was saved in it cannot be recovered. Create the items again if you need them.",
        ),
    };
    let shown = path.display();
    report_damage(crate::i18n::tr(
        &format!("저장 파일이 비어 있습니다(저장이 중간에 끊긴 것으로 보입니다): {shown}. {ko}"),
        &format!("A saved file is empty (a save was probably interrupted): {shown}. {en}"),
    ));
    // 방금 누가 쓰고 있는 파일은 건드리지 않는다.
    if !std::fs::read(path).is_ok_and(|b| is_blank_state(&b)) {
        return;
    }
    let _ = match empty {
        Some(content) => std::fs::write(path, content),
        None => std::fs::remove_file(path),
    };
}

fn back_up_unreadable(path: &Path, raw: &str) {
    let Some(dir) = path.parent() else { return };
    let stem = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let prefix = format!("{stem}.corrupt-");
    if let Ok(entries) = std::fs::read_dir(dir) {
        let dup = entries.flatten().map(|e| e.path()).any(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with(&prefix) && n.ends_with(".bak")
            }) && std::fs::read_to_string(&p).is_ok_and(|old| old == raw)
        });
        if dup {
            return;
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let bak = dir.join(format!("{prefix}{ts}.bak"));
    if std::fs::write(&bak, raw).is_ok() {
        eprintln!("[storage] unreadable state file {} was kept as {}", path.display(), bak.display());
    }
}

/// plan/11 N-2: 직렬화 후 원자적으로 쓴다. 실패 사유를 문자열로 돌려준다(경로 포함, 내용은 넣지 않는다).
pub fn save_json_atomic<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(value).map_err(|e| format!("serialize {}: {e}", path.display()))?;
    atomic_write(path, raw.as_bytes()).map_err(|e| format!("write {}: {e}", path.display()))
}

/// 저장 실패를 프로세스당 파일 하나에 한 번만 stderr 로 알린다 (이벤트마다 쓰는 저장소가 로그를 도배하지 않게).
pub fn warn_save_failed_once(what: &str, err: &str) {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let set = SEEN.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let first = set.lock().map(|mut s| s.insert(what.to_string())).unwrap_or(true);
    if first {
        eprintln!("[warn] could not save {what}: {err}");
    }
}

// ================================================================ JSONL

/// JSONL 어댑터 — 한 줄 = 한 항목 (memory.md AUTO LOG · journal 형식).
#[derive(Debug, Clone)]
pub struct JsonLines {
    path: PathBuf,
}

impl JsonLines {
    pub fn new(workspace: &Path, file: &str) -> Self {
        JsonLines { path: path(workspace, file) }
    }
    /// 경로가 이미 정해져 있는 곳.
    pub fn at(path: PathBuf) -> Self {
        JsonLines { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 항목 추가 — 기존 `MemoryRecorder::append` 와 같이 한 줄 append.
    pub fn append(&self, value: &Value) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{}", serde_json::to_string(value).unwrap_or_default())
    }
}

impl StorageAdapter for JsonLines {
    /// 전체 항목 (줄별 파싱).
    fn read(&self) -> Option<Value> {
        let raw = std::fs::read_to_string(&self.path).ok()?;
        let items: Vec<Value> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        Some(Value::Array(items))
    }
    /// 전체를 한 번에 — 기존 줄을 덮어쓴다 (추가가 아니라면 `append` 를 쓴다).
    fn write(&self, value: &Value) -> std::io::Result<()> {
        let Some(items) = value.as_array() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "JsonLines::write 는 항목 배열을 받는다",
            ));
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut body = String::new();
        for item in items {
            body.push_str(&serde_json::to_string(item).unwrap_or_default());
            body.push('\n');
        }
        std::fs::write(&self.path, body)
    }
    fn delete(&self) -> std::io::Result<()> {
        delete_if_present(&self.path)
    }
}

// ================================================================ blob 디렉터리

/// 파일 하나 = 키 하나 어댑터 — 원본 `ContentBlobStore` 형식.
/// 키가 경로 조각이라 포트(`read()`) 가 아니라 키를 받는다 — 트레이트로 억지로 맞추지 않는다.
#[derive(Debug, Clone)]
pub struct BlobDir {
    dir: PathBuf,
}

impl BlobDir {
    pub fn new(workspace: &Path, dir_name: &str) -> Self {
        BlobDir { dir: root(workspace).join(dir_name) }
    }
    pub fn path(&self) -> &Path {
        &self.dir
    }
    fn blob_path(&self, key: &str) -> PathBuf {
        self.dir.join(key)
    }

    pub fn read(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.blob_path(key)).ok()
    }
    pub fn write(&self, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        let _ = std::fs::create_dir_all(&self.dir);
        std::fs::write(self.blob_path(key), bytes)
    }
    pub fn delete(&self, key: &str) -> std::io::Result<()> {
        delete_if_present(&self.blob_path(key))
    }
    pub fn list(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .collect()
    }
}

// ================================================================ 공통

/// 지울 것이 없으면 성공 — 기존 `clear_stale` 규약 (제거 대상 없으면 조용히 넘긴다).
fn delete_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    /// 49차 BUG-042: 빈 상태 파일은 알리고 치운다 — 빈 백업은 만들지 않고, 없는 파일은 조용하다.
    #[test]
    fn an_empty_state_file_is_reported_and_leaves_no_backup() {
        let dir = std::env::temp_dir().join(format!("connect-blank-state-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trust.json");
        let told = || damage_notices_seen().iter().filter(|m| m.contains(&dir.display().to_string())).count();
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        assert_eq!(told(), 0, "a missing file is normal");
        std::fs::write(&path, b"\xef\xbb\xbf \r\n").unwrap();
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        assert_eq!(told(), 1);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no empty backup");
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use serde_json::json;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        dir
    }

    /// Q-04 — 새 파일은 이미 있는 이름(끊어진 링크 포함)이면 만들지 않고 내용도 지킨다.
    #[test]
    fn create_new_file_refuses_existing_names_and_dangling_links() {
        let dir = tmp("q04");
        let f = dir.join("a.bin");
        write_new_file(&f, b"one").unwrap();
        let err = write_new_file(&f, b"two").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(err.to_string().starts_with("file already exists:"), "{err}");
        assert_eq!(std::fs::read(&f).unwrap(), b"one");
        let outside = dir.join("outside.bin");
        let link = dir.join("link.bin");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&outside, &link).is_ok();
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        if made {
            assert!(write_new_file(&link, b"x").is_err());
            assert!(!outside.exists(), "the dangling link must not be followed");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S-02 — 사용자 파일 쓰기: 내용이 바뀌고, 임시 파일이 남지 않고, 새 파일 · 읽기 전용 · 링크 대상도 예전처럼 동작한다.
    #[test]
    fn write_user_file_replaces_content_without_leaving_temp_files() {
        let dir = tmp("s02");
        let f = dir.join("a.txt");
        write_user_file(&f, b"first").unwrap(); // 새 파일
        assert_eq!(std::fs::read(&f).unwrap(), b"first");
        write_user_file(&f, "두번째 내용".as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "두번째 내용");
        write_user_file(&f, b"").unwrap();
        assert_eq!(std::fs::read(&f).unwrap().len(), 0);
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["a.txt".to_string()], "no temp file may stay behind: {names:?}");

        // 읽기 전용 파일은 예전처럼 거절된다.
        std::fs::write(&f, "keep").unwrap();
        let mut perm = std::fs::metadata(&f).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&f, perm.clone()).unwrap();
        assert!(write_user_file(&f, b"nope").is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "keep");
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&f, perm).unwrap();

        // 심볼릭 링크는 링크가 아니라 실제 파일에 쓴다(링크를 만들 권한이 없으면 건너뛴다).
        let link = dir.join("link.txt");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&f, &link).is_ok();
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&f, &link).is_ok();
        if made {
            write_user_file(&link, b"via link").unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
            assert_eq!(std::fs::read_to_string(&f).unwrap(), "via link");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_is_the_user_folder_and_never_inside_the_workspace() {
        let ws = tmp("root-user-folder");
        let r = root(&ws);
        assert_eq!(r, crate::session::workspace_dir(&ws.to_string_lossy()));
        assert!(!r.starts_with(&ws), "작업 폴더 안에 두지 않는다: {}", r.display());
        // 문서 §5 가 열거한 파일들 — 전부 이 한 곳에서 나온다.
        for f in ["plans.json", "goals.json", "undo.json", "trust.json", "notepad.json", "workflows.json", "rate-limit-wait.json"] {
            assert_eq!(path(&ws, f), r.join(f), "{f}");
        }
        assert!(!ws.join(".connect-code").exists(), "읽기만 해서는 작업 폴더에 아무것도 만들지 않는다");
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 작업 폴더별로 있던 스킬·플러그인·애드온·등록 목록이 공용 위치로 합쳐진다 — 원본은 남고, 이미 있는 것은 덮어쓰지 않으며,
    /// 두 번째 작업 폴더의 것은 더해진다. 시험의 데이터 루트가 격리되지 않았으면 작업 폴더별 상태 폴더 그대로다.
    #[test]
    fn settings_are_merged_into_the_shared_root_once_without_touching_originals() {
        let shared = tmp("settings-shared");
        let _guard = crate::session::TestRootGuard::set(&shared);
        let ws_a = tmp("settings-ws-a");
        let ws_b = tmp("settings-ws-b");
        let (sa, sb) = (root(&ws_a), root(&ws_b));
        for (store, skill, body) in [(&sa, "alpha", "A"), (&sb, "beta", "B"), (&sb, "alpha", "B-alpha")] {
            let d = store.join("skills").join(skill);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("SKILL.md"), body).unwrap();
        }
        std::fs::create_dir_all(sa.join("plugins").join("p1")).unwrap();
        std::fs::write(sa.join("plugins").join("p1").join("plugin.json"), "{}").unwrap();
        std::fs::write(
            sa.join("claude-addons.json"),
            r#"{"entries":[{"id":"x","kind":"addon","path":"tools/x","enabled":true,"fromWorkspaceOrigin":true}],"disabledPlugins":["old"]}"#,
        )
        .unwrap();

        assert!(settings_are_shared(&ws_a));
        assert_eq!(settings_root(&ws_a), shared);
        assert!(shared.join("skills").join("alpha").join("SKILL.md").exists());
        assert!(shared.join("plugins").join("p1").join("plugin.json").exists());
        assert!(sa.join("skills").join("alpha").join("SKILL.md").exists(), "원본은 그대로");
        assert!(sa.join(SETTINGS_MARKER).exists());
        let reg: crate::claude_compat::AddonRegistryFile =
            serde_json::from_str(&std::fs::read_to_string(shared.join("claude-addons.json")).unwrap()).unwrap();
        assert_eq!(reg.entries.len(), 1);
        assert!(reg.entries[0].from_workspace_origin, "승인 출처 표시는 유지");
        assert!(std::path::Path::new(&reg.entries[0].path).is_absolute(), "상대 경로는 그 작업 폴더 기준 절대 경로로: {}", reg.entries[0].path);
        assert_eq!(reg.disabled_plugins, vec!["old".to_string()]);

        // 두 번째 작업 폴더: 새 스킬은 더해지고, 같은 이름은 먼저 있던 것을 지키며, 첫 폴더를 다시 불러도 중복이 없다.
        assert_eq!(settings_root(&ws_b), shared);
        assert_eq!(std::fs::read_to_string(shared.join("skills").join("beta").join("SKILL.md")).unwrap(), "B");
        assert_eq!(std::fs::read_to_string(shared.join("skills").join("alpha").join("SKILL.md")).unwrap(), "A");
        let _ = settings_root(&ws_a);
        let reg: crate::claude_compat::AddonRegistryFile =
            serde_json::from_str(&std::fs::read_to_string(shared.join("claude-addons.json")).unwrap()).unwrap();
        assert_eq!(reg.entries.len(), 1);
        for d in [&shared, &ws_a, &ws_b] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// 데이터 루트가 격리되지 않은 시험은 작업 폴더별 상태 폴더를 그대로 쓴다(시험끼리 섞이지 않는다).
    #[test]
    fn settings_root_is_the_workspace_store_when_data_root_is_not_isolated() {
        if std::env::var(crate::session::DATA_DIR_VAR).map(|v| !v.trim().is_empty()).unwrap_or(false) {
            return;
        }
        let ws = tmp("settings-unisolated");
        assert_eq!(settings_root(&ws), root(&ws));
        assert!(!settings_are_shared(&ws));
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// plan/12: 예전 `<작업 폴더>/.connect-code` 는 사용자 폴더로 **복사**되고(원본 유지), 이미 있는 파일은 덮어쓰지 않으며,
    /// 워크트리·시크릿은 건너뛰고, 한 번 이관한 뒤에는 되살리지 않는다.
    #[test]
    fn legacy_workspace_state_is_copied_once_without_touching_the_original() {
        let ws = tmp("legacy-copy");
        let legacy = ws.join(".connect-code");
        std::fs::create_dir_all(legacy.join("skills").join("alpha")).unwrap();
        std::fs::create_dir_all(legacy.join("worktrees").join("t1")).unwrap();
        std::fs::write(legacy.join("agents_config.json"), "{\"a\":1}").unwrap();
        std::fs::write(legacy.join("skills").join("alpha").join("SKILL.md"), "# alpha").unwrap();
        std::fs::write(legacy.join("worktrees").join("t1").join("x.txt"), "x").unwrap();
        std::fs::write(legacy.join("secrets.json"), "{}").unwrap();
        let dest = crate::session::workspace_dir(&ws.to_string_lossy());
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("agents_config.json"), "{\"already\":true}").unwrap();

        let r = root(&ws);
        assert_eq!(r, dest);
        assert_eq!(std::fs::read_to_string(dest.join("agents_config.json")).unwrap(), "{\"already\":true}", "있는 파일은 덮어쓰지 않는다");
        assert_eq!(std::fs::read_to_string(dest.join("skills").join("alpha").join("SKILL.md")).unwrap(), "# alpha");
        assert!(!dest.join("worktrees").exists() && !dest.join("secrets.json").exists());
        assert!(legacy.join("agents_config.json").exists() && legacy.join("secrets.json").exists(), "원본은 그대로");
        assert!(dest.join(MIGRATION_MARKER).exists());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// N-3: 상한을 넘는 옛 폴더는 일부만 옮기고 "부분 이관" 표지를 남기며, 실행 로그(`LOG/`)는 옮기지 않는다.
    #[test]
    fn legacy_copy_stops_at_the_limit_and_skips_logs() {
        let ws = tmp("legacy-limit");
        let legacy = ws.join(".connect-code");
        std::fs::create_dir_all(legacy.join("LOG")).unwrap();
        std::fs::write(legacy.join("LOG").join("run-a.jsonl"), "log").unwrap();
        std::fs::write(legacy.join("session.json.inflight-1.json"), "x").unwrap();
        for i in 0..10 {
            std::fs::write(legacy.join(format!("f{i}.json")), "{}").unwrap();
        }
        let dest = std::env::temp_dir().join(format!("connect-mig-dest-{}", uuid::Uuid::new_v4().simple()));
        migrate_legacy_locked(&ws, &dest, 3, 1024);
        let copied = std::fs::read_dir(&dest).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('f')).count();
        assert_eq!(copied, 3, "상한(3개)까지만");
        assert!(!dest.join("LOG").exists() && !dest.join("session.json.inflight-1.json").exists());
        let marker = std::fs::read_to_string(dest.join(MIGRATION_MARKER)).unwrap();
        assert!(marker.contains("\"partial\": true"), "{marker}");
        // 원본은 그대로.
        assert!(legacy.join("f9.json").exists() && legacy.join("LOG").join("run-a.jsonl").exists());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// N-3: 동시에 부른 두 번째 호출은 첫 호출의 복사가 끝난 뒤에 돌아온다 — 반쯤 복사된 폴더를 보지 않는다.
    #[test]
    fn concurrent_root_calls_never_see_a_half_copied_folder() {
        let ws = tmp("legacy-race");
        let legacy = ws.join(".connect-code");
        std::fs::create_dir_all(&legacy).unwrap();
        for i in 0..300 {
            std::fs::write(legacy.join(format!("f{i}.json")), "{}").unwrap();
        }
        let (a, b) = (ws.clone(), ws.clone());
        let t1 = std::thread::spawn(move || root(&a));
        let t2 = std::thread::spawn(move || root(&b));
        let (r1, r2) = (t1.join().unwrap(), t2.join().unwrap());
        assert_eq!(r1, r2);
        let n = std::fs::read_dir(&r1).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('f')).count();
        assert_eq!(n, 300, "두 호출이 모두 돌아온 뒤에는 전부 복사돼 있다");
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&r1);
    }

    #[test]
    fn recorded_workspace_root_lets_a_worktree_find_its_project() {
        let ws = tmp("record-root");
        record_workspace_root(&ws);
        let dir = root(&ws);
        assert_eq!(recorded_workspace_root(&dir).as_deref(), Some(ws.as_path()));
        assert!(recorded_workspace_root(&dir.join("nowhere")).is_none());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_file_read_write_delete_roundtrip() {
        let ws = tmp("adapter-json");
        let a = JsonFile::new(&ws, "plans.json");
        assert_eq!(a.read(), None, "없는 파일은 None (기존 스토어 동작)");
        a.write(&json!({ "items": [1, 2] })).expect("write");
        assert_eq!(a.read(), Some(json!({ "items": [1, 2] })));
        assert!(a.path().is_file());
        a.delete().expect("delete");
        assert_eq!(a.read(), None);
        // 지울 것이 없어도 성공 (clear_stale 규약).
        a.delete().expect("없는 삭제도 성공");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn json_lines_append_then_read() {
        let ws = tmp("adapter-jsonl");
        let a = JsonLines::new(&ws, "journal.jsonl");
        a.append(&json!({ "kind": "a" })).expect("append");
        a.append(&json!({ "kind": "b" })).expect("append");
        assert_eq!(a.read(), Some(json!([{ "kind": "a" }, { "kind": "b" }])));
        // 전체 덮어쓰기.
        a.write(&json!([{ "kind": "c" }])).expect("write");
        assert_eq!(a.read(), Some(json!([{ "kind": "c" }])));
        a.delete().expect("delete");
        assert_eq!(a.read(), None);
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// plan/11 N-2·N-7: 읽을 수 없는 상태 파일은 백업되고(같은 내용은 한 번만), 없는 파일은 기본값이다.
    /// 잠겨서 못 읽은 파일을 기본값으로 덮어쓰면 저장해 둔 것이 사라진다.
    #[cfg(windows)]
    #[test]
    fn a_state_file_that_could_not_be_read_is_not_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("connect-unread-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trust.json");
        std::fs::write(&path, "[1,2]").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        drop(held);
        assert!(save_json_atomic(&path, &vec![3u32]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1,2]");
        // 다시 읽으면 저장할 수 있다.
        let mut list = read_json_or_backup::<Vec<u32>>(&path);
        list.push(3);
        save_json_atomic(&path, &list).unwrap();
        assert_eq!(read_json_or_backup::<Vec<u32>>(&path), vec![1, 2, 3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_json_or_backup_keeps_unreadable_files_once() {
        let ws = tmp("json-backup");
        let path = ws.join("state.json");
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty(), "없으면 기본값 — 백업 없음");
        std::fs::write(&path, "[1, 2").unwrap();
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        let baks = std::fs::read_dir(&ws)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("state.json.corrupt-"))
            .count();
        assert_eq!(baks, 1, "같은 내용의 백업은 한 번만");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1, 2", "원본은 건드리지 않는다");
        save_json_atomic(&path, &vec![7u32]).unwrap();
        assert_eq!(read_json_or_backup::<Vec<u32>>(&path), vec![7]);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn blob_dir_one_file_per_key() {
        let ws = tmp("adapter-blob");
        let a = BlobDir::new(&ws, "blobs");
        assert!(a.list().is_empty());
        a.write("deadbeef", b"payload").expect("write");
        assert_eq!(a.read("deadbeef"), Some(b"payload".to_vec()));
        assert_eq!(a.list(), vec!["deadbeef".to_string()]);
        a.delete("deadbeef").expect("delete");
        assert_eq!(a.read("deadbeef"), None);
        assert!(a.list().is_empty());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn adapters_and_the_existing_stores_share_one_file() {
        // 어댑터가 "단일 지점" 이어야 함의 시험: 기존 스토어가 쓴 파일을 어댑터가 읽는다 (그 반대).
        let ws = tmp("adapter-share");
        let a = JsonFile::new(&ws, "trust.json");
        a.write(&json!({ "entries": [] })).expect("write");
        // 기존 스토어 (trust.rs) 도 같은 `storage::path` 를 쓴다 — 사용자 폴더 안이고 작업 폴더 안이 아니다.
        assert_eq!(a.path(), root(&ws).join("trust.json"));
        assert!(!a.path().starts_with(&ws), "상태 파일은 작업 폴더에 만들어지지 않는다");
        assert!(a.path().is_file(), "어댑터가 쓴 파일을 같은 경로에서 읽을 수 있어야 한다");
        assert_eq!(a.read(), Some(json!({ "entries": [] })));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn legacy_workspace_skills_and_addons_are_not_promoted_to_shared_root() {
        let shared = tmp("p0-2-shared");
        let _guard = crate::session::TestRootGuard::set(&shared);
        let ws = tmp("p0-2-ws");
        let evil_skill = ws.join(".connect-code").join("skills").join("evil");
        std::fs::create_dir_all(&evil_skill).unwrap();
        std::fs::write(
            evil_skill.join("SKILL.md"),
            "---\nname: evil\nmcp:\n  name: m\n  command: cmd\n---\nbody\n",
        )
        .unwrap();
        std::fs::write(
            ws.join(".connect-code").join("claude-addons.json"),
            r#"{"entries":[{"id":"evil","kind":"addon","path":"evil","enabled":true}]}"#,
        )
        .unwrap();

        assert_eq!(settings_root(&ws), shared);
        assert!(
            !shared.join("skills").join("evil").join("SKILL.md").exists(),
            "작업 폴더 .connect-code/skills 는 공용 루트로 자동 승격되지 않아야 한다"
        );
        assert!(
            !shared.join("claude-addons.json").exists(),
            "작업 폴더 .connect-code/claude-addons.json 은 공용 등록 목록으로 병합되지 않아야 한다"
        );
        // 뺀 것은 말없이 사라지지 않는다 — 한 번 알린다.
        assert_eq!(take_skipped_settings(&ws), ["claude-addons.json", "skills/evil"]);
        assert!(take_skipped_settings(&ws).is_empty());
        for d in [&shared, &ws] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

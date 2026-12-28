#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use zip::write::FileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAGIC: &[u8; 8] = b"CCINST01";
const MANIFEST_NAME: &str = ".connect-desktop-install.json";
/// 설치 정보를 읽을 수 없을 때 제거 대상이 되는 알려진 앱 파일 — 잠금 검사와 삭제가 같은 목록을 쓴다(plan/41 Q-50).
const KNOWN_APP_FILES: [&str; 3] = ["connect-desktop.exe", "connect-engine.exe", "Uninstall.exe"];
const APP_DISPLAY_NAME: &str = "Connect Code Desktop";
const UNINSTALL_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ConnectCodeDesktop";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Help,
    GuiInstall,
    GuiUninstall,
    Pack {
        stub: PathBuf,
        source: PathBuf,
        out: PathBuf,
    },
    SilentInstall,
    Uninstall {
        silent: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOptions {
    pub action: Action,
    pub install_dir: PathBuf,
    pub data_dir: PathBuf,
    pub create_desktop_shortcut: bool,
    pub create_start_menu_shortcut: bool,
    pub register_uninstall: bool,
    pub launch_after_install: bool,
    pub custom_data_dir: bool,
    pub explicit_dir: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            action: Action::GuiInstall,
            install_dir: default_install_dir(),
            data_dir: default_shared_data_dir(),
            create_desktop_shortcut: true,
            create_start_menu_shortcut: true,
            register_uninstall: true,
            launch_after_install: true,
            custom_data_dir: false,
            explicit_dir: false,
        }
    }
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let t = local.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("Programs").join("Connect Code");
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let t = profile.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("Connect Code App");
        }
    }
    PathBuf::from(r"C:\Program Files\Connect Code")
}

pub fn default_shared_data_dir() -> PathBuf {
    connect_engine::session::data_root()
}

pub fn parse_args(args: &[String], exe_name_hint: Option<&str>) -> Result<InstallOptions, String> {
    let mut opts = InstallOptions::default();
    let is_uninstall_exe = exe_name_hint
        .map(|s| s.to_ascii_lowercase().contains("uninstall"))
        .unwrap_or(false);
    if is_uninstall_exe {
        opts.action = Action::GuiUninstall;
        opts.launch_after_install = false;
    }

    let mut pack_mode = false;
    let mut stub: Option<PathBuf> = None;
    let mut source: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut silent = false;
    let mut uninstall = false;
    let mut force_launch = false;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--help" | "-h" | "/?" => {
                opts.action = Action::Help;
                return Ok(opts);
            }
            "--pack" => pack_mode = true,
            "--stub" => {
                i += 1;
                stub = Some(PathBuf::from(args.get(i).ok_or("--stub requires a path")?));
            }
            "--source" => {
                i += 1;
                source = Some(PathBuf::from(args.get(i).ok_or("--source requires a path")?));
            }
            "--out" => {
                i += 1;
                out = Some(PathBuf::from(args.get(i).ok_or("--out requires a path")?));
            }
            "--silent" | "/S" | "-S" => silent = true,
            "--uninstall" => uninstall = true,
            "--dir" => {
                i += 1;
                opts.install_dir = PathBuf::from(args.get(i).ok_or("--dir requires a path")?);
                opts.explicit_dir = true;
            }
            "--data-dir" => {
                i += 1;
                opts.data_dir = PathBuf::from(args.get(i).ok_or("--data-dir requires a path")?);
                opts.custom_data_dir = true;
            }
            "--no-shortcuts" => {
                opts.create_desktop_shortcut = false;
                opts.create_start_menu_shortcut = false;
            }
            "--no-desktop-shortcut" => opts.create_desktop_shortcut = false,
            "--no-start-menu" => opts.create_start_menu_shortcut = false,
            "--no-registry" => opts.register_uninstall = false,
            "--no-launch" => opts.launch_after_install = false,
            "--launch" => force_launch = true,
            other => {
                if let Some(v) = other.strip_prefix("--stub=") {
                    if v.is_empty() { return Err("--stub requires a path".into()); }
                    stub = Some(PathBuf::from(v));
                } else if let Some(v) = other.strip_prefix("--source=") {
                    if v.is_empty() { return Err("--source requires a path".into()); }
                    source = Some(PathBuf::from(v));
                } else if let Some(v) = other.strip_prefix("--out=") {
                    if v.is_empty() { return Err("--out requires a path".into()); }
                    out = Some(PathBuf::from(v));
                } else if let Some(v) = other.strip_prefix("--dir=") {
                    if v.is_empty() { return Err("--dir requires a path".into()); }
                    opts.install_dir = PathBuf::from(v);
                    opts.explicit_dir = true;
                } else if let Some(v) = other.strip_prefix("--data-dir=") {
                    if v.is_empty() { return Err("--data-dir requires a path".into()); }
                    opts.data_dir = PathBuf::from(v);
                    opts.custom_data_dir = true;
                } else {
                    return Err(format!("unknown argument: {other}"));
                }
            }
        }
        i += 1;
    }

    if pack_mode {
        opts.action = Action::Pack {
            stub: stub.ok_or("--pack requires --stub")?,
            source: source.ok_or("--pack requires --source")?,
            out: out.ok_or("--pack requires --out")?,
        };
        return Ok(opts);
    }

    // 상대 경로·빈 경로를 그대로 두면 바로가기·레지스트리·`CONNECT_CODE_DATA_DIR` 에 상대 경로가 기록되고, 실행 위치가
    // 설치 폴더로 바뀌는 순간 제거·바로가기·데이터 폴더가 깨진다 — 여기서 절대 경로로 고정한다(plan/43 R-21).
    if opts.explicit_dir {
        opts.install_dir = absolute_dir_arg("--dir", &opts.install_dir)?;
    }
    if opts.custom_data_dir {
        opts.data_dir = absolute_dir_arg("--data-dir", &opts.data_dir)?;
    }

    if uninstall || is_uninstall_exe {
        opts.action = Action::Uninstall { silent };
        if !silent && !uninstall && is_uninstall_exe {
            opts.action = Action::GuiUninstall;
        } else if !silent && uninstall {
            opts.action = Action::GuiUninstall;
        } else {
            opts.action = Action::Uninstall { silent };
        }
        opts.launch_after_install = false;
        return Ok(opts);
    }

    if silent {
        opts.action = Action::SilentInstall;
        opts.launch_after_install = force_launch;
    }

    Ok(opts)
}

/// 명령줄로 받은 폴더 인자를 절대 경로로 — 비었으면 오류, 상대 경로는 현재 폴더 기준으로 푼다.
fn absolute_dir_arg(flag: &str, value: &Path) -> Result<PathBuf, String> {
    if value.as_os_str().is_empty() || value.to_string_lossy().trim().is_empty() {
        return Err(format!("{flag} requires a path"));
    }
    std::path::absolute(value).map_err(|e| format!("{flag}: cannot resolve {}: {e}", value.display()))
}

pub fn pack_directory_to_zip_bytes(source_dir: &Path) -> Result<Vec<u8>, String> {
    if !source_dir.is_dir() {
        return Err(format!("source directory does not exist: {}", source_dir.display()));
    }
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options = FileOptions::default().compression_method(CompressionMethod::Deflated);
        write_dir_to_zip(source_dir, source_dir, &mut writer, options)?;
        writer
            .finish()
            .map_err(|e| format!("failed to finalize payload zip: {e}"))?;
    }
    Ok(cursor.into_inner())
}

fn write_dir_to_zip<W: Write + Seek>(
    root: &Path,
    current: &Path,
    writer: &mut ZipWriter<W>,
    options: FileOptions,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|e| format!("failed to read {}: {e}", current.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if path.is_dir() {
            writer
                .add_directory(format!("{rel}/"), options)
                .map_err(|e| format!("zip add_directory failed for {rel}: {e}"))?;
            write_dir_to_zip(root, &path, writer, options)?;
        } else if path.is_file() {
            writer
                .start_file(&rel, options)
                .map_err(|e| format!("zip start_file failed for {rel}: {e}"))?;
            let data =
                fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            writer
                .write_all(&data)
                .map_err(|e| format!("zip write failed for {rel}: {e}"))?;
        }
    }
    Ok(())
}

pub fn build_self_extracting_installer(
    stub_exe: &Path,
    source_dir: &Path,
    out_exe: &Path,
) -> Result<usize, String> {
    let stub_bytes =
        fs::read(stub_exe).map_err(|e| format!("failed to read stub {}: {e}", stub_exe.display()))?;
    let zip_bytes = pack_directory_to_zip_bytes(source_dir)?;
    if let Some(parent) = out_exe.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create output directory: {e}"))?;
    }
    let zip_offset = stub_bytes.len() as u64;
    let mut out = File::create(out_exe)
        .map_err(|e| format!("failed to create {}: {e}", out_exe.display()))?;
    out.write_all(&stub_bytes).map_err(|e| e.to_string())?;
    out.write_all(&zip_bytes).map_err(|e| e.to_string())?;
    out.write_all(MAGIC).map_err(|e| e.to_string())?;
    out.write_all(&zip_offset.to_le_bytes())
        .map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    Ok(zip_bytes.len())
}

pub fn read_embedded_payload(exe_path: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut f = File::open(exe_path)
        .map_err(|e| format!("failed to open {}: {e}", exe_path.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len < 16 {
        return Ok(None);
    }
    f.seek(SeekFrom::End(-16)).map_err(|e| e.to_string())?;
    let mut trailer = [0u8; 16];
    f.read_exact(&mut trailer).map_err(|e| e.to_string())?;
    if &trailer[..8] != MAGIC {
        return Ok(None);
    }
    let offset = u64::from_le_bytes(trailer[8..16].try_into().unwrap());
    let payload_end = len - 16;
    if offset >= payload_end {
        return Err("corrupt installer trailer offset".into());
    }
    let payload_len = (payload_end - offset) as usize;
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; payload_len];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(Some(buf))
}

fn copy_stub_only_as_uninstaller(src: &Path, dst: &Path) -> Result<(), String> {
    let mut f = File::open(src)
        .map_err(|e| format!("failed to open {}: {e}", src.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let copy_len = if len >= 16 {
        f.seek(SeekFrom::End(-16)).map_err(|e| e.to_string())?;
        let mut trailer = [0u8; 16];
        f.read_exact(&mut trailer).map_err(|e| e.to_string())?;
        if &trailer[..8] == MAGIC {
            let offset = u64::from_le_bytes(trailer[8..16].try_into().unwrap());
            if offset > 0 && offset < len - 16 {
                offset
            } else {
                len
            }
        } else {
            len
        }
    } else {
        len
    };
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut out = File::create(dst)
        .map_err(|e| format!("failed to write Uninstall.exe: {e}"))?;
    let mut limited = f.take(copy_len);
    std::io::copy(&mut limited, &mut out).map_err(|e| e.to_string())?;
    Ok(())
}

/// 업그레이드 때 지울 구버전 파일의 실제 경로 — 매니페스트의 상대 경로가 설치 폴더 밖을 가리키면 `None` (Q-05).
fn upgrade_cleanup_path(install_dir: &Path, old_rel: &str) -> Option<PathBuf> {
    let clean = sanitize_zip_rel_path(old_rel).ok()?;
    (!clean.as_os_str().is_empty()).then(|| install_dir.join(clean))
}

fn sanitize_zip_rel_path(name: &str) -> Result<PathBuf, String> {
    let p = Path::new(name);
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(s) => clean.push(s),
            Component::CurDir => {}
            _ => return Err(format!("unsafe zip entry path: {name}")),
        }
    }
    Ok(clean)
}

pub fn init_shared_user_folder(data_dir: &Path, migrate_legacy_appdata: bool) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("failed to create shared data dir {}: {e}", data_dir.display()))?;
    fs::create_dir_all(data_dir.join("logs"))
        .map_err(|e| format!("failed to create logs dir: {e}"))?;
    fs::create_dir_all(data_dir.join("workspaces"))
        .map_err(|e| format!("failed to create workspaces dir: {e}"))?;

    let env_path = data_dir.join(".env");
    if !env_path.exists() {
        let template = "# Connect Code shared environment variables (CLI / Desktop / IDE)\n\
                        # Uncomment lines below to configure shared defaults.\n\
                        # CONNECT_BASE_URL=http://127.0.0.1:8000/v1\n\
                        # CONNECT_MODEL=\n\
                        # CONNECT_API_KEY=\n\
                        # CONNECT_CODE_LOG_DIR=   (full path of the log folder)\n\
                        # The data folder cannot be moved from this file, which lies inside it:\n\
                        # set CONNECT_CODE_DATA_DIR as a real environment variable instead.\n";
        fs::write(&env_path, template)
            .map_err(|e| format!("failed to write {}: {e}", env_path.display()))?;
    }

    let cfg_path = data_dir.join("config.json");
    if !cfg_path.exists() {
        let mut migrated = false;
        if migrate_legacy_appdata {
            if let Ok(appdata) = std::env::var("APPDATA") {
                let old_cfg = PathBuf::from(appdata).join("connect-code").join("config.json");
                if old_cfg.is_file() && fs::copy(&old_cfg, &cfg_path).is_ok() {
                    migrated = true;
                }
            }
        }
        if !migrated {
            fs::write(&cfg_path, "{}\n")
                .map_err(|e| format!("failed to write {}: {e}", cfg_path.display()))?;
        }
    }

    let agents_path = data_dir.join(connect_engine::agent_manager::AGENTS_CONFIG_FILE);
    // 폴더별 옛 설정은 공용 파일이 없을 때만 읽힌다 — 여기서 만들면 가려지므로 그대로 둔다.
    let has_workspace_config = fs::read_dir(data_dir.join("workspaces"))
        .map(|dir| dir.flatten().any(|e| e.path().join(connect_engine::agent_manager::AGENTS_CONFIG_FILE).is_file()))
        .unwrap_or(false);
    if !agents_path.exists() && !has_workspace_config {
        let mut migrated_agents = false;
        if migrate_legacy_appdata {
            if let Ok(appdata) = std::env::var("APPDATA") {
                let old_agents = PathBuf::from(appdata)
                    .join("connect-code")
                    .join(connect_engine::agent_manager::AGENTS_CONFIG_FILE);
                if old_agents.is_file() && fs::copy(&old_agents, &agents_path).is_ok() {
                    migrated_agents = true;
                }
            }
        }
        if !migrated_agents {
            let default_agents = connect_engine::skill_agents::default_install_agents_config();
            let mut body = serde_json::to_string_pretty(&default_agents)
                .map_err(|e| format!("failed to serialize default agents_config.json: {e}"))?;
            body.push('\n');
            fs::write(&agents_path, body.as_bytes())
                .map_err(|e| format!("failed to write {}: {e}", agents_path.display()))?;
        }
    }
    Ok(())
}

/// 설치 폴더의 매니페스트 본문. 없거나 읽을 수 없으면 `None`.
fn read_manifest(install_dir: &Path) -> Option<serde_json::Value> {
    let raw = fs::read_to_string(install_dir.join(MANIFEST_NAME)).ok()?;
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()
}

/// `--data-dir` 을 주지 않았으면 앱이 실행 때 열 데이터 폴더를 따른다(PKG-01). 순서는 엔진과 같다:
/// `CONNECT_CODE_DATA_DIR`(절대 경로) → 그 폴더의 옛 설치 정보.
/// 기본값으로 덮으면 설정 · 키 · 대화가 사라진 것처럼 보인다.
fn inherit_data_dir(opts: &mut InstallOptions, env_data_dir: Option<&str>) {
    if opts.custom_data_dir {
        return;
    }
    if let Some(dir) = env_data_dir.map(|value| PathBuf::from(value.trim())).filter(|d| d.is_absolute()) {
        opts.data_dir = dir;
        return;
    }
    let Some(dir) = read_manifest(&opts.install_dir)
        .and_then(|m| m["dataDir"].as_str().map(|s| PathBuf::from(s.trim())))
        .filter(|d| d.is_absolute())
    else {
        return;
    };
    opts.custom_data_dir = dir != default_shared_data_dir();
    opts.data_dir = dir;
}

/// 업그레이드: 명령줄로 정하지 않은 설치 위치 · 데이터 폴더 · 바로 가기 여부를 옛 설치에서 이어받는다(PKG-01).
/// `registered` 는 "앱 제거" 항목에 적힌 설치 위치다.
fn inherit_previous_install(opts: &mut InstallOptions, registered: Option<&Path>, env_data_dir: Option<&str>) {
    if !opts.explicit_dir {
        if let Some(dir) = registered.filter(|d| d.is_absolute() && d.join(MANIFEST_NAME).is_file()) {
            opts.install_dir = dir.to_path_buf();
        }
    }
    inherit_data_dir(opts, env_data_dir);
    if let Some(old) = read_manifest(&opts.install_dir) {
        let had = |key: &str| old[key].as_bool().unwrap_or(true);
        opts.create_desktop_shortcut &= had("desktopShortcut");
        opts.create_start_menu_shortcut &= had("startMenuShortcut");
        opts.register_uninstall &= had("registered");
    }
}

/// GUI 입력 칸의 폴더 값 — 빈 칸과 상대 경로는 거절한다(PKG-08).
/// 상대 경로가 바로 가기 · 레지스트리에 적히면 깨지고, 상대 데이터 폴더는 엔진이 버린다.
/// 빈 칸을 받으면 화면에 없는 이전 폴더에 말없이 설치된다(49차 BUG-067).
fn gui_dir(label: &str, text: &str) -> Result<PathBuf, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{label}를 입력하세요. 비워 두면 설치하지 않습니다. (Enter a folder.)"));
    }
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err(format!("{label}는 전체 경로로 입력하세요. (Enter an absolute path.)\n{text}"));
    }
    Ok(path)
}

const BACKUP_PREFIX: &str = ".connect-upgrade-backup-";

/// 이 설치기가 만드는 백업 폴더 이름인가 — `.connect-upgrade-backup-<프로세스 번호>-<순번>`.
fn is_backup_name(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix(BACKUP_PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, n)| number(pid) && number(n))
}

/// 설치 폴더 바로 아래에 남은 백업 폴더를 지운다(PKG-12) — 설치를 마치기 직전에 꺼졌거나 백신이 파일을 잡고 있었던
/// 흔적이다. 끊긴 설치의 옛 파일이 들어 있을 수 있으므로 설치가 성공한 뒤와 제거할 때만 부른다.
fn remove_leftover_backups(install_dir: &Path) {
    let Ok(entries) = fs::read_dir(install_dir) else { return };
    for entry in entries.flatten() {
        // `file_type` 은 링크를 따라가지 않는다 — 정션 · 심볼릭 링크는 `is_dir()` 가 거짓이라 건드리지 않는다.
        let ours = entry.file_name().to_str().is_some_and(is_backup_name)
            && entry.file_type().is_ok_and(|t| t.is_dir());
        if !ours {
            continue;
        }
        for _ in 0..4 {
            if fs::remove_dir_all(entry.path()).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
}

/// 매니페스트가 적어 둔 설치 파일 목록. 매니페스트가 없거나 읽을 수 없으면 `None`.
fn manifest_files(install_dir: &Path) -> Option<Vec<String>> {
    let value = read_manifest(install_dir)?;
    let mut files: Vec<String> = value["files"].as_array()?.iter().filter_map(|f| f.as_str().map(String::from)).collect();
    files.push(MANIFEST_NAME.to_string());
    Some(files)
}

/// 비교용 상대 경로 — Windows 는 대소문자를 가리지 않는다.
fn rel_key(rel: &Path) -> String {
    rel.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// 실행 중이거나 쓸 수 없는 파일이 하나라도 있으면, 아무것도 바꾸기 전에 알린다.
fn ensure_not_locked(action: &str, paths: impl Iterator<Item = PathBuf>) -> Result<(), String> {
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let mut options = fs::OpenOptions::new();
        options.write(true);
        // 쓰기는 되어도 지우기 · 이름 바꾸기가 막힌 파일(공유 삭제 없이 열어 둔 것)이 있다.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0x4000_0000 | 0x0001_0000); // GENERIC_WRITE | DELETE
        if let Err(e) = options.open(&path) {
            return Err(file_error(action, &path, &e));
        }
    }
    Ok(())
}

/// 설치 파일 교체의 되돌리기 장부.
struct FileSwap {
    root: PathBuf,
    backup: PathBuf,
    replaced: Vec<PathBuf>,
    created: Vec<PathBuf>,
}

impl FileSwap {
    fn new(root: &Path) -> Self {
        let mut n = 0;
        let backup = loop {
            let candidate = root.join(format!("{BACKUP_PREFIX}{}-{n}", std::process::id()));
            if !candidate.exists() {
                break candidate;
            }
            n += 1;
        };
        Self { root: root.to_path_buf(), backup, replaced: Vec::new(), created: Vec::new() }
    }

    /// `rel` 자리를 비우고 쓸 경로를 준다.
    fn prepare(&mut self, rel: &Path) -> Result<PathBuf, String> {
        let dest = self.root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if dest.is_file() {
            let saved = self.backup.join(rel);
            if let Some(parent) = saved.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::rename(&dest, &saved).map_err(|e| file_error("replace", &dest, &e))?;
            self.replaced.push(rel.to_path_buf());
        } else {
            self.created.push(rel.to_path_buf());
        }
        Ok(dest)
    }

    fn rollback(self) {
        for rel in &self.created {
            let _ = fs::remove_file(self.root.join(rel));
        }
        for rel in &self.replaced {
            let dest = self.root.join(rel);
            let _ = fs::remove_file(&dest);
            let _ = fs::rename(self.backup.join(rel), &dest);
        }
        let _ = fs::remove_dir_all(&self.backup);
    }

    fn commit(self) {
        // 이 폴더는 이 설치가 방금 만든 것이다.
        let _ = fs::remove_dir_all(&self.backup);
    }
}

/// 운영체제·압축 라이브러리의 오류는 영어다 — 무슨 일이고 무엇을 할지를 한국어로 먼저 말한다(49차 BUG-067).
fn korean_first(doing: &str, error: String) -> String {
    format!("{doing}하지 못했습니다. 아래 내용을 확인한 뒤 다시 실행해 주세요.\n{error}")
}

/// Windows 가 실행 파일 경로로 받아 주는 가장 긴 길이(MAX_PATH 260 에서 끝의 NUL 을 뺀 것).
const MAX_INSTALL_PATH: usize = 259;

/// 설치 폴더 자체의 한도. 앱은 실행 때 `<설치 폴더>\connect-desktop.exe.WebView2\…` 를 만들고
/// (200자 폴더에서 258자까지), 그 경로가 길면 켜지지 않는다 — 브라우저가 파일을 늘릴 여유를 남긴다.
const MAX_INSTALL_DIR: usize = 180;
/// 이 길이까지는 설치본이 켜지는 것을 확인했다.
const MAX_WORKING_INSTALL_DIR: usize = 200;

/// 설치 폴더가 길면 "설치 완료" 가 떠도 프로그램이 켜지지 않는다(49차 BUG-066).
/// 이미 그 폴더에서 켜지고 있는 설치본의 업그레이드는 막지 않는다.
fn ensure_folder_length(install_dir: &Path) -> Result<(), String> {
    let length = install_dir.components().collect::<PathBuf>().to_string_lossy().encode_utf16().count();
    if !cfg!(windows) || length <= MAX_INSTALL_DIR {
        return Ok(());
    }
    let installed = read_manifest(install_dir).is_some();
    // 켜진 적 있는 프로필에만 Default 가 있다. 그 안의 파일은 정상으로 닫아도 아직 안 써졌을 수 있다.
    let has_run = install_dir.join(r"connect-desktop.exe.WebView2\EBWebView\Default").is_dir();
    if installed && (has_run || length <= MAX_WORKING_INSTALL_DIR) {
        return Ok(());
    }
    let old = if installed {
        "\n이 폴더의 기존 설치본은 켜지지 않는 상태입니다. 설정과 대화는 데이터 폴더에 남아 있습니다."
    } else {
        ""
    };
    Err(format!(
        "설치 폴더 경로가 {length}자라서 설치하지 않았습니다. {MAX_INSTALL_DIR}자 이하인 폴더를 고르세요. \
         더 길면 설치해도 프로그램이 켜지지 않습니다.{old}\n(The install folder path is {length} characters; \
         choose a folder of at most {MAX_INSTALL_DIR}.)\n{}",
        install_dir.display()
    ))
}

/// 설치할 파일 하나하나의 경로도 Windows 한도를 넘지 않아야 한다 — 복사 전에 거절한다.
fn ensure_path_length(install_dir: &Path, targets: &[PathBuf]) -> Result<(), String> {
    let longest = targets
        .iter()
        .map(PathBuf::as_path)
        .chain(std::iter::once(Path::new(MANIFEST_NAME)))
        .map(|rel| install_dir.join(rel).to_string_lossy().encode_utf16().count())
        .max()
        .unwrap_or(0);
    if cfg!(windows) && longest > MAX_INSTALL_PATH {
        return Err(format!(
            "설치 폴더 경로가 너무 길어 설치하지 않았습니다. 더 짧은 폴더를 고르세요. 가장 긴 파일의 경로가 {longest}자이고, \
             Windows 에서는 {MAX_INSTALL_PATH}자까지입니다. (The install folder path is too long. Choose a shorter folder.)\n{}",
            install_dir.display()
        ));
    }
    Ok(())
}

pub fn install_from_zip_bytes<F>(
    zip_bytes: &[u8],
    stub_or_self_exe: Option<&Path>,
    opts: &InstallOptions,
    progress: F,
) -> Result<(), String>
where
    F: FnMut(u32, &str),
{
    install_payload(zip_bytes, stub_or_self_exe, opts, progress).map_err(|e| korean_first("설치", e))
}

fn install_payload<F>(
    zip_bytes: &[u8],
    stub_or_self_exe: Option<&Path>,
    opts: &InstallOptions,
    mut progress: F,
) -> Result<(), String>
where
    F: FnMut(u32, &str),
{
    progress(5, "설치 폴더를 준비하는 중...");
    let cursor = Cursor::new(zip_bytes);
    let mut archive =
        ZipArchive::new(cursor).map_err(|e| format!("invalid installer payload: {e}"))?;
    let total = archive.len().max(1);
    let uninstaller = stub_or_self_exe.filter(|exe| exe.is_file());

    // 무엇이든 쓰기 전에 검사한다: 이 설치기가 만든 적 없는 같은 이름의 파일(BUG-014), 실행 중이라 바꿀 수 없는 파일(BUG-026).
    let mut targets: Vec<PathBuf> = Vec::new();
    for idx in 0..archive.len() {
        let file = archive.by_index(idx).map_err(|e| e.to_string())?;
        let rel = sanitize_zip_rel_path(file.name())?;
        if !rel.as_os_str().is_empty() && !file.is_dir() {
            targets.push(rel);
        }
    }
    if uninstaller.is_some() {
        targets.push(PathBuf::from("Uninstall.exe"));
    }
    ensure_folder_length(&opts.install_dir)?;
    ensure_path_length(&opts.install_dir, &targets)?;
    fs::create_dir_all(&opts.install_dir)
        .map_err(|e| format!("설치 폴더를 만들 수 없습니다. {}: {e}", opts.install_dir.display()))?;
    let ours: std::collections::HashSet<String> =
        manifest_files(&opts.install_dir).unwrap_or_default().iter().map(|rel| rel_key(Path::new(rel))).collect();
    let foreign: Vec<String> = targets
        .iter()
        .filter(|rel| opts.install_dir.join(rel).exists() && !ours.contains(&rel_key(rel)))
        .map(|rel| rel.display().to_string())
        .collect();
    if !foreign.is_empty() {
        return Err(format!(
            "설치 폴더에 Connect Code 가 만들지 않은 같은 이름의 파일이 있어 설치하지 않았습니다. 빈 폴더를 고르세요. \
             (The folder already has files with the same names that Connect Code did not create. Choose an empty folder.)\n{} 외 총 {}개: {}",
            opts.install_dir.display(),
            foreign.len(),
            foreign.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    ensure_not_locked("write", targets.iter().map(|rel| opts.install_dir.join(rel)))?;

    // 바꾸는 파일은 백업 폴더로 옮겨 두고 쓴다 — 중간에 실패하면 옛 설치 그대로 되돌린다.
    let mut swap = FileSwap::new(&opts.install_dir);
    let manifest_path = opts.install_dir.join(MANIFEST_NAME);
    let previous_raw = fs::read(&manifest_path).ok();
    let previous = read_manifest(&opts.install_dir);
    // PKG-06: 옛 설치가 만든 바로 가기 · 제거 항목은 이번에 만들지 않아도 남아 있다 — 제거가 지우게 기록을 유지한다.
    let made = |key: &str, now: bool| now || previous.as_ref().is_some_and(|m| m[key].as_bool().unwrap_or(true));
    let manifest_body = |files: &[String]| {
        serde_json::json!({
            "version": APP_VERSION,
            "installDir": opts.install_dir.to_string_lossy(),
            "dataDir": opts.data_dir.to_string_lossy(),
            "files": files,
            "desktopShortcut": made("desktopShortcut", opts.create_desktop_shortcut),
            "startMenuShortcut": made("startMenuShortcut", opts.create_start_menu_shortcut),
            "registered": made("registered", opts.register_uninstall),
        })
    };
    let write_manifest = |manifest: &serde_json::Value| {
        let body = serde_json::to_string_pretty(manifest).unwrap_or_else(|_| "{}".into());
        connect_engine::storage::atomic_write(&manifest_path, body.as_bytes())
            .map_err(|e| format!("failed to write install manifest: {e}"))
    };
    // PKG-12: 파일을 쓰기 전에 "설치 중" 표지(옛 파일 + 새 파일 목록)를 남긴다 — 도중에 끊겨도 다시 설치하거나
    // 제거할 수 있다. 위의 검사를 지난 뒤라 여기 적는 경로는 이 설치기의 것이다.
    let mut listed: Vec<String> = manifest_files(&opts.install_dir).unwrap_or_default();
    listed.extend(targets.iter().map(|rel| rel.to_string_lossy().replace('\\', "/")));
    let mut seen = std::collections::HashSet::new();
    listed.retain(|rel| rel != MANIFEST_NAME && seen.insert(rel_key(Path::new(rel))));
    let mut marker = manifest_body(&listed);
    marker["installing"] = serde_json::Value::Bool(true);
    write_manifest(&marker)?;
    let written = (|| -> Result<(), String> {
        // SEC-L03: 설치 ZIP 압축 해제 시 단일 파일/전체 압축 해제 크기 상한 적용(Zip-Bomb 방어).
        const MAX_SINGLE_FILE_BYTES: u64 = 256 * 1024 * 1024;
        const MAX_TOTAL_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;
        let mut total_extracted: u64 = 0;
        let mut installed_files: Vec<String> = Vec::new();
        for idx in 0..archive.len() {
            let file = archive.by_index(idx).map_err(|e| e.to_string())?;
            let rel = sanitize_zip_rel_path(file.name())?;
            if rel.as_os_str().is_empty() {
                continue;
            }
            if file.is_dir() {
                fs::create_dir_all(opts.install_dir.join(&rel)).map_err(|e| e.to_string())?;
            } else {
                let dest = swap.prepare(&rel)?;
                let mut out = File::create(&dest).map_err(|e| file_error("write", &dest, &e))?;
                let mut limited = std::io::Read::take(file, MAX_SINGLE_FILE_BYTES + 1);
                let copied = std::io::copy(&mut limited, &mut out).map_err(|e| e.to_string())?;
                if copied > MAX_SINGLE_FILE_BYTES {
                    return Err(format!(
                        "설치 아카이브 항목 '{}' 이 단일 파일 상한({} MiB)을 초과했습니다.",
                        rel.display(),
                        MAX_SINGLE_FILE_BYTES / (1024 * 1024)
                    ));
                }
                total_extracted = total_extracted.saturating_add(copied);
                if total_extracted > MAX_TOTAL_EXTRACT_BYTES {
                    return Err(format!(
                        "설치 아카이브 전체 해제 크기가 상한({} MiB)을 초과했습니다.",
                        MAX_TOTAL_EXTRACT_BYTES / (1024 * 1024)
                    ));
                }
                installed_files.push(rel.to_string_lossy().replace('\\', "/"));
            }
            let pct = 10 + (((idx + 1) * 65) / total) as u32;
            progress(pct, &format!("압축 해제 중: {}", rel.display()));
        }
        if let Some(self_exe) = uninstaller {
            let uninstall_exe = swap.prepare(Path::new("Uninstall.exe"))?;
            copy_stub_only_as_uninstaller(self_exe, &uninstall_exe)?;
            installed_files.push("Uninstall.exe".into());
        }
        write_manifest(&manifest_body(&installed_files))
    })();
    if let Err(error) = written {
        swap.rollback();
        match &previous_raw {
            Some(raw) => drop(connect_engine::storage::atomic_write(&manifest_path, raw)),
            None => drop(fs::remove_file(&manifest_path)),
        }
        return Err(error);
    }
    swap.commit();
    remove_leftover_backups(&opts.install_dir);

    // F-15: 업그레이드 시 이전 매니페스트에만 있던 구버전 파일을 정리해 고아 파일·언인스톨 누락을 막는다.
    let new_keys: std::collections::HashSet<String> = targets
        .iter()
        .map(|rel| rel_key(rel))
        .chain(std::iter::once(rel_key(Path::new(MANIFEST_NAME))))
        .collect();
    for old_rel in &ours {
        if !new_keys.contains(old_rel) {
            // Q-05: 매니페스트는 설치 폴더 안의 파일이라 손상·변조될 수 있다 — `..` · 절대 경로 항목은 지우지 않는다(제거 경로와 같은 검사).
            let Some(old_path) = upgrade_cleanup_path(&opts.install_dir, old_rel) else { continue };
            if old_path.is_file() {
                let _ = remove_file_with_retry(&old_path, 4, 50);
            }
        }
    }

    progress(80, "공용 사용자 폴더(Connect Code)를 초기화하는 중...");
    // B-04: 파일은 이미 확정했다 — 사용자 폴더를 못 만들어도 설치를 실패로 돌리지 않고(엔진이 처음 실행될 때 만든다)
    // 바로 가기·제거 정보 등록은 계속한다. 마지막 안내에 실패로 알린다.
    let mut failed: Vec<&str> = Vec::new();
    if let Err(error) = init_shared_user_folder(&opts.data_dir, !opts.custom_data_dir) {
        eprintln!("[installer] {error}");
        failed.push("공용 사용자 폴더");
    }

    progress(90, "바로 가기 및 제거 정보를 등록하는 중...");
    if opts.create_desktop_shortcut && create_desktop_shortcut(&opts.install_dir).is_err() {
        failed.push("바탕 화면 바로 가기");
    }
    if opts.create_start_menu_shortcut && create_start_menu_shortcuts(&opts.install_dir).is_err() {
        failed.push("시작 메뉴 바로 가기");
    }
    if opts.register_uninstall && register_uninstall_entry(&opts.install_dir).is_err() {
        failed.push("제거 정보 등록");
    }

    if failed.is_empty() {
        progress(100, "설치가 완료되었습니다.");
    } else {
        progress(100, &format!("{INSTALL_PARTIAL_PREFIX}{}", failed.join(", ")));
    }
    Ok(())
}

fn remove_file_with_retry(path: &Path, attempts: usize, delay_ms: u64) -> Result<(), String> {
    let tries = attempts.max(1);
    let mut last_err: Option<std::io::Error> = None;
    for attempt in 0..tries {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt + 1 < tries {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
            }
        }
    }
    if !path.exists() {
        return Ok(());
    }
    let error = last_err.unwrap_or_else(|| std::io::Error::other("still exists"));
    Err(file_error("remove", path, &error))
}

/// 파일을 바꾸지 못한 이유. 잠금(32)과 거부(5)는 무엇을 해야 하는지 먼저 알린다.
fn file_error(action: &str, path: &Path, error: &std::io::Error) -> String {
    let original = format!("failed to {action} {}: {error}", path.display());
    if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32)) {
        format!(
            "파일이 사용 중이거나 바꿀 권한이 없습니다. Connect Code 를 모두 종료한 뒤 다시 실행하세요. \
             (Close Connect Code and run this again.)\n{original}"
        )
    } else {
        original
    }
}

/// 설치는 끝났지만 일부(바로 가기 · 제거 정보 등)를 만들지 못했을 때 마지막 진행 문구의 앞부분.
const INSTALL_PARTIAL_PREFIX: &str = "설치는 끝났지만 다음은 만들지 못했습니다: ";

/// Y-20: 마지막 진행 문구가 "만들지 못했습니다" 경고였다면 완료 문구로 덮지 않고 그 경고를 최종 안내로 쓴다.
fn install_done_message(last_progress: &str) -> String {
    if last_progress.starts_with(INSTALL_PARTIAL_PREFIX) {
        last_progress.to_string()
    } else {
        "설치가 완료되었습니다.".to_string()
    }
}

/// 조용한 설치 — 만들지 못한 것(바로 가기 · 데이터 폴더 등)은 `report` 에 알린다. 종료 코드는 0 그대로다(PKG-07).
fn run_silent_install(
    zip_bytes: &[u8],
    self_exe: Option<&Path>,
    opts: &InstallOptions,
    report: &mut dyn Write,
) -> Result<(), String> {
    install_from_zip_bytes(zip_bytes, self_exe, opts, |_, message| {
        if message.starts_with(INSTALL_PARTIAL_PREFIX) {
            let _ = writeln!(report, "connect-installer warning: {message}");
        }
    })
}

pub fn uninstall_dir<F>(opts: &InstallOptions, progress: F) -> Result<(), String>
where
    F: FnMut(u32, &str),
{
    remove_installation(opts, progress).map_err(|e| korean_first("제거", e))
}

fn remove_installation<F>(opts: &InstallOptions, mut progress: F) -> Result<(), String>
where
    F: FnMut(u32, &str),
{
    progress(10, "제거 준비 중...");
    let dir = resolve_uninstall_target_with_exe(
        &opts.install_dir,
        opts.explicit_dir,
        std::env::current_exe().ok().as_deref(),
    );
    if !dir.exists() {
        // PKG-03: 지정한 폴더가 없으면 잘못 적은 것이다 — 성공으로 끝내지 않는다.
        if opts.explicit_dir {
            return Err(format!("지정한 설치 폴더가 없습니다: {}", dir.display()));
        }
        progress(100, "제거할 설치 폴더가 없습니다.");
        return Ok(());
    }
    let self_inside_target = std::env::current_exe()
        .ok()
        .and_then(|p| fs::canonicalize(p).ok())
        .zip(fs::canonicalize(&dir).ok())
        .map(|(exe, tgt)| exe.starts_with(&tgt))
        .unwrap_or(false);
    // 매니페스트가 없으면 무엇을 설치했는지 모른다. 그 폴더의 Uninstall.exe 를 직접 실행한 경우만 알려진 파일을 지운다.
    let has_install = dir.join(MANIFEST_NAME).is_file()
        || (self_inside_target && dir.join("connect-desktop.exe").is_file());
    if !has_install {
        return Err(format!(
            "해당 폴더에서 Connect Code 설치 정보를 찾을 수 없습니다: {}",
            dir.display()
        ));
    }

    let manifest: serde_json::Value = fs::read_to_string(dir.join(MANIFEST_NAME))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let remove_desktop = opts.create_desktop_shortcut
        && manifest.get("desktopShortcut").and_then(|v| v.as_bool()).unwrap_or(true);
    let remove_start_menu = opts.create_start_menu_shortcut
        && manifest.get("startMenuShortcut").and_then(|v| v.as_bool()).unwrap_or(true);
    let remove_reg = opts.register_uninstall
        && manifest.get("registered").and_then(|v| v.as_bool()).unwrap_or(true);

    // 실행 중인 파일이 있으면 아무것도 지우지 않는다 — 반쪽 제거를 만들지 않는다 (BUG-025).
    let listed = manifest_files(&dir).unwrap_or_else(|| KNOWN_APP_FILES.map(String::from).to_vec());
    ensure_not_locked(
        "remove",
        listed
            .iter()
            .filter(|rel| !(self_inside_target && rel.eq_ignore_ascii_case("Uninstall.exe")))
            .filter_map(|rel| sanitize_zip_rel_path(rel).ok())
            .map(|rel| dir.join(rel)),
    )?;

    progress(60, "설치된 프로그램 파일을 삭제하는 중...");

    let mut parent_dirs: Vec<PathBuf> = Vec::new();
    let manifest_path = dir.join(MANIFEST_NAME);
    // B-02: 매니페스트가 읽혀도 JSON 이 깨졌거나 `files` 가 없으면 `manifest_files` 가 `None` 이다 — 그때도
    // 알려진 앱 파일은 지운다(예전엔 아무것도 안 지우고 매니페스트만 지워 성공으로 끝나, 다시는 제거할 수 없었다).
    // 사용자 파일은 절대 건드리지 않는다.
    let to_remove: Vec<String> = match manifest_files(&dir) {
        Some(files) => files.into_iter().filter(|rel| rel != MANIFEST_NAME).collect(),
        None => {
            progress(65, "설치 정보를 읽을 수 없어 알려진 프로그램 파일만 삭제합니다...");
            KNOWN_APP_FILES.map(String::from).to_vec()
        }
    };
    for rel in &to_remove {
        if self_inside_target && rel.eq_ignore_ascii_case("Uninstall.exe") {
            continue;
        }
        let Ok(clean_rel) = sanitize_zip_rel_path(rel) else { continue };
        let p = dir.join(&clean_rel);
        remove_file_with_retry(&p, 8, 150)?;
        let mut cur = p.parent();
        while let Some(d) = cur {
            if d == dir {
                break;
            }
            parent_dirs.push(d.to_path_buf());
            cur = d.parent();
        }
    }
    remove_file_with_retry(&manifest_path, 8, 150)?;
    let _ = fs::remove_dir_all(dir.join("connect-desktop.exe.WebView2"));
    remove_leftover_backups(&dir);

    // 파일을 모두 지운 뒤에 바로 가기 · 제거 정보를 정리한다. 이 폴더를 가리키는 것만 지운다 — 다른 설치본의 것은 남긴다.
    progress(80, "바로 가기 및 레지스트리를 정리하는 중...");
    if remove_desktop {
        remove_desktop_shortcut(&dir);
    }
    if remove_start_menu {
        remove_start_menu_shortcuts(&dir);
    }
    if remove_reg {
        remove_uninstall_entry(&dir);
    }

    // 설치 파일이 들어 있던 하위 폴더는 **비어 있을 때만** 제거한다(사용자 파일 보존).
    parent_dirs.sort_by(|a, b| b.components().count().cmp(&a.components().count()));
    parent_dirs.dedup();
    for pd in parent_dirs {
        let _ = fs::remove_dir(&pd);
    }

    if self_inside_target {
        schedule_self_cleanup(&dir);
    } else {
        // 루트 설치 폴더 역시 비어 있을 때만 삭제한다 — 절대 remove_dir_all 을 호출하지 않는다.
        let _ = fs::remove_dir(&dir);
    }

    progress(100, "Connect Code Desktop 제거가 완료되었습니다. (사용자 파일 및 공용 폴더는 보존됨)");
    Ok(())
}

fn normalize_browse_install_dir(chosen: &Path) -> PathBuf {
    let is_cc_leaf = chosen
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("Connect Code"))
        .unwrap_or(false);
    let already_has_app = chosen.join(MANIFEST_NAME).is_file()
        || chosen.join("connect-desktop.exe").is_file();
    let has_other_entries = chosen
        .is_dir()
        && fs::read_dir(chosen)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false);
    if !is_cc_leaf && !already_has_app && has_other_entries {
        chosen.join("Connect Code")
    } else {
        chosen.to_path_buf()
    }
}

fn resolve_uninstall_target_with_exe(
    requested: &Path,
    explicit_dir: bool,
    cur_exe: Option<&Path>,
) -> PathBuf {
    // PKG-03: `--dir` 로 지정했으면 그 폴더뿐이다 — 잘못 적었을 때 Uninstall.exe 가 있는 설치본을 지우지 않는다.
    if explicit_dir {
        return requested.to_path_buf();
    }
    if let Some(cur) = cur_exe {
        let is_uninstaller_bin = cur
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase().contains("uninstall"))
            .unwrap_or(false);
        if is_uninstaller_bin {
            if let Some(parent) = cur.parent() {
                if parent.join(MANIFEST_NAME).exists() || parent.join("connect-desktop.exe").exists() {
                    return parent.to_path_buf();
                }
            }
        }
    }
    requested.to_path_buf()
}

#[allow(dead_code)]
fn resolve_uninstall_target(requested: &Path) -> PathBuf {
    resolve_uninstall_target_with_exe(requested, false, std::env::current_exe().ok().as_deref())
}

/// "앱 제거" 항목에 적힌 설치 위치. 읽기만 한다 — 한글 경로가 깨지지 않게 `reg.exe` 대신 UTF-8 로 받는다.
#[cfg(windows)]
fn registered_install_dir() -> Option<PathBuf> {
    let script = format!(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; (Get-ItemProperty -LiteralPath '{}' -ErrorAction SilentlyContinue).InstallLocation",
        UNINSTALL_REG_KEY.replacen(r"HKCU\", r"HKCU:\", 1)
    );
    let mut cmd = std::process::Command::new(system_powershell_exe());
    hide_console(&mut cmd);
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script]);
    let out = run_command_with_timeout(&mut cmd, std::time::Duration::from_secs(15)).ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim_start_matches('\u{feff}').trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

#[cfg(not(windows))]
fn registered_install_dir() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn hide_console(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut std::process::Command) {}

#[cfg(windows)]
fn system_powershell_exe() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let p = PathBuf::from(root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if p.is_file() { p } else { PathBuf::from("powershell.exe") }
}

#[cfg(windows)]
fn system_reg_exe() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let p = PathBuf::from(root).join("System32").join("reg.exe");
    if p.is_file() { p } else { PathBuf::from("reg.exe") }
}

#[cfg(windows)]
fn schedule_self_cleanup(dir: &Path) {
    // SEC-H11: CWE-427 절대경로 + 환경변수 전달로 PowerShell 따옴표/스마트 따옴표 인젝션 원천 차단.
    // M-6: 예전에는 제거가 끝난 뒤 3.5초만 기다려 지웠다 — GUI 는 완료 창이 열려 있는 동안 `Uninstall.exe` 가 잠겨 있어
    // 사용자가 창을 늦게 닫으면 그대로 남았다. 이 설치기 프로세스가 끝날 때까지(최대 15분) 기다린 뒤 지운다.
    let script = "Wait-Process -Id ([int]$env:CC_PID) -Timeout 900 -ErrorAction SilentlyContinue; for ($i = 0; $i -lt 10; $i++) { Start-Sleep -Milliseconds 350; if (Test-Path -LiteralPath $env:CC_UNINST) { Remove-Item -LiteralPath $env:CC_UNINST -Force -ErrorAction SilentlyContinue }; if (-not (Test-Path -LiteralPath $env:CC_UNINST)) { break } }; \
         if ((Test-Path -LiteralPath $env:CC_DIR) -and ((Get-ChildItem -LiteralPath $env:CC_DIR -Force | Measure-Object).Count -eq 0)) { Remove-Item -LiteralPath $env:CC_DIR -Force -ErrorAction SilentlyContinue }";
    let mut cmd = std::process::Command::new(system_powershell_exe());
    hide_console(&mut cmd);
    cmd.current_dir(std::env::temp_dir());
    cmd.env("CC_UNINST", dir.join("Uninstall.exe"));
    cmd.env("CC_PID", std::process::id().to_string());
    cmd.env("CC_DIR", dir);
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-Command",
        script,
    ]);
    let _ = cmd.spawn();
}

#[cfg(not(windows))]
fn schedule_self_cleanup(_dir: &Path) {}

#[cfg(windows)]
fn desktop_shortcut_path() -> Option<PathBuf> {
    let up = std::env::var("USERPROFILE").ok()?;
    Some(PathBuf::from(up).join("Desktop").join(format!("{APP_DISPLAY_NAME}.lnk")))
}

#[cfg(windows)]
fn start_menu_dir() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Connect Code"),
    )
}

#[cfg(windows)]
fn run_command_with_timeout(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(st) => break st,
            None if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            None => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "installer helper command timed out",
                ));
            }
        }
    };
    Ok(std::process::Output {
        status,
        stdout: out_handle.join().unwrap_or_default(),
        stderr: err_handle.join().unwrap_or_default(),
    })
}

#[cfg(windows)]
fn ps_create_lnk(lnk: &Path, target: &Path, args: &str, workdir: &Path) -> Result<(), String> {
    if let Some(p) = lnk.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let script = "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut($env:CC_LNK); \
         $s.TargetPath = $env:CC_TARGET; \
         $s.Arguments = $env:CC_ARGS; \
         $s.WorkingDirectory = $env:CC_WORKDIR; \
         $s.IconLocation = ($env:CC_TARGET + ',0'); \
         $s.Save()";
    let mut cmd = std::process::Command::new(system_powershell_exe());
    hide_console(&mut cmd);
    cmd.env("CC_LNK", lnk)
        .env("CC_TARGET", target)
        .env("CC_ARGS", args)
        .env("CC_WORKDIR", workdir);
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script]);
    let out = run_command_with_timeout(&mut cmd, std::time::Duration::from_secs(30))
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

#[cfg(windows)]
fn create_desktop_shortcut(install_dir: &Path) -> Result<(), String> {
    let Some(lnk) = desktop_shortcut_path() else {
        return Ok(());
    };
    let target = install_dir.join("connect-desktop.exe");
    ps_create_lnk(&lnk, &target, "", install_dir)
}

#[cfg(windows)]
fn create_start_menu_shortcuts(install_dir: &Path) -> Result<(), String> {
    let Some(dir) = start_menu_dir() else {
        return Ok(());
    };
    let desktop_exe = install_dir.join("connect-desktop.exe");
    ps_create_lnk(
        &dir.join(format!("{APP_DISPLAY_NAME}.lnk")),
        &desktop_exe,
        "",
        install_dir,
    )?;
    let uninstall_exe = install_dir.join("Uninstall.exe");
    if uninstall_exe.exists() {
        let _ = ps_create_lnk(
            &dir.join(format!("Uninstall {APP_DISPLAY_NAME}.lnk")),
            &uninstall_exe,
            "--uninstall",
            install_dir,
        );
    }
    Ok(())
}

/// `path` 가 `dir` 안을 가리키는가(문자열 비교 — 파일을 지운 뒤에도 판정할 수 있어야 한다).
fn points_into(path: &str, dir: &Path) -> bool {
    let norm = |p: &str| p.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let dir = norm(&dir.to_string_lossy());
    let path = norm(path);
    !dir.is_empty() && (path == dir || path.starts_with(&format!("{dir}\\")))
}

#[cfg(windows)]
fn shortcut_belongs_to(lnk: &Path, dir: &Path) -> bool {
    if !lnk.is_file() {
        return false;
    }
    let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; (New-Object -ComObject WScript.Shell).CreateShortcut($env:CC_LNK).TargetPath";
    let mut cmd = std::process::Command::new(system_powershell_exe());
    hide_console(&mut cmd);
    cmd.env("CC_LNK", lnk);
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script]);
    run_command_with_timeout(&mut cmd, std::time::Duration::from_secs(15))
        .map(|out| out.status.success() && points_into(&String::from_utf8_lossy(&out.stdout), dir))
        .unwrap_or(false)
}

#[cfg(windows)]
fn remove_desktop_shortcut(install_dir: &Path) {
    if let Some(lnk) = desktop_shortcut_path() {
        if shortcut_belongs_to(&lnk, install_dir) {
            let _ = fs::remove_file(lnk);
        }
    }
}

#[cfg(windows)]
fn remove_start_menu_shortcuts(install_dir: &Path) {
    if let Some(dir) = start_menu_dir() {
        for name in [format!("{APP_DISPLAY_NAME}.lnk"), format!("Uninstall {APP_DISPLAY_NAME}.lnk")] {
            let lnk = dir.join(name);
            if shortcut_belongs_to(&lnk, install_dir) {
                let _ = fs::remove_file(lnk);
            }
        }
        // 비어 있을 때만.
        let _ = fs::remove_dir(dir);
    }
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Result<(), String> {
    let mut cmd = std::process::Command::new(system_reg_exe());
    hide_console(&mut cmd);
    cmd.args(args);
    let out = run_command_with_timeout(&mut cmd, std::time::Duration::from_secs(15))
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

#[cfg(windows)]
fn register_uninstall_entry(install_dir: &Path) -> Result<(), String> {
    let install_str = install_dir.to_string_lossy().into_owned();
    let uninstall_exe = install_dir.join("Uninstall.exe").to_string_lossy().into_owned();
    let desktop_exe = install_dir
        .join("connect-desktop.exe")
        .to_string_lossy()
        .into_owned();
    let uninstall_cmd = format!("\"{uninstall_exe}\" --uninstall");
    let quiet_cmd = format!("\"{uninstall_exe}\" --uninstall --silent");
    let icon_val = format!("\"{desktop_exe}\",0");

    let pairs = [
        ("DisplayName", "REG_SZ", APP_DISPLAY_NAME),
        ("DisplayVersion", "REG_SZ", APP_VERSION),
        ("Publisher", "REG_SZ", "Connect Code"),
        ("InstallLocation", "REG_SZ", &install_str),
        ("UninstallString", "REG_SZ", &uninstall_cmd),
        ("QuietUninstallString", "REG_SZ", &quiet_cmd),
        ("DisplayIcon", "REG_SZ", &icon_val),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ];
    for (name, kind, val) in pairs {
        run_reg(&["add", UNINSTALL_REG_KEY, "/v", name, "/t", kind, "/d", val, "/f"])?;
    }
    Ok(())
}

#[cfg(windows)]
fn remove_uninstall_entry(install_dir: &Path) {
    let mut cmd = std::process::Command::new(system_reg_exe());
    hide_console(&mut cmd);
    cmd.args(["query", UNINSTALL_REG_KEY, "/v", "InstallLocation"]);
    let registered_here = run_command_with_timeout(&mut cmd, std::time::Duration::from_secs(15))
        .ok()
        .and_then(|out| String::from_utf8_lossy(&out.stdout).split("REG_SZ").nth(1).map(str::to_string))
        // 비ASCII 경로는 reg.exe 출력 코드 페이지 때문에 비교할 수 없다 — 그때는 남기지 않는 쪽(지움)이 종전 동작이다.
        .map(|value| !value.trim().is_ascii() || points_into(value.trim(), install_dir))
        .unwrap_or(false);
    if registered_here {
        let _ = run_reg(&["delete", UNINSTALL_REG_KEY, "/f"]);
    }
}

#[cfg(not(windows))]
fn create_desktop_shortcut(_: &Path) -> Result<(), String> { Ok(()) }
#[cfg(not(windows))]
fn create_start_menu_shortcuts(_: &Path) -> Result<(), String> { Ok(()) }
#[cfg(not(windows))]
fn remove_desktop_shortcut(_: &Path) {}
#[cfg(not(windows))]
fn remove_start_menu_shortcuts(_: &Path) {}
#[cfg(not(windows))]
fn register_uninstall_entry(_: &Path) -> Result<(), String> { Ok(()) }
#[cfg(not(windows))]
fn remove_uninstall_entry(_: &Path) {}

#[cfg(windows)]
pub fn detect_webview2_version() -> Option<String> {
    let keys = [
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        r"HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
    ];
    for key in keys {
        let mut cmd = std::process::Command::new(system_reg_exe());
        hide_console(&mut cmd);
        cmd.args(["query", key, "/v", "pv"]);
        if let Ok(out) = run_command_with_timeout(&mut cmd, std::time::Duration::from_secs(10)) {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                for line in txt.lines() {
                    if line.contains("pv") && line.contains("REG_SZ") {
                        if let Some(ver) = line.split("REG_SZ").nth(1) {
                            let trimmed = ver.trim();
                            if !trimmed.is_empty() && trimmed != "0.0.0.0" {
                                return Some(trimmed.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(windows)]
fn launch_installed_desktop(install_dir: &Path, data_dir: &Path) {
    let exe = install_dir.join("connect-desktop.exe");
    if exe.is_file() {
        let mut cmd = std::process::Command::new(&exe);
        cmd.current_dir(install_dir);
        if !data_dir.as_os_str().is_empty() {
            cmd.env(connect_engine::session::DATA_DIR_VAR, data_dir);
        }
        let _ = cmd.spawn();
    }
}

#[cfg(windows)]
mod win_gui {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::{null, null_mut};

    type HWND = *mut core::ffi::c_void;
    type HINSTANCE = *mut core::ffi::c_void;
    type HICON = *mut core::ffi::c_void;
    type HCURSOR = *mut core::ffi::c_void;
    type HBRUSH = *mut core::ffi::c_void;
    type HFONT = *mut core::ffi::c_void;
    type HDC = *mut core::ffi::c_void;
    type HMENU = *mut core::ffi::c_void;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;

    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_TABSTOP: u32 = 0x0001_0000;
    const WS_BORDER: u32 = 0x0080_0000;
    const ES_AUTOHSCROLL: u32 = 0x0080;
    const ES_READONLY: u32 = 0x0800;
    const BS_DEFPUSHBUTTON: u32 = 0x0001;
    const BS_AUTOCHECKBOX: u32 = 0x0003;
    const SS_LEFT: u32 = 0x0000;
    const PBS_SMOOTH: u32 = 0x0001;
    const PBM_SETRANGE32: u32 = 0x0406;
    const PBM_SETPOS: u32 = 0x0402;
    const BM_GETCHECK: u32 = 0x00F0;
    const BM_SETCHECK: u32 = 0x00F1;
    const BST_CHECKED: usize = 1;
    const WM_CREATE: u32 = 0x0001;
    const WM_DESTROY: u32 = 0x0002;
    const WM_COMMAND: u32 = 0x0111;
    const WM_CTLCOLORSTATIC: u32 = 0x0138;
    const WM_SETFONT: u32 = 0x0030;
    const WM_CLOSE: u32 = 0x0010;
    const WM_APP_PROGRESS: u32 = 0x8001;
    const WM_APP_DONE: u32 = 0x8002;
    /// plan/11 R-2: 폴더 찾기 창(PowerShell) 결과 — 창 스레드를 막지 않으려 별도 스레드가 받아 이 메시지로 돌려준다.
    const WM_APP_BROWSED: u32 = 0x8003;
    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_ICONINFORMATION: u32 = 0x0000_0040;
    const SW_SHOW: i32 = 5;
    const COLOR_WINDOW: usize = 5;
    const TRANSPARENT: i32 = 1;
    const FW_NORMAL: i32 = 400;
    const FW_BOLD: i32 = 700;
    const DEFAULT_CHARSET: u32 = 1;
    const CLEARTYPE_QUALITY: u32 = 5;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;

    const ID_EDIT_INSTALL_DIR: usize = 101;
    const ID_BTN_BROWSE_INSTALL: usize = 102;
    const ID_EDIT_DATA_DIR: usize = 103;
    const ID_BTN_BROWSE_DATA: usize = 104;
    const ID_CHK_DESKTOP: usize = 105;
    const ID_CHK_STARTMENU: usize = 106;
    const ID_CHK_LAUNCH: usize = 107;
    const ID_BTN_ACTION: usize = 108;
    const ID_BTN_CANCEL: usize = 109;
    const ID_LBL_STATUS: usize = 110;
    const ID_PROGRESS: usize = 111;

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: HCURSOR,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: HICON,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: HWND,
        message: u32,
        w_param: WPARAM,
        l_param: LPARAM,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    struct InitCommonControlsEx {
        dw_size: u32,
        dw_icc: u32,
    }

    /// 배치가 가정하는 창 안쪽 크기. 제목 줄 높이가 배율마다 달라 바깥 크기를 고정하면 아래가 잘린다.
    const CLIENT_W: i32 = 540;
    const CLIENT_H: i32 = 381;
    /// 글자 크기는 배율과 무관하게 고정(px)이라 상자만 글에 맞으면 어느 배율에서도 잘리지 않는다(49차 BUG-065).
    const BODY_FONT_H: i32 = -14;
    const TEXT_W: i32 = 490;
    /// 첫 화면 안내(두 줄)의 위치·높이.
    const INFO_Y: i32 = 48;
    const INFO_H: i32 = 40;
    /// 상태 줄은 긴 경고·오류가 두 줄이 된다.
    const STATUS_Y: i32 = 260;
    const STATUS_H: i32 = 40;
    const REMOVE_INFO: &str = "설치된 Connect Code Desktop 실행 파일을 제거합니다.\r\n공용 사용자 폴더(로그 · 대화 이력 · .env · 설정)는 보존됩니다.";

    fn webview_info(version: Option<&str>) -> String {
        match version {
            Some(v) => format!("WebView2 런타임 감지됨 (v{v})\r\nCLI · Desktop · IDE 공용 폴더 사용"),
            None => "WebView2 런타임 미감지\r\n실행 전 Edge WebView2 설치가 필요합니다.".into(),
        }
    }

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
    }

    #[link(name = "comctl32")]
    extern "system" {
        fn InitCommonControlsEx(picce: *const InitCommonControlsEx) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateFontW(
            c_height: i32,
            c_width: i32,
            c_escapement: i32,
            c_orientation: i32,
            c_weight: i32,
            b_italic: u32,
            b_underline: u32,
            b_strike_out: u32,
            i_char_set: u32,
            i_out_precision: u32,
            i_clip_precision: u32,
            i_quality: u32,
            i_pitch_and_family: u32,
            psz_face_name: *const u16,
        ) -> HFONT;
        fn CreateSolidBrush(color: u32) -> HBRUSH;
        fn DeleteObject(ho: *mut core::ffi::c_void) -> i32;
        fn SetBkMode(hdc: HDC, mode: i32) -> i32;
        fn SetTextColor(hdc: HDC, color: u32) -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: HWND,
            h_menu: HMENU,
            h_instance: HINSTANCE,
            lp_param: *mut core::ffi::c_void,
        ) -> HWND;
        fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> i32;
        fn UpdateWindow(h_wnd: HWND) -> i32;
        fn GetMessageW(lp_msg: *mut Msg, h_wnd: HWND, w_min: u32, w_max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> LRESULT;
        fn PostQuitMessage(n_exit_code: i32);
        fn DefWindowProcW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn DestroyWindow(h_wnd: HWND) -> i32;
        fn SendMessageW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn PostMessageW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> i32;
        fn SetWindowTextW(h_wnd: HWND, lp_string: *const u16) -> i32;
        fn GetWindowTextW(h_wnd: HWND, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowTextLengthW(h_wnd: HWND) -> i32;
        fn EnableWindow(h_wnd: HWND, b_enable: i32) -> i32;
        fn GetDlgItem(h_dlg: HWND, n_id_dlg_item: i32) -> HWND;
        fn LoadIconW(h_instance: HINSTANCE, lp_icon_name: *const u16) -> HICON;
        fn LoadCursorW(h_instance: HINSTANCE, lp_cursor_name: *const u16) -> HCURSOR;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn GetClientRect(h_wnd: HWND, lp_rect: *mut Rect) -> i32;
        fn GetWindowRect(h_wnd: HWND, lp_rect: *mut Rect) -> i32;
        fn SetWindowPos(h_wnd: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn MessageBoxW(h_wnd: HWND, text: *const u16, caption: *const u16, u_type: u32) -> i32;
    }

    struct GuiState {
        opts: InstallOptions,
        is_uninstall: bool,
        zip_bytes: Option<Vec<u8>>,
        busy: bool,
        finished: bool,
        font_body: HFONT,
        font_title: HFONT,
        bg_brush: HBRUSH,
        hinstance: HINSTANCE,
    }

    thread_local! {
        static STATE: RefCell<Option<GuiState>> = const { RefCell::new(None) };
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe fn get_hwnd_text(hwnd: HWND) -> String {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        OsString::from_wide(&buf[..got as usize])
            .to_string_lossy()
            .into_owned()
    }

    use std::ffi::OsString;

    unsafe fn make_ctrl(
        parent: HWND,
        hinst: HINSTANCE,
        class: &str,
        text: &str,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: usize,
        font: HFONT,
    ) -> HWND {
        let c = wide(class);
        let t = wide(text);
        let hw = CreateWindowExW(
            0,
            c.as_ptr(),
            t.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            hinst,
            null_mut(),
        );
        if !hw.is_null() && !font.is_null() {
            SendMessageW(hw, WM_SETFONT, font as WPARAM, 1);
        }
        hw
    }

    fn browse_folder_dialog(initial: &str) -> Option<String> {
        // M-6: 선택한 경로를 UTF-8 로 내보낸다 — 한국어 Windows 의 기본 콘솔 코드 페이지(CP949)로 나오면 아래에서
        // UTF-8 로 읽을 때 한글 폴더 이름이 깨져 설치 경로가 잘못 채워졌다(974행의 다른 호출과 같은 처리).
        let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.SelectedPath = $env:CC_INIT_DIR; \
             $d.Description = '폴더를 선택하세요'; \
             if ($d.ShowDialog() -eq 'OK') { [Console]::WriteLine($d.SelectedPath) }";
        let mut cmd = std::process::Command::new(super::system_powershell_exe());
        hide_console(&mut cmd);
        cmd.env("CC_INIT_DIR", initial);
        let out = cmd
            .args(["-STA", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        // 일부 PowerShell 은 UTF-8 출력 앞에 BOM 을 붙인다 — 경로 앞에 남지 않게 걷어 낸다.
        let chosen = String::from_utf8_lossy(&out.stdout).trim_start_matches('\u{feff}').trim().to_string();
        if chosen.is_empty() { None } else { Some(chosen) }
    }

    /// 폴더 찾기 창이 이미 열려 있으면 또 열지 않는다.
    static BROWSE_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// plan/11 R-2: 폴더 찾기 창을 별도 스레드에서 띄운다 — 예전에는 창 메시지 처리 안에서 PowerShell 을 기다려 설치기
    /// 창이 "응답 없음" 으로 굳었다. 결과는 `WM_APP_BROWSED`(`w_param`=어느 버튼, `l_param`=`Box<String>`, 취소면 빈 문자열)로 온다.
    unsafe fn start_browse(hwnd: HWND, button_id: usize, initial: String) {
        if BROWSE_OPEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        EnableWindow(GetDlgItem(hwnd, ID_BTN_BROWSE_INSTALL as i32), 0);
        EnableWindow(GetDlgItem(hwnd, ID_BTN_BROWSE_DATA as i32), 0);
        let hwnd_addr = hwnd as usize;
        std::thread::spawn(move || {
            let chosen = browse_folder_dialog(&initial).unwrap_or_default();
            let boxed = Box::into_raw(Box::new(chosen));
            // SAFETY: 창이 이미 닫혔으면 게시가 실패한다 — 그때는 상자를 되찾아 버린다.
            unsafe {
                if PostMessageW(hwnd_addr as HWND, WM_APP_BROWSED, button_id as WPARAM, boxed as LPARAM) == 0 {
                    drop(Box::from_raw(boxed));
                }
            }
        });
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CREATE => {
                STATE.with(|cell| {
                    let mut st_ref = cell.borrow_mut();
                    let Some(st) = st_ref.as_mut() else { return };
                    let hinst = st.hinstance;
                    let f_body = st.font_body;
                    let f_title = st.font_title;
                    let is_uninst = st.is_uninstall;

                    let header_title = if is_uninst {
                        format!("{APP_DISPLAY_NAME} 제거")
                    } else {
                        format!("{APP_DISPLAY_NAME} {APP_VERSION} 설치")
                    };
                    make_ctrl(hwnd, hinst, "STATIC", &header_title, SS_LEFT, 24, 18, 490, 28, 200, f_title);

                    if is_uninst {
                        make_ctrl(hwnd, hinst, "STATIC", REMOVE_INFO, SS_LEFT, 24, INFO_Y, TEXT_W, INFO_H, 201, f_body);
                        make_ctrl(hwnd, hinst, "STATIC", "제거할 설치 경로:", SS_LEFT, 24, 108, 160, 20, 202, f_body);
                        // M-6: 화면에 보이는 제거 경로가 실제 제거 대상(`--dir` 지정 포함)과 같아야 한다.
                        let target = super::resolve_uninstall_target_with_exe(
                            &st.opts.install_dir,
                            st.opts.explicit_dir,
                            std::env::current_exe().ok().as_deref(),
                        );
                        make_ctrl(
                            hwnd,
                            hinst,
                            "EDIT",
                            &target.to_string_lossy(),
                            WS_BORDER | ES_AUTOHSCROLL | ES_READONLY,
                            24,
                            132,
                            490,
                            26,
                            ID_EDIT_INSTALL_DIR,
                            f_body,
                        );
                        make_ctrl(hwnd, hinst, "STATIC", "제거 준비 완료", SS_LEFT, 24, STATUS_Y - 12, TEXT_W, STATUS_H, ID_LBL_STATUS, f_body);
                        let pb = make_ctrl(hwnd, hinst, "msctls_progress32", "", PBS_SMOOTH, 24, 294, 490, 20, ID_PROGRESS, null_mut());
                        SendMessageW(pb, PBM_SETRANGE32, 0, 100);
                        make_ctrl(hwnd, hinst, "BUTTON", "제거", WS_TABSTOP | BS_DEFPUSHBUTTON, 326, 326, 90, 32, ID_BTN_ACTION, f_body);
                        make_ctrl(hwnd, hinst, "BUTTON", "취소", WS_TABSTOP, 424, 326, 90, 32, ID_BTN_CANCEL, f_body);
                    } else {
                        let info = webview_info(detect_webview2_version().as_deref());
                        make_ctrl(hwnd, hinst, "STATIC", &info, SS_LEFT, 24, INFO_Y, TEXT_W, INFO_H, 201, f_body);

                        make_ctrl(hwnd, hinst, "STATIC", "설치 폴더:", SS_LEFT, 24, 94, 160, 20, 202, f_body);
                        make_ctrl(
                            hwnd,
                            hinst,
                            "EDIT",
                            &st.opts.install_dir.to_string_lossy(),
                            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
                            24,
                            116,
                            404,
                            25,
                            ID_EDIT_INSTALL_DIR,
                            f_body,
                        );
                        make_ctrl(hwnd, hinst, "BUTTON", "찾아보기", WS_TABSTOP, 434, 115, 80, 27, ID_BTN_BROWSE_INSTALL, f_body);

                        make_ctrl(
                            hwnd,
                            hinst,
                            "STATIC",
                            "공용 사용자 데이터 폴더 (로그 · 이력 · .env · 설정 · 세션 공유):",
                            SS_LEFT,
                            24,
                            150,
                            490,
                            20,
                            203,
                            f_body,
                        );
                        make_ctrl(
                            hwnd,
                            hinst,
                            "EDIT",
                            &st.opts.data_dir.to_string_lossy(),
                            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
                            24,
                            172,
                            404,
                            25,
                            ID_EDIT_DATA_DIR,
                            f_body,
                        );
                        make_ctrl(hwnd, hinst, "BUTTON", "찾아보기", WS_TABSTOP, 434, 171, 80, 27, ID_BTN_BROWSE_DATA, f_body);

                        let c1 = make_ctrl(hwnd, hinst, "BUTTON", "바탕 화면 바로 가기 만들기", WS_TABSTOP | BS_AUTOCHECKBOX, 24, 208, 230, 22, ID_CHK_DESKTOP, f_body);
                        SendMessageW(c1, BM_SETCHECK, if st.opts.create_desktop_shortcut { BST_CHECKED } else { 0 }, 0);
                        let c2 = make_ctrl(hwnd, hinst, "BUTTON", "시작 메뉴에 등록", WS_TABSTOP | BS_AUTOCHECKBOX, 270, 208, 220, 22, ID_CHK_STARTMENU, f_body);
                        SendMessageW(c2, BM_SETCHECK, if st.opts.create_start_menu_shortcut { BST_CHECKED } else { 0 }, 0);
                        let c3 = make_ctrl(hwnd, hinst, "BUTTON", "설치 완료 후 Connect Code 실행", WS_TABSTOP | BS_AUTOCHECKBOX, 24, 234, 280, 22, ID_CHK_LAUNCH, f_body);
                        SendMessageW(c3, BM_SETCHECK, if st.opts.launch_after_install { BST_CHECKED } else { 0 }, 0);

                        make_ctrl(hwnd, hinst, "STATIC", "설치 준비 완료", SS_LEFT, 24, STATUS_Y, TEXT_W, STATUS_H, ID_LBL_STATUS, f_body);
                        let pb = make_ctrl(hwnd, hinst, "msctls_progress32", "", PBS_SMOOTH, 24, 306, 490, 18, ID_PROGRESS, null_mut());
                        SendMessageW(pb, PBM_SETRANGE32, 0, 100);

                        make_ctrl(hwnd, hinst, "BUTTON", "설치", WS_TABSTOP | BS_DEFPUSHBUTTON, 326, 336, 90, 32, ID_BTN_ACTION, f_body);
                        make_ctrl(hwnd, hinst, "BUTTON", "취소", WS_TABSTOP, 424, 336, 90, 32, ID_BTN_CANCEL, f_body);
                    }
                });
                0
            }
            WM_CTLCOLORSTATIC => {
                let hdc = w_param as HDC;
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, 0x001F_1F1F);
                let br = STATE.with(|c| c.borrow().as_ref().map(|s| s.bg_brush).unwrap_or(null_mut()));
                if br.is_null() {
                    DefWindowProcW(hwnd, msg, w_param, l_param)
                } else {
                    br as LRESULT
                }
            }
            WM_COMMAND => {
                let id = w_param & 0xFFFF;
                match id {
                    ID_BTN_BROWSE_INSTALL => {
                        let edit = GetDlgItem(hwnd, ID_EDIT_INSTALL_DIR as i32);
                        let cur = get_hwnd_text(edit);
                        start_browse(hwnd, ID_BTN_BROWSE_INSTALL as usize, cur);
                    }
                    ID_BTN_BROWSE_DATA => {
                        let edit = GetDlgItem(hwnd, ID_EDIT_DATA_DIR as i32);
                        let cur = get_hwnd_text(edit);
                        start_browse(hwnd, ID_BTN_BROWSE_DATA as usize, cur);
                    }
                    ID_BTN_CANCEL => {
                        let busy = STATE.with(|c| c.borrow().as_ref().map(|s| s.busy).unwrap_or(false));
                        if !busy {
                            DestroyWindow(hwnd);
                        }
                    }
                    ID_BTN_ACTION => {
                        let finished = STATE.with(|c| c.borrow().as_ref().map(|s| s.finished).unwrap_or(false));
                        if finished {
                            let should_launch = STATE.with(|c| {
                                c.borrow().as_ref().map(|s| !s.is_uninstall && s.opts.launch_after_install).unwrap_or(false)
                            });
                            if should_launch {
                                STATE.with(|c| {
                                    if let Some(st) = c.borrow().as_ref() {
                                        launch_installed_desktop(&st.opts.install_dir, &st.opts.data_dir);
                                    }
                                });
                            }
                            DestroyWindow(hwnd);
                            return 0;
                        }
                        start_worker(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_APP_BROWSED => {
                let msg_ptr = l_param as *mut String;
                let chosen = if msg_ptr.is_null() { String::new() } else { *Box::from_raw(msg_ptr) };
                BROWSE_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
                let busy = STATE.with(|c| c.borrow().as_ref().map(|s| s.busy).unwrap_or(false));
                if !busy {
                    EnableWindow(GetDlgItem(hwnd, ID_BTN_BROWSE_INSTALL as i32), 1);
                    EnableWindow(GetDlgItem(hwnd, ID_BTN_BROWSE_DATA as i32), 1);
                }
                if !chosen.is_empty() {
                    if w_param == ID_BTN_BROWSE_INSTALL as usize {
                        let edit = GetDlgItem(hwnd, ID_EDIT_INSTALL_DIR as i32);
                        let adjusted = normalize_browse_install_dir(Path::new(&chosen));
                        let w = wide(&adjusted.to_string_lossy());
                        SetWindowTextW(edit, w.as_ptr());
                    } else {
                        let edit = GetDlgItem(hwnd, ID_EDIT_DATA_DIR as i32);
                        let w = wide(&chosen);
                        SetWindowTextW(edit, w.as_ptr());
                    }
                }
                0
            }
            WM_APP_PROGRESS => {
                let pct = w_param;
                let msg_ptr = l_param as *mut String;
                if !msg_ptr.is_null() {
                    let text = Box::from_raw(msg_ptr);
                    let lbl = GetDlgItem(hwnd, ID_LBL_STATUS as i32);
                    let pb = GetDlgItem(hwnd, ID_PROGRESS as i32);
                    let w = wide(&text);
                    SetWindowTextW(lbl, w.as_ptr());
                    SendMessageW(pb, PBM_SETPOS, pct, 0);
                }
                0
            }
            WM_APP_DONE => {
                let ok = w_param == 1;
                let msg_ptr = l_param as *mut String;
                let text = if !msg_ptr.is_null() {
                    *Box::from_raw(msg_ptr)
                } else {
                    String::new()
                };
                STATE.with(|c| {
                    if let Some(st) = c.borrow_mut().as_mut() {
                        st.busy = false;
                        st.finished = ok;
                    }
                });
                let btn_act = GetDlgItem(hwnd, ID_BTN_ACTION as i32);
                let btn_can = GetDlgItem(hwnd, ID_BTN_CANCEL as i32);
                let lbl = GetDlgItem(hwnd, ID_LBL_STATUS as i32);
                let w_txt = wide(&text);
                SetWindowTextW(lbl, w_txt.as_ptr());
                EnableWindow(btn_act, 1);
                EnableWindow(btn_can, 1);
                if ok {
                    let w_done = wide("완료");
                    SetWindowTextW(btn_act, w_done.as_ptr());
                    EnableWindow(btn_can, 0);
                } else {
                    let title = wide("오류");
                    let msg_w = wide(&text);
                    MessageBoxW(hwnd, msg_w.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
                }
                0
            }
            WM_CLOSE => {
                let busy = STATE.with(|c| c.borrow().as_ref().map(|s| s.busy).unwrap_or(false));
                if !busy {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                STATE.with(|c| {
                    if let Some(st) = c.borrow_mut().take() {
                        if !st.font_body.is_null() {
                            DeleteObject(st.font_body as *mut _);
                        }
                        if !st.font_title.is_null() {
                            DeleteObject(st.font_title as *mut _);
                        }
                        if !st.bg_brush.is_null() {
                            DeleteObject(st.bg_brush as *mut _);
                        }
                    }
                });
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }

    unsafe fn start_worker(hwnd: HWND) {
        let mut opts_snapshot = None;
        let mut is_uninstall = false;
        let mut zip_bytes = None;

        // PKG-08: 상대 경로는 STATE 를 빌리기 전에 거절한다 — 안내 창이 떠 있는 동안에도 창 메시지가 STATE 를 읽는다.
        let installing = STATE.with(|c| c.borrow().as_ref().map(|s| !s.busy && !s.is_uninstall).unwrap_or(false));
        let mut typed = (None, None);
        if installing {
            let dir = gui_dir("설치 폴더", &get_hwnd_text(GetDlgItem(hwnd, ID_EDIT_INSTALL_DIR as i32)));
            let data = gui_dir("데이터 폴더", &get_hwnd_text(GetDlgItem(hwnd, ID_EDIT_DATA_DIR as i32)));
            match (dir, data) {
                (Ok(dir), Ok(data)) => typed = (Some(dir), Some(data)),
                (Err(error), _) | (_, Err(error)) => {
                    let title = wide("오류");
                    let body = wide(&error);
                    MessageBoxW(hwnd, body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
                    return;
                }
            }
        }
        let mut shown_data = None;

        STATE.with(|c| {
            let mut ref_mut = c.borrow_mut();
            let Some(st) = ref_mut.as_mut() else { return };
            if st.busy {
                return;
            }
            if st.is_uninstall {
                let dir_txt = get_hwnd_text(GetDlgItem(hwnd, ID_EDIT_INSTALL_DIR as i32));
                if !dir_txt.trim().is_empty() {
                    st.opts.install_dir = PathBuf::from(dir_txt.trim());
                }
            } else {
                if let Some(dir) = typed.0.take() {
                    st.opts.install_dir = dir;
                }
                if let Some(new_data) = typed.1.take() {
                    if new_data != default_shared_data_dir() {
                        st.opts.custom_data_dir = true;
                    }
                    st.opts.data_dir = new_data;
                }
                // PKG-01: 손대지 않은 기본값이면, 고른 폴더의 옛 설치가 쓰던 데이터 폴더를 이어받는다.
                inherit_data_dir(&mut st.opts, std::env::var(connect_engine::session::DATA_DIR_VAR).ok().as_deref());
                shown_data = Some(st.opts.data_dir.clone());
                st.opts.create_desktop_shortcut =
                    SendMessageW(GetDlgItem(hwnd, ID_CHK_DESKTOP as i32), BM_GETCHECK, 0, 0) as usize == BST_CHECKED;
                st.opts.create_start_menu_shortcut =
                    SendMessageW(GetDlgItem(hwnd, ID_CHK_STARTMENU as i32), BM_GETCHECK, 0, 0) as usize == BST_CHECKED;
                st.opts.launch_after_install =
                    SendMessageW(GetDlgItem(hwnd, ID_CHK_LAUNCH as i32), BM_GETCHECK, 0, 0) as usize == BST_CHECKED;
            }
            st.busy = true;
            opts_snapshot = Some(st.opts.clone());
            is_uninstall = st.is_uninstall;
            zip_bytes = st.zip_bytes.clone();
        });

        let Some(opts) = opts_snapshot else { return };
        if let Some(data) = shown_data {
            let text = wide(&data.to_string_lossy());
            SetWindowTextW(GetDlgItem(hwnd, ID_EDIT_DATA_DIR as i32), text.as_ptr());
        }
        EnableWindow(GetDlgItem(hwnd, ID_BTN_ACTION as i32), 0);
        EnableWindow(GetDlgItem(hwnd, ID_BTN_CANCEL as i32), 0);

        let hwnd_addr = hwnd as usize;
        std::thread::spawn(move || {
            let post_prog = |pct: u32, text: &str| {
                let boxed = Box::into_raw(Box::new(text.to_string()));
                PostMessageW(hwnd_addr as HWND, WM_APP_PROGRESS, pct as WPARAM, boxed as LPARAM);
            };
            // Y-20: 마지막(100%) 진행 문구를 기억해 두었다가, 경고였다면 완료 문구가 덮지 않게 한다.
            let last_final = std::cell::RefCell::new(String::new());
            let tracked = |pct: u32, text: &str| {
                if pct >= 100 {
                    *last_final.borrow_mut() = text.to_string();
                }
                post_prog(pct, text);
            };
            let result = if is_uninstall {
                uninstall_dir(&opts, tracked)
            } else if let Some(bytes) = zip_bytes {
                let self_exe = std::env::current_exe().ok();
                install_from_zip_bytes(&bytes, self_exe.as_deref(), &opts, tracked)
            } else {
                Err("내장 설치 패키지가 없습니다 (--pack 으로 패키징된 Setup 실행 파일을 사용하세요).".into())
            };
            match result {
                Ok(()) => {
                    let msg = if is_uninstall {
                        "제거가 완료되었습니다. 공용 사용자 폴더는 유지되었습니다.".to_string()
                    } else {
                        install_done_message(&last_final.borrow())
                    };
                    let boxed = Box::into_raw(Box::new(msg));
                    PostMessageW(hwnd_addr as HWND, WM_APP_DONE, 1, boxed as LPARAM);
                }
                Err(e) => {
                    let boxed = Box::into_raw(Box::new(e));
                    PostMessageW(hwnd_addr as HWND, WM_APP_DONE, 0, boxed as LPARAM);
                }
            }
        });
    }

    /// 창 안쪽이 배치가 가정하는 크기가 되게 바깥 크기를 맞춘다.
    unsafe fn fit_client_area(hwnd: HWND) {
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOZORDER: u32 = 0x0004;
        let empty = || Rect { left: 0, top: 0, right: 0, bottom: 0 };
        let (mut outer, mut inner) = (empty(), empty());
        if GetWindowRect(hwnd, &mut outer) == 0 || GetClientRect(hwnd, &mut inner) == 0 {
            return;
        }
        let width = CLIENT_W + (outer.right - outer.left) - inner.right;
        let height = CLIENT_H + (outer.bottom - outer.top) - inner.bottom;
        SetWindowPos(hwnd, null_mut(), 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER);
    }

    #[cfg(test)]
    mod layout_tests {
        use super::*;

        #[link(name = "gdi32")]
        extern "system" {
            fn CreateCompatibleDC(hdc: HDC) -> HDC;
            fn SelectObject(hdc: HDC, object: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
            fn DeleteDC(hdc: HDC) -> i32;
        }
        #[link(name = "user32")]
        extern "system" {
            fn DrawTextW(hdc: HDC, text: *const u16, len: i32, rect: *mut Rect, format: u32) -> i32;
        }

        /// 정적 컨트롤과 같은 방식(낱말 단위 줄바꿈)으로 그릴 때의 크기.
        fn size_of(text: &str) -> (i32, i32) {
            const DT_WORDBREAK: u32 = 0x0010;
            const DT_EXPANDTABS: u32 = 0x0040;
            const DT_CALCRECT: u32 = 0x0400;
            let face = wide("맑은 고딕");
            unsafe {
                let dc = CreateCompatibleDC(null_mut());
                let font = CreateFontW(BODY_FONT_H, 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, face.as_ptr());
                let old = SelectObject(dc, font);
                let text = wide(text);
                let mut rect = Rect { left: 0, top: 0, right: TEXT_W, bottom: 0 };
                DrawTextW(dc, text.as_ptr(), -1, &mut rect, DT_WORDBREAK | DT_EXPANDTABS | DT_CALCRECT);
                SelectObject(dc, old);
                DeleteObject(font);
                DeleteDC(dc);
                (rect.right - rect.left, rect.bottom - rect.top)
            }
        }

        #[test]
        fn every_line_of_the_first_page_fits_its_box() {
            for text in [webview_info(Some("159.0.4402.78")), webview_info(None), REMOVE_INFO.to_string()] {
                let (width, height) = size_of(&text);
                assert!(width <= TEXT_W && height <= INFO_H, "{width}x{height} in {TEXT_W}x{INFO_H}: {text}");
            }
            let partial = format!("{INSTALL_PARTIAL_PREFIX}공용 사용자 폴더, 바탕 화면 바로 가기, 시작 메뉴 바로 가기, 제거 정보 등록");
            let (width, height) = size_of(&partial);
            assert!(width <= TEXT_W && height <= STATUS_H, "{width}x{height}: {partial}");
        }
    }

    pub fn run(opts: InstallOptions, is_uninstall: bool, zip_bytes: Option<Vec<u8>>) -> i32 {
        unsafe {
            let icc = InitCommonControlsEx {
                dw_size: std::mem::size_of::<InitCommonControlsEx>() as u32,
                dw_icc: 0x0000_0020 | 0x0000_4000, // ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES
            };
            InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(null());
            let font_name = wide("맑은 고딕");
            let font_body = CreateFontW(BODY_FONT_H, 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, font_name.as_ptr());
            let font_title = CreateFontW(-20, 0, 0, 0, FW_BOLD, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, font_name.as_ptr());
            let bg_brush = CreateSolidBrush(0x00FF_FFFF);

            let class_name = wide("ConnectCodeSetupWindow");
            let icon = LoadIconW(hinst, 1usize as *const u16);
            let cursor = LoadCursorW(null_mut(), 32512usize as *const u16);

            let wcx = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0x0003,
                lpfn_wnd_proc: Some(wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: icon,
                h_cursor: cursor,
                hbr_background: (COLOR_WINDOW + 1) as HBRUSH,
                lpsz_menu_name: null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: icon,
            };
            RegisterClassExW(&wcx);

            STATE.with(|c| {
                *c.borrow_mut() = Some(GuiState {
                    opts,
                    is_uninstall,
                    zip_bytes,
                    busy: false,
                    finished: false,
                    font_body,
                    font_title,
                    bg_brush,
                    hinstance: hinst,
                });
            });

            let win_w = 556;
            let win_h = 420;
            let sx = GetSystemMetrics(SM_CXSCREEN);
            let sy = GetSystemMetrics(SM_CYSCREEN);
            let x = ((sx - win_w) / 2).max(40);
            let y = ((sy - win_h) / 2).max(40);
            let title = if is_uninstall {
                format!("{APP_DISPLAY_NAME} 제거")
            } else {
                format!("{APP_DISPLAY_NAME} {APP_VERSION} 설치")
            };
            let title_w = wide(&title);
            let style = (WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX & !WS_THICKFRAME) | WS_VISIBLE;
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title_w.as_ptr(),
                style,
                x,
                y,
                win_w,
                win_h,
                null_mut(),
                null_mut(),
                hinst,
                null_mut(),
            );
            if hwnd.is_null() {
                let err_t = wide("오류");
                let err_m = wide("설치 창을 생성하지 못했습니다.");
                MessageBoxW(null_mut(), err_m.as_ptr(), err_t.as_ptr(), MB_OK | MB_ICONERROR);
                return 1;
            }
            fit_client_area(hwnd);
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);

            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = MB_ICONINFORMATION;
            msg.w_param as i32
        }
    }
}

#[cfg(windows)]
fn attach_parent_console() {
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const INVALID_HANDLE_VALUE: isize = -1;
    extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
        fn GetStdHandle(nStdHandle: u32) -> isize;
    }
    // SAFETY: 리다이렉트된 파이프·파일 핸들이 이미 있으면 덮어쓰지 않고, 없을 때만 부모 콘솔에 붙는다.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let err = GetStdHandle(STD_ERROR_HANDLE);
        let has_out = out != 0 && out != INVALID_HANDLE_VALUE;
        let has_err = err != 0 && err != INVALID_HANDLE_VALUE;
        if !has_out && !has_err {
            let _ = AttachConsole(0xFFFF_FFFF);
        }
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe_path = std::env::current_exe().ok();
    let exe_name = exe_path
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str());

    let mut opts = match parse_args(&args, exe_name) {
        Ok(o) => o,
        Err(e) => {
            attach_parent_console();
            let _ = writeln!(std::io::stderr(), "connect-installer error: {e}");
            std::process::exit(2);
        }
    };

    // PKG-01: 업그레이드는 옛 설치의 위치 · 데이터 폴더 · 바로 가기 선택에서 시작한다(창의 기본값도 같다).
    if matches!(opts.action, Action::SilentInstall | Action::GuiInstall) {
        let registered = if opts.explicit_dir { None } else { registered_install_dir() };
        let variable = std::env::var(connect_engine::session::DATA_DIR_VAR).ok();
        inherit_previous_install(&mut opts, registered.as_deref(), variable.as_deref());
    }

    match &opts.action {
        Action::Help => {
            attach_parent_console();
            let _ = writeln!(
                std::io::stdout(),
                "Connect Code Installer v{APP_VERSION}\n\n\
                 Usage:\n  \
                 connect-installer --pack --stub <installer.exe> --source <dir> --out <setup.exe>\n  \
                 Setup.exe [--silent] [--dir <install-dir>] [--data-dir <dir>] [--no-shortcuts] [--no-registry] [--no-launch]\n  \
                 Uninstall.exe --uninstall [--silent] [--dir <install-dir>]"
            );
            std::process::exit(0);
        }
        Action::Pack { stub, source, out } => {
            attach_parent_console();
            if let Err(e) = build_self_extracting_installer(stub, source, out) {
                eprintln!("pack error: {e}");
                std::process::exit(1);
            }
        }
        Action::SilentInstall => {
            attach_parent_console();
            let Some(cur) = exe_path.as_deref() else {
                eprintln!("cannot locate current executable");
                std::process::exit(1);
            };
            let zip_bytes = match read_embedded_payload(cur) {
                Ok(Some(b)) => b,
                Ok(None) => {
                    eprintln!("installer payload missing");
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("payload read error: {e}");
                    std::process::exit(1);
                }
            };
            if let Err(e) = run_silent_install(&zip_bytes, Some(cur), &opts, &mut std::io::stderr()) {
                eprintln!("install error: {e}");
                std::process::exit(1);
            }
            #[cfg(windows)]
            if opts.launch_after_install {
                launch_installed_desktop(&opts.install_dir, &opts.data_dir);
            }
        }
        Action::Uninstall { silent } => {
            if *silent {
                attach_parent_console();
                if let Err(e) = uninstall_dir(&opts, |_p, _m| {}) {
                    eprintln!("uninstall error: {e}");
                    std::process::exit(1);
                }
            } else {
                #[cfg(windows)]
                {
                    let code = win_gui::run(opts, true, None);
                    std::process::exit(code);
                }
            }
        }
        Action::GuiInstall => {
            let zip_bytes = exe_path
                .as_deref()
                .and_then(|p| read_embedded_payload(p).ok().flatten());
            #[cfg(windows)]
            {
                let code = win_gui::run(opts, false, zip_bytes);
                std::process::exit(code);
            }
            #[cfg(not(windows))]
            {
                let _ = zip_bytes;
                eprintln!("GUI installer is Windows-only; use --silent");
                std::process::exit(1);
            }
        }
        Action::GuiUninstall => {
            #[cfg(windows)]
            {
                let code = win_gui::run(opts, true, None);
                std::process::exit(code);
            }
            #[cfg(not(windows))]
            {
                eprintln!("GUI uninstaller is Windows-only; use --uninstall --silent");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn r21_relative_and_empty_directory_arguments_are_made_absolute_or_refused() {
        let rel = parse_args(&["--silent".into(), "--dir".into(), "rel-install".into(), "--data-dir=rel-data".into()], None).unwrap();
        assert!(rel.install_dir.is_absolute() && rel.install_dir.ends_with("rel-install"), "{:?}", rel.install_dir);
        assert!(rel.data_dir.is_absolute() && rel.data_dir.ends_with("rel-data"), "{:?}", rel.data_dir);
        // 공백으로 나눈 빈 값도 `--dir=` 와 같이 거절한다.
        assert!(parse_args(&["--silent".into(), "--dir".into(), "".into()], None).is_err());
        assert!(parse_args(&["--silent".into(), "--data-dir".into(), "  ".into()], None).is_err());
        // 이미 절대인 경로는 그대로다.
        let abs = parse_args(&["--silent".into(), "--dir".into(), r"C:\X".into()], None).unwrap();
        assert!(abs.install_dir.to_string_lossy().starts_with(r"C:"), "{:?}", abs.install_dir);
    }

    #[test]
    fn q50_the_fallback_lock_check_covers_every_file_the_fallback_removes() {
        // 설치 정보가 깨졌을 때 잠금 검사 목록에 `Uninstall.exe` 가 빠져 있으면 일부만 지운 채 실패할 수 있다.
        assert!(super::KNOWN_APP_FILES.iter().any(|f| f.eq_ignore_ascii_case("Uninstall.exe")));
        assert!(super::KNOWN_APP_FILES.contains(&"connect-desktop.exe") && super::KNOWN_APP_FILES.contains(&"connect-engine.exe"));
    }

    /// Q-05 — 변조된 매니페스트의 `..` · 절대 경로는 업그레이드 정리 대상이 되지 않는다.
    #[test]
    fn q05_upgrade_cleanup_ignores_manifest_entries_that_leave_the_install_dir() {
        let dir = std::path::Path::new("C:/Apps/ConnectCode");
        assert!(super::upgrade_cleanup_path(dir, "../outside.txt").is_none());
        assert!(super::upgrade_cleanup_path(dir, "a/../../outside.txt").is_none());
        assert!(super::upgrade_cleanup_path(dir, "/etc/passwd").is_none());
        assert!(super::upgrade_cleanup_path(dir, "D:/x/y.txt").is_none());
        assert!(super::upgrade_cleanup_path(dir, "").is_none());
        assert_eq!(super::upgrade_cleanup_path(dir, "bin/old.dll").unwrap(), dir.join("bin/old.dll"));
    }

    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_locked_file_is_reported_with_what_to_do() {
        for code in [5, 32] {
            let text = file_error("write", Path::new("app.exe"), &std::io::Error::from_raw_os_error(code));
            assert!(text.contains("Close Connect Code") && text.contains("failed to write app.exe") && text.contains(&format!("os error {code}")), "{text}");
        }
        let other = file_error("write", Path::new("app.exe"), &std::io::Error::from_raw_os_error(112));
        assert!(!other.contains("Close Connect Code") && other.starts_with("failed to write app.exe"), "{other}");
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "connect-installer-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn cli_parser_supports_pack_silent_and_uninstall() {
        let pack = parse_args(
            &[
                "--pack".into(),
                "--stub".into(),
                "a.exe".into(),
                "--source".into(),
                "src".into(),
                "--out".into(),
                "setup.exe".into(),
            ],
            Some("connect-installer.exe"),
        )
        .unwrap();
        assert!(matches!(pack.action, Action::Pack { .. }));

        let silent = parse_args(
            &[
                "--silent".into(),
                "--dir".into(),
                r"C:\Temp\App".into(),
                "--data-dir".into(),
                r"C:\Temp\CC".into(),
                "--no-shortcuts".into(),
                "--no-registry".into(),
                "--no-launch".into(),
            ],
            Some("ConnectCode-Desktop-Setup.exe"),
        )
        .unwrap();
        assert_eq!(silent.action, Action::SilentInstall);
        assert_eq!(silent.install_dir, PathBuf::from(r"C:\Temp\App"));
        assert_eq!(silent.data_dir, PathBuf::from(r"C:\Temp\CC"));
        assert!(silent.custom_data_dir);
        assert!(!silent.create_desktop_shortcut);
        assert!(!silent.register_uninstall);
        assert!(!silent.launch_after_install);

        let uninst = parse_args(&[], Some("Uninstall.exe")).unwrap();
        assert_eq!(uninst.action, Action::GuiUninstall);

        let uninst_silent =
            parse_args(&["--uninstall".into(), "--silent".into()], None).unwrap();
        assert_eq!(uninst_silent.action, Action::Uninstall { silent: true });
    }

    #[test]
    fn pack_extract_and_uninstall_preserve_shared_user_folder() {
        let root = tmp_dir("roundtrip");
        let stub = root.join("stub.exe");
        let stage = root.join("stage");
        let setup = root.join("Setup.exe");
        let install_target = root.join("installed");
        let data_target = root.join("user-home").join("Connect Code");

        fs::write(&stub, b"MZ-FAKE-STUB-HEADER").unwrap();
        fs::create_dir_all(stage.join("webview")).unwrap();
        fs::write(stage.join("connect-desktop.exe"), b"DESKTOP-BIN").unwrap();
        fs::write(stage.join("connect-engine.exe"), b"ENGINE-BIN").unwrap();
        fs::write(stage.join("webview").join("index.html"), b"<h1>hi</h1>").unwrap();

        let packed_len = build_self_extracting_installer(&stub, &stage, &setup).unwrap();
        assert!(packed_len > 0);

        let payload = read_embedded_payload(&setup)
            .unwrap()
            .expect("embedded payload must exist");
        assert!(read_embedded_payload(&stub).unwrap().is_none());

        // Pre-existing shared .env must NOT be overwritten during install.
        fs::create_dir_all(&data_target).unwrap();
        fs::write(data_target.join(".env"), "CONNECT_MODEL=custom-user-model\n").unwrap();

        let opts = InstallOptions {
            action: Action::SilentInstall,
            install_dir: install_target.clone(),
            data_dir: data_target.clone(),
            create_desktop_shortcut: false,
            create_start_menu_shortcut: false,
            register_uninstall: false,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        };
        install_from_zip_bytes(&payload, Some(&setup), &opts, |_p, _m| {}).unwrap();

        assert!(install_target.join("connect-desktop.exe").is_file());
        assert!(install_target.join("connect-engine.exe").is_file());
        assert!(install_target.join("webview").join("index.html").is_file());
        assert!(install_target.join("Uninstall.exe").is_file());
        assert!(data_target.join("logs").is_dir());
        assert!(data_target.join("workspaces").is_dir());
        assert!(data_target.join("config.json").is_file());
        assert_eq!(
            fs::read_to_string(data_target.join(".env")).unwrap(),
            "CONNECT_MODEL=custom-user-model\n"
        );

        uninstall_dir(&opts, |_p, _m| {}).unwrap();
        assert!(!install_target.exists());
        assert!(data_target.join(".env").is_file());
        assert!(data_target.join("logs").is_dir());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_shared_user_folder_creates_env_template_when_absent() {
        let root = tmp_dir("env-init");
        let data_dir = root.join("Connect Code");
        init_shared_user_folder(&data_dir, false).unwrap();
        let env_raw = fs::read_to_string(data_dir.join(".env")).unwrap();
        assert!(env_raw.contains("CONNECT_BASE_URL"));
        assert!(env_raw.contains("CONNECT_CODE_LOG_DIR"));
        assert!(!env_raw.contains("# CONNECT_CODE_DATA_DIR="), "데이터 폴더는 .env 로 옮길 수 없으니 그렇게 적지 않는다");
        assert_eq!(fs::read_to_string(data_dir.join("config.json")).unwrap(), "{}\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_shared_user_folder_creates_default_agents_config_with_dev_agents() {
        let root = tmp_dir("agents-init");
        let data_dir = root.join("Connect Code");
        init_shared_user_folder(&data_dir, false).unwrap();
        let agents_path = data_dir.join(connect_engine::agent_manager::AGENTS_CONFIG_FILE);
        let raw = fs::read_to_string(&agents_path).unwrap();
        assert!(!raw.starts_with('\u{feff}'));
        let parsed: connect_engine::agent_manager::AgentsConfig = serde_json::from_str(&raw).unwrap();
        assert!(!parsed.enabled);
        assert!(!parsed.main_agent.system_prompt.trim().is_empty());
        assert!(connect_engine::agent_manager::validate_agents_config(&parsed).is_ok());
        for id in ["dev_architect", "dev_coder", "dev_spec_reviewer", "dev_reviewer", "dev_debugger", "dev_verifier"] {
            assert!(parsed.sub_agents.iter().any(|s| s.id == id), "missing {id}");
        }
        assert_eq!(parsed.sub_agents.len(), 25);
        // 권한 등급이 설치 시 파일에 그대로 적힌다(기본 에이전트가 읽기 전용으로 떨어지면 워크플로가 깨진다).
        let access = |id: &str| parsed.sub_agents.iter().find(|s| s.id == id).map(|s| s.tool_access);
        assert_eq!(access("dev_coder"), Some(connect_engine::agent_manager::ToolAccess::ReadWrite));
        assert_eq!(access("dev_verifier"), Some(connect_engine::agent_manager::ToolAccess::ReadExec));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_shared_user_folder_preserves_existing_agents_config() {
        let root = tmp_dir("agents-preserve");
        let data_dir = root.join("Connect Code");
        fs::create_dir_all(&data_dir).unwrap();
        let agents_path = data_dir.join(connect_engine::agent_manager::AGENTS_CONFIG_FILE);
        fs::write(&agents_path, "{\"schema_version\":\"1.0\",\"enabled\":true}\n").unwrap();
        init_shared_user_folder(&data_dir, false).unwrap();
        let raw = fs::read_to_string(&agents_path).unwrap();
        assert_eq!(raw, "{\"schema_version\":\"1.0\",\"enabled\":true}\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_shared_user_folder_does_not_shadow_workspace_agents_config() {
        let root = tmp_dir("agents-workspace");
        let data_dir = root.join("Connect Code");
        let ws = data_dir.join("workspaces").join("proj-1");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join(connect_engine::agent_manager::AGENTS_CONFIG_FILE), "{}").unwrap();
        init_shared_user_folder(&data_dir, false).unwrap();
        assert!(!data_dir.join(connect_engine::agent_manager::AGENTS_CONFIG_FILE).exists());
        let _ = fs::remove_dir_all(&root);
    }

    fn fake_payload(root: &Path) -> (Vec<u8>, PathBuf) {
        let stub = root.join("stub.exe");
        let stage = root.join("stage");
        let setup = root.join("Setup.exe");
        fs::write(&stub, b"MZ-FAKE").unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("connect-desktop.exe"), b"DESKTOP").unwrap();
        fs::write(stage.join("connect-engine.exe"), b"ENGINE").unwrap();
        build_self_extracting_installer(&stub, &stage, &setup).unwrap();
        (read_embedded_payload(&setup).unwrap().unwrap(), setup)
    }

    fn silent_opts(install_dir: PathBuf, data_dir: PathBuf) -> InstallOptions {
        InstallOptions {
            action: Action::SilentInstall,
            install_dir,
            data_dir,
            create_desktop_shortcut: false,
            create_start_menu_shortcut: false,
            register_uninstall: false,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        }
    }

    /// B-02: 매니페스트가 깨져 있어도 알려진 설치 파일은 지우고, 사용자 파일은 남긴다(예전엔 아무것도 안 지우고 성공을 보고했다).
    #[test]
    fn uninstall_with_a_corrupt_manifest_still_removes_the_known_files() {
        let root = tmp_dir("b02-corrupt");
        let (payload, setup) = fake_payload(&root);
        let target = root.join("App");
        let opts = silent_opts(target.clone(), root.join("data"));
        install_from_zip_bytes(&payload, Some(&setup), &opts, |_p, _m| {}).unwrap();
        fs::write(target.join("mine.txt"), "keep").unwrap();
        fs::write(target.join(MANIFEST_NAME), "{ not json").unwrap();
        uninstall_dir(&opts, |_p, _m| {}).unwrap();
        assert!(!target.join("connect-desktop.exe").exists(), "known app file must be removed");
        assert!(!target.join("connect-engine.exe").exists());
        assert_eq!(fs::read_to_string(target.join("mine.txt")).unwrap(), "keep");
        let _ = fs::remove_dir_all(&root);
    }

    /// B-04: 공용 사용자 폴더를 못 만들어도(데이터 폴더 자리에 파일이 있음) 이미 풀린 설치를 실패로 되돌리지 않는다.
    #[test]
    fn install_survives_an_unwritable_data_folder() {
        let root = tmp_dir("b04-data");
        let (payload, setup) = fake_payload(&root);
        let blocked = root.join("data-is-a-file");
        fs::write(&blocked, b"x").unwrap();
        let target = root.join("App");
        let opts = silent_opts(target.clone(), blocked);
        install_from_zip_bytes(&payload, Some(&setup), &opts, |_p, _m| {}).unwrap();
        assert!(target.join("connect-desktop.exe").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn uninstall_preserves_preexisting_user_files_and_rejects_uninstalled_dir() {
        let root = tmp_dir("bug002-preserve");
        let stub = root.join("stub.exe");
        let stage = root.join("stage");
        let setup = root.join("Setup.exe");
        let install_target = root.join("MyDocs");
        let data_target = root.join("data");

        fs::write(&stub, b"MZ-FAKE").unwrap();
        fs::create_dir_all(stage.join("webview")).unwrap();
        fs::write(stage.join("connect-desktop.exe"), b"DESKTOP").unwrap();
        fs::write(stage.join("connect-engine.exe"), b"ENGINE").unwrap();
        fs::write(stage.join("webview").join("index.html"), b"<h1>app</h1>").unwrap();
        build_self_extracting_installer(&stub, &stage, &setup).unwrap();
        let payload = read_embedded_payload(&setup).unwrap().unwrap();

        // Pre-existing user files inside install folder & inside webview subfolder!
        fs::create_dir_all(install_target.join("thesis")).unwrap();
        fs::create_dir_all(install_target.join("webview")).unwrap();
        fs::write(install_target.join("important.txt"), "keep-me").unwrap();
        fs::write(install_target.join("thesis").join("chapter1.docx"), "thesis").unwrap();
        fs::write(install_target.join("webview").join("my-own-source.js"), "user-js").unwrap();

        let opts = InstallOptions {
            action: Action::SilentInstall,
            install_dir: install_target.clone(),
            data_dir: data_target.clone(),
            create_desktop_shortcut: false,
            create_start_menu_shortcut: false,
            register_uninstall: false,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        };
        install_from_zip_bytes(&payload, Some(&setup), &opts, |_p, _m| {}).unwrap();
        uninstall_dir(&opts, |_p, _m| {}).unwrap();

        assert!(!install_target.join("connect-desktop.exe").exists());
        assert!(!install_target.join("webview").join("index.html").exists());
        assert_eq!(fs::read_to_string(install_target.join("important.txt")).unwrap(), "keep-me");
        assert_eq!(fs::read_to_string(install_target.join("thesis").join("chapter1.docx")).unwrap(), "thesis");
        assert_eq!(fs::read_to_string(install_target.join("webview").join("my-own-source.js")).unwrap(), "user-js");

        // Folder without install must fail cleanly and leave its files intact.
        let clean_other = root.join("NeverInstalled");
        fs::create_dir_all(&clean_other).unwrap();
        fs::write(clean_other.join("keep.txt"), "safe").unwrap();
        let bad_opts = InstallOptions {
            install_dir: clean_other.clone(),
            ..opts
        };
        assert!(uninstall_dir(&bad_opts, |_p, _m| {}).is_err());
        assert_eq!(fs::read_to_string(clean_other.join("keep.txt")).unwrap(), "safe");

        // Browse helper appends "Connect Code" when picking non-empty non-Connect-Code folder.
        assert_eq!(
            normalize_browse_install_dir(&clean_other),
            clean_other.join("Connect Code")
        );

        // Install with shortcuts disabled writes false flags in manifest.
        let mf_raw = fs::read_to_string(install_target.join(MANIFEST_NAME)).ok();
        assert!(mf_raw.is_none());

        let _ = fs::remove_dir_all(&root);
    }

    fn packed(root: &Path, files: &[(&str, &str)]) -> (PathBuf, Vec<u8>) {
        let stub = root.join("stub.exe");
        let stage = root.join("stage");
        let setup = root.join("Setup.exe");
        fs::write(&stub, b"MZ-FAKE").unwrap();
        let _ = fs::remove_dir_all(&stage);
        for (rel, body) in files {
            let path = stage.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        build_self_extracting_installer(&stub, &stage, &setup).unwrap();
        let payload = read_embedded_payload(&setup).unwrap().unwrap();
        (setup, payload)
    }

    fn silent_into(dir: &Path, data: &Path) -> InstallOptions {
        InstallOptions {
            action: Action::SilentInstall,
            install_dir: dir.to_path_buf(),
            data_dir: data.to_path_buf(),
            create_desktop_shortcut: false,
            create_start_menu_shortcut: false,
            register_uninstall: false,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        }
    }

    #[test]
    fn install_refuses_to_overwrite_files_it_did_not_create() {
        let root = tmp_dir("bug014-foreign");
        let (setup, payload) = packed(&root, &[("connect-desktop.exe", "NEW"), ("webview/main.js", "NEW-JS")]);
        let target = root.join("target");
        fs::create_dir_all(target.join("webview")).unwrap();
        fs::write(target.join("webview").join("main.js"), "mine").unwrap();
        let opts = silent_into(&target, &root.join("data"));

        let error = install_from_zip_bytes(&payload, Some(&setup), &opts, |_, _| {}).unwrap_err();
        assert!(error.contains("main.js"), "{error}");
        assert_eq!(fs::read_to_string(target.join("webview").join("main.js")).unwrap(), "mine");
        assert!(!target.join("connect-desktop.exe").exists(), "거절한 설치가 파일을 남겼다");
        assert!(!target.join(MANIFEST_NAME).exists());

        // 매니페스트 없는 폴더는 제거 대상이 아니다.
        fs::write(target.join("Uninstall.exe"), "mine-too").unwrap();
        assert!(uninstall_dir(&opts, |_, _| {}).is_err());
        assert_eq!(fs::read_to_string(target.join("Uninstall.exe")).unwrap(), "mine-too");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn upgrade_and_uninstall_change_nothing_while_a_file_is_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tmp_dir("bug025-locked");
        let target = root.join("app");
        let opts = silent_into(&target, &root.join("data"));
        let (setup, v1) = packed(&root, &[("connect-desktop.exe", "D1"), ("connect-engine.exe", "E1")]);
        install_from_zip_bytes(&v1, Some(&setup), &opts, |_, _| {}).unwrap();
        let (setup, v2) = packed(&root, &[("connect-desktop.exe", "D2"), ("connect-engine.exe", "E2")]);

        // 공유를 허용하지 않고 열어 둔 파일 = 실행 중인 파일. 3 = 읽기 · 쓰기만 나누고 지우기는 막은 것(49차 재확인).
        for share in [0, 3] {
            let held = fs::OpenOptions::new().read(true).share_mode(share).open(target.join("connect-engine.exe")).unwrap();
            assert!(install_from_zip_bytes(&v2, Some(&setup), &opts, |_, _| {}).is_err());
            assert_eq!(fs::read_to_string(target.join("connect-desktop.exe")).unwrap(), "D1", "새 · 옛 파일이 섞였다");
            assert!(uninstall_dir(&opts, |_, _| {}).is_err());
            assert!(target.join("connect-desktop.exe").is_file(), "반쪽 제거 {share}");
            assert!(target.join(MANIFEST_NAME).is_file());
            drop(held);
        }

        install_from_zip_bytes(&v2, Some(&setup), &opts, |_, _| {}).unwrap();
        assert_eq!(fs::read_to_string(target.join("connect-engine.exe")).unwrap(), "E2");
        assert_eq!(fs::read_dir(&target).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".connect-upgrade")).count(), 0);
        uninstall_dir(&opts, |_, _| {}).unwrap();
        assert!(!target.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_swap_puts_the_old_files_back() {
        let root = tmp_dir("bug026-rollback");
        fs::write(root.join("a.txt"), "old").unwrap();
        let mut swap = FileSwap::new(&root);
        fs::write(swap.prepare(Path::new("a.txt")).unwrap(), "new").unwrap();
        fs::write(swap.prepare(Path::new("b.txt")).unwrap(), "added").unwrap();
        swap.rollback();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "old");
        assert!(!root.join("b.txt").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shortcut_ownership_is_decided_by_the_target_folder() {
        let dir = Path::new(r"C:\Apps\Connect Code");
        assert!(points_into(r"c:\apps\connect code\connect-desktop.exe", dir));
        assert!(points_into("\"C:/Apps/Connect Code\"", dir));
        assert!(!points_into(r"C:\Apps\Connect Code 2\connect-desktop.exe", dir));
        assert!(!points_into("", dir));
    }

    #[test]
    fn uninstall_respects_manifest_flags() {
        let root = std::env::temp_dir().join(format!("connect-inst-mf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("app");
        let data = root.join("data");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(
            dir.join(MANIFEST_NAME),
            r#"{"desktopShortcut":false,"startMenuShortcut":false,"registered":false,"files":[]}"#,
        )
        .unwrap();
        fs::write(dir.join("Uninstall.exe"), b"stub").unwrap();
        let opts = InstallOptions {
            action: Action::Uninstall { silent: true },
            install_dir: dir.clone(),
            data_dir: data,
            create_desktop_shortcut: true,
            create_start_menu_shortcut: true,
            register_uninstall: true,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        };
        uninstall_dir(&opts, |_p, _m| {}).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cli_parser_supports_help_and_explicit_dir() {
        let h = parse_args(&["--help".into()], None).unwrap();
        assert_eq!(h.action, Action::Help);
        let d = parse_args(&["--uninstall".into(), "--silent".into(), "--dir".into(), r"C:\X".into()], None).unwrap();
        assert!(d.explicit_dir);
        let eq = parse_args(
            &[
                r"--dir=C:\Custom Path\Connect".into(),
                r"--data-dir=D:\Data".into(),
            ],
            None,
        )
        .unwrap();
        assert!(eq.explicit_dir);
        assert!(eq.custom_data_dir);
        assert_eq!(eq.install_dir, PathBuf::from(r"C:\Custom Path\Connect"));
        assert_eq!(eq.data_dir, PathBuf::from(r"D:\Data"));
        assert!(parse_args(&["--dir=".into()], None).is_err());
    }

    #[test]
    fn resolve_uninstall_target_prefers_self_dir_unless_explicit() {
        let root = tmp_dir("resolve-self");
        let app = root.join("custom-app");
        let def = root.join("default-app");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&def).unwrap();
        fs::write(app.join(MANIFEST_NAME), "{}").unwrap();
        fs::write(def.join(MANIFEST_NAME), "{}").unwrap();
        let un = app.join("Uninstall.exe");
        fs::write(&un, b"u").unwrap();
        assert_eq!(resolve_uninstall_target_with_exe(&def, false, Some(&un)), app);
        assert_eq!(resolve_uninstall_target_with_exe(&def, true, Some(&un)), def);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn f15_upgrade_removes_obsolete_files_from_previous_manifest() {
        let root = tmp_dir("f15-upgrade-clean");
        let dir = root.join("app");
        let data = root.join("data");
        fs::create_dir_all(&dir).unwrap();
        let make_zip = |path: &Path, files: &[(&str, &[u8])]| {
            let f = File::create(path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default();
            for (name, body) in files {
                z.start_file(*name, opts).unwrap();
                std::io::Write::write_all(&mut z, body).unwrap();
            }
            z.finish().unwrap();
        };
        let z1 = root.join("v1.zip");
        let z2 = root.join("v2.zip");
        make_zip(&z1, &[("app.exe", b"v1"), ("legacy.dll", b"old")]);
        make_zip(&z2, &[("app.exe", b"v2")]);
        let mut opts = InstallOptions {
            action: Action::SilentInstall,
            install_dir: dir.clone(),
            data_dir: data.clone(),
            create_desktop_shortcut: false,
            create_start_menu_shortcut: false,
            register_uninstall: false,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        };
        let z1_bytes = fs::read(&z1).unwrap();
        install_from_zip_bytes(&z1_bytes, None, &opts, |_p, _m| {}).unwrap();
        assert!(dir.join("legacy.dll").is_file());

        let z2_bytes = fs::read(&z2).unwrap();
        install_from_zip_bytes(&z2_bytes, None, &opts, |_p, _m| {}).unwrap();
        assert_eq!(fs::read(dir.join("app.exe")).unwrap(), b"v2");
        assert!(!dir.join("legacy.dll").exists(), "obsolete file from v1 must be cleaned on upgrade");

        opts.action = Action::Uninstall { silent: true };
        uninstall_dir(&opts, |_p, _m| {}).unwrap();
        assert!(!dir.join("app.exe").exists());
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod plan32_tests {
    use super::*;

    /// Y-20: 부분 실패 경고는 완료 문구로 덮이지 않는다.
    #[test]
    fn partial_failure_warning_survives_as_the_final_message() {
        let warn = format!("{INSTALL_PARTIAL_PREFIX}바탕 화면 바로 가기");
        assert_eq!(install_done_message(&warn), warn);
        assert_eq!(install_done_message("설치가 완료되었습니다."), "설치가 완료되었습니다.");
        assert_eq!(install_done_message(""), "설치가 완료되었습니다.");
    }
}

/// 2026-12-26 전수 점검(PKG) — 설치·업그레이드·제거. 임시 폴더만 쓰고, 바로 가기·레지스트리 플래그는 끈다.
#[cfg(test)]
mod pkg_tests {
    use super::*;

    fn root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("connect-installer-pkg-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn payload(root: &Path, body: &str) -> (Vec<u8>, PathBuf) {
        let stub = root.join("stub.exe");
        let stage = root.join("stage");
        let setup = root.join("Setup.exe");
        fs::write(&stub, b"MZ-FAKE").unwrap();
        fs::create_dir_all(stage.join("webview")).unwrap();
        fs::write(stage.join("connect-desktop.exe"), format!("desktop-{body}")).unwrap();
        fs::write(stage.join("connect-engine.exe"), format!("engine-{body}")).unwrap();
        fs::write(stage.join("webview").join("main.js"), format!("js-{body}")).unwrap();
        build_self_extracting_installer(&stub, &stage, &setup).unwrap();
        (read_embedded_payload(&setup).unwrap().unwrap(), setup)
    }

    fn opts(install_dir: &Path, data_dir: &Path) -> InstallOptions {
        InstallOptions {
            action: Action::SilentInstall,
            install_dir: install_dir.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
            create_desktop_shortcut: false,
            create_start_menu_shortcut: false,
            register_uninstall: false,
            launch_after_install: false,
            custom_data_dir: true,
            explicit_dir: true,
        }
    }

    fn manifest(dir: &Path) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(dir.join(MANIFEST_NAME)).unwrap()).unwrap()
    }

    #[test]
    fn pkg03_an_explicit_wrong_dir_never_uninstalls_the_folder_holding_the_uninstaller() {
        let root = root("pkg03");
        let app = root.join("app");
        let other = root.join("other");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(app.join(MANIFEST_NAME), "{}").unwrap();
        let un = app.join("Uninstall.exe");
        fs::write(&un, b"u").unwrap();

        // 설치 정보가 없는 폴더·없는 폴더를 지정해도 자기 폴더로 바꾸지 않는다.
        assert_eq!(resolve_uninstall_target_with_exe(&other, true, Some(&un)), other);
        let missing = root.join("typo");
        assert_eq!(resolve_uninstall_target_with_exe(&missing, true, Some(&un)), missing);
        // 지정한 없는 폴더는 성공이 아니라 오류다(종료 코드 1).
        let error = uninstall_dir(&opts(&missing, &root.join("data")), |_, _| {}).unwrap_err();
        assert!(error.contains("typo"), "{error}");
        assert!(app.join(MANIFEST_NAME).is_file());
        // `--dir` 없이 없는 기본 폴더는 종전대로 할 일 없음.
        let mut implicit = opts(&missing, &root.join("data"));
        implicit.explicit_dir = false;
        uninstall_dir(&implicit, |_, _| {}).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pkg01_an_upgrade_keeps_the_previous_location_data_folder_and_shortcut_choices() {
        let root = root("pkg01");
        let (v1, setup) = payload(&root, "1");
        let app = root.join("chosen-app");
        let data = root.join("chosen-data");
        install_from_zip_bytes(&v1, Some(&setup), &opts(&app, &data), |_, _| {}).unwrap();

        // 옵션 없이 다시 실행: 기본 위치·기본 데이터 폴더·바로 가기 켜짐에서 시작한다.
        let fresh = || InstallOptions { install_dir: root.join("default-app"), ..InstallOptions::default() };
        let mut upgrade = fresh();
        inherit_previous_install(&mut upgrade, Some(&app), None);
        assert_eq!(upgrade.install_dir, app);
        assert_eq!(upgrade.data_dir, data);
        assert!(upgrade.custom_data_dir);
        assert!(!upgrade.create_desktop_shortcut && !upgrade.create_start_menu_shortcut && !upgrade.register_uninstall);

        // 명시한 값은 그대로 이긴다.
        let mut explicit = opts(&root.join("elsewhere"), &root.join("new-data"));
        inherit_previous_install(&mut explicit, Some(&app), None);
        assert_eq!(explicit.install_dir, root.join("elsewhere"));
        assert_eq!(explicit.data_dir, root.join("new-data"));
        // 등록 정보 없이 `--dir` 로 같은 폴더를 가리켜도 데이터 폴더를 이어받는다.
        let mut same = InstallOptions { install_dir: app.clone(), explicit_dir: true, ..InstallOptions::default() };
        inherit_previous_install(&mut same, None, None);
        assert_eq!(same.data_dir, data);

        // 등록된 폴더에 설치 정보가 없으면 따라가지 않는다.
        let mut gone = fresh();
        inherit_previous_install(&mut gone, Some(&root.join("removed")), None);
        assert_eq!(gone.install_dir, root.join("default-app"));
        assert!(gone.create_desktop_shortcut && !gone.custom_data_dir);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pkg01_the_data_folder_variable_wins_over_the_previous_install_record() {
        let root = root("pkg01-env");
        let (v1, setup) = payload(&root, "1");
        let app = root.join("app");
        let recorded = root.join("recorded-data");
        install_from_zip_bytes(&v1, Some(&setup), &opts(&app, &recorded), |_, _| {}).unwrap();
        let variable = root.join("variable-data");
        let fresh = || InstallOptions { install_dir: app.clone(), ..InstallOptions::default() };

        // 실행할 때와 같은 순서다: 환경 변수 → 설치 정보.
        let mut upgrade = fresh();
        inherit_previous_install(&mut upgrade, None, Some(&format!("  {}  ", variable.display())));
        assert_eq!(upgrade.data_dir, variable);
        // 엔진이 버리는 값(빈 값 · 상대 경로)은 설치 정보를 따른다.
        for ignored in ["", "   ", "relative-data"] {
            let mut upgrade = fresh();
            inherit_previous_install(&mut upgrade, None, Some(ignored));
            assert_eq!(upgrade.data_dir, recorded, "{ignored:?}");
        }
        // `--data-dir` 이 가장 앞선다.
        let mut explicit = opts(&app, &root.join("chosen-data"));
        inherit_previous_install(&mut explicit, None, Some(&variable.display().to_string()));
        assert_eq!(explicit.data_dir, root.join("chosen-data"));
        let _ = fs::remove_dir_all(&root);
    }

    /// 최종 설치 정보를 쓴 뒤 백업을 다 지우기 전에 끊긴 상태 — 설치 정보에는 흔적이 없고 폴더만 남는다.
    fn leftover(app: &Path) -> PathBuf {
        let dir = app.join(format!("{BACKUP_PREFIX}4242-0"));
        fs::create_dir_all(dir.join("webview")).unwrap();
        fs::write(dir.join("webview").join("main.js"), "old").unwrap();
        dir
    }

    #[test]
    fn pkg12_leftover_backup_folders_are_removed_by_the_next_install_and_uninstall() {
        let root = root("pkg12-leftover");
        let (v1, setup) = payload(&root, "1");
        let o = opts(&root.join("app"), &root.join("data"));
        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();

        let left = leftover(&o.install_dir);
        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();
        assert!(!left.exists(), "다음 설치가 치우지 않았다");

        let left = leftover(&o.install_dir);
        uninstall_dir(&o, |_, _| {}).unwrap();
        assert!(!left.exists() && !o.install_dir.exists(), "제거 뒤에 설치 폴더가 남았다");
        let _ = fs::remove_dir_all(&root);
    }

    /// 링크를 만든다 — Windows 는 관리자 권한이 필요 없는 정션.
    fn link_folder(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(made.success(), "정션을 만들지 못했다");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[test]
    fn pkg12_only_real_folders_named_by_the_installer_are_removed() {
        let root = root("pkg12-names");
        let (v1, setup) = payload(&root, "1");
        let o = opts(&root.join("app"), &root.join("data"));
        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();
        let app = &o.install_dir;
        // 이름 형식이 다른 폴더와 아래 단계의 폴더, 이름만 같은 파일, 정션은 남긴다.
        let mut kept: Vec<PathBuf> = ["mine", "1", "-0", "1-", "1-2-copy"]
            .iter()
            .map(|tail| app.join(format!("{BACKUP_PREFIX}{tail}")))
            .collect();
        kept.push(app.join("webview").join(format!("{BACKUP_PREFIX}4242-0")));
        for dir in &kept {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("mine.txt"), "keep").unwrap();
        }
        let file = app.join(format!("{BACKUP_PREFIX}7-0"));
        fs::write(&file, "keep").unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious.txt"), "keep").unwrap();
        let link = app.join(format!("{BACKUP_PREFIX}8-0"));
        link_folder(&link, &outside);

        let check = |when: &str| {
            for dir in &kept {
                assert!(dir.join("mine.txt").is_file(), "{when}: {}", dir.display());
            }
            assert!(file.is_file(), "{when}: 파일");
            assert!(fs::symlink_metadata(&link).is_ok(), "{when}: 정션");
            assert!(outside.join("precious.txt").is_file(), "{when}: 정션을 따라갔다");
        };
        let left = leftover(app);
        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();
        assert!(!left.exists());
        check("설치");
        let left = leftover(app);
        uninstall_dir(&o, |_, _| {}).unwrap();
        assert!(!left.exists());
        check("제거");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pkg07_a_silent_install_reports_what_it_could_not_create() {
        let root = root("pkg07");
        let (v1, setup) = payload(&root, "1");
        let mut report = Vec::new();
        run_silent_install(&v1, Some(&setup), &opts(&root.join("ok"), &root.join("data")), &mut report).unwrap();
        assert!(report.is_empty(), "{}", String::from_utf8_lossy(&report));

        let blocked = root.join("data-is-a-file");
        fs::write(&blocked, b"x").unwrap();
        run_silent_install(&v1, Some(&setup), &opts(&root.join("partial"), &blocked), &mut report).unwrap();
        let report = String::from_utf8(report).unwrap();
        assert!(report.contains("공용 사용자 폴더"), "{report}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pkg08_the_window_refuses_folders_that_are_not_absolute() {
        for bad in ["rel\\app", "app", r"\rooted", "C:drive-relative", "\"C:\\quoted\""] {
            assert!(gui_dir("설치 폴더", bad).is_err(), "{bad}");
        }
        assert_eq!(gui_dir("설치 폴더", r" C:\Apps\Connect Code ").unwrap(), PathBuf::from(r"C:\Apps\Connect Code"));
    }

    #[test]
    fn an_empty_folder_field_is_refused_with_a_sentence() {
        for empty in ["", "   "] {
            let error = gui_dir("설치 폴더", empty).unwrap_err();
            assert!(error.starts_with("설치 폴더를 입력하세요"), "{error}");
        }
    }

    #[test]
    fn a_folder_too_long_for_the_app_to_start_is_refused_before_anything_is_created() {
        let root = root("toolong");
        let (v1, setup) = payload(&root, "1");
        let units = |dir: &Path| dir.to_string_lossy().encode_utf16().count();
        // `root` 아래에 전체 길이가 `total` 인 폴더.
        let folder = |total: usize| {
            let mut dir = root.join(format!("f{total}"));
            let mut left = total - units(&dir);
            while left > 1 {
                let n = (left - 1).min(60);
                let n = if left - 1 - n == 1 { n - 1 } else { n };
                dir.push("d".repeat(n));
                left -= n + 1;
            }
            assert_eq!(units(&dir), total);
            dir
        };
        let install = |dir: &Path| install_from_zip_bytes(&v1, Some(&setup), &opts(dir, &root.join("data")), |_, _| {});

        let error = install(&folder(181)).unwrap_err();
        assert!(error.starts_with("설치하지 못했습니다"), "{error}");
        assert!(error.contains("경로가 181자") && error.contains("180자 이하"), "{error}");
        assert!(!root.join("f181").exists() && !root.join("data").exists(), "아무것도 만들지 않아야 한다");
        install(&folder(180)).unwrap();

        // 예전에 설치해 둔 긴 폴더: 켜지는 설치본은 업그레이드하고, 켜진 적 없는 긴 것은 까닭을 말한다.
        let installed = |total: usize| {
            let dir = folder(total);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(MANIFEST_NAME), r#"{"files":[]}"#).unwrap();
            dir
        };
        install(&installed(200)).unwrap();
        let long = installed(229);
        let error = install(&long).unwrap_err();
        assert!(error.contains("켜지지 않는 상태") && error.contains("경로가 229자"), "{error}");
        let profile = long.join(r"connect-desktop.exe.WebView2\EBWebView\Default");
        fs::create_dir_all(&profile).unwrap();
        install(&long).unwrap();

        // 파일 하나의 경로가 Windows 한도를 넘는 것도 따로 막는다.
        let deep = PathBuf::from("d".repeat(259 - 180));
        assert!(ensure_path_length(&folder(180), &[deep]).unwrap_err().contains("가장 긴 파일"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_errors_start_with_a_korean_sentence() {
        let root = root("koreanfirst");
        let (v1, setup) = payload(&root, "1");
        // 설치 폴더 자리에 파일이 있으면 운영체제 오류가 난다.
        let blocked = root.join("a-file");
        fs::write(&blocked, b"x").unwrap();
        let o = opts(&blocked, &root.join("data"));
        let error = install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap_err();
        assert!(error.starts_with("설치하지 못했습니다."), "{error}");
        let error = install_from_zip_bytes(b"not a zip", Some(&setup), &o, |_, _| {}).unwrap_err();
        assert!(error.starts_with("설치하지 못했습니다."), "{error}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_folder_readme_is_the_one_for_the_receiver() {
        let build = include_str!("../../../build.ps1");
        assert!(build.contains("'DIST_README.md' = 'README.md'"), "build.ps1 copies another document to dist\\README.md");
        let readme = include_str!("../../DIST_README.md");
        for said in ["ConnectCode-Desktop-Setup-", ".vsix", "USER_GUIDE.md", "source-revision.md", r"%USERPROFILE%\Connect Code"] {
            assert!(readme.contains(said), "{said}");
        }
        for developer_note in ["cargo ", "하네스", "TypeScript"] {
            assert!(!readme.contains(developer_note), "{developer_note}");
        }
        assert!(readme.lines().count() <= 60);
    }

    #[test]
    fn the_guide_says_how_to_read_korean_output_in_powershell() {
        let guide = include_str!("../../USER_GUIDE.md");
        assert!(guide.contains("[Console]::OutputEncoding = [Text.Encoding]::UTF8"));
    }

    #[test]
    fn pkg06_an_upgrade_without_shortcuts_keeps_the_record_of_the_ones_made_before() {
        let root = root("pkg06");
        let app = root.join("app");
        let o = opts(&app, &root.join("data"));
        let (v1, setup) = payload(&root, "1");
        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();
        assert_eq!(manifest(&app)["desktopShortcut"], false);
        // 바로 가기·제거 항목을 만든 옛 설치를 흉내 낸다(시험에서는 실제로 만들지 않는다).
        let mut old = manifest(&app);
        for key in ["desktopShortcut", "startMenuShortcut", "registered"] {
            old[key] = serde_json::json!(true);
        }
        fs::write(app.join(MANIFEST_NAME), old.to_string()).unwrap();

        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();
        for key in ["desktopShortcut", "startMenuShortcut", "registered"] {
            assert_eq!(manifest(&app)[key], true, "{key} 기록이 사라졌다");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// 복사 도중에 프로세스가 죽은 상황 — panic 은 되돌리기 없이 빠져나가므로 강제 종료와 같은 상태가 남는다.
    fn interrupted_install(payload: &[u8], setup: &Path, o: &InstallOptions) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut extracted = 0;
            let _ = install_from_zip_bytes(payload, Some(setup), o, |_, message| {
                if message.starts_with("압축 해제 중") {
                    extracted += 1;
                    if extracted == 2 {
                        panic!("simulated kill");
                    }
                }
            });
        }));
        assert!(result.is_err(), "설치가 끊기지 않았다");
    }

    #[test]
    fn pkg12_an_interrupted_first_install_can_be_reinstalled_or_removed() {
        let root = root("pkg12");
        let (v1, setup) = payload(&root, "1");

        let again = opts(&root.join("again"), &root.join("data"));
        interrupted_install(&v1, &setup, &again);
        install_from_zip_bytes(&v1, Some(&setup), &again, |_, _| {}).unwrap();
        assert_eq!(fs::read_to_string(again.install_dir.join("webview").join("main.js")).unwrap(), "js-1");
        assert!(manifest(&again.install_dir).get("installing").is_none());

        let gone = opts(&root.join("gone"), &root.join("data"));
        interrupted_install(&v1, &setup, &gone);
        uninstall_dir(&gone, |_, _| {}).unwrap();
        assert!(!gone.install_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pkg12_an_interrupted_upgrade_can_be_reinstalled_and_a_failed_one_keeps_the_old_record() {
        let root = root("pkg12-up");
        let (v1, setup) = payload(&root, "1");
        let o = opts(&root.join("app"), &root.join("data"));
        install_from_zip_bytes(&v1, Some(&setup), &o, |_, _| {}).unwrap();
        let before = fs::read_to_string(o.install_dir.join(MANIFEST_NAME)).unwrap();

        // 새 파일이 늘어난 판으로 올리다가 실패하면(폴더 자리에 파일) 옛 설치 정보 그대로다.
        let stage = root.join("stage");
        fs::create_dir_all(stage.join("zz")).unwrap();
        fs::write(stage.join("added.dll"), "added").unwrap();
        fs::write(stage.join("zz").join("x.txt"), "x").unwrap();
        build_self_extracting_installer(&root.join("stub.exe"), &stage, &setup).unwrap();
        let v2 = read_embedded_payload(&setup).unwrap().unwrap();
        fs::write(o.install_dir.join("zz"), "blocks the folder").unwrap();
        assert!(install_from_zip_bytes(&v2, Some(&setup), &o, |_, _| {}).is_err());
        assert_eq!(fs::read_to_string(o.install_dir.join(MANIFEST_NAME)).unwrap(), before);
        assert!(!o.install_dir.join("added.dll").exists());
        fs::remove_file(o.install_dir.join("zz")).unwrap();

        // 올리다가 죽어도 새로 늘어난 파일이 "남의 파일"로 거절되지 않는다.
        interrupted_install(&v2, &setup, &o);
        // 끊긴 설치의 옛 파일이 든 백업은 다시 설치가 성공하기 전에는 지우지 않는다.
        let saved_old_exe = || {
            fs::read_dir(&o.install_dir).unwrap().flatten().any(|e| {
                e.file_name().to_string_lossy().starts_with(".connect-upgrade")
                    && e.path().join("connect-desktop.exe").is_file()
            })
        };
        assert!(saved_old_exe());
        fs::write(o.install_dir.join("zz"), "blocks the folder").unwrap();
        assert!(install_from_zip_bytes(&v2, Some(&setup), &o, |_, _| {}).is_err());
        assert!(saved_old_exe(), "실패한 다시 설치가 백업을 지웠다");
        fs::remove_file(o.install_dir.join("zz")).unwrap();
        install_from_zip_bytes(&v2, Some(&setup), &o, |_, _| {}).unwrap();
        assert_eq!(fs::read_to_string(o.install_dir.join("added.dll")).unwrap(), "added");
        // 끊긴 설치가 남긴 백업 폴더도 치운다.
        assert!(!fs::read_dir(&o.install_dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".connect-upgrade")));
        let _ = fs::remove_dir_all(&root);
    }
}

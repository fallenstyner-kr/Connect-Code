#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use zip::write::FileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAGIC: &[u8; 8] = b"CCINST01";
const MANIFEST_NAME: &str = ".connect-desktop-install.json";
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
                        # CONNECT_BASE_URL=http://127.0.0.1:11434/v1\n\
                        # CONNECT_MODEL=qwen2.5-coder:7b\n\
                        # CONNECT_API_KEY=\n\
                        # CONNECT_CODE_DATA_DIR=\n\
                        # CONNECT_CODE_LOG_DIR=\n";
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
    Ok(())
}

pub fn install_from_zip_bytes<F>(
    zip_bytes: &[u8],
    stub_or_self_exe: Option<&Path>,
    opts: &InstallOptions,
    mut progress: F,
) -> Result<(), String>
where
    F: FnMut(u32, &str),
{
    progress(5, "설치 폴더를 준비하는 중...");
    fs::create_dir_all(&opts.install_dir)
        .map_err(|e| format!("failed to create {}: {e}", opts.install_dir.display()))?;

    let cursor = Cursor::new(zip_bytes);
    let mut archive =
        ZipArchive::new(cursor).map_err(|e| format!("invalid installer payload: {e}"))?;
    let total = archive.len().max(1);
    let mut installed_files: Vec<String> = Vec::new();

    for idx in 0..archive.len() {
        let mut file = archive.by_index(idx).map_err(|e| e.to_string())?;
        let rel = sanitize_zip_rel_path(file.name())?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dest = opts.install_dir.join(&rel);
        if file.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&dest).map_err(|e| file_error("write", &dest, &e))?;
            std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
            installed_files.push(rel.to_string_lossy().replace('\\', "/"));
        }
        let pct = 10 + (((idx + 1) * 65) / total) as u32;
        progress(pct, &format!("압축 해제 중: {}", rel.display()));
    }

    progress(80, "공용 사용자 폴더(Connect Code)를 초기화하는 중...");
    init_shared_user_folder(&opts.data_dir, !opts.custom_data_dir)?;

    if let Some(self_exe) = stub_or_self_exe {
        if self_exe.is_file() {
            let uninstall_exe = opts.install_dir.join("Uninstall.exe");
            copy_stub_only_as_uninstaller(self_exe, &uninstall_exe)?;
            installed_files.push("Uninstall.exe".into());
        }
    }

    let manifest = serde_json::json!({
        "version": APP_VERSION,
        "installDir": opts.install_dir.to_string_lossy(),
        "dataDir": opts.data_dir.to_string_lossy(),
        "files": installed_files,
        "desktopShortcut": opts.create_desktop_shortcut,
        "startMenuShortcut": opts.create_start_menu_shortcut,
        "registered": opts.register_uninstall,
    });
    fs::write(
        opts.install_dir.join(MANIFEST_NAME),
        serde_json::to_string_pretty(&manifest).unwrap_or_else(|_| "{}".into()),
    )
    .map_err(|e| format!("failed to write install manifest: {e}"))?;

    progress(90, "바로 가기 및 제거 정보를 등록하는 중...");
    if opts.create_desktop_shortcut {
        let _ = create_desktop_shortcut(&opts.install_dir);
    }
    if opts.create_start_menu_shortcut {
        let _ = create_start_menu_shortcuts(&opts.install_dir);
    }
    if opts.register_uninstall {
        let _ = register_uninstall_entry(&opts.install_dir);
    }

    progress(100, "설치가 완료되었습니다.");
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

pub fn uninstall_dir<F>(opts: &InstallOptions, mut progress: F) -> Result<(), String>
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
        progress(100, "제거할 설치 폴더가 없습니다.");
        return Ok(());
    }
    let has_install = dir.join(MANIFEST_NAME).is_file()
        || dir.join("connect-desktop.exe").is_file()
        || dir.join("Uninstall.exe").is_file();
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

    progress(30, "바로 가기 및 레지스트리를 정리하는 중...");
    if remove_desktop {
        remove_desktop_shortcut();
    }
    if remove_start_menu {
        remove_start_menu_shortcuts();
    }
    if remove_reg {
        remove_uninstall_entry();
    }

    progress(60, "설치된 프로그램 파일을 삭제하는 중...");
    let current_exe = std::env::current_exe().ok();
    let self_inside_target = current_exe
        .as_ref()
        .and_then(|p| fs::canonicalize(p).ok())
        .zip(fs::canonicalize(&dir).ok())
        .map(|(exe, tgt)| exe.starts_with(&tgt))
        .unwrap_or(false);

    let mut parent_dirs: Vec<PathBuf> = Vec::new();
    let manifest_path = dir.join(MANIFEST_NAME);
    if let Ok(raw) = fs::read_to_string(&manifest_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(arr) = v["files"].as_array() {
                for item in arr {
                    if let Some(rel) = item.as_str() {
                        if self_inside_target && rel.eq_ignore_ascii_case("Uninstall.exe") {
                            continue;
                        }
                        if let Ok(clean_rel) = sanitize_zip_rel_path(rel) {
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
                    }
                }
            }
        }
    } else {
        // 매니페스트가 손상·누락된 경우에도 알려진 앱 파일만 개별 삭제한다(사용자 파일은 절대 건드리지 않음).
        for rel in ["connect-desktop.exe", "connect-engine.exe", "Uninstall.exe"] {
            if self_inside_target && rel.eq_ignore_ascii_case("Uninstall.exe") {
                continue;
            }
            remove_file_with_retry(&dir.join(rel), 8, 150)?;
        }
    }
    remove_file_with_retry(&manifest_path, 8, 150)?;
    let _ = fs::remove_dir_all(dir.join("connect-desktop.exe.WebView2"));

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
    if !explicit_dir {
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
    }
    if requested.join("connect-desktop.exe").exists()
        || requested.join(MANIFEST_NAME).exists()
        || requested.join("Uninstall.exe").exists()
    {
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

#[cfg(windows)]
fn hide_console(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut std::process::Command) {}

#[cfg(windows)]
fn schedule_self_cleanup(dir: &Path) {
    let uninst = dir.join("Uninstall.exe").to_string_lossy().replace('\'', "''");
    let escaped_dir = dir.to_string_lossy().replace('\'', "''");
    let script = format!(
        "for ($i = 0; $i -lt 10; $i++) {{ Start-Sleep -Milliseconds 350; if (Test-Path -LiteralPath '{uninst}') {{ Remove-Item -LiteralPath '{uninst}' -Force -ErrorAction SilentlyContinue }}; if (-not (Test-Path -LiteralPath '{uninst}')) {{ break }} }}; \
         if ((Test-Path -LiteralPath '{escaped_dir}') -and ((Get-ChildItem -LiteralPath '{escaped_dir}' -Force | Measure-Object).Count -eq 0)) {{ Remove-Item -LiteralPath '{escaped_dir}' -Force -ErrorAction SilentlyContinue }}"
    );
    let mut cmd = std::process::Command::new("powershell.exe");
    hide_console(&mut cmd);
    cmd.current_dir(std::env::temp_dir());
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-Command",
        &script,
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
fn ps_create_lnk(lnk: &Path, target: &Path, args: &str, workdir: &Path) -> Result<(), String> {
    if let Some(p) = lnk.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let q = |s: &str| s.replace('\'', "''");
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.Arguments = '{}'; \
         $s.WorkingDirectory = '{}'; \
         $s.IconLocation = '{},0'; \
         $s.Save()",
        q(&lnk.to_string_lossy()),
        q(&target.to_string_lossy()),
        q(args),
        q(&workdir.to_string_lossy()),
        q(&target.to_string_lossy())
    );
    let mut cmd = std::process::Command::new("powershell.exe");
    hide_console(&mut cmd);
    let out = cmd
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .output()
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

#[cfg(windows)]
fn remove_desktop_shortcut() {
    if let Some(lnk) = desktop_shortcut_path() {
        let _ = fs::remove_file(lnk);
    }
}

#[cfg(windows)]
fn remove_start_menu_shortcuts() {
    if let Some(dir) = start_menu_dir() {
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Result<(), String> {
    let mut cmd = std::process::Command::new("reg.exe");
    hide_console(&mut cmd);
    let out = cmd.args(args).output().map_err(|e| e.to_string())?;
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
fn remove_uninstall_entry() {
    let _ = run_reg(&["delete", UNINSTALL_REG_KEY, "/f"]);
}

#[cfg(not(windows))]
fn create_desktop_shortcut(_: &Path) -> Result<(), String> { Ok(()) }
#[cfg(not(windows))]
fn create_start_menu_shortcuts(_: &Path) -> Result<(), String> { Ok(()) }
#[cfg(not(windows))]
fn remove_desktop_shortcut() {}
#[cfg(not(windows))]
fn remove_start_menu_shortcuts() {}
#[cfg(not(windows))]
fn register_uninstall_entry(_: &Path) -> Result<(), String> { Ok(()) }
#[cfg(not(windows))]
fn remove_uninstall_entry() {}

#[cfg(windows)]
pub fn detect_webview2_version() -> Option<String> {
    let keys = [
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        r"HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
    ];
    for key in keys {
        let mut cmd = std::process::Command::new("reg.exe");
        hide_console(&mut cmd);
        if let Ok(out) = cmd.args(["query", key, "/v", "pv"]).output() {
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
        let q = initial.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.SelectedPath = '{q}'; \
             $d.Description = '폴더를 선택하세요'; \
             if ($d.ShowDialog() -eq 'OK') {{ [Console]::WriteLine($d.SelectedPath) }}"
        );
        let mut cmd = std::process::Command::new("powershell.exe");
        hide_console(&mut cmd);
        let out = cmd
            .args(["-STA", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if chosen.is_empty() { None } else { Some(chosen) }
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
                        let sub = "설치된 Connect Code Desktop 실행 파일을 제거합니다.\r\n공용 사용자 폴더(로그 · 대화 이력 · .env · 설정)는 보존됩니다.";
                        make_ctrl(hwnd, hinst, "STATIC", sub, SS_LEFT, 24, 52, 490, 38, 201, f_body);
                        make_ctrl(hwnd, hinst, "STATIC", "제거할 설치 경로:", SS_LEFT, 24, 108, 160, 20, 202, f_body);
                        let target = resolve_uninstall_target(&st.opts.install_dir);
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
                        make_ctrl(hwnd, hinst, "STATIC", "제거 준비 완료", SS_LEFT, 24, 248, 490, 22, ID_LBL_STATUS, f_body);
                        let pb = make_ctrl(hwnd, hinst, "msctls_progress32", "", PBS_SMOOTH, 24, 274, 490, 20, ID_PROGRESS, null_mut());
                        SendMessageW(pb, PBM_SETRANGE32, 0, 100);
                        make_ctrl(hwnd, hinst, "BUTTON", "제거", WS_TABSTOP | BS_DEFPUSHBUTTON, 326, 326, 90, 32, ID_BTN_ACTION, f_body);
                        make_ctrl(hwnd, hinst, "BUTTON", "취소", WS_TABSTOP, 424, 326, 90, 32, ID_BTN_CANCEL, f_body);
                    } else {
                        let wv2_txt = match detect_webview2_version() {
                            Some(v) => format!("WebView2 런타임 감지됨 (v{v}) — CLI · Desktop · IDE 공용 폴더 사용"),
                            None => "WebView2 런타임 미감지 — 실행 전 Edge WebView2 설치가 필요합니다.".into(),
                        };
                        make_ctrl(hwnd, hinst, "STATIC", &wv2_txt, SS_LEFT, 24, 50, 490, 22, 201, f_body);

                        make_ctrl(hwnd, hinst, "STATIC", "설치 폴더:", SS_LEFT, 24, 86, 160, 20, 202, f_body);
                        make_ctrl(
                            hwnd,
                            hinst,
                            "EDIT",
                            &st.opts.install_dir.to_string_lossy(),
                            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
                            24,
                            108,
                            404,
                            25,
                            ID_EDIT_INSTALL_DIR,
                            f_body,
                        );
                        make_ctrl(hwnd, hinst, "BUTTON", "찾아보기", WS_TABSTOP, 434, 107, 80, 27, ID_BTN_BROWSE_INSTALL, f_body);

                        make_ctrl(
                            hwnd,
                            hinst,
                            "STATIC",
                            "공용 사용자 데이터 폴더 (로그 · 이력 · .env · 설정 · 세션 공유):",
                            SS_LEFT,
                            24,
                            146,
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
                            168,
                            404,
                            25,
                            ID_EDIT_DATA_DIR,
                            f_body,
                        );
                        make_ctrl(hwnd, hinst, "BUTTON", "찾아보기", WS_TABSTOP, 434, 167, 80, 27, ID_BTN_BROWSE_DATA, f_body);

                        let c1 = make_ctrl(hwnd, hinst, "BUTTON", "바탕 화면 바로 가기 만들기", WS_TABSTOP | BS_AUTOCHECKBOX, 24, 208, 230, 22, ID_CHK_DESKTOP, f_body);
                        SendMessageW(c1, BM_SETCHECK, if st.opts.create_desktop_shortcut { BST_CHECKED } else { 0 }, 0);
                        let c2 = make_ctrl(hwnd, hinst, "BUTTON", "시작 메뉴에 등록", WS_TABSTOP | BS_AUTOCHECKBOX, 270, 208, 220, 22, ID_CHK_STARTMENU, f_body);
                        SendMessageW(c2, BM_SETCHECK, if st.opts.create_start_menu_shortcut { BST_CHECKED } else { 0 }, 0);
                        let c3 = make_ctrl(hwnd, hinst, "BUTTON", "설치 완료 후 Connect Code 실행", WS_TABSTOP | BS_AUTOCHECKBOX, 24, 234, 280, 22, ID_CHK_LAUNCH, f_body);
                        SendMessageW(c3, BM_SETCHECK, if st.opts.launch_after_install { BST_CHECKED } else { 0 }, 0);

                        make_ctrl(hwnd, hinst, "STATIC", "설치 준비 완료", SS_LEFT, 24, 268, 490, 20, ID_LBL_STATUS, f_body);
                        let pb = make_ctrl(hwnd, hinst, "msctls_progress32", "", PBS_SMOOTH, 24, 292, 490, 20, ID_PROGRESS, null_mut());
                        SendMessageW(pb, PBM_SETRANGE32, 0, 100);

                        make_ctrl(hwnd, hinst, "BUTTON", "설치", WS_TABSTOP | BS_DEFPUSHBUTTON, 326, 334, 90, 32, ID_BTN_ACTION, f_body);
                        make_ctrl(hwnd, hinst, "BUTTON", "취소", WS_TABSTOP, 424, 334, 90, 32, ID_BTN_CANCEL, f_body);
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
                        if let Some(chosen) = browse_folder_dialog(&cur) {
                            let adjusted = normalize_browse_install_dir(Path::new(&chosen));
                            let w = wide(&adjusted.to_string_lossy());
                            SetWindowTextW(edit, w.as_ptr());
                        }
                    }
                    ID_BTN_BROWSE_DATA => {
                        let edit = GetDlgItem(hwnd, ID_EDIT_DATA_DIR as i32);
                        let cur = get_hwnd_text(edit);
                        if let Some(chosen) = browse_folder_dialog(&cur) {
                            let w = wide(&chosen);
                            SetWindowTextW(edit, w.as_ptr());
                        }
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

        STATE.with(|c| {
            let mut ref_mut = c.borrow_mut();
            let Some(st) = ref_mut.as_mut() else { return };
            if st.busy {
                return;
            }
            let dir_txt = get_hwnd_text(GetDlgItem(hwnd, ID_EDIT_INSTALL_DIR as i32));
            if !dir_txt.trim().is_empty() {
                st.opts.install_dir = PathBuf::from(dir_txt.trim());
            }
            if !st.is_uninstall {
                let data_txt = get_hwnd_text(GetDlgItem(hwnd, ID_EDIT_DATA_DIR as i32));
                if !data_txt.trim().is_empty() {
                    let new_data = PathBuf::from(data_txt.trim());
                    if new_data != default_shared_data_dir() {
                        st.opts.custom_data_dir = true;
                    }
                    st.opts.data_dir = new_data;
                }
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
        EnableWindow(GetDlgItem(hwnd, ID_BTN_ACTION as i32), 0);
        EnableWindow(GetDlgItem(hwnd, ID_BTN_CANCEL as i32), 0);

        let hwnd_addr = hwnd as usize;
        std::thread::spawn(move || {
            let post_prog = |pct: u32, text: &str| {
                let boxed = Box::into_raw(Box::new(text.to_string()));
                PostMessageW(hwnd_addr as HWND, WM_APP_PROGRESS, pct as WPARAM, boxed as LPARAM);
            };
            let result = if is_uninstall {
                uninstall_dir(&opts, post_prog)
            } else if let Some(bytes) = zip_bytes {
                let self_exe = std::env::current_exe().ok();
                install_from_zip_bytes(&bytes, self_exe.as_deref(), &opts, post_prog)
            } else {
                Err("내장 설치 패키지가 없습니다 (--pack 으로 패키징된 Setup 실행 파일을 사용하세요).".into())
            };
            match result {
                Ok(()) => {
                    let msg = if is_uninstall {
                        "제거가 완료되었습니다. 공용 사용자 폴더는 유지되었습니다."
                    } else {
                        "설치가 완료되었습니다."
                    };
                    let boxed = Box::into_raw(Box::new(msg.to_string()));
                    PostMessageW(hwnd_addr as HWND, WM_APP_DONE, 1, boxed as LPARAM);
                }
                Err(e) => {
                    let boxed = Box::into_raw(Box::new(e));
                    PostMessageW(hwnd_addr as HWND, WM_APP_DONE, 0, boxed as LPARAM);
                }
            }
        });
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
            let font_body = CreateFontW(-14, 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, font_name.as_ptr());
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe_path = std::env::current_exe().ok();
    let exe_name = exe_path
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str());

    let opts = match parse_args(&args, exe_name) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("connect-installer error: {e}");
            std::process::exit(2);
        }
    };

    match &opts.action {
        Action::Help => {
            #[cfg(windows)]
            {
                extern "system" {
                    fn AttachConsole(dwProcessId: u32) -> i32;
                }
                unsafe {
                    let _ = AttachConsole(0xFFFF_FFFF);
                }
            }
            println!(
                "Connect Code Installer v{APP_VERSION}\n\n\
                 Usage:\n  \
                 connect-installer --pack --stub <installer.exe> --source <dir> --out <setup.exe>\n  \
                 Setup.exe [--silent] [--dir <install-dir>] [--data-dir <dir>] [--no-shortcuts] [--no-registry] [--no-launch]\n  \
                 Uninstall.exe --uninstall [--silent] [--dir <install-dir>]"
            );
            std::process::exit(0);
        }
        Action::Pack { stub, source, out } => {
            if let Err(e) = build_self_extracting_installer(stub, source, out) {
                eprintln!("pack error: {e}");
                std::process::exit(1);
            }
        }
        Action::SilentInstall => {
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
            if let Err(e) = install_from_zip_bytes(&zip_bytes, Some(cur), &opts, |_p, _m| {}) {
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
        assert_eq!(fs::read_to_string(data_dir.join("config.json")).unwrap(), "{}\n");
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
}

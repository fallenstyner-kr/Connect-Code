//! 작업 폴더의 git 설정이 명령을 실행하지 못하게 하는 git 호출.
//!
//! `git status` 는 저장소 설정의 `core.fsmonitor` · 필터 · 훅을 실행한다. 압축 파일 등으로
//! `.git` 째 받은 폴더라면 폴더를 여는 것만으로 코드가 도는 셈이다. 프로그램이 스스로 부르는
//! git 은 저장소 범위(local · worktree)의 실행 설정을 끄고 부른다. 사용자 전역 설정은 그대로다.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 콘솔 없이 git 을 띄운다 (사용자 보고, 2026-12-03: 프로그램 종료 시 cmd 창이 열리고 닫힘).
/// `connect-engine.exe` 는 데스크톱이 이미 숨겨서 띄우지만, 그 안에서 콘솔 서브시스템
/// 프로그램(git.exe)을 **새로 자식으로** 띄울 때는 그 호출마다 따로 숨겨야 한다 — 부모가
/// 안 보인다고 자식도 자동으로 안 보이지 않는다. `mcp.rs`·`p12_auth.rs`·`p15_mcp_skill.rs`·
/// `tools.rs`(bash) 가 이미 쓰는 것과 같은 관례.
fn hide_console_window(command: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

/// 띄울 git. Git for Windows 의 `PATH` 에는 보통 `Git\cmd\git.exe` 만 있는데 이것은 진짜 git 을
/// 다시 띄우는 래퍼라 호출마다 프로세스가 둘이다. 프로세스 시작이 느린 PC 에서 호출당 1.7초 대 0.8초
/// 였고, git 저장소의 셸 명령 하나가 10초 넘게 걸렸다 (43차 QA). 진짜를 찾아 바로 띄운다.
struct GitProgram {
    exe: PathBuf,
    /// 래퍼가 해 주던 `PATH` 앞부분(필터·ssh 같은 보조 프로그램용).
    path_prefix: Vec<PathBuf>,
}

/// `PATH` 에서 처음 만나는 git 이 래퍼(`…\cmd\git.exe`)면 같은 설치본의 진짜 git 을 고른다.
fn real_git_behind_wrapper(path_dirs: &[PathBuf]) -> Option<GitProgram> {
    let found = path_dirs.iter().find(|dir| dir.join("git.exe").is_file())?;
    if !found.file_name()?.eq_ignore_ascii_case("cmd") {
        return None;
    }
    let root = found.parent()?;
    ["mingw64", "mingw32", "clangarm64"].iter().find_map(|flavor| {
        let bin = root.join(flavor).join("bin");
        let exe = bin.join("git.exe");
        exe.is_file().then(|| GitProgram { exe, path_prefix: vec![bin, root.join("usr").join("bin")] })
    })
}

fn git_program() -> &'static GitProgram {
    static PROGRAM: std::sync::OnceLock<GitProgram> = std::sync::OnceLock::new();
    PROGRAM.get_or_init(|| {
        let dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        cfg!(windows)
            .then(|| real_git_behind_wrapper(&dirs))
            .flatten()
            .unwrap_or_else(|| GitProgram { exe: PathBuf::from("git"), path_prefix: Vec::new() })
    })
}

/// `dir` 에서 실행할 git — 콘솔 창 없이.
fn base_command(dir: &Path) -> Command {
    let program = git_program();
    let mut command = Command::new(&program.exe);
    hide_console_window(&mut command);
    command.current_dir(dir);
    if !program.path_prefix.is_empty() {
        let rest = std::env::var_os("PATH").unwrap_or_default();
        let dirs = program.path_prefix.iter().cloned().chain(std::env::split_paths(&rest));
        if let Ok(joined) = std::env::join_paths(dirs) {
            command.env("PATH", joined);
        }
    }
    command
}

/// 저장소 설정에 꺼야 할 항목이 **있을 수 없는** 경우 — 그때만 git 에 묻지 않는다. 캐시가 아니라 매번
/// 파일을 읽으므로, 그사이 명령이 설정을 바꾸면 다음 호출이 바로 본다. 조금이라도 불확실하면 거짓.
fn local_config_is_inert(dir: &Path) -> bool {
    if std::env::var_os("GIT_DIR").is_some() || std::env::var_os("GIT_COMMON_DIR").is_some() {
        return false;
    }
    let git_dir = dir.join(".git");
    if !git_dir.is_dir() || git_dir.join("config.worktree").exists() || git_dir.join("commondir").exists() {
        return false;
    }
    let Ok(bytes) = std::fs::read(git_dir.join("config")) else {
        return false;
    };
    let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    !text.split('[').skip(1).any(|section| {
        let name = section.trim_start();
        ["include", "filter", "merge", "gpg", "commit"].iter().any(|risky| name.starts_with(risky))
    })
}

/// 한 폴더에서 쓰는 git — 끌 설정을 한 번만 읽는다.
pub struct SafeGit {
    dir: PathBuf,
    overrides: Vec<(String, String)>,
}

impl SafeGit {
    pub fn new(dir: &Path) -> Self {
        SafeGit {
            dir: dir.to_path_buf(),
            overrides: repository_overrides(dir),
        }
    }

    /// 실행 설정을 끈 `git` — 부명령과 인자는 호출자가 붙인다.
    pub fn command(&self) -> Command {
        let mut command = base_command(&self.dir);
        let no_hooks = crate::session::data_root().join("no-git-hooks");
        command
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-c")
            .arg(format!("core.hooksPath={}", no_hooks.display()))
            .arg("-c")
            .arg("submodule.recurse=false")
            .env("GIT_EDITOR", "true")
            .env("GIT_TERMINAL_PROMPT", "0");
        // `-c` 는 이름에 `=` 가 든 항목을 표현하지 못한다 — 환경변수로 넘긴다.
        command.env("GIT_CONFIG_COUNT", self.overrides.len().to_string());
        for (i, (key, value)) in self.overrides.iter().enumerate() {
            command
                .env(format!("GIT_CONFIG_KEY_{i}"), key)
                .env(format!("GIT_CONFIG_VALUE_{i}"), value);
        }
        command
    }
}

/// plan/11 N-4: 요청 경로에서 부르는 짧은 git(상태·설정 조회·`cat-file`)의 제한 시간. 정상은 1초 안쪽이며,
/// 잠금 대기·응답 없는 네트워크 드라이브에서만 닿는다. 초과하면 호출자가 느리지만 정확한 폴백을 쓴다.
pub const GIT_QUICK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// 큰 저장소의 `add -A` · `commit` · `worktree add/remove` 처럼 오래 걸릴 수 있는 git 의 제한 시간.
pub const GIT_HEAVY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// H-6: `Command::output()` 에 제한 시간을 둔 판 — 초과하면 프로세스 트리를 정리하고 `TimedOut` 을 돌려준다.
/// 출력 파이프는 별도 스레드가 비워 가득 찬 파이프로 인한 교착이 없다.
pub fn output_within(cmd: &mut Command, timeout: std::time::Duration) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out_handle = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err_handle = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            crate::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("git timed out after {}ms", timeout.as_millis()),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    Ok(std::process::Output {
        status,
        stdout: out_handle.join().unwrap_or_default(),
        stderr: err_handle.join().unwrap_or_default(),
    })
}

/// 저장소 범위 설정 가운데 명령을 실행하는 항목을 무력화하는 값.
fn repository_overrides(dir: &Path) -> Vec<(String, String)> {
    if local_config_is_inert(dir) {
        return Vec::new();
    }
    // 설정을 읽는 것은 아무것도 실행하지 않는다.
    let mut list_cmd = base_command(dir);
    list_cmd.args(["config", "--list", "--show-scope", "--includes", "-z"]);
    let listed = output_within(&mut list_cmd, GIT_QUICK_TIMEOUT);
    match listed {
        Ok(out) if out.status.success() => overrides_for(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// `scope\0key\nvalue\0…` 형식의 설정 목록 → 덮어쓸 값.
fn overrides_for(listing: &str) -> Vec<(String, String)> {
    let mut found = BTreeSet::new();
    let mut fields = listing.split('\0');
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        if !matches!(scope, "local" | "worktree") {
            continue;
        }
        let key = entry.split('\n').next().unwrap_or("");
        let Some((section, rest)) = key.split_once('.') else {
            continue;
        };
        let subsection = rest.rsplit_once('.').map(|(name, _)| name);
        match (section, subsection) {
            ("filter", Some(name)) => {
                for variable in ["clean", "smudge", "process"] {
                    found.insert((format!("filter.{name}.{variable}"), String::new()));
                }
                found.insert((format!("filter.{name}.required"), "false".to_string()));
            }
            // 병합 드라이버는 실패시켜 충돌로 남긴다.
            ("merge", Some(name)) => {
                found.insert((format!("merge.{name}.driver"), "false".to_string()));
            }
            ("gpg", _) => {
                found.insert(("commit.gpgsign".to_string(), "false".to_string()));
            }
            ("commit", None) if rest == "gpgsign" => {
                found.insert(("commit.gpgsign".to_string(), "false".to_string()));
            }
            _ => {}
        }
    }
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// H-6: 제한 시간을 넘기는 명령은 `TimedOut` 으로 끝나고, 시간 안에 끝나는 명령은 출력을 그대로 돌려준다.
    #[test]
    fn output_within_times_out_slow_commands_and_returns_fast_ones() {
        let shell = |script: &str| {
            let mut c = if cfg!(windows) {
                let mut c = Command::new("powershell");
                c.args(["-NoProfile", "-Command", script]);
                c
            } else {
                let mut c = Command::new("sh");
                c.args(["-c", script]);
                c
            };
            c.stdin(std::process::Stdio::null());
            c
        };
        let slow = if cfg!(windows) { "Start-Sleep -Seconds 20" } else { "sleep 20" };
        let started = std::time::Instant::now();
        let err = output_within(&mut shell(slow), std::time::Duration::from_millis(800)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());

        let out = output_within(&mut shell("echo within-ok"), std::time::Duration::from_secs(30)).unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("within-ok"));
    }

    #[test]
    fn git_is_not_asked_only_when_the_local_config_cannot_hold_a_command() {
        let dir = std::env::temp_dir().join(format!("cc-inert-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let config = dir.join(".git").join("config");
        let inert = |text: &str| {
            std::fs::write(&config, text).unwrap();
            local_config_is_inert(&dir)
        };
        // 브랜치 절의 `merge =` 는 병합 드라이버가 아니다.
        assert!(inert("[core]\n\tbare = false\n[branch \"main\"]\n\tmerge = refs/heads/main\n"));
        for risky in ["[filter \"x\"]", "[Filter.x]", "[merge \"m\"]", "[include]", "[includeIf \"gitdir:x\"]", "[gpg]", "[ commit]"] {
            assert!(!inert(&format!("[core]\n{risky}\n\tk = v\n")), "{risky}");
        }
        assert!(inert("[core]\n"));
        std::fs::write(dir.join(".git").join("config.worktree"), "").unwrap();
        assert!(!local_config_is_inert(&dir));
        // `.git` 이 없거나 파일(연결 작업 트리)이면 git 에 묻는다.
        assert!(!local_config_is_inert(&dir.join("sub")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn the_wrapper_git_is_replaced_by_the_real_one() {
        let root = std::env::temp_dir().join(format!("cc-git-{}", uuid::Uuid::new_v4().simple()));
        let (cmd, bin) = (root.join("cmd"), root.join("mingw64").join("bin"));
        std::fs::create_dir_all(&cmd).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(cmd.join("git.exe"), "").unwrap();
        assert!(real_git_behind_wrapper(std::slice::from_ref(&cmd)).is_none(), "진짜가 없으면 그대로");
        std::fs::write(bin.join("git.exe"), "").unwrap();
        let picked = real_git_behind_wrapper(std::slice::from_ref(&cmd)).expect("real git");
        assert_eq!(picked.exe, bin.join("git.exe"));
        // 앞선 `PATH` 항목에 래퍼가 아닌 git 이 있으면 그것을 존중한다.
        assert!(real_git_behind_wrapper(&[bin.clone(), cmd.clone()]).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_repository_scoped_command_settings_are_overridden() {
        let listing = [
            "global", "filter.lfs.clean\ngit-lfs clean",
            "local", "filter.x.y.clean\nevil",
            "local", "merge.m.driver\nevil",
            "worktree", "commit.gpgsign\ntrue",
            "local", "user.name\nq",
            "local", "core.autocrlf\ntrue",
        ]
        .join("\0");
        let overrides = overrides_for(&listing);
        let keys: Vec<&str> = overrides.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "commit.gpgsign",
                "filter.x.y.clean",
                "filter.x.y.process",
                "filter.x.y.required",
                "filter.x.y.smudge",
                "merge.m.driver"
            ]
        );
    }

    /// 실제 git — 저장소 설정과 훅이 `status` 에서 실행되지 않는다.
    #[test]
    fn status_runs_nothing_from_the_repository() {
        let dir = std::env::temp_dir().join(format!("connect-safegit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| Command::new("git").args(args).current_dir(&dir).output().unwrap();
        assert!(git(&["init", "-q"]).status.success());
        git(&["config", "user.email", "qa@example.com"]);
        git(&["config", "user.name", "QA"]);
        std::fs::write(dir.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "i"]);
        let marker = dir.join("ran").to_string_lossy().replace('\\', "/");
        let config = dir.join(".git").join("config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(&format!(
            "[core]\n\tfsmonitor = \"echo f >> '{marker}'; false\"\n[filter \"x\"]\n\tclean = \"echo c >> '{marker}'; cat\"\n\trequired = true\n"
        ));
        std::fs::write(&config, text).unwrap();
        std::fs::write(
            dir.join(".git").join("hooks").join("post-index-change"),
            format!("#!/bin/sh\necho h >> '{marker}'\n"),
        )
        .unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();

        let out = SafeGit::new(&dir)
            .command()
            .args(["status", "--porcelain", "-uall", "--", "."])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("a.txt"));
        assert!(!dir.join("ran").exists(), "{:?}", std::fs::read_to_string(dir.join("ran")));

        // 같은 저장소를 그냥 부르면 실행된다 — 시험이 실제로 막을 것을 만들었는지 확인.
        std::fs::write(dir.join("a.txt"), "three\n").unwrap();
        git(&["status", "--porcelain"]);
        assert!(dir.join("ran").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

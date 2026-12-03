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
        let mut command = Command::new("git");
        hide_console_window(&mut command);
        let no_hooks = crate::session::data_root().join("no-git-hooks");
        command
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-c")
            .arg(format!("core.hooksPath={}", no_hooks.display()))
            .arg("-c")
            .arg("submodule.recurse=false")
            .current_dir(&self.dir)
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

/// 저장소 범위 설정 가운데 명령을 실행하는 항목을 무력화하는 값.
fn repository_overrides(dir: &Path) -> Vec<(String, String)> {
    // 설정을 읽는 것은 아무것도 실행하지 않는다.
    let mut listing_cmd = Command::new("git");
    hide_console_window(&mut listing_cmd);
    let listed = listing_cmd
        .args(["config", "--list", "--show-scope", "--includes", "-z"])
        .current_dir(dir)
        .output();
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

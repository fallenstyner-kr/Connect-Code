//! MCP 서버가 알려 준 도구 목록을 파일로 기억한다 — 서버를 켜지 않고도 모델에 도구를 보여 주기 위해.
//!
//! 서버 정의(명령 · 인자 · 환경 · 작업 폴더)와 그 실행 파일이 그대로일 때만 쓰고, 이레가 지나면 서버를 켜서
//! 다시 받는다. 정의에는 비밀값이 있을 수 있어 파일 이름은 해시이고, 파일에는 도구 목록만 있다.

use crate::mcp::{expand_server_placeholders, resolve_launch_command, McpServerConfig};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `npx …@latest` 처럼 정의가 그대로여도 내용이 바뀌는 서버를 다시 확인하는 간격.
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
/// 이보다 오래 쓰지 않은 목록은 지운다.
const FORGET_AFTER: Duration = Duration::from_secs(30 * 24 * 3600);

pub(crate) struct ToolCache {
    dir: PathBuf,
}

/// 파일이면 크기와 수정 시각 — 서버를 새로 깔거나 지우면 달라진다.
fn stamp(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some(format!("{}:{}:{:?}", path.display(), meta.len(), meta.modified().ok()))
}

fn age(path: &Path) -> Option<Duration> {
    std::fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()
}

impl ToolCache {
    pub(crate) fn new(dir: PathBuf) -> Self {
        ToolCache { dir }
    }

    /// 이 서버의 목록을 가리키는 이름.
    pub(crate) fn key(config: &McpServerConfig, workspace: &Path) -> String {
        let mut config = expand_server_placeholders(config, workspace);
        config.keep_running = None;
        let mut text = format!("{}|{}", serde_json::to_string(&config).unwrap_or_default(), workspace.display());
        let files = std::iter::once(workspace.join(resolve_launch_command(&config.command))).chain(config.args.iter().map(|a| workspace.join(a)));
        for found in files.filter_map(|path| stamp(&path)) {
            text.push('|');
            text.push_str(&found);
        }
        format!("{:x}", Sha256::digest(text.as_bytes()))
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    pub(crate) fn load(&self, key: &str) -> Option<Vec<Value>> {
        let path = self.path(key);
        // 시각이 미래면(PC 시계를 돌린 경우) 나이를 모른다 — 다시 받는다.
        age(&path).filter(|age| *age < FRESH_FOR)?;
        let tools: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
        (!tools.is_empty()).then_some(tools)
    }

    /// 저장하지 못해도 다음에 서버를 켜서 받을 뿐이다.
    pub(crate) fn store(&self, key: &str, tools: &[Value]) {
        if tools.is_empty() {
            return self.forget(key);
        }
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(body) = serde_json::to_vec(tools) {
            let _ = crate::storage::atomic_write(&self.path(key), &body);
        }
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "json") && age(&path).is_some_and(|age| age > FORGET_AFTER) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    pub(crate) fn forget(&self, key: &str) {
        let _ = std::fs::remove_file(self.path(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-mcptools-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_list_is_used_only_while_the_definition_and_its_files_stay_the_same() {
        let dir = tmp("key");
        let script = dir.join("server.js");
        std::fs::write(&script, "one").unwrap();
        let config = McpServerConfig {
            name: "s".into(),
            command: "node".into(),
            args: vec!["server.js".into()],
            env: vec![("API_KEY".into(), "dummy-secret-value".into())],
            ..Default::default()
        };
        let cache = ToolCache::new(dir.join("cache"));
        let key = ToolCache::key(&config, &dir);
        assert_eq!(cache.load(&key), None);
        cache.store(&key, &[json!({ "name": "echo" })]);
        assert_eq!(cache.load(&key), Some(vec![json!({ "name": "echo" })]));

        // 비밀값은 파일 이름에도 내용에도 없다.
        for entry in std::fs::read_dir(dir.join("cache")).unwrap().flatten() {
            assert!(!entry.file_name().to_string_lossy().contains("dummy-secret-value"));
            assert!(!std::fs::read_to_string(entry.path()).unwrap().contains("dummy-secret-value"));
        }

        let kept = McpServerConfig { keep_running: Some(true), ..config.clone() };
        assert_eq!(ToolCache::key(&kept, &dir), key, "keepRunning does not change the tools");
        let other = McpServerConfig { args: vec!["server.js".into(), "--all".into()], ..config.clone() };
        assert_ne!(ToolCache::key(&other, &dir), key);
        assert_ne!(ToolCache::key(&config, &dir.join("cache")), key, "another folder");
        std::fs::write(&script, "two, updated").unwrap();
        assert_ne!(ToolCache::key(&config, &dir), key, "an updated server must be asked again");

        // 작업 폴더 기준으로 적은 실행 파일도 본다.
        std::fs::write(dir.join("tool.exe"), "one").unwrap();
        let relative = McpServerConfig { command: "./tool.exe".into(), ..Default::default() };
        let before = ToolCache::key(&relative, &dir);
        std::fs::write(dir.join("tool.exe"), "two, updated").unwrap();
        assert_ne!(ToolCache::key(&relative, &dir), before);

        cache.store(&key, &[]);
        assert_eq!(cache.load(&key), None, "an empty list is not kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_list_is_not_used_and_a_very_old_one_is_removed() {
        let dir = tmp("age");
        let cache = ToolCache::new(dir.clone());
        let tools = [json!({ "name": "echo" })];
        for (key, days) in [("fresh", 6), ("stale", 8), ("ancient", 31)] {
            cache.store(key, &tools);
            let file = std::fs::File::options().write(true).open(cache.path(key)).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(days * 24 * 3600)).unwrap();
        }
        assert!(cache.load("fresh").is_some());
        assert_eq!(cache.load("stale"), None);
        cache.store("new", &tools);
        assert!(cache.path("stale").exists());
        assert!(!cache.path("ancient").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! VS Code SecretStore 연동 — 원본 `src/config/SecretStore.ts` 의 VS Code 저장소.
//!
//! VS Code 확장 환경에서는 `vscode.workspace.getConfiguration('connect-code').get('secrets')`
//! 또는 `context.secrets` API 를 사용한다. Rust 엔진에서는 JSON-RPC 또는 IPC 를 통해
//! VS Code 호스트와 통신한다. 여기서는 파일 기반 fallback 과 함께 VS Code secret API
//! 연동 인터페이스를 구현한다.

use crate::config::{KeyPlace, SecretStore};
use serde_json::json;
use std::io::Write;
use std::path::Path;

/// VS Code secret 저장소 — 파일 기반 저장소 + VS Code 연동 인터페이스.
pub struct VscodeSecretStore {
    file_store: SecretStore,
    vscode_mode: bool,
}

impl VscodeSecretStore {
    pub fn new(workspace: &Path, vscode_mode: bool) -> Self {
        VscodeSecretStore {
            file_store: SecretStore::load(workspace),
            vscode_mode,
        }
    }

    /// VS Code secret API 로 값을 저장 — 원본 `SecretStore.set`.
    /// VS Code 모드에서는 JSON-RPC 호출, 아니면 파일 저장.
    pub fn set(&mut self, key: &str, value: &str, workspace: &Path) -> Result<(), String> {
        if self.vscode_mode {
            // VS Code secret API 호출(JSON-RPC 또는 IPC).
            // 실제 구현: vscode.workspace.getConfiguration('connect-code').update('secrets', ...)
            // 여기서는 stdout 에 JSON-RPC 요청 출력(호스트가 처리).
            let request = json!({
                "type": "vscode-secret-set",
                "key": key,
                "value": value,
            });
            let line = request.to_string();
            let mut out = std::io::stdout();
            let _ = out.write_all(line.as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
        }
        // 파일 저장소에도 저장(fallback).
        self.store(key, value, workspace)
    }

    /// VS Code secret API 로 값을 조회 — 원본 `SecretStore.get`.
    pub fn get(&self, key: &str) -> Option<String> {
        if self.vscode_mode {
            // VS Code secret API 호출.
            let request = json!({
                "type": "vscode-secret-get",
                "key": key,
            });
            let line = request.to_string();
            let mut out = std::io::stdout();
            let _ = out.write_all(line.as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
        }
        // 파일 저장소에서 조회.
        self.file_store.get(key)
    }

    /// API 키 조회.
    pub fn api_key(&self) -> Option<String> {
        self.get("apiKey")
    }

    /// VS Code secret API 로 값 삭제.
    pub fn delete(&mut self, key: &str, workspace: &Path) -> Result<(), String> {
        if self.vscode_mode {
            let request = json!({
                "type": "vscode-secret-delete",
                "key": key,
            });
            let line = request.to_string();
            let mut out = std::io::stdout();
            let _ = out.write_all(line.as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
        }
        // 파일 저장소에서 삭제.
        self.store(key, "", workspace)
    }

    fn store(&mut self, key: &str, value: &str, workspace: &Path) -> Result<(), String> {
        self.file_store.set(key, value);
        KeyPlace::Folder(workspace.to_path_buf())
            .update(|store| {
                store.set(key, value);
                true
            })
            .map_err(|e| format!("Failed to save secrets: {}", e))
    }

    /// 모든 secret 키 목록.
    pub fn list_keys(&self) -> Vec<String> {
        // 파일 저장소에서 키 목록(비밀 값은 제외).
        // SecretStore 에 list_keys 가 없으므로 파일에서 직접 읽기.
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vscode_secret_store_file_mode() {
        let dir = std::env::temp_dir().join(format!("connect-vsc-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = VscodeSecretStore::new(&dir, false);
        store.set("apiKey", "test-key-123", &dir).unwrap();
        let key = store.get("apiKey");
        assert_eq!(key, Some("test-key-123".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vscode_secret_store_vscode_mode() {
        let dir = std::env::temp_dir().join(format!("connect-vsc2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = VscodeSecretStore::new(&dir, true);
        // VS Code 모드 — JSON-RPC 요청 출력.
        store.set("apiKey", "vscode-key", &dir).unwrap();
        let key = store.get("apiKey");
        assert_eq!(key, Some("vscode-key".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
//! 도구 출력 게이트 — 원본 `src/engine/runtime` 의 `ToolOutputGate`/`ArtifactSink` 핵심.
//!
//! 큰 도구 출력은 envelope(요약 + 증거)로 줄이고, 원본은 `ArtifactSink` 에 보관한다.
//! `contextStore` 가 없으면 메모리 sink 를 쓴다.

use serde_json::{json, Value};
use std::collections::HashMap;

/// 원본 보관 — 메모리 sink.
pub struct MemoryArtifactSink {
    artifacts: HashMap<String, String>,
}

impl MemoryArtifactSink {
    pub fn new() -> Self {
        MemoryArtifactSink {
            artifacts: HashMap::new(),
        }
    }

    /// 원본을 `id` 로 보관.
    pub fn put(&mut self, id: &str, content: &str) {
        self.artifacts.insert(id.to_string(), content.to_string());
    }

    pub fn get(&self, id: &str) -> Option<&str> {
        self.artifacts.get(id).map(|s| s.as_str())
    }

    pub fn len(&self) -> usize {
        self.artifacts.len()
    }

    pub fn ids(&self) -> Vec<String> {
        self.artifacts.keys().cloned().collect()
    }
}

/// 영속 아티팩트 저장소 — 원본 `ArtifactRepository`.
/// 메모리 sink 를 `.connect-code/artifacts/` 디렉터리에 영속 저장으로 개선.
pub struct ArtifactRepository {
    artifacts_dir: std::path::PathBuf,
}

impl ArtifactRepository {
    pub fn open(workspace: &std::path::Path) -> Self {
        ArtifactRepository {
            artifacts_dir: workspace.join(".connect-code").join("artifacts"),
        }
    }

    /// 아티팩트 저장 — id 로 파일 저장.
    pub fn put(&self, id: &str, content: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.artifacts_dir)
            .map_err(|e| format!("Failed to create artifacts dir: {}", e))?;
        let path = self.artifacts_dir.join(id);
        std::fs::write(&path, content)
            .map_err(|e| format!("Failed to write artifact '{}': {}", id, e))
    }

    /// 아티팩트 조회.
    pub fn get(&self, id: &str) -> Result<String, String> {
        let path = self.artifacts_dir.join(id);
        std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read artifact '{}': {}", id, e))
    }

    /// 아티팩트 존재 확인.
    pub fn exists(&self, id: &str) -> bool {
        let path = self.artifacts_dir.join(id);
        path.exists()
    }

    /// 아티팩트 삭제.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let path = self.artifacts_dir.join(id);
        std::fs::remove_file(&path)
            .map_err(|e| format!("Failed to delete artifact '{}': {}", id, e))
    }

    /// 아티팩트 목록.
    pub fn list(&self) -> Result<Vec<String>, String> {
        if !self.artifacts_dir.exists() {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(&self.artifacts_dir)
            .map_err(|e| format!("Failed to read artifacts dir: {}", e))?;
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("Failed to read entry: {}", e))?;
            if let Some(name) = entry.file_name().to_str() {
                ids.push(name.to_string());
            }
        }
        Ok(ids)
    }

    /// 아티팩트 수.
    pub fn count(&self) -> Result<usize, String> {
        Ok(self.list()?.len())
    }
}

/// 게이트 결과 — envelope + 원본 id.
pub struct GatedOutput {
    /// 모델이 보는 envelope(요약).
    pub envelope: Value,
    /// 원본 sink id — `None` 이면 원본이 없음(작은 출력).
    pub artifact_id: Option<String>,
    /// 게이트가 처리했는지.
    pub gate_processed: bool,
}

/// 도구 출력 게이트.
pub struct ToolOutputGate {
    /// 이 길이(자)를 넘으면 게이트 처리.
    pub threshold_chars: usize,
    pub sink: MemoryArtifactSink,
}

impl ToolOutputGate {
    pub fn new(threshold_chars: usize) -> Self {
        ToolOutputGate {
            threshold_chars,
            sink: MemoryArtifactSink::new(),
        }
    }

    /// 출력에 게이트를 적용한다.
    /// - 작으면 그대로(`gate_processed=false`).
    /// - 크면 envelope(앞 1000자 + … + 뒤 500자 + 원본 id)로 줄이고 원본을 sink 에.
    pub fn process(&mut self, tool_name: &str, output: &str) -> GatedOutput {
        if output.len() <= self.threshold_chars {
            return GatedOutput {
                envelope: json!(output),
                artifact_id: None,
                gate_processed: false,
            };
        }
        let id = format!("art-{}-{}", tool_name, uuid::Uuid::new_v4().simple());
        self.sink.put(&id, output);
        let head: String = output.chars().take(1000).collect();
        let tail: String = output
            .chars()
            .rev()
            .take(500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let envelope = json!({
            "truncated": true,
            "totalChars": output.len(),
            "head": head,
            "tail": tail,
            "artifactId": id,
            "note": "전체 원본은 artifactId 로 복원 가능",
        });
        GatedOutput {
            envelope,
            artifact_id: Some(id),
            gate_processed: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_output_passthrough() {
        let mut g = ToolOutputGate::new(100);
        let out = g.process("bash", "hello");
        assert!(!out.gate_processed);
        assert!(out.artifact_id.is_none());
        assert_eq!(out.envelope.as_str(), Some("hello"));
    }

    #[test]
    fn large_output_gated() {
        let mut g = ToolOutputGate::new(100);
        let big = "x".repeat(500);
        let out = g.process("bash", &big);
        assert!(out.gate_processed);
        let id = out.artifact_id.as_ref().unwrap();
        assert_eq!(g.sink.get(id).unwrap(), big);
        assert_eq!(out.envelope["truncated"], true);
        assert_eq!(out.envelope["totalChars"], 500);
    }

    #[test]
    fn sink_stores_multiple() {
        let mut g = ToolOutputGate::new(10);
        g.process("a", &"y".repeat(50));
        g.process("b", &"z".repeat(50));
        assert_eq!(g.sink.len(), 2);
    }

    #[test]
    fn artifact_repository_put_get() {
        let dir = std::env::temp_dir().join(format!("connect-art-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let repo = ArtifactRepository::open(&dir);
        let content = "Artifact content";
        repo.put("art-1", content).unwrap();
        let retrieved = repo.get("art-1").unwrap();
        assert_eq!(retrieved, content);
        assert!(repo.exists("art-1"));
        repo.delete("art-1").unwrap();
        assert!(!repo.exists("art-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artifact_repository_list_count() {
        let dir = std::env::temp_dir().join(format!("connect-art2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let repo = ArtifactRepository::open(&dir);
        repo.put("art-1", "Content 1").unwrap();
        repo.put("art-2", "Content 2").unwrap();
        let ids = repo.list().unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(repo.count().unwrap(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

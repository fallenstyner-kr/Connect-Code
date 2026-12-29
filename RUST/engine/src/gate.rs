//! 도구 출력 게이트 — 원본 `src/engine/runtime` 의 `ToolOutputGate`/`ArtifactSink` 핵심.
//!
//! 큰 도구 출력은 envelope(요약 + 증거)로 줄이고, 원본은 `ArtifactSink` 에 보관한다.
//! `contextStore` 가 없으면 메모리 sink 를 쓴다.

use serde_json::{json, Value};
use std::collections::HashMap;

/// plan/02 §B.3(2026-12-05): 항목 수·총 바이트 상한 — 데몬이 오래 떠 있어도 이 메모리
/// sink 가 무한히 커지지 않는다. 밀려난 원본은 `agent.rs` 가 게이트 처리와 함께 항상
/// `ArtifactRepository`(디스크)에도 적어 두므로 사라지지 않는다 — `context_restore` 는
/// 애초에 이 sink 를 보지 않고 `ContextStore`/`ArtifactRepository` 만 조회한다(아래 참조).
const MEMORY_SINK_MAX_ENTRIES: usize = 32;
const MEMORY_SINK_MAX_BYTES: usize = 8 * 1024 * 1024;

/// 원본 보관 — 메모리 sink. 참고: 2026-12-05 조사 결과 `context_restore` 의 실제 복원 경로
/// (`context_store.rs::dispatch`)는 `ContextStore::retrieve` → `ArtifactRepository` 순으로만
/// 조회하고 이 sink 는 전혀 보지 않는다 — 현재 production 경로에서는 이 구조체가 실질적으로
/// 쓰이지 않는다(자체 단위 시험에서만 조회됨). 그래도 공개 API 를 바꾸는 더 큰 정리는 이번
/// 범위 밖으로 남기고, 우선 상한만 둔다.
pub struct MemoryArtifactSink {
    artifacts: HashMap<String, String>,
    /// 삽입 순서 — 상한을 넘으면 가장 오래된 것부터 퇴거.
    order: std::collections::VecDeque<String>,
    total_bytes: usize,
}

impl MemoryArtifactSink {
    pub fn new() -> Self {
        MemoryArtifactSink {
            artifacts: HashMap::new(),
            order: std::collections::VecDeque::new(),
            total_bytes: 0,
        }
    }

    /// 원본을 `id` 로 보관. 상한(개수/바이트)을 넘으면 가장 오래된 항목부터 퇴거한다.
    pub fn put(&mut self, id: &str, content: &str) {
        if let Some(old) = self.artifacts.insert(id.to_string(), content.to_string()) {
            // 같은 id 재사용(실제로는 거의 없음) — 이전 길이만큼 먼저 뺀다.
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
        } else {
            self.order.push_back(id.to_string());
        }
        self.total_bytes += content.len();
        while (self.order.len() > MEMORY_SINK_MAX_ENTRIES || self.total_bytes > MEMORY_SINK_MAX_BYTES)
            && self.order.len() > 1
        {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some(removed) = self.artifacts.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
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

/// CTX-09: 보관본(아티팩트 · 컨텍스트 저장소)의 보존 한도 — 최근 `context_restore` id 가 계속 살아 있게 넉넉히 둔다.
pub(crate) const STORE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);
const ARTIFACTS_MAX_BYTES: u64 = 512 * 1024 * 1024;
const PRUNE_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// 이 경로를 정리할 때가 됐는가 — 프로세스에서 처음이거나 지난 정리 뒤 6시간이 지났을 때.
pub(crate) fn prune_due(path: &std::path::Path) -> bool {
    static LAST: std::sync::OnceLock<std::sync::Mutex<HashMap<std::path::PathBuf, std::time::Instant>>> =
        std::sync::OnceLock::new();
    let mut last = LAST.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if last.get(path).is_some_and(|at| at.elapsed() < PRUNE_EVERY) {
        return false;
    }
    last.insert(path.to_path_buf(), std::time::Instant::now());
    true
}

/// 오래됐거나, 새것부터 세어 총량 한도를 넘는 아티팩트 파일을 지운다. 폴더와 링크는 건드리지 않는다.
fn prune_artifacts(dir: &std::path::Path, max_age: std::time::Duration, max_total: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut newer = 0u64;
    for (modified, len, path) in files {
        // 가장 새것은 한도보다 커도 남는다 — 방금 저장한 id 는 복원할 수 있어야 한다.
        if newer >= max_total || modified.elapsed().is_ok_and(|age| age > max_age) {
            let _ = std::fs::remove_file(path);
        } else {
            newer = newer.saturating_add(len);
        }
    }
}

/// 영속 아티팩트 저장소 — 원본 `ArtifactRepository`.
/// 메모리 sink 를 `.connect-code/artifacts/` 디렉터리에 영속 저장으로 개선.
pub struct ArtifactRepository {
    artifacts_dir: std::path::PathBuf,
}

impl ArtifactRepository {
    /// 위임용 워크트리에서는 원래 프로젝트의 저장소를 쓴다(plan/49 M-30) — 위임마다 다시 쓰이지 않는 폴더가 쌓이지 않게.
    pub fn open(workspace: &std::path::Path) -> Self {
        let project = crate::tools::worktree_project(workspace);
        ArtifactRepository {
            artifacts_dir: crate::storage::root(project.as_deref().unwrap_or(workspace)).join("artifacts"),
        }
    }

    fn safe_path(&self, id: &str) -> Result<std::path::PathBuf, String> {
        if id.is_empty()
            || id.contains('/')
            || id.contains('\\')
            || id.contains(':')
            || id.contains("..")
            || id.chars().any(|c| c.is_control())
        {
            return Err(format!("Invalid artifact id: {id}"));
        }
        let mut comps = std::path::Path::new(id).components();
        if !matches!((comps.next(), comps.next()), (Some(std::path::Component::Normal(_)), None)) {
            return Err(format!("Invalid artifact id: {id}"));
        }
        Ok(self.artifacts_dir.join(id))
    }

    /// 아티팩트 저장 — id 로 파일 저장.
    pub fn put(&self, id: &str, content: &str) -> Result<(), String> {
        let path = self.safe_path(id)?;
        std::fs::create_dir_all(&self.artifacts_dir)
            .map_err(|e| format!("Failed to create artifacts dir: {}", e))?;
        if prune_due(&self.artifacts_dir) {
            prune_artifacts(&self.artifacts_dir, STORE_MAX_AGE, ARTIFACTS_MAX_BYTES);
        }
        std::fs::write(&path, content)
            .map_err(|e| format!("Failed to write artifact '{}': {}", id, e))
    }

    /// 아티팩트 조회.
    pub fn get(&self, id: &str) -> Result<String, String> {
        let path = self.safe_path(id)?;
        std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read artifact '{}': {}", id, e))
    }

    /// 아티팩트 존재 확인.
    pub fn exists(&self, id: &str) -> bool {
        self.safe_path(id).is_ok_and(|path| path.exists())
    }

    /// 아티팩트 삭제.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let path = self.safe_path(id)?;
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
    /// - 크면 envelope(앞/뒤 일부 + 원본 id + sha256)로 줄이고 원본을 sink 에.
    pub fn process(&mut self, tool_name: &str, output: &str) -> GatedOutput {
        // 한도는 **문자** 수다 — 바이트로 재면 한글·CJK(글자당 3바이트)가 한도보다 훨씬 짧은데도 걸려
        // head/tail 이 서로 겹쳐 원본보다 커진다 (plan/41 Q-02).
        let total_chars = if output.len() <= self.threshold_chars { 0 } else { output.chars().count() };
        if output.len() <= self.threshold_chars || total_chars <= self.threshold_chars {
            return GatedOutput {
                envelope: json!(output),
                artifact_id: None,
                gate_processed: false,
            };
        }
        let id = format!("art-{}-{}", tool_name, uuid::Uuid::new_v4().simple());
        self.sink.put(&id, output);
        // plan/02 §B.3(2026-12-05): 1/5 head + 4/5 tail — 에러·요약이 끝에 많이 몰리므로
        // (qwen-code truncation.ts 'both' 배분과 동일 비율) tail 쪽을 더 크게 준다.
        let head_chars = (self.threshold_chars / 5).max(1);
        let tail_chars = self.threshold_chars.saturating_sub(head_chars).max(1);
        let head: String = output.chars().take(head_chars).collect();
        let tail: String = output
            .chars()
            .rev()
            .take(tail_chars)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        // 루프 감지가 파일 경로 같은 간접 식별자 대신 실제 출력 동일성을 바로 판별할 수 있게.
        let full_sha256 = crate::p8_context::sha256_hex(output);
        let envelope = json!({
            "truncated": true,
            "totalChars": total_chars,
            "head": head,
            "tail": tail,
            "artifactId": id,
            "fullSha256": full_sha256,
            "note": truncation_note(tool_name, &id, &full_sha256),
        });
        GatedOutput {
            envelope,
            artifact_id: Some(id),
            gate_processed: true,
        }
    }
}

/// 잘린 결과에 붙는 안내 — 모델이 "전체를 어떻게 다시 얻는지"를 알 수 있어야 같은 호출을 되풀이하지 않는다.
/// (`read_file` 은 이미 읽은 것으로 단축 응답을 받으므로, 범위를 좁혀 읽거나 원본을 복원하라고 알려야 한다.)
/// plan2 P2-2 — 한 턴의 도구 결과를 모두 더한 예산(문자): 창의 20% 를 문자로 환산, 게이트 한도보다 작지 않게.
pub fn turn_budget_chars(window_tokens: u32, gate_threshold: usize) -> usize {
    ((window_tokens as usize).saturating_mul(4) / 5).max(gate_threshold)
}

impl ToolOutputGate {
    /// plan2 P2-2 — 하나씩은 게이트 한도 아래여도 합이 `budget` 을 넘으면, `eligible` 인 도구 결과를
    /// 큰 것부터 미리보기로 줄인다. 원본은 `save(artifact_id, 원본)` 으로 보관한다 — 보관하지 못하면
    /// 그 결과는 건드리지 않는다. 줄인 메시지의 위치를 돌려준다.
    pub fn fit_turn_results(
        &mut self,
        messages: &mut [Value],
        budget: usize,
        eligible: &dyn Fn(&str) -> Option<String>,
        save: &dyn Fn(&str, &str) -> bool,
    ) -> Vec<usize> {
        let mut sized: Vec<(usize, usize)> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m["role"] == "tool")
            .filter_map(|(i, m)| Some((i, m["content"].as_str()?.chars().count())))
            .collect();
        let mut total: usize = sized.iter().map(|(_, n)| n).sum();
        if total <= budget || sized.is_empty() {
            return Vec::new();
        }
        // 결과마다 남길 미리보기 — 몫을 고르게 나누되 읽을 수 있을 만큼은 남긴다.
        let preview = (budget / sized.len())
            .saturating_sub(TURN_ENVELOPE_CHARS)
            .clamp(TURN_PREVIEW_MIN, self.threshold_chars.max(TURN_PREVIEW_MIN));
        sized.sort_by(|a, b| b.1.cmp(&a.1));
        let mut changed = Vec::new();
        for (i, len) in sized {
            if total <= budget {
                break;
            }
            // 미리보기에 봉투(안내·지문)가 붙으므로 그보다 작은 결과는 줄여도 이득이 없다.
            if len <= preview + TURN_ENVELOPE_CHARS {
                continue;
            }
            let Some(tool) = messages[i]["tool_call_id"].as_str().and_then(eligible) else { continue };
            let Some(content) = messages[i]["content"].as_str().map(str::to_string) else { continue };
            let replaced = match serde_json::from_str::<Value>(&content) {
                Ok(mut v) if v["truncated"] == true && v["artifactId"].is_string() => {
                    shrink_envelope(&mut v, preview).then(|| v.to_string())
                }
                _ => {
                    let saved = std::mem::replace(&mut self.threshold_chars, preview);
                    let gated = self.process(&tool, &content);
                    self.threshold_chars = saved;
                    match gated.artifact_id {
                        Some(id) if save(&id, &content) => Some(gated.envelope.to_string()),
                        _ => None,
                    }
                }
            };
            let Some(replaced) = replaced else { continue };
            total = total.saturating_sub(len) + replaced.chars().count();
            messages[i]["content"] = json!(replaced);
            changed.push(i);
        }
        changed
    }
}

const TURN_PREVIEW_MIN: usize = 1_000;
const TURN_ENVELOPE_CHARS: usize = 800;

/// 이미 게이트된 봉투의 앞·뒤를 더 줄인다 — `artifactId` 는 그대로라 원본은 계속 복원된다.
fn shrink_envelope(v: &mut Value, preview: usize) -> bool {
    let head_keep = (preview / 5).max(1);
    let tail_keep = preview.saturating_sub(head_keep).max(1);
    let (Some(head), Some(tail)) = (v["head"].as_str(), v["tail"].as_str()) else { return false };
    let (head_len, tail_len) = (head.chars().count(), tail.chars().count());
    if head_len <= head_keep && tail_len <= tail_keep {
        return false;
    }
    let head: String = head.chars().take(head_keep).collect();
    let tail: String = tail.chars().skip(tail_len.saturating_sub(tail_keep)).collect();
    v["head"] = json!(head);
    v["tail"] = json!(tail);
    true
}

fn truncation_note(tool_name: &str, artifact_id: &str, full_sha256: &str) -> String {
    let how_ko = if tool_name == "read_file" {
        format!("가운데가 생략됐다. 같은 파일을 그대로 다시 읽지 말고 read_file 에 offset/limit 으로 필요한 구간만 읽거나, context_restore(artifactId=\"{artifact_id}\", lineStart=…)로 원본을 구간별로 복원하라.")
    } else {
        format!("가운데가 생략됐다. context_restore(artifactId=\"{artifact_id}\", lineStart=…)로 원본을 구간별로 복원하라.")
    };
    let how_en = if tool_name == "read_file" {
        format!("The middle was omitted. Do not re-read the same file unchanged: read only the range you need with read_file offset/limit, or restore the original in pieces with context_restore(artifactId=\"{artifact_id}\", lineStart=...).")
    } else {
        format!("The middle was omitted. Restore the original in pieces with context_restore(artifactId=\"{artifact_id}\", lineStart=...).")
    };
    format!("{} Full output sha256: {full_sha256}", crate::i18n::tr(&how_ko, &how_en))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_over_budget_shrinks_the_biggest_results_first_and_keeps_them_restorable() {
        let mut g = ToolOutputGate::new(20_000);
        let saved = std::cell::RefCell::new(Vec::<(String, usize)>::new());
        let tool = |id: &str, n: usize| json!({ "role": "tool", "tool_call_id": id, "content": "x".repeat(n) });
        let mut msgs = vec![
            json!({ "role": "assistant", "content": "" }),
            tool("small", 500),
            tool("big", 15_000),
            tool("mid", 9_000),
            tool("kept", 18_000),
        ];
        let changed = g.fit_turn_results(
            &mut msgs,
            30_000,
            &|id| (id != "kept").then(|| "bash".to_string()),
            &|id, s| {
                saved.borrow_mut().push((id.to_string(), s.len()));
                true
            },
        );
        assert_eq!(changed, vec![2, 3], "큰 것부터, 제외한 것은 건드리지 않는다");
        // 제외한 것이 없으면 봉투까지 더한 합이 예산 안에 든다.
        let mut all: Vec<Value> = (0..8).map(|i| tool(&i.to_string(), 13_000)).collect();
        g.fit_turn_results(&mut all, 52_428, &|_| Some("read_file".into()), &|_, _| true);
        let total: usize = all.iter().map(|m| m["content"].as_str().unwrap().chars().count()).sum();
        assert!(total <= 52_428, "{total}");
        saved.borrow_mut().truncate(2);
        assert_eq!(saved.borrow().iter().map(|(_, n)| *n).collect::<Vec<_>>(), vec![15_000, 9_000]);
        assert_eq!(msgs[1]["content"].as_str().unwrap().len(), 500);
        assert_eq!(msgs[4]["content"].as_str().unwrap().len(), 18_000);
        let env: Value = serde_json::from_str(msgs[2]["content"].as_str().unwrap()).unwrap();
        assert_eq!(env["totalChars"], 15_000);
        assert!(env["artifactId"].is_string());
        assert_eq!(g.threshold_chars, 20_000, "게이트 한도는 되돌린다");
    }

    #[test]
    fn a_turn_within_budget_is_left_alone_and_envelopes_shrink_without_a_new_artifact() {
        let mut g = ToolOutputGate::new(1_000);
        let env = g.process("bash", &"y".repeat(9_000)).envelope.to_string();
        g.threshold_chars = 20_000;
        let big = g.process("bash", &"z".repeat(50_000)).envelope;
        let id = big["artifactId"].clone();
        let mut msgs = vec![
            json!({ "role": "tool", "tool_call_id": "a", "content": big.to_string() }),
            json!({ "role": "tool", "tool_call_id": "b", "content": env.clone() }),
        ];
        assert!(g.fit_turn_results(&mut msgs, 100_000, &|_| Some("bash".into()), &|_, _| true).is_empty());
        let changed = g.fit_turn_results(&mut msgs, 5_000, &|_| Some("bash".into()), &|_, _| {
            panic!("이미 보관한 결과는 다시 보관하지 않는다")
        });
        assert_eq!(changed, vec![0]);
        let v: Value = serde_json::from_str(msgs[0]["content"].as_str().unwrap()).unwrap();
        assert_eq!(v["artifactId"], id);
        assert!(v["head"].as_str().unwrap().len() + v["tail"].as_str().unwrap().len() <= 2_500);
    }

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

    /// plan/02 §B.3(2026-12-05): head 1/5 + tail 4/5 분배 및 sha256 포함 확인.
    #[test]
    fn large_output_envelope_uses_one_fifth_head_and_includes_sha256() {
        let mut g = ToolOutputGate::new(100);
        let big = "a".repeat(50) + &"b".repeat(950); // 1000자, threshold=100
        let out = g.process("bash", &big);
        let head = out.envelope["head"].as_str().unwrap();
        let tail = out.envelope["tail"].as_str().unwrap();
        assert_eq!(head.len(), 20, "head 는 threshold(100)/5 = 20자여야 한다");
        assert_eq!(tail.len(), 80, "tail 은 나머지 80자여야 한다");
        assert_eq!(head, "a".repeat(20));
        assert_eq!(tail, "b".repeat(80));
        let expected_sha = crate::p8_context::sha256_hex(&big);
        assert_eq!(out.envelope["fullSha256"], expected_sha);
        assert!(out.envelope["note"].as_str().unwrap().contains(&expected_sha));
    }

    /// plan/02 §B.3(2026-12-05): 메모리 sink 가 상한(개수)을 넘으면 가장 오래된 항목부터 퇴거한다
    /// — 데몬 장기 실행 시 RAM 누수를 막는다.
    #[test]
    fn memory_sink_evicts_oldest_entries_past_the_count_cap() {
        let mut sink = MemoryArtifactSink::new();
        for i in 0..(MEMORY_SINK_MAX_ENTRIES + 10) {
            sink.put(&format!("art-{i}"), "x");
        }
        assert!(sink.len() <= MEMORY_SINK_MAX_ENTRIES, "len={} 가 상한을 넘었다", sink.len());
        assert!(sink.get("art-0").is_none(), "가장 오래된 항목은 퇴거됐어야 한다");
        let last = MEMORY_SINK_MAX_ENTRIES + 9;
        assert!(sink.get(&format!("art-{last}")).is_some(), "가장 최근 항목은 남아 있어야 한다");
    }

    /// plan/02 §B.3(2026-12-05): 단일 항목이라도 바이트 상한을 넘으면 그 항목 자체는 보존한다
    /// (방금 넣은 것까지 지우면 `put` 호출이 데이터를 통째로 잃는다).
    #[test]
    fn memory_sink_byte_cap_never_evicts_the_only_entry() {
        let mut sink = MemoryArtifactSink::new();
        let huge = "z".repeat(MEMORY_SINK_MAX_BYTES + 1024);
        sink.put("only", &huge);
        assert_eq!(sink.get("only"), Some(huge.as_str()));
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

    /// CTX-09: 나이와 총량 한도를 넘은 보관본은 지우고 최근 것은 남긴다.
    #[test]
    fn ctx09_old_and_over_limit_artifacts_are_pruned() {
        let dir = std::env::temp_dir().join(format!("connect-art-prune-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        let write = |name: &str, age_days: u32| {
            std::fs::write(dir.join(name), "0123456789").unwrap();
            let file = std::fs::File::options().write(true).open(dir.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - day * age_days).unwrap();
        };
        write("old", 40);
        write("mid", 2);
        write("new", 0);
        prune_artifacts(&dir, STORE_MAX_AGE, 1_000);
        assert!(!dir.join("old").exists() && dir.join("mid").exists() && dir.join("new").exists());
        prune_artifacts(&dir, STORE_MAX_AGE, 10);
        assert!(!dir.join("mid").exists() && dir.join("new").exists());
        prune_artifacts(&dir, STORE_MAX_AGE, 1);
        assert!(dir.join("new").exists(), "the newest artifact always stays");
        assert!(prune_due(&dir));
        assert!(!prune_due(&dir), "one prune per period");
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

    #[test]
    fn f01_artifact_repository_rejects_traversal_and_absolute_ids() {
        let dir = std::env::temp_dir().join(format!("connect-art-sec-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let secret = dir.join("secret.txt");
        std::fs::write(&secret, "TOP_SECRET").unwrap();
        let repo = ArtifactRepository::open(&dir);
        for bad in ["", ".", "..", "../secret.txt", "sub/a", "sub\\a", "C:\\secret.txt", "/etc/passwd"] {
            assert!(repo.get(bad).is_err(), "get must reject {bad:?}");
            assert!(repo.put(bad, "x").is_err(), "put must reject {bad:?}");
            assert!(!repo.exists(bad), "exists must reject {bad:?}");
            assert!(repo.delete(bad).is_err(), "delete must reject {bad:?}");
        }
        assert!(repo.get(&secret.to_string_lossy()).is_err());
        repo.put("art-read_file-123", "safe").unwrap();
        assert_eq!(repo.get("art-read_file-123").unwrap(), "safe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_truncated_read_file_note_says_how_to_get_the_rest() {
        let mut g = ToolOutputGate::new(100);
        let out = g.process("read_file", &"x".repeat(1000));
        let note = out.envelope["note"].as_str().unwrap();
        let id = out.artifact_id.as_deref().unwrap();
        assert!(note.contains("context_restore"), "복원 도구 이름이 있어야 한다: {note}");
        assert!(note.contains("offset"), "read_file 은 구간 읽기도 안내한다: {note}");
        assert!(note.contains(id), "artifactId 가 안내문에 있어야 한다: {note}");
        assert!(note.contains("sha256"));
    }

    #[test]
    fn a_truncated_non_read_tool_note_points_only_at_restore() {
        let mut g = ToolOutputGate::new(100);
        let out = g.process("bash", &"x".repeat(1000));
        let note = out.envelope["note"].as_str().unwrap();
        assert!(note.contains("context_restore"));
        assert!(!note.contains("offset"), "read_file 이 아니면 offset 안내는 없다: {note}");
    }

    /// plan/41 Q-02: 한도는 문자 수다. 한글 10,000자(30,000바이트)는 한도 20,000자 안이라 그대로 지나가야 하고,
    /// 한도를 넘는 한글은 head+tail 이 원본보다 커지지 않아야 한다.
    #[test]
    fn multibyte_text_is_measured_in_characters_not_bytes() {
        let mut g = ToolOutputGate::new(20_000);
        let korean = "가".repeat(10_000);
        assert!(korean.len() > 20_000, "시험 전제: 바이트로는 한도 초과");
        let out = g.process("read_file", &korean);
        assert!(!out.gate_processed && out.artifact_id.is_none(), "한도 안의 한글이 잘렸다");
        assert_eq!(out.envelope.as_str(), Some(korean.as_str()));

        let longer = "가".repeat(30_000);
        let out = g.process("read_file", &longer);
        assert!(out.gate_processed);
        let head = out.envelope["head"].as_str().unwrap().chars().count();
        let tail = out.envelope["tail"].as_str().unwrap().chars().count();
        assert_eq!(head + tail, 20_000, "남기는 양은 한도 그대로");
        assert!(head + tail < 30_000, "원본보다 작아야 한다");
        assert_eq!(out.envelope["totalChars"], 30_000);
    }
}

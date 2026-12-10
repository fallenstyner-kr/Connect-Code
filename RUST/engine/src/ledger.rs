//! 메시지 원장 · 저장소 관리 — 원본 `src/engine/contextStore/` 의 `MessageLedger`/`ContextStoreDoctor`/`Purge` 핵심.
//!
//! - `MessageLedger` — 정규 메시지 원장. 대화 메시지(역할·내용·도구 id)를
//!   순서대로 기록하고, 턴 단위로 조회한다.
//! - `ContextStoreDoctor` — 저장소 상태 진단(행 수 · DB 크기 · 마지막 기록).
//! - `purge` — TTL(일) 초과 행 정리.
//!
//! 원본의 `CompressionLedger`/`SummaryQualityGate`/`ProtectionSet`/`RangeSelector`/
//! `BlockRender`/`LedgerRedaction`/`FileFactTracking`/`ResumePlanCheck`/`RuleExtractor`/
//! `EventSignals` 는 재구현하지 않는다(원장 + 진단 + 정리 핵심만).

use serde_json::{json, Value};
use std::path::Path;

/// 한 메시지 원장 항목.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct LedgerMessage {
    /// 1-based 순서.
    pub seq: u64,
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tool_call_id: String,
    #[serde(default)]
    pub turn: u32,
    #[serde(default)]
    pub created: String,
}

/// 메시지 원장 — 원본 `MessageLedger`.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct MessageLedger {
    #[serde(default)]
    pub messages: Vec<LedgerMessage>,
}

impl MessageLedger {
    pub fn new() -> Self {
        MessageLedger { messages: Vec::new() }
    }

    /// 메시지 기록 — `seq` 자동 부여.
    pub fn push(&mut self, role: &str, content: &str, tool_call_id: &str, turn: u32) -> u64 {
        let seq = (self.messages.len() as u64) + 1;
        self.messages.push(LedgerMessage {
            seq,
            role: role.to_string(),
            content: content.to_string(),
            tool_call_id: tool_call_id.to_string(),
            turn,
            created: now(),
        });
        seq
    }

    /// `turn` 의 메시지.
    pub fn of_turn(&self, turn: u32) -> Vec<&LedgerMessage> {
        self.messages.iter().filter(|m| m.turn == turn).collect()
    }

    /// 마지막 N개.
    pub fn tail(&self, n: usize) -> Vec<&LedgerMessage> {
        let start = self.messages.len().saturating_sub(n);
        self.messages[start..].iter().collect()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn to_json(&self) -> Value {
        json!({ "messages": self.messages.len() })
    }
}

/// 저장소 진단 결과 — 원본 `ContextStoreDoctor`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StoreDoctor {
    pub rows: u64,
    pub db_bytes: u64,
    pub last_created: String,
}

/// `workspace` 의 컨텍스트 저장소 진단 — 원본 `ContextStoreDoctor`.
pub fn doctor(workspace: &Path) -> StoreDoctor {
    let db = crate::context_store::ContextStore::db_path(workspace);
    let db_bytes = std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0);
    let (rows, last_created) = match crate::context_store::ContextStore::open(workspace) {
        Ok(store) => store.doctor_counts(),
        Err(_) => (0, String::new()),
    };
    StoreDoctor {
        rows,
        db_bytes,
        last_created,
    }
}

/// doctor 보고서의 컨텍스트 저장소 섹션 — 원본 `formatContextStoreDoctor` 가 CLI doctor 에
/// 따로 얹는 그것 (`CliHarness.ts`). 열거형 코드와 숫자만 나간다 (AGENTS.md §8.3.6).
///
/// 켜져 있지 않으면 저장소를 **열지 않는다**, 그리고 진단은 저장소를 **만들지 않는다**
/// (원본 `createIfMissing: false`) — 아직 없으면 그 코드만 말한다.
pub fn doctor_json(settings_raw: &Value, workspace: &Path) -> Value {
    let enabled = settings_raw
        .get("contextStore")
        .and_then(|c| c.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !enabled {
        return json!({ "enabled": false, "detailCode": "setting-off" });
    }
    if !crate::context_store::ContextStore::db_path(workspace).exists() {
        return json!({ "enabled": true, "detailCode": "not-created-yet" });
    }
    let d = doctor(workspace);
    json!({
        "enabled": true,
        "rows": d.rows,
        "dbBytes": d.db_bytes,
        "lastCreated": d.last_created,
    })
}

/// TTL(일) 초과 행 정리 — 원본 `Purge`. `purge_days` 이하의 행만 남긴다.
/// 0 이면 전부 남긴다. 정리한 행 수를 반환.
pub fn purge(workspace: &Path, purge_days: u64) -> u64 {
    if purge_days == 0 {
        return 0;
    }
    match crate::context_store::ContextStore::open(workspace) {
        Ok(mut store) => store.purge_older_than(purge_days),
        Err(_) => 0,
    }
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_push_and_query() {
        let mut l = MessageLedger::new();
        l.push("user", "hello", "", 1);
        l.push("assistant", "hi", "", 1);
        l.push("tool", "result", "tc-1", 2);
        assert_eq!(l.len(), 3);
        assert_eq!(l.of_turn(1).len(), 2);
        assert_eq!(l.tail(2)[0].role, "assistant");
        assert_eq!(l.tail(2)[1].tool_call_id, "tc-1");
    }

    #[test]
    fn doctor_reports_rows() {
        let dir = std::env::temp_dir().join(format!("connect-ledger-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let d = doctor(&dir);
        assert_eq!(d.rows, 0);
        assert_eq!(d.db_bytes, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 배선 검증 — 꺼져 있으면 진단이 저장소를 열지 않고 **만들지도 않는다**.
    #[test]
    fn doctor_json_off_does_not_touch_the_store() {
        let dir = std::env::temp_dir().join(format!("connect-ledger-off-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let v = doctor_json(&json!({}), &dir);
        assert_eq!(v["enabled"], false);
        assert_eq!(v["detailCode"], "setting-off");
        assert!(
            !crate::storage::root(&dir).join("context-store.db").exists(),
            "진단이 저장소를 만들면 안 된다"
        );
        // 켜져 있어도 아직 없으면 생성하지 않고 그 코드만 말한다 (원본 createIfMissing: false).
        let v = doctor_json(&json!({ "contextStore": { "enabled": true } }), &dir);
        assert_eq!(v["detailCode"], "not-created-yet");
        assert!(
            !crate::storage::root(&dir).join("context-store.db").exists(),
            "진단이 저장소를 만들면 안 된다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 배선 검증 — 켜져 있으면 실제 저장소 숫자를 보고서에 싣는다.
    #[test]
    fn doctor_json_reports_store_numbers() {
        let dir = std::env::temp_dir().join(format!("connect-ledger-on-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let store = crate::context_store::ContextStore::open(&dir).unwrap();
        store
            .store("s1", "tool", "read_file", "code", "hello ledger", "")
            .unwrap();
        drop(store);
        let v = doctor_json(&json!({ "contextStore": { "enabled": true } }), &dir);
        assert_eq!(v["enabled"], true);
        assert_eq!(v["rows"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_zero_is_noop() {
        let dir = std::env::temp_dir().join(format!("connect-ledger2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        assert_eq!(purge(&dir, 0), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

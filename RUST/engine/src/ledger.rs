//! 컨텍스트 저장소 진단 — 원본 `src/engine/contextStore/` 의 `ContextStoreDoctor`.

use serde_json::{json, Value};
use std::path::Path;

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
    if !crate::context_store::enabled(settings_raw) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let v = doctor_json(&json!({ "contextStore": { "enabled": false } }), &dir);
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

    /// 적지 않으면 저장은 켜져 있다 — 진단도 그렇게 말해야 한다.
    #[test]
    fn doctor_json_reports_the_store_as_on_when_the_setting_is_absent() {
        let dir = std::env::temp_dir().join(format!("connect-ledger-default-{}", uuid::Uuid::new_v4()));
        assert_eq!(doctor_json(&json!({}), &dir)["enabled"], true);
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

}

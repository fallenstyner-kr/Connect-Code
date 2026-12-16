//! C4.4·C4.3 — 원본 `src/engine/runtime` 의 실행 되돌리기·턴 회상 핵심(순수·동기판).
//!
//! - **RunUndoManager** — 체크포인트 상태 전이 + `is_interrupted_checkpoint` + `plan_restore` + `is_conflict`.
//! - **TurnRecall** — 예산 기반 whole-item 회상 선택(점수 순, 큰 항목 건너뜀, 생략 카운트).
//!
//! 원본의 파일 IO·프로세스 체크·SQLite는 재구현하지 않는다 — 순수·결정적 판정만.

use serde_json::Value;

// ================================================================ RunUndoManager (C4.4)

/// 체크포인트 상태 — 원본 `UndoCheckpointStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UndoStatus {
    Open,
    Committed,
    Undone,
    Redone,
    Discarded,
}

impl Default for UndoStatus {
    fn default() -> Self {
        UndoStatus::Open
    }
}

impl UndoStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            UndoStatus::Open => "open",
            UndoStatus::Committed => "committed",
            UndoStatus::Undone => "undone",
            UndoStatus::Redone => "redone",
            UndoStatus::Discarded => "discarded",
        }
    }

    /// G-08 (p9) 배선용 — 문자열 파싱 (undo.rs Checkpoint 가 JSON 에서 읽는다).
    pub fn from_str(s: &str) -> Self {
        match s {
            "open" => UndoStatus::Open,
            "undone" => UndoStatus::Undone,
            "redone" => UndoStatus::Redone,
            "discarded" => UndoStatus::Discarded,
            _ => UndoStatus::Committed,
        }
    }
}

/// 실행 되돌리기 체크포인트 — 원본 `UndoCheckpoint`(핵심 필드).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct UndoCheckpoint {
    pub id: String,
    pub session_id: String,
    #[serde(default)]
    pub status: UndoStatus,
    pub created_at: String,
    /// 소유 프로세스 pid(없으면 옛 기록).
    #[serde(default)]
    pub owner_pid: Option<u32>,
    /// 소유 호스트(없으면 옛 기록).
    #[serde(default)]
    pub owner_host: Option<String>,
    /// 소유 인스턴스.
    #[serde(default)]
    pub owner_instance: Option<String>,
    /// 커밋 실패로 소유 프로세스가 더는 끝내지 않음.
    #[serde(default)]
    pub abandoned: bool,
}

/// 중단된 체크포인트 판정 — 원본 `isInterruptedCheckpoint`(순수판).
/// - status != open → false
/// - abandoned → true
/// - owner_pid 없음(옛 기록) → false
/// - owner_host 다름(다른 호스트) → false(판정 안 함)
/// - owner_pid == 현재 pid → 인스턴스 다르면 true
/// - owner_pid != 현재 pid → 프로세스 죽으면 true
pub fn is_interrupted_checkpoint(
    cp: &UndoCheckpoint,
    current_pid: u32,
    current_host: &str,
    current_instance: &str,
    other_process_alive: impl Fn(u32) -> bool,
) -> bool {
    if cp.status != UndoStatus::Open {
        return false;
    }
    if cp.abandoned {
        return true;
    }
    let Some(owner_pid) = cp.owner_pid else {
        return false; // 옛 기록.
    };
    if let Some(host) = &cp.owner_host {
        if host != current_host {
            return false; // 다른 호스트 — 판정 안 함.
        }
    }
    if owner_pid == current_pid {
        return cp.owner_instance.as_deref() != Some(current_instance);
    }
    !other_process_alive(owner_pid)
}

/// 되돌리기 후보 — 원본 `planRestore`(undo: committed/redone/interrupted, redo: undone).
/// `interrupted` 판정은 외부에서 계산해서 전달.
pub fn plan_restore<'a>(
    checkpoints: &'a [UndoCheckpoint],
    action: &str,
    session_id: Option<&str>,
    is_interrupted: impl Fn(&UndoCheckpoint) -> bool,
) -> Option<&'a UndoCheckpoint> {
    let candidates: Vec<&'a UndoCheckpoint> = checkpoints
        .iter()
        .filter(|c| {
            if let Some(sid) = session_id {
                if c.session_id != sid {
                    return false;
                }
            }
            match action {
                "undo" => {
                    c.status == UndoStatus::Committed
                        || c.status == UndoStatus::Redone
                        || is_interrupted(c)
                }
                "redo" => c.status == UndoStatus::Undone,
                _ => false,
            }
        })
        .collect();
    // undo 는 가장 최근에 만든 것부터. redo 는 그 반대 순서다 — 되돌린 것 중 가장 먼저 만든 것이
    // 가장 나중에 되돌린 것이다(BUG-005: 최신을 고르면 중간 상태가 되거나 충돌로 막혔다).
    let by_time = |a: &&&UndoCheckpoint, b: &&&UndoCheckpoint| a.created_at.cmp(&b.created_at);
    if action == "redo" {
        candidates.iter().min_by(by_time).copied()
    } else {
        candidates.iter().max_by(by_time).copied()
    }
}

/// 충돌 판정 — 원본 `isConflict`.
/// - expected 없음 + 현재 있음 → 충돌
/// - expected 있음 + 현재 없음 → 충돌
/// - expected sha 없음(내용 미포착) → 충돌(안전하게 검증 불가)
/// - sha 다름 → 충돌
pub fn is_conflict(expected_exists: bool, expected_sha: Option<&str>, current_sha: Option<&str>) -> bool {
    if !expected_exists {
        return current_sha.is_some();
    }
    if current_sha.is_none() {
        return true;
    }
    if expected_sha.is_none() {
        return true;
    }
    current_sha != expected_sha
}

// ================================================================ TurnRecall (C4.3)

/// 회상 항목 — 원본 `RecallItem`(핵심 필드).
#[derive(Debug, Clone)]
pub struct RecallItem {
    pub source_type: String,
    pub source_id: String,
    pub score: f64,
    pub bytes: usize,
}

/// 회상 선택 결과.
#[derive(Debug, Clone, Default)]
pub struct RecallSelection {
    pub selected: Vec<RecallItem>,
    pub omitted: usize,
}

/// 예산 기반 whole-item 회상 선택 — 원본 `buildTurnRecall` 핵심.
/// - 점수 내림차순 정렬.
/// - 점수 < min_score 인 항목 제외.
/// - whole-item: 남은 예산보다 큰 항목은 건너뜀(자르지 않음).
/// - 세션당 1회: 이미 delivered 인 (source_type, source_id) 제외.
/// 회상 블록 렌더 — 원본 `buildTurnRecall` 의 출력 규칙 (명세 고정 헤더·출처 줄·펜스).
/// `material` 은 (id, role/종류, seq, 시각, 본문). 펜스는 본문에서 가장 긴 백틱 줄보다 길게 (CommonMark).
pub fn render_recall_block(
    max_bytes: usize,
    items: &[RecallItem],
    material: &dyn Fn(&RecallItem) -> Option<(String, String, u64, String, String)>,
) -> String {
    const RECALL_HEADER: &str =
        "Earlier context related to this request, recalled from the context store:";
    let bytes_of = |s: &str| s.as_bytes().len();
    let mut lines: Vec<String> = vec![RECALL_HEADER.to_string()];
    let mut used = bytes_of(RECALL_HEADER) + 1;
    for item in items {
        let Some((id, role, seq, at, text)) = material(item) else {
            continue;
        };
        let source = format!("[{id} · {role} · seq {seq} · {at}]");
        let longest_run = text
            .lines()
            .map(|l| l.trim_start().chars().take_while(|c| *c == '`').count())
            .max()
            .unwrap_or(0);
        let fence = "`".repeat(std::cmp::max(3, longest_run + 1));
        let entry = format!("{source}\n{fence}\n{text}\n{fence}");
        // Q-03: 예산이 헤더보다 작아도(설정값 `recall.maxBytes`) 뺄셈이 넘치지 않게 한다.
        let entry = if bytes_of(&entry) + 1 > max_bytes.saturating_sub(bytes_of(RECALL_HEADER)) {
            // 한 항목이 예산보다 크다 — 포인터 줄 (ID · 바이트 수).
            format!("{source} {} bytes", text.as_bytes().len())
        } else {
            entry
        };
        if used + bytes_of(&entry) + 1 > max_bytes {
            break; // 예산 초과 — 이 항목부터는 담지 않는다 (송신 게이트가 먼저 빠지는 분).
        }
        used += bytes_of(&entry) + 1;
        lines.push(entry);
    }
    if lines.len() == 1 {
        return String::new();
    }
    lines.join("\n")
}

pub fn select_recall_items(
    items: &[RecallItem],
    max_bytes: usize,
    min_score: f64,
    delivered: &std::collections::HashSet<(String, String)>,
) -> RecallSelection {
    let mut sorted: Vec<&RecallItem> = items
        .iter()
        .filter(|i| i.score >= min_score)
        .filter(|i| !delivered.contains(&(i.source_type.clone(), i.source_id.clone())))
        .collect();
    sorted.sort_by(|a, b| b.score.total_cmp(&a.score));

    let mut remaining = max_bytes;
    let mut selected = Vec::new();
    let mut omitted = 0;
    for item in sorted {
        if item.bytes <= remaining {
            selected.push(item.clone());
            remaining -= item.bytes;
        } else {
            omitted += 1; // 예산보다 큼 — 건너뜀(자르지 않음).
        }
    }
    RecallSelection {
        selected,
        omitted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cp(status: UndoStatus, created: &str) -> UndoCheckpoint {
        UndoCheckpoint {
            id: "c1".into(),
            session_id: "s1".into(),
            status,
            created_at: created.into(),
            owner_pid: None,
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        }
    }

    #[test]
    fn interrupted_rules() {
        // committed — false.
        let c = cp(UndoStatus::Committed, "2026-01-01T00:00:00Z");
        assert!(!is_interrupted_checkpoint(&c, 1, "h", "i", |_| true));
        // open + abandoned — true.
        let mut c2 = cp(UndoStatus::Open, "2026-01-01T00:00:00Z");
        c2.abandoned = true;
        assert!(is_interrupted_checkpoint(&c2, 1, "h", "i", |_| true));
        // open + owner_pid 없음(옛 기록) — false.
        let c3 = cp(UndoStatus::Open, "2026-01-01T00:00:00Z");
        assert!(!is_interrupted_checkpoint(&c3, 1, "h", "i", |_| true));
        // open + 다른 호스트 — false.
        let mut c4 = cp(UndoStatus::Open, "2026-01-01T00:00:00Z");
        c4.owner_pid = Some(99);
        c4.owner_host = Some("other".into());
        assert!(!is_interrupted_checkpoint(&c4, 1, "h", "i", |_| false));
        // open + 같은 호스트 + pid 죽음 — true.
        let mut c5 = cp(UndoStatus::Open, "2026-01-01T00:00:00Z");
        c5.owner_pid = Some(99);
        c5.owner_host = Some("h".into());
        assert!(is_interrupted_checkpoint(&c5, 1, "h", "i", |_| false));
        // open + 같은 pid + 인스턴스 다름 — true.
        let mut c6 = cp(UndoStatus::Open, "2026-01-01T00:00:00Z");
        c6.owner_pid = Some(1);
        c6.owner_host = Some("h".into());
        c6.owner_instance = Some("other".into());
        assert!(is_interrupted_checkpoint(&c6, 1, "h", "i", |_| true));
    }

    #[test]
    fn plan_restore_undo_redo() {
        let cps = vec![
            cp(UndoStatus::Committed, "2026-01-01T00:00:00Z"),
            cp(UndoStatus::Undone, "2026-01-02T00:00:00Z"),
            cp(UndoStatus::Committed, "2026-01-03T00:00:00Z"),
        ];
        // undo — 최신 committed.
        let u = plan_restore(&cps, "undo", None, |_| false);
        assert!(u.is_some());
        assert_eq!(u.unwrap().created_at, "2026-01-03T00:00:00Z");
        // redo — 가장 나중에 되돌린 것(되돌린 것 중 가장 먼저 만든 것).
        let r = plan_restore(&cps, "redo", None, |_| false);
        assert!(r.is_some());
        assert_eq!(r.unwrap().created_at, "2026-01-02T00:00:00Z");
        let two_undone = vec![
            cp(UndoStatus::Undone, "2026-01-03T00:00:00Z"),
            cp(UndoStatus::Undone, "2026-01-02T00:00:00Z"),
        ];
        let r = plan_restore(&two_undone, "redo", None, |_| false);
        assert_eq!(r.unwrap().created_at, "2026-01-02T00:00:00Z");
        // session 필터 — 다른 세션만.
        let other = vec![cp(UndoStatus::Committed, "2026-01-01T00:00:00Z")];
        let none = plan_restore(&other, "undo", Some("s2"), |_| false);
        assert!(none.is_none());
    }

    #[test]
    fn plan_restore_interrupted() {
        let mut c = cp(UndoStatus::Open, "2026-01-01T00:00:00Z");
        c.abandoned = true;
        let cps = vec![c];
        // interrupted — undo 후보.
        let u = plan_restore(&cps, "undo", None, |cp| cp.abandoned);
        assert!(u.is_some());
    }

    #[test]
    fn is_conflict_rules() {
        // expected 없음 + 현재 있음 — 충돌.
        assert!(is_conflict(false, None, Some("sha1")));
        // expected 있음 + 현재 없음 — 충돌.
        assert!(is_conflict(true, Some("sha1"), None));
        // expected sha 없음 — 충돌(검증 불가).
        assert!(is_conflict(true, None, Some("sha1")));
        // sha 다름 — 충돌.
        assert!(is_conflict(true, Some("sha1"), Some("sha2")));
        // sha 같음 — 충돌 아님.
        assert!(!is_conflict(true, Some("sha1"), Some("sha1")));
        // 둘 다 없음 — 충돌 아님.
        assert!(!is_conflict(false, None, None));
    }

    #[test]
    fn recall_select_budget() {
        let items = vec![
            RecallItem {
                source_type: "msg".into(),
                source_id: "a".into(),
                score: 0.9,
                bytes: 100,
            },
            RecallItem {
                source_type: "msg".into(),
                source_id: "b".into(),
                score: 0.8,
                bytes: 200,
            },
            RecallItem {
                source_type: "msg".into(),
                source_id: "c".into(),
                score: 0.7,
                bytes: 50,
            },
        ];
        let delivered = std::collections::HashSet::new();
        // max 150: a(100) + c(50) = 150, b(200) 초과 → omitted.
        let sel = select_recall_items(&items, 150, 0.5, &delivered);
        assert_eq!(sel.selected.len(), 2);
        assert_eq!(sel.selected[0].source_id, "a");
        assert_eq!(sel.selected[1].source_id, "c");
        assert_eq!(sel.omitted, 1);
    }

    /// G-08 (p9) — 렌더 규칙 (명세): 고정 헤더 · 출처 줄 · 펜스 (본문 최장 백틱 줄보다 길게) ·
    /// 예산 초과 항목은 포인터 줄.
    /// Q-03 — 예산이 헤더보다 작아도 패닉하지 않고 빈 블록을 낸다.
    #[test]
    fn q03_render_recall_block_with_a_tiny_budget_does_not_underflow() {
        let items = vec![RecallItem { source_type: "message".into(), source_id: "m_1".into(), score: 0.9, bytes: 40 }];
        let material = |i: &RecallItem| Some((i.source_id.clone(), "assistant".to_string(), 1u64, "t".to_string(), "본문".to_string()));
        for budget in [0usize, 10, 69] {
            assert!(render_recall_block(budget, &items, &material).is_empty(), "{budget}");
        }
    }

    #[test]
    fn render_recall_block_rules() {
        let items = vec![
            RecallItem {
                source_type: "message".into(),
                source_id: "m_1".into(),
                score: 0.9,
                bytes: 40,
            },
            RecallItem {
                source_type: "message".into(),
                source_id: "m_2".into(),
                score: 0.6,
                bytes: 10_000,
            },
        ];
        let material = |i: &RecallItem| -> Option<(String, String, u64, String, String)> {
            let text = match i.source_id.as_str() {
                "m_1" => "본문 내용".to_string(),
                _ => "x".repeat(10_000),
            };
            Some((i.source_id.clone(), "assistant".into(), 7, "2026-11-16T00:00:00Z".into(), text))
        };
        let block = render_recall_block(1536, &items, &material);
        assert!(block.starts_with("Earlier context related to this request, recalled from the context store:"));
        assert!(block.contains("[m_1 · assistant · seq 7 · 2026-11-16T00:00:00Z]"));
        assert!(block.contains("\u{60}\u{60}\u{60}\n본문 내용\n\u{60}\u{60}\u{60}"), "3-백틱 펜스");
        // 예산보다 큰 항목 — 포인터 줄.
        assert!(block.contains("[m_2 · assistant · seq 7 · 2026-11-16T00:00:00Z] 10000 bytes"));
        // 본문에 긴 백틱 줄이 있으면 펜스가 길어진다 (CommonMark).
        let tricky = vec![RecallItem {
            source_type: "message".into(),
            source_id: "m_3".into(),
            score: 0.8,
            bytes: 60,
        }];
        let material2 = |_i: &RecallItem| -> Option<(String, String, u64, String, String)> {
            Some(("m_3".into(), "assistant".into(), 1, "t".into(), "````code````".into()))
        };
        let block2 = render_recall_block(1536, &tricky, &material2);
        // 최장 백틱 줄 4개 → 펜스 5개 (max(3, 4+1)).
        let fence5 = "`".repeat(5);
        assert!(block2.contains(&format!("{fence5}\n````code````\n{fence5}")));
        // 헤더만 — 담을 것이 없으면 빈 문자열.
        assert!(render_recall_block(1536, &[], &material).is_empty());
    }

    #[test]
    fn recall_select_min_score_and_delivered() {
        let items = vec![
            RecallItem {
                source_type: "msg".into(),
                source_id: "a".into(),
                score: 0.9,
                bytes: 100,
            },
            RecallItem {
                source_type: "msg".into(),
                source_id: "b".into(),
                score: 0.3,
                bytes: 100,
            },
        ];
        // min_score 0.5 — b 제외.
        let delivered = std::collections::HashSet::new();
        let sel = select_recall_items(&items, 1000, 0.5, &delivered);
        assert_eq!(sel.selected.len(), 1);
        assert_eq!(sel.selected[0].source_id, "a");
        // a delivered — 제외.
        let mut delivered2 = std::collections::HashSet::new();
        delivered2.insert(("msg".to_string(), "a".to_string()));
        let sel2 = select_recall_items(&items, 1000, 0.5, &delivered2);
        assert_eq!(sel2.selected.len(), 0);
    }
}

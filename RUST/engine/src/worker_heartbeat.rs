//! 워커 하트비트 — 원본 `src/engine/runtime` 의 `WorkerHeartbeat`(서브에이전트 liveness) 핵심.
//!
//! 백그라운드 워커(서브에이전트)의 **마지막 하트비트 시각**을 추적하고,
//! 임계 시간 내 하트비트가 없으면 **stale**(죽은 것으로 간주) 판정한다.
//! `background.rs`(작업 큐) 와 별개로 자기 완결적·테스트 가능하다.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// 워커 하트비트 추적기 — 원본 `WorkerHeartbeat`.
#[derive(Debug, Default)]
pub struct WorkerHeartbeats {
    /// 워커 id → 마지막 하트비트 시각.
    beats: BTreeMap<String, Instant>,
    /// 이 시간 이상 없으면 stale.
    stale_after: Duration,
}

impl WorkerHeartbeats {
    pub fn new(stale_after: Duration) -> Self {
        WorkerHeartbeats {
            beats: BTreeMap::new(),
            stale_after,
        }
    }

    /// 하트비트 기록(새 워커는 등록).
    pub fn beat(&mut self, id: &str) {
        self.beats.insert(id.to_string(), Instant::now());
    }

    /// 워커 제거(종료).
    pub fn remove(&mut self, id: &str) {
        self.beats.remove(id);
    }

    /// stale(임계 시간 내 하트비트 없음) 여부. 미등록은 `false`.
    pub fn is_stale(&self, id: &str) -> bool {
        match self.beats.get(id) {
            Some(t) => t.elapsed() > self.stale_after,
            None => false,
        }
    }

    /// stale 워커 id 목록(오름차순).
    pub fn stale(&self) -> Vec<String> {
        self.beats
            .iter()
            .filter(|(_, t)| t.elapsed() > self.stale_after)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// 활성 워커 수.
    pub fn len(&self) -> usize {
        self.beats.len()
    }

    pub fn is_empty(&self) -> bool {
        self.beats.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_worker_not_stale() {
        let mut h = WorkerHeartbeats::new(Duration::from_millis(200));
        h.beat("w1");
        assert!(!h.is_stale("w1"));
        assert!(h.stale().is_empty());
        assert_eq!(h.len(), 1);
        // 미등록 — false.
        assert!(!h.is_stale("nope"));
    }

    #[test]
    fn stale_after_timeout_and_beat_resets() {
        let mut h = WorkerHeartbeats::new(Duration::from_millis(50));
        h.beat("w1");
        std::thread::sleep(Duration::from_millis(80));
        assert!(h.is_stale("w1"));
        assert_eq!(h.stale(), vec!["w1".to_string()]);
        // 하트비트 재기록 — 다시 fresh.
        h.beat("w1");
        assert!(!h.is_stale("w1"));
        // 제거 — 활성 아님.
        h.remove("w1");
        assert!(h.is_empty());
        assert!(!h.is_stale("w1"));
    }
}

//! plan/02 §B.3(2026-12-05) — 동일 파일·범위 재읽기 단축 캐시(qwen-code `FileReadCache` 대응).
//!
//! `read_file`이 같은 파일을 같은 `(offset, limit)`으로 다시 읽으려 할 때, 디스크의
//! `(len, mtime_nanos)`이 지난번과 같고 그 내용이 아직 대화 히스토리에 남아 있다면
//! (`resident_in_history`) 디스크 재읽기·FTS5 재색인 없이 "달라지지 않았다"만 돌려줄 수 있다.
//!
//! `resident_in_history`는 이 모듈이 스스로 알 수 없다 — 호출자가
//! 1) `read_file` 성공 직후 [`FileReadCache::mark_read`]로 켜고,
//! 2) 압축([`crate::compact`])이 그 tool 결과를 히스토리에서 지우면 [`FileReadCache::mark_evicted`]로 끈다.
//!
//! **배선(2026-12-06, plan/02 §B.3 마무리)**: `ToolExecutor::execute`(`tools.rs`)가 `read_file`
//! 직전에 `stat`만으로 조회해 캐시 적중 시 디스크 재읽기 없이 `unchanged: true`를 돌려주고,
//! 성공한 실제 읽기 뒤에는 [`FileReadCache::mark_read`]를 호출한다. 퇴거는 `compact.rs`의
//! `preflight_gate_with_options`가 압축 전후로 `read_file` 결과(assistant `tool_calls`로
//! 역추적한 경로)의 내용이 살아남았는지 비교해 `PreflightGate::evicted_read_paths`에 담고,
//! `agent.rs`가 그 경로들로 [`FileReadCache::mark_evicted`](`ToolExecutor::mark_file_evicted`
//! 경유)를 호출한다 — 두 지점이 같은 커밋에 들어 있다(아래 모듈의 LRU/서명 비교 로직 자체는
//! 바뀌지 않았다).

use std::collections::{HashMap, VecDeque};

/// LRU 상한 — qwen-code `FileReadCache`와 동일하게 4,096건.
const MAX_ENTRIES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    len: u64,
    mtime_nanos: u128,
    offset: usize,
    limit: Option<usize>,
    resident_in_history: bool,
    /// "바뀌지 않음" 짧은 답을 이미 준 읽기 — 그래도 다시 읽으면 내용을 준다. 안 그러면 내용을 찾지 못한
    /// 모델이 같은 읽기를 되풀이하다 도구 반복으로 멈춘다.
    shortcut_used: bool,
}

impl Entry {
    fn is_same_read(&self, len: u64, mtime_nanos: u128, offset: usize, limit: Option<usize>) -> bool {
        self.resident_in_history && self.len == len && self.mtime_nanos == mtime_nanos && self.offset == offset && self.limit == limit
    }
}

/// 경로 정규화 — Windows는 대소문자를 구분하지 않으므로 소문자로 통일하고, 구분자를 `/`로 맞춘다.
fn cache_key(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

/// `read_file` 재읽기 단축 캐시.
#[derive(Debug, Default)]
pub struct FileReadCache {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
}

impl FileReadCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 지난번과 같은 `(len, mtime_nanos, offset, limit)`이고 아직 히스토리에 남아 있으면 `true`
    /// — 호출자는 디스크를 다시 읽지 않고 `file_unchanged` 짧은 응답을 돌려줄 수 있다.
    pub fn is_unchanged(
        &self,
        path: &str,
        len: u64,
        mtime_nanos: u128,
        offset: usize,
        limit: Option<usize>,
    ) -> bool {
        let Some(e) = self.entries.get(&cache_key(path)) else {
            return false;
        };
        !e.shortcut_used && e.is_same_read(len, mtime_nanos, offset, limit)
    }

    /// 이 파일의 짧은 답을 모델에게 줬다 — 같은 읽기가 또 오면 [`Self::is_unchanged`] 가 거짓이 된다.
    pub fn mark_shortcut_used(&mut self, path: &str) {
        if let Some(e) = self.entries.get_mut(&cache_key(path)) {
            e.shortcut_used = true;
        }
    }

    /// `read_file` 성공 직후 호출 — 이 범위가 지금부터 히스토리에 남아 있다고 기록한다.
    /// 상한을 넘으면 가장 오래전에 기록된 파일부터 퇴거한다(LRU).
    pub fn mark_read(&mut self, path: &str, len: u64, mtime_nanos: u128, offset: usize, limit: Option<usize>) {
        let key = cache_key(path);
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
            while self.order.len() > MAX_ENTRIES {
                let Some(oldest) = self.order.pop_front() else { break };
                self.entries.remove(&oldest);
            }
        }
        // 짧은 답을 무시하고 다시 읽은 것이면 그 사실을 이어 간다.
        let shortcut_used = self.entries.get(&key).is_some_and(|e| e.shortcut_used && e.is_same_read(len, mtime_nanos, offset, limit));
        self.entries.insert(
            key,
            Entry { len, mtime_nanos, offset, limit, resident_in_history: true, shortcut_used },
        );
    }

    /// 압축이 이 파일의 `read_file` 결과를 히스토리에서 지웠다 — 다음부터는 실제로 다시 읽어야 한다.
    /// 캐시에 그 파일이 없으면(애초에 캐시되지 않았던 파일) 조용히 아무 일도 하지 않는다.
    pub fn mark_evicted(&mut self, path: &str) {
        if let Some(e) = self.entries.get_mut(&cache_key(path)) {
            e.resident_in_history = false;
        }
    }

    /// 수동·오버플로 압축 등 전체 이력 재구축 시 모든 캐시 항목을 비활성화한다.
    pub fn mark_all_evicted(&mut self) {
        for e in self.entries.values_mut() {
            e.resident_in_history = false;
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_unchanged_only_after_mark_read_with_identical_signature() {
        let mut c = FileReadCache::new();
        assert!(!c.is_unchanged("a.txt", 10, 1, 1, None), "읽은 적 없으면 모른다로 봐야 한다");

        c.mark_read("a.txt", 10, 1, 1, None);
        assert!(c.is_unchanged("a.txt", 10, 1, 1, None));
        assert!(!c.is_unchanged("a.txt", 11, 1, 1, None), "길이가 다르면 바뀐 것으로 본다");
        assert!(!c.is_unchanged("a.txt", 10, 2, 1, None), "mtime 이 다르면 바뀐 것으로 본다");
        assert!(!c.is_unchanged("a.txt", 10, 1, 2, None), "offset 이 다르면 같은 범위가 아니다");
        assert!(!c.is_unchanged("a.txt", 10, 1, 1, Some(50)), "limit 이 다르면 같은 범위가 아니다");
    }

    #[test]
    fn mark_evicted_turns_off_the_unchanged_shortcut_until_read_again() {
        let mut c = FileReadCache::new();
        c.mark_read("a.txt", 10, 1, 1, None);
        assert!(c.is_unchanged("a.txt", 10, 1, 1, None));

        c.mark_evicted("a.txt");
        assert!(!c.is_unchanged("a.txt", 10, 1, 1, None), "퇴거된 뒤에는 다시 읽어야 한다");

        c.mark_read("a.txt", 10, 1, 1, None);
        assert!(c.is_unchanged("a.txt", 10, 1, 1, None), "다시 읽으면 단축 응답이 복구된다");
    }

    #[test]
    fn the_shortcut_is_given_once_until_the_file_or_history_changes() {
        let mut c = FileReadCache::new();
        c.mark_read("a.txt", 10, 1, 1, None);
        c.mark_shortcut_used("a.txt");
        assert!(!c.is_unchanged("a.txt", 10, 1, 1, None));
        c.mark_read("a.txt", 10, 1, 1, None);
        assert!(!c.is_unchanged("a.txt", 10, 1, 1, None), "무시하고 다시 읽은 파일은 계속 내용을 준다");
        c.mark_read("a.txt", 11, 2, 1, None);
        assert!(c.is_unchanged("a.txt", 11, 2, 1, None), "파일이 바뀌면 처음부터");
        c.mark_shortcut_used("a.txt");
        c.mark_all_evicted();
        c.mark_read("a.txt", 11, 2, 1, None);
        assert!(c.is_unchanged("a.txt", 11, 2, 1, None), "압축으로 지운 뒤에도 처음부터");
    }

    #[test]
    fn evicting_an_unseen_path_is_a_harmless_no_op() {
        let mut c = FileReadCache::new();
        c.mark_evicted("never-read.txt"); // 패닉하지 않아야 한다.
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn path_lookup_is_separator_normalized() {
        let mut c = FileReadCache::new();
        c.mark_read("sub\\a.txt", 5, 1, 1, None);
        assert!(c.is_unchanged("sub/a.txt", 5, 1, 1, None), "구분자가 달라도 같은 파일로 봐야 한다");
    }

    #[test]
    fn lru_cap_evicts_the_oldest_entry_first() {
        let mut c = FileReadCache::new();
        for i in 0..(MAX_ENTRIES + 5) {
            c.mark_read(&format!("f{i}.txt"), 1, 1, 1, None);
        }
        assert_eq!(c.len(), MAX_ENTRIES);
        assert!(!c.is_unchanged("f0.txt", 1, 1, 1, None), "가장 오래된 항목은 퇴거됐어야 한다");
        let last = MAX_ENTRIES + 4;
        assert!(c.is_unchanged(&format!("f{last}.txt"), 1, 1, 1, None), "최근 항목은 남아 있어야 한다");
    }
}

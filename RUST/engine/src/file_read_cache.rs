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
//! **2026-12-05 구현 범위**: 이 캐시 구조체·조회/갱신 API는 완성했지만, `ToolExecutor::execute`의
//! `read_file` 경로에 실제로 연결하지는 않았다(미배선) — 연결하려면 `agent.rs`가 `read_file` 성공
//! 뒤 `mark_read`를 부르고, `compact.rs`의 Stage 1 압축이 해당 `read_file` 결과를 지울 때
//! `mark_evicted`를 부르는 두 지점이 **같은 라운드에 함께** 맞아야 한다 — 한쪽만 배선하면
//! "압축으로 비워진 파일을 모델이 다시 읽으려 하는데 디스크 대신 캐시가 거짓으로 '안 바뀜'을
//! 돌려줄" 위험이 생긴다(모델에게 내용을 잘못 숨기는 것). 이번 라운드는 plan/03 §3.5(히스테리시스
//! 마이크로 압축)의 퇴거 신호와 짝지어야 안전하므로, 그 작업을 마친 뒤 이어서 배선한다.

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
        e.resident_in_history
            && e.len == len
            && e.mtime_nanos == mtime_nanos
            && e.offset == offset
            && e.limit == limit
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
        self.entries.insert(
            key,
            Entry { len, mtime_nanos, offset, limit, resident_in_history: true },
        );
    }

    /// 압축이 이 파일의 `read_file` 결과를 히스토리에서 지웠다 — 다음부터는 실제로 다시 읽어야 한다.
    /// 캐시에 그 파일이 없으면(애초에 캐시되지 않았던 파일) 조용히 아무 일도 하지 않는다.
    pub fn mark_evicted(&mut self, path: &str) {
        if let Some(e) = self.entries.get_mut(&cache_key(path)) {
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

//! Second Brain 벡터·그래프 — 원본 `src/engine/runtime` 의 `BrainEmbedder`/`BrainVectorStore`/`BrainGraph` 핵심.
//!
//! `brain.rs`(키워드 점수) 와 별개로:
//! - `BrainEmbedder` — 텍스트를 **토큰 빈도 벡터**로 임베딩(외부 API 없음, 자기 완결).
//! - `BrainVectorStore` — 임베딩 저장 + **코사인 유사도** 검색.
//! - `BrainGraph` — 노트 간 **공통 태그** 기반 인접 그래프(이웃 조회).
//!
//! 원본의 `OpenKbCompiler`/`BrainVectorStore`(외부 임베딩 API) 는 재구현하지 않는다.
//! 토큰 빈도 + 코사인으로 대체(외부 의존성 없음).

use std::collections::HashMap;

/// 임베딩 — 토큰 → 가중도. 원본 `BrainEmbedder` 의 lightweight 대체.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Embedding {
    /// 토큰 → 빈도(가중도).
    pub weights: HashMap<String, f64>,
}

impl Embedding {
    /// 두 임베딩의 **코사인 유사도** — 0.0~1.0.
    pub fn cosine_similarity(&self, other: &Embedding) -> f64 {
        let dot: f64 = self
            .weights
            .iter()
            .map(|(k, v)| v * other.weights.get(k).copied().unwrap_or(0.0))
            .sum();
        let mag_a: f64 = self.weights.values().map(|v| v * v).sum::<f64>().sqrt();
        let mag_b: f64 = other.weights.values().map(|v| v * v).sum::<f64>().sqrt();
        if mag_a == 0.0 || mag_b == 0.0 {
            0.0
        } else {
            dot / (mag_a * mag_b)
        }
    }
}

/// 임베더 — 원본 `BrainEmbedder`.
pub struct BrainEmbedder;

impl BrainEmbedder {
    /// 텍스트 → 토큰 빈도 임베딩.
    pub fn embed(text: &str) -> Embedding {
        let mut weights: HashMap<String, f64> = HashMap::new();
        for tok in text
            .to_lowercase()
            .split_whitespace()
            .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
            .filter(|t| !t.is_empty())
        {
            *weights.entry(tok).or_insert(0.0) += 1.0;
        }
        Embedding { weights }
    }
}

/// 항목이 많으면 코어에 나눠 처리한다. 결과는 입력 순서 그대로다.
pub(crate) fn map_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let size = items.len().div_ceil(workers).max(1);
    let work = &work;
    std::thread::scope(|scope| {
        let parts: Vec<_> = items.chunks(size).map(|part| scope.spawn(move || part.iter().map(work).collect::<Vec<R>>())).collect();
        parts.into_iter().flat_map(|p| p.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    })
}

/// 벡터 저장소 — 원본 `BrainVectorStore`.
#[derive(Debug, Clone)]
pub struct BrainVectorStore {
    /// id → 임베딩.
    entries: Vec<(String, Embedding)>,
}

impl BrainVectorStore {
    pub fn new() -> Self {
        BrainVectorStore {
            entries: Vec::new(),
        }
    }

    /// 임베딩 저장.
    pub fn add(&mut self, id: &str, text: &str) {
        self.entries
            .push((id.to_string(), BrainEmbedder::embed(text)));
    }

    /// 여러 글(`(id, 본문)`)을 한 번에 저장한다.
    pub fn from_texts(texts: &[(&str, &str)]) -> Self {
        BrainVectorStore { entries: map_parallel(texts, |(id, text)| (id.to_string(), BrainEmbedder::embed(text))) }
    }

    /// 코사인 유사도 검색 — `limit` 개.
    pub fn search(&self, query: &str, limit: usize) -> Vec<(String, f64)> {
        let q = BrainEmbedder::embed(query);
        let mut scored: Vec<(String, f64)> = self
            .entries
            .iter()
            .map(|(id, e)| (id.clone(), q.cosine_similarity(e)))
            .filter(|(_, s)| *s > 0.0)
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit.max(1));
        scored
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Default for BrainVectorStore {
    fn default() -> Self {
        Self::new()
    }
}

/// 그래프 — 원본 `BrainGraph`.
#[derive(Debug, Clone)]
pub struct BrainGraph {
    /// id → 이웃 id 목록.
    adj: HashMap<String, Vec<String>>,
}

impl BrainGraph {
    pub fn new() -> Self {
        BrainGraph {
            adj: HashMap::new(),
        }
    }

    /// 두 노트를 연결(양방향).
    pub fn link(&mut self, a: &str, b: &str) {
        if a == b {
            return;
        }
        let (a_owned, b_owned) = (a.to_string(), b.to_string());
        let ea_exists = self.adj.get(&a_owned).map(|v| v.contains(&b_owned)).unwrap_or(false);
        let eb_exists = self.adj.get(&b_owned).map(|v| v.contains(&a_owned)).unwrap_or(false);
        if !ea_exists {
            self.adj.entry(a_owned.clone()).or_default().push(b_owned.clone());
        }
        if !eb_exists {
            self.adj.entry(b_owned).or_default().push(a_owned);
        }
    }

    /// 이웃 조회.
    pub fn neighbors(&self, id: &str) -> Vec<String> {
        self.adj.get(id).cloned().unwrap_or_default()
    }

    /// 공통 태그로 그래프 자동 구성 — `notes` 는 (id, tags).
    pub fn from_shared_tags(notes: &[(String, Vec<String>)]) -> Self {
        let mut g = BrainGraph::new();
        for i in 0..notes.len() {
            for j in (i + 1)..notes.len() {
                let shared = notes[i]
                    .1
                    .iter()
                    .any(|t| notes[j].1.iter().any(|t2| t == t2));
                if shared {
                    g.link(&notes[i].0, &notes[j].0);
                }
            }
        }
        g
    }

    pub fn node_count(&self) -> usize {
        self.adj.len()
    }
}

impl Default for BrainGraph {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_and_cosine() {
        let a = BrainEmbedder::embed("hello world hello");
        let b = BrainEmbedder::embed("hello world");
        let c = BrainEmbedder::embed("completely different text");
        let sim_ab = a.cosine_similarity(&b);
        let sim_ac = a.cosine_similarity(&c);
        assert!(sim_ab > 0.9, "similar texts should have high cosine: {sim_ab}");
        assert!(sim_ac < sim_ab, "different text should have lower cosine");
        // 빈 임베딩 — 0.
        let empty = BrainEmbedder::embed("");
        assert_eq!(a.cosine_similarity(&empty), 0.0);
    }

    #[test]
    fn vector_store_search() {
        let mut store = BrainVectorStore::new();
        store.add("n1", "rust cargo compile");
        store.add("n2", "python django web");
        store.add("n3", "rust tokio async");
        let results = store.search("rust async", 2);
        assert!(!results.is_empty());
        // n3(rust tokio async) 가 n1(rust cargo compile) 보다 높아야 함.
        assert_eq!(results[0].0, "n3");
        assert!(results[0].1 > 0.0);
    }

    #[test]
    fn graph_shared_tags() {
        let notes = vec![
            ("a".to_string(), vec!["rust".to_string(), "engine".to_string()]),
            ("b".to_string(), vec!["rust".to_string(), "cli".to_string()]),
            ("c".to_string(), vec!["python".to_string()]),
        ];
        let g = BrainGraph::from_shared_tags(&notes);
        // a-b 는 공통 태그(rust) 로 연결.
        assert!(g.neighbors("a").contains(&"b".to_string()));
        assert!(g.neighbors("b").contains(&"a".to_string()));
        // c 는 누구와도 안 연결.
        assert!(g.neighbors("c").is_empty());
        assert_eq!(g.node_count(), 2); // a, b 만.
    }
}

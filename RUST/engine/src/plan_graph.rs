//! 계획 그래프 — 원본 `src/engine/runtime` 의 `PlanGraph*.ts`/`PlanGraphNodes.ts` 핵심.
//!
//! 선형 phase(`plan.rs`)를 넘어 **의존성 그래프**로 계획을 표현한다:
//! - `PlanGraphNode` — id · 제목 · 의존(id 목록) · 상태.
//! - `PlanGraph` — 노드 저장, 사이클 감지, topological 순서,
//!   "지금 실행 가능한 노드"(의존 전부 done) 조회.
//!
//! `/plan-execute` 의 LLM 분해(`plan::decompose`)가 노드 목록을 만들고,
//! 이 그래프가 실행 순서를 정한다.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};

/// 노드 상태.
pub const PENDING: &str = "pending";
pub const RUNNING: &str = "running";
pub const DONE: &str = "done";
pub const FAILED: &str = "failed";

/// 한 그래프 노드 — 원본 `PlanGraphNodes`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct PlanGraphNode {
    pub id: String,
    pub title: String,
    /// 의존 노드 id — 이 노드가 시작 전에 완료되어야 하는 것들.
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default = "default_node_status")]
    pub status: String,
    #[serde(default)]
    pub note: String,
}

fn default_node_status() -> String {
    PENDING.into()
}

/// 계획 그래프 — 원본 `PlanGraph`.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct PlanGraph {
    #[serde(default)]
    pub nodes: Vec<PlanGraphNode>,
}

impl PlanGraph {
    pub fn new() -> Self {
        PlanGraph { nodes: Vec::new() }
    }

    /// 노드 추가 — id 중복이면 `Err`.
    pub fn add(&mut self, id: &str, title: &str, depends_on: Vec<String>) -> Result<(), String> {
        if self.nodes.iter().any(|n| n.id == id) {
            return Err(format!("duplicate node: {id}"));
        }
        // 의존 대상이 존재해야 한다.
        for d in &depends_on {
            if !self.nodes.iter().any(|n| n.id == *d) {
                return Err(format!("unknown dependency: {d}"));
            }
        }
        self.nodes.push(PlanGraphNode {
            id: id.to_string(),
            title: title.to_string(),
            depends_on,
            status: PENDING.into(),
            note: String::new(),
        });
        Ok(())
    }

    /// `id` 노드 조회.
    pub fn get(&self, id: &str) -> Option<&PlanGraphNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// 상태 갱신.
    pub fn set_status(&mut self, id: &str, status: &str, note: &str) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.status = status.to_string();
            n.note = note.to_string();
        }
    }

    /// 사이클 감지 — 있으면 `true`. DFS 색칠.
    pub fn has_cycle(&self) -> bool {
        let ids: HashSet<&str> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        let deps: HashMap<String, Vec<String>> = self
            .nodes
            .iter()
            .map(|n| {
                (
                    n.id.clone(),
                    n.depends_on
                        .iter()
                        .filter(|d| ids.contains(d.as_str()))
                        .cloned()
                        .collect(),
                )
            })
            .collect();
        let mut color: HashMap<String, u8> = HashMap::new(); // 0=white 1=gray 2=black
        for start in deps.keys() {
            if color.get(start).copied().unwrap_or(0) == 0 {
                if Self::dfs_cycle(start, &deps, &mut color) {
                    return true;
                }
            }
        }
        false
    }

    fn dfs_cycle(node: &str, deps: &HashMap<String, Vec<String>>, color: &mut HashMap<String, u8>) -> bool {
        color.insert(node.to_string(), 1);
        for d in deps.get(node).into_iter().flatten() {
            match color.get(d).copied().unwrap_or(0) {
                1 => return true, // gray — 사이클
                0 => {
                    if Self::dfs_cycle(d, deps, color) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        color.insert(node.to_string(), 2);
        false
    }

    /// topological 순서 — 원본 `PlanGraph` 의 실행 순서.
    /// 사이클이면 `Err`. Kahn 알고리즘.
    pub fn topological_order(&self) -> Result<Vec<String>, String> {
        if self.has_cycle() {
            return Err("cycle in plan graph".into());
        }
        // 진입도 — d 가 n 에 의존하면 d → n.
        let ids: HashSet<&str> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        let mut in_deg: HashMap<&str, usize> = self.nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
        let mut edges: HashMap<&str, Vec<&str>> = self.nodes.iter().map(|n| (n.id.as_str(), vec![])).collect();
        for n in &self.nodes {
            for d in &n.depends_on {
                if ids.contains(d.as_str()) {
                    *in_deg.entry(n.id.as_str()).or_insert(0) += 1;
                    edges.entry(d.as_str()).or_insert_with(Vec::new).push(n.id.as_str());
                }
            }
        }
        let mut queue: VecDeque<&str> = in_deg.iter().filter(|(_, &d)| d == 0).map(|(&id, _)| id).collect();
        let mut order: Vec<String> = Vec::new();
        while let Some(id) = queue.pop_front() {
            order.push(id.to_string());
            for &next in edges.get(id).into_iter().flatten() {
                if let Some(d) = in_deg.get_mut(next) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push_back(next);
                    }
                }
            }
        }
        if order.len() != self.nodes.len() {
            return Err("cycle in plan graph".into());
        }
        Ok(order)
    }

    /// 지금 실행 가능한 노드 — 의존 전부 `done` 인 `pending` 노드.
    pub fn ready_nodes(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter(|n| n.status == PENDING && n.depends_on.iter().all(|d| self.get(d).map(|x| x.status == DONE).unwrap_or(false)))
            .map(|n| n.id.clone())
            .collect()
    }

    /// 전체 완료 — 모든 노드 `done`.
    pub fn is_complete(&self) -> bool {
        self.nodes.iter().all(|n| n.status == DONE)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "nodes": self.nodes.len(),
            "ready": self.ready_nodes(),
            "complete": self.is_complete(),
            "order": self.topological_order().map_err(|e| e).unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_and_get() {
        let mut g = PlanGraph::new();
        g.add("a", "분석", vec![]).unwrap();
        g.add("b", "구현", vec!["a".into()]).unwrap();
        assert!(g.get("a").is_some());
        assert_eq!(g.get("b").unwrap().depends_on, vec!["a"]);
    }

    #[test]
    fn rejects_duplicate_and_unknown_dep() {
        let mut g = PlanGraph::new();
        g.add("a", "x", vec![]).unwrap();
        assert!(g.add("a", "y", vec![]).is_err());
        assert!(g.add("b", "z", vec!["nope".into()]).is_err());
    }

    #[test]
    fn topological_order_respects_deps() {
        let mut g = PlanGraph::new();
        g.add("a", "분석", vec![]).unwrap();
        g.add("b", "구현", vec!["a".into()]).unwrap();
        g.add("c", "검증", vec!["b".into()]).unwrap();
        let order = g.topological_order().unwrap();
        assert!(order.iter().position(|x| x == "a").unwrap() < order.iter().position(|x| x == "b").unwrap());
        assert!(order.iter().position(|x| x == "b").unwrap() < order.iter().position(|x| x == "c").unwrap());
    }

    #[test]
    fn detects_cycle() {
        let mut g = PlanGraph::new();
        // a→b→a 를 직접 만들 수 없으므로(unknown dep), 2단계로.
        g.add("a", "a", vec![]).unwrap();
        g.add("b", "b", vec!["a".into()]).unwrap();
        // b 가 a 에 의존, a 도 b 에 의존 — add 로는 못 하므로 노드 직접 수정.
        g.nodes[0].depends_on.push("b".into());
        assert!(g.has_cycle());
        assert!(g.topological_order().is_err());
    }

    #[test]
    fn ready_nodes_track_dependencies() {
        let mut g = PlanGraph::new();
        g.add("a", "a", vec![]).unwrap();
        g.add("b", "b", vec!["a".into()]).unwrap();
        assert_eq!(g.ready_nodes(), vec!["a"]);
        g.set_status("a", DONE, "");
        assert_eq!(g.ready_nodes(), vec!["b"]);
        g.set_status("b", DONE, "");
        assert!(g.is_complete());
        assert!(g.ready_nodes().is_empty());
    }
}

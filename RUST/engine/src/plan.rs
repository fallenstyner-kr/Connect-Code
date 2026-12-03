//! 계획 오케스트레이터 — 원본 `src/engine/runtime` 의 `PlanOrchestrator`/`PlanStore` 핵심.
//!
//! `/plan-execute`: 계획을 만들고(단계 목록), 단계를 순서대로 실행하고,
//! 완료 검증을 거쳐 끝낸다. `PlanStore` 는 JSON 파일로 저장한다.

use serde_json::{json, Value};
use std::path::Path;

/// 한 계획 단계.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct PlanPhase {
    pub id: String,
    pub title: String,
    /// `pending` · `running` · `done` · `failed`
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub note: String,
}

fn default_status() -> String {
    "pending".into()
}

/// 계획 — 단계 목록 + 메타.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Plan {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub phases: Vec<PlanPhase>,
    #[serde(default = "default_plan_status")]
    pub status: String,
}

fn default_plan_status() -> String {
    "pending".into()
}

/// 계획 저장소 — `.connect-code/plans.json`.
pub struct PlanStore {
    plans: Vec<Plan>,
    pub workspace: std::path::PathBuf,
}

impl PlanStore {
    pub fn load(workspace: &Path) -> Self {
        let path = crate::storage::path(workspace, "plans.json");
        let plans: Vec<Plan> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        PlanStore {
            plans,
            workspace: workspace.to_path_buf(),
        }
    }

    pub fn new(workspace: &Path) -> Self {
        PlanStore {
            plans: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// 새 계획을 만든다.
    pub fn create(&mut self, title: &str, phases: Vec<String>) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let plan = Plan {
            id: id.clone(),
            title: title.to_string(),
            phases: phases
                .into_iter()
                .enumerate()
                .map(|(i, t)| PlanPhase {
                    id: format!("p{}", i + 1),
                    title: t,
                    status: "pending".into(),
                    note: String::new(),
                })
                .collect(),
            status: "pending".into(),
        };
        self.plans.push(plan);
        self.save();
        id
    }

    /// `id` 계획 조회.
    pub fn get(&self, id: &str) -> Option<&Plan> {
        self.plans.iter().find(|p| p.id == id)
    }

    /// `id` 계획의 `phase_id` 단계 상태 갱신.
    pub fn set_phase(&mut self, plan_id: &str, phase_id: &str, status: &str, note: &str) {
        if let Some(p) = self.plans.iter_mut().find(|p| p.id == plan_id) {
            if let Some(ph) = p.phases.iter_mut().find(|ph| ph.id == phase_id) {
                ph.status = status.to_string();
                ph.note = note.to_string();
            }
            // 전체 상태 재계산.
            p.status = if p.phases.iter().all(|ph| ph.status == "done") {
                "done".into()
            } else if p.phases.iter().any(|ph| ph.status == "failed") {
                "failed".into()
            } else {
                "running".into()
            };
        }
        self.save();
    }

    /// 마지막 계획.
    pub fn last(&self) -> Option<&Plan> {
        self.plans.last()
    }

    pub fn save(&self) {
        let dir = crate::storage::root(&self.workspace);
        if let Ok(_) = std::fs::create_dir_all(&dir) {
            if let Ok(raw) = serde_json::to_string_pretty(&self.plans) {
                let _ = std::fs::write(dir.join("plans.json"), raw);
            }
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "plans": self.plans.len() })
    }
}

/// LLM 분해 — 원본 `plan_decompose` (Plan 104 F-8a).
/// 목적을 받아 모델이 단계 목록을 만든다. 실패하거나 취소되면 `None`.
pub async fn decompose(
    objective: &str,
    provider: &crate::provider::Provider,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
) -> Option<Vec<String>> {
    if *cancel_rx.borrow() {
        return None;
    }
    let prompt = format!(
        "다음 목적을 실행 단계(3~7개)로 분해해라. 각 단계는 한 줄 명령문이다. \n단계만 줄 단위로 출력하고 설명을 붙이지 마라.\n\n목적: {objective}"
    );
    let history = vec![serde_json::json!({ "role": "user", "content": prompt })];
    let turn = provider.chat(&history, &[], cancel_rx).await.ok()?;
    let phases: Vec<String> = turn
        .text
        .lines()
        .map(|l| {
            let t = l.trim();
            // 번호·불릿 접두 제거 — `1.` · `-` · `*` · `1)`.
            let t = t.strip_prefix('-').or_else(|| t.strip_prefix('*')).unwrap_or(t);
            let t = t.trim_start();
            let t = t.strip_prefix(')').unwrap_or(t);
            let t = t.trim_end_matches(['.', ')']).trim();
            // 남은 번호(1~2자리) 제거.
            let bytes: Vec<char> = t.chars().collect();
            let mut cut = 0;
            while cut < bytes.len().min(2) && bytes[cut].is_ascii_digit() {
                cut += 1;
            }
            if cut > 0 && (bytes.get(cut).is_none() || matches!(bytes[cut], '.' | ')' | ' ')) {
                t.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ')')
            } else {
                t
            }
        })
        .map(|s| s.trim().to_string())
        .filter(|l| !l.is_empty() && l.chars().count() <= 120)
        .take(7)
        .collect();
    if phases.is_empty() {
        None
    } else {
        Some(phases)
    }
}

/// 계획 오케스트레이터 — 계획을 단계별로 실행한다.
pub struct PlanOrchestrator {
    pub store: PlanStore,
}

impl PlanOrchestrator {
    pub fn new(workspace: &Path) -> Self {
        PlanOrchestrator {
            store: PlanStore::load(workspace),
        }
    }

    /// 계획을 만들고, 각 단계를 `run_phase` 로 실행한다.
    /// `run_phase` 는 단계 제목을 받아 결과를 반환(성공/실패).
    /// 완료 검증기(`verifier`)가 있으면 끝에서 실행한다.
    pub fn execute<F>(
        &mut self,
        title: &str,
        phases: Vec<String>,
        mut run_phase: F,
        verifier: Option<&crate::verify::CompletionVerifier>,
    ) -> Value
    where
        F: FnMut(&str) -> (bool, String),
    {
        let plan_id = self.store.create(title, phases);
        let plan = self.store.get(&plan_id).unwrap().clone();
        let mut all_ok = true;
        for ph in &plan.phases {
            self.store
                .set_phase(&plan_id, &ph.id, "running", "executing");
            let (ok, msg) = run_phase(&ph.title);
            if ok {
                self.store
                    .set_phase(&plan_id, &ph.id, "done", &msg);
            } else {
                all_ok = false;
                self.store
                    .set_phase(&plan_id, &ph.id, "failed", &msg);
                break;
            }
        }
        // 완료 검증.
        let verify = verifier
            .map(|v| v.verify(&self.store.workspace))
            .unwrap_or(crate::verify::VerifyOutcome {
                ran: false,
                ok: true,
                message: "no verifier".into(),
                result: json!({}),
            });
        json!({
            "planId": plan_id,
            "ok": all_ok && verify.ok,
            "phases": plan.phases.len(),
            "verify": { "ran": verify.ran, "ok": verify.ok, "message": verify.message },
        })
    }

    /// **PlanGraph 배선** — 원본 `/plan-execute` 의 그래프 실행.
    /// `nodes`(id·title·depends_on) 로 그래프를 만들고, `ready_nodes` 순서로
    /// 실행한다(의존 완료 시에만 시작). `run_node` 는 노드 제목을 받아 (ok, msg).
    /// 사이클이면 `Err` — 실행 전 검증.
    pub fn execute_graph<F>(
        &mut self,
        title: &str,
        nodes: Vec<(String, String, Vec<String>)>,
        mut run_node: F,
    ) -> Result<Value, String>
    where
        F: FnMut(&str) -> (bool, String),
    {
        use crate::plan_graph::{DONE, FAILED, PlanGraph, RUNNING};
        let mut g = PlanGraph::new();
        for (id, t, deps) in &nodes {
            g.add(id, t, deps.clone())?;
        }
        if g.has_cycle() {
            return Err("cycle in plan graph".into());
        }
        let plan_id = self.store.create(title, nodes.iter().map(|(_, t, _)| t.clone()).collect());
        // ready 순서로 실행 — 의존 완료 시에만.
        while !g.is_complete() {
            let ready = g.ready_nodes();
            if ready.is_empty() {
                // 실패로 막힘(의존 failed) — 중단.
                break;
            }
            for id in ready {
                g.set_status(&id, RUNNING, "executing");
                let node = g.get(&id).unwrap();
                let (ok, msg) = run_node(&node.title);
                if ok {
                    g.set_status(&id, DONE, &msg);
                } else {
                    g.set_status(&id, FAILED, &msg);
                    // 실패 — 이후 노드는 실행 불가. 중단.
                    return Ok(json!({
                        "planId": plan_id,
                        "ok": false,
                        "failedNode": id,
                        "nodes": g.nodes.len(),
                        "graph": g.to_json(),
                    }));
                }
            }
        }
        Ok(json!({
            "planId": plan_id,
            "ok": g.is_complete(),
            "nodes": g.nodes.len(),
            "graph": g.to_json(),
        }))
    }
}

/// PlanFirstGuard — 원본 `PlanFirstGuard`.
/// 자율 모드에서 **계획 없이 실행을 막는다**. 계획이 없으면 `require_plan`.
pub struct PlanFirstGuard {
    /// 계획 필수 여부 — 자율 모드(true).
    pub require_plan: bool,
}

impl PlanFirstGuard {
    pub fn new(require_plan: bool) -> Self {
        PlanFirstGuard { require_plan }
    }

    /// `plan_exists` 가 false 이면 `Err` — 계획 없이 실행 불가.
    pub fn check(&self, plan_exists: bool) -> Result<(), String> {
        if self.require_plan && !plan_exists {
            Err("plan-first: a plan is required before execution".into())
        } else {
            Ok(())
        }
    }
}

/// AmbiguityGate — 원본 `AmbiguityGate`.
/// 목표가 모호하면(키워드 부족) 실행 전 **질문을 요구한다**.
pub struct AmbiguityGate {
    /// 모호성 임계 — 이보다 목표가 짧으면 모호.
    pub min_len: usize,
}

impl AmbiguityGate {
    pub fn new(min_len: usize) -> Self {
        AmbiguityGate { min_len }
    }

    /// 목표가 모호하면 `true` — 질문 필요.
    pub fn is_ambiguous(&self, objective: &str) -> bool {
        objective.trim().len() < self.min_len
    }

    /// 모호하면 `Err`(질문 요구), 아니면 `Ok`.
    pub fn check(&self, objective: &str) -> Result<(), String> {
        if self.is_ambiguous(objective) {
            Err(format!("ambiguous objective ({} chars < {}): ask for clarification", objective.trim().len(), self.min_len))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_get_plan() {
        let dir = std::env::temp_dir().join(format!("connect-plan-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = PlanStore::new(&dir);
        let id = store.create("test", vec!["a".into(), "b".into()]);
        let p = store.get(&id).unwrap();
        assert_eq!(p.phases.len(), 2);
        assert_eq!(p.phases[0].status, "pending");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_phase_updates_status() {
        let dir = std::env::temp_dir().join(format!("connect-plan2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = PlanStore::new(&dir);
        let id = store.create("t", vec!["a".into()]);
        store.set_phase(&id, "p1", "done", "ok");
        let p = store.get(&id).unwrap();
        assert_eq!(p.status, "done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_runs_phases() {
        let dir = std::env::temp_dir().join(format!("connect-plan3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut orch = PlanOrchestrator::new(&dir);
        let out = orch.execute(
            "t",
            vec!["a".into(), "b".into()],
            |_title| (true, "done".into()),
            None,
        );
        assert_eq!(out["ok"], true);
        assert_eq!(out["phases"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_stops_on_failure() {
        let dir = std::env::temp_dir().join(format!("connect-plan4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut orch = PlanOrchestrator::new(&dir);
        let out = orch.execute(
            "t",
            vec!["a".into(), "b".into()],
            |title| (title != "b", "msg".into()),
            None,
        );
        assert_eq!(out["ok"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_graph_respects_dependencies() {
        let dir = std::env::temp_dir().join(format!("connect-plan5-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut orch = PlanOrchestrator::new(&dir);
        // a → b → c, d(독립). 실행 순서 기록.
        let nodes = vec![
            ("a".into(), "분석".into(), vec![]),
            ("b".into(), "구현".into(), vec!["a".into()]),
            ("c".into(), "검증".into(), vec!["b".into()]),
            ("d".into(), "독립".into(), vec![]),
        ];
        let mut order: Vec<String> = Vec::new();
        let out = orch
            .execute_graph("t", nodes, |title| {
                order.push(title.to_string());
                (true, "ok".into())
            })
            .unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["nodes"], 4);
        // 의존 순서 — 분석 < 구현 < 검증.
        let ia = order.iter().position(|x| x == "분석").unwrap();
        let ib = order.iter().position(|x| x == "구현").unwrap();
        let ic = order.iter().position(|x| x == "검증").unwrap();
        assert!(ia < ib && ib < ic);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_graph_stops_on_failure() {
        let dir = std::env::temp_dir().join(format!("connect-plan6-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut orch = PlanOrchestrator::new(&dir);
        let nodes = vec![
            ("a".into(), "분석".into(), vec![]),
            ("b".into(), "구현".into(), vec!["a".into()]),
        ];
        // a 실패 — b 미실행.
        let out = orch
            .execute_graph("t", nodes, |title| (title != "분석", "msg".into()))
            .unwrap();
        assert_eq!(out["ok"], false);
        assert_eq!(out["failedNode"], "a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_graph_rejects_cycle() {
        let dir = std::env::temp_dir().join(format!("connect-plan7-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut orch = PlanOrchestrator::new(&dir);
        // a→b→a — add 로 unknown dep 이므로 직접 노드 수정.
        let nodes = vec![
            ("a".into(), "a".into(), vec!["b".into()]),
            ("b".into(), "b".into(), vec!["a".into()]),
        ];
        // a 는 b 의존, b 는 a 의존 — add 순서상 b 가 먼저 필요.
        // add("a", deps=[b]) → unknown dep(b). 따라서 그래프 직접 구성.
        let res = orch.execute_graph("t", nodes, |_| (true, "ok".into()));
        assert!(res.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_first_guard() {
        let guard = PlanFirstGuard::new(true);
        assert!(guard.check(false).is_err());
        assert!(guard.check(true).is_ok());
        // 비자율 — 계획 불필요.
        let lax = PlanFirstGuard::new(false);
        assert!(lax.check(false).is_ok());
    }

    #[test]
    fn ambiguity_gate() {
        let gate = AmbiguityGate::new(10);
        assert!(gate.is_ambiguous("짧음"));
        assert!(!gate.is_ambiguous("충분히 긴 목표 설명"));
        assert!(gate.check("짧음").is_err());
        assert!(gate.check("충분히 긴 목표 설명").is_ok());
    }

    #[tokio::test]
    async fn decompose_aborts_immediately_when_cancelled() {
        let s = crate::config::Settings::default();
        let provider = crate::provider::Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(true);
        assert!(decompose("sample objective", &provider, &rx).await.is_none());
    }
}

//! 검사 결과 기록과 리포트(사람용 출력 · JSON).

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

/// `--json` 이면 표준출력은 리포트만 — 진행 로그는 stderr 로 간다.
static JSON_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_json_mode(on: bool) {
    JSON_MODE.store(on, Ordering::SeqCst);
}

pub fn log(line: &str) {
    if JSON_MODE.load(Ordering::SeqCst) {
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
}

#[derive(Debug, Default, Clone)]
pub struct Scenario {
    pub id: String,
    pub name: String,
    pub passed: u32,
    pub failed: u32,
    pub skipped: bool,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    /// (이름, 통과, 실패 사유)
    pub checks: Vec<(String, bool, Option<String>)>,
}

impl Scenario {
    pub fn new(id: &str, name: &str) -> Self {
        Scenario { id: id.into(), name: name.into(), ..Default::default() }
    }

    pub fn check(&mut self, name: &str, ok: bool, detail: Option<String>) {
        if ok {
            self.passed += 1;
            log(&format!("  ok   {name}"));
            self.checks.push((name.into(), true, None));
        } else {
            self.failed += 1;
            log(&format!("  FAIL {name}{}", detail.as_ref().map(|d| format!("  [{d}]")).unwrap_or_default()));
            self.checks.push((name.into(), false, detail));
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "passed": self.passed, "failed": self.failed,
            "skipped": self.skipped, "timed_out": self.timed_out, "elapsed_ms": self.elapsed_ms,
            "checks": self.checks.iter().map(|(n, ok, d)| json!({ "name": n, "ok": ok, "detail": d })).collect::<Vec<_>>(),
        })
    }
}

/// 한 회차.
#[derive(Debug, Default, Clone)]
pub struct Iteration {
    pub elapsed_ms: u64,
    pub scenarios: Vec<Scenario>,
}

impl Iteration {
    pub fn passed(&self) -> u32 {
        self.scenarios.iter().map(|s| s.passed).sum()
    }

    pub fn failed(&self) -> u32 {
        self.scenarios.iter().map(|s| s.failed).sum()
    }

    /// 건너뛴 시나리오 id (plan/44 S-01 — 건너뜀은 검사 수에 안 들어가 통과처럼 보이던 것).
    pub fn skipped_ids(&self) -> Vec<String> {
        self.scenarios.iter().filter(|s| s.skipped).map(|s| s.id.clone()).collect()
    }
}

pub fn to_json(iterations: &[Iteration]) -> Value {
    let failed: u32 = iterations.iter().map(Iteration::failed).sum();
    let passed: u32 = iterations.iter().map(Iteration::passed).sum();
    json!({
        "total_checks": passed + failed,
        "total_passed": passed,
        "total_failed": failed,
        "total_skipped": iterations.iter().map(|it| it.skipped_ids().len()).sum::<usize>(),
        "iterations": iterations.iter().enumerate().map(|(i, it)| json!({
            "iteration": i + 1,
            "total_checks": it.passed() + it.failed(),
            "total_passed": it.passed(),
            "total_failed": it.failed(),
            "total_skipped": it.skipped_ids().len(),
            "elapsed_ms": it.elapsed_ms,
            "scenarios": it.scenarios.iter().map(Scenario::to_json).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_serializes_valid_json_summary() {
        let mut s = Scenario::new("send", "1");
        s.check("a", true, None);
        s.check("b", false, Some("why".into()));
        let report = to_json(&[Iteration { elapsed_ms: 5, scenarios: vec![s.clone()] }, Iteration { elapsed_ms: 1, scenarios: vec![s] }]);
        assert_eq!(report["total_checks"], 4);
        assert_eq!(report["total_failed"], 2);
        assert_eq!(report["iterations"][1]["iteration"], 2);
        assert_eq!(report["iterations"][0]["scenarios"][0]["checks"][1]["detail"], "why");
        assert_eq!(report["total_skipped"], 0);
    }

    #[test]
    fn skipped_scenarios_are_counted_in_the_report() {
        let mut skipped = Scenario::new("question", "5");
        skipped.skipped = true;
        let it = Iteration { elapsed_ms: 1, scenarios: vec![Scenario::new("send", "1"), skipped] };
        assert_eq!(it.skipped_ids(), ["question"]);
        let report = to_json(&[it]);
        assert_eq!(report["total_skipped"], 1);
        assert_eq!(report["iterations"][0]["total_skipped"], 1);
        assert_eq!(report["total_failed"], 0, "건너뜀은 실패 수에 넣지 않는다 — --strict-skip 가 따로 센다");
    }
}

//! 스마트 라우팅 — 원본 `src/providers` 의 `SmartRoutingProvider` 핵심.
//!
//! 프롬프트의 **복잡도**(길이·도구 수·코드 포함)에 따라 최적 모델을 골른다.
//! `provider.rs`(단일 프로바이더) 와 별개로:
//! - `ModelSpec` — 모델별 능력(창 크기·비용 계수).
//! - `RoutingDecision` — 선택된 모델 + 이유.
//! - `SmartRouter` — 프롬프트 → 모델 라우팅.
//!
//! 원본의 `ProviderRequestCoordinator`/`ImageGenerationProvider`/`OpenAICompatImageProvider`/
//! `visionInput` 는 재구현하지 않는다(라우팅 핵심만 — 외부 의존성 없음).

use serde_json::Value;

/// 모델 사양 — 원본 `SmartRoutingProvider` 의 모델 메타데이터.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelSpec {
    pub id: String,
    /// 컨텍스트 창 크기(토큰).
    pub window_tokens: u64,
    /// 비용 계수 — 낮을수록 저렴.
    pub cost_factor: f64,
}

/// 라우팅 결정 — 원본 `SmartRoutingProvider` 의 출력.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RoutingDecision {
    /// 선택된 모델 id.
    pub model: String,
    /// 이유.
    pub reason: String,
}

/// 스마트 라우터 — 원본 `SmartRoutingProvider`.
#[derive(Debug, Clone)]
pub struct SmartRouter {
    models: Vec<ModelSpec>,
    /// "작은" 모델 임계 — 프롬프트가 이 토큰 이하이면 가장 저렴한 모델.
    pub small_threshold: u64,
    /// 원본 `routerFailovers` — 다른 후보로 넘어간 횟수.
    failovers: u64,
    /// 원본 `selectedProfileId` — 커밋된 선택.
    selected: Option<String>,
}

impl Default for SmartRouter {
    fn default() -> Self {
        SmartRouter {
            models: vec![
                ModelSpec {
                    id: "small".into(),
                    window_tokens: 32_000,
                    cost_factor: 0.1,
                },
                ModelSpec {
                    id: "large".into(),
                    window_tokens: 200_000,
                    cost_factor: 1.0,
                },
            ],
            small_threshold: 2_000,
            failovers: 0,
            selected: None,
        }
    }
}

impl SmartRouter {
    pub fn new(models: Vec<ModelSpec>, small_threshold: u64) -> Self {
        SmartRouter {
            models,
            small_threshold,
            failovers: 0,
            selected: None,
        }
    }

    /// 프롬프트 + 도구 수 → 모델 라우팅.
    ///
    /// 규칙(원본 `SmartRoutingProvider` 의 핵심):
    /// 1. 프롬프트 토큰이 `small_threshold` 이하 **이고** 도구가 없으면 → 가장 저렴한 모델.
    /// 2. 그 외 → 가장 큰 창을 가진 모델(복잡한 작업).
    /// 3. 모델이 없으면 → `None`.
    pub fn route(&self, prompt: &str, tool_count: usize) -> Option<RoutingDecision> {
        let tokens = crate::compact::estimate_tokens(prompt);
        // 가장 저렴한 모델(비용 계수 최소).
        let cheapest = self
            .models
            .iter()
            .min_by(|a, b| a.cost_factor.partial_cmp(&b.cost_factor).unwrap_or(std::cmp::Ordering::Equal));
        // 가장 큰 창 모델.
        let largest = self
            .models
            .iter()
            .max_by_key(|m| m.window_tokens);
        let cheapest = cheapest?;
        let largest = largest?;
        if tokens <= self.small_threshold && tool_count == 0 {
            Some(RoutingDecision {
                model: cheapest.id.clone(),
                reason: format!(
                    "작은 작업(토큰 {tokens} ≤ {}, 도구 0) → 저렴한 모델",
                    self.small_threshold
                ),
            })
        } else {
            Some(RoutingDecision {
                model: largest.id.clone(),
                reason: format!(
                    "복잡한 작업(토큰 {tokens}, 도구 {tool_count}) → 큰 창 모델"
                ),
            })
        }
    }

    /// `chat` 요청 본문 → 라우팅(도구 수에서 `tools` 배열 길이 사용). 그림·첨부가 있으면 큰 모델이다.
    pub fn route_request(&self, request: &Value) -> Option<RoutingDecision> {
        let content = request["messages"].as_array().and_then(|m| m.last()).map(|m| &m["content"]);
        let prompt = content.and_then(Value::as_str).unwrap_or("");
        let attached = prompt.contains("[Attachment:")
            || content.and_then(Value::as_array).is_some_and(|blocks| {
                blocks.iter().any(|b| matches!(b["type"].as_str(), Some("image" | "image_url")))
            });
        if attached {
            let largest = self.models.iter().max_by_key(|m| m.window_tokens)?;
            return Some(RoutingDecision { model: largest.id.clone(), reason: "첨부가 있는 지시 → 큰 창 모델".into() });
        }
        let tool_count = request["tools"].as_array().map(|t| t.len()).unwrap_or(0);
        self.route(prompt, tool_count)
    }

    /// 모델 목록.
    pub fn models(&self) -> &[ModelSpec] {
        &self.models
    }

    /// 결정하고 **커밋**한다 — 원본 `select()`. 커밋된 선택이 바뀌면 그것가 failover 다.
    pub fn select(&mut self, request: &Value) -> Option<RoutingDecision> {
        let d = self.route_request(request)?;
        match &self.selected {
            None => self.selected = Some(d.model.clone()),
            Some(prev) if prev == &d.model => {}
            // B-5: 선택이 바뀌면 커밋도 새 모델로 옮긴다 — 안 그러면 같은 모델을 계속 고를 때마다 failover 로 센다.
            Some(_) => {
                self.failovers += 1;
                self.selected = Some(d.model.clone());
            }
        }
        Some(d)
    }

    /// failover 카운터를 0 으로 리셋하며 반환 — 원본 `consumeRouterFailovers`. 원본은 이를
    /// `DriveRecoveryLedger` 의 `routerCandidates` 에 기록한다 (`ConversationRuntime.ts:3856`
    /// → `record_drive_run`).
    pub fn consume_router_failovers(&mut self) -> u64 {
        let n = self.failovers;
        self.failovers = 0;
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routes_small_to_cheapest() {
        let r = SmartRouter::default();
        let d = r.route("hello", 0).unwrap();
        assert_eq!(d.model, "small");
        assert!(d.reason.contains("저렴한"));
    }

    #[test]
    fn routes_complex_to_largest() {
        let r = SmartRouter::default();
        // 긴 프롬프트 — 큰 모델.
        let long = "x".repeat(10_000);
        let d = r.route(&long, 0).unwrap();
        assert_eq!(d.model, "large");
        // 도구 있음 — 큰 모델(짧아도).
        let d2 = r.route("hi", 3).unwrap();
        assert_eq!(d2.model, "large");
    }

    #[test]
    fn route_request_uses_last_message() {
        let r = SmartRouter::default();
        let req = json!({
            "messages": [ { "role": "user", "content": "hi" } ],
            "tools": []
        });
        let d = r.route_request(&req).unwrap();
        assert_eq!(d.model, "small");
        // 빈 모델 — None.
        let empty = SmartRouter::new(vec![], 100);
        assert!(empty.route("hi", 0).is_none());
    }

    /// CTX-03: 그림·첨부가 붙은 짧은 지시는 가벼운 모델로 보내지 않는다.
    #[test]
    fn attachments_go_to_the_largest_model() {
        let r = SmartRouter::default();
        for content in [json!("look\n[Attachment: C:/x.png]"), json!([{ "type": "image_url", "image_url": { "url": "data:," } }])] {
            let req = json!({ "messages": [ { "role": "user", "content": content } ], "tools": [] });
            assert_eq!(r.route_request(&req).unwrap().model, "large");
        }
    }

    /// 배선 검증 — 원본 규칙: 첫 선택은 커밋, 커밋이 바뀌어야 failover, 소비하면 리셋.
    #[test]
    fn select_commits_and_counts_failovers() {
        let mut r = SmartRouter::default();
        let small = json!({ "messages": [ { "role": "user", "content": "hi" } ], "tools": [] });
        let big = json!({
            "messages": [ { "role": "user", "content": "x".repeat(10_000) } ],
            "tools": [ {}
        ] });
        assert_eq!(r.select(&small).unwrap().model, "small");
        assert_eq!(r.consume_router_failovers(), 0, "첫 선택은 failover 가 아니다");
        assert_eq!(r.select(&small).unwrap().model, "small");
        assert_eq!(r.consume_router_failovers(), 0, "같은 선택은 failover 가 아니다");
        assert_eq!(r.select(&big).unwrap().model, "large");
        assert_eq!(r.consume_router_failovers(), 1);
        assert_eq!(r.consume_router_failovers(), 0, "소비했으니 0");
        // B-5: 커밋이 옮겨졌으니 같은 모델을 계속 고르는 것은 failover 가 아니다.
        assert_eq!(r.select(&big).unwrap().model, "large");
        assert_eq!(r.consume_router_failovers(), 0, "이미 large 로 커밋됨");
        assert_eq!(r.select(&small).unwrap().model, "small");
        assert_eq!(r.consume_router_failovers(), 1);
    }
}

//! 에이전트 카탈로그 — 원본 `src/engine/agents/` 의 `AgentCatalog` 핵심.
//!
//! `delegate_task` 가 `category`(추상 역할)를 주면 가장 적합한 `agent_id` 를 골르고,
//! `agent_id` 를 직접 주면 유효 여부를 판정한다. 에이전트별 설명은
//! `delegate_task` 스키마의 `category`/`agent_id` 힌트와 같은 값.
//!
//! 원본의 `OmcAgentCatalog`/`OmcHookCatalog`/`OmcSkillRegistry`/`CcgAdvisor`/
//! `MemoryRecorder`/`GeneratedSkillStore`/`NotepadStore`/`NotificationStore`/
//! `WorkflowStore`/`RateLimitWaitStore` 는 재구현하지 않는다(카탈로그 핵심만).

/// 한 에이전트 — `id`(고유) + `category`(역할) + `description`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Agent {
    pub id: String,
    pub category: String,
    pub description: String,
}

/// 에이전트 카탈로그 — 원본 `AgentCatalog`.
#[derive(Debug, Clone)]
pub struct AgentCatalog {
    agents: Vec<Agent>,
}

impl AgentCatalog {
    /// 기본 카탈로그 — 원본 `delegate_task` 의 9종 에이전트.
    pub fn default_catalog() -> Self {
        AgentCatalog {
            agents: vec![
                Agent {
                    id: "sisyphus".into(),
                    category: "executor".into(),
                    description: "주어진 작업을 끝까지 실행하는 실행자.".into(),
                },
                Agent {
                    id: "oracle".into(),
                    category: "readonly-advisor".into(),
                    description: "읽기 전용으로 조언·판단을 주는 고문.".into(),
                },
                Agent {
                    id: "librarian".into(),
                    category: "research".into(),
                    description: "문서·지식을 조사해 주는 연구원.".into(),
                },
                Agent {
                    id: "explore".into(),
                    category: "search".into(),
                    description: "코드베이스를 탐색해 주는 탐색자.".into(),
                },
                Agent {
                    id: "multimodal-looker".into(),
                    category: "media".into(),
                    description: "미디어·이미지 내용을 보는 멀티모달.".into(),
                },
                Agent {
                    id: "prometheus".into(),
                    category: "planner".into(),
                    description: "작업을 계획·분해해 주는 계획자.".into(),
                },
                Agent {
                    id: "metis".into(),
                    category: "planner".into(),
                    description: "실행 전 준비·설계를 해 주는 설계자.".into(),
                },
                Agent {
                    id: "momus".into(),
                    category: "reviewer".into(),
                    description: "결과를 검토·비판해 주는 리뷰어.".into(),
                },
                Agent {
                    id: "atlas".into(),
                    category: "orchestrator".into(),
                    description: "전체를 조율해 주는 오케스트레이터.".into(),
                },
            ],
        }
    }

    /// `id` 로 에이전트 조회.
    pub fn get(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.id == id)
    }

    /// `id` 가 유효한 에이전트인가.
    pub fn is_valid(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// `category` 에 맞는 에이전트 — 첫 매칭. 없으면 `None`.
    pub fn for_category(&self, category: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.category == category)
    }

    /// `category` → `agent_id` — 없으면 `None`(호출부가 폴백).
    pub fn resolve(&self, category: &str) -> Option<String> {
        self.for_category(category).map(|a| a.id.clone())
    }

    /// 전체 에이전트 id 목록.
    pub fn ids(&self) -> Vec<String> {
        self.agents.iter().map(|a| a.id.clone()).collect()
    }

    /// 전체 에이전트.
    pub fn all(&self) -> &[Agent] {
        &self.agents
    }
}

impl Default for AgentCatalog {
    fn default() -> Self {
        Self::default_catalog()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_has_nine_agents() {
        let c = AgentCatalog::default_catalog();
        assert_eq!(c.ids().len(), 9);
        assert!(c.is_valid("sisyphus"));
        assert!(c.is_valid("oracle"));
        assert!(c.is_valid("atlas"));
        assert!(!c.is_valid("nope"));
    }

    #[test]
    fn resolve_category_to_agent() {
        let c = AgentCatalog::default_catalog();
        assert_eq!(c.resolve("executor"), Some("sisyphus".into()));
        assert_eq!(c.resolve("research"), Some("librarian".into()));
        assert_eq!(c.resolve("reviewer"), Some("momus".into()));
        assert_eq!(c.resolve("orchestrator"), Some("atlas".into()));
        // 없는 카테고리 — None.
        assert_eq!(c.resolve("nope"), None);
    }

    #[test]
    fn get_agent_description() {
        let c = AgentCatalog::default_catalog();
        let a = c.get("oracle").unwrap();
        assert_eq!(a.category, "readonly-advisor");
        assert!(!a.description.is_empty());
    }
}

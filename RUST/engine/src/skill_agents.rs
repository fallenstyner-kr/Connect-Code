//! 번들 스킬 19종을 하나씩 전담하는 기본 하위 에이전트(멀티에이전트 사전 구성).
//!
//! - 각 에이전트는 번들 스킬 하나(`bundled:<이름>/SKILL.md`)만 장착한다. 스킬 파일은 프로그램에 내장돼 있어 별도 설치가
//!   필요 없다(`bundled_skills`).
//! - 서버는 **메인 에이전트와 같게**(`inherit_main`) 두고, 다른 서버를 쓰려면 에이전트 관리 창의 서버 탭에서 "메인과 같은
//!   서버" 를 끄고 직접 지정한다.
//! - 생성 값(온도 · top-p · top-k · 최대 토큰 · 컨텍스트 창 · 제한 시간)은 스킬의 성격에 맞춰 에이전트마다 따로 둔다 —
//!   문서 파일을 다루는 스킬은 낮은 온도와 큰 컨텍스트, 창작 스킬은 높은 온도와 넓은 top-k.
//! - 사용자가 지운 기본 에이전트는 `AgentsConfig::dismissed_builtin_agents` 에 기록돼 다시 나타나지 않는다.
//!
//! 이 모듈은 에이전트 관리 화면에 보이는 설정을 채울 뿐이다. 멀티에이전트 전체 스위치(`enabled`)는 건드리지 않는다.

use crate::agent_manager::{
    AgentServerConfig, AgentsConfig, ExecutionMode, ExecutionStage, SkillBinding, SubAgentConfig,
};
use crate::i18n::tr;

/// 에이전트 하나의 스킬 이름 · 설명 · 생성 값.
struct Preset {
    /// 번들 스킬 폴더 이름(= `bundled:<skill>/SKILL.md`).
    skill: &'static str,
    role: (&'static str, &'static str),
    description: (&'static str, &'static str),
    /// 기본으로 켜 둘지(AUTO) — 앱 사용자에게 덜 쓸모 있는 스킬은 꺼 둔다(관리 창에서 한 번에 켠다).
    enabled: bool,
    temperature: f64,
    top_p: f64,
    top_k: u32,
    max_tokens: u32,
    context_window: u32,
    timeout_sec: u64,
}

const PRESETS: &[Preset] = &[
    // ── 문서 · 파일 형식 — 정확한 절차와 코드가 중요하다: 낮은 온도, 좁은 top-k, 큰 컨텍스트 ──
    Preset { skill: "docx", role: ("Word 문서 전담", "Word document specialist"),
        description: ("Word(.docx/.dotx) 문서를 만들고 읽고 고치는 절차와 코드를 작성합니다.", "Writes the steps and code to create, read and edit Word (.docx/.dotx) documents."),
        enabled: true, temperature: 0.1, top_p: 0.9, top_k: 20, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    Preset { skill: "pptx", role: ("PowerPoint 전담", "PowerPoint specialist"),
        description: ("PowerPoint(.pptx/.potx) 슬라이드를 만들고 읽고 고치는 절차와 코드를 작성합니다.", "Writes the steps and code to create, read and edit PowerPoint (.pptx/.potx) decks."),
        enabled: true, temperature: 0.1, top_p: 0.9, top_k: 20, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    Preset { skill: "xlsx", role: ("Excel 전담", "Excel specialist"),
        description: ("스프레드시트(.xlsx/.csv/.tsv)를 만들고 읽고 고치며 수식·서식·차트를 다루는 절차와 코드를 작성합니다.", "Writes the steps and code for spreadsheets (.xlsx/.csv/.tsv): creating, editing, formulas, formatting, charts."),
        enabled: true, temperature: 0.1, top_p: 0.9, top_k: 20, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    Preset { skill: "pdf", role: ("PDF 전담", "PDF specialist"),
        description: ("PDF를 읽고 합치고 나누고 만들고 양식을 채우는 절차와 코드를 작성합니다.", "Writes the steps and code to read, merge, split, create and fill PDF files."),
        enabled: true, temperature: 0.1, top_p: 0.9, top_k: 20, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    // ── 개발 지식 — 사실 중심: 낮은 온도, 큰 컨텍스트 ──
    Preset { skill: "claude-api", role: ("Claude API 전담", "Claude API specialist"),
        description: ("Claude API/Anthropic SDK 사용법(모델 ID, 스트리밍, 도구 호출, 캐싱 등)에 맞는 코드를 작성합니다.", "Writes code for the Claude API / Anthropic SDK: model ids, streaming, tool use, caching."),
        enabled: true, temperature: 0.1, top_p: 0.9, top_k: 20, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    Preset { skill: "mcp-builder", role: ("MCP 서버 제작 전담", "MCP server builder"),
        description: ("외부 서비스를 연결하는 MCP 서버(Python FastMCP, Node/TypeScript SDK)를 설계하고 구현합니다.", "Designs and implements MCP servers (Python FastMCP, Node/TypeScript SDK) that connect external services."),
        enabled: true, temperature: 0.2, top_p: 0.9, top_k: 30, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    Preset { skill: "webapp-testing", role: ("웹앱 테스트 전담", "Web app testing specialist"),
        description: ("Playwright로 로컬 웹 앱을 검증하고 화면·로그를 확인하는 테스트 코드를 작성합니다.", "Writes Playwright tests to verify local web apps and inspect screenshots and logs."),
        enabled: true, temperature: 0.2, top_p: 0.9, top_k: 30, max_tokens: 8192, context_window: 32768, timeout_sec: 240 },
    Preset { skill: "web-artifacts-builder", role: ("웹 아티팩트 제작 전담", "Web artifact builder"),
        description: ("React · Tailwind · shadcn/ui로 여러 컴포넌트로 된 HTML 아티팩트를 만듭니다.", "Builds multi-component HTML artifacts with React, Tailwind CSS and shadcn/ui."),
        enabled: true, temperature: 0.3, top_p: 0.9, top_k: 30, max_tokens: 8192, context_window: 32768, timeout_sec: 300 },
    Preset { skill: "skill-creator", role: ("스킬 제작 전담", "Skill creator"),
        description: ("새 스킬을 만들고 기존 스킬을 고치며 트리거 설명을 다듬고 성능을 측정합니다.", "Creates and improves skills, tunes trigger descriptions and measures skill performance."),
        enabled: true, temperature: 0.4, top_p: 0.9, top_k: 40, max_tokens: 8192, context_window: 32768, timeout_sec: 240 },
    // ── 디자인 · 창작 — 다양성이 필요하다: 높은 온도, 넓은 top-k ──
    Preset { skill: "frontend-design", role: ("프론트엔드 디자인 전담", "Frontend design specialist"),
        description: ("개성 있는 UI의 방향·타이포그래피·레이아웃을 정하고 구현합니다.", "Chooses aesthetic direction, typography and layout for distinctive UI, and implements it."),
        enabled: true, temperature: 0.7, top_p: 0.95, top_k: 50, max_tokens: 8192, context_window: 32768, timeout_sec: 240 },
    Preset { skill: "algorithmic-art", role: ("알고리즘 아트 전담", "Algorithmic art specialist"),
        description: ("p5.js와 시드 기반 무작위로 생성 미술(흐름장·입자 시스템 등)을 만듭니다.", "Creates generative art (flow fields, particle systems) with p5.js and seeded randomness."),
        enabled: true, temperature: 0.9, top_p: 0.95, top_k: 64, max_tokens: 8192, context_window: 32768, timeout_sec: 240 },
    Preset { skill: "canvas-design", role: ("캔버스 디자인 전담", "Canvas design specialist"),
        description: ("포스터 · 작품 같은 정적 시각 디자인(.png/.pdf)을 디자인 철학에 맞춰 만듭니다.", "Creates static visual designs (.png/.pdf) such as posters and art from a design philosophy."),
        enabled: true, temperature: 0.8, top_p: 0.95, top_k: 50, max_tokens: 6144, context_window: 32768, timeout_sec: 240 },
    Preset { skill: "theme-factory", role: ("테마 적용 전담", "Theme specialist"),
        description: ("슬라이드 · 문서 · 랜딩 페이지에 색과 글꼴 테마를 적용하거나 새 테마를 만듭니다.", "Applies colour/font themes to slides, docs and landing pages, or generates a new theme."),
        enabled: true, temperature: 0.5, top_p: 0.9, top_k: 40, max_tokens: 4096, context_window: 16384, timeout_sec: 180 },
    Preset { skill: "slack-gif-creator", role: ("Slack GIF 제작 전담", "Slack GIF creator"),
        description: ("Slack용 애니메이션 GIF의 제약을 지키며 만들고 검증하는 코드를 작성합니다.", "Writes code to build and validate animated GIFs that fit Slack's constraints."),
        enabled: true, temperature: 0.4, top_p: 0.9, top_k: 40, max_tokens: 4096, context_window: 32768, timeout_sec: 180 },
    // ── 글쓰기 ──
    Preset { skill: "doc-coauthoring", role: ("문서 공동 작성 전담", "Document co-authoring specialist"),
        description: ("제안서 · 기술 명세 · 결정 문서를 맥락 전달 → 반복 다듬기 → 독자 검증 순서로 함께 씁니다.", "Co-writes proposals, specs and decision docs: context transfer, iteration, reader verification."),
        enabled: true, temperature: 0.6, top_p: 0.95, top_k: 50, max_tokens: 8192, context_window: 65536, timeout_sec: 300 },
    Preset { skill: "internal-comms", role: ("사내 커뮤니케이션 전담", "Internal comms specialist"),
        description: ("상태 보고 · 리더십 업데이트 · 뉴스레터 · FAQ · 장애 보고 등 사내 문서를 회사 서식으로 씁니다.", "Writes internal communications: status reports, leadership updates, newsletters, FAQs, incident reports."),
        enabled: true, temperature: 0.5, top_p: 0.9, top_k: 40, max_tokens: 4096, context_window: 32768, timeout_sec: 180 },
    // ── Anthropic 제품 전용 · 보조 스킬 — 로컬 코딩 에이전트에는 덜 쓸모 있어 기본은 꺼 둔다(켜는 것은 한 번의 클릭) ──
    Preset { skill: "brand-guidelines", role: ("브랜드 가이드 전담", "Brand guidelines specialist"),
        description: ("Anthropic 공식 색상과 타이포그래피를 산출물에 적용합니다.", "Applies Anthropic's official brand colours and typography to artifacts."),
        enabled: false, temperature: 0.3, top_p: 0.9, top_k: 30, max_tokens: 4096, context_window: 16384, timeout_sec: 120 },
    Preset { skill: "academy-guide", role: ("Claude 학습 안내 전담", "Claude Academy guide"),
        description: ("Claude 제품 사용법을 묻는 질문에 맞는 Claude Academy 강의 · 튜토리얼을 추천합니다.", "Recommends matching Claude Academy courses and tutorials for questions about using Claude."),
        enabled: false, temperature: 0.3, top_p: 0.9, top_k: 30, max_tokens: 2048, context_window: 16384, timeout_sec: 120 },
    Preset { skill: "discernment-nudge", role: ("답변 점검 질문 전담", "Discernment nudge"),
        description: ("실질적인 답변 뒤에 사실·가정·누락된 맥락을 점검하는 짧은 후속 질문 2~3개를 덧붙입니다.", "Appends 2-3 short follow-up questions that help check facts, assumptions and missing context."),
        enabled: false, temperature: 0.4, top_p: 0.9, top_k: 40, max_tokens: 1024, context_window: 16384, timeout_sec: 120 },
];

/// 번들 스킬 이름 → 에이전트 id (`skill_` + 이름, 영문·숫자·`_` 만).
pub fn agent_id_for(skill: &str) -> String {
    let slug: String = skill
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    format!("skill_{slug}")
}

/// 기본 하위 에이전트 id 전체(기본값 순서).
pub fn builtin_ids() -> Vec<String> {
    PRESETS.iter().map(|p| agent_id_for(p.skill)).collect()
}

fn build(p: &Preset) -> SubAgentConfig {
    let system_prompt = tr(
        &format!(
            "당신은 '{skill}' 스킬 전담 하위 에이전트입니다. 장착된 스킬 지침을 우선 따르고, 요청에 필요한 절차 · 코드 · 산출물 내용을 구체적으로 작성하세요. \
             이 에이전트는 파일을 직접 만들거나 명령을 실행하지 못하므로, 파일이 필요하면 메인 에이전트가 그대로 실행하거나 저장할 수 있는 완성된 코드와 명령을 \
             제시하세요. 결과는 메인 에이전트가 바로 쓸 수 있게 군더더기 없이 보고합니다.",
            skill = p.skill
        ),
        &format!(
            "You are a sub-agent dedicated to the '{skill}' skill. Follow the attached skill instructions first and write the concrete steps, code and content the request needs. \
             You cannot create files or run commands yourself, so when a file is needed give complete code and commands the main agent can run or save as-is. \
             Report concisely so the main agent can use the result directly.",
            skill = p.skill
        ),
    );
    SubAgentConfig {
        id: agent_id_for(p.skill),
        name: p.skill.to_string(),
        role: tr(p.role.0, p.role.1),
        execution_mode: if p.enabled { ExecutionMode::Auto } else { ExecutionMode::Disabled },
        execution_stage: ExecutionStage::OnDemand,
        description: tr(p.description.0, p.description.1),
        system_prompt,
        max_retries: 1,
        skills: vec![SkillBinding {
            skill_id: p.skill.to_string(),
            source_path: format!("{}{}/SKILL.md", crate::bundled_skills::SPEC_PREFIX, p.skill),
            enabled: true,
            priority: 1,
        }],
        mcp_bindings: Vec::new(),
        a2a: Default::default(),
        server: AgentServerConfig {
            // 연결 정보는 실행할 때 메인 에이전트의 서버로 채워진다(`inherit_main`).
            base_url: String::new(),
            temperature: p.temperature,
            top_p: p.top_p,
            top_k: p.top_k,
            max_tokens: p.max_tokens,
            context_window: p.context_window,
            timeout_sec: p.timeout_sec,
            inherit_main: true,
            ..AgentServerConfig::default()
        },
    }
}

/// 기본 하위 에이전트 전체.
pub fn builtin_skill_agents() -> Vec<SubAgentConfig> {
    PRESETS.iter().map(build).collect()
}

/// 설정에 없고 사용자가 지운 적도 없는 기본 하위 에이전트를 뒤에 덧붙인다. 이미 있는 에이전트(같은 id)는 그대로 둔다.
/// 덧붙인 개수를 돌려준다.
pub fn merge_builtin_agents(cfg: &mut AgentsConfig) -> usize {
    let mut added = 0;
    for agent in builtin_skill_agents() {
        let dismissed = cfg.dismissed_builtin_agents.iter().any(|d| d.eq_ignore_ascii_case(&agent.id));
        let present = cfg.sub_agents.iter().any(|s| s.id.eq_ignore_ascii_case(&agent.id));
        if !dismissed && !present {
            cfg.sub_agents.push(agent);
            added += 1;
        }
    }
    added
}

/// 저장하기 직전에 부른다 — 목록에서 빠진 기본 에이전트는 "사용자가 지웠다" 로 기록해 다음 로드에서 되살리지 않고,
/// 다시 들어 있는 것은 기록에서 뺀다.
pub fn record_dismissed(cfg: &mut AgentsConfig) {
    let present: Vec<String> = cfg.sub_agents.iter().map(|s| s.id.to_ascii_lowercase()).collect();
    cfg.dismissed_builtin_agents = builtin_ids().into_iter().filter(|id| !present.contains(&id.to_ascii_lowercase())).collect();
}

/// 기본 에이전트를 숨긴 채(`skills.bundled=false`) 저장할 때 — 보이지 않았던 것은 지운 것이 아니다.
/// 전에 저장돼 있다가 빠진 것만 더해, 다시 켜면 나머지는 그대로 나타난다.
pub fn keep_dismissed(cfg: &mut AgentsConfig, previous: Option<&AgentsConfig>) {
    let has = |list: &[SubAgentConfig], id: &str| list.iter().any(|s| s.id.eq_ignore_ascii_case(id));
    let Some(previous) = previous else { return };
    cfg.dismissed_builtin_agents = builtin_ids()
        .into_iter()
        .filter(|id| !has(&cfg.sub_agents, id))
        .filter(|id| {
            previous.dismissed_builtin_agents.iter().any(|d| d.eq_ignore_ascii_case(id)) || has(&previous.sub_agents, id)
        })
        .collect();
}

#[cfg(test)]
mod tests {
    #[test]
    fn saving_with_bundled_off_does_not_dismiss_hidden_agents() {
        let mut shown = AgentsConfig::default();
        merge_builtin_agents(&mut shown);
        shown.sub_agents.retain(|a| a.id != "skill_xlsx");
        record_dismissed(&mut shown);
        // 숨긴 채 저장: 보이지 않던 18개는 지운 것이 아니고, 전에 지운 것은 남는다.
        let mut saved = AgentsConfig { sub_agents: Vec::new(), ..AgentsConfig::default() };
        keep_dismissed(&mut saved, None);
        assert!(saved.dismissed_builtin_agents.is_empty());
        let mut hidden = AgentsConfig { sub_agents: Vec::new(), ..AgentsConfig::default() };
        keep_dismissed(&mut hidden, Some(&AgentsConfig { sub_agents: Vec::new(), ..shown }));
        assert_eq!(hidden.dismissed_builtin_agents, vec!["skill_xlsx".to_string()]);
    }

    use super::*;

    #[test]
    fn one_agent_per_bundled_skill_with_unique_valid_ids() {
        let agents = builtin_skill_agents();
        assert_eq!(agents.len(), 19);
        let mut ids: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 19, "id 는 서로 달라야 한다");
        for a in &agents {
            assert!(a.id.len() <= 48 && a.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'), "{}", a.id);
            assert_eq!(a.skills.len(), 1);
            assert_eq!(a.skills[0].source_path, format!("bundled:{}/SKILL.md", a.name));
            assert!(a.server.inherit_main, "{}: 서버는 메인과 같게", a.id);
            assert!(a.server.base_url.is_empty(), "{}: 연결 정보는 직접 적지 않는다", a.id);
        }
    }

    #[test]
    fn generation_values_are_in_range_and_tuned_per_skill() {
        for a in builtin_skill_agents() {
            let s = &a.server;
            assert!((0.0..=1.0).contains(&s.temperature), "{}", a.id);
            assert!((0.0..=1.0).contains(&s.top_p) && s.top_p > 0.0, "{}", a.id);
            assert!((1..=200).contains(&s.top_k), "{}", a.id);
            assert!(s.max_tokens >= 1024 && s.max_tokens <= s.context_window / 2, "{}: 답이 컨텍스트의 절반을 넘지 않는다", a.id);
            assert!(s.context_window >= 16384, "{}", a.id);
            assert!((60..=600).contains(&s.timeout_sec), "{}", a.id);
        }
        let by = |id: &str| builtin_skill_agents().into_iter().find(|a| a.id == id).unwrap();
        assert!(by("skill_docx").server.temperature < by("skill_algorithmic_art").server.temperature, "문서는 낮은 온도, 창작은 높은 온도");
        assert!(by("skill_docx").server.context_window > by("skill_theme_factory").server.context_window);
    }

    #[test]
    fn every_agent_validates_and_every_preset_has_a_bundled_skill() {
        let mut cfg = AgentsConfig::default();
        merge_builtin_agents(&mut cfg);
        assert!(crate::agent_manager::validate_agents_config(&cfg).is_ok(), "{:?}", crate::agent_manager::validate_agents_config(&cfg));
        // 번들에 실제로 있는 스킬 이름만 쓴다.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("wrapper").join("vscode").join("resources").join("skills");
        for a in &cfg.sub_agents {
            assert!(dir.join(&a.name).join("SKILL.md").is_file(), "번들에 없는 스킬: {}", a.name);
        }
        let on_disk = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().join("SKILL.md").is_file()).count();
        assert_eq!(on_disk, cfg.sub_agents.len(), "번들 스킬마다 에이전트가 하나씩 있어야 한다");
    }

    #[test]
    fn merge_adds_missing_keeps_existing_and_respects_dismissal() {
        let mut cfg = AgentsConfig::default();
        let mut mine = SubAgentConfig::default();
        mine.id = "skill_pdf".into();
        mine.name = "내 PDF".into();
        cfg.sub_agents.push(mine);
        assert_eq!(merge_builtin_agents(&mut cfg), 18);
        assert_eq!(cfg.sub_agents.iter().find(|s| s.id == "skill_pdf").unwrap().name, "내 PDF", "사용자가 가진 것은 그대로");
        assert_eq!(merge_builtin_agents(&mut cfg), 0, "두 번째는 아무것도 더하지 않는다");

        // 하나를 지우고 저장 → 기록 → 다시 불러도 안 돌아온다.
        cfg.sub_agents.retain(|s| s.id != "skill_xlsx");
        record_dismissed(&mut cfg);
        assert_eq!(cfg.dismissed_builtin_agents, vec!["skill_xlsx".to_string()]);
        assert_eq!(merge_builtin_agents(&mut cfg), 0);
        assert!(!cfg.sub_agents.iter().any(|s| s.id == "skill_xlsx"));
    }

    #[test]
    fn three_anthropic_specific_agents_start_disabled_and_the_rest_auto() {
        let agents = builtin_skill_agents();
        let off: Vec<&str> = agents.iter().filter(|a| a.execution_mode == ExecutionMode::Disabled).map(|a| a.name.as_str()).collect();
        assert_eq!(off.len(), 3);
        for n in ["brand-guidelines", "academy-guide", "discernment-nudge"] {
            assert!(off.contains(&n), "{n}");
        }
        assert_eq!(agents.iter().filter(|a| a.execution_mode == ExecutionMode::Auto).count(), 16);
    }

    /// N-7: 마스터를 켜면 AUTO 스킬 에이전트 16개의 요약이 `call_sub_agent` 스키마로 매 턴 실린다.
    /// 실측 약 1,030 토큰(2026-12-10, 3.8k 글자) — 에이전트·스킬 요약이 늘어 이 예산을 넘으면 알아채게 한다.
    #[test]
    fn auto_routing_schema_for_the_bundled_agents_stays_small() {
        let mut cfg = crate::agent_manager::AgentsConfig::default();
        cfg.enabled = true;
        merge_builtin_agents(&mut cfg);
        let def = crate::agent_manager::build_auto_routing_tool_def(&cfg, &std::env::temp_dir()).expect("def");
        let toks = crate::compact::estimate_tools_tokens(&[def]);
        assert!(toks < 2_000, "AUTO 라우팅 스키마가 {toks} 토큰 — 매 턴 실리는 양이라 예산(2,000)을 넘기면 줄여야 한다");
    }
}

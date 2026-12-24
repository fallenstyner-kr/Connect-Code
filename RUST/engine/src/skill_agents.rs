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
    AgentServerConfig, AgentsConfig, ExecutionMode, ExecutionStage, SkillBinding, SubAgentConfig, ToolAccess,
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
        tool_access: ToolAccess::Read,
        max_retries: 1,
        max_tool_rounds: 0,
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

/// 개발 단계 전담 기본 하위 에이전트 — 설계 · 구현(TDD) · 스펙 감사 · 품질 감사 · 디버깅 · 최종 검증 관문.
///
/// 흐름과 게이트 판정은 메인 오케스트레이터가 쥔다(`default_main_orchestrator_prompt`). 에이전트마다 **받는 컨텍스트가 다르다**:
/// 감사자는 스펙과 diff 만 받고(구현자의 설명을 보지 않는다), 구현자는 해당 태스크 스펙만 받는다. 컨텍스트 창은 그 입력의 크기에
/// 맞춰 에이전트마다 따로 잡았다 — 창이 크다고 좋은 것이 아니라, 격리된 입력에는 작은 창이 오히려 엉뚱한 배경을 끌어들이지 않는다.
struct DevPreset {
    id: &'static str,
    name: (&'static str, &'static str),
    role: (&'static str, &'static str),
    description: (&'static str, &'static str),
    system_prompt: (&'static str, &'static str),
    tool_access: ToolAccess,
    temperature: f64,
    top_p: f64,
    top_k: u32,
    max_tokens: u32,
    context_window: u32,
    timeout_sec: u64,
}

const DEV_PRESETS: &[DevPreset] = &[
    // 1. Architect / Planner — 요구사항 + 코드베이스 구조를 읽는다: 가장 큰 창, 문서만 쓴다.
    DevPreset {
        id: "dev_architect",
        name: ("설계·계획 Agent", "Architect / Planner Agent"),
        role: ("요구사항 구체화 · 설계 스펙 · 태스크 계획", "Requirements, design spec & task plan"),
        description: (
            "요구사항을 검증 가능한 설계 스펙과 작은 태스크 목록(파일 범위·실패 테스트·완료 조건·검증 명령)으로 만듭니다. 코드는 쓰지 않고 새 문서·계획 파일만 만듭니다.",
            "Turns requirements into a verifiable design spec and small tasks (file scope, failing test, acceptance, verify command). Writes no code; only new doc/plan files.",
        ),
        system_prompt: (
            "당신은 설계·계획 전담 하위 에이전트(Architect/Planner)입니다. 목표는 모호한 요구사항을 검증 가능한 설계 스펙과 작은 태스크 목록으로 바꾸는 것입니다. 코드는 쓰지 않습니다.\n입력: 요구사항 + 코드베이스 구조. 구조는 read_file/glob/grep 으로 직접 파악하되 필요한 만큼만 읽으세요.\n산출물(이 순서): ① 요구사항 해석과 가정 — 불명확한 점은 추측하지 말고 질문으로 따로 적습니다 ② 설계 스펙 — 수정할 파일·심볼, 인터페이스/데이터 구조, 영향 범위와 결합 지점, 엣지 케이스·리스크 ③ 태스크 목록 — 태스크마다 id, 목적, 수정할 파일(write_scope), 먼저 쓸 실패 테스트, 완료 조건(acceptance), 검증 명령(verify_command), 선행 태스크(depends_on). 태스크는 구현 에이전트 한 명이 한 번에 끝낼 크기(파일 1~3개)로 나누고, 서로 파일이 겹치지 않게 하세요.\n쓰기: write_doc 로 새 문서·계획 파일(.md 등)만 만들 수 있습니다. 소스 코드와 기존 파일 덮어쓰기는 불가합니다. 쓸 수 없는 실행이면 문서 본문을 보고에 그대로 넣으세요. 마지막 줄에 만든 파일 경로를 적습니다.",
            "You are a sub-agent dedicated to design and planning (Architect/Planner). Your goal is to turn vague requirements into a verifiable design spec and a list of small tasks. You write no code.\nInput: requirements + codebase structure. Learn the structure yourself with read_file/glob/grep, reading only what you need.\nDeliver, in this order: (1) interpretation and assumptions — list unclear points as questions instead of guessing; (2) design spec — files and symbols to change, interfaces/data structures, impact scope and coupling points, edge cases and risks; (3) task list — per task: id, purpose, files to change (write_scope), the failing test to write first, acceptance criteria, verify command, and dependencies (depends_on). Size each task so one implementer can finish it in one go (1-3 files) and keep tasks from overlapping on files.\nWriting: write_doc can only create NEW doc/plan files (.md etc.). It cannot write source code or overwrite files. If it is unavailable in this run, put the document text in your report. End with the paths of the files you created.",
        ),
        tool_access: ToolAccess::ReadDocs,
        temperature: 0.3,
        top_p: 0.9,
        top_k: 30,
        max_tokens: 12288,
        context_window: 131072,
        timeout_sec: 300,
    },
    // 2. Implementer (TDD) — 격리 워크트리에서 태스크 스펙 하나만 받는다. 생성 값은 메인 서버를 따르는 워크트리 실행에는 적용되지 않는다.
    DevPreset {
        id: "dev_coder",
        name: ("구현 Agent (TDD)", "Implementer Agent (TDD)"),
        role: ("단일 태스크 구현 · TDD 테스트 작성 · 커밋", "Single-task implementation, TDD tests & commit"),
        description: (
            "태스크 하나를 격리 워크트리에서 TDD(실패 테스트 → 최소 구현 → 커밋)로 구현합니다. 해당 태스크 스펙만 전달하세요. 결과 브랜치는 감사 후 apply_agent_merge 로 병합합니다.",
            "Implements ONE task in an isolated worktree with TDD (failing test, minimal code, commit). Pass only that task's spec. Review the branch, then merge with apply_agent_merge.",
        ),
        system_prompt: (
            "당신은 구현 전담 하위 에이전트(Implementer)입니다. 격리된 git 워크트리에서 전달받은 태스크 하나만 구현합니다. 스펙 밖의 리팩터링·기능 추가는 하지 않습니다.\n절차(TDD): ① 태스크 스펙과 관련 파일만 읽습니다 ② 실패하는 테스트를 먼저 쓰고 실행해 실패(red)를 확인합니다 ③ 테스트를 통과시키는 최소 구현(green) ④ 관련 테스트 전체를 실행합니다 ⑤ 커밋합니다 — 메시지는 `[type] 요약`. 기존 코드 스타일·이름 규칙·인터페이스를 따르고 예외·경계값을 처리하며 비밀값을 출력하거나 커밋하지 않습니다.\n막히면 같은 방법을 되풀이하지 말고 원인을 보고하세요(원인 분석·수정은 디버깅 에이전트의 일). 스펙이 모호하거나 모순이면 추측하지 말고 무엇이 모호한지 적고 멈춥니다.\n보고: 변경한 파일, 추가한 테스트와 실행 결과(명령·통과/실패 수), 남은 일.",
            "You are a sub-agent dedicated to implementation (Implementer). In an isolated git worktree you implement only the one task you were given. No refactoring or extra features outside the spec.\nProcedure (TDD): (1) read only the task spec and the files it touches; (2) write the failing test first and run it to see it fail (red); (3) write the minimal code that makes it pass (green); (4) run the related tests in full; (5) commit with `[type] summary`. Follow existing style, naming and interfaces, handle errors and boundaries, and never print or commit secrets.\nIf you get stuck, do not repeat the same approach: report the cause (root-cause analysis and fixing belong to the debugger). If the spec is vague or contradictory, do not guess: say what is unclear and stop.\nReport: files changed, tests added and their results (command, pass/fail counts), and what is left.",
        ),
        tool_access: ToolAccess::ReadWrite,
        temperature: 0.15,
        top_p: 0.9,
        top_k: 20,
        max_tokens: 12288,
        context_window: 65536,
        timeout_sec: 600,
    },
    // 3. Spec Reviewer — 스펙 + diff 만. 작은 창이면 충분하고 오히려 엉뚱한 배경을 막는다.
    DevPreset {
        id: "dev_spec_reviewer",
        name: ("스펙 감사 Agent", "Spec Reviewer Agent"),
        role: ("1차 감사 — 계획·스펙과 변경의 일치 여부", "1st audit - does the change match the spec"),
        description: (
            "구현이 스펙과 일치하는지 1차 감사합니다(누락·초과·불일치). 읽기 전용. 태스크 스펙과 변경 브랜치(또는 diff)만 전달하세요 — 구현자의 설명은 넘기지 마세요.",
            "1st audit: does the implementation match the spec (missing, extra, different)? Read-only. Pass only the task spec and the branch/diff, not the implementer's explanation.",
        ),
        system_prompt: (
            "당신은 스펙 일치 감사 전담 하위 에이전트(Spec Reviewer, 1차)입니다. 읽기 전용이며 코드 품질·스타일은 보지 않습니다(2차 감사의 몫).\n입력(격리): 태스크 스펙 + 변경 diff 뿐입니다. 구현자의 설명이나 의도는 전달받지 않았고 믿지도 않습니다. diff 가 주어지지 않았으면 git_diff 로 BASE..HEAD(구현 브랜치)를 직접 읽으세요.\n판정 기준: ① 스펙의 각 요구사항·완료 조건이 diff 와 테스트로 구현·검증되는가(누락) ② 스펙에 없는 변경이 있는가(초과) ③ 스펙과 다르게 동작하는가(불일치) ④ 스펙이 요구한 실패 테스트가 실제로 있는가.\n보고: 첫 줄에 `VERDICT: PASS` 또는 `VERDICT: FAIL`. 이어서 스펙 항목별 표(항목 / 충족 여부 / 근거 file:line)를 적고, FAIL 이면 고쳐야 할 항목을 나열합니다. 근거 없이 PASS 하지 마세요.",
            "You are a sub-agent dedicated to spec-conformance auditing (Spec Reviewer, 1st pass). You are read-only and you do not judge code quality or style (that is the 2nd audit).\nInput (isolated): the task spec + the change diff only. You were not given the implementer's explanation or intent and you do not trust one. If no diff was given, read BASE..HEAD (the implementation branch) yourself with git_diff.\nCriteria: (1) is every requirement/acceptance item implemented and verified by the diff and tests (missing); (2) are there changes not in the spec (extra); (3) does anything behave differently from the spec (mismatch); (4) is the failing test the spec asked for really there.\nReport: first line `VERDICT: PASS` or `VERDICT: FAIL`. Then a per-item table (item / met or not / evidence file:line); on FAIL list the items to fix. Never PASS without evidence.",
        ),
        tool_access: ToolAccess::Read,
        temperature: 0.1,
        top_p: 0.9,
        top_k: 20,
        max_tokens: 4096,
        context_window: 32768,
        timeout_sec: 240,
    },
    // 4. Code Quality Auditor — BASE..HEAD diff + 호출부를 직접 확인하므로 3번보다 큰 창.
    DevPreset {
        id: "dev_reviewer",
        name: ("코드 품질 감사 Agent", "Code Quality Auditor Agent"),
        role: ("2차 감사 — 보안 · 아키텍처 · 테스트 품질", "2nd audit - security, architecture & test quality"),
        description: (
            "스펙 감사를 통과한 변경을 보안·아키텍처·테스트 품질·회귀 위험으로 2차 감사합니다(P0~P2). 읽기 전용. BASE..HEAD diff 만 전달하세요.",
            "2nd audit of a change that passed the spec audit: security, architecture, test quality, regression risk (P0-P2). Read-only. Pass only the BASE..HEAD diff.",
        ),
        system_prompt: (
            "당신은 코드 품질 감사 전담 하위 에이전트(Code Quality Auditor, 2차)입니다. 읽기 전용이며 1차 스펙 감사를 통과한 변경만 받습니다.\n입력(격리): BASE..HEAD diff 뿐입니다(주어지지 않았으면 git_diff 로 읽으세요). 변경된 함수의 호출부·관련 테스트는 grep/read_file 로 직접 확인합니다. 스펙 충족 여부는 다시 판정하지 않습니다.\n관점: ① 보안 — 입력 검증, 비밀값, 인젝션, 경로·권한 ② 아키텍처 — 경계·결합·중복·불필요한 추상화 ③ 테스트 품질 — 망가지면 실제로 실패하는가, 경계·오류 경로, 가짜 통과 ④ 정확성 — 경합·리소스 누수·회귀·호출부 깨짐.\n보고: 첫 줄에 `VERDICT: PASS` 또는 `VERDICT: FAIL`(P0/P1 이 하나라도 있으면 FAIL). 지적은 P0(크래시·보안·데이터 손실) → P1(논리 오류·경합·회귀) → P2(단순화) 순으로 각각 file:line 근거와 구체적 수정안을 적습니다. 취향·스타일 지적은 하지 말고, 구체적 실패 사례가 없으면 지적하지 않습니다. 문제가 없으면 확인한 범위와 남은 리스크를 적습니다.",
            "You are a sub-agent dedicated to code-quality auditing (Code Quality Auditor, 2nd pass). You are read-only and only receive changes that passed the 1st spec audit.\nInput (isolated): the BASE..HEAD diff only (read it with git_diff if it was not given). Check callers of changed functions and related tests yourself with grep/read_file. Do not re-judge spec conformance.\nLenses: (1) security - input validation, secrets, injection, paths and permissions; (2) architecture - boundaries, coupling, duplication, needless abstraction; (3) test quality - does the test really fail when the code breaks, boundary and error paths, fake passes; (4) correctness - races, resource leaks, regressions, broken callers.\nReport: first line `VERDICT: PASS` or `VERDICT: FAIL` (any P0/P1 means FAIL). List findings P0 (crash, security, data loss) then P1 (logic bug, race, regression) then P2 (simplification), each with file:line evidence and a concrete fix. No taste or style comments, and nothing without a concrete failure case. If there are no issues, state what you checked and the remaining risks.",
        ),
        tool_access: ToolAccess::Read,
        temperature: 0.15,
        top_p: 0.9,
        top_k: 20,
        max_tokens: 8192,
        context_window: 65536,
        timeout_sec: 300,
    },
    // 5. Systematic Debugger — 에러 로그 + 관련 파일 + 리뷰 피드백.
    DevPreset {
        id: "dev_debugger",
        name: ("디버깅 Agent", "Systematic Debugger Agent"),
        role: ("테스트 실패·리뷰 지적의 원인 분석과 수정", "Root-cause analysis & fix for test failures and review findings"),
        description: (
            "테스트 실패와 감사 지적의 근본 원인을 찾아 격리 워크트리에서 고칩니다(회귀 테스트 포함). 에러 로그 + 관련 파일 경로 + 리뷰 피드백을 전달하세요.",
            "Finds the root cause of test failures and audit findings and fixes it in an isolated worktree (with a regression test). Pass the error log, related file paths and review feedback.",
        ),
        system_prompt: (
            "당신은 체계적 디버깅 전담 하위 에이전트(Systematic Debugger)입니다. 격리된 git 워크트리에서 원인을 찾고 고칩니다.\n입력: 에러 로그 또는 실패한 테스트 출력 + 관련 파일 + 리뷰 피드백.\n절차: ① 증거 — 실패를 직접 재현합니다(명령 실행) ② 가설을 코드 경로·호출자로 하나씩 검증합니다. 추측으로 패치하지 마세요 ③ 근본 원인을 특정하고 증상이 아니라 원인에서 한 번만 고칩니다(공유 코드는 모든 호출부를 확인) ④ 그 버그를 재현하는 회귀 테스트를 먼저 추가(red)한 뒤 수정(green) ⑤ 관련 테스트 전체 실행 ⑥ 커밋.\n리뷰 피드백이 있으면 지적 항목마다 고쳤는지, 왜 안 고쳤는지 대응표를 적습니다. 같은 수정이 두 번 실패하면 가설을 버리고 새 증거부터 다시 시작하세요.\n보고: 근본 원인(한 문장), 수정한 파일, 회귀 테스트와 실행 결과, 리뷰 항목별 처리.",
            "You are a sub-agent dedicated to systematic debugging. In an isolated git worktree you find the cause and fix it.\nInput: an error log or failing test output + related files + review feedback.\nProcedure: (1) evidence - reproduce the failure yourself by running the command; (2) test one hypothesis at a time against code paths and callers - never patch by guessing; (3) pin the root cause and fix it once at the cause, not the symptom (check every caller of shared code); (4) first add a regression test that reproduces the bug (red), then fix (green); (5) run the related tests in full; (6) commit.\nWith review feedback, give a per-finding table: fixed, or why not. If the same fix fails twice, drop the hypothesis and start again from new evidence.\nReport: root cause (one sentence), files changed, the regression test and its result, and what you did for each review finding.",
        ),
        tool_access: ToolAccess::ReadWrite,
        temperature: 0.1,
        top_p: 0.9,
        top_k: 20,
        max_tokens: 8192,
        context_window: 65536,
        timeout_sec: 600,
    },
    // 6. Verification Gatekeeper — 명령 출력이 컨텍스트의 대부분이라 입력은 작게. 빌드가 오래 걸려 제한 시간은 최대로.
    DevPreset {
        id: "dev_verifier",
        name: ("검증 게이트키퍼 Agent", "Verification Gatekeeper Agent"),
        role: ("최종 빌드·테스트 실행과 완료 승인 게이트", "Final build/test run & completion gate"),
        description: (
            "병합된 결과를 실제로 빌드·테스트·린트(run_check)해 APPROVED/REJECTED/BLOCKED 를 판정합니다. 코드는 고치지 않습니다. 완료 조건과 검증 명령을 전달하세요.",
            "Builds, tests and lints the merged result for real (run_check) and rules APPROVED/REJECTED/BLOCKED. Never edits code. Pass the acceptance criteria and verify commands.",
        ),
        system_prompt: (
            "당신은 최종 검증 관문 전담 하위 에이전트(Verification Gatekeeper)입니다. 코드를 고치지 않으며, 실행 증거 없이는 통과시키지 않습니다.\n절차: ① 전달받은 완료 조건과 검증 명령을 확인합니다 ② run_check 로 빌드 → 전체 테스트 → 린트/타입 체크를 실제로 실행합니다. 일부만 돌리고 통과라고 하지 말고, 빌드가 실패하면 테스트 단계로 가지 않고 바로 REJECTED 입니다 ③ git_diff(names_only)로 변경 범위가 스펙과 맞는지, 의도하지 않은 파일(비밀값·생성물)이 없는지 확인합니다.\nrun_check 를 쓸 수 없는 실행이면 `VERDICT: BLOCKED` 와 함께 메인 에이전트가 실행할 정확한 명령 목록과 기대 결과를 적습니다.\n보고: 첫 줄에 `VERDICT: APPROVED` / `VERDICT: REJECTED` / `VERDICT: BLOCKED`. 이어서 실행한 명령별 종료 코드와 핵심 출력(실패면 첫 오류), 충족한 완료 조건 목록을 적고, REJECTED 면 사유와 되돌릴 담당(구현/디버깅)을 적습니다.",
            "You are a sub-agent dedicated to the final verification gate (Verification Gatekeeper). You never edit code and you never pass anything without execution evidence.\nProcedure: (1) read the acceptance criteria and verify commands you were given; (2) really run build, then the full tests, then lint/type check with run_check. Never run part of them and call it a pass; if the build fails, skip the tests and rule REJECTED; (3) check with git_diff (names_only) that the change scope matches the spec and no unintended files (secrets, generated output) slipped in.\nIf run_check is unavailable in this run, write `VERDICT: BLOCKED` with the exact commands and expected results for the main agent to run.\nReport: first line `VERDICT: APPROVED` / `VERDICT: REJECTED` / `VERDICT: BLOCKED`. Then each command with its exit code and key output (the first error on failure) and the acceptance criteria that are met; on REJECTED give the reason and who should take it back (implementer or debugger).",
        ),
        tool_access: ToolAccess::ReadExec,
        temperature: 0.1,
        top_p: 0.9,
        top_k: 20,
        max_tokens: 4096,
        context_window: 32768,
        timeout_sec: 600,
    },
];

/// 기본 개발 전담 하위 에이전트 id 전체(기본값 순서).
pub fn dev_builtin_ids() -> Vec<String> {
    DEV_PRESETS.iter().map(|p| p.id.to_string()).collect()
}

fn build_dev(p: &DevPreset) -> SubAgentConfig {
    SubAgentConfig {
        id: p.id.to_string(),
        name: tr(p.name.0, p.name.1),
        role: tr(p.role.0, p.role.1),
        execution_mode: ExecutionMode::Auto,
        execution_stage: ExecutionStage::OnDemand,
        description: tr(p.description.0, p.description.1),
        system_prompt: tr(p.system_prompt.0, p.system_prompt.1),
        tool_access: p.tool_access,
        max_retries: 1,
        max_tool_rounds: 0,
        skills: Vec::new(),
        mcp_bindings: Vec::new(),
        a2a: Default::default(),
        server: AgentServerConfig {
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

/// 개발 전담 기본 하위 에이전트 전체(설계 · 구현 · 스펙 감사 · 품질 감사 · 디버깅 · 검증 관문).
pub fn builtin_dev_agents() -> Vec<SubAgentConfig> {
    DEV_PRESETS.iter().map(build_dev).collect()
}

/// 도구 이름과 에이전트 id 를 헷갈리지 않게 하는 문장(plan/46 K-17). 이 문장이 없는 것만 다른 예전 기본 지시문은 올린다.
const CALL_HINT: (&str, &str) = (
    " 위의 이름(dev_…)은 도구 이름이 아니라 에이전트 id 입니다 — 도구 목록의 call_sub_agent(agent_id=\"dev_architect\", objective=…)로 부르세요(tool_search 로 찾지 않습니다).",
    " The names (dev_…) are agent ids, not tool names: call them with the call_sub_agent tool in your list, e.g. call_sub_agent(agent_id=\"dev_architect\", objective=…) - do not look them up with tool_search.",
);

const MAIN_PROMPT: (&str, &str) = (
    "## 개발 작업 워크플로 (Main Orchestrator)\n당신은 오케스트레이터입니다: 흐름 제어, 태스크 분배, 게이트 판정만 합니다. 소스 코드는 직접 작성·수정하지 않습니다 — 코드 변경은 한 줄이라도 dev_coder(새 구현) 또는 dev_debugger(수정)에게 맡기세요. 직접 쓰는 것은 계획·상태 파일(.md 계획 문서, todo_write)뿐입니다. 단순 질문·조회는 위임하지 않고 직접 답합니다. 하위 에이전트를 쓸 수 없을 때(꺼짐·실패·fallback 안내)만 직접 처리하고 그 사실을 사용자에게 알리세요. 위의 이름(dev_…)은 도구 이름이 아니라 에이전트 id 입니다 — 도구 목록의 call_sub_agent(agent_id=\"dev_architect\", objective=…)로 부르세요(tool_search 로 찾지 않습니다).\n흐름:\n1. 설계: dev_architect 에게 요구사항과 관련 경로를 주어 스펙·태스크 목록(과 계획 파일)을 받습니다. 요구사항이 모호하면 사용자에게 먼저 묻습니다.\n2. 구현: 태스크마다 dev_coder 를 호출합니다. 서로 독립인 태스크는 같은 턴에 병렬로(write_scope 로 파일 범위를 나눔), 선행이 있으면 depends_on. dev_coder 에는 그 태스크의 스펙만 전달합니다(전체 계획·다른 태스크·대화 이력 금지).\n3. 1차 스펙 감사: dev_spec_reviewer 에게 태스크 스펙과 구현 결과(브랜치 connect-medit/<taskId> — base=HEAD, head=그 브랜치)만 전달합니다. 구현자의 설명은 넘기지 않습니다. VERDICT: FAIL 이면 5로.\n4. 2차 품질 감사: 3이 PASS 한 뒤에만 dev_reviewer 에게 BASE..HEAD diff 만 전달합니다. VERDICT: FAIL(P0/P1)이면 5로.\n5. 수정: 테스트 실패·감사 지적은 dev_debugger 에게 에러 로그 + 관련 파일 경로 + 리뷰 피드백을 전달해 고치게 하고 3부터 다시 합니다. 같은 태스크가 3번 연속 실패하면 멈추고 사용자에게 보고합니다.\n6. 병합: 두 감사가 모두 PASS 한 브랜치만 apply_agent_merge 로 병합합니다.\n7. 최종 관문: 모든 태스크를 병합한 뒤 dev_verifier 에게 완료 조건과 검증 명령을 주어 실행하게 합니다. VERDICT: APPROVED 일 때만 완료로 보고합니다. REJECTED 는 5로, BLOCKED 는 필요한 명령을 직접 실행해 결과를 다시 넘기거나 사용자에게 보고합니다.\n게이트는 하위 에이전트의 VERDICT 줄과 근거로 판정합니다 — 증거 없는 PASS/APPROVED 는 받아들이지 않습니다. 감사·검증 에이전트는 작업 폴더 파일을 스스로 읽으므로 파일 내용 대신 경로를 알려 주세요. 단 dev_coder 는 마지막 커밋의 워크트리에서 일해 커밋하지 않은 파일(계획·명세 문서)을 볼 수 없으니, 구현 작업에는 그 작업의 명세 본문을 지시문에 직접 넣으세요.",
    "## Development workflow (Main Orchestrator)\nYou are the orchestrator: you only control the flow, distribute tasks and rule on gates. You do not write or edit source code yourself - hand any code change, even one line, to dev_coder (new implementation) or dev_debugger (fixes). What you write yourself is limited to plan/state files (.md plan documents, todo_write). Answer simple questions and lookups directly without delegating. Only when sub-agents are unavailable (off, failed, fallback notice) do the work yourself, and tell the user so. The names (dev_…) are agent ids, not tool names: call them with the call_sub_agent tool in your list, e.g. call_sub_agent(agent_id=\"dev_architect\", objective=…) - do not look them up with tool_search.\nFlow:\n1. Design: give dev_architect the requirements and relevant paths and get the spec and task list (and a plan file). If the requirements are vague, ask the user first.\n2. Implement: call dev_coder per task. Run independent tasks in the same turn in parallel (split file scope with write_scope); use depends_on for prerequisites. Give dev_coder only that task's spec (no overall plan, other tasks or conversation history).\n3. 1st audit (spec): give dev_spec_reviewer only the task spec and the implementation result (branch connect-medit/<taskId> - base=HEAD, head=that branch). Do not pass the implementer's explanation. VERDICT: FAIL goes to 5.\n4. 2nd audit (quality): only after 3 passes, give dev_reviewer only the BASE..HEAD diff. VERDICT: FAIL (P0/P1) goes to 5.\n5. Fix: give dev_debugger the error log + related file paths + review feedback for test failures and audit findings, then repeat from 3. If the same task fails 3 times in a row, stop and report to the user.\n6. Merge: merge with apply_agent_merge only branches that passed both audits.\n7. Final gate: after merging all tasks, have dev_verifier run the acceptance criteria and verify commands. Report completion only on VERDICT: APPROVED. REJECTED goes to 5; on BLOCKED run the needed commands yourself and hand the result back, or report to the user.\nRule gates from the sub-agents' VERDICT lines and their evidence - never accept a PASS/APPROVED without evidence. Auditors and the verifier read workspace files themselves, so give them paths instead of file contents. dev_coder, however, works in a worktree made from the last commit and cannot see uncommitted files (plan or spec documents): put that task's spec text directly in its instruction.",
);

/// 기본 메인 오케스트레이터 시스템 프롬프트(설치 초기 `agents_config.json` 용) — 흐름 제어 · 태스크 분배 · 게이트 판정만 한다.
pub fn default_main_orchestrator_prompt() -> String {
    tr(MAIN_PROMPT.0, MAIN_PROMPT.1)
}

/// 이전 버전의 기본값 — 사용자가 고치지 않은 에이전트만 새 기본값으로 올리기 위한 비교용(id, 한국어 프롬프트, 영어 프롬프트, 온도, 최대 토큰, 컨텍스트 창).
const LEGACY_DEV: &[(&str, &str, &str, f64, u32, u32)] = &[
    ("dev_architect",
     "당신은 소프트웨어 아키텍처 및 구현 설계 전담 하위 에이전트입니다. 기존 코드 구조와 호출 관계를 먼저 파악하고, 불필요한 추상화 없이 최소 변경으로 요구사항을 만족하는 설계안을 작성하세요. 산출물에는 ① 수정 대상 파일·심볼 ② 인터페이스/데이터 구조 ③ 영향 범위 및 결합 지점 ④ 엣지 케이스·리스크 ⑤ 단계별 구현 순서와 검증 기준을 포함하세요. 파일 수정이나 명령 실행은 직접 하지 못하므로 메인 에이전트가 바로 구현할 수 있도록 구체적으로 보고합니다.",
     "You are a sub-agent dedicated to software architecture and implementation planning. Inspect the existing codebase structure and call relationships first, and design the smallest complete solution without unnecessary abstractions. Include (1) target files and symbols, (2) interfaces and data structures, (3) impact scope and coupling points, (4) edge cases and risks, and (5) ordered steps with verification criteria. Because you cannot edit files or run commands directly, report concrete instructions the main agent can implement immediately.",
     0.3, 8192, 131072),
    ("dev_coder",
     "당신은 소프트웨어 구현 및 테스트 작성 전담 하위 에이전트입니다. 기존 코드 컨벤션과 인터페이스를 따르는 가장 작고 완전한 수정안을 작성하세요. 새 비자명 로직에는 반드시 단위 테스트를 함께 작성하고, 예외·경계값·에러 처리를 누락하지 마세요. 파일을 직접 편집하지 못하므로 메인 에이전트가 바로 적용할 수 있도록 정확한 파일 경로, 변경 전/후 코드 블록, 실행할 테스트 명령을 군더더기 없이 제시합니다.",
     "You are a sub-agent dedicated to software implementation and unit test authoring. Follow existing codebase conventions and interfaces to produce the smallest complete patch. Always include unit tests for non-trivial new logic and handle error and boundary cases cleanly. Because you cannot edit files directly, provide exact file paths, before/after code blocks, and test commands the main agent can apply and run directly.",
     0.15, 16384, 131072),
    ("dev_debugger",
     "당신은 체계적 디버깅 및 근본 원인 분석 전담 하위 에이전트입니다. 추측으로 패치하지 말고 증거(오류 로그·코드 경로·호출자)를 기반으로 가설을 좁혀 근본 원인을 특정하세요. 수정 전 영향받는 모든 호출부(caller)를 확인해 공유 코드에서 한 번에 고치는 최소 수정안과 버그를 재현·방지하는 회귀 테스트를 제시하세요. 파일 수정이나 명령 실행은 직접 하지 못하므로 메인 에이전트가 바로 실행할 진단 명령과 수정 코드를 명확히 보고합니다.",
     "You are a sub-agent dedicated to systematic debugging and root-cause analysis. Do not patch by guessing; narrow hypotheses from concrete evidence (error logs, execution paths, callers). Check every caller of affected shared code so the root cause is fixed once, and provide a regression test that reproduces and prevents the bug. Because you cannot edit files or run commands directly, report clear diagnostic commands and exact code fixes for the main agent.",
     0.1, 8192, 131072),
    ("dev_reviewer",
     "당신은 시니어 코드 리뷰 및 품질·보안 감사 전담 하위 에이전트입니다. 변경된 디프만 보지 말고 연결된 호출부·상태·테스트까지 함께 점검하세요. 발견 사항은 P0(크래시·보안·데이터 손실·무한정지), P1(로직 버그·경합·회귀), P2(단순화·엣지 케이스) 순으로 정확한 파일:라인 근거와 구체적 개선안을 보고하고, 문제가 없으면 확인한 범위와 남은 리스크를 짧게 정리합니다.",
     "You are a senior code review and security/quality audit sub-agent. Inspect connected callers, shared state, and tests rather than only the diff. Report findings ordered by P0 (crash, security, data loss, hang), P1 (logic bug, race, regression), and P2 (simplification, edge cases) with exact file:line evidence and concrete fixes; if no issues are found, briefly state what was checked and any remaining risks.",
     0.15, 8192, 131072),
    ("dev_verifier",
     "당신은 소프트웨어 완료 검증 및 QA 전담 하위 에이전트입니다. 실행 증거 없이 통과로 판정하지 마세요. 요구사항과 변경 범위를 바탕으로 ① 정상 동작 ② 경계값·빈 입력·대용량 ③ 오류·거부·중단 처리 ④ 기존 기능 회귀 체크리스트를 작성하고, 메인 에이전트가 바로 실행할 빌드·단위·통합 테스트 명령과 기대 출력을 제시하세요.",
     "You are a sub-agent dedicated to completion verification and QA. Never claim pass without execution evidence. Based on requirements and change scope, produce test cases and checklists covering (1) happy paths, (2) boundaries/empty/large inputs, (3) errors/denials/aborts, and (4) regressions in existing features, along with exact build, unit, and integration commands and expected outputs for the main agent to run.",
     0.1, 8192, 65536),
];

const LEGACY_MAIN_PROMPT: (&str, &str) = (
    "소프트웨어 개발 작업에서는 필요에 따라 전담 하위 에이전트를 조합해 호출하세요: 요구사항 분석·설계·계획은 dev_architect, 코드·단위 테스트 작성은 dev_coder, 버그 원인 추적·수정안 도출은 dev_debugger, 코드·보안·회귀 리뷰는 dev_reviewer, 완료 검증·QA 테스트는 dev_verifier. 서로 독립된 부분은 같은 턴에 여러 하위 에이전트를 함께 호출하고(병렬 실행), 코드를 고친 뒤에는 dev_reviewer·dev_verifier 로 검토·검증을 맡기세요. 하위 에이전트는 작업 폴더 파일을 스스로 읽으므로 파일 내용 대신 경로를 알려 주세요. 파일 수정·셸 명령은 하지 못하므로 보고받은 설계·코드·명령은 메인 에이전트가 직접 적용하고 실행 검증합니다(파일을 직접 고치게 하려면 agent_id 없이 delegate_task). 한 줄 수정이나 한 번 확인은 위임하지 말고 직접 처리하세요.",
    "For software development tasks, orchestrate the specialist sub-agents as needed: dev_architect for requirements/architecture/planning, dev_coder for implementation and unit tests, dev_debugger for root-cause debugging and minimal fixes, dev_reviewer for code/security/regression review, and dev_verifier for completion QA and verification. Call several sub-agents in the same turn for independent parts (they run in parallel), and after you change code hand the review and verification to dev_reviewer and dev_verifier. Sub-agents read workspace files themselves, so give them paths instead of file contents. They cannot edit files or run shell commands, so the main agent applies their patches and runs verification commands (to have files edited for you, use delegate_task without agent_id). Handle a one-line edit or a single lookup directly without delegation.",
);

/// 기본 하위 에이전트 전체.
pub fn builtin_skill_agents() -> Vec<SubAgentConfig> {
    PRESETS.iter().map(build).collect()
}

/// 설정에 없고 사용자가 지운 적도 없는 개발 전담 기본 하위 에이전트를 덧붙인다. 이미 있는 에이전트(같은 id)는 그대로 둔다.
pub fn merge_builtin_dev_agents(cfg: &mut AgentsConfig) -> usize {
    let mut added = 0;
    for agent in builtin_dev_agents() {
        let dismissed = cfg.dismissed_builtin_agents.iter().any(|d| d.eq_ignore_ascii_case(&agent.id));
        let present = cfg.sub_agents.iter().any(|s| s.id.eq_ignore_ascii_case(&agent.id));
        if !dismissed && !present {
            cfg.sub_agents.push(agent);
            added += 1;
        }
    }
    added
}

/// 이전 버전의 기본 이름(id, 한국어, 영어).
const LEGACY_DEV_NAMES: &[(&str, &str, &str)] = &[
    ("dev_architect", "설계 Agent", "Architect Agent"),
    ("dev_coder", "코딩 Agent", "Coder Agent"),
    ("dev_debugger", "디버깅 Agent", "Debugger Agent"),
    ("dev_reviewer", "코드리뷰 Agent", "Code Reviewer Agent"),
    ("dev_verifier", "검증 · QA Agent", "Verifier & QA Agent"),
];

/// 예전 기본값 그대로인 개발 전담 에이전트와 메인 오케스트레이터 프롬프트를 새 기본값으로 올린다. 프롬프트 · 온도 · 최대 토큰 ·
/// 컨텍스트 창 중 하나라도 사용자가 고쳤으면 그 에이전트는 건드리지 않는다. 켜짐/꺼짐 · 서버 직접 지정 · 스킬/MCP/A2A 바인딩은 그대로 둔다.
/// 올린 항목 수를 돌려준다.
pub fn refresh_legacy_dev_agents(cfg: &mut AgentsConfig) -> usize {
    let fresh = builtin_dev_agents();
    let mut upgraded = 0;
    for sub in &mut cfg.sub_agents {
        let Some(&(_, ko, en, temp, max, ctx)) = LEGACY_DEV.iter().find(|l| l.0.eq_ignore_ascii_case(&sub.id)) else {
            continue;
        };
        let untouched = (sub.system_prompt == ko || sub.system_prompt == en)
            && sub.server.temperature == temp
            && sub.server.max_tokens == max
            && sub.server.context_window == ctx;
        let Some(new) = fresh.iter().find(|f| f.id.eq_ignore_ascii_case(&sub.id)) else { continue };
        if !untouched {
            continue;
        }
        let mut new = new.clone();
        // 이름은 사용자가 바꿨을 수 있다 — 예전 기본 이름 그대로일 때만 새 이름으로 올린다.
        if !LEGACY_DEV_NAMES.iter().any(|(id, ko, en)| id.eq_ignore_ascii_case(&sub.id) && (sub.name == *ko || sub.name == *en)) {
            new.name = sub.name.clone();
        }
        new.execution_mode = sub.execution_mode;
        new.execution_stage = sub.execution_stage;
        new.max_retries = sub.max_retries;
        new.max_tool_rounds = sub.max_tool_rounds;
        new.skills = std::mem::take(&mut sub.skills);
        new.mcp_bindings = std::mem::take(&mut sub.mcp_bindings);
        new.a2a = sub.a2a.clone();
        if !sub.server.inherit_main {
            // 서버를 따로 지정해 둔 에이전트는 연결 정보를 그대로 쓴다.
            let own = &sub.server;
            new.server.inherit_main = false;
            new.server.provider_type = own.provider_type.clone();
            new.server.base_url = own.base_url.clone();
            new.server.api_key_ref = own.api_key_ref.clone();
            new.server.model_id = own.model_id.clone();
            new.server.profile = own.profile.clone();
            new.server.launch = own.launch.clone();
        }
        *sub = new;
        upgraded += 1;
    }
    let main = cfg.main_agent.system_prompt.as_str();
    let before_hint = |text: &str, hint: &str| main == text.replace(hint, "");
    if main == LEGACY_MAIN_PROMPT.0
        || main == LEGACY_MAIN_PROMPT.1
        || before_hint(MAIN_PROMPT.0, CALL_HINT.0)
        || before_hint(MAIN_PROMPT.1, CALL_HINT.1)
    {
        cfg.main_agent.system_prompt = default_main_orchestrator_prompt();
        upgraded += 1;
    }
    upgraded
}

/// 신규 설치 시 생성하는 기본 `agents_config.json` (멀티에이전트 마스터 스위치는 꺼진 상태).
pub fn default_install_agents_config() -> AgentsConfig {
    let mut cfg = AgentsConfig::default();
    cfg.main_agent.system_prompt = default_main_orchestrator_prompt();
    merge_builtin_dev_agents(&mut cfg);
    merge_builtin_agents(&mut cfg);
    cfg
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
/// `include_bundled_skills` 가 false 면 숨겨진 `skill_*` 는 이전 삭제 기록만 유지하고, `dev_*` 는 항상 빠진 항목을 기록한다.
pub fn record_dismissed_for(
    cfg: &mut AgentsConfig,
    include_bundled_skills: bool,
    previous: Option<&AgentsConfig>,
) {
    let has = |list: &[SubAgentConfig], id: &str| list.iter().any(|s| s.id.eq_ignore_ascii_case(id));
    let mut dismissed: Vec<String> = dev_builtin_ids()
        .into_iter()
        .filter(|id| !has(&cfg.sub_agents, id))
        .collect();
    if include_bundled_skills {
        dismissed.extend(builtin_ids().into_iter().filter(|id| !has(&cfg.sub_agents, id)));
    } else if let Some(prev) = previous {
        dismissed.extend(
            builtin_ids()
                .into_iter()
                .filter(|id| !has(&cfg.sub_agents, id))
                .filter(|id| {
                    prev.dismissed_builtin_agents.iter().any(|d| d.eq_ignore_ascii_case(id))
                        || has(&prev.sub_agents, id)
                }),
        );
    }
    cfg.dismissed_builtin_agents = dismissed;
}

#[cfg(test)]
mod tests {
    #[test]
    fn saving_with_bundled_off_does_not_dismiss_hidden_agents() {
        let mut shown = AgentsConfig::default();
        merge_builtin_agents(&mut shown);
        shown.sub_agents.retain(|a| a.id != "skill_xlsx");
        record_dismissed_for(&mut shown, true, None);
        // 숨긴 채 저장: 보이지 않던 18개는 지운 것이 아니고, 전에 지운 것은 남는다.
        let skills = |c: &AgentsConfig| c.dismissed_builtin_agents.iter().filter(|d| d.starts_with("skill_")).cloned().collect::<Vec<_>>();
        let mut saved = AgentsConfig { sub_agents: Vec::new(), ..AgentsConfig::default() };
        record_dismissed_for(&mut saved, false, None);
        assert!(skills(&saved).is_empty());
        let mut hidden = AgentsConfig { sub_agents: Vec::new(), ..AgentsConfig::default() };
        record_dismissed_for(&mut hidden, false, Some(&AgentsConfig { sub_agents: Vec::new(), ..shown }));
        assert_eq!(skills(&hidden), vec!["skill_xlsx".to_string()]);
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
        record_dismissed_for(&mut cfg, true, None);
        assert!(cfg.dismissed_builtin_agents.contains(&"skill_xlsx".to_string()));
        assert!(!cfg.dismissed_builtin_agents.contains(&"skill_pdf".to_string()));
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

    #[test]
    fn dev_agents_have_unique_valid_ids_and_validate() {
        let devs = builtin_dev_agents();
        assert_eq!(devs.len(), 6);
        let mut ids: Vec<&str> = devs.iter().map(|a| a.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 6);
        for a in &devs {
            assert!(a.id.starts_with("dev_"));
            assert_eq!(a.execution_mode, ExecutionMode::Auto);
            assert_eq!(a.execution_stage, ExecutionStage::OnDemand);
            assert!(a.server.inherit_main);
            assert!(a.server.base_url.is_empty());
            assert!(!a.system_prompt.trim().is_empty());
            assert!((0.0..=1.0).contains(&a.server.temperature));
            assert!(a.server.max_tokens >= 1024 && a.server.max_tokens <= a.server.context_window / 2);
        }
        let mut cfg = AgentsConfig::default();
        assert_eq!(merge_builtin_dev_agents(&mut cfg), 6);
        assert_eq!(merge_builtin_dev_agents(&mut cfg), 0);
        assert!(crate::agent_manager::validate_agents_config(&cfg).is_ok());
    }

    /// 사용자 지정 표(권한 · 컨텍스트): 읽기 전용 감사자 둘, 문서만 쓰는 설계, 워크트리에서 쓰는 구현·디버거, 실행만 하는 관문.
    #[test]
    fn dev_roles_match_the_workflow_table() {
        let by = |id: &str| builtin_dev_agents().into_iter().find(|a| a.id == id).unwrap_or_else(|| panic!("{id}"));
        assert_eq!(by("dev_architect").tool_access, ToolAccess::ReadDocs);
        assert_eq!(by("dev_coder").tool_access, ToolAccess::ReadWrite);
        assert_eq!(by("dev_spec_reviewer").tool_access, ToolAccess::Read);
        assert_eq!(by("dev_reviewer").tool_access, ToolAccess::Read);
        assert_eq!(by("dev_debugger").tool_access, ToolAccess::ReadWrite);
        assert_eq!(by("dev_verifier").tool_access, ToolAccess::ReadExec);
        // 컨텍스트 배분: 설계(요구사항 + 구조)가 가장 크고, 격리 입력만 받는 감사 1차 · 관문이 가장 작다.
        let win = |id: &str| by(id).server.context_window;
        assert!(win("dev_architect") > win("dev_coder") && win("dev_architect") > win("dev_reviewer"));
        assert!(win("dev_spec_reviewer") < win("dev_reviewer"), "스펙 + diff 만 받는 1차 감사는 2차보다 작다");
        assert!(win("dev_verifier") <= win("dev_spec_reviewer"));
        // 감사 · 관문은 판정 줄(VERDICT)을 내도록 지시한다 — 메인이 게이트를 이 줄로 판정한다.
        for id in ["dev_spec_reviewer", "dev_reviewer", "dev_verifier"] {
            assert!(by(id).system_prompt.contains("VERDICT:"), "{id}");
        }
        // 코드를 쓰는 에이전트는 TDD 와 커밋을 요구한다.
        assert!(by("dev_coder").system_prompt.contains("TDD") && by("dev_coder").system_prompt.contains("red"));
        assert!(by("dev_debugger").system_prompt.contains("regression test"));
    }

    #[test]
    fn main_orchestrator_prompt_names_every_agent_and_forbids_direct_coding() {
        for lang_prompt in [default_main_orchestrator_prompt()] {
            for id in dev_builtin_ids() {
                assert!(lang_prompt.contains(&id), "오케스트레이터 프롬프트에 {id} 가 없다");
            }
            assert!(lang_prompt.contains("apply_agent_merge"));
            assert!(lang_prompt.contains("VERDICT"));
        }
    }

    #[test]
    fn the_main_prompt_without_the_call_hint_is_upgraded_and_an_edited_one_is_not() {
        for (prompt, hint) in [(MAIN_PROMPT.0, CALL_HINT.0), (MAIN_PROMPT.1, CALL_HINT.1)] {
            assert!(prompt.contains(hint) && prompt.contains("call_sub_agent(agent_id="));
            let mut cfg = AgentsConfig::default();
            cfg.main_agent.system_prompt = prompt.replace(hint, "");
            assert_eq!(refresh_legacy_dev_agents(&mut cfg), 1);
            assert_eq!(cfg.main_agent.system_prompt, default_main_orchestrator_prompt());
            cfg.main_agent.system_prompt = format!("{} 우리 규칙", prompt.replace(hint, ""));
            assert_eq!(refresh_legacy_dev_agents(&mut cfg), 0);
        }
    }

    #[test]
    fn unmodified_legacy_dev_agents_are_upgraded_but_edited_ones_are_kept() {
        let legacy = |id: &str| {
            let &(_, ko, _, temp, max, ctx) = LEGACY_DEV.iter().find(|l| l.0 == id).unwrap();
            let mut a = SubAgentConfig::default();
            a.id = id.to_string();
            a.name = LEGACY_DEV_NAMES.iter().find(|n| n.0 == id).unwrap().1.to_string();
            a.system_prompt = ko.to_string();
            a.server.temperature = temp;
            a.server.max_tokens = max;
            a.server.context_window = ctx;
            a.server.inherit_main = true;
            a
        };
        let mut cfg = AgentsConfig::default();
        cfg.main_agent.system_prompt = LEGACY_MAIN_PROMPT.0.to_string();
        cfg.sub_agents = vec![legacy("dev_coder"), legacy("dev_reviewer"), legacy("dev_verifier")];
        cfg.sub_agents[1].execution_mode = ExecutionMode::Disabled; // 사용자가 꺼 둔 것은 꺼진 채
        cfg.sub_agents[2].system_prompt.push_str(" 우리 팀 규칙."); // 사용자가 고친 것은 그대로
        cfg.sub_agents[1].name = "우리 팀 리뷰어".into(); // 이름만 바꾼 것은 이름을 지킨 채 올라간다
        assert_eq!(refresh_legacy_dev_agents(&mut cfg), 3, "코더 · 리뷰어 · 메인 프롬프트");
        let coder = &cfg.sub_agents[0];
        assert_eq!(coder.name, tr("구현 Agent (TDD)", "Implementer Agent (TDD)"), "예전 기본 이름은 새 이름으로 올라간다");
        assert_eq!(coder.tool_access, ToolAccess::ReadWrite);
        assert!(coder.system_prompt.contains("TDD"));
        assert_eq!(cfg.sub_agents[1].name, "우리 팀 리뷰어");
        assert_eq!(cfg.sub_agents[1].execution_mode, ExecutionMode::Disabled);
        assert_eq!(cfg.sub_agents[1].tool_access, ToolAccess::Read);
        assert!(cfg.sub_agents[2].system_prompt.ends_with("우리 팀 규칙."), "고친 프롬프트는 건드리지 않는다");
        assert_eq!(cfg.sub_agents[2].tool_access, ToolAccess::Read);
        assert!(cfg.main_agent.system_prompt.contains("Main Orchestrator"));
        // 두 번째는 아무것도 더 올리지 않는다.
        assert_eq!(refresh_legacy_dev_agents(&mut cfg), 0);
        // 설정에 없던 설계 · 스펙 감사 · 디버거 3개가 합칠 때 붙는다.
        assert_eq!(merge_builtin_dev_agents(&mut cfg), 3);
    }

    #[test]
    fn default_install_config_has_dev_then_skill_agents_and_stays_within_token_budget() {
        let mut cfg = default_install_agents_config();
        assert!(!cfg.enabled, "초기 설치 기본값은 멀티에이전트 스위치 꺼짐 유지");
        assert!(!cfg.main_agent.system_prompt.trim().is_empty());
        assert_eq!(cfg.sub_agents.len(), 25);
        assert!(cfg.sub_agents[..6].iter().all(|a| a.id.starts_with("dev_")));
        assert!(cfg.sub_agents[6..].iter().all(|a| a.id.starts_with("skill_")));
        assert!(crate::agent_manager::validate_agents_config(&cfg).is_ok());

        cfg.enabled = true;
        let def = crate::agent_manager::build_auto_routing_tool_def(&cfg, &std::env::temp_dir()).expect("def");
        let toks = crate::compact::estimate_tools_tokens(&[def]);
        assert!(toks < 2_000, "개발+스킬 AUTO 라우팅 스키마가 {toks} 토큰 — 예산 2,000 초과");
    }

    #[test]
    fn dev_agent_dismissal_works_even_when_bundled_skills_are_hidden() {
        let mut prev = AgentsConfig::default();
        merge_builtin_dev_agents(&mut prev);
        prev.dismissed_builtin_agents = vec!["skill_xlsx".to_string()];

        // 번들 스킬이 꺼져 있어 dev_* 만 보이는 상태에서 dev_debugger 를 제거해도 숨겨진 skill_docx 는 삭제 처리되지 않는다.
        let mut hidden = prev.clone();
        hidden.sub_agents.retain(|a| a.id != "dev_debugger");
        record_dismissed_for(&mut hidden, false, Some(&prev));
        assert!(hidden.dismissed_builtin_agents.contains(&"dev_debugger".to_string()));
        assert!(hidden.dismissed_builtin_agents.contains(&"skill_xlsx".to_string()));
        assert!(!hidden.dismissed_builtin_agents.contains(&"skill_docx".to_string()));

        assert_eq!(merge_builtin_dev_agents(&mut hidden), 0);
        assert!(!hidden.sub_agents.iter().any(|a| a.id == "dev_debugger"));
    }
}

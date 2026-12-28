//! slash 커맨드 — 원본 `SlashCommandRegistry` 핵심.
//!
//! 웹뷰/CLI 에서 `/명령` 으로 자율 루프를 발동한다:
//! - `/autopilot` — 전체 자율(plan+goal+verify)
//! - `/plan-execute` — 계획 분해·실행
//! - `/goal` · `/ralph` — 목표 반복
//! - `/multi-edit` — 멀티-편집
//! - `/ultrawork` — 강도 높은 자율
//! - `/ponytail` — Ponytail 모드(최소 코드)
//!
//! `parse` 는 프롬프트 → 워크플로 이름. `registry()` 는 UI quickpicks 용
//! 명령 목록(이름·설명).

use serde_json::{json, Value};

/// slash 명령 정의.
pub struct SlashCommand {
    pub name: &'static str,
    /// 화면·`/help` 에 보이는 설명 — `(한국어, 영어)`.
    pub description: (&'static str, &'static str),
    /// 매핑되는 워크플로.
    pub workflow: &'static str,
}

/// slash 명령 레지스트리 — 원본 `SlashCommandRegistry`.
pub struct SlashCommandRegistry {
    pub commands: Vec<SlashCommand>,
}

impl SlashCommand {
    /// 지금 화면 언어의 설명.
    pub fn text(&self) -> String {
        crate::i18n::tr(self.description.0, self.description.1)
    }
}

/// 목록에만 보이는 명령 — 워크플로가 아니라 `agent.rs` 가 먼저 가로채 처리한다(`parse` 대상이 아니다).
pub const DIRECT_COMMANDS: [(&str, &str, &str); 3] = [
    ("/numbers", "앞 앱의 컨트롤에 번호 표시 (/numbers off 로 지움, Windows 데스크톱 앱)", "Windows desktop app: show numbers on the front app's controls (/numbers off hides them)."),
    ("/click", "표시한 번호의 컨트롤 누르기 (/click <번호>)", "Windows desktop app: click the numbered control: /click <number>."),
    ("/desktop dry-run", "입력 없이 화면 조작 계획만 보기 (/desktop dry-run <요청>)", "Windows desktop app: plan screen actions without any input: /desktop dry-run <request>."),
];

impl SlashCommandRegistry {
    pub fn new() -> Self {
        SlashCommandRegistry {
            commands: vec![
                SlashCommand {
                    name: "/autopilot",
                    description: (
                        "자율 실행 (계획 분해 + 목표 실행 + 검증)",
                        "Structured prompt workflow: decompose into phases and verify completion with tools.",
                    ),
                    workflow: "autopilot",
                },
                SlashCommand {
                    name: "/plan-execute",
                    description: (
                        "계획을 단계별로 분해해 도구로 실행",
                        "Structured prompt workflow: generate a phase plan and execute steps with tools.",
                    ),
                    workflow: "plan-execute",
                },
                SlashCommand {
                    name: "/goal",
                    description: (
                        "목표 달성까지 도구 호출 및 완료 검증 반복",
                        "Structured prompt workflow: work toward a goal with tool calls and completion checks.",
                    ),
                    workflow: "goal",
                },
                SlashCommand {
                    name: "/ralph",
                    description: (
                        "/goal 별칭 — 목표 달성까지 반복 실행",
                        "Alias of /goal: work toward a goal with tool calls and completion checks.",
                    ),
                    workflow: "goal",
                },
                SlashCommand {
                    name: "/multi-edit",
                    description: (
                        "다중 파일 병렬 편집 및 완료 검증",
                        "Structured prompt workflow: perform multi-file edits and run verification with tools.",
                    ),
                    workflow: "multi-edit",
                },
                SlashCommand {
                    name: "/ultrawork",
                    description: (
                        "고강도 심층 실행 및 검증 워크플로",
                        "Structured prompt workflow: high-thoroughness execution and verification with tools.",
                    ),
                    workflow: "ultrawork",
                },
                SlashCommand {
                    name: "/ponytail",
                    description: (
                        "최소 변경(Minimal-diff) 실행 및 검증",
                        "Minimal-diff prompt workflow: make the smallest code change and verify.",
                    ),
                    workflow: "ponytail",
                },
                SlashCommand {
                    name: "/omc-agents",
                    description: (
                        "OMC 에이전트 카탈로그 조회 (list | category | tier)",
                        "OMC agent catalog: list | category <cat> | tier <low|medium|high>.",
                    ),
                    workflow: "omc-agents",
                },
                SlashCommand {
                    name: "/hooks",
                    description: (
                        "훅 목록과 실행 (list | active | fire <이벤트>), 작업 폴더 훅·MCP 승인 (pending | trust | untrust)",
                        "Hooks: list | active | fire <event>. Workspace hook · MCP approvals: pending | trust | untrust.",
                    ),
                    workflow: "hooks",
                },
                SlashCommand {
                    name: "/skill",
                    description: (
                        "스킬 카탈로그 조회 (list [--source omc])",
                        "Skill catalog: list [--source omc].",
                    ),
                    workflow: "skill",
                },
                SlashCommand {
                    name: "/undo",
                    description: (
                        "직전 AI 파일 변경 되돌리기 (/undo [--skip | --force])",
                        "Rewind the last run's file changes (`/undo [--skip | --force]`).",
                    ),
                    workflow: "undo",
                },
                SlashCommand {
                    name: "/redo",
                    description: (
                        "되돌린 파일 변경 다시 적용 (/redo [--skip])",
                        "Re-apply the last undone run's file changes (`/redo [--skip]`).",
                    ),
                    workflow: "redo",
                },
                SlashCommand {
                    name: "/new",
                    description: (
                        "현재 작업 폴더에서 새 대화 시작",
                        "Start a new conversation in this workspace (the current one stays in the list).",
                    ),
                    workflow: "new",
                },
                SlashCommand {
                    name: "/rename",
                    description: (
                        "현재 대화 이름 변경 (/rename <새 제목>)",
                        "Rename the active conversation: /rename <title>.",
                    ),
                    workflow: "rename",
                },
                SlashCommand {
                    name: "/notepad",
                    description: (
                        "모든 요청에 함께 보낼 메모 (/notepad [priority|working|manual <글> | remove <구분> <번호> | prune <구분|all> <개수>])",
                        "Notes sent with every request: /notepad [priority|working|manual <text> | remove <list> <number> | prune <list|all> <count>].",
                    ),
                    workflow: "notepad",
                },
                SlashCommand {
                    name: "/project-memory",
                    description: (
                        "모든 요청에 함께 보낼 프로젝트 정보 (/project-memory [set <이름> <내용> | remove <이름>])",
                        "Project facts sent with every request: /project-memory [set <name> <text> | remove <name>].",
                    ),
                    workflow: "project-memory",
                },
                SlashCommand {
                    name: "/storage",
                    description: (
                        "공용 데이터 폴더 및 작업공간 저장소 상태 조회",
                        "Show central data folder, workspace storage status and migration info.",
                    ),
                    workflow: "storage",
                },
                SlashCommand {
                    name: "/addons",
                    description: (
                        "Claude Code 호환 애드온·MCP·스킬·명령 관리: /addons [list|status|register <경로>|unregister <이름>|inspect <이름>]",
                        "Claude Code compatible addons, MCP servers, skills and commands: /addons [list|status|register <path>|unregister <name>|inspect <name>].",
                    ),
                    workflow: "addons",
                },
                SlashCommand {
                    name: "/plugin",
                    description: (
                        "Claude Code 플러그인·마켓플레이스 관리: /plugin [list|status|install <경로|이름[@마켓]>|uninstall <이름>|enable|disable|search <검색어>|marketplace|inspect <이름|경로>]",
                        "Claude Code plugins & marketplaces: /plugin [list|status|install <path|name[@mkt]>|uninstall <name>|enable|disable|search <q>|marketplace|inspect <name|path>].",
                    ),
                    workflow: "plugin",
                },
                SlashCommand {
                    name: "/agent-manager",
                    description: (
                        "멀티에이전트 관리 상태 조회 (status | list | validate)",
                        "Multi-agent management mode: /agent-manager [status|list|validate].",
                    ),
                    workflow: "agent-manager",
                },
                SlashCommand {
                    name: "/agents-config",
                    description: (
                        "/agent-manager 별칭 (status | list | validate)",
                        "Alias of /agent-manager: /agents-config [status|list|validate].",
                    ),
                    workflow: "agent-manager",
                },
                SlashCommand {
                    name: "/compact",
                    description: (
                        "대화 컨텍스트 메모리 즉시 요약·압축",
                        "Compact conversation context memory immediately.",
                    ),
                    workflow: "compact",
                },
                SlashCommand {
                    name: "/help",
                    description: (
                        "사용 가능한 슬래시 명령 목록 보기",
                        "Show available slash commands.",
                    ),
                    workflow: "help",
                },
                SlashCommand {
                    name: "/status",
                    description: (
                        "현재 모델·서버·모드·권한·작업 폴더 상태 보기",
                        "Show the current model, server, mode, permissions and workspace.",
                    ),
                    workflow: "status",
                },
                SlashCommand {
                    name: "/version",
                    description: (
                        "엔진 버전 정보 보기",
                        "Show engine version information.",
                    ),
                    workflow: "version",
                },
            ],
        }
    }

    /// 프롬프트 → (워크플로 이름, 사용자 목적 텍스트).
    /// 목적은 `/plan-execute A를 해서 B를 만든다` 에서 접두를 뺀 나머지 (L-15).
    /// 워크플로 이름만 필요한 호출자는 `parse` 를 쓴다.
    pub fn parse_with_objective(&self, prompt: &str) -> Option<(&'static str, String)> {
        let workflow = self.parse(prompt)?;
        let t = prompt.trim();
        let objective = self
            .commands
            .iter()
            .find(|c| c.workflow == workflow && t.starts_with(c.name))
            .map(|c| t[c.name.len()..].trim().to_string())
            // 원본 호환 변형 `/plan_execute` 도 목적을 뽑는다.
            .or_else(|| {
                t.strip_prefix("/plan_execute")
                    // U-5: `/plan_executeFoo` 는 다른 이름이다 — 뒤가 공백이거나 끝일 때만 이 변형이다.
                    .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
                    .map(|s| s.trim().to_string())
            })
            .unwrap_or_default();
        Some((workflow, objective))
    }

    /// 프롬프트 → 워크플로 이름. `/명령` 접두 매칭(공백/언더바 허용).
    pub fn parse(&self, prompt: &str) -> Option<&'static str> {
        let t = prompt.trim();
        // `/ccg` 는 쓸 수 없어 목록에서 뺐다. 직접 친 사람에게는 그렇다고 답한다.
        if t.strip_prefix("/ccg").is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t', '\n'])) {
            return Some("ccg");
        }
        for c in &self.commands {
            if t.len() < c.name.len() {
                continue;
            }
            if t == c.name {
                return Some(c.workflow);
            }
            if t.starts_with(c.name) {
                let body = &t[c.name.len()..];
                if body.starts_with([' ', '\t', '\n']) {
                    return Some(c.workflow);
                }
            }
        }
        // 원본 호환 — `/plan_execute` 변형.
        if let Some(rest) = t.strip_prefix("/plan_execute") {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some("plan-execute");
            }
        }
        None
    }

    /// UI quickpicks — 명령 목록(이름·설명).
    pub fn quickpicks(&self) -> Value {
        let workflows = self.commands.iter().map(|c| (c.name, c.text(), c.workflow));
        let direct = DIRECT_COMMANDS.iter().map(|(name, ko, en)| (*name, crate::i18n::tr(ko, en), "direct"));
        json!({
            "commands": workflows.chain(direct).map(|(name, description, workflow)| json!({
                "name": name,
                "description": description,
                "workflow": workflow,
            })).collect::<Vec<_>>(),
        })
    }
}

impl Default for SlashCommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ccg_is_not_offered_but_still_answers_when_typed() {
        let registry = SlashCommandRegistry::new();
        assert!(registry.commands.iter().all(|c| c.name != "/ccg"));
        assert!(!registry.quickpicks().to_string().contains("ccg"));
        assert_eq!(registry.parse("/ccg"), Some("ccg"));
        assert_eq!(registry.parse("/ccg gemini x"), Some("ccg"));
        assert_eq!(registry.parse("/ccgx"), None);
    }

    #[test]
    fn parse_all_commands() {
        let r = SlashCommandRegistry::new();
        assert_eq!(r.parse("/autopilot"), Some("autopilot"));
        assert_eq!(r.parse("/plan-execute do X"), Some("plan-execute"));
        assert_eq!(r.parse_with_objective("/notepad priority a\nb"), Some(("notepad", "priority a\nb".to_string())));
        assert_eq!(r.parse_with_objective("/project-memory set a b"), Some(("project-memory", "set a b".to_string())));
        assert_eq!(r.parse("/goal ship it"), Some("goal"));
        assert_eq!(r.parse("/ralph ship it"), Some("goal"));
        assert_eq!(r.parse("/multi-edit"), Some("multi-edit"));
        assert_eq!(r.parse("/ultrawork"), Some("ultrawork"));
        assert_eq!(r.parse("/ponytail"), Some("ponytail"));
        // G-07 — OMC 카탈로그 배선 명령 4종.
        assert_eq!(r.parse("/omc-agents list"), Some("omc-agents"));
        assert_eq!(r.parse("/hooks list"), Some("hooks"));
        assert_eq!(r.parse("/ccg gemini x"), Some("ccg"));
        assert_eq!(r.parse("/skill list"), Some("skill"));
        // 목적 텍스트 — 서브커맨드까지 objective 로 전달돼야 핸들러가 분기할 수 있다.
        let (wf, obj) = r.parse_with_objective("/omc-agents category search").unwrap();
        assert_eq!(wf, "omc-agents");
        assert_eq!(obj, "category search");
    }

    #[test]
    fn parse_plan_underscore_variant() {
        let r = SlashCommandRegistry::new();
        assert_eq!(r.parse("/plan_execute do X"), Some("plan-execute"));
        assert_eq!(r.parse("/plan_executeFoo"), None, "U-5: 이름 경계");
        assert_eq!(r.parse("/plan_execute"), Some("plan-execute"));
    }

    #[test]
    fn parse_no_match() {
        let r = SlashCommandRegistry::new();
        assert_eq!(r.parse("hello"), None);
        assert_eq!(r.parse("/unknown"), None);
        // 접두만 — `/goal` 은 `/goalX` 와 다름.
        assert_eq!(r.parse("/goalX"), None);
    }

    #[test]
    fn quickpicks_lists_all() {
        let r = SlashCommandRegistry::new();
        let q = r.quickpicks();
        let cmds = q["commands"].as_array().unwrap();
        // 9 + G-07 (OMC 4종) + v1.8.5 (/rename · /storage · /addons 3종) + /plugin + /agent-manager + /agents-config + /compact + /help + /version + /new + /status = 24.
        // `/ccg` 는 동작할 수 없어 목록에서 뺐고(49차 BUG-077) `/notepad` · `/project-memory` 를 더했다 = 25.
        // 여기에 목록에만 있는 직접 처리 명령 3.
        assert_eq!(cmds.len(), 28);
        for (name, _, _) in DIRECT_COMMANDS {
            assert!(cmds.iter().any(|c| c["name"] == name), "{name}");
            assert_eq!(r.parse(name), None, "{name}");
        }
        assert!(cmds.iter().any(|c| c["name"] == "/help"));
        assert!(cmds.iter().any(|c| c["name"] == "/version"));
        assert!(cmds.iter().any(|c| c["name"] == "/autopilot"));
        assert!(cmds.iter().any(|c| c["name"] == "/ponytail"));
        // Phase 4-4 — 되돌리기·압축 명령도 UI에 노출된다.
        assert!(cmds.iter().any(|c| c["name"] == "/undo"));
        assert!(cmds.iter().any(|c| c["name"] == "/redo"));
        assert!(cmds.iter().any(|c| c["name"] == "/compact"));
        assert_eq!(r.parse("/compact"), Some("compact"));
    }

    #[test]
    fn parse_undo_redo() {
        let r = SlashCommandRegistry::new();
        assert_eq!(r.parse("/undo"), Some("undo"));
        assert_eq!(r.parse("/redo last"), Some("redo"));
        let (wf, objective) = r.parse_with_objective("/undo").unwrap();
        assert_eq!(wf, "undo");
        assert_eq!(objective, "");
    }
}

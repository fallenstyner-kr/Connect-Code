//! OMC 카탈로그 · CCG — 원본 `src/engine/runtime` 의 `OmcAgentCatalog`/`OmcHookCatalog`/`OmcSkillRegistry`/`CcgAdvisor` 핵심.
//!
//! - `OmcAgentCatalog` — 29종 OMC 에이전트 역할 → Connect 카테고리·티어 매핑(조회 전용).
//! - `OmcHookCatalog` — 11종 훅 이벤트 + 현재 배선 상태(active/partial/planned).
//! - `OmcSkillRegistry` — 번들 스킬(`Import/oh-my-claudecode-main/skills/*/SKILL.md`) 읽기 전용 목록.
//! - `CcgAdvisor` — 여러 어드바이저를 병렬 조회해 응답 + 종합을 아티팩트로 기록.
//!   어드바이저 호출은 주입(외부 CLI는 opt-in, 없으면 degrade).
//!
//! 원본의 외부 CLI 호출(`externalCliAdvisorCaller`)은 재구현하지 않는다(네트워크·외부 프로세스).

use serde_json::{json, Value};
use std::path::Path;

/// 에이전트 티어 — 원본 `AgentTier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentTier {
    Low,
    Medium,
    High,
    None,
}

impl AgentTier {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentTier::Low => "low",
            AgentTier::Medium => "medium",
            AgentTier::High => "high",
            AgentTier::None => "none",
        }
    }
}

/// OMC 에이전트 역할 — 원본 `OmcAgentRole`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OmcAgentRole {
    pub role: &'static str,
    pub category: &'static str,
    pub tier: AgentTier,
    pub note: &'static str,
}

/// 29종 OMC 에이전트 카탈로그 — 원본 `OMC_AGENT_CATALOG` (역할·카테고리·티어 그대로).
/// 라우팅 힌트일 뿐 엔진의 1급 값은 아니다 (원본 주석).
const AGENT_CATALOG: &[OmcAgentRole] = &[
        OmcAgentRole { role: "explore", category: "search", tier: AgentTier::None, note: "read-only exploration" },
        OmcAgentRole { role: "explore-high", category: "search", tier: AgentTier::High, note: "read-only exploration (deep)" },
        OmcAgentRole { role: "analyst", category: "planner", tier: AgentTier::None, note: "requirements gap analysis" },
        OmcAgentRole { role: "planner", category: "planner", tier: AgentTier::None, note: "plan author" },
        OmcAgentRole { role: "architect-low", category: "readonly-advisor", tier: AgentTier::Low, note: "design advisor" },
        OmcAgentRole { role: "architect-medium", category: "planner", tier: AgentTier::Medium, note: "design author" },
        OmcAgentRole { role: "architect-high", category: "planner", tier: AgentTier::High, note: "design author (deep)" },
        OmcAgentRole { role: "critic", category: "reviewer", tier: AgentTier::None, note: "plan/design challenge" },
        OmcAgentRole { role: "executor-low", category: "executor", tier: AgentTier::Low, note: "implementation" },
        OmcAgentRole { role: "executor-medium", category: "executor", tier: AgentTier::Medium, note: "implementation" },
        OmcAgentRole { role: "executor-high", category: "executor", tier: AgentTier::High, note: "implementation (complex)" },
        OmcAgentRole { role: "verifier", category: "reviewer", tier: AgentTier::None, note: "completion proof" },
        OmcAgentRole { role: "tracer", category: "reviewer", tier: AgentTier::None, note: "evidence-driven RCA" },
        OmcAgentRole { role: "security-reviewer-low", category: "reviewer", tier: AgentTier::Low, note: "security gate" },
        OmcAgentRole { role: "security-reviewer-high", category: "reviewer", tier: AgentTier::High, note: "security gate (deep)" },
        OmcAgentRole { role: "code-reviewer", category: "reviewer", tier: AgentTier::None, note: "code review gate" },
        OmcAgentRole { role: "test-engineer", category: "reviewer", tier: AgentTier::None, note: "TDD/test strategy" },
        OmcAgentRole { role: "debugger", category: "executor", tier: AgentTier::None, note: "build/root-cause fix" },
        OmcAgentRole { role: "designer-low", category: "media", tier: AgentTier::Low, note: "UI/UX" },
        OmcAgentRole { role: "designer-medium", category: "planner", tier: AgentTier::Medium, note: "UI/UX" },
        OmcAgentRole { role: "designer-high", category: "executor", tier: AgentTier::High, note: "UI/UX" },
        OmcAgentRole { role: "writer", category: "research", tier: AgentTier::None, note: "docs" },
        OmcAgentRole { role: "document-specialist", category: "research", tier: AgentTier::None, note: "external docs (opt-in web/MCP)" },
        OmcAgentRole { role: "qa-tester", category: "reviewer", tier: AgentTier::None, note: "interactive validation" },
        OmcAgentRole { role: "scientist", category: "research", tier: AgentTier::None, note: "Python REPL optional" },
        OmcAgentRole { role: "scientist-high", category: "research", tier: AgentTier::High, note: "Python REPL optional (deep)" },
        OmcAgentRole { role: "git-master", category: "executor", tier: AgentTier::None, note: "git operations, permission gated" },
        OmcAgentRole { role: "code-simplifier", category: "reviewer", tier: AgentTier::None, note: "anti-slop cleanup" },
        OmcAgentRole { role: "vision", category: "media", tier: AgentTier::None, note: "image/PDF" },
];

pub fn agent_catalog() -> &'static [OmcAgentRole] {
    AGENT_CATALOG
}

/// `role` 로 조회.
pub fn find_agent(role: &str) -> Option<&'static OmcAgentRole> {
    AGENT_CATALOG.iter().find(|r| r.role == role)
}

/// 훅 상태 — 원본 `HookStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HookStatus {
    Active,
    Partial,
    Planned,
}

impl HookStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            HookStatus::Active => "active",
            HookStatus::Partial => "partial",
            HookStatus::Planned => "planned",
        }
    }
}

/// OMC 훅 이벤트 — 원본 `OmcHookEvent`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OmcHookEvent {
    pub event: &'static str,
    pub status: HookStatus,
    pub note: &'static str,
}

/// 11종 OMC 훅 카탈로그 — 원본 `OMC_HOOK_CATALOG`.
const HOOK_CATALOG: &[OmcHookEvent] = &[
        OmcHookEvent { event: "UserPromptSubmit", status: HookStatus::Active, note: "keyword/skill injection + memory context injection on prompt" },
        OmcHookEvent { event: "SessionStart", status: HookStatus::Active, note: "dispatched via runSessionLifecycle at host entry points" },
        OmcHookEvent { event: "PreToolUse", status: HookStatus::Partial, note: "dispatched before each tool call; no side-effect hooks registered by default" },
        OmcHookEvent { event: "PermissionRequest", status: HookStatus::Partial, note: "permission policy/audit; blocked events recorded" },
        OmcHookEvent { event: "PostToolUse", status: HookStatus::Active, note: "memory update/result verifier + tool failure handling" },
        OmcHookEvent { event: "PostToolUseFailure", status: HookStatus::Partial, note: "dispatched when ok=false; no side-effect hooks registered by default" },
        OmcHookEvent { event: "SubagentStart", status: HookStatus::Partial, note: "fired in SubagentRunner; no default side-effect hooks" },
        OmcHookEvent { event: "SubagentStop", status: HookStatus::Partial, note: "fired in SubagentRunner; no default side-effect hooks" },
        OmcHookEvent { event: "PreCompact", status: HookStatus::Active, note: "dispatched in mid-run compaction; memory snapshot injected" },
        OmcHookEvent { event: "Stop", status: HookStatus::Active, note: "persistent mode guard, context guard, continuation" },
        OmcHookEvent { event: "SessionEnd", status: HookStatus::Active, note: "dispatched via runSessionLifecycle; session-end recorded" },
];

pub fn hook_catalog() -> &'static [OmcHookEvent] {
    HOOK_CATALOG
}

/// `event` 로 조회.
pub fn find_hook(event: &str) -> Option<&'static OmcHookEvent> {
    HOOK_CATALOG.iter().find(|h| h.event == event)
}

/// 번들 스킬 — 원본 `OmcBundledSkill`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OmcBundledSkill {
    pub name: String,
    pub description: String,
}

/// 번들 스킬 목록 — 원본 `OmcSkillRegistry::list`.
/// `Import/oh-my-claudecode-main/skills/<name>/SKILL.md` 스캔(없으면 빈 목록).
pub fn list_bundled_skills(workspace: &Path) -> Vec<OmcBundledSkill> {
    let dir = workspace
        .join("Import")
        .join("oh-my-claudecode-main")
        .join("skills");
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut skills: Vec<OmcBundledSkill> = Vec::new();
    for e in entries.flatten() {
        if !e.path().is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let skill_md = e.path().join("SKILL.md");
        let description = std::fs::read_to_string(&skill_md)
            .ok()
            .and_then(|c| {
                c.lines()
                    .find_map(|l| l.strip_prefix("description:").map(|s| s.trim().to_string()))
            })
            .unwrap_or_default();
        skills.push(OmcBundledSkill { name, description });
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// CCG 응답 — 원본 `CcgResponse`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CcgResponse {
    pub advisor: String,
    pub ok: bool,
    pub text: String,
}

/// CCG 결과 — 원본 `CcgResult`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CcgResult {
    pub artifact_path: String,
    pub responses: Vec<CcgResponse>,
}

/// CCG — 원본 `runCcg`. 여러 어드바이저를 조회해 응답 + 종합을 아티팩트로 기록.
/// `call` 은 `(어드바이저, 질문) -> 결과` (주입 — 외부 CLI 없음).
pub fn run_ccg(
    workspace: &Path,
    advisors: &[&str],
    question: &str,
    call: &dyn Fn(&str, &str) -> Result<String, String>,
) -> CcgResult {
    let responses: Vec<CcgResponse> = advisors
        .iter()
        .map(|a| match call(a, question) {
            Ok(t) => CcgResponse {
                advisor: a.to_string(),
                ok: true,
                text: t,
            },
            Err(e) => CcgResponse {
                advisor: a.to_string(),
                ok: false,
                text: e,
            },
        })
        .collect();
    // 아티팩트 — `omc/artifacts/ask/ccg-<slug>.md`.
    let slug: String = question
        .chars()
        .take(24)
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    let dir = crate::storage::root(&workspace).join("omc").join("artifacts").join("ask");
    let _ = std::fs::create_dir_all(&dir);
    let artifact = dir.join(format!("ccg-{slug}.md"));
    let body = render_ccg(question, &responses);
    let _ = std::fs::write(&artifact, body);
    CcgResult {
        artifact_path: artifact.to_string_lossy().to_string(),
        responses,
    }
}

fn render_ccg(question: &str, responses: &[CcgResponse]) -> String {
    let mut out = format!("# CCG — {question}\n\n");
    for r in responses {
        out.push_str(&format!("## {}\n{}\n\n", r.advisor, r.text));
    }
    out.push_str("## Synthesis\n");
    let ok: Vec<&CcgResponse> = responses.iter().filter(|r| r.ok).collect();
    let synth = if ok.is_empty() {
        "(no advisor responded)".to_string()
    } else {
        ok.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("\n---\n")
    };
    out.push_str(&synth);
    out
}

// ---------------------------------------------------------------- 슬래시 핸들러 (G-07 배선)
//
// 원본 `SlashCommandRegistry` 는 이 카탈로그 4종을 슬래시 커맨드 4종으로 배선한다:
// `/omc-agents` · `/hooks` · `/ccg` · `/skill list --source omc`. 아래 핸들러는
// 그 규칙 그대로 (list/active/fire, list/category/tier, 게이트·readOnly 거부).

/// `/omc-agents [list] | category <cat> | tier <low|medium|high>` — 원본 `omcAgentsHandler`.
pub fn slash_omc_agents(args: &str) -> Value {
    let mut it = args.trim().split_whitespace();
    let sub = it.next().unwrap_or("list").to_lowercase();
    let arg = it.next();
    let render = |roles: &[&OmcAgentRole]| {
        roles
            .iter()
            .map(|r| {
                let tier = if r.tier == AgentTier::None {
                    String::new()
                } else {
                    format!("/{}", r.tier.as_str())
                };
                format!("- {} [{}{}] — {}", r.role, r.category, tier, r.note)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let all: Vec<&OmcAgentRole> = AGENT_CATALOG.iter().collect();
    match sub.as_str() {
        "list" => json!({
            "kind": "text",
            "text": format!("OMC agent catalog ({} roles):\n{}", all.len(), render(&all)),
        }),
        "category" => {
            let Some(cat) = arg else {
                return json!({ "kind": "error", "message": "Usage: /omc-agents category <cat>" });
            };
            let cat = cat.to_lowercase();
            let filtered: Vec<&OmcAgentRole> = AGENT_CATALOG
                .iter()
                .filter(|r| r.category.to_lowercase().contains(&cat))
                .collect();
            if filtered.is_empty() {
                return json!({ "kind": "text", "text": format!("No OMC agents in category \"{cat}\".") });
            }
            json!({
                "kind": "text",
                "text": format!("OMC agents in category \"{cat}\" ({}):\n{}", filtered.len(), render(&filtered)),
            })
        }
        "tier" => {
            let Some(tier) = arg else {
                return json!({ "kind": "error", "message": "Usage: /omc-agents tier <low|medium|high>" });
            };
            let tier = tier.to_lowercase();
            if !["low", "medium", "high"].contains(&tier.as_str()) {
                return json!({ "kind": "error", "message": "Usage: /omc-agents tier <low|medium|high>" });
            }
            let filtered: Vec<&OmcAgentRole> = AGENT_CATALOG
                .iter()
                .filter(|r| r.tier.as_str() == tier)
                .collect();
            if filtered.is_empty() {
                return json!({ "kind": "text", "text": format!("No OMC agents at tier \"{tier}\".") });
            }
            json!({
                "kind": "text",
                "text": format!("OMC agents at tier \"{tier}\" ({}):\n{}", filtered.len(), render(&filtered)),
            })
        }
        _ => json!({ "kind": "error", "message": format!("Unknown /omc-agents subcommand \"{sub}\". Use: list | category <cat> | tier <low|medium|high>.") }),
    }
}

/// `/hooks fire` 가 알림 로그에 남기는 이벤트 — 원본 `HOOK_NOTIFY_EVENTS`.
const HOOK_NOTIFY_EVENTS: [&str; 5] = [
    "SessionEnd",
    "SessionStart",
    "PostToolUseFailure",
    "SubagentStop",
    "PreCompact",
];

/// `/hooks [list|active] | fire <event> | pending | trust | untrust` — 원본 `hooksCatalogHandler`
/// + 작업 폴더 훅·MCP 서버의 승인 관리.
/// `permission_mode` 는 원본처럼 live 설정에서 읽는다 (readOnly 는 fire 거부).
/// RC5-5: `settings` 는 이번 실행에 실제로 적용된 설정(`--config` · `--permission-mode` 반영)이다 —
/// 예전엔 여기서 기본 설정 파일을 다시 읽어 CLI 재정의가 사라졌다.
pub fn slash_hooks(workspace: &Path, permission_mode: &str, settings: &crate::config::Settings, args: &str) -> Value {
    let mut it = args.trim().split_whitespace();
    let sub = it.next().unwrap_or("list").to_lowercase();
    let rest: Vec<&str> = it.collect();
    let all: &[OmcHookEvent] = HOOK_CATALOG;
    if matches!(sub.as_str(), "pending" | "trust" | "untrust") {
        return crate::exec_gate::slash_trust(workspace, settings, &sub);
    }
    match sub.as_str() {
        "list" | "active" => {
            let events: Vec<&OmcHookEvent> = if sub == "active" {
                all.iter().filter(|e| e.status == HookStatus::Active).collect()
            } else {
                all.iter().collect()
            };
            let render = events
                .iter()
                .map(|e| format!("- [{}] {} — {}", e.status.as_str(), e.event, e.note))
                .collect::<Vec<_>>()
                .join("\n");
            let active = all.iter().filter(|e| e.status == HookStatus::Active).count();
            json!({
                "kind": "text",
                "text": format!("OMC hook lifecycle ({} events, {active} active):\n{}", events.len(), render),
            })
        }
        "fire" => {
            let event = rest.first().copied().unwrap_or("");
            let Some(known) = all.iter().find(|e| e.event.to_lowercase() == event.to_lowercase()) else {
                return json!({ "kind": "error", "message": format!("Unknown hook event \"{event}\". See /hooks list.") });
            };
            if permission_mode == "readOnly" {
                return json!({ "kind": "error", "message": "Refused in readOnly mode: /hooks fire records to the notification log. Switch to workspaceWrite to proceed." });
            }
            if !HOOK_NOTIFY_EVENTS.contains(&known.event) {
                return json!({
                    "kind": "text",
                    // U-2: "dispatched" 는 거짓이었다 — 이 경로는 훅 명령을 실행하지 않는다. 실행되지 않았음을 분명히 쓴다.
                    "text": format!("Nothing was run for {}: this event is not one /hooks fire records to the notification log, and /hooks fire never runs hook commands (they run on the real lifecycle event; see /hooks list for its wiring status).", known.event),
                });
            }
            let note = if rest[1..].join(" ").trim().is_empty() {
                format!("{} recorded via /hooks fire", known.event)
            } else {
                rest[1..].join(" ").trim().to_string()
            };
            let event = if known.event == "SessionEnd" {
                "session-end"
            } else {
                known.event
            };
            crate::p6_stores::NotificationStore::open(workspace).record(event, &note, &[]);
            json!({ "kind": "text", "text": format!("Hook {} recorded to the notification log (hook commands are not run by /hooks fire).", known.event) })
        }
        _ => json!({ "kind": "error", "message": format!("Unknown /hooks subcommand \"{sub}\". Use: list | active | fire <event> | pending | trust | untrust.") }),
    }
}

/// `/ccg <advisor1,advisor2,...> <question>` — 원본 `ccgHandler`.
/// 게이트: `optional.advisor.enabled` (기본 off → 메시지 후 요청 없음), readOnly 거부.
/// caller: 원본 기본값은 외부 어드바이저 미배선(degrade) — Rust 도 주입 caller 없이 degrade.
pub fn slash_ccg(
    workspace: &Path,
    permission_mode: &str,
    settings: &Value,
    args: &str,
) -> Value {
    let advisor_enabled = settings
        .pointer("/optional/advisor/enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !advisor_enabled {
        return json!({
            "kind": "text",
            "text": "Provider advisor is disabled (optional.advisor.enabled=false). External advisors are off by default; enable in settings to use /ccg. No request sent.",
        });
    }
    let mut it = args.trim().split_whitespace();
    let advisor_csv = it.next().unwrap_or("");
    let question = it.collect::<Vec<_>>().join(" ").trim().to_string();
    let advisors: Vec<&str> = advisor_csv
        .split(',')
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .collect();
    if advisors.is_empty() || question.is_empty() {
        return json!({ "kind": "error", "message": "Usage: /ccg <advisor1,advisor2,...> <question>" });
    }
    if permission_mode == "readOnly" {
        return json!({ "kind": "error", "message": "Refused in readOnly mode: /ccg writes a synthesis artifact. Switch to workspaceWrite to proceed." });
    }
    // 원본 기본 caller = unavailableAdvisorCaller (Rust: 주입 지점 없음 — 동일하게 degrade).
    let caller = |advisor: &str, _q: &str| -> Result<String, String> {
        Err(format!(
            "advisor \"{advisor}\" not available (no external advisor CLI configured)"
        ))
    };
    let result = run_ccg(workspace, &advisors, &question, &caller);
    let ok_count = result.responses.iter().filter(|r| r.ok).count();
    // U-2: 이 빌드에는 외부 어드바이저를 부르는 연결이 없다 — 아무에게도 묻지 않았음을 분명히 한다.
    let note = if ok_count == 0 {
        " — no external advisor is wired in this build, so nothing was asked; the artifact only records the question"
    } else {
        ""
    };
    json!({
        "kind": "text",
        "text": format!(
            "ccg artifact: {} ({}/{} advisors responded{}).",
            result.artifact_path, ok_count, advisors.len(), note
        ),
    })
}

/// `/skill` — 원본 `skillHandler` 규칙: list (generated 기본 · `--source omc` 분기),
/// add/promote/disable 쓰기는 readOnly 거부. `learn`(LLM) 은 이 빌드에서 백로그.
pub fn slash_skill(workspace: &Path, permission_mode: &str, args: &str) -> Value {
    let mut it = args.trim().split_whitespace();
    let sub = it.next().unwrap_or("list").to_lowercase();
    let rest: Vec<&str> = it.collect();
    let writes = matches!(sub.as_str(), "add" | "promote" | "disable" | "learn");
    if writes && permission_mode == "readOnly" {
        return json!({ "kind": "error", "message": "Refused in readOnly mode: /skill writes artifact state. Switch to workspaceWrite to proceed." });
    }
    match sub.as_str() {
        "list" => {
            let source = rest
                .iter()
                .position(|t| *t == "--source")
                .and_then(|i| rest.get(i + 1))
                .map(|s| s.to_lowercase())
                .unwrap_or_else(|| "generated".to_string());
            if source == "omc" {
                return slash_skill_omc(workspace);
            }
            let store = crate::p6_stores::GeneratedSkillStore::load(workspace);
            if store.entries.is_empty() {
                return json!({
                    "kind": "text",
                    "text": "No generated skills. Capture one with /skill add <name> <description>.",
                });
            }
            let lines = store
                .entries
                .iter()
                .map(|e| format!("- [{}] {}: {}", e.status.as_str(), e.name, e.description))
                .collect::<Vec<_>>()
                .join("\n");
            json!({ "kind": "text", "text": format!("Generated skills:\n{lines}") })
        }
        "add" => {
            let Some(name) = rest.first().cloned() else {
                return json!({ "kind": "error", "message": "Usage: /skill add <name> <description>" });
            };
            let description = rest[1..].join(" ").trim().to_string();
            if description.is_empty() {
                return json!({ "kind": "error", "message": "Usage: /skill add <name> <description>" });
            }
            let mut store = crate::p6_stores::GeneratedSkillStore::load(workspace);
            let before = store.entries.len();
            if let Err(e) = store.add(name, &description, "") {
                return json!({ "kind": "error", "message": e });
            }
            if let Err(e) = store.save(workspace) {
                return json!({ "kind": "error", "message": e.to_string() });
            }
            let text = if store.entries.len() == before {
                format!("skill updated and back to draft: {name} — run /skill promote {name} to use it again")
            } else {
                format!("skill candidate added (draft): {name}")
            };
            json!({ "kind": "text", "text": text })
        }
        "promote" => {
            let Some(name) = rest.first().cloned() else {
                return json!({ "kind": "error", "message": "Usage: /skill promote <name>" });
            };
            let mut store = crate::p6_stores::GeneratedSkillStore::load(workspace);
            if !store.set_status(name, crate::p6_stores::GeneratedSkillStatus::Promoted) {
                return json!({ "kind": "error", "message": format!("Unknown skill \"{name}\".") });
            }
            if let Err(e) = store.save(workspace) {
                return json!({ "kind": "error", "message": e.to_string() });
            }
            json!({ "kind": "text", "text": format!("skill promoted: {name}") })
        }
        "disable" => {
            let Some(name) = rest.first().cloned() else {
                return json!({ "kind": "error", "message": "Usage: /skill disable <name>" });
            };
            let mut store = crate::p6_stores::GeneratedSkillStore::load(workspace);
            if !store.set_status(name, crate::p6_stores::GeneratedSkillStatus::Disabled) {
                return json!({ "kind": "error", "message": format!("Unknown skill \"{name}\".") });
            }
            if let Err(e) = store.save(workspace) {
                return json!({ "kind": "error", "message": e.to_string() });
            }
            json!({ "kind": "text", "text": format!("skill disabled: {name}") })
        }
        _ => json!({ "kind": "error", "message": format!("Unknown /skill subcommand \"{sub}\". Use: list | add | promote | disable.") }),
    }
}

/// `/skill list --source omc` — 원본 `skillHandler` 의 omc 분기.
pub fn slash_skill_omc(workspace: &Path) -> Value {
    let skills = list_bundled_skills(workspace);
    if skills.is_empty() {
        return json!({
            "kind": "text",
            "text": "No OMC bundled skills found (Import/oh-my-claudecode-main/skills missing).",
        });
    }
    let lines = skills
        .iter()
        .map(|s| {
            if s.description.is_empty() {
                format!("- {}", s.name)
            } else {
                format!("- {}: {}", s.name, s.description)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    json!({
        "kind": "text",
        "text": format!("OMC bundled skills ({}, source=omc):\n{}", skills.len(), lines),
    })
}

/// CCG 결과 JSON — 도구/테스트용.
pub fn ccg_to_json(r: &CcgResult) -> Value {
    json!({
        "artifactPath": r.artifact_path,
        "responses": r.responses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_catalog_has_29_roles() {
        let c = agent_catalog();
        assert_eq!(c.len(), 29);
        // 중복 role 없음.
        let mut names: Vec<&str> = c.iter().map(|r| r.role).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 29);
        assert!(find_agent("explore").is_some());
        assert!(find_agent("nope").is_none());
    }

    #[test]
    fn hook_catalog_has_11_events() {
        let c = hook_catalog();
        assert_eq!(c.len(), 11);
        assert!(find_hook("UserPromptSubmit").is_some());
        assert_eq!(find_hook("PreToolUse").unwrap().status, HookStatus::Partial);
    }

    #[test]
    fn skill_add_without_arguments_reports_usage_instead_of_panicking() {
        let dir = std::env::temp_dir().join(format!("connect-skilladd-{}", uuid::Uuid::new_v4()));
        for args in ["add", "add only-name"] {
            assert_eq!(slash_skill(&dir, "workspaceWrite", args)["kind"], "error", "{args}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_skills_absent_is_empty() {
        let dir = std::env::temp_dir().join(format!("connect-omc-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(list_bundled_skills(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_skills_scans_dirs() {
        let dir = std::env::temp_dir().join(format!("connect-omc2-{}", uuid::Uuid::new_v4()));
        let skills = dir.join("Import").join("oh-my-claudecode-main").join("skills");
        let _ = std::fs::create_dir_all(skills.join("alpha"));
        std::fs::write(skills.join("alpha").join("SKILL.md"), "name: alpha\ndescription: does alpha\n").unwrap();
        let list = list_bundled_skills(&dir);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "alpha");
        assert_eq!(list[0].description, "does alpha");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-07 (p8) — 슬래시 핸들러 4종이 카탈로그를 실제로 탄다 (원본 규칙).
    #[test]
    fn slash_handlers_wire_the_catalogs() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-omc-wire-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);

        // /omc-agents — list / category / tier.
        let r = slash_omc_agents("list");
        assert_eq!(r["kind"], "text");
        assert!(r["text"].as_str().unwrap().contains("29 roles"));
        let r = slash_omc_agents("category search");
        assert!(r["text"].as_str().unwrap().contains("explore"));
        let r = slash_omc_agents("tier high");
        assert!(r["text"].as_str().unwrap().contains("explore-high"));
        assert!(slash_omc_agents("tier bogus")["kind"] == "error");
        assert!(slash_omc_agents("nope")["kind"] == "error");

        // /hooks — list / active / fire (알림 로그 기록은 HOOK_NOTIFY_EVENTS 만).
        // 원본 카탈로그 active = 6 (UserPromptSubmit·SessionStart·PostToolUse·PreCompact·Stop·SessionEnd).
        let r = slash_hooks(&dir, "workspaceWrite", &crate::config::Settings::default(), "list");
        assert!(r["text"].as_str().unwrap().contains("11 events, 6 active"));
        let r = slash_hooks(&dir, "workspaceWrite", &crate::config::Settings::default(), "active");
        assert!(r["text"].as_str().unwrap().contains("(6 events, 6 active)"));
        // readOnly 는 fire 거부.
        let r = slash_hooks(&dir, "readOnly", &crate::config::Settings::default(), "fire SessionEnd");
        assert_eq!(r["kind"], "error");
        // 알림 로그 대상 아닌 이벤트 — 기록도 실행도 없다(U-2: 실행되지 않았다고 안내).
        let r = slash_hooks(&dir, "workspaceWrite", &crate::config::Settings::default(), "fire PreToolUse");
        assert!(r["text"].as_str().unwrap().contains("not one /hooks fire records"));
        // 알림 로그 대상 — 기록된다 (SessionEnd → session-end).
        let r = slash_hooks(&dir, "workspaceWrite", &crate::config::Settings::default(), "fire SessionEnd my note");
        assert!(r["text"].as_str().unwrap().contains("recorded to the notification log"));
        let logged = crate::p6_stores::NotificationStore::open(&dir).read(None);
        assert_eq!(logged.len(), 1);
        assert_eq!(logged[0].event, "session-end");
        assert_eq!(logged[0].message, "my note");
        assert!(slash_hooks(&dir, "workspaceWrite", &crate::config::Settings::default(), "fire Bogus")["kind"] == "error");

        // /ccg — 게이트 off (원본 기본값) → 요청 없이 메시지; on + 쓰기 → 아티팩트.
        let off = json!({ "optional": { "advisor": { "enabled": false } } });
        let r = slash_ccg(&dir, "workspaceWrite", &off, "gemini,codex what is X?");
        assert!(r["text"].as_str().unwrap().contains("No request sent"));
        let on = json!({ "optional": { "advisor": { "enabled": true } } });
        assert_eq!(slash_ccg(&dir, "readOnly", &on, "gemini q")["kind"], "error");
        assert!(slash_ccg(&dir, "workspaceWrite", &on, "gemini q")["text"]
            .as_str()
            .unwrap()
            .contains("0/1 advisors responded — no external advisor is wired in this build"));
        assert!(slash_ccg(&dir, "workspaceWrite", &on, "q")["kind"] == "error");

        // /skill — generated 기본 + --source omc 분기.
        let skills = dir.join("Import").join("oh-my-claudecode-main").join("skills");
        std::fs::create_dir_all(skills.join("alpha")).unwrap();
        std::fs::write(skills.join("alpha").join("SKILL.md"), "name: alpha\ndescription: does alpha\n").unwrap();
        let r = slash_skill(&dir, "workspaceWrite", "list --source omc");
        assert!(r["text"].as_str().unwrap().contains("source=omc"));
        assert!(r["text"].as_str().unwrap().contains("- alpha: does alpha"));
        let r = slash_skill(&dir, "workspaceWrite", "list");
        assert!(r["text"].as_str().unwrap().contains("No generated skills"));
        assert_eq!(slash_skill(&dir, "readOnly", "add x y")["kind"], "error");
        let r = slash_skill(&dir, "workspaceWrite", "add greet say hi");
        assert!(r["text"].as_str().unwrap().contains("draft"));
        let r = slash_skill(&dir, "workspaceWrite", "list");
        assert!(r["text"].as_str().unwrap().contains("[draft] greet: say hi"));
        let r = slash_skill(&dir, "workspaceWrite", "promote greet");
        assert!(r["text"].as_str().unwrap().contains("promoted: greet"));
        let r = slash_skill(&dir, "workspaceWrite", "list");
        assert!(r["text"].as_str().unwrap().contains("[promoted] greet"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ccg_records_responses_and_synthesis() {
        let dir = std::env::temp_dir().join(format!("connect-ccg-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let res = run_ccg(
            &dir,
            &["a", "b"],
            "what is X?",
            &|adv, _| if adv == "a" { Ok("answer A".into()) } else { Err("b unavailable".into()) },
        );
        assert_eq!(res.responses.len(), 2);
        assert!(res.responses[0].ok);
        assert!(!res.responses[1].ok);
        // 아티팩트 작성 + 종합.
        let body = std::fs::read_to_string(&res.artifact_path).unwrap();
        assert!(body.contains("Synthesis"));
        assert!(body.contains("answer A"));
        let j = ccg_to_json(&res);
        assert_eq!(j["responses"][0]["advisor"], "a");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

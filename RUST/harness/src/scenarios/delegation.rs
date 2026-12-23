//! 위임 시나리오 — 메인 모델의 도구 호출이 하위 에이전트까지 갔다가 결과로 돌아오는지 본다(plan/46 K-20).
//!
//! 모델은 [`super::mock`] 이 맡고, 설정은 시나리오마다 따로 만든 데이터 폴더에 둔다(자식 엔진의 환경에만 준다).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{json, Value};

use super::mock::{Mock, Reply};
use super::Ctx;
use crate::engine::ChildGuard;
use crate::report::Scenario as Report;

/// 메인·하위가 쓰는 모델 이름 — 모의 서버가 누구의 요청인지 가르는 데 쓴다.
const MAIN_MODEL: &str = "mock";
const SUB_MODEL: &str = "mock-sub";

fn is_sub_agent(request: &Value) -> bool {
    request["model"] == SUB_MODEL
}

/// 이 요청에 `needle` 이 든 도구 결과가 있는가.
fn tool_result_with(request: &Value, needle: &str) -> bool {
    request["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|m| m["role"] == "tool" && m["content"].to_string().contains(needle))
    })
}

fn has_tool_result(request: &Value) -> bool {
    tool_result_with(request, "")
}

/// 하위 에이전트 하나(`h-auto`, AUTO)를 켠 설정.
fn agents_config(url: &str, tool_rounds: u32) -> Value {
    json!({
        "enabled": true,
        "subAgents": [{
            "id": "h-auto", "name": "h-auto", "executionMode": "AUTO", "maxRetries": 0, "maxToolRounds": tool_rounds,
            "description": "Reviews what it is told to review.",
            "server": { "providerType": "openai_compatible", "baseUrl": url, "modelId": SUB_MODEL, "timeoutSec": 20 }
        }]
    })
}

/// 이 시나리오만 쓰는 데이터 폴더와 설정을 만들고 화면에서 지시를 보내 엔진을 띄운다.
fn start(ctx: &Ctx, c: &mut Report, mock: &Mock, name: &str, prompt: &str, extra: Value) -> Option<ChildGuard> {
    start_with_agents(ctx, c, mock, name, prompt, extra, agents_config(&mock.url, 0))
}

/// `start` + 에이전트 설정을 직접 주는 것.
fn start_with_agents(ctx: &Ctx, c: &mut Report, mock: &Mock, name: &str, prompt: &str, extra: Value, agents: Value) -> Option<ChildGuard> {
    // 데이터 폴더는 실행 폴더의 옆에 둔다 — 위임용 저장소 안에 워크트리가 생기지 않게.
    let beside = Path::new(&ctx.workspace).file_name().is_some_and(|n| is_scenario_data(&n.to_string_lossy()));
    let base = Path::new(&ctx.workspace);
    let base = if beside { base.parent().unwrap_or(base) } else { base };
    let root = base.join(format!("mock-data-{name}"));
    let config: PathBuf = root.join("config.json");
    let mut settings = json!({ "engine": "openai-compat", "baseUrl": mock.url, "model": MAIN_MODEL, "permissionMode": "workspaceWrite" });
    if let Some(extra) = extra.as_object() {
        for (k, v) in extra {
            settings[k] = v.clone();
        }
    }
    let setup = std::fs::create_dir_all(&root)
        .and_then(|_| std::fs::write(&config, settings.to_string()))
        .and_then(|_| std::fs::write(root.join("agents_config.json"), agents.to_string()));
    if let Err(e) = setup {
        c.check("scenario config prepared", false, Some(e.to_string()));
        return None;
    }
    ctx.bus.clear();
    let Some(sent) = ctx.click_send(prompt) else {
        c.check("send button posts prompt", false, None);
        return None;
    };
    let (root, config) = (root.to_string_lossy().into_owned(), config.to_string_lossy().into_owned());
    // 사용자 환경의 모델 주소·이름이 시험 설정을 덮지 않게 모의 서버를 환경에도 준다.
    let env = [
        ("CONNECT_CODE_DATA_DIR", root.as_str()),
        ("CONNECT_BASE_URL", mock.url.as_str()),
        ("CONNECT_MODEL", MAIN_MODEL),
        ("CONNECT_ENGINE", "openai-compat"),
    ];
    match ctx.start_engine_env(sent["value"].as_str().unwrap_or(""), &config, false, &env) {
        Ok(child) => Some(child),
        Err(why) => {
            c.check("engine started", false, Some(why));
            None
        }
    }
}

/// 메인의 마지막 답(`marker`)이 화면에 닿을 때까지 기다리고 엔진의 종료 코드를 본다.
fn finish(ctx: &Ctx, c: &mut Report, child: &mut ChildGuard, marker: &str) {
    let answered = ctx.wait_dom_alive(
        &format!(
            "(function(){{var m=document.querySelectorAll('#chat .assistant-inline-output');\
             for(var i=m.length-1;i>=0;i--){{if(m[i].textContent.indexOf({})>=0) return 'seen';}}return '';}})()",
            crate::webview::js_literal(marker)
        ),
        60_000,
        child,
    );
    c.check("the final answer reaches the screen", answered == "seen", Some(child.diag()));
    ctx.finish_run(c, "the run exits 0", child, 0);
}

fn mock_or_fail(c: &mut Report, mock: std::io::Result<Mock>) -> Option<Mock> {
    match mock {
        Ok(mock) => Some(mock),
        Err(e) => {
            c.check("mock model server started", false, Some(e.to_string()));
            None
        }
    }
}

/// AUTO 하위 에이전트 호출 — 하위 답이 도구 결과로 돌아오고, 길이 한도로 잘린 답은 그렇다고 표시된다.
pub fn sub_agent_call(ctx: &Ctx, c: &mut Report) {
    let mock = Mock::start(|request| {
        if is_sub_agent(request) {
            Reply { text: "SUB-REPORT partial", call: None, finish: "length" }
        } else if has_tool_result(request) {
            Reply::text("MAIN-DONE-CALL")
        } else {
            Reply::call("call_sub_agent", json!({ "agent_id": "h-auto", "objective": "review this" }))
        }
    });
    let Some(mock) = mock_or_fail(c, mock) else { return };
    let Some(mut child) = start(ctx, c, &mock, "call", "하위 에이전트로 검토해 주세요", json!({})) else { return };
    finish(ctx, c, &mut child, "MAIN-DONE-CALL");

    let requests = mock.requests();
    c.check("the sub-agent was asked", requests.iter().any(is_sub_agent), Some(format!("{} requests", requests.len())));
    let returned = requests.iter().find(|r| !is_sub_agent(r) && tool_result_with(r, "SUB-REPORT"));
    c.check("its report came back to the main model", returned.is_some(), None);
    c.check(
        "a report cut at the length limit is marked as cut",
        returned.is_some_and(|r| tool_result_with(r, "Max Tokens")),
        None,
    );
    let card = ctx.eval(
        "(function(){return Array.prototype.map.call(document.querySelectorAll('.task-entry'),function(e){\
         var t=e.querySelector('.task-entry-title');return t&&t.textContent.indexOf('h-auto')>=0?e.className:'';}).join(';');})()",
    );
    c.check("the agent card ends as completed", card.contains("completed") && !card.contains("running"), Some(card.clone()));
}

/// 하위 에이전트의 도구 라운드 한도 — 설정한 값에서 멈추고, 같은 읽기의 3번째는 실행하지 않으며, 3라운드 남았을 때
/// 알리고, 한도 알림이 MCP 문제로 적히지 않는다.
pub fn tool_limit(ctx: &Ctx, c: &mut Report) {
    let mock = Mock::start(|request| {
        if is_sub_agent(request) {
            // 마무리 요청에만 글로 답하고, 그 전에는 같은 읽기를 되풀이한다.
            if request.get("tools").is_some() {
                Reply::call("list_dir", json!({ "path": "." }))
            } else {
                Reply::text("SUB-PARTIAL")
            }
        } else if has_tool_result(request) {
            Reply::text("MAIN-DONE-LIMIT")
        } else {
            Reply::call("call_sub_agent", json!({ "agent_id": "h-auto", "objective": "look around" }))
        }
    });
    let Some(mock) = mock_or_fail(c, mock) else { return };
    let agents = agents_config(&mock.url, 4);
    let Some(mut child) = start_with_agents(ctx, c, &mock, "limit", "하위 에이전트로 둘러봐 주세요", json!({}), agents) else { return };
    finish(ctx, c, &mut child, "MAIN-DONE-LIMIT");

    let requests = mock.requests();
    let sub: Vec<&Value> = requests.iter().filter(|r| is_sub_agent(r)).collect();
    c.check("the set limit stops the sub-agent", sub.len() == 5, Some(format!("{} sub-agent requests, expected 4 rounds + 1 wrap-up", sub.len())));
    c.check(
        "it is warned when 3 rounds are left",
        sub.get(1).is_some_and(|r| tool_result_with(r, "3 tool-call rounds left")),
        None,
    );
    c.check(
        "the third identical read is not run",
        sub.get(2).is_some_and(|r| !tool_result_with(r, "was not run again")) && sub.get(3).is_some_and(|r| tool_result_with(r, "was not run again")),
        None,
    );
    let returned = requests.iter().find(|r| !is_sub_agent(r) && tool_result_with(r, "SUB-PARTIAL"));
    c.check(
        "the report says the tool-call limit was hit, not an MCP problem",
        returned.is_some_and(|r| (tool_result_with(r, "(4라운드)") || tool_result_with(r, "(4 rounds)")) && !tool_result_with(r, "MCP")),
        returned.map(|r| r["messages"].to_string().chars().rev().take(400).collect::<String>().chars().rev().collect()),
    );
}

/// 모델 선택 — 하위 에이전트는 고른 서버 프로필의 모델을 쓰고, 메인 에이전트는 설정 파일에 다른 서버가 적혀 있어도
/// 활성 프로필을 쓴다(따로 정한 생성 값은 남는다).
pub fn profile_model(ctx: &Ctx, c: &mut Report) {
    let mock = Mock::start(|request| {
        if is_sub_agent(request) {
            Reply::text("SUB-FROM-PROFILE")
        } else if has_tool_result(request) {
            Reply::text("MAIN-DONE-PROFILE")
        } else {
            Reply::call("call_sub_agent", json!({ "agent_id": "h-auto", "objective": "review this" }))
        }
    });
    let Some(mock) = mock_or_fail(c, mock) else { return };
    let settings = json!({
        "activeProfile": "default",
        "profiles": [
            { "name": "default", "engine": "openai-compat", "baseUrl": mock.url, "model": MAIN_MODEL },
            { "name": "reviewer", "engine": "openai-compat", "baseUrl": mock.url, "model": SUB_MODEL },
        ]
    });
    // 저장된 연결 칸은 일부러 죽은 주소와 없는 모델이다 — 쓰이면 시나리오가 실패한다.
    let dead = "http://127.0.0.1:9/v1";
    let mut agents = agents_config(dead, 0);
    agents["mainAgent"] = json!({ "server": { "baseUrl": dead, "modelId": "pinned-model", "temperature": 0.55 } });
    agents["subAgents"][0]["server"]["profile"] = json!("reviewer");
    agents["subAgents"][0]["server"]["modelId"] = json!("stale-model");
    let Some(mut child) = start_with_agents(ctx, c, &mock, "profile", "하위 에이전트로 검토해 주세요", settings, agents) else { return };
    finish(ctx, c, &mut child, "MAIN-DONE-PROFILE");

    let requests = mock.requests();
    let models = requests.iter().filter_map(|r| r["model"].as_str()).collect::<Vec<_>>().join(",");
    let main = requests.iter().find(|r| !is_sub_agent(r));
    c.check("the main agent uses the active profile's model", main.is_some_and(|r| r["model"] == MAIN_MODEL), Some(models.clone()));
    c.check(
        "its own temperature is still applied",
        main.and_then(|r| r["temperature"].as_f64()).is_some_and(|t| (t - 0.55).abs() < 1e-6),
        main.map(|r| r["temperature"].to_string()),
    );
    c.check("the sub-agent uses the model of the profile it picked", requests.iter().any(is_sub_agent), Some(models));
    c.check("its report came back to the main model", requests.iter().any(|r| !is_sub_agent(r) && tool_result_with(r, "SUB-FROM-PROFILE")), None);
}

/// `delegate_task` — 위임된 실행이 돌고 그 보고가 메인 모델에 돌아온다.
pub fn delegate_task(ctx: &Ctx, c: &mut Report) {
    let mock = Mock::start(|request| {
        // 위임된 실행은 첫 지시가 화면의 지시가 아니라 위임한 작업이다.
        let delegated = request["messages"]
            .as_array()
            .and_then(|m| m.iter().find(|m| m["role"] == "user"))
            .is_some_and(|m| m["content"].to_string().contains("TASK-OBJECTIVE"));
        if delegated {
            Reply::text("TASK-REPORT: nothing to change")
        } else if has_tool_result(request) {
            Reply::text("MAIN-DONE-TASK")
        } else {
            Reply::call("delegate_task", json!({ "title": "check", "prompt": "TASK-OBJECTIVE look around", "agent_id": "explore" }))
        }
    });
    let Some(mock) = mock_or_fail(c, mock) else { return };
    // 위임은 워크트리를 만든다 — 사용자가 넘긴 작업 폴더(다른 저장소 안일 수 있다)가 아니라 전용 저장소에서 돌린다.
    let mut own = ctx.clone();
    let repo = Path::new(&ctx.workspace).join("mock-data-task-repo");
    own.workspace = repo.to_string_lossy().into_owned();
    if let Err(why) = new_repository(&repo) {
        return c.check("scenario repository prepared", false, Some(why));
    }
    let Some(mut child) = start(&own, c, &mock, "task", "이 일을 맡겨 주세요", json!({})) else { return };
    finish(&own, c, &mut child, "MAIN-DONE-TASK");
    let requests = mock.requests();
    c.check(
        "the delegated report came back to the main model",
        requests.iter().any(|r| tool_result_with(r, "TASK-REPORT")),
        Some(format!("{} requests", requests.len())),
    );
}

/// `tool_search` — 축약 도구 목록에서 숨은 하위 에이전트 도구를 "subagent" 로 찾아 연다(plan/46 K-02).
pub fn tool_search(ctx: &Ctx, c: &mut Report) {
    let mock = Mock::start(|request| {
        if has_tool_result(request) {
            Reply::text("MAIN-DONE-SEARCH")
        } else {
            Reply::call("tool_search", json!({ "query": "subagent" }))
        }
    });
    let Some(mock) = mock_or_fail(c, mock) else { return };
    // 작은 컨텍스트 창 — 축약 도구 목록과 tool_search 만 실린다.
    let small = json!({ "contextWindow": { "maxTokens": 16000 } });
    let Some(mut child) = start(ctx, c, &mock, "search", "하위 에이전트 도구를 찾아 주세요", small) else { return };
    finish(ctx, c, &mut child, "MAIN-DONE-SEARCH");
    let requests = mock.requests();
    let offered = |index: usize| -> String {
        let tools = requests.get(index).and_then(|r| r["tools"].as_array());
        tools.map(|t| t.iter().filter_map(|t| t["function"]["name"].as_str()).collect::<Vec<_>>().join(",")).unwrap_or_default()
    };
    let has = |list: &str, name: &str| list.split(',').any(|n| n == name);
    let (before, after) = (offered(0), offered(1));
    c.check("the sub-agent tool starts hidden behind tool_search", has(&before, "tool_search") && !has(&before, "call_sub_agent"), Some(before.clone()));
    c.check(
        "the search finds the sub-agent tool",
        requests.iter().any(|r| tool_result_with(r, "call_sub_agent")),
        Some(format!("{} requests", requests.len())),
    );
    c.check("the found tool is offered on the next turn", has(&after, "call_sub_agent"), Some(after.clone()));
}

/// 실행마다 만든 위임 시나리오 데이터 폴더인가 — 정리 대상.
pub fn is_scenario_data(name: &str) -> bool {
    name.starts_with("mock-data-")
}

/// 빈 커밋 하나가 있는 저장소를 만든다(워크트리에는 커밋이 필요하다).
fn new_repository(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    for args in [
        &["init"][..],
        &["-c", "user.name=harness", "-c", "user.email=harness@localhost", "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-m", "harness"][..],
    ] {
        let mut git = Command::new("git");
        git.arg("-C").arg(path).args(args);
        let done = connect_engine::safe_git::output_within(&mut git, Duration::from_secs(20)).map_err(|e| format!("git: {e}"))?;
        if !done.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&done.stderr).trim()));
        }
    }
    Ok(())
}

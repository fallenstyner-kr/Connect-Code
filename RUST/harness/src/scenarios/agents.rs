//! 멀티에이전트 시나리오 — 에이전트 카드가 끝 상태로 정리되는지, 엔진의 선행 하위 에이전트가 화면에 닿는지 본다(plan/44 S-03).
//!
//! 앞 절반은 화면 메시지만으로(엔진 없이), 뒤 절반은 `stub://` 하위 에이전트를 가진 별도 데이터 루트로 엔진을 띄워 본다.
//! 데이터 루트는 **자식 엔진의 환경에만** 준다 — 이 프로세스나 사용자의 실제 설정은 건드리지 않는다.

use std::path::Path;

use serde_json::json;

use super::Ctx;
use crate::report::Scenario as Report;

/// 화면의 에이전트 카드(`.task-entry`)를 "클래스|제목" 줄로 읽는 식.
const CARDS_JS: &str = "(function(){return Array.prototype.map.call(document.querySelectorAll('.task-entry'),function(e){\
     var t=e.querySelector('.task-entry-title');return e.className+'|'+(t?t.textContent:'');}).join(';');})()";

fn send_status(ctx: &Ctx, event: &str) {
    let _ = ctx.eval(&format!(
        "(function(){{window.__onMessage(JSON.stringify({{type:'agentStatus',event:{event}}}));return 'sent';}})()"
    ));
}

/// 제목에 `agent` 가 든 카드만 골라 "클래스|제목" 목록으로.
fn cards_of(ctx: &Ctx, agent: &str) -> Vec<String> {
    ctx.eval(CARDS_JS).split(';').filter(|c| c.contains(agent)).map(String::from).collect()
}

pub fn agents(ctx: &Ctx, c: &mut Report) {
    screen_cards(ctx, c);
    engine_pre_process(ctx, c);
}

/// 엔진 없이: 끝 이벤트가 같은 카드를 바꾸고, 끝 이벤트가 없어도 턴 종료·중지가 "실행 중" 카드를 남기지 않는다.
fn screen_cards(ctx: &Ctx, c: &mut Report) {
    send_status(ctx, "{agentId:'h-done',stage:'PRE_PROCESS',status:'running'}");
    let running = cards_of(ctx, "h-done");
    c.check("a running agent card appears", running.len() == 1 && running[0].contains("running"), Some(running.join(";")));

    send_status(ctx, "{agentId:'h-done',stage:'PRE_PROCESS',status:'done'}");
    let done = cards_of(ctx, "h-done");
    c.check(
        "the end event settles the SAME card instead of adding one",
        done.len() == 1 && done[0].contains("completed") && !done[0].contains("running"),
        Some(done.join(";")),
    );

    // 끝 이벤트가 오지 않는 경우 — 턴 종료(streamEnd)와 중지(queue running:false)가 카드를 닫는다.
    send_status(ctx, "{agentId:'h-end',stage:'PARALLEL',status:'running'}");
    send_status(ctx, "{agentId:'h-stop',stage:'PARALLEL',status:'running'}");
    let both = cards_of(ctx, "h-end").len() + cards_of(ctx, "h-stop").len();
    c.check("two open agent cards", both == 2, Some(both.to_string()));
    let _ = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'streamEnd'}));return 'sent';})()");
    let ended = cards_of(ctx, "h-end");
    c.check(
        "turn end closes an open agent card",
        ended.len() == 1 && !ended[0].contains("running") && ended[0].contains("canceled"),
        Some(ended.join(";")),
    );
    // streamEnd 가 이미 모두 닫았으므로 새 카드로 중지 경로를 따로 본다.
    send_status(ctx, "{agentId:'h-queue',stage:'PARALLEL',status:'running'}");
    let _ = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'queue',running:false,queued:0}));return 'sent';})()");
    let stopped = cards_of(ctx, "h-queue");
    c.check(
        "stopping closes an open agent card",
        stopped.len() == 1 && !stopped[0].contains("running") && stopped[0].contains("canceled"),
        Some(stopped.join(";")),
    );
}

/// 엔진과: 선행(ALWAYS_ON·PRE_PROCESS) `stub://` 하위 에이전트가 끝까지 돌아 화면에 "완료" 카드로 남는다.
fn engine_pre_process(ctx: &Ctx, c: &mut Report) {
    let data_root = Path::new(&ctx.workspace).join("agents-data");
    let setup = std::fs::create_dir_all(&data_root).and_then(|_| {
        let cfg = json!({
            "enabled": true,
            "subAgents": [{
                "id": "h-pre", "name": "h-pre", "executionMode": "ALWAYS_ON", "executionStage": "PRE_PROCESS",
                "maxRetries": 0,
                "server": { "providerType": "openai_compatible", "baseUrl": "stub://pre", "modelId": "stub", "timeoutSec": 10 }
            }]
        });
        std::fs::write(data_root.join("agents_config.json"), serde_json::to_vec_pretty(&cfg).unwrap_or_default())
    });
    if let Err(e) = setup {
        return c.check("agent config prepared", false, Some(e.to_string()));
    }
    ctx.bus.clear();
    let Some(prompt) = ctx.click_send("임시 폴더를 정리해 주세요") else {
        return c.check("send button posts prompt", false, None);
    };
    let root = data_root.to_string_lossy().into_owned();
    // 메인 모델은 답만 한다 — 기본 대본은 bash 승인 카드를 띄워 실행이 끝나지 않는다.
    let env = [("CONNECT_CODE_DATA_DIR", root.as_str()), ("CONNECT_STUB_DEFAULT", r#"{"text":"PRE-DONE","finish_reason":"stop"}"#)];
    let mut child = match ctx.start_engine_env(prompt["value"].as_str().unwrap_or(""), &ctx.config_file, false, &env) {
        Ok(child) => child,
        Err(why) => return c.check("engine started", false, Some(why)),
    };
    let card = ctx.wait_dom_alive(
        "(function(){var cards=Array.prototype.filter.call(document.querySelectorAll('.task-entry'),function(e){\
         var t=e.querySelector('.task-entry-title');return t&&t.textContent.indexOf('h-pre')>=0;});\
         if(!cards.length) return '';\
         return cards.map(function(e){return e.className;}).join(';');})()",
        60_000,
        &mut child,
    );
    c.check("the pre-process sub-agent reaches the screen", !card.is_empty(), Some(child.diag()));
    if card.is_empty() {
        return;
    }
    // 끝 상태가 될 때까지 기다린다(실행 중으로만 남아 있으면 실패).
    let settled = ctx.wait_dom_alive(
        "(function(){var cards=Array.prototype.filter.call(document.querySelectorAll('.task-entry'),function(e){\
         var t=e.querySelector('.task-entry-title');return t&&t.textContent.indexOf('h-pre')>=0;});\
         return cards.length && cards.every(function(e){return /completed/.test(e.className);}) ? 'completed' : '';})()",
        30_000,
        &mut child,
    );
    c.check("the sub-agent card ends as completed, not stuck running", settled == "completed", Some(card));
    ctx.finish_run(c, "the pre-process run exits 0", &mut child, 0);
}

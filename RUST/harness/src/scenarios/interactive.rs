//! 엔진과 함께 누르는 버튼 시나리오 — 승인 · 중지 · 거부 · 질문.

use std::time::{Duration, Instant};

use super::Ctx;
use crate::report::Scenario as Report;

const CLEANUP_PROMPT: &str = "임시 폴더를 정리해 주세요";

pub fn permission(ctx: &Ctx, c: &mut Report) {
    let mut child = match ctx.submit_and_start(CLEANUP_PROMPT, &ctx.config_file, false) {
        Ok(child) => child,
        Err(why) => return c.check("permission card rendered", false, Some(why)),
    };
    let child = &mut child;
    let reason = ctx.wait_dom_alive("(function(){var c=document.querySelector('.permission-output .permission-reason');\
         return c ? c.textContent : '';})()",
        60_000,
        child,
    );
    c.check("permission card rendered",
        !reason.trim().is_empty(),
        Some(if reason.trim().is_empty() { child.diag() } else { reason.clone() }),
    );
    if reason.trim().is_empty() {
        return;
    }

    let buttons = ctx.eval("(function(){return Array.prototype.map.call(\
         document.querySelectorAll('.permission-output .permission-actions button'),\
         function(b){return b.className;}).join(',');})()",
    );
    c.check("allow-once present",
        buttons.contains("allow-once"),
        Some(buttons.clone()),
    );
    c.check("deny present", buttons.contains("deny"), None);
    // G-09: 이 카드는 critical 이 아니다(stub 의 `echo hello`) → Allow Always 가 떠야 한다.
    c.check("allow-always present for non-critical", buttons.contains("allow-always"), Some(buttons.clone()));
    // 원본 규칙: critical · cannotRemember 카드는 Allow Always 를 내지 않는다.
    // 카드를 못 찾으면 통과로 치던 약한 검사였다 — 보낸 뒤 DOM 에 카드가 나타날 때까지 기다리고, 승인 버튼이 있는 카드를 실제로 확인한다.
    let _ = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'permissionRequest',request:{requestId:'r-crit',reason:'crit-probe',detail:'{}',critical:true,toolUse:{id:'t9',name:'bash',input:{}}}}));return 'sent';})()",
    );
    let crit = ctx.wait_dom("(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='crit-probe';})[0];if(!c) return '';return Array.prototype.map.call(c.querySelectorAll('.permission-actions button'),function(b){return b.className;}).join(',');})()",
        10_000,
    );
    c.check("critical card rendered with its buttons", crit.contains("allow-once") && crit.contains("deny"), Some(crit.clone()));
    c.check("allow-always hidden for critical", !crit.contains("allow-always"), Some(crit.clone()));
    let _ = ctx.eval("(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='crit-probe';})[0];if(c)c.remove();return 'done';})()",
    );

    // plan/09 N-6: 응답 대기 상한(`timeoutMs`)이 오면 카드가 남은 시간을 세고, 결정이 나면 표시를 지운다.
    // 메시지는 화면이 비동기로 처리하므로 보낸 뒤 DOM 이 바뀔 때까지 기다린다. 카드는 사유 글(`count-probe`)로 찾는다.
    let _ = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'permissionRequest',request:{requestId:'r-count',reason:'count-probe',detail:'{}',critical:false,timeoutMs:120000,toolUse:{id:'t10',name:'bash',input:{}}}}));return 'sent';})()",
    );
    let counting = ctx.wait_dom("(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='count-probe';})[0];var el=c&&c.querySelector('.permission-countdown');return el ? el.textContent : '';})()",
        10_000,
    );
    c.check("permission card counts down the wait limit", counting.chars().any(|c| c.is_ascii_digit()), Some(counting.clone()));
    let _ = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'permissionResolved',requestId:'r-count',decision:'allowOnce'}));return 'sent';})()",
    );
    let after_resolved = ctx.wait_dom("(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='count-probe';})[0];if(!c||!c.classList.contains('completed')) return '';return c.querySelector('.permission-countdown') ? 'still-there' : 'gone';})()",
        10_000,
    );
    c.check("countdown is removed once the request is decided", after_resolved == "gone", Some(after_resolved.clone()));
    let _ = ctx.eval("(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='count-probe';})[0];if(c)c.remove();return 'done';})()",
    );

    ctx.bus.clear();
    let clicked = ctx.eval("(function(){var t=document.querySelector('.permission-output .permission-note');\
         if(t){t.value='작업 폴더 안에서만';t.dispatchEvent(new Event('input',{bubbles:true}));}\
         var b=document.querySelector('.permission-output .permission-button.allow-once');\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    c.check("allow-once clicked", clicked == "clicked", Some(clicked.clone()));

    let decision = ctx.wait_ipc("permissionDecision", 10_000);
    c.check("click posts permissionDecision", decision.is_some(), None);
    if let Some(d) = &decision {
        c.check("decision is allowOnce",
            d["decision"] == "allowOnce",
            Some(d["decision"].as_str().unwrap_or("").to_string()),
        );
        c.check("requestId is carried",
            !d["requestId"].as_str().unwrap_or("").is_empty(),
            None,
        );
        c.check("note travels with the click",
            d["note"] == "작업 폴더 안에서만",
            Some(d["note"].as_str().unwrap_or("(null)").to_string()),
        );
    }
    let Some(decision) = decision else {
        return;
    };

    ctx.answer_permission(&decision, c);

    // 승인한 도구가 실제로 실행돼 그 결과가 화면에 닿았는가 — 엔진이 응답을 무시해도 화면은 유휴가 되므로 따로 본다.
    let ran = ctx.wait_dom_alive(TOOL_RAN_SCRIPT, 15_000, child);
    c.check("approved tool ran and its result reached the screen", ran == "ran", Some(child.diag()));

    let idle = ctx.wait_dom("(function(){var s=document.getElementById('steerSelect');\
         return (s && (s.hidden || s.classList.contains('hidden'))) ? 'idle' : '';})()",
        10_000,
    );
    c.check("webview left the running state", idle == "idle", Some(idle));
    ctx.finish_run(c, "send run exited cleanly", child, 0);
}

/// 도구 카드 중 종료 코드 0 을 보인 것이 있으면 `ran`, 종료 코드를 보인 카드가 하나도 없으면 빈 문자열.
const TOOL_RAN_SCRIPT: &str = "(function(){var all=document.querySelectorAll('.tool-output');\
     for(var i=0;i<all.length;i++){if(/(Exit: 0|종료 코드: 0)/.test(all[i].textContent)) return 'ran';}\
     return '';})()";

/// 도구 카드에 종료 코드가 하나라도 있으면 `ran`(도구가 실행된 흔적).
const ANY_TOOL_EXIT_SCRIPT: &str = "(function(){var all=document.querySelectorAll('.tool-output');\
     for(var i=0;i<all.length;i++){if(/(Exit: |종료 코드: )/.test(all[i].textContent)) return 'ran';}\
     return 'none';})()";

pub fn stop(ctx: &Ctx, c: &mut Report) {

    let prompt = ctx.click_send(CLEANUP_PROMPT);
    c.check("second run requested", prompt.is_some(), None);
    let Some(prompt) = prompt else { return };
    let mut child = match ctx.start_engine(prompt["value"].as_str().unwrap_or(""), &ctx.config_file, false) {
        Ok(child) => child,
        Err(why) => return c.check("second run started", false, Some(why)),
    };

    let before: u32 = ctx.eval("(function(){return String(document.querySelectorAll('.permission-output').length);})()",
    )
    .parse()
    .unwrap_or(0);
    let grew = ctx.wait_dom_alive(&format!(
            "(function(){{return document.querySelectorAll('.permission-output').length > {before} ? 'new' : '';}})()"
        ),
        60_000,
        &mut child,
    );
    c.check("a NEW card appeared before stopping",
        grew == "new",
        Some(format!("카드 수가 {before} 에서 늘지 않았다; {}", child.diag())),
    );
    if grew != "new" {
        return;
    }

    ctx.bus.clear();
    let clicked = ctx.eval("(function(){var b=document.getElementById('stopButton');\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    c.check("stop button clicked", clicked == "clicked", Some(clicked.clone()));

    let stop_msg = ctx.wait_ipc("stopGeneration", 5_000)
        .or_else(|| ctx.wait_ipc("cancelRun", 1_000));
    c.check("stop posts a message", stop_msg.is_some(), None);
    if stop_msg.is_none() {
        return;
    }

    let started = Instant::now();
    if let Err(e) = connect_engine::control::write_abort(&ctx.control_file()) {
        c.check("abort request written", false, Some(e.to_string()));
    }

    let code = child.wait_exit(Duration::from_secs(30));
    let elapsed = started.elapsed().as_millis() as u64;
    c.check("stop ended the run", code.is_some(), Some(format!("{elapsed}ms; {}", child.diag())));
    c.check("stop was prompt, not a timeout",
        elapsed < 10_000,
        Some(format!("{elapsed}ms")),
    );
    crate::report::log(&format!("       중지 후 종료까지: {elapsed}ms"));

    // 엔진 마지막 출력이 화면에 닿은 뒤(고정 대기 대신)에 본다.
    let card_state = ctx.eval("(function(){var all=document.querySelectorAll('.permission-output');\
         return all.length ? all[all.length-1].className : '(카드 없음)';})()",
    );
    c.check("stopped run leaves no live permission card",
        !card_state.contains("paused"),
        Some(card_state),
    );
}

/// 거부를 누르면 `permissionDecision{deny}` 가 가고, 엔진은 그 도구를 실행하지 않은 채 끝난다.
pub fn deny(ctx: &Ctx, c: &mut Report) {
    let prompt = ctx.click_send(CLEANUP_PROMPT);
    c.check("deny run requested", prompt.is_some(), None);
    let Some(prompt) = prompt else { return };
    let mut child = match ctx.start_engine(prompt["value"].as_str().unwrap_or(""), &ctx.config_file, false) {
        Ok(child) => child,
        Err(why) => return c.check("deny run started", false, Some(why)),
    };

    let reason = ctx.wait_dom_alive("(function(){var c=document.querySelector('.permission-output .permission-reason');\
         return c ? c.textContent : '';})()",
        60_000,
        &mut child,
    );
    c.check("permission card rendered for the deny run", !reason.trim().is_empty(), Some(child.diag()));
    if reason.trim().is_empty() {
        return;
    }

    ctx.bus.clear();
    let clicked = ctx.eval("(function(){var b=document.querySelector('.permission-output .permission-button.deny');\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    c.check("deny clicked", clicked == "clicked", Some(clicked.clone()));

    let decision = ctx.wait_ipc("permissionDecision", 10_000);
    c.check("deny posts permissionDecision", decision.is_some(), None);
    let Some(decision) = decision else {
        return;
    };
    c.check("decision is deny",
        decision["decision"] == "deny",
        Some(decision["decision"].as_str().unwrap_or("").to_string()),
    );
    ctx.answer_permission(&decision, c);

    ctx.finish_run(c, "deny run exited cleanly", &mut child, 0);
    let ran = ctx.eval(ANY_TOOL_EXIT_SCRIPT);
    c.check("denied tool did not run", ran == "none", Some(ran));
}

pub fn question(ctx: &Ctx, c: &mut Report) {
    let Some(config) = ctx.question_config.clone() else { return };
    let prompt = ctx.click_send("폴더를 정리해 주세요");
    c.check("question run requested", prompt.is_some(), None);
    let Some(prompt) = prompt else { return };
    let mut child = match ctx.start_engine(prompt["value"].as_str().unwrap_or(""), &config, false) {
        Ok(child) => child,
        Err(why) => return c.check("question run started", false, Some(why)),
    };

    let text = ctx.wait_dom_alive("(function(){var c=document.querySelector('.question-output');\
         return c ? c.textContent : '';})()",
        40_000,
        &mut child,
    );
    c.check("question card rendered",
        text.contains("어느 폴더를 정리할까요"),
        Some(if text.is_empty() { child.diag() } else { text.clone() }),
    );
    if !text.contains("어느 폴더를 정리할까요") {
        return;
    }

    let labels = ctx.eval("(function(){return Array.prototype.map.call(\
         document.querySelectorAll('.question-output .question-button'),\
         function(b){return b.textContent;}).join('|');})()",
    );
    c.check("choices rendered as buttons",
        labels.contains("임시 폴더"),
        Some(labels.clone()),
    );

    ctx.bus.clear();
    let clicked = ctx.eval("(function(){var all=Array.prototype.slice.call(\
         document.querySelectorAll('.question-output .question-button'));\
         var b=all.filter(function(x){return x.textContent==='임시 폴더';})[0];\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    c.check("choice clicked", clicked == "clicked", Some(clicked.clone()));

    let decision = ctx.wait_ipc("userQuestionDecision", 10_000);
    c.check("click posts userQuestionDecision",
        decision.is_some(),
        None,
    );
    if let Some(d) = &decision {
        c.check("answer is the chosen option",
            d["answer"] == "임시 폴더",
            Some(d["answer"].as_str().unwrap_or("").to_string()),
        );
        c.check("requestId is carried",
            !d["requestId"].as_str().unwrap_or("").is_empty(),
            None,
        );
    }
    let Some(decision) = decision else {
        return;
    };

    let qid = decision["requestId"].as_str().unwrap_or("");
    let answer = decision["answer"].as_str().unwrap_or("");
    if let Err(e) = connect_engine::control::write_question_response(&ctx.control_file(), qid, answer) {
        c.check("question response written", false, Some(e.to_string()));
    }

    let echoed = ctx.wait_dom_alive("(function(){var m=document.querySelectorAll('#chat .assistant-inline-output');\
         for(var i=m.length-1;i>=0;i--){if(/고르신 것은/.test(m[i].textContent)) return m[i].textContent;}\
         return '';})()",
        30_000,
        &mut child,
    );
    c.check("model answered", !echoed.trim().is_empty(), Some(child.diag()));
    c.check("model received the choice",
        echoed.contains("임시 폴더"),
        Some(echoed.clone()),
    );
    c.check("answer was not lost", !echoed.contains("받지 못함"), None);

    ctx.finish_run(c, "question run exited cleanly", &mut child, 0);
}

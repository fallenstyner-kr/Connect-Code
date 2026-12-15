//! 상주 엔진(`--daemon`) 시나리오 — 한 프로세스에서 여러 턴, 실행 중 조향.

use super::Ctx;
use crate::engine::ChildGuard;
use crate::report::Scenario as Report;
use std::time::{Duration, Instant};

const CARD: &str = "(function(){var c=document.querySelector('.permission-output .permission-reason');\
     return c ? c.textContent : '';})()";

/// 모델 답 중에 `marker` 가 든 것이 있으면 그 글.
fn answer_with(marker: &str) -> String {
    format!(
        "(function(){{var m=document.querySelectorAll('#chat .assistant-inline-output');\
         for(var i=m.length-1;i>=0;i--){{if(m[i].textContent.indexOf({})>=0) return m[i].textContent;}}return '';}})()",
        crate::webview::js_literal(marker)
    )
}

/// 상주 엔진을 띄우고 첫 지시의 승인 카드까지 간다.
fn start_to_card(ctx: &Ctx, c: &mut Report, name: &str) -> Option<ChildGuard> {
    let mut child = match ctx.submit_and_start("첫 번째 지시", &ctx.config_file, true) {
        Ok(child) => child,
        Err(why) => {
            c.check(name, false, Some(why));
            return None;
        }
    };
    let card = ctx.wait_dom_alive(CARD, 60_000, &mut child);
    c.check(name, !card.is_empty(), Some(child.diag()));
    (!card.is_empty()).then_some(child)
}

/// 종료 요청을 쓰고 상주 엔진이 스스로 끝나는지 본다.
fn shutdown(ctx: &Ctx, c: &mut Report, child: &mut ChildGuard) {
    let running = child.exit_code().is_none();
    c.check("daemon is still running after the turns", running, Some(child.diag()));
    if let Err(e) = connect_engine::storage::atomic_write(&ctx.control_file(), br#"{"shutdown":true}"#) {
        c.check("shutdown request written", false, Some(e.to_string()));
    }
    ctx.finish_run(c, "daemon exits 0 on shutdown", child, 0);
}

fn queue_prompt(ctx: &Ctx, c: &mut Report, text: &str, mode: &str) {
    if let Err(e) = connect_engine::control::write_prompt_with_id(&ctx.control_file(), text, mode, None) {
        c.check("prompt written to the control inbox", false, Some(e.to_string()));
    }
}

pub fn multiturn(ctx: &Ctx, c: &mut Report) {
    let Some(mut child) = start_to_card(ctx, c, "daemon turn 1 asks for approval") else { return };
    ctx.bus.clear();
    ctx.eval("(function(){var b=document.querySelector('.permission-output .permission-button.allow-once');if(b){b.click();}return 'done';})()");
    let decision = ctx.wait_ipc("permissionDecision", 10_000);
    c.check("daemon approval click reaches the host", decision.is_some(), None);
    let Some(decision) = decision else { return };
    ctx.answer_permission(&decision, c);

    let first = ctx.wait_dom_alive(&answer_with("stub answer to: 첫 번째 지시"), 30_000, &mut child);
    c.check("daemon turn 1 finished", !first.is_empty(), Some(child.diag()));
    queue_prompt(ctx, c, "두 번째 지시", "queue");
    let second = ctx.wait_dom_alive(&answer_with("두 번째 지시"), 30_000, &mut child);
    c.check("daemon turn 2 answered on the same process", !second.is_empty(), Some(child.diag()));

    // 엔진은 답을 화면에 낸 뒤에 세션을 저장한다 — 저장될 때까지 기다린다.
    let until = Instant::now() + ctx.clamp(10_000);
    let (both, size) = loop {
        let session = std::fs::read_to_string(ctx.session_file()).unwrap_or_default();
        let both = session.contains("첫 번째 지시") && session.contains("두 번째 지시");
        if both || Instant::now() >= until {
            break (both, session.len());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    c.check("the session file holds both turns", both, Some(format!("{size} bytes")));
    shutdown(ctx, c, &mut child);
}

/// 승인 대기 중에 `queue` 와 `abort-redirect` 를 넣는다 — 새 지시가 먼저, 대기 지시가 뒤에, 둘 다 남지 않고 처리된다.
pub fn steering(ctx: &Ctx, c: &mut Report) {
    let Some(mut child) = start_to_card(ctx, c, "daemon steering run asks for approval") else { return };
    queue_prompt(ctx, c, "대기 지시", "queue");
    queue_prompt(ctx, c, "새 지시", "abort-redirect");

    let redirected = ctx.wait_dom_alive(&answer_with("새 지시"), 30_000, &mut child);
    c.check("the redirected prompt is answered", !redirected.is_empty(), Some(child.diag()));
    let queued = ctx.wait_dom_alive(&answer_with("대기 지시"), 30_000, &mut child);
    c.check("the queued prompt is not lost", !queued.is_empty(), Some(child.diag()));
    // 대기 지시는 새 지시와 한 턴으로 묶일 수 있다 — 그때는 답 안에서 순서를 본다.
    let ordered = ctx.eval(
        "(function(){var m=Array.prototype.map.call(document.querySelectorAll('#chat .assistant-inline-output'),function(e){return e.textContent;});\
         var r=-1,q=-1;\
         for(var i=0;i<m.length;i++){if(r<0&&m[i].indexOf('새 지시')>=0)r=i;if(q<0&&m[i].indexOf('대기 지시')>=0)q=i;}\
         var o=r>=0&&(q>r||(q===r&&m[r].indexOf('새 지시')<m[r].indexOf('대기 지시')));return o?'ordered':('r='+r+',q='+q);})()",
    );
    c.check("redirected prompt answered before queued prompt", ordered == "ordered", Some(ordered));
    let card = ctx.eval(
        "(function(){var all=document.querySelectorAll('.permission-output');\
         return all.length ? all[all.length-1].className : '(카드 없음)';})()",
    );
    c.check("the aborted card is no longer live", !card.contains("paused"), Some(card));
    shutdown(ctx, c, &mut child);
}

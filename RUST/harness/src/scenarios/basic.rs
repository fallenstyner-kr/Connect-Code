//! 엔진 없이 또는 엔진 한 번으로 보는 시나리오 — 보내기 · 헤더 선택 · 렌더 세부.

use super::Ctx;
use crate::report::Scenario as Report;

/// 입력 → 보내기 클릭 → `prompt` IPC → 엔진 시작.
pub fn send(ctx: &Ctx, c: &mut Report) {
    let text = "임시 폴더를 정리해 주세요";
    let prompt = ctx.click_send(text);
    c.check("send button posts prompt", prompt.is_some(), None);
    let Some(prompt) = prompt else { return };
    let sent = prompt["value"].as_str().unwrap_or("").to_string();
    c.check("prompt carries the typed text", sent == text, Some(sent.clone()));
    match ctx.start_engine(&sent, &ctx.config_file, false) {
        Ok(mut child) => {
            std::thread::sleep(std::time::Duration::from_millis(150));
            // 150ms 안에 성공으로 끝난 것도 시작한 것이다.
            let started = matches!(child.exit_code(), None | Some(0));
            c.check("run started", started, (!started).then(|| child.diag()));
            // 시작했다는 것만으로는 첫 이벤트가 화면에 닿는지 모른다 — 엔진의 첫 승인 카드가 화면에 나타날 때까지 본다(plan/44 S-05).
            if started {
                let reason = ctx.wait_dom_alive("(function(){var c=document.querySelector('.permission-output .permission-reason');\
                     return c ? c.textContent : '';})()",
                    60_000,
                    &mut child,
                );
                c.check("the engine's first event reaches the screen", !reason.trim().is_empty(), Some(child.diag()));
            }
        }
        Err(why) => c.check("run started", false, Some(why)),
    }
}

/// 헤더 select가 호스트로 메시지를 보내는지, 모델 목록이 옵션으로 잘 들어오는지 본다.
pub fn header(ctx: &Ctx, c: &mut Report) {
    ctx.bus.clear();

    // 엔진이 실제로 내보내는 modelsList 모양(객체 목록)을 웹뷰에 흘려보낸다.
    let labels = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'modelsList',\
         value:['model-a','model-b'],selected:'model-a'}));\
         var s=document.getElementById('modelSelect');\
         return Array.prototype.map.call(s.options,function(o){return o.textContent;}).join(',');})()",
    );
    c.check("modelsList fills modelSelect with plain labels",
        labels == "model-a,model-b",
        Some(labels.clone()),
    );

    // G-05: 모델 선택 → modelSelected{model}
    let _ = ctx.eval("(function(){var s=document.getElementById('modelSelect');s.value='model-b';\
         s.dispatchEvent(new Event('change',{bubbles:true}));return 'done';})()",
    );
    let model = ctx.wait_ipc("modelSelected", 5_000);
    c.check("model change posts modelSelected", model.is_some(), None);
    if let Some(m) = &model {
        c.check("modelSelected carries the model field",
            m["model"] == "model-b",
            Some(m["model"].as_str().unwrap_or("(none)").to_string()),
        );
    }

    // G-04: 모드 선택 → modeSelected{mode}. modeSelect 는 init 으로 채워진다.
    let _ = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'init',mode:'edit',\
         modes:['plan','edit','auto'],engines:['openai-compat'],permissionModes:['ask'],\
         settings:{mode:'edit'}}));return 'done';})()",
    );
    let _ = ctx.eval("(function(){var s=document.getElementById('modeSelect');s.value='plan';\
         s.dispatchEvent(new Event('change',{bubbles:true}));return 'done';})()",
    );
    let mode = ctx.wait_ipc("modeSelected", 5_000);
    c.check("mode change posts modeSelected", mode.is_some(), None);
    if let Some(m) = &mode {
        c.check("modeSelected carries the mode field",
            m["mode"] == "plan",
            Some(m["mode"].as_str().unwrap_or("(none)").to_string()),
        );
    }
}

/// 사고 조각 누적 · 컨텍스트 게이지 · 승인 버튼 글자 — 엔진 없이 메시지로 직접 본다.
pub fn render(ctx: &Ctx, c: &mut Report) {
    // 아래 검사는 **원본 화면**(webview/main.js)의 DOM 을 본다.

    // W-05: reasoningChunk 3조각 → 사고 블록 하나에 누적 (원본은 접힌 <details> 에 글자 수를 적는다).
    let blocks = ctx.eval("(function(){\
         window.__onMessage(JSON.stringify({type:'streamStart'}));\
         ['a','b','c'].forEach(function(t){window.__onMessage(\
           JSON.stringify({type:'reasoningChunk',value:t}));});\
         var b=document.querySelectorAll('.reasoning-block');\
         if(b.length!==1) return '블록 '+b.length+'개';\
         var s=b[0].querySelector('summary');\
         return s ? s.textContent : '(summary 없음)';})()",
    );
    c.check("reasoning chunks accumulate into ONE block",
        blocks.contains("(3)"),
        Some(blocks.clone()),
    );

    // G-03: 마크다운 · 코드 블록 — 스트리밍이 끝나면 <pre><code> 로 렌더한다.
    let md = ctx.eval("(function(){\
         window.__onMessage(JSON.stringify({type:'streamChunk',value:'**굵게** \\n```rust\\nfn main(){}\\n```'}));\
         window.__onMessage(JSON.stringify({type:'streamEnd'}));\
         var all=document.querySelectorAll('#chat .assistant-inline-output pre code');\
         var m=all[all.length-1];\
         var body=document.querySelector('.reasoning-block .reasoning-body');\
         return (m ? m.textContent : '(코드 블록 없음)')+'|'+(body?body.textContent:'');})()",
    );
    c.check("markdown renders fenced code block",
        md.contains("fn main(){}") && md.ends_with("|abc"),
        Some(md.clone()),
    );

    // W-06: 게이지는 입력 토큰 / 창 크기 (원본 규칙 — 입력이 곧 창 사용량이다).
    let gauge = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'usage',\
         inputTokens:100,outputTokens:100,maxTokens:800}));\
         return document.getElementById('contextGaugeLabel').textContent;})()",
    );
    c.check("gauge shows input tokens against the window",
        gauge == "13%",
        Some(gauge.clone()),
    );

    // G-07: 게이지가 원형(호)으로 채워진다 — 백분율 텍스트만 쓰지 않는다.
    // 둘레 50.265 에서 25% 를 채우면 남는 길이는 37.7.
    let arc = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'usage',inputTokens:2000,outputTokens:0,maxTokens:8000}));\
         var a=document.getElementById('contextGaugeArc');\
         return a ? String(parseFloat(a.style.strokeDashoffset)) : '(링 없음)';})()",
    );
    c.check("gauge draws a ring arc for the window usage",
        arc.starts_with("37.6") || arc.starts_with("37.7"),
        Some(arc.clone()),
    );

    // W-07: 승인 버튼 글자가 엔진 라벨(한국어)을 쓴다.
    let labels = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'permissionRequest',\
         request:{requestId:'r-w07',reason:'bash',detail:'{}',\
         allowForRunLabel:'이번 실행만 허용',critical:false,\
         toolUse:{id:'t1',name:'bash',input:{}}}}));\
         var all=document.querySelectorAll('.permission-output');\
         var c=all[all.length-1];\
         if(!c) return '(카드 없음)';\
         return Array.prototype.map.call(c.querySelectorAll('.permission-actions button'),\
           function(b){return b.className.replace('permission-button ','')+'='+b.textContent;}).join('|');})()",
    );
    c.check("permission buttons use the engine's Korean label",
        labels.contains("allow-run=이번 실행만 허용") && labels.contains("deny="),
        Some(labels.clone()),
    );

    // G-11: 도구 카드 — 명령 · 종료 코드 · stdout · stderr 를 갈라서 보인다.
    // 메시지 형태는 엔진이 실제로 내는 것(make_tool_end)과 같다.
    let shell = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'toolStart',toolUse:{id:'g11',name:'bash',input:{command:'ls'}}}));\
         window.__onMessage(JSON.stringify({type:'toolEnd',toolUseId:'g11',toolUse:{id:'g11'},ok:false,\
           result:{ok:false,content:'',data:{command:'ls',stdout:'out.txt',stderr:'boom',exitCode:1,timedOut:false}}}));\
         var all=document.querySelectorAll('.tool-output');\
         var c=all[all.length-1];\
         return c ? c.textContent : '(카드 없음)';})()",
    );
    c.check("tool card shows command / exit code / stdout / stderr",
        shell.contains("ls") && shell.contains("boom") && shell.contains("out.txt") && (shell.contains("Exit: 1") || shell.contains("종료 코드: 1")),
        Some(shell.clone()),
    );

    // G-10: 질문 카드 — 선택지 외에 자유 입력과 제한 시간 안내를 낸다.
    let qbox = ctx.eval("(function(){window.__onMessage(JSON.stringify({type:'userQuestion',event:{requestId:'g10',\
         question:'무엇을',options:['a','b'],defaultAnswer:'a',timeoutMs:300000,status:'paused'}}));\
         var all=document.querySelectorAll('.question-output');\
         var c=all[all.length-1];\
         if(!c) return '(카드 없음)';\
         var i=c.querySelector('.question-input');\
         var t=c.querySelector('.question-countdown');\
         var s=c.querySelectorAll('.question-send').length;\
         var o=c.querySelectorAll('.question-actions .question-button').length;\
         return (i?'input':'-input')+'|'+(t?t.textContent:'-timer')+'|send='+s+'|buttons='+o;})()",
    );
    c.check("question card offers a free-text answer and a countdown",
        qbox.starts_with("input|") && qbox.contains("300") && qbox.contains("send=1") && qbox.contains("buttons=3"),
        Some(qbox.clone()),
    );

    // G-15: 카드 수 상한 — 긴 실행에서 DOM 이 무한히 늘지 않는다.
    // plan/43 R-31: 예전엔 같은 밀리초의 `userMessage` 460개(중복 키로 대부분 버려짐)를 `#chat.children` 으로 세어 상한과
    // 상관없이 통과했다. 이제 고유 id 의 끝난 도구 카드 650개(상한 500 초과)를 넣고 실제 활동 카드(`.task-entry`)를 센다.
    let cap = ctx.eval("(function(){var before=document.querySelectorAll('.task-entry').length;\
         for(var i=0;i<650;i++){var u={id:'cap'+i,name:'read_file',input:{path:'f'+i}};\
         window.__onMessage(JSON.stringify({type:'toolStart',toolUse:u}));\
         window.__onMessage(JSON.stringify({type:'toolEnd',toolUse:u,result:{ok:true,output:'x'}}));}\
         return before+'|'+document.querySelectorAll('.task-entry').length;})()",
    );
    let counted: Vec<u32> = cap.split('|').filter_map(|n| n.parse().ok()).collect();
    c.check("card cap bounds the activity cards",
        counted.len() == 2 && counted[1] <= 500 && counted[1] > 0 && counted[0] + 650 > 500,
        Some(cap.clone()),
    );
}

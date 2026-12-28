//! 화면 표시 덧씌움 창(plan_skydive P4-1) — 모델의 `label`·`box`·`line` 과 Dry-run 의 누를 자리를 그린다.
//! 클릭이 통과하고, 초점을 갖지 않고, **화면 캡처에서 빠진다**. 캡처에서 뺄 수 없으면 띄우지 않는다 —
//! 화면 전체를 덮는 자기 창이 캡처에 잡히면 모델에게 보내는 화면이 통째로 가려진다.
use crate::desktop_control;
use serde_json::Value;
use std::sync::atomic::{AtomicIsize, Ordering};
use tao::event_loop::EventLoopWindowTarget;
use tao::window::{Window, WindowBuilder};
use wry::{WebView, WebViewBuilder};

/// 떠 있는 덧씌움 창의 `HWND` — 종료 신호 가드(`close_forward`)가 이 창에는 소유자를 붙이지 않는다.
/// 본 창이 소유하면 앱을 최소화할 때 표시까지 숨는다.
static OVERLAY: AtomicIsize = AtomicIsize::new(0);

pub fn overlay_hwnd() -> isize {
    OVERLAY.load(Ordering::SeqCst)
}

/// 표시가 저절로 사라지는 시간(엔진이 더 짧게 정할 수 있다).
const MARK_LIFETIME_MS: u64 = 60_000;

pub fn lifetime(payload: &Value) -> std::time::Duration {
    std::time::Duration::from_millis(payload["ttlMs"].as_u64().unwrap_or(MARK_LIFETIME_MS).min(MARK_LIFETIME_MS))
}

pub struct MarkOverlay {
    // 필드 순서대로 드롭한다 — 웹뷰가 창보다 먼저 닫혀야 한다.
    _webview: WebView,
    _window: Window,
}

impl Drop for MarkOverlay {
    fn drop(&mut self) {
        OVERLAY.store(0, Ordering::SeqCst);
    }
}

impl MarkOverlay {
    /// 그릴 자료(`display` 사각형 · `marks`)를 화면에 올린다. 좌표는 물리 픽셀이다.
    pub fn show<T>(target: &EventLoopWindowTarget<T>, payload: &Value) -> Option<Self> {
        let rect = display_rect(payload)?;
        let mut builder = WindowBuilder::new()
            .with_title("Connect Code marks")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(true)
            .with_visible(false)
            .with_focused(false)
            .with_resizable(false);
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            builder = builder.with_skip_taskbar(true).with_undecorated_shadow(false);
        }
        let window = builder.build(target).ok()?;
        #[cfg(windows)]
        let hwnd = {
            use tao::platform::windows::WindowExtWindows;
            window.hwnd()
        };
        #[cfg(not(windows))]
        let hwnd = 0isize;
        OVERLAY.store(hwnd, Ordering::SeqCst);
        window.set_ignore_cursor_events(true).ok()?;
        // 자료는 문서보다 먼저 실린다(JSON 은 그대로 올바른 JS 값이다). 글자는 페이지가 textContent 로만 넣는다.
        let webview = WebViewBuilder::new()
            .with_transparent(true)
            .with_focused(false)
            .with_devtools(false)
            .with_initialization_script(&format!("window.__marks={payload};"))
            .with_html(PAGE)
            .build(&window)
            .ok()?;
        desktop_control::present_overlay(hwnd, rect).then(|| MarkOverlay { _webview: webview, _window: window })
    }
}

/// 그릴 표시가 있는가.
pub fn has_marks(payload: &Value) -> bool {
    display_rect(payload).is_some()
}

/// `display` 사각형 — 그릴 것이 없거나 크기가 없으면 `None`.
fn display_rect(payload: &Value) -> Option<(i32, i32, i32, i32)> {
    if payload["marks"].as_array().is_none_or(|m| m.is_empty()) {
        return None;
    }
    let part = |key: &str| payload["display"][key].as_i64().and_then(|v| i32::try_from(v).ok());
    let (x, y, w, h) = (part("x")?, part("y")?, part("width")?, part("height")?);
    (w > 0 && h > 0).then_some((x, y, w, h))
}

const PAGE: &str = r##"<!doctype html><meta charset="utf-8">
<style>
html,body{margin:0;padding:0;overflow:hidden;background:transparent;font-family:"Segoe UI","Malgun Gothic",sans-serif}
.m{position:absolute;box-sizing:border-box;pointer-events:none}
.label{padding:4px 10px;border-radius:6px;background:#1d4ed8;color:#fff;font-size:15px;font-weight:600;white-space:nowrap;box-shadow:0 1px 6px rgba(0,0,0,.45)}
.box{border:3px solid #f97316;border-radius:8px;box-shadow:0 0 0 1px #fff}
.pointer{width:56px;height:56px;border-radius:50%;border:4px solid #2563eb;box-shadow:0 0 0 2px #fff}
.number{width:28px;height:28px;border-radius:50%;background:#1d4ed8;color:#fff;border:2px solid #fff;font-size:14px;font-weight:700;line-height:24px;text-align:center;box-shadow:0 1px 4px rgba(0,0,0,.5)}
svg{position:absolute;left:0;top:0;width:100%;height:100%}
</style><body><script>
function draw(){
  var data=window.__marks||{}, d=data.display||{x:0,y:0}, s=window.devicePixelRatio||1, NS="http://www.w3.org/2000/svg";
  document.body.textContent="";
  var svg=document.createElementNS(NS,"svg"); document.body.appendChild(svg);
  (data.marks||[]).forEach(function(k){
    var x=(k.x-d.x)/s, y=(k.y-d.y)/s, w=(k.w||0)/s, h=(k.h||0)/s;
    if(k.kind==="line"){
      [["#fff",6],["#f97316",3]].forEach(function(p){
        var l=document.createElementNS(NS,"line");
        l.setAttribute("x1",x); l.setAttribute("y1",y); l.setAttribute("x2",x+w); l.setAttribute("y2",y+h);
        l.setAttribute("stroke",p[0]); l.setAttribute("stroke-width",p[1]); l.setAttribute("stroke-linecap","round");
        svg.appendChild(l);
      });
      return;
    }
    var e=document.createElement("div"); e.className="m "+String(k.kind);
    if(k.kind==="label"||k.kind==="number"){ e.textContent=String(k.text||""); }
    if(k.kind==="number"){ x-=14; y-=14; }
    if(k.kind==="box"){ x-=10; y-=10; e.style.width=(w+20)+"px"; e.style.height=(h+20)+"px"; }
    if(k.kind==="pointer"){ x-=28; y-=28; }
    e.style.left=Math.max(0,x)+"px"; e.style.top=Math.max(0,y)+"px";
    document.body.appendChild(e);
  });
}
draw(); window.addEventListener("resize",draw);
</script>"##;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_overlay_needs_marks_and_a_real_display() {
        let ok = json!({ "marks": [{}], "display": { "x": -1920, "y": 0, "width": 1920, "height": 1080 } });
        assert_eq!(display_rect(&ok), Some((-1920, 0, 1920, 1080)));
        assert_eq!(display_rect(&json!({ "marks": [], "display": { "x": 0, "y": 0, "width": 10, "height": 10 } })), None);
        assert_eq!(display_rect(&json!({ "marks": [{}], "display": { "x": 0, "y": 0, "width": 0, "height": 10 } })), None);
        assert_eq!(display_rect(&json!({ "marks": [{}] })), None);
    }

    #[test]
    fn the_overlay_page_never_parses_model_text_as_html() {
        assert!(!PAGE.contains("innerHTML") && !PAGE.contains("insertAdjacentHTML") && !PAGE.contains("document.write"));
        assert!(PAGE.contains("e.textContent=String(k.text"));
    }

    #[test]
    fn a_shorter_lifetime_is_honored_but_never_a_longer_one() {
        assert_eq!(lifetime(&json!({ "ttlMs": 20_000 })).as_secs(), 20);
        assert_eq!(lifetime(&json!({ "ttlMs": null })).as_secs(), 60);
        assert_eq!(lifetime(&json!({ "ttlMs": 999_999 })).as_secs(), 60);
    }
}

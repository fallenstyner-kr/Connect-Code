//! 화면 표시(P4-1) — `label`·`box`·`line` 단계를 화면 물리 픽셀의 표시 목록으로 바꾼다. 입력을 보내지 않는다.
//! 그리기는 호스트의 덧씌움 창이 한다(클릭이 통과하고 캡처에서 빠진다).
use super::contract::{Action, Batch};
use super::geometry;
use super::driver::Rect;
use serde_json::{json, Value};

/// 표시만 하는 액션인가.
pub fn is_mark(action: Action) -> bool {
    matches!(action, Action::Label | Action::Box | Action::Line)
}

/// 묶음의 표시 단계들. 좌표는 0..=1000 격자에서 화면 물리 픽셀로 바꾼다. 끝점은 화면 안으로 자른다.
pub fn of(batch: &Batch, grid: &Rect) -> Vec<Value> {
    batch
        .steps
        .iter()
        .filter(|step| is_mark(step.action))
        .filter_map(|step| {
            let (gx, gy) = step.at?;
            let from = geometry::to_screen(grid, gx, gy);
            let mut mark = json!({ "kind": step.action.name(), "x": from.x, "y": from.y });
            if let Some((w, h)) = step.size {
                let to = geometry::to_screen(grid, (gx + w).clamp(0.0, 1000.0), (gy + h).clamp(0.0, 1000.0));
                mark["w"] = json!(to.x - from.x);
                mark["h"] = json!(to.y - from.y);
            }
            if let Some(text) = &step.text {
                mark["text"] = json!(text);
            }
            Some(mark)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_become_screen_pixels_and_stay_on_the_display() {
        let batch = super::super::contract::parse(&json!({ "steps": [
            { "action": "label", "x": 500, "y": 500, "text": "여기", "effect": "none" },
            { "action": "box", "x": 900, "y": 900, "size": [500, 500], "effect": "none" },
            { "action": "line", "x": 500, "y": 500, "size": [-100, -100], "effect": "none" },
            { "action": "wait", "seconds": 1, "effect": "none" }
        ]}))
        .unwrap();
        let marks = of(&batch, &Rect { x: -1000, y: 0, width: 1000, height: 500 });
        assert_eq!(marks.len(), 3, "표시가 아닌 단계는 빠진다");
        assert_eq!((marks[0]["x"].as_i64(), marks[0]["y"].as_i64()), (Some(-500), Some(250)));
        assert_eq!(marks[0]["text"], "여기");
        assert_eq!(marks[1]["w"], 99, "화면 밖으로 나가지 않는다");
        assert_eq!(marks[2]["w"], -100);
    }

    #[test]
    fn marks_reject_hidden_text_bad_sizes_and_effects() {
        let bad = |step: Value| super::super::contract::parse(&json!({ "steps": [step] })).is_err();
        assert!(bad(json!({ "action": "label", "x": 1, "y": 1, "effect": "none" })), "글이 없다");
        assert!(bad(json!({ "action": "label", "x": 1, "y": 1, "text": "a\nb", "effect": "none" })));
        assert!(bad(json!({ "action": "label", "x": 1, "y": 1, "text": "x".repeat(121), "effect": "none" })));
        assert!(bad(json!({ "action": "box", "x": 1, "y": 1, "size": [0, 10], "effect": "none" })));
        assert!(bad(json!({ "action": "box", "x": 1, "y": 1, "size": [-5, 10], "effect": "none" })));
        assert!(bad(json!({ "action": "line", "x": 1, "y": 1, "size": [0, 0], "effect": "none" })));
        assert!(bad(json!({ "action": "box", "x": 1, "y": 1, "size": [10, 10], "effect": "delete" })), "표시는 effect none 만");
        assert!(!bad(json!({ "action": "line", "x": 1, "y": 1, "size": [0, 10], "effect": "none" })));
    }
}

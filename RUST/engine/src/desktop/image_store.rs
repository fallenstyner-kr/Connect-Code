//! 도구가 만든 이미지(스크린샷)를 메모리에만 둔다 — 디스크·세션·로그에 쓰지 않는다 (opensky SEE-4).
//! 대화 기록에는 표지 문자열만 남고, 요청을 조립할 때 표지를 이미지 블록으로 바꾼다.
//!
//! 보관소는 프로세스 전역이다. 같은 대화를 이어 가는 동안은 최근 화면을 모델이 계속 볼 수 있게 남겨 두고(`desktop.keepImages`),
//! **대화가 바뀌거나 새로 시작하는 때**(`release_all`) 모두 비운다 — 그때는 어떤 표지도 더 이상 살아 있지 않아 이미지를
//! 가리키는 것이 없다. 프로세스가 끝나면 물론 사라진다.
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// 살아 있는 표지의 머리. 뒤에 `<id> <w>x<h>]` 가 온다 (id 는 `ss_` 를 뗀 값).
pub const LIVE_PREFIX: &str = "[Desktop Screenshot ss_";
/// 도구(MCP)가 돌려준 이미지의 표지 머리 — 스크린샷 표지와 따로 둬서 모델이 둘을 헷갈리지 않게 한다 (P4-3).
pub const TOOL_PREFIX: &str = "[Tool Image ti_";
/// 표지·생략 문구 공통 머리 — 화면 복원에서 엔진이 붙인 글을 가를 때 쓴다.
pub const ANY_PREFIX: &str = "[Desktop Screenshot ";
/// `ANY_PREFIX` 의 도구 이미지 짝.
pub const ANY_TOOL_PREFIX: &str = "[Tool Image ";
/// 오래되어 원본을 보내지 않는 표지. 모델에게 "다시 찍으라"고 알린다.
pub const RETIRED: &str =
    "[Desktop Screenshot omitted — an earlier screen. Take a new screenshot if you need it.]";

/// 오래되어 원본을 보내지 않는 도구 이미지 표지. 도구를 다시 부르라고 알린다.
pub const RETIRED_TOOL: &str = "[Tool Image omitted — an earlier image. Call the tool again if you need it.]";

/// 표지의 종류 — 이미지를 만든 쪽. 보관소는 종류를 모른다(같은 풀을 나눠 쓴다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerKind {
    Screenshot,
    ToolImage,
    /// 앞 화면에 이어지는 연속 화면(P4-10) — 표지는 스크린샷과 같고 `+` 로 이어 붙는다.
    Sequence,
}

impl MarkerKind {
    fn retired_text(self) -> &'static str {
        match self {
            MarkerKind::Screenshot | MarkerKind::Sequence => RETIRED,
            MarkerKind::ToolImage => RETIRED_TOOL,
        }
    }
}

/// 한 턴의 도구가 만든 이미지 가운데 함께 보내는 수.
const TURN_IMAGES: usize = 4;
/// 살아 있을 수 있는 최대 장수(`desktop.keepImages` 3 × 연속 화면 6장)를 담는다 — 덜 담으면 표지만 남고 그림이 빠진다.
const MAX_ENTRIES: usize = 18;
const MAX_BYTES: usize = 32 * 1024 * 1024;

pub struct StoredImage {
    pub mime: &'static str,
    pub b64: Arc<String>,
    pub width: u32,
    pub height: u32,
}

type Store = Mutex<VecDeque<(String, StoredImage)>>;

fn store() -> &'static Store {
    static S: OnceLock<Store> = OnceLock::new();
    S.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// 잠금 독(poison)은 받아서 쓴다 — 표지가 사라져도 기능만 줄 뿐 패닉할 이유가 아니다.
fn lock() -> MutexGuard<'static, VecDeque<(String, StoredImage)>> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

/// 이미지를 넣고 id(`ss_` 없는 값)를 돌려준다. 오래된 것부터 상한(`MAX_ENTRIES`·`MAX_BYTES`)에 맞춰 버린다.
pub fn put(mime: &'static str, b64: String, width: u32, height: u32) -> String {
    let id: String = uuid::Uuid::new_v4().simple().to_string().chars().take(12).collect();
    let mut q = lock();
    q.push_back((
        id.clone(),
        StoredImage { mime, b64: Arc::new(b64), width, height },
    ));
    let mut total: usize = q.iter().map(|(_, i)| i.b64.len()).sum();
    // 마지막(방금 넣은) 한 장은 항상 남긴다.
    while q.len() > 1 && (q.len() > MAX_ENTRIES || total > MAX_BYTES) {
        if let Some((_, old)) = q.pop_front() {
            total -= old.b64.len();
        }
    }
    id
}

/// id 로 꺼낸다. 이미 밀려났으면 None.
pub fn get(id: &str) -> Option<(&'static str, Arc<String>)> {
    lock().iter().find(|(k, _)| k == id).map(|(_, i)| (i.mime, Arc::clone(&i.b64)))
}

/// 기록에 넣을 표지: `[Desktop Screenshot ss_<id> <w>x<h>]`.
pub fn marker(id: &str, width: u32, height: u32) -> String {
    format!("{LIVE_PREFIX}{id} {width}x{height}]")
}

/// 기록에 넣을 도구 이미지 표지: `[Tool Image ti_<id> <w>x<h>]`.
pub fn tool_marker(id: &str, width: u32, height: u32) -> String {
    format!("{TOOL_PREFIX}{id} {width}x{height}]")
}

/// 글에 살아 있는 표지(어느 종류든)가 있는가.
pub fn has_live_marker(text: &str) -> bool {
    text.contains(LIVE_PREFIX) || text.contains(TOOL_PREFIX)
}

/// 엔진이 붙인 표지·생략 문구로 시작하는 글인가 — 사용자가 쓴 말과 가를 때 쓴다.
pub fn starts_with_marker(text: &str) -> bool {
    text.starts_with(ANY_PREFIX) || text.starts_with(ANY_TOOL_PREFIX)
}

/// 글에 든 살아 있는 표지의 `(시작, 끝, id, 종류)` — 끝은 `]` 다음 위치. 나온 순서.
fn live_spans(text: &str) -> Vec<(usize, usize, String, MarkerKind)> {
    if !has_live_marker(text) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0;
    while from < text.len() {
        let hit = [(LIVE_PREFIX, MarkerKind::Screenshot), (TOOL_PREFIX, MarkerKind::ToolImage)]
            .into_iter()
            .filter_map(|(prefix, kind)| text[from..].find(prefix).map(|rel| (from + rel, prefix, kind)))
            .min_by_key(|(start, _, _)| *start);
        let Some((start, prefix, kind)) = hit else { break };
        let body = start + prefix.len();
        let Some(close_rel) = text[body..].find(']') else { break };
        let end = body + close_rel + 1;
        // 표지를 설명하는 보통 글(`ss_<id> <w>x<h>`)은 표지가 아니다.
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if let Some((id, size)) = text[body..body + close_rel].split_once(' ') {
            let sized = size.split_once('x').is_some_and(|(w, h)| number(w) && number(h));
            if sized && !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                out.push((start, end, id.to_string(), kind));
            }
        }
        from = end;
    }
    out
}

/// 글에 든 살아 있는 표지의 id 목록(나온 순서). `ss_` 접두 없이 돌려준다.
pub fn live_ids(text: &str) -> Vec<String> {
    live_spans(text).into_iter().map(|(_, _, id, _)| id).collect()
}

/// 살아 있는 표지 개수 — 토큰 추정용.
pub fn live_count(text: &str) -> usize {
    live_spans(text).len()
}

/// 살아 있는 표지들의 토큰 추정 — 작은 이미지(바뀐 부분 크롭)는 면적만큼, 큰 것은 `most`. 보관소에 없는 표지는 이미지로 나가지
/// 않으므로 세지 않는다(로그를 읽은 도구 결과 같은 글).
pub fn live_tokens(text: &str, most: u64) -> u64 {
    tokens_where(text, most, |id| get(id).is_some())
}

fn tokens_where(text: &str, most: u64, stored: impl Fn(&str) -> bool) -> u64 {
    live_spans(text)
        .iter()
        .filter(|(_, _, id, _)| stored(id))
        .map(|(start, end, _, _)| {
            let size = text[*start..*end].rsplit(' ').next().unwrap_or_default().trim_end_matches(']');
            size.split_once('x')
                .and_then(|(w, h)| Some(w.parse::<u64>().ok()? * h.parse::<u64>().ok()? / 500))
                .map_or(most, |t| t.clamp(200.min(most), most))
        })
        .sum()
}

/// 한 턴의 표지 가운데 보내기 시작하는 위치 — 뒤에서부터 [`TURN_IMAGES`] 장까지. `+` 로 이어 붙은 연속 화면은 나누지 않고,
/// 마지막 것은 그보다 길어도 통째로 보낸다.
fn turn_start(text: &str, spans: &[(usize, usize, String, MarkerKind)]) -> usize {
    let mut from = spans.len();
    while from > 0 {
        let mut start = from - 1;
        while start > 0 && text.get(spans[start - 1].1..spans[start].0) == Some("+") {
            start -= 1;
        }
        if from < spans.len() && spans.len() - start > TURN_IMAGES {
            break;
        }
        from = start;
    }
    from
}

/// 기록 전체에서 이미지가 든 최근 `keep` 개 턴의 표지만 남기고 나머지를 RETIRED 로 바꾼다. 한 턴의 도구 이미지는 user 메시지
/// 하나에 모이므로 메시지 하나가 한 묶음이다 — 함께 남고 함께 지워진다.
/// user 메시지의 문자열 content 만 본다. 바뀐 표지 수를 돌려준다.
pub fn retire_older_markers(history: &mut [Value], keep: usize) -> usize {
    let mut seen = 0usize;
    let mut retired = 0usize;
    for msg in history.iter_mut().rev() {
        if msg["role"] != "user" {
            continue;
        }
        let Some(text) = msg["content"].as_str() else { continue };
        let spans = live_spans(text);
        if spans.is_empty() {
            continue;
        }
        seen += 1;
        let kill = if seen > keep { &spans[..] } else { &spans[..turn_start(text, &spans)] };
        if kill.is_empty() {
            continue;
        }
        let mut s = text.to_string();
        // 뒤에서 앞 순서 — 앞쪽 위치가 밀리지 않는다.
        for (start, end, _, kind) in kill.iter().rev() {
            s.replace_range(*start..*end, kind.retired_text());
        }
        retired += kill.len();
        msg["content"] = Value::String(s);
    }
    retired
}

/// 표지와 생략 문구를 글에서 지운다 — 화면 복원·제목·검색용.
pub fn strip_markers(text: &str) -> String {
    if !text.contains(ANY_PREFIX) && !text.contains(ANY_TOOL_PREFIX) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = [rest.find(ANY_PREFIX), rest.find(ANY_TOOL_PREFIX)].into_iter().flatten().min() {
        out.push_str(&rest[..pos]);
        match rest[pos..].find(']') {
            Some(close) => rest = &rest[pos + close + 1..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim_end().to_string()
}

/// 모든 이미지를 버린다 — 기록의 표지를 전부 "생략됨"으로 바꾼 직후에만 부른다(가리키는 표지가 없다).
///
/// 시험에서는 아무 일도 하지 않는다: 보관소가 프로세스 전역이라 병렬로 도는 다른 시험의 이미지를 지우면 안 된다.
/// 이 함수의 동작은 `drop_all` 시험이 직접 확인한다.
pub fn release_all() {
    #[cfg(not(test))]
    drop_all();
}

fn drop_all() {
    lock().clear();
}

/// 보관 중인 이미지 수.
#[cfg(test)]
pub fn len() -> usize {
    lock().len()
}

#[cfg(test)]
pub fn clear_for_test() {
    lock().clear();
}

/// 보관소는 프로세스 전역 — 같은 상태를 만지는 시험(다른 모듈 포함)이 겹치지 않게 직렬화한다.
#[cfg(test)]
pub fn test_lock() -> MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn serial() -> MutexGuard<'static, ()> {
        test_lock()
    }

    #[test]
    fn release_all_drops_every_stored_image() {
        let _g = serial();
        clear_for_test();
        let id = put("image/png", "AAAA".into(), 1, 1);
        assert_eq!(len(), 1);
        assert!(get(&id).is_some());
        drop_all();
        assert_eq!(len(), 0);
        assert!(get(&id).is_none(), "비운 뒤에는 표지가 가리키는 것이 없다");
    }

    #[test]
    fn put_then_get_round_trips() {
        let _g = serial();
        clear_for_test();
        let id = put("image/png", "QUJD".into(), 3, 1);
        let (mime, b64) = get(&id).expect("stored");
        assert_eq!(mime, "image/png");
        assert_eq!(b64.as_str(), "QUJD");
    }

    #[test]
    fn store_keeps_a_bounded_number_and_evicts_oldest() {
        let _g = serial();
        clear_for_test();
        let first = put("image/png", "a".into(), 1, 1);
        for _ in 0..MAX_ENTRIES {
            put("image/png", "b".into(), 1, 1);
        }
        assert!(get(&first).is_none());
        assert_eq!(lock().len(), MAX_ENTRIES);
    }

    #[test]
    fn a_frame_sequence_counts_as_one_image_and_small_crops_cost_less() {
        let seq = format!("{}+{}+{}", marker("a", 1280, 720), marker("b", 300, 100), marker("c", 1280, 720));
        let mut history = vec![user(&marker("old", 1280, 720)), user(&seq)];
        assert_eq!(retire_older_markers(&mut history, 1), 1, "앞 메시지의 한 장만 지운다");
        assert_eq!(live_count(history[1]["content"].as_str().unwrap()), 3);
        assert_eq!(tokens_where(&seq, 2000, |_| true), 1843 + 200 + 1843);
        let mut history = vec![user(&seq), user(&marker("new", 1280, 720))];
        assert_eq!(retire_older_markers(&mut history, 1), 3, "묶음은 함께 지워진다");
    }

    #[test]
    fn marker_and_live_ids_agree() {
        let m = marker("abc123", 1440, 810);
        assert_eq!(m, "[Desktop Screenshot ss_abc123 1440x810]");
        assert_eq!(live_ids(&m), vec!["abc123".to_string()]);
        assert_eq!(live_count("no marker here"), 0);
    }

    fn user(text: &str) -> Value {
        json!({"role": "user", "content": text})
    }

    #[test]
    fn retire_keeps_only_the_latest() {
        let mut h = vec![
            user(&marker("a", 1, 1)),
            user(&marker("b", 1, 1)),
            user(&marker("c", 1, 1)),
        ];
        assert_eq!(retire_older_markers(&mut h, 1), 2);
        assert_eq!(h[0]["content"], RETIRED);
        assert_eq!(h[1]["content"], RETIRED);
        assert_eq!(h[2]["content"], marker("c", 1, 1));
        // 이미 생략된 것은 다시 세지 않는다.
        assert_eq!(retire_older_markers(&mut h, 1), 0);
    }

    /// 한 턴의 이미지는 4장까지 함께 보내고, 다음 화면이 오면 함께 지운다.
    #[test]
    fn images_of_one_turn_are_kept_together_up_to_four() {
        let turn = |ids: &[&str]| user(&ids.iter().map(|id| marker(id, 1, 1)).collect::<Vec<_>>().join("\n\n"));
        let live = |h: &[Value]| h.iter().flat_map(|m| live_ids(m["content"].as_str().unwrap())).collect::<Vec<_>>();
        for ids in [&["a"][..], &["a", "b"], &["a", "b", "c", "d"]] {
            let mut h = vec![turn(&["old"]), turn(ids)];
            assert_eq!(retire_older_markers(&mut h, 1), 1, "앞 턴만 지운다");
            assert_eq!(live(&h), ids);
            h.push(turn(&["next"]));
            assert_eq!(retire_older_markers(&mut h, 1), ids.len(), "함께 지운다");
            assert_eq!(live(&h), ["next"]);
        }
        let mut six = vec![turn(&["a", "b", "c", "d", "e", "f"])];
        assert_eq!(retire_older_markers(&mut six, 1), 2);
        assert_eq!(live(&six), ["c", "d", "e", "f"], "최근 4장");
        // MCP 이미지와 화면이 섞여도 같다.
        let mut mixed = vec![user(&format!("{}\n\n{}", tool_marker("img", 1, 1), marker("shot", 1, 1)))];
        assert_eq!(retire_older_markers(&mut mixed, 1), 0);
        // 연속 화면은 나누지 않는다 — 6장짜리도 마지막 것이면 통째로, 앞의 것이면 통째로 지운다.
        let seq = ["1", "2", "3", "4", "5", "6"].map(|id| marker(id, 1, 1)).join("+");
        let mut h = vec![user(&format!("{}\n\n{seq}", marker("a", 1, 1)))];
        assert_eq!(retire_older_markers(&mut h, 1), 1);
        assert_eq!(live(&h).len(), 6);
        let mut h = vec![user(&format!("{seq}\n\n{}", marker("a", 1, 1)))];
        assert_eq!(retire_older_markers(&mut h, 1), 6);
        assert_eq!(live(&h), ["a"]);
    }

    #[test]
    fn text_that_only_looks_like_a_marker_is_not_an_image() {
        let described = "[Desktop Screenshot ss_<id> <w>x<h>] and [Desktop Screenshot ss_abc] and [Tool Image ti_a b 1x1]";
        assert_eq!(live_count(described), 0);
        assert_eq!(tokens_where(described, 2_000, |_| true), 0);
        let mut h = vec![user(&marker("a", 1, 1)), user(described)];
        assert_eq!(retire_older_markers(&mut h, 1), 0, "표지처럼 생긴 글이 진짜 화면을 밀어내지 않는다");
        // 로그에 남은 남의 표지 — 보관소에 없다.
        assert_eq!(live_tokens(&marker("0123456789ab", 1280, 720), 2_000), 0);
    }

    #[test]
    fn retire_ignores_assistant_and_tool_messages() {
        let m = marker("x", 1, 1);
        let mut h = vec![
            json!({"role": "assistant", "content": m.clone()}),
            json!({"role": "tool", "tool_call_id": "t", "content": m.clone()}),
            user(&marker("y", 1, 1)),
        ];
        assert_eq!(retire_older_markers(&mut h, 0), 1);
        assert_eq!(h[0]["content"], m);
        assert_eq!(h[1]["content"], m);
    }

    #[test]
    fn tool_marker_roundtrip_and_old_markers_still_parse() {
        let t = tool_marker("abc123", 812, 600);
        assert_eq!(t, "[Tool Image ti_abc123 812x600]");
        assert_eq!(live_ids(&t), vec!["abc123".to_string()]);
        assert_eq!(live_count(&t), 1);
        // 한 글에 두 종류가 섞여도 나온 순서대로 센다.
        let mixed = format!("{}\n\n{}", marker("old", 10, 10), t);
        assert_eq!(live_ids(&mixed), vec!["old".to_string(), "abc123".to_string()]);
        assert!(has_live_marker(&mixed) && has_live_marker(&t) && !has_live_marker("plain"));
        assert!(starts_with_marker(&t) && starts_with_marker(RETIRED) && starts_with_marker(RETIRED_TOOL));
        assert!(!starts_with_marker("hello [Tool Image ti_x 1x1]"));
    }

    #[test]
    fn screenshots_and_tool_images_share_one_keep_pool() {
        let mut h = vec![user(&marker("shot", 1, 1)), user(&tool_marker("img", 1, 1))];
        assert_eq!(retire_older_markers(&mut h, 1), 1);
        assert_eq!(h[0]["content"], RETIRED, "스크린샷이 밀려난다");
        assert_eq!(h[1]["content"], tool_marker("img", 1, 1));
        let mut h = vec![user(&tool_marker("img", 1, 1)), user(&marker("shot", 1, 1))];
        assert_eq!(retire_older_markers(&mut h, 1), 1);
        assert_eq!(h[0]["content"], RETIRED_TOOL, "도구 이미지가 밀려난다");
        assert_eq!(h[1]["content"], marker("shot", 1, 1));
    }

    #[test]
    fn retired_text_matches_the_marker_kind() {
        assert!(RETIRED_TOOL.contains("Call the tool again") && !RETIRED_TOOL.contains("screenshot"));
        assert!(RETIRED.contains("Take a new screenshot"));
        let mut h = vec![user(&format!("{}\n\n{}", tool_marker("a", 1, 1), marker("b", 1, 1)))];
        assert_eq!(retire_older_markers(&mut h, 0), 2);
        let s = h[0]["content"].as_str().unwrap();
        assert!(s.contains(RETIRED_TOOL) && s.contains(RETIRED));
    }

    #[test]
    fn strip_markers_removes_tool_markers_and_their_retired_text() {
        let t = format!("note\n\n{}\n\n{}", tool_marker("x", 1, 1), RETIRED_TOOL);
        assert_eq!(strip_markers(&t), "note");
        assert_eq!(strip_markers(RETIRED_TOOL), "");
    }

    #[test]
    fn strip_markers_leaves_other_text() {
        let t = format!("[Context: a]\nbody\n\n{}", marker("x", 1, 1));
        assert_eq!(strip_markers(&t), "[Context: a]\nbody");
        assert_eq!(strip_markers(RETIRED), "");
        assert_eq!(strip_markers("plain"), "plain");
    }
}

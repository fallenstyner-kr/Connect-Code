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
/// 표지·생략 문구 공통 머리 — 화면 복원에서 엔진이 붙인 글을 가를 때 쓴다.
pub const ANY_PREFIX: &str = "[Desktop Screenshot ";
/// 오래되어 원본을 보내지 않는 표지. 모델에게 "다시 찍으라"고 알린다.
pub const RETIRED: &str =
    "[Desktop Screenshot omitted — an earlier screen. Take a new screenshot if you need it.]";

const MAX_ENTRIES: usize = 4;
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

/// 이미지를 넣고 id(`ss_` 없는 값)를 돌려준다. 오래된 것부터 상한(4장·32MiB)에 맞춰 버린다.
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

/// 글에 든 살아 있는 표지의 `(시작, 끝, id)` — 끝은 `]` 다음 위치.
fn live_spans(text: &str) -> Vec<(usize, usize, String)> {
    if !text.contains(LIVE_PREFIX) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = text[from..].find(LIVE_PREFIX) {
        let start = from + rel;
        let body = start + LIVE_PREFIX.len();
        let Some(close_rel) = text[body..].find(']') else { break };
        let end = body + close_rel + 1;
        let inner = &text[body..body + close_rel];
        let id = inner.split(' ').next().unwrap_or("").to_string();
        if !id.is_empty() {
            out.push((start, end, id));
        }
        from = end;
    }
    out
}

/// 글에 든 살아 있는 표지의 id 목록(나온 순서). `ss_` 접두 없이 돌려준다.
pub fn live_ids(text: &str) -> Vec<String> {
    live_spans(text).into_iter().map(|(_, _, id)| id).collect()
}

/// 살아 있는 표지 개수 — 토큰 추정용.
pub fn live_count(text: &str) -> usize {
    live_spans(text).len()
}

/// 기록 전체에서 살아 있는 표지를 뒤에서부터 `keep` 개만 남기고 나머지를 RETIRED 로 바꾼다.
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
        // 한 메시지 안에서는 뒤쪽 표지가 더 최근이다.
        let mut kill: Vec<(usize, usize)> = Vec::new();
        for (start, end, _) in spans.iter().rev() {
            seen += 1;
            if seen > keep {
                kill.push((*start, *end));
            }
        }
        if kill.is_empty() {
            continue;
        }
        let mut s = text.to_string();
        // kill 은 뒤에서 앞 순서 — 앞쪽 위치가 밀리지 않는다.
        for (start, end) in &kill {
            s.replace_range(*start..*end, RETIRED);
        }
        retired += kill.len();
        msg["content"] = Value::String(s);
    }
    retired
}

/// 표지와 생략 문구를 글에서 지운다 — 화면 복원·제목·검색용.
pub fn strip_markers(text: &str) -> String {
    if !text.contains(ANY_PREFIX) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(ANY_PREFIX) {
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
    fn store_keeps_at_most_four_and_evicts_oldest() {
        let _g = serial();
        clear_for_test();
        let first = put("image/png", "a".into(), 1, 1);
        for _ in 0..4 {
            put("image/png", "b".into(), 1, 1);
        }
        assert!(get(&first).is_none());
        assert_eq!(lock().len(), 4);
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

    #[test]
    fn retire_counts_markers_inside_one_message_separately() {
        let mut h = vec![user(&format!("{}\n\n{}", marker("a", 1, 1), marker("b", 1, 1)))];
        assert_eq!(retire_older_markers(&mut h, 1), 1);
        let s = h[0]["content"].as_str().unwrap().to_string();
        assert!(s.starts_with(RETIRED));
        assert_eq!(live_ids(&s), vec!["b".to_string()]);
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
    fn strip_markers_leaves_other_text() {
        let t = format!("[Context: a]\nbody\n\n{}", marker("x", 1, 1));
        assert_eq!(strip_markers(&t), "[Context: a]\nbody");
        assert_eq!(strip_markers(RETIRED), "");
        assert_eq!(strip_markers("plain"), "plain");
    }
}

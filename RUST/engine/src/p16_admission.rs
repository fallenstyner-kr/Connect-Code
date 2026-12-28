//! C11·C12 — 원본 `src/engine/runtime` 의 실행 제어 핵심(순수·동기판).
//!
//! - **ControlDirectives** — 조종 파일 `responses` 파싱(권한·질문).
//! - **PromptQueue** — 프롬프트 큐(상한 1000, 오래된 것 제거, 3종 모드).
//! - **PendingInteractions** — 승인·질문 대기소(register/settle/abortAll).
//! - **RunAdmissionCoordinator** — 실행 승인 게이트(소유자 다이제스트, acquired/busy).
//!
//! 원본의 async Promise·타이머·파일락·하트비트는 재구현하지 않는다 —
//! 순수·결정적 상태 판정만. `p8_context::sha256_hex` 재사용.

use serde_json::Value;
use std::collections::HashMap;

// ================================================================ ControlDirectives

/// 상호작용 종류 — 원본 `InteractionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InteractionKind {
    Permission,
    Question,
}

impl InteractionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            InteractionKind::Permission => "permission",
            InteractionKind::Question => "question",
        }
    }
}

/// 상호작용 답 — 원본 `InteractionAnswer`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InteractionAnswer {
    pub kind: InteractionKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remember_for_run: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remember: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 조종 응답 — 원본 `ControlResponse`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ControlResponse {
    pub id: String,
    pub answer: InteractionAnswer,
}

fn trimmed_text(value: &Value) -> Option<String> {
    value.as_str().map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string())
}

/// 조종 파일 `responses` 파싱 — 원본 `parseControlResponses`.
///
/// - `permission`: `requestId`(비어 있으면 안 됨) + `approved` **반드시 boolean**(문자열 "true" 거부).
/// - `question`: `questionId` + `answer`(빈 문자열은 유효한 답이 아님).
/// - `rememberForRun`: 정확히 `true` 만.
pub fn parse_control_responses(value: &Value) -> Vec<ControlResponse> {
    let Some(raw) = value.get("responses").and_then(|r| r.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in raw {
        if let Some(resp) = parse_one_response(item) {
            out.push(resp);
        }
    }
    out
}

fn parse_one_response(item: &Value) -> Option<ControlResponse> {
    let record = item.as_object()?;
    let reason = record.get("reason").and_then(trimmed_text);
    // `rememberForRun`(allowForRun — 이번 실행 동안만 메모리 유지) 과
    // `remember`(allowAlways — `trust.json` 에 영속 저장) 를 분리해 읽는다.
    let remember_for_run = record
        .get("rememberForRun")
        .and_then(|v| v.as_bool())
        .filter(|&b| b);
    let remember = record
        .get("remember")
        .and_then(|v| v.as_bool());

    match record.get("kind")?.as_str()? {
        "permission" => {
            let id = trimmed_text(record.get("requestId")?)?;
            // approved 는 반드시 boolean.
            let approved = record.get("approved")?.as_bool()?;
            Some(ControlResponse {
                id,
                answer: InteractionAnswer {
                    kind: InteractionKind::Permission,
                    approved: Some(approved),
                    answer: None,
                    remember_for_run,
                    remember,
                    reason,
                },
            })
        }
        "question" => {
            let id = trimmed_text(record.get("questionId")?)?;
            let answer = trimmed_text(record.get("answer")?)?;
            Some(ControlResponse {
                id,
                answer: InteractionAnswer {
                    kind: InteractionKind::Question,
                    approved: None,
                    answer: Some(answer),
                    remember_for_run: None,
                    remember: None,
                    reason,
                },
            })
        }
        _ => None,
    }
}

// ================================================================ 프롬프트 분류

/// 조종 파일 항목의 화면 지시 id 전부 — `clientIds` 배열이 있으면 그것, 아니면 `clientId`, 아니면 `id`(VS 2022 호스트가 쓰는 키).
fn control_prompt_client_ids(record: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut raw: Vec<String> = Vec::new();
    if let Some(arr) = record.get("clientIds").and_then(|v| v.as_array()) {
        raw.extend(arr.iter().filter_map(|v| v.as_str().map(String::from)));
    }
    if raw.is_empty() {
        for key in ["clientId", "id"] {
            if let Some(s) = record.get(key).and_then(|v| v.as_str()) {
                raw.push(s.to_string());
                break;
            }
        }
    }
    raw.into_iter().filter(|s| is_prompt_client_id(s)).collect()
}

/// 조종 파일 `prompts` 분류 — 원본 `normalizeControlPrompts`.
///
/// 조종 분류를 **한 곳**으로 모은다 (L-05): main 루프의 드레인 · 승인 대기 · 질문 대기
/// 세 갈래가各自로 파싱·분류하던 것을 이 한 함수가 대신한다.
/// `mode` 는 `QueuedPromptMode` 으로 해석하고 알 수 없으면 `queue` (원본 `normalizeMode`).
pub fn parse_control_prompts(value: &Value) -> Vec<QueuedPrompt> {
    let Some(raw) = value.get("prompts").and_then(|r| r.as_array()) else {
        return Vec::new();
    };
    raw.iter()
        .filter_map(|item| {
            // RC-4(실행 QA 4차 2026-12-03): `run --help` 가 보여 주는 `"prompts": [ "text", {…} ]` 의
            // 문자열 항목 — 원본 `normalizeControlPrompts` 처럼 `{ text, mode: queue }` 로 받는다.
            // 예전엔 `as_object()?` 가 조용히 버려 파일은 지워지고 지시는 실행되지 않았다.
            if let Some(s) = item.as_str() {
                let text = s.trim();
                if text.is_empty() {
                    return None;
                }
                return Some(QueuedPrompt {
                    id: String::new(),
                    text: text.to_string(),
                    mode: QueuedPromptMode::Queue,
                    model: None,
                    skip_keyword_gate: false,
                    client_ids: Vec::new(),
                });
            }
            let record = item.as_object()?;
            let mode = record
                .get("mode")
                .and_then(|m| m.as_str())
                .and_then(QueuedPromptMode::from_str)
                .unwrap_or(QueuedPromptMode::Queue);
            // 원본 `PromptQueue.createItem` 은 text를 요구하지 않는다. 특히
            // `abort-redirect` 는 **빈 텍스트가 정상**(순수 중지) — 여기서 빈 텍스트를
            // 드롭하면 중지 지시가 파서에서 사라져 엔진이 승인 대기에 300초 잠긴다.
            let text = trimmed_text(record.get("text").unwrap_or(&Value::Null))
                .unwrap_or_default();
            let model = record
                .get("model")
                .and_then(trimmed_text);
            Some(QueuedPrompt {
                id: String::new(),
                text,
                mode,
                model,
                skip_keyword_gate: record
                    .get("skipKeywordGate")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                client_ids: control_prompt_client_ids(record),
            })
        })
        .collect()
}

// ================================================================ PromptQueue

/// 큐 모드 — 원본 `QueuedPromptMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueuedPromptMode {
    Queue,
    Inject,
    AbortRedirect,
}

impl QueuedPromptMode {
    pub fn from_str(s: &str) -> Option<QueuedPromptMode> {
        match s {
            "queue" => Some(QueuedPromptMode::Queue),
            "inject" => Some(QueuedPromptMode::Inject),
            "abort-redirect" => Some(QueuedPromptMode::AbortRedirect),
            _ => None,
        }
    }
}

/// 큐 프롬프트 — 원본 `QueuedPrompt`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct QueuedPrompt {
    pub id: String,
    pub text: String,
    pub mode: QueuedPromptMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_keyword_gate: bool,
    /// 호스트 화면이 지시에 붙인 id (`--prompt-id` · 조종 파일의 `id`/`clientId`/`clientIds`). 웹뷰 `streamStart.promptIds`
    /// 로 돌려줘 화면이 그 말풍선의 대기 표시만 뗀다 (원본 R183-07). 모양이 맞는 것만 담는다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub client_ids: Vec<String>,
}

/// 호스트가 붙인 지시 id 의 모양 — 원본 `isPromptClientId`: 영문자 · 숫자로 시작하고 `[A-Za-z0-9_-]` 64자 이하.
/// 명령줄 · 조종 파일에서 온 값이라 그대로 믿지 않는다 (`-` 로 시작하면 플래그로 읽힌다).
pub fn is_prompt_client_id(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && value.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// 프롬프트 큐 — 원본 `PromptQueue`(상한 1000, 오래된 것 제거).
pub const MAX_PROMPT_QUEUE_SIZE: usize = 1000;

#[derive(Debug, Clone, Default)]
pub struct PromptQueue {
    items: Vec<QueuedPrompt>,
    sequence: u64,
    /// 중지에 딸려 온 새 지시의 id — 빈 중지와 가른다.
    redirects: Vec<String>,
}

impl PromptQueue {
    pub fn new() -> Self {
        PromptQueue {
            items: Vec::new(),
            sequence: 0,
            redirects: Vec::new(),
        }
    }

    /// 등록 — 상한 초과면 가장 오래된 것 제거.
    pub fn enqueue(
        &mut self,
        text: &str,
        mode: QueuedPromptMode,
        model: Option<String>,
        skip_keyword_gate: bool,
    ) -> QueuedPrompt {
        self.enqueue_ids(text, mode, model, skip_keyword_gate, Vec::new())
    }

    /// `enqueue` + 호스트 화면 지시 id.
    pub fn enqueue_ids(
        &mut self,
        text: &str,
        mode: QueuedPromptMode,
        model: Option<String>,
        skip_keyword_gate: bool,
        client_ids: Vec<String>,
    ) -> QueuedPrompt {
        self.sequence += 1;
        let item = QueuedPrompt {
            id: format!("p-{}", self.sequence),
            text: text.to_string(),
            mode,
            model,
            skip_keyword_gate,
            client_ids,
        };
        self.items.push(item.clone());
        // 상한 — 가장 오래된 것 제거.
        if self.items.len() > MAX_PROMPT_QUEUE_SIZE {
            self.items.remove(0);
        }
        item
    }

    /// 중지에 딸려 온 새 지시를 맨 앞에 넣는다.
    pub fn enqueue_redirect(&mut self, text: &str, model: Option<String>, skip_keyword_gate: bool, client_ids: Vec<String>) {
        let item = self.enqueue_front_ids(text, QueuedPromptMode::Queue, model, skip_keyword_gate, client_ids);
        self.redirects.push(item.id);
    }

    /// 중지에 딸려 온 새 지시가 아직 남아 있는가.
    pub fn has_redirect(&self) -> bool {
        self.items.iter().any(|item| self.redirects.contains(&item.id))
    }

    /// 전체 비우기 — 원본 `drain`.
    pub fn drain(&mut self) -> Vec<QueuedPrompt> {
        std::mem::take(&mut self.items)
    }

    /// DL-02(코드감사 2026-12-01): `pred`에 맞는 항목만 큐에서 빼내 반환하고, 나머지는
    /// 원래 순서 그대로 큐에 남긴다 — `drain()` 뒤 선별해 쓰면 선별에서 빠진 항목이
    /// 큐에 되돌려지지 않아 조용히 사라진다.
    pub fn take_matching<F: Fn(&QueuedPrompt) -> bool>(&mut self, pred: F) -> Vec<QueuedPrompt> {
        let all = std::mem::take(&mut self.items);
        let mut matched = Vec::new();
        let mut remaining = Vec::new();
        for item in all {
            if pred(&item) {
                matched.push(item);
            } else {
                remaining.push(item);
            }
        }
        self.items = remaining;
        matched
    }

    /// 정지 — 원본 `clear`.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// 앞쪽에 등록 — 원본 `enqueueFront` (inject: 이번 턴 도구 실행 직후 소비).
    pub fn enqueue_front(
        &mut self,
        text: &str,
        mode: QueuedPromptMode,
        model: Option<String>,
        skip_keyword_gate: bool,
    ) -> QueuedPrompt {
        self.enqueue_front_ids(text, mode, model, skip_keyword_gate, Vec::new())
    }

    /// `enqueue_front` + 호스트 화면 지시 id.
    pub fn enqueue_front_ids(
        &mut self,
        text: &str,
        mode: QueuedPromptMode,
        model: Option<String>,
        skip_keyword_gate: bool,
        client_ids: Vec<String>,
    ) -> QueuedPrompt {
        self.sequence += 1;
        let item = QueuedPrompt {
            id: format!("p-{}", self.sequence),
            text: text.to_string(),
            mode,
            model,
            skip_keyword_gate,
            client_ids,
        };
        self.items.insert(0, item.clone());
        if self.items.len() > MAX_PROMPT_QUEUE_SIZE {
            self.items.remove(self.items.len() - 1);
        }
        item
    }

    pub fn pending(&self) -> &[QueuedPrompt] {
        &self.items
    }

    /// 앞에서 하나 꺼낸다 (FIFO) — 묶음 대상이 아닐 때 쓰는 소비 경로.
    pub fn dequeue(&mut self) -> Option<QueuedPrompt> {
        if self.items.is_empty() {
            return None;
        }
        Some(self.items.remove(0))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 다음 꺼낼 항목의 텍스트 미리보기(제거하지 않는다).
    pub fn peek_text(&self) -> Option<&str> {
        self.items.first().map(|item| item.text.as_str())
    }
}

// ================================================================ QueuedPromptContext

/// 묶음 머리말 — 원본 `QUEUED_BATCH_HEADER`.
pub const QUEUED_BATCH_HEADER: &str =
    "The user submitted multiple queued instructions while the previous task was running.\n\
     Consider them together with the conversation so far. Apply them in order, and if they conflict, prefer the later instruction.\n\
     ";

/// 배치 드레인 — 원본 `drainQueuedPromptBatch`.
/// 같은 mode/model 의 queue 항목을 묶어 드레인.
pub fn drain_queued_prompt_batch(queue: &mut PromptQueue) -> Option<QueuedPromptBatch> {
    let first = queue.pending().first()?.clone();
    if first.mode != QueuedPromptMode::Queue {
        return None;
    }
    let first_model = first.model.clone();

    // DL-02(코드감사 2026-12-01): 예전엔 `drain()`으로 큐 전체를 비운 뒤 조건에 맞는 것만
    // 추려 썼다 — `Inject`/다른 model 지정/`/compact` 같은 슬래시 명령은 조건에 안 맞아
    // 큐에 되돌려지지 않고 함수 종료와 함께 완전히 사라졌다. `take_matching`은 조건에
    // 맞는 항목만 빼내고 나머지는 원래 순서 그대로 큐에 남긴다.
    // 슬래시 명령은 묶지 않고, 그 **뒤**의 일반 지시도 묶지 않는다 — 건너뛰어 묶으면 `/new` 뒤에 쌓인 지시가
    // `/new` 보다 먼저 실행돼(순서 역전) 새 대화가 아니라 이전 대화에서 답한다.
    let seen_slash = std::cell::Cell::new(false);
    let items = queue.take_matching(|item| {
        if looks_like_slash_command(&item.text) {
            seen_slash.set(true);
        }
        !seen_slash.get() && item.mode == QueuedPromptMode::Queue && item.model == first_model
    });

    if items.is_empty() {
        return None;
    }

    let text = format_queued_prompt_batch(&items);
    let skip_keyword_gate = items.iter().all(|i| i.skip_keyword_gate);

    Some(QueuedPromptBatch {
        items,
        text,
        model: first_model,
        skip_keyword_gate,
    })
}

/// 배치 포맷 — 원본 `formatQueuedPromptBatch`.
pub fn format_queued_prompt_batch(items: &[QueuedPrompt]) -> String {
    if items.len() <= 1 {
        return items.first().map(|i| i.text.clone()).unwrap_or_default();
    }
    let mut parts = vec![QUEUED_BATCH_HEADER.to_string()];
    for (i, item) in items.iter().enumerate() {
        parts.push(format!("{}. {}", i + 1, item.text));
    }
    parts.join("\n")
}

fn looks_like_slash_command(text: &str) -> bool {
    text.trim().starts_with('/')
}

/// 배치 결과.
#[derive(Debug, Clone)]
pub struct QueuedPromptBatch {
    pub items: Vec<QueuedPrompt>,
    pub text: String,
    pub model: Option<String>,
    pub skip_keyword_gate: bool,
}

// ================================================================ PendingInteractions

/// 대기 항목 — 원본 `PendingEntry`(동기판: resolve/timer 없음).
#[derive(Debug, Clone)]
struct PendingEntry {
    kind: InteractionKind,
}

/// 승인·질문 대기소 — 원본 `PendingInteractions`(동기판).
#[derive(Debug, Clone, Default)]
pub struct PendingInteractions {
    entries: HashMap<String, PendingEntry>,
}

impl PendingInteractions {
    pub fn new() -> Self {
        PendingInteractions {
            entries: HashMap::new(),
        }
    }

    /// 등록 — 빈 id 는 `false`. 같은 id 재등록은 이전 것을 대체.
    pub fn register(&mut self, id: &str, kind: InteractionKind) -> bool {
        if id.is_empty() {
            return false;
        }
        self.entries.insert(
            id.to_string(),
            PendingEntry {
                kind,
            },
        );
        true
    }

    /// 답 배달 — 미등록이면 `false`, kind 불일치면 `false`.
    pub fn settle(&mut self, id: &str, answer: &InteractionAnswer) -> bool {
        let Some(entry) = self.entries.get(id) else {
            return false;
        };
        if entry.kind != answer.kind {
            return false; // kind mismatch.
        }
        self.entries.remove(id);
        true
    }

    /// 실행 중단 — 대기 중인 모두 해제.
    pub fn abort_all(&mut self) -> usize {
        let n = self.entries.len();
        self.entries.clear();
        n
    }

    pub fn is_pending(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub fn size(&self) -> usize {
        self.entries.len()
    }
}

// ================================================================ RunAdmissionCoordinator

/// 실행 승인 결과 — 원본 `RunAdmissionOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunAdmissionOutcome {
    Acquired,
    Busy,
}

/// 실행 승인 조정기 — 원본 `RunAdmissionCoordinator`(동기판).
/// 소유자 다이제스트 = `sha256(hostInstanceId:driveId)`.
#[derive(Debug, Clone)]
pub struct RunAdmissionCoordinator {
    /// 현재 소유자 다이제스트(없으면 비어 있음).
    owner: Option<String>,
    ttl_ms: u64,
}

impl RunAdmissionCoordinator {
    pub fn new(ttl_ms: u64) -> Self {
        RunAdmissionCoordinator {
            owner: None,
            ttl_ms,
        }
    }

    /// 소유자 다이제스트 — 원본 `sha256(hostInstanceId:driveId)`.
    pub fn owner_digest(host_instance_id: &str, drive_id: &str) -> String {
        let joined = format!("{host_instance_id}:{drive_id}");
        let h = crate::p8_context::sha256_hex(&joined);
        h[..16].to_string()
    }

    /// 승인 — 비어 있으면 acquired, 다른 소유자면 busy, 같은 소유자면 acquired(재승인).
    pub fn acquire(&mut self, my_digest: &str) -> RunAdmissionOutcome {
        match &self.owner {
            None => {
                self.owner = Some(my_digest.to_string());
                RunAdmissionOutcome::Acquired
            }
            Some(current) if current == my_digest => RunAdmissionOutcome::Acquired,
            Some(_) => RunAdmissionOutcome::Busy,
        }
    }

    /// 해제 — 같은 소유자면 true.
    pub fn release(&mut self, my_digest: &str) -> bool {
        if self.owner.as_deref() == Some(my_digest) {
            self.owner = None;
            true
        } else {
            false
        }
    }

    /// 소유 여부.
    pub fn is_held_by(&self, digest: &str) -> bool {
        self.owner.as_deref() == Some(digest)
    }

    /// TTL — 원본 `DEFAULT_TTL_MS` 안내용.
    pub fn ttl_ms(&self) -> u64 {
        self.ttl_ms
    }
}

impl Default for RunAdmissionCoordinator {
    fn default() -> Self {
        RunAdmissionCoordinator::new(30_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_prompt_ids_follow_the_queue() {
        assert!(is_prompt_client_id("a1"));
        assert!(is_prompt_client_id("A_b-9"));
        assert!(!is_prompt_client_id("-a"));
        assert!(!is_prompt_client_id(""));
        assert!(!is_prompt_client_id("a b"));
        assert!(!is_prompt_client_id(&"x".repeat(65)));
        // VS 2022 호스트는 항목마다 `id` 를 싣는다; `clientIds` 배열이 있으면 그것이 우선.
        let parsed = parse_control_prompts(&json!({ "prompts": [
            { "text": "one", "mode": "queue", "id": "p1" },
            { "text": "two", "mode": "queue", "clientIds": ["p2", "bad id", "p3"], "id": "ignored" },
            { "text": "three", "mode": "queue", "id": "-nope" },
        ]}));
        assert_eq!(parsed[0].client_ids, vec!["p1"]);
        assert_eq!(parsed[1].client_ids, vec!["p2", "p3"]);
        assert!(parsed[2].client_ids.is_empty());
        // 묶음으로 드레인돼도 항목들의 id 가 모두 남는다.
        let mut q = PromptQueue::new();
        for p in &parsed {
            q.enqueue_ids(&p.text, p.mode, p.model.clone(), p.skip_keyword_gate, p.client_ids.clone());
        }
        let batch = drain_queued_prompt_batch(&mut q).expect("same-mode queue items batch");
        let ids: Vec<String> = batch.items.iter().flat_map(|i| i.client_ids.clone()).collect();
        assert_eq!(ids, vec!["p1", "p2", "p3"]);
    }

    #[test]
    fn abort_redirect_with_blank_text_survives_the_parser() {
        // 순수 중지는 `{"text":" ","mode":"abort-redirect"}` 로 온다 (하네스 · 데스크톱 규격).
        // 파서가 빈 텍스트를 드롭하면 중지 지시가 사라져 엔진이 승인 대기에 잠긴다
        // (원본 `PromptQueue.createItem` 은 text를 요구하지 않는다).
        let v = json!({ "prompts": [{ "text": " ", "mode": "abort-redirect" }] });
        let p = parse_control_prompts(&v);
        assert_eq!(p.len(), 1, "빈 텍스트 abort-redirect 는 파싱돼야 한다");
        assert_eq!(p[0].mode, QueuedPromptMode::AbortRedirect);
        assert_eq!(p[0].text, "");

        // text 아예 없음도 원본은 허용한다.
        let v2 = json!({ "prompts": [{ "mode": "abort-redirect" }] });
        assert_eq!(parse_control_prompts(&v2).len(), 1);

        // queue/inject 는 텍스트가 있는 정상 케이스를 그대로 유지한다.
        let v3 = json!({ "prompts": [
            { "text": "이어서", "mode": "inject" },
            { "text": "  ", "mode": "queue" }
        ]});
        let p3 = parse_control_prompts(&v3);
        assert_eq!(p3.len(), 2);
        assert_eq!(p3[0].mode, QueuedPromptMode::Inject);
        assert_eq!(p3[0].text, "이어서");
    }

    /// RC-4(실행 QA 4차): help 의 혼합 배열 `["text", {…}]` — 문자열 항목도 queue 로 받는다.
    #[test]
    fn rc4_string_prompt_entries_are_queued_not_dropped() {
        let v = json!({ "prompts": ["  follow one  ", { "text": "follow two", "mode": "inject" }, "   ", 7] });
        let p = parse_control_prompts(&v);
        assert_eq!(p.len(), 2, "blank strings and non-string/non-object entries are skipped: {p:?}");
        assert_eq!(p[0].text, "follow one");
        assert_eq!(p[0].mode, QueuedPromptMode::Queue);
        assert_eq!(p[1].text, "follow two");
        assert_eq!(p[1].mode, QueuedPromptMode::Inject);
    }

    #[test]
    fn parse_permission_requires_boolean() {
        // boolean — ok.
        let v = json!({ "responses": [
            { "kind": "permission", "requestId": "r1", "approved": true, "reason": "ok" }
        ]});
        let r = parse_control_responses(&v);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].id, "r1");
        assert_eq!(r[0].answer.approved, Some(true));
        // 문자열 "true" — 거부(너그러움 금지).
        let v2 = json!({ "responses": [
            { "kind": "permission", "requestId": "r1", "approved": "true" }
        ]});
        assert!(parse_control_responses(&v2).is_empty());
        // requestId 비어 있음 — 거부.
        let v3 = json!({ "responses": [
            { "kind": "permission", "requestId": "  ", "approved": true }
        ]});
        assert!(parse_control_responses(&v3).is_empty());
    }

    #[test]
    fn parse_question_requires_answer() {
        let v = json!({ "responses": [
            { "kind": "question", "questionId": "q1", "answer": "yes" }
        ]});
        let r = parse_control_responses(&v);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].answer.answer, Some("yes".into()));
        // 빈 답 — 거부.
        let v2 = json!({ "responses": [
            { "kind": "question", "questionId": "q1", "answer": "   " }
        ]});
        assert!(parse_control_responses(&v2).is_empty());
    }

    #[test]
    fn parse_remember_for_run_exact_true() {
        let v = json!({ "responses": [
            { "kind": "permission", "requestId": "r1", "approved": true, "rememberForRun": true }
        ]});
        let r = parse_control_responses(&v);
        assert_eq!(r[0].answer.remember_for_run, Some(true));
        // "true" 문자열 — None.
        let v2 = json!({ "responses": [
            { "kind": "permission", "requestId": "r1", "approved": true, "rememberForRun": "true" }
        ]});
        assert_eq!(parse_control_responses(&v2)[0].answer.remember_for_run, None);
    }

    #[test]
    fn parse_separates_remember_and_remember_for_run() {
        let v1 = json!({ "responses": [
            { "kind": "permission", "requestId": "r1", "approved": true, "rememberForRun": true, "remember": false }
        ]});
        let r1 = parse_control_responses(&v1);
        assert_eq!(r1[0].answer.remember_for_run, Some(true));
        assert_eq!(r1[0].answer.remember, Some(false));

        let v2 = json!({ "responses": [
            { "kind": "permission", "requestId": "r2", "approved": true, "remember": true }
        ]});
        let r2 = parse_control_responses(&v2);
        assert_eq!(r2[0].answer.remember_for_run, None);
        assert_eq!(r2[0].answer.remember, Some(true));

        let v3 = json!({ "responses": [
            { "kind": "permission", "requestId": "r3", "approved": true, "rememberForRun": false, "remember": false }
        ]});
        let r3 = parse_control_responses(&v3);
        assert_eq!(r3[0].answer.remember_for_run, None);
        assert_eq!(r3[0].answer.remember, Some(false));
    }

    #[test]
    fn prompt_queue_cap() {
        let mut q = PromptQueue::new();
        for i in 0..(MAX_PROMPT_QUEUE_SIZE + 5) {
            q.enqueue(&format!("t{i}"), QueuedPromptMode::Queue, None, false);
        }
        assert_eq!(q.len(), MAX_PROMPT_QUEUE_SIZE);
        // 가장 오래된 것 제거 — 첫 항목은 t5.
        assert_eq!(q.pending()[0].text, "t5");
    }

    #[test]
    fn prompt_queue_drain_clear() {
        let mut q = PromptQueue::new();
        q.enqueue("a", QueuedPromptMode::Inject, Some("m".into()), true);
        q.enqueue("b", QueuedPromptMode::Queue, None, false);
        assert_eq!(q.len(), 2);
        let drained = q.drain();
        assert_eq!(drained.len(), 2);
        assert!(q.is_empty());
        q.enqueue("c", QueuedPromptMode::Queue, None, false);
        q.clear();
        assert!(q.is_empty());
    }

    #[test]
    fn prompt_queue_modes() {
        assert_eq!(QueuedPromptMode::from_str("queue"), Some(QueuedPromptMode::Queue));
        assert_eq!(
            QueuedPromptMode::from_str("abort-redirect"),
            Some(QueuedPromptMode::AbortRedirect)
        );
        assert_eq!(QueuedPromptMode::from_str("bogus"), None);
    }

    #[test]
    fn pending_settle_kind_mismatch() {
        let mut p = PendingInteractions::new();
        assert!(p.register("r1", InteractionKind::Permission));
        assert!(p.is_pending("r1"));
        // kind 불일치 — false.
        let q = InteractionAnswer {
            kind: InteractionKind::Question,
            approved: None,
            answer: Some("x".into()),
            remember_for_run: None,
            remember: None,
            reason: None,
        };
        assert!(!p.settle("r1", &q));
        assert!(p.is_pending("r1")); // 여전히 대기.
        // kind 일치 — true.
        let perm = InteractionAnswer {
            kind: InteractionKind::Permission,
            approved: Some(true),
            answer: None,
            remember_for_run: None,
            remember: None,
            reason: None,
        };
        assert!(p.settle("r1", &perm));
        assert!(!p.is_pending("r1"));
    }

    #[test]
    fn pending_empty_id_and_abort_all() {
        let mut p = PendingInteractions::new();
        assert!(!p.register("", InteractionKind::Permission)); // 빈 id.
        p.register("a", InteractionKind::Permission);
        p.register("b", InteractionKind::Question);
        assert_eq!(p.size(), 2);
        assert_eq!(p.abort_all(), 2);
        assert!(p.size() == 0);
    }

    #[test]
    fn admission_acquire_busy() {
        let mut c = RunAdmissionCoordinator::new(30_000);
        let d1 = RunAdmissionCoordinator::owner_digest("host1", "drive1");
        let d2 = RunAdmissionCoordinator::owner_digest("host2", "drive2");
        assert_ne!(d1, d2);
        // 비어 있음 — acquired.
        assert_eq!(c.acquire(&d1), RunAdmissionOutcome::Acquired);
        assert!(c.is_held_by(&d1));
        // 다른 소유자 — busy.
        assert_eq!(c.acquire(&d2), RunAdmissionOutcome::Busy);
        // 같은 소유자 재승인 — acquired.
        assert_eq!(c.acquire(&d1), RunAdmissionOutcome::Acquired);
        // 다른 소유자 해제 — false.
        assert!(!c.release(&d2));
        // 같은 소유자 해제 — true.
        assert!(c.release(&d1));
        assert!(!c.is_held_by(&d1));
    }

    #[test]
    fn owner_digest_stable() {
        let a = RunAdmissionCoordinator::owner_digest("h", "d");
        let b = RunAdmissionCoordinator::owner_digest("h", "d");
        assert_eq!(a, b);
        assert_eq!(a.len(), 16);
    }

    #[test]
    fn queued_prompt_batch_single() {
        let mut q = PromptQueue::new();
        q.enqueue("do thing", QueuedPromptMode::Queue, None, false);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.text, "do thing");
        assert!(!batch.skip_keyword_gate);
    }

    #[test]
    fn queued_prompt_batch_multiple() {
        let mut q = PromptQueue::new();
        q.enqueue("first", QueuedPromptMode::Queue, None, false);
        q.enqueue("second", QueuedPromptMode::Queue, None, false);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        assert_eq!(batch.items.len(), 2);
        assert!(batch.text.contains("1. first"));
        assert!(batch.text.contains("2. second"));
        assert!(batch.text.contains(QUEUED_BATCH_HEADER));
    }

    #[test]
    fn queued_prompt_batch_slash_command_not_batched() {
        let mut q = PromptQueue::new();
        q.enqueue("normal", QueuedPromptMode::Queue, None, false);
        q.enqueue("/command", QueuedPromptMode::Queue, None, false);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        // Slash command not batched with normal.
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].text, "normal");
        // DL-02(코드감사 2026-12-01): 묶이지 않은 항목은 사라지지 않고 큐에 남아야 한다.
        assert_eq!(q.pending().len(), 1, "{:?}", q.pending());
        assert_eq!(q.pending()[0].text, "/command");
    }

    /// 선두가 슬래시 명령이면 묶음은 없다(None) — 뒤의 일반 지시를 앞질러 실행하지 않는다.
    #[test]
    fn queued_prompt_batch_never_runs_a_prompt_ahead_of_an_earlier_slash_command() {
        let mut q = PromptQueue::new();
        q.enqueue("/new", QueuedPromptMode::Queue, None, false);
        q.enqueue("after new", QueuedPromptMode::Queue, None, false);
        assert!(drain_queued_prompt_batch(&mut q).is_none());
        assert_eq!(q.pending().len(), 2);
        assert_eq!(q.pending()[0].text, "/new");

        let mut q = PromptQueue::new();
        q.enqueue("a", QueuedPromptMode::Queue, None, false);
        q.enqueue("/compact", QueuedPromptMode::Queue, None, false);
        q.enqueue("b", QueuedPromptMode::Queue, None, false);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        assert_eq!(batch.items.len(), 1);
        assert_eq!(q.pending().len(), 2);
        assert_eq!(q.pending()[0].text, "/compact");
        assert_eq!(q.pending()[1].text, "b");
    }

    #[test]
    fn queued_prompt_batch_different_model_not_batched() {
        let mut q = PromptQueue::new();
        q.enqueue("first", QueuedPromptMode::Queue, Some("m1".into()), false);
        q.enqueue("second", QueuedPromptMode::Queue, Some("m2".into()), false);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        // Different models not batched.
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.model, Some("m1".into()));
        // DL-02(코드감사 2026-12-01): 다른 model 지정 항목도 사라지지 않고 큐에 남아야 한다.
        assert_eq!(q.pending().len(), 1, "{:?}", q.pending());
        assert_eq!(q.pending()[0].text, "second");
    }

    #[test]
    fn dl02_queued_prompt_batch_leaves_inject_and_abort_redirect_in_queue() {
        // DL-02(코드감사 2026-12-01): 예전 `drain()` 기반 구현은 큐 전체를 비운 뒤 조건에
        // 맞는 것만 골라 썼기 때문에, 선두 뒤에 낀 Inject/AbortRedirect 조향 메시지가
        // 완전히 사라졌다(함수 종료와 함께 무언 Drop).
        let mut q = PromptQueue::new();
        q.enqueue("first", QueuedPromptMode::Queue, None, false);
        q.enqueue("steer now", QueuedPromptMode::Inject, None, false);
        q.enqueue("second", QueuedPromptMode::Queue, None, false);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        assert_eq!(batch.items.len(), 2);
        assert_eq!(batch.items[0].text, "first");
        assert_eq!(batch.items[1].text, "second");
        assert_eq!(q.pending().len(), 1, "{:?}", q.pending());
        assert_eq!(q.pending()[0].text, "steer now");
        assert_eq!(q.pending()[0].mode, QueuedPromptMode::Inject);
    }

    #[test]
    fn queued_prompt_batch_skip_keyword_gate() {
        let mut q = PromptQueue::new();
        q.enqueue("a", QueuedPromptMode::Queue, None, true);
        q.enqueue("b", QueuedPromptMode::Queue, None, true);
        let batch = drain_queued_prompt_batch(&mut q).unwrap();
        assert!(batch.skip_keyword_gate);
    }
}

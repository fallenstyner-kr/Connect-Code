//! 프로바이더 — 원본 `src/providers` 의 핵심.
//!
//! 두 프로토콜: `openai-compat`(`/v1/chat/completions`, SSE 스트림)과
//! `anthropic`(`/v1/messages`). 스트림을 엔진 이벤트(`text-delta` · `message-stop` ·
//! `usage`)로 번역한다.
//!
//! **stub** — `base_url` 이 `stub://` 로 시작하면 네트워크를 나가지 않고 정해진
//! 응답을 낸다. 시험과 하네스가 이 통로를 쓴다(원본의 스텁 서버와 같은 역할).
//! stub 스킴은 `stub://<이름>` 과 쿼리 없이, 본문은 `STUB_<이름>` 환경변수나
//! 기본 대본을 쓴다.

use crate::config::{EngineId, Settings};
use futures_util::StreamExt;
use serde_json::{json, Value};

/// 한 턴의 결과.
pub struct Turn {
    pub text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// qwen-code 비교조사(2026-12-05, plan/03 §3.3) — 프롬프트 캐시 적중 토큰 수
    /// (OpenAI `prompt_tokens_details.cached_tokens` / Anthropic `cache_read_input_tokens` /
    /// llama.cpp `cache_n`). 캐시가 꺼져 있거나 서버가 안 보고하면 0.
    pub cached_input_tokens: u64,
    /// plan/03 §3.3: Anthropic 프롬프트 캐시 생성 토큰 수 (`cache_creation_input_tokens`).
    pub cache_creation_input_tokens: u64,
    /// 도구 호출 — `None` 이면 텍스트 답.
    pub tool_calls: Vec<ToolCall>,
    /// 서버 응답에 실린 실제 모델 id (`--allow-unlisted-model` 검증용).
    pub served_model: Option<String>,
    /// 서버가 보고한 종료 사유 (`stop`, `length`, `max_tokens`, `tool_calls`, `end_turn` 등).
    pub finish_reason: Option<String>,
}

impl Turn {
    /// 출력 토큰 상한으로 응답이 중간에 잘렸는지 여부.
    pub fn is_truncated(&self) -> bool {
        matches!(
            self.finish_reason
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("length") | Some("max_tokens")
        )
    }
}

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// 스트리밍 조각 (L-03) — 응답을 받는 동안 렌더러로 바로 넘기는 이벤트.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    TextDelta(String),
    ReasoningDelta(String),
    /// plan/01 §3.4 (M-6): 응답이 끝나기 전에 `index` 번째 도구 호출의 인자가 확정됐다.
    /// `call` 은 `normalize_turn` 과 같은 규칙으로 다듬은 값이다. 최종 `Turn` 의 같은
    /// 자리에 **똑같은** 호출이 있을 때만 이 조기 신호로 시작한 실행 결과를 쓸 수 있다.
    ToolCallReady { index: usize, call: ToolCall },
}

/// Wait until `cancel` observes `true`. Marks the current value as seen first
/// so a prior `cancel_tx.send(false)` (e.g. daemon turn reset) never causes
/// a false-positive cancellation.
async fn wait_cancelled(cancel: &tokio::sync::watch::Receiver<bool>) {
    let mut rx = cancel.clone();
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
    // Sender dropped while value was still false — do not treat drop as cancel.
    std::future::pending::<()>().await;
}

/// `runtime.firstTokenTimeoutMs` 의 키가 없을 때 쓰는 값 — 스키마(`schema.rs`) 기본값과 같다.
/// E-1(QA 3차 2026-12-03): 예전 폴백 0(=무제한)이라 설정 화면을 한 번도 저장하지 않은
/// CLI · 새 설치 환경에서 헤더를 안 보내는 서버를 영원히 기다렸다.
pub const DEFAULT_FIRST_TOKEN_TIMEOUT_MS: u64 = 300_000;

/// 첫 토큰 대기 상한(ms). 키가 없으면 [`DEFAULT_FIRST_TOKEN_TIMEOUT_MS`],
/// 사용자가 명시한 `0` 은 그대로 "무제한"이다.
fn first_token_timeout_ms(settings: &Settings) -> u64 {
    settings.raw_u64("runtime.firstTokenTimeoutMs", DEFAULT_FIRST_TOKEN_TIMEOUT_MS)
}

/// 모델 목록 · 도달 확인 같은 메타데이터 GET 의 상한(ms) — RC-12.
/// 생성 요청 상한(`request_timeout_ms`, 기본 120초)보다 길지 않게, 최대 20초(데스크톱 헤더의
/// 모델 조회 상한과 같다). 사용자가 `--timeout` 으로 더 짧게 주면 그 값(최소 1초)을 쓴다.
pub const METADATA_TIMEOUT_MS: u64 = 20_000;
/// 콜드스타트 자동 모델 탐색(`/models`) 전용 짧은 상한(plan/05 §3.6).
pub const PROBE_TIMEOUT_MS: u64 = 5_000;

fn metadata_timeout_ms(request_timeout_ms: u64) -> u64 {
    request_timeout_ms.clamp(1_000, METADATA_TIMEOUT_MS)
}

/// 헤더 대기가 유한(설정됨)일 때 한 번 알려준다 — QA20-CLI-001: 연결은 됐지만 응답
/// 헤더가 안 오는 모델 서버를 기다리는 동안 아무 진행 이벤트도 없어 "멈춘 것"과
/// 구분할 수 없었다. stdout JSON 스트림은 건드리지 않고 stderr 로만 — 데스크톱은
/// 이미 엔진 stderr 를 warning 카드로 보여준다.
///
/// BUG-DESK-21-001(QA 21차): [`RESPONSE_NOTICE_GRACE`] 만큼 기다려도 응답이 없을 때만
/// 부른다 — 전송 직전에 매번 불렀더니 즉답(TTFT 수백ms)에도 "기다리는 중" 카드가 떠서
/// 데스크톱에서 모든 턴마다 경고가 뜨는 꼴이 됐었다.
///
/// 37차 QA BUG-1210-007: 긴 프롬프트를 처리 중인 정상적으로 느린 서버에도 이 줄이 뜬다 — "실패로
/// 처리합니다" 를 앞세우면 고장으로 읽혔다. 기다리는 중이라는 사실을 먼저 말하고, 데스크톱은
/// [`WAITING_NOTICE_PREFIX`] 로 이 줄을 알아보고 경고가 아닌 안내로 보인다.
fn note_waiting_for_first_response(limit: std::time::Duration, after_silence: bool) -> bool {
    // 49차 BUG-076: 느린 서버에서는 단계마다 같은 카드가 쌓였다 — 실행당 한 번만, 뒤의 대기는 경과 시간 카드가 보여 준다.
    // 응답 없이 끝난 시도 뒤의 재시도는 사정이 달라 다시 말한다.
    let first = !WAITING_NOTED.swap(true, std::sync::atomic::Ordering::SeqCst) || after_silence;
    if first {
        eprintln!("{}", waiting_notice_text(limit, after_silence));
    }
    first
}

static WAITING_NOTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 새 지시를 시작할 때 부른다 — 첫 응답 대기 안내를 다시 한 번 낼 수 있게 한다.
pub fn reset_waiting_notice() {
    WAITING_NOTED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// 첫 응답 대기 안내 줄의 앞부분 — 호스트가 이 줄을 경고가 아닌 안내로 분류할 때 쓴다.
pub const WAITING_NOTICE_PREFIX: &str = "connect-engine: 모델이 아직 답을 시작하지 않았습니다";
pub const WAITING_NOTICE_PREFIX_EN: &str = "connect-engine: the model has not started answering yet";

fn waiting_notice_text(limit: std::time::Duration, after_silence: bool) -> String {
    let (why_ko, why_en) = if after_silence {
        ("앞선 시도에 답이 없었습니다. 서버가 다른 요청을 처리하는 중일 수 있습니다", "the earlier try got no answer; the server may be busy with another request")
    } else {
        ("긴 요청이거나 서버가 다른 요청을 처리하는 중이면 시간이 걸릴 수 있습니다", "a long prompt, or a server busy with another request, takes time")
    };
    let secs = limit.as_secs().max(1);
    crate::i18n::tr(
        &format!("{WAITING_NOTICE_PREFIX} — 계속 기다립니다({why_ko}). {secs}초 동안 응답이 없으면 실패로 처리합니다."),
        &format!("{WAITING_NOTICE_PREFIX_EN} — still waiting ({why_en}). It fails if there is no response for {secs}s."),
    )
}

/// [`note_waiting_for_first_response`]를 부르기 전에 응답 없이 기다리는 그레이스 기간.
const RESPONSE_NOTICE_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// 청크 사이 유휴 한도 — `runtime.streamIdleTimeoutMs`, 없으면 `request_timeout_ms`.
fn stream_idle_timeout_ms(settings: &Settings) -> u64 {
    settings
        .raw
        .pointer("/runtime/streamIdleTimeoutMs")
        .and_then(|v| v.as_u64())
        .filter(|&v| v >= 1_000)
        .unwrap_or_else(|| settings.request_timeout_ms.max(1_000))
}

/// 응답 하나를 기다리는 전체 상한 — `runtime.streamMaxLifetimeMs`, 없으면 30분.
fn stream_max_lifetime_ms(settings: &Settings) -> u64 {
    settings.raw.pointer("/runtime/streamMaxLifetimeMs").and_then(|v| v.as_u64()).filter(|&v| v >= 1_000).unwrap_or(1_800_000)
}

/// 헤더 대기 시간 초과 오류에 붙는 표식 — 호출자(재시도 루프)가 "응답 없음" 을 가려낸다. 요청을 하나씩 처리하는
/// 서버는 바쁜 동안에도 헤더를 보내지 않으므로, 재시도도 첫 시도만큼 기다린다(49차 BUG-027).
pub const NO_RESPONSE_HEADERS: &str = "no response headers";

/// 아무도 듣지 않아 연결이 거부됐을 때 붙는 표식 — reqwest 의 문구에는 원인이 없어 "서버가 꺼짐" 을 가릴 수 없다(49차 BUG-070).
pub const CONNECTION_REFUSED: &str = "connection refused";

/// 연결을 받은 서버가 답을 한 글자도 보내지 않고 끊었을 때 붙는 표식 — 답이 중간에 끊긴 것처럼 다시 시도한다.
pub const CONNECTION_CLOSED: &str = "connection closed without an answer";

/// 요청을 보내다 난 오류. 연결 거부거나 서버가 답 없이 끊었으면 표식을 붙인다.
fn send_error(e: reqwest::Error) -> anyhow::Error {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionRefused, ConnectionReset, UnexpectedEof};
    let mut cause = std::error::Error::source(&e);
    while let Some(inner) = cause {
        let kind = inner.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
        if kind == Some(ConnectionRefused) {
            return anyhow::anyhow!("{e} ({CONNECTION_REFUSED})");
        }
        // 뒤의 글은 요청을 다 받고 조용히 닫은 때의 hyper 문구다(io 오류가 아니다).
        let closed = matches!(kind, Some(ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof))
            || inner.to_string().contains("connection closed before message completed");
        if closed && !e.is_connect() {
            return anyhow::anyhow!("{e} ({CONNECTION_CLOSED})");
        }
        cause = inner.source();
    }
    anyhow::Error::from(e)
}

/// 답을 받던 중의 시간 초과(`StreamWait`·스트리밍 없는 본문)를 사람이 읽는 이유와 할 일로. 다른 오류면 `None`.
pub fn stream_timeout_text(msg: &str) -> Option<String> {
    let millis = |marker: &str| -> Option<u64> {
        let rest = &msg[msg.find(marker)? + marker.len()..];
        rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
    };
    if let Some(ms) = millis("provider stream timeout after ").or_else(|| millis("provider response body timeout after ")) {
        let secs = ms / 1_000;
        return Some(crate::i18n::tr(
            &format!("모델 서버가 {secs}초 동안 아무 데이터도 보내지 않아 답 받기를 멈췄습니다. 서버가 멈추지 않았는지 확인하고, 원래 오래 쉬는 서버라면 설정의 '요청 타임아웃(초)'을 늘리세요."),
            &format!("The model server sent no data for {secs}s, so the answer was abandoned. Check that the server has not stalled; if it normally pauses that long, raise 'Request Timeout (sec)' in settings."),
        ));
    }
    let minutes = millis("provider stream lifetime exceeded after ")? / 60_000;
    Some(crate::i18n::tr(
        &format!("답 하나를 {minutes}분 넘게 받고 있어 멈췄습니다. 더 작은 단위로 나눠 요청하거나 설정 파일의 runtime.streamMaxLifetimeMs 를 늘리세요."),
        &format!("One answer took more than {minutes} minutes, so it was stopped. Split the request into smaller steps or raise runtime.streamMaxLifetimeMs in the settings file."),
    ))
}

/// 서버가 요청을 받은(응답 헤더가 온) 뒤의 첫 토큰 시간 초과에 붙는 표식 — 같은 요청을 다시 보내면 서버가
/// 대화를 처음부터 다시 읽으므로, 재시도 루프가 이 경우를 가려내 한 번만 다시 보낸다.
pub const SERVER_CONNECTED: &str = "server connected";

/// 긴 대화를 다시 읽는 서버에 주는 여유를 정하는 속도(토큰/초). 다른 요청과 겹친 로컬 서버의 실측이 약 195 였다.
const PREFILL_FLOOR_TOKENS_PER_SEC: u64 = 150;

/// 응답 헤더가 온 뒤 첫 토큰까지의 상한(ms) — 설정값에 프롬프트를 읽는 시간을 더하고 `lifetime_ms` 로 막는다.
/// 기본값보다 짧게 정한 한도와 `0`(무제한)은 사용자가 고른 것이라 그대로 둔다.
fn first_token_body_limit_ms(first_token_ms: u64, prompt_tokens: u64, lifetime_ms: u64) -> u64 {
    if first_token_ms < DEFAULT_FIRST_TOKEN_TIMEOUT_MS {
        return first_token_ms;
    }
    let reading = prompt_tokens.saturating_mul(1_000) / PREFILL_FLOOR_TOKENS_PER_SEC;
    first_token_ms.saturating_add(reading).min(lifetime_ms.max(first_token_ms))
}

/// 하위 에이전트가 첫 글자를 기다리는 한도(plan/49 M-04) — 메인과 같은 어림으로 프롬프트를 읽는 시간을 더한다.
/// 서버가 아무 신호도 보내지 않는 채로는 메인의 첫 토큰 한도보다 오래 기다리지 않는다. 기본값보다 짧게 정한 한도는 그대로 둔다.
pub(crate) fn sub_agent_first_reply_limit(limit: std::time::Duration, body: &Value) -> std::time::Duration {
    const DEFAULT_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
    if limit < DEFAULT_LIMIT {
        return limit;
    }
    let tokens = crate::compact::count_value_tokens(&body["messages"]) + crate::compact::count_value_tokens(&body["tools"]);
    let reading = std::time::Duration::from_secs(tokens / PREFILL_FLOOR_TOKENS_PER_SEC);
    (limit + reading).min(limit.max(std::time::Duration::from_millis(DEFAULT_FIRST_TOKEN_TIMEOUT_MS)))
}

/// 어느 한도가 먼저 닿는가 — 시간 초과 문구를 정한다.
#[derive(Clone, Copy, PartialEq, Debug)]
enum WaitCap {
    /// 첫 토큰 상한.
    FirstToken,
    /// 첫 토큰 전에 서버가 신호(keep-alive 포함)조차 보내지 않는다.
    Silent,
    /// 답을 쓰던 중 조각 사이가 비었다.
    Idle,
    /// 응답 하나의 전체 상한.
    Lifetime,
}

/// 스트림의 다음 줄을 얼마나 기다릴지 — 첫 토큰 전과 후의 한도가 다르다.
///
/// 첫 토큰 전: 서버가 신호를 보내는 동안은 프롬프트 크기에 맞춘 상한까지 기다린다. 신호가 없으면
/// 설정한 첫 토큰 한도까지만 — 더 짧은 조각 유휴 한도가 먼저 끊지는 않는다(원본 `resolveProviderIdleTimeout`).
struct StreamWait {
    idle: std::time::Duration,
    lifetime: std::time::Duration,
    waited: std::time::Duration,
    /// 첫 토큰 상한 `(끝나는 시각, 길이, 신호 없이 기다리는 한도)`. 첫 토큰이 왔거나 무제한이면 `None`.
    first: Option<(tokio::time::Instant, std::time::Duration, std::time::Duration)>,
    prompt_tokens: u64,
}

impl StreamWait {
    /// `first_token_limit` 은 설정한 한도(무제한이면 `None`), `sent_at` 은 요청을 보낸 시각.
    fn new(settings: &Settings, first_token_limit: Option<std::time::Duration>, sent_at: tokio::time::Instant, body: &Value) -> Self {
        let idle = std::time::Duration::from_millis(stream_idle_timeout_ms(settings));
        let lifetime_ms = stream_max_lifetime_ms(settings);
        let prompt_tokens = crate::compact::count_value_tokens(&body["messages"])
            + crate::compact::count_value_tokens(&body["system"])
            + crate::compact::count_value_tokens(&body["tools"]);
        let first = first_token_limit.map(|base| {
            let limit = std::time::Duration::from_millis(first_token_body_limit_ms(base.as_millis() as u64, prompt_tokens, lifetime_ms));
            (sent_at + limit, limit, base.max(idle))
        });
        StreamWait { idle, lifetime: std::time::Duration::from_millis(lifetime_ms), waited: std::time::Duration::ZERO, first, prompt_tokens }
    }

    /// 다음 줄을 기다릴 시간과, 그 시간이 다 됐을 때의 이유.
    fn next(&self) -> anyhow::Result<(std::time::Duration, WaitCap)> {
        if self.waited >= self.lifetime {
            return Err(self.error(WaitCap::Lifetime));
        }
        let (limit, cap) = match self.first {
            Some((deadline, _, silent)) => {
                let rest = deadline.saturating_duration_since(tokio::time::Instant::now());
                if rest <= silent { (rest, WaitCap::FirstToken) } else { (silent, WaitCap::Silent) }
            }
            None => (self.idle, WaitCap::Idle),
        };
        let life = self.lifetime - self.waited;
        // 첫 토큰 상한은 수명 안쪽으로 정해 두었다 — 거의 같은 순간이면 이유가 분명한 쪽으로 알린다.
        Ok(if life < limit && cap != WaitCap::FirstToken { (life, WaitCap::Lifetime) } else { (limit, cap) })
    }

    /// 첫 토큰이 왔다 — 이제 조각 유휴 한도로 재고, 전체 상한도 답을 쓰는 시간만 센다.
    fn got_token(&mut self) {
        if self.first.take().is_some() {
            self.waited = std::time::Duration::ZERO;
        }
    }

    fn error(&self, cap: WaitCap) -> anyhow::Error {
        let (limit, silent) = self.first.map_or((self.idle, self.idle), |(_, limit, silent)| (limit, silent));
        let prompt = self.prompt_tokens;
        match cap {
            WaitCap::FirstToken => anyhow::anyhow!("first token timeout after {}ms ({SERVER_CONNECTED}, prompt ~{prompt} tokens)", limit.as_millis()),
            WaitCap::Silent => anyhow::anyhow!("first token timeout after {}ms ({SERVER_CONNECTED}, no data, prompt ~{prompt} tokens)", silent.as_millis()),
            WaitCap::Idle => anyhow::anyhow!("provider stream timeout after {}ms", self.idle.as_millis()),
            WaitCap::Lifetime => anyhow::anyhow!("provider stream lifetime exceeded after {}ms", self.lifetime.as_millis()),
        }
    }
}

/// 실패 응답(비-2xx)의 본문 읽기 — 취소 신호 · 시간 제한과 경쟁시킨다 (E-1).
/// 헤더만 보내고 본문을 멈춘 서버 때문에 오류 보고 단계에서 실행이 멈추지 않게 한다.
/// 시간 초과 · 취소 · 읽기 실패면 빈 문자열(상태 코드만으로 오류를 보고한다).
async fn read_error_body(
    resp: reqwest::Response,
    cancel: &tokio::sync::watch::Receiver<bool>,
    timeout_ms: u64,
) -> String {
    let limit = std::time::Duration::from_millis(timeout_ms.max(1_000));
    tokio::select! {
        r = tokio::time::timeout(limit, crate::http_pool::read_bounded_text(resp, crate::http_pool::ERROR_BODY_MAX_BYTES)) => r.ok().and_then(|t| t.ok()).unwrap_or_default(),
        _ = wait_cancelled(cancel) => String::new(),
    }
}

pub struct Provider {
    settings: Settings,
    client: reqwest::Client,
    /// 원본 `reasoningEchoRequiredHere` — 이 인스턴스가 **배운** `strict-reasoning-echo` 모델.
    /// 영속 기억이 없거나 쓰기에 실패해도 같은 run 에서 다시 400 을 받지 않는다 (F-15).
    /// 원본 `chat` 시그니처(`&self`, 호출자 3곳) 를 그대로 두려면 학습 쓰기가 내부에서 일어나야 한다.
    echo_required: std::cell::Cell<bool>,
    /// 원본 `reasoningEchoScope(model)` — hash 입력 (origin·모델·키) 을 그대로 쓴다.
    echo_scope: String,
    /// 원본 `reasoningByToolCallId` — 이 run 의 메모리 (도구 호출 id → 사고).
    reasoning_memory: std::cell::RefCell<Vec<(String, String)>>,
    /// 원본 `persistedReasoning` — 세션 캐시에서 이 scope 의 항목만.
    persisted_echo: std::cell::RefCell<std::collections::HashMap<String, String>>,
    /// RC-13: 이번 요청이 "응답 헤더 없음" 실패 뒤의 재시도인가 — 재시도 루프(`agent.rs`)가 정한다.
    retry_after_silence: std::cell::Cell<bool>,
    /// plan2 P2-34: 전송 오류 뒤의 재시도 — 풀에 남은 반쯤 끊긴 연결을 다시 쓰지 않는다.
    fresh_connection: std::cell::Cell<bool>,
    /// plan2 P2-34: 스트림이 끊긴 뒤의 재시도 1회는 스트리밍 없이 받는다(OpenAI 호환).
    plain_response: std::cell::Cell<bool>,
    /// QA21-CLI-001: `--timeout` 처럼 이 호출 바깥에서 거는 전체 한도 — [`note_waiting_for_first_response`]
    /// 가 표시할 숫자를 실제로 적용될 한도에 맞추는 용도일 뿐, 대기 동작 자체는 바꾸지 않는다
    /// (바깥 한도는 `agent.rs`의 `tokio::time::timeout_at`이 이미 따로 집행한다).
    external_deadline: std::cell::Cell<Option<tokio::time::Instant>>,
    /// 서버가 거부한 (모델, `reasoning_effort` 값) — 같은 값은 다시 보내지 않고 대신할 값을 쓴다 (44차 QA).
    effort_rejected: std::cell::RefCell<Vec<(String, String)>>,
    /// CTX-01: Anthropic 이 도구 호출 턴에 낸 내용 블록(첫 도구 호출 id → 블록 순서 그대로). 사고 블록을 signature 째
    /// 돌려보내기 위한 이 run 의 메모리다 — 이력·세션 파일·화면에는 싣지 않는다.
    thinking_blocks: std::cell::RefCell<Vec<(String, Vec<Value>)>>,
    /// 49차 BUG-036: 사고 끔 신호를 받으면 빈 답만 내는 모델 — 켜지면 그 신호를 싣지 않는다.
    omit_thinking_off: std::cell::Cell<bool>,
}

impl Provider {
    fn without_key(&self, text: String) -> String {
        hide_key(text, self.settings.api_key.as_deref())
    }

    /// 저장 키를 다른 서버용이라 보내지 않았는데 서버가 인증을 거절하면 그렇게 말한다.
    fn key_hint(&self, status: reqwest::StatusCode) -> String {
        if self.settings.key_withheld && matches!(status.as_u16(), 401 | 403) {
            format!("\n{}", crate::config::withheld_key_notice())
        } else {
            String::new()
        }
    }

    /// 다음 요청이 응답 헤더를 한 바이트도 받지 못한 시도의 재시도인지 알린다 — 대기 안내가 그 사정을 말한다.
    /// 대기 시간은 첫 시도와 같다.
    pub fn set_retry_after_silence(&self, on: bool) {
        self.retry_after_silence.set(on);
    }

    /// plan2 P2-34: 방금 실패한 오류를 보고 다음 시도의 연결·응답 방식을 정한다. `""` 는 해제.
    pub fn prepare_retry(&self, error: &str) {
        let lower = error.to_ascii_lowercase();
        let transport = ["connection reset", "broken pipe", "early eof", "connection closed", "error sending request", "incompletemessage", "unexpected eof"]
            .iter()
            .any(|needle| lower.contains(needle));
        self.fresh_connection.set(transport);
        self.plain_response.set(lower.contains("provider stream truncated"));
    }

    /// QA21-CLI-001: 이번 요청에 걸린 바깥쪽(`--timeout`) 전체 한도. `None` 이면 없음.
    pub fn set_external_deadline(&self, deadline: Option<tokio::time::Instant>) {
        self.external_deadline.set(deadline);
    }

    /// 상주 실행 중에 바뀐 사고 수준을 다음 요청부터 쓴다.
    pub fn set_think(&mut self, think: &str) {
        self.settings.think = think.to_string();
    }

    /// 게이트가 준 출력 상한을 요청에 반영한다 (창보다 크게 요청하지 않음).
    pub fn set_max_tokens(&mut self, cap: u32) {
        if cap > 0 {
            self.settings.max_tokens = cap;
        }
    }

    /// C-2: 스마트 라우터 또는 데몬 설정 핫 리로드로 이번 턴 모델을 갱신한다.
    pub fn set_model(&mut self, model: &str) {
        let m = model.trim();
        if !m.is_empty() {
            self.settings.model = m.to_string();
            // 에코 범위(와 `prompt_cache_key`)는 모델에 묶여 있다 — 모델이 바뀌면 다시 계산한다 (plan/41 Q-14).
            self.echo_scope = crate::reasoning_echo::echo_scope(
                self.settings.base_url.trim_end_matches('/'),
                &self.settings.model,
                self.settings.api_key.as_deref().unwrap_or(""),
            );
        }
    }

    pub fn model(&self) -> &str {
        &self.settings.model
    }

    pub fn connect(settings: &Settings) -> Self {
        // SH-02(코드감사 2026-12-01): 예전엔 클라이언트 전체에 총 시간 상한(`.timeout`)을
        // 걸어 뒀다 — reqwest 에서 이건 "요청 시작부터 스트림이 끝날 때까지"다. 로컬 모델이
        // 끊김 없이 정상 속도로 길게 스트리밍해도 총 생성 시간이 이 상한을 넘기면 중간에
        // 강제 절단되어 부분 출력이 날아갔다. 스트리밍 요청(`openai_chat`/`anthropic_chat`)
        // 은 이 기본값에 의존하지 않고 개별 줄 사이의 유휴 시간만 `stream_timeout`으로
        // 따로 재는 대신, 연결 자체가 죽은 호스트에 영원히 매달리지 않게 `connect_timeout`
        // 만 둔다. 짧은 메타데이터 호출(`get`)은 이 기본값을 여전히 쓰던 그대로 자기
        // 타임아웃을 명시해 기존 동작을 유지한다.
        let client = crate::http_pool::shared_async_client().clone();
        Provider {
            settings: settings.clone(),
            client,
            echo_required: std::cell::Cell::new(false),
            echo_scope: crate::reasoning_echo::echo_scope(
                settings.base_url.trim_end_matches('/'),
                &settings.model,
                settings.api_key.as_deref().unwrap_or(""),
            ),
            reasoning_memory: std::cell::RefCell::new(Vec::new()),
            persisted_echo: std::cell::RefCell::new(std::collections::HashMap::new()),
            retry_after_silence: std::cell::Cell::new(false),
            fresh_connection: std::cell::Cell::new(false),
            plain_response: std::cell::Cell::new(false),
            external_deadline: std::cell::Cell::new(None),
            effort_rejected: std::cell::RefCell::new(Vec::new()),
            thinking_blocks: std::cell::RefCell::new(Vec::new()),
            omit_thinking_off: std::cell::Cell::new(false),
        }
    }

    /// 49차 BUG-036: 끔 신호를 빼는 것은 그 지시에만 — 빈 답 한 번이 상주 엔진 내내 남지 않게 지시마다 되돌린다.
    pub fn restore_thinking_off(&self) {
        self.omit_thinking_off.set(false);
    }

    /// 49차 BUG-036: 빈 답이 왔을 때 부른다. 이번까지 사고 끔 신호를 실었고 처음이면 `true` — 다음 요청부터는 싣지 않는다.
    /// OpenAI 호환은 `reasoning_effort: "none"` + `chat_template_kwargs.enable_thinking=false`, Anthropic 은 `thinking_off` 의 필드.
    pub fn drop_thinking_off(&self) -> bool {
        if self.omit_thinking_off.get() || !self.settings.raw_bool("hooks.thinkMode.enabled", true) {
            return false;
        }
        let sends = match self.settings.engine {
            EngineId::OpenaiCompat => matches!(self.settings.think.as_str(), "" | "off"),
            EngineId::Anthropic => self.settings.think == "off" && !matches!(thinking_off(&self.settings.model), ThinkingOff::Omit),
        };
        self.omit_thinking_off.set(sends);
        sends
    }

    /// 캐시가 이 (origin, 모델) 을 알고 있는지 — 원본 `reasoningEchoScope` 게이트: **배운**
    /// 모델이거나 영속 캐시에 항목이 있을 때만 스코프를 준다 (그 밖에는 본문 바이트 동일).
    pub fn echo_scope_known(&self) -> Option<&str> {
        (self.echo_required.get() || !self.persisted_echo.borrow().is_empty()).then_some(&self.echo_scope)
    }

    /// 이 run 의 사고 기억 — 원본 `reasoningByToolCallId` (도구 호출 id → 사고).
    pub fn echo_memory(&self) -> Vec<(String, String)> {
        self.reasoning_memory.borrow().clone()
    }

    /// 세션 캐시를 요청 조립 전에 준다 — 원본 `persistedReasoning` (이 scope 의 항목만).
    pub fn load_persisted_echo(&self, records: &[crate::reasoning_echo::EchoRecord]) {
        let loaded: Vec<(String, String)> = records
            .iter()
            .filter(|r| r.scope == self.echo_scope)
            .map(|r| (r.tool_call_id.clone(), r.text.clone()))
            .collect();
        *self.persisted_echo.borrow_mut() = loaded.into_iter().collect();
    }

    /// 도구 호출 하나의 사고 — 런 메모리가 우선, 그다음 영속 캐시 (원본 `reasoningFor`).
    fn reasoning_for(&self, tool_call_id: &str) -> Option<String> {
        self.reasoning_memory
            .borrow()
            .iter()
            .find(|(id, _)| id == tool_call_id)
            .map(|(_, t)| t.clone())
            .or_else(|| self.persisted_echo.borrow().get(tool_call_id).cloned())
    }

    /// 사고를 다음 요청부터 되돌려 실어야 하는지 — 원본 `reasoningEchoScope` 게이트.
    pub fn echo_required(&self) -> bool {
        self.echo_required.get()
    }

    /// 캐시 항목의 scope — 원본 `echoScopeKey`.
    pub fn echo_scope(&self) -> &str {
        &self.echo_scope
    }

    fn is_stub(&self) -> bool {
        self.settings.base_url.starts_with("stub://")
    }

    /// 엔드포인트 도달 판정 — 원본 `probeProvider()`.
    /// `GET {base}/models` 로 실제 접근하고 도달/비도달을 구분한다.
    /// stub 은 네트워크 없이 `reachable`(모델 `stub-model`)로 판정.
    pub async fn probe(&self) -> crate::doctor::ProbeResult {
        if self.is_stub() {
            return crate::doctor::ProbeResult {
                reachable: true,
                status: None,
                models: vec!["stub-model".into()],
                error: None,
                elapsed_ms: 0,
            };
        }
        let url = format!("{}/models", self.settings.base_url.trim_end_matches('/'));
        let started = std::time::Instant::now();
        match self.get(&url).await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if (200..300).contains(&status) {
                    match crate::http_pool::read_bounded_json(resp, crate::http_pool::JSON_BODY_MAX_BYTES).await {
                        Ok(v) => crate::doctor::ProbeResult {
                            reachable: true,
                            status: Some(status),
                            models: extract_models(&v).unwrap_or_default(),
                            error: None,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                        },
                        Err(e) => crate::doctor::ProbeResult {
                            reachable: false,
                            status: Some(status),
                            models: Vec::new(),
                            error: Some(format!("HTTP {status} invalid JSON: {e}")),
                            elapsed_ms: started.elapsed().as_millis() as u64,
                        },
                    }
                } else {
                    crate::doctor::ProbeResult {
                        reachable: false,
                        status: Some(status),
                        models: Vec::new(),
                        error: Some(format!("HTTP {status}")),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    }
                }
            }
            Err(e) => crate::doctor::ProbeResult {
                reachable: false,
                status: None,
                models: Vec::new(),
                error: Some(e.to_string()),
                elapsed_ms: started.elapsed().as_millis() as u64,
            },
        }
    }

    /// 모델 목록 — 원본 `models` 명령.
    pub async fn list_models(&self) -> anyhow::Result<Vec<String>> {
        let timeout_ms = metadata_timeout_ms(self.settings.request_timeout_ms);
        self.list_models_with_timeout(timeout_ms).await
    }

    /// plan/05 §3.6: 콜드스타트 자동 탐색 등 짧은 상한(`PROBE_TIMEOUT_MS`)이 필요한 `/models` 호출.
    pub async fn list_models_with_timeout(&self, timeout_ms: u64) -> anyhow::Result<Vec<String>> {
        if self.is_stub() {
            return Ok(vec!["stub-model".into()]);
        }
        let url = format!("{}/models", self.settings.base_url.trim_end_matches('/'));
        let r = self.get_with_timeout(&url, timeout_ms.max(1_000)).await?;
        if !r.status().is_success() {
            let status = r.status();
            let text = crate::http_pool::read_bounded_text(r, crate::http_pool::ERROR_BODY_MAX_BYTES).await.unwrap_or_default();
            anyhow::bail!("HTTP {status}: {}", truncate(&self.without_key(text), 300));
        }
        let v: Value = crate::http_pool::read_bounded_json(r, crate::http_pool::JSON_BODY_MAX_BYTES).await.map_err(anyhow::Error::msg)?;
        Ok(extract_models(&v).unwrap_or_default())
    }

    /// 서버의 실제 컨텍스트 창 크기(`n_ctx` / `context_length` / `max_model_len`)를 1회 탐색한다.
    pub async fn probe_context_window(&self) -> Option<u32> {
        if self.is_stub() || matches!(self.settings.engine, EngineId::Anthropic) {
            return None;
        }
        let base = self.settings.base_url.trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        let origin = base
            .strip_suffix("/v1")
            .or_else(|| base.strip_suffix("/api/v1"))
            .unwrap_or(base);
        let timeout = std::time::Duration::from_millis(1_500);

        // 1) llama.cpp `/props` (실제 구동 중인 슬롯의 `n_ctx`) — 2) 와 함께 보낸다(plan2 P2-30).
        let props_url = format!("{origin}/props");
        let models_url = format!("{base}/models");
        let mut models_req = self.client.get(&models_url).timeout(timeout);
        if let Some(k) = self.settings.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            models_req = models_req.bearer_auth(k);
        }
        let (props, models) = tokio::join!(self.client.get(&props_url).timeout(timeout).send(), models_req.send());
        if let Ok(resp) = props {
            if resp.status().is_success() {
                if let Ok(v) = crate::http_pool::read_bounded_json(resp, crate::http_pool::JSON_BODY_MAX_BYTES).await {
                    let n_ctx = v["default_generation_settings"]["n_ctx"]
                        .as_u64()
                        .or_else(|| v["n_ctx"].as_u64());
                    if let Some(n) = n_ctx {
                        if (2_048..=2_000_000).contains(&n) {
                            return Some(n as u32);
                        }
                    }
                }
            }
        }

        // 2) OpenAI 호환 `/models` 메타데이터 (`context_length`, `max_model_len`, `context_window`, `n_ctx`)
        if let Ok(resp) = models {
            if resp.status().is_success() {
                if let Ok(v) = crate::http_pool::read_bounded_json(resp, crate::http_pool::JSON_BODY_MAX_BYTES).await {
                    if let Some(arr) = v["data"].as_array() {
                        let target = self.settings.model.trim().to_ascii_lowercase();
                        let picked = arr
                            .iter()
                            .find(|m| {
                                !target.is_empty()
                                    && m["id"]
                                        .as_str()
                                        .map(|s| s.eq_ignore_ascii_case(&target))
                                        .unwrap_or(false)
                            })
                            .or_else(|| arr.first());
                        if let Some(m) = picked {
                            let cand = m["context_length"]
                                .as_u64()
                                .or_else(|| m["max_model_len"].as_u64())
                                .or_else(|| m["context_window"].as_u64())
                                .or_else(|| m["n_ctx"].as_u64())
                                .or_else(|| m["meta"]["n_ctx_train"].as_u64());
                            if let Some(n) = cand {
                                if (2_048..=2_000_000).contains(&n) {
                                    return Some(n as u32);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    async fn get(&self, url: &str) -> anyhow::Result<reqwest::Response> {
        let timeout_ms = metadata_timeout_ms(self.settings.request_timeout_ms);
        self.get_with_timeout(url, timeout_ms).await
    }

    async fn get_with_timeout(&self, url: &str, timeout_ms: u64) -> anyhow::Result<reqwest::Response> {
        let timeout = std::time::Duration::from_millis(timeout_ms);
        let mut req = self.client.get(url).timeout(timeout);
        if let Some(k) = self
            .settings
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            match self.settings.engine {
                EngineId::OpenaiCompat => {
                    req = req.bearer_auth(k);
                }
                EngineId::Anthropic => {
                    req = req
                        .bearer_auth(k)
                        .header("x-api-key", k)
                        .header("anthropic-version", "2023-06-01");
                }
            }
        }
        // 시간 초과는 "error sending request" 가 아니라 시간 초과라고 말한다 (원인이 다르다).
        req.send().await.map_err(|e| {
            if e.is_timeout() && !e.is_connect() {
                anyhow::anyhow!(
                    "timed out after {}s waiting for {url} (the server accepted the connection but did not answer)",
                    timeout_ms / 1_000
                )
            } else {
                send_error(e)
            }
        })
    }

    /// 한 턴 — 스트림을 모아서 결과로 (호출자 3곳의 시그니처는 그대로).
    pub async fn chat(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> anyhow::Result<Turn> {
        self.chat_stream(messages, tools, cancel, None).await
    }

    /// 한 턴 + 조각 실시간 전달 (L-03). `tx` 가 없으면 기존처럼 모아서만 돌려준다.
    pub async fn chat_stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &tokio::sync::watch::Receiver<bool>,
        tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
    ) -> anyhow::Result<Turn> {
        if self.is_stub() {
            return self.stub_chat(messages, tools, tx).await;
        }
        match self.settings.engine {
            EngineId::OpenaiCompat => self.openai_chat(messages, tools, cancel, tx).await,
            EngineId::Anthropic => self.anthropic_chat(messages, tools, cancel, tx).await,
        }
    }

    /// 생성 파라미터 (L-14) — **값이 있는 것만** 본문에 실린다 (원본 `isFiniteNumber` 규칙).
    /// Anthropic 은 thinking budget 을 max_tokens 에서 빼고 만들고(원본
    /// `ANTHROPIC_MIN_THINKING_BUDGET` · 답 예비용), 그 자리가 없으면 꺼진다.
    fn apply_generation_params(&self, body: &mut Value, anthropic: bool) {
        if !anthropic {
            if let Some(v) = self.settings.top_p {
                body["top_p"] = json!(v);
            }
            if let Some(v) = self.settings.top_k {
                body["top_k"] = json!(v);
            }
        }
        let think_enabled = self.settings.raw_bool("hooks.thinkMode.enabled", true);
        if anthropic {
            self.apply_anthropic_params(body, think_enabled);
        } else if think_enabled {
            // 사용자 지정(44차): 자동 → high, 최고 → xhigh, 미설정 → 끔. 템플릿이 `xhigh|high|low|off`
            // 만 받는 모델이 있다.
            let level = match self.settings.think.as_str() {
                "" => None,
                "auto" => Some("high"),
                "max" | "xhigh" => Some("xhigh"),
                _ => self.think_level(),
            };
            match level {
                Some(level) => body["reasoning_effort"] = json!(level),
                None if self.omit_thinking_off.get() => {}
                None => disable_thinking(body),
            }
        }
        // `reasoning_effort` 는 OpenAI 호환 요청의 필드다 — Anthropic `/v1/messages` 는 모르는 필드를 400 으로 거절한다 (plan/41 Q-14).
        if !anthropic {
            if let Some(v) = &self.settings.reasoning_effort {
                body["reasoning_effort"] = json!(v);
            }
        }
        // 이 모델이 거부한 값은 `low` 로, `low` 도 거부했으면 끔으로 바꿔 보낸다.
        while let Some(sent) = body["reasoning_effort"].as_str().map(str::to_string) {
            if !self.effort_rejected.borrow().iter().any(|(m, v)| m == &self.settings.model && v == &sent) {
                break;
            }
            match fallback_effort(&sent) {
                Some("none") => disable_thinking(body),
                Some(next) => body["reasoning_effort"] = json!(next),
                // 끄기 값까지 거부하면 필드만 뺀다.
                None => {
                    if let Some(fields) = body.as_object_mut() {
                        fields.remove("reasoning_effort");
                    }
                }
            }
        }
        if !anthropic {
            // qwen-code 비교조사(2026-12-05, plan/03 §3.3 2번) — 세션 전체에서 안정적인
            // 식별자(API 키를 그대로 노출하지 않는 해시, `echo_scope`)를 OpenAI 호환
            // `prompt_cache_key`로 보낸다(vLLM 등이 같은 키를 같은 워커로 라우팅해 KV-캐시
            // 적중률을 높이는 데 쓴다). 로컬 서버(llama.cpp)용 `cache_prompt: true`도 함께
            // 보낸다 — 둘 다 모르는 서버는 보통 무시한다.
            let prompt_cache_key = self.echo_scope();
            if !prompt_cache_key.is_empty() {
                body["prompt_cache_key"] = json!(prompt_cache_key);
            }
            if self.settings.raw_bool("runtime.promptCache", true) {
                body["cache_prompt"] = json!(true);
            }
        }
    }

    /// CTX-01 · CTX-10: `/v1/messages` 의 사고·샘플링 인자는 모델 세대마다 받는 모양이 다르다.
    fn apply_anthropic_params(&self, body: &mut Value, think_enabled: bool) {
        let generation = anthropic_generation(&self.settings.model);
        // T8: "off" 를 고른 때만 끈다(빈 값 · thinkMode 꺼짐은 지금 요청 그대로). 끄는 방법은 모델마다 다르다.
        if think_enabled && self.settings.think == "off" && !self.omit_thinking_off.get() {
            match thinking_off(&self.settings.model) {
                ThinkingOff::Disabled => body["thinking"] = json!({ "type": "disabled" }),
                ThinkingOff::LowEffort => body["output_config"] = json!({ "effort": "low" }),
                ThinkingOff::Omit => {}
            }
        }
        let level = if think_enabled { self.think_level() } else { None };
        let max_room = self.settings.max_tokens.saturating_sub(4096);
        match level {
            Some(level) if generation != AnthropicGeneration::Budget => {
                body["thinking"] = json!({ "type": "adaptive" });
                // 4.7 부터는 기본이 사고 생략이라, 화면에 사고를 보이려면 요약을 청해야 한다.
                if generation == AnthropicGeneration::Adaptive {
                    body["thinking"]["display"] = json!("summarized");
                }
                // T7: 사용자 규칙 — 자동 → high, 최고 → xhigh. 4.6 은 xhigh 를 받지 않아 high.
                let effort = match self.settings.think.as_str() {
                    "auto" => "high",
                    "max" | "xhigh" if generation == AnthropicGeneration::Adaptive => "xhigh",
                    _ => level,
                };
                body["output_config"] = json!({ "effort": effort });
                return;
            }
            Some(level) if max_room >= 1024 => {
                let configured_budget = match level {
                    "high" => self.settings.raw_u64("hooks.thinkMode.highBudget", max_room as u64),
                    "low" => self.settings.raw_u64("hooks.thinkMode.minimalBudget", max_room as u64),
                    _ => self.settings.raw_u64("hooks.thinkMode.mediumBudget", max_room as u64),
                } as u32;
                let budget = configured_budget.min(max_room).max(1024);
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
                // 원본: extended thinking 은 temperature 1 고정.
                body["temperature"] = json!(1);
                return;
            }
            _ => {}
        }
        let s = &self.settings;
        apply_anthropic_sampling(body, &s.model, s.temperature, s.top_p, s.top_k);
    }

    /// CTX-01: 지금 도구 왕복(마지막 실제 사용자 메시지 뒤)의 assistant 메시지에 받은 사고 블록을 원래 자리로 돌려놓는다.
    /// 앞선 왕복의 사고는 보내지 않는다 — 그 사이에 이력이 줄어도 거절되지 않게.
    fn replay_thinking(&self, messages: &mut [Value]) {
        let memory = self.thinking_blocks.borrow();
        if memory.is_empty() {
            return;
        }
        let start = messages
            .iter()
            .rposition(|m| m["role"] == "user" && !has_tool_result(m))
            .map_or(0, |i| i + 1);
        for message in messages[start..].iter_mut().filter(|m| m["role"] == "assistant") {
            let Some(blocks) = message["content"].as_array() else { continue };
            let merged = memory.iter().find_map(|(id, raw)| {
                blocks.iter().any(|b| b["type"] == "tool_use" && b["id"] == id.as_str()).then(|| merge_thinking(blocks, raw)).flatten()
            });
            if let Some(merged) = merged {
                message["content"] = Value::Array(merged);
            }
        }
    }

    /// Think 설정 → reasoning 레벨. 빈 칸 · `off` = 꺼짐 (원본 `thinkingLevel`).
    fn think_level(&self) -> Option<&'static str> {
        match self.settings.think.as_str() {
            "" | "off" => None,
            "max" | "xhigh" => Some("high"),
            "on" | "think" => Some("medium"),
            "low" => Some("low"),
            "high" => Some("high"),
            _ => Some("medium"),
        }
    }

    // ---------------------------------------------------------------- openai-compat

    async fn openai_chat(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &tokio::sync::watch::Receiver<bool>,
        tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
    ) -> anyhow::Result<Turn> {
        let url = format!(
            "{}/chat/completions",
            self.settings.base_url.trim_end_matches('/')
        );
        let original = messages;
        let messages = expand_vision_messages(&single_leading_system(messages), &self.settings.base_url, &self.settings.raw["visionInput"], false);
        // plan_skydive P0: 도구가 낸 스크린샷 표지 → 이미지 블록 (표지가 없으면 그대로).
        let messages = maybe_expand_desktop_images(messages, &self.settings.base_url, &self.settings.raw["visionInput"], false);
        // 원본 `toOpenAiMessages(request.messages, echoReasoning ? { reasoningFor } : undefined)` —
        // 이 (origin, 모델) 이 `strict-reasoning-echo` 로 기록됐을 때만 assistant 메시지에
        // `reasoning_content` 를 싣는다. 실을 사고가 없으면 본문은 종전과 바이트 동일하다.
        let messages: Vec<Value> = if self.echo_scope_known().is_some() {
            messages
                .iter()
                .map(|m| {
                    let Some(calls) = m["tool_calls"].as_array() else {
                        return m.clone();
                    };
                    let Some(text) = calls
                        .iter()
                        .find_map(|c| self.reasoning_for(c["id"].as_str().unwrap_or("")))
                    else {
                        return m.clone();
                    };
                    let mut m = m.clone();
                    m["reasoning_content"] = json!(text);
                    m
                })
                .collect()
        } else {
            messages
        };
        let mut body = json!({
            "model": self.settings.model,
            "messages": messages,
            "stream": true,
            // 스트리밍에서도 마지막 조각에 `usage` 를 받는다 (OpenAI 표준 필드).
            "stream_options": { "include_usage": true },
            "temperature": self.settings.temperature,
        });
        if self.settings.max_tokens_explicit || self.settings.max_tokens != 8192 {
            body["max_tokens"] = json!(self.settings.max_tokens);
        }
        self.apply_generation_params(&mut body, false);
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let plain = self.plain_response.get();
        if plain {
            body["stream"] = json!(false);
            if let Some(fields) = body.as_object_mut() {
                fields.remove("stream_options");
            }
        }
        let mut req = self.client.post(&url).json(&body);
        if self.fresh_connection.get() {
            req = req.header(reqwest::header::CONNECTION, "close");
        }
        if let Some(k) = self
            .settings
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            req = req.bearer_auth(k);
        }
        // SH-02(코드감사 2026-12-01) + BUG-001(13차 QA): 헤더/응답 대기 중 취소와 경쟁시키되,
        // `wait_cancelled`로 `borrow_and_update()` 후 `*v == true`만 취급해 `--daemon` 2번째 턴
        // `cancel_tx.send(false)`로 인한 가짜 중단을 막는다.
        if *cancel.borrow() {
            anyhow::bail!("cancelled before the request was sent");
        }
        let first_token_ms = first_token_timeout_ms(&self.settings);
        let first_token_limit = (first_token_ms > 0).then(|| std::time::Duration::from_millis(first_token_ms.max(1_000)));
        let sent_at = tokio::time::Instant::now();
        // plan/45 F-07: 스트리밍 없는 답은 생성이 끝나야 헤더가 온다 — 첫 토큰 한도가 아니라 응답 전체 상한까지.
        let header_limit = first_token_limit
            .map(|d| if plain { d.max(std::time::Duration::from_millis(stream_max_lifetime_ms(&self.settings))) } else { d });
        let resp = match header_limit {
            Some(limit) => {
                let send_fut = req.send();
                tokio::pin!(send_fut);
                let overall = tokio::time::sleep(limit);
                tokio::pin!(overall);
                let grace = RESPONSE_NOTICE_GRACE.min(limit);
                let notice_timer = tokio::time::sleep(grace);
                tokio::pin!(notice_timer);
                // grace == limit(아주 짧은 --timeout)면 알리는 순간이 곧 타임아웃이라 알림 없이 넘어간다.
                let mut noticed = grace >= limit;
                let display_limit = self
                    .external_deadline
                    .get()
                    .map(|d| limit.min(d.saturating_duration_since(tokio::time::Instant::now())))
                    .unwrap_or(limit);
                let got: anyhow::Result<reqwest::Response> = loop {
                    tokio::select! {
                        r = &mut send_fut => break r.map_err(send_error),
                        _ = &mut overall => break Err(anyhow::anyhow!("first token timeout after {}ms ({NO_RESPONSE_HEADERS})", limit.as_millis())),
                        _ = &mut notice_timer, if !noticed => {
                            noticed = true;
                            note_waiting_for_first_response(display_limit, self.retry_after_silence.get());
                        }
                        _ = wait_cancelled(cancel) => break Err(anyhow::anyhow!("cancelled while waiting for the response")),
                    }
                };
                got?
            }
            None => tokio::select! {
                r = req.send() => r.map_err(send_error)?,
                _ = wait_cancelled(cancel) => anyhow::bail!("cancelled while waiting for the response"),
            },
        };
        if !resp.status().is_success() {
            let status = resp.status();
            let retry_after = retry_after_secs(&resp); let hints = retry_hint_tags(status.as_u16(), resp.headers());
            let text = self.without_key(read_error_body(resp, cancel, self.settings.request_timeout_ms).await);
            // 원본 규칙 (F-15): 서버가 400 으로 도구 호출 턴의 사고 재전송을 요구하면
            // 그 모델을 기억한다 — 이 run 에서 같은 400 을 한 번 더 받지 않는다.
            if status.as_u16() == 400
                && !self.echo_required.get()
                && (!self.reasoning_memory.borrow().is_empty() || !self.persisted_echo.borrow().is_empty())
                && text.to_lowercase().contains("reasoning")
            {
                self.echo_required.set(true);
            }
            // 대화 템플릿마다 받는 추론 강도가 다르다(`medium` 을 거부하는 서버에서 "사고: 자동"의 모든
            // 요청이 500 이었다, 44차 QA). 거부하면 그 값 없이 한 번 다시 보낸다.
            if let Some(sent) = body["reasoning_effort"].as_str() {
                if rejects_reasoning_effort(status.as_u16(), &text) {
                    self.effort_rejected.borrow_mut().push((self.settings.model.clone(), sent.to_string()));
                    let (ko, en) = match fallback_effort(sent) {
                        Some("none") => ("사고를 끄고", "with thinking off"),
                        Some(_) => ("'low' 로", "with 'low'"),
                        None => ("추론 강도 없이", "without it"),
                    };
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            &format!("connect-engine: 이 서버는 '{sent}' 추론 강도를 받지 않습니다 — {ko} 다시 보냅니다."),
                            &format!("connect-engine: this server rejects reasoning effort '{sent}' — retrying {en}."),
                        )
                    );
                    return Box::pin(self.openai_chat(original, tools, cancel, tx)).await;
                }
            }
            anyhow::bail!("{}{}{hints}", format_provider_http_error(status, &text, retry_after), self.key_hint(status));
        }
        type BodyStream = std::pin::Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Vec<u8>>> + Send>>;
        // 서버가 `stream: false` 를 무시하고 SSE 를 보내면 그대로 스트림으로 읽는다.
        let is_json = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("json"));
        let stream: BodyStream = if plain && is_json {
            // 스트리밍 없이 받은 답은 같은 해석기를 타도록 SSE 한 덩어리로 바꾼다.
            // 헤더 뒤에 본문이 멈추면 끝없이 기다리지 않는다 — 본문은 생성이 끝난 뒤라 청크 유휴 한도면 된다.
            let body_limit = std::time::Duration::from_millis(stream_idle_timeout_ms(&self.settings));
            let value = tokio::select! {
                v = tokio::time::timeout(body_limit, crate::http_pool::read_bounded_json(resp, crate::http_pool::JSON_BODY_MAX_BYTES)) => v
                    .map_err(|_| anyhow::anyhow!("provider response body timeout after {}ms", body_limit.as_millis()))?
                    .map_err(|e| anyhow::anyhow!("provider response: {e}"))?,
                _ = wait_cancelled(cancel) => anyhow::bail!("cancelled while waiting for the response"),
            };
            Box::pin(futures_util::stream::once(async move { Ok(sse_from_plain_response(&value).into_bytes()) }))
        } else {
            Box::pin(resp.bytes_stream().map(|r| r.map(|b| b.to_vec()).map_err(anyhow::Error::from)))
        };
        let mut reader = SseLineReader::new(stream);
        let mut text = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        // plan/05 §3.1: 조각 인자를 별도 `Vec<String>` 에 O(N) 직접 누적하고 끝에서 1회 파싱한다.
        let mut raw_tool_args: Vec<String> = Vec::new();
        // M-6: `ToolCallReady` 를 이미 보낸 index · 스키마(처음 필요할 때 1회 생성).
        let mut ready_sent: Vec<bool> = Vec::new();
        let mut ready_schemas: Option<std::collections::HashMap<String, Value>> = None;
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut cached_input_tokens = 0u64;
        // 원본 `attemptReasoning` — 이 시도의 사고. 실패한 시도의 사고는 다음 시도로 넘어가지 않는다.
        let mut reasoning = String::new();
        let mut reasoning_chars: usize = 0;
        let mut saw_done = false;
        let mut saw_finish_reason = false;
        let mut finish_reason: Option<String> = None;
        let mut malformed_data_lines = 0usize;
        let mut served_model: Option<String> = None;
        // 줄 사이 대기 한도 — 첫 토큰 전에는 프롬프트 크기에 맞추고, 그 뒤에는 `runtime.streamIdleTimeoutMs`.
        // 스트리밍 없는 답은 통째로 받은 뒤라 첫 토큰 한도를 다시 재지 않는다.
        let mut wait = StreamWait::new(&self.settings, first_token_limit.filter(|_| !plain), sent_at, &body);
        let server = crate::http_pool::server_key(&self.settings.base_url);
        // SSE 를 **바이트 스트림**으로 읽는다 (L-03) — 줄이 오면 즉시 처리하고
        // 텍스트 조각은 렌더러로 바로 넘긴다.
        loop {
            if *cancel.borrow() {
                break;
            }
            let (limit, cap) = wait.next()?;
            let wait_started = std::time::Instant::now();
            let next = tokio::select! {
                r = tokio::time::timeout(limit, reader.next_line()) => {
                    wait.waited += wait_started.elapsed();
                    r.map_err(|_| wait.error(cap))??
                }
                _ = wait_cancelled(cancel) => break,
            };
            let Some(line) = next else {
                break;
            };
            let line = line.trim();
            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if wait.first.is_none() {
                crate::http_pool::note_stream_data(&server);
            }
            if data == "[DONE]" {
                saw_done = true;
                break;
            }
            let v: Value = match serde_json::from_str(data) {
                Ok(v) => v,
                Err(_) => {
                    malformed_data_lines += 1;
                    continue;
                }
            };
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                let err_msg = err["message"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| err.to_string());
                anyhow::bail!("provider stream error: {}", truncate(&err_msg, 400));
            }
            if served_model.is_none() {
                if let Some(m) = v["model"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    served_model = Some(m.to_string());
                }
            }
            if let Some(choices) = v["choices"].as_array() {
                if let Some(c) = choices.first() {
                    if let Some(reason) = c["finish_reason"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        saw_finish_reason = true;
                        finish_reason = Some(reason.to_string());
                    }
                    if let Some(delta) = c["delta"]["content"].as_str() {
                        if !delta.is_empty() {
                            wait.got_token();
                            text.push_str(delta);
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamEvent::TextDelta(delta.to_string()));
                            }
                        }
                    }
                    if let Some(r) = c["delta"]["reasoning_content"].as_str() {
                        if !r.is_empty() {
                            wait.got_token();
                            if reasoning_chars < crate::reasoning_echo::ECHO_MAX_TEXT_CHARS {
                                reasoning.push_str(r);
                                reasoning_chars += r.chars().count();
                            }
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamEvent::ReasoningDelta(r.to_string()));
                            }
                        }
                    }
                    if let Some(tc) = c["delta"]["tool_calls"].as_array() {
                        if !tc.is_empty() {
                            wait.got_token();
                        }
                        for t in tc {
                            let id = t["id"].as_str().unwrap_or("").to_string();
                            let name = t["function"]["name"]
                                .as_str()
                                .unwrap_or("")
                                .to_string();
                            let args = t["function"]["arguments"]
                                .as_str()
                                .unwrap_or("");
                            // index 기준 조각 누적 (L-02 + plan/05 §3.1 O(N) 버퍼).
                            let raw_index = t["index"].as_u64().unwrap_or(0);
                            if raw_index >= MAX_STREAM_TOOL_CALLS as u64 {
                                anyhow::bail!(
                                    "tool call index {raw_index} exceeds stream limit ({MAX_STREAM_TOOL_CALLS})"
                                );
                            }
                            let index = raw_index as usize;
                            // M-6: 새 index 가 처음 오면 그 앞 호출들의 인자는 다 모였다.
                            if index >= tool_calls.len() {
                                for j in 0..tool_calls.len() {
                                    send_ready_tool_call(
                                        tx,
                                        j,
                                        &tool_calls,
                                        &raw_tool_args,
                                        &mut ready_sent,
                                        &mut ready_schemas,
                                        tools,
                                    );
                                }
                            }
                            while tool_calls.len() <= index {
                                tool_calls.push(ToolCall {
                                    id: String::new(),
                                    name: String::new(),
                                    input: json!({}),
                                });
                                raw_tool_args.push(String::new());
                            }
                            if !id.is_empty() {
                                tool_calls[index].id = id;
                            }
                            if !name.is_empty() {
                                tool_calls[index].name = name;
                            }
                            if !args.is_empty() {
                                raw_tool_args[index].push_str(args);
                            }
                        }
                    }
                }
            }
            // 토큰 수 — 표준 `usage` 가 있으면 그것을, 없으면 llama.cpp 의 `timings` 를 쓴다
            // (QA BUG-014: 스트리밍에서 `usage` 를 안 주는 서버는 게이지가 늘 0% 였다).
            // `Map` 은 없는 키를 `[]` 로 읽으면 패닉하므로 `Value` 색인으로 읽는다.
            if v["usage"].is_object() {
                let u = &v["usage"];
                input_tokens = u["prompt_tokens"].as_u64().unwrap_or(input_tokens);
                output_tokens = u["completion_tokens"].as_u64().unwrap_or(output_tokens);
                // qwen-code 비교조사(2026-12-05, plan/03 §3.3): OpenAI 호환 서버의 프롬프트 캐시
                // 적중 토큰 수(`prompt_tokens_details.cached_tokens`) — 계측 누락이었다.
                cached_input_tokens = u["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(cached_input_tokens);
            } else if v["timings"].is_object() {
                let t = &v["timings"];
                let cache_n = t["cache_n"].as_u64().unwrap_or(0);
                let prompt = t["prompt_n"].as_u64().unwrap_or(0) + cache_n;
                if prompt > 0 {
                    input_tokens = prompt;
                }
                output_tokens = t["predicted_n"].as_u64().unwrap_or(output_tokens);
                // llama.cpp 의 `cache_n` — 이번 요청에서 KV-캐시로 재사용된 프롬프트 토큰 수.
                cached_input_tokens = cache_n;
            }
        }
        if !*cancel.borrow() && !saw_done && !saw_finish_reason {
            if malformed_data_lines > 0 {
                anyhow::bail!("provider stream truncated: malformed SSE JSON chunk before stream end");
            }
            anyhow::bail!("provider stream truncated: connection closed before [DONE] or finish_reason");
        }
        if *cancel.borrow() {
            // 사용자 중지로 스트림 도중 빠져나왔으면 반쪽짜리 JSON 인자를 파싱하지 않고 비운다.
            tool_calls.clear();
        } else {
            // 조각 누적된 raw_tool_args 를 최종 JSON 으로 1회 파싱 (L-02 + plan/05 §3.1).
            for (tc, raw_args) in tool_calls.iter_mut().zip(raw_tool_args.iter()) {
                if raw_args.is_empty() {
                    continue;
                }
                if raw_args.trim().is_empty() {
                    tc.input = json!({});
                } else {
                    tc.input = serde_json::from_str(raw_args).map_err(|e| {
                        anyhow::anyhow!(
                            "provider stream truncated: invalid tool call arguments JSON for '{}': {e}",
                            tc.name
                        )
                    })?;
                }
            }
        }
        // CTX-06: 사고를 id 로 묶기 전에 빈 id 를 채운다.
        fill_missing_call_ids(&mut tool_calls);
        // 원본 `rememberToolTurnReasoning` — 한 시도의 병렬 도구 호출은 **모두** 같은 사고에
        // 매핑된다 (리뷰 L-1): 첫 호출에만 붙이고 비우면 둘째부터 사고 없이 나가
        // 그것을 요구하는 서버가 400 을 낸다. 상한 64 (원본 `MAX_ECHO_REASONING_TURNS`).
        if !reasoning.is_empty() {
            for tc in &tool_calls {
                let mut memory = self.reasoning_memory.borrow_mut();
                memory.push((tc.id.clone(), reasoning.clone()));
                if memory.len() > 64 {
                    memory.remove(0);
                }
            }
        }
        Ok(self.normalize_turn(
            Turn {
                text,
                input_tokens,
                output_tokens,
                cached_input_tokens,
                cache_creation_input_tokens: 0,
                tool_calls,
                served_model,
                finish_reason,
            },
            tools,
        ))
    }

    // ---------------------------------------------------------------- anthropic

    async fn anthropic_chat(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &tokio::sync::watch::Receiver<bool>,
        tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
    ) -> anyhow::Result<Turn> {
        match self.anthropic_request(messages, tools, cancel, tx, true).await {
            // CTX-01: 이력이 고쳐졌거나(압축·그림 정리) 사고 블록 없이 이어받은 왕복은 거절된다 — 블록 없이 한 번 더 보낸다.
            // 거절은 본문을 받기 전이라 화면에 중복이 없다.
            Err(e) if e.downcast_ref::<ThinkingRejected>().is_some() => {
                self.thinking_blocks.borrow_mut().clear();
                self.anthropic_request(messages, tools, cancel, tx, false).await
            }
            other => other,
        }
    }

    async fn anthropic_request(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &tokio::sync::watch::Receiver<bool>,
        tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
        replay: bool,
    ) -> anyhow::Result<Turn> {
        let url = format!(
            "{}/messages",
            self.settings.base_url.trim_end_matches('/')
        );
        let vision_messages = expand_vision_messages(messages, &self.settings.base_url, &self.settings.raw["visionInput"], true);
        // plan_skydive P0: 도구가 낸 스크린샷 표지 → 이미지 블록 (표지가 없으면 그대로).
        let vision_messages = maybe_expand_desktop_images(vision_messages, &self.settings.base_url, &self.settings.raw["visionInput"], true);
        let (system_text, mut anthropic_messages, mut anthropic_tools) =
            build_anthropic_payload(&vision_messages, tools);
        if replay {
            self.replay_thinking(&mut anthropic_messages);
        }
        let in_tool_loop = anthropic_messages.last().is_some_and(has_tool_result);
        let prompt_cache_on = self.settings.raw_bool("anthropic.promptCache.enabled", false);
        let cc = if prompt_cache_on {
            let ttl = self.settings.raw_str("anthropic.promptCache.ttl").unwrap_or("5m");
            let mut cc = json!({ "type": "ephemeral" });
            if ttl == "1h" {
                cc["ttl"] = json!("1h");
            }
            Some(cc)
        } else {
            None
        };
        apply_prompt_cache_anchors(&mut anthropic_tools, &mut anthropic_messages, cc.as_ref());
        let mut body = json!({
            "model": self.settings.model,
            "messages": anthropic_messages,
            "max_tokens": self.settings.max_tokens,
            "stream": true,
        });
        self.apply_generation_params(&mut body, true);
        // 구형 모델은 사고를 켠 채로는 사고 블록 없는 도구 왕복을 받지 않는다.
        if !replay && in_tool_loop && body["thinking"]["type"] == "enabled" {
            if let Some(fields) = body.as_object_mut() {
                fields.remove("thinking");
                fields.remove("temperature");
            }
        }
        if !anthropic_tools.is_empty() {
            body["tools"] = json!(anthropic_tools);
        }
        if let Some(sys) = system_text {
            if let Some(ref cc) = cc {
                body["system"] = json!([{ "type": "text", "text": sys, "cache_control": cc }]);
            } else {
                body["system"] = json!(sys);
            }
        }
        let mut req = self
            .client
            .post(&url)
            .json(&body)
            .header("x-api-key", self.settings.api_key.as_deref().unwrap_or(""))
            .header("anthropic-version", "2023-06-01");
        if self.fresh_connection.get() {
            req = req.header(reqwest::header::CONNECTION, "close");
        }
        if prompt_cache_on {
            req = req.header("anthropic-beta", "prompt-caching-2024-07-31");
        }
        let _ = &mut req;
        // SH-02(코드감사 2026-12-01) + BUG-001(13차 QA): `openai_chat`과 같은 가짜 중단 방지 + firstTokenTimeoutMs 적용.
        if *cancel.borrow() {
            anyhow::bail!("cancelled before the request was sent");
        }
        let first_token_ms = first_token_timeout_ms(&self.settings);
        let first_token_limit = (first_token_ms > 0).then(|| std::time::Duration::from_millis(first_token_ms.max(1_000)));
        let sent_at = tokio::time::Instant::now();
        let header_limit = first_token_limit;
        let resp = match header_limit {
            Some(limit) => {
                let send_fut = req.send();
                tokio::pin!(send_fut);
                let overall = tokio::time::sleep(limit);
                tokio::pin!(overall);
                let grace = RESPONSE_NOTICE_GRACE.min(limit);
                let notice_timer = tokio::time::sleep(grace);
                tokio::pin!(notice_timer);
                // grace == limit(아주 짧은 --timeout)면 알리는 순간이 곧 타임아웃이라 알림 없이 넘어간다.
                let mut noticed = grace >= limit;
                let display_limit = self
                    .external_deadline
                    .get()
                    .map(|d| limit.min(d.saturating_duration_since(tokio::time::Instant::now())))
                    .unwrap_or(limit);
                let got: anyhow::Result<reqwest::Response> = loop {
                    tokio::select! {
                        r = &mut send_fut => break r.map_err(send_error),
                        _ = &mut overall => break Err(anyhow::anyhow!("first token timeout after {}ms ({NO_RESPONSE_HEADERS})", limit.as_millis())),
                        _ = &mut notice_timer, if !noticed => {
                            noticed = true;
                            note_waiting_for_first_response(display_limit, self.retry_after_silence.get());
                        }
                        _ = wait_cancelled(cancel) => break Err(anyhow::anyhow!("cancelled while waiting for the response")),
                    }
                };
                got?
            }
            None => tokio::select! {
                r = req.send() => r.map_err(send_error)?,
                _ = wait_cancelled(cancel) => anyhow::bail!("cancelled while waiting for the response"),
            },
        };
        if !resp.status().is_success() {
            let status = resp.status();
            let retry_after = retry_after_secs(&resp); let hints = retry_hint_tags(status.as_u16(), resp.headers());
            let text = self.without_key(read_error_body(resp, cancel, self.settings.request_timeout_ms).await);
            let message = format!("{}{}{hints}", format_provider_http_error(status, &text, retry_after), self.key_hint(status));
            let lower = text.to_ascii_lowercase();
            if replay && status.as_u16() == 400 && (lower.contains("thinking") || lower.contains("signature")) {
                return Err(anyhow::Error::new(ThinkingRejected(message)));
            }
            anyhow::bail!("{message}");
        }
        let mut reader = SseLineReader::new(
            resp.bytes_stream()
                .map(|r| r.map_err(anyhow::Error::from)),
        );
        let mut text = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut raw_tool_args: Vec<String> = Vec::new();
        // CTX-01: 받은 내용 블록을 순서대로 모은다.
        let mut blocks: Vec<Value> = Vec::new();
        // M-6: 지금 열려 있는 `tool_use` 블록의 tool_calls 위치 — `content_block_stop` 에서 확정.
        let mut open_tool_block: Option<usize> = None;
        let mut ready_sent: Vec<bool> = Vec::new();
        let mut ready_schemas: Option<std::collections::HashMap<String, Value>> = None;
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut cached_input_tokens = 0u64;
        let mut cache_creation_input_tokens = 0u64;
        let mut saw_message_stop = false;
        let mut saw_stop_reason = false;
        let mut finish_reason: Option<String> = None;
        let mut malformed_data_lines = 0usize;
        let mut served_model: Option<String> = None;
        let mut wait = StreamWait::new(&self.settings, first_token_limit, sent_at, &body);
        loop {
            if *cancel.borrow() {
                break;
            }
            let (limit, cap) = wait.next()?;
            let wait_started = std::time::Instant::now();
            let next = tokio::select! {
                r = tokio::time::timeout(limit, reader.next_line()) => {
                    wait.waited += wait_started.elapsed();
                    r.map_err(|_| wait.error(cap))??
                }
                _ = wait_cancelled(cancel) => break,
            };
            let Some(line) = next else {
                break;
            };
            let line = line.trim();
            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data.is_empty() {
                continue;
            }
            let v: Value = match serde_json::from_str(data) {
                Ok(v) => v,
                Err(_) => {
                    malformed_data_lines += 1;
                    continue;
                }
            };
            match v["type"].as_str() {
                Some("content_block_delta") => {
                    if let Some(block) = blocks.last_mut() {
                        for (from, to) in [("text", "text"), ("thinking", "thinking"), ("signature", "signature")] {
                            if let Some(piece) = v["delta"][from].as_str() {
                                let joined = format!("{}{piece}", block[to].as_str().unwrap_or(""));
                                block[to] = json!(joined);
                            }
                        }
                    }
                    if v["delta"]["signature"].is_string() {
                        wait.got_token();
                    }
                    if let Some(t) = v["delta"]["text"].as_str() {
                        if !t.is_empty() {
                            wait.got_token();
                            text.push_str(t);
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamEvent::TextDelta(t.to_string()));
                            }
                        }
                    }
                    if let Some(r) = v["delta"]["thinking"].as_str() {
                        if !r.is_empty() {
                            wait.got_token();
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamEvent::ReasoningDelta(r.to_string()));
                            }
                        }
                    }
                    if let Some(p) = v["delta"]["partial_json"].as_str() {
                        if !p.is_empty() {
                            wait.got_token();
                            if let Some(buf) = raw_tool_args.last_mut() {
                                buf.push_str(p);
                            }
                        }
                    }
                }
                Some("content_block_start") => {
                    blocks.push(v["content_block"].clone());
                    if v["content_block"]["type"] == "tool_use" {
                        tool_calls.push(ToolCall {
                            id: v["content_block"]["id"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            name: v["content_block"]["name"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            input: json!({}),
                        });
                        raw_tool_args.push(String::new());
                        open_tool_block = Some(tool_calls.len() - 1);
                    } else {
                        open_tool_block = None;
                    }
                }
                Some("content_block_stop") => {
                    if let Some(index) = open_tool_block.take() {
                        send_ready_tool_call(
                            tx,
                            index,
                            &tool_calls,
                            &raw_tool_args,
                            &mut ready_sent,
                            &mut ready_schemas,
                            tools,
                        );
                    }
                }
                Some("message_delta") => {
                    if let Some(reason) = v["delta"]["stop_reason"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        saw_stop_reason = true;
                        finish_reason = Some(reason.to_string());
                    }
                    // 이 이벤트에 usage 가 없으면 앞에서 받은 값을 지우지 않는다 (plan/41 Q-14).
                    if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                        output_tokens = n;
                    }
                }
                Some("message_start") => {
                    if served_model.is_none() {
                        if let Some(m) = v["message"]["model"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            served_model = Some(m.to_string());
                        }
                    }
                    input_tokens = v["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0);
                    // qwen-code 비교조사(2026-12-05, plan/03 §3.3): 프롬프트 캐시 적중 토큰
                    // 계측 누락 — 캐시가 켜져 있어도 효과를 수치로 확인할 길이 없었다.
                    cached_input_tokens = v["message"]["usage"]["cache_read_input_tokens"]
                        .as_u64()
                        .unwrap_or(0);
                    cache_creation_input_tokens = v["message"]["usage"]["cache_creation_input_tokens"]
                        .as_u64()
                        .unwrap_or(0);
                }
                Some("message_stop") => {
                    saw_message_stop = true;
                    break;
                }
                Some("error") => {
                    let err_msg = v["error"]["message"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v["error"].to_string());
                    anyhow::bail!("provider stream error: {}", truncate(&err_msg, 400));
                }
                _ => {
                    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                        let err_msg = err["message"]
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| err.to_string());
                        anyhow::bail!("provider stream error: {}", truncate(&err_msg, 400));
                    }
                }
            }
        }
        if !*cancel.borrow() && !saw_message_stop && !saw_stop_reason {
            if malformed_data_lines > 0 {
                anyhow::bail!("provider stream truncated: malformed SSE JSON chunk before stream end");
            }
            anyhow::bail!("provider stream truncated: connection closed before message_stop");
        }
        if *cancel.borrow() {
            tool_calls.clear();
        } else {
            // 조각 누적된 raw_tool_args 를 최종 JSON 으로 1회 파싱 (L-10 + plan/05 §3.1).
            for (tc, raw_args) in tool_calls.iter_mut().zip(raw_tool_args.iter()) {
                if raw_args.is_empty() {
                    continue;
                }
                if raw_args.trim().is_empty() {
                    tc.input = json!({});
                } else {
                    tc.input = serde_json::from_str(raw_args).map_err(|e| {
                        anyhow::anyhow!(
                            "provider stream truncated: invalid tool call arguments JSON for '{}': {e}",
                            tc.name
                        )
                    })?;
                }
            }
        }
        let thought = blocks.iter().any(|b| b["type"] == "thinking" || b["type"] == "redacted_thinking");
        if let Some(first) = tool_calls.first().filter(|_| thought) {
            self.thinking_blocks.borrow_mut().push((first.id.clone(), blocks));
        }
        Ok(self.normalize_turn(
            Turn {
                text,
                input_tokens,
                output_tokens,
                cached_input_tokens,
                cache_creation_input_tokens,
                tool_calls,
                served_model,
                finish_reason,
            },
            tools,
        ))
    }

    // ---------------------------------------------------------------- stub

    /// 스텁 — `stub://<이름>`. 대본은 `CONNECT_STUB_<이름>` 환경변수(JSON) 또는 기본.
    async fn stub_chat(
        &self,
        messages: &[Value],
        tools: &[Value],
        tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
    ) -> anyhow::Result<Turn> {
        let name = self
            .settings
            .base_url
            .trim_start_matches("stub://")
            .trim()
            .to_string();
        // 마지막 사용자 메시지 — 스텁이 "되읊는" 값.
        let last_user = messages
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        // 요청 본문 스냅샷 (L-13·L-14 검증용) — `CONNECT_STUB_ECHO_REQUEST=1` 면
        // 모델 요청에 실린 도구 이름·생성 파라미터를 stdout 이벤트로 낸다.
        if std::env::var("CONNECT_STUB_ECHO_REQUEST").is_ok() {
            let out = serde_json::json!({
                "type": "stubRequest",
                "tools": tools.iter().map(|t| t["function"]["name"].as_str().unwrap_or("")).collect::<Vec<_>>(),
                "temperature": self.settings.temperature,
                "maxTokens": self.settings.max_tokens,
                "topP": self.settings.top_p,
                "topK": self.settings.top_k,
                "reasoningEffort": self.settings.reasoning_effort,
                "think": self.settings.think,
                // 분해·실행에 넘어간 목적 텍스트 (L-15 검증용).
                "lastUserPrompt": messages
                    .iter()
                    .rev()
                    .find(|m| m["role"] == "user")
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or(""),
            });
            println!("{out}");
        }
        let env_key = format!("CONNECT_STUB_{}", name.to_uppercase().replace('-', "_"));
        // stub 도 텍스트를 조각으로 나눠 낸다 (L-03) — 하네스·통합 시험이
        // "streamChunk 가 여러 번" 경로를 네트워크 없이도 검증할 수 있게.
        let emit = |tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>, s: &str| {
            if let Some(tx) = tx {
                for chunk in chunk_text(s) {
                    let _ = tx.send(StreamEvent::TextDelta(chunk));
                }
            }
        };
        if let Ok(script) = std::env::var(&env_key) {
            let v: Value = serde_json::from_str(&script)?;
            emit(tx, v["text"].as_str().unwrap_or(""));
            return Ok(Turn {
                text: v["text"].as_str().unwrap_or("").to_string(),
                input_tokens: 1,
                output_tokens: 1,
                cached_input_tokens: 0,
                cache_creation_input_tokens: 0,
                tool_calls: v["tool_calls"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|t| ToolCall {
                                id: t["id"].as_str().unwrap_or("stub").to_string(),
                                name: t["name"].as_str().unwrap_or("").to_string(),
                                input: t.get("input").cloned().unwrap_or(json!({})),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                served_model: None,
                finish_reason: v["finish_reason"].as_str().map(String::from),
            });
        }
        // 기본 대본: 도구 결과를 이미 받았다면 텍스트로 끝내고,
        // 그전에는 read_file 을 한 번 호출한다.
        // `stubMode: "ask"` 면 ask_user_question 을 호출한다(하네스 질문 시나리오).
        let has_tool_result = messages
            .iter()
            .any(|m| m["role"] == "tool" && m.get("tool_call_id").is_some());
        if tools.is_empty() || has_tool_result {
            // 마지막 도구 결과가 평문(질문 답변)이면 그 값을 되읊는다 —
            // 하네스 질문 시나리오가 "화면→엔진→모델" 경로를 증명하는 데 쓴다.
            let last_tool = messages
                .iter()
                .rev()
                .find(|m| m["role"] == "tool");
            let text = if let Some(t) = last_tool {
                if let Some(content) = t["content"].as_str() {
                    let c = content.trim_start();
                    if !c.is_empty() && !c.starts_with('{') && !c.starts_with('[') {
                        format!("고르신 것은: {content}")
                    } else {
                        format!("stub answer to: {last_user}")
                    }
                } else {
                    format!("stub answer to: {last_user}")
                }
            } else {
                format!("stub answer to: {last_user}")
            };
            emit(tx, &text);
            Ok(Turn {
                text,
                input_tokens: 1,
                output_tokens: 1,
                cached_input_tokens: 0,
                cache_creation_input_tokens: 0,
                tool_calls: vec![],
                served_model: None,
                finish_reason: Some("stop".to_string()),
            })
        } else if self.settings.stub_mode == "ask" {
            // 질문 시나리오 — ask_user_question 을 호출한다.
            Ok(Turn {
                text: String::new(),
                input_tokens: 1,
                output_tokens: 1,
                cached_input_tokens: 0,
                cache_creation_input_tokens: 0,
                tool_calls: vec![ToolCall {
                    id: "stub-tc-1".into(),
                    name: "ask_user_question".into(),
                    input: json!({
                        "question": "어느 폴더를 정리할까요?",
                        "choices": ["임시 폴더", "프로젝트 폴더"],
                        "defaultAnswer": "임시 폴더",
                    }),
                }],
                served_model: None,
                finish_reason: Some("tool_calls".to_string()),
            })
        } else {
            // 승인 카드를 만들 도구 — bash (읽기 전용이 아님).
            Ok(Turn {
                text: String::new(),
                input_tokens: 1,
                output_tokens: 1,
                cached_input_tokens: 0,
                cache_creation_input_tokens: 0,
                tool_calls: vec![ToolCall {
                    id: "stub-tc-1".into(),
                    name: "bash".into(),
                    input: json!({ "command": "echo hello" }),
                }],
                served_model: None,
                finish_reason: Some("tool_calls".to_string()),
            })
        }
    }

    /// 도구 호출 정규화 (Phase 4-2) — 프로바이더가 `Turn` 을 반환하기 전 **한 곳**.
    ///
    /// 원본 `toolCallBridge` 규칙:
    /// - 이름은 `normalize_tool_name`(ALIASES 14종) — registry·executor 는 그대로 두므로
    ///   로컬 모델이 `readFile` 로 낸 호출도 `read_file` 로 실행된다.
    /// - 입력 키는 `normalize_tool_input` + `restore_schema_key_casing` — 모델이 camelCase로
    ///   낸 키를 스키마가 선언한 spelling 으로 되돌린다.
    /// - 텍스트로 온 도구 호출(```tool_call 블록 · name({...})`)은 **요청 스키마에 등록된 이름**만
    ///   합류시킨다 (원본 allow-list — 모델이 지어낸 이름은 실행하지 않는다).
    fn normalize_turn(&self, mut turn: Turn, tools: &[Value]) -> Turn {
        let schemas = tool_schemas(tools);
        let fix = |name: &str, input: Value| normalize_call_with(&schemas, name, input);

        fill_missing_call_ids(&mut turn.tool_calls);
        for tc in turn.tool_calls.iter_mut() {
            let (name, input) = fix(&tc.name, tc.input.clone());
            tc.name = name;
            tc.input = input;
        }

        // 텍스트형 도구 호출 — 구조화된 호출이 없을 때만, 등록된 이름만 받는다.
        if turn.tool_calls.is_empty() && !tools.is_empty() {
            let parsed = crate::text_tool_call::parse_text_tool_calls(&turn.text);
            for tc in crate::text_tool_call::to_tool_calls(&parsed) {
                let (name, input) = fix(&tc.name, tc.input.clone());
                if schemas.contains_key(&name) {
                    turn.tool_calls.push(ToolCall {
                        id: tc.id,
                        name,
                        input,
                    });
                }
            }
        }
        turn
    }
}

/// `/v1/messages` 요청 모양이 갈리는 모델 세대.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnthropicGeneration {
    /// 4.5 까지(와 Claude 가 아닌 호환 서버 모델): `budget_tokens`, 샘플링 인자 허용.
    Budget,
    /// 4.6: `adaptive` + `effort`, 샘플링 인자 허용.
    Adaptive46,
    /// 4.7 이후: `adaptive` + `effort`, 샘플링 인자 거절.
    Adaptive,
}

/// 모델 이름에서 `claude-` 뒤 부분 (Bedrock · Vertex 의 접두사는 건너뛴다).
fn claude_name(lower: &str) -> Option<&str> {
    lower.find("claude-").map(|at| &lower[at + "claude-".len()..])
}

/// `claude-` 뒤의 버전 번호 (주, 부). 날짜 꼬리(8자리)는 부 번호가 아니다.
fn claude_version(rest: &str) -> Option<(u32, u32)> {
    let mut parts = rest.split(['-', '.', '@', ':', '_']).skip_while(|p| p.parse::<u32>().is_err());
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().filter(|p| p.len() <= 2).and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    Some((major, minor))
}

fn anthropic_generation(model: &str) -> AnthropicGeneration {
    let lower = model.to_ascii_lowercase();
    let Some(rest) = claude_name(&lower) else { return AnthropicGeneration::Budget };
    match claude_version(rest) {
        // 번호 없는 이름: 옛 `claude-instant` 말고는 새 모델로 본다.
        None if rest.starts_with("instant") => AnthropicGeneration::Budget,
        Some(v) if v < (4, 6) => AnthropicGeneration::Budget,
        Some((4, 6)) => AnthropicGeneration::Adaptive46,
        _ => AnthropicGeneration::Adaptive,
    }
}

/// T8: 생각 "끔" 을 이 모델에 표현하는 방법.
enum ThinkingOff {
    /// 생략하면 이미 꺼져 있다 (4.8 이하 · Claude 가 아닌 호환 서버).
    Omit,
    /// `thinking: {type: "disabled"}` (Opus 5 · Sonnet 5 · Haiku 5.x).
    Disabled,
    /// disabled 를 거절한다 — 가장 낮은 `effort` 만 (Fable · Mythos · Opus/Sonnet 5.5 이상 · 모르는 새 이름).
    LowEffort,
}

fn thinking_off(model: &str) -> ThinkingOff {
    let lower = model.to_ascii_lowercase();
    let Some(rest) = claude_name(&lower) else { return ThinkingOff::Omit };
    if rest.contains("fable") || rest.contains("mythos") {
        return ThinkingOff::LowEffort;
    }
    match claude_version(rest) {
        Some(v) if v <= (4, 8) => ThinkingOff::Omit,
        Some((5, 0)) if rest.starts_with("opus") || rest.starts_with("sonnet") => ThinkingOff::Disabled,
        Some((5, _)) if rest.starts_with("haiku") => ThinkingOff::Disabled,
        None if rest.starts_with("instant") => ThinkingOff::Omit,
        _ => ThinkingOff::LowEffort,
    }
}

/// T4 · CTX-10: `/v1/messages` 의 샘플링 인자 — 메인 · 하위 에이전트가 같이 쓴다.
pub(crate) fn apply_anthropic_sampling(body: &mut Value, model: &str, temperature: f64, top_p: Option<f64>, top_k: Option<u64>) {
    // 4.7 이후 모델은 샘플링 인자를 400 으로 거절한다.
    if anthropic_generation(model) == AnthropicGeneration::Adaptive {
        return;
    }
    // 4.x 는 temperature 와 top_p 를 함께 받지 않는다 — top_p 를 좁힌 경우에만 그쪽을 보낸다.
    match top_p.filter(|v| *v < 1.0) {
        Some(v) => body["top_p"] = json!(v),
        None => body["temperature"] = json!(temperature.clamp(0.0, 1.0)),
    }
    if let Some(v) = top_k {
        body["top_k"] = json!(v);
    }
}

/// CTX-01: 서버가 사고 블록 때문에 거절한 400 — 블록 없이 다시 보낼 수 있다.
#[derive(Debug)]
struct ThinkingRejected(String);

impl std::fmt::Display for ThinkingRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThinkingRejected {}

fn has_tool_result(message: &Value) -> bool {
    message["content"].as_array().is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
}

/// 받은 블록 순서(`raw`)대로 다시 짠다 — 사고·글은 받은 그대로, 도구 호출은 이력의 것.
/// 이력이 받은 것과 맞지 않으면 `None` (손대지 않는다).
fn merge_thinking(history: &[Value], raw: &[Value]) -> Option<Vec<Value>> {
    let ids = |blocks: &[Value]| blocks.iter().filter(|b| b["type"] == "tool_use").map(|b| b["id"].clone()).collect::<Vec<_>>();
    if ids(history) != ids(raw) {
        return None;
    }
    let own: String = raw.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
    // 앞 assistant 메시지가 합쳐진 글은 그대로 앞에 남긴다.
    let mut out: Vec<Value> = history.iter().filter(|b| b["type"] == "text").cloned().collect();
    if !own.trim().is_empty() {
        let at = out.iter().rposition(|b| b["text"].as_str().is_some_and(|t| t.trim() == own.trim()))?;
        out.remove(at);
    }
    for block in raw {
        match block["type"].as_str() {
            Some("tool_use") => out.push(history.iter().find(|h| h["type"] == "tool_use" && h["id"] == block["id"])?.clone()),
            Some("text") if block["text"].as_str().is_none_or(|t| t.trim().is_empty()) => {}
            _ => out.push(block.clone()),
        }
    }
    Some(out)
}

/// CTX-06: id 를 비워 보내는 서버의 호출에 고유 id 를 준다.
fn fill_missing_call_ids(calls: &mut [ToolCall]) {
    for call in calls.iter_mut().filter(|c| c.id.is_empty()) {
        call.id = crate::text_tool_call::new_call_id();
    }
}

/// 요청 스키마의 도구 이름 → `parameters`.
fn tool_schemas(tools: &[Value]) -> std::collections::HashMap<String, Value> {
    tools
        .iter()
        .filter_map(|t| {
            let name = t["function"]["name"].as_str()?;
            Some((name.to_string(), t["function"]["parameters"].clone()))
        })
        .collect()
}

/// 도구 호출 하나의 이름·입력 정규화 — `normalize_turn` 과 스트림 조기 신호(M-6)가 같은
/// 함수를 써야 "조기 호출 == 최종 호출" 비교가 성립한다.
fn normalize_call_with(
    schemas: &std::collections::HashMap<String, Value>,
    name: &str,
    input: Value,
) -> (String, Value) {
    use crate::tool_name::{normalize_tool_input, normalize_tool_name, numbers_from_text, restore_schema_key_casing};
    // 8차 QA(M-RT-02, 2026-12-04): `mcp_<server>_<tool>` 브리지 이름은 `mcp_name_slug`
    // (하이픈은 그대로 두고 언더스코어를 끼워 넣지 않는다)로 만든 불투명 식별자다 — 이
    // 범용 별칭/snake_case 정규화(내장 도구 14종 `ALIASES` 전용)를 그대로 적용하면
    // 서버명의 하이픈이 언더스코어로 깨져(`to_snake_case`는 하이픈·camelCase 경계를
    // 전부 언더스코어로 바꾼다) 실제 서버에 보낼 도구 이름을 못 찾고(`resolve_bridge_tool`
    // 실패) 통짜 문자열("local_mcp_readfile" 같은)을 그대로 보내버렸다. 스키마 조회도
    // 이름이 깨져 실패해 `restore_schema_key_casing`이 camelCase 인자 키를 되돌리지
    // 못했다(`filePath`가 `file_path`로 영구 손상). 이름·인자 모두 그대로 통과시킨다.
    // Claude Code 식 이름(`mcp__plugin_x_x__tool`)은 광고한 이름으로 풀어 준다 — 플러그인 훅의 안내문이 그 이름을 말한다.
    if let Some(real) = crate::mcp::resolve_claude_mcp_name(name, schemas.keys().map(String::as_str)) {
        return (real, input);
    }
    if name.starts_with("mcp_") {
        return (name.to_string(), input);
    }
    let name = normalize_tool_name(name);
    let input = normalize_tool_input(&input);
    let schema = schemas.get(&name).cloned();
    let mut input = restore_schema_key_casing(&schema, &input);
    numbers_from_text(schema.as_ref().unwrap_or(&Value::Null), &mut input);
    (name, input)
}

/// M-6: 인자 조각이 다 모인 도구 호출을 조기 신호용으로 완성한다. id·이름이 비었거나
/// 인자가 온전한 JSON 이 아니면 `None` — 그런 호출은 스트림이 끝난 뒤 기존 경로가 다룬다.
fn ready_tool_call(
    tc: &ToolCall,
    raw_args: &str,
    schemas: &std::collections::HashMap<String, Value>,
) -> Option<ToolCall> {
    if tc.id.is_empty() || tc.name.is_empty() {
        return None;
    }
    let input = if raw_args.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(raw_args).ok()?
    };
    let (name, input) = normalize_call_with(schemas, &tc.name, input);
    Some(ToolCall { id: tc.id.clone(), name, input })
}

/// M-6: `tool_calls[i]` 가 확정되면 한 번만 `ToolCallReady` 를 보낸다.
const MAX_STREAM_TOOL_CALLS: usize = 512;
const MAX_SSE_LINE_BYTES: usize = 16 * 1024 * 1024;

fn send_ready_tool_call(
    tx: Option<&tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
    index: usize,
    tool_calls: &[ToolCall],
    raw_tool_args: &[String],
    sent: &mut Vec<bool>,
    schemas: &mut Option<std::collections::HashMap<String, Value>>,
    tools: &[Value],
) {
    let Some(tx) = tx else { return };
    if index >= MAX_STREAM_TOOL_CALLS || index >= tool_calls.len() {
        return;
    }
    if sent.len() <= index {
        sent.resize(index + 1, false);
    }
    if sent[index] {
        return;
    }
    sent[index] = true;
    let schemas = schemas.get_or_insert_with(|| tool_schemas(tools));
    let raw = raw_tool_args.get(index).map(String::as_str).unwrap_or("");
    if let Some(call) = ready_tool_call(&tool_calls[index], raw, schemas) {
        let _ = tx.send(StreamEvent::ToolCallReady { index, call });
    }
}

/// 텍스트를 하네스가 "여러 번" 으로 셀 수 있게 잘라낸다 (L-03 검증용).
/// shortcut: 24자 고정 조각 — 실제 서버의 조각 크기는 SSE 가 정한다.
fn chunk_text(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    s.chars()
        .collect::<Vec<char>>()
        .chunks(24)
        .map(|c| c.iter().collect::<String>())
        .collect()
}

/// SSE 를 **바이트 스트림**에서 줄 단위로 읽는다 (L-03 + plan/05 §3.1).
///
/// 커서(`cursor`)를 전진시켜 매 줄마다 `Vec::drain` memmove 하는 비용을 제거하고,
/// 소비 영역이 64KB 이상이면서 전체 버퍼의 절반 이상일 때만 1회 압축한다.
/// 비스트리밍 응답(`choices[0].message`)을 스트리밍 조각 모양의 SSE 글로 바꾼다.
fn sse_from_plain_response(v: &Value) -> String {
    if v.get("error").is_some_and(|e| !e.is_null()) || !v["choices"].is_array() {
        return format!("data: {v}\n\n");
    }
    let choice = &v["choices"][0];
    let mut delta = choice["message"].clone();
    if let Some(calls) = delta["tool_calls"].as_array_mut() {
        for (index, call) in calls.iter_mut().enumerate() {
            call["index"] = json!(index);
        }
    }
    let mut chunk = v.clone();
    chunk["choices"] = json!([{ "delta": delta, "finish_reason": choice["finish_reason"].as_str().unwrap_or("stop") }]);
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

pub struct SseLineReader<B: AsRef<[u8]>, S: futures_util::Stream<Item = anyhow::Result<B>>> {
    stream: std::pin::Pin<Box<S>>,
    buf: Vec<u8>,
    cursor: usize,
}

impl<B: AsRef<[u8]>, S: futures_util::Stream<Item = anyhow::Result<B>>> SseLineReader<B, S> {
    fn new(stream: S) -> Self {
        SseLineReader {
            stream: Box::pin(stream),
            buf: Vec::new(),
            cursor: 0,
        }
    }

    fn maybe_compact(&mut self) {
        if self.cursor == self.buf.len() {
            self.buf.clear();
            self.cursor = 0;
        } else if self.cursor >= 65_536 && self.cursor * 2 >= self.buf.len() {
            self.buf.drain(..self.cursor);
            self.cursor = 0;
        }
    }

    /// 다음 완전한 줄. 스트림이 끝나면 `None`.
    async fn next_line(&mut self) -> anyhow::Result<Option<String>> {
        loop {
            let unread = &self.buf[self.cursor..];
            if let Some(rel_pos) = unread.iter().position(|b| *b == b'\n') {
                let mut end = self.cursor + rel_pos;
                while end > self.cursor && self.buf[end - 1] == b'\r' {
                    end -= 1;
                }
                let out = String::from_utf8_lossy(&self.buf[self.cursor..end]).into_owned();
                self.cursor += rel_pos + 1;
                self.maybe_compact();
                return Ok(Some(out));
            }
            match self.stream.as_mut().next().await {
                Some(Ok(bytes)) => {
                    self.maybe_compact();
                    let next_len = self.buf.len().saturating_sub(self.cursor).saturating_add(bytes.as_ref().len());
                    if next_len > MAX_SSE_LINE_BYTES {
                        anyhow::bail!("SSE line exceeded {MAX_SSE_LINE_BYTES} byte limit");
                    }
                    self.buf.extend_from_slice(bytes.as_ref());
                }
                Some(Err(e)) => return Err(e),
                None => {
                    if self.cursor >= self.buf.len() {
                        self.buf.clear();
                        self.cursor = 0;
                        return Ok(None);
                    }
                    let mut end = self.buf.len();
                    while end > self.cursor && (self.buf[end - 1] == b'\r' || self.buf[end - 1] == b'\n') {
                        end -= 1;
                    }
                    let out = String::from_utf8_lossy(&self.buf[self.cursor..end]).into_owned();
                    self.buf.clear();
                    self.cursor = 0;
                    return Ok(Some(out));
                }
            }
        }
    }
}

/// 서버 기능 탐지 — 원본 `ServerCapabilityProbe` 핵심.
/// `GET {base}/models` 로 도달 · 모델 목록 · 창 크기(추정)를 한 번에 판정한다.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ServerCapability {
    pub reachable: bool,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub window_tokens: u64,
    #[serde(default)]
    pub error: Option<String>,
}

/// 모델 목록 캐시 — 원본 `ModelListCache` 핵심.
/// TTL(기본 1h) 안에 같은 base_url 의 목록을 재사용한다.
#[derive(Default)]
pub struct ModelListCache {
    entries: std::collections::HashMap<String, (Vec<String>, std::time::Instant)>,
    ttl: std::time::Duration,
}

impl ModelListCache {
    pub fn new(ttl: std::time::Duration) -> Self {
        ModelListCache {
            entries: std::collections::HashMap::new(),
            ttl,
        }
    }

    /// `base_url` 의 모델 목록 — 유효한 캐시면 재사용.
    pub fn get(&self, base_url: &str) -> Option<&Vec<String>> {
        self.entries.get(base_url).and_then(|(models, at)| {
            if at.elapsed() < self.ttl {
                Some(models)
            } else {
                None
            }
        })
    }

    pub fn put(&mut self, base_url: &str, models: Vec<String>) {
        self.entries
            .insert(base_url.to_string(), (models, std::time::Instant::now()));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// 프롬프트 캐시 통계 — 원본 `PromptCacheStats` 핵심.
/// 입력 토큰 중 캐시 읽기(`cached_tokens`) 비율을 추적한다.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct PromptCacheStats {
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
}

impl PromptCacheStats {
    pub fn new() -> Self {
        PromptCacheStats::default()
    }

    /// 한 요청의 토큰 기록 — `cached` 는 캐시 읽기 토큰.
    pub fn record(&mut self, input_tokens: u64, cached_tokens: u64) {
        self.requests += 1;
        self.input_tokens += input_tokens;
        self.cached_tokens += cached_tokens;
    }

    /// 캐시 비율 — 0.0~1.0.
    pub fn cache_ratio(&self) -> f64 {
        if self.input_tokens == 0 {
            0.0
        } else {
            self.cached_tokens as f64 / self.input_tokens as f64
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "requests": self.requests,
            "inputTokens": self.input_tokens,
            "cachedTokens": self.cached_tokens,
            "cacheRatio": self.cache_ratio(),
        })
    }
}

impl Provider {
    /// 서버 기능 탐지 — 원본 `ServerCapabilityProbe`. stub 은 `reachable`.
    pub async fn probe_capability(&self) -> ServerCapability {
        if self.is_stub() {
            return ServerCapability {
                reachable: true,
                status: Some(200),
                models: vec!["stub-model".into()],
                window_tokens: 128_000,
                error: None,
            };
        }
        let url = format!("{}/models", self.settings.base_url.trim_end_matches('/'));
        match self.get(&url).await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let reachable = (200..300).contains(&status);
                let models = if reachable {
                    crate::http_pool::read_bounded_json(resp, crate::http_pool::JSON_BODY_MAX_BYTES).await.ok().and_then(|v| extract_models(&v)).unwrap_or_default()
                } else {
                    Vec::new()
                };
                ServerCapability {
                    reachable,
                    status: Some(status),
                    window_tokens: 128_000, // 추정 — 원본은 헤더/프로퍼티에서.
                    models,
                    error: if reachable { None } else { Some(format!("HTTP {status}")) },
                }
            }
            Err(e) => ServerCapability {
                reachable: false,
                status: None,
                models: Vec::new(),
                window_tokens: 0,
                error: Some(e.to_string()),
            },
        }
    }
}

/// system 메시지를 **맨 앞 하나**로 모은다.
///
/// 채팅 템플릿이 "system 은 첫 메시지 하나"만 받는 서버(llama.cpp 의 Jinja 템플릿 등)는
/// 둘째 system 이나 중간의 system(압축 요약 등)에서 500 을 낸다 (QA BUG-001).
/// 순서를 지켜 내용을 이어 붙이고, 나머지 메시지는 그대로 둔다.
pub fn single_leading_system(messages: &[Value]) -> Vec<Value> {
    let mut system_parts: Vec<String> = Vec::new();
    let mut rest: Vec<Value> = Vec::with_capacity(messages.len());
    for m in messages {
        if m["role"] == "system" {
            match m["content"].as_str() {
                Some(s) if !s.trim().is_empty() => system_parts.push(s.to_string()),
                Some(_) => {}
                // 문자열이 아닌 content(배열 등)는 합칠 수 없으니 원문 JSON 으로 보존한다.
                None if !m["content"].is_null() => system_parts.push(m["content"].to_string()),
                None => {}
            }
        } else {
            rest.push(m.clone());
        }
    }
    if system_parts.is_empty() {
        return rest;
    }
    let mut out = Vec::with_capacity(rest.len() + 1);
    out.push(json!({ "role": "system", "content": system_parts.join("\n\n") }));
    out.extend(rest);
    out
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut} …")
    }
}

// ---------------------------------------------------------------- MessageAdapter

/// 메시지 어댑터 — 원본 `MessageAdapter`.
/// OpenAI 형식과 Anthropic 형식 간 메시지 변환.

/// 공급자 HTTP 오류 응답 본문에서 사람이 읽을 수 있는 요약을 추출한다.
/// 서버가 받은 키를 오류 글에 그대로 적어 보내기도 한다 — 화면과 기록에 남기지 않는다. 짧은 자리 표시(`none`)는 그대로 둔다.
pub(crate) fn hide_key(text: String, api_key: Option<&str>) -> String {
    match api_key.map(str::trim).filter(|key| key.len() >= 8) {
        Some(key) => text.replace(key, "***"),
        None => text,
    }
}

/// 429/503 응답의 `Retry-After` 헤더(초 단위)를 읽는다 — 응답 바디를 소비(`read_error_body`)하기
/// **전에** 호출해야 한다. qwen-code 비교조사(2026-12-05, `plan/05` §1.5)의 "서버가 알려준 대기를
/// 존중한다" 패턴 — `recovery.rs::jittered_delay_ms`가 이 값을 지수 백오프와 `max()`로 반영한다.
/// 사고를 끄는 신호. 22차 QA(2026-12-05, BUG-002): 아무 필드도 안 보내면 Qwen3/vLLM/llama.cpp 처럼
/// 사고가 기본 ON 인 서버에서 그대로 돌았다. 두 가지 흔한 끄기 규약을 모두 보낸다(모르는 필드는 보통
/// 무시된다) — `reasoning_effort: "none"` + `chat_template_kwargs: {"enable_thinking": false}`.
fn disable_thinking(body: &mut Value) {
    body["reasoning_effort"] = json!("none");
    body["chat_template_kwargs"] = json!({ "enable_thinking": false });
}

/// 서버가 거부한 추론 강도를 대신할 값: `low`, 그것도 거부했으면 `none`(끔). `None` 이면 필드를 뺀다.
fn fallback_effort(rejected: &str) -> Option<&'static str> {
    match rejected {
        "none" => None,
        "low" => Some("none"),
        _ => Some("low"),
    }
}

/// 오류가 "추론 강도 값을 못 받겠다" 는 뜻인가. llama.cpp 는 템플릿 예외를 500 으로, OpenAI 는 400 으로 낸다.
fn rejects_reasoning_effort(status: u16, body: &str) -> bool {
    if !matches!(status, 400 | 422 | 500) {
        return false;
    }
    let body = body.to_lowercase();
    body.contains("reasoning effort") || body.contains("reasoning_effort")
}

fn retry_after_secs(resp: &reqwest::Response) -> Option<u64> {
    if !matches!(resp.status().as_u16(), 429 | 503 | 529) {
        return None;
    }
    resp.headers().get("retry-after")?.to_str().ok()?.trim().parse().ok()
}

/// 실패 응답의 재시도 힌트 전부 — 하위 에이전트의 요청도 서버가 말한 대기를 따른다(plan/49 M-02).
pub(crate) fn retry_tags(resp: &reqwest::Response) -> String {
    let after = retry_after_secs(resp).map(|s| format!(" [retry-after={s}]")).unwrap_or_default();
    format!("{after}{}", retry_hint_tags(resp.status().as_u16(), resp.headers()))
}

/// 오류 응답의 재시도 힌트를 문자열 꼬리표로(헤더는 본문을 읽기 전에만 있다) — `recovery.rs` 가 읽는다.
fn retry_hint_tags(status: u16, headers: &reqwest::header::HeaderMap) -> String {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    let mut tags = String::new();
    if text("x-should-retry").is_some_and(|v| v.eq_ignore_ascii_case("false")) {
        tags.push_str(" [should-retry=false]");
    }
    if matches!(status, 429 | 503 | 529) && text("retry-after").is_none() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let unified = text("anthropic-ratelimit-unified-reset")
            .and_then(|v| v.parse::<u64>().ok())
            .map(|epoch| epoch.saturating_sub(now).saturating_mul(1000));
        let wait = ["x-ratelimit-reset-requests", "x-ratelimit-reset-tokens"]
            .iter()
            .filter_map(|name| text(name).and_then(crate::recovery::parse_go_duration_ms))
            .chain(unified)
            .max();
        if let Some(ms) = wait.filter(|ms| *ms > 0) {
            tags.push_str(&format!(" [retry-after-ms={ms}]"));
        }
    }
    tags
}

pub fn format_provider_http_error(status: reqwest::StatusCode, text: &str, retry_after_secs: Option<u64>) -> String {
    let trimmed = text.trim();
    // `recovery::parse_retry_after_secs`가 읽는 꼬리표 — 문자열화된 뒤에도 헤더 값이 전달되게 한다.
    let suffix = retry_after_secs.map(|s| format!(" [retry-after={s}]")).unwrap_or_default();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        let msg = v["error"]["message"]
            .as_str()
            .or_else(|| v["message"].as_str())
            .or_else(|| v["detail"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let code = v["error"]["code"]
            .as_str()
            .or_else(|| v["error"]["type"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(m) = msg {
            return match code {
                Some(c) => format!("provider {status} ({c}): {}{suffix}", truncate(m, 400)),
                None => format!("provider {status}: {}{suffix}", truncate(m, 400)),
            };
        }
    }
    format!("provider {status}: {}{suffix}", truncate(trimmed, 400))
}

/// Anthropic 이 거절하는 빈(공백뿐인) 글 블록인가 (`BUG-006`).
fn is_blank_text_block(block: &Value) -> bool {
    block["type"] == "text" && block["text"].as_str().map(|t| t.trim().is_empty()).unwrap_or(true)
}

/// 도구 결과 글이 실패를 말하는가 — `{"ok": false, …}` 또는 권한 거부 문구.
fn is_failed_tool_result(content: &str) -> bool {
    if content.starts_with("Permission denied") {
        return true;
    }
    serde_json::from_str::<Value>(content)
        .map(|v| v["ok"] == false)
        .unwrap_or(false)
}

/// Anthropic Messages API 요청용 페이로드 빌더 (`system` 분리, `tool` → `tool_result`,
/// `assistant.tool_calls` → `tool_use`, 연속 role 병합, OpenAI 도구 스키마 → Anthropic `input_schema`).
/// qwen-code 비교조사(2026-12-05, plan/03 §3.3) — 예전엔 `system` 블록 하나에만
/// `cache_control`을 달아서, 캐시 적중이 되려면 `tools`+대화 전체가 바이트 단위로 그대로
/// 유지돼야 하는데 그 경계를 아예 안 찍어 둬서 다중 턴 캐시 적중이 거의 안 일어났다.
/// Anthropic 4-앵커(최대 4개 breakpoint 중 3개 사용 — `system`은 호출부가 따로 붙인다):
/// 마지막 tool 정의 · 마지막 메시지의 마지막 콘텐츠 블록. `cc`가 `None`이면(캐시 꺼짐) 아무것도
/// 하지 않는다 — 순수 함수라 HTTP 없이 단위시험 가능.
pub fn apply_prompt_cache_anchors(tools: &mut [Value], messages: &mut [Value], cc: Option<&Value>) {
    let Some(cc) = cc else { return };
    if let Some(last_tool) = tools.last_mut() {
        if let Some(obj) = last_tool.as_object_mut() {
            obj.insert("cache_control".to_string(), cc.clone());
        }
    }
    if let Some(last_msg) = messages.last_mut() {
        match last_msg["content"].take() {
            Value::String(s) => {
                last_msg["content"] = json!([{ "type": "text", "text": s, "cache_control": cc }]);
            }
            Value::Array(mut blocks) => {
                if let Some(last_block) = blocks.last_mut() {
                    if let Some(obj) = last_block.as_object_mut() {
                        obj.insert("cache_control".to_string(), cc.clone());
                    }
                }
                last_msg["content"] = Value::Array(blocks);
            }
            other => last_msg["content"] = other,
        }
    }
}

pub fn build_anthropic_payload(messages: &[Value], tools: &[Value]) -> (Option<String>, Vec<Value>, Vec<Value>) {
    let mut sys_parts: Vec<String> = Vec::new();
    let mut raw_out: Vec<Value> = Vec::new();

    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("user");
        match role {
            "system" => {
                if let Some(s) = msg["content"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    sys_parts.push(s.to_string());
                } else if let Some(arr) = msg["content"].as_array() {
                    for b in arr {
                        if let Some(t) = b["text"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            sys_parts.push(t.to_string());
                        }
                    }
                }
            }
            "tool" => {
                let tool_use_id = msg["tool_call_id"]
                    .as_str()
                    .or_else(|| msg["tool_use_id"].as_str())
                    .unwrap_or("");
                let content_str = match &msg["content"] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let mut result = json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": content_str,
                });
                // 실패를 알려야 모델이 성공으로 읽지 않는다 (`BUG-018`).
                if is_failed_tool_result(result["content"].as_str().unwrap_or("")) {
                    result["is_error"] = json!(true);
                }
                raw_out.push(json!({ "role": "user", "content": [result] }));
            }
            "assistant" => {
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(arr) = msg["content"].as_array() {
                    blocks.extend(arr.iter().filter(|b| !is_blank_text_block(b)).cloned());
                } else if let Some(s) = msg["content"].as_str() {
                    if !s.trim().is_empty() {
                        blocks.push(json!({ "type": "text", "text": s }));
                    }
                }
                if let Some(tcs) = msg["tool_calls"].as_array() {
                    for tc in tcs {
                        let id = tc["id"].as_str().unwrap_or("");
                        let name = tc["function"]["name"]
                            .as_str()
                            .or_else(|| tc["name"].as_str())
                            .unwrap_or("");
                        let input = if let Some(args_s) = tc["function"]["arguments"].as_str() {
                            serde_json::from_str::<Value>(args_s)
                                .ok()
                                .filter(|v| v.is_object())
                                .unwrap_or_else(|| json!({ "_raw": args_s }))
                        } else if tc["function"]["arguments"].is_object() {
                            tc["function"]["arguments"].clone()
                        } else if tc["input"].is_object() {
                            tc["input"].clone()
                        } else {
                            json!({})
                        };
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": input,
                        }));
                    }
                }
                if !blocks.is_empty() {
                    raw_out.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            _ => {
                let content = if let Some(arr) = msg["content"].as_array() {
                    Value::Array(arr.iter().filter(|b| !is_blank_text_block(b)).cloned().collect())
                } else if let Some(s) = msg["content"].as_str() {
                    Value::String(s.to_string())
                } else {
                    Value::String(msg["content"].to_string())
                };
                let blank = match &content {
                    Value::String(s) => s.trim().is_empty(),
                    Value::Array(a) => a.is_empty(),
                    _ => false,
                };
                if !blank {
                    raw_out.push(json!({ "role": "user", "content": content }));
                }
            }
        }
    }

    // Anthropic 규약: 연속된 같은 role(예: 병렬 tool_result 2건)을 하나로 병합한다.
    let to_blocks = |v: &Value| -> Vec<Value> {
        match v {
            Value::Array(arr) => arr.clone(),
            Value::String(s) if !s.trim().is_empty() => vec![json!({ "type": "text", "text": s })],
            Value::String(_) => Vec::new(),
            other => vec![json!({ "type": "text", "text": other.to_string() })],
        }
    };
    let mut merged: Vec<Value> = Vec::with_capacity(raw_out.len());
    for msg in raw_out {
        let same_role = merged
            .last()
            .and_then(|last| last["role"].as_str())
            .map(|r| Some(r) == msg["role"].as_str())
            .unwrap_or(false);
        if same_role {
            if let Some(last) = merged.last_mut() {
                let mut combined = to_blocks(&last["content"]);
                combined.extend(to_blocks(&msg["content"]));
                last["content"] = Value::Array(combined);
            }
        } else {
            merged.push(msg);
        }
    }

    let anthropic_tools: Vec<Value> = tools
        .iter()
        .filter_map(|t| {
            if let Some(f) = t.get("function").filter(|v| v.is_object()) {
                let name = f["name"].as_str()?.trim();
                if name.is_empty() {
                    return None;
                }
                let schema = f
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(json!({
                    "name": name,
                    "description": f["description"].as_str().unwrap_or(""),
                    "input_schema": schema,
                }))
            } else {
                let name = t["name"].as_str()?.trim();
                if name.is_empty() {
                    return None;
                }
                let schema = t
                    .get("input_schema")
                    .or_else(|| t.get("parameters"))
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(json!({
                    "name": name,
                    "description": t["description"].as_str().unwrap_or(""),
                    "input_schema": schema,
                }))
            }
        })
        .collect();

    let sys_opt = if sys_parts.is_empty() {
        None
    } else {
        Some(sys_parts.join("\n\n"))
    };
    (sys_opt, merged, anthropic_tools)
}

/// OpenAI 형식 → Anthropic 형식 변환.
pub fn adapt_openai_to_anthropic(messages: &[Value]) -> Vec<Value> {
    let mut result = Vec::new();
    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("user");
        let content = msg["content"].clone();
        match role {
            "user" | "assistant" => {
                result.push(json!({
                    "role": role,
                    "content": content,
                }));
            }
            "tool" => {
                // Anthropic: tool_result is part of assistant message.
                let tool_call_id = msg["tool_call_id"].as_str().unwrap_or("");
                result.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": tool_call_id,
                        "content": content,
                    }],
                }));
            }
            "system" => {
                // Anthropic: system is separate field, not a message.
                // Store in first message or handle separately.
                result.push(json!({
                    "role": "user",
                    "content": format!("[system] {}", content),
                }));
            }
            _ => {}
        }
    }
    result
}

/// Anthropic 형식 → OpenAI 형식 변환.
pub fn adapt_anthropic_to_openai(messages: &[Value]) -> Vec<Value> {
    let mut result = Vec::new();
    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("user");
        let content = msg["content"].clone();
        match role {
            "user" | "assistant" => {
                result.push(json!({
                    "role": role,
                    "content": content,
                }));
            }
            "tool" => {
                result.push(json!({
                    "role": "tool",
                    "content": content,
                }));
            }
            _ => {}
        }
    }
    result
}

// ---------------------------------------------------------------- ServedModel

/// 제공된 모델 정보 — 원본 `ServedModel`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ServedModel {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub max_tokens: Option<u64>,
    pub context_window: Option<u64>,
}

/// 모델 ID 로 제공된 모델 정보 생성 — 원본 `resolveServedModel`.
pub fn resolve_served_model(model_id: &str, provider: &str) -> ServedModel {
    // Known model metadata.
    let (name, max_tokens, context_window) = match model_id {
        "gpt-4" | "gpt-4-0613" => ("GPT-4", Some(8192), Some(8192)),
        "gpt-4-32k" | "gpt-4-32k-0613" => ("GPT-4 32K", Some(8192), Some(32768)),
        "gpt-4o" => ("GPT-4o", Some(16384), Some(128000)),
        "gpt-4o-mini" => ("GPT-4o Mini", Some(16384), Some(128000)),
        "gpt-3.5-turbo" | "gpt-3.5-turbo-0613" => ("GPT-3.5 Turbo", Some(4096), Some(16385)),
        "gpt-3.5-turbo-16k" => ("GPT-3.5 Turbo 16K", Some(4096), Some(16385)),
        "claude-3-opus-20240229" => ("Claude 3 Opus", Some(4096), Some(200000)),
        "claude-3-sonnet-20240229" => ("Claude 3 Sonnet", Some(4096), Some(200000)),
        "claude-3-haiku-20240307" => ("Claude 3 Haiku", Some(4096), Some(200000)),
        "claude-2.1" => ("Claude 2.1", Some(4096), Some(100000)),
        "claude-2.0" => ("Claude 2.0", Some(4096), Some(100000)),
        "claude-instant-1.2" => ("Claude Instant 1.2", Some(4096), Some(100000)),
        "llama-3-70b" => ("Llama 3 70B", Some(4096), Some(8192)),
        "llama-3-8b" => ("Llama 3 8B", Some(4096), Some(8192)),
        "llama-3.1-70b" => ("Llama 3.1 70B", Some(8192), Some(131072)),
        "llama-3.1-8b" => ("Llama 3.1 8B", Some(8192), Some(131072)),
        "qwen-72b" => ("Qwen 72B", Some(8192), Some(32768)),
        "qwen-14b" => ("Qwen 14B", Some(8192), Some(8192)),
        "qwen-7b" => ("Qwen 7B", Some(8192), Some(8192)),
        "qwen2-72b" => ("Qwen2 72B", Some(8192), Some(131072)),
        "qwen2-7b" => ("Qwen2 7B", Some(8192), Some(131072)),
        "mixtral-8x7b" => ("Mixtral 8x7B", Some(8192), Some(32768)),
        "mixtral-8x22b" => ("Mixtral 8x22B", Some(8192), Some(65536)),
        "phi-3-mini" => ("Phi-3 Mini", Some(4096), Some(4096)),
        "phi-3-small" => ("Phi-3 Small", Some(4096), Some(4096)),
        "phi-3-medium" => ("Phi-3 Medium", Some(4096), Some(4096)),
        "phi-3-large" => ("Phi-3 Large", Some(4096), Some(4096)),
        _ => (model_id, None, None),
    };
    ServedModel {
        id: model_id.to_string(),
        name: name.to_string(),
        provider: provider.to_string(),
        max_tokens,
        context_window,
    }
}

// ---------------------------------------------------------------- URL utilities

/// API URL 빌드 — 원본 `buildApiUrl`.
pub fn build_api_url(base_url: &str, path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let p = if path.starts_with('/') { path } else { &format!("/{}", path) };
    format!("{}{}", base, p)
}

/// URL 유효성 검사 — 원본 `validateUrl`.
pub fn validate_url(url: &str) -> bool {
    // Simple validation: must have scheme.
    url.starts_with("http://") || url.starts_with("https://") || url.starts_with("stub://")
}

/// API 키 헤더 생성 — 원본 `apiKeyHeader`.
pub fn api_key_header(api_key: Option<&str>) -> Option<(String, String)> {
    api_key.map(|k| ("Authorization".to_string(), format!("Bearer {}", k)))
}

/// Anthropic API 키 헤더 생성 — 원본 `anthropicApiKeyHeader`.
pub fn anthropic_api_key_header(api_key: Option<&str>) -> Option<(String, String)> {
    api_key.map(|k| ("x-api-key".to_string(), k.to_string()))
}

/// 모델 목록 JSON(`data[].id`, `models[].id|name` 또는 문자열 배열)에서 모델 ID 목록을 추출한다 — `probe`/`list_models` 공유.
fn extract_models(v: &Value) -> Option<Vec<String>> {
    let arr = v
        .get("data")
        .and_then(|d| d.as_array())
        .or_else(|| v.get("models").and_then(|d| d.as_array()))
        .or_else(|| v.as_array())?;
    let list: Vec<String> = arr
        .iter()
        .filter_map(|m| {
            m.as_str()
                .or_else(|| m.get("id").and_then(|s| s.as_str()))
                .or_else(|| m.get("name").and_then(|s| s.as_str()))
                .or_else(|| m.get("model").and_then(|s| s.as_str()))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .collect();
    Some(list)
}


/// D-4: `[Attachment: <path>]` 이미지 마커를 Vision API 멀티모달 콘텐츠 블록으로 확장한다.
/// `p12_auth::should_send_images` 가 거짓이거나 이미지 첨부가 없으면 원문 메시지를 그대로 둔다.
pub fn expand_vision_messages(
    messages: &[Value],
    base_url: &str,
    vision_setting: &Value,
    anthropic: bool,
) -> Vec<Value> {
    let send = crate::p12_auth::should_send_images(vision_setting, base_url);
    // 지금 지시의 그림을 못 보냈을 때만 사용자에게 알린다 — 지난 차례의 것은 그때 알렸다.
    let current = messages
        .iter()
        .rposition(|m| m["role"] == "assistant" && m["tool_calls"].as_array().is_none_or(Vec::is_empty))
        .map_or(0, |i| i + 1);
    messages
        .iter()
        .enumerate()
        .map(|(index, m)| {
            if m["role"] != "user" {
                return m.clone();
            }
            let Some(text) = m["content"].as_str() else {
                return m.clone();
            };
            if !text.contains("[Attachment:") {
                return m.clone();
            }
            let (images, unsent) = if send {
                extract_attached_images(text)
            } else {
                (Vec::new(), withheld_images(text, vision_setting))
            };
            let mut text = text.to_string();
            for notice in &unsent {
                text.push('\n');
                text.push_str(&notice.model);
                if index >= current {
                    if let Some(user) = &notice.user {
                        warn_image_not_sent(index, user);
                    }
                }
            }
            if images.is_empty() {
                let mut out = m.clone();
                if !unsent.is_empty() {
                    out["content"] = Value::String(text);
                }
                return out;
            }
            let mut out = m.clone();
            let mut blocks: Vec<Value> = Vec::new();
            if anthropic {
                for (mime, b64) in images {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": mime,
                            "data": b64,
                        }
                    }));
                }
                blocks.push(json!({ "type": "text", "text": text }));
            } else {
                blocks.push(json!({ "type": "text", "text": text }));
                for (mime, b64) in images {
                    blocks.push(json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!("data:{mime};base64,{b64}")
                        }
                    }));
                }
            }
            out["content"] = Value::Array(blocks);
            out
        })
        .collect()
}

/// plan_skydive P0: 비전 전송 판정(`should_send_images`)을 지날 때만 스크린샷 표지를 이미지 블록으로 바꾼다.
/// 원격 서버 + `visionInput=auto` 면 표지는 글자로 남는다 — 화면이 동의 없이 나가지 않는다.
pub fn maybe_expand_desktop_images(
    messages: Vec<Value>,
    base_url: &str,
    vision_setting: &Value,
    anthropic: bool,
) -> Vec<Value> {
    if crate::p12_auth::should_send_images(vision_setting, base_url) {
        expand_desktop_images(messages, anthropic)
    } else {
        messages
    }
}

fn message_has_live_marker(m: &Value) -> bool {
    use crate::desktop::image_store::has_live_marker;
    match &m["content"] {
        Value::String(s) => has_live_marker(s),
        Value::Array(blocks) => blocks
            .iter()
            .any(|b| b["type"] == "text" && b["text"].as_str().is_some_and(has_live_marker)),
        _ => false,
    }
}

fn desktop_image_block(mime: &str, b64: &str, anthropic: bool) -> Value {
    if anthropic {
        json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": b64 } })
    } else {
        json!({ "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{b64}") } })
    }
}

/// plan_skydive P0: user 메시지의 살아 있는 스크린샷 표지를 이미지 블록으로 바꾼다.
/// 보관소에서 밀려난 id 는 글자 그대로 둔다. 표지가 없으면 입력을 그대로 돌려준다(요청 바이트 불변).
pub fn expand_desktop_images(messages: Vec<Value>, anthropic: bool) -> Vec<Value> {
    if !messages.iter().any(|m| m["role"] == "user" && message_has_live_marker(m)) {
        return messages;
    }
    messages.into_iter().map(|m| expand_one_desktop_message(m, anthropic)).collect()
}

fn expand_one_desktop_message(m: Value, anthropic: bool) -> Value {
    if m["role"] != "user" || !message_has_live_marker(&m) {
        return m;
    }
    // 표지에 해당하는 이미지(보관소에 남은 것만) — 나온 순서.
    let mut texts: Vec<&str> = Vec::new();
    match &m["content"] {
        Value::String(s) => texts.push(s.as_str()),
        Value::Array(blocks) => {
            for b in blocks {
                if b["type"] == "text" {
                    if let Some(t) = b["text"].as_str() {
                        texts.push(t);
                    }
                }
            }
        }
        _ => {}
    }
    let mut images: Vec<Value> = Vec::new();
    let mut missing = false;
    for t in texts {
        for id in crate::desktop::image_store::live_ids(t) {
            match crate::desktop::image_store::get(&id) {
                Some((mime, b64)) => images.push(desktop_image_block(mime, &b64, anthropic)),
                None => missing = true,
            }
        }
    }
    // 보관에서 밀려난 그림 — 표지만 남으면 모델이 본 것처럼 답한다.
    const GONE: &str = "(An earlier screen image is no longer available. Take a new screenshot before relying on it.)";
    if images.is_empty() {
        // 실을 그림이 없으면 글의 모양(문자열·배열)은 그대로 두고 안내만 덧붙인다 — 배열을 받지 않는 서버가 있다.
        let mut out = m.clone();
        if missing {
            match &mut out["content"] {
                Value::String(s) => {
                    s.push('\n');
                    s.push_str(GONE);
                }
                Value::Array(blocks) => blocks.push(json!({ "type": "text", "text": GONE })),
                _ => {}
            }
        }
        return out;
    }
    if missing {
        images.push(json!({ "type": "text", "text": GONE }));
    }
    let mut out = m.clone();
    let mut blocks: Vec<Value> = match &m["content"] {
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        Value::Array(a) => a.clone(),
        _ => return m,
    };
    if anthropic && m["content"].is_string() {
        // 기존 첨부 확장과 같은 모양 — Anthropic 은 이미지 블록이 글보다 앞선다.
        images.push(blocks.remove(0));
        blocks = images;
    } else {
        blocks.extend(images);
    }
    out["content"] = Value::Array(blocks);
    out
}

fn image_mime_for_path(path: &std::path::Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        // 서버가 받지 않는 형식 — PNG 로 바꿔 보낸다.
        "bmp" => Some("image/bmp"),
        "tif" | "tiff" => Some("image/tiff"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

/// plan/05 §3.1: Vision 첨부 이미지 Base64 인코딩 LRU 캐시 (최대 16건 / 64 MiB).
/// 다중 턴 대화에서 과거 메시지의 `[Attachment: ...]` 이미지를 매 턴 디스크에서 다시 읽고
/// Base64 인코딩하는 중복 비용을 제거한다.
const VISION_CACHE_MAX_ENTRIES: usize = 16;
const VISION_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

struct VisionCacheEntry {
    key: (std::path::PathBuf, u128, u64),
    /// 실제로 보내는 형식(줄이거나 바꾸면 원본과 다르다).
    mime: &'static str,
    b64: std::sync::Arc<String>,
    pages: u32,
}

fn vision_b64_cache() -> &'static std::sync::Mutex<Vec<VisionCacheEntry>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<VisionCacheEntry>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 서버에 보내는 한 장의 한도, 그리고 줄이기 위해 읽어 들이는 파일의 한도.
const IMAGE_SEND_MAX_BYTES: usize = 10 * 1024 * 1024;
const IMAGE_READ_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 보내지 못한 이유 — `(사용자용, 모델용)`.
type ImageProblem = (String, &'static str);

fn problem(ko: &str, en: &str, model: &'static str) -> ImageProblem {
    (crate::i18n::tr(ko, en), model)
}

/// 첨부 이미지를 보낼 모양으로 — 큰 그림은 **먼저 줄이고** 그 결과로 한도를 본다 (49차 BUG-031).
/// 세 번째 값은 원본의 장 수(여러 장이면 첫 장만 보낸다).
fn encode_image(path: &std::path::Path) -> Result<(&'static str, String, u32), ImageProblem> {
    use base64::Engine as _;
    let unreadable = || problem("파일을 읽지 못했습니다. 파일이 있는지 확인하고 다시 첨부하세요.", "The file could not be read. Check that it exists and attach it again.", "the file could not be read");
    let mime = image_mime_for_path(path).ok_or_else(unreadable)?;
    let meta = std::fs::metadata(path).map_err(|_| unreadable())?;
    if meta.len() == 0 {
        return Err(problem("빈 파일입니다.", "The file is empty.", "the file is empty"));
    }
    if meta.len() > IMAGE_READ_MAX_BYTES {
        return Err(problem("64 MiB 를 넘습니다. 크기를 줄여 다시 첨부하세요.", "It is larger than 64 MiB. Make it smaller and attach it again.", "the file is larger than 64 MiB"));
    }
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let key = (path.to_path_buf(), mtime, meta.len());
    if let Ok(mut guard) = vision_b64_cache().lock() {
        if let Some(pos) = guard.iter().position(|e| e.key == key) {
            let hit = guard.remove(pos);
            let out = (hit.mime, (*hit.b64).clone(), hit.pages);
            guard.push(hit);
            return Ok(out);
        }
    }
    let bytes = std::fs::read(path).map_err(|_| unreadable())?;
    // 확장자가 아니라 내용으로 정한다.
    let mime = crate::desktop::scale::content_mime(&bytes).unwrap_or(mime);
    if crate::desktop::scale::pixel_size(&bytes).is_some_and(|(w, h)| u64::from(w) * u64::from(h) > crate::desktop::scale::MAX_PIXELS) {
        return Err(problem(
            "화소가 5천만을 넘어 보내지 않았습니다. 그림을 줄여 다시 첨부하세요.",
            "It has more than 50 million pixels, so it was not sent. Make it smaller and attach it again.",
            "it has more than 50 million pixels",
        ));
    }
    let pages = crate::desktop::scale::tiff_pages(&bytes).max(1);
    let (mime, bytes) = if matches!(mime, "image/bmp" | "image/tiff" | "image/x-icon") {
        crate::desktop::scale::convert_for_model(&bytes).ok_or_else(|| {
            problem(
                "이 형식(BMP·TIFF·ICO)을 바꾸지 못했습니다. PNG 나 JPEG 로 저장해 다시 첨부하세요.",
                "This format (BMP, TIFF, ICO) could not be converted. Save it as PNG or JPEG and attach it again.",
                "this image format could not be converted",
            )
        })?
    } else {
        match crate::desktop::scale::shrink_for_model(&bytes) {
            Some(jpeg) => ("image/jpeg", jpeg),
            None => (mime, bytes),
        }
    };
    if bytes.len() > IMAGE_SEND_MAX_BYTES {
        return Err(problem(
            "10 MiB 를 넘는데 줄이지 못했습니다(화소가 5천만을 넘거나 읽을 수 없는 그림입니다). 크기를 줄여 다시 첨부하세요.",
            "It is larger than 10 MiB and could not be made smaller (over 50 million pixels, or unreadable). Make it smaller and attach it again.",
            "it is larger than 10 MiB and could not be made smaller",
        ));
    }
    let encoded = std::sync::Arc::new(base64::engine::general_purpose::STANDARD.encode(bytes));
    let out = (*encoded).clone();
    if let Ok(mut guard) = vision_b64_cache().lock() {
        guard.retain(|e| e.key.0 != key.0);
        guard.push(VisionCacheEntry { key, mime, b64: encoded, pages });
        let mut total: usize = guard.iter().map(|e| e.b64.len()).sum();
        while guard.len() > VISION_CACHE_MAX_ENTRIES || (guard.len() > 1 && total > VISION_CACHE_MAX_BYTES) {
            let removed = guard.remove(0);
            total = total.saturating_sub(removed.b64.len());
        }
    }
    Ok((mime, out, pages))
}

/// 이미지 파일 하나를 (MIME, Base64) 로 — 보낼 수 없으면 `None`.
pub(crate) fn load_image(path: &std::path::Path) -> Option<(&'static str, String)> {
    encode_image(path).ok().map(|(mime, b64, _)| (mime, b64))
}

/// 이 그림을 보내지 못하는 이유(사용자에게 보일 말). 보낼 수 있으면 `None`.
pub(crate) fn image_problem(path: &std::path::Path) -> Option<String> {
    encode_image(path).err().map(|(why, _)| why)
}

/// 보내지 못했거나 일부만 보낸 그림 — 모델에게 붙일 말과 사용자에게 알릴 말.
struct ImageNotice {
    model: String,
    /// `None` 이면 사용자가 스스로 끈 것이라 알리지 않는다.
    user: Option<String>,
}

fn unsent_notice(name: &str, why: &str, user_reason: Option<String>) -> ImageNotice {
    ImageNotice {
        // 모델이 본 것처럼 지어 답하지 않게 한다 (49차 BUG-031).
        model: format!("[Image not sent to you: {name} — {why}. You cannot see it; say so instead of guessing what it shows.]"),
        user: user_reason.map(|reason| {
            crate::i18n::tr(
                &format!("첨부한 그림 '{name}' 을 모델에 보내지 못했습니다. {reason}"),
                &format!("The attached image '{name}' was not sent to the model. {reason}"),
            )
        }),
    }
}

fn first_page_notice(name: &str, pages: u32) -> ImageNotice {
    ImageNotice {
        model: format!("[Only the first of {pages} pages of {name} was sent to you. You cannot see the other pages; say so if they are needed.]"),
        user: Some(crate::i18n::tr(
            &format!("첨부한 그림 '{name}' 은 {pages}장짜리라 첫 장만 모델에 보냈습니다. 다른 장이 필요하면 따로 저장해 첨부하세요."),
            &format!("The attached image '{name}' has {pages} pages; only the first was sent to the model. Save the other pages separately and attach them if needed."),
        )),
    }
}

fn image_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// 설정 때문에 보내지 않는 그림들.
fn withheld_images(text: &str, vision_setting: &Value) -> Vec<ImageNotice> {
    let off = vision_setting == "off" || vision_setting == &Value::Bool(false);
    attached_image_paths(text)
        .iter()
        .map(|path| {
            let why = if off { "image input is turned off in settings" } else { "images are not sent to a remote server unless image input is turned on" };
            let reason = (!off).then(|| {
                crate::i18n::tr(
                    "원격 서버에는 그림을 보내지 않았습니다. 보내려면 설정의 JSON 편집에서 visionInput 을 \"on\" 으로 바꾸세요.",
                    "Images were not sent to the remote server. To send them, set visionInput to \"on\" in the settings JSON.",
                )
            });
            unsent_notice(&image_name(path), why, reason)
        })
        .collect()
}

/// 같은 지시의 같은 그림은 한 번만 알린다(한 지시에 모델을 여러 번 부른다).
fn warn_image_not_sent(index: usize, line: &str) {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if seen.lock().map(|mut set| set.insert(format!("{index}\n{line}"))).unwrap_or(true) {
        eprintln!("connect-engine: {line}");
    }
}

/// 글에 든 `[Attachment: <path>]` 중 이미지 파일의 경로.
pub(crate) fn attached_image_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[Attachment:") {
        let after = &rest[start + 12..];
        let Some(end) = after.find(']') else { break };
        let path = after[..end].trim();
        if image_mime_for_path(std::path::Path::new(path)).is_some() {
            out.push(path.to_string());
        }
        rest = &after[end + 1..];
    }
    out
}

fn extract_attached_images(text: &str) -> (Vec<(&'static str, String)>, Vec<ImageNotice>) {
    let (mut images, mut notices) = (Vec::new(), Vec::new());
    for path in attached_image_paths(text) {
        match encode_image(std::path::Path::new(&path)) {
            Ok((mime, b64, pages)) => {
                images.push((mime, b64));
                if pages > 1 {
                    notices.push(first_page_notice(&image_name(&path), pages));
                }
            }
            Err((user, model)) => notices.push(unsent_notice(&image_name(&path), model, Some(user))),
        }
    }
    (images, notices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EngineId, Settings};

    fn stub_settings() -> Settings {
        let mut s = Settings::default();
        s.engine = EngineId::OpenaiCompat;
        s.base_url = "stub://default".into();
        s.model = "stub-model".into();
        s
    }

    /// 49차 BUG-036: 빈 답 때문에 뺀 끔 신호는 다음 지시에서 다시 싣는다.
    #[test]
    fn the_dropped_thinking_off_signal_comes_back_with_the_next_prompt() {
        let mut settings = Settings::default();
        settings.engine = EngineId::OpenaiCompat;
        settings.think = "off".into();
        let provider = Provider::connect(&settings);
        assert!(provider.drop_thinking_off());
        assert!(!provider.drop_thinking_off(), "already dropped");
        provider.restore_thinking_off();
        assert!(provider.drop_thinking_off(), "sent again after the next prompt");
    }

    /// 49차 BUG-076: 첫 응답 대기 안내는 지시마다 한 번이다.
    #[test]
    fn the_first_response_waiting_notice_is_given_once_until_the_next_prompt() {
        let limit = std::time::Duration::from_secs(30);
        reset_waiting_notice();
        assert!(note_waiting_for_first_response(limit, false));
        assert!(!note_waiting_for_first_response(limit, false), "not at every step");
        assert!(note_waiting_for_first_response(limit, true), "a retry after silence says so");
        reset_waiting_notice();
        assert!(note_waiting_for_first_response(limit, false));
        reset_waiting_notice();
    }

    /// 22차 QA(2026-12-05, BUG-002) — `think: "off"`가 OpenAI 호환(비-Anthropic) 서버에
    /// 명시적 비활성화 신호를 보내는지 확인한다. 이전엔 아무 필드도 안 보내 Qwen3/vLLM 같은
    /// 사고 기본 ON 서버의 사고가 그대로 돌았다.
    #[test]
    fn apply_generation_params_explicitly_disables_thinking_when_off() {
        let mut s = stub_settings();
        s.think = "off".into();
        let p = Provider::connect(&s);
        let mut body = json!({});
        p.apply_generation_params(&mut body, false);
        assert_eq!(body["reasoning_effort"], json!("none"));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(false));
    }

    /// 44차, 사용자 지정: 미설정 → 끔, 자동 → high, 최고 → xhigh, 나머지는 그대로.
    /// Anthropic 의 미설정은 사고를 켜지 않는다.
    #[test]
    fn think_setting_maps_to_reasoning_effort() {
        for (think, expected) in [("", "none"), ("off", "none"), ("auto", "high"), ("xhigh", "xhigh"), ("high", "high"), ("medium", "medium"), ("low", "low")] {
            let mut s = stub_settings();
            s.think = think.into();
            let mut body = json!({});
            Provider::connect(&s).apply_generation_params(&mut body, false);
            assert_eq!(body["reasoning_effort"], json!(expected), "{think:?}");
            assert_eq!(body.get("chat_template_kwargs").is_some(), expected == "none", "{think:?}");
        }
        let mut body = json!({});
        Provider::connect(&stub_settings()).apply_generation_params(&mut body, true);
        assert!(body.get("thinking").is_none() && body.get("reasoning_effort").is_none());
    }

    #[test]
    fn a_key_the_server_repeats_in_its_error_is_not_shown() {
        let mut s = stub_settings();
        s.api_key = Some("sk-secret-123".into());
        assert_eq!(Provider::connect(&s).without_key("Incorrect API key provided: sk-secret-123.".into()), "Incorrect API key provided: ***.");
        // 짧은 자리 표시(`x`, `none`)는 보통 낱말일 수 있다.
        s.api_key = Some("none".into());
        assert_eq!(Provider::connect(&s).without_key("none found".into()), "none found");
    }

    /// plan/41 Q-14: Anthropic 요청에는 `reasoning_effort` 를 싣지 않고, 모델을 바꾸면 에코 범위가 새로 계산된다.
    #[test]
    fn anthropic_body_has_no_reasoning_effort_and_set_model_rescopes_the_echo() {
        let mut s = stub_settings();
        s.reasoning_effort = Some("high".into());
        let mut body = json!({});
        Provider::connect(&s).apply_generation_params(&mut body, true);
        assert!(body.get("reasoning_effort").is_none(), "{body}");
        let mut body = json!({});
        Provider::connect(&s).apply_generation_params(&mut body, false);
        assert_eq!(body["reasoning_effort"], json!("high"), "OpenAI 호환 요청은 그대로");

        let mut p = Provider::connect(&stub_settings());
        let before = p.echo_scope().to_string();
        p.set_model("another-model");
        assert_ne!(p.echo_scope(), before, "모델이 바뀌었는데 에코 범위가 그대로다");
        let expected = crate::reasoning_echo::echo_scope(
            stub_settings().base_url.trim_end_matches('/'),
            "another-model",
            stub_settings().api_key.as_deref().unwrap_or(""),
        );
        assert_eq!(p.echo_scope(), expected);
    }

    /// 거부된 값은 low 로, low 도 거부되면 끔으로.
    #[test]
    fn rejected_effort_falls_back_to_low_then_off() {
        let mut s = stub_settings();
        s.think = "xhigh".into();
        let p = Provider::connect(&s);
        let sent = |p: &Provider| {
            let mut body = json!({});
            p.apply_generation_params(&mut body, false);
            (body["reasoning_effort"].clone(), body["chat_template_kwargs"]["enable_thinking"].clone())
        };
        let reject = |value: &str| p.effort_rejected.borrow_mut().push((s.model.clone(), value.to_string()));
        reject("xhigh");
        assert_eq!(sent(&p), (json!("low"), Value::Null));
        reject("low");
        assert_eq!(sent(&p), (json!("none"), json!(false)));
        reject("none");
        assert_eq!(sent(&p), (Value::Null, json!(false)));
    }

    /// qwen-code 비교조사(2026-12-05, plan/03 §3.3 2번) — OpenAI 호환(비-Anthropic) 요청에는
    /// 세션 안정 식별자(`echo_scope`)를 `prompt_cache_key`로, 로컬 서버용 `cache_prompt: true`
    /// 를 함께 보내야 vLLM/llama.cpp 류가 같은 요청을 같은 워커/캐시로 라우팅할 수 있다.
    #[test]
    fn apply_generation_params_sends_prompt_cache_key_and_cache_prompt_for_openai_compat() {
        let s = stub_settings();
        let p = Provider::connect(&s);
        let mut body = json!({});
        p.apply_generation_params(&mut body, false);
        assert_eq!(body["prompt_cache_key"], json!(p.echo_scope()));
        assert_eq!(body["cache_prompt"], json!(true));
    }

    /// `runtime.promptCache: false`로 끄면 `cache_prompt`를 보내지 않아야 한다(사용자가 명시적으로
    /// 거부한 것 — `prompt_cache_key`는 라우팅용이라 별개로 계속 보낸다).
    #[test]
    fn apply_generation_params_omits_cache_prompt_when_disabled() {
        let mut s = stub_settings();
        s.raw["runtime"] = json!({ "promptCache": false });
        let p = Provider::connect(&s);
        let mut body = json!({});
        p.apply_generation_params(&mut body, false);
        assert!(body.get("cache_prompt").is_none());
        assert_eq!(body["prompt_cache_key"], json!(p.echo_scope()));
    }

    /// Anthropic 쪽은 `cache_control` 앵커([`apply_prompt_cache_anchors`])를 따로 쓰므로
    /// `prompt_cache_key`/`cache_prompt`를 섞어 보내면 안 된다(그 서버가 모를 필드).
    #[test]
    fn apply_generation_params_does_not_send_openai_cache_fields_for_anthropic() {
        let s = stub_settings();
        let p = Provider::connect(&s);
        let mut body = json!({});
        p.apply_generation_params(&mut body, true);
        assert!(body.get("prompt_cache_key").is_none());
        assert!(body.get("cache_prompt").is_none());
    }

    /// CTX-06: 빈 id 와 턴마다 반복되던 텍스트 호출 id 는 수신 때 고유값을 받는다 — 결과 짝이 어긋나지 않게.
    #[test]
    fn ctx06_tool_call_ids_are_unique_across_turns() {
        let p = Provider::connect(&stub_settings());
        let tools = vec![json!({ "type": "function", "function": { "name": "read_file", "parameters": {} } })];
        let turn = |text: &str, ids: &[&str]| Turn {
            text: text.to_string(),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            cache_creation_input_tokens: 0,
            tool_calls: ids
                .iter()
                .map(|id| ToolCall { id: id.to_string(), name: "read_file".into(), input: json!({}) })
                .collect(),
            served_model: None,
            finish_reason: None,
        };
        let text = "read_file({\"path\": \"a\"}) read_file({\"path\": \"b\"})";
        let mut seen = std::collections::HashSet::new();
        for t in [turn(text, &[]), turn(text, &[]), turn("", &["", ""]), turn("", &["call_keep"])] {
            for tc in p.normalize_turn(t, &tools).tool_calls {
                assert!(!tc.id.is_empty());
                assert!(seen.insert(tc.id.clone()), "duplicate id {}", tc.id);
            }
        }
        assert_eq!(seen.len(), 7);
        assert!(seen.contains("call_keep"), "a server id is kept as is");
    }

    /// 8차 QA(M-RT-02, 2026-12-04): `normalize_turn`은 내장 도구 14종 별칭/snake_case 정규화를
    /// `mcp_<server>_<tool>` 브리지 호출에도 적용해, 서버명에 하이픈이 있으면
    /// (`to_snake_case`가 하이픈을 언더스코어로 바꾼다) 이름이 깨져 실제 서버로 보낼 도구를 못
    /// 찾고, 인자 키도 camelCase(`filePath`)가 스키마 조회 실패로 복원되지 않고 snake_case
    /// (`file_path`)로 영구 손상됐다. `mcp_` 로 시작하는 이름/인자는 그대로 통과해야 한다.
    #[test]
    fn normalize_turn_leaves_mcp_bridge_tool_calls_untouched() {
        let p = Provider::connect(&stub_settings());
        let turn = Turn {
            text: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            cache_creation_input_tokens: 0,
            tool_calls: vec![ToolCall {
                id: "tc-1".into(),
                name: "mcp_local-mcp_readfile".into(),
                input: json!({ "filePath": "hello.txt" }),
            }],
            served_model: None,
            finish_reason: Some("tool_calls".into()),
        };
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "mcp_local-mcp_readfile",
                "description": "[mcp:local-mcp] reads a file",
                "parameters": { "type": "object", "properties": { "filePath": { "type": "string" } } },
            }
        })];
        let normalized = p.normalize_turn(turn, &tools);
        assert_eq!(normalized.tool_calls[0].name, "mcp_local-mcp_readfile", "the hyphenated server name must survive untouched");
        assert_eq!(normalized.tool_calls[0].input, json!({ "filePath": "hello.txt" }), "camelCase arg keys must not be snake_cased for mcp bridge calls");
    }

    /// 플러그인 훅 안내문의 Claude Code 식 이름(`mcp__plugin_…__tool`)으로 낸 호출이 광고한 이름으로 실행되고,
    /// 인자 키는 그대로 보존된다. 광고하지 않은 이름은 건드리지 않는다.
    #[test]
    fn normalize_turn_resolves_claude_style_mcp_names() {
        let p = Provider::connect(&stub_settings());
        let call = |name: &str| ToolCall { id: "tc".into(), name: name.into(), input: json!({ "filePath": "a.txt" }) };
        let turn = Turn {
            text: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            cache_creation_input_tokens: 0,
            tool_calls: vec![call("mcp__plugin_context-mode_context-mode__ctx_resume"), call("mcp__nobody__nothing")],
            served_model: None,
            finish_reason: Some("tool_calls".into()),
        };
        let tools = vec![json!({
            "type": "function",
            "function": { "name": "mcp_context-mode_ctx_resume", "description": "", "parameters": { "type": "object" } }
        })];
        let normalized = p.normalize_turn(turn, &tools);
        assert_eq!(normalized.tool_calls[0].name, "mcp_context-mode_ctx_resume");
        assert_eq!(normalized.tool_calls[0].input, json!({ "filePath": "a.txt" }));
        assert_eq!(normalized.tool_calls[1].name, "mcp__nobody__nothing", "not advertised: left as is for the unknown-tool message");
    }

    /// 배선 검증 — 원본 규칙 (F-15): 학습(400) 전에는 게이트가 닫혀 본문이 바이트 동일하고,
    /// 영속 캐시 항목이 있을 때에만 열린다. 메모리는 도구 호출 id 단위로 기억된다 (리뷰 L-1).
    #[test]
    fn echo_gate_stays_closed_until_the_server_asks() {
        let p = Provider::connect(&stub_settings());
        // 학습 전 · 캐시 없음 — 게이트 닫힘 (어댑터에 조회를 넘기지 않는다).
        assert!(p.echo_scope_known().is_none());
        // 원본 `reasoningEchoScope` 가 주는 스코프는 sha256 hex 64 — 그 키로만 캐시가 열린다.
        assert_eq!(p.echo_scope().len(), 64);
        p.load_persisted_echo(&[crate::reasoning_echo::EchoRecord {
            scope: "f".repeat(64),
            tool_call_id: "tc-other".into(),
            text: "other scope — not mine".into(),
        }]);
        assert!(p.echo_scope_known().is_none(), "남의 scope 는 로드되지 않는다");
        p.load_persisted_echo(&[crate::reasoning_echo::EchoRecord {
            scope: p.echo_scope().to_string(),
            tool_call_id: "tc-1".into(),
            text: "step one".into(),
        }]);
        assert!(p.echo_scope_known().is_some(), "영속 캐시에 내 항목이 있으면 게이트가 열린다");
        // 서버가 400 으로 요구해 배운 경우 — 같은 run 에서 다시 400 을 받지 않는다.
        let p2 = Provider::connect(&stub_settings());
        p2.echo_required.set(true);
        assert!(p2.echo_scope_known().is_some());
    }

    #[tokio::test]
    async fn stub_echoes_user_message() {
        let p = Provider::connect(&stub_settings());
        let (tx, rx) = tokio::sync::watch::channel(false);
        let turn = p
            .chat(
                &[json!({ "role": "user", "content": "hello" })],
                &[],
                &rx,
            )
            .await
            .unwrap();
        let _ = tx;
        assert!(turn.text.contains("hello"));
        assert!(turn.tool_calls.is_empty());
    }

    #[tokio::test]
    async fn stub_calls_tool_when_tools_present() {
        let p = Provider::connect(&stub_settings());
        let (tx, rx) = tokio::sync::watch::channel(false);
        let turn = p
            .chat(
                &[json!({ "role": "user", "content": "hi" })],
                &[json!({ "name": "read_file" })],
                &rx,
            )
            .await
            .unwrap();
        let _ = tx;
        assert_eq!(turn.tool_calls.len(), 1);
        // 스텁의 기본 도구는 bash(승인 카드를 만들 수 있는 도구).
        assert_eq!(turn.tool_calls[0].name, "bash");
    }

    #[tokio::test]
    async fn stub_stops_after_tool_result() {
        // 도구 결과를 받은 뒤에는 더 이상 도구를 호출하지 않는다 — 무한 루프 방지.
        let p = Provider::connect(&stub_settings());
        let (tx, rx) = tokio::sync::watch::channel(false);
        let turn = p
            .chat(
                &[
                    json!({ "role": "user", "content": "hi" }),
                    json!({ "role": "assistant", "content": "" }),
                    json!({ "role": "tool", "tool_call_id": "stub-tc-1", "content": "ok" }),
                ],
                &[json!({ "name": "read_file" })],
                &rx,
            )
            .await
            .unwrap();
        let _ = tx;
        assert!(turn.tool_calls.is_empty());
        assert!(!turn.text.is_empty());
    }

    #[test]
    fn truncate_works() {
        assert_eq!(truncate("abc", 5), "abc");
        assert!(truncate("abcdefgh", 3).ends_with('…'));
    }

    #[test]
    fn prompt_cache_stats_ratio() {
        let mut s = PromptCacheStats::new();
        assert_eq!(s.cache_ratio(), 0.0);
        s.record(100, 40);
        s.record(100, 20);
        assert_eq!(s.requests, 2);
        assert_eq!(s.input_tokens, 200);
        assert_eq!(s.cached_tokens, 60);
        assert!((s.cache_ratio() - 0.3).abs() < 1e-9);
        let j = s.to_json();
        assert_eq!(j["requests"], 2);
        assert_eq!(j["cachedTokens"], 60);
    }

    #[test]
    fn test_adapt_openai_to_anthropic() {
        let messages = vec![
            json!({"role": "user", "content": "Hello"}),
            json!({"role": "assistant", "content": "Hi"}),
        ];
        let adapted = super::adapt_openai_to_anthropic(&messages);
        assert_eq!(adapted.len(), 2);
        assert_eq!(adapted[0]["role"], "user");
        assert_eq!(adapted[1]["role"], "assistant");
    }

    #[test]
    fn test_adapt_anthropic_to_openai() {
        let messages = vec![
            json!({"role": "user", "content": "Hello"}),
            json!({"role": "assistant", "content": "Hi"}),
        ];
        let adapted = super::adapt_anthropic_to_openai(&messages);
        assert_eq!(adapted.len(), 2);
        assert_eq!(adapted[0]["role"], "user");
        assert_eq!(adapted[1]["role"], "assistant");
    }

    #[test]
    fn test_resolve_served_model_known() {
        let model = super::resolve_served_model("gpt-4", "openai");
        assert_eq!(model.id, "gpt-4");
        assert_eq!(model.name, "GPT-4");
        assert_eq!(model.provider, "openai");
        assert_eq!(model.max_tokens, Some(8192));
        assert_eq!(model.context_window, Some(8192));
    }

    #[test]
    fn test_resolve_served_model_unknown() {
        let model = super::resolve_served_model("custom-model", "custom");
        assert_eq!(model.id, "custom-model");
        assert_eq!(model.name, "custom-model");
        assert_eq!(model.provider, "custom");
        assert_eq!(model.max_tokens, None);
        assert_eq!(model.context_window, None);
    }

    #[test]
    fn test_build_api_url() {
        assert_eq!(
            super::build_api_url("http://example.com", "/chat/completions"),
            "http://example.com/chat/completions"
        );
        assert_eq!(
            super::build_api_url("http://example.com/", "chat/completions"),
            "http://example.com/chat/completions"
        );
    }

    #[test]
    fn test_validate_url() {
        assert!(super::validate_url("http://example.com"));
        assert!(super::validate_url("https://example.com"));
        assert!(super::validate_url("stub://test"));
        assert!(!super::validate_url("example.com"));
        assert!(!super::validate_url("ftp://example.com"));
    }

    #[test]
    fn test_resolve_served_model_claude() {
        let model = super::resolve_served_model("claude-3-opus-20240229", "anthropic");
        assert_eq!(model.id, "claude-3-opus-20240229");
        assert_eq!(model.name, "Claude 3 Opus");
        assert_eq!(model.provider, "anthropic");
        assert_eq!(model.max_tokens, Some(4096));
        assert_eq!(model.context_window, Some(200000));
    }

    #[test]
    fn test_resolve_served_model_llama() {
        let model = super::resolve_served_model("llama-3.1-70b", "ollama");
        assert_eq!(model.id, "llama-3.1-70b");
        assert_eq!(model.name, "Llama 3.1 70B");
        assert_eq!(model.provider, "ollama");
        assert_eq!(model.max_tokens, Some(8192));
        assert_eq!(model.context_window, Some(131072));
    }

    #[test]
    fn test_api_key_headers() {
        let header = super::api_key_header(Some("test-key"));
        assert_eq!(header.as_ref().unwrap().0, "Authorization");
        assert_eq!(header.as_ref().unwrap().1, "Bearer test-key");
        assert!(super::api_key_header(None).is_none());

        let header = super::anthropic_api_key_header(Some("test-key"));
        assert_eq!(header.as_ref().unwrap().0, "x-api-key");
        assert_eq!(header.as_ref().unwrap().1, "test-key");
        assert!(super::anthropic_api_key_header(None).is_none());
    }

    #[test]
    fn expand_vision_messages_encodes_openai_and_anthropic_blocks() {
        let dir = std::env::temp_dir().join(format!("connect-vis-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("sample.png");
        std::fs::write(&img, [0x89u8, b'P', b'N', b'G', 1, 2, 3, 4]).unwrap();
        let msgs = vec![json!({
            "role": "user",
            "content": format!("Describe this\n[Attachment: {}]", img.display())
        })];

        // 로컬 서버(auto) → OpenAI image_url 블록 변환
        let oai = super::expand_vision_messages(&msgs, "http://127.0.0.1:8000/v1", &json!("auto"), false);
        let blocks = oai[0]["content"].as_array().expect("multimodal array");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1]["type"], "image_url");
        assert!(blocks[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));

        // Anthropic base64 image 블록 변환
        let ant = super::expand_vision_messages(&msgs, "http://127.0.0.1:8000/v1", &json!("auto"), true);
        let ablocks = ant[0]["content"].as_array().expect("anthropic multimodal array");
        assert_eq!(ablocks[0]["type"], "image");
        assert_eq!(ablocks[0]["source"]["media_type"], "image/png");

        // 원격 서버(auto) 또는 off → 텍스트 원문 유지(동의 전 전송 금지)
        let blocked = super::expand_vision_messages(&msgs, "https://api.example.com/v1", &json!("auto"), false);
        assert!(blocked[0]["content"].is_string());
        let off = super::expand_vision_messages(&msgs, "http://127.0.0.1:8000/v1", &json!("off"), false);
        assert!(off[0]["content"].is_string());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn attach_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-vis-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 24비트 BMP.
    fn bmp(width: u32, height: u32) -> Vec<u8> {
        let stride = (width as usize * 3).div_ceil(4) * 4;
        let size = 54 + stride * height as usize;
        let mut out = vec![0u8; size];
        out[..2].copy_from_slice(b"BM");
        out[2..6].copy_from_slice(&(size as u32).to_le_bytes());
        out[10..14].copy_from_slice(&54u32.to_le_bytes());
        out[14..18].copy_from_slice(&40u32.to_le_bytes());
        out[18..22].copy_from_slice(&width.to_le_bytes());
        out[22..26].copy_from_slice(&height.to_le_bytes());
        out[26..28].copy_from_slice(&1u16.to_le_bytes());
        out[28..30].copy_from_slice(&24u16.to_le_bytes());
        out
    }

    /// 49차 BUG-031: BMP 는 PNG 로 바꿔 보내고, 10 MiB 를 넘는 그림은 줄인 뒤에 한도를 본다.
    #[cfg(windows)]
    #[test]
    fn bitmaps_and_very_large_pictures_are_converted_before_the_size_limit() {
        let dir = attach_dir();
        let small = dir.join("small.bmp");
        std::fs::write(&small, bmp(4, 3)).unwrap();
        assert_eq!(load_image(&small).expect("a small BMP is sent").0, "image/png");
        let large = dir.join("large.bmp");
        std::fs::write(&large, bmp(2400, 1600)).unwrap();
        assert!(std::fs::metadata(&large).unwrap().len() > 10 * 1024 * 1024);
        let (mime, b64) = load_image(&large).expect("a large picture is made smaller first");
        assert_eq!(mime, "image/png");
        assert!(b64.len() < 2 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 무압축 회색조 TIFF — `pages` 장, 각 장에 방향 표지.
    #[cfg(windows)]
    fn tiff(width: u16, height: u16, pages: usize, orientation: u16) -> Vec<u8> {
        let mut out = b"II*\0".to_vec();
        out.extend(8u32.to_le_bytes());
        for page in 0..pages {
            let data = out.len() + 2 + 9 * 12 + 4;
            let len = usize::from(width) * usize::from(height);
            let entries: [(u16, u16, u32); 9] = [
                (256, 3, width.into()),
                (257, 3, height.into()),
                (258, 3, 8),
                (259, 3, 1),
                (262, 3, 1),
                (273, 4, data as u32),
                (274, 3, orientation.into()),
                (278, 3, height.into()),
                (279, 4, len as u32),
            ];
            out.extend(9u16.to_le_bytes());
            for (tag, kind, value) in entries {
                out.extend(tag.to_le_bytes());
                out.extend(kind.to_le_bytes());
                out.extend(1u32.to_le_bytes());
                out.extend(value.to_le_bytes());
            }
            let next = if page + 1 == pages { 0 } else { (data + len) as u32 };
            out.extend(next.to_le_bytes());
            out.resize(data + len, 128);
        }
        out
    }

    #[cfg(windows)]
    fn png(width: u32, height: u32) -> Vec<u8> {
        let rgb = vec![90u8; (width * height * 3) as usize];
        crate::cowork::encode_png_rgb(width, height, &rgb, crate::cowork::PngFilter::Sub, flate2::Compression::fast()).unwrap()
    }

    /// 보낸 그림의 (바이트, 가로, 세로).
    #[cfg(windows)]
    fn sent(path: &std::path::Path) -> (Vec<u8>, u32, u32) {
        use base64::Engine as _;
        let (_, b64) = load_image(path).expect("sent");
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
        let (w, h) = crate::desktop::scale::pixel_size(&bytes).expect("a picture");
        (bytes, w, h)
    }

    #[cfg(windows)]
    #[test]
    fn an_icon_sends_its_largest_picture_and_the_content_decides_the_format() {
        let dir = attach_dir();
        let (small, large) = (png(16, 16), png(48, 48));
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        let mut at = 6 + 2 * 16;
        for (edge, data) in [(16u8, &small), (48, &large)] {
            ico.extend([edge, edge, 0, 0, 1, 0, 32, 0]);
            ico.extend((data.len() as u32).to_le_bytes());
            ico.extend((at as u32).to_le_bytes());
            at += data.len();
        }
        ico.extend([small, large].concat());
        let file = dir.join("app.ico");
        std::fs::write(&file, ico).unwrap();
        assert_eq!(sent(&file).1, 48);

        // 이름만 .png 인 BMP 는 PNG 로 바꿔 보낸다.
        let renamed = dir.join("renamed.png");
        std::fs::write(&renamed, bmp(4, 3)).unwrap();
        assert!(sent(&renamed).0.starts_with(b"\x89PNG"));

        // 알파가 전부 0 인 32비트 BMP 는 흰 그림이 아니다.
        let mut clear = bmp(4, 3);
        clear.resize(54, 0);
        clear[28] = 32;
        clear.extend([10u8, 200, 30, 0].repeat(12));
        let file = dir.join("clear.bmp");
        std::fs::write(&file, clear).unwrap();
        let (_, _, pixels) = crate::desktop::windows::wic::decode(&sent(&file).0, 0, 0).unwrap();
        assert_eq!(&pixels[..3], &[10, 200, 30]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_tiff_is_turned_upright_and_its_other_pages_are_mentioned() {
        let dir = attach_dir();
        let file = dir.join("scan.tif");
        std::fs::write(&file, tiff(40, 20, 3, 6)).unwrap();
        let (_, w, h) = sent(&file);
        assert_eq!((w, h), (20, 40));
        let msgs = vec![json!({ "role": "user", "content": format!("read it\n[Attachment: {}]", file.display()) })];
        let out = super::expand_vision_messages(&msgs, "http://127.0.0.1:8000/v1", &json!("auto"), false);
        let text = out[0]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("first of 3 pages of scan.tif"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_with_too_many_pixels_is_refused_even_when_the_file_is_small() {
        let dir = attach_dir();
        let file = dir.join("huge.png");
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(30_000u32.to_be_bytes());
        bytes.extend(30_000u32.to_be_bytes());
        bytes.extend([1, 0, 0, 0, 0]);
        std::fs::write(&file, bytes).unwrap();
        assert!(load_image(&file).is_none());
        let msgs = vec![json!({ "role": "user", "content": format!("what?\n[Attachment: {}]", file.display()) })];
        let out = super::expand_vision_messages(&msgs, "http://127.0.0.1:8000/v1", &json!("auto"), false);
        let text = out[0]["content"].as_str().expect("stays text");
        assert!(text.contains("more than 50 million pixels"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-031: 보내지 못한 그림은 모델에게도 알린다 — 본 것처럼 답하지 않게.
    #[test]
    fn a_picture_that_cannot_be_sent_is_said_so_to_the_model() {
        let dir = attach_dir();
        let broken = dir.join("broken.png");
        std::fs::write(&broken, vec![7u8; 11 * 1024 * 1024]).unwrap();
        let msgs = vec![json!({ "role": "user", "content": format!("what is it?\n[Attachment: {}]", broken.display()) })];
        for (url, setting) in [
            ("http://127.0.0.1:8000/v1", "auto"),
            ("https://api.example.com/v1", "auto"),
            ("http://127.0.0.1:8000/v1", "off"),
        ] {
            let out = super::expand_vision_messages(&msgs, url, &json!(setting), false);
            let text = out[0]["content"].as_str().expect("stays text");
            assert!(text.starts_with("what is it?") && text.contains("[Image not sent to you: broken.png"), "{url} {setting}: {text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── plan_skydive P0: 스크린샷 표지 → 이미지 블록 ──
    fn staged_marker(tag: &str) -> String {
        let id = crate::desktop::image_store::put("image/png", tag.to_string(), 4, 2);
        crate::desktop::image_store::marker(&id, 4, 2)
    }

    #[test]
    fn desktop_marker_becomes_openai_image_block() {
        let _g = crate::desktop::image_store::test_lock();
        let m = staged_marker("QUJD");
        let out = expand_desktop_images(vec![json!({ "role": "user", "content": m })], false);
        let blocks = out[0]["content"].as_array().expect("multimodal array");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[1]["type"], "image_url");
        assert_eq!(blocks[1]["image_url"]["url"], "data:image/png;base64,QUJD");
    }

    #[test]
    fn provider_expands_tool_markers_like_screenshots() {
        let _g = crate::desktop::image_store::test_lock();
        let id = crate::desktop::image_store::put("image/jpeg", "QUJD".to_string(), 4, 2);
        let m = crate::desktop::image_store::tool_marker(&id, 4, 2);
        let openai = expand_desktop_images(vec![json!({ "role": "user", "content": m.clone() })], false);
        assert_eq!(openai[0]["content"][1]["image_url"]["url"], "data:image/jpeg;base64,QUJD");
        let anthropic = expand_desktop_images(vec![json!({ "role": "user", "content": m })], true);
        assert_eq!(anthropic[0]["content"][0]["source"]["data"], "QUJD");
        assert_eq!(anthropic[0]["content"][0]["source"]["media_type"], "image/jpeg");
        // 표지가 없는 대화는 입력 그대로다(요청 바이트 불변).
        let plain = vec![json!({ "role": "user", "content": "[Tool Image omitted — x]" })];
        assert_eq!(expand_desktop_images(plain.clone(), false), plain);
    }

    #[test]
    fn desktop_marker_becomes_anthropic_image_block() {
        let _g = crate::desktop::image_store::test_lock();
        let m = staged_marker("QUJD");
        let out = expand_desktop_images(vec![json!({ "role": "user", "content": m })], true);
        let blocks = out[0]["content"].as_array().expect("multimodal array");
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["source"]["type"], "base64");
        assert_eq!(blocks[0]["source"]["data"], "QUJD");
        assert_eq!(blocks[1]["type"], "text");
    }

    #[test]
    fn evicted_marker_stays_text() {
        let _g = crate::desktop::image_store::test_lock();
        crate::desktop::image_store::clear_for_test();
        let m = staged_marker("QUJD");
        crate::desktop::image_store::clear_for_test();
        let msgs = vec![json!({ "role": "user", "content": m.clone() })];
        for anthropic in [false, true] {
            let out = expand_desktop_images(msgs.clone(), anthropic);
            // 글자 메시지 그대로이고, 그림이 없다는 안내만 뒤에 붙는다.
            let text = out[0]["content"].as_str().expect("stays a string");
            assert!(text.starts_with(&m) && text.contains("no longer available"), "{text}");
        }
    }

    #[test]
    fn anthropic_payload_keeps_image_after_tool_result() {
        let _g = crate::desktop::image_store::test_lock();
        let m = staged_marker("QUJD");
        let msgs = vec![
            json!({ "role": "user", "content": "look at the screen" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [
                { "id": "call_1", "type": "function", "function": { "name": "desktop_screenshot", "arguments": "{}" } }
            ] }),
            json!({ "role": "tool", "tool_call_id": "call_1", "content": "{\"ok\":true}" }),
            json!({ "role": "user", "content": m }),
        ];
        let expanded = expand_desktop_images(msgs, true);
        let (_system, out, _tools) = build_anthropic_payload(&expanded, &[]);
        let text = serde_json::to_string(&out).unwrap();
        assert!(text.contains("\"tool_result\""), "tool_result 짝이 유지된다: {text}");
        assert!(text.contains("\"type\":\"image\""), "image 블록이 남는다: {text}");
        assert!(text.contains("QUJD"));
    }

    #[test]
    fn no_marker_means_identical_messages() {
        let msgs = vec![
            json!({ "role": "system", "content": "s" }),
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [
                { "id": "c", "type": "function", "function": { "name": "bash", "arguments": "{}" } } ] }),
            json!({ "role": "tool", "tool_call_id": "c", "content": "{}" }),
            json!({ "role": "user", "content": [{ "type": "text", "text": "multi" }] }),
        ];
        for anthropic in [false, true] {
            let out = expand_desktop_images(msgs.clone(), anthropic);
            assert_eq!(out, msgs);
            // 요청 본문이 바이트 단위로 같다 (S0-7).
            assert_eq!(serde_json::to_string(&out).unwrap(), serde_json::to_string(&msgs).unwrap());
        }
    }

    #[test]
    fn remote_auto_vision_leaves_marker_as_text() {
        let _g = crate::desktop::image_store::test_lock();
        let m = staged_marker("QUJD");
        let msgs = vec![json!({ "role": "user", "content": m })];
        let remote = maybe_expand_desktop_images(msgs.clone(), "https://api.example.com/v1", &json!("auto"), false);
        assert_eq!(remote, msgs, "원격 + auto 면 화면이 나가지 않는다");
        let local = maybe_expand_desktop_images(msgs.clone(), "http://127.0.0.1:8000/v1", &json!("auto"), false);
        assert!(local[0]["content"].is_array());
        let off = maybe_expand_desktop_images(msgs.clone(), "http://127.0.0.1:8000/v1", &json!("off"), false);
        assert_eq!(off, msgs);
    }

    async fn spawn_http_once(raw_response: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(raw_response.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://127.0.0.1:{}/v1", addr.port())
    }

    /// 연결은 받아 주지만 응답을 영원히 보내지 않는 서버 — `req.send()` 가 헤더를
    /// 기다리며 멈춰 있는 상태를 재현한다.
    async fn spawn_http_hang() -> (String, tokio::sync::oneshot::Sender<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (close_tx, close_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            if let Ok((sock, _)) = listener.accept().await {
                let _ = close_rx.await;
                drop(sock);
            }
        });
        (format!("http://127.0.0.1:{}/v1", addr.port()), close_tx)
    }

    #[tokio::test]
    async fn sh02_stop_during_header_wait_cancels_immediately_instead_of_waiting_for_the_full_timeout() {
        // SH-02(코드감사 2026-12-01): `req.send()`가 취소를 보지 않아, 서버가 응답 헤더를
        // 영원히 안 보내면 중지를 눌러도 최대 request_timeout_ms(기본 120초)만큼 멈췄다.
        let (base_url, _keep_open) = spawn_http_hang().await;
        let mut s = stub_settings();
        s.base_url = base_url;
        s.request_timeout_ms = 120_000;
        let p = Provider::connect(&s);
        let (tx, rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let _ = tx.send(true);
        });
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            p.chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None),
        )
        .await;
        let elapsed = started.elapsed();
        assert!(result.is_ok(), "cancellation must unblock the call well before the outer 5s test timeout, not hang for 120s");
        assert!(result.unwrap().is_err(), "cancelled request must return an error, not a fabricated success");
        assert!(elapsed < std::time::Duration::from_secs(3), "took {elapsed:?}, should return almost immediately after cancel");
    }

    #[tokio::test]
    async fn probe_rejects_http_200_invalid_json() {
        let base_url = spawn_http_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{not-valid-json!",
        )
        .await;
        let mut s = stub_settings();
        s.base_url = base_url;
        let p = Provider::connect(&s);
        let r = p.probe().await;
        assert!(!r.reachable);
        assert!(r.error.unwrap_or_default().contains("invalid JSON"));
    }

    #[tokio::test]
    async fn openai_chat_errors_on_truncated_sse_text() {
        let body = "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\ndata: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let base_url = spawn_http_once(Box::leak(resp.into_boxed_str())).await;
        let mut s = stub_settings();
        s.base_url = base_url;
        let p = Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let err = p
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .err()
            .expect("truncated sse must fail");
        assert!(err.to_string().contains("truncated"), "got: {err}");
    }

    /// 44차 QA: `reasoning_effort` 를 거부하는 서버에는 `low` 로 다시 보내고, 다음 요청부터 `low` 를 쓴다.
    #[tokio::test]
    async fn a_rejected_reasoning_effort_is_dropped_and_remembered() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<Option<&str>>();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    request.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head
                        .lines()
                        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if body.len() >= length || n == 0 {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request).into_owned();
                let sent = ["medium", "low"].into_iter().find(|v| text.contains(&format!("\"reasoning_effort\":\"{v}\"")));
                let _ = seen_tx.send(sent);
                // 이 서버는 `medium` 만 거부한다.
                let (status, kind, body) = if sent == Some("medium") {
                    ("500 Internal Server Error", "application/json", "{\"error\":{\"message\":\"Jinja Exception: Unexpected reasoning effort medium.\"}}")
                } else {
                    ("200 OK", "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
                };
                let reply = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        let mut s = stub_settings();
        s.base_url = base_url;
        s.think = "medium".into();
        let p = Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let message = [json!({ "role": "user", "content": "hi" })];
        for _ in 0..2 {
            let turn = p.chat_stream(&message, &[], &rx, None).await.expect("answered with the fallback effort");
            assert_eq!(turn.text, "ok");
        }
        let mut sent = Vec::new();
        while let Ok(v) = seen.try_recv() {
            sent.push(v);
        }
        assert_eq!(sent, [Some("medium"), Some("low"), Some("low")], "rejected once, then low");
        assert!(!rejects_reasoning_effort(401, "reasoning_effort"));
        assert!(!rejects_reasoning_effort(500, "reasoning_content is required"));
    }

    #[tokio::test]
    async fn openai_chat_surfaces_retry_after_header_in_the_error_message() {
        let body = "{\"error\":{\"message\":\"slow down\"}}";
        let resp = format!(
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 20\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let base_url = spawn_http_once(Box::leak(resp.into_boxed_str())).await;
        let mut s = stub_settings();
        s.base_url = base_url;
        let p = Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let err = p
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .err()
            .expect("429 must fail");
        assert_eq!(crate::recovery::parse_retry_after_secs(&err.to_string()), Some(20), "got: {err}");
        assert_eq!(crate::recovery::FailureKind::from_error(&err.to_string()), crate::recovery::FailureKind::RateLimited);
    }

    #[tokio::test]
    async fn openai_chat_errors_on_truncated_sse_tool_args() {
        let body = concat!(
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"tc1\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"path\\\":\\\"a\"}}]}}]}\n\n",
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let base_url = spawn_http_once(Box::leak(resp.into_boxed_str())).await;
        let mut s = stub_settings();
        s.base_url = base_url;
        let p = Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let err = p
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .err()
            .expect("malformed tool args must fail");
        assert!(err.to_string().contains("truncated"), "got: {err}");
    }

    #[tokio::test]
    async fn openai_chat_captures_served_model_and_accepts_finish_reason_without_done() {
        let body = concat!(
            "data: {\"id\":\"1\",\"model\":\"other-model-99\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: {\"id\":\"1\",\"model\":\"other-model-99\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let base_url = spawn_http_once(Box::leak(resp.into_boxed_str())).await;
        let mut s = stub_settings();
        s.base_url = base_url;
        let p = Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let turn = p
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .unwrap();
        assert_eq!(turn.text, "ok");
        assert_eq!(turn.served_model.as_deref(), Some("other-model-99"));
        assert_eq!(turn.finish_reason.as_deref(), Some("stop"));
        assert!(!turn.is_truncated());
    }

    #[tokio::test]
    async fn openai_chat_preserves_finish_reason_length_as_truncated() {
        let body = concat!(
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half \"}}]}\n\n",
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let base_url = spawn_http_once(Box::leak(resp.into_boxed_str())).await;
        let mut s = stub_settings();
        s.base_url = base_url;
        let p = Provider::connect(&s);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let turn = p
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .unwrap();
        assert_eq!(turn.text, "half ");
        assert_eq!(turn.finish_reason.as_deref(), Some("length"));
        assert!(turn.is_truncated());
    }

    #[test]
    fn anthropic_payload_drops_blank_text_and_flags_failed_results() {
        let messages = vec![
            json!({ "role": "user", "content": "go" }),
            json!({ "role": "assistant", "content": "\n\n", "tool_calls": [
                { "id": "t1", "function": { "name": "read_file", "arguments": "{\"path\":\"nope\"}" } },
                { "id": "t2", "function": { "name": "read_file", "arguments": "{\"path\":\"ok\"}" } },
                { "id": "t3", "function": { "name": "bash", "arguments": "{}" } }
            ]}),
            json!({ "role": "tool", "tool_call_id": "t1", "content": "{\"ok\":false,\"error\":\"missing\"}" }),
            json!({ "role": "tool", "tool_call_id": "t2", "content": "{\"content\":\"ok: false\"}" }),
            json!({ "role": "tool", "tool_call_id": "t3", "content": "Permission denied by user." }),
            json!({ "role": "assistant", "content": "   " }),
            json!({ "role": "user", "content": [{ "type": "text", "text": " " }] }),
            json!({ "role": "user", "content": "next" }),
        ];
        let (_, out, _) = build_anthropic_payload(&messages, &[]);
        let blank = out.iter().flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
            .any(|b| is_blank_text_block(&b));
        assert!(!blank, "{out:?}");
        let assistant = out[1]["content"].as_array().unwrap();
        assert_eq!(assistant.len(), 3, "도구 호출만 남는다: {assistant:?}");
        let results = out[2]["content"].as_array().unwrap();
        assert_eq!(results[0]["is_error"], true);
        assert!(results[1].get("is_error").is_none());
        assert_eq!(results[2]["is_error"], true);
        assert_eq!(out.len(), 3, "빈 assistant · user 는 보내지 않는다: {out:?}");
    }

    #[test]
    fn build_anthropic_payload_converts_system_tools_and_tool_results() {
        let msgs = vec![
            json!({ "role": "system", "content": "Be concise." }),
            json!({ "role": "user", "content": "Read a.txt and b.txt" }),
            json!({
                "role": "assistant",
                "content": "Checking both.",
                "tool_calls": [
                    { "id": "tc_1", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" } },
                    { "id": "tc_2", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"b.txt\"}" } }
                ]
            }),
            json!({ "role": "tool", "tool_call_id": "tc_1", "content": "alpha" }),
            json!({ "role": "tool", "tool_call_id": "tc_2", "content": "beta" }),
        ];
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
            }
        })];
        let (sys, out_msgs, out_tools) = build_anthropic_payload(&msgs, &tools);
        assert_eq!(sys.as_deref(), Some("Be concise."));
        assert_eq!(out_msgs.len(), 3, "parallel tool results must merge into one user msg");
        assert_eq!(out_msgs[1]["role"], "assistant");
        assert_eq!(out_msgs[1]["content"][1]["type"], "tool_use");
        assert_eq!(out_msgs[1]["content"][1]["input"]["path"], "a.txt");
        assert_eq!(out_msgs[2]["role"], "user");
        assert_eq!(out_msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(out_msgs[2]["content"][1]["tool_use_id"], "tc_2");
        assert_eq!(out_tools[0]["name"], "read_file");
        assert!(out_tools[0].get("input_schema").is_some());
        assert!(out_tools[0].get("function").is_none());
    }

    #[test]
    fn apply_prompt_cache_anchors_does_nothing_when_cache_is_off() {
        let mut tools = vec![json!({ "name": "read_file" })];
        let mut msgs = vec![json!({ "role": "user", "content": "hi" })];
        apply_prompt_cache_anchors(&mut tools, &mut msgs, None);
        assert!(tools[0].get("cache_control").is_none());
        assert_eq!(msgs[0]["content"], json!("hi"));
    }

    #[test]
    fn apply_prompt_cache_anchors_marks_last_tool_and_last_message_content_block() {
        let cc = json!({ "type": "ephemeral" });
        let mut tools = vec![json!({ "name": "read_file" }), json!({ "name": "write_file" })];
        let mut msgs = vec![
            json!({ "role": "user", "content": "first" }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "second" }] }),
        ];
        apply_prompt_cache_anchors(&mut tools, &mut msgs, Some(&cc));
        // 첫 도구는 손대지 않고 마지막 도구에만 cache_control.
        assert!(tools[0].get("cache_control").is_none());
        assert_eq!(tools[1]["cache_control"], cc);
        // 문자열 content 였던 메시지는 그대로 두고(앞쪽), 마지막 메시지만 블록화+마킹.
        assert_eq!(msgs[0]["content"], json!("first"));
        assert_eq!(msgs[1]["content"][0]["cache_control"], cc);
        assert_eq!(msgs[1]["content"][0]["text"], "second");
    }

    #[test]
    fn apply_prompt_cache_anchors_converts_a_trailing_string_content_message_into_a_block() {
        let cc = json!({ "type": "ephemeral", "ttl": "1h" });
        let mut tools: Vec<Value> = vec![];
        let mut msgs = vec![json!({ "role": "user", "content": "plain string content" })];
        apply_prompt_cache_anchors(&mut tools, &mut msgs, Some(&cc));
        assert_eq!(msgs[0]["content"][0]["type"], "text");
        assert_eq!(msgs[0]["content"][0]["text"], "plain string content");
        assert_eq!(msgs[0]["content"][0]["cache_control"], cc);
    }

    #[tokio::test]
    async fn wait_cancelled_ignores_false_reset_and_fires_on_true() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        // Simulate daemon turn reset before cloned receiver starts awaiting.
        let _ = tx.send(false);
        let timed_out = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            wait_cancelled(&rx),
        )
        .await;
        assert!(timed_out.is_err(), "send(false) must NOT trigger wait_cancelled");

        let rx2 = rx.clone();
        let h = tokio::spawn(async move {
            wait_cancelled(&rx2).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let _ = tx.send(true);
        tokio::time::timeout(std::time::Duration::from_millis(250), h)
            .await
            .expect("send(true) must resolve wait_cancelled promptly")
            .unwrap();
    }

    /// 한 요청을 받아 `headers_after` 뒤에 JSON 헤더를 보내는 서버. `body` 가 비면 본문을 멈춘다.
    async fn spawn_plain_json_server(headers_after: std::time::Duration, body: &'static str) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut s, _)) = listener.accept().await else { return };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            tokio::time::sleep(headers_after).await;
            let length = if body.is_empty() { 100 } else { body.len() };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}");
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.flush().await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        addr
    }

    /// plan/45 F-07: 스트리밍 없는 다시 시도는 생성이 끝나야 헤더가 온다 — 첫 토큰 한도로 끊지 않는다.
    #[tokio::test]
    async fn a_non_streaming_retry_may_answer_later_than_the_first_token_limit() {
        let answer = r#"{"choices":[{"message":{"role":"assistant","content":"slow answer"},"finish_reason":"stop"}]}"#;
        let addr = spawn_plain_json_server(std::time::Duration::from_millis(2_500), answer).await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        settings.raw["runtime"]["firstTokenTimeoutMs"] = json!(1000);
        let provider = Provider::connect(&settings);
        provider.prepare_retry("provider stream truncated: connection closed");
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let turn = provider.chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None).await.expect("answer");
        assert_eq!(turn.text, "slow answer");
    }

    /// plan/45 F-07: 헤더만 보내고 본문을 멈춘 서버에서 끝없이 기다리지 않는다.
    #[tokio::test]
    async fn a_non_streaming_body_that_stalls_times_out() {
        let addr = spawn_plain_json_server(std::time::Duration::ZERO, "").await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        settings.request_timeout_ms = 1_000;
        let provider = Provider::connect(&settings);
        provider.prepare_retry("provider stream truncated: connection closed");
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let messages = [json!({ "role": "user", "content": "hi" })];
        let res = tokio::time::timeout(std::time::Duration::from_secs(10), provider.chat_stream(&messages, &[], &rx, None))
            .await
            .expect("a stalled body must not hang the request");
        assert!(res.err().expect("error").to_string().contains("response body timeout"));
    }

    #[tokio::test]
    async fn first_token_timeout_ms_triggers_before_stream_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                // Accept connection and stall intentionally without sending HTTP response.
                let _ = tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                drop(s);
            }
        });
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        settings.request_timeout_ms = 60_000;
        settings.raw["runtime"]["firstTokenTimeoutMs"] = json!(1000);
        let provider = Provider::connect(&settings);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let err = provider
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .err()
            .expect("should hit firstTokenTimeoutMs");
        assert!(
            err.to_string().contains("first token timeout"),
            "unexpected error: {err}"
        );
        srv.abort();
    }

    /// E-1(QA 3차): 키가 없으면 스키마 기본값(300초)으로 제한한다 — 예전 폴백 0 은 무제한 대기였다.
    /// 사용자가 명시한 0 은 여전히 무제한이다.
    #[test]
    fn e1_first_token_timeout_defaults_to_schema_value_when_key_is_absent() {
        let mut settings = crate::config::Settings::default();
        assert_eq!(first_token_timeout_ms(&settings), DEFAULT_FIRST_TOKEN_TIMEOUT_MS);
        assert_eq!(
            DEFAULT_FIRST_TOKEN_TIMEOUT_MS,
            crate::schema::SettingsSchema::default().runtime.first_token_timeout_ms,
            "engine fallback must match the documented schema default"
        );
        settings.raw["runtime"]["firstTokenTimeoutMs"] = json!(0);
        assert_eq!(first_token_timeout_ms(&settings), 0, "explicit 0 keeps meaning unlimited");
        settings.raw["runtime"]["firstTokenTimeoutMs"] = json!(1234);
        assert_eq!(first_token_timeout_ms(&settings), 1234);
    }

    /// 긴 대화를 읽는 서버에는 프롬프트 크기만큼 더 준다. 짧게 정한 한도와 무제한은 그대로다.
    #[test]
    fn first_token_limit_grows_with_the_prompt_but_never_past_the_lifetime() {
        let limit = |base, tokens| first_token_body_limit_ms(base, tokens, 1_800_000);
        assert_eq!(limit(300_000, 0), 300_000);
        assert_eq!(limit(300_000, 187_500), 1_550_000);
        assert_eq!(limit(300_000, 1_000_000), 1_800_000);
        assert_eq!(limit(3_600_000, 1_000_000), 3_600_000, "a longer explicit limit wins");
        assert_eq!(limit(60_000, 187_500), 60_000, "a shorter explicit limit wins");
        assert_eq!(limit(0, 187_500), 0);
    }

    /// 실사용(2026-12-24): 서버는 5초마다 keep-alive 를 보내며 18만 토큰을 읽고 있었는데 300초에 끊고 세 번 다시 보냈다.
    #[tokio::test(start_paused = true)]
    async fn an_alive_server_is_waited_for_and_a_silent_one_is_not() {
        let settings = crate::config::Settings::default();
        let body = json!({ "messages": [{ "role": "user", "content": "a".repeat(600_000) }] });
        let sent_at = tokio::time::Instant::now();
        let base = Some(std::time::Duration::from_secs(300));
        let mut wait = StreamWait::new(&settings, base, sent_at, &body);
        let secs = std::time::Duration::from_secs;
        assert_eq!(wait.next().unwrap(), (secs(300), WaitCap::Silent), "silence is cut at the configured limit, not at the 120s idle limit");
        // 신호가 이어지는 동안 300초를 넘겨도 끊지 않는다.
        for _ in 0..80 {
            tokio::time::advance(secs(5)).await;
            wait.waited += secs(5);
            assert!(wait.next().unwrap().0 > secs(5));
        }
        // 약 15만 토큰 → 300 + 1,000초.
        tokio::time::advance(secs(880)).await;
        let (left, cap) = wait.next().unwrap();
        assert!(cap == WaitCap::FirstToken && left < secs(30), "{left:?} {cap:?}");
        let message = wait.error(cap).to_string();
        assert!(message.starts_with("first token timeout after 1300") && message.contains(SERVER_CONNECTED) && message.contains("prompt ~150"), "{message}");
        // 첫 토큰이 오면 조각 유휴 한도로 바뀌고, 전체 상한은 다시 센다.
        wait.got_token();
        assert_eq!((wait.next().unwrap(), wait.waited), ((secs(120), WaitCap::Idle), secs(0)));
        wait.waited = secs(1_800);
        assert!(wait.next().unwrap_err().to_string().contains("lifetime exceeded"));
    }

    /// 헤더를 바로 보내고 `quiet` 뒤에 답하는 스트리밍 서버. `keep_alive` 면 그동안 신호를 보낸다.
    async fn spawn_slow_stream(quiet: std::time::Duration, keep_alive: bool) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await;
                    let until = tokio::time::Instant::now() + quiet;
                    while tokio::time::Instant::now() < until {
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        if keep_alive && s.write_all(b": keep-alive\n\n").await.is_err() {
                            return;
                        }
                    }
                    let _ = s.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"late\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await;
                });
            }
        });
        addr
    }

    async fn ask_slow_stream(quiet_ms: u64, keep_alive: bool, first_token_ms: u64) -> anyhow::Result<Turn> {
        let addr = spawn_slow_stream(std::time::Duration::from_millis(quiet_ms), keep_alive).await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        settings.request_timeout_ms = 1_000;
        settings.raw["runtime"]["firstTokenTimeoutMs"] = json!(first_token_ms);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        Provider::connect(&settings).chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None).await
    }

    /// 원본 Plan 113 (F-1): 첫 토큰 한도 안의 느린 답을 더 짧은 유휴 한도(여기서는 1초)가 끊지 않는다.
    #[tokio::test]
    async fn a_slow_first_token_is_not_cut_by_the_shorter_idle_limit() {
        assert_eq!(ask_slow_stream(2_000, false, 5_000).await.expect("answer").text, "late");
    }

    #[tokio::test]
    async fn an_explicit_short_first_token_limit_still_cuts_an_alive_server() {
        let err = ask_slow_stream(8_000, true, 1_500).await.err().expect("must time out").to_string();
        assert!(err.contains("first token timeout after 1500ms") && err.contains(SERVER_CONNECTED), "{err}");
    }

    /// 연결은 받고 아무것도 보내지 않는 서버 — `hold` 동안 연결을 쥐고 있는다.
    async fn spawn_silent_server(hold: std::time::Duration) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let mut held = Vec::new();
            let until = tokio::time::Instant::now() + hold;
            while let Ok(Ok((s, _))) = tokio::time::timeout_at(until, listener.accept()).await {
                held.push(s);
            }
            drop(held);
        });
        (addr, srv)
    }

    /// RC-12(실행 QA 4차): 메타데이터 GET 은 생성 상한(기본 120초)이 아니라 최대 20초.
    #[test]
    fn rc12_metadata_timeout_is_bounded_and_honors_a_shorter_request_timeout() {
        assert_eq!(metadata_timeout_ms(120_000), METADATA_TIMEOUT_MS);
        assert_eq!(metadata_timeout_ms(900_000), METADATA_TIMEOUT_MS);
        assert_eq!(metadata_timeout_ms(5_000), 5_000);
        assert_eq!(metadata_timeout_ms(0), 1_000);
    }

    /// RC-12(실행 QA 4차): 연결만 받고 답하지 않는 서버 — 기본 설정의 `models` 경로가 120초가 아니라
    /// 20초에 끝나고, 오류는 "error sending request" 가 아니라 시간 초과라고 말한다.
    #[tokio::test]
    async fn rc12_list_models_against_a_silent_server_times_out_quickly_and_says_so() {
        let (addr, srv) = spawn_silent_server(std::time::Duration::from_secs(60)).await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        assert_eq!(settings.request_timeout_ms, 120_000, "default generation timeout");
        let provider = Provider::connect(&settings);
        let started = std::time::Instant::now();
        let err = provider.list_models().await.expect_err("silent server must fail");
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(35), "took {elapsed:?}");
        assert!(elapsed >= std::time::Duration::from_secs(15), "returned too early: {elapsed:?} ({err})");
        assert!(err.to_string().contains("timed out"), "unexpected error: {err}");
        srv.abort();
    }

    /// RC-13(실행 QA 4차): 헤더가 한 바이트도 오지 않았던 시도의 재시도는 헤더를 30초만 기다린다.
    /// 첫 시도 · 무제한(0) · 더 짧은 설정은 그대로.
    #[test]
    fn a_plain_response_is_read_like_a_stream() {
        let v = json!({ "model": "m", "usage": { "prompt_tokens": 3 }, "choices": [ { "finish_reason": "tool_calls", "message": { "content": "hi", "tool_calls": [ { "id": "a", "function": { "name": "bash", "arguments": "{}" } } ] } } ] });
        let sse = sse_from_plain_response(&v);
        assert!(sse.ends_with("data: [DONE]\n\n"));
        let chunk: Value = serde_json::from_str(sse.lines().next().unwrap().trim_start_matches("data: ")).unwrap();
        assert_eq!(chunk["choices"][0]["delta"]["content"], "hi");
        assert_eq!(chunk["choices"][0]["delta"]["tool_calls"][0]["index"], 0);
        assert_eq!(chunk["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(chunk["usage"]["prompt_tokens"], 3);
        assert!(sse_from_plain_response(&json!({ "error": { "message": "x" } })).contains("\"error\""));
    }

    /// 답 없이 연결을 끊는 서버: 요청을 다 읽고 닫든, 읽지 않고 닫든(RST) 그렇게 말하고 다시 시도할 오류로 본다.
    #[tokio::test]
    async fn a_server_that_hangs_up_without_an_answer_is_told_apart_and_retried() {
        use crate::recovery::FailureKind;
        for reads_the_request in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut first = [0u8; 1];
                    let _ = std::io::Read::read(&mut stream, &mut first);
                    if reads_the_request {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(300)));
                        let _ = std::io::copy(&mut stream, &mut std::io::sink());
                    }
                }
            });
            let mut settings = crate::config::Settings::default();
            settings.base_url = format!("http://127.0.0.1:{port}/v1");
            settings.model = "mock".into();
            let (_tx, cancel) = tokio::sync::watch::channel(false);
            let result = Provider::connect(&settings).chat(&[json!({ "role": "user", "content": "x" })], &[], &cancel).await;
            let err = result.err().expect("the server never answers").to_string();
            assert!(err.contains(CONNECTION_CLOSED) && !err.contains(CONNECTION_REFUSED), "{err}");
            assert_eq!(FailureKind::from_error(&err), FailureKind::Transient, "{err}");
        }
    }

    /// 49차 BUG-070: 아무도 듣지 않는 주소는 "연결 거부" 로 알아본다 — reqwest 문구에는 원인이 없다.
    #[tokio::test]
    async fn a_port_nobody_listens_on_is_reported_as_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://127.0.0.1:{port}/v1");
        settings.model = "mock".into();
        let provider = Provider::connect(&settings);
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let result = provider.chat(&[json!({ "role": "user", "content": "x" })], &[], &cancel).await;
        let err = result.err().expect("nobody listens").to_string();
        assert!(err.contains(CONNECTION_REFUSED), "{err}");
    }

    /// 49차 BUG-027: 한 번에 하나만 처리하는 서버가 바쁘면 헤더가 늦게 온다 — 재시도도 첫 시도만큼 기다린다(예전: 30초).
    #[tokio::test]
    async fn a_retry_after_silence_waits_for_a_busy_server_as_long_as_the_first_try() {
        let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"late\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let addr = spawn_plain_json_server(std::time::Duration::from_secs(32), body).await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        settings.raw["runtime"]["firstTokenTimeoutMs"] = json!(60_000);
        let provider = Provider::connect(&settings);
        provider.set_retry_after_silence(true);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let turn = provider
            .chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None)
            .await
            .expect("a busy server that answers after 32s must not fail the retry");
        assert_eq!(turn.text, "late");
    }

    #[test]
    fn the_waiting_notice_says_the_server_may_be_busy() {
        for after_silence in [false, true] {
            let text = waiting_notice_text(std::time::Duration::from_secs(300), after_silence);
            let prefixed = text.starts_with(WAITING_NOTICE_PREFIX) || text.starts_with(WAITING_NOTICE_PREFIX_EN);
            assert!(prefixed && (text.contains("다른 요청을 처리") || text.contains("another request")), "{text}");
        }
    }

    /// 49차 BUG-072: 답이 멈춘 시간 초과는 영어 원문이 아니라 초와 할 일을 말한다.
    #[test]
    fn stream_timeouts_are_explained_with_seconds_and_what_to_do() {
        let settings = crate::config::Settings::default();
        let mut wait = StreamWait::new(&settings, None, tokio::time::Instant::now(), &json!({}));
        wait.idle = std::time::Duration::from_secs(5);
        let text = stream_timeout_text(&wait.error(WaitCap::Idle).to_string()).expect("idle");
        assert!(text.contains("5초") || text.contains("5s"), "{text}");
        assert!(text.contains("요청 타임아웃") || text.contains("Request Timeout"), "{text}");
        assert!(stream_timeout_text("provider response body timeout after 7000ms").is_some());
        let lifetime = stream_timeout_text(&wait.error(WaitCap::Lifetime).to_string()).expect("lifetime");
        assert!(lifetime.contains("30분") || lifetime.contains("30 minutes"), "{lifetime}");
        assert!(stream_timeout_text("first token timeout after 5000ms").is_none());
        assert!(stream_timeout_text("provider 500").is_none());
    }

    /// E-1(QA 3차): 실패 응답의 헤더만 보내고 본문을 멈춘 서버 — 오류 본문 읽기가
    /// 시간 제한 없이 영원히 기다렸다. 이제 제한 시간 뒤 상태 코드로 오류를 낸다.
    #[tokio::test]
    async fn e1_stalled_error_body_does_not_hang_the_request() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
                // 본문 1000 바이트를 약속하고 7 바이트만 보낸 뒤 멈춘다.
                let _ = s
                    .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 1000\r\n\r\npartial")
                    .await;
                let _ = s.flush().await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                drop(s);
            }
        });
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        settings.request_timeout_ms = 1_000;
        let provider = Provider::connect(&settings);
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let started = std::time::Instant::now();
        let res = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            provider.chat_stream(&[json!({ "role": "user", "content": "hi" })], &[], &rx, None),
        )
        .await
        .expect("a stalled error body must not hang the request");
        let err = res.err().expect("a 500 must be reported as an error");
        assert!(err.to_string().contains("500"), "unexpected error: {err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "took {:?}", started.elapsed());
        srv.abort();
    }

    #[tokio::test]
    async fn cursor_sse_line_reader_handles_chunk_boundaries_and_compaction() {
        let mut raw = Vec::new();
        for i in 0..1200 {
            raw.extend_from_slice(format!("data: line-{i:04}-payload-0123456789abcdef0123456789abcdef\r\n").as_bytes());
        }
        raw.extend_from_slice(b"data: final-no-newline");
        // 37바이트씩 잘라 청크 경계를 여러 번 쪼갠다.
        let chunks: Vec<anyhow::Result<Vec<u8>>> = raw.chunks(37).map(|c| Ok(c.to_vec())).collect();
        let mut reader = SseLineReader::new(futures_util::stream::iter(chunks));
        let mut lines = Vec::new();
        while let Some(line) = reader.next_line().await.unwrap() {
            lines.push(line);
        }
        assert_eq!(lines.len(), 1201);
        assert!(lines[0].starts_with("data: line-0000-"));
        assert!(lines[1199].starts_with("data: line-1199-"));
        assert_eq!(lines[1200], "data: final-no-newline");
    }

    /// M-6 시험용 — `(앞서 기다릴 ms, 보낼 조각)` 을 차례로 흘리는 SSE 서버(요청 1건).
    async fn spawn_paced_sse(parts: Vec<(u64, String)>) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let mut buf = [0u8; 8192];
            let mut raw = Vec::new();
            loop {
                let Ok(n) = sock.read(&mut buf).await else { return };
                if n == 0 {
                    return;
                }
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..pos]).to_ascii_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()))
                        .unwrap_or(0);
                    if raw.len() >= pos + 4 + len {
                        break;
                    }
                }
            }
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                .await;
            for (wait, chunk) in parts {
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                let _ = sock.write_all(chunk.as_bytes()).await;
                let _ = sock.flush().await;
            }
            let _ = sock.shutdown().await;
        });
        addr
    }

    fn m6_openai_tool_chunk(index: usize, id: &str, name: &str, args: &str) -> String {
        let chunk = json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{
            "index": index, "id": id, "type": "function",
            "function": { "name": name, "arguments": args }
        }] } }] });
        format!("data: {chunk}\n\n")
    }

    const M6_OPENAI_END: &str =
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";

    fn m6_read_schema() -> Vec<Value> {
        vec![json!({ "type": "function", "function": {
            "name": "read_file",
            "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
        }})]
    }

    /// 응답을 받으며 이벤트가 도착한 시각을 함께 모은다.
    async fn m6_run(
        provider: &Provider,
        tools: &[Value],
    ) -> (anyhow::Result<Turn>, Vec<(std::time::Instant, StreamEvent)>, std::time::Instant) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<StreamEvent>();
        let (_ctx, crx) = tokio::sync::watch::channel(false);
        let collector = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(ev) = rx.recv().await {
                got.push((std::time::Instant::now(), ev));
            }
            got
        });
        let res = provider
            .chat_stream(&[json!({ "role": "user", "content": "go" })], tools, &crx, Some(&tx))
            .await;
        let done_at = std::time::Instant::now();
        drop(tx);
        (res, collector.await.unwrap(), done_at)
    }

    fn m6_ready(events: &[(std::time::Instant, StreamEvent)]) -> Vec<(std::time::Instant, usize, ToolCall)> {
        events
            .iter()
            .filter_map(|(at, ev)| match ev {
                StreamEvent::ToolCallReady { index, call } => Some((*at, *index, call.clone())),
                _ => None,
            })
            .collect()
    }

    /// M-6: OpenAI — 다음 호출이 시작되면 앞 호출의 `ToolCallReady` 가 응답 종료 **전에** 나가고,
    /// 그 호출은 최종 `Turn` 의 같은 자리와 똑같다(정규화 포함). 마지막 호출은 조기 신호가 없다.
    #[tokio::test]
    async fn m6_openai_tool_call_ready_arrives_before_the_stream_ends_and_matches_the_final_call() {
        let addr = spawn_paced_sse(vec![
            (0, m6_openai_tool_chunk(0, "c1", "readFile", "{\"path\":\"a.txt\"}")),
            (0, m6_openai_tool_chunk(1, "c2", "read_file", "{\"pa")),
            (600, m6_openai_tool_chunk(1, "", "", "th\":\"b.txt\"}")),
            (0, M6_OPENAI_END.to_string()),
        ])
        .await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        let provider = Provider::connect(&settings);
        let (res, events, done_at) = m6_run(&provider, &m6_read_schema()).await;
        let turn = res.unwrap();
        let ready = m6_ready(&events);
        assert_eq!(ready.len(), 1, "only the completed first call gets an early signal: {ready:?}");
        let (at, index, call) = &ready[0];
        assert_eq!(*index, 0);
        assert!(
            done_at.duration_since(*at) >= std::time::Duration::from_millis(400),
            "the signal must precede the end of the response by the server's pause"
        );
        let fin = &turn.tool_calls[0];
        assert_eq!((call.id.as_str(), call.name.as_str()), (fin.id.as_str(), fin.name.as_str()));
        assert_eq!(call.name, "read_file", "early call is normalized like the final turn");
        assert_eq!(call.input, fin.input);
        assert_eq!(turn.tool_calls[1].input, json!({ "path": "b.txt" }));
    }

    /// M-6 (f): 앞 호출의 인자가 잘린/깨진 JSON 이면 조기 신호를 보내지 않는다.
    #[tokio::test]
    async fn m6_malformed_arguments_never_produce_an_early_signal() {
        let addr = spawn_paced_sse(vec![
            (0, m6_openai_tool_chunk(0, "c1", "read_file", "{\"path\":")),
            (0, m6_openai_tool_chunk(1, "c2", "read_file", "{\"path\":\"b.txt\"}")),
            (0, M6_OPENAI_END.to_string()),
        ])
        .await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        let provider = Provider::connect(&settings);
        let (res, events, _) = m6_run(&provider, &m6_read_schema()).await;
        assert!(m6_ready(&events).is_empty(), "no early signal for a call with broken arguments");
        assert!(
            res.err().map(|e| e.to_string()).unwrap_or_default().contains("invalid tool call arguments JSON"),
            "the existing recovery path still reports the broken call"
        );
    }

    /// M-6: Anthropic — `tool_use` 블록의 `content_block_stop` 에서 조기 신호를 보낸다
    /// (텍스트 블록의 stop 에서는 보내지 않는다).
    #[tokio::test]
    async fn m6_anthropic_tool_use_block_stop_signals_before_message_stop() {
        let ev = |v: Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap_or(""));
        let addr = spawn_paced_sse(vec![
            (0, ev(json!({ "type": "message_start", "message": { "model": "m", "usage": { "input_tokens": 3 } } }))),
            (0, ev(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }))),
            (0, ev(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "ok" } }))),
            (0, ev(json!({ "type": "content_block_stop", "index": 0 }))),
            (0, ev(json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "read_file", "input": {} } }))),
            (0, ev(json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":\"a.txt\"}" } }))),
            (0, ev(json!({ "type": "content_block_stop", "index": 1 }))),
            (600, ev(json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 5 } }))),
            (0, ev(json!({ "type": "message_stop" }))),
        ])
        .await;
        let mut settings = crate::config::Settings::default();
        settings.engine = EngineId::Anthropic;
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        let provider = Provider::connect(&settings);
        let (res, events, done_at) = m6_run(&provider, &m6_read_schema()).await;
        let turn = res.unwrap();
        let ready = m6_ready(&events);
        assert_eq!(ready.len(), 1, "{ready:?}");
        assert_eq!(ready[0].1, 0, "index is the position in tool_calls, not the content block index");
        assert!(done_at.duration_since(ready[0].0) >= std::time::Duration::from_millis(400));
        assert_eq!(ready[0].2.input, turn.tool_calls[0].input);
        assert_eq!(ready[0].2.id, "t1");
    }

    /// CTX-10: temperature 는 받는 모델에만 싣는다.
    #[test]
    fn ctx10_temperature_is_sent_only_to_models_that_accept_it() {
        let body = |model: &str, top_p: Option<f64>| {
            let mut s = stub_settings();
            s.engine = EngineId::Anthropic;
            s.model = model.into();
            s.temperature = 0.2;
            s.top_p = top_p;
            s.top_k = Some(40);
            let mut body = json!({});
            Provider::connect(&s).apply_generation_params(&mut body, true);
            body
        };
        for model in ["claude-3-5-sonnet-20241022", "claude-sonnet-4-5-20250929", "claude-haiku-4-5", "claude-sonnet-4-20250514", "claude-opus-4-6", "my-local-model"] {
            assert_eq!(body(model, None)["temperature"], json!(0.2), "{model}");
        }
        // 4.x 는 둘을 함께 받지 않는다 — 사용자가 top_p 를 좁혔으면 그쪽을 보낸다.
        assert_eq!(body("claude-sonnet-4-5", Some(0.9))["top_p"], json!(0.9));
        assert!(body("claude-sonnet-4-5", Some(0.9)).get("temperature").is_none());
        assert!(body("claude-sonnet-4-5", Some(1.0)).get("top_p").is_none());
        for model in ["claude-opus-4-7", "claude-opus-4-8", "claude-sonnet-5", "claude-opus-5-6", "claude-haiku-5-5", "claude-fable-5-2", "us.anthropic.claude-opus-5-5"] {
            let b = body(model, Some(0.9));
            assert!(b.get("temperature").is_none() && b.get("top_p").is_none() && b.get("top_k").is_none(), "{model}: {b}");
        }
    }

    /// CTX-01: 새 모델에는 `adaptive` + `output_config.effort`, 구형에만 `budget_tokens`.
    #[test]
    fn ctx01_thinking_shape_follows_the_model() {
        let body = |model: &str, think: &str| {
            let mut s = stub_settings();
            s.engine = EngineId::Anthropic;
            s.model = model.into();
            s.think = think.into();
            let mut body = json!({});
            Provider::connect(&s).apply_generation_params(&mut body, true);
            body
        };
        for model in ["claude-opus-4-8", "claude-sonnet-5-6", "claude-haiku-5-5", "claude-fable-5"] {
            let b = body(model, "high");
            assert_eq!(b["thinking"], json!({ "type": "adaptive", "display": "summarized" }), "{model}");
            assert_eq!(b["output_config"], json!({ "effort": "high" }), "{model}");
            assert!(b.get("temperature").is_none(), "{model}");
        }
        let b = body("claude-sonnet-4-6", "low");
        assert_eq!(b["thinking"], json!({ "type": "adaptive" }));
        assert_eq!(b["output_config"], json!({ "effort": "low" }));
        let b = body("claude-haiku-4-5", "high");
        assert_eq!(b["thinking"]["type"], json!("enabled"));
        assert!(b["thinking"]["budget_tokens"].as_u64().unwrap() >= 1024);
        assert_eq!(b["temperature"], json!(1));
        assert!(b.get("output_config").is_none());
        let b = body("claude-opus-5-6", "");
        assert!(b.get("thinking").is_none() && b.get("output_config").is_none(), "{b}");
    }

    /// `think` 와 `hooks.thinkMode.enabled` 를 준 Anthropic 요청의 생성 인자.
    fn anthropic_params(model: &str, think: &str, think_mode: bool) -> Value {
        let mut s = stub_settings();
        s.engine = EngineId::Anthropic;
        s.model = model.into();
        s.think = think.into();
        s.raw["hooks"] = json!({ "thinkMode": { "enabled": think_mode } });
        let mut body = json!({});
        Provider::connect(&s).apply_generation_params(&mut body, true);
        body
    }

    /// T7: adaptive 세대의 생각 강도는 사용자 규칙(자동 = high, 최고 = xhigh)을 따른다. 4.6 은 xhigh 를 받지 않는다.
    #[test]
    fn t7_adaptive_effort_follows_the_user_rule() {
        for (model, think, effort) in [
            ("claude-opus-4-8", "auto", "high"),
            ("claude-opus-4-8", "max", "xhigh"),
            ("claude-sonnet-5-6", "xhigh", "xhigh"),
            ("claude-fable-5-2", "max", "xhigh"),
            ("claude-sonnet-4-6", "auto", "high"),
            ("claude-sonnet-4-6", "xhigh", "high"),
            ("claude-opus-4-6", "max", "high"),
            ("claude-opus-4-8", "on", "medium"),
            ("claude-opus-4-8", "think", "medium"),
            ("claude-opus-4-8", "low", "low"),
            ("claude-opus-4-8", "medium", "medium"),
            ("claude-opus-4-8", "high", "high"),
        ] {
            assert_eq!(anthropic_params(model, think, true)["output_config"]["effort"], json!(effort), "{model} {think}");
        }
    }

    /// T8: 생각 "끔" — 4.8 까지는 생략이 곧 끔이고, 그 뒤는 `disabled` 를 받는 모델에만 보낸다. 나머지는 `effort: low`.
    #[test]
    fn t8_explicit_off_per_model() {
        let disabled = json!({ "type": "disabled" });
        let low = json!({ "effort": "low" });
        for (model, thinking, output_config) in [
            ("claude-opus-5", Some(&disabled), None),
            ("claude-opus-5-20261001", Some(&disabled), None),
            ("us.anthropic.claude-sonnet-5", Some(&disabled), None),
            ("claude-haiku-5-5", Some(&disabled), None),
            ("claude-opus-5-5", None, Some(&low)),
            ("claude-opus-5-6", None, Some(&low)),
            ("claude-sonnet-5-5", None, Some(&low)),
            ("claude-sonnet-5-6", None, Some(&low)),
            ("claude-fable-5", None, Some(&low)),
            ("claude-fable-5-2", None, Some(&low)),
            ("claude-mythos-preview", None, Some(&low)),
            ("claude-opus-6", None, Some(&low)),
            ("claude-opus-4-8", None, None),
            ("claude-sonnet-4-6", None, None),
            ("claude-haiku-4-5", None, None),
            ("claude-3-5-sonnet-20241022", None, None),
            ("my-local-model", None, None),
        ] {
            let b = anthropic_params(model, "off", true);
            assert_eq!(b.get("thinking"), thinking, "{model}: {b}");
            assert_eq!(b.get("output_config"), output_config, "{model}: {b}");
        }
        // 미설정과 thinkMode 꺼짐은 요청을 바꾸지 않는다.
        for model in ["claude-opus-5", "claude-opus-5-6"] {
            for (think, think_mode) in [("", true), ("off", false)] {
                let b = anthropic_params(model, think, think_mode);
                assert!(b.get("thinking").is_none() && b.get("output_config").is_none(), "{model} {think:?} {think_mode}: {b}");
            }
        }
    }

    /// 요청 본문을 모으며 정해 둔 (상태, 본문)을 차례로 돌려주는 서버.
    async fn spawn_scripted_messages(replies: Vec<(u16, String)>) -> (std::net::SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        tokio::spawn(async move {
            for (status, body) in replies {
                let Ok((mut s, _)) = listener.accept().await else { return };
                let mut data = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    data.extend_from_slice(&buf[..n]);
                    if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        if let Ok(v) = serde_json::from_slice::<Value>(&data[at + 4..]) {
                            sink.lock().unwrap().push(v);
                            break;
                        }
                    }
                    if n == 0 {
                        return;
                    }
                }
                let head = format!("HTTP/1.1 {status} X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(body.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        });
        (addr, seen)
    }

    /// CTX-01: 받은 사고 블록(signature 포함)은 도구 왕복에서 그대로 돌려보내고, 서버가 거절하면 빼고 한 번 더 보낸다.
    #[tokio::test]
    async fn ctx01_thinking_blocks_are_sent_back_in_the_tool_loop() {
        let sse = |events: &[Value]| events.iter().map(|v| format!("data: {v}\n\n")).collect::<String>();
        let tool_turn = sse(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "plan" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "SIG" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "reading" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":\"a.txt\"}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
            json!({ "type": "message_stop" }),
        ]);
        let done = sse(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "done" } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } }),
            json!({ "type": "message_stop" }),
        ]);
        let rejected = json!({ "error": { "type": "invalid_request_error", "message": "Invalid `signature` in `thinking` block" } }).to_string();
        let (addr, seen) = spawn_scripted_messages(vec![(200, tool_turn), (200, done.clone()), (400, rejected), (200, done)]).await;
        let mut settings = crate::config::Settings::default();
        settings.engine = EngineId::Anthropic;
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "claude-opus-5-6".into();
        let provider = Provider::connect(&settings);
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let mut history = vec![json!({ "role": "user", "content": "read a.txt" })];
        let turn = provider.chat(&history, &[], &cancel).await.unwrap();
        history.push(json!({ "role": "assistant", "content": turn.text, "tool_calls": [
            { "id": turn.tool_calls[0].id, "type": "function", "function": { "name": "read_file", "arguments": turn.tool_calls[0].input.to_string() } }
        ] }));
        history.push(json!({ "role": "tool", "tool_call_id": turn.tool_calls[0].id, "content": "hello" }));
        assert_eq!(provider.chat(&history, &[], &cancel).await.unwrap().text, "done");
        assert_eq!(provider.chat(&history, &[], &cancel).await.unwrap().text, "done", "a rejected block is dropped and the request retried");
        let seen = seen.lock().unwrap();
        let sent = &seen[1]["messages"][1]["content"];
        assert_eq!(sent[0], json!({ "type": "thinking", "thinking": "plan", "signature": "SIG" }), "{sent}");
        assert_eq!(sent[1], json!({ "type": "text", "text": "reading" }));
        assert_eq!(sent[2]["type"], "tool_use");
        assert_eq!(sent.as_array().unwrap().len(), 3);
        assert_eq!(seen[3]["messages"][1]["content"][0]["type"], "text", "{}", seen[3]);
    }

    #[test]
    fn vision_base64_cache_hits_and_invalidates_on_change() {
        let dir = std::env::temp_dir().join(format!("connect-vis-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tiny.png");
        std::fs::write(&p, b"\x89PNG\r\n\x1a\nhello").unwrap();
        let a = load_image(&p).unwrap();
        let b = load_image(&p).unwrap();
        assert_eq!(a, b);
        std::fs::write(&p, b"\x89PNG\r\n\x1a\nhello-world-updated").unwrap();
        let c = load_image(&p).unwrap();
        assert_ne!(a, c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn f03_rejects_huge_tool_call_index_and_oversized_sse_line() {
        let addr = spawn_paced_sse(vec![
            (0, m6_openai_tool_chunk(999_999_999, "c1", "read_file", "{}")),
            (0, M6_OPENAI_END.to_string()),
        ])
        .await;
        let mut settings = crate::config::Settings::default();
        settings.base_url = format!("http://{addr}/v1");
        settings.model = "mock".into();
        let provider = Provider::connect(&settings);
        let (res, _, _) = m6_run(&provider, &m6_read_schema()).await;
        let msg = res.err().expect("huge tool call index must fail").to_string();
        assert!(msg.contains("exceeds stream limit"), "{msg}");

        let big = vec![b'x'; MAX_SSE_LINE_BYTES + 1];
        let mut reader = SseLineReader::new(futures_util::stream::iter(vec![Ok::<Vec<u8>, anyhow::Error>(big)]));
        let err = reader.next_line().await.expect_err("oversized SSE line must error").to_string();
        assert!(err.contains("exceeded"), "{err}");
    }
}

#[cfg(test)]
mod withheld_key_tests {
    use super::*;

    #[test]
    fn a_refused_request_says_that_the_saved_key_was_not_sent() {
        let held = crate::config::Settings { key_withheld: true, ..Default::default() };
        let hint = Provider::connect(&held).key_hint(reqwest::StatusCode::UNAUTHORIZED);
        assert!(hint.contains(&crate::config::withheld_key_notice()), "{hint}");
        assert_eq!(Provider::connect(&held).key_hint(reqwest::StatusCode::INTERNAL_SERVER_ERROR), "");
        assert_eq!(Provider::connect(&Default::default()).key_hint(reqwest::StatusCode::UNAUTHORIZED), "");
    }
}

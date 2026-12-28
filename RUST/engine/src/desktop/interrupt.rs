//! 긴급 중단·개입 감지 (plan_skydive P4-4). 플랫폼과 무관한 상태 머신이다 — Win32 저수준 훅은 `windows/input_watch.rs` 가
//! 이벤트를 여기에 넣기만 한다.
//!
//! 규칙(결정 E-1·E-2·E-4):
//! - `Esc` 두 번(1초 안, 사이에 한 번 뗀 것) 또는 0.7초 이상 누르기 = **비상 정지**. 언제나 동작한다.
//! - `Esc` 한 번과 그 밖의 키·버튼·휠·마우스 이동 = 입력을 보내는 중(`busy`)일 때만 **지금 묶음 중단**.
//! - 훅이 죽으면 비상 정지를 볼 눈이 없으므로 곧바로 비상 정지로 친다.
//! - Connect Code 가 보낸 입력(태그)은 무시한다. 다른 프로그램이 주입한 입력은 사용자 입력으로 센다.
use super::Stop;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

pub const VK_ESCAPE: u32 = 0x1B;
/// Connect Code 가 `SendInput` 에 싣는 표시("CCDC"). 이 값이 붙은 입력만 자기 것으로 보고 무시한다.
pub const CONNECT_INPUT_TAG: usize = 0x4343_4443;
/// 한/영·한자·재생 키는 눌린 채 남는 일이 있다 — 개입으로 세지 않는다(`guard.rs` 의 STOP-6 과 같다).
const LATCHED_VKS: [u32; 3] = [0x15, 0x19, 0xB3];
/// 두 번째 `Esc` 를 기다리는 시간. 설정으로 바꾸지 않는다(예측 가능한 안전 계약).
pub const DOUBLE_ESC_WINDOW_MS: u64 = 1_000;
/// 이만큼 누르고 있으면 비상 정지.
pub const ESC_HOLD_KILL_MS: u64 = 700;
/// 손떨림·센서 떨림으로 보는 한 번의 이동, 누적 이동, 누적을 재는 시간.
const JITTER_STEP_PX: i32 = 4;
const JITTER_DRIFT_PX: i32 = 12;
const JITTER_WINDOW_MS: u64 = 350;

/// 훅이 본 입력 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Key { vk: u32, down: bool },
    /// 마우스 버튼 누름.
    Button,
    Wheel,
    Move { x: i32, y: i32 },
}

/// `Esc` 두 번 판정. 키 반복(누르고 있을 때 다시 오는 누름)은 두 번째 누름으로 세지 않는다.
#[derive(Debug, Default)]
pub struct KillSwitch {
    first_down_ms: Option<u64>,
    released_since_first: bool,
    down_since: Option<u64>,
}

impl KillSwitch {
    /// `Esc` 누름·뗌. 비상 정지 조건이 되면 `true`.
    pub fn escape(&mut self, down: bool, at_ms: u64) -> bool {
        if !down {
            self.down_since = None;
            self.released_since_first = true;
            return false;
        }
        if let Some(since) = self.down_since {
            // 키 반복.
            return at_ms.saturating_sub(since) >= ESC_HOLD_KILL_MS;
        }
        self.down_since = Some(at_ms);
        let second = self.released_since_first
            && self.first_down_ms.is_some_and(|first| at_ms.saturating_sub(first) <= DOUBLE_ESC_WINDOW_MS);
        if second {
            self.first_down_ms = None;
            return true;
        }
        self.first_down_ms = Some(at_ms);
        self.released_since_first = false;
        false
    }
}

/// 마우스의 작은 떨림과 실제 이동을 가른다.
#[derive(Debug, Default)]
struct JitterFilter {
    last: Option<(i32, i32)>,
    anchor: Option<((i32, i32), u64)>,
}

impl JitterFilter {
    /// 엔진이 옮긴 위치 — 그 뒤의 사용자 이동은 여기서부터 잰다.
    fn rebase(&mut self, p: (i32, i32), at_ms: u64) {
        self.last = Some(p);
        self.anchor = Some((p, at_ms));
    }

    /// 사용자 이동이 떨림이 아니면 `true`.
    fn is_real_move(&mut self, p: (i32, i32), at_ms: u64) -> bool {
        let Some(last) = self.last else {
            self.rebase(p, at_ms);
            return false;
        };
        let far = |a: (i32, i32), b: (i32, i32), limit: i32| (a.0 - b.0).abs() > limit || (a.1 - b.1).abs() > limit;
        let (anchor, since) = self.anchor.unwrap_or((last, at_ms));
        let real = far(p, last, JITTER_STEP_PX) || far(p, anchor, JITTER_DRIFT_PX);
        self.last = Some(p);
        if real || at_ms.saturating_sub(since) > JITTER_WINDOW_MS {
            self.anchor = Some((p, at_ms));
        }
        real
    }
}

#[derive(Debug, Default)]
struct Detectors {
    kill: KillSwitch,
    jitter: JitterFilter,
}

type KillHandler = Arc<dyn Fn() + Send + Sync>;

/// 훅 스레드(쓰는 쪽)와 실행기·에이전트(읽는 쪽)가 함께 보는 상태. 한 번 선 비상 정지는 내려가지 않는다 —
/// 다음 실행은 새 `InterruptBus` 를 만든다(결정 E-5).
#[derive(Default)]
pub struct InterruptBus {
    killed: AtomicBool,
    hooks_lost: AtomicBool,
    takeovers: AtomicU64,
    busy: AtomicBool,
    detectors: Mutex<Detectors>,
    /// 비상 정지가 처음 서는 순간 한 번 부른다(별도 스레드 — 훅 콜백에서는 파일을 쓸 수 없다).
    on_kill: Mutex<Option<KillHandler>>,
    /// `Esc` 를 누르고 있는지 나중에 다시 보는 스레드에 넘긴다.
    me: Weak<InterruptBus>,
}

impl std::fmt::Debug for InterruptBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InterruptBus")
            .field("killed", &self.killed())
            .field("hooks_lost", &self.hooks_lost.load(Ordering::SeqCst))
            .field("takeovers", &self.takeovers())
            .finish()
    }
}

fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

impl InterruptBus {
    pub fn new(on_kill: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new_cyclic(|me| InterruptBus { on_kill: Mutex::new(Some(Arc::new(on_kill))), me: me.clone(), ..Default::default() })
    }

    /// 훅이 본 입력 하나. `tagged` 는 Connect Code 가 보낸 것.
    pub fn observe(&self, input: Input, tagged: bool) {
        let at_ms = monotonic_ms();
        self.observe_at(input, tagged, at_ms);
        if !tagged && input == (Input::Key { vk: VK_ESCAPE, down: true }) && self.escape_down_since() == Some(at_ms) {
            self.watch_hold(at_ms);
        }
    }

    fn escape_down_since(&self) -> Option<u64> {
        self.detectors.lock().unwrap_or_else(|e| e.into_inner()).kill.down_since
    }

    /// 키 반복이 꺼진 PC 에서는 누르고 있어도 신호가 더 오지 않는다 — 그 시간 뒤에도 같은 누름이면 비상 정지다.
    fn watch_hold(&self, at_ms: u64) {
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("desktop-esc-hold".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ESC_HOLD_KILL_MS));
            // 그사이 실행이 끝났으면 멈출 것이 없다 — 감시가 풀려 키를 뗀 것도 보지 못했다.
            let Some(bus) = me.upgrade() else { return };
            if bus.escape_down_since() == Some(at_ms) {
                bus.kill();
            }
        });
    }

    pub fn observe_at(&self, input: Input, tagged: bool, at_ms: u64) {
        let mut detectors = self.detectors.lock().unwrap_or_else(|e| e.into_inner());
        if tagged {
            if let Input::Move { x, y } = input {
                detectors.jitter.rebase((x, y), at_ms);
            }
            return;
        }
        let takeover = match input {
            Input::Key { vk: VK_ESCAPE, down } => {
                let first_press = down && detectors.kill.down_since.is_none();
                if detectors.kill.escape(down, at_ms) {
                    drop(detectors);
                    self.kill();
                    return;
                }
                first_press
            }
            Input::Key { vk, down } => down && !LATCHED_VKS.contains(&vk),
            Input::Button | Input::Wheel => true,
            Input::Move { x, y } => detectors.jitter.is_real_move((x, y), at_ms),
        };
        if takeover && self.busy.load(Ordering::SeqCst) {
            self.takeovers.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// 비상 정지를 세운다.
    pub fn kill(&self) {
        if self.killed.swap(true, Ordering::SeqCst) {
            return;
        }
        let handler = self.on_kill.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(handler) = handler {
            let _ = std::thread::Builder::new().name("desktop-emergency-stop".into()).spawn(move || handler());
        }
    }

    /// 훅 스레드가 죽었다 — 비상 정지로 친다.
    pub fn lose_hooks(&self) {
        self.hooks_lost.store(true, Ordering::SeqCst);
        self.kill();
    }

    pub fn killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    pub fn takeovers(&self) -> u64 {
        self.takeovers.load(Ordering::SeqCst)
    }

    /// 입력을 보내는 중인가 — 이때만 `Esc` 한 번·다른 입력이 묶음을 멈춘다.
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::SeqCst);
    }

    /// 지금 멈춰야 하는 이유. `since` 는 실행을 시작할 때의 `takeovers()`.
    pub fn stop_reason(&self, since: u64) -> Option<Stop> {
        if self.hooks_lost.load(Ordering::SeqCst) {
            return Some(Stop::HooksLost);
        }
        if self.killed() {
            return Some(Stop::EmergencyStop);
        }
        (self.takeovers() != since).then_some(Stop::UserTookOver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESC_DOWN: Input = Input::Key { vk: VK_ESCAPE, down: true };
    const ESC_UP: Input = Input::Key { vk: VK_ESCAPE, down: false };

    fn bus() -> InterruptBus {
        InterruptBus::default()
    }

    #[test]
    fn two_taps_within_the_window_kill_and_later_ones_do_not() {
        let mut k = KillSwitch::default();
        assert!(!k.escape(true, 0));
        assert!(!k.escape(false, 50));
        assert!(k.escape(true, DOUBLE_ESC_WINDOW_MS), "창의 끝은 포함");
        let mut k = KillSwitch::default();
        assert!(!k.escape(true, 0));
        assert!(!k.escape(false, 50));
        assert!(!k.escape(true, DOUBLE_ESC_WINDOW_MS + 1), "늦은 누름은 새 첫 번째다");
        assert!(!k.escape(false, 1_100));
        assert!(k.escape(true, 1_200), "그 뒤 두 번째는 다시 센다");
    }

    #[test]
    fn key_repeat_is_not_a_second_tap_but_a_long_hold_kills() {
        let mut k = KillSwitch::default();
        assert!(!k.escape(true, 0));
        assert!(!k.escape(true, 250), "반복");
        assert!(!k.escape(true, 280));
        assert!(k.escape(true, ESC_HOLD_KILL_MS));
    }

    /// 키 반복이 꺼져 있어 누름이 한 번만 와도 길게 누르면 비상 정지다. 곧 떼면 아니다.
    #[test]
    fn holding_escape_kills_without_key_repeat() {
        let (held, tapped) = (InterruptBus::new(|| {}), InterruptBus::new(|| {}));
        // 누른 채 실행이 끝났다 — 다음 지시를 멈추지 않는다.
        let stopped_later = Arc::new(AtomicBool::new(false));
        let ended = {
            let flag = stopped_later.clone();
            InterruptBus::new(move || flag.store(true, Ordering::SeqCst))
        };
        ended.observe(ESC_DOWN, false);
        drop(ended);
        held.observe(ESC_DOWN, false);
        tapped.observe(ESC_DOWN, false);
        tapped.observe(ESC_UP, false);
        std::thread::sleep(std::time::Duration::from_millis(ESC_HOLD_KILL_MS + 500));
        assert!(held.killed());
        assert!(!tapped.killed());
        assert!(!stopped_later.load(Ordering::SeqCst));
    }

    #[test]
    fn own_input_never_counts() {
        let b = bus();
        b.set_busy(true);
        for (i, input) in [ESC_DOWN, ESC_UP, ESC_DOWN, Input::Button, Input::Wheel, Input::Move { x: 500, y: 500 }].into_iter().enumerate() {
            b.observe_at(input, true, i as u64 * 10);
        }
        assert!(!b.killed());
        assert_eq!(b.stop_reason(0), None);
    }

    #[test]
    fn a_single_escape_or_key_interrupts_only_while_busy() {
        let b = bus();
        b.observe_at(ESC_DOWN, false, 0);
        b.observe_at(Input::Button, false, 1);
        assert_eq!(b.stop_reason(0), None, "쉬는 동안에는 무시");
        b.set_busy(true);
        b.observe_at(ESC_UP, false, 2_000);
        assert_eq!(b.stop_reason(0), None, "뗌은 개입이 아니다");
        b.observe_at(ESC_DOWN, false, 3_000);
        assert_eq!(b.stop_reason(0), Some(Stop::UserTookOver));
        assert_eq!(b.stop_reason(b.takeovers()), None, "다음 실행은 새로 센다");
        for vk in [0x41u32, 0x10] {
            let since = b.takeovers();
            b.observe_at(Input::Key { vk, down: true }, false, 4_000);
            assert_eq!(b.stop_reason(since), Some(Stop::UserTookOver), "vk {vk}");
        }
        for vk in [0x15u32, 0x19, 0xB3] {
            let since = b.takeovers();
            b.observe_at(Input::Key { vk, down: true }, false, 4_100);
            assert_eq!(b.stop_reason(since), None, "걸린 키 {vk}");
        }
    }

    #[test]
    fn double_escape_kills_even_when_idle_and_calls_the_handler_once() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let tx = Mutex::new(tx);
        let b = InterruptBus::new(move || {
            let _ = tx.lock().unwrap().send(());
        });
        for (input, at) in [(ESC_DOWN, 0), (ESC_UP, 40), (ESC_DOWN, 200)] {
            b.observe_at(input, false, at);
        }
        assert!(b.killed());
        assert_eq!(b.stop_reason(0), Some(Stop::EmergencyStop));
        rx.recv_timeout(std::time::Duration::from_secs(2)).expect("처리기가 불려야 한다");
        b.kill();
        assert!(rx.recv_timeout(std::time::Duration::from_millis(100)).is_err(), "한 번만");
    }

    #[test]
    fn small_tremble_is_ignored_and_a_real_move_interrupts() {
        let b = bus();
        b.set_busy(true);
        b.observe_at(Input::Move { x: 100, y: 100 }, true, 0);
        for i in 0..10u64 {
            b.observe_at(Input::Move { x: 100 + (i as i32 % 3), y: 100 }, false, 10 * i);
        }
        assert_eq!(b.stop_reason(0), None, "떨림");
        b.observe_at(Input::Move { x: 140, y: 100 }, false, 200);
        assert_eq!(b.stop_reason(0), Some(Stop::UserTookOver));
    }

    #[test]
    fn slow_drift_past_the_limit_is_a_real_move() {
        let b = bus();
        b.set_busy(true);
        b.observe_at(Input::Move { x: 0, y: 0 }, true, 0);
        for i in 1..=6i32 {
            b.observe_at(Input::Move { x: i * 3, y: 0 }, false, i as u64 * 20);
        }
        assert_eq!(b.stop_reason(0), Some(Stop::UserTookOver));
    }

    #[test]
    fn lost_hooks_fail_safe() {
        let b = bus();
        b.lose_hooks();
        assert!(b.killed());
        assert_eq!(b.stop_reason(0), Some(Stop::HooksLost));
    }
}

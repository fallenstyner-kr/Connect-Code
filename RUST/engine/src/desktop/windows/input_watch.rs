//! 긴급 중단 감시 스레드(P4-4) — 저수준 훅이 본 입력을 `InterruptBus` 에 넣는다. `unsafe` 는 `ffi.rs` 에만 있다.
use super::ffi::{self, HookInput};
use crate::desktop::driver::DesktopError;
use crate::desktop::interrupt::{Input, InterruptBus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub struct InputWatch {
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl InputWatch {
    pub fn start(bus: Arc<InterruptBus>) -> Result<Self, DesktopError> {
        static TOKEN: AtomicU64 = AtomicU64::new(1);
        let token = TOKEN.fetch_add(1, Ordering::SeqCst);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Option<u32>>();
        let sink_bus = bus.clone();
        let sink = Arc::new(move |input: HookInput, tagged: bool| {
            let input = match input {
                HookInput::Key { vk, down } => Input::Key { vk, down },
                HookInput::Button => Input::Button,
                HookInput::Wheel => Input::Wheel,
                HookInput::Move { x, y } => Input::Move { x, y },
            };
            sink_bus.observe(input, tagged);
        });
        let join = std::thread::Builder::new()
            .name("desktop-input-watch".into())
            .spawn(move || ffi::run_input_hooks(token, sink, move || bus.lose_hooks(), ready_tx))
            .map_err(|e| DesktopError::Os(format!("could not start the input watcher: {e}")))?;
        match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Some(thread_id)) => Ok(InputWatch { thread_id, join: Some(join) }),
            // 받을 쪽을 버린다 — 늦게 준비돼도 스레드는 `send` 실패를 보고 스스로 끝낸다.
            _ => Err(DesktopError::Os("could not install the emergency stop watcher".into())),
        }
    }
}

impl Drop for InputWatch {
    fn drop(&mut self) {
        ffi::quit_input_hooks(self.thread_id);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

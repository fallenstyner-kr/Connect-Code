//! 입력 상태 읽기 (P2b) — 눌린 키·마우스 버튼. 입력을 **보내지는** 않는다(보내기는 `mod.rs` 가 `ffi` 로 한다).
use super::ffi;
use crate::desktop::driver::InputState;

/// 폴링할 가상 키 범위 — 8..=222 에서 게임패드(0xC3..=0xDA)를 뺀다 (opensky `windowsKeys`).
pub fn polled_keys() -> impl Iterator<Item = u8> {
    (8u8..=222).filter(|vk| !(0xC3..=0xDA).contains(vk))
}

/// 마우스 버튼 VK 와 `InputState::mouse_buttons` 비트.
const MOUSE_BITS: [(i32, u8); 5] = [(0x01, 1), (0x02, 2), (0x04, 4), (0x05, 8), (0x06, 16)];

pub fn input_state() -> InputState {
    let keys = polled_keys().filter(|vk| ffi::async_key_down(*vk as i32)).collect();
    let mouse_buttons = MOUSE_BITS.iter().filter(|(vk, _)| ffi::async_key_down(*vk)).fold(0, |bits, (_, bit)| bits | bit);
    InputState { keys, mouse_buttons }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polled_range_skips_mouse_buttons_and_gamepad() {
        let keys: Vec<u8> = polled_keys().collect();
        assert!(keys.contains(&0x15) && keys.contains(&0x10) && keys.contains(&0x41));
        assert!(!keys.contains(&0x01) && !keys.contains(&0x02) && !keys.contains(&0xC3) && !keys.contains(&0xDA));
        assert!(keys.contains(&0xDB) && keys.contains(&0xDE));
    }
}

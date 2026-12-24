//! 비어 있는 힙을 운영체제에 돌려준다.
//!
//! Windows 의 기본 힙은 큰 작업이 한 번 지나가면 그때 늘린 구역을 비운 채로 들고 있는다. 상주 엔진은 실행이 끝난
//! 뒤에도 몇 시간씩 떠 있으므로, 쉬기 시작할 때 한 번 정리한다. 살아 있는 데이터는 건드리지 않는다.

/// 쓰지 않는 힙 구역을 돌려준다. Windows 밖에서는 아무 일도 하지 않는다.
#[cfg(windows)]
pub fn release_unused() {
    use std::ffi::c_void;
    extern "system" {
        fn GetProcessHeap() -> *mut c_void;
        fn HeapCompact(heap: *mut c_void, flags: u32) -> usize;
        fn HeapSetInformation(heap: *mut c_void, class: i32, info: *const c_void, len: usize) -> i32;
    }
    /// `HEAP_OPTIMIZE_RESOURCES_INFORMATION`.
    #[repr(C)]
    struct OptimizeResources {
        version: u32,
        flags: u32,
    }
    const HEAP_OPTIMIZE_RESOURCES: i32 = 3;
    let info = OptimizeResources { version: 1, flags: 0 };
    // SAFETY: 문서화된 힙 관리 호출이고 힙은 직렬화되어 있다(다른 스레드의 할당과 겹쳐도 된다). `info` 는 호출 동안 살아
    // 있으며 크기가 맞다. 실패해도 힙은 그대로라 결과를 보지 않는다. NULL 힙은 프로세스의 모든 힙을 뜻한다.
    unsafe {
        HeapSetInformation(
            std::ptr::null_mut(),
            HEAP_OPTIMIZE_RESOURCES,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of::<OptimizeResources>(),
        );
        HeapCompact(GetProcessHeap(), 0);
    }
}

#[cfg(not(windows))]
pub fn release_unused() {}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn live_data_survives_a_trim_and_the_heap_keeps_working() {
        let kept: Vec<String> = (0..2_000).map(|i| format!("{i}-{}", "x".repeat(i % 900))).collect();
        drop((0..2_000).map(|i| vec![1u8; 2_000 + i]).collect::<Vec<_>>());
        super::release_unused();
        assert!(kept.iter().enumerate().all(|(i, s)| s.starts_with(&format!("{i}-")) && s.ends_with(&"x".repeat(i % 900))));
        let again: Vec<Vec<u8>> = (0..500).map(|i| vec![7u8; 3_000 + i]).collect();
        assert!(again.iter().all(|v| v.iter().all(|b| *b == 7)));
    }
}

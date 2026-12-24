//! 긴 실행에서 메모리가 계속 늘지 않게 하는 힙 설정이 실행 파일에 들어 있는지 본다(`engine.manifest`).
#![cfg(all(windows, target_env = "msvc"))]

#[test]
fn the_engine_binary_asks_for_the_segment_heap() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_connect-engine")).unwrap();
    let wanted = b">SegmentHeap</heapType>";
    assert!(
        exe.windows(wanted.len()).any(|w| w == wanted),
        "engine.manifest was not embedded — check the link arguments in engine/build.rs"
    );
}

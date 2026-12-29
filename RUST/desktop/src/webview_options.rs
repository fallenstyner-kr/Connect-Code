//! 이 앱이 만드는 WebView 가 함께 쓰는 옵션 — 화면을 그래픽 카드로 그릴 것인가(`ui.gpuAcceleration`).
//!
//! 같은 데이터 폴더를 쓰는 WebView2 는 옵션도 같아야 만들어진다(다르면 0x8007139F). 그래서 WebView 는
//! 모두 [`builder`] 로 만들고, 다른 옵션으로 열린 창이 이미 있으면 본 창이 그 옵션에 맞춘다([`for_attempt`]).
use std::sync::atomic::{AtomicBool, Ordering};
use wry::WebViewBuilder;

static GPU: AtomicBool = AtomicBool::new(false);

/// 옵션을 직접 주면 wry 의 기본 옵션이 빠지므로 되풀이해 적는다(wry 0.57 `webview2/mod.rs`).
/// 그래픽 카드로 그리면 화면 크기에 따라 200~350MB 를 더 쓴다.
#[cfg(target_os = "windows")]
const WITHOUT_GPU: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required --disable-gpu";

/// 옵션이 다른 창이 있다는 오류([`other_options_in_use`])가 이 횟수만큼 난 뒤부터(약 2초) 다른 옵션도 번갈아
/// 써 본다. 그 전에는 방금 닫은 창이 정리되는 중일 수 있다.
const SAME_OPTION_TRIES: u32 = 7;

pub fn use_gpu(on: bool) {
    GPU.store(on, Ordering::SeqCst);
}

/// 같은 데이터 폴더를 다른 옵션으로 연 창이 있어 만들지 못했는가(`ERROR_INVALID_STATE`).
pub fn other_options_in_use(error: &wry::Error) -> bool {
    format!("{error:?}").contains("0x8007139F")
}

/// 옵션이 달라 `failures` 번 실패한 뒤의 시도에서 쓸 값.
pub fn for_attempt(wanted: bool, failures: u32) -> bool {
    let other = failures >= SAME_OPTION_TRIES && (failures - SAME_OPTION_TRIES) % 2 == 0;
    wanted != other
}

pub fn builder<'a>() -> WebViewBuilder<'a> {
    let builder = WebViewBuilder::new();
    #[cfg(target_os = "windows")]
    if !GPU.load(Ordering::SeqCst) {
        use wry::WebViewBuilderExtWindows;
        return builder.with_additional_browser_args(WITHOUT_GPU);
    }
    builder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_cannot_open_with_its_own_option_tries_the_other_one() {
        for wanted in [false, true] {
            let tried: Vec<bool> = (0..11).map(|failures| for_attempt(wanted, failures)).collect();
            assert!(tried[..7].iter().all(|gpu| *gpu == wanted), "{tried:?}");
            assert_eq!(tried[7..], [!wanted, wanted, !wanted, wanted]);
        }
    }

    /// 옵션이 다른 WebView 는 만들어지지 않는다 — 새로 만드는 곳도 `builder` 를 거쳐야 한다.
    #[test]
    fn every_webview_of_the_app_is_made_with_the_shared_options() {
        let made_directly = concat!("WebViewBuilder", "::new()");
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "rs") && path.file_name().is_some_and(|n| n != "webview_options.rs") {
                assert!(!std::fs::read_to_string(&path).unwrap().contains(made_directly), "{}", path.display());
            }
        }
    }
}

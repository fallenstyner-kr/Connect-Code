//! macOS·Linux 드라이버(plan_skydive P5). **실제 기기에서 한 번도 돌리지 않았다** — 설정
//! `desktop.experimentalUnix` 를 켜야만 쓰인다(기본 꺼짐). 계약(`driver.rs`)은 Windows 와 같다.
//!
//! - X11: `xdotool`·`xprop`·`xwd`·`xinput` 명령. 셸 없이 고정 경로에서 인자 배열로 부른다.
//! - Hyprland: `hyprctl`·`grim`. 비상 정지를 감시할 수 없어 **화면 읽기만** 한다.
//! - macOS: CoreGraphics 를 직접 부른다(`mac.rs`).
pub mod common;
#[cfg(any(target_os = "linux", test))]
pub mod hyprland;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(any(target_os = "linux", test))]
pub mod x11;

/// 이 세션에 맞는 Linux 드라이버. 지원하지 않는 Wayland 데스크톱(GNOME·KDE 등)은 `Unsupported`.
#[cfg(target_os = "linux")]
pub fn linux_driver(
    grid: Option<super::driver::GridSel>,
) -> Result<Box<dyn super::driver::DesktopDriver>, super::driver::DesktopError> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("HYPRLAND_INSTANCE_SIGNATURE") {
        Ok(Box::new(hyprland::HyprlandDriver::new(grid)))
    } else if set("DISPLAY") && !set("WAYLAND_DISPLAY") {
        Ok(Box::new(x11::X11Driver::new(grid)))
    } else {
        Err(super::driver::DesktopError::Unsupported)
    }
}

//! D-5 패키징 도구 CLI — 본문은 lib.rs::cli.

pub fn main() -> std::process::ExitCode {
    connect_vsixpack::cli(std::env::args().skip(1).collect())
}

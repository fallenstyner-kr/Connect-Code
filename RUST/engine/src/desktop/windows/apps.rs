//! `open` — 허용 목록 앱만, 고정된 설치 위치로만 실행한다 (opensky windows-apps.js 규칙).
//! PATH 검색 없음 · 심볼릭/재분석 지점 거부 · 오류에 전체 경로를 싣지 않는다(사용자 이름 노출 방지).
use super::ffi;
use crate::desktop::contract::{Folder, KnownApp};
use crate::desktop::driver::{DesktopError, OpenResult};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

enum Launch {
    /// 프로토콜·고정 시스템 프로그램 — `ShellExecute(open)`.
    Shell(String, Option<String>),
    /// 설치 위치 후보(환경 변수 루트 + 상대 경로).
    Installed(&'static str, &'static [(&'static str, &'static str)]),
    /// 스토어 앱 — 패키지 패밀리와 `shell:AppsFolder` 식별자.
    Store(&'static str, &'static str),
}

fn system32(exe: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    format!("{root}\\System32\\{exe}")
}

fn explorer(arg: Option<&str>) -> Launch {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    Launch::Shell(format!("{root}\\explorer.exe"), arg.map(str::to_string))
}

/// (실행 방법, 앞으로 올 것으로 예상되는 프로그램). 모르면 비워 둔다.
fn plan(app: KnownApp) -> (Launch, &'static [&'static str]) {
    let shell = |target: &str| Launch::Shell(target.to_string(), None);
    match app {
        KnownApp::Calendar => (shell("outlookcal:"), &[]),
        KnownApp::Mail => (shell("mailto:"), &[]),
        KnownApp::Calculator => (Launch::Shell(system32("calc.exe"), None), &["CalculatorApp.exe", "calc.exe", "ApplicationFrameHost.exe"]),
        KnownApp::Notepad => (Launch::Shell(system32("notepad.exe"), None), &["Notepad.exe"]),
        KnownApp::Files => (explorer(None), &["explorer.exe"]),
        KnownApp::Browser => (shell("https://www.google.com"), &[]),
        KnownApp::Settings => (shell("ms-settings:"), &[]),
        KnownApp::Music => (shell("spotify:"), &[]),
        KnownApp::Camera => (shell("microsoft.windows.camera:"), &[]),
        KnownApp::Slack => (shell("slack:"), &[]),
        KnownApp::Folder(folder) => {
            let arg = match folder {
                Folder::Desktop => "shell:Desktop",
                Folder::Downloads => "shell:Downloads",
                Folder::Documents => "shell:Personal",
                Folder::Pictures => "shell:My Pictures",
                Folder::Videos => "shell:My Video",
            };
            (explorer(Some(arg)), &["explorer.exe"])
        }
        KnownApp::Chrome => (
            Launch::Installed("Chrome", &[("ProgramFiles", "Google\\Chrome\\Application\\chrome.exe"), ("ProgramFiles(x86)", "Google\\Chrome\\Application\\chrome.exe"), ("LOCALAPPDATA", "Google\\Chrome\\Application\\chrome.exe")]),
            &["chrome.exe"],
        ),
        KnownApp::Edge => (
            Launch::Installed("Edge", &[("ProgramFiles(x86)", "Microsoft\\Edge\\Application\\msedge.exe"), ("ProgramFiles", "Microsoft\\Edge\\Application\\msedge.exe")]),
            &["msedge.exe"],
        ),
        KnownApp::Word => (
            Launch::Installed("Word", &[("ProgramFiles", "Microsoft Office\\root\\Office16\\WINWORD.EXE"), ("ProgramFiles(x86)", "Microsoft Office\\root\\Office16\\WINWORD.EXE")]),
            &["WINWORD.EXE"],
        ),
        KnownApp::Excel => (
            Launch::Installed("Excel", &[("ProgramFiles", "Microsoft Office\\root\\Office16\\EXCEL.EXE"), ("ProgramFiles(x86)", "Microsoft Office\\root\\Office16\\EXCEL.EXE")]),
            &["EXCEL.EXE"],
        ),
        KnownApp::VsCode => (
            Launch::Installed("VS Code", &[("ProgramFiles", "Microsoft VS Code\\Code.exe"), ("LOCALAPPDATA", "Programs\\Microsoft VS Code\\Code.exe")]),
            &["Code.exe"],
        ),
        KnownApp::WhatsApp => (Launch::Store("5319275A.WhatsAppDesktop_cv1g1gvanyjgm", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"), &[]),
        KnownApp::Teams => (Launch::Store("MSTeams_8wekyb3d8bbwe", "MSTeams_8wekyb3d8bbwe!MSTeams"), &[]),
    }
}

/// 드라이브 문자로 시작하는 절대 경로이고 `..` 가 없는가 (windows-apps.js).
fn is_plain_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
        && !path.split(['\\', '/']).any(|part| part == "..")
}

fn normalize(path: &str) -> String {
    path.trim_start_matches(r"\\?\").replace('/', "\\").to_lowercase()
}

/// 후보가 실제 파일이고, 정규 경로가 후보와 같을 때만(링크 우회 거부) 쓴다.
fn trusted_file(candidate: &Path) -> bool {
    let Some(text) = candidate.to_str() else { return false };
    if !is_plain_absolute(text) || !candidate.is_file() {
        return false;
    }
    std::fs::canonicalize(candidate)
        .ok()
        .and_then(|real| real.to_str().map(normalize))
        .is_some_and(|real| real == normalize(text))
}

fn installed_path(label: &str, candidates: &[(&str, &str)]) -> Result<PathBuf, DesktopError> {
    for (var, rel) in candidates {
        let Ok(root) = std::env::var(var) else { continue };
        if !is_plain_absolute(&root) {
            continue;
        }
        let candidate = Path::new(&root).join(rel);
        if trusted_file(&candidate) {
            return Ok(candidate);
        }
    }
    // 전체 경로는 오류에 넣지 않는다.
    Err(DesktopError::Os(format!("{label} was not found in a standard Windows installation.")))
}

/// 앱을 대신 열고 끝나는 도우미로 엔진 자신을 띄우는 인자.
const OPEN_ARG: &str = "--shell-open";
/// Windows 가 앱을 여는 호출을 이만큼만 기다린다. 넘으면 열렸는지 모르는 것으로 보고, 화면 확인은 부르는 쪽이 한다.
const OPEN_LIMIT: Duration = Duration::from_secs(10);
const OPEN_POLL: Duration = Duration::from_millis(25);

/// `poll` 이 답할 때까지 기다린다. `limit` 를 넘기거나 `cancel` 이면 `None`.
fn wait_for<T>(mut poll: impl FnMut() -> Option<T>, limit: Duration, cancel: &dyn Fn() -> bool) -> Option<T> {
    let began = Instant::now();
    loop {
        if let Some(done) = poll() {
            return Some(done);
        }
        if cancel() || began.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(OPEN_POLL);
    }
}

/// 도우미 없이 이 프로세스가 연다 — 여는 호출이 돌아오지 않아도 기다리는 쪽은 돌아온다.
fn shell_open_here(file: &str, params: Option<&str>, cancel: &dyn Fn() -> bool) -> Result<(), String> {
    let (file, params) = (file.to_string(), params.map(str::to_string));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("desktop-open".into())
        .spawn(move || {
            let _ = tx.send(ffi::shell_open(&file, params.as_deref()));
        })
        .map_err(|e| e.to_string())?;
    wait_for(|| rx.try_recv().ok(), OPEN_LIMIT, cancel).unwrap_or(Ok(()))
}

/// 엔진이 바로 열면 앱이 데스크톱 창의 작업 객체에 들어가 창을 닫을 때 함께 끝난다 — 작업에서 빠져나간 도우미가 연다.
/// 제한 시간을 넘기거나 중지되면 도우미만 끝내고 `Ok` 를 돌려준다(이미 열리기 시작한 앱은 그대로 둔다).
fn shell_open(file: &str, params: Option<&str>, cancel: &dyn Fn() -> bool) -> Result<(), String> {
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let engine = std::env::current_exe().ok().filter(|exe| exe.file_stem().is_some_and(|name| name.eq_ignore_ascii_case("connect-engine")));
    let Some(engine) = engine else { return shell_open_here(file, params, cancel) };
    let mut helper = Command::new(engine);
    helper.args([OPEN_ARG, file]).args(params).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut helper) = crate::process_tree::spawn_outside_job(&mut helper, CREATE_NO_WINDOW) else {
        return shell_open_here(file, params, cancel);
    };
    ffi::allow_foreground(helper.id());
    match wait_for(|| helper.try_wait().transpose(), OPEN_LIMIT, cancel) {
        Some(Ok(status)) if status.success() => Ok(()),
        Some(_) => Err("ShellExecute failed".into()),
        None => {
            let _ = helper.kill();
            let _ = helper.wait();
            Ok(())
        }
    }
}

/// 이 프로세스가 `shell_open` 의 도우미이면 열고 종료 코드를 돌려준다.
pub fn run_open_helper() -> Option<i32> {
    let mut args = std::env::args_os().skip(1).map(|arg| arg.into_string().ok());
    if args.next()?? != OPEN_ARG {
        return None;
    }
    let (file, params) = (args.next()??, args.next().flatten());
    Some(i32::from(ffi::shell_open(&file, params.as_deref()).is_err()))
}

pub fn open(app: KnownApp, cancel: &dyn Fn() -> bool) -> Result<OpenResult, DesktopError> {
    let (launch, expect) = plan(app);
    let os = |message: String| DesktopError::Os(message);
    match launch {
        Launch::Shell(file, params) => shell_open(&file, params.as_deref(), cancel).map_err(os)?,
        Launch::Installed(label, candidates) => {
            let path = installed_path(label, candidates)?;
            shell_open(&path.to_string_lossy(), None, cancel).map_err(os)?;
        }
        Launch::Store(family, app_id) => {
            if !ffi::package_installed(family) {
                return Err(os("The app is not installed.".into()));
            }
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            shell_open(&format!("{root}\\explorer.exe"), Some(&format!("shell:AppsFolder\\{app_id}")), cancel).map_err(os)?;
        }
    }
    Ok(OpenResult { expect_exe: expect.iter().map(|e| e.to_string()).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_absolute_roots_are_trusted() {
        assert!(is_plain_absolute("C:\\Program Files\\x.exe"));
        assert!(is_plain_absolute("d:/apps/x.exe"));
        assert!(!is_plain_absolute("Program Files\\x.exe"));
        assert!(!is_plain_absolute("C:\\apps\\..\\windows\\x.exe"));
        assert!(!is_plain_absolute("\\\\server\\share\\x.exe"));
        assert!(!is_plain_absolute(""));
    }

    #[test]
    fn a_missing_install_names_the_app_but_not_the_path() {
        let err = installed_path("Nothing", &[("CONNECT_NO_SUCH_ROOT", "x\\y.exe")]).unwrap_err().to_string();
        assert!(err.contains("Nothing") && err.contains("standard Windows installation"), "{err}");
        assert!(!err.contains('\\'), "{err}");
    }

    #[test]
    fn a_real_file_is_trusted_but_a_missing_one_is_not() {
        let exe = std::env::current_exe().unwrap();
        assert!(trusted_file(&exe));
        assert!(!trusted_file(&exe.with_file_name("no-such-file.exe")));
    }

    /// plan/48 DC-03: 여는 호출이 돌아오지 않아도 제한 시간이나 중지에서 끝난다.
    #[test]
    fn an_open_that_never_returns_is_given_up_at_the_limit_or_on_stop() {
        let began = Instant::now();
        assert_eq!(wait_for(|| None::<()>, Duration::from_millis(80), &|| false), None);
        assert_eq!(wait_for(|| None::<()>, Duration::from_secs(60), &|| began.elapsed() > Duration::from_millis(150)), None);
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        let mut polls = 0;
        let answer = wait_for(|| { polls += 1; (polls == 3).then_some(7) }, Duration::from_secs(5), &|| false);
        assert_eq!(answer, Some(7));
    }

    #[test]
    fn every_known_app_has_a_plan() {
        use KnownApp::*;
        for app in [Calendar, Mail, Calculator, Notepad, Files, Browser, Settings, Music, Camera, Slack, Chrome, Edge, Word, Excel, VsCode, WhatsApp, Teams, Folder(super::Folder::Downloads)] {
            let _ = plan(app);
        }
        assert_eq!(plan(KnownApp::Notepad).1, &["Notepad.exe"]);
        assert!(plan(KnownApp::Browser).1.is_empty());
    }
}

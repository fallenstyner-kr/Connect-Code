//! 셸 명령의 시간 초과를 요청 하나 동안 기억한다 — "timeout 을 늘리라"는 안내가 같은 명령의 끝없는 재실행이 되지 않게.
//!
//! 제한 시간이 됐는데 프로세스가 CPU 를 쓰고 있으면 끊지 않고 같은 길이만큼 **두 번까지** 미룬다(Windows 만 CPU 를 잰다).
//! 종료 시점의 최근 출력·CPU 로 "아직 일하는 중"과 "멈춤"을 가른다. 최대 시간(600초)에도 일하던 명령에 연장이 한 번도
//! 없었으면(CPU 없이 출력만) 2배를 **한 번** 주고, 멈췄던 명령이나 늘린 시간에도 끝나지 않은 명령은 실행 전에 거절한다.
//! 파일을 고치면 다시 실행할 수 있다(멈춤의 원인을 고치고 같은 시험을 다시 돌리는 것은 정상이다).

use crate::i18n::tr;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 보통의 최대 제한 시간(초).
pub const NORMAL_MAX_SECS: u64 = 600;
/// 일하던 명령에 한 번 주는 제한 시간(초).
pub const EXTENDED_MAX_SECS: u64 = NORMAL_MAX_SECS * 2;
/// 최근 이 구간의 출력·CPU 로 판정한다(짧은 제한에서는 제한의 절반).
const RECENT: Duration = Duration::from_secs(60);
/// CPU 를 쓰고 있는 명령의 제한 시간을 미루는 횟수.
const MAX_EXTENSIONS: u32 = 2;
/// 최대 시간을 넘긴 실행이 이만큼 쌓이면 사용자에게 보고하라고 안내한다.
const REPORT_AFTER: u32 = 2;

pub fn recent_window(limit: Duration) -> Duration {
    (limit / 2).min(RECENT)
}

/// 구간의 10% 넘게 CPU 를 썼는가.
pub fn cpu_busy(recent_cpu: Duration, window: Duration) -> bool {
    recent_cpu >= window / 10
}

/// 이 제한 시간에 줄 수 있는 자동 연장 횟수. 이미 늘려 준 시간(600초 초과)은 더 미루지 않는다.
pub fn extensions_for(limit: Duration) -> u32 {
    if limit.as_secs() <= NORMAL_MAX_SECS {
        MAX_EXTENSIONS
    } else {
        0
    }
}

/// 종료 직전의 활동.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    /// 마지막 출력 뒤 지난 시간. `None` 은 출력이 한 번도 없었다.
    pub since_output: Option<Duration>,
    /// 최근 `window` 동안 프로세스 트리가 쓴 CPU 시간. `None` 은 잴 수 없다(Windows 밖).
    pub recent_cpu: Option<Duration>,
    pub window: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Working,
    Stalled,
    Unknown,
}

/// 최근에 출력이 있었거나 CPU 를 구간의 10% 넘게 썼으면 일하던 중이다.
pub fn judge(activity: &Activity) -> Verdict {
    if activity.since_output.is_some_and(|d| d <= activity.window) {
        return Verdict::Working;
    }
    match activity.recent_cpu {
        Some(cpu) if cpu_busy(cpu, activity.window) => Verdict::Working,
        Some(_) => Verdict::Stalled,
        None => Verdict::Unknown,
    }
}

/// 누적 CPU 시간을 띄엄띄엄 적어 두고 "최근 `window` 동안"의 사용량을 돌려준다.
pub struct CpuSampler {
    window: Duration,
    samples: VecDeque<(Instant, Duration)>,
}

impl CpuSampler {
    pub fn new(window: Duration, start: Instant) -> Self {
        CpuSampler { window, samples: VecDeque::from([(start, Duration::ZERO)]) }
    }

    /// 다음 표본을 적을 때가 됐는가.
    pub fn due(&self, now: Instant) -> bool {
        let every = (self.window / 8).max(Duration::from_millis(100));
        self.samples.back().is_none_or(|(at, _)| now.duration_since(*at) >= every)
    }

    pub fn push(&mut self, now: Instant, total: Duration) {
        self.samples.push_back((now, total));
        // 구간 시작보다 오래된 표본은 하나만 남긴다.
        while self.samples.len() > 1 && now.duration_since(self.samples[1].0) >= self.window {
            self.samples.pop_front();
        }
    }

    pub fn recent(&self, total: Duration) -> Duration {
        total.saturating_sub(self.samples.front().map_or(Duration::ZERO, |(_, cpu)| *cpu))
    }
}

/// 시간 초과 뒤에 무엇을 하라고 할지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advice {
    /// 최대보다 짧은 제한에서 일하다 끊겼다.
    Longer,
    /// 최대보다 짧은 제한에서 멈춘 것으로 보인다(첫 번째).
    LooksStuck,
    /// 최대 시간에 CPU 없이 일하다 끊겼다 — 2배로 한 번 더.
    OnceMore,
    /// 멈춘 것으로 보여 더 실행하지 않는다.
    Stuck,
    /// 늘린 시간에도 끝나지 않았다.
    GiveUp,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Blocked,
    NeedsLonger,
}

#[derive(Default)]
struct Entry {
    stalls: u32,
    extension: bool,
    blocked: bool,
}

#[derive(Default)]
struct Run {
    commands: HashMap<String, Entry>,
    max_timeouts: u32,
}

fn runs() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Run>> {
    static RUNS: OnceLock<Mutex<HashMap<PathBuf, Run>>> = OnceLock::new();
    RUNS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn key(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 실행해도 되는가, 된다면 몇 초까지. 늘린 시간은 허용받은 명령에만 준다.
pub fn admit(cwd: &Path, command: &str, requested: Duration) -> Result<Duration, Refusal> {
    let runs = runs();
    match runs.get(cwd).and_then(|r| r.commands.get(&key(command))) {
        Some(entry) if entry.blocked => Err(Refusal::Blocked),
        Some(entry) if entry.extension && requested.as_secs() <= NORMAL_MAX_SECS => Err(Refusal::NeedsLonger),
        Some(entry) if entry.extension => Ok(requested.min(Duration::from_secs(EXTENDED_MAX_SECS))),
        _ => Ok(requested.min(Duration::from_secs(NORMAL_MAX_SECS))),
    }
}

/// 시간 초과를 적는다. `extensions` 는 이번 실행에서 미룬 횟수, 둘째 값은 "그만 시도하고 보고하라"를 덧붙일지.
pub fn timed_out(cwd: &Path, command: &str, limit: Duration, extensions: u32, verdict: Verdict) -> (Advice, bool) {
    let mut runs = runs();
    let run = runs.entry(cwd.to_path_buf()).or_default();
    if limit.as_secs() >= NORMAL_MAX_SECS {
        run.max_timeouts += 1;
    }
    let report = run.max_timeouts >= REPORT_AFTER;
    let entry = run.commands.entry(key(command)).or_default();
    entry.stalls += u32::from(verdict == Verdict::Stalled);
    let advice = if limit.as_secs() > NORMAL_MAX_SECS {
        Advice::GiveUp
    } else if limit.as_secs() == NORMAL_MAX_SECS {
        match (verdict, extensions) {
            (Verdict::Stalled, _) => Advice::Stuck,
            (_, 0) => Advice::OnceMore,
            _ => Advice::GiveUp,
        }
    } else if verdict != Verdict::Stalled {
        Advice::Longer
    } else if entry.stalls >= 2 {
        Advice::Stuck
    } else {
        Advice::LooksStuck
    };
    entry.extension = advice == Advice::OnceMore;
    entry.blocked = matches!(advice, Advice::Stuck | Advice::GiveUp);
    (advice, report)
}

/// 명령이 스스로 끝났다(성공·실패 무관) — 잊는다.
pub fn finished(cwd: &Path, command: &str) {
    if let Some(run) = runs().get_mut(cwd) {
        run.commands.remove(&key(command));
    }
}

/// 파일이 바뀌었다 — 막았던 명령을 다시 실행할 수 있다.
pub fn files_changed(cwd: &Path) {
    if let Some(run) = runs().get_mut(cwd) {
        run.commands.clear();
    }
}

/// 새 요청의 시작.
pub fn new_run(cwd: &Path) {
    runs().remove(cwd);
}

fn alternatives() -> String {
    tr(
        "다른 방법을 쓰세요: 범위를 나눠 실행하고(시험 하나·폴더 하나), 스스로 끝나지 않는 명령(서버·--watch·대화형 입력)인지 확인해 끝나는 옵션을 쓰세요. 교착·무한 반복이 의심되면 코드를 읽어 고치세요(파일을 고치면 다시 실행할 수 있습니다). 그래도 안 되면 사용자에게 직접 실행해 결과를 알려 달라고 요청하세요.",
        "Try another way: run a smaller part (one test, one folder), and check whether the command never ends by itself (server, --watch, interactive prompt) and use an option that makes it finish. If you suspect a deadlock or endless loop, read the code and fix it (after you change a file you may run it again). If that fails, ask the user to run it and tell you the result.",
    )
}

pub fn advice_text(advice: Advice, report: bool) -> String {
    let mut text = match advice {
        Advice::Longer => tr(
            "시간 제한을 넘겨 종료했습니다. 종료할 때까지 일하고 있었습니다 — 더 걸리는 작업은 timeout(초)을 최대 600 까지 지정하세요.",
            "Stopped at the time limit while still working. For longer work set timeout (seconds) up to 600.",
        ),
        Advice::LooksStuck => tr(
            "시간 제한을 넘겨 종료했는데, 마지막에는 출력도 CPU 사용도 없었습니다. 시간을 늘려도 끝나지 않을 수 있습니다. 서버·감시처럼 스스로 끝나지 않는 명령인지, 입력이나 다른 자원을 기다리는지 먼저 확인하세요.",
            "Stopped at the time limit, and near the end there was no output and no CPU use. A longer timeout may not help. First check whether this command never ends by itself (server, watcher) or is waiting for input or another resource.",
        ),
        Advice::OnceMore => tr(
            "600초를 넘겨 종료했지만 아직 일하고 있었습니다. 똑같은 명령을 timeout=1200 으로 한 번만 더 실행할 수 있습니다. 범위를 줄일 수 있으면 나눠 실행하는 편이 낫습니다.",
            "Stopped after 600s while still working. You may run this exact command once more with timeout=1200. If you can narrow it, running smaller parts is better.",
        ),
        Advice::Stuck => format!("{} {}", tr("시간 제한을 넘겨 종료했고 멈춘 것으로 보입니다(최근 출력·CPU 사용 없음). 같은 명령은 더 실행하지 않습니다.", "Stopped at the time limit and it looked stuck (no recent output or CPU use). This command will not be run again."), alternatives()),
        Advice::GiveUp => format!("{} {}", tr("늘린 시간에도 끝나지 않았습니다. 같은 명령은 더 실행하지 않습니다.", "It did not finish even with the longer limit. This command will not be run again."), alternatives()),
    };
    if report {
        text.push(' ');
        text.push_str(&tr(
            "이번 요청에서 최대 시간을 넘긴 실행이 2번 이상입니다 — 더 시도하지 말고 지금까지 확인한 것을 사용자에게 보고하세요.",
            "Two or more runs in this request have hit the maximum time. Stop retrying and report what you found to the user.",
        ));
    }
    text
}

pub fn extension_text(extensions: u32, total: Duration) -> String {
    let secs = total.as_secs();
    tr(
        &format!("CPU 를 쓰고 있어 제한 시간을 {extensions}번 연장했습니다(총 {secs}초)."),
        &format!("The time limit was extended {extensions} time(s) because the command was using CPU ({secs}s in total)."),
    )
}

pub fn refusal_text(refusal: &Refusal) -> String {
    match refusal {
        Refusal::Blocked => format!("{} {}", tr("이 명령은 앞서 시간 초과로 끝나 실행하지 않았습니다.", "Not run: this command already failed by timing out."), alternatives()),
        Refusal::NeedsLonger => tr(
            "이 명령은 600초에 끝나지 않았으므로 같은 시간으로는 실행하지 않았습니다. timeout=1200 을 지정해 한 번 더 실행하거나 범위를 나누세요.",
            "Not run: this command did not finish in 600s. Run it once more with timeout=1200, or run smaller parts.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        PathBuf::from(format!("shell-timeouts-test-{name}-{}", uuid::Uuid::new_v4()))
    }

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn recent_output_or_cpu_means_working() {
        let base = Activity { since_output: None, recent_cpu: Some(Duration::ZERO), window: secs(60) };
        assert_eq!(judge(&base), Verdict::Stalled);
        assert_eq!(judge(&Activity { since_output: Some(secs(5)), ..base }), Verdict::Working);
        assert_eq!(judge(&Activity { since_output: Some(secs(500)), ..base }), Verdict::Stalled);
        assert_eq!(judge(&Activity { recent_cpu: Some(secs(6)), ..base }), Verdict::Working);
        assert_eq!(judge(&Activity { recent_cpu: None, ..base }), Verdict::Unknown);
        assert_eq!(recent_window(secs(600)), secs(60));
        assert_eq!(recent_window(secs(4)), secs(2));
    }

    #[test]
    fn a_working_command_gets_double_time_once_and_is_then_blocked() {
        let cwd = dir("once");
        assert_eq!(admit(&cwd, "cargo test", secs(1200)), Ok(secs(600)), "허락 없이는 600 까지");
        assert_eq!(timed_out(&cwd, "cargo test", secs(600), 0, Verdict::Working), (Advice::OnceMore, false));
        assert_eq!(admit(&cwd, "cargo  test ", secs(600)), Err(Refusal::NeedsLonger), "같은 시간으로는 다시 돌리지 않는다");
        assert_eq!(admit(&cwd, "cargo test", secs(1200)), Ok(secs(1200)));
        assert_eq!(admit(&cwd, "cargo test -p a", secs(1200)), Ok(secs(600)), "다른 명령에는 주지 않는다");
        assert_eq!(timed_out(&cwd, "cargo test", secs(1200), 0, Verdict::Working), (Advice::GiveUp, true));
        assert_eq!(admit(&cwd, "cargo test", secs(1200)), Err(Refusal::Blocked));
    }

    #[test]
    fn a_stalled_command_gets_no_extra_time() {
        let cwd = dir("stall");
        assert_eq!(timed_out(&cwd, "npm run dev", secs(600), 0, Verdict::Stalled).0, Advice::Stuck);
        assert_eq!(admit(&cwd, "npm run dev", secs(1200)), Err(Refusal::Blocked));
        // 짧은 제한에서는 한 번 더 기회를 주고, 두 번째에 막는다.
        assert_eq!(timed_out(&cwd, "serve", secs(60), 0, Verdict::Stalled).0, Advice::LooksStuck);
        assert_eq!(admit(&cwd, "serve", secs(600)), Ok(secs(600)));
        assert_eq!(timed_out(&cwd, "serve", secs(600), 0, Verdict::Stalled).0, Advice::Stuck);
        assert_eq!(timed_out(&cwd, "build", secs(60), 2, Verdict::Working).0, Advice::Longer);
    }

    #[test]
    fn a_command_that_used_the_automatic_extensions_is_not_offered_more() {
        let cwd = dir("extended");
        assert_eq!(timed_out(&cwd, "cargo test", secs(600), 2, Verdict::Working).0, Advice::GiveUp);
        assert_eq!(admit(&cwd, "cargo test", secs(1200)), Err(Refusal::Blocked));
        assert_eq!(timed_out(&cwd, "build", secs(600), 1, Verdict::Stalled).0, Advice::Stuck);
        assert_eq!((extensions_for(secs(600)), extensions_for(secs(1200))), (2, 0));
    }

    #[test]
    fn changed_files_a_new_run_or_a_finished_command_clear_the_block() {
        let cwd = dir("clear");
        let block = |cwd: &Path| timed_out(cwd, "test", secs(600), 0, Verdict::Stalled);
        block(&cwd);
        files_changed(&cwd);
        assert_eq!(admit(&cwd, "test", secs(600)), Ok(secs(600)));
        assert!(block(&cwd).1, "보고 안내를 위한 횟수는 파일을 고쳐도 남는다");
        new_run(&cwd);
        assert_eq!(admit(&cwd, "test", secs(600)), Ok(secs(600)));
        assert!(!block(&cwd).1);
        finished(&cwd, "test");
        assert_eq!(admit(&cwd, "test", secs(600)), Ok(secs(600)));
    }

    #[test]
    fn cpu_sampler_reports_only_the_recent_part() {
        let start = Instant::now();
        let mut s = CpuSampler::new(secs(60), start);
        for t in 1..=100u64 {
            // 처음 30초만 바빴다.
            s.push(start + secs(t * 2), secs(t.min(15)));
        }
        assert_eq!(s.recent(secs(15)), Duration::ZERO);
        assert!(s.samples.len() <= 32, "{}", s.samples.len());
    }
}

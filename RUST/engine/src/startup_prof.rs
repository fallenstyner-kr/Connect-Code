//! 콜드스타트 계측(plan2 P2-7) — `--profile-startup` 이나 `CONNECT_CODE_PROFILE_STARTUP=1` 일 때만
//! 단계별 경과 시간을 로그 폴더의 `startup-perf-*.txt` 에 남긴다. 단계 이름과 ms 뿐이고 내용은 싣지 않는다.
use std::sync::Mutex;
use std::time::Instant;

struct Profile {
    started: Instant,
    enabled: bool,
    marks: Vec<(&'static str, u128)>,
}

static PROFILE: Mutex<Option<Profile>> = Mutex::new(None);

fn profile() -> std::sync::MutexGuard<'static, Option<Profile>> {
    PROFILE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `main` 첫 줄에서 시작 시각을 잡는다.
pub fn begin() {
    *profile() = Some(Profile { started: Instant::now(), enabled: false, marks: Vec::new() });
}

pub fn enable(flag: bool) {
    let by_env = std::env::var("CONNECT_CODE_PROFILE_STARTUP").is_ok_and(|v| v == "1");
    if let Some(p) = profile().as_mut() {
        p.enabled = flag || by_env;
    }
}

/// 단계가 처음 끝난 시각 — 같은 이름은 한 번만.
pub fn mark(phase: &'static str) {
    if let Some(p) = profile().as_mut() {
        if p.enabled && !p.marks.iter().any(|(name, _)| *name == phase) {
            let at = p.started.elapsed().as_millis();
            p.marks.push((phase, at));
        }
    }
}

fn report(marks: &[(&'static str, u128)]) -> String {
    let mut previous = 0;
    let mut text = String::from("phase\ttook_ms\tat_ms\n");
    for (name, at) in marks {
        text.push_str(&format!("{name}\t{}\t{at}\n", at.saturating_sub(previous)));
        previous = *at;
    }
    text
}

/// 켜져 있으면 `run_end` 까지 적어 파일로 남긴다.
pub fn finish() -> Option<std::path::PathBuf> {
    mark("run_end");
    let taken = profile().take()?;
    if !taken.enabled {
        return None;
    }
    let dir = crate::session::shared_logs_dir();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("startup-perf-{stamp}-{}.txt", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::write(&path, report(&taken.marks)).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn report_shows_each_phase_length() {
        let text = super::report(&[("config_loaded", 12), ("first_token", 40)]);
        assert_eq!(text, "phase\ttook_ms\tat_ms\nconfig_loaded\t12\t12\nfirst_token\t28\t40\n");
    }
}

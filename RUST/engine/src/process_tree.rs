//! Windows 프로세스 트리 종료.
//!
//! `taskkill /T` 는 프로세스를 하나 더 띄워야 해서 느린 PC 에서 한 번에 3~4초가 걸렸다 —
//! 창 닫기 · 중지 · 명령 중단이 모두 그만큼 늦어졌다. 같은 일을 API 호출로 한다.

use std::collections::HashMap;

const SNAPSHOT_PROCESSES: u32 = 0x0000_0002;
const INVALID_HANDLE: isize = -1;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
/// 끝내라고 한 프로세스가 실제로 사라지기를 기다리는 한도(전체).
const EXIT_WAIT_MS: u64 = 2_000;
/// 끝내는 사이에 새로 생긴 자식을 다시 찾는 횟수.
const PASSES: usize = 3;

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    default_heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn TerminateProcess(process: isize, code: u32) -> i32;
    fn GetProcessTimes(process: isize, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn CloseHandle(handle: isize) -> i32;
}

/// 지금 있는 프로세스의 `(pid, 부모 pid)`.
fn snapshot() -> Vec<(u32, u32)> {
    entries().into_iter().map(|(pid, parent, _)| (pid, parent)).collect()
}

/// 지금 프로세스의 조상 가운데 실행 파일 이름이 `prefix` 로 시작하는 것의 pid.
pub fn ancestors_starting_with(prefix: &str) -> Vec<u32> {
    let processes: HashMap<u32, (u32, String)> = entries().into_iter().map(|(pid, parent, exe)| (pid, (parent, exe))).collect();
    let mut pid = std::process::id();
    let mut seen = vec![pid];
    let mut found = Vec::new();
    while let Some(&(parent, _)) = processes.get(&pid) {
        let Some((_, exe)) = processes.get(&parent) else { break };
        if parent == 0 || seen.contains(&parent) {
            break;
        }
        if exe.to_ascii_lowercase().starts_with(prefix) {
            found.push(parent);
        }
        seen.push(parent);
        pid = parent;
    }
    found
}

fn entries() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    // SAFETY: 스냅샷 핸들은 아래에서 닫고, 항목 버퍼는 크기를 적어 넘기는 지역 값이다.
    unsafe {
        let handle = CreateToolhelp32Snapshot(SNAPSHOT_PROCESSES, 0);
        if handle == INVALID_HANDLE {
            return out;
        }
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut more = Process32FirstW(handle, &mut entry);
        while more != 0 {
            let length = entry.exe.iter().position(|&c| c == 0).unwrap_or(entry.exe.len());
            out.push((entry.pid, entry.parent, String::from_utf16_lossy(&entry.exe[..length])));
            more = Process32NextW(handle, &mut entry);
        }
        CloseHandle(handle);
    }
    out
}

/// `pid` 가 띄운 프로세스와 그 자손 — 콘솔 창을 맡는 `conhost` 는 뺀다.
pub fn descendants(pid: u32) -> std::collections::HashSet<u32> {
    let processes = entries();
    // 끝난 부모의 pid 를 다른 프로세스가 다시 쓰면 남의 자식이 붙는다 — 부모보다 먼저 생긴 것은 뺀다.
    let older = |child: u32, parent: u32| matches!((Held::open(child), Held::open(parent)), (Some(c), Some(p)) if c.created < p.created);
    let mut found = std::collections::HashSet::new();
    let mut next = vec![pid];
    while let Some(parent) = next.pop() {
        for (child, _, _) in processes.iter().filter(|(child, of, exe)| *of == parent && *child != pid && !exe.eq_ignore_ascii_case("conhost.exe")) {
            if !older(*child, parent) && found.insert(*child) {
                next.push(*child);
            }
        }
    }
    found
}

/// 붙잡은 프로세스. 핸들을 쥔 동안에는 그 pid 가 다른 프로세스에 다시 쓰이지 않는다.
struct Held {
    handle: isize,
    created: u64,
}

impl Held {
    fn open(pid: u32) -> Option<Held> {
        // SAFETY: 실패하면 0 이고, 성공한 핸들은 `Drop` 에서 한 번 닫는다.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
        if handle == 0 {
            return None;
        }
        let (mut created, mut other) = (FileTime::default(), [FileTime::default(); 3]);
        let [a, b, c] = &mut other;
        // SAFETY: 방금 연 핸들과 지역 버퍼.
        unsafe { GetProcessTimes(handle, &mut created, a, b, c) };
        Some(Held {
            handle,
            created: (u64::from(created.high) << 32) | u64::from(created.low),
        })
    }

    fn terminate(&self) {
        // SAFETY: 살아 있는 핸들. 이미 끝난 프로세스면 실패할 뿐이다.
        unsafe { TerminateProcess(self.handle, 1) };
    }

    fn wait(&self, milliseconds: u32) {
        // SAFETY: 살아 있는 핸들.
        unsafe { WaitForSingleObject(self.handle, milliseconds) };
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: `open` 이 만든 핸들을 한 번만 닫는다.
        unsafe { CloseHandle(self.handle) };
    }
}

/// `pid` 프로세스가 만들어진 때. 볼 수 없으면 `None`.
pub fn started_at(pid: u32) -> Option<std::time::SystemTime> {
    /// 1601-01-01 부터 1970-01-01 까지의 100ns 단위.
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    let since = Held::open(pid)?.created.checked_sub(UNIX_EPOCH_TICKS)?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_nanos(since * 100))
}

/// 데스크톱 창의 작업 객체에서 빠져나간 프로세스를 띄운다 — 창을 닫아도 함께 끝나지 않는다.
/// 바깥 작업이 빠져나가는 것을 허용하지 않으면 그냥 띄운다.
pub fn spawn_outside_job(command: &mut std::process::Command, flags: u32) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB).spawn().or_else(|_| command.creation_flags(flags).spawn())
}

/// `pid` 와 그 자손을 모두 끝낸다.
pub fn kill(pid: u32) {
    let Some(root) = Held::open(pid) else { return };
    root.terminate();
    let mut held: HashMap<u32, Held> = HashMap::from([(pid, root)]);
    for _ in 0..PASSES {
        let processes = snapshot();
        let mut found = false;
        // 한 번 훑는 순서가 부모보다 자식이 먼저일 수 있어 더 늘지 않을 때까지 돈다.
        loop {
            let mut grew = false;
            for &(child, parent) in &processes {
                if child == 0 || held.contains_key(&child) {
                    continue;
                }
                let Some(parent_created) = held.get(&parent).map(|p| p.created) else { continue };
                let Some(process) = Held::open(child) else { continue };
                // 부모보다 먼저 생긴 프로세스는 남의 것이다 — 부모의 pid 가 재사용된 흔적.
                if process.created < parent_created {
                    continue;
                }
                process.terminate();
                held.insert(child, process);
                grew = true;
                found = true;
            }
            if !grew {
                break;
            }
        }
        if !found {
            break;
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(EXIT_WAIT_MS);
    for process in held.values() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        process.wait(left.as_millis() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn descendants(root: u32) -> Vec<u32> {
        let processes = snapshot();
        let mut found = vec![root];
        let mut i = 0;
        while i < found.len() {
            let parent = found[i];
            found.extend(processes.iter().filter(|(c, p)| *p == parent && !found.contains(c)).map(|(c, _)| *c).collect::<Vec<_>>());
            i += 1;
        }
        found.split_off(1)
    }

    #[test]
    fn kill_ends_the_process_and_its_grandchildren_and_nothing_else() {
        let spawn = || {
            Command::new("cmd")
                .args(["/C", "cmd /C ping -n 60 127.0.0.1"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut target = spawn();
        let mut bystander = spawn();
        let started = Instant::now();
        let tree = loop {
            let tree = descendants(target.id());
            // cmd → cmd → ping
            if tree.len() >= 2 || started.elapsed() > Duration::from_secs(20) {
                break tree;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(tree.len() >= 2, "child processes did not start: {tree:?}");

        let clock = Instant::now();
        kill(target.id());
        let took = clock.elapsed();

        assert!(target.try_wait().unwrap().is_some(), "root is still running");
        for pid in &tree {
            // 핸들을 놓은 뒤에는 목록에서 사라진다.
            assert!(!snapshot().iter().any(|(p, _)| p == pid), "child {pid} is still running");
        }
        assert!(bystander.try_wait().unwrap().is_none(), "an unrelated process was killed");
        assert!(took < Duration::from_millis(EXIT_WAIT_MS), "took {took:?}");
        kill(bystander.id());
        let _ = (target.wait(), bystander.wait());
    }

    #[test]
    fn descendants_are_the_programs_a_process_started() {
        let mut root = Command::new("cmd").args(["/C", "cmd /C ping -n 60 127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let started = Instant::now();
        while super::descendants(root.id()).len() < 2 && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let found = super::descendants(root.id());
        // cmd → cmd → ping. 콘솔 창을 맡는 프로세스와 자기 자신은 세지 않는다.
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(!found.contains(&root.id()));
        assert!(super::descendants(std::process::id()).contains(&root.id()));
        kill(root.id());
        let _ = root.wait();
        assert!(super::descendants(root.id()).is_empty());
    }

    #[test]
    fn kill_ignores_a_process_that_does_not_exist() {
        kill(0);
        kill(u32::MAX - 3);
    }
}

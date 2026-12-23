//! 시나리오 등록과 공통 도우미. 각 시나리오는 새로 실은 화면에서 시작하므로 단독·임의 순서로 돈다.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

use crate::cli::Opts;
use crate::engine::{self, ChildGuard};
use crate::report::Scenario as Report;
use crate::webview::{self, lock, Cmd, IpcBus};

mod agents;
mod basic;
mod daemon;
mod delegation;
mod interactive;
mod mock;

/// 엔진이 스스로 끝나길 기다리는 시간.
const RUN_EXIT_WAIT: Duration = Duration::from_secs(15);

pub struct Def {
    pub id: &'static str,
    pub name: &'static str,
    pub run: fn(&Ctx, &mut Report),
    pub daemon: bool,
    pub needs_question: bool,
}

const fn def(id: &'static str, name: &'static str, run: fn(&Ctx, &mut Report)) -> Def {
    Def { id, name, run, daemon: false, needs_question: false }
}

pub const ALL: &[Def] = &[
    def("send", "1 보내기 버튼", basic::send),
    def("permission", "2 승인 버튼", interactive::permission),
    def("stop", "3 중지 버튼", interactive::stop),
    def("deny", "4 거부 버튼", interactive::deny),
    Def { needs_question: true, ..def("question", "5 질문 버튼", interactive::question) },
    def("header", "6 헤더 select", basic::header),
    def("render", "7 렌더 디테일", basic::render),
    def("agents", "10 에이전트 카드", agents::agents),
    def("sub-agent", "11 하위 에이전트 호출", delegation::sub_agent_call),
    def("delegate", "12 작업 위임", delegation::delegate_task),
    def("tool-search", "13 도구 검색", delegation::tool_search),
    def("tool-limit", "14 도구 호출 한도", delegation::tool_limit),
    def("profile-model", "15 프로필 모델", delegation::profile_model),
    Def { daemon: true, ..def("daemon-multiturn", "8 데몬 다중 턴", daemon::multiturn) },
    Def { daemon: true, ..def("daemon-steering", "9 데몬 조향", daemon::steering) },
];

/// 이번 실행에서 돌릴 시나리오 — `--only` 는 적은 순서대로.
pub fn select(opts: &Opts) -> Vec<&'static Def> {
    let picked: Vec<&'static Def> = if opts.only.is_empty() {
        ALL.iter().filter(|d| opts.with_daemon || !d.daemon).collect()
    } else {
        opts.only.iter().filter_map(|id| ALL.iter().find(|d| d.id == id)).collect()
    };
    picked.into_iter().filter(|d| !opts.skip.iter().any(|s| s == d.id)).collect()
}

#[derive(Clone)]
pub struct Ctx {
    pub bus: Arc<IpcBus>,
    pub proxy: EventLoopProxy<Cmd>,
    pub engine_bin: PathBuf,
    pub workspace: String,
    pub config_file: String,
    pub question_config: Option<String>,
    /// 엔진을 띄울 때마다 1 씩 올라 실행별 조종·세션 파일 이름을 정한다(엔진끼리 inbox 를 나눠 갖지 않게).
    run_seq: Arc<AtomicUsize>,
    /// 지금 시나리오의 마감. 모든 대기가 이 안으로 잘린다.
    pub deadline: Arc<Mutex<Option<Instant>>>,
}

impl Ctx {
    pub fn new(opts: &Opts, engine_bin: PathBuf, bus: Arc<IpcBus>, proxy: EventLoopProxy<Cmd>) -> Self {
        Ctx {
            bus,
            proxy,
            engine_bin,
            workspace: opts.workspace.clone(),
            config_file: opts.config_file.clone(),
            question_config: opts.question_config.clone(),
            run_seq: Arc::default(),
            deadline: Arc::default(),
        }
    }

    fn run_file(&self, kind: &str) -> PathBuf {
        Path::new(&self.workspace).join(format!("{kind}-{}.json", self.run_seq.load(Ordering::SeqCst)))
    }

    /// 현재(가장 최근 시작한) 실행의 조종 파일 — 응답·중지는 이 파일의 inbox 로 쓴다.
    pub fn control_file(&self) -> PathBuf {
        self.run_file("control")
    }

    pub fn session_file(&self) -> PathBuf {
        self.run_file("session")
    }

    pub fn expired(&self) -> bool {
        lock(&self.deadline).is_some_and(|d| Instant::now() >= d)
    }

    fn clamp(&self, ms: u64) -> Duration {
        let wanted = Duration::from_millis(ms);
        match *lock(&self.deadline) {
            Some(d) => wanted.min(d.saturating_duration_since(Instant::now())),
            None => wanted,
        }
    }

    pub fn eval(&self, js: &str) -> String {
        webview::eval(&self.proxy, js, self.clamp(15_000).max(Duration::from_millis(500)))
    }

    pub fn wait_ipc(&self, type_name: &str, timeout_ms: u64) -> Option<Value> {
        self.bus.wait(self.clamp(timeout_ms), |m| m["type"] == type_name)
    }

    pub fn wait_dom(&self, expr: &str, timeout_ms: u64) -> String {
        webview::wait_for_dom(&self.proxy, &self.bus, expr, self.clamp(timeout_ms), || false)
    }

    /// `wait_dom` + 엔진 감시 — 엔진이 끝났는데 화면이 안 바뀌면 한도를 다 채우지 않는다.
    /// 호출자는 빈 값이면 `child.diag()` 를 사유로 쓴다.
    pub fn wait_dom_alive(&self, expr: &str, timeout_ms: u64, child: &mut ChildGuard) -> String {
        webview::wait_for_dom(&self.proxy, &self.bus, expr, self.clamp(timeout_ms), || child.finished())
    }

    /// 화면을 새로 싣는다 — 앞 시나리오의 DOM · 화면 내부 상태 · 남은 IPC 를 버린다.
    pub fn reset_webview(&self) -> bool {
        self.bus.clear();
        let (tx, rx) = mpsc::channel();
        if self.proxy.send_event(Cmd::Reload(tx)).is_err() || rx.recv_timeout(Duration::from_secs(5)).is_err() {
            return false;
        }
        self.wait_ipc("ready", 20_000).is_some()
    }

    /// 입력창에 적고 보내기를 눌러 화면이 낸 `prompt` 를 받는다.
    pub fn click_send(&self, text: &str) -> Option<Value> {
        self.bus.clear();
        self.eval(&format!(
            "(function(){{var i=document.getElementById('input');i.value={};\
             i.dispatchEvent(new Event('input',{{bubbles:true}}));\
             document.getElementById('sendButton').click();return 'done';}})()",
            webview::js_literal(text)
        ));
        self.wait_ipc("prompt", 10_000)
    }

    /// 실행마다 고유한 조종·세션 파일로 엔진을 띄운다.
    pub fn start_engine(&self, prompt: &str, config_file: &str, daemon: bool) -> Result<ChildGuard, String> {
        self.start_engine_env(prompt, config_file, daemon, &[])
    }

    /// `start_engine` + 자식 엔진에만 주는 환경 변수(이 프로세스의 환경은 바꾸지 않는다).
    pub fn start_engine_env(&self, prompt: &str, config_file: &str, daemon: bool, env: &[(&str, &str)]) -> Result<ChildGuard, String> {
        self.run_seq.fetch_add(1, Ordering::SeqCst);
        let session_file = self.session_file();
        let control_file = self.control_file();
        connect_engine::control::clear_stale(&control_file);
        // 이전 실행의 히스토리가 있으면 스텁이 has_tool_result 로 도구를 안 호출한다.
        let _ = std::fs::remove_file(&session_file);

        let mut command = Command::new(&self.engine_bin);
        command
            .arg("run")
            .arg(prompt)
            .arg("--session")
            .arg(&session_file)
            .arg("--queue-control-file")
            .arg(&control_file)
            .args(["--cwd", &self.workspace, "--config", config_file])
            .args(["--output-format", "webview", "--host-language", "ko-KR"])
            // 원본 harness(vs2022 CliProcess.cs) 가 넘기는 플래그 — 카드 대기는 이걸로 켜진다
            // (Plan 137 D-3 옵트인). 없으면 카드를 안 내고 기본값으로 진행한다.
            .arg("--interactive-control");
        if daemon {
            command.arg("--daemon");
        }
        engine::isolate(&mut command);
        // 시나리오가 주는 값이 뒤에 와서 이긴다(`agents` 는 설정을 둔 자기 데이터 폴더를 쓴다).
        command.envs(env.iter().copied());
        engine::spawn(command, &self.proxy).map_err(|e| format!("cannot start {}: {e}", self.engine_bin.display()))
    }

    /// 화면에서 지시를 보내고 엔진을 띄운다.
    pub fn submit_and_start(&self, text: &str, config_file: &str, daemon: bool) -> Result<ChildGuard, String> {
        let prompt = self.click_send(text).ok_or("the send button posted no prompt")?;
        self.start_engine(prompt["value"].as_str().unwrap_or(""), config_file, daemon)
    }

    /// 승인 카드 클릭(`permissionDecision`)에 대한 응답을 엔진 조종 inbox 에 쓴다.
    /// 기록은 엔진의 원자 기록기(`control::write_permission_decision`)를 그대로 쓴다.
    pub fn answer_permission(&self, decision: &Value, c: &mut Report) {
        let request_id = decision["requestId"].as_str().unwrap_or("");
        let note = decision["note"].as_str().unwrap_or("");
        let (approved, remember, for_run) = engine::decision_flags(decision["decision"].as_str().unwrap_or(""));
        if let Err(e) = connect_engine::control::write_permission_decision(&self.control_file(), request_id, approved, note, remember, for_run) {
            c.check("permission response written", false, Some(e.to_string()));
        }
    }

    /// 엔진이 스스로 끝나길 기다려 종료 코드를 검사한다. 끝나지 않으면(시간 초과로 강제 종료) 실패.
    pub fn finish_run(&self, c: &mut Report, name: &str, child: &mut ChildGuard, expect: i32) {
        let code = child.wait_exit(self.clamp(RUN_EXIT_WAIT.as_millis() as u64));
        let detail = match code {
            Some(code) => format!("exit code {code}, expected {expect}; {}", child.diag()),
            None => format!("did not exit in time and was stopped; {}", child.diag()),
        };
        c.check(name, code == Some(expect), Some(detail));
    }
}

/// 실행별 조종·세션 파일을 지운다(시험 작업 폴더에 남기지 않는다).
pub fn cleanup_run_files(workspace: &str) {
    let Ok(entries) = std::fs::read_dir(workspace) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_run_file = (name.starts_with("control-") && (name.ends_with(".json") || name.ends_with(".inbox")))
            || (name.starts_with("session-") && name.ends_with(".json"))
            // 멀티에이전트 시나리오가 만든 별도 데이터 루트.
            || name == "agents-data"
            || delegation::is_scenario_data(&name);
        if !is_run_file {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_scenarios_respects_only_and_skip() {
        let ids = |line: &str| {
            let args: Vec<String> = format!("ws c {line}").split_whitespace().map(String::from).collect();
            let known: Vec<&str> = ALL.iter().map(|d| d.id).collect();
            let Ok(crate::cli::Parsed::Run(o)) = crate::cli::parse(&args, &known) else { panic!("{line}") };
            select(&o).iter().map(|d| d.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(""), ["send", "permission", "stop", "deny", "question", "header", "render", "agents", "sub-agent", "delegate", "tool-search", "tool-limit", "profile-model"]);
        assert_eq!(ids("--with-daemon").len(), 15);
        assert_eq!(ids("--only question,header,send"), ["question", "header", "send"]);
        assert_eq!(ids("--only daemon-steering"), ["daemon-steering"]);
        assert_eq!(
            ids("--skip send,permission,stop,deny,question"),
            ["header", "render", "agents", "sub-agent", "delegate", "tool-search", "tool-limit", "profile-model"]
        );
    }
}

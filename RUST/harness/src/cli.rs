//! 명령줄 해석 — 위치 인자 3개(기존 형식)와 연속 실행 옵션.

use std::path::PathBuf;

pub const USAGE: &str = "usage: connect-harness <workspace> <config.json> [question-config.json] [options]

options:
  --only <ids>              run these scenarios, in this order (comma separated)
  --skip <ids>              leave these scenarios out
  --list                    print the scenario ids and exit
  --repeat <N>              run everything N times in the same window (default 1)
  --fail-fast               stop after the first scenario that fails
  --scenario-timeout <sec>  time limit per scenario (default 90, 0 = none)
  --with-daemon             also run the --daemon scenarios
  --strict-skip             count a skipped scenario (e.g. question without a question config) as a failure
  --json                    print a JSON report on stdout (progress goes to stderr)
  --report <path>           also write the JSON report to a file
  --watch                   run again when the engine or a config file changes (type q to quit)";

pub const DEFAULT_SCENARIO_TIMEOUT_SEC: u64 = 90;

#[derive(Debug, Clone)]
pub struct Opts {
    pub workspace: String,
    pub config_file: String,
    pub question_config: Option<String>,
    pub only: Vec<String>,
    pub skip: Vec<String>,
    pub repeat: u32,
    pub fail_fast: bool,
    pub scenario_timeout: u64,
    pub json: bool,
    pub report: Option<PathBuf>,
    pub watch: bool,
    pub with_daemon: bool,
    /// 건너뛴 시나리오를 실패로 친다(기본은 요약에 보이기만 한다).
    pub strict_skip: bool,
}

#[derive(Debug)]
pub enum Parsed {
    Run(Box<Opts>),
    List,
}

/// `known` 은 등록된 시나리오 id — 오타가 조용히 "0개 실행, 통과" 가 되지 않게 거부한다.
pub fn parse(args: &[String], known: &[&str]) -> Result<Parsed, String> {
    let mut positional: Vec<String> = Vec::new();
    let mut opts = Opts {
        workspace: String::new(),
        config_file: String::new(),
        question_config: None,
        only: Vec::new(),
        skip: Vec::new(),
        repeat: 1,
        fail_fast: false,
        scenario_timeout: DEFAULT_SCENARIO_TIMEOUT_SEC,
        json: false,
        report: None,
        watch: false,
        with_daemon: false,
        strict_skip: false,
    };
    let mut it = args.iter();
    let ids = |value: &str| -> Result<Vec<String>, String> {
        let list: Vec<String> = value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
        match list.iter().find(|id| !known.contains(&id.as_str())) {
            Some(bad) => Err(format!("unknown scenario '{bad}' (see --list)")),
            None if list.is_empty() => Err("empty scenario list".into()),
            None => Ok(list),
        }
    };
    while let Some(arg) = it.next() {
        if !arg.starts_with("--") {
            positional.push(arg.clone());
            continue;
        }
        let mut value = || it.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--list" => return Ok(Parsed::List),
            "--only" => opts.only = ids(&value()?)?,
            "--skip" => opts.skip = ids(&value()?)?,
            "--repeat" => {
                opts.repeat = value()?.parse().ok().filter(|n| *n > 0).ok_or("--repeat needs a number from 1")?;
            }
            "--scenario-timeout" => {
                opts.scenario_timeout = value()?.parse().map_err(|_| "--scenario-timeout needs seconds")?;
            }
            "--report" => opts.report = Some(PathBuf::from(value()?)),
            "--fail-fast" => opts.fail_fast = true,
            "--json" => opts.json = true,
            "--watch" => opts.watch = true,
            "--with-daemon" => opts.with_daemon = true,
            "--strict-skip" => opts.strict_skip = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    let mut positional = positional.into_iter();
    let (Some(workspace), Some(config_file)) = (positional.next(), positional.next()) else {
        return Err("workspace and config file are required".into());
    };
    opts.workspace = workspace;
    opts.config_file = config_file;
    opts.question_config = positional.next();
    if let Some(extra) = positional.next() {
        return Err(format!("unexpected argument {extra}"));
    }
    Ok(Parsed::Run(Box::new(opts)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn cli_parses_legacy_and_continuous_flags() {
        let known = ["send", "deny"];
        let Ok(Parsed::Run(o)) = parse(&args("ws c.json q.json"), &known) else { panic!() };
        assert_eq!((o.workspace.as_str(), o.question_config.as_deref(), o.repeat), ("ws", Some("q.json"), 1));
        let Ok(Parsed::Run(o)) = parse(&args("ws c.json --only deny,send --repeat 5 --json --scenario-timeout 0 --fail-fast"), &known) else { panic!() };
        assert_eq!(o.only, ["deny", "send"]);
        assert!(o.json && o.fail_fast && o.repeat == 5 && o.scenario_timeout == 0 && o.question_config.is_none());
        let Ok(Parsed::Run(o)) = parse(&args("ws c --strict-skip"), &known) else { panic!() };
        assert!(o.strict_skip);
        let Ok(Parsed::Run(o)) = parse(&args("ws c"), &known) else { panic!() };
        assert!(!o.strict_skip, "기본은 꺼짐 — 기존 호출은 그대로");
        assert!(matches!(parse(&args("--list"), &known), Ok(Parsed::List)));
        for bad in ["ws", "ws c --only nope", "ws c --repeat 0", "ws c --repeat", "ws c --what", "ws c q extra"] {
            assert!(parse(&args(bad), &known).is_err(), "{bad}");
        }
    }
}

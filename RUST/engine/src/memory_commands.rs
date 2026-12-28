//! `/notepad` · `/project-memory` — 사용자가 적어 두는 메모. 이 작업 폴더의 모든 요청에 시스템 메시지로 함께 실린다
//! (`p10_tools::build_memory_inject`), 그래서 대화를 압축해도 사라지지 않는다.
//!
//! 쓰는 것은 사용자가 직접 친 명령뿐이다 — 모델용 도구는 없다. 모델이 읽은 웹 문서나 파일이 메모를 남기면
//! 그 글이 이후의 모든 요청에 지시로 실리기 때문이다.

use crate::i18n::tr;
use crate::memory::ProjectMemory;
use crate::p6_stores::{NotepadStore, NotepadTier, TIER_CAP};
use serde_json::{json, Value};
use std::path::Path;

/// 메모 하나의 길이 상한(글자).
const MAX_ENTRY_CHARS: usize = 2_000;
/// 프로젝트 메모리 항목 수 상한.
const MAX_FACTS: usize = 100;

type Reply = Result<String, String>;

/// 명령이 도는 환경.
pub struct MemoryScope<'a> {
    pub workspace: &'a Path,
    pub read_only: bool,
    /// 모델에 싣는 크기 상한(`memory.recall.maxInjectBytes`).
    pub max_inject_bytes: usize,
}

/// 이 두 명령인가. 대화 · 실행 로그에 글을 남기는 곳이 먼저 묻는다.
pub fn is_memory_command(prompt: &str) -> bool {
    matches!(first_word(prompt).0, "/notepad" | "/project-memory")
}

/// 실행 로그에 적을 글. 메모 명령은 이름만 남긴다 — 저장을 거절한 키가 로그로 새지 않게.
pub fn for_run_log(prompt: &str) -> &str {
    if is_memory_command(prompt) { first_word(prompt).0 } else { prompt }
}

/// `/notepad [show] | priority|working|manual <글> | remove <구분> <번호> | prune <구분|all> <남길 개수>`
pub fn slash_notepad(scope: &MemoryScope, args: &str) -> Value {
    to_json(notepad(scope, args))
}

/// `/project-memory [show] | set <이름> <내용> | remove <이름>`
pub fn slash_project_memory(scope: &MemoryScope, args: &str) -> Value {
    to_json(project_memory(scope, args))
}

fn to_json(reply: Reply) -> Value {
    match reply {
        Ok(text) => json!({ "ok": true, "kind": "text", "text": text }),
        Err(message) => json!({ "ok": false, "kind": "error", "message": message }),
    }
}

fn notepad(scope: &MemoryScope, args: &str) -> Reply {
    let file = NotepadStore::file(scope.workspace);
    let (sub, rest) = first_word(args);
    let sub = sub.to_lowercase();
    if let Some(tier) = NotepadTier::from_name(&sub) {
        let text = checked_text(rest, &notepad_usage)?;
        refuse_secret(&text)?;
        let count = update(scope, &file, |pad: &mut NotepadStore| {
            if pad.tier(tier).len() >= TIER_CAP {
                return Err(tr(
                    &format!("{} 메모는 {TIER_CAP}개까지 저장합니다. 필요 없는 것을 지운 뒤 다시 저장하세요: /notepad remove {} <번호>", tier_label(tier), tier.as_str()),
                    &format!("The {} list holds up to {TIER_CAP} notes. Remove one first: /notepad remove {} <number>", tier_label(tier), tier.as_str()),
                ));
            }
            pad.add(tier, &text);
            Ok(pad.tier(tier).len())
        })?;
        return Ok(with_size_note(scope, tr(
            &format!("{} 메모 {count}번으로 저장했습니다. 다음 요청부터 모델에 함께 전달됩니다.\n지우려면: /notepad remove {} {count}", tier_label(tier), tier.as_str()),
            &format!("Saved as {} note {count}. It goes to the model with every request from now on.\nTo remove it: /notepad remove {} {count}", tier_label(tier), tier.as_str()),
        )));
    }
    match sub.as_str() {
        "" | "show" | "read" if rest.is_empty() => Ok(with_size_note(scope, notepad_text(&load(&file)?))),
        "remove" => {
            let (name, number) = first_word(rest);
            let (Some(tier), Ok(number)) = (NotepadTier::from_name(&name.to_lowercase()), number.parse::<usize>()) else {
                return Err(notepad_usage());
            };
            let removed = update(scope, &file, |pad: &mut NotepadStore| {
                let notes = pad.tier_mut(tier);
                if number == 0 || number > notes.len() {
                    return Err(tr(
                        &format!("{} 메모에 {number}번이 없습니다({}개 있음). /notepad 로 번호를 확인하세요.", tier_label(tier), notes.len()),
                        &format!("There is no {} note {number} ({} saved). Check the numbers with /notepad.", tier_label(tier), notes.len()),
                    ));
                }
                Ok(notes.remove(number - 1).text)
            })?;
            Ok(tr(&format!("{} 메모 {number}번을 지웠습니다: {removed}", tier_label(tier)), &format!("Removed {} note {number}: {removed}", tier_label(tier))))
        }
        "prune" => {
            let (name, keep) = first_word(rest);
            let name = name.to_lowercase();
            let tiers = if name == "all" { NotepadTier::ALL.to_vec() } else { NotepadTier::from_name(&name).into_iter().collect() };
            let Ok(keep) = keep.parse::<usize>() else { return Err(notepad_usage()) };
            if tiers.is_empty() {
                return Err(notepad_usage());
            }
            let removed = update(scope, &file, |pad: &mut NotepadStore| {
                Ok(tiers.iter().map(|tier| {
                    let notes = pad.tier_mut(*tier);
                    let drop = notes.len().saturating_sub(keep);
                    notes.drain(..drop);
                    drop
                }).sum::<usize>())
            })?;
            Ok(tr(&format!("오래된 메모 {removed}개를 지웠습니다."), &format!("Removed {removed} older note(s).")))
        }
        _ => Err(notepad_usage()),
    }
}

fn project_memory(scope: &MemoryScope, args: &str) -> Reply {
    let file = ProjectMemory::file(scope.workspace);
    let (sub, rest) = first_word(args);
    match sub.to_lowercase().as_str() {
        "" | "show" | "read" if rest.is_empty() => Ok(with_size_note(scope, project_text(&load(&file)?))),
        "set" => {
            let (key, value) = key_and_value(rest).ok_or_else(project_usage)?;
            let value = checked_text(value, &project_usage)?;
            refuse_secret(&format!("{key}: {value}"))?;
            // 이름이 두 낱말이면(`api key 값`) 앞 낱말만 이름으로 나뉜다.
            refuse_secret(rest)?;
            let before = update(scope, &file, |memory: &mut ProjectMemory| {
                let before = memory.get(key).map(str::to_string);
                if before.is_none() && memory.all().len() >= MAX_FACTS {
                    return Err(tr(
                        &format!("프로젝트 메모리는 {MAX_FACTS}개까지 저장합니다. 필요 없는 것을 지운 뒤 다시 저장하세요: /project-memory remove <이름>"),
                        &format!("Project memory holds up to {MAX_FACTS} items. Remove one first: /project-memory remove <name>"),
                    ));
                }
                memory.set(key, &value);
                Ok(before)
            })?;
            let saved = match before {
                Some(old) if old != value => tr(&format!("바꿨습니다 — {key}: {value} (전에는 {old})"), &format!("Changed — {key}: {value} (was {old})")),
                _ => tr(&format!("저장했습니다 — {key}: {value}"), &format!("Saved — {key}: {value}")),
            };
            let next = tr("다음 요청부터 모델에 함께 전달됩니다.", "It goes to the model with every request from now on.");
            Ok(with_size_note(scope, format!("{saved}\n{next}")))
        }
        "remove" if !rest.is_empty() => {
            let removed = update(scope, &file, |memory: &mut ProjectMemory| {
                let at = memory.facts.iter().position(|f| f.key == rest).ok_or_else(|| tr(
                    &format!("\"{rest}\" 항목이 없습니다. /project-memory 로 이름을 확인하세요."),
                    &format!("There is no item named \"{rest}\". Check the names with /project-memory."),
                ))?;
                Ok(memory.facts.remove(at))
            })?;
            Ok(tr(&format!("지웠습니다 — {}: {}", removed.key, removed.value), &format!("Removed — {}: {}", removed.key, removed.value)))
        }
        _ => Err(project_usage()),
    }
}

/// 파일을 잠그고 읽어 고친 뒤 저장한다 — 같은 폴더를 연 다른 창의 메모를 지우지 않게.
fn update<T, R>(scope: &MemoryScope, file: &Path, change: impl FnOnce(&mut T) -> Result<R, String>) -> Result<R, String>
where
    T: Default + serde::Serialize + serde::de::DeserializeOwned,
{
    if scope.read_only {
        return Err(tr(
            "읽기 전용 권한에서는 메모를 바꿀 수 없습니다. 권한을 바꾼 뒤 다시 시도하세요.",
            "Notes cannot be changed with read-only permission. Change the permission mode and try again.",
        ));
    }
    let lock = crate::session::SessionFileLock::acquire_blocking(file);
    if !lock.held() {
        return Err(tr(
            "다른 창이 메모를 저장하고 있어 바꾸지 않았습니다. 잠시 뒤 다시 시도하세요.",
            "Another window is saving the notes, so nothing was changed. Try again in a moment.",
        ));
    }
    let mut store = load(file)?;
    let result = change(&mut store)?;
    crate::storage::save_json_atomic(file, &store)
        .map_err(|e| tr(&format!("메모를 저장하지 못했습니다: {e}"), &format!("The notes were not saved: {e}")))?;
    Ok(result)
}

/// 읽지 못했거나 형식이 깨진 파일을 "메모 없음" 으로 보이지 않는다 — 다음 저장이 덮어쓴다.
fn load<T: Default + serde::de::DeserializeOwned>(file: &Path) -> Result<T, String> {
    let bytes = crate::storage::read_state_file(file).map_err(|e| tr(
        &format!("메모 파일을 읽지 못했습니다. 다른 프로그램이 잠그고 있는지 확인한 뒤 다시 시도하세요: {} ({e})", file.display()),
        &format!("The notes file could not be read. Check whether another program is holding it, then try again: {} ({e})", file.display()),
    ))?;
    if let Some(bytes) = bytes.filter(|b| !crate::storage::is_blank_state(b)) {
        let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        serde_json::from_slice::<T>(json).map_err(|e| tr(
            &format!("메모 파일의 형식이 깨져 있어 바꾸지 않았습니다. 파일을 고치거나 지운 뒤 다시 시도하세요: {} ({e})", file.display()),
            &format!("The notes file is damaged, so nothing was changed. Fix or delete the file, then try again: {} ({e})", file.display()),
        ))?;
    }
    Ok(crate::storage::read_json_or_backup(file))
}

fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim();
    text.split_once(char::is_whitespace).map_or((text, ""), |(word, rest)| (word, rest.trim()))
}

/// `db postgres` · `db=postgres` · `db: postgres` → (`db`, `postgres`).
fn key_and_value(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let end = text.find(|c: char| c.is_whitespace() || c == '=' || c == ':')?;
    let (key, rest) = text.split_at(end);
    let rest = rest.trim_start();
    let value = rest.strip_prefix(['=', ':']).unwrap_or(rest).trim();
    (!key.is_empty()).then_some((key, value))
}

fn checked_text(text: &str, usage: &dyn Fn() -> String) -> Reply {
    if text.is_empty() {
        return Err(usage());
    }
    let count = text.chars().count();
    if count > MAX_ENTRY_CHARS {
        return Err(tr(
            &format!("메모 하나는 {MAX_ENTRY_CHARS}자까지입니다(지금 {count}자). 매 요청에 실리므로 짧게 줄여 주세요."),
            &format!("A note can be up to {MAX_ENTRY_CHARS} characters (this one has {count}). It is sent with every request, so keep it short."),
        ));
    }
    Ok(text.to_string())
}

fn refuse_secret(text: &str) -> Result<(), String> {
    if !holds_secret(text) {
        return Ok(());
    }
    Err(tr(
        "키나 비밀번호로 보이는 글이 있어 저장하지 않았습니다. 메모는 모든 요청에 실려 모델 서버로 갑니다. 값 대신 어디에 있는지(예: `.env` 의 DB_PASSWORD)를 적으세요.",
        "Not saved, because it looks like it holds a key or password. Notes are sent to the model server with every request. Write where the value is kept instead (for example: DB_PASSWORD in `.env`).",
    ))
}

/// 값 자체가 키·비밀번호로 보이는가. 이름만 같은 사실(`auth: JWT`, `sk-learn`), 방식 이름(`password: argon2id`),
/// 어디에 있는지(`secret: vault/app1`, `$DB_PASSWORD`)는 막지 않는다. 모양으로만 보므로 놓칠 수 있다.
fn holds_secret(text: &str) -> bool {
    const SHAPES: [&str; 16] = [
        "sk-", "sk_live_", "sk_test_", "AKIA", "eyJ", "ghp_", "gho_", "ghs_", "ghr_", "github_pat_", "glpat-", "hf_", "xoxb-", "xoxp-", "xoxa-", "AIza",
    ];
    if text.contains("-----BEGIN") && text.contains("PRIVATE KEY") {
        return true;
    }
    let shaped = text
        .split(|c: char| is_break(c) || matches!(c, ':' | '='))
        .any(|word| word.len() >= 16 && has_letter_and_digit(word) && SHAPES.iter().any(|p| word.starts_with(p)));
    // `postgres://user:pass@host`
    let in_url = text.split(is_break).filter_map(|word| word.split_once("://")).any(|(_, rest)| {
        let host = rest.split('/').next().unwrap_or("");
        host.rsplit_once('@')
            .and_then(|(login, _)| login.split_once(':'))
            .is_some_and(|(_, pass)| !pass.is_empty() && !pass.starts_with(['$', '<', '*']))
    });
    let lower = text.to_lowercase();
    shaped || in_url || lower.char_indices().any(|(at, _)| ends_with_secret_name(&lower[..at]) && value_looks_secret(&lower[at..]))
}

fn is_break(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}')
}

fn has_letter_and_digit(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().any(|b| b.is_ascii_alphabetic())
}

/// 소문자로 바꾼 글이 비밀 값의 이름으로 끝나는가(`db_password`, `API key`, `비밀번호`).
fn ends_with_secret_name(head: &str) -> bool {
    const NAMES: [&str; 11] = ["password", "passwd", "passphrase", "_pass", "secret", "token", "bearer", "비밀번호", "암호", "패스워드", "토큰"];
    const KEYS: [&str; 4] = ["api", "access", "secret", "private"];
    NAMES.iter().any(|name| head.ends_with(name))
        || head.strip_suffix("key").is_some_and(|head| {
            let head = head.trim_end_matches(['_', '-', ' ']);
            KEYS.iter().any(|name| head.ends_with(name))
        })
}

/// 이름 바로 뒤(`: 값` · `= 값` · ` is 값` · `는 값` · ` 값`)에 비밀 값처럼 보이는 것이 오는가. `rest` 는 소문자.
fn value_looks_secret(rest: &str) -> bool {
    const SCHEMES: [&str; 22] = [
        "argon2", "argon2i", "argon2d", "argon2id", "bcrypt", "scrypt", "pbkdf2", "sha", "aes", "rsa", "hmac", "hs256", "rs256", "es256", "ed25519", "md5",
        "oauth", "jwt", "base64", "1password", "id_rsa", "id_ed25519",
    ];
    let quotes = ['"', '\'', '`'];
    let rest = rest.trim_start_matches(quotes);
    let rest = ["은", "는", "이", "가"].iter().find_map(|p| rest.strip_prefix(p)).unwrap_or(rest);
    let after = rest.trim_start();
    let (value, named) = match after.strip_prefix([':', '=']).or_else(|| after.strip_prefix("is ")) {
        Some(value) => (value, true),
        None if after.len() < rest.len() => (after, false),
        None => return false,
    };
    let value = value.trim_start().trim_start_matches(quotes);
    let value = &value[..value.find(|c: char| is_break(c) || !c.is_ascii()).unwrap_or(value.len())];
    value.len() >= 8
        && has_letter_and_digit(value)
        // 짧으면 경로다. 길면 `/` 가 든 무작위 키(AWS 등)일 수 있다.
        && !(value.contains(['/', '\\']) && value.len() < 32)
        && !value.starts_with(['$', '<', '%'])
        // `sha256` 은 방식이고 `shadow1234` 는 값이다.
        && !SCHEMES.iter().any(|name| value.strip_prefix(name).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic())))
        // 띄어쓰기만 있으면 문장일 수 있다(`token v2.1.0-beta`).
        && (named || value.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// 모델에 싣는 상한을 넘었으면 답에 덧붙여 알린다 — 저장됐는데 전달되지 않는 것을 조용히 두지 않는다.
fn with_size_note(scope: &MemoryScope, reply: String) -> String {
    let size = crate::p10_tools::memory_text(scope.workspace).len();
    let max = scope.max_inject_bytes;
    if size <= max {
        return reply;
    }
    let note = tr(
        &format!("⚠ 메모가 {size}바이트라 모델에 싣는 한도({max}바이트)를 넘습니다. 뒷부분은 전달되지 않으니 줄이거나 설정 `memory.recall.maxInjectBytes` 를 올리세요."),
        &format!("⚠ The notes are {size} bytes, over the {max} bytes sent to the model. The end is cut off; remove some, or raise the setting `memory.recall.maxInjectBytes`."),
    );
    format!("{reply}\n\n{note}")
}

fn tier_label(tier: NotepadTier) -> String {
    match tier {
        NotepadTier::Priority => tr("중요(priority)", "priority"),
        NotepadTier::Working => tr("작업 중(working)", "working"),
        NotepadTier::Manual => tr("기타(manual)", "manual"),
    }
}

fn notepad_text(pad: &NotepadStore) -> String {
    let lists: Vec<String> = NotepadTier::ALL
        .into_iter()
        .filter(|tier| !pad.tier(*tier).is_empty())
        .map(|tier| {
            let notes = pad.tier(tier).iter().enumerate().map(|(i, note)| format!("{}. {}", i + 1, note.text));
            format!("{}\n{}", tier_label(tier), notes.collect::<Vec<_>>().join("\n"))
        })
        .collect();
    if lists.is_empty() {
        return format!("{}\n{}", tr("저장한 메모가 없습니다.", "No notes saved."), notepad_usage());
    }
    lists.join("\n\n")
}

fn project_text(memory: &ProjectMemory) -> String {
    if memory.all().is_empty() {
        return format!("{}\n{}", tr("프로젝트 메모리가 비어 있습니다.", "Project memory is empty."), project_usage());
    }
    memory.render()
}

fn notepad_usage() -> String {
    tr(
        "사용법:\n/notepad — 저장한 메모 보기\n/notepad priority|working|manual <글> — 저장 (중요 | 작업 중 | 기타)\n/notepad remove <구분> <번호> — 하나 지우기\n/notepad prune <구분|all> <개수> — 최근 것만 남기고 지우기",
        "Usage:\n/notepad — show saved notes\n/notepad priority|working|manual <text> — save a note\n/notepad remove <list> <number> — remove one\n/notepad prune <list|all> <count> — keep only the most recent ones",
    )
}

fn project_usage() -> String {
    tr(
        "사용법:\n/project-memory — 저장한 내용 보기\n/project-memory set <이름> <내용> — 저장하거나 바꾸기 (예: set db postgres 16)\n/project-memory remove <이름> — 지우기",
        "Usage:\n/project-memory — show what is saved\n/project-memory set <name> <text> — save or change (for example: set db postgres 16)\n/project-memory remove <name> — remove",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("connect-memcmd-{tag}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
        fn scope(&self) -> MemoryScope<'_> {
            MemoryScope { workspace: &self.0, read_only: false, max_inject_bytes: 16_000 }
        }
        fn pad(&self, args: &str) -> Value {
            slash_notepad(&self.scope(), args)
        }
        fn project(&self, args: &str) -> Value {
            slash_project_memory(&self.scope(), args)
        }
        fn sent(&self) -> String {
            crate::p10_tools::build_memory_inject(&self.0, 16_000).unwrap_or_default()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(crate::storage::root(&self.0));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_note_is_saved_sent_to_the_model_and_removed() {
        let f = Folder::new("note");
        assert_eq!(f.pad("")["ok"], true);
        assert_eq!(f.sent(), "");
        assert_eq!(f.pad("priority 배포 전에 시험을 돌린다")["ok"], true);
        assert_eq!(f.pad("WORKING first\n\nsecond line")["ok"], true);
        assert_eq!(f.pad("manual c")["ok"], true);
        assert_eq!(
            f.sent(),
            "## Notepad (priority)\n- 배포 전에 시험을 돌린다\n\n## Notepad (working)\n- first\n  second line\n\n## Notepad (manual)\n- c"
        );
        let shown = f.pad("show")["text"].as_str().unwrap().to_string();
        assert!(shown.contains("1. 배포 전에 시험을 돌린다") && shown.contains("1. c"), "{shown}");
        assert_eq!(f.pad("remove priority 2")["ok"], false);
        assert_eq!(f.pad("remove priority 0")["ok"], false);
        assert!(f.pad("remove priority 1")["text"].as_str().unwrap().contains("배포 전에"));
        assert!(!f.sent().contains("priority"));
        assert_eq!(f.pad("prune all 0")["ok"], true);
        assert_eq!(f.sent(), "");
    }

    #[test]
    fn wrong_arguments_change_nothing_and_show_the_usage() {
        let f = Folder::new("usage");
        f.pad("manual keep me");
        f.project("set db postgres");
        for args in ["priority", "remember this", "show me", "remove", "remove manual", "remove manual x", "remove other 1", "prune", "prune all", "prune other 0", "prune manual -1"] {
            let answer = f.pad(args);
            assert!(answer["ok"] == false && answer["message"].as_str().unwrap().contains("/notepad prune"), "{args}: {answer}");
        }
        for args in ["set", "set db", "set db =", "set =x", "remove", "db postgres"] {
            let answer = f.project(args);
            assert!(answer["ok"] == false && answer["message"].as_str().unwrap().contains("/project-memory set"), "{args}: {answer}");
        }
        assert_eq!(f.sent(), "## Notepad (manual)\n- keep me\n\n## Project memory\n- db: postgres");
    }

    #[test]
    fn project_memory_accepts_the_usual_ways_to_write_a_pair() {
        for (args, line) in [
            ("set db postgres 16", "- db: postgres 16"),
            ("set db=postgres 16", "- db: postgres 16"),
            ("set db: postgres 16", "- db: postgres 16"),
            ("set db = postgres 16", "- db: postgres 16"),
            ("set 주소 http://localhost:3000/a?b=c", "- 주소: http://localhost:3000/a?b=c"),
        ] {
            let f = Folder::new("pair");
            assert_eq!(f.project(args)["ok"], true, "{args}");
            assert_eq!(f.sent(), format!("## Project memory\n{line}"), "{args}");
        }
        let f = Folder::new("change");
        f.project("set db postgres");
        assert!(f.project("set db mysql")["text"].as_str().unwrap().contains("postgres"), "바꾸면 전의 값을 보인다");
        assert_eq!(ProjectMemory::load(&f.0).all().len(), 1);
        assert_eq!(f.project("remove DB")["ok"], false);
        assert_eq!(f.project("remove db")["ok"], true);
        assert_eq!(f.sent(), "");
    }

    #[test]
    fn keys_and_passwords_are_refused_but_ordinary_facts_are_not() {
        let f = Folder::new("secret");
        for text in [
            "key is sk-DUMMY0123456789abcdef",
            "github_pat_DUMMY0123456789",
            "db_password = Dummy1234",
            "\"apiKey\": \"dummy0123456\"",
            "비밀번호: dummy1234",
            "비밀번호는 dummy1234로 한다",
            "The Password is Dummy1234",
            "admin password Dummy1234",
            "SECRET_KEY=dummy123def456",
            "DB_PASS=Dummy1234",
            "API key: dummy0123456",
            "sk_live_DUMMY0123456789",
            "glpat-DUMMY0123456789",
            "Authorization: Bearer dummy0123456789",
            "password: Shadow1234",
            "aws_secret_access_key = DUMMY/0123456789/abcdefghij/DUMMY0123456",
            "postgres://app:dummy@db/main",
            "-----BEGIN RSA PRIVATE KEY-----",
        ] {
            assert_eq!(f.pad(&format!("manual {text}"))["ok"], false, "{text}");
        }
        assert_eq!(f.project("set api_key dummy0123456")["ok"], false);
        assert_eq!(f.project("set api key dummy0123456")["ok"], false);
        assert_eq!(f.sent(), "");
        for text in [
            "auth: JWT",
            "uses sk-learn and task-queue-worker-2",
            "password: 8자 이상",
            "password: argon2id",
            "private key: id_ed25519",
            "token: JWT-RS256",
            "password: SHA-512 로 바꾼다",
            "암호: AES-256-GCM",
            "암호화는 sha256sum1 로 확인",
            "token: 있음",
            "토큰 한도는 128000",
            "token v2.1.0-beta 부터",
            "secret: vault/app1",
            "비밀번호: 1Password",
            "pwd: /srv/app1",
            "http://user@host:80/x",
            "postgres://app:$DB_PASSWORD@db/main",
            "DB_PASSWORD 는 .env 에 있다",
        ] {
            assert_eq!(f.pad(&format!("manual {text}"))["ok"], true, "{text}");
        }
        assert_eq!(f.project("set auth JWT")["ok"], true);
    }

    #[test]
    fn a_full_list_refuses_instead_of_dropping_the_oldest() {
        let f = Folder::new("full");
        for i in 0..TIER_CAP {
            assert_eq!(f.pad(&format!("priority n{i}"))["ok"], true);
        }
        assert_eq!(f.pad("priority one more")["ok"], false);
        assert_eq!(f.pad("working other list")["ok"], true);
        let pad = NotepadStore::load(&f.0);
        assert_eq!((pad.priority.len(), pad.priority[0].text.as_str()), (TIER_CAP, "n0"));
        assert_eq!(f.pad("prune priority 2")["ok"], true);
        assert_eq!(NotepadStore::load(&f.0).priority[0].text, format!("n{}", TIER_CAP - 2));
        assert_eq!(f.pad(&format!("manual {}", "가".repeat(MAX_ENTRY_CHARS + 1)))["ok"], false);

        for i in 0..MAX_FACTS {
            assert_eq!(f.project(&format!("set k{i} v"))["ok"], true);
        }
        assert_eq!(f.project("set extra v")["ok"], false);
        assert_eq!(f.project("set k0 changed")["ok"], true, "있는 항목은 가득 차도 바꾼다");
    }

    #[test]
    fn notes_over_the_send_limit_are_reported() {
        let f = Folder::new("limit");
        let small = MemoryScope { max_inject_bytes: 60, ..f.scope() };
        assert!(!slash_notepad(&small, "priority short")["text"].as_str().unwrap().contains('⚠'));
        let answer = slash_project_memory(&small, &format!("set long {}", "x".repeat(80)));
        assert!(answer["ok"] == true && answer["text"].as_str().unwrap().contains("maxInjectBytes"), "{answer}");
        assert!(slash_notepad(&small, "")["text"].as_str().unwrap().contains('⚠'));
    }

    #[test]
    fn read_only_shows_but_does_not_change() {
        let f = Folder::new("ro");
        f.pad("manual kept");
        let ro = MemoryScope { read_only: true, ..f.scope() };
        assert!(slash_notepad(&ro, "")["text"].as_str().unwrap().contains("kept"));
        for args in ["manual new", "remove manual 1", "prune all 0"] {
            assert_eq!(slash_notepad(&ro, args)["ok"], false, "{args}");
        }
        assert_eq!(slash_project_memory(&ro, "set a b")["ok"], false);
        assert_eq!(f.sent(), "## Notepad (manual)\n- kept");
    }

    #[test]
    fn windows_saving_at_the_same_time_keep_every_note() {
        let f = Folder::new("race");
        std::thread::scope(|s| {
            for t in 0..4 {
                let f = &f;
                s.spawn(move || {
                    for i in 0..5 {
                        let answer = f.pad(&format!("working t{t}-{i}"));
                        assert_eq!(answer["ok"], true, "{answer}");
                    }
                });
            }
        });
        assert_eq!(NotepadStore::load(&f.0).working.len(), 20);
    }

    #[test]
    fn a_damaged_notes_file_is_reported_and_left_alone() {
        let f = Folder::new("damaged");
        f.pad("manual kept");
        f.project("set a b");
        for (file, args) in [(NotepadStore::file(&f.0), ["", "manual new"]), (ProjectMemory::file(&f.0), ["", "set c d"])] {
            let broken = std::fs::read_to_string(&file).unwrap().replacen('{', "{,", 1);
            std::fs::write(&file, &broken).unwrap();
            for args in args {
                let answer = if file.ends_with("notepad.json") { f.pad(args) } else { f.project(args) };
                let message = answer["message"].as_str().unwrap_or("").to_string();
                assert!(answer["ok"] == false && message.contains(&*file.to_string_lossy()), "{args}: {answer}");
            }
            assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        }
        // 저장이 끊겨 빈 파일은 잃을 것이 없다.
        std::fs::write(NotepadStore::file(&f.0), "").unwrap();
        assert_eq!(f.pad("manual new")["ok"], true);
    }

    #[test]
    fn the_run_log_gets_only_the_command_name() {
        assert_eq!(for_run_log("  /notepad priority 비밀번호: dummy1234"), "/notepad");
        assert_eq!(for_run_log("/project-memory\nset a b"), "/project-memory");
        assert_eq!(for_run_log("/notepads x"), "/notepads x");
        assert_eq!(for_run_log("고쳐줘 /notepad"), "고쳐줘 /notepad");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_notes_file_is_not_shown_as_empty_or_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = Folder::new("held");
        f.pad("manual kept");
        let file = NotepadStore::file(&f.0);
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        for args in ["", "manual new", "prune all 0"] {
            assert_eq!(f.pad(args)["ok"], false, "{args}");
        }
        drop(held);
        assert_eq!(f.sent(), "## Notepad (manual)\n- kept");
        assert_eq!(f.pad("manual new")["ok"], true);
    }
}

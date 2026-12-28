//! Second Brain — 원본 `src/engine/runtime` 의 `OkfVaultStore`/`VaultIndexRetriever`/`ProjectMemoryStore` 핵심.
//!
//! 개념 노트를 볼트(`secondBrain.path`, 없으면 작업공간 상태 폴더의 `brain/`)의 markdown 파일로
//! 저장하고, 키워드 검색으로 과거 결정을 회상한다. 예전 노트(`vault.json`)는 읽기만 한다.
//! - `brain_write` — 개념 저장(제목 · 태그 · 본문).
//! - `brain_query` — 키워드 일치 점수 검색.
//! - `brain_read` — 최근 노트 목록(또는 id 로 본문).
//!
//! 원본의 임베딩/벡터 검색(`BrainEmbedder`/`BrainVectorStore`)은 재구현하지 않고
//! **키워드 점수** 로 대체한다(외부 의존성 없음).

use serde_json::{json, Value};
use std::path::Path;

use crate::context_index;

/// vault 디렉터리 — `.connect-code/brain/`.
fn brain_dir(workspace: &Path) -> std::path::PathBuf {
    crate::storage::root(&workspace).join("brain")
}

/// 설정의 secondBrain 블록 — 원본처럼 설정에서 읽는다 (원본 훅도 ctx.settings 를 live 로 읽는다).
fn brain_settings(settings: Option<&crate::config::Settings>) -> serde_json::Value {
    settings
        .and_then(|s| s.raw.get("secondBrain").cloned())
        .unwrap_or(serde_json::Value::Null)
}

/// `secondBrain.path` — 비었거나 없으면 `None`(Markdown 볼트는 작업폴더의 기본 위치를 쓴다).
fn settings_brain_path(settings: Option<&crate::config::Settings>) -> Option<&str> {
    settings
        .and_then(|s| s.raw_str("secondBrain.path"))
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// 볼트 경로 — 원본 `resolveBrainPath`: `secondBrain.path` 미설정 시 `<데이터 루트>/brain`
/// (예전 `~/.connect-code/brain` 만 있으면 그곳). path 가 있으면 그 경로 쓴다.
pub fn resolve_brain_path(brain: &serde_json::Value) -> std::path::PathBuf {
    match brain.get("path").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => {
            // plan/12: 기본은 사용자 데이터 폴더의 `brain/`. 예전 기본(`~/.connect-code/brain`)만 있으면 그것을 계속 읽는다.
            let current = crate::session::data_root().join("brain");
            let legacy = home_dir().join(".connect-code").join("brain");
            if !current.exists() && legacy.is_dir() {
                legacy
            } else {
                current
            }
        }
    }
}

fn home_dir() -> std::path::PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
}

/// 한 개념 노트 — 원본 `OkfVaultStore` 의 항목.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct BrainNote {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created: String,
}

/// vault 저장소 — 원본 `OkfVaultStore`.
pub struct BrainVault {
    /// `vault.json` 의 예전 개념 노트(`save()` 가 쓰는 것은 이것뿐이다).
    notes: Vec<BrainNote>,
    /// RD5-6: 볼트의 `.md` 노트(`brain_write` · 데스크톱 노트 브라우저 · Obsidian 이 만든 것).
    /// `load_with_markdown` 으로만 채워진다.
    external: Vec<BrainNote>,
    /// 49차 BUG-054: 같은 노트의 `.md` 페이지가 있는 예전 항목(항목 id → 페이지 id). 페이지만 보인다.
    superseded: std::collections::HashMap<String, String>,
    /// 항목보다 낡아 감추는 `.md` 페이지(데스크톱 노트 창용).
    stale: std::collections::HashSet<String>,
    /// 항목을 대신하는 페이지 → 보일 제목 · 태그(데스크톱 노트 창용).
    adopted: std::collections::HashMap<String, (String, Vec<String>)>,
    /// `.md` 노트의 수정 시각(나노초) — "최근" 순서에 쓴다.
    modified: std::collections::HashMap<String, u128>,
    workspace: std::path::PathBuf,
}

/// 검색 결과 한 건에 싣는 이웃 id 의 상한.
const MAX_LINKS: usize = 20;

/// RD5-6: Markdown 볼트 스캔 상한 — 데스크톱 노트 브라우저(`BRAIN_SCAN_MAX_*`)와 맞춘다.
const MD_SCAN_MAX_DEPTH: usize = 16;
const MD_SCAN_MAX_NOTES: usize = 2000;
/// 목록만 훑는 상한. 이 안에서 최근에 고친 `MD_SCAN_MAX_NOTES` 개를 읽는다 — 이름 순으로 자르면
/// 노트가 많은 볼트에서 방금 쓴 노트가 검색에서 빠진다(49차 BUG-055).
const MD_SCAN_MAX_FILES: usize = 20_000;
/// 노트 한 개에서 읽는 최대 바이트(넘으면 앞부분만 — 키워드 검색용으로 충분하다).
const MD_NOTE_MAX_BYTES: usize = 64 * 1024;

/// 스캔 결과 캐시 — 매 턴(`query_and_inject`) 볼트 전체를 다시 읽지 않도록, 파일 목록의
/// (경로 · 크기 · 수정 시각)이 그대로면 읽어 둔 노트를 재사용한다.
type MdSignature = Vec<(std::path::PathBuf, u64, Option<std::time::SystemTime>)>;
type MdCache = std::collections::HashMap<std::path::PathBuf, (MdSignature, Vec<BrainNote>)>;

fn md_cache() -> &'static std::sync::Mutex<MdCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<MdCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(MdCache::new()))
}

/// 폴더를 재귀로 훑어 `.md` 파일 목록을 모은다(점으로 시작하는 폴더 · 파일 제외).
fn collect_md_files(dir: &Path, depth: usize, out: &mut MdSignature) {
    if depth > MD_SCAN_MAX_DEPTH || out.len() >= MD_SCAN_MAX_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for entry in entries {
        if out.len() >= MD_SCAN_MAX_FILES {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            collect_md_files(&entry.path(), depth + 1, out);
        } else if ft.is_file() && name.to_lowercase().ends_with(".md") {
            let meta = entry.metadata().ok();
            out.push((
                entry.path(),
                meta.as_ref().map(|m| m.len()).unwrap_or(0),
                meta.and_then(|m| m.modified().ok()),
            ));
        }
    }
}

/// 머리말 목록의 값 하나 — 따옴표를 벗기고 앞의 `#` 을 뗀다.
fn list_value(raw: &str) -> String {
    let raw = raw.trim();
    let value = match raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => raw.trim_matches(['"', '\'']).to_string(),
    };
    value.trim_start_matches('#').to_string()
}

/// YAML 머리말(`---` … `---`)을 떼고 `(tags, 본문)` 을 돌려준다. 머리말이 없으면 태그 없음.
/// 태그는 `tags: [a, b]` · `tags: a, b` · `tags:` 뒤 `- a` 목록 셋 다 읽는다.
fn split_markdown_frontmatter(content: &str) -> (Vec<String>, &str) {
    let text = content.trim_start_matches('\u{feff}');
    let Some(rest) = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    else {
        return (Vec::new(), text);
    };
    let mut offset = 0usize;
    let mut tags: Vec<String> = Vec::new();
    let mut in_tag_list = false;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim_end() == "---" {
            return (tags, &rest[offset + line.len()..]);
        }
        offset += line.len();
        let t = trimmed.trim();
        if let Some(value) = t.strip_prefix("tags:") {
            let value = value.trim().trim_matches(['[', ']']);
            in_tag_list = value.is_empty();
            tags.extend(value.split(',').map(list_value).filter(|s| !s.is_empty()));
        } else if in_tag_list {
            if let Some(item) = t.strip_prefix("- ") {
                let item = list_value(item);
                if !item.is_empty() {
                    tags.push(item);
                }
            } else if !t.is_empty() {
                in_tag_list = false;
            }
        }
    }
    // 닫는 `---` 가 없으면 머리말이 아니라 본문의 가로줄이다.
    (Vec::new(), text)
}

fn read_markdown_notes(root: &Path) -> (Vec<BrainNote>, MdSignature) {
    use std::io::Read;
    let mut files: MdSignature = Vec::new();
    collect_md_files(root, 0, &mut files);
    if files.len() > MD_SCAN_MAX_NOTES {
        files.sort_by(|a, b| b.2.cmp(&a.2));
        files.truncate(MD_SCAN_MAX_NOTES);
        files.sort_by(|a, b| a.0.cmp(&b.0));
    }
    if let Ok(cache) = md_cache().lock() {
        if let Some((sig, notes)) = cache.get(root) {
            if *sig == files {
                return (notes.clone(), files);
            }
        }
    }
    // 노트가 수천 개면 여는 시간이 대부분이라 나눠 읽는다.
    let notes: Vec<BrainNote> = crate::brain_vec::map_parallel(&files, |(path, _, modified)| {
        let mut buf = Vec::new();
        let ok = std::fs::File::open(path)
            .and_then(|f| f.take(MD_NOTE_MAX_BYTES as u64).read_to_end(&mut buf))
            .is_ok();
        if !ok {
            return None;
        }
        let content = String::from_utf8_lossy(&buf);
        let (tags, body) = split_markdown_frontmatter(&content);
        let id = md_id(root, path);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = body
            .lines()
            .find_map(|l| l.trim().strip_prefix("# ").map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(stem);
        let created = modified
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs().to_string())
            .unwrap_or_default();
        Some(BrainNote {
            id,
            title,
            tags,
            body: body.to_string(),
            created,
        })
    })
    .into_iter()
    .flatten()
    .collect();
    if let Ok(mut cache) = md_cache().lock() {
        cache.insert(root.to_path_buf(), (files.clone(), notes.clone()));
    }
    (notes, files)
}

fn md_id(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    format!("md:{}", rel.to_string_lossy().replace('\\', "/"))
}

/// 1.4.10 까지의 컴파일 페이지 첫 줄 — `vault.json` 항목의 사본이라는 표시.
const COMPILED_PAGE_MARK: &str = "> Entity referenced by compiled concept pages.";

/// 경로를 따로 정했을 때, 기본 폴더(`brain/`)에 남아 있는 `.md` 노트의 id 접두사(49차 BUG-055).
const DEFAULT_FOLDER_ID: &str = "md-default:";

/// 폴더를 견줄 때 쓰는 모양 — 대소문자 · `..` 이 달라도 같은 곳이면 같다. 아직 없는 폴더는 적힌 그대로다.
pub fn real_path(path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 볼트의 `.md` 노트와 수정 시각(나노초). `secondBrain.path` 를 나중에 정해도 기본 폴더에 쓴 노트는 계속 읽는다.
fn read_all_pages(workspace: &Path, root: &Path) -> (Vec<BrainNote>, std::collections::HashMap<String, u128>) {
    let mut pages = Vec::new();
    let mut modified = std::collections::HashMap::new();
    let fallback = brain_dir(workspace);
    let (real_root, real_fallback) = (real_path(root), real_path(&fallback));
    // 정한 볼트가 기본 폴더 안에 있거나 같은 곳이면 두 번 싣지 않는다.
    let in_root = |relative: &Path| real_fallback.join(relative).starts_with(&real_root);
    for (dir, prefix) in [(root, "md:"), (fallback.as_path(), DEFAULT_FOLDER_ID)] {
        if (prefix == DEFAULT_FOLDER_ID && real_fallback == real_root) || !dir.is_dir() {
            continue;
        }
        let (notes, files) = read_markdown_notes(dir);
        let rename = |id: &str| format!("{prefix}{}", &id["md:".len()..]);
        for (path, _, at) in &files {
            if prefix == DEFAULT_FOLDER_ID && path.strip_prefix(dir).is_ok_and(|relative| in_root(relative)) {
                continue;
            }
            if let Some(since) = at.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()) {
                modified.insert(rename(&md_id(dir, path)), since.as_nanos());
            }
        }
        for mut note in notes {
            if prefix == DEFAULT_FOLDER_ID && in_root(Path::new(&note.id["md:".len()..])) {
                continue;
            }
            note.id = rename(&note.id);
            pages.push(note);
        }
    }
    (pages, modified)
}

/// 예전 항목(`vault.json`)과 그것으로 만든 `.md` 페이지 중 어느 쪽을 보일지.
#[derive(Default)]
struct Shown {
    /// 페이지가 대신하는 항목 → 그 페이지.
    replaced: std::collections::HashMap<String, String>,
    /// 항목보다 낡아 감추는 페이지.
    stale: std::collections::HashSet<String>,
    /// 항목을 대신하는 페이지 → 보일 제목 · 태그.
    adopted: std::collections::HashMap<String, (String, Vec<String>)>,
}

/// 견줄 글 — BOM · 줄바꿈 모양 · 앞뒤 빈 줄 · 줄 끝 공백은 따지지 않는다.
fn plain_lines(text: &str) -> String {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n")
}

/// 컴파일 페이지에서 출처 줄 뒤의 글 — 항목 글의 사본이다.
fn copied_text(body: &str) -> &str {
    match body.find("(raw ") {
        Some(at) => body[at..].split_once('\n').map_or("", |(_, rest)| rest),
        None => body,
    }
}

/// 페이지 파일의 이름이 출처 줄에 적힌 제목으로 지은 것이 아닌가 — 사용자가 파일 이름을 바꿨다(Obsidian 의 이름 바꾸기).
/// 1.4.10 은 제목의 글자·숫자로 이름을 지었고, 그런 글자가 없는 제목은 `entity-<해시>` 였다.
fn file_was_renamed(file: &str, body: &str, entry_id: &str) -> bool {
    let source = format!(" (raw {entry_id})");
    let Some(title) = body.lines().find_map(|line| line.trim().strip_prefix("- ")?.strip_suffix(source.as_str())) else {
        return false;
    };
    let letters = |text: &str| text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let from_title = letters(title);
    if from_title.is_empty() { !file.starts_with("entity-") } else { from_title != letters(file) }
}

/// 49차 BUG-054: 페이지의 출처 줄(`(raw <id>)`)로, 출처 줄이 없는 컴파일 페이지는 제목으로 짝을 찾는다.
/// - 손대지 않은 페이지는 출처 뒤의 글이 항목 글과 같아야 최신이다(항목에서 지운 줄이 남아 있으면 낡은 것).
/// - 고친 페이지 하나에 항목 글이 모두 있으면 페이지를 보인다. 본 적이 있으면 그 뒤에 페이지를 고쳐도 같다.
/// - 페이지가 대신할 때 페이지에 태그가 없으면 항목의 태그를, 손대지 않았거나 제목이 없으면 항목의 제목을 쓴다.
///   파일 이름을 바꿨으면 그 이름이 제목이다.
/// - 글이 다르고 페이지를 만든 뒤 손대지 않았으면 항목이 새것이다(항목을 고쳤거나, 본문의 `# ` 줄에서 잘린 사본).
/// - 둘 다 고쳤거나 알 수 없으면 둘 다 보인다. 글이 다 들어 있지 않은 항목은 그냥 감추지 않는다.
fn match_pages(
    workspace: &Path,
    entries: &[BrainNote],
    pages: &[BrainNote],
    modified: &std::collections::HashMap<String, u128>,
) -> Shown {
    use sha2::{Digest, Sha256};
    let mut by_source: std::collections::HashMap<&str, Vec<&BrainNote>> = std::collections::HashMap::new();
    let mut by_title: std::collections::HashMap<String, Vec<&BrainNote>> = std::collections::HashMap::new();
    for page in pages {
        let mut has_source = false;
        for part in page.body.split("(raw ").skip(1) {
            if let Some((id, _)) = part.split_once(')') {
                has_source |= id.starts_with("br-");
                by_source.entry(id).or_default().push(page);
            }
        }
        if !has_source && page.body.contains(COMPILED_PAGE_MARK) {
            by_title.entry(note_slug(&page.title)).or_default().push(page);
        }
    }
    // 페이지가 항목을 대신한다고 확인한 기록(항목 id → 그때 항목 글의 지문).
    let record_file = brain_dir(workspace).join("replaced.json");
    let mut record: std::collections::HashMap<String, String> = crate::storage::read_json_or_backup(&record_file);
    let mut recorded_new = false;
    let mut shown = Shown::default();
    for entry in entries {
        let Some(made) = by_source.get(entry.id.as_str()).or_else(|| by_title.get(&note_slug(&entry.title))) else {
            continue;
        };
        let text = plain_lines(&entry.body);
        let print = format!("{:x}", Sha256::digest(format!("{}\n{text}", entry.title).as_bytes()));
        // 저장할 때 바로 만든 페이지의 시각은 항목을 만든 때(초 단위)와 거의 같다. 넉넉히 잡으면 저장하자마자 고친 글을
        // 손대지 않은 것으로 보고 감춘다.
        let made_at = entry.created.parse::<u128>().map(|secs| (secs + 2) * 1_000_000_000).unwrap_or(0);
        let untouched = |page: &BrainNote| modified.get(&page.id).is_some_and(|at| *at <= made_at);
        let current = made.iter().find(|page| {
            if untouched(page) {
                plain_lines(copied_text(&page.body)) == text
            } else {
                text.is_empty() || plain_lines(&page.body).contains(&text)
            }
        });
        let page = if let Some(page) = current {
            recorded_new |= record.insert(entry.id.clone(), print.clone()) != Some(print);
            *page
        } else if record.get(&entry.id) == Some(&print) {
            made[0]
        } else {
            if made.iter().all(|page| untouched(page)) {
                shown.stale.extend(made.iter().map(|page| page.id.clone()));
            }
            continue;
        };
        shown.replaced.insert(entry.id.clone(), page.id.clone());
        // 1.4.10 페이지는 제목 줄과 태그가 없다 — 항목에 있던 것을 이어 보인다.
        let file = page.id.rsplit(['/', ':']).next().unwrap_or_default().trim_end_matches(".md");
        let from_entry = (untouched(page) || page.title == file) && !file_was_renamed(file, &page.body, &entry.id);
        let title = if from_entry { &entry.title } else { &page.title };
        let tags = if page.tags.is_empty() { &entry.tags } else { &page.tags };
        shown.adopted.insert(page.id.clone(), (title.clone(), tags.clone()));
    }
    // 다른 항목을 대신해 보이는 페이지는 낡은 사본으로 감추지 않는다 — 감추면 그 항목이 목록에서 사라진다.
    shown.stale.retain(|page| !shown.replaced.values().any(|shown_page| shown_page == page));
    if recorded_new {
        if let Err(e) = crate::storage::save_json_atomic(&record_file, &record) {
            crate::storage::warn_save_failed_once("brain vault", &e);
        }
    }
    shown
}

/// 폴더 아래에 `.md` 파일이 하나라도 있는가 — 찾으면 바로 그친다.
fn has_page(dir: &Path, depth: usize) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    let mut folders = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(ft) = entry.file_type() else { continue };
        if name.starts_with('.') {
            continue;
        }
        if ft.is_file() && name.to_lowercase().ends_with(".md") {
            return true;
        }
        if ft.is_dir() {
            folders.push(entry.path());
        }
    }
    depth < MD_SCAN_MAX_DEPTH && folders.iter().any(|folder| has_page(folder, depth + 1))
}

/// 49차 BUG-121: Second Brain 이 꺼져 있는데 저장해 둔 노트가 있으면 데이터 폴더마다 한 번 알린다(명령줄 실행은
/// 매번 새 프로세스라 알린 것을 파일에 남긴다). 노트 내용은 싣지 않는다.
pub fn off_notice(workspace: &Path, settings: &crate::config::Settings) -> Option<String> {
    if crate::tools::second_brain_on(&settings.raw) {
        return None;
    }
    let state_file = crate::storage::settings_root(workspace).join("notices.json");
    let mut told: std::collections::HashMap<String, bool> = crate::storage::read_json_or_backup(&state_file);
    if told.get("secondBrainOff") == Some(&true) {
        return None;
    }
    let has_notes = !BrainVault::load(workspace).notes.is_empty()
        || has_page(&vault_root(workspace, settings_brain_path(Some(settings))), 0)
        || has_page(&brain_dir(workspace), 0);
    if !has_notes {
        return None;
    }
    told.insert("secondBrainOff".to_string(), true);
    if let Err(e) = crate::storage::save_json_atomic(&state_file, &told) {
        crate::storage::warn_save_failed_once("notices", &e);
    }
    Some(crate::i18n::tr(
        "Second Brain 이 꺼져 있어 저장해 둔 노트를 모델이 읽거나 쓰지 않습니다. 쓰려면 설정에서 `secondBrain.enabled` 를 켜세요.",
        "Second Brain is off, so the model does not read or write your saved notes. To use them, turn on `secondBrain.enabled` in the settings.",
    ))
}

/// 제목으로 만든 파일 이름(확장자 제외) — 소문자, 공백은 `-`, 파일 이름에 못 쓰는 글자는 뺀다.
fn note_slug(title: &str) -> String {
    let slug: String = title
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        .take(80)
        .collect();
    slug.trim_matches('-').to_string()
}

/// `brain_write` 가 쓰는 `.md` 한 장 — 머리말(태그 · 별칭) + `# 제목` + 본문.
fn note_markdown(title: &str, tags: &[String], body: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    // YAML 에서 `#` · `@` · `: ` 는 뜻이 있는 글자라 값은 모두 따옴표로 감싼다.
    let quote = |value: &str| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    let list = |values: &[String]| {
        values
            .iter()
            .map(|v| v.replace([',', '[', ']', '\r', '\n'], " ").trim().to_string())
            .filter(|v| !v.is_empty())
            .map(|v| quote(&v))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut text = format!("---\ntitle: {}\ntags: [{}]\n", quote(&title), list(tags));
    let aliases = list(&crate::p14_kb::extract_bullet_section(body, "별칭"));
    if !aliases.is_empty() {
        text.push_str(&format!("aliases: [{aliases}]\n"));
    }
    text.push_str("---\n\n");
    let body = body.trim();
    if body.lines().next().and_then(|l| l.strip_prefix("# ")).map(str::trim) != Some(title.as_str()) {
        text.push_str(&format!("# {title}\n\n"));
    }
    text.push_str(body);
    text.push('\n');
    text
}

/// 49차 BUG-055: 노트를 볼트의 `concepts/` 에 새 파일로 쓴다 — 있는 파일은 덮어쓰지 않고 번호를 붙인다.
/// 쓸 수 없으면 다른 곳에 저장하지 않고 사유를 돌려준다.
fn write_note_file(root: &Path, title: &str, tags: &[String], body: &str) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    if !root.is_absolute() {
        return Err(format!("the Second Brain folder `{}` is not an absolute path (setting secondBrain.path)", root.display()));
    }
    let dir = root.join("concepts");
    let fail = |e: std::io::Error| format!("cannot write into the Second Brain folder {}: {e}", dir.display());
    std::fs::create_dir_all(&dir).map_err(fail)?;
    let mut stem = note_slug(title);
    if stem.is_empty() {
        stem = "note".into();
    }
    if crate::workspace_guard::validate_safe_write_path(&format!("{stem}.md")).is_err() {
        stem = format!("note-{stem}");
    }
    for n in 1..10_000 {
        let name = if n == 1 { format!("{stem}.md") } else { format!("{stem}-{n}.md") };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(note_markdown(title, tags, body).as_bytes()) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(fail(e));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fail(e)),
        }
    }
    Err(fail(std::io::Error::other("too many notes with this title")))
}

impl BrainVault {
    pub fn load(workspace: &Path) -> Self {
        let path = brain_dir(workspace).join("vault.json");
        // plan/11 N-2: 읽을 수 없는 파일은 백업한 뒤 비운다 — 다음 저장이 원본을 덮어쓰지 못하게.
        let notes: Vec<BrainNote> = crate::storage::read_json_or_backup(&path);
        BrainVault {
            notes,
            external: Vec::new(),
            superseded: Default::default(),
            stale: Default::default(),
            adopted: Default::default(),
            modified: Default::default(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// 데스크톱 노트 창용 — `vault.json` 항목만 싣되, `root` 볼트에 같은 노트의 `.md` 페이지가 있는
    /// 항목은 감춘다(창은 그 페이지를 따로 보여 준다).
    pub fn load_concepts(workspace: &Path, root: &Path) -> Self {
        let mut vault = Self::load(workspace);
        if !vault.notes.is_empty() {
            let (pages, modified) = read_all_pages(workspace, root);
            let shown = match_pages(workspace, &vault.notes, &pages, &modified);
            (vault.superseded, vault.stale, vault.adopted) = (shown.replaced, shown.stale, shown.adopted);
        }
        vault
    }

    /// 항목을 대신하는 페이지에 보일 제목 · 태그(페이지 id → 값).
    pub fn adopted_pages(&self) -> &std::collections::HashMap<String, (String, Vec<String>)> {
        &self.adopted
    }

    /// 항목 `id` 를 대신하는 페이지가 있는가.
    pub fn is_replaced(&self, id: &str) -> bool {
        self.superseded.contains_key(id)
    }

    /// 페이지 `page_id` 가 대신하고 있는 항목의 id.
    pub fn entries_behind(&self, page_id: &str) -> Vec<String> {
        self.superseded.iter().filter(|(_, page)| *page == page_id).map(|(id, _)| id.clone()).collect()
    }

    /// 감춰야 할 낡은 페이지 id(`md:<상대 경로>` · `md-default:<상대 경로>`).
    pub fn stale_pages(&self) -> &std::collections::HashSet<String> {
        &self.stale
    }

    /// RD5-6: `vault.json` 개념 노트에 더해 Markdown 볼트의 `.md` 노트도 검색 · 읽기 대상으로
    /// 싣는다(`brain_query` · `brain_read` · 컨텍스트 주입). 볼트 위치는 [`vault_root`].
    /// `.md` 노트는 `save()` 에 섞이지 않는다.
    pub fn load_with_markdown(workspace: &Path, configured_path: Option<&str>) -> Self {
        let mut vault = Self::load(workspace);
        let (mut pages, modified) = read_all_pages(workspace, &vault_root(workspace, configured_path));
        let shown = match_pages(workspace, &vault.notes, &pages, &modified);
        pages.retain(|page| !shown.stale.contains(&page.id));
        for page in &mut pages {
            if let Some((title, tags)) = shown.adopted.get(&page.id) {
                (page.title, page.tags) = (title.clone(), tags.clone());
            }
        }
        (vault.superseded, vault.stale, vault.adopted) = (shown.replaced, shown.stale, shown.adopted);
        vault.external = pages;
        vault.modified = modified;
        vault
    }

    /// 개념 노트 + Markdown 노트 전체(페이지가 있는 예전 항목은 빼고).
    fn all_notes(&self) -> impl Iterator<Item = &BrainNote> {
        self.notes
            .iter()
            .filter(|n| !self.superseded.contains_key(&n.id))
            .chain(self.external.iter())
    }

    pub fn new(workspace: &Path) -> Self {
        BrainVault {
            notes: Vec::new(),
            external: Vec::new(),
            superseded: Default::default(),
            stale: Default::default(),
            adopted: Default::default(),
            modified: Default::default(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// `vault.json` 에 항목을 더하고 저장한다. 저장하지 못하면 더하지 않은 것으로 되돌리고 사유를 돌려준다.
    pub fn write_checked(&mut self, title: &str, tags: &[String], body: &str) -> Result<String, String> {
        let id = self.push(title, tags, body);
        if let Err(e) = self.save() {
            self.notes.pop();
            return Err(e);
        }
        Ok(id)
    }

    /// `vault.json` 에 항목을 더한다. 저장 실패는 stderr 경고로만 알린다.
    pub fn write(&mut self, title: &str, tags: &[String], body: &str) -> String {
        let id = self.push(title, tags, body);
        self.save_or_warn();
        id
    }

    fn push(&mut self, title: &str, tags: &[String], body: &str) -> String {
        let id = format!("br-{}", uuid::Uuid::new_v4().simple());
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs().to_string())
            .unwrap_or_default();
        self.notes.push(BrainNote {
            id: id.clone(),
            title: title.to_string(),
            tags: tags.to_vec(),
            body: body.to_string(),
            created,
        });
        id
    }

    /// id 로 찾는다. 페이지가 있는 예전 항목의 id 는 그 페이지를 돌려준다.
    pub fn get(&self, id: &str) -> Option<&BrainNote> {
        let id = match self.superseded.get(id) {
            Some(page) if !self.external.is_empty() => page.as_str(),
            _ => id,
        };
        self.all_notes()
            .find(|n| n.id == id || n.id.strip_prefix("md:") == Some(id))
            .or_else(|| self.notes.iter().find(|n| n.id == id))
    }

    /// DL-11(코드감사 2026-12-01): 기존 vault 노트를 제자리에서 고친다 — `brain_save_note`
    /// 가 `vault:<id>` 경로를 이것 없이 그냥 `write`(새 노트)로 떨어뜨리면, 원본 노트는
    /// 그대로 남고 `vault-<id>.md`라는 전혀 다른(그리고 혼란스러운) 파일이 하나 더 생긴다.
    /// id 가 없으면 `false`(호출자가 안내 문구를 고른다). 저장하지 못하면 사유를 돌려준다.
    pub fn update(&mut self, id: &str, title: &str, tags: &[String], body: &str) -> Result<bool, String> {
        let Some(at) = self.notes.iter().position(|n| n.id == id) else {
            return Ok(false);
        };
        let before = self.notes[at].clone();
        let note = &mut self.notes[at];
        note.title = title.to_string();
        note.tags = tags.to_vec();
        note.body = body.to_string();
        if let Err(e) = self.save() {
            self.notes[at] = before;
            return Err(e);
        }
        Ok(true)
    }

    /// 노트를 지운다. 지우기 전에 사본(`vault-deleted-<id>.json`)을 남기고 그 경로를 돌려준다. 없으면 `None`.
    pub fn remove(&mut self, id: &str) -> Result<Option<std::path::PathBuf>, String> {
        let Some(at) = self.notes.iter().position(|n| n.id == id) else {
            return Ok(None);
        };
        let kept = brain_dir(&self.workspace).join(format!("vault-deleted-{}.json", uuid::Uuid::new_v4().simple()));
        crate::storage::save_json_atomic(&kept, &self.notes[at])?;
        let note = self.notes.remove(at);
        if let Err(e) = self.save() {
            self.notes.insert(at, note);
            return Err(e);
        }
        Ok(Some(kept))
    }

    /// 키워드 검색 — 원본 `VaultIndexRetriever`.
    /// 점수: 제목 일치 3 · 태그 2 · 본문 1 (쿼리 토큰당).
    pub fn query(&self, text: &str, limit: usize) -> Vec<(usize, &BrainNote)> {
        self.query_with(&self.vector_store(), text, limit)
    }

    /// 모든 노트의 임베딩 — 한 검색에서 한 번만 만든다.
    fn vector_store(&self) -> crate::brain_vec::BrainVectorStore {
        let texts: Vec<(&str, &str)> = self.all_notes().map(|n| (n.id.as_str(), n.body.as_str())).collect();
        crate::brain_vec::BrainVectorStore::from_texts(&texts)
    }

    fn query_with(&self, store: &crate::brain_vec::BrainVectorStore, text: &str, limit: usize) -> Vec<(usize, &BrainNote)> {
        let tokens: Vec<String> = text
            .to_lowercase()
            .split_whitespace()
            .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
            .filter(|t| !t.is_empty())
            .collect();
        let mut scored: Vec<(usize, &BrainNote)> = self
            .all_notes()
            .map(|n| {
                let mut score = 0;
                let title = n.title.to_lowercase();
                let tags = n.tags.iter().map(|t| t.to_lowercase()).collect::<Vec<_>>();
                let body = n.body.to_lowercase();
                for tok in &tokens {
                    if title.contains(tok.as_str()) {
                        score += 3;
                    }
                    if tags.iter().any(|t| t.contains(tok.as_str())) {
                        score += 2;
                    }
                    if body.contains(tok.as_str()) {
                        score += 1;
                    }
                }
                (score, n)
            })
            .filter(|(s, _)| *s > 0)
            .collect();
        // 같은 점수이면 **코사인 유사도**로 가른다 — 원본 `BrainVectorStore` 는
        // 키워드 색인 후보를 임베딩으로 다시 순위에 올린다(VaultIndexRetriever).
        let semantic: std::collections::HashMap<String, f64> = store.search(text, usize::MAX).into_iter().collect();
        scored.sort_by(|a, b| {
            b.0
                .cmp(&a.0)
                .then(
                    semantic
                        .get(&b.1.id)
                        .unwrap_or(&0.0)
                        .partial_cmp(semantic.get(&a.1.id).unwrap_or(&0.0))
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
                .then_with(|| b.1.id.cmp(&a.1.id))
        });
        scored.truncate(limit.max(1));
        scored
    }

    /// 순수 시맨틱 검색 — 원본 `BrainVectorStore.search`. 키워드 일치 0인 노트도
    /// 내용이 비슷하면 올라온다(키워드 검색과 다른 점). `(id, 코사인 유사도)`.
    pub fn semantic_search(&self, query: &str, limit: usize) -> Vec<(String, f64)> {
        self.vector_store().search(query, limit)
    }

    /// 검색 결과 한 건의 이웃(태그를 함께 쓰는 노트) — 앞의 [`MAX_LINKS`] 개와 빠진 수.
    /// 볼트 전체의 그래프를 만들면 태그 하나를 함께 쓰는 노트 수의 세제곱만큼 걸렸다.
    fn links(&self, note: &BrainNote) -> (Vec<String>, usize) {
        let tags: std::collections::HashSet<&str> = note.tags.iter().map(String::as_str).collect();
        let mut shared = self
            .all_notes()
            .filter(|other| other.id != note.id && other.tags.iter().any(|t| tags.contains(t.as_str())))
            .map(|other| other.id.clone());
        let first = shared.by_ref().take(MAX_LINKS).collect();
        (first, shared.count())
    }

    /// 다른 노트와 태그를 함께 쓰는 노트의 수.
    fn linked_count(&self) -> usize {
        let mut uses: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for note in self.all_notes() {
            let tags: std::collections::HashSet<&str> = note.tags.iter().map(String::as_str).collect();
            for tag in tags {
                *uses.entry(tag).or_default() += 1;
            }
        }
        self.all_notes().filter(|note| note.tags.iter().any(|t| uses.get(t.as_str()).is_some_and(|n| *n > 1))).count()
    }

    /// 검색 결과에 이웃을 붙인다.
    fn with_links(&self, note: &BrainNote, mut hit: Value) -> Value {
        let (links, more) = self.links(note);
        hit["links"] = json!(links);
        if more > 0 {
            hit["moreLinks"] = json!(more);
        }
        hit
    }

    /// 공통 태그 그래프 — 원본 `BrainGraph.from_shared_tags`.
    pub fn graph(&self) -> crate::brain_vec::BrainGraph {
        let notes: Vec<(String, Vec<String>)> = self
            .all_notes()
            .map(|n| (n.id.clone(), n.tags.clone()))
            .collect();
        crate::brain_vec::BrainGraph::from_shared_tags(&notes)
    }

    /// 최근 노트 — `brain_read`.
    pub fn recent(&self, limit: usize) -> Vec<&BrainNote> {
        // `notes` 는 뒤에 쌓이므로 거꾸로 읽어야 최신이 먼저다.
        // 외부 `.md` 노트는 파일 이름 순으로 들어 있다 — 수정 시각 내림차순으로 바꿔 "최근" 이 되게 한다(plan/43 R-25).
        let mut all: Vec<&BrainNote> = self
            .notes
            .iter()
            .rev()
            .filter(|n| !self.superseded.contains_key(&n.id))
            .chain(self.external.iter())
            .collect();
        let at = |n: &BrainNote| {
            self.modified
                .get(&n.id)
                .copied()
                .unwrap_or_else(|| n.created.parse::<u128>().unwrap_or(0) * 1_000_000_000)
        };
        all.sort_by_key(|n| std::cmp::Reverse(at(n)));
        all.truncate(limit.max(1));
        all
    }

    pub fn len(&self) -> usize {
        self.all_notes().count()
    }

    pub fn save(&self) -> Result<(), String> {
        crate::storage::save_json_atomic(&brain_dir(&self.workspace).join("vault.json"), &self.notes)
    }

    fn save_or_warn(&self) {
        if let Err(e) = self.save() {
            crate::storage::warn_save_failed_once("brain vault", &e);
        }
    }
}

fn ensure_obsidian_config(workspace: &Path, settings: Option<&crate::config::Settings>) {
    let write_cfg = settings
        .map(|s| s.raw_bool("secondBrain.obsidian.writeObsidianConfig", true))
        .unwrap_or(true);
    if !write_cfg {
        return;
    }
    let obs_dir = brain_dir(workspace).join(".obsidian");
    let app_json = obs_dir.join("app.json");
    if !app_json.exists() && std::fs::create_dir_all(&obs_dir).is_ok() {
        let _ = std::fs::write(&app_json, "{}\n");
    }
}

/// 볼트 폴더 — `secondBrain.path`, 비었으면 작업공간 상태 폴더의 `brain/`(데스크톱 노트 창과 같은 규칙).
fn vault_root(workspace: &Path, configured_path: Option<&str>) -> std::path::PathBuf {
    match configured_path.map(str::trim) {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => brain_dir(workspace),
    }
}

/// 도구 실행 — `brain_write` · `brain_query` · `brain_read`.
/// `settings` 는 컴파일 게이트 (`secondBrain`) 를 live 로 읽는 데 쓴다 (원본 규약).
pub fn run_tool(
    name: &str,
    input: &Value,
    workspace: &Path,
    settings: Option<&crate::config::Settings>,
) -> (bool, Value, String) {
    let configured = settings_brain_path(settings);
    if name == "brain_write" {
        let title = input["title"].as_str().unwrap_or("");
        if title.trim().is_empty() {
            return (false, json!({}), "brain_write requires title".into());
        }
        let tags: Vec<String> = input["tags"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())
            .unwrap_or_else(Vec::new);
        let body = input["body"]
            .as_str()
            .or_else(|| input["content"].as_str())
            .or_else(|| input["text"].as_str())
            .unwrap_or("");
        let root = vault_root(workspace, configured);
        return match write_note_file(&root, title, &tags, body) {
            Ok(path) => {
                ensure_obsidian_config(workspace, settings);
                let id = md_id(&root, &path);
                let shown = path.to_string_lossy().into_owned();
                (true, json!({ "id": id, "path": shown }), format!("concept saved: {id}"))
            }
            Err(e) => (false, json!({}), format!("brain_write failed: concept was not saved ({e}). Tell the user.")),
        };
    }
    let vault = BrainVault::load_with_markdown(workspace, configured);
    match name {
        "brain_query" => {
            let text = input["query"].as_str().unwrap_or("");
            let limit = input["limit"].as_u64().unwrap_or(5).max(1) as usize;
            let brain = brain_settings(settings);
            let mode = input["retrieval_mode"]
                .as_str()
                .or_else(|| input["retrievalMode"].as_str())
                .or_else(|| brain.get("retrievalMode").and_then(|v| v.as_str()))
                .or_else(|| brain.pointer("/retrieval/mode").and_then(|v| v.as_str()))
                .unwrap_or("hybrid");
            let hits_json: Vec<Value> = match mode {
                "vector" => {
                    // 순수 벡터 코사인 유사도 검색(BrainVectorStore).
                    vault
                        .semantic_search(text, limit)
                        .into_iter()
                        .filter_map(|(id, sim)| {
                            let n = vault.get(&id)?;
                            Some(vault.with_links(n, json!({
                                "id": n.id,
                                "title": n.title,
                                "score": (sim * 100.0).round() / 100.0,
                                "semanticScore": (sim * 1000.0).round() / 1000.0,
                                "tags": n.tags,
                                "excerpt": n.body.chars().take(200).collect::<String>(),
                            })))
                        })
                        .collect()
                }
                "vectorless" => {
                    // 키워드 점수 단독.
                    vault
                        .query(text, limit)
                        .into_iter()
                        .map(|(s, n)| {
                            vault.with_links(n, json!({
                                "id": n.id,
                                "title": n.title,
                                "score": s,
                                "tags": n.tags,
                                "excerpt": n.body.chars().take(200).collect::<String>(),
                            }))
                        })
                        .collect()
                }
                _ => {
                    // 하이브리드(키워드 + BrainVectorStore 코사인 유사도 + 그래프 이웃 결합).
                    let store = vault.vector_store();
                    let kw_hits = vault.query_with(&store, text, limit * 2);
                    let vec_hits = store.search(text, limit * 2);
                    let mut combined: std::collections::HashMap<String, (f64, usize, f64)> =
                        std::collections::HashMap::new();
                    for (rank, (s, n)) in kw_hits.iter().enumerate() {
                        let rrf = 1.0 / (60.0 + rank as f64 + 1.0);
                        let e = combined.entry(n.id.clone()).or_insert((0.0, 0, 0.0));
                        e.0 += rrf;
                        e.1 = *s;
                    }
                    for (rank, (id, sim)) in vec_hits.iter().enumerate() {
                        let rrf = 1.0 / (60.0 + rank as f64 + 1.0);
                        let e = combined.entry(id.clone()).or_insert((0.0, 0, 0.0));
                        e.0 += rrf;
                        e.2 = *sim;
                    }
                    let mut ranked: Vec<(String, f64, usize, f64)> = combined
                        .into_iter()
                        .map(|(id, (rrf, kw, sim))| (id, rrf, kw, sim))
                        .collect();
                    ranked.sort_by(|a, b| {
                        b.1.partial_cmp(&a.1)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| b.2.cmp(&a.2))
                            .then_with(|| b.0.cmp(&a.0))
                    });
                    ranked.truncate(limit);
                    ranked
                        .into_iter()
                        .filter_map(|(id, rrf, kw, sim)| {
                            let n = vault.get(&id)?;
                            Some(vault.with_links(n, json!({
                                "id": n.id,
                                "title": n.title,
                                "score": if kw > 0 { json!(kw) } else { json!((rrf * 1000.0).round() / 1000.0) },
                                "hybridScore": (rrf * 1000.0).round() / 1000.0,
                                "semanticScore": (sim * 1000.0).round() / 1000.0,
                                "tags": n.tags,
                                "excerpt": n.body.chars().take(200).collect::<String>(),
                            })))
                        })
                        .collect()
                }
            };
            let hit_count = hits_json.len();
            (
                true,
                json!({
                    "retrievalMode": mode,
                    "hits": hits_json,
                    "graphNodes": vault.linked_count(),
                }),
                format!("{} hit(s)", hit_count),
            )
        }
        "brain_read" => {
            let id = input["id"].as_str().unwrap_or("");
            if !id.is_empty() {
                match vault.get(id) {
                    Some(n) => (true, json!({ "note": n }), "note read".into()),
                    None => (false, json!({}), format!("unknown note: {id}")),
                }
            } else {
                let limit = input["limit"].as_u64().unwrap_or(10) as usize;
                (
                    true,
                    json!({
                        "notes": vault.recent(limit).iter().map(|n| json!({
                            "id": n.id, "title": n.title, "tags": n.tags, "created": n.created,
                        })).collect::<Vec<_>>()
                    }),
                    format!("{} note(s)", vault.len()),
                )
            }
        }
        _ => (false, json!({}), format!("unknown brain tool: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_lists_external_markdown_notes_newest_first_not_alphabetically() {
        // plan/43 R-25: 파일 이름 순으로 들어 있던 외부 노트가 "최근" 으로 나오던 것.
        let mut vault = BrainVault::new(Path::new("."));
        let note = |id: &str, secs: &str| BrainNote { id: id.into(), title: id.into(), tags: Vec::new(), body: String::new(), created: secs.into() };
        vault.external = vec![note("md:a.md", "100"), note("md:b.md", "300"), note("md:c.md", "200")];
        let ids: Vec<&str> = vault.recent(3).iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["md:b.md", "md:c.md", "md:a.md"]);
    }

    /// plan/11 N-2: 저장이 실패하면 도구가 "저장됨" 이라고 하지 않는다.
    #[test]
    fn brain_write_reports_failure_instead_of_claiming_saved() {
        let dir = std::env::temp_dir().join(format!("connect-brain-fail-{}", uuid::Uuid::new_v4()));
        // 노트 폴더 자리에 파일을 둬 쓰기를 실패시킨다.
        std::fs::create_dir_all(crate::storage::root(&dir).join("brain")).unwrap();
        std::fs::write(crate::storage::root(&dir).join("brain").join("concepts"), "not a folder").unwrap();
        let (ok, _, text) = run_tool("brain_write", &json!({ "title": "T", "body": "B" }), &dir, None);
        assert!(!ok, "{text}");
        assert!(text.contains("not saved"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/11 N-2: 손상된 vault.json 은 백업되고, 다음 저장이 원본을 지우지 않는다.
    #[test]
    fn corrupt_vault_is_kept_as_backup_before_the_next_save() {
        let dir = std::env::temp_dir().join(format!("connect-brain-bak-{}", uuid::Uuid::new_v4()));
        let bdir = crate::storage::root(&dir).join("brain");
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(bdir.join("vault.json"), "[{\"id\": \"half").unwrap();
        let mut v = BrainVault::load(&dir);
        assert_eq!(v.len(), 0);
        v.write("New", &[], "body");
        let baks: Vec<_> = std::fs::read_dir(&bdir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("vault.json.corrupt-"))
            .collect();
        assert_eq!(baks.len(), 1);
        assert_eq!(std::fs::read_to_string(baks[0].path()).unwrap(), "[{\"id\": \"half");
        assert_eq!(BrainVault::load(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_read() {
        let dir = std::env::temp_dir().join(format!("connect-brain-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = BrainVault::new(&dir);
        let id = v.write("Rust engine", &["rust".into(), "engine".into()], "We use tokio for async.");
        assert!(v.get(&id).is_some());
        assert_eq!(v.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn settings_with_path(path: &Path) -> crate::config::Settings {
        crate::config::Settings {
            raw: json!({ "secondBrain": { "enabled": true, "path": path.to_string_lossy() } }),
            ..Default::default()
        }
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-brain-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn all_files(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                out.extend(all_files(&e.path()));
            } else {
                out.push(e.file_name().to_string_lossy().into_owned());
            }
        }
        out
    }

    /// 49차 BUG-055: 모델 노트는 설정한 볼트에 `.md` 한 장으로만 생긴다 — 다른 사본도 진단 파일도 없다.
    #[test]
    fn brain_write_saves_one_markdown_file_in_the_configured_vault() {
        let dir = scratch("cfg");
        let vault = dir.join("옵시디언 볼트");
        let settings = settings_with_path(&vault);
        let input = json!({ "title": "배송 기간", "tags": ["물류"], "body": "## 별칭\n\n- 리드타임\n\n배송은 14일 걸립니다." });
        let (ok, r, text) = run_tool("brain_write", &input, &dir, Some(&settings));
        assert!(ok, "{text}");
        assert_eq!(r["id"], "md:concepts/배송-기간.md");
        assert_eq!(all_files(&vault), ["배송-기간.md"]);
        let page = std::fs::read_to_string(vault.join("concepts").join("배송-기간.md")).unwrap();
        assert!(page.contains("# 배송 기간\n") && page.contains("tags: [\"물류\"]") && page.contains("aliases: [\"리드타임\"]"), "{page}");
        assert!(!crate::storage::root(&dir).join("brain").join("vault.json").exists());

        // 49차 BUG-054: 창이나 Obsidian 에서 고치면 바로 고친 내용만 나온다.
        std::fs::write(vault.join("concepts").join("배송-기간.md"), "# 배송 기간\n\n배송은 이제 3일 걸립니다.\n").unwrap();
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "배송" }), &dir, Some(&settings));
        let hits = r["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "{r}");
        assert!(hits[0]["excerpt"].as_str().unwrap().contains("3일"), "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 같은 제목은 덮어쓰지 않고 번호를 붙인다. 파일 이름에 못 쓰는 글자 · 장치 이름 · 긴 제목도 저장된다.
    #[test]
    fn brain_write_keeps_equal_titles_apart_and_survives_hard_titles() {
        let dir = scratch("names");
        let vault = dir.join("vault");
        let settings = settings_with_path(&vault);
        let write = |title: &str, body: &str| {
            let (ok, r, text) = run_tool("brain_write", &json!({ "title": title, "body": body }), &dir, Some(&settings));
            assert!(ok, "{title}: {text}");
            r["id"].as_str().unwrap().to_string()
        };
        assert_eq!(write("Plan", "first"), "md:concepts/plan.md");
        assert_eq!(write("Plan", "second"), "md:concepts/plan-2.md");
        assert!(std::fs::read_to_string(vault.join("concepts/plan.md")).unwrap().contains("first"));
        assert_eq!(write("a<b>:c\"d/e\\f|g?h*i", "x"), "md:concepts/abcdefghi.md");
        assert_eq!(write("CON", "x"), "md:concepts/note-con.md");
        assert_eq!(write("../..", "x"), "md:concepts/note.md");
        assert!(write(&"가".repeat(300), "x").chars().count() <= 96);
        let (ok, r, _) = run_tool("brain_read", &json!({ "id": "md:concepts/plan-2.md" }), &dir, Some(&settings));
        assert!(ok && r["note"]["body"].as_str().unwrap().contains("second"), "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 볼트에 쓸 수 없으면 다른 곳에 저장하지 않고 실패한다.
    #[test]
    fn brain_write_fails_when_the_vault_folder_cannot_be_written() {
        let dir = scratch("blocked");
        let blocked = dir.join("vault-is-a-file");
        std::fs::write(&blocked, "x").unwrap();
        for path in [blocked.clone(), std::path::PathBuf::from("relative/vault")] {
            let (ok, _, text) = run_tool("brain_write", &json!({ "title": "T", "body": "B" }), &dir, Some(&settings_with_path(&path)));
            assert!(!ok && text.contains("not saved"), "{text}");
        }
        assert!(all_files(&crate::storage::root(&dir)).is_empty(), "nothing is stored elsewhere");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 노트가 수백 장인 볼트에서도 방금 쓴 노트가 검색에 나온다(이름 순으로 자르지 않는다).
    #[test]
    fn a_new_note_is_found_in_a_vault_with_many_pages() {
        let dir = scratch("many");
        let vault = dir.join("vault");
        std::fs::create_dir_all(vault.join("aaa")).unwrap();
        for i in 0..(MD_SCAN_MAX_NOTES + 100) {
            std::fs::write(vault.join("aaa").join(format!("n{i:05}.md")), "# filler\n").unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        let settings = settings_with_path(&vault);
        assert!(run_tool("brain_write", &json!({ "title": "Zebracorn", "body": "quokkaloop" }), &dir, Some(&settings)).0);
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "quokkaloop" }), &dir, Some(&settings));
        assert_eq!(r["hits"][0]["title"], "Zebracorn", "{r}");
        let (_, r, _) = run_tool("brain_read", &json!({ "limit": 1 }), &dir, Some(&settings));
        assert_eq!(r["notes"][0]["title"], "Zebracorn", "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 1.4.10 의 컴파일 페이지 — 머리말 · 안내 · 출처 줄 뒤에 그때의 글.
    fn compiled_page(dir: &Path, name: &str, title: &str, id: &str, text: &str) -> std::path::PathBuf {
        let pages = brain_dir(dir).join("concepts");
        std::fs::create_dir_all(&pages).unwrap();
        let file = pages.join(format!("{name}.md"));
        let body = format!("---\ntitle: {title}\n---\n\n{COMPILED_PAGE_MARK}\n\n## 출처 (Provenance)\n\n- {title} (raw {id})\n\n{text}");
        std::fs::write(&file, body).unwrap();
        file
    }

    fn edited_later(file: &Path) {
        let file = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)).unwrap();
    }

    /// `(id, 발췌)` — 검색에 보이는 것.
    fn found(dir: &Path, query: &str) -> Vec<(String, String)> {
        let (_, r, _) = run_tool("brain_query", &json!({ "query": query, "limit": 20, "retrievalMode": "vectorless" }), dir, None);
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        r["hits"].as_array().unwrap().iter().map(|h| (text(&h["id"]), text(&h["excerpt"]))).collect()
    }

    /// 49차 BUG-054: 1.4.10 이 남긴 사본 둘(`vault.json` 항목 + 컴파일 페이지)은 페이지 하나로 보인다.
    #[test]
    fn a_compiled_page_hides_the_old_vault_entry_of_the_same_note() {
        let dir = scratch("twin");
        let mut old = BrainVault::new(&dir);
        let id = old.write("배송 기간", &[], "배송은 14일 걸립니다.");
        let bare = old.write("Old only", &[], "kept from vault.json zebracorn");
        let page = compiled_page(&dir, "배송-기간", "배송 기간", &id, "배송은 14일 걸립니다.");
        assert_eq!(found(&dir, "배송은").iter().map(|h| h.0.as_str()).collect::<Vec<_>>(), ["md:concepts/배송-기간.md"]);
        let (ok, r, _) = run_tool("brain_read", &json!({ "id": id }), &dir, None);
        assert!(ok && r["note"]["id"] == "md:concepts/배송-기간.md", "예전 id 는 페이지를 준다: {r}");
        let (_, r, text) = run_tool("brain_read", &json!({}), &dir, None);
        assert_eq!(text, "2 note(s)", "{r}");
        assert!(run_tool("brain_read", &json!({ "id": bare }), &dir, None).0);

        // 그 뒤에 창 · Obsidian 에서 페이지를 고치면 고친 글만 나온다 — 옛 글은 되살아나지 않는다.
        compiled_page(&dir, "배송-기간", "배송 기간", &id, "배송은 3일 걸립니다.");
        edited_later(&page);
        let hits = found(&dir, "배송은");
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(hits[0].1.contains("3일"), "{hits:?}");

        // 창이 쓰는 목록도 같은 노트를 두 번 보이지 않고, 저장해도 `vault.json` 항목은 남는다.
        let root = brain_dir(&dir);
        let window = BrainVault::load_concepts(&dir, &root);
        assert_eq!(window.recent(10).iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), ["Old only"]);
        window.save().unwrap();
        assert_eq!(BrainVault::load(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-054: 페이지에 글이 다 없으면 항목을 감추지 않는다 — 본문의 `# ` 줄에서 잘린 사본, 글 없는 옛 페이지.
    #[test]
    fn an_old_entry_is_never_hidden_by_a_page_that_lacks_its_text() {
        let dir = scratch("cut");
        let mut old = BrainVault::new(&dir);
        let cut = old.write("Windows 빌드", &[], "요약\n```\n# build\ncargo build --features alphaflag\n```");
        let empty = old.write("옛 노트", &[], "본문 betaflag");
        compiled_page(&dir, "windows-빌드", "Windows 빌드", &cut, "요약\n```");
        compiled_page(&dir, "build", "build", &cut, "cargo build --features alphaflag\n```");
        compiled_page(&dir, "옛-노트", "옛 노트", &empty, "");
        // 손대지 않은 잘린 사본 대신 항목 전체가 나온다.
        assert_eq!(found(&dir, "alphaflag").iter().map(|h| h.0.clone()).collect::<Vec<_>>(), [cut.clone()]);
        assert_eq!(found(&dir, "betaflag").iter().map(|h| h.0.clone()).collect::<Vec<_>>(), [empty]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-054: 1.4.10 의 창은 `vault:<id>` 항목을 고쳤다 — 낡은 페이지가 고친 글을 가리면 안 된다.
    #[test]
    fn a_corrected_old_entry_wins_over_the_page_nobody_touched() {
        let dir = scratch("corrected");
        let mut old = BrainVault::new(&dir);
        let id = old.write("배송 기간", &[], "배송은 14일 걸립니다.");
        let page = compiled_page(&dir, "배송-기간", "배송 기간", &id, "배송은 14일 걸립니다.");
        assert!(old.update(&id, "배송 기간", &[], "배송은 이제 3일 걸립니다.").unwrap());
        let hits = found(&dir, "배송은");
        assert_eq!(hits.iter().map(|h| h.0.clone()).collect::<Vec<_>>(), [id.clone()]);
        let window = BrainVault::load_concepts(&dir, &brain_dir(&dir));
        assert!(window.stale_pages().contains("md:concepts/배송-기간.md"));
        // 둘 다 고쳤으면 둘 다 보인다.
        compiled_page(&dir, "배송-기간", "배송 기간", &id, "배송은 5일 걸립니다.");
        edited_later(&page);
        assert_eq!(found(&dir, "배송은").len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 페이지 하나가 두 항목의 사본일 때, 한 항목이 새것이라고 그 페이지를 감추면 다른 항목이 목록에서 사라진다.
    #[test]
    fn a_page_shown_for_one_entry_is_not_hidden_as_an_old_copy_of_another() {
        let dir = scratch("shared-page");
        let mut old = BrainVault::new(&dir);
        let first = old.write("배송", &[], "배송은 3일 gammaword");
        let second = old.write("반품", &[], "반품은 14일 deltaword");
        let page = compiled_page(&dir, "배송", "배송", &first, "배송은 3일 gammaword");
        let text = std::fs::read_to_string(&page).unwrap().replace(&format!("(raw {first})"), &format!("(raw {first}) (raw {second})"));
        std::fs::write(&page, text).unwrap();
        for word in ["gammaword", "deltaword"] {
            assert!(!found(&dir, word).is_empty(), "{word} is not found");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-054: 1.4.10 페이지에는 태그와 제목 줄이 없다 — 대신 보일 때 항목의 태그와 고친 제목을 이어 쓴다.
    #[test]
    fn a_page_that_replaces_an_old_entry_keeps_its_tags_and_edited_title() {
        let dir = scratch("adopt");
        let mut old = BrainVault::new(&dir);
        let id = old.write("배송 기간", &["logistics".to_string()], "배송은 3일 걸립니다.");
        let friend = old.write("창고", &["logistics".to_string()], "betaflag");
        compiled_page(&dir, "배송-기간", "배송 기간", &id, "배송은 3일 걸립니다.");
        let check = |title: &str| {
            let (_, r, _) = run_tool("brain_query", &json!({ "query": "logistics", "retrievalMode": "vectorless" }), &dir, None);
            let hits = r["hits"].as_array().unwrap();
            let page = hits.iter().find(|h| h["id"] == "md:concepts/배송-기간.md").unwrap_or_else(|| panic!("{r}"));
            assert_eq!((page["title"].as_str(), &page["tags"]), (Some(title), &json!(["logistics"])), "{r}");
            assert_eq!(page["links"], json!([friend]), "{r}");
            let (_, r, _) = run_tool("brain_read", &json!({ "id": id }), &dir, None);
            assert_eq!(r["note"]["title"], title, "{r}");
        };
        check("배송 기간");
        assert!(old.update(&id, "납품 일정", &["logistics".to_string()], "배송은 3일 걸립니다.").unwrap());
        check("납품 일정");
        let window = BrainVault::load_concepts(&dir, &brain_dir(&dir));
        assert_eq!(window.adopted_pages()["md:concepts/배송-기간.md"].0, "납품 일정");
        // 파일 이름을 바꾼 페이지는 그 이름으로 찾고 보인다. 태그는 그대로 항목의 것이다.
        let pages = brain_dir(&dir).join("concepts");
        std::fs::rename(pages.join("배송-기간.md"), pages.join("완전다른제목.md")).unwrap();
        assert_eq!(found(&dir, "완전다른제목").iter().map(|h| h.0.as_str()).collect::<Vec<_>>(), ["md:concepts/완전다른제목.md"]);
        let window = BrainVault::load_concepts(&dir, &brain_dir(&dir));
        assert_eq!(window.adopted_pages()["md:concepts/완전다른제목.md"], ("완전다른제목".to_string(), vec!["logistics".to_string()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 기호뿐인 제목의 페이지는 이름을 바꾼 것이 아니다.
    #[test]
    fn a_page_named_by_its_title_is_not_a_renamed_one() {
        for (file, title, renamed) in [
            ("배송-기간", "배송 기간!", false),
            ("plan-a", "Plan A", false),
            ("entity-0a1b2c3d", "???", false),
            ("다른-이름", "배송 기간", true),
            ("이름", "???", true),
        ] {
            let body = format!("## 출처 (Provenance)\n\n- {title} (raw br-1)\n\n본문");
            assert_eq!(file_was_renamed(file, &body, "br-1"), renamed, "{file} / {title}");
            assert!(!file_was_renamed(file, &body, "br-2"));
        }
    }

    /// 49차 BUG-054: 항목에서 잘못된 줄만 지웠어도 손대지 않은 페이지는 낡은 것이다 — 지운 글이 다시 찾아지면 안 된다.
    #[test]
    fn a_line_removed_from_an_old_entry_is_not_found_in_its_page() {
        let dir = scratch("removed");
        let mut old = BrainVault::new(&dir);
        let id = old.write("배송 규칙", &[], "배송은 3일.\n예외: wrongword");
        compiled_page(&dir, "배송-규칙", "배송 규칙", &id, "배송은 3일.\r\n예외: wrongword  \n\n");
        // 줄바꿈 모양 · 끝의 빈 줄은 다른 글이 아니다.
        assert_eq!(found(&dir, "wrongword").iter().map(|h| h.0.as_str()).collect::<Vec<_>>(), ["md:concepts/배송-규칙.md"]);
        assert!(old.update(&id, "배송 규칙", &[], "\u{feff}배송은 3일.\n").unwrap());
        assert_eq!(found(&dir, "wrongword"), []);
        assert_eq!(found(&dir, "배송은").iter().map(|h| h.0.clone()).collect::<Vec<_>>(), [id]);
        // 짝을 확인한 뒤에 페이지에서 지운 줄은, 만든 직후에 지웠어도 항목에서 다시 찾아지지 않는다.
        let id = old.write("반품 규칙", &[], "반품은 7일.\nwrongtwo");
        compiled_page(&dir, "반품-규칙", "반품 규칙", &id, "반품은 7일.\nwrongtwo");
        assert_eq!(found(&dir, "wrongtwo").len(), 1);
        compiled_page(&dir, "반품-규칙", "반품 규칙", &id, "반품은 7일.");
        assert_eq!(found(&dir, "wrongtwo"), []);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 볼트 경로를 기본 폴더로(대소문자 · `..` 만 다르게) 적어도 노트는 한 번씩만 보인다.
    #[cfg(windows)]
    #[test]
    fn the_default_folder_written_another_way_is_not_read_twice() {
        let dir = scratch("same");
        assert!(run_tool("brain_write", &json!({ "title": "기본 노트", "body": "gammaword" }), &dir, None).0);
        let root = brain_dir(&dir);
        for written in [root.join("concepts").join(".."), std::path::PathBuf::from(root.to_string_lossy().to_uppercase())] {
            let (_, r, _) = run_tool("brain_query", &json!({ "query": "gammaword" }), &dir, Some(&settings_with_path(&written)));
            assert_eq!(r["hits"].as_array().unwrap().len(), 1, "{written:?}: {r}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-055: `secondBrain.path` 를 나중에 정해도 기본 폴더에 쓴 노트는 검색 · 읽기에 남는다.
    #[test]
    fn notes_in_the_default_folder_stay_readable_after_a_vault_path_is_set() {
        let dir = scratch("moved");
        assert!(run_tool("brain_write", &json!({ "title": "기본 노트", "body": "gammaword" }), &dir, None).0);
        let settings = settings_with_path(&dir.join("볼트"));
        assert!(run_tool("brain_write", &json!({ "title": "새 노트", "body": "deltaword" }), &dir, Some(&settings)).0);
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "gammaword deltaword" }), &dir, Some(&settings));
        let ids: Vec<&str> = r["hits"].as_array().unwrap().iter().filter_map(|h| h["id"].as_str()).collect();
        assert!(ids.contains(&"md-default:concepts/기본-노트.md") && ids.contains(&"md:concepts/새-노트.md"), "{r}");
        assert!(run_tool("brain_read", &json!({ "id": "md-default:concepts/기본-노트.md" }), &dir, Some(&settings)).0);
        assert_eq!(all_files(&dir.join("볼트")), ["새-노트.md"], "nothing is moved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 태그 하나를 함께 쓰는 노트 2000 장 — 예전 그래프는 분 단위로 걸렸다. 이웃은 결과마다 상한까지만 싣는다.
    #[test]
    fn a_search_over_2000_notes_with_one_tag_is_quick() {
        let dir = scratch("tagged");
        let notes = brain_dir(&dir).join("concepts");
        std::fs::create_dir_all(&notes).unwrap();
        for i in 0..2000 {
            std::fs::write(notes.join(format!("n{i:04}.md")), format!("---\ntags: [\"one\"]\n---\n\n# note {i}\n\nalpha {i}\n")).unwrap();
        }
        let _ = run_tool("brain_read", &json!({ "limit": 1 }), &dir, None);
        let started = std::time::Instant::now();
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "alpha" }), &dir, None);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(10), "{took:?}");
        assert_eq!(r["hits"][0]["links"].as_array().unwrap().len(), MAX_LINKS);
        assert_eq!(r["hits"][0]["moreLinks"], 2000 - 1 - MAX_LINKS);
        assert_eq!(r["graphNodes"], 2000);
        // 검색 · 읽기는 따로 돌려 중지가 듣게 한다.
        assert!(crate::tools::is_slow_readonly_tool("brain_query") && crate::tools::is_slow_readonly_tool("brain_read"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-121: 꺼져 있는데 노트가 있으면 데이터 폴더마다 한 번만 알린다(프로세스를 새로 켜도). 노트 내용은 싣지 않는다.
    #[test]
    fn saved_notes_with_second_brain_off_are_mentioned_once_per_data_folder() {
        let dir = scratch("off");
        let _root = crate::session::TestRootGuard::set(&dir.join("data"));
        let settings = crate::config::Settings::default();
        let ws = dir.join("ws");
        assert_eq!(off_notice(&ws, &settings), None);
        BrainVault::new(&ws).write("secret plan", &[], "zebracorn");
        let notice = off_notice(&ws, &settings).expect("told");
        assert!(notice.contains("secondBrain.enabled") && !notice.contains("zebracorn") && !notice.contains("secret plan"), "{notice}");
        // 알린 것은 파일에 남는다 — 같은 데이터 폴더의 다른 작업 폴더에도 다시 알리지 않는다.
        assert!(crate::storage::settings_root(&ws).join("notices.json").is_file());
        let other = dir.join("other");
        BrainVault::new(&other).write("t", &[], "b");
        assert_eq!(off_notice(&other, &settings), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// YAML 머리말의 값은 따옴표로 감싸고, 읽을 때 벗긴다.
    #[test]
    fn front_matter_values_are_quoted() {
        let tags: Vec<String> = ["#물류", "@me", "a: b", "- x", "C#", "say \"hi\""].map(String::from).to_vec();
        let text = note_markdown("제목: 둘", &tags, "본문");
        assert!(text.contains("tags: [\"#물류\", \"@me\", \"a: b\", \"- x\", \"C#\", \"say \\\"hi\\\"\"]"), "{text}");
        assert_eq!(split_markdown_frontmatter(&text).0, ["물류", "@me", "a: b", "- x", "C#", "say \"hi\""]);
    }

    /// 배선 검증 — 시맨틱 검색(brain_vec) 과 그래프가 실행 경로에서 동작한다.
    #[test]
    fn semantic_search_and_graph_are_wired() {
        let dir = std::env::temp_dir().join(format!("connect-brainv-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = BrainVault::new(&dir);
        let a = v.write("deploy", &["ops".into()], "rotate certificates");
        v.write("unrelated", &["ops".into()], "rotate the certificates quietly");
        v.write("nothing", &[], "completely different words here");
        let hits = v.semantic_search("rotate certificates", 3);
        assert_eq!(hits.len(), 2, "cosine search ranks the similar bodies");
        assert_eq!(hits[0].0, a, "the closer body ranks first");
        assert!(hits[0].1 > hits[1].1);
        // 공통 태그 그래프 — 두 노트가 연결된다.
        let g = v.graph();
        assert_eq!(g.node_count(), 2);
        assert_eq!(g.neighbors(&a).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_scores_title_higher() {
        let dir = std::env::temp_dir().join(format!("connect-brain2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = BrainVault::new(&dir);
        v.write("Rust engine design", &[], "uses tokio");
        v.write("Cooking notes", &[], "rusty spoon");
        let hits = v.query("rust engine", 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].1.title, "Rust engine design");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn brain_read_lists_newest_first_up_to_limit() {
        let dir = std::env::temp_dir().join(format!("connect-brain-recent-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        for title in ["old", "new"] {
            assert!(run_tool("brain_write", &json!({ "title": title, "body": "b" }), &dir, None).0);
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let (ok, r, _) = run_tool("brain_read", &json!({ "limit": 1 }), &dir, None);
        assert!(ok);
        assert_eq!(r["notes"].as_array().unwrap().len(), 1);
        assert_eq!(r["notes"][0]["title"], "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_tool_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-brain3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let (ok, r, _) = run_tool(
            "brain_write",
            &json!({ "title": "decision", "tags": ["plan"], "body": "use graph" }),
            &dir,
            None,
        );
        assert!(ok);
        let (ok2, r2, _) = run_tool("brain_query", &json!({ "query": "plan graph" }), &dir, None);
        assert!(ok2);
        assert!(r2["hits"].as_array().unwrap().len() >= 1);
        let (ok3, r3, _) = run_tool("brain_read", &json!({}), &dir, None);
        assert!(ok3);
        assert!(r3["notes"].as_array().unwrap().len() >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_across_loads() {
        let dir = std::env::temp_dir().join(format!("connect-brain4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        {
            let mut v = BrainVault::new(&dir);
            v.write("persist", &[], "x");
        }
        let v2 = BrainVault::load(&dir);
        assert_eq!(v2.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RD5-6 — 데스크톱 노트 브라우저가 만든 `.md` 노트(`vault.json` 에 없음)도 `brain_query` ·
    /// `brain_read` 에 나오고, 쓰기는 `vault.json` 에 `.md` 노트를 섞지 않는다.
    #[test]
    fn rd5_6_markdown_vault_notes_are_found_by_brain_query() {
        let dir = std::env::temp_dir().join(format!("connect-brain-md-{}", uuid::Uuid::new_v4()));
        let vault_dir = crate::storage::root(&dir).join("brain");
        std::fs::create_dir_all(vault_dir.join("deep").join("er")).unwrap();
        std::fs::write(
            vault_dir.join("deep").join("er").join("invoice.md"),
            "---\ntitle: ignored\ntags: [billing, \"#ops\"]\n---\n# Quarterly Invoice Rules\n\nzebracorn approvals need two signers.\n",
        )
        .unwrap();
        std::fs::write(vault_dir.join(".hidden.md"), "zebracorn hidden").unwrap();

        // 기본 위치(설정 없음) — `vault.json` 은 없고 `.md` 노트만 있어도 찾는다.
        let (ok, r, _) = run_tool("brain_query", &json!({ "query": "zebracorn" }), &dir, None);
        assert!(ok);
        let hits = r["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "점으로 시작하는 파일은 건너뛴다: {hits:?}");
        assert_eq!(hits[0]["title"], "Quarterly Invoice Rules");
        assert_eq!(hits[0]["tags"], json!(["billing", "ops"]), "머리말 태그를 읽는다");
        assert!(
            !hits[0]["excerpt"].as_str().unwrap().contains("title: ignored"),
            "머리말은 본문에서 뺀다"
        );
        let id = hits[0]["id"].as_str().unwrap().to_string();
        assert_eq!(id, "md:deep/er/invoice.md");

        // brain_read(id) 로 본문을 읽는다.
        let (ok, r, _) = run_tool("brain_read", &json!({ "id": id }), &dir, None);
        assert!(ok, "{r}");
        assert!(r["note"]["body"].as_str().unwrap().contains("two signers"));

        // 쓰기는 새 `.md` 한 장 — 있는 노트를 건드리지 않는다.
        let (ok, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "concept", "body": "saved by the model" }),
            &dir,
            None,
        );
        assert!(ok);
        let stored = std::fs::read_to_string(vault_dir.join("concepts").join("concept.md")).unwrap();
        assert!(stored.contains("saved by the model"));
        assert!(!vault_dir.join("vault.json").exists());
        // `load`(데스크톱 목록이 쓰는 형태)는 `.md` 노트를 싣지 않는다 — 중복 표시 방지.
        assert_eq!(BrainVault::load(&dir).len(), 0);

        // 노트를 고치면(크기 · 수정 시각 변경) 캐시가 갱신된다.
        std::fs::write(
            vault_dir.join("deep").join("er").join("invoice.md"),
            "# Quarterly Invoice Rules\n\nnarwhalbeam replaces the old wording entirely.\n",
        )
        .unwrap();
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "narwhalbeam" }), &dir, None);
        assert_eq!(r["hits"].as_array().unwrap().len(), 1);
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "zebracorn" }), &dir, None);
        assert!(r["hits"].as_array().unwrap().is_empty());

        // `secondBrain.path` 가 가리키는 다른 볼트도 같은 규칙으로 읽는다.
        let other = dir.join("my-obsidian");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("note.md"), "# Elsewhere\n\nquokkaloop lives here\n").unwrap();
        let settings = crate::config::Settings {
            raw: json!({ "secondBrain": { "path": other.to_string_lossy() } }),
            ..Default::default()
        };
        let (_, r, _) =
            run_tool("brain_query", &json!({ "query": "quokkaloop" }), &dir, Some(&settings));
        assert_eq!(r["hits"][0]["title"], "Elsewhere");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rd5_6_frontmatter_splitter_handles_list_tags_and_unclosed_blocks() {
        let (tags, body) = split_markdown_frontmatter("---\r\ntags:\r\n  - a\r\n  - \"b\"\r\nother: x\r\n---\r\nbody\r\n");
        assert_eq!(tags, vec!["a", "b"]);
        assert_eq!(body, "body\r\n");
        // 닫는 `---` 가 없으면 머리말이 아니다 — 본문 전체를 그대로 돌려준다.
        let (tags, body) = split_markdown_frontmatter("---\ntags: [x]\nno closing fence\n");
        assert!(tags.is_empty());
        assert!(body.starts_with("---"));
        let (tags, body) = split_markdown_frontmatter("\u{feff}plain");
        assert!(tags.is_empty());
        assert_eq!(body, "plain");
    }

    #[test]
    fn brain_query_supports_hybrid_vector_and_vectorless_modes() {
        let dir = std::env::temp_dir().join(format!("connect-brain-modes-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        run_tool(
            "brain_write",
            &json!({ "title": "DPAPI Vault", "tags": ["security", "windows"], "body": "Windows DPAPI encrypts local apiKey secrets safely." }),
            &dir,
            None,
        );
        run_tool(
            "brain_write",
            &json!({ "title": "WebView Theme", "tags": ["ui", "windows"], "body": "Dark and light themes synchronize contrast colors." }),
            &dir,
            None,
        );

        let (ok_h, res_h, _) = run_tool(
            "brain_query",
            &json!({ "query": "DPAPI encrypts secrets", "retrievalMode": "hybrid" }),
            &dir,
            None,
        );
        assert!(ok_h);
        assert_eq!(res_h["retrievalMode"], "hybrid");
        assert_eq!(res_h["hits"][0]["title"], "DPAPI Vault");
        assert!(res_h["hits"][0]["hybridScore"].as_f64().unwrap_or(0.0) > 0.0);

        let (ok_v, res_v, _) = run_tool(
            "brain_query",
            &json!({ "query": "contrast themes dark light", "retrievalMode": "vector" }),
            &dir,
            None,
        );
        assert!(ok_v);
        assert_eq!(res_v["retrievalMode"], "vector");
        assert_eq!(res_v["hits"][0]["title"], "WebView Theme");

        let (ok_k, res_k, _) = run_tool(
            "brain_query",
            &json!({ "query": "DPAPI", "retrievalMode": "vectorless" }),
            &dir,
            None,
        );
        assert!(ok_k);
        assert_eq!(res_k["retrievalMode"], "vectorless");
        assert_eq!(res_k["hits"][0]["title"], "DPAPI Vault");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_obsidian_config_setting_controls_dot_obsidian_creation() {
        let dir = std::env::temp_dir().join(format!("connect-brain-obs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s_off = crate::config::Settings::default();
        s_off.raw["secondBrain"]["obsidian"]["writeObsidianConfig"] = json!(false);
        let (ok1, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "OffNote", "body": "x" }),
            &dir,
            Some(&s_off),
        );
        assert!(ok1);
        assert!(!crate::storage::root(&dir).join("brain/.obsidian/app.json").exists());

        let mut s_on = crate::config::Settings::default();
        s_on.raw["secondBrain"]["obsidian"]["writeObsidianConfig"] = json!(true);
        let (ok2, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "OnNote", "body": "y" }),
            &dir,
            Some(&s_on),
        );
        assert!(ok2);
        assert!(crate::storage::root(&dir).join("brain/.obsidian/app.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

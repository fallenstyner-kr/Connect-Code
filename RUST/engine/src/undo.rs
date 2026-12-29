//! 되돌리기 · 실행 저널 — 원본 `src/engine/runtime` 의 undo/execution journal 핵심.
//!
//! 파일 쓰기 전후 스냅샷을 `.connect-code/undo.json` 에 기록하고,
//! 되감기(rewind)로 이전 상태로 복원한다.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// 한 체크포인트 — `id` + 파일별 before/after 스냅샷.
/// G-08 (p9) — 원본 `UndoCheckpoint` 의 상태·소유 필드 (plan_restore·중단 판정 배선).
/// 기존 undo.json 은 커밋된 기록만 담기 때문에 status 기본값은 committed.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Checkpoint {
    pub id: String,
    #[serde(default)]
    pub files: Vec<FileSnapshot>,
    #[serde(default)]
    pub createdAt: String,
    /// 원본 `UndoCheckpointStatus` — open/committed/undone/redone/discarded.
    #[serde(default = "default_cp_status")]
    pub status: String,
    #[serde(default)]
    pub session_id: String,
    /// 소유 프로세스 pid(없으면 옛 기록 — 중단 판정에서 제외).
    #[serde(default)]
    pub owner_pid: Option<u32>,
    #[serde(default)]
    pub owner_host: Option<String>,
    #[serde(default)]
    pub owner_instance: Option<String>,
    /// 커밋 실패로 소유 프로세스가 더는 끝내지 않음.
    #[serde(default)]
    pub abandoned: bool,
}

fn default_cp_status() -> String {
    "committed".to_string()
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct FileSnapshot {
    pub path: String,
    /// 쓰기 전 UTF-8 내용 — 비UTF-8 이면 `before_b64` 에 저장된다.
    #[serde(default)]
    pub before: Option<String>,
    /// 쓰기 후 UTF-8 내용.
    #[serde(default)]
    pub after: Option<String>,
    /// 비UTF-8(CP949 · UTF-16 · 바이너리) 원본 바이트 (base64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_b64: Option<String>,
    /// 비UTF-8 변경 후 바이트 (base64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_b64: Option<String>,
    /// 쓰기 전 파일이 실제로 존재했는지 (`false` 일 때만 Undo 시 새 파일 삭제).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_existed: Option<bool>,
    /// 쓰기 후 파일이 존재하는지.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_existed: Option<bool>,
    /// 512KB 초과~10MB 이하 스냅샷 바이트를 별도 blob 파일(.connect-code/undo-blobs/<sha>.bin)에 저장한 파일명 (`R-11`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_blob: Option<String>,
    /// 512KB 초과~10MB 이하 변경 후 blob 파일명 (`R-11`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_blob: Option<String>,
    /// 파일이 너무 크거나(>10MB) 읽기 실패해 스냅샷을 떠 둘 수 없었음 (절대 삭제하지 않는다).
    #[serde(default, skip_serializing_if = "is_false")]
    pub unreadable: bool,
    /// 스냅샷을 떠 둘 수 없었던 구체적 사유 (`R-11`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable_reason: Option<String>,
    /// 셸 명령이 실행되는 동안 바뀐 것으로 **관찰한** 파일 — 누가 바꿨는지는 알 수 없으므로
    /// 되돌리기 전에 현재 내용을 반드시 보관한다 (`N-03`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub shell: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

const BLOB_THRESHOLD_BYTES: usize = 512 * 1024;
const MAX_SNAPSHOT_BYTES: usize = 10 * 1024 * 1024;
const MAX_CHECKPOINTS_KEPT: usize = 30;
const MAX_UNDO_JSON_BYTES: usize = 10 * 1024 * 1024;
/// 체크포인트 하나가 `undo.json` 에 본문으로 담는 상한. 넘는 몫은 blob 으로 뺀다 — 큰 실행 하나가 위의
/// 상한을 다 차지해 예전 실행의 기록이 말없이 사라지지 않게 (49차 BUG-086).
const MAX_INLINE_STEP_BYTES: usize = 128 * 1024;
/// 작업 폴더 하나가 보관하는 blob 총량의 상한. 실행 하나는 그 절반까지다.
const MAX_BLOB_BYTES: u64 = 256 * 1024 * 1024;
/// 저장에서 방금 참조가 끊긴 blob 을 지우기 전 최소 나이 — 다른 프로세스가 같은 내용을 막 다시
/// 참조했을 수 있다(재사용 시 수정시각을 갱신한다).
const BLOB_GC_FRESH: Duration = Duration::from_secs(5);
/// 어느 기록에도 없던 blob 을 지우기 전 최소 나이.
const BLOB_GC_ORPHAN_AGE: Duration = Duration::from_secs(600);
/// 셸 되돌리기 백업(`.connect-code/undo-backup/<ts>/`) 보관 개수.
const MAX_SHELL_BACKUPS_KEPT: usize = 30;
/// 새로 생긴 파일로 볼 때 허용하는 파일시스템 시각 오차.
const BIRTH_SLACK: Duration = Duration::from_secs(2);

/// 셸 명령 변경 추적 한도 (`R-06` · `N-01`).
///
/// 한도를 넘으면 **일부만 추측하지 않고 그 명령의 추적을 통째로 뺀다** — 잘린 목록끼리 비교하면
/// 손대지 않은 파일이 "새로 생김"으로 보여 Undo 가 지워 버린다.
#[derive(Debug, Clone, Copy)]
pub struct BashTrackLimits {
    /// 목록(경로·크기·시각)을 수집하는 파일 수.
    pub list_files: usize,
    /// 실행 전 내용을 보관하는 파일 수.
    pub cache_files: usize,
    /// 실행 전 내용을 보관하는 총 바이트.
    pub cache_bytes: usize,
    /// 한 명령의 변경을 기록하는 파일 수.
    pub record_files: usize,
}

impl Default for BashTrackLimits {
    fn default() -> Self {
        BashTrackLimits {
            list_files: 100_000,
            cache_files: 3_000,
            cache_bytes: 32 * 1024 * 1024,
            record_files: 2_000,
        }
    }
}

impl FileSnapshot {
    /// 변경 후 쪽을 통째로 바꾼다. 읽지 못한 적이 있으면 그 표시는 남긴다.
    fn set_after(&mut self, side: SnapshotSideData) {
        self.after = side.text;
        self.after_b64 = side.b64;
        self.after_blob = side.blob;
        self.after_existed = side.existed;
        self.unreadable |= side.unreadable;
        if self.unreadable_reason.is_none() {
            self.unreadable_reason = side.reason;
        }
    }

    /// 변경 전 쪽을 통째로 바꾼다 — 되돌릴 자리를 사용자가 저장한 판으로 옮길 때.
    fn set_before(&mut self, side: SnapshotSideData) {
        self.before = side.text;
        self.before_b64 = side.b64;
        self.before_blob = side.blob;
        self.before_existed = side.existed;
        let after_lost = self.after_existed == Some(true) && self.after.is_none() && self.after_b64.is_none() && self.after_blob.is_none();
        self.unreadable = side.unreadable || after_lost;
        if side.reason.is_some() || !self.unreadable {
            self.unreadable_reason = side.reason;
        }
    }

    /// 다시 만들어지는 파일(캐시 · 빌드 산출물)인가. 셸에서 관찰한 것만 — 도구가 직접 쓴 파일은 아니다.
    pub fn is_disposable(&self) -> bool {
        let generated = in_skip_dir(&self.path)
            || Path::new(&self.path).extension().is_some_and(|e| e.eq_ignore_ascii_case("pyc") || e.eq_ignore_ascii_case("pyo"));
        self.shell && Path::new(&self.path).is_relative() && generated
    }

    pub fn had_before(&self) -> bool {
        self.before.is_some()
            || self.before_b64.is_some()
            || self.before_blob.is_some()
            || self.before_existed == Some(true)
            || self.unreadable
    }

    pub fn had_after(&self) -> bool {
        self.after.is_some()
            || self.after_b64.is_some()
            || self.after_blob.is_some()
            || self.after_existed == Some(true)
    }

    pub fn before_bytes(&self) -> Option<Vec<u8>> {
        if let Some(s) = &self.before {
            return Some(s.as_bytes().to_vec());
        }
        if let Some(b64) = &self.before_b64 {
            use base64::Engine;
            return base64::engine::general_purpose::STANDARD.decode(b64).ok();
        }
        None
    }

    pub fn after_bytes(&self) -> Option<Vec<u8>> {
        if let Some(s) = &self.after {
            return Some(s.as_bytes().to_vec());
        }
        if let Some(b64) = &self.after_b64 {
            use base64::Engine;
            return base64::engine::general_purpose::STANDARD.decode(b64).ok();
        }
        None
    }

    pub fn before_bytes_in(&self, workspace: &Path) -> Option<Vec<u8>> {
        if let Some(b) = self.before_bytes() {
            return Some(b);
        }
        if let Some(blob) = &self.before_blob {
            return read_blob_side(workspace, blob);
        }
        None
    }

    pub fn after_bytes_in(&self, workspace: &Path) -> Option<Vec<u8>> {
        if let Some(b) = self.after_bytes() {
            return Some(b);
        }
        if let Some(blob) = &self.after_blob {
            return read_blob_side(workspace, blob);
        }
        None
    }

    pub fn before_display(&self) -> String {
        if let Some(s) = &self.before {
            return s.clone();
        }
        if let Some(bytes) = self.before_bytes() {
            return crate::tools::decode_file_bytes(&bytes)
                .unwrap_or_else(|_| format!("[binary {} bytes]", bytes.len()));
        }
        String::new()
    }

    pub fn after_display(&self) -> String {
        if let Some(s) = &self.after {
            return s.clone();
        }
        if let Some(bytes) = self.after_bytes() {
            return crate::tools::decode_file_bytes(&bytes)
                .unwrap_or_else(|_| format!("[binary {} bytes]", bytes.len()));
        }
        String::new()
    }

    pub fn before_display_in(&self, workspace: &Path) -> String {
        if let Some(s) = &self.before {
            return s.clone();
        }
        if let Some(bytes) = self.before_bytes_in(workspace) {
            if bytes.len() > BLOB_THRESHOLD_BYTES {
                return format!("[large file {} bytes]", bytes.len());
            }
            return crate::tools::decode_file_bytes(&bytes)
                .unwrap_or_else(|_| format!("[binary {} bytes]", bytes.len()));
        }
        String::new()
    }

    pub fn after_display_in(&self, workspace: &Path) -> String {
        if let Some(s) = &self.after {
            return s.clone();
        }
        if let Some(bytes) = self.after_bytes_in(workspace) {
            if bytes.len() > BLOB_THRESHOLD_BYTES {
                return format!("[large file {} bytes]", bytes.len());
            }
            return crate::tools::decode_file_bytes(&bytes)
                .unwrap_or_else(|_| format!("[binary {} bytes]", bytes.len()));
        }
        String::new()
    }
}

#[derive(Clone)]
struct SnapshotSideData {
    text: Option<String>,
    b64: Option<String>,
    blob: Option<String>,
    existed: Option<bool>,
    unreadable: bool,
    reason: Option<String>,
}

impl SnapshotSideData {
    /// 파일이 없었다.
    fn absent() -> Self {
        SnapshotSideData {
            text: None,
            b64: None,
            blob: None,
            existed: Some(false),
            unreadable: false,
            reason: None,
        }
    }

    /// 파일은 있었지만 셸 실행 전 내용을 보관하지 않았다(크기 · 보관 한도).
    fn not_kept(len: u64) -> Self {
        SnapshotSideData {
            text: None,
            b64: None,
            blob: None,
            existed: Some(true),
            unreadable: true,
            reason: Some(crate::i18n::tr(&format!(
                "셸 실행 전 내용을 보관하지 않은 파일입니다(10MB 초과 또는 보관 한도 3,000개·32MB 밖, {len} bytes)."), &format!("The content before the shell command was not kept (over 10MB, or beyond the 3,000-file / 32MB limit; {len} bytes)."))),
        }
    }
}

fn blobs_dir(workspace: &Path) -> PathBuf {
    crate::storage::root(workspace).join("undo-blobs")
}

fn read_blob_side(workspace: &Path, name: &str) -> Option<Vec<u8>> {
    let clean = Path::new(name).file_name()?.to_string_lossy().into_owned();
    std::fs::read(blobs_dir(workspace).join(clean)).ok()
}

fn write_blob_side(workspace: &Path, bytes: &[u8]) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    let name = format!("{:x}.bin", h.finalize());
    let dir = blobs_dir(workspace);
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(&name);
    if path.is_file() {
        // 재사용 — 정리(GC)가 "방금 쓰인 것"으로 보게 수정시각을 갱신한다.
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
    } else {
        std::fs::write(&path, bytes).ok()?;
    }
    Some(name)
}

/// 체크포인트들이 참조하는 blob 파일 이름.
fn blob_refs<'a>(checkpoints: impl Iterator<Item = &'a Checkpoint>) -> HashSet<String> {
    checkpoints
        .flat_map(|c| c.files.iter())
        .flat_map(|f| [f.before_blob.clone(), f.after_blob.clone()])
        .flatten()
        .collect()
}

/// 참조가 끊긴 blob 을 지운다 (`N-06`). `dropped` 는 이번 저장으로 참조가 끊긴 것.
fn collect_orphan_blobs(workspace: &Path, referenced: &HashSet<String>, dropped: &HashSet<String>) {
    let Ok(rd) = std::fs::read_dir(blobs_dir(workspace)) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".bin") || referenced.contains(&name) {
            continue;
        }
        let age = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .unwrap_or_default();
        if age > BLOB_GC_ORPHAN_AGE || (dropped.contains(&name) && age > BLOB_GC_FRESH) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 크기가 Undo 상한을 넘은 쪽의 기록 — 내용은 남기지 않고 사유만 적는다.
fn oversize_side(len: u64) -> SnapshotSideData {
    let mb = len as f64 / (1024.0 * 1024.0);
    SnapshotSideData {
        text: None,
        b64: None,
        blob: None,
        existed: Some(true),
        unreadable: true,
        reason: Some(crate::i18n::tr(&format!("파일 크기({mb:.1}MB)가 Undo 상한(10MB)을 초과했습니다."), &format!("File size ({mb:.1}MB) exceeds the 10MB undo limit."))),
    }
}

/// 사용자가 앱에서 남긴 판 하나를 스냅샷의 한쪽으로.
fn user_side(workspace: &Path, version: crate::user_changes::Version) -> SnapshotSideData {
    use crate::user_changes::Version;
    match version {
        Version::Absent => SnapshotSideData::absent(),
        Version::Content(bytes) => encode_side_bytes_in(workspace, bytes),
        Version::NotKept(len) => SnapshotSideData {
            reason: Some(crate::i18n::tr(
                &format!("명령이 도는 동안 앱에서 직접 저장한 파일인데 내용을 보관하지 못했습니다({len} bytes). 지금 내용을 그대로 둡니다."),
                &format!("Saved in the app while the command ran, and too large to keep ({len} bytes); the current content stays."),
            )),
            ..SnapshotSideData::not_kept(len)
        },
        Version::Secret => SnapshotSideData {
            reason: Some(crate::i18n::tr(
                "명령이 도는 동안 앱에서 직접 저장한 비밀 파일(키 · .env)이라 내용을 보관하지 않았습니다. 지금 내용을 그대로 둡니다.",
                "A secret file (key or .env) you saved in the app while the command ran; its content is never kept, so the current content stays.",
            )),
            ..SnapshotSideData::not_kept(0)
        },
    }
}

/// 다시 만들어지는 파일을 두고 지나갔다는 안내.
fn generated_note(files: &[String]) -> String {
    let count = files.len();
    let files = sample_paths(files);
    crate::i18n::tr(
        &format!("다시 만들어지는 파일(캐시 · 빌드 산출물) {count}개는 그 뒤에 또 바뀌어 지금 내용 그대로 두었습니다: {files}."),
        &format!("Left {count} generated file(s) (cache or build output) as they are because they changed again: {files}."),
    )
}

/// 건너뛰기에서 쓰지 못해 기록에서 뺀 파일 안내.
fn skipped_note(files: &[String]) -> String {
    let files = sample_paths(files);
    crate::i18n::tr(
        &format!("되돌리지 못해 건너뛰고 되돌리기 기록에서 뺀 파일: {files}."),
        &format!("Skipped and dropped from the undo history (could not be restored): {files}."),
    )
}

/// 작업 폴더 기준 `/` 경로. 도구는 절대 경로를 줄 수도 있다.
fn workspace_rel(workspace: &Path, path: &str) -> String {
    let abs = crate::tools::resolve(workspace, path);
    let rel = abs.strip_prefix(workspace).unwrap_or_else(|_| Path::new(path));
    rel.to_string_lossy().replace('\\', "/")
}

/// 본문으로 담긴 한쪽의 크기.
fn inline_len(text: &Option<String>, b64: &Option<String>) -> usize {
    text.as_ref().map_or(0, String::len) + b64.as_ref().map_or(0, String::len)
}

/// 본문이 상한을 넘는 체크포인트는 큰 것부터 blob 으로 뺀다. blob 을 쓰지 못하면 본문에 둔다.
fn externalize_inline(workspace: &Path, cp: &mut Checkpoint) {
    let mut sides: Vec<(usize, usize, bool)> = cp
        .files
        .iter()
        .enumerate()
        .flat_map(|(i, f)| [(inline_len(&f.before, &f.before_b64), i, true), (inline_len(&f.after, &f.after_b64), i, false)])
        .collect();
    let mut inline: usize = sides.iter().map(|s| s.0).sum();
    if inline <= MAX_INLINE_STEP_BYTES {
        return;
    }
    sides.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (len, index, before) in sides {
        if inline <= MAX_INLINE_STEP_BYTES || len == 0 {
            break;
        }
        let f = &mut cp.files[index];
        let bytes = if before { f.before_bytes() } else { f.after_bytes() };
        let Some(name) = bytes.and_then(|b| write_blob_side(workspace, &b)) else {
            continue;
        };
        if before {
            (f.before, f.before_b64, f.before_blob) = (None, None, Some(name));
        } else {
            (f.after, f.after_b64, f.after_blob) = (None, None, Some(name));
        }
        inline -= len;
    }
}

fn blob_len(workspace: &Path, name: &str) -> u64 {
    std::fs::metadata(blobs_dir(workspace).join(name)).map(|m| m.len()).unwrap_or(0)
}

/// 읽기 전에 크기를 본다 — 상한을 넘는 파일을 통째로 RAM 에 올리지 않는다 (Y-08). 넘으면 `InvalidData`.
fn read_within_snapshot_cap(abs: &Path) -> std::io::Result<Vec<u8>> {
    let len = std::fs::metadata(abs)?.len();
    if len > MAX_SNAPSHOT_BYTES as u64 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "larger than the undo snapshot limit"));
    }
    std::fs::read(abs)
}

fn encode_side_bytes_in(workspace: &Path, bytes: Vec<u8>) -> SnapshotSideData {
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return oversize_side(bytes.len() as u64);
    }
    if bytes.len() > BLOB_THRESHOLD_BYTES {
        if let Some(blob) = write_blob_side(workspace, &bytes) {
            return SnapshotSideData {
                text: None,
                b64: None,
                blob: Some(blob),
                existed: Some(true),
                unreadable: false,
                reason: None,
            };
        }
        return SnapshotSideData {
            text: None,
            b64: None,
            blob: None,
            existed: Some(true),
            unreadable: true,
            reason: Some(crate::i18n::tr("대용량 Undo blob 저장에 실패했습니다.", "Could not store the large undo blob.")),
        };
    }
    match String::from_utf8(bytes) {
        Ok(s) => SnapshotSideData {
            text: Some(s),
            b64: None,
            blob: None,
            existed: Some(true),
            unreadable: false,
            reason: None,
        },
        Err(e) => {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(e.into_bytes());
            SnapshotSideData {
                text: None,
                b64: Some(b64),
                blob: None,
                existed: Some(true),
                unreadable: false,
                reason: None,
            }
        }
    }
}

/// 그 이름의 **파일**이 없는가 — 폴더가 그 자리를 차지했거나(`a` → `a/b`) 위 폴더가 파일이 된 것(`a/b` → `a`)도 없는 것이다.
fn no_file_at(abs: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match std::fs::symlink_metadata(abs) {
        Ok(meta) => meta.is_dir(),
        Err(e) => matches!(e.kind(), NotFound | NotADirectory),
    }
}

/// 파일을 되돌려 놓을 자리의 폴더를 치운다 — 안에 폴더만 있을 때만. 파일이 하나라도 있으면 아무것도 지우지 않는다.
fn clear_empty_folder(dir: &Path) -> std::io::Result<()> {
    fn only_folders(dir: &Path) -> std::io::Result<bool> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() || !only_folders(&entry.path())? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn remove(dir: &Path) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            remove(&entry?.path())?;
        }
        std::fs::remove_dir(dir)
    }
    if !only_folders(dir)? {
        return Err(std::io::ErrorKind::DirectoryNotEmpty.into());
    }
    remove(dir)
}

fn read_snapshot_side_in(abs: &Path, workspace: &Path) -> SnapshotSideData {
    if no_file_at(abs) {
        return SnapshotSideData::absent();
    }
    // Y-08: 상한을 넘는 파일은 읽지 않고 같은 사유로 기록한다.
    if let Ok(meta) = std::fs::metadata(abs) {
        if meta.len() > MAX_SNAPSHOT_BYTES as u64 {
            return oversize_side(meta.len());
        }
    }
    match std::fs::read(abs) {
        Ok(bytes) => encode_side_bytes_in(workspace, bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => SnapshotSideData::absent(),
        Err(e) => SnapshotSideData {
            text: None,
            b64: None,
            blob: None,
            existed: Some(true),
            unreadable: true,
            reason: Some(crate::i18n::tr(&format!("파일 읽기 실패: {e}"), &format!("Could not read the file: {e}"))),
        },
    }
}

/// bash 실행 전 작업공간 파일 상태 스냅샷 (`R-06`).
#[derive(Debug, Clone)]
struct PreFileState {
    len: u64,
    mtime_nanos: u128,
    bytes: Option<Vec<u8>>,
}

/// plan/02 §3 A.2: Git 저장소 고속 변경 추적용 실행 전 상태.
/// clean 상태였던 tracked 파일은 디스크에서 읽지 않고, 실행 후 바뀐 파일만 `git show HEAD:<rel>`로 복원한다.
#[derive(Debug, Clone)]
struct GitPreSnapshot {
    head_oid: String,
    dirty_paths: HashSet<String>,
    /// `dirty_paths` 중 `.gitignore` 대상 파일 — 변경 후보 한도에는 세지 않는다.
    ignored: HashSet<String>,
    /// 실행 전 git 인덱스에 적힌 작업트리 파일의 크기 — clean 파일의 원래 줄바꿈을 가리는 근거.
    index_sizes: std::collections::HashMap<String, u64>,
    /// 명령이 언급한 `.gitignore` 대상 폴더 — 그 안은 보관하지 않으므로 알려 준다.
    mentioned_ignored_dirs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspacePreSnapshot {
    files: std::collections::BTreeMap<String, PreFileState>,
    /// 목록이 한도 안에서 전부 수집됐는가. 아니면 생성·삭제를 추정하지 않는다.
    complete: bool,
    started: SystemTime,
    limits: BashTrackLimits,
    /// 열린 체크포인트에 이미 있던 파일의 실행 직전 지문 — 이 명령 중에 바뀐 것만 갱신한다.
    open_files: Vec<(String, Option<String>)>,
    /// 실행 전 파일 번호 → 경로([`crate::file_ids`]). 이름을 바꾼 파일을 밖에서 옮겨 온 것과 가른다. 모르면 `None`.
    ids: Option<std::collections::HashMap<crate::file_ids::FileId, String>>,
    /// 이 시각 뒤의 변경은 이 명령이 한 것이 아니다(중단 복구에서만 쓴다 — 명령은 그 전에 끝났다).
    cutoff: Option<SystemTime>,
    /// Git 저장소 고속 추적 경로로 캡처되었으면 `Some`.
    git_fast: Option<GitPreSnapshot>,
    /// 인코딩을 지정하지 않은 PowerShell 쓰기라면 그 명령(소문자) — 5.1 이 몰래 붙이는 BOM 을 걷어낼 후보.
    strip_added_bom: Option<String>,
    /// 명령이 파일에 덧붙인다 — 한 파일에 두 인코딩이 섞였는지 본다.
    appends: bool,
}

/// PowerShell 로 파일을 쓰는 명령인가 — 쓰기 cmdlet 이거나 **진짜** 리다이렉션(`>`, `>>`, `1>`)이 있다.
/// `2>&1` · `->` · `=>` · `>=` 같은 것은 파일을 쓰지 않는다.
fn is_powershell_file_write(lower: &str) -> bool {
    if ["set-content", "add-content", "out-file", "export-csv", "tee-object"].iter().any(|w| lower.contains(w)) {
        return true;
    }
    let mut rest = lower.to_string();
    for noise in ["2>&1", "1>&2", "*>&1", "*>&2", "2>$null", "1>$null", ">$null", "->", "=>", ">=", ">&"] {
        rest = rest.replace(noise, " ");
    }
    rest.contains('>')
}

/// PowerShell 5.1 이 인코딩 없이 파일을 쓰는 명령이면 그 명령(소문자)을 돌려준다(Windows 만).
fn writes_without_encoding(command: &str) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    (cfg!(windows)
        && is_powershell_file_write(&lower)
        && !["encoding", "bom", "utf-8-sig", "utf8"].iter().any(|w| lower.contains(w)))
    .then_some(lower)
}

/// 파일에 덧붙이는 명령인가. 스크립트 파일은 속을 보지 않고 그럴 수 있다고 본다.
fn appends_to_file(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    cfg!(windows)
        && ([">>", "append", "add-content", ".ps1", ".bat", ".cmd", ".sh"].iter().any(|word| lower.contains(word))
            || lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| matches!(word, "ac" | "tee")))
}

/// 새 파일의 BOM 이 도구를 깨뜨리는 형식 (`JSON.parse` · 셸 · 배치 파일 · YAML …). CSV · ps1 은 BOM 이 필요할 수 있어 뺀다.
pub(crate) fn bom_breaks_new_file(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    let ext = name.rsplit('.').next().unwrap_or("");
    matches!(
        ext,
        "json" | "jsonl" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "yml" | "yaml" | "toml" | "sh" | "env"
            | "gitignore" | "gitattributes" | "dockerfile" | "ini" | "cfg" | "conf" | "rs" | "go" | "java" | "bat" | "cmd"
    ) || name == "dockerfile"
}

/// 실행 중인 셸 명령의 실행 전 상태를 담는 파일 이름 머리말.
pub(crate) const INFLIGHT_PREFIX: &str = "bash-inflight-";
const INFLIGHT_MAGIC: &[u8] = b"CCINFL1\n";

#[derive(serde::Serialize, serde::Deserialize)]
struct InflightFile {
    path: String,
    len: u64,
    mtime_nanos: String,
    /// 내용을 보관했으면 그 길이 (머리말 뒤에 순서대로 이어 붙인다).
    kept: Option<usize>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct InflightHeader {
    checkpoint: String,
    pid: u32,
    started_ms: u64,
    cutoff_ms: u64,
    list_files: usize,
    cache_files: usize,
    cache_bytes: usize,
    record_files: usize,
    open_files: Vec<(String, Option<String>)>,
    files: Vec<InflightFile>,
}

fn epoch_ms(at: SystemTime) -> u64 {
    at.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn from_epoch_ms(ms: u64) -> SystemTime {
    std::time::UNIX_EPOCH + Duration::from_millis(ms)
}

fn encode_inflight(header: &InflightHeader, pre: &WorkspacePreSnapshot) -> std::io::Result<Vec<u8>> {
    let head = serde_json::to_vec(header)?;
    let mut out = Vec::from(INFLIGHT_MAGIC);
    out.extend((head.len() as u64).to_le_bytes());
    out.extend(head);
    for state in pre.files.values() {
        if let Some(bytes) = &state.bytes {
            out.extend(bytes);
        }
    }
    Ok(out)
}

fn write_inflight(path: &Path, header: &InflightHeader, pre: &WorkspacePreSnapshot) -> std::io::Result<()> {
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, encode_inflight(header, pre)?)?;
    std::fs::rename(&temp, path)
}

/// 셸 제한 시간을 실제로 늘렸을 때만 복구 기준 시각을 뒤로 옮긴다. `allowed` 는 시작부터 허용한 전체 시간.
/// 처음부터 넓게 잡으면 앱이 죽은 뒤 사용자가 고친 파일까지 명령의 변경으로 기록된다.
pub fn extend_bash_inflight(path: &Path, allowed: Duration) -> std::io::Result<()> {
    let raw = std::fs::read(path)?;
    let Some((mut header, pre)) = decode_inflight(&raw) else {
        return Ok(());
    };
    header.cutoff_ms = epoch_ms(from_epoch_ms(header.started_ms) + allowed + BIRTH_SLACK * 3);
    write_inflight(path, &header, &pre)
}

fn decode_inflight(raw: &[u8]) -> Option<(InflightHeader, WorkspacePreSnapshot)> {
    let rest = raw.strip_prefix(INFLIGHT_MAGIC)?;
    let size = u64::from_le_bytes(rest.get(..8)?.try_into().ok()?) as usize;
    let head = rest.get(8..8usize.checked_add(size)?)?;
    let header: InflightHeader = serde_json::from_slice(head).ok()?;
    let mut data = &rest[8 + size..];
    let mut files = std::collections::BTreeMap::new();
    for file in &header.files {
        let bytes = match file.kept {
            Some(n) => {
                let bytes = data.get(..n)?.to_vec();
                data = &data[n..];
                Some(bytes)
            }
            None => None,
        };
        files.insert(
            file.path.clone(),
            PreFileState { len: file.len, mtime_nanos: file.mtime_nanos.parse().ok()?, bytes },
        );
    }
    let pre = WorkspacePreSnapshot {
        files,
        complete: true,
        started: from_epoch_ms(header.started_ms),
        limits: BashTrackLimits {
            list_files: header.list_files,
            cache_files: header.cache_files,
            cache_bytes: header.cache_bytes,
            record_files: header.record_files,
        },
        open_files: header.open_files.clone(),
        ids: None,
        cutoff: Some(from_epoch_ms(header.cutoff_ms)),
        git_fast: None,
        strip_added_bom: None,
        appends: false,
    };
    Some((header, pre))
}

/// 바이트에 대체 문자(U+FFFD)가 있는가 — 글자를 잃은 채 저장됐다는 신호.
fn has_replacement_char(bytes: &[u8]) -> bool {
    bytes.windows(3).any(|w| w == [0xEF, 0xBF, 0xBD])
}

/// 셸 추적에서 빼는 폴더 (의존성 · 빌드 산출물 · 엔진 상태).
const BASH_SKIP_DIRS: &[&str] = &[
    ".git", ".connect-code", "node_modules", "target", ".venv", "dist", "__pycache__", "LOG",
];

/// 상위 폴더 가운데 [`BASH_SKIP_DIRS`] 가 있는가.
fn in_skip_dir(rel: &str) -> bool {
    Path::new(rel).parent().is_some_and(|dir| {
        dir.components()
            .any(|c| matches!(c, std::path::Component::Normal(name) if name.to_str().is_some_and(|n| BASH_SKIP_DIRS.contains(&n))))
    })
}

struct WalkEntry {
    rel: String,
    path: PathBuf,
    len: u64,
    mtime_nanos: u128,
}

/// 파일 여러 개를 읽는다 — 결과는 입력 순서 그대로. 읽지 못한 파일은 `None`.
fn read_many(paths: &[PathBuf]) -> Vec<Option<Vec<u8>>> {
    const THREADS: usize = 16;
    let chunk = paths.len().div_ceil(THREADS).max(1);
    std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|part| (part.len(), scope.spawn(move || part.iter().map(|p| std::fs::read(p).ok()).collect::<Vec<_>>())))
            .collect();
        workers
            .into_iter()
            .flat_map(|(len, worker)| worker.join().unwrap_or_else(|_| vec![None; len]))
            .collect()
    })
}

/// plan/02 §3 A.2: 명령이 `.git` 내부나 HEAD/인덱스를 직접 변이할 가능성이 있으면
/// Git 고속 경로 대신 기존 전체 스냅샷 폴백을 사용한다.
fn command_mutates_git_state(command: &str) -> bool {
    let lower = command.to_lowercase();
    if lower.contains(".git") {
        return true;
    }
    let mutating_subcmds = [
        "checkout", "switch", "reset", "rebase", "merge", "cherry-pick", "revert",
        "clean", "stash", "commit", "am", "apply", "restore", "rm", "mv", "pull",
        "fetch", "branch", "tag", "filter-", "gc", "worktree", "submodule", "add",
        "init", "clone",
    ];
    let tokens: Vec<&str> = lower
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '\'' | '"'))
        .filter(|s| !s.is_empty())
        .collect();
    for (idx, tok) in tokens.iter().enumerate() {
        let is_git = *tok == "git" || tok.ends_with("/git") || tok.ends_with("\\git") || *tok == "git.exe";
        if !is_git {
            continue;
        }
        // `git -C dir <subcmd>` 같은 옵션을 건너뛰고 실제 부명령 검사
        for next in tokens.iter().skip(idx + 1).take(6) {
            if next.starts_with('-') {
                continue;
            }
            if mutating_subcmds.iter().any(|m| *next == *m || next.starts_with(m)) {
                return true;
            }
            break;
        }
    }
    false
}

/// `git status --porcelain=v1 -z -uall` NUL 구분 출력을 `(rel_path, [x, y])` 목록으로 파싱한다.
pub fn parse_git_porcelain_z(raw: &[u8]) -> Vec<(String, [u8; 2])> {
    let mut out = Vec::new();
    let mut parts = raw.split(|&b| b == 0);
    while let Some(rec) = parts.next() {
        if rec.len() < 4 || rec[2] != b' ' {
            continue;
        }
        let xy = [rec[0], rec[1]];
        let path = String::from_utf8_lossy(&rec[3..]).replace('\\', "/");
        if !path.is_empty() {
            out.push((path, xy));
        }
        // Rename('R') / Copy('C') 레코드는 직후에 원본 경로가 NUL 구분자로 1개 더 온다.
        if matches!(xy[0], b'R' | b'C') || matches!(xy[1], b'R' | b'C') {
            let _ = parts.next();
        }
    }
    out
}

/// 작업공간이 독립 Git 저장소(최상위 루트 일치 + 유효 HEAD)이면 `(head_oid, dirty_entries)`를 반환한다.
fn git_fast_status(workspace: &Path) -> Option<(String, Vec<(String, [u8; 2])>)> {
    if !workspace.join(".git").exists() {
        return None;
    }
    let git = crate::safe_git::SafeGit::new(workspace);
    // 최상위 폴더와 HEAD 는 git 한 번으로 묻고, status 는 그와 동시에 돌린다 — 프로세스 시작이 느린
    // PC 에서는 이어 부르는 횟수가 그대로 대기 시간이었다 (43차 QA).
    let (info, status) = std::thread::scope(|scope| {
        // plan/11 N-4: 둘 다 시간 제한을 둔다 — 멈춘 git 이 모든 bash 호출 앞에서 끝없이 기다리게 하지 않는다.
        // 초과하면 `None` 이 되어 호출자는 기존 전체 순회 폴백을 쓴다.
        let info = scope.spawn(|| {
            crate::safe_git::output_within(
                git.command().args(["rev-parse", "--show-toplevel", "--verify", "HEAD"]),
                crate::safe_git::GIT_QUICK_TIMEOUT,
            )
        });
        let status = crate::safe_git::output_within(
            git.command().args(["status", "--porcelain=v1", "-z", "-uall", "--ignored=matching"]),
            crate::safe_git::GIT_HEAVY_TIMEOUT,
        );
        (info.join(), status)
    });
    let info = info.ok()?.ok()?;
    if !info.status.success() {
        return None;
    }
    let info = String::from_utf8_lossy(&info.stdout).into_owned();
    let mut lines = info.lines().map(str::trim);
    let top_str = lines.next()?.to_string();
    let head_oid = lines.next()?.to_string();
    let canon_ws = std::fs::canonicalize(workspace).ok()?;
    let canon_top = std::fs::canonicalize(Path::new(&top_str)).ok()?;
    if canon_ws != canon_top {
        return None;
    }
    if head_oid.is_empty() {
        return None;
    }
    let st_out = status.ok()?;
    if !st_out.status.success() {
        return None;
    }
    Some((head_oid, parse_git_porcelain_z(&st_out.stdout)))
}

/// 실행 전 작업트리에 있던 바이트를 HEAD 에서 만든다. `.1` 이 거짓이면 줄바꿈이 원본과 다를 수 있다.
///
/// blob 은 저장소 형식(autocrlf 에서는 LF)이라 그대로 쓰면 CRLF 파일이 LF 로 바뀐다. 실행 전 크기와
/// 맞는 형태(blob 그대로 · 체크아웃 필터 결과 · CRLF)를 고른다.
fn git_head_worktree_bytes(
    git: &crate::safe_git::SafeGit,
    rel: &str,
    pre_size: Option<u64>,
    blob: Option<Vec<u8>>,
) -> Option<(Vec<u8>, bool)> {
    let cat = |mode: &[&str]| {
        let out = crate::safe_git::output_within(
            git.command().arg("cat-file").args(mode).arg(format!("HEAD:{rel}")),
            crate::safe_git::GIT_QUICK_TIMEOUT,
        )
        .ok()?;
        out.status.success().then_some(out.stdout)
    };
    let fits = |b: &[u8]| pre_size == Some(b.len() as u64);
    let blob = blob.or_else(|| cat(&["blob"]))?;
    let (bytes, exact) = if fits(&blob) {
        (blob, true)
    } else {
        let checked_out = cat(&["--filters"]).unwrap_or_else(|| blob.clone());
        if pre_size.is_none() || fits(&checked_out) {
            (checked_out, true)
        } else {
            let mut crlf = Vec::with_capacity(blob.len() + blob.len() / 16);
            let mut previous = 0u8;
            for &b in &blob {
                if b == b'\n' && previous != b'\r' {
                    crlf.push(b'\r');
                }
                crlf.push(b);
                previous = b;
            }
            if !blob.contains(&0) && fits(&crlf) {
                (crlf, true)
            } else {
                (checked_out, false)
            }
        }
    };
    (bytes.len() <= MAX_SNAPSHOT_BYTES).then_some((bytes, exact))
}

/// HEAD 의 blob 여러 개를 git 한 번으로 읽는다 — 파일마다 git 을 띄우면 40개에 1분 가까이 걸렸다(35차 BUG-015).
fn git_head_blobs(git: &crate::safe_git::SafeGit, rels: &[&String]) -> std::collections::HashMap<String, Vec<u8>> {
    use std::io::{BufRead, Read, Write};
    let mut found = std::collections::HashMap::new();
    if rels.is_empty() {
        return found;
    }
    let Ok(mut child) = git
        .command()
        .args(["cat-file", "--batch"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return found;
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return found;
    };
    // plan/11 N-4: 멈춘 `cat-file` 이 읽기 루프를 영원히 붙잡지 않게 감시 스레드가 제한 시간 뒤에 끝낸다.
    // 끝나면 읽기가 EOF 를 만나 `complete=false` 로 빠져나오고, 모자란 blob 은 호출자의 기존 폴백이 채운다.
    let child_id = child.id();
    let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let finished = finished.clone();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + crate::safe_git::GIT_HEAVY_TIMEOUT;
            while std::time::Instant::now() < deadline {
                if finished.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            if !finished.load(std::sync::atomic::Ordering::SeqCst) {
                crate::tools::kill_process_tree(child_id);
            }
        });
    }
    // 요청은 다른 스레드에서 쓴다 — 응답이 파이프를 채워도 서로 기다리지 않게.
    let names: Vec<String> = rels.iter().map(|r| format!("HEAD:{r}
")).collect();
    let writer = std::thread::spawn(move || {
        for line in names {
            if stdin.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
    });
    let mut reader = std::io::BufReader::new(stdout);
    let mut complete = true;
    for rel in rels {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            complete = false;
            break;
        }
        let parts: Vec<&str> = header.split_whitespace().collect();
        if parts.len() == 3 && parts[1] == "blob" {
            let Ok(size) = parts[2].parse::<usize>() else {
                complete = false;
                break;
            };
            // 내용 + 끝 개행. 상한을 넘는 것은 메모리에 올리지 않고 흘려 버린다.
            if size > MAX_SNAPSHOT_BYTES {
                let skipped = std::io::copy(&mut reader.by_ref().take(size as u64 + 1), &mut std::io::sink()).unwrap_or(0);
                if skipped != size as u64 + 1 {
                    complete = false;
                    break;
                }
                continue;
            }
            let mut body = vec![0u8; size];
            if reader.read_exact(&mut body).is_err() {
                complete = false;
                break;
            }
            let mut nl = [0u8; 1];
            let _ = reader.read_exact(&mut nl);
            found.insert((*rel).clone(), body);
        }
    }
    // 읽기 쪽을 먼저 닫아야 자식이 끝나고 쓰는 스레드가 풀린다 — 중간에 멈췄으면 자식도 끝낸다.
    drop(reader);
    if !complete {
        let _ = child.kill();
    }
    let _ = writer.join();
    let _ = child.wait();
    finished.store(true, std::sync::atomic::Ordering::SeqCst);
    found
}

/// `.git/index` (v2~v4) 에서 경로별 작업트리 파일 크기를 읽는다. 해석할 수 없으면 읽은 만큼만 돌려준다.
fn read_git_index_sizes(workspace: &Path) -> std::collections::HashMap<String, u64> {
    let mut sizes = std::collections::HashMap::new();
    let dot_git = workspace.join(".git");
    let git_dir = if dot_git.is_file() {
        let Some(link) = std::fs::read_to_string(&dot_git).ok() else { return sizes };
        let Some(target) = link.trim().strip_prefix("gitdir:") else { return sizes };
        workspace.join(target.trim())
    } else {
        dot_git
    };
    let Ok(raw) = std::fs::read(git_dir.join("index")) else { return sizes };
    let be32 = |at: usize| raw.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if raw.get(..4) != Some(b"DIRC".as_slice()) {
        return sizes;
    }
    let (Some(version), Some(count)) = (be32(4), be32(8)) else { return sizes };
    let mut at = 12usize;
    let mut previous: Vec<u8> = Vec::new();
    for _ in 0..count {
        let entry = at;
        let Some(size) = be32(entry + 36) else { break };
        let Some(flags) = raw.get(entry + 60..entry + 62) else { break };
        let mut name_at = entry + 62;
        if version >= 3 && flags[0] & 0x40 != 0 {
            name_at += 2;
        }
        let mut path = Vec::new();
        if version == 4 {
            let Some(&first) = raw.get(name_at) else { break };
            let mut byte = first;
            let mut strip = (byte & 0x7f) as usize;
            name_at += 1;
            while byte & 0x80 != 0 {
                let Some(&next) = raw.get(name_at) else { return sizes };
                byte = next;
                strip = ((strip + 1) << 7) | (byte & 0x7f) as usize;
                name_at += 1;
            }
            path.extend_from_slice(&previous[..previous.len().saturating_sub(strip)]);
        }
        let Some(rest) = raw.get(name_at..) else { break };
        let Some(len) = rest.iter().position(|&b| b == 0) else { break };
        path.extend_from_slice(&rest[..len]);
        at = if version == 4 {
            name_at + len + 1
        } else {
            entry + ((name_at - entry + len + 8) / 8) * 8
        };
        sizes.insert(String::from_utf8_lossy(&path).into_owned(), u64::from(size));
        previous = path;
    }
    sizes
}

/// `.gitignore` 로 걸러진 **파일**(`.env` 등)을 목록에 더한다 — 걸러진 폴더 안은 들어가지 않는다.
fn append_ignored_files(root: &Path, entries: &mut Vec<WalkEntry>, limit: usize) {
    let has_rules = root.join(".git").join("info").join("exclude").is_file()
        || entries.iter().any(|e| e.rel == ".gitignore" || e.rel.ends_with("/.gitignore"));
    if !has_rules {
        return;
    }
    let listed: HashSet<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
    let mut dirs: std::collections::BTreeSet<PathBuf> =
        entries.iter().filter_map(|e| e.path.parent().map(Path::to_path_buf)).collect();
    dirs.insert(root.to_path_buf());
    let mut extra = Vec::new();
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            if extra.len() >= limit {
                break;
            }
            let path = item.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.is_file() || crate::tools::is_symlink_or_junction(&path) {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if listed.contains(rel.as_str()) {
                continue;
            }
            let mtime_nanos = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            extra.push(WalkEntry { rel, path, len: meta.len(), mtime_nanos });
        }
    }
    entries.append(&mut extra);
}

/// 작업공간 파일 목록. `limit` 을 넘으면 `false` — 호출자는 그 목록으로 아무것도 추정하지 않는다.
///
/// plan/02 §A.3(2026-12-06): `ignore::WalkBuilder::build_parallel()` 병렬 순회로 대형 비-Git
/// 워크스페이스에서도 `BASH_SKIP_DIRS` + `.gitignore` 가지치기를 유지하면서 순회 속도를 높인다.
fn walk_workspace_for_bash(root: &Path, limit: usize, out: &mut Vec<WalkEntry>) -> bool {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2);
    let root_owned = root.to_path_buf();
    let count = AtomicUsize::new(0);
    let overflow = AtomicBool::new(false);
    let collected: Mutex<Vec<WalkEntry>> = Mutex::new(Vec::new());

    let walker = ignore::WalkBuilder::new(root)
        .threads(threads)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false) // .git 없이 .gitignore 만 있어도(예: 아직 초기화 전인 작업공간) 적용한다.
        .follow_links(false)
        .filter_entry(|e| e.depth() == 0 || !BASH_SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()))
        .build_parallel();

    walker.run(|| {
        let root_ref = &root_owned;
        let count_ref = &count;
        let overflow_ref = &overflow;
        let collected_ref = &collected;
        Box::new(move |result| {
            if overflow_ref.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = result else {
                return ignore::WalkState::Continue;
            };
            if entry.depth() == 0 {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            if entry.path_is_symlink() || crate::tools::is_symlink_or_junction(path) {
                return ignore::WalkState::Continue;
            }
            let Some(ft) = entry.file_type() else {
                return ignore::WalkState::Continue;
            };
            if !ft.is_file() {
                return ignore::WalkState::Continue;
            }
            if count_ref.fetch_add(1, Ordering::Relaxed) >= limit {
                overflow_ref.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            let Ok(meta) = entry.metadata() else {
                return ignore::WalkState::Continue;
            };
            let mtime_nanos = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            if let Ok(rel) = path.strip_prefix(root_ref) {
                if let Ok(mut guard) = collected_ref.lock() {
                    guard.push(WalkEntry {
                        rel: rel.to_string_lossy().replace('\\', "/"),
                        path: path.to_path_buf(),
                        len: meta.len(),
                        mtime_nanos,
                    });
                }
            }
            ignore::WalkState::Continue
        })
    });

    if overflow.load(Ordering::Relaxed) {
        return false;
    }
    if let Ok(mut guard) = collected.lock() {
        out.append(&mut *guard);
    }
    true
}

/// 명령문이 이 파일(또는 그 상위 폴더)을 이름으로 언급하는가 — 내용 보관 우선순위.
fn command_mentions(command_lower: &str, rel: &str) -> bool {
    rel.to_lowercase()
        .split('/')
        .any(|part| part.len() >= 3 && command_lower.contains(part))
}

fn damaged_notice(files: &[String]) -> String {
    let files = sample_paths(files);
    crate::i18n::tr(
        &format!("인코딩 손상 의심: 이 셸 명령이 {files}에 깨진 글자(U+FFFD)를 남겼습니다. 원래 내용은 Undo 로 되돌릴 수 있습니다."),
        &format!("Possible encoding damage: this shell command left broken characters (U+FFFD) in {files}. Undo can bring the original content back."),
    )
}

/// 이 파일이 `since` 이후에 **새로 만들어졌는가**. 옮겨 온 파일은 만든 시각이 옛날이다.
/// 만든 시각을 알 수 없는 파일시스템에서는 새 파일로 본다.
fn born_after(path: &Path, since: SystemTime) -> bool {
    match std::fs::metadata(path).and_then(|m| m.created()) {
        Ok(created) => created + BIRTH_SLACK >= since,
        Err(_) => true,
    }
}

/// 오래된 셸 되돌리기 백업을 지운다 (폴더 이름이 `<epoch>-…` 라 이름순이 시간순).
fn prune_shell_backups(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let excess = dirs.len().saturating_sub(MAX_SHELL_BACKUPS_KEPT);
    for old in dirs.into_iter().take(excess) {
        let _ = std::fs::remove_dir_all(old);
    }
}

/// 강제 되돌리기 백업 파일의 상대 경로 (`M-1`). 드라이브(`C:`)·루트·`..` 는 버려 백업이 백업 폴더
/// 밖으로 나가지 않게 하고(`Path::join` 은 절대 경로를 받으면 앞 경로를 통째로 대체한다), 작업공간
/// 밖의 절대 경로는 같은 이름의 상대 경로와 겹치지 않게 경로 해시 폴더 아래로 보낸다.
fn conflict_backup_rel(path: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let p = Path::new(path);
    let safe: PathBuf = p
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .collect();
    let plain = p
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if plain && !safe.as_os_str().is_empty() {
        return safe;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    let name = if safe.as_os_str().is_empty() { PathBuf::from("file") } else { safe };
    PathBuf::from("_outside")
        .join(format!("{:08x}", h.finish() as u32))
        .join(name)
}

fn sample_paths(paths: &[String]) -> String {
    let mut s = paths.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if paths.len() > 5 {
        let more = paths.len() - 5;
        s.push_str(&crate::i18n::tr(&format!(" 외 {more}개"), &format!(" and {more} more")));
    }
    s
}

/// 복원에 실패한 파일 안내.
fn restore_failed_note(failed: &[String]) -> String {
    let files = sample_paths(failed);
    crate::i18n::tr(
        &format!("복원하지 못한 파일(다른 프로그램이 열어 두었거나 읽기 전용일 수 있습니다): {files}."),
        &format!("Could not restore these files (they may be open in another program or read-only): {files}."),
    )
}

/// 지금 내용을 보관하지 못해 건드리지 않은 파일 안내 (T9).
fn unbacked_note(files: &[String]) -> String {
    let files = sample_paths(files);
    crate::i18n::tr(
        &format!("지금 내용을 보관하지 못해 그대로 둔 파일(파일을 읽지 못했거나 데이터 폴더에 쓸 수 없습니다): {files}."),
        &format!("Left unchanged because the current content could not be backed up (the file cannot be read, or the data folder cannot be written): {files}."),
    )
}

/// 하나도 복원하지 못했을 때의 결과 — 체크포인트를 옮기지 않았다. `note` 가 파일과 까닭을 말한다.
fn restore_failed_error(checkpoint_id: &str, note: &str) -> Value {
    let hint = crate::i18n::tr(
        "아무것도 바꾸지 않았습니다. 잠금 · 읽기 전용 · 디스크 여유 공간을 확인하고 다시 실행하세요.",
        "Nothing was changed. Check for a lock, the read-only flag or a full disk, then try again.",
    );
    json!({
        "ok": false,
        "blocked": true,
        "restoreFailed": true,
        "reason": format!("{note} {hint}"),
        "checkpointId": checkpoint_id,
        "conflictedFiles": [],
    })
}

/// 원래 되돌리지 않는 파일 안내.
fn left_outside_note(files: &[String]) -> String {
    let files = sample_paths(files);
    crate::i18n::tr(
        &format!("작업 폴더 밖이거나 링크라서 그대로 둔 파일: {files}"),
        &format!("Left unchanged (outside the work folder or a link): {files}"),
    )
}

/// 일부 파일만 성공했을 때 넘길 몫 — `failed` 를 뺀 파일만 담은 새 체크포인트. 실패한 파일은 원래 id 의
/// 체크포인트에 남긴다. 통째로 넘기면 다음 Undo/Redo 가 다른 실행을 건드린다 (T1).
fn split_done(cp: &Checkpoint, failed: &[String], status: crate::p19_undo::UndoStatus) -> Checkpoint {
    let mut done = cp.clone();
    done.id = format!("{}-partial-{}-{}", cp.id, now(), &uuid::Uuid::new_v4().simple().to_string()[..6]);
    done.files.retain(|f| !failed.contains(&f.path));
    done.status = status.as_str().to_string();
    done
}

/// 되돌리기 관리자 — 체크포인트를 갖고 되감는다.
pub struct UndoManager {
    checkpoints: Vec<Checkpoint>,
    /// 되감은 체크포인트 — `/redo` 로 되살린다.
    redo_stack: Vec<Checkpoint>,
    /// 이 인스턴스에서 명시적으로 버리거나 건너뛴 체크포인트 id (병합 저장 시 재유입 방지).
    removed_ids: std::collections::HashSet<String>,
    workspace: PathBuf,
    /// 셸 추적에서 사용자에게 알려야 할 것(추적 제외 · 삭제하지 않는 파일).
    notices: Vec<String>,
    /// 직전 되돌리기가 셸에서 관찰한 변경을 되돌렸을 때의 안내(백업 위치).
    undo_notice: Option<String>,
    /// 직전 실행이 변경 없이 중지되었음을 기록 — 다음 Undo 가 엉뚱한 이전 체크포인트를 지우지 않도록 막는다 (`BUG-001`).
    last_aborted_note: Option<String>,
    /// 이번 `load` 에서 중단된 실행의 변경을 되살렸는가.
    recovered_interrupted: bool,
    /// plan/02 §3 A.3: 마지막 `save()` 이후 메모리 상 체크포인트/스택이 변했는지 여부.
    dirty: bool,
    /// 마지막 셸 명령이 바꾼 것으로 기록한 파일.
    last_shell_changes: Vec<String>,
    /// 지금 단계(도구 호출 · 셸 명령) 전의 기록과 그때 디스크 지문 — 단계가 파일을 바꾸지 않았으면 되돌려 놓는다.
    step_prior: Vec<(FileSnapshot, Option<String>)>,
    /// 파일(작업 폴더 기준 경로)의 after 를 마지막으로 잰 시각(ms). 그 뒤의 앱 저장만 사용자가 덮은 것으로 본다.
    after_at: std::collections::HashMap<String, u64>,
    /// 직전 되돌리기가 다시 만들어지는 파일뿐인 기록을 걷어내고 거기서 멈췄는가.
    set_aside_only: bool,
    /// blob 총량 상한 (시험에서 줄인다).
    blob_cap: u64,
    /// 이 인스턴스가 마지막으로 저장한 것 — 바뀐 것이 없으면 다시 쓰지 않고, 파일이 그대로면 다시 읽지 않는다.
    saved: std::sync::Mutex<Option<SavedUndo>>,
}

/// 마지막 저장의 지문.
struct SavedUndo {
    path: PathBuf,
    /// 쓴 직후 파일의 (수정 시각, 크기). 다르면 다른 프로세스가 쓴 것이다.
    stamp: crate::storage::FileStamp,
    /// 저장한 메모리 상태의 지문.
    digest: (u64, u64),
    /// 다른 프로세스의 체크포인트를 합쳐 썼는가 — 그러면 다음 저장도 파일에서 그것을 읽어 와야 한다.
    merged_others: bool,
    /// 그 파일이 가리키던 blob 과, 그중 열린 체크포인트의 것.
    refs: HashSet<String>,
    open_refs: HashSet<String>,
    /// 상한에 걸려 그 파일에 들어가지 못한 우리 체크포인트의 id.
    left_out: HashSet<String>,
}

/// `undo.json` 을 `Value` 를 거치지 않고 바로 읽는 모양. 어느 칸이든 어긋나면 호출자가 느슨한 옛 경로로 읽는다.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct UndoDocOwned {
    checkpoints: Option<Vec<Checkpoint>>,
    redo: Option<Vec<Checkpoint>>,
    #[serde(rename = "lastAbortedNote")]
    last_aborted_note: Option<String>,
}

/// `undo.json` 에 쓰는 모양 — 스냅샷 본문을 복사하지 않고 빌려서 쓴다.
#[derive(serde::Serialize)]
struct UndoDocRef<'a> {
    checkpoints: &'a [&'a Checkpoint],
    redo: &'a [&'a Checkpoint],
    #[serde(rename = "lastAbortedNote", skip_serializing_if = "Option::is_none")]
    last_aborted_note: Option<&'a str>,
}

/// 쓰지 않고 지문과 길이만 재는 기록기.
#[derive(Default)]
struct DigestWriter {
    hasher: std::collections::hash_map::DefaultHasher,
    len: u64,
}

impl std::io::Write for DigestWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::hash::Hasher::write(&mut self.hasher, buf);
        self.len += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 직렬화한 내용의 (해시, 바이트 수).
fn json_digest(value: &impl serde::Serialize) -> std::io::Result<(u64, u64)> {
    let mut w = DigestWriter::default();
    serde_json::to_writer(&mut w, value)?;
    Ok((std::hash::Hasher::finish(&w.hasher), w.len))
}

/// 뒤에서부터 최대 `max` 개.
fn newest<T>(items: &[T], max: usize) -> &[T] {
    &items[items.len().saturating_sub(max)..]
}

/// 디스크의 (체크포인트, redo). 읽을 수 없는 칸은 빈 목록.
fn read_undo_lists(path: &Path) -> (Vec<Checkpoint>, Vec<Checkpoint>) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Default::default();
    };
    let raw = raw.trim_start_matches('\u{feff}');
    if let Ok(doc) = serde_json::from_str::<UndoDocOwned>(raw) {
        return (doc.checkpoints.unwrap_or_default(), doc.redo.unwrap_or_default());
    }
    let mut v = serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
    let mut take = |key: &str| v.get_mut(key).and_then(|x| serde_json::from_value(x.take()).ok()).unwrap_or_default();
    (take("checkpoints"), take("redo"))
}

impl UndoManager {
    pub fn new(workspace: &Path) -> Self {
        UndoManager {
            checkpoints: Vec::new(),
            last_shell_changes: Vec::new(),
            step_prior: Vec::new(),
            after_at: std::collections::HashMap::new(),
            set_aside_only: false,
            blob_cap: MAX_BLOB_BYTES,
            redo_stack: Vec::new(),
            removed_ids: std::collections::HashSet::new(),
            workspace: workspace.to_path_buf(),
            notices: Vec::new(),
            undo_notice: None,
            last_aborted_note: None,
            recovered_interrupted: false,
            dirty: false,
            saved: std::sync::Mutex::new(None),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// plan/02 §3 A.3: 마지막 저장 이후 변경이 있을 때만 `undo.json` 을 디스크에 기록한다.
    pub fn save_if_dirty(&mut self, workspace: &Path) -> std::io::Result<bool> {
        if !self.dirty {
            return Ok(false);
        }
        self.save(workspace)?;
        self.dirty = false;
        Ok(true)
    }

    pub fn mark_aborted_without_changes(&mut self, note: &str) {
        self.last_aborted_note = Some(note.to_string());
    }

    pub fn clear_aborted_note(&mut self) {
        self.last_aborted_note = None;
    }

    /// 중단된 실행의 보호 안내가 남아 있는가 — 다음 `rewind_last` 는 되돌리지 않고 그것부터 알린다.
    pub fn has_aborted_note(&self) -> bool {
        self.last_aborted_note.is_some()
    }

    /// 다음 Undo 가 되돌릴 체크포인트.
    pub fn next_undo(&self) -> Option<&Checkpoint> {
        self.select_target("undo", None)
    }

    /// 중지된 실행의 열린 체크포인트에 바뀐 파일이 없으면 Undo 보호를 건다.
    pub fn mark_aborted_if_unchanged(&mut self, note: &str) {
        let Some(open) = self.open_checkpoint() else {
            return;
        };
        let ws = &self.workspace;
        let unchanged = open.files.iter().all(|f| {
            !f.unreadable
                && f.before_existed == f.after_existed
                && f.before_bytes_in(ws) == f.after_bytes_in(ws)
        });
        if unchanged {
            self.mark_aborted_without_changes(note);
        }
    }

    /// 호스트가 엔진을 강제로 끝낸 뒤 부른다. 중단된 명령의 변경이 복구됐으면 보호하지 않는다
    /// (마지막 체크포인트가 곧 그 중단된 실행이다).
    pub fn mark_aborted_on_disk(workspace: &Path, note: &str) {
        let mut um = Self::load(workspace);
        if um.recovered_interrupted {
            return;
        }
        um.mark_aborted_without_changes(note);
        let _ = um.save(workspace);
    }

    /// 직전 되돌리기가 다시 만들어지는 파일뿐인 기록만 걷어내고 멈췄는가(1회).
    pub fn take_set_aside_only(&mut self) -> bool {
        std::mem::take(&mut self.set_aside_only)
    }

    /// 셸 추적 안내를 꺼낸다(1회).
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    /// 직전 되돌리기의 셸 변경 안내를 꺼낸다(1회).
    pub fn take_undo_notice(&mut self) -> Option<String> {
        self.undo_notice.take()
    }

    /// SEC-C01: 신뢰되지 않은 `.connect-code/undo.json` 이 작업공간 밖 임의 파일을 읽거나 덮어쓰기/삭제하지
    /// 못하도록 모든 undo 읽기/쓰기/삭제 대상에 작업공간 경계와 심볼릭 링크 차단을 강제한다.
    fn is_safe_undo_target(workspace: &Path, abs: &Path) -> bool {
        crate::workspace_guard::is_within_workspace(workspace, abs)
            && !crate::tools::is_symlink_or_junction(abs)
    }

    /// 방금 이 프로세스가 읽은 작업 폴더 밖 파일의 상태를 증명 목록에 적는다. 안의 파일은 적지 않는다.
    fn prove_outside(&self, path: &str, side: &SnapshotSideData) {
        let abs = crate::tools::resolve(&self.workspace, path);
        if side.unreadable || crate::workspace_guard::is_within_workspace(&self.workspace, &abs) {
            return;
        }
        let bytes = match side.existed {
            Some(false) => None,
            _ => std::fs::read(&abs).ok(),
        };
        let proof = outside_proof(&abs, side.existed, bytes.as_deref());
        let mut proofs = read_outside_proofs(&self.workspace);
        if proofs.contains(&proof) {
            return;
        }
        proofs.push(proof);
        if proofs.len() > MAX_OUTSIDE_PROOFS {
            proofs.drain(..proofs.len() - MAX_OUTSIDE_PROOFS);
        }
        let ledger = outside_ledger_path(&self.workspace);
        if let Some(dir) = ledger.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = crate::storage::atomic_write(&ledger, serde_json::to_string(&proofs).unwrap_or_default().as_bytes());
    }

    /// 이 스냅샷의 한쪽을 디스크에 써도 되는가 — 작업 폴더 안이거나, 밖이면 우리가 적어 둔 상태일 때.
    fn may_restore(&self, f: &FileSnapshot, side: SnapshotSide) -> bool {
        let abs = crate::tools::resolve(&self.workspace, &f.path);
        if Self::is_safe_undo_target(&self.workspace, &abs) {
            return true;
        }
        if crate::tools::is_symlink_or_junction(&abs) || crate::workspace_guard::is_within_workspace(&self.workspace, &abs) {
            return false;
        }
        let (bytes, existed) = match side {
            SnapshotSide::Before => (f.before_bytes_in(&self.workspace), f.before_existed),
            SnapshotSide::After => (f.after_bytes_in(&self.workspace), f.after_existed),
        };
        read_outside_proofs(&self.workspace).contains(&outside_proof(&abs, existed, bytes.as_deref()))
    }

    /// 쓸 수 없어 남겨 둔 파일을 알린다.
    fn note_left_outside(&mut self, files: &[FileSnapshot], side: SnapshotSide) {
        let left: Vec<String> = files
            .iter()
            .filter(|f| !f.unreadable && !self.may_restore(f, side))
            .map(|f| f.path.clone())
            .collect();
        if left.is_empty() {
            return;
        }
        self.push_undo_notice(left_outside_note(&left));
    }

    fn push_undo_notice(&mut self, note: String) {
        self.undo_notice = Some(match self.undo_notice.take() {
            Some(before) => format!("{before} {note}"),
            None => note,
        });
    }

    /// `.connect-code/undo.json` 에서 복원해 만든다 — 엔진은 프롬프트마다 새로 뜨므로
    /// 크로스 프로세스 `/undo` 에는 영속이 필요하다 (2026-11-15).
    /// 죽은 프로세스가 남긴 `open` 체크포인트는 디스크 `after` 를 채워 복구 가능 상태로 확정한다 (`R-03`).
    /// 파싱 실패 시 손상 파일을 `.corrupt-<ts>.bak` 로 백업한다 (`R-12`).
    pub fn load(workspace: &Path) -> Self {
        let mut um = Self::new(workspace);
        let path = crate::storage::path(workspace, "undo.json");
        let raw = match crate::storage::read_state_file(&path) {
            Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            Ok(None) => return um,
            Err(e) => {
                crate::storage::report_unreadable_state(&path, &e);
                return um;
            }
        };
        if crate::storage::is_blank_state(raw.as_bytes()) {
            crate::storage::report_blank_state_file(&path, None);
            return um;
        }
        let trimmed = raw.trim_start_matches('\u{feff}').trim();
        let mut parsed_ok = false;
        // 정상 파일은 `Value` 를 거치지 않고 바로 읽는다 — 본문이 몇 MB 라 거치면 그만큼을 두 벌 더 만든다.
        if let Some(UndoDocOwned { checkpoints: Some(cps), redo, last_aborted_note }) = serde_json::from_str(trimmed).ok() {
            um.checkpoints = cps;
            um.redo_stack = redo.unwrap_or_default();
            um.last_aborted_note = last_aborted_note.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            parsed_ok = true;
        } else if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if v.is_object() {
                for (key, target) in [
                    ("checkpoints", &mut um.checkpoints),
                    ("redo", &mut um.redo_stack),
                ] {
                    if let Some(raw_value) = v.get(key) {
                        if let Ok(parsed) = serde_json::from_value::<Vec<Checkpoint>>(raw_value.clone()) {
                            *target = parsed;
                            parsed_ok = true;
                        }
                    }
                }
                um.last_aborted_note = v
                    .get("lastAbortedNote")
                    .and_then(|s| s.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
            } else if let Ok(cps) = serde_json::from_value::<Vec<Checkpoint>>(v) {
                um.checkpoints = cps;
                parsed_ok = true;
            }
        }
        if !parsed_ok {
            let dir = crate::storage::root(workspace);
            let _ = std::fs::create_dir_all(&dir);
            let bak = dir.join(format!("undo.corrupt-{}.bak", now()));
            let _ = std::fs::write(&bak, &raw);
            eprintln!("[undo] corrupted undo.json backed up to {}", bak.display());
            return um;
        }
        let inflight = um.recover_bash_inflight();
        let promoted = um.promote_dead_open_checkpoints();
        if promoted || !inflight.is_empty() {
            // 복구한 결과를 먼저 남기고 임시 파일을 지운다 — 읽기만 하는 호출자도 잃지 않는다.
            if um.save(workspace).is_ok() {
                for path in inflight {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        um
    }

    /// 비정상 종료(죽은 PID)로 `open` 상태에 머문 체크포인트를 복구/확정한다 (`R-03`).
    /// 마지막 실행이 아무것도 바꾸지 않고 죽었으면 Undo 보호를 건다 (`BUG-003`). 바꾼 것이
    /// 있으면 `true`.
    fn promote_dead_open_checkpoints(&mut self) -> bool {
        let cur_pid = std::process::id();
        let open_str = crate::p19_undo::UndoStatus::Open.as_str();
        let committed_str = crate::p19_undo::UndoStatus::Committed.as_str();
        let last_id = self.checkpoints.last().map(|c| c.id.clone());
        let mut dead_ids: Vec<String> = Vec::new();
        let recoverable: std::collections::HashSet<(String, String)> = self
            .checkpoints
            .iter()
            .filter(|cp| cp.status == open_str)
            .flat_map(|cp| {
                cp.files.iter().filter(|f| self.may_restore(f, SnapshotSide::Before)).map(|f| (cp.id.clone(), f.path.clone()))
            })
            .collect();
        let mut recovered_outside: Vec<(String, SnapshotSideData)> = Vec::new();
        for cp in &mut self.checkpoints {
            if cp.status != open_str {
                continue;
            }
            let dead = cp.abandoned
                || cp
                    .owner_pid
                    .map(|p| p != cur_pid && !crate::p18_compact::is_os_pid_alive(p))
                    .unwrap_or(false);
            if !dead {
                continue;
            }
            for f in &mut cp.files {
                if f.after_existed.is_none() {
                    let abs = crate::tools::resolve(&self.workspace, &f.path);
                    if !recoverable.contains(&(cp.id.clone(), f.path.clone())) {
                        f.unreadable = true;
                        f.unreadable_reason = Some("outside workspace or symlink".into());
                        continue;
                    }
                    let side = read_snapshot_side_in(&abs, &self.workspace);
                    recovered_outside.push((f.path.clone(), side.clone()));
                    f.after = side.text;
                    f.after_b64 = side.b64;
                    f.after_blob = side.blob;
                    f.after_existed = side.existed;
                    f.unreadable |= side.unreadable;
                    if f.unreadable_reason.is_none() {
                        f.unreadable_reason = side.reason;
                    }
                }
            }
            cp.files.retain(|f| {
                f.before_bytes_in(&self.workspace) != f.after_bytes_in(&self.workspace)
                    || f.before_existed != f.after_existed
                    || f.unreadable
            });
            dead_ids.push(cp.id.clone());
            if !cp.files.is_empty() {
                cp.abandoned = true;
                cp.status = committed_str.to_string();
                if last_id.as_ref() == Some(&cp.id) {
                    self.recovered_interrupted = true;
                    self.last_aborted_note = None;
                }
            }
        }
        for (path, side) in &recovered_outside {
            self.prove_outside(path, side);
        }
        for id in &dead_ids {
            let empty = self.checkpoints.iter().any(|c| &c.id == id && c.files.is_empty());
            if empty {
                if last_id.as_ref() == Some(id) {
                    self.last_aborted_note = Some(crate::i18n::tr("끝나기 전에 종료됨", "ended before finishing"));
                }
                self.removed_ids.insert(id.clone());
            }
        }
        self.checkpoints
            .retain(|cp| !(cp.status == open_str && cp.files.is_empty()));
        !dead_ids.is_empty()
    }

    /// 체크포인트를 연다(새 실행 시작) — 소유 pid 를 함께 기록해 비정상 종료 시에도 복구 대상으로 판정한다.
    pub fn start_prompt(&mut self) -> String {
        self.forget_left_out();
        self.step_prior.clear();
        self.after_at.clear();
        crate::user_changes::run_started(&self.workspace);
        self.push_open()
    }

    fn push_open(&mut self) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.checkpoints.push(Checkpoint {
            id: id.clone(),
            files: Vec::new(),
            createdAt: now(),
            status: crate::p19_undo::UndoStatus::Open.as_str().to_string(),
            session_id: String::new(),
            owner_pid: Some(std::process::id()),
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        });
        id
    }

    /// 실행의 기록과 따로 재는 한 단계 — 하위 에이전트의 도구가 자기 스레드에서 앞뒤를 재고, 결과는 [`Self::absorb`] 가
    /// 실행의 체크포인트에 합친다. 실행이 새로 시작한 것이 아니므로 사용자 변경 기록은 건드리지 않는다.
    pub fn side_step(workspace: &Path) -> Self {
        let mut step = UndoManager::new(workspace);
        step.push_open();
        step
    }

    /// 따로 잰 단계가 기록한 파일과 알림.
    pub fn into_changes(mut self) -> (Vec<FileSnapshot>, Vec<String>) {
        (self.checkpoints.pop().map(|cp| cp.files).unwrap_or_default(), self.notices)
    }

    /// 따로 잰 단계의 변경을 열린 체크포인트에 합친다. 이미 기록이 있는 파일은 되돌릴 자리를 그대로 두고 지금 내용만 다시 적는다.
    pub fn absorb(&mut self, files: Vec<FileSnapshot>, notices: Vec<String>) {
        self.notices.extend(notices);
        if self.open_checkpoint().is_none() {
            return;
        }
        for file in files {
            self.dirty = true;
            let rel = workspace_rel(&self.workspace, &file.path);
            let known = self.open_checkpoint().and_then(|cp| cp.files.iter().find(|f| workspace_rel(&self.workspace, &f.path) == rel)).map(|f| f.path.clone());
            match known {
                Some(path) => self.record_after(&path),
                None => {
                    self.note_after(&rel);
                    if let Some(cp) = self.checkpoints.last_mut() {
                        cp.files.push(file);
                    }
                }
            }
        }
        self.bound_open_step();
    }

    /// 파일에서 상한에 걸려 빠진 기록을 메모리에서도 놓는다. 상주 엔진은 관리자를 다시 읽지 않고 계속 쓰므로, 놓지 않으면
    /// 실행할 때마다 그때 고친 파일의 앞뒤 본문이 끝없이 쌓인다. 남는 것은 엔진을 다시 켰을 때 읽힐 것과 같다.
    fn forget_left_out(&mut self) {
        if let Some(saved) = self.saved.get_mut().unwrap_or_else(|e| e.into_inner()) {
            let left_out = std::mem::take(&mut saved.left_out);
            self.checkpoints.retain(|c| !left_out.contains(&c.id));
        }
        // 저장이 계속 실패하는 폴더에서도 개수 상한은 지킨다.
        for list in [&mut self.checkpoints, &mut self.redo_stack] {
            list.drain(..list.len().saturating_sub(MAX_CHECKPOINTS_KEPT));
        }
    }

    /// `path` 의 before 스냅샷을 바이트 단위로 기록한다(쓰기 직전).
    pub fn record_before(&mut self, path: &str) {
        let abs = crate::tools::resolve(&self.workspace, path);
        let side = read_snapshot_side_in(&abs, &self.workspace);
        self.prove_outside(path, &side);
        // 49차 BUG-017: AI 가 쓴 뒤 사용자가 앱에서 저장한 파일을 다시 쓰면, 되돌릴 자리는 그 저장본이다.
        let user_saved = self.user_saved_over(path, &self.user_changes_of_run());
        let disk = crate::tools::file_fingerprint(&self.workspace, path);
        if let Some(cp) = self.checkpoints.last_mut() {
            if let Some(f) = cp.files.iter_mut().find(|f| f.path == path) {
                if f.after_existed.is_some() {
                    self.step_prior.push((f.clone(), disk));
                }
                if user_saved {
                    f.set_before(side);
                }
            } else {
                cp.files.push(FileSnapshot {
                    path: path.to_string(),
                    before: side.text,
                    after: None,
                    before_b64: side.b64,
                    after_b64: None,
                    before_existed: side.existed,
                    after_existed: None,
                    before_blob: side.blob,
                    after_blob: None,
                    unreadable: side.unreadable,
                    unreadable_reason: side.reason,
                    shell: false,
                });
            }
        }
        self.bound_open_step();
    }

    /// 열린 체크포인트가 생긴 뒤 사용자가 앱에서 바꾼 것들.
    fn user_changes_of_run(&self) -> crate::user_changes::UserChanges {
        let Some(cp) = self.open_checkpoint() else {
            return Default::default();
        };
        let since = std::time::UNIX_EPOCH + Duration::from_secs(cp.createdAt.trim().parse().unwrap_or(u64::MAX / 2));
        crate::user_changes::UserChanges::since(&self.workspace, since)
    }

    /// 이 실행이 이미 쓴 파일을 그 뒤에 사용자가 앱에서 직접 저장 · 삭제해, 지금 내용이 AI 가 남긴 것과 다른가.
    /// 사용자의 저장 뒤에 다른 것이 또 바꿨어도 참이다 — 지금 내용에는 사용자의 작업이 섞여 있다.
    fn user_saved_over(&self, path: &str, users: &crate::user_changes::UserChanges) -> bool {
        let Some(cp) = self.open_checkpoint() else {
            return false;
        };
        let Some(f) = cp.files.iter().find(|f| f.path == path && f.after_existed.is_some()) else {
            return false;
        };
        let abs = crate::tools::resolve(&self.workspace, path);
        let rel = workspace_rel(&self.workspace, path);
        let recorded_at = self.after_at.get(&rel).copied().unwrap_or(0);
        let real = crate::user_changes::relative(&self.workspace, &abs).unwrap_or(rel);
        users.latest(&real).is_some_and(|c| c.at_ms >= recorded_at)
            && crate::tools::file_fingerprint(&self.workspace, path) != bytes_sha(f.after_bytes_in(&self.workspace).as_deref())
    }

    /// 셸 명령을 시작하기 전 — 사용자가 덮어 저장한 파일은 되돌릴 자리를 지금 디스크(사용자의 판)로 옮긴다.
    /// 명령이 그 파일을 바꾸지 않으면 [`Self::settle_step`] 이 원래 기록을 되돌려 놓는다 (49차 BUG-017).
    fn adopt_user_saves(&mut self) {
        self.step_prior.clear();
        let users = self.user_changes_of_run();
        if users.is_empty() {
            return;
        }
        let saved: Vec<String> = self
            .open_checkpoint()
            .map(|cp| cp.files.iter().filter(|f| self.user_saved_over(&f.path, &users)).map(|f| f.path.clone()).collect())
            .unwrap_or_default();
        for path in saved {
            let side = read_snapshot_side_in(&crate::tools::resolve(&self.workspace, &path), &self.workspace);
            self.prove_outside(&path, &side);
            let disk = crate::tools::file_fingerprint(&self.workspace, &path);
            if let Some(f) = self.checkpoints.last_mut().and_then(|cp| cp.files.iter_mut().find(|f| f.path == path)) {
                self.step_prior.push((f.clone(), disk));
                f.set_before(side);
                self.dirty = true;
            }
        }
    }

    /// 단계가 끝났다. 바꾸지 않은 파일은 단계 전의 기록으로 되돌린다 — 지금 내용을 AI 의 결과로 삼으면
    /// 그사이 사용자가 고친 것을 Undo 가 지운다.
    fn settle_step(&mut self) {
        for (prior, at_start) in std::mem::take(&mut self.step_prior) {
            if crate::tools::file_fingerprint(&self.workspace, &prior.path) != at_start {
                continue;
            }
            if let Some(f) = self.checkpoints.last_mut().and_then(|cp| cp.files.iter_mut().find(|f| f.path == prior.path)) {
                *f = prior;
                self.dirty = true;
            }
        }
    }

    fn note_after(&mut self, path: &str) {
        self.after_at.insert(workspace_rel(&self.workspace, path), crate::user_changes::now_ms());
    }

    /// `path` 의 after 스냅샷을 바이트 단위로 기록한다(쓰기 직후).
    pub fn record_after(&mut self, path: &str) {
        let abs = crate::tools::resolve(&self.workspace, path);
        let side = read_snapshot_side_in(&abs, &self.workspace);
        self.prove_outside(path, &side);
        let at_start = self.step_prior.iter().position(|(f, _)| f.path == path).map(|i| self.step_prior.remove(i));
        if let Some((prior, disk)) = at_start {
            // 거절됐거나 실패해 파일을 바꾸지 않은 호출은 지금 내용을 자기 결과로 삼지 않는다 (49차 BUG-017).
            if crate::tools::file_fingerprint(&self.workspace, path) == disk {
                if let Some(f) = self.checkpoints.last_mut().and_then(|cp| cp.files.iter_mut().find(|f| f.path == path)) {
                    *f = prior;
                }
                return;
            }
        }
        self.note_after(path);
        if let Some(cp) = self.checkpoints.last_mut() {
            if let Some(f) = cp.files.iter_mut().find(|f| f.path == path) {
                f.after = side.text;
                f.after_b64 = side.b64;
                f.after_blob = side.blob;
                f.after_existed = side.existed;
                f.unreadable |= side.unreadable;
                if f.unreadable_reason.is_none() {
                    f.unreadable_reason = side.reason;
                }
            } else {
                cp.files.push(FileSnapshot {
                    path: path.to_string(),
                    before: None,
                    after: side.text,
                    before_b64: None,
                    after_b64: side.b64,
                    before_existed: Some(false),
                    after_existed: side.existed,
                    before_blob: None,
                    after_blob: side.blob,
                    unreadable: side.unreadable,
                    unreadable_reason: side.reason,
                    shell: false,
                });
            }
        }
        self.bound_open_step();
    }

    /// 열린 체크포인트의 blob 을 실행 하나의 몫 안에 두고, 본문은 blob 으로 뺀다 (49차 BUG-086).
    /// 몫을 넘긴 파일은 읽지 못한 파일처럼 표시해 그때 알린다([`Self::open_unreadable_files`]).
    fn bound_open_step(&mut self) {
        let cap = self.blob_cap / 2;
        let open = crate::p19_undo::UndoStatus::Open.as_str();
        if let Some(cp) = self.checkpoints.last_mut().filter(|c| c.status == open) {
            let mut counted: HashSet<String> = HashSet::new();
            let mut total = 0u64;
            for f in &mut cp.files {
                let mut names: Vec<String> = [&f.before_blob, &f.after_blob].into_iter().flatten().filter(|n| !counted.contains(*n)).cloned().collect();
                names.dedup();
                let add: u64 = names.iter().map(|n| blob_len(&self.workspace, n)).sum();
                if total + add <= cap {
                    total += add;
                    counted.extend(names);
                    continue;
                }
                (f.before_blob, f.after_blob) = (None, None);
                f.unreadable = true;
                let mb = cap / (1024 * 1024);
                f.unreadable_reason = Some(crate::i18n::tr(
                    &format!("이 실행에서 바꾼 내용이 보관 상한({mb}MB)을 넘어 이 파일은 보관하지 않았습니다."),
                    &format!("This run changed more than the {mb}MB that can be kept, so this file was not kept."),
                ));
            }
            externalize_inline(&self.workspace, cp);
        }
    }

    /// 총량 상한(blob · `undo.json`)을 넘으면 가장 오래된 기록부터 지우고 **그때 알린다**. 마지막 실행은 남긴다.
    fn drop_over_cap(&mut self) {
        for cp in self.checkpoints.iter_mut().chain(self.redo_stack.iter_mut()) {
            externalize_inline(&self.workspace, cp);
        }
        let mut dropped = 0usize;
        let mut limit = 0u64;
        loop {
            let all: Vec<&Checkpoint> = self.checkpoints.iter().collect();
            let redo: Vec<&Checkpoint> = self.redo_stack.iter().collect();
            let blobs: u64 = blob_refs(all.iter().chain(redo.iter()).copied()).iter().map(|n| blob_len(&self.workspace, n)).sum();
            let doc = UndoDocRef { checkpoints: newest(&all, MAX_CHECKPOINTS_KEPT), redo: newest(&redo, MAX_CHECKPOINTS_KEPT), last_aborted_note: None };
            let json = json_digest(&doc).map(|d| d.1).unwrap_or(0);
            if blobs <= self.blob_cap && json <= MAX_UNDO_JSON_BYTES as u64 {
                break;
            }
            limit = if blobs > self.blob_cap { self.blob_cap } else { MAX_UNDO_JSON_BYTES as u64 };
            let gone = if !self.redo_stack.is_empty() {
                self.redo_stack.remove(0)
            } else if self.checkpoints.len() > 1 {
                self.checkpoints.remove(0)
            } else {
                break;
            };
            self.removed_ids.insert(gone.id);
            dropped += 1;
        }
        if dropped > 0 {
            let mb = limit / (1024 * 1024);
            self.notices.push(crate::i18n::tr(
                &format!("Undo 안내: 되돌리기 보관 상한({mb}MB)을 넘어 가장 오래된 기록 {dropped}개를 지웠습니다. 그 실행은 이제 되돌릴 수 없습니다."),
                &format!("Undo note: the undo history exceeded its {mb}MB limit, so the {dropped} oldest record(s) were removed and can no longer be undone."),
            ));
        }
    }

    /// bash 실행 전 작업공간 파일 목록과 (한도 안의) 내용을 캡처한다 (`R-06`).
    /// `command` 는 내용 보관 우선순위에 쓴다 — 명령이 언급한 파일을 먼저 보관한다.
    pub fn capture_workspace_snapshot(&mut self, command: &str) -> WorkspacePreSnapshot {
        self.capture_workspace_snapshot_with(command, BashTrackLimits::default())
    }

    /// `capture_workspace_snapshot` 의 한도 지정판.
    pub fn capture_workspace_snapshot_with(
        &mut self,
        command: &str,
        limits: BashTrackLimits,
    ) -> WorkspacePreSnapshot {
        self.adopt_user_saves();
        let started = SystemTime::now();
        let open_files = self
            .open_checkpoint()
            .map(|cp| {
                cp.files
                    .iter()
                    .map(|f| {
                        (
                            f.path.clone(),
                            crate::tools::file_fingerprint(&self.workspace, &f.path),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        // plan/02 §3 A.2: Git 저장소이고 `.git` 변이 명령이 아니면 전체 파일 순회 대신
        // `git status --porcelain=v1 -z -uall` 로 실행 전 이미 dirty/untracked 인 파일만 백업한다.
        if !command_mutates_git_state(command) {
            if let Some((head_oid, mut dirty_entries)) = git_fast_status(&self.workspace) {
                let mut files = std::collections::BTreeMap::new();
                let mut dirty_paths = HashSet::with_capacity(dirty_entries.len());
                let mut cached_bytes = 0usize;
                let mut cached_files = 0usize;
                let mut ignored = HashSet::new();
                let mut mentioned_ignored_dirs = Vec::new();
                let hint = command.to_lowercase().replace('\\', "/");
                // 보관 한도는 `.gitignore` 밖의 파일이 먼저 쓴다.
                dirty_entries.sort_by_key(|(_, xy)| *xy == *b"!!");
                for (rel, xy) in dirty_entries {
                    // 49차 BUG-041: git 이 모르는 캐시 · 빌드 산출물은 비-git 폴더처럼 기록하지 않는다.
                    if rel.starts_with(".connect-code/") || (matches!(&xy, b"??" | b"!!") && in_skip_dir(&rel)) {
                        continue;
                    }
                    if xy == *b"!!" {
                        if let Some(dir) = rel.strip_suffix('/') {
                            let name = dir.rsplit('/').next().unwrap_or(dir);
                            if !BASH_SKIP_DIRS.contains(&name) && command_mentions(&hint, dir) {
                                mentioned_ignored_dirs.push(rel.clone());
                            }
                            continue;
                        }
                        ignored.insert(rel.clone());
                    }
                    dirty_paths.insert(rel.clone());
                    let abs = crate::tools::resolve(&self.workspace, &rel);
                    if let Ok(meta) = std::fs::metadata(&abs) {
                        if meta.is_file() {
                            let len = meta.len() as usize;
                            let mtime_nanos = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_nanos())
                                .unwrap_or(0);
                            let bytes = if len <= MAX_SNAPSHOT_BYTES
                                && cached_files < limits.cache_files
                                && cached_bytes + len <= limits.cache_bytes
                            {
                                std::fs::read(&abs).ok().inspect(|b| {
                                    cached_bytes += b.len();
                                    cached_files += 1;
                                })
                            } else {
                                None
                            };
                            files.insert(
                                rel,
                                PreFileState {
                                    len: meta.len(),
                                    mtime_nanos,
                                    bytes,
                                },
                            );
                        }
                    }
                }
                let index_sizes = read_git_index_sizes(&self.workspace);
                return WorkspacePreSnapshot {
                    ids: self.file_ids(index_sizes.keys().chain(files.keys())),
                    files,
                    complete: true,
                    started,
                    limits,
                    open_files,
                    cutoff: None,
                    strip_added_bom: writes_without_encoding(command),
                    appends: appends_to_file(command),
                    git_fast: Some(GitPreSnapshot {
                        head_oid,
                        dirty_paths,
                        ignored,
                        index_sizes,
                        mentioned_ignored_dirs,
                    }),
                };
            }
        }
        let mut entries = Vec::new();
        let complete = walk_workspace_for_bash(&self.workspace, limits.list_files, &mut entries);
        if complete {
            append_ignored_files(&self.workspace, &mut entries, limits.list_files);
        }
        let mut files = std::collections::BTreeMap::new();
        if complete {
            // 보관 순서: ① 명령이 언급한 파일·폴더 ② 최근에 바뀐 파일.
            let hint = command.to_lowercase().replace('\\', "/");
            entries.sort_by_cached_key(|e| {
                (!command_mentions(&hint, &e.rel), std::cmp::Reverse(e.mtime_nanos))
            });
            // 보관할 파일을 크기로 먼저 정하고 병렬로 읽는다. 보안 검사로 파일을 처음 여는 데 개당 수 ms 가
            // 드는 PC 에서는 하나씩 읽는 3,000개가 첫 셸 명령을 30초 붙잡았다 (44차 QA).
            let mut cached_bytes = 0usize;
            let mut wanted: Vec<PathBuf> = Vec::new();
            let selected: Vec<bool> = entries
                .iter()
                .map(|e| {
                    let len = e.len as usize;
                    let keep = len <= MAX_SNAPSHOT_BYTES
                        && wanted.len() < limits.cache_files
                        && cached_bytes + len <= limits.cache_bytes;
                    if keep {
                        cached_bytes += len;
                        wanted.push(e.path.clone());
                    }
                    keep
                })
                .collect();
            let mut contents = read_many(&wanted).into_iter();
            for (e, keep) in entries.into_iter().zip(selected) {
                let bytes = if keep { contents.next().flatten() } else { None };
                files.insert(
                    e.rel,
                    PreFileState {
                        len: e.len,
                        mtime_nanos: e.mtime_nanos,
                        bytes,
                    },
                );
            }
        }
        WorkspacePreSnapshot {
            ids: self.file_ids(files.keys()),
            files,
            complete,
            started,
            limits,
            open_files,
            cutoff: None,
            git_fast: None,
            strip_added_bom: writes_without_encoding(command),
            appends: appends_to_file(command),
        }
    }

    fn file_ids<'a>(&self, rels: impl Iterator<Item = &'a String>) -> Option<std::collections::HashMap<crate::file_ids::FileId, String>> {
        let ids = crate::file_ids::of_files(&self.workspace, rels.map(String::as_str))?;
        Some(ids.into_iter().map(|(rel, id)| (id, rel)).collect())
    }

    fn inflight_path(&self, checkpoint: &str) -> PathBuf {
        crate::storage::root(&self.workspace).join(format!("{INFLIGHT_PREFIX}{checkpoint}.bin"))
    }

    /// 셸 명령을 시작하기 **전에** 실행 전 상태를 디스크에 남긴다 — 창을 닫거나 프로세스가 죽어도
    /// 다음 `load` 가 이 명령의 변경을 복구해 Undo 대상으로 만든다 (`BUG-003`).
    /// `timeout` 뒤의 변경은 이 명령의 것으로 보지 않는다. 만든 파일 경로를 돌려주며,
    /// 호출자는 변경을 기록해 저장한 뒤 그 파일을 지운다.
    pub fn persist_bash_inflight(
        &self,
        pre: &WorkspacePreSnapshot,
        timeout: Duration,
    ) -> std::io::Result<Option<PathBuf>> {
        let Some(open) = self.open_checkpoint() else {
            return Ok(None);
        };
        if !pre.complete {
            return Ok(None);
        }
        // Git 고속 경로에서 사전 dirty 파일이 없으면 거대한 bash-inflight.bin 쓰기를 생략한다.
        if pre.git_fast.is_some() && pre.files.is_empty() {
            return Ok(None);
        }
        let header = InflightHeader {
            checkpoint: open.id.clone(),
            pid: std::process::id(),
            started_ms: epoch_ms(pre.started),
            cutoff_ms: epoch_ms(pre.started + timeout + BIRTH_SLACK * 3),
            list_files: pre.limits.list_files,
            cache_files: pre.limits.cache_files,
            cache_bytes: pre.limits.cache_bytes,
            record_files: pre.limits.record_files,
            open_files: pre.open_files.clone(),
            files: pre
                .files
                .iter()
                .map(|(path, s)| InflightFile {
                    path: path.clone(),
                    len: s.len,
                    mtime_nanos: s.mtime_nanos.to_string(),
                    kept: s.bytes.as_ref().map(Vec::len),
                })
                .collect(),
        };
        let path = self.inflight_path(&open.id);
        std::fs::create_dir_all(crate::storage::root(&self.workspace))?;
        write_inflight(&path, &header, pre)?;
        Ok(Some(path))
    }

    /// 죽은 프로세스가 남긴 실행 전 상태가 있으면 그 명령의 변경을 마지막 체크포인트에 기록한다.
    /// 처리한 파일 목록을 돌려준다 (저장한 뒤에 지운다).
    fn recover_bash_inflight(&mut self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(crate::storage::root(&self.workspace)) else {
            return Vec::new();
        };
        let mut handled = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with(INFLIGHT_PREFIX) && name.ends_with(".bin")) {
                continue;
            }
            let path = entry.path();
            let Some((header, pre)) = std::fs::read(&path).ok().and_then(|raw| decode_inflight(&raw)) else {
                handled.push(path);
                continue;
            };
            if header.pid == std::process::id() || crate::p18_compact::is_os_pid_alive(header.pid) {
                continue;
            }
            handled.push(path);
            // 그 뒤에 다른 실행이 기록을 남겼으면 그 변경이 섞이므로 추정하지 않는다.
            let open = crate::p19_undo::UndoStatus::Open.as_str();
            match self.checkpoints.last_mut() {
                Some(cp) if cp.id == header.checkpoint => {
                    cp.status = open.to_string();
                    cp.owner_pid = Some(header.pid);
                    cp.abandoned = true;
                }
                _ => continue,
            }
            let recorded = self.record_bash_diff(&pre);
            self.refresh_after_for_open_files(&pre);
            if recorded > 0 {
                self.notices.push(crate::i18n::tr(&format!("Undo 안내: 중단된 셸 명령이 바꾼 파일 {recorded}개를 되돌릴 수 있도록 복구했습니다."), &format!("Undo note: recovered {recorded} file(s) changed by the interrupted shell command so they can be undone.")));
            }
        }
        handled
    }

    /// bash 실행 전후 스냅샷 차이를 현재 열린 체크포인트에 기록한다 (`R-06`). 기록한 파일 수를 돌려준다.
    ///
    /// Undo 가 지울 수 있는 것은 **이 명령 중에 새로 만들어졌거나, 이름 바꾸기의 짝(원본 내용을
    /// 보관하고 있음)인 파일뿐**이다. 목록이 잘렸거나 변경이 너무 많으면 아무것도 기록하지 않는다.
    pub fn record_bash_diff(&mut self, pre: &WorkspacePreSnapshot) -> usize {
        self.last_shell_changes.clear();
        let users = crate::user_changes::UserChanges::since(&self.workspace, pre.started);
        let earlier = match self.checkpoints.last() {
            Some(cp) if !users.is_empty() => cp.files.clone(),
            _ => Vec::new(),
        };
        let recorded = self.record_bash_changes(pre, &users);
        let recorded = recorded.saturating_sub(self.keep_user_changes(&users, &earlier));
        if pre.appends {
            self.warn_about_two_encodings(pre);
        }
        if let Some(command) = &pre.strip_added_bom {
            self.strip_added_boms(command);
        }
        self.bound_open_step();
        recorded
    }

    /// `shell_text` 가 맞추지 못한 파일(`>> $_` · `cmd /c "echo … >> a.txt"` · 명령에 적힌 스크립트 안)도 말없이 두지 않는다
    /// (49차 BUG-037). 전부터 섞여 있던 파일은 이 명령의 탓이 아니고, 명령 전의 글을 모르는 파일(새로 생겼거나 이름이
    /// 바뀐 것)은 누구의 탓인지 말하지 않는다.
    fn warn_about_two_encodings(&mut self, pre: &WorkspacePreSnapshot) {
        let changed: std::collections::BTreeSet<&String> = self.last_shell_changes.iter().collect();
        let was_mixed = |rel: &String| match pre.files.get(rel).and_then(|file| file.bytes.as_deref()) {
            Some(before) => Some(crate::shell_text::has_two_encodings(before)),
            // git 저장소에서는 명령 전에 고친 파일만 들고 있다 — 나머지는 기록해 둔 것을 본다.
            None => {
                let file = self.checkpoints.last().and_then(|cp| cp.files.iter().find(|f| f.path == *rel));
                file.and_then(|f| f.before_bytes_in(&self.workspace)).map(|before| crate::shell_text::has_two_encodings(&before))
            }
        };
        let (mut mixed, mut unknown): (Vec<String>, Vec<String>) = Default::default();
        for rel in changed {
            if read_within_snapshot_cap(&crate::tools::resolve(&self.workspace, rel)).is_ok_and(|now| crate::shell_text::has_two_encodings(&now)) {
                match was_mixed(rel) {
                    Some(true) => {}
                    Some(false) => mixed.push(rel.clone()),
                    None => unknown.push(rel.clone()),
                }
            }
        }
        if !unknown.is_empty() {
            let files = sample_paths(&unknown);
            self.notices.push(crate::i18n::tr(
                &format!("인코딩 확인: {files}에 서로 다른 인코딩의 글이 섞여 있거나 깨진 글자가 있습니다. 열어 보고 잘못됐으면 Undo 로 되돌리거나 파일 전체를 한 인코딩으로 다시 저장하세요."),
                &format!("Check the encoding: {files} contains text in two encodings, or damaged characters. Open it, and if it is wrong, undo the command or save the whole file again in one encoding."),
            ));
        }
        if !mixed.is_empty() {
            let files = sample_paths(&mixed);
            self.notices.push(crate::i18n::tr(
                &format!("인코딩이 섞였습니다: 이 셸 명령이 {files}에 원래 글과 다른 인코딩으로 덧붙여, 한쪽이 깨져 보입니다. Undo 로 되돌리거나 파일 전체를 한 인코딩으로 다시 저장하세요."),
                &format!("Mixed encodings: this shell command appended text to {files} in another encoding than the rest, so one of the two looks broken. Undo it, or save the whole file again in one encoding."),
            ));
        }
    }

    /// 명령이 도는 동안 사용자가 앱에서 직접 바꾼 파일 (49차 BUG-017). 사용자가 남긴 그대로인 파일은 이
    /// 명령의 기록에서 빼고(`earlier` 는 명령 전 기록), 그 뒤에 명령이 또 바꿨으면 되돌릴 자리를 사용자의
    /// 판으로 옮긴다. 뺀 수를 돌려준다.
    fn keep_user_changes(&mut self, users: &crate::user_changes::UserChanges, earlier: &[FileSnapshot]) -> usize {
        if users.is_empty() {
            return 0;
        }
        let mut left: Vec<String> = Vec::new();
        for rel in self.last_shell_changes.clone() {
            let Some(change) = users.latest(&rel) else { continue };
            let theirs = change.matches(&crate::tools::resolve(&self.workspace, &rel));
            let side = match change.version(&self.workspace) {
                Some(version) if !theirs => Some(user_side(&self.workspace, version)),
                _ => None,
            };
            let Some(cp) = self.checkpoints.last_mut() else { break };
            if theirs {
                match earlier.iter().find(|f| f.path == rel) {
                    Some(old) => cp.files.iter_mut().filter(|f| f.path == rel).for_each(|f| *f = old.clone()),
                    None => cp.files.retain(|f| f.path != rel),
                }
                // 이 저장은 아직 덮어 저장한 것으로 남는다 — 다음 단계에서 되돌릴 자리를 옮긴다.
                let workspace = &self.workspace;
                self.after_at.retain(|path, _| workspace_rel(workspace, path) != rel);
                left.push(rel);
            } else if let Some(side) = side {
                cp.files.iter_mut().filter(|f| f.path == rel).for_each(|f| f.set_before(side.clone()));
            }
        }
        if !left.is_empty() {
            self.last_shell_changes.retain(|rel| !left.contains(rel));
            self.dirty = true;
            self.notices.push(crate::i18n::tr(
                &format!("Undo 안내: 명령이 도는 동안 앱에서 직접 바꾼 파일 {}개({})는 되돌리기 대상에서 뺐습니다.", left.len(), sample_paths(&left)),
                &format!("Undo note: {} file(s) you changed in the app while the command ran ({}) are left out of undo.", left.len(), sample_paths(&left)),
            ));
        }
        left.len()
    }

    /// 방금 명령이 BOM 없던(또는 새) 텍스트 파일에 붙인 UTF-8 BOM 을 걷어낸다 (35차 BUG-018).
    fn strip_added_boms(&mut self, command_lower: &str) {
        const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let mut stripped: Vec<String> = Vec::new();
        for rel in std::mem::take(&mut self.last_shell_changes) {
            // 명령이 이름을 든 파일만, BOM 이 깨뜨리는 형식만 — 다른 도구가 일부러 붙인 BOM 은 건드리지 않는다.
            let name = rel.rsplit('/').next().unwrap_or(&rel).to_lowercase();
            if !bom_breaks_new_file(&rel) || !command_lower.contains(&name) {
                continue;
            }
            let Some(file) = self.checkpoints.last().and_then(|cp| cp.files.iter().find(|f| f.path == rel)) else {
                continue;
            };
            let Some(after) = file.after_bytes_in(&self.workspace) else { continue };
            let Some(body) = after.strip_prefix(BOM) else { continue };
            // 같은 명령이 이미 git 에 넣었으면 고치지 않는다 — 커밋과 어긋난다(`shell_text` 가 알린다).
            if command_lower.contains("git") && crate::shell_text::is_stored_in_git(&crate::tools::resolve(&self.workspace, &rel), &after) {
                continue;
            }
            // 이전에 없던 파일이거나, 있었어도 BOM 이 없던 파일만.
            let before_had_bom = file.had_before()
                && file.before_bytes_in(&self.workspace).map_or(true, |b| b.starts_with(BOM));
            let body = body.to_vec();
            if before_had_bom || std::str::from_utf8(&body).is_err() {
                continue;
            }
            // 같은 명령이 이 파일의 해시를 구해 두었으면 그 해시와 어긋난다(`shell_text` 가 알린다).
            if crate::shell_text::hash_or_time_used(command_lower, &name) {
                continue;
            }
            if crate::storage::write_user_file(&crate::tools::resolve(&self.workspace, &rel), &body).is_ok() {
                let side = encode_side_bytes_in(&self.workspace, body);
                self.put_shell_change(&rel, side.clone(), side);
                stripped.push(rel);
            }
        }
        if !stripped.is_empty() {
            self.notices.push(crate::i18n::tr(&format!("알림: PowerShell 5.1 이 인코딩 없이 쓰면서 붙인 UTF-8 BOM 을 {} 에서 제거했습니다(JSON·셸 도구가 읽지 못하는 문제를 막기 위해). BOM 이 필요하면 명령에 -Encoding UTF8 을 지정하세요.", sample_paths(&stripped)), &format!("Note: removed the UTF-8 BOM that PowerShell 5.1 added to {} while writing without an encoding (JSON and shell tools cannot read it). Add -Encoding UTF8 to the command if you need the BOM.", sample_paths(&stripped))));
        }
    }

    fn record_bash_changes(&mut self, pre: &WorkspacePreSnapshot, users: &crate::user_changes::UserChanges) -> usize {
        if let Some(ref git_pre) = pre.git_fast {
            return self.record_bash_diff_git(pre, git_pre, users);
        }
        let mut post = Vec::new();
        let complete =
            pre.complete && walk_workspace_for_bash(&self.workspace, pre.limits.list_files, &mut post);
        if complete {
            append_ignored_files(&self.workspace, &mut post, pre.limits.list_files);
        }
        if !complete {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: 작업공간 파일이 {}개를 넘어, 이 셸 명령이 바꾼 내용은 Undo 대상에서 제외했습니다.", pre.limits.list_files), &format!("Undo note: the workspace has more than {} files, so changes made by this shell command are not undoable.", pre.limits.list_files)));
            return 0;
        }

        let cutoff_nanos = pre.cutoff.map(|c| {
            c.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(u128::MAX)
        });
        // 복구할 때만: 명령이 끝났을 시각 뒤에 바뀐 파일은 사용자의 것이다.
        let after_command = |e: &WalkEntry| cutoff_nanos.map(|c| e.mtime_nanos > c).unwrap_or(false);
        // plan/02 §A.3(2026-12-05): 메타데이터(길이·mtime)가 그대로인 파일을 매번 다시 읽어
        // 바이트 비교하던 것을 없앤다. mtime 이 명령 시작보다 2초 넘게 과거면 OS mtime 해상도로도
        // 혼동될 수 없으므로 "메타데이터 불변 == 내용 불변"으로 신뢰한다 — 명령 시작 2초 이내로
        // mtime 이 걸린 극소수 파일만(해상도 경계) 실제로 다시 읽어 비교한다.
        const MTIME_AMBIGUITY_NANOS: u128 = 2_000_000_000;
        let started_nanos = pre
            .started
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(u128::MAX);
        let mut seen = HashSet::with_capacity(post.len());
        let mut created: Vec<WalkEntry> = Vec::new();
        let mut modified: Vec<(WalkEntry, Option<Vec<u8>>)> = Vec::new();
        for e in post {
            seen.insert(e.rel.clone());
            let Some(prev) = pre.files.get(&e.rel) else {
                if !after_command(&e) {
                    created.push(e);
                }
                continue;
            };
            if after_command(&e) {
                continue;
            }
            let meta_changed = prev.len != e.len || prev.mtime_nanos != e.mtime_nanos;
            if meta_changed {
                modified.push((e, None));
                continue;
            }
            // 크기·시각이 같아도 mtime 이 명령 시작과 가까운(해상도 경계) 작은 파일만 내용을 비교한다.
            let Some(old) = prev.bytes.as_ref().filter(|_| {
                e.len <= BLOB_THRESHOLD_BYTES as u64
                    && started_nanos.saturating_sub(prev.mtime_nanos) < MTIME_AMBIGUITY_NANOS
            }) else {
                continue;
            };
            if let Ok(cur) = std::fs::read(&e.path) {
                if &cur != old {
                    modified.push((e, Some(cur)));
                }
            }
        }
        // 목록에서 빠졌어도 디스크에 남아 있으면(읽기 불가 폴더 · 대소문자만 바뀜) 삭제로 보지 않는다.
        let deleted: Vec<(&String, &PreFileState)> = pre
            .files
            .iter()
            .filter(|(rel, _)| !seen.contains(*rel))
            .filter(|(rel, _)| no_file_at(&crate::tools::resolve(&self.workspace, rel)))
            .collect();

        let total = created.len() + modified.len() + deleted.len();
        if total > pre.limits.record_files {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: 이 셸 명령이 {total}개 파일을 바꿔({}개 초과) Undo 대상에서 제외했습니다.", pre.limits.record_files), &format!("Undo note: this shell command changed {total} files (more than {}), so it is not undoable.", pre.limits.record_files)));
            return 0;
        }
        if self.open_checkpoint().is_none() {
            return 0;
        }
        let mut recorded = 0usize;

        // 새로 보이는 파일 — 이 명령이 만든 것 또는 이름 바꾸기의 짝만 삭제 대상으로 남긴다.
        let mut paired: HashSet<&String> = HashSet::new();
        let mut moved_in: Vec<String> = Vec::new();
        let old_files: HashSet<String> = created.iter().filter(|e| !born_after(&e.path, pre.started)).map(|e| e.rel.clone()).collect();
        let earlier = self.earlier_names(pre, old_files.iter());
        for e in created {
            if old_files.contains(&e.rel) {
                let renamed = match &earlier {
                    Some(names) => names.get(&e.rel).and_then(|old| pre.files.get(old)).is_some_and(|p| p.bytes.is_some()),
                    // 번호를 모르면 내용 · 크기 · 수정 시각이 모두 같은 것만 짝으로 본다.
                    None => {
                        let partner = deleted.iter().find(|(rel, p)| {
                            !paired.contains(*rel)
                                && p.len == e.len
                                && p.mtime_nanos == e.mtime_nanos
                                && p.bytes.is_some()
                                && std::fs::read(&e.path).ok() == p.bytes
                        });
                        partner.is_some_and(|(rel, _)| paired.insert(*rel))
                    }
                };
                if !renamed {
                    moved_in.push(e.rel);
                    continue;
                }
            }
            let after = read_snapshot_side_in(&e.path, &self.workspace);
            self.put_shell_change(&e.rel, SnapshotSideData::absent(), after);
            recorded += 1;
        }
        // 사용자가 앱에서 옮겨 온 것은 알릴 일이 아니다.
        moved_in.retain(|rel| !users.latest(rel).is_some_and(|c| c.matches(&crate::tools::resolve(&self.workspace, rel))));
        if !moved_in.is_empty() {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: 다른 위치에서 옮겨 온 것으로 보이는 파일 {}개({})는 Undo 가 삭제하지 않습니다.", moved_in.len(), sample_paths(&moved_in)), &format!("Undo note: {} file(s) ({}) appear to have been moved in from elsewhere; Undo will not delete them.", moved_in.len(), sample_paths(&moved_in))));
        }

        let damaged: Vec<String> = modified
            .iter()
            .filter(|(e, _)| e.len <= MAX_SNAPSHOT_BYTES as u64)
            .filter(|(e, current)| {
                let Some(old) = pre.files.get(&e.rel).and_then(|p| p.bytes.as_deref()) else {
                    return false;
                };
                let now = current.clone().or_else(|| std::fs::read(&e.path).ok()).unwrap_or_default();
                !has_replacement_char(old) && has_replacement_char(&now)
            })
            .map(|(e, _)| e.rel.clone())
            .collect();
        if !damaged.is_empty() {
            self.notices.push(damaged_notice(&damaged));
        }

        for (e, current) in modified {
            let after = match current {
                Some(b) => encode_side_bytes_in(&self.workspace, b),
                None => read_snapshot_side_in(&e.path, &self.workspace),
            };
            let before = match pre.files.get(&e.rel).and_then(|p| p.bytes.clone()) {
                Some(b) => encode_side_bytes_in(&self.workspace, b),
                None => SnapshotSideData::not_kept(pre.files.get(&e.rel).map(|p| p.len).unwrap_or(0)),
            };
            self.put_shell_change(&e.rel, before, after);
            recorded += 1;
        }

        for (rel, prev) in deleted {
            let before = match &prev.bytes {
                Some(b) => encode_side_bytes_in(&self.workspace, b.clone()),
                None => SnapshotSideData::not_kept(prev.len),
            };
            self.put_shell_change(rel, before, SnapshotSideData::absent());
            recorded += 1;
        }
        if recorded > 0 {
            self.dirty = true;
        }
        recorded
    }

    /// plan/02 §3 A.2: Git 저장소 고속 변경 추적 diff 기록.
    /// clean 상태였던 tracked 파일은 `git show HEAD:<rel>` 로 실행 전 바이트를 복원한다.
    fn record_bash_diff_git(
        &mut self,
        pre: &WorkspacePreSnapshot,
        git_pre: &GitPreSnapshot,
        users: &crate::user_changes::UserChanges,
    ) -> usize {
        let Some((post_head, post_entries)) = git_fast_status(&self.workspace) else {
            return 0;
        };
        if post_head != git_pre.head_oid {
            self.notices.push(
                crate::i18n::tr("Undo 안내: 셸 명령 중 Git HEAD가 변경되어 이 명령의 변경은 Undo 대상에서 제외했습니다.", "Undo note: Git HEAD changed during the shell command, so its changes are not undoable."),
            );
            return 0;
        }
        if self.open_checkpoint().is_none() {
            return 0;
        }
        const MTIME_AMBIGUITY_NANOS: u128 = 2_000_000_000;
        let started_nanos = pre
            .started
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(u128::MAX);

        let mut post_map: std::collections::BTreeMap<String, [u8; 2]> = std::collections::BTreeMap::new();
        for (rel, xy) in post_entries {
            // `.gitignore` 대상 폴더 항목(`dir/`)은 파일이 아니다.
            let generated = matches!(&xy, b"??" | b"!!") && in_skip_dir(&rel);
            if !rel.starts_with(".connect-code/") && !rel.ends_with('/') && !generated {
                post_map.insert(rel, xy);
            }
        }
        let candidates = post_map.values().filter(|xy| **xy != *b"!!").count()
            + git_pre.dirty_paths.len().saturating_sub(git_pre.ignored.len());
        if candidates > pre.limits.record_files * 2 {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: 이 셸 명령의 변경 후보가 {}개를 넘어 Undo 대상에서 제외했습니다.", pre.limits.record_files), &format!("Undo note: this shell command touched more than {} candidate files, so it is not undoable.", pre.limits.record_files)));
            return 0;
        }

        let mut recorded = 0usize;
        let mut damaged: Vec<String> = Vec::new();
        let mut moved_in: Vec<String> = Vec::new();
        // 실행 전 내용을 HEAD 에서 만들어 기록한 파일.
        let mut head_known: HashSet<String> = HashSet::new();
        let mut unrestorable: Vec<String> = Vec::new();
        let mut inexact: Vec<String> = Vec::new();
        let git = crate::safe_git::SafeGit::new(&self.workspace);
        let clean_changed: Vec<&String> = post_map
            .iter()
            .filter(|(rel, xy)| !git_pre.dirty_paths.contains(*rel) && **xy != *b"??" && **xy != *b"!!")
            .map(|(rel, _)| rel)
            .take(pre.limits.record_files)
            .collect();
        let mut head_blobs = git_head_blobs(&git, &clean_changed);

        for (rel, xy) in &post_map {
            if recorded >= pre.limits.record_files {
                break;
            }
            let abs = crate::tools::resolve(&self.workspace, rel);
            if git_pre.dirty_paths.contains(rel) {
                let Some(prev) = pre.files.get(rel) else {
                    continue;
                };
                match std::fs::metadata(&abs) {
                    Ok(meta) if meta.is_file() => {
                        let mtime_nanos = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        let meta_changed = prev.len != meta.len() || prev.mtime_nanos != mtime_nanos;
                        let cur_bytes = if meta_changed {
                            read_within_snapshot_cap(&abs).ok()
                        } else if prev.bytes.is_some()
                            && meta.len() <= BLOB_THRESHOLD_BYTES as u64
                            && started_nanos.saturating_sub(prev.mtime_nanos) < MTIME_AMBIGUITY_NANOS
                        {
                            std::fs::read(&abs).ok().filter(|c| Some(c) != prev.bytes.as_ref())
                        } else {
                            None
                        };
                        if !meta_changed && cur_bytes.is_none() {
                            continue;
                        }
                        if let (Some(old), Some(now)) = (prev.bytes.as_deref(), cur_bytes.as_deref()) {
                            if !has_replacement_char(old) && has_replacement_char(now) {
                                damaged.push(rel.clone());
                            }
                        }
                        let before = match &prev.bytes {
                            Some(b) => encode_side_bytes_in(&self.workspace, b.clone()),
                            None => {
                                unrestorable.push(rel.clone());
                                SnapshotSideData::not_kept(prev.len)
                            }
                        };
                        let after = match cur_bytes {
                            Some(b) => encode_side_bytes_in(&self.workspace, b),
                            None => read_snapshot_side_in(&abs, &self.workspace),
                        };
                        self.put_shell_change(rel, before, after);
                        recorded += 1;
                    }
                    _ if no_file_at(&abs) => {
                        let before = match &prev.bytes {
                            Some(b) => encode_side_bytes_in(&self.workspace, b.clone()),
                            None => {
                                unrestorable.push(rel.clone());
                                SnapshotSideData::not_kept(prev.len)
                            }
                        };
                        self.put_shell_change(rel, before, SnapshotSideData::absent());
                        recorded += 1;
                    }
                    _ => {}
                }
            } else if *xy == *b"??" || *xy == *b"!!" {
                // 실행 전엔 없던 untracked(또는 `.gitignore` 대상) 신규 파일.
                if !abs.is_file() {
                    continue;
                }
                if !born_after(&abs, pre.started) {
                    moved_in.push(rel.clone());
                    continue;
                }
                let after = read_snapshot_side_in(&abs, &self.workspace);
                self.put_shell_change(rel, SnapshotSideData::absent(), after);
                recorded += 1;
            } else {
                // 실행 전엔 clean tracked 상태였던 파일 — HEAD 에서 실행 전 작업트리 바이트를 만든다.
                let restored = git_head_worktree_bytes(&git, rel, git_pre.index_sizes.get(rel).copied(), head_blobs.remove(rel));
                if restored.as_ref().is_some_and(|(_, exact)| !exact) {
                    inexact.push(rel.clone());
                }
                let head_bytes = restored.map(|(bytes, _)| bytes);
                if head_bytes.is_some() {
                    head_known.insert(rel.clone());
                }
                let before = match &head_bytes {
                    Some(b) => encode_side_bytes_in(&self.workspace, b.clone()),
                    None => {
                        unrestorable.push(rel.clone());
                        SnapshotSideData::not_kept(0)
                    }
                };
                match std::fs::symlink_metadata(&abs) {
                    // 하위 모듈의 폴더는 원래 폴더다 — 파일이었다고 확인된 것만.
                    _ if no_file_at(&abs) && (head_bytes.is_some() || !abs.is_dir()) => {
                        self.put_shell_change(rel, before, SnapshotSideData::absent());
                        recorded += 1;
                    }
                    Ok(meta) if meta.is_file() => {
                        if let (Some(old), Ok(now)) = (head_bytes.as_deref(), read_within_snapshot_cap(&abs)) {
                            if !has_replacement_char(old) && has_replacement_char(&now) {
                                damaged.push(rel.clone());
                            }
                            let after = encode_side_bytes_in(&self.workspace, now);
                            self.put_shell_change(rel, before, after);
                        } else {
                            let after = read_snapshot_side_in(&abs, &self.workspace);
                            self.put_shell_change(rel, before, after);
                        }
                        recorded += 1;
                    }
                    _ => {}
                }
            }
        }

        // 실행 전 dirty/untracked 였으나 실행 후 status 에서 사라진 파일(삭제 또는 HEAD 로 원복).
        for rel in &git_pre.dirty_paths {
            if post_map.contains_key(rel) || recorded >= pre.limits.record_files {
                continue;
            }
            let Some(prev) = pre.files.get(rel) else { continue };
            let abs = crate::tools::resolve(&self.workspace, rel);
            let before = match &prev.bytes {
                Some(b) => encode_side_bytes_in(&self.workspace, b.clone()),
                None => {
                    unrestorable.push(rel.clone());
                    SnapshotSideData::not_kept(prev.len)
                }
            };
            match std::fs::symlink_metadata(&abs) {
                _ if no_file_at(&abs) => {
                    self.put_shell_change(rel, before, SnapshotSideData::absent());
                    recorded += 1;
                }
                Ok(meta) if meta.is_file() => {
                    let after = read_snapshot_side_in(&abs, &self.workspace);
                    self.put_shell_change(rel, before, after);
                    recorded += 1;
                }
                _ => {}
            }
        }

        // 49차 BUG-089: 셸의 이름 바꾸기(Move-Item · ren)는 만든 시각이 옛날이다. 되돌릴 때 옛 이름을 살리므로 새 이름은 지운다.
        // 기록 한도에 닿았으면 옛 이름이 기록됐는지 알 수 없어 지우지 않는다.
        let earlier = if recorded < pre.limits.record_files { self.earlier_names(pre, &moved_in) } else { None };
        let changed: HashSet<String> = self.last_shell_changes.iter().cloned().collect();
        moved_in.retain(|rel| {
            let abs = crate::tools::resolve(&self.workspace, rel);
            let kept = |old: &String| {
                let stored = pre.files.get(old).map_or(head_known.contains(old), |prev| prev.bytes.is_some());
                if changed.contains(old) { stored } else { crate::tools::resolve(&self.workspace, old).is_file() }
            };
            if !earlier.as_ref().and_then(|names| names.get(rel)).is_some_and(kept) {
                // 사용자가 앱에서 옮겨 온 것은 알릴 일이 아니다.
                return !users.latest(rel).is_some_and(|c| c.matches(&abs));
            }
            let after = read_snapshot_side_in(&abs, &self.workspace);
            self.put_shell_change(rel, SnapshotSideData::absent(), after);
            recorded += 1;
            false
        });

        if !moved_in.is_empty() {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: 다른 위치에서 옮겨 온 것으로 보이는 파일 {}개({})는 Undo 가 삭제하지 않습니다.", moved_in.len(), sample_paths(&moved_in)), &format!("Undo note: {} file(s) ({}) appear to have been moved in from elsewhere; Undo will not delete them.", moved_in.len(), sample_paths(&moved_in))));
        }
        if !damaged.is_empty() {
            self.notices.push(damaged_notice(&damaged));
        }
        if !unrestorable.is_empty() {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: 이전 내용을 보관하지 못한 파일 {}개({})는 Undo 로 되돌릴 수 없습니다.", unrestorable.len(), sample_paths(&unrestorable)), &format!("Undo note: the previous content of {} file(s) ({}) was not kept, so Undo cannot restore them.", unrestorable.len(), sample_paths(&unrestorable))));
        }
        if !inexact.is_empty() {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: {}의 원래 줄바꿈을 확정할 수 없어, 되돌린 뒤 줄바꿈이 다를 수 있습니다.", sample_paths(&inexact)), &format!("Undo note: the original line endings of {} could not be determined; they may differ after Undo.", sample_paths(&inexact))));
        }
        if !git_pre.mentioned_ignored_dirs.is_empty() {
            self.notices.push(crate::i18n::tr(&format!("Undo 안내: .gitignore 로 제외된 폴더({}) 안의 변경은 Undo 로 되돌릴 수 없습니다.", sample_paths(&git_pre.mentioned_ignored_dirs)), &format!("Undo note: changes inside .gitignore-excluded folders ({}) cannot be undone.", sample_paths(&git_pre.mentioned_ignored_dirs))));
        }
        if recorded > 0 {
            self.dirty = true;
        }
        recorded
    }

    /// 명령 뒤에 나타난 옛 파일 가운데 명령 전부터 작업 폴더에 있던 것(이름을 바꾸거나 옮긴 것)의 새 경로 → 예전 경로.
    /// 파일 번호를 모르면 `None`.
    fn earlier_names<'a>(&self, pre: &WorkspacePreSnapshot, appeared: impl IntoIterator<Item = &'a String>) -> Option<std::collections::HashMap<String, String>> {
        let ids = pre.ids.as_ref()?;
        let now = crate::file_ids::of_files(&self.workspace, appeared.into_iter().map(String::as_str))?;
        Some(now.into_iter().filter_map(|(rel, id)| Some((rel, ids.get(&id)?.clone()))).collect())
    }

    fn open_checkpoint(&self) -> Option<&Checkpoint> {
        let open = crate::p19_undo::UndoStatus::Open.as_str();
        self.checkpoints.last().filter(|c| c.status == open)
    }

    /// 셸에서 관찰한 변경 하나를 마지막 체크포인트에 넣는다. 이미 있는 파일은 after 만 갱신한다.
    fn put_shell_change(&mut self, rel: &str, before: SnapshotSideData, after: SnapshotSideData) {
        self.last_shell_changes.push(rel.to_string());
        self.note_after(rel);
        let Some(cp) = self.checkpoints.last_mut() else {
            return;
        };
        if let Some(f) = cp.files.iter_mut().find(|f| f.path == rel) {
            f.set_after(after);
            f.shell = true;
            return;
        }
        let mut snap = FileSnapshot {
            path: rel.to_string(),
            before: before.text,
            after: None,
            before_b64: before.b64,
            after_b64: None,
            before_existed: before.existed,
            after_existed: None,
            before_blob: before.blob,
            after_blob: None,
            unreadable: before.unreadable,
            unreadable_reason: before.reason,
            shell: true,
        };
        snap.set_after(after);
        cp.files.push(snap);
    }

    /// 현재 열린 체크포인트에서 너무 커서(>10MB) 스냅샷을 못 뜬 파일과 사유를 돌려준다 (`R-11`).
    pub fn open_unreadable_files(&self) -> Vec<(String, String)> {
        self.open_checkpoint()
            .map(|c| {
                c.files
                    .iter()
                    .filter(|f| f.unreadable)
                    .map(|f| {
                        (
                            f.path.clone(),
                            f.unreadable_reason
                                .clone()
                                .unwrap_or_else(|| crate::i18n::tr("파일이 너무 커서(10MB 초과) Undo 스냅샷을 저장할 수 없습니다.", "The file is too large (over 10MB) to keep an undo snapshot.")),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 같은 실행에서 도구가 고친 파일을 **이 셸 명령 중에** 다시 바뀐 경우에만 after 에 반영한다
    /// (같은 실행의 포맷터, BUG-015). 명령 밖에서 바뀐 것은 그대로 두어 충돌로 잡히게 한다.
    pub fn refresh_after_for_open_files(&mut self, pre: &WorkspacePreSnapshot) {
        let changed: Vec<String> = pre
            .open_files
            .iter()
            .filter(|(path, before)| {
                &crate::tools::file_fingerprint(&self.workspace, path) != before
            })
            .map(|(path, _)| path.clone())
            .collect();
        if !changed.is_empty() {
            self.dirty = true;
        }
        let users = crate::user_changes::UserChanges::since(&self.workspace, pre.started);
        let open = crate::p19_undo::UndoStatus::Open.as_str();
        let Some(cp) = self.checkpoints.last_mut().filter(|c| c.status == open) else {
            return;
        };
        let mut recorded: Vec<String> = Vec::new();
        for f in &mut cp.files {
            if !changed.contains(&f.path) {
                continue;
            }
            let abs = crate::tools::resolve(&self.workspace, &f.path);
            if let Some(change) = users.latest(&workspace_rel(&self.workspace, &f.path)) {
                // 사용자가 저장한 것은 AI 의 결과로 삼지 않는다 — after 를 두면 되돌릴 때 그 저장본이 지켜진다.
                if change.matches(&abs) {
                    continue;
                }
                if let Some(version) = change.version(&self.workspace) {
                    f.set_before(user_side(&self.workspace, version));
                }
            }
            f.set_after(read_snapshot_side_in(&abs, &self.workspace));
            f.shell = true;
            recorded.push(f.path.clone());
        }
        for path in recorded {
            self.note_after(&path);
        }
        self.settle_step();
        self.bound_open_step();
    }

    /// `id` 체크포인트를 커밋한다(실행 끝) — 원본 상태 전이.
    pub fn commit(&mut self, id: &str) {
        if let Some(cp) = self.checkpoints.iter_mut().find(|c| c.id == id) {
            cp.status = crate::p19_undo::UndoStatus::Committed.as_str().to_string();
            if !cp.files.is_empty() {
                self.last_aborted_note = None;
            }
        }
    }

    /// 마지막 체크포인트를 **되감지 않고** 버린다 — `/undo` · `/redo` 턴이
    /// 자기용으로 연 빈 체크포인트를 되돌림 대상에서 빼는 데 쓴다.
    pub fn drop_last_checkpoint(&mut self) {
        if let Some(cp) = self.checkpoints.pop() {
            self.removed_ids.insert(cp.id);
        }
    }

    /// 마지막 체크포인트를 되감는다 — G-08 (p9): 원본 `planRestore` + 충돌 게이트를 경유한다.
    /// 여러 파일 중 일부만 충돌하면 충돌 없는 파일은 먼저 복원하고 충돌 파일만 남긴다.
    pub fn rewind_last(&mut self, session_id: Option<&str>) -> Result<Vec<String>, Value> {
        // 직전 실행이 변경 없이 중단됐으면 한 번 알리고 멈춘다. 다시 실행하면 그 이전 작업을
        // 되돌린다 — 계속 막아 두면 사용자가 빠져나갈 길이 없다 (`BUG-003`).
        if let Some(aborted_note) = self.last_aborted_note.take() {
            let previous = self.select_target("undo", session_id);
            let reason = match previous {
                Some(previous) => {
                    let files: Vec<String> = previous.files.iter().map(|f| f.path.clone()).collect();
                    let sample = sample_paths(&files);
                    crate::i18n::tr(
                        &format!(
                            "직전 요청은 중단되어({aborted_note}) 되돌릴 파일 변경이 없습니다. 아무것도 바꾸지 않았습니다. 그 이전 작업({sample})까지 되돌리려면 Undo 를 한 번 더 실행하세요."
                        ),
                        &format!(
                            "The last request was stopped ({aborted_note}) and changed no files, so nothing was undone. Run Undo once more to undo the work before it ({sample})."
                        ),
                    )
                }
                None => crate::i18n::tr(
                    &format!("직전 요청은 중단되어({aborted_note}) 되돌릴 파일 변경이 없습니다."),
                    &format!("The last request was stopped ({aborted_note}) and changed no files."),
                ),
            };
            return Err(json!({
                "blocked": true,
                "abortedTurnGuard": true,
                "reason": reason,
                "checkpointId": previous.map(|c| c.id.clone()).unwrap_or_default(),
                "conflictedFiles": [],
            }));
        }
        if self.drop_stale_generated("undo", session_id) {
            return Ok(vec![]);
        }
        let Some(target) = self.select_target("undo", session_id) else {
            return Ok(vec![]);
        };
        let target_id = target.id.clone();
        let (clean_files, conflicted_files) = self.partition_conflicts(target, "undo");
        if clean_files.is_empty() || conflicted_files.is_empty() {
            if let Some(reason) = self.restore_block_reason(target, "undo") {
                return Err(json!({
                    "blocked": true,
                    "reason": reason,
                    "checkpointId": target_id,
                    "conflictedFiles": conflicted_files,
                }));
            }
            let pos = self.checkpoints.iter().position(|c| c.id == target_id).unwrap();
            let mut cp = self.checkpoints.remove(pos);
            let (restored, failed) = self.restore_before(&cp.files);
            // TOOL-03: 하나도 복원하지 못했으면 체크포인트를 그대로 둔다 — 잠금을 풀고 다시 되돌릴 수 있게.
            if restored.is_empty() && !failed.is_empty() {
                self.checkpoints.insert(pos, cp);
                return Err(self.undo_failed_error(&target_id, &failed));
            }
            if failed.is_empty() {
                cp.status = crate::p19_undo::UndoStatus::Undone.as_str().to_string();
                self.redo_stack.push(cp);
            } else {
                self.redo_stack.push(split_done(&cp, &failed, crate::p19_undo::UndoStatus::Undone));
                cp.files.retain(|f| failed.contains(&f.path));
                self.checkpoints.insert(pos, cp);
            }
            return Ok(restored);
        }
        // 부분 복원: 충돌하지 않는 파일만 되감아 redo_stack 으로 옮기고 충돌 파일만 남긴 채 차단 사유 반환 (BUG-015).
        // 사유는 파일마다 실제 원인(외부 변경 · 보관하지 않음 · 옛 기록)을 적는다.
        let causes: Vec<String> = target
            .files
            .iter()
            .filter(|f| conflicted_files.contains(&f.path))
            .map(|f| {
                self.file_block_reason(f, "undo")
                    .unwrap_or_else(|| crate::i18n::tr(&format!("되돌릴 수 없습니다: {}", f.path), &format!("Cannot undo: {}", f.path)))
            })
            .collect();
        let (restored, failed) = self.restore_before(&clean_files);
        let done = if restored.is_empty() {
            crate::i18n::tr("아무 파일도 되돌리지 못했습니다.", "No file was undone.")
        } else {
            crate::i18n::tr("일부 파일만 되돌렸습니다.", "Only some of the files were undone.")
        };
        let reason = format!("{done} {}", sample_paths(&causes));
        let pos = self.checkpoints.iter().position(|c| c.id == target_id).unwrap();
        let orig_cp = &mut self.checkpoints[pos];
        let mut partial_undone = orig_cp.clone();
        partial_undone.id = format!("{}-partial-{}", orig_cp.id, now());
        partial_undone.files = clean_files.into_iter().filter(|f| !failed.contains(&f.path)).collect();
        partial_undone.status = crate::p19_undo::UndoStatus::Undone.as_str().to_string();
        // 복원하지 못한 파일은 충돌 파일과 함께 남겨 다시 시도할 수 있게 한다.
        orig_cp.files.retain(|f| conflicted_files.contains(&f.path) || failed.contains(&f.path));
        if !partial_undone.files.is_empty() {
            self.redo_stack.push(partial_undone);
        }
        Err(json!({
            "blocked": true,
            "reason": reason,
            "checkpointId": target_id,
            "conflictedFiles": conflicted_files,
            "partialRestored": restored,
        }))
    }

    /// 되돌릴 대상(`checkpoint_id` 또는 다음 Undo 대상)이 충돌로 막혀 있는가 — `--skip` 이 실제로
    /// 건너뛸지 판단한다 (RC5-11).
    pub fn target_is_blocked(&self, checkpoint_id: Option<&str>) -> bool {
        let target = match checkpoint_id.filter(|s| !s.trim().is_empty()) {
            Some(cid) => self.checkpoints.iter().find(|c| c.id == cid),
            None => self.select_target("undo", None),
        };
        target.is_some_and(|cp| self.blocks_skip(cp, "undo"))
    }

    /// 다음 `redo_last` 가 충돌로 막혀 있는가.
    fn redo_is_blocked(&self) -> bool {
        self.next_redo_index(None).is_some_and(|i| self.blocks_skip(&self.redo_stack[i], "redo"))
    }

    /// 다시 만들어지는 파일 말고도 막는 것이 있는가 — `--skip` 이 기록을 버려야 하는가.
    fn blocks_skip(&self, cp: &Checkpoint, action: &str) -> bool {
        cp.files.iter().any(|f| !f.is_disposable() && self.file_block_reason(f, action).is_some())
    }

    /// 다시 만들어지는 파일(캐시 · 빌드 산출물)이 기록 뒤에 또 바뀌었으면 지금 내용을 두고 그 기록에서 뺀다 —
    /// 그런 파일 하나가 되돌리기 · 다시 적용을 막지 않게 (49차 BUG-041). 기록이 비어 없앴으면 `true`.
    fn set_aside_generated(&mut self, id: &str, action: &str) -> bool {
        let list = if action == "undo" { &self.checkpoints } else { &self.redo_stack };
        let Some(pos) = list.iter().position(|c| c.id == id) else {
            return false;
        };
        let stale: Vec<String> = list[pos]
            .files
            .iter()
            .filter(|f| f.is_disposable() && self.file_block_reason(f, action).is_some())
            .map(|f| f.path.clone())
            .collect();
        if stale.is_empty() {
            return false;
        }
        self.push_undo_notice(generated_note(&stale));
        self.dirty = true;
        let list = if action == "undo" { &mut self.checkpoints } else { &mut self.redo_stack };
        list[pos].files.retain(|f| !stale.contains(&f.path));
        if !list[pos].files.is_empty() {
            return false;
        }
        list.remove(pos);
        self.removed_ids.insert(id.to_string());
        self.set_aside_only = true;
        self.push_undo_notice(crate::i18n::tr(
            "그 기록에는 이 파일들뿐이라 여기서 멈춥니다. 한 번 더 실행하면 그 앞의 변경으로 갑니다.",
            "That record held only these, so it stops here. Run it once more to go on to the change before it.",
        ));
        true
    }

    /// 대상을 고르기 전에 — 대상에 다시 만들어지는 파일뿐이면 걷어내고 `true`. 한 번의 되돌리기는 거기서
    /// 멈추고 더 오래된 실행으로 넘어가지 않는다 (49차 BUG-041).
    fn drop_stale_generated(&mut self, action: &str, session_id: Option<&str>) -> bool {
        let next = match action {
            "undo" => self.select_target("undo", session_id).map(|c| c.id.clone()),
            _ => self.next_redo_index(session_id).map(|i| self.redo_stack[i].id.clone()),
        };
        next.is_some_and(|id| self.set_aside_generated(&id, action))
    }

    /// 충돌 경고로 막힌 체크포인트를 강제로 되돌리거나(`force=true`), 건너뛰어(`skip=true`)
    /// 이전 체크포인트로 Undo 를 계속할 수 있게 한다 (BUG-015 / R-04).
    pub fn rewind_with_override(
        &mut self,
        checkpoint_id: Option<&str>,
        force: bool,
        skip: bool,
    ) -> Result<Vec<String>, Value> {
        self.rewind_with_override_detail(checkpoint_id, force, skip)
            .map(|(files, _)| files)
    }

    /// `rewind_with_override` 의 상세 버전 — 강제 되돌리기 시 사용자 수정본을
    /// `.connect-code/undo-conflict-backup/<ts>/` 에 백업하고, Redo 스택의 `after` 도
    /// 사용자 수정본으로 갱신해 Redo 시 유실되지 않게 한다 (`R-04`).
    pub fn rewind_with_override_detail(
        &mut self,
        checkpoint_id: Option<&str>,
        force: bool,
        skip: bool,
    ) -> Result<(Vec<String>, Option<String>), Value> {
        let emptied = match checkpoint_id.filter(|s| !s.trim().is_empty()) {
            Some(cid) => self.set_aside_generated(cid, "undo"),
            None => self.drop_stale_generated("undo", None),
        };
        if emptied {
            return Ok((vec![], None));
        }
        let idx = if let Some(cid) = checkpoint_id.filter(|s| !s.trim().is_empty()) {
            self.checkpoints.iter().position(|c| c.id == cid)
        } else {
            self.select_target("undo", None)
                .and_then(|t| self.checkpoints.iter().position(|c| c.id == t.id))
        };
        let Some(pos) = idx else {
            return Ok((vec![], None));
        };
        let mut cp = self.checkpoints.remove(pos);
        // RC5-11(실행 QA 5차): `--skip` 은 **충돌한** 체크포인트를 건너뛰는 선택지다. 예전엔 충돌이
        // 없어도 체크포인트를 버려, 멀쩡한 변경을 되돌릴 길이 사라졌다. 충돌이 없으면 일반 되돌리기로 간다.
        // T1: 그때 되돌리지 못한 파일(계속 잠김·읽기 전용 등)은 버린다 — 남기면 앞 실행까지 영영 막힌다.
        if skip && self.restore_block_reason(&cp, "undo").is_some() {
            self.removed_ids.insert(cp.id);
            self.last_aborted_note = None;
            return Ok((vec![], None));
        }
        if !force {
            if let Some(reason) = self.restore_block_reason(&cp, "undo") {
                self.checkpoints.insert(pos, cp);
                return Err(json!({ "blocked": true, "reason": reason }));
            }
        }
        self.last_aborted_note = None;
        let mut backup_rel: Option<String> = None;
        // 강제 되돌리기는 아래에서 `after` 를 고친다 — 복원이 전부 실패하면 고치기 전 기록을 되돌려 놓는다.
        let original = cp.clone();
        let mut unbacked_by_force: Vec<String> = Vec::new();
        if force {
            let (_, conflicted) = self.partition_conflicts(&cp, "undo");
            if !conflicted.is_empty() {
                let ts = now();
                let bak_root = crate::storage::root(&self.workspace).join("undo-conflict-backup").join(ts.to_string());
                let rel_dir = bak_root.to_string_lossy().to_string();
                let mut backed_any = false;
                // 지금 내용을 보관하지 못한 파일은 덮어쓰지 않는다.
                let mut unsaved: Vec<String> = Vec::new();
                for f in &mut cp.files {
                    if !conflicted.contains(&f.path) {
                        continue;
                    }
                    let abs = crate::tools::resolve(&self.workspace, &f.path);
                    let disk_side = read_snapshot_side_in(&abs, &self.workspace);
                    self.prove_outside(&f.path, &disk_side);
                    if let Ok(cur_bytes) = std::fs::read(&abs) {
                        let bak_file = bak_root.join(conflict_backup_rel(&f.path));
                        if let Some(parent) = bak_file.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if std::fs::write(&bak_file, &cur_bytes).is_ok() {
                            backed_any = true;
                        } else {
                            unsaved.push(f.path.clone());
                            continue;
                        }
                    }
                    // Redo 시 강제 덮어쓰기 직전의 사용자 수정본을 되살릴 수 있게 after 를 갱신한다.
                    if !disk_side.unreadable {
                        f.after = disk_side.text;
                        f.after_b64 = disk_side.b64;
                        f.after_blob = disk_side.blob;
                        f.after_existed = disk_side.existed;
                    }
                }
                if backed_any {
                    backup_rel = Some(rel_dir);
                }
                unbacked_by_force = unsaved;
            }
        }
        let attempt: Vec<FileSnapshot> = cp.files.iter().filter(|f| !unbacked_by_force.contains(&f.path)).cloned().collect();
        let (restored, mut failed) = self.restore_before(&attempt);
        if !unbacked_by_force.is_empty() {
            self.push_undo_notice(unbacked_note(&unbacked_by_force));
            failed.extend(unbacked_by_force);
        }
        if skip && !failed.is_empty() {
            self.push_undo_notice(skipped_note(&failed));
            if restored.is_empty() {
                self.removed_ids.insert(cp.id);
                return Ok((vec![], None));
            }
            cp.files.retain(|f| !failed.contains(&f.path));
        } else if !failed.is_empty() {
            if restored.is_empty() {
                let error = self.undo_failed_error(&original.id, &failed);
                self.checkpoints.insert(pos, original);
                return Err(error);
            }
            self.redo_stack.push(split_done(&cp, &failed, crate::p19_undo::UndoStatus::Undone));
            let mut left = original;
            left.files.retain(|f| failed.contains(&f.path));
            self.checkpoints.insert(pos, left);
            return Ok((restored, backup_rel));
        }
        cp.status = crate::p19_undo::UndoStatus::Undone.as_str().to_string();
        self.redo_stack.push(cp);
        Ok((restored, backup_rel))
    }

    /// 되감은 마지막을 되살린다 — after 로 복원 (`/redo`).
    pub fn redo_last(&mut self, session_id: Option<&str>) -> Result<Vec<String>, Value> {
        if self.drop_stale_generated("redo", session_id) {
            return Ok(vec![]);
        }
        let Some(idx) = self.next_redo_index(session_id) else {
            return Ok(vec![]);
        };
        let target_id = self.redo_stack[idx].id.clone();
        if let Some(reason) = self.restore_block_reason(&self.redo_stack[idx], "redo") {
            return Err(json!({ "blocked": true, "reason": reason, "checkpointId": target_id }));
        }
        let mut cp = self.redo_stack.remove(idx);
        self.note_left_outside(&cp.files, SnapshotSide::After);
        let (restored, failed) = self.apply_snapshots(&cp.files, SnapshotSide::After);
        if restored.is_empty() && !failed.is_empty() {
            let error = restore_failed_error(&target_id, &restore_failed_note(&failed));
            self.redo_stack.insert(idx, cp);
            return Err(error);
        }
        if failed.is_empty() {
            cp.status = crate::p19_undo::UndoStatus::Redone.as_str().to_string();
            self.checkpoints.push(cp);
        } else {
            self.push_undo_notice(restore_failed_note(&failed));
            self.checkpoints.push(split_done(&cp, &failed, crate::p19_undo::UndoStatus::Redone));
            cp.files.retain(|f| failed.contains(&f.path));
            self.redo_stack.insert(idx, cp);
        }
        Ok(restored)
    }

    /// 되돌린 순서의 반대로 되살린다. 시각은 같은 초에 겹칠 수 있어 쌓인 순서를 그대로 쓴다.
    fn next_redo_index(&self, session_id: Option<&str>) -> Option<usize> {
        self.redo_stack.iter().rposition(|c| {
            session_id.map_or(true, |s| c.session_id == s)
                && crate::p19_undo::UndoStatus::from_str(&c.status) == crate::p19_undo::UndoStatus::Undone
        })
    }

    /// `/redo --skip` — `/undo --skip` 과 같은 규칙: 충돌로 막힌 기록은 redo 에서 버리고, 막히지 않았으면
    /// 적용하되 쓰지 못한 파일은 기록에서 뺀다. `(적용한 파일, 버린 것이 있는가)`.
    pub fn redo_skipping(&mut self) -> (Vec<String>, bool) {
        if self.drop_stale_generated("redo", None) {
            return (Vec::new(), false);
        }
        let Some(idx) = self.next_redo_index(None) else {
            return (Vec::new(), false);
        };
        let blocked = self.redo_is_blocked();
        let mut cp = self.redo_stack.remove(idx);
        self.dirty = true;
        if blocked {
            self.removed_ids.insert(cp.id);
            return (Vec::new(), true);
        }
        self.note_left_outside(&cp.files, SnapshotSide::After);
        let (restored, failed) = self.apply_snapshots(&cp.files, SnapshotSide::After);
        if !failed.is_empty() {
            self.push_undo_notice(skipped_note(&failed));
            if restored.is_empty() {
                self.removed_ids.insert(cp.id);
                return (restored, true);
            }
            cp.files.retain(|f| !failed.contains(&f.path));
        }
        cp.status = crate::p19_undo::UndoStatus::Redone.as_str().to_string();
        self.checkpoints.push(cp);
        (restored, !failed.is_empty())
    }

    /// 원본 `selectTarget` — p19 규칙 (undo: committed/redone/중단 중 최신). redo 는 `redo_last` 가 쌓인 순서로 고른다.
    fn select_target(&self, action: &str, session_id: Option<&str>) -> Option<&Checkpoint> {
        let to_cp = |c: &Checkpoint| crate::p19_undo::UndoCheckpoint {
            id: c.id.clone(),
            session_id: c.session_id.clone(),
            status: crate::p19_undo::UndoStatus::from_str(&c.status),
            created_at: c.createdAt.clone(),
            owner_pid: c.owner_pid,
            owner_host: c.owner_host.clone(),
            owner_instance: c.owner_instance.clone(),
            abandoned: c.abandoned,
        };
        let candidates: Vec<crate::p19_undo::UndoCheckpoint> = self
            .checkpoints
            .iter()
            .chain(self.redo_stack.iter())
            .filter(|c| session_id.map(|s| c.session_id == s).unwrap_or(true))
            .map(to_cp)
            .collect();
        let current_pid = std::process::id();
        let picked = crate::p19_undo::plan_restore(
            &candidates,
            action,
            None,
            |c| crate::p19_undo::is_interrupted_checkpoint(c, current_pid, "", "", crate::p18_compact::is_os_pid_alive),
        )?;
        self.checkpoints
            .iter()
            .chain(self.redo_stack.iter())
            .find(|c| c.id == picked.id)
    }

    /// 지금 파일의 지문(없으면 `None`). 있는데 읽지 못하면(다른 프로그램이 잠금 등) `Err` — "바뀌었다" 가
    /// 아니라 지금은 알 수 없는 것이므로 충돌로 보지 않고, 복원을 시도해 잠겼다고 알린다 (49차 BUG-087).
    fn current_fingerprint(&self, path: &str) -> Result<Option<String>, ()> {
        if let Some(hash) = crate::tools::file_fingerprint(&self.workspace, path) {
            return Ok(Some(hash));
        }
        if no_file_at(&crate::tools::resolve(&self.workspace, path)) { Ok(None) } else { Err(()) }
    }

    fn partition_conflicts(&self, cp: &Checkpoint, action: &str) -> (Vec<FileSnapshot>, Vec<String>) {
        let mut clean = Vec::new();
        let mut conflicted = Vec::new();
        for f in &cp.files {
            if f.unreadable {
                conflicted.push(f.path.clone());
                continue;
            }
            let (expected_bytes, expected_existed, target_bytes) = match action {
                "undo" => (f.after_bytes_in(&self.workspace), f.had_after(), f.before_bytes_in(&self.workspace)),
                _ => (f.before_bytes_in(&self.workspace), f.had_before(), f.after_bytes_in(&self.workspace)),
            };
            let Ok(current) = self.current_fingerprint(&f.path) else {
                clean.push(f.clone());
                continue;
            };
            if action == "undo" && target_bytes.is_none() && f.before_existed.is_none() && current.is_some() {
                conflicted.push(f.path.clone());
                continue;
            }
            let target_hash = bytes_sha(target_bytes.as_deref());
            let at_target = match &target_hash {
                Some(h) => current.as_ref() == Some(h),
                None => current.is_none() && ((action == "undo" && !f.had_before()) || (action == "redo" && !f.had_after())),
            };
            if at_target {
                clean.push(f.clone());
                continue;
            }
            let expected_hash = bytes_sha(expected_bytes.as_deref());
            if crate::p19_undo::is_conflict(
                expected_existed,
                expected_hash.as_deref(),
                current.as_deref(),
            ) {
                conflicted.push(f.path.clone());
            } else {
                clean.push(f.clone());
            }
        }
        (clean, conflicted)
    }

    fn restore_block_reason(&self, cp: &Checkpoint, action: &str) -> Option<String> {
        cp.files
            .iter()
            .find_map(|f| self.file_block_reason(f, action))
    }

    /// 파일 하나를 되돌릴 수 없는 이유. 되돌릴 수 있으면 `None`.
    fn file_block_reason(&self, f: &FileSnapshot, action: &str) -> Option<String> {
        if f.unreadable {
            let why = f.unreadable_reason.clone().unwrap_or_else(|| {
                crate::i18n::tr("파일이 너무 크거나(10MB 초과) 읽을 수 없음", "The file is too large (over 10MB) or could not be read")
            });
            return Some(crate::i18n::tr(
                &format!("{why} — 되돌릴 수 없습니다: {}", f.path),
                &format!("{why} — cannot {action}: {}", f.path),
            ));
        }
        let (expected_bytes, expected_existed, target_bytes) = match action {
            "undo" => (f.after_bytes_in(&self.workspace), f.had_after(), f.before_bytes_in(&self.workspace)),
            _ => (f.before_bytes_in(&self.workspace), f.had_before(), f.after_bytes_in(&self.workspace)),
        };
        // 되돌릴 쪽 내용이 외부 blob 에 있다고 적혀 있는데 blob 파일이 없다 — 복원을 조용히 건너뛰고 체크포인트만 쓰지 않게 막는다(plan/43 R-08).
        let target_blob = if action == "undo" { &f.before_blob } else { &f.after_blob };
        if target_bytes.is_none() && target_blob.is_some() {
            return Some(crate::i18n::tr(
                &format!("보관해 둔 파일 내용(스냅샷)을 찾을 수 없어 되돌릴 수 없습니다 — 현재 내용을 그대로 둡니다: {}", f.path),
                &format!("Cannot {action}: the saved snapshot is missing, so the current content is kept: {}", f.path),
            ));
        }
        let Ok(current) = self.current_fingerprint(&f.path) else {
            return None;
        };
        if action == "undo" && target_bytes.is_none() && f.before_existed.is_none() && current.is_some() {
            return Some(crate::i18n::tr(
                &format!("이전 버전 스냅샷에 원본 존재 여부가 없어 안전을 위해 파일을 삭제하지 않습니다: {}", f.path),
                &format!("Cannot {action}: an older snapshot does not say whether the file existed, so it is not deleted: {}", f.path),
            ));
        }
        let target_hash = bytes_sha(target_bytes.as_deref());
        let at_target = match &target_hash {
            Some(h) => current.as_ref() == Some(h),
            None => current.is_none() && ((action == "undo" && !f.had_before()) || (action == "redo" && !f.had_after())),
        };
        if at_target {
            return None;
        }
        let expected_hash = bytes_sha(expected_bytes.as_deref());
        if crate::p19_undo::is_conflict(
            expected_existed,
            expected_hash.as_deref(),
            current.as_deref(),
        ) {
            // 원인을 단정하지 않는다 — 뒤의 AI 작업이 바꿨을 수도, 사람이 고쳤을 수도 있다. 예전 문구는 늘
            // "외부에서 변경" 이라 앱이 바꾼 경우에도 남 탓을 했다 (36차 QA BUG-129-004).
            return Some(crate::i18n::tr(
                &format!("이 실행 뒤에 파일이 다시 바뀌어(이후 작업 또는 직접 수정) 되돌릴 수 없습니다 — 현재 내용을 그대로 둡니다: {}", f.path),
                &format!("Cannot {action}: the file changed after this run (later work or an edit), so the current content is kept: {}", f.path),
            ));
        }
        None
    }

    /// 되돌리기가 하나도 복원하지 못한 결과 — `restore_before` 가 남긴 안내(잠금인지 보관 실패인지)를 까닭으로 옮긴다.
    fn undo_failed_error(&mut self, checkpoint_id: &str, failed: &[String]) -> Value {
        let note = self.undo_notice.take().unwrap_or_else(|| restore_failed_note(failed));
        restore_failed_error(checkpoint_id, &note)
    }

    /// 이전 상태로 되돌린다. 셸에서 관찰한 변경은 **덮어쓰거나 지우기 전에 현재 내용을 보관**하고,
    /// 보관하지 못한 파일은 건드리지 않는다 (`N-03`).
    /// 반환: `(복원한 파일, 복원에 실패한 파일)`.
    fn restore_before(&mut self, files: &[FileSnapshot]) -> (Vec<String>, Vec<String>) {
        let stamp = format!("{}-{}", now(), &uuid::Uuid::new_v4().simple().to_string()[..6]);
        let backup_root = crate::storage::root(&self.workspace).join("undo-backup").join(&stamp);
        let rel_dir = backup_root.to_string_lossy().to_string();
        let mut shell_files: Vec<String> = Vec::new();
        // 원래 되돌리지 않는 대상(작업 폴더 밖·링크)은 `kept_back`, 지금 보관하지 못한 것은 `unbacked` — 뒤의 것만 실패로 센다 (T9).
        let mut kept_back: Vec<String> = Vec::new();
        let mut unbacked: Vec<String> = Vec::new();
        let mut locked: Vec<String> = Vec::new();
        let mut apply: Vec<FileSnapshot> = Vec::new();
        for f in files {
            if !f.shell || f.unreadable {
                apply.push(f.clone());
                continue;
            }
            let abs = crate::tools::resolve(&self.workspace, &f.path);
            if !Self::is_safe_undo_target(&self.workspace, &abs) {
                kept_back.push(f.path.clone());
                continue;
            }
            let current = match std::fs::read(&abs) {
                Ok(bytes) => Some(bytes),
                Err(_) if no_file_at(&abs) => None,
                // 읽을 수 없으면(다른 프로그램이 잠금) 보관할 수 없다 — 건드리지 않고 잠긴 파일로 알린다.
                Err(_) => {
                    locked.push(f.path.clone());
                    continue;
                }
            };
            if let Some(current) = current {
                let target = f.before_bytes_in(&self.workspace);
                if target.as_deref() != Some(current.as_slice()) {
                    // 경로의 `..` · 드라이브 · 루트는 버려 백업이 백업 폴더 밖으로 나가지 않게 한다.
                    let safe: PathBuf = Path::new(&f.path)
                        .components()
                        .filter(|c| matches!(c, std::path::Component::Normal(_)))
                        .collect();
                    let dest = backup_root.join(safe);
                    let saved = dest
                        .parent()
                        .map(|p| std::fs::create_dir_all(p).is_ok())
                        .unwrap_or(false)
                        && std::fs::write(&dest, &current).is_ok();
                    if !saved {
                        unbacked.push(f.path.clone());
                        continue;
                    }
                }
            }
            shell_files.push(f.path.clone());
            apply.push(f.clone());
        }
        let (restored, mut failed) = self.apply_snapshots(&apply, SnapshotSide::Before);
        failed.extend(locked);
        let left_from = apply;
        // 실제로 되돌린 것만 "되돌렸습니다" 라고 한다 — 증명되지 않은 바깥 파일은 아래에서 그대로 두었다고 알린다.
        shell_files.retain(|path| restored.contains(path));
        let mut notes: Vec<String> = Vec::new();
        if !failed.is_empty() {
            notes.push(restore_failed_note(&failed));
        }
        if !shell_files.is_empty() {
            let (count, names) = (shell_files.len(), sample_paths(&shell_files));
            let mut note = crate::i18n::tr(
                &format!("셸 명령 실행 중에 바뀐 파일 {count}개({names})를 되돌렸습니다."),
                &format!("Undid {count} file(s) changed by shell commands ({names})."),
            );
            if backup_root.is_dir() {
                note.push_str(&crate::i18n::tr(
                    &format!(" 되돌리기 전 내용은 {rel_dir} 에 보관했습니다 — 그 사이에 직접 수정한 파일이 섞였다면 거기에서 찾거나 Redo 하세요."),
                    &format!(" Their content before the undo is kept in {rel_dir} - look there or use Redo if you had edited one of them yourself."),
                ));
            }
            note.push_str(&crate::i18n::tr(
                " node_modules·target·dist 같은 제외 폴더의 변경은 되돌리지 않습니다.",
                " Changes in excluded folders such as node_modules, target and dist are not undone.",
            ));
            notes.push(note);
            prune_shell_backups(&crate::storage::root(&self.workspace).join("undo-backup"));
        }
        if !unbacked.is_empty() {
            notes.push(unbacked_note(&unbacked));
        }
        if !kept_back.is_empty() {
            notes.push(left_outside_note(&kept_back));
        }
        if !notes.is_empty() {
            self.push_undo_notice(notes.join(" "));
        }
        self.note_left_outside(&left_from, SnapshotSide::Before);
        failed.extend(unbacked);
        (restored, failed)
    }

    /// 스냅샷 집합을 바이트 그대로 디스크에 적용한다.
    /// `before_existed == Some(false)` 인 새 파일만 삭제하며, 기존(비UTF-8 포함) 또는
    /// `before_existed == None` 인 레거시 기록 파일은 절대 삭제하지 않는다 (BUG-001 · R-12).
    ///
    /// 지울 것을 먼저 지우고 쓴다 — 폴더 `a` 가 파일 `a` 로 바뀐 것을 되돌리려면 파일이 먼저 사라져야 `a/b` 를 쓸 수 있다.
    ///
    /// 반환: `(바꾼 파일, 쓰거나 지우지 못한 파일)` — 실패를 조용히 넘기지 않는다 (`TOOL-03`).
    fn apply_snapshots(&self, files: &[FileSnapshot], side: SnapshotSide) -> (Vec<String>, Vec<String>) {
        let (writes, deletions): (Vec<&FileSnapshot>, Vec<&FileSnapshot>) = files.iter().partition(|f| match side {
            SnapshotSide::Before => f.had_before(),
            SnapshotSide::After => f.had_after(),
        });
        let mut restored = Vec::new();
        let mut failed = Vec::new();
        for f in deletions.into_iter().chain(writes) {
            if f.unreadable {
                continue;
            }
            let abs = crate::tools::resolve(&self.workspace, &f.path);
            if !self.may_restore(f, side) {
                continue;
            }
            let (bytes_opt, existed_opt) = match side {
                SnapshotSide::Before => (f.before_bytes_in(&self.workspace), f.before_existed),
                SnapshotSide::After => (f.after_bytes_in(&self.workspace), f.after_existed),
            };
            let current = std::fs::read(&abs);
            // 지금 내용을 읽지 못하는 파일은 덮어쓰지도 지우지도 않는다 (49차 BUG-087).
            if current.is_err() && !no_file_at(&abs) && (bytes_opt.is_some() || existed_opt == Some(false)) {
                failed.push(f.path.clone());
                continue;
            }
            if let Some(ref target_bytes) = bytes_opt {
                if current.ok().as_deref() == Some(target_bytes.as_slice()) {
                    continue;
                }
                if let Some(parent) = abs.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let folder = std::fs::symlink_metadata(&abs).is_ok_and(|m| m.is_dir());
                let cleared = if folder { clear_empty_folder(&abs) } else { Ok(()) };
                match cleared.and_then(|()| crate::storage::write_user_file(&abs, target_bytes)) {
                    Ok(()) => restored.push(f.path.clone()),
                    Err(_) => failed.push(f.path.clone()),
                }
            } else {
                // existed_opt == Some(false) 일 때만 새로 만든 파일을 삭제한다 (`None` 은 안전을 위해 삭제 금지, R-12).
                if matches!(existed_opt, Some(false)) && !no_file_at(&abs) {
                    match std::fs::remove_file(&abs) {
                        Ok(()) => restored.push(f.path.clone()),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(_) => failed.push(f.path.clone()),
                    }
                }
            }
        }
        (restored, failed)
    }

    /// 실패한 도구 호출에서 변경이 없는 파일 스냅샷을 제거한다.
    pub fn discard_file_if_unchanged(&mut self, path: &str) {
        if let Some(cp) = self.checkpoints.last_mut() {
            if cp.status == crate::p19_undo::UndoStatus::Open.as_str() {
                let ws = &self.workspace;
                cp.files.retain(|f| {
                    !(f.path == path
                        && ((!f.had_after() && !f.unreadable)
                            || f.before_bytes_in(ws) == f.after_bytes_in(ws)))
                });
            }
        }
    }

    /// G-08 (p9) — run 경계 커밋: 실제로 바이트가 바뀐 파일만 남기고 커밋으로 넘긴다.
    pub fn commit_open(&mut self) {
        // 중지돼 끝까지 가지 못한 단계 — 바꾸지 않은 파일은 단계 전의 기록으로.
        self.settle_step();
        let open = crate::p19_undo::UndoStatus::Open.as_str();
        let committed = crate::p19_undo::UndoStatus::Committed.as_str();
        let mut committed_any = false;
        let ws = &self.workspace;
        for cp in &mut self.checkpoints {
            if cp.status == open {
                cp.files.retain(|f| {
                    f.before_bytes_in(ws) != f.after_bytes_in(ws)
                        || f.before_existed != f.after_existed
                        || f.unreadable
                });
                if !cp.files.is_empty() {
                    cp.status = committed.to_string();
                    committed_any = true;
                }
            }
        }
        if committed_any {
            self.last_aborted_note = None;
        }
        self.checkpoints
            .retain(|cp| !(cp.status == open && cp.files.is_empty()));
        if committed_any {
            self.drop_over_cap();
        }
        crate::user_changes::run_ended(&self.workspace);
    }

    /// 중지되지 않고 끝난 실행의 경계 커밋. 파일을 바꾸지 않았어도 이제 "직전 요청"은
    /// 이 실행이므로, 앞서 중지된 실행의 Undo 보호 안내를 지운다 (39차 QA BUG-003).
    pub fn commit_completed(&mut self) {
        self.last_aborted_note = None;
        self.commit_open();
    }

    /// 체크포인트 수.
    pub fn len(&self) -> usize {
        self.checkpoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.checkpoints.is_empty()
    }

    /// 커밋/오픈된 체크포인트 목록(읽기 전용).
    pub fn checkpoints(&self) -> &[Checkpoint] {
        &self.checkpoints
    }

    /// 되돌린 뒤 재실행 가능한 redo 스택(읽기 전용).
    pub fn redo_stack(&self) -> &[Checkpoint] {
        &self.redo_stack
    }

    /// `.connect-code/undo.json` 에 병합 · 용량 제한 적용 · 원자적 저장한다 (BUG-020 · BUG-050).
    ///
    /// 도구를 하나 쓸 때마다 두세 번 불린다. 저장한 뒤 바뀐 것이 없고 파일도 그대로면 아무것도 하지 않으며,
    /// 쓸 때도 스냅샷 본문을 복사하지 않고 파일로 흘려 쓴다 — 예전엔 부를 때마다 본문을 일곱 벌 만들었다(8MB 기록이면 56MB).
    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        let dir = crate::storage::root(workspace);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("undo.json");
        let own: Vec<&Checkpoint> = self.checkpoints.iter().collect();
        let redo: Vec<&Checkpoint> = self.redo_stack.iter().collect();
        let mut redo = newest(&redo, MAX_CHECKPOINTS_KEPT);
        let note = self.last_aborted_note.as_deref();
        // 버린 체크포인트도 지문에 넣는다 — 다른 프로세스가 되살려 둔 것을 이번 저장이 걷어내야 할 수 있다.
        let state = UndoDocRef { checkpoints: newest(&own, MAX_CHECKPOINTS_KEPT), redo, last_aborted_note: note };
        let digest = json_digest(&(&state, self.removed_ids.len()))?;

        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        // 우리가 쓴 파일이 그대로인가. 아니면(다른 프로세스가 썼거나 사라졌으면) 아래에서 다시 읽어 합친다.
        let ours = saved.take().filter(|s| s.path == path && crate::storage::file_stamp(&path) == Some(s.stamp));
        if ours.as_ref().is_some_and(|s| s.digest == digest) {
            *saved = ours;
            return Ok(());
        }

        // 동시 실행 프로세스가 먼저 저장한 체크포인트를 보존한다(우리 스택/삭제 목록에 없는 id 만 앞세워 병합).
        let open = crate::p19_undo::UndoStatus::Open.as_str();
        let (others, disk_refs, disk_open_refs) = match ours {
            Some(s) if !s.merged_others => (Vec::new(), s.refs, s.open_refs),
            _ => {
                let (disk_cps, disk_redo) = read_undo_lists(&path);
                let refs = blob_refs(disk_cps.iter().chain(disk_redo.iter()));
                let open_refs = blob_refs(disk_cps.iter().chain(disk_redo.iter()).filter(|c| c.status == open));
                let known: HashSet<&str> = self.checkpoints.iter().chain(self.redo_stack.iter()).map(|c| c.id.as_str()).collect();
                let others: Vec<Checkpoint> = disk_cps
                    .into_iter()
                    .filter(|c| !known.contains(c.id.as_str()) && !self.removed_ids.contains(&c.id) && !c.files.is_empty())
                    .collect();
                (others, refs, open_refs)
            }
        };
        let merged: Vec<&Checkpoint> = others.iter().chain(own.iter().copied()).collect();

        // 체크포인트 수/전체 JSON 크기 상한 (BUG-050) — 오래된 redo 부터, 그다음 오래된 체크포인트를 뺀다.
        let mut cps = newest(&merged, MAX_CHECKPOINTS_KEPT);
        let limit = MAX_UNDO_JSON_BYTES as u64;
        // 합친 것이 없으면 지문을 잴 때의 길이가 곧 상한이다 — 넉넉하면 다시 재지 않는다.
        let mut size = if others.is_empty() && digest.1 <= limit {
            digest.1
        } else {
            json_digest(&UndoDocRef { checkpoints: cps, redo, last_aborted_note: note })?.1
        };
        while size > limit && (!redo.is_empty() || cps.len() > 1) {
            let list = if redo.is_empty() { &mut cps } else { &mut redo };
            // 항목과 그 뒤의 쉼표만큼 준다(마지막 하나는 쉼표가 없다).
            size -= json_digest(list[0])?.1 + u64::from(list.len() > 1);
            *list = &list[1..];
        }

        // X-05: 호출마다 고유한 임시 이름과 교체 재시도가 있는 공용 기록기 — 같은 프로세스의 동시 저장이 서로의 임시 파일을
        // 밟지 않고, 끝내 못 바꾸면 부분 기록으로 덮지 않고 오류로 알린다.
        let doc = UndoDocRef { checkpoints: cps, redo, last_aborted_note: note };
        let stamp = crate::storage::atomic_write_with(&path, |w| Ok(serde_json::to_writer(w, &doc)?))?;

        // 이번 저장으로 참조가 끊기는 blob (`N-06`).
        let written = || cps.iter().chain(redo.iter()).copied();
        let refs = blob_refs(written());
        let mut dropped = blob_refs(self.checkpoints.iter().chain(self.redo_stack.iter()));
        dropped.extend(disk_refs);
        // 아직 열려 있는 체크포인트(다른 프로세스가 실행 중일 수 있다)가 가리키는 것은 남긴다.
        let mut referenced = blob_refs(self.checkpoints.iter().filter(|c| c.status == open));
        referenced.extend(disk_open_refs);
        referenced.extend(refs.iter().cloned());
        // 지금 단계가 끝나면 되돌려 놓을 수 있는 기록의 것.
        referenced.extend(self.step_prior.iter().flat_map(|(f, _)| [&f.before_blob, &f.after_blob]).flatten().cloned());
        collect_orphan_blobs(workspace, &referenced, &dropped);
        *saved = stamp.map(|stamp| SavedUndo {
            path,
            stamp,
            digest,
            merged_others: !others.is_empty(),
            open_refs: blob_refs(written().filter(|c| c.status == open)),
            refs,
            // 남의 것이 앞, 우리 것이 뒤라 우리 것 중 마지막 `cps.len()` 개까지가 들어갔다.
            left_out: own[..own.len().saturating_sub(cps.len())].iter().map(|c| c.id.clone()).collect(),
        });
        Ok(())
    }

    /// JSON 직렬화 — 테스트/이벤트.
    pub fn to_json(&self) -> Value {
        json!({ "checkpoints": self.checkpoints.len() })
    }
}

/// 스냅샷의 어느 쪽을 디스크에 적용할지 — undo(before) · redo(after).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotSide {
    Before,
    After,
}

/// 파일 변이 종류 — 원본 `RunMutationTracker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MutationKind {
    Create,
    Update,
    Delete,
}

/// 한 파일 변이 — 원본 `RunMutationTracker`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Mutation {
    pub path: String,
    pub kind: MutationKind,
    /// 실행 내 순서(0-based).
    pub seq: u32,
}

/// 실행 변경 트래커 — 원본 `RunMutationTracker`.
/// `UndoManager`(체크포인트) 와 별개로, 한 실행 중 파일 **변이**를
/// create/update/delete 로 세밀히 추적한다(변경 트래커 수준).
#[derive(Debug, Default)]
pub struct RunMutationTracker {
    mutations: Vec<Mutation>,
}

impl RunMutationTracker {
    pub fn new() -> Self {
        RunMutationTracker {
            mutations: Vec::new(),
        }
    }

    /// 쓰기 변이 기록 — `existed`(쓰기 전 파일 존재) 로 create/update 판정.
    pub fn track_write(&mut self, path: &str, existed: bool) {
        self.mutations.push(Mutation {
            path: path.to_string(),
            kind: if existed { MutationKind::Update } else { MutationKind::Create },
            seq: self.mutations.len() as u32,
        });
    }

    /// 삭제 변이 기록.
    pub fn track_delete(&mut self, path: &str) {
        self.mutations.push(Mutation {
            path: path.to_string(),
            kind: MutationKind::Delete,
            seq: self.mutations.len() as u32,
        });
    }

    /// 변이 목록.
    pub fn mutations(&self) -> &[Mutation] {
        &self.mutations
    }

    /// 요약 — 경로별 최종 변이 종류 + 총 변이 수.
    /// (같은 파일의 여러 변이 중 마지막이 최종 상태.)
    pub fn summary(&self) -> Vec<(String, MutationKind)> {
        let mut map: std::collections::BTreeMap<String, MutationKind> =
            std::collections::BTreeMap::new();
        for m in &self.mutations {
            map.insert(m.path.clone(), m.kind);
        }
        map.into_iter().collect()
    }

    pub fn len(&self) -> usize {
        self.mutations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }
}

/// 작업 폴더 밖 파일의 되돌리기 증명 — 공용 데이터 폴더에 둔다. 작업 폴더의 `undo.json` 은 저장소가
/// 심을 수 있어, 이 목록에 있는 내용만 폴더 밖에 쓴다 (SEC-C01).
fn outside_ledger_path(workspace: &Path) -> PathBuf {
    crate::session::workspace_dir(&workspace.to_string_lossy()).join("undo-outside.json")
}

const MAX_OUTSIDE_PROOFS: usize = 4_000;

fn read_outside_proofs(workspace: &Path) -> Vec<String> {
    crate::storage::read_json_or_backup(&outside_ledger_path(workspace))
}

/// "이 경로가 이 상태였다" 의 지문. `bytes` 가 없으면 파일이 없던 상태다.
fn outside_proof(abs: &Path, existed: Option<bool>, bytes: Option<&[u8]>) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(crate::workspace_guard::canonical_or_real(abs).to_string_lossy().as_bytes());
    h.update([0, existed.map_or(2, u8::from), u8::from(bytes.is_some()), 0]);
    h.update(bytes.unwrap_or_default());
    format!("{:x}", h.finalize())
}

/// 바이트 배열 → 원본과 같은 sha256 지문. None 은 그대로 (없음).
fn bytes_sha(bytes: Option<&[u8]>) -> Option<String> {
    let data = bytes?;
    if data.len() > MAX_SNAPSHOT_BYTES {
        return Some(format!("stat:{}", data.len()));
    }
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    Some(format!("sha256:{:x}", h.finalize()))
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    /// 49차 BUG-042: 0바이트 `undo.json` 은 "되돌릴 것 없음" 이 아니라 잃은 기록이다.
    #[test]
    fn an_empty_undo_file_is_reported() {
        let root = std::env::temp_dir().join(format!("connect-undo-blank-root-{}", uuid::Uuid::new_v4()));
        let _root = crate::session::TestRootGuard::set(&root);
        let ws = std::env::temp_dir().join(format!("connect-undo-blank-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        let path = crate::storage::path(&ws, "undo.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        let _ = UndoManager::load(&ws);
        let shown = path.display().to_string();
        assert!(crate::storage::damage_notices_seen().iter().any(|m| m.contains(&shown)));
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&root);
    }

    use super::*;

    /// M-1: 절대·드라이브·`..` 경로가 백업 폴더 밖(=원본 파일)을 가리키지 않는다.
    #[test]
    fn conflict_backup_rel_never_escapes_the_backup_root() {
        let root = Path::new("bak_root");
        for p in [
            "src/a.txt",
            "/etc/hosts",
            "C:\\Users\\x\\a.txt",
            "../../outside.txt",
            "\\\\server\\share\\f.txt",
            "",
        ] {
            let rel = conflict_backup_rel(p);
            assert!(rel.is_relative(), "{p} -> {rel:?}");
            assert!(
                rel.components().all(|c| matches!(c, std::path::Component::Normal(_))),
                "{p} -> {rel:?}"
            );
            assert!(root.join(&rel).starts_with(root), "{p}");
        }
        assert_eq!(conflict_backup_rel("src/a.txt"), PathBuf::from("src/a.txt"));
        // 같은 끝 이름이라도 상대 경로와 외부 절대 경로는 서로 다른 백업 파일이 된다.
        assert_ne!(conflict_backup_rel("/x/a.txt"), conflict_backup_rel("x/a.txt"));
    }

    #[test]
    fn record_and_rewind_restores() {
        let dir = std::env::temp_dir().join(format!("connect-undo-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("a.txt");
        std::fs::write(&file, "original").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&file, "changed").unwrap();
        um.record_after("a.txt");
        um.commit(&id);

        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rewind_new_file_deletes() {
        let dir = std::env::temp_dir().join(format!("connect-undo-new-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("new.txt");

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("new.txt"); // before=None (없음)
        std::fs::write(&file, "created").unwrap();
        um.record_after("new.txt");
        um.commit(&id);

        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored, vec!["new.txt".to_string()]);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// TOOL-03: 복원에 실패하면 알리고, 하나도 못 했으면 체크포인트를 옮기지 않는다.
    #[test]
    fn tool03_a_failed_restore_is_reported_and_keeps_the_checkpoint() {
        fn set_readonly(path: &Path, on: bool) {
            let mut perm = std::fs::metadata(path).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(path, perm).unwrap();
        }
        let dir = std::env::temp_dir().join(format!("connect-undo-ro-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "original").unwrap();
        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&file, "changed").unwrap();
        um.record_after("a.txt");
        um.commit(&id);

        set_readonly(&file, true);
        let err = um.rewind_last(None).expect_err("a locked file is not a successful undo");
        assert!(err["reason"].as_str().unwrap().contains("a.txt"), "{err}");
        assert_eq!((um.checkpoints.len(), um.redo_stack.len()), (1, 0));
        set_readonly(&file, false);
        assert_eq!(um.rewind_last(None).unwrap(), vec!["a.txt".to_string()]);

        set_readonly(&file, true);
        let err = um.redo_last(None).expect_err("a locked file is not a successful redo");
        assert!(err["reason"].as_str().unwrap().contains("a.txt"), "{err}");
        assert_eq!((um.checkpoints.len(), um.redo_stack.len()), (0, 1));
        set_readonly(&file, false);
        assert_eq!(um.redo_last(None).unwrap(), vec!["a.txt".to_string()]);

        // 일부만 실패하면 나머지는 되돌리고 실패한 파일을 안내에 싣는다.
        let locked = dir.join("b.txt");
        std::fs::write(&locked, "b0").unwrap();
        let id = um.start_prompt();
        for name in ["a.txt", "b.txt"] {
            um.record_before(name);
            std::fs::write(dir.join(name), "next").unwrap();
            um.record_after(name);
        }
        um.commit(&id);
        set_readonly(&locked, true);
        assert_eq!(um.rewind_last(None).unwrap(), vec!["a.txt".to_string()]);
        let note = um.take_undo_notice().expect("the failed file is named");
        assert!(note.contains("b.txt"), "{note}");
        set_readonly(&locked, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn set_readonly(path: &Path, on: bool) {
        let mut perm = std::fs::metadata(path).unwrap().permissions();
        perm.set_readonly(on);
        std::fs::set_permissions(path, perm).unwrap();
    }

    /// 실행 한 번이 파일 몇 개를 고친 것처럼 기록한다.
    fn write_turn(um: &mut UndoManager, dir: &Path, files: &[(&str, &str)]) {
        let id = um.start_prompt();
        for (name, body) in files {
            um.record_before(name);
            std::fs::write(dir.join(name), body).unwrap();
            um.record_after(name);
        }
        um.commit(&id);
    }

    /// x(앞 실행), a·b(뒤 실행)를 고친 작업 폴더.
    fn two_turns(tag: &str) -> (PathBuf, UndoManager) {
        let dir = temp_ws(tag);
        for (name, body) in [("x.txt", "x0"), ("a.txt", "a0"), ("b.txt", "b0")] {
            std::fs::write(dir.join(name), body).unwrap();
        }
        let mut um = UndoManager::new(&dir);
        write_turn(&mut um, &dir, &[("x.txt", "x1")]);
        write_turn(&mut um, &dir, &[("a.txt", "a1"), ("b.txt", "b1")]);
        (dir, um)
    }

    fn contents(dir: &Path, names: &[&str]) -> Vec<String> {
        names.iter().map(|n| std::fs::read_to_string(dir.join(n)).unwrap()).collect()
    }

    /// T1: 일부 파일만 되돌리거나 다시 했으면 남은 파일의 기록은 제자리에 둔다 — 통째로 넘기면 다음 Undo 가 그 앞 실행을 되돌린다.
    #[test]
    fn t1_a_partly_failed_undo_or_redo_keeps_only_the_failed_files_for_retry() {
        let (dir, mut um) = two_turns("t1");
        set_readonly(&dir.join("b.txt"), true);
        assert_eq!(um.rewind_last(None).unwrap(), vec!["a.txt".to_string()]);
        set_readonly(&dir.join("b.txt"), false);
        assert_eq!(um.rewind_last(None).unwrap(), vec!["b.txt".to_string()], "the retry must not reach the earlier run");
        assert_eq!(contents(&dir, &["x.txt", "a.txt", "b.txt"]), ["x1", "a0", "b0"]);

        // 다시 하기도 같다 — 다시 적용하지 못한 파일은 redo 에 남는다.
        for (name, body) in [("c.txt", "c0"), ("d.txt", "d0")] {
            std::fs::write(dir.join(name), body).unwrap();
        }
        write_turn(&mut um, &dir, &[("c.txt", "c1"), ("d.txt", "d1")]);
        um.rewind_last(None).unwrap();
        set_readonly(&dir.join("d.txt"), true);
        assert_eq!(um.redo_last(None).unwrap(), vec!["c.txt".to_string()]);
        let note = um.take_undo_notice().expect("the failed file is named");
        assert!(note.contains("d.txt"), "{note}");
        set_readonly(&dir.join("d.txt"), false);
        assert_eq!(um.redo_last(None).unwrap(), vec!["d.txt".to_string()]);
        assert_eq!(contents(&dir, &["c.txt", "d.txt"]), ["c1", "d1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T1: 한 파일은 충돌하고 나머지는 잠겼으면 되돌린 것이 없다 — "일부 파일만 되돌렸습니다" 라고 하지 않는다.
    #[test]
    fn t1_a_conflict_plus_a_locked_file_does_not_claim_a_partial_undo() {
        let (dir, mut um) = two_turns("t1-none");
        std::fs::write(dir.join("a.txt"), "typed by the user").unwrap();
        set_readonly(&dir.join("b.txt"), true);
        let blocked = um.rewind_last(None).unwrap_err();
        let reason = blocked["reason"].as_str().unwrap();
        assert_eq!(blocked["partialRestored"], json!([]), "{blocked}");
        assert!(reason.contains("a.txt") && !reason.contains("일부 파일만") && !reason.contains("Only some"), "{blocked}");
        assert!(um.take_undo_notice().expect("the locked file is named").contains("b.txt"));
        set_readonly(&dir.join("b.txt"), false);
        let partly = um.rewind_last(None).unwrap_err()["reason"].as_str().unwrap().to_string();
        assert!(partly.contains("일부 파일만") || partly.contains("Only some"), "{partly}");
        assert_eq!(contents(&dir, &["a.txt", "b.txt"]), ["typed by the user", "b0"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T1: 강제 되돌리기도 같다.
    #[test]
    fn t1_a_partly_failed_forced_undo_keeps_the_failed_file() {
        let (dir, mut um) = two_turns("t1-force");
        std::fs::write(dir.join("a.txt"), "typed by the user").unwrap();
        set_readonly(&dir.join("b.txt"), true);
        let (restored, backup) = um.rewind_with_override_detail(None, true, false).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert!(backup.is_some());
        set_readonly(&dir.join("b.txt"), false);
        assert_eq!(um.rewind_last(None).unwrap(), vec!["b.txt".to_string()]);
        assert_eq!(contents(&dir, &["x.txt", "a.txt", "b.txt"]), ["x1", "a0", "b0"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--skip` 계약: 충돌이 아니면 되돌릴 수 있는 것은 되돌리고, 못 되돌린 파일은 버려 앞 실행의 되돌리기를 막지 않는다.
    #[test]
    fn t1_skip_restores_what_it_can_and_drops_the_rest() {
        let (dir, mut um) = two_turns("t1-skip");
        set_readonly(&dir.join("b.txt"), true);
        let (restored, _) = um.rewind_with_override_detail(None, false, true).expect("a locked file does not block --skip");
        assert_eq!(restored, vec!["a.txt".to_string()]);
        let note = um.take_undo_notice().expect("the skipped file is named");
        assert!(note.contains("b.txt"), "{note}");
        assert_eq!(um.rewind_last(None).unwrap(), vec!["x.txt".to_string()], "the earlier run is reachable");

        // 하나도 못 되돌리면 빈 결과로 버린다 — 저장했다 다시 읽어도 되살아나지 않는다.
        set_readonly(&dir.join("b.txt"), false);
        write_turn(&mut um, &dir, &[("x.txt", "x2")]);
        write_turn(&mut um, &dir, &[("b.txt", "b2")]);
        um.save(&dir).unwrap();
        set_readonly(&dir.join("b.txt"), true);
        assert_eq!(um.rewind_with_override_detail(None, false, true).unwrap(), (vec![], None));
        assert!(um.take_undo_notice().expect("the skipped file is named").contains("b.txt"));
        um.save(&dir).unwrap();
        let mut reloaded = UndoManager::load(&dir);
        assert_eq!(reloaded.rewind_last(None).unwrap(), vec!["x.txt".to_string()], "the dropped record stays dropped");
        assert_eq!(contents(&dir, &["b.txt"]), ["b2"]);
        set_readonly(&dir.join("b.txt"), false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T9: 현재 내용을 보관하지 못해 그대로 둔 파일은 실패다 — 되돌렸다고 넘기지 않고 다시 시도할 수 있게 남긴다.
    #[test]
    fn t9_a_file_that_cannot_be_backed_up_counts_as_a_failure() {
        let dir = temp_ws("t9");
        std::fs::write(dir.join("mine.txt"), "v1\n").unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Start-Sleep 4");
        std::fs::write(dir.join("mine.txt"), "v2\n").unwrap();
        um.record_bash_diff(&pre);
        um.commit_open();
        // 백업 폴더 자리에 파일을 둬 보관이 실패하게 한다.
        let blocker = crate::storage::root(&dir).join("undo-backup");
        std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        std::fs::write(&blocker, b"not a folder").unwrap();
        let err = um.rewind_last(None).expect_err("nothing was restored");
        let reason = err["reason"].as_str().unwrap();
        assert!(reason.contains("mine.txt"), "{err}");
        // 까닭은 잠금이 아니라 보관 실패다 — 화면이 이 글만 보여 준다.
        assert!(reason.starts_with(&unbacked_note(&["mine.txt".into()])), "{err}");
        assert!(!reason.contains(&restore_failed_note(&["mine.txt".into()])), "{err}");
        assert!(um.take_undo_notice().is_none(), "the reason already says it");
        assert_eq!(contents(&dir, &["mine.txt"]), ["v2\n"]);
        std::fs::remove_file(&blocker).unwrap();
        assert_eq!(um.rewind_last(None).unwrap(), vec!["mine.txt".to_string()]);
        assert_eq!(contents(&dir, &["mine.txt"]), ["v1\n"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T5: 이미 원래 내용이라 손대지 않은 파일까지 "되돌렸습니다" 라고 하지 않는다.
    #[test]
    fn t5_a_shell_change_that_is_already_back_is_not_reported_as_restored() {
        let dir = temp_ws("t5");
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        write("a.txt", "v1\n");
        write("b.txt", "v1\n");
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Start-Sleep 4");
        write("a.txt", "v2\n");
        write("b.txt", "v2\n");
        um.record_bash_diff(&pre);
        um.commit_open();
        write("b.txt", "v1\n");
        assert_eq!(um.rewind_last(None).unwrap(), vec!["a.txt".to_string()]);
        let notice = um.take_undo_notice().expect("a restored shell change is explained");
        assert!(notice.contains("a.txt") && !notice.contains("b.txt"), "{notice}");
        assert_eq!(contents(&dir, &["a.txt", "b.txt"]), ["v1\n", "v1\n"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_rewind_noop() {
        let dir = std::env::temp_dir().join(format!("connect-undo-empty-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut um = UndoManager::new(&dir);
        assert!(um.rewind_last(None).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-08 (p9) — 원본 planRestore + 충돌 게이트 배선 검증.
    /// 커밋된 체크포인트는 되감기고, 실행 뒤에 파일이 바뀐 체크포인트는 막힌다.
    #[test]
    fn rewind_goes_through_plan_restore_and_conflict_gate() {
        let dir = std::env::temp_dir().join(format!("connect-undo-g08-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), "original").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&file_in(&dir, "a.txt"), "run wrote this").unwrap();
        um.record_after("a.txt");
        um.commit(&id);
        assert_eq!(um.checkpoints[0].status, "committed");

        // 사용자가 실행 뒤에 그 파일을 고쳤다 → 원본 규칙대로 충돌 (되감지 않는다).
        std::fs::write(file_in(&dir, "a.txt"), "user edited after").unwrap();
        let blocked = um.rewind_last(None).unwrap_err();
        assert_eq!(blocked["blocked"], true);
        assert!(blocked["reason"].as_str().unwrap().contains("changed after this run"));
        // 체크포인트는 그대로 있고 상태도 그대로.
        assert_eq!(um.checkpoints.len(), 1);
        assert_eq!(um.checkpoints[0].status, "committed");

        // 파일이 체크포인트의 after 와 같아지면 (누가 고쳤든 atTarget → 할 일 없음)
        // 되감기가 통과한다 (원본 M-5: 이미 목표와 같은 파일은 충돌이 아니다).
        std::fs::write(file_in(&dir, "a.txt"), "run wrote this").unwrap();
        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(file_in(&dir, "a.txt")).unwrap(), "original");
        // 상태 전이: undone 스택 → /redo 로 되살린다.
        assert!(um.checkpoints.is_empty());
        assert_eq!(um.redo_stack.len(), 1);
        assert_eq!(um.redo_stack[0].status, "undone");
        let restored = um.redo_last(None).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(file_in(&dir, "a.txt")).unwrap(), "run wrote this");
        assert_eq!(um.checkpoints[0].status, "redone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn file_in(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        dir.join(name)
    }

    #[test]
    fn mutation_tracker_kinds_and_summary() {
        let mut t = RunMutationTracker::new();
        t.track_write("a.txt", false); // create
        t.track_write("a.txt", true); // update (같은 파일)
        t.track_write("b.txt", false); // create
        t.track_delete("b.txt"); // delete
        assert_eq!(t.len(), 4);
        assert_eq!(t.mutations()[0].kind, MutationKind::Create);
        assert_eq!(t.mutations()[1].kind, MutationKind::Update);
        assert_eq!(t.mutations()[3].kind, MutationKind::Delete);
        // 요약 — 경로별 최종 변이: a=Update, b=Delete.
        let s = t.summary();
        assert_eq!(s, vec![
            ("a.txt".to_string(), MutationKind::Update),
            ("b.txt".to_string(), MutationKind::Delete),
        ]);
        assert!(RunMutationTracker::new().is_empty());
    }

    #[test]
    fn commit_open_drops_unchanged_and_empty_checkpoints() {
        let dir = std::env::temp_dir().join(format!("connect-undo-pol-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("blocked.txt");
        std::fs::write(&file, "V1").unwrap();

        let mut um = UndoManager::new(&dir);
        let _id = um.start_prompt();
        um.record_before("blocked.txt");
        // Write failed: content still "V1". Simulate discard_file_if_unchanged OR record_after(V1).
        um.record_after("blocked.txt");
        um.commit_open();
        assert!(um.checkpoints().is_empty(), "변동 없는 체크포인트는 커밋되지 않아야 한다");

        let _id2 = um.start_prompt();
        um.record_before("blocked.txt");
        um.discard_file_if_unchanged("blocked.txt");
        um.commit_open();
        assert!(um.checkpoints().is_empty(), "실패한 쓰기로 열린 빈 체크포인트는 제거되어야 한다");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rewind_preserves_cp949_and_utf16_bytes_and_never_deletes_unreadable() {
        let dir = std::env::temp_dir().join(format!("connect-undo-bin-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        // CP949 ("가나다") + UTF-16LE BOM ("Hi") raw bytes
        let cp949_bytes: Vec<u8> = vec![0xB0, 0xA1, 0xB3, 0xAA, 0xB4, 0xD9];
        let utf16_bytes: Vec<u8> = vec![0xFF, 0xFE, b'H', 0x00, b'i', 0x00];
        std::fs::write(dir.join("cp949.txt"), &cp949_bytes).unwrap();
        std::fs::write(dir.join("u16.txt"), &utf16_bytes).unwrap();
        std::fs::write(dir.join("unreadable.txt"), b"keep-me-forever").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("cp949.txt");
        um.record_before("u16.txt");
        std::fs::write(dir.join("cp949.txt"), b"overwritten").unwrap();
        std::fs::write(dir.join("u16.txt"), b"overwritten2").unwrap();
        um.record_after("cp949.txt");
        um.record_after("u16.txt");
        um.commit(&id);

        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(std::fs::read(dir.join("cp949.txt")).unwrap(), cp949_bytes);
        assert_eq!(std::fs::read(dir.join("u16.txt")).unwrap(), utf16_bytes);

        // BUG-001 guard: a snapshot with before_existed=Some(true) and unreadable=true MUST NOT delete the file!
        let mut um2 = UndoManager::new(&dir);
        let snap = FileSnapshot {
            path: "unreadable.txt".into(),
            before: None,
            after: Some("modified".into()),
            before_b64: None,
            after_b64: None,
            before_existed: Some(true),
            after_existed: Some(true),
            before_blob: None,
            after_blob: None,
            unreadable: true,
            unreadable_reason: None,
            shell: false,
        };
        std::fs::write(dir.join("unreadable.txt"), b"modified").unwrap();
        let cp = Checkpoint {
            id: "cp-unreadable".into(),
            files: vec![snap],
            createdAt: now(),
            status: "committed".into(),
            session_id: String::new(),
            owner_pid: Some(std::process::id()),
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        };
        um2.checkpoints.push(cp);
        let _ = um2.rewind_last(None);
        assert!(dir.join("unreadable.txt").exists(), "unreadable existing file must NEVER be deleted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_save_merges_checkpoints_and_caps_history() {
        let dir = std::env::temp_dir().join(format!("connect-undo-merge-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), "0").unwrap();
        std::fs::write(dir.join("b.txt"), "0").unwrap();

        let mut um1 = UndoManager::load(&dir);
        let mut um2 = UndoManager::load(&dir);

        let id1 = um1.start_prompt();
        um1.record_before("a.txt");
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        um1.record_after("a.txt");
        um1.commit(&id1);
        um1.save(&dir).unwrap();

        let id2 = um2.start_prompt();
        um2.record_before("b.txt");
        std::fs::write(dir.join("b.txt"), "2").unwrap();
        um2.record_after("b.txt");
        um2.commit(&id2);
        um2.save(&dir).unwrap();

        let reloaded = UndoManager::load(&dir);
        assert_eq!(reloaded.checkpoints.len(), 2, "concurrent saves must merge both checkpoints");

        // Cap check (BUG-050): >30 checkpoints pruned cleanly
        let mut um_cap = UndoManager::new(&dir);
        for i in 0..35 {
            let cid = um_cap.start_prompt();
            um_cap.record_before("a.txt");
            std::fs::write(dir.join("a.txt"), format!("v{i}")).unwrap();
            um_cap.record_after("a.txt");
            um_cap.commit(&cid);
        }
        um_cap.save(&dir).unwrap();
        let reloaded_cap = UndoManager::load(&dir);
        assert!(reloaded_cap.checkpoints.len() <= MAX_CHECKPOINTS_KEPT);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 파일 하나를 바꾸고 커밋한 체크포인트를 더한다.
    fn add_change(um: &mut UndoManager, dir: &Path, file: &str, content: &str) -> String {
        let id = um.start_prompt();
        um.record_before(file);
        std::fs::write(dir.join(file), content).unwrap();
        um.record_after(file);
        um.commit(&id);
        id
    }

    /// `undo.json` 안에서 큰 기록 하나. 큰 본문은 blob 으로 빠지므로(49차 BUG-086) 기록에 남는 글(`bulk`)로 크기를 만든다.
    fn add_large_record(um: &mut UndoManager, dir: &Path, file: &str, content: &str, bulk: String) -> String {
        let id = add_change(um, dir, file, content);
        um.checkpoints.last_mut().unwrap().files[0].unreadable_reason = Some(bulk);
        id
    }

    fn save_test_dir(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("connect-undo-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = crate::storage::path(&dir, "undo.json");
        (dir, file)
    }

    fn saved_ids(dir: &Path) -> Vec<String> {
        UndoManager::load(dir).checkpoints.iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn an_unchanged_save_leaves_the_file_alone_but_restores_a_missing_one() {
        let (dir, file) = save_test_dir("skip");
        let mut um = UndoManager::new(&dir);
        let first = add_change(&mut um, &dir, "a.txt", "1");
        um.save(&dir).unwrap();
        // 파일을 다시 쓰면 이 표식(수정 시각)이 사라진다.
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        um.saved.lock().unwrap().as_mut().unwrap().stamp = crate::storage::file_stamp(&file).unwrap();
        um.save(&dir).unwrap();
        assert!(file.metadata().unwrap().modified().unwrap() < SystemTime::now() - Duration::from_secs(1800), "nothing changed, so nothing is written");

        // 상태가 바뀌면 쓴다 — 체크포인트, 중지 안내 모두.
        um.mark_aborted_without_changes("stopped");
        um.save(&dir).unwrap();
        assert_eq!(UndoManager::load(&dir).last_aborted_note.as_deref(), Some("stopped"));
        let second = add_change(&mut um, &dir, "a.txt", "2");
        um.save(&dir).unwrap();
        assert_eq!(saved_ids(&dir), [first.clone(), second.clone()]);

        std::fs::remove_file(&file).unwrap();
        um.save(&dir).unwrap();
        assert_eq!(saved_ids(&dir), [first, second], "a file that disappeared is written again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checkpoints_of_another_window_survive_every_later_save() {
        let (dir, _) = save_test_dir("windows");
        let mut mine = UndoManager::new(&dir);
        let mut other = UndoManager::new(&dir);
        let m1 = add_change(&mut mine, &dir, "a.txt", "m1");
        mine.save(&dir).unwrap();
        let o1 = add_change(&mut other, &dir, "b.txt", "o1");
        other.save(&dir).unwrap();
        // 내 상태는 그대로지만 파일은 다른 창이 바꿨다 — 덮어써도, 건너뛰어도 둘 다 남아야 한다.
        mine.save(&dir).unwrap();
        assert_eq!(HashSet::from_iter(saved_ids(&dir)), HashSet::from([m1.clone(), o1.clone()]));
        // 남의 기록을 합쳐 쓴 뒤 이어지는 저장들.
        let m2 = add_change(&mut mine, &dir, "a.txt", "m2");
        mine.save(&dir).unwrap();
        let m3 = add_change(&mut mine, &dir, "a.txt", "m3");
        mine.save(&dir).unwrap();
        let o2 = add_change(&mut other, &dir, "b.txt", "o2");
        other.save(&dir).unwrap();
        assert_eq!(HashSet::from_iter(saved_ids(&dir)), HashSet::from([m1, m2, m3, o1, o2]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oversized_history_drops_the_oldest_until_it_fits() {
        let (dir, file) = save_test_dir("size");
        let mut um = UndoManager::new(&dir);
        // 한 번에 400KB × 2(전·후) — 12개면 9MB 를 넘고 16개면 10MB 상한을 넘는다. 이스케이프로 길이가 달라지는 글자도 섞는다.
        let ids: Vec<String> = (0..16).map(|i| add_large_record(&mut um, &dir, "big.txt", &format!("{i}"), format!("{i}\"\n한{}", "y".repeat(800_000)))).collect();
        um.save(&dir).unwrap();
        let len = file.metadata().unwrap().len() as usize;
        assert!(len <= MAX_UNDO_JSON_BYTES && len + 820_000 > MAX_UNDO_JSON_BYTES, "kept as many as fit: {len}");
        let kept = saved_ids(&dir);
        assert!(kept.len() > 1 && kept == ids[ids.len() - kept.len()..], "the newest are kept, in order");
        // 되감은 것이 있으면 redo 부터 뺀다.
        let last = um.checkpoints.pop().unwrap();
        um.redo_stack.push(last);
        um.save(&dir).unwrap();
        assert!(file.metadata().unwrap().len() as usize <= MAX_UNDO_JSON_BYTES);
        assert!(UndoManager::load(&dir).redo_stack.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_lived_manager_keeps_only_what_the_file_keeps() {
        let (dir, _) = save_test_dir("bounded");
        let mut um = UndoManager::new(&dir);
        // 개수 상한.
        for i in 0..MAX_CHECKPOINTS_KEPT + 8 {
            add_change(&mut um, &dir, "a.txt", &format!("v{i}"));
            um.save(&dir).unwrap();
        }
        assert!(um.checkpoints.len() <= MAX_CHECKPOINTS_KEPT + 1, "{}", um.checkpoints.len());
        // 크기 상한 — 앞뒤 본문을 합쳐 한 건이 약 1MB 라 파일에는 열 건이 못 들어간다.
        for i in 0..20 {
            add_large_record(&mut um, &dir, "big.txt", &format!("{i:02}"), "y".repeat(1_000_000));
            um.save(&dir).unwrap();
        }
        let on_disk = saved_ids(&dir);
        assert!(on_disk.len() < 20, "the size limit applies: {}", on_disk.len());
        assert!(um.checkpoints.len() <= on_disk.len() + 1, "{} kept, {} on disk", um.checkpoints.len(), on_disk.len());
        // 남은 것은 파일의 것과 같고, 최근 것부터 차례로 되돌려진다.
        let newest_content = std::fs::read_to_string(dir.join("big.txt")).unwrap();
        assert!(newest_content.starts_with("19"));
        um.rewind_last(None).unwrap();
        assert!(std::fs::read_to_string(dir.join("big.txt")).unwrap().starts_with("18"));
        um.save(&dir).unwrap();
        // 되돌린 것은 다음 실행이 시작돼도 다시 적용할 수 있다.
        um.start_prompt();
        um.drop_last_checkpoint();
        um.redo_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("big.txt")).unwrap(), newest_content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_and_partly_damaged_files_are_still_read_and_merged() {
        let (dir, file) = save_test_dir("legacy");
        let mut um = UndoManager::new(&dir);
        let id = add_change(&mut um, &dir, "a.txt", "1");
        let list = serde_json::to_value(&um.checkpoints).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for (name, doc) in [
            ("array", list.clone()),
            ("pretty object", json!({ "checkpoints": list, "redo": [], "lastAbortedNote": "  " })),
            ("bad redo", json!({ "checkpoints": list, "redo": "?" })),
            ("bad note", json!({ "checkpoints": list, "lastAbortedNote": 3 })),
        ] {
            std::fs::write(&file, format!("\u{feff}{}", serde_json::to_string_pretty(&doc).unwrap())).unwrap();
            let loaded = UndoManager::load(&dir);
            assert_eq!(loaded.checkpoints.len(), 1, "{name}");
            assert!(loaded.last_aborted_note.is_none(), "{name}");
        }
        std::fs::write(&file, json!({ "checkpoints": list, "redo": "?" }).to_string()).unwrap();
        let mut fresh = UndoManager::new(&dir);
        let mine = add_change(&mut fresh, &dir, "a.txt", "2");
        fresh.save(&dir).unwrap();
        assert_eq!(saved_ids(&dir), [id, mine]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_conflict_and_rewind_with_override_force_and_skip() {
        let dir = std::env::temp_dir().join(format!("connect-undo-part-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), "A0").unwrap();
        std::fs::write(dir.join("b.txt"), "B0").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        um.record_before("b.txt");
        std::fs::write(dir.join("a.txt"), "A1").unwrap();
        std::fs::write(dir.join("b.txt"), "B1").unwrap();
        um.record_after("a.txt");
        um.record_after("b.txt");
        um.commit(&id);

        // External edit touches b.txt only
        std::fs::write(dir.join("b.txt"), "B_EXTERNAL").unwrap();
        let err = um.rewind_last(None).unwrap_err();
        assert_eq!(err["blocked"], true);
        // Partial restore already reverted clean a.txt!
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "A0");
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "B_EXTERNAL");

        // Skip keeps external b.txt and finishes checkpoint
        let skipped_res = um.rewind_with_override(Some(&id), false, true).unwrap();
        assert!(skipped_res.contains(&"a.txt".to_string()) || skipped_res.is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "B_EXTERNAL");

        // Fresh checkpoint + external conflict -> force=true overwrites external change
        let id2 = um.start_prompt();
        um.record_before("b.txt");
        std::fs::write(dir.join("b.txt"), "B2").unwrap();
        um.record_after("b.txt");
        um.commit(&id2);
        std::fs::write(dir.join("b.txt"), "B_EXTERNAL2").unwrap();
        assert_eq!(um.rewind_last(None).unwrap_err()["blocked"], true);
        let forced = um.rewind_with_override(Some(&id2), true, false).unwrap();
        assert!(forced.contains(&"b.txt".to_string()));
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "B_EXTERNAL");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dead_pid_open_checkpoint_promoted_over_older_committed() {
        let dir = std::env::temp_dir().join(format!("connect-undo-deadpid-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), "v2").unwrap();

        let mut um = UndoManager::new(&dir);
        um.checkpoints.push(Checkpoint {
            id: "cp-old-committed".into(),
            files: vec![FileSnapshot {
                path: "a.txt".into(),
                before: Some("v0".into()),
                after: Some("v1".into()),
                before_b64: None,
                after_b64: None,
                before_existed: Some(true),
                after_existed: Some(true),
                before_blob: None,
                after_blob: None,
                unreadable: false,
                unreadable_reason: None,
                shell: false,
            }],
            createdAt: "100".into(),
            status: "committed".into(),
            session_id: String::new(),
            owner_pid: Some(std::process::id()),
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        });
        um.checkpoints.push(Checkpoint {
            id: "cp-dead-open".into(),
            files: vec![FileSnapshot {
                path: "a.txt".into(),
                before: Some("v1".into()),
                after: Some("v2".into()),
                before_b64: None,
                after_b64: None,
                before_existed: Some(true),
                after_existed: Some(true),
                before_blob: None,
                after_blob: None,
                unreadable: false,
                unreadable_reason: None,
                shell: false,
            }],
            createdAt: "200".into(),
            status: "open".into(),
            session_id: String::new(),
            owner_pid: Some(999_999),
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        });
        um.save(&dir).unwrap();

        let reloaded = UndoManager::load(&dir);
        let picked = reloaded.select_target("undo", None).expect("dead-pid checkpoint must be selectable");
        assert_eq!(picked.id, "cp-dead-open");
        assert_eq!(picked.status, "committed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn force_rewind_backs_up_conflict_and_redo_restores_user_edits() {
        let dir = std::env::temp_dir().join(format!("connect-undo-bakredo-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), "BASE").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(dir.join("a.txt"), "AGENT").unwrap();
        um.record_after("a.txt");
        um.commit(&id);

        // External user edit
        std::fs::write(dir.join("a.txt"), "USER_MOD").unwrap();
        let (restored, bak_rel) = um.rewind_with_override_detail(None, true, false).unwrap();
        assert!(restored.contains(&"a.txt".to_string()));
        let rel = bak_rel.expect("force overwrite of conflicted file must create backup path");
        assert_eq!(std::fs::read_to_string(dir.join(&rel).join("a.txt")).unwrap(), "USER_MOD");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "BASE");

        // Redo restores the backed-up user modification
        let redone = um.redo_last(None).unwrap();
        assert!(redone.contains(&"a.txt".to_string()));
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "USER_MOD");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bash_workspace_snapshot_records_create_modify_delete() {
        let dir = std::env::temp_dir().join(format!("connect-undo-bash-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("keep_mod.txt"), "BEFORE").unwrap();
        std::fs::write(dir.join("del_me.txt"), "GONER").unwrap();

        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("");

        std::fs::write(dir.join("keep_mod.txt"), "AFTER").unwrap();
        std::fs::remove_file(dir.join("del_me.txt")).unwrap();
        std::fs::write(dir.join("created.txt"), "NEW").unwrap();

        let diff_count = um.record_bash_diff(&pre);
        assert_eq!(diff_count, 3);
        um.commit_open();

        let rewound = um.rewind_last(None).unwrap();
        assert_eq!(rewound.len(), 3);
        assert_eq!(std::fs::read_to_string(dir.join("keep_mod.txt")).unwrap(), "BEFORE");
        assert_eq!(std::fs::read_to_string(dir.join("del_me.txt")).unwrap(), "GONER");
        assert!(!dir.join("created.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/02 §A.3(2026-12-05): 메타데이터(길이·mtime)가 같아도 "같은 초" 안에서 다시 쓰여진
    /// 파일(해상도 경계)은 여전히 실제 내용 비교로 잡아야 한다 — mtime 을 똑같이 맞춰도 놓치면
    /// 안 된다.
    #[test]
    fn same_second_content_change_with_identical_len_and_mtime_is_still_caught() {
        let dir = std::env::temp_dir().join(format!("connect-undo-mtimeedge-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("race.txt");
        std::fs::write(&file, "AAAAA").unwrap();

        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("");
        let original_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();

        // 길이·mtime 을 똑같이 유지한 채 내용만 바꾼다(해상도 경계를 흉내낸다).
        std::fs::write(&file, "BBBBB").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(original_mtime)
            .unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), original_mtime);

        let diff_count = um.record_bash_diff(&pre);
        assert_eq!(diff_count, 1, "메타데이터가 같아도 내용이 바뀐 파일은 기록돼야 한다");
        um.commit_open();

        let rewound = um.rewind_last(None).unwrap();
        assert_eq!(rewound, vec!["race.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "AAAAA");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/02 §A.3(2026-12-05): `walk_workspace_for_bash` 가 `ignore::WalkBuilder` 로 바뀌며
    /// `.gitignore` 가 가리키는 디렉터리도 하드코딩된 8개 이름처럼 걸러낸다 — 그 안에서 일어난
    /// 변경은 Undo 추적 대상이 아니다(기존 하드코딩 스킵 디렉터리와 같은 전제).
    #[test]
    fn a_custom_gitignored_directory_outside_the_hardcoded_skip_list_is_not_tracked() {
        let dir = std::env::temp_dir().join(format!("connect-undo-gitignore-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(".gitignore"), "my_custom_cache/\n").unwrap();
        std::fs::create_dir_all(dir.join("my_custom_cache")).unwrap();
        std::fs::write(dir.join("my_custom_cache/ignored.txt"), "before").unwrap();
        std::fs::write(dir.join("tracked.txt"), "before").unwrap();

        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("");

        std::fs::write(dir.join("my_custom_cache/ignored.txt"), "after").unwrap();
        std::fs::write(dir.join("tracked.txt"), "after").unwrap();

        let diff_count = um.record_bash_diff(&pre);
        assert_eq!(diff_count, 1, "gitignore 된 디렉터리 안의 변경은 세지 않아야 한다");
        um.commit_open();

        let rewound = um.rewind_last(None).unwrap();
        assert_eq!(rewound, vec!["tracked.txt".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dir.join("my_custom_cache/ignored.txt")).unwrap(),
            "after",
            "gitignore 된 파일은 Undo 가 손대지 않아야 한다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_file_uses_external_blob_and_over_10mb_marks_unreadable() {
        let dir = std::env::temp_dir().join(format!("connect-undo-blob-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);

        let before_big = vec![b'A'; 600 * 1024];
        let after_big = vec![b'B'; 600 * 1024];
        std::fs::write(dir.join("big.bin"), &before_big).unwrap();

        let mut um = UndoManager::new(&dir);
        let id1 = um.start_prompt();
        um.record_before("big.bin");
        std::fs::write(dir.join("big.bin"), &after_big).unwrap();
        um.record_after("big.bin");
        um.commit(&id1);

        let cp = um.checkpoints().last().unwrap();
        assert!(cp.files[0].before_blob.is_some(), "512KB..10MB should spill to external blob");
        assert!(crate::storage::root(&dir).join("undo-blobs").is_dir());

        let rewound = um.rewind_last(None).unwrap();
        assert_eq!(rewound, vec!["big.bin".to_string()]);
        assert_eq!(std::fs::read(dir.join("big.bin")).unwrap(), before_big);

        // >10MB file marks unreadable with reason
        let huge = vec![b'H'; MAX_SNAPSHOT_BYTES + 128];
        std::fs::write(dir.join("huge.bin"), &huge).unwrap();
        um.start_prompt();
        um.record_before("huge.bin");
        let last_file = &um.checkpoints().last().unwrap().files[0];
        assert!(last_file.unreadable);
        assert!(last_file.unreadable_reason.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_is_refused_when_the_saved_blob_is_missing() {
        // plan/43 R-08: 외부 blob 이 사라졌는데 "되돌렸다" 고 하며 체크포인트만 쓰던 것.
        let dir = std::env::temp_dir().join(format!("connect-undo-blobgone-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let before_big = vec![b'A'; 600 * 1024];
        let after_big = vec![b'B'; 600 * 1024];
        std::fs::write(dir.join("big.bin"), &before_big).unwrap();
        let mut um = UndoManager::new(&dir);
        let id1 = um.start_prompt();
        um.record_before("big.bin");
        std::fs::write(dir.join("big.bin"), &after_big).unwrap();
        um.record_after("big.bin");
        um.commit(&id1);
        let blobs = crate::storage::root(&dir).join("undo-blobs");
        for entry in std::fs::read_dir(&blobs).unwrap().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
        let before_count = um.checkpoints().len();
        let err = um.rewind_last(None).expect_err("a missing snapshot must not look like a successful undo");
        assert!(err.to_string().contains("snapshot") || err.to_string().contains("스냅샷"), "{err}");
        assert_eq!(std::fs::read(dir.join("big.bin")).unwrap(), after_big, "the file is left as it is");
        assert_eq!(um.checkpoints().len(), before_count, "the checkpoint is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_none_before_does_not_delete_and_corrupt_undo_backs_up() {
        let dir = std::env::temp_dir().join(format!("connect-undo-legacy-{}", uuid::Uuid::new_v4()));
        let cc = crate::storage::root(&dir);
        std::fs::create_dir_all(&cc).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("legacy.txt"), "new-content").unwrap();

        let mut um = UndoManager::new(&dir);
        um.checkpoints.push(Checkpoint {
            id: "cp-legacy".into(),
            files: vec![FileSnapshot {
                path: "legacy.txt".into(),
                before: None,
                after: Some("new-content".into()),
                before_b64: None,
                after_b64: None,
                before_existed: None,
                after_existed: Some(true),
                before_blob: None,
                after_blob: None,
                unreadable: false,
                unreadable_reason: None,
                shell: false,
            }],
            createdAt: "100".into(),
            status: "committed".into(),
            session_id: String::new(),
            owner_pid: Some(std::process::id()),
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        });
        let res = um.rewind_last(None);
        assert!(res.is_err(), "legacy snapshot with unknown before_existed must block rewind");
        assert!(dir.join("legacy.txt").exists(), "legacy snapshot must never delete existing file");

        // Corrupt undo.json -> moved to undo.corrupt-*.bak
        std::fs::write(cc.join("undo.json"), "{broken json").unwrap();
        let loaded = UndoManager::load(&dir);
        assert!(loaded.is_empty());
        let has_bak = std::fs::read_dir(&cc)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with("undo.corrupt-"));
        assert!(has_bak, "corrupt undo.json must be backed up to undo.corrupt-*.bak");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 복구 기준 시각은 명령의 원래 제한 시간이고, 실제로 연장한 때에만 뒤로 간다.
    #[test]
    fn the_recovery_cutoff_moves_only_when_the_time_limit_is_extended() {
        let dir = temp_ws("cutoff-extend");
        std::fs::write(dir.join("keep.txt"), "original").unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        um.save(&dir).unwrap();
        let pre = um.capture_workspace_snapshot("keep.txt");
        let secs = std::time::Duration::from_secs;
        let inflight = um.persist_bash_inflight(&pre, secs(60)).unwrap().expect("실행 전 상태 파일");
        let read = || super::decode_inflight(&std::fs::read(&inflight).unwrap()).unwrap();
        let (before, snapshot) = read();
        assert_eq!(before.cutoff_ms - before.started_ms, 60_000 + 6_000);
        super::extend_bash_inflight(&inflight, secs(120)).unwrap();
        let (after, extended) = read();
        assert_eq!(after.cutoff_ms - after.started_ms, 120_000 + 6_000);
        assert_eq!(extended.files.len(), snapshot.files.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 프로세스가 셸 명령 도중에 죽은 상황을 만든다: 실행 전 상태를 남기고, 파일을 바꾸고,
    /// 소유 pid 를 죽은 값으로 바꾼다.
    fn killed_mid_command(tag: &str, change: impl Fn(&std::path::Path)) -> std::path::PathBuf {
        let dir = temp_ws(tag);
        std::fs::write(dir.join("keep.txt"), "original").unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(dir.join("a.txt"), "work of request A").unwrap();
        um.record_after("a.txt");
        um.commit_open();
        um.start_prompt();
        um.save(&dir).unwrap();
        age();
        let pre = um.capture_workspace_snapshot("keep.txt");
        let inflight = um
            .persist_bash_inflight(&pre, std::time::Duration::from_secs(60))
            .unwrap()
            .expect("실행 전 상태 파일");
        change(&dir);
        // 소유 프로세스를 죽은 것으로 바꾼다.
        let dead: u32 = 4_000_000_000;
        let undo_path = crate::storage::path(&dir, "undo.json");
        let mut doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&undo_path).unwrap()).unwrap();
        for cp in doc["checkpoints"].as_array_mut().unwrap() {
            if cp["status"] == "open" {
                cp["owner_pid"] = serde_json::json!(dead);
            }
        }
        std::fs::write(&undo_path, doc.to_string()).unwrap();
        let raw = std::fs::read(&inflight).unwrap();
        let (mut header, pre) = super::decode_inflight(&raw).unwrap();
        header.pid = dead;
        std::fs::write(&inflight, super::encode_inflight(&header, &pre).unwrap()).unwrap();
        dir
    }

    fn read(dir: &std::path::Path, name: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(name)).ok()
    }

    #[test]
    fn killed_command_is_recovered_and_previous_work_stays() {
        let dir = killed_mid_command("kill-change", |dir| {
            std::fs::remove_file(dir.join("keep.txt")).unwrap();
            std::fs::write(dir.join("partial.txt"), "half").unwrap();
        });
        let mut um = UndoManager::load(&dir);
        um.rewind_last(None).unwrap();
        assert_eq!(read(&dir, "keep.txt").as_deref(), Some("original"), "삭제한 파일이 돌아온다");
        assert_eq!(read(&dir, "partial.txt"), None, "중단된 명령의 부분 결과를 치운다");
        assert_eq!(read(&dir, "a.txt").as_deref(), Some("work of request A"), "이전 요청의 작업은 남는다");
        let leftovers = std::fs::read_dir(crate::storage::root(&dir))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("bash-inflight-"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn killed_command_without_changes_guards_previous_work() {
        let dir = killed_mid_command("kill-nochange", |_| {});
        let mut um = UndoManager::load(&dir);
        assert_eq!(um.rewind_last(None).unwrap_err()["abortedTurnGuard"], true);
        assert_eq!(read(&dir, "a.txt").as_deref(), Some("work of request A"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aborted_open_turn_without_changes_is_guarded_and_changed_turn_is_not() {
        let dir = temp_ws("abort-open");
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        um.mark_aborted_if_unchanged("실행 중 중지됨");
        um.commit_open();
        assert!(um.last_aborted_note.is_some());
        um.start_prompt();
        um.record_before("n.txt");
        std::fs::write(dir.join("n.txt"), "x").unwrap();
        um.record_after("n.txt");
        um.mark_aborted_if_unchanged("실행 중 중지됨");
        um.commit_open();
        assert!(um.last_aborted_note.is_none(), "바꾼 것이 있으면 그 실행을 되돌린다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 39차 QA BUG-003 — 중지 뒤 파일을 바꾸지 않은 요청이 정상으로 끝나면 다음 Undo 는
    /// 한 번에 앞선 변경을 되돌린다 ("직전 요청은 중단되어" 안내가 남지 않는다).
    #[test]
    fn completed_request_without_changes_clears_the_abort_guard() {
        let dir = temp_ws("abort-then-complete");
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(dir.join("a.txt"), "made by request 1").unwrap();
        um.record_after("a.txt");
        um.commit_completed();
        // 요청 2: 아무것도 바꾸지 않고 중지.
        um.start_prompt();
        um.mark_aborted_if_unchanged("실행 중 중지됨");
        um.commit_open();
        assert!(um.last_aborted_note.is_some());
        // 요청 3: 파일을 바꾸지 않고 정상 종료.
        um.start_prompt();
        um.commit_completed();
        assert!(um.last_aborted_note.is_none());
        um.rewind_last(None).expect("한 번의 Undo 로 요청 1 을 되돌린다");
        assert!(!dir.join("a.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_damage_by_a_command_is_reported() {
        let dir = temp_ws("damaged");
        std::fs::write(dir.join("k.csv"), [0xC7u8, 0xB0, 0xB8, 0xF1]).unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        age();
        let pre = um.capture_workspace_snapshot("k.csv");
        std::fs::write(dir.join("k.csv"), "\u{fffd}\u{fffd},1").unwrap();
        um.record_bash_diff(&pre);
        assert!(um.take_notices().iter().any(|n| n.contains("인코딩 손상") || n.contains("U+FFFD")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-undo-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn limits(list_files: usize, cache_files: usize) -> BashTrackLimits {
        BashTrackLimits { list_files, cache_files, ..Default::default() }
    }

    fn names(dir: &std::path::Path, count: usize) -> Vec<String> {
        (0..count)
            .map(|i| {
                let name = format!("f{i:03}.txt");
                std::fs::write(dir.join(&name), format!("original {i}\n")).unwrap();
                name
            })
            .collect()
    }

    /// 새로 만든 파일과 옛 파일을 구분하는 시각 여유(`BIRTH_SLACK`)를 넘긴다.
    fn age() {
        std::thread::sleep(BIRTH_SLACK + std::time::Duration::from_millis(300));
    }

    /// N-01 — 목록이 한도를 넘으면 아무것도 기록하지 않는다. 잘린 목록끼리 비교해 손대지 않은
    /// 파일을 "새로 생김"으로 판정하면 Undo 가 그 파일을 지운다.
    #[test]
    fn n01_truncated_listing_records_nothing_and_undo_deletes_nothing() {
        let dir = temp_ws("n01-list");
        let all = names(&dir, 8);
        age();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot_with("Remove-Item f000.txt", limits(5, 100));
        std::fs::remove_file(dir.join("f000.txt")).unwrap();
        assert_eq!(um.record_bash_diff(&pre), 0);
        assert!(um.take_notices().iter().any(|n| n.contains("5개를 넘어") || n.contains("more than 5 files")));
        um.commit_open();
        assert!(um.rewind_last(None).unwrap().is_empty());
        assert!(all.iter().skip(1).all(|f| dir.join(f).is_file()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-01 — 내용 보관 한도 밖에서도 명령이 언급한 파일은 보관하고, 손대지 않은 파일은 그대로다.
    #[test]
    fn n01_mentioned_files_are_kept_and_untouched_files_survive_undo() {
        let dir = temp_ws("n01-cache");
        let all = names(&dir, 40);
        age();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot_with("Remove-Item f000.txt", limits(1000, 3));
        std::fs::remove_file(dir.join("f000.txt")).unwrap();
        assert_eq!(um.record_bash_diff(&pre), 1);
        um.commit_open();
        assert_eq!(um.rewind_last(None).unwrap(), vec!["f000.txt".to_string()]);
        assert!(all.iter().all(|f| dir.join(f).is_file()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-01 — 추적하지 않는 폴더에서 옮겨 온 파일은 이 명령이 만든 것이 아니므로 지우지 않는다.
    #[test]
    fn n01_file_moved_in_from_skipped_folder_is_not_deleted() {
        let dir = temp_ws("n01-move");
        std::fs::create_dir_all(dir.join("dist")).unwrap();
        std::fs::write(dir.join("dist/report.txt"), "only copy\n").unwrap();
        age();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Move-Item dist\\report.txt .");
        std::fs::rename(dir.join("dist/report.txt"), dir.join("report.txt")).unwrap();
        std::fs::write(dir.join("fresh.txt"), "made by the command\n").unwrap();
        um.record_bash_diff(&pre);
        assert!(um.take_notices().iter().any(|n| n.contains("report.txt")));
        um.commit_open();
        um.rewind_last(None).unwrap();
        assert!(dir.join("report.txt").is_file(), "옮겨 온 파일은 남아야 한다");
        assert!(!dir.join("fresh.txt").exists(), "명령이 만든 파일은 지운다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-01 — 이름 바꾸기는 원래 이름이 돌아오고 새 이름이 사라진다. Redo 도 대칭이다.
    #[test]
    fn n01_rename_inside_workspace_is_undone_and_redone() {
        let dir = temp_ws("n01-rename");
        std::fs::write(dir.join("old.txt"), "body\n").unwrap();
        age();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Rename-Item old.txt new.txt");
        std::fs::rename(dir.join("old.txt"), dir.join("new.txt")).unwrap();
        assert_eq!(um.record_bash_diff(&pre), 2);
        um.commit_open();
        um.rewind_last(None).unwrap();
        assert!(dir.join("old.txt").is_file() && !dir.join("new.txt").exists());
        um.redo_last(None).unwrap();
        assert!(dir.join("new.txt").is_file() && !dir.join("old.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn n01_too_many_changes_are_not_recorded() {
        let dir = temp_ws("n01-many");
        names(&dir, 6);
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot_with(
            "",
            BashTrackLimits { record_files: 2, ..Default::default() },
        );
        for i in 0..4 {
            std::fs::remove_file(dir.join(format!("f{i:03}.txt"))).unwrap();
        }
        assert_eq!(um.record_bash_diff(&pre), 0);
        assert!(um.take_notices().iter().any(|n| n.contains("4개 파일") || n.contains("changed 4 files")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-03 — 셸 실행 중에 바뀐 것은 누가 바꿨는지 알 수 없다. 되돌리되 현재 내용을 보관한다.
    #[test]
    fn n03_undo_of_shell_changes_keeps_a_backup_and_says_so() {
        let dir = temp_ws("n03");
        std::fs::write(dir.join("mine.txt"), "v1\n").unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Start-Sleep 4");
        std::fs::write(dir.join("mine.txt"), "typed by the user\n").unwrap();
        std::fs::write(dir.join("user-new.txt"), "user file\n").unwrap();
        um.record_bash_diff(&pre);
        um.commit_open();
        um.rewind_last(None).unwrap();
        let note = um.take_undo_notice().expect("백업 안내");
        assert!(note.contains("undo-backup"), "{note}");
        let root = crate::storage::root(&dir).join("undo-backup");
        let stamp = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        assert_eq!(std::fs::read_to_string(stamp.join("mine.txt")).unwrap(), "typed by the user\n");
        assert_eq!(std::fs::read_to_string(stamp.join("user-new.txt")).unwrap(), "user file\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 도구가 고친 파일을 셸 **밖**에서 사용자가 바꿨으면, 뒤따르는 셸 명령이 그것을 흡수하지 않는다.
    #[test]
    fn n03_edit_made_between_tool_calls_still_conflicts() {
        let dir = temp_ws("n03-between");
        std::fs::write(dir.join("a.txt"), "v0\n").unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(dir.join("a.txt"), "ai\n").unwrap();
        um.record_after("a.txt");
        std::fs::write(dir.join("a.txt"), "user\n").unwrap();
        let pre = um.capture_workspace_snapshot("dir");
        um.record_bash_diff(&pre);
        um.refresh_after_for_open_files(&pre);
        um.commit_open();
        assert!(um.rewind_last(None).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "user\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_undo_reason_names_the_real_cause() {
        let dir = temp_ws("cause");
        std::fs::write(dir.join("small.txt"), "s0\n").unwrap();
        std::fs::write(dir.join("big.log"), vec![b'x'; MAX_SNAPSHOT_BYTES + 10]).unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Remove-Item big.log, small.txt");
        std::fs::remove_file(dir.join("big.log")).unwrap();
        std::fs::remove_file(dir.join("small.txt")).unwrap();
        um.record_bash_diff(&pre);
        um.commit_open();
        let blocked = um.rewind_last(None).unwrap_err();
        let reason = blocked["reason"].as_str().unwrap();
        assert!(
            (reason.contains("보관하지 않은") || reason.contains("was not kept")) && !reason.contains("외부에서 변경"),
            "{reason}"
        );
        assert!(dir.join("small.txt").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-06 — 상한 밖으로 밀려난 체크포인트의 blob 은 남지 않는다.
    #[test]
    fn n06_blobs_of_dropped_checkpoints_are_removed() {
        let dir = temp_ws("n06");
        let blobs = crate::storage::root(&dir).join("undo-blobs");
        let body = |i: usize| {
            let mut b = format!("MARK{i}\n").into_bytes();
            b.resize(600 * 1024, b'x');
            b
        };
        std::fs::write(dir.join("big.bin"), body(0)).unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let mut um = UndoManager::new(&dir);
        for i in 1..=(MAX_CHECKPOINTS_KEPT + 8) {
            um.start_prompt();
            um.record_before("big.bin");
            std::fs::write(dir.join("big.bin"), body(i)).unwrap();
            um.record_after("big.bin");
            um.commit_open();
            // 시간이 흐른 것처럼 만든다.
            for e in std::fs::read_dir(&blobs).unwrap().flatten() {
                let f = std::fs::OpenOptions::new().write(true).open(e.path()).unwrap();
                f.set_modified(past).unwrap();
            }
            um.save(&dir).unwrap();
            um = UndoManager::load(&dir);
        }
        let count = std::fs::read_dir(&blobs).unwrap().count();
        assert_eq!(um.checkpoints().len(), MAX_CHECKPOINTS_KEPT);
        assert!(count <= MAX_CHECKPOINTS_KEPT + 1, "blob {count}개");
        // 남은 기록은 여전히 되돌릴 수 있다.
        while um.checkpoints().len() > 0 {
            um.rewind_last(None).unwrap();
        }
        assert_eq!(std::fs::read(dir.join("big.bin")).unwrap(), body(8));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aborted_turn_without_changes_blocks_rewinding_older_checkpoint() {
        let dir = temp_ws("abort-guard");
        std::fs::write(dir.join("a.txt"), "v1").unwrap();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(dir.join("a.txt"), "v2").unwrap();
        um.record_after("a.txt");
        um.commit_open();
        um.mark_aborted_without_changes("stopped mid-run");
        um.save(&dir).unwrap();

        let mut loaded = UndoManager::load(&dir);
        let err = loaded.rewind_last(None).unwrap_err();
        assert_eq!(err["abortedTurnGuard"], true);
        assert!(err["reason"].as_str().unwrap().contains("a.txt"), "무엇이 되돌아가는지 알려 준다: {err}");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v2");
        // 알린 뒤에는 막지 않는다 — 다시 실행하면 이전 작업을 되돌린다.
        loaded.rewind_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let out = crate::safe_git::SafeGit::new(dir).command().args(args).output().expect("git exec");
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn git_undo_restores_exact_worktree_line_endings_under_autocrlf() {
        for mode in ["true", "input"] {
            let dir = temp_ws(&format!("git-crlf-{mode}"));
            git_in(&dir, &["init"]);
            git_in(&dir, &["config", "user.email", "qa@test.local"]);
            git_in(&dir, &["config", "user.name", "QA"]);
            git_in(&dir, &["config", "core.autocrlf", mode]);
            std::fs::write(dir.join("crlf.txt"), "a\r\nb\r\n").unwrap();
            std::fs::write(dir.join("lf.txt"), "a\nb\n").unwrap();
            std::fs::write(dir.join("gone.txt"), "x\r\n").unwrap();
            git_in(&dir, &["add", "."]);
            git_in(&dir, &["commit", "-m", "init"]);

            let mut um = UndoManager::new(&dir);
            um.start_prompt();
            let pre = um.capture_workspace_snapshot("echo modify");
            assert!(pre.git_fast.is_some());
            std::fs::write(dir.join("crlf.txt"), "changed content\n").unwrap();
            std::fs::write(dir.join("lf.txt"), "changed content\n").unwrap();
            std::fs::remove_file(dir.join("gone.txt")).unwrap();
            assert_eq!(um.record_bash_diff(&pre), 3);
            um.commit_open();
            um.rewind_last(None).unwrap();
            assert_eq!(std::fs::read(dir.join("crlf.txt")).unwrap(), b"a\r\nb\r\n", "autocrlf={mode}");
            assert_eq!(std::fs::read(dir.join("lf.txt")).unwrap(), b"a\nb\n", "autocrlf={mode}");
            assert_eq!(std::fs::read(dir.join("gone.txt")).unwrap(), b"x\r\n", "autocrlf={mode}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn only_real_powershell_writes_count_as_bom_candidates() {
        for yes in ["set-content a.json '{}'", "echo {} > a.json", "echo x >> a.txt", "get-process | out-file p.txt"] {
            assert!(is_powershell_file_write(yes), "{yes}");
        }
        for no in ["dotnet build 2>&1", "node a.js 2>&1 | select-object -first 3", "git log -> x", "$f = { => 1 }", "if ($a -ge 1) { 'a>=b' }", "dotnet format --verify-no-changes"] {
            assert!(!is_powershell_file_write(no), "{no}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_bom_added_by_another_tool_is_left_alone() {
        let dir = temp_ws("bom-other");
        std::fs::write(dir.join("Program.cs"), "class A {}").unwrap();
        std::fs::write(dir.join("data.json"), "{}").unwrap();
        let bom = |s: &str| [&[0xEF, 0xBB, 0xBF][..], s.as_bytes()].concat();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        // 파일 이름이 명령에 없다 — `dotnet format` 이 charset=utf-8-bom 으로 바꾼 것.
        let pre = um.capture_workspace_snapshot("dotnet format 2>&1 > build.log");
        std::fs::write(dir.join("data.json"), bom("{}")).unwrap();
        std::fs::write(dir.join("Program.cs"), bom("class A {}")).unwrap();
        um.record_bash_diff(&pre);
        assert!(std::fs::read(dir.join("data.json")).unwrap().starts_with(&[0xEF, 0xBB, 0xBF]));
        assert!(std::fs::read(dir.join("Program.cs")).unwrap().starts_with(&[0xEF, 0xBB, 0xBF]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn shell_writes_do_not_gain_a_bom_unless_requested() {
        let dir = temp_ws("bom");
        std::fs::write(dir.join("package.json"), "{\"a\":1}
").unwrap();
        let bom = |s: &str| [&[0xEF, 0xBB, 0xBF][..], s.as_bytes()].concat();
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("Set-Content package.json '{}'; echo {} > new.json; Get-ChildItem > list.csv");
        assert!(pre.strip_added_bom.is_some());
        std::fs::write(dir.join("package.json"), bom("{\"a\":2}
")).unwrap();
        std::fs::write(dir.join("new.json"), bom("{}
")).unwrap();
        std::fs::write(dir.join("list.csv"), bom("가
")).unwrap();
        um.record_bash_diff(&pre);
        assert!(um.take_notices().iter().any(|n| n.contains("BOM") && n.contains("package.json")), "removal must be reported");
        assert_eq!(std::fs::read(dir.join("package.json")).unwrap(), b"{\"a\":2}
");
        assert_eq!(std::fs::read(dir.join("new.json")).unwrap(), b"{}
");
        assert!(std::fs::read(dir.join("list.csv")).unwrap().starts_with(&[0xEF, 0xBB, 0xBF]), "CSV keeps its BOM");
        // 명시적으로 인코딩을 지정한 명령은 건드리지 않는다.
        let pre = um.capture_workspace_snapshot("Set-Content package.json '{}' -Encoding UTF8");
        std::fs::write(dir.join("package.json"), bom("{}
")).unwrap();
        um.record_bash_diff(&pre);
        assert!(std::fs::read(dir.join("package.json")).unwrap().starts_with(&[0xEF, 0xBB, 0xBF]));
        um.commit_open();
        um.rewind_last(None).unwrap();
        assert_eq!(std::fs::read(dir.join("package.json")).unwrap(), b"{\"a\":1}
");
        assert!(!dir.join("new.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn head_blobs_are_read_in_one_batch_and_oversize_ones_are_skipped_without_allocating() {
        let dir = temp_ws("blobs");
        git_in(&dir, &["init"]);
        git_in(&dir, &["config", "user.email", "qa@test.local"]);
        git_in(&dir, &["config", "user.name", "QA"]);
        std::fs::write(dir.join("a.txt"), "alpha").unwrap();
        std::fs::write(dir.join("big.bin"), vec![b'z'; MAX_SNAPSHOT_BYTES + 10]).unwrap();
        std::fs::write(dir.join("b.txt"), "beta").unwrap();
        git_in(&dir, &["add", "."]);
        git_in(&dir, &["commit", "-m", "init"]);
        let git = crate::safe_git::SafeGit::new(&dir);
        let (a, big, b, missing) = ("a.txt".to_string(), "big.bin".to_string(), "b.txt".to_string(), "nope.txt".to_string());
        let found = git_head_blobs(&git, &[&a, &big, &missing, &b]);
        assert_eq!(found.get("a.txt").map(Vec::as_slice), Some(b"alpha".as_slice()));
        assert_eq!(found.get("b.txt").map(Vec::as_slice), Some(b"beta".as_slice()), "reading continues after a skipped blob");
        assert!(!found.contains_key("big.bin") && !found.contains_key("nope.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shell_undo_restores_gitignored_files() {
        for with_git in [true, false] {
            let dir = temp_ws(&format!("ignored-undo-{with_git}"));
            std::fs::write(dir.join(".gitignore"), ".env\n*.local\nsecrets/\n").unwrap();
            std::fs::write(dir.join("a.txt"), "a\n").unwrap();
            if with_git {
                git_in(&dir, &["init"]);
                git_in(&dir, &["config", "user.email", "qa@test.local"]);
                git_in(&dir, &["config", "user.name", "QA"]);
                git_in(&dir, &["add", "."]);
                git_in(&dir, &["commit", "-m", "init"]);
            }
            std::fs::write(dir.join(".env"), "KEY=old\n").unwrap();
            std::fs::write(dir.join("gone.local"), "keep\n").unwrap();
            std::fs::create_dir_all(dir.join("secrets")).unwrap();
            std::fs::write(dir.join("secrets").join("k.txt"), "k\n").unwrap();

            let mut um = UndoManager::new(&dir);
            um.start_prompt();
            let pre = um.capture_workspace_snapshot("echo x > .env; echo y > secrets/k.txt");
            std::fs::write(dir.join(".env"), "KEY=new value\n").unwrap();
            std::fs::remove_file(dir.join("gone.local")).unwrap();
            std::fs::write(dir.join("new.local"), "n\n").unwrap();
            std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
            assert_eq!(um.record_bash_diff(&pre), 4, "with_git={with_git}");
            if with_git {
                assert!(um.take_notices().iter().any(|n| n.contains("secrets/")), "ignored folder must be reported");
            }
            um.commit_open();
            um.rewind_last(None).unwrap();
            assert_eq!(std::fs::read_to_string(dir.join(".env")).unwrap(), "KEY=old\n");
            assert_eq!(std::fs::read_to_string(dir.join("gone.local")).unwrap(), "keep\n");
            assert!(!dir.join("new.local").exists());
            assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn git_fast_bash_undo_restores_modified_created_deleted_and_predirty_files() {
        let dir = temp_ws("git-fast-undo");
        let run_git = |args: &[&str]| {
            let out = crate::safe_git::SafeGit::new(&dir)
                .command()
                .args(args)
                .output()
                .expect("git exec");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "qa@test.local"]);
        run_git(&["config", "user.name", "QA"]);
        std::fs::write(dir.join("clean.txt"), "head-v1\n").unwrap();
        std::fs::write(dir.join("to_delete.txt"), "keep-me\n").unwrap();
        std::fs::write(dir.join("dirty.txt"), "head-dirty\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        // 실행 전 이미 dirty 한 파일(HEAD 와 다른 내용)
        std::fs::write(dir.join("dirty.txt"), "pre-bash-dirty\n").unwrap();

        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        let pre = um.capture_workspace_snapshot("echo modify");
        assert!(pre.git_fast.is_some(), "normal bash in git repo must use git fast undo path");
        // clean tracked 파일은 사전 캐시에 읽지 않는다!
        assert!(!pre.files.contains_key("clean.txt"), "clean tracked files must not be pre-read from disk");
        assert!(pre.files.contains_key("dirty.txt"), "pre-dirty file must be backed up before bash");

        // bash 가 수행한 변경 시뮬레이션: clean 수정, clean 삭제, pre-dirty 재수정, 신규 파일 생성
        std::fs::write(dir.join("clean.txt"), "after-bash\n").unwrap();
        std::fs::remove_file(dir.join("to_delete.txt")).unwrap();
        std::fs::write(dir.join("dirty.txt"), "post-bash-dirty\n").unwrap();
        std::fs::write(dir.join("created.txt"), "brand-new\n").unwrap();

        let recorded = um.record_bash_diff(&pre);
        assert_eq!(recorded, 4, "must record all 4 changed files");
        assert!(um.is_dirty());
        um.commit_open();

        // /undo 수행 — clean 은 HEAD 내용으로, to_delete 복구, dirty 는 pre-bash dirty 로, created 는 삭제!
        um.rewind_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("clean.txt")).unwrap(), "head-v1\n");
        assert_eq!(std::fs::read_to_string(dir.join("to_delete.txt")).unwrap(), "keep-me\n");
        assert_eq!(std::fs::read_to_string(dir.join("dirty.txt")).unwrap(), "pre-bash-dirty\n");
        assert!(!dir.join("created.txt").exists(), "newly created file must be removed on undo");

        // /redo 왕복 검증
        um.redo_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("clean.txt")).unwrap(), "after-bash\n");
        assert!(!dir.join("to_delete.txt").exists());
        assert_eq!(std::fs::read_to_string(dir.join("dirty.txt")).unwrap(), "post-bash-dirty\n");
        assert_eq!(std::fs::read_to_string(dir.join("created.txt")).unwrap(), "brand-new\n");

        // .git 변이 명령은 자동으로 기존 워커 폴백을 타야 한다
        let pre_fallback = um.capture_workspace_snapshot("git checkout -- clean.txt");
        assert!(pre_fallback.git_fast.is_none(), "git mutating command must fall back to full walker");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_approved_write_outside_the_workspace_can_be_undone_and_a_planted_one_cannot() {
        let base = std::env::temp_dir().join(format!("connect-undo-outside-{}", uuid::Uuid::new_v4()));
        let ws = base.join("ws");
        let target = base.join("approved.txt");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&target, "BEFORE").unwrap();
        let path = target.to_string_lossy().into_owned();

        let mut um = UndoManager::new(&ws);
        um.start_prompt();
        um.record_before(&path);
        std::fs::write(&target, "AFTER").unwrap();
        um.record_after(&path);
        um.commit_open();
        assert_eq!(um.apply_snapshots(&um.checkpoints()[0].files.clone(), SnapshotSide::Before).0, vec![path.clone()]);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "BEFORE");
        assert_eq!(um.apply_snapshots(&um.checkpoints()[0].files.clone(), SnapshotSide::After).0, vec![path.clone()]);

        // 같은 파일이라도 우리가 본 적 없는 내용은 쓰지 않는다.
        let planted: FileSnapshot = serde_json::from_value(json!({ "path": path, "before": "PWNED", "before_existed": true })).unwrap();
        assert!(um.apply_snapshots(&[planted], SnapshotSide::Before).0.is_empty());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "AFTER");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sec_c01_undo_refuses_to_overwrite_or_delete_files_outside_workspace() {
        let base = std::env::temp_dir().join(format!("connect-undo-secc01-{}", uuid::Uuid::new_v4()));
        let ws = base.join("ws");
        let outside = base.join("victim.txt");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&outside, "ORIGINAL_OUTSIDE").unwrap();

        // 악의적으로 조작된 open-checkpoint 파일이 작업공간 밖 경로를 가리켜도 덮어쓰거나 삭제하지 않아야 한다.
        let um = UndoManager::new(&ws);
        assert!(!UndoManager::is_safe_undo_target(&ws, &outside));
        let snap: FileSnapshot = serde_json::from_value(json!({
            "path": "../victim.txt",
            "before": "PWNED",
            "before_existed": true
        }))
        .unwrap();
        let touched = um.apply_snapshots(&[snap], SnapshotSide::Before).0;
        assert!(touched.is_empty(), "outside workspace target must not be touched: {touched:?}");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "ORIGINAL_OUTSIDE");
        let _ = std::fs::remove_dir_all(&base);
    }
    // ── 49차 QA ─────────────────────────────────────────────────────────────

    fn git_repo(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = temp_ws(tag);
        git_in(&dir, &["init"]);
        git_in(&dir, &["config", "user.email", "qa@test.local"]);
        git_in(&dir, &["config", "user.name", "QA"]);
        git_in(&dir, &["config", "core.autocrlf", "false"]);
        for (name, body) in files {
            write_file(&dir, name, body.as_bytes());
        }
        git_in(&dir, &["add", "."]);
        git_in(&dir, &["commit", "-m", "init"]);
        dir
    }

    fn write_file(dir: &Path, rel: &str, body: &[u8]) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// 사용자가 앱에서 저장한 것처럼.
    fn user_saves(dir: &Path, rel: &str, body: &str) {
        write_file(dir, rel, body.as_bytes());
        crate::user_changes::record_saved(dir, &dir.join(rel));
    }

    /// 셸 명령 하나가 도는 동안 `during` 이 일어난 실행.
    fn shell_run(um: &mut UndoManager, command: &str, during: impl FnOnce()) {
        um.start_prompt();
        let pre = um.capture_workspace_snapshot(command);
        during();
        um.record_bash_diff(&pre);
        um.refresh_after_for_open_files(&pre);
        um.commit_open();
    }

    /// 셸 명령이 폴더를 파일로, 파일을 폴더로 바꿔도 되돌리고 다시 실행한다.
    #[test]
    fn a_command_that_swaps_a_folder_and_a_file_can_be_undone() {
        let tracked = [("cfg/a.txt", "a\n"), ("data", "file\n")];
        for with_git in [false, true] {
            let dir = if with_git { git_repo("swap-git", &tracked) } else { temp_ws("swap") };
            for (name, body) in tracked {
                write_file(&dir, name, body.as_bytes());
            }
            let mut um = UndoManager::new(&dir);
            shell_run(&mut um, "swap", || {
                std::fs::remove_dir_all(dir.join("cfg")).unwrap();
                write_file(&dir, "cfg", b"now a file\n");
                std::fs::remove_file(dir.join("data")).unwrap();
                write_file(&dir, "data/x.txt", b"now a folder\n");
            });
            let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
            um.rewind_last(None).unwrap();
            assert_eq!((text("cfg/a.txt"), text("data")), ("a\n".into(), "file\n".into()), "git={with_git}");
            um.redo_last(None).unwrap();
            assert_eq!((text("cfg"), text("data/x.txt")), ("now a file\n".into(), "now a folder\n".into()), "git={with_git}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn undo_leaves_what_the_user_saved_or_deleted_in_the_app_during_a_command() {
        for with_git in [false, true] {
            let tracked = [("notes.txt", "old notes\n"), ("drop.txt", "to be deleted by the user\n")];
            let dir = if with_git {
                git_repo("user-during-git", &tracked)
            } else {
                let dir = temp_ws("user-during");
                for (name, body) in tracked {
                    write_file(&dir, name, body.as_bytes());
                }
                dir
            };
            let mut um = UndoManager::new(&dir);
            shell_run(&mut um, "generate", || {
                write_file(&dir, "made.txt", b"made by the command\n");
                user_saves(&dir, "notes.txt", "typed by the user\n");
                user_saves(&dir, "mine.txt", "a new file of the user\n");
                std::fs::remove_file(dir.join("drop.txt")).unwrap();
                crate::user_changes::record_removed(&dir, &dir.join("drop.txt"), false);
            });
            assert!(um.take_notices().iter().any(|n| n.contains("notes.txt")), "git={with_git}: the user is told");
            assert_eq!(um.rewind_last(None).unwrap(), vec!["made.txt".to_string()], "git={with_git}");
            assert_eq!(std::fs::read_to_string(dir.join("notes.txt")).unwrap(), "typed by the user\n");
            assert_eq!(std::fs::read_to_string(dir.join("mine.txt")).unwrap(), "a new file of the user\n");
            assert!(!dir.join("drop.txt").exists(), "git={with_git}: the user's delete stays");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn undo_goes_back_to_the_users_version_when_the_command_changed_it_afterwards() {
        let dir = temp_ws("user-then-command");
        write_file(&dir, "notes.txt", b"original\n");
        let mut um = UndoManager::new(&dir);
        shell_run(&mut um, "append notes.txt", || {
            user_saves(&dir, "notes.txt", "typed by the user\n");
            write_file(&dir, "notes.txt", b"typed by the user\nappended by the command\n");
        });
        um.rewind_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("notes.txt")).unwrap(), "typed by the user\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_keeps_what_the_user_saved_between_two_ai_edits() {
        let dir = temp_ws("user-between");
        write_file(&dir, "notes.txt", b"original\n");
        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("notes.txt");
        write_file(&dir, "notes.txt", b"first AI edit\n");
        um.record_after("notes.txt");
        user_saves(&dir, "notes.txt", "first AI edit\nand the user's line\n");
        um.record_before("notes.txt");
        write_file(&dir, "notes.txt", b"second AI edit\n");
        um.record_after("notes.txt");
        um.commit(&id);
        um.rewind_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("notes.txt")).unwrap(), "first AI edit\nand the user's line\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 실행 도중의 셸 명령 하나.
    fn shell_step(um: &mut UndoManager, command: &str, during: impl FnOnce()) {
        let pre = um.capture_workspace_snapshot(command);
        during();
        um.record_bash_diff(&pre);
        um.refresh_after_for_open_files(&pre);
    }

    /// 실행 도중의 파일 도구 하나.
    fn ai_write(um: &mut UndoManager, dir: &Path, rel: &str, body: &str) {
        um.record_before(rel);
        write_file(dir, rel, body.as_bytes());
        um.record_after(rel);
    }

    fn append(dir: &Path, rel: &str, line: &str) {
        let body = std::fs::read_to_string(dir.join(rel)).unwrap_or_default();
        write_file(dir, rel, format!("{body}{line}\n").as_bytes());
    }

    fn read_text(dir: &Path, rel: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(rel)).ok()
    }

    fn folder(with_git: bool, tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        if with_git {
            return git_repo(&format!("{tag}-git"), files);
        }
        let dir = temp_ws(tag);
        for (name, body) in files {
            write_file(&dir, name, body.as_bytes());
        }
        dir
    }

    /// 49차 BUG-017: AI 단계 사이의 저장은, 뒤의 셸 명령이 같은 파일을 바꿔도 Undo 뒤에 남는다.
    #[test]
    fn a_save_between_two_steps_survives_a_later_command() {
        for with_git in [false, true] {
            // AI 쓰기 → 저장 → 명령이 덧붙임. 있던 파일과 AI 가 만든 새 파일.
            for existed in [true, false] {
                let files: &[(&str, &str)] = if existed { &[("notes.txt", "original\n")] } else { &[("other.txt", "x\n")] };
                let dir = folder(with_git, "save-write-cmd", files);
                let mut um = UndoManager::new(&dir);
                um.start_prompt();
                ai_write(&mut um, &dir, "notes.txt", "AI first\n");
                user_saves(&dir, "notes.txt", "AI first\nuser line\n");
                shell_step(&mut um, "append notes.txt", || append(&dir, "notes.txt", "by command"));
                um.commit_open();
                assert_eq!(um.rewind_last(None).unwrap(), vec!["notes.txt".to_string()], "git={with_git} existed={existed}");
                assert_eq!(read_text(&dir, "notes.txt").as_deref(), Some("AI first\nuser line\n"), "git={with_git} existed={existed}");
                let _ = std::fs::remove_dir_all(&dir);
            }

            // 명령 → 저장 → 명령. 두 번 저장해도 마지막 저장이 자리다.
            let dir = folder(with_git, "save-cmd-cmd", &[("notes.txt", "original\n")]);
            let mut um = UndoManager::new(&dir);
            um.start_prompt();
            shell_step(&mut um, "append notes.txt", || append(&dir, "notes.txt", "from command 1"));
            user_saves(&dir, "notes.txt", "original\nfrom command 1\nuser line\n");
            shell_step(&mut um, "append notes.txt", || append(&dir, "notes.txt", "from command 2"));
            user_saves(&dir, "notes.txt", "original\nfrom command 1\nuser line\nfrom command 2\nsecond user line\n");
            shell_step(&mut um, "append notes.txt", || append(&dir, "notes.txt", "from command 3"));
            um.commit_open();
            um.rewind_last(None).unwrap();
            assert_eq!(read_text(&dir, "notes.txt").unwrap(), "original\nfrom command 1\nuser line\nfrom command 2\nsecond user line\n", "git={with_git}");
            let _ = std::fs::remove_dir_all(&dir);

            // 저장 → 명령이 지움 · 이름을 바꿈.
            for rename in [false, true] {
                let dir = folder(with_git, "save-cmd-gone", &[("notes.txt", "original\n")]);
                let mut um = UndoManager::new(&dir);
                um.start_prompt();
                ai_write(&mut um, &dir, "notes.txt", "AI first\n");
                user_saves(&dir, "notes.txt", "AI first\nuser line\n");
                shell_step(&mut um, "mv notes.txt renamed.txt", || {
                    if rename {
                        std::fs::rename(dir.join("notes.txt"), dir.join("renamed.txt")).unwrap();
                    } else {
                        std::fs::remove_file(dir.join("notes.txt")).unwrap();
                    }
                });
                um.commit_open();
                um.rewind_last(None).unwrap();
                assert_eq!(read_text(&dir, "notes.txt").as_deref(), Some("AI first\nuser line\n"), "git={with_git} rename={rename}");
                assert!(!dir.join("renamed.txt").exists(), "git={with_git} rename={rename}");
                let _ = std::fs::remove_dir_all(&dir);
            }

            // 사용자의 저장 뒤에 다른 프로그램이 또 고친 것도 함께 남는다.
            let dir = folder(with_git, "save-outside-cmd", &[("notes.txt", "original\n")]);
            let mut um = UndoManager::new(&dir);
            um.start_prompt();
            ai_write(&mut um, &dir, "notes.txt", "AI first\n");
            user_saves(&dir, "notes.txt", "AI first\nuser line\n");
            append(&dir, "notes.txt", "from another editor");
            shell_step(&mut um, "append notes.txt", || append(&dir, "notes.txt", "by command"));
            um.commit_open();
            um.rewind_last(None).unwrap();
            assert_eq!(read_text(&dir, "notes.txt").unwrap(), "AI first\nuser line\nfrom another editor\n", "git={with_git}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// 49차 BUG-017: 저장 뒤의 단계가 그 파일을 바꾸지 않으면, Undo 는 "할 것 없음" 이 아니라 까닭을 말하고
    /// 사용자의 내용을 둔다. `--force` 는 백업하고 실행 전으로 간다.
    #[test]
    fn a_step_that_left_the_saved_file_alone_keeps_the_record_and_reports_the_conflict() {
        for step in ["refused write", "command elsewhere"] {
            let dir = folder(false, "save-then-nothing", &[("notes.txt", "original\n")]);
            let mut um = UndoManager::new(&dir);
            um.start_prompt();
            ai_write(&mut um, &dir, "notes.txt", "AI first\n");
            user_saves(&dir, "notes.txt", "AI first\nuser line\n");
            if step == "refused write" {
                um.record_before("notes.txt");
                um.record_after("notes.txt");
                um.discard_file_if_unchanged("notes.txt");
            } else {
                shell_step(&mut um, "generate", || write_file(&dir, "made.txt", b"made\n"));
            }
            um.commit_open();
            let blocked = um.rewind_last(None).expect_err("the file changed after the run");
            assert!(blocked["reason"].as_str().is_some_and(|r| r.contains("notes.txt")), "{step}: {blocked}");
            assert_eq!(read_text(&dir, "notes.txt").unwrap(), "AI first\nuser line\n", "{step}");
            um.rewind_with_override_detail(None, true, false).unwrap();
            assert_eq!(read_text(&dir, "notes.txt").unwrap(), "original\n", "{step}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// 거절된 쓰기는 다른 프로그램이 고친 지금 내용을 AI 의 결과로 삼지 않는다 — 삼으면 Undo 가 말없이 지운다.
    #[test]
    fn a_refused_write_does_not_adopt_an_outside_edit() {
        let dir = folder(false, "refused-outside", &[("notes.txt", "original\n")]);
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        ai_write(&mut um, &dir, "notes.txt", "AI first\n");
        write_file(&dir, "notes.txt", b"edited in another program\n");
        um.record_before("notes.txt");
        um.record_after("notes.txt");
        um.discard_file_if_unchanged("notes.txt");
        um.commit_open();
        assert!(um.rewind_last(None).is_err());
        assert_eq!(read_text(&dir, "notes.txt").unwrap(), "edited in another program\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 덮어 저장을 이미 반영한 뒤에 AI 가 쓴 파일은, 옛 저장 기록 때문에 되돌릴 자리를 다시 옮기지 않는다.
    #[test]
    fn an_old_save_does_not_move_the_base_again_after_the_ai_wrote_over_it() {
        let dir = folder(false, "old-save", &[("notes.txt", "original\n")]);
        let mut um = UndoManager::new(&dir);
        um.start_prompt();
        ai_write(&mut um, &dir, "notes.txt", "AI first\n");
        user_saves(&dir, "notes.txt", "user\n");
        std::thread::sleep(Duration::from_millis(20));
        ai_write(&mut um, &dir, "notes.txt", "AI second\n");
        // 도구 뒤의 포맷터처럼 기록 밖에서 바뀐 것.
        std::thread::sleep(Duration::from_millis(20));
        write_file(&dir, "notes.txt", b"AI second formatted\n");
        shell_step(&mut um, "append notes.txt", || append(&dir, "notes.txt", "by command"));
        um.commit_open();
        um.rewind_last(None).unwrap();
        assert_eq!(read_text(&dir, "notes.txt").unwrap(), "user\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_secret_file_saved_while_a_command_changed_it_is_named_as_not_kept() {
        let dir = folder(false, "secret-during", &[(".env", "A=1\n")]);
        let mut um = UndoManager::new(&dir);
        shell_run(&mut um, "append .env", || {
            user_saves(&dir, ".env", "A=1\nB=dummy\n");
            append(&dir, ".env", "C=3");
        });
        let blocked = um.rewind_last(None).expect_err("the user's version is not kept");
        let reason = blocked["reason"].as_str().unwrap_or_default();
        assert!(reason.contains(".env") && (reason.contains("secret") || reason.contains("비밀")), "{reason}");
        assert_eq!(read_text(&dir, ".env").unwrap(), "A=1\nB=dummy\nC=3\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-041: 다시 만들어지는 파일뿐인 기록을 걷어낸 그 한 번은 더 오래된 실행을 되돌리지 않는다.
    #[test]
    fn one_undo_does_not_go_past_a_record_it_emptied() {
        for how in ["plain", "skip"] {
            let dir = temp_ws("set-aside-stop");
            let mut um = UndoManager::new(&dir);
            let id = um.start_prompt();
            ai_write(&mut um, &dir, "keep.txt", "older run\n");
            um.commit(&id);
            std::thread::sleep(Duration::from_millis(1100));
            shell_run(&mut um, "python build.py", || write_file(&dir, "lone.pyc", b"one"));
            write_file(&dir, "lone.pyc", b"two, written again");

            let restored = match how {
                "plain" => um.rewind_last(None).unwrap(),
                _ => um.rewind_with_override_detail(None, false, true).unwrap().0,
            };
            assert!(restored.is_empty(), "{how}: {restored:?}");
            assert!(um.take_set_aside_only(), "{how}");
            assert!(um.take_undo_notice().is_some_and(|n| n.contains("lone.pyc")), "{how}");
            assert_eq!(read_text(&dir, "keep.txt").as_deref(), Some("older run\n"), "{how}: the older run stays");
            assert_eq!(um.rewind_last(None).unwrap(), vec!["keep.txt".to_string()], "{how}: the next press goes further");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn generated_files_unknown_to_git_are_not_recorded() {
        let dir = git_repo("generated", &[("src/app.py", "print(1)\n")]);
        let mut um = UndoManager::new(&dir);
        shell_run(&mut um, "python src/app.py", || {
            write_file(&dir, "src/__pycache__/app.cpython-312.pyc", b"\0cache");
            write_file(&dir, "node_modules/pkg/index.js", b"module");
            write_file(&dir, "out.txt", b"1\n");
        });
        let paths: Vec<&str> = um.checkpoints.last().unwrap().files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["out.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 1.4.10 이 저장해 둔 캐시 파일 기록.
    fn stored_cache_record(dir: &Path) -> UndoManager {
        write_file(dir, "a.txt", b"a0\n");
        write_file(dir, "__pycache__/m.pyc", b"\0v0");
        write_file(dir, "lone.pyc", b"\0v0");
        let mut um = UndoManager::new(dir);
        write_turn(&mut um, dir, &[("a.txt", "a1\n"), ("__pycache__/m.pyc", "v1"), ("lone.pyc", "v1")]);
        for f in &mut um.checkpoints.last_mut().unwrap().files {
            f.shell = f.path.ends_with("pyc");
        }
        um
    }

    #[test]
    fn a_rebuilt_cache_file_does_not_block_undo_or_redo() {
        let dir = temp_ws("cache-undo");
        let mut um = stored_cache_record(&dir);
        write_file(&dir, "__pycache__/m.pyc", b"\0v2");
        write_file(&dir, "lone.pyc", b"\0v2");
        assert!(!um.target_is_blocked(None));
        assert_eq!(um.rewind_last(None).unwrap(), vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read(dir.join("lone.pyc")).unwrap(), b"\0v2", "left as it is");
        assert!(um.take_undo_notice().unwrap().contains("lone.pyc"));
        assert_eq!(um.redo_last(None).unwrap(), vec!["a.txt".to_string()]);
        // 다시 적용할 때 또 바뀌어 있어도 마찬가지다.
        let mut um = stored_cache_record(&dir);
        um.rewind_last(None).unwrap();
        write_file(&dir, "lone.pyc", b"\0v3");
        assert_eq!(um.redo_last(None).unwrap().len(), 2);
        assert_eq!(std::fs::read(dir.join("lone.pyc")).unwrap(), b"\0v3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shell_rename_in_a_git_folder_is_undone_completely() {
        let dir = git_repo("rename", &[("tracked.txt", "tracked content\n"), ("sub/in.txt", "inside\n")]);
        write_file(&dir, "untracked.txt", b"untracked content\n");
        // 방금 만든 파일은 새 파일로 보인다 — 만든 시각이 명령보다 앞서게 한다.
        std::thread::sleep(BIRTH_SLACK + Duration::from_millis(300));
        let mut um = UndoManager::new(&dir);
        shell_run(&mut um, "Move-Item tracked.txt renamed.txt; ren untracked.txt other.txt; ren sub moved", || {
            std::fs::rename(dir.join("tracked.txt"), dir.join("renamed.txt")).unwrap();
            std::fs::rename(dir.join("untracked.txt"), dir.join("other.txt")).unwrap();
            std::fs::rename(dir.join("sub"), dir.join("moved")).unwrap();
        });
        um.rewind_last(None).unwrap();
        for old in ["tracked.txt", "untracked.txt", "sub/in.txt"] {
            assert!(dir.join(old).is_file(), "{old} comes back");
        }
        for new in ["renamed.txt", "other.txt", "moved/in.txt"] {
            assert!(!dir.join(new).exists(), "{new} is gone");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-089: 작업 폴더의 파일을 지우고 밖에서 같은 내용 · 같은 만든 시각의 파일을 옮겨 왔다 — 사용자의 것이라 남긴다.
    /// 옛 이름으로 새 파일을 쓴 이름 바꾸기(`Move-Item a a.bak; Set-Content a`)는 백업까지 완전히 되돌린다.
    #[test]
    fn undo_tells_a_renamed_file_from_one_moved_in_from_outside() {
        for with_git in [false, true] {
            let files = [("a.txt", "same\n"), ("b.txt", "second\n"), ("c.txt", "same\n")];
            let dir = if with_git { git_repo("moved-in", &files) } else { temp_ws("moved-in") };
            files.iter().for_each(|(name, text)| write_file(&dir, name, text.as_bytes()));
            let outside = temp_ws("outside");
            write_file(&outside, "a.txt", b"same\n");
            #[cfg(windows)]
            {
                use std::os::windows::fs::FileTimesExt;
                let meta = std::fs::metadata(dir.join("a.txt")).unwrap();
                let times = std::fs::FileTimes::new().set_created(meta.created().unwrap()).set_modified(meta.modified().unwrap());
                std::fs::OpenOptions::new().write(true).open(outside.join("a.txt")).unwrap().set_times(times).unwrap();
            }
            std::thread::sleep(BIRTH_SLACK + Duration::from_millis(300));
            let mut um = UndoManager::new(&dir);
            shell_run(&mut um, "Remove-Item a.txt; Move-Item ../o/a.txt a.old.txt; Move-Item b.txt b.bak; Set-Content b.txt new; Move-Item c.txt c2.txt; Add-Content c2.txt more", || {
                std::fs::remove_file(dir.join("a.txt")).unwrap();
                std::fs::rename(outside.join("a.txt"), dir.join("a.old.txt")).unwrap();
                std::fs::rename(dir.join("b.txt"), dir.join("b.bak")).unwrap();
                write_file(&dir, "b.txt", b"new\n");
                std::fs::rename(dir.join("c.txt"), dir.join("c2.txt")).unwrap();
                append(&dir, "c2.txt", "more");
            });
            let notices = um.take_notices().join("\n");
            assert!(notices.contains("a.old.txt") && !notices.contains("b.bak") && !notices.contains("c2.txt"), "git={with_git}: {notices}");
            um.rewind_last(None).unwrap();
            for (name, text) in files.into_iter().chain([("a.old.txt", "same\n")]) {
                assert_eq!(read_text(&dir, name).as_deref(), Some(text), "{name}, git={with_git}");
            }
            assert!(!dir.join("b.bak").exists() && !dir.join("c2.txt").exists(), "git={with_git}");
            um.redo_last(None).unwrap();
            assert_eq!((read_text(&dir, "b.txt").as_deref(), read_text(&dir, "b.bak").as_deref()), (Some("new\n"), Some("second\n")), "git={with_git}");
            for folder in [&dir, &outside] {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }

    /// 49차 BUG-037: 형식을 맞추지 못한 채 두 인코딩이 섞인 파일은 이름을 들어 알린다.
    #[cfg(windows)]
    #[test]
    fn a_file_left_with_two_encodings_is_announced_once() {
        let code_page = |text: &str| crate::tools::encode_code_page(text).unwrap().0;
        if std::str::from_utf8(&code_page("이름")).is_ok() {
            return;
        }
        for with_git in [false, true] {
            let dir = if with_git { git_repo("two-encodings", &[("x.txt", "x\n")]) } else { temp_ws("two-encodings") };
            write_file(&dir, "a.txt", &code_page("이름\r\n"));
            write_file(&dir, "same.txt", &code_page("이름\r\n"));
            let mut um = UndoManager::new(&dir);
            for expected in [true, false] {
                shell_run(&mut um, "gci *.txt | % { '감' >> $_ }", || {
                    for (name, line) in [("a.txt", "감\r\n".as_bytes()), ("same.txt", &code_page("감\r\n"))] {
                        let old = std::fs::read(dir.join(name)).unwrap();
                        write_file(&dir, name, &[&old, line].concat());
                    }
                });
                let notices = um.take_notices().join("\n");
                assert_eq!(notices.contains("a.txt"), expected, "git={with_git}: {notices}");
                assert!(!notices.contains("same.txt"), "git={with_git}: {notices}");
                assert!(!notices.contains("Check the encoding") && !notices.contains("인코딩 확인"), "git={with_git}: {notices}");
            }
            // 이름만 바꾼 파일은 이 명령이 섞은 것이 아니다.
            shell_run(&mut um, "Rename-Item a.txt b.txt; 'ok' >> log.txt", || {
                std::fs::rename(dir.join("a.txt"), dir.join("b.txt")).unwrap();
                write_file(&dir, "log.txt", b"ok\r\n");
            });
            let notices = um.take_notices().join("\n");
            assert!(notices.contains("b.txt") && (notices.contains("Check the encoding") || notices.contains("인코딩 확인")), "git={with_git}: {notices}");
            assert!(!notices.contains("Mixed encodings") && !notices.contains("이 셸 명령이"), "git={with_git}: {notices}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// 49차 BUG-089: 이름을 바꾼 뒤 같은 명령이 내용까지 고쳤다 — 새 이름이 남으면 안 된다.
    #[test]
    fn a_file_renamed_and_edited_by_one_command_is_undone_completely() {
        for with_git in [false, true] {
            let files = [("a.txt", "first\n"), ("b.txt", "second\n"), ("sub/c.txt", "third\n")];
            let dir = if with_git { git_repo("rename-edit", &files) } else { temp_ws("rename-edit") };
            for (name, text) in files {
                if !with_git {
                    std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
                    write_file(&dir, name, text.as_bytes());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            write_file(&dir, "extra.txt", b"not in git\n");
            std::thread::sleep(BIRTH_SLACK + Duration::from_millis(300));
            let mut um = UndoManager::new(&dir);
            shell_run(&mut um, "Move-Item a.txt a2.txt; Add-Content a2.txt more; Move-Item b.txt b2.txt; Move-Item extra.txt extra2.txt; Add-Content extra2.txt more", || {
                for (old, new) in [("a.txt", "a2.txt"), ("b.txt", "b2.txt"), ("extra.txt", "extra2.txt")] {
                    std::fs::rename(dir.join(old), dir.join(new)).unwrap();
                }
                append(&dir, "a2.txt", "more");
                append(&dir, "extra2.txt", "more");
            });
            assert!(um.take_notices().is_empty(), "git={with_git}");
            um.rewind_last(None).unwrap();
            assert_eq!(read_text(&dir, "a.txt").as_deref().map(str::trim_end), Some("first"), "git={with_git}");
            assert_eq!(read_text(&dir, "extra.txt").as_deref(), Some("not in git\n"), "git={with_git}");
            for new in ["a2.txt", "b2.txt", "extra2.txt"] {
                assert!(!dir.join(new).exists(), "{new} is gone, git={with_git}");
            }
            um.redo_last(None).unwrap();
            assert!(read_text(&dir, "a2.txt").is_some_and(|t| t.contains("more")) && !dir.join("a.txt").exists(), "git={with_git}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_by_another_program_is_reported_as_locked_not_changed() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp_ws("locked");
        write_file(&dir, "a.txt", b"original\n");
        let mut um = UndoManager::new(&dir);
        write_turn(&mut um, &dir, &[("a.txt", "changed\n")]);
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("a.txt")).unwrap();
        for force in [false, true] {
            let err = match force {
                false => um.rewind_last(None).expect_err("locked"),
                true => um.rewind_with_override_detail(None, true, false).expect_err("locked"),
            };
            assert_eq!(err["restoreFailed"], true, "{err}");
        }
        assert!(!um.target_is_blocked(None), "a lock is not a conflict");
        drop(held);
        assert_eq!(um.rewind_last(None).unwrap(), vec!["a.txt".to_string()]);
        // 다시 적용도 같다.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("a.txt")).unwrap();
        assert_eq!(um.redo_last(None).expect_err("locked")["restoreFailed"], true);
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redo_skip_passes_a_blocked_redo() {
        let (dir, mut um) = two_turns("redo-skip");
        um.rewind_last(None).unwrap();
        um.rewind_last(None).unwrap();
        write_file(&dir, "x.txt", b"edited by hand\n");
        assert!(um.redo_last(None).is_err());
        assert_eq!(um.redo_skipping(), (Vec::new(), true));
        assert_eq!(std::fs::read_to_string(dir.join("x.txt")).unwrap(), "edited by hand\n");
        assert_eq!(um.redo_skipping().0.len(), 2, "the next redo is reachable");
        assert_eq!(contents(&dir, &["a.txt", "b.txt"]), ["a1", "b1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 파일 여러 개를 `bytes` 크기로 고친 실행.
    fn large_turn(um: &mut UndoManager, dir: &Path, prefix: &str, files: usize, bytes: usize) {
        um.start_prompt();
        for i in 0..files {
            let name = format!("{prefix}{i}.txt");
            write_file(dir, &name, format!("{prefix}{i} before\n").repeat(bytes / 16).as_bytes());
            um.record_before(&name);
            write_file(dir, &name, format!("{prefix}{i} after!\n").repeat(bytes / 16).as_bytes());
            um.record_after(&name);
        }
        um.commit_completed();
    }

    #[test]
    fn a_large_change_keeps_the_older_steps_and_can_be_redone() {
        let dir = temp_ws("large-step");
        write_file(&dir, "small.txt", b"s0\n");
        let mut um = UndoManager::new(&dir);
        write_turn(&mut um, &dir, &[("small.txt", "s1\n")]);
        um.save(&dir).unwrap();
        large_turn(&mut um, &dir, "big", 16, 400 * 1024);
        um.save(&dir).unwrap();
        assert!(std::fs::metadata(crate::storage::path(&dir, "undo.json")).unwrap().len() < 1024 * 1024);
        let mut um = UndoManager::load(&dir);
        assert_eq!(um.rewind_last(None).unwrap().len(), 16);
        um.save(&dir).unwrap();
        let mut um = UndoManager::load(&dir);
        assert_eq!(um.redo_last(None).unwrap().len(), 16, "the large step can be redone");
        um.rewind_last(None).unwrap();
        assert_eq!(um.rewind_last(None).unwrap(), vec!["small.txt".to_string()], "the older step is still there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_undo_store_has_a_ceiling_and_says_what_it_drops() {
        let dir = temp_ws("ceiling");
        let mut um = UndoManager::new(&dir);
        um.blob_cap = 4 * 1024 * 1024;
        large_turn(&mut um, &dir, "first", 1, 600 * 1024);
        large_turn(&mut um, &dir, "second", 1, 600 * 1024);
        assert!(um.take_notices().is_empty());
        large_turn(&mut um, &dir, "third", 1, 900 * 1024);
        large_turn(&mut um, &dir, "fourth", 1, 900 * 1024);
        let notices = um.take_notices();
        assert!(notices.iter().any(|n| n.contains("4MB")), "{notices:?}");
        assert!(um.checkpoints.len() < 4);

        // 실행 하나가 제 몫(절반)을 넘으면 넘는 파일은 그때 알린다.
        um.start_prompt();
        for name in ["x.txt", "y.txt"] {
            write_file(&dir, name, format!("{name} before\n").repeat(75 * 1024).as_bytes());
            um.record_before(name);
            write_file(&dir, name, format!("{name} after!\n").repeat(75 * 1024).as_bytes());
            um.record_after(name);
        }
        let skipped: Vec<String> = um.open_unreadable_files().into_iter().map(|(path, _)| path).collect();
        assert_eq!(skipped, ["y.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod plan32_tests {
    use super::*;

    /// Y-08: Undo 상한(10 MiB)을 넘는 파일은 읽지 않고 사유만 적는다.
    #[test]
    fn oversize_files_are_recorded_without_being_read() {
        let dir = std::env::temp_dir().join(format!("cc-y08-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.bin");
        std::fs::write(&big, vec![b'x'; MAX_SNAPSHOT_BYTES + 10]).unwrap();
        assert!(read_within_snapshot_cap(&big).is_err());
        let side = read_snapshot_side_in(&big, &dir);
        assert!(side.unreadable && side.existed == Some(true), "{:?}", side.reason);
        std::fs::write(dir.join("small.txt"), "ok").unwrap();
        assert_eq!(read_within_snapshot_cap(&dir.join("small.txt")).unwrap(), b"ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

}

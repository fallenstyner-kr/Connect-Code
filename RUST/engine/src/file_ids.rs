//! 파일의 고유 번호 — 이름을 바꾸거나 옮겨도 그대로다.
//!
//! 명령 뒤에 나타난 옛 파일이 작업 폴더에 있던 것의 새 이름인지, 밖에서 옮겨 온 사용자의 것인지는 내용이나 만든
//! 시각으로 가릴 수 없다 — 백업은 둘 다 같다(49차 BUG-089). 폴더 하나를 한 번에 읽으므로 파일을 열지 않는다.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::Path;

pub type FileId = u128;

const THREADS: usize = 8;

/// `root` 아래 파일들의 번호. 번호를 주지 않는 드라이브(FAT · 일부 네트워크)면 `None`. 없는 파일은 빠진다.
pub fn of_files<'a>(root: &Path, rels: impl Iterator<Item = &'a str>) -> Option<Vec<(String, FileId)>> {
    let mut folders: HashMap<&str, HashSet<&str>> = HashMap::new();
    for rel in rels {
        let (folder, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        folders.entry(folder).or_default().insert(name);
    }
    let folders: Vec<(&str, HashSet<&str>)> = folders.into_iter().collect();
    let read = |part: &[(&str, HashSet<&str>)]| -> Option<Vec<(String, FileId)>> {
        let mut found = Vec::new();
        for (folder, names) in part {
            for (name, id) in in_folder(&root.join(folder))? {
                let Some(name) = name.to_str().filter(|name| names.contains(name)) else { continue };
                found.push((if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }, id));
            }
        }
        Some(found)
    };
    let chunk = folders.len().div_ceil(THREADS).max(16);
    std::thread::scope(|scope| {
        let workers: Vec<_> = folders.chunks(chunk).map(|part| scope.spawn(move || read(part))).collect();
        let parts: Option<Vec<_>> = workers.into_iter().map(|worker| worker.join().ok().flatten()).collect();
        Some(parts?.concat())
    })
}

/// `folder` 바로 아래 것들의 이름과 번호. 폴더가 없으면 비어 있다.
#[cfg(unix)]
fn in_folder(folder: &Path) -> Option<Vec<(OsString, FileId)>> {
    use std::os::unix::fs::DirEntryExt;
    match std::fs::read_dir(folder) {
        Ok(entries) => Some(entries.flatten().map(|e| (e.file_name(), FileId::from(e.ino()))).collect()),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Some(Vec::new()),
        Err(_) => None,
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandleEx(file: isize, class: i32, info: *mut u64, size: u32) -> i32;
}

#[cfg(windows)]
fn in_folder(folder: &Path) -> Option<Vec<(OsString, FileId)>> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    const LIST_DIRECTORY: u32 = 1;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const NO_MORE_FILES: i32 = 18;
    // 목록의 종류와 그 구조체에서 번호(길이)와 이름이 놓인 자리. ReFS 의 128비트 번호는 앞의 것만 준다.
    const EXTENDED: (i32, usize, usize, usize) = (19, 72, 16, 88);
    const BOTH: (i32, usize, usize, usize) = (10, 96, 8, 104);
    const NAME_LENGTH: usize = 60;

    let opened = std::fs::OpenOptions::new().access_mode(LIST_DIRECTORY).share_mode(7).custom_flags(BACKUP_SEMANTICS).open(folder);
    let dir = match opened {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let mut found = Vec::new();
    let mut buffer = vec![0u64; 8 * 1024];
    for (class, id_at, id_size, name_at) in [EXTENDED, BOTH] {
        loop {
            let size = std::mem::size_of_val(buffer.as_slice());
            // SAFETY: 핸들은 `dir` 이 살아 있는 동안 유효하고, 버퍼는 8바이트로 맞춰져 있으며 크기를 그대로 넘긴다.
            let ok = unsafe { GetFileInformationByHandleEx(dir.as_raw_handle() as isize, class, buffer.as_mut_ptr(), size as u32) };
            if ok == 0 {
                if std::io::Error::last_os_error().raw_os_error() == Some(NO_MORE_FILES) {
                    return Some(found);
                }
                break;
            }
            // SAFETY: 같은 버퍼를 바이트로 읽는다.
            let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
            let mut at = 0usize;
            loop {
                let number = |from: usize, len: usize| bytes[at + from..at + from + len].iter().rev().fold(0u128, |n, b| n << 8 | u128::from(*b));
                let name = &bytes[at + name_at..at + name_at + number(NAME_LENGTH, 4) as usize];
                let name: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let id = number(id_at, id_size);
                // 번호가 없는 드라이브는 0 이나 -1 을 준다.
                if id == 0 || id == (1u128 << (id_size * 8 - 1) << 1).wrapping_sub(1) {
                    return None;
                }
                found.push((OsString::from_wide(&name), id));
                match number(0, 4) as usize {
                    0 => break,
                    next => at += next,
                }
            }
        }
        // 첫 종류를 모르는 드라이브면 옛 종류로 다시 묻는다. 도중에 끊겼으면 모르는 것이다.
        if !found.is_empty() {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_keeps_its_number_when_renamed_and_a_new_one_gets_its_own() {
        let dir = std::env::temp_dir().join(format!("connect-file-ids-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        // 한 번에 받는 목록보다 많아도 전부 나온다.
        let many: Vec<String> = (0..700).map(|i| format!("sub/긴 이름의 파일 {i:04} {}.txt", "x".repeat(40))).collect();
        for rel in many.iter().map(String::as_str).chain(["a.txt", "b.txt"]) {
            std::fs::write(dir.join(rel), "same").unwrap();
        }
        let ids = |rels: &[&str]| -> HashMap<String, FileId> { of_files(&dir, rels.iter().copied()).unwrap().into_iter().collect() };
        let all = of_files(&dir, many.iter().map(String::as_str)).unwrap();
        assert_eq!(all.len(), 700);
        assert_eq!(all.iter().map(|(_, id)| *id).collect::<HashSet<_>>().len(), 700);
        let before = ids(&["a.txt", "b.txt", "none.txt", "nowhere/c.txt"]);
        assert_eq!(before.len(), 2);
        std::fs::rename(dir.join("a.txt"), dir.join("sub/moved.txt")).unwrap();
        std::fs::write(dir.join("a.txt"), "same").unwrap();
        let after = ids(&["a.txt", "b.txt", "sub/moved.txt"]);
        assert_eq!((after["sub/moved.txt"], after["b.txt"]), (before["a.txt"], before["b.txt"]));
        assert_ne!(after["a.txt"], before["a.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

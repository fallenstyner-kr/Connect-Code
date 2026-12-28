//! 설정 파일의 "읽고 고쳐 쓰기" 를 한 번에 하나씩 한다.
//!
//! 시작 직후의 모델 동기화(백그라운드)와 화면에서의 선택(워커)이 겹치면 한쪽 변경이
//! 사라지거나, 쓰는 중의 빈 파일을 읽어 설정 전체를 덮어쓸 수 있었다.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

static LOCK: Mutex<()> = Mutex::new(());

/// 읽기부터 쓰기까지 쥐고 있는 잠금. 재진입할 수 없다 — 쥔 채로 다른 쓰기 함수를 부르지 않는다.
pub fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 임시 파일에 쓴 뒤 바꿔 끼운다 — 읽는 쪽은 옛 내용이나 새 내용 전체만 본다.
/// 엔진의 `atomic_write` 를 쓴다: 호출마다 고유한 임시 이름(같은 프로세스의 동시 저장이 서로의 임시 파일을 밟지 않는다)과
/// Windows 에서 잠깐 잡힌 파일을 위한 교체 재시도가 있고, 끝내 못 바꾸면 오류로 알린다(부분 기록으로 덮어쓰지 않는다).
pub fn replace(path: &str, contents: &str) -> std::io::Result<()> {
    let target = Path::new(path);
    // `atomic_write` 는 없는 폴더를 만들지만, 설정 저장은 상위 폴더가 사라졌으면 실패로 알려야 한다(엉뚱한 곳에 새 설정을 만들지 않는다).
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        if !parent.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("folder not found: {}", parent.display())));
        }
    }
    if let Some(why) = would_stop_loading(target, contents) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, why));
    }
    connect_engine::storage::atomic_write(target, contents.as_bytes())
}

/// 지금 읽히는(또는 없는) 설정 파일을 프로그램이 읽지 못하는 내용으로 바꾸려 하면 그 이유. 이미 못 읽는 파일은 고칠 수 있게 둔다.
fn would_stop_loading(target: &Path, contents: &str) -> Option<String> {
    let new: serde_json::Value = serde_json::from_str(contents).ok()?;
    let (setting, why) = connect_engine::config::settings_file_problem(&new)?;
    let old = std::fs::read_to_string(target).ok().and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok());
    if old.is_some_and(|old: serde_json::Value| connect_engine::config::settings_file_problem(&old).is_some()) {
        return None;
    }
    Some(connect_engine::i18n::tr(
        &format!("설정 '{setting}' 때문에 프로그램이 설정 파일을 읽지 못하게 되어 저장하지 않았습니다. 값을 확인해 주세요. ({why})"),
        &format!("Not saved: the setting '{setting}' would make the settings file unreadable. Check its value. ({why})"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_overwrites_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("connect-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        let path = file.to_str().unwrap();
        replace(path, "{\"a\":1}").unwrap();
        replace(path, "{\"a\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"a\":2}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_updates_keep_both_changes() {
        let dir = std::env::temp_dir().join(format!("connect-cfg-race-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        let path = file.to_str().unwrap().to_string();
        replace(&path, "{}").unwrap();
        let writers: Vec<_> = (0..4)
            .map(|writer| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for round in 0..25 {
                        let _guard = lock();
                        let raw = std::fs::read_to_string(&path).unwrap();
                        let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
                        value[format!("w{writer}-{round}")] = serde_json::json!(true);
                        replace(&path, &value.to_string()).unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 100);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

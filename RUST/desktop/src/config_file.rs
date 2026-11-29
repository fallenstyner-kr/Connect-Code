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
/// 바꿔 끼울 수 없는 환경(다른 프로그램이 파일을 잡고 있는 경우)에서는 그대로 덮어쓴다.
pub fn replace(path: &str, contents: &str) -> std::io::Result<()> {
    let temp = format!("{path}.tmp-{}", std::process::id());
    std::fs::write(&temp, contents)?;
    if std::fs::rename(&temp, Path::new(path)).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&temp);
    std::fs::write(path, contents)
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

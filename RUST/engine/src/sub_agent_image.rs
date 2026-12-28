//! 이미지 생성 서버를 하위 에이전트의 서버로 쓴다 — 프로바이더 `openai_images`.
//!
//! 하위 에이전트의 서버는 보통 채팅 API(`/chat/completions`)를 부른다. 이미지 생성 전용 서버(stable-diffusion.cpp 등)는
//! `/images/generations` 만 있어 채팅을 부르면 늘 404 였다. 이 프로바이더는 같은 자리에서 **지시문을 프롬프트로** 이미지 API 를
//! 부르고, 만든 파일의 경로를 답으로 돌려준다. **입력 이미지가 있으면 `/images/edits`(multipart: `image[]` 파일들 + `prompt`)** 로
//! 보내 그 그림을 바탕으로 고친다(stable-diffusion.cpp 는 입력 그림을 참조 이미지로 쓴다). 마스크·여러 장 생성은 지원하지 않는다.
//!
//! 파일은 작업 폴더가 아니라 **데이터 루트의 `generated-images/`** 에 둔다 — 하위 에이전트는 승인을 물을 수 없고, 작업 폴더에
//! 파일을 만드는 일은 메인 에이전트의 도구(승인 규칙을 따른다)가 그 경로에서 복사해 간다.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::agent_manager::AgentServerConfig;

/// 프로바이더 이름(설정 파일 · 화면에서 쓰는 값).
pub const PROVIDER: &str = "openai_images";
/// 응답 대기 한도를 정하지 않았을 때의 초 — 로컬 생성 서버는 한 장에 1~4분이 걸린다.
pub const DEFAULT_TIMEOUT_SEC: u64 = 300;
/// 크기를 정하지 않았을 때 — 로컬 생성 서버가 가장 흔히 받는 크기.
pub const DEFAULT_IMAGE_SIZE: &str = "512x512";
/// 응답 본문(base64 이미지) 상한. 일반 JSON 상한(16 MiB)으로는 큰 이미지가 잘린다.
const RESPONSE_MAX_BYTES: usize = 48 * 1024 * 1024;
/// 프롬프트 길이 상한(글자) — 생성 모델은 긴 글을 받지 않고, 서버가 거절하면 사유가 흐려진다.
const PROMPT_MAX_CHARS: usize = 4000;

/// `WxH`(각 64~4096)이면 그대로, 아니면 기본 크기.
pub fn image_size_or_default(size: &str) -> String {
    let ok = size.trim().split_once(['x', 'X']).and_then(|(w, h)| {
        let (w, h) = (w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?);
        ((64..=4096).contains(&w) && (64..=4096).contains(&h)).then_some((w, h))
    });
    match ok {
        Some((w, h)) => format!("{w}x{h}"),
        None => DEFAULT_IMAGE_SIZE.to_string(),
    }
}

/// 프롬프트에서 `<sd_cpp_extra_args>…</sd_cpp_extra_args>` 를 지운다. stable-diffusion.cpp 는 그 안의 JSON 으로 단계 수 · 크기 ·
/// LoRA 같은 서버 내부 값을 바꾸는데, 프롬프트는 (웹·파일에서 읽은 글에 홀린) 모델이 쓴 글이라 서버를 몇 시간씩 붙잡게 만들 수 있다
/// (OpenAI 형 API 에는 취소가 없다). 닫는 태그가 없으면 열린 곳부터 끝까지 지운다.
fn strip_server_directives(text: &str) -> String {
    const OPEN: &str = "<sd_cpp_extra_args";
    const CLOSE: &str = "</sd_cpp_extra_args>";
    let mut out = String::new();
    let mut rest = text;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(start) = lower.find(OPEN) else { break };
        out.push_str(&rest[..start]);
        rest = match lower[start..].find(CLOSE) {
            Some(end) => &rest[start + end + CLOSE.len()..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// 호출 본문(`TaskPayload` JSON)에서 프롬프트를 뽑는다 — 지시(`objective`), 비었으면 배경(`contextSummary`/`context_summary`).
/// JSON 이 아니면 받은 글 그대로.
pub fn prompt_from_payload(user_content: &str) -> String {
    let text = match serde_json::from_str::<Value>(user_content) {
        Ok(v) => {
            let pick = |keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            pick(&["objective"]).or_else(|| pick(&["context_summary", "contextSummary"])).unwrap_or_default()
        }
        Err(_) => user_content.trim().to_string(),
    };
    strip_server_directives(&text).trim().chars().take(PROMPT_MAX_CHARS).collect()
}

/// 이미지 서버는 요청을 한 번에 하나씩 차례로 처리한다. 병렬로 부르면 뒤 요청은 줄 서 있는 시간까지 응답 한도에 들어가 시간 초과가 되고,
/// 서버는 끊긴 요청도 끝까지 만든다 — 그래서 이 프로세스에서는 한 번에 하나만 보낸다(기다리는 동안 중지는 바로 듣는다).
static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 이미지 바이트의 종류(매직 넘버)로 확장자를 정한다 — 모르면 `png`(요청이 PNG 였다).
fn extension_of(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "png"
    }
}

fn is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG") || bytes.starts_with(&[0xFF, 0xD8, 0xFF]) || (bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// 응답 `data[].b64_json` 을 풀어 이미지 바이트 목록으로. 이미지가 아닌 것은 버리고, `url` 만 있으면 사유를 돌려준다.
pub fn images_from_response(resp: &Value) -> Result<Vec<Vec<u8>>, String> {
    let items = resp["data"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    let mut url_only = false;
    for item in &items {
        if let Some(b64) = item["b64_json"].as_str() {
            let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
                Ok(bytes) if is_image(&bytes) => out.push(bytes),
                _ => {}
            }
        } else if item["url"].is_string() {
            url_only = true;
        }
    }
    if !out.is_empty() {
        return Ok(out);
    }
    Err(if url_only {
        crate::i18n::tr(
            "서버가 이미지를 주소(url)로만 돌려줬습니다. base64(b64_json)로 돌려주는 서버만 지원합니다.",
            "The server returned the image only as a URL. Only servers that return base64 (b64_json) are supported.",
        )
    } else {
        crate::i18n::tr(
            "서버 응답에 이미지가 없습니다(data[].b64_json 없음 또는 이미지 형식이 아님).",
            "The server response holds no image (no data[].b64_json, or not an image format).",
        )
    })
}

fn output_dir(cwd: &Path) -> PathBuf {
    crate::storage::root(cwd).join("generated-images")
}

/// 이미지를 저장하고 경로를 돌려준다. 이름은 시각 + 무작위 8자리 + 번호라 겹치지 않는다.
fn save_images(dir: &Path, images: &[Vec<u8>]) -> Result<Vec<PathBuf>, String> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let mut paths = Vec::new();
    for (i, bytes) in images.iter().enumerate() {
        let path = dir.join(format!("img-{stamp}-{}-{}.{}", &tag[..8], i + 1, extension_of(bytes)));
        crate::storage::atomic_write(&path, bytes).map_err(|e| {
            crate::i18n::tr(&format!("이미지를 저장하지 못했습니다({}): {e}", path.display()), &format!("Could not save the image ({}): {e}", path.display()))
        })?;
        paths.push(path);
    }
    Ok(paths)
}

/// `multipart/form-data` 본문을 만든다 — 글 칸들 다음에 파일 칸들. 파일 이름은 우리가 정한 `image-N.ext` 라 따옴표·줄바꿈이 없다.
fn multipart_body(boundary: &str, fields: &[(&str, String)], files: &[(&str, String, &str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, value) in fields {
        out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    for (name, filename, mime, bytes) in files {
        out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// 입력 이미지 `(MIME, Base64)` 들을 `image[]` 파일 칸으로. 풀 수 없는 것은 오류 — 조용히 빼면 "고쳐 달라"가 새로 그리기가 된다.
fn image_parts(images: &[(&'static str, String)]) -> Result<Vec<(&'static str, String, &'static str, Vec<u8>)>, String> {
    images
        .iter()
        .enumerate()
        .map(|(i, (mime, b64))| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()).map_err(|e| {
                crate::i18n::tr(&format!("입력 이미지 {}번을 읽지 못했습니다: {e}", i + 1), &format!("Could not read input image {}: {e}", i + 1))
            })?;
            let ext = match *mime {
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                "image/gif" => "gif",
                _ => "png",
            };
            Ok(("image[]", format!("image-{}.{ext}", i + 1), *mime, bytes))
        })
        .collect()
}

/// 이미지 서버를 불러 한 장을 만든다. `images`(입력 그림)가 있으면 `/images/edits`, 없으면 `/images/generations`.
/// 성공하면 저장 경로가 든 안내 글을 돌려준다.
pub async fn generate(
    server: &AgentServerConfig,
    user_content: &str,
    images: &[(&'static str, String)],
    timeout_sec: u64,
    cwd: &Path,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) -> Result<String, String> {
    if server.mcp_blocked {
        return Err(crate::i18n::tr(
            "계획 모드에서는 이미지를 만들지 않습니다 — 파일이 생기는 일입니다. 실행 모드로 바꿔 다시 시도하세요.",
            "Images are not generated in plan mode because this creates files. Switch to an execution mode and retry.",
        ));
    }
    let prompt = prompt_from_payload(user_content);
    if prompt.trim().is_empty() {
        return Err(crate::i18n::tr("이미지로 만들 지시(프롬프트)가 비어 있습니다.", "The prompt to turn into an image is empty."));
    }
    let base = server.base_url.trim().trim_end_matches('/');
    let editing = !images.is_empty();
    let url = format!("{base}/images/{}", if editing { "edits" } else { "generations" });
    // 만들기는 크기를 늘 정한다(기본 512x512). 고치기는 입력 그림의 크기를 따르는 게 맞아, 사용자가 칸을 채웠을 때만 보낸다.
    let size = if editing { (!server.image_size.trim().is_empty()).then(|| image_size_or_default(&server.image_size)) } else { Some(image_size_or_default(&server.image_size)) };
    let _turn = tokio::select! {
        g = GATE.lock() => g,
        _ = crate::agent_manager::wait_cancelled_opt(cancel) => return Err("cancelled".to_string()),
    };
    let client = crate::http_pool::shared_async_client();
    let mut req = client.post(&url).timeout(Duration::from_secs(timeout_sec));
    if editing {
        let boundary = format!("----connect-code-{}", uuid::Uuid::new_v4().simple());
        let mut fields = vec![("prompt", prompt), ("n", "1".to_string())];
        if let Some(size) = &size {
            fields.push(("size", size.clone()));
        }
        if !server.model_id.trim().is_empty() {
            fields.push(("model", server.model_id.trim().to_string()));
        }
        let body = multipart_body(&boundary, &fields, &image_parts(images)?);
        req = req.header("Content-Type", format!("multipart/form-data; boundary={boundary}")).body(body);
    } else {
        let mut body = json!({ "prompt": prompt, "n": 1, "size": size, "response_format": "b64_json" });
        if !server.model_id.trim().is_empty() {
            body["model"] = json!(server.model_id.trim());
        }
        req = req.json(&body);
    }
    let api_key = server.effective_api_key(cwd);
    if let Some(key) = &api_key {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let resp = tokio::select! {
        r = req.send() => r.map_err(|e| crate::i18n::tr(&format!("이미지 서버 요청 실패: {e}"), &format!("Image server request failed: {e}")))?,
        _ = crate::agent_manager::wait_cancelled_opt(cancel) => return Err("cancelled".to_string()),
    };
    if !resp.status().is_success() {
        let code = resp.status();
        let txt = tokio::select! {
            r = crate::http_pool::read_bounded_text(resp, crate::http_pool::ERROR_BODY_MAX_BYTES) => r.unwrap_or_default(),
            _ = crate::agent_manager::wait_cancelled_opt(cancel) => return Err("cancelled".to_string()),
        };
        return Err(crate::agent_manager::http_failure_message(code, &url, &crate::provider::hide_key(txt, api_key.as_deref())));
    }
    let text = tokio::select! {
        r = crate::http_pool::read_bounded_text(resp, RESPONSE_MAX_BYTES) => r.map_err(|e| crate::i18n::tr(&format!("응답 읽기 실패: {e}"), &format!("Failed to read the response: {e}")))?,
        _ = crate::agent_manager::wait_cancelled_opt(cancel) => return Err("cancelled".to_string()),
    };
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| crate::i18n::tr(&format!("응답 JSON 해석 실패: {e}"), &format!("Failed to parse the response JSON: {e}")))?;
    if val["data"].as_array().map_or(true, Vec::is_empty) {
        if let Some(why) = val["error"]["message"].as_str().or_else(|| val["error"].as_str()) {
            return Err(crate::i18n::tr(&format!("서버가 오류를 보냈습니다: {why}"), &format!("The server reported an error: {why}")));
        }
    }
    let made = images_from_response(&val)?;
    let paths = save_images(&output_dir(cwd), &made)?;
    let list = paths.iter().map(|p| format!("- {}", p.display())).collect::<Vec<_>>().join("\n");
    let size_ko = size.clone().unwrap_or_else(|| "입력 이미지와 같음".to_string());
    let size_en = size.unwrap_or_else(|| "same as the input image".to_string());
    let (how_ko, how_en) = if editing {
        (format!("입력 이미지 {}장을 바탕으로 ", images.len()), format!("from {} input image(s) ", images.len()))
    } else {
        (String::new(), String::new())
    };
    let model = server.model_id.trim();
    Ok(crate::i18n::tr(
        &format!("{how_ko}이미지 {}장을 만들었습니다 (모델 {model}, 크기 {size_ko}).\n저장 위치:\n{list}\n작업 폴더에서 쓰려면 이 파일을 복사하세요(하위 에이전트는 작업 폴더에 파일을 만들 수 없습니다).", paths.len()),
        &format!("Generated {} image(s) {how_en}(model {model}, size {size_en}).\nSaved at:\n{list}\nCopy the file into the workspace to use it there (sub-agents cannot create files in the workspace).", paths.len()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_b64() -> String {
        // 8바이트 PNG 서명 + 아무 바이트 — `is_image` 는 서명만 본다.
        base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nxxxx")
    }

    #[test]
    fn size_must_be_width_x_height_in_range_else_default() {
        assert_eq!(image_size_or_default("768x512"), "768x512");
        assert_eq!(image_size_or_default(" 1024X1024 "), "1024x1024");
        for bad in ["", "abc", "512", "10x10", "99999x512", "512x", "-5x512"] {
            assert_eq!(image_size_or_default(bad), DEFAULT_IMAGE_SIZE, "{bad:?}");
        }
    }

    #[test]
    fn the_prompt_is_the_objective_then_the_context_then_the_raw_text() {
        assert_eq!(prompt_from_payload(r#"{"objective":" a red fox ","context_summary":"long background"}"#), "a red fox");
        assert_eq!(prompt_from_payload(r#"{"objective":"","context_summary":"only context"}"#), "only context");
        assert_eq!(prompt_from_payload("just text"), "just text");
        assert_eq!(prompt_from_payload(&format!(r#"{{"objective":"{}"}}"#, "가".repeat(5000))).chars().count(), PROMPT_MAX_CHARS);
    }

    #[test]
    fn server_directives_in_the_prompt_are_removed() {
        assert_eq!(prompt_from_payload(r#"{"objective":"a cat <sd_cpp_extra_args>{\"sample_params\":{\"sample_steps\":99999}}</sd_cpp_extra_args> on a mat"}"#), "a cat  on a mat");
        assert_eq!(strip_server_directives("x <SD_CPP_EXTRA_ARGS>{} y"), "x ", "unclosed tag cuts to the end");
        assert_eq!(strip_server_directives("a<sd_cpp_extra_args>1</sd_cpp_extra_args>b<sd_cpp_extra_args>2</sd_cpp_extra_args>c"), "abc");
        assert_eq!(strip_server_directives("plain 한글"), "plain 한글");
        // 태그만 있던 프롬프트는 비어 `generate` 가 거절한다.
        assert!(prompt_from_payload(r#"{"objective":"<sd_cpp_extra_args>{}</sd_cpp_extra_args>"}"#).is_empty());
    }

    #[test]
    fn only_base64_images_are_accepted_and_a_url_only_answer_says_so() {
        let ok = images_from_response(&json!({ "data": [{ "b64_json": png_b64() }, { "b64_json": "!!!not base64!!!" }] })).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(extension_of(&ok[0]), "png");
        let not_image = base64::engine::general_purpose::STANDARD.encode(b"hello world, not an image");
        assert!(images_from_response(&json!({ "data": [{ "b64_json": not_image }] })).is_err());
        let url_only = images_from_response(&json!({ "data": [{ "url": "http://x/y.png" }] })).unwrap_err();
        assert!(url_only.contains("URL") || url_only.contains("url"), "{url_only}");
        assert!(images_from_response(&json!({})).is_err());
    }

    #[test]
    fn the_multipart_body_has_text_fields_then_image_files_and_a_closing_boundary() {
        let imgs = vec![("image/jpeg", base64::engine::general_purpose::STANDARD.encode(b"\xFF\xD8\xFFjpgdata"))];
        let parts = image_parts(&imgs).unwrap();
        let body = multipart_body("BB", &[("prompt", "한글 prompt".into()), ("n", "1".into())], &parts);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.starts_with("--BB\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\n한글 prompt\r\n--BB\r\n"), "{text}");
        assert!(text.contains("name=\"image[]\"; filename=\"image-1.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"), "{text}");
        assert!(body.windows(10).any(|w| w == b"\xFF\xD8\xFFjpgdata"), "binary kept as is");
        assert!(text.ends_with("\r\n--BB--\r\n"), "{text}");
        assert!(image_parts(&[("image/png", "!!not base64".into())]).is_err());
    }

    /// 병렬로 불러도 서버에는 한 번에 하나만 간다 — 겹치면 뒤 요청이 줄 선 시간까지 응답 한도에 들어간다.
    #[tokio::test]
    async fn parallel_calls_reach_the_server_one_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (active, max_seen) = (std::sync::Arc::new(AtomicUsize::new(0)), std::sync::Arc::new(AtomicUsize::new(0)));
        let (a, m) = (active.clone(), max_seen.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let (a, m) = (a.clone(), m.clone());
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = sock.read(&mut buf).await;
                    m.fetch_max(a.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    a.fetch_sub(1, Ordering::SeqCst);
                    let body = format!(r#"{{"data":[{{"b64_json":"{}"}}]}}"#, base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nP"));
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        let dir = std::env::temp_dir().join(format!("connect-imggate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _root = crate::session::TestRootGuard::set(&dir.join("data"));
        let server = AgentServerConfig { base_url: format!("http://{addr}/v1"), model_id: "m".into(), provider_type: PROVIDER.into(), ..Default::default() };
        let prompts: Vec<String> = (0..4).map(|i| format!("{{\"objective\":\"cat {i}\"}}")).collect();
        let calls = prompts.iter().map(|p| generate(&server, p, &[], 20, &dir, None));
        for r in futures_util::future::join_all(calls).await {
            assert!(r.is_ok(), "{r:?}");
        }
        assert_eq!(max_seen.load(Ordering::SeqCst), 1, "never two requests at once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 응답을 기다리는 중에도, 앞 요청이 줄 세우는 중에도 중지는 바로 듣는다.
    #[tokio::test]
    async fn cancel_is_heard_while_waiting_for_the_server_and_while_queued() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock); // 받고 답하지 않는다.
            }
        });
        let dir = std::env::temp_dir().join(format!("connect-imgcancel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _root = crate::session::TestRootGuard::set(&dir.join("data"));
        let server = AgentServerConfig { base_url: format!("http://{addr}/v1"), model_id: "m".into(), provider_type: PROVIDER.into(), ..Default::default() };
        let (tx, rx) = tokio::sync::watch::channel(false);
        let started = std::time::Instant::now();
        // 첫 호출은 서버 답을 기다리고, 둘째는 그 뒤에 줄 선다 — 둘 다 중지에 끝나야 한다.
        let canceller = async { tokio::time::sleep(Duration::from_millis(300)).await; tx.send(true).unwrap(); };
        let (a, b, _) = tokio::join!(
            generate(&server, r#"{"objective":"one"}"#, &[], 60, &dir, Some(&rx)),
            generate(&server, r#"{"objective":"two"}"#, &[], 60, &dir, Some(&rx)),
            canceller
        );
        assert_eq!((a.unwrap_err().as_str(), b.unwrap_err().as_str()), ("cancelled", "cancelled"));
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extension_follows_the_image_signature() {
        assert_eq!(extension_of(b"\xFF\xD8\xFF\xE0abc"), "jpg");
        assert_eq!(extension_of(b"RIFF\x00\x00\x00\x00WEBPVP8 "), "webp");
        assert_eq!(extension_of(b"\x89PNG\r\n\x1a\n"), "png");
    }

    #[test]
    fn saved_images_get_distinct_names_with_the_right_extension() {
        let dir = std::env::temp_dir().join(format!("connect-imgsave-{}", uuid::Uuid::new_v4()));
        let imgs = vec![b"\x89PNG\r\n\x1a\nA".to_vec(), b"\xFF\xD8\xFF\xE0B".to_vec()];
        let paths = save_images(&dir, &imgs).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].extension().is_some_and(|e| e == "png") && paths[1].extension().is_some_and(|e| e == "jpg"));
        assert_ne!(paths[0], paths[1]);
        assert_eq!(std::fs::read(&paths[1]).unwrap(), imgs[1]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

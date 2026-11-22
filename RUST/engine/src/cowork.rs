//! Cowork 문서·이미지 도구 — 원본 `src/cowork/` 의 `document`(15개)·`image`(5개) 핵심.
//!
//! 사용자 지시로 **business/office UI는 제외**된다. 여기서는 document·image 의
//! 핵심 생성/읽기 도구를 원본과 기능 동등하게 구현한다:
//! - `docx_create` / `docx_read` — .docx(ZIP+XML) 생성·텍스트 읽기
//! - `pdf_create` / `pdf_read` — .pdf 생성·텍스트 읽기
//! - `image_create` / `image_read` — .png 생성(단색)·메타데이터 읽기
//!
//! `office.rs`(xlsx/pptx)와 같은 zip+xml 방식. image 는 `flate2`(zlib)로
//! PNG IDAT 를 압축한다.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// 도구 결과.
pub struct CoworkResult {
    pub ok: bool,
    pub value: Value,
    pub message: String,
}

impl CoworkResult {
    pub fn ok(value: Value) -> Self {
        CoworkResult {
            ok: true,
            value,
            message: "ok".into(),
        }
    }
    pub fn err(message: impl Into<String>) -> Self {
        CoworkResult {
            ok: false,
            value: json!({}),
            message: message.into(),
        }
    }
}

// ---------------------------------------------------------------- zip 헬퍼

fn read_zip(path: &Path) -> Result<HashMap<String, String>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        let mut buf = String::new();
        use std::io::Read;
        entry
            .read_to_string(&mut buf)
            .map_err(|e| format!("binary entry {name}: {e}"))?;
        out.insert(name, buf);
    }
    Ok(out)
}

fn write_zip(path: &Path, entries: &HashMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::FileOptions::default();
    let mut names: Vec<&String> = entries.keys().collect();
    names.sort();
    for name in names {
        zip.start_file(name.as_str(), options)
            .map_err(|e| e.to_string())?;
        zip.write_all(entries[name].as_bytes())
            .map_err(|e| e.to_string())?;
    }
    zip.finish().map(|_| ()).map_err(|e| e.to_string())
}

/// XML 텍스트 이스케이프.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// XML 엔티티 언이스케이프 — `xml_escape` 의 역.
fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

// ---------------------------------------------------------------- docx

/// .docx 생성 — 원본 `cowork/document` 의 docx 생성.
pub fn docx_create(path: &Path, paragraphs: &[Value]) -> CoworkResult {
    let paras: Vec<String> = paragraphs
        .iter()
        .filter_map(|p| p.as_str().map(|s| s.to_string()))
        .collect();
    if paras.is_empty() {
        return CoworkResult::err("docx_create requires at least one paragraph");
    }
    let body: Vec<String> = paras
        .iter()
        .map(|p| format!(
            "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            xml_escape(p)
        ))
        .collect();
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{}</w:body></w:document>",
        body.join("")
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
        </Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
        </Relationships>";
    let mut entries = HashMap::new();
    entries.insert("[Content_Types].xml".into(), content_types.into());
    entries.insert("_rels/.rels".into(), rels.into());
    entries.insert("word/document.xml".into(), document);
    match write_zip(path, &entries) {
        Ok(()) => CoworkResult::ok(json!({ "path": path.to_string_lossy(), "paragraphs": paras.len() })),
        Err(e) => CoworkResult::err(e),
    }
}

/// .docx 텍스트 읽기 — `word/document.xml` 의 `<w:t>` 추출.
pub fn docx_read(path: &Path) -> CoworkResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return CoworkResult::err(e),
    };
    let doc = match entries.get("word/document.xml") {
        Some(d) => d,
        None => return CoworkResult::err("not a docx: word/document.xml missing"),
    };
    let text: Vec<String> = extract_between(doc, "<w:t xml:space=\"preserve\">", "</w:t>")
        .into_iter()
        .map(|s| xml_unescape(&s))
        .collect();
    CoworkResult::ok(json!({ "path": path.to_string_lossy(), "paragraphs": text }))
}

// ---------------------------------------------------------------- pdf

/// .pdf 생성 — 원본 `cowork/document` 의 pdf 생성.
/// 단일 페이지, Helvetica, 줄 단위로 배치.
pub fn pdf_create(path: &Path, lines: &[Value]) -> CoworkResult {
    let text_lines: Vec<String> = lines
        .iter()
        .filter_map(|l| l.as_str().map(|s| s.to_string()))
        .collect();
    if text_lines.is_empty() {
        return CoworkResult::err("pdf_create requires at least one line");
    }
    // 콘텐츠 스트림 — 각 줄을 y 로 내리며 배치.
    let mut content = String::from("BT\n/F1 12 Tf\n14 TL\n");
    let mut y = 720.0;
    for line in &text_lines {
        let esc = pdf_escape(line);
        content.push_str(&format!("1 0 0 1 72 {y} Tm ({esc}) Tj\n"));
        y -= 14.0;
    }
    content.push_str("ET\n");
    let content_len = content.len();

    let objects: Vec<String> = vec![
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".into(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".into(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n".into(),
        format!("4 0 obj\n<< /Length {content_len} >>\nstream\n{content}endstream\nendobj\n"),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".into(),
    ];
    // xref 오프셋 계산.
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets: Vec<usize> = Vec::new();
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.push_str(obj);
    }
    let xref_start = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
    pdf.push_str("0000000000 65535 f \n");
    for off in &offsets {
        pdf.push_str(&format!("{:010} 00000 n \n", off));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%%%EOF\n",
        objects.len() + 1,
        xref_start
    ));
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return CoworkResult::err(e.to_string());
        }
    }
    match std::fs::write(path, pdf) {
        Ok(()) => CoworkResult::ok(json!({ "path": path.to_string_lossy(), "lines": text_lines.len() })),
        Err(e) => CoworkResult::err(e.to_string()),
    }
}

/// .pdf 텍스트 읽기 — `Tj` 연산자의 `(...)` 추출.
pub fn pdf_read(path: &Path) -> CoworkResult {
    let raw = match std::fs::read(path) {
        Ok(r) => r,
        Err(e) => return CoworkResult::err(e.to_string()),
    };
    let text = String::from_utf8_lossy(&raw).to_string();
    let lines: Vec<String> = extract_pdf_text(&text);
    CoworkResult::ok(json!({ "path": path.to_string_lossy(), "lines": lines }))
}

fn pdf_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

/// PDF 콘텐츠의 `(text) Tj` 에서 텍스트 추출.
fn extract_pdf_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let start = i + 1;
            let mut j = start;
            let mut buf = Vec::new();
            while j < bytes.len() && bytes[j] != b')' {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    buf.push(bytes[j + 1]);
                    j += 2;
                    continue;
                }
                buf.push(bytes[j]);
                j += 1;
            }
            out.push(String::from_utf8_lossy(&buf).to_string());
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------- image (PNG)

/// PNG 생성 — 단색 RGB 이미지. 원본 `cowork/image` 의 이미지 생성.
pub fn image_create(
    path: &Path,
    width: u32,
    height: u32,
    rgb: [u8; 3],
) -> CoworkResult {
    if width == 0 || height == 0 {
        return CoworkResult::err("image_create requires width/height > 0");
    }
    // 스캔라인 — 각 줄에 filter byte(0) + width*3 바이트.
    let mut raw = Vec::with_capacity((width * 3 + 1) as usize * height as usize);
    for _ in 0..height {
        raw.push(0u8); // filter: None
        for _ in 0..width {
            raw.extend_from_slice(&rgb);
        }
    }
    // IDAT — zlib 압축.
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let idat = match encoder.write_all(&raw).and_then(|_| encoder.finish()) {
        Ok(b) => b,
        Err(e) => return CoworkResult::err(e.to_string()),
    };
    // PNG 조립.
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    png.extend_from_slice(&png_chunk(b"IHDR", &png_ihdr(width, height)));
    png.extend_from_slice(&png_chunk(b"IDAT", &idat));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return CoworkResult::err(e.to_string());
        }
    }
    match std::fs::write(path, &png) {
        Ok(()) => CoworkResult::ok(json!({
            "path": path.to_string_lossy(),
            "width": width,
            "height": height,
            "bytes": png.len(),
        })),
        Err(e) => CoworkResult::err(e.to_string()),
    }
}

/// PNG 메타데이터 읽기 — IHDR 에서 width/height/bitdepth/colortype.
pub fn image_read(path: &Path) -> CoworkResult {
    let raw = match std::fs::read(path) {
        Ok(r) => r,
        Err(e) => return CoworkResult::err(e.to_string()),
    };
    if raw.len() < 24 || &raw[0..8] != &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return CoworkResult::err("not a PNG: bad signature");
    }
    // IHDR: offset 8=IHDR, 16..20=width, 20..24=height, 24=bitdepth, 25=colortype.
    let width = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let height = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
    let bit_depth = raw[24];
    let color_type = raw[25];
    CoworkResult::ok(json!({
        "path": path.to_string_lossy(),
        "width": width,
        "height": height,
        "bitDepth": bit_depth,
        "colorType": color_type,
    }))
}

fn png_ihdr(width: u32, height: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(13);
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&height.to_be_bytes());
    b.push(8); // bit depth
    b.push(2); // color type: truecolor (RGB)
    b.push(0); // compression
    b.push(0); // filter
    b.push(0); // interlace
    b
}

/// PNG chunk — length(4) + type(4) + data + crc32(4).
fn png_chunk(type_: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(type_);
    out.extend_from_slice(data);
    // CRC — type + data.
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(type_);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

/// CRC32 (IEEE 802.3) — PNG chunk 체크섬.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        table[i as usize] = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = (crc >> 8) ^ table[((crc ^ b as u32) & 0xFF) as usize];
    }
    crc ^ 0xFFFF_FFFF
}

// ---------------------------------------------------------------- 공통

/// `start`~`end` 마커 사이의 텍스트 추출.
fn extract_between(text: &str, start: &str, end: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(s) = rest.find(start) {
        let after = &rest[s + start.len()..];
        if let Some(e) = after.find(end) {
            out.push(after[..e].to_string());
            rest = &after[e + end.len()..];
        } else {
            break;
        }
    }
    out
}

/// 이미지 생성 — 원본 `cowork/image` 의 이미지 생성(네트워크 호출).
///
/// `provider.rs` 의 `generate_image` 함수를 호출하여 실제 이미지 생성 API 호출.
/// `model` 파라미터에 따라 OpenAI(DALL-E) 또는 다른 이미지 생성 모델 사용.
/// 네트워크 오류는 `CoworkResult::err` 로 반환.
/// 원본 `describeImageCapabilities` — 이미 생성할 수 있는 프로바이더인가.
/// openai-compat surface 만 images 엔드포인트가 있다 (Anthropic 은 이미지 생성 없음).
pub fn can_generate_image(engine: &str, model: &str) -> bool {
    engine == "openai-compat" && model.starts_with("dall-e")
}

/// 원본 `formatSize` — dall-e 모델은 사전 정의 size 문자열만 쓴다.
pub fn format_image_size(width: u32, height: u32, model: &str) -> String {
    if !model.starts_with("dall-e") {
        return format!("{width}x{height}");
    }
    // dall-e-3 은 1024/1792 계열만; 그 밖의 dall-e 는 256/512/1024.
    if model == "dall-e-3" {
        match (width, height) {
            (1792, 1024) | (1024, 1792) => format!("{width}x{height}"),
            _ => "1024x1024".into(),
        }
    } else {
        match (width, height) {
            (256, 256) | (512, 512) | (1024, 1024) => format!("{width}x{height}"),
            _ => "1024x1024".into(),
        }
    }
}

/// 이미지 생성 — 원본 `OpenAICompatImageProvider.generate` 의 네트워크 호출.
///
/// `{baseUrl}/images/generations` 로 POST (body: model/prompt/n/size/response_format),
/// 응답의 `data[].b64_json` 를 후보로 쓴다. `fetcher` 주입 시 원본 경로(SafeFetch)로
/// 나가고, 없으면 이 빌드의 기본 fetcher 를 쓴다 — stub 이 아니라 실제 요청이 나간다.
/// URL 만 준 응답은 후보로 받지 않는다 (원본 `IMAGE_PROVIDER_URL_RESPONSE_NOT_ALLOWED`
/// — 프로바이더가 지배하는 URL 은 SSRF/무제한 다운로드 표적).
pub fn image_generate(
    prompt: &str,
    model: &str,
    size: Option<&str>,
    n: u32,
) -> CoworkResult {
    image_generate_with(prompt, model, size, n, None, None)
}

/// `fetcher`/`base_url` 는 테스트 주입점 (원본 `fetcher` 옵션과 같은 자리).
pub fn image_generate_with(
    prompt: &str,
    model: &str,
    size: Option<&str>,
    n: u32,
    fetcher: Option<&crate::integrations::IntegrationFetcher>,
    base_url: Option<&str>,
) -> CoworkResult {
    let model = if model.is_empty() { "dall-e-3" } else { model };
    // 생성 능력 판정은 원본 규칙 — 없는 모델은 요청을 내보내지 않는다.
    if !can_generate_image("openai-compat", model) {
        return CoworkResult::err(format!(
            "IMAGE_CAPABILITY_NOT_SUPPORTED: model {model} does not support image generation"
        ));
    }
    let base = base_url.unwrap_or("https://api.openai.com/v1").trim_end_matches('/');
    let url = format!("{base}/images/generations");
    let (w, h) = size
        .and_then(|s| s.split_once('x'))
        .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)))
        .unwrap_or((1024, 1024));
    let body = json!({
        "model": model,
        "prompt": prompt,
        // dall-e-3 은 n=1 만 지원 (원본 clamp).
        "n": n.min(1),
        "size": format_image_size(w, h, model),
        "response_format": "b64_json",
    });
    let default_fetcher = crate::integrations::DefaultIntegrationFetcher::new(false);
    let fetcher: &dyn crate::integrations::IntegrationFetcherTrait =
        fetcher.map(|f| f.as_ref()).unwrap_or(&default_fetcher);
    let api_key = std::env::var("OPENAI_API_KEY").unwrap_or_default();
    let (status, text) = match fetcher.post(&url, &body.to_string(), &api_key) {
        Ok(v) => v,
        Err(e) => return CoworkResult::err(format!("IMAGE_PROVIDER_ERROR: {e}")),
    };
    if status != 200 {
        return CoworkResult::err(format!("IMAGE_PROVIDER_ERROR: HTTP {status}"));
    }
    let response: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => return CoworkResult::err(format!("IMAGE_PROVIDER_INVALID_RESPONSE: {e}")),
    };
    let mut candidates = Vec::new();
    for item in response["data"].as_array().cloned().unwrap_or_default() {
        if let Some(b64) = item["b64_json"].as_str() {
            candidates.push(json!({
                "assetId": format!("gen_{}", uuid::Uuid::new_v4().simple()),
                "width": w,
                "height": h,
                "mediaType": "image/png",
                "base64Data": b64,
            }));
        } else if item["url"].is_string() {
            return CoworkResult::err("IMAGE_PROVIDER_URL_RESPONSE_NOT_ALLOWED");
        }
    }
    CoworkResult::ok(json!({
        "candidates": candidates,
        "model": model,
        "prompt": prompt,
        "size": format_image_size(w, h, model),
        "n": n.min(1),
    }))
}

/// 도구 실행 — `docx_create` · `docx_read` · `pdf_create` · `pdf_read` ·
/// `image_create` · `image_read` · `image_generate`.
///
/// `fetcher` 는 이미지 생성의 네트워크 주입점 (원본 `fetcher` 옵션과 같은 자리) —
/// 없으면 이 빌드의 기본 fetcher(SafeFetch 경로) 로 나간다.
pub fn run_tool(
    name: &str,
    input: &Value,
    cwd: &Path,
    fetcher: Option<&crate::integrations::IntegrationFetcher>,
) -> CoworkResult {
    let path = input["path"].as_str().unwrap_or("");
    let p = if path.is_empty() {
        cwd.join("out")
    } else {
        let pp = Path::new(path);
        if pp.is_absolute() {
            pp.to_path_buf()
        } else {
            cwd.join(pp)
        }
    };
    match name {
        "docx_create" => {
            let paras = input["paragraphs"].as_array().cloned().unwrap_or_default();
            docx_create(&p, &paras)
        }
        "docx_read" => docx_read(&p),
        "pdf_create" => {
            let lines = input["lines"].as_array().cloned().unwrap_or_default();
            pdf_create(&p, &lines)
        }
        "pdf_read" => pdf_read(&p),
        "image_create" => {
            let w = input["width"].as_u64().unwrap_or(1) as u32;
            let h = input["height"].as_u64().unwrap_or(1) as u32;
            let rgb: [u8; 3] = input["rgb"]
                .as_array()
                .map(|a| {
                    [
                        a.get(0).and_then(|v| v.as_u64()).unwrap_or(0) as u8,
                        a.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8,
                        a.get(2).and_then(|v| v.as_u64()).unwrap_or(0) as u8,
                    ]
                })
                .unwrap_or([0; 3]);
            image_create(&p, w, h, rgb)
        }
        "image_read" => image_read(&p),
        "image_generate" => {
            let prompt = input["prompt"].as_str().unwrap_or("");
            let model = input["model"].as_str().unwrap_or("dall-e-3");
            let size = input["size"].as_str();
            let n = input["n"].as_u64().unwrap_or(1) as u32;
            image_generate_with(prompt, model, size, n, fetcher, None)
        }
        other => CoworkResult::err(format!("unknown cowork tool: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("connect-cowork-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn docx_create_and_read() {
        let d = ws();
        let p = d.join("t.docx");
        let r = docx_create(&p, &[json!("안녕"), json!("world")]);
        assert!(r.ok, "{}", r.message);
        assert!(p.is_file());
        let r2 = docx_read(&p);
        assert!(r2.ok, "{}", r2.message);
        let paras = r2.value["paragraphs"].as_array().unwrap();
        assert_eq!(paras[0].as_str().unwrap(), "안녕");
        assert_eq!(paras[1].as_str().unwrap(), "world");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn docx_escapes_xml() {
        let d = ws();
        let p = d.join("e.docx");
        let r = docx_create(&p, &[json!("a < b & c > d")]);
        assert!(r.ok);
        let r2 = docx_read(&p);
        assert_eq!(r2.value["paragraphs"][0].as_str().unwrap(), "a < b & c > d");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pdf_create_and_read() {
        let d = ws();
        let p = d.join("t.pdf");
        let r = pdf_create(&p, &[json!("hello"), json!("world")]);
        assert!(r.ok, "{}", r.message);
        let raw = std::fs::read_to_string(&p).unwrap();
        assert!(raw.starts_with("%PDF-1.4"));
        assert!(raw.contains("xref"));
        let r2 = pdf_read(&p);
        assert!(r2.ok, "{}", r2.message);
        let lines = r2.value["lines"].as_array().unwrap();
        assert!(lines.iter().any(|l| l.as_str().unwrap() == "hello"));
        assert!(lines.iter().any(|l| l.as_str().unwrap() == "world"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn image_create_and_read() {
        let d = ws();
        let p = d.join("t.png");
        let r = image_create(&p, 4, 3, [255, 0, 128]);
        assert!(r.ok, "{}", r.message);
        let raw = std::fs::read(&p).unwrap();
        assert_eq!(&raw[0..8], &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        let r2 = image_read(&p);
        assert!(r2.ok, "{}", r2.message);
        assert_eq!(r2.value["width"], 4);
        assert_eq!(r2.value["height"], 3);
        assert_eq!(r2.value["colorType"], 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn image_read_rejects_non_png() {
        let d = ws();
        let p = d.join("x.png");
        std::fs::write(&p, b"not a png").unwrap();
        let r = image_read(&p);
        assert!(!r.ok);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn run_tool_dispatch() {
        let d = ws();
        let (ok, v, _) = {
            let r = run_tool("docx_create", &json!({ "path": "a.docx", "paragraphs": ["x"] }), &d, None);
            (r.ok, r.value, r.message)
        };
        assert!(ok);
        let r2 = run_tool("docx_read", &json!({ "path": "a.docx" }), &d, None);
        assert!(r2.ok);
        assert_eq!(r2.value["paragraphs"][0].as_str().unwrap(), "x");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn crc32_known_value() {
        // "123456789" 의 CRC32 = 0xCBF43926.
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }

    /// 생성 능력 판정 — 원본 `describeImageCapabilities` (openai-compat + dall-e,
    /// dall-e-3 은 edits 엔드포인트가 없다).
    #[test]
    fn image_capability_rules() {
        assert!(can_generate_image("openai-compat", "dall-e-3"));
        assert!(can_generate_image("openai-compat", "dall-e-2"));
        assert!(!can_generate_image("anthropic", "dall-e-3"));
        assert!(!can_generate_image("openai-compat", "gpt-4o"));
        assert_eq!(format_image_size(1792, 1024, "dall-e-3"), "1792x1024");
        assert_eq!(format_image_size(1024, 512, "dall-e-3"), "1024x1024");
        assert_eq!(format_image_size(512, 512, "dall-e-2"), "512x512");
        assert_eq!(format_image_size(800, 600, "dall-e-2"), "1024x1024");
    }

    /// 실제 나감 — fetcher 주입으로 요청 본문 규칙을 결정적으로 검증한다 (원본
    /// `fetcher` 옵션과 같은 자리). 응답의 b64_json 가 후보가 된다.
    #[test]
    fn image_generate_sends_the_real_request() {
        let calls = Calls::default();
        let fetcher: crate::integrations::IntegrationFetcher =
            RecordingFetcher::new(&calls, 200, r#"{"data":[{"b64_json":"AAA="},{"b64_json":"BBB="}]}"#);
        let r = image_generate_with("a cat", "dall-e-3", Some("1792x1024"), 3, Some(&fetcher), Some("http://127.0.0.1:9999/v1"));
        assert!(r.ok, "{}", r.message);
        let calls = calls.lock().unwrap();
        let (url, body) = &calls[0];
        assert_eq!(url, "http://127.0.0.1:9999/v1/images/generations");
        let sent: Value = serde_json::from_str(body).unwrap();
        assert_eq!(sent["model"], "dall-e-3");
        assert_eq!(sent["prompt"], "a cat");
        assert_eq!(sent["n"], 1, "dall-e-3 은 n=1 만 (원본 clamp)");
        assert_eq!(sent["size"], "1792x1024");
        assert_eq!(sent["response_format"], "b64_json");
        assert_eq!(r.value["candidates"].as_array().unwrap().len(), 2);
        assert_eq!(r.value["candidates"][0]["mediaType"], "image/png");
        assert_eq!(r.value["candidates"][0]["width"], 1792);
    }

    /// URL 만 준 응답은 후보로 받지 않는다 — 원본은 여기서 throw 한다 (SSF/무제한
    /// 다운로드 표적을 프로바이더가 지배하는 URL 로부터 막는 것).
    #[test]
    fn url_only_response_is_refused() {
        let calls = Calls::default();
        let fetcher: crate::integrations::IntegrationFetcher = RecordingFetcher::new(
            &calls,
            200,
            r#"{"data":[{"url":"http://127.0.0.1:1/x.png"}]}"#,
        );
        let r = image_generate_with("x", "dall-e-3", None, 1, Some(&fetcher), Some("http://127.0.0.1:9999/v1"));
        assert!(!r.ok);
        assert!(r.message.contains("IMAGE_PROVIDER_URL_RESPONSE_NOT_ALLOWED"), "{}", r.message);
    }

    /// 생성 능력 없는 모델은 요청을 내보내지 않는다 (원본: capability throw 먼저).
    #[test]
    fn capability_gate_runs_before_the_network() {
        let calls = Calls::default();
        let fetcher: crate::integrations::IntegrationFetcher = RecordingFetcher::new(&calls, 200, "{}");
        let r = image_generate_with("x", "gpt-4o", None, 1, Some(&fetcher), Some("http://127.0.0.1:9999/v1"));
        assert!(!r.ok);
        assert!(r.message.starts_with("IMAGE_CAPABILITY_NOT_SUPPORTED"), "{}", r.message);
        assert!(calls.lock().unwrap().is_empty(), "요청이 나가면 안 된다");
    }

    /// 비-200 은 IMAGE_PROVIDER_ERROR (원본 fetchJson 규칙).
    #[test]
    fn non_200_is_provider_error() {
        let calls = Calls::default();
        let fetcher: crate::integrations::IntegrationFetcher = RecordingFetcher::new(&calls, 500, "{}");
        let r = image_generate_with("x", "dall-e-3", None, 1, Some(&fetcher), Some("http://127.0.0.1:9999/v1"));
        assert!(!r.ok);
        assert!(r.message.contains("IMAGE_PROVIDER_ERROR: HTTP 500"), "{}", r.message);
    }

    /// fetcher 주입 피드백은 공유 Arc 로 받는다 (trait object 에서 downcast 하지 않는다).
    type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>;

    struct RecordingFetcher {
        calls: Calls,
        status: u16,
        response: String,
    }

    impl RecordingFetcher {
        fn new(calls: &Calls, status: u16, response: &str) -> Box<Self> {
            Box::new(RecordingFetcher { calls: calls.clone(), status, response: response.into() })
        }
    }

    impl crate::integrations::IntegrationFetcherTrait for RecordingFetcher {
        fn get(&self, url: &str, _bearer: Option<&str>) -> Result<(u16, String), String> {
            self.calls.lock().unwrap().push((url.into(), String::new()));
            Ok((self.status, self.response.clone()))
        }
        fn post(&self, url: &str, body: &str, _bearer: &str) -> Result<(u16, String), String> {
            self.calls.lock().unwrap().push((url.into(), body.into()));
            Ok((self.status, self.response.clone()))
        }
    }

    #[test]
    fn run_tool_image_generate() {
        let d = ws();
        let input = json!({ "prompt": "a bird", "model": "dall-e-2" });
        let calls = Calls::default();
        let fetcher: crate::integrations::IntegrationFetcher =
            RecordingFetcher::new(&calls, 200, r#"{"data":[{"b64_json":"AAA="}]}"#);
        let r = run_tool("image_generate", &input, &d, Some(&fetcher));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.value["model"], "dall-e-2");
        assert_eq!(r.value["prompt"], "a bird");
        let _ = std::fs::remove_dir_all(&d);
    }
}
